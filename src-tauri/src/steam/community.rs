//! Posting pictures of the shelf to the user's Steam profile, as artwork for its Artwork
//! Showcase. Each post is a set of one or more pictures, which replaces the set posted before.
//! Steam has no API for this, so it goes through Steam Community's own artwork upload form, from
//! inside a window of the app signed in to Steam Community. The form's fields are read
//! from the live page rather than written out here, so a change to them on Steam's side is less
//! likely to break the upload. Afterwards the window opens Steam's showcase settings, where the
//! user picks the new artwork; the app never changes the profile itself.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::{store, webpage};

const LABEL: &str = "steam-community";
const HOST: &str = "steamcommunity.com";
/// Steam Community's form for uploading artwork (app 767, file type 3).
const UPLOAD_URL: &str = "https://steamcommunity.com/sharedfiles/edititem/767/3/";
const UPLOAD_PATH: &str = "/sharedfiles/edititem/";
const SHOWCASE_URL: &str = "https://steamcommunity.com/my/edit/showcases";
/// Steam Community's sign-in cookie.
const SESSION_COOKIE: &str = "steamLoginSecure";
/// The Steam Community window's own browser profile, so its cookies stay apart.
const WEBVIEW_DIR: &str = "steam-webview";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const PAGE_TIMEOUT: Duration = Duration::from_secs(60);
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);
/// How often the window's page is checked while waiting on it.
const POLL: Duration = Duration::from_millis(150);
/// Steam takes artwork up to 5 MB; the picture is made smaller until it fits under this.
pub const MAX_BYTES: usize = 4_500_000;
/// The image is handed to the page in pieces of this many base64 characters.
const CHUNK: usize = 512 * 1024;
const TITLE: &str = "Achievement Shelf";
/// The shelf pictures posted to Steam, so the next post can delete them.
const POSTED_FILE: &str = "steam-artwork.json";

/// Whether a post is under way, so a second click doesn't upload the picture twice.
static POSTING: AtomicBool = AtomicBool::new(false);

fn webview_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(WEBVIEW_DIR)
}

/// The picture as it is uploaded.
struct Picture {
    bytes: Vec<u8>,
    title: String,
    width: u32,
    height: u32,
    mime: &'static str,
    file_name: &'static str,
}

/// `png` as a picture Steam takes: as it is when small enough, otherwise as a JPEG, made smaller
/// until it fits. An animated GIF goes as it is, made to fit when it was drawn (`animate_export`).
fn fit(png: Vec<u8>, title: String) -> Result<Picture, String> {
    if let Some((width, height)) = crate::animated::gif_size(&png) {
        if png.len() > MAX_BYTES {
            return Err("The animated shelf is too large to post.".into());
        }
        return Ok(Picture { bytes: png, title, width, height, mime: "image/gif", file_name: "achievement-shelf.gif" });
    }
    let image = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
        .map_err(|e| format!("The shelf picture couldn't be read: {e}"))?;
    let (width, height) = (image.width(), image.height());
    if png.len() <= MAX_BYTES {
        return Ok(Picture { bytes: png, title, width, height, mime: "image/png", file_name: "achievement-shelf.png" });
    }
    // JPEG has no transparency; the picture is drawn on an opaque background anyway.
    let mut image = image::DynamicImage::ImageRgb8(image.to_rgb8());
    loop {
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Jpeg)
            .map_err(|e| format!("The shelf picture couldn't be made smaller: {e}"))?;
        if bytes.len() <= MAX_BYTES || image.width() < 400 {
            return Ok(Picture {
                bytes,
                title,
                width: image.width(),
                height: image.height(),
                mime: "image/jpeg",
                file_name: "achievement-shelf.jpg",
            });
        }
        let (w, h) = (image.width() * 4 / 5, image.height() * 4 / 5);
        image = image.resize(w, h, image::imageops::FilterType::Lanczos3);
    }
}

/// Where the window's page is: host, path, ready state, whether it shows the upload form, and
/// whether it is a page the window was sent away from ([`go_to_upload_form`]) and not left yet.
struct Place {
    host: String,
    path: String,
    ready: bool,
    has_form: bool,
    leaving: bool,
}

