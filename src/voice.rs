//! Dictation (`voice.dictate`): the microphone's samples become a 16 kHz mono PCM16 WAV, Core
//! transcribes it (`POST /api/voice/transcribe`), and the text lands in the composer.
//!
//! Native and web capture; while recording, partial transcripts preview the words in the composer.

use serde_json::{Value, json};

use crate::net;

pub const MAX_SECONDS: f64 = 3600.0;
const SAMPLE_RATE: usize = 16_000;

struct CaptureSamples {
    resampler: crate::recorder::Resampler,
    pcm: Vec<std::sync::Arc<[i16]>>,
    len: usize,
    limit: Option<usize>,
}

impl CaptureSamples {
    fn new(rate: u32, limit: Option<usize>) -> Self {
        Self { resampler: crate::recorder::Resampler::new(rate, 1).expect("valid capture rate"), pcm: Vec::new(), len: 0, limit }
    }

    fn push(&mut self, samples: &[f32]) {
        let remaining = self.limit.map_or(usize::MAX, |limit| limit.saturating_sub(self.len));
        if remaining == 0 { return; }
        let Ok(converted) = self.resampler.push(samples) else { return };
        let block: Vec<i16> = converted.into_iter().take(remaining).map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).collect();
        if !block.is_empty() {
            self.len += block.len();
            self.pcm.push(block.into());
        }
    }
}

/// The feature that asked for the microphone. The browser's permission answer can arrive after the
/// user moved on, so a pending request carries its owner and is installed only for that owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureOwner { Dictation, Manager }

/// One capture request: its owner and sequence. A later request makes this ticket stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CaptureTicket { owner: CaptureOwner, seq: u64 }

/// The speech model's download, from `voice.progress` (`model`/`target` `stt`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
    pub bytes_done: u64,
    pub bytes_total: u64,
}

/// Where dictation is in NSH's start sequence (`DictationPhase`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DictationPhase { #[default] Idle, Checking, Consent, Downloading, Requesting }

/// Voice model state (`GET /api/voice`) and the microphone while recording.
#[derive(Default)]
pub struct Voice {
    pub models: Option<Value>,
    pub dictation: DictationPhase,
    /// The next `GET /api/voice` while a model downloads before recording.
    pub dictation_check_at: f64,
    /// A dictation start is waiting for the speech model, so the microphone opens when it is ready.
    pub capture_after_download: bool,
    /// The speech model's repo and size from `GET /api/voice`, for consent and progress.
    pub stt_repo: String,
    pub stt_size: u64,
    /// An in-flight speech model download, shown under the composer instead of the activity rule.
    pub download: Option<Download>,
    /// Dictation's recording, installed by `start_capture` (native) or its permission answer (browser).
    pub recording: Option<Recorder>,
    /// A capture request waiting for the browser's permission answer.
    capture_pending: Option<CaptureTicket>,
    capture_seq: u64,
    /// Transcribing the last recording.
    pub busy: bool,
    pub option_key: Option<bool>,
    pub option_gesture: crate::option_gesture::Gesture,
    pub notification_sounds: Option<bool>,
    /// A `/api/voice/speak` answer is playing; `playback_gen` ignores a stop's late callbacks.
    pub speaking: bool,
    pub playback_gen: u64,
    pub playback_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    pub playback: Option<std::sync::Arc<rune_media::AudioOutput>>,
}

impl Voice {
    fn begin_capture(&mut self, owner: CaptureOwner) -> CaptureTicket {
        self.capture_seq += 1;
        let ticket = CaptureTicket { owner, seq: self.capture_seq };
        self.capture_pending = Some(ticket);
        ticket
    }

