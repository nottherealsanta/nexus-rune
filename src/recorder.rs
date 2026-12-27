//! The standalone recorder (plan 54): continuous 16 kHz capture, a durable client spool, the
//! lease/chunk/heartbeat/stop transport to Core, recovery and the modal's state.
//!
//! Opening the modal never opens the microphone. A recording is created first (persisting the
//! idempotency key and client recovery capability before the POST); capture starts only after Core
//! grants a lease and the durable spool exists. Every chunk is written to the spool before it is
//! uploaded, uploads are strictly sequential and retried with the same sequence/offset/hash, and the
//! lease is renewed every five seconds. A lost lease stops capture and keeps the spool recoverable.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};

use crate::app::State;
use crate::net;

#[cfg(any(test, target_arch = "wasm32"))]
#[path = "recorder_web_spool.rs"]
mod web_spool;
#[cfg(target_arch = "wasm32")]
use web_spool::SpoolStore as _;

pub const SAMPLE_RATE: u64 = 16_000;
pub const CHUNK_SAMPLES: u64 = SAMPLE_RATE;
pub const SPOOL_SAMPLES: u64 = SAMPLE_RATE * 30;
const HEARTBEAT_SECONDS: f64 = 5.0;
const STARVATION_SECONDS: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase { Idle, Starting, Recording, Stopping, Stopped, Interrupted, Failed }

impl Phase {
    pub fn word(self) -> &'static str {
        match self {
            Self::Idle => "Not recording",
            Self::Starting => "Starting…",
            Self::Recording => "Recording",
            Self::Stopping => "Stopping",
            Self::Stopped => "Stopped",
            Self::Interrupted => "Interrupted",
            Self::Failed => "Failed",
        }
    }
    pub fn active(self) -> bool { matches!(self, Self::Starting | Self::Recording | Self::Stopping) }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub id: i64,
    pub revision: i64,
    pub start: u64,
    pub end: Option<u64>,
    pub status: String,
    pub text: String,
    pub provisional: bool,
}

#[derive(Clone)]
struct Chunk {
    seq: u64,
    start: u64,
    samples: u64,
    bytes: Vec<u8>,
    sha256: String,
    attempts: u32,
    persisted: bool,
}

pub struct Capture { pub stop: Arc<AtomicBool> }

pub struct Recorder {
    // View and capture state.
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
    pub player: crate::recorder_player::RecorderPlayer,
    pub detail_transcript: Vec<Segment>,
    pub detail_peaks: Arc<[f32]>,
    pub detail_generation: u64,
    pub transcription: String,
    pub transcription_lag: u64,
    pub transcription_failed: u64,
    pub transcription_reason: Option<String>,
    pub durable: u64,
    pub received: u64,
    pub next_seq: u64,
    pub accepted: u64,
    pub final_samples: Option<u64>,
    pub holes: u64,
    pub missing: Option<u64>,
    pub recent: Vec<Value>,
    pub selected_recent: Option<String>,
    /// The last Core capture state seen for the shown recording (viewer states too).
    pub core_capture: Option<String>,
    pub core_active: bool,
    pub core_complete: bool,
    pub core_reason: Option<String>,
    /// Page, focus, Recent selection, follow/scroll and the quit confirmation.
    pub ui: crate::recorder_ui::UiState,
    pub confirm_delete: Option<String>,
    pub capture: Option<Capture>,
    #[cfg(not(target_arch = "wasm32"))]
    pub spool: Option<nexus_recorder_spool::SpoolSession>,
    /// Partial chunk not yet committed to the spool.
    pub pending: Vec<f32>,
    // Transport state.
    pub generation: u64,
    /// The event stream this capture is bound to; a reconnect rebinds before uploading again.
    stream: Option<String>,
    queue: VecDeque<Chunk>,
    in_flight: Option<u64>,
    retry_at: f64,
    heartbeat_at: f64,
    heartbeat_in_flight: bool,
    heartbeat_attempts: u32,
    last_audio_at: f64,
    stop_requested: bool,
    tail_flushed: bool,
    stop_in_flight: bool,
    stop_finished: bool,
    abandoned: bool,
    failed: bool,
    interrupted: bool,
    uploads_enabled: bool,
    pub rebind_needed: bool,
    pub recoverable: bool,
    pub remote_active: Option<String>,
    // Create intent and recovery.
    start_key: Option<String>,
    start_attempts: u32,
    #[cfg(not(target_arch = "wasm32"))]
    start_guard: Option<nexus_recorder_spool::PendingStartGuard>,
    pending_starts: VecDeque<String>,
    pending_start_in_flight: bool,
    pub recovering: bool,
    #[cfg(target_arch = "wasm32")]
    web_discovering: bool,
    #[cfg(target_arch = "wasm32")]
    web_busy: bool,
    #[cfg(target_arch = "wasm32")]
    web_has_loss: bool,
    recovery_planned: bool,
    recovery_in_flight: bool,
    recovery_actions: VecDeque<nexus_recorder_spool::RecoveryAction>,
}

impl Default for Recorder {
    fn default() -> Self {
        Self {
            open: false, minimized: false, phase: Phase::Idle, started: 0.0, stopped_at: 0.0, level: 0.0,
            error: None, recording: None, lease: None, recovery: None, client_id: String::new(),
            transcript: Vec::new(), player: Default::default(), detail_transcript: Vec::new(), detail_peaks: Arc::from([]), detail_generation: 0, transcription: String::new(), transcription_lag: 0,
            transcription_failed: 0, transcription_reason: None, durable: 0, received: 0, next_seq: 0,
            accepted: 0, final_samples: None, holes: 0, missing: None, recent: Vec::new(),
            selected_recent: None, core_capture: None, core_active: false, core_complete: false,
            core_reason: None, ui: Default::default(), confirm_delete: None, capture: None,
            #[cfg(not(target_arch = "wasm32"))] spool: None,
            pending: Vec::new(), generation: 0, stream: None, queue: VecDeque::new(), in_flight: None, retry_at: 0.0,
            heartbeat_at: 0.0, heartbeat_in_flight: false, heartbeat_attempts: 0, last_audio_at: 0.0,
            stop_requested: false, tail_flushed: false, stop_in_flight: false, stop_finished: false,
            abandoned: false, failed: false, interrupted: false, uploads_enabled: false,
            rebind_needed: false, recoverable: false, remote_active: None, start_key: None,
            start_attempts: 0,
            #[cfg(not(target_arch = "wasm32"))] start_guard: None,
            pending_starts: VecDeque::new(), pending_start_in_flight: false, recovering: false, recovery_planned: false,
            #[cfg(target_arch = "wasm32")] web_discovering: true,
            #[cfg(target_arch = "wasm32")] web_busy: false,
            #[cfg(target_arch = "wasm32")] web_has_loss: false,
            recovery_in_flight: false, recovery_actions: VecDeque::new(),
        }
    }
}

impl Recorder {
    pub fn elapsed(&self, now: f64) -> f64 {
        let samples = self.final_samples.unwrap_or(0).max(self.received);
        if samples > 0 { return samples as f64 / SAMPLE_RATE as f64; }
        if self.started <= 0.0 { return 0.0; }
        let end = if self.phase.active() { now } else { self.stopped_at };
        (end - self.started).max(0.0)
    }
    pub fn header(&self, now: f64) -> String {
        match self.phase {
            Phase::Idle => if self.remote_active.is_some() { "REC elsewhere".into() } else { "Record".into() },
            Phase::Starting => "● Starting…".into(),
            Phase::Recording => format!("● REC {}", clock(self.elapsed(now))),
            Phase::Stopping => "Saving audio…".into(),
            Phase::Stopped => if self.finishing() { "Finishing transcript".into() } else { "Record".into() },
            Phase::Interrupted => "! Recording interrupted".into(),
            Phase::Failed => "! REC".into(),
        }
    }
    pub fn finishing(&self) -> bool {
        self.phase == Phase::Stopped && matches!(self.transcription.as_str(), "preparing" | "catching_up")
    }
    pub fn pending_samples(&self) -> u64 { self.accepted.saturating_sub(self.durable) }
    pub fn capture_line(&self, now: f64) -> String {
        let t = clock(self.elapsed(now));
        match self.phase {
            Phase::Idle => if self.remote_active.is_some() {
                format!("Recording on another client · {t}. This client's microphone is off.")
            } else { "Not recording".into() },
            Phase::Starting => "Starting…".into(),
            Phase::Recording => format!("Recording · {t}"),
            Phase::Stopping => format!("Stopping · {t}"),
            Phase::Stopped => format!("Stopped · {t}"),
            Phase::Interrupted => {
                let reason = self.error.as_deref().unwrap_or("");
                if reason.is_empty() { format!("Interrupted at {t}") } else { format!("Interrupted at {t}: {reason}") }
            }
            Phase::Failed => format!("Failed: {}", self.error.as_deref().unwrap_or("")),
        }
    }
    pub fn audio_line(&self) -> String {
        if self.phase == Phase::Interrupted && self.recoverable {
            return format!("{}s not saved to Core", self.pending_samples() / SAMPLE_RATE);
        }
        if self.holes > 0 {
            return match self.missing {
                Some(missing) => format!("{} gaps · {}s missing", self.holes, missing / SAMPLE_RATE),
                None => format!("{} gaps · missing time unknown", self.holes),
            };
        }
        if self.phase == Phase::Stopped {
            if self.final_samples.is_some() && self.missing == Some(0) {
                return if self.finishing() { "Audio saved · Finishing transcript".into() } else { "Audio saved".into() };
            }
        }
        if matches!(self.phase, Phase::Recording | Phase::Stopping | Phase::Starting | Phase::Interrupted | Phase::Failed) {
            return format!("Saved to Core through {} · {}s pending", clock(self.durable as f64 / SAMPLE_RATE as f64), self.pending_samples() / SAMPLE_RATE);
        }
        "Audio saved".into()
    }
    pub fn transcript_status(&self) -> (Option<String>, Option<String>) {
        match self.transcription.as_str() {
            "preparing" => (Some("Preparing transcription…".into()), None),
            "live" => (Some("Live".into()), None),
            "catching_up" => (Some(format!("Catching up · {}s behind", self.transcription_lag / SAMPLE_RATE)), None),
            "complete" => (Some("Complete".into()), None),
            "unavailable" => (Some("Recording audio · Transcription unavailable".into()), self.transcription_reason.clone()),
            "failed" => (Some(format!("{} parts could not be transcribed", self.transcription_failed.max(1))), None),
            _ if self.phase.active() => (Some("Preparing transcription…".into()), None),
            _ => (Some("The transcript appears here as you speak.".into()), None),
        }
    }
}

pub fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    let hours = s / 3600;
    let minutes = (s % 3600) / 60;
    let rest = s % 60;
    if hours > 0 { format!("{hours}:{minutes:02}:{rest:02}") } else { format!("{minutes:02}:{rest:02}") }
}

pub fn enabled(_s: &State) -> bool { true }

pub fn open(s: &mut State) {
    s.recorder.open = true;
    s.recorder.minimized = false;
    s.recorder.ui.page = if s.recorder.phase.active() || s.recorder.remote_active.is_some() { crate::recorder_ui::Page::Recorder } else { crate::recorder_ui::Page::Recent };
    s.recorder.ui.selected_detail = None;
    s.recorder.ui.menu = None;
    s.recorder.ui.rename = None;
    s.recorder.ui.quit_prompt = false;
    #[cfg(target_arch = "wasm32")]
    if s.recorder.web_busy && !s.recorder.web_discovering { s.recorder.web_discovering = true; discover_web_spools(s); }
    load_recent(s);
    if s.recorder.recording.is_some() { refresh_state(s); load_transcript(s); }
}

pub fn close(s: &mut State) {
    s.recorder.player.stop();
    // Before capture this closes; during capture it minimizes without stopping.
    if matches!(s.recorder.phase, Phase::Interrupted | Phase::Failed) { s.recorder.ui.seen_interrupted = true; }
    s.recorder.ui.quit_prompt = false;
    if s.recorder.phase.active() { s.recorder.minimized = true; s.recorder.open = false; }
    else if s.recorder.confirm_delete.is_some() { s.recorder.confirm_delete = None; }
    else { s.recorder.open = false; }
}

pub fn toggle(s: &mut State) { if s.recorder.open { close(s); } else { open(s); } }

pub fn minimize(s: &mut State) {
    s.recorder.player.stop();
    if matches!(s.recorder.phase, Phase::Interrupted | Phase::Failed) { s.recorder.ui.seen_interrupted = true; }
    s.recorder.ui.quit_prompt = false;
    s.recorder.open = false;
    s.recorder.minimized = s.recorder.phase.active();
}

fn fill_random(bytes: &mut [u8]) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    { getrandom::fill(bytes).is_ok() }
    #[cfg(target_arch = "wasm32")]
    {
        let Some(crypto) = web_sys::window().and_then(|w| w.crypto().ok()) else { return false };
        crypto.get_random_values_with_u8_array(bytes).is_ok()
    }
}

