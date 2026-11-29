//! Game shelves: shelves the user curates from one game's achievements in the exporter, saved
//! so they can be used again at any time. Each holds its levels of achievements (as
//! [`TrophyKey`]s, as the main shelf's trophy levels do), how many go on a rail, and the art
//! drawn behind it.
//!
//! Today they are only drawn into exported pictures. Showing a game shelf on the desktop, in place
//! of or beside the main shelf, is planned, so this format describes the shelf itself and not one
//! exported picture of it: how a picture is framed is the exporter's, kept with the exporter.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::settings::{TrophyKey, MAX_LEVELS, MAX_PER_ROW, MIN_PER_ROW};
use crate::store;

const FILE: &str = "game-shelves.json";
/// User-chosen backdrops, copied here so a shelf keeps its art after the original file moves.
const BACKDROP_DIR: &str = "backdrops";
const MAX_SHELVES: usize = 200;
const MAX_NAME: usize = 80;
/// The largest backdrop image taken, in bytes.
pub const MAX_BACKDROP_BYTES: usize = 25 * 1024 * 1024;

/// The art behind a game shelf.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Backdrop {
    /// The game's banner, as the shelf's certificate shows it.
    Banner,
    /// A picture from the game's store page (see `icons::store_art`).
    Store { url: String },
    /// A picture the user chose, kept under `backdrops/` by [`save_backdrop`].
    File { name: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameShelf {
    pub id: String,
    pub name: String,
    /// The game's copies on each launcher it is on (`game_key`s); the first names its art.
    pub game_keys: Vec<String>,
    /// The achievements on each level, top first.
    pub levels: Vec<Vec<TrophyKey>>,
    pub per_row: usize,
    #[serde(default)]
    pub backdrop: Option<Backdrop>,
    /// How much the backdrop is darkened (0-1) and blurred (px) behind the shelf.
    #[serde(default = "default_dim")]
    pub backdrop_dim: f64,
    #[serde(default)]
    pub backdrop_blur: f64,
}

fn default_dim() -> f64 {
    0.35
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    shelves: Vec<GameShelf>,
}

fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE)
}

pub fn list(data_dir: &Path) -> Vec<GameShelf> {
    store::load::<Saved>(&path(data_dir)).shelves
}

fn is_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// `shelf` tidied and checked as it comes from the exporter: a name, levels within the shelf's
/// limits with no achievement twice, and art that is safe to load.
fn checked(mut shelf: GameShelf, is_store_url: impl Fn(&str) -> bool) -> Result<GameShelf, String> {
    shelf.name = shelf.name.chars().filter(|c| !c.is_control()).take(MAX_NAME).collect::<String>().trim().to_string();
    if shelf.name.is_empty() {
        return Err("Give the shelf a name.".into());
    }
    if shelf.game_keys.is_empty() || shelf.game_keys.len() > 8 || shelf.game_keys.iter().any(|k| k.len() > 200) {
        return Err("The shelf has no game.".into());
    }
    shelf.per_row = shelf.per_row.clamp(MIN_PER_ROW, MAX_PER_ROW);
    shelf.levels.retain(|level| !level.is_empty());
    if shelf.levels.is_empty() {
        return Err("Put at least one achievement on the shelf.".into());
    }
    if shelf.levels.len() > MAX_LEVELS || shelf.levels.iter().any(|level| level.len() > shelf.per_row) {
        return Err("The shelf has more achievements than its rails hold.".into());
    }
    let keys: Vec<&TrophyKey> = shelf.levels.iter().flatten().collect();
    if keys.iter().enumerate().any(|(i, key)| keys[..i].contains(key)) {
        return Err("An achievement is on the shelf twice.".into());
    }
    match &shelf.backdrop {
        Some(Backdrop::Store { url }) if !is_store_url(url) => return Err("That picture isn't from the game's store page.".into()),
        Some(Backdrop::File { name }) if !is_backdrop_name(name) => return Err("That picture can't be used.".into()),
        _ => {}
    }
    shelf.backdrop_dim = if shelf.backdrop_dim.is_finite() { shelf.backdrop_dim.clamp(0.0, 1.0) } else { default_dim() };
    shelf.backdrop_blur = if shelf.backdrop_blur.is_finite() { shelf.backdrop_blur.clamp(0.0, 40.0) } else { 0.0 };
    Ok(shelf)
}

/// Saves `shelf`, replacing the one with its id, or adding it with a new id when it has none.
/// Returns it as saved.
pub fn save(data_dir: &Path, shelf: GameShelf, is_store_url: impl Fn(&str) -> bool) -> Result<GameShelf, String> {
    let mut shelf = checked(shelf, is_store_url)?;
    let mut saved: Saved = store::load(&path(data_dir));
    match saved.shelves.iter_mut().find(|s| s.id == shelf.id) {
        Some(existing) if is_id(&shelf.id) => *existing = shelf.clone(),
        _ => {
            if saved.shelves.len() >= MAX_SHELVES {
                return Err(format!("You can keep up to {MAX_SHELVES} game shelves."));
            }
            shelf.id = new_id()?;
            saved.shelves.push(shelf.clone());
        }
    }
    store::save(&path(data_dir), &saved);
    Ok(shelf)
}