    /// Whether this request is still the one waiting; a newer one (or a cancel) made it stale.
    fn accepts(&self, ticket: CaptureTicket) -> bool { self.capture_pending == Some(ticket) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue { Finished, Input, ManagerStart, LiveConnected, DictationStart, DictationStop }

fn frequencies(cue: Cue) -> &'static [f32] {
    match cue {
        Cue::Finished => &[660.0], Cue::Input => &[880.0, 1174.7],
        Cue::ManagerStart => &[523.3, 784.0], Cue::LiveConnected => &[659.3, 784.0, 1046.5],
        // The TUI's dictation cues: a rising pair when the microphone starts, a falling pair when it stops.
        Cue::DictationStart => &[660.0, 880.0], Cue::DictationStop => &[880.0, 587.0],
    }
}

pub fn event_cue(ty: &str, has_session: bool, root_finished: bool, phone: bool) -> Option<Cue> {
    if has_session && matches!(ty, "permission.asked" | "question.asked") || ty == "automation.notified" && !phone {
        Some(Cue::Input)
    } else if root_finished { Some(Cue::Finished) } else { None }
}

/// Track a `voice.progress` event (the speech model's download); other targets are ignored.
pub fn apply_progress(s: &mut crate::app::State, data: &Value) {
    let target = data.get("target").and_then(Value::as_str)
        .or_else(|| data.get("model").and_then(Value::as_str));
    if target != Some("stt") { return; }
    match data["state"].as_str().unwrap_or("downloading") {
        "downloading" => {
            s.voice.download = Some(Download {
                bytes_done: data["bytes_done"].as_u64().unwrap_or(0),
                bytes_total: data["bytes_total"].as_u64().unwrap_or(0),
            });
        }
        _ => s.voice.download = None,
    }
}

fn model_size(bytes: u64) -> String {
    if bytes == 0 { "size unavailable".to_owned() }
    else if bytes >= 1_000_000_000 { format!("{:.1} GB", bytes as f64 / 1e9) }
    else if bytes >= 1_000_000 { format!("{} MB", (bytes as f64 / 1e6).round() as u64) }
    else if bytes >= 1_000 { format!("{} KB", (bytes as f64 / 1000.0).round() as u64) }
    else { format!("{bytes} B") }
}

/// A voice model's status from `GET /api/voice`: `(state, repo, size, error)`.
fn model_of(v: &Value, target: &str) -> Option<(String, String, u64, Option<String>)> {
    let m = v.get(target)?;
    Some((
        m["state"].as_str().unwrap_or("absent").to_owned(),
        m["repo"].as_str().unwrap_or_default().to_owned(),
        m["size"].as_u64().unwrap_or(0),
        m["error"].as_str().filter(|e| !e.is_empty()).map(str::to_owned),
    ))
}

fn ready(state: &str) -> bool { matches!(state, "ready" | "loaded") }
fn failed(state: &str) -> bool { matches!(state, "error" | "unsupported" | "runtime_missing") }

/// `voice.dictate`'s first press: check speech recognition, ask for the model download when it is
/// absent, and start the microphone only once the model is ready (NSH's `startDictation`).
pub fn begin_dictation(s: &mut crate::app::State) {
    if s.voice.recording.is_some() { crate::compose::dictation_stopped(s); return; }
    if s.voice.busy { s.notice = Some("Transcribing…".into()); return; }
    if s.voice.dictation != DictationPhase::Idle {
        cancel_dictation(s);
        return;
    }
    s.voice.dictation = DictationPhase::Checking;
    s.model.bump();
    net::send(&s.handle, "GET", "/api/voice", None, |s: &mut crate::app::State, r, _| {
        if s.voice.dictation != DictationPhase::Checking { return; }
        match r.and_then(|v| model_of(&v, "stt").ok_or_else(|| "Core did not report speech recognition".to_owned())) {
            Ok((state, repo, size, error)) => {
                s.voice.stt_repo = repo.clone();
                s.voice.stt_size = size;
                if ready(&state) {
                    start_microphone(s);
                } else if state == "absent" {
                    s.voice.dictation = DictationPhase::Consent;
                    s.voice.capture_after_download = true;
                    s.confirm = Some(crate::commands::Confirm::new("Download speech recognition model?",
                        format!("Repo: {repo}\nSize: {}\n\nThis downloads the model into the Hugging Face cache. The microphone starts after the model is ready.", model_size(size)),
                        "Download", crate::commands::ConfirmRun::VoiceDownload("stt".into())));
                } else if state == "downloading" {
                    s.voice.dictation = DictationPhase::Downloading;
                    s.voice.capture_after_download = true;
                    s.voice.download = Some(Download { bytes_done: 0, bytes_total: size });
                    s.voice.dictation_check_at = crate::fmt::now();
                } else {
                    s.voice.dictation = DictationPhase::Idle;
                    s.notice = Some(error.unwrap_or_else(|| format!("Speech recognition is {state}")));
                }
                s.model.bump();
            }
            Err(e) => { s.voice.dictation = DictationPhase::Idle; s.notice = Some(e); s.model.bump(); }
        }
    });
}

fn start_microphone(s: &mut crate::app::State) {
    s.voice.dictation = DictationPhase::Requesting;
    match start_capture(s) {
        Ok(Some(rec)) => {
            s.voice.recording = Some(rec);
            s.voice.dictation = DictationPhase::Idle;
        }
        Ok(None) => {}
        Err(e) => { s.voice.dictation = DictationPhase::Idle; s.notice = Some(format!("Microphone: {e}")); }
    }
    s.model.bump();
}

/// The second press while checking, consenting, downloading or asking for the microphone cancels.
pub fn cancel_dictation(s: &mut crate::app::State) {
    cancel_capture(s, CaptureOwner::Dictation);
    s.voice.dictation = DictationPhase::Idle;
    s.voice.capture_after_download = false;
    s.voice.download = None;
    s.confirm = None;
    s.notice = None;
    s.model.bump();
}

/// Finish a dictation download check; called from `app::poll`.
pub fn poll_dictation(s: &mut crate::app::State) {
    if s.voice.dictation == DictationPhase::Consent && s.confirm.is_none() { s.voice.dictation = DictationPhase::Idle; s.voice.capture_after_download = false; s.model.bump(); return; }
    if s.voice.dictation != DictationPhase::Downloading || crate::fmt::now() < s.voice.dictation_check_at { return; }
    s.voice.dictation_check_at = crate::fmt::now() + 0.8;
    net::send(&s.handle, "GET", "/api/voice", None, |s: &mut crate::app::State, r, _| {
        if s.voice.dictation != DictationPhase::Downloading { return; }
        let Ok(v) = r else { return };
        let Some((state, _, size, error)) = model_of(&v, "stt") else { return };
        if ready(&state) {
            s.voice.download = None;
            if s.voice.capture_after_download { start_microphone(s); } else { s.voice.dictation = DictationPhase::Idle; }
        } else if failed(&state) {
            s.voice.download = None;
            s.voice.dictation = DictationPhase::Idle;
            s.voice.capture_after_download = false;
            s.notice = Some(error.unwrap_or_else(|| format!("Speech recognition is {state}")));
        } else if size > 0 {
            if let Some(d) = s.voice.download.as_mut() { d.bytes_total = size; }
        }
        s.model.bump();
    });
}

/// `voice.download_stt` / `voice.download_tts`: ask consent with the repo and size, then download.
pub fn ask_download(s: &mut crate::app::State, target: &str) {
    let target = target.to_owned();
    let id = target.clone();
    net::send(&s.handle, "GET", "/api/voice", None, move |s: &mut crate::app::State, r, _| {
        let Ok(v) = r else { s.notice = Some("Could not read voice model status.".into()); return; };
        let Some((state, repo, size, _)) = model_of(&v, &target) else { return };
        let name = if target == "stt" { "speech-to-text" } else { "text-to-speech" };
        if ready(&state) { s.notice = Some(format!("The {name} model is already ready.")); return; }
        if state == "downloading" { s.notice = Some("A download is already in progress.".into()); return; }
        s.confirm = Some(crate::commands::Confirm::new(format!("Download {name} model?"),
            format!("Repo: {repo}\nSize: About {}\nSource: Hugging Face\nDestination: the standard Hugging Face cache.\n\nThe model is downloaded only after you confirm.", model_size(size)),
            "Download", crate::commands::ConfirmRun::VoiceDownload(id)));
    });
}

/// `voice.remove_stt` / `voice.remove_tts`: confirm, then DELETE only that repo.
pub fn ask_remove(s: &mut crate::app::State, target: &str) {
    let target = target.to_owned();
    let id = target.clone();
    net::send(&s.handle, "GET", "/api/voice", None, move |s: &mut crate::app::State, r, _| {
        let Ok(v) = r else { s.notice = Some("Could not read voice model status.".into()); return; };
        let Some((state, repo, _, _)) = model_of(&v, &target) else { return };
        let name = if target == "stt" { "speech-to-text" } else { "text-to-speech" };
        if state == "absent" { s.notice = Some(format!("The {name} model is not in the Hugging Face cache.")); return; }
        if state == "downloading" { s.notice = Some("A model cannot be removed while it is downloading.".into()); return; }
        s.confirm = Some(crate::commands::Confirm::new(format!("Remove {name} model?"),
            format!("Remove only {repo} from the Hugging Face cache?\nOther cached repositories will not be changed."),
            "Remove", crate::commands::ConfirmRun::VoiceRemove(id)));
    });
}

/// Run a confirmed download.
pub fn download_model(s: &mut crate::app::State, target: &str, token: Option<u64>) {
    let target = target.to_owned();
    net::send(&s.handle, "POST", format!("/api/voice/{target}/download"), Some(json!({})), move |s: &mut crate::app::State, r, _| {
        match &r {
            Ok(v) => {
                if target == "stt" && s.voice.capture_after_download {
                    s.voice.download = Some(Download {
                        bytes_done: v["bytes_done"].as_u64().unwrap_or(0),
                        bytes_total: v["bytes_total"].as_u64().unwrap_or(s.voice.stt_size),
                    });
                    s.voice.dictation = DictationPhase::Downloading;
                    s.voice.dictation_check_at = crate::fmt::now();
                }
                let repo = v["repo"].as_str().filter(|r| !r.is_empty()).map(str::to_owned).unwrap_or_else(|| if target == "stt" { s.voice.stt_repo.clone() } else { target.clone() });
                s.notice = Some(format!("Downloading {repo} from Hugging Face…"));
                s.model.bump();
            }
            Err(e) => { s.voice.dictation = DictationPhase::Idle; s.notice = Some(e.clone()); }
        }
        if let Some(t) = token { crate::commands::confirm_done(s, t, r.map(|_| ())); }
    });
}

/// Run a confirmed removal and report what it freed.
pub fn remove_model(s: &mut crate::app::State, target: &str, token: Option<u64>) {
    let name = target.to_owned();
    net::send(&s.handle, "DELETE", format!("/api/voice/{target}"), None, move |s: &mut crate::app::State, r, _| {
        match &r {
            Ok(v) => {
                let repo = v["repo"].as_str().unwrap_or(&name);
                let freed = v["freed"].as_u64().unwrap_or(0);
                s.notice = Some(format!("Removed {repo} from the Hugging Face cache ({} freed).", model_size(freed)));
                s.model.bump();
            }
            Err(e) => s.notice = Some(e.clone()),
        }
        if let Some(t) = token { crate::commands::confirm_done(s, t, r.map(|_| ())); }
    });
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub fn play_cue(cue: Cue) {
    std::thread::spawn(move || {
        let spec = rune_media::AudioOutputSpec::new(rune_media::SampleFormat::F32, 48_000, 1)
            .buffer_duration(std::time::Duration::from_millis(500));
        let Ok(output) = rune_media::AudioOutput::open(spec) else { return };
        let mut samples = Vec::new();
        for &hz in frequencies(cue) {
            for i in 0..4800 {
                let time = i as f32 / 48_000.0;
                let gain = if time < 0.02 { 0.0001 * 1000.0_f32.powf(time / 0.02) }
                    else if time < 0.09 { 0.1 * 0.001_f32.powf((time - 0.02) / 0.07) } else { 0.0 };
                samples.push((time * hz * std::f32::consts::TAU).sin() * gain);
            }
        }
        if output.push_f32(&samples).is_ok() { output.play(); std::thread::sleep(std::time::Duration::from_millis((frequencies(cue).len() as u64 + 2) * 100)); }
    });
}

#[cfg(target_arch = "wasm32")]
pub fn play_cue(cue: Cue) {
    use wasm_bindgen::JsCast;
    let Ok(context) = web_sys::AudioContext::new() else { return };
    let _ = context.resume();
    let now = context.current_time();
    for (i, &frequency) in frequencies(cue).iter().enumerate() {
        let (Ok(osc), Ok(gain)) = (context.create_oscillator(), context.create_gain()) else { continue };
        let start = now + i as f64 * 0.1;
        osc.frequency().set_value(frequency);
        let p = gain.gain();
        let _ = p.set_value_at_time(0.0001, start);
        let _ = p.exponential_ramp_to_value_at_time(0.1, start + 0.02);
        let _ = p.exponential_ramp_to_value_at_time(0.0001, start + 0.09);
        let _ = osc.connect_with_audio_node(&gain);
        let _ = gain.connect_with_audio_node(&context.destination());
        let _ = osc.start_with_when(start);
        let _ = osc.stop_with_when(start + 0.1);
        if i + 1 == frequencies(cue).len() {
            let ctx = context.clone();
            let close = wasm_bindgen::closure::Closure::once_into_js(move || { let _ = ctx.close(); });
            osc.set_onended(Some(close.unchecked_ref()));
        }
    }
}

#[cfg(target_os = "ios")]
pub fn play_cue(_: Cue) {}


/// Decode a mono/stereo PCM16 WAV into interleaved f32 samples and its rate.
pub fn decode_wav(bytes: &[u8]) -> Result<(u32, u16, Vec<f32>), String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" { return Err("not a WAV".into()); }
    let (mut rate, mut channels, mut bits) = (0u32, 0u16, 0u16);
    let mut data: Option<&[u8]> = None;
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = bytes.get(at + 8..at + 8 + size).ok_or("truncated WAV chunk")?;
        if id == b"fmt " && body.len() >= 16 {
            let format = u16::from_le_bytes(body[0..2].try_into().unwrap());
            if format != 1 { return Err("unsupported WAV encoding".into()); }
            channels = u16::from_le_bytes(body[2..4].try_into().unwrap());
            rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            bits = u16::from_le_bytes(body[14..16].try_into().unwrap());
        } else if id == b"data" { data = Some(body); }
        at += 8 + size + (size & 1);
    }
    let data = data.ok_or("WAV has no data")?;
    if bits != 16 || rate == 0 || channels == 0 { return Err("unsupported WAV format".into()); }
    let samples = data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / i16::MAX as f32).collect();
    Ok((rate, channels, samples))
}