pub(crate) fn client_id(s: &mut State) -> String {
    if s.recorder.client_id.is_empty() {
        let mut bytes = [0u8; 8];
        let _ = fill_random(&mut bytes);
        s.recorder.client_id = format!("rune-{}", hex(&bytes));
    }
    s.recorder.client_id.clone()
}

/// Report this client's ephemeral identity to Core. The recorder's create binds the capture to
/// this client label, and Core rejects a stream that never reported one (`stream_unbound`).
pub fn report_view(s: &mut State) {
    let Some(stream) = s.stream_id.clone() else { return };
    let cid = client_id(s);
    let project = s.project.clone();
    let session = s.model.selected().map(str::to_owned);
    let body = json!({"stream_id": stream, "client_id": cid, "project": project, "session": session, "panel": "timeline"});
    net::send::<State>(&s.handle, "POST", String::from("/api/client/view"), Some(body), |_s: &mut State, _r: Result<Value, String>, _: &mut rune::Tx| {});
}

fn token() -> String {
    let mut bytes = [0u8; 32];
    if !fill_random(&mut bytes) {
        // Never silently continue with a weak capability: the caller checks the marker.
        return String::new();
    }
    base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes)
}

fn hex(bytes: &[u8]) -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() }

fn key() -> String {
    let mut bytes = [0u8; 16];
    let _ = fill_random(&mut bytes);
    format!("rk-{}", hex(&bytes))
}

#[cfg(not(target_arch = "wasm32"))]
fn recorder_home() -> Option<std::path::PathBuf> {
    std::env::var_os("NEXUS10_HOME").map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".nexus")))
}

#[cfg(not(target_arch = "wasm32"))]
fn store() -> Option<nexus_recorder_spool::SpoolStore> {
    recorder_home().and_then(|home| nexus_recorder_spool::SpoolStore::new(home).ok())
}

fn state_object(v: &Value) -> &Value { v.get("recording").unwrap_or(v) }

fn int(v: &Value, key: &str) -> Option<u64> { v.get(key).and_then(Value::as_u64) }

// --------------------------------------------------------------------------------------------- start

pub fn start(s: &mut State) {
    s.recorder.player.stop();
    s.recorder.ui.selected_detail = None;
    if s.recorder.phase.active() { return; }
    #[cfg(target_arch = "wasm32")]
    if s.recorder.web_discovering { s.recorder.error = Some("Checking for interrupted recordings…".into()); return; }
    #[cfg(target_arch = "wasm32")]
    if s.recorder.web_busy { s.recorder.error = Some("Recording in another tab.".into()); return; }
    if !s.recorder.queue.is_empty() || s.recorder.recoverable {
        s.recorder.error = Some("Recover the interrupted recording before starting a new one.".into());
        return;
    }
    if s.recorder.recovering || s.recorder.pending_start_in_flight || !s.recorder.pending_starts.is_empty() {
        s.recorder.error = Some("Finishing recovery before starting a new recording.".into());
        return;
    }
    let Some(stream) = s.stream_id.clone() else {
        s.recorder.error = Some("Core is not connected: the recorder is unavailable.".into());
        return;
    };
    let recovery = token();
    if recovery.is_empty() {
        s.recorder.error = Some("The OS random source is unavailable; refusing to start a recording.".into());
        return;
    }
    let key = key();
    let cid = client_id(s);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Some(store) = store() else {
            s.recorder.error = Some("The recorder storage is unavailable.".into());
            return;
        };
        match store.begin_pending_start_as(nexus_recorder_spool::SpoolApp::Rune, &key, nexus_recorder_spool::Secret::new(recovery.clone()), &cid, None) {
            Ok(guard) => s.recorder.start_guard = Some(guard),
            Err(e) => {
                s.recorder.error = Some(format!("Could not persist the recorder start: {e}"));
                return;
            }
        }
    }
    s.recorder.generation += 1;
    s.recorder.phase = Phase::Starting;
    s.recorder.error = None;
    s.recorder.started = crate::fmt::now();
    s.recorder.stopped_at = 0.0;
    s.recorder.transcript.clear();
    s.recorder.transcription = "preparing".into();
    s.recorder.transcription_lag = 0;
    s.recorder.transcription_failed = 0;
    s.recorder.transcription_reason = None;
    s.recorder.recovery = Some(recovery);
    s.recorder.start_key = Some(key);
    s.recorder.start_attempts = 0;
    s.recorder.recording = None;
    s.recorder.lease = None;
    s.recorder.durable = 0;
    s.recorder.received = 0;
    s.recorder.accepted = 0;
    s.recorder.next_seq = 0;
    s.recorder.final_samples = None;
    s.recorder.holes = 0;
    s.recorder.missing = None;
    s.recorder.queue.clear();
    s.recorder.in_flight = None;
    s.recorder.pending.clear();
    s.recorder.retry_at = 0.0;
    s.recorder.heartbeat_at = 0.0;
    s.recorder.heartbeat_in_flight = false;
    s.recorder.heartbeat_attempts = 0;
    s.recorder.last_audio_at = s.now;
    s.recorder.stop_requested = false;
    s.recorder.tail_flushed = false;
    s.recorder.stop_in_flight = false;
    s.recorder.stop_finished = false;
    s.recorder.abandoned = false;
    s.recorder.failed = false;
    s.recorder.interrupted = false;
    s.recorder.uploads_enabled = false;
    s.recorder.rebind_needed = false;
    s.recorder.recoverable = false;
    s.recorder.remote_active = None;
    s.recorder.core_capture = Some("starting".into());
    s.recorder.core_active = true;
    s.recorder.core_complete = false;
    s.recorder.core_reason = None;
    s.recorder.selected_recent = None;
    s.recorder.ui.page = crate::recorder_ui::Page::Recorder;
    s.recorder.ui.seen_interrupted = false;
    s.recorder.ui.follow = true;
    s.recorder.ui.focus = String::new();
    s.recorder.stream = Some(stream);
    report_view(s);
    #[cfg(not(target_arch = "wasm32"))]
    send_create(s);
    #[cfg(target_arch = "wasm32")]
    persist_web_start(s, cid);
}

#[cfg(target_arch = "wasm32")]
fn persist_web_start(s: &mut State, cid: String) {
    let key = s.recorder.start_key.clone().unwrap_or_default();
    let record = web_spool::PendingStart { key: key.clone(), recovery: s.recorder.recovery.clone().unwrap_or_default(), client_id: cid,
        title: None, created_at: js_sys::Date::now() as u64, state: "creating".into(), recording_id: None };
    let generation = s.recorder.generation;
    let handle = s.handle.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let lock = format!("nexus-rec-start:{key}");
        let result = async {
            if !web_spool::lock(&lock).await.map_err(|e| format!("{e:?}"))? { return Err("Recording start is owned by another tab.".to_owned()); }
            web_spool::IndexedDbStore.put_start(&record).await
        }.await;
        if result.is_err() { web_spool::unlock(&lock); }
        handle.update(move |s: &mut State, _| {
            if s.recorder.generation != generation { return; }
            match &result {
                Ok(()) => send_create(s),
                Err(e) => { s.recorder.phase = Phase::Failed; s.recorder.error = Some(format!("Could not persist the recorder start: {e}")); }
            }
            s.model.bump();
        });
    });
}

fn send_create(s: &mut State) {
    let (Some(key), Some(recovery)) = (s.recorder.start_key.clone(), s.recorder.recovery.clone()) else { return };
    let Some(stream) = s.stream_id.clone() else { return };
    let cid = client_id(s);
    let generation = s.recorder.generation;
    let body = json!({"mode": "create", "stream_id": stream, "client_id": cid});
    let headers = vec![("Idempotency-Key".into(), key), ("X-Recorder-Recovery".into(), recovery)];
    net::call_raw_detailed(&s.handle, "POST", "/api/recordings".into(), headers,
        Some(serde_json::to_vec(&body).unwrap_or_default()), "application/json",
        Box::new(move |s: &mut State, r: Result<Value, net::ApiError>, _: &mut rune::Tx| {
            if s.recorder.generation != generation || s.recorder.phase != Phase::Starting { return; }
            match r {
                Ok(v) => on_created(s, &v),
                Err(e) => {
                    let transient = e.status.is_none() || e.status.is_some_and(|c| c >= 500 || c == 408 || c == 425 || c == 429);
                    if transient && s.recorder.start_attempts < 3 {
                        s.recorder.start_attempts += 1;
                        s.recorder.retry_at = s.now + retry_delay(s.recorder.start_attempts);
                        s.recorder.error = Some(format!("Starting the recording: {}", e.message));
                    } else {
                        #[cfg(target_arch = "wasm32")]
                        if let Some(key) = s.recorder.start_key.clone() { s.recorder.pending_starts.push_back(key); }
                        finish_start_intent(s);
                        s.recorder.phase = Phase::Failed;
                        s.recorder.error = Some(if e.code.as_deref() == Some("recorder_busy") {
                            crate::commands::ui_text("recorder.busy.other_client", &[])
                        } else { e.message });
                    }
                }
            }
            s.model.bump();
        }));
}

fn on_created(s: &mut State, v: &Value) {
    let state = state_object(v);
    let id = state.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
    if id.is_empty() {
        #[cfg(target_arch = "wasm32")]
        if let Some(key) = s.recorder.start_key.clone() { s.recorder.pending_starts.push_back(key); }
        finish_start_intent(s);
        s.recorder.phase = Phase::Failed;
        s.recorder.error = Some("Core did not return a recording id".into());
        return;
    }
    let lease = v.get("lease_token").and_then(Value::as_str)
        .or_else(|| v.get("lease").and_then(Value::as_str))
        .or_else(|| state.get("lease_token").and_then(Value::as_str))
        .unwrap_or_default().to_owned();
    let generation = state.get("generation").and_then(Value::as_u64).unwrap_or(1);
    #[cfg(target_arch = "wasm32")]
    let _ = generation;
    let durable = int(state, "durable_offset").unwrap_or(0);
    let chunks = int(state, "chunks").unwrap_or(0);
    let sealed = state.get("sealed").and_then(Value::as_bool).unwrap_or(false)
        || state.get("complete").and_then(Value::as_bool).unwrap_or(false);
    s.recorder.recording = Some(id.clone());
    s.recorder.lease = if lease.is_empty() { None } else { Some(lease) };
    s.recorder.durable = durable;
    s.recorder.accepted = durable;
    s.recorder.received = durable;
    s.recorder.next_seq = chunks;
    s.recorder.final_samples = int(state, "final_sample_count");
    s.recorder.holes = int(state, "holes").unwrap_or(0);
    s.recorder.missing = int(state, "missing_samples");
    s.recorder.core_capture = Some(state.get("capture_state").and_then(Value::as_str).unwrap_or("recording").to_owned());
    s.recorder.core_active = !sealed;
    s.recorder.core_complete = sealed;
    if let Some(r) = state.get("reason").and_then(Value::as_str) { s.recorder.core_reason = Some(r.to_owned()); }
    if let Some(t) = state.get("transcription_state").and_then(Value::as_str) { s.recorder.transcription = t.to_owned(); }
    if let Some(free) = v.get("free_seconds").and_then(Value::as_f64).filter(|f| *f < 600.0) {
        s.notice = Some(crate::commands::ui_text("recorder.low_disk", &[("t", crate::recorder_ui::format_elapsed((free.max(0.0) as u64) * SAMPLE_RATE))]));
    }
    #[cfg(target_arch = "wasm32")]
    { persist_web_recovery(s, generation, sealed); return; }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(store) = store() {
            let meta = nexus_recorder_spool::SpoolMeta::new(id.clone(), client_id(s), generation,
                s.recorder.recovery.clone().unwrap_or_default(), s.stream_id.clone())
                .with_app(nexus_recorder_spool::SpoolApp::Rune);
            match store.create(meta) {
                Ok(spool) => s.recorder.spool = Some(spool),
                Err(e) => {
                    // The recovery capability is persisted in the pending start; stop the lease so
                    // the stranded recording has no active microphone and can be sealed later.
                    s.recorder.error = Some(format!("Could not create the durable recorder spool: {e}"));
                    s.recorder.phase = Phase::Failed;
                    return;
                }
            }
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    finish_created(s, sealed);
}

fn finish_created(s: &mut State, sealed: bool) {
    finish_start_intent(s);
    s.recorder.error = None;
    if s.recorder.lease.is_none() || sealed {
        // An idempotent replay with no live lease; only recovery is possible. Never open the mic.
        s.recorder.phase = Phase::Interrupted;
        s.recorder.recoverable = true;
        s.recorder.uploads_enabled = false;
        s.recorder.core_active = false;
        s.recorder.core_capture = Some("interrupted".into());
        s.recorder.ui.seen_interrupted = false;
        s.recorder.error = Some("The recording has no active lease; recover its saved audio.".into());
        return;
    }
    if s.recorder.stop_requested {
        s.recorder.phase = Phase::Stopping;
        s.recorder.tail_flushed = true;
        s.recorder.uploads_enabled = true;
        s.recorder.core_capture = Some("stopping".into());
        maybe_stop(s);
        return;
    }
    s.recorder.phase = Phase::Recording;
    s.recorder.core_capture = Some("recording".into());
    s.recorder.core_active = true;
    s.recorder.uploads_enabled = true;
    s.recorder.heartbeat_at = s.now + HEARTBEAT_SECONDS;
    s.recorder.last_audio_at = s.now;
    start_capture(s);
}

#[cfg(target_arch = "wasm32")]
fn persist_web_recovery(s: &mut State, generation: u64, sealed: bool) {
    let id = s.recorder.recording.clone().unwrap_or_default();
    let key = s.recorder.start_key.clone().unwrap_or_default();
    let record = web_spool::Recovery { recording: id.clone(), generation: Some(generation), client_id: client_id(s),
        recovery_token: s.recorder.recovery.clone().unwrap_or_default(), final_sample_count: None, extra: Default::default() };
    let current = s.recorder.generation;
    let handle = s.handle.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let lock = format!("nexus-rec-spool:{id}");
        let result = async {
            if !web_spool::lock(&lock).await.map_err(|e| format!("{e:?}"))? { return Err("Recording in another tab.".to_owned()); }
            web_spool::IndexedDbStore.put_recovery(&record).await?;
            web_spool::IndexedDbStore.delete_start(&key).await?;
            Ok::<(), String>(())
        }.await;
        web_spool::unlock(&format!("nexus-rec-start:{key}"));
        if result.is_err() { web_spool::unlock(&lock); }
        handle.update(move |s: &mut State, _| {
            if s.recorder.generation != current { return; }
            match &result {
                Ok(()) => finish_created(s, sealed),
                Err(e) => {
                    s.recorder.pending_starts.push_back(key.clone());
                    s.recorder.start_key = None;
                    s.recorder.recording = None;
                    s.recorder.phase = Phase::Failed;
                    s.recorder.error = Some(format!("Could not create the recorder spool: {e}"));
                }
            }
            s.model.bump();
        });
    });
}

