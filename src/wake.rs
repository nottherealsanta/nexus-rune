//! Offline wake word (plan 83). The Core listener lease is a small state machine; the native
//! macOS listener lives in `wake_native`. The browser and iOS never acquire or listen, and their
//! Settings hide the wake rows.

use serde_json::{Value, json};

use crate::app::State;
use crate::net;
use crate::{fmt, recorder};

pub const AVAILABLE: bool = cfg!(all(target_os = "macos", not(target_arch = "wasm32")));

/// Append one `[wake]` line to the persistent rune-audio log (all platforms log only where audio exists).
pub(crate) fn wake_log(line: impl AsRef<str>) {
    crate::manager_live::log_wake(line.as_ref());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phrase {
    Nexus,
    HeyNexus,
}

impl Phrase {
    pub fn key(self) -> &'static str {
        match self {
            Self::Nexus => "nexus",
            Self::HeyNexus => "hey_nexus",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Nexus => "Nexus",
            Self::HeyNexus => "Hey Nexus",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectorSettings {
    pub nexus: bool,
    pub hey_nexus: bool,
    pub sensitivity: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct WakeSettings {
    pub enabled: Option<bool>,
    pub nexus: Option<bool>,
    pub hey_nexus: Option<bool>,
    pub sensitivity: Option<String>,
}

impl WakeSettings {
    pub const DEFAULT_ENABLED: bool = false;
    pub const DEFAULT_NEXUS: bool = true;
    pub const DEFAULT_HEY_NEXUS: bool = true;
    pub const DEFAULT_SENSITIVITY: &'static str = "normal";

    pub fn enabled(&self) -> bool {
        self.enabled.unwrap_or(Self::DEFAULT_ENABLED)
    }
    pub fn nexus(&self) -> bool {
        self.nexus.unwrap_or(Self::DEFAULT_NEXUS)
    }
    pub fn hey_nexus(&self) -> bool {
        self.hey_nexus.unwrap_or(Self::DEFAULT_HEY_NEXUS)
    }
    pub fn sensitivity(&self) -> &str {
        self.sensitivity
            .as_deref()
            .filter(|s| matches!(*s, "low" | "normal" | "high"))
            .unwrap_or(Self::DEFAULT_SENSITIVITY)
    }

    pub fn set_sensitivity(&mut self, value: &str) {
        self.sensitivity = Some(
            match value {
                "low" | "high" => value,
                _ => "normal",
            }
            .to_owned(),
        );
    }

    pub fn detector_settings(&self) -> DetectorSettings {
        DetectorSettings {
            nexus: self.nexus(),
            hey_nexus: self.hey_nexus(),
            sensitivity: self.sensitivity().to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lease {
    pub token: String,
    pub stream_id: String,
    pub lease_seconds: f64,
    pub heartbeat_seconds: f64,
    pub heartbeat_at: f64,
    pub heartbeat_in_flight: bool,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Header {
    Off,
    Listening,
    Elsewhere,
    Error,
}

impl Header {
    pub fn label(self) -> String {
        match self {
            Self::Off => settings_row_label(),
            Self::Listening | Self::Error => crate::commands::ui_text("wake.header.listening", &[]),
            Self::Elsewhere => crate::commands::ui_text("wake.header.elsewhere", &[]),
        }
    }
}

fn settings_row_label() -> String {
    crate::commands::manifest()["settings"]["section"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|section| section["row"].as_array().into_iter().flatten())
        .find(|row| row["id"] == "dictation.wake")
        .and_then(|row| row["label"].as_str())
        .unwrap_or("Listen for wake word")
        .to_owned()
}

#[derive(Clone, Debug, PartialEq)]
pub struct WakeError {
    pub status: Option<u16>,
    pub message: String,
}

impl From<net::ApiError> for WakeError {
    fn from(e: net::ApiError) -> Self {
        Self {
            status: e.status,
            message: e.message,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Acquire {
        generation: u64,
        stream_id: String,
    },
    Release {
        token: String,
    },
    Heartbeat {
        generation: u64,
        token: String,
    },
    FetchListener,
    FetchPlayback,
    StartListener {
        generation: u64,
        token: String,
    },
    StopListener,
    Playback {
        client_id: String,
        stream_id: String,
        playing: bool,
    },
}

#[derive(Default)]
pub struct Wake {
    pub settings: WakeSettings,
    pub client_id: String,
    pub stream_id: Option<String>,
    pub connected: bool,
    pub focused: bool,
    pub holder: Option<String>,
    pub holder_since: Option<Value>,
    pub playing: bool,
    pub playing_clients: Vec<String>,
    pub lease: Option<Lease>,
    acquiring: Option<u64>,
    next_generation: u64,
    pub want_hold: bool,
    pub local_playing: bool,
    /// Pre-generated wake chime samples (48 kHz mono), generated when the listener starts.
    pub chime: Vec<f32>,
    playback_reported: Option<(String, String, bool)>,
    pub error: Option<String>,
    failed: bool,
    actions: Vec<Action>,
    listener_started: bool,
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    runtime: Option<crate::wake_native::Listener>,
}

impl Wake {
    pub fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }
    pub fn take_error(&mut self) -> Option<String> {
        self.error.take()
    }
    fn queue(&mut self, action: Action) {
        self.actions.push(action);
    }

    pub fn detector_settings(&self) -> DetectorSettings {
        self.settings.detector_settings()
    }

    fn begin_acquire(&mut self) {
        if !AVAILABLE || !self.settings.enabled() || !self.connected {
            return;
        }
        let Some(stream_id) = self.stream_id.clone() else {
            return;
        };
        if self.lease.is_some() || self.acquiring.is_some() {
            return;
        }
        self.failed = false;
        self.next_generation += 1;
        let generation = self.next_generation;
        self.acquiring = Some(generation);
        self.want_hold = true;
        self.queue(Action::Acquire {
            generation,
            stream_id,
        });
    }

    fn stop_runtime_action(&mut self) {
        if self.listener_started {
            self.listener_started = false;
            self.queue(Action::StopListener);
        }
    }

    fn stop_listening(&mut self, release: bool) {
        self.want_hold = false;
        self.acquiring = None;
        if release {
            if let Some(lease) = self.lease.take() {
                self.queue(Action::Release { token: lease.token });
            }
        } else {
            self.lease = None;
        }
        self.stop_runtime_action();
        if !self.client_id.is_empty() && self.holder.as_deref() == Some(self.client_id.as_str()) {
            self.holder = None;
            self.holder_since = None;
        }
    }

    pub fn fail(&mut self, message: String) {
        self.error = Some(message);
        self.failed = true;
        self.stop_listening(true);
    }

    pub fn set_enabled(&mut self, on: bool) {
        let was = self.settings.enabled();
        self.settings.enabled = Some(on);
        self.error = None;
        self.failed = false;
        if !on {
            self.stop_listening(true);
        } else {
            // Turning the setting on is an interaction with this window: it counts as the focus
            // that asks for the listener even when Rune had no focus-change event to report.
            self.focused = true;
            if !was && self.connected {
                self.begin_acquire();
            }
        }
    }

    pub fn set_phrase(&mut self, phrase: Phrase, on: bool) {
        match phrase {
            Phrase::Nexus => self.settings.nexus = Some(on),
            Phrase::HeyNexus => self.settings.hey_nexus = Some(on),
        }
    }

    pub fn set_sensitivity(&mut self, value: &str) {
        self.settings.set_sensitivity(value);
    }

    pub fn focus(&mut self, focused: bool) {
        self.focused = focused;
        if focused && self.settings.enabled() && self.connected {
            self.error = None;
            self.failed = false;
            self.begin_acquire();
        }
    }

    pub fn connect(&mut self, stream_id: Option<String>, client_id: String) {
        let previous = self.stream_id.clone();
        let was_connected = self.connected;
        self.connected = true;
        if !client_id.is_empty() {
            self.client_id = client_id;
        }
        if stream_id.is_some() {
            self.stream_id = stream_id;
        }
        if !AVAILABLE {
            return;
        }
        if self.stream_id != previous || !was_connected {
            let was_holding =
                self.lease.is_some() || self.acquiring.is_some() || self.listener_started;
            if was_holding {
                self.want_hold = true;
            }
            self.acquiring = None;
            self.lease = None;
            self.stop_runtime_action();
            self.playback_reported = None;
            self.queue(Action::FetchListener);
            self.queue(Action::FetchPlayback);
            if self.local_playing {
                self.report_local_playback();
            }
            if self.settings.enabled() && (self.focused || self.want_hold) {
                self.want_hold = true;
                self.begin_acquire();
            }
        }
    }

    pub fn on_disconnected(&mut self) {
        let was_holding = self.lease.is_some() || self.acquiring.is_some() || self.listener_started;
        if was_holding {
            self.want_hold = true;
        }
        self.connected = false;
        self.stream_id = None;
        self.lease = None;
        self.acquiring = None;
        self.stop_runtime_action();
        self.holder = None;
        self.holder_since = None;
        self.playback_reported = None;
    }

    pub fn tick(&mut self, now: f64) {
        if !AVAILABLE || !self.connected || !self.settings.enabled() {
            return;
        }
        let Some(lease) = self.lease.as_ref() else {
            return;
        };
        if lease.heartbeat_in_flight || now < lease.heartbeat_at {
            return;
        }
        let generation = lease.generation;
        let token = lease.token.clone();
        if let Some(lease) = self.lease.as_mut() {
            lease.heartbeat_in_flight = true;
        }
        self.queue(Action::Heartbeat { generation, token });
    }

    pub fn on_acquire_result(
        &mut self,
        generation: u64,
        result: Result<(String, f64, f64), WakeError>,
        now: f64,
    ) {
        if self.acquiring != Some(generation) {
            if let Ok((token, _, _)) = result
                && !token.is_empty()
            {
                self.queue(Action::Release { token });
            }
            return;
        }
        self.acquiring = None;
        match result {
            Ok((token, lease_seconds, heartbeat_seconds)) if !token.is_empty() => {
                if !self.settings.enabled() || !self.connected || !self.want_hold {
                    self.queue(Action::Release { token });
                    return;
                }
                let heartbeat_seconds = if heartbeat_seconds > 0.0 {
                    heartbeat_seconds
                } else {
                    5.0
                };
                let stream_id = self.stream_id.clone().unwrap_or_default();
                self.lease = Some(Lease {
                    token: token.clone(),
                    stream_id,
                    lease_seconds,
                    heartbeat_seconds,
                    heartbeat_at: now + heartbeat_seconds,
                    heartbeat_in_flight: false,
                    generation,
                });
                self.error = None;
                self.failed = false;
                if !self.client_id.is_empty() {
                    self.holder = Some(self.client_id.clone());
                }
                self.listener_started = true;
                self.queue(Action::StartListener { generation, token });
            }
            Ok(_) => self.fail("Wake word: Core did not return a wake listener token".into()),
            Err(e) if e.status == Some(409) => {
                self.failed = false;
                self.stop_listening(false);
            }
            Err(e) => self.fail(format!("Wake word: {}", e.message)),
        }
    }

    pub fn on_heartbeat_result(
        &mut self,
        generation: u64,
        token: &str,
        result: Result<Value, WakeError>,
        now: f64,
    ) {
        let Some(lease) = self.lease.as_ref() else {
            return;
        };
        if lease.generation != generation || lease.token != token {
            return;
        }
        if let Some(lease) = self.lease.as_mut() {
            lease.heartbeat_in_flight = false;
            if result.is_ok() {
                lease.heartbeat_at = now + lease.heartbeat_seconds;
            }
        }
        match result {
            Ok(v) => {
                if v.get("holder_client_id").is_some() {
                    let holder = v
                        .get("holder_client_id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let since = v.get("since").cloned().filter(|v| !v.is_null());
                    if let Some(h) = &holder
                        && !self.client_id.is_empty()
                        && h != &self.client_id
                    {
                        self.apply_holder(holder, since);
                        return;
                    }
                    self.holder = holder;
                    self.holder_since = since;
                }
            }
            Err(e) if e.status == Some(409) => {
                self.failed = false;
                self.stop_listening(false);
            }
            Err(e) => self.fail(format!("Wake word: {}", e.message)),
        }
    }

    fn apply_holder(&mut self, holder: Option<String>, since: Option<Value>) {
        match holder {
            Some(h) if !self.client_id.is_empty() && h == self.client_id => {
                self.holder = Some(h);
                self.holder_since = since;
                if self.settings.enabled()
                    && self.connected
                    && self.lease.is_none()
                    && self.acquiring.is_none()
                    && (self.focused || self.want_hold)
                {
                    self.begin_acquire();
                }
            }
            Some(h) => {
                let had = self.lease.is_some()
                    || self.acquiring.is_some()
                    || self.listener_started
                    || self.want_hold;
                if had {
                    self.stop_listening(false);
                }
                self.holder = Some(h);
                self.holder_since = since;
            }
            None => {
                self.holder = None;
                self.holder_since = None;
            }
        }
    }

    pub fn on_listener_state(&mut self, v: &Value) {
        let holder = v
            .get("holder_client_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let since = v.get("since").cloned().filter(|v| !v.is_null());
        self.apply_holder(holder, since);
    }

    pub fn on_playback_state(&mut self, v: &Value) {
        self.playing = v.get("playing").and_then(Value::as_bool).unwrap_or(false);
        self.playing_clients = v
            .get("client_ids")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
    }

    pub fn event(&mut self, ev: &Value) {
        let ty = ev.get("type").and_then(Value::as_str).unwrap_or_default();
        let data = ev.get("data").unwrap_or(&Value::Null);
        if ty == "wake.listener" {
            self.on_listener_state(data);
        } else if ty == "voice.playback" {
            self.on_playback_state(data);
        }
    }

    fn report_local_playback(&mut self) {
        if !AVAILABLE || !self.connected {
            return;
        }
        let Some(stream_id) = self.stream_id.clone() else {
            return;
        };
        if self.client_id.is_empty() {
            return;
        }
        let want = (
            stream_id.clone(),
            self.client_id.clone(),
            self.local_playing,
        );
        if self.playback_reported.as_ref() == Some(&want) {
            return;
        }
        self.playback_reported = Some(want);
        let client_id = self.client_id.clone();
        let playing = self.local_playing;
        self.queue(Action::Playback {
            client_id,
            stream_id,
            playing,
        });
    }

    pub fn set_local_playing(&mut self, playing: bool) {
        if self.local_playing == playing {
            return;
        }
        self.local_playing = playing;
        self.report_local_playback();
    }

    pub fn header(&self) -> Header {
        if !self.settings.enabled() {
            return Header::Off;
        }
        if self.failed {
            return Header::Error;
        }
        if self.connected && (self.lease.is_some() || self.listener_started) {
            return Header::Listening;
        }
        if self.connected
            && self
                .holder
                .as_deref()
                .is_some_and(|h| !self.client_id.is_empty() && h != self.client_id)
        {
            return Header::Elsewhere;
        }
        Header::Off
    }

    pub fn shutdown(&mut self) -> Option<String> {
        self.connected = false;
        self.stream_id = None;
        self.acquiring = None;
        self.want_hold = false;
        self.listener_started = false;
        self.holder = None;
        self.lease.take().map(|lease| lease.token)
    }
}

/// Report a detection to Core and start the Manager (`POST /api/manager/wake`), in every mode. The
/// caller passes the real actions so the ordering and single invocation are unit-testable.
pub fn handle_detection<S>(
    state: &mut S,
    token: &str,
    phrase: Phrase,
    score: f32,
    at: f64,
    report: impl FnOnce(&mut S, &str, Phrase, f32, f64),
    start_manager: impl FnOnce(&mut S),
) {
    report(state, token, phrase, score, at);
    start_manager(state);
}

pub fn detection_body(token: &str, phrase: Phrase, score: f32, at: f64) -> Value {
    json!({"token": token, "phrase": phrase.key(), "score": score, "at": at})
}

fn report_detection(s: &mut State, token: &str, phrase: Phrase, score: f32, at: f64) {
    let body = detection_body(token, phrase, score, at);
    let key = phrase.key();
    net::send(
        &s.handle,
        "POST",
        "/api/wake",
        Some(body),
        move |_: &mut State, r, _| {
            match r {
                Ok(_) => wake_log(format!(
                    "POST /api/wake ok phrase={key} score={score:.4} at={at:.3}"
                )),
                Err(e) => wake_log(format!(
                    "POST /api/wake failed phrase={key} score={score:.4} at={at:.3} error={e}"
                )),
            }
        },
    );
}

pub fn on_detected(
    s: &mut State,
    generation: u64,
    token: String,
    phrase: Phrase,
    score: f32,
    at: f64,
) {
    let valid = s
        .wake
        .lease
        .as_ref()
        .is_some_and(|l| l.generation == generation && l.token == token);
    if !valid {
        wake_log(format!(
            "detection rejected reason=stale_lease gen={generation} phrase={} score={score:.4}",
            phrase.key()
        ));
        return;
    }
    if paused(s) {
        wake_log(format!(
            "detection rejected reason=paused({}) gen={generation} phrase={} score={score:.4}",
            pause_reason(s),
            phrase.key(),
        ));
        return;
    }
    wake_log(format!(
        "detection accepted gen={generation} phrase={} score={score:.4} at={at:.3} -> chime + report + wake_start",
        phrase.key()
    ));
    crate::voice::play_wake_chime(s, at);
    handle_detection(
        s,
        &token,
        phrase,
        score,
        at,
        report_detection,
        crate::manager::wake_start,
    );
    crate::voice::play_wake_ack(s, &token, at);
    sync_runtime(s);
    s.model.bump();
}

#[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
fn start_runtime(s: &mut State, generation: u64, token: String) {
    stop_runtime(s);
    s.wake.chime = nexus_interface::wake_fx::chime(crate::voice::WAKE_CHIME_RATE);
    let on_event = {
        let handle = s.handle.clone();
        std::sync::Arc::new(move |ev| {
            let handle = handle.clone();
            handle.update(move |s, tx| on_listener_event(s, ev, tx));
        }) as crate::wake_native::EventFn
    };
    let listener = crate::wake_native::Listener::start(
        generation,
        token,
        s.wake.detector_settings(),
        paused(s),
        on_event,
    );
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    {
        s.wake.runtime = Some(listener);
    }
}

#[cfg(not(all(target_os = "macos", not(target_arch = "wasm32"))))]
fn start_runtime(_: &mut State, _: u64, _: String) {}

#[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
fn stop_runtime(s: &mut State) {
    if let Some(listener) = s.wake.runtime.take() {
        listener.stop();
    }
}

#[cfg(not(all(target_os = "macos", not(target_arch = "wasm32"))))]
fn stop_runtime(_: &mut State) {}

fn local_busy(s: &State) -> bool {
    s.voice.recording.is_some()
        || s.voice.dictation != crate::voice::DictationPhase::Idle
        || s.voice.busy
        || s.recorder.phase.active()
        || s.manager_ui.live
        || s.manager_ui.busy
        || s.manager_ui.voice_connecting
        || s.phone.manager.live
}

fn pause_reason(s: &State) -> &'static str {
    if s.wake.playing {
        "remote_playback"
    } else if s.voice.speaking {
        "local_speech"
    } else if s.voice.recording.is_some() || s.voice.dictation != crate::voice::DictationPhase::Idle || s.voice.busy {
        "voice_busy"
    } else if s.recorder.phase.active() {
        "recorder"
    } else if s.manager_ui.live || s.manager_ui.busy || s.manager_ui.voice_connecting || s.phone.manager.live {
        "manager_call"
    } else {
        "unknown"
    }
}

pub fn should_pause(remote_playing: bool, local_speaking: bool, busy: bool) -> bool {
    remote_playing || local_speaking || busy
}

pub fn paused(s: &State) -> bool {
    should_pause(s.wake.playing, s.voice.speaking, local_busy(s))
}

pub fn sync_runtime(s: &mut State) {
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    if let Some(listener) = &s.wake.runtime {
        listener.set_paused(paused(s));
        listener.set_settings(s.wake.detector_settings());
    }
    #[cfg(not(all(target_os = "macos", not(target_arch = "wasm32"))))]
    let _ = s;
}

#[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
pub(crate) fn on_listener_event(
    s: &mut State,
    ev: crate::wake_native::ListenerEvent,
    _: &mut rune::Tx,
) {
    match ev {
        crate::wake_native::ListenerEvent::Detected {
            generation,
            token,
            phrase,
            score,
            at,
        } => {
            on_detected(s, generation, token, phrase, score, at);
        }
        crate::wake_native::ListenerEvent::Failed {
            generation,
            kind,
            message,
        } => {
            wake_log(format!(
                "listener event failed gen={generation} kind={kind:?} error={message}"
            ));
            if s.wake
                .lease
                .as_ref()
                .is_none_or(|lease| lease.generation != generation)
            {
                return;
            }
            let message = match kind {
                crate::wake_native::FailureKind::Microphone => format!("Microphone: {message}"),
                crate::wake_native::FailureKind::Wake => format!("Wake word: {message}"),
            };
            s.wake.fail(message);
            drain(s);
            s.model.bump();
        }
    }
}

fn drain(s: &mut State) {
    let actions = s.wake.take_actions();
    let changed = !actions.is_empty();
    for action in actions {
        match action {
            Action::Acquire {
                generation,
                stream_id,
            } => {
                let client_id = recorder::client_id(s);
                let body = json!({"client_id": client_id, "stream_id": stream_id});
                net::send_detailed(
                    &s.handle,
                    "POST",
                    "/api/wake/listener",
                    Some(body),
                    move |s, r, _| {
                        let result = match r {
                            Ok(v) => {
                                let token = v
                                    .get("token")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned();
                                let lease_seconds = v
                                    .get("lease_seconds")
                                    .and_then(Value::as_f64)
                                    .unwrap_or(20.0);
                                let heartbeat_seconds = v
                                    .get("heartbeat_seconds")
                                    .and_then(Value::as_f64)
                                    .filter(|n| *n > 0.0)
                                    .unwrap_or(5.0);
                                Ok((token, lease_seconds, heartbeat_seconds))
                            }
                            Err(e) => Err(WakeError::from(e)),
                        };
                        s.wake.on_acquire_result(generation, result, fmt::now());
                        drain(s);
                        s.model.bump();
                    },
                );
            }
            Action::Release { token } => {
                let body = json!({"token": token});
                net::send(
                    &s.handle,
                    "POST",
                    "/api/wake/listener/release",
                    Some(body),
                    |_: &mut State, r, _| {
                        if let Err(e) = r {
                            eprintln!("wake release failed: {e}");
                        }
                    },
                );
            }
            Action::Heartbeat { generation, token } => {
                let body = json!({"token": token.clone()});
                net::send_detailed(
                    &s.handle,
                    "POST",
                    "/api/wake/listener/heartbeat",
                    Some(body),
                    move |s, r, _| {
                        let result = match r {
                            Ok(v) => Ok(v),
                            Err(e) => Err(WakeError::from(e)),
                        };
                        s.wake
                            .on_heartbeat_result(generation, &token, result, fmt::now());
                        drain(s);
                        s.model.bump();
                    },
                );
            }
            Action::FetchListener => {
                net::send_detailed(&s.handle, "GET", "/api/wake/listener", None, |s, r, _| {
                    match r {
                        Ok(v) => s.wake.on_listener_state(&v),
                        Err(e) if s.wake.settings.enabled() => {
                            s.wake.fail(format!("Wake word: {}", e.message))
                        }
                        Err(_) => {}
                    }
                    drain(s);
                    s.model.bump();
                });
            }
            Action::FetchPlayback => {
                net::send_detailed(&s.handle, "GET", "/api/voice/playback", None, |s, r, _| {
                    match r {
                        Ok(v) => s.wake.on_playback_state(&v),
                        Err(e) if s.wake.settings.enabled() => {
                            s.wake.fail(format!("Wake word: {}", e.message))
                        }
                        Err(_) => {}
                    }
                    drain(s);
                    s.model.bump();
                });
            }
            Action::StartListener { generation, token } => start_runtime(s, generation, token),
            Action::StopListener => stop_runtime(s),
            Action::Playback {
                client_id,
                stream_id,
                playing,
            } => {
                let body =
                    json!({"client_id": client_id, "stream_id": stream_id, "playing": playing});
                net::send_detailed(
                    &s.handle,
                    "POST",
                    "/api/voice/playback",
                    Some(body),
                    |s, r, _| {
                        match r {
                            Ok(v) => s.wake.on_playback_state(&v),
                            Err(e) if e.status == Some(409) => {}
                            Err(e) if s.wake.settings.enabled() => {
                                s.notice = Some(format!("Voice playback: {}", e.message))
                            }
                            Err(e) => eprintln!("wake playback report failed: {}", e.message),
                        }
                        s.model.bump();
                    },
                );
            }
        }
    }
    if let Some(error) = s.wake.take_error() {
        s.notice = Some(error);
        s.model.bump();
    } else if changed {
        s.model.bump();
    }
    sync_runtime(s);
}

pub fn set_enabled(s: &mut State, on: bool) {
    s.wake.set_enabled(on);
    drain(s);
}

pub fn set_phrase(s: &mut State, phrase: Phrase, on: bool) {
    s.wake.set_phrase(phrase, on);
    drain(s);
}

pub fn set_sensitivity(s: &mut State, value: &str) {
    s.wake.set_sensitivity(value);
    drain(s);
}

pub fn focus(s: &mut State, focused: bool) {
    s.wake.focus(focused);
    drain(s);
}

pub fn on_live(s: &mut State, stream_id: Option<String>) {
    if !AVAILABLE {
        return;
    }
    let client_id = recorder::client_id(s);
    s.wake.connect(stream_id, client_id);
    drain(s);
}

pub fn on_disconnected(s: &mut State) {
    if !AVAILABLE {
        return;
    }
    s.wake.on_disconnected();
    drain(s);
}

pub fn event(s: &mut State, ev: &Value) {
    if !AVAILABLE {
        return;
    }
    s.wake.event(ev);
    drain(s);
}

pub fn poll(s: &mut State) {
    if !AVAILABLE {
        return;
    }
    s.wake.tick(fmt::now());
    drain(s);
}

pub fn on_local_speaking(s: &mut State, playing: bool) {
    if !AVAILABLE {
        return;
    }
    s.wake.set_local_playing(playing);
    drain(s);
}

pub fn header(s: &State) -> Header {
    s.wake.header()
}

/// Stop listening and release the lease on quit (the POST is synchronous so it leaves before exit).
pub fn shutdown(s: &mut State) {
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    stop_runtime(s);
    let Some(token) = s.wake.shutdown() else {
        return;
    };
    #[cfg(not(target_arch = "wasm32"))]
    {
        let body = json!({"token": token});
        let _ = net::blocking_detailed("POST", "/api/wake/listener/release", Some(&body), None);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = token;
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: &str = "rune-test";

    fn connected_wake(enabled: bool) -> Wake {
        let mut wake = Wake::default();
        if !enabled {
            wake.settings.enabled = Some(false);
        } else {
            wake.settings.enabled = Some(true);
        }
        wake
    }

    fn live(wake: &mut Wake) {
        wake.connect(Some("stream-1".into()), CLIENT.to_owned());
        wake.take_actions();
    }

    fn grant(wake: &mut Wake, generation: u64, token: &str) {
        wake.on_acquire_result(generation, Ok((token.into(), 20.0, 5.0)), 100.0);
    }

    #[test]
    fn settings_defaults_are_off_with_both_phrases_at_normal() {
        let s = WakeSettings::default();
        assert!(!s.enabled());
        assert!(s.nexus());
        assert!(s.hey_nexus());
        assert_eq!(s.sensitivity(), "normal");
        assert_eq!(
            s.detector_settings(),
            DetectorSettings {
                nexus: true,
                hey_nexus: true,
                sensitivity: "normal".into()
            }
        );
        let mut changed = WakeSettings::default();
        changed.set_sensitivity("high");
        assert_eq!(changed.sensitivity(), "high");
        changed.set_sensitivity("bogus");
        assert_eq!(changed.sensitivity(), "normal");
    }

    #[test]
    fn focus_acquires_when_enabled_and_off_never_acquires() {
        let mut wake = connected_wake(true);
        wake.connect(Some("stream-1".into()), CLIENT.to_owned());
        assert_eq!(
            wake.take_actions(),
            vec![Action::FetchListener, Action::FetchPlayback]
        );
        wake.focus(true);
        assert_eq!(
            wake.take_actions(),
            vec![Action::Acquire {
                generation: 1,
                stream_id: "stream-1".into()
            }]
        );
        grant(&mut wake, 1, "tok1");
        assert_eq!(
            wake.take_actions(),
            vec![Action::StartListener {
                generation: 1,
                token: "tok1".into()
            }]
        );
        assert_eq!(wake.header(), Header::Listening);
        assert_eq!(wake.header().label(), "Listening");

        let mut off = connected_wake(false);
        live(&mut off);
        off.take_actions();
        off.focus(true);
        assert!(off.take_actions().is_empty(), "wake off must not acquire");
        assert_eq!(off.header(), Header::Off);
        assert_eq!(off.header().label(), "Listen for wake word");
    }

    #[test]
    fn turning_the_setting_off_releases_the_lease_and_stops_listening() {
        let mut wake = connected_wake(true);
        live(&mut wake);
        wake.focus(true);
        wake.take_actions();
        grant(&mut wake, 1, "tok1");
        wake.take_actions();
        wake.set_enabled(false);
        assert_eq!(
            wake.take_actions(),
            vec![
                Action::Release {
                    token: "tok1".into()
                },
                Action::StopListener
            ]
        );
        assert!(wake.lease.is_none());
        assert_eq!(wake.header(), Header::Off);
        assert!(
            wake.settings.enabled == Some(false),
            "the setting stays off"
        );
    }

    #[test]
    fn a_409_heartbeat_or_acquire_stops_listening_without_an_error() {
        let mut wake = connected_wake(true);
        live(&mut wake);
        wake.focus(true);
        wake.take_actions();
        grant(&mut wake, 1, "tok1");
        wake.take_actions();
        wake.tick(106.0);
        assert_eq!(
            wake.take_actions(),
            vec![Action::Heartbeat {
                generation: 1,
                token: "tok1".into()
            }]
        );
        wake.on_heartbeat_result(
            1,
            "tok1",
            Err(WakeError {
                status: Some(409),
                message: "not_holder".into(),
            }),
            106.0,
        );
        assert_eq!(wake.take_actions(), vec![Action::StopListener]);
        assert!(wake.lease.is_none());
        assert_eq!(wake.error, None);
        assert_eq!(wake.header(), Header::Off);

        wake.focus(true);
        wake.take_actions();
        wake.on_acquire_result(
            2,
            Err(WakeError {
                status: Some(409),
                message: "stream_unbound".into(),
            }),
            110.0,
        );
        assert!(wake.lease.is_none());
        assert_eq!(wake.error, None);
        assert!(!wake.want_hold);
    }

    #[test]
    fn a_core_error_stops_listening_and_is_visible_while_the_setting_stays_on() {
        let mut wake = connected_wake(true);
        live(&mut wake);
        wake.focus(true);
        wake.take_actions();
        grant(&mut wake, 1, "tok1");
        wake.take_actions();
        wake.on_heartbeat_result(
            1,
            "tok1",
            Err(WakeError {
                status: Some(500),
                message: "boom".into(),
            }),
            106.0,
        );
        assert!(wake.take_actions().contains(&Action::StopListener));
        assert!(wake.error.as_deref().is_some_and(|e| e.contains("boom")));
        assert!(
            wake.settings.enabled(),
            "the setting stays on so the user can retry"
        );
        assert!(wake.lease.is_none());
        assert_eq!(wake.header(), Header::Error);
    }

    #[test]
    fn another_holder_stops_listening_and_shows_elsewhere() {
        let mut wake = connected_wake(true);
        live(&mut wake);
        wake.focus(true);
        wake.take_actions();
        grant(&mut wake, 1, "tok1");
        wake.take_actions();
        wake.event(
            &json!({"type":"wake.listener","data":{"holder_client_id":"tui-1","since":120.0}}),
        );
        assert_eq!(wake.take_actions(), vec![Action::StopListener]);
        assert!(wake.lease.is_none());
        assert_eq!(wake.header(), Header::Elsewhere);
        assert_eq!(wake.header().label(), "Listening elsewhere");
        assert!(!wake.want_hold);
    }

    #[test]
    fn reconnect_reads_state_and_reacquires_when_this_client_should_hold() {
        let mut wake = connected_wake(true);
        live(&mut wake);
        wake.focus(true);
        wake.take_actions();
        grant(&mut wake, 1, "tok1");
        wake.take_actions();
        wake.on_disconnected();
        assert_eq!(wake.take_actions(), vec![Action::StopListener]);
        assert!(wake.lease.is_none());
        wake.connect(Some("stream-2".into()), CLIENT.to_owned());
        assert_eq!(
            wake.take_actions(),
            vec![
                Action::FetchListener,
                Action::FetchPlayback,
                Action::Acquire {
                    generation: 2,
                    stream_id: "stream-2".into()
                },
            ]
        );
    }

    #[test]
    fn heartbeats_follow_the_granted_interval_and_stop_after_409() {
        let mut wake = connected_wake(true);
        live(&mut wake);
        wake.focus(true);
        wake.take_actions();
        grant(&mut wake, 1, "tok1");
        wake.take_actions();
        wake.tick(104.9);
        assert!(wake.take_actions().is_empty());
        wake.tick(105.0);
        assert_eq!(
            wake.take_actions(),
            vec![Action::Heartbeat {
                generation: 1,
                token: "tok1".into()
            }]
        );
        wake.tick(105.1);
        assert!(
            wake.take_actions().is_empty(),
            "one heartbeat in flight at a time"
        );
        wake.on_heartbeat_result(
            1,
            "tok1",
            Ok(json!({"holder_client_id":CLIENT,"since":100.0})),
            105.1,
        );
        wake.tick(110.0);
        assert!(wake.take_actions().is_empty());
        wake.tick(110.2);
        assert_eq!(
            wake.take_actions(),
            vec![Action::Heartbeat {
                generation: 1,
                token: "tok1".into()
            }]
        );
    }

    #[test]
    fn playback_state_pauses_and_local_speech_reports_start_and_stop() {
        let mut wake = connected_wake(true);
        live(&mut wake);
        wake.take_actions();
        wake.event(&json!({"type":"voice.playback","data":{"playing":true,"client_ids":["tui"]}}));
        assert!(wake.playing);
        assert_eq!(wake.playing_clients, vec!["tui".to_owned()]);
        wake.event(&json!({"type":"voice.playback","data":{"playing":false,"client_ids":[]}}));
        assert!(!wake.playing);

        wake.set_local_playing(true);
        assert_eq!(
            wake.take_actions(),
            vec![Action::Playback {
                client_id: CLIENT.into(),
                stream_id: "stream-1".into(),
                playing: true
            }]
        );
        wake.set_local_playing(true);
        assert!(wake.take_actions().is_empty(), "no duplicate start report");
        wake.set_local_playing(false);
        assert_eq!(
            wake.take_actions(),
            vec![Action::Playback {
                client_id: CLIENT.into(),
                stream_id: "stream-1".into(),
                playing: false
            }]
        );
    }

    #[test]
    fn a_detection_reports_to_core_then_starts_the_manager_once() {
        let body = detection_body("tok1", Phrase::HeyNexus, 0.91, 1234.5);
        assert_eq!(body["token"], "tok1");
        assert_eq!(body["phrase"], "hey_nexus");
        assert!((body["score"].as_f64().unwrap() - 0.91).abs() < 1e-6);
        assert_eq!(body["at"], 1234.5);
        #[derive(Default)]
        struct FakeState {
            calls: Vec<String>,
        }
        let mut state = FakeState::default();
        handle_detection(
            &mut state,
            "tok1",
            Phrase::Nexus,
            0.91,
            1234.5,
            |s, token, phrase, score, at| {
                s.calls
                    .push(format!("wake {token} {} {score:.2} {at}", phrase.key()))
            },
            |s| s.calls.push("manager".into()),
        );
        assert_eq!(
            state.calls,
            vec![
                "wake tok1 nexus 0.91 1234.5".to_owned(),
                "manager".to_owned()
            ]
        );
        assert_eq!(state.calls.iter().filter(|c| *c == "manager").count(), 1);
    }

    #[test]
    fn listening_pauses_while_nexus_speaks_or_this_client_is_busy() {
        assert!(!should_pause(false, false, false));
        assert!(
            should_pause(true, false, false),
            "another client's speech pauses listening"
        );
        assert!(
            should_pause(false, true, false),
            "this client's own speech pauses listening"
        );
        assert!(
            should_pause(false, false, true),
            "dictation, recording or a live call pauses listening"
        );

        let mut wake = connected_wake(true);
        live(&mut wake);
        wake.take_actions();
        wake.event(&json!({"type":"voice.playback","data":{"playing":true,"client_ids":["tui"]}}));
        assert!(should_pause(wake.playing, false, false));
    }
}
