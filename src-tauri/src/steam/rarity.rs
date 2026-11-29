//! Global unlock percentages ("rarity") for Steam achievements.
//!
//! The stats files hold none. The client caches percentages for the achievements its
//! library page shows in `userdata/<account>/config/librarycache/<appid>.json`, which
//! often misses some; the public Web API has them all.

use std::collections::HashMap;
use std::fs;

use serde_json::Value;

use super::paths::SteamPaths;

/// Achievement API name -> percentage of players who unlocked it.
pub type Percents = HashMap<String, f32>;

/// Lists in the library cache's `achievements.data` with real percentages. The third list,
/// `vecAchievedHidden`, always has `flAchieved: 0`, so those come from the Web API instead.
const LIBRARY_CACHE_LISTS: [&str; 2] = ["vecHighlight", "vecUnachieved"];

/// Percentages from the library cache. Empty when the file is missing or unreadable.
pub fn local_percents(paths: &SteamPaths, app_id: u32) -> Percents {
    read_library_cache(paths, app_id).map(|json| parse_library_cache(&json)).unwrap_or_default()
}

/// What the library cache says about the player's progress in one game. Steam refreshes it
/// separately from the stats files, so it is only used to catch a schema that is out of date.
#[derive(Debug, Default, PartialEq)]
pub struct LibraryProgress {
    /// API names listed as not yet unlocked.
    pub unachieved: Vec<String>,
    /// How many achievements Steam says the game has.
    pub total: Option<usize>,
}

/// Progress from the library cache. Empty when the file is missing or unreadable.
pub fn local_progress(paths: &SteamPaths, app_id: u32) -> LibraryProgress {
    read_library_cache(paths, app_id).map(|json| parse_progress(&json)).unwrap_or_default()
}

fn read_library_cache(paths: &SteamPaths, app_id: u32) -> Option<Value> {
    serde_json::from_slice(&fs::read(paths.library_cache_path(app_id)).ok()?).ok()
}

/// The file is an array of `[key, value]` pairs; achievements sit under `"achievements"`.
fn achievements_data(json: &Value) -> Option<&Value> {
    json.as_array()
        .into_iter()
        .flatten()
        .find_map(|pair| (pair.get(0)?.as_str()? == "achievements").then(|| pair.get(1)?.get("data")).flatten())
}

fn parse_progress(json: &Value) -> LibraryProgress {
    let Some(data) = achievements_data(json) else {
        return LibraryProgress::default();
    };
    LibraryProgress {
        unachieved: data
            .get("vecUnachieved")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|entry| Some(entry.get("strID")?.as_str()?.to_string()))
            .collect(),
        total: data.get("nTotal").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok()),
    }
}

fn parse_library_cache(json: &Value) -> Percents {
    let mut percents = Percents::new();
    let Some(data) = achievements_data(json) else {
        return percents;
    };
    for list in LIBRARY_CACHE_LISTS {
        for entry in data.get(list).and_then(Value::as_array).into_iter().flatten() {
            let id = entry.get("strID").and_then(Value::as_str);
            let percent = entry.get("flAchieved").and_then(Value::as_f64);
            if let (Some(id), Some(percent)) = (id, percent) {
                percents.insert(id.to_string(), percent as f32);
            }
        }
    }
    percents
}

/// Every achievement's percentage from the public Web API. `None` on network errors and
/// for apps without achievements (the API answers those with 403).
pub async fn fetch_percents(client: &reqwest::Client, app_id: u32) -> Option<Percents> {
    let url = format!(
        "https://api.steampowered.com/ISteamUserStats/GetGlobalAchievementPercentagesForApp/v2/?gameid={app_id}"
    );
    let response = client.get(url).send().await.ok()?.error_for_status().ok()?;
    parse_global(&response.json().await.ok()?)
}

/// Every achievement's title and percentage, from the app's public achievements page on the Steam
/// Community. Unlike [`fetch_percents`] this has the titles, for matching achievements another
/// launcher tracks under its own ids. `None` on network errors or when the page has no list.
pub async fn fetch_titled_percents(client: &reqwest::Client, app_id: u32) -> Option<Vec<(String, f32)>> {
    let url = format!("https://steamcommunity.com/stats/{app_id}/achievements/?l=english");
    let html = client.get(url).send().await.ok()?.error_for_status().ok()?.text().await.ok()?;
    parse_achievements_page(&html)
}

