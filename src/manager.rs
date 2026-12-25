//! The desktop Manager (docs/manager.md): a header dot matrix, a small header menu, centred card modals
//! and the debug-session link. No timeline of its own: Core keeps the hidden episode, and cards show what
//! the Manager asks. Voice uses Core's shared duplex/live/cascade audio route.

use rune::Tx;
use serde_json::{Value, json};

use crate::app::{self, State};
use crate::net;

pub const CARD_STALE: &str = "That card has changed";

pub struct ManagerUi {
    /// `manager.context`'s read-only debug text (Core formats it).
    pub context: Option<ManagerContext>,
    pub card_scroll: std::rc::Rc<std::cell::Cell<(f32, f32)>>,
    pub busy: bool,
    pub start_epoch: u64,
    pub call: Option<String>,
    pub phase: String,
    /// Manager work in flight (Core `working`, independent of whether the voice is speaking).
    pub working: bool,
    pub error: Option<String>,
    pub card: Option<Value>,
    pub last_card: Option<Value>,
    pub card_notice: Option<String>,
    pub closed_by_client: Option<String>,
    pub card_choice: usize,
    pub user_talking: bool,
    pub consent: Option<Value>,
    pub client: String,
    /// The voice is enabled unless the user pressed Disconnect / Stop.
    pub voice_enabled: bool,
    pub audio_requested: bool,
    pub live: bool,
    pub voice_connecting: bool,
    pub muted: bool,
    pub listening: bool,
    pub speaking: bool,
    /// The call's mode from `/api/manager/start` (`duplex`, `live` or `cascade`).
    pub mode: String,
    pub pending_audio: bool,
    /// Pointer over the header indicator: it reads Stop while a live voice is open.
    pub indicator_hover: bool,
    /// Keyboard (not pointer) focus on the header control.
    pub indicator_focus: bool,
    /// The header control's right-click menu is open, at the pointer when it has one.
    pub menu_open: bool,
    pub menu_at: Option<(f32, f32)>,
    pub wave_t: f64,
    pub wave_ticking: bool,
    /// The runtime frame clock the header wave steps on (`app::poll`'s `clock`), so motion follows the
    /// virtual frame clock in headless runs instead of the wall clock.
    pub wave_clock: f64,
    /// The header waveform's two smoothed lanes: the user's microphone (blue) and the Manager's voice (violet).
    pub wave_user_smooth: f32,
    pub wave_mgr_smooth: f32,
    pub wave_step_at: f64,
    /// The header control's animated state (mode, transitions and ending).
    pub header: crate::manager_ui::HeaderState,
}

