//! Xenia Canary (Xbox 360). Its content folder is `content` next to the program, or
//! `Documents\Xenia\content`. Each profile is a folder at
//! `<content>/<XUID>/FFFE07D1/00010000/<XUID>/` holding one GPD per game, `<TITLE ID>.gpd`.
//!
//! A GPD is an XDBF file, big-endian: a 24-byte header (`XDBF`, version, entry count, entries
//! used, free count, free used), 18-byte entries (section u16, id u64, offset u32, size u32),
//! 8-byte free records, then the data the entry offsets count from.
//!
//! - Section 1 holds the achievements: a 0x1C-byte record (size, id, image id, gamerscore, flags,
//!   unlock time as a FILETIME) then the name, unlocked and locked descriptions, as NUL-ended
//!   UTF-16BE. Flag 0x20000 means unlocked; 0x8 means it's shown while locked.
//! - Section 2 holds images (PNG) by id; section 5 strings, the game's name at id 0x8000.

use std::path::{Path, PathBuf};

use super::{is_game_id, sub_dirs, Game, Trophy};

const DASHBOARD: &str = "FFFE07D1";
const SECTION_ACHIEVEMENT: u16 = 1;
const SECTION_IMAGE: u16 = 2;
const SECTION_STRING: u16 = 5;
const TITLE_ID: u64 = 0x8000;
const ACHIEVED: u32 = 0x2_0000;
const SHOW_UNACHIEVED: u32 = 0x8;
/// Seconds from 1601-01-01 (FILETIME's start) to 1970-01-01.
const FILETIME_UNIX_EPOCH: u64 = 11_644_473_600;

/// Every profile folder.
fn profiles(root: &Path) -> Vec<PathBuf> {
    sub_dirs(root).iter().flat_map(|xuid| sub_dirs(&xuid.join(DASHBOARD).join("00010000"))).collect()
}

/// The game GPDs of every profile, with their title ids.
pub fn save_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for profile in profiles(root) {
        let Ok(entries) = std::fs::read_dir(&profile) else { continue };
        files.extend(entries.flatten().map(|e| e.path()).filter(|p| title_id(p).is_some()));
    }
    files.sort();
    files
}

/// The title id of a game's GPD, such as `4D5307E6`; `None` for other files and the dashboard's.
fn title_id(path: &Path) -> Option<String> {
    if !path.extension().is_some_and(|x| x.eq_ignore_ascii_case("gpd")) {
        return None;
    }
    let stem = path.file_stem()?.to_str()?.to_ascii_uppercase();
    (stem.len() == 8 && stem.chars().all(|c| c.is_ascii_hexdigit()) && stem != DASHBOARD && is_game_id(&stem)).then_some(stem)
}

pub fn games(root: &Path) -> Vec<Game> {
    save_files(root)
        .iter()
        .filter_map(|path| {
            let gpd = Gpd::parse(std::fs::read(path).ok()?)?;
            let game = gpd.game(title_id(path)?);
            (!game.trophies.is_empty()).then_some(game)
        })
        .collect()
}

pub fn image(root: &Path, game_id: &str, name: &str) -> Option<Vec<u8>> {
    let id: u64 = name.parse().ok()?;
    profiles(root).iter().find_map(|profile| Gpd::parse(std::fs::read(profile.join(format!("{game_id}.gpd"))).ok()?)?.entry(SECTION_IMAGE, id).map(<[u8]>::to_vec))
}

struct Entry {
    section: u16,
    id: u64,
    offset: usize,
    size: usize,
}

struct Gpd {
    data: Vec<u8>,
    entries: Vec<Entry>,
    data_start: usize,
}

fn be_u16(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn be_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn be_u64(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(data.get(at..at + 8)?.try_into().ok()?))
}

/// NUL-ended UTF-16BE strings, in order.
fn utf16_strings(bytes: &[u8]) -> Vec<String> {
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|&c| u16::from_be_bytes(c)).collect();
    units.split(|&u| u == 0).map(|s| String::from_utf16_lossy(s).trim().to_string()).collect()
}

impl Gpd {
    fn parse(data: Vec<u8>) -> Option<Self> {
        if data.get(0..4)? != b"XDBF" {
            return None;
        }
        let entry_count = be_u32(&data, 8)? as usize;
        let entry_used = (be_u32(&data, 12)? as usize).min(entry_count);
        let free_count = be_u32(&data, 16)? as usize;
        let data_start = 24usize.checked_add(entry_count.checked_mul(18)?)?.checked_add(free_count.checked_mul(8)?)?;
        if data_start > data.len() {
            return None;
        }
        let entries = (0..entry_used)
            .filter_map(|i| {
                let at = 24 + i * 18;
                Some(Entry { section: be_u16(&data, at)?, id: be_u64(&data, at + 2)?, offset: be_u32(&data, at + 10)? as usize, size: be_u32(&data, at + 14)? as usize })
            })
            .collect();
        Some(Self { data, entries, data_start })
    }

    fn bytes(&self, entry: &Entry) -> Option<&[u8]> {
        let start = self.data_start.checked_add(entry.offset)?;
        self.data.get(start..start.checked_add(entry.size)?)
    }

    fn entry(&self, section: u16, id: u64) -> Option<&[u8]> {
        self.entries.iter().find(|e| e.section == section && e.id == id).and_then(|e| self.bytes(e))
    }

    fn game(&self, id: String) -> Game {
        let name = self.entry(SECTION_STRING, TITLE_ID).and_then(|b| utf16_strings(b).into_iter().next()).unwrap_or_default();
        let banner = if self.entry(SECTION_IMAGE, TITLE_ID).is_some() { TITLE_ID.to_string() } else { String::new() };
        let trophies = self.entries.iter().filter(|e| e.section == SECTION_ACHIEVEMENT).filter_map(|e| self.achievement(e)).collect();
        Game { id, name, banner, trophies }
    }

