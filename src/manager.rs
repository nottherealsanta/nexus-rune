//! The desktop Manager (docs/manager.md): a notification-style dropdown with the current caption, the
//! Manager's card, a typed field and the debug-session link. No timeline of its own: Core keeps the hidden
//! episode, and the dropdown only shows what the call says. Voice is part 2; this is the typed call.

use rune::{TextEdit, Tx};
use serde_json::{Value, json};

use crate::app::{self, State};
use crate::net;

/// The LFM voice on this client (`lfm.rs`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LfmUi {
    /// A voice session is starting or running.
    pub active: bool,
    /// Waiting for Core's LFM server to be ready ("Loading voice model…").
    pub loading: bool,
    pub status: crate::lfm::LfmStatus,
    /// The monotonic session generation; events from older sessions are ignored.
    pub generation: u64,
    /// The microphone's latest smoothed level and whether the turn detector is capturing speech.
    pub mic_level: f32,
    pub mic_capturing: bool,
    /// The reply audio's latest smoothed level at the playback position.
    pub speech_level: f32,
    /// Core's call stop path waits for the voice session's goodbye.
    pub then: Option<&'static str>,
    /// The call id that stop path must name, so a stale stop cannot touch a newer call.
    pub then_call: Option<String>,
    /// `start_recording` arrived during the call: the recorder starts once the goodbye is done.
    pub record_after: bool,
}

pub struct ManagerUi {
    pub open: bool,
    /// `manager.context`'s read-only debug text (Core formats it).
    pub context: Option<ManagerContext>,
    pub field: TextEdit,
    pub field_focused: bool,
    pub details_scroll: std::rc::Rc<std::cell::Cell<(f32, f32)>>,
    pub busy: bool,
    pub call: Option<String>,
    pub phase: String,
    pub caption: String,
    pub caption_user: bool,
    pub error: Option<String>,
    pub card: Option<Value>,
    pub consent: Option<Value>,
    pub waiting_text: Option<String>,
    pub waiting_source: &'static str,
    pub notice: Option<String>,
    pub client: String,
    /// The voice is enabled unless the user pressed Disconnect / Stop.
    pub voice_enabled: bool,
    pub audio_requested: bool,
    pub live: bool,
    pub voice_connecting: bool,
    pub muted: bool,
    pub listening: bool,
    pub speaking: bool,
    /// Pipeline voice: the Manager's own capture, its state and the request that owns it.
    pub mic: Mic,
    pub mic_token: u64,
    pub capture: Option<crate::voice::Recorder>,
    /// The transcript is on its way to `/api/manager/say`.
    pub sending: bool,
    /// The call's mode from `/api/manager/start` (`live` or Core's default `pipeline`).
    pub mode: String,
    /// A speech sentence waiting for the previous `/api/voice/speak` to finish.
    pub speech_q: std::collections::VecDeque<String>,
    pub pending_audio: bool,
    /// Pointer over the header indicator: it reads Stop while a live voice is open.
    pub indicator_hover: bool,
    /// The header control's right-click menu is open, at the pointer when it has one.
    pub menu_open: bool,
    pub menu_at: Option<(f32, f32)>,
    pub wave_t: f64,
    pub wave_ticking: bool,
    /// The header waveform's smoothed level and speaker mix (0 = user/blue, 1 = Manager/violet).
    pub wave_level_smooth: f32,
    pub wave_speaker_mix: f32,
    pub wave_step_at: f64,
    /// The header control's animated state (mode, transitions and ending).
    pub header: crate::manager_ui::HeaderState,
    pub lfm: LfmUi,
}

