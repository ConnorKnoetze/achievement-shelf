//! Emulators: trophies and achievements that RPCS3 (PS3), shadPS4 (PS4), Xenia Canary (Xbox 360)
//! and the Bloodborne Windows port save on this PC.
//!
//! All four are portable: they keep their saves next to their own program, wherever it was
//! unpacked. So each is looked for in its default places, in the folders Windows recorded its
//! program being run from, and in the folder its program runs from whenever it is running;
//! folders found running are remembered in `emulators.json`.
//! While an emulator runs, its save files are checked every few seconds for new unlocks
//! ([`spawn`]).

mod bbport;
mod rpcs3;
mod shadps4;
mod xenia;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::achievement::{crown_platinum, game_key, Achievement, Source};
use crate::{processes, store};

const REMEMBERED_FILE: &str = "emulators.json";
/// How often save files are checked while an emulator runs, and otherwise.
const CHECK_RUNNING: Duration = Duration::from_secs(10);
const CHECK_IDLE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Emulator {
    Rpcs3,
    Shadps4,
    Xenia,
    Bbport,
}

const EMULATORS: [Emulator; 4] = [Emulator::Rpcs3, Emulator::Shadps4, Emulator::Xenia, Emulator::Bbport];

impl Emulator {
    pub fn source(self) -> Source {
        match self {
            Emulator::Rpcs3 => Source::Rpcs3,
            Emulator::Shadps4 => Source::Shadps4,
            Emulator::Xenia => Source::Xenia,
            Emulator::Bbport => Source::Bbport,
        }
    }

    pub fn from_source(source: Source) -> Option<Self> {
        EMULATORS.into_iter().find(|e| e.source() == source)
    }

    /// Lower-case program names.
    fn programs(self) -> &'static [&'static str] {
        match self {
            Emulator::Rpcs3 => &["rpcs3.exe"],
            Emulator::Shadps4 => &["shadps4.exe"],
            Emulator::Xenia => &["xenia_canary.exe", "xenia.exe"],
            Emulator::Bbport => &["bloodborne.exe", "play bloodborne.exe", "bb-probe.exe"],
        }
    }

    /// Where the saves are for a copy of the emulator installed in `program_dir`.
    fn data_root(self, program_dir: &Path) -> Option<PathBuf> {
        match self {
            Emulator::Rpcs3 => rpcs3::data_root(program_dir),
            Emulator::Shadps4 => Some(program_dir.join("user")),
            Emulator::Xenia => Some(program_dir.join("content")),
            Emulator::Bbport => bbport::data_root(program_dir),
        }
    }

    /// Save folders in the places the emulator uses when it isn't kept portable.
    fn default_roots(self) -> Vec<PathBuf> {
        let env = |name: &str| std::env::var_os(name).map(PathBuf::from);
        match self {
            Emulator::Rpcs3 => env("RPCS3_CONFIG_DIR").and_then(|dir| rpcs3::data_root(&dir)).into_iter().collect(),
            Emulator::Shadps4 => env("APPDATA").map(|dir| dir.join("shadPS4")).into_iter().collect(),
            Emulator::Xenia => env("USERPROFILE").map(|dir| dir.join("Documents").join("Xenia").join("content")).into_iter().collect(),
            // Only ever unpacked somewhere of the player's choosing.
            Emulator::Bbport => Vec::new(),
        }
    }

    /// Whether `root` holds this emulator's saves.
    fn has_saves(self, root: &Path) -> bool {
        match self {
            Emulator::Rpcs3 => root.join("home").is_dir(),
            Emulator::Shadps4 => root.join("home").is_dir() || root.join("trophy").is_dir(),
            Emulator::Xenia => root.is_dir(),
            Emulator::Bbport => bbport::has_saves(root),
        }
    }

    fn read_games(self, root: &Path) -> Vec<Game> {
        match self {
            Emulator::Rpcs3 => rpcs3::games(root),
            Emulator::Shadps4 => shadps4::games(root),
            Emulator::Xenia => xenia::games(root),
            Emulator::Bbport => bbport::games(root),
        }
    }

    /// The save files that change when something unlocks.
    fn save_files(self, root: &Path) -> Vec<PathBuf> {
        match self {
            Emulator::Rpcs3 => rpcs3::save_files(root),
            Emulator::Shadps4 => shadps4::save_files(root),
            Emulator::Xenia => xenia::save_files(root),
            Emulator::Bbport => bbport::save_files(root),
        }
    }

    fn image(self, root: &Path, game_id: &str, name: &str) -> Option<Vec<u8>> {
        match self {
            Emulator::Rpcs3 => rpcs3::image(root, game_id, name),
            Emulator::Shadps4 => shadps4::image(root, game_id, name),
            Emulator::Xenia => xenia::image(root, game_id, name),
            Emulator::Bbport => bbport::image(root, game_id, name),
        }
    }
}

