//! Talking to Core: one request helper and the event-stream supervisor, for both targets.
//!
//! * Native (macOS): blocking `ureq` calls on worker threads. Core is found the way the TUI finds it:
//!   `$NEXUS10_HOME/daemon.json` (default `~/.nexus`), re-read on every request so a daemon restart is
//!   picked up; the token goes only to that daemon's own loopback URL.
//! * Web: same-origin `fetch`. The page is served by nexus-nsh's host (`scripts/serve.mjs`), which
//!   proxies `/api/*` to Core and adds the token; the browser never sees it.
//!
//! Results come back to the UI thread through `AppHandle::update`, so nothing here touches state.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rune::{AppHandle, Tx};
use serde_json::Value;

/// What the supervisor tells the app.
pub enum SyncMsg {
    Connecting,
    /// Connected; carries the stream id Core issued (the Manager call is held by it).
    Live(Option<String>),
    /// The stream or handshake failed; retrying after `retry_in` seconds (with `attempt` 1-based).
    Reconnecting { attempt: usize, retry_in: f64, reason: String },
    Offline(String),
    /// `/api/info` reports a different API major; the caller holds every other request.
    Incompatible { core: String, client_older: bool },
    /// The `/api/info` the handshake read, so nobody asks for it again.
    Info(Value),
    Snapshot(Value),
    Event(Value),
}

/// The `stream_id` of a `server.connected` frame.
pub fn stream_id(data: &str) -> Option<String> {
    serde_json::from_str::<Value>(data).ok()?.get("stream_id")?.as_str().filter(|s| !s.is_empty() && s.len() <= 256).map(str::to_owned)
}

/// Consume a pending resync request. Always called before the snapshot decision: `cursor.is_none() ||
/// resync.swap(false, …)` would short-circuit and leave the flag set, so the next stream would cancel
/// at `server.connected` and never see a live delta.
fn take_resync(resync: &AtomicBool) -> bool {
    resync.swap(false, Ordering::SeqCst)
}

fn needs_snapshot(cursor: Option<&str>, resync_now: bool) -> bool {
    cursor.is_none() || resync_now
}

/// Live token deltas touch only the streaming reply. Where `coalesce` says so (the phone), each is
/// applied at once but the view rebuilds on the next frame, so a burst costs one layout instead of one per token.
fn is_live_delta(v: &Value) -> bool {
    matches!(v.get("type").and_then(Value::as_str), Some("text_delta" | "reasoning_delta" | "tool_call_started" | "tool_args_delta"))
}

fn send_sync<S: 'static>(h: &AppHandle<S>, m: SyncMsg, apply: fn(&mut S, SyncMsg, &mut Tx), coalesce: fn(&mut S) -> bool) {
    if let SyncMsg::Event(v) = &m
        && is_live_delta(v)
    {
        let v = v.clone();
        let h = h.clone();
        h.update_if(move |s, tx| {
            apply(s, SyncMsg::Event(v), tx);
            if !coalesce(s) { return true; }
            tx.wake_after(std::time::Duration::from_millis(0));
            false
        });
        return;
    }
    h.update(move |s, tx| apply(s, m, tx));
}

pub type Done<S> = Box<dyn FnOnce(&mut S, Result<Value, String>, &mut Tx) + Send>;

/// Like [`Done`], for a response whose body is bytes (a recording's WAV, a transcript text file).
pub type BytesDone<S> = Box<dyn FnOnce(&mut S, Result<Vec<u8>, String>, &mut Tx) + Send>;

#[derive(Debug)]
pub struct ApiError {
    pub status: Option<u16>,
    pub code: Option<String>,
    pub message: String,
    /// The JSON error body Core sent, when it was JSON.
    pub body: Option<Value>,
}

impl ApiError {
    fn http(status: u16, body: &str) -> Self {
        let parsed = serde_json::from_str::<Value>(body).ok();
        let code = parsed.as_ref().and_then(|v| v.get("code").and_then(Value::as_str).map(str::to_owned));
        Self { status: Some(status), code, message: error_text(status, body), body: parsed }
    }
}
impl From<String> for ApiError {
    fn from(message: String) -> Self { Self { status: None, code: None, message, body: None } }
}
impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { self.message.fmt(f) }
}
type DetailedDone<S> = Box<dyn FnOnce(&mut S, Result<Value, ApiError>, &mut Tx) + Send>;

/// The same steps the TUI and NSH back off with, in seconds.
const BACKOFF: [f64; 7] = [0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 30.0];

/// The address the user entered on the phone Connect screen (`phone_connect`), used before the target's
/// own discovery. Persisted to `Documents/nexus-core.json` on iOS and to browser storage on the web, so the
/// next launch starts from the same Core.
#[cfg(not(target_arch = "wasm32"))]
static OVERRIDE: std::sync::Mutex<Option<(String, Option<String>)>> = std::sync::Mutex::new(None);
#[cfg(target_arch = "wasm32")]
static WEB_BASE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// Set when a Connect changes the address, so the event stream drops and reconnects to the new Core.
static RECONNECT: AtomicBool = AtomicBool::new(false);
/// Web only: the page came back to the foreground. Skip the remaining backoff and take a fresh snapshot.
#[cfg(target_arch = "wasm32")]
static RESUME: AtomicBool = AtomicBool::new(false);

/// Web only: a resumed page (`visibilitychange`, `pageshow`, `online`) drops the stream so the supervisor
/// reconnects and snapshots immediately instead of waiting out its backoff sleep.
#[cfg(target_arch = "wasm32")]
pub fn resume() {
    RESUME.store(true, Ordering::SeqCst);
    RECONNECT.store(true, Ordering::SeqCst);
}

fn trimmed(url: &str) -> String { url.trim().trim_end_matches('/').to_owned() }

/// Use `url` (and an optional pairing token) for every Core request from now on.
pub fn set_core_override(url: &str, token: Option<String>) {
    let url = trimmed(url);
    if url.is_empty() { return; }
    #[cfg(target_arch = "wasm32")]
    let _ = &token;
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Ok(mut o) = OVERRIDE.lock() { *o = Some((url.clone(), token.clone())); }
        #[cfg(any(target_os = "ios", target_os = "android"))]
        { save_ios_core(&url, token.as_deref()); }
    }
    #[cfg(target_arch = "wasm32")]
    {
        if let Ok(mut b) = WEB_BASE.lock() {
            if b.as_deref().is_some_and(|old| old != url) { web_forget_saved_list(); }
            *b = Some(url.clone());
        }
        web_store(&url);
    }
    RECONNECT.store(true, Ordering::SeqCst);
}

/// The Core address in use, for the Connect screen and its recent list.
pub fn current_core_url() -> Option<String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Ok(o) = OVERRIDE.lock() { if let Some((url, _)) = o.as_ref() { return Some(url.clone()); } }
        return imp::daemon().ok().map(|d| d.url);
    }
    #[cfg(target_arch = "wasm32")]
    {
        if let Ok(b) = WEB_BASE.lock() { if let Some(url) = b.as_ref() { return Some(url.clone()); } }
        return web_origin();
    }
}

/// Whether this target still needs a Core address before the client can connect (iOS first run).
pub fn needs_connect() -> bool {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    { imp::daemon().is_err() }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    { false }
}

