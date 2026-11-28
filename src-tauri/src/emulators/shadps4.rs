//! shadPS4 (PS4). Its user folder is `user` next to the program, or `%APPDATA%\shadPS4`:
//!
//! - `home/<user id>/trophy/<NPCOMMID>.xml`: a copy of the game's trophy list per user, each
//!   `<trophy id ttype hidden>` gaining `unlockstate="true"` and `timestamp` (unix seconds) when
//!   it unlocks.
//! - `trophy/<NPCOMMID>/Xml/TROP.XML` (and `TROP_xx.XML` per language): names, used when the
//!   user's copy has none. `trophy/<NPCOMMID>/Icons/TROPnnn.PNG` and `ICON0.PNG`: art.
//!
//! Play time is in `play_time.txt` there too: a line per game serial (`CUSA09747 1:02:03 <last
//! played>`). A serial is tied to its trophy set through the game's own folder, in one of the
//! install folders `config.json` (or the older `config.toml`) lists: `sce_sys/param.sfo` holds the
//! serial (`TITLE_ID`) and `sce_sys/npbind.dat` the set.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::{is_game_id, sub_dirs, Game, Trophy};

/// The per-user trophy saves.
pub fn save_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for user in sub_dirs(&root.join("home")) {
        let Ok(entries) = std::fs::read_dir(user.join("trophy")) else { continue };
        files.extend(entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("xml"))));
    }
    files.sort();
    files
}

pub fn games(root: &Path) -> Vec<Game> {
    save_files(root).iter().filter_map(|save| read_game(root, save)).collect()
}

pub fn image(root: &Path, game_id: &str, name: &str) -> Option<Vec<u8>> {
    std::fs::read(root.join("trophy").join(game_id).join("Icons").join(name)).ok()
}

fn playtime_file(root: &Path) -> PathBuf {
    root.join("play_time.txt")
}

/// The file shadPS4 writes play time to.
pub fn playtime_files(root: &Path) -> Vec<PathBuf> {
    vec![playtime_file(root)]
}

/// Minutes played per trophy set.
pub fn playtimes(root: &Path) -> HashMap<String, u32> {
    let Ok(text) = std::fs::read_to_string(playtime_file(root)) else { return HashMap::new() };
    let played = parse_playtime(&text);
    if played.is_empty() {
        return HashMap::new();
    }
    // Trophy set per serial, from each game folder: an install folder's sub-folders, and theirs.
    let mut sets: HashMap<String, String> = HashMap::new();
    for dir in install_dirs(root) {
        for folder in sub_dirs(&dir).into_iter().flat_map(|d| std::iter::once(d.clone()).chain(sub_dirs(&d))) {
            let sce_sys = folder.join("sce_sys");
            let Some(serial) = std::fs::read(sce_sys.join("param.sfo")).ok().and_then(|sfo| sfo_string(&sfo, "TITLE_ID")) else { continue };
            if let Some(set) = std::fs::read(sce_sys.join("npbind.dat")).ok().and_then(|bind| trophy_set(&bind)) {
                sets.entry(serial).or_insert(set);
            }
        }
    }
    let mut minutes: HashMap<String, u32> = HashMap::new();
    for (serial, secs) in played {
        let Some(set) = sets.get(&serial) else { continue };
        let total = minutes.entry(set.clone()).or_default();
        *total = total.saturating_add(u32::try_from(secs / 60).unwrap_or(u32::MAX));
    }
    minutes.retain(|_, &mut m| m > 0);
    minutes
}

/// Seconds played per serial, from `play_time.txt`.
fn parse_playtime(text: &str) -> Vec<(String, u64)> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let serial = parts.next()?;
            let mut fields = parts.next()?.split(':').map(|f| f.parse::<u64>().ok());
            let (h, m, s) = (fields.next()??, fields.next()??, fields.next()??);
            is_game_id(serial).then(|| (serial.to_string(), h.saturating_mul(3600).saturating_add(m * 60 + s)))
        })
        .collect()
}