/// Deletes the shelf `id`, and its backdrop when no other shelf uses it.
pub fn delete(data_dir: &Path, id: &str) {
    let mut saved: Saved = store::load(&path(data_dir));
    let Some(at) = saved.shelves.iter().position(|s| s.id == id) else { return };
    let removed = saved.shelves.remove(at);
    store::save(&path(data_dir), &saved);
    if let Some(Backdrop::File { name }) = removed.backdrop {
        if !saved.shelves.iter().any(|s| s.backdrop == Some(Backdrop::File { name: name.clone() })) && is_backdrop_name(&name) {
            let _ = std::fs::remove_file(data_dir.join(BACKDROP_DIR).join(name));
        }
    }
}

/// The image type of `bytes`, by its contents, as the extension it is saved with.
fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpg")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else if bytes.starts_with(b"GIF8") {
        Some("gif")
    } else {
        None
    }
}

/// A backdrop's file name: a hash of its contents and its type, as [`save_backdrop`] names it.
fn is_backdrop_name(name: &str) -> bool {
    let Some((hash, ext)) = name.split_once('.') else { return false };
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && matches!(ext, "png" | "jpg" | "webp" | "gif")
}

/// Keeps a picture the user chose as a backdrop, named by its contents, and returns its name.
pub fn save_backdrop(data_dir: &Path, bytes: &[u8]) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    if bytes.len() > MAX_BACKDROP_BYTES {
        return Err("That picture is too large; choose one under 25 MB.".into());
    }
    let ext = image_extension(bytes).ok_or("Choose a PNG, JPEG, WebP or GIF picture.")?;
    let hash: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    let name = format!("{hash}.{ext}");
    let dir = data_dir.join(BACKDROP_DIR);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(&name);
    if !file.exists() {
        std::fs::write(&file, bytes).map_err(|e| format!("The picture couldn't be kept: {e}"))?;
    }
    Ok(name)
}

/// A kept backdrop's contents, or `None` when the name is unsafe or the file is gone.
pub fn read_backdrop(data_dir: &Path, name: &str) -> Option<Vec<u8>> {
    is_backdrop_name(name).then(|| std::fs::read(data_dir.join(BACKDROP_DIR).join(name)).ok()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::achievement::Source;

    fn key(api: &str) -> TrophyKey {
        TrophyKey { source: Source::Steam, game_id: "1174180".into(), api_name: api.into() }
    }

    fn shelf(levels: Vec<Vec<TrophyKey>>) -> GameShelf {
        GameShelf {
            id: String::new(),
            name: " Red Dead Redemption 2 ".into(),
            game_keys: vec!["steam:1174180".into()],
            levels,
            per_row: 6,
            backdrop: Some(Backdrop::Banner),
            backdrop_dim: 0.35,
            backdrop_blur: 0.0,
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("achievement-shelf-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn saves_and_replaces_shelves() {
        let dir = temp_dir("game-shelves");
        let saved = save(&dir, shelf(vec![vec![key("a"), key("b")], vec![]]), |_| false).unwrap();
        assert!(is_id(&saved.id));
        assert_eq!(saved.name, "Red Dead Redemption 2");
        assert_eq!(saved.levels.len(), 1, "empty levels are dropped");
        assert_eq!(list(&dir), vec![saved.clone()]);

        let renamed = save(&dir, GameShelf { name: "RDR2".into(), ..saved.clone() }, |_| false).unwrap();
        assert_eq!(renamed.id, saved.id);
        assert_eq!(list(&dir).len(), 1);
        assert_eq!(list(&dir)[0].name, "RDR2");

        let other = save(&dir, GameShelf { id: "zz".into(), ..saved.clone() }, |_| false).unwrap();
        assert_ne!(other.id, saved.id, "an unknown or bad id gets a new one");
        delete(&dir, &saved.id);
        assert_eq!(list(&dir), vec![other]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_bad_shelves() {
        let empty = checked(shelf(vec![vec![]]), |_| true);
        assert!(empty.is_err());
        assert!(checked(GameShelf { name: " \n".into(), ..shelf(vec![vec![key("a")]]) }, |_| true).is_err());
        assert!(checked(shelf(vec![vec![key("a"), key("a")]]), |_| true).is_err(), "twice on the shelf");
        let long = (0..7).map(|i| key(&i.to_string())).collect();
        assert!(checked(shelf(vec![long]), |_| true).is_err(), "longer than a rail");
        let store = GameShelf { backdrop: Some(Backdrop::Store { url: "https://evil.example/a.jpg".into() }), ..shelf(vec![vec![key("a")]]) };
        assert!(checked(store.clone(), |_| false).is_err());
        assert!(checked(store, |_| true).is_ok());
        let file = GameShelf { backdrop: Some(Backdrop::File { name: "../settings.json".into() }), ..shelf(vec![vec![key("a")]]) };
        assert!(checked(file, |_| true).is_err());
        let wild = checked(GameShelf { backdrop_dim: f64::NAN, backdrop_blur: 500.0, ..shelf(vec![vec![key("a")]]) }, |_| true).unwrap();
        assert_eq!((wild.backdrop_dim, wild.backdrop_blur), (0.35, 40.0));
    }

    #[test]
    fn keeps_backdrops_by_their_contents() {
        let dir = temp_dir("backdrops");
        assert!(save_backdrop(&dir, b"not a picture").is_err());
        let jpeg = [0xff, 0xd8, 0xff, 0xe0, 1, 2, 3];
        let name = save_backdrop(&dir, &jpeg).unwrap();
        assert!(name.ends_with(".jpg") && is_backdrop_name(&name));
        assert_eq!(save_backdrop(&dir, &jpeg).unwrap(), name, "the same picture is kept once");
        assert_eq!(read_backdrop(&dir, &name).as_deref(), Some(&jpeg[..]));
        assert!(read_backdrop(&dir, "../game-shelves.json").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