    fn achievement(&self, entry: &Entry) -> Option<Trophy> {
        let record = self.bytes(entry)?;
        let id = be_u32(record, 4)?;
        let image_id = be_u32(record, 8)?;
        let flags = be_u32(record, 16)?;
        let filetime = be_u64(record, 20)?;
        // The record states its own size; the strings follow it.
        let header = (be_u32(record, 0)? as usize).clamp(0x1C, record.len());
        let mut strings = utf16_strings(&record[header..]).into_iter();
        let (title, unlocked, locked) = (strings.next().unwrap_or_default(), strings.next().unwrap_or_default(), strings.next().unwrap_or_default());
        let has_icon = self.entry(SECTION_IMAGE, u64::from(image_id)).is_some();
        Some(Trophy {
            id: id.to_string(),
            title: if title.is_empty() { format!("Achievement {id}") } else { title },
            description: if unlocked.is_empty() { locked } else { unlocked },
            icon: if has_icon { image_id.to_string() } else { String::new() },
            hidden: flags & SHOW_UNACHIEVED == 0,
            platinum: false,
            unlocked_at: if flags & ACHIEVED == 0 { 0 } else { filetime_to_unix(filetime) },
        })
    }
}

/// A FILETIME (100 ns since 1601) as unix seconds, or 1 when it isn't a usable time.
fn filetime_to_unix(filetime: u64) -> u32 {
    (filetime / 10_000_000).checked_sub(FILETIME_UNIX_EPOCH).and_then(|s| u32::try_from(s).ok()).filter(|&t| t > 0).unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(text: &str) -> Vec<u8> {
        text.encode_utf16().chain([0]).flat_map(u16::to_be_bytes).collect()
    }

    fn achievement(id: u32, image: u32, flags: u32, filetime: u64, name: &str, desc: &str) -> Vec<u8> {
        let mut record: Vec<u8> = Vec::new();
        record.extend(0x1Cu32.to_be_bytes());
        record.extend(id.to_be_bytes());
        record.extend(image.to_be_bytes());
        record.extend(10u32.to_be_bytes());
        record.extend(flags.to_be_bytes());
        record.extend(filetime.to_be_bytes());
        record.extend(utf16(name));
        record.extend(utf16(desc));
        record.extend(utf16("locked text"));
        record
    }

    /// A GPD holding `entries` of (section, id, bytes), with one spare entry slot and a free record.
    fn gpd(entries: &[(u16, u64, Vec<u8>)]) -> Vec<u8> {
        let count = entries.len() as u32 + 1;
        let mut out = b"XDBF".to_vec();
        for v in [0x10000u32, count, entries.len() as u32, 1, 1] {
            out.extend(v.to_be_bytes());
        }
        let mut offset = 0u32;
        let mut data: Vec<u8> = Vec::new();
        for (section, id, bytes) in entries {
            out.extend(section.to_be_bytes());
            out.extend(id.to_be_bytes());
            out.extend(offset.to_be_bytes());
            out.extend((bytes.len() as u32).to_be_bytes());
            offset += bytes.len() as u32;
            data.extend(bytes);
        }
        out.extend([0u8; 18]);
        out.extend(offset.to_be_bytes());
        out.extend(u32::MAX.to_be_bytes());
        out.extend(data);
        out
    }

    #[test]
    fn reads_achievements_names_and_images() {
        // 2024-05-12T18:22:31Z as a FILETIME.
        let filetime = (1_715_538_151 + FILETIME_UNIX_EPOCH) * 10_000_000;
        let file = gpd(&[
            (SECTION_ACHIEVEMENT, 1, achievement(1, 7, ACHIEVED | SHOW_UNACHIEVED, filetime, "Finish the fight", "Beat it")),
            (SECTION_ACHIEVEMENT, 2, achievement(2, 8, 0, 0, "Secret", "")),
            (SECTION_IMAGE, 7, b"\x89PNG icon".to_vec()),
            (SECTION_IMAGE, TITLE_ID, b"\x89PNG title".to_vec()),
            (SECTION_STRING, TITLE_ID, utf16("Halo 3")),
        ]);
        let gpd = Gpd::parse(file).unwrap();
        let game = gpd.game("4D5307E6".into());
        assert_eq!(game.name, "Halo 3");
        assert_eq!(game.banner, "32768");
        assert_eq!(game.trophies.len(), 2);
        let first = &game.trophies[0];
        assert_eq!((first.title.as_str(), first.description.as_str(), first.icon.as_str()), ("Finish the fight", "Beat it", "7"));
        assert_eq!(first.unlocked_at, 1_715_538_151);
        assert!(!first.hidden);
        let second = &game.trophies[1];
        assert_eq!((second.unlocked_at, second.hidden, second.icon.as_str()), (0, true, ""), "no image 8 in the file");
        assert_eq!(second.description, "locked text");
        assert_eq!(gpd.entry(SECTION_IMAGE, 7), Some(&b"\x89PNG icon"[..]));
    }

    #[test]
    fn refuses_other_files() {
        assert!(Gpd::parse(b"NOTX".to_vec()).is_none());
        assert!(Gpd::parse(b"XDBF\0\x01\0\0\xFF\xFF\xFF\xFF".to_vec()).is_none(), "a cut-off header");
        assert_eq!(title_id(Path::new("x/4d5307e6.gpd")), Some("4D5307E6".into()));
        assert_eq!(title_id(Path::new("x/FFFE07D1.gpd")), None, "the dashboard's own file");
        assert_eq!(title_id(Path::new("x/Account")), None);
    }
}
