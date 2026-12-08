//! A Core browser tab in a tab group. Local macOS Nexus tabs use the live IOSurface viewer;
//! other clients and unavailable viewers use Core's refreshing screenshot. Controls are shared
//! with the browser chip.

use std::rc::Rc;
use rune::{El, Icon, col, el, icon, row, text};
use rune_kit::{Kit, ScrollBar};
use crate::app::State;
use crate::browser_ui::{self, BrowserWindowState};
use crate::browser_comment::small_button;
use crate::icons;
use crate::layout::Tab;
use crate::net;
use crate::resources;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

/// Open (or show) the pane for a Core browser tab.
pub fn open(s: &mut State, id: &str) {
    open_for_session(s, id, None);
}

/// Open a shown browser tab beside its owning session's tab, else in the focused group.
pub fn open_for_session(s: &mut State, id: &str, session: Option<&str>) {
    if !s.resources.tabs.iter().any(|t| t.id == id) {
        resources::load(s);
    }
    if let Some(sid) = session { crate::layout::switch_to_session_project(s, sid); }
    if let Some(group) = session.and_then(|sid| s.layout.group_with(&Tab::Session(sid.to_owned()))) {
        s.layout.focus(group);
    }
    crate::layout::open(s, Tab::Browser(id.to_owned()));
}

/// A `browser.open` event: the agent showed this page, so open and focus its pane.
pub fn open_event(s: &mut State, data: &serde_json::Value) {
    let Some(id) = data.get("tab").and_then(serde_json::Value::as_str).filter(|id| !id.is_empty()) else { return };
    let session = data.get("session").and_then(serde_json::Value::as_str).filter(|sid| !sid.is_empty());
    open_for_session(s, id, session);
}

/// Whether this connection still needs to tell Core it can show browser panes. A failed POST is
/// retried on the next `server.connected`; an accepted one is not repeated for the same stream.
#[cfg(not(target_arch = "wasm32"))]
pub fn needs_registration(s: &State, stream_id: &str) -> bool {
    s.browser.register_failed || s.browser.registered_stream.as_deref() != Some(stream_id)
}

/// Register this app's event stream so Core opens shown pages here, not in `--browser-window`.
#[cfg(not(target_arch = "wasm32"))]
pub fn register_client(s: &mut State, stream_id: &str) {
    let stream = stream_id.to_owned();
    let body = serde_json::json!({"stream_id": stream_id});
    net::send(&s.handle, "POST", "/api/browser/client".to_owned(), Some(body), move |s: &mut State, result, _| {
        match result {
            Ok(_) => {
                s.browser.registered_stream = Some(stream);
                s.browser.register_failed = false;
            }
            Err(error) => {
                s.browser.register_failed = true;
                eprintln!("nexus-rune: warning: could not register as a browser client: {error}");
            }
        }
    });
}

/// Close a pane without touching Core's tab (the tab strip's ×).
pub fn close_pane(s: &mut State, id: &str) {
    s.layout.retain_tabs(|t| t != &Tab::Browser(id.to_owned()));
    crate::layout::follow(s);
    s.model.bump();
}

/// Close Core's browser tab and every pane showing it.
fn close_tab(s: &mut State, id: &str) {
    s.layout.retain_tabs(|t| t != &Tab::Browser(id.to_owned()));
    crate::layout::follow(s);
    resources::close_tab(s, id);
    s.model.bump();
}

type Run = Rc<dyn Fn(&mut State, &mut rune::Tx)>;

/// A browser-window action the strip shows inline, or lists in its overflow menu when it is narrow.
struct Action { key: String, label: &'static str, enabled: bool, run: Run }

fn tab_of<'a>(s: &'a State, id: &str) -> Option<&'a resources::BrowserTab> {
    s.resources.tabs.iter().find(|t| t.id == id)
}

/// How much of the strip fits. The widest sizes show everything; below that Pause, Send all and Pins move into the
/// overflow menu, then the browser-window actions and the mode chip follow, so nothing is ever clipped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fit { Full, Compact, Narrow }

const FULL_W: f32 = 820.0;
const COMPACT_W: f32 = 600.0;

fn fit(width: f32) -> Fit {
    if width <= 0.0 || width >= FULL_W { Fit::Full } else if width >= COMPACT_W { Fit::Compact } else { Fit::Narrow }
}