fn finish_start_intent(s: &mut State) {
    #[cfg(target_arch = "wasm32")]
    if let Some(key) = s.recorder.start_key.as_deref() { web_spool::unlock(&format!("nexus-rec-start:{key}")); }
    s.recorder.start_key = None;
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(guard) = s.recorder.start_guard.take() { let _ = guard.finish(); }
}

// ------------------------------------------------------------------------------------------- capture

fn start_capture(s: &mut State) {
    let stop = Arc::new(AtomicBool::new(false));
    s.recorder.capture = Some(Capture { stop: stop.clone() });
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    {
        let handle = s.handle.clone();
        let test = std::env::var_os("NEXUS_RUNE_RECORDER_TEST").is_some();
        let synth: Option<u64> = std::env::var("NEXUS_RUNE_RECORDER_SYNTH_SECONDS").ok().and_then(|v| v.parse().ok());
        std::thread::spawn(move || {
            if test || synth.is_some() {
                let mut index = 0u64;
                while !stop.load(Ordering::SeqCst) {
                    let fast = synth.is_some();
                    std::thread::sleep(std::time::Duration::from_millis(if fast { 200 } else { 100 }));
                    let count = if fast { 16_000usize } else { 1_600usize };
                    let mut samples = Vec::with_capacity(count);
                    for _ in 0..count {
                        samples.push((index as f32 / SAMPLE_RATE as f32 * 440.0 * std::f32::consts::TAU).sin() * 0.25);
                        index += 1;
                    }
                    let h = handle.clone();
                    h.update(move |s: &mut State, _| capture_samples(s, samples.clone()));
                }
                return;
            }
            let resampler = Arc::new(std::sync::Mutex::new(match Resampler::new(48_000, 1) { Some(r) => r, None => return }));
            let mic = match crate::mic::acquire(crate::mic::MicOwner::Recorder) {
                Ok(guard) => guard,
                Err(e) => {
                    handle.update(move |s: &mut State, _| {
                        s.recorder.error = Some(e);
                        interrupt(s);
                        s.model.bump();
                    });
                    return;
                }
            };
            let handle2 = handle.clone();
            let stop2 = stop.clone();
            let config = rune_media_av::AudioInputConfig::new(48_000, 1)
                .buffer_duration(std::time::Duration::from_millis(500))
                .on_samples(move |chunk: &[f32]| {
                    if stop2.load(Ordering::SeqCst) { return; }
                    let pushed = resampler.lock().ok().and_then(|mut r| r.push(chunk).ok()).unwrap_or_default();
                    if !pushed.is_empty() {
                        let h = handle2.clone();
                        h.update(move |s: &mut State, _| capture_samples(s, pushed.clone()));
                    }
                });
            let Ok(stream) = rune_media_av::AudioInputStream::open(config) else {
                handle.update(|s: &mut State, _| {
                    s.recorder.error = Some("The microphone could not be opened".into());
                    interrupt(s);
                    s.model.bump();
                });
                return;
            };
            while !stop.load(Ordering::SeqCst) { std::thread::sleep(std::time::Duration::from_millis(50)); }
            drop(stream);
            drop(mic);
        });
    }
    #[cfg(target_arch = "wasm32")]
    { let _ = s; start_web_capture(s, stop); }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    { let _ = s; s.recorder.error = Some("Recording is not available on this device yet".into()); s.recorder.phase = Phase::Failed; }
}

fn capture_samples(s: &mut State, samples: Vec<f32>) {
    if !(s.recorder.phase == Phase::Recording || (s.recorder.phase == Phase::Stopping && !s.recorder.tail_flushed)) { return; }
    if samples.is_empty() { return; }
    let mut sum = 0.0f32;
    for x in &samples { sum += x * x; }
    if let Some(c) = &s.recorder.capture { let _ = c; }
    s.recorder.level = (sum / samples.len() as f32).sqrt().min(1.0);
    s.recorder.received += samples.len() as u64;
    s.recorder.last_audio_at = s.now;
    s.recorder.pending.extend(samples);
    while s.recorder.pending.len() >= CHUNK_SAMPLES as usize {
        let chunk: Vec<f32> = s.recorder.pending.drain(..CHUNK_SAMPLES as usize).collect();
        if !form_chunk(s, &chunk) { return; }
    }
    maybe_upload(s);
}

/// Encode mono f32 samples as little-endian PCM16, matching NSH's rounding.
pub fn pcm16(samples: &[f32]) -> Vec<u8> {
    let mut body = Vec::with_capacity(samples.len() * 2);
    for &x in samples {
        let v = if !x.is_finite() { 0.0 } else { x.clamp(-1.0, 1.0) };
        let pcm = if v < 0.0 { (v * 32768.0).round() as i16 } else { (v * 32767.0).round() as i16 };
        body.extend_from_slice(&pcm.to_le_bytes());
    }
    body
}

fn form_chunk(s: &mut State, samples: &[f32]) -> bool {
    let start = s.recorder.accepted;
    let bytes = pcm16(samples);
    let sha256 = nexus_recorder_spool::sha256_hex(&bytes);
    let seq = s.recorder.next_seq;
    #[cfg(not(target_arch = "wasm32"))]
    {
        let err = match s.recorder.spool.as_mut() {
            Some(spool) => spool.append_chunk(seq, start, samples.len() as u64, &bytes, &sha256).err(),
            None => Some(nexus_recorder_spool::SpoolError::InvalidMeta("no spool".into())),
        };
        if let Some(e) = err {
            match e {
                nexus_recorder_spool::SpoolError::SpoolFull { .. } => {
                    s.recorder.error = Some("The pending recorder spool is full; capture stopped.".into());
                    interrupt(s);
                }
                other => {
                    s.recorder.error = Some(format!("The recorder spool failed: {other}"));
                    fail(s);
                }
            }
            return false;
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let pending = s.recorder.accepted.saturating_sub(s.recorder.durable) + samples.len() as u64;
        if pending > SPOOL_SAMPLES {
            s.recorder.error = Some("The pending recorder spool is full; capture stopped.".into());
            interrupt(s);
            return false;
        }
    }
    let chunk = Chunk { seq, start, samples: samples.len() as u64, bytes, sha256, attempts: 0, persisted: !cfg!(target_arch = "wasm32") };
    #[cfg(target_arch = "wasm32")]
    persist_web_chunk(s, &chunk);
    s.recorder.queue.push_back(chunk);
    s.recorder.accepted = start + samples.len() as u64;
    s.recorder.next_seq += 1;
    true
}

#[cfg(target_arch = "wasm32")]
fn persist_web_chunk(s: &mut State, chunk: &Chunk) {
    let Some(id) = s.recorder.recording.clone() else { return };
    let record = web_spool::StoredChunk { recording: id, seq: chunk.seq, start: chunk.start, samples: chunk.samples,
        bytes: chunk.bytes.clone(), sha256: chunk.sha256.clone() };
    let seq = chunk.seq;
    let generation = s.recorder.generation;
    let handle = s.handle.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let result = web_spool::IndexedDbStore.put_chunk(&record).await;
        handle.update(move |s: &mut State, _| {
            if s.recorder.generation != generation { return; }
            match &result {
                Ok(()) => {
                    if let Some(chunk) = s.recorder.queue.iter_mut().find(|c| c.seq == seq) { chunk.persisted = true; }
                    maybe_upload(s);
                }
                Err(e) => { s.recorder.error = Some(format!("The recorder spool failed: {e}")); fail(s); }
            }
            s.model.bump();
        });
    });
}

