//! RPCS3 (PS3). Each game's trophies are in `dev_hdd0/home/<user>/trophy/<NPCOMMID>/`:
//!
//! - `TROPCONF.SFM`: XML naming the game and each trophy (`<trophy id hidden ttype>` with
//!   `<name>` and `<detail>`).
//! - `TROPUSR.DAT`: big-endian binary with the unlock state. A header (magic `818F54AD`, table
//!   count at 0x08), table headers from 0x30 (0x20 bytes: type, entry size, _, count, u64 offset),
//!   and in the type 6 table one 0x70-byte entry per trophy: trophy id at +0x10, state at +0x14
//!   (1 = unlocked), and the unlock time at +0x28 as a PS3 tick: microseconds since 0001-01-01.
//! - `TROPnnn.PNG` icons and `ICON0.PNG`, the game's art.
//!
//! `dev_hdd0` sits in RPCS3's folder (its `portable` folder, if there is one) unless
//! `config/vfs.yml` moves it.
//!
//! Play time is in that folder too, in `GuiConfigs/persistent_settings.dat`: an INI file whose
//! `[Playtime]` section has milliseconds per game serial (`BLUS30653=476874`). A serial is tied
//! to its trophy set through `config/games.yml` (`BLUS30653: <game folder or PS3_DISC.SFB>`):
//! the game's `TROPDIR` has a folder named after the set.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::{is_game_id, sub_dirs, Game, Trophy};

const MAGIC: u32 = 0x818F_54AD;
const UNLOCK_TABLE: u32 = 6;
const UNLOCK_ENTRY: usize = 0x70;
/// PS3 ticks at 1970-01-01.
const TICK_UNIX_EPOCH: u64 = 62_135_596_800_000_000;

/// The folder the copy of RPCS3 in `program_dir` keeps its settings and saves in.
fn base_dir(program_dir: &Path) -> PathBuf {
    let portable = program_dir.join("portable");
    if portable.is_dir() { portable } else { program_dir.to_path_buf() }
}

/// The `dev_hdd0` folder of the copy of RPCS3 in `program_dir`.
pub fn data_root(program_dir: &Path) -> Option<PathBuf> {
    let base = base_dir(program_dir);
    let vfs = std::fs::read_to_string(base.join("config").join("vfs.yml")).unwrap_or_default();
    Some(dev_hdd0(&vfs, &base))
}

fn playtime_file(program_dir: &Path) -> PathBuf {
    base_dir(program_dir).join("GuiConfigs").join("persistent_settings.dat")
}

/// The file the copy of RPCS3 in `program_dir` writes play time to, when a game stops.
pub fn playtime_files(program_dir: &Path) -> Vec<PathBuf> {
    vec![playtime_file(program_dir)]
}

/// Minutes played per trophy set, for the copy of RPCS3 in `program_dir`.
pub fn playtimes(program_dir: &Path) -> HashMap<String, u32> {
    let base = base_dir(program_dir);
    let Ok(settings) = std::fs::read_to_string(playtime_file(program_dir)) else { return HashMap::new() };
    // Newer versions keep `games.yml` in `config`, older ones next to the program.
    let games = std::fs::read_to_string(base.join("config").join("games.yml"))
        .or_else(|_| std::fs::read_to_string(base.join("games.yml")))
        .unwrap_or_default();
    let folders = game_folders(&games);
    let hdd_games = data_root(program_dir).map(|root| root.join("game"));
    let mut minutes: HashMap<String, u32> = HashMap::new();
    for (serial, ms) in parse_playtime(&settings) {
        if !is_game_id(&serial) {
            continue;
        }
        // A disc game's `PS3_GAME/TROPDIR`, or an installed one's `TROPDIR`, in its own folder
        // or in `dev_hdd0/game/<serial>`.
        let mut tropdirs = Vec::new();
        if let Some(folder) = folders.get(&serial) {
            let folder = if folder.is_file() { folder.parent().map(Path::to_path_buf).unwrap_or_default() } else { folder.clone() };
            tropdirs.push(folder.join("PS3_GAME").join("TROPDIR"));
            tropdirs.push(folder.join("TROPDIR"));
        }
        tropdirs.extend(hdd_games.iter().map(|dir| dir.join(&serial).join("TROPDIR")));
        let Some(set) = tropdirs.iter().flat_map(|dir| sub_dirs(dir)).find_map(|dir| {
            let name = dir.file_name()?.to_str()?.to_string();
            is_game_id(&name).then_some(name)
        }) else {
            continue;
        };
        let total = minutes.entry(set).or_default();
        *total = total.saturating_add(u32::try_from(ms / 60_000).unwrap_or(u32::MAX));
    }
    minutes.retain(|_, &mut m| m > 0);
    minutes
}

