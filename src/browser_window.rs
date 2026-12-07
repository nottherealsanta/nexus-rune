//! `nexus-rune --browser-window`: the small browser-only window Core opens for TUI users
//! (plans/67-cef-browser.md §4.4). It reuses the live pane's viewer, frame receiver and input
//! code; this module only draws the tab strip, title/URL and controls around it.

use std::collections::HashSet;

use rune::{App, AppSpec, Chrome, Cx, El, Tx, col, el, row, text};

use crate::app::{self, State};
use crate::browser_pane;
use crate::browser_ui;
use crate::net::SyncMsg;
use crate::resources::{self, BrowserTab};
use crate::theme::tokens;
use crate::ui::{BASE, BASE_MED, META, MONO};

/// Printed by `nexus-rune --browser-window --probe`: Core uses it to check that a binary really
/// supports this mode before spawning a window (an old Rune would open the full app instead).
pub const PROBE: &str = "nexus-rune browser-window 1";

const SIZE: (f32, f32) = (1100.0, 760.0);

/// Startup selection and tab tracking for this window.
#[derive(Default)]
pub struct WindowState {
    /// The tab whose live surface is shown.
    pub selected: Option<String>,
    /// `NEXUS_BROWSER_TAB` from Core when it opened the window for a particular tab.
    preferred: Option<String>,
    /// Every tab id seen since launch, so a newly opened tab can be selected.
    seen: HashSet<String>,
    last_load: Option<f64>,
}

pub fn wants_window(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--browser-window")
}

/// Whether this process is Core's browser-only window rather than the full Rune app.
pub fn is_browser_window() -> bool {
    wants_window(&std::env::args().skip(1).collect::<Vec<_>>())
}

pub fn wants_probe(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--probe")
}

/// Run the browser-only window until it closes. `--probe` only reports support and returns.
pub fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if wants_probe(&args) {
        println!("{PROBE}");
        return;
    }
    let spec = AppSpec {
        min_size: Some((520.0, 400.0)),
        fonts: crate::fonts::FONTS,
        families: (crate::fonts::SANS, crate::fonts::MONO),
        poll: Some(poll),
        on_key: Some(crate::browser_comment::window_key),
        setup: Some(|s: &mut State, waker| {
            s.live_browser.waker = Some(waker.clone());
            s.image_cache = Some(rune::ImageCache::new(waker));
        }),
        ..AppSpec::new("Nexus Browser", SIZE, || unreachable!(), view)
    };
    let app = App::new(spec);
    let handle = app.handle();
    let init = handle.clone();
    let app = app
        .init(move || {
            let mut state = State::new(init);
            state.browser_window.preferred = std::env::var("NEXUS_BROWSER_TAB").ok().filter(|id| !id.is_empty());
            state
        })
        .on_ready(move |_| handle.update(|s, _| { start(s); place(s); }))
        // A normal titled window keeps the browser chrome simple (the title is "Nexus Browser").
        .chrome(Chrome { full_size_content: false, traffic_lights: None, drag_regions: false })
        .on_ime(crate::browser_live::surface::ime);
    app.run();
}

fn start(s: &mut State) {
    crate::net::init_target();
    crate::net::start_sync(s.handle.clone(), s.resync.clone(), on_sync);
    resources::load(s);
    s.browser_window.last_load = Some(s.now);
}

/// Core's `front`/`show` asks for a tab, or just for the window, to come forward.
fn on_sync(s: &mut State, message: SyncMsg, tx: &mut Tx) {
    if let SyncMsg::Event(value) = &message {
        let ty = value.get("type").and_then(serde_json::Value::as_str).unwrap_or("");
        if ty == "browser.front" {
            let data = value.get("data").unwrap_or(&serde_json::Value::Null);
            if let Some(tab) = data.get("tab").and_then(serde_json::Value::as_str).filter(|id| !id.is_empty()) {
                s.browser_window.selected = Some(tab.to_owned());
                s.browser_window.preferred = Some(tab.to_owned());
            }
            if data.get("activate").and_then(serde_json::Value::as_bool).unwrap_or(true) {
                s.handle.open();
            }
            s.model.bump();
        }
    }
    app::on_sync(s, message, tx);
}

fn window_tabs(s: &State) -> Vec<&BrowserTab> {
    s.resources.tabs.iter().filter(|tab| tab.browser == "nexus" && tab.mode != "chrome").collect()
}

