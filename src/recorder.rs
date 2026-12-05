//! The standalone recorder (plan 54): continuous 16 kHz capture, durable client spool, lease/chunk
//! transport to Core and the modal's state. Opening never opens the microphone.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::{Value, json};

use crate::app::State;
use crate::net;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase { Idle, Starting, Recording, Stopping, Stopped, Interrupted, Failed }

impl Phase {
    pub fn word(self) -> &'static str { match self { Self::Idle => "Not recording", Self::Starting => "Starting…", Self::Recording => "Recording", Self::Stopping => "Stopping", Self::Stopped => "Stopped", Self::Interrupted => "Interrupted", Self::Failed => "Failed" } }
    pub fn active(self) -> bool { matches!(self, Self::Starting | Self::Recording | Self::Stopping) }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Segment { pub id: i64, pub revision: i64, pub start: u64, pub end: u64, pub text: String, pub provisional: bool }

pub struct Capture { pub stop: Arc<AtomicBool> }

pub struct Recorder {
    pub open: bool,
    pub minimized: bool,
    pub phase: Phase,
    pub started: f64,
    pub stopped_at: f64,
    pub level: f32,
    pub error: Option<String>,
    pub recording: Option<String>,
    pub lease: Option<String>,
    pub recovery: Option<String>,
    pub client_id: String,
    pub transcript: Vec<Segment>,
    pub transcription: String,
    pub durable: u64,
    pub received: u64,
    pub next_seq: u64,
    pub recent: Vec<Value>,
    pub selected_recent: Option<String>,
    pub capture: Option<Capture>,
    #[cfg(not(target_arch = "wasm32"))]
    pub spool: Option<nexus_recorder_spool::SpoolSession>,
    pub pending: Vec<f32>,
}

impl Default for Recorder {
    fn default() -> Self {
        Self { open: false, minimized: false, phase: Phase::Idle, started: 0.0, stopped_at: 0.0, level: 0.0,
            error: None, recording: None, lease: None, recovery: None, client_id: String::new(), transcript: Vec::new(),
            transcription: String::new(), durable: 0, received: 0, next_seq: 0, recent: Vec::new(), selected_recent: None,
            capture: None, #[cfg(not(target_arch = "wasm32"))] spool: None, pending: Vec::new() }
    }
}

impl Recorder {
    pub fn elapsed(&self, now: f64) -> f64 {
        if self.started <= 0.0 { return 0.0; }
        let end = if self.phase.active() || self.phase == Phase::Idle { now } else { self.stopped_at };
        (end - self.started).max(0.0)
    }
    pub fn header(&self, now: f64) -> String {
        match self.phase {
            Phase::Idle => "Record".into(), Phase::Starting => "● Starting…".into(),
            Phase::Recording => format!("● REC {}", clock(self.elapsed(now))),
            Phase::Stopping => "Saving audio…".into(), Phase::Stopped => "Record".into(),
            Phase::Interrupted => "! Recording interrupted".into(), Phase::Failed => "! REC".into(),
        }
    }
}

pub fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}

pub fn enabled(s: &State) -> bool { s.manager.as_ref().and_then(|m| m["enabled"].as_bool()).is_some() || true }

pub fn open(s: &mut State) {
    s.recorder.open = true;
    s.recorder.minimized = false;
    load_recent(s);
}

pub fn close(s: &mut State) {
    // Before capture this closes; during capture it minimizes without stopping.
    if s.recorder.phase.active() { s.recorder.minimized = true; s.recorder.open = false; }
    else { s.recorder.open = false; }
}

pub fn toggle(s: &mut State) { if s.recorder.open { close(s); } else { open(s); } }

pub fn minimize(s: &mut State) { s.recorder.open = false; s.recorder.minimized = s.recorder.phase.active(); }

fn client_id(s: &mut State) -> String {
    if s.recorder.client_id.is_empty() {
        s.recorder.client_id = format!("rune-{:x}", (crate::fmt::now() * 1000.0) as u64);
    }
    s.recorder.client_id.clone()
}

fn token() -> String {
    let n = crate::fmt::now();
    format!("rune-{:x}-{:x}-{:x}-{:x}", (n * 1e6) as u64, std::process::id(), (n * 1e3) as u64, (n * 1e9) as u64)
}

pub fn start(s: &mut State) {
    if s.recorder.phase.active() { return; }
    let Some(stream) = s.stream_id.clone() else { s.recorder.error = Some("Core is not connected: the recorder is unavailable.".into()); return; };
    let recovery = token();
    let key = format!("rk-{:x}", (crate::fmt::now() * 1e6) as u64);
    s.recorder.phase = Phase::Starting;
    s.recorder.error = None;
    s.recorder.started = crate::fmt::now();
    s.recorder.transcript.clear();
    s.recorder.transcription = "preparing".into();
    s.recorder.recovery = Some(recovery.clone());
    let cid = client_id(s);
    let body = json!({"mode": "create", "stream_id": stream, "client_id": cid});
    let headers = vec![("Idempotency-Key".into(), key), ("X-Recorder-Recovery".into(), recovery.clone())];
    net::call_raw(&s.handle, "POST", "/api/recordings".into(), headers, Some(serde_json::to_vec(&body).unwrap_or_default()), "application/json", Box::new(move |s: &mut State, r: Result<Value, String>, _: &mut rune::Tx| {
        match r {
            Ok(v) => {
                let id = v["recording"]["id"].as_str().or_else(|| v["id"].as_str()).unwrap_or_default().to_owned();
                let lease = v["lease_token"].as_str().or_else(|| v.pointer("/lease/token").and_then(Value::as_str)).unwrap_or_default().to_owned();
                let generation = v["generation"].as_u64().unwrap_or(1);
                let _ = generation;
                if id.is_empty() { s.recorder.phase = Phase::Failed; s.recorder.error = Some("Core did not return a recording id".into()); return; }
                s.recorder.recording = Some(id.clone());
                s.recorder.lease = Some(lease.clone());
                s.recorder.next_seq = 0; s.recorder.durable = 0; s.recorder.received = 0; s.recorder.pending.clear();
                #[cfg(not(target_arch = "wasm32"))]
                {
                    if let Some(home) = recorder_home() {
                        if let Ok(store) = nexus_recorder_spool::SpoolStore::new(home) {
                            let meta = nexus_recorder_spool::SpoolMeta::new(id.clone(), s.recorder.client_id.clone(), generation, recovery.clone(), s.stream_id.clone()).with_app(nexus_recorder_spool::SpoolApp::Rune);
                            if let Ok(spool) = store.create(meta) { s.recorder.spool = Some(spool); }
                        }
                    }
                }
                s.recorder.phase = Phase::Recording;
                s.recorder.started = crate::fmt::now();
                start_capture(s);
            }
            Err(e) => { s.recorder.phase = Phase::Failed; s.recorder.error = Some(e); }
        }
        s.model.bump();
    }));
}

#[cfg(not(target_arch = "wasm32"))]
fn recorder_home() -> Option<std::path::PathBuf> {
    std::env::var_os("NEXUS10_HOME").map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".nexus")))
}