/// Milliseconds played per serial, from the `[Playtime]` section of `persistent_settings.dat`.
fn parse_playtime(settings: &str) -> Vec<(String, u64)> {
    let mut in_section = false;
    let mut all = Vec::new();
    for line in settings.lines().map(str::trim) {
        if line.starts_with('[') {
            in_section = line == "[Playtime]";
            continue;
        }
        let Some((serial, ms)) = line.split_once('=').filter(|_| in_section) else { continue };
        if let Ok(ms) = ms.trim().parse::<u64>() {
            all.push((serial.trim().to_string(), ms));
        }
    }
    all
}

/// Each serial's game folder (or the disc file inside it), from `games.yml`.
fn game_folders(games: &str) -> HashMap<String, PathBuf> {
    games
        .lines()
        .filter_map(|line| {
            let (serial, path) = line.split_once(':')?;
            let path = path.trim().trim_matches(['"', '\'']);
            (!serial.starts_with([' ', '\t', '#']) && !path.is_empty()).then(|| (serial.trim().to_string(), PathBuf::from(path)))
        })
        .collect()
}

/// Where `vfs.yml` puts `dev_hdd0`, with `$(EmulatorDir)` filled in.
fn dev_hdd0(vfs: &str, base: &Path) -> PathBuf {
    let value = |key: &str| {
        vfs.lines()
            .find_map(|line| line.trim().strip_prefix(key)?.trim_start().strip_prefix(':').map(|v| v.trim().trim_matches(['"', '\'']).to_string()))
            .filter(|v| !v.is_empty())
    };
    let emulator_dir = value("$(EmulatorDir)").unwrap_or_else(|| format!("{}/", base.to_string_lossy().trim_end_matches(['/', '\\'])));
    let dir = value("/dev_hdd0/").unwrap_or_else(|| "$(EmulatorDir)dev_hdd0/".into()).replace("$(EmulatorDir)", &emulator_dir);
    PathBuf::from(dir)
}

/// Every user's trophy folders.
fn trophy_dirs(root: &Path) -> Vec<PathBuf> {
    sub_dirs(&root.join("home")).iter().flat_map(|user| sub_dirs(&user.join("trophy"))).collect()
}

pub fn games(root: &Path) -> Vec<Game> {
    trophy_dirs(root).iter().filter_map(|dir| read_game(dir)).collect()
}

pub fn save_files(root: &Path) -> Vec<PathBuf> {
    trophy_dirs(root).into_iter().map(|dir| dir.join("TROPUSR.DAT")).collect()
}

pub fn image(root: &Path, game_id: &str, name: &str) -> Option<Vec<u8>> {
    sub_dirs(&root.join("home")).iter().find_map(|user| std::fs::read(user.join("trophy").join(game_id).join(name)).ok())
}

fn read_game(dir: &Path) -> Option<Game> {
    let id = dir.file_name()?.to_str()?.to_string();
    if !is_game_id(&id) {
        return None;
    }
    let conf = std::fs::read(dir.join("TROPCONF.SFM")).ok()?;
    let (name, mut trophies) = parse_conf(&String::from_utf8_lossy(&conf))?;
    let unlocks = std::fs::read(dir.join("TROPUSR.DAT")).map(|data| parse_unlocks(&data)).unwrap_or_default();
    for trophy in &mut trophies {
        if let Some(&(_, at)) = unlocks.iter().find(|(id, _)| id.to_string() == trophy.id) {
            trophy.unlocked_at = at;
        }
    }
    let banner = if dir.join("ICON0.PNG").is_file() { "ICON0.PNG".to_string() } else { String::new() };
    Some(Game { id, name, banner, trophies })
}