fn maybe_upload(s: &mut State) {
    if !s.recorder.uploads_enabled || s.recorder.abandoned || s.recorder.stop_finished
        || s.recorder.rebind_needed || s.recorder.in_flight.is_some() || s.now < s.recorder.retry_at {
        return;
    }
    if !matches!(s.recorder.phase, Phase::Recording | Phase::Stopping | Phase::Interrupted | Phase::Failed) { return; }
    let (Some(id), Some(lease), Some(stream)) = (s.recorder.recording.clone(), s.recorder.lease.clone(), s.recorder.stream.clone()) else { return };
    let Some(chunk) = s.recorder.queue.front().cloned() else { return };
    if !chunk.persisted { return; }
    let generation = s.recorder.generation;
    s.recorder.in_flight = Some(chunk.seq);
    let end = chunk.start + chunk.samples;
    let headers = vec![
        ("X-Recorder-Lease".into(), lease), ("X-Recorder-Stream".into(), stream),
        ("X-Sample-Start".into(), chunk.start.to_string()), ("X-Content-SHA256".into(), chunk.sha256.clone()),
    ];
    let seq = chunk.seq;
    net::call_raw_detailed(&s.handle, "PUT", format!("/api/recordings/{id}/chunks/{seq}"), headers,
        Some(chunk.bytes), "application/octet-stream",
        Box::new(move |s: &mut State, r: Result<Value, net::ApiError>, _: &mut rune::Tx| {
            if s.recorder.generation != generation { return; }
            s.recorder.in_flight = None;
            match r {
                Ok(v) => {
                    let durable = v.pointer("/chunk/durable_offset").and_then(Value::as_u64)
                        .or_else(|| v.pointer("/recording/durable_offset").and_then(Value::as_u64))
                        .or_else(|| int(&v, "durable_offset")).unwrap_or(end);
                    let next = v.pointer("/chunk/next_sequence").and_then(Value::as_u64).unwrap_or(seq + 1);
                    #[cfg(target_arch = "wasm32")]
                    {
                        let id = id.clone();
                        wasm_bindgen_futures::spawn_local(async move { let _ = web_spool::IndexedDbStore.delete_chunk(&id, seq).await; });
                        let _ = next;
                    }
                    s.recorder.durable = s.recorder.durable.max(durable);
                    if let Some(front) = s.recorder.queue.front() {
                        if front.seq == seq { s.recorder.queue.pop_front(); }
                    }
                    while s.recorder.queue.front().is_some_and(|c| c.start + c.samples <= s.recorder.durable) {
                        s.recorder.queue.pop_front();
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(spool) = s.recorder.spool.as_mut() { let _ = spool.acknowledge(s.recorder.durable, next); }
                    s.recorder.retry_at = s.now;
                    if s.recorder.error.as_deref().is_some_and(|e| e.starts_with("Upload")) { s.recorder.error = None; }
                }
                Err(e) => on_transport_error(s, e, ErrorSite::Upload),
            }
            s.model.bump();
        }));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ErrorSite { Upload, Heartbeat, Stop, Rebind }

fn on_transport_error(s: &mut State, e: net::ApiError, site: ErrorSite) {
    let code = e.code.as_deref().unwrap_or_default();
    if matches!(code, "lease_expired" | "invalid_lease" | "not_owner" | "not_active" | "recording_not_found") {
        s.recorder.error = Some("The recorder lost its connection to Core.".into());
        abandon(s);
        return;
    }
    if code == "stream_detached" {
        s.recorder.rebind_needed = true;
        s.recorder.error = Some("Reconnecting the recorder to Core…".into());
        return;
    }
    if matches!(code, "recording_sealed" | "final_count_conflict") {
        let durable = e.message.parse::<u64>().ok();
        let _ = durable;
        s.recorder.stop_finished = true;
        s.recorder.tail_flushed = true;
        s.recorder.uploads_enabled = false;
        s.recorder.phase = if s.recorder.interrupted { Phase::Interrupted } else { Phase::Stopped };
        s.recorder.lease = None;
        s.recorder.final_samples = Some(s.recorder.final_samples.unwrap_or(s.recorder.durable));
        return;
    }
    let transient = e.status.is_none() || e.status.is_some_and(|c| c >= 500 || c == 408 || c == 425 || c == 429);
    if transient {
        match site {
            ErrorSite::Upload => {
                if let Some(front) = s.recorder.queue.front_mut() { front.attempts = front.attempts.saturating_add(1); }
                let attempt = s.recorder.queue.front().map(|c| c.attempts).unwrap_or(1);
                s.recorder.retry_at = s.now + retry_delay(attempt);
                s.recorder.error = Some(format!("Upload retry: {}", e.message));
            }
            ErrorSite::Heartbeat => {
                s.recorder.heartbeat_attempts = s.recorder.heartbeat_attempts.saturating_add(1);
                s.recorder.heartbeat_at = s.now + retry_delay(s.recorder.heartbeat_attempts);
                s.recorder.error = Some(format!("Heartbeat retry: {}", e.message));
            }
            ErrorSite::Stop => {
                s.recorder.stop_in_flight = false;
                s.recorder.retry_at = s.now + retry_delay(1);
                s.recorder.error = Some(format!("Stop retry: {}", e.message));
            }
            ErrorSite::Rebind => {
                s.recorder.retry_at = s.now + retry_delay(1);
                s.recorder.error = Some(format!("Rebind retry: {}", e.message));
            }
        }
    } else {
        s.recorder.error = Some(e.message);
        fail(s);
    }
}

fn retry_delay(attempt: u32) -> f64 {
    const DELAYS: [f64; 6] = [1.0, 2.0, 4.0, 8.0, 16.0, 30.0];
    DELAYS[(attempt.saturating_sub(1) as usize).min(DELAYS.len() - 1)]
}

// ------------------------------------------------------------------------------------ heartbeat/stop

fn maybe_heartbeat(s: &mut State) {
    if s.recorder.abandoned || s.recorder.stop_finished || s.recorder.rebind_needed
        || s.recorder.heartbeat_in_flight || s.now < s.recorder.heartbeat_at { return; }
    if !matches!(s.recorder.phase, Phase::Recording | Phase::Stopping | Phase::Interrupted) { return; }
    let (Some(id), Some(lease), Some(stream)) = (s.recorder.recording.clone(), s.recorder.lease.clone(), s.recorder.stream.clone()) else { return };
    let generation = s.recorder.generation;
    s.recorder.heartbeat_in_flight = true;
    let headers = vec![("X-Recorder-Lease".into(), lease)];
    let body = json!({"stream_id": stream});
    net::call_raw_detailed(&s.handle, "POST", format!("/api/recordings/{id}/heartbeat"), headers,
        Some(serde_json::to_vec(&body).unwrap_or_default()), "application/json",
        Box::new(move |s: &mut State, r: Result<Value, net::ApiError>, _: &mut rune::Tx| {
            if s.recorder.generation != generation { return; }
            s.recorder.heartbeat_in_flight = false;
            match r {
                Ok(_) => {
                    s.recorder.heartbeat_attempts = 0;
                    s.recorder.heartbeat_at = s.now + HEARTBEAT_SECONDS;
                    if s.recorder.error.as_deref().is_some_and(|e| e.starts_with("Heartbeat")) { s.recorder.error = None; }
                }
                Err(e) => on_transport_error(s, e, ErrorSite::Heartbeat),
            }
            s.model.bump();
        }));
}

fn maybe_rebind(s: &mut State) {
    if !s.recorder.rebind_needed || s.recorder.in_flight.is_some() { return; }
    let (Some(id), Some(lease), Some(stream)) = (s.recorder.recording.clone(), s.recorder.lease.clone(), s.stream_id.clone()) else { return };
    let generation = s.recorder.generation;
    let client = client_id(s);
    s.recorder.rebind_needed = false;
    let headers = vec![("X-Recorder-Lease".into(), lease)];
    let body = json!({"stream_id": stream, "client_id": client});
    net::call_raw_detailed(&s.handle, "POST", format!("/api/recordings/{id}/rebind"), headers,
        Some(serde_json::to_vec(&body).unwrap_or_default()), "application/json",
        Box::new(move |s: &mut State, r: Result<Value, net::ApiError>, _: &mut rune::Tx| {
            if s.recorder.generation != generation { return; }
            match r {
                Ok(_) => {
                    s.recorder.stream = s.stream_id.clone();
                    if s.recorder.error.as_deref().is_some_and(|e| e.starts_with("Reconnecting") || e.starts_with("Rebind")) {
                        s.recorder.error = None;
                    }
                }
                Err(e) => {
                    s.recorder.rebind_needed = !matches!(e.code.as_deref(), Some("lease_expired" | "invalid_lease" | "not_owner"));
                    on_transport_error(s, e, ErrorSite::Rebind);
                }
            }
            s.model.bump();
        }));
}

pub fn stop(s: &mut State) {
    if !s.recorder.phase.active() { return; }
    if s.recorder.phase == Phase::Starting {
        // Core may still answer Create. Do not open the microphone when it does; the zero-length
        // recording is published instead.
        s.recorder.stop_requested = true;
        return;
    }
    s.recorder.stopped_at = crate::fmt::now();
    s.recorder.stop_requested = true;
    if let Some(c) = s.recorder.capture.take() { c.stop.store(true, Ordering::SeqCst); }
    if !s.recorder.pending.is_empty() {
        let rest = std::mem::take(&mut s.recorder.pending);
        if !form_chunk(s, &rest) { return; }
    }
    s.recorder.tail_flushed = true;
    if s.recorder.failed || s.recorder.abandoned {
        if s.recorder.phase != Phase::Failed && s.recorder.phase != Phase::Interrupted { s.recorder.phase = Phase::Interrupted; }
    } else if s.recorder.phase != Phase::Interrupted {
        s.recorder.phase = Phase::Stopping;
        s.recorder.core_capture = Some("stopping".into());
    }
    maybe_stop(s);
}

fn maybe_stop(s: &mut State) {
    if !s.recorder.stop_requested || s.recorder.stop_finished || s.recorder.stop_in_flight
        || s.recorder.abandoned || s.recorder.rebind_needed || !s.recorder.tail_flushed
        || s.recorder.in_flight.is_some() || !s.recorder.queue.is_empty()
        || s.now < s.recorder.retry_at { return; }
    let (Some(id), Some(lease), Some(stream)) = (s.recorder.recording.clone(), s.recorder.lease.clone(), s.recorder.stream.clone()) else {
        s.recorder.phase = if s.recorder.interrupted { Phase::Interrupted } else { Phase::Stopped };
        return;
    };
    let generation = s.recorder.generation;
    let final_samples = s.recorder.accepted.max(s.recorder.durable);
    s.recorder.stop_in_flight = true;
    let headers = vec![("X-Recorder-Lease".into(), lease)];
    let body = json!({"stream_id": stream, "final_sample_count": final_samples});
    net::call_raw_detailed(&s.handle, "POST", format!("/api/recordings/{id}/stop"), headers,
        Some(serde_json::to_vec(&body).unwrap_or_default()), "application/json",
        Box::new(move |s: &mut State, r: Result<Value, net::ApiError>, _: &mut rune::Tx| {
            if s.recorder.generation != generation { return; }
            s.recorder.stop_in_flight = false;
            match r {
                Ok(v) => {
                    let state = state_object(&v);
                    let final_count = int(state, "final_sample_count").unwrap_or(final_samples);
                    s.recorder.durable = s.recorder.durable.max(int(state, "durable_offset").unwrap_or(s.recorder.durable));
                    s.recorder.final_samples = Some(final_count);
                    s.recorder.holes = int(state, "holes").unwrap_or(0);
                    s.recorder.missing = int(state, "missing_samples");
                    if let Some(t) = state.get("transcription_state").and_then(Value::as_str) { s.recorder.transcription = t.to_owned(); }
                    s.recorder.stop_finished = true;
                    s.recorder.uploads_enabled = false;
                    s.recorder.lease = None;
                    s.recorder.phase = if s.recorder.failed { Phase::Failed } else if s.recorder.interrupted { Phase::Interrupted } else { Phase::Stopped };
                    s.recorder.core_active = false;
                    s.recorder.core_complete = s.recorder.phase == Phase::Stopped;
                    s.recorder.core_capture = Some(if s.recorder.phase == Phase::Stopped { "stopped" } else { "interrupted" }.into());
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(spool) = s.recorder.spool.as_mut() { let _ = spool.mark_stopped(final_count); }
                    #[cfg(target_arch = "wasm32")]
                    if let Some(id) = s.recorder.recording.clone() { cleanup_web_spool(id); }
                    s.recorder.recoverable = s.recorder.phase == Phase::Interrupted && s.recorder.pending_samples() > 0;
                    load_transcript(s);
                    if s.recorder.phase == Phase::Stopped {
                        s.recorder.ui.page = crate::recorder_ui::Page::Recent;
                        load_recent(s);
                    }
                }
                Err(e) => on_transport_error(s, e, ErrorSite::Stop),
            }
            s.model.bump();
        }));
}

fn interrupt(s: &mut State) {
    if s.recorder.failed || s.recorder.abandoned { return; }
    if let Some(c) = s.recorder.capture.take() { c.stop.store(true, Ordering::SeqCst); }
    s.recorder.interrupted = true;
    s.recorder.phase = Phase::Interrupted;
    s.recorder.core_active = false;
    s.recorder.core_capture = Some("interrupted".into());
    s.recorder.ui.seen_interrupted = false;
    if !s.recorder.stop_requested {
        s.recorder.stop_requested = true;
        s.recorder.tail_flushed = true;
    }
    mark_spool_interrupted(s);
    s.recorder.recoverable = s.recorder.pending_samples() > 0;
    maybe_stop(s);
}

fn abandon(s: &mut State) {
    if let Some(c) = s.recorder.capture.take() { c.stop.store(true, Ordering::SeqCst); }
    s.recorder.pending.clear();
    s.recorder.abandoned = true;
    s.recorder.interrupted = true;
    s.recorder.phase = Phase::Interrupted;
    s.recorder.core_active = false;
    s.recorder.core_capture = Some("interrupted".into());
    s.recorder.ui.seen_interrupted = false;
    s.recorder.uploads_enabled = false;
    s.recorder.stop_requested = false;
    s.recorder.heartbeat_in_flight = false;
    s.recorder.in_flight = None;
    mark_spool_interrupted(s);
    s.recorder.recoverable = s.recorder.pending_samples() > 0;
}

fn fail(s: &mut State) {
    if let Some(c) = s.recorder.capture.take() { c.stop.store(true, Ordering::SeqCst); }
    s.recorder.pending.clear();
    s.recorder.failed = true;
    s.recorder.phase = Phase::Failed;
    s.recorder.core_active = false;
    s.recorder.core_capture = Some("failed".into());
    s.recorder.ui.seen_interrupted = false;
    s.recorder.uploads_enabled = false;
    s.recorder.heartbeat_in_flight = false;
    mark_spool_interrupted(s);
    s.recorder.recoverable = s.recorder.pending_samples() > 0;
}

fn mark_spool_interrupted(s: &mut State) {
    #[cfg(target_arch = "wasm32")]
    let _ = s;
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(spool) = s.recorder.spool.as_mut() {
        if !matches!(spool.meta().state, nexus_recorder_spool::SpoolState::Stopped | nexus_recorder_spool::SpoolState::Recovered) {
            let _ = spool.mark_interrupted(Some(s.recorder.accepted), Some(s.recorder.received));
        }
    }
}

// --------------------------------------------------------------------------------------------- recovery

pub fn copy_transcript(s: &mut State, _tx: &mut rune::Tx) {
    let Some(id) = s.recorder.recording.clone() else { return };
    copy_recording_transcript(s, id);
}

pub fn copy_recording_transcript(s: &mut State, id: String) {
    net::send::<State>(&s.handle, "GET", format!("/api/recordings/{id}/transcript.json"), None,
        |s: &mut State, r: Result<Value, String>, tx: &mut rune::Tx| {
            let Ok(v) = r else { s.notice = Some(format!("Transcript: {}", r.unwrap_err())); return };
            let parts: Vec<String> = v.get("segments").and_then(Value::as_array).into_iter().flatten()
                .filter(|d| d.get("status").and_then(Value::as_str) != Some("skipped"))
                .filter_map(|d| d.get("text").and_then(Value::as_str))
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
                .collect();
            if parts.is_empty() {
                s.notice = Some("The transcript is empty".into());
            } else {
                tx.copy(parts.join(" "));
                let incomplete = v.get("complete").and_then(Value::as_bool) == Some(false);
                s.notice = Some(if incomplete { "Transcript copied · incomplete".into() } else { "Transcript copied".into() });
            }
            s.model.bump();
        });
}

pub fn rename_recording(s: &mut State, id: String, title: String) {
    let request_id = id.clone();
    net::send::<State>(&s.handle, "PATCH", format!("/api/recordings/{id}"), Some(json!({"title": title})),
        move |s: &mut State, r: Result<Value, String>, _: &mut rune::Tx| {
            match r {
                Ok(v) => {
                    let updated = state_object(&v);
                    if let Some(row) = s.recorder.recent.iter_mut().find(|r| r.get("id").and_then(Value::as_str) == Some(&request_id)) {
                        if let Some(title) = updated.get("title") { row["title"] = title.clone(); }
                    }
                }
                Err(e) => s.notice = Some(format!("Rename recording: {e}")),
            }
            s.model.bump();
        });
}

fn segment_from_value(d: &Value, fallback_id: i64) -> Segment {
    let status = d.get("status").and_then(Value::as_str).unwrap_or("final").to_owned();
    Segment {
        id: d.get("segment_id").or_else(|| d.get("id")).and_then(Value::as_i64).unwrap_or(fallback_id),
        revision: d.get("revision").and_then(Value::as_i64).unwrap_or(0),
        start: d.get("start").and_then(Value::as_u64).unwrap_or(0),
        end: d.get("end").and_then(Value::as_u64),
        text: d.get("text").and_then(Value::as_str).unwrap_or_default().to_owned(),
        provisional: status == "provisional",
        status,
    }
}

fn load_transcript(s: &mut State) {
    let Some(id) = s.recorder.recording.clone() else { return };
    net::send::<State>(&s.handle, "GET", format!("/api/recordings/{id}/transcript?after=-1&limit=200"), None,
        |s: &mut State, r: Result<Value, String>, _: &mut rune::Tx| {
            let Ok(v) = r else { return };
            let mut rows = Vec::new();
            if let Some(items) = v.get("segments").and_then(Value::as_array) {
                for d in items {
                    let segment = segment_from_value(d, 0);
                    if segment.status != "provisional" { rows.push(segment); }
                }
            }
            let live = v.pointer("/live/provisional").or_else(|| v.get("provisional"));
            let provisional = match live {
                Some(Value::Array(items)) => items.last().map(|d| segment_from_value(d, -1)),
                Some(d) if d.is_object() => Some(segment_from_value(d, -1)),
                _ => None,
            };
            if let Some(p) = provisional { rows.push(p); }
            rows.sort_by_key(|x| (x.start, x.id));
            let dropped = rows.len().saturating_sub(5_000);
            if dropped > 0 { rows.drain(..dropped); }
            if !rows.is_empty() { s.recorder.transcript = rows; }
            s.recorder.ui.dropped = dropped;
            s.model.bump();
        });
}

pub fn open_detail(s: &mut State, id: String) {
    s.recorder.player.stop();
    s.recorder.detail_transcript.clear();
    s.recorder.detail_peaks = Arc::from([]);
    s.recorder.detail_generation = s.recorder.detail_generation.wrapping_add(1);
    let generation = s.recorder.detail_generation;
    s.recorder.ui.selected_detail = Some(id.clone());
    s.recorder.ui.detail_active = None;
    s.recorder.ui.detail_scroll_until = 0.0;
    s.recorder.player.load(&s.handle, &id);
    load_detail_transcript(s, id.clone(), -1, generation);
    let peaks_id = id.clone();
    net::send::<State>(&s.handle, "GET", format!("/api/recordings/{id}/peaks?buckets=600"), None,
        move |s, result: Result<Value, String>, _| {
            if s.recorder.detail_generation != generation || s.recorder.ui.selected_detail.as_deref() != Some(&peaks_id) { return; }
            if let Ok(v) = result {
                s.recorder.detail_peaks = v.get("buckets").and_then(Value::as_array).into_iter().flatten()
                    .filter_map(Value::as_f64).map(|v| v as f32).collect::<Vec<_>>().into();
                s.model.bump();
            }
        });
    s.model.bump();
}

fn load_detail_transcript(s: &mut State, id: String, after: i64, generation: u64) {
    let transcript_id = id.clone();
    net::send::<State>(&s.handle, "GET", format!("/api/recordings/{id}/transcript?after={after}&limit=200"), None,
        move |s, result: Result<Value, String>, _| {
            if s.recorder.detail_generation != generation || s.recorder.ui.selected_detail.as_deref() != Some(&transcript_id) { return; }
            if let Ok(v) = result {
                s.recorder.detail_transcript.extend(v.get("segments").and_then(Value::as_array).into_iter().flatten()
                    .map(|v| segment_from_value(v, 0)));
                s.recorder.detail_transcript.sort_by_key(|v| (v.start, v.id));
                s.model.bump();
                if let Some(next) = v.get("next_after").and_then(Value::as_i64).filter(|next| *next > after) {
                    load_detail_transcript(s, transcript_id.clone(), next, generation);
                }
            }
        });
}

fn refresh_state(s: &mut State) {
    let Some(id) = s.recorder.recording.clone() else { return };
    net::send::<State>(&s.handle, "GET", format!("/api/recordings/{id}"), None,
        |s: &mut State, r: Result<Value, String>, _: &mut rune::Tx| {
            if let Ok(v) = r { apply_state(s, &v); }
            s.model.bump();
        });
}

fn apply_state(s: &mut State, v: &Value) {
    let state = state_object(v);
    if let Some(d) = int(state, "durable_offset") { s.recorder.durable = s.recorder.durable.max(d); }
    if let Some(f) = int(state, "final_sample_count") { s.recorder.final_samples = Some(f); }
    if let Some(h) = int(state, "holes") { s.recorder.holes = h; }
    if let Some(m) = int(state, "missing_samples") { s.recorder.missing = Some(m); }
    if let Some(t) = state.get("transcription_state").and_then(Value::as_str) { s.recorder.transcription = t.to_owned(); }
    if let Some(c) = state.get("capture_state").and_then(Value::as_str) { s.recorder.core_capture = Some(c.to_owned()); }
    if let Some(a) = state.get("active").and_then(Value::as_bool) { s.recorder.core_active = a; }
    if let Some(c) = state.get("complete").and_then(Value::as_bool).or_else(|| state.get("sealed").and_then(Value::as_bool)) {
        s.recorder.core_complete = c;
    }
    if let Some(r) = state.get("reason").and_then(Value::as_str) { s.recorder.core_reason = Some(r.to_owned()); }
    apply_transcription_progress(s, state);
    if let Some(c) = state.get("capture_state").and_then(Value::as_str) {
        match c {
            "interrupted" | "failed" => {
                if s.recorder.phase == Phase::Stopped || s.recorder.phase == Phase::Idle {
                    s.recorder.phase = Phase::Interrupted;
                    s.recorder.recoverable = s.recorder.pending_samples() > 0;
                    s.recorder.ui.seen_interrupted = false;
                }
            }
            "stopped" => if s.recorder.phase != Phase::Stopped { s.recorder.core_complete = true; }
            _ => {}
        }
    }
    if state.get("active").and_then(Value::as_bool) == Some(false) && s.recorder.phase == Phase::Recording {
        s.recorder.phase = Phase::Stopped;
        s.recorder.core_complete = true;
    }
}

fn apply_segment(r: &mut Recorder, d: &Value) {
    let seg_id = d.get("segment_id").and_then(Value::as_i64).unwrap_or(0);
    let rev = d.get("revision").and_then(Value::as_i64).unwrap_or(0);
    let text = d.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
    let status = d.get("status").and_then(Value::as_str).unwrap_or("final");
    if let Some(seg) = r.transcript.iter_mut().find(|x| x.id == seg_id) {
        if rev >= seg.revision {
            seg.revision = rev;
            seg.text = text;
            seg.provisional = status == "provisional";
            seg.status = status.to_owned();
            seg.start = d.get("start").and_then(Value::as_u64).unwrap_or(seg.start);
            if let Some(end) = d.get("end").and_then(Value::as_u64) { seg.end = Some(end); }
        }
    } else {
        r.transcript.push(Segment {
            id: seg_id, revision: rev,
            start: d.get("start").and_then(Value::as_u64).unwrap_or(0),
            end: d.get("end").and_then(Value::as_u64),
            status: status.to_owned(),
            text, provisional: status == "provisional",
        });
    }
    let dropped = r.transcript.len().saturating_sub(5_000);
    if dropped > 0 { r.transcript.drain(..dropped); }
    r.ui.dropped += dropped;
    r.transcript.sort_by_key(|x| (x.start, x.id));
}

fn apply_transcription_progress(s: &mut State, d: &Value) {
    let progress = d.get("transcription_progress").or_else(|| d.pointer("/transcription/progress"));
    if let Some(p) = progress {
        if let Some(lag) = p.get("lag_samples").and_then(Value::as_u64) { s.recorder.transcription_lag = lag; }
        if let Some(f) = p.get("failed").and_then(Value::as_u64) { s.recorder.transcription_failed = f; }
        if let Some(r) = p.get("reason").and_then(Value::as_str) { s.recorder.transcription_reason = Some(r.to_owned()); }
    }
}

pub fn recover_at_launch(s: &mut State) {
    #[cfg(target_arch = "wasm32")]
    discover_web_spools(s);
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(store) = store() {
        if let Ok(items) = store.list() {
            if let Some(item) = items.into_iter().find(|x| x.app == Some(nexus_recorder_spool::SpoolApp::Rune)
                && matches!(x.state, Some(nexus_recorder_spool::SpoolState::Capturing | nexus_recorder_spool::SpoolState::Interrupted))) {
                if let Ok(spool) = store.open(&item.id) {
                    s.recorder.phase = Phase::Interrupted;
                    s.recorder.recording = Some(item.id);
                    s.recorder.durable = spool.meta().durable_offset;
                    s.recorder.accepted = spool.meta().accepted_samples;
                    s.recorder.received = spool.meta().received_samples;
                    s.recorder.final_samples = spool.meta().final_sample_count;
                    s.recorder.recovery = Some(spool.meta().recovery_token.expose().to_owned());
                    s.recorder.client_id = spool.meta().client_id.clone();
                    s.recorder.spool = Some(spool);
                    s.recorder.recoverable = true;
                    s.recorder.error = Some("A previous recording was interrupted. Recover its saved audio.".into());
                }
            }
        }
        if let Ok(keys) = store.pending_start_ids() {
            for key in keys {
                if let Ok(Some(pending)) = store.open_pending_start(&key) {
                    if pending.record().app == nexus_recorder_spool::SpoolApp::Rune {
                        s.recorder.pending_starts.push_back(key.clone());
                    }
                    // Leave the guard here so a live capture elsewhere is not disturbed; it drops
                    // the lock and the record stays for a later pass or launch.
                    drop(pending);
                }
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn discover_web_spools(s: &mut State) {
    let handle = s.handle.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let store = web_spool::IndexedDbStore;
        let result = async {
            let starts = store.starts().await?;
            let recoveries = store.recoveries().await?;
            let mut selected = None;
            let mut busy = false;
            for record in recoveries {
                let name = format!("nexus-rec-spool:{}", record.recording);
                if !web_spool::lock(&name).await.map_err(|e| format!("{e:?}"))? { busy = true; continue; }
                match store.chunks(&record.recording).await {
                    Ok(chunks) => { selected = Some((record, chunks)); break; }
                    Err(e) => { web_spool::unlock(&name); return Err(e); }
                }
            }
            Ok::<_, String>((starts, selected, busy))
        }.await;
        handle.update(move |s: &mut State, _| {
            s.recorder.web_discovering = false;
            match &result {
                Ok((starts, selected, busy)) => {
                    s.recorder.web_busy = *busy;
                    for start in starts { if !s.recorder.pending_starts.contains(&start.key) { s.recorder.pending_starts.push_back(start.key.clone()); } }
                    if let Some((record, chunks)) = selected {
                        if !s.recorder.phase.active() && s.recorder.recording.is_none() {
                            s.recorder.phase = Phase::Interrupted;
                            s.recorder.recording = Some(record.recording.clone());
                            s.recorder.recovery = Some(record.recovery_token.clone());
                            s.recorder.client_id = record.client_id.clone();
                            s.recorder.final_samples = record.final_sample_count;
                            s.recorder.web_has_loss = record.has_unreported_loss();
                            s.recorder.queue = chunks.iter().map(|c| Chunk { seq: c.seq, start: c.start, samples: c.samples, bytes: c.bytes.clone(), sha256: c.sha256.clone(), attempts: 0, persisted: true }).collect();
                            s.recorder.accepted = chunks.iter().map(|c| c.start.saturating_add(c.samples)).max().unwrap_or(0);
                            s.recorder.received = s.recorder.accepted;
                            s.recorder.recoverable = true;
                            s.recorder.error = Some("A previous recording was interrupted. Recover its saved audio.".into());
                        } else { web_spool::unlock(&format!("nexus-rec-spool:{}", record.recording)); }
                    } else if *busy {
                        s.recorder.error = Some("Recording in another tab; its audio cannot be recovered here while it is active.".into());
                    }
                }
                Err(e) => s.recorder.error = Some(format!("Could not read recorder storage: {e}")),
            }
            s.model.bump();
        });
    });
}

#[cfg(target_arch = "wasm32")]
fn cleanup_web_spool(id: String) {
    wasm_bindgen_futures::spawn_local(async move {
        let store = web_spool::IndexedDbStore;
        let result = async {
            for chunk in store.chunks(&id).await? { store.delete_chunk(&id, chunk.seq).await?; }
            store.delete_recovery(&id).await
        }.await;
        if result.is_ok() { web_spool::unlock(&format!("nexus-rec-spool:{id}")); }
    });
}

#[cfg(any(test, target_arch = "wasm32"))]
fn reconcile_queued_chunks(queue: &VecDeque<Chunk>, durable: u64, next: u64, sealed: bool, final_count: Option<u64>,
    id: &str, client: &str, token: &str) -> Result<VecDeque<nexus_recorder_spool::RecoveryAction>, String> {
    use nexus_recorder_spool::{RecoveryAction, Secret};
    let mut offset = durable;
    let mut sequence = next;
    let mut actions = VecDeque::new();
    for chunk in queue {
        let end = chunk.start.checked_add(chunk.samples).ok_or("Invalid chunk offset")?;
        if end <= durable { continue; }
        if !chunk.persisted { return Err("The recorder is still saving local audio; try recovery again shortly.".into()); }
        if chunk.bytes.len() as u64 != chunk.samples.saturating_mul(2) || nexus_recorder_spool::sha256_hex(&chunk.bytes) != chunk.sha256 {
            return Err("A local recorder chunk is corrupt; it cannot be recovered safely.".into());
        }
        if chunk.start != offset || chunk.seq != sequence {
            return Err("The local recorder audio has a gap or conflicts with Core; it cannot be sealed safely.".into());
        }
        actions.push_back(RecoveryAction::Upload { recording_id: id.into(), client_id: client.into(),
            recovery_token: Secret::new(token.to_owned()), sequence: chunk.seq, start: chunk.start,
            samples: chunk.samples, sha256: chunk.sha256.clone(), bytes: chunk.bytes.clone() });
        offset = end;
        sequence += 1;
    }
    if final_count.is_some_and(|count| count != offset) {
        return Err("The local recorder audio conflicts with its final sample count; it cannot be sealed safely.".into());
    }
    if sealed && final_count.is_none() && offset != durable {
        return Err("Core did not report the sealed final sample count.".into());
    }
    if !sealed {
        actions.push_front(RecoveryAction::Seal { recording_id: id.into(), client_id: client.into(),
            recovery_token: Secret::new(token.to_owned()), final_sample_count: offset });
    }
    Ok(actions)
}

pub fn recover(s: &mut State) {
    if s.recorder.phase.active() || s.recorder.recovering { return; }
    let Some(id) = s.recorder.recording.clone() else { return };
    s.recorder.recovering = true;
    s.recorder.recovery_planned = false;
    s.recorder.error = None;
    net::send::<State>(&s.handle, "GET", format!("/api/recordings/{id}"), None,
        move |s: &mut State, r: Result<Value, String>, _: &mut rune::Tx| {
            match r {
                Ok(v) => plan_recovery(s, &v),
                Err(e) => { s.recorder.recovering = false; s.recorder.error = Some(e); }
            }
            s.model.bump();
        });
}

fn plan_recovery(s: &mut State, v: &Value) {
    s.recorder.recovery_planned = true;
    let state = state_object(v);
    #[cfg(target_arch = "wasm32")]
    if s.recorder.web_has_loss {
        s.recorder.recovering = false;
        s.recorder.error = Some("This spool contains recorded audio loss; recover it in NSH to preserve its gap information.".into());
        return;
    }
    #[cfg(target_arch = "wasm32")]
    if state.get("active").and_then(Value::as_bool) == Some(true) {
        s.recorder.recovering = false;
        s.recorder.error = Some("The recording is still active on Core; try recovery after its lease expires.".into());
        return;
    }
    let durable = int(state, "durable_offset").unwrap_or(0);
    let chunks = int(state, "chunks").unwrap_or(0);
    let final_count = int(state, "final_sample_count");
    let sealed = state.get("sealed").and_then(Value::as_bool).unwrap_or(false)
        || state.get("complete").and_then(Value::as_bool).unwrap_or(false);
    #[cfg(not(target_arch = "wasm32"))]
    {
        if s.recorder.spool.is_none() {
            if let Some(store) = store() {
                if let Some(id) = s.recorder.recording.as_deref() {
                    s.recorder.spool = store.open(id).ok();
                }
            }
        }
        if let Some(spool) = s.recorder.spool.as_mut() {
            if s.recorder.recovery.is_none() { s.recorder.recovery = Some(spool.meta().recovery_token.expose().to_owned()); }
            s.recorder.client_id = spool.meta().client_id.clone();
            let baseline = nexus_recorder_spool::ServerBaseline { durable_offset: durable, next_sequence: chunks, final_sample_count: final_count, sealed };
            match spool.reconcile(Some(baseline)) {
                Ok(plan) => {
                    if !plan.conflicts.is_empty() {
                        s.recorder.recovering = false;
                        s.recorder.error = Some(plan.conflicts.iter().map(|c| c.detail.clone()).collect::<Vec<_>>().join("; "));
                        return;
                    }
                    if !plan.gaps.is_empty() {
                        s.recorder.recovering = false;
                        s.recorder.error = Some(plan.gaps.iter().map(|g| format!("gap at {} ({} samples)", g.start, g.samples)).collect::<Vec<_>>().join("; "));
                        return;
                    }
                    s.recorder.recovery_actions = plan.actions().into();
                    if s.recorder.recovery_actions.is_empty() {
                        finish_recovery(s);
                    }
                    return;
                }
                Err(e) => { s.recorder.recovering = false; s.recorder.error = Some(format!("Could not reconcile the recorder spool: {e}")); return; }
            }
        }
    }
    // No local spool: reconcile any chunks still in memory before sealing.
    #[cfg(target_arch = "wasm32")]
    {
        let Some(id) = s.recorder.recording.clone() else { s.recorder.recovering = false; return };
        let Some(token) = s.recorder.recovery.clone() else { s.recorder.recovering = false; s.recorder.error = Some("No recovery capability is stored for this recording.".into()); return };
        let cid = client_id(s);
        match reconcile_queued_chunks(&s.recorder.queue, durable, chunks, sealed, s.recorder.final_samples.or(final_count), &id, &cid, &token) {
            Ok(actions) => { s.recorder.recovery_actions = actions; if s.recorder.recovery_actions.is_empty() { finish_recovery(s); } }
            Err(e) => { s.recorder.recovering = false; s.recorder.error = Some(e); }
        }
        return;
    }
    // No local spool (a lost native spool): seal at Core's durable offset, which recovers nothing
    // that was not already durable.
    #[cfg(not(target_arch = "wasm32"))]
    {
    if sealed {
        finish_recovery(s);
        return;
    }
    let Some(id) = s.recorder.recording.clone() else { s.recorder.recovering = false; return };
    let Some(token) = s.recorder.recovery.clone() else { s.recorder.recovering = false; s.recorder.error = Some("No recovery capability is stored for this recording.".into()); return };
    let cid = client_id(s);
    s.recorder.recovery_actions.push_back(nexus_recorder_spool::RecoveryAction::Seal { recording_id: id, client_id: cid, recovery_token: nexus_recorder_spool::Secret::new(token), final_sample_count: durable });
    }
}

fn run_recovery_action(s: &mut State) {
    if !s.recorder.recovering || !s.recorder.recovery_planned || s.recorder.recovery_in_flight { return; }
    let Some(action) = s.recorder.recovery_actions.pop_front() else { finish_recovery(s); return };
    s.recorder.recovery_in_flight = true;
    let generation = s.recorder.generation;
    match action {
        nexus_recorder_spool::RecoveryAction::Seal { recording_id, client_id, recovery_token, final_sample_count } => {
            let headers = vec![("X-Recorder-Recovery".into(), recovery_token.expose().to_owned())];
            let body = json!({"client_id": client_id, "final_sample_count": final_sample_count});
            net::call_raw_detailed(&s.handle, "POST", format!("/api/recordings/{recording_id}/recover"), headers,
                Some(serde_json::to_vec(&body).unwrap_or_default()), "application/json",
                Box::new(move |s: &mut State, r: Result<Value, net::ApiError>, _: &mut rune::Tx| {
                    if s.recorder.generation != generation { return; }
                    s.recorder.recovery_in_flight = false;
                    if let Err(e) = r { s.recorder.recovering = false; s.recorder.recovery_actions.clear(); s.recorder.error = Some(e.message); }
                    s.model.bump();
                }));
        }
        nexus_recorder_spool::RecoveryAction::Upload { recording_id, client_id, recovery_token, sequence, start, sha256, bytes, .. } => {
            let headers = vec![
                ("X-Recorder-Recovery".into(), recovery_token.expose().to_owned()),
                ("X-Recorder-Client".into(), client_id),
                ("X-Sample-Start".into(), start.to_string()),
                ("X-Content-SHA256".into(), sha256),
            ];
            net::call_raw_detailed(&s.handle, "PUT", format!("/api/recordings/{recording_id}/recover/chunks/{sequence}"), headers,
                Some(bytes), "application/octet-stream",
                Box::new(move |s: &mut State, r: Result<Value, net::ApiError>, _: &mut rune::Tx| {
                    if s.recorder.generation != generation { return; }
                    s.recorder.recovery_in_flight = false;
                    if let Err(e) = r { s.recorder.recovering = false; s.recorder.recovery_actions.clear(); s.recorder.error = Some(e.message); }
                    s.model.bump();
                }));
        }
    }
}

fn finish_recovery(s: &mut State) {
    s.recorder.recovering = false;
    s.recorder.recovery_planned = false;
    s.recorder.recovery_in_flight = false;
    s.recorder.recovery_actions.clear();
    s.recorder.recoverable = false;
    s.recorder.interrupted = false;
    s.recorder.abandoned = false;
    s.recorder.phase = Phase::Stopped;
    s.recorder.core_capture = Some("stopped".into());
    s.recorder.core_active = false;
    s.recorder.core_complete = true;
    s.recorder.error = None;
    #[cfg(target_arch = "wasm32")]
    {
        s.recorder.queue.clear();
        if let Some(id) = s.recorder.recording.clone() { cleanup_web_spool(id); }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(spool) = s.recorder.spool.as_mut() {
        let final_count = spool.meta().final_sample_count.unwrap_or(spool.meta().accepted_samples);
        let _ = spool.mark_recovered();
        s.recorder.final_samples = Some(final_count);
    }
    refresh_state(s);
    load_transcript(s);
}

fn maybe_recover_pending_start(s: &mut State) {
    if s.recorder.pending_start_in_flight || s.recorder.pending_starts.is_empty() || s.recorder.phase.active() { return; }
    #[cfg(target_arch = "wasm32")]
    if s.recorder.web_discovering || s.recorder.recoverable { return; }
    if s.stream_id.is_none() { return; }
    let Some(key) = s.recorder.pending_starts.pop_front() else { return };
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Some(store) = store() else { return };
        let guard = match store.open_pending_start(&key) {
            Ok(Some(g)) => g,
            _ => return,
        };
        let record = guard.record().clone();
        if record.app != nexus_recorder_spool::SpoolApp::Rune {
            drop(guard);
            return;
        }
        let body = json!({"mode": "resume", "client_id": record.client_id});
        let headers = vec![("Idempotency-Key".into(), record.key.clone()), ("X-Recorder-Recovery".into(), record.recovery.expose().to_owned())];
        s.recorder.pending_start_in_flight = true;
        s.recorder.start_guard = Some(guard);
        net::call_raw_detailed(&s.handle, "POST", "/api/recordings".into(), headers,
            Some(serde_json::to_vec(&body).unwrap_or_default()), "application/json",
            Box::new(move |s: &mut State, r: Result<Value, net::ApiError>, _: &mut rune::Tx| {
                s.recorder.pending_start_in_flight = false;
                match r {
                    Ok(v) => {
                        let state = state_object(&v);
                        let id = state.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                        let lease = v.get("lease_token").and_then(Value::as_str).unwrap_or_default().to_owned();
                        let durable = int(state, "durable_offset").unwrap_or(0);
                        if !id.is_empty() && !lease.is_empty() {
                            // The microphone never opened for this create intent: seal it at its
                            // durable offset so it cannot stay active as a ghost.
                            let headers = vec![("X-Recorder-Lease".into(), lease)];
                            let body = json!({"final_sample_count": durable});
                            net::call_raw_detailed(&s.handle, "POST", format!("/api/recordings/{id}/stop"), headers,
                                Some(serde_json::to_vec(&body).unwrap_or_default()), "application/json",
                                Box::new(|s: &mut State, _: Result<Value, net::ApiError>, _: &mut rune::Tx| {
                                    if let Some(guard) = s.recorder.start_guard.take() { let _ = guard.finish(); }
                                    s.model.bump();
                                }));
                            s.model.bump();
                            return;
                        }
                        if let Some(guard) = s.recorder.start_guard.take() { let _ = guard.finish(); }
                    }
                    Err(e) => {
                        let code = e.code.as_deref().unwrap_or_default();
                        if matches!(code, "create_not_found" | "create_withdrawn") {
                            if let Some(guard) = s.recorder.start_guard.take() { let _ = guard.finish(); }
                        } else if code == "create_guard_full" {
                            s.recorder.error = Some("Core's recorder create guard is full; restart Core before recording again.".into());
                            if let Some(guard) = s.recorder.start_guard.take() { drop(guard); }
                        } else {
                            // Keep the intent for the next launch; release the lock.
                            s.recorder.start_guard = None;
                        }
                    }
                }
                s.model.bump();
            }));
    }
    #[cfg(target_arch = "wasm32")]
    recover_web_pending_start(s, key);
}

#[cfg(target_arch = "wasm32")]
fn recover_web_pending_start(s: &mut State, key: String) {
    s.recorder.pending_start_in_flight = true;
    let handle = s.handle.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let name = format!("nexus-rec-start:{key}");
        let result = async {
            if !web_spool::lock(&name).await.map_err(|e| format!("{e:?}"))? { return Err("Recording start is active in another tab.".to_owned()); }
            Ok::<_, String>(web_spool::IndexedDbStore.starts().await?.into_iter().find(|p| p.key == key))
        }.await;
        if !matches!(result, Ok(Some(_))) { web_spool::unlock(&name); }
        handle.update(move |s: &mut State, _| {
            match &result {
                Ok(Some(record)) => {
                    let record = record.clone();
                    let body = json!({"mode": "resume", "client_id": record.client_id});
                    let headers = vec![("Idempotency-Key".into(), record.key.clone()), ("X-Recorder-Recovery".into(), record.recovery.clone())];
                    net::call_raw_detailed(&s.handle, "POST", "/api/recordings".into(), headers,
                        Some(serde_json::to_vec(&body).unwrap_or_default()), "application/json",
                        Box::new(move |s: &mut State, response: Result<Value, net::ApiError>, _: &mut rune::Tx| {
                            match response {
                                Ok(v) => {
                                    let state = state_object(&v);
                                    let id = state.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                                    if id.is_empty() { s.recorder.pending_start_in_flight = false; s.recorder.error = Some("Core did not return a recording id for the pending start.".into()); web_spool::unlock(&format!("nexus-rec-start:{}", record.key)); return; }
                                    bind_web_pending(s, record.clone(), id, int(state, "generation"));
                                }
                                Err(e) => {
                                    s.recorder.pending_start_in_flight = false;
                                    if matches!(e.code.as_deref(), Some("create_not_found" | "create_withdrawn")) {
                                        let key = record.key.clone();
                                        wasm_bindgen_futures::spawn_local(async move { let _ = web_spool::IndexedDbStore.delete_start(&key).await; web_spool::unlock(&format!("nexus-rec-start:{key}")); });
                                    } else { web_spool::unlock(&format!("nexus-rec-start:{}", record.key)); s.recorder.error = Some(e.message); }
                                }
                            }
                            s.model.bump();
                        }));
                }
                Ok(None) => s.recorder.pending_start_in_flight = false,
                Err(e) => {
                    s.recorder.pending_start_in_flight = false;
                    if e.contains("another tab") { s.recorder.web_busy = true; }
                    s.recorder.error = Some(e.clone());
                }
            }
            s.model.bump();
        });
    });
}

#[cfg(target_arch = "wasm32")]
fn bind_web_pending(s: &mut State, start: web_spool::PendingStart, id: String, generation: Option<u64>) {
    let handle = s.handle.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let name = format!("nexus-rec-spool:{id}");
        let result = async {
            if !web_spool::lock(&name).await.map_err(|e| format!("{e:?}"))? { return Err("Recording in another tab.".to_owned()); }
            let store = web_spool::IndexedDbStore;
            if !store.recoveries().await?.iter().any(|r| r.recording == id) {
                store.put_recovery(&web_spool::Recovery { recording: id.clone(), generation, client_id: start.client_id.clone(), recovery_token: start.recovery.clone(), final_sample_count: None, extra: Default::default() }).await?;
            }
            store.delete_start(&start.key).await?;
            Ok::<(), String>(())
        }.await;
        web_spool::unlock(&name);
        web_spool::unlock(&format!("nexus-rec-start:{}", start.key));
        handle.update(move |s: &mut State, _| {
            s.recorder.pending_start_in_flight = false;
            match &result {
                Ok(()) => { s.recorder.web_discovering = true; discover_web_spools(s); }
                Err(e) => s.recorder.error = Some(format!("Could not recover pending recording: {e}")),
            }
            s.model.bump();
        });
    });
}

