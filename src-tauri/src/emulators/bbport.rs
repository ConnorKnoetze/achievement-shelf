//! The Bloodborne Windows port (`bbport`), a native port of the PS4 game. Its folder, wherever
//! it was unpacked, holds:
//!
//! - `user/trophies.log`: a line per unlock, `<trophy id> <unix seconds>`.
//! - `out/trophies.tsv`: written on every start for the in-game pop-up: `lang` and `heading`
//!   rows, then `<id>\t<grade p/g/s/b>\t<name>\t<description>` per trophy, in the game's language.
//! - `out/trophy_icons/<id>.rgba`: each trophy's icon from the player's own copy of the game, as
//!   raw 128x128 RGBA.
//! - `launcher/bloodborne.png`: the launcher's icon, used as the game's banner.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use super::{Game, Trophy};

/// The port plays one game, so it has one fixed id.
const GAME_ID: &str = "bloodborne";
const GAME_NAME: &str = "Bloodborne";
const BANNER: &str = "bloodborne.png";
const ICON_SIZE: u32 = 128;
const ICON_EXTENSION: &str = ".rgba";

fn log_file(root: &Path) -> PathBuf {
    root.join("user").join("trophies.log")
}

fn text_file(root: &Path) -> PathBuf {
    root.join("out").join("trophies.tsv")
}

/// The port's folder for a program in `program_dir`: the launchers sit in it, the game itself
/// (`bb-probe.exe`) in its `bin` folder.
pub fn data_root(program_dir: &Path) -> Option<PathBuf> {
    let in_bin = program_dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("bin"));
    Some(if in_bin { program_dir.parent()?.to_path_buf() } else { program_dir.to_path_buf() })
}

/// Whether `root` is a port folder that has saved trophies.
pub fn has_saves(root: &Path) -> bool {
    log_file(root).is_file()
}

/// The files that change when a trophy unlocks, or when the game's language changes.
pub fn save_files(root: &Path) -> Vec<PathBuf> {
    vec![log_file(root), text_file(root)]
}

pub fn games(root: &Path) -> Vec<Game> {
    let unlocks = std::fs::read_to_string(log_file(root)).map(|t| parse_log(&t)).unwrap_or_default();
    let list = std::fs::read_to_string(text_file(root)).map(|t| parse_tsv(&t)).unwrap_or_default();
    let banner = if root.join("launcher").join(BANNER).is_file() { BANNER.to_string() } else { String::new() };
    merge(unlocks, list, banner).into_iter().collect()
}

pub fn image(root: &Path, game_id: &str, name: &str) -> Option<Vec<u8>> {
    if game_id != GAME_ID {
        return None;
    }
    if name == BANNER {
        return std::fs::read(root.join("launcher").join(BANNER)).ok();
    }
    let id: u32 = name.strip_suffix(ICON_EXTENSION)?.parse().ok()?;
    let raw = std::fs::read(root.join("out").join("trophy_icons").join(format!("{id}{ICON_EXTENSION}"))).ok()?;
    rgba_to_png(raw)
}

/// Unix seconds per unlocked trophy id. A trophy logged twice keeps its first unlock; an unknown
/// time (0) becomes 1, "unlocked at an unknown time".
fn parse_log(text: &str) -> HashMap<u32, u32> {
    let mut unlocks: HashMap<u32, u32> = HashMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(Ok(id)), Some(Ok(at))) = (parts.next().map(str::parse::<u32>), parts.next().map(str::parse::<u32>)) else { continue };
        let at = at.max(1);
        unlocks.entry(id).and_modify(|t| *t = (*t).min(at)).or_insert(at);
    }
    unlocks
}

/// Every trophy in `trophies.tsv`, all locked.
fn parse_tsv(text: &str) -> Vec<Trophy> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let id: u32 = fields.next()?.trim().parse().ok()?;
            let grade = fields.next()?.trim();
            let title = fields.next().unwrap_or_default().trim();
            let description = fields.next().unwrap_or_default().trim();
            Some(Trophy {
                id: id.to_string(),
                title: if title.is_empty() { format!("Trophy {id}") } else { title.to_string() },
                description: description.to_string(),
                icon: format!("{id}{ICON_EXTENSION}"),
                hidden: false,
                platinum: grade.eq_ignore_ascii_case("p"),
                unlocked_at: 0,
            })
        })
        .collect()
}

