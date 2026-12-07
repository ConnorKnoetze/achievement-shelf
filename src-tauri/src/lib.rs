pub mod achievement;
pub mod ea;
pub mod emulators;
pub mod epic;
pub mod gog;
pub mod psn;
pub mod retro;
pub mod rockstar;
pub mod steam;
pub mod ubisoft;
pub mod xbox;

mod accounts;
mod animated;
mod browser;
mod discord;
mod exophase;
mod game_shelves;
mod hello;
mod icons;
mod processes;
mod rarity;
mod release_notes;
mod settings;
mod share;
mod store;
mod upscale;
mod webpage;
mod watch;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{
    AppHandle, Emitter, Manager, Monitor, PhysicalPosition, PhysicalSize, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent,
};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_window_state::{AppHandleExt, StateFlags};

use achievement::{game_key, Achievement, Source};
use ea::EaPaths;
use emulators::Emulators;
use epic::Epic;
use gog::GogPaths;
use psn::Psn;
use rarity::RarityCache;
use retro::Retro;
use rockstar::Rockstar;
use settings::{
    DiscordChoice, DiscordStatus, Settings, Theme, TrophyKey, DEFAULT_UI_SCALE, MAX_LEVELS, MAX_PER_ROW, MAX_SCALE, MAX_UI_SCALE, MIN_PER_ROW, MIN_SCALE,
    MIN_UI_SCALE, UI_SCALE_STEP, MAX_SLIDE_SECS, MIN_SLIDE_SECS, RECENT_MINS,
};
use steam::SteamPaths;
use ubisoft::UbisoftPaths;
use xbox::Xbox;

// Shelf layout in CSS pixels; must match the sizes in src/shelf.css.
/// Width of a shelf without its achievements: padding and the rail's ends.
const SHELF_BASE_WIDTH: f64 = 64.0;
/// Width each achievement adds to a shelf: a slab and the gap beside it.
const SLOT_WIDTH: f64 = 76.0;
const ROW_HEIGHT: f64 = 128.0;
const PICKER_LABEL: &str = "picker";
/// Tells an open picker that its next click on an achievement chooses it for Discord.
const DISCORD_PICK_EVENT: &str = "choose-for-discord";
const SETTINGS_LABEL: &str = "settings";
const EXPORTER_LABEL: &str = "exporter";
const UPDATE_LABEL: &str = "updater";
/// Sent to the update window with an [`UpdateStatus`].
const UPDATE_EVENT: &str = "update-status";
/// How long the shelf waits on the update check before showing anyway.
const UPDATE_CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// The shortest time the update window shows a check that found nothing.
const UPDATE_CHECK_MIN_SHOWN: Duration = Duration::from_millis(1200);
/// How often a running shelf checks for an update after the check it starts with.
const UPDATE_RECHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// The window that shows what's new, once, after an update installs.
const NOTES_LABEL: &str = "notes";
/// Sent with a fresh [`SettingsView`] whenever a setting changes, from the tray or the settings window.
const SETTINGS_EVENT: &str = "settings-changed";
/// Width of a shelf holding `per_row` achievements in each row, in CSS pixels.
fn shelf_width(per_row: usize) -> f64 {
    SHELF_BASE_WIDTH + SLOT_WIDTH * per_row as f64
}

/// Sent with the new level counts and row length as soon as they change, so the shelf can lay them out
/// before the full redraw that follows reaches it.
const LAYOUT_EVENT: &str = "shelf-layout";

#[derive(Debug, Clone, Copy, Deserialize)]
struct HitRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

struct AppState {
    client: reqwest::Client,
    cache_dir: PathBuf,
    /// Data kept for good, such as what has been read from the EA app's rotating log.
    data_dir: PathBuf,
    settings_path: PathBuf,
    settings: Mutex<Settings>,
    /// Game names known so far, keyed by [`game_key`]: from Steam appmanifests, the GOG
    /// database, the Steam store API, or the disk cache.
    names: Mutex<HashMap<String, String>>,
    /// Steam app IDs the store had no name for, with when it was last asked, so they are not
    /// asked about again on every load.
    name_misses: Mutex<HashMap<u32, u64>>,
    /// Steam rarities fetched from the Web API.
    rarity: RarityCache,
    /// Shelf area in the window, in physical pixels. Outside it, clicks pass through.
    hit_rect: Arc<Mutex<Option<HitRect>>>,
    /// Achievement images ready to drag out, by the id the shelf gave them (`prepare_share`).
    shares: Mutex<HashMap<String, PreparedShare>>,
    /// Wakes the thread that syncs RetroAchievements.
    retro: retro::Waker,
    /// Wakes the thread that syncs Xbox.
    xbox: xbox::Waker,
    /// Wakes the thread that syncs Epic.
    epic: epic::Waker,
    /// Wakes the thread that syncs PlayStation.
    psn: psn::Waker,
    /// Wakes the thread that syncs Rockstar Games.
    rockstar: rockstar::Waker,
    /// Keeps the user's Discord status showing their latest achievement.
    discord: discord::DiscordPresence,
    /// Whether the shelf is drawn large enough for trophies to get enlarged icons
    /// ([`wants_hd_icons`]); set each time the shelf is zoomed.
    hd_trophy_icons: AtomicBool,
    /// Until when the picker may show hidden games again, after Windows Hello verified the
    /// user (`hidden_games`).
    hidden_unlocked_until: Mutex<Option<Instant>>,
    /// The trophy levels the last `clear_trophies` took off, for `undo_clear_trophies`.
    cleared_trophies: Mutex<Option<Vec<Vec<TrophyKey>>>>,
    /// The game keys the last `hide_game` hid and when, for `undo_hide_game`.
    last_hidden: Mutex<Option<(Vec<String>, Instant)>>,
    /// What's new in this version, when an update just installed it, for the notes window.
    release_notes: Mutex<Option<release_notes::ReleaseNotes>>,
    /// An update found while the shelf runs, until it installs (`offer_update`).
    available_update: Mutex<Option<AvailableUpdate>>,
    /// Whether an offered update is downloading or installing.
    updating: AtomicBool,
}

impl AppState {
    fn names_path(&self) -> PathBuf {
        self.cache_dir.join("names.json")
    }

    fn name_misses_path(&self) -> PathBuf {
        self.cache_dir.join("name-misses.json")
    }
}

/// A Steam game the store had no name for (delisted, or the request failed) is asked about
/// again after an hour.
const NAME_RETRY_AFTER_SECS: u64 = 3600;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShelfItem {
    #[serde(flatten)]
    achievement: Achievement,
    game_name: String,
    icon_url: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Shelf {
    /// Rows of recent achievements (may be none).
    rows: usize,
    /// Rows of the trophy shelf (at least one, possibly empty).
    trophy_rows: usize,
    per_row: usize,
    /// The trophies on each trophy level, top first. A level may be empty.
    trophies: Vec<Vec<ShelfItem>>,
    /// Whether each trophy level has no room for another trophy. Trophies no longer found on
    /// disk are not shown but still take room.
    trophy_full: Vec<bool>,
    items: Vec<ShelfItem>,
    /// Banner `data:` URLs keyed by [`game_key`], once per game; games without one are left out.
    banners: HashMap<String, String>,
    /// Minutes played keyed by [`game_key`], for the games shown that their launcher records it for.
    playtimes: HashMap<String, u32>,
}

/// An unlocked achievement as listed in the trophy picker. Icons are fetched separately.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PickerItem {
    #[serde(flatten)]
    achievement: Achievement,
    game_name: String,
    /// For a game on more than one launcher, the key the picker lists all of them under (see
    /// [`achievement::game_groups`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<String>,
    /// A trophy from a game the user hid: sent only so the rails can show it, never listed. Not
    /// named `hidden`, which the flattened achievement already uses for secret achievements.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    game_hidden: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PickerData {
    /// Launchers found on this PC, so the picker can tell "not installed" from "nothing unlocked".
    launchers: Vec<Source>,
    /// Trophies on each rail of the shelf.
    per_row: usize,
    /// Trophy levels on the shelf.
    trophy_rows: usize,
    /// Every saved trophy level, top first, including any past `trophy_rows`.
    trophies: Vec<Vec<TrophyKey>>,
    /// Achievements of games the user hid are left out, apart from those on the trophy shelf.
    /// Nothing tells whether any game is hidden: only the picker lists them, after
    /// Windows Hello.
    items: Vec<PickerItem>,
    /// Banner URLs (templates, for GOG) from the launchers' files, keyed by [`game_key`],
    /// passed back to `get_banner`.
    covers: HashMap<String, String>,
    /// Minutes played keyed by [`game_key`], for the listed games that their launcher records it for.
    playtimes: HashMap<String, u32>,
}

struct Unlocked {
    /// Every launcher's unlocked achievements, newest first.
    achievements: Vec<Achievement>,
    /// Game names the launchers know locally, keyed by [`game_key`].
    names: HashMap<String, String>,
    /// Banner URLs (templates, for GOG) the launchers' files name, keyed by [`game_key`].
    covers: HashMap<String, String>,
    /// Minutes played, keyed by [`game_key`], from the launchers that record it.
    playtimes: HashMap<String, u32>,
    /// Every trophy of each emulator game, as (id, title), keyed by [`game_key`].
    trophy_lists: HashMap<String, Vec<(String, String)>>,
    launchers: Vec<Source>,
}

/// Reads every launcher that is installed. Fails only when none is.
async fn load_unlocked(data_dir: PathBuf) -> Result<Unlocked, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut unlocked = Unlocked {
            achievements: Vec::new(),
            names: HashMap::new(),
            covers: HashMap::new(),
            playtimes: HashMap::new(),
            trophy_lists: HashMap::new(),
            launchers: Vec::new(),
        };
        let mut psn_rarities = HashMap::new();
        if let Ok(paths) = SteamPaths::locate() {
            unlocked.launchers.push(Source::Steam);
            unlocked.achievements.extend(steam::stats::load_all(&paths));
            let names = steam::names::installed_names(&paths);
            unlocked.names.extend(names.into_iter().map(|(id, name)| (game_key(Source::Steam, &id.to_string()), name)));
            let playtimes = steam::playtime::load(&paths);
            unlocked.playtimes.extend(playtimes.into_iter().map(|(id, minutes)| (game_key(Source::Steam, &id.to_string()), minutes)));
        }
        if let Ok(gog) = GogPaths::locate() {
            unlocked.launchers.push(Source::Gog);
            match gog.load_all() {
                Ok(list) => unlocked.achievements.extend(list),
                Err(e) => eprintln!("achievement-shelf: cannot read GOG achievements: {e}"),
            }
            match gog.names() {
                Ok(names) => unlocked.names.extend(names),
                Err(e) => eprintln!("achievement-shelf: cannot read GOG game names: {e}"),
            }
            match gog.banners() {
                Ok(banners) => unlocked.covers.extend(banners),
                Err(e) => eprintln!("achievement-shelf: cannot read GOG game banners: {e}"),
            }
            match gog.playtimes() {
                Ok(playtimes) => unlocked.playtimes.extend(playtimes),
                Err(e) => eprintln!("achievement-shelf: cannot read GOG play time: {e}"),
            }
        }
        if let Ok(ubisoft) = UbisoftPaths::locate() {
            unlocked.launchers.push(Source::Ubisoft);
            unlocked.achievements.extend(ubisoft.load_all());
            unlocked.names.extend(ubisoft.names());
            unlocked.covers.extend(ubisoft.banners());
        }
        if let Ok(ea) = EaPaths::locate(&data_dir) {
            unlocked.launchers.push(Source::Ea);
            unlocked.achievements.extend(ea.load_all());
            unlocked.names.extend(ea.names());
        }
        if let Some(retro) = Retro::locate(&data_dir) {
            unlocked.launchers.push(Source::Retro);
            unlocked.achievements.extend(retro.load_all());
            unlocked.names.extend(retro.names());
            unlocked.covers.extend(retro.banners());
            unlocked.playtimes.extend(retro.playtimes());
        }
        if let Some(xbox) = Xbox::locate(&data_dir) {
            unlocked.launchers.push(Source::Xbox);
            unlocked.achievements.extend(xbox.load_all());
            unlocked.names.extend(xbox.names());
            unlocked.covers.extend(xbox.banners());
            unlocked.playtimes.extend(xbox.playtimes());
        }
        if let Some(epic) = Epic::locate(&data_dir) {
            unlocked.launchers.push(Source::Epic);
            unlocked.achievements.extend(epic.load_all());
            unlocked.names.extend(epic.names());
            unlocked.covers.extend(epic.banners());
            unlocked.playtimes.extend(epic.playtimes());
        }
        if let Some(psn) = Psn::locate(&data_dir) {
            unlocked.launchers.push(Source::Psn);
            unlocked.achievements.extend(psn.load_all());
            unlocked.names.extend(psn.names());
            unlocked.covers.extend(psn.banners());
            unlocked.playtimes.extend(psn.playtimes());
            psn_rarities = psn.rarities();
        }
        if let Some(rockstar) = Rockstar::locate(&data_dir) {
            unlocked.launchers.push(Source::Rockstar);
            unlocked.achievements.extend(rockstar.load_all());
            unlocked.names.extend(rockstar.names());
        }
        if let Some(emulators) = Emulators::locate(&data_dir) {
            unlocked.launchers.extend(emulators.sources());
            let mut trophies = emulators.load_all();
            // A PlayStation game also on the signed-in account has Sony's own percentage.
            for a in trophies.iter_mut().filter(|a| matches!(a.source, Source::Rpcs3 | Source::Shadps4)) {
                let sony = psn_rarities.get(&(a.game_id.clone(), a.api_name.clone())).copied();
                a.rarity = rarity::lower(a.rarity, sony);
            }
            unlocked.achievements.extend(trophies);
            unlocked.names.extend(emulators.names());
            unlocked.covers.extend(emulators.banners());
            unlocked.playtimes.extend(emulators.playtimes());
            unlocked.trophy_lists = emulators.trophy_lists();
        }
        if unlocked.launchers.is_empty() {
            return Err("No supported launcher found".to_string());
        }
        unlocked.achievements.sort_by(|a, b| b.unlocked_at.cmp(&a.unlocked_at));
        Ok(unlocked)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Makes sure every game in `achievements` has a name, asking the Steam store only for
