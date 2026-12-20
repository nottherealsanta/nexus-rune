//! Nexus browser state and controls (NSH's `browser-window.ts`, `browser-status.ts`, and
//! `browserSessions` in `store.ts`/`reduce.ts`): per-session browser usage and Chrome grant,
//! window state, and the show/hide/front actions used by browser panes.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::app::State;
use crate::net;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrowserSession {
    pub browsers: Vec<String>,
    pub chrome_granted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserWindowState {
    Stopped,
    Minimized,
    Normal,
    Headless,
}

impl BrowserWindowState {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "stopped" => Some(Self::Stopped),
            "minimized" => Some(Self::Minimized),
            "normal" => Some(Self::Normal),
            "headless" => Some(Self::Headless),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusyAction {
    Show,
    Hide,
    Front,
}

#[derive(Default)]
pub struct BrowserUi {
    pub sessions: HashMap<String, BrowserSession>,
    pub in_flight: HashSet<String>,
    pub window: Option<BrowserWindowState>,
    pub extension: bool,
    pub extension_connected: bool,
    pub busy: Option<BusyAction>,
    /// The event stream Core accepted as a browser viewer client, if registration succeeded.
    pub registered_stream: Option<String>,
    /// The last viewer registration POST failed; the next `server.connected` retries it.
    pub register_failed: bool,
}

/// Read which browsers a session has used and whether it holds the Chrome grant.
pub fn load_session(s: &mut State, id: &str) {
    if id.is_empty() || s.browser.in_flight.contains(id) {
        return;
    }
    s.browser.in_flight.insert(id.to_owned());
    let sid = id.to_owned();
    net::send(&s.handle, "GET", format!("/api/session/{sid}/browser"), None, move |s: &mut State, r, _| {
        s.browser.in_flight.remove(&sid);
        if let Ok(v) = r {
            let browsers = v["browsers"].as_array().into_iter().flatten()
                .filter_map(Value::as_str).map(str::to_owned).collect();
            let chrome_granted = v["chrome_granted"].as_bool().unwrap_or(false);
            s.browser.sessions.insert(sid, BrowserSession { browsers, chrome_granted });
            s.model.bump();
            refresh_window(s);
        }
    });
}

/// Read the current Nexus browser window state (`GET /api/browser`).
pub fn refresh_window(s: &mut State) {
    net::send(&s.handle, "GET", "/api/browser", None, |s: &mut State, r, _| {
        if let Ok(v) = r {
            receive_window(s, &v);
        }
    });
}

/// Fold `GET /api/browser` or a `browser.window` event into state.
pub fn receive_window(s: &mut State, d: &Value) {
    let mut changed = false;
    if let Some(w) = d.get("window").and_then(Value::as_str).and_then(BrowserWindowState::parse) {
        if s.browser.window != Some(w) {
            s.browser.window = Some(w);
            changed = true;
        }
    }
    if let Some(ext) = d.get("extension").and_then(Value::as_bool) {
        if s.browser.extension != ext {
            s.browser.extension = ext;
            changed = true;
        }
    }
    if let Some(conn) = d.get("extension_connected").and_then(Value::as_bool) {
        if s.browser.extension_connected != conn {
            s.browser.extension_connected = conn;
            changed = true;
        }
    }
    if changed {
        s.model.bump();
    }
}

/// Handle `browser.session`, `browser.window`, and `session.deleted` stream events.
pub fn apply_event(s: &mut State, ty: &str, owner: Option<&str>, data: &Value) {
    match ty {
        "browser.session" => {
            let id = data.get("session_id").and_then(Value::as_str).or(owner);
            if let Some(id) = id.filter(|x| !x.is_empty()) {
                let browsers = data["browsers"].as_array().into_iter().flatten()
                    .filter_map(Value::as_str).map(str::to_owned).collect();
                let chrome_granted = data["chrome_granted"].as_bool().unwrap_or(false);
                s.browser.sessions.insert(id.to_owned(), BrowserSession { browsers, chrome_granted });
                s.model.bump();
            }
        }
        "browser.window" => receive_window(s, data),
        "browser.activity" => {
            #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
            crate::browser_live::viewer::apply_activity(s, data);
        }
        "session.deleted" => {
            if let Some(id) = data.get("id").and_then(Value::as_str).or(owner) {
                s.browser.sessions.remove(id);
            }
        }
        _ => {}
    }
}

pub fn show_window(s: &mut State, tab: Option<String>) {
    if s.browser.busy.is_some() {
        return;
    }
    s.browser.busy = Some(BusyAction::Show);
    let body = tab.map(|t| json!({ "tab": t })).unwrap_or_else(|| json!({}));
    net::send(&s.handle, "POST", "/api/browser/show", Some(body), |s: &mut State, r, _| {
        s.browser.busy = None;
        if let Err(e) = r {
            s.notice = Some(e);
        }
        refresh_window(s);
    });
}

pub fn hide_window(s: &mut State) {
    if s.browser.busy.is_some() {
        return;
    }
    s.browser.busy = Some(BusyAction::Hide);
    net::send(&s.handle, "POST", "/api/browser/hide", Some(json!({})), |s: &mut State, r, _| {
        s.browser.busy = None;
        if let Err(e) = r {
            s.notice = Some(e);
        }
        refresh_window(s);
    });
}

pub fn bring_front(s: &mut State, tab_id: String) {
    if s.browser.busy.is_some() {
        return;
    }
    s.browser.busy = Some(BusyAction::Front);
    net::send(
        &s.handle,
        "POST",
        format!("/api/browser/tabs/{}/front", crate::panes::encode(&tab_id)),
        Some(json!({})),
        |s: &mut State, r, _| {
            s.browser.busy = None;
            if let Err(e) = r {
                s.notice = Some(e);
            }
        },
    );
}