impl Default for ManagerUi {
    fn default() -> Self {
        ManagerUi {
            open: false, context: None, field: TextEdit::new(""), field_focused: false, details_scroll: Default::default(), busy: false, call: None, phase: String::new(),
            caption: String::new(), caption_user: false, error: None, card: None, consent: None,
            waiting_text: None, waiting_source: "typed", notice: None, client: String::new(), voice_enabled: true,
            audio_requested: false, live: false, voice_connecting: false, muted: false, listening: false,
            speaking: false, mic: Mic::Off, mic_token: 0, capture: None, sending: false, mode: String::new(),
            speech_q: std::collections::VecDeque::new(), pending_audio: false,
            indicator_hover: false, menu_open: false, menu_at: None, wave_t: 0.0, wave_ticking: false,
            wave_level_smooth: 0.0, wave_speaker_mix: 0.0, wave_step_at: 0.0,
            header: crate::manager_ui::HeaderState::default(), lfm: LfmUi::default(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ManagerContext { pub title: String, pub text: String }

pub const VOICE_UNAVAILABLE: &str = "Voice isn't set up. Type instead, or set it up in Settings › Dictation.";

/// Where the pipeline microphone is in its life (the TUI's `Mic`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mic {
    #[default]
    Off,
    /// Asking `GET /api/voice` whether speech recognition is ready.
    Checking,
    /// Capture was asked for and has not reported yet (the browser's permission answer).
    Opening,
    Listening,
    /// The recording is with Core's speech-to-text.
    Transcribing,
}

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

pub fn voice_connected(s: &State) -> bool { s.manager_ui.voice_enabled && (s.manager_ui.live || s.manager_ui.lfm.active || s.manager_ui.audio_requested) }
/// A voice socket is open or opening: GPT-Live or the LFM voice (the header Stop, Mute and the live wave).
pub fn voice_live(s: &State) -> bool { s.manager_ui.live || s.manager_ui.lfm.active }
pub fn wave_visible(s: &State) -> bool {
    (s.is_phone() && s.phone.page == crate::phone::Page::Manager) || crate::manager_ui::header_requests_frames(s)
}
pub fn wave_moving(s: &State) -> bool {
    let m = &s.manager_ui;
    (voice_connected(s) || m.voice_connecting) && (m.open || m.voice_connecting || (m.listening && !m.muted) || m.speaking || m.phase != "idle")
}
/// The headless snapshot seam (`NEXUS_RUNE_LIVE_MOCK=mic|speaking`) stands in for the call's RMS levels.
fn mock_levels() -> Option<(f32, f32)> {
    match std::env::var("NEXUS_RUNE_LIVE_MOCK").ok().as_deref() {
        Some("mic") => Some((0.8, 0.0)),
        Some("speaking") => Some((0.0, 0.8)),
        Some(s) if s.starts_with("mic:") => Some((s[4..].parse().unwrap_or(0.8), 0.0)),
        Some(s) if s.starts_with("speaking:") => Some((0.0, s[9..].parse().unwrap_or(0.8))),
        _ => None,
    }
}
fn live_levels() -> (f32, f32) {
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

/// The header waveform's raw input: (level, whether the Manager is the speaker), or zero when silent.
pub fn header_speech(s: &State) -> (f32, bool) {
    let m = &s.manager_ui;
    if m.live {
        let (mic, speech) = live_levels();
        if speech > 0.03 { return (speech, true); }
        if !m.muted && mic > 0.03 { return (mic, false); }
        return (0.0, false);
    }
    if m.lfm.active {
        if m.speaking { return (m.lfm.speech_level, true); }
        let mock = mock_levels();
        let level = mock.map_or(m.lfm.mic_level, |(mic, _)| mic);
        let capturing = mock.is_some() || m.lfm.mic_capturing;
        if level > 0.03 || capturing {
            return (if level > crate::manager_ui::SPEAK_FLOOR { level } else { crate::manager_ui::SPEAK_FLOOR + 0.01 }, false);
        }
        return (0.0, false);
    }
    if !m.muted && m.listening && let Some(rec) = &m.capture {
        let level = rec.level();
        if level > 0.03 { return (level, false); }
    }
    if m.speaking { (0.55, true) } else { (0.0, false) }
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

/// Fold `GET /api/manager` into the dropdown: the call, its phase, card and caption. Consent is only
/// requested when the user opens the Manager, sends a line, or starts Live.
pub fn sync_status(s: &mut State) {
    let Some(status) = s.manager.as_ref().cloned() else { return };
    if s.manager_ui.open && status["consent"]["required"].as_bool() == Some(true) {
        s.manager_ui.consent = Some(status["consent"].clone());
    }
    let Some(call) = status.get("call").filter(|c| !c.is_null()) else { s.manager_ui.call = None; return };
    let ours = !s.manager_ui.client.is_empty() && call["holder"].as_str() == Some(s.manager_ui.client.as_str());
    s.manager_ui.call = ours.then(|| call["call_id"].as_str().map(str::to_owned)).flatten();
    if let Some(phase) = call["phase"].as_str() { s.manager_ui.phase = phase.to_owned(); }
    if let Some(mode) = call["mode"].as_str() { s.manager_ui.mode = mode.to_owned(); }
    if let Some(err) = call.get("error").filter(|e| !e.is_null()) {
        s.manager_ui.error = Some(err["message"].as_str().or_else(|| err.as_str()).unwrap_or("Manager error").to_owned());
    }
    if let Some(card) = call.get("card").filter(|c| !c.is_null()) { s.manager_ui.card = Some(card.clone()); }
    if let Some(caption) = call["caption"].as_str().filter(|c| !c.is_empty()) { s.manager_ui.caption = caption.to_owned(); }
}

/// One call is on this client (or opening on it).
pub fn call_active(s: &State) -> bool {
    s.manager_ui.call.is_some() || voice_live(s) || s.manager_ui.voice_connecting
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
    s.manager_ui.open = false;
    app::load_manager(s);
    start_call(s, true);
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

pub fn toggle(s: &mut State) {
    close_menu(s);
    if s.manager_ui.open { close(s); return; }
    if let Some(why) = blocker(s) { s.notice = Some(why.into()); return; }
    s.manager_ui.open = true;
    s.manager_ui.indicator_hover = false;
    app::load_manager(s);
    sync_status(s);
    // The voice is connected by default: explicitly opening Manager starts Live.
    ensure_voice(s);
    ensure_wave_tick(s);
}

/// Closing the dropdown drops a recording; the call and typed field stay. Esc reaches here.
pub fn close(s: &mut State) {
    cancel_listening(s);
    s.manager_ui.open = false;
    s.manager_ui.field_focused = false;
}

/// Start GPT-Live (or the pipeline voice) when the voice is enabled and no local socket is open.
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
    cancel_listening(s);
    s.manager_ui.audio_requested = false;
    s.manager_ui.live = false;
    s.manager_ui.voice_connecting = false;
    s.manager_ui.muted = false;
    s.manager_ui.listening = false;
    s.manager_ui.speaking = false;
    s.manager_ui.speech_q.clear();
    crate::voice::stop_speaking(s);
    crate::manager_live::stop();
    let call = s.manager_ui.call.clone();
    if s.manager_ui.lfm.active {
        // The goodbye plays first; Core's audio stop follows in `lfm_stopped`.
        end_lfm(s, Some("/api/manager/live/stop"));
    } else if let Some(stream) = s.stream_id.clone() {
        core_post(s, "/api/manager/live/stop", stop_body(stream, call));
    }
}

/// `manager.mute_toggle`: the live connection and its speech stay; only the microphone stops.
pub fn toggle_mute(s: &mut State) {
    let lfm = s.manager_ui.lfm.active && !s.manager_ui.lfm.loading;
    if !s.manager_ui.live && !lfm { return; }
    let muted = !s.manager_ui.muted;
    s.manager_ui.muted = muted;
    if muted { s.manager_ui.listening = false; }
    if lfm { crate::lfm::set_muted(muted); } else { crate::manager_live::set_muted(muted); }
}

/// `manager.talk`: open the panel, barge in when the Manager is busy/speaking, and open the voice.
pub fn talk(s: &mut State) {
    if !s.manager_ui.open {
        if let Some(why) = blocker(s) { s.notice = Some(why.into()); return; }
        s.manager_ui.open = true;
        app::load_manager(s);
        sync_status(s);
    }
    if s.manager_ui.muted { toggle_mute(s); }
    // LFM listens by itself: the key starts the voice, or only interrupts what it is saying.
    if s.manager_ui.call.is_some() && s.manager_ui.mode == "lfm" {
        s.manager_ui.voice_enabled = true;
        if !s.manager_ui.lfm.active { start_lfm(s); } else if !s.manager_ui.lfm.loading { cancel_turn(s); }
        ensure_wave_tick(s);
        return;
    }
    // In pipeline mode talk toggles: while it listens, the same key sends what was said.
    if s.manager_ui.listening { send_listening(s); ensure_wave_tick(s); return; }
    if s.manager_ui.mic == Mic::Transcribing { ensure_wave_tick(s); return; }
    if s.manager_ui.speaking || s.manager_ui.phase != "idle" { cancel_turn(s); }
    s.manager_ui.voice_enabled = true;
    if !s.manager_ui.live {
        if s.manager_ui.call.is_some() && s.manager_ui.mode != "live" { open_mic(s); }
        else { ensure_voice(s); }
    }
    ensure_wave_tick(s);
}

/// Barge-in / `manager.turn_cancel`: drop our speech and the remaining sentences, mute the voice's speech
/// and ask Core to cancel the turn (Core keeps it if a tool already changed a session).
pub fn cancel_turn(s: &mut State) {
    if s.manager_ui.speaking { crate::manager_ui::request_interrupt(s); }
    stop_speech(s);
    crate::manager_live::interrupt();
    if let Some(stream) = s.stream_id.clone() {
        net::send(&s.handle, "POST", "/api/manager/cancel", Some(json!({"stream_id": stream})), |s: &mut State, r, _| {
            if let Err(e) = r { s.manager_ui.error = Some(e); }
        });
    }
}

/// `manager.speech_stop`: stop this sentence and mute the rest of the turn's speech, without cancel.
pub fn stop_speech(s: &mut State) {
    s.manager_ui.speaking = false;
    s.manager_ui.speech_q.clear();
    crate::manager_live::interrupt();
    crate::voice::stop_speaking(s);
}

/// Start the control call with or without audio; a live call then opens Core's GPT-Live half.
fn start_call(s: &mut State, audio: bool) { start_call_via(s, audio, "/api/manager/start"); }

/// The wake word always starts the Manager: Core enables it if needed and starts a call in its mode.
pub fn wake_start(s: &mut State) {
    if !s.is_live() { s.notice = Some("Read-only until Core is connected again.".into()); return; }
    s.manager_ui.voice_enabled = true;
    s.manager_ui.audio_requested = true;
    start_call_via(s, true, "/api/manager/wake");
    ensure_wave_tick(s);
}

fn start_call_via(s: &mut State, audio: bool, path: &'static str) {
    if s.manager_ui.busy { return; }
    if path != "/api/manager/wake" {
        if let Some(why) = blocker(s) { s.manager_ui.error = Some(why.into()); return; }
    }
    let Some(stream) = s.stream_id.clone() else { if audio { s.manager_ui.error = Some("Core is not connected: the Manager is unavailable.".into()); } return; };
    if audio {
        if let Some(c) = s.manager.as_ref().and_then(|m| m.get("live_consent")).filter(|c| c["required"].as_bool() == Some(true) && c.get("accepted_at").is_none_or(Value::is_null)) {
            s.manager_ui.consent = Some(c.clone());
            s.manager_ui.pending_audio = true;
            return;
        }
        if let Some(c) = s.manager.as_ref().and_then(|m| m.get("consent")).filter(|c| c["required"].as_bool() == Some(true) && c.get("accepted_at").is_none_or(Value::is_null)) {
            s.manager_ui.consent = Some(c.clone());
            s.manager_ui.pending_audio = true;
            return;
        }
    }
    if s.manager_ui.call.is_some() {
        if audio {
            match s.manager_ui.mode.as_str() { "live" => start_live(s), "lfm" => start_lfm(s), _ => open_mic(s) }
        }
        return;
    }
    s.manager_ui.busy = true;
    if audio { s.manager_ui.voice_connecting = true; }
    let body = json!({"stream_id": stream, "client_id": client_id(s), "audio": audio});
    if cfg!(test) { POSTS.with(|p| p.borrow_mut().push(path.to_owned())); return; }
    net::send(&s.handle, "POST", path, Some(body), move |s: &mut State, r, _| {
        s.manager_ui.busy = false;
        match r {
            Ok(v) => {
                call_started(s, &v, audio);
                if path == "/api/manager/wake" { app::load_manager(s); }
            }
            Err(e) => {
                s.manager_ui.voice_connecting = false;
                s.manager_ui.error = Some(e);
                if audio { s.manager_ui.voice_enabled = false; }
            }
        }
        s.model.bump();
    });
}

/// Core answered `start` (or `wake`): hold the call and open the voice its mode names.
pub(crate) fn call_started(s: &mut State, v: &Value, audio: bool) {
    s.manager_ui.call = v.get("call_id").and_then(Value::as_str).map(str::to_owned);
    s.manager_ui.mode = v.get("mode").and_then(Value::as_str).unwrap_or("pipeline").to_owned();
    if audio {
        s.manager_ui.audio_requested = true;
        match s.manager_ui.mode.as_str() {
            "live" => start_live(s),
            "lfm" => start_lfm(s),
            _ => { s.manager_ui.voice_connecting = false; open_mic(s); }
        }
    }
}

fn start_live(s: &mut State) {
    let Some(stream) = s.stream_id.clone() else { return };
    s.manager_ui.voice_connecting = true;
    s.manager_ui.error = None;
    // Headless snapshots have no audio devices or WebSocket server; this seam only stands in for the socket.
    if std::env::var_os("NEXUS_RUNE_LIVE_MOCK").is_some() { live_ready(s); return; }
    let sid = stream.clone();
    net::send(&s.handle, "POST", "/api/manager/live/start", Some(json!({"stream_id": stream})), move |s: &mut State, r, _| match r {
        Ok(_) => {
            let path = format!("/api/manager/live/audio?stream_id={}", crate::panes::encode(&sid));
            match net::socket_url(&path) {
                Ok(url) => crate::manager_live::start(s.handle.clone(), url),
                Err(e) => live_lost(s, e),
            }
        }
        Err(e) => live_lost(s, e),
    });
}

/// Open the pipeline microphone: check `GET /api/voice`, then start the Manager's own capture.
pub fn open_mic(s: &mut State) {
    if s.manager_ui.call.is_none() || s.manager_ui.live || matches!(s.manager_ui.mode.as_str(), "live" | "lfm") { return; }
    if matches!(s.manager_ui.mic, Mic::Opening | Mic::Listening | Mic::Transcribing) { return; }
    // Manager voice preempts dictation and never a recorder.
    crate::voice::cancel_capture(s, crate::voice::CaptureOwner::Dictation);
    s.manager_ui.mic = Mic::Checking;
    s.manager_ui.listening = true;
    s.manager_ui.notice = None;
    s.manager_ui.mic_token += 1;
    let token = s.manager_ui.mic_token;
    net::send(&s.handle, "GET", "/api/voice", None, move |s: &mut State, r, _| {
        if token != s.manager_ui.mic_token || s.manager_ui.mic != Mic::Checking { return; }
        let ready = r.as_ref().ok().is_some_and(|v| matches!(v["stt"]["state"].as_str(), Some("ready" | "loaded")));
        if ready { launch_mic(s); }
        else {
            s.manager_ui.mic = Mic::Off;
            s.manager_ui.listening = false;
            s.manager_ui.notice = Some(VOICE_UNAVAILABLE.into());
            s.model.bump();
        }
    });
}

fn launch_mic(s: &mut State) {
    s.manager_ui.mic = Mic::Opening;
    match crate::voice::start_manager_capture(s) {
        Ok(()) => {
            s.manager_ui.listening = true;
            s.manager_ui.notice = None;
        }
        Err(e) => {
            s.manager_ui.mic = Mic::Off;
            s.manager_ui.listening = false;
            s.manager_ui.notice = Some(format!("Microphone: {e}"));
        }
    }
    s.model.bump();
}

/// `manager.send`: stop the pipeline recording, transcribe it, then say it or end the call.
pub fn send_listening(s: &mut State) {
    match s.manager_ui.mic {
        Mic::Listening => {
            let Some(rec) = crate::voice::take_capture(s, crate::voice::CaptureOwner::Manager) else {
                cancel_listening(s);
                return;
            };
            let wav = crate::voice::wav(&rec);
            s.manager_ui.mic = Mic::Transcribing;
            s.manager_ui.listening = false;
            s.manager_ui.notice = None;
            s.manager_ui.mic_token += 1;
            let token = s.manager_ui.mic_token;
            if wav.len() <= 44 {
                s.manager_ui.mic = Mic::Off;
                s.manager_ui.notice = Some("I didn't catch that.".into());
                s.model.bump();
                return;
            }
            net::send_bytes(&s.handle, "POST", "/api/voice/transcribe".to_owned(), "audio/wav", wav, move |s: &mut State, r, _| {
                if token != s.manager_ui.mic_token || s.manager_ui.mic != Mic::Transcribing { return; }
                s.manager_ui.mic = Mic::Off;
                match r {
                    Ok(v) => {
                        let text = v.get("text").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
                        if text.is_empty() {
                            s.manager_ui.notice = Some("I didn't catch that.".into());
                        } else if ends_call(&text) {
                            stop_call(s);
                        } else {
                            say_text(s, text, "speech");
                        }
                    }
                    Err(e) => {
                        s.manager_ui.mic = Mic::Off;
                        s.manager_ui.error = Some(format!("Transcription failed: {e}"));
                    }
                }
                s.model.bump();
            });
        }
        Mic::Checking | Mic::Opening => cancel_listening(s),
        _ => {}
    }
    s.model.bump();
}

/// Drop the pipeline recording; nothing is sent. The call stays open.
pub fn cancel_listening(s: &mut State) {
    if s.manager_ui.mic == Mic::Off { return; }
    crate::voice::cancel_capture(s, crate::voice::CaptureOwner::Manager);
    s.manager_ui.mic = Mic::Off;
    s.manager_ui.listening = false;
    s.manager_ui.mic_token += 1;
    s.model.bump();
}

/// End the control call (the spoken End, `/manager stop`), locally and in Core.
pub fn stop_call(s: &mut State) {
    let stream = s.stream_id.clone();
    cancel_listening(s);
    s.manager_ui.sending = false;
    s.manager_ui.speaking = false;
    s.manager_ui.speech_q.clear();
    s.manager_ui.audio_requested = false;
    s.manager_ui.live = false;
    s.manager_ui.voice_connecting = false;
    s.manager_ui.muted = false;
    s.manager_ui.listening = false;
    let call = s.manager_ui.call.clone();
    s.manager_ui.phase = "idle".into();
    s.manager_ui.error = None;
    crate::manager_live::stop();
    crate::voice::stop_speaking(s);
    if s.manager_ui.lfm.active {
        // The goodbye plays first; Core's stop follows in `lfm_stopped`.
        end_lfm(s, Some("/api/manager/stop"));
    } else if let Some(stream) = stream {
        core_post(s, "/api/manager/stop", stop_body(stream, call));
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

/// LFM mode: Core starts its voice server, then the `nexus-voice` crate carries the audio.
fn start_lfm(s: &mut State) {
    if s.manager_ui.lfm.active { return; }
    if !cfg!(all(target_os = "macos", not(target_arch = "wasm32"))) || s.is_phone() {
        s.manager_ui.voice_connecting = false;
        s.manager_ui.audio_requested = false;
        s.manager_ui.error = Some(crate::lfm::NEEDS_MACOS.into());
        return;
    }
    crate::voice::cancel_capture(s, crate::voice::CaptureOwner::Dictation);
    cancel_listening(s);
    let m = &mut s.manager_ui;
    m.error = None;
    m.muted = false;
    m.voice_connecting = true;
    let generation = crate::lfm::next_generation();
    m.lfm = LfmUi { active: true, loading: true, generation, ..LfmUi::default() };
    if std::env::var_os("NEXUS_RUNE_LIVE_MOCK").is_some() { lfm_opened_for(s, generation, Ok(())); return; }
    let Some(stream) = s.stream_id.clone() else { return };
    if !cfg!(test) { crate::lfm::open(s.handle.clone(), stream, generation); }
}

/// The server is ready and the session started, or why it did not.
pub fn lfm_opened(s: &mut State, result: Result<(), String>) {
    let generation = s.manager_ui.lfm.generation;
    lfm_opened_for(s, generation, result);
}

pub fn lfm_opened_for(s: &mut State, generation: u64, result: Result<(), String>) {
    if s.manager_ui.lfm.generation != generation {
        if result.is_ok() { crate::lfm::stop(s.handle.clone(), generation); }
        return;
    }
    if !s.manager_ui.lfm.active {
        // The call ended while the model was loading: let go of whatever the open produced.
        if result.is_ok() { crate::lfm::stop(s.handle.clone(), generation); }
        return;
    }
    s.manager_ui.lfm.loading = false;
    s.manager_ui.voice_connecting = false;
    match result {
        Ok(()) => {
            s.manager_ui.listening = !s.manager_ui.muted;
            if s.manager_ui.muted { crate::lfm::set_muted(true); }
        }
        Err(message) => {
            lfm_failed(s, generation, message);
            return;
        }
    }
    s.model.bump();
    ensure_wave_tick(s);
}

fn stop_body(stream: String, call_id: Option<String>) -> Value {
    let mut body = json!({"stream_id": stream});
    if let Some(id) = call_id { body["call_id"] = json!(id); }
    body
}

fn post_call_stop(s: &mut State, call_id: Option<String>) {
    let Some(stream) = s.stream_id.clone() else { return };
    let body = stop_body(stream, call_id);
    if cfg!(test) { POSTS.with(|p| p.borrow_mut().push("/api/manager/stop".to_owned())); }
    else { net::send(&s.handle, "POST", "/api/manager/stop".to_owned(), Some(body), |_: &mut State, _, _| {}); }
}

fn clear_error_later(s: &mut State, message: String) {
    let handle = s.handle.clone();
    net::after(&handle, 2.0, move |s: &mut State, _| clear_lfm_error(s, &message));
}

pub(crate) fn clear_lfm_error(s: &mut State, message: &str) {
    if !s.manager_ui.lfm.active && s.manager_ui.call.is_none() && s.manager_ui.error.as_deref() == Some(message) {
        s.manager_ui.error = None;
        s.model.bump();
    }
}

/// Reset the LFM voice to idle, clear the held call (telling Core with its call_id) and show the error briefly.
fn lfm_failed(s: &mut State, generation: u64, message: String) {
    if s.manager_ui.lfm.generation != generation { return; }
    if !cfg!(test) { crate::lfm::stop(s.handle.clone(), generation); }
    let call = s.manager_ui.call.take();
    let m = &mut s.manager_ui;
    m.lfm = LfmUi::default();
    m.muted = false;
    m.speaking = false;
    m.listening = false;
    m.voice_connecting = false;
    m.audio_requested = false;
    m.phase = "idle".into();
    m.error = Some(message.clone());
    if call.is_some() { post_call_stop(s, call); }
    if !cfg!(test) { clear_error_later(s, message); }
    s.model.bump();
    ensure_wave_tick(s);
}

/// The voice session is over on this side. The crate's goodbye plays on its own thread; `then` is Core's call
/// stop, sent by [`lfm_stopped`] when it has finished.
pub fn end_lfm(s: &mut State, then: Option<&'static str>) {
    if !s.manager_ui.lfm.active { return; }
    let generation = s.manager_ui.lfm.generation;
    let then_call = s.manager_ui.call.clone();
    if !cfg!(test) { crate::lfm::stop(s.handle.clone(), generation); }
    let m = &mut s.manager_ui;
    m.lfm = LfmUi { then, then_call, generation, ..LfmUi::default() };
    m.muted = false;
    m.speaking = false;
    m.listening = false;
    m.voice_connecting = false;
    m.phase = "idle".into();
}

/// Apply one event from the voice session to what the Manager shows.
pub fn lfm_event(s: &mut State, event: crate::lfm::LfmEvent) {
    let generation = s.manager_ui.lfm.generation;
    lfm_event_for(s, generation, event);
}

pub fn lfm_event_for(s: &mut State, generation: u64, event: crate::lfm::LfmEvent) {
    use crate::lfm::{LfmEvent, LfmStatus};
    if let LfmEvent::Metrics(line) = &event {
        let _ = line;
        return;
    }
    if !s.manager_ui.lfm.active || s.manager_ui.lfm.generation != generation { return; }
    if let LfmEvent::MicLevel { rms, capturing } = event {
        let m = &mut s.manager_ui;
        m.lfm.mic_level = (rms * 5.0).clamp(0.0, 1.0);
        m.lfm.mic_capturing = capturing;
        s.model.bump();
        ensure_wave_tick(s);
        return;
    }
    if let LfmEvent::SpeechLevel { rms } = event {
        let m = &mut s.manager_ui;
        m.lfm.speech_level = (rms * 5.0).clamp(0.0, 1.0);
        s.model.bump();
        ensure_wave_tick(s);
        return;
    }
    if let LfmEvent::Error(message) = &event {
        let message = message.clone();
        lfm_failed(s, generation, message);
        return;
    }
    if matches!(event, LfmEvent::Closed) {
        lfm_failed(s, generation, "The voice connection closed.".into());
        return;
    }
    let was_speaking = s.manager_ui.speaking;
    if let Some(status) = LfmStatus::after(&event) {
        let m = &mut s.manager_ui;
        m.speaking = status == LfmStatus::Speaking;
        m.listening = matches!(status, LfmStatus::Listening | LfmStatus::Interrupted) && !m.muted;
        m.phase = match status {
            LfmStatus::Thinking | LfmStatus::Tool(_) => "thinking",
            LfmStatus::Speaking => "replying",
            _ => "idle",
        }.into();
        m.lfm.status = status;
    }
    if matches!(event, LfmEvent::Interrupted) && was_speaking {
        crate::manager_ui::request_interrupt(s);
    }
    match event {
        LfmEvent::Text(text) => {
            s.manager_ui.caption = text;
            s.manager_ui.caption_user = false;
        }
        _ => {}
    }
    s.model.bump();
    ensure_wave_tick(s);
}

/// The goodbye is done (and the metrics line, if any): Core's stop, then the metrics toast, then a recorder that
/// waited for the call to end.
pub fn lfm_stopped(s: &mut State, summary: Option<String>) {
    let generation = s.manager_ui.lfm.generation;
    lfm_stopped_for(s, generation, summary);
}

pub fn lfm_stopped_for(s: &mut State, generation: u64, summary: Option<String>) {
    if s.manager_ui.lfm.generation != generation { return; }
    if let Some(path) = s.manager_ui.lfm.then.take() {
        let call = s.manager_ui.lfm.then_call.take();
        if let Some(stream) = s.stream_id.clone() { core_post(s, path, stop_body(stream, call)); }
        else if cfg!(test) { POSTS.with(|p| p.borrow_mut().push(path.to_owned())); }
    }
    let _ = summary;
    if std::mem::take(&mut s.manager_ui.lfm.record_after) { start_recorder(s); }
    s.model.bump();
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

/// The global `start_recording` event: end any voice call first (the goodbye included), then start the recorder.
pub fn start_recording_event(s: &mut State) {
    let m = &s.manager_ui;
    let lfm = m.lfm.active;
    if m.call.is_some() || m.busy || lfm || m.live {
        stop_call(s);
        if lfm {
            s.manager_ui.lfm.record_after = true;
            return;
        }
    }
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

fn queue_speech(s: &mut State, text: String) {
    if text.trim().is_empty() { return; }
    s.manager_ui.speech_q.push_back(text);
    pump_speech(s);
}

/// Play `manager.speech` one sentence at a time through `/api/voice/speak`; the next waits for the last.
pub fn pump_speech(s: &mut State) {
    if s.manager_ui.live { return; }
    if s.voice.speaking {
        net::after(&s.handle, 0.2, |s: &mut State, _| pump_speech(s));
        return;
    }
    let Some(text) = s.manager_ui.speech_q.pop_front() else { s.manager_ui.speaking = false; return; };
    let Some(stream) = s.stream_id.clone() else { return; };
    s.manager_ui.speaking = true;
    crate::voice::speak_request(s, json!({"stream_id": stream, "text": text}));
    net::after(&s.handle, 0.2, |s: &mut State, _| pump_speech(s));
}

pub fn poll(s: &mut State) {
    ensure_wave_tick(s);
    let (_, speech) = live_levels();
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
}

pub fn ensure_wave_tick(s: &mut State) {
    let now = crate::fmt::now();
    crate::manager_ui::step_header_wave(s, now);
    if !wave_visible(s) { s.manager_ui.wave_ticking = false; return; }
    if s.manager_ui.wave_ticking { return; }
    s.manager_ui.wave_ticking = true;
    wave_tick(s);
}

fn wave_tick(s: &mut State) {
    let now = crate::fmt::now();
    s.manager_ui.wave_t = now;
    crate::manager_ui::step_header_wave(s, now);
    s.model.bump();
    if !wave_visible(s) { s.manager_ui.wave_ticking = false; return; }
    net::after(&s.handle, 0.033, |s: &mut State, _| {
        if wave_visible(s) { wave_tick(s); } else { s.manager_ui.wave_ticking = false; }
    });
}

/// Send the typed line: the first one starts a control call with `audio: false`, after consent if Core asks.
pub fn say(s: &mut State) {
    let text = s.manager_ui.field.text.trim().to_owned();
    say_text(s, text, "typed");
}

/// One utterance, typed or the transcript of speech: the first line starts a control call quietly.
fn say_text(s: &mut State, text: String, source: &'static str) {
    let text = text.trim().to_owned();
    if text.is_empty() || s.manager_ui.busy { return; }
    if let Some(why) = blocker(s) { s.manager_ui.error = Some(why.into()); return; }
    let Some(stream) = s.stream_id.clone() else { s.manager_ui.error = Some("Core is not connected: the Manager is unavailable.".into()); return; };
    if s.manager_ui.consent.is_none() {
        if let Some(c) = s.manager.as_ref().and_then(|m| m.get("consent")).filter(|c| c["required"].as_bool() == Some(true)) {
            s.manager_ui.consent = Some(c.clone());
        }
    }
    if s.manager_ui.consent.is_some() {
        s.manager_ui.sending = false;
        s.manager_ui.waiting_text = Some(text);
        s.manager_ui.waiting_source = source;
        s.manager_ui.field.clear();
        return;
    }
    s.manager_ui.field.clear();
    s.manager_ui.error = None;
    s.manager_ui.notice = None;
    s.manager_ui.sending = source == "speech";
    s.manager_ui.caption = text.clone();
    s.manager_ui.caption_user = true;
    if s.manager_ui.call.is_some() { post_say(s, stream, text, source); return; }
    s.manager_ui.busy = true;
    let body = json!({"stream_id": stream, "client_id": client_id(s), "audio": false});
    net::send(&s.handle, "POST", "/api/manager/start", Some(body), move |s: &mut State, r, _| {
        s.manager_ui.busy = false;
        match r {
            Ok(v) => {
                s.manager_ui.call = v.get("call_id").and_then(Value::as_str).map(str::to_owned);
                if let Some(mode) = v.get("mode").and_then(Value::as_str) { s.manager_ui.mode = mode.to_owned(); }
                post_say(s, stream, text, source);
            }
            Err(e) => { s.manager_ui.sending = false; s.manager_ui.error = Some(e); if source == "typed" { s.manager_ui.field = TextEdit::new(text); } }
        }
    });
}

fn post_say(s: &mut State, stream: String, text: String, source: &'static str) {
    net::send(&s.handle, "POST", "/api/manager/say", Some(json!({"stream_id": stream, "text": text, "source": source})), |s: &mut State, r, _| {
        s.manager_ui.sending = false;
        if let Err(e) = r { s.manager_ui.error = Some(e); }
    });
}

/// Accept or refuse the privacy notice; accepting sends the line that was waiting for it.
pub fn consent_answer(s: &mut State, accept: bool) {
    let Some(c) = s.manager_ui.consent.take() else { return };
    let text = s.manager_ui.waiting_text.take();
    let source = s.manager_ui.waiting_source;
    s.manager_ui.waiting_source = "typed";
    if !accept { return; }
    let mut body = json!({"accept": true, "version": c["version"].clone()});
    if c["provider"].as_str() == Some("codex") { body["provider"] = json!("codex"); }
    net::send(&s.handle, "POST", "/api/manager/consent", Some(body), move |s: &mut State, r, _| match r {
        Ok(_) => {
            app::load_manager(s);
            if s.manager_ui.pending_audio {
                s.manager_ui.pending_audio = false;
                start_call(s, true);
            } else if let Some(t) = text {
                say_text(s, t, source);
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
        end_lfm(s, None);
        s.manager_ui.caption = "Moved to another client".into();
        s.manager_ui.caption_user = false;
        s.model.bump();
        return;
    }
    if mine.is_none() || call != mine.as_deref() { return; }
    match ty {
        "manager.state" => {
            if d.get("active").and_then(Value::as_bool) == Some(false) {
                s.manager_ui.call = None;
                s.manager_ui.phase = "idle".into();
                stop_voice(s);
                return;
            }
            s.manager_ui.phase = d.get("phase").and_then(Value::as_str).unwrap_or("idle").to_owned();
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
                s.manager_ui.caption = text.to_owned();
                s.manager_ui.caption_user = user;
            }
        }
        "manager.speech" => {
            let text = d.get("text").and_then(Value::as_str).unwrap_or_default().trim();
            if !text.is_empty() {
                if !s.manager_ui.caption.is_empty() && !s.manager_ui.caption_user { s.manager_ui.caption.push(' '); }
                s.manager_ui.caption.push_str(text);
                s.manager_ui.caption_user = false;
                if s.manager_ui.audio_requested && !s.manager_ui.live { queue_speech(s, text.to_owned()); }
            }
        }
        "manager.card" => {
            s.manager_ui.card = d.get("card").filter(|c| !c.is_null()).cloned();
            if s.manager_ui.card.is_some() { s.manager_ui.open = true; }
        }
        _ => {}
    }
    s.model.bump();
}

pub fn dismiss_card(s: &mut State) {
    let Some(card) = s.manager_ui.card.take() else { return };
    let Some(stream) = s.stream_id.clone() else { return };
    let id = card["id"].as_str().unwrap_or_default().to_owned();
    net::send(&s.handle, "POST", "/api/manager/card/dismiss", Some(json!({"stream_id": stream, "card_id": id})), |_: &mut State, _, _| {});
}

/// A numbered card row: open that session and dismiss the card.
pub fn pick_row(s: &mut State, n: i64) {
    let Some(card) = s.manager_ui.card.clone() else { return };
    let rows: Vec<Value> = if card["type"] == "sessions" {
        card["rows"].as_array().cloned().unwrap_or_default()
    } else {
        ["needs_you", "running", "finished"].iter().flat_map(|k| card["columns"][*k].as_array().cloned().unwrap_or_default()).collect()
    };
    let Some(row) = rows.into_iter().find(|r| r["n"].as_i64() == Some(n)) else { return };
    let Some(id) = row["session_id"].as_str().map(str::to_owned) else { return };
    if !s.model.sessions.contains_key(&id) {
        s.manager_ui.notice = Some("That session no longer exists.".into());
        return;
    }
    dismiss_card(s);
    s.manager_ui.open = false;
    app::open_session(s, id);
}

pub fn card_title(card: &Value) -> String {
    if let Some(t) = card["title"].as_str().filter(|t| !t.trim().is_empty()) { return t.to_owned(); }
    match card["type"].as_str().unwrap_or("") {
        "board" => card["project"].as_str().map_or("Sessions".into(), |p| format!("Sessions in {p}")),
        "sessions" => "Matching sessions".into(),
        "approval" => "Approval".into(),
        "question" => "Question".into(),
        "diagram" => "Diagram".into(),
        "excerpt" => "Excerpt".into(),
        "note" => "Note".into(),
        _ => "Card".into(),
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

pub fn command(s: &mut State, id: &str, tx: &mut Tx) -> bool {
    match id {
        "manager.details_up" | "manager.details_down" => {
            let (offset, max) = s.manager_ui.details_scroll.get();
            let next = (offset + if id == "manager.details_up" { -200.0 } else { 200.0 }).clamp(0.0, max);
            s.manager_ui.details_scroll.set((next, max));
            tx.scroll_to_y("manager-details", next);
            true
        }
        "manager.context" => { open_context(s); true }
        "manager.all_sessions" => { close(s); app::show_general(s); true }
        "manager.field_send" => { if s.manager_ui.listening { send_listening(s); } else { say(s); } true }
        "manager.card_mic" => { talk(s); true }
        "manager.header" => { open_menu(s, None); true }
        "manager.card_dismiss" => { dismiss_card(s); true }
        "manager.open_session" => {
            let mid = s.manager.as_ref().and_then(|m| m.get("session_id").or_else(|| m.pointer("/call/session_id")).and_then(Value::as_str).map(str::to_owned));
            match mid { Some(m) => app::open_session(s, m), None => s.notice = Some("The Manager has no session yet.".into()) }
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
        // Disconnected is a still quiet mark; connecting is thinking; the speaker's modes win in order.
        assert_eq!(wave_mode(false, false, false, false, false, "idle", false), WaveMode::Still);
        assert_eq!(wave_mode(false, true, false, false, false, "idle", false), WaveMode::Thinking);
        assert_eq!(wave_mode(true, false, true, false, false, "idle", true), WaveMode::Listening);
        assert_eq!(wave_mode(true, false, false, false, true, "idle", true), WaveMode::Speaking);
        assert_eq!(wave_mode(true, false, false, false, false, "thinking", true), WaveMode::Thinking);
        assert_eq!(wave_mode(true, false, false, true, false, "idle", true), WaveMode::Muted);
        assert_eq!(wave_mode(true, false, false, false, false, "idle", true), WaveMode::Settling);
        // A muted microphone is never Listening, even if the last listening flag says so.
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
        assert!(s.manager_ui.consent.is_none(), "disabled manager should not show consent on sync");

        s.manager = Some(json!({
            "enabled": true,
            "consent": {"required": true, "notice": "Privacy notice", "version": "v2"}
        }));
        sync_status(&mut s);
        assert!(s.manager_ui.consent.is_none(), "enabled-but-unopened manager should not show consent on sync");

        s.manager_ui.open = true;
        sync_status(&mut s);
        assert!(s.manager_ui.consent.is_some(), "opened manager should show required consent");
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

    fn toasts(s: &State) -> Vec<String> { s.alerts.toasts.iter().map(|t| t.text.clone()).collect() }

    fn lfm_call(s: &mut State) {
        s.manager_ui.voice_enabled = true;
        call_started(s, &json!({"call_id": "c1", "mode": "lfm"}), true);
        lfm_opened(s, Ok(()));
    }

    #[test]
    fn an_lfm_reply_loads_the_voice_model_then_listens_and_other_modes_do_not() {
        let mut s = state();
        call_started(&mut s, &json!({"call_id": "c1", "mode": "lfm"}), true);
        assert_eq!(s.manager_ui.mode, "lfm");
        assert!(s.manager_ui.lfm.active && s.manager_ui.lfm.loading && s.manager_ui.voice_connecting);
        assert_eq!(crate::manager_ui::caption(&s).0, "Loading voice model\u{2026}");
        lfm_opened(&mut s, Ok(()));
        assert!(!s.manager_ui.lfm.loading && !s.manager_ui.voice_connecting && s.manager_ui.listening);
        assert!(voice_live(&s) && voice_connected(&s));
    }

    #[test]
    fn a_failed_voice_start_shows_why_and_returns_to_clickable_idle() {
        let mut s = state();
        call_started(&mut s, &json!({"call_id": "c1", "mode": "lfm"}), true);
        let t0 = crate::fmt::now() + 10.0;
        crate::manager_ui::step_header_wave(&mut s, t0);
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::Starting, "cold start shows Starting");
        crate::manager_ui::step_header_wave(&mut s, t0 + 15.0);
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::Starting, "Starting stays through a long model load");
        lfm_opened(&mut s, Err("The voice model failed to load.".into()));
        assert!(!s.manager_ui.lfm.active && !s.manager_ui.lfm.loading);
        assert!(!s.manager_ui.voice_connecting && !s.manager_ui.listening && !s.manager_ui.audio_requested);
        assert_eq!(s.manager_ui.error.as_deref(), Some("The voice model failed to load."));
        assert_eq!(s.manager_ui.call.as_deref(), None, "the failed call is cleared, not wedged");
        assert_eq!(posts(), ["/api/manager/stop"]);
        crate::manager_ui::step_header_wave(&mut s, t0 + 20.0);
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::WakeOff);
        assert!(!call_active(&s), "the next click starts a new call");
        clear_lfm_error(&mut s, "The voice model failed to load.");
        assert_eq!(s.manager_ui.error, None);
    }

    #[test]
    fn voice_events_drive_the_indicator_caption_and_error_line() {
        use crate::lfm::LfmEvent as E;
        let mut s = state();
        lfm_call(&mut s);
        lfm_event(&mut s, E::Thinking);
        assert_eq!(current_wave(&s), WaveMode::Thinking);
        assert_eq!(s.manager_ui.phase, "thinking");
        lfm_event(&mut s, E::Tool { name: "delegate".into(), text: String::new() });
        assert_eq!(s.manager_ui.phase, "thinking");
        lfm_event(&mut s, E::Speaking);
        assert_eq!(current_wave(&s), WaveMode::Speaking);
        assert_eq!(s.manager_ui.phase, "replying");
        lfm_event(&mut s, E::Text("Opening it now".into()));
        assert_eq!(s.manager_ui.caption, "Opening it now");
        lfm_event(&mut s, E::Interrupted);
        assert_eq!(current_wave(&s), WaveMode::Listening);
        lfm_event(&mut s, E::Done);
        assert_eq!(current_wave(&s), WaveMode::Listening);
        s.manager_ui.muted = true;
        lfm_event(&mut s, E::Listening);
        assert_eq!(current_wave(&s), WaveMode::Muted);
        s.manager_ui.muted = false;
        lfm_event(&mut s, E::Error("socket reset".into()));
        assert_eq!(s.manager_ui.error.as_deref(), Some("socket reset"));
        assert!(!s.manager_ui.lfm.active && s.manager_ui.call.is_none(), "an error ends the wedged session");
        lfm_event(&mut s, E::Closed);
        assert!(!s.manager_ui.lfm.active);
        assert_eq!(s.manager_ui.error.as_deref(), Some("socket reset"));
    }

    #[test]
    fn lfm_mic_levels_drive_user_speaking_blue_and_clear_on_end() {
        use crate::lfm::LfmEvent as E;
        let mut s = state();
        lfm_call(&mut s);
        let t0 = crate::fmt::now() + 10.0;
        crate::manager_ui::step_header_wave(&mut s, t0);
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::Listening);
        lfm_event(&mut s, E::MicLevel { rms: 0.16, capturing: true });
        assert!((s.manager_ui.lfm.mic_level - 0.8).abs() < 1e-5);
        crate::manager_ui::step_header_wave(&mut s, t0 + 0.1);
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::UserSpeaking);
        assert!(!s.manager_ui.header.speaker_manager, "the user is the speaker");
        let t = crate::theme::tokens(false);
        let dot = crate::manager_ui::mode_color(crate::manager_ui::HeaderMode::UserSpeaking, t0 + 0.1, t0, false, t, false, 18, 3, 0.8, 0.0);
        assert_eq!(dot.r, crate::manager_ui::blue(t).r);
        assert_eq!(dot.b, crate::manager_ui::blue(t).b);
        lfm_event(&mut s, E::MicLevel { rms: 0.0, capturing: false });
        for step in 1..20 { crate::manager_ui::step_header_wave(&mut s, t0 + 0.1 + step as f64 * 0.05); }
        assert_ne!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::UserSpeaking);
        lfm_event(&mut s, E::MicLevel { rms: 0.2, capturing: true });
        end_lfm(&mut s, None);
        assert_eq!(s.manager_ui.lfm.mic_level, 0.0);
        assert!(!s.manager_ui.lfm.mic_capturing);
        crate::manager_ui::step_header_wave(&mut s, t0 + 2.0);
        assert_ne!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::UserSpeaking);
    }

    #[test]
    fn lfm_barge_plays_interrupt_then_hands_over_to_user_speaking() {
        use crate::lfm::LfmEvent as E;
        let mut s = state();
        lfm_call(&mut s);
        let t0 = crate::fmt::now() + 10.0;
        lfm_event(&mut s, E::Speaking);
        lfm_event(&mut s, E::SpeechLevel { rms: 0.16 });
        lfm_event(&mut s, E::MicLevel { rms: 0.16, capturing: true });
        crate::manager_ui::step_header_wave(&mut s, t0);
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::ManagerSpeaking);
        lfm_event(&mut s, E::Interrupted);
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::Interrupt);
        let at = s.manager_ui.header.mode_at;
        crate::manager_ui::step_header_wave(&mut s, at + 0.2);
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::Interrupt, "about 350 ms");
        crate::manager_ui::step_header_wave(&mut s, at + 0.4);
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::UserSpeaking);
    }

    #[test]
    fn live_barge_cancel_plays_interrupt_then_listens_when_quiet() {
        use crate::lfm::LfmEvent as E;
        let mut s = state();
        lfm_call(&mut s);
        let t0 = crate::fmt::now() + 10.0;
        lfm_event(&mut s, E::Speaking);
        lfm_event(&mut s, E::SpeechLevel { rms: 0.16 });
        lfm_event(&mut s, E::MicLevel { rms: 0.0, capturing: false });
        crate::manager_ui::step_header_wave(&mut s, t0);
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::ManagerSpeaking);
        cancel_turn(&mut s);
        crate::manager_ui::step_header_wave(&mut s, t0 + 0.1);
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::Interrupt);
        crate::manager_ui::step_header_wave(&mut s, t0 + 0.5);
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::Listening);
    }

    #[test]
    fn stale_closed_from_an_old_generation_does_not_end_the_new_session() {
        use crate::lfm::LfmEvent as E;
        let mut s = state();
        lfm_call(&mut s);
        let old = s.manager_ui.lfm.generation;
        end_lfm(&mut s, None);
        lfm_call(&mut s);
        let new = s.manager_ui.lfm.generation;
        assert!(new > old, "each open gets a fresh generation");
        lfm_event_for(&mut s, old, E::Closed);
        assert!(s.manager_ui.lfm.active && s.manager_ui.lfm.generation == new, "stale Closed is ignored");
        assert_eq!(s.manager_ui.call.as_deref(), Some("c1"));
        assert!(!s.manager_ui.voice_connecting && !s.manager_ui.lfm.loading);
        assert!(posts().is_empty(), "no stale Core stop is posted: {:?}", posts());
    }

    #[test]
    fn stale_open_and_stop_callbacks_do_not_touch_the_newer_session() {
        let mut s = state();
        lfm_call(&mut s);
        let old = s.manager_ui.lfm.generation;
        stop_call(&mut s);
        lfm_call(&mut s);
        let new = s.manager_ui.lfm.generation;
        assert!(new > old);
        posts();
        lfm_stopped_for(&mut s, old, Some("old".into()));
        assert!(s.manager_ui.lfm.active && s.manager_ui.call.as_deref() == Some("c1"), "old stop callback is dropped");
        assert!(posts().is_empty(), "no delayed stop hits the new call: {:?}", posts());
        lfm_opened_for(&mut s, old, Err("late failure".into()));
        assert!(s.manager_ui.lfm.active && s.manager_ui.lfm.generation == new);
        assert_eq!(s.manager_ui.error, None);
    }

    #[test]
    fn abrupt_disconnect_returns_the_header_to_clickable_idle_and_the_next_click_starts() {
        use crate::lfm::LfmEvent as E;
        let mut s = state();
        s.manager = Some(json!({"enabled": true}));
        lfm_call(&mut s);
        let generation = s.manager_ui.lfm.generation;
        let t0 = crate::fmt::now() + 10.0;
        crate::manager_ui::step_header_wave(&mut s, t0);
        lfm_event_for(&mut s, generation, E::Closed);
        assert!(!s.manager_ui.lfm.active && !s.manager_ui.lfm.loading && !s.manager_ui.voice_connecting);
        assert!(!s.manager_ui.listening && !s.manager_ui.audio_requested && s.manager_ui.call.is_none());
        assert_eq!(s.manager_ui.error.as_deref(), Some("The voice connection closed."));
        assert_eq!(posts(), ["/api/manager/stop"], "Core is told with the call id");
        assert!(!call_active(&s));
        crate::manager_ui::step_header_wave(&mut s, t0 + 1.0);
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::WakeOff, "the header is idle");
        header_press(&mut s);
        assert_eq!(posts(), ["/api/manager/stop", "/api/manager/start"], "the next click starts a new call");
        assert!(s.manager_ui.voice_connecting);
    }