/// Prepare the target's saved address. The web reads its stored address; native targets discover per request.
pub fn init_target() {
    #[cfg(target_arch = "wasm32")]
    web_load();
}

/// Ask the sync loop to drop its stream and reconnect (a Connect changed the address).
pub fn restart_sync() { RECONNECT.store(true, Ordering::SeqCst); }

/// Probe a candidate Core address (`GET /api/info`) and, when it answers, make it the current Core.
pub fn connect_candidate<S: 'static>(h: &AppHandle<S>, url: String, token: Option<String>, done: impl FnOnce(&mut S, Result<Value, String>, &mut Tx) + Send + 'static) {
    let url = trimmed(&url);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let h = h.clone();
        std::thread::spawn(move || {
            let r = probe(&url, token.as_deref());
            if r.is_ok() { set_core_override(&url, token.clone()); }
            h.update(move |s, tx| done(s, r, tx));
        });
    }
    #[cfg(target_arch = "wasm32")]
    {
        let h = h.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let r = wasm_probe(&url).await;
            if r.is_ok() { set_core_override(&url, token.clone()); }
            h.update(move |s, tx| done(s, r, tx));
        });
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn probe(url: &str, token: Option<&str>) -> Result<Value, String> {
    let mut req = ureq::AgentBuilder::new().timeout_connect(std::time::Duration::from_secs(3)).build()
        .get(&format!("{url}/api/info")).set("accept", "application/json");
    if let Some(t) = token.filter(|t| !t.is_empty()) { req = req.set("authorization", &format!("Bearer {t}")); }
    match req.call() {
        Ok(r) => { let text = r.into_string().map_err(|e| e.to_string())?; serde_json::from_str(&text).map_err(|e| e.to_string()) }
        Err(ureq::Error::Status(c, r)) => Err(error_text(c, &r.into_string().unwrap_or_default())),
        Err(e) => Err(format!("Core unreachable: {e}")),
    }
}

#[cfg(any(target_os = "ios", target_os = "android"))]
fn save_ios_core(url: &str, token: Option<&str>) {
    let Some(home) = std::env::var_os("HOME") else { return };
    let dir = std::path::PathBuf::from(home).join("Documents");
    let _ = std::fs::create_dir_all(&dir);
    let mut d = serde_json::Map::new();
    d.insert("url".into(), Value::String(url.to_owned()));
    if let Some(t) = token.filter(|t| !t.is_empty()) { d.insert("token".into(), Value::String(t.to_owned())); }
    let _ = std::fs::write(dir.join("nexus-core.json"), serde_json::to_string_pretty(&Value::Object(d)).unwrap_or_default() + "\n");
}

#[cfg(target_arch = "wasm32")]
fn web_origin() -> Option<String> {
    let w = web_sys::window()?;
    let loc = w.location();
    let origin = loc.origin().ok()?;
    (origin.starts_with("http://") || origin.starts_with("https://")).then_some(origin)
}

#[cfg(target_arch = "wasm32")]
fn web_store(url: &str) {
    use wasm_bindgen::{JsCast, JsValue};
    let Some(w) = web_sys::window() else { return };
    let Ok(storage) = js_sys::Reflect::get(&JsValue::from(w), &JsValue::from_str("localStorage")) else { return };
    let Ok(set) = js_sys::Reflect::get(&storage, &JsValue::from_str("setItem")) else { return };
    let Some(set) = set.dyn_ref::<js_sys::Function>() else { return };
    let _ = set.call2(&storage, &JsValue::from_str("nexus.core"), &JsValue::from_str(url));
}

/// Another Core: the last list drawn for the old one is not ours to show.
#[cfg(target_arch = "wasm32")]
fn web_forget_saved_list() {
    use wasm_bindgen::{JsCast, JsValue};
    let Some(w) = web_sys::window() else { return };
    let Ok(storage) = js_sys::Reflect::get(&JsValue::from(w), &JsValue::from_str("localStorage")) else { return };
    let Ok(remove) = js_sys::Reflect::get(&storage, &JsValue::from_str("removeItem")) else { return };
    let Some(remove) = remove.dyn_ref::<js_sys::Function>() else { return };
    let _ = remove.call1(&storage, &JsValue::from_str("nexus.rune.sessions"));
}

#[cfg(target_arch = "wasm32")]
fn web_load() {
    use wasm_bindgen::{JsCast, JsValue};
    let Some(w) = web_sys::window() else { return };
    let Ok(storage) = js_sys::Reflect::get(&JsValue::from(w), &JsValue::from_str("localStorage")) else { return };
    let Ok(get) = js_sys::Reflect::get(&storage, &JsValue::from_str("getItem")) else { return };
    let Some(get) = get.dyn_ref::<js_sys::Function>() else { return };
    let Ok(v) = get.call1(&storage, &JsValue::from_str("nexus.core")) else { return };
    if let Some(url) = v.as_string().filter(|u| !u.trim().is_empty()) {
        if let Ok(mut b) = WEB_BASE.lock() { *b = Some(trimmed(&url)); }
    }
}

#[cfg(target_arch = "wasm32")]
async fn wasm_probe(url: &str) -> Result<Value, String> {
    use wasm_bindgen::JsCast;
    let w = web_sys::window().ok_or("no window")?;
    let resp = wasm_bindgen_futures::JsFuture::from(w.fetch_with_str(&format!("{url}/api/info")))
        .await.map_err(|e| format!("network error: {e:?}"))?;
    let resp: web_sys::Response = resp.dyn_into().map_err(|_| "unexpected fetch response")?;
    let t = wasm_bindgen_futures::JsFuture::from(resp.text().map_err(|e| format!("{e:?}"))?)
        .await.ok().and_then(|v| v.as_string()).unwrap_or_default();
    if !resp.ok() { return Err(error_text(resp.status(), &t)); }
    serde_json::from_str(&t).map_err(|e| e.to_string())
}

fn deliver<S: 'static>(h: &AppHandle<S>, done: Done<S>, r: Result<Value, String>) {
    h.update(move |s, tx| done(s, r, tx));
}

fn error_text(status: u16, body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| if body.is_empty() { format!("HTTP {status}") } else { body.chars().take(200).collect() })
}

