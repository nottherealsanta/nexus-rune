//! GPT-Live call audio (docs/manager.md §GPT-Live): Core owns the WebRTC call; this module moves raw
//! PCM16 mono 24 kHz both ways over `/api/manager/live/audio`, captures the microphone and plays the
//! voice's speech. It also keeps the call's measured levels and the mute/flush controls.
//!
//! Native and browser differ only in their sockets and devices. iOS still reports the audio unavailable
//! (the mobile scope does not include iOS call audio). No call is verified against the real service.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const RATE: u32 = 24_000;
/// One 20 ms frame at 24 kHz.
pub const FRAME: usize = 480;
/// A wake acknowledgement is playing: drop Manager-call microphone frames instead of sending
/// them, and count what was dropped.
pub(crate) struct MicHold {
    active: AtomicBool,
    dropped: AtomicU64,
}

impl MicHold {
    const fn new() -> Self {
        Self { active: AtomicBool::new(false), dropped: AtomicU64::new(0) }
    }
    fn set(&self, active: bool) {
        self.active.store(active, Ordering::SeqCst);
    }
    fn active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }
    /// True when a frame may be sent; otherwise counts it as dropped.
    fn allow(&self) -> bool {
        if self.active() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            false
        } else {
            true
        }
    }
    #[cfg_attr(not(test), allow(dead_code))]
    fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

static WAKE_ACK_HOLD: MicHold = MicHold::new();

/// Hold (or release) the Manager call's microphone while the wake acknowledgement plays.
pub(crate) fn set_wake_ack_hold(active: bool) {
    WAKE_ACK_HOLD.set(active);
}

/// How long after detection the call's VPIO engine must be up to take the acknowledgement.
pub(crate) const WAKE_ACK_TIMEOUT: Duration = Duration::from_secs(3);
/// Samples per scheduling step (200 ms at 24 kHz) pushed into the call engine's player.
const WAKE_ACK_CHUNK: usize = RATE as usize / 5;

/// The acknowledgement fetched at detection and played by the Manager call's VPIO engine player
/// once it is up. Pure state machine with an injectable clock so routing and the 3 s timeout are
/// testable without audio devices.
pub(crate) struct WakeAckRelay {
    state: Mutex<WakeAckState>,
}

struct WakeAckState {
    active: bool,
    detected_at: Option<Instant>,
    deadline: Option<Instant>,
    samples: VecDeque<f32>,
    total_samples: u64,
    complete: bool,
    text: String,
    engine_seen: bool,
    routed: bool,
    routed_at: Option<Instant>,
}

impl WakeAckState {
    const fn new() -> Self {
        Self {
            active: false,
            detected_at: None,
            deadline: None,
            samples: VecDeque::new(),
            total_samples: 0,
            complete: false,
            text: String::new(),
            engine_seen: false,
            routed: false,
            routed_at: None,
        }
    }
    fn take_chunk(&mut self) -> Option<Vec<f32>> {
        if self.samples.is_empty() { return None; }
        let n = self.samples.len().min(WAKE_ACK_CHUNK);
        Some(self.samples.drain(..n).collect())
    }
    fn timeout_reason(&self, now: Instant) -> Option<String> {
        let detected = self.detected_at?;
        let late_ms = now.saturating_duration_since(detected).as_secs_f64() * 1000.0;
        let deadline = self.deadline?;
        if now >= deadline { Some(format!("reason=call_engine_not_ready elapsed_ms={late_ms:.0}")) } else { None }
    }
}

/// What the call's audio loop should do with the wake acknowledgement this tick.
pub(crate) enum WakeAckPoll {
    None,
    /// Schedule these 24 kHz mono samples on the call engine's player now.
    Schedule(Vec<f32>),
    /// Playback is over: the full phrase was scheduled and the engine finished playing it.
    Done { text: String, start_ms: f64, audio_ms: f64, wall_ms: f64 },
    /// The acknowledgement was abandoned before it could be played.
    Dropped(String),
}