/// The game's name and its trophies, locked, from `TROPCONF.SFM`.
fn parse_conf(text: &str) -> Option<(String, Vec<Trophy>)> {
    // The XML may follow a short header, and be padded with NULs.
    let start = text.find("<?xml").or_else(|| text.find("<trophyconf"))?;
    let xml = text[start..].trim_end_matches('\0');
    let doc = roxmltree::Document::parse(xml).ok()?;
    let conf = doc.descendants().find(|n| n.has_tag_name("trophyconf"))?;
    let child_text = |node: roxmltree::Node, tag: &str| {
        node.children().find(|c| c.has_tag_name(tag)).and_then(|c| c.text()).map(|t| t.trim().to_string()).unwrap_or_default()
    };
    let trophies = conf
        .children()
        .filter(|n| n.has_tag_name("trophy"))
        .filter_map(|node| {
            let id: u32 = node.attribute("id")?.trim().parse().ok()?;
            let title = child_text(node, "name");
            Some(Trophy {
                id: id.to_string(),
                title: if title.is_empty() { format!("Trophy {id}") } else { title },
                description: child_text(node, "detail"),
                icon: format!("TROP{id:03}.PNG"),
                hidden: node.attribute("hidden").is_some_and(|h| h.trim().starts_with(['y', 'Y'])),
                platinum: node.attribute("ttype").is_some_and(|t| t.trim().starts_with(['P', 'p'])),
                unlocked_at: 0,
            })
        })
        .collect();
    Some((child_text(conf, "title-name"), trophies))
}

fn be_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn be_u64(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(data.get(at..at + 8)?.try_into().ok()?))
}

/// Unlocked trophy ids with their unlock time, from `TROPUSR.DAT`.
fn parse_unlocks(data: &[u8]) -> Vec<(u32, u32)> {
    let mut unlocks = Vec::new();
    if be_u32(data, 0) != Some(MAGIC) {
        return unlocks;
    }
    let tables = be_u32(data, 0x08).unwrap_or(0).min(16) as usize;
    for t in 0..tables {
        let header = 0x30 + t * 0x20;
        if be_u32(data, header) != Some(UNLOCK_TABLE) {
            continue;
        }
        let count = be_u32(data, header + 0x0C).unwrap_or(0).min(10_000) as usize;
        let Some(offset) = be_u64(data, header + 0x10).and_then(|o| usize::try_from(o).ok()) else { continue };
        for i in 0..count {
            let entry = offset + i * UNLOCK_ENTRY;
            let (Some(id), Some(state), Some(tick)) = (be_u32(data, entry + 0x10), be_u32(data, entry + 0x14), be_u64(data, entry + 0x28)) else { break };
            if state == 1 {
                unlocks.push((id, tick_to_unix(tick)));
            }
        }
    }
    unlocks
}