/// Steam games we have never seen (several at once), and saves what it learns to the disk
/// cache. A game the store had no name for is not asked about again until
/// [`NAME_RETRY_AFTER_SECS`] pass. GOG names all come from its local database.
async fn resolve_names(state: &AppState, local: HashMap<String, String>, achievements: &[&Achievement]) {
    state.names.lock().unwrap().extend(local);
    let mut app_ids: Vec<u32> = achievements
        .iter()
        .filter(|a| a.source == Source::Steam)
        .filter_map(|a| a.game_id.parse().ok())
        .collect();
    app_ids.sort_unstable();
    app_ids.dedup();

    let checked_at = rarity::now();
    let unknown: Vec<u32> = {
        let names = state.names.lock().unwrap();
        let misses = state.name_misses.lock().unwrap();
        app_ids
            .into_iter()
            .filter(|id| !names.contains_key(&game_key(Source::Steam, &id.to_string())))
            .filter(|id| !misses.get(id).is_some_and(|&at| checked_at.saturating_sub(at) < NAME_RETRY_AFTER_SECS))
            .collect()
    };
    if unknown.is_empty() {
        return;
    }

    for chunk in unknown.chunks(rarity::CONCURRENT_REQUESTS) {
        let tasks: Vec<_> = chunk
            .iter()
            .map(|&app_id| {
                let client = state.client.clone();
                tauri::async_runtime::spawn(async move { (app_id, steam::names::fetch_store_name(&client, app_id).await) })
            })
            .collect();
        for task in tasks {
            let Ok((app_id, name)) = task.await else { continue };
            match name {
                Some(name) => {
                    state.names.lock().unwrap().insert(game_key(Source::Steam, &app_id.to_string()), name);
                    state.name_misses.lock().unwrap().remove(&app_id);
                }
                None => {
                    state.name_misses.lock().unwrap().insert(app_id, checked_at);
                }
            }
        }
    }

    let names = serde_json::to_string(&*state.names.lock().unwrap()).unwrap_or_default();
    let misses = serde_json::to_string(&*state.name_misses.lock().unwrap()).unwrap_or_default();
    let _ = std::fs::create_dir_all(&state.cache_dir);
    let _ = std::fs::write(state.names_path(), names);
    let _ = std::fs::write(state.name_misses_path(), misses);
}

fn game_name(state: &AppState, achievement: &Achievement) -> String {
    let known = state.names.lock().unwrap().get(&achievement.game_key()).cloned();
    known.unwrap_or_else(|| fallback_name(achievement.source, &achievement.game_id))
}

/// What a game is called while its real name is unknown.
fn fallback_name(source: Source, game_id: &str) -> String {
    match source {
        Source::Steam => format!("App {game_id}"),
        Source::Gog => format!("GOG game {game_id}"),
        Source::Ubisoft => format!("Ubisoft game {game_id}"),
        Source::Ea => format!("EA game {game_id}"),
        Source::Retro => format!("RetroAchievements game {game_id}"),
        Source::Xbox => format!("Xbox game {game_id}"),
        Source::Epic => "Epic game".to_string(),
        Source::Psn => format!("PlayStation game {game_id}"),
        Source::Rpcs3 | Source::Shadps4 | Source::Bbport => format!("PlayStation game {game_id}"),
        Source::Xenia => format!("Xbox 360 game {game_id}"),
        Source::Rockstar => format!("Rockstar game {game_id}"),
    }
}

/// Icons fetched at once when building the shelf; most are already cached, but a first load
/// downloads them all.
const ICON_FETCHES: usize = 8;

/// The shelf items for `achievements`. With `hd`, the shelf's window, small icons are enlarged
/// (`icons::hd_icon_data_url`), as they are for trophies. One not enlarged yet is shown as it is
/// while it is enlarged in the background; the shelf is refreshed once they are all done.
async fn shelf_items(state: &AppState, achievements: Vec<Achievement>, hd: Option<&AppHandle>) -> Vec<ShelfItem> {
    use futures_util::stream::{self, StreamExt};
    stream::iter(achievements)
        .map(|achievement| async move {
            let (client, cache_dir) = (&state.client, &state.cache_dir);
            let (source, game_id, icon) = (achievement.source, &achievement.game_id, &achievement.icon);
            let ready = match hd {
                Some(_) => icons::ready_hd_icon(cache_dir, source, game_id, icon).await,
                None => None,
            };
            let icon_url = match (ready, hd) {
                (Some(url), _) => Some(url),
                (None, Some(app)) => {
                    let app = app.clone();
                    icons::enlarge_in_background(client, cache_dir, source, game_id, icon, move || {
                        let _ = app.emit_to("main", watch::UPDATED_EVENT, ());
                    });
                    icons::icon_data_url(client, cache_dir, source, game_id, icon).await
                }
                (None, None) => icons::icon_data_url(client, cache_dir, source, game_id, icon).await,
            };
            let game_name = game_name(state, &achievement);
            ShelfItem { achievement, game_name, icon_url }
        })
        // `buffered` keeps the original order.
        .buffered(ICON_FETCHES)
        .collect()
        .await
}

/// Banners of every game in `achievements`, fetched once per game.
async fn banners(
    state: &AppState,
    covers: &HashMap<String, String>,
    achievements: &[&Achievement],
) -> HashMap<String, String> {
    let mut banners = HashMap::new();
    for achievement in achievements {
        let key = achievement.game_key();
        if banners.contains_key(&key) {
            continue;
        }
        let cover = covers.get(&key).map(String::as_str);
        if let Some(url) =
            icons::banner_data_url(&state.client, &state.cache_dir, achievement.source, &achievement.game_id, cover)
                .await
        {
            banners.insert(key, url);
        }
    }
    banners
}

#[tauri::command]
async fn get_shelf(app: AppHandle, state: State<'_, AppState>) -> Result<Shelf, String> {
    let (rows, trophy_rows, per_row, recent_capacity, trophy_levels, trophy_full, hidden_games, discord_status, discord_choice, slide_secs, takeover_for) = {
        let settings = state.settings.lock().unwrap();
        (
            settings.rows,
            settings.trophy_rows,
            settings.per_row,
            settings.recent_capacity(),
            settings.shown_trophy_levels(),
            settings.full_trophy_levels(),
            settings.hidden_games.iter().cloned().collect::<HashSet<String>>(),
            // `None` while the status is off.
            settings.discord_on.then_some(settings.discord_mode),
            settings.discord_choice.as_ref().map(|c| c.key.clone()),
            settings.slide_secs,
            settings.discord_recent_override.then(|| Duration::from_secs(settings.discord_recent_mins * 60)),
        )
    };

    let Unlocked { achievements: mut recent, names, covers, mut playtimes, trophy_lists, .. } = load_unlocked(state.data_dir.clone()).await?;
    // Each level keeps the trophies and order the user chose. Ones no longer found on disk are
    // skipped, and ones past what a level holds are not shown.
    let found: Vec<Vec<Achievement>> = trophy_levels
        .iter()
        .map(|level| {
            level.iter().filter_map(|key| recent.iter().find(|a| key.matches(a)).cloned()).take(per_row).collect()
        })
        .collect();
    let level_sizes: Vec<usize> = found.iter().map(Vec::len).collect();
    let mut trophies: Vec<Achievement> = found.into_iter().flatten().collect();
    // The achievement the user chose for Discord is shown even from a hidden game, like a trophy.
    let chosen_for_discord = discord_choice.and_then(|key| recent.iter().find(|a| key.matches(a)).cloned());
    // Games the user hid stay out of the recent levels, which they didn't choose; a trophy they
    // put on the shelf themselves is still shown.
    recent.retain(|a| !hidden_games.contains(&a.game_key()));
    // Taken before the recent levels are cut, so the latest is shown even with no recent levels.
    let mut discord_shown: Vec<Achievement> = match discord_status {
        None => None,
        Some(DiscordStatus::Latest) => recent.first().cloned(),
        Some(DiscordStatus::Chosen) => chosen_for_discord,
        // The trophies' own rarity is filled below, with the rest of the shelf.
        Some(DiscordStatus::Slideshow) => None,
    }
    .into_iter()
    .collect();
    // A new unlock takes over a chosen achievement or a slideshow for a while after it was
    // unlocked, when the user wants it to, and then the status goes back to what they chose.
    let takeover_end = |a: &Achievement, period: Duration| UNIX_EPOCH + Duration::from_secs(a.unlocked_at.into()) + period;
    let mut discord_takeover: Vec<Achievement> = match (discord_status, takeover_for, recent.first()) {
        (Some(DiscordStatus::Chosen | DiscordStatus::Slideshow), Some(period), Some(a)) if takeover_end(a, period) > SystemTime::now() => vec![a.clone()],
        _ => Vec::new(),
    };
    recent.truncate(recent_capacity);

    let shown: Vec<&Achievement> = recent.iter().chain(&trophies).collect();
    let named: Vec<&Achievement> = shown.iter().copied().chain(&discord_shown).chain(&discord_takeover).collect();
    resolve_names(&state, names, &named).await;
    let banners = banners(&state, &covers, &shown).await;
    let shown_games: HashSet<String> = shown.iter().map(|a| a.game_key()).collect();
    playtimes.retain(|key, _| shown_games.contains(key));
    state.rarity.fill(&state.client, &mut recent).await;
    state.rarity.fill(&state.client, &mut trophies).await;
    let known_names = state.names.lock().unwrap().clone();
    state.rarity.fill_emulators(&state.client, &mut recent, &known_names, &trophy_lists).await;
    state.rarity.fill_emulators(&state.client, &mut trophies, &known_names, &trophy_lists).await;
    state.rarity.fill(&state.client, &mut discord_shown).await;
    state.rarity.fill_emulators(&state.client, &mut discord_shown, &known_names, &trophy_lists).await;
    state.rarity.fill(&state.client, &mut discord_takeover).await;
    state.rarity.fill_emulators(&state.client, &mut discord_takeover, &known_names, &trophy_lists).await;
    let discord_slides = if discord_status == Some(DiscordStatus::Slideshow) { &trophies } else { &discord_shown };
    let discord_presence = |a: &Achievement, latest: bool| {
        // Emulator saves keep icons only on this PC, so theirs come from Exophase.
        let icon = icons::icon_url(a.source, &a.game_id, &a.icon).or_else(|| state.rarity.emulator_icon(a));
        discord::presence(a, &game_name(&state, a), icon, latest)
    };
    let takeover = discord_takeover
        .first()
        .zip(takeover_for)
        .map(|(a, period)| (discord_presence(a, true), takeover_end(a, period)));
    state.discord.set(
        discord_slides.iter().map(|a| discord_presence(a, discord_status == Some(DiscordStatus::Latest))).collect(),
        Duration::from_secs(slide_secs),
        takeover,
    );
    let mut trophies = shelf_items(&state, trophies, state.hd_trophy_icons.load(Ordering::Relaxed).then_some(&app)).await.into_iter();
    let trophies = level_sizes.into_iter().map(|size| trophies.by_ref().take(size).collect()).collect();
    Ok(Shelf {
        rows,
        trophy_rows,
        per_row,
        trophies,
        trophy_full,
        items: shelf_items(&state, recent, None).await,
        banners,
        playtimes,
    })
}

/// Every unlocked achievement, newest first, for the trophy picker.
#[tauri::command]
async fn get_unlocked(state: State<'_, AppState>) -> Result<PickerData, String> {
    let Unlocked { mut achievements, names, launchers, covers, mut playtimes, trophy_lists } = load_unlocked(state.data_dir.clone()).await?;
    let listed_games: HashSet<String> = achievements.iter().map(Achievement::game_key).collect();
    playtimes.retain(|key, _| listed_games.contains(key));
    resolve_names(&state, names, &achievements.iter().collect::<Vec<_>>()).await;
    state.rarity.fill(&state.client, &mut achievements).await;
    let known_names = state.names.lock().unwrap().clone();
    state.rarity.fill_emulators(&state.client, &mut achievements, &known_names, &trophy_lists).await;
    let settings = state.settings.lock().unwrap().clone();
    let hidden_games: HashSet<&String> = settings.hidden_games.iter().collect();
    let trophies: Vec<&TrophyKey> = settings.trophy_levels.iter().flatten().collect();
    let groups = {
        let names = state.names.lock().unwrap();
        // Placeholder names such as "Epic game" say nothing about which game it is.
        let games: HashMap<String, String> = achievements
            .iter()
            .filter_map(|a| Some((a.game_key(), names.get(&a.game_key())?.clone())))
            .filter(|(_, name)| !name.is_empty())
            .collect();
        achievement::game_groups(games)
    };
    let items = achievements
        .into_iter()
        .filter_map(|achievement| {
            let hidden = hidden_games.contains(&achievement.game_key());
            if hidden && !trophies.iter().any(|key| key.matches(&achievement)) {
                return None;
            }
            let group = groups.get(&achievement.game_key()).cloned();
            Some(PickerItem { game_name: game_name(&state, &achievement), group, achievement, game_hidden: hidden })
        })
        .collect();
    Ok(PickerData {
        launchers,
        per_row: settings.per_row,
        trophy_rows: settings.trophy_rows,
        trophies: settings.trophy_levels,
        items,
        covers,
        playtimes,
    })
}

/// A game's banner as a `data:` URL for the picker's catalog, or `None` when it has none.
/// `cover` is the URL (template, for GOG) from `PickerData::covers`; `icons` checks its host.
#[tauri::command]
async fn get_banner(
    state: State<'_, AppState>,
    source: Source,
    game_id: String,
    cover: Option<String>,
) -> Result<Option<String>, String> {
    Ok(icons::banner_data_url(&state.client, &state.cache_dir, source, &game_id, cover.as_deref()).await)
}

/// The icon as a `data:` URL. With `hd`, a small icon is enlarged, as trophies' are.
#[tauri::command]
async fn get_icon(
    state: State<'_, AppState>,
    source: Source,
    game_id: String,
    icon: String,
    hd: Option<bool>,
) -> Result<Option<String>, String> {
    Ok(if hd.unwrap_or(false) {
        icons::hd_icon_data_url(&state.client, &state.cache_dir, source, &game_id, &icon).await
    } else {
        icons::icon_data_url(&state.client, &state.cache_dir, source, &game_id, &icon).await
    })
}

/// Adds or removes a trophy and returns every trophy level. A trophy is added to the first
/// level with room; fails when every level is full.
#[tauri::command]
fn set_trophy(
    app: AppHandle,
    state: State<'_, AppState>,
    key: TrophyKey,
    trophy: bool,
) -> Result<Vec<Vec<TrophyKey>>, String> {
    let trophies = {
        let mut settings = state.settings.lock().unwrap();
        if trophy {
            settings.add_trophy(key)?;
        } else {
            settings.remove_trophy(&key);
        }
        settings.save(&state.settings_path);
        settings.trophy_levels.clone()
    };
    let _ = app.emit(watch::UPDATED_EVENT, ());
    Ok(trophies)
}

