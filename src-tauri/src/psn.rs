//! PlayStation (experimental): the signed-in account's trophies, from Sony's trophy service.
//!
//! Sony has no sign-in for other apps. This signs in as the PlayStation App, with its client id,
//! the way other trophy trackers do. Sony doesn't support that and can stop it at any time.
//!
//! - Signing in opens Sony's own sign-in page in a window of the app. Sony then sends the window
//!   to the PlayStation App's redirect address with a one-off code, which is caught before it
//!   loads and traded for a refresh token, kept in Credential Manager.
//! - The sync thread ([`spawn`]) reads the trophy title list every few minutes, and fetches a
//!   game's trophies again only when its progress changes, or its rarity is a week old.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::achievement::{crown_platinum, game_key, parse_utc_time, Achievement, Source};
use crate::{accounts, store};

/// The PlayStation App's OAuth client, as shipped in the app and used by other trophy trackers.
const CLIENT_ID: &str = "09515159-7237-4370-9b40-3806e67c0891";
const CLIENT_SECRET: &str = "ucPjka5tntB2KqsP";
const SCOPE: &str = "psn:mobile.v2.core psn:clientapp";
/// Where Sony sends the code: the PlayStation App's own address, which a browser can't open.
const REDIRECT_URI: &str = "com.scee.psxandroid.scecompcall://redirect";
const AUTHORIZE_URL: &str = "https://ca.account.sony.com/api/authz/v3/oauth/authorize";
const TOKEN_URL: &str = "https://ca.account.sony.com/api/authz/v3/oauth/token";
const API: &str = "https://m.np.playstation.com/api";
/// Hosts trophy and game art is served from.
pub const IMAGE_HOSTS: &[&str] = &["https://image.api.playstation.com/", "https://psnobj.prod.dl.playstation.net/"];
const LOGIN_LABEL: &str = "psn-login";
const CREDENTIAL: &str = "psn";
const CACHE_FILE: &str = "psn.json";
const WEBVIEW_DIR: &str = "psn-webview";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Titles asked for per page of the title list (the most Sony hands out at once).
const PAGE: u64 = 800;
const POLL: Duration = Duration::from_secs(5 * 60);
/// Sony allows a few hundred calls per quarter hour; a first sync of a big library takes a while.
const FETCH_DELAY: Duration = Duration::from_secs(2);
const DEFAULT_RATE_PAUSE: Duration = Duration::from_secs(15 * 60);
const STALE_AFTER_SECS: u64 = 7 * 24 * 60 * 60;
/// How long before an access token expires that a new one is fetched.
const RENEW_MARGIN_SECS: u64 = 5 * 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Account {
    online_id: String,
    refresh_token: String,
}

fn account() -> Option<Account> {
    accounts::load(CREDENTIAL).and_then(|text| serde_json::from_str(&text).ok())
}

fn save_account(account: &Account) -> Result<(), String> {
    accounts::save(CREDENTIAL, &serde_json::to_string(account).map_err(|e| e.to_string())?)
}

/// The signed-in online ID, if any.
pub fn online_id() -> Option<String> {
    account().map(|a| a.online_id)
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Cache {
    /// Whose trophies these are; another account's are thrown away.
    online_id: String,
    /// Keyed by the trophy set's `npCommunicationId`.
    games: BTreeMap<String, Game>,
    /// Minutes played, keyed by trophy set. PS4 and PS5 games only: Sony keeps no play time for
    /// older ones.
    #[serde(default)]
    minutes: BTreeMap<String, u32>,
    /// Each played title id's (`CUSA01433_00`) trophy set, as Sony linked them.
    #[serde(default)]
    sets: BTreeMap<String, String>,
    /// Title ids Sony linked to no trophy set, with when, asked about again after a week.
    #[serde(default)]
    without_set: BTreeMap<String, u64>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Game {
    name: String,
    /// The game's trophy art, used as its banner.
    banner: String,
    /// What the title list said when the game was fetched; it changes with unlocks.
    fingerprint: String,
    fetched_at: u64,
    /// Keyed by trophy id.
    trophies: BTreeMap<String, Entry>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    title: String,
    description: String,
    icon: String,
    hidden: bool,
    /// Whether it's the game's platinum trophy.
    platinum: bool,
    /// Percentage of players who earned it.
    rarity: Option<f32>,
    /// Unix seconds; 0 while locked, 1 when earned at an unknown time.
    unlocked_at: u32,
}

fn cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join(CACHE_FILE)
}

fn webview_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(WEBVIEW_DIR)
}

/// What the shelf reads: the cached games of the signed-in account.
pub struct Psn {
    cache: Cache,
}

impl Psn {
    /// The account's cached games, or `None` when nobody is signed in.
    pub fn locate(data_dir: &Path) -> Option<Self> {
        let account = account()?;
        let cache: Cache = store::load(&cache_path(data_dir));
        let cache = if cache.online_id == account.online_id { cache } else { Cache::default() };
        Some(Self { cache })
    }