/// A game as an emulator saved it.
#[derive(Debug, Default, Clone, PartialEq)]
struct Game {
    /// The trophy set id (`NPWR01234_00`) or Xbox 360 title id (`4D5307E6`).
    id: String,
    name: String,
    /// The image used as the game's banner, named as [`image`] takes it. Empty when none.
    banner: String,
    trophies: Vec<Trophy>,
}

#[derive(Debug, Default, Clone, PartialEq)]
struct Trophy {
    id: String,
    title: String,
    description: String,
    /// Named as [`image`] takes it.
    icon: String,
    hidden: bool,
    /// Whether it's a PlayStation game's platinum trophy.
    platinum: bool,
    /// Unix seconds; 0 while locked, 1 when unlocked at an unknown time.
    unlocked_at: u32,
}

/// Whether a game id is safe to use in a path, such as `NPWR01234_00` or `4D5307E6`.
fn is_game_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether an image name is a plain file name such as `TROP001.PNG`, or a number.
fn is_image_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_') && !name.contains("..")
}

/// Sub-folders of `dir`.
fn sub_dirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    dirs
}

/// Program folders found running, by emulator, remembered across runs.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Remembered {
    folders: BTreeMap<Emulator, Vec<PathBuf>>,
}

fn remembered_path(data_dir: &Path) -> PathBuf {
    data_dir.join(REMEMBERED_FILE)
}

/// Each emulator's known program folders: those remembered from seeing it run, then those
/// Windows recorded it being run from ([`processes::run_history`]), so a copy is found before
/// the shelf has seen it running.
fn program_dirs(data_dir: &Path) -> BTreeMap<Emulator, Vec<PathBuf>> {
    let mut dirs = store::load::<Remembered>(&remembered_path(data_dir)).folders;
    let programs: Vec<&str> = EMULATORS.iter().flat_map(|e| e.programs().iter().copied()).collect();
    for program in processes::run_history(&programs) {
        let name = program.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        let (Some(emulator), Some(dir)) = (EMULATORS.into_iter().find(|e| e.programs().contains(&name.as_str())), program.parent()) else { continue };
        let folders = dirs.entry(emulator).or_default();
        if !folders.iter().any(|f| f == dir) {
            folders.push(dir.to_path_buf());
        }
    }
    dirs
}

/// Every emulator save folder that exists: defaults, then known program folders.
fn roots(data_dir: &Path) -> Vec<(Emulator, PathBuf)> {
    let program_dirs = program_dirs(data_dir);
    let mut seen = HashSet::new();
    let mut roots = Vec::new();
    for emulator in EMULATORS {
        let from_programs = program_dirs.get(&emulator).into_iter().flatten().filter_map(|dir| emulator.data_root(dir));
        for root in emulator.default_roots().into_iter().chain(from_programs) {
            if emulator.has_saves(&root) && seen.insert((emulator, root.clone())) {
                roots.push((emulator, root));
            }
        }
    }
    roots
}

/// The RPCS3 folders to read play time from: `RPCS3_CONFIG_DIR`, then known program folders.
fn rpcs3_dirs(data_dir: &Path) -> Vec<PathBuf> {
    let mut program_dirs = program_dirs(data_dir);
    let from_env = std::env::var_os("RPCS3_CONFIG_DIR").map(PathBuf::from);
    let mut seen = HashSet::new();
    from_env.into_iter().chain(program_dirs.remove(&Emulator::Rpcs3).unwrap_or_default()).filter(|dir| seen.insert(dir.clone())).collect()
}

/// The shadPS4 save folders, which hold its play time too.
fn shadps4_roots(roots: &[(Emulator, PathBuf)]) -> impl Iterator<Item = &PathBuf> {
    roots.iter().filter(|(e, _)| *e == Emulator::Shadps4).map(|(_, root)| root)
}

/// Minutes played, keyed by [`game_key`], from the emulators that record it (RPCS3 and
/// shadPS4). A game played in two copies adds up both.
fn playtimes(data_dir: &Path, roots: &[(Emulator, PathBuf)]) -> HashMap<String, u32> {
    let rpcs3 = rpcs3_dirs(data_dir).into_iter().flat_map(|dir| rpcs3::playtimes(&dir)).map(|(id, m)| (game_key(Source::Rpcs3, &id), m));
    let shadps4 = shadps4_roots(roots).flat_map(|root| shadps4::playtimes(root)).map(|(id, m)| (game_key(Source::Shadps4, &id), m));
    let mut minutes: HashMap<String, u32> = HashMap::new();
    for (key, m) in rpcs3.chain(shadps4) {
        let total = minutes.entry(key).or_default();
        *total = total.saturating_add(m);
    }
    minutes
}

