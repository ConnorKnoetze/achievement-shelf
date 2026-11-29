//! Scripts and requests run inside a page of one of the app's own windows, so that requests carry
//! the page's session (its cookies) and pass the site's bot checks like the site itself. Used by
//! the Epic store and Rockstar Social Club windows.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::Value;
use tauri::WebviewWindow;

/// Runs `js` in `window` and returns its value. The script must return its result directly; a
/// promise comes back empty.
pub fn eval(window: &WebviewWindow, js: &str) -> Result<Value, String> {
    let (tx, rx) = mpsc::channel();
    window
        .eval_with_callback(js, move |out| {
            let _ = tx.send(out);
        })
        .map_err(|e| e.to_string())?;
    let out = rx.recv_timeout(Duration::from_secs(10)).map_err(|_| "the page didn't answer".to_string())?;
    Ok(serde_json::from_str(&out).unwrap_or(Value::Null))
}

/// What a request made from a page got back. Status 0 when it failed before an answer, with the
/// error as the body.
pub struct Answer {
    pub status: u64,
    pub body: String,
}

static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

/// Runs `fetch_js` in `window` and waits up to `timeout` for its answer. `fetch_js` is a
/// JavaScript expression giving what `fetch` does, a promise of a `Response`; an error it throws
/// comes back as status 0. Any value put into it must go in as a JSON literal, so nothing in the
/// value can break out of the script.
pub fn fetch(window: &WebviewWindow, fetch_js: &str, timeout: Duration) -> Result<Answer, String> {
    let answer = fetch_all(window, &[fetch_js], timeout)?.pop().expect("one answer per request");
    if answer.status == 0 && answer.body == TIMED_OUT {
        return Err("the page didn't answer in time".into());
    }
    Ok(answer)
}

/// The body of an [`Answer`] to a request [`fetch_all`] gave up waiting for.
const TIMED_OUT: &str = "timed out";

/// [`fetch`] for several requests at once: all are started together, and the answers come back
/// in the same order. One not answered within `timeout` comes back as status 0, body `timed out`.
pub fn fetch_all(window: &WebviewWindow, requests: &[&str], timeout: Duration) -> Result<Vec<Answer>, String> {
    let first = NEXT_REQUEST.fetch_add(requests.len() as u64, Ordering::SeqCst);
    let ids: Vec<u64> = (first..first + requests.len() as u64).collect();
    // `eval` can't wait for a promise, so each answer is left on the page for `collect` to pick up.
    let starts: String = ids
        .iter()
        .zip(requests)
        .map(|(id, fetch_js)| {
            format!(
                "Promise.resolve().then(function(){{return {fetch_js};}})\
                 .then(function(r){{return r.text().then(function(t){{s[{id}]={{status:r.status,body:t}};}});}})\
                 .catch(function(e){{s[{id}]={{status:0,body:String(e)}};}});"
            )
        })
        .collect();
    eval(window, &format!("(function(){{var s=window.__shelf=window.__shelf||{{}};{starts}return true;}})()"))?;
    let id_list = ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
    // Takes the answers that have come in, leaving the rest to arrive.
    let collect = format!(
        "(function(){{var s=window.__shelf||{{}};var out={{}};[{id_list}].forEach(function(i){{if(s[i]){{out[i]=s[i];delete s[i];}}}});return out;}})()"
    );
    let mut answers: Vec<Option<Answer>> = requests.iter().map(|_| None).collect();
    let started = Instant::now();
    while answers.iter().any(Option::is_none) && started.elapsed() < timeout {
        std::thread::sleep(Duration::from_millis(300));
        let found = eval(window, &collect)?;
        for (slot, id) in answers.iter_mut().zip(&ids) {
            let answer = &found[id.to_string()];
            if slot.is_none() && answer.is_object() {
                *slot = Some(Answer {
                    status: answer["status"].as_u64().unwrap_or(0),
                    body: answer["body"].as_str().unwrap_or_default().to_string(),
                });
            }
        }
    }
    Ok(answers.into_iter().map(|a| a.unwrap_or(Answer { status: 0, body: TIMED_OUT.into() })).collect())
}