    /// All earned trophies, newest first, with each game's platinum marked.
    pub fn load_all(&self) -> Vec<Achievement> {
        achievements(&self.cache)
    }

    /// Each game's name, keyed by [`game_key`].
    pub fn names(&self) -> HashMap<String, String> {
        let games = self.cache.games.iter().filter(|(_, game)| !game.name.is_empty());
        games.map(|(id, game)| (game_key(Source::Psn, id), game.name.clone())).collect()
    }

    /// Sony's percentage for every cached trophy, earned or not, keyed by (trophy set id, trophy
    /// id). Emulators save the same ids, so their trophies can use it too.
    pub fn rarities(&self) -> HashMap<(String, String), f32> {
        let games = self.cache.games.iter();
        games
            .flat_map(|(set, game)| game.trophies.iter().filter_map(move |(id, t)| Some(((set.clone(), id.clone()), t.rarity?))))
            .collect()
    }

    /// Trophy art URLs, keyed by [`game_key`].
    pub fn banners(&self) -> HashMap<String, String> {
        let games = self.cache.games.iter().filter(|(_, game)| !game.banner.is_empty());
        games.map(|(id, game)| (game_key(Source::Psn, id), game.banner.clone())).collect()
    }

    /// Minutes played, keyed by [`game_key`].
    pub fn playtimes(&self) -> HashMap<String, u32> {
        self.cache.minutes.iter().map(|(id, &minutes)| (game_key(Source::Psn, id), minutes)).collect()
    }
}

/// Earned trophies. A game's own platinum trophy is its platinum; a game without one (most small
/// games) gets the usual one, the trophy that completed it.
fn achievements(cache: &Cache) -> Vec<Achievement> {
    let mut all = Vec::new();
    let mut complete = HashSet::new();
    for (game_id, game) in &cache.games {
        let has_platinum = game.trophies.values().any(|t| t.platinum);
        for (id, entry) in &game.trophies {
            if entry.unlocked_at == 0 {
                continue;
            }
            all.push(Achievement {
                source: Source::Psn,
                game_id: game_id.clone(),
                api_name: id.clone(),
                title: entry.title.clone(),
                description: entry.description.clone(),
                hidden: entry.hidden,
                icon: entry.icon.clone(),
                unlocked_at: entry.unlocked_at,
                rarity: entry.rarity,
                platinum: false,
            });
        }
        if !has_platinum && !game.trophies.is_empty() && game.trophies.values().all(|t| t.unlocked_at > 0) {
            complete.insert(game_id.clone());
        }
    }
    crown_platinum(&mut all, |a| complete.contains(&a.game_id));
    // After the crowning, which clears every other mark.
    for achievement in &mut all {
        let trophy = cache.games.get(&achievement.game_id).and_then(|g| g.trophies.get(&achievement.api_name));
        achievement.platinum |= trophy.is_some_and(|t| t.platinum);
    }
    all.sort_by(|a, b| b.unlocked_at.cmp(&a.unlocked_at));
    all
}

/// Whether `url` is on one of [`IMAGE_HOSTS`] and safe to request.
pub fn is_image_url(url: &str) -> bool {
    IMAGE_HOSTS.iter().any(|host| url.starts_with(host)) && !url.contains(['\\', '#']) && url.chars().all(|c| c.is_ascii_graphic())
}

fn image_url(value: &Value) -> String {
    let url = text(value);
    if is_image_url(&url) { url } else { String::new() }
}

