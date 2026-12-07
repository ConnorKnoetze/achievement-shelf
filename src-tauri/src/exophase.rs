//! Trophy and achievement rarity from Exophase, for games played in emulators, whose saves
//! hold none.
//!
//! The public search API finds a game's trophy page; the page lists every trophy with the
//! percentage of Exophase's tracked players who earned it. A game is matched by platform and
//! name, and its trophies by title (and, for PlayStation sets, by position as a fallback).

use std::collections::HashMap;

use serde_json::Value;

use crate::achievement::{normalize_name as normalize, Source};
use crate::steam::rarity::Percents;

const SEARCH_URL: &str = "https://api.exophase.com/public/archive/games";
const PAGE_PREFIX: &str = "https://www.exophase.com/game/";
/// Where trophy pages' icons are served from.
const ICON_PREFIX: &str = "https://m.exophase.com/";
/// Trophy pages tried per game, for games with regional versions.
const MAX_CANDIDATES: usize = 3;

/// A game the search found.
#[derive(Debug, Clone, PartialEq)]
struct Candidate {
    title: String,
    total_awards: usize,
    players: u64,
    platforms: Vec<String>,
    awards_url: String,
}

/// One trophy on a game's page.
#[derive(Debug, Clone, PartialEq)]
struct Award {
    /// Position on the page, from 1.
    order: u32,
    title: String,
    percent: f32,
    /// The trophy's icon at its largest size, when the page shows one.
    icon: Option<String>,
}

/// What a game's trophy page says about the trophies matched on it, keyed by trophy id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Trophies {
    pub percents: Percents,
    /// Public icon URLs.
    pub icons: HashMap<String, String>,
}

/// The search platform and Exophase's platform slug for an emulator.
fn platform(source: Source) -> Option<(&'static str, &'static str)> {
    match source {
        Source::Rpcs3 => Some(("psn", "ps3")),
        Source::Shadps4 | Source::Bbport => Some(("psn", "ps4")),
        Source::Xenia => Some(("xbox", "xbox-360")),
        _ => None,
    }
}