impl Default for ManagerUi {
    fn default() -> Self {
        ManagerUi {
            context: None, card_scroll: Default::default(), busy: false, start_epoch: 0, call: None, phase: String::new(), working: false,
            error: None, card: None, last_card: None, card_notice: None, closed_by_client: None, card_choice: 0, user_talking: false, consent: None,
            client: String::new(), voice_enabled: true,
            audio_requested: false, live: false, voice_connecting: false, muted: false, listening: false,
            speaking: false, mode: String::new(), pending_audio: false,
            indicator_hover: false, indicator_focus: false, menu_open: false, menu_at: None, wave_t: 0.0, wave_ticking: false, wave_clock: 0.0,
            wave_user_smooth: 0.0, wave_mgr_smooth: 0.0, wave_step_at: 0.0,
            header: crate::manager_ui::HeaderState::default(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ManagerContext { pub title: String, pub text: String }

/// The header wave's drawing mode (NSH's `WaveMode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaveMode { Listening, Speaking, Thinking, Settling, Still, Muted }

pub fn wave_mode(voice_connected: bool, connecting: bool, listening: bool, muted: bool, speaking: bool, phase: &str, live: bool) -> WaveMode {
    if !voice_connected && !connecting { WaveMode::Still }
    else if connecting { WaveMode::Thinking }
    else if listening && !muted { WaveMode::Listening }
    else if speaking { WaveMode::Speaking }
    else if phase != "idle" { WaveMode::Thinking }
    else if live && muted { WaveMode::Muted }
    else { WaveMode::Settling }
}

pub fn voice_connected(s: &State) -> bool { s.manager_ui.voice_enabled && (s.manager_ui.live || s.manager_ui.audio_requested) }
/// A voice socket is open: duplex, cascade or GPT-Live (the header Stop, Mute and the live wave).
pub fn voice_live(s: &State) -> bool { s.manager_ui.live }
pub fn wave_visible(s: &State) -> bool {
    (s.is_phone() && s.phone.page == crate::phone::Page::Manager) || crate::manager_ui::header_requests_frames(s)
}
pub fn wave_moving(s: &State) -> bool {
    let m = &s.manager_ui;
    (voice_connected(s) || m.voice_connecting) && (m.voice_connecting || (m.listening && !m.muted) || m.speaking || m.phase != "idle")
}
/// The headless snapshot seam (`NEXUS_RUNE_LIVE_MOCK=mic|speaking`) stands in for the call's RMS levels.
fn mock_levels() -> Option<(f32, f32)> {
    match std::env::var("NEXUS_RUNE_LIVE_MOCK").ok().as_deref() {
        Some("mic") => Some((0.8, 0.0)),
        Some("speaking") => Some((0.0, 0.8)),
        Some(s) if s.starts_with("mic:") => Some((s[4..].parse().unwrap_or(0.8), 0.0)),
        Some(s) if s.starts_with("speaking:") => Some((0.0, s[9..].parse().unwrap_or(0.8))),
        Some("both") => Some((0.8, 0.8)),
        Some(s) if s.starts_with("both:") => { let lv = s[5..].parse().unwrap_or(0.8); Some((lv, lv)) }
        _ => None,
    }
}
pub(crate) fn live_levels() -> (f32, f32) {
    mock_levels().unwrap_or_else(crate::manager_live::levels)
}

pub fn current_wave(s: &State) -> WaveMode {
    let (_, speech) = if s.manager_ui.live { live_levels() } else { (0.0, 0.0) };
    let speaking = s.manager_ui.speaking || (s.manager_ui.live && speech > 0.03);
    let listening = s.manager_ui.listening || (s.manager_ui.live && !speaking);
    wave_mode(voice_connected(s), s.manager_ui.voice_connecting, listening, s.manager_ui.muted, speaking, &s.manager_ui.phase, voice_live(s))
}
pub fn wave_level(s: &State) -> f32 {
    if !s.manager_ui.live { return 0.5; }
    let (mic, speech) = live_levels();
    if current_wave(s) == WaveMode::Speaking { speech } else { mic }
}

/// The header waveform's raw inputs: (user, Manager) levels. Both can be non-zero at once (barge-in).
pub fn header_levels(s: &State) -> (f32, f32) {
    let m = &s.manager_ui;
    if m.live {
        let (mic, speech) = live_levels();
        let user = if !m.muted && mic > 0.03 { mic } else { 0.0 };
        let mgr = if speech > 0.03 { speech } else { 0.0 };
        return (user, mgr);
    }
    (0.0, if m.speaking { 0.55 } else { 0.0 })
}

pub fn enabled(s: &State) -> bool { s.manager.as_ref().and_then(|m| m["enabled"].as_bool()).unwrap_or(false) }

pub fn blocker(s: &State) -> Option<&'static str> {
    let st = s.manager.as_ref()?;
    if st["enabled"].as_bool() == Some(false) { Some("Manager is off. Turn it on in Settings › Manager.") } else { None }
}

fn client_id(s: &mut State) -> String {
    if s.manager_ui.client.is_empty() { s.manager_ui.client = format!("rune-desktop-{:x}", (crate::fmt::now() * 1000.0) as u64); }
    s.manager_ui.client.clone()
}

/// Fold `GET /api/manager` into the UI: the call, its phase, the card modal and `last_card`.
pub fn sync_status(s: &mut State) {
    let Some(status) = s.manager.as_ref().cloned() else { return };
    let Some(call) = status.get("call").filter(|c| !c.is_null()) else {
        s.manager_ui.call = None;
        s.manager_ui.working = false;
        s.manager_ui.card = None;
        s.manager_ui.card_notice = None;
        s.manager_ui.card_choice = 0;
        s.manager_ui.closed_by_client = None;
        s.manager_ui.last_card = None;
        s.manager_ui.user_talking = false;
        return;
    };
    s.manager_ui.working = status.get("working").and_then(Value::as_bool)
        .or_else(|| call.get("working").and_then(Value::as_bool)).unwrap_or(false);
    let ours = !s.manager_ui.client.is_empty() && call["holder"].as_str() == Some(s.manager_ui.client.as_str());
    s.manager_ui.call = ours.then(|| call["call_id"].as_str().map(str::to_owned)).flatten();
    if let Some(phase) = call["phase"].as_str() { s.manager_ui.phase = phase.to_owned(); }
    if let Some(mode) = call["mode"].as_str() { s.manager_ui.mode = mode.to_owned(); }
    if let Some(err) = call.get("error").filter(|e| !e.is_null()) {
        s.manager_ui.error = Some(err["message"].as_str().or_else(|| err.as_str()).unwrap_or("Manager error").to_owned());
    }
    let last = call.get("last_card").filter(|v| v.is_object()).cloned();
    match call.get("card").filter(|c| c.is_object()) {
        Some(card) => {
            let id = card.get("id").and_then(Value::as_str).unwrap_or("");
            let open = s.manager_ui.card.as_ref().and_then(|c| c.get("id")).and_then(Value::as_str);
            if open != Some(id) { show_card(s, card.clone()); }
            s.manager_ui.last_card = last;
        }
        None => {
            let reopened = s.manager_ui.card.as_ref().is_some_and(|c| {
                last.as_ref().and_then(|v| v.get("id")).and_then(Value::as_str) == c.get("id").and_then(Value::as_str)
            });
            if !reopened { s.manager_ui.card = None; s.manager_ui.card_choice = 0; }
            s.manager_ui.last_card = last;
        }
    }
}

/// One call is on this client (or opening on it).
pub fn call_active(s: &State) -> bool {
    s.manager_ui.call.is_some() || voice_live(s) || s.manager_ui.voice_connecting || s.manager_ui.busy
}

/// The header Manager control's left click: start a voice call when none is running, end it otherwise.
/// It never opens the dropdown.
pub fn header_press(s: &mut State) {
    if call_active(s) { stop_call(s); } else { start_voice_call(s); }
    ensure_wave_tick(s);
}

/// Start the control call with voice (the header click's start path, POST /api/manager/start).
pub fn start_voice_call(s: &mut State) {
    if let Some(why) = blocker(s) { s.notice = Some(why.into()); return; }
    s.manager_ui.voice_enabled = true;
    app::load_manager(s);
    start_call(s, true);
    ensure_wave_tick(s);
}

/// `manager.start`: start the call without opening a panel or the microphone.
pub fn start(s: &mut State) {
    if let Some(why) = blocker(s) { s.notice = Some(why.into()); return; }
    s.manager_ui.audio_requested = false;
    app::load_manager(s);
    start_call(s, false);
    ensure_wave_tick(s);
}

/// Open the header control's small menu (right click, or the `manager.header` command).
pub fn open_menu(s: &mut State, at: Option<(f32, f32)>) {
    s.manager_ui.menu_open = true;
    s.manager_ui.menu_at = at;
    s.model.bump();
}

pub fn close_menu(s: &mut State) {
    if !s.manager_ui.menu_open { return; }
    s.manager_ui.menu_open = false;
    s.manager_ui.menu_at = None;
    s.model.bump();
}

pub fn toggle_wake(s: &mut State) {
    close_menu(s);
    crate::wake::set_enabled(s, !s.wake.settings.enabled());
}

/// Start the call's voice when the voice is enabled and no local socket is open.
pub fn ensure_voice(s: &mut State) {
    if !s.manager_ui.voice_enabled || s.manager_ui.voice_connecting || s.manager_ui.live { return; }
    start_call(s, true);
}

/// `manager.audio_toggle`: Connect starts the voice, Disconnect stops only the audio. The call, its typed
/// field and the backend session stay either way.
pub fn toggle_audio(s: &mut State) {
    if voice_connected(s) || s.manager_ui.voice_connecting {
        s.manager_ui.voice_enabled = false;
        stop_voice(s);
    } else {
        s.manager_ui.voice_enabled = true;
        ensure_voice(s);
    }
    ensure_wave_tick(s);
}

/// Stop the audio only (header Stop, Disconnect). Never ends the control call.
pub fn stop_voice(s: &mut State) {
    s.manager_ui.audio_requested = false;
    s.manager_ui.live = false;
    s.manager_ui.voice_connecting = false;
    s.manager_ui.muted = false;
    s.manager_ui.listening = false;
    s.manager_ui.speaking = false;
    crate::manager_live::stop();
    let call = s.manager_ui.call.clone();
    if let Some(stream) = s.stream_id.clone() {
        core_post(s, "/api/manager/live/stop", stop_body(stream, call));
    }
}

/// `manager.mute_toggle`: the live connection and its speech stay; only the microphone stops.
pub fn toggle_mute(s: &mut State) {
    if !s.manager_ui.live { return; }
    let muted = !s.manager_ui.muted;
    s.manager_ui.muted = muted;
    if muted { s.manager_ui.listening = false; }
    crate::manager_live::set_muted(muted);
}

/// `manager.talk`: start a call when none is running, barge in when the Manager is busy/speaking,
/// and open the voice.
pub fn talk(s: &mut State) {
    if s.manager_ui.call.is_none() && s.manager_ui.voice_connecting {
        ensure_wave_tick(s);
        return;
    }
    if s.manager_ui.call.is_none() && blocker(s).is_some() {
        if let Some(why) = blocker(s) { s.notice = Some(why.into()); }
        return;
    }
    if s.manager_ui.muted { toggle_mute(s); }
    if s.manager_ui.speaking || s.manager_ui.phase != "idle" { cancel_turn(s); }
    s.manager_ui.voice_enabled = true;
    if !s.manager_ui.live {
        ensure_voice(s);
    }
    ensure_wave_tick(s);
}

/// Barge-in / `manager.turn_cancel`: drop our speech and the remaining sentences, mute the voice's speech
/// and ask Core to cancel the turn (Core keeps it if a tool already changed a session).
pub fn cancel_turn(s: &mut State) {
    if s.manager_ui.speaking { crate::manager_ui::request_interrupt(s); }
    stop_speech(s);
    if let Some(stream) = s.stream_id.clone() {
        net::send(&s.handle, "POST", "/api/manager/cancel", Some(json!({"stream_id": stream})), |s: &mut State, r, _| {
            if let Err(e) = r { s.manager_ui.error = Some(e); }
        });
    }
}

/// `manager.speech_stop`: stop this sentence and mute the rest of the turn's speech, without cancel.
pub fn stop_speech(s: &mut State) {
    s.manager_ui.speaking = false;
    crate::manager_live::interrupt();
}

/// Start the control call with or without audio; a live call then opens Core's GPT-Live half.
fn start_call(s: &mut State, audio: bool) { start_call_via(s, audio, "/api/manager/start"); }

/// The wake word always starts the Manager: Core enables it if needed and starts a call in its mode.
pub fn wake_start(s: &mut State) {
    crate::wake::wake_log(format!(
        "wake_start begin live={} busy={} connecting={} call={} mode={}",
        s.is_live(),
        s.manager_ui.busy,
        s.manager_ui.voice_connecting,
        s.manager_ui.call.is_some(),
        s.manager_ui.mode,
    ));
    if !s.is_live() {
        crate::wake::wake_log("wake_start rejected reason=read_only_core");
        s.notice = Some("Read-only until Core is connected again.".into());
        return;
    }
    s.manager_ui.voice_enabled = true;
    s.manager_ui.audio_requested = true;
    start_call_via(s, true, "/api/manager/wake");
    ensure_wave_tick(s);
}

fn start_call_via(s: &mut State, audio: bool, path: &'static str) {
    let wake = path == "/api/manager/wake";
    if s.manager_ui.busy {
        if wake {
            crate::wake::wake_log(format!(
                "wake_start rejected reason=busy call={} connecting={}",
                s.manager_ui.call.is_some(),
                s.manager_ui.voice_connecting,
            ));
        }
        return;
    }
    if !wake {
        if let Some(why) = blocker(s) {
            s.manager_ui.error = Some(why.into());
            return;
        }
    }
    let Some(stream) = s.stream_id.clone() else {
        if wake { crate::wake::wake_log("wake_start rejected reason=no_stream"); }
        if audio { s.manager_ui.error = Some("Core is not connected: the Manager is unavailable.".into()); }
        return;
    };
    if audio {
        let mode = if s.manager_ui.call.is_some() { s.manager_ui.mode.as_str() }
            else { s.manager.as_ref().and_then(|m| m.get("mode")).and_then(Value::as_str).unwrap_or("duplex") };
        if mode == "live" {
            if let Some(c) = s.manager.as_ref().and_then(|m| m.get("live_consent")).filter(|c| c["required"].as_bool() == Some(true) && c.get("accepted_at").is_none_or(Value::is_null)) {
                if wake {
                    crate::wake::wake_log("wake_start deferred reason=live_consent");
                }
                s.manager_ui.consent = Some(c.clone());
                s.manager_ui.pending_audio = true;
                return;
            }
        }
        if let Some(c) = s.manager.as_ref().and_then(|m| m.get("consent")).filter(|c| c["required"].as_bool() == Some(true) && c.get("accepted_at").is_none_or(Value::is_null)) {
            if wake {
                crate::wake::wake_log("wake_start deferred reason=consent");
            }
            s.manager_ui.consent = Some(c.clone());
            s.manager_ui.pending_audio = true;
            return;
        }
    }
    if s.manager_ui.call.is_some() {
        if wake {
            crate::wake::wake_log(format!(
                "wake_start existing_call call={} mode={} -> start_voice_mode audio={audio}",
                s.manager_ui.call.as_deref().unwrap_or("?"),
                s.manager_ui.mode,
            ));
        }
        if audio { start_voice_mode(s); }
        return;
    }
    s.manager_ui.busy = true;
    s.manager_ui.start_epoch = s.manager_ui.start_epoch.wrapping_add(1);
    let epoch = s.manager_ui.start_epoch;
    if audio { s.manager_ui.voice_connecting = true; }
    let body = json!({"stream_id": stream, "client_id": client_id(s), "audio": audio});
    if cfg!(test) { POSTS.with(|p| p.borrow_mut().push(path.to_owned())); return; }
    if wake {
        crate::wake::wake_log(format!(
            "POST /api/manager/wake sent stream={} client={} audio={audio}",
            body["stream_id"].as_str().unwrap_or("?"),
            body["client_id"].as_str().unwrap_or("?"),
        ));
    }
    let sent_at = crate::fmt::now();
    net::send(&s.handle, "POST", path, Some(body), move |s: &mut State, r, _| {
        start_reply(s, r, audio, path, sent_at, epoch);
    });
}

/// The answer to `start_call_via`: ignore a reply whose call was stopped meanwhile, ending a late call in Core.
fn start_reply(s: &mut State, r: Result<Value, String>, audio: bool, path: &'static str, sent_at: f64, epoch: u64) {
    let wake = path == "/api/manager/wake";
    if epoch != s.manager_ui.start_epoch {
        if let Ok(v) = r {
            if let (Some(stream), Some(call_id)) = (s.stream_id.clone(), v.get("call_id").and_then(Value::as_str)) {
                end_in_core(s, stop_body(stream, Some(call_id.to_owned())));
                s.model.bump();
            }
        }
        return;
    }
    s.manager_ui.busy = false;
    match r {
        Ok(v) => {
            if wake {
                crate::wake::wake_log(format!(
                    "POST /api/manager/wake ok call_id={} mode={} enabled_now={} roundtrip_ms={:.1}",
                    v.get("call_id").and_then(Value::as_str).unwrap_or("?"),
                    v.get("mode").and_then(Value::as_str).unwrap_or("?"),
                    v.get("enabled_now").and_then(Value::as_bool).unwrap_or(false),
                    (crate::fmt::now() - sent_at) * 1000.0,
                ));
            }
            call_started(s, &v, audio);
        }
        Err(e) => {
            if wake {
                crate::wake::wake_log(format!(
                    "POST /api/manager/wake failed roundtrip_ms={:.1} error={e}",
                    (crate::fmt::now() - sent_at) * 1000.0,
                ));
            }
            s.manager_ui.voice_connecting = false;
            s.manager_ui.error = Some(e);
            if audio { s.manager_ui.voice_enabled = false; }
        }
    }
    reload_after_change(s);
    if wake { crate::wake::sync_runtime(s); }
    s.model.bump();
}

/// Core has started or ended the call: drop the reads still on the way and ask once more, so nothing else in
/// the status (enabled, mode, consent) stays stale.
fn reload_after_change(s: &mut State) {
    s.manager_ui.start_epoch = s.manager_ui.start_epoch.wrapping_add(1);
    app::load_manager(s);
}

/// Core answered an end. A start that is pending by now reloads with its own reply.
fn call_ended(s: &mut State) {
    if !s.manager_ui.busy { reload_after_change(s); }
}

fn end_in_core(s: &mut State, body: Value) {
    if cfg!(test) { POSTS.with(|p| p.borrow_mut().push("/api/manager/stop".to_owned())); return; }
    net::send(&s.handle, "POST", "/api/manager/stop", Some(body), |s: &mut State, _, _| call_ended(s));
}

/// Core answered `start` (or `wake`): hold the call and open the voice its mode names.
pub(crate) fn call_started(s: &mut State, v: &Value, audio: bool) {
    s.manager_ui.call = v.get("call_id").and_then(Value::as_str).map(str::to_owned);
    s.manager_ui.mode = v.get("mode").and_then(Value::as_str).unwrap_or("duplex").to_owned();
    s.manager_ui.last_card = None;
    if audio {
        s.manager_ui.audio_requested = true;
        start_voice_mode(s);
    }
}

/// Open the held call's 24 kHz voice socket: duplex, live and cascade share the route; unknown modes fail visibly.
fn start_voice_mode(s: &mut State) {
    match s.manager_ui.mode.as_str() {
        "duplex" | "live" | "cascade" => start_live(s),
        other => {
            s.manager_ui.voice_connecting = false;
            s.manager_ui.audio_requested = false;
            s.manager_ui.error = Some(format!("Manager voice mode \"{other}\" is not supported by this client."));
            s.model.bump();
        }
    }
}

fn start_live(s: &mut State) {
    let Some(stream) = s.stream_id.clone() else { return };
    s.manager_ui.voice_connecting = true;
    s.manager_ui.error = None;
    // Headless snapshots have no audio devices or WebSocket server; this seam only stands in for the socket.
    if std::env::var_os("NEXUS_RUNE_LIVE_MOCK").is_some() { live_ready(s); return; }
    if cfg!(test) { POSTS.with(|p| p.borrow_mut().push("/api/manager/live/start".to_owned())); return; }
    let sid = stream.clone();
    let sent_at = crate::fmt::now();
    crate::wake::wake_log("POST /api/manager/live/start sent".to_owned());
    net::send(&s.handle, "POST", "/api/manager/live/start", Some(json!({"stream_id": stream})), move |s: &mut State, r, _| match r {
        Ok(_) => {
            let path = format!("/api/manager/live/audio?stream_id={}", crate::panes::encode(&sid));
            match net::socket_url(&path) {
                Ok(url) => {
                    crate::wake::wake_log(format!(
                        "POST /api/manager/live/start ok -> manager_live start stream={sid} roundtrip_ms={:.1}",
                        (crate::fmt::now() - sent_at) * 1000.0,
                    ));
                    crate::manager_live::start(s.handle.clone(), url);
                }
                Err(e) => {
                    crate::wake::wake_log(format!("manager live socket url failed: {e}"));
                    live_lost(s, e);
                }
            }
        }
        Err(e) => {
            crate::wake::wake_log(format!(
                "POST /api/manager/live/start failed roundtrip_ms={:.1} error={e}",
                (crate::fmt::now() - sent_at) * 1000.0,
            ));
            live_lost(s, e)
        }
    });
}

/// End the control call (the spoken End, `/manager stop`), locally and in Core.
pub fn stop_call(s: &mut State) {
    let stream = s.stream_id.clone();
    s.manager_ui.busy = false;
    s.manager_ui.start_epoch = s.manager_ui.start_epoch.wrapping_add(1);
    s.manager_ui.speaking = false;
    s.manager_ui.audio_requested = false;
    s.manager_ui.live = false;
    s.manager_ui.voice_connecting = false;
    s.manager_ui.muted = false;
    s.manager_ui.listening = false;
    let call = s.manager_ui.call.clone();
    s.manager_ui.phase = "idle".into();
    s.manager_ui.working = false;
    s.manager_ui.error = None;
    s.manager_ui.card = None;
    s.manager_ui.card_notice = None;
    s.manager_ui.card_choice = 0;
    s.manager_ui.closed_by_client = None;
    s.manager_ui.user_talking = false;
    crate::manager_live::stop();
    if let Some(stream) = stream {
        end_in_core(s, stop_body(stream, call));
    }
    s.manager_ui.call = None;
    s.model.bump();
}

/// A spoken "that's all" ends the call, like the End button and the stop key (the TUI's list).
pub fn ends_call(text: &str) -> bool {
    let words: String = text
        .to_lowercase()
        .replace(['\'', '\u{2019}'], "")
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    matches!(words.as_str(),
        "thats all" | "that is all" | "thats all for now" | "that is all for now"
        | "end the call" | "hang up" | "goodbye" | "bye")
}

thread_local! {
    /// Tests read the Core calls and the recorder start the Manager makes, in order.
    pub(crate) static POSTS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn core_post(s: &mut State, path: &str, body: Value) {
    if cfg!(test) { POSTS.with(|p| p.borrow_mut().push(path.to_owned())); return; }
    net::send(&s.handle, "POST", path.to_owned(), Some(body), |_: &mut State, _, _| {});
}

fn start_recorder(s: &mut State) {
    if cfg!(test) { POSTS.with(|p| p.borrow_mut().push("recorder.start".to_owned())); return; }
    crate::recorder::start(s);
}

fn stop_body(stream: String, call_id: Option<String>) -> Value {
    let mut body = json!({"stream_id": stream});
    if let Some(id) = call_id { body["call_id"] = json!(id); }
    body
}

/// Only public web pages open from a Manager event: `http` and `https`, one line, a host.
pub fn open_url_allowed(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"));
    rest.is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/') && !url.chars().any(|c| c.is_control() || c.is_whitespace()))
}

/// The global `open_url` event: the URL to open in the system browser (a new tab on the web), or `None` after a toast.
pub fn open_url_event(s: &mut State, data: &Value) -> Option<String> {
    match data["url"].as_str().filter(|url| open_url_allowed(url)) {
        Some(url) => Some(url.to_owned()),
        None => {
            s.alerts.toast(crate::alerts::Level::Warning, "Ignored a link that is not http or https", crate::fmt::now());
            None
        }
    }
}

/// The global `start_recording` event: end any voice call first, then start the recorder.
pub fn start_recording_event(s: &mut State) {
    let m = &s.manager_ui;
    if m.call.is_some() || m.busy || m.live { stop_call(s); }
    start_recorder(s);
}

/// The socket and both devices are open.
pub fn live_ready(s: &mut State) {
    s.manager_ui.live = true;
    s.manager_ui.audio_requested = true;
    s.manager_ui.voice_connecting = false;
    s.manager_ui.listening = true;
    s.manager_ui.speaking = false;
    s.manager_ui.error = None;
    let p = &mut s.phone.manager;
    p.live = true; p.audio_requested = true; p.voice_connecting = false; p.listening = true; p.speaking = false;
    s.model.bump();
    ensure_wave_tick(s);
}

/// The voice ended on its own or could not open; the control call and typed field stay.
pub fn live_lost(s: &mut State, why: String) {
    s.manager_ui.live = false;
    s.manager_ui.voice_connecting = false;
    s.manager_ui.audio_requested = false;
    s.manager_ui.muted = false;
    s.manager_ui.listening = false;
    s.manager_ui.speaking = false;
    s.manager_ui.error = Some(why.clone());
    let p = &mut s.phone.manager;
    p.live = false; p.voice_connecting = false; p.audio_requested = false; p.muted = false; p.listening = false; p.speaking = false; p.error = Some(why);
    crate::manager_live::stop();
    s.model.bump();
}

pub fn live_stopped(s: &mut State) {
    s.manager_ui.live = false;
    s.manager_ui.voice_connecting = false;
    s.phone.manager.live = false;
    s.phone.manager.voice_connecting = false;
    s.model.bump();
}

pub fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    s.manager_ui.wave_clock = clock;
    ensure_wave_tick(s);
    let animating = wave_visible(s);
    if animating { tx.wake_after(std::time::Duration::from_millis(33)); }
    let (user, speech) = live_levels();
    let speaking = speech > 0.03;
    if s.manager_ui.live && speaking != s.manager_ui.speaking {
        s.manager_ui.speaking = speaking;
        s.manager_ui.listening = !speaking;
        s.model.bump();
    }
    if s.phone.manager.live && speaking != s.phone.manager.speaking {
        s.phone.manager.speaking = speaking;
        s.phone.manager.listening = !speaking;
        s.model.bump();
    }
    let user_talking = s.manager_ui.live && !s.manager_ui.muted && user > 0.05;
    maybe_auto_dismiss(s, user_talking);
    animating
}

/// Auto-dismiss a non-sticky card when the user's microphone lane starts becoming active during a call.
fn maybe_auto_dismiss(s: &mut State, user_talking: bool) {
    let started = user_talking && !s.manager_ui.user_talking;
    s.manager_ui.user_talking = user_talking;
    if !started || s.manager_ui.call.is_none() || s.manager_ui.card.is_none() { return; }
    let sticky = s.manager_ui.card.as_ref().is_some_and(|c| {
        matches!(c.get("type").and_then(Value::as_str), Some("choices" | "approval" | "question"))
    });
    if !sticky { dismiss_card(s); }
}

pub fn ensure_wave_tick(s: &mut State) {
    let now = s.manager_ui.wave_clock;
    crate::manager_ui::step_header_wave(s, now);
    if !wave_visible(s) { s.manager_ui.wave_ticking = false; return; }
    s.manager_ui.wave_ticking = true;
}

/// Accept or refuse the privacy notice; accepting sends the line that was waiting for it.
pub fn consent_answer(s: &mut State, accept: bool) {
    let Some(c) = s.manager_ui.consent.take() else { return };
    if !accept { return; }
    let mut body = json!({"accept": true, "version": c["version"].clone()});
    if c["provider"].as_str() == Some("codex") { body["provider"] = json!("codex"); }
    net::send(&s.handle, "POST", "/api/manager/consent", Some(body), move |s: &mut State, r, _| match r {
        Ok(_) => {
            app::load_manager(s);
            if s.manager_ui.pending_audio {
                s.manager_ui.pending_audio = false;
                start_call(s, true);
            }
        }
        Err(e) => s.manager_ui.error = Some(e),
    });
}

/// `manager.*` events for the held call.
pub fn event(s: &mut State, ev: &Value) {
    let ty = ev.get("type").and_then(Value::as_str).unwrap_or_default();
    if !ty.starts_with("manager.") { return; }
    let d = ev.get("data").cloned().unwrap_or(Value::Null);
    let mine = s.manager_ui.call.clone();
    let call = d.get("call_id").and_then(Value::as_str);
    if ty == "manager.state" && d.get("active").and_then(Value::as_bool) != Some(false) && mine.as_deref() != call && mine.is_some() {
        s.manager_ui.call = None;
        stop_voice(s);
        clear_call_card(s);
        s.manager_ui.last_card = None;
        s.notice = Some("Moved to another client".into());
        s.model.bump();
        return;
    }
    if mine.is_none() || call != mine.as_deref() { return; }
    match ty {
        "manager.state" => {
            if d.get("active").and_then(Value::as_bool) == Some(false) {
                s.manager_ui.call = None;
                s.manager_ui.phase = "idle".into();
                s.manager_ui.working = false;
                clear_call_card(s);
                s.manager_ui.last_card = None;
                stop_voice(s);
                return;
            }
            s.manager_ui.phase = d.get("phase").and_then(Value::as_str).unwrap_or("idle").to_owned();
            s.manager_ui.working = d.get("working").and_then(Value::as_bool).unwrap_or(false);
            s.manager_ui.error = d.get("error").filter(|e| !e.is_null()).map(|e| e["message"].as_str().or_else(|| e.as_str()).unwrap_or("Manager error").to_owned());
        }
        "manager.caption" => {
            let text = d.get("text").and_then(Value::as_str).unwrap_or_default().trim();
            if !text.is_empty() {
                let user = d.get("role").and_then(Value::as_str) == Some("user");
                if user && s.manager_ui.live && ends_call(text) {
                    stop_call(s);
                    return;
                }
            }
        }
        "manager.card" => match d.get("card").and_then(Value::as_object) {
            None => {
                let ours = s.manager_ui.closed_by_client.take().is_some();
                if !ours { s.manager_ui.last_card = None; }
                s.manager_ui.card = None;
                s.manager_ui.card_notice = None;
                s.manager_ui.card_choice = 0;
            }
            Some(_) => show_card(s, d["card"].clone()),
        },
        _ => {}
    }
    s.model.bump();
}

fn clear_call_card(s: &mut State) {
    s.manager_ui.card = None;
    s.manager_ui.card_notice = None;
    s.manager_ui.card_choice = 0;
    s.manager_ui.closed_by_client = None;
    s.manager_ui.user_talking = false;
}

fn show_card(s: &mut State, card: Value) {
    s.manager_ui.card = Some(card);
    s.manager_ui.last_card = None;
    s.manager_ui.card_notice = None;
    s.manager_ui.card_choice = 0;
    s.manager_ui.closed_by_client = None;
    s.manager_ui.card_scroll.set((0.0, 0.0));
    s.model.bump();
}

pub fn dismiss_card(s: &mut State) {
    let Some(card) = s.manager_ui.card.take() else { return };
    let id = card.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
    s.manager_ui.last_card = Some(card);
    s.manager_ui.closed_by_client = Some(id.clone());
    s.manager_ui.card_notice = None;
    s.manager_ui.card_choice = 0;
    s.model.bump();
    let Some(stream) = s.stream_id.clone() else { return };
    net::send(&s.handle, "POST", "/api/manager/card/dismiss", Some(json!({"stream_id": stream, "card_id": id})), |_: &mut State, _, _| {});
}

pub fn reopen_last_card(s: &mut State) {
    let Some(card) = s.manager_ui.last_card.clone() else { return };
    s.manager_ui.card = Some(card);
    s.manager_ui.card_notice = None;
    s.manager_ui.card_choice = 0;
    s.manager_ui.closed_by_client = None;
    s.manager_ui.card_scroll.set((0.0, 0.0));
    s.model.bump();
}

fn card_options(card: &Value) -> usize {
    card.get("options").and_then(Value::as_array).map_or(0, Vec::len)
}

pub fn card_max_n(s: &State) -> usize {
    let Some(card) = s.manager_ui.card.as_ref() else { return 0 };
    card_rows(card).iter().filter_map(|r| r.get("n").and_then(Value::as_i64)).max().unwrap_or(0).max(0) as usize
}

pub fn card_rows(card: &Value) -> Vec<Value> {
    if card.get("type").and_then(Value::as_str) == Some("sessions") {
        card.get("rows").and_then(Value::as_array).cloned().unwrap_or_default()
    } else {
        ["needs_you", "running", "finished"].iter()
            .flat_map(|k| card.pointer(&format!("/columns/{k}")).and_then(Value::as_array).cloned().unwrap_or_default())
            .collect()
    }
}

pub fn choose_option(s: &mut State, at: usize) {
    let Some(card) = s.manager_ui.card.clone() else { return };
    if card.get("type").and_then(Value::as_str) != Some("choices") { return; }
    let Some(option) = card.get("options").and_then(Value::as_array).and_then(|o| o.get(at)).and_then(Value::as_str).map(str::to_owned) else { return };
    let Some(id) = card.get("id").and_then(Value::as_str).map(str::to_owned) else { return };
    let mine = id.clone();
    net::send_detailed(&s.handle, "POST", "/api/manager/card/choose", Some(json!({"card_id": id, "option": option})), move |s: &mut State, r, _| match r {
        Ok(_) => {
            if s.manager_ui.card.as_ref().and_then(|c| c.get("id")).and_then(Value::as_str) == Some(mine.as_str()) {
                clear_call_card(s);
                s.manager_ui.last_card = None;
                s.model.bump();
            }
        }
        Err(e) if e.status == Some(409) || e.code.as_deref() == Some("card_stale") => {
            s.manager_ui.card_notice = Some(CARD_STALE.to_owned());
            s.notice = Some(CARD_STALE.to_owned());
            s.model.bump();
            app::load_manager(s);
        }
        Err(e) => { s.notice = Some(format!("Manager: {}", e.message)); s.model.bump(); }
    });
}

/// A numbered card row: open that session and dismiss the card.
pub fn pick_row(s: &mut State, n: i64) {
    let Some(card) = s.manager_ui.card.clone() else { return };
    let Some(row) = card_rows(&card).into_iter().find(|r| r.get("n").and_then(Value::as_i64) == Some(n)) else { return };
    let Some(id) = row.get("session_id").and_then(Value::as_str).map(str::to_owned) else { return };
    if !s.model.sessions.contains_key(&id) {
        s.notice = Some("That session no longer exists.".into());
        return;
    }
    dismiss_card(s);
    app::open_session(s, id);
}

/// Keys while the card modal is open: it owns every bare key (ctrl/cmd chords stay the app's).
pub fn card_key(s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    let Some(card) = s.manager_ui.card.as_ref() else { return false };
    if ev.mods.cmd || ev.mods.ctrl { return false; }
    let kind = card.get("type").and_then(Value::as_str).unwrap_or("").to_owned();
    let options = card_options(card);
    match ev.key {
        rune::Key::Escape => { dismiss_card(s); return true; }
        rune::Key::Text(ref t) if t == " " => { talk(s); return true; }
        rune::Key::PageUp => { scroll_card(s, -1, tx); return true; }
        rune::Key::PageDown => { scroll_card(s, 1, tx); return true; }
        rune::Key::Home => { scroll_card_to(s, 0.0, tx); return true; }
        rune::Key::End => { scroll_card_to(s, f32::MAX, tx); return true; }
        rune::Key::Up | rune::Key::Left if kind == "choices" => { move_choice(s, -1); return true; }
        rune::Key::Down | rune::Key::Right if kind == "choices" => { move_choice(s, 1); return true; }
        rune::Key::Enter if kind == "choices" => { choose_option(s, s.manager_ui.card_choice); return true; }
        rune::Key::Up => { scroll_card(s, -1, tx); return true; }
        rune::Key::Down => { scroll_card(s, 1, tx); return true; }
        _ => {}
    }
    if let rune::Key::Text(ref text) = ev.key
        && let Some(n) = text.chars().next().and_then(|c| c.to_digit(10)).filter(|n| *n >= 1)
    {
        let n = n as usize;
        if kind == "choices" && n <= options && n <= 6 {
            choose_option(s, n - 1);
            return true;
        }
        if card_max_n(s) >= n {
            pick_row(s, n as i64);
            return true;
        }
    }
    true
}

fn move_choice(s: &mut State, delta: isize) {
    let Some(card) = s.manager_ui.card.as_ref() else { return };
    let len = card_options(card) as isize;
    if len <= 0 { return; }
    s.manager_ui.card_choice = (s.manager_ui.card_choice as isize + delta).rem_euclid(len) as usize;
    s.model.bump();
}

fn scroll_card(s: &mut State, page: isize, tx: &mut Tx) {
    let (offset, max) = s.manager_ui.card_scroll.get();
    let next = (offset + page as f32 * 160.0).clamp(0.0, max);
    s.manager_ui.card_scroll.set((next, max));
    tx.scroll_to_y("manager-card-body", next);
}

fn scroll_card_to(s: &mut State, y: f32, tx: &mut Tx) {
    let (_, max) = s.manager_ui.card_scroll.get();
    let next = y.clamp(0.0, max);
    s.manager_ui.card_scroll.set((next, max));
    tx.scroll_to_y("manager-card-body", next);
}

pub fn card_title(card: &Value) -> String {
    if let Some(t) = card["title"].as_str().filter(|t| !t.trim().is_empty()) { return t.to_owned(); }
    match card["type"].as_str().unwrap_or("") {
        "board" => card["project"].as_str().map_or("Sessions".into(), |p| format!("Sessions in {p}")),
        "sessions" => "Matching sessions".into(),
        "markdown" => "Markdown".into(),
        "diff" => "Diff".into(),
        "choices" => "Choices".into(),
        "approval" => "Approval".into(),
        "question" => "Question".into(),
        "diagram" => "Diagram".into(),
        "excerpt" => "Excerpt".into(),
        "note" => "Note".into(),
        other => {
            let kind = card["kind"].as_str().filter(|k| !k.is_empty()).unwrap_or(other);
            if kind.is_empty() { "Card".into() } else { kind.to_owned() }
        }
    }
}

pub fn column_of(state: &str) -> &'static str {
    match state { "needs_approval" | "needs_answer" | "blocked" | "failed" | "waiting" => "needs_you", "working" | "running" => "running", _ => "finished" }
}

pub fn state_word(state: &str) -> String {
    match state {
        "needs_approval" => "needs approval", "needs_answer" => "needs an answer", "working" => "running", "finished_unread" => "finished",
        other => return other.replace('_', " "),
    }.to_owned()
}

pub fn command(s: &mut State, id: &str, _tx: &mut Tx) -> bool {
    match id {
        "manager.context" => { open_context(s); true }
        "manager.all_sessions" => { app::show_general(s); true }
        "manager.card_mic" => { talk(s); true }
        "manager.header" => { open_menu(s, None); true }
        "manager.card_dismiss" => { dismiss_card(s); true }
        "manager.reopen_card" => { reopen_last_card(s); true }
        "manager.open_session" => {
            // Like the TUI: ask Core to ensure the current episode (POST creates it if missing; no audio
            // or model request), then open it. `GET /api/manager` carries no session id.
            if s.conn != crate::model::Conn::Live { s.notice = Some("Core is not connected: the Manager is unavailable.".into()); return true; }
            net::send(&s.handle, "POST", "/api/manager/session", None, |s: &mut State, r, _| match r {
                Ok(v) => match v["id"].as_str() {
                    Some(id) => app::open_session(s, id.to_owned()),
                    None => s.notice = Some("The Manager has no session yet.".into()),
                },
                Err(e) => s.notice = Some(format!("Could not open the Manager session: {e}")),
            });
            true
        }
        _ => false,
    }
}

/// `manager.context`: Core's formatted hidden context (episodes, recap, state deltas and log) in a
/// read-only debug modal. Not a timeline and not a chat (docs/manager.md).
pub fn open_context(s: &mut State) {
    if s.conn != crate::model::Conn::Live { s.notice = Some("Core is not connected: the Manager is unavailable.".into()); return; }
    net::send(&s.handle, "GET", "/api/manager/context", None, |s: &mut State, r, _| match r {
        Ok(v) => {
            s.manager_ui.context = Some(ManagerContext {
                title: v["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("Manager context").to_owned(),
                text: v["document"].as_str().filter(|t| !t.is_empty()).unwrap_or("The Manager has no context yet.").to_owned(),
            });
            s.model.bump();
        }
        Err(e) => s.notice = Some(e),
    });
}

/// `via Manager` for a timeline message's origin (the rows render it for every non-user origin).
pub fn via_label(origin: Option<&str>) -> Option<&'static str> {
    matches!(origin, Some("manager")).then_some("via Manager")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wave_modes_follow_the_call_state() {
        assert_eq!(wave_mode(false, false, false, false, false, "idle", false), WaveMode::Still);
        assert_eq!(wave_mode(false, true, false, false, false, "idle", false), WaveMode::Thinking);
        assert_eq!(wave_mode(true, false, true, false, false, "idle", true), WaveMode::Listening);
        assert_eq!(wave_mode(true, false, false, false, true, "idle", true), WaveMode::Speaking);
        assert_eq!(wave_mode(true, false, false, false, false, "thinking", true), WaveMode::Thinking);
        assert_eq!(wave_mode(true, false, false, true, false, "idle", true), WaveMode::Muted);
        assert_eq!(wave_mode(true, false, false, false, false, "idle", true), WaveMode::Settling);
        assert_eq!(wave_mode(true, false, true, true, false, "idle", true), WaveMode::Muted);
    }

    #[test]
    fn spoken_end_phrases_match_the_tui_list() {
        for phrase in ["that's all", "That is all for now", "end the call", "hang up", "Goodbye", "bye"] {
            assert!(ends_call(phrase), "{phrase}");
        }
        assert!(!ends_call("that's all right, keep going"));
        assert!(!ends_call(""));
    }

    #[test]
    fn cards_have_nsh_titles_and_states() {
        assert_eq!(card_title(&json!({"type":"board","project":"repo"})), "Sessions in repo");
        assert_eq!(card_title(&json!({"type":"approval","title":"Run?"})), "Run?");
        assert_eq!(column_of("needs_approval"), "needs_you");
        assert_eq!(column_of("working"), "running");
        assert_eq!(state_word("needs_answer"), "needs an answer");
        assert_eq!(via_label(Some("manager")), Some("via Manager"));
        assert_eq!(via_label(Some("user")), None);
    }

    #[test]
    fn sync_status_does_not_open_consent_when_manager_is_closed() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.manager = Some(json!({
            "enabled": false,
            "consent": {"required": true, "notice": "Privacy notice", "version": "v2"}
        }));
        sync_status(&mut s);
        assert!(s.manager_ui.consent.is_none());
        s.manager = Some(json!({
            "enabled": true,
            "consent": {"required": true, "notice": "Privacy notice", "version": "v2"}
        }));
        sync_status(&mut s);
        assert!(s.manager_ui.consent.is_none());
        assert!(s.manager_ui.consent.is_none());
    }

    #[test]
    fn working_is_optional_on_status_and_manager_state_events() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.manager = Some(json!({"enabled": true, "call": {"call_id": "c1", "holder": "x", "phase": "idle"}}));
        sync_status(&mut s);
        assert!(!s.manager_ui.working, "absent working is false");
        s.manager = Some(json!({"enabled": true, "working": true, "call": {"call_id": "c1", "holder": "x", "phase": "idle"}}));
        sync_status(&mut s);
        assert!(s.manager_ui.working, "top-level working is parsed");
        s.manager_ui.call = Some("c1".into());
        event(&mut s, &json!({"type": "manager.state", "data": {"call_id": "c1", "active": true, "phase": "idle", "working": true}}));
        assert!(s.manager_ui.working, "event working is parsed");
        event(&mut s, &json!({"type": "manager.state", "data": {"call_id": "c1", "active": true, "phase": "idle"}}));
        assert!(!s.manager_ui.working, "event absent working is false");
    }