fn text(value: &Value) -> String {
    match value {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn number(value: &Value) -> u64 {
    match value {
        Value::Number(n) => n.as_u64().unwrap_or(0),
        Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Whether a trophy set id is safe to put in a URL path, such as `NPWR12345_00`.
fn is_set_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A trophy set from the title list, with trophies the account has earned.
#[derive(Debug, PartialEq)]
struct Title {
    id: String,
    /// `trophy` for PS3, PS4 and Vita games, `trophy2` for PS5 ones.
    service: String,
    name: String,
    banner: String,
    fingerprint: String,
}

/// The title list rows worth fetching: sets with at least one earned trophy.
fn parse_titles(payload: &Value) -> Vec<Title> {
    let rows = payload["trophyTitles"].as_array().map(Vec::as_slice).unwrap_or_default();
    rows.iter()
        .filter_map(|row| {
            let id = text(&row["npCommunicationId"]);
            let earned = &row["earnedTrophies"];
            let count: u64 = ["bronze", "silver", "gold", "platinum"].iter().map(|k| number(&earned[k])).sum();
            if !is_set_id(&id) || count == 0 {
                return None;
            }
            let service = text(&row["npServiceName"]);
            let fingerprint = [text(&row["lastUpdatedDateTime"]), count.to_string(), text(&row["trophySetVersion"])].join("|");
            Some(Title {
                id,
                service: if service.is_empty() { "trophy".into() } else { service },
                name: text(&row["trophyTitleName"]),
                banner: image_url(&row["trophyTitleIconUrl"]),
                fingerprint,
            })
        })
        .collect()
}

/// A trophy set's trophies, from its definitions and the account's earned list, keyed by id.
fn parse_trophies(definitions: &Value, earned: &Value) -> BTreeMap<String, Entry> {
    let mut trophies = BTreeMap::new();
    for raw in definitions["trophies"].as_array().map(Vec::as_slice).unwrap_or_default() {
        let id = text(&raw["trophyId"]);
        if id.is_empty() {
            continue;
        }
        let title = text(&raw["trophyName"]);
        trophies.insert(
            id.clone(),
            Entry {
                title: if title.is_empty() { format!("Trophy {id}") } else { title },
                description: text(&raw["trophyDetail"]),
                icon: image_url(&raw["trophyIconUrl"]),
                hidden: raw["trophyHidden"].as_bool().unwrap_or(false),
                platinum: text(&raw["trophyType"]).eq_ignore_ascii_case("platinum"),
                rarity: None,
                unlocked_at: 0,
            },
        );
    }
    for raw in earned["trophies"].as_array().map(Vec::as_slice).unwrap_or_default() {
        let Some(entry) = trophies.get_mut(&text(&raw["trophyId"])) else { continue };
        entry.rarity = text(&raw["trophyEarnedRate"]).parse::<f32>().ok().map(|r| r.clamp(0.0, 100.0));
        if raw["earned"].as_bool().unwrap_or(false) {
            entry.unlocked_at = raw["earnedDateTime"].as_str().and_then(parse_utc_time).filter(|&t| t > 0).unwrap_or(1);
        }
    }
    trophies
}

/// Puts a freshly fetched game in the cache. A trophy the cache already has as earned keeps its
/// earlier time.
fn merge_game(cache: &mut Cache, id: &str, mut game: Game) {
    if let Some(old) = cache.games.get(id) {
        for (tid, entry) in &mut game.trophies {
            let Some(before) = old.trophies.get(tid).map(|e| e.unlocked_at).filter(|&t| t > 0) else { continue };
            if entry.unlocked_at == 0 || before < entry.unlocked_at {
                entry.unlocked_at = before;
            }
        }
        if game.banner.is_empty() {
            game.banner = old.banner.clone();
        }
    }
    cache.games.insert(id.to_string(), game);
}

#[derive(Debug)]
enum ApiError {
    /// Sony refused the refresh token: the user has to sign in again.
    SignedOut,
    /// The access token was refused; get a new one.
    Expired,
    /// Too many calls; wait this long.
    RateLimited(Duration),
    Other(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::SignedOut => f.write_str("the sign-in was refused"),
            ApiError::Expired => f.write_str("the access token was refused"),
            ApiError::RateLimited(wait) => write!(f, "rate limited for {}s", wait.as_secs()),
            ApiError::Other(e) => f.write_str(e),
        }
    }
}

fn request_error(e: reqwest::Error) -> ApiError {
    ApiError::Other(e.without_url().to_string())
}

/// An access token and when it expires.
struct Session {
    access_token: String,
    expires_at: u64,
}

impl Session {
    fn fresh(&self) -> bool {
        self.expires_at > now() + RENEW_MARGIN_SECS
    }
}

/// Sony's token endpoint. Returns the session and the refresh token it handed back.
async fn token_request(client: &reqwest::Client, form: &[(&str, &str)]) -> Result<(Session, String), ApiError> {
    let response = client.post(TOKEN_URL).basic_auth(CLIENT_ID, Some(CLIENT_SECRET)).form(form).send().await.map_err(request_error)?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or_default();
    if !status.is_success() {
        return Err(match body["error"].as_str() {
            Some("invalid_grant") => ApiError::SignedOut,
            Some(error) => ApiError::Other(format!("PlayStation sign-in answered {error}")),
            None => ApiError::Other(format!("PlayStation sign-in answered {status}")),
        });
    }
    let access_token = text(&body["access_token"]);
    if access_token.is_empty() {
        return Err(ApiError::Other("PlayStation sign-in gave no token".into()));
    }
    let expires_at = now() + number(&body["expires_in"]).max(60);
    Ok((Session { access_token, expires_at }, text(&body["refresh_token"])))
}

/// A new session from the stored refresh token, saving any new refresh token Sony hands back.
async fn renew(client: &reqwest::Client, account: &mut Account) -> Result<Session, ApiError> {
    let form = [("refresh_token", account.refresh_token.as_str()), ("grant_type", "refresh_token"), ("token_format", "jwt"), ("scope", SCOPE)];
    let (session, refresh_token) = token_request(client, &form).await?;
    if !refresh_token.is_empty() && refresh_token != account.refresh_token {
        account.refresh_token = refresh_token;
        if let Err(e) = save_account(account) {
            eprintln!("achievement-shelf: PlayStation: {e}");
        }
    }
    Ok(session)
}

/// One trophy service GET.
async fn api_get(client: &reqwest::Client, session: &Session, url: &str) -> Result<Value, ApiError> {
    let response = client
        .get(url)
        .bearer_auth(&session.access_token)
        .header("Accept", "application/json")
        .header("Accept-Language", "en-US")
        .send()
        .await
        .map_err(request_error)?;
    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(ApiError::Expired);
    }
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        let header = response.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok());
        return Err(ApiError::RateLimited(header.and_then(|v| v.trim().parse().ok()).map_or(DEFAULT_RATE_PAUSE, Duration::from_secs)));
    }
    if !status.is_success() {
        return Err(ApiError::Other(format!("PlayStation answered {status}")));
    }
    response.json().await.map_err(request_error)
}