/// Rearranges the trophies on the levels shown: `levels` lists, top first, the trophies the
/// shelf or picker shows on each level (see [`settings::Settings::move_trophies`]).
#[tauri::command]
fn move_trophies(app: AppHandle, state: State<'_, AppState>, levels: Vec<Vec<TrophyKey>>) -> Result<(), String> {
    {
        let mut settings = state.settings.lock().unwrap();
        settings.move_trophies(levels)?;
        settings.save(&state.settings_path);
    }
    let _ = app.emit(watch::UPDATED_EVENT, ());
    Ok(())
}

/// Hides a game from the picker: every launcher's copy of it, for a game the picker lists once
/// for several launchers. Showing it again takes Windows Hello, in the picker's filters, or
/// `undo_hide_game` right after.
#[tauri::command]
fn hide_game(app: AppHandle, state: State<'_, AppState>, game_keys: Vec<String>) {
    {
        let mut settings = state.settings.lock().unwrap();
        for game_key in &game_keys {
            settings.set_game_hidden(game_key.clone(), true);
        }
        settings.save(&state.settings_path);
    }
    *state.last_hidden.lock().unwrap() = Some((game_keys, Instant::now()));
    let _ = app.emit(watch::UPDATED_EVENT, ());
    // A list of hidden games on show lacks this game, so it goes out of sight until the user
    // verifies again.
    if state.hidden_unlocked_until.lock().unwrap().take().is_some() {
        let _ = app.emit(HIDDEN_LOCKED_EVENT, ());
    }
}

/// How long after hiding a game it can be shown again without Windows Hello (`undo_hide_game`).
const HIDE_UNDO_FOR: Duration = Duration::from_secs(30);

/// Shows the game the last `hide_game` hid, right after hiding it: the user has just seen it,
/// so this skips Windows Hello. Fails once `HIDE_UNDO_FOR` has passed.
#[tauri::command]
fn undo_hide_game(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let Some((game_keys, at)) = state.last_hidden.lock().unwrap().take() else {
        return Err("There's no hidden game to bring back.".into());
    };
    if at.elapsed() > HIDE_UNDO_FOR {
        return Err("It's too late to undo. Show the game again from Hidden games in the filters.".into());
    }
    {
        let mut settings = state.settings.lock().unwrap();
        for game_key in game_keys {
            settings.set_game_hidden(game_key, false);
        }
        settings.save(&state.settings_path);
    }
    let _ = app.emit(watch::UPDATED_EVENT, ());
    Ok(())
}

/// Tells the picker to put the hidden games out of sight.
const HIDDEN_LOCKED_EVENT: &str = "hidden-games-locked";

/// How long hidden games can be shown again after Windows Hello, before it is asked again.
const HIDDEN_UNLOCK_FOR: Duration = Duration::from_secs(5 * 60);

/// A hidden game, as the picker lists it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HiddenGame {
    key: String,
    name: String,
}

fn hidden_games_view(state: &AppState) -> Vec<HiddenGame> {
    let keys = state.settings.lock().unwrap().hidden_games.clone();
    let names = state.names.lock().unwrap();
    let mut games: Vec<HiddenGame> = keys
        .into_iter()
        .map(|key| {
            let name = names.get(&key).cloned().unwrap_or_else(|| {
                let (source, game_id) = key.split_once(':').unwrap_or((&key, ""));
                serde_json::from_value::<Source>(serde_json::Value::String(source.into()))
                    .map_or_else(|_| key.clone(), |source| fallback_name(source, game_id))
            });
            HiddenGame { key, name }
        })
        .collect();
    games.sort_by_key(|game| game.name.to_lowercase());
    games
}

/// Whether Windows Hello verified the user recently enough to show hidden games again.
fn hidden_unlocked(state: &AppState) -> bool {
    state.hidden_unlocked_until.lock().unwrap().is_some_and(|until| Instant::now() < until)
}

/// Lists the hidden games once the user verifies with Windows Hello over the asking window (the picker).
#[tauri::command]
async fn hidden_games(window: WebviewWindow, state: State<'_, AppState>) -> Result<Vec<HiddenGame>, String> {
    #[cfg(windows)]
    let handle = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
    #[cfg(not(windows))]
    let handle = 0;
    let _ = window;
    tauri::async_runtime::spawn_blocking(move || {
        hello::verify(handle, "Verify it's you to see the games you hid in Achievement Shelf.")
    })
    .await
    .map_err(|e| e.to_string())??;
    *state.hidden_unlocked_until.lock().unwrap() = Some(Instant::now() + HIDDEN_UNLOCK_FOR);
    Ok(hidden_games_view(&state))
}

/// Puts a hidden game back in the picker; only while Windows Hello's verification lasts.
/// Returns the games still hidden.
#[tauri::command]
fn show_hidden_game(app: AppHandle, state: State<'_, AppState>, game_key: String) -> Result<Vec<HiddenGame>, String> {
    if !hidden_unlocked(&state) {
        return Err("Verify with Windows Hello again to show hidden games.".into());
    }
    {
        let mut settings = state.settings.lock().unwrap();
        settings.set_game_hidden(game_key, false);
        settings.save(&state.settings_path);
    }
    let _ = app.emit(watch::UPDATED_EVENT, ());
    Ok(hidden_games_view(&state))
}

/// Puts the hidden games out of sight again, so showing them needs Windows Hello once more.
#[tauri::command]
fn lock_hidden_games(state: State<'_, AppState>) {
    *state.hidden_unlocked_until.lock().unwrap() = None;
}

/// Takes every trophy off the shelf, keeping them for `undo_clear_trophies`.
#[tauri::command]
fn clear_trophies(app: AppHandle, state: State<'_, AppState>) {
    {
        let mut settings = state.settings.lock().unwrap();
        let cleared = std::mem::take(&mut settings.trophy_levels);
        if cleared.iter().any(|level| !level.is_empty()) {
            *state.cleared_trophies.lock().unwrap() = Some(cleared);
        }
        settings.save(&state.settings_path);
    }
    let _ = app.emit(watch::UPDATED_EVENT, ());
}

/// Puts back the trophies the last `clear_trophies` took off, unless some were chosen since.
/// Returns every trophy level, as `set_trophy` does.
#[tauri::command]
fn undo_clear_trophies(app: AppHandle, state: State<'_, AppState>) -> Result<Vec<Vec<TrophyKey>>, String> {
    let trophies = {
        let mut settings = state.settings.lock().unwrap();
        if settings.trophy_levels.iter().any(|level| !level.is_empty()) {
            return Err("Trophies were chosen after the shelf was cleared, so it can't be put back.".into());
        }
        let Some(cleared) = state.cleared_trophies.lock().unwrap().take() else {
            return Err("There's nothing to put back.".into());
        };
        settings.trophy_levels = cleared;
        settings.save(&state.settings_path);
        settings.trophy_levels.clone()
    };
    let _ = app.emit(watch::UPDATED_EVENT, ());
    Ok(trophies)
}

/// Opens the trophy picker from the shelf's empty trophy level, as the tray menu's item does.
/// Async because building a webview inside a synchronous command deadlocks WebView2 on Windows,
/// leaving the new window blank.
#[tauri::command]
async fn open_trophy_picker(app: AppHandle) -> Result<(), String> {
    open_picker(&app).map_err(|e| e.to_string())
}

/// Opens the picker to choose the achievement shown on Discord, from the settings window: a
/// click on an achievement then chooses it rather than putting it on the shelf. An open picker
/// is told to (`DISCORD_PICK_EVENT`); a new one is told by its address. Async for the same
/// reason as `open_trophy_picker`.
#[tauri::command]
async fn open_discord_picker(app: AppHandle) -> Result<(), String> {
    if app.get_webview_window(PICKER_LABEL).is_some() {
        app.emit_to(PICKER_LABEL, DISCORD_PICK_EVENT, ()).map_err(|e| e.to_string())?;
    }
    open_picker_at(&app, "picker.html?for=discord").map_err(|e| e.to_string())
}

/// Opens settings from another window, such as the picker's empty list pointing to accounts.
/// Async for the same reason as `open_trophy_picker`.
#[tauri::command]
async fn open_settings_window(app: AppHandle) -> Result<(), String> {
    open_settings(&app).map_err(|e| e.to_string())
}

/// Takes one trophy off the shelf, from the shelf's right-click wheel.
#[tauri::command]
fn remove_trophy(app: AppHandle, state: State<'_, AppState>, key: TrophyKey) {
    {
        let mut settings = state.settings.lock().unwrap();
        settings.remove_trophy(&key);
        settings.save(&state.settings_path);
    }
    let _ = app.emit(watch::UPDATED_EVENT, ());
}

/// What the shelf's right-click wheel can do, besides removing a trophy.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ShelfAction {
    Refresh,
    ChooseTrophies,
    Export,
    Settings,
    Quit,
}

/// Runs a choice from the shelf's right-click wheel. Async because building a webview inside a
/// synchronous command deadlocks WebView2 on Windows (see `open_trophy_picker`).
#[tauri::command]
async fn shelf_action(app: AppHandle, action: ShelfAction) -> Result<(), String> {
    match action {
        ShelfAction::Refresh => refresh_now(&app),
        ShelfAction::ChooseTrophies => open_picker(&app).map_err(|e| e.to_string())?,
        ShelfAction::Export => open_exporter(&app).map_err(|e| e.to_string())?,
        ShelfAction::Settings => open_settings(&app).map_err(|e| e.to_string())?,
        ShelfAction::Quit => app.exit(0),
    }
    Ok(())
}

fn decode_base64(text: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(text).map_err(|e| format!("The picture couldn't be read: {e}"))
}

/// Told to the exporter before each picture of a set is uploaded to Steam.
const STEAM_POST_PROGRESS_EVENT: &str = "steam-post-progress";

/// One picture from the exporter.
#[derive(Deserialize)]
struct ExportImage {
    /// What it is called: its file name when saved, its title when posted.
    name: String,
    /// PNG, or GIF when its backdrop moves (`animate_export`), base64.
    image: String,
}

/// The file extension of an exported picture: GIF when it is one, otherwise PNG.
fn export_extension(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"GIF8") { "gif" } else { "png" }
}

/// The exporter's picture `overlay` (a PNG, base64: everything but its backdrop) over every
/// frame of the kept GIF `backdrop`, blurred by `blur` and overhanging by `bleed` pixels, as a
/// GIF (base64), made small enough for Steam when `for_steam`. `None` when the backdrop is gone
/// or has one frame, for the still picture to stand in.
#[tauri::command]
async fn animate_export(
    state: State<'_, AppState>,
    overlay: String,
    backdrop: String,
    blur: f32,
    bleed: u32,
    for_steam: bool,
) -> Result<Option<String>, String> {
    use base64::Engine;
    let overlay = decode_base64(&overlay)?;
    let data_dir = state.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let Some(gif) = game_shelves::read_backdrop(&data_dir, &backdrop) else { return Ok(None) };
        let overlay = image::load_from_memory_with_format(&overlay, image::ImageFormat::Png)
            .map_err(|e| format!("The shelf picture couldn't be read: {e}"))?
            .to_rgba8();
        let placement = animated::Placement { blur: if blur.is_finite() { blur.clamp(0.0, 200.0) } else { 0.0 }, bleed: bleed.min(400) };
        let max_bytes = for_steam.then_some(steam::community::MAX_BYTES);
        let animation = animated::compose(&gif, &overlay, &placement, max_bytes)?;
        Ok(animation.map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes)))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Posts the exporter's pictures to the user's Steam profile as one set, which replaces the set
/// posted before, then opens Steam's showcase settings. Returns the artworks' pages.
#[tauri::command]
async fn post_images_to_steam(app: AppHandle, state: State<'_, AppState>, images: Vec<ExportImage>) -> Result<Vec<String>, String> {
    let pictures = images
        .into_iter()
        .map(|image| Ok(steam::community::Artwork { image: decode_base64(&image.image)?, title: Some(image.name) }))
        .collect::<Result<Vec<_>, String>>()?;
    let progress_app = app.clone();
    steam::community::post(&app, &state.data_dir, pictures, move |done, total| {
        let _ = progress_app.emit_to(EXPORTER_LABEL, STEAM_POST_PROGRESS_EVENT, (done, total));
    })
    .await
}

/// A file name for a picture called `name`: the characters Windows refuses taken out.
fn export_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { ' ' } else { c })
        .take(100)
        .collect();
    let cleaned = cleaned.trim().trim_end_matches('.').trim();
    if cleaned.is_empty() { "Achievement Shelf".into() } else { cleaned.to_string() }
}

/// Asks where to save the exporter's pictures (a file for one, a folder for several) and saves
/// them as PNGs (GIFs when animated) there. Returns where they went, or `None` when the user cancelled.
#[tauri::command]
async fn save_export_images(app: AppHandle, images: Vec<ExportImage>) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let files = images
        .into_iter()
        .map(|image| Ok((export_file_name(&image.name), decode_base64(&image.image)?)))
        .collect::<Result<Vec<_>, String>>()?;
    let Some(first_name) = files.first().map(|(name, _)| name.clone()) else { return Err("There's no shelf to save.".into()) };
    let parent = app.get_webview_window(EXPORTER_LABEL);
    tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = app.dialog().file();
        if let Some(window) = &parent {
            dialog = dialog.set_parent(window);
        }
        if files.len() == 1 {
            let ext = export_extension(&files[0].1);
            let kind = if ext == "gif" { "Animated GIF" } else { "PNG image" };
            let Some(chosen) = dialog.add_filter(kind, &[ext]).set_file_name(format!("{first_name}.{ext}")).blocking_save_file() else {
                return Ok(None);
            };
            let mut path = chosen.into_path().map_err(|e| e.to_string())?;
            if path.extension().is_none() {
                path.set_extension(ext);
            }
            std::fs::write(&path, &files[0].1).map_err(|e| format!("The shelf couldn't be saved: {e}"))?;
            return Ok(Some(path.display().to_string()));
        }
        let Some(chosen) = dialog.set_title("Choose a folder for the shelves").blocking_pick_folder() else {
            return Ok(None);
        };
        let dir = chosen.into_path().map_err(|e| e.to_string())?;
        let mut used = HashSet::new();
        for (name, bytes) in &files {
            // Pictures with the same name are numbered rather than saved over each other.
            let ext = export_extension(bytes);
            let mut file = format!("{name}.{ext}");
            let mut n = 2;
            while !used.insert(file.to_lowercase()) {
                file = format!("{name} ({n}).{ext}");
                n += 1;
            }
            std::fs::write(dir.join(&file), bytes).map_err(|e| format!("{file} couldn't be saved: {e}"))?;
        }
        Ok(Some(dir.display().to_string()))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The saved game shelves, for the exporter.