/// The name to search for: Exophase finds nothing when the name has a ™, ® or ©, which
/// trophy files often add.
fn search_name(name: &str) -> String {
    name.split(|c| matches!(c, '™' | '®' | '©')).collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Percentages and icons for a game's trophies. `trophies` is every trophy the game has, locked
/// or not, as (id, title). `None` when the request failed, so the caller keeps its last good
/// answer; empty when Exophase has no matching game.
pub async fn fetch_trophies(client: &reqwest::Client, source: Source, name: &str, trophies: &[(String, String)]) -> Option<Trophies> {
    fetch_trophies_on(client, platform(source)?, name, trophies).await
}

/// Percentages for a game's trophies, keyed by trophy id, for a game on a platform given as
/// Exophase's search platform and platform slug, such as `("psn", "ps4")` or
/// `("xbox", "xbox-one")`. As [`fetch_trophies`] otherwise.
pub async fn fetch_percents_on(
    client: &reqwest::Client,
    platform: (&str, &str),
    name: &str,
    trophies: &[(String, String)],
) -> Option<Percents> {
    fetch_trophies_on(client, platform, name, trophies).await.map(|t| t.percents)
}

async fn fetch_trophies_on(
    client: &reqwest::Client,
    (search_platform, slug): (&str, &str),
    name: &str,
    trophies: &[(String, String)],
) -> Option<Trophies> {
    let payload: Value = client
        .get(SEARCH_URL)
        .query(&[("q", search_name(name).as_str()), ("platform", search_platform)])
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()?;
    let playstation = search_platform == "psn";
    for candidate in pick(name, slug, trophies.len(), parse_search(&payload)) {
        let html = client.get(&candidate.awards_url).send().await.ok()?.error_for_status().ok()?.text().await.ok()?;
        if let Some(matched) = match_awards(trophies, &parse_awards(&html), playstation) {
            return Some(matched);
        }
    }
    Some(Trophies::default())
}

fn parse_search(payload: &Value) -> Vec<Candidate> {
    let Some(list) = payload["games"]["list"].as_array() else { return Vec::new() };
    list.iter()
        .filter_map(|game| {
            let awards_url = game["endpoint_awards"].as_str()?;
            if !awards_url.starts_with(PAGE_PREFIX) {
                return None;
            }
            let platforms = game["platforms"].as_array().into_iter().flatten().filter_map(|p| p["slug"].as_str()).map(str::to_string).collect();
            Some(Candidate {
                title: game["title"].as_str().unwrap_or_default().to_string(),
                total_awards: game["total_awards"].as_u64().unwrap_or(0) as usize,
                players: game["global_players"].as_u64().unwrap_or(0),
                platforms,
                awards_url: awards_url.to_string(),
            })
        })
        .collect()
}

/// The games worth trying, best first: right platform, then the same name, the same number of
/// trophies, and the most players.
fn pick(name: &str, slug: &str, trophy_count: usize, candidates: Vec<Candidate>) -> Vec<Candidate> {
    let name = normalize(name);
    let mut fitting: Vec<Candidate> = candidates.into_iter().filter(|c| c.platforms.iter().any(|p| p == slug)).collect();
    fitting.sort_by_key(|c| (normalize(&c.title) != name, c.total_awards != trophy_count, std::cmp::Reverse(c.players)));
    fitting.truncate(MAX_CANDIDATES);
    fitting
}

/// Reads the `<li … award …>` blocks of a trophy page.
fn parse_awards(html: &str) -> Vec<Award> {
    html.split("<li ")
        .skip(1)
        .filter_map(|block| {
            let tag = &block[..block.find('>')?];
            if !attribute(tag, "class")?.split_whitespace().any(|c| c == "award") {
                return None;
            }
            let order = attribute(tag, "data-award-id")?.parse().ok()?;
            let percent: f32 = attribute(tag, "data-average")?.parse().ok()?;
            let block = &block[..block.find("</li>").unwrap_or(block.len())];
            let icon = award_icon(block);
            let title_at = block.find("award-title")?;
            let anchor = &block[title_at..];
            let start = anchor.find("<a ")?;
            let text_start = start + anchor[start..].find('>')? + 1;
            let text_end = text_start + anchor[text_start..].find("</a>")?;
            Some(Award { order, title: decode_entities(anchor[text_start..text_end].trim()), percent: percent.clamp(0.0, 100.0), icon })
        })
        .collect()
}

/// The icon in an award block: its `award-image` picture, on Exophase's image host, at the
/// large size rather than the small one the page shows.
fn award_icon(block: &str) -> Option<String> {
    block.split("<img ").skip(1).find_map(|img| {
        // Its tooltip attribute holds markup, so a `>` in quotes doesn't end the tag.
        let mut quoted = false;
        let end = img.find(|c| {
            if c == '"' {
                quoted = !quoted;
            }
            c == '>' && !quoted
        })?;
        let tag = &img[..end];
        if !attribute(tag, "class")?.split_whitespace().any(|c| c == "award-image") {
            return None;
        }
        let src = decode_entities(attribute(tag, "src")?);
        let safe = src.starts_with(ICON_PREFIX) && !src.contains(['\\', '#', '"']) && src.chars().all(|c| c.is_ascii_graphic());
        safe.then(|| src.replacen("/awards/s/", "/awards/l/", 1))
    })
}

/// The value of `name="…"` in a tag.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!(" {name}=\"");
    let start = if tag.starts_with(&needle[1..]) { needle.len() - 1 } else { tag.find(&needle)? + needle.len() };
    let end = start + tag[start..].find('"')?;
    Some(&tag[start..end])
}

/// Named entities beyond the basic five that achievement texts use: accented Latin letters, whose
/// name is the letter and the accent (`eacute` is é), and some punctuation.
const NAMED_ENTITIES: &[(&str, char)] = &[
    ("nbsp", '\u{a0}'), ("copy", '©'), ("reg", '®'), ("trade", '™'), ("hellip", '…'),
    ("lsquo", '‘'), ("rsquo", '’'), ("ldquo", '“'), ("rdquo", '”'), ("ndash", '–'), ("mdash", '—'),
    ("szlig", 'ß'), ("aelig", 'æ'), ("AElig", 'Æ'), ("oslash", 'ø'), ("Oslash", 'Ø'),
];
const ACCENTS: &[(&str, &str, &str)] = &[
    ("acute", "aeiouyAEIOUY", "áéíóúýÁÉÍÓÚÝ"),
    ("grave", "aeiouAEIOU", "àèìòùÀÈÌÒÙ"),
    ("circ", "aeiouAEIOU", "âêîôûÂÊÎÔÛ"),
    ("uml", "aeiouyAEIOU", "äëïöüÿÄËÏÖÜ"),
    ("tilde", "anoANO", "ãñõÃÑÕ"),
    ("cedil", "cC", "çÇ"),
    ("ring", "aA", "åÅ"),
];

fn named_entity(name: &str) -> Option<char> {
    if let Some(&(_, c)) = NAMED_ENTITIES.iter().find(|(n, _)| *n == name) {
        return Some(c);
    }
    let mut chars = name.chars();
    let letter = chars.next()?;
    let accent = chars.as_str();
    let (_, letters, accented) = ACCENTS.iter().find(|(a, ..)| *a == accent)?;
    accented.chars().nth(letters.chars().position(|l| l == letter)?)
}