/// Every trophy set the account has earned a trophy in.
async fn titles(client: &reqwest::Client, session: &Session) -> Result<Vec<Title>, ApiError> {
    let mut titles = Vec::new();
    let mut offset = 0;
    for _ in 0..20 {
        let url = format!("{API}/trophy/v1/users/me/trophyTitles?limit={PAGE}&offset={offset}");
        let page = api_get(client, session, &url).await?;
        titles.extend(parse_titles(&page));
        let rows = page["trophyTitles"].as_array().map_or(0, Vec::len) as u64;
        offset += rows;
        if rows == 0 || offset >= number(&page["totalItemCount"]) {
            break;
        }
    }
    Ok(titles)
}

/// A trophy set's trophies, with what the account has earned.
async fn title_trophies(client: &reqwest::Client, session: &Session, title: &Title) -> Result<BTreeMap<String, Entry>, ApiError> {
    let service = if title.service == "trophy2" { "trophy2" } else { "trophy" };
    let id = &title.id;
    let definitions = api_get(client, session, &format!("{API}/trophy/v1/npCommunicationIds/{id}/trophyGroups/all/trophies?npServiceName={service}")).await?;
    std::thread::sleep(FETCH_DELAY);
    let earned = api_get(client, session, &format!("{API}/trophy/v1/users/me/npCommunicationIds/{id}/trophyGroups/all/trophies?npServiceName={service}")).await?;
    Ok(parse_trophies(&definitions, &earned))
}

/// Played games asked for per page of the game list.
const GAME_PAGE: u64 = 200;
/// Title ids asked about at once when linking them to trophy sets (the most Sony takes).
const LINK_CHUNK: usize = 5;

/// Seconds played per title id, from the account's game list (PS4 and PS5 games).
async fn played(client: &reqwest::Client, session: &Session) -> Result<BTreeMap<String, u64>, ApiError> {
    let mut seconds = BTreeMap::new();
    let mut offset = 0;
    for _ in 0..50 {
        let url = format!("{API}/gamelist/v2/users/me/titles?categories=ps4_game,ps5_native_game&limit={GAME_PAGE}&offset={offset}");
        let page = api_get(client, session, &url).await?;
        let rows = page["titles"].as_array().map(Vec::as_slice).unwrap_or_default();
        for row in rows {
            let id = text(&row["titleId"]);
            let played = row["playDuration"].as_str().map_or(0, parse_duration);
            if is_set_id(&id) && played > 0 {
                *seconds.entry(id).or_default() += played;
            }
        }
        let next = number(&page["nextOffset"]);
        if rows.is_empty() || next <= offset {
            break;
        }
        offset = next;
        std::thread::sleep(FETCH_DELAY);
    }
    Ok(seconds)
}

/// Seconds in an ISO 8601 duration such as `PT228H56M33S` or `P1DT2H`; 0 when it isn't one.
fn parse_duration(duration: &str) -> u64 {
    let Some(rest) = duration.trim().strip_prefix('P') else { return 0 };
    let mut total = 0f64;
    let mut number = String::new();
    let mut in_time = false;
    for c in rest.chars() {
        match c {
            'T' => in_time = true,
            '0'..='9' | '.' => number.push(c),
            unit => {
                let value: f64 = number.parse().unwrap_or(0.0);
                number.clear();
                total += value
                    * match (unit, in_time) {
                        ('W', false) => 7.0 * 86_400.0,
                        ('D', false) => 86_400.0,
                        ('H', true) => 3_600.0,
                        ('M', true) => 60.0,
                        ('S', true) => 1.0,
                        _ => return 0,
                    };
            }
        }
    }
    total as u64
}

/// Each title id's trophy set from one `trophyTitles?npTitleIds=` answer. Ids Sony answered for
/// without a set map to an empty string.
fn parse_links(payload: &Value) -> BTreeMap<String, String> {
    let rows = payload["titles"].as_array().map(Vec::as_slice).unwrap_or_default();
    rows.iter()
        .filter_map(|row| {
            let id = text(&row["npTitleId"]);
            let set = row["trophyTitles"].as_array().and_then(|t| t.first()).map(|t| text(&t["npCommunicationId"])).unwrap_or_default();
            (!id.is_empty()).then(|| (id, if is_set_id(&set) { set } else { String::new() }))
        })
        .collect()
}

