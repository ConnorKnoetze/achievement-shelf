//! Fills in Steam rarities the library cache lacks, from the Web API, and emulator rarities,
//! which the saves never hold, from Exophase, each with a disk cache. GOG rarities all come
//! from its local database.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::achievement::{Achievement, Source};
use crate::exophase;
use crate::steam::rarity::{fetch_percents, Percents};

/// Percentages drift slowly, so a game is asked about again after a week.
const REFRESH_AFTER_SECS: u64 = 7 * 24 * 3600;
/// A game the API had nothing for (offline, or no public stats) is retried after an hour.
const RETRY_AFTER_SECS: u64 = 3600;
/// A game Exophase had nothing for is retried after a day, to go easy on a community site.
const EMULATOR_RETRY_AFTER_SECS: u64 = 24 * 3600;
/// Requests in flight at once, to stay polite to the API on a first run with many games.
pub(crate) const CONCURRENT_REQUESTS: usize = 8;
/// Emulator games looked up on Exophase at once.
const CONCURRENT_EMULATOR_GAMES: usize = 2;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Entry {
    checked_at: u64,
    percents: Percents,
    /// Exophase icon URLs of emulator trophies, keyed by trophy id. `None` in entries saved
    /// before icons were read, which are asked about again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    icons: Option<HashMap<String, String>>,
}

impl Entry {
    fn is_fresh(&self, now: u64, retry_after: u64) -> bool {
        let ttl = if self.percents.is_empty() { retry_after } else { REFRESH_AFTER_SECS };
        now.saturating_sub(self.checked_at) < ttl
    }
}

pub struct RarityCache {
    path: PathBuf,
    /// Keyed by Steam app ID.
    entries: Mutex<HashMap<u32, Entry>>,
    emulator_path: PathBuf,
    /// Exophase percentages for emulator games, keyed by [`Achievement::game_key`].
    emulator_entries: Mutex<HashMap<String, Entry>>,
}