/// Speak a session's latest answer (`POST /api/voice/speak` streams a WAV).
pub fn speak_answer(s: &mut crate::app::State, session: &str) {
    speak_request(s, json!({"session_id": session}));
}

/// Track Nexus speech playback, reporting start/stop to Core for every wake listener's pause.
fn set_speaking(s: &mut crate::app::State, speaking: bool) {
    if s.voice.speaking == speaking { return; }
    s.voice.speaking = speaking;
    crate::wake::on_local_speaking(s, speaking);
}

/// Speak any `/api/voice/speak` body (`{session_id}` or a Manager sentence `{stream_id, text}`).
pub fn speak_request(s: &mut crate::app::State, body: Value) {
    if s.voice.speaking { s.notice = Some("An answer is already speaking".into()); return; }
    let bytes = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let sink = bytes.clone();
    set_speaking(s, true);
    s.notice = Some("Speaking…".into());
    s.voice.playback_gen += 1;
    let token = s.voice.playback_gen;
    s.voice.playback_cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    crate::net::open_post_stream(&s.handle, "/api/voice/speak".into(), body, cancel,
        std::sync::Arc::new(move |s: &mut crate::app::State, msg: crate::net::StreamMsg, _: &mut rune::Tx| match msg {
            crate::net::StreamMsg::Data(chunk) => { if let Ok(mut b) = sink.lock() { b.extend_from_slice(&chunk); } }
            crate::net::StreamMsg::End(error) => {
                let data = sink.lock().map(|b| b.clone()).unwrap_or_default();
                if s.voice.playback_gen != token { return; }
                match (error, decode_wav(&data)) {
                    (None, Ok((rate, channels, samples))) => play_samples(s, rate, channels, samples, &data, token),
                    (None, Err(e)) => { set_speaking(s, false); s.notice = Some(format!("Speaking failed: {e}")); }
                    (Some(e), _) => { set_speaking(s, false); s.notice = Some(format!("Speaking failed: {e}")); }
                }
            }
            crate::net::StreamMsg::Open => {}
        }));
}