// --------------------------------------------------------------------------------------------- events

pub fn event(s: &mut State, ev: &Value) {
    let ty = ev.get("type").and_then(Value::as_str).unwrap_or_default();
    if !ty.starts_with("recorder.") { return; }
    let d = ev.get("data").cloned().unwrap_or(Value::Null);
    let id = d.get("id").and_then(Value::as_str);
    if let Some(id) = id {
        if s.recorder.recording.as_deref().is_some_and(|mine| mine != id) {
            if ty == "recorder.state" {
                if d.get("active").and_then(Value::as_bool) == Some(true) {
                    s.recorder.remote_active = Some(id.to_owned());
                } else if s.recorder.remote_active.as_deref() == Some(id) {
                    s.recorder.remote_active = None;
                }
                s.model.bump();
            }
            return;
        }
    }
    match ty {
        "recorder.state" => {
            if let Some(state) = d.get("transcription_state").and_then(Value::as_str) { s.recorder.transcription = state.to_owned(); }
            if let Some(off) = d.get("durable_offset").and_then(Value::as_u64) { s.recorder.durable = s.recorder.durable.max(off); }
            if let Some(f) = d.get("final_sample_count").and_then(Value::as_u64) { s.recorder.final_samples = Some(f); }
            if let Some(h) = d.get("holes").and_then(Value::as_u64) { s.recorder.holes = h; }
            if let Some(m) = d.get("missing_samples").and_then(Value::as_u64) { s.recorder.missing = Some(m); }
            if let Some(c) = d.get("capture_state").and_then(Value::as_str) { s.recorder.core_capture = Some(c.to_owned()); }
            if let Some(a) = d.get("active").and_then(Value::as_bool) { s.recorder.core_active = a; }
            if let Some(c) = d.get("complete").and_then(Value::as_bool).or_else(|| d.get("sealed").and_then(Value::as_bool)) {
                s.recorder.core_complete = c;
            }
            if let Some(r) = d.get("reason").and_then(Value::as_str) { s.recorder.core_reason = Some(r.to_owned()); }
            apply_transcription_progress(s, &d);
            if d.get("active").and_then(Value::as_bool) == Some(false) && s.recorder.phase == Phase::Recording {
                s.recorder.phase = Phase::Stopped;
                s.recorder.lease = None;
                s.recorder.core_complete = true;
            }
            if let Some(reason) = d.get("reason").and_then(Value::as_str) {
                if matches!(reason, "lease_expired" | "stream_detached") && s.recorder.phase.active() {
                    s.recorder.error = Some(match reason { "stream_detached" => "The connection to Core was lost".into(), _ => "The recorder lost its connection to Core".into() });
                    if s.recorder.phase == Phase::Recording { abandon(s); }
                }
            }
        }
        "recorder.segment" => {
            let known = s.recorder.recording.as_deref().or(s.recorder.remote_active.as_deref());
            if id.is_none() || known == id || (known.is_none() && s.recorder.phase != Phase::Idle) {
                apply_segment(&mut s.recorder, &d);
            }
        }
        "recorder.deleted" => {
            if let Some(id) = id {
                if s.recorder.recording.as_deref() == Some(id) {
                    if let Some(c) = s.recorder.capture.take() { c.stop.store(true, Ordering::SeqCst); }
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(spool) = s.recorder.spool.take() { let _ = spool.discard(); }
                    s.recorder.recording = None;
                    s.recorder.phase = Phase::Idle;
                    s.recorder.core_capture = None;
                    s.recorder.core_active = false;
                    s.recorder.core_complete = false;
                    s.recorder.transcript.clear();
                    s.recorder.ui.seen_interrupted = false;
                    s.recorder.error = Some("The recording was deleted.".into());
                }
                s.recorder.recent.retain(|r| r.get("id").and_then(Value::as_str) != Some(id));
            }
        }
        _ => {}
    }
    s.model.bump();
}

