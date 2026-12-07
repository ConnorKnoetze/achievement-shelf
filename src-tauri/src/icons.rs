//! Achievement icons and game banners: downloaded once from the launcher's CDN, then served
//! from the disk cache.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;

use crate::achievement::Source;
use crate::ubisoft::{self, UbisoftPaths};
use crate::{ea, emulators, epic, psn, retro, rockstar, steam, upscale, xbox};

/// Steam serves achievement icons from these hosts. Newer icons exist only on the first.
const STEAM_CDNS: [&str; 2] = [
    "https://shared.akamai.steamstatic.com/community_assets/images/apps",
    "https://cdn.akamai.steamstatic.com/steamcommunity/public/images/apps",
];

/// GOG stores full icon URLs; only ones on its image host are fetched.
const GOG_IMAGE_HOST: &str = "https://images.gog.com/";
/// GOG Galaxy stores 60x60 icons (`{hash}_gac_60.jpg`); the unsized `{hash}.webp` is the
/// 240x240 original. The stored URL stays as a fallback.
const GOG_ICON_FORMAT: &str = ".webp";

/// Steam serves a game's store header (460x215) from these hosts, under `/{app_id}/header.jpg`.
const STEAM_BANNER_HOSTS: [&str; 2] = [
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps",
    "https://cdn.akamai.steamstatic.com/steam/apps",
];

/// GOG store images are served from this host; only banners on it are fetched.
const GOG_STORE_IMAGE_HOST: &str = "https://images.gog-statics.com/";
/// Fill the `{formatter}` of a GOG `horizontalCover` template, best first: a 1020x574 JPEG,
/// then the 432x243 tile.
const GOG_BANNER_FORMATS: [&str; 2] = ["_ggvgm_2x.jpg", "_product_tile_extended_432x243.jpg"];

/// Xbox achievement art is 1920x1080, often several megabytes, and its image service won't
/// resize it. It's cut to a centred square this many pixels wide before caching, enough for the
/// largest shelf on a high-DPI screen.
const XBOX_ICON_SIZE: u32 = 256;

/// Trophies and the achievement chosen for Discord are shown with icons enlarged to this many
/// pixels wide (`hd_icon_data_url`). Steam's recommended icon size; many are only 64.
const HD_ICON_SIZE: u32 = 256;

/// How long an image that could not be found is left before it is looked for again.
const MISS_RETRY: Duration = Duration::from_secs(10 * 60);

/// Images already turned into `data:` URLs this session, by cache path, with when each was
/// looked up. The shelf asks for the same images on every refresh; reading, encoding and,
/// for missing ones, downloading them again each time held every refresh up.
static ENCODED: LazyLock<Mutex<HashMap<PathBuf, (Option<String>, Instant)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The remembered result for `path`: `Some(None)` for a recent miss, `None` if it must be loaded.
fn remembered(path: &Path) -> Option<Option<String>> {
    match ENCODED.lock().unwrap().get(path) {
        Some((Some(url), _)) => Some(Some(url.clone())),
        Some((None, at)) if at.elapsed() < MISS_RETRY => Some(None),
        _ => None,
    }
}

fn remember(path: PathBuf, url: &Option<String>) {
    ENCODED.lock().unwrap().insert(path, (url.clone(), Instant::now()));
}

/// Looks for missing images again on the next request, as on a manual refresh.
pub fn forget_misses() {
    ENCODED.lock().unwrap().retain(|_, (url, _)| url.is_some());
}

fn is_safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
}

/// [`is_safe_file_name`], also allowing `-`, which EA and Ubisoft image names use.
fn is_safe_image_name(name: &str) -> bool {
    is_safe_file_name(&name.replace('-', "_"))
}

/// Where the icon is cached and the URLs to try, or `None` if the values are unsafe.
/// They come from launcher files; refuse anything that could escape the cache folder.
fn locate(cache_dir: &Path, source: Source, game_id: &str, icon: &str) -> Option<(PathBuf, Vec<String>)> {
    let icons = cache_dir.join("icons");
    match source {
        Source::Steam => {
            let app_id: u32 = game_id.parse().ok()?;
            if !is_safe_file_name(icon) {
                return None;
            }
            let urls = STEAM_CDNS.iter().map(|cdn| format!("{cdn}/{app_id}/{icon}")).collect();
            Some((icons.join(app_id.to_string()).join(icon), urls))
        }
        Source::Gog => {
            let file = icon.strip_prefix(GOG_IMAGE_HOST)?;
            if !is_safe_file_name(file) {
                return None;
            }
            let stem = file.split_once('.').map_or(file, |(stem, _)| stem);
            let hash = stem.split_once('_').map_or(stem, |(hash, _)| hash);
            if hash.is_empty() {
                return None;
            }
            let full = format!("{hash}{GOG_ICON_FORMAT}");
            let urls = vec![format!("{GOG_IMAGE_HOST}{full}"), icon.to_string()];
            Some((icons.join("gog").join(full), urls))
        }
        Source::Ea => {
            let file = icon.strip_prefix(ea::ICON_HOST)?;
            is_safe_image_name(file).then(|| (icons.join("ea").join(file), vec![icon.to_string()]))
        }
        Source::Retro => {
            let file = icon.strip_prefix(retro::MEDIA_HOST)?.strip_prefix("Badge/")?;
            is_safe_image_name(file).then(|| (icons.join("retro").join(file), vec![icon.to_string()]))
        }
        Source::Xbox => xbox::is_image_url(icon).then(|| hashed_image(&icons, "xbox", icon)),
        Source::Epic => epic::is_image_url(icon).then(|| hashed_image(&icons, "epic", icon)),
        Source::Psn => psn::is_image_url(icon).then(|| hashed_image(&icons, "psn", icon)),
        Source::Rockstar => rockstar::is_image_url(icon).then(|| hashed_image(&icons, "rockstar", icon)),
        // Read from the game's archive or the emulator's saves instead; see `ubisoft_icon` and
        // `emulator_image`.
        Source::Ubisoft | Source::Rpcs3 | Source::Shadps4 | Source::Xenia | Source::Bbport => None,
    }
}