pub fn stop_speaking(s: &mut crate::app::State) {
    s.voice.playback_gen += 1;
    s.voice.playback_cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    set_speaking(s, false);
    s.notice = None;
    s.alerts.clear_text("Speaking");
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    if let Some(out) = s.voice.playback.take() { out.flush(); out.pause(); }
    #[cfg(target_arch = "wasm32")]
    stop_web();
    crate::net::send(&s.handle, "POST", "/api/voice/speak/stop", Some(json!({})), |_: &mut crate::app::State, _, _| {});
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
fn play_samples(s: &mut crate::app::State, rate: u32, channels: u16, samples: Vec<f32>, _wav: &[u8], token: u64) {
    let spec = rune_media::AudioOutputSpec::new(rune_media::SampleFormat::F32, rate.max(8_000), channels.max(1))
        .buffer_duration(std::time::Duration::from_millis(500));
    let Ok(out) = rune_media::AudioOutput::open(spec) else { set_speaking(s, false); s.notice = Some("No audio output".into()); return };
    let out = std::sync::Arc::new(out);
    let cancel = s.voice.playback_cancel.clone();
    s.voice.playback = Some(out.clone());
    let total = samples.len() as f64 / channels.max(1) as f64 / rate.max(1) as f64;
    let frame = channels.max(1) as usize;
    std::thread::spawn(move || {
        let mut at = 0usize;
        let mut started = false;
        while at < samples.len() {
            if cancel.load(std::sync::atomic::Ordering::SeqCst) { return; }
            let free = out.free_frames() * frame;
            if free == 0 { std::thread::sleep(std::time::Duration::from_millis(10)); continue; }
            let end = (at + free).min(samples.len());
            match out.push_f32(&samples[at..end]) {
                Ok(n) if n > 0 => { at += n * frame; if !started { out.play(); started = true; } }
                _ => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        }
        std::thread::sleep(std::time::Duration::from_secs_f64(total + 0.4));
    });
    crate::net::after(&s.handle, total + 0.5, move |s: &mut crate::app::State, _| {
        if s.voice.playback_gen == token { set_speaking(s, false); s.voice.playback = None; s.notice = None; }
    });
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static WEB_PLAYBACK: std::cell::RefCell<Option<(web_sys::AudioContext, web_sys::AudioBufferSourceNode)>> = std::cell::RefCell::new(None);
}

#[cfg(target_arch = "wasm32")]
#[allow(deprecated)]
fn stop_web() {
    WEB_PLAYBACK.with(|slot| {
        if let Some((ctx, source)) = slot.borrow_mut().take() {
            let _ = source.stop_with_when(0.0);
            let _ = ctx.close();
        }
    });
}

#[cfg(target_arch = "wasm32")]
fn play_samples(s: &mut crate::app::State, _rate: u32, _channels: u16, _samples: Vec<f32>, wav: &[u8], token: u64) {
    use wasm_bindgen::JsCast;
    let Ok(ctx) = web_sys::AudioContext::new() else { set_speaking(s, false); s.notice = Some("Web Audio is not available".into()); return };
    let _ = ctx.resume();
    let array = js_sys::Uint8Array::from(wav);
    let data = array.buffer();
    let Ok(promise) = ctx.decode_audio_data(&data) else { set_speaking(s, false); s.notice = Some("Web Audio could not decode the answer".into()); return };
    let handle = s.handle.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let decoded = wasm_bindgen_futures::JsFuture::from(promise).await;
        match decoded {
            Ok(buffer) => {
                let Ok(buffer) = buffer.dyn_into::<web_sys::AudioBuffer>() else { return };
                let duration = buffer.duration();
                let (Ok(source), Ok(dest)) = (ctx.create_buffer_source(), Ok::<_, wasm_bindgen::JsValue>(ctx.destination())) else { return };
                source.set_buffer(Some(&buffer));
                let _ = source.connect_with_audio_node(&dest);
                let _ = source.start();
                WEB_PLAYBACK.with(|slot| *slot.borrow_mut() = Some((ctx, source)));
                handle.update(move |s: &mut crate::app::State, tx: &mut rune::Tx| { set_speaking(s, true); s.notice = Some("Speaking…".into()); s.model.bump(); tx.instant(); });
                crate::net::after(&handle, duration + 0.5, move |s: &mut crate::app::State, _| {
                    if s.voice.playback_gen == token {
                        stop_web();
                        set_speaking(s, false);
                        s.notice = None;
                    }
                });
            }
            Err(_) => { handle.update(|s: &mut crate::app::State, _| { set_speaking(s, false); s.notice = Some("Web Audio could not decode the answer".into()); }); }
        }
    });
}