// ----------------------------------------------------------------------------------------------- loops

pub fn poll(s: &mut State) {
    maybe_recover_pending_start(s);
    if s.recorder.phase == Phase::Starting && s.recorder.start_key.is_some()
        && s.recorder.retry_at > 0.0 && s.now >= s.recorder.retry_at {
        s.recorder.retry_at = 0.0;
        send_create(s);
    }
    if s.recorder.phase.active() {
        if let (Some(current), Some(bound)) = (s.stream_id.as_deref(), s.recorder.stream.as_deref()) {
            if current != bound { s.recorder.rebind_needed = true; }
        }
    }
    if s.recorder.phase == Phase::Recording && !s.recorder.stop_requested {
        if s.now - s.recorder.last_audio_at >= STARVATION_SECONDS && s.recorder.last_audio_at > 0.0 {
            s.recorder.error = Some("The microphone stopped delivering audio.".into());
            interrupt(s);
        }
    }
    maybe_rebind(s);
    maybe_heartbeat(s);
    maybe_upload(s);
    maybe_stop(s);
    run_recovery_action(s);
}

pub fn load_recent(s: &mut State) {
    net::send::<State>(&s.handle, "GET", "/api/recordings?limit=50".to_owned(), None,
        |s: &mut State, r: Result<Value, String>, tx: &mut rune::Tx| {
            if let Ok(v) = r {
                s.recorder.recent = v["recordings"].as_array().cloned().unwrap_or_default();
                if s.recorder.ui.page == crate::recorder_ui::Page::Recent {
                    let last = s.recorder.recent.len().saturating_sub(1);
                    s.recorder.ui.recent_index = s.recorder.ui.recent_index.min(last);
                    s.recorder.ui.focus = "recorder.start".into();
                    crate::recorder_ui::focus_default(s, tx);
                }
                s.model.bump();
            }
        });
}

