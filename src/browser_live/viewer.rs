//! Connect the Core browser pane to the engine's local viewer.
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, atomic::{AtomicU64, Ordering}};
use rune::{NativeSurface, Waker};
use crate::{app::State, net};
use super::{mach_pipe::{MachReceiver, Surfaces}, protocol::{self, EngineMsg, HostMsg, TabSnapshot}, transport::Transport};

static NEXT_SERVICE: AtomicU64 = AtomicU64::new(1);

/// An `App::on_frame_encoded` hook that feeds the window's display refresh to the engine, only when it changes.
pub fn frame_rate_hook(handle: rune::AppHandle<State>) -> impl FnMut(&rune::FrameEncoded) + 'static {
    let mut last = None;
    move |frame| {
        let Some(fps) = frame.refresh_hz().and_then(protocol::frame_rate) else { return };
        if last == Some(fps) { return; }
        last = Some(fps);
        handle.update(move |s: &mut State, _| s.live_browser.set_display_hz(f64::from(fps)));
    }
}

#[derive(Clone, Debug, Default)]
pub struct Activity {
    /// `acting` (a recent action point) or `waiting` (the agent yields to the user).
    pub state: String,
    pub action: String,
    pub x: Option<f32>,
    pub y: Option<f32>,
    /// Wall-clock seconds, so the marker can fade.
    pub at: f64,
}

impl Activity {
    /// The ring's `(x, y, alpha)` at `now`, or None when it has faded.
    pub fn marker(&self, now: f64) -> Option<(f32, f32, f32)> {
        if self.state != "acting" { return None; }
        let (x, y) = (self.x?, self.y?);
        let age = (now - self.at).max(0.0);
        (age < 6.0).then(|| (x, y, (1.0 - age / 6.0) as f32))
    }
}

#[derive(Default)]
pub struct Viewer {
    pub waker: Option<Waker>,
    transport: Option<Transport>,
    receiver: Option<MachReceiver>,
    surfaces: Surfaces,
    tabs: Vec<TabSnapshot>,
    pending: bool,
    retry_at: f64,
    visible: Vec<u64>,
    sizes: HashMap<u64, (f32, f32, f32)>,
    first_frames: Vec<u64>,
    pub focused: Option<String>,
    activity: HashMap<String, Activity>,
    pub pages_prefer_dark: bool,
    display_fps: Option<u32>,
}

impl Viewer {
    pub fn surface(&self, id: &str) -> Option<NativeSurface> {
        let tab = protocol::resolve(&self.tabs, id)?;
        let surface = self.surfaces.lock().ok()?.get(&tab.tab_id)?.clone();
        surface.latest()?;
        Some(surface)
    }
    pub fn resize(&mut self, id: &str, w: f32, h: f32, scale: f32) {
        let Some(tab) = protocol::resolve(&self.tabs, id) else { return };
        let size = (w.max(1.0), h.max(1.0), scale.max(0.01));
        if let Some(old) = self.sizes.get(&tab.tab_id)
            && (old.0 - size.0).abs() <= 0.5 && (old.1 - size.1).abs() <= 0.5 && (old.2 - size.2).abs() <= 0.01 { return; }
        if let Some(transport) = &self.transport {
            if transport.send(&HostMsg::Resize { tab_id: tab.tab_id, width_pt: size.0, height_pt: size.1, scale: size.2 }).is_ok() {
                self.sizes.insert(tab.tab_id, size);
            }
        }
    }
    /// The display's refresh rate sets the engine's frame rate; it is sent when it changes and again on every (re)connect.
    pub fn set_display_hz(&mut self, hz: f64) {
        let Some(fps) = protocol::frame_rate(hz) else { return };
        if self.display_fps == Some(fps) { return; }
        self.display_fps = Some(fps);
        self.send(&HostMsg::SetFrameRate { fps });
    }
    fn send_settings(&self) {
        self.send(&HostMsg::SetColorScheme { dark: self.pages_prefer_dark });
        if let Some(fps) = self.display_fps { self.send(&HostMsg::SetFrameRate { fps }); }
    }
    pub fn browser_event(&mut self) {
        if self.transport.is_none() { self.retry_at = 0.0; }
    }
    pub fn tab_id(&self, id: &str) -> Option<u64> { Some(protocol::resolve(&self.tabs, id)?.tab_id) }
    pub fn snapshot(&self, id: &str) -> Option<&TabSnapshot> { protocol::resolve(&self.tabs, id) }
    pub fn set_pages_prefer_dark(&mut self, dark: bool) {
        self.pages_prefer_dark = dark;
        self.send(&HostMsg::SetColorScheme { dark });
    }
    pub fn send(&self, msg: &HostMsg<'_>) {
        if let Some(transport) = &self.transport { let _ = transport.send(msg); }
    }
    pub fn cursor(&self, id: &str) -> rune::Cursor {
        use super::protocol::CursorKind as C;
        match protocol::resolve(&self.tabs, id).map(|t| t.cursor).unwrap_or_default() {
            C::Default => rune::Cursor::Default, C::Pointer => rune::Cursor::Pointer,
            C::Text => rune::Cursor::Text, C::Crosshair => rune::Cursor::Crosshair,
            C::ResizeColumn => rune::Cursor::ResizeColumn, C::ResizeRow => rune::Cursor::ResizeRow,
            C::Grab => rune::Cursor::Grab, C::Grabbing => rune::Cursor::Grabbing,
            C::NotAllowed => rune::Cursor::NotAllowed, C::Move => rune::Cursor::Move,
        }
    }
    fn disconnect(&mut self) {
        self.transport = None;
        self.receiver = None;
        self.tabs.clear();
        self.surfaces.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.visible.clear();
        self.sizes.clear();
        self.first_frames.clear();
        self.focused = None;
        self.activity.clear();
    }