/// Save folders the shelf last read, for [`image`].
static ROOTS: Mutex<Vec<(Emulator, PathBuf)>> = Mutex::new(Vec::new());

/// What the shelf reads: every game the emulators on this PC have saved.
pub struct Emulators {
    found: Vec<(Emulator, Vec<Game>)>,
    minutes: HashMap<String, u32>,
}

impl Emulators {
    /// The emulators with saves on this PC, or `None` when there are none.
    pub fn locate(data_dir: &Path) -> Option<Self> {
        let roots = roots(data_dir);
        if roots.is_empty() {
            return None;
        }
        *ROOTS.lock().unwrap() = roots.clone();
        let minutes = playtimes(data_dir, &roots);
        let mut found: Vec<(Emulator, Vec<Game>)> = Vec::new();
        for (emulator, root) in roots {
            let games = emulator.read_games(&root);
            match found.iter_mut().find(|(e, _)| *e == emulator) {
                Some((_, all)) => {
                    // The same game saved in two places (two copies, or two users): the first wins.
                    let known: HashSet<String> = all.iter().map(|g| g.id.clone()).collect();
                    all.extend(games.into_iter().filter(|g| !known.contains(&g.id)));
                }
                None => found.push((emulator, games)),
            }
        }
        Some(Self { found, minutes })
    }

    /// Minutes played, keyed by [`game_key`], for the emulators that record it.
    pub fn playtimes(&self) -> HashMap<String, u32> {
        self.minutes.clone()
    }

    /// The sources found, for the picker's launcher list.
    pub fn sources(&self) -> Vec<Source> {
        self.found.iter().map(|(e, _)| e.source()).collect()
    }

    /// Every unlocked trophy and achievement, with each game's platinum marked.
    pub fn load_all(&self) -> Vec<Achievement> {
        self.found.iter().flat_map(|(emulator, games)| achievements(emulator.source(), games)).collect()
    }

    /// Each game's name, keyed by [`game_key`].
    pub fn names(&self) -> HashMap<String, String> {
        self.games().filter(|(_, g)| !g.name.is_empty()).map(|(source, g)| (game_key(source, &g.id), g.name.clone())).collect()
    }

    /// Each game's banner image name, keyed by [`game_key`].
    pub fn banners(&self) -> HashMap<String, String> {
        self.games().filter(|(_, g)| !g.banner.is_empty()).map(|(source, g)| (game_key(source, &g.id), g.banner.clone())).collect()
    }

    /// Every trophy of each game, locked or not, as (id, title), keyed by [`game_key`]. For
    /// matching them with online rarity lists.
    pub fn trophy_lists(&self) -> HashMap<String, Vec<(String, String)>> {
        self.games()
            .map(|(source, g)| (game_key(source, &g.id), g.trophies.iter().map(|t| (t.id.clone(), t.title.clone())).collect()))
            .collect()
    }

    fn games(&self) -> impl Iterator<Item = (Source, &Game)> {
        self.found.iter().flat_map(|(emulator, games)| games.iter().map(|g| (emulator.source(), g)))
    }
}

/// A game's unlocked trophies. A PlayStation game's own platinum trophy is its platinum; any other
/// game gets the usual one, the unlock that completed it.
fn achievements(source: Source, games: &[Game]) -> Vec<Achievement> {
    let mut all = Vec::new();
    let mut complete = HashSet::new();
    let mut platinums = HashSet::new();
    for game in games {
        for trophy in &game.trophies {
            if trophy.platinum {
                platinums.insert((game.id.clone(), trophy.id.clone()));
            }
            if trophy.unlocked_at == 0 {
                continue;
            }
            all.push(Achievement {
                source,
                game_id: game.id.clone(),
                api_name: trophy.id.clone(),
                title: trophy.title.clone(),
                description: trophy.description.clone(),
                hidden: trophy.hidden,
                icon: trophy.icon.clone(),
                unlocked_at: trophy.unlocked_at,
                rarity: None,
                platinum: false,
            });
        }
        let has_platinum = game.trophies.iter().any(|t| t.platinum);
        if !has_platinum && !game.trophies.is_empty() && game.trophies.iter().all(|t| t.unlocked_at > 0) {
            complete.insert(game.id.clone());
        }
    }
    crown_platinum(&mut all, |a| complete.contains(&a.game_id));
    // After the crowning, which clears every other mark.
    for achievement in &mut all {
        achievement.platinum |= platinums.contains(&(achievement.game_id.clone(), achievement.api_name.clone()));
    }
    all
}