#[tauri::command]
fn list_game_shelves(state: State<'_, AppState>) -> Vec<game_shelves::GameShelf> {
    game_shelves::list(&state.data_dir)
}

/// Saves a game shelf from the exporter, and returns it as saved (with its id when it is new).
#[tauri::command]
fn save_game_shelf(state: State<'_, AppState>, shelf: game_shelves::GameShelf) -> Result<game_shelves::GameShelf, String> {
    game_shelves::save(&state.data_dir, shelf, icons::is_store_art_url)
}

#[tauri::command]
fn delete_game_shelf(state: State<'_, AppState>, id: String) {
    game_shelves::delete(&state.data_dir, &id);
}

/// A game shelf with its achievements as the shelf draws them.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GameShelfView {
    shelf: game_shelves::GameShelf,
    /// The achievements on each level, top first; ones no longer found on this PC are left out.
    levels: Vec<Vec<ShelfItem>>,
    /// The game's banner as a `data:` URL, when it has one.
    banner: Option<String>,
    game_name: String,
    /// Minutes played across the game's copies, when their launchers record it.
    playtime: Option<u32>,
}

/// The game shelf `id` with its achievements filled in, for the exporter to draw.
#[tauri::command]
async fn get_game_shelf_view(state: State<'_, AppState>, id: String) -> Result<GameShelfView, String> {
    let shelf = game_shelves::list(&state.data_dir)
        .into_iter()
        .find(|s| s.id == id)
        .ok_or("That game shelf no longer exists.")?;
    let Unlocked { achievements, names, covers, playtimes, trophy_lists, .. } = load_unlocked(state.data_dir.clone()).await?;
    let found: Vec<Vec<Achievement>> = shelf
        .levels
        .iter()
        .map(|level| level.iter().filter_map(|key| achievements.iter().find(|a| key.matches(a)).cloned()).collect())
        .collect();
    let level_sizes: Vec<usize> = found.iter().map(Vec::len).collect();
    let mut items: Vec<Achievement> = found.into_iter().flatten().collect();
    resolve_names(&state, names, &items.iter().collect::<Vec<_>>()).await;
    state.rarity.fill(&state.client, &mut items).await;
    let known_names = state.names.lock().unwrap().clone();
    state.rarity.fill_emulators(&state.client, &mut items, &known_names, &trophy_lists).await;

    // The game's art comes from its first copy that has some.
    let mut banner = None;
    for key in &shelf.game_keys {
        let Some((source, game_id)) = key.split_once(':') else { continue };
        let Ok(source) = serde_json::from_value::<Source>(serde_json::Value::String(source.into())) else { continue };
        banner = icons::banner_data_url(&state.client, &state.cache_dir, source, game_id, covers.get(key).map(String::as_str)).await;
        if banner.is_some() {
            break;
        }
    }
    let game_name = items.first().map(|a| game_name(&state, a)).unwrap_or_else(|| shelf.name.clone());
    let played: u32 = shelf.game_keys.iter().filter_map(|key| playtimes.get(key)).sum();
    let mut items = shelf_items(&state, items, None).await.into_iter();
    let levels = level_sizes.into_iter().map(|size| items.by_ref().take(size).collect()).collect();
    Ok(GameShelfView { shelf, levels, banner, game_name, playtime: (played > 0).then_some(played) })
}

/// The pictures on the game's Steam store page, to choose a game shelf's backdrop from.
#[tauri::command]
async fn get_store_art(state: State<'_, AppState>, source: Source, game_id: String) -> Result<Vec<icons::StoreArt>, String> {
    Ok(icons::store_art(&state.client, &state.cache_dir, source, &game_id).await)
}

/// A store art picture as a `data:` URL, or `None` when it isn't one or can't be downloaded.
#[tauri::command]
async fn get_store_image(state: State<'_, AppState>, url: String) -> Result<Option<String>, String> {
    Ok(icons::store_image(&state.client, &state.cache_dir, &url).await)
}

/// Keeps a picture the user chose (base64) as a game shelf backdrop. Returns its name.
#[tauri::command]
async fn save_backdrop(state: State<'_, AppState>, image: String) -> Result<String, String> {
    // Base64 is a third larger than the bytes it holds.
    if image.len() > game_shelves::MAX_BACKDROP_BYTES / 3 * 4 + 4 {
        return Err("That picture is too large; choose one under 25 MB.".into());
    }
    let bytes = decode_base64(&image)?;
    let data_dir = state.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || game_shelves::save_backdrop(&data_dir, &bytes)).await.map_err(|e| e.to_string())?
}

/// A kept backdrop as a `data:` URL, or `None` when it is gone.
#[tauri::command]
async fn get_backdrop(state: State<'_, AppState>, name: String) -> Result<Option<String>, String> {
    let data_dir = state.data_dir.clone();
    let bytes = tauri::async_runtime::spawn_blocking(move || game_shelves::read_backdrop(&data_dir, &name))
        .await
        .map_err(|e| e.to_string())?;
    Ok(bytes.map(|bytes| icons::data_url(&bytes)))
}

#[tauri::command]
fn set_hit_rect(state: State<'_, AppState>, rect: HitRect) {
    *state.hit_rect.lock().unwrap() = Some(rect);
}

/// Shared images are kept this long, so a chat app still uploading one can read it.
const SHARE_KEEP: Duration = Duration::from_secs(24 * 60 * 60);

/// A file name for a shared image of the achievement `title`, safe on every platform.
fn share_file_name(title: &str) -> String {
    let name: String = title
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { ' ' })
        .collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = name.chars().take(60).collect();
    if name.is_empty() { "Achievement.png".into() } else { format!("{name}.png") }
}

/// An achievement's images, ready to drag out (`prepare_share`).
struct PreparedShare {
    /// The PNG, saved at `path`; kept to save it again if it has been cleared out since.
    png: Vec<u8>,
    path: PathBuf,
    /// What follows the cursor: straight RGBA rows, top first.
    preview: Vec<u8>,
    preview_width: u32,
    preview_height: u32,
    /// Whether it has been dragged out, so something may still be reading the file.
    shared: bool,
}

/// Where shared images are saved, each in a folder of its own.
fn share_dir() -> PathBuf {
    std::env::temp_dir().join("achievement-shelf-share")
}

/// Clears out images shared long enough ago that nothing is still reading them.
fn clean_old_shares() {
    let Ok(entries) = std::fs::read_dir(share_dir()) else { return };
    for entry in entries.flatten() {
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if old.is_some_and(|age| age > SHARE_KEEP) {
            let path = entry.path();
            let _ = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
        }
    }
}

/// Lets go of the images prepared as `ids`, deleting their files unless they were dragged out:
/// those are left for `clean_old_shares`, as an app they were dropped into may still read them.
#[tauri::command]
fn forget_shares(state: State<'_, AppState>, ids: Vec<String>) {
    let mut shares = state.shares.lock().unwrap();
    for id in ids {
        let Some(share) = shares.remove(&id) else { continue };
        if !share.shared {
            if let Some(folder) = share.path.parent() {
                let _ = std::fs::remove_dir_all(folder);
            }
        }
    }
}

/// The shelf keeps no more prepared images than this; it names the ones it lets go.
const MAX_SHARES: usize = 256;

/// Readies an achievement to be dragged out, ahead of the drag, so the drag itself only names
/// it: decodes `image` (a PNG of its slab and certificate, base64) and saves it to a temporary
/// file, and keeps `preview` (RGBA pixels, base64, `preview_width` wide) to show under the
/// cursor.
#[tauri::command]
async fn prepare_share(
    state: State<'_, AppState>,
    id: String,
    title: String,
    image: String,
    preview: String,
    preview_width: u32,
) -> Result<(), String> {
    use base64::Engine;
    if id.is_empty() || id.len() > 32 || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("the share id must be a short run of letters and digits".into());
    }
    let decode = |data: &str| base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| e.to_string());
    let png = decode(&image)?;
    let rgba = decode(&preview)?;
    let row = preview_width as usize * 4;
    if row == 0 || rgba.len() % row != 0 {
        return Err("the drag preview is not whole rows of pixels".into());
    }
    let preview_height = (rgba.len() / row) as u32;

    // Also run at startup; here too, for a shelf left running for days.
    clean_old_shares();
    // A folder of its own, so achievements with the same title don't share a file. The process
    // id keeps ids reused by a later run from writing over a file still being read.
    let path = share_dir().join(format!("{}-{id}", std::process::id())).join(share_file_name(&title));
    write_share(&path, &png)?;

    let mut shares = state.shares.lock().unwrap();
    if shares.len() >= MAX_SHARES && !shares.contains_key(&id) {
        return Err("too many achievement images are kept".into());
    }
    shares.insert(id, PreparedShare { png, path, preview: rgba, preview_width, preview_height, shared: false });
    Ok(())
}

fn write_share(path: &Path, png: &[u8]) -> Result<(), String> {
    std::fs::create_dir_all(path.parent().expect("share files sit in a folder")).map_err(|e| e.to_string())?;
    std::fs::write(path, png).map_err(|e| e.to_string())
}

/// Drags the achievement prepared as `id` out of the shelf as its image file, so it can be
/// dropped into a chat app such as Discord. Its preview is shown under the cursor, held by the
/// pixel at `hotspot`. Must be called while the mouse button is still down; the drag ends when
/// it is released, or hands the slab back to the shelf when the cursor comes back over `shelf`
/// (in the page's CSS px; `SHARE_RETURNED_EVENT`).
#[tauri::command]
async fn share_drag(
    window: WebviewWindow,
    state: State<'_, AppState>,
    id: String,
    hotspot: (i32, i32),
    swing: Option<share::Swing>,
    pixel_ratio: f64,
    shelf: HitRect,
) -> Result<(), String> {
    let finite = swing.is_none_or(|s| [s.angle, s.rate, s.speed].iter().all(|v| v.is_finite()));
    if !finite || !pixel_ratio.is_finite() || pixel_ratio <= 0.0 {
        return Err("the drag's swing is not a set of finite numbers".into());
    }
    let (path, preview) = {
        let mut shares = state.shares.lock().unwrap();
        let share = shares.get_mut(&id).ok_or("that achievement image is not prepared")?;
        share.shared = true;
        // Cleared out by a long-running shelf: saved again.
        if !share.path.exists() {
            write_share(&share.path, &share.png)?;
        }
        let preview = share::DragImage {
            rgba: share.preview.clone(),
            width: share.preview_width,
            height: share.preview_height,
            hotspot,
            swing,
            pixel_ratio,
        };
        (share.path.clone(), preview)
    };

    // The window stays put while dragging, so its place is read here rather than from inside
    // the drag loop, which holds up the event loop.
    let origin = window.inner_position().map_err(|e| e.to_string())?;
    let over_shelf: share::OverShelf = Box::new(move |x, y| {
        let (x, y) = ((x - origin.x) as f64 / pixel_ratio, (y - origin.y) as f64 / pixel_ratio);
        x >= shelf.x && x <= shelf.x + shelf.width && y >= shelf.y && y <= shelf.y + shelf.height
    });

    // The OS drag loop blocks until the drop, and must run on the UI thread.
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            let started = target.clone();
            let on_start = move || {
                let _ = started.emit_to(started.label(), SHARE_STARTED_EVENT, ());
            };
            match share::drag_file(&path, preview, over_shelf, on_start) {
                Ok(share::DragEnd::Returned { x, y, swing }) => {
                    // The shelf takes the mouse at once rather than at the hit test's next poll,
                    // so the slab carried there again follows the cursor from the start.
                    let _ = target.set_ignore_cursor_events(false);
                    let at = ((x - origin.x) as f64 / pixel_ratio, (y - origin.y) as f64 / pixel_ratio);
                    let _ = target.emit_to(target.label(), SHARE_RETURNED_EVENT, ShareReturned { x: at.0, y: at.1, swing });
                }
                ended => {
                    if let Err(e) = ended {
                        eprintln!("achievement-shelf: could not drag out the achievement: {e}");
                    }
                    let _ = target.emit_to(target.label(), SHARE_ENDED_EVENT, ());
                }
            }
        })
        .map_err(|e| e.to_string())
}

/// Called by the shelf once it draws a slab brought back to it; the slab carried off the shelf
/// until then goes.
#[tauri::command]
fn share_drag_shown() {
    share::release_carrier();
}

/// Sent to the shelf once the slab dragged out is carried off it, so it stops drawing its own.
const SHARE_STARTED_EVENT: &str = "share-drag-started";
/// Sent to the shelf when a slab dragged out is brought back over it with the button down.
const SHARE_RETURNED_EVENT: &str = "share-drag-returned";
/// Sent to the shelf when a drag out ends anywhere else: dropped, cancelled or failed.
const SHARE_ENDED_EVENT: &str = "share-drag-ended";

/// Where the cursor came back, in the shelf page's CSS px, and how the slab was swinging.
#[derive(Clone, Serialize)]
struct ShareReturned {
    x: f64,
    y: f64,
    swing: share::Swing,
}

/// The chosen display, or the main one if none was chosen or it is not connected.
fn shelf_monitor(window: &WebviewWindow, display: Option<&str>) -> tauri::Result<Option<Monitor>> {
    if let Some(name) = display {
        if let Some(m) = window.available_monitors()?.into_iter().find(|m| m.name().is_some_and(|n| n == name)) {
            return Ok(Some(m));
        }
    }
    Ok(match window.primary_monitor()? {
        Some(m) => Some(m),
        None => window.current_monitor()?,
    })
}

/// Page zoom at which a shelf of [`MAX_LEVELS`] levels fills the height of `monitor`'s work
/// area, with its top level at the top of the screen. This is the shelf's 100% size.
fn fit_zoom(monitor: &Monitor) -> f64 {
    let height = monitor.work_area().size.height as f64 / monitor.scale_factor();
    height / (MAX_LEVELS as f64 * ROW_HEIGHT)
}