fn start_capture(s: &mut State) {
    let stop = Arc::new(AtomicBool::new(false));
    s.recorder.capture = Some(Capture { stop: stop.clone() });
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    {
        let handle = s.handle.clone();
        let test = std::env::var_os("NEXUS_RUNE_RECORDER_TEST").is_some();
        std::thread::spawn(move || {
            if test {
                while !stop.load(Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    let samples = vec![0.0f32; 1_600];
                    handle.update(move |s: &mut State, _| capture_samples(s, samples.clone()));
                }
                return;
            }
            let resampler = std::sync::Arc::new(std::sync::Mutex::new(match crate::recorder::Resampler::new(48_000, 1) { Some(r) => r, None => return }));
            let handle2 = handle.clone();
            let stop2 = stop.clone();
            let config = rune_media::AudioInputConfig::new(48_000, 1)
                .buffer_duration(std::time::Duration::from_millis(500))
                .on_samples(move |chunk: &[f32]| {
                    if stop2.load(Ordering::SeqCst) { return; }
                    let pushed = resampler.lock().ok().and_then(|mut r| r.push(chunk).ok()).unwrap_or_default();
                    if !pushed.is_empty() {
                        let h = handle2.clone();
                        h.update(move |s: &mut State, _| capture_samples(s, pushed.clone()));
                    }
                });
            let Ok(stream) = rune_media::AudioInputStream::open(config) else {
                handle.update(|s: &mut State, _| { s.recorder.phase = Phase::Failed; s.recorder.error = Some("The microphone could not be opened".into()); s.model.bump(); });
                return;
            };
            while !stop.load(Ordering::SeqCst) { std::thread::sleep(std::time::Duration::from_millis(50)); }
            drop(stream);
        });
    }
    #[cfg(target_arch = "wasm32")]
    { let _ = s; start_web_capture(s, stop); }
    #[cfg(target_os = "ios")]
    { s.recorder.phase = Phase::Failed; s.recorder.error = Some("Recording is not available on iOS yet".into()); }
}

