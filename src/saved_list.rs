//! The phone's Sessions list as it was last seen, drawn at the next start before Core answers.
//!
//! Only what the list draws is stored: ids, titles, project names, statuses, times and which sessions wait on
//! you. No messages, commands, paths or arguments. The copy is bounded, versioned and tied to one Core; the
//! first live snapshot replaces it.
use serde_json::{Value, json};

use crate::app::State;
use crate::model::Model;

const VERSION: u64 = 1;
const MAX_BYTES: usize = 128 * 1024;
const MAX_ROOTS: usize = 200;
const MAX_TITLE: usize = 200;
/// Seconds between writes while the list keeps changing.
const EVERY: f64 = 3.0;
#[cfg(target_arch = "wasm32")]
const KEY: &str = "nexus.rune.sessions";

#[derive(Default)]
pub struct SavedList {
    /// The list on screen is the stored one; no live snapshot has arrived yet.
    pub showing: bool,
    version: u64,
    at: f64,
    written: String,
}

fn activity(x: &crate::model::Session) -> f64 { x.updated.max(x.last_user) }

/// The stored form of the list, at most [`MAX_BYTES`].
pub fn encode(m: &Model, core: &str) -> Option<String> {
    let mut roots: Vec<_> = m.sessions.values().filter(|x| x.parent_id.is_none() && !x.archived).collect();
    roots.sort_by(|a, b| activity(b).total_cmp(&activity(a)).then(a.id.cmp(&b.id)));
    let mut keep = roots.len().min(MAX_ROOTS);
    loop {
        let kept: std::collections::HashSet<&str> = roots[..keep].iter().map(|x| x.id.as_str()).collect();
        let rows: Vec<_> = m.sessions.values().filter(|x| !x.archived && kept.contains(m.root_of(&x.id))).collect();
        let sessions: Vec<Value> = rows.iter().map(|x| json!({
            "id": x.id, "project_id": x.project_id, "parent_id": x.parent_id, "kind": x.kind,
            "title": x.title.chars().take(MAX_TITLE).collect::<String>(),
            "status": if m.busy(&x.id) && x.status != "failed" { "busy" } else { x.status.as_str() },
            "updated": x.updated, "last_user_message_at": x.last_user, "created": x.created,
        })).collect();
        let projects: Vec<Value> = m.projects.values().map(|p| json!({
            "id": p.id, "name": p.name, "position": p.position, "status": p.status, "created": p.created,
        })).collect();
        let waiting: Vec<&str> = rows.iter().filter(|x| m.waiting(&x.id)).map(|x| x.id.as_str()).collect();
        let text = json!({"v": VERSION, "core": core, "projects": projects, "sessions": sessions, "waiting": waiting}).to_string();
        if text.len() <= MAX_BYTES { return Some(text); }
        if keep == 0 { return None; }
        keep /= 2;
    }
}

/// Draw a stored list. Anything unreadable, of another version or from another Core is ignored.
pub fn restore(s: &mut State, text: &str, core: &str) -> bool {
    if s.model.generation.is_some() || text.len() > MAX_BYTES { return false; }
    let Ok(v) = serde_json::from_str::<Value>(text) else { return false };
    if v["v"].as_u64() != Some(VERSION) || v["core"].as_str() != Some(core) { return false; }
    let rows = |name: &str| v[name].as_array().filter(|a| a.iter().all(|x| x["id"].as_str().is_some_and(|id| !id.is_empty())));
    let (Some(projects), Some(sessions)) = (rows("projects"), rows("sessions")) else { return false };
    if sessions.is_empty() { return false; }
    s.model.apply_snapshot(&json!({"projects": projects, "sessions": sessions}));
    s.model.saved_waiting = v["waiting"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    // The project the first live snapshot will open.
    s.project = s.model.ordered_projects().into_iter().find(|p| !s.model.roots_of(&p.id, false).is_empty()).map(|p| p.id.clone());
    s.saved_list.showing = true;
    s.splash.skip();
    true
}

/// At start, on a phone-sized web page.
pub fn load(s: &mut State) {
    #[cfg(target_arch = "wasm32")]
    {
        let width = web_sys::window().and_then(|w| w.inner_width().ok()).and_then(|w| w.as_f64()).unwrap_or(0.0);
        if !crate::phone::is_phone(width as f32) { return; }
        let Some(text) = storage("getItem", &[KEY.into()]).and_then(|v| v.as_string()) else { return };
        let Some(core) = crate::net::current_core_url() else { return };
        s.phone_layout.set(true);
        if !restore(s, &text, &core) { let _ = storage("removeItem", &[KEY.into()]); }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = s;
}

/// Keep the stored copy current while live. Called every frame.
pub fn poll(s: &mut State) {
    if !s.is_phone() || s.conn != crate::model::Conn::Live || s.model.generation.is_none() { return; }
    let now = crate::fmt::now();
    if s.saved_list.version == s.model.version || now - s.saved_list.at < EVERY { return; }
    s.saved_list.version = s.model.version;
    s.saved_list.at = now;
    let Some(text) = crate::net::current_core_url().and_then(|core| encode(&s.model, &core)) else { return };
    if text == s.saved_list.written { return; }
    #[cfg(target_arch = "wasm32")]
    let _ = storage("setItem", &[KEY.into(), text.as_str().into()]);
    s.saved_list.written = text;
}

/// Core no longer accepts this client: neither keep nor show what it said before.
pub fn forget(s: &mut State) {
    #[cfg(target_arch = "wasm32")]
    let _ = storage("removeItem", &[KEY.into()]);
    s.saved_list.written.clear();
    if std::mem::take(&mut s.saved_list.showing) {
        s.model.apply_snapshot(&json!({}));
        s.project = None;
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn storage(method: &str, args: &[wasm_bindgen::JsValue]) -> Option<wasm_bindgen::JsValue> {
    use wasm_bindgen::{JsCast, JsValue};
    let storage = js_sys::Reflect::get(&JsValue::from(web_sys::window()?), &JsValue::from_str("localStorage")).ok()?;
    let f = js_sys::Reflect::get(&storage, &JsValue::from_str(method)).ok()?.dyn_into::<js_sys::Function>().ok()?;
    let list = js_sys::Array::new();
    for a in args { list.push(a); }
    f.apply(&storage, &list).ok()
}