/// An image an emulator saved for a game: a trophy icon or the game's own art. `name` is what
/// [`Emulators::load_all`] and [`Emulators::banners`] give.
pub fn image(source: Source, game_id: &str, name: &str) -> Option<Vec<u8>> {
    let emulator = Emulator::from_source(source)?;
    if !is_game_id(game_id) || !is_image_name(name) {
        return None;
    }
    let roots: Vec<PathBuf> = ROOTS.lock().unwrap().iter().filter(|(e, _)| *e == emulator).map(|(_, r)| r.clone()).collect();
    roots.iter().find_map(|root| emulator.image(root, game_id, name))
}

/// The size and change time of every save and play time file, to tell when one changes.
fn fingerprint(data_dir: &Path) -> Vec<(PathBuf, u64, Option<SystemTime>)> {
    let roots = roots(data_dir);
    let playtime_files = rpcs3_dirs(data_dir)
        .into_iter()
        .flat_map(|dir| rpcs3::playtime_files(&dir))
        .chain(shadps4_roots(&roots).flat_map(|root| shadps4::playtime_files(root)));
    let mut all: Vec<_> = roots
        .iter()
        .flat_map(|(emulator, root)| emulator.save_files(root))
        .chain(playtime_files)
        .filter_map(|path| {
            let meta = std::fs::metadata(&path).ok()?;
            Some((path, meta.len(), meta.modified().ok()))
        })
        .collect();
    all.sort();
    all
}

/// Remembers the program folders of emulators running now. Returns whether any was new.
fn remember_running(data_dir: &Path) -> (bool, bool) {
    let programs: Vec<&str> = EMULATORS.iter().flat_map(|e| e.programs().iter().copied()).collect();
    let running = processes::running_paths(&programs);
    if running.is_empty() {
        return (false, false);
    }
    let path = remembered_path(data_dir);
    let mut remembered: Remembered = store::load(&path);
    let mut added = false;
    for program in &running {
        let name = program.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        let (Some(emulator), Some(dir)) = (EMULATORS.into_iter().find(|e| e.programs().contains(&name.as_str())), program.parent()) else { continue };
        let folders = remembered.folders.entry(emulator).or_default();
        if !folders.iter().any(|f| f == dir) {
            folders.push(dir.to_path_buf());
            added = true;
        }
    }
    if added {
        store::save(&path, &remembered);
    }
    (true, added)
}

/// Starts the thread that finds running emulators and spots new unlocks in their saves.
/// `on_change` is called when either changes what the shelf shows.
pub fn spawn(data_dir: PathBuf, on_change: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let mut last = fingerprint(&data_dir);
        loop {
            let (running, added) = remember_running(&data_dir);
            let now = fingerprint(&data_dir);
            if added || now != last {
                last = now;
                on_change();
            }
            std::thread::sleep(if running { CHECK_RUNNING } else { CHECK_IDLE });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trophy(id: &str, platinum: bool, unlocked_at: u32) -> Trophy {
        Trophy { id: id.into(), title: id.into(), platinum, unlocked_at, ..Trophy::default() }
    }

    #[test]
    fn crowns_platinum_trophies_and_completed_games() {
        let games = [
            Game { id: "NPWR00001_00".into(), trophies: vec![trophy("0", true, 10), trophy("1", false, 20), trophy("2", false, 0)], ..Game::default() },
            Game { id: "4D5307E6".into(), trophies: vec![trophy("1", false, 5), trophy("2", false, 7)], ..Game::default() },
            Game { id: "NPWR00002_00".into(), trophies: vec![trophy("0", true, 0), trophy("1", false, 3)], ..Game::default() },
        ];
        let all = achievements(Source::Rpcs3, &games);
        let crowned: Vec<(&str, &str)> = all.iter().filter(|a| a.platinum).map(|a| (a.game_id.as_str(), a.api_name.as_str())).collect();
        assert_eq!(crowned.len(), 2);
        assert!(crowned.contains(&("NPWR00001_00", "0")), "the platinum trophy, not a later one");
        assert!(crowned.contains(&("4D5307E6", "2")), "the unlock that completed a game without a platinum");
        assert_eq!(all.len(), 5, "locked trophies are left out");
    }

    #[test]
    fn checks_ids_and_image_names() {
        assert!(is_game_id("NPWR01234_00") && is_game_id("4D5307E6"));
        assert!(!is_game_id("../x") && !is_game_id("a\\b") && !is_game_id(""));
        assert!(is_image_name("TROP001.PNG") && is_image_name("32768"));
        assert!(!is_image_name("../ICON0.PNG") && !is_image_name("a/b.png") && !is_image_name(".."));
    }
}
