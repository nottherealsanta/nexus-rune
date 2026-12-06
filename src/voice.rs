//! Dictation (`voice.dictate`): the microphone's samples become a 16 kHz mono PCM16 WAV, Core
//! transcribes it (`POST /api/voice/transcribe`), and the text lands in the composer.
//!
//! Native and web capture; while recording, partial transcripts preview the words in the composer.

use serde_json::{Value, json};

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

/// Voice model state (`GET /api/voice`) and the microphone while recording.
#[derive(Default)]
pub struct Voice {
    pub models: Option<Value>,
    /// An in-flight speech model download, shown under the composer instead of the activity rule.
    pub download: Option<Download>,
    /// Dictation's recording, installed by `start_capture` (native) or its permission answer (browser).
    pub recording: Option<Recorder>,
    /// A capture request waiting for the browser's permission answer.
    capture_pending: Option<CaptureTicket>,
    capture_seq: u64,
    /// Transcribing the last recording.
    pub busy: bool,
    pub push_to_talk: Option<String>,
    pub holding: bool,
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
pub enum Cue { Finished, Input, ManagerStart, LiveConnected }

fn frequencies(cue: Cue) -> &'static [f32] {
    match cue {
        Cue::Finished => &[660.0], Cue::Input => &[880.0, 1174.7],
        Cue::ManagerStart => &[523.3, 784.0], Cue::LiveConnected => &[659.3, 784.0, 1046.5],
    }
}

pub fn event_cue(ty: &str, has_session: bool, was_busy: bool, now_busy: bool, phone: bool) -> Option<Cue> {
    if has_session && matches!(ty, "permission.asked" | "question.asked") || ty == "automation.notified" && !phone {
        Some(Cue::Input)
    } else if was_busy && !now_busy { Some(Cue::Finished) } else { None }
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

/// Speak any `/api/voice/speak` body (`{session_id}` or a Manager sentence `{stream_id, text}`).
pub fn speak_request(s: &mut crate::app::State, body: Value) {
    if s.voice.speaking { s.notice = Some("An answer is already speaking".into()); return; }
    let bytes = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let sink = bytes.clone();
    s.voice.speaking = true;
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
                    (None, Err(e)) => { s.voice.speaking = false; s.notice = Some(format!("Speaking failed: {e}")); }
                    (Some(e), _) => { s.voice.speaking = false; s.notice = Some(format!("Speaking failed: {e}")); }
                }
            }
            crate::net::StreamMsg::Open => {}
        }));
}

pub fn stop_speaking(s: &mut crate::app::State) {
    s.voice.playback_gen += 1;
    s.voice.playback_cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    s.voice.speaking = false;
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
    let Ok(out) = rune_media::AudioOutput::open(spec) else { s.voice.speaking = false; s.notice = Some("No audio output".into()); return };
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
        if s.voice.playback_gen == token { s.voice.speaking = false; s.voice.playback = None; s.notice = None; }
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
    let Ok(ctx) = web_sys::AudioContext::new() else { s.voice.speaking = false; s.notice = Some("Web Audio is not available".into()); return };
    let _ = ctx.resume();
    let array = js_sys::Uint8Array::from(wav);
    let data = array.buffer();
    let Ok(promise) = ctx.decode_audio_data(&data) else { s.voice.speaking = false; s.notice = Some("Web Audio could not decode the answer".into()); return };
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
                handle.update(move |s: &mut crate::app::State, tx: &mut rune::Tx| { s.voice.speaking = true; s.notice = Some("Speaking…".into()); s.model.bump(); tx.instant(); });
                crate::net::after(&handle, duration + 0.5, move |s: &mut crate::app::State, _| {
                    if s.voice.playback_gen == token {
                        stop_web();
                        s.voice.speaking = false;
                        s.notice = None;
                    }
                });
            }
            Err(_) => { handle.update(|s: &mut crate::app::State, _| { s.voice.speaking = false; s.notice = Some("Web Audio could not decode the answer".into()); }); }
        }
    });
}

#[cfg(target_os = "ios")]
fn play_samples(s: &mut crate::app::State, _rate: u32, _channels: u16, _samples: Vec<f32>, _wav: &[u8], _token: u64) {
    s.voice.speaking = false;
    s.notice = Some("Audio playback is not available on iOS yet".into());
}