/// The achievement icon's public URL, for apps that load it themselves (Discord). `None` for
/// Ubisoft and the emulators, whose icons are only on this PC.
pub fn icon_url(source: Source, game_id: &str, icon: &str) -> Option<String> {
    // The cache path is unused; `locate` only builds it.
    let (_, urls) = locate(Path::new(""), source, game_id, icon)?;
    match source {
        // The stored URL, which `locate` lists after the larger size it prefers.
        Source::Gog => urls.last().cloned(),
        _ => urls.into_iter().next(),
    }
}

/// Where an image is cached when its URL doesn't name a usable file (Xbox puts it in a query
/// string; Epic's names aren't known to be unique): under `dir/source`, named by a hash of the
/// URL. The URL must already be checked against the source's hosts.
fn hashed_image(dir: &Path, source: &str, url: &str) -> (PathBuf, Vec<String>) {
    use sha2::{Digest, Sha256};
    let hash: String = Sha256::digest(url.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    (dir.join(source).join(format!("{hash}.png")), vec![url.to_string()])
}

/// Where a Ubisoft icon is cached, or `None` if the values are unsafe.
fn ubisoft_icon_path(cache_dir: &Path, game_id: &str, icon: &str) -> Option<(u64, PathBuf)> {
    let product: u64 = game_id.parse().ok()?;
    if !is_safe_file_name(icon) {
        return None;
    }
    Some((product, cache_dir.join("icons").join("ubisoft").join(product.to_string()).join(icon)))
}

/// A Ubisoft icon, taken out of the game's local achievement archive once and then cached.
async fn ubisoft_icon(cache_dir: &Path, game_id: &str, icon: &str) -> Option<Vec<u8>> {
    let (product, path) = ubisoft_icon_path(cache_dir, game_id, icon)?;
    if let Some(bytes) = tokio_read(&path).await {
        return Some(bytes);
    }
    let entry = icon.to_string();
    let bytes = tauri::async_runtime::spawn_blocking(move || UbisoftPaths::locate().ok()?.icon(product, &entry))
        .await
        .ok()
        .flatten()?;
    store(&path, &bytes, &format!("icon {icon} for ubisoft game {game_id}"));
    Some(bytes)
}

/// The key an emulator image is remembered by; it isn't a file, as these aren't cached.
fn emulator_key(source: Source, game_id: &str, name: &str) -> PathBuf {
    PathBuf::from("emulators").join(source.to_string()).join(game_id).join(name)
}

/// An image an emulator saved (a trophy icon or game art), read from its saves. They are on this
/// PC already, so they aren't copied to the cache.
async fn emulator_bytes(source: Source, game_id: &str, name: &str) -> Option<Vec<u8>> {
    let (id, entry) = (game_id.to_string(), name.to_string());
    tauri::async_runtime::spawn_blocking(move || emulators::image(source, &id, &entry)).await.ok().flatten()
}

/// [`emulator_bytes`] as a `data:` URL, remembered for the session.
async fn emulator_image(source: Source, game_id: &str, name: &str) -> Option<String> {
    let key = emulator_key(source, game_id, name);
    if let Some(url) = remembered(&key) {
        return url;
    }
    let url = emulator_bytes(source, game_id, name).await.map(|bytes| data_url(&bytes));
    remember(key, &url);
    url
}

/// The key the icon's `data:` URL is remembered by, or `None` if the values are unsafe.
fn icon_key(cache_dir: &Path, source: Source, game_id: &str, icon: &str) -> Option<PathBuf> {
    if source == Source::Ubisoft {
        return ubisoft_icon_path(cache_dir, game_id, icon).map(|(_, path)| path);
    }
    if emulators::Emulator::from_source(source).is_some() {
        return Some(emulator_key(source, game_id, icon));
    }
    locate(cache_dir, source, game_id, icon).map(|(path, _)| path)
}

/// The icon's bytes, from the cache, the game's files or the launcher's CDN; `None` if it can't
/// be found or the values are unsafe.
async fn icon_bytes(client: &reqwest::Client, cache_dir: &Path, source: Source, game_id: &str, icon: &str) -> Option<Vec<u8>> {
    if source == Source::Ubisoft {
        return ubisoft_icon(cache_dir, game_id, icon).await;
    }
    if emulators::Emulator::from_source(source).is_some() {
        return emulator_bytes(source, game_id, icon).await;
    }
    let (path, urls) = locate(cache_dir, source, game_id, icon)?;
    // Epic and PlayStation icons are square already; this only caps their size.
    let square = matches!(source, Source::Xbox | Source::Epic | Source::Psn).then_some(XBOX_ICON_SIZE);
    cached_bytes(client, &path, &urls, square, &format!("icon {icon} for {source} game {game_id}")).await
}

/// Returns the icon as a `data:` URL, or `None` if it is not cached and cannot be downloaded.
pub async fn icon_data_url(
    client: &reqwest::Client,
    cache_dir: &Path,
    source: Source,
    game_id: &str,
    icon: &str,
) -> Option<String> {
    let key = icon_key(cache_dir, source, game_id, icon)?;
    if let Some(url) = remembered(&key) {
        return url;
    }
    let url = icon_bytes(client, cache_dir, source, game_id, icon).await.map(|bytes| data_url(&bytes));
    remember(key, &url);
    url
}

/// Where an enlarged icon is kept, or `None` if the values are unsafe.
fn hd_icon_path(cache_dir: &Path, source: Source, game_id: &str, icon: &str) -> Option<PathBuf> {
    // Checked first, so nothing is looked up for unsafe values.
    icon_key(cache_dir, source, game_id, icon)?;
    // Named by a hash: emulator icon names aren't checked as file names.
    Some(hashed_image(&cache_dir.join("icons_hd"), &source.to_string(), &format!("{game_id}\n{icon}")).0)
}

/// [`hd_icon_data_url`] if it is ready without enlarging anything: enlarged before, or found
/// this session not to need it. `None` if it still has to be worked out.
pub async fn ready_hd_icon(cache_dir: &Path, source: Source, game_id: &str, icon: &str) -> Option<String> {
    let path = hd_icon_path(cache_dir, source, game_id, icon)?;
    if let Some(url) = remembered(&path) {
        return url;
    }
    let url = Some(data_url(&tokio_read(&path).await?));
    remember(path, &url);
    url
}

/// Icons being enlarged in the background, and whether any was enlarged since the last `done`.
struct Enlarging {
    paths: HashSet<PathBuf>,
    any_enlarged: bool,
}

static ENLARGING: LazyLock<Mutex<Enlarging>> =
    LazyLock::new(|| Mutex::new(Enlarging { paths: HashSet::new(), any_enlarged: false }));

/// Works out [`hd_icon_data_url`] in the background, unless it is already under way, so the
/// original can be shown meanwhile. Calls `done` once every icon in the batch is finished, if
/// any was enlarged: one refresh for all of them rather than one each.
pub fn enlarge_in_background(
    client: &reqwest::Client,
    cache_dir: &Path,
    source: Source,
    game_id: &str,
    icon: &str,
    done: impl FnOnce() + Send + 'static,
) {
    let Some(path) = hd_icon_path(cache_dir, source, game_id, icon) else { return };
    if !ENLARGING.lock().unwrap().paths.insert(path.clone()) {
        return;
    }
    let (client, cache_dir, game_id, icon) = (client.clone(), cache_dir.to_path_buf(), game_id.to_string(), icon.to_string());
    tauri::async_runtime::spawn(async move {
        hd_icon_data_url(&client, &cache_dir, source, &game_id, &icon).await;
        // Only an icon that was enlarged is written; one shown as it is changes nothing.
        let enlarged = path.exists();
        let finished = {
            let mut enlarging = ENLARGING.lock().unwrap();
            enlarging.paths.remove(&path);
            enlarging.any_enlarged |= enlarged;
            enlarging.paths.is_empty() && std::mem::take(&mut enlarging.any_enlarged)
        };
        if finished {
            done();
        }
    });
}

/// [`icon_data_url`], with an icon smaller than [`HD_ICON_SIZE`] enlarged to it once (see
/// [`upscale_icon`]) and kept under `icons_hd`, apart from the originals. Only for icons shown
/// large and chosen by the user: trophies and the achievement chosen for Discord.
pub async fn hd_icon_data_url(
    client: &reqwest::Client,
    cache_dir: &Path,
    source: Source,
    game_id: &str,
    icon: &str,
) -> Option<String> {
    let path = hd_icon_path(cache_dir, source, game_id, icon)?;
    if let Some(url) = remembered(&path) {
        return url;
    }
    let bytes = match tokio_read(&path).await {
        Some(bytes) => Some(bytes),
        None => match icon_bytes(client, cache_dir, source, game_id, icon).await {
            Some(original) => {
                let started = Instant::now();
                let upscaled = tauri::async_runtime::spawn_blocking(move || match upscale_icon(&original, HD_ICON_SIZE) {
                    Some(upscaled) => (upscaled.png, Some(upscaled.how)),
                    // Large enough already, or a format that can't be decoded: shown as it is.
                    None => (original, None),
                })
                .await
                .ok();
                if let Some((bytes, Some(how))) = &upscaled {
                    eprintln!("achievement-shelf: enlarged icon {icon} for {source} game {game_id} {how} in {:?}", started.elapsed());
                    store(&path, bytes, &format!("enlarged icon {icon} for {source} game {game_id}"));
                }
                upscaled.map(|(bytes, _)| bytes)
            }
            None => None,
        },
    };
    let url = bytes.map(|bytes| data_url(&bytes));
    remember(path, &url);
    url
}

/// Where the game's banner is cached and the URLs to try, or `None` if there is none or the
/// values are unsafe. Steam banners come from the app id. `cover` is what the launcher's own
/// files name: for GOG the store's `horizontalCover` URL template, which holds a `{formatter}`
/// placeholder for the size; for Ubisoft the store background's URL. EA has none. Rockstar games
/// use their Steam store header.
fn locate_banner(cache_dir: &Path, source: Source, game_id: &str, cover: Option<&str>) -> Option<(PathBuf, Vec<String>)> {
    let banners = cache_dir.join("banners");
    let steam_header = |app_id: u32| {
        let urls = STEAM_BANNER_HOSTS.iter().map(|host| format!("{host}/{app_id}/header.jpg")).collect();
        (banners.join(format!("{app_id}.jpg")), urls)
    };
    match source {
        Source::Steam => Some(steam_header(game_id.parse().ok()?)),
        Source::Rockstar => Some(steam_header(rockstar::steam_app_id(game_id)?)),
        Source::Gog => {
            let (id, _) = cover?.strip_prefix(GOG_STORE_IMAGE_HOST)?.split_once("_{formatter}")?;
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
                return None;
            }
            let urls = GOG_BANNER_FORMATS.iter().map(|f| format!("{GOG_STORE_IMAGE_HOST}{id}{f}")).collect();
            Some((banners.join("gog").join(format!("{id}{}", GOG_BANNER_FORMATS[0])), urls))
        }
        Source::Ubisoft => {
            let cover = cover?;
            let file = cover.strip_prefix(ubisoft::ASSET_HOST)?;
            is_safe_image_name(file).then(|| (banners.join("ubisoft").join(file), vec![cover.to_string()]))
        }
        Source::Retro => {
            let cover = cover?;
            let file = cover.strip_prefix(retro::MEDIA_HOST)?.strip_prefix("Images/")?;
            is_safe_image_name(file).then(|| (banners.join("retro").join(file), vec![cover.to_string()]))
        }
        Source::Xbox => cover.filter(|c| xbox::is_image_url(c)).map(|c| hashed_image(&banners, "xbox", c)),
        Source::Epic => cover.filter(|c| epic::is_image_url(c)).map(|c| {
            let (path, original) = hashed_image(&banners, "epic", c);
            // Epic's image service resizes on request; its full store art is up to 2560 wide.
            let sized = if c.contains('?') { None } else { Some(format!("{c}?h=360&resize=1&w=640")) };
            (path, sized.into_iter().chain(original).collect())
        }),
        Source::Psn => cover.filter(|c| psn::is_image_url(c)).map(|c| hashed_image(&banners, "psn", c)),
        Source::Ea | Source::Rpcs3 | Source::Shadps4 | Source::Xenia | Source::Bbport => None,
    }
}