    pub fn activity(&self, id: &str) -> Option<&Activity> { self.activity.get(id) }

    /// Fold a `browser.activity` event: `waiting` shows the yield pill, `acting` shows the agent's click/type
    /// point (viewport CSS px when Core knew it), and `idle` clears the pill.
    pub fn activity_event(&mut self, data: &serde_json::Value) {
        let Some(id) = data.get("target").and_then(serde_json::Value::as_str) else { return };
        match data.get("state").and_then(serde_json::Value::as_str) {
            Some("idle") => {
                if self.activity.get(id).is_some_and(|activity| activity.state == "waiting") {
                    self.activity.remove(id);
                }
            }
            Some(state @ ("waiting" | "acting")) => {
                let x = data.get("x").and_then(serde_json::Value::as_f64).map(|v| v as f32);
                let y = data.get("y").and_then(serde_json::Value::as_f64).map(|v| v as f32);
                self.activity.insert(id.to_owned(), Activity {
                    state: state.to_owned(),
                    action: data.get("action").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned(),
                    x,
                    y,
                    at: data.get("at").and_then(serde_json::Value::as_f64).unwrap_or_else(crate::fmt::now),
                });
            }
            _ => {}
        }
    }
}

/// Forward input at once: the user and the agent share the page, and Core soft-yields the agent around recent
/// user input. Nothing is queued, so a tab that goes away can never flush old input into the engine later.
pub fn input(s: &mut State, id: &str, msg: HostMsg<'static>, _takes_control: bool) {
    crate::browser_comment::report_input(s, id);
    s.live_browser.send(&msg);
}

/// Fold a `browser.activity` event into the live viewer: `waiting` shows the yield pill, `acting` shows the
/// agent's click/type point (viewport CSS px when Core knew it), and `idle` clears the pill.
pub fn apply_activity(s: &mut State, data: &serde_json::Value) {
    s.live_browser.activity_event(data);
    s.model.bump();
}

/// `(target, now loading)` when a tab's loading flag flipped, which is how a navigation or reload shows up.
fn loading_edge(old: Option<&TabSnapshot>, new: &TabSnapshot) -> Option<(String, bool)> {
    let target = new.target_id.clone()?;
    (old.is_some_and(|old| old.loading != new.loading)).then_some((target, new.loading))
}

/// A navigation or reload ends Core's animation pause: drop the label when loading starts, and ask Core when it ends
/// if the tab still looks paused (the user may have paused mid-load).
fn apply_loading_edges(s: &mut State, edges: Vec<(String, bool)>) -> bool {
    let mut changed = false;
    for (target, loading) in edges {
        let Some(tab) = s.browser_comment.tabs.get_mut(&target) else { continue };
        if loading && tab.paused { tab.paused = false; s.model.bump(); changed = true; }
        else if !loading && tab.paused { crate::browser_comment::browser_comment_bar::sync_animations(s, &target); }
    }
    changed
}