// ------------------------------------------------------------------------------------------ native

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::path::PathBuf;
    use std::time::Duration;

    pub struct Daemon {
        pub url: String,
        pub token: Option<String>,
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub fn home() -> PathBuf {
        if let Some(h) = std::env::var_os("NEXUS10_HOME") { return PathBuf::from(h); }
        let user = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        user.join(".nexus")
    }

    fn at(url: &str, token: Option<String>) -> Daemon {
        Daemon { url: url.trim().trim_end_matches('/').to_owned(), token: token.filter(|t| !t.is_empty()) }
    }

    /// `NEXUS_URL` (and optional `NEXUS_TOKEN`) points at a Core elsewhere: a simulator launch can pass them,
    /// and so can a native app started from a script. No token is assumed.
    fn env_core() -> Option<Daemon> {
        let url = std::env::var("NEXUS_URL").ok().filter(|u| !u.trim().is_empty())?;
        Some(at(&url, std::env::var("NEXUS_TOKEN").ok()))
    }

    /// iOS has no `daemon.json` to read: NSH asks for an address (or a pairing link) once and stores it. Rune
    /// reads the same kind of saved address from a small `nexus-core.json` (`{url, token?}`): first beside the
    /// executable (bundled by `nexus ios`), then the app's `Documents/nexus-core.json` (a Connect screen can
    /// write this later). The token is optional because a phone normally reaches a Core bound off loopback.
    #[cfg(any(target_os = "ios", target_os = "android"))]
    fn saved_core() -> Option<Daemon> {
        let mut paths = Vec::new();
        // A Connect screen's saved address wins over the one bundled at build time.
        if let Some(home) = std::env::var_os("HOME") { paths.push(PathBuf::from(home).join("Documents").join("nexus-core.json")); }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() { paths.push(dir.join("nexus-core.json")); }
        }
        for path in paths {
            let Ok(raw) = std::fs::read_to_string(&path) else { continue };
            let Ok(v) = serde_json::from_str::<Value>(&raw) else { continue };
            let Some(url) = v.get("url").and_then(Value::as_str).filter(|u| !u.trim().is_empty()) else { continue };
            let token = v.get("token").and_then(Value::as_str).map(str::to_owned);
            return Some(at(url, token));
        }
        None
    }

    /// `NEXUS_URL` points at a Core elsewhere (served without a token); otherwise `daemon.json`.
    pub fn daemon() -> Result<Daemon, String> {
        // A phone Connect screen's address is the current choice for every request, before discovery.
        if let Ok(o) = OVERRIDE.lock() {
            if let Some((url, token)) = o.clone() { return Ok(at(&url, token)); }
        }
        if let Some(d) = env_core() { return Ok(d); }
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            return saved_core().ok_or_else(|| {
                "No Core address is configured. Bundle one with `nexus ios --core <address>`, or set NEXUS_URL.".to_owned()
            });
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            let path = home().join("daemon.json");
            let raw = std::fs::read_to_string(&path).map_err(|_| format!("Core is not running (no {}); run `nexus daemon start`", path.display()))?;
            let v: Value = serde_json::from_str(&raw).map_err(|e| format!("unreadable daemon.json: {e}"))?;
            let url = v.get("url").and_then(Value::as_str).ok_or("daemon.json has no url")?;
            let token = v.get("token").and_then(Value::as_str).map(str::to_owned);
            Ok(at(url, token))
        }
    }

    /// The daemon address as a WebSocket URL, carrying its token in the query (the live audio route).
    pub fn socket_url(path: &str) -> Result<String, String> {
        let d = daemon()?;
        let base = if let Some(rest) = d.url.strip_prefix("https://") { format!("wss://{rest}") }
            else if let Some(rest) = d.url.strip_prefix("http://") { format!("ws://{rest}") }
            else { d.url.clone() };
        let sep = if path.contains('?') { '&' } else { '?' };
        let token = d.token.map(|t| format!("{sep}token={}", crate::panes::encode(&t))).unwrap_or_default();
        Ok(format!("{base}{path}{token}"))
    }

    fn agent() -> ureq::Agent {
        ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(3)).build()
    }

    pub fn blocking(method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> { blocking_keyed(method, path, body, None) }

    pub fn blocking_keyed(method: &str, path: &str, body: Option<&Value>, key: Option<&str>) -> Result<Value, String> {
        blocking_detailed(method, path, body, key).map_err(|e| e.message)
    }

    pub fn blocking_detailed(method: &str, path: &str, body: Option<&Value>, key: Option<&str>) -> Result<Value, ApiError> {
        let d = daemon()?;
        let mut req = agent().request(method, &format!("{}{}", d.url, path)).set("accept", "application/json");
        if let Some(k) = key { req = req.set("idempotency-key", k); }
        if let Some(t) = &d.token { req = req.set("authorization", &format!("Bearer {t}")); }
        let res = match body {
            Some(b) => req.send_json(b.clone()),
            None => req.call(),
        };
        match res {
            Ok(r) => {
                let text = r.into_string().map_err(|e| e.to_string())?;
                if text.is_empty() { Ok(Value::Null) } else { serde_json::from_str(&text).map_err(|e| e.to_string().into()) }
            }
            Err(ureq::Error::Status(code, r)) => Err(ApiError::http(code, &r.into_string().unwrap_or_default())),
            Err(e) => Err(format!("Core unreachable: {e}").into()),
        }
    }

    pub fn call_detailed<S: 'static>(h: &AppHandle<S>, method: &'static str, path: String, body: Option<Value>, key: String, done: DetailedDone<S>) {
        let h = h.clone();
        std::thread::spawn(move || {
            let r = blocking_detailed(method, &path, body.as_ref(), Some(&key));
            h.update(move |s, tx| done(s, r, tx));
        });
    }

    pub fn call_detailed_plain<S: 'static>(h: &AppHandle<S>, method: &'static str, path: String, body: Option<Value>, done: DetailedDone<S>) {
        let h = h.clone();
        std::thread::spawn(move || {
            let r = blocking_detailed(method, &path, body.as_ref(), None);
            h.update(move |s, tx| done(s, r, tx));
        });
    }

    /// A media URL the platform player can open, with Core's auth as request headers (never in the URL).
    pub fn media_url(path: &str) -> Result<(String, Vec<(String, String)>), String> {
        let d = daemon()?;
        let mut headers = Vec::new();
        if let Some(token) = d.token.filter(|t| !t.is_empty()) { headers.push(("authorization".to_owned(), format!("Bearer {token}"))); }
        Ok((format!("{}{}", d.url, path), headers))
    }

    pub fn call<S: 'static>(h: &AppHandle<S>, method: &'static str, path: String, body: Option<Value>, done: Done<S>) {
        call_keyed(h, method, path, body, None, done)
    }

    pub fn call_keyed<S: 'static>(h: &AppHandle<S>, method: &'static str, path: String, body: Option<Value>, key: Option<String>, done: Done<S>) {
        let h = h.clone();
        std::thread::spawn(move || {
            let r = blocking_keyed(method, &path, body.as_ref(), key.as_deref());
            deliver(&h, done, r);
        });
    }

    /// A request whose body is not JSON (a WAV to transcribe): `content_type` labels the bytes.
    pub fn blocking_bytes(method: &str, path: &str, content_type: &str, bytes: Vec<u8>) -> Result<Value, String> {
        let d = daemon()?;
        let mut req = agent().request(method, &format!("{}{}", d.url, path)).set("accept", "application/json").set("content-type", content_type);
        if let Some(t) = &d.token { req = req.set("authorization", &format!("Bearer {t}")); }
        match req.send_bytes(&bytes) {
            Ok(r) => {
                let text = r.into_string().map_err(|e| e.to_string())?;
                if text.is_empty() { Ok(Value::Null) } else { serde_json::from_str(&text).map_err(|e| e.to_string()) }
            }
            Err(ureq::Error::Status(code, r)) => Err(error_text(code, &r.into_string().unwrap_or_default())),
            Err(e) => Err(format!("Core unreachable: {e}")),
        }
    }

    /// A request whose response body is not JSON (a recording's WAV or transcript): the raw bytes.
    pub fn blocking_binary(method: &str, path: &str, accept: &str) -> Result<Vec<u8>, String> {
        let d = daemon()?;
        let mut req = agent().request(method, &format!("{}{}", d.url, path)).set("accept", accept);
        if let Some(t) = &d.token { req = req.set("authorization", &format!("Bearer {t}")); }
        match req.call() {
            Ok(r) => {
                let mut out = Vec::new();
                std::io::Read::read_to_end(&mut r.into_reader(), &mut out).map_err(|e| e.to_string())?;
                Ok(out)
            }
            Err(ureq::Error::Status(code, r)) => Err(error_text(code, &r.into_string().unwrap_or_default())),
            Err(e) => Err(format!("Core unreachable: {e}")),
        }
    }

    pub fn call_binary<S: 'static>(h: &AppHandle<S>, method: &'static str, path: String, accept: &'static str, done: BytesDone<S>) {
        let h = h.clone();
        std::thread::spawn(move || {
            let r = blocking_binary(method, &path, accept);
            h.update(move |s, tx| done(s, r, tx));
        });
    }

    /// A JSON or byte request with extra headers (the recorder's lease/recovery/chunk headers).
    pub fn blocking_raw(method: &str, path: &str, headers: &[(String, String)], body: Option<Vec<u8>>, content_type: &str) -> Result<Value, String> {
        blocking_raw_detailed(method, path, headers, body, content_type).map_err(|e| e.message)
    }

    fn blocking_raw_detailed(method: &str, path: &str, headers: &[(String, String)], body: Option<Vec<u8>>, content_type: &str) -> Result<Value, ApiError> {
        let d = daemon()?;
        let mut req = agent().request(method, &format!("{}{}", d.url, path)).set("accept", "application/json");
        if let Some(t) = &d.token { req = req.set("authorization", &format!("Bearer {t}")); }
        for (k, v) in headers { req = req.set(k, v); }
        let res = match body {
            Some(b) => req.set("content-type", content_type).send_bytes(&b),
            None => req.call(),
        };
        match res {
            Ok(r) => {
                let text = r.into_string().map_err(|e| ApiError::from(e.to_string()))?;
                if text.is_empty() { Ok(Value::Null) } else { serde_json::from_str(&text).map_err(|e| ApiError::from(e.to_string())) }
            }
            Err(ureq::Error::Status(code, r)) => Err(ApiError::http(code, &r.into_string().unwrap_or_default())),
            Err(e) => Err(ApiError::from(format!("Core unreachable: {e}"))),
        }
    }

    pub fn call_raw<S: 'static>(h: &AppHandle<S>, method: &'static str, path: String, headers: Vec<(String, String)>, body: Option<Vec<u8>>, content_type: &'static str, done: Done<S>) {
        let h = h.clone();
        std::thread::spawn(move || {
            let r = blocking_raw(method, &path, &headers, body, content_type);
            deliver(&h, done, r);
        });
    }

    /// Like `call_raw`, but keeps the API status/code so the recorder can classify lease loss.
    pub fn call_raw_detailed<S: 'static>(h: &AppHandle<S>, method: &'static str, path: String, headers: Vec<(String, String)>, body: Option<Vec<u8>>, content_type: &'static str, done: DetailedDone<S>) {
        let h = h.clone();
        std::thread::spawn(move || {
            let r = blocking_raw_detailed(method, &path, &headers, body, content_type);
            h.update(move |s, tx| done(s, r, tx));
        });
    }

    pub fn call_bytes<S: 'static>(h: &AppHandle<S>, method: &'static str, path: String, content_type: &'static str, bytes: Vec<u8>, done: Done<S>) {
        let h = h.clone();
        std::thread::spawn(move || {
            let r = blocking_bytes(method, &path, content_type, bytes);
            deliver(&h, done, r);
        });
    }

    fn response_headers(res: &ureq::Response) -> Vec<(String, String)> {
        res.headers_names().into_iter()
            .filter_map(|name| res.header(&name).map(|value| (name.to_ascii_lowercase(), value.to_owned())))
            .collect()
    }

    pub fn open_stream<S: 'static>(h: &AppHandle<S>, path: String, cancel: Arc<AtomicBool>, on: StreamFn<S>) {
        let h = h.clone();
        std::thread::spawn(move || {
            let end = |r: Option<String>| { let on = on.clone(); h.update(move |s, tx| on(s, StreamMsg::End(r), tx)) };
            let d = match daemon() { Ok(d) => d, Err(e) => return end(Some(e)) };
            let mut req = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(3)).build()
                .get(&format!("{}{}", d.url, path)).set("accept", "text/event-stream");
            if let Some(t) = &d.token { req = req.set("authorization", &format!("Bearer {t}")); }
            let res = match req.call() {
                Ok(r) => r,
                Err(ureq::Error::Status(c, r)) => return end(Some(error_text(c, &r.into_string().unwrap_or_default()))),
                Err(e) => return end(Some(format!("Core unreachable: {e}"))),
            };
            let status = res.status();
            let headers = response_headers(&res);
            { let on = on.clone(); h.update(move |s, tx| on(s, StreamMsg::Open { status, headers }, tx)); }
            let mut reader = res.into_reader();
            let mut buf = [0u8; 16 * 1024];
            loop {
                if cancel.load(Ordering::SeqCst) { return end(None); }
                match std::io::Read::read(&mut reader, &mut buf) {
                    Ok(0) => return end(None),
                    Ok(n) => { let chunk = buf[..n].to_vec(); let on = on.clone(); h.update(move |s, tx| on(s, StreamMsg::Data(chunk), tx)); }
                    Err(e) => return end(Some(format!("stream broke: {e}"))),
                }
            }
        });
    }


    /// A POST whose answer is read as a byte stream (a WAV): same callbacks as `open_stream`.
    pub fn open_post_stream<S: 'static>(h: &AppHandle<S>, path: String, body: Value, cancel: Arc<AtomicBool>, on: StreamFn<S>) {
        let h = h.clone();
        std::thread::spawn(move || {
            let end = |r: Option<String>| { let on = on.clone(); h.update(move |s, tx| on(s, StreamMsg::End(r), tx)) };
            let d = match daemon() { Ok(d) => d, Err(e) => return end(Some(e)) };
            let mut req = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(3)).build()
                .post(&format!("{}{}", d.url, path)).set("accept", "audio/wav");
            if let Some(t) = &d.token { req = req.set("authorization", &format!("Bearer {t}")); }
            let res = match req.send_json(body) {
                Ok(r) => r,
                Err(ureq::Error::Status(c, r)) => return end(Some(error_text(c, &r.into_string().unwrap_or_default()))),
                Err(e) => return end(Some(format!("Core unreachable: {e}"))),
            };
            let status = res.status();
            let headers = response_headers(&res);
            { let on = on.clone(); h.update(move |s, tx| on(s, StreamMsg::Open { status, headers }, tx)); }
            let mut reader = res.into_reader();
            let mut buf = [0u8; 16 * 1024];
            loop {
                if cancel.load(Ordering::SeqCst) { return end(None); }
                match std::io::Read::read(&mut reader, &mut buf) {
                    Ok(0) => return end(None),
                    Ok(n) => { let chunk = buf[..n].to_vec(); let on = on.clone(); h.update(move |s, tx| on(s, StreamMsg::Data(chunk), tx)); }
                    Err(e) => return end(Some(format!("stream broke: {e}"))),
                }
            }
        });
    }

    pub fn after<S: 'static>(h: &AppHandle<S>, secs: f64, f: impl FnOnce(&mut S, &mut Tx) + Send + 'static) {
        let h = h.clone();
        std::thread::spawn(move || { std::thread::sleep(Duration::from_secs_f64(secs)); h.update(f); });
    }

    pub fn start_sync<S: 'static>(h: AppHandle<S>, resync: Arc<AtomicBool>, apply: fn(&mut S, SyncMsg, &mut Tx), coalesce: fn(&mut S) -> bool) {
        std::thread::spawn(move || {
            let send = |m: SyncMsg| send_sync(&h, m, apply, coalesce);
            let mut failures = 0usize;
            let mut ever_live = false;
            let mut cursor: Option<String> = None;
            let mut pid: Option<i64> = None;
            send(SyncMsg::Connecting);
            loop {
                let r = (|| -> Result<(), String> {
                    if RECONNECT.swap(false, Ordering::SeqCst) { cursor = None; }
                    let info = blocking("GET", "/api/info", None)?;
                    send(SyncMsg::Info(info.clone()));
                    let now = info.get("pid").and_then(Value::as_i64);
                    if pid.is_some() && now != pid { cursor = None; }
                    pid = now;
                    // A different API major halts here: only /api/info is sent until Core changes.
                    if let crate::alerts::Compat::Incompatible { major, minor, client_older } = crate::alerts::compat_of(info.get("api_version")) {
                        send(SyncMsg::Incompatible { core: format!("{major}.{minor}"), client_older });
                        std::thread::sleep(Duration::from_secs(2));
                        return Ok(());
                    }
                    let resync_now = take_resync(&resync);
                    if needs_snapshot(cursor.as_deref(), resync_now) {
                        let snap = blocking("GET", "/api/snapshot?message_limit=1", None)?;
                        cursor = snap["watermark"]["head_cursor"].as_str().map(str::to_owned);
                        send(SyncMsg::Snapshot(snap));
                    }
                    let d = daemon()?;
                    let q = cursor.as_deref().map(|c| format!("?cursor={c}")).unwrap_or_default();
                    let mut req = ureq::AgentBuilder::new().build().get(&format!("{}/api/event{q}", d.url)).set("accept", "text/event-stream");
                    if let Some(t) = &d.token { req = req.set("authorization", &format!("Bearer {t}")); }
                    let res = match req.call() {
                        Ok(r) => r,
                        Err(ureq::Error::Status(410, _)) => { cursor = None; return Err("history moved on; resyncing".into()) }
                        Err(ureq::Error::Status(c, r)) => {
                            let msg = error_text(c, &r.into_string().unwrap_or_default());
                            if c == 400 || c == 409 { cursor = None; }
                            return Err(msg);
                        }
                        Err(e) => return Err(format!("Core unreachable: {e}")),
                    };
                    let mut ev = String::new();
                    let mut data = String::new();
                    for line in BufReader::new(res.into_reader()).lines() {
                        let line = line.map_err(|e| format!("stream broke: {e}"))?;
                        if RECONNECT.load(Ordering::SeqCst) { cursor = None; return Ok(()); }
                        if line.is_empty() {
                            if !data.is_empty() {
                                match ev.as_str() {
                                    "server.connected" => { failures = 0; ever_live = true; send(SyncMsg::Live(stream_id(&data))) }
                                    "bus.overflow" => { cursor = None; return Err("event stream overflow".into()) }
                                    _ => if let Ok(v) = serde_json::from_str::<Value>(&data) {
                                        if let Some(c) = v.get("cursor").and_then(Value::as_str) { cursor = Some(c.to_owned()); }
                                        send(SyncMsg::Event(v));
                                    },
                                }
                            }
                            ev.clear();
                            data.clear();
                            if resync.load(Ordering::SeqCst) { cursor = None; return Ok(()); }
                        } else if let Some(x) = line.strip_prefix("event:") {
                            ev = x.trim().to_owned();
                        } else if let Some(x) = line.strip_prefix("data:") {
                            if !data.is_empty() { data.push('\n'); }
                            data.push_str(x.strip_prefix(' ').unwrap_or(x));
                        }
                    }
                    Ok(())
                })();
                match r {
                    Ok(()) => std::thread::sleep(Duration::from_millis(300)),
                    Err(e) => {
                        let wait = BACKOFF[failures.min(BACKOFF.len() - 1)];
                        failures += 1;
                        let msg = if ever_live && failures < 3 {
                            SyncMsg::Reconnecting { attempt: failures, retry_in: wait, reason: e }
                        } else if !ever_live && failures < 2 {
                            SyncMsg::Reconnecting { attempt: failures, retry_in: wait, reason: e }
                        } else {
                            SyncMsg::Offline(e)
                        };
                        send(msg);
                        std::thread::sleep(Duration::from_secs_f64(wait));
                    }
                }
            }
        });
    }
}