/// Returns the game's banner as a `data:` URL, or `None` if it has none or it cannot be downloaded.
pub async fn banner_data_url(
    client: &reqwest::Client,
    cache_dir: &Path,
    source: Source,
    game_id: &str,
    cover: Option<&str>,
) -> Option<String> {
    if emulators::Emulator::from_source(source).is_some() {
        return emulator_image(source, game_id, cover?).await;
    }
    let (path, urls) = locate_banner(cache_dir, source, game_id, cover)?;
    if let Some(url) = remembered(&path) {
        return url;
    }
    let url = load_banner(client, &path, &urls, source, game_id).await;
    remember(path, &url);
    url
}

async fn load_banner(client: &reqwest::Client, path: &Path, urls: &[String], source: Source, game_id: &str) -> Option<String> {
    let what = format!("banner for {source} game {game_id}");
    let steam = source == Source::Steam;
    if let Some(bytes) = tokio_read(path).await {
        // Earlier versions cached Steam's placeholder; those are looked up again.
        if !steam || !is_blank_image(bytes.clone()).await {
            return Some(data_url(&bytes));
        }
    }
    let mut bytes = download(client, urls).await;
    if steam {
        if let Some(found) = bytes.take() {
            bytes = (!is_blank_image(found.clone()).await).then_some(found);
        }
    }
    if bytes.is_none() && steam {
        // Newer games keep their header under a hashed path that only the store API knows.
        let app_id: u32 = game_id.parse().ok()?;
        if let Some(url) = steam::names::fetch_store_header(client, app_id).await {
            if is_steam_header_url(app_id, &url) {
                bytes = download(client, &[url]).await;
            }
        }
    }
    let Some(bytes) = bytes else {
        eprintln!("achievement-shelf: {what} not found");
        return None;
    };
    store(path, &bytes, &what);
    Some(data_url(&bytes))
}

