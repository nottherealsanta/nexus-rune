//! The desktop Manager (docs/manager.md): a notification-style dropdown with the current caption, the
//! Manager's card, a typed field and the debug-session link. No timeline of its own: Core keeps the hidden
//! episode, and the dropdown only shows what the call says. Voice is part 2; this is the typed call.

use rune::{TextEdit, Tx};
use serde_json::{Value, json};

use crate::app::{self, State};
use crate::net;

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
    pub wave_t: f64,
    pub wave_ticking: bool,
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
            indicator_hover: false, wave_t: 0.0, wave_ticking: false,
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

pub fn voice_connected(s: &State) -> bool { s.manager_ui.voice_enabled && (s.manager_ui.live || s.manager_ui.audio_requested) }
pub fn wave_visible(s: &State) -> bool {
    s.manager_ui.open || s.manager_ui.call.is_some() || s.manager_ui.voice_connecting
        || (s.is_phone() && s.phone.page == crate::phone::Page::Manager)
}
pub fn wave_moving(s: &State) -> bool {
    let m = &s.manager_ui;
    (voice_connected(s) || m.voice_connecting) && (m.open || m.voice_connecting || (m.listening && !m.muted) || m.speaking || m.phase != "idle")
}
pub fn current_wave(s: &State) -> WaveMode {
    let (_, speech) = if s.manager_ui.live { crate::manager_live::levels() } else { (0.0, 0.0) };
    let speaking = s.manager_ui.speaking || (s.manager_ui.live && speech > 0.03);
    let listening = s.manager_ui.listening || (s.manager_ui.live && !speaking);
    wave_mode(voice_connected(s), s.manager_ui.voice_connecting, listening, s.manager_ui.muted, speaking, &s.manager_ui.phase, s.manager_ui.live)
}
pub fn wave_level(s: &State) -> f32 {
    if !s.manager_ui.live { return 0.5; }
    let (mic, speech) = crate::manager_live::levels();
    if current_wave(s) == WaveMode::Speaking { speech } else { mic }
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

pub fn toggle(s: &mut State) {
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
    if let Some(stream) = s.stream_id.clone() {
        net::send(&s.handle, "POST", "/api/manager/live/stop", Some(json!({"stream_id": stream})), |_: &mut State, _, _| {});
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

/// `manager.talk`: open the panel, barge in when the Manager is busy/speaking, and open the voice.
pub fn talk(s: &mut State) {
    if !s.manager_ui.open {
        if let Some(why) = blocker(s) { s.notice = Some(why.into()); return; }
        s.manager_ui.open = true;
        app::load_manager(s);
        sync_status(s);
    }
    if s.manager_ui.muted { toggle_mute(s); }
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
fn start_call(s: &mut State, audio: bool) {
    if s.manager_ui.busy { return; }
    if let Some(why) = blocker(s) { s.manager_ui.error = Some(why.into()); return; }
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
            if s.manager_ui.mode == "live" { start_live(s); }
            else { open_mic(s); }
        }
        return;
    }
    s.manager_ui.busy = true;
    if audio { s.manager_ui.voice_connecting = true; }
    let body = json!({"stream_id": stream, "client_id": client_id(s), "audio": audio});
    net::send(&s.handle, "POST", "/api/manager/start", Some(body), move |s: &mut State, r, _| {
        s.manager_ui.busy = false;
        match r {
            Ok(v) => {
                s.manager_ui.call = v.get("call_id").and_then(Value::as_str).map(str::to_owned);
                s.manager_ui.mode = v.get("mode").and_then(Value::as_str).unwrap_or("pipeline").to_owned();
                if audio {
                    s.manager_ui.audio_requested = true;
                    if s.manager_ui.mode == "live" { start_live(s); }
                    else { s.manager_ui.voice_connecting = false; open_mic(s); }
                }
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
    if s.manager_ui.call.is_none() || s.manager_ui.live || s.manager_ui.mode == "live" { return; }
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
    s.manager_ui.call = None;
    s.manager_ui.phase = "idle".into();
    s.manager_ui.error = None;
    crate::manager_live::stop();
    crate::voice::stop_speaking(s);
    if let Some(stream) = stream {
        net::send(&s.handle, "POST", "/api/manager/stop", Some(json!({"stream_id": stream})), |_: &mut State, _, _| {});
    }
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
    let (_, speech) = crate::manager_live::levels();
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
    if !wave_visible(s) { s.manager_ui.wave_ticking = false; return; }
    if s.manager_ui.wave_ticking { return; }
    s.manager_ui.wave_ticking = true;
    wave_tick(s);
}

fn wave_tick(s: &mut State) {
    s.manager_ui.wave_t = crate::fmt::now();
    s.model.bump();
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
                s.manager_ui.caption = text.to_owned();
                s.manager_ui.caption_user = d.get("role").and_then(Value::as_str) == Some("user");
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
        "manager.field_send" => { if s.manager_ui.listening { send_listening(s); } else { say(s); } true }
        "manager.card_mic" => { talk(s); true }
        "manager.header" => { toggle(s); true }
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
}
