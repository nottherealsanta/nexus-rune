//! Connect the Core browser pane to the engine's local viewer.
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, atomic::{AtomicU64, Ordering}};
use rune::{NativeSurface, Waker};
use crate::{app::State, net};
use super::{mach_pipe::{MachReceiver, Surfaces}, protocol::{self, EngineMsg, HostMsg, TabSnapshot}, transport::Transport};

static NEXT_SERVICE: AtomicU64 = AtomicU64::new(1);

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
    pending_input: HashMap<String, Vec<HostMsg<'static>>>,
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
        if self.sizes.get(&tab.tab_id) == Some(&size) { return; }
        if let Some(transport) = &self.transport {
            if transport.send(&HostMsg::Resize { tab_id: tab.tab_id, width_pt: size.0, height_pt: size.1, scale: size.2 }).is_ok() {
                self.sizes.insert(tab.tab_id, size);
            }
        }
    }
    pub fn browser_event(&mut self) {
        if self.transport.is_none() { self.retry_at = 0.0; }
    }
    pub fn tab_id(&self, id: &str) -> Option<u64> { Some(protocol::resolve(&self.tabs, id)?.tab_id) }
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
        self.pending_input.clear();
    }
}

/// Keep input ordered behind Core's ownership transfer, including releases arriving in flight.
pub fn input(s: &mut State, id: &str, msg: HostMsg<'static>, takes_control: bool) {
    if let Some(queue) = s.live_browser.pending_input.get_mut(id) { queue.push(msg); return; }
    crate::browser_comment::report_input(s, id);
    let agent = s.resources.tabs.iter().find(|tab| tab.id == id).is_some_and(|tab| tab.controller == "agent");
    if !agent { s.live_browser.send(&msg); return; }
    if !takes_control { return; }
    s.live_browser.pending_input.insert(id.to_owned(), vec![msg]);
    let id = id.to_owned();
    let path = format!("/api/browser/tabs/{}/control", crate::panes::encode(&id));
    net::send(&s.handle, "POST", path, Some(serde_json::json!({"action":"take"})), move |s: &mut State, result, _| {
        let Some(queued) = s.live_browser.pending_input.remove(&id) else { return };
        match result {
            Ok(_) => {
                if let Some(tab) = s.resources.tabs.iter_mut().find(|tab| tab.id == id) { tab.controller = "user".into(); }
                for msg in queued { s.live_browser.send(&msg); }
                s.model.bump();
            }
            Err(error) => { s.notice = Some(format!("Could not take browser control: {error}")); }
        }
    });
}

pub fn poll(s: &mut State, tx: &mut rune::Tx, pane_ids: &[String]) -> bool {
    if pane_ids.is_empty() {
        if s.live_browser.transport.is_some() { s.live_browser.disconnect(); s.model.bump(); return true; }
        return false;
    }
    let mut redraw = false;
    let live = &mut s.live_browser;
    if let Some(transport) = &live.transport {
        let mut changed = false;
        let mut disconnected = false;
        loop {
            match transport.messages.try_recv() {
                Ok(EngineMsg::Tabs { tabs }) => { live.tabs = tabs; changed = true; }
                Ok(EngineMsg::TabUpdate { tab }) => {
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
                        Ok((receiver, transport, surfaces)) => { s.live_browser.receiver = Some(receiver); s.live_browser.transport = Some(transport); s.live_browser.surfaces = surfaces; s.model.bump(); }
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
}