/// Brightness spread (standard deviation, 0-255) below which an image counts as a blank fill.
/// Steam's placeholder measures about 1; the flattest real store headers are near 30.
const BLANK_STDDEV: f64 = 8.0;

/// Whether an image is a near-solid fill. For games whose header moved to a hashed path,
/// Steam answers the old `/{app_id}/header.jpg` with a plain grey placeholder, not a 404.
async fn is_blank_image(bytes: Vec<u8>) -> bool {
    tauri::async_runtime::spawn_blocking(move || is_blank(&bytes)).await.unwrap_or(false)
}

fn is_blank(bytes: &[u8]) -> bool {
    let Ok(image) = image::load_from_memory(bytes) else { return false };
    let luma = image.to_luma8();
    if luma.is_empty() {
        return true;
    }
    let n = luma.len() as f64;
    let mean = luma.iter().map(|&p| f64::from(p)).sum::<f64>() / n;
    let variance = luma.iter().map(|&p| (f64::from(p) - mean).powi(2)).sum::<f64>() / n;
    variance.sqrt() < BLANK_STDDEV
}

/// Whether a header URL from the store API points at that app's images on a Steam image host.
fn is_steam_header_url(app_id: u32, url: &str) -> bool {
    STEAM_BANNER_HOSTS.iter().any(|host| url.starts_with(&format!("{host}/{app_id}/")))
}

