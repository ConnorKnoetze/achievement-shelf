//! Rockstar Games (experimental): the signed-in account's achievements, from Social Club.
//!
//! Rockstar has no sign-in for other apps, and the launcher's own files on the PC are encrypted.
//! So this reads Social Club the way its website does. Rockstar doesn't support that and can stop
//! it at any time.
//!
//! - Signing in opens Social Club in a window of the app, with its own browser profile. Social
//!   Club keeps the session there as a short-lived `BearerToken` cookie, which it renews by itself
//!   while one of its pages is open. The account's id and nickname are read from that token.
//!   Rockstar's own sign-in session is a browser-session cookie, so the window hides once signed
//!   in and stays open while the app runs ([`session_window`]); after a restart a page signs in
//!   again on its own only if the user chose "Keep me signed in" (see [`allow_auto_sign_in`]).
//! - The sync thread ([`spawn`]) asks Social Club's API from inside that window, for each title
//!   and platform that has achievements: the list (`achievements/all`, which needs no sign-in)
//!   and the account's unlocks (`achievements/awardedAchievements`, with the token as its bearer
//!   token).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::achievement::{crown_platinum, game_key, normalize_name, parse_utc_time, Achievement, Source};
use crate::{accounts, exophase, steam, store, webpage};

/// A Social Club page. Any of its pages signs in, and keeps the session renewed while open.
const PAGE_URL: &str = "https://socialclub.rockstargames.com/games/rdr2/pc/achievements";
const SITE_HOST: &str = "socialclub.rockstargames.com";
/// Rockstar's sign-in, which Social Club redirects through to sign in automatically.
const SIGN_IN_HOST: &str = "signin.rockstargames.com";
const API: &str = "https://scapi.rockstargames.com/achievements";
const SESSION_COOKIE: &str = "BearerToken";
/// Set when Social Club tries to sign in automatically; see [`allow_auto_sign_in`].
const AUTO_SIGN_IN_COOKIE: &str = "AutoLoginCheck";
/// The host achievement icons are served from, and where under it, per title (see [`icon_url`]).
const ICON_HOST: &str = "s.rsg.sc";
const ICON_BASE: &str = "https://s.rsg.sc/sc/images/react/games/";
/// Rockstar's titles with Social Club achievements on PC: the API's title id, the game's name, its
/// Steam app, whose store header is the game's banner (Social Club has art for only some of its
/// games), and the consoles Social Club also tracks it on. Social Club has no list of them, so
/// these are the ones found by asking for each title and platform.
const TITLES: &[(&str, &str, u32, &[&str])] = &[
    ("gtav", "Grand Theft Auto V", 271590, &["ps4", "ps5", "xboxone", "xboxsx"]),
    ("rdr2", "Red Dead Redemption 2", 1174180, &["ps4", "xboxone"]),
    ("gtaiv", "Grand Theft Auto IV", 12210, &[]),
    ("mp3", "Max Payne 3", 204100, &[]),
    ("lan", "L.A. Noire", 110800, &["ps4", "xboxone"]),
    ("lanvr", "L.A. Noire: The VR Case Files", 722230, &[]),
];
const PC: &str = "pc";
/// What Social Club answers for the unlocks on a console the account has no linked account for
/// (inferred: it answers this for Xbox, which the account it was seen on hadn't linked).
const NOT_LINKED: &str = "6000.35";
/// The one Social Club window, for signing in and for syncing (see [`session_window`]).
const SESSION_LABEL: &str = "rockstar-session";
const CREDENTIAL: &str = "rockstar";
const CACHE_FILE: &str = "rockstar.json";
/// The Social Club windows' own browser profile, so their cookies stay apart and signing out can
/// delete them.
const WEBVIEW_DIR: &str = "rockstar-webview";
const SYNC_EVERY: Duration = Duration::from_secs(30 * 60);
/// Achievement lists change rarely, so a title's is fetched again after this long.
const SCHEMA_STALE_SECS: u64 = 7 * 24 * 60 * 60;
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const PAGE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a loaded page gets to renew an expired session before it counts as signed out.
const SESSION_WAIT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Account {
    /// The Rockstar id, digits only.
    rockstar_id: String,
    nickname: String,
    /// Whether the user chose "Keep me signed in". Without it the sign-in ends when the app or PC
    /// restarts (see [`session_window`]).
    #[serde(default)]
    keep_signed_in: bool,
}

/// The signed-in account as Settings shows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountView {
    pub nickname: String,
    pub keep_signed_in: bool,
}

impl From<Account> for AccountView {
    fn from(account: Account) -> Self {
        AccountView { nickname: account.nickname, keep_signed_in: account.keep_signed_in }
    }
}

fn account() -> Option<Account> {
    accounts::load(CREDENTIAL).and_then(|text| serde_json::from_str(&text).ok())
}

fn save_account(account: &Account) -> Result<(), String> {
    accounts::save(CREDENTIAL, &serde_json::to_string(account).map_err(|e| e.to_string())?)
}

/// Whether the Social Club windows' browser profile, which holds the actual session, still exists.
/// Credential Manager keeps the account when the app's data is deleted, as the uninstaller can
/// do, and the account alone is no sign-in.
fn has_session_profile(data_dir: &Path) -> bool {
    webview_dir(data_dir).is_dir()
}