pub fn chord(ev: &rune::KeyEvent) -> Option<String> {
    let key = match &ev.key {
        rune::Key::Text(s) if s == " " => "space".to_owned(),
        rune::Key::Text(s) if s.chars().count() == 1 => s.to_lowercase(),
        rune::Key::Command(c) => c.to_lowercase().to_string(),
        rune::Key::Function(n) => format!("f{n}"),
        _ => return None,
    };
    let m = ev.mods;
    let mut parts = Vec::new();
    if m.ctrl { parts.push("ctrl"); }
    if m.alt { parts.push("alt"); }
    if m.shift { parts.push("shift"); }
    if m.cmd { parts.push("cmd"); }
    parts.push(&key);
    Some(parts.join("+"))
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub struct Recorder {
    /// The open device; `None` is the headless capture seam (a fixed synthetic recording).
    _stream: Option<rune_media::AudioInputStream>,
    samples: std::sync::Arc<std::sync::Mutex<Vec<f32>>>,
    rate: u32,
    pub started: f64,
}

#[cfg(target_arch = "wasm32")]
pub struct Recorder {
    context: web_sys::AudioContext,
    source: web_sys::MediaStreamAudioSourceNode,
    processor: web_sys::ScriptProcessorNode,
    stream: web_sys::MediaStream,
    samples: std::sync::Arc<std::sync::Mutex<Vec<f32>>>,
    rate: u32,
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

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub fn start() -> Result<Recorder, String> {
    use std::sync::{Arc, Mutex};
    if std::env::var_os("NEXUS_RUNE_DICTATION_TEST").is_some() { return Err("test microphone unavailable".into()); }
    if std::env::var_os("NEXUS_RUNE_MANAGER_TEST").is_some() {
        // Headless fake-Core runs have no device: a second of a quiet tone is enough to transcribe.
        let samples: Vec<f32> = (0..16_000).map(|i| (i as f32 / 16_000.0 * 220.0 * std::f32::consts::TAU).sin() * 0.1).collect();
        return Ok(Recorder { _stream: None, samples: Arc::new(Mutex::new(samples)), rate: 16_000, started: crate::fmt::now() });
    }
    let samples = Arc::new(Mutex::new(Vec::<f32>::new()));
    let sink = samples.clone();
    let config = rune_media::AudioInputConfig::new(48_000, 1)
        .buffer_duration(std::time::Duration::from_millis(500))
        .on_samples(move |chunk: &[f32]| { if let Ok(mut v) = sink.lock() { v.extend_from_slice(chunk); } });
    let stream = rune_media::AudioInputStream::open(config).map_err(|e| e.to_string())?;
    let rate = stream.sample_rate();
    Ok(Recorder { _stream: Some(stream), samples, rate, started: crate::fmt::now() })
}

/// Start dictation's capture. Native opens the microphone immediately; the browser asks for permission
/// first and installs the recorder when the user answers (`Ok(None)` means "pending").
pub fn start_capture(s: &mut crate::app::State) -> Result<Option<Recorder>, String> {
    let ticket = s.voice.begin_capture(CaptureOwner::Dictation);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let rec = start().map_err(|e| { if s.voice.accepts(ticket) { s.voice.capture_pending = None; } e })?;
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
    drop(take_capture(s, owner));
}

fn install_capture(s: &mut crate::app::State, ticket: CaptureTicket, rec: Recorder) -> bool {
    if !s.voice.accepts(ticket) { return false; }
    s.voice.capture_pending = None;
    match ticket.owner {
        CaptureOwner::Dictation => {
            let at = s.draft.anchor.min(s.draft.focus);
            crate::compose::dictation_started(s, at);
            s.voice.recording = Some(rec);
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
        CaptureOwner::Dictation => s.notice = Some(format!("Microphone: {error}")),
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
            let samples = std::sync::Arc::new(std::sync::Mutex::new(Vec::<f32>::new()));
            let sink = samples.clone();
            let callback = wasm_bindgen::closure::Closure::wrap(Box::new(move |event: web_sys::AudioProcessingEvent| {
                if let Ok(buffer) = event.input_buffer() {
                    if let Ok(data) = buffer.get_channel_data(0) {
                        if let Ok(mut all) = sink.lock() { all.extend_from_slice(&data); }
                    }
                }
            }) as Box<dyn FnMut(_)>);
            processor.set_onaudioprocess(Some(callback.as_ref().unchecked_ref()));
            callback.forget();
            let _ = source.connect_with_audio_node(&processor);
            let _ = processor.connect_with_audio_node(&context.destination());
            let rate = context.sample_rate() as u32;
            Ok(Recorder { context, source, processor, stream, samples, rate, started: crate::fmt::now() })
        }.await;
        handle.update(move |s: &mut crate::app::State, tx: &mut rune::Tx| {
            match run {
                Ok(rec) => {
                    if install_capture(s, ticket, rec) && ticket.owner == CaptureOwner::Dictation {
                        s.notice = Some("Listening… press the microphone again to insert the text.".into());
                    }
                }
                Err(e) => capture_failed(s, ticket, e),
            }
            s.model.bump();
            tx.instant();
        });
    });
}

impl Recorder {
    /// Recent microphone RMS without stopping capture or copying the recording.
    pub fn level(&self) -> f32 {
        #[cfg(not(target_os = "ios"))]
        {
            let Ok(samples) = self.samples.try_lock() else { return 0.0 };
            let tail = &samples[samples.len().saturating_sub(2048)..];
            if tail.is_empty() { return 0.0; }
            (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt().mul_add(5.0, 0.0).clamp(0.0, 1.0)
        }
        #[cfg(target_os = "ios")]
        { 0.0 }
    }
    /// Recorded seconds so far, without stopping capture.
    pub fn seconds(&self) -> f64 {
        #[cfg(not(target_os = "ios"))]
        {
            let len = self.samples.try_lock().map(|samples| samples.len()).unwrap_or(0);
            len as f64 / self.rate.max(1) as f64
        }
        #[cfg(target_os = "ios")]
        { 0.0 }
    }
    /// A copy of the samples and the device's rate; capture keeps running.
    fn snapshot(&self) -> (Vec<f32>, u32) {
        #[cfg(not(target_os = "ios"))]
        { (self.samples.try_lock().map(|v| v.clone()).unwrap_or_default(), self.rate) }
        #[cfg(target_os = "ios")]
        { (Vec::new(), 48_000) }
    }
    /// The recorded samples and the device's rate.
    pub fn take(&self) -> (Vec<f32>, u32) {
        #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
        { (self.samples.lock().map(|v| v.clone()).unwrap_or_default(), self.rate) }
        #[cfg(target_arch = "wasm32")]
        {
            use wasm_bindgen::JsCast;
            self.processor.set_onaudioprocess(None);
            let _ = self.source.disconnect();
            for track in self.stream.get_tracks().iter() {
                if let Ok(track) = track.dyn_into::<web_sys::MediaStreamTrack>() { track.stop(); }
            }
            let _ = self.context.close();
            (self.samples.lock().map(|v| v.clone()).unwrap_or_default(), self.rate)
        }
        #[cfg(target_os = "ios")]
        { (Vec::new(), 48_000) }
    }
}

/// The recorder's samples as the WAV Core transcribes.
pub fn wav(rec: &Recorder) -> Vec<u8> {
    let (samples, rate) = rec.take();
    wav_bytes(&samples, rate)
}

/// The recording so far as a WAV, leaving capture running for the next preview.
pub fn wav_snapshot(rec: &Recorder) -> Vec<u8> {
    let (samples, rate) = rec.snapshot();
    wav_bytes(&samples, rate)
}

/// 16 kHz mono PCM16 WAV from interleaved mono `f32` samples at `rate` (decimated to 16 kHz).
pub fn wav_bytes(samples: &[f32], rate: u32) -> Vec<u8> {
    let step = ((rate.max(16_000) as f64) / 16_000.0).round().max(1.0) as usize;
    let pcm: Vec<i16> = samples.iter().step_by(step).map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).collect();
    let data_len = (pcm.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + pcm.len() * 2);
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
    for s in pcm { out.extend_from_slice(&s.to_le_bytes()); }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wav_has_the_expected_header() {
        // 48 kHz in, four samples of silence out.
        let bytes = wav_bytes(&[0.0f32; 192], 48_000);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u16::from_le_bytes(bytes[22..24].try_into().unwrap()), 1);
        assert_eq!(bytes.len(), 44 + 64 * 2);
        let one = wav_bytes(&[0.5, -0.5], 16_000);
        assert_eq!(one[44..46], ((0.5f32 * i16::MAX as f32) as i16).to_le_bytes());
        assert_eq!(one[46..48], ((-0.5f32 * i16::MAX as f32) as i16).to_le_bytes());
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    #[test]
    fn a_wav_snapshot_leaves_capture_running() {
        let rec = Recorder {
            _stream: None,
            samples: std::sync::Arc::new(std::sync::Mutex::new(vec![0.5f32; 32])),
            rate: 16_000,
            started: 0.0,
        };
        assert!((rec.seconds() - 32.0 / 16_000.0).abs() < 1e-9);
        let first = wav_snapshot(&rec);
        assert_eq!(first, wav_snapshot(&rec));
        assert_eq!(first.len(), 44 + 32 * 2);
        assert_eq!(wav(&rec).len(), first.len());
    }

    #[test]
    fn a_pcm16_wav_decodes_to_samples() {
        let bytes = wav_bytes(&[0.5, -0.5, 0.0, 0.25], 16_000);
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
    fn shortcut_capture_names_the_key_and_modifiers() {
        let mut ev = rune::KeyEvent::from(rune::Key::Text(" ".into()));
        ev.mods.ctrl = true;
        assert_eq!(chord(&ev).as_deref(), Some("ctrl+space"));
        ev.key = rune::Key::Command('K');
        ev.mods.shift = true;
        assert_eq!(chord(&ev).as_deref(), Some("ctrl+shift+k"));
        ev.key = rune::Key::Escape;
        assert_eq!(chord(&ev), None);
    }

    #[test]
    fn notification_events_follow_the_reference_cues() {
        assert_eq!(event_cue("permission.asked", true, false, false, false), Some(Cue::Input));
        assert_eq!(event_cue("question.asked", true, false, false, false), Some(Cue::Input));
        assert_eq!(event_cue("automation.notified", false, false, false, false), Some(Cue::Input));
        assert_eq!(event_cue("automation.notified", false, false, false, true), None);
        assert_eq!(event_cue("session.status", true, true, false, false), Some(Cue::Finished));
        assert_eq!(event_cue("session.status", true, true, true, false), None);
        assert_eq!(frequencies(Cue::Input), &[880.0, 1174.7]);
    }
}