fn place(window: &WebviewWindow) -> Place {
    let state = webpage::eval(
        window,
        "[location.hostname, location.pathname, document.readyState, \
         !!document.querySelector('form input[type=file]'), !!window.__shelfLeaving].join('|')",
    )
    .unwrap_or_default();
    let mut parts = state.as_str().unwrap_or_default().splitn(5, '|');
    let mut next = || parts.next().unwrap_or_default().to_string();
    let (host, path, ready, has_form, leaving) = (next(), next(), next(), next(), next());
    Place { host, path, ready: ready == "complete", has_form: has_form == "true", leaving: leaving == "true" }
}

impl Place {
    fn on_upload_form(&self) -> bool {
        self.ready && !self.leaving && self.host == HOST && self.path.starts_with(UPLOAD_PATH) && self.has_form
    }
}

/// Sends the window to the upload form. The page it leaves is marked first, so it is never
/// taken for the form while the new one loads.
fn go_to_upload_form(window: &WebviewWindow) -> Result<(), String> {
    let _ = webpage::eval(window, "window.__shelfLeaving=true");
    window.navigate(UPLOAD_URL.parse().map_err(|e| format!("{e}"))?).map_err(|e| e.to_string())
}

/// Whether the window has a Steam Community session. Not on the main thread: reading cookies
/// there deadlocks on Windows.
fn signed_in(window: &WebviewWindow) -> bool {
    let Ok(url) = UPLOAD_URL.parse() else { return false };
    window.cookies_for_url(url).is_ok_and(|cookies| cookies.iter().any(|c| c.name() == SESSION_COOKIE))
}

/// The Steam Community window, opened hidden on the upload form when it isn't open yet. Built
/// here rather than inside a blocking task, because building a webview there deadlocks WebView2.
fn community_window(app: &AppHandle, data_dir: &Path) -> Result<WebviewWindow, String> {
    if let Some(window) = app.get_webview_window(LABEL) {
        return Ok(window);
    }
    WebviewWindowBuilder::new(app, LABEL, WebviewUrl::External(UPLOAD_URL.parse().map_err(|e| format!("{e}"))?))
        .title("Sign in to Steam - Achievement Shelf")
        .inner_size(1000.0, 800.0)
        .center()
        .visible(false)
        .skip_taskbar(true)
        .data_directory(webview_dir(data_dir))
        .build()
        .map_err(|e| format!("Couldn't open Steam Community: {e}"))
}

fn show(window: &WebviewWindow) {
    let _ = window.set_skip_taskbar(false);
    let _ = window.show();
    let _ = window.set_focus();
}

/// Waits until the window shows a fresh upload form, showing it for the user to sign in when
/// Steam asks them to. `loading` when the window is already on its way to the form, just opened.
fn reach_upload_form(app: &AppHandle, window: &WebviewWindow, loading: bool) -> Result<(), String> {
    if !loading {
        let _ = go_to_upload_form(window);
    }
    let started = Instant::now();
    let mut shown = false;
    let mut last_navigation = Instant::now();
    loop {
        if app.get_webview_window(LABEL).is_none() {
            return Err(if shown { "Sign-in was cancelled.".into() } else { "The Steam Community window closed.".into() });
        }
        let here = place(window);
        if here.on_upload_form() {
            if shown {
                let _ = window.hide();
                let _ = window.set_skip_taskbar(true);
            }
            return Ok(());
        }
        if here.ready && !shown && started.elapsed() > Duration::from_secs(3) {
            // Not on the form once loaded: Steam wants the user to sign in.
            let _ = window.set_title("Sign in to Steam - Achievement Shelf");
            show(window);
            shown = true;
        }
        // Signed in, but Steam didn't take the page back to the form: go there again.
        if here.ready
            && !here.path.starts_with(UPLOAD_PATH)
            && last_navigation.elapsed() > Duration::from_secs(5)
            && signed_in(window)
        {
            let _ = go_to_upload_form(window);
            last_navigation = Instant::now();
        }
        let limit = if shown { SIGN_IN_TIMEOUT } else { PAGE_TIMEOUT };
        if started.elapsed() > limit {
            return Err(if shown { "Sign-in timed out.".into() } else { "Steam Community didn't load.".into() });
        }
        std::thread::sleep(POLL);
    }
}

/// Runs `js`, a function body that may throw, in `window`, and returns what it returns. A thrown
/// error comes back as `Err` with its message, prefixed with `step`, so a failure says where.
fn run_step(window: &WebviewWindow, step: &str, js: &str) -> Result<Value, String> {
    let out = webpage::eval(
        window,
        &format!("(function(){{try{{return {{ok:true,value:(function(){{{js}}})()}};}}catch(e){{return {{ok:false,error:String(e&&e.stack||e)}};}}}})()"),
    )?;
    if out["ok"].as_bool() == Some(true) {
        return Ok(out["value"].clone());
    }
    let error = out["error"].as_str().unwrap_or("the page didn't answer");
    eprintln!("achievement-shelf: Steam: {step} failed: {error}");
    Err(format!("Couldn't {step}: {}", error.lines().next().unwrap_or(error)))
}