fn adopt_recent_row(s: &mut State, row: &Value) {
    let id = row.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
    if id.is_empty() { return; }
    s.recorder.selected_recent = Some(id.clone());
    s.recorder.recording = Some(id);
    s.recorder.phase = Phase::Stopped;
    s.recorder.core_capture = row.get("capture_state").and_then(Value::as_str).map(str::to_owned);
    s.recorder.core_active = row.get("active").and_then(Value::as_bool).unwrap_or(false);
    s.recorder.core_complete = s.recorder.core_capture.as_deref() == Some("stopped");
    s.recorder.core_reason = row.get("reason").and_then(Value::as_str).map(str::to_owned);
    s.recorder.durable = row.get("durable_offset").and_then(Value::as_u64).unwrap_or(0);
    s.recorder.final_samples = row.get("final_sample_count").and_then(Value::as_u64);
    s.recorder.holes = row.get("holes").and_then(Value::as_u64).unwrap_or(0);
    s.recorder.missing = row.get("missing_samples").and_then(Value::as_u64);
    if let Some(t) = row.get("transcription_state").and_then(Value::as_str) { s.recorder.transcription = t.to_owned(); }
    s.recorder.transcript.clear();
}

pub fn select_recent(s: &mut State, id: &str) {
    let row = s.recorder.recent.iter().find(|r| r.get("id").and_then(Value::as_str) == Some(id)).cloned()
        .unwrap_or_else(|| serde_json::json!({"id": id}));
    adopt_recent_row(s, &row);
    s.recorder.ui.page = crate::recorder_ui::Page::Recorder;
    refresh_state(s);
    load_transcript(s);
}

/// Open the Recent page's row at `index` on the recorder page.
pub fn open_recent(s: &mut State, index: usize) {
    let Some(row) = s.recorder.recent.get(index).cloned() else { return };
    adopt_recent_row(s, &row);
    s.recorder.ui.page = crate::recorder_ui::Page::Recorder;
    s.recorder.ui.recent_index = index;
    refresh_state(s);
    load_transcript(s);
}

/// The Recent page, with its first row selected.
pub fn show_recent(s: &mut State) {
    s.recorder.open = true;
    s.recorder.ui.page = crate::recorder_ui::Page::Recent;
    s.recorder.ui.recent_index = 0;
    s.recorder.ui.focus = "recent.0".into();
    load_recent(s);
}