/// Keep the selected tab if it still exists, else take the tab Core asked for once it appears,
/// else follow a new tab, else the newest known one. `preferred` survives polls where the tab
/// list has not arrived yet.
fn next_selection(selected: Option<String>, preferred: &mut Option<String>, seen: &HashSet<String>,
                  ids: &[String]) -> Option<String> {
    if let Some(selected) = selected.filter(|id| ids.contains(id)) {
        return Some(selected);
    }
    if let Some(wanted) = preferred.as_ref().filter(|id| ids.contains(*id)) {
        let chosen = wanted.clone();
        *preferred = None;
        return Some(chosen);
    }
    ids.iter().rev().find(|id| !seen.contains(*id)).cloned().or_else(|| ids.last().cloned())
}

pub fn poll(s: &mut State, _clock: f64, tx: &mut Tx) -> bool {
    s.now = crate::fmt::now();
    let mut changed = false;
    if s.browser_window.last_load.is_none_or(|at| s.now - at >= 1.0) {
        s.browser_window.last_load = Some(s.now);
        resources::load(s);
    }
    let ids: Vec<String> = window_tabs(s).iter().map(|tab| tab.id.clone()).collect();
    let selected = next_selection(s.browser_window.selected.clone(), &mut s.browser_window.preferred,
                                  &s.browser_window.seen, &ids);
    if s.browser_window.selected != selected {
        s.browser_window.selected = selected;
        s.model.bump();
        changed = true;
    }
    s.browser_window.seen = ids.into_iter().collect();
    let pane_ids: Vec<String> = s.browser_window.selected.iter().cloned().collect();
    let live = crate::browser_live::viewer::poll(s, tx, &pane_ids);
    let comment = crate::browser_comment::poll(s, tx);
    if let Some(id) = s.browser_window.selected.clone() {
        #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
        if s.live_browser.surface(&id).is_some() {
            tx.wake_after(std::time::Duration::from_millis(100));
            return changed || live || comment;
        }
        resources::preview(s, &id);
    }
    tx.wake_after(std::time::Duration::from_millis(200));
    changed || live || comment
}

/// Best effort placement beside the terminal: the top of the right half of the main screen, or
/// the top-right of its work area when the window is wider than half of it. Rune takes desktop
/// pixels here, and display sizes are physical pixels, so the logical window size is scaled.
fn place(s: &State) {
    let displays = rune::displays();
    let Some(display) = displays.iter().find(|d| d.primary).or_else(|| displays.first()) else { return };
    let ((x, y), (w, _)) = display.work_area();
    let scale = if display.scale > 0.0 && display.scale.is_finite() { display.scale as f32 } else { 1.0 };
    let width = (SIZE.0 * scale).round() as i32;
    let right = x + w as i32 - width;
    let right_half = x + w as i32 / 2;
    s.handle.set_position((right_half.min(right).max(x), y));
}

fn button(label: &'static str, key: String, enabled: bool, t: &crate::theme::Tokens,
          run: impl Fn(&mut State) + 'static) -> El {
    let color = if enabled { t.secondary } else { t.faint };
    let mut b = el().key(key).h(26.0).px(9.0).center().radius(3.0).role("button").label(label)
        .opacity(if enabled { 1.0 } else { 0.5 });
    if enabled { b = b.hover_fill(t.hover).on_press(move |s: &mut State| run(s)); }
    b.child(text(label).font(BASE).color(color))
}

fn close_tab(s: &mut State, id: &str) {
    resources::close_tab(s, id);
    s.browser_window.selected = s.browser_window.selected.take().filter(|selected| selected != id);
    s.model.bump();
}

fn controls(s: &State, tab: &BrowserTab, t: &crate::theme::Tokens) -> El {
    let id = tab.id.clone();
    let busy = s.browser.busy.is_some();
    let mut bar = row().key("browser-window-controls").w_full().gap(6.0).center_y().py(6.0);
    if tab.user_has_control() {
        let back = id.clone();
        bar = bar.child(button("Hand back", format!("browser-window-handback-{id}"), !busy, t,
            move |s| browser_ui::hand_back(s, back.clone())));
    } else {
        let take = id.clone();
        bar = bar.child(button("Take control", format!("browser-window-take-{id}"), !busy, t,
            move |s| browser_ui::take_control(s, take.clone())));
    }
    let close = id.clone();
    bar = bar.child(button("Close tab", format!("browser-window-close-{id}"), !busy, t,
        move |s| close_tab(s, &close)));
    bar
}

