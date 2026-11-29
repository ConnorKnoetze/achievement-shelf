//! Play time per game, from the account's `userdata/<account>/config/localconfig.vdf`.

use std::collections::HashMap;
use std::fs;

use super::paths::SteamPaths;
use super::vdf::{self, Vdf};

/// Minutes played per app ID, leaving out games never played.
pub fn load(paths: &SteamPaths) -> HashMap<u32, u32> {
    let path = paths.root.join("userdata").join(paths.account_id.to_string()).join("config").join("localconfig.vdf");
    fs::read_to_string(path).map(|text| parse(&text)).unwrap_or_default()
}

fn parse(text: &str) -> HashMap<u32, u32> {
    let doc = vdf::parse(text);
    let apps = ["UserLocalConfigStore", "Software", "Valve", "Steam", "apps"]
        .iter()
        .try_fold(&doc, |node, key| node.get(key));
    let Some(apps) = apps else { return HashMap::new() };
    apps.entries()
        .iter()
        .filter_map(|(id, app)| {
            let minutes: u32 = app.get("Playtime").and_then(Vdf::as_str)?.parse().ok()?;
            (minutes > 0).then_some((id.parse().ok()?, minutes))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_minutes_played_per_app() {
        let text = r#""UserLocalConfigStore" { "Software" { "Valve" { "Steam" { "apps" {
            "218" { "LastPlayed" "1617514404" "Playtime" "2033" }
            "440" { "Playtime" "0" }
            "7" { "cloud" { "last_sync_state" "synchronized" } }
        } } } } }"#;
        assert_eq!(parse(text), HashMap::from([(218, 2033)]));
    }
}