/// The trophy sets of up to [`LINK_CHUNK`] title ids.
async fn link(client: &reqwest::Client, session: &Session, ids: &[&String]) -> Result<BTreeMap<String, String>, ApiError> {
    std::thread::sleep(FETCH_DELAY);
    let ids = ids.iter().map(|id| id.as_str()).collect::<Vec<_>>().join(",");
    let answer = api_get(client, session, &format!("{API}/trophy/v1/users/me/titles/trophyTitles?npTitleIds={ids}")).await?;
    Ok(parse_links(&answer))
}

/// Brings the cached play time up to date, linking newly played titles to their trophy sets.
async fn sync_playtime(client: &reqwest::Client, session: &Session, cache: &mut Cache) -> Result<(), ApiError> {
    let seconds = played(client, session).await?;
    let fresh = |at: u64| now().saturating_sub(at) < STALE_AFTER_SECS;
    let unlinked: Vec<&String> =
        seconds.keys().filter(|id| !cache.sets.contains_key(*id) && !cache.without_set.get(*id).is_some_and(|&at| fresh(at))).collect();
    for chunk in unlinked.chunks(LINK_CHUNK) {
        let mut links = match link(client, session, chunk).await {
            Ok(links) => links,
            Err(e @ (ApiError::RateLimited(_) | ApiError::Expired | ApiError::SignedOut)) => return Err(e),
            // One title Sony won't answer for fails the whole request: ask about each alone.
            Err(_) => BTreeMap::new(),
        };
        if links.is_empty() && chunk.len() > 1 {
            for id in chunk {
                match link(client, session, std::slice::from_ref(id)).await {
                    Ok(found) => links.extend(found),
                    Err(e @ (ApiError::RateLimited(_) | ApiError::Expired | ApiError::SignedOut)) => return Err(e),
                    Err(_) => {}
                }
            }
        }
        for id in chunk {
            match links.get(*id).filter(|set| !set.is_empty()) {
                Some(set) => {
                    cache.sets.insert((*id).clone(), set.clone());
                    cache.without_set.remove(*id);
                }
                None => {
                    cache.without_set.insert((*id).clone(), now());
                }
            }
        }
    }
    cache.minutes = minutes_by_set(&seconds, &cache.sets);
    Ok(())
}

/// Minutes played per trophy set, adding up the titles (regions, editions) that share one.
fn minutes_by_set(seconds: &BTreeMap<String, u64>, sets: &BTreeMap<String, String>) -> BTreeMap<String, u32> {
    let mut total: BTreeMap<String, u64> = BTreeMap::new();
    for (id, &s) in seconds {
        if let Some(set) = sets.get(id) {
            *total.entry(set.clone()).or_default() += s;
        }
    }
    total.into_iter().filter_map(|(set, s)| Some((set, u32::try_from(s / 60).unwrap_or(u32::MAX))).filter(|(_, m)| *m > 0)).collect()
}

/// The account's online ID, or `None` when Sony won't say.
async fn fetch_online_id(client: &reqwest::Client, session: &Session) -> Option<String> {
    let profile = api_get(client, session, &format!("{API}/userProfile/v1/internal/users/me/profiles")).await;
    match profile {
        Ok(profile) => Some(text(&profile["onlineId"])).filter(|id| !id.is_empty()),
        Err(e) => {
            eprintln!("achievement-shelf: PlayStation: no profile: {e}");
            None
        }
    }
}

/// The sign-in waiting for its window, so it can be cancelled.
type SignInSender = Arc<Mutex<Option<mpsc::Sender<Result<String, String>>>>>;

fn finish(sender: &SignInSender, result: Result<String, String>) {
    if let Some(tx) = sender.lock().unwrap().take() {
        let _ = tx.send(result);
    }
}

/// What the redirect to the PlayStation App's address carries: the code, or Sony's error.
fn parse_redirect(url: &reqwest::Url) -> Result<String, String> {
    let pairs: HashMap<String, String> = url.query_pairs().into_owned().collect();
    if let Some(code) = pairs.get("code").filter(|c| !c.is_empty()) {
        return Ok(code.clone());
    }
    let reason = pairs.get("error_description").or(pairs.get("error")).map_or("no code", String::as_str);
    Err(format!("Sony didn't sign you in ({reason}). Try again."))
}

fn authorize_url() -> reqwest::Url {
    let params = [("access_type", "offline"), ("client_id", CLIENT_ID), ("redirect_uri", REDIRECT_URI), ("response_type", "code"), ("scope", SCOPE)];
    reqwest::Url::parse_with_params(AUTHORIZE_URL, &params).expect("a valid URL")
}

