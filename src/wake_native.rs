//! Native macOS wake listener: one detector worker thread owns the microphone guard, resamples
//! 48 kHz capture to 16 kHz and feeds a bounded frame queue (oldest dropped on overflow). The
//! audio callback only resamples and queues; the detector loads and runs on the worker thread.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::mic::{self, MicGuard, MicOwner};
use crate::wake::{DetectorSettings, Phrase};

const QUEUE_CHUNKS: usize = 32;
const NEAR_MISS_SCORE: f32 = 0.3;
const DIAGNOSTIC_WINDOW: Duration = Duration::from_secs(5);

fn wake_log(line: &str) {
    crate::manager_live::log_wake(&format!("[wake] {line}"));
}

fn token_prefix(token: &str) -> &str {
    &token[..token.len().min(6)]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    Microphone,
    Wake,
}

#[derive(Debug)]
pub enum ListenerEvent {
    Failed {
        generation: u64,
        kind: FailureKind,
        message: String,
    },
    Detected {
        generation: u64,
        token: String,
        phrase: Phrase,
        score: f32,
        at: f64,
    },
}

pub type EventFn = Arc<dyn Fn(ListenerEvent) + Send + Sync>;
type DetectorFactory =
    Box<dyn FnOnce(&DetectorSettings) -> Result<Box<dyn DetectorBackend>, String> + Send>;
type SampleSink = Box<dyn Fn(&[f32]) + Send + Sync>;
#[cfg(test)]
type SampleCallback = Arc<dyn Fn(&[f32]) + Send + Sync>;

pub struct ListenerControl {
    stop: AtomicBool,
    paused: AtomicBool,
    settings: Mutex<DetectorSettings>,
}