// --------------------------------------------------------------------------------------------- web

#[cfg(target_arch = "wasm32")]
mod imp {
    use super::*;
    use js_sys::{Promise, Reflect, Uint8Array};
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::JsFuture;

    fn js_err(e: JsValue) -> String { e.as_string().unwrap_or_else(|| format!("{e:?}")) }

    async fn sleep(secs: f64) {
        let p = Promise::new(&mut |resolve, _| {
            if let Some(w) = web_sys::window() {
                let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, (secs * 1000.0) as i32);
            }
        });
        let _ = JsFuture::from(p).await;
    }

    /// A backoff sleep a `visibilitychange` resume can cut short; the loop then consumes both flags and snapshots.
    async fn sleep_unless_resumed(secs: f64) {
        let deadline = js_sys::Date::now() + secs * 1000.0;
        loop {
            if RESUME.load(Ordering::SeqCst) { return; }
            let left = deadline - js_sys::Date::now();
            if left <= 0.0 { return; }
            sleep((left / 1000.0).min(0.05)).await;
        }
    }

    async fn fetch(method: &str, path: &str, body: Option<&Value>, accept: &str) -> Result<web_sys::Response, String> { fetch_keyed(method, path, body, accept, None).await }

    /// A path on the current Core: same-origin normally, the address a PWA Connect screen saved otherwise.
    fn base_url(path: &str) -> String {
        let base = WEB_BASE.lock().ok().and_then(|b| b.clone());
        match base {
            Some(base) if path.starts_with('/') => format!("{base}{path}"),
            _ => path.to_owned(),
        }
    }

    async fn fetch_keyed(method: &str, path: &str, body: Option<&Value>, accept: &str, key: Option<&str>) -> Result<web_sys::Response, String> {
        let w = web_sys::window().ok_or("no window")?;
        let path = base_url(path);
        let headers = web_sys::Headers::new().map_err(js_err)?;
        if let Some(k) = key { headers.set("idempotency-key", k).map_err(js_err)?; }
        headers.set("accept", accept).map_err(js_err)?;
        let init = web_sys::RequestInit::new();
        init.set_method(method);
        if let Some(b) = body {
            headers.set("content-type", "application/json").map_err(js_err)?;
            init.set_body(&JsValue::from_str(&b.to_string()));
        }
        init.set_headers(&headers);
        let resp = JsFuture::from(w.fetch_with_str_and_init(&path, &init)).await.map_err(|e| format!("network error: {}", js_err(e)))?;
        resp.dyn_into::<web_sys::Response>().map_err(|_| "unexpected fetch response".to_owned())
    }

    async fn text(r: &web_sys::Response) -> String {
        match r.text() {
            Ok(p) => JsFuture::from(p).await.ok().and_then(|v| v.as_string()).unwrap_or_default(),
            Err(_) => String::new(),
        }
    }

    pub async fn request(method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> { request_keyed(method, path, body, None).await }

    pub async fn request_keyed(method: &str, path: &str, body: Option<&Value>, key: Option<&str>) -> Result<Value, String> {
        let r = fetch_keyed(method, path, body, "application/json", key).await?;
        let t = text(&r).await;
        if !r.ok() { return Err(error_text(r.status(), &t)); }
        if t.is_empty() { Ok(Value::Null) } else { serde_json::from_str(&t).map_err(|e| e.to_string()) }
    }

    /// A fetch whose response body is bytes (a WAV, a text export); failures carry Core's error text.
    pub async fn request_binary(method: &str, path: &str, accept: &str) -> Result<Vec<u8>, String> {
        let r = fetch_keyed(method, path, None, accept, None).await?;
        if !r.ok() { return Err(error_text(r.status(), &text(&r).await)); }
        let buf = JsFuture::from(r.array_buffer().map_err(js_err)?).await.map_err(|e| format!("network error: {}", js_err(e)))?;
        Ok(Uint8Array::new(&buf).to_vec())
    }

    pub fn call_binary<S: 'static>(h: &AppHandle<S>, method: &'static str, path: String, accept: &'static str, done: BytesDone<S>) {
        let h = h.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let r = request_binary(method, &path, accept).await;
            h.update(move |s, tx| done(s, r, tx));
        });
    }

    pub fn call_detailed<S: 'static>(h: &AppHandle<S>, method: &'static str, path: String, body: Option<Value>, key: String, done: DetailedDone<S>) {
        let h = h.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let r: Result<Value, ApiError> = async {
                let response = fetch_keyed(method, &path, body.as_ref(), "application/json", Some(&key)).await?;
                let t = text(&response).await;
                if !response.ok() { return Err(ApiError::http(response.status(), &t)); }
                if t.is_empty() { Ok(Value::Null) } else { serde_json::from_str(&t).map_err(|e| ApiError::from(e.to_string())) }
            }.await;
            h.update(move |s, tx| done(s, r, tx));
        });
    }

    pub fn call_detailed_plain<S: 'static>(h: &AppHandle<S>, method: &'static str, path: String, body: Option<Value>, done: DetailedDone<S>) {
        let h = h.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let r: Result<Value, ApiError> = async {
                let response = fetch_keyed(method, &path, body.as_ref(), "application/json", None).await?;
                let t = text(&response).await;
                if !response.ok() { return Err(ApiError::http(response.status(), &t)); }
                if t.is_empty() { Ok(Value::Null) } else { serde_json::from_str(&t).map_err(|e| ApiError::from(e.to_string())) }
            }.await;
            h.update(move |s, tx| done(s, r, tx));
        });
    }

    /// A media URL the browser can play. It is same-origin through the host proxy, which adds Core's token;
    /// HTML media elements cannot send custom headers, so none are returned.
    pub fn media_url(path: &str) -> Result<(String, Vec<(String, String)>), String> {
        let base = WEB_BASE.lock().ok().and_then(|b| b.clone()).or_else(web_origin)
            .ok_or_else(|| "no browser origin for video".to_owned())?;
        Ok((format!("{base}{path}"), Vec::new()))
    }

    /// The page's own WebSocket URL (or the PWA Connect address); the host proxies `/api/*` and adds Core's token.
    pub fn socket_url(path: &str) -> Result<String, String> {
        let win = web_sys::window().ok_or("no window")?;
        let loc = win.location();
        let scheme = if loc.protocol().map_err(|_| "no location protocol")? == "https:" { "wss" } else { "ws" };
        let host = loc.host().map_err(|_| "no location host")?;
        let base = WEB_BASE.lock().ok().and_then(|b| b.clone());
        if let Some(base) = base {
            let secure = base.starts_with("https://");
            let rest = base.trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/');
            return Ok(format!("{}://{rest}{path}", if secure { "wss" } else { "ws" }));
        }
        Ok(format!("{scheme}://{host}{path}"))
    }

    pub fn call<S: 'static>(h: &AppHandle<S>, method: &'static str, path: String, body: Option<Value>, done: Done<S>) {
        call_keyed(h, method, path, body, None, done)
    }

    pub fn call_keyed<S: 'static>(h: &AppHandle<S>, method: &'static str, path: String, body: Option<Value>, key: Option<String>, done: Done<S>) {
        let h = h.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let r = request_keyed(method, &path, body.as_ref(), key.as_deref()).await;
            deliver(&h, done, r);
        });
    }

    /// Binary bodies are not wired for the browser yet (dictation is native only).
    pub fn call_raw<S: 'static>(h: &AppHandle<S>, method: &'static str, path: String, headers: Vec<(String, String)>, body: Option<Vec<u8>>, content_type: &'static str, done: Done<S>) {
        let h = h.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let r = raw(method, &path, &headers, body, content_type).await.map_err(|e| e.message);
            deliver(&h, done, r);
        });
    }

    /// Like `call_raw`, but keeps the API status/code so the recorder can classify lease loss.
    pub fn call_raw_detailed<S: 'static>(h: &AppHandle<S>, method: &'static str, path: String, headers: Vec<(String, String)>, body: Option<Vec<u8>>, content_type: &'static str, done: DetailedDone<S>) {
        let h = h.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let r = raw(method, &path, &headers, body, content_type).await;
            h.update(move |s, tx| done(s, r, tx));
        });
    }

    async fn raw(method: &str, path: &str, headers: &[(String, String)], body: Option<Vec<u8>>, content_type: &str) -> Result<Value, ApiError> {
        use wasm_bindgen::JsCast;
        let init = web_sys::RequestInit::new();
        init.set_method(method);
        let hdrs = web_sys::Headers::new().map_err(|e| ApiError::from(format!("{e:?}")))?;
        for (k, v) in headers { hdrs.set(k, v).map_err(|e| ApiError::from(format!("{e:?}")))?; }
        init.set_headers(&hdrs);
        if let Some(b) = body { let arr = js_sys::Uint8Array::from(&b[..]); init.set_body(&arr.buffer()); hdrs.set("content-type", content_type).ok(); }
        let w = web_sys::window().ok_or_else(|| ApiError::from("no window".to_string()))?;
        let path = base_url(path);
        let resp = wasm_bindgen_futures::JsFuture::from(w.fetch_with_str_and_init(&path, &init)).await.map_err(|e| ApiError::from(format!("{e:?}")))?;
        let resp: web_sys::Response = resp.dyn_into().map_err(|_| ApiError::from("unexpected fetch response".to_string()))?;
        let text = wasm_bindgen_futures::JsFuture::from(resp.text().map_err(|e| ApiError::from(format!("{e:?}")))?).await.map_err(|e| ApiError::from(format!("{e:?}")))?;
        let text = text.as_string().unwrap_or_default();
        if !resp.ok() { return Err(ApiError::http(resp.status(), &text)); }
        if text.is_empty() { Ok(Value::Null) } else { serde_json::from_str(&text).map_err(|e| ApiError::from(e.to_string())) }
    }

    pub fn call_bytes<S: 'static>(h: &AppHandle<S>, method: &'static str, path: String, content_type: &'static str, bytes: Vec<u8>, done: Done<S>) {
        let h = h.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let r: Result<Value, String> = async {
                let w = web_sys::window().ok_or("no window")?;
                let headers = web_sys::Headers::new().map_err(js_err)?;
                headers.set("accept", "application/json").map_err(js_err)?;
                headers.set("content-type", content_type).map_err(js_err)?;
                let init = web_sys::RequestInit::new();
                init.set_method(method);
                let body = Uint8Array::from(bytes.as_slice());
                init.set_body(body.as_ref());
                init.set_headers(&headers);
                let path = base_url(&path);
                let resp = JsFuture::from(w.fetch_with_str_and_init(&path, &init)).await.map_err(|e| format!("network error: {}", js_err(e)))?;
                let resp = resp.dyn_into::<web_sys::Response>().map_err(|_| "unexpected fetch response".to_owned())?;
                let t = text(&resp).await;
                if !resp.ok() { return Err(error_text(resp.status(), &t)); }
                if t.is_empty() { Ok(Value::Null) } else { serde_json::from_str(&t).map_err(|e| e.to_string()) }
            }.await;
            deliver(&h, done, r);
        });
    }

    fn response_headers(res: &web_sys::Response) -> Vec<(String, String)> {
        let headers = res.headers();
        ["x-nexus-ack-text"].iter().filter_map(|name| headers.get(name).ok().flatten().map(|value| ((*name).to_owned(), value))).collect()
    }

    pub fn open_stream<S: 'static>(h: &AppHandle<S>, path: String, cancel: Arc<AtomicBool>, on: StreamFn<S>) {
        let h = h.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let send = |m: StreamMsg| { let on = on.clone(); h.update(move |s, tx| on(s, m, tx)) };
            let r: Result<(), String> = async {
                let res = fetch("GET", &path, None, "text/event-stream").await?;
                if !res.ok() { let status = res.status(); let t = text(&res).await; return Err(error_text(status, &t)); }
                let status = res.status();
                send(StreamMsg::Open { status, headers: response_headers(&res) });
                if status == 204 { return Ok(()); }
                let body = res.body().ok_or("no stream body")?;
                let reader: web_sys::ReadableStreamDefaultReader = body.get_reader().unchecked_into();
                loop {
                    if cancel.load(Ordering::SeqCst) { let _ = reader.cancel(); return Ok(()); }
                    let chunk = JsFuture::from(reader.read()).await.map_err(|e| format!("stream broke: {}", js_err(e)))?;
                    if Reflect::get(&chunk, &"done".into()).ok().and_then(|v| v.as_bool()).unwrap_or(true) { return Ok(()); }
                    let value: Uint8Array = Reflect::get(&chunk, &"value".into()).map_err(js_err)?.unchecked_into();
                    send(StreamMsg::Data(value.to_vec()));
                }
            }.await;
            send(StreamMsg::End(r.err()));
        });
    }


    pub fn open_post_stream<S: 'static>(h: &AppHandle<S>, path: String, body: Value, cancel: Arc<AtomicBool>, on: StreamFn<S>) {
        let h = h.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let send = |m: StreamMsg| { let on = on.clone(); h.update(move |s, tx| on(s, m, tx)) };
            let r: Result<(), String> = async {
                let res = fetch("POST", &path, Some(&body), "audio/wav").await?;
                if !res.ok() { let status = res.status(); let t = text(&res).await; return Err(error_text(status, &t)); }
                let status = res.status();
                send(StreamMsg::Open { status, headers: response_headers(&res) });
                if status == 204 { return Ok(()); }
                let body = res.body().ok_or("no audio body")?;
                let reader: web_sys::ReadableStreamDefaultReader = body.get_reader().unchecked_into();
                loop {
                    if cancel.load(Ordering::SeqCst) { let _ = reader.cancel(); return Ok(()); }
                    let chunk = JsFuture::from(reader.read()).await.map_err(|e| format!("stream broke: {}", js_err(e)))?;
                    if Reflect::get(&chunk, &"done".into()).ok().and_then(|v| v.as_bool()).unwrap_or(true) { return Ok(()); }
                    let value: Uint8Array = Reflect::get(&chunk, &"value".into()).map_err(js_err)?.unchecked_into();
                    send(StreamMsg::Data(value.to_vec()));
                }
            }.await;
            send(StreamMsg::End(r.err()));
        });
    }

    pub fn after<S: 'static>(h: &AppHandle<S>, secs: f64, f: impl FnOnce(&mut S, &mut Tx) + Send + 'static) {
        let h = h.clone();
        wasm_bindgen_futures::spawn_local(async move { sleep(secs).await; h.update(f); });
    }

    pub fn start_sync<S: 'static>(h: AppHandle<S>, resync: Arc<AtomicBool>, apply: fn(&mut S, SyncMsg, &mut Tx), coalesce: fn(&mut S) -> bool) {
        wasm_bindgen_futures::spawn_local(async move {
            let send = |m: SyncMsg| send_sync(&h, m, apply, coalesce);
            let mut failures = 0usize;
            let mut ever_live = false;
            let mut cursor: Option<String> = None;
            let mut pid: Option<i64> = None;
            send(SyncMsg::Connecting);
            loop {
                let r: Result<(), String> = async {
                    if RESUME.swap(false, Ordering::SeqCst) { cursor = None; failures = 0; }
                    if RECONNECT.swap(false, Ordering::SeqCst) { cursor = None; }
                    let info = request("GET", "/api/info", None).await?;
                    send(SyncMsg::Info(info.clone()));
                    let now = info.get("pid").and_then(Value::as_i64);
                    if pid.is_some() && now != pid { cursor = None; }
                    pid = now;
                    // A different API major halts here: only /api/info is sent until Core changes.
                    if let crate::alerts::Compat::Incompatible { major, minor, client_older } = crate::alerts::compat_of(info.get("api_version")) {
                        send(SyncMsg::Incompatible { core: format!("{major}.{minor}"), client_older });
                        sleep(2.0).await;
                        return Ok(());
                    }
                    let resync_now = take_resync(&resync);
                    if needs_snapshot(cursor.as_deref(), resync_now) {
                        let snap = request("GET", "/api/snapshot?message_limit=1", None).await?;
                        cursor = snap["watermark"]["head_cursor"].as_str().map(str::to_owned);
                        send(SyncMsg::Snapshot(snap));
                    }
                    let q = cursor.as_deref().map(|c| format!("?cursor={}", js_sys::encode_uri_component(c))).unwrap_or_default();
                    let res = fetch("GET", &format!("/api/event{q}"), None, "text/event-stream").await?;
                    if !res.ok() {
                        let status = res.status();
                        let t = text(&res).await;
                        if matches!(status, 400 | 409 | 410) { cursor = None; }
                        return Err(error_text(status, &t));
                    }
                    let body = res.body().ok_or("no stream body")?;
                    let reader: web_sys::ReadableStreamDefaultReader = body.get_reader().unchecked_into();
                    let mut buf: Vec<u8> = Vec::new();
                    let (mut ev, mut data) = (String::new(), String::new());
                    loop {
                        if RECONNECT.load(Ordering::SeqCst) { cursor = None; let _ = reader.cancel(); return Ok(()); }
                        let chunk = JsFuture::from(reader.read()).await.map_err(|e| format!("stream broke: {}", js_err(e)))?;
                        if Reflect::get(&chunk, &"done".into()).ok().and_then(|v| v.as_bool()).unwrap_or(true) { return Ok(()); }
                        let value: Uint8Array = Reflect::get(&chunk, &"value".into()).map_err(js_err)?.unchecked_into();
                        buf.extend(value.to_vec());
                        while let Some(nl) = buf.iter().position(|&b| b == b'\n') {
                            let raw: Vec<u8> = buf.drain(..=nl).collect();
                            let line = String::from_utf8_lossy(&raw[..raw.len() - 1]).trim_end_matches('\r').to_owned();
                            if line.is_empty() {
                                if !data.is_empty() {
                                    match ev.as_str() {
                                        "server.connected" => { failures = 0; ever_live = true; send(SyncMsg::Live(stream_id(&data))) }
                                        "bus.overflow" => { cursor = None; let _ = reader.cancel(); return Err("event stream overflow".into()) }
                                        _ => if let Ok(v) = serde_json::from_str::<Value>(&data) {
                                            if let Some(c) = v.get("cursor").and_then(Value::as_str) { cursor = Some(c.to_owned()); }
                                            send(SyncMsg::Event(v));
                                        },
                                    }
                                }
                                ev.clear();
                                data.clear();
                                if resync.load(Ordering::SeqCst) { cursor = None; let _ = reader.cancel(); return Ok(()); }
                            } else if let Some(x) = line.strip_prefix("event:") {
                                ev = x.trim().to_owned();
                            } else if let Some(x) = line.strip_prefix("data:") {
                                if !data.is_empty() { data.push('\n'); }
                                data.push_str(x.strip_prefix(' ').unwrap_or(x));
                            }
                        }
                    }
                }.await;
                match r {
                    Ok(()) => sleep(0.3).await,
                    Err(e) => {
                        let wait = BACKOFF[failures.min(BACKOFF.len() - 1)];
                        failures += 1;
                        let msg = if (ever_live && failures < 3) || (!ever_live && failures < 2) {
                            SyncMsg::Reconnecting { attempt: failures, retry_in: wait, reason: e }
                        } else {
                            SyncMsg::Offline(e)
                        };
                        send(msg);
                        sleep_unless_resumed(wait).await;
                    }
                }
            }
        });
    }
}