pub fn retry_transcript(s: &mut State) {
    let Some(id) = s.recorder.recording.clone() else { return };
    let body = json!({"scope": "failed"});
    net::send::<State>(&s.handle, "POST", format!("/api/recordings/{id}/transcript/retry"), Some(body),
        |s: &mut State, r: Result<Value, String>, _: &mut rune::Tx| {
            match r {
                Ok(_) => { s.notice = Some("Retry requested".into()); }
                Err(e) => { s.recorder.error = Some(e); }
            }
            s.model.bump();
        });
}

pub fn request_delete(s: &mut State) {
    if !s.recorder.phase.active() {
        let id = if s.recorder.ui.page == crate::recorder_ui::Page::Recent {
            s.recorder.recent.get(s.recorder.ui.recent_index)
                .and_then(|r| r.get("id").and_then(Value::as_str)).map(str::to_owned)
        } else { s.recorder.selected_recent.clone().or_else(|| s.recorder.recording.clone()) };
        if let Some(id) = id { s.recorder.confirm_delete = Some(id); return; }
    }
    s.notice = Some("Stop the recording before deleting it.".into());
}

pub fn cancel_delete(s: &mut State) { s.recorder.confirm_delete = None; }

pub fn confirm_delete(s: &mut State) {
    let Some(id) = s.recorder.confirm_delete.take() else { return };
    net::send::<State>(&s.handle, "DELETE", format!("/api/recordings/{id}"), None,
        move |s: &mut State, r: Result<Value, String>, _: &mut rune::Tx| {
            match r {
                Ok(_) => {
                    if s.recorder.recording.as_deref() == Some(id.as_str()) {
                        s.recorder.recording = None; s.recorder.phase = Phase::Idle;
                        s.recorder.core_capture = None; s.recorder.core_active = false;
                        s.recorder.core_complete = false; s.recorder.core_reason = None;
                    }
                    if s.recorder.selected_recent.as_deref() == Some(id.as_str()) { s.recorder.selected_recent = None; }
                    s.recorder.recent.retain(|r| r.get("id").and_then(Value::as_str) != Some(id.as_str()));
                    let last = s.recorder.recent.len().saturating_sub(1);
                    s.recorder.ui.recent_index = s.recorder.ui.recent_index.min(last);
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(store) = store() { let _ = store.remove(&id); }
                    s.notice = Some("Recording deleted".into());
                }
                Err(e) => s.notice = Some(if e.contains("recording_export_active") {
                    crate::commands::ui_text("recorder.delete.busy", &[])
                } else { format!("Delete recording: {e}") }),
            }
            s.model.bump();
        });
}

pub fn export_recording(s: &mut State, id: &str, title: &str, audio: bool) {
    let done = |s: &mut State, result: Result<String, String>, _: &mut rune::Tx| {
        s.notice = Some(match result {
            Ok(path) if cfg!(target_arch = "wasm32") => format!("Downloaded {}", path.rsplit('/').next().unwrap_or(&path)),
            Ok(path) => format!("Saved to {path}"),
            Err(error) => error,
        });
        s.model.bump();
    };
    if audio { crate::file_export::save_recording_audio(&s.handle, id, title, done); }
    else { crate::file_export::save_recording_transcript(&s.handle, id, title, done); }
}

pub fn command(s: &mut State, id: &str, tx: &mut rune::Tx) -> bool {
    match id {
        "recorder.open" => { open(s); crate::recorder_ui::focus_default(s, tx); true }
        "recorder.start" => {
            if s.recorder.ui.page == crate::recorder_ui::Page::Recent {
                s.recorder.ui.page = crate::recorder_ui::Page::Recorder;
            }
            start(s);
            crate::recorder_ui::focus_default(s, tx);
            true
        }
        "recorder.stop" => { stop(s); crate::recorder_ui::focus_default(s, tx); true }
        "recorder.minimize" => { crate::recorder_ui::minimize(s, tx); true }
        "recorder.copy_transcript" => { copy_transcript(s, tx); true }
        "recorder.export_audio" | "recorder.export_transcript" => {
            if let Some(recording) = s.recorder.recording.clone() {
                let title = s.recorder.recent.iter().find(|r| r.get("id").and_then(Value::as_str) == Some(&recording))
                    .and_then(|r| r.get("title")).and_then(Value::as_str).unwrap_or("recording").to_owned();
                export_recording(s, &recording, &title, id == "recorder.export_audio");
            }
            true
        }
        "recorder.back" => { s.recorder.player.stop(); s.recorder.ui.selected_detail = None; crate::recorder_ui::focus_default(s, tx); true }
        "recorder.toggle_playback" => { s.recorder.player.toggle(); s.model.bump(); true }
        "recorder.seek_back" | "recorder.seek_forward" => {
            let step = u64::from(s.recorder.player.sample_rate()) * 5;
            let pos = s.recorder.player.position_samples();
            let sample = if id == "recorder.seek_back" { pos.saturating_sub(step) } else { pos.saturating_add(step) };
            crate::recorder_ui::detail_seek(s, sample, tx);
            true
        }
        "recorder.recent" => { show_recent(s); crate::recorder_ui::focus_default(s, tx); true }
        "recorder.recover" => { recover(s); crate::recorder_ui::focus_default(s, tx); true }
        "recorder.retry" => { retry_transcript(s); true }
        "recorder.delete" => {
            request_delete(s);
            if s.recorder.confirm_delete.is_some() { tx.focus_when_shown("recorder-delete-cancel", true); }
            else { crate::recorder_ui::focus_default(s, tx); }
            true
        }
        "recorder.delete_confirm" => { confirm_delete(s); true }
        "recorder.delete_cancel" => { cancel_delete(s); true }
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
        if let Err(e) = run { handle_run.update(move |s: &mut State, _| { s.recorder.error = Some(e); interrupt(s); s.model.bump(); }); }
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
    fn queued_recovery_seals_final_count_before_uploads_and_rejects_gaps() {
        use nexus_recorder_spool::RecoveryAction;
        let chunk = |seq, start| Chunk { seq, start, samples: 10, bytes: vec![0; 20], sha256: nexus_recorder_spool::sha256_hex(&[0; 20]), attempts: 0, persisted: true };
        let queue = VecDeque::from([chunk(0, 0), chunk(1, 10), chunk(2, 20)]);
        let actions = reconcile_queued_chunks(&queue, 10, 1, false, None, "id", "client", "token").unwrap();
        assert!(matches!(&actions[0], RecoveryAction::Seal { final_sample_count: 30, .. }));
        assert!(matches!(&actions[1], RecoveryAction::Upload { sequence: 1, start: 10, .. }));
        assert!(matches!(&actions[2], RecoveryAction::Upload { sequence: 2, start: 20, .. }));
        assert!(reconcile_queued_chunks(&queue, 15, 1, false, None, "id", "client", "token").is_err());
        assert!(reconcile_queued_chunks(&queue, 10, 1, true, None, "id", "client", "token").is_err());
        assert_eq!(reconcile_queued_chunks(&queue, 10, 1, true, Some(30), "id", "client", "token").unwrap().len(), 2);
        assert!(reconcile_queued_chunks(&queue, 10, 1, false, Some(40), "id", "client", "token").is_err());
        assert!(reconcile_queued_chunks(&queue, 30, 3, true, None, "id", "client", "token").unwrap().is_empty());
        let mut pending = queue.clone();
        pending[1].persisted = false;
        assert!(reconcile_queued_chunks(&pending, 10, 1, false, None, "id", "client", "token").is_err());
        pending[1].persisted = true;
        pending[1].bytes[0] = 1;
        assert!(reconcile_queued_chunks(&pending, 10, 1, false, None, "id", "client", "token").is_err());
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rune-recorder-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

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
    fn clock_and_phase_words() {
        assert_eq!(clock(65.0), "01:05");
        assert_eq!(clock(3_665.0), "1:01:05");
        assert!(Phase::Recording.active());
        assert_eq!(Phase::Idle.word(), "Not recording");
        assert_eq!(nexus_recorder_spool::SpoolApp::Rune.as_str(), "rune");
    }

    #[test]
    fn pcm16_rounds_like_nsh() {
        assert_eq!(pcm16(&[1.0, -1.0, 0.0]), vec![0xff, 0x7f, 0x00, 0x80, 0x00, 0x00]);
        assert_eq!(pcm16(&[f32::NAN]), vec![0x00, 0x00]);
    }

    #[test]
    fn one_hour_of_synthetic_audio_streams_through_the_durable_spool() {
        let home = scratch("hour");
        let store = nexus_recorder_spool::SpoolStore::new(&home).unwrap();
        let mut spool = store.create(nexus_recorder_spool::SpoolMeta::new(
            "b".repeat(32), "rune-test", 1, "x".repeat(43), Some("s".into()))
            .with_app(nexus_recorder_spool::SpoolApp::Rune)).unwrap();
        let mut accepted = 0u64;
        let mut acked = 0u64;
        let chunks = 3_600u64;
        for seq in 0..chunks {
            // One second of a generated tone, encoded and committed exactly as capture does.
            let samples: Vec<f32> = (0..CHUNK_SAMPLES).map(|i| ((i + seq) as f32 / 97.0).sin() * 0.2).collect();
            let body = pcm16(&samples);
            let hash = nexus_recorder_spool::sha256_hex(&body);
            spool.append_chunk(seq, accepted, CHUNK_SAMPLES, &body, &hash).unwrap();
            accepted += CHUNK_SAMPLES;
            acked = accepted;
            spool.acknowledge(acked, seq + 1).unwrap();
        }
        assert_eq!(accepted, 57_600_000);
        assert_eq!(spool.meta().durable_offset, accepted);
        assert_eq!(spool.meta().accepted_samples, accepted);
        assert_eq!(spool.chunks().unwrap().len(), 0);
        drop(spool);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn interrupted_spool_reconciles_contiguous_prefix_and_reports_the_tail() {
        let home = scratch("recover");
        let store = nexus_recorder_spool::SpoolStore::new(&home).unwrap();
        let id = "a".repeat(32);
        let mut spool = store.create(nexus_recorder_spool::SpoolMeta::new(
            id.clone(), "rune-test", 1, "x".repeat(43), Some("s".into()))
            .with_app(nexus_recorder_spool::SpoolApp::Rune)).unwrap();
        let first = pcm16(&vec![0.1; 16_000]);
        let second = pcm16(&vec![-0.1; 16_000]);
        spool.append_chunk(0, 0, 16_000, &first, &nexus_recorder_spool::sha256_hex(&first)).unwrap();
        spool.append_chunk(1, 16_000, 16_000, &second, &nexus_recorder_spool::sha256_hex(&second)).unwrap();
        spool.mark_interrupted(Some(40_000), Some(40_000)).unwrap();
        drop(spool);
        let mut reopened = store.open(&id).unwrap();
        assert_eq!(reopened.meta().state, nexus_recorder_spool::SpoolState::Interrupted);
        let plan = reopened.reconcile(Some(nexus_recorder_spool::ServerBaseline {
            durable_offset: 0, next_sequence: 0, final_sample_count: None, sealed: false,
        })).unwrap();
        assert!(plan.conflicts.is_empty(), "{:?}", plan.conflicts);
        assert_eq!(plan.uploads.len(), 2);
        assert!(plan.needs_seal);
        assert_eq!(plan.actions().len(), 3);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn segment_revisions_replace_only_the_same_segment_and_ignore_stale_updates() {
        let mut r = Recorder::default();
        apply_segment(&mut r, &serde_json::json!({"segment_id": 2, "revision": 1, "start": 8000, "end": 16000, "status": "provisional", "text": "hello"}));
        apply_segment(&mut r, &serde_json::json!({"segment_id": 1, "revision": 1, "start": 0, "end": 8000, "status": "final", "text": "first"}));
        assert_eq!(r.transcript.len(), 2);
        assert_eq!(r.transcript[0].text, "first", "rows are ordered by sample position");
        apply_segment(&mut r, &serde_json::json!({"segment_id": 2, "revision": 2, "start": 8000, "end": 16000, "status": "final", "text": "hello world"}));
        assert_eq!(r.transcript[1].text, "hello world");
        assert!(!r.transcript[1].provisional);
        apply_segment(&mut r, &serde_json::json!({"segment_id": 2, "revision": 1, "start": 8000, "end": 16000, "status": "provisional", "text": "old"}));
        assert_eq!(r.transcript[1].text, "hello world", "a stale revision cannot replace newer text");
    }

    #[test]
    fn pending_start_is_persisted_before_create_and_recovered_by_key() {
        let home = scratch("pending");
        let store = nexus_recorder_spool::SpoolStore::new(&home).unwrap();
        let guard = store.begin_pending_start_as(nexus_recorder_spool::SpoolApp::Rune, "rk-abc",
            nexus_recorder_spool::Secret::new("x".repeat(43)), "rune-test", None).unwrap();
        assert_eq!(store.pending_start_ids().unwrap(), vec!["rk-abc".to_owned()]);
        guard.finish().unwrap();
        assert!(store.pending_start_ids().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(home);
    }
}
