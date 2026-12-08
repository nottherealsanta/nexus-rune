//! A Core browser tab in a tab group. Local macOS Nexus tabs use the live IOSurface viewer;
//! other clients and unavailable viewers use Core's refreshing screenshot. Controls are shared
//! with the browser chip.

use rune::{El, col, el, row, text};
use rune_kit::{Kit, ScrollBar};
use crate::app::State;
use crate::browser_ui::{self, BrowserWindowState};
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

fn button(label: &'static str, key: String, enabled: bool, t: &Tokens, run: impl Fn(&mut State) + 'static) -> El {
    let color = if enabled { t.secondary } else { t.faint };
    let mut b = el().key(key).h(26.0).px(9.0).center().radius(3.0).role("button").label(label).opacity(if enabled { 1.0 } else { 0.5 });
    if enabled { b = b.hover_fill(t.hover).on_press(move |s: &mut State| run(s)); }
    b.child(text(label).font(BASE).color(color))
}

fn tab_of<'a>(s: &'a State, id: &str) -> Option<&'a resources::BrowserTab> {
    s.resources.tabs.iter().find(|t| t.id == id)
}

/// The controls that make sense for this tab and browser.
fn controls(s: &State, tab: &resources::BrowserTab, id: &str, live: bool, t: &Tokens) -> El {
    let nexus = tab.browser == "nexus";
    let chrome = tab.browser == "chrome" || tab.mode == "chrome";
    let headless = matches!(s.browser.window, Some(BrowserWindowState::Headless));
    let stopped = matches!(s.browser.window, Some(BrowserWindowState::Stopped));
    let busy = s.browser.busy.is_some();
    let show_id = id.to_owned();
    let close_id = id.to_owned();
    let mut bar = row().key("browser-pane-controls").center_y();
    if nexus {
        if !live {
        let can_show = !headless && !stopped && !busy;
        bar = bar.child(button("Show browser", format!("browser-pane-show-{id}"), can_show, t,
            move |s| browser_ui::show_window(s, Some(show_id.clone()))));
        if s.browser.window == Some(BrowserWindowState::Normal) {
            bar = bar.child(button("Hide", format!("browser-pane-hide-{id}"), !busy, t, browser_ui::hide_window));
        }
        }
    }
    if chrome {
        let front_id = id.to_owned();
        bar = bar.child(button("Bring to front", format!("browser-pane-front-{id}"), !busy, t,
            move |s| browser_ui::bring_front(s, front_id.clone())));
    }
    bar = bar.child(button("Close tab", format!("browser-pane-close-{id}"), true, t,
        move |s| close_tab(s, &close_id)));
    bar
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
    let target = url.to_owned();
    let can_open = url.starts_with("https://") || url.starts_with("http://");
    let reload_id = id.to_owned();
    let mut refresh = el().key(format!("browser-pane-refresh-{id}")).h(26.0).px(8.0).center().role("button")
        .label("Refresh").help(if live { "Refresh page" } else { "Refresh requires the live viewer" })
        .opacity(if live { 1.0 } else { 0.45 }).child(text("↻").font(BASE_MED).color(t.secondary));
    if live {
        refresh = refresh.hover_fill(t.hover).on_press_tx(move |s: &mut State, tx: &mut rune::Tx| {
            #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
            if let Some(tab_id) = s.live_browser.tab_id(&reload_id) {
                s.live_browser.send(&crate::browser_live::protocol::HostMsg::Reload { tab_id, ignore_cache: tx.mods().shift || tx.mods().alt });
            }
            #[cfg(not(all(target_os = "macos", not(target_arch = "wasm32"))))]
            let _ = (s, tx, &reload_id);
        });
    }
    let mut open = el().key(format!("browser-pane-external-{id}")).h(26.0).px(8.0).center().role("button")
        .label("Open in browser").help("Open in browser").opacity(if can_open { 1.0 } else { 0.45 })
        .child(text("↗").font(BASE_MED).color(t.secondary));
    if can_open { open = open.hover_fill(t.hover).on_press_tx(move |_: &mut State, tx: &mut rune::Tx| { let _ = tx.open_url(&target); }); }
    let mut scheme = el().key(format!("browser-pane-dark-{id}")).h(26.0).px(8.0).center().role("button")
        .label("Pages prefer dark").help("Pages prefer dark for all browser tabs (not the OS theme)")
        .opacity(if live { 1.0 } else { 0.45 }).child(text(if dark { "☾ On" } else { "☾" }).font(BASE).color(t.secondary));
    if live { scheme = scheme.hover_fill(t.hover).on_press(move |s: &mut State| {
        #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
        { s.live_browser.set_pages_prefer_dark(!s.live_browser.pages_prefer_dark); s.model.bump(); }
        #[cfg(not(all(target_os = "macos", not(target_arch = "wasm32"))))]
        let _ = s;
    }); }
    let mut status = row().key("browser-pane-status").grow(1.0).shrink().min_w(100.0).gap(6.0).center_y()
        .child(text(title).font(BASE_MED).color(t.text).truncate().shrink().min_w(0.0))
        .child(text(url.to_owned()).font(META).color(t.muted).truncate().grow(1.0).shrink().min_w(0.0));
    if loading { status = status.child(text("Loading…").font(META).color(t.muted)); }
    if let Some(error) = error { status = status.child(text(error.to_owned()).font(META).color(t.warning).truncate().shrink().min_w(0.0)); }
    if agent { status = status.child(text("Agent driving").font(META).color(t.warning)); }
    status = status.child(text(if live { "Live" } else { "Screenshot" }).font(META).color(t.muted));
    let strip = row().w_full().min_w(800.0).h(36.0).px(6.0).center_y()
        .child(refresh).child(status).child(open).child(scheme)
        .child(crate::browser_comment::browser_comment_bar::controls(s, id, live, t))
        .child(controls(s, tab, id, live, t));
    row().key("browser-pane-toolbar").w_full().h(36.0).fill(t.panel).border(1.0, t.border).scroll_x().child(strip)
}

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