    #[test]
    fn lfm_speech_level_drives_the_violet_waveform_and_zero_returns_to_listening_or_thinking() {
        use crate::lfm::LfmEvent as E;
        let mut s = state();
        lfm_call(&mut s);
        let t0 = crate::fmt::now() + 10.0;
        crate::manager_ui::step_header_wave(&mut s, t0);
        lfm_event(&mut s, E::Speaking);
        lfm_event(&mut s, E::SpeechLevel { rms: 0.04 });
        assert!((s.manager_ui.lfm.speech_level - 0.2).abs() < 1e-5);
        for i in 1..6 { crate::manager_ui::step_header_wave(&mut s, t0 + i as f64 * 0.04); }
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::ManagerSpeaking);
        assert!(s.manager_ui.header.speaker_manager, "the Manager is the speaker");
        let low = s.manager_ui.wave_level_smooth;
        assert!(low > 0.15 && low < 0.3, "low level follows the speech RMS: {low}");
        lfm_event(&mut s, E::SpeechLevel { rms: 0.3 });
        assert!((s.manager_ui.lfm.speech_level - 1.0).abs() < 1e-5);
        let t1 = t0 + 0.3;
        for i in 1..8 { crate::manager_ui::step_header_wave(&mut s, t1 + i as f64 * 0.04); }
        let high = s.manager_ui.wave_level_smooth;
        assert!(high > low + 0.3, "the violet waveform rises with SpeechLevel: {low} -> {high}");
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::ManagerSpeaking);
        let now = s.manager_ui.wave_step_at;
        let spread = |level: f32| (0..37).flat_map(|c| (0..7).map(move |r| crate::manager_ui::dot_brightness(now, level, c, r))).sum::<f32>();
        assert!(spread(high) > spread(low), "a louder reply lights more of the grid: {} vs {}", spread(low), spread(high));
        lfm_event(&mut s, E::SpeechLevel { rms: 0.0 });
        for i in 1..25 { crate::manager_ui::step_header_wave(&mut s, now + i as f64 * 0.05); }
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::Listening, "a silent reply returns to listening");
        lfm_event(&mut s, E::Thinking);
        crate::manager_ui::step_header_wave(&mut s, now + 2.0);
        assert_eq!(s.manager_ui.header.mode, crate::manager_ui::HeaderMode::Thinking);
        lfm_event(&mut s, E::SpeechLevel { rms: 0.2 });
        end_lfm(&mut s, None);
        assert_eq!(s.manager_ui.lfm.speech_level, 0.0, "cleared on end");
    }

    #[test]
    fn stopping_plays_the_goodbye_then_stops_core_then_shows_no_toast() {
        let mut s = state();
        lfm_call(&mut s);
        stop_call(&mut s);
        assert!(posts().is_empty(), "Core is not stopped while the goodbye plays: {:?}", posts());
        assert_eq!(s.manager_ui.lfm.then, Some("/api/manager/stop"));
        assert!(toasts(&s).is_empty());
        lfm_stopped(&mut s, Some("Voice session ended \u{b7} cpu avg 1.0 peak 2.0".into()));
        assert_eq!(posts(), ["/api/manager/stop"]);
        assert!(toasts(&s).is_empty());
        assert!(s.manager_ui.lfm.then.is_none());
    }

    #[test]
    fn disconnecting_the_voice_keeps_the_call_and_stops_audio_after_the_goodbye() {
        let mut s = state();
        lfm_call(&mut s);
        toggle_audio(&mut s);
        assert!(posts().is_empty());
        assert!(!s.manager_ui.lfm.active && s.manager_ui.call.as_deref() == Some("c1"));
        lfm_stopped(&mut s, None);
        assert_eq!(posts(), ["/api/manager/live/stop"]);
    }

    #[test]
    fn the_wake_word_posts_manager_wake_whatever_the_mode() {
        let mut s = state();
        s.manager = Some(json!({"enabled": false}));
        crate::wake::handle_detection(&mut s, "tok", crate::wake::Phrase::Nexus, 0.9, 1.0, |_, _, _, _, _| {}, wake_start);
        assert_eq!(posts(), ["/api/manager/wake"]);
        assert!(!s.manager_ui.open, "a wake-word call does not open the dropdown");
        assert!(s.manager_ui.voice_enabled && s.manager_ui.voice_connecting);
        assert!(s.voice.recording.is_none(), "no dictation starts");
    }

    #[test]
    fn the_header_control_starts_and_ends_the_call_without_opening_the_dropdown() {
        let mut s = state();
        s.manager = Some(json!({"enabled": true}));
        header_press(&mut s);
        assert_eq!(posts(), ["/api/manager/start"]);
        assert!(!s.manager_ui.open && s.manager_ui.voice_enabled && s.manager_ui.voice_connecting);
        s.manager_ui.busy = false;
        s.manager_ui.voice_connecting = false;
        s.manager_ui.call = Some("c1".into());
        header_press(&mut s);
        assert_eq!(posts(), ["/api/manager/start", "/api/manager/stop"]);
        assert!(s.manager_ui.call.is_none());
        assert!(!s.manager_ui.open);
    }

    #[test]
    fn the_manager_menu_lists_wake_word_open_panel_and_all_sessions() {
        let mut s = state();
        open_menu(&mut s, Some((10.0, 10.0)));
        assert!(s.manager_ui.menu_open && s.manager_ui.menu_at == Some((10.0, 10.0)));
        toggle_wake(&mut s);
        assert!(!s.manager_ui.menu_open, "choosing Wake word closes the menu");
        assert!(s.wake.settings.enabled());
        open_menu(&mut s, None);
        toggle(&mut s);
        assert!(!s.manager_ui.menu_open && s.manager_ui.open, "Open Manager panel opens the dropdown");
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
        assert!(s.manager_ui.call.is_none() && s.manager_ui.caption.is_empty(), "no input reaches the model after the call ended");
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
    fn the_wake_listener_pauses_while_the_lfm_voice_holds_the_microphone() {
        let mut s = state();
        assert!(!crate::wake::paused(&s));
        lfm_call(&mut s);
        assert!(crate::wake::paused(&s));
        end_lfm(&mut s, None);
        assert!(!crate::wake::paused(&s));
    }

    #[test]
    fn open_url_takes_only_one_line_http_and_https_links() {
        for ok in ["http://example.com", "https://example.com/a?b=c#d", "HTTPS://Example.com"] { assert!(open_url_allowed(ok), "{ok}"); }
        for bad in ["", "file:///etc/passwd", "javascript:alert(1)", "ftp://x.com", "https://", "https:///x", "http://a b", "https://a\nb", "mailto:a@b.c", "example.com"] {
            assert!(!open_url_allowed(bad), "{bad:?}");
        }
        let mut s = state();
        assert_eq!(open_url_event(&mut s, &json!({"url": "https://nexus.dev"})).as_deref(), Some("https://nexus.dev"));
        assert!(toasts(&s).is_empty());
        assert_eq!(open_url_event(&mut s, &json!({"url": "file:///x"})), None);
        assert_eq!(open_url_event(&mut s, &json!({})), None);
        assert_eq!(toasts(&s), ["Ignored a link that is not http or https"; 2]);
    }

    #[test]
    fn start_recording_waits_for_the_voice_goodbye_then_stops_core_then_records() {
        let mut s = state();
        start_recording_event(&mut s);
        assert_eq!(posts(), ["recorder.start"], "no call: the recorder starts at once");
        POSTS.with(|p| p.borrow_mut().clear());
        lfm_call(&mut s);
        start_recording_event(&mut s);
        assert!(posts().is_empty(), "the recorder waits for the goodbye");
        assert!(s.manager_ui.lfm.record_after);
        lfm_stopped(&mut s, None);
        assert_eq!(posts(), ["/api/manager/stop", "recorder.start"]);
        assert!(!s.manager_ui.lfm.record_after);
    }

    #[test]
    fn a_manager_voice_session_cannot_start_off_macos_or_on_the_phone() {
        let mut s = state();
        s.manager_ui.call = Some("c1".into());
        s.manager_ui.mode = "lfm".into();
        s.manager_ui.audio_requested = true;
        s.phone_layout.set(true);
        start_lfm(&mut s);
        assert_eq!(s.manager_ui.error.as_deref(), Some("LFM voice needs macOS"));
        assert!(!s.manager_ui.lfm.active && !s.manager_ui.audio_requested);
    }
}