/// Largest scale at which the settings' shelf, with its current levels and row length, still
/// fits `monitor`'s work area, up to [`MAX_SCALE`]. Fewer levels or shorter rows leave room to
/// draw the shelf larger than 100%.
fn max_scale(monitor: &Monitor, settings: &Settings) -> f64 {
    let area = monitor.work_area().size;
    let width = area.width as f64 / monitor.scale_factor();
    let height = area.height as f64 / monitor.scale_factor();
    let fit = (height / (settings.total_rows() as f64 * ROW_HEIGHT)).min(width / shelf_width(settings.per_row));
    (fit / fit_zoom(monitor)).clamp(MIN_SCALE, MAX_SCALE)
}

/// Share of the work area's width a shelf of the default row length takes before a size is chosen.
const DEFAULT_WIDTH_SHARE: f64 = 1.0 / 3.0;
/// Share of the work area's height the default shelf's levels take before a size is chosen.
const DEFAULT_HEIGHT_SHARE: f64 = 0.3;

/// Scale for a shelf whose size has not been chosen: the default shelf (one recent row and one
/// trophy row of the default length) takes a fixed share of `monitor`'s work area, so it reads
/// alike on every screen. It is worked out from the default layout, not the current one, so
/// adding rows or achievements grows the shelf rather than shrinking each achievement.
fn default_scale(monitor: &Monitor) -> f64 {
    let defaults = Settings::default();
    let area = monitor.work_area().size;
    let width = area.width as f64 / monitor.scale_factor() * DEFAULT_WIDTH_SHARE;
    let height = area.height as f64 / monitor.scale_factor() * DEFAULT_HEIGHT_SHARE;
    let zoom = (width / shelf_width(defaults.per_row)).min(height / (defaults.total_rows() as f64 * ROW_HEIGHT));
    zoom / fit_zoom(monitor)
}

/// The scale the shelf is drawn at on `monitor`: the chosen scale, or one sized for the display
/// if none was chosen, made smaller if the shelf would not fit at it.
fn shown_scale(monitor: &Monitor, settings: &Settings) -> f64 {
    let scale = settings.scale.unwrap_or_else(|| default_scale(monitor));
    scale.clamp(MIN_SCALE, max_scale(monitor, settings))
}

/// Width of a slab's icon in CSS pixels: `.slab-insert` in src/shelf.css less its padding.
const ICON_CSS_SIZE: f64 = 52.0;
/// How much a hovered slab grows: `HOVER_SCALE` in src/shelf.ts.
const HOVER_SCALE: f64 = 1.2;
/// Hovered icon width, in screen pixels, above which trophies get enlarged icons
/// (`icons::hd_icon_data_url`). Below it a typical 64-pixel icon is stretched less than 1.5
/// times, which barely shows, so the original is used.
const HD_ICONS_ABOVE: f64 = 96.0;

/// Whether a hovered icon on the shelf, drawn at its shown scale on `monitor`, is wider than
/// [`HD_ICONS_ABOVE`] screen pixels.
fn wants_hd_icons(monitor: &Monitor, settings: &Settings) -> bool {
    let zoom = shown_scale(monitor, settings) * fit_zoom(monitor);
    ICON_CSS_SIZE * HOVER_SCALE * zoom * monitor.scale_factor() > HD_ICONS_ABOVE
}

/// Zooms the page so the shelf is drawn at its shown scale on `monitor`. When that crosses
/// [`HD_ICONS_ABOVE`], the shelf is refreshed to switch its trophies' icons.
fn apply_zoom(window: &WebviewWindow, monitor: &Monitor, settings: &Settings) -> tauri::Result<()> {
    window.set_zoom(shown_scale(monitor, settings) * fit_zoom(monitor))?;
    if let Some(state) = window.try_state::<AppState>() {
        let hd = wants_hd_icons(monitor, settings);
        if state.hd_trophy_icons.swap(hd, Ordering::Relaxed) != hd {
            let _ = window.emit_to("main", watch::UPDATED_EVENT, ());
        }
    }
    Ok(())
}

/// Zooms the shelf for its scale on the chosen display, after moving the window there.
fn apply_scale(window: &WebviewWindow, settings: &Settings) -> tauri::Result<()> {
    match shelf_monitor(window, settings.display.as_deref())? {
        Some(monitor) => apply_zoom(window, &monitor, settings),
        None => Ok(()),
    }
}

/// Puts the window in the bottom-right corner of the chosen display, above the taskbar, and
/// zooms the page for the shelf scale.
///
/// The window fills the work area whatever the settings, since the shelf is never drawn larger
/// than fits it (see `max_scale`), and it is click-through outside the shelf. So changing the
/// scale or the levels only zooms or redraws the page. Resizing and moving the window instead
/// shows each step as a separate frame, and the shelf jumps around on every change.
fn place_window(window: &WebviewWindow, settings: &Settings) -> tauri::Result<()> {
    let Some(monitor) = shelf_monitor(window, settings.display.as_deref())? else {
        return Ok(());
    };
    let area = monitor.work_area();
    let width = area.size.width;
    let height = area.size.height;
    // Moves onto the display before sizing: crossing to a display with another scale makes
    // Windows rescale the window, which would undo a size set first. On the same display that
    // move would only make the shelf jump, so it is skipped.
    let same_display = window.current_monitor()?.is_some_and(|m| m.name() == monitor.name());
    if !same_display {
        window.set_position(area.position)?;
    }
    let size = PhysicalSize::new(width, height);
    if window.inner_size()? != size {
        window.set_size(size)?;
    }
    let position = PhysicalPosition::new(
        area.position.x + area.size.width as i32 - width as i32,
        area.position.y + area.size.height as i32 - height as i32,
    );
    if window.outer_position()? != position {
        window.set_position(position)?;
    }
    apply_zoom(window, &monitor, settings)
}

fn apply_layer(window: &WebviewWindow, on_top: bool) -> tauri::Result<()> {
    if on_top {
        window.set_always_on_bottom(false)?;
        window.set_always_on_top(true)
    } else {
        window.set_always_on_top(false)?;
        window.set_always_on_bottom(true)
    }
}

/// The window is transparent around the shelf. While the cursor is outside the shelf,
/// clicks go to whatever is behind it; over the shelf, the window takes the mouse.
/// The webview gets no mouse events while ignoring them, so this polls from here.
fn spawn_hit_test(window: WebviewWindow, hit_rect: Arc<Mutex<Option<HitRect>>>) {
    std::thread::spawn(move || {
        let mut last: Option<bool> = None;
        loop {
            std::thread::sleep(Duration::from_millis(50));
            let (Ok(cursor), Ok(origin)) = (window.cursor_position(), window.inner_position()) else {
                continue;
            };
            let x = cursor.x - origin.x as f64;
            let y = cursor.y - origin.y as f64;
            let inside = hit_rect.lock().unwrap().is_some_and(|r| {
                x >= r.x && x <= r.x + r.width && y >= r.y && y <= r.y + r.height
            });
            if last != Some(inside) && window.set_ignore_cursor_events(!inside).is_ok() {
                last = Some(inside);
            }
        }
    });
}

/// What `tauri-plugin-window-state` remembers of the secondary windows between openings.
fn window_state_flags() -> StateFlags {
    StateFlags::SIZE | StateFlags::POSITION | StateFlags::MAXIMIZED
}

/// Opens a secondary window, or brings it forward if it is already open. The window-state
/// plugin puts it back at the size and place it had when last closed.
fn open_window(app: &AppHandle, label: &str, page: &str, title: &str, size: (f64, f64), min: (f64, f64)) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window(label) {
        window.unminimize()?;
        return window.set_focus();
    }
    let window = WebviewWindowBuilder::new(app, label, WebviewUrl::App(page.into()))
        .title(title)
        .inner_size(size.0, size.1)
        .min_inner_size(min.0, min.1)
        .center()
        .build()?;
    window.set_zoom(ui_scale(app))?;
    // The plugin writes to disk only when the app exits, which a tray app may not do cleanly
    // (shutdown, quiet update installs), so each close saves too.
    let handle = app.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::Destroyed = event {
            let _ = handle.save_window_state(window_state_flags());
        }
    });
    Ok(())
}

fn open_picker(app: &AppHandle) -> tauri::Result<()> {
    open_picker_at(app, "picker.html")
}

/// Opens the picker at `page`, which may carry a query; an open picker is only brought forward.
fn open_picker_at(app: &AppHandle, page: &str) -> tauri::Result<()> {
    open_window(app, PICKER_LABEL, page, "Choose trophies", (860.0, 640.0), (520.0, 360.0))
}

fn open_exporter(app: &AppHandle) -> tauri::Result<()> {
    open_window(app, EXPORTER_LABEL, "exporter.html", "Export shelves", (1180.0, 760.0), (900.0, 560.0))
}

fn open_settings(app: &AppHandle) -> tauri::Result<()> {
    open_window(app, SETTINGS_LABEL, "settings.html", "Achievement Shelf settings", (420.0, 860.0), (380.0, 560.0))
}

/// Opens the notes window if an update just installed this version and its notes are kept.
fn show_release_notes(app: &AppHandle) {
    if app.state::<AppState>().release_notes.lock().unwrap().is_none() {
        return;
    }
    if let Err(e) = open_window(app, NOTES_LABEL, "notes.html", "What's new in Achievement Shelf", (440.0, 520.0), (360.0, 320.0)) {
        eprintln!("achievement-shelf: could not open the release notes: {e}");
    }
}

/// Dev builds only: shows the notes window with made-up notes.
fn preview_release_notes(app: &AppHandle) {
    let notes = "### New
- Drag achievements to reorder them on the shelf.
- A **bold** word and some `code`.

                 ### Improved
- The picker opens faster with many games installed.

                 ### Fixed
- The picker no longer crashes when a game has no achievements.";
    let version = app.package_info().version.to_string();
    *app.state::<AppState>().release_notes.lock().unwrap() =
        Some(release_notes::ReleaseNotes { version, notes: notes.to_owned() });
    show_release_notes(app);
}

/// The tray menu's check items, which mirror settings the settings window can also change.
struct TrayItems {
    on_top: CheckMenuItem<tauri::Wry>,
    autostart: CheckMenuItem<tauri::Wry>,
    menu: Menu<tauri::Wry>,
    /// Put at the top of `menu` once an update is offered (`offer_update`).
    install_update: MenuItem<tauri::Wry>,
    install_update_shown: AtomicBool,
}

/// What the settings window shows, and the shelf's levels and their limits for the picker's
/// drawing of the shelf.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingsView {
    rows: usize,
    trophy_rows: usize,
    max_levels: usize,
    per_row: usize,
    min_per_row: usize,
    max_per_row: usize,
    /// Name of the chosen display; empty for the main display.
    display: String,
    displays: Vec<DisplayOption>,
    scale: f64,
    min_scale: f64,
    max_scale: f64,
    /// Whether the shelf is sized for its display rather than at a chosen scale.
    scale_is_default: bool,
    on_top: bool,
    autostart: bool,
    discord_on: bool,
    discord: DiscordStatus,
    discord_choice: Option<DiscordChoice>,
    slide_secs: u64,
    min_slide_secs: u64,
    max_slide_secs: u64,
    discord_recent_override: bool,
    discord_recent_mins: u64,
    /// The times [`SettingsView::discord_recent_mins`] can be, in minutes.
    recent_mins: Vec<u64>,
    theme: Theme,
    ui_scale: f64,
    min_ui_scale: f64,
    max_ui_scale: f64,
}

/// A display the shelf can be put on, for the settings window's list.
#[derive(Clone, Serialize)]
struct DisplayOption {
    name: String,
    label: String,
}

/// The connected displays, left to right, plus the chosen one if it is not connected.
fn display_options(app: &AppHandle, chosen: Option<&str>) -> Vec<DisplayOption> {
    let mut monitors = app.available_monitors().unwrap_or_default();
    monitors.sort_by_key(|m| (m.position().x, m.position().y));
    let primary = app.primary_monitor().ok().flatten().and_then(|m| m.name().cloned());
    let mut options: Vec<DisplayOption> = monitors
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let name = m.name()?.clone();
            let size = m.size();
            let main = if primary.as_ref() == Some(&name) { " (main)" } else { "" };
            Some(DisplayOption { label: format!("Display {} \u{b7} {} \u{d7} {}{main}", i + 1, size.width, size.height), name })
        })
        .collect();
    if let Some(chosen) = chosen.filter(|c| !options.iter().any(|o| o.name == *c)) {
        options.push(DisplayOption { name: chosen.to_owned(), label: format!("{chosen} (not connected)") });
    }
    options
}

fn settings_view(app: &AppHandle) -> SettingsView {
    let settings = app.state::<AppState>().settings.lock().unwrap().clone();
    // The slider runs up to the largest scale the shelf fits its display at, and shows the
    // scale it is drawn at, which a longer shelf may hold below the chosen one.
    let monitor = app
        .get_webview_window("main")
        .and_then(|window| shelf_monitor(&window, settings.display.as_deref()).ok().flatten());
    let (scale, max_scale) = match &monitor {
        Some(m) => (shown_scale(m, &settings), max_scale(m, &settings)),
        None => (settings.scale.unwrap_or(1.0), MAX_SCALE),
    };
    SettingsView {
        display: settings.display.clone().unwrap_or_default(),
        displays: display_options(app, settings.display.as_deref()),
        rows: settings.rows,
        trophy_rows: settings.trophy_rows,
        max_levels: MAX_LEVELS,
        per_row: settings.per_row,
        min_per_row: MIN_PER_ROW,
        max_per_row: MAX_PER_ROW,
        scale,
        min_scale: MIN_SCALE,
        max_scale,
        scale_is_default: settings.scale.is_none(),
        on_top: settings.on_top,
        autostart: app.autolaunch().is_enabled().unwrap_or(false),
        discord_on: settings.discord_on,
        discord: settings.discord_mode,
        discord_choice: settings.discord_choice.clone(),
        slide_secs: settings.slide_secs,
        min_slide_secs: MIN_SLIDE_SECS,
        max_slide_secs: MAX_SLIDE_SECS,
        discord_recent_override: settings.discord_recent_override,
        discord_recent_mins: settings.discord_recent_mins,
        recent_mins: RECENT_MINS.to_vec(),
        theme: settings.theme,
        ui_scale: settings.ui_scale,
        min_ui_scale: MIN_UI_SCALE,
        max_ui_scale: MAX_UI_SCALE,
    }
}

/// Brings the tray checks and an open settings window in line with the current settings.
fn settings_changed(app: &AppHandle) {
    let view = settings_view(app);
    if let Some(tray) = app.try_state::<TrayItems>() {
        let _ = tray.on_top.set_checked(view.on_top);
        let _ = tray.autostart.set_checked(view.autostart);
    }
    let _ = app.emit(SETTINGS_EVENT, view);
}

