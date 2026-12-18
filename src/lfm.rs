//! LFM voice (docs/manager.md section 5): the Manager call's audio in `lfm` mode.
//!
//! Core starts the LFM server and proxies its voice protocol; the `nexus-voice` crate owns the microphone and
//! speaker (macOS, VoiceProcessingIO echo cancellation) and talks to Core's `/api/manager/lfm/voice`. This module
//! waits for the server to be ready, starts that session, and hands its events to the Manager as [`LfmEvent`]s.
//! While a session runs it holds the microphone (`MicOwner::ManagerLive`), so the wake listener and Rune's own
//! capture stay off it. Web, iOS and the phone layout have no such session: they say [`NEEDS_MACOS`].

pub const NEEDS_MACOS: &str = "LFM voice needs macOS";
pub const LOADING: &str = "Loading voice model\u{2026}";

use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// A fresh session generation; events and callbacks from older generations are ignored.
pub fn next_generation() -> u64 { NEXT_GENERATION.fetch_add(1, Ordering::SeqCst) }

/// What the voice session reports, independent of the platform.
#[derive(Debug, Clone, PartialEq)]
pub enum LfmEvent {
    Listening,
    Thinking,
    Speaking,
    Tool { name: String, text: String },
    Text(String),
    Done,
    /// The user interrupted (barge) or the turn was cancelled.
    Interrupted,
    Error(String),
    Closed,
    /// The resource summary, one line, when the session ended.
    Metrics(String),
    /// The microphone's raw 20 ms RMS level while the session runs.
    MicLevel { rms: f32, capturing: bool },
    /// The reply audio's RMS at the actual playback position while it plays.
    SpeechLevel { rms: f32 },
}

/// What the Manager shows for the voice, mapped from the latest [`LfmEvent`].
#[derive(Debug, Clone, PartialEq, Default)]
pub enum LfmStatus {
    #[default]
    Listening,
    Thinking,
    Speaking,
    Tool(String),
    Interrupted,
    Error(String),
}

impl LfmStatus {
    /// The status an event sets, if it sets one.
    pub fn after(event: &LfmEvent) -> Option<LfmStatus> {
        Some(match event {
            LfmEvent::Listening | LfmEvent::Done => LfmStatus::Listening,
            LfmEvent::Thinking => LfmStatus::Thinking,
            LfmEvent::Speaking => LfmStatus::Speaking,
            LfmEvent::Tool { name, .. } => LfmStatus::Tool(name.clone()),
            LfmEvent::Interrupted => LfmStatus::Interrupted,
            LfmEvent::Error(message) => LfmStatus::Error(message.clone()),
            LfmEvent::Text(_) | LfmEvent::Closed | LfmEvent::Metrics(_) | LfmEvent::MicLevel { .. } | LfmEvent::SpeechLevel { .. } => return None,
        })
    }
}

/// The LFM server's state from `GET /api/manager/lfm`.
#[derive(Debug, Clone, PartialEq)]
pub enum Readiness {
    Ready { pid: Option<u32> },
    Loading,
    Failed(String),
}

pub fn readiness(body: &serde_json::Value) -> Readiness {
    let detail = || body["error"].as_str().filter(|e| !e.is_empty()).map(str::to_owned);
    match body["state"].as_str().unwrap_or("") {
        "ready" => Readiness::Ready { pid: body["pid"].as_u64().map(|p| p as u32) },
        "error" => Readiness::Failed(detail().unwrap_or_else(|| "The voice model failed to load.".into())),
        "runtime_missing" => Readiness::Failed(detail().unwrap_or_else(|| "The LFM voice runtime is not installed. Run `nexus voice lfm init`.".into())),
        _ => Readiness::Loading,
    }
}

/// One line for the end of a session: the first few resource aggregates.
pub fn summarize<'a>(metrics: impl IntoIterator<Item = (&'a str, f64, f64)>) -> String {
    let parts: Vec<String> = metrics.into_iter().take(3).map(|(name, avg, peak)| format!("{name} avg {avg:.1} peak {peak:.1}")).collect();
    if parts.is_empty() { "Voice session ended".to_owned() } else { format!("Voice session ended \u{b7} {}", parts.join(" \u{b7} ")) }
}

#[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
pub use native::{is_running, open, set_muted, stop};