/// Reads `path` from the disk cache, or downloads it from the first of `urls` that works and
/// caches it. With `square`, a download is first cut to a centred square that many pixels wide.
/// `what` names the image in log messages.
async fn cached_bytes(client: &reqwest::Client, path: &Path, urls: &[String], square: Option<u32>, what: &str) -> Option<Vec<u8>> {
    if let Some(bytes) = tokio_read(path).await {
        return Some(bytes);
    }
    let Some(bytes) = download(client, urls).await else {
        eprintln!("achievement-shelf: {what} not found");
        return None;
    };
    let bytes = match square {
        Some(size) => tauri::async_runtime::spawn_blocking(move || square_thumbnail(&bytes, size).unwrap_or(bytes)).await.ok()?,
        None => bytes,
    };
    store(path, &bytes, what);
    Some(bytes)
}

/// [`cached_bytes`] as a `data:` URL.
async fn cached_data_url(client: &reqwest::Client, path: &Path, urls: &[String], square: Option<u32>, what: &str) -> Option<String> {
    cached_bytes(client, path, urls, square, what).await.map(|bytes| data_url(&bytes))
}

/// The centre square of an image, scaled to `size` pixels wide, as a PNG. `None` if it can't
/// be decoded.
fn square_thumbnail(bytes: &[u8], size: u32) -> Option<Vec<u8>> {
    let image = image::load_from_memory(bytes).ok()?;
    let side = image.width().min(image.height());
    let (x, y) = ((image.width() - side) / 2, (image.height() - side) / 2);
    let mut square = image.crop_imm(x, y, side, side);
    if side > size {
        // Averages pixels in one pass; a fraction of the cost of a Lanczos resize at this ratio.
        square = square.thumbnail_exact(size, size);
    }
    let mut png = std::io::Cursor::new(Vec::new());
    square.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

/// An icon [`upscale_icon`] enlarged.
struct Upscaled {
    png: Vec<u8>,
    /// How, for the log: the sizes and the method.
    how: String,
}

/// An icon whose longer side is under `size` pixels, enlarged so that side is `size`, as a PNG.
/// `None` if it is large enough already or can't be decoded. Icons of up to half the size go
/// through the neural upscaler ([`upscale::enlarge`]), which draws sharp edges where a resize
/// filter only blurs; the few closer to `size` need little enlarging, so Lanczos3 does.
fn upscale_icon(bytes: &[u8], size: u32) -> Option<Upscaled> {
    let image = image::load_from_memory(bytes).ok()?;
    let (width, height) = (image.width(), image.height());
    let longer = width.max(height);
    if width == 0 || height == 0 || longer >= size {
        return None;
    }
    let scale = |side: u32| ((u64::from(side) * u64::from(size) / u64::from(longer)) as u32).max(1);
    let (target_width, target_height) = (scale(width), scale(height));
    let lanczos = image::imageops::FilterType::Lanczos3;
    let ai = longer <= size / 2;
    let enlarged = if ai {
        let rgb = upscale::enlarge(&image.to_rgb8());
        let rgba = image.to_rgba8();
        let enlarged = if rgba.pixels().all(|p| p[3] == u8::MAX) {
            image::DynamicImage::ImageRgb8(rgb)
        } else {
            // The network only draws colour; transparency is enlarged with a filter.
            let alpha = image::imageops::resize(&rgba, rgb.width(), rgb.height(), lanczos);
            image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(rgb.width(), rgb.height(), |x, y| {
                let [r, g, b] = rgb.get_pixel(x, y).0;
                image::Rgba([r, g, b, alpha.get_pixel(x, y)[3]])
            }))
        };
        if (enlarged.width(), enlarged.height()) == (target_width, target_height) {
            enlarged
        } else {
            enlarged.resize_exact(target_width, target_height, lanczos)
        }
    } else {
        image.resize_exact(target_width, target_height, lanczos)
    };
    let mut png = std::io::Cursor::new(Vec::new());
    enlarged.write_to(&mut png, image::ImageFormat::Png).ok()?;
    let method = if ai { "AI upscaler" } else { "Lanczos3" };
    let how = format!("from {width}x{height} to {target_width}x{target_height} with {method}");
    Some(Upscaled { png: png.into_inner(), how })
}