/// The signed-in account, if its session can still exist (see [`has_session_profile`]).
fn signed_in_account(data_dir: &Path) -> Option<Account> {
    account().filter(|_| has_session_profile(data_dir))
}

/// The signed-in account, if any, as Settings shows it.
pub fn account_view(data_dir: &Path) -> Option<AccountView> {
    signed_in_account(data_dir).map(AccountView::from)
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Cache {
    /// Whose unlocks these are; another account's are thrown away.
    rockstar_id: String,
    /// Keyed by title id, such as `rdr2`.
    games: BTreeMap<String, Game>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Game {
    schema_at: u64,
    /// When rarity was last looked up (see [`fill_rarity`]); 0 before it ever was.
    #[serde(default)]
    rarity_at: u64,
    /// Keyed by achievement id.
    achievements: BTreeMap<String, Entry>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    title: String,
    description: String,
    hidden: bool,
    /// Unix seconds; 0 while locked, 1 when unlocked at an unknown time.
    unlocked_at: u32,
    /// Percentage of players who unlocked it, when found (see [`fill_rarity`]).
    #[serde(default)]
    rarity: Option<f32>,
}

impl Entry {
    /// The title to show. Social Club sends some with HTML entities, such as "Femme Imb&eacute;cile".
    fn title(&self) -> String {
        exophase::decode_entities(&self.title)
    }

    fn description(&self) -> String {
        exophase::decode_entities(&self.description)
    }
}

fn cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join(CACHE_FILE)
}

fn webview_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(WEBVIEW_DIR)
}

/// The game id of a title on a platform: the title id for PC, as before consoles were read, and
/// `<title>-<platform>` for a console, such as `gtav-ps4`.
fn game_id(title: &str, platform: &str) -> String {
    if platform == PC { title.to_string() } else { format!("{title}-{platform}") }
}

/// The title of a game id (see [`game_id`]), if it is one of [`TITLES`].
fn title_of(game_id: &str) -> Option<&'static (&'static str, &'static str, u32, &'static [&'static str])> {
    let (title, platform) = game_id.split_once('-').unwrap_or((game_id, PC));
    TITLES.iter().find(|(t, _, _, consoles)| *t == title && (platform == PC || consoles.contains(&platform)))
}

/// A game's name, the same on every platform, so the picker lists them as one game.
fn title_name(game_id: &str) -> Option<&'static str> {
    title_of(game_id).map(|(_, name, ..)| *name)
}

/// The Steam app of a game, on any platform, for its banner (see [`TITLES`]).
pub fn steam_app_id(game_id: &str) -> Option<u32> {
    title_of(game_id).map(|(_, _, app, _)| *app)
}

/// What the shelf reads: the cached unlocks of the signed-in account.
pub struct Rockstar {
    cache: Cache,
}

impl Rockstar {
    /// The account's cached unlocks, or `None` when nobody is signed in.
    pub fn locate(data_dir: &Path) -> Option<Self> {
        let account = signed_in_account(data_dir)?;
        let cache: Cache = store::load(&cache_path(data_dir));
        let cache = if cache.rockstar_id == account.rockstar_id { cache } else { Cache::default() };
        Some(Self { cache })
    }

    /// All unlocked achievements, newest first, with each completed game's platinum marked.
    pub fn load_all(&self) -> Vec<Achievement> {
        achievements(&self.cache)
    }

    /// Each game's name, keyed by [`game_key`].
    pub fn names(&self) -> HashMap<String, String> {
        let names = self.cache.games.keys().filter_map(|id| Some((id, title_name(id)?)));
        names.map(|(id, name)| (game_key(Source::Rockstar, id), name.to_string())).collect()
    }
}

fn achievements(cache: &Cache) -> Vec<Achievement> {
    let mut all = Vec::new();
    let mut complete = HashSet::new();
    for (game_id, game) in &cache.games {
        for (id, entry) in &game.achievements {
            if entry.unlocked_at == 0 {
                continue;
            }
            all.push(Achievement {
                source: Source::Rockstar,
                game_id: game_id.clone(),
                api_name: id.clone(),
                title: entry.title(),
                description: entry.description(),
                hidden: entry.hidden,
                icon: icon_url(game_id, id),
                unlocked_at: entry.unlocked_at,
                rarity: entry.rarity,
                platinum: false,
            });
        }
        if !game.achievements.is_empty() && game.achievements.values().all(|a| a.unlocked_at > 0) {
            complete.insert(game_id.clone());
        }
    }
    crown_platinum(&mut all, |a| complete.contains(&a.game_id));
    all.sort_by(|a, b| b.unlocked_at.cmp(&a.unlocked_at));
    all
}

/// An achievement's icon, as the Social Club website shows it: named by title and id, with the id
/// at least two digits. Consoles share the PC icons, the only ones the website has. The API's own
/// `imageUri` is missing for older titles, and where it is given, it isn't served. Empty for a
/// game or id that isn't known to be safe in a URL.
fn icon_url(game_id: &str, id: &str) -> String {
    let Some((title, ..)) = title_of(game_id) else { return String::new() };
    let known = !id.is_empty() && id.chars().all(|c| c.is_ascii_digit());
    if known { format!("{ICON_BASE}{title}/achievements/achievement{id:0>2}.png") } else { String::new() }
}