/// Reads the page's server-rendered data: a JSON script whose `renderContext.queryData` is, as a
/// JSON string, the page's queries, among them the achievement list (`groups`) and the
/// percentages by each achievement's `internal_key`.
fn parse_achievements_page(html: &str) -> Option<Vec<(String, f32)>> {
    let start = html.find(r#"id="valve-ssr-data""#)?;
    let body_start = start + html[start..].find('>')? + 1;
    let body_end = body_start + html[body_start..].find("</script>")?;
    let page: Value = serde_json::from_str(&html[body_start..body_end]).ok()?;
    let queries: Value = serde_json::from_str(page["renderContext"]["queryData"].as_str()?).ok()?;
    let queries = queries["queries"].as_array()?;
    let data = |field: &str| queries.iter().map(|q| &q["state"]["data"]).find(|d| d.get(field).is_some());
    let percents = data("percentages")?["percentages"].as_object()?;
    let titled = data("groups")?["groups"]
        .as_array()?
        .iter()
        .flat_map(|group| group["achievements"].as_array().into_iter().flatten())
        .filter_map(|a| {
            let title = a["name"].as_str()?.trim();
            let percent = percents.get(&a["internal_key"].as_u64()?.to_string())?.as_f64()? as f32;
            (!title.is_empty()).then(|| (title.to_string(), percent.clamp(0.0, 100.0)))
        })
        .collect::<Vec<_>>();
    (!titled.is_empty()).then_some(titled)
}

fn parse_global(json: &Value) -> Option<Percents> {
    let list = json.get("achievementpercentages")?.get("achievements")?.as_array()?;
    Some(
        list.iter()
            .filter_map(|entry| {
                let name = entry.get("name")?.as_str()?;
                // Sent as a string such as "12.3"; older responses used a number.
                let percent = match entry.get("percent")? {
                    Value::String(s) => s.parse().ok()?,
                    other => other.as_f64()? as f32,
                };
                Some((name.to_string(), percent))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_titles_and_percentages_from_the_achievements_page() {
        // The page's shape, trimmed: queryData is itself a JSON string.
        let queries = json!({ "mutations": [], "queries": [
            { "queryKey": ["achievements", 1174180, "schema_v2"], "state": { "data": { "appid": 1174180, "groups": [
                { "id": 0, "achievements": [
                    { "internal_key": 25856, "api_name": "Achievement1", "name": "Back in the Mud", "hidden": true },
                    { "internal_key": 25858, "api_name": "Achievement2", "name": "Just a Scratch" },
                    { "internal_key": 99, "api_name": "NoPercent", "name": "Never Counted" }
                ]}
            ]}}},
            { "queryKey": ["achievements", 1174180, "globalpercentages"], "state": { "data": { "percentages": {
                "25856": 72.69999694824219, "25858": 85.5
            }}}}
        ]});
        let page = json!({ "route": "/achievements/:appid", "renderContext": { "queryData": queries.to_string() } });
        let html = format!(r#"<html><script type="application/json" id="valve-ssr-data" nonce="x">{page}</script></html>"#);
        assert_eq!(
            parse_achievements_page(&html).unwrap(),
            [("Back in the Mud".to_string(), 72.7), ("Just a Scratch".to_string(), 85.5)]
        );
        assert!(parse_achievements_page("<html>no data</html>").is_none());
    }

    #[test]
    fn reads_library_cache_lists_with_real_percentages() {
        let cache = json!([
            ["achievementmap", {"version": 5, "data": "[]"}],
            ["achievements", {"version": 2, "data": {
                "vecHighlight": [{"strID": "A", "bAchieved": true, "flAchieved": 1.7999999523162842}],
                "vecAchievedHidden": [{"strID": "B", "flAchieved": 0}],
                "vecUnachieved": [{"strID": "C", "flAchieved": 0.5}, {"strID": "NoPercent"}],
                "nTotal": 4
            }}]
        ]);
        let percents = parse_library_cache(&cache);
        assert_eq!(percents.len(), 2);
        assert!((percents["A"] - 1.8).abs() < 1e-6);
        assert!(!percents.contains_key("B"), "placeholder zeros are skipped");
        assert_eq!(percents["C"], 0.5);
    }

    #[test]
    fn reads_library_cache_progress() {
        let cache = json!([["achievements", {"version": 2, "data": {
            "vecHighlight": [{"strID": "A"}],
            "vecUnachieved": [{"strID": "C"}, {"flAchieved": 0.5}],
            "nTotal": 4
        }}]]);
        let progress = parse_progress(&cache);
        assert_eq!(progress, LibraryProgress { unachieved: vec!["C".into()], total: Some(4) });
        assert_eq!(parse_progress(&json!([["usernews", {}]])), LibraryProgress::default());
    }

    #[test]
    fn library_cache_without_achievements_is_empty() {
        assert!(parse_library_cache(&json!([["usernews", {}]])).is_empty());
        assert!(parse_library_cache(&json!({"achievements": {}})).is_empty());
    }

    #[test]
    fn reads_global_percentages_as_strings_or_numbers() {
        let body = json!({"achievementpercentages": {"achievements": [
            {"name": "FALL_100", "percent": "69.7"},
            {"name": "OLD", "percent": 3.25},
            {"name": "BAD", "percent": "n/a"}
        ]}});
        let percents = parse_global(&body).unwrap();
        assert_eq!(percents.len(), 2);
        assert_eq!(percents["FALL_100"], 69.7);
        assert_eq!(percents["OLD"], 3.25);
        assert!(parse_global(&json!({})).is_none());
    }
}