/// Writes a downloaded image to the disk cache; failures are logged, not fatal.
fn store(path: &Path, bytes: &[u8], what: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(e) = std::fs::write(path, bytes) {
        eprintln!("achievement-shelf: could not cache {what} at {}: {e}", path.display());
    }
}

/// Encodes an image as a `data:` URL, typed by its contents: a fallback URL may have
/// served a different format than the cache file's extension names.
pub fn data_url(bytes: &[u8]) -> String {
    let mime = if bytes.starts_with(b"\x89PNG") {
        "image/png"
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "image/jpeg"
    };
    format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

/*
 * Store art: the large pictures on a game's Steam store page (its library hero, page background
 * and screenshots), offered as the backdrop of a game shelf's exported picture. Only Steam's
 * store has them by app id; Rockstar games use their Steam copy's. Other launchers' games use
 * their banner instead.
 */

/// How long a game's list of store art is kept before the store is asked again.
const STORE_ART_TTL_SECS: u64 = 7 * 24 * 60 * 60;
/// The most screenshots offered.
const MAX_SCREENSHOTS: usize = 12;

/// One picture from a game's store page.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreArt {
    /// "hero", "background" or "screenshot".
    pub kind: String,
    pub url: String,
    /// A smaller copy to show while choosing; the same as `url` when there is none.
    pub thumb: String,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedStoreArt {
    fetched_at: u64,
    art: Vec<StoreArt>,
}

/// The Steam app whose store page has the game's art.
fn store_app_id(source: Source, game_id: &str) -> Option<u32> {
    match source {
        Source::Steam => game_id.parse().ok(),
        Source::Rockstar => rockstar::steam_app_id(game_id),
        _ => None,
    }
}

/// The app a store art URL belongs to, when it is one: an image under an app's folder on a
/// Steam image host, as the store API names them.
fn store_art_app(url: &str) -> Option<u32> {
    let rest = STEAM_BANNER_HOSTS.iter().find_map(|host| url.strip_prefix(host)?.strip_prefix('/'))?;
    let (app, path) = rest.split_once('/')?;
    let safe = |c: char| c.is_ascii_alphanumeric() || "._-/?=&".contains(c);
    (!path.is_empty() && !path.contains("..") && path.chars().all(safe)).then(|| app.parse().ok()).flatten()
}

/// Whether `url` is a picture from a Steam store page, safe to download.
pub fn is_store_art_url(url: &str) -> bool {
    store_art_app(url).is_some()
}

/// The store art in an `appdetails` answer for `app_id`, best first, keeping only pictures of
/// that app on Steam's image hosts.
fn parse_store_art(app_id: u32, body: &serde_json::Value) -> Vec<StoreArt> {
    let data = &body[app_id.to_string()]["data"];
    let art = |kind: &str, url: &str, thumb: &str| StoreArt { kind: kind.into(), url: url.into(), thumb: thumb.into() };
    let hero = format!("{}/{app_id}/library_hero.jpg", STEAM_BANNER_HOSTS[0]);
    let mut found = vec![art("hero", &hero, &hero)];
    if let Some(background) = data["background_raw"].as_str() {
        found.push(art("background", background, background));
    }
    if let Some(shots) = data["screenshots"].as_array() {
        for shot in shots.iter().take(MAX_SCREENSHOTS) {
            if let Some(full) = shot["path_full"].as_str() {
                found.push(art("screenshot", full, shot["path_thumbnail"].as_str().unwrap_or(full)));
            }
        }
    }
    found.retain(|a| store_art_app(&a.url) == Some(app_id) && store_art_app(&a.thumb) == Some(app_id));
    found
}

/// The pictures on the game's Steam store page, or none for a game that has no Steam copy.
/// Looked up on the public store API (only the app id is sent) and kept for a week.
pub async fn store_art(client: &reqwest::Client, cache_dir: &Path, source: Source, game_id: &str) -> Vec<StoreArt> {
    let Some(app_id) = store_app_id(source, game_id) else { return Vec::new() };
    let path = cache_dir.join("store-art").join(format!("{app_id}.json"));
    let cached: CachedStoreArt = crate::store::load(&path);
    let now = crate::rarity::now();
    if !cached.art.is_empty() && now.saturating_sub(cached.fetched_at) < STORE_ART_TTL_SECS {
        return cached.art;
    }
    let url = format!("https://store.steampowered.com/api/appdetails?appids={app_id}");
    let body: Option<serde_json::Value> = async { client.get(url).send().await.ok()?.json().await.ok() }.await;
    let Some(body) = body else {
        eprintln!("achievement-shelf: store art for Steam app {app_id} not found");
        return cached.art;
    };
    let art = parse_store_art(app_id, &body);
    crate::store::save(&path, &CachedStoreArt { fetched_at: now, art: art.clone() });
    art
}

/// A store art picture as a `data:` URL, downloaded once and then kept in the cache.
pub async fn store_image(client: &reqwest::Client, cache_dir: &Path, url: &str) -> Option<String> {
    if !is_store_art_url(url) {
        return None;
    }
    let (path, urls) = hashed_image(&cache_dir.join("store-art"), "images", url);
    if let Some(found) = remembered(&path) {
        return found;
    }
    let found = cached_data_url(client, &path, &urls, None, &format!("store art {url}")).await;
    remember(path, &found);
    found
}

async fn download(client: &reqwest::Client, urls: &[String]) -> Option<Vec<u8>> {
    for url in urls {
        let Ok(response) = client.get(url).send().await else { continue };
        if let Ok(response) = response.error_for_status() {
            if let Ok(bytes) = response.bytes().await {
                return Some(bytes.to_vec());
            }
        }
    }
    None
}

async fn tokio_read(path: &Path) -> Option<Vec<u8>> {
    let path = path.to_path_buf();
    tauri::async_runtime::spawn_blocking(move || std::fs::read(path).ok())
        .await
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_fn(width, height, |x, y| image::Rgba([(x * 4) as u8, (y * 4) as u8, 128, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn enlarges_only_small_icons() {
        let size = |bytes: Upscaled| {
            let image = image::load_from_memory(&bytes.png).unwrap();
            (image.width(), image.height())
        };
        assert_eq!(upscale_icon(&png(64, 64), 256).map(size), Some((256, 256)));
        assert_eq!(upscale_icon(&png(64, 32), 256).map(size), Some((256, 128)));
        assert_eq!(upscale_icon(&png(200, 200), 256).map(size), Some((256, 256)));
        assert!(upscale_icon(&png(256, 256), 256).is_none());
        assert!(upscale_icon(&png(300, 100), 256).is_none());
        assert!(upscale_icon(b"not an image", 256).is_none());
    }

    #[test]
    fn gives_public_icon_urls() {
        assert_eq!(
            icon_url(Source::Steam, "1061090", "abc.jpg").as_deref(),
            Some(format!("{}/1061090/abc.jpg", STEAM_CDNS[0]).as_str())
        );
        let gog = "https://images.gog.com/abc_gac_60.jpg";
        assert_eq!(icon_url(Source::Gog, "gog_1", gog).as_deref(), Some(gog));
        assert!(icon_url(Source::Gog, "gog_1", "https://evil.example/abc.jpg").is_none());
        assert!(icon_url(Source::Ubisoft, "1", "abc.png").is_none());
    }

    #[test]
    fn refuses_unsafe_icon_locations() {
        let cache = Path::new("cache");
        assert!(locate(cache, Source::Steam, "1061090", "abc.jpg").is_some());
        assert!(locate(cache, Source::Steam, "1061090", "../x.jpg").is_none());
        assert!(locate(cache, Source::Steam, "../1", "abc.jpg").is_none());

        let (path, urls) = locate(cache, Source::Gog, "gog_1", "https://images.gog.com/abc_gac_60.jpg").unwrap();
        assert_eq!(path, cache.join("icons").join("gog").join("abc.webp"));
        assert_eq!(urls, ["https://images.gog.com/abc.webp", "https://images.gog.com/abc_gac_60.jpg"]);
        assert!(locate(cache, Source::Gog, "gog_1", "https://evil.example/abc.jpg").is_none());
        assert!(locate(cache, Source::Gog, "gog_1", "https://images.gog.com/../abc.jpg").is_none());
        assert!(locate(cache, Source::Gog, "gog_1", "https://images.gog.com/a/b.jpg").is_none());

        let ea = "https://achievements.gameservices.ea.com/achievements/icons/51789_196354_50844-1-208.png";
        let (path, urls) = locate(cache, Source::Ea, "196354", ea).unwrap();
        assert_eq!(path, cache.join("icons").join("ea").join("51789_196354_50844-1-208.png"));
        assert_eq!(urls, [ea]);
        assert!(locate(cache, Source::Ea, "1", "https://evil.example/achievements/icons/a.png").is_none());
        assert!(locate(cache, Source::Ea, "1", "https://achievements.gameservices.ea.com/achievements/icons/../a.png").is_none());
        assert!(locate(cache, Source::Ubisoft, "1", "1.png").is_none(), "read from the archive instead");

        let badge = "https://media.retroachievements.org/Badge/250336.png";
        let (path, urls) = locate(cache, Source::Retro, "1", badge).unwrap();
        assert_eq!(path, cache.join("icons").join("retro").join("250336.png"));
        assert_eq!(urls, [badge]);
        assert!(locate(cache, Source::Retro, "1", "https://media.retroachievements.org/Images/1.png").is_none());
        assert!(locate(cache, Source::Retro, "1", "https://evil.example/Badge/1.png").is_none());
    }

    #[test]
    fn cuts_wide_art_to_a_small_centred_square() {
        // 40x20: red down the sides, green in the middle 20x20.
        let wide = image::RgbImage::from_fn(40, 20, |x, _| if (10..30).contains(&x) { image::Rgb([0, 255, 0]) } else { image::Rgb([255, 0, 0]) });
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(wide).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let thumb = image::load_from_memory(&square_thumbnail(png.get_ref(), 8).unwrap()).unwrap().to_rgb8();
        assert_eq!(thumb.dimensions(), (8, 8));
        assert!(thumb.pixels().all(|p| p[1] > 200 && p[0] < 50), "only the green centre is kept");
        assert!(square_thumbnail(b"not an image", 8).is_none());
    }

    #[test]
    fn spots_blank_placeholders() {
        let jpeg = |image: image::RgbImage| {
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(image).write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
            out.into_inner()
        };
        // Steam's placeholder: flat grey with a faint dot texture.
        let grey = jpeg(image::RgbImage::from_fn(46, 21, |x, y| {
            let v = if (x + y) % 2 == 0 { 76 } else { 78 };
            image::Rgb([v, v, v])
        }));
        assert!(is_blank(&grey));
        let art = jpeg(image::RgbImage::from_fn(46, 21, |x, _| image::Rgb([(x * 5) as u8, 40, 200 - (x * 4) as u8])));
        assert!(!is_blank(&art));
        assert!(!is_blank(b"not an image"), "undecodable images are left to the webview");
    }

    #[test]
    fn keeps_only_the_apps_own_store_art() {
        let shot = "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1174180/ss_66b5.1920x1080.jpg?t=1";
        let thumb = "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1174180/ss_66b5.600x338.jpg?t=1";
        let body = serde_json::json!({ "1174180": { "data": {
            "background_raw": "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1174180/page_bg_raw.jpg?t=1",
            "screenshots": [
                { "path_full": shot, "path_thumbnail": thumb },
                { "path_full": "https://evil.example/store_item_assets/steam/apps/1174180/a.jpg" },
                { "path_full": "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/a.jpg" },
                { "path_full": "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1174180/../x.jpg" },
            ],
        } } });
        let art = parse_store_art(1174180, &body);
        let kinds: Vec<&str> = art.iter().map(|a| a.kind.as_str()).collect();
        assert_eq!(kinds, ["hero", "background", "screenshot"]);
        assert_eq!(art[2], StoreArt { kind: "screenshot".into(), url: shot.into(), thumb: thumb.into() });
        assert!(art[0].url.ends_with("/1174180/library_hero.jpg"));
        assert!(is_store_art_url(shot));
        assert!(!is_store_art_url("https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/x/a.jpg"));
        assert!(!is_store_art_url("https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1174180/"));
        assert_eq!(store_app_id(Source::Rockstar, "rdr2"), Some(1174180));
        assert_eq!(store_app_id(Source::Gog, "1"), None);
    }

    #[test]
    fn refuses_unsafe_banner_locations() {
        let cache = Path::new("cache");
        let (path, urls) = locate_banner(cache, Source::Steam, "1061090", None).unwrap();
        assert_eq!(path, cache.join("banners").join("1061090.jpg"));
        assert_eq!(urls[0], "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1061090/header.jpg");
        assert!(locate_banner(cache, Source::Steam, "../1", None).is_none());

        let hashed = "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/3527290/31bac6b2/header.jpg?t=1";
        assert!(is_steam_header_url(3527290, hashed));
        assert!(!is_steam_header_url(1061090, hashed), "another app's header");
        assert!(!is_steam_header_url(3527290, "https://evil.example/store_item_assets/steam/apps/3527290/header.jpg"));

        let cover = "https://images.gog-statics.com/5a51d9_{formatter}.png";
        let (path, urls) = locate_banner(cache, Source::Gog, "gog_1", Some(cover)).unwrap();
        assert_eq!(path, cache.join("banners").join("gog").join("5a51d9_ggvgm_2x.jpg"));
        assert_eq!(
            urls,
            [
                "https://images.gog-statics.com/5a51d9_ggvgm_2x.jpg",
                "https://images.gog-statics.com/5a51d9_product_tile_extended_432x243.jpg",
            ]
        );
        assert!(locate_banner(cache, Source::Gog, "gog_1", None).is_none());
        let ubi = "https://static3.cdn.ubi.com/orbit/uplay_launcher_3_0/assets/ab12-cd.jpg";
        let (path, urls) = locate_banner(cache, Source::Ubisoft, "635", Some(ubi)).unwrap();
        assert_eq!(path, cache.join("banners").join("ubisoft").join("ab12-cd.jpg"));
        assert_eq!(urls, [ubi]);
        assert!(locate_banner(cache, Source::Ubisoft, "635", Some("https://evil.example/ab.jpg")).is_none());
        assert!(locate_banner(cache, Source::Ubisoft, "635", None).is_none());
        assert!(locate_banner(cache, Source::Ea, "1", Some(ubi)).is_none());
        let (path, urls) = locate_banner(cache, Source::Rockstar, "rdr2", None).unwrap();
        assert_eq!(path, cache.join("banners").join("1174180.jpg"), "shared with the Steam copy");
        assert!(urls[0].ends_with("/1174180/header.jpg"));
        assert!(locate_banner(cache, Source::Rockstar, "unknown", None).is_none());
        let shot = "https://media.retroachievements.org/Images/085573.png";
        let (path, _) = locate_banner(cache, Source::Retro, "1", Some(shot)).unwrap();
        assert_eq!(path, cache.join("banners").join("retro").join("085573.png"));
        assert!(locate_banner(cache, Source::Retro, "1", Some("https://media.retroachievements.org/Badge/1.png")).is_none());
        assert!(locate_banner(cache, Source::Gog, "gog_1", Some("https://evil.example/5a51d9_{formatter}.png")).is_none());
        assert!(locate_banner(cache, Source::Gog, "gog_1", Some("https://images.gog-statics.com/../x_{formatter}.png")).is_none());
        assert!(locate_banner(cache, Source::Gog, "gog_1", Some("https://images.gog-statics.com/5a51d9.png")).is_none());
    }
}