/// Sets the trophy and recent levels and the achievements on each, all at once, so a change of
/// several levels redraws the shelf and the picker once.
fn set_levels(app: &AppHandle, trophy_rows: usize, rows: usize, per_row: usize) {
    let state = app.state::<AppState>();
    {
        let mut settings = state.settings.lock().unwrap();
        if !settings.set_levels(trophy_rows, rows, per_row) {
            return;
        }
        settings.save(&state.settings_path);
        emit_layout(app, &settings);
        rezoom(app, &settings);
    }
    // Redraws the shelf and updates the picker's trophy capacity and rails.
    let _ = app.emit(watch::UPDATED_EVENT, ());
    settings_changed(app);
}

fn emit_layout(app: &AppHandle, settings: &Settings) {
    let layout = serde_json::json!({
        "rows": settings.rows,
        "trophyRows": settings.trophy_rows,
        "perRow": settings.per_row,
    });
    let _ = app.emit(LAYOUT_EVENT, layout);
}

/// Moves the shelf to the named display; an empty name means the main display.
fn set_display(app: &AppHandle, name: String) {
    let state = app.state::<AppState>();
    {
        let mut settings = state.settings.lock().unwrap();
        settings.display = Some(name).filter(|n| !n.is_empty());
        settings.save(&state.settings_path);
        if let Some(window) = app.get_webview_window("main") {
            if let Err(e) = place_window(&window, &settings) {
                eprintln!("achievement-shelf: could not move the shelf: {e}");
            }
        }
    }
    settings_changed(app);
}

/// Zooms the shelf for its scale, which the shelf's levels and row length limit.
fn rezoom(app: &AppHandle, settings: &Settings) {
    if let Some(window) = app.get_webview_window("main") {
        if let Err(e) = apply_scale(&window, settings) {
            eprintln!("achievement-shelf: could not resize the shelf: {e}");
        }
    }
}

/// Resizes the shelf to `scale` times its normal size, or with `None` back to the size for its display.
fn set_scale(app: &AppHandle, scale: Option<f64>) {
    let state = app.state::<AppState>();
    {
        let mut settings = state.settings.lock().unwrap();
        match scale {
            Some(scale) => settings.set_scale(scale),
            None => settings.reset_scale(),
        }
        settings.save(&state.settings_path);
        rezoom(app, &settings);
    }
    settings_changed(app);
}

fn set_on_top(app: &AppHandle, value: bool) {
    let state = app.state::<AppState>();
    {
        let mut settings = state.settings.lock().unwrap();
        settings.on_top = value;
        settings.save(&state.settings_path);
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = apply_layer(&window, value);
    }
    settings_changed(app);
}

/// Themes every window, open and future. Windows' title bars follow it, and so does each
/// page's `prefers-color-scheme`, which the window styles switch on. With no theme set, both
/// follow the Windows app theme as it changes.
fn apply_theme(app: &AppHandle, theme: Theme) {
    app.set_theme(match theme {
        Theme::Dark => Some(tauri::Theme::Dark),
        Theme::Light => Some(tauri::Theme::Light),
        Theme::System => None,
    });
}

fn set_theme(app: &AppHandle, theme: Theme) {
    let state = app.state::<AppState>();
    {
        let mut settings = state.settings.lock().unwrap();
        settings.theme = theme;
        settings.save(&state.settings_path);
    }
    apply_theme(app, theme);
    settings_changed(app);
}

fn ui_scale(app: &AppHandle) -> f64 {
    app.state::<AppState>().settings.lock().unwrap().ui_scale
}

/// Zooms every open window but the shelf, which is zoomed for its own scale. Windows opened
/// later are zoomed as they open (`open_window`, `open_update_window`).
fn apply_ui_scale(app: &AppHandle, scale: f64) {
    for (label, window) in app.webview_windows() {
        if label != "main" {
            if let Err(e) = window.set_zoom(scale) {
                eprintln!("achievement-shelf: could not zoom the {label} window: {e}");
            }
        }
    }
}

/// Sets the zoom of the app's windows, or with `None` puts it back to normal.
fn set_ui_scale(app: &AppHandle, scale: Option<f64>) {
    let state = app.state::<AppState>();
    let scale = {
        let mut settings = state.settings.lock().unwrap();
        settings.set_ui_scale(scale.unwrap_or(DEFAULT_UI_SCALE));
        settings.save(&state.settings_path);
        settings.ui_scale
    };
    apply_ui_scale(app, scale);
    settings_changed(app);
}

/// Puts every setting back to its default and redraws the shelf with them. Trophies stay, and
/// so does Start with Windows, which lives in Windows rather than in the settings.
fn reset_all(app: &AppHandle) {
    let state = app.state::<AppState>();
    let (theme, ui_scale) = {
        let mut settings = state.settings.lock().unwrap();
        settings.reset();
        settings.save(&state.settings_path);
        emit_layout(app, &settings);
        if let Some(window) = app.get_webview_window("main") {
            if let Err(e) = place_window(&window, &settings) {
                eprintln!("achievement-shelf: could not move the shelf: {e}");
            }
            let _ = apply_layer(&window, settings.on_top);
        }
        (settings.theme, settings.ui_scale)
    };
    apply_theme(app, theme);
    apply_ui_scale(app, ui_scale);
    // Redraws the shelf and updates the picker's trophy capacity and rails.
    let _ = app.emit(watch::UPDATED_EVENT, ());
    settings_changed(app);
}

fn set_autostart(app: &AppHandle, value: bool) -> Result<(), String> {
    let manager = app.autolaunch();
    let result = if value { manager.enable() } else { manager.disable() };
    // Shows the real state either way, so a failed change does not leave a wrong check.
    settings_changed(app);
    result.map_err(|e| format!("Could not change Start with Windows: {e}"))
}

/// What's new in this version, for the notes window. `None` unless an update just installed it
/// (or a dev build is previewing the window).
#[tauri::command]
fn get_release_notes(state: State<'_, AppState>) -> Option<release_notes::ReleaseNotes> {
    state.release_notes.lock().unwrap().clone()
}

#[tauri::command]
fn get_settings(app: AppHandle) -> SettingsView {
    settings_view(&app)
}

/// Sets the shelf's levels from the picker's drawing of the shelf.
#[tauri::command]
fn set_shelf_levels(app: AppHandle, trophy_rows: usize, rows: usize, per_row: usize) -> SettingsView {
    set_levels(&app, trophy_rows, rows, per_row);
    settings_view(&app)
}

#[tauri::command]
fn set_shelf_display(app: AppHandle, name: String) -> SettingsView {
    set_display(&app, name);
    settings_view(&app)
}

#[tauri::command]
fn set_shelf_scale(app: AppHandle, scale: f64) -> SettingsView {
    set_scale(&app, Some(scale));
    settings_view(&app)
}

#[tauri::command]
fn reset_shelf_scale(app: AppHandle) -> SettingsView {
    set_scale(&app, None);
    settings_view(&app)
}

#[tauri::command]
fn set_keep_on_top(app: AppHandle, value: bool) -> SettingsView {
    set_on_top(&app, value);
    settings_view(&app)
}

/// Turns the user's Discord status on or off.
#[tauri::command]
fn set_discord_on(app: AppHandle, state: State<'_, AppState>, on: bool) -> SettingsView {
    update_discord(&app, &state, |settings| settings.discord_on = on);
    settings_view(&app)
}

/// Changes what the user's Discord status shows while it is on. A chosen achievement can be
/// picked before one is chosen, which the trophy picker does (`set_discord_choice`): the status
/// stays empty until then.
#[tauri::command]
fn set_discord_status(app: AppHandle, state: State<'_, AppState>, status: DiscordStatus) -> SettingsView {
    update_discord(&app, &state, |settings| settings.discord_mode = status);
    settings_view(&app)
}

/// Changes how long each trophy stays in a Discord slideshow.
#[tauri::command]
fn set_discord_slide_secs(app: AppHandle, state: State<'_, AppState>, secs: u64) -> SettingsView {
    update_discord(&app, &state, |settings| settings.set_slide_secs(secs));
    settings_view(&app)
}

/// Changes whether a new unlock takes over the Discord status for `mins` after it was unlocked.
#[tauri::command]
fn set_discord_recent(app: AppHandle, state: State<'_, AppState>, takeover: bool, mins: u64) -> SettingsView {
    update_discord(&app, &state, |settings| {
        settings.discord_recent_override = takeover;
        settings.set_recent_mins(mins);
    });
    settings_view(&app)
}

/// Shows `choice` on Discord from now on.
#[tauri::command]
fn set_discord_choice(app: AppHandle, state: State<'_, AppState>, choice: DiscordChoice) {
    update_discord(&app, &state, |settings| {
        settings.discord_choice = Some(choice);
        settings.discord_on = true;
        settings.discord_mode = DiscordStatus::Chosen;
    });
}

fn update_discord(app: &AppHandle, state: &AppState, change: impl FnOnce(&mut Settings)) {
    {
        let mut settings = state.settings.lock().unwrap();
        change(&mut settings);
        settings.save(&state.settings_path);
    }
    // The shelf reloads, and sets or clears the status as it does (`get_shelf`).
    let _ = app.emit(watch::UPDATED_EVENT, ());
    settings_changed(app);
}

#[tauri::command]
fn set_app_theme(app: AppHandle, theme: Theme) -> SettingsView {
    set_theme(&app, theme);
    settings_view(&app)
}

#[tauri::command]
fn set_app_ui_scale(app: AppHandle, scale: f64) -> SettingsView {
    set_ui_scale(&app, Some(scale));
    settings_view(&app)
}

/// Steps the zoom of the app's windows up (`steps` > 0) or down, or with 0 puts it back to
/// normal: the Ctrl +, Ctrl − and Ctrl 0 shortcuts in each window.
#[tauri::command]
fn step_app_ui_scale(app: AppHandle, steps: i32) -> SettingsView {
    let scale = (steps != 0).then(|| ui_scale(&app) + f64::from(steps) * UI_SCALE_STEP);
    set_ui_scale(&app, scale);
    settings_view(&app)
}

#[tauri::command]
fn reset_settings(app: AppHandle) -> SettingsView {
    reset_all(&app);
    settings_view(&app)
}

/// The signed-in RetroAchievements username, if any.
#[tauri::command]
async fn retro_account() -> Option<String> {
    tauri::async_runtime::spawn_blocking(retro::username).await.ok().flatten()
}

/// Signs in to RetroAchievements and starts syncing; returns the username.
#[tauri::command]
async fn retro_connect(state: State<'_, AppState>, username: String, api_key: String) -> Result<String, String> {
    let username = retro::connect(&state.client, &state.data_dir, &username, &api_key).await?;
    state.retro.sync_now();
    Ok(username)
}

/// Opens the RetroAchievements page that shows the user's Web API key.
#[tauri::command]
fn retro_open_key_page() -> Result<(), String> {
    retro::open_key_page()
}

#[tauri::command]
fn retro_disconnect(app: AppHandle, state: State<'_, AppState>) {
    retro::disconnect(&state.data_dir);
    let _ = app.emit(watch::UPDATED_EVENT, ());
}

#[derive(Serialize)]
struct XboxAccountView {
    /// Whether this build can sign in to Xbox at all.
    available: bool,
    gamertag: Option<String>,
}

#[tauri::command]
async fn xbox_account() -> XboxAccountView {
    let gamertag = tauri::async_runtime::spawn_blocking(xbox::gamertag).await.ok().flatten();
    XboxAccountView { available: xbox::available(), gamertag }
}

/// Signs in to Xbox in the user's browser and starts syncing; returns the gamertag.
#[tauri::command]
async fn xbox_connect(state: State<'_, AppState>) -> Result<String, String> {
    let gamertag = xbox::connect(&state.client, &state.data_dir).await?;
    state.xbox.sync_now();
    Ok(gamertag)
}

/// Stops a sign-in that is waiting for the browser.
#[tauri::command]
fn xbox_cancel() {
    xbox::cancel_sign_in();
}

#[tauri::command]
fn xbox_disconnect(app: AppHandle, state: State<'_, AppState>) {
    xbox::disconnect(&state.data_dir);
    let _ = app.emit(watch::UPDATED_EVENT, ());
}

/// The signed-in Epic display name, if any.
#[tauri::command]
async fn epic_account() -> Option<String> {
    tauri::async_runtime::spawn_blocking(epic::display_name).await.ok().flatten()
}

/// Signs in to Epic in a window of the app and starts syncing; returns the display name.
#[tauri::command]
async fn epic_connect(app: AppHandle, state: State<'_, AppState>) -> Result<String, String> {
    let name = epic::connect(&app, &state.client, &state.data_dir).await?;
    state.epic.sync_now();
    Ok(name)
}

/// Stops a sign-in by closing its window.
#[tauri::command]
fn epic_cancel(app: AppHandle) {
    epic::cancel_sign_in(&app);
}

#[tauri::command]
fn epic_disconnect(app: AppHandle, state: State<'_, AppState>) {
    epic::disconnect(&app, &state.data_dir);
    let _ = app.emit(watch::UPDATED_EVENT, ());
}

/// Whether a Steam Community sign-in, used to post shelves to the profile, is kept.
#[tauri::command]
fn steam_community_signed_in(state: State<'_, AppState>) -> bool {
    steam::community::has_session(&state.data_dir)
}

/// Whether an earlier post left pictures on the Steam profile that the next post replaces.
#[tauri::command]
fn steam_community_has_posted(state: State<'_, AppState>) -> bool {
    steam::community::has_posted(&state.data_dir)
}

/// Signs out of Steam Community, forgetting its cookies.
#[tauri::command]
fn steam_community_disconnect(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    steam::community::disconnect(&app, &state.data_dir)
}

/// The signed-in PlayStation online ID, if any.
#[tauri::command]
async fn psn_account() -> Option<String> {
    tauri::async_runtime::spawn_blocking(psn::online_id).await.ok().flatten()
}

/// Signs in to PlayStation in a window of the app and starts syncing; returns the online ID.
#[tauri::command]
async fn psn_connect(app: AppHandle, state: State<'_, AppState>) -> Result<String, String> {
    let name = psn::connect(&app, &state.client, &state.data_dir).await?;
    state.psn.sync_now();
    Ok(name)
}

/// Stops a sign-in by closing its window.
#[tauri::command]
fn psn_cancel(app: AppHandle) {
    psn::cancel_sign_in(&app);
}

#[tauri::command]
fn psn_disconnect(app: AppHandle, state: State<'_, AppState>) {
    psn::disconnect(&app, &state.data_dir);
    let _ = app.emit(watch::UPDATED_EVENT, ());
}