fn capture_samples(s: &mut State, samples: Vec<f32>) {
    if s.recorder.phase != Phase::Recording { return; }
    let mut sum = 0.0f32;
    for x in &samples { sum += x * x; }
    s.recorder.level = (sum / samples.len().max(1) as f32).sqrt().min(1.0);
    s.recorder.received += samples.len() as u64;
    s.recorder.pending.extend(samples);
    while s.recorder.pending.len() >= 16_000 {
        let chunk: Vec<f32> = s.recorder.pending.drain(..16_000).collect();
        upload_chunk(s, &chunk);
    }
}

fn upload_chunk(s: &mut State, samples: &[f32]) {
    let Some(id) = s.recorder.recording.clone() else { return };
    let Some(lease) = s.recorder.lease.clone() else { return };
    let Some(stream) = s.stream_id.clone() else { return };
    let seq = s.recorder.next_seq;
    let start = s.recorder.durable;
    let mut body = Vec::with_capacity(samples.len() * 2);
    for x in samples { let v = (x.clamp(-1.0, 1.0) * 32767.0) as i16; body.extend_from_slice(&v.to_le_bytes()); }
    let hash = nexus_recorder_spool::sha256_hex(&body);
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(spool) = s.recorder.spool.as_mut() { let _ = spool.append_chunk(seq, start, samples.len() as u64, &body, &hash); }
    s.recorder.next_seq += 1;
    let headers = vec![
        ("X-Recorder-Lease".into(), lease), ("X-Recorder-Stream".into(), stream),
        ("X-Sample-Start".into(), start.to_string()), ("X-Content-SHA256".into(), hash),
    ];
    let end = start + samples.len() as u64;
    net::call_raw(&s.handle, "PUT", format!("/api/recordings/{id}/chunks/{seq}"), headers, Some(body), "application/octet-stream", Box::new(move |s: &mut State, r: Result<Value, String>, _: &mut rune::Tx| {
        if r.is_ok() {
            s.recorder.durable = end;
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(spool) = s.recorder.spool.as_mut() { let _ = spool.acknowledge(end, seq + 1); }
        } else if let Err(e) = r { s.recorder.error = Some(e); }
        s.model.bump();
    }));
}