/// Uploads `picture` through the form on the window's page and returns the new artwork's page.
/// The form is filled in and sent as the user would send it, as a page load rather than a
/// request from the page, so it goes wherever and however Steam's form sends it.
fn upload(window: &WebviewWindow, picture: &Picture) -> Result<String, String> {
    use base64::Engine;
    let encoded = base64::engine::general_purpose::STANDARD.encode(&picture.bytes);
    // Handed over in pieces, so no one script is many megabytes long. Every value goes in as a
    // JSON literal, so nothing in it can break out of the script.
    run_step(window, "start the upload", "window.__shelfUpload=[];return true;")?;
    for piece in encoded.as_bytes().chunks(CHUNK) {
        let piece = serde_json::to_string(std::str::from_utf8(piece).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        run_step(window, "hand the picture to Steam's page", &format!("window.__shelfUpload.push({piece});return true;"))?;
    }
    let json = |v: &str| serde_json::to_string(v).map_err(|e| e.to_string());
    let (mime, file_name, title) = (json(picture.mime)?, json(picture.file_name)?, json(&picture.title)?);
    let (width, height) = (picture.width, picture.height);

    // Puts the picture in the form's file box, as choosing it would, so the page's own script
    // sees it too.
    run_step(
        window,
        "put the picture in Steam's form",
        &format!(
            "var input=document.querySelector('form input[type=file]');\
             if(!input)throw new Error('the upload form has no file box');\
             var binary=atob(window.__shelfUpload.join(''));delete window.__shelfUpload;\
             var bytes=new Uint8Array(binary.length);\
             for(var i=0;i<binary.length;i++)bytes[i]=binary.charCodeAt(i);\
             var files=new DataTransfer();\
             files.items.add(new File([bytes],{file_name},{{type:{mime}}}));\
             input.files=files.files;\
             input.dispatchEvent(new Event('change',{{bubbles:true}}));\
             return true;"
        ),
    )?;
    // Lets the page's script read the picture's size before the fields are filled in over it.
    std::thread::sleep(Duration::from_secs(1));
    run_step(
        window,
        "send Steam's form",
        &format!(
            "var form=document.querySelector('form input[type=file]').form;\
             if(!form)throw new Error('the file box is outside a form');\
             var set=function(name,value){{\
               var c=form.elements.namedItem(name);if(!c)return;\
               if(c.type==='checkbox'){{c.checked=true;}}else{{c.value=value;}}\
             }};\
             set('title',{title});\
             set('image_width','{width}');\
             set('image_height','{height}');\
             set('visibility','0');\
             set('agree_terms','on');\
             window.__shelfSent=true;\
             form.setAttribute('target','_self');\
             HTMLFormElement.prototype.submit.call(form);\
             return true;"
        ),
    )?;

    // Waits for the page Steam goes to: the new artwork's page, or the form again with an error.
    let Some(page) = next_page(window, UPLOAD_TIMEOUT) else {
        return Err("Steam didn't answer the upload in time.".into());
    };
    if artwork_id(&page.url).is_some() {
        return Ok(page.url);
    }
    eprintln!("achievement-shelf: Steam: the upload ended at {} ({})", page.path, page.error);
    Err(if page.error.is_empty() {
        "Steam didn't accept the picture.".into()
    } else {
        format!("Steam didn't accept the picture: {}", page.error)
    })
}

/// A page the window went to, as [`next_page`] found it.
struct Page {
    url: String,
    path: String,
    /// The error Steam shows on it, if any.
    error: String,
}

/// Waits up to `timeout` for the page the window goes to after `window.__shelfSent` was set on
/// the page it was on, and returns where it ended up.
fn next_page(window: &WebviewWindow, timeout: Duration) -> Option<Page> {
    let started = Instant::now();
    while started.elapsed() < timeout {
        std::thread::sleep(POLL);
        let Ok(state) = webpage::eval(
            window,
            "(function(){if(window.__shelfSent||document.readyState!=='complete')return null;\
               var shown=document.querySelector('#message h3, #message, .error_ctn, .profile_fatalerror_message, .error, .formRowFields .error');\
               return {url:location.href,path:location.pathname,error:shown?shown.textContent.replace(/\\s+/g,' ').trim():''};})()",
        ) else {
            continue;
        };
        if state.is_null() {
            continue;
        }
        let text = |key: &str| state[key].as_str().unwrap_or_default().to_string();
        return Some(Page { url: text("url"), path: text("path"), error: text("error") });
    }
    None
}

/// The artwork id in the address of an artwork's page, such as
/// `https://steamcommunity.com/sharedfiles/filedetails/?id=123`.
fn artwork_id(url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;
    if url.host_str() != Some(HOST) || !url.path().starts_with("/sharedfiles/filedetails") {
        return None;
    }
    let id = url.query_pairs().find(|(key, _)| key == "id")?.1.into_owned();
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

/// The shelf pictures the app has posted and not yet deleted, by artwork id, oldest first.
#[derive(Default, serde::Deserialize, serde::Serialize)]
struct Posted {
    ids: Vec<String>,
}

fn posted_path(data_dir: &Path) -> PathBuf {
    data_dir.join(POSTED_FILE)
}

/// What became of deleting a posted picture.
enum Deleted {
    /// Deleted, or already gone.
    Gone,
    /// Still there; tried again after the next post.
    Kept,
}

/// Deletes the artwork `id`, one the app posted itself, through the delete form on its page,
/// as its Delete button does.
fn delete_artwork(window: &WebviewWindow, id: &str) -> Result<Deleted, String> {
    // `id` is all digits (see `artwork_id`), so it is safe in the address and the script.
    run_step(window, "open the old picture", "window.__shelfSent=true;return true;")?;
    let page: reqwest::Url = format!("https://{HOST}/sharedfiles/filedetails/?id={id}").parse().map_err(|e| format!("{e}"))?;
    window.navigate(page).map_err(|e| e.to_string())?;
    let opened = next_page(window, PAGE_TIMEOUT).ok_or("the old picture's page didn't load")?;
    if artwork_id(&opened.url).as_deref() != Some(id) || !opened.error.is_empty() {
        // Steam shows an error in place of an item that no longer exists, as when the user
        // deleted it themselves.
        return Ok(Deleted::Gone);
    }
    run_step(
        window,
        "delete the old picture",
        &format!(
            "var form=document.querySelector('form[action*=\"/sharedfiles/delete\"]');\
             if(!form){{\
               var session=window.g_sessionID||(document.cookie.match(/(?:^|; )sessionid=([^;]+)/)||[])[1];\
               if(!session)throw new Error('the page has no session');\
               form=document.createElement('form');\
               form.method='POST';\
               form.action='/sharedfiles/delete';\
               [['sessionid',session],['id','{id}'],['appid','767']].forEach(function(f){{\
                 var input=document.createElement('input');input.type='hidden';input.name=f[0];input.value=f[1];form.append(input);\
               }});\
               document.body.append(form);\
             }}\
             window.__shelfSent=true;\
             form.setAttribute('target','_self');\
             HTMLFormElement.prototype.submit.call(form);\
             return true;"
        ),
    )?;
    let after = next_page(window, PAGE_TIMEOUT).ok_or("Steam didn't answer deleting the old picture")?;
    // Once deleted, Steam leaves the item's page for the user's artwork list.
    if artwork_id(&after.url).as_deref() == Some(id) {
        eprintln!("achievement-shelf: Steam: artwork {id} is still there after deleting it ({})", after.error);
        return Ok(Deleted::Kept);
    }
    Ok(Deleted::Gone)
}

/// Deletes the artworks `ids`, ones the app posted itself, all at once: each by a request from
/// the window's page (a Steam Community one) carrying what the delete form sends. Returns the
/// ones that are gone; any other is left to [`delete_artwork`], which goes through its page.
fn delete_by_request(window: &WebviewWindow, ids: &[String]) -> Vec<String> {
    // Every id is all digits (see `artwork_id`), so it is safe in the script. The answer is the
    // address the request ended at, which, once deleted, is no longer the item's page.
    let requests: Vec<String> = ids
        .iter()
        .map(|id| {
            format!(
                "fetch('/sharedfiles/delete',{{method:'POST',credentials:'same-origin',body:new URLSearchParams({{\
                   sessionid:window.g_sessionID||decodeURIComponent((document.cookie.match(/(?:^|; )sessionid=([^;]+)/)||[])[1]||''),\
                   id:'{id}',appid:'767'}})}})\
                 .then(function(r){{return new Response(r.url,{{status:r.ok?200:500}});}})"
            )
        })
        .collect();
    let requests: Vec<&str> = requests.iter().map(String::as_str).collect();
    let answers = match webpage::fetch_all(window, &requests, PAGE_TIMEOUT) {
        Ok(answers) => answers,
        Err(e) => {
            eprintln!("achievement-shelf: Steam: couldn't delete the old pictures at once: {e}");
            return Vec::new();
        }
    };
    ids.iter()
        .zip(answers)
        .filter(|(id, answer)| {
            let ended_at = reqwest::Url::parse(&answer.body).ok();
            answer.status == 200
                && ended_at.is_some_and(|url| url.host_str() == Some(HOST) && !url.path().starts_with("/sharedfiles/delete"))
                && artwork_id(&answer.body).as_deref() != Some(id.as_str())
        })
        .map(|(id, _)| id.clone())
        .collect()
}

/// Deletes every picture in `posted` but those in `keep`, leaving in it the ones that couldn't be.
fn delete_older(window: &WebviewWindow, posted: &mut Posted, keep: &[String]) {
    let old: Vec<String> = posted.ids.iter().filter(|id| !keep.contains(id)).cloned().collect();
    if old.is_empty() {
        return;
    }
    let gone = delete_by_request(window, &old);
    posted.ids.retain(|id| {
        if keep.contains(id) {
            return true;
        }
        if gone.contains(id) {
            return false;
        }
        match delete_artwork(window, id) {
            Ok(Deleted::Gone) => false,
            Ok(Deleted::Kept) => true,
            Err(e) => {
                eprintln!("achievement-shelf: Steam: couldn't delete artwork {id}: {e}");
                true
            }
        }
    });
}

/// Whether the app has posted shelf pictures it hasn't deleted yet, which the next post replaces.
pub fn has_posted(data_dir: &Path) -> bool {
    !store::load::<Posted>(&posted_path(data_dir)).ids.is_empty()
}

/// Whether the Steam Community window's browser profile, which keeps its sign-in, is on disk.
pub fn has_session(data_dir: &Path) -> bool {
    webview_dir(data_dir).exists()
}

/// Signs out of Steam Community: closes its window and forgets its cookies, and the pictures
/// posted from it, which a later sign-in to another account couldn't delete. Refused while a
/// post is under way.
pub fn disconnect(app: &AppHandle, data_dir: &Path) -> Result<(), String> {
    if POSTING.load(Ordering::SeqCst) {
        return Err("Wait for the post to Steam to finish, then sign out.".into());
    }
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.clear_all_browsing_data();
        let _ = window.destroy();
    }
    let _ = std::fs::remove_file(posted_path(data_dir));
    // The browser may still hold the folder for a moment after its window closes; then the
    // cookies are cleared from it on the next sign-out instead.
    let _ = std::fs::remove_dir_all(webview_dir(data_dir));
    Ok(())
}

/// The longest artwork title sent; Steam's form takes more, but a title is a name, not a caption.
const MAX_TITLE: usize = 120;

/// The title a picture is posted under: `title` tidied, or the app's name when it has none.
fn artwork_title(title: Option<&str>) -> String {
    let title: String = title.unwrap_or_default().chars().filter(|c| !c.is_control()).take(MAX_TITLE).collect();
    let title = title.trim();
    if title.is_empty() { TITLE.to_string() } else { title.to_string() }
}

/// One picture to post: a PNG (or an animated GIF) and the title it is posted under.
pub struct Artwork {
    pub image: Vec<u8>,
    pub title: Option<String>,
}

/// Posts `pictures` of the shelf, in order, to the user's Steam profile as artwork, signing in
/// to Steam Community first when needed, then opens Steam's showcase settings for the user to
/// put them on their profile. `progress` is told before each upload starts (1-based, of how
/// many). Once every picture is up, the shelf pictures posted before are deleted, so each post
/// replaces the last set. Returns the new artworks' pages.
pub async fn post(
    app: &AppHandle,
    data_dir: &Path,
    pictures: Vec<Artwork>,
    progress: impl Fn(usize, usize) + Send + 'static,
) -> Result<Vec<String>, String> {
    if pictures.is_empty() {
        return Err("There's no picture to post.".into());
    }
    if POSTING.swap(true, Ordering::SeqCst) {
        return Err("Your shelf is already being posted.".into());
    }
    let result = post_once(app, data_dir, pictures, progress).await;
    POSTING.store(false, Ordering::SeqCst);
    result
}

async fn post_once(
    app: &AppHandle,
    data_dir: &Path,
    pictures: Vec<Artwork>,
    progress: impl Fn(usize, usize) + Send + 'static,
) -> Result<Vec<String>, String> {
    let pictures = tauri::async_runtime::spawn_blocking(move || {
        pictures.into_iter().map(|p| fit(p.image, artwork_title(p.title.as_deref()))).collect::<Result<Vec<_>, _>>()
    })
    .await
    .map_err(|e| e.to_string())??;
    let opening = app.get_webview_window(LABEL).is_none();
    let window = community_window(app, data_dir)?;
    let app = app.clone();
    let posted_path = posted_path(data_dir);
    tauri::async_runtime::spawn_blocking(move || {
        let total = pictures.len();
        let mut urls = Vec::with_capacity(total);
        let mut ids = Vec::with_capacity(total);
        for (i, picture) in pictures.iter().enumerate() {
            progress(i + 1, total);
            // A window just opened is already loading the form.
            reach_upload_form(&app, &window, opening && i == 0)?;
            let url = upload(&window, picture)?;
            // Saved as soon as each is up, so a later failure or a crash doesn't lose it: it is
            // deleted after the next post that gets every picture up.
            if let Some(id) = artwork_id(&url) {
                let mut posted: Posted = store::load(&posted_path);
                posted.ids.push(id.clone());
                store::save(&posted_path, &posted);
                ids.push(id);
            }
            urls.push(url);
        }
        // Only once the whole set is up are the older ones deleted, so a failed post never
        // leaves the profile with none.
        let mut posted: Posted = store::load(&posted_path);
        delete_older(&window, &mut posted, &ids);
        store::save(&posted_path, &posted);
        let _ = window.set_title("Choose your showcase - Achievement Shelf");
        window.navigate(SHOWCASE_URL.parse().map_err(|e| format!("{e}"))?).map_err(|e| e.to_string())?;
        show(&window);
        Ok(urls)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32, noisy: bool) -> Vec<u8> {
        let image = image::RgbaImage::from_fn(width, height, |x, y| {
            if noisy {
                // Cheap noise that doesn't compress, to make a large file.
                let v = (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503)).wrapping_mul(2_246_822_519);
                image::Rgba([(v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8, 255])
            } else {
                image::Rgba([20, 20, 24, 255])
            }
        });
        let mut bytes = Vec::new();
        image.write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        bytes
    }

    #[test]
    fn reads_the_artwork_id_from_its_page() {
        assert_eq!(artwork_id("https://steamcommunity.com/sharedfiles/filedetails/?id=3012345678").as_deref(), Some("3012345678"));
        assert_eq!(artwork_id("https://steamcommunity.com/sharedfiles/filedetails/?id=42&searchtext=").as_deref(), Some("42"));
        assert_eq!(artwork_id("https://steamcommunity.com/sharedfiles/filedetails/?id=42x"), None);
        assert_eq!(artwork_id("https://steamcommunity.com/sharedfiles/edititem/767/3/"), None);
        assert_eq!(artwork_id("https://example.com/sharedfiles/filedetails/?id=42"), None);
    }

    #[test]
    fn keeps_a_small_png_as_it_is() {
        let small = png(200, 100, false);
        let picture = fit(small.clone(), TITLE.into()).unwrap();
        assert_eq!(picture.bytes, small);
        assert_eq!((picture.width, picture.height, picture.mime), (200, 100, "image/png"));
    }

    #[test]
    fn makes_a_large_picture_fit() {
        let large = png(2000, 1200, true);
        assert!(large.len() > MAX_BYTES);
        let picture = fit(large, TITLE.into()).unwrap();
        assert!(picture.bytes.len() <= MAX_BYTES);
        assert_eq!(picture.mime, "image/jpeg");
        assert!(picture.width <= 2000);
        assert!((picture.width * 1200 / 2000).abs_diff(picture.height) <= 1, "keeps the aspect ratio");
    }

    #[test]
    fn titles_pictures_after_the_app_when_they_have_none() {
        assert_eq!(artwork_title(None), TITLE);
        assert_eq!(artwork_title(Some("  \n ")), TITLE);
        assert_eq!(artwork_title(Some(" Elden Ring\u{7}")), "Elden Ring");
        assert_eq!(artwork_title(Some(&"x".repeat(500))).len(), MAX_TITLE);
    }
}
