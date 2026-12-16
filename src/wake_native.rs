//! Native macOS wake listener: one detector worker thread owns the microphone guard, resamples
//! 48 kHz capture to 16 kHz and feeds a bounded frame queue (oldest dropped on overflow). The
//! audio callback only resamples and queues; the detector loads and runs on the worker thread.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::mic::{self, MicGuard, MicOwner};
use crate::wake::{DetectorSettings, Phrase};

const QUEUE_CHUNKS: usize = 32;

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
        if std::env::var_os("NEXUS_RUNE_WAKE_TEST").is_some() {
            // Headless UI/smoke runs: keep the lease state and header real without touching the device.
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
            let detector = nexus_wake::Detector::embedded(options).map_err(|e| e.to_string())?;
            eprintln!(
                "wake detector loaded in {:.2}s",
                started.elapsed().as_secs_f64()
            );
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
    while !control.stopped() {
        let Some(guard) = acquire_wake(&control) else {
            return;
        };
        let preempted = Arc::new(AtomicBool::new(false));
        let flag = preempted.clone();
        if !guard.set_stop_callback(move || flag.store(true, Ordering::SeqCst)) {
            drop(guard);
            continue;
        }
        if preempted.load(Ordering::SeqCst) {
            drop(guard);
            continue;
        }
        let queue = Arc::new(FrameQueue::new(QUEUE_CHUNKS));
        let callback = {
            let queue = queue.clone();
            let control = control.clone();
            let rate = source.sample_rate();
            let resampler =
                Mutex::new(crate::recorder::Resampler::new(rate, 1).expect("valid source rate"));
            move |chunk: &[f32]| {
                if control.stopped() || control.is_paused() {
                    return;
                }
                let Ok(mut resampler) = resampler.lock() else {
                    return;
                };
                let Ok(resampled) = resampler.push(chunk) else {
                    return;
                };
                if resampled.is_empty() {
                    return;
                }
                let pcm: Vec<i16> = resampled
                    .into_iter()
                    .map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)
                    .collect();
                queue.push(pcm);
            }
        };
        let stream = match source.open(Box::new(callback)) {
            Ok(stream) => stream,
            Err(message) => {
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
        let mut need_reset = false;
        let mut was_paused = false;
        let mut failed = false;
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
                if !was_paused {
                    need_reset = true;
                }
                was_paused = true;
                queue.clear();
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            was_paused = false;
            if need_reset {
                detector.reset();
                need_reset = false;
            }
            let Some(frame) = queue.pop_timeout(Duration::from_millis(20)) else {
                continue;
            };
            match detector.feed(&frame) {
                Ok(detections) => {
                    for d in detections {
                        let at = now_unix();
                        eprintln!(
                            "wake detected phrase={} score={:.4} at={:.3}",
                            d.phrase.key(),
                            d.score,
                            at
                        );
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
        if failed {
            return;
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

fn apply_settings(detector: &mut dyn DetectorBackend, settings: &DetectorSettings) {
    detector.set_enabled(Phrase::Nexus, settings.nexus);
    detector.set_enabled(Phrase::HeyNexus, settings.hey_nexus);
    detector.set_sensitivity(&settings.sensitivity);
}

fn acquire_wake(control: &ListenerControl) -> Option<MicGuard> {
    loop {
        if control.stopped() {
            return None;
        }
        match mic::acquire(MicOwner::Wake) {
            Ok(guard) => return Some(guard),
            Err(_) => {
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
}

impl FrameQueue {
    fn new(capacity: usize) -> Self {
        Self {
            inner: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
            capacity: capacity.max(1),
        }
    }

    fn push(&self, frame: Vec<i16>) {
        let mut queue = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while queue.len() >= self.capacity {
            queue.pop_front();
        }
        queue.push_back(frame);
        self.ready.notify_one();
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

    fn clear(&self) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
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

pub(crate) trait DetectorBackend: Send {
    fn set_enabled(&mut self, phrase: Phrase, enabled: bool);
    fn set_sensitivity(&mut self, sensitivity: &str);
    fn feed(&mut self, pcm: &[i16]) -> Result<Vec<DetectedPhrase>, String>;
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

    fn feed(&mut self, pcm: &[i16]) -> Result<Vec<DetectedPhrase>, String> {
        let steps = self.0.feed_i16(pcm).map_err(|e| e.to_string())?;
        Ok(steps
            .into_iter()
            .filter_map(|step| {
                step.detection.map(|d| DetectedPhrase {
                    phrase: match d.phrase {
                        nexus_wake::Phrase::Nexus => Phrase::Nexus,
                        nexus_wake::Phrase::HeyNexus => Phrase::HeyNexus,
                    },
                    score: d.score,
                })
            })
            .collect())
    }

    fn reset(&mut self) {
        self.0.reset();
    }
}

struct MediaSource;

struct MediaStream {
    stream: rune_media::AudioInputStream,
}

impl SourceBackend for MediaSource {
    fn open(&self, on_samples: SampleSink) -> Result<Box<dyn SourceStream>, String> {
        let config = rune_media::AudioInputConfig::new(48_000, 1)
            .buffer_duration(Duration::from_millis(500))
            .on_samples(move |chunk: &[f32]| on_samples(chunk));
        let stream = rune_media::AudioInputStream::open(config).map_err(|e| e.to_string())?;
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
    fn feed(&mut self, _: &[i16]) -> Result<Vec<DetectedPhrase>, String> {
        Ok(Vec::new())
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
        fn feed(&mut self, _: &[i16]) -> Result<Vec<DetectedPhrase>, String> {
            self.0.feeds.fetch_add(1, Ordering::SeqCst);
            if self.0.detect_next.swap(false, Ordering::SeqCst) {
                Ok(vec![DetectedPhrase {
                    phrase: Phrase::Nexus,
                    score: 0.9,
                }])
            } else {
                Ok(Vec::new())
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
        assert_eq!(
            detector.feeds.load(Ordering::SeqCst),
            0,
            "paused audio never reaches the detector"
        );

        listener.set_paused(false);
        callback(&vec![0.1f32; 160]);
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