/// Opens Sony's sign-in page in a window of the app and returns the online ID once signed in.
/// Signing in as someone else throws the previous account's cache away.
pub async fn connect(app: &AppHandle, client: &reqwest::Client, data_dir: &Path) -> Result<String, String> {
    cancel_sign_in(app);
    let (tx, rx) = mpsc::channel();
    let sender: SignInSender = Arc::new(Mutex::new(Some(tx)));
    let on_redirect = sender.clone();
    let on_close = sender.clone();
    let window = WebviewWindowBuilder::new(app, LOGIN_LABEL, WebviewUrl::External(authorize_url()))
        .title("Sign in to PlayStation - Achievement Shelf")
        .inner_size(540.0, 780.0)
        .center()
        .data_directory(webview_dir(data_dir))
        .on_navigation(move |url| {
            if !url.as_str().starts_with(REDIRECT_URI) {
                return true;
            }
            // The PlayStation App's address: take the code and don't try to open it.
            finish(&on_redirect, parse_redirect(url));
            false
        })
        .build()
        .map_err(|e| format!("Couldn't open Sony's sign-in page: {e}"))?;
    window.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Destroyed) {
            finish(&on_close, Err("Sign-in cancelled.".into()));
        }
    });

    let code = tauri::async_runtime::spawn_blocking(move || rx.recv_timeout(SIGN_IN_TIMEOUT).unwrap_or_else(|_| Err("Sign-in timed out.".into())))
        .await
        .map_err(|e| e.to_string())?;
    cancel_sign_in(app);
    let code = code?;
    let form = [("code", code.as_str()), ("redirect_uri", REDIRECT_URI), ("grant_type", "authorization_code"), ("token_format", "jwt")];
    let (session, refresh_token) = token_request(client, &form).await.map_err(|e| match e {
        ApiError::SignedOut => "Sony didn't accept the sign-in. Try again.".to_string(),
        e => format!("Couldn't sign in: {e}"),
    })?;
    if refresh_token.is_empty() {
        return Err("Sony gave no lasting sign-in. Try again.".into());
    }
    let online_id = fetch_online_id(client, &session).await.unwrap_or_else(|| "your PlayStation account".into());
    save_account(&Account { online_id: online_id.clone(), refresh_token })?;
    let cache: Cache = store::load(&cache_path(data_dir));
    if cache.online_id != online_id {
        let _ = std::fs::remove_file(cache_path(data_dir));
    }
    Ok(online_id)
}

/// Stops a sign-in by closing its window.
pub fn cancel_sign_in(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LOGIN_LABEL) {
        let _ = window.destroy();
    }
}

/// Signs out: forgets the account, its games, and the sign-in window's cookies.
pub fn disconnect(app: &AppHandle, data_dir: &Path) {
    accounts::clear(CREDENTIAL);
    let _ = std::fs::remove_file(cache_path(data_dir));
    if let Some(window) = app.get_webview_window(LOGIN_LABEL) {
        let _ = window.clear_all_browsing_data();
        let _ = window.destroy();
    }
    let _ = std::fs::remove_dir_all(webview_dir(data_dir));
}

/// What a sync did: whether trophies changed, and the error that stopped it, if any.
struct Outcome {
    changed: bool,
    error: Option<ApiError>,
}

/// Fetches every game whose progress changed, saving after each so an interrupted sync resumes.
async fn sync(client: &reqwest::Client, data_dir: &Path, session: &Session, online_id: &str) -> Outcome {
    let path = cache_path(data_dir);
    let mut cache: Cache = store::load(&path);
    if cache.online_id != online_id {
        cache = Cache { online_id: online_id.to_string(), ..Cache::default() };
    }
    let before = cache.clone();
    let titles = match titles(client, session).await {
        Ok(titles) => titles,
        Err(error) => return Outcome { changed: false, error: Some(error) },
    };
    let mut error = None;
    for title in titles {
        let fresh = cache.games.get(&title.id).is_some_and(|g| g.fingerprint == title.fingerprint && now().saturating_sub(g.fetched_at) < STALE_AFTER_SECS);
        if fresh {
            continue;
        }
        match title_trophies(client, session, &title).await {
            Ok(trophies) => {
                let game = Game { name: title.name, banner: title.banner, fingerprint: title.fingerprint, fetched_at: now(), trophies };
                merge_game(&mut cache, &title.id, game);
                store::save(&path, &cache);
            }
            Err(e @ (ApiError::RateLimited(_) | ApiError::Expired)) => {
                error = Some(e);
                break;
            }
            Err(e) => eprintln!("achievement-shelf: cannot fetch PlayStation trophies for {}: {e}", title.id),
        }
        std::thread::sleep(FETCH_DELAY);
    }
    if error.is_none() {
        match sync_playtime(client, session, &mut cache).await {
            Ok(()) => {}
            Err(e @ (ApiError::RateLimited(_) | ApiError::Expired)) => error = Some(e),
            Err(e) => eprintln!("achievement-shelf: PlayStation: cannot read play time: {e}"),
        }
    }
    let changed = cache != before;
    if changed {
        store::save(&path, &cache);
    }
    Outcome { changed, error }
}