fn fit_of(s: &State, id: &str) -> Fit { fit(s.browser_comment.toolbar_w.get(id).copied().unwrap_or(0.0)) }

/// The show / hide / bring-to-front actions that make sense for this tab and browser.
fn window_actions(s: &State, tab: &resources::BrowserTab, id: &str, live: bool) -> Vec<Action> {
    let nexus = tab.browser == "nexus";
    let chrome = tab.browser == "chrome" || tab.mode == "chrome";
    let headless = matches!(s.browser.window, Some(BrowserWindowState::Headless));
    let stopped = matches!(s.browser.window, Some(BrowserWindowState::Stopped));
    let busy = s.browser.busy.is_some();
    let mut actions = Vec::new();
    if nexus && !live {
        let show_id = id.to_owned();
        actions.push(Action { key: format!("browser-pane-show-{id}"), label: "Show browser", enabled: !headless && !stopped && !busy,
            run: Rc::new(move |s, _| browser_ui::show_window(s, Some(show_id.clone()))) });
        if s.browser.window == Some(BrowserWindowState::Normal) {
            actions.push(Action { key: format!("browser-pane-hide-{id}"), label: "Hide", enabled: !busy,
                run: Rc::new(|s, _| browser_ui::hide_window(s)) });
        }
    }
    if chrome {
        let front_id = id.to_owned();
        actions.push(Action { key: format!("browser-pane-front-{id}"), label: "Bring to front", enabled: !busy,
            run: Rc::new(move |s, _| browser_ui::bring_front(s, front_id.clone())) });
    }
    actions
}

/// A square icon button for the strip: hover state, tooltip, and an accent tint while it is switched on.
#[allow(clippy::too_many_arguments)]
fn icon_button(glyph: &'static Icon, key: String, label: &'static str, help: &str, enabled: bool, active: bool, t: &Tokens,
               run: impl Fn(&mut State, &mut rune::Tx) + 'static) -> El {
    let mut b = el().key(key).w(28.0).h(24.0).center().radius(5.0).role("button").label(label).help(help.to_owned())
        .opacity(if enabled { 1.0 } else { 0.5 });
    if active { b = b.fill(t.hover); }
    if enabled { b = b.hover_fill(t.hover).on_press_tx(move |s: &mut State, tx: &mut rune::Tx| run(s, tx)); }
    b.child(icon(glyph, 14.0).color(if active { t.accent } else { t.secondary }))
}