fn tab_strip(s: &State, selected: Option<&str>, t: &crate::theme::Tokens) -> El {
    let mut strip = row().key("browser-window-tabs").w_full().h(36.0).px(8.0).gap(4.0).center_y()
        .fill(t.panel).border_sides([0.0, 0.0, 0.0, 1.0], t.border).scroll_x();
    let tabs = window_tabs(s);
    if tabs.is_empty() {
        return strip;
    }
    for tab in tabs {
        let active = selected == Some(tab.id.as_str());
        let id = tab.id.clone();
        let label = tab.label();
        let mut item = row().key(format!("browser-window-tab-{}", tab.id)).h(28.0).px(10.0).gap(6.0)
            .center_y().radius(4.0).role("button").label(label.clone())
            .fill(if active { t.raised } else { t.panel })
            .border(1.0, if active { t.border_strong } else { t.border })
            .hover_fill(t.hover)
            .on_press(move |s: &mut State| {
                s.browser_window.selected = Some(id.clone());
                s.model.bump();
            });
        if active {
            item = item.border_sides([0.0, 0.0, 2.0, 0.0], t.accent);
        }
        strip = strip.child(item.child(text(label).font(META).color(if active { t.text } else { t.muted }).truncate()));
    }
    strip
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = s.dark.unwrap_or_else(|| cx.system_dark());
    let t = tokens(dark);
    let tabs = window_tabs(s);
    let selected = s.browser_window.selected.as_deref()
        .and_then(|id| tabs.iter().find(|tab| tab.id == id).copied())
        .or_else(|| tabs.last().copied());
    let mut root = col().key("browser-window").w_full().h_full().fill(t.canvas)
        .child(tab_strip(s, selected.map(|tab| tab.id.as_str()), t));
    let Some(tab) = selected else {
        let empty = col().key("browser-window-empty").w_full().grow(1.0).items_center().justify_center().gap(8.0)
            .child(text("No browser tabs open").font(BASE_MED).color(t.secondary))
            .child(text("The Nexus browser opens here when the agent uses it.").font(META).color(t.muted));
        return root.child(empty);
    };
    let title = tab.label();
    let url = tab.url.trim();
    let control = match tab.controller.as_str() {
        "user" => "You have control",
        "agent" => "The agent has control",
        _ => "",
    };
    let header = col().key("browser-window-header").w_full().px(12.0).pt(8.0).gap(2.0)
        .child(row().w_full().gap(10.0).center_y()
            .child(text(title).font(BASE_MED).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
            .child(text(if control.is_empty() { String::new() } else { format!("· {control}") }).font(META)
                .color(if tab.user_has_control() { t.info } else { t.muted })))
        .child(if url.is_empty() { row().h(18.0) } else {
            row().w_full().child(text(url.to_owned()).font(MONO).color(t.muted).truncate_middle())
        });
    let body = col().key("browser-window-body").w_full().grow(1.0).min_h(0.0).px(12.0).pb(8.0)
        .child(header)
        .child(col().w_full().child(controls(s, tab, t)))
        .child(col().key("browser-window-preview").w_full().grow(1.0).min_h(0.0).radius(4.0)
            .fill(t.panel).border(1.0, t.border)
            .child(crate::browser_comment::wrap(s, &tab.id, t, browser_pane::preview(s, &tab.id, t))));
    root = root.child(body);
    if let Some(notice) = &s.notice {
        root = root.child(row().key("browser-window-notice").w_full().px(12.0).py(6.0).fill(t.panel)
            .child(text(notice.clone()).font(META).color(t.warning).truncate()));
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_and_probe_flags_are_read_from_the_command_line() {
        let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(wants_window(&args(&["--browser-window", "--probe"])));
        assert!(!wants_window(&args(&["--realtime", "--snap", "out.png"])));
        assert!(wants_probe(&args(&["--browser-window", "--probe"])));
        assert!(!wants_probe(&args(&["--browser-window"])));
    }

    #[test]
    fn preferred_tab_survives_until_the_tab_list_has_it() {
        let ids = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let mut preferred = Some("input".to_owned());
        let seen = HashSet::new();
        // The first polls can run before Core's tab list arrives.
        assert_eq!(next_selection(None, &mut preferred, &seen, &[]), None);
        assert_eq!(preferred.as_deref(), Some("input"));
        // Once it appears, the requested tab wins over the newest one.
        assert_eq!(next_selection(None, &mut preferred, &seen, &ids(&["example", "counter", "input"])),
                   Some("input".to_owned()));
        assert_eq!(preferred, None);
        // A closed selection falls back to a newly seen tab, then the newest known tab.
        assert_eq!(next_selection(Some("gone".into()), &mut None, &seen, &ids(&["a", "b"])), Some("b".into()));
        let seen: HashSet<String> = ids(&["a"]).into_iter().collect();
        assert_eq!(next_selection(Some("gone".into()), &mut None, &seen, &ids(&["a", "b"])), Some("b".into()));
        assert_eq!(next_selection(Some("a".into()), &mut None, &seen, &ids(&["a", "b"])), Some("a".into()));
    }
}