pub fn poll(s: &mut State, tx: &mut rune::Tx, pane_ids: &[String]) -> bool {
    if pane_ids.is_empty() {
        if s.live_browser.transport.is_some() { s.live_browser.disconnect(); s.model.bump(); return true; }
        return false;
    }
    let mut redraw = false;
    let mut edges: Vec<(String, bool)> = Vec::new();
    let live = &mut s.live_browser;
    if let Some(transport) = &live.transport {
        let mut changed = false;
        let mut disconnected = false;
        loop {
            match transport.messages.try_recv() {
                Ok(EngineMsg::Tabs { tabs }) => {
                    edges.extend(tabs.iter().filter_map(|tab| loading_edge(live.tabs.iter().find(|t| t.tab_id == tab.tab_id), tab)));
                    live.tabs = tabs;
                    changed = true;
                }
                Ok(EngineMsg::TabUpdate { tab }) => {
                    edges.extend(loading_edge(live.tabs.iter().find(|t| t.tab_id == tab.tab_id), &tab));
                    if let Some(old) = live.tabs.iter_mut().find(|t| t.tab_id == tab.tab_id) { *old = tab; } else { live.tabs.push(tab); }
                    changed = true;
                }
                Ok(EngineMsg::TabClosed { tab_id }) => { live.tabs.retain(|t| t.tab_id != tab_id); changed = true; }
                Ok(_) => {}
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => { disconnected = true; break; }
            }
        }
        if disconnected { live.disconnect(); live.retry_at = s.now + 2.0; s.model.bump(); redraw = true; }
        else {
            if changed {
                let mut surfaces = live.surfaces.lock().unwrap_or_else(|e| e.into_inner());
                for tab in &live.tabs {
                    surfaces.entry(tab.tab_id).or_insert_with(|| {
                        let surface = NativeSurface::new();
                        if let Some(waker) = &live.waker { surface.set_waker(waker.clone()); }
                        surface
                    });
                }
                surfaces.retain(|id, _| live.tabs.iter().any(|t| t.tab_id == *id));
                live.first_frames.retain(|id| surfaces.contains_key(id));
                live.sizes.retain(|id, _| surfaces.contains_key(id));
                s.model.bump();
                redraw = true;
            }
            let visible: Vec<u64> = live.tabs.iter().filter(|t| t.target_id.as_ref().is_some_and(|id| pane_ids.contains(id))).map(|t| t.tab_id).collect();
            if live.visible != visible {
                if transport.send(&HostMsg::SetVisibleTabs { tab_ids: visible.clone() }).is_ok() { live.visible = visible; }
            }
            let surfaces = live.surfaces.lock().unwrap_or_else(|e| e.into_inner());
            for (&id, surface) in surfaces.iter() {
                if surface.latest().is_some() && !live.first_frames.contains(&id) {
                    live.first_frames.push(id);
                    s.model.bump();
                    redraw = true;
                }
            }
        }
    }
    redraw |= apply_loading_edges(s, edges);
    if s.live_browser.transport.is_none() && !s.live_browser.pending && s.now >= s.live_browser.retry_at {
        s.live_browser.pending = true;
        net::send(&s.handle, "GET", "/api/browser/viewer", None, |s: &mut State, result, _| {
            let Ok(value) = result else { s.live_browser.pending = false; s.live_browser.retry_at = s.now + 2.0; return };
            let Some(socket) = value["socket"].as_str().map(str::to_owned) else { s.live_browser.pending = false; s.live_browser.retry_at = s.now + 2.0; return };
            let Some(token) = value["token"].as_str().map(str::to_owned) else { s.live_browser.pending = false; s.live_browser.retry_at = s.now + 2.0; return };
            let surfaces = Arc::new(Mutex::new(HashMap::new()));
            let handle = s.handle.clone();
            std::thread::spawn(move || {
                let receiver = MachReceiver::start(surfaces.clone(), NEXT_SERVICE.fetch_add(1, Ordering::Relaxed));
                let result = receiver.and_then(|receiver| {
                    let transport = Transport::connect(Path::new(&socket), &token, &receiver.service_name)?;
                    transport.send(&HostMsg::ListTabs)?;
                    Ok((receiver, transport, surfaces))
                });
                handle.update(move |s: &mut State, _| {
                    s.live_browser.pending = false;
                    match result {
                        Ok((receiver, transport, surfaces)) => { s.live_browser.receiver = Some(receiver); s.live_browser.transport = Some(transport); s.live_browser.surfaces = surfaces; s.live_browser.send_settings(); s.model.bump(); }
                        Err(_) => { s.live_browser.retry_at = s.now + 2.0; }
                    }
                });
            });
        });
    }
    tx.wake_after(std::time::Duration::from_millis(100));
    redraw
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    #[test]
    fn resize_uses_points_and_scale_and_ignores_unknown_tabs() {
        let path = std::env::temp_dir().join(format!("nexus-resize-{}-{:?}.sock", std::process::id(), std::thread::current().id()));
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            writeln!(stream, "{{\"type\":\"hello_ok\"}}").unwrap();
            line.clear();
            reader.read_line(&mut line).unwrap();
            serde_json::from_str::<serde_json::Value>(&line).unwrap()
        });
        let transport = Transport::connect(&path, "token", "service").unwrap();
        let EngineMsg::TabUpdate { tab } = serde_json::from_str(r#"{"type":"tab_update","tab":{"tab_id":7,"target_id":"target"}}"#).unwrap() else { panic!() };
        let mut viewer = Viewer { transport: Some(transport), tabs: vec![tab], ..Default::default() };
        viewer.resize("unknown", 1.0, 1.0, 1.0);
        viewer.resize("target", 400.0, 300.0, 2.0);
        viewer.resize("target", 400.0, 300.0, 2.0);
        assert_eq!(viewer.sizes.len(), 1);
        assert_eq!(server.join().unwrap(), serde_json::json!({"type":"resize","tab_id":7,"width_pt":400.0,"height_pt":300.0,"scale":2.0}));
        std::fs::remove_file(path).unwrap();
    }

    fn snapshot(json: &str) -> TabSnapshot { serde_json::from_str(json).unwrap() }

    #[test]
    fn only_a_loading_flip_with_a_target_is_a_navigation_edge() {
        let idle = snapshot(r#"{"tab_id":1,"target_id":"t1"}"#);
        let busy = snapshot(r#"{"tab_id":1,"target_id":"t1","loading":true}"#);
        assert_eq!(loading_edge(Some(&idle), &busy), Some(("t1".into(), true)));
        assert_eq!(loading_edge(Some(&busy), &idle), Some(("t1".into(), false)));
        assert_eq!(loading_edge(Some(&idle), &idle), None);
        assert_eq!(loading_edge(None, &busy), None);
        assert_eq!(loading_edge(Some(&idle), &snapshot(r#"{"tab_id":1,"loading":true}"#)), None);
    }

    #[test]
    fn a_page_load_clears_the_paused_state() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.browser_comment.tab_mut("t1").paused = true;
        s.browser_comment.tab_mut("t2").paused = true;
        assert!(apply_loading_edges(&mut s, vec![("t1".into(), true), ("other".into(), true)]));
        assert!(!s.browser_comment.tab("t1").unwrap().paused);
        assert!(s.browser_comment.tab("t2").unwrap().paused);
        assert!(!apply_loading_edges(&mut s, vec![("t1".into(), true)]), "nothing left to clear");
    }

    #[test]
    fn activity_events_show_the_point_and_yield_pill_and_fade() {
        let mut viewer = Viewer::default();
        viewer.activity_event(&serde_json::json!({
            "target": "tab", "state": "acting", "action": "click", "x": 40.0, "y": 60.0, "at": 100.0
        }));
        let activity = viewer.activity("tab").unwrap();
        assert_eq!((activity.state.as_str(), activity.action.as_str()), ("acting", "click"));
        let (x, y, alpha) = activity.marker(100.0).unwrap();
        assert_eq!((x, y, alpha), (40.0, 60.0, 1.0));
        assert!(activity.marker(104.0).unwrap().2 < 0.4);
        assert!(activity.marker(106.0).is_none());

        viewer.activity_event(&serde_json::json!({"target": "tab", "state": "waiting"}));
        assert_eq!(viewer.activity("tab").unwrap().state, "waiting");
        viewer.activity_event(&serde_json::json!({"target": "tab", "state": "idle"}));
        assert!(viewer.activity("tab").is_none());
    }
}