#[cfg(target_os = "ios")]
fn play_samples(s: &mut crate::app::State, _rate: u32, _channels: u16, _samples: Vec<f32>, _wav: &[u8], _token: u64) {
    set_speaking(s, false);
    s.notice = Some("Audio playback is not available on iOS yet".into());
}


#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub struct Recorder {
    /// Process-wide microphone ownership held for the capture's lifetime.
    _mic: Option<crate::mic::MicGuard>,
    /// The open device; `None` is the headless capture seam (a fixed synthetic recording).
    _stream: Option<rune_media::AudioInputStream>,
    samples: std::sync::Arc<std::sync::Mutex<CaptureSamples>>,
    pub started: f64,
}

#[cfg(target_arch = "wasm32")]
pub struct Recorder {
    context: web_sys::AudioContext,
    source: web_sys::MediaStreamAudioSourceNode,
    processor: web_sys::ScriptProcessorNode,
    stream: web_sys::MediaStream,
    samples: std::sync::Arc<std::sync::Mutex<CaptureSamples>>,
    pub started: f64,
}

#[cfg(target_arch = "wasm32")]
impl Drop for Recorder {
    /// Dropping a recorder (including one whose permission answer arrived too late) releases the mic.
    fn drop(&mut self) {
        use wasm_bindgen::JsCast;
        self.processor.set_onaudioprocess(None);
        let _ = self.source.disconnect();
        for track in self.stream.get_tracks().iter() {
            if let Ok(track) = track.dyn_into::<web_sys::MediaStreamTrack>() { track.stop(); }
        }
        let _ = self.context.close();
    }
}

#[cfg(target_os = "ios")]
pub struct Recorder { pub started: f64 }

/// The device callback holds only a `Weak`, so a dropped `Recorder` frees its samples and later callbacks do nothing.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
fn capture_sink(samples: &std::sync::Arc<std::sync::Mutex<CaptureSamples>>) -> impl Fn(&[f32]) + Send + Sync + 'static {
    let sink = std::sync::Arc::downgrade(samples);
    move |chunk: &[f32]| {
        if let Some(samples) = sink.upgrade() && let Ok(mut v) = samples.lock() { v.push(chunk); }
    }
}