#[cfg(not(all(target_os = "macos", not(target_arch = "wasm32"))))]
pub fn is_running() -> bool { false }
#[cfg(not(all(target_os = "macos", not(target_arch = "wasm32"))))]
pub fn set_muted(_: bool) {}
#[cfg(not(all(target_os = "macos", not(target_arch = "wasm32"))))]
pub fn open(_: rune::AppHandle<crate::app::State>, _: String, _: u64) {}
/// Without a session there is nothing to say goodbye to: the stop reports at once.
#[cfg(not(all(target_os = "macos", not(target_arch = "wasm32"))))]
pub fn stop(handle: rune::AppHandle<crate::app::State>, generation: u64) {
    handle.update(move |s, _| crate::manager::lfm_stopped_for(s, generation, None));
}

#[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
mod native {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{Receiver, RecvTimeoutError};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use nexus_voice::session::{VoiceConfig, VoiceEvent, VoiceHandle, VoiceSession};
    use rune::AppHandle;

    use super::{LfmEvent, Readiness, readiness, summarize};
    use crate::app::State;

    const READY_TIMEOUT: Duration = Duration::from_secs(300);
    const READY_POLL: Duration = Duration::from_millis(500);

    static RUN: Mutex<Option<Run>> = Mutex::new(None);
    static OPENS: Mutex<Vec<(u64, Arc<AtomicBool>)>> = Mutex::new(Vec::new());

    struct Run {
        generation: u64,
        handle: VoiceHandle,
        events: Arc<Mutex<Receiver<VoiceEvent>>>,
        stopping: Arc<AtomicBool>,
        summary: Arc<Mutex<Option<String>>>,
        forwarder: Option<std::thread::JoinHandle<()>>,
        mic: crate::mic::MicGuard,
    }

    pub fn is_running() -> bool { RUN.lock().is_ok_and(|r| r.is_some()) }

    fn convert(event: VoiceEvent) -> Option<LfmEvent> {
        Some(match event {
            VoiceEvent::Listening => LfmEvent::Listening,
            VoiceEvent::Thinking | VoiceEvent::TurnSent { .. } => LfmEvent::Thinking,
            VoiceEvent::Speaking => LfmEvent::Speaking,
            VoiceEvent::Tool { name, text } => LfmEvent::Tool { name, text },
            VoiceEvent::AssistantText { text } => LfmEvent::Text(text),
            VoiceEvent::Done => LfmEvent::Done,
            VoiceEvent::Barge { .. } | VoiceEvent::Cancelled => LfmEvent::Interrupted,
            VoiceEvent::Error(message) => LfmEvent::Error(message),
            VoiceEvent::Closed => LfmEvent::Closed,
            VoiceEvent::Metrics(summary) => LfmEvent::Metrics(summarize(summary.metrics.iter().map(|(name, a)| (name.as_str(), a.avg, a.peak)))),
            VoiceEvent::MicLevel { rms, capturing } => LfmEvent::MicLevel { rms, capturing },
            VoiceEvent::SpeechLevel { rms } => LfmEvent::SpeechLevel { rms },
            VoiceEvent::Heard { .. } | VoiceEvent::TurnCheck { .. } | VoiceEvent::Fallback => return None,
        })
    }

    /// Wait for the LFM server, then start the voice session; the outcome goes to `manager::lfm_opened`.
    /// The microphone is claimed first (the wake listener lets go of it); a model still loading is cancelled by [`stop`].
    pub fn open(handle: AppHandle<State>, stream_id: String, generation: u64) {
        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(mut opens) = OPENS.lock() {
            for (_, old) in opens.iter() { old.store(true, Ordering::SeqCst); }
            opens.push((generation, cancel.clone()));
        }
        std::thread::spawn(move || {
            let result = start(&handle, &stream_id, generation, cancel);
            if let Ok(mut opens) = OPENS.lock() { opens.retain(|(g, _)| *g != generation); }
            handle.update(move |s, _| crate::manager::lfm_opened_for(s, generation, result));
        });
    }

    /// Stop and join any previous run so its forwarder can no longer emit events and its mic is free.
    fn stop_previous_run() {
        let previous = RUN.lock().ok().and_then(|mut slot| slot.take());
        if let Some(mut run) = previous {
            run.stopping.store(true, Ordering::SeqCst);
            run.handle.stop();
            if let Some(forwarder) = run.forwarder.take() { let _ = forwarder.join(); }
            drop(run.mic);
        }
    }