pub use imp::{after, call, call_binary, call_bytes, call_detailed_plain, call_keyed, call_raw, call_raw_detailed, media_url, open_post_stream, open_stream, socket_url, start_sync};
#[cfg(not(target_arch = "wasm32"))]
pub use imp::{blocking, blocking_detailed};
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub use imp::home;

/// What a long-lived GET (a terminal's SSE stream) reports: opened, a chunk of its body, ended (with why).
pub enum StreamMsg {
    Open { status: u16, headers: Vec<(String, String)> },
    Data(Vec<u8>),
    End(Option<String>),
}

pub type StreamFn<S> = Arc<dyn Fn(&mut S, StreamMsg, &mut Tx) + Send + Sync>;

/// Fire a request and hand its result to `done` on the UI thread.
pub fn send<S: 'static>(
    h: &AppHandle<S>,
    method: &'static str,
    path: impl Into<String>,
    body: Option<Value>,
    done: impl FnOnce(&mut S, Result<Value, String>, &mut Tx) + Send + 'static,
) {
    call(h, method, path.into(), body, Box::new(done));
}

/// Fetch a binary response (a recording's `audio.wav`, its `transcript.txt`) and hand the bytes to `done`.
pub fn send_binary<S: 'static>(
    h: &AppHandle<S>,
    path: impl Into<String>,
    accept: &'static str,
    done: impl FnOnce(&mut S, Result<Vec<u8>, String>, &mut Tx) + Send + 'static,
) {
    call_binary(h, "GET", path.into(), accept, Box::new(done));
}