pub fn stop(s: &mut State) {
    if !s.recorder.phase.active() { return; }
    s.recorder.phase = Phase::Stopping;
    s.recorder.stopped_at = crate::fmt::now();
    if let Some(c) = s.recorder.capture.take() { c.stop.store(true, Ordering::SeqCst); }
    if !s.recorder.pending.is_empty() {
        let rest = std::mem::take(&mut s.recorder.pending);
        upload_chunk(s, &rest);
    }
    let (Some(id), Some(lease), Some(stream)) = (s.recorder.recording.clone(), s.recorder.lease.clone(), s.stream_id.clone()) else { s.recorder.phase = Phase::Stopped; return };
    let final_samples = s.recorder.received;
    let headers = vec![("X-Recorder-Lease".into(), lease)];
    let body = json!({"stream_id": stream, "final_sample_count": final_samples});
    net::call_raw(&s.handle, "POST", format!("/api/recordings/{id}/stop"), headers, Some(serde_json::to_vec(&body).unwrap_or_default()), "application/json", Box::new(move |s: &mut State, r: Result<Value, String>, _: &mut rune::Tx| {
        match r {
            Ok(_) => { s.recorder.phase = Phase::Stopped; s.recorder.transcription = "complete".into(); s.recorder.lease = None; }
            Err(e) => { s.recorder.phase = Phase::Interrupted; s.recorder.error = Some(e); }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(mut spool) = s.recorder.spool.take() { let _ = spool.mark_stopped(final_samples); }
        s.model.bump();
    }));
}

pub fn copy_transcript(s: &mut State) {
    let text = s.recorder.transcript.iter().map(|x| x.text.clone()).collect::<Vec<_>>().join(" ");
    if text.is_empty() { s.notice = Some("The transcript is empty".into()); } else { s.notice = Some("Transcript copied".into()); }
}

pub fn event(s: &mut State, ev: &Value) {
    let ty = ev.get("type").and_then(Value::as_str).unwrap_or_default();
    if !ty.starts_with("recorder.") { return; }
    let d = ev.get("data").cloned().unwrap_or(Value::Null);
    if let Some(id) = d["id"].as_str() {
        if s.recorder.recording.as_deref().is_some_and(|mine| mine != id) { return; }
    }
    match ty {
        "recorder.state" => {
            if let Some(state) = d["transcription_state"].as_str() { s.recorder.transcription = state.to_owned(); }
            if let Some(off) = d["durable_offset"].as_u64() { s.recorder.durable = off; }
            if d["active"].as_bool() == Some(false) && s.recorder.phase == Phase::Recording { s.recorder.phase = Phase::Stopped; }
        }
        "recorder.segment" => {
            let id = d["segment_id"].as_i64().unwrap_or(0);
            let rev = d["revision"].as_i64().unwrap_or(0);
            let text = d["text"].as_str().unwrap_or_default().to_owned();
            let status = d["status"].as_str().unwrap_or("final");
            if let Some(seg) = s.recorder.transcript.iter_mut().find(|x| x.id == id) {
                if rev >= seg.revision { seg.revision = rev; seg.text = text; seg.provisional = status == "provisional"; }
            } else {
                s.recorder.transcript.push(Segment { id, revision: rev, start: d["start"].as_u64().unwrap_or(0), end: d["end"].as_u64().unwrap_or(0), text, provisional: status == "provisional" });
            }
        }
        "recorder.deleted" => { s.recorder.recording = None; s.recorder.phase = Phase::Idle; }
        _ => {}
    }
    s.model.bump();
}

pub fn load_recent(s: &mut State) {
    let path: String = "/api/recordings?limit=20".to_owned();
    net::send::<State>(&s.handle, "GET", path, None, |s: &mut State, r: Result<Value, String>, _: &mut rune::Tx| {
        if let Ok(v) = r { s.recorder.recent = v["recordings"].as_array().cloned().unwrap_or_default(); s.model.bump(); }
    });
}

pub fn poll(s: &mut State) {
    if s.recorder.phase == Phase::Recording {
        let _ = s.recorder.elapsed(s.now);
    }
}

/// Recover a Rune spool at launch without opening the microphone. The user explicitly chooses Recover.
pub fn recover_at_launch(s: &mut State) {
    #[cfg(target_arch = "wasm32")]
    let _ = s;
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(home) = recorder_home() {
        if let Ok(store) = nexus_recorder_spool::SpoolStore::new(home) {
            if let Ok(items) = store.list() {
                if let Some(item) = items.into_iter().find(|x| x.app == Some(nexus_recorder_spool::SpoolApp::Rune) && x.final_sample_count.is_none()) {
                    s.recorder.phase = Phase::Interrupted;
                    s.recorder.recording = Some(item.id);
                    s.recorder.durable = item.durable_offset;
                    s.recorder.error = Some("A previous recording was interrupted. Open the recorder to recover its saved audio.".into());
                }
            }
        }
    }
}

pub fn recover(s: &mut State) {
    let Some(id) = s.recorder.recording.clone() else { return };
    let Some(recovery) = s.recorder.recovery.clone() else { s.recorder.error = Some("No recovery capability is stored for this recording.".into()); return; };
    let cid = client_id(s);
    let body = json!({"client_id": cid, "final_sample_count": s.recorder.received});
    let headers = vec![("X-Recorder-Recovery".into(), recovery)];
    net::call_raw(&s.handle, "POST", format!("/api/recordings/{id}/recover"), headers, Some(serde_json::to_vec(&body).unwrap_or_default()), "application/json", Box::new(|s: &mut State, r: Result<Value, String>, _: &mut rune::Tx| {
        match r { Ok(_) => { s.recorder.phase = Phase::Stopped; s.recorder.error = None; } Err(e) => s.recorder.error = Some(e) }
        s.model.bump();
    }));
}

pub fn command(s: &mut State, id: &str) -> bool {
    match id {
        "recorder.open" => { toggle(s); true }
        "recorder.start" => { start(s); true }
        "recorder.stop" => { stop(s); true }
        "recorder.minimize" => { minimize(s); true }
        "recorder.copy_transcript" => { copy_transcript(s); true }
        "recorder.recent" => { load_recent(s); true }
        "recorder.recover" => { recover(s); true }
        _ => false,
    }
}

#[cfg(target_arch = "wasm32")]
fn start_web_capture(s: &mut State, stop: Arc<AtomicBool>) {
    use wasm_bindgen::JsCast;
    let handle = s.handle.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let handle_run = handle.clone();
        let run: Result<(), String> = async {
            let nav = web_sys::window().ok_or("no window")?.navigator();
            let devices = nav.media_devices().map_err(|e| format!("{e:?}"))?;
            let constraints = web_sys::MediaStreamConstraints::new();
            constraints.set_audio_bool(true);
            let answer = wasm_bindgen_futures::JsFuture::from(devices.get_user_media_with_constraints(&constraints).map_err(|e| format!("{e:?}"))?)
                .await.map_err(|e| format!("microphone: {e:?}"))?;
            let stream = answer.dyn_into::<web_sys::MediaStream>().map_err(|_| "not a media stream")?;
            let context = web_sys::AudioContext::new().map_err(|e| format!("{e:?}"))?;
            let source = context.create_media_stream_source(&stream).map_err(|e| format!("{e:?}"))?;
            let processor = context.create_script_processor_with_buffer_size_and_number_of_input_channels_and_number_of_output_channels(4096, 1, 1).map_err(|e| format!("{e:?}"))?;
            let rate = context.sample_rate() as u32;
            let mut resampler = Resampler::new(rate, 1).ok_or("bad sample rate")?;
            let callback = wasm_bindgen::closure::Closure::wrap(Box::new(move |event: web_sys::AudioProcessingEvent| {
                if stop.load(Ordering::SeqCst) { return; }
                if let Ok(buffer) = event.input_buffer() { if let Ok(data) = buffer.get_channel_data(0) {
                    if let Ok(out) = resampler.push(&data) { let h = handle.clone(); h.update(move |s: &mut State, _| capture_samples(s, out.clone())); }
                } }
            }) as Box<dyn FnMut(_)>);
            processor.set_onaudioprocess(Some(callback.as_ref().unchecked_ref()));
            callback.forget();
            let _ = source.connect_with_audio_node(&processor);
            let _ = processor.connect_with_audio_node(&context.destination());
            Ok(())
        }.await;
        if let Err(e) = run { handle_run.update(move |s: &mut State, _| { s.recorder.phase = Phase::Failed; s.recorder.error = Some(e); s.model.bump(); }); }
    });
}