/// A PS3 tick as unix seconds, or 1 (unlocked at an unknown time) when it isn't a usable time.
fn tick_to_unix(tick: u64) -> u32 {
    tick.checked_sub(TICK_UNIX_EPOCH).and_then(|us| u32::try_from(us / 1_000_000).ok()).filter(|&t| t > 0).unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A TROPUSR.DAT with the usual two tables and one unlock entry per `(id, state, unix time)`.
    fn tropusr(entries: &[(u32, u32, u64)]) -> Vec<u8> {
        let mut data = vec![0u8; 0x70];
        data[0..4].copy_from_slice(&MAGIC.to_be_bytes());
        data[8..12].copy_from_slice(&2u32.to_be_bytes());
        // Table 4, empty, then table 6 at 0x70.
        data[0x30..0x34].copy_from_slice(&4u32.to_be_bytes());
        data[0x50..0x54].copy_from_slice(&6u32.to_be_bytes());
        data[0x5C..0x60].copy_from_slice(&(entries.len() as u32).to_be_bytes());
        data[0x60..0x68].copy_from_slice(&0x70u64.to_be_bytes());
        for &(id, state, unix) in entries {
            let mut entry = vec![0u8; UNLOCK_ENTRY];
            entry[0..4].copy_from_slice(&6u32.to_be_bytes());
            entry[0x10..0x14].copy_from_slice(&id.to_be_bytes());
            entry[0x14..0x18].copy_from_slice(&state.to_be_bytes());
            let tick = if unix == 0 { 0 } else { unix * 1_000_000 + TICK_UNIX_EPOCH };
            entry[0x20..0x28].copy_from_slice(&tick.to_be_bytes());
            entry[0x28..0x30].copy_from_slice(&tick.to_be_bytes());
            data.extend(entry);
        }
        data
    }

    #[test]
    fn reads_unlocks() {
        let data = tropusr(&[(0, 0, 0), (1, 1, 1_715_538_151), (2, 1, 0)]);
        assert_eq!(parse_unlocks(&data), [(1, 1_715_538_151), (2, 1)]);
        assert!(parse_unlocks(b"not a trophy file").is_empty());
        assert!(parse_unlocks(&data[..0x90]).is_empty(), "a cut-off file is read as far as it goes");
    }

    #[test]
    fn reads_the_trophy_list() {
        let conf = "\u{1}junk<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!--Sce-Np-Trophy-Signature: abc-->\n<trophyconf version=\"1.0\">\n<npcommid>NPWR00001_00</npcommid>\n<title-name>Demon&apos;s Souls</title-name>\n<trophy id=\"000\" hidden=\"no\" ttype=\"P\" pid=\"-1\"><name>Platinum</name><detail>All of it</detail></trophy>\n<trophy id=\"001\" hidden=\"yes\" ttype=\"B\" pid=\"000\"><name>Secret</name><detail>Shh</detail></trophy>\n</trophyconf>\0\0";
        let (name, trophies) = parse_conf(conf).unwrap();
        assert_eq!(name, "Demon's Souls");
        assert_eq!(trophies.len(), 2);
        assert!(trophies[0].platinum && !trophies[0].hidden);
        assert_eq!(trophies[0].icon, "TROP000.PNG");
        assert!(trophies[1].hidden && !trophies[1].platinum);
        assert_eq!((trophies[1].id.as_str(), trophies[1].title.as_str(), trophies[1].description.as_str()), ("1", "Secret", "Shh"));
    }

    #[test]
    fn reads_play_time() {
        let settings = "[Playtime]\nBLUS30653=476874\nNPUB30001=x\n\n[LastPlayed]\nBLUS30653=2026-11-28T12:55:48\n";
        assert_eq!(parse_playtime(settings), [("BLUS30653".to_string(), 476_874)]);
        let games = "BLUS30653: E:/ps3/games/Shadows/PS3_DISC.SFB\nNPUB30001: \"D:/rpcs3/dev_hdd0/game/NPUB30001/\"\n";
        let folders = game_folders(games);
        assert_eq!(folders["BLUS30653"], PathBuf::from("E:/ps3/games/Shadows/PS3_DISC.SFB"));
        assert_eq!(folders["NPUB30001"], PathBuf::from("D:/rpcs3/dev_hdd0/game/NPUB30001/"));
    }

    #[test]
    fn ties_play_time_to_the_trophy_set() {
        let dir = std::env::temp_dir().join(format!("shelf-rpcs3-{}", std::process::id()));
        let game = dir.join("games").join("Shadows");
        std::fs::create_dir_all(game.join("PS3_GAME").join("TROPDIR").join("NPWR01839_00")).unwrap();
        std::fs::write(game.join("PS3_DISC.SFB"), b"").unwrap();
        std::fs::create_dir_all(dir.join("dev_hdd0").join("game").join("NPUB30001").join("TROPDIR").join("NPWR00001_00")).unwrap();
        std::fs::create_dir_all(dir.join("GuiConfigs")).unwrap();
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(dir.join("GuiConfigs").join("persistent_settings.dat"), "[Playtime]\nBLUS30653=476874\nNPUB30001=120000\nBLES00001=999999\n").unwrap();
        std::fs::write(dir.join("config").join("games.yml"), format!("BLUS30653: {}\n", game.join("PS3_DISC.SFB").to_string_lossy().replace('\\', "/"))).unwrap();
        let minutes = playtimes(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(minutes, HashMap::from([("NPWR01839_00".to_string(), 7), ("NPWR00001_00".to_string(), 2)]));
    }

    #[test]
    fn finds_dev_hdd0() {
        let base = Path::new("C:/emu/rpcs3");
        assert_eq!(dev_hdd0("", base), PathBuf::from("C:/emu/rpcs3/dev_hdd0/"));
        assert_eq!(dev_hdd0("$(EmulatorDir): \"\"\n/dev_hdd0/: D:/ps3/hdd0/\n", base), PathBuf::from("D:/ps3/hdd0/"));
        assert_eq!(dev_hdd0("$(EmulatorDir): E:/rp/\n/dev_hdd0/: $(EmulatorDir)dev_hdd0/\n", base), PathBuf::from("E:/rp/dev_hdd0/"));
    }
}