/// Whether `url` is an https image on Rockstar's achievement image host.
pub fn is_image_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else { return false };
    parsed.scheme() == "https" && parsed.host_str() == Some(ICON_HOST)
}

fn text(value: &Value) -> String {
    value.as_str().map(str::trim).unwrap_or_default().to_string()
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The account a Social Club session token belongs to, read from the token's claims. Its
/// signature isn't checked: the token comes from Social Club's own cookie, and is only used to
/// tell whose session it is. `None` for anything but a signed-in member's token.
fn token_account(token: &str) -> Option<Account> {
    let claims = token_claims(token)?;
    let rockstar_id = match &claims["nameid"] {
        Value::String(id) => id.clone(),
        Value::Number(id) => id.to_string(),
        _ => return None,
    };
    let nickname = text(&claims["scAuth.Nickname"]);
    let valid_id = !rockstar_id.is_empty() && rockstar_id.chars().all(|c| c.is_ascii_digit());
    let keep_signed_in = claims["scAuth.KeepMeSignedIn"].as_str() == Some("True");
    (valid_id && !nickname.is_empty()).then_some(Account { rockstar_id, nickname, keep_signed_in })
}

/// A token's claims (its middle, base64url-encoded JSON part), unchecked (see [`token_account`]).
fn token_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    serde_json::from_slice(&bytes).ok()
}


/// `window`'s Social Club session token, if it has one. Not on the main thread: reading cookies
/// there deadlocks on Windows.
fn session_token(window: &WebviewWindow) -> Option<String> {
    let url: reqwest::Url = PAGE_URL.parse().ok()?;
    let cookies = window.cookies_for_url(url).ok()?;
    cookies.iter().find(|c| c.name() == SESSION_COOKIE).map(|c| c.value().to_string())
}

/// The account `window`'s Social Club session belongs to, or `None` when it isn't signed in.
fn session_account(window: &WebviewWindow) -> Option<Account> {
    token_account(&session_token(window)?)
}