/// Fire a request and keep Core's error status and JSON body (the file route's 415 names the reason).
pub fn send_detailed<S: 'static>(
    h: &AppHandle<S>,
    method: &'static str,
    path: impl Into<String>,
    body: Option<Value>,
    done: impl FnOnce(&mut S, Result<Value, ApiError>, &mut Tx) + Send + 'static,
) {
    call_detailed_plain(h, method, path.into(), body, Box::new(done));
}

/// Fire a request with a non-JSON body (a WAV, say) and hand its JSON answer to `done`.
pub fn send_bytes<S: 'static>(
    h: &AppHandle<S>,
    method: &'static str,
    path: String,
    content_type: &'static str,
    bytes: Vec<u8>,
    done: impl FnOnce(&mut S, Result<Value, String>, &mut Tx) + Send + 'static,
) {
    call_bytes(h, method, path, content_type, bytes, Box::new(done));
}

/// A mutation that needs an `Idempotency-Key` (Git actions): one fresh key per call, so a retry is a new request.
pub fn send_keyed<S: 'static>(
    h: &AppHandle<S>,
    method: &'static str,
    path: impl Into<String>,
    body: Option<Value>,
    done: impl FnOnce(&mut S, Result<Value, String>, &mut Tx) + Send + 'static,
) {
    call_keyed(h, method, path.into(), body, Some(new_key()), Box::new(done));
}

fn new_key() -> String {
    use std::sync::atomic::AtomicU64;
    static N: AtomicU64 = AtomicU64::new(0);
    format!("rune-{:x}-{}", (crate::fmt::now() * 1000.0) as u64, N.fetch_add(1, Ordering::Relaxed))
}

pub fn send_keyed_detailed<S: 'static>(h: &AppHandle<S>, method: &'static str, path: impl Into<String>, body: Option<Value>, done: impl FnOnce(&mut S, Result<Value, ApiError>, &mut Tx) + Send + 'static) {
    imp::call_detailed(h, method, path.into(), body, new_key(), Box::new(done));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resync_is_taken_even_when_the_cursor_is_already_gone() {
        let resync = AtomicBool::new(true);
        assert!(needs_snapshot(None, take_resync(&resync)), "a missing cursor asks for a snapshot");
        assert!(!resync.load(Ordering::SeqCst), "the resync request is consumed, not left set for the next stream");
        assert!(!needs_snapshot(Some("log_abc:1"), take_resync(&resync)), "a cursor and no resync continue the stream");
    }
}