fn toolbar(s: &State, tab: &resources::BrowserTab, id: &str, live: bool, t: &Tokens) -> El {
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    let snapshot = s.live_browser.snapshot(id);
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    let (title, url, loading, error, agent, dark) = (
        snapshot.map(|v| v.title.as_str()).filter(|v| !v.is_empty()).unwrap_or(&tab.title),
        snapshot.map(|v| v.url.as_str()).filter(|v| !v.is_empty()).unwrap_or(&tab.url),
        snapshot.is_some_and(|v| v.loading), snapshot.and_then(|v| v.load_error.as_deref()),
        snapshot.is_some_and(|v| v.agent_driven), s.live_browser.pages_prefer_dark,
    );
    #[cfg(not(all(target_os = "macos", not(target_arch = "wasm32"))))]
    let (title, url, loading, error, agent, dark) = (tab.title.as_str(), tab.url.as_str(), false, None::<&str>, false, false);
    let title = if title.is_empty() { tab.label() } else { title.to_owned() };
    let fit = fit_of(s, id);
    let target = url.to_owned();
    let can_open = url.starts_with("https://") || url.starts_with("http://");
    let reload_id = id.to_owned();
    let refresh = icon_button(&icons::REFRESH, format!("browser-pane-refresh-{id}"), "Refresh",
        if live { "Refresh page (Shift or Option skips the cache)" } else { "Refresh needs the live viewer" }, live, false, t,
        move |s, tx| {
            #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
            if let Some(tab_id) = s.live_browser.tab_id(&reload_id) {
                s.live_browser.send(&crate::browser_live::protocol::HostMsg::Reload { tab_id, ignore_cache: tx.mods().shift || tx.mods().alt });
            }
            #[cfg(not(all(target_os = "macos", not(target_arch = "wasm32"))))]
            let _ = (s, tx, &reload_id);
        });
    let open = icon_button(&icons::EXTERNAL_LINK, format!("browser-pane-external-{id}"), "Open in browser",
        if can_open { "Open this page in your browser" } else { "Only http and https pages can be opened" }, can_open, false, t,
        move |_, tx| { let _ = tx.open_url(&target); });
    let scheme = icon_button(&icons::MOON, format!("browser-pane-dark-{id}"), "Pages prefer dark",
        if !live { "Pages prefer dark needs the live viewer" }
        else if dark { "Pages prefer dark: on for all browser tabs (not the OS theme). Click to turn off" }
        else { "Pages prefer dark: off. Click to make all browser tabs prefer dark (not the OS theme)" },
        live, dark, t, move |s, _| {
            #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
            { s.live_browser.set_pages_prefer_dark(!s.live_browser.pages_prefer_dark); s.model.bump(); }
            #[cfg(not(all(target_os = "macos", not(target_arch = "wasm32"))))]
            let _ = s;
        });

    let mut status = row().key("browser-pane-status").grow(1.0).shrink().min_w(0.0).gap(8.0).center_y().help(url.to_owned())
        .child(text(title).font(META).color(t.text).truncate().shrink().min_w(40.0).max_w(220.0))
        .child(text(url.to_owned()).font(META).color(t.muted).truncate().shrink().min_w(0.0));
    if loading { status = status.child(text("Loading…").font(META).color(t.muted)); }
    if let Some(error) = error { status = status.child(text(error.to_owned()).font(META).color(t.warning).truncate().shrink().min_w(0.0)); }
    if agent { status = status.child(text("Agent driving").font(META).color(t.warning)); }
    if let Some(label) = crate::browser_comment::browser_comment_bar::paused_label(s, id, t) { status = status.child(label); }

    let measure = id.to_owned();
    let anchor_id = id.to_owned();
    let sep = || el().w(1.0).h(16.0).fill(t.border);
    let mut right = row().key("browser-pane-actions").gap(4.0).center_y();
    if fit != Fit::Narrow {
        right = right.child(row().h(18.0).px(7.0).center().radius(9.0).fill(t.raised)
            .child(text(if live { "Live" } else { "Screenshot" }).font(META).color(t.muted)));
    }
    right = right.child(open).child(scheme).child(sep())
        .child(crate::browser_comment::browser_comment_bar::controls(s, id, live, fit == Fit::Full, t));
    let windows = window_actions(s, tab, id, live);
    if fit != Fit::Full {
        let more = icon_button(&icons::MORE, format!("browser-pane-more-{id}"), "More", "More browser actions", true,
            s.browser_comment.more.as_deref() == Some(id), t, move |s, _| {
                s.browser_comment.more = if s.browser_comment.more.as_deref() == Some(&anchor_id) { None } else { Some(anchor_id.clone()) };
                s.model.bump();
            });
        let layout_id = id.to_owned();
        right = right.child(more.on_layout_tx(move |s: &mut State, [x, y, w, h], tx: &mut rune::Tx| {
            let anchor = (x, y + h, w);
            if s.browser_comment.more_anchor.get(&layout_id) != Some(&anchor) {
                s.browser_comment.more_anchor.insert(layout_id.clone(), anchor);
                tx.live_only();
            }
        }));
    }
    if fit != Fit::Narrow {
        for action in windows {
            let run = action.run;
            right = right.child(small_button(action.label, action.key, action.enabled, t, move |s, tx| run(s, tx)));
        }
    }
    let close_id = id.to_owned();
    right = right.child(small_button("Close tab", format!("browser-pane-close-{id}"), true, t, move |s, _| close_tab(s, &close_id)));

    row().key("browser-pane-toolbar").w_full().h(36.0).px(8.0).gap(8.0).center_y().fill(t.panel)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border)
        .on_layout_tx(move |s: &mut State, [_, _, w, _], _| {
            if (s.browser_comment.toolbar_w.get(&measure).copied().unwrap_or(0.0) - w).abs() > 0.5 {
                s.browser_comment.toolbar_w.insert(measure.clone(), w);
                s.model.bump();
            }
        })
        .child(refresh).child(status).child(right)
}

