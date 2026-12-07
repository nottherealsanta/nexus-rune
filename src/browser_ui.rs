//! Nexus browser controls in the header (NSH's `BrowserChip`, `browser-window.ts`,
//! `browser-status.ts`, and `browserSessions` in `store.ts`/`reduce.ts`): shown when the viewed
//! session has used a browser or holds a Chrome grant.

use std::collections::{HashMap, HashSet};

use rune::{El, Tx, el, row, text};
use serde_json::{Value, json};

use crate::app::{Centre, State};
use crate::net;
use crate::resources::BrowserTab;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED};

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
    Take,
    HandBack,
}

#[derive(Default)]
pub struct BrowserUi {
    pub sessions: HashMap<String, BrowserSession>,
    pub in_flight: HashSet<String>,
    pub window: Option<BrowserWindowState>,
    pub extension: bool,
    pub extension_connected: bool,
    pub busy: Option<BusyAction>,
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

pub fn take_control(s: &mut State, tab_id: String) {
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    if s.live_browser.surface(&tab_id).is_some() {
        if s.browser.busy.is_some() { return; }
        s.browser.busy = Some(BusyAction::Take);
        net::send(&s.handle, "POST", format!("/api/browser/tabs/{}/control", crate::panes::encode(&tab_id)),
            Some(json!({ "action": "take" })), |s: &mut State, r, _| {
                s.browser.busy = None;
                if let Err(e) = r { s.notice = Some(e); }
                crate::resources::load(s);
            });
        return;
    }
    if s.browser.busy.is_some() {
        return;
    }
    s.browser.busy = Some(BusyAction::Take);
    let body = json!({ "tab": tab_id });
    net::send(&s.handle, "POST", "/api/browser/show", Some(body), move |s: &mut State, r, _| {
        refresh_window(s);
        if let Err(e) = r {
            s.browser.busy = None;
            s.notice = Some(e);
            return;
        }
        net::send(
            &s.handle,
            "POST",
            format!("/api/browser/tabs/{}/control", crate::panes::encode(&tab_id)),
            Some(json!({ "action": "take" })),
            |s: &mut State, r, _| {
                s.browser.busy = None;
                if let Err(e) = r {
                    s.notice = Some(e);
                }
                crate::resources::load(s);
            },
        );
    });
}

pub fn hand_back(s: &mut State, tab_id: String) {
    if s.browser.busy.is_some() {
        return;
    }
    s.browser.busy = Some(BusyAction::HandBack);
    net::send(
        &s.handle,
        "POST",
        format!("/api/browser/tabs/{}/control", crate::panes::encode(&tab_id)),
        Some(json!({ "action": "release" })),
        |s: &mut State, r, _| {
            s.browser.busy = None;
            if let Err(e) = r {
                s.notice = Some(e);
            }
            crate::resources::load(s);
        },
    );
}

pub fn revoke_chrome(s: &mut State, id: String) {
    if let Some(held) = s.browser.sessions.get_mut(&id) {
        held.chrome_granted = false;
        s.model.bump();
    }
    net::send(&s.handle, "DELETE", format!("/api/session/{id}/browser/chrome"), None, move |s: &mut State, r, _| {
        if let Err(e) = r {
            s.notice = Some(e);
            load_session(s, &id);
        }
    });
}

/// Core's host when it is not this machine, so the browser action can say the window opens there.
pub fn core_host_elsewhere() -> Option<String> {
    let base = net::current_core_url()?;
    core_host_elsewhere_from(&base)
}

fn core_host_elsewhere_from(base: &str) -> Option<String> {
    let after_scheme = base.split_once("://").map(|(_, rest)| rest).unwrap_or(base);
    let authority = after_scheme.split('/').next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map(|(_, hp)| hp).unwrap_or(authority);
    let host = if host_port.starts_with('[') {
        host_port.split(']').next().map(|h| h.trim_start_matches('['))?
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    (!host.is_empty() && !matches!(host, "127.0.0.1" | "::1" | "localhost")).then(|| host.to_owned())
}

fn chip_button(
    key: &'static str,
    label: String,
    a11y: String,
    tip: String,
    color: rune::Color,
    disabled: bool,
    t: &Tokens,
    on_press: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let mut b = el()
        .key(key)
        .h(28.0)
        .px(8.0)
        .radius(3.0)
        .center()
        .role("button")
        .label(a11y)
        .help(tip)
        .disabled(disabled)
        .opacity(if disabled { 0.5 } else { 1.0 })
        .child(text(label).font(BASE_MED).color(color));
    if !disabled {
        b = b.hover_fill(t.hover).on_press_tx(on_press);
    }
    b
}

/// The header's browser chip (`BrowserChip` in NSH's `header.tsx`), shown when the viewed session
/// has used a browser or holds a Chrome grant.
pub fn chip(s: &State, t: &Tokens, window_w: f32) -> Option<El> {
    if s.centre != Centre::Session {
        return None;
    }
    let sid = s.model.selected()?;
    let info = s.browser.sessions.get(sid)?;
    if info.browsers.is_empty() && !info.chrome_granted {
        return None;
    }

    let uses_nexus = info.browsers.iter().any(|b| b == "nexus");
    let chrome = info.chrome_granted || info.browsers.iter().any(|b| b == "chrome");
    let compact = window_w < 1100.0;

    let tabs: Vec<&BrowserTab> = s.resources.tabs.iter().filter(|tab| tab.session == sid).collect();
    let nexus_tab = tabs.iter().rev().find(|tab| tab.browser == "nexus").copied();
    let chrome_tab = tabs.iter().rev().find(|tab| tab.browser == "chrome").copied();
    let controlled_tab = tabs.iter().rev().find(|tab| tab.browser == "nexus" && tab.controller == "user").copied();
    let controlled = controlled_tab.is_some();

    let remote_note = core_host_elsewhere()
        .map(|h| format!(" It opens on Core's machine ({h})."))
        .unwrap_or_default();

    let nexus_reason = match s.browser.window {
        Some(BrowserWindowState::Headless) => Some("The browser runs headless on Core's machine"),
        Some(BrowserWindowState::Stopped) => Some("The Nexus browser is not running"),
        _ => None,
    };
    let chrome_reason = if chrome_tab.is_some() { None } else { Some("No Chrome tab is open for this session") };
    let take_reason = nexus_reason.or_else(|| {
        if nexus_tab.is_some() { None } else { Some("No Nexus tab is open for this session") }
    });
    let busy = s.browser.busy;

    let mut r = row().key("browser-chip").center_y().gap(4.0).pr(4.0);

    if uses_nexus {
        let (label, key, font, color) = if controlled {
            ("You have control", "browser-chip-control", BASE_MED, t.info)
        } else {
            (if compact { "Nexus" } else { "Nexus browser" }, "browser-chip-nexus", BASE, t.muted)
        };
        r = r.child(text(label).font(font).color(color).key(key));

        if let Some(ctab) = controlled_tab {
            let tid = ctab.id.clone();
            let label = if busy == Some(BusyAction::HandBack) { "Handing back…" } else { "Hand back" };
            r = r.child(chip_button(
                "browser-chip-handback",
                label.into(),
                "Hand the browser back".into(),
                format!("Hand back{remote_note}"),
                t.info,
                busy.is_some(),
                t,
                move |s, _| hand_back(s, tid.clone()),
            ));
        } else {
            let show_label = if busy == Some(BusyAction::Show) {
                "Showing…"
            } else if compact {
                "Show"
            } else {
                "Show browser"
            };
            let show_a11y = match nexus_reason {
                Some(why) => format!("Show browser: {why}"),
                None => "Show browser".into(),
            };
            let show_tip = format!("{}{remote_note}", nexus_reason.unwrap_or("Show browser"));
            let show_tid = nexus_tab.map(|tab| tab.id.clone());
            r = r.child(chip_button(
                "browser-chip-show",
                show_label.into(),
                show_a11y,
                show_tip,
                t.muted,
                nexus_reason.is_some() || busy.is_some(),
                t,
                move |s, _| show_window(s, show_tid.clone()),
            ));

            if s.browser.window == Some(BrowserWindowState::Normal) {
                let hide_label = if busy == Some(BusyAction::Hide) { "Hiding…" } else { "Hide" };
                r = r.child(chip_button(
                    "browser-chip-hide",
                    hide_label.into(),
                    "Hide the Nexus browser".into(),
                    format!("Hide{remote_note}"),
                    t.muted,
                    busy.is_some(),
                    t,
                    |s, _| hide_window(s),
                ));
            }

            let take_label = if busy == Some(BusyAction::Take) {
                "Taking…"
            } else if compact {
                "Control"
            } else {
                "Take control"
            };
            let take_a11y = match take_reason {
                Some(why) => format!("Take control: {why}"),
                None => "Take control".into(),
            };
            let take_tip = format!(
                "{}{remote_note}",
                take_reason.unwrap_or("Take control of the page (and show the browser)")
            );
            let take_tid = nexus_tab.map(|tab| tab.id.clone());
            r = r.child(chip_button(
                "browser-chip-take",
                take_label.into(),
                take_a11y,
                take_tip,
                t.muted,
                take_reason.is_some() || busy.is_some(),
                t,
                move |s, _| {
                    if let Some(id) = take_tid.clone() {
                        take_control(s, id);
                    }
                },
            ));
        }
        // Rune's tab pane: NSH reserves the browser tab kind but has no pane to open; this is the way in.
        if let Some(tab) = nexus_tab {
            let tid = tab.id.clone();
            r = r.child(chip_button(
                "browser-chip-open",
                if compact { "Tab" } else { "Open tab" }.into(),
                "Open this browser tab in a pane".into(),
                "Open the browser tab in a tab pane".into(),
                t.muted,
                false,
                t,
                move |s, _| crate::browser_pane::open(s, &tid),
            ));
        }
    }

    if chrome {
        let chrome_label = if compact { "Chrome" } else { "Your Chrome" };
        r = r.child(text(chrome_label).font(BASE).color(t.warning).key("browser-chip-chrome"));
        let front_label = if busy == Some(BusyAction::Front) {
            "Opening…"
        } else if compact {
            "Front"
        } else {
            "Bring to front"
        };
        let front_a11y = match chrome_reason {
            Some(why) => format!("Bring to front: {why}"),
            None => "Bring to front".into(),
        };
        let front_tip = format!("{}{remote_note}", chrome_reason.unwrap_or("Bring to front"));
        let front_tid = chrome_tab.map(|tab| tab.id.clone());
        r = r.child(chip_button(
            "browser-chip-front",
            front_label.into(),
            front_a11y,
            front_tip,
            t.warning,
            chrome_reason.is_some() || busy.is_some(),
            t,
            move |s, _| {
                if let Some(id) = front_tid.clone() {
                    bring_front(s, id);
                }
            },
        ));

        if info.chrome_granted {
            let sid = sid.to_owned();
            r = r.child(chip_button(
                "browser-revoke",
                "Revoke".into(),
                "Revoke Chrome for this session".into(),
                "Revoke Chrome for this session".into(),
                t.warning,
                false,
                t,
                move |s, _| revoke_chrome(s, sid.clone()),
            ));
        }
    }

    Some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_host_elsewhere_detects_remote_hosts_and_skips_loopback() {
        assert_eq!(core_host_elsewhere_from("http://127.0.0.1:4096"), None);
        assert_eq!(core_host_elsewhere_from("http://localhost:4096"), None);
        assert_eq!(core_host_elsewhere_from("http://[::1]:4096"), None);
        assert_eq!(core_host_elsewhere_from("https://workstation.tailnet.ts.net:4096"), Some("workstation.tailnet.ts.net".into()));
    }
}