/// rune-media's macOS callback context keeps a strong `Arc<SharedInput>` that the stream itself owns, so
/// dropping the stream never stops the device; `stop()` must be explicit.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
impl Drop for Recorder {
    fn drop(&mut self) {
        if let Some(stream) = &self._stream { stream.stop(); }
    }
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub fn start() -> Result<Recorder, String> {
    start_with_limit(Some(MAX_SECONDS as usize * SAMPLE_RATE))
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
fn start_with_limit(limit: Option<usize>) -> Result<Recorder, String> {
    use std::sync::{Arc, Mutex};
    if std::env::var_os("NEXUS_RUNE_DICTATION_TEST").is_some() { return Err("test microphone unavailable".into()); }
    let mic = crate::mic::acquire(crate::mic::MicOwner::Dictation)?;
    if std::env::var_os("NEXUS_RUNE_MANAGER_TEST").is_some() {
        // Headless fake-Core runs have no device: a second of a quiet tone is enough to transcribe.
        let samples: Vec<f32> = (0..16_000).map(|i| (i as f32 / 16_000.0 * 220.0 * std::f32::consts::TAU).sin() * 0.1).collect();
        let mut capture = CaptureSamples::new(16_000, limit);
        capture.push(&samples);
        return Ok(Recorder { _mic: Some(mic), _stream: None, samples: Arc::new(Mutex::new(capture)), started: crate::fmt::now() });
    }
    let samples = Arc::new(Mutex::new(CaptureSamples::new(48_000, limit)));
    let config = rune_media::AudioInputConfig::new(48_000, 1)
        .buffer_duration(std::time::Duration::from_millis(500))
        .on_samples(capture_sink(&samples));
    let stream = rune_media::AudioInputStream::open(config).map_err(|e| e.to_string())?;
    Ok(Recorder { _mic: Some(mic), _stream: Some(stream), samples, started: crate::fmt::now() })
}

/// Start dictation's capture. Native opens the microphone immediately; the browser asks for permission
/// first and installs the recorder when the user answers (`Ok(None)` means "pending").
pub fn start_capture(s: &mut crate::app::State) -> Result<Option<Recorder>, String> {
    let ticket = s.voice.begin_capture(CaptureOwner::Dictation);
    #[cfg(not(target_arch = "wasm32"))]
    {
        #[cfg(not(target_os = "ios"))]
        let rec = start_with_limit(Some(MAX_SECONDS as usize * SAMPLE_RATE));
        #[cfg(target_os = "ios")]
        let rec = start();
        let rec = rec.map_err(|e| { if s.voice.accepts(ticket) { s.voice.capture_pending = None; } e })?;
        if !s.voice.accepts(ticket) { return Err("microphone request was superseded".into()); }
        s.voice.capture_pending = None;
        let at = s.draft.anchor.min(s.draft.focus);
        crate::compose::dictation_started(s, at);
        Ok(Some(rec))
    }
    #[cfg(target_arch = "wasm32")]
    { start_browser(s, ticket); Ok(None) }
}

/// Start the Manager's pipeline capture. The install lands in the Manager's own slot, so a microphone
/// permission granted after the user left the Manager cannot replace dictation (or vice versa).
pub fn start_manager_capture(s: &mut crate::app::State) -> Result<(), String> {
    let ticket = s.voice.begin_capture(CaptureOwner::Manager);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let rec = start().map_err(|e| { if s.voice.accepts(ticket) { s.voice.capture_pending = None; } e })?;
        if !install_capture(s, ticket, rec) { return Err("microphone request was superseded".into()); }
        Ok(())
    }
    #[cfg(target_arch = "wasm32")]
    { start_browser(s, ticket); Ok(()) }
}

#[cfg(target_os = "ios")]
pub fn start() -> Result<Recorder, String> { Err("Dictation is not available on iOS yet".into()) }

/// Take a recording only when it belongs to `owner`; the other feature's capture stays untouched.
pub fn take_capture(s: &mut crate::app::State, owner: CaptureOwner) -> Option<Recorder> {
    match owner {
        CaptureOwner::Dictation => s.voice.recording.take(),
        CaptureOwner::Manager => s.manager_ui.capture.take(),
    }
}

/// Drop `owner`'s recording (if any) and its pending permission request, so a late answer is ignored.
pub fn cancel_capture(s: &mut crate::app::State, owner: CaptureOwner) {
    if s.voice.capture_pending.is_some_and(|t| t.owner == owner) {
        s.voice.capture_pending = None;
        s.voice.capture_seq += 1;
    }
    if take_capture(s, owner).is_some() && owner == CaptureOwner::Dictation { play_cue(Cue::DictationStop); }
}

fn install_capture(s: &mut crate::app::State, ticket: CaptureTicket, rec: Recorder) -> bool {
    if !s.voice.accepts(ticket) { return false; }
    s.voice.capture_pending = None;
    match ticket.owner {
        CaptureOwner::Dictation => {
            let at = s.draft.anchor.min(s.draft.focus);
            crate::compose::dictation_started(s, at);
            s.voice.recording = Some(rec);
            s.voice.dictation = DictationPhase::Idle;
        }
        CaptureOwner::Manager => {
            s.manager_ui.capture = Some(rec);
            s.manager_ui.mic = crate::manager::Mic::Listening;
            s.manager_ui.listening = true;
            s.manager_ui.notice = None;
        }
    }
    true
}

#[cfg(target_arch = "wasm32")]
fn capture_failed(s: &mut crate::app::State, ticket: CaptureTicket, error: String) {
    if !s.voice.accepts(ticket) { return; }
    s.voice.capture_pending = None;
    match ticket.owner {
        CaptureOwner::Dictation => { s.voice.dictation = DictationPhase::Idle; s.notice = Some(format!("Microphone: {error}")); }
        CaptureOwner::Manager => {
            s.manager_ui.mic = crate::manager::Mic::Off;
            s.manager_ui.listening = false;
            s.manager_ui.notice = Some(format!("Microphone: {error}"));
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn start_browser(s: &mut crate::app::State, ticket: CaptureTicket) {
    use wasm_bindgen::JsCast;
    let handle = s.handle.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let run: Result<Recorder, String> = async {
            let nav = web_sys::window().ok_or("no window")?.navigator();
            let devices = nav.media_devices().map_err(|e| format!("{e:?}"))?;
            let constraints = web_sys::MediaStreamConstraints::new();
            constraints.set_audio_bool(true);
            let answer = wasm_bindgen_futures::JsFuture::from(devices.get_user_media_with_constraints(&constraints).map_err(|e| format!("{e:?}"))?)
                .await.map_err(|e| format!("microphone: {e:?}"))?;
            let stream = answer.dyn_into::<web_sys::MediaStream>().map_err(|_| "not a media stream")?;
            let context = web_sys::AudioContext::new().map_err(|e| format!("{e:?}"))?;
            let _ = context.resume();
            let source = context.create_media_stream_source(&stream).map_err(|e| format!("{e:?}"))?;
            let processor = context.create_script_processor_with_buffer_size_and_number_of_input_channels_and_number_of_output_channels(4096, 1, 1)
                .map_err(|e| format!("{e:?}"))?;
            let rate = context.sample_rate() as u32;
            let limit = (ticket.owner == CaptureOwner::Dictation).then_some(MAX_SECONDS as usize * SAMPLE_RATE);
            let samples = std::sync::Arc::new(std::sync::Mutex::new(CaptureSamples::new(rate, limit)));
            let sink = samples.clone();
            let callback = wasm_bindgen::closure::Closure::wrap(Box::new(move |event: web_sys::AudioProcessingEvent| {
                if let Ok(buffer) = event.input_buffer() {
                    if let Ok(data) = buffer.get_channel_data(0) {
                        if let Ok(mut all) = sink.lock() { all.push(&data); }
                    }
                }
            }) as Box<dyn FnMut(_)>);
            processor.set_onaudioprocess(Some(callback.as_ref().unchecked_ref()));
            callback.forget();
            let _ = source.connect_with_audio_node(&processor);
            let _ = processor.connect_with_audio_node(&context.destination());
            Ok(Recorder { context, source, processor, stream, samples, started: crate::fmt::now() })
        }.await;
        handle.update(move |s: &mut crate::app::State, tx: &mut rune::Tx| {
            match run {
                Ok(rec) => {
                    install_capture(s, ticket, rec);
                }
                Err(e) => capture_failed(s, ticket, e),
            }
            s.model.bump();
            tx.instant();
        });
    });
}

impl Recorder {
    #[cfg(all(test, not(any(target_arch = "wasm32", target_os = "ios"))))]
    pub(crate) fn test_capture(samples: &[f32], rate: u32) -> Self {
        let mut captured = CaptureSamples::new(rate, None);
        captured.push(samples);
        Self { _mic: None, _stream: None, samples: std::sync::Arc::new(std::sync::Mutex::new(captured)), started: 0.0 }
    }

    /// Recent microphone RMS without stopping capture or copying the recording.
    pub fn level(&self) -> f32 {
        #[cfg(not(target_os = "ios"))]
        {
            let Ok(samples) = self.samples.try_lock() else { return 0.0 };
            let (sum, count) = samples.pcm.iter().rev().flat_map(|block| block.iter().rev()).take(2048)
                .fold((0.0f32, 0usize), |(sum, count), v| (sum + (*v as f32 / i16::MAX as f32).powi(2), count + 1));
            if count == 0 { return 0.0; }
            (sum / count as f32).sqrt().mul_add(5.0, 0.0).clamp(0.0, 1.0)
        }
        #[cfg(target_os = "ios")]
        { 0.0 }
    }
    /// Recorded seconds so far, without stopping capture.
    pub fn seconds(&self) -> f64 {
        #[cfg(not(target_os = "ios"))]
        {
            let len = self.samples.try_lock().map(|samples| samples.len).unwrap_or(0);
            len as f64 / SAMPLE_RATE as f64
        }
        #[cfg(target_os = "ios")]
        { 0.0 }
    }
}

/// The recorder's samples as the WAV Core transcribes.
pub fn wav(rec: &Recorder) -> Vec<u8> {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        rec.processor.set_onaudioprocess(None);
        let _ = rec.source.disconnect();
        for track in rec.stream.get_tracks().iter() {
            if let Ok(track) = track.dyn_into::<web_sys::MediaStreamTrack>() { track.stop(); }
        }
        let _ = rec.context.close();
    }
    wav_snapshot(rec)
}

/// The recording so far as a WAV, leaving capture running for the next preview.
pub fn wav_snapshot(rec: &Recorder) -> Vec<u8> {
    #[cfg(not(target_os = "ios"))]
    {
        let (blocks, len) = rec.samples.lock().map(|samples| (samples.pcm.clone(), samples.len)).unwrap_or_default();
        pcm_wav(&blocks, len)
    }
    #[cfg(target_os = "ios")]
    { let _ = rec; pcm_wav(&[], 0) }
}

/// Encode the stored 16 kHz mono PCM16 without making an intermediate sample copy.
fn pcm_wav(pcm: &[std::sync::Arc<[i16]>], len: usize) -> Vec<u8> {
    let data_len = (len * 2) as u32;
    let mut out = Vec::with_capacity(44 + len * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&16_000u32.to_le_bytes());
    out.extend_from_slice(&32_000u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for block in pcm { for s in block.iter() { out.extend_from_slice(&s.to_le_bytes()); } }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    #[test]
    fn dropping_a_recorder_stops_the_device_and_frees_its_samples() {
        use std::sync::{Arc, Mutex};
        let samples = Arc::new(Mutex::new(CaptureSamples::new(48_000, None)));
        let weak = Arc::downgrade(&samples);
        let config = rune_media::AudioInputConfig::new(48_000, 1).on_samples(capture_sink(&samples));
        let (stream, feeder) = rune_media::AudioInputStream::open_synthetic(config).unwrap();
        let keep = stream.clone();
        let rec = Recorder { _mic: None, _stream: Some(stream), samples, started: 0.0 };
        feeder.push_sine(440.0, 0.5, 4_800);
        assert!(rec.samples.lock().unwrap().len > 0);
        drop(rec);
        assert!(weak.upgrade().is_none(), "samples must be freed with the recorder");
        assert!(!keep.is_running(), "the device must be stopped even though the stream lives on");
        assert_eq!(feeder.push_sine(440.0, 0.5, 4_800), 0);
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    #[test]
    fn a_callback_after_the_recorder_is_gone_retains_nothing() {
        let samples = std::sync::Arc::new(std::sync::Mutex::new(CaptureSamples::new(48_000, None)));
        let sink = capture_sink(&samples);
        let weak = std::sync::Arc::downgrade(&samples);
        drop(samples);
        sink(&[0.5; 4_800]);
        assert!(weak.upgrade().is_none());
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    #[test]
    fn capture_is_bounded_for_every_owner() {
        let mut capture = CaptureSamples::new(16_000, Some(MAX_SECONDS as usize * SAMPLE_RATE));
        assert_eq!(capture.limit, Some(57_600_000));
        let mut small = CaptureSamples::new(16_000, Some(1_000));
        for _ in 0..10 { small.push(&[0.1; 500]); }
        assert_eq!(small.len, 1_000);
        capture.push(&[0.1; 16]);
    }

    fn converted_wav(samples: &[f32], rate: u32) -> Vec<u8> {
        let mut capture = CaptureSamples::new(rate, None);
        capture.push(samples);
        pcm_wav(&capture.pcm, capture.len)
    }

    #[test]
    fn incremental_conversion_matches_previous_48khz_sine() {
        let input: Vec<f32> = (0..48_000).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.8).collect();
        let expected: Vec<i16> = input.iter().step_by(3).map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).collect();
        let mut capture = CaptureSamples::new(48_000, None);
        for chunk in input.chunks(137) { capture.push(chunk); }
        assert_eq!(capture.len, expected.len());
        assert!(capture.pcm.iter().flat_map(|block| block.iter()).zip(expected).all(|(a, b)| (i32::from(*a) - i32::from(b)).abs() <= 1));
    }

    #[test]
    fn capture_limit_truncates_at_exact_sample_count() {
        let mut capture = CaptureSamples::new(48_000, Some(5));
        capture.push(&[0.5; 60]);
        capture.push(&[0.5; 60]);
        assert_eq!(capture.len, 5);
    }

    #[test]
    fn fractional_rate_keeps_the_correct_duration_across_blocks() {
        let mut capture = CaptureSamples::new(44_100, None);
        for block in vec![0.25; 44_100].chunks(997) { capture.push(block); }
        assert_eq!(capture.len, 16_000);
    }

    #[test]
    fn a_wav_has_the_expected_header() {
        let bytes = converted_wav(&[0.0f32; 192], 48_000);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u16::from_le_bytes(bytes[22..24].try_into().unwrap()), 1);
        assert_eq!(bytes.len(), 44 + 64 * 2);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), (bytes.len() - 8) as u32);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 128);
        let one = converted_wav(&[0.5, -0.5], 16_000);
        assert_eq!(one[44..46], ((0.5f32 * i16::MAX as f32) as i16).to_le_bytes());
        assert_eq!(one[46..48], ((-0.5f32 * i16::MAX as f32) as i16).to_le_bytes());
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    #[test]
    fn a_wav_snapshot_leaves_capture_running() {
        let rec = Recorder::test_capture(&[0.5; 32], 16_000);
        assert!((rec.seconds() - 32.0 / 16_000.0).abs() < 1e-9);
        let first = wav_snapshot(&rec);
        assert_eq!(first, wav_snapshot(&rec));
        assert_eq!(first.len(), 44 + 32 * 2);
        rec.samples.lock().unwrap().push(&[0.25; 16]);
        let final_wav = wav(&rec);
        assert_eq!(final_wav.len(), 44 + 48 * 2);
        assert_eq!(&final_wav[44..first.len()], &first[44..]);
        assert_eq!(&final_wav[first.len()..first.len() + 2], &((0.25f32 * i16::MAX as f32) as i16).to_le_bytes());
    }

    #[test]
    fn a_pcm16_wav_decodes_to_samples() {
        let bytes = converted_wav(&[0.5, -0.5, 0.0, 0.25], 16_000);
        let (rate, channels, samples) = decode_wav(&bytes).unwrap();
        assert_eq!((rate, channels), (16_000, 1));
        assert_eq!(samples.len(), 4);
        assert!((samples[0] - 0.5).abs() < 0.001 && (samples[1] + 0.5).abs() < 0.001);
        assert!(decode_wav(b"not a wav").is_err());
    }

    #[test]
    fn a_capture_ticket_belongs_to_the_request_that_asked() {
        let mut voice = Voice::default();
        let dictation = voice.begin_capture(CaptureOwner::Dictation);
        assert!(voice.accepts(dictation));

        // The Manager asks while the dictation permission is still pending: the old answer is stale.
        let manager = voice.begin_capture(CaptureOwner::Manager);
        assert!(!voice.accepts(dictation));
        assert!(voice.accepts(manager));
        assert_eq!(manager.owner, CaptureOwner::Manager);

        // Cancelling the Manager's request makes its late permission answer stale too.
        voice.capture_pending = None;
        assert!(!voice.accepts(manager));
    }


    #[test]
    fn notification_events_follow_the_reference_cues() {
        assert_eq!(event_cue("permission.asked", true, false, false), Some(Cue::Input));
        assert_eq!(event_cue("question.asked", true, false, false), Some(Cue::Input));
        assert_eq!(event_cue("automation.notified", false, false, false), Some(Cue::Input));
        assert_eq!(event_cue("automation.notified", false, false, true), None);
        assert_eq!(event_cue("session.status", true, true, false), Some(Cue::Finished));
        assert_eq!(event_cue("session.status", true, false, false), None);
        assert_eq!(frequencies(Cue::Input), &[880.0, 1174.7]);
    }
}