/// Decodes the HTML entities in `text`: the basic five, numeric ones, and the common named ones
/// in [`NAMED_ENTITIES`] and [`ACCENTS`], such as `&eacute;`.
pub(crate) fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let decoded = rest.find(';').filter(|&end| end <= 10).and_then(|end| {
            let entity = &rest[1..end];
            let c = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => entity
                    .strip_prefix("#x")
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                    .or_else(|| entity.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                    .and_then(char::from_u32)
                    .or_else(|| named_entity(entity)),
            }?;
            Some((c, end + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Percentages and icons for `trophies` from a page's awards, or `None` when the page is
/// plainly another version of the game: fewer than half the trophies found by title.
fn match_awards(trophies: &[(String, String)], awards: &[Award], playstation: bool) -> Option<Trophies> {
    if trophies.is_empty() || awards.is_empty() {
        return None;
    }
    let mut by_title: HashMap<String, Option<&Award>> = HashMap::new();
    for award in awards {
        // Two trophies sharing a title can't be told apart by it.
        by_title.entry(normalize(&award.title)).and_modify(|a| *a = None).or_insert(Some(award));
    }
    let mut matched: HashMap<String, &Award> = HashMap::new();
    for (id, title) in trophies {
        if let Some(Some(award)) = by_title.get(&normalize(title)) {
            matched.insert(id.clone(), award);
        }
    }
    if matched.len() * 2 < trophies.len() {
        return None;
    }
    // A PlayStation page lists the whole set in trophy id order, from 1 where ids start at 0.
    if playstation && awards.len() == trophies.len() {
        let by_order: HashMap<u32, &Award> = awards.iter().map(|a| (a.order, a)).collect();
        for (id, _) in trophies {
            let Some(award) = id.parse::<u32>().ok().and_then(|n| by_order.get(&(n + 1))) else { continue };
            matched.entry(id.clone()).or_insert(award);
        }
    }
    let percents = matched.iter().map(|(id, a)| (id.clone(), a.percent)).collect();
    let icons = matched.iter().filter_map(|(id, a)| Some((id.clone(), a.icon.clone()?))).collect();
    Some(Trophies { percents, icons })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn candidate(title: &str, total_awards: usize, players: u64, platform: &str, url: &str) -> Candidate {
        Candidate { title: title.into(), total_awards, players, platforms: vec![platform.into()], awards_url: url.into() }
    }

    fn award(order: u32, title: &str, percent: f32) -> Award {
        Award { order, title: title.into(), percent, icon: None }
    }

    fn trophies(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(id, title)| (id.to_string(), title.to_string())).collect()
    }

    #[test]
    fn reads_search_results() {
        let payload = json!({ "success": true, "games": { "list": [
            { "master_id": 6, "title": "Demon's Souls", "total_awards": 38, "global_players": 41790,
              "platforms": [{ "name": "PS3", "slug": "ps3" }],
              "endpoint_awards": "https://www.exophase.com/game/demons-souls/trophies/" },
            { "title": "Evil", "total_awards": 1, "platforms": [{ "slug": "ps3" }], "endpoint_awards": "https://evil.example/game/x/" },
            { "title": "No page", "platforms": [] }
        ] } });
        assert_eq!(
            parse_search(&payload),
            [candidate("Demon's Souls", 38, 41790, "ps3", "https://www.exophase.com/game/demons-souls/trophies/")]
        );
        assert!(parse_search(&json!({ "success": false })).is_empty());
    }

    #[test]
    fn picks_the_platform_then_name_count_and_players() {
        let list = vec![
            candidate("Demon's Souls", 37, 90676, "ps5", "ps5"),
            candidate("Demon's Souls", 38, 17899, "ps3", "asia"),
            candidate("Demon's Souls", 38, 41790, "ps3", "na"),
            candidate("Demon's Souls", 30, 99999, "ps3", "odd count"),
            candidate("Demon's Souls Remix", 38, 999999, "ps3", "other name"),
        ];
        let urls: Vec<String> = pick("Demon’s Souls™", "ps3", 38, list).into_iter().map(|c| c.awards_url).collect();
        assert_eq!(urls, ["na", "asia", "odd count"]);
    }

    #[test]
    fn reads_award_blocks() {
        let html = r#"<ul class="trophy platform-ps3">
<li class="col-12 locked t0 award visible" data-type="" data-award-id="1" data-master="11835" id="11835" data-earned="0" data-average="26.73" data-points="300">
<div class="text-medium award-title hidden-toggle fw-bolder">
<a href="https://www.exophase.com/trophy/demons-souls/11797-toughest-soul-trophy">Toughest Soul Trophy</a></div></li>
<li class="col-12 locked t1 award visible" data-award-id="2" data-average="52.70">
<div class="award-title"><a href="x">World Uniter&#039;s Trophy &amp; More</a></div></li>
<li class="col-12 award visible" data-award-id="3"><div class="award-title"><a href="x">No average</a></div></li>
<li class="nav-item"><a href="x">Menu</a></li>
</ul>"#;
        assert_eq!(parse_awards(html), [award(1, "Toughest Soul Trophy", 26.73), award(2, "World Uniter's Trophy & More", 52.7)]);
    }

    #[test]
    fn reads_award_icons_at_the_large_size() {
        let html = r#"<li class="col-12 award visible" data-award-id="1" data-average="36.11">
<div class="box image"><img data-tippy-content="<strong>Bloodborne</strong>" class="award-image trophy-image visible" src="https://m.exophase.com/psn/awards/s/30edg3.png?251cbe" width="64" /></div>
<div class="award-title"><a href="x">Bloodborne</a></div></li>
<li class="col-12 award visible" data-award-id="2" data-average="45.11">
<img class="award-image" src="https://evil.example/psn/awards/s/a.png" />
<div class="award-title"><a href="x">Elsewhere</a></div></li>
<li class="col-12 award visible" data-award-id="3" data-average="1.5">
<div class="award-title"><a href="x">No picture</a></div></li>"#;
        let icons: Vec<Option<String>> = parse_awards(html).into_iter().map(|a| a.icon).collect();
        assert_eq!(icons, [Some("https://m.exophase.com/psn/awards/l/30edg3.png?251cbe".to_string()), None, None]);

        let local = trophies(&[("0", "Bloodborne"), ("1", "Elsewhere")]);
        let matched = match_awards(&local, &parse_awards(html), false).unwrap();
        assert_eq!(matched.icons.len(), 1, "only trophies with an icon");
        assert_eq!(matched.percents.len(), 2);
    }

    #[test]
    fn drops_trademark_signs_from_the_search() {
        assert_eq!(search_name("Shadows of the Damned™"), "Shadows of the Damned");
        assert_eq!(search_name("Brand®Game ©  2"), "Brand Game 2");
    }

    #[test]
    fn decodes_entities() {
        assert_eq!(decode_entities("A &amp; B &#039;c&#x27; &quot;d&quot; &bogus; & e"), "A & B 'c' \"d\" &bogus; & e");
        assert_eq!(decode_entities("Femme Imb&eacute;cile &Uuml;ber &ccedil;a&rsquo;s &xacute;"), "Femme Imbécile Über ça’s &xacute;");
    }

    #[test]
    fn matches_trophies_by_title_then_position() {
        let local = trophies(&[("0", "Toughest Soul"), ("1", "Renamed Locally"), ("2", "Knight’s Honor")]);
        let page = [award(1, "Toughest Soul", 26.7), award(2, "World Uniter", 52.7), award(3, "Knight's Honor", 9.5)];
        let percents = match_awards(&local, &page, true).unwrap().percents;
        assert_eq!(percents["0"], 26.7);
        assert_eq!(percents["1"], 52.7, "the PlayStation position fallback");
        assert_eq!(percents["2"], 9.5);

        let xbox = match_awards(&local, &page, false).unwrap().percents;
        assert!(!xbox.contains_key("1"), "Xbox 360 ids aren't positions");
    }

    #[test]
    fn rejects_another_version_of_the_game() {
        let local = trophies(&[("0", "トロフィー"), ("1", "二"), ("2", "Toughest Soul")]);
        let page = [award(1, "Toughest Soul", 26.7), award(2, "World Uniter", 52.7), award(3, "Knight's Honor", 9.5)];
        assert_eq!(match_awards(&local, &page, true), None);
        assert_eq!(match_awards(&local, &[], true), None);
    }

    /// Asks the real Exophase; run with `cargo test -- --ignored fetches_from_exophase`.
    #[test]
    #[ignore]
    fn fetches_from_exophase() {
        let client = reqwest::Client::builder().user_agent("achievement-shelf/0.1").build().unwrap();
        let local = trophies(&[("0", "Toughest Soul Trophy"), ("1", "World Uniter's Trophy")]);
        let found = tauri::async_runtime::block_on(fetch_trophies(&client, Source::Rpcs3, "Demon's Souls", &local)).unwrap();
        println!("{found:?}");
        assert_eq!(found.percents.len(), 2);
        assert_eq!(found.icons.len(), 2);

        let local = trophies(&[("1", "You Go To Hell")]);
        let found = tauri::async_runtime::block_on(fetch_trophies(&client, Source::Rpcs3, "Shadows of the Damned™", &local)).unwrap();
        println!("{found:?}");
        assert_eq!(found.percents.len(), 1);
    }

    #[test]
    fn leaves_out_titles_shared_by_two_trophies() {
        let local = trophies(&[("1", "Same"), ("2", "Same"), ("3", "Unique")]);
        let page = [award(5, "Same", 1.0), award(6, "Same", 2.0), award(7, "Unique", 3.0)];
        assert_eq!(match_awards(&local, &page, false), None, "only one of three matched");
    }
}
