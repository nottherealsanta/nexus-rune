//! The recorder modal (NSH's `ui/recorder.tsx` + `recorder-view.ts`): labelled Capture, Audio and
//! Transcript status rows, timestamped transcript rows, the Recent recordings page with its focus
//! model, the 8-bar level meter, the delete confirmation and the quit confirmation. The pure
//! `view()` mapping is shared with `interface/scenarios/recorder-view.json`; the draw code only
//! renders it. Opening never starts capture.

use std::cell::Cell;
use std::rc::Rc;

use rune::{El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{ButtonVariant, Dialog, Kit, TextInput};
use serde::Deserialize;

use crate::app::State;
use crate::commands::ui_text;
use crate::recorder::{self, Phase};
use crate::theme::Tokens;
use crate::ui::{BASE, META};

const SAMPLE_RATE: u64 = 16_000;
static TRASH: rune::Icon = rune::Icon { name: "recorder-trash-icon", view: 24.0, body: r#"<path d="M4 7h16M10 11v6m4-6v6M6 7l1 13h10l1-13M9 7V4h6v3" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"# };

// --- view flags kept in the recorder's view state -------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Page {
    #[default]
    Recorder,
    Recent,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Width {
    #[default]
    Wide,
    Compact,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Secondary,
    Error,
    Warning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Esc {
    Minimize,
    Close,
    Back,
}

/// The modal's own UI state: page, logical focus, Recent selection, transcript follow/scroll and
/// the quit confirmation. Capture and transport state stay in `recorder::Recorder`.
pub struct UiState {
    pub page: Page,
    /// The command id (or `recent.N` / `jump_live`) the recorder's focus model points at.
    pub focus: String,
    pub recent_index: usize,
    pub seen_interrupted: bool,
    pub follow: bool,
    pub quit_prompt: bool,
    /// Transcript rows dropped from the front by the 5,000-segment bound.
    pub dropped: usize,
    /// The transcript viewport's last offset, for the arrow/page keys.
    pub scroll: Rc<Cell<f32>>,
    pub quit_deadline: Option<f64>,
    pub selected_detail: Option<String>,
    pub hovered: Option<String>,
    pub hovered_action: Option<String>,
    pub menu: Option<String>,
    pub menu_anchor: (f32, f32, f32),
    pub rename: Option<(String, rune::TextEdit)>,
    pub detail_width: Rc<Cell<f32>>,
    pub detail_scroll_until: f64,
    pub detail_active: Option<usize>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            page: Page::Recorder,
            focus: String::new(),
            recent_index: 0,
            seen_interrupted: false,
            follow: true,
            quit_prompt: false,
            dropped: 0,
            scroll: Rc::new(Cell::new(0.0)),
            quit_deadline: None,
            selected_detail: None,
            hovered: None,
            hovered_action: None,
            menu: None,
            menu_anchor: (0.0, 0.0, 0.0),
            rename: None,
            detail_width: Rc::new(Cell::new(0.0)),
            detail_scroll_until: 0.0,
            detail_active: None,
        }
    }
}

// --- pure view input -----------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OwnerPhase {
    Starting,
    Recording,
    Stopping,
    Stopped,
    Interrupted,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Spool {
    Persistent,
    #[serde(rename = "best-effort")]
    BestEffort,
    Memory,
    None,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct OwnerSnapshot {
    pub phase: Option<OwnerPhase>,
    pub recording_id: Option<String>,
    pub captured_samples: u64,
    pub pending_samples: u64,
    pub spool: Option<Spool>,
    pub recoverable: bool,
    pub reason: Option<String>,
    pub level: f32,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Progress {
    pub lag_samples: Option<u64>,
    pub pending_finals: Option<u64>,
    pub failed: Option<u64>,
    pub transcript_revision: Option<u64>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct CoreSnapshot {
    pub id: Option<String>,
    pub generation: Option<u64>,
    pub revision: Option<u64>,
    pub capture_state: Option<String>,
    pub active: bool,
    pub durable_offset: Option<u64>,
    pub final_sample_count: Option<u64>,
    pub complete: bool,
    pub holes: Option<u64>,
    pub missing_samples: Option<u64>,
    pub transcription_state: Option<String>,
    pub transcription_progress: Option<Progress>,
    pub reason: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SegmentStatus {
    Final,
    Pending,
    Error,
    Skipped,
    Provisional,
}

impl Default for SegmentStatus {
    fn default() -> Self { Self::Final }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct TranscriptSegmentInput {
    pub segment_id: i64,
    pub revision: i64,
    pub start: u64,
    pub end: Option<u64>,
    pub status: SegmentStatus,
    pub text: String,
}

impl Default for TranscriptSegmentInput {
    fn default() -> Self {
        Self { segment_id: 0, revision: 0, start: 0, end: None, status: SegmentStatus::Final, text: String::new() }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct TranscriptInput {
    pub segments: Vec<TranscriptSegmentInput>,
    pub provisional: Option<TranscriptSegmentInput>,
    pub dropped: usize,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RecentRecording {
    pub id: String,
    pub title: Option<String>,
    pub sample_rate: Option<u64>,
    pub capture_state: Option<String>,
    pub created_at: Option<String>,
    pub durable_offset: Option<u64>,
    pub final_sample_count: Option<u64>,
    pub transcription_state: Option<String>,
    pub holes: Option<u64>,
    pub active: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct RecentInput {
    pub recordings: Vec<RecentRecording>,
    pub limit: usize,
}

impl Default for RecentInput {
    fn default() -> Self { Self { recordings: Vec::new(), limit: 50 } }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Source {
    pub device: Option<String>,
    pub host: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ViewFlags {
    pub modal_open: bool,
    pub page: Page,
    pub transcript_follow: bool,
    pub seen_interrupted: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Failure {
    pub kind: Option<String>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Input {
    pub owner: Option<OwnerSnapshot>,
    pub core: Option<CoreSnapshot>,
    pub transcript: Option<TranscriptInput>,
    pub failure: Option<Failure>,
    pub recent: Option<RecentInput>,
    pub source: Option<Source>,
    pub view: ViewFlags,
    pub width: Width,
}

impl Input {
    /// The fixture's booleans default to true for follow/modal in the live app, not in JSON.
    fn normalise(mut self) -> Self {
        if !self.view.modal_open { self.view.modal_open = true; }
        self
    }
}

// --- pure view output ----------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    Final,
    Pending,
    Error,
    Provisional,
    Earlier,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowTone {
    Final,
    Muted,
    Warning,
}

#[derive(Clone, Debug)]
pub struct TranscriptRow {
    pub kind: RowKind,
    pub segment_id: Option<i64>,
    pub start: u64,
    pub end: Option<u64>,
    pub start_label: String,
    pub end_label: Option<String>,
    pub text: String,
    pub tone: RowTone,
    pub italic: bool,
}

#[derive(Clone, Debug)]
pub struct RecorderButton {
    pub id: &'static str,
    pub label: String,
    pub enabled: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RecentRow {
    pub id: String,
    pub label: String,
    pub recording: RecentRecording,
}

#[derive(Clone, Debug, Default)]
pub struct RecentView {
    pub empty: Option<String>,
    pub notice: Option<String>,
    pub rows: Vec<RecentRow>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ownership {
    Owner,
    Viewer,
    None,
}

#[derive(Clone, Debug)]
pub struct ViewState {
    pub page: Page,
    pub width: Width,
    pub ownership: Ownership,
    pub capture_state: Option<String>,
    pub level: f32,
    pub memory_only: bool,
    pub modal_open: bool,
}

#[derive(Clone, Debug)]
pub struct View {
    pub header: String,
    pub header_wide: String,
    pub header_compact: String,
    pub header_tone: Tone,
    pub a11y: String,
    pub source: Option<String>,
    pub capture: Option<String>,
    pub audio: Option<String>,
    pub audio_detail: Option<String>,
    pub audio_warning: Option<String>,
    pub transcript_status: Option<String>,
    pub transcript_detail: Option<String>,
    pub rows: Vec<TranscriptRow>,
    pub jump_live: bool,
    pub buttons: Vec<RecorderButton>,
    /// Why an action is unavailable, including one not offered in this state (Stop while saving).
    pub disabled: Vec<(&'static str, String)>,
    pub focus: String,
    pub esc: Esc,
    pub hint: String,
    pub recent: Option<RecentView>,
    pub state: ViewState,
}

impl View {
    pub fn button_ids(&self) -> Vec<&'static str> { self.buttons.iter().map(|b| b.id).collect() }
    pub fn disabled(&self) -> Vec<(&'static str, String)> { self.disabled.clone() }
}

fn txt(key: &str) -> String { ui_text(key, &[]) }
fn txtf(key: &str, args: &[(&str, String)]) -> String { ui_text(key, args) }
fn library_text(key: &str, fallback: &str) -> String {
    let value = txt(key);
    if value == key { fallback.to_owned() } else { value }
}

pub fn format_elapsed(samples: u64) -> String {
    let seconds = samples / SAMPLE_RATE;
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let rest = seconds % 60;
    if hours > 0 { format!("{hours}:{minutes:02}:{rest:02}") } else { format!("{minutes:02}:{rest:02}") }
}

fn whole_seconds(samples: u64) -> u64 { (samples + SAMPLE_RATE / 2) / SAMPLE_RATE }

fn text_value(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|v| !v.is_empty())
}

const CORE_REASON_KEYS: &[(&str, &str)] = &[
    ("stream_detached", "recorder.reason.stream_detached"),
    ("lease_expired", "recorder.reason.lease_expired"),
    ("microphone", "recorder.reason.microphone"),
    ("capture_failed", "recorder.reason.microphone"),
    ("recorder_deleted", "recorder.reason.deleted"),
];

fn reason_for(core: Option<&CoreSnapshot>, owner: Option<&OwnerSnapshot>) -> String {
    if let Some(reason) = owner.and_then(|o| text_value(&o.reason)) { return reason.to_owned(); }
    let Some(code) = core.and_then(|c| text_value(&c.reason)) else { return String::new() };
    CORE_REASON_KEYS.iter().find(|(c, _)| *c == code).map(|(_, k)| txt(k)).unwrap_or_else(|| code.replace('_', " "))
}

fn failure_reason(failure: Option<&Failure>) -> String {
    failure.and_then(|f| text_value(&f.reason).or_else(|| f.kind.as_deref()).map(|r| r.replace('_', " "))).unwrap_or_default()
}

fn interrupted_capture(t: &str, reason: &str) -> String {
    if reason.is_empty() { txtf("recorder.capture.interrupted_no_reason", &[("t", t.to_owned())]) }
    else { txtf("recorder.capture.interrupted", &[("t", t.to_owned()), ("reason", reason.to_owned())]) }
}

fn core_capture(core: Option<&CoreSnapshot>) -> Option<String> {
    let core = core?;
    match core.capture_state.as_deref() {
        Some(state @ ("starting" | "recording" | "stopping" | "stopped" | "interrupted" | "failed")) => Some(state.to_owned()),
        _ => Some(if core.active { "recording".into() } else { "stopped".into() }),
    }
}

fn capture_is_active(state: Option<&str>) -> bool {
    matches!(state, Some("starting" | "recording" | "stopping"))
}

fn capture_is_terminal_bad(state: Option<&str>) -> bool {
    matches!(state, Some("interrupted" | "failed"))
}

fn transcription_state(core: Option<&CoreSnapshot>) -> Option<&str> {
    core.and_then(|c| text_value(&c.transcription_state))
}

fn stopped_finishing(core: Option<&CoreSnapshot>) -> bool {
    core.is_some_and(|c| core_capture(Some(c)).as_deref() == Some("stopped")
        && matches!(transcription_state(Some(c)), Some("catching_up" | "preparing")))
}

struct HeaderChoice { wide: String, compact: String, tone: Tone, a11y: String }

fn header_choice(input: &Input, owner: Option<&OwnerSnapshot>, core: Option<&CoreSnapshot>) -> HeaderChoice {
    if input.view.page == Page::Recent {
        return HeaderChoice { wide: txt("recorder.title"), compact: txt("recorder.title"), tone: Tone::Secondary, a11y: txt("recorder.a11y.idle") };
    }
    match owner.and_then(|o| o.phase) {
        Some(OwnerPhase::Starting) => return HeaderChoice { wide: txt("recorder.header.starting"), compact: txt("recorder.header.starting_compact"), tone: Tone::Error, a11y: txt("recorder.a11y.starting") },
        Some(OwnerPhase::Recording) => {
            let elapsed = format_elapsed(owner.map_or(0, |o| o.captured_samples));
            return HeaderChoice {
                wide: txtf("recorder.header.recording", &[("t", elapsed.clone())]),
                compact: txtf("recorder.header.recording_compact", &[("t", elapsed.clone())]),
                tone: Tone::Error,
                a11y: txtf("recorder.a11y.recording", &[("t", elapsed)]),
            };
        }
        Some(OwnerPhase::Stopping) => return HeaderChoice { wide: txt("recorder.header.saving"), compact: txt("recorder.header.saving_compact"), tone: Tone::Secondary, a11y: txt("recorder.a11y.saving") },
        _ => {}
    }
    let core_state = core_capture(core);
    if owner.is_none() && capture_is_active(core_state.as_deref()) && core.is_some() {
        return HeaderChoice { wide: txt("recorder.header.elsewhere"), compact: txt("recorder.header.elsewhere_compact"), tone: Tone::Secondary, a11y: txt("recorder.a11y.elsewhere") };
    }
    if stopped_finishing(core) {
        return HeaderChoice { wide: txt("recorder.header.finishing"), compact: txt("recorder.header.finishing_compact"), tone: Tone::Secondary, a11y: txt("recorder.a11y.finishing") };
    }
    let interrupted = matches!(owner.and_then(|o| o.phase), Some(OwnerPhase::Failed | OwnerPhase::Interrupted))
        || capture_is_terminal_bad(core_state.as_deref());
    if interrupted && !input.view.seen_interrupted {
        return HeaderChoice { wide: txt("recorder.header.interrupted"), compact: txt("recorder.header.interrupted_compact"), tone: Tone::Warning, a11y: txt("recorder.a11y.interrupted") };
    }
    HeaderChoice { wide: txt("recorder.header.idle"), compact: txt("recorder.header.idle"), tone: Tone::Secondary, a11y: txt("recorder.a11y.idle") }
}

fn capture_line(input: &Input, owner: Option<&OwnerSnapshot>, core: Option<&CoreSnapshot>) -> Option<String> {
    if input.view.page == Page::Recent { return None; }
    if let Some(owner) = owner {
        let elapsed = format_elapsed(owner.captured_samples);
        match owner.phase {
            Some(OwnerPhase::Starting) => return Some(txt("recorder.capture.starting")),
            Some(OwnerPhase::Recording) => return Some(txtf("recorder.capture.recording", &[("t", elapsed)])),
            Some(OwnerPhase::Stopping) => return Some(txtf("recorder.capture.stopping", &[("t", elapsed)])),
            Some(OwnerPhase::Stopped) => return Some(txtf("recorder.capture.stopped", &[("t", elapsed)])),
            Some(OwnerPhase::Interrupted) => return Some(interrupted_capture(&elapsed, &reason_for(core, Some(owner)))),
            Some(OwnerPhase::Failed) => return Some(txtf("recorder.capture.failed", &[("reason", reason_for(core, Some(owner)))])),
            None => {}
        }
    }
    if let Some(core) = core {
        let elapsed = format_elapsed(core.durable_offset.or(core.final_sample_count).unwrap_or(0));
        match core_capture(Some(core)).as_deref() {
            Some("starting" | "recording") => return Some(txtf("recorder.capture.elsewhere", &[("t", elapsed)])),
            Some("stopping") => return Some(txtf("recorder.capture.stopping", &[("t", elapsed)])),
            Some("stopped") => return Some(txtf("recorder.capture.stopped", &[("t", format_elapsed(core.final_sample_count.or(core.durable_offset).unwrap_or(0)))])),
            Some("interrupted") => return Some(interrupted_capture(&elapsed, &reason_for(Some(core), None))),
            Some("failed") => return Some(txtf("recorder.capture.failed", &[("reason", reason_for(Some(core), None))])),
            _ => {}
        }
    }
    if input.failure.is_some() { return Some(txtf("recorder.capture.failed", &[("reason", failure_reason(input.failure.as_ref()))])); }
    Some(txt("recorder.capture.idle"))
}

fn gaps_line(core: &CoreSnapshot) -> String {
    let holes = core.holes.unwrap_or(0);
    match core.missing_samples {
        Some(missing) => txtf("recorder.audio.gaps", &[("n", holes.to_string()), ("s", whole_seconds(missing).to_string())]),
        None => txtf("recorder.audio.gaps_unknown", &[("n", holes.to_string())]),
    }
}

struct AudioLines { audio: Option<String>, detail: Option<String>, warning: Option<String> }

fn audio_lines(input: &Input, owner: Option<&OwnerSnapshot>, core: Option<&CoreSnapshot>) -> AudioLines {
    if input.view.page == Page::Recent { return AudioLines { audio: None, detail: None, warning: None }; }
    let warning = owner.filter(|o| o.spool == Some(Spool::Memory)).map(|_| txt("recorder.audio.memory_only"));
    let pending = owner.filter(|o| matches!(o.phase, Some(OwnerPhase::Recording | OwnerPhase::Stopping | OwnerPhase::Starting)))
        .map_or(0, |o| o.pending_samples);
    if let Some(core) = core {
        if owner.is_some_and(|o| o.phase == Some(OwnerPhase::Interrupted) && o.recoverable) {
            return AudioLines {
                audio: Some(txtf("recorder.audio.unsaved", &[("s", whole_seconds(owner.unwrap().pending_samples).to_string())])),
                detail: Some(txtf("recorder.audio.saved_detail", &[("t", format_elapsed(core.durable_offset.unwrap_or(0)))])),
                warning,
            };
        }
        if core.holes.unwrap_or(0) > 0 {
            return AudioLines { audio: Some(gaps_line(core)), detail: None, warning };
        }
        let state = core_capture(Some(core));
        if state.as_deref() == Some("stopped") || core.complete {
            if core.complete {
                return AudioLines { audio: Some(if stopped_finishing(Some(core)) { txt("recorder.audio.saved_finishing") } else { txt("recorder.audio.all_saved") }), detail: None, warning };
            }
            return AudioLines {
                audio: Some(txtf("recorder.audio.saved_through", &[("t", format_elapsed(core.durable_offset.unwrap_or(0))), ("s", whole_seconds(pending).to_string())])),
                detail: None,
                warning,
            };
        }
        if capture_is_active(state.as_deref()) || capture_is_terminal_bad(state.as_deref()) {
            return AudioLines {
                audio: Some(txtf("recorder.audio.saved_through", &[("t", format_elapsed(core.durable_offset.unwrap_or(0))), ("s", whole_seconds(pending).to_string())])),
                detail: None,
                warning,
            };
        }
    }
    if owner.is_some_and(|o| o.phase == Some(OwnerPhase::Interrupted) && o.recoverable) {
        return AudioLines { audio: Some(txtf("recorder.audio.unsaved", &[("s", whole_seconds(owner.unwrap().pending_samples).to_string())])), detail: None, warning };
    }
    if owner.is_some_and(|o| matches!(o.phase, Some(OwnerPhase::Recording | OwnerPhase::Stopping)) && pending > 0) {
        return AudioLines {
            audio: Some(txtf("recorder.audio.saved_through", &[("t", format_elapsed(0)), ("s", whole_seconds(pending).to_string())])),
            detail: None,
            warning,
        };
    }
    AudioLines { audio: Some(txt("recorder.audio.all_saved")), detail: None, warning }
}

struct TranscriptStatus { status: Option<String>, detail: Option<String> }

fn transcript_status(input: &Input, owner: Option<&OwnerSnapshot>, core: Option<&CoreSnapshot>) -> TranscriptStatus {
    if input.view.page == Page::Recent { return TranscriptStatus { status: None, detail: None }; }
    if let (Some(core), Some(state)) = (core, transcription_state(core)) {
        let progress = core.transcription_progress.as_ref();
        match state {
            "preparing" => return TranscriptStatus { status: Some(txt("recorder.transcript.preparing")), detail: None },
            "live" => return TranscriptStatus { status: Some(txt("recorder.transcript.live")), detail: None },
            "catching_up" => return TranscriptStatus {
                status: Some(txtf("recorder.transcript.catching_up", &[("s", whole_seconds(progress.and_then(|p| p.lag_samples).unwrap_or(0)).to_string())])),
                detail: None,
            },
            "complete" => return TranscriptStatus { status: Some(txt("recorder.transcript.complete")), detail: None },
            "unavailable" => return TranscriptStatus {
                status: Some(txt("recorder.transcript.unavailable")),
                detail: progress.and_then(|p| text_value(&p.reason).map(str::to_owned)),
            },
            "failed" => return TranscriptStatus {
                status: Some(txtf("recorder.transcript.failed", &[("n", progress.and_then(|p| p.failed).unwrap_or(0).max(1).to_string())])),
                detail: None,
            },
            _ => {}
        }
    }
    if owner.is_some_and(|o| matches!(o.phase, Some(OwnerPhase::Starting | OwnerPhase::Recording | OwnerPhase::Stopping))) {
        return TranscriptStatus { status: Some(txt("recorder.transcript.preparing")), detail: None };
    }
    TranscriptStatus { status: Some(txt("recorder.transcript.empty_idle")), detail: None }
}

fn source_line(input: &Input) -> Option<String> {
    let source = input.source.as_ref()?;
    let microphone = match text_value(&source.device) {
        Some(device) => txtf("recorder.source.device", &[("device", device.to_owned())]),
        None => txt("recorder.source.default_device"),
    };
    Some(match text_value(&source.host) {
        Some(host) => format!("{microphone} · {}", txtf("recorder.source.destination", &[("host", host.to_owned())])),
        None => microphone,
    })
}

fn transcript_rows(input: &Input) -> (Vec<TranscriptRow>, bool) {
    let Some(transcript) = input.transcript.as_ref() else { return (Vec::new(), false) };
    let mut rows = Vec::new();
    if transcript.dropped > 0 {
        rows.push(TranscriptRow {
            kind: RowKind::Earlier, segment_id: None, start: 0, end: None, start_label: String::new(),
            end_label: None, text: txt("recorder.transcript.earlier"), tone: RowTone::Muted, italic: false,
        });
    }
    for segment in &transcript.segments {
        if segment.status == SegmentStatus::Skipped { continue; }
        let start_label = format_elapsed(segment.start);
        match segment.status {
            SegmentStatus::Pending => rows.push(TranscriptRow {
                kind: RowKind::Pending, segment_id: Some(segment.segment_id), start: segment.start, end: segment.end,
                start_label, end_label: None, text: txt("recorder.transcript.pending_row"), tone: RowTone::Muted, italic: false,
            }),
            SegmentStatus::Error => rows.push(TranscriptRow {
                kind: RowKind::Error, segment_id: Some(segment.segment_id), start: segment.start, end: segment.end,
                start_label, end_label: None, text: txt("recorder.transcript.error_row"), tone: RowTone::Warning, italic: false,
            }),
            _ => rows.push(TranscriptRow {
                kind: RowKind::Final, segment_id: Some(segment.segment_id), start: segment.start, end: segment.end,
                start_label,
                end_label: segment.end.map(format_elapsed),
                text: segment.text.clone(), tone: RowTone::Final, italic: false,
            }),
        }
    }
    if let Some(provisional) = &transcript.provisional {
        let body = if provisional.text.ends_with('…') { provisional.text.clone() } else { format!("{}…", provisional.text) };
        rows.push(TranscriptRow {
            kind: RowKind::Provisional, segment_id: Some(provisional.segment_id), start: provisional.start, end: None,
            start_label: format_elapsed(provisional.start), end_label: None, text: body, tone: RowTone::Muted, italic: true,
        });
    }
    (rows, !input.view.transcript_follow)
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

pub fn format_recent_date(value: Option<&str>) -> String {
    let Some(value) = value.filter(|v| !v.is_empty()) else { return String::new() };
    // `YYYY-MM-DDTHH:MM…`, at minute precision; anything else shows as given.
    let bytes = value.as_bytes();
    if bytes.len() < 16 || bytes[4] != b'-' || bytes[7] != b'-' || !matches!(bytes[10], b'T' | b' ') || bytes[13] != b':' {
        return value.to_owned();
    }
    let month = value[5..7].parse::<usize>().ok().and_then(|m| MONTHS.get(m.saturating_sub(1))).copied().unwrap_or(&value[5..7]);
    let day = value[8..10].parse::<u32>().ok().unwrap_or(0);
    format!("{day} {month} {}:{}", &value[11..13], &value[14..16])
}

fn recent_status(recording: &RecentRecording) -> String {
    let state = recording.capture_state.as_deref().unwrap_or(if recording.active { "recording" } else { "stopped" });
    if matches!(state, "interrupted" | "failed") {
        let gaps = recording.holes.unwrap_or(0);
        let base = txt("recorder.status.interrupted");
        return if gaps > 0 { format!("{base} · {}", txtf("recorder.recent.gaps", &[("n", gaps.to_string())])) } else { base };
    }
    if matches!(state, "starting" | "recording" | "stopping") || recording.active {
        return txt("recorder.status.recording");
    }
    if recording.transcription_state.as_deref() == Some("complete") { txt("recorder.status.complete") } else { txt("recorder.status.transcript_incomplete") }
}

fn recent_view(input: &Input) -> Option<RecentView> {
    if input.view.page != Page::Recent { return None; }
    let recordings = input.recent.as_ref().map(|r| r.recordings.as_slice()).unwrap_or(&[]);
    let limit = input.recent.as_ref().map(|r| r.limit).unwrap_or(50);
    let rows = recordings.iter().map(|recording| {
        let date = format_recent_date(recording.created_at.as_deref());
        let elapsed = format_elapsed(recording.final_sample_count.or(recording.durable_offset).unwrap_or(0));
        RecentRow {
            id: recording.id.clone(),
            label: match recording.title.as_deref().map(str::trim).filter(|title| !title.is_empty()) {
                Some(title) => format!("{title} · {date} · {elapsed}"),
                None => txtf("recorder.recent.row", &[("date", date), ("t", elapsed), ("status", recent_status(recording))]),
            },
            recording: recording.clone(),
        }
    }).collect::<Vec<_>>();
    Some(RecentView {
        empty: if rows.is_empty() { Some(txt("recorder.recent.empty")) } else { None },
        notice: if recordings.len() >= limit { Some(txt("recorder.recent.limit")) } else { None },
        rows,
    })
}

const ACTION_LABELS: &[(&str, &str)] = &[
    ("recorder.start", "recorder.action.start"),
    ("recorder.minimize", "recorder.action.minimize"),
    ("recorder.stop", "recorder.action.stop"),
    ("recorder.copy_transcript", "recorder.action.copy_transcript"),
    ("recorder.retry", "recorder.action.retry"),
    ("recorder.recover", "recorder.action.recover"),
    ("recorder.recent", "recorder.action.recent"),
    ("recorder.delete", "recorder.action.delete"),
];

fn button(id: &'static str, disabled: &[(&'static str, String)]) -> RecorderButton {
    let key = ACTION_LABELS.iter().find(|(i, _)| *i == id).map(|(_, k)| *k).unwrap_or(id);
    let reason = disabled.iter().find(|(i, _)| *i == id).map(|(_, r)| r.clone());
    RecorderButton { id, label: txt(key), enabled: reason.is_none(), reason }
}

struct Actions {
    buttons: Vec<RecorderButton>,
    focus: String,
    esc: Esc,
    hint: String,
    disabled: Vec<(&'static str, String)>,
}

fn actions_for(input: &Input, owner: Option<&OwnerSnapshot>, core: Option<&CoreSnapshot>, recent: Option<&RecentView>) -> Actions {
    let mut disabled: Vec<(&'static str, String)> = Vec::new();
    if input.view.page == Page::Recent {
        let mut ids: Vec<&'static str> = vec!["recorder.start"];
        if recent.is_some_and(|r| !r.rows.is_empty()) { ids.push("recorder.delete"); }
        return Actions {
            buttons: ids.iter().map(|id| button(id, &disabled)).collect(),
            focus: if recent.is_some_and(|r| !r.rows.is_empty()) { "recent.0".into() } else { "recorder.start".into() },
            esc: Esc::Back,
            hint: txt("recorder.hint.recent"),
            disabled,
        };
    }
    let capturing = owner.is_some_and(|o| matches!(o.phase, Some(OwnerPhase::Starting | OwnerPhase::Recording | OwnerPhase::Stopping)));
    let hint = if capturing { txt("recorder.hint.capturing") } else { txt("recorder.hint.idle") };
    let esc = if capturing { Esc::Minimize } else { Esc::Close };
    let ids = match owner.and_then(|o| o.phase) {
        Some(OwnerPhase::Starting | OwnerPhase::Recording) => vec!["recorder.minimize", "recorder.stop"],
        Some(OwnerPhase::Stopping) => {
            disabled.push(("recorder.stop", txt("recorder.header.saving")));
            vec!["recorder.minimize"]
        }
        Some(OwnerPhase::Interrupted) if owner.is_some_and(|o| o.recoverable) => vec!["recorder.recover"],
        Some(OwnerPhase::Failed) => vec!["recorder.start", "recorder.recent"],
        _ => {
            let state = core_capture(core);
            if core.is_some() && capture_is_active(state.as_deref()) {
                vec!["recorder.copy_transcript", "recorder.recent"]
            } else if core.is_some() && capture_is_terminal_bad(state.as_deref())
                && !(owner.is_some_and(|o| o.phase == Some(OwnerPhase::Interrupted) && o.recoverable))
            {
                vec!["recorder.copy_transcript", "recorder.recent"]
            } else if state.as_deref() == Some("stopped") || owner.is_some_and(|o| o.phase == Some(OwnerPhase::Stopped)) {
                let retry = transcription_state(core) == Some("failed")
                    || core.and_then(|c| c.transcription_progress.as_ref()).and_then(|p| p.failed).unwrap_or(0) > 0;
                let mut ids = vec!["recorder.copy_transcript"];
                if retry { ids.push("recorder.retry"); }
                ids.push("recorder.recent");
                ids.push("recorder.start");
                ids
            } else {
                vec!["recorder.start", "recorder.recent"]
            }
        }
    };
    let focus = match owner.and_then(|o| o.phase) {
        Some(OwnerPhase::Starting | OwnerPhase::Recording | OwnerPhase::Stopping) => "recorder.minimize",
        Some(OwnerPhase::Interrupted) if owner.is_some_and(|o| o.recoverable) => "recorder.recover",
        Some(OwnerPhase::Failed) => "recorder.start",
        _ => {
            let state = core_capture(core);
            if core.is_some() && (capture_is_active(state.as_deref()) || capture_is_terminal_bad(state.as_deref()))
                && !(owner.is_some_and(|o| o.phase == Some(OwnerPhase::Interrupted) && o.recoverable))
            { "recorder.copy_transcript" }
            else if state.as_deref() == Some("stopped") || owner.is_some_and(|o| o.phase == Some(OwnerPhase::Stopped)) { "recorder.copy_transcript" }
            else { "recorder.start" }
        }
    };
    Actions {
        buttons: ids.iter().map(|id| button(id, &disabled)).collect(),
        focus: focus.to_owned(), esc, hint, disabled,
    }
}

/// The exact recorder view for one input, shared by the modal and the header entry.
pub fn view(input: Input) -> View {
    let input = input.normalise();
    let owner = input.owner.as_ref();
    let core = input.core.as_ref();
    let header = header_choice(&input, owner, core);
    let audio = audio_lines(&input, owner, core);
    let transcription = transcript_status(&input, owner, core);
    let recent = recent_view(&input);
    let actions = actions_for(&input, owner, core, recent.as_ref());
    let (rows, jump_live) = transcript_rows(&input);
    let state = core_capture(core);
    let ownership = if owner.is_some() { Ownership::Owner } else if core.is_some() { Ownership::Viewer } else { Ownership::None };
    let width = input.width;
    View {
        header: if width == Width::Compact { header.compact.clone() } else { header.wide.clone() },
        header_wide: header.wide,
        header_compact: header.compact,
        header_tone: header.tone,
        a11y: header.a11y,
        source: source_line(&input),
        capture: capture_line(&input, owner, core),
        audio: audio.audio,
        audio_detail: audio.detail,
        audio_warning: audio.warning,
        transcript_status: transcription.status,
        transcript_detail: transcription.detail,
        rows,
        jump_live,
        buttons: actions.buttons,
        disabled: actions.disabled,
        focus: actions.focus,
        esc: actions.esc,
        hint: actions.hint,
        recent,
        state: ViewState {
            page: input.view.page,
            width,
            ownership,
            capture_state: owner.and_then(|o| o.phase).map(|p| match p {
                OwnerPhase::Starting => "starting", OwnerPhase::Recording => "recording",
                OwnerPhase::Stopping => "stopping", OwnerPhase::Stopped => "stopped",
                OwnerPhase::Interrupted => "interrupted", OwnerPhase::Failed => "failed",
            }.to_owned()).or(state),
            level: owner.map_or(0.0, |o| o.level.clamp(0.0, 1.0)),
            memory_only: owner.is_some_and(|o| o.spool == Some(Spool::Memory)),
            modal_open: input.view.modal_open,
        },
    }
}

// --- live recorder -> pure input ------------------------------------------------------------

fn phase_owner(phase: Phase) -> Option<OwnerPhase> {
    match phase {
        Phase::Idle => None,
        Phase::Starting => Some(OwnerPhase::Starting),
        Phase::Recording => Some(OwnerPhase::Recording),
        Phase::Stopping => Some(OwnerPhase::Stopping),
        Phase::Stopped => Some(OwnerPhase::Stopped),
        Phase::Interrupted => Some(OwnerPhase::Interrupted),
        Phase::Failed => Some(OwnerPhase::Failed),
    }
}

fn core_capture_for(r: &recorder::Recorder) -> Option<String> {
    if let Some(state) = &r.core_capture { return Some(state.clone()); }
    if r.remote_active.is_some() { return Some("recording".into()); }
    match r.phase {
        Phase::Starting => Some("starting".into()),
        Phase::Recording => Some("recording".into()),
        Phase::Stopping => Some("stopping".into()),
        Phase::Stopped => Some("stopped".into()),
        Phase::Interrupted => Some("interrupted".into()),
        Phase::Failed => Some("failed".into()),
        Phase::Idle => None,
    }
}

fn destination_host() -> String {
    let Some(raw) = crate::net::current_core_url() else { return "this computer".into() };
    let rest = raw.split("://").nth(1).unwrap_or(&raw);
    let host = rest.split('/').next().unwrap_or(rest);
    let host = host.rsplit('@').next().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host);
    match host {
        "" | "127.0.0.1" | "::1" | "[::1]" | "localhost" => "this computer".into(),
        other => other.to_owned(),
    }
}

fn recent_recordings(rows: &[serde_json::Value]) -> Vec<RecentRecording> {
    rows.iter().map(|v| RecentRecording {
        id: v.get("id").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned(),
        title: v.get("title").and_then(serde_json::Value::as_str).map(str::to_owned),
        sample_rate: v.get("sample_rate").and_then(serde_json::Value::as_u64),
        capture_state: v.get("capture_state").and_then(serde_json::Value::as_str).map(str::to_owned),
        created_at: v.get("created_at").and_then(serde_json::Value::as_str).map(str::to_owned),
        durable_offset: v.get("durable_offset").and_then(serde_json::Value::as_u64),
        final_sample_count: v.get("final_sample_count").and_then(serde_json::Value::as_u64),
        transcription_state: v.get("transcription_state").and_then(serde_json::Value::as_str).map(str::to_owned),
        holes: v.get("holes").and_then(serde_json::Value::as_u64),
        active: v.get("active").and_then(serde_json::Value::as_bool).unwrap_or(false),
    }).collect()
}

fn segment_status(status: &str) -> SegmentStatus {
    match status {
        "pending" => SegmentStatus::Pending,
        "error" => SegmentStatus::Error,
        "skipped" => SegmentStatus::Skipped,
        "provisional" => SegmentStatus::Provisional,
        _ => SegmentStatus::Final,
    }
}

/// The live recorder's current input for a given width.
pub fn input(s: &State, width: Width) -> Input { build_input(s, width, true) }

/// The header reads only the view flags and capture/core state; it skips the (possibly large)
/// transcript and recent list so the top bar does not copy them every frame.
fn build_input(s: &State, width: Width, full: bool) -> Input {
    let r = &s.recorder;
    let viewing = r.selected_recent.is_some();
    let owner = if !viewing && r.phase != Phase::Idle {
        Some(OwnerSnapshot {
            phase: phase_owner(r.phase),
            recording_id: r.recording.clone(),
            captured_samples: r.final_samples.unwrap_or_else(|| r.received.max(r.durable)),
            pending_samples: r.pending_samples(),
            spool: Some(if cfg!(target_arch = "wasm32") { Spool::BestEffort } else { Spool::Persistent }),
            recoverable: r.recoverable,
            reason: r.error.clone(),
            level: r.level,
        })
    } else { None };
    let core_id = r.recording.clone().or_else(|| r.remote_active.clone());
    let core = if core_id.is_some() && (viewing || r.phase != Phase::Idle || r.remote_active.is_some()) {
        Some(CoreSnapshot {
            id: core_id,
            generation: Some(r.generation),
            revision: None,
            capture_state: core_capture_for(r),
            active: r.core_active || r.phase.active() || r.remote_active.is_some(),
            durable_offset: Some(r.durable),
            final_sample_count: r.final_samples,
            complete: r.core_complete,
            holes: Some(r.holes),
            missing_samples: r.missing,
            transcription_state: Some(r.transcription.clone()).filter(|t| !t.is_empty()),
            transcription_progress: Some(Progress {
                lag_samples: Some(r.transcription_lag),
                pending_finals: None,
                failed: Some(r.transcription_failed),
                transcript_revision: None,
                reason: r.transcription_reason.clone(),
            }),
            reason: r.core_reason.clone(),
        })
    } else { None };
    let mut segments = Vec::new();
    let mut provisional = None;
    for seg in if full { r.transcript.as_slice() } else { &[] } {
        let status = segment_status(&seg.status);
        let item = TranscriptSegmentInput {
            segment_id: seg.id, revision: seg.revision, start: seg.start, end: seg.end,
            status, text: seg.text.clone(),
        };
        if status == SegmentStatus::Provisional { provisional = Some(item); } else { segments.push(item); }
    }
    let transcript = if full { Some(TranscriptInput { segments, provisional, dropped: r.ui.dropped }) } else { None };
    let failure = if owner.is_none() && core.is_none() {
        r.error.clone().map(|reason| Failure { kind: Some("start".into()), reason: Some(reason) })
    } else { None };
    Input {
        owner,
        core,
        transcript,
        failure,
        recent: if full { Some(RecentInput { recordings: recent_recordings(&r.recent), limit: 50 }) } else { None },
        source: Some(Source { device: None, host: Some(destination_host()) }),
        view: ViewFlags {
            modal_open: r.open,
            page: r.ui.page,
            transcript_follow: r.ui.follow,
            seen_interrupted: r.ui.seen_interrupted,
        },
        width,
    }
}

pub fn current(s: &State, width: Width) -> View { view(input(s, width)) }

pub fn header(s: &State, width: Width) -> (String, Tone) {
    let v = view(build_input(s, width, false));
    (v.header, v.header_tone)
}

/// The logical focus the recorder should actually land on: the stored one while it still exists,
/// else the state's default (NSH's `effectiveFocus`).
pub fn effective_focus(s: &State, v: &View) -> String {
    let f = s.recorder.ui.focus.as_str();
    if v.button_ids().contains(&f) || (f == "jump_live" && v.jump_live) { return f.to_owned(); }
    if let Some(rest) = f.strip_prefix("recent.") {
        if v.state.page == Page::Recent
            && rest.parse::<usize>().is_ok_and(|i| i < v.recent.as_ref().map_or(0, |r| r.rows.len()))
        { return f.to_owned(); }
    }
    v.focus.clone()
}

pub fn button_key(id: &str) -> String {
    match id {
        "recorder.start" => "recorder-start".into(),
        "recorder.minimize" => "recorder-minimize".into(),
        "recorder.stop" => "recorder-stop".into(),
        "recorder.copy_transcript" => "recorder-copy".into(),
        "recorder.retry" => "recorder-retry".into(),
        "recorder.recover" => "recorder-recover".into(),
        "recorder.recent" => "recorder-recent".into(),
        "recorder.delete" => "recorder-delete".into(),
        other => other.to_owned(),
    }
}

fn focus_key(focus: &str) -> String {
    if let Some(rest) = focus.strip_prefix("recent.") { format!("recent.{rest}") }
    else if focus == "jump_live" { "jump-live".into() }
    else { button_key(focus) }
}

/// Land keyboard focus on the state's default action or row, keeping a still-present choice.
pub fn focus_default(s: &mut State, tx: &mut Tx) {
    if !s.recorder.open { return; }
    if s.recorder.ui.quit_prompt { tx.focus_when_shown("recorder-quit-keep", true); return; }
    let v = current(s, Width::Wide);
    let focus = effective_focus(s, &v);
    s.recorder.ui.focus = focus.clone();
    if let Some(rest) = focus.strip_prefix("recent.") {
        if let Ok(i) = rest.parse::<usize>() { s.recorder.ui.recent_index = i; }
    }
    tx.focus_when_shown(focus_key(&focus), true);
}

fn select_recent(s: &mut State, delta: isize, tx: &mut Tx) {
    let len = s.recorder.recent.len();
    if len == 0 { return; }
    let next = (s.recorder.ui.recent_index as isize + delta).clamp(0, len as isize - 1) as usize;
    s.recorder.ui.recent_index = next;
    s.recorder.ui.focus = format!("recent.{next}");
    tx.focus(format!("recent.{next}"), true);
    tx.scroll_into_view(format!("recent.{next}"));
}

/// The quit confirmation and the delete confirmation own Escape while they are open.
pub fn key(s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    use rune::Key;
    if s.recorder.ui.quit_prompt {
        if ev.key == Key::Escape { cancel_quit(s, tx); return true; }
        return false;
    }
    if s.recorder.confirm_delete.is_some() {
        if ev.key == Key::Escape { recorder::cancel_delete(s); focus_default(s, tx); return true; }
        return false;
    }
    // The command palette (and its quit command) is above the recorder modal; it owns its keys.
    if s.palette.is_some() { return false; }
    if !s.recorder.open { return false; }
    if s.recorder.ui.selected_detail.is_some() && !tx.text_focused()
        && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.cmd && !ev.mods.shift {
        match &ev.key {
            Key::Text(value) if value == " " => { s.recorder.player.toggle(); s.model.bump(); return true; }
            Key::Left | Key::Right => {
                let player = &s.recorder.player;
                let step = u64::from(player.sample_rate()) * 5;
                let pos = player.position_samples();
                let sample = if ev.key == Key::Left { pos.saturating_sub(step) } else { pos.saturating_add(step) };
                detail_seek(s, sample, tx);
                return true;
            }
            _ => {}
        }
    }
    if ev.key == Key::Escape {
        if s.recorder.ui.rename.take().is_some() || s.recorder.ui.menu.take().is_some() {
            s.model.bump();
            return true;
        }
        if s.recorder.ui.selected_detail.take().is_some() {
            s.recorder.player.stop();
            s.model.bump();
            focus_default(s, tx);
            return true;
        }
        if s.recorder.ui.page == Page::Recent {
            recorder::close(s);
            return true;
        }
    }
    match ev.key {
        Key::Escape => { minimize(s, tx); true }
        Key::Down if s.recorder.ui.page == Page::Recent => { select_recent(s, 1, tx); true }
        Key::Up if s.recorder.ui.page == Page::Recent => { select_recent(s, -1, tx); true }
        Key::Backspace | Key::Delete if s.recorder.ui.page == Page::Recent => {
            recorder::request_delete(s);
            if s.recorder.confirm_delete.is_some() { tx.focus_when_shown("recorder-delete-cancel", true); }
            else { focus_default(s, tx); }
            true
        }
        Key::Down | Key::Up | Key::PageDown | Key::PageUp | Key::Home | Key::End
            if s.recorder.ui.page == Page::Recorder && !tx.text_focused() => {
            let step = match ev.key {
                Key::Down => 80.0,
                Key::Up => -80.0,
                Key::PageDown => 300.0,
                Key::PageUp => -300.0,
                _ => 0.0,
            };
            const KEY: &str = "recorder-transcript-scroll";
            if ev.key == Key::Home {
                s.recorder.ui.scroll.set(0.0);
                s.recorder.ui.follow = false;
                tx.release_stick_bottom(KEY);
                tx.scroll_to_y(KEY, 0.0);
            } else if ev.key == Key::End {
                s.recorder.ui.follow = true;
                tx.scroll_to_bottom_instant(KEY);
            } else {
                let y = (s.recorder.ui.scroll.get() + step).max(0.0);
                s.recorder.ui.scroll.set(y);
                if step < 0.0 { s.recorder.ui.follow = false; tx.release_stick_bottom(KEY); }
                tx.scroll_to_y(KEY, y);
            }
            true
        }
        _ => false,
    }
}

/// Esc, the close affordance and Minimize: back to the recorder page, then hide the modal.
pub fn minimize(s: &mut State, tx: &mut Tx) {
    if s.recorder.ui.page == Page::Recent {
        s.recorder.ui.page = Page::Recorder;
        s.recorder.ui.focus = String::new();
        focus_default(s, tx);
        return;
    }
    if matches!(s.recorder.phase, Phase::Interrupted | Phase::Failed) { s.recorder.ui.seen_interrupted = true; }
    recorder::minimize(s);
    s.recorder.ui.quit_prompt = false;
}

pub fn jump_live(s: &mut State, tx: &mut Tx) {
    s.recorder.ui.follow = true;
    s.recorder.ui.scroll.set(0.0);
    tx.scroll_to_bottom_instant("recorder-transcript-scroll");
    s.recorder.ui.focus = "jump_live".into();
    tx.focus("jump-live", true);
}

// --- quit ----------------------------------------------------------------------------------

fn owns_capture(s: &State) -> bool { s.recorder.phase.active() }

/// `app.quit`: confirm first while this client owns a live capture.
pub fn quit(s: &mut State, tx: &mut Tx) {
    if !owns_capture(s) { tx.quit(); return; }
    if !s.recorder.open { recorder::open(s); }
    s.recorder.ui.page = Page::Recorder;
    s.recorder.ui.quit_prompt = true;
    focus_default(s, tx);
}

pub fn cancel_quit(s: &mut State, tx: &mut Tx) {
    s.recorder.ui.quit_prompt = false;
    s.recorder.ui.quit_deadline = None;
    focus_default(s, tx);
}

pub fn confirm_quit(s: &mut State, tx: &mut Tx) {
    s.recorder.ui.quit_prompt = false;
    if !owns_capture(s) { tx.quit(); return; }
    recorder::stop(s);
    s.recorder.ui.quit_deadline = Some(s.now + 5.0);
    tx.wake_after(std::time::Duration::from_millis(100));
}

/// Finish a confirmed quit once the stopped capture has drained, or after five seconds.
pub fn poll_quit(s: &mut State, tx: &mut Tx) {
    s.recorder.player.poll(tx);
    if s.recorder.ui.selected_detail.is_some() && s.now >= s.recorder.ui.detail_scroll_until {
        let active = active_segment(&s.recorder.detail_transcript, s.recorder.player.position_samples());
        if active != s.recorder.ui.detail_active && s.recorder.player.is_playing() {
            if let Some(index) = active { tx.scroll_into_view_in("recorder-detail-transcript", format!("recorder-detail-segment-{index}")); }
        }
        s.recorder.ui.detail_active = active;
    }
    let Some(at) = s.recorder.ui.quit_deadline else { return };
    if !s.recorder.phase.active() || s.now >= at {
        s.recorder.ui.quit_deadline = None;
        tx.quit();
    } else {
        tx.wake_after(std::time::Duration::from_millis(100));
    }
}

/// macOS's application quit request (Dock Quit, ⌘Q): defer to the confirmation while capturing.
pub fn quit_request(s: &mut State, tx: &mut Tx) -> rune::QuitResponse {
    if !owns_capture(s) { return rune::QuitResponse::Quit; }
    if !s.recorder.open { recorder::open(s); }
    s.recorder.ui.page = Page::Recorder;
    s.recorder.ui.quit_prompt = true;
    focus_default(s, tx);
    rune::QuitResponse::Defer
}

// --- drawing -------------------------------------------------------------------------------

fn status_row(key: &str, label: &str, value: Option<&str>, detail: Option<&str>, warning: Option<&str>, value_tone: Option<Tone>, children: Vec<El>, t: &Tokens) -> El {
    let value_color = match value_tone { Some(Tone::Warning) => t.warning, Some(Tone::Secondary) => t.muted, _ => t.text };
    let mut values = col().w_full().min_w(0.0).gap(2.0)
        .child(text(value.unwrap_or("—").to_owned()).font(BASE).color(value_color).wrap().key(format!("recorder-{key}")));
    if let Some(detail) = detail {
        values = values.child(text(detail.to_owned()).font(BASE).color(t.muted).wrap().key(format!("recorder-{key}-detail")));
    }
    if let Some(warning) = warning {
        values = values.child(text(warning.to_owned()).font(BASE).color(t.warning).wrap().key(format!("recorder-{key}-warning")));
    }
    let mut block = values;
    for child in children { block = block.child(child); }
    row().w_full().gap(12.0).min_h(24.0).items_start().key(format!("recorder-status-{key}"))
        .child(text(label.to_owned()).font(META).color(t.muted).w(96.0).shrink())
        .child(el().grow(1.0).min_w(0.0).child(block))
}

fn level_meter(level: f32, t: &Tokens) -> El {
    let lit = (level.clamp(0.0, 1.0) * 8.0).round() as usize;
    let mut bars = row().h(16.0).gap(2.0).items_end().key("recorder-level")
        .label(format!("Microphone level {}%", (level.clamp(0.0, 1.0) * 100.0).round() as i32));
    for i in 0..8usize {
        bars = bars.child(el().key(format!("recorder-level-bar-{i}")).w(4.0).h(4.0 + i as f32 * 1.5)
            .radius(1.0).fill(if i < lit { t.accent } else { t.raised }));
    }
    bars
}

fn transcript_row(r: &TranscriptRow, t: &Tokens) -> El {
    let time = match &r.end_label {
        Some(end) => format!("{}–{end}", r.start_label),
        None => format!("{}–", r.start_label),
    };
    let color = match r.tone { RowTone::Warning => t.warning, RowTone::Muted => t.muted, RowTone::Final => t.text };
    let id = r.segment_id.map_or_else(|| format!("{:?}", r.kind).to_lowercase(), |id| id.to_string());
    let mut body = if r.italic {
        rune::rich(r.text.clone(), vec![rune::Span::new(0, r.text.len()).italic()])
    } else { text(r.text.clone()) };
    body = body.font(BASE).color(color).wrap();
    row().w_full().items_start().gap(12.0).key(format!("recorder-row-{id}"))
        .child(text(time).font(META).color(t.muted).w(96.0).shrink().key(format!("recorder-row-time-{id}")))
        .child(el().grow(1.0).min_w(0.0).child(body))
}

fn action_key(id: &str) -> String { button_key(id) }

fn action_button(button: &RecorderButton, first: bool, k: &Kit) -> El {
    let mut b = crate::dialog_footer::button(button.label.clone(), if first { ButtonVariant::Contrast } else { ButtonVariant::Neutral })
        .disabled(!button.enabled);
    if let Some(reason) = &button.reason { b = b.help(reason.clone()); }
    let id = button.id;
    b.on_press_tx(move |s: &mut State, tx: &mut Tx| {
        crate::commands::run(s, id, tx);
        focus_default(s, tx);
    }).build(k)
        .key(action_key(id))
        .press_on_return()
        .tab_always(true)
        .on_focus_change(|s: &mut State, focused, _: &mut Tx| {
            if focused { s.recorder.ui.focus = id.to_owned(); }
        })
}

fn recording_title(recording: &RecentRecording) -> String {
    recording.title.as_deref().map(str::trim).filter(|s| !s.is_empty())
        .map(str::to_owned).unwrap_or_else(|| format_recent_date(recording.created_at.as_deref()))
}

fn active_segment(segments: &[recorder::Segment], sample: u64) -> Option<usize> {
    segments.iter().enumerate().find(|(i, segment)| {
        let end = segment.end.or_else(|| segments.get(i + 1).map(|next| next.start)).unwrap_or(u64::MAX);
        sample >= segment.start && sample < end
    }).map(|(i, _)| i)
}

fn playback_time(seconds: u64) -> String {
    if seconds >= 3600 { format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60) }
    else { format!("{}:{:02}", seconds / 60, seconds % 60) }
}

fn detail_seek(s: &mut State, sample: u64, tx: &mut Tx) {
    s.recorder.player.seek(sample);
    if s.now >= s.recorder.ui.detail_scroll_until {
        if let Some(index) = active_segment(&s.recorder.detail_transcript, s.recorder.player.position_samples()) {
            tx.scroll_into_view_in("recorder-detail-transcript", format!("recorder-detail-segment-{index}"));
            s.recorder.ui.detail_active = Some(index);
        }
    }
    s.model.bump();
}

fn recent_page(s: &State, v: &View, focus: &str, t: &Tokens, k: &Kit) -> El {
    let mut page = col().w_full().gap(8.0).key("recorder-recent");
    if let Some(id) = &s.recorder.ui.selected_detail {
        let name = v.recent.as_ref().and_then(|r| r.rows.iter().find(|r| &r.id == id))
            .map(|r| recording_title(&r.recording)).unwrap_or_default();
        let player = &s.recorder.player;
        let pos = player.position_samples();
        let duration = player.duration_samples();
        let fraction = if duration > 0 { pos as f32 / duration as f32 } else { 0.0 };
        let width = s.recorder.ui.detail_width.clone();
        let progress_width = width.get() * fraction.clamp(0.0, 1.0);
        let active = active_segment(&s.recorder.detail_transcript, pos);
        page = page.child(row().gap(12.0).center_y()
            .child(el().key("recorder-back").role("button").label(library_text("recorder.library.back", "Back")).on_press_tx(|s: &mut State, tx: &mut Tx| {
                recorder::command(s, "recorder.back", tx); s.model.bump();
            }).child(text("←").font(BASE).color(t.text)))
            .child(text(name).font(BASE).color(t.text)));
        // WAVEFORM SLOT
        page = page.child(el().key("recorder-waveform-slot").w_full().h(32.0).center_y().fill(t.raised)
            .on_layout_tx(move |_: &mut State, [_, _, w, _], tx| { if (width.get() - w).abs() > 1.0 { width.set(w); tx.instant(); } })
            .on_drag(|s: &mut State, d: &mut rune::Drag, tx| {
                if !d.cancelled() && d.w > 0.0 {
                    let sample = (s.recorder.player.duration_samples() as f64 * (d.x / d.w).clamp(0.0, 1.0) as f64) as u64;
                    detail_seek(s, sample, tx);
                }
            })
            .child(el().w(progress_width).h(4.0).fill(t.accent)));
        let label = if player.is_playing() { library_text("recorder.detail.pause", "Pause") } else { library_text("recorder.detail.play", "Play") };
        let enabled = player.is_loaded();
        let mut playback = row().w_full().gap(12.0).center_y()
            .child(el().key("recorder-detail-play").w(32.0).h(32.0).center().role("button").label(label).focusable(enabled)
                .on_press(|s: &mut State| { if s.recorder.player.is_loaded() { s.recorder.player.toggle(); s.model.bump(); } })
                .child(text(if player.is_playing() { "❚❚" } else { "▶" }).font(BASE).color(if enabled { t.text } else { t.muted })))
            .child(text(format!("{} / {}", playback_time(player.position_seconds() as u64), playback_time(player.duration_seconds() as u64))).font(META).color(t.secondary));
        if player.loading() { playback = playback.child(text(library_text("recorder.detail.loading", "Loading audio…")).font(META).color(t.muted)); }
        else if let Some(error) = player.error() { playback = playback.child(text(error).font(META).color(t.muted).wrap()); }
        page = page.child(playback);
        let mut transcript = col().w_full().gap(4.0);
        if s.recorder.detail_transcript.is_empty() {
            transcript = transcript.child(text(library_text("recorder.detail.empty", "No transcript yet.")).font(BASE).color(t.muted));
        }
        for (i, segment) in s.recorder.detail_transcript.iter().enumerate() {
            let sample = segment.start;
            let selected = active == Some(i);
            let content = if segment.text.is_empty() { txt("recorder.transcript.pending_row") } else { segment.text.clone() };
            transcript = transcript.child(col().key(format!("recorder-detail-segment-{i}")).w_full().padding(8.0).radius(4.0)
                .fill(if selected { t.selection } else { t.raised }).role("button").label(content.clone())
                .on_press_tx(move |s: &mut State, tx: &mut Tx| detail_seek(s, sample, tx))
                .child(text(playback_time(sample / u64::from(player.sample_rate()).max(1))).font(META).color(t.muted))
                .child(text(content).font(BASE).color(if selected { t.text } else { t.secondary }).wrap()));
        }
        return page.child(el().w_full().h(280.0).scroll(ScrollSpec::default()).key("recorder-detail-transcript")
            .on_wheel(|s: &mut State, _: rune::WheelEvent, _| { s.recorder.ui.detail_scroll_until = s.now + 3.0; false })
            .child(transcript));
    }
    let Some(recent) = &v.recent else { return page };
    if let Some(empty) = &recent.empty {
        let _ = empty;
        page = page.child(text(library_text("recorder.library.empty", "No recordings yet.")).font(BASE).color(t.secondary).wrap().key("recorder-recent-empty"));
    }
    if s.recorder.recoverable {
        page = page.child(crate::dialog_footer::button(txt("recorder.action.recover"), ButtonVariant::Neutral)
            .on_press_tx(|s: &mut State, tx: &mut Tx| { recorder::command(s, "recorder.recover", tx); })
            .build(k).key("recorder-recover"));
    }
    let mut list = col().w_full().gap(2.0);
    for (i, item) in recent.rows.iter().enumerate() {
        let key = format!("recent.{i}");
        let selected = focus == key;
        let label = recording_title(&item.recording);
        let date = format_recent_date(item.recording.created_at.as_deref());
        let samples = item.recording.final_sample_count.or(item.recording.durable_offset).unwrap_or(0);
        let rate = item.recording.sample_rate.unwrap_or(SAMPLE_RATE).max(1);
        let duration = format_elapsed(samples.saturating_mul(SAMPLE_RATE) / rate);
        let subtitle = if item.recording.title.as_deref().is_some_and(|title| !title.trim().is_empty()) {
            format!("{date} · {duration}")
        } else { duration };
        let id = item.id.clone();
        let hover_id = id.clone();
        let detail_id = id.clone();
        let mut row_el = row().key(format!("recorder-list-row-{i}")).w_full().h(60.0).px(12.0).center_y().radius(4.0)
            .on_hover_change(move |s: &mut State, inside, _| {
                if inside { s.recorder.ui.hovered = Some(hover_id.clone()); }
                else if s.recorder.ui.hovered.as_deref() == Some(&hover_id) { s.recorder.ui.hovered = None; }
                s.model.bump();
            })
            .fill(if selected { t.row_selected } else { t.raised })
            .hover_fill(t.row_selected);
        if let Some((rename_id, edit)) = &s.recorder.ui.rename {
            if rename_id == &id {
                row_el = row_el.child(TextInput::new(edit).label("Recording title").text_style(BASE)
                    .on_edit(|s: &mut State| &mut s.recorder.ui.rename.as_mut().expect("rename open").1)
                    .on_submit(|s: &mut State, _| {
                        if let Some((id, edit)) = s.recorder.ui.rename.take() { recorder::rename_recording(s, id, edit.text.trim().to_owned()); }
                    }).build(k).key("recorder-rename-input").grow(1.0));
            } else {
                row_el = row_el.child(col().key(key.clone()).grow(1.0).min_w(0.0).role("button").label(label.clone()).focusable(true).press_on_return().keyboard_focus_only().tab_always(true)
                    .on_press(move |s: &mut State| { if s.recorder.ui.menu.is_none() { recorder::open_detail(s, detail_id.clone()); } })
                    .child(text(label.clone()).font(BASE).color(t.text).truncate()).child(text(subtitle.clone()).font(META).color(t.muted)));
            }
        } else {
            row_el = row_el.child(col().key(key).grow(1.0).min_w(0.0).role("button").label(label.clone()).focusable(true).press_on_return().keyboard_focus_only().tab_always(true)
                .on_focus_change(move |s: &mut State, focused, _: &mut Tx| { if focused { s.recorder.ui.recent_index = i; s.recorder.ui.focus = format!("recent.{i}"); } })
                .on_press(move |s: &mut State| { if s.recorder.ui.menu.is_none() { recorder::open_detail(s, detail_id.clone()); } })
                .child(text(label.clone()).font(BASE).color(t.text).truncate()).child(text(subtitle).font(META).color(t.muted)));
        }
        if s.recorder.ui.hovered.as_deref() == Some(&id) || s.recorder.ui.menu.as_deref() == Some(&id) {
            let delete_id = id.clone();
            let menu_id = id.clone();
            let trash_key = format!("trash-{id}");
            let trash_color = if s.recorder.ui.hovered_action.as_deref() == Some(&trash_key) { t.text } else { t.muted };
            let more_key = format!("more-{id}");
            let more_color = if s.recorder.ui.hovered_action.as_deref() == Some(&more_key) { t.text } else { t.muted };
            row_el = row_el.child(el().key(format!("recorder-trash-{i}")).w(32.0).h(32.0).center().role("button").label("Delete recording")
                .on_hover_change(move |s: &mut State, inside, _| { s.recorder.ui.hovered_action = if inside { Some(trash_key.clone()) } else { None }; s.model.bump(); })
                .hover_fill(t.hover).on_press(move |s: &mut State| { s.recorder.confirm_delete = Some(delete_id.clone()); })
                .child(rune::icon(&TRASH, 16.0).color(trash_color)))
                .child(el().key(format!("recorder-more-{i}")).w(32.0).h(32.0).center().role("button").label("More actions")
                    .on_hover_change(move |s: &mut State, inside, _| { s.recorder.ui.hovered_action = if inside { Some(more_key.clone()) } else { None }; s.model.bump(); })
                    .on_layout_tx(|s: &mut State, [x, y, w, h], tx| {
                        let anchor = (x, y + h, w);
                        if s.recorder.ui.menu_anchor != anchor { s.recorder.ui.menu_anchor = anchor; tx.live_only(); }
                    })
                    .hover_fill(t.hover).on_press(move |s: &mut State| { s.recorder.ui.menu = Some(menu_id.clone()); s.model.bump(); })
                    .child(rune::icon(&crate::icons::MORE, 16.0).color(more_color)));
        }
        list = list.child(row_el);
    }
    page = page.child(col().w_full().max_h(300.0).scroll(ScrollSpec::default()).key("recorder-recent-list")
        .focusable(false).child(list));
    if let Some(notice) = &recent.notice {
        page = page.child(text(notice.clone()).font(META).color(t.muted).key("recorder-recent-notice"));
    }
    page
}

fn menu_popup(s: &State, v: &View, t: &Tokens, width: f32, layer: &mut Vec<El>) {
    let Some(id) = s.recorder.ui.menu.as_deref() else { return };
    let Some((i, item)) = v.recent.as_ref().and_then(|r| r.rows.iter().enumerate().find(|(_, row)| row.id == id)) else { return };
            let label = recording_title(&item.recording);
            let mut menu = col().w(220.0).padding(4.0).fill(t.raised).border(1.0, t.border).key(format!("recorder-menu-{i}"));
            for (action, caption) in [("copy", txt("recorder.action.copy_transcript")), ("rename", library_text("recorder.library.rename", "Rename")), ("audio", library_text("recorder.library.export_audio", "Export audio")), ("transcript", library_text("recorder.library.export_transcript", "Export transcript"))] {
                if cfg!(target_os = "ios") && matches!(action, "audio" | "transcript") { continue; }
                let id = id.to_owned();
                let title = label.clone();
                menu = menu.child(el().key(format!("recorder-menu-{action}-{i}")).w_full().h(30.0).px(10.0).center_y().role("button").label(caption.clone())
                    .hover_fill(t.hover).on_press_tx(move |s: &mut State, tx: &mut Tx| {
                        s.recorder.ui.menu = None;
                        match action {
                            "copy" => recorder::copy_recording_transcript(s, id.clone()),
                            "rename" => { s.recorder.ui.rename = Some((id.clone(), rune::TextEdit::new(title.clone()))); tx.focus_when_shown("recorder-rename-input", true); }
                            "audio" => recorder::export_recording(s, &id, &title, true),
                            _ => recorder::export_recording(s, &id, &title, false),
                        }
                        s.model.bump();
                    }).child(text(caption).font(BASE).color(t.text)));
            }
    let (x, y, w) = s.recorder.ui.menu_anchor;
    let x = (x + w - 220.0).clamp(8.0, (width - 228.0).max(8.0));
    layer.push(el().key("recorder-menu-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut State| { s.recorder.ui.menu = None; s.model.bump(); })
        .child(menu.modal(true, |s: &mut State| { s.recorder.ui.menu = None; s.model.bump(); }).absolute(x, y)));
}

pub fn stage(s: &State, k: &Kit, t: &Tokens, width: f32, layer: &mut Vec<El>) {
    if !s.recorder.open && !s.recorder.ui.quit_prompt { return; }
    let compact = width < 800.0;
    let v = current(s, if compact { Width::Compact } else { Width::Wide });
    let focus = effective_focus(s, &v);

    let mut body = col().w_full().gap(12.0).min_h(0.0).key("recorder-title");
    if let Some(source) = &v.source && v.state.page != Page::Recent {
        body = body.child(text(source.clone()).font(META).color(t.secondary).key("recorder-source"));
    }
    if v.state.page == Page::Recent {
        body = body.child(recent_page(s, &v, &focus, t, k));
    } else {
        let mut capture_row = status_row(
            "capture", "Capture", v.capture.as_deref(), None, None, None,
            if v.state.capture_state.as_deref() == Some("recording") && v.state.ownership == Ownership::Owner {
                vec![level_meter(v.state.level, t)]
            } else { Vec::new() }, t,
        );
        // The meter sits beside the capture value, not under it.
        if v.state.capture_state.as_deref() == Some("recording") && v.state.ownership == Ownership::Owner {
            capture_row = row().w_full().items_start().gap(12.0).key("recorder-status-capture")
                .child(text("Capture").font(META).color(t.muted).w(96.0).shrink())
                .child(col().grow(1.0).min_w(0.0).child(text(v.capture.clone().unwrap_or_else(|| "—".into())).font(BASE).color(t.text).wrap().key("recorder-capture")))
                .child(level_meter(v.state.level, t));
        }
        body = body.child(capture_row);
        body = body.child(status_row(
            "audio", "Audio", v.audio.as_deref(), v.audio_detail.as_deref(), v.audio_warning.as_deref(),
            if v.audio_warning.is_some() { Some(Tone::Warning) } else { None }, Vec::new(), t,
        ));
        let transcript_warning = v.transcript_status.as_deref().is_some_and(|s| s.starts_with(&txt("recorder.transcript.unavailable")));
        body = body.child(status_row(
            "transcript", "Transcript", v.transcript_status.as_deref(), v.transcript_detail.as_deref(), None,
            if transcript_warning { Some(Tone::Warning) } else { None }, Vec::new(), t,
        ));
        let mut transcript = col().w_full().gap(4.0).pt(8.0).border_sides([1.0, 0.0, 0.0, 0.0], t.border)
            .max_h(280.0).min_h(0.0);
        let listening = v.rows.is_empty() && v.state.ownership == Ownership::Owner
            && matches!(v.state.capture_state.as_deref(), Some("recording" | "starting"));
        if listening {
            transcript = transcript.child(text(txt("recorder.transcript.listening")).font(META).color(t.muted).key("recorder-listening"));
        }
        for row in &v.rows { transcript = transcript.child(transcript_row(row, t)); }
        let scroll = s.recorder.ui.scroll.clone();
        let spec = if s.recorder.ui.follow { ScrollSpec::stick_bottom() } else { ScrollSpec::default() };
        body = body.child(transcript.scroll(spec).key("recorder-transcript-scroll").focusable(false)
            .on_at_bottom(|s: &mut State, at| s.recorder.ui.follow = at)
            .on_scroll_offset(move |p: rune::ScrollPos| scroll.set(p.offset[1].abs())));
    }
    if s.recorder.recovering {
        body = body.child(text("Recovering recordings…").font(BASE).color(t.warning).wrap().key("recorder-startup-notice"));
    }
    let mut actions: Vec<El> = Vec::new();
    for (i, button) in v.buttons.iter().enumerate() {
        actions.push(action_button(button, i == 0, k));
    }
    if v.jump_live {
        actions.push(crate::dialog_footer::button(txt("recorder.jump_live"), ButtonVariant::Neutral)
            .on_press_tx(|s: &mut State, tx: &mut Tx| jump_live(s, tx)).build(k)
            .key("jump-live").press_on_return().tab_always(true)
            .on_focus_change(|s: &mut State, focused, _: &mut Tx| {
                if focused { s.recorder.ui.focus = "jump_live".into(); }
            }));
    }
    let footer = if v.state.page == Page::Recent {
        if let Some(id) = s.recorder.ui.selected_detail.clone() {
            crate::dialog_footer::actions(t, vec![crate::dialog_footer::button(txt("recorder.action.copy_transcript"), ButtonVariant::Neutral)
                .on_press_tx(move |s: &mut State, _| recorder::copy_recording_transcript(s, id.clone()))
                .build(k).key("recorder-detail-copy").press_on_return().tab_always(true)])
        } else {
            col().w_full().center().gap(6.0).pb(16.0)
                .child(el().key("recorder-start").w(64.0).h(64.0).radius(32.0).fill(crate::theme::tokens(false).error).border(2.0, crate::theme::tokens(false).error).center()
                    .hover_fill(crate::theme::tokens(false).error)
                    .role("button").label(library_text("recorder.library.new", "New recording")).focusable(true).press_on_return().tab_always(true)
                    .on_press_tx(|s: &mut State, tx: &mut Tx| { crate::commands::run(s, "recorder.start", tx); })
                    .child(el().w(26.0).h(26.0).radius(13.0).fill(rune::Color::WHITE)))
                .child(text(library_text("recorder.library.new", "New recording")).font(META).color(t.text))
        }
    } else { crate::dialog_footer::bar(t, Some(&v.hint), actions) };
    Dialog::new("recorder-modal", if v.state.page == Page::Recent { library_text("recorder.library.title", "Recordings") } else { txt("recorder.title") }).open(s.recorder.open).width(740.0).fit()
        .close_button(false).click_outside(false)
        .on_close(|s: &mut State| {
            if matches!(s.recorder.phase, Phase::Interrupted | Phase::Failed) { s.recorder.ui.seen_interrupted = true; }
            recorder::close(s);
        })
        .child(body.px(16.0).pb(16.0))
        .footer(footer)
        .build(k, layer);

    if s.recorder.confirm_delete.is_none() && !s.recorder.ui.quit_prompt { menu_popup(s, &v, t, width, layer); }

    if s.recorder.confirm_delete.is_some() {
        let footer = crate::dialog_footer::actions(t, vec![
            crate::dialog_footer::button(txt("recorder.delete.cancel"), ButtonVariant::Ghost)
                .on_press_tx(|s: &mut State, tx: &mut Tx| { recorder::cancel_delete(s); focus_default(s, tx); })
                .build(k).key("recorder-delete-cancel").press_on_return().tab_always(true),
            crate::dialog_footer::button(txt("recorder.delete.confirm"), ButtonVariant::Danger)
                .on_press_tx(|s: &mut State, tx: &mut Tx| { recorder::confirm_delete(s); focus_default(s, tx); })
                .build(k).key("recorder-delete-confirm").press_on_return().tab_always(true),
        ]);
        Dialog::new("recorder-delete-modal", txt("recorder.delete.title")).open(true).width(460.0).fit()
            .close_button(false).click_outside(false)
            .on_close(|s: &mut State| { recorder::cancel_delete(s); })
            .child(text(txt("recorder.delete.body")).font(BASE).color(t.muted).wrap().padding(16.0).key("recorder-delete-body"))
            .footer(footer)
            .build(k, layer);
    }

    if s.recorder.ui.quit_prompt {
        let footer = crate::dialog_footer::actions(t, vec![
            crate::dialog_footer::button(txt("recorder.quit.cancel"), ButtonVariant::Ghost)
                .on_press_tx(|s: &mut State, tx: &mut Tx| cancel_quit(s, tx))
                .build(k).key("recorder-quit-keep").press_on_return().tab_always(true),
            crate::dialog_footer::button(txt("recorder.quit.confirm"), ButtonVariant::Danger)
                .on_press_tx(|s: &mut State, tx: &mut Tx| confirm_quit(s, tx))
                .build(k).key("recorder-quit-exit").press_on_return().tab_always(true),
        ]);
        Dialog::new("recorder-quit", txt("recorder.quit.title")).open(true).width(460.0).fit()
            .close_button(false).click_outside(false)
            .on_close(|s: &mut State| { s.recorder.ui.quit_prompt = false; })
            .child(col().gap(12.0).padding(16.0).key("recorder-quit-dialog")
                .child(text(txt("recorder.quit.body")).font(BASE).color(t.muted).wrap().key("recorder-quit-body")))
            .footer(footer)
            .build(k, layer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn detail_time_formats_minutes_and_hours() {
        assert_eq!(playback_time(0), "0:00");
        assert_eq!(playback_time(754), "12:34");
        assert_eq!(playback_time(3723), "1:02:03");
    }

    #[test]
    fn detail_finds_only_a_containing_segment() {
        let segment = |start, end| recorder::Segment { id: 0, revision: 0, start, end, status: "final".into(), text: String::new(), provisional: false };
        let segments = vec![segment(10, Some(20)), segment(30, Some(40)), segment(50, None)];
        assert_eq!(active_segment(&segments, 9), None);
        assert_eq!(active_segment(&segments, 10), Some(0));
        assert_eq!(active_segment(&segments, 20), None);
        assert_eq!(active_segment(&segments, 35), Some(1));
        assert_eq!(active_segment(&segments, 50), Some(2));
    }

    fn tone_name(tone: Tone) -> &'static str {
        match tone { Tone::Secondary => "secondary", Tone::Error => "error", Tone::Warning => "warning" }
    }
    fn esc_name(esc: Esc) -> &'static str {
        match esc { Esc::Minimize => "minimize", Esc::Close => "close", Esc::Back => "back" }
    }

    #[test]
    fn every_shared_recorder_view_case_matches_nsh() {
        let data: Value = serde_json::from_str(nexus_interface::scenarios::RECORDER_VIEW).unwrap();
        for case in data["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let input: Input = serde_json::from_value(case["input"].clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
            let want = &case["expect"];
            let got = view(input);
            let check = |field: &str, got: Option<&str>, want: Option<&Value>| {
                let want = want.and_then(Value::as_str);
                assert_eq!(got, want, "{name}: {field}");
            };
            check("header", Some(&got.header), want.get("header"));
            assert_eq!(tone_name(got.header_tone), want["header_tone"].as_str().unwrap(), "{name}: header_tone");
            check("a11y", Some(&got.a11y), want.get("a11y"));
            check("capture", got.capture.as_deref(), want.get("capture"));
            check("audio", got.audio.as_deref(), want.get("audio"));
            check("audio_detail", got.audio_detail.as_deref(), want.get("audio_detail"));
            check("audio_warning", got.audio_warning.as_deref(), want.get("audio_warning"));
            check("transcript_status", got.transcript_status.as_deref(), want.get("transcript_status"));
            let ids: Vec<&str> = got.button_ids();
            let want_ids: Vec<&str> = want["buttons"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
            assert_eq!(ids, want_ids, "{name}: buttons");
            assert_eq!(got.focus, want["focus"].as_str().unwrap(), "{name}: focus");
            assert_eq!(esc_name(got.esc), want["esc"].as_str().unwrap(), "{name}: esc");
            assert_eq!(got.hint, want["hint"].as_str().unwrap(), "{name}: hint");
            let want_disabled = want["disabled"].as_object().unwrap();
            let disabled: Vec<(&str, String)> = got.disabled();
            for (id, reason) in want_disabled {
                assert!(disabled.iter().any(|(got_id, got_reason)| got_id == id && got_reason == reason.as_str().unwrap()),
                    "{name}: disabled {id} should be {reason}; got {disabled:?}");
            }
            assert_eq!(disabled.len(), want_disabled.len(), "{name}: disabled set");
            match want.get("recent").and_then(|r| if r.is_null() { None } else { Some(r) }) {
                None => assert!(got.recent.is_none(), "{name}: unexpected recent"),
                Some(recent) => {
                    let got_recent = got.recent.as_ref().unwrap_or_else(|| panic!("{name}: missing recent"));
                    check("recent.empty", got_recent.empty.as_deref(), recent.get("empty"));
                    check("recent.notice", got_recent.notice.as_deref(), recent.get("notice"));
                    let want_rows: Vec<&str> = recent["rows"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
                    let got_rows: Vec<&str> = got_recent.rows.iter().map(|r| r.label.as_str()).collect();
                    assert_eq!(got_rows.iter().take(want_rows.len()).copied().collect::<Vec<_>>(), want_rows, "{name}: recent rows");
                }
            }
        }
    }

    #[test]
    fn transcript_rows_are_timestamped_and_keep_pending_error_and_provisional_tails() {
        let input: Input = serde_json::from_value(serde_json::json!({
            "transcript": {"dropped": 2, "segments": [
                {"segment_id": 1, "start": 0, "end": 16000, "status": "final", "text": "hello"},
                {"segment_id": 2, "start": 16000, "status": "pending", "text": ""},
                {"segment_id": 3, "start": 32000, "status": "error", "text": ""},
                {"segment_id": 4, "start": 48000, "status": "skipped", "text": ""}
            ], "provisional": {"segment_id": 5, "start": 64000, "text": "and this"}},
            "view": {"modal_open": true, "page": "recorder", "transcript_follow": false}
        })).unwrap();
        let view = view(input);
        let rows: Vec<_> = view.rows.iter().map(|r| (r.kind, r.start_label.as_str(), r.end_label.as_deref(), r.text.as_str())).collect();
        assert_eq!(rows[0], (RowKind::Earlier, "", None, "Earlier text is in Copy transcript."));
        assert_eq!(rows[1], (RowKind::Final, "00:00", Some("00:01"), "hello"));
        assert_eq!(rows[2], (RowKind::Pending, "00:01", None, "Waiting to transcribe"));
        assert_eq!(rows[3], (RowKind::Error, "00:02", None, "Could not transcribe this part"));
        assert_eq!(rows[4], (RowKind::Provisional, "00:04", None, "and this…"));
        assert!(rows[4].2.is_none());
        assert!(view.jump_live);
    }

    #[test]
    fn recent_recordings_preserve_titles_from_core() {
        let rows = recent_recordings(&[serde_json::json!({"id": "one", "title": "Interview"})]);
        assert_eq!(rows[0].title.as_deref(), Some("Interview"));
        let input = Input {
            recent: Some(RecentInput { recordings: rows, limit: 50 }),
            view: ViewFlags { page: Page::Recent, ..ViewFlags::default() },
            ..Input::default()
        };
        assert!(recent_view(&input).unwrap().rows[0].label.starts_with("Interview ·"));
    }

    #[test]
    fn recent_dates_and_elapsed_match_nsh() {
        assert_eq!(format_elapsed(0), "00:00");
        assert_eq!(format_elapsed(16_000 * 754), "12:34");
        assert_eq!(format_elapsed(16_000 * 3723), "1:02:03");
        assert_eq!(format_recent_date(Some("2026-11-26T14:02:11Z")), "26 Nov 14:02");
        assert_eq!(format_recent_date(Some("not a date")), "not a date");
        assert_eq!(format_recent_date(None), "");
    }
}

#[cfg(test)]
mod quit_tests {
    use super::*;
    use crate::app::State;

    fn recording_state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.recorder.phase = Phase::Recording;
        s.recorder.open = true;
        s.recorder.recording = Some("c".repeat(32));
        s
    }

    #[test]
    fn app_quit_confirms_only_while_this_client_records() {
        let mut s = recording_state();
        let mut tx = rune::Tx::default();
        crate::commands::run(&mut s, "app.quit", &mut tx);
        assert!(s.recorder.ui.quit_prompt, "app.quit must open the confirmation while recording");
        assert_eq!(s.recorder.ui.page, Page::Recorder);
        cancel_quit(&mut s, &mut tx);
        assert!(!s.recorder.ui.quit_prompt);

        s.recorder.phase = Phase::Stopped;
        assert!(!owns_capture(&s));
    }

    #[test]
    fn stop_and_exit_stops_the_capture_and_waits_for_the_drain() {
        let mut s = recording_state();
        let mut tx = rune::Tx::default();
        quit(&mut s, &mut tx);
        confirm_quit(&mut s, &mut tx);
        assert!(!s.recorder.ui.quit_prompt);
        assert!(s.recorder.ui.quit_deadline.is_some(), "quit waits for the stop to drain");
        assert_ne!(s.recorder.phase, Phase::Recording);
    }

    #[test]
    fn quit_requests_defer_for_the_confirmation_and_allow_an_idle_quit() {
        let mut s = recording_state();
        let mut tx = rune::Tx::default();
        assert_eq!(quit_request(&mut s, &mut tx), rune::QuitResponse::Defer);
        assert!(s.recorder.ui.quit_prompt);
        s.recorder.phase = Phase::Idle;
        assert_eq!(quit_request(&mut s, &mut tx), rune::QuitResponse::Quit);
    }
}