    fn state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.stream_id = Some("stream-1".into());
        s.conn = crate::model::Conn::Live;
        POSTS.with(|p| p.borrow_mut().clear());
        s
    }

    fn posts() -> Vec<String> { POSTS.with(|p| p.borrow().clone()) }

    #[test]
    fn duplex_live_and_cascade_all_dispatch_to_the_live_audio_route() {
        for mode in ["duplex", "live", "cascade"] {
            let mut s = state();
            call_started(&mut s, &json!({"call_id": "c1", "mode": mode}), true);
            assert_eq!(s.manager_ui.mode, mode);
            assert!(s.manager_ui.voice_connecting && s.manager_ui.audio_requested);
            assert_eq!(posts(), ["/api/manager/live/start"], "{mode} shares the 24 kHz audio route");
        }
    }

    #[test]
    fn retired_modes_never_fall_back_to_gpt_live() {
        let mut s = state();
        call_started(&mut s, &json!({"call_id": "c1", "mode": "lfm"}), true);
        assert!(s.manager_ui.error.as_deref().is_some_and(|e| e.contains("not supported")));
        assert!(!s.manager_ui.audio_requested && !s.manager_ui.voice_connecting);
        assert!(posts().is_empty(), "no live audio start: {:?}", posts());
    }

    #[test]
    fn only_live_gates_on_gpt_live_consent() {
        let live_consent = json!({"provider": "codex", "version": "v1", "required": true, "accepted_at": null, "notice": "notice"});
        let mut duplex = state();
        duplex.manager = Some(json!({"enabled": true, "mode": "duplex", "live_consent": live_consent, "consent": {"required": false}}));
        start_call(&mut duplex, true);
        assert!(duplex.manager_ui.consent.is_none() && !duplex.manager_ui.pending_audio);
        assert_eq!(posts(), ["/api/manager/start"]);

        let mut live = state();
        live.manager = Some(json!({"enabled": true, "mode": "live", "live_consent": live_consent, "consent": {"required": false}}));
        start_call(&mut live, true);
        assert!(live.manager_ui.consent.is_some() && live.manager_ui.pending_audio);
        assert!(posts().is_empty(), "live waits for GPT-Live consent");
    }

    #[test]
    fn live_ready_and_lost_update_the_call_and_wake_pause() {
        let mut s = state();
        call_started(&mut s, &json!({"call_id": "c1", "mode": "duplex"}), true);
        live_ready(&mut s);
        assert!(s.manager_ui.live && voice_live(&s) && voice_connected(&s));
        assert!(s.manager_ui.listening && !s.manager_ui.voice_connecting);
        assert!(crate::wake::paused(&s));
        live_lost(&mut s, "socket closed".into());
        assert!(!s.manager_ui.live && !voice_live(&s));
        assert_eq!(s.manager_ui.error.as_deref(), Some("socket closed"));
        assert!(!crate::wake::paused(&s));
    }

    #[test]
    fn a_spoken_bye_in_live_mode_ends_the_call_and_ignores_more_input() {
        let mut s = state();
        s.manager_ui.call = Some("c1".into());
        s.manager_ui.live = true;
        s.manager_ui.audio_requested = true;
        s.manager_ui.listening = true;
        event(&mut s, &json!({"type":"manager.caption","data":{"call_id":"c1","role":"user","text":"bye"}}));
        assert_eq!(posts(), ["/api/manager/stop"]);
        assert!(s.manager_ui.call.is_none() && !s.manager_ui.live && !s.manager_ui.listening && !s.manager_ui.audio_requested);
        event(&mut s, &json!({"type":"manager.caption","data":{"call_id":"c1","role":"user","text":"hello"}}));
        assert!(s.manager_ui.call.is_none());
    }

    #[test]
    fn live_manager_speech_does_not_end_the_call_on_a_bye_in_its_own_caption() {
        let mut s = state();
        s.manager_ui.call = Some("c1".into());
        s.manager_ui.live = true;
        event(&mut s, &json!({"type":"manager.caption","data":{"call_id":"c1","role":"manager","text":"bye"}}));
        assert!(s.manager_ui.call.is_some());
        assert!(posts().is_empty());
    }

    #[test]
    fn disconnect_keeps_the_call_and_posts_live_stop() {
        let mut s = state();
        s.manager_ui.call = Some("c1".into());
        s.manager_ui.mode = "duplex".into();
        s.manager_ui.audio_requested = true;
        s.manager_ui.live = true;
        toggle_audio(&mut s);
        assert_eq!(posts(), ["/api/manager/live/stop"]);
        assert!(!s.manager_ui.live && s.manager_ui.call.as_deref() == Some("c1"));
    }

    #[test]
    fn the_wake_word_posts_manager_wake_whatever_the_mode() {
        let mut s = state();
        s.manager = Some(json!({"enabled": false}));
        crate::wake::handle_detection(&mut s, "tok", crate::wake::Phrase::Nexus, 0.9, 1.0, |_, _, _, _, _| {}, wake_start);
        assert_eq!(posts(), ["/api/manager/wake"]);
        assert!(s.manager_ui.voice_enabled && s.manager_ui.voice_connecting);
        assert!(crate::wake::paused(&s), "wake setup pauses the wake listener before the call opens the mic");
        assert!(s.voice.recording.is_none());
    }

    #[test]
    fn the_header_control_starts_and_ends_the_call_without_opening_the_dropdown() {
        let mut s = state();
        s.manager = Some(json!({"enabled": true}));
        header_press(&mut s);
        assert_eq!(posts(), ["/api/manager/start"]);
        assert!(s.manager_ui.voice_enabled && s.manager_ui.voice_connecting);
        s.manager_ui.busy = false;
        s.manager_ui.voice_connecting = false;
        s.manager_ui.call = Some("c1".into());
        header_press(&mut s);
        assert_eq!(posts(), ["/api/manager/start", "/api/manager/stop"]);
        assert!(s.manager_ui.call.is_none());
    }

    #[test]
    fn start_recording_stops_the_call_then_records() {
        let mut s = state();
        start_recording_event(&mut s);
        assert_eq!(posts(), ["recorder.start"]);
        POSTS.with(|p| p.borrow_mut().clear());
        s.manager_ui.call = Some("c1".into());
        s.manager_ui.live = true;
        start_recording_event(&mut s);
        assert_eq!(posts(), ["/api/manager/stop", "recorder.start"]);
    }

    #[test]
    fn card_modal_dismiss_reopen_and_auto_dismiss_follow_the_contract() {
        let mut s = state();
        s.stream_id = None;
        s.manager_ui.call = Some("c1".into());
        let note = json!({"id":"c1","type":"note","markdown":"hello"});
        event(&mut s, &json!({"type":"manager.card","data":{"call_id":"c1","card":note}}));
        assert_eq!(s.manager_ui.card.as_ref().unwrap()["id"], "c1");
        dismiss_card(&mut s);
        assert!(s.manager_ui.card.is_none());
        assert_eq!(s.manager_ui.last_card.as_ref().unwrap()["id"], "c1");
        reopen_last_card(&mut s);
        assert!(s.manager_ui.card.is_some());
        event(&mut s, &json!({"type":"manager.card","data":{"call_id":"c1","card":null}}));
        assert!(s.manager_ui.card.is_none());
        assert!(s.manager_ui.last_card.is_none(), "Core's null clears last_card when the client did not dismiss");

        let choices = json!({"id":"c2","type":"choices","prompt":"pick","options":["a","b"]});
        event(&mut s, &json!({"type":"manager.card","data":{"call_id":"c1","card":choices}}));
        maybe_auto_dismiss(&mut s, true);
        assert!(s.manager_ui.card.is_some(), "choices stay on speech");
        event(&mut s, &json!({"type":"manager.card","data":{"call_id":"c1","card":note}}));
        assert!(s.manager_ui.card.is_some());
        s.manager_ui.user_talking = false;
        maybe_auto_dismiss(&mut s, true);
        assert!(s.manager_ui.card.is_none(), "non-sticky cards auto-dismiss");
        assert!(s.manager_ui.last_card.is_some(), "auto-dismiss keeps last_card");
    }

    #[test]
    fn open_url_takes_only_one_line_http_and_https_links() {
        for ok in ["http://example.com", "https://example.com/a?b=c#d", "HTTPS://Example.com"] { assert!(open_url_allowed(ok), "{ok}"); }
        for bad in ["", "file:///etc/passwd", "javascript:alert(1)", "ftp://x.com", "https://", "https:///x", "http://a b", "https://a\nb", "mailto:a@b.c", "example.com"] {
            assert!(!open_url_allowed(bad), "{bad:?}");
        }
        let mut s = state();
        assert_eq!(open_url_event(&mut s, &json!({"url": "https://nexus.dev"})).as_deref(), Some("https://nexus.dev"));
        assert_eq!(open_url_event(&mut s, &json!({"url": "file:///x"})), None);
        assert_eq!(open_url_event(&mut s, &json!({})), None);
    }

    #[test]
    fn dictation_start_ends_an_active_manager_call() {
        let mut s = state();
        call_started(&mut s, &json!({"call_id": "c1", "mode": "duplex"}), true);
        assert!(call_active(&s));
        crate::app::dictate(&mut s);
        assert_eq!(posts(), ["/api/manager/live/start", "/api/manager/stop"]);
        assert!(!call_active(&s));
        assert_eq!(s.voice.dictation, crate::voice::DictationPhase::Checking);
    }

    #[test]
    fn dictation_start_ends_a_pending_manager_start_and_ignores_its_late_reply() {
        let mut s = state();
        s.manager_ui.busy = true;
        s.manager_ui.start_epoch = 1;
        assert!(call_active(&s));
        crate::app::dictate(&mut s);
        assert!(posts().contains(&"/api/manager/stop".to_owned()));
        assert!(!call_active(&s));
        let before = posts().len();
        start_reply(&mut s, Ok(json!({"call_id": "late", "mode": "duplex"})), true, "/api/manager/start", crate::fmt::now(), 1);
        let after = posts();
        assert_eq!(after.len(), before + 1, "the late call is ended in Core: {after:?}");
        assert_eq!(after.last().map(String::as_str), Some("/api/manager/stop"));
        assert!(s.manager_ui.call.is_none() && !s.manager_ui.live && !s.manager_ui.voice_connecting);
    }

    #[test]
    fn dictation_stop_does_not_end_the_manager_call() {
        let mut s = state();
        call_started(&mut s, &json!({"call_id": "c1", "mode": "duplex"}), true);
        s.voice.recording = Some(crate::voice::Recorder::test_capture(&[0.5; 16], 16_000));
        POSTS.with(|p| p.borrow_mut().clear());
        crate::app::dictate(&mut s);
        assert_eq!(s.manager_ui.call.as_deref(), Some("c1"));
        assert!(!posts().iter().any(|p| p == "/api/manager/stop"));
    }

    fn status(call: Value) -> Result<Value, String> { Ok(json!({"enabled": true, "call": call})) }

    fn pending_start(s: &mut State) -> (u64, u64) {
        let asked = s.manager_ui.start_epoch;
        s.manager_ui.start_epoch += 1;
        s.manager_ui.busy = true;
        (asked, s.manager_ui.start_epoch)
    }

    #[test]
    fn a_status_read_from_before_a_start_cannot_undo_it_in_either_order() {
        for read_first in [true, false] {
            let mut s = state();
            let (asked, start) = pending_start(&mut s);
            if read_first { app::manager_loaded(&mut s, asked, status(Value::Null)); }
            start_reply(&mut s, Ok(json!({"call_id": "c1", "mode": "duplex"})), false, "/api/manager/start", 0.0, start);
            if !read_first { app::manager_loaded(&mut s, asked, status(Value::Null)); }
            assert_eq!(s.manager_ui.call.as_deref(), Some("c1"), "read_first={read_first}");
        }
    }

    #[test]
    fn a_status_read_from_before_an_end_cannot_revive_the_call_in_either_order() {
        for read_first in [true, false] {
            let mut s = state();
            s.manager_ui.client = "me".into();
            s.manager_ui.call = Some("c1".into());
            let asked = s.manager_ui.start_epoch;
            let old = status(json!({"call_id": "c1", "holder": "me", "mode": "duplex"}));
            if read_first { app::manager_loaded(&mut s, asked, old.clone()); }
            stop_call(&mut s);
            if !read_first { app::manager_loaded(&mut s, asked, old.clone()); }
            assert!(s.manager_ui.call.is_none(), "read_first={read_first}");
            // A read sent after End but answered before Core ended the call is dropped with Core's answer.
            let during = s.manager_ui.start_epoch;
            call_ended(&mut s);
            app::manager_loaded(&mut s, during, old);
            assert!(s.manager_ui.call.is_none(), "read_first={read_first}");
        }
    }
}