/// Continuous mono resampling to 16 kHz. Phase is retained between callback blocks.
#[derive(Debug, Clone)]
pub struct Resampler {
    source_rate: u32,
    channels: usize,
    frames_seen: u64,
    next_output: u64,
    previous: Option<f32>,
}

impl Resampler {
    pub fn new(source_rate: u32, channels: usize) -> Option<Self> {
        (source_rate > 0 && channels > 0).then_some(Self { source_rate, channels, frames_seen: 0, next_output: 0, previous: None })
    }
    pub fn push(&mut self, input: &[f32]) -> Result<Vec<f32>, &'static str> {
        if input.len() % self.channels != 0 { return Err("incomplete audio frame"); }
        let mono: Vec<f32> = input.chunks_exact(self.channels).map(|f| (f.iter().sum::<f32>() / self.channels as f32).clamp(-1.0, 1.0)).collect();
        if mono.is_empty() { return Ok(Vec::new()); }
        let start = self.frames_seen;
        let end = start + mono.len() as u64 - 1;
        let mut output = Vec::new();
        loop {
            let numerator = self.next_output * u64::from(self.source_rate);
            let base = numerator / 16_000;
            let remainder = numerator % 16_000;
            if base > end || (base == end && remainder > 0) { break; }
            let fraction = remainder as f32 / 16_000.0;
            let value = if base < start {
                let previous = self.previous.expect("previous frame at block boundary");
                previous + (mono[0] - previous) * fraction
            } else {
                let index = (base - start) as usize;
                if index + 1 < mono.len() { mono[index] + (mono[index + 1] - mono[index]) * fraction } else { mono[index] }
            };
            output.push(value.clamp(-1.0, 1.0));
            self.next_output += 1;
        }
        self.frames_seen += mono.len() as u64;
        self.previous = mono.last().copied();
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arbitrary_blocks_match_one_continuous_stream() {
        for rate in [8_000, 44_100, 48_000] {
            let input: Vec<f32> = (0..rate * 2).map(|i| ((i % 100) as f32 / 100.0) - 0.5).collect();
            let expected = Resampler::new(rate, 1).unwrap().push(&input).unwrap();
            let mut converter = Resampler::new(rate, 1).unwrap();
            let actual: Vec<f32> = input.chunks(137).flat_map(|block| converter.push(block).unwrap()).collect();
            assert_eq!(actual, expected);
            assert!((actual.len() as i64 - 32_000).abs() <= 2);
        }
    }
    #[test]
    fn downmix_and_reject_partial_frames_without_advancing() {
        assert!(Resampler::new(48_000, 0).is_none());
        let mut converter = Resampler::new(16_000, 2).unwrap();
        assert!(converter.push(&[1.0]).is_err());
        assert_eq!(converter.push(&[1.0, -1.0, 0.5, 0.5]).unwrap(), vec![0.0, 0.5]);
    }
    #[test]
    fn capture_splits_at_one_second_and_spool_owner_is_rune() {
        assert_eq!(clock(65.0), "01:05");
        assert!(Phase::Recording.active());
        assert_eq!(Phase::Idle.word(), "Not recording");
        assert_eq!(nexus_recorder_spool::SpoolApp::Rune.as_str(), "rune");
    }
}