/// Waits up to `limit` for `window` to have a signed-in session, as after a page load renews one.
fn wait_for_session(window: &WebviewWindow, limit: Duration) -> Option<Account> {
    let started = Instant::now();
    loop {
        if let Some(account) = session_account(window) {
            return Some(account);
        }
        if started.elapsed() >= limit {
            return None;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Waits until `window` has loaded a Social Club page, or Rockstar's sign-in page: where Social
/// Club stays when it can't sign in automatically, which the session check then reports.
fn wait_for_page(window: &WebviewWindow) -> Result<(), String> {
    let started = Instant::now();
    let mut last = String::new();
    while started.elapsed() < PAGE_TIMEOUT {
        let state = webpage::eval(window, "[location.hostname, document.readyState].join('|')").unwrap_or_default();
        let (host, ready) = state.as_str().and_then(|s| s.split_once('|')).unwrap_or_default();
        if ready == "complete" && (host == SITE_HOST || host == SIGN_IN_HOST) {
            return Ok(());
        }
        last = format!("{host} ({ready})");
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(format!("Social Club didn't load; the page was at {last}."))
}

/// Lets Social Club sign in automatically on the next page load. The session token is a
/// browser-session cookie, gone once the app's Social Club windows close, so a page opened later
/// gets a new one by redirecting through Rockstar's sign-in, which remembers the user. Social Club
/// then sets `AutoLoginCheck` and doesn't try again for half an hour while it is set, so a page
/// opened in that time, such as the sync's right after signing in, would stay signed out.
fn allow_auto_sign_in(window: &WebviewWindow) {
    let Ok(url) = PAGE_URL.parse() else { return };
    let Ok(cookies) = window.cookies_for_url(url) else { return };
    for cookie in cookies.into_iter().filter(|c| c.name() == AUTO_SIGN_IN_COOKIE) {
        if let Err(e) = window.delete_cookie(cookie) {
            eprintln!("achievement-shelf: Rockstar: cannot clear {AUTO_SIGN_IN_COOKIE}: {e}");
        }
    }
}

/// Opens Social Club in `window`, signing in automatically when Rockstar remembers the user.
fn load_page(window: &WebviewWindow) -> Result<(), String> {
    allow_auto_sign_in(window);
    window.navigate(PAGE_URL.parse().map_err(|e| format!("{e}"))?).map_err(|e| e.to_string())?;
    std::thread::sleep(Duration::from_secs(2));
    wait_for_page(window)
}

/// The Social Club window, opened blank (so cookies can be cleared before Social Club loads, see
/// [`allow_auto_sign_in`]) when it isn't open yet. It is shown for signing in, then hidden and
/// kept open while the app runs, until signing out: Rockstar's sign-in session is a
/// browser-session cookie, which ends when the last window using it closes, and Social Club
/// renews its short-lived token only while one of its pages is open. Opening the window again
/// after that would need the user to sign in again, unless they chose to stay signed in.
fn session_window(app: &AppHandle, data_dir: &Path, visible: bool) -> Result<WebviewWindow, String> {
    if let Some(window) = app.get_webview_window(SESSION_LABEL) {
        return Ok(window);
    }
    WebviewWindowBuilder::new(app, SESSION_LABEL, WebviewUrl::External("about:blank".parse().map_err(|e| format!("{e}"))?))
        .title("Sign in to Rockstar Games - Achievement Shelf")
        .inner_size(1000.0, 800.0)
        .center()
        .visible(visible)
        .skip_taskbar(!visible)
        .data_directory(webview_dir(data_dir))
        .build()
        .map_err(|e| format!("Couldn't open Social Club: {e}"))
}

/// The Social Club window for syncing, hidden, with Social Club loaded.
fn page_window(app: &AppHandle, data_dir: &Path) -> Result<WebviewWindow, String> {
    let window = session_window(app, data_dir, false)?;
    load_page(&window)?;
    Ok(window)
}

/// The signed-in account of `window`'s page, loading the page once more if it has none yet.
/// `None` means Rockstar no longer remembers the user.
fn ensure_session(window: &WebviewWindow) -> Result<Option<Account>, String> {
    if let Some(account) = wait_for_session(window, SESSION_WAIT) {
        return Ok(Some(account));
    }
    eprintln!("achievement-shelf: Rockstar: no session yet; loading the page again ({})", describe_page(window));
    load_page(window)?;
    let session = wait_for_session(window, SESSION_WAIT);
    if session.is_none() {
        eprintln!("achievement-shelf: Rockstar: still no session ({})", describe_page(window));
    }
    Ok(session)
}

/// Where `window` is and which Rockstar cookies it has, for the log: the host and title, and the
/// cookies' names only, never their values or the page's query (which may hold sign-in codes).
fn describe_page(window: &WebviewWindow) -> String {
    let place = webpage::eval(window, "[location.hostname, document.readyState, document.title].join(' | ')").unwrap_or_default();
    let names = PAGE_URL
        .parse()
        .ok()
        .and_then(|url| window.cookies_for_url(url).ok())
        .map(|cookies| {
            let mut names: Vec<String> = cookies.iter().map(|c| c.name().to_string()).filter(|n| !n.starts_with('_')).collect();
            names.sort();
            names.join(", ")
        })
        .unwrap_or_else(|| "unreadable".into());
    let has_member_token = session_account(window).is_some();
    format!("page: {}; cookies: {names}; member token: {has_member_token}", place.as_str().unwrap_or("?"))
}

#[derive(Debug)]
enum SyncError {
    /// Social Club has no session any more: the user has to sign in again.
    SignedOut,
    Other(String),
}

impl From<String> for SyncError {
    fn from(e: String) -> Self {
        SyncError::Other(e)
    }
}

/// The URL of one API call for `title` on `platform`, with any `extra` query, as a JavaScript
/// string literal.
fn api_url(path: &str, title: &str, platform: &str, extra: &[(&str, &str)]) -> Result<String, String> {
    let query = [("title", title), ("platform", platform)].into_iter().chain(extra.iter().copied());
    let url = reqwest::Url::parse_with_params(&format!("{API}/{path}"), query).map_err(|e| e.to_string())?;
    serde_json::to_string(url.as_str()).map_err(|e| e.to_string())
}

/// Parses an API answer, which says `"status": true` when it worked.
fn api_answer(answer: &webpage::Answer) -> Result<Value, String> {
    if answer.status != 200 {
        return Err(format!("Social Club answered {}", answer.status));
    }
    let body: Value = serde_json::from_str(&answer.body).map_err(|_| "Social Club gave an unexpected answer".to_string())?;
    if body["status"].as_bool() != Some(true) {
        return Err(format!("Social Club said {}", text(&body["error"]["code"])));
    }
    Ok(body)
}

/// The request for a title's achievement list on a platform, which needs no sign-in.
fn schema_request(title: &str, platform: &str) -> Result<String, String> {
    let url = api_url("all", title, platform, &[])?;
    Ok(format!("fetch({url},{{credentials:'include',headers:{{'X-Requested-With':'XMLHttpRequest'}}}})"))
}

/// The request for the account's unlocks in a title on a platform, sent with the page's session
/// token, which never leaves the page.
fn awarded_request(title: &str, platform: &str, rockstar_id: &str) -> Result<String, String> {
    let url = api_url("awardedAchievements", title, platform, &[("rockstarId", rockstar_id)])?;
    Ok(format!(
        "(function(){{var m=document.cookie.match(/(?:^|;\\s*){SESSION_COOKIE}=([^;]+)/);\
         if(!m)throw new Error('no session');\
         return fetch({url},{{credentials:'include',headers:{{'X-Requested-With':'XMLHttpRequest','Authorization':'Bearer '+decodeURIComponent(m[1])}}}});}})()"
    ))
}

/// Runs `requests` in the page all at once and parses each answer (see [`api_answer`]).
fn fetch_api(window: &WebviewWindow, requests: &[String]) -> Result<Vec<Result<Value, String>>, String> {
    let requests: Vec<&str> = requests.iter().map(String::as_str).collect();
    Ok(webpage::fetch_all(window, &requests, REQUEST_TIMEOUT)?.iter().map(api_answer).collect())
}

/// The account's unlocks for each of `requests` (see [`awarded_request`]), asked all at once.
/// Requests the session was refused for are asked again once after the page renews its session.
fn fetch_awarded(window: &WebviewWindow, requests: &[String]) -> Result<Vec<Result<Value, String>>, SyncError> {
    let refs: Vec<&str> = requests.iter().map(String::as_str).collect();
    let mut answers = webpage::fetch_all(window, &refs, REQUEST_TIMEOUT)?;
    let refused: Vec<usize> = (0..answers.len()).filter(|&i| matches!(answers[i].status, 0 | 401)).collect();
    if !refused.is_empty() {
        let first = &answers[refused[0]];
        let why = if first.status == 0 { first.body.chars().take(100).collect::<String>() } else { "401".into() };
        eprintln!("achievement-shelf: Rockstar: {} unlock requests refused ({why}); loading the page again", refused.len());
        load_page(window)?;
        if ensure_session(window)?.is_none() {
            return Err(SyncError::SignedOut);
        }
        let again: Vec<&str> = refused.iter().map(|&i| refs[i]).collect();
        for (i, answer) in refused.into_iter().zip(webpage::fetch_all(window, &again, REQUEST_TIMEOUT)?) {
            answers[i] = answer;
        }
    }
    Ok(answers.iter().map(api_answer).collect())
}

/// A title's achievement list from an `achievements/all` answer, or `None` when it has none.
fn parse_schema(body: &Value) -> Option<BTreeMap<String, Entry>> {
    let mut achievements = BTreeMap::new();
    for row in body["achievements"].as_array()? {
        let id = match &row["id"] {
            Value::Number(id) => id.to_string(),
            Value::String(id) if !id.is_empty() => id.clone(),
            _ => continue,
        };
        achievements.insert(
            id.clone(),
            Entry {
                // Kept as Social Club sends them, HTML entities and all (see `Entry::title`).
                title: Some(text(&row["name"])).filter(|t| !t.is_empty()).unwrap_or(id),
                description: text(&row["description"]),
                // Social Club hides the achievements it marks not visible until they're earned.
                hidden: row["visible"].as_bool() == Some(false),
                unlocked_at: 0,
                rarity: None,
            },
        );
    }
    (!achievements.is_empty()).then_some(achievements)
}

/// Marks a game's unlocks from an `achievements/awardedAchievements` answer. An unlock the cache
/// already has keeps its earlier time. Returns whether anything changed.
fn apply_awarded(game: &mut Game, body: &Value) -> bool {
    let Some(awarded) = body["awardedAchievements"].as_object() else { return false };
    let mut changed = false;
    for (id, award) in awarded {
        if award["achieved"].as_bool() != Some(true) {
            continue;
        }
        let Some(entry) = game.achievements.get_mut(id) else { continue };
        let time = award["dateAchieved"].as_str().and_then(parse_utc_time).filter(|&t| t > 0).unwrap_or(1);
        if entry.unlocked_at == 0 || (time > 1 && time < entry.unlocked_at) {
            entry.unlocked_at = time;
            changed = true;
        }
    }
    changed
}

/// Exophase's search platform and platform slug for a console Social Club tracks.
fn exophase_platform(platform: &str) -> Option<(&'static str, &'static str)> {
    match platform {
        "ps4" => Some(("psn", "ps4")),
        "ps5" => Some(("psn", "ps5")),
        "xboxone" => Some(("xbox", "xbox-one")),
        "xboxsx" => Some(("xbox", "xbox-series")),
        _ => None,
    }
}

/// Percentages for `achievements` (id, title) from `titled` (title, percent), matched by title. A
/// title listed twice can't be told apart, so it is left out.
fn match_titles(achievements: &[(String, String)], titled: &[(String, f32)]) -> HashMap<String, f32> {
    let mut by_title: HashMap<String, Option<f32>> = HashMap::new();
    for (title, percent) in titled {
        by_title.entry(normalize_name(title)).and_modify(|p| *p = None).or_insert(Some(*percent));
    }
    achievements
        .iter()
        .filter_map(|(id, title)| Some((id.clone(), (*by_title.get(&normalize_name(title))?)?)))
        .collect()
}

/// Looks up rarity, at most a week old, for each game the account has unlocks in. Social Club has
/// none, so PC games take Steam's global percentages for the same game, matched by title, and
/// consoles take Exophase's for that console. A failed lookup keeps the last answer and is tried
/// again next sync.
fn fill_rarity(client: &reqwest::Client, cache: &mut Cache) {
    /// One game's rarity to look up.
    struct Due {
        game_id: String,
        name: &'static str,
        platform: String,
        /// Every achievement, as (id, title).
        achievements: Vec<(String, String)>,
    }
    let due: Vec<Due> = cache
        .games
        .iter()
        .filter(|(_, game)| game.achievements.values().any(|e| e.unlocked_at > 0))
        .filter(|(_, game)| now().saturating_sub(game.rarity_at) >= SCHEMA_STALE_SECS)
        .filter_map(|(game_id, game)| {
            let &(_, name, _, _) = title_of(game_id)?;
            Some(Due {
                game_id: game_id.clone(),
                name,
                platform: game_id.split_once('-').map_or(PC, |(_, platform)| platform).to_string(),
                achievements: game.achievements.iter().map(|(id, e)| (id.clone(), e.title())).collect(),
            })
        })
        .collect();
    let lookups = due.iter().map(|d| async move {
        if d.platform == PC {
            let titled = steam::rarity::fetch_titled_percents(client, steam_app_id(&d.game_id)?).await?;
            Some(match_titles(&d.achievements, &titled))
        } else {
            exophase::fetch_percents_on(client, exophase_platform(&d.platform)?, d.name, &d.achievements).await
        }
    });
    // All at once: each is a request or two to a different page.
    let found = tauri::async_runtime::block_on(futures_util::future::join_all(lookups));
    for (Due { game_id, name, platform, .. }, found) in due.iter().zip(found) {
        let Some(percents) = found else {
            eprintln!("achievement-shelf: Rockstar: cannot look up the rarity of {name} ({platform})");
            continue;
        };
        let Some(game) = cache.games.get_mut(game_id) else { continue };
        game.rarity_at = now();
        if percents.is_empty() {
            eprintln!("achievement-shelf: Rockstar: found no rarity for {name} ({platform})");
            continue;
        }
        for (id, entry) in &mut game.achievements {
            entry.rarity = percents.get(id).copied();
        }
    }
}

/// Brings the cache up to date: achievement lists that are missing or stale, then every title's
/// unlocks, each set of requests made all at once. Saves and calls `on_change` as soon as the
/// unlocks are in, then again once rarity is looked up (see [`fill_rarity`]), so the unlocks show
/// without waiting for it.
fn sync(app: &AppHandle, client: &reqwest::Client, data_dir: &Path, account: &Account, on_change: &dyn Fn()) -> Result<(), SyncError> {
    if !has_session_profile(data_dir) {
        return Err(SyncError::SignedOut);
    }
    let path = cache_path(data_dir);
    let mut cache: Cache = store::load(&path);
    if cache.rockstar_id != account.rockstar_id {
        cache = Cache { rockstar_id: account.rockstar_id.clone(), ..Cache::default() };
    }
    let save = |cache: &Cache, before: &Cache| {
        if cache != before {
            store::save(&path, cache);
            on_change();
        }
    };
    let before = cache.clone();
    let started = Instant::now();
    // The window stays open after the sync, keeping the session alive (see `session_window`).
    let window = page_window(app, data_dir)?;
    let result = (|| -> Result<(), SyncError> {
        match ensure_session(&window)? {
            Some(session) if session.rockstar_id == account.rockstar_id => {}
            Some(_) => return Err(SyncError::Other("Social Club is signed in as someone else; sign in again in Settings".into())),
            None => return Err(SyncError::SignedOut),
        }
        let copies: Vec<(&str, &str, &str)> = TITLES
            .iter()
            .flat_map(|&(title, name, _, consoles)| std::iter::once(PC).chain(consoles.iter().copied()).map(move |p| (title, name, p)))
            .collect();

        let stale: Vec<&(&str, &str, &str)> = copies
            .iter()
            .filter(|(title, _, platform)| {
                !cache.games.get(&game_id(title, platform)).is_some_and(|g| now().saturating_sub(g.schema_at) < SCHEMA_STALE_SECS)
            })
            .collect();
        let requests = stale.iter().map(|(title, _, platform)| schema_request(title, platform)).collect::<Result<Vec<_>, _>>()?;
        for (&&(title, name, platform), answer) in stale.iter().zip(fetch_api(&window, &requests)?) {
            let id = game_id(title, platform);
            match answer.map(|body| parse_schema(&body)) {
                Ok(Some(mut achievements)) => {
                    let mut rarity_at = 0;
                    if let Some(old) = cache.games.get(&id) {
                        for (id, entry) in &mut achievements {
                            if let Some(old) = old.achievements.get(id) {
                                entry.unlocked_at = old.unlocked_at;
                                entry.rarity = old.rarity;
                            }
                        }
                        rarity_at = old.rarity_at;
                    }
                    cache.games.insert(id, Game { schema_at: now(), rarity_at, achievements });
                }
                Ok(None) => eprintln!("achievement-shelf: Rockstar: {name} ({platform}) has no achievements"),
                Err(e) => eprintln!("achievement-shelf: Rockstar: cannot read the achievements of {name} ({platform}): {e}"),
            }
        }

        let listed: Vec<&(&str, &str, &str)> = copies.iter().filter(|(title, _, platform)| cache.games.contains_key(&game_id(title, platform))).collect();
        let requests = listed
            .iter()
            .map(|(title, _, platform)| awarded_request(title, platform, &account.rockstar_id))
            .collect::<Result<Vec<_>, _>>()?;
        for (&&(title, name, platform), answer) in listed.iter().zip(fetch_awarded(&window, &requests)?) {
            match answer {
                Ok(awarded) => {
                    if let Some(game) = cache.games.get_mut(&game_id(title, platform)) {
                        apply_awarded(game, &awarded);
                    }
                }
                Err(e) if e.ends_with(NOT_LINKED) => {}
                Err(e) => eprintln!("achievement-shelf: Rockstar: cannot read the unlocks of {name} ({platform}): {e}"),
            }
        }
        Ok(())
    })();
    save(&cache, &before);
    result?;
    let unlocks_took = started.elapsed();
    let before = cache.clone();
    fill_rarity(client, &mut cache);
    save(&cache, &before);
    eprintln!(
        "achievement-shelf: Rockstar: synced; unlocks took {:.1} s, rarity {:.1} s",
        unlocks_took.as_secs_f32(),
        (started.elapsed() - unlocks_took).as_secs_f32()
    );
    Ok(())
}

/// Opens Social Club in a window of the app and returns the nickname once signed in, which is at
/// once when the window's profile is still signed in. The window then hides and stays open (see
/// [`session_window`]). Signing in as someone else throws the previous account's unlocks away.
pub async fn connect(app: &AppHandle, data_dir: &Path) -> Result<AccountView, String> {
    let window = session_window(app, data_dir, true)?;
    let _ = window.set_skip_taskbar(false);
    let _ = window.show();
    let _ = window.set_focus();
    let watcher = app.clone();
    let shown = window.clone();
    let found = tauri::async_runtime::spawn_blocking(move || {
        // Off the main thread, where cookie calls deadlock on Windows.
        allow_auto_sign_in(&window);
        window.navigate(PAGE_URL.parse().map_err(|e| format!("{e}"))?).map_err(|e| e.to_string())?;
        let started = Instant::now();
        while started.elapsed() < SIGN_IN_TIMEOUT {
            if watcher.get_webview_window(SESSION_LABEL).is_none() {
                return Err("Sign-in cancelled.".to_string());
            }
            if let Some(token) = session_token(&window) {
                if let Some(account) = token_account(&token) {
                    if !account.keep_signed_in {
                        eprintln!("achievement-shelf: Rockstar: signed in without \"Keep me signed in\"; you'll need to sign in again after the app restarts");
                    }
                    return Ok(account);
                }
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        Err("Sign-in timed out.".to_string())
    })
    .await
    .map_err(|e| e.to_string())?;
    let account = match found {
        Ok(account) => account,
        Err(e) => {
            cancel_sign_in(app);
            return Err(e);
        }
    };
    let _ = shown.hide();
    let _ = shown.set_skip_taskbar(true);
    save_account(&account)?;
    let cache: Cache = store::load(&cache_path(data_dir));
    if cache.rockstar_id != account.rockstar_id {
        let _ = std::fs::remove_file(cache_path(data_dir));
    }
    Ok(account.into())
}

/// Stops a sign-in by closing its window.
pub fn cancel_sign_in(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(SESSION_LABEL) {
        let _ = window.destroy();
    }
}

/// Signs out: forgets the account, its unlocks, and the Social Club windows' cookies.
pub fn disconnect(app: &AppHandle, data_dir: &Path) {
    accounts::clear(CREDENTIAL);
    let _ = std::fs::remove_file(cache_path(data_dir));
    if let Some(window) = app.get_webview_window(SESSION_LABEL) {
        let _ = window.clear_all_browsing_data();
        let _ = window.destroy();
    }
    // The browser may still hold the folder for a moment after its window closes; then the
    // cookies are cleared from it on the next sign-out instead.
    let _ = std::fs::remove_dir_all(webview_dir(data_dir));
}

/// Asks the sync thread to sync now, as after signing in or a manual refresh.
#[derive(Clone)]
pub struct Waker(mpsc::Sender<()>);

impl Waker {
    pub fn sync_now(&self) {
        let _ = self.0.send(());
    }
}

/// Starts the thread that keeps the cache up to date. `on_change` is called when the achievements
/// change, including when the Social Club session ends.
pub fn spawn(app: AppHandle, client: reqwest::Client, data_dir: PathBuf, on_change: impl Fn() + Send + 'static) -> Waker {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || loop {
        let wait = match account() {
            Some(account) => {
                match sync(&app, &client, &data_dir, &account, &on_change) {
                    Ok(()) => {}
                    Err(SyncError::SignedOut) => {
                        eprintln!("achievement-shelf: Rockstar: the sign-in ended; sign in again in Settings");
                        disconnect(&app, &data_dir);
                        on_change();
                    }
                    Err(SyncError::Other(e)) => eprintln!("achievement-shelf: Rockstar: {e}"),
                }
                SYNC_EVERY
            }
            None => Duration::from_secs(60 * 60),
        };
        match rx.recv_timeout(wait) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    });
    Waker(tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Trimmed from a real `achievements/all` answer.
    fn schema() -> Value {
        json!({ "status": true, "achievements": [
            { "id": 1, "name": "Back in the Mud", "description": "You completed Chapter 1.", "howTo": "Complete Chapter 1.",
              "imageUri": "https://prod-achievements-rockstargames-com.akamaized.net/rdr2/pcros/achievements/Achievement01.png",
              "points": 20, "visible": false },
            { "id": 11, "name": "Lending a Hand", "description": "You completed all optional Honor story missions.",
              "points": 30, "visible": true },
        ]})
    }

    /// Trimmed from a real `achievements/awardedAchievements` answer.
    fn awarded() -> Value {
        json!({ "status": true, "awardedAchievements": {
            "1": { "id": 1, "progress": 100, "achieved": true, "dateAchieved": "2022-07-06T03:36:14.920Z", "achievedOffline": false },
            "11": { "id": 11, "progress": 40, "achieved": false, "dateAchieved": "0001-01-01T00:00:00.000Z" },
        }})
    }

    #[test]
    fn reads_an_achievement_list() {
        let list = parse_schema(&schema()).unwrap();
        assert_eq!(list["1"].title, "Back in the Mud");
        assert!(list["1"].hidden, "not visible means hidden until earned");
        assert!(!list["11"].hidden);
        assert!(parse_schema(&json!({ "status": false })).is_none());
        let accented = parse_schema(&json!({ "achievements": [{ "id": 7, "name": "Femme Imb&eacute;cile" }] })).unwrap();
        assert_eq!(accented["7"].title(), "Femme Imbécile", "shown without HTML entities");
    }

    #[test]
    fn names_icons_as_the_website_does() {
        assert_eq!(icon_url("rdr2", "1"), "https://s.rsg.sc/sc/images/react/games/rdr2/achievements/achievement01.png");
        assert_eq!(icon_url("gtav", "34"), "https://s.rsg.sc/sc/images/react/games/gtav/achievements/achievement34.png");
        assert_eq!(icon_url("unknown", "1"), "", "only known titles");
        assert_eq!(icon_url("rdr2", "../x"), "", "only numeric ids");
        assert!(is_image_url(&icon_url("mp3", "6")));
    }

    #[test]
    fn applies_unlocks_and_crowns_a_completed_game() {
        let mut game = Game { schema_at: 1, achievements: parse_schema(&schema()).unwrap(), ..Game::default() };
        assert!(apply_awarded(&mut game, &awarded()));
        assert!(!apply_awarded(&mut game, &awarded()), "nothing new the second time");
        assert_eq!(game.achievements["1"].unlocked_at, 1_657_078_574);
        assert_eq!(game.achievements["11"].unlocked_at, 0, "progress alone isn't an unlock");
        let mut cache = Cache::default();
        cache.games.insert("rdr2".into(), game);
        let list = achievements(&cache);
        assert_eq!(list.len(), 1);
        assert!(!list[0].platinum);
        let all = json!({ "awardedAchievements": { "11": { "achieved": true, "dateAchieved": "2023-01-01T00:00:00Z" } } });
        apply_awarded(cache.games.get_mut("rdr2").unwrap(), &all);
        let list = achievements(&cache);
        assert!(list[0].platinum && list[0].api_name == "11");
    }

    fn token(claims: &Value) -> String {
        let encode = |v: &Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
        format!("{}.{}.signature", encode(&json!({ "alg": "RS256" })), encode(claims))
    }

    #[test]
    fn reads_the_account_from_a_session_token() {
        let signed_in = token(&json!({ "nameid": "12345", "scAuth.Nickname": "Arthur", "exp": 1 }));
        assert_eq!(token_account(&signed_in), Some(Account { rockstar_id: "12345".into(), nickname: "Arthur".into(), keep_signed_in: false }));
        let kept = token(&json!({ "nameid": "12345", "scAuth.Nickname": "Arthur", "scAuth.KeepMeSignedIn": "True" }));
        assert!(token_account(&kept).unwrap().keep_signed_in);
        assert_eq!(token_account(&token(&json!({ "nameid": "12345" }))), None, "a token without a member is no sign-in");
        assert_eq!(token_account(&token(&json!({ "nameid": "1;x", "scAuth.Nickname": "A" }))), None);
        assert_eq!(token_account("not a token"), None);
    }

    #[test]
    fn builds_api_urls_as_script_literals() {
        assert_eq!(
            api_url("awardedAchievements", "rdr2", "ps4", &[("rockstarId", "12345")]).unwrap(),
            r#""https://scapi.rockstargames.com/achievements/awardedAchievements?title=rdr2&platform=ps4&rockstarId=12345""#
        );
    }

    #[test]
    fn matches_steam_rarity_by_title() {
        let achievements = [("1".to_string(), "Back in the Mud".to_string()), ("2".to_string(), "Just a Scratch".to_string()), ("3".to_string(), "Twice".to_string())];
        let titled = [("Back in the Mud™".to_string(), 72.7), ("JUST A SCRATCH".to_string(), 85.5), ("Twice".to_string(), 1.0), ("twice".to_string(), 2.0)];
        let found = match_titles(&achievements, &titled);
        assert_eq!(found.len(), 2, "a title listed twice is left out");
        assert_eq!(found["1"], 72.7);
        assert_eq!(found["2"], 85.5);
    }

    #[test]
    fn names_console_copies_like_their_game() {
        assert_eq!(game_id("gtav", "pc"), "gtav", "PC keeps the ids cached before consoles were read");
        assert_eq!(game_id("gtav", "ps4"), "gtav-ps4");
        assert_eq!(title_name("gtav-ps4"), Some("Grand Theft Auto V"));
        assert_eq!(title_name("gtaiv-ps4"), None, "only consoles Social Club tracks the game on");
        assert_eq!(steam_app_id("rdr2-xboxone"), Some(1174180));
        assert_eq!(icon_url("gtav-ps4", "34"), icon_url("gtav", "34"), "consoles share the PC icons");
    }

    #[test]
    fn accepts_only_rockstar_image_hosts() {
        assert!(is_image_url("https://s.rsg.sc/sc/images/react/games/rdr2/achievements/achievement01.png"));
        assert!(!is_image_url("http://s.rsg.sc/sc/images/react/games/rdr2/achievements/achievement01.png"));
        assert!(!is_image_url("https://s.rsg.sc.evil.example/a.png"));
        assert!(!is_image_url("https://prod-achievements-rockstargames-com.akamaized.net/rdr2/a.png"), "the API's own host isn't served");
    }

    #[test]
    fn names_only_known_titles() {
        let mut cache = Cache::default();
        cache.games.insert("rdr2".into(), Game::default());
        cache.games.insert("unknown".into(), Game::default());
        let names = Rockstar { cache }.names();
        assert_eq!(names.len(), 1);
        assert_eq!(names["rockstar:rdr2"], "Red Dead Redemption 2");
    }
}