/// The signed-in Rockstar Games nickname, if any.
#[tauri::command]
async fn rockstar_account(state: State<'_, AppState>) -> Result<Option<rockstar::AccountView>, String> {
    let data_dir = state.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || rockstar::account_view(&data_dir)).await.map_err(|e| e.to_string())
}

/// Signs in to Rockstar Games Social Club in a window of the app and starts syncing; returns the
/// account.
#[tauri::command]
async fn rockstar_connect(app: AppHandle, state: State<'_, AppState>) -> Result<rockstar::AccountView, String> {
    let account = rockstar::connect(&app, &state.data_dir).await?;
    state.rockstar.sync_now();
    Ok(account)
}

/// Stops a sign-in by closing its window.
#[tauri::command]
fn rockstar_cancel(app: AppHandle) {
    rockstar::cancel_sign_in(&app);
}

#[tauri::command]
fn rockstar_disconnect(app: AppHandle, state: State<'_, AppState>) {
    rockstar::disconnect(&app, &state.data_dir);
    let _ = app.emit(watch::UPDATED_EVENT, ());
}

#[tauri::command]
fn set_start_with_windows(app: AppHandle, value: bool) -> Result<SettingsView, String> {
    set_autostart(&app, value)?;
    Ok(settings_view(&app))
}

/// Re-reads every launcher, from the tray menu or the shelf's right-click wheel.
fn refresh_now(app: &AppHandle) {
    icons::forget_misses();
    let state = app.state::<AppState>();
    state.retro.sync_now();
    state.xbox.sync_now();
    state.epic.sync_now();
    state.psn.sync_now();
    state.rockstar.sync_now();
    let _ = app.emit(watch::UPDATED_EVENT, ());
}

fn on_menu_event(app: &AppHandle, event: MenuEvent) {
    match event.id().as_ref() {
        "refresh" => refresh_now(app),
        "choose_trophies" => {
            if let Err(e) = open_picker(app) {
                eprintln!("achievement-shelf: could not open the trophy picker: {e}");
            }
        }
        "export" => {
            if let Err(e) = open_exporter(app) {
                eprintln!("achievement-shelf: could not open the exporter: {e}");
            }
        }
        "settings" => {
            if let Err(e) = open_settings(app) {
                eprintln!("achievement-shelf: could not open settings: {e}");
            }
        }
        // A check item has already toggled itself when the event arrives.
        id @ ("on_top" | "autostart") => {
            let Some(tray) = app.try_state::<TrayItems>() else { return };
            if id == "on_top" {
                set_on_top(app, tray.on_top.is_checked().unwrap_or(false));
            } else if let Err(e) = set_autostart(app, tray.autostart.is_checked().unwrap_or(false)) {
                eprintln!("achievement-shelf: {e}");
            }
        }
        "install_update" => install_available_update(app),
        "preview_update" => preview_update_window(app.clone()),
        "preview_update_offer" => offer_update(app, "0.0.0-preview".into(), None),
        "preview_notes" => preview_release_notes(app),
        "quit" => app.exit(0),
        _ => {}
    }
}

fn build_tray(app: &AppHandle, settings: &Settings) -> tauri::Result<()> {
    let refresh = MenuItem::with_id(app, "refresh", "Refresh", true, None::<&str>)?;
    let choose_trophies = MenuItem::with_id(app, "choose_trophies", "Choose trophies...", true, None::<&str>)?;
    // Posting to Steam goes through the exporter, so the picture is seen before it is public.
    let export = MenuItem::with_id(app, "export", "Export or post to Steam...", true, None::<&str>)?;
    let open_settings = MenuItem::with_id(app, "settings", "Settings...", true, None::<&str>)?;
    let on_top = CheckMenuItem::with_id(app, "on_top", "Keep above other windows", true, settings.on_top, None::<&str>)?;
    let autostart_enabled = app.autolaunch().is_enabled().unwrap_or(false);
    let autostart = CheckMenuItem::with_id(app, "autostart", "Start with Windows", true, autostart_enabled, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    // Dev builds never check for updates, so this is the way to see the update and notes windows.
    let previews = if cfg!(debug_assertions) {
        Some((
            MenuItem::with_id(app, "preview_update", "Preview update window", true, None::<&str>)?,
            MenuItem::with_id(app, "preview_update_offer", "Preview update available", true, None::<&str>)?,
            MenuItem::with_id(app, "preview_notes", "Preview release notes", true, None::<&str>)?,
        ))
    } else {
        None
    };
    // Windows first, then the switches, then the one-off actions.
    let menu = Menu::with_items(
        app,
        &[
            &choose_trophies,
            &export,
            &open_settings,
            &PredefinedMenuItem::separator(app)?,
            &on_top,
            &autostart,
            &PredefinedMenuItem::separator(app)?,
            &refresh,
            &PredefinedMenuItem::separator(app)?,
        ],
    )?;
    if let Some((update, offer, notes)) = &previews {
        menu.append_items(&[update, offer, notes, &PredefinedMenuItem::separator(app)?])?;
    }
    menu.append(&quit)?;

    let mut tray = TrayIconBuilder::with_id("main").tooltip("Achievement Shelf").menu(&menu);
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    let install_update = MenuItem::with_id(app, "install_update", "Install update", true, None::<&str>)?;
    app.manage(TrayItems { on_top, autostart, menu: menu.clone(), install_update, install_update_shown: AtomicBool::new(false) });
    tray.on_menu_event(on_menu_event).build(app)?;
    Ok(())
}

/// Folders to watch for new unlocks, one or more per installed launcher.
fn watch_targets(data_dir: &Path) -> Vec<watch::Target> {
    let mut targets = Vec::new();
    match SteamPaths::locate() {
        Ok(paths) => targets.push(watch::Target {
            dir: paths.stats_dir(),
            relevant: |name| name.starts_with("UserGameStats_"),
            changed: Box::new(|| true),
        }),
        Err(e) => eprintln!("achievement-shelf: {e}"),
    }
    match GogPaths::locate() {
        Ok(gog) => {
            let mut last = gog.fingerprint();
            targets.push(watch::Target {
                dir: gog.storage_dir(),
                // Galaxy writes to the `-wal` file first, then folds it into the database.
                relevant: |name| name.starts_with(gog::DB_FILE_NAME),
                changed: Box::new(move || {
                    let now = gog.fingerprint();
                    now != std::mem::replace(&mut last, now.clone())
                }),
            });
        }
        Err(e) => eprintln!("achievement-shelf: {e}"),
    }
    if let Ok(ubisoft) = UbisoftPaths::locate() {
        // The launcher appends a record to `<product>.spool` the moment an achievement unlocks.
        for dir in ubisoft.spool_dirs() {
            targets.push(watch::Target {
                dir,
                relevant: |name| name.to_ascii_lowercase().ends_with(".spool"),
                changed: Box::new(|| true),
            });
        }
    }
    if let Ok(ea) = EaPaths::locate(data_dir) {
        let mut last = ea.fingerprint();
        let mut tail = ea.tail();
        targets.push(watch::Target {
            dir: ea.logs.clone(),
            relevant: |name| name.starts_with(ea::LOG_PREFIX),
            changed: Box::new(move || {
                if !tail.has_news() {
                    return false;
                }
                let now = ea.fingerprint();
                now != std::mem::replace(&mut last, now)
            }),
        });
    }
    targets
}

/// The app was called Steam Shelf before, with this identifier for its config folder.
const OLD_IDENTIFIER: &str = "dev.steamshelf.app";
const OLD_PRODUCT_NAME: &str = "Steam Shelf";

/// Copies settings from the old config folder on the first run after the rename.
fn migrate_old_settings(settings_path: &Path) {
    if settings_path.exists() {
        return;
    }
    let Some(old) =
        settings_path.parent().and_then(Path::parent).map(|dir| dir.join(OLD_IDENTIFIER).join("settings.json"))
    else {
        return;
    };
    if !old.is_file() {
        return;
    }
    if let Some(parent) = settings_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(e) = std::fs::copy(&old, settings_path) {
        eprintln!("achievement-shelf: could not copy settings from {}: {e}", old.display());
    }
}

/// Autostart is registered under the product name. Moves an entry left by the old name.
#[cfg(windows)]
fn migrate_old_autostart(app: &AppHandle) {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE};
    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    let hkcu = winreg::RegKey::predef(HKEY_CURRENT_USER);
    let Ok(run) = hkcu.open_subkey_with_flags(RUN, KEY_QUERY_VALUE | KEY_SET_VALUE) else {
        return;
    };
    if run.get_raw_value(OLD_PRODUCT_NAME).is_err() {
        return;
    }
    let _ = run.delete_value(OLD_PRODUCT_NAME);
    if let Ok(approved) = hkcu.open_subkey_with_flags(APPROVED, KEY_SET_VALUE) {
        let _ = approved.delete_value(OLD_PRODUCT_NAME);
    }
    if let Err(e) = app.autolaunch().enable() {
        eprintln!("achievement-shelf: could not move autostart to the new name: {e}");
    }
}

#[cfg(not(windows))]
fn migrate_old_autostart(_app: &AppHandle) {}

/// Where the update check is up to, sent to the update window as [`UPDATE_EVENT`]. The window
/// starts out showing the check itself.
#[derive(Clone, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
enum UpdateStatus {
    Downloading { version: String, downloaded: u64, total: Option<u64> },
    Installing,
    Failed,
}

/// Opens the small window that shows the update check, and any update downloading and
/// installing, centred on the shelf. Given the `version` already found, it starts out showing
/// that version downloading rather than the check.
fn open_update_window(app: &AppHandle, version: Option<&str>) -> tauri::Result<WebviewWindow> {
    let page = match version {
        // Semver needs no escaping in a query, except `+`, which would read as a space.
        Some(version) => format!("updater.html?version={}", version.replace('+', "%2B")),
        None => "updater.html".into(),
    };
    let window = WebviewWindowBuilder::new(app, UPDATE_LABEL, WebviewUrl::App(page.into()))
        .title("Achievement Shelf")
        .inner_size(360.0, 150.0)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .visible(false)
        .build()?;
    window.set_zoom(ui_scale(app))?;

    let settings = app.state::<AppState>().settings.lock().unwrap().clone();
    let shelf = app.get_webview_window("main");
    if let Some(monitor) = shelf_monitor(shelf.as_ref().unwrap_or(&window), settings.display.as_deref())? {
        let area = monitor.work_area();
        // Moves onto the display first: crossing to one with another scale resizes the window.
        window.set_position(area.position)?;
        let size = window.outer_size()?;
        // The shelves sit in the work area's bottom-right corner, at the page's zoom (see
        // `place_window` and `apply_zoom`). Worked out here rather than asked of the shelf
        // page, which may not have drawn yet while its window is hidden.
        let px = monitor.scale_factor() * shown_scale(&monitor, &settings) * fit_zoom(&monitor);
        let shelf_width = shelf_width(settings.per_row) * px;
        let shelf_height = settings.total_rows() as f64 * ROW_HEIGHT * px;
        let (right, bottom) = (area.position.x + area.size.width as i32, area.position.y + area.size.height as i32);
        let x = (right as f64 - (shelf_width + size.width as f64) / 2.0).round() as i32;
        let y = (bottom as f64 - (shelf_height + size.height as f64) / 2.0).round() as i32;
        // Kept on screen, clear of the taskbar, even over a short shelf.
        window.set_position(PhysicalPosition::new(
            x.clamp(area.position.x, (right - size.width as i32).max(area.position.x)),
            y.clamp(area.position.y, (bottom - size.height as i32).max(area.position.y)),
        ))?;
    }
    window.show()?;
    Ok(window)
}

/// Waits without holding up the async runtime.
async fn pause(duration: Duration) {
    let _ = tauri::async_runtime::spawn_blocking(move || std::thread::sleep(duration)).await;
}

/// Dev builds only: opens the update window where a real check would, and plays it through
/// the check, a made-up download, the installing step, and the failure message. Nothing is
/// downloaded.
fn preview_update_window(app: AppHandle) {
    if app.get_webview_window(UPDATE_LABEL).is_some() {
        return;
    }
    let window = match open_update_window(&app, None) {
        Ok(window) => window,
        Err(e) => return eprintln!("achievement-shelf: could not open the update window: {e}"),
    };
    std::thread::spawn(move || {
        let send = |status: UpdateStatus| {
            let _ = app.emit_to(UPDATE_LABEL, UPDATE_EVENT, status);
        };
        let pause = |ms| std::thread::sleep(Duration::from_millis(ms));
        pause(2000);
        let total = 8_800_000u64;
        for step in 0..=50 {
            let downloaded = total * step / 50;
            send(UpdateStatus::Downloading { version: "0.0.0-preview".into(), downloaded, total: Some(total) });
            pause(80);
        }
        send(UpdateStatus::Installing);
        pause(2500);
        send(UpdateStatus::Failed);
        pause(5000);
        let _ = window.close();
    });
}

/// Checks GitHub Releases for a newer signed build and installs it, with the update window
/// showing the check and the update's progress. The installer runs silently, closes the app,
/// and starts it again. With no update, or if anything fails, the shelf appears instead.
fn spawn_update_check(app: AppHandle) {
    use tauri_plugin_updater::UpdaterExt;
    tauri::async_runtime::spawn(async move {
        let opened = Instant::now();
        let window = open_update_window(&app, None)
            .map_err(|e| eprintln!("achievement-shelf: could not open the update window: {e}"))
            .ok();
        // Closes the update window and shows the shelf in its place.
        let finish = |window: Option<WebviewWindow>| {
            if let Some(window) = window {
                let _ = window.close();
            }
            if let Some(shelf) = app.get_webview_window("main") {
                if let Err(e) = shelf.show() {
                    eprintln!("achievement-shelf: could not show the shelf: {e}");
                }
            }
            show_release_notes(&app);
        };

        // The shelf waits for this check, so it gets a short limit.
        let checked = match app.updater_builder().timeout(UPDATE_CHECK_TIMEOUT).build() {
            Ok(updater) => updater.check().await,
            Err(e) => Err(e),
        };
        let update = match checked {
            Ok(Some(update)) => update,
            result => {
                if let Err(e) = result {
                    eprintln!("achievement-shelf: update check failed: {e}");
                }
                // A quick check would only flash the window; it stays up long enough to read.
                if let Some(rest) = UPDATE_CHECK_MIN_SHOWN.checked_sub(opened.elapsed()) {
                    pause(rest).await;
                }
                finish(window);
                return spawn_update_watch(app.clone());
            }
        };
        if let Err(e) = download_and_install(&app, update).await {
            eprintln!("achievement-shelf: update failed: {e}");
            let _ = app.emit_to(UPDATE_LABEL, UPDATE_EVENT, UpdateStatus::Failed);
            pause(Duration::from_secs(5)).await;
            finish(window);
            return spawn_update_watch(app.clone());
        }
        // Windows exits inside `install`; elsewhere the new version is in place now.
        app.restart();
    });
}