pub(crate) fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl RarityCache {
    pub fn load(path: PathBuf, emulator_path: PathBuf) -> Self {
        let entries = load_entries(&path);
        let emulator_entries = load_entries(&emulator_path);
        Self { path, entries: Mutex::new(entries), emulator_path, emulator_entries: Mutex::new(emulator_entries) }
    }

    /// Sets `rarity` on Steam achievements that have none, asking the API only about games
    /// whose cached answer is missing or stale.
    pub async fn fill(&self, client: &reqwest::Client, achievements: &mut [Achievement]) {
        let mut app_ids: Vec<u32> = achievements
            .iter()
            .filter(|a| a.source == Source::Steam && a.rarity.is_none())
            .filter_map(|a| a.game_id.parse().ok())
            .collect();
        app_ids.sort_unstable();
        app_ids.dedup();

        let checked_at = now();
        let stale: Vec<u32> = {
            let entries = self.entries.lock().unwrap();
            app_ids.into_iter().filter(|id| !entries.get(id).is_some_and(|e| e.is_fresh(checked_at, RETRY_AFTER_SECS))).collect()
        };
        for chunk in stale.chunks(CONCURRENT_REQUESTS) {
            let tasks: Vec<_> = chunk
                .iter()
                .map(|&app_id| {
                    let client = client.clone();
                    tauri::async_runtime::spawn(async move { (app_id, fetch_percents(&client, app_id).await) })
                })
                .collect();
            for task in tasks {
                let Ok((app_id, fetched)) = task.await else { continue };
                let mut entries = self.entries.lock().unwrap();
                let entry = entries.entry(app_id).or_default();
                entry.checked_at = checked_at;
                // A failed request keeps the last good answer.
                if let Some(percents) = fetched.filter(|p| !p.is_empty()) {
                    entry.percents = percents;
                }
            }
        }

        let entries = self.entries.lock().unwrap();
        for a in achievements.iter_mut().filter(|a| a.source == Source::Steam && a.rarity.is_none()) {
            a.rarity = a
                .game_id
                .parse::<u32>()
                .ok()
                .and_then(|id| entries.get(&id)?.percents.get(&a.api_name).copied());
        }
        if !stale.is_empty() {
            save_entries(&self.path, &*entries);
        }
    }

    /// Sets `rarity` on emulator trophies from Exophase, keeping whichever is lower when one is
    /// already set (from the PlayStation account). Asks only about games whose cached answer is
    /// missing or stale. `names` and `trophy_lists` (every trophy of a game, as id and title)
    /// are keyed by [`Achievement::game_key`]; a game missing from either is skipped.
    pub async fn fill_emulators(
        &self,
        client: &reqwest::Client,
        achievements: &mut [Achievement],
        names: &HashMap<String, String>,
        trophy_lists: &HashMap<String, Vec<(String, String)>>,
    ) {
        let is_emulator = |a: &Achievement| matches!(a.source, Source::Rpcs3 | Source::Shadps4 | Source::Xenia | Source::Bbport);
        let checked_at = now();
        let stale: Vec<_> = {
            let entries = self.emulator_entries.lock().unwrap();
            let mut seen = std::collections::HashSet::new();
            achievements
                .iter()
                .filter(|a| is_emulator(a))
                .filter(|a| seen.insert(a.game_key()))
                .filter(|a| {
                    !entries
                        .get(&a.game_key())
                        .is_some_and(|e| e.is_fresh(checked_at, EMULATOR_RETRY_AFTER_SECS) && e.icons.is_some())
                })
                .filter_map(|a| {
                    let key = a.game_key();
                    let name = names.get(&key)?.clone();
                    let trophies = trophy_lists.get(&key)?.clone();
                    Some((key, a.source, name, trophies))
                })
                .collect()
        };
        for chunk in stale.chunks(CONCURRENT_EMULATOR_GAMES) {
            let tasks: Vec<_> = chunk
                .iter()
                .cloned()
                .map(|(key, source, name, trophies)| {
                    let client = client.clone();
                    tauri::async_runtime::spawn(async move { (key, exophase::fetch_trophies(&client, source, &name, &trophies).await) })
                })
                .collect();
            for task in tasks {
                let Ok((key, fetched)) = task.await else { continue };
                let mut entries = self.emulator_entries.lock().unwrap();
                let entry = entries.entry(key).or_default();
                entry.checked_at = checked_at;
                // A failed request keeps the last good answer.
                if let Some(found) = fetched {
                    if !found.percents.is_empty() || entry.percents.is_empty() {
                        entry.percents = found.percents;
                        entry.icons = Some(found.icons);
                    }
                }
            }
        }

        let entries = self.emulator_entries.lock().unwrap();
        for a in achievements.iter_mut().filter(|a| is_emulator(a)) {
            let found = entries.get(&a.game_key()).and_then(|e| e.percents.get(&a.api_name)).copied();
            a.rarity = lower(a.rarity, found);
        }
        if !stale.is_empty() {
            save_entries(&self.emulator_path, &*entries);
        }
    }
}

impl RarityCache {
    /// The Exophase icon URL of an emulator trophy, once [`RarityCache::fill_emulators`] has
    /// looked its game up.
    pub fn emulator_icon(&self, achievement: &Achievement) -> Option<String> {
        let entries = self.emulator_entries.lock().unwrap();
        entries.get(&achievement.game_key())?.icons.as_ref()?.get(&achievement.api_name).cloned()
    }
}

/// The lower of two percentages, when either is known.
pub(crate) fn lower(a: Option<f32>, b: Option<f32>) -> Option<f32> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn load_entries<K: serde::de::DeserializeOwned + std::hash::Hash + Eq>(path: &std::path::Path) -> HashMap<K, Entry> {
    std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

fn save_entries<K: Serialize + std::hash::Hash + Eq>(path: &std::path::Path, entries: &HashMap<K, Entry>) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(path, serde_json::to_string(entries).unwrap_or_default()) {
        eprintln!("achievement-shelf: could not save rarity cache: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_lower_percentage() {
        assert_eq!(lower(Some(5.0), Some(26.7)), Some(5.0));
        assert_eq!(lower(Some(26.7), Some(5.0)), Some(5.0));
        assert_eq!(lower(None, Some(26.7)), Some(26.7));
        assert_eq!(lower(Some(5.0), None), Some(5.0));
        assert_eq!(lower(None, None), None);
    }
}