impl WakeAckRelay {
    const fn new() -> Self {
        Self { state: Mutex::new(WakeAckState::new()) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, WakeAckState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Begin a new acknowledgement: it must be routed to the call engine before `deadline`.
    pub(crate) fn begin(&self, detected_at: Instant, deadline: Instant) {
        let mut state = self.lock();
        *state = WakeAckState::new();
        state.active = true;
        state.detected_at = Some(detected_at);
        state.deadline = Some(deadline);
    }

    /// Buffer more of the fetched phrase (24 kHz mono). Returns a drop reason if the deadline passed.
    pub(crate) fn push(&self, now: Instant, samples: &[f32]) -> Option<String> {
        let mut state = self.lock();
        if !state.active { return None; }
        if !state.engine_seen && !state.routed && let Some(reason) = state.timeout_reason(now) {
            state.active = false;
            return Some(reason);
        }
        state.total_samples += samples.len() as u64;
        state.samples.extend(samples.iter().copied());
        None
    }

    /// The fetch ended; all PCM for the phrase is buffered.
    pub(crate) fn finish(&self, text: String) {
        let mut state = self.lock();
        if !state.active { return; }
        if !text.is_empty() { state.text = text; }
        state.complete = true;
    }

    /// Fetch failed / disabled / parse error: nothing will play.
    pub(crate) fn abort(&self, reason: &str) -> Option<String> {
        let mut state = self.lock();
        if !state.active { return None; }
        state.active = false;
        Some(reason.to_owned())
    }

    /// Watchdog: drop the phrase if the call engine did not start playing it within 3 s.
    pub(crate) fn expire(&self, now: Instant) -> Option<String> {
        let mut state = self.lock();
        if !state.active || state.routed || state.engine_seen { return None; }
        if let Some(reason) = state.timeout_reason(now) {
            state.active = false;
            return Some(reason);
        }
        None
    }

    pub(crate) fn poll(&self, now: Instant, engine_busy: bool) -> WakeAckPoll {
        let mut state = self.lock();
        if !state.active { return WakeAckPoll::None; }
        if !state.routed {
            if !state.engine_seen {
                if let Some(reason) = state.timeout_reason(now) {
                    state.active = false;
                    return WakeAckPoll::Dropped(reason);
                }
                state.engine_seen = true;
            }
            if let Some(chunk) = state.take_chunk() {
                state.routed = true;
                state.routed_at = Some(now);
                return WakeAckPoll::Schedule(chunk);
            }
            if state.complete && state.total_samples == 0 {
                state.active = false;
                return WakeAckPoll::Dropped("reason=empty_ack".into());
            }
            return WakeAckPoll::None;
        }
        if let Some(chunk) = state.take_chunk() {
            return WakeAckPoll::Schedule(chunk);
        }
        if state.complete && !engine_busy {
            let started = state.routed_at.unwrap_or(now);
            let detected = state.detected_at.unwrap_or(started);
            let result = WakeAckPoll::Done {
                text: std::mem::take(&mut state.text),
                start_ms: started.saturating_duration_since(detected).as_secs_f64() * 1000.0,
                audio_ms: state.total_samples as f64 / RATE as f64 * 1000.0,
                wall_ms: now.saturating_duration_since(started).as_secs_f64() * 1000.0,
            };
            state.active = false;
            return result;
        }
        WakeAckPoll::None
    }
}

static WAKE_ACK_RELAY: WakeAckRelay = WakeAckRelay::new();

/// Start buffering the wake acknowledgement for the next Manager call engine (3 s timeout).
pub(crate) fn wake_ack_begin(detected_at: Instant) {
    WAKE_ACK_RELAY.begin(detected_at, detected_at + WAKE_ACK_TIMEOUT);
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn wake_ack_push(samples: &[f32]) {
    match WAKE_ACK_RELAY.push(Instant::now(), samples) {
        Some(reason) if !reason.is_empty() => crate::wake::wake_log(format!("ack dropped {reason}")),
        _ => {}
    }
}

pub(crate) fn wake_ack_finish(text: String) {
    WAKE_ACK_RELAY.finish(text);
}

pub(crate) fn wake_ack_abort(reason: &str) {
    if let Some(reason) = WAKE_ACK_RELAY.abort(reason) {
        crate::wake::wake_log(format!("ack dropped reason={reason}"));
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn wake_ack_expire() {
    if let Some(reason) = WAKE_ACK_RELAY.expire(Instant::now()) {
        crate::wake::wake_log(format!("ack dropped {reason}"));
    }
}

pub(crate) fn wake_ack_poll(now: Instant, engine_busy: bool) -> WakeAckPoll {
    WAKE_ACK_RELAY.poll(now, engine_busy)
}

/// Raw PCM16 little-endian mono, both directions.
pub fn to_pcm16(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

pub fn from_pcm16(bytes: &[u8]) -> Vec<f32> {
    bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect()
}

/// Collects arbitrary microphone chunks into 20 ms PCM16 frames.
#[derive(Default)]
pub struct Framer {
    pending: Vec<f32>,
}

impl Framer {
    /// Returns every complete 20 ms frame; a short tail stays for the next push.
    pub fn push(&mut self, samples: &[f32]) -> Vec<Vec<u8>> {
        self.pending.extend_from_slice(samples);
        let mut out = Vec::new();
        while self.pending.len() >= FRAME {
            let frame: Vec<f32> = self.pending.drain(..FRAME).collect();
            out.push(to_pcm16(&frame));
        }
        out
    }
}

/// A simple decimator for the microphone's native rate to 24 kHz.
pub struct Downsample {
    from: u32,
    at: f32,
}

impl Downsample {
    pub fn new(from: u32) -> Self { Downsample { from: from.max(1), at: 0.0 } }
    pub fn push(&mut self, samples: &[f32]) -> Vec<f32> {
        if self.from == RATE { return samples.to_vec(); }
        let step = self.from as f32 / RATE as f32;
        let mut out = Vec::new();
        while self.at < samples.len() as f32 {
            let i = self.at as usize;
            out.push(samples.get(i).copied().unwrap_or(0.0));
            self.at += step;
        }
        self.at -= samples.len() as f32;
        if self.at < 0.0 { self.at = 0.0; }
        out
    }
}

/// Shared, lock-free levels read by the wave field.
#[derive(Default)]
pub struct Levels {
    mic: AtomicU32,
    speech: AtomicU32,
}

impl Levels {
    pub fn mic(&self) -> f32 { (f32::from_bits(self.mic.load(Ordering::Relaxed)) * 5.0).clamp(0.0, 1.0) }
    pub fn speech(&self) -> f32 { (f32::from_bits(self.speech.load(Ordering::Relaxed)) * 5.0).clamp(0.0, 1.0) }
    fn set_mic(&self, samples: &[f32]) { self.mic.store(rms(samples).to_bits(), Ordering::Relaxed); }
    fn set_speech(&self, samples: &[f32]) { self.speech.store(rms(samples).to_bits(), Ordering::Relaxed); }
}

fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() { return 0.0; }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

#[derive(Clone)]
struct Shared {
    stop: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    flush: Arc<AtomicBool>,
    levels: Arc<Levels>,
}

impl Shared {
    fn new() -> Self {
        Shared { stop: Arc::default(), muted: Arc::default(), flush: Arc::default(), levels: Arc::default() }
    }
}

/// Open the running call's audio for this stream. Success/failure lands on the open call through the
/// app handle; a socket that closes on its own is reported as `manager::live_lost`.
pub fn start(handle: rune::AppHandle<crate::app::State>, url: String) {
    stop();
    let shared = Shared::new();
    platform::start(handle, url, shared);
}

pub fn stop() { platform::stop(); }
pub fn is_open() -> bool { platform::is_open() }
pub fn set_muted(muted: bool) { platform::set_muted(muted); }
pub fn interrupt() { platform::interrupt(); }
pub fn levels() -> (f32, f32) { platform::levels() }

/// Append one `[wake]` diagnostic line to the same persistent log as `[manager-audio]`.
pub(crate) fn log_wake(line: &str) {
    if cfg!(test) { return; }
    platform::log_wake(line);
}

/// Core's text control frame: the model interrupted, so queued playback is dropped.
pub fn text_clears_output(text: &str) -> bool { text.trim() == "clear" }

/// Core's text control frame: overlap was a backchannel/noise, so playback un-ducks.
pub fn text_resumes_output(text: &str) -> bool { text.trim() == "resume" }

/// Local speech onset/hold thresholds on the macOS VPIO path: the steady residual echo with
/// VPIO enabled measured ~0.016 RMS (~2.5x below the open threshold), while close speech is
/// typically 0.05+ RMS. Mic frames always stream to Core; these only drive client ducking.
pub(crate) const VPIO_GATE_OPEN_RMS: f32 = 0.03;
pub(crate) const VPIO_GATE_HOLD_RMS: f32 = 0.018;

/// Which audio path a Manager call uses for capture and playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallAudioPath {
    /// macOS AVAudioEngine voice processing; local speech ducks playback through the VPIO threshold.
    VoiceProcessing,
    /// rune_media devices; local speech ducks playback through the software threshold.
    GatedFallback,
}

impl CallAudioPath {
    pub(crate) fn select(voice_processing_active: bool) -> Self {
        if voice_processing_active { Self::VoiceProcessing } else { Self::GatedFallback }
    }

    pub(crate) fn barge_rms(self) -> f32 {
        match self {
            Self::VoiceProcessing => VPIO_GATE_OPEN_RMS,
            Self::GatedFallback => 0.03,
        }
    }

    pub(crate) fn hold_rms(self) -> f32 {
        match self {
            Self::VoiceProcessing => VPIO_GATE_HOLD_RMS,
            Self::GatedFallback => 0.018,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::VoiceProcessing => "AVAudioEngine voice-processing + EchoGate (VPIO threshold)",
            Self::GatedFallback => "rune_media with EchoGate",
        }
    }
}

/// Pure recovery logic for the call's audio output, kept free of rune-media so it can be tested.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod output_watch {
    use super::{Duration, Instant};

    /// How long the output may accept nothing while speech is queued before it is reopened.
    pub(crate) const STALL_AFTER: Duration = Duration::from_millis(1500);
    /// An empty speech queue this long can leave the device starved; play again on the next push.
    pub(crate) const IDLE_REPLAY_AFTER: Duration = Duration::from_millis(1000);
    /// Reopen attempts allowed within one call before the call reports a visible audio error.
    pub(crate) const MAX_REOPENS: u32 = 5;

    /// What the call loop should do about the output's health.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) enum OutputAction {
        /// Reopen budget is spent: finish the call with this visible error.
        GiveUp(String),
        /// Drop and reopen the output; carries the reason for the log line.
        Reopen(String),
    }

    /// Tracks push progress, stalls and the reopen budget for one call's output.
    pub(crate) struct OutputWatch {
        max_reopens: u32,
        reopens: u32,
        last_progress: Instant,
        empty_since: Option<Instant>,
    }

    impl OutputWatch {
        pub(crate) fn new(now: Instant, max_reopens: u32) -> Self {
            OutputWatch { max_reopens, reopens: 0, last_progress: now, empty_since: Some(now) }
        }

        /// Record frames the output accepted; progress resets the stall clock.
        pub(crate) fn accepted(&mut self, frames: u64, now: Instant) {
            if frames > 0 { self.last_progress = now; }
        }

        /// Note the speech queue's length; returns true when a queue that was empty for longer
        /// than `IDLE_REPLAY_AFTER` received new work, so the caller calls `play()` again.
        pub(crate) fn note_speech(&mut self, now: Instant, speech_len: usize) -> bool {
            if speech_len == 0 {
                if self.empty_since.is_none() { self.empty_since = Some(now); }
                return false;
            }
            match self.empty_since.take() {
                Some(since) if now.saturating_duration_since(since) > IDLE_REPLAY_AFTER => true,
                _ => false,
            }
        }

        /// A stall is no accepted progress for `STALL_AFTER` while speech is queued and the ring
        /// has no free frames.
        pub(crate) fn stalled(&self, now: Instant, speech_len: usize, free_frames: usize) -> bool {
            speech_len > 0
                && free_frames == 0
                && now.saturating_duration_since(self.last_progress) > STALL_AFTER
        }

        /// Spend one reopen attempt for `reason`, or give up once the budget is spent.
        pub(crate) fn recover(&mut self, now: Instant, reason: &str) -> OutputAction {
            if self.reopens >= self.max_reopens {
                return OutputAction::GiveUp(format!(
                    "The call's audio output stopped playing ({reason}) after {} reopen attempts.",
                    self.reopens
                ));
            }
            self.reopens += 1;
            self.last_progress = now;
            OutputAction::Reopen(format!("{reason} (reopen {}/{})", self.reopens, self.max_reopens))
        }

        /// Reset the progress clock after a fresh output was opened.
        pub(crate) fn reopened(&mut self, now: Instant) {
            self.last_progress = now;
        }
    }
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod jitter {
    use super::{Duration, Instant};

    /// Samples to buffer before starting a reply, so real-time packets do not starve the ring.
    pub(crate) const PREBUFFER: usize = 7200;
    /// A packet gap this long with speech queued primes a short reply.
    pub(crate) const GAP_PRIME_AFTER: Duration = Duration::from_millis(250);

    /// Gates pushes into the output so each reply starts from a buffered ring.
    pub(crate) struct Jitter {
        primed: bool,
        pushed: bool,
        last_packet: Instant,
    }

    impl Jitter {
        pub(crate) fn new(now: Instant) -> Self {
            Jitter { primed: false, pushed: false, last_packet: now }
        }

        pub(crate) fn packet_arrived(&mut self, now: Instant) {
            self.last_packet = now;
        }

        pub(crate) fn is_primed(&self) -> bool {
            self.primed
        }

        /// `Some(flush)` only on the transition to primed; a resume flushes only once the ring
        /// has fully drained, so a flush cannot discard queued ring frames.
        pub(crate) fn ready(&mut self, now: Instant, speech_len: usize, ring_drained: bool) -> Option<bool> {
            if self.primed {
                return Some(false);
            }
            if speech_len == 0 {
                return None;
            }
            let buffered = speech_len >= PREBUFFER;
            let gap = now.saturating_duration_since(self.last_packet) >= GAP_PRIME_AFTER;
            if buffered || gap {
                self.primed = true;
                Some(self.pushed && ring_drained)
            } else {
                None
            }
        }

        pub(crate) fn note_push(&mut self) {
            self.pushed = true;
        }

        /// The output drained or underran: wait for the next reply to prebuffer again.
        pub(crate) fn reset(&mut self) {
            self.primed = false;
        }

        /// A reopened output is fresh: unprimed with no push yet.
        pub(crate) fn reopened(&mut self, now: Instant) {
            self.primed = false;
            self.pushed = false;
            self.last_packet = now;
        }
    }
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod echo_gate {
    use super::{rms, Duration, Instant};

    /// Three consecutive frames this loud start local speech.
    pub(crate) const BARGE_RMS: f32 = 0.03;
    /// While speech is active, frames above this keep it open.
    pub(crate) const BARGE_HOLD_RMS: f32 = 0.018;
    /// Hangover after the last holding frame before local speech ends.
    pub(crate) const LOCAL_HANGOVER: Duration = Duration::from_millis(300);
    /// Local barge fallback: sustained speech this long stops playback and posts cancel.
    pub(crate) const LOCAL_STOP_AFTER: Duration = Duration::from_millis(600);
    /// Ducked assistant playback gain while the user may be taking the floor.
    pub(crate) const DUCK_GAIN: f32 = 0.25;
    /// A recent accepted output push keeps the model considered audible.
    pub(crate) const PUSH_TAIL: Duration = Duration::from_millis(250);
    const BARGE_FRAMES: u32 = 3;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub(crate) struct GateOutcome {
        /// Mic frames always pass to Core now; kept for the call loop's log shape.
        pub(crate) pass: bool,
        /// This frame started local speech during playback: duck immediately.
        pub(crate) duck_onset: bool,
        /// Local speech ended (or playback stopped): un-duck.
        pub(crate) duck_release: bool,
        /// Sustained local speech outlived the Core response window: stop/cancel locally.
        pub(crate) local_stop: bool,
        /// Local speech is active on this frame.
        pub(crate) speech: bool,
    }

    /// Local speech detector plus duck/cancel state machine. Never gates the microphone: every
    /// real frame still goes to Core (VPIO cancels the assistant's echo).
    pub(crate) struct EchoGate {
        last_push: Option<Instant>,
        loud_run: u32,
        in_speech: bool,
        last_loud: Option<Instant>,
        ducking: bool,
        duck_started: Option<Instant>,
        suppressed: bool,
        open_rms: f32,
        hold_rms: f32,
    }

    impl EchoGate {
        pub(crate) fn new() -> Self {
            Self::with_thresholds(BARGE_RMS, BARGE_HOLD_RMS)
        }

        pub(crate) fn with_thresholds(open_rms: f32, hold_rms: f32) -> Self {
            EchoGate {
                last_push: None,
                loud_run: 0,
                in_speech: false,
                last_loud: None,
                ducking: false,
                duck_started: None,
                suppressed: false,
                open_rms,
                hold_rms,
            }
        }

        /// Core answered this overlap (clear or resume): un-duck and ignore the cooldown timer
        /// until the current local utterance ends.
        pub(crate) fn core_answered(&mut self) {
            self.ducking = false;
            self.duck_started = None;
            self.suppressed = true;
        }

        /// Record an accepted push into the output ring.
        pub(crate) fn accepted(&mut self, now: Instant) {
            self.last_push = Some(now);
        }

        pub(crate) fn audible(
            &self,
            now: Instant,
            speech_len: usize,
            free_frames: usize,
            capacity_frames: usize,
        ) -> bool {
            speech_len > 0
                || free_frames < capacity_frames
                || self
                    .last_push
                    .is_some_and(|at| now.saturating_duration_since(at) < PUSH_TAIL)
        }

        /// Process one 20 ms mic frame; the frame itself always streams to Core.
        pub(crate) fn frame(
            &mut self,
            now: Instant,
            samples: &[f32],
            speech_len: usize,
            free_frames: usize,
            capacity_frames: usize,
        ) -> GateOutcome {
            let audible = self.audible(now, speech_len, free_frames, capacity_frames);
            self.frame_audible(now, samples, audible)
        }

        pub(crate) fn frame_audible(
            &mut self,
            now: Instant,
            samples: &[f32],
            audible: bool,
        ) -> GateOutcome {
            let level = rms(samples);
            if !self.in_speech {
                if level >= self.open_rms {
                    self.loud_run += 1;
                    if self.loud_run >= BARGE_FRAMES {
                        self.in_speech = true;
                        self.last_loud = Some(now);
                    }
                } else {
                    self.loud_run = 0;
                }
            } else if level >= self.hold_rms {
                self.last_loud = Some(now);
            } else if self
                .last_loud
                .is_none_or(|at| now.saturating_duration_since(at) >= LOCAL_HANGOVER)
            {
                self.in_speech = false;
                self.loud_run = 0;
                self.last_loud = None;
            }
            if !self.in_speech {
                self.suppressed = false;
            }
            let speech = self.in_speech;
            let mut duck_onset = false;
            let mut duck_release = false;
            let mut local_stop = false;
            if audible && speech && !self.suppressed {
                if !self.ducking {
                    self.ducking = true;
                    self.duck_started = Some(now);
                    duck_onset = true;
                }
                if self
                    .duck_started
                    .is_some_and(|at| now.saturating_duration_since(at) >= LOCAL_STOP_AFTER)
                {
                    local_stop = true;
                    self.ducking = false;
                    self.duck_started = None;
                    self.suppressed = true;
                }
            } else if self.ducking {
                duck_release = true;
                self.ducking = false;
                self.duck_started = None;
            }
            GateOutcome { pass: true, duck_onset, duck_release, local_stop, speech }
        }
    }
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod platform {
    use super::*;
    use super::echo_gate::{DUCK_GAIN, EchoGate};
    use super::output_watch::{OutputAction, OutputWatch, MAX_REOPENS, STALL_AFTER};
    use super::jitter::Jitter;
    use std::fs::{File, OpenOptions};
    use std::io::{self, BufWriter, Write};
    use std::path::Path;
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    use tungstenite::stream::MaybeTlsStream;
    use tungstenite::{connect, Message, WebSocket};

    static LIVE: Mutex<Option<Shared>> = Mutex::new(None);

    pub fn is_open() -> bool { LIVE.lock().is_ok_and(|c| c.is_some()) }

    pub fn stop() {
        if let Some(shared) = LIVE.lock().ok().and_then(|mut c| c.take()) {
            shared.stop.store(true, Ordering::SeqCst);
        }
    }

    pub fn set_muted(muted: bool) {
        if let Some(shared) = LIVE.lock().ok().and_then(|c| c.as_ref().map(|x| x.muted.clone())) {
            shared.store(muted, Ordering::SeqCst);
        }
    }

    pub fn interrupt() {
        if let Some(shared) = LIVE.lock().ok().and_then(|c| c.as_ref().map(|x| x.flush.clone())) {
            shared.store(true, Ordering::SeqCst);
        }
    }

    pub fn levels() -> (f32, f32) {
        LIVE.lock().ok().and_then(|c| c.as_ref().map(|x| (x.levels.mic(), x.levels.speech()))).unwrap_or((0.0, 0.0))
    }

    pub fn start(handle: rune::AppHandle<crate::app::State>, url: String, shared: Shared) {
        let slot = shared.clone();
        if let Ok(mut live) = LIVE.lock() { *live = Some(shared); }
        std::thread::spawn(move || run(handle, url, slot));
    }

    fn open_call_output() -> Result<rune_media_av::AudioOutput, rune_media_av::AudioOutputError> {
        crate::open_audio_output(
            rune_media_av::AudioOutputSpec::new(rune_media_av::SampleFormat::F32, RATE, 1)
                .buffer_duration(Duration::from_millis(500)),
        )
    }

    const MAX_LOG_BYTES: usize = 5 * 1024 * 1024;

    /// Appends `[manager-audio]` diagnostics to `$NEXUS10_HOME/logs/rune-audio.log` (0600), rotating
    /// by truncating over 5 MB. Every IO error is ignored so logging never panics or blocks audio.
    pub(crate) struct AudioLog {
        writer: Option<BufWriter<File>>,
    }

    impl AudioLog {
        pub(crate) fn open() -> Self {
            let path = crate::net::home().join("logs").join("rune-audio.log");
            Self::open_at(&path)
        }

        pub(crate) fn open_at(path: &Path) -> Self {
            let file = (|| -> io::Result<File> {
                if let Some(dir) = path.parent() { std::fs::create_dir_all(dir)?; }
                #[cfg(unix)]
                let options = {
                    use std::os::unix::fs::OpenOptionsExt;
                    let mut o = OpenOptions::new();
                    o.create(true).append(true).mode(0o600);
                    o
                };
                #[cfg(not(unix))]
                let options = {
                    let mut o = OpenOptions::new();
                    o.create(true).append(true);
                    o
                };
                let file = options.open(path)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
                }
                Ok(file)
            })();
            AudioLog { writer: file.ok().map(BufWriter::new) }
        }

        fn write_line(&mut self, line: &str, flush: bool) {
            self.write_line_at(SystemTime::now(), line, flush);
        }

        pub(crate) fn write_line_at(&mut self, now: SystemTime, line: &str, flush: bool) {
            let Some(writer) = self.writer.as_mut() else { return };
            let text = format!("{} {}\n", iso_timestamp(now), line);
            let current = writer.get_ref().metadata().map(|m| m.len() as usize).unwrap_or(0);
            if current.saturating_add(writer.buffer().len()) > MAX_LOG_BYTES {
                let _ = writer.flush();
                let _ = writer.get_mut().set_len(0);
            }
            let _ = writer.write_all(text.as_bytes());
            if flush { let _ = writer.flush(); }
        }
    }

    /// Writes one `[wake]` line, flushed, to `$NEXUS10_HOME/logs/rune-audio.log`.
    pub(crate) fn log_wake(line: &str) {
        let full = if line.starts_with("[wake]") { line.to_owned() } else { format!("[wake] {line}") };
        eprintln!("{full}");
        let mut log = AudioLog::open();
        log.write_line(&full, true);
    }

    fn iso_timestamp(now: SystemTime) -> String {
        let since = now.duration_since(UNIX_EPOCH).unwrap_or_default();
        let secs = since.as_secs();
        let millis = since.subsec_millis();
        let days = (secs / 86_400) as i64;
        let rem = secs % 86_400;
        let (y, m, d) = civil_from_days(days);
        format!(
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z",
            rem / 3600, (rem % 3600) / 60, rem % 60,
        )
    }

    fn civil_from_days(z: i64) -> (i64, i64, i64) {
        let z = z + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = mp + if mp < 10 { 3 } else { -9 };
        let y = y + if m <= 2 { 1 } else { 0 };
        (y, m, d)
    }

    fn emit(log: &mut AudioLog, line: &str, flush: bool) {
        eprintln!("{line}");
        log.write_line(line, flush);
    }

    /// Counters for the `[manager-audio]` line; never holds audio content or URLs.
    struct CallStats {
        packets: u64,
        bytes: u64,
        samples: u64,
        accepted_frames: u64,
        pushes: u64,
        push_errors: u64,
        flush_errors: u64,
        gated_frames: u64,
        barge_opens: u64,
        local_cancels: u64,
        hold_dropped: u64,
        mic_chunks: u64,
        mic_samples: u64,
        sent_chunks: u64,
        first_mic: bool,
        first_sent: bool,
        first_packet: bool,
        last_error: Option<String>,
        last_log: Instant,
    }

    impl CallStats {
        fn new(now: Instant) -> Self {
            CallStats {
                packets: 0, bytes: 0, samples: 0, accepted_frames: 0, pushes: 0,
                push_errors: 0, flush_errors: 0, gated_frames: 0, barge_opens: 0, local_cancels: 0,
                hold_dropped: 0, mic_chunks: 0, mic_samples: 0, sent_chunks: 0,
                first_mic: false, first_sent: false, first_packet: false,
                last_error: None, last_log: now,
            }
        }

        fn note_mic(&mut self, samples: usize, log: &mut AudioLog, started: Instant, kind: &str) {
            self.mic_chunks += 1;
            self.mic_samples += samples as u64;
            if !self.first_mic {
                self.first_mic = true;
                emit(log, &format!("[manager-audio] first mic {kind} t={:.3}s samples={samples}",
                    started.elapsed().as_secs_f32()), true);
            }
        }

        fn note_sent(&mut self, bytes: usize, log: &mut AudioLog, started: Instant) {
            self.sent_chunks += 1;
            if !self.first_sent {
                self.first_sent = true;
                emit(log, &format!("[manager-audio] first audio packet sent t={:.3}s bytes={bytes}",
                    started.elapsed().as_secs_f32()), true);
            }
        }

        fn note_packet(&mut self, bytes: usize, log: &mut AudioLog, started: Instant) {
            if !self.first_packet {
                self.first_packet = true;
                emit(log, &format!("[manager-audio] first server packet t={:.3}s bytes={bytes}",
                    started.elapsed().as_secs_f32()), true);
            }
        }

        /// `AudioOutput::flush` returns no error; a flush that leaves the device lost is an error.
        fn flush(&mut self, out: &rune_media_av::AudioOutput, log: &mut AudioLog) {
            out.flush();
            if let rune_media_av::AudioOutputState::DeviceLost(why) = out.state() {
                self.flush_errors += 1;
                self.last_error = Some(format!("flush: {why}"));
                emit(log, &format!("[manager-audio] flush failed: state DeviceLost: {why}"), false);
            }
        }
    }

    /// Calls `play()` and reports the resulting state.
    fn play_output(
        out: &rune_media_av::AudioOutput,
        log: &mut AudioLog,
        last_state: &mut Option<rune_media_av::AudioOutputState>,
    ) -> rune_media_av::AudioOutputState {
        out.play();
        let state = out.state();
        if last_state.as_ref() != Some(&state) {
            emit(log, &format!("[manager-audio] play -> state={state:?}"), false);
            *last_state = Some(state.clone());
        }
        state
    }

    fn log_call_start(log: &mut AudioLog) {
        emit(log, "[manager-audio] call start url-host-redacted", true);
    }

    fn log_call_end(log: &mut AudioLog, stats: &CallStats, started: Instant) {
        emit(
            log,
            &format!(
                "[manager-audio] call end t={:.1}s packets={} bytes={} samples={} accepted_frames={} pushes={} push_errors={} flush_errors={} gated_frames={} barge_opens={} local_cancels={} hold_dropped={} mic_chunks={} mic_samples={} sent_chunks={} last_error={}",
                started.elapsed().as_secs_f32(),
                stats.packets, stats.bytes, stats.samples, stats.accepted_frames,
                stats.pushes, stats.push_errors, stats.flush_errors,
                stats.gated_frames, stats.barge_opens, stats.local_cancels,
                stats.hold_dropped, stats.mic_chunks, stats.mic_samples, stats.sent_chunks,
                stats.last_error.as_deref().unwrap_or("-"),
            ),
            true,
        );
    }

    fn log_output_device(log: &mut AudioLog, _out: &rune_media_av::AudioOutput) {
        emit(log, "[manager-audio] output device: unknown", true);
    }

    fn run(handle: rune::AppHandle<crate::app::State>, url: String, shared: Shared) {
        let finish = |why: Option<String>| {
            let stop = shared.stop.load(Ordering::SeqCst);
            handle.update(move |s: &mut crate::app::State, _: &mut rune::Tx| {
                if stop { crate::manager::live_stopped(s); } else { crate::manager::live_lost(s, why.unwrap_or_else(|| "The voice connection closed.".into())); }
            });
        };
        let started = Instant::now();
        let mut log = AudioLog::open();
        let mut stats = CallStats::new(started);
        log_call_start(&mut log);
        let connect_at = Instant::now();
        let (mut ws, _) = match connect(url) {
            Ok(v) => v,
            Err(e) => {
                log_call_end(&mut log, &stats, started);
                return finish(Some(format!("Could not open the call's audio connection: {e}")));
            }
        };
        emit(&mut log, &format!(
            "[manager-audio] ws connected t={:.3}s connect_ms={:.1}",
            started.elapsed().as_secs_f32(), connect_at.elapsed().as_secs_f64() * 1000.0), true);
        nonblocking(&mut ws);
        let mic_at = Instant::now();
        if shared.stop.load(Ordering::SeqCst) {
            let _ = ws.close(None);
            log_call_end(&mut log, &stats, started);
            return finish(None);
        }
        let mic = match crate::mic::acquire(crate::mic::MicOwner::ManagerLive) {
            Ok(guard) => guard,
            Err(e) => {
                log_call_end(&mut log, &stats, started);
                return finish(Some(format!("No microphone: {e}")));
            }
        };
        if shared.stop.load(Ordering::SeqCst) {
            drop(mic);
            let _ = ws.close(None);
            log_call_end(&mut log, &stats, started);
            return finish(None);
        }
        emit(&mut log, &format!(
            "[manager-audio] mic acquired t={:.3}s acquire_ms={:.1}",
            started.elapsed().as_secs_f32(), mic_at.elapsed().as_secs_f64() * 1000.0), true);
        #[cfg(target_os = "macos")]
        {
            let engine_at = Instant::now();
            match open_voice_engine() {
                Ok(engine) => {
                    let path = CallAudioPath::select(engine.voice_processing_enabled());
                    emit(&mut log, &format!(
                        "[manager-audio] audio path: {} t={:.3}s engine_ms={:.1}",
                        path.label(), started.elapsed().as_secs_f32(), engine_at.elapsed().as_secs_f64() * 1000.0), true);
                    run_voice_processing(handle, ws, shared, engine, mic, log, stats, started);
                    return;
                }
                Err(why) => {
                    emit(
                        &mut log,
                        &format!(
                            "[manager-audio] voice processing unavailable: {why}; audio path: {} (engine_ms={:.1})",
                            CallAudioPath::select(false).label(), engine_at.elapsed().as_secs_f64() * 1000.0,
                        ),
                        true,
                    );
                }
            }
        }
        let path = CallAudioPath::select(false);
        emit(&mut log, &format!("[manager-audio] audio path: {}", path.label()), true);
        wake_ack_abort("no_vpio_engine");
        let (mic_tx, mic_rx) = std::sync::mpsc::channel::<Vec<f32>>();
        let input = rune_media_av::AudioInputStream::open(
            rune_media_av::AudioInputConfig::new(48_000, 1)
                .buffer_duration(Duration::from_millis(500))
                .on_samples(move |chunk: &[f32]| { let _ = mic_tx.send(chunk.to_vec()); }),
        );
        let input = match input {
            Ok(v) => v,
            Err(e) => {
                log_call_end(&mut log, &stats, started);
                return finish(Some(format!("No microphone: {e}")));
            }
        };
        let mut out = match open_call_output() {
            Ok(v) => v,
            Err(e) => {
                log_call_end(&mut log, &stats, started);
                return finish(Some(format!("No audio output: {e}")));
            }
        };
        log_output_device(&mut log, &out);
        handle.update(|s: &mut crate::app::State, _: &mut rune::Tx| crate::manager::live_ready(s));

        let mut downsample = Downsample::new(input.sample_rate());
        let mut framer = Framer::default();
        let mut speech: std::collections::VecDeque<f32> = std::collections::VecDeque::new();
        let mut was_muted = false;
        let mut watch = OutputWatch::new(started, MAX_REOPENS);
        let mut jitter = Jitter::new(started);
        let mut echo = EchoGate::with_thresholds(path.barge_rms(), path.hold_rms());
        let mut duck_gain = 1.0f32;
        let mut last_play_state: Option<rune_media_av::AudioOutputState> = None;
        while !shared.stop.load(Ordering::SeqCst) {
            let muted = shared.muted.load(Ordering::SeqCst);
            if muted != was_muted {
                was_muted = muted;
                if ws.send(Message::text(if muted { "mute" } else { "unmute" })).is_err() { break; }
            }
            while let Ok(chunk) = mic_rx.try_recv() {
                if !WAKE_ACK_HOLD.allow() {
                    if stats.hold_dropped == 0 {
                        emit(&mut log, "[manager-audio] wake ack hold: dropping mic frames", true);
                    }
                    stats.hold_dropped += 1;
                    continue;
                }
                stats.note_mic(chunk.len(), &mut log, started, "chunk");
                let mono = downsample.push(&chunk);
                shared.levels.set_mic(&mono);
                if !muted {
                    for frame in framer.push(&mono) {
                        let samples = from_pcm16(&frame);
                        let outcome = echo.frame(
                            Instant::now(),
                            &samples,
                            speech.len(),
                            out.free_frames(),
                            out.capacity_frames(),
                        );
                        if outcome.duck_onset {
                            stats.barge_opens += 1;
                            duck_gain = DUCK_GAIN;
                            emit(&mut log, &format!("[manager-audio] duck gain={DUCK_GAIN:.2} path=fallback"), true);
                        }
                        if outcome.duck_release {
                            duck_gain = 1.0;
                            emit(&mut log, "[manager-audio] unduck local speech ended gain=1.00 path=fallback", true);
                        }
                        if outcome.local_stop {
                            let dropped = speech.len();
                            speech.clear();
                            stats.flush(&out, &mut log);
                            shared.levels.set_speech(&[]);
                            stats.local_cancels += 1;
                            duck_gain = 1.0;
                            emit(&mut log, &format!("[manager-audio] local barge clear source=client speech_samples={dropped} cancel=posted"), true);
                            let h = handle.clone();
                            h.update(|s: &mut crate::app::State, _: &mut rune::Tx| crate::manager::cancel_turn(s));
                        }
                        let bytes = frame.len();
                        if ws.send(Message::binary(frame)).is_err() { break; }
                        stats.note_sent(bytes, &mut log, started);
                    }
                }
            }
            if shared.flush.swap(false, Ordering::SeqCst) {
                speech.clear();
                stats.flush(&out, &mut log);
                shared.levels.set_speech(&[]);
            }
            loop {
                match ws.read() {
                    Ok(Message::Binary(bytes)) => {
                        stats.note_packet(bytes.len(), &mut log, started);
                        stats.packets += 1;
                        stats.bytes += bytes.len() as u64;
                        let samples = from_pcm16(&bytes);
                        stats.samples += samples.len() as u64;
                        shared.levels.set_speech(&samples);
                        speech.extend(samples);
                        jitter.packet_arrived(Instant::now());
                    }
                    Ok(Message::Text(text)) if text_clears_output(text.as_str()) => {
                        speech.clear();
                        stats.flush(&out, &mut log);
                        shared.levels.set_speech(&[]);
                        echo.core_answered();
                        duck_gain = 1.0;
                    }
                    Ok(Message::Text(text)) if text_resumes_output(text.as_str()) => {
                        echo.core_answered();
                        duck_gain = 1.0;
                        emit(&mut log, "[manager-audio] unduck source=server path=fallback", true);
                    }
                    Ok(Message::Close(_)) | Ok(Message::Ping(_)) | Ok(Message::Pong(_)) | Ok(Message::Text(_)) | Ok(Message::Frame(_)) => {}
                    Err(tungstenite::Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        log_call_end(&mut log, &stats, started);
                        return finish(None);
                    }
                }
            }
            let now = Instant::now();
            let mut recovery: Option<String> = None;
            for event in out.take_events() {
                emit(&mut log, &format!("[manager-audio] event {event:?}"), true);
                if matches!(event, rune_media_av::AudioEvent::Underrun) {
                    jitter.reset();
                }
                if let rune_media_av::AudioEvent::DeviceLost(why) = event {
                    recovery.get_or_insert_with(|| format!("output event DeviceLost: {why}"));
                }
            }
            if recovery.is_none() {
                match out.state() {
                    rune_media_av::AudioOutputState::DeviceLost(why) => {
                        recovery = Some(format!("output state DeviceLost: {why}"));
                    }
                    rune_media_av::AudioOutputState::Ended | rune_media_av::AudioOutputState::Draining if !speech.is_empty() => {
                        recovery = Some(format!("output state {:?} with speech queued", out.state()));
                    }
                    rune_media_av::AudioOutputState::Paused if !speech.is_empty() => {
                        play_output(&out, &mut log, &mut last_play_state);
                    }
                    _ => {}
                }
            }
            let mut replay = watch.note_speech(now, speech.len());
            if recovery.is_none() {
                while !speech.is_empty() {
                    let free = out.free_frames();
                    if free == 0 { break; }
                    if !jitter.is_primed() {
                        let ring_drained = free == out.capacity_frames();
                        match jitter.ready(now, speech.len(), ring_drained) {
                            None => break,
                            Some(flush) => {
                                emit(
                                    &mut log,
                                    &format!(
                                        "[manager-audio] resume: prebuffered={} flushed={flush}",
                                        speech.len(),
                                    ),
                                    false,
                                );
                                if flush {
                                    stats.flush(&out, &mut log);
                                    play_output(&out, &mut log, &mut last_play_state);
                                }
                            }
                        }
                    }
                    let n = speech.len().min(free).min(FRAME);
                    // Peek instead of draining: a failed push leaves the chunk queued for retry.
                    let chunk: Vec<f32> = speech.iter().take(n).map(|s| s * duck_gain).collect();
                    if replay {
                        play_output(&out, &mut log, &mut last_play_state);
                        replay = false;
                    }
                    match out.push_f32(&chunk) {
                        Ok(accepted) => {
                            speech.drain(..accepted);
                            jitter.note_push();
                            if accepted > 0 { echo.accepted(Instant::now()); }
                            stats.accepted_frames += accepted as u64;
                            stats.pushes += 1;
                            watch.accepted(accepted as u64, Instant::now());
                            if let rune_media_av::AudioOutputState::DeviceLost(why) =
                                play_output(&out, &mut log, &mut last_play_state)
                            {
                                recovery = Some(format!("output state DeviceLost after push: {why}"));
                                break;
                            }
                        }
                        Err(e) => {
                            stats.push_errors += 1;
                            stats.last_error = Some(format!("push: {e}"));
                            recovery = Some(format!("push failed: {e}"));
                            break;
                        }
                    }
                }
            }
            if speech.is_empty() && out.free_frames() == out.capacity_frames() {
                jitter.reset();
            }
            if recovery.is_none() && watch.stalled(Instant::now(), speech.len(), out.free_frames()) {
                recovery = Some(format!(
                    "no accepted progress for {} ms with {} frames queued and ring full",
                    STALL_AFTER.as_millis(), speech.len(),
                ));
            }
            if let Some(reason) = recovery {
                match watch.recover(Instant::now(), &reason) {
                    OutputAction::Reopen(label) => {
                        drop(out);
                        match open_call_output() {
                            Ok(fresh) => {
                                out = fresh;
                                watch.reopened(Instant::now());
                                jitter.reopened(Instant::now());
                                last_play_state = None;
                                emit(&mut log, &format!("[manager-audio] reopened output: {label}"), true);
                                log_output_device(&mut log, &out);
                            }
                            Err(e) => {
                                log_call_end(&mut log, &stats, started);
                                return finish(Some(format!("Could not reopen the call's audio output ({label}): {e}")));
                            }
                        }
                    }
                    OutputAction::GiveUp(message) => {
                        log_call_end(&mut log, &stats, started);
                        return finish(Some(message));
                    }
                }
            }
            let now = Instant::now();
            if now.saturating_duration_since(stats.last_log) >= Duration::from_secs(1) {
                stats.last_log = now;
                let free = out.free_frames();
                let capacity = out.capacity_frames();
                let occupancy = capacity.saturating_sub(free);
                let consumed = stats.accepted_frames.saturating_sub(occupancy as u64);
                emit(
                    &mut log,
                    &format!(
                        "[manager-audio] t={:.1}s packets={} bytes={} samples={} speech={} free={}/{} state={:?} accepted_frames={} occupancy={} consumed_frames={} pushes={} push_errors={} flush_errors={} gated_frames={} barge_opens={} hold_dropped={} mic_chunks={} mic_samples={} sent_chunks={} last_error={}",
                        now.saturating_duration_since(started).as_secs_f32(),
                        stats.packets, stats.bytes, stats.samples, speech.len(),
                        free, capacity, out.state(),
                        stats.accepted_frames, occupancy, consumed,
                        stats.pushes, stats.push_errors, stats.flush_errors,
                        stats.gated_frames, stats.barge_opens, stats.hold_dropped,
                        stats.mic_chunks, stats.mic_samples, stats.sent_chunks,
                        stats.last_error.as_deref().unwrap_or("-"),
                    ),
                    true,
                );
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = ws.close(None);
        drop(out);
        drop(mic);
        log_call_end(&mut log, &stats, started);
        finish(None);
    }

    #[cfg(target_os = "macos")]
    fn open_voice_engine() -> Result<nexus_voice::engine::Engine, String> {
        let mut engine =
            nexus_voice::engine::Engine::start_with_capture(true, RATE, RATE, FRAME)?;
        if !engine.voice_processing_enabled() {
            return Err("voice processing did not become active".into());
        }
        // AGC would lift residual echo and background noise while the gate is bypassed.
        engine.set_voice_processing_agc(false);
        Ok(engine)
    }

    #[cfg(target_os = "macos")]
    #[allow(clippy::too_many_arguments)]
    fn run_voice_processing(
        handle: rune::AppHandle<crate::app::State>,
        mut ws: WebSocket<MaybeTlsStream<std::net::TcpStream>>,
        shared: Shared,
        mut engine: nexus_voice::engine::Engine,
        mic: crate::mic::MicGuard,
        mut log: AudioLog,
        mut stats: CallStats,
        started: Instant,
    ) {
        let finish = |why: Option<String>| {
            let stop = shared.stop.load(Ordering::SeqCst);
            handle.update(move |s: &mut crate::app::State, _: &mut rune::Tx| {
                if stop { crate::manager::live_stopped(s); } else { crate::manager::live_lost(s, why.unwrap_or_else(|| "The voice connection closed.".into())); }
            });
        };
        let frames = engine.take_capture_frames();
        let Some(frames) = frames else {
            log_call_end(&mut log, &stats, started);
            return finish(Some("The call's audio engine has no capture stream.".into()));
        };
        handle.update(|s: &mut crate::app::State, _: &mut rune::Tx| crate::manager::live_ready(s));
        let mut speech: std::collections::VecDeque<f32> = std::collections::VecDeque::new();
        let mut was_muted = false;
        let mut jitter = Jitter::new(started);
        let path = CallAudioPath::select(engine.voice_processing_enabled());
        let mut echo = EchoGate::with_thresholds(path.barge_rms(), path.hold_rms());
        let mut ack_hold = false;
        let mut ack_tail_until: Option<Instant> = None;
        while !shared.stop.load(Ordering::SeqCst) {
            let ack_now = Instant::now();
            if let Some(until) = ack_tail_until && ack_now >= until {
                ack_tail_until = None;
                if ack_hold {
                    ack_hold = false;
                    set_wake_ack_hold(false);
                }
            }
            match wake_ack_poll(ack_now, engine.reply_playing()) {
                WakeAckPoll::None => {}
                WakeAckPoll::Schedule(chunk) => {
                    if !ack_hold {
                        ack_hold = true;
                        set_wake_ack_hold(true);
                    }
                    if let Err(e) = engine.play_raw_f32(&chunk) {
                        crate::wake::wake_log(format!("ack via call engine failed: {e}"));
                        wake_ack_abort("engine_error");
                        if ack_hold {
                            ack_hold = false;
                            set_wake_ack_hold(false);
                        }
                    }
                }
                WakeAckPoll::Done { text, start_ms, audio_ms, wall_ms } => {
                    crate::wake::wake_log(format!(
                        "ack via call engine start_ms={start_ms:.1} audio_ms={audio_ms:.0} wall_ms={wall_ms:.0} text={text:?}"
                    ));
                    ack_tail_until = Some(Instant::now() + Duration::from_millis(150));
                }
                WakeAckPoll::Dropped(reason) => {
                    crate::wake::wake_log(format!("ack dropped {reason}"));
                    if ack_hold {
                        ack_hold = false;
                        set_wake_ack_hold(false);
                    }
                }
            }
            let muted = shared.muted.load(Ordering::SeqCst);
            if muted != was_muted {
                was_muted = muted;
                if ws.send(Message::text(if muted { "mute" } else { "unmute" })).is_err() { break; }
            }
            while let Ok(frame) = frames.try_recv() {
                if !WAKE_ACK_HOLD.allow() {
                    if stats.hold_dropped == 0 {
                        emit(&mut log, "[manager-audio] wake ack hold: dropping mic frames", true);
                    }
                    stats.hold_dropped += 1;
                    continue;
                }
                stats.note_mic(frame.len(), &mut log, started, "frame");
                shared.levels.set_mic(&frame);
                if !muted {
                    let audible = engine.reply_playing() || !speech.is_empty();
                    let outcome = echo.frame_audible(Instant::now(), &frame, audible);
                    if outcome.duck_onset {
                        stats.barge_opens += 1;
                        engine.set_playback_volume(DUCK_GAIN);
                        emit(&mut log, &format!("[manager-audio] duck gain={DUCK_GAIN:.2} speech_rms={:.4}", rms(&frame)), true);
                    }
                    if outcome.duck_release {
                        engine.set_playback_volume(1.0);
                        emit(&mut log, "[manager-audio] unduck local speech ended gain=1.00", true);
                    }
                    if outcome.local_stop {
                        let dropped = speech.len();
                        speech.clear();
                        engine.clear_playback();
                        jitter.reset();
                        shared.levels.set_speech(&[]);
                        engine.set_playback_volume(1.0);
                        stats.local_cancels += 1;
                        emit(&mut log, &format!("[manager-audio] local barge clear source=client speech_samples={dropped} fade_out_ms=8 cancel=posted"), true);
                        let h = handle.clone();
                        h.update(|s: &mut crate::app::State, _: &mut rune::Tx| crate::manager::cancel_turn(s));
                    }
                    let pcm = to_pcm16(&frame);
                    let bytes = pcm.len();
                    if ws.send(Message::binary(pcm)).is_err() { break; }
                    stats.note_sent(bytes, &mut log, started);
                }
            }
            if shared.flush.swap(false, Ordering::SeqCst) {
                let dropped = speech.len();
                speech.clear();
                engine.clear_playback();
                jitter.reset();
                shared.levels.set_speech(&[]);
                echo.core_answered();
                emit(&mut log, &format!("[manager-audio] clear source=flush speech_samples={dropped} fade_out_ms=8"), true);
            }
            loop {
                match ws.read() {
                    Ok(Message::Binary(bytes)) => {
                        stats.note_packet(bytes.len(), &mut log, started);
                        stats.packets += 1;
                        stats.bytes += bytes.len() as u64;
                        let samples = from_pcm16(&bytes);
                        stats.samples += samples.len() as u64;
                        shared.levels.set_speech(&samples);
                        speech.extend(samples);
                        jitter.packet_arrived(Instant::now());
                    }
                    Ok(Message::Text(text)) if text_clears_output(text.as_str()) => {
                        let dropped = speech.len();
                        speech.clear();
                        engine.clear_playback();
                        jitter.reset();
                        shared.levels.set_speech(&[]);
                        echo.core_answered();
                        emit(&mut log, &format!("[manager-audio] clear source=server speech_samples={dropped} fade_out_ms=8"), true);
                    }
                    Ok(Message::Text(text)) if text_resumes_output(text.as_str()) => {
                        echo.core_answered();
                        engine.set_playback_volume(1.0);
                        emit(&mut log, "[manager-audio] unduck source=server", true);
                    }
                    Ok(Message::Close(_)) | Ok(Message::Ping(_)) | Ok(Message::Pong(_)) | Ok(Message::Text(_)) | Ok(Message::Frame(_)) => {}
                    Err(tungstenite::Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        log_call_end(&mut log, &stats, started);
                        return finish(None);
                    }
                }
            }
            let now = Instant::now();
            if now.saturating_duration_since(stats.last_log) >= Duration::from_secs(1) {
                stats.last_log = now;
                emit(
                    &mut log,
                    &format!(
                        "[manager-audio] t={:.1}s packets={} bytes={} samples={} speech={} accepted_frames={} pushes={} push_errors={} gated_frames={} hold_dropped={} mic_chunks={} mic_samples={} sent_chunks={} last_error={}",
                        now.saturating_duration_since(started).as_secs_f32(),
                        stats.packets, stats.bytes, stats.samples, speech.len(),
                        stats.accepted_frames, stats.pushes, stats.push_errors,
                        stats.gated_frames, stats.hold_dropped, stats.mic_chunks, stats.mic_samples, stats.sent_chunks,
                        stats.last_error.as_deref().unwrap_or("-"),
                    ),
                    true,
                );
            }
            if !speech.is_empty() && !jitter.is_primed() {
                let _ = jitter.ready(now, speech.len(), true);
            }
            if jitter.is_primed() {
                while !speech.is_empty() {
                    let n = speech.len().min(FRAME);
                    let chunk: Vec<f32> = speech.iter().take(n).copied().collect();
                    let starting = !engine.reply_playing();
                    match engine.play_raw_f32(&chunk) {
                        Ok(()) => {
                            speech.drain(..n);
                            stats.accepted_frames += n as u64;
                            stats.pushes += 1;
                            jitter.note_push();
                            if starting {
                                emit(&mut log, &format!("[manager-audio] playback start after idle/underrun speech_samples={} fade_in_ms=5", speech.len() + n), true);
                            }
                        }
                        Err(e) => {
                            stats.push_errors += 1;
                            stats.last_error = Some(format!("push: {e}"));
                            break;
                        }
                    }
                }
            }
            if speech.is_empty() && !engine.reply_playing() {
                jitter.reset();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if ack_hold {
            set_wake_ack_hold(false);
        }
        wake_ack_abort("call_ended");
        let _ = ws.close(None);
        drop(engine);
        drop(mic);
        log_call_end(&mut log, &stats, started);
        finish(None);
    }

    fn nonblocking(ws: &mut WebSocket<MaybeTlsStream<std::net::TcpStream>>) {
        match ws.get_mut() {
            MaybeTlsStream::Plain(s) => { let _ = s.set_nonblocking(true); }
            MaybeTlsStream::NativeTls(s) => { let _ = s.get_ref().set_nonblocking(true); }
            _ => {}
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[allow(deprecated)]
mod platform {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;

    thread_local! {
        static LIVE: RefCell<Option<Call>> = const { RefCell::new(None) };
    }

    struct Call {
        ws: web_sys::WebSocket,
        context: web_sys::AudioContext,
        source: web_sys::MediaStreamAudioSourceNode,
        processor: web_sys::ScriptProcessorNode,
        stream: web_sys::MediaStream,
        stop: Arc<AtomicBool>,
        muted: Arc<AtomicBool>,
        flush: Arc<AtomicBool>,
        levels: Arc<Levels>,
        sources: Rc<RefCell<Vec<web_sys::AudioBufferSourceNode>>>,
    }

    pub fn is_open() -> bool { LIVE.with(|l| l.borrow().is_some()) }

    pub fn stop() {
        LIVE.with(|l| {
            if let Some(c) = l.borrow_mut().take() {
                c.stop.store(true, Ordering::SeqCst);
                let _ = c.processor.set_onaudioprocess(None);
                let _ = c.source.disconnect();
                for t in c.stream.get_tracks().iter() { if let Ok(t) = t.dyn_into::<web_sys::MediaStreamTrack>() { t.stop(); } }
                let _ = c.ws.close();
                let _ = c.context.close();
                for s in c.sources.borrow().iter() { let _ = s.stop_with_when(0.0); }
                c.sources.borrow_mut().clear();
            }
        });
    }

    pub fn set_muted(muted: bool) {
        LIVE.with(|l| if let Some(c) = l.borrow().as_ref() {
            c.muted.store(muted, Ordering::SeqCst);
            let _ = c.ws.send_with_str(if muted { "mute" } else { "unmute" });
        });
    }

    pub fn interrupt() {
        LIVE.with(|l| if let Some(c) = l.borrow().as_ref() {
            c.flush.store(true, Ordering::SeqCst);
            for s in c.sources.borrow().iter() { let _ = s.stop_with_when(0.0); }
            c.sources.borrow_mut().clear();
        });
    }

    pub fn levels() -> (f32, f32) {
        LIVE.with(|l| l.borrow().as_ref().map(|c| (c.levels.mic(), c.levels.speech())).unwrap_or((0.0, 0.0)))
    }

    pub(crate) fn log_wake(_line: &str) {}

    pub fn start(handle: rune::AppHandle<crate::app::State>, url: String, shared: Shared) {
        wasm_bindgen_futures::spawn_local(async move {
            match open(handle.clone(), url, &shared).await {
                Ok(call) => {
                    LIVE.with(|l| *l.borrow_mut() = Some(call));
                    handle.update(|s: &mut crate::app::State, _: &mut rune::Tx| crate::manager::live_ready(s));
                }
                Err(e) => handle.update(move |s: &mut crate::app::State, _: &mut rune::Tx| crate::manager::live_lost(s, e)),
            }
        });
    }

    async fn open(handle: rune::AppHandle<crate::app::State>, url: String, shared: &Shared) -> Result<Call, String> {
        let win = web_sys::window().ok_or("no window")?;
        let nav = win.navigator();
        let devices = nav.media_devices().map_err(|e| format!("{e:?}"))?;
        let constraints = web_sys::MediaStreamConstraints::new();
        constraints.set_audio_bool(true);
        let answer = wasm_bindgen_futures::JsFuture::from(devices.get_user_media_with_constraints(&constraints).map_err(|e| format!("{e:?}"))?)
            .await.map_err(|e| format!("microphone: {e:?}"))?;
        let stream = answer.dyn_into::<web_sys::MediaStream>().map_err(|_| "not a media stream")?;
        let context = web_sys::AudioContext::new().map_err(|e| format!("{e:?}"))?;
        let _ = context.resume();
        let ws = web_sys::WebSocket::new(&url).map_err(|e| format!("{e:?}"))?;
        ws.set_binary_type(web_sys::BinaryType::Arraybuffer);
        let opened = Rc::new(std::cell::Cell::new(false));
        let failed = Rc::new(std::cell::Cell::new(false));
        {
            let opened = opened.clone();
            let failed = failed.clone();
            let onopen = Closure::wrap(Box::new(move |_e: web_sys::Event| { opened.set(true); }) as Box<dyn FnMut(_)>);
            ws.set_onopen(Some(onopen.as_ref().unchecked_ref()));
            onopen.forget();
            let onerror = Closure::wrap(Box::new(move |_e: web_sys::Event| { failed.set(true); }) as Box<dyn FnMut(_)>);
            ws.set_onerror(Some(onerror.as_ref().unchecked_ref()));
            onerror.forget();
        }
        for _ in 0..300 {
            if opened.get() { break; }
            if failed.get() { return Err("Core refused the call's audio connection.".into()); }
            let promise = js_sys::Promise::new(&mut |resolve, _| {
                let _ = win.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 10);
            });
            wasm_bindgen_futures::JsFuture::from(promise).await.ok();
        }
        if !opened.get() { return Err("Core did not open the call's audio connection in time.".into()); }

        let source = context.create_media_stream_source(&stream).map_err(|e| format!("{e:?}"))?;
        let processor = context.create_script_processor_with_buffer_size_and_number_of_input_channels_and_number_of_output_channels(4096, 1, 1)
            .map_err(|e| format!("{e:?}"))?;
        let rate = context.sample_rate() as u32;
        let sink = context.destination();
        let _ = processor.connect_with_audio_node(&sink);
        {
            let ws_c = ws.clone();
            let muted = shared.muted.clone();
            let levels = shared.levels.clone();
            let mut downsample = Downsample::new(rate);
            let mut framer = Framer::default();
            let callback = Closure::wrap(Box::new(move |event: web_sys::AudioProcessingEvent| {
                if let Ok(buffer) = event.input_buffer() {
                    if let Ok(data) = buffer.get_channel_data(0) {
                        let mono = downsample.push(&data);
                        levels.set_mic(&mono);
                        if !muted.load(Ordering::SeqCst) {
                            for frame in framer.push(&mono) {
                                if let Ok(array) = js_sys::Int16Array::new_with_length(frame.len() as u32 / 2).dyn_into::<js_sys::Int16Array>() {
                                    for (i, b) in frame.chunks_exact(2).enumerate() { array.set_index(i as u32, i16::from_le_bytes([b[0], b[1]])); }
                                    let _ = ws_c.send_with_array_buffer(&array.buffer());
                                }
                            }
                        }
                    }
                }
            }) as Box<dyn FnMut(_)>);
            processor.set_onaudioprocess(Some(callback.as_ref().unchecked_ref()));
            callback.forget();
        }
        let _ = source.connect_with_audio_node(&processor);

        let sources: Rc<RefCell<Vec<web_sys::AudioBufferSourceNode>>> = Rc::default();
        let next = Rc::new(std::cell::Cell::new(0.0f64));
        let destination = context.destination();
        {
            let context_c = context.clone();
            let levels = shared.levels.clone();
            let flush = shared.flush.clone();
            let sources_c = sources.clone();
            let next_c = next.clone();
            let onmessage = Closure::wrap(Box::new(move |event: web_sys::MessageEvent| {
                let data = event.data();
                if let Some(text) = data.as_string() {
                    if text_clears_output(&text) {
                        for s in sources_c.borrow().iter() { let _ = s.stop_with_when(0.0); }
                        sources_c.borrow_mut().clear();
                        next_c.set(0.0);
                        levels.set_speech(&[]);
                    }
                    return;
                }
                let Some(data) = data.dyn_into::<js_sys::ArrayBuffer>().ok() else { return };
                let pcm = js_sys::Int16Array::new(&data);
                let mut floats = Vec::with_capacity(pcm.length() as usize);
                for i in 0..pcm.length() { floats.push(pcm.get_index(i) as f32 / 32768.0); }
                if floats.is_empty() { return; }
                levels.set_speech(&floats);
                if flush.swap(false, Ordering::SeqCst) { next_c.set(0.0); }
                let now = context_c.current_time();
                let at = if next_c.get() <= now { now + 0.12 } else { next_c.get() };
                next_c.set(at + floats.len() as f64 / RATE as f64);
                let Ok(buffer) = context_c.create_buffer(1, floats.len() as u32, RATE as f32) else { return };
                let _ = web_sys::AudioBuffer::copy_to_channel(&buffer, &floats, 0);
                let Ok(src) = context_c.create_buffer_source() else { return };
                src.set_buffer(Some(&buffer));
                let _ = src.connect_with_audio_node(&destination);
                sources_c.borrow_mut().push(src.clone());
                let _ = src.start_with_when(at);
            }) as Box<dyn FnMut(_)>);
            ws.set_onmessage(Some(onmessage.as_ref().unchecked_ref()));
            onmessage.forget();
        }
        {
            let stop = shared.stop.clone();
            let handle = handle.clone();
            let onclose = Closure::wrap(Box::new(move |_e: web_sys::CloseEvent| {
                if stop.load(Ordering::SeqCst) { return; }
                handle.update(|s: &mut crate::app::State, _: &mut rune::Tx| crate::manager::live_lost(s, "The voice connection to Core closed.".into()));
            }) as Box<dyn FnMut(_)>);
            ws.set_onclose(Some(onclose.as_ref().unchecked_ref()));
            onclose.forget();
        }
        Ok(Call {
            ws, context, source, processor, stream,
            stop: shared.stop.clone(), muted: shared.muted.clone(), flush: shared.flush.clone(),
            levels: shared.levels.clone(), sources,
        })
    }
}

#[cfg(any(target_os = "ios", target_os = "android"))]
mod platform {
    use super::*;
    pub fn is_open() -> bool { false }
    pub fn stop() {}
    pub fn set_muted(_: bool) {}
    pub fn interrupt() {}
    pub fn levels() -> (f32, f32) { (0.0, 0.0) }
    pub(crate) fn log_wake(_line: &str) {}
    pub fn start(handle: rune::AppHandle<crate::app::State>, _url: String, _shared: Shared) {
        handle.update(|s: &mut crate::app::State, _: &mut rune::Tx| crate::manager::live_lost(s, "Manager call audio is not available on this device yet.".into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_ack_routes_to_the_call_engine_and_is_dropped_after_three_seconds() {
        let t0 = Instant::now();
        let relay = WakeAckRelay::new();
        relay.begin(t0, t0 + WAKE_ACK_TIMEOUT);
        assert!(relay.push(t0 + Duration::from_millis(60), &vec![0.1; 4800]).is_none());
        assert!(relay.push(t0 + Duration::from_millis(120), &vec![0.2; 2400]).is_none());
        relay.finish("On it".into());
        let started = t0 + Duration::from_secs(1);
        match relay.poll(started, false) {
            WakeAckPoll::Schedule(chunk) => assert_eq!(chunk.len(), 4800, "first 200 ms routed to the call engine"),
            other => panic!("expected first scheduled chunk, got {}", poll_name(&other)),
        }
        match relay.poll(t0 + Duration::from_millis(1005), false) {
            WakeAckPoll::Schedule(chunk) => assert_eq!(chunk.len(), 2400, "remaining samples follow"),
            other => panic!("expected second scheduled chunk, got {}", poll_name(&other)),
        }
        match relay.poll(t0 + Duration::from_millis(1300), true) {
            WakeAckPoll::None => {}
            other => panic!("still playing, expected None, got {}", poll_name(&other)),
        }
        match relay.poll(t0 + Duration::from_millis(1305), false) {
            WakeAckPoll::Done { text, start_ms, audio_ms, wall_ms } => {
                assert_eq!(text, "On it");
                assert!((start_ms - 1000.0).abs() < 1.0, "start_ms {start_ms}");
                assert!((audio_ms - 300.0).abs() < 1.0, "audio_ms {audio_ms}");
                assert!((wall_ms - 305.0).abs() < 1.0, "wall_ms {wall_ms}");
            }
            other => panic!("expected Done, got {}", poll_name(&other)),
        }
        assert!(matches!(relay.poll(t0 + Duration::from_secs(3), false), WakeAckPoll::None));

        let late = WakeAckRelay::new();
        late.begin(t0, t0 + WAKE_ACK_TIMEOUT);
        assert!(late.push(t0 + Duration::from_millis(100), &vec![0.1; 2400]).is_none());
        assert!(late.expire(t0 + Duration::from_millis(2999)).is_none());
        match late.poll(t0 + Duration::from_millis(3001), false) {
            WakeAckPoll::Dropped(reason) => assert!(reason.contains("call_engine_not_ready"), "{reason}"),
            other => panic!("expected Dropped after 3 s, got {}", poll_name(&other)),
        }
        assert!(late.push(t0 + Duration::from_millis(3100), &[0.1]).is_none());
        assert!(matches!(late.poll(t0 + Duration::from_secs(4), false), WakeAckPoll::None));

        let expired = WakeAckRelay::new();
        expired.begin(t0, t0 + WAKE_ACK_TIMEOUT);
        assert!(expired.expire(t0 + WAKE_ACK_TIMEOUT + Duration::from_millis(1)).is_some_and(|r| r.contains("call_engine_not_ready")));
        assert!(expired.expire(t0 + Duration::from_secs(4)).is_none());
    }

    fn poll_name(p: &WakeAckPoll) -> &'static str {
        match p {
            WakeAckPoll::None => "None",
            WakeAckPoll::Schedule(_) => "Schedule",
            WakeAckPoll::Done { .. } => "Done",
            WakeAckPoll::Dropped(_) => "Dropped",
        }
    }

    #[test]
    fn mic_hold_drops_frames_only_while_the_wake_ack_plays() {
        let hold = MicHold::new();
        assert!(hold.allow());
        assert_eq!(hold.dropped(), 0);
        hold.set(true);
        assert!(!hold.allow());
        assert!(!hold.allow());
        assert_eq!(hold.dropped(), 2);
        hold.set(false);
        assert!(hold.allow());
        assert_eq!(hold.dropped(), 2);
    }

    #[test]
    fn pcm16_round_trips_and_frames_at_twenty_milliseconds() {
        let samples: Vec<f32> = (0..FRAME * 2 + 17).map(|i| ((i as f32) * 0.01).sin() * 0.5).collect();
        let mut framer = Framer::default();
        let frames = framer.push(&samples);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].len(), FRAME * 2);
        let back = from_pcm16(&frames[0]);
        assert_eq!(back.len(), FRAME);
        assert!((back[10] - samples[10]).abs() < 0.001);
        assert_eq!(Framer::default().push(&samples[..FRAME - 1]).len(), 0);
    }

    #[test]
    fn the_microphone_decimates_to_the_call_rate() {
        let mut down = Downsample::new(48_000);
        let out = down.push(&(0..960).map(|i| i as f32).collect::<Vec<_>>());
        assert_eq!(out.len(), 480);
        assert_eq!(out[0], 0.0);
        assert_eq!(out[1], 2.0);
        let mut same = Downsample::new(24_000);
        assert_eq!(same.push(&[1.0, 2.0]), vec![1.0, 2.0]);
    }

    #[test]
    fn levels_are_bounded_and_mute_and_flush_are_shared() {
        let levels = Levels::default();
        levels.set_mic(&[0.5, -0.5]);
        levels.set_speech(&[0.0, 0.0]);
        assert_eq!(levels.mic(), 1.0);
        assert_eq!(levels.speech(), 0.0);
        assert!(levels.mic() <= 1.0);
        let shared = Shared::new();
        shared.muted.store(true, Ordering::SeqCst);
        shared.flush.store(true, Ordering::SeqCst);
        assert!(shared.muted.load(Ordering::SeqCst));
        assert!(shared.flush.swap(false, Ordering::SeqCst));
    }

    #[test]
    fn the_clear_text_frame_flushes_update_playback() {
        assert!(text_clears_output("clear"));
        assert!(text_clears_output(" clear\n"));
        assert!(!text_clears_output("mute"));
        assert!(!text_clears_output(""));
    }

    #[test]
    fn voice_processing_uses_tuned_local_speech_thresholds() {
        let vpio = CallAudioPath::select(true);
        assert_eq!(vpio, CallAudioPath::VoiceProcessing);
        assert_eq!(vpio.barge_rms(), VPIO_GATE_OPEN_RMS);
        assert_eq!(vpio.hold_rms(), VPIO_GATE_HOLD_RMS);
        assert!(vpio.barge_rms() > 0.016);
        assert!(vpio.label().contains("VPIO threshold"));
        let fallback = CallAudioPath::select(false);
        assert_eq!(fallback, CallAudioPath::GatedFallback);
        assert_eq!(fallback.barge_rms(), 0.03);
        assert_eq!(fallback.hold_rms(), 0.018);
        assert!(fallback.label().contains("EchoGate"));
    }

    #[test]
    fn resume_text_frame_un_ducks() {
        assert!(text_resumes_output("resume"));
        assert!(text_resumes_output(" resume\n"));
        assert!(!text_resumes_output("clear"));
        assert!(!text_resumes_output(""));
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    mod output_watch_tests {
        use super::super::output_watch::*;
        use std::time::{Duration, Instant};

        #[test]
        fn idle_gap_requests_replay_only_after_a_second_empty() {
            let t0 = Instant::now();
            let mut watch = OutputWatch::new(t0, MAX_REOPENS);
            // First speech after the initial silence replays.
            assert!(watch.note_speech(t0 + Duration::from_millis(1200), 480));
            // Speech stayed queued across a long stretch: no replay.
            assert!(!watch.note_speech(t0 + Duration::from_millis(2500), 480));
            // Queue empties, then refills after more than a second: replay.
            assert!(!watch.note_speech(t0 + Duration::from_millis(2600), 0));
            assert!(watch.note_speech(t0 + Duration::from_millis(3700), 480));
            assert!(!watch.note_speech(t0 + Duration::from_millis(3710), 480));
            // A short empty gap does not replay.
            assert!(!watch.note_speech(t0 + Duration::from_millis(3720), 0));
            assert!(!watch.note_speech(t0 + Duration::from_millis(4100), 480));
        }

        #[test]
        fn stall_needs_full_ring_queued_speech_and_no_progress() {
            let t0 = Instant::now();
            let mut watch = OutputWatch::new(t0, MAX_REOPENS);
            assert!(!watch.stalled(t0 + Duration::from_millis(1500), 480, 0));
            assert!(watch.stalled(t0 + Duration::from_millis(1501), 480, 0));
            assert!(!watch.stalled(t0 + Duration::from_millis(5000), 480, 1));
            assert!(!watch.stalled(t0 + Duration::from_millis(5000), 0, 0));
            watch.accepted(480, t0 + Duration::from_millis(5000));
            assert!(!watch.stalled(t0 + Duration::from_millis(6000), 480, 0));
            assert!(watch.stalled(t0 + Duration::from_millis(6600), 480, 0));
        }

        #[test]
        fn reopen_budget_gives_up_after_five_attempts() {
            let t0 = Instant::now();
            let mut watch = OutputWatch::new(t0, MAX_REOPENS);
            for attempt in 1..=MAX_REOPENS {
                match watch.recover(t0, "push failed") {
                    OutputAction::Reopen(label) => assert!(label.contains(&format!("reopen {attempt}/5"))),
                    other => panic!("expected reopen, got {other:?}"),
                }
            }
            assert!(matches!(
                watch.recover(t0, "push failed"),
                OutputAction::GiveUp(msg) if msg.contains("5 reopen attempts")
            ));
        }

        #[test]
        fn reopened_output_gets_a_fresh_stall_window() {
            let t0 = Instant::now();
            let mut watch = OutputWatch::new(t0, MAX_REOPENS);
            let _ = watch.recover(t0 + Duration::from_secs(3), "no progress");
            watch.reopened(t0 + Duration::from_secs(30));
            assert!(!watch.stalled(t0 + Duration::from_millis(31_400), 480, 0));
            assert!(watch.stalled(t0 + Duration::from_millis(31_600), 480, 0));
        }
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    mod echo_gate_tests {
        use super::super::echo_gate::*;
        use super::super::FRAME;
        use std::time::{Duration, Instant};

        const FRAME_MS: Duration = Duration::from_millis(20);

        fn frame(level: f32) -> Vec<f32> {
            vec![level; FRAME]
        }

        #[test]
        fn mic_frames_always_pass_even_while_audible() {
            let t0 = Instant::now();
            let mut gate = EchoGate::new();
            for i in 0..10 {
                let outcome = gate.frame(t0 + FRAME_MS * i, &frame(0.012), 480, 100, 100);
                assert!(outcome.pass);
                assert!(!outcome.duck_onset);
            }
        }

        #[test]
        fn local_speech_ducks_after_60_ms_and_holds_through_dips() {
            let t0 = Instant::now();
            let mut gate = EchoGate::new();
            for i in 0..2 {
                let outcome = gate.frame(t0 + FRAME_MS * i, &frame(0.035), 480, 100, 100);
                assert!(!outcome.duck_onset);
            }
            let outcome = gate.frame(t0 + FRAME_MS * 2, &frame(0.035), 480, 100, 100);
            assert!(outcome.pass);
            assert!(outcome.duck_onset);
            assert!(outcome.speech);
            // A short quiet dip stays in speech and holds the duck.
            let dip = gate.frame(t0 + Duration::from_millis(60), &frame(0.01), 480, 100, 100);
            assert!(dip.pass && !dip.duck_release && dip.speech);
            // Voice resumes above the hold level and refreshes the hangover.
            let last_loud = t0 + Duration::from_millis(100);
            gate.frame(last_loud, &frame(BARGE_HOLD_RMS), 480, 100, 100);
            assert!(gate.frame(last_loud + Duration::from_millis(299), &frame(0.01), 480, 100, 100).speech);
            assert!(!gate.frame(last_loud + Duration::from_millis(300), &frame(0.01), 480, 100, 100).speech);
        }

        #[test]
        fn sustained_speech_without_core_response_stops_locally_at_600_ms() {
            let t0 = Instant::now();
            let mut gate = EchoGate::new();
            let mut first_stop = None;
            for i in 0..40 {
                let now = t0 + FRAME_MS * i;
                let outcome = gate.frame(now, &frame(0.05), 480, 100, 100);
                if outcome.duck_onset {
                    assert_eq!(i, 2);
                }
                if outcome.local_stop {
                    first_stop = Some(now.saturating_duration_since(t0));
                    break;
                }
            }
            // Duck onset is the 3rd frame (40 ms offset, 60 ms of speech); local stop is 600 ms later.
            assert_eq!(first_stop, Some(Duration::from_millis(640)));
        }

        #[test]
        fn core_resume_releases_and_suppresses_until_silence() {
            let t0 = Instant::now();
            let mut gate = EchoGate::new();
            for i in 0..3 {
                gate.frame(t0 + FRAME_MS * i, &frame(0.05), 480, 100, 100);
            }
            gate.core_answered();
            let held = gate.frame(t0 + FRAME_MS * 3, &frame(0.05), 480, 100, 100);
            assert!(!held.duck_onset);
            assert!(!held.local_stop);
            // Silence ends local speech; a new utterance can duck again.
            for i in 4..40 {
                gate.frame(t0 + FRAME_MS * i, &frame(0.0), 480, 100, 100);
            }
            gate.frame(t0 + FRAME_MS * 40, &frame(0.05), 480, 100, 100);
            gate.frame(t0 + FRAME_MS * 41, &frame(0.05), 480, 100, 100);
            assert!(gate.frame(t0 + FRAME_MS * 42, &frame(0.05), 480, 100, 100).speech);
        }

        #[test]
        fn duck_releases_when_local_speech_ends_before_the_timeout() {
            let t0 = Instant::now();
            let mut gate = EchoGate::new();
            for i in 0..3 {
                gate.frame(t0 + FRAME_MS * i, &frame(0.05), 480, 100, 100);
            }
            let mut released = false;
            for i in 3..30 {
                if gate.frame(t0 + FRAME_MS * i, &frame(0.0), 480, 100, 100).duck_release {
                    released = true;
                    break;
                }
            }
            assert!(released);
        }
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    mod jitter_tests {
        use super::super::jitter::*;
        use std::time::{Duration, Instant};

        #[test]
        fn stays_unprimed_below_prebuffer_with_recent_packets() {
            let t0 = Instant::now();
            let mut jitter = Jitter::new(t0);
            jitter.packet_arrived(t0 + Duration::from_millis(10));
            assert_eq!(jitter.ready(t0 + Duration::from_millis(50), 3840, true), None);
            jitter.packet_arrived(t0 + Duration::from_millis(60));
            assert_eq!(jitter.ready(t0 + Duration::from_millis(110), PREBUFFER - 1, true), None);
            assert!(!jitter.is_primed());
        }

        #[test]
        fn primes_at_prebuffer() {
            let t0 = Instant::now();
            let mut jitter = Jitter::new(t0);
            jitter.packet_arrived(t0 + Duration::from_millis(10));
            assert_eq!(jitter.ready(t0 + Duration::from_millis(50), PREBUFFER, true), Some(false));
            assert!(jitter.is_primed());
            assert_eq!(jitter.ready(t0 + Duration::from_millis(60), 480, true), Some(false));
        }

        #[test]
        fn primes_on_packet_gap_with_speech() {
            let t0 = Instant::now();
            let mut jitter = Jitter::new(t0);
            jitter.packet_arrived(t0 + Duration::from_millis(10));
            assert_eq!(jitter.ready(t0 + Duration::from_millis(259), 480, true), None);
            assert_eq!(jitter.ready(t0 + Duration::from_millis(260), 480, true), Some(false));
            assert!(jitter.is_primed());
            assert_eq!(jitter.ready(t0 + Duration::from_millis(500), 0, true), Some(false));
        }

        #[test]
        fn re_unprimes_on_drain_or_underrun() {
            let t0 = Instant::now();
            let mut jitter = Jitter::new(t0);
            assert_eq!(jitter.ready(t0 + Duration::from_millis(200), PREBUFFER, true), Some(false));
            jitter.note_push();
            assert!(jitter.is_primed());
            jitter.reset();
            assert!(!jitter.is_primed());
            jitter.packet_arrived(t0 + Duration::from_millis(205));
            assert_eq!(jitter.ready(t0 + Duration::from_millis(210), 480, true), None);
            assert_eq!(jitter.ready(t0 + Duration::from_millis(500), PREBUFFER, true), Some(true));
        }

        #[test]
        fn resume_flushes_when_ring_drained() {
            let t0 = Instant::now();
            let mut jitter = Jitter::new(t0);
            assert_eq!(jitter.ready(t0 + Duration::from_millis(200), PREBUFFER, true), Some(false));
            jitter.note_push();
            jitter.reset();
            jitter.packet_arrived(t0 + Duration::from_millis(1000));
            assert_eq!(jitter.ready(t0 + Duration::from_millis(1100), PREBUFFER, true), Some(true));
        }

        #[test]
        fn resume_does_not_flush_when_ring_occupied() {
            let t0 = Instant::now();
            let mut jitter = Jitter::new(t0);
            assert_eq!(jitter.ready(t0 + Duration::from_millis(200), PREBUFFER, true), Some(false));
            jitter.note_push();
            jitter.reset();
            jitter.packet_arrived(t0 + Duration::from_millis(1000));
            assert_eq!(jitter.ready(t0 + Duration::from_millis(1100), PREBUFFER, false), Some(false));
        }

        #[test]
        fn first_prime_of_fresh_output_does_not_flush() {
            let t0 = Instant::now();
            let mut fresh = Jitter::new(t0);
            fresh.packet_arrived(t0 + Duration::from_millis(10));
            fresh.reopened(t0 + Duration::from_millis(20));
            assert_eq!(fresh.ready(t0 + Duration::from_millis(200), PREBUFFER, true), Some(false));
        }
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    mod audio_log_tests {
        use super::super::platform::AudioLog;
        use std::time::{Duration, SystemTime, UNIX_EPOCH};

        fn temp_path(tag: &str) -> std::path::PathBuf {
            std::env::temp_dir()
                .join(format!("rune-audio-log-{}-{tag}", std::process::id()))
                .join("logs")
                .join("rune-audio.log")
        }

        #[test]
        fn writes_timestamped_lines_and_truncates_over_five_megabytes() {
            let path = temp_path("writer");
            let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
            let mut log = AudioLog::open_at(&path);
            let t = UNIX_EPOCH + Duration::from_millis(1_700_000_000_123);
            log.write_line_at(t, "[manager-audio] call start url-host-redacted", true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600);
            }
            let first = std::fs::read_to_string(&path).unwrap();
            assert_eq!(first, "2023-11-14T22:13:20.123Z [manager-audio] call start url-host-redacted\n");

            let big = format!("[manager-audio] {}", "x".repeat(5 * 1024 * 1024 + 1));
            log.write_line_at(t, &big, true);
            assert!(std::fs::metadata(&path).unwrap().len() > 5 * 1024 * 1024);
            log.write_line_at(t, "[manager-audio] after truncate", true);
            let after = std::fs::read_to_string(&path).unwrap();
            assert_eq!(after, "2023-11-14T22:13:20.123Z [manager-audio] after truncate\n");
            let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
        }
    }
}