/// Downloads `update` and installs it, with the update window showing its progress. On
/// Windows the installer closes the app inside `install`; elsewhere the caller restarts it.
async fn download_and_install(app: &AppHandle, mut update: tauri_plugin_updater::Update) -> tauri_plugin_updater::Result<()> {
    // The limit covers the download too, which can take longer on a slow connection.
    update.timeout = None;
    eprintln!("achievement-shelf: installing update {}", update.version);
    let send = |status: UpdateStatus| {
        let _ = app.emit_to(UPDATE_LABEL, UPDATE_EVENT, status);
    };

    // Chunks arrive many times a second; only send whole-percent steps.
    let version = update.version.clone();
    let mut downloaded = 0u64;
    let mut last_step = None;
    let result = update
        .download(
            |chunk, total| {
                downloaded += chunk as u64;
                let step = total.map(|t| downloaded * 100 / t.max(1)).unwrap_or(downloaded >> 18);
                if last_step != Some(step) {
                    last_step = Some(step);
                    send(UpdateStatus::Downloading { version: version.clone(), downloaded, total });
                }
            },
            || send(UpdateStatus::Installing),
        )
        .await;
    let data_dir = app.state::<AppState>().data_dir.clone();
    let result = match result {
        Ok(bytes) => {
            // Lets the window show "Installing" before the installer closes the app.
            pause(Duration::from_millis(900)).await;
            // Saved first: on Windows the installer closes the app inside `install`.
            release_notes::save(&data_dir, &update.version, update.body.as_deref());
            update.install(bytes)
        }
        Err(e) => Err(e),
    };
    if result.is_err() {
        release_notes::discard(&data_dir);
    }
    result
}

/// A newer version found while the shelf runs, waiting for the user to install it.
#[derive(Clone)]
struct AvailableUpdate {
    version: String,
    /// `None` for the dev builds' made-up update, which plays the preview window instead.
    update: Option<tauri_plugin_updater::Update>,
}

/// Sent to every window with an [`AvailableUpdateView`] when an update is found while the shelf runs.
const UPDATE_AVAILABLE_EVENT: &str = "update-available";

#[derive(Clone, Serialize)]
struct AvailableUpdateView {
    version: String,
}

/// Checks for updates every [`UPDATE_RECHECK_INTERVAL`] while the shelf runs, and offers what
/// it finds ([`offer_update`]). The shelf often runs for days, so a release would otherwise wait
/// for the next start.
fn spawn_update_watch(app: AppHandle) {
    use tauri_plugin_updater::UpdaterExt;
    std::thread::spawn(move || loop {
        std::thread::sleep(UPDATE_RECHECK_INTERVAL);
        if app.state::<AppState>().updating.load(Ordering::SeqCst) {
            continue;
        }
        let checked = tauri::async_runtime::block_on(async {
            app.updater_builder().timeout(UPDATE_CHECK_TIMEOUT).build()?.check().await
        });
        match checked {
            Ok(Some(update)) => offer_update(&app, update.version.clone(), Some(update)),
            Ok(None) => {}
            Err(e) => eprintln!("achievement-shelf: update check failed: {e}"),
        }
    });
}

/// Keeps a found update for [`install_available_update`] and shows it: a dot on the tray icon
/// and an install item at the top of its menu, and an event the shelf and settings show it from.
fn offer_update(app: &AppHandle, version: String, update: Option<tauri_plugin_updater::Update>) {
    let state = app.state::<AppState>();
    let known = state.available_update.lock().unwrap().replace(AvailableUpdate { version: version.clone(), update });
    if known.is_some_and(|known| known.version == version) {
        return;
    }
    let _ = app.emit(UPDATE_AVAILABLE_EVENT, AvailableUpdateView { version: version.clone() });
    if let Some(items) = app.try_state::<TrayItems>() {
        let _ = items.install_update.set_text(format!("Install update v{version}"));
        if !items.install_update_shown.swap(true, Ordering::SeqCst) {
            match PredefinedMenuItem::separator(app) {
                Ok(separator) => {
                    if let Err(e) = items.menu.insert_items(&[&items.install_update, &separator], 0) {
                        eprintln!("achievement-shelf: could not add the update to the tray menu: {e}");
                    }
                }
                Err(e) => eprintln!("achievement-shelf: {e}"),
            }
        }
    }
    if let Some(tray) = app.tray_by_id("main") {
        let _ = tray.set_tooltip(Some(format!("Achievement Shelf: update v{version} available")));
        if let Some(icon) = app.default_window_icon() {
            let _ = tray.set_icon(Some(badged_icon(icon)));
        }
    }
}

/// The app icon with a green dot in its bottom-right corner, for the tray while an update waits.
fn badged_icon(icon: &tauri::image::Image<'_>) -> tauri::image::Image<'static> {
    let (width, height) = (icon.width(), icon.height());
    let mut rgba = icon.rgba().to_vec();
    let size = width.min(height) as f32;
    let (cx, cy) = (width as f32 - size * 0.24, height as f32 - size * 0.24);
    let (dot, ring) = (size * 0.18, size * 0.235);
    for y in 0..height {
        for x in 0..width {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            // Coverage of each disc at this pixel, smoothed over one pixel.
            let ring_cover = (ring + 0.5 - d).clamp(0.0, 1.0);
            if ring_cover == 0.0 {
                continue;
            }
            let dot_cover = (dot + 0.5 - d).clamp(0.0, 1.0);
            let i = ((y * width + x) * 4) as usize;
            let paint = |under: u8, over: u8, cover: f32| (under as f32 + (over as f32 - under as f32) * cover).round() as u8;
            for (c, (ring_c, dot_c)) in [(0x14, 0x3f), (0x16, 0xd0), (0x1a, 0x6c)].into_iter().enumerate() {
                let base = paint(rgba[i + c], ring_c, ring_cover);
                rgba[i + c] = paint(base, dot_c, dot_cover);
            }
            rgba[i + 3] = paint(rgba[i + 3], 255, ring_cover);
        }
    }
    tauri::image::Image::new_owned(rgba, width, height)
}

/// Installs the update [`offer_update`] kept, with the update window showing its progress, and
/// restarts. If it fails the window says so, closes, and the update stays offered.
fn install_available_update(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Some(available) = state.available_update.lock().unwrap().clone() else { return };
    let Some(update) = available.update else {
        return preview_update_window(app.clone());
    };
    if state.updating.swap(true, Ordering::SeqCst) {
        return;
    }
    let window = open_update_window(app, Some(&available.version))
        .map_err(|e| eprintln!("achievement-shelf: could not open the update window: {e}"))
        .ok();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = download_and_install(&app, update).await {
            eprintln!("achievement-shelf: update failed: {e}");
            let _ = app.emit_to(UPDATE_LABEL, UPDATE_EVENT, UpdateStatus::Failed);
            pause(Duration::from_secs(5)).await;
            if let Some(window) = window {
                let _ = window.close();
            }
            app.state::<AppState>().updating.store(false, Ordering::SeqCst);
            return;
        }
        app.restart();
    });
}

/// The version of an update found while the shelf runs, for windows opened after it was offered.
#[tauri::command]
fn get_available_update(state: State<'_, AppState>) -> Option<String> {
    state.available_update.lock().unwrap().as_ref().map(|available| available.version.clone())
}

/// Installs the offered update, from the shelf or settings. Async because building a webview
/// inside a synchronous command deadlocks WebView2 on Windows (see `open_trophy_picker`).
#[tauri::command]
async fn install_update(app: AppHandle) {
    install_available_update(&app);
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, None))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        // The shelf places itself from the settings and the update window centres on the shelf,
        // so only the secondary windows keep their size and place.
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_state_flags(window_state_flags())
                .with_denylist(&["main", UPDATE_LABEL])
                .build(),
        )
        .setup(|app| {
            let cache_dir = app.path().app_cache_dir()?;
            let data_dir = app.path().app_data_dir()?;
            let settings_path = app.path().app_config_dir()?.join("settings.json");
            migrate_old_settings(&settings_path);
            let settings = Settings::load(&settings_path);
            let names: HashMap<String, String> = std::fs::read_to_string(cache_dir.join("names.json"))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default();
            let name_misses: HashMap<u32, u64> = std::fs::read_to_string(cache_dir.join("name-misses.json"))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default();
            let rarity = RarityCache::load(cache_dir.join("rarity.json"), cache_dir.join("emulator-rarity.json"));
            let client = reqwest::Client::builder()
                .user_agent("achievement-shelf/0.1")
                .timeout(Duration::from_secs(10))
                .build()?;
            let handle = app.handle().clone();
            let retro = retro::spawn(client.clone(), data_dir.clone(), move || {
                let _ = handle.emit(watch::UPDATED_EVENT, ());
            });
            let handle = app.handle().clone();
            let xbox = xbox::spawn(client.clone(), data_dir.clone(), move || {
                let _ = handle.emit(watch::UPDATED_EVENT, ());
            });
            let handle = app.handle().clone();
            let epic = epic::spawn(app.handle().clone(), client.clone(), data_dir.clone(), move || {
                let _ = handle.emit(watch::UPDATED_EVENT, ());
            });
            let handle = app.handle().clone();
            let rockstar = rockstar::spawn(app.handle().clone(), client.clone(), data_dir.clone(), move || {
                let _ = handle.emit(watch::UPDATED_EVENT, ());
            });
            let handle = app.handle().clone();
            let psn = psn::spawn(app.handle().clone(), client.clone(), data_dir.clone(), move || {
                let _ = handle.emit(watch::UPDATED_EVENT, ());
            });
            let discord = discord::DiscordPresence::spawn();
            let handle = app.handle().clone();
            emulators::spawn(data_dir.clone(), move || {
                let _ = handle.emit(watch::UPDATED_EVENT, ());
            });
            let hit_rect = Arc::new(Mutex::new(None));
            let notes = release_notes::take(&data_dir, &app.package_info().version.to_string());

            // Managed before the window is shown so early front-end calls find the state.
            app.manage(AppState {
                client,
                cache_dir,
                data_dir: data_dir.clone(),
                settings_path,
                settings: Mutex::new(settings.clone()),
                names: Mutex::new(names),
                name_misses: Mutex::new(name_misses),
                rarity,
                hit_rect: hit_rect.clone(),
                shares: Mutex::default(),
                hidden_unlocked_until: Mutex::default(),
                cleared_trophies: Mutex::default(),
                last_hidden: Mutex::default(),
                retro,
                xbox,
                epic,
                psn,
                rockstar,
                discord,
                hd_trophy_icons: AtomicBool::new(false),
                release_notes: Mutex::new(notes),
                available_update: Mutex::default(),
                updating: AtomicBool::new(false),
            });
            apply_theme(app.handle(), settings.theme);
            let window = app.get_webview_window("main").expect("main window is defined in tauri.conf.json");
            place_window(&window, &settings)?;
            apply_layer(&window, settings.on_top)?;
            window.set_ignore_cursor_events(true)?;
            // Release builds show the shelf once the update check is done (`spawn_update_check`),
            // so it doesn't appear only to vanish when an update installs.
            if cfg!(debug_assertions) {
                window.show()?;
            }
            spawn_hit_test(window, hit_rect.clone());
            // Images shared in an earlier run, once nothing can still be reading them.
            std::thread::spawn(clean_old_shares);

            migrate_old_autostart(app.handle());
            build_tray(app.handle(), &settings)?;
            watch::spawn(app.handle().clone(), watch_targets(&data_dir));
            // Release builds show the notes once the update check has shown the shelf.
            if cfg!(debug_assertions) {
                show_release_notes(app.handle());
            } else {
                spawn_update_check(app.handle().clone());
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_available_update,
            install_update,
            get_shelf,
            get_unlocked,
            get_icon,
            get_banner,
            set_trophy,
            move_trophies,
            clear_trophies,
            undo_clear_trophies,
            undo_hide_game,
            hide_game,
            hidden_games,
            show_hidden_game,
            lock_hidden_games,
            open_trophy_picker,
            open_discord_picker,
            remove_trophy,
            shelf_action,
            open_settings_window,
            set_hit_rect,
            post_images_to_steam,
            save_export_images,
            list_game_shelves,
            save_game_shelf,
            delete_game_shelf,
            get_game_shelf_view,
            get_store_art,
            get_store_image,
            save_backdrop,
            animate_export,
            get_backdrop,
            prepare_share,
            forget_shares,
            share_drag,
            share_drag_shown,
            get_settings,
            get_release_notes,
            set_shelf_levels,
            set_shelf_display,
            set_shelf_scale,
            reset_shelf_scale,
            set_keep_on_top,
            set_discord_on,
            set_discord_status,
            set_discord_choice,
            set_discord_slide_secs,
            set_discord_recent,
            set_app_theme,
            set_app_ui_scale,
            step_app_ui_scale,
            reset_settings,
            set_start_with_windows,
            retro_account,
            retro_connect,
            retro_open_key_page,
            retro_disconnect,
            xbox_account,
            xbox_connect,
            xbox_cancel,
            xbox_disconnect,
            epic_account,
            epic_connect,
            epic_cancel,
            epic_disconnect,
            steam_community_signed_in,
            steam_community_has_posted,
            steam_community_disconnect,
            psn_account,
            psn_connect,
            psn_cancel,
            psn_disconnect,
            rockstar_account,
            rockstar_connect,
            rockstar_cancel,
            rockstar_disconnect
        ])
        .run(tauri::generate_context!())
        .expect("error while running Achievement Shelf");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_achievement_is_not_a_hidden_game() {
        let achievement = Achievement {
            source: Source::Rockstar,
            game_id: "rdr2".into(),
            api_name: "1".into(),
            title: "Back in the Mud".into(),
            description: String::new(),
            hidden: true,
            icon: String::new(),
            unlocked_at: 1,
            rarity: None,
            platinum: false,
        };
        let item = PickerItem { achievement, game_name: String::new(), group: None, game_hidden: false };
        let json = serde_json::to_value(&item).unwrap();
        assert_eq!(json["hidden"], true, "the achievement's own flag");
        assert!(json.get("gameHidden").is_none(), "only sent for hidden games");
    }
}