impl ListenerControl {
    fn new(settings: DetectorSettings, paused: bool) -> Self {
        Self {
            stop: AtomicBool::new(false),
            paused: AtomicBool::new(paused),
            settings: Mutex::new(settings),
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }
    fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }
    fn set_settings(&self, settings: DetectorSettings) {
        let mut current = self
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *current = settings;
    }
    fn settings(&self) -> DetectorSettings {
        self.settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

pub struct Listener {
    control: Arc<ListenerControl>,
    #[cfg_attr(not(test), allow(dead_code))]
    done: Arc<(Mutex<bool>, Condvar)>,
    #[allow(dead_code)]
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Listener {
    pub fn start(
        generation: u64,
        token: String,
        settings: DetectorSettings,
        paused: bool,
        on_event: EventFn,
    ) -> Self {
        let control = Arc::new(ListenerControl::new(settings, paused));
        let current = control.settings();
        wake_log(&format!(
            "listener start gen={generation} token={}.. paused={paused} nexus={} hey_nexus={} sensitivity={}",
            token_prefix(&token),
            current.nexus,
            current.hey_nexus,
            current.sensitivity,
        ));
        if std::env::var_os("NEXUS_RUNE_WAKE_TEST").is_some() {
            // Headless UI/smoke runs: keep the lease state and header real without touching the device.
            wake_log(&format!("listener stub gen={generation}: NEXUS_RUNE_WAKE_TEST uses SilentDetector/SilentSource"));
            return spawn(
                control,
                generation,
                token,
                on_event,
                Box::new(|_| Ok(Box::new(SilentDetector) as Box<dyn DetectorBackend>)),
                Box::new(SilentSource),
            );
        }
        let factory = Box::new(|settings: &DetectorSettings| {
            let started = std::time::Instant::now();
            let sensitivity = nexus_wake::Sensitivity::parse(&settings.sensitivity)
                .unwrap_or(nexus_wake::Sensitivity::Normal);
            let options = nexus_wake::DetectorOptions {
                sensitivity,
                enabled_nexus: settings.nexus,
                enabled_hey_nexus: settings.hey_nexus,
                ..Default::default()
            };
            wake_log(&format!(
                "detector load start enabled_nexus={} enabled_hey_nexus={} sensitivity={}",
                settings.nexus, settings.hey_nexus, settings.sensitivity
            ));
            let detector = match nexus_wake::Detector::embedded(options) {
                Ok(detector) => detector,
                Err(e) => {
                    wake_log(&format!(
                        "detector load failed load_ms={:.1} error={e}",
                        started.elapsed().as_secs_f64() * 1000.0
                    ));
                    return Err(e.to_string());
                }
            };
            wake_log(&format!(
                "detector loaded load_ms={:.1}",
                started.elapsed().as_secs_f64() * 1000.0
            ));
            Ok(Box::new(CoreMlDetector(detector)) as Box<dyn DetectorBackend>)
        });
        spawn(
            control,
            generation,
            token,
            on_event,
            factory,
            Box::new(MediaSource),
        )
    }

    pub fn set_paused(&self, paused: bool) {
        self.control.set_paused(paused);
    }
    pub fn set_settings(&self, settings: DetectorSettings) {
        self.control.set_settings(settings);
    }
    pub fn stop(&self) {
        self.control.stop.store(true, Ordering::SeqCst);
    }

    #[cfg(test)]
    fn wait_done(&self, timeout: Duration) -> bool {
        let (lock, cv) = &*self.done;
        let guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (guard, _) = cv
            .wait_timeout_while(guard, timeout, |done| !*done)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard
    }

    #[cfg(test)]
    fn join(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn(
    control: Arc<ListenerControl>,
    generation: u64,
    token: String,
    on_event: EventFn,
    detector_factory: DetectorFactory,
    source: Box<dyn SourceBackend>,
) -> Listener {
    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let thread_done = done.clone();
    let worker_control = control.clone();
    let thread = std::thread::Builder::new()
        .name("nexus-wake".into())
        .spawn(move || {
            run_listener(
                worker_control,
                generation,
                token,
                on_event,
                detector_factory,
                source,
            );
            let (lock, cv) = &*thread_done;
            if let Ok(mut done) = lock.lock() {
                *done = true;
                cv.notify_all();
            }
        })
        .expect("spawn wake listener thread");
    Listener {
        control,
        done,
        thread: Some(thread),
    }
}

fn run_listener(
    control: Arc<ListenerControl>,
    generation: u64,
    token: String,
    on_event: EventFn,
    detector_factory: DetectorFactory,
    source: Box<dyn SourceBackend>,
) {
    let initial = control.settings();
    let mut detector = match detector_factory(&initial) {
        Ok(detector) => detector,
        Err(message) => {
            wake_log(&format!("listener failed gen={generation} kind=wake error={message}"));
            on_event(ListenerEvent::Failed {
                generation,
                kind: FailureKind::Wake,
                message,
            });
            return;
        }
    };
    apply_settings(&mut *detector, &initial);
    let mut applied = initial;
    let mut paused_logged = false;
    while !control.stopped() {
        if control.is_paused() {
            if !paused_logged {
                paused_logged = true;
                wake_log(&format!("listener paused gen={generation} (not holding mic)"));
            }
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        if paused_logged {
            paused_logged = false;
            wake_log(&format!("listener resumed gen={generation}"));
        }
        let Some(guard) = acquire_wake(&control) else {
            wake_log(&format!("listener stop gen={generation}: microphone wait ended"));
            return;
        };
        wake_log(&format!("mic acquired gen={generation}"));
        let preempted = Arc::new(AtomicBool::new(false));
        let flag = preempted.clone();
        if !guard.set_stop_callback(move || flag.store(true, Ordering::SeqCst)) {
            wake_log(&format!("mic guard stale gen={generation}; reacquiring"));
            drop(guard);
            continue;
        }
        if preempted.load(Ordering::SeqCst) {
            wake_log(&format!("mic preempted before stream open gen={generation}"));
            drop(guard);
            continue;
        }
        let queue = Arc::new(FrameQueue::new(QUEUE_CHUNKS));
        let rate = source.sample_rate();
        let meters = Arc::new(Mutex::new(CaptureMeters::new(rate)));
        let callback = {
            let queue = queue.clone();
            let control = control.clone();
            let meters = meters.clone();
            move |chunk: &[f32]| {
                if control.stopped() || control.is_paused() {
                    return;
                }
                let Ok(mut meters) = meters.lock() else {
                    return;
                };
                meters.chunks += 1;
                meters.in_samples += chunk.len() as u64;
                let Ok(resampled) = meters.resampler.push(chunk) else {
                    return;
                };
                if resampled.is_empty() {
                    return;
                }
                let mut pcm = Vec::with_capacity(resampled.len());
                for s in resampled {
                    let c = s.clamp(-1.0, 1.0);
                    if (s - c).abs() > 0.0 {
                        meters.clipped += 1;
                    }
                    meters.peak = meters.peak.max(c.abs());
                    meters.sum_sq += f64::from(c) * f64::from(c);
                    pcm.push((c * i16::MAX as f32) as i16);
                }
                meters.out_samples += pcm.len() as u64;
                queue.push(pcm);
            }
        };
        let stream = match source.open(Box::new(callback)) {
            Ok(stream) => {
                wake_log(&format!("input stream open gen={generation} sample_rate={rate}"));
                stream
            }
            Err(message) => {
                wake_log(&format!("input stream open failed gen={generation} error={message}"));
                drop(guard);
                on_event(ListenerEvent::Failed {
                    generation,
                    kind: FailureKind::Microphone,
                    message,
                });
                return;
            }
        };
        detector.reset();
        let mut paused_break = false;
        let mut failed = false;
        let mut window_start = std::time::Instant::now();
        let mut window_max = [0.0f32; 2];
        let mut window_feeds = 0u32;
        loop {
            if control.stopped() || preempted.load(Ordering::SeqCst) {
                break;
            }
            let now = control.settings();
            if now != applied {
                apply_settings(&mut *detector, &now);
                applied = now;
            }
            if control.is_paused() {
                paused_break = true;
                break;
            }
            if window_start.elapsed() >= DIAGNOSTIC_WINDOW {
                let snap = meters
                    .lock()
                    .map(|mut m| m.take_window())
                    .unwrap_or_default();
                wake_log(&format!(
                    "listen gen={generation} window_s={:.1} chunks={} in_samples={} out_samples={} rms={:.4} peak={:.3} clipped={} queue_drops={} feeds={} max_nexus={:.3} max_hey_nexus={:.3}",
                    window_start.elapsed().as_secs_f64(),
                    snap.chunks,
                    snap.in_samples,
                    snap.out_samples,
                    snap.rms(),
                    snap.peak,
                    snap.clipped,
                    queue.dropped(),
                    window_feeds,
                    window_max[0],
                    window_max[1],
                ));
                if window_max[0] >= NEAR_MISS_SCORE || window_max[1] >= NEAR_MISS_SCORE {
                    wake_log(&format!(
                        "near-miss gen={generation} window_s=5.0 nexus={:.3} hey_nexus={:.3} (below threshold, no detection)",
                        window_max[0], window_max[1]
                    ));
                }
                window_start = std::time::Instant::now();
                window_max = [0.0f32; 2];
                window_feeds = 0;
            }
            let Some(frame) = queue.pop_timeout(Duration::from_millis(20)) else {
                continue;
            };
            match detector.feed(&frame) {
                Ok(outcome) => {
                    window_feeds += 1;
                    for (idx, score) in outcome.scores.iter().enumerate() {
                        if let Some(score) = score {
                            window_max[idx] = window_max[idx].max(*score);
                        }
                    }
                    for d in outcome.detections {
                        let at = now_unix();
                        wake_log(&format!(
                            "detected gen={generation} phrase={} score={:.4} at={at:.3}",
                            d.phrase.key(),
                            d.score,
                        ));
                        on_event(ListenerEvent::Detected {
                            generation,
                            token: token.clone(),
                            phrase: d.phrase,
                            score: d.score,
                            at,
                        });
                    }
                }
                Err(message) => {
                    wake_log(&format!("detector feed failed gen={generation} error={message}"));
                    on_event(ListenerEvent::Failed {
                        generation,
                        kind: FailureKind::Wake,
                        message,
                    });
                    failed = true;
                    break;
                }
            }
        }
        stream.stop();
        drop(stream);
        drop(guard);
        if !failed {
            let why = if paused_break {
                "paused"
            } else if preempted.load(Ordering::SeqCst) {
                "preempted"
            } else {
                "stopped"
            };
            wake_log(&format!("mic released gen={generation} reason={why}"));
        }
        if failed {
            return;
        }
        if paused_break {
            continue;
        }
        if preempted.load(Ordering::SeqCst) {
            // Let the owner that preempted us take the microphone first; then wait for it to finish.
            let mut took_over = false;
            let deadline = std::time::Instant::now() + Duration::from_millis(100);
            while !control.stopped() {
                if mic::current_owner().is_some_and(|owner| owner != MicOwner::Wake) {
                    took_over = true;
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            if took_over {
                let mut watch = mic::watch_free();
                while !control.stopped() {
                    if watch.wait(Duration::from_millis(50)) {
                        break;
                    }
                }
            }
        }
    }
}

struct CaptureMeters {
    resampler: crate::recorder::Resampler,
    chunks: u64,
    in_samples: u64,
    out_samples: u64,
    clipped: u64,
    peak: f32,
    sum_sq: f64,
}

#[derive(Default)]
struct MeterSnapshot {
    chunks: u64,
    in_samples: u64,
    out_samples: u64,
    clipped: u64,
    peak: f32,
    sum_sq: f64,
}

impl MeterSnapshot {
    fn rms(&self) -> f32 {
        if self.out_samples == 0 {
            0.0
        } else {
            (self.sum_sq / self.out_samples as f64).sqrt() as f32
        }
    }
}

impl CaptureMeters {
    fn new(rate: u32) -> Self {
        Self {
            resampler: crate::recorder::Resampler::new(rate, 1).expect("valid source rate"),
            chunks: 0,
            in_samples: 0,
            out_samples: 0,
            clipped: 0,
            peak: 0.0,
            sum_sq: 0.0,
        }
    }

    fn take_window(&mut self) -> MeterSnapshot {
        let snap = MeterSnapshot {
            chunks: self.chunks,
            in_samples: self.in_samples,
            out_samples: self.out_samples,
            clipped: self.clipped,
            peak: self.peak,
            sum_sq: self.sum_sq,
        };
        self.chunks = 0;
        self.in_samples = 0;
        self.out_samples = 0;
        self.clipped = 0;
        self.peak = 0.0;
        self.sum_sq = 0.0;
        snap
    }
}

fn apply_settings(detector: &mut dyn DetectorBackend, settings: &DetectorSettings) {
    detector.set_enabled(Phrase::Nexus, settings.nexus);
    detector.set_enabled(Phrase::HeyNexus, settings.hey_nexus);
    detector.set_sensitivity(&settings.sensitivity);
}

fn acquire_wake(control: &ListenerControl) -> Option<MicGuard> {
    let mut logged_wait = false;
    loop {
        if control.stopped() {
            return None;
        }
        match mic::acquire(MicOwner::Wake) {
            Ok(guard) => {
                if logged_wait {
                    wake_log("mic acquired after wait");
                }
                return Some(guard);
            }
            Err(message) => {
                if !logged_wait {
                    logged_wait = true;
                    wake_log(&format!("mic busy: {message}; waiting"));
                }
                let mut watch = mic::watch_free();
                let free = watch.wait(Duration::from_millis(50));
                if control.stopped() {
                    return None;
                }
                if free {
                    continue;
                }
            }
        }
    }
}

fn now_unix() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

struct FrameQueue {
    inner: Mutex<VecDeque<Vec<i16>>>,
    ready: Condvar,
    capacity: usize,
    dropped: AtomicU64,
}

impl FrameQueue {
    fn new(capacity: usize) -> Self {
        Self {
            inner: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
            capacity: capacity.max(1),
            dropped: AtomicU64::new(0),
        }
    }

    fn push(&self, frame: Vec<i16>) {
        let mut queue = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut dropped = 0u64;
        while queue.len() >= self.capacity {
            queue.pop_front();
            dropped += 1;
        }
        if dropped > 0 {
            self.dropped.fetch_add(dropped, Ordering::Relaxed);
        }
        queue.push_back(frame);
        self.ready.notify_one();
    }

    fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    fn pop_timeout(&self, timeout: Duration) -> Option<Vec<i16>> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut guard = guard;
        if guard.is_empty() {
            let (g, _) = self
                .ready
                .wait_timeout(guard, timeout)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = g;
        }
        guard.pop_front()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

pub(crate) struct DetectedPhrase {
    pub phrase: Phrase,
    pub score: f32,
}

/// One detector feed: any detections plus the best near-miss score per phrase (index 0 Nexus,
/// 1 Hey Nexus) seen across the steps it produced.
pub(crate) struct FeedOutcome {
    pub detections: Vec<DetectedPhrase>,
    pub scores: [Option<f32>; 2],
}

impl FeedOutcome {
    fn empty() -> Self {
        Self {
            detections: Vec::new(),
            scores: [None, None],
        }
    }
}

pub(crate) trait DetectorBackend: Send {
    fn set_enabled(&mut self, phrase: Phrase, enabled: bool);
    fn set_sensitivity(&mut self, sensitivity: &str);
    fn feed(&mut self, pcm: &[i16]) -> Result<FeedOutcome, String>;
    fn reset(&mut self);
}

pub(crate) trait SourceBackend: Send + Sync {
    fn sample_rate(&self) -> u32 {
        48_000
    }
    fn open(&self, on_samples: SampleSink) -> Result<Box<dyn SourceStream>, String>;
}

pub(crate) trait SourceStream: Send {
    fn stop(&self);
}

struct CoreMlDetector(nexus_wake::Detector);

impl DetectorBackend for CoreMlDetector {
    fn set_enabled(&mut self, phrase: Phrase, enabled: bool) {
        let phrase = match phrase {
            Phrase::Nexus => nexus_wake::Phrase::Nexus,
            Phrase::HeyNexus => nexus_wake::Phrase::HeyNexus,
        };
        self.0.set_enabled(phrase, enabled);
    }

    fn set_sensitivity(&mut self, sensitivity: &str) {
        self.0.set_sensitivity(
            nexus_wake::Sensitivity::parse(sensitivity).unwrap_or(nexus_wake::Sensitivity::Normal),
        );
    }

    fn feed(&mut self, pcm: &[i16]) -> Result<FeedOutcome, String> {
        let steps = self.0.feed_i16(pcm).map_err(|e| e.to_string())?;
        let mut outcome = FeedOutcome::empty();
        for step in steps {
            for (idx, key) in ["nexus", "hey_nexus"].into_iter().enumerate() {
                if let Some(score) = step.scores.get(key).and_then(|s| *s) {
                    outcome.scores[idx] = Some(outcome.scores[idx].map_or(score, |m| m.max(score)));
                }
            }
            if let Some(d) = step.detection {
                outcome.detections.push(DetectedPhrase {
                    phrase: match d.phrase {
                        nexus_wake::Phrase::Nexus => Phrase::Nexus,
                        nexus_wake::Phrase::HeyNexus => Phrase::HeyNexus,
                    },
                    score: d.score,
                });
            }
        }
        Ok(outcome)
    }

    fn reset(&mut self) {
        self.0.reset();
    }
}

struct MediaSource;

struct MediaStream {
    stream: rune_media_av::AudioInputStream,
}

impl SourceBackend for MediaSource {
    fn open(&self, on_samples: SampleSink) -> Result<Box<dyn SourceStream>, String> {
        let config = rune_media_av::AudioInputConfig::new(48_000, 1)
            .buffer_duration(Duration::from_millis(500))
            .on_samples(move |chunk: &[f32]| on_samples(chunk));
        let stream = rune_media_av::AudioInputStream::open(config).map_err(|e| e.to_string())?;
        Ok(Box::new(MediaStream { stream }))
    }
}

impl SourceStream for MediaStream {
    fn stop(&self) {
        self.stream.stop();
    }
}

impl Drop for MediaStream {
    fn drop(&mut self) {
        self.stream.stop();
    }
}

struct SilentDetector;

impl DetectorBackend for SilentDetector {
    fn set_enabled(&mut self, _: Phrase, _: bool) {}
    fn set_sensitivity(&mut self, _: &str) {}
    fn feed(&mut self, _: &[i16]) -> Result<FeedOutcome, String> {
        Ok(FeedOutcome::empty())
    }
    fn reset(&mut self) {}
}

struct SilentSource;

struct SilentStream;

impl SourceBackend for SilentSource {
    fn open(&self, _: SampleSink) -> Result<Box<dyn SourceStream>, String> {
        Ok(Box::new(SilentStream))
    }
}

impl SourceStream for SilentStream {
    fn stop(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct FakeDetectorState {
        resets: AtomicUsize,
        feeds: AtomicUsize,
        detect_next: AtomicBool,
        enabled: Mutex<(bool, bool, String)>,
    }

    struct FakeDetector(Arc<FakeDetectorState>);

    impl DetectorBackend for FakeDetector {
        fn set_enabled(&mut self, phrase: Phrase, enabled: bool) {
            let mut state = self.0.enabled.lock().unwrap();
            match phrase {
                Phrase::Nexus => state.0 = enabled,
                Phrase::HeyNexus => state.1 = enabled,
            }
        }
        fn set_sensitivity(&mut self, sensitivity: &str) {
            self.0.enabled.lock().unwrap().2 = sensitivity.to_owned();
        }
        fn feed(&mut self, _: &[i16]) -> Result<FeedOutcome, String> {
            self.0.feeds.fetch_add(1, Ordering::SeqCst);
            if self.0.detect_next.swap(false, Ordering::SeqCst) {
                Ok(FeedOutcome {
                    detections: vec![DetectedPhrase {
                        phrase: Phrase::Nexus,
                        score: 0.9,
                    }],
                    scores: [Some(0.9), Some(0.1)],
                })
            } else {
                Ok(FeedOutcome::empty())
            }
        }
        fn reset(&mut self) {
            self.0.resets.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct FakeSource {
        opened: AtomicUsize,
        stopped: AtomicUsize,
        callback: Mutex<Option<SampleCallback>>,
    }

    struct FakeStream(Arc<FakeSource>);

    impl SourceStream for FakeStream {
        fn stop(&self) {
            self.0.stopped.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl SourceBackend for Arc<FakeSource> {
        fn sample_rate(&self) -> u32 {
            16_000
        }
        fn open(&self, on_samples: SampleSink) -> Result<Box<dyn SourceStream>, String> {
            *self.callback.lock().unwrap() = Some(Arc::from(on_samples));
            self.opened.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(FakeStream(self.clone())))
        }
    }

    fn wait_until(timeout: Duration, mut ready: impl FnMut() -> bool) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            if ready() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        ready()
    }

    fn start_fake(
        paused: bool,
        settings: DetectorSettings,
        events: std::sync::mpsc::Sender<ListenerEvent>,
    ) -> (Listener, Arc<FakeDetectorState>, Arc<FakeSource>) {
        let detector = Arc::new(FakeDetectorState {
            resets: AtomicUsize::new(0),
            feeds: AtomicUsize::new(0),
            detect_next: AtomicBool::new(false),
            enabled: Mutex::new((true, true, "normal".into())),
        });
        let source = Arc::new(FakeSource {
            opened: AtomicUsize::new(0),
            stopped: AtomicUsize::new(0),
            callback: Mutex::new(None),
        });
        let control = Arc::new(ListenerControl::new(settings, paused));
        let made = detector.clone();
        let events = Arc::new(move |ev| {
            let _ = events.send(ev);
        });
        let listener = spawn(
            control,
            7,
            "tok".into(),
            events,
            Box::new(move |_| Ok(Box::new(FakeDetector(made)) as Box<dyn DetectorBackend>)),
            Box::new(source.clone()),
        );
        (listener, detector, source)
    }

    #[test]
    fn the_frame_queue_is_bounded_and_drops_the_oldest_frame() {
        let queue = FrameQueue::new(4);
        for i in 0..6 {
            queue.push(vec![i]);
        }
        assert_eq!(queue.len(), 4);
        assert_eq!(queue.dropped(), 2);
        let oldest = queue.pop_timeout(Duration::from_millis(1)).unwrap();
        assert_eq!(oldest, vec![2], "the oldest frames were dropped");
    }

    #[test]
    fn dictation_preempts_the_listener_and_it_resumes_with_a_reset() {
        let _lock = crate::mic::test_guard();
        let (tx, _rx) = std::sync::mpsc::channel();
        let settings = DetectorSettings {
            nexus: true,
            hey_nexus: true,
            sensitivity: "normal".into(),
        };
        let (mut listener, detector, source) = start_fake(false, settings, tx);
        assert!(wait_until(Duration::from_secs(2), || mic::current_owner()
            == Some(MicOwner::Wake)
            && source.opened.load(Ordering::SeqCst) == 1));
        let resets_before = detector.resets.load(Ordering::SeqCst);

        let dictation = mic::acquire(MicOwner::Dictation)
            .expect("dictation preempts wake within its release timeout");
        assert_eq!(mic::current_owner(), Some(MicOwner::Dictation));
        assert!(
            source.stopped.load(Ordering::SeqCst) >= 1,
            "wake released its input stream"
        );
        drop(dictation);

        assert!(wait_until(Duration::from_secs(2), || mic::current_owner()
            == Some(MicOwner::Wake)
            && source.opened.load(Ordering::SeqCst) >= 2));
        assert!(
            detector.resets.load(Ordering::SeqCst) > resets_before,
            "resume resets the detector"
        );
        listener.stop();
        assert!(listener.wait_done(Duration::from_secs(2)));
        listener.join();
    }

    #[test]
    fn paused_frames_are_discarded_and_resume_resets_the_detector() {
        let _lock = crate::mic::test_guard();
        let (tx, _rx) = std::sync::mpsc::channel();
        let settings = DetectorSettings {
            nexus: true,
            hey_nexus: true,
            sensitivity: "normal".into(),
        };
        let (mut listener, detector, source) = start_fake(false, settings, tx);
        assert!(wait_until(Duration::from_secs(2), || source
            .callback
            .lock()
            .unwrap()
            .is_some()
            && mic::current_owner() == Some(MicOwner::Wake)));
        let callback = source.callback.lock().unwrap().clone().unwrap();
        let resets_before = detector.resets.load(Ordering::SeqCst);

        listener.set_paused(true);
        std::thread::sleep(Duration::from_millis(40));
        for _ in 0..4 {
            callback(&vec![0.1f32; 160]);
        }
        std::thread::sleep(Duration::from_millis(60));
        assert!(
            wait_until(Duration::from_secs(1), || {
                mic::current_owner().is_none() && source.stopped.load(Ordering::SeqCst) >= 1
            }),
            "pausing releases the microphone and stops the input stream"
        );
        assert_eq!(
            detector.feeds.load(Ordering::SeqCst),
            0,
            "paused audio never reaches the detector"
        );

        listener.set_paused(false);
        assert!(wait_until(Duration::from_secs(2), || {
            mic::current_owner() == Some(MicOwner::Wake)
                && source.opened.load(Ordering::SeqCst) >= 2
        }));
        source
            .callback
            .lock()
            .unwrap()
            .clone()
            .unwrap()(&vec![0.1f32; 160]);
        assert!(wait_until(Duration::from_secs(1), || detector
            .feeds
            .load(Ordering::SeqCst)
            > 0));
        assert!(
            detector.resets.load(Ordering::SeqCst) > resets_before,
            "resume resets the detector"
        );
        listener.stop();
        assert!(listener.wait_done(Duration::from_secs(2)));
        listener.join();
    }

    #[test]
    fn a_fake_detection_emits_one_detected_event() {
        let _lock = crate::mic::test_guard();
        let (tx, rx) = std::sync::mpsc::channel();
        let settings = DetectorSettings {
            nexus: true,
            hey_nexus: true,
            sensitivity: "normal".into(),
        };
        let (mut listener, detector, source) = start_fake(false, settings, tx);
        assert!(wait_until(Duration::from_secs(2), || source
            .callback
            .lock()
            .unwrap()
            .is_some()));
        detector.detect_next.store(true, Ordering::SeqCst);
        let callback = source.callback.lock().unwrap().clone().unwrap();
        callback(&vec![0.1f32; 160]);
        let event = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("detection event");
        match event {
            ListenerEvent::Detected {
                generation,
                token,
                phrase,
                score,
                ..
            } => {
                assert_eq!(generation, 7);
                assert_eq!(token, "tok");
                assert_eq!(phrase, Phrase::Nexus);
                assert!((score - 0.9).abs() < 1e-6);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        listener.stop();
        assert!(listener.wait_done(Duration::from_secs(2)));
        listener.join();
    }

    #[test]
    fn embedded_detector_loads_and_detects_the_nexus_fixture() {
        // Real Core ML smoke test: the embedded models compile/load inside Rune's build and the fixture
        // "Nexus" clip is detected at 16 kHz mono PCM, fed in 80 ms streaming chunks.
        let wav = include_bytes!("../assets/fixtures/nexus_positive.wav");
        let (rate, channels, samples) = crate::voice::decode_wav(wav).expect("fixture WAV decodes");
        assert_eq!((rate, channels), (16_000, 1));
        let pcm: Vec<i16> = samples
            .iter()
            .map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)
            .collect();
        let load_started = std::time::Instant::now();
        let mut detector = nexus_wake::Detector::embedded(nexus_wake::DetectorOptions::default())
            .expect("embedded Core ML detector loads");
        let load_seconds = load_started.elapsed().as_secs_f64();
        let detect_started = std::time::Instant::now();
        let mut detected = None;
        for chunk in pcm.chunks(1_280) {
            for step in detector.feed_i16(chunk).expect("feed fixture PCM") {
                if let Some(detection) = step.detection {
                    detected = Some(detection);
                }
            }
        }
        let detect_seconds = detect_started.elapsed().as_secs_f64();
        let detection = detected.expect("the fixture detects Nexus");
        let at_seconds = detection.at_sample as f64 / 16_000.0;
        eprintln!(
            "nexus-wake smoke: load {load_seconds:.3}s, detect {detect_seconds:.3}s, phrase={}, score={:.4}, at={at_seconds:.2}s",
            detection.phrase.key(),
            detection.score
        );
        assert_eq!(detection.phrase, nexus_wake::Phrase::Nexus);
        assert!(
            (at_seconds - 2.16).abs() < 0.25,
            "detected at {at_seconds:.2}s"
        );
    }

    #[test]
    fn the_48k_listener_pipeline_resamples_and_detects_the_nexus_fixture() {
        // The fixture is 16 kHz mono; upsample to 48 kHz and feed it through the same resampler,
        // 20 ms chunking, clamp and i16 conversion the listener's capture callback uses.
        let wav = include_bytes!("../assets/fixtures/nexus_positive.wav");
        let (rate, channels, samples) = crate::voice::decode_wav(wav).expect("fixture WAV decodes");
        assert_eq!((rate, channels), (16_000, 1));
        let mut up = Vec::with_capacity(samples.len() * 3);
        for pair in samples.windows(2) {
            for step in 0..3 {
                up.push(pair[0] + (pair[1] - pair[0]) * (step as f32 / 3.0));
            }
        }
        let mut meters = CaptureMeters::new(48_000);
        let mut detector =
            nexus_wake::Detector::embedded(nexus_wake::DetectorOptions::default())
                .expect("embedded detector");
        let started = std::time::Instant::now();
        let mut detected = None;
        let mut max_scores = [0.0f32; 2];
        for chunk in up.chunks(960) {
            meters.chunks += 1;
            meters.in_samples += chunk.len() as u64;
            let resampled = meters.resampler.push(chunk).expect("resample");
            let mut pcm = Vec::with_capacity(resampled.len());
            for s in resampled {
                let c = s.clamp(-1.0, 1.0);
                if (s - c).abs() > 0.0 {
                    meters.clipped += 1;
                }
                meters.peak = meters.peak.max(c.abs());
                meters.sum_sq += f64::from(c) * f64::from(c);
                pcm.push((c * i16::MAX as f32) as i16);
            }
            meters.out_samples += pcm.len() as u64;
            for step in detector.feed_i16(&pcm).expect("feed fixture PCM") {
                for (idx, key) in ["nexus", "hey_nexus"].into_iter().enumerate() {
                    if let Some(score) = step.scores.get(key).and_then(|s| *s) {
                        max_scores[idx] = max_scores[idx].max(score);
                    }
                }
                if let Some(d) = step.detection {
                    detected = Some(d);
                }
            }
        }
        let snap = meters.take_window();
        let detection = detected.expect("the 48 kHz pipeline detects Nexus");
        eprintln!(
            "wake 48k pipeline: {} in -> {} at 16k in {:.3}s, rms={:.4}, peak={:.3}, clipped={}, max_nexus={:.3}, max_hey_nexus={:.3}, score={:.4}, at={:.2}s",
            snap.in_samples,
            snap.out_samples,
            started.elapsed().as_secs_f64(),
            snap.rms(),
            snap.peak,
            snap.clipped,
            max_scores[0],
            max_scores[1],
            detection.score,
            detection.at_sample as f64 / 16_000.0,
        );
        assert_eq!(detection.phrase, nexus_wake::Phrase::Nexus);
        assert_eq!(snap.in_samples / 3, snap.out_samples, "48k -> 16k keeps exact 3:1 duration");
    }

    #[test]
    #[ignore = "manual idle-listening CPU measurement"]
    fn wake_detector_cpu_with_a_paced_fake_feed() {
        let load = std::time::Instant::now();
        let mut detector = nexus_wake::Detector::embedded(nexus_wake::DetectorOptions::default())
            .expect("embedded detector");
        eprintln!("load {:.2}s", load.elapsed().as_secs_f64());
        fn cpu_seconds() -> f64 {
            let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
            assert_eq!(unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) }, 0);
            usage.ru_utime.tv_sec as f64
                + usage.ru_utime.tv_usec as f64 / 1e6
                + usage.ru_stime.tv_sec as f64
                + usage.ru_stime.tv_usec as f64 / 1e6
        }
        let frame = vec![0i16; 1_280];
        let start = std::time::Instant::now();
        let cpu_start = cpu_seconds();
        let mut chunks = 0u32;
        while start.elapsed().as_secs_f64() < 6.0 {
            let next = start + Duration::from_millis(80 * (chunks as u64 + 1));
            let _ = detector.feed_i16(&frame).expect("feed silence");
            chunks += 1;
            let now = std::time::Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            }
        }
        let elapsed = start.elapsed().as_secs_f64();
        let cpu = (cpu_seconds() - cpu_start).max(0.0);
        eprintln!(
            "paced feed: {} chunks in {:.2}s, process CPU {:.3}s = {:.1}%",
            chunks,
            elapsed,
            cpu,
            cpu / elapsed * 100.0
        );
    }

    #[test]
    fn a_silent_source_never_touches_the_real_microphone() {
        let _lock = crate::mic::test_guard();
        let (tx, _rx) = std::sync::mpsc::channel();
        let control = Arc::new(ListenerControl::new(
            DetectorSettings {
                nexus: true,
                hey_nexus: true,
                sensitivity: "normal".into(),
            },
            false,
        ));
        let events: EventFn = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });
        let mut listener = spawn(
            control,
            1,
            "tok".into(),
            events,
            Box::new(|_| Ok(Box::new(SilentDetector) as Box<dyn DetectorBackend>)),
            Box::new(SilentSource),
        );
        assert!(wait_until(Duration::from_secs(2), || mic::current_owner()
            == Some(MicOwner::Wake)));
        listener.stop();
        assert!(listener.wait_done(Duration::from_secs(2)));
        listener.join();
    }
}
