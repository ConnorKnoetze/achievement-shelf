//! What's new in an update. The update check saves the release notes just before the installer
//! runs; the version it installed finds them on its first start and shows them once.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Kept in the app's data folder only between the install and the next start.
const FILE_NAME: &str = "release-notes.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseNotes {
    /// The version the notes describe.
    pub version: String,
    /// The `## Release notes` section of the release, in Markdown (see AGENTS.md).
    pub notes: String,
}

fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE_NAME)
}

/// Whether the notes say anything to a user. A release without a notes section gets a single
/// generic line (.github/workflows/release.yml), which isn't worth a window.
fn worth_showing(notes: &str) -> bool {
    notes.lines().map(str::trim_start).any(|line| line.starts_with("- ") || line.starts_with("* "))
}

/// Saves the notes of the update about to install. Notes with nothing to show aren't saved.
pub fn save(data_dir: &Path, version: &str, notes: Option<&str>) {
    let Some(notes) = notes.filter(|notes| worth_showing(notes)) else { return };
    let saved = ReleaseNotes { version: version.to_owned(), notes: notes.to_owned() };
    let result = serde_json::to_vec(&saved)
        .map_err(|e| e.to_string())
        .and_then(|bytes| fs::create_dir_all(data_dir).and_then(|_| fs::write(path(data_dir), bytes)).map_err(|e| e.to_string()));
    if let Err(e) = result {
        eprintln!("achievement-shelf: could not save the release notes: {e}");
    }
}

/// Forgets saved notes, for an update that didn't install.
pub fn discard(data_dir: &Path) {
    let _ = fs::remove_file(path(data_dir));
}

/// Takes the saved notes, if they describe `current_version`. They are removed either way, so
/// they show only once, and notes of an update that never installed don't linger.
pub fn take(data_dir: &Path, current_version: &str) -> Option<ReleaseNotes> {
    let text = fs::read_to_string(path(data_dir)).ok()?;
    discard(data_dir);
    serde_json::from_str::<ReleaseNotes>(&text).ok().filter(|saved| saved.version == current_version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_only_notes_with_a_list() {
        assert!(worth_showing("### New\n- Drag achievements to reorder them."));
        assert!(worth_showing("### Fixed\n  * Indented bullet"));
        assert!(!worth_showing("Built from abc123. Installed copies update automatically on next launch."));
        assert!(!worth_showing(""));
    }

    #[test]
    fn notes_show_once_and_only_for_their_version() {
        let dir = std::env::temp_dir().join(format!("achievement-shelf-notes-{}", std::process::id()));
        save(&dir, "1.0.5", Some("### New\n- A thing"));
        assert!(take(&dir, "1.0.4").is_none());
        assert!(take(&dir, "1.0.5").is_none(), "a mismatched take removes the notes");

        save(&dir, "1.0.5", Some("### New\n- A thing"));
        let notes = take(&dir, "1.0.5").expect("saved notes for this version");
        assert_eq!(notes.notes, "### New\n- A thing");
        assert!(take(&dir, "1.0.5").is_none(), "notes show only once");

        save(&dir, "1.0.6", Some("Built from abc123."));
        assert!(!path(&dir).exists(), "notes without a list aren't saved");
        let _ = fs::remove_dir_all(&dir);
    }
}