/// The strip's overflow menu: what no longer fits inline. A click-away backdrop and a popup under the ⋯ button.
pub(crate) fn more_popup(s: &State, t: &Tokens, window: (f32, f32), layers: &mut Vec<El>) {
    let Some(id) = s.browser_comment.more.as_deref() else { return };
    let Some(tab) = tab_of(s, id) else { return };
    let live = crate::browser_comment::live(s, id);
    let fit = fit_of(s, id);
    let count = s.browser_comment.tab(id).map_or(0, |c| c.pins.len());
    let paused = s.browser_comment.tab(id).is_some_and(|c| c.paused);
    let anchor = s.browser_comment.more_anchor.get(id).copied().unwrap_or((8.0, 40.0, 28.0));
    let mut items: Vec<Action> = Vec::new();
    if fit != Fit::Full {
        let (pause_id, send_id, pins_id) = (id.to_owned(), id.to_owned(), id.to_owned());
        items.push(Action { key: format!("browser-comment-animations-{id}"), label: if paused { "Resume animations" } else { "Pause animations" }, enabled: live,
            run: Rc::new(move |s, _| crate::browser_comment::browser_comment_bar::toggle_pause(s, &pause_id)) });
        items.push(Action { key: format!("browser-comment-send-all-{id}"), label: "Send all comments", enabled: live && count > 0,
            run: Rc::new(move |s, _| crate::browser_comment::send(s, &send_id)) });
        items.push(Action { key: format!("browser-comment-pins-{id}"), label: "Comment pins…", enabled: live,
            run: Rc::new(move |s, _| {
                s.browser_comment.tab_mut(&pins_id).anchor = anchor;
                crate::browser_comment::browser_comment_bar::toggle_pins(s, &pins_id);
            }) });
    }
    if fit == Fit::Narrow { items.extend(window_actions(s, tab, id, live)); }
    if items.is_empty() { return; }
    let mut list = col().key("browser-pane-more-menu").w(MENU_W).padding(4.0).gap(1.0).radius(4.0).fill(t.raised).border(1.0, t.border_strong);
    for action in items {
        let run = action.run;
        let enabled = action.enabled;
        let mut item = el().key(action.key).w_full().h(28.0).px(10.0).center_y().radius(3.0).role("button").label(action.label)
            .opacity(if enabled { 1.0 } else { 0.45 })
            .child(text(action.label).font(BASE).color(t.text));
        if enabled { item = item.hover_fill(t.hover); }
        list = list.child(item.on_press_tx(move |s: &mut State, tx: &mut rune::Tx| {
            s.browser_comment.more = None;
            s.model.bump();
            if enabled { run(s, tx); }
        }));
    }
    let x = (anchor.0 + anchor.2 - MENU_W).clamp(8.0, (window.0 - MENU_W - 8.0).max(8.0));
    let y = anchor.1.min((window.1 - 160.0).max(8.0));
    layers.push(el().key("browser-pane-more-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut State| { s.browser_comment.more = None; s.model.bump(); })
        .on_secondary_press(|s: &mut State, _, _| { s.browser_comment.more = None; s.model.bump(); })
        .child(list.absolute(x, y)));
}

const MENU_W: f32 = 220.0;

pub(crate) fn preview(s: &State, id: &str, t: &Tokens) -> El {
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    if let Some(surface) = s.live_browser.surface(id) {
        let resize_id = id.to_owned();
        let live = el().key("browser-pane-live").w_full().h_full()
            .native_surface(&surface, rune::SurfaceFit::Fill)
            .surface_anchor(rune::Align::Start, rune::Align::Start)
            .surface_unscaled(true)
            .on_layout_tx(move |s: &mut State, [_, _, w, h], tx: &mut rune::Tx| {
                s.live_browser.resize(&resize_id, w, h, tx.scale());
                tx.live_only();
            });
        return crate::browser_live::surface::attach(live, s, id);
    }
    if let Some(error) = resources::shot_error(s, id) {
        return col().key("browser-pane-preview-error").w_full().h_full().items_center().justify_center().padding(24.0)
            .child(text(format!("Preview unavailable: {error}")).font(BASE).color(t.warning).wrap());
    }
    match resources::shot(s, id) {
        Some(image) => el().key("browser-pane-shot").w_full().h_full()
            .pixels_fit(image.pixels(), rune::SurfaceFit::Fit),
        None => col().key("browser-pane-preview-loading").w_full().h_full().items_center().justify_center()
            .child(text("Loading browser preview…").font(BASE).color(t.muted)),
    }
}

/// Draw the pane for `id` in its group.
pub fn view(s: &State, id: &str, _k: &Kit, t: &Tokens, _dark: bool) -> El {
    let Some(tab) = tab_of(s, id) else {
        return col().key("browser-pane").w_full().h_full().items_center().justify_center().gap(10.0)
            .child(text("This browser tab has closed.").font(BASE_MED).color(t.secondary))
            .child(text("Close it from the tab strip, or reopen it from the browser chip.").font(META).color(t.muted));
    };
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    let live = s.live_browser.surface(id).is_some();
    #[cfg(not(all(target_os = "macos", not(target_arch = "wasm32"))))]
    let live = false;
    let mut body = col().key("browser-pane").w_full().h_full().min_h(0.0).fill(t.canvas)
        .child(toolbar(s, tab, id, live, t));
    if live {
        // The live page sits full-bleed directly under the strip: no padding, border or scroll wrapper.
        return body.child(col().key("browser-pane-preview").w_full().grow(1.0).min_h(0.0)
            .child(crate::browser_comment::wrap(s, id, t, preview(s, id, t))));
    }
    let footer = row().key("browser-pane-footer").w_full().px(16.0).py(8.0).justify_between()
        .child(text("Screenshot of Core's browser, refreshed every 2 s.").font(META).color(t.muted))
        .child(text(format!("{} · {id}", tab.session)).font(META).color(t.faint));
    body = body.child(col().key("browser-pane-preview").w_full().grow(1.0).min_h(0.0).px(16.0).pb(8.0).radius(4.0)
            .fill(t.panel).border(1.0, t.border)
            .child(crate::browser_comment::wrap(s, id, t, preview(s, id, t))))
        .child(footer);
    // The pane body scrolls when the preview is taller than the group; the screenshot itself fits.
    col().key("browser-pane-scroll").w_full().h_full().min_h(0.0).scroll(rune::ScrollSpec::default())
        .child(body).scroll_bar_styled(crate::theme::scroll_style(t))
}

/// The pane's tab title (the tab strip uses this too).
pub fn title(s: &State, id: &str) -> String { title_for(tab_of(s, id)) }

fn title_for(tab: Option<&resources::BrowserTab>) -> String {
    tab.map_or_else(|| "Browser".to_owned(), resources::BrowserTab::label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::BrowserTab;

    fn tab(browser: &str) -> BrowserTab {
        BrowserTab {
            id: "t1".into(), session: "s1".into(), browser: browser.into(), title: "Example".into(),
            url: "https://example.com".into(), mode: "own".into(),
        }
    }

    #[test]
    fn titles_fall_back_from_title_to_url_to_id() {
        assert_eq!(title_for(Some(&tab("nexus"))), "Example");
        assert_eq!(title_for(None), "Browser");
        let mut empty = tab("nexus");
        empty.title = String::new();
        empty.url = "https://x.test/".into();
        assert_eq!(title_for(Some(&empty)), "https://x.test/");
    }

    #[test]
    fn a_shown_tab_opens_focused_beside_its_session() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.resources.tabs.push(tab("nexus"));
        s.layout.focused_mut().tabs = vec![Tab::Session("s1".into())];
        s.layout.focused_mut().active = Some(0);
        let session_group = s.layout.focus_id();
        s.layout.split_empty(false).unwrap();  // another focused group, as if the user had split the centre
        assert_ne!(s.layout.focus_id(), session_group);

        open_for_session(&mut s, "t1", Some("s1"));

        let browser = Tab::Browser("t1".into());
        assert_eq!(s.layout.focus_id(), session_group);
        assert!(s.layout.focused().tabs.contains(&browser));
        assert_eq!(s.layout.focused().active_tab(), Some(&browser));
    }

    #[test]
    fn a_browser_open_event_opens_its_tab() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.resources.tabs.push(tab("nexus"));
        open_event(&mut s, &serde_json::json!({"tab": "t1", "session": "s1"}));
        assert_eq!(s.layout.focused().active_tab(), Some(&Tab::Browser("t1".into())));
    }

    #[test]
    fn an_accepted_stream_is_not_reregistered_but_a_failure_retries_on_the_next_connection() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        assert!(needs_registration(&s, "stream-1"));
        s.browser.registered_stream = Some("stream-1".into());
        assert!(!needs_registration(&s, "stream-1"));
        assert!(needs_registration(&s, "stream-2"), "a new connection registers");
        s.browser.register_failed = true;
        assert!(needs_registration(&s, "stream-1"), "a failed POST retries on the next server.connected");
    }
}