    fn start(handle: &AppHandle<State>, stream_id: &str, generation: u64, cancel: Arc<AtomicBool>) -> Result<(), String> {
        stop_previous_run();
        let mic = crate::mic::acquire(crate::mic::MicOwner::ManagerLive)?;
        let started = std::time::Instant::now();
        let pid = loop {
            if cancel.load(Ordering::SeqCst) { return Err("The voice call was ended.".to_owned()); }
            let body = crate::net::blocking("GET", "/api/manager/lfm", None)?;
            match readiness(&body) {
                Readiness::Ready { pid } => break pid,
                Readiness::Failed(message) => return Err(message),
                Readiness::Loading => {}
            }
            if started.elapsed() >= READY_TIMEOUT { return Err("The voice model took too long to load.".to_owned()); }
            std::thread::sleep(READY_POLL);
        };
        if cancel.load(Ordering::SeqCst) { return Err("The voice call was ended.".to_owned()); }
        let encoded = crate::panes::encode(stream_id);
        let url = crate::net::socket_url(&format!("/api/manager/lfm/voice?stream_id={encoded}"))?;
        let (turn_check_url, headers) = crate::net::media_url(&format!("/api/manager/lfm/turn-check?stream_id={encoded}"))?;
        let session_dir = crate::net::home().join("lfm-voice").join("sessions")
            .join(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()).to_string());
        let config = VoiceConfig { url, turn_check_url, headers, session_dir, server_pid: pid, wav_samples: None, sounds: true, volume: 1.0, barge_grace_ms: 600 };
        let (mut voice, events) = VoiceSession::start(config);
        if cancel.load(Ordering::SeqCst) {
            voice.stop();
            return Err("The voice call was ended.".to_owned());
        }
        let events = Arc::new(Mutex::new(events));
        let stopping = Arc::new(AtomicBool::new(false));
        let summary = Arc::new(Mutex::new(None));
        let forwarder = {
            let (events, stopping, summary, handle) = (events.clone(), stopping.clone(), summary.clone(), handle.clone());
            std::thread::spawn(move || loop {
                let next = match events.lock() {
                    Ok(rx) => rx.recv_timeout(Duration::from_millis(100)),
                    Err(_) => {
                        if !stopping.load(Ordering::SeqCst) {
                            handle.update(move |s, _| crate::manager::lfm_event_for(s, generation, LfmEvent::Closed));
                        }
                        return;
                    }
                };
                match next {
                    Ok(event) => {
                        let Some(event) = convert(event) else { continue };
                        if stopping.load(Ordering::SeqCst) {
                            if let (LfmEvent::Metrics(line), Ok(mut slot)) = (event, summary.lock()) { *slot = Some(line); }
                        } else {
                            handle.update(move |s, _| crate::manager::lfm_event_for(s, generation, event));
                        }
                    }
                    Err(RecvTimeoutError::Timeout) if stopping.load(Ordering::SeqCst) => return,
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        if !stopping.load(Ordering::SeqCst) {
                            handle.update(move |s, _| crate::manager::lfm_event_for(s, generation, LfmEvent::Closed));
                        }
                        return;
                    }
                }
            })
        };
        if cancel.load(Ordering::SeqCst) {
            stopping.store(true, Ordering::SeqCst);
            voice.stop();
            let _ = forwarder.join();
            return Err("The voice call was ended.".to_owned());
        }
        let mut slot = match RUN.lock() {
            Ok(slot) => slot,
            Err(_) => {
                stopping.store(true, Ordering::SeqCst);
                voice.stop();
                let _ = forwarder.join();
                return Err("The voice session could not be stored.".to_owned());
            }
        };
        if cancel.load(Ordering::SeqCst) {
            drop(slot);
            stopping.store(true, Ordering::SeqCst);
            voice.stop();
            let _ = forwarder.join();
            return Err("The voice call was ended.".to_owned());
        }
        if slot.as_ref().is_some_and(|r| r.generation > generation) {
            drop(slot);
            stopping.store(true, Ordering::SeqCst);
            voice.stop();
            let _ = forwarder.join();
            return Err("The voice call was replaced by a newer session.".to_owned());
        }
        if let Some(mut old) = slot.take() {
            old.stopping.store(true, Ordering::SeqCst);
            old.handle.stop();
            if let Some(f) = old.forwarder.take() { let _ = f.join(); }
            drop(old.mic);
        }
        *slot = Some(Run { generation, handle: voice, events, stopping, summary, forwarder: Some(forwarder), mic });
        Ok(())
    }

    pub fn set_muted(muted: bool) {
        if let Ok(run) = RUN.lock() {
            if let Some(run) = run.as_ref() {
                if muted { run.handle.mute() } else { run.handle.unmute() }
            }
        }
    }

    /// End the session. The crate plays its goodbye and saves its metrics (that blocks), so it runs on its own
    /// thread and `manager::lfm_stopped` reports the end with the metrics line. Also cancels a model still loading.
    pub fn stop(handle: AppHandle<State>, generation: u64) {
        if let Ok(opens) = OPENS.lock() {
            for (g, cancel) in opens.iter() { if *g == generation { cancel.store(true, Ordering::SeqCst); } }
        }
        let run = RUN.lock().ok().and_then(|mut r| {
            if r.as_ref().is_some_and(|x| x.generation == generation) { r.take() } else { None }
        });
        let Some(mut run) = run else {
            handle.update(move |s, _| crate::manager::lfm_stopped_for(s, generation, None));
            return;
        };
        std::thread::spawn(move || {
            run.stopping.store(true, Ordering::SeqCst);
            run.handle.stop();
            if let Some(forwarder) = run.forwarder.take() { let _ = forwarder.join(); }
            let mut line = run.summary.lock().ok().and_then(|mut l| l.take());
            if let Ok(rx) = run.events.lock() {
                for event in rx.try_iter() {
                    if let Some(LfmEvent::Metrics(l)) = convert(event) { line = Some(l); }
                }
            }
            drop(run.mic);
            handle.update(move |s, _| crate::manager::lfm_stopped_for(s, generation, line));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn readiness_follows_core_states() {
        assert_eq!(readiness(&json!({"state": "ready", "pid": 42})), Readiness::Ready { pid: Some(42) });
        assert_eq!(readiness(&json!({"state": "starting"})), Readiness::Loading);
        assert_eq!(readiness(&json!({"state": "absent"})), Readiness::Loading);
        assert!(matches!(readiness(&json!({"state": "error", "error": "boom"})), Readiness::Failed(m) if m == "boom"));
        assert!(matches!(readiness(&json!({"state": "runtime_missing"})), Readiness::Failed(m) if m.contains("nexus voice lfm init")));
    }

    #[test]
    fn events_map_to_statuses() {
        use LfmEvent as E;
        let cases = [
            (E::Listening, Some(LfmStatus::Listening)),
            (E::Done, Some(LfmStatus::Listening)),
            (E::Thinking, Some(LfmStatus::Thinking)),
            (E::Speaking, Some(LfmStatus::Speaking)),
            (E::Tool { name: "delegate".into(), text: String::new() }, Some(LfmStatus::Tool("delegate".into()))),
            (E::Interrupted, Some(LfmStatus::Interrupted)),
            (E::Error("x".into()), Some(LfmStatus::Error("x".into()))),
            (E::Text("hi".into()), None),
            (E::MicLevel { rms: 0.1, capturing: true }, None),
            (E::SpeechLevel { rms: 0.2 }, None),
        ];
        for (event, status) in cases { assert_eq!(LfmStatus::after(&event), status, "{event:?}"); }
    }

    #[test]
    fn the_metrics_line_names_the_first_three_aggregates() {
        assert_eq!(summarize([]), "Voice session ended");
        assert_eq!(summarize([("cpu", 1.0, 2.0), ("mem", 3.0, 4.0), ("gpu", 5.0, 6.0), ("x", 7.0, 8.0)]),
            "Voice session ended \u{b7} cpu avg 1.0 peak 2.0 \u{b7} mem avg 3.0 peak 4.0 \u{b7} gpu avg 5.0 peak 6.0");
    }

    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    #[test]
    fn the_microphone_is_claimed_over_the_wake_listener_and_released() {
        use crate::mic::{MicOwner, acquire, current_owner};
        use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};
        let _guard = crate::mic::test_guard();
        let wake = acquire(MicOwner::Wake).unwrap();
        let asked = Arc::new(AtomicBool::new(false));
        let slot = Arc::new(Mutex::new(None));
        let (flag, release) = (asked.clone(), slot.clone());
        wake.set_stop_callback(move || { flag.store(true, Ordering::SeqCst); release.lock().unwrap().take(); });
        *slot.lock().unwrap() = Some(wake);
        let mic = acquire(MicOwner::ManagerLive).unwrap();
        assert!(asked.load(Ordering::SeqCst), "the wake listener was asked to stop");
        assert_eq!(current_owner(), Some(MicOwner::ManagerLive));
        assert!(acquire(MicOwner::Wake).is_err());
        drop(mic);
        assert!(acquire(MicOwner::Wake).is_ok());
    }
}