/// Asks the sync thread to sync now, as after signing in or a manual refresh.
#[derive(Clone)]
pub struct Waker(mpsc::Sender<()>);

impl Waker {
    pub fn sync_now(&self) {
        let _ = self.0.send(());
    }
}

/// Starts the thread that keeps the cache up to date. `on_change` is called when trophies change,
/// including when Sony ends the sign-in.
pub fn spawn(app: AppHandle, client: reqwest::Client, data_dir: PathBuf, on_change: impl Fn() + Send + 'static) -> Waker {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut session: Option<Session> = None;
        let mut paused_until: Option<Instant> = None;
        loop {
            let wait = match account() {
                Some(mut account) => {
                    if paused_until.is_none_or(|until| Instant::now() >= until) {
                        paused_until = None;
                        let outcome = tauri::async_runtime::block_on(async {
                            if !session.as_ref().is_some_and(Session::fresh) {
                                session = Some(renew(&client, &mut account).await?);
                            }
                            let outcome = sync(&client, &data_dir, session.as_ref().expect("set above"), &account.online_id).await;
                            match outcome.error {
                                Some(error) => Err(error),
                                None => Ok(outcome.changed),
                            }
                        });
                        match outcome {
                            Ok(changed) => {
                                if changed {
                                    on_change();
                                }
                            }
                            Err(ApiError::SignedOut) => {
                                eprintln!("achievement-shelf: PlayStation: the sign-in ended; sign in again in Settings");
                                disconnect(&app, &data_dir);
                                session = None;
                                on_change();
                            }
                            Err(ApiError::Expired) => session = None,
                            Err(ApiError::RateLimited(wait)) => paused_until = Some(Instant::now() + wait),
                            Err(ApiError::Other(e)) => eprintln!("achievement-shelf: PlayStation: {e}"),
                        }
                    }
                    POLL
                }
                // Nobody signed in: sleep until someone does.
                None => {
                    session = None;
                    Duration::from_secs(60 * 60)
                }
            };
            match rx.recv_timeout(wait) {
                Ok(()) => paused_until = None,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    Waker(tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_play_durations() {
        assert_eq!(parse_duration("PT228H56M33S"), 228 * 3600 + 56 * 60 + 33);
        assert_eq!(parse_duration("P1DT2H"), 26 * 3600);
        assert_eq!(parse_duration("PT0S"), 0);
        assert_eq!(parse_duration("PT1.5S"), 1);
        assert_eq!(parse_duration("12:00"), 0);
    }

    #[test]
    fn adds_up_play_time_per_trophy_set() {
        let links = parse_links(&json!({ "titles": [
            { "npTitleId": "CUSA00001_00", "trophyTitles": [{ "npCommunicationId": "NPWR00001_00" }] },
            { "npTitleId": "CUSA00002_00", "trophyTitles": [{ "npCommunicationId": "NPWR00001_00" }] },
            { "npTitleId": "PPSA00003_00", "trophyTitles": [] },
        ]}));
        assert_eq!(links["PPSA00003_00"], "", "answered without a set");
        let sets: BTreeMap<String, String> = links.into_iter().filter(|(_, s)| !s.is_empty()).collect();
        let seconds = BTreeMap::from([("CUSA00001_00".to_string(), 3_600), ("CUSA00002_00".to_string(), 1_800), ("PPSA00003_00".to_string(), 900)]);
        assert_eq!(minutes_by_set(&seconds, &sets), BTreeMap::from([("NPWR00001_00".to_string(), 90)]));
    }

    #[test]
    fn lists_titles_with_earned_trophies() {
        let payload = json!({ "trophyTitles": [
            {
                "npServiceName": "trophy2", "npCommunicationId": "NPWR20188_00", "trophySetVersion": "01.20",
                "trophyTitleName": "Astro's Playroom", "trophyTitleIconUrl": "https://image.api.playstation.com/trophy/np/NPWR20188_00/icon.png",
                "earnedTrophies": { "bronze": 3, "silver": 1, "gold": 0, "platinum": 0 },
                "lastUpdatedDateTime": "2024-05-12T18:22:31Z"
            },
            { "npServiceName": "trophy", "npCommunicationId": "NPWR00001_00", "trophyTitleName": "Never played", "earnedTrophies": { "bronze": 0 } },
            { "npCommunicationId": "../evil", "trophyTitleName": "Bad id", "earnedTrophies": { "bronze": 1 } },
            { "npCommunicationId": "NPWR00002_00", "trophyTitleName": "Old", "trophyTitleIconUrl": "https://evil.example/a.png", "earnedTrophies": { "gold": 2 } }
        ]});
        let titles = parse_titles(&payload);
        assert_eq!(titles.len(), 2);
        assert_eq!(titles[0].id, "NPWR20188_00");
        assert_eq!(titles[0].service, "trophy2");
        assert_eq!(titles[0].fingerprint, "2024-05-12T18:22:31Z|4|01.20");
        assert_eq!(titles[0].banner, "https://image.api.playstation.com/trophy/np/NPWR20188_00/icon.png");
        assert_eq!(titles[1].service, "trophy", "PS4 sets may leave the service out");
        assert_eq!(titles[1].banner, "", "art off Sony's hosts is dropped");
    }

    #[test]
    fn merges_definitions_with_earned_trophies() {
        let definitions = json!({ "trophies": [
            { "trophyId": 0, "trophyType": "platinum", "trophyName": "Platinum", "trophyDetail": "All of them", "trophyIconUrl": "https://psnobj.prod.dl.playstation.net/a/0.png" },
            { "trophyId": 1, "trophyType": "bronze", "trophyName": "First steps", "trophyHidden": true, "trophyIconUrl": "https://psnobj.prod.dl.playstation.net/a/1.png" },
            { "trophyId": 2, "trophyType": "gold", "trophyName": "" }
        ]});
        let earned = json!({ "trophies": [
            { "trophyId": 0, "earned": false, "trophyEarnedRate": "1.5" },
            { "trophyId": 1, "earned": true, "earnedDateTime": "2024-05-12T18:22:31Z", "trophyEarnedRate": "80.2" },
            { "trophyId": 2, "earned": true, "trophyEarnedRate": "nope" }
        ]});
        let trophies = parse_trophies(&definitions, &earned);
        assert!(trophies["0"].platinum && trophies["0"].unlocked_at == 0);
        assert_eq!(trophies["0"].rarity, Some(1.5));
        assert_eq!(trophies["1"].unlocked_at, 1_715_538_151);
        assert!(trophies["1"].hidden);
        assert_eq!(trophies["2"].title, "Trophy 2");
        assert_eq!(trophies["2"].unlocked_at, 1, "earned at an unknown time");
        assert_eq!(trophies["2"].rarity, None);
        assert_eq!(trophies["2"].icon, "");
    }

    fn entry(platinum: bool, unlocked_at: u32) -> Entry {
        Entry { title: "t".into(), platinum, unlocked_at, ..Entry::default() }
    }

    #[test]
    fn crowns_the_platinum_trophy_or_the_completing_one() {
        let mut cache = Cache::default();
        // A game with a platinum: the platinum trophy itself, not a later DLC trophy.
        let with = Game { trophies: BTreeMap::from([("0".into(), entry(true, 10)), ("1".into(), entry(false, 20))]), ..Game::default() };
        // A small game without one, complete: the trophy that completed it.
        let without = Game { trophies: BTreeMap::from([("0".into(), entry(false, 5)), ("1".into(), entry(false, 7))]), ..Game::default() };
        cache.games.insert("A".into(), with);
        cache.games.insert("B".into(), without);
        let crowned: Vec<(String, String)> = achievements(&cache).into_iter().filter(|a| a.platinum).map(|a| (a.game_id, a.api_name)).collect();
        assert_eq!(crowned, [("A".to_string(), "0".to_string()), ("B".to_string(), "1".to_string())]);
    }

    #[test]
    fn keeps_earlier_unlock_times() {
        let mut cache = Cache::default();
        cache.games.insert("A".into(), Game { banner: "b".into(), trophies: BTreeMap::from([("1".into(), entry(false, 5))]), ..Game::default() });
        merge_game(&mut cache, "A", Game { trophies: BTreeMap::from([("1".into(), entry(false, 9))]), ..Game::default() });
        assert_eq!(cache.games["A"].trophies["1"].unlocked_at, 5);
        assert_eq!(cache.games["A"].banner, "b");
    }

    #[test]
    fn reads_the_redirect() {
        let ok: reqwest::Url = "com.scee.psxandroid.scecompcall://redirect/?code=v3.AbC&cid=1".parse().unwrap();
        assert_eq!(parse_redirect(&ok), Ok("v3.AbC".into()));
        let refused: reqwest::Url = "com.scee.psxandroid.scecompcall://redirect/?error=access_denied".parse().unwrap();
        assert!(parse_redirect(&refused).unwrap_err().contains("access_denied"));
        assert!(authorize_url().as_str().contains("redirect_uri=com.scee.psxandroid.scecompcall%3A%2F%2Fredirect"));
    }

    #[test]
    fn checks_ids_and_image_hosts() {
        assert!(is_set_id("NPWR20188_00"));
        assert!(!is_set_id("../x") && !is_set_id("") && !is_set_id("a/b"));
        assert!(is_image_url("https://image.api.playstation.com/trophy/np/x.png"));
        assert!(!is_image_url("https://image.api.playstation.com.evil.example/x.png"));
        assert!(!is_image_url("https://evil.example/x.png"));
    }
}