/// The game: every trophy the port lists, with its unlock from the log. Without a list (the port
/// not yet started since it was unpacked) the logged trophies stand alone, by number.
fn merge(unlocks: HashMap<u32, u32>, mut trophies: Vec<Trophy>, banner: String) -> Option<Game> {
    if unlocks.is_empty() && trophies.is_empty() {
        return None;
    }
    if trophies.is_empty() {
        let mut ids: Vec<u32> = unlocks.keys().copied().collect();
        ids.sort_unstable();
        trophies = ids
            .into_iter()
            .map(|id| Trophy { id: id.to_string(), title: format!("Trophy {id}"), icon: format!("{id}{ICON_EXTENSION}"), ..Trophy::default() })
            .collect();
    }
    for trophy in &mut trophies {
        trophy.unlocked_at = trophy.id.parse().ok().and_then(|id: u32| unlocks.get(&id).copied()).unwrap_or(0);
    }
    Some(Game { id: GAME_ID.into(), name: GAME_NAME.into(), banner, trophies })
}

/// A raw 128x128 RGBA icon as a PNG.
fn rgba_to_png(raw: Vec<u8>) -> Option<Vec<u8>> {
    let pixels = image::RgbaImage::from_raw(ICON_SIZE, ICON_SIZE, raw)?;
    let mut png = Cursor::new(Vec::new());
    pixels.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_unlock_log() {
        let unlocks = parse_log("30 1796248271\n9 1796248271\n\nnot a line\n30 1796000000\n5 0\n7\n");
        assert_eq!(unlocks.len(), 3);
        assert_eq!(unlocks[&30], 1796000000, "the first unlock is kept");
        assert_eq!(unlocks[&9], 1796248271);
        assert_eq!(unlocks[&5], 1, "an unknown time still counts as unlocked");
    }

    #[test]
    fn reads_the_trophy_list() {
        let list = parse_tsv("lang\ten\nheading\tTrophy earned\n0\tp\tBloodborne\tAll trophies acquired.\n1\tg\tYharnam Sunrise\tYou lived.\n2\tb\t\t\n");
        assert_eq!(list.len(), 3, "the lang and heading rows are skipped");
        assert!(list[0].platinum && !list[1].platinum);
        assert_eq!((list[1].title.as_str(), list[1].description.as_str(), list[1].icon.as_str()), ("Yharnam Sunrise", "You lived.", "1.rgba"));
        assert_eq!(list[2].title, "Trophy 2");
    }

    #[test]
    fn merges_unlocks_into_the_list() {
        let list = parse_tsv("0\tp\tBloodborne\t\n1\tg\tYharnam Sunrise\t\n2\tb\tThird\t\n");
        let game = merge(parse_log("1 100\n9 200\n"), list, BANNER.into()).unwrap();
        assert_eq!((game.id.as_str(), game.name.as_str(), game.banner.as_str()), (GAME_ID, GAME_NAME, BANNER));
        let unlocked: Vec<(&str, u32)> = game.trophies.iter().map(|t| (t.id.as_str(), t.unlocked_at)).collect();
        assert_eq!(unlocked, [("0", 0), ("1", 100), ("2", 0)], "only listed trophies, unlocked from the log");
    }

    #[test]
    fn falls_back_to_the_log_without_a_list() {
        let game = merge(parse_log("22 5\n3 4\n"), Vec::new(), String::new()).unwrap();
        let trophies: Vec<(&str, &str, u32)> = game.trophies.iter().map(|t| (t.id.as_str(), t.title.as_str(), t.unlocked_at)).collect();
        assert_eq!(trophies, [("3", "Trophy 3", 4), ("22", "Trophy 22", 5)]);
        assert!(merge(HashMap::new(), Vec::new(), String::new()).is_none());
    }

    #[test]
    fn groups_with_other_copies_of_bloodborne() {
        use crate::achievement::{game_groups, game_key, Source};
        let port = game_key(Source::Bbport, GAME_ID);
        let groups = game_groups([("shadps4:NPWR05818_00".to_string(), "Bloodborne™".to_string()), (port.clone(), GAME_NAME.to_string())]);
        assert_eq!(groups.get("shadps4:NPWR05818_00"), groups.get(&port), "shown as one game in the picker");
        assert!(groups.contains_key(&port));
    }

    #[test]
    fn finds_the_port_folder() {
        let port = Path::new(r"C:\Games\bbport-windows");
        assert_eq!(data_root(port).unwrap(), port);
        assert_eq!(data_root(&port.join("bin")).unwrap(), port);
    }

    #[test]
    fn turns_raw_icons_into_png() {
        let png = rgba_to_png(vec![200; (ICON_SIZE * ICON_SIZE * 4) as usize]).unwrap();
        assert!(png.starts_with(b"\x89PNG"));
        let decoded = image::load_from_memory(&png).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (ICON_SIZE, ICON_SIZE));
        assert!(rgba_to_png(vec![0; 16]).is_none(), "a short file is refused");
    }
}