/// The enabled game install folders, from `config.json`, or `config.toml` in older versions.
fn install_dirs(root: &Path) -> Vec<PathBuf> {
    if let Some(dirs) = std::fs::read_to_string(root.join("config.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|config| config["General"]["install_dirs"].as_array().cloned())
    {
        return dirs
            .iter()
            .filter(|d| d["enabled"].as_bool() != Some(false))
            .filter_map(|d| d["path"].as_str())
            .map(PathBuf::from)
            .collect();
    }
    let toml = std::fs::read_to_string(root.join("config.toml")).unwrap_or_default();
    toml_install_dirs(&toml)
}

/// The `installDirs = ["E:\\games", ...]` list of an older `config.toml`.
fn toml_install_dirs(toml: &str) -> Vec<PathBuf> {
    let Some(list) = toml.lines().find_map(|l| l.trim().strip_prefix("installDirs")?.trim_start().strip_prefix('=')) else { return Vec::new() };
    list.split('"').skip(1).step_by(2).map(|s| PathBuf::from(s.replace("\\\\", "\\"))).collect()
}

/// A text value of a `param.sfo` file: a `\0PSF` header with the key table offset at 0x08, the
/// data table offset at 0x0C and the entry count at 0x10, then 0x10-byte entries from 0x14 (key
/// offset u16, format u16, length u32, max length u32, data offset u32), little-endian.
fn sfo_string(sfo: &[u8], key: &str) -> Option<String> {
    let u32_at = |at: usize| sfo.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    if sfo.get(..4)? != b"\0PSF" {
        return None;
    }
    let (keys, data, count) = (u32_at(0x08)?, u32_at(0x0C)?, u32_at(0x10)?);
    (0..count.min(256)).find_map(|i| {
        let entry = 0x14 + i * 0x10;
        let key_at = keys + usize::from(u16::from_le_bytes([*sfo.get(entry)?, *sfo.get(entry + 1)?]));
        let name = sfo.get(key_at..)?.split(|&b| b == 0).next()?;
        if name != key.as_bytes() {
            return None;
        }
        let (len, at) = (u32_at(entry + 4)?, data + u32_at(entry + 12)?);
        let value = sfo.get(at..at + len)?.split(|&b| b == 0).next()?;
        let value = std::str::from_utf8(value).ok()?.trim().to_string();
        is_game_id(&value).then_some(value)
    })
}

/// The trophy set id (`NPWR14149_00`) in a game's `npbind.dat`.
fn trophy_set(bind: &[u8]) -> Option<String> {
    bind.windows(12).find_map(|w| {
        let digits = |r: std::ops::Range<usize>| w[r].iter().all(u8::is_ascii_digit);
        (w.starts_with(b"NPWR") && digits(4..9) && w[9] == b'_' && digits(10..12)).then(|| String::from_utf8_lossy(w).into_owned())
    })
}

fn read_game(root: &Path, save: &Path) -> Option<Game> {
    let id = save.file_stem()?.to_str()?.to_string();
    if !is_game_id(&id) {
        return None;
    }
    let (mut name, mut trophies) = parse(&std::fs::read_to_string(save).ok()?)?;
    // Names and descriptions from the game's own list where the user's copy has none.
    let xml = root.join("trophy").join(&id).join("Xml");
    let names = ["TROP.XML", "TROP_01.XML", "TROP_00.XML"].iter().find_map(|f| parse(&std::fs::read_to_string(xml.join(f)).ok()?));
    if let Some((list_name, list)) = names {
        let by_id: HashMap<&str, &Trophy> = list.iter().map(|t| (t.id.as_str(), t)).collect();
        if name.is_empty() {
            name = list_name;
        }
        for trophy in &mut trophies {
            let Some(named) = by_id.get(trophy.id.as_str()) else { continue };
            if trophy.title.starts_with("Trophy ") && !named.title.starts_with("Trophy ") {
                trophy.title = named.title.clone();
            }
            if trophy.description.is_empty() {
                trophy.description = named.description.clone();
            }
        }
    }
    let banner = if root.join("trophy").join(&id).join("Icons").join("ICON0.PNG").is_file() { "ICON0.PNG".into() } else { String::new() };
    Some(Game { id, name, banner, trophies })
}

/// The game's name and its trophies from a trophy list, with any unlocks it records.
fn parse(text: &str) -> Option<(String, Vec<Trophy>)> {
    let start = text.find('<')?;
    let doc = roxmltree::Document::parse(text[start..].trim_end_matches('\0')).ok()?;
    let conf = doc.descendants().find(|n| n.has_tag_name("trophyconf"))?;
    let child_text = |node: roxmltree::Node, tag: &str| {
        node.children().find(|c| c.has_tag_name(tag)).and_then(|c| c.text()).map(|t| t.trim().to_string()).unwrap_or_default()
    };
    let trophies = conf
        .descendants()
        .filter(|n| n.has_tag_name("trophy"))
        .filter_map(|node| {
            let id: u32 = node.attribute("id")?.trim().parse().ok()?;
            let title = child_text(node, "name");
            let unlocked = node.attribute("unlockstate").is_some_and(|s| s.trim().eq_ignore_ascii_case("true"));
            let at: u64 = node.attribute("timestamp").and_then(|t| t.trim().parse().ok()).unwrap_or(0);
            Some(Trophy {
                id: id.to_string(),
                title: if title.is_empty() { format!("Trophy {id}") } else { title },
                description: child_text(node, "detail"),
                icon: format!("TROP{id:03}.PNG"),
                hidden: node.attribute("hidden").is_some_and(|h| h.trim().starts_with(['y', 'Y'])),
                platinum: node.attribute("ttype").is_some_and(|t| t.trim().starts_with(['P', 'p'])),
                unlocked_at: if unlocked { u32::try_from(at).ok().filter(|&t| t > 0).unwrap_or(1) } else { 0 },
            })
        })
        .collect();
    Some((child_text(conf, "title-name"), trophies))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_users_trophies() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<trophyconf version="1.1" platform="ORBIS">
  <npcommid>NPWR10600_00</npcommid>
  <title-name>Bloodborne</title-name>
  <trophy id="000" hidden="no" ttype="P" pid="-1" unlockstate="true" timestamp="1715538151"><name>Bloodborne</name><detail>All trophies</detail></trophy>
  <trophy id="001" hidden="yes" ttype="B" pid="000"><name>Yharnam</name></trophy>
  <trophy id="002" hidden="no" ttype="G" pid="000" unlockstate="true"/>
</trophyconf>"#;
        let (name, trophies) = parse(xml).unwrap();
        assert_eq!(name, "Bloodborne");
        assert_eq!(trophies.len(), 3);
        assert!(trophies[0].platinum);
        assert_eq!(trophies[0].unlocked_at, 1_715_538_151);
        assert!(trophies[1].hidden);
        assert_eq!(trophies[1].unlocked_at, 0);
        assert_eq!(trophies[2].title, "Trophy 2");
        assert_eq!(trophies[2].unlocked_at, 1, "unlocked at an unknown time");
        assert_eq!(trophies[2].icon, "TROP002.PNG");
    }

    /// A `param.sfo` with the given text values.
    fn sfo(values: &[(&str, &str)]) -> Vec<u8> {
        let (mut keys, mut data, mut entries) = (Vec::new(), Vec::new(), Vec::new());
        for (key, value) in values {
            let len = value.len() as u32 + 1;
            entries.extend((keys.len() as u16).to_le_bytes());
            entries.extend(0x0204u16.to_le_bytes());
            entries.extend(len.to_le_bytes());
            entries.extend(len.to_le_bytes());
            entries.extend((data.len() as u32).to_le_bytes());
            keys.extend(key.bytes().chain([0]));
            data.extend(value.bytes().chain([0]));
        }
        let key_start = 0x14 + entries.len() as u32;
        let data_start = key_start + keys.len() as u32;
        let mut out = b"\0PSF".to_vec();
        out.extend(1u32.to_le_bytes());
        out.extend(key_start.to_le_bytes());
        out.extend(data_start.to_le_bytes());
        out.extend((values.len() as u32).to_le_bytes());
        out.extend(entries);
        out.extend(keys);
        out.extend(data);
        out
    }

    #[test]
    fn reads_play_time_lines() {
        let text = "CUSA09747 1:02:03 1795830220\nCUSA00001 x\nCUSA00002 120:00:30\n";
        assert_eq!(parse_playtime(text), [("CUSA09747".to_string(), 3723), ("CUSA00002".to_string(), 432_030)]);
    }

    #[test]
    fn reads_game_files() {
        let sfo = sfo(&[("CATEGORY", "gd"), ("TITLE_ID", "CUSA09747")]);
        assert_eq!(sfo_string(&sfo, "TITLE_ID").as_deref(), Some("CUSA09747"));
        assert_eq!(sfo_string(&sfo, "TITLE"), None);
        let mut bind = vec![0xAA; 100];
        bind.extend(b"NPWR14149_00\0\0");
        assert_eq!(trophy_set(&bind).as_deref(), Some("NPWR14149_00"));
        assert_eq!(toml_install_dirs("pkgDirs = []\ninstallDirs = [\"E:\\\\ps4\\\\games\", \"D:\\\\x\"]\n"), [PathBuf::from("E:\\ps4\\games"), PathBuf::from("D:\\x")]);
    }

    #[test]
    fn ties_play_time_to_the_trophy_set() {
        let dir = std::env::temp_dir().join(format!("shelf-shadps4-time-{}", std::process::id()));
        let games = dir.join("games");
        let sce_sys = games.join("Minit").join("sce_sys");
        std::fs::create_dir_all(&sce_sys).unwrap();
        std::fs::write(sce_sys.join("param.sfo"), sfo(&[("TITLE_ID", "CUSA09747")])).unwrap();
        std::fs::write(sce_sys.join("npbind.dat"), b"\0\0NPWR14149_00\0").unwrap();
        let config = serde_json::json!({ "General": { "install_dirs": [{ "enabled": true, "path": games }] } });
        std::fs::write(dir.join("config.json"), config.to_string()).unwrap();
        std::fs::write(dir.join("play_time.txt"), "CUSA09747 2:03:31 1795830220\nCUSA00001 9:00:00 0\n").unwrap();
        let minutes = playtimes(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(minutes, HashMap::from([("NPWR14149_00".to_string(), 123)]));
    }

    #[test]
    fn fills_names_from_the_games_list() {
        let dir = std::env::temp_dir().join(format!("shelf-shadps4-{}", std::process::id()));
        let id = "NPWR10600_00";
        std::fs::create_dir_all(dir.join("home").join("1000").join("trophy")).unwrap();
        std::fs::create_dir_all(dir.join("trophy").join(id).join("Xml")).unwrap();
        std::fs::write(
            dir.join("home").join("1000").join("trophy").join(format!("{id}.xml")),
            r#"<trophyconf><trophy id="0" ttype="B" unlockstate="true" timestamp="5"/></trophyconf>"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("trophy").join(id).join("Xml").join("TROP.XML"),
            r#"<trophyconf><title-name>Bloodborne</title-name><trophy id="0"><name>Hunter</name><detail>Hunt</detail></trophy></trophyconf>"#,
        )
        .unwrap();
        let games = games(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].name, "Bloodborne");
        assert_eq!((games[0].trophies[0].title.as_str(), games[0].trophies[0].description.as_str()), ("Hunter", "Hunt"));
        assert_eq!(games[0].trophies[0].unlocked_at, 5);
    }
}
