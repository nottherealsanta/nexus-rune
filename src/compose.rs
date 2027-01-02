//! The composer's sending (NSH's `sendPrompt` and the composer keys): send, steer, queue (Tab) and
//! interrupt-and-send (Alt+Enter); collapsed pastes and images; the pending-input stack; slash commands,
//! `@` file mentions and prompt history (↑ recall, Ctrl+R search).

use std::collections::{HashMap, HashSet};

use rune::{ClipboardContent, El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, icon, row, text};
use serde_json::{Value, json};

use crate::app::{self, State};
use crate::commands::{self, all};
use crate::icons as ic;
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, META, MONO};

/// A paste of at least this many characters becomes a `[Pasted ~N tokens]` marker, as in the TUI and NSH.
const COLLAPSE_CHARS: usize = 500;
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const VOICE_NOTE: &str = "[ transcribed voice ]";

/// Where a dictation's words land: the composer, or the New ticket goal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DictationTarget {
    #[default]
    Composer,
    TicketGoal,
}

/// Presentation state only: the canonical draft is never changed by a preview.
#[derive(Default)]
pub struct DictationFx {
    listening: bool,
    target: DictationTarget,
    /// The cursor where recording began; the final transcript lands there and previews show there.
    anchor: Option<usize>,
    /// The draft the anchor was last mapped against, so edits during capture keep it true.
    draft: String,
    /// The latest partial transcript, drawn transiently at `anchor`.
    preview: Option<String>,
    pacer: PreviewPacer,
    /// Bumped whenever a dictation ends or starts, so a partial request still in flight cannot land after.
    generation: u64,
    /// The stopped recording's WAV waits here while a partial request is in flight.
    pending_final: Option<Vec<u8>>,
    final_seconds: f64,
    /// When the microphone became pending (Checking or Requesting), on the frame clock.
    wait_since: Option<f64>,
    /// Dictations the user left, waiting for their transcript.
    away: Vec<Away>,
    /// The mic shows a spinner once the microphone has been pending for more than 1 s.
    mic_spinner: bool,
    #[cfg(debug_assertions)]
    fixture_listening: bool,
    #[cfg(debug_assertions)]
    fixture_text_pending: bool,
    #[cfg(debug_assertions)]
    fixture_at: f64,
    #[cfg(debug_assertions)]
    fixture_images: usize,
}

impl DictationFx {
    /// Dictation is over: drop everything drawn, and orphan any partial request still in flight.
    fn reset(&mut self) {
        let generation = self.generation.wrapping_add(1);
        let away = std::mem::take(&mut self.away);
        *self = Self { generation, away, ..Self::default() };
    }
}

/// A dictation whose composer was left: its transcript still belongs where recording began.
struct Away {
    generation: u64,
    owner: Owner,
    /// Where the last preview went: `inserted` at `anchor` of the text `base`.
    anchor: usize,
    base: String,
    inserted: String,
    preview: String,
    seconds: f64,
    /// The transcript being delivered carries the voice note.
    note: bool,
    /// The final's audio, held while a partial request is still in flight.
    wav: Option<Vec<u8>>,
}

enum Owner {
    Question { id: String, session: String, page: usize },
    Session(String),
    NewSession(String),
    TicketNew,
}

/// The composer dictation started in is being left: stop the microphone, leave what was heard with
/// its owner and let the final transcript follow it there, never into the next composer.
pub(crate) fn leave_dictation(s: &mut State) -> bool {
    if s.voice.recording.is_none() && s.voice.dictation != crate::voice::DictationPhase::Idle { crate::voice::cancel_dictation(s); }
    if !dictation_pending(s) { return false; }
    let fx = &s.dictation_fx;
    let (generation, anchor, base) = (fx.generation, fx.anchor.unwrap_or(usize::MAX), fx.draft.clone());
    let preview = fx.preview.clone().unwrap_or_default();
    let ticket = fx.target == DictationTarget::TicketGoal;
    let question = if ticket { None } else { s.asks.dictation_question.take().and_then(|id| s.model.questions.get(&id).cloned()) };
    let owner = if ticket { Owner::TicketNew } else { match (&question, s.model.selected()) {
        (Some(q), _) => Owner::Question { id: q.id.clone(), session: q.session_id.clone(), page: crate::ask::page_of(s, q).min(q.items.len().saturating_sub(1)) },
        (None, Some(id)) => Owner::Session(id.to_owned()),
        (None, None) => Owner::NewSession(crate::layout_store::scope(s)),
    }};
    let mut away = Away { generation, owner, anchor, base, inserted: String::new(), preview: preview.clone(), seconds: 0.0, note: false, wav: None };
    // The review page's composer adds to the last answer: move it there first.
    if let Some(q) = question.as_ref().filter(|q| crate::ask::is_review(s, q)) {
        let last = q.items.len() - 1;
        let before = crate::ask::pick_of(s, q, last).input.text.trim().len();
        crate::ask::append_review_details(s, q, last);
        away.base = crate::ask::pick_of(s, q, last).input.text.clone();
        away.anchor = away.anchor.saturating_add(if before > 0 { before + 1 } else { 0 });
    }
    dictation_stopped(s);
    away.seconds = s.dictation_fx.final_seconds;
    away.wav = s.dictation_fx.pending_final.take();
    s.voice.busy = false;
    s.voice.option_gesture.reset();
    s.send_after_dictation = None;
    deliver(s, &mut away, &preview);
    s.dictation_fx.reset();
    s.dictation_fx.away.push(away);
    s.model.bump();
    true
}

/// Put `words` where an away dictation belongs, replacing the preview put there earlier. Text the
/// user has rewritten since wins.
fn deliver(s: &mut State, away: &mut Away, words: &str) {
    let words = words.trim();
    if words.is_empty() { return; }
    let edit = match &away.owner {
        Owner::Question { id, session, .. } if !s.model.questions.contains_key(id) => {
            let session = session.clone();
            return return_to_draft(s, &session, words.to_owned(), Vec::new(), Vec::new());
        }
        Owner::Question { id, page, .. } => return if let Some(edit) = crate::ask::answer_field(s, id, *page) { splice(edit, away, words) },
        Owner::Session(id) if s.model.selected() == Some(id.as_str()) => match s.asks.normal_draft.as_mut() {
            Some(normal) => &mut normal.draft,
            None => &mut s.draft,
        },
        Owner::Session(id) => s.drafts.entry(id.clone()).or_default(),
        Owner::NewSession(scope) if s.model.selected().is_none() && (s.is_phone() || s.new_draft_scope.as_ref() == Some(scope)) => &mut s.draft,
        Owner::NewSession(scope) => {
            let saved = s.new_drafts.entry(scope.clone()).or_default();
            let mut edit = TextEdit::new(saved.text.clone());
            splice(&mut edit, away, words);
            saved.text = edit.text.clone();
            return;
        }
        Owner::TicketNew => &mut s.ticket_new.goal,
    };
    splice(edit, away, words);
}

fn splice(edit: &mut TextEdit, away: &mut Away, words: &str) {
    let at = map_anchor(away.anchor.min(away.base.len()), &away.base, &edit.text).min(edit.text.len());
    if !edit.text.get(at..).is_some_and(|rest| rest.starts_with(&away.inserted)) { return; }
    let end = at + away.inserted.len();
    let prefix = edit.text[..at].chars().next_back().is_some_and(|c| !c.is_whitespace());
    let suffix = edit.text[end..].chars().next().is_some_and(|c| !c.is_whitespace());
    let addition = format!("{}{words}{}", if prefix { " " } else { "" }, if suffix { " " } else { "" });
    let caret = edit.focus;
    edit.set_selection(at, end);
    edit.insert(&addition);
    edit.set_caret(if caret >= end { caret - end + at + addition.len() } else { caret.min(at) });
    if away.note && !edit.text.contains(VOICE_NOTE) {
        let caret = edit.focus;
        edit.set_selection(0, 0);
        edit.insert(&format!("{VOICE_NOTE}\n"));
        edit.set_caret(caret + VOICE_NOTE.len() + 1);
    }
    (away.anchor, away.base, away.inserted) = (at, edit.text.clone(), addition);
}

/// How much new audio a preview needs, and the single in-flight request.
pub const PREVIEW_STEP_SECONDS: f64 = 0.4;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PreviewPacer {
    last_request_seconds: f64,
    in_flight: bool,
}

impl PreviewPacer {
    pub fn can_request(&self, captured_seconds: f64) -> bool {
        !self.in_flight && captured_seconds - self.last_request_seconds >= PREVIEW_STEP_SECONDS
    }

    pub fn begin(&mut self, captured_seconds: f64) -> bool {
        if !self.can_request(captured_seconds) {
            return false;
        }
        self.last_request_seconds = captured_seconds;
        self.in_flight = true;
        true
    }

    pub fn finish(&mut self) {
        self.in_flight = false;
    }

    pub fn in_flight(&self) -> bool {
        self.in_flight
    }
}

/// Called from the app's existing poll; wakes only while an effect is visible.
pub fn poll_dictation_fx(s: &mut State, _now: f64, _tx: &mut Tx) -> bool {
    // Every end of a queued-input edit (save, cancel, dispatch, session switch) is seen here.
    release_held(s);
    #[cfg(debug_assertions)]
    if fixture_listening(&s.dictation_fx) && s.ticket_new.open {
        s.dictation_fx.target = DictationTarget::TicketGoal;
    }
    #[cfg(debug_assertions)]
    if s.dictation_fx.fixture_images > 0 && s.model.view.is_some() {
        let png = include_bytes!("../assets/fixtures/clipboard.png");
        for _ in 0..std::mem::take(&mut s.dictation_fx.fixture_images) {
            add_image(s, String::new(), "image/png", png);
        }
        if std::env::var_os("NEXUS_RUNE_IMAGES_EMPTY_DRAFT_TEST").is_some() { s.draft = TextEdit::new(""); }
    }
    #[cfg(debug_assertions)]
    let ticket_text = std::env::var("NEXUS_RUNE_DICTATION_DISPLAY_TEST").as_deref() == Ok("ticket-text");
    #[cfg(debug_assertions)]
    if s.dictation_fx.fixture_text_pending
        && ((ticket_text && s.ticket_new.open)
            || (!ticket_text && (s.model.view.is_some() || s.dictation_fx.fixture_at > 0.0 || s.ticket_new.open)))
        && _now >= s.dictation_fx.fixture_at
    {
        s.dictation_fx.fixture_text_pending = false;
        if s.dictation_fx.target == DictationTarget::TicketGoal {
            if std::env::var("NEXUS_RUNE_DICTATION_DISPLAY_TEST").as_deref() == Ok("voice-note") {
                s.ticket_new.goal.replace_text(format!("{VOICE_NOTE}\nhello from dictation"));
                s.dictation_fx.fixture_listening = false;
            } else {
                s.dictation_fx.anchor = Some(s.ticket_new.goal.text.len());
                s.dictation_fx.draft.clone_from(&s.ticket_new.goal.text);
                s.dictation_fx.preview = Some("hello from dictation".into());
            }
        } else if std::env::var("NEXUS_RUNE_DICTATION_DISPLAY_TEST").as_deref() == Ok("voice-note") {
            s.draft.replace_text(&format!("{VOICE_NOTE}\nhello from dictation"));
            s.dictation_fx.fixture_listening = false;
        } else {
            s.draft.replace_text("hello from dictation");
        }
        s.model.bump();
        _tx.instant();
    }
    // A preview is drawn at the recording-start cursor: follow that offset while the draft is edited.
    if let Some(anchor) = s.dictation_fx.anchor {
        let target = s.dictation_fx.target;
        let text = match target {
            DictationTarget::Composer => &s.draft.text,
            DictationTarget::TicketGoal => &s.ticket_new.goal.text,
        };
        if s.dictation_fx.draft != *text {
            let text = text.clone();
            s.dictation_fx.anchor = Some(map_anchor(anchor, &s.dictation_fx.draft, &text));
            s.dictation_fx.draft = text;
        }
    }
    let capped = stop_dictation_at_limit(s, crate::voice::MAX_SECONDS);
    let recording = s.voice.recording.is_some() || cfg!(debug_assertions) && fixture_listening(&s.dictation_fx);
    let changed = recording != s.dictation_fx.listening;
    s.dictation_fx.listening = recording;
    if changed && recording { _tx.focus(target_focus_key(s.dictation_fx.target), true); }
    if recording { request_preview(s); }
    let pending = matches!(s.voice.dictation, crate::voice::DictationPhase::Checking | crate::voice::DictationPhase::Requesting);
    let mut spinner_changed = false;
    if pending {
        let now = s.frame_clock;
        let since = *s.dictation_fx.wait_since.get_or_insert(now);
        if !s.dictation_fx.mic_spinner {
            if now - since >= 1.0 {
                s.dictation_fx.mic_spinner = true;
                spinner_changed = true;
            } else {
                _tx.wake_after(std::time::Duration::from_secs_f64((since + 1.0 - now).max(0.001)));
            }
        }
    } else if s.dictation_fx.wait_since.take().is_some() | std::mem::take(&mut s.dictation_fx.mic_spinner) {
        spinner_changed = true;
    }
    changed || capped || spinner_changed
}

fn stop_dictation_at_limit(s: &mut State, limit: f64) -> bool {
    if !s.voice.recording.as_ref().is_some_and(|rec| rec.seconds() >= limit) { return false; }
    dictation_stopped(s);
    true
}

#[cfg(debug_assertions)]
fn fixture_listening(fx: &DictationFx) -> bool { fx.fixture_listening }
#[cfg(not(debug_assertions))]
fn fixture_listening(_: &DictationFx) -> bool { false }

/// Seed deterministic headless screenshots without requesting a real microphone.
#[cfg(all(debug_assertions, not(target_arch = "wasm32")))]
pub fn dictation_test_fixture(s: &mut State) {
    if let Ok(n) = std::env::var("NEXUS_RUNE_IMAGES_TEST") { s.dictation_fx.fixture_images = n.parse().unwrap_or(1); }
    match std::env::var("NEXUS_RUNE_DICTATION_DISPLAY_TEST").as_deref() {
        Ok("listening") => s.dictation_fx.fixture_listening = true,
        Ok("text") => { s.dictation_fx.fixture_listening = true; s.dictation_fx.fixture_text_pending = true; },
        Ok("ticket-text") => { s.dictation_fx.fixture_listening = true; s.dictation_fx.fixture_text_pending = true; },
        Ok("voice-note") => { s.dictation_fx.fixture_listening = true; s.dictation_fx.fixture_text_pending = true; s.dictation_fx.fixture_at = crate::fmt::now() + 2.0; },
        Ok("checking") => s.voice.dictation = crate::voice::DictationPhase::Checking,
        Ok("requesting") => s.voice.dictation = crate::voice::DictationPhase::Requesting,
        Ok("consent") => s.voice.dictation = crate::voice::DictationPhase::Consent,
        _ => {}
    }
}

pub fn dictation_listening(s: &State) -> bool { s.dictation_fx.listening }

/// Whether the mic button should show the spinner while microphone access is pending.
pub fn dictation_mic_spinner(s: &State) -> bool { s.dictation_fx.mic_spinner }

#[cfg(test)]
pub(crate) fn start_test_listening(s: &mut State) { s.dictation_fx.fixture_listening = true; }

/// Test seam: drive the listening state without a microphone.
#[cfg(test)]
pub(crate) fn set_test_listening(s: &mut State, on: bool) {
    s.dictation_fx.listening = on;
    s.dictation_fx.fixture_listening = on;
}

/// Test seam: show a partial transcript at `anchor` without a transcription request.
#[cfg(test)]
pub(crate) fn set_test_preview(s: &mut State, anchor: usize, preview: &str) {
    s.dictation_fx.anchor = Some(anchor);
    s.dictation_fx.preview = Some(preview.to_owned());
}

/// Test seam: a partial transcript for the current dictation, as the network callback applies it.
#[cfg(test)]
pub(crate) fn apply_test_partial(s: &mut State, text: &str) {
    let generation = s.dictation_fx.generation;
    apply_partial(s, generation, Some(&json!({"text": text})));
}

/// Test seam: the final transcript, as the network callback applies it.
#[cfg(test)]
pub(crate) fn apply_test_final(s: &mut State, text: &str, tx: &mut Tx) {
    apply_final(s, s.dictation_fx.generation, Ok(json!({"text": text})), tx);
}

#[cfg(test)]
pub(crate) fn test_generation(s: &State) -> u64 { s.dictation_fx.generation }

#[cfg(test)]
pub(crate) fn apply_test_final_of(s: &mut State, generation: u64, r: Result<&str, &str>, tx: &mut Tx) {
    apply_final(s, generation, r.map(|text| json!({"text": text})).map_err(str::to_owned), tx);
}

/// Recording began at `anchor`: previews and the final transcript land there.
pub fn dictation_started(s: &mut State, anchor: usize) {
    let target = if s.ticket_new.open { DictationTarget::TicketGoal } else { DictationTarget::Composer };
    s.asks.dictation_question = if target == DictationTarget::Composer {
        commands::current_question(s).map(|q| q.id)
    } else {
        None
    };
    let (base, anchor) = match target {
        DictationTarget::Composer => (s.draft.text.clone(), anchor.min(s.draft.text.len())),
        DictationTarget::TicketGoal => (s.ticket_new.goal.text.clone(), anchor.min(s.ticket_new.goal.text.len())),
    };
    let fx = &mut s.dictation_fx;
    fx.generation = fx.generation.wrapping_add(1);
    fx.target = target;
    fx.anchor = Some(anchor);
    fx.draft = base;
    fx.preview = None;
    fx.pacer = PreviewPacer::default();
    fx.pending_final = None;
    fx.final_seconds = 0.0;
}

/// Where the microphone starts recording: the ticket goal's caret while the form is open, else the composer's.
pub(crate) fn dictation_anchor(s: &State) -> usize {
    if s.ticket_new.open {
        s.ticket_new.goal.anchor.min(s.ticket_new.goal.focus)
    } else {
        s.draft.anchor.min(s.draft.focus)
    }
}

fn target_focus_key(target: DictationTarget) -> &'static str {
    match target {
        DictationTarget::Composer => "composer",
        DictationTarget::TicketGoal => "ticket-new-goal",
    }
}

/// The focus key dictation starts in: the ticket goal while the form is open, else the composer.
pub(crate) fn current_dictation_focus(s: &State) -> &'static str {
    if s.ticket_new.open { "ticket-new-goal" } else { "composer" }
}

/// Whether a dictation is recording or transcribing into the ticket goal.
pub fn dictating_into_ticket(s: &State) -> bool {
    s.dictation_fx.target == DictationTarget::TicketGoal && (dictation_pending(s) || s.dictation_fx.listening)
}

/// The microphone stopped: send the final WAV once any partial request has finished.
pub fn dictation_stopped(s: &mut State) {
    let Some(rec) = s.voice.recording.take() else { return };
    s.dictation_fx.listening = false;
    crate::voice::play_cue(crate::voice::Cue::DictationStop);
    let seconds = rec.seconds();
    let wav = crate::voice::wav(&rec);
    if wav.len() <= 44 {
        s.dictation_fx.reset();
        return;
    }
    s.dictation_fx.pending_final = Some(wav);
    s.dictation_fx.final_seconds = seconds;
    s.voice.busy = true;
    send_final(s);
}

/// A best-effort partial transcription of the recording so far, about every 0.4 s of new audio.
fn request_preview(s: &mut State) {
    let Some(seconds) = s.voice.recording.as_ref().map(|r| r.seconds()) else { return };
    if !s.dictation_fx.pacer.begin(seconds) { return; }
    let Some(wav) = s.voice.recording.as_ref().map(crate::voice::wav_snapshot) else {
        s.dictation_fx.pacer.finish();
        return;
    };
    if wav.len() <= 44 {
        s.dictation_fx.pacer.finish();
        return;
    }
    let handle = s.handle.clone();
    let generation = s.dictation_fx.generation;
    net::send_bytes(&handle, "POST", "/api/voice/transcribe?partial=1".to_owned(), "audio/wav", wav, move |s: &mut State, r, tx| {
        if !apply_partial(s, generation, r.ok().as_ref()) { return; }
        s.model.bump();
        tx.instant();
    });
}

/// A partial transcript arrived. Returns false when that dictation already ended (typing took over,
/// an empty recording, a new recording): the answer is dropped, so it can never redraw a preview.
fn apply_partial(s: &mut State, generation: u64, answer: Option<&Value>) -> bool {
    if let Some(at) = s.dictation_fx.away.iter().position(|a| a.generation == generation) {
        let mut away = s.dictation_fx.away.remove(at);
        if let Some(t) = answer.and_then(|v| v.get("text")).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
            away.preview = t.to_owned();
            deliver(s, &mut away, t);
        }
        if let Some(wav) = away.wav.take() { post_final(s, generation, wav); }
        s.dictation_fx.away.push(away);
        s.model.bump();
        return false;
    }
    if s.dictation_fx.generation != generation { return false; }
    s.dictation_fx.pacer.finish();
    if let Some(t) = answer.and_then(|v| v.get("text")).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
        s.dictation_fx.preview = Some(t.to_owned());
    }
    // Partials are best effort; a busy model or a failed preview is simply skipped.
    if s.dictation_fx.pending_final.is_some() {
        send_final(s);
    } else {
        request_preview(s);
    }
    true
}

/// Send the stopped recording after the in-flight partial, then commit the transcript.
fn send_final(s: &mut State) {
    if s.dictation_fx.pacer.in_flight() { return; }
    let Some(wav) = s.dictation_fx.pending_final.take() else { return };
    s.voice.busy = true;
    post_final(s, s.dictation_fx.generation, wav);
}

fn post_final(s: &mut State, generation: u64, wav: Vec<u8>) {
    let handle = s.handle.clone();
    net::send_bytes(&handle, "POST", "/api/voice/transcribe".to_owned(), "audio/wav", wav, move |s: &mut State, r, tx| apply_final(s, generation, r, tx));
}

/// The final transcript arrived: commit it to the draft once and end the dictation's drawing.
fn apply_final(s: &mut State, generation: u64, r: Result<Value, String>, tx: &mut Tx) {
    if let Some(at) = s.dictation_fx.away.iter().position(|a| a.generation == generation) {
        let mut away = s.dictation_fx.away.remove(at);
        let mut words = std::mem::take(&mut away.preview);
        match r {
            Ok(v) => if let Some(t) = v.get("text").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
                (words, away.note) = (t.to_owned(), away.seconds >= 10.0);
            },
            Err(e) => s.notice = Some(format!("Transcription failed: {e}")),
        }
        deliver(s, &mut away, &words);
        s.model.bump();
        return;
    }
    if s.dictation_fx.generation != generation { return; }
    s.voice.busy = false;
    let target = s.dictation_fx.target;
    let orphaned_question = s.asks.dictation_question.as_ref()
        .is_some_and(|id| !s.model.questions.contains_key(id));
    let mut finished = false;
    match r {
        _ if orphaned_question => {
            s.draft.clear();
            s.asks.dictation_question = None;
            s.send_after_dictation = None;
            crate::ask::restore_normal_composer(s);
        }
        Ok(v) => {
            if let Some(t) = v.get("text").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
                insert_transcript(s, t);
                let seconds = s.dictation_fx.final_seconds;
                let edit = match target {
                    DictationTarget::Composer => &mut s.draft,
                    DictationTarget::TicketGoal => &mut s.ticket_new.goal,
                };
                if seconds >= 10.0 && !edit.text.contains(VOICE_NOTE) {
                    let caret = edit.focus;
                    edit.set_selection(0, 0);
                    edit.insert(&format!("{VOICE_NOTE}\n"));
                    edit.set_caret(caret + VOICE_NOTE.len() + 1);
                }
                finished = true;
            }
        }
        Err(e) => s.notice = Some(format!("Transcription failed: {e}")),
    }
    s.dictation_fx.reset();
    // A send pressed during the recording waits for this transcript, then goes.
    let pending = s.send_after_dictation.take();
    if finished && let Some(mode) = pending {
        if target == DictationTarget::TicketGoal {
            crate::ticket_new::submit(s, mode == "ticket-start");
        } else if mode == "question-submit" {
            let qid = s.asks.dictation_question.take()
                .or_else(|| commands::current_question(s).map(|q| q.id));
            if let Some(qid) = qid { crate::ask::submit(s, &qid, tx); }
        } else {
            send(s, &mode, tx);
        }
    }
    s.model.bump();
    tx.focus(target_focus_key(target), true);
    tx.instant();
}

fn insert_transcript(s: &mut State, text: &str) {
    let target = s.dictation_fx.target;
    let anchor = s.dictation_fx.anchor;
    let edit = match target {
        DictationTarget::Composer => &mut s.draft,
        DictationTarget::TicketGoal => &mut s.ticket_new.goal,
    };
    let at = anchor.unwrap_or(edit.text.len());
    edit.set_selection(at, at);
    let at = edit.focus;
    let prefix = edit.text[..at].chars().next_back().is_some_and(|c| !c.is_whitespace());
    let suffix = edit.text[at..].chars().next().is_some_and(|c| !c.is_whitespace());
    let addition = format!("{}{}{}", if prefix { " " } else { "" }, text, if suffix { " " } else { "" });
    edit.insert(&addition);
}

/// Map `anchor` through the edit from `before` to `edited`; an insertion at the anchor stays before it.
fn map_anchor(anchor: usize, before: &str, edited: &str) -> usize {
    let start: usize = before
        .chars()
        .zip(edited.chars())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let suffix: usize = before[start..]
        .chars()
        .rev()
        .zip(edited[start.min(edited.len())..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let old_end = before.len() - suffix;
    let end = edited.len() - suffix;
    if anchor <= start {
        anchor
    } else {
        end + anchor.saturating_sub(old_end)
    }
}

/// The draft as drawn: a partial transcript sits transiently at the recording-start cursor.
pub fn dictation_display(s: &State) -> TextEdit {
    let preview = (s.dictation_fx.target == DictationTarget::Composer).then_some(s.dictation_fx.preview.as_deref()).flatten();
    display_dictation(&s.draft, preview, s.dictation_fx.anchor)
}

/// The ticket goal as drawn, with the live preview when dictation targets the form.
pub fn ticket_goal_display(s: &State) -> TextEdit {
    let preview = (s.dictation_fx.target == DictationTarget::TicketGoal).then_some(s.dictation_fx.preview.as_deref()).flatten();
    display_dictation(&s.ticket_new.goal, preview, s.dictation_fx.anchor)
}

fn display_dictation(draft: &TextEdit, preview: Option<&str>, anchor: Option<usize>) -> TextEdit {
    let mut edit = draft.clone();
    let Some(text) = preview.map(str::trim).filter(|t| !t.is_empty()) else { return edit };
    let at = anchor.unwrap_or(edit.text.len()).min(edit.text.len());
    if !edit.text.is_char_boundary(at) { return edit; }
    let prefix = edit.text[..at].chars().next_back().is_some_and(|c| !c.is_whitespace());
    let suffix = edit.text[at..].chars().next().is_some_and(|c| !c.is_whitespace());
    let addition = format!("{}{}{}", if prefix { " " } else { "" }, text.replace('\n', " "), if suffix { " " } else { "" });
    edit.text.insert_str(at, &addition);
    if edit.anchor >= at { edit.anchor += addition.len(); }
    if edit.focus >= at { edit.focus += addition.len(); }
    edit
}

/// NSH's `DictationStatus` line before the microphone opens, waiting for the speech-model
/// download's consent. The availability check and permission request are silent: the mic button
/// shows a spinner if they take longer than a second. The download itself shows in the activity rule.
pub fn dictation_status(s: &State, t: &Tokens) -> Option<El> {
    let (key, msg) = match s.voice.dictation {
        crate::voice::DictationPhase::Consent => ("dictation-consent", "Speech model download consent is required."),
        _ => return None,
    };
    Some(text(msg).font(crate::ui::COMPOSER_TEXT).color(t.muted).key(key).truncate()
        .pin(Some(0.0), Some(0.0), Some(12.0), None))
}

/// Static placeholder while listening before the first preview arrives.
pub fn dictation_field(s: &State, t: &Tokens) -> Option<El> {
    let fx = &s.dictation_fx;
    if fx.target != DictationTarget::Composer || !s.draft.text.is_empty()
        || !show_dictation_field(fx.listening, s.voice.busy, fx.preview.as_deref()) { return None; }
    Some(text("Listening…").font(crate::ui::COMPOSER_TEXT).color(t.muted).key("dictation-field")
        .pin(Some(0.0), Some(0.0), Some(12.0), None))
}

/// Whether the New ticket goal's placeholder should say "Listening…" before the first preview arrives.
pub fn ticket_goal_listening(s: &State) -> bool {
    let fx = &s.dictation_fx;
    fx.target == DictationTarget::TicketGoal && s.ticket_new.goal.text.is_empty()
        && show_dictation_field(fx.listening, s.voice.busy, fx.preview.as_deref())
}

fn show_dictation_field(listening: bool, finalizing: bool, preview: Option<&str>) -> bool {
    listening && !finalizing && preview.is_none_or(|text| text.trim().is_empty())
}

/// Stop dictation because the user typed into the composer: keep the draft and whatever was already
/// transcribed, and let a final transcript land at its anchor.
pub fn stop_dictation(s: &mut State) {
    if s.voice.recording.is_some() {
        dictation_stopped(s);
    } else {
        s.dictation_fx.reset();
    }
}

/// Typing takes over: a partial transcript is committed where it was shown, then the capture is
/// cancelled so a late final cannot duplicate it. Without a preview the final transcript is kept.
pub(crate) fn stop_dictation_for_typing(s: &mut State) {
    let preview = s.dictation_fx.preview.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned);
    if let Some(text) = preview {
        insert_transcript(s, &text);
        crate::voice::cancel_dictation(s);
        s.dictation_fx.reset();
    } else {
        stop_dictation(s);
    }
}

/// A keystroke that edits the draft, so dictation gives way to typing.
pub(crate) fn typing_starts_dictation(s: &State, ev: &KeyEvent) -> bool {
    if s.voice.recording.is_none() && !s.dictation_fx.listening { return false; }
    if matches!(ev.key, Key::Escape | Key::Enter | Key::Modifier { .. }) { return false; }
    if commands::chord_matches(commands::LEADER_PREFIX, ev)
        || commands::by_id("voice.dictate").is_some_and(|c| c.key.iter().chain(&c.aliases).any(|k| commands::chord_matches(k, ev)))
    { return false; }
    true
}

/// Discard this generation, including any final request already in flight.
pub fn cancel_dictation(s: &mut State) -> bool {
    if s.voice.dictation == crate::voice::DictationPhase::Requesting {
        crate::voice::cancel_dictation(s);
        s.voice.option_gesture.reset();
        s.dictation_fx.reset();
        return true;
    }
    if !dictation_pending(s) && !s.dictation_fx.listening { return false; }
    crate::voice::cancel_capture(s);
    s.voice.busy = false;
    s.voice.option_gesture.reset();
    s.send_after_dictation = None;
    s.dictation_fx.reset();
    s.model.bump();
    true
}

#[derive(Clone, Debug)]
pub struct Paste { pub marker: String, pub text: String }

#[derive(Clone, Debug)]
pub struct Image { pub id: String, pub name: String, pub data_url: String, pub preview: Option<rune::Image> }

/// The note a local pending row shows until Core confirms the message (the shared `optimistic-send`
/// scenario's `sending_note`).
pub const SENDING_NOTE: &str = "sending…";

/// What confirms a pending row: a user `message.added` (send) or an `input.added` (steer/queue).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingKind { Send, Input }

/// A message this client has sent but Core has not confirmed: drawn at the end of its session's
/// timeline, never stored or sent anywhere but the prompt POST itself.
#[derive(Clone, Debug)]
pub struct PendingMessage {
    pub key: String,
    pub kind: PendingKind,
    pub text: String,
    pub inline: Vec<crate::rows::InlineSegment>,
    pub images: Vec<crate::model::ImagePart>,
    /// What the 202 named: the send's `turn_id`, or the steer/queue `input_id`.
    pub accepted: Option<String>,
}

/// The text, inline chips and attachments a confirmed row would show for this draft.
pub fn pending_parts(raw: &str, pastes: &[Paste], images: &[Image])
    -> (String, Vec<crate::rows::InlineSegment>, Vec<crate::model::ImagePart>)
{
    enum Hit<'a> { Paste(&'a Paste), Image }
    let mut text = String::new();
    let mut inline = Vec::new();
    let mut rest = raw;
    loop {
        // The earliest marker of either kind; a paste marker wins a tie.
        let mut hit: Option<(usize, usize, Hit)> = None;
        for p in pastes {
            if let Some(at) = rest.find(&p.marker)
                && hit.as_ref().is_none_or(|(best, _, _)| at < *best)
            {
                hit = Some((at, p.marker.len(), Hit::Paste(p)));
            }
        }
        for image in images {
            let marker = format!("[{}]", image.name);
            if let Some(at) = rest.find(&marker)
                && hit.as_ref().is_none_or(|(best, _, _)| at < *best)
            {
                hit = Some((at, marker.len(), Hit::Image));
            }
        }
        let Some((at, len, hit)) = hit else { break };
        if at > 0 {
            let piece = &rest[..at];
            text.push_str(piece);
            inline.push(crate::rows::InlineSegment { text: piece.to_owned(), label: None, paste: false });
        }
        match hit {
            Hit::Paste(p) => {
                text.push_str(&p.marker);
                inline.push(crate::rows::InlineSegment { text: p.text.clone(), label: Some(p.marker.clone()), paste: true });
            }
            // Core labels images by attachment; a confirmed row shows the thumbnail, not the marker.
            Hit::Image => {}
        }
        rest = &rest[at + len..];
    }
    if !rest.is_empty() {
        text.push_str(rest);
        inline.push(crate::rows::InlineSegment { text: rest.to_owned(), label: None, paste: false });
    }
    let images = images.iter().map(|i| crate::model::ImagePart {
        name: i.name.clone(), data_url: Some(i.data_url.clone()), artifact: None, mime: None,
    }).collect();
    (text, inline, images)
}

/// Seed a pending row for headless snapshots (`NEXUS_RUNE_PENDING_SEND_TEST=<session id>`), from the
/// shared `optimistic-send` scenario and a decodable attachment.
#[cfg(all(debug_assertions, not(target_arch = "wasm32")))]
pub fn pending_send_test_fixture(s: &mut State) {
    let Ok(session) = std::env::var("NEXUS_RUNE_PENDING_SEND_TEST") else { return };
    if session.is_empty() { return; }
    let scenario: Value = serde_json::from_str(nexus_interface::scenarios::get("optimistic-send").unwrap()).unwrap();
    let send = &scenario["send"];
    let png = include_bytes!("../assets/fixtures/clipboard.png");
    let preview = s.image_cache.as_ref().map(|cache| cache.load(&png[..]));
    let images: Vec<Image> = send["images"].as_array().into_iter().flatten().map(|i| Image {
        id: i["id"].as_str().unwrap_or_default().to_owned(),
        name: i["name"].as_str().unwrap_or_default().to_owned(),
        data_url: format!("data:image/png;base64,{}", base64(png)),
        preview: preview.clone(),
    }).collect();
    push_pending(s, &session, "send", send["text"].as_str().unwrap_or_default(), &[], &images);
}

fn push_pending(s: &mut State, id: &str, mode: &str, raw: &str, pastes: &[Paste], images: &[Image]) -> String {
    let (text, inline, images) = pending_parts(raw, pastes, images);
    s.pending_row_seq += 1;
    let key = format!("pending:{id}:{}", s.pending_row_seq);
    let kind = if matches!(mode, "steer" | "queue") { PendingKind::Input } else { PendingKind::Send };
    s.pending_rows.entry(id.to_owned()).or_default().push(PendingMessage { key: key.clone(), kind, text, inline, images, accepted: None });
    s.model.bump();
    key
}

fn remove_pending_key(s: &mut State, key: &str) {
    let mut removed = false;
    s.pending_rows.retain(|_, list| {
        if let Some(at) = list.iter().position(|p| p.key == key) { list.remove(at); removed = true; }
        !list.is_empty()
    });
    if removed { s.model.bump(); }
}

/// Core confirmed a message: drop the oldest local row of the matching kind for that session.
pub fn settle_pending_row(s: &mut State, ty: &str, owner: Option<&str>, data: &Value) {
    let Some(id) = owner else { return };
    note_evidence(s, ty, id, data);
    settle_oldest_row(s, ty, id, data);
    if matches!(ty, "message.added" | "input.added" | "turn.summary") { reconcile_pending_rows(s, id); }
}

/// Remember which id confirms which 202, for events that arrive before it: an input names itself,
/// and a turn's message is the first user message after its `busy` status.
fn note_evidence(s: &mut State, ty: &str, id: &str, data: &Value) {
    let field = |k: &str| data.get(k).and_then(Value::as_str).map(str::to_owned);
    let seen = match ty {
        "session.status" => {
            if let Some(turn) = field("turn_id") { s.pending_turn_ids.insert(id.to_owned(), turn); }
            None
        }
        "message.added" if field("role").as_deref() == Some("user") && data.get("notices").is_none() =>
            s.pending_turn_ids.remove(id).zip(field("id")),
        "input.added" => field("id").map(|i| (i.clone(), i)),
        _ => None,
    };
    let Some(seen) = seen else { return };
    if s.pending_seen.len() == SEEN_LIMIT { s.pending_seen.pop_front(); }
    s.pending_seen.push_back(seen);
}

const SEEN_LIMIT: usize = 64;

fn settle_oldest_row(s: &mut State, ty: &str, id: &str, data: &Value) {
    let kind = match ty {
        "message.added" if data.get("role").and_then(Value::as_str) == Some("user") => PendingKind::Send,
        "input.added" => PendingKind::Input,
        _ => return,
    };
    let confirmed = data.get("id").and_then(Value::as_str);
    // Already matched to its row by identity: it must not take another one.
    if confirmed.is_some_and(|c| s.pending_confirmed.contains(c)) { return; }
    let Some(list) = s.pending_rows.get(id) else { return };
    let Some(at) = list.iter().position(|p| p.kind == kind
        && !(kind == PendingKind::Input && p.accepted.as_deref().is_some_and(|a| Some(a) != confirmed))) else { return };
    drop_confirmed_row(s, id, at, confirmed.filter(|_| ty == "message.added"));
    // It has taken its row: not evidence for another one.
    s.pending_seen.retain(|(_, c)| Some(c.as_str()) != confirmed);
}

/// Core's 202: remember what it named, and match it against what is already loaded.
fn accept_prompt(s: &mut State, id: &str, key: &str, response: &Value) {
    let Some(row) = s.pending_rows.get_mut(id).and_then(|l| l.iter_mut().find(|p| p.key == key)) else { return };
    // Core's answer says what this became, whatever the client guessed.
    let field = |k: &str| response.get(k).and_then(Value::as_str).map(str::to_owned);
    if let Some(input) = field("input_id") {
        (row.kind, row.accepted) = (PendingKind::Input, Some(input));
    } else if let Some(turn) = field("turn_id") {
        (row.kind, row.accepted) = (PendingKind::Send, Some(turn));
    }
    reconcile_pending_rows(s, id);
}

/// Drop the rows whose own message (or pending input) is loaded, however it got there. A send's
/// message is the first user message after its turn's `start_seq`.
pub(crate) fn reconcile_pending_rows(s: &mut State, id: &str) {
    let mut at = 0;
    while let Some(row) = s.pending_rows.get(id).and_then(|l| l.get(at)) {
        let found = row.accepted.as_deref().and_then(|accepted| match row.kind {
            kind if s.pending_seen.iter().any(|(a, _)| a == accepted) => s.pending_seen.iter()
                .find(|(a, _)| a == accepted)
                .map(|(_, c)| (c.clone(), kind == PendingKind::Send)),
            PendingKind::Input => s.inputs.by_session.get(id)
                .is_some_and(|(items, _)| items.iter().any(|i| i.id == accepted))
                .then(|| (accepted.to_owned(), false)),
            PendingKind::Send => {
                let v = s.model.view.as_ref().filter(|v| v.session_id == id).or_else(|| s.peers.get(id))?;
                let turn = v.turns.iter().position(|t| t.id == accepted)?;
                let start = v.turns[turn].start_seq;
                let end = v.turns.get(turn + 1).map_or(i64::MAX, |t| t.start_seq);
                v.messages.iter()
                    .find(|m| m.role == "user" && m.notices.is_empty() && m.seq > start && m.seq <= end)
                    .map(|m| (m.id.clone(), true))
            }
        });
        match found {
            Some((confirmed, message)) if !s.pending_confirmed.contains(&confirmed) => {
                drop_confirmed_row(s, id, at, message.then_some(confirmed.as_str()));
                s.pending_confirmed.insert(confirmed);
            }
            _ => at += 1,
        }
    }
}

/// Remove a confirmed row; its prompt anchor moves to the message that replaces it.
fn drop_confirmed_row(s: &mut State, id: &str, at: usize, message: Option<&str>) {
    let Some(list) = s.pending_rows.get_mut(id) else { return };
    let removed = list.remove(at).key;
    if list.is_empty() { s.pending_rows.remove(id); }
    if s.prompt_anchors.get(id).is_some_and(|a| a.key == removed) {
        if let Some(key) = message {
            if let Some(a) = s.prompt_anchors.get_mut(id) { a.key = key.to_owned(); }
        } else {
            s.first_prompt_sessions.remove(id);
            s.prompt_anchors.remove(id);
            if let Some(m) = s.rail.get_mut("timeline") {
                if m.first_hold.as_ref().is_some_and(|(sid, _)| sid == id) { m.first_hold = None; }
                if m.first_animation.as_ref().is_some_and(|(sid, _)| sid == id) {
                    m.first_animation = None;
                    m.first_motion = None;
                }
            }
        }
    }
    s.model.bump();
}

/// A snapshot or reconnect is the truth: local rows may have been confirmed or lost unseen.
pub fn clear_pending_rows(s: &mut State) {
    if s.pending_rows.is_empty() { return; }
    s.pending_rows.clear();
    let pending_anchors: Vec<String> = s.prompt_anchors.iter()
        .filter(|(_, a)| a.key.starts_with("pending:"))
        .map(|(id, _)| id.clone())
        .collect();
    for id in pending_anchors {
        s.first_prompt_sessions.remove(&id);
        s.prompt_anchors.remove(&id);
    }
    s.model.bump();
}

#[cfg(any(test, target_arch = "wasm32"))]
fn image_target(width: u32, height: u32, bytes: usize, alpha: bool, encoded: Option<usize>) -> Option<(u32, u32, &'static str)> {
    if width == 0 || height == 0 || bytes == 0 || encoded.is_some_and(|n| n >= bytes) { return None; }
    let edge = width.max(height) as u64;
    let dimension = |n: u32| ((n as u64 * edge.min(2000) / edge).max(1)) as u32;
    Some((dimension(width), dimension(height), if alpha { "image/png" } else { "image/jpeg" }))
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(inline_js = "
const attachmentJobs = new Map();
export function optimize_attachment(url, decide) {
  const job = optimize(url, decide);
  attachmentJobs.set(url, job);
  job.finally(() => setTimeout(() => { if (attachmentJobs.get(url) === job) attachmentJobs.delete(url); }, 10000));
  return job;
}
export async function await_attachments(urls) {
  const ready = Array.from(urls);
  const jobs = ready.map((url, i) => {
    const job = attachmentJobs.get(url);
    return job ? job.then(result => { ready[i] = result; }, () => {}) : Promise.resolve();
  });
  let timer;
  await Promise.race([Promise.all(jobs), new Promise(resolve => { timer = setTimeout(resolve, 3000); })]);
  clearTimeout(timer);
  return ready;
}
async function optimize(url, decide) {
  try {
    const blob = await (await fetch(url)).blob();
    const bitmap = await createImageBitmap(blob);
    const canvas = document.createElement('canvas');
    canvas.width = bitmap.width; canvas.height = bitmap.height;
    const ctx = canvas.getContext('2d', {willReadFrequently: true});
    ctx.drawImage(bitmap, 0, 0);
    const pixels = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
    let alpha = false;
    for (let i = 3; i < pixels.length; i += 4) if (pixels[i] !== 255) { alpha = true; break; }
    const width = bitmap.width, height = bitmap.height;
    const target = decide(width, height, blob.size, alpha, 0);
    if (!target) return url;
    canvas.width = target[0];
    canvas.height = target[1];
    canvas.getContext('2d').drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    bitmap.close();
    const encoded = await new Promise(resolve => canvas.toBlob(resolve, target[2], 0.85));
    if (!encoded || !decide(width, height, blob.size, alpha, encoded.size)) return url;
    return await new Promise((resolve, reject) => { const r = new FileReader(); r.onload = () => resolve(r.result); r.onerror = reject; r.readAsDataURL(encoded); });
  } catch (_) { return url; }
}")]
extern "C" {
    fn optimize_attachment(url: String, decide: &js_sys::Function) -> js_sys::Promise;
    fn await_attachments(urls: &js_sys::Array) -> js_sys::Promise;
}

#[derive(Clone, Debug)]
pub struct Input { pub id: String, pub mode: String, pub label: String, pub text: String }

/// A pending input being edited in the composer: saving PATCHes this input, so its id, mode and
/// attachments stay Core's.
#[derive(Clone, Debug, PartialEq)]
pub struct Editing { pub session: String, pub id: String }

/// Queued and steering inputs per session, and whether the queue is held.
#[derive(Default)]
pub struct Inputs { pub by_session: HashMap<String, (Vec<Input>, bool)>, pub revisions: HashMap<String, u64> }

/// This project's earlier prompts, newest first (Core's `/prompts`).
#[derive(Default)]
pub struct History { pub project: Option<String>, pub entries: Vec<String>, pub requested: bool }

/// ↑ recall: the history row shown and the draft it replaced.
#[derive(Clone, Debug)]
pub struct Recall { pub at: usize, pub scratch: String }

/// The open `@` completion: the token at the caret, the project's file pool, per-prefix answers
/// and the ranked rows shown.
#[derive(Default)]
pub struct Mention {
    pub scope: String,
    pub start: usize,
    pub token: String,
    pub prefix: String,
    pub query: String,
    pub dir: String,
    pub pool: Option<Vec<String>>,
    pub cache: Vec<(String, Vec<String>)>,
    pub rows: Vec<String>,
    pub idx: usize,
    pub asking: HashSet<String>,
}

pub struct HistorySearch { pub query: TextEdit, pub idx: usize }

pub fn paste_label(text: &str) -> String { format!("[Pasted ~{} tokens]", (text.chars().count() / 4).max(1)) }

/// Append text to the draft as its own block (NSH's attach-to-draft), leaving existing text in place.
pub fn append_draft(s: &mut State, text: &str) {
    let mut next = s.draft.text.clone();
    if !next.is_empty() { next.push_str(if next.ends_with('\n') { "\n" } else { "\n\n" }); }
    next.push_str(text);
    s.draft.replace_text(&next);
    s.draft.set_caret(next.len());
}

/// Quote a selected text block: every line gets `> ` (an empty line inside becomes `>`), outer blank
/// lines are dropped and line endings are normalised. `None` for a whitespace-only selection.
pub fn quote_block(text: &str) -> Option<String> {
    let normalised = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalised.split('\n').collect();
    let start = lines.iter().position(|line| !line.trim().is_empty())?;
    let end = lines.iter().rposition(|line| !line.trim().is_empty())?;
    let quoted: Vec<String> = lines[start..=end].iter().map(|line| {
        if line.trim().is_empty() { ">".to_owned() } else { format!("> {line}") }
    }).collect();
    Some(quoted.join("\n"))
}

/// Append a quoted block at the end of the draft as its own undoable step, with one blank line
/// before it (none when the draft is empty) and one after, where the caret lands. Returns `false`
/// for a whitespace-only selection.
pub fn append_quote(s: &mut State, text: &str) -> bool {
    let Some(block) = quote_block(text) else { return false };
    let mut next = s.draft.text.clone();
    if !next.is_empty() {
        if !next.ends_with('\n') { next.push_str("\n\n"); }
        else if !next.ends_with("\n\n") { next.push('\n'); }
        else { while next.ends_with("\n\n\n") { next.pop(); } }
    }
    next.push_str(&block);
    next.push_str("\n\n");
    let end = next.len();
    s.draft.replace_text_recorded(&next);
    s.draft.set_caret(end);
    s.model.bump();
    true
}

fn normalise(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ")
        .chars().filter(|c| !c.is_control() || *c == '\n').collect()
}

pub fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() { out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char); } else { out.push('='); }
        }
    }
    out
}

fn image_name(n: usize) -> String { format!("Image {}", (b'A' + (n % 26) as u8) as char) }

/// Insert a marker at the caret with a space where it would touch existing text, and one after it
/// unless whitespace already follows. The trailing space separates the next typed text and image.
fn insert_marker(draft: &mut TextEdit, marker: &str) {
    let (start, end) = draft.range();
    let before = draft.text[..start].chars().next_back();
    let after = draft.text[end..].chars().next();
    let mut insertion = String::new();
    if before.is_some_and(|c| !c.is_whitespace()) { insertion.push(' '); }
    insertion.push_str(marker);
    if after.is_none_or(|c| !c.is_whitespace()) { insertion.push(' '); }
    draft.insert(&insertion);
}

/// A marker's range plus one adjacent space, preferring the following one, so removing it leaves
/// no double space.
fn marker_with_space(text: &str, start: usize, end: usize) -> (usize, usize) {
    if text[end..].starts_with(' ') {
        (start, end + 1)
    } else if start > 0 && text[..start].ends_with(' ') {
        (start - 1, end)
    } else {
        (start, end)
    }
}

/// Remove one marker and one space against it, so no double space is left where it sat.
fn remove_marker(text: &mut String, marker: &str) {
    let Some(at) = text.find(marker) else { return };
    let (start, end) = marker_with_space(text, at, at + marker.len());
    text.replace_range(start..end, "");
}

/// Drop an image's marker and rename the markers after it in order.
fn text_without_image(text: &str, old: &[String], at: usize) -> String {
    let mut text = text.to_owned();
    remove_marker(&mut text, &format!("[{}]", old[at]));
    for (n, name) in old.iter().enumerate().skip(at + 1) {
        text = text.replacen(&format!("[{name}]"), &format!("[{}]", image_name(n - 1)), 1);
    }
    text
}

fn add_image(s: &mut State, _name: String, mime: &str, bytes: &[u8]) {
    if commands::question_locked(s) {
        s.notice = Some("Images cannot be attached to a question answer. Your existing attachments will be restored afterward.".into());
        return;
    }
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES { s.notice = Some("Images must be at most 8 MiB".into()); return; }
    if s.images.len() >= 8 { s.notice = Some("At most eight images per message".into()); return; }
    let id = format!("img{}", s.images.len() + 1 + s.images.iter().map(|i| i.id.len()).sum::<usize>());
    let preview = s.image_cache.as_ref().map(|cache| cache.load(bytes));
    let name = image_name(s.images.len());
    insert_marker(&mut s.draft, &format!("[{name}]"));
    s.images.push(Image { id, name, data_url: format!("data:{mime};base64,{}", base64(bytes)), preview });
    #[cfg(target_arch = "wasm32")]
    {
        let image = s.images.last().unwrap();
        let (id, original, handle) = (image.id.clone(), image.data_url.clone(), s.handle.clone());
        use wasm_bindgen::JsCast;
        let decide = wasm_bindgen::closure::Closure::<dyn Fn(u32, u32, u32, bool, u32) -> wasm_bindgen::JsValue>::new(|w, h, bytes, alpha, encoded| {
            match image_target(w, h, bytes as usize, alpha, (encoded != 0).then_some(encoded as usize)) {
                Some((w, h, mime)) => {
                    let target = js_sys::Array::new();
                    target.push(&w.into()); target.push(&h.into()); target.push(&mime.into());
                    target.into()
                }
                None => wasm_bindgen::JsValue::NULL,
            }
        });
        let job = optimize_attachment(original.clone(), decide.as_ref().unchecked_ref());
        wasm_bindgen_futures::spawn_local(async move {
            let optimized = wasm_bindgen_futures::JsFuture::from(job).await.ok().and_then(|v| v.as_string());
            drop(decide);
            if let Some(optimized) = optimized {
                handle.update(move |s: &mut State, _| {
                    if let Some(image) = s.images.iter_mut().find(|i| i.id == id && i.data_url == original) { image.data_url = optimized; }
                });
            }
        });
    }
}

/// Remove an attachment and its `[Image X]` marker, then rename the rest in order and rewrite their
/// markers: Core labels images by attachment order, so a gap would make the draft's letters lie.
pub fn remove_image(s: &mut State, id: &str) {
    let Some(at) = s.images.iter().position(|i| i.id == id) else { return };
    let old: Vec<String> = s.images.iter().map(|i| i.name.clone()).collect();
    let text = text_without_image(&s.draft.text, &old, at);
    s.images.remove(at);
    for (n, image) in s.images.iter_mut().enumerate().skip(at) {
        image.name = image_name(n);
    }
    if text != s.draft.text { s.draft.replace_text(text); }
}

/// Drop images whose marker text an ordinary edit removed (selection delete, cut, typing over it,
/// undo), so a thumbnail never outlives the marker that refers to it.
pub fn reconcile_images(s: &mut State) {
    let missing: Vec<String> = s.images.iter()
        .filter(|i| !s.draft.text.contains(&format!("[{}]", i.name)))
        .map(|i| i.id.clone())
        .collect();
    for id in missing.iter().rev() { remove_image(s, id); }
}

/// The image marker a Backspace or Delete at a collapsed caret acts on, as `(start, end, id)`.
fn image_marker_key(s: &State, ev: &KeyEvent) -> Option<(usize, usize, String)> {
    let (anchor, focus) = s.draft.range();
    if anchor != focus { return None; }
    let forward = match ev.key {
        Key::Backspace => false,
        Key::Delete => true,
        _ => return None,
    };
    for image in &s.images {
        let marker = format!("[{}]", image.name);
        for (start, _) in s.draft.text.match_indices(&marker) {
            let end = start + marker.len();
            let hit = if forward {
                focus >= start && focus < end
            } else {
                focus > start && (focus <= end || (focus == end + 1 && s.draft.text[end..].starts_with(' ')))
            };
            if hit { return Some((start, end, image.id.clone())); }
        }
    }
    None
}

/// Backspace or Delete on an image marker removes it and its attachment as one unit.
pub fn image_delete_key(s: &mut State, ev: &KeyEvent) -> bool {
    if ev.mods.alt || ev.mods.ctrl || ev.mods.cmd { return false; }
    let Some((start, end, id)) = image_marker_key(s, ev) else { return false };
    let caret = marker_with_space(&s.draft.text, start, end).0;
    remove_image(s, &id);
    s.draft.set_caret(caret.min(s.draft.text.len()));
    true
}

/// A paste into the composer: an image becomes an attachment, a long text a marker.
pub fn on_paste(s: &mut State, c: &ClipboardContent, _tx: &mut Tx) -> bool {
    if s.voice.recording.is_some() || s.dictation_fx.listening { stop_dictation_for_typing(s); }
    if c.is_empty() {
        s.notice = Some("The clipboard is empty".into());
        return true;
    }
    if commands::question_locked(s) {
        if let Some(img) = c.image() {
            add_image(s, "pasted image.png".into(), "image/png", img.png());
            return true;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if !c.files().is_empty() { drop_files(s, c.files()); return true; }
        let text = normalise(c.text());
        if text.is_empty() { return false; }
        if text.chars().count() < COLLAPSE_CHARS {
            s.draft.insert(&text);
        } else if let Some(q) = commands::current_question(s) {
            let pastes = s.asks.question_pastes.entry(q.id).or_default();
            let base = paste_label(&text);
            let mut marker = base.clone();
            let mut n = 2;
            while pastes.iter().any(|p| p.marker == marker) || s.draft.text.contains(&marker) {
                marker = format!("{} #{n}]", &base[..base.len() - 1]);
                n += 1;
            }
            s.draft.insert(&marker);
            pastes.push(Paste { marker, text });
        }
        return true;
    }
    if let Some(img) = c.image() {
        add_image(s, "pasted image.png".into(), "image/png", img.png());
        return true;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if !c.files().is_empty() { drop_files(s, c.files()); return true; }
    let text = normalise(c.text());
    if text.chars().count() < COLLAPSE_CHARS { return false; }
    let (sel_start, sel_end) = s.draft.range();
    if sel_start == sel_end {
        let cursor = sel_start;
        let present = |p: &Paste| p.text == text && s.draft.text.contains(&p.marker);
        let at = s.pastes.iter().rposition(|p| present(p) && s.draft.text[..cursor].ends_with(&p.marker))
            .or_else(|| s.pastes.iter().position(present));
        if let Some(at) = at {
            let marker = s.pastes[at].marker.clone();
            let start = if s.draft.text[..cursor].ends_with(&marker) { cursor - marker.len() } else { s.draft.text.find(&marker).unwrap_or(0) };
            s.draft.set_selection(start, start + marker.len());
            s.draft.insert(&text);
            s.pastes.remove(at);
            return true;
        }
    }
    let base = paste_label(&text);
    let mut marker = base.clone();
    let mut n = 2;
    while s.pastes.iter().any(|p| p.marker == marker) || s.draft.text.contains(&marker) {
        marker = format!("{} #{n}]", &base[..base.len() - 1]);
        n += 1;
    }
    s.draft.insert(&marker);
    s.pastes.push(Paste { marker, text });
    true
}

/// Image files dropped on (or pasted into) the composer, native only: Core needs the bytes.
#[cfg(not(target_arch = "wasm32"))]
pub fn drop_files(s: &mut State, files: &[std::path::PathBuf]) {
    for f in files {
        let ext = f.extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase();
        let mime = match ext.as_str() { "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "gif" => "image/gif", "webp" => "image/webp", _ => {
            s.draft.insert(&format!("@{} ", f.display()));
            continue;
        } };
        match std::fs::read(f) {
            Ok(bytes) => add_image(s, f.file_name().map_or("image".into(), |n| n.to_string_lossy().into_owned()), mime, &bytes),
            Err(e) => s.notice = Some(format!("Could not read {}: {e}", f.display())),
        }
    }
}

/// Files dropped on the composer in the browser: a `FileHandle` reads asynchronously, so an image
/// attachment lands when its bytes arrive; other files insert `@name`.
#[cfg(target_arch = "wasm32")]
pub fn drop_handles(s: &mut State, files: &[rune::FileHandle]) {
    let image_mime = |ext: &str| match ext {
        "png" => Some("image/png"), "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"), "webp" => Some("image/webp"), _ => None,
    };
    for f in files {
        let name = f.name().to_owned();
        let ext = f.extension().unwrap_or_default().to_ascii_lowercase();
        let Some(mime) = image_mime(&ext) else {
            s.draft.insert(&format!("@{name} "));
            continue;
        };
        let handle = f.clone();
        let h = s.handle.clone();
        let mime = mime.to_owned();
        wasm_bindgen_futures::spawn_local(async move {
            match handle.read().await {
                Ok(bytes) => h.update(move |s: &mut State, _| add_image(s, name, &mime, &bytes)),
                Err(e) => h.update(move |s: &mut State, _| s.notice = Some(format!("Could not read {name}: {e}"))),
            }
        });
    }
}

/// Whether the composer has text, attachments, or a dictation awaiting its final transcript.
pub fn has_send_content(s: &State) -> bool {
    !s.draft.text.trim().is_empty() || !s.images.is_empty() || dictation_pending(s) || dictation_listening(s)
}

/// Whether the composer can send right now (connected to Core and not already sending).
pub fn can_send(s: &State) -> bool {
    if commands::question_locked(s) {
        return s.is_live() && (dictation_pending(s) || crate::ask::composer_ready(s))
            && !s.sending && s.send_after_dictation.is_none()
            && commands::current_question(s).is_some_and(|q| !s.answering.contains(&q.id));
    }
    s.is_live() && has_send_content(s) && !s.sending && s.send_after_dictation.is_none() && !commands::question_locked(s)
}

/// Composer placeholder text, reflecting Core connection status before session state.
pub fn placeholder(s: &State, has_session: bool, busy: bool) -> String {
    if let Some((_, msg)) = s.connection_status() {
        return msg.to_owned();
    }
    if commands::question_locked(s) { return "Add more details here".to_owned(); }
    if !has_session { return "Message to start a new session".to_owned(); }
    if let Some(name) = s.model.selected().and_then(|id| s.model.sessions.get(id))
        .and_then(|ses| s.model.general_agent_title(ses))
    {
        return format!("Message {name}");
    }
    if busy { "Type a message… Enter steer · Tab queue · Alt+Enter interrupt".to_owned() }
    else { "Type a message…".to_owned() }
}

/// A Manager session takes plain prompts only.
pub const MANAGER_NO_STEER: &str = "Steer and queue are not available for Manager sessions";
/// Shown in place of the composer for an archived Manager session.
pub const ARCHIVED_MANAGER_NOTE: &str = "Archived Manager session";
/// Shown in place of the composer for a WhatsApp channel chat.
pub const WHATSAPP_CHAT_NOTE: &str = "This chat happens in WhatsApp. Nexus answers there.";

/// Send the draft. `mode`: `send` (a steer while busy), `queue`, or `interrupt`.
pub fn send(s: &mut State, mode: &str, tx: &mut Tx) {
    send_with_resume(s, mode, None, tx);
}

pub fn resume_send(s: &mut State, id: &str, mode: &str, tx: &mut Tx) {
    // The confirmation belongs to the session whose draft opened it.
    if s.model.selected() == Some(id) { send_with_resume(s, mode, Some(id), tx); }
}

fn send_with_resume(s: &mut State, mode: &str, confirmed: Option<&str>, tx: &mut Tx) {
    if s.editing.is_some() { submit_edit(s); return; }
    #[cfg(not(target_arch = "wasm32"))]
    crate::presence::active(s);
    if let Some(id) = s.model.selected().filter(|id| s.model.is_manager(id)).map(str::to_owned) {
        if s.model.sessions.get(&id).is_some_and(|x| x.archived) { return; }
        if mode != "send" || s.model.busy(&id) {
            s.alerts.toast(crate::alerts::Level::Info, MANAGER_NO_STEER, crate::fmt::now());
            return;
        }
    }
    if !s.is_live() {
        s.notice = Some(s.connection_status().map_or("Core is not connected: the view is read-only.", |(_, msg)| msg).into());
        return;
    }
    // Dictation's final transcript commits into the active draft before either a prompt or an answer.
    if dictation_pending(s) {
        if s.send_after_dictation.is_some() { return; }
        s.send_after_dictation = Some(mode.to_owned());
        if s.voice.recording.is_some() { dictation_stopped(s); }
        if !dictation_pending(s) {
            if let Some(mode) = s.send_after_dictation.take() { send(s, &mode, tx); }
        }
        return;
    }
    if commands::question_locked(s) {
        if mode == "send" && crate::ask::composer_send(s, tx) { return; }
        s.notice = Some("Answer the question above".into());
        return;
    }
    // A marker edited away must not leave an attachment that was never in the draft.
    reconcile_images(s);
    let raw = s.draft.text.trim().to_owned();
    if raw.is_empty() && s.images.is_empty() || s.sending { return; }
    if s.is_phone() { crate::phone_device::impact(crate::phone_device::Impact::Medium); }
    if raw.starts_with('/') && s.images.is_empty() && run_slash(s, &raw, tx) { return; }
    // On a phone with an approval waiting, the composer's text is "what to do instead": sending denies with it.
    if s.is_phone() && !raw.is_empty() && s.images.is_empty() && crate::phone::deny_with_note(s, &raw) { s.draft.clear(); return; }
    if crate::schedule::mode(s) { crate::schedule::submit(s); return; }
    if s.model.selected().is_none() {
        if let Some(p) = s.project.clone() {
            if s.draft_choice.model.is_empty() { s.notice = Some("Pick a model first".into()); crate::pickers::open(s, crate::pickers::Kind::Model, tx); return; }
            app::new_session(s, p, Some(raw));
        }
        return;
    }
    let id = s.model.selected().unwrap_or_default().to_owned();
    let root = s.model.root_of(&id);
    let archived = [&*id, root].iter().any(|id| s.model.sessions.get(*id).is_some_and(|session| session.archived));
    if archived && confirmed != Some(id.as_str()) {
        commands::ask_resume(s, commands::ConfirmRun::ResumePrompt(id, mode.to_owned()), tx);
        return;
    }
    let unarchive = archived.then(|| root.to_owned());
    // A prompt sent while the timeline is following (or within END_SLOP of the end) is pinned to
    // the top once it is sent; a reader who scrolled up keeps their place.
    let near_bottom = s.anchor_prompt_on && {
        let following = s.timeline_scrolls.borrow().sessions.get(&id).is_none_or(|p| p.follow);
        let gap = s.rail.get("timeline").map_or(0.0, |m| {
            crate::scroll_follow::timeline_end_gap(m.content_h, m.offset(), m.view_h, m.first_spacer)
        });
        following || gap <= crate::scroll_follow::END_SLOP
    };
    s.first_prompt_sessions.remove(&id);
    s.prompt_anchors.remove(&id);
    if let Some(m) = s.rail.get_mut("timeline") {
        if m.first_hold.as_ref().is_some_and(|(sid, _)| sid == &id) { m.first_hold = None; }
        if m.first_animation.as_ref().is_some_and(|(sid, _)| sid == &id) {
            m.first_animation = None;
            m.first_motion = None;
        }
    }
    let busy = s.model.busy(&id);
    let mode = match mode { "send" if busy => "steer", "queue" | "interrupt" if !busy => "send", m => m }.to_owned();
    // A send that starts a turn gets the same pending row as /continue, until Core's events show it.
    if mode == "send" && !busy {
        s.pending_failed.remove(&id);
        s.pending.insert(id.clone(), crate::alerts::PendingTurn {
            started: tx.clock(), queued: false, accepted: false, busy_seen: false,
        });
        s.model.bump();
    }
    let pastes: Vec<Value> = s.pastes.iter().filter(|p| raw.contains(&p.marker)).map(|p| json!({"marker": p.marker, "text": p.text})).collect();
    let images: Vec<Value> = s.images.iter().map(|i| json!({"id": i.id, "name": i.name, "data_url": i.data_url})).collect();
    // The local row shows immediately; Core's own event replaces it (or the failure removes it).
    let kept: Vec<Paste> = s.pastes.iter().filter(|p| raw.contains(&p.marker)).cloned().collect();
    let row_images = s.images.clone();
    let pending_key = push_pending(s, &id, &mode, &raw, &kept, &row_images);
    if near_bottom {
        s.prompt_anchors.insert(id.clone(), crate::app::PromptAnchor::new(pending_key.clone()));
        s.first_prompt_sessions.insert(id.clone());
        s.first_prompt_animated.remove(&id);
    }
    let (draft, kept_pastes, kept_images) = (s.draft.text.clone(), std::mem::take(&mut s.pastes), std::mem::take(&mut s.images));
    s.sending = true;
    s.notice = None;
    s.draft.clear();
    s.recall = None;
    s.pending_sel = None;
    s.mention = None;
    tx.scroll_to_bottom("timeline");
    let body = json!({"text": raw, "images": images, "pastes": pastes, "mode": mode});
    #[cfg(target_arch = "wasm32")]
    if !kept_images.is_empty() {
        let urls = js_sys::Array::new();
        for image in &kept_images { urls.push(&image.data_url.as_str().into()); }
        let waiting = await_attachments(&urls);
        let handle = s.handle.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let result = wasm_bindgen_futures::JsFuture::from(waiting).await.ok().map(|v| js_sys::Array::from(&v));
            let mut body = body;
            if let (Some(urls), Some(images)) = (result, body["images"].as_array_mut()) {
                for (image, url) in images.iter_mut().zip(urls.iter()) {
                    if let Some(url) = url.as_string() { image["data_url"] = Value::String(url); }
                }
            }
            handle.update(move |s: &mut State, _| post_prompt(s, id, unarchive, body, draft, kept_pastes, kept_images, pending_key));
        });
        return;
    }
    post_prompt(s, id, unarchive, body, draft, kept_pastes, kept_images, pending_key);
}

/// No answer from Core (or only a proxy's): the request may or may not have been accepted.
pub(crate) fn outcome_unknown(e: &net::ApiError) -> bool { matches!(e.status, None | Some(502..=504)) }

const HELD: &str = "held:";

/// Bring back what was held aside while a queued input of its session was being edited.
fn release_held(s: &mut State) {
    let ended: Vec<String> = s.drafts.keys().filter_map(|k| k.strip_prefix(HELD))
        .filter(|id| s.editing.as_ref().is_none_or(|e| e.session != *id)).map(str::to_owned).collect();
    for id in ended {
        let key = format!("{HELD}{id}");
        let text = s.drafts.remove(&key).unwrap_or_default().text.clone();
        let (pastes, images) = s.draft_attach.remove(&key).unwrap_or_default();
        return_to_draft(s, &id, text, pastes, images);
    }
}

/// Give text and attachments back to the ordinary draft of `id`: its composer, the draft a question
/// has parked, or its saved draft when another session is in view. While a queued input of `id` is
/// being edited they are held aside, so saving or cancelling the edit cannot take them. Anything typed there since stays first; markers that would clash are renamed.
pub(crate) fn return_to_draft(s: &mut State, id: &str, mut text: String, mut pastes: Vec<Paste>, mut images: Vec<Image>) {
    let id = &if s.editing.as_ref().is_some_and(|e| e.session == id) { format!("{HELD}{id}") } else { id.to_owned() };
    let visible = s.model.selected() == Some(id.as_str());
    let parked = if visible { s.asks.normal_draft.take() } else { None };
    let asking = parked.is_some();
    let (mut draft, mut held_pastes, mut held_images) = if let Some(n) = parked {
        (n.draft, n.pastes, n.images)
    } else if visible {
        (std::mem::take(&mut s.draft), std::mem::take(&mut s.pastes), std::mem::take(&mut s.images))
    } else {
        let (p, i) = s.draft_attach.remove(id).unwrap_or_default();
        (s.drafts.remove(id).unwrap_or_default(), p, i)
    };
    for paste in &mut pastes {
        let base = paste.marker.clone();
        let mut n = 2;
        let mut marker = base.clone();
        while held_pastes.iter().any(|p| p.marker == marker) {
            marker = format!("{} #{n}]", &base[..base.len() - 1]);
            n += 1;
        }
        text = text.replace(&base, &marker);
        paste.marker = marker;
    }
    // Last first: a new name is never earlier than the old one, so no marker is renamed twice.
    for (n, image) in images.iter_mut().enumerate().rev() {
        let name = image_name(held_images.len() + n);
        text = text.replacen(&format!("[{}]", image.name), &format!("[{name}]"), 1);
        image.name = name;
        while held_images.iter().any(|h| h.id == image.id) { image.id.push('r'); }
    }
    if draft.text.is_empty() {
        draft = TextEdit::new(text);
    } else if !text.is_empty() {
        draft.replace_text(format!("{}\n\n{text}", draft.text));
    }
    held_pastes.append(&mut pastes);
    held_images.append(&mut images);
    if asking {
        s.asks.normal_draft = Some(crate::ask::NormalComposer { draft, pastes: held_pastes, images: held_images });
    } else if visible {
        (s.draft, s.pastes, s.images) = (draft, held_pastes, held_images);
    } else {
        s.drafts.insert(id.to_owned(), draft);
        if !held_pastes.is_empty() || !held_images.is_empty() { s.draft_attach.insert(id.to_owned(), (held_pastes, held_images)); }
    }
    s.model.bump();
}

/// The POST failed: drop the local row, say why, and give the draft and attachments back.
fn restore_failed_send(s: &mut State, id: &str, pending_key: &str, draft: String, kept_pastes: Vec<Paste>, kept_images: Vec<Image>, error: &str) {
    remove_pending_key(s, pending_key);
    s.pending.remove(id);
    s.first_prompt_sessions.remove(id);
    s.prompt_anchors.remove(id);
    if let Some(m) = s.rail.get_mut("timeline") {
        if m.first_hold.as_ref().is_some_and(|(sid, _)| sid == id) { m.first_hold = None; }
        if m.first_animation.as_ref().is_some_and(|(sid, _)| sid == id) {
            m.first_animation = None;
            m.first_motion = None;
        }
    }
    s.notice = Some(if error.starts_with("Not sent:") || error.starts_with("Delivery unknown:") { error.to_owned() } else { format!("Not sent: {error}") });
    return_to_draft(s, id, draft, kept_pastes, kept_images);
}

fn post_prompt(s: &mut State, id: String, unarchive: Option<String>, body: Value, draft: String, kept_pastes: Vec<Paste>, kept_images: Vec<Image>, pending_key: String) {
    if let Some(root) = unarchive {
        net::send(&s.handle, "POST", format!("/api/session/{root}/unarchive"), Some(json!({})), move |s: &mut State, r, _| match r {
            Ok(_) => post_prompt(s, id, None, body, draft, kept_pastes, kept_images, pending_key),
            Err(e) => {
                s.sending = false;
                restore_failed_send(s, &id, &pending_key, draft, kept_pastes, kept_images, &format!("Could not resume archived session: {e}"));
            }
        });
        return;
    }
    net::send_detailed(&s.handle, "POST", format!("/api/session/{id}/prompt"), Some(body), move |s: &mut State, r, _| {
        s.sending = false;
        match r {
            Ok(v) => accept_prompt(s, &id, &pending_key, &v),
            Err(e) => {
                let why = if outcome_unknown(&e) {
                    format!("Delivery unknown: the message may have been sent. Check the timeline before sending again. ({})", e.message)
                } else {
                    e.message
                };
                restore_failed_send(s, &id, &pending_key, draft, kept_pastes, kept_images, &why);
            }
        }
    });
}

/// Recorded audio or a final transcript still on its way into the draft.
pub(crate) fn dictation_pending(s: &State) -> bool {
    s.voice.recording.is_some() || s.voice.busy || s.dictation_fx.pending_final.is_some() || s.dictation_fx.pacer.in_flight()
}

fn any_overlay(s: &State) -> bool {
    s.palette.is_some() || s.switcher.is_some() || s.picker.is_some() || s.rename.is_some()
        || s.confirm.is_some() || s.usage_open || s.needs.is_some() || s.notifications_open || s.history_search.is_some()
        || s.worktree_info.is_some()
}

fn draft_empty(s: &State) -> bool { s.draft.text.is_empty() && s.images.is_empty() }

/// ↑/↓ inside the pending stack: `None` leaves it; a step wraps to the last row from no selection.
pub fn pending_step(items: &[Input], selected: Option<&str>, step: isize) -> Option<String> {
    if items.is_empty() { return None; }
    let at = selected.and_then(|id| items.iter().position(|i| i.id == id)).map_or(
        if step < 0 { items.len() as isize } else { -1 }, |i| i as isize);
    let next = (at + step).clamp(0, items.len() as isize - 1) as usize;
    Some(items[next].id.clone())
}

/// ↑ recall and ↓ return toward the draft. The entries are newest first; editing a recalled prompt
/// starts a new recall at the newest entry, and ↓ past the newest restores the original draft.
pub fn recall_step(entries: &[String], current: &str, recall: &mut Option<Recall>, up: bool) -> Option<String> {
    if entries.is_empty() { return None; }
    if up {
        let (at, scratch) = match recall.as_ref() {
            Some(r) if entries.get(r.at).is_some_and(|e| e == current) => (r.at.saturating_add(1).min(entries.len() - 1), r.scratch.clone()),
            _ => (0, current.to_owned()),
        };
        *recall = Some(Recall { at, scratch });
        return Some(entries[at].clone());
    }
    let r = recall.as_ref()?;
    if !entries.get(r.at).is_some_and(|e| e == current) { *recall = None; return None; }
    let scratch = r.scratch.clone();
    if r.at == 0 { *recall = None; Some(scratch) }
    else {
        let at = r.at - 1;
        *recall = Some(Recall { at, scratch });
        Some(entries[at].clone())
    }
}

/// The composer's own keys, before its text area: Enter sends or steers, Tab queues and Alt+Enter
/// interrupts while busy, Shift+Tab cycles the agent; ↑/↓ and Enter drive an open completion list,
/// the pending stack or prompt history.
pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if crate::ask::composer_key(s, ev, tx) { return true; }
    if typing_starts_dictation(s, ev) { stop_dictation_for_typing(s); }
    let slash = slash_items(s);
    let slash_accept = !slash.is_empty() && matches!(ev.key, Key::Tab | Key::Enter)
        && !ev.mods.shift && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.cmd;
    if ev.key == Key::Up && ev.mods.alt && !ev.mods.shift && !ev.mods.ctrl && !ev.mods.cmd && crate::schedule::mode(s) {
        tx.focus("schedule-project", true);
        return true;
    }
    let mention_accept_key = matches!(ev.key, Key::Tab | Key::Enter) && !ev.mods.shift
        && s.mention.as_ref().is_some_and(|m| !m.rows.is_empty());
    if !slash_accept && !mention_accept_key && commands::dispatch_context_key(s, "composer", ev, tx) { return true; }
    if (commands::chord_matches("ctrl+u", ev) || commands::chord_matches("ctrl+t", ev)) && commands::dispatch_key(s, ev, tx) { return true; }
    if image_delete_key(s, ev) { return true; }
    if ev.key == Key::Left && !ev.mods.alt && !ev.mods.shift && !ev.mods.ctrl && !ev.mods.cmd
        && draft_empty(s) && !any_overlay(s) && s.centre == crate::app::Centre::Session
        && s.turn_picker.is_none() && s.inspector.is_none() && s.projects_overview.is_none()
        && !s.resources.open && s.row_menu.is_none() && !s.onboarding.open && s.image_edit.is_none()
        && s.btw.is_none() && !s.automations.open && !s.scheduled.open && !s.recorder.open
        && s.context_detail.is_none() && s.text_detail.is_none() && s.subagent_done.is_none()
        && s.manager_ui.context.is_none() && s.model.selected().is_some() {
        commands::run(s, "sidebar.step_back", tx);
        return true;
    }
    if commands::chord_matches("ctrl+r", ev) { open_history(s, tx); return true; }
    let busy = s.model.selected().is_some_and(|id| s.model.busy(id));
    if mention_key(s, ev) { return true; }
    if !slash.is_empty() {
        match ev.key {
            Key::Down => { s.slash_idx = (s.slash_idx + 1).min(slash.len() - 1); return true; }
            Key::Up => { s.slash_idx = s.slash_idx.saturating_sub(1); return true; }
            Key::Tab | Key::Enter if slash_accept => {
                let (name, id, _) = slash[s.slash_idx.min(slash.len() - 1)].clone();
                let text = format!("/{name} ");
                let end = text.len();
                s.draft.replace_text(text);
                s.draft.set_caret(end);
                // Enter runs a command that needs no input; Tab, and commands like /learn, only complete.
                if ev.key == Key::Enter && !slash_needs_input(id) { send(s, "send", tx); }
                return true;
            }
            _ => {}
        }
    }
    // An empty draft's ↑ selects the newest pending input; the stack's own row keys act on it.
    let pending: Vec<Input> = s.model.selected()
        .and_then(|id| s.inputs.by_session.get(id))
        .map(|(v, _)| v.clone()).unwrap_or_default();
    if pending.is_empty() || !draft_empty(s) || any_overlay(s) {
        s.pending_sel = None;
    } else if s.pending_sel.as_ref().is_some_and(|id| !pending.iter().any(|i| &i.id == id)) {
        s.pending_sel = None;
    } else if s.pending_sel.is_none() {
        if ev.key == Key::Up && !ev.mods.alt && !ev.mods.shift && !ev.mods.ctrl && !ev.mods.cmd {
            select_pending(s, tx, pending.last().map(|i| i.id.clone()));
            return true;
        }
    } else {
        let sel = s.pending_sel.clone();
        let at = sel.as_ref().and_then(|id| pending.iter().position(|i| &i.id == id));
        let current = at.and_then(|i| pending.get(i)).map(|i| i.id.clone());
        match &ev.key {
            Key::Up if ev.mods.shift => { if let Some(id) = current { input_action(s, &id, "up"); } return true; }
            Key::Down if ev.mods.shift => { if let Some(id) = current { input_action(s, &id, "down"); } return true; }
            Key::Up => { select_pending(s, tx, pending_step(&pending, sel.as_deref(), -1)); return true; }
            Key::Down => { select_pending(s, tx, pending_step(&pending, sel.as_deref(), 1)); return true; }
            Key::Escape => { s.pending_sel = None; return true; }
            Key::Enter => { s.pending_sel = None; if let Some(id) = current { input_action(s, &id, "edit"); } return true; }
            Key::Backspace => { s.pending_sel = None; if let Some(id) = current { input_action(s, &id, "remove"); } return true; }
            Key::Text(t) if t == "s" && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.cmd => {
                if let Some(id) = current { input_action(s, &id, "steer"); } return true;
            }
            Key::Text(t) if t == "n" && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.cmd => {
                input_action(s, "", "next"); return true;
            }
            _ => {}
        }
    }
    // ↑ on the first line recalls this project's prompts; ↓ on the last line returns to the draft.
    if !ev.mods.alt && !ev.mods.shift && !ev.mods.ctrl && !ev.mods.cmd && s.draft.anchor == s.draft.focus {
        let line = tx.input_visual_line("input");
        let up = ev.key == Key::Up && line.is_some_and(|(row, _)| row == 0);
        let down = ev.key == Key::Down && s.recall.is_some() && line.is_some_and(|(row, total)| row + 1 >= total);
        if up || down {
            if let Some(text) = recall_step(&s.history.entries, &s.draft.text, &mut s.recall, up) {
                s.draft.replace_text(text);
                return true;
            }
        }
    }
    if (ev.mods.cmd || ev.mods.ctrl || ev.mods.alt) && commands::dispatch_waiting_key(s, ev, tx) { return true; }
    match ev.key {
        Key::Escape if crate::schedule::mode(s) => { crate::schedule::leave(s); true }
        Key::Escape if s.editing.is_some() && !any_overlay(s) && s.mention.is_none() => { cancel_edit(s); true }
        Key::Escape => app::on_key(s, ev, tx),
        Key::Enter if ev.mods.alt => { send(s, "interrupt", tx); true }
        Key::Enter if !ev.mods.shift => { send(s, "send", tx); true }
        Key::Tab if ev.mods.shift => { crate::pickers::cycle_agent(s); true }
        Key::Tab if busy && !s.draft.text.trim().is_empty() => { send(s, "queue", tx); true }
        _ => false,
    }
}

// ------------------------------------------------------------------------------------- mentions

/// The `@` token the caret sits in: its byte start and the query after `@`.
pub fn mention_token(text: &str, caret: usize) -> Option<(usize, String)> {
    if text.starts_with('!') { return None; }
    let caret = caret.min(text.len());
    if !text.is_char_boundary(caret) { return None; }
    let before = &text[..caret];
    let start = before.rfind(char::is_whitespace).map_or(0, |i| i + 1);
    let token = &before[start..];
    let query = token.strip_prefix('@')?;
    if query.contains(char::is_whitespace) { return None; }
    Some((start, query.to_owned()))
}

fn menu_token(s: &str) -> &str { s.split(char::is_whitespace).last().unwrap_or("") }

fn distance(a: &str, b: &str) -> usize {
    let left: Vec<char> = a.chars().collect();
    let right: Vec<char> = b.chars().collect();
    let mut rows = vec![vec![0usize; right.len() + 1]; left.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() { row[0] = i; }
    for j in 0..=right.len() { rows[0][j] = j; }
    for i in 1..=left.len() {
        for j in 1..=right.len() {
            let mut cost = (rows[i - 1][j] + 1).min(rows[i][j - 1] + 1)
                .min(rows[i - 1][j - 1] + usize::from(left[i - 1] != right[j - 1]));
            if i > 1 && j > 1 && left[i - 1] == right[j - 2] && left[i - 2] == right[j - 1] {
                cost = cost.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = cost;
        }
    }
    rows[left.len()][right.len()]
}

fn tier(query: &str, path: &str) -> u8 {
    let needle = query.to_lowercase();
    let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_lowercase();
    if name.starts_with(&needle) { return 0; }
    let wanted: Vec<char> = needle.chars().collect();
    let mut at = 0;
    for c in name.chars() {
        if at < wanted.len() && c == wanted[at] { at += 1; }
    }
    if name.contains(&needle) || at == wanted.len() { return 1; }
    let count = wanted.len();
    let tolerance = if count < 5 { 1 } else { 2 };
    let prefix: String = name.chars().take(count + 1).collect();
    if count > 0 && (distance(&needle, &prefix) <= tolerance || distance(&needle, &name) <= tolerance) { return 2; }
    3
}

/// NSH's `fileMenu`: the Core hits first, then the pool's rest by match tier, at most ten.
pub fn file_menu(query: &str, hits: &[String], pool: Option<&[String]>) -> Vec<String> {
    const LIMIT: usize = 10;
    if pool.is_none() || hits.len() >= LIMIT {
        return hits.iter().take(LIMIT).cloned().collect();
    }
    let mut rest: Vec<(u8, usize, &String)> = pool.into_iter().flatten().enumerate()
        .filter(|(_, p)| !hits.contains(p))
        .map(|(i, p)| (tier(query, p), i, p)).collect();
    rest.sort_by_key(|(t, i, _)| (*t, *i));
    let mut out: Vec<String> = hits.iter().take(LIMIT).cloned().collect();
    out.extend(rest.into_iter().map(|(_, _, p)| p.clone()));
    out.truncate(LIMIT);
    out
}

/// NSH's `fileCandidates`: the newest cached answer for this word, widened to the token.
fn file_candidates(cache: &[(String, Vec<String>)], prefix: &str) -> Option<Vec<String>> {
    const LIMIT: usize = 10;
    let token = menu_token(prefix);
    let context = &prefix[..prefix.len() - token.len()];
    let entry = cache.iter().rev().filter(|(p, _)| {
        let old = menu_token(p);
        &p[..p.len() - old.len()] == context && token.starts_with(old)
    }).max_by_key(|(p, _)| menu_token(p).len())?;
    if entry.0 == prefix { return Some(entry.1.clone()); }
    let query = token.trim_start_matches('@').to_lowercase();
    let paths: Vec<String> = entry.1.iter()
        .filter(|p| !(p.ends_with('/') && p.to_lowercase() == query)).cloned().collect();
    let (start, rest): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| p.to_lowercase().starts_with(&query));
    Some(start.into_iter().chain(rest).take(LIMIT).collect())
}

fn recompute_mention(s: &mut State) {
    let Some(m) = s.mention.as_mut() else { return };
    let hits = file_candidates(&m.cache, &m.prefix).unwrap_or_default();
    m.rows = file_menu(&m.query, &hits, m.pool.as_deref());
    m.idx = if m.rows.is_empty() { 0 } else { m.idx.min(m.rows.len() - 1) };
}

fn mention_ask(s: &mut State, query: &str, limit: u32, prefix: Option<String>) {
    let Some(project) = s.project.clone() else { return };
    let Some(m) = s.mention.as_ref() else { return };
    let (scope, sid) = (m.scope.clone(), s.model.selected().map(str::to_owned));
    let key = prefix.clone().unwrap_or_default();
    if let Some(m) = s.mention.as_mut() { if !m.asking.insert(key.clone()) { return; } }
    let mut path = format!("/api/project/{}/files/search?q={}&limit={limit}&directories=1",
        crate::panes::encode(&project), crate::panes::encode(query));
    if let Some(sid) = sid { path.push_str(&format!("&session={}", crate::panes::encode(&sid))); }
    net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
        let Some(m) = s.mention.as_mut().filter(|m| m.scope == scope) else { return };
        m.asking.remove(&key);
        if let Ok(v) = r {
            let paths: Vec<String> = v["paths"].as_array().into_iter().flatten()
                .filter_map(Value::as_str).map(str::to_owned).collect();
            match &prefix {
                Some(p) => {
                    m.cache.retain(|(k, _)| k != p);
                    m.cache.push((p.clone(), paths));
                    if m.cache.len() > 64 { m.cache.remove(0); }
                }
                None => m.pool = Some(paths),
            }
        }
        recompute_mention(s);
    });
}

/// Called every frame: keep the `@` completion in step with the draft and the caret.
pub fn refresh_mention(s: &mut State) {
    if s.is_phone() || any_overlay(s) || !s.draft.focused || s.draft.anchor != s.draft.focus {
        s.mention = None;
        return;
    }
    let Some((start, query)) = mention_token(&s.draft.text, s.draft.focus) else {
        s.mention = None;
        return;
    };
    let token = s.draft.text[start..s.draft.focus].to_owned();
    if s.mention_dismissed.as_deref() == Some(token.as_str()) { return; }
    s.mention_dismissed = None;
    let Some(project) = s.project.clone() else { s.mention = None; return };
    let sid = s.model.selected().unwrap_or_default().to_owned();
    let scope = format!("{project}|{sid}");
    let prefix = s.draft.text[..s.draft.focus].to_owned();
    let dir = query.rfind('/').map(|i| query[..=i].to_owned()).unwrap_or_default();
    let mut m = s.mention.take().filter(|m| m.scope == scope)
        .unwrap_or_else(|| Mention { scope, ..Mention::default() });
    m.start = start;
    m.token = token;
    m.prefix = prefix.clone();
    m.dir = dir;
    m.query = query;
    let need_pool = m.pool.is_none() && !m.asking.contains("");
    let need_query = !m.cache.iter().any(|(p, _)| p == &m.prefix) && !m.asking.contains(&m.prefix);
    let ask_query = m.query.clone();
    s.mention = Some(m);
    recompute_mention(s);
    if need_pool { mention_ask(s, "", 100, None); }
    if need_query { mention_ask(s, &ask_query, 30, Some(prefix)); }
}

fn mention_accept(s: &mut State, row: String) {
    let Some(m) = s.mention.take() else { return };
    let accept = if row.ends_with('/') { format!("@{row}") } else { format!("@{row} ") };
    let start = m.start;
    let end = start + m.token.len();
    let next = (end <= s.draft.text.len() && s.draft.text.get(start..end) == Some(m.token.as_str()))
        .then(|| format!("{}{}{}", &s.draft.text[..start], accept, &s.draft.text[end..]));
    if let Some(next) = next {
        s.draft.replace_text(next);
        s.draft.set_caret(start + accept.len());
    }
    s.mention_dismissed = None;
}

fn mention_key(s: &mut State, ev: &KeyEvent) -> bool {
    let Some(m) = s.mention.as_ref() else { return false };
    let n = m.rows.len();
    match &ev.key {
        Key::Down if n > 0 => { if let Some(m) = s.mention.as_mut() { m.idx = (m.idx + 1).min(n - 1); } true }
        Key::Up if n > 0 => { if let Some(m) = s.mention.as_mut() { m.idx = m.idx.saturating_sub(1); } true }
        Key::Tab | Key::Enter if n > 0 && !ev.mods.shift => {
            let row = s.mention.as_ref().and_then(|m| m.rows.get(m.idx.min(n - 1)).cloned());
            if let Some(row) = row { mention_accept(s, row); }
            true
        }
        Key::Escape => {
            if let Some(m) = s.mention.take() { s.mention_dismissed = Some(m.token); }
            true
        }
        _ => false,
    }
}

pub fn mention_view(s: &State, t: &Tokens) -> Option<El> {
    let m = s.mention.as_ref()?;
    // Mount the menu only once it has rows: the header alone is not a suggestion list.
    if m.rows.is_empty() { return None; }
    let idx = m.idx.min(m.rows.len().saturating_sub(1));
    let first = idx.saturating_sub(7);
    let mut list = col().key("mention").w_full().py(4.0).px(4.0).radius(4.0).fill(t.raised)
        .border(1.0, t.border).max_h(280.0).scroll(ScrollSpec::default());
    let dir = if m.dir.is_empty() { "./".to_owned() } else { m.dir.clone() };
    list = list.child(row().key("mention-head").w_full().h(24.0).px(8.0).gap(8.0).center_y()
        .child(text("Files").font(BASE).color(t.text))
        .child(text(dir).font(MONO).color(t.muted).truncate().shrink().min_w(0.0))
        .child(el().grow(1.0))
        .child(text(format!("{} {}", m.rows.len(), if m.rows.len() == 1 { "match" } else { "matches" })).font(META).color(t.muted)));
    for (i, path) in m.rows.iter().enumerate().skip(first).take(8) {
        let is_dir = path.ends_with('/');
        let trimmed = path.trim_end_matches('/');
        let (name, dir) = trimmed.rsplit_once('/').map_or((trimmed, ""), |(d, n)| (n, d));
        let shown = if is_dir { format!("{name}/") } else { name.to_owned() };
        let row_path = path.clone();
        let line = row().key(format!("mention-{path}")).w_full().h(if s.is_phone() { 44.0 } else { 28.0 })
            .px(10.0).gap(10.0).center_y().radius(3.0).role("button").label(format!("Mention {path}"))
            .child(icon(if is_dir { &ic::FILES } else { &ic::READ }, 14.0).color(t.secondary))
            .child(text(shown).font(BASE).color(t.text).shrink().min_w(0.0))
            .child(text(if dir.is_empty() { "./".to_owned() } else { format!("{dir}/") })
                .font(MONO).color(t.muted).truncate().shrink().min_w(0.0))
            .child(el().grow(1.0))
            .child(text(if is_dir { "directory" } else { "file" }).font(META).color(t.muted))
            .on_press(move |s: &mut State| mention_accept(s, row_path.clone()));
        list = list.child(if i == idx { line.fill(t.row_selected) } else { line.hover_fill(t.hover) });
    }
    Some(list)
}

// -------------------------------------------------------------------------------------- history

/// Read this project's prompt history once whenever the project changes.
pub fn load_history(s: &mut State) {
    let Some(project) = s.project.clone() else { s.history = History::default(); return };
    if s.history.project.as_deref() == Some(project.as_str()) && s.history.requested { return; }
    s.history = History { project: Some(project.clone()), entries: Vec::new(), requested: true };
    net::send(&s.handle, "GET", format!("/api/project/{}/prompts?limit=200", crate::panes::encode(&project)), None,
        move |s: &mut State, r, _| {
            if s.history.project.as_deref() != Some(project.as_str()) { return; }
            if let Ok(v) = r {
                s.history.entries = v["prompts"].as_array().into_iter().flatten().filter_map(|p| {
                    let text = p.get("text").and_then(Value::as_str).unwrap_or_default();
                    let images = p.get("image_count").and_then(Value::as_u64).unwrap_or(0);
                    let entry = if images > 0 {
                        format!("{text}{}[{images} image{}]", if text.is_empty() { "" } else { "\n" }, if images == 1 { "" } else { "s" })
                    } else { text.to_owned() };
                    (!entry.is_empty()).then_some(entry)
                }).collect();
            }
        });
}

pub fn open_history(s: &mut State, tx: &mut Tx) {
    if s.history.project != s.project {
        s.history = History::default();
        load_history(s);
    }
    s.history_search = Some(HistorySearch { query: TextEdit::new(""), idx: 0 });
    tx.focus("history-input", false);
}

/// This project's earlier prompts, each once, matching the query in order.
pub fn history_rows(entries: &[String], query: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    entries.iter()
        .filter(|t| !t.trim().is_empty() && seen.insert((*t).clone()) && crate::panes::fuzzy(query, t))
        .cloned().collect()
}

fn choose_history(s: &mut State, index: usize) {
    let row = s.history_search.as_ref()
        .and_then(|h| history_rows(&s.history.entries, h.query.text.trim()).get(index).cloned());
    s.history_search = None;
    if let Some(text) = row { s.draft.replace_text(text); }
}

fn history_key(s: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    let n = s.history_search.as_ref()
        .map_or(0, |h| history_rows(&s.history.entries, h.query.text.trim()).len());
    let Some(h) = s.history_search.as_mut() else { return false };
    match &ev.key {
        Key::Down => { h.idx = (h.idx + 1).min(n.saturating_sub(1)); true }
        Key::Up => { h.idx = h.idx.saturating_sub(1); true }
        Key::Escape => { s.history_search = None; true }
        Key::Enter => { let i = h.idx; choose_history(s, i); true }
        _ => false,
    }
}

pub fn history_dialog(s: &State, k: &rune_kit::Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(h) = &s.history_search else { return };
    let rows = history_rows(&s.history.entries, h.query.text.trim());
    let idx = h.idx.min(rows.len().saturating_sub(1));
    let input = rune_kit::TextInput::new(&h.query).plain().placeholder("search earlier prompts").label("Search prompt history").text_style(BASE)
        .on_edit(|s: &mut State| &mut s.history_search.as_mut().expect("history open").query)
        .on_change(|s: &mut State, _| { if let Some(h) = s.history_search.as_mut() { h.idx = 0; } })
        .on_key(history_key)
        .build(k).key("history-input").w_full();
    let mut list = col().w_full().gap(1.0);
    if rows.is_empty() {
        list = list.child(text(if s.history.entries.is_empty() { "No earlier prompts in this project." } else { "Nothing matches." })
            .font(BASE).color(t.secondary).py(12.0).key("history-none"));
    }
    for (i, text_) in rows.iter().enumerate().take(200) {
        let lines = text_.lines().count();
        let chosen = text_.clone();
        let mut line = row().key(format!("history-{i}")).w_full().min_h(30.0).px(12.0).gap(8.0).center_y().radius(3.0)
            .role("button").label(text_.split_whitespace().collect::<Vec<_>>().join(" "))
            .child(text(text_.split_whitespace().collect::<Vec<_>>().join(" ")).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0));
        if lines > 1 { line = line.child(text(format!("{lines} lines")).font(META).color(t.muted)); }
        line = line.on_press(move |s: &mut State| { s.history_search = None; s.draft.replace_text(chosen.clone()); });
        list = list.child(if i == idx { line.fill(t.row_selected) } else { line.hover_fill(t.hover) });
    }
    let footer = crate::dialog_footer::bar(t, Some("↑↓ move · enter insert · esc close"), vec![
        text(format!("{} prompts", rows.len())).font(META).color(t.muted),
    ]);
    rune_kit::Dialog::new("history", "Prompt history").open(true).width(620.0).fit()
        .on_close(|s: &mut State| s.history_search = None)
        .child(col().w_full().px(16.0).gap(8.0)
            .child(col().w_full().h(40.0).justify_center().border_sides([0.0, 0.0, 1.0, 0.0], t.border).child(input))
            .child(col().w_full().max_h(420.0).scroll(ScrollSpec::default()).child(list)))
        .footer(footer).build(k, layer);
}

// ----------------------------------------------------------------------------------------- slash

fn slash_names() -> Vec<(String, &'static str, &'static str)> {
    let mut out = Vec::new();
    for c in commands::manifest()["command"].as_array().into_iter().flatten() {
        let (Some(slash), Some(id)) = (c.get("slash").and_then(Value::as_str), c.get("id").and_then(Value::as_str)) else { continue };
        if let Some(cmd) = all().iter().find(|x| x.id == id) {
            out.push((slash.to_owned(), cmd.id.as_str(), cmd.title.as_str()));
            for alias in c.get("slash_aliases").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
                if alias != slash { out.push((alias.to_owned(), cmd.id.as_str(), cmd.title.as_str())); }
            }
        }
    }
    out
}

/// Commands that cannot do anything without an argument: Enter completes them to `/name ` instead of running.
fn slash_needs_input(id: &str) -> bool { matches!(id, "skills.learn" | "session.btw") }

/// Slash commands matching the draft while it is only `/word`.
pub fn slash_items(s: &State) -> Vec<(String, &'static str, &'static str)> {
    slash_items_in(&s.draft.text, &available_slash_names())
}

/// Slash names this client can actually run.
fn available_slash_names() -> Vec<(String, &'static str, &'static str)> {
    slash_names().into_iter()
        .filter(|(_, id, _)| crate::commands::by_id(id).is_some_and(|c| !crate::commands::not_available(c)))
        .collect()
}

fn slash_items_in(text: &str, names: &[(String, &'static str, &'static str)]) -> Vec<(String, &'static str, &'static str)> {
    let Some(q) = text.strip_prefix('/') else { return Vec::new() };
    if q.contains(char::is_whitespace) { return Vec::new(); }
    let q = q.to_lowercase();
    let mut out: Vec<_> = names.iter().filter(|(n, _, _)| n.starts_with(&q)).cloned().collect();
    out.extend(names.iter().filter(|(n, _, _)| !n.starts_with(&q) && n.contains(&q)).cloned());
    out
}

/// `/name [argument]`: run the command it names. Unknown names are sent as text.
fn run_slash(s: &mut State, raw: &str, tx: &mut Tx) -> bool {
    let body = &raw[1..];
    let (name, arg) = body.split_once(char::is_whitespace).map_or((body, ""), |(a, b)| (a, b.trim()));
    let Some((_, id, _)) = slash_names().into_iter().find(|(n, _, _)| n == name) else { return false };
    s.draft.clear();
    s.slash_idx = 0;
    match id {
        "session.switch" | "session.search" => {
            crate::panes::open_switcher(s, tx);
            if let Some(sw) = s.switcher.as_mut() { sw.query = TextEdit::new(arg); }
        }
        "model.change" | "agent.change" | "model.effort" => {
            commands::run(s, id, tx);
            if let Some(p) = s.picker.as_mut() { p.query = TextEdit::new(arg); }
        }
        "session.rename" if !arg.is_empty() => {
            if let Some(sid) = s.model.selected().map(str::to_owned) {
                net::send(&s.handle, "PATCH", format!("/api/session/{sid}"), Some(json!({"title": arg})), |s: &mut State, r, _| { if let Err(e) = r { s.notice = Some(e); } });
            }
        }
        "skills.learn" if !arg.is_empty() => crate::learn::start(s, arg),
        "session.btw" if !arg.is_empty() => crate::btw::start(s, arg),
        _ => commands::run(s, id, tx),
    }
    true
}

pub fn slash_view(s: &State, t: &Tokens) -> Option<El> {
    let items = slash_items(s);
    if items.is_empty() { return None; }
    let idx = s.slash_idx.min(items.len() - 1);
    let mut list = col().w_full().py(4.0).px(4.0).radius(4.0).fill(t.raised).border(1.0, t.border).max_h(260.0).scroll(rune::ScrollSpec::default());
    for (i, (name, id, title)) in items.iter().enumerate() {
        let avail = commands::by_id(id).map(|c| commands::availability(s, c));
        let n = name.clone();
        let line = row().key(name.clone()).w_full().h(if s.is_phone() { 44.0 } else { 28.0 }).px(10.0).gap(10.0).center_y().radius(3.0).role("button").label(format!("/{name}"))
            .child(text(format!("/{name}")).font(MONO).color(t.text).w(140.0))
            .child(text((*title).to_owned()).font(BASE).color(if matches!(avail, Some(Ok(()))) { t.secondary } else { t.faint }).truncate().grow(1.0).shrink().min_w(0.0))
            .on_press(move |s: &mut State, tx: &mut Tx| { s.draft = TextEdit::new(format!("/{n}")); send(s, "send", tx); });
        list = list.child(if i == idx { line.fill(t.row_selected) } else { line.hover_fill(t.hover) });
    }
    Some(list)
}

// -------------------------------------------------------------------------------- pending inputs

fn input_of(i: &Value) -> Option<Input> {
    let id = i["id"].as_str().filter(|id| !id.is_empty())?;
    let parts = i["parts"].as_array()?;
    let text = parts.iter().find(|x| x["type"] == "text").map(|p| {
        if p["collapsed"] == true { paste_label(p["text"].as_str().unwrap_or_default()) } else { p["text"].as_str().unwrap_or_default().lines().next().unwrap_or_default().to_owned() }
    }).unwrap_or_else(|| "[image]".into());
    let via = i["origin"].as_str().filter(|o| *o != "user").map(|o| format!("via {} · ", crate::rows::capitalise(o))).unwrap_or_default();
    let editable = parts.iter().filter(|p| p["type"] == "text" && p["collapsed"] != true)
        .filter_map(|p| p["text"].as_str()).filter(|t| !is_image_marker(t)).collect::<Vec<_>>().join("\n");
    Some(Input { id: id.to_owned(), mode: i["mode"].as_str().unwrap_or("queue").to_owned(), label: format!("{via}{text}"), text: editable })
}

pub fn input_added(inputs: &mut Inputs, sid: &str, item: &Value) -> bool {
    if item["session_id"].as_str() != Some(sid) { return false; }
    let (Some(input), Some(held)) = (input_of(item), item["held"].as_bool()) else { return false };
    let Some((items, current_held)) = inputs.by_session.get_mut(sid) else { return false };
    *current_held = held;
    if let Some(existing) = items.iter_mut().find(|i| i.id == input.id) { *existing = input; } else { items.push(input); }
    true
}

pub fn load_inputs(s: &mut State, id: &str) {
    let sid = id.to_owned();
    let revision = *s.inputs.revisions.get(id).unwrap_or(&0);
    net::send(&s.handle, "GET", format!("/api/session/{id}/input"), None, move |s: &mut State, r, _| {
        let Ok(v) = r else { return };
        if s.inputs.revisions.get(&sid).copied().unwrap_or(0) != revision { return; }
        let items: Vec<Input> = v["inputs"].as_array().into_iter().flatten().filter_map(input_of).collect();
        let gone = s.editing.as_ref().is_some_and(|e| e.session == sid && !items.iter().any(|i| i.id == e.id));
        s.inputs.by_session.insert(sid.clone(), (items, v["held"].as_bool().unwrap_or(false)));
        if gone { edit_dispatched(s, &sid); }
        reconcile_pending_rows(s, &sid);
    });
}

fn is_image_marker(text: &str) -> bool {
    text.starts_with("[Image ") && text.ends_with(']') && !text[7..text.len().saturating_sub(1)].contains(']')
}

/// Put removed pending input back in the draft: its text above the draft on a new line, its images
/// attached, its collapsed pastes as markers (NSH's `restorePendingParts`).
/// Load a message fork's `draft.compose` (`text`, `pastes`, `images`) into the empty composer, unsent.
pub fn load_fork_draft(s: &mut State, compose: &Value) {
    s.draft.replace_text(compose["text"].as_str().unwrap_or_default().to_owned());
    s.pastes = compose["pastes"].as_array().map(|list| list.iter().filter_map(|p| Some(Paste {
        marker: p["marker"].as_str()?.to_owned(), text: p["text"].as_str()?.to_owned() })).collect()).unwrap_or_default();
    s.images = compose["images"].as_array().map(|list| list.iter().enumerate().filter_map(|(n, p)| Some(Image {
        id: format!("restored-{n}"),
        name: p["name"].as_str().filter(|n| !n.is_empty()).map_or_else(|| image_name(n), str::to_owned),
        data_url: p["data_url"].as_str().filter(|d| !d.is_empty())?.to_owned(),
        preview: None,
    })).collect()).unwrap_or_default();
    s.model.bump();
}

pub fn restore_pending_parts(s: &mut State, parts: &[Value]) {
    let mut texts: Vec<String> = Vec::new();
    let mut images: Vec<Image> = Vec::new();
    for p in parts {
        match p["type"].as_str() {
            Some("text") => {
                let t = p["text"].as_str().unwrap_or_default();
                if p["collapsed"].as_bool() == Some(true) {
                    let marker = paste_label(t);
                    texts.push(marker.clone());
                    s.pastes.push(Paste { marker, text: t.to_owned() });
                } else if !is_image_marker(t) {
                    texts.push(t.to_owned());
                }
            }
            Some("image") => {
                let Some(data_url) = p["data_url"].as_str().filter(|d| !d.is_empty()) else { continue };
                let n = s.images.len() + images.len();
                images.push(Image {
                    id: format!("restored-{n}"),
                    name: p["name"].as_str().filter(|n| !n.is_empty()).map_or_else(|| image_name(n), str::to_owned),
                    data_url: data_url.to_owned(),
                    preview: None,
                });
            }
            _ => {}
        }
    }
    let text = texts.join("\n");
    if !text.is_empty() {
        let joined = if s.draft.text.is_empty() { text } else { format!("{text}\n{}", s.draft.text) };
        s.draft.replace_text(joined);
    }
    if !images.is_empty() {
        images.append(&mut s.images);
        s.images = images;
    }
    s.model.bump();
}

/// Interrupt left Core's pending queue behind: take every item back into the draft, oldest first.
pub fn reclaim_pending(s: &mut State, id: &str) {
    let sid = id.to_owned();
    net::send(&s.handle, "GET", format!("/api/session/{id}/input"), None, move |s: &mut State, r, tx| {
        let Ok(v) = r else { return };
        let ids: Vec<String> = v["inputs"].as_array().into_iter().flatten()
            .filter_map(|i| i["id"].as_str().map(str::to_owned)).collect();
        take_pending(s, &sid, ids, 0, Vec::new(), tx);
    });
}

fn take_pending(s: &mut State, sid: &str, ids: Vec<String>, at: usize, parts: Vec<Value>, tx: &mut Tx) {
    if at >= ids.len() {
        if !parts.is_empty() {
            let ordinary = s.asks.normal_draft.is_none() && s.editing.as_ref().is_none_or(|e| e.session != sid);
            if s.model.selected() == Some(sid) && ordinary {
                restore_pending_parts(s, &parts);
                tx.focus("composer", true);
            } else {
                // Build the message in an empty composer, then file it with its own session.
                let view = (std::mem::take(&mut s.draft), std::mem::take(&mut s.pastes), std::mem::take(&mut s.images));
                restore_pending_parts(s, &parts);
                let (draft, pastes, images) = (std::mem::take(&mut s.draft), std::mem::take(&mut s.pastes), std::mem::take(&mut s.images));
                (s.draft, s.pastes, s.images) = view;
                return_to_draft(s, sid, draft.text.clone(), pastes, images);
            }
        }
        load_inputs(s, sid);
        return;
    }
    let owner = sid.to_owned();
    net::send(&s.handle, "DELETE", format!("/api/session/{sid}/input/{}", ids[at]), None, move |s: &mut State, r, tx| {
        let mut parts = parts;
        if let Ok(v) = r {
            if let Some(p) = v["parts"].as_array() {
                parts.extend(p.iter().cloned());
                // An input with images and no words has only their label parts, which are dropped on
                // restore: write the markers out, or the next send would drop the images.
                if p.iter().all(|x| x["type"] != "text" || x["text"].as_str().is_some_and(is_image_marker)) {
                    let markers: String = p.iter().filter(|x| x["type"] == "image")
                        .filter_map(|x| x["name"].as_str()).map(|n| format!("[{n}] ")).collect();
                    if !markers.is_empty() { parts.push(json!({"type": "text", "text": markers})); }
                }
            }
        }
        take_pending(s, &owner, ids, at + 1, parts, tx);
    });
}

pub(crate) fn input_action(s: &mut State, id: &str, action: &str) {
    let Some(sid) = s.model.selected().map(str::to_owned) else { return };
    let ids: Vec<String> = s.inputs.by_session.get(&sid).map(|(v, _)| v.iter().filter(|i| i.mode == "queue").map(|i| i.id.clone()).collect()).unwrap_or_default();
    let at = ids.iter().position(|x| x == id);
    let reload = |s: &mut State, r: Result<Value, String>, _: &mut Tx| {
        if let Err(e) = r { s.notice = Some(e); }
        if let Some(sid) = s.model.selected().map(str::to_owned) { load_inputs(s, &sid); }
    };
    match action {
        "remove" => net::send(&s.handle, "DELETE", format!("/api/session/{sid}/input/{id}"), None, reload),
        "edit" => {
            if !s.draft.text.trim().is_empty() || !s.images.is_empty() { s.notice = Some("Clear the draft before editing a pending input".into()); return; }
            let Some(item) = s.inputs.by_session.get(&sid).and_then(|(v, _)| v.iter().find(|i| i.id == id)).cloned() else { return };
            s.draft.replace_text(item.text);
            s.editing = Some(Editing { session: sid, id: id.to_owned() });
            s.pending_sel = None;
            s.notice = Some("Editing a pending input: enter saves · esc cancels".into());
            s.model.bump();
            s.focus_composer_pending = true;
        }
        "up" | "down" => {
            let Some(at) = at else { return };
            let body = if action == "up" { at.checked_sub(1).map(|j| (id.to_owned(), ids[j].clone())) } else { ids.get(at + 1).map(|n| (n.clone(), id.to_owned())) };
            if let Some((mover, before)) = body {
                net::send(&s.handle, "POST", format!("/api/session/{sid}/input/{mover}/move"), Some(json!({"before": before})), reload);
            }
        }
        "steer" => net::send(&s.handle, "PATCH", format!("/api/session/{sid}/input/{id}"), Some(json!({"mode": "steer"})), reload),
        "interrupt" => net::send(&s.handle, "PATCH", format!("/api/session/{sid}/input/{id}"), Some(json!({"mode": "interrupt"})), reload),
        "next" => net::send(&s.handle, "POST", format!("/api/session/{sid}/input/next"), Some(json!({})), reload),
        _ => {}
    }
}

/// Save the composer's text into the input being edited (never a new send). Core refuses an input it has
/// already dispatched; the text then stays as an unsent draft.
fn submit_edit(s: &mut State) {
    let Some(edit) = s.editing.clone() else { return };
    let text = s.draft.text.trim().to_owned();
    if text.is_empty() {
        let way_out = if s.is_phone() { "Cancel leaves it as it was" } else { "esc cancels the edit" };
        s.notice = Some(format!("A pending input cannot be empty: {way_out}"));
        return;
    }
    net::send_detailed(&s.handle, "PATCH", format!("/api/session/{}/input/{}", edit.session, edit.id), Some(json!({"text": text})), move |s: &mut State, r, _| {
        if s.editing.as_ref() != Some(&edit) { return; }
        match r {
            Ok(_) => { s.editing = None; s.draft.clear(); s.notice = None; load_inputs(s, &edit.session); }
            Err(e) if matches!(e.status, Some(404 | 409)) => edit_dispatched(s, &edit.session),
            Err(e) => s.notice = Some(e.message),
        }
    });
}

/// The input being edited left the pending list: it was sent (or removed) first. Keep the edited text as
/// an unsent draft and say so; nothing is resent.
pub fn edit_dispatched(s: &mut State, session: &str) {
    if s.editing.as_ref().is_none_or(|e| e.session != session) { return; }
    s.editing = None;
    s.notice = None;
    s.alerts.toast(crate::alerts::Level::Warning, "That input was already sent; your edit is kept as an unsent draft", crate::fmt::now());
    load_inputs(s, session);
}

pub(crate) fn cancel_edit(s: &mut State) {
    s.editing = None;
    s.draft.clear();
    s.notice = None;
}

fn select_pending(s: &mut State, tx: &mut Tx, next: Option<String>) {
    if let Some(id) = &next { tx.scroll_into_view_in("pending-scroll", id.clone()); }
    s.pending_sel = next;
}

const PENDING_RADIUS: f32 = 4.0;

pub fn composer_text_inset(phone: bool) -> f32 { if phone { 14.0 } else { 20.0 } }

pub fn composer_corners(s: &State) -> [f32; 4] {
    let has_pending = s.model.selected().and_then(|sid| s.inputs.by_session.get(sid))
        .is_some_and(|(items, _)| !items.is_empty());
    let round = crate::metrics::RADIUS_MESSAGE;
    let top = if has_pending { PENDING_RADIUS } else { round };
    [top, top, round, round]
}

const PENDING_WIDTH: &str = "pending-width";
/// Under this much room beside its buttons, a queued message takes a line of its own above them.
const PENDING_TEXT_MIN: f32 = 220.0;

pub fn pending_view(s: &State, t: &Tokens) -> Option<El> {
    let sid = s.model.selected()?;
    let (items, held) = s.inputs.by_session.get(sid).filter(|(v, _)| !v.is_empty())?;
    if s.is_phone() { return crate::phone_parts::pending(s, t); }
    let (target, row_h, label_style, left, gap) = (24.0, 30.0, BASE, 4.0, 4.0);
    let marker_w = composer_text_inset(false) - left - gap;
    let mut c = col().key("pending").w_full().radius(PENDING_RADIUS).border(1.0, t.border).fill(t.panel).pl(left).pr(8.0).py(4.0);
    if *held {
        c = c.child(row().key("held").w_full().justify_end().child(el().key("send-next").h(target).px(8.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Send next")
            .child(text("Send next").font(label_style).color(t.text)).on_press(|s: &mut State| input_action(s, "", "next"))));
    }
    let act = |i: &'static rune::Icon, label: &'static str, id: &str, action: &'static str| {
        let id = id.to_owned();
        el().key(label).size(target, target).center().radius(3.0).hover_fill(t.hover).role("button").label(label).help(label)
            .child(icon(i, 14.0).color(t.secondary))
            .on_press(move |s: &mut State| input_action(s, &id, action))
    };
    // The dock reserves space, but a long queue must not consume the conversation viewport.
    let word = |label: &'static str, id: &str, action: &'static str| {
        let id = id.to_owned();
        el().key(label).h(target).px(6.0).center().radius(3.0).hover_fill(t.hover).role("button").label(label)
            .child(text(label).font(label_style).color(t.secondary)).on_press(move |s: &mut State| input_action(s, &id, action))
    };
    // The last laid-out width; unmeasured draws one line per row.
    let width = s.context_widths.get(PENDING_WIDTH).copied().unwrap_or(f32::MAX);
    let word_w = |label: &str| crate::ui::base_width(label) * label_style.size / BASE.size + 12.0;
    let label_h = 22.0;
    let mut rows = col().w_full();
    let mut heights = Vec::new();
    for i in items {
        let queue = i.mode == "queue";
        let selected = s.pending_sel.as_deref() == Some(i.id.as_str());
        let hint = if selected {
            let actions = if queue {
                if *held { "n send next · enter edit · backspace remove · s steer · shift+↑/↓ move" }
                else { "enter edit · backspace remove · s steer · shift+↑/↓ move" }
            } else if *held { "n send next · enter edit · backspace remove · shift+↑/↓ move" }
            else { "enter edit · backspace remove · shift+↑/↓ move" };
            format!("  {actions}")
        } else { String::new() };
        // What one line would leave the message: the row less its buttons and the gap before each.
        let buttons = word_w("Edit") + target
            + if queue { 2.0 * target + word_w("Steer") + 5.0 * 8.0 } else { word_w("Interrupt") + 3.0 * 8.0 };
        let stacked = width - left - 8.0 - marker_w - gap - buttons < PENDING_TEXT_MIN;
        let label = row().min_w(0.0).gap(gap).center_y()
            .child(text(if queue { "Q" } else { "S" }).font(label_style).color(t.text).w(marker_w))
            .child(text(format!("{}{}{}{hint}", i.label, if *held { " held" } else { "" }, if s.editing.as_ref().is_some_and(|e| e.id == i.id) { " · editing" } else { "" }))
                .font(label_style).color(if selected { t.text } else { t.secondary }).truncate().grow(1.0).shrink().min_w(0.0));
        let (top, mut r) = if stacked {
            let top = label.w_full().h(label_h).key("pending-text");
            (Some(top), row().w_full().gap(8.0).justify_end().center_y().key("pending-actions"))
        } else {
            (None, row().key(i.id.clone()).w_full().min_h(row_h).gap(8.0).center_y().child(label.grow(1.0).shrink()))
        };
        r = r.child(el().key("Edit").h(target).px(6.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Edit")
            .child(text("Edit").font(label_style).color(t.secondary)).on_press({ let id = i.id.clone(); move |s: &mut State| input_action(s, &id, "edit") }));
        if queue {
            r = r.child(act(&ic::ARROW_UP, "Move up", &i.id, "up"))
                .child(act(&ic::ARROW_DOWN, "Move down", &i.id, "down"))
                .child(word("Steer", &i.id, "steer"));
        } else {
            r = r.child(word("Interrupt", &i.id, "interrupt"));
        }
        r = r.child(act(&ic::X, "Remove", &i.id, "remove"));
        heights.push(if stacked { label_h + target } else { row_h });
        if let Some(top) = top { r = col().key(i.id.clone()).w_full().child(top).child(r); }
        rows = rows.child(if selected { r.fill(t.row_selected) } else { r });
    }
    let c = c.on_layout_tx(|s: &mut State, [_, _, w, _], tx: &mut Tx| {
        let old = s.context_widths.insert(PENDING_WIDTH.to_owned(), w);
        if old.is_some_and(|old| (old - w).abs() < 0.5) { tx.live_only(); } else { s.model.bump(); }
    });
    // Bounded to the newest whole rows, so the resting view never shows buttons without their message.
    let mut shown = 0.0;
    for h in heights.iter().rev() {
        if shown + h > 4.0 * row_h { break; }
        shown += h;
    }
    Some(c.child(col().key("pending-scroll").w_full().max_h(shown)
        .scroll(ScrollSpec { stick_bottom: true }).child(rows)))
}

/// The draft's image attachments over the text, each removable. Pastes show only as their inline marker.
pub fn attachments(s: &State, t: &Tokens) -> Option<El> {
    if s.images.is_empty() { return None; }
    let mut r = row().w_full().gap(6.0).flex_wrap().pb(8.0);
    for img in &s.images {
        let id = img.id.clone();
        let tile = col().key(img.id.clone()).w(72.0).gap(3.0);
        let mut thumb = el().key(format!("thumb-{}", img.id)).w_full().h(56.0).radius(3.0).border(1.0, t.border).fill(t.panel);
        if let Some(preview) = &img.preview { thumb = thumb.pixels_fit(preview.pixels(), rune::SurfaceFit::Fill); }
        thumb = thumb.role("button").label(format!("Mark up {}", img.name)).on_press({ let id = id.clone(); move |s: &mut State| crate::image_edit::open_for(s, &id) });
        thumb = thumb.child(el().key("remove").pin(None, Some(2.0), Some(2.0), None).size(20.0, 20.0).radius(3.0).center().role("button").label("Remove image")
            .fill(t.raised).hover_fill(t.hover)
            .child(icon(&ic::X, 11.0).color(t.muted))
            .on_press({ let id = id.clone(); move |s: &mut State| remove_image(s, &id) }));
        r = r.child(tile.child(thumb)
            .child(text(img.name.clone()).font(META).color(t.secondary).truncate()));
    }
    Some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_target_limits_dimensions_preserves_alpha_and_requires_savings() {
        assert_eq!(image_target(1179, 2556, 1_000_000, false, None), Some((922, 2000, "image/jpeg")));
        assert_eq!(image_target(400, 200, 1000, true, Some(999)), Some((400, 200, "image/png")));
        assert_eq!(image_target(400, 200, 1000, true, Some(1000)), None);
        assert_eq!(image_target(0, 200, 1000, false, None), None);
    }

    #[test]
    fn input_added_uses_event_item_and_deduplicates() {
        let mut inputs = Inputs::default();
        inputs.by_session.insert("s".into(), (Vec::new(), false));
        let item = json!({"id":"inp1", "session_id":"s", "mode":"steer", "held":true,
            "origin":"manager", "parts":[{"type":"text", "text":"hello\nworld"}]});
        assert!(input_added(&mut inputs, "s", &item));
        assert!(input_added(&mut inputs, "s", &item));
        let (items, held) = &inputs.by_session["s"];
        assert!(*held);
        assert_eq!(items.len(), 1);
        assert_eq!((&*items[0].mode, &*items[0].label), ("steer", "via Manager · hello"));
        assert!(!input_added(&mut inputs, "other", &item));
        assert!(!input_added(&mut inputs, "s", &json!({"id":"bad"})));
    }

    #[test]
    fn trailing_newline_stays_visible_in_a_full_composer() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.draft = TextEdit::new("");
        s.draft.focused = true;
        let mut rt = rune::Runtime::new(s, |s, _: &mut rune::Cx<State>| {
            rune_kit::TextArea::new(&dictation_display(s)).plain().label("Message").auto_grow(1, 9).stick_bottom(true)
                .on_edit(|s: &mut State| &mut s.draft)
                .on_key_preview(key)
                .build(&rune_kit::Kit::neutral(true)).key("composer").w(240.0)
        }, (240.0, 300.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        let height = |rt: &rune::Runtime<State>| rt.elements().into_iter().find(|e| e.key.as_deref() == Some("scroll")).unwrap().target[3];
        let (x, y) = rt.find("input").unwrap();
        rt.pointer_down(x, y); rt.pointer_up(x, y);
        rt.ime(rune::Ime::Commit("one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine".into()));
        for _ in 0..90 { rt.frame(1.0 / 60.0); }
        let one = height(&rt);
        for _ in 0..3 {
            rt.key(KeyEvent { key: Key::Enter, mods: rune::Mods { shift: true, ..Default::default() } });
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            assert!(rt.state.draft.text.ends_with('\n'));
            let elements = rt.elements();
            let scroll = elements.iter().find(|e| e.key.as_deref() == Some("scroll")).unwrap();
            let caret = elements.iter().find(|e| e.key.as_deref() == Some("input")).unwrap().caret.unwrap();
            assert!(caret[1] + caret[3] <= scroll.rect[1] + scroll.rect[3] + 1.0, "caret {caret:?} outside {:?}, prior height {one}", scroll.rect);
        }
    }

    #[test]
    fn wrapped_composer_arrows_move_before_recalling_history() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        let draft = "A long single line that wraps across several visual lines in a narrow composer";
        s.draft = TextEdit::new(draft);
        s.draft.focused = true;
        s.history.entries = vec!["previous prompt".into()];
        let mut rt = rune::Runtime::new(s, |s, _: &mut rune::Cx<State>| {
            rune_kit::TextArea::new(&s.draft).plain().label("Message").auto_grow(1, 9)
                .on_edit(|s: &mut State| &mut s.draft)
                .on_key_preview(key)
                .build(&rune_kit::Kit::neutral(true)).key("composer").w(120.0)
        }, (120.0, 300.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        let (x, y) = rt.find("input").expect("composer input");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.update(|s, _| s.draft.set_caret(s.draft.text.len()));
        rt.frame(0.0);
        let (row, total) = rt.input_visual_line("input").expect("composer layout");
        assert!(row > 0 && total > 1);
        rt.key(KeyEvent::from(Key::Up));
        rt.frame(0.0);
        assert_eq!(rt.state.draft.text, draft);
        assert_eq!(rt.input_visual_line("input").unwrap().0, row - 1);
        for _ in 0..row - 1 { rt.key(KeyEvent::from(Key::Up)); rt.frame(0.0); }
        assert_eq!(rt.input_visual_line("input").unwrap().0, 0);
        rt.key(KeyEvent::from(Key::Up));
        rt.frame(0.0);
        assert_eq!(rt.state.draft.text, "previous prompt");
    }

    #[test]
    fn typing_stops_dictation_and_keeps_the_draft() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.dictation_fx.fixture_listening = true;
        s.dictation_fx.listening = true;
        s.draft = TextEdit::new("already here");
        let mut tx = Tx::default();
        let text = KeyEvent { key: Key::Text("a".into()), mods: rune::Mods::default() };
        assert!(!key(&mut s, &text, &mut tx), "the text area still receives the keystroke");
        assert!(!dictation_listening(&s), "typing stops dictation");
        assert_eq!(s.draft.text, "already here", "the transcribed draft is kept");

        s.dictation_fx.fixture_listening = true;
        s.dictation_fx.listening = true;
        let left = KeyEvent { key: Key::Left, mods: rune::Mods::default() };
        key(&mut s, &left, &mut tx);
        assert!(!dictation_listening(&s), "navigation stops dictation");
        s.dictation_fx.fixture_listening = true;
        s.dictation_fx.listening = true;
        let backspace = KeyEvent { key: Key::Backspace, mods: rune::Mods::default() };
        key(&mut s, &backspace, &mut tx);
        assert!(!dictation_listening(&s), "editing the draft stops dictation");

        // A partial transcript is committed where it was shown, then the capture is cancelled.
        s.draft = TextEdit::new("already here");
        s.dictation_fx.fixture_listening = true;
        s.dictation_fx.listening = true;
        s.dictation_fx.anchor = Some(s.draft.text.len());
        s.dictation_fx.preview = Some("spoken words".into());
        let typed = KeyEvent { key: Key::Text("x".into()), mods: rune::Mods::default() };
        key(&mut s, &typed, &mut tx);
        assert_eq!(s.draft.text, "already here spoken words", "the preview is kept");
        assert!(!dictation_listening(&s));
    }

    fn dictation_state() -> (State, Tx) {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        (State::new(app.handle()), Tx::default())
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    #[test]
    fn dictation_limit_stops_and_keeps_the_final_transcript() {
        let (mut s, mut tx) = dictation_state();
        s.draft = TextEdit::new("typed");
        dictation_started(&mut s, 5);
        s.voice.recording = Some(crate::voice::Recorder::test_capture(&[0.5; 4_000], 16_000));
        assert!(s.dictation_fx.pacer.begin(0.4));
        let generation = s.dictation_fx.generation;
        assert!(!stop_dictation_at_limit(&mut s, 0.251));
        assert!(stop_dictation_at_limit(&mut s, 0.25));
        assert!(s.voice.recording.is_none());
        assert!(s.voice.busy);
        assert_eq!(s.dictation_fx.pending_final.as_ref().unwrap().len(), 44 + 8_000);
        s.dictation_fx.pending_final = None;
        apply_final(&mut s, generation, Ok(partial("spoken")), &mut tx);
        assert_eq!(s.draft.text, "typed spoken");
        assert!(!s.voice.busy);
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    #[test]
    fn leaving_during_a_partial_request_sends_the_final_after_it() {
        let (mut s, mut tx) = dictation_state();
        s.model.select(Some("a".into()));
        dictation_started(&mut s, 0);
        s.voice.recording = Some(crate::voice::Recorder::test_capture(&[0.5; 4_000], 16_000));
        assert!(s.dictation_fx.pacer.begin(0.4));
        let generation = s.dictation_fx.generation;
        assert!(leave_dictation(&mut s));
        assert!(s.voice.recording.is_none() && s.dictation_fx.away[0].wav.is_some());
        apply_partial(&mut s, generation, Some(&partial("so far")));
        assert!(s.dictation_fx.away[0].wav.is_none());
        assert_eq!(s.draft.text, "so far");
        apply_final(&mut s, generation, Ok(partial("all of it")), &mut tx);
        assert_eq!(s.draft.text, "all of it");
        assert!(s.dictation_fx.away.is_empty());
    }

    #[test]
    fn escape_discards_preview_and_late_responses_without_changing_draft() {
        let (mut s, mut tx) = dictation_state();
        s.draft = TextEdit::new("typed before and during");
        dictation_started(&mut s, 6);
        set_test_listening(&mut s, true);
        set_test_preview(&mut s, 6, "spoken");
        let generation = s.dictation_fx.generation;
        assert!(crate::app::on_key(&mut s, &KeyEvent { key: Key::Escape, mods: rune::Mods::default() }, &mut tx));
        assert_eq!(s.draft.text, "typed before and during");
        assert!(!dictation_listening(&s));
        assert!(!apply_partial(&mut s, generation, Some(&partial("late"))));
        apply_final(&mut s, generation, Ok(partial("late final")), &mut tx);
        assert_eq!(s.draft.text, "typed before and during");
        assert_nothing_drawn(&s, "cancelled");
    }

    #[test]
    fn option_chord_cancels_hold_preview_and_ignores_late_final() {
        let (mut s, mut tx) = dictation_state();
        s.draft = TextEdit::new("typed before");
        s.voice.option_gesture.press(false, 0.0, true);
        assert_eq!(s.voice.option_gesture.poll(0.3, false), crate::option_gesture::Action::Start);
        dictation_started(&mut s, 6);
        set_test_listening(&mut s, true);
        s.draft = TextEdit::new("typed before and during");
        set_test_preview(&mut s, 6, "spoken");
        let generation = s.dictation_fx.generation;
        crate::app::option_other(&mut s);
        assert_eq!(s.draft.text, "typed before and during");
        assert!(!dictation_listening(&s));
        assert_nothing_drawn(&s, "cancelled");
        apply_final(&mut s, generation, Ok(partial("late final")), &mut tx);
        assert_eq!(s.draft.text, "typed before and during");
        assert_nothing_drawn(&s, "late final ignored");
    }

    #[test]
    fn arrow_commits_preview_and_escape_discards_pending_final() {
        let (mut s, mut tx) = dictation_state();
        s.draft = TextEdit::new("typed");
        dictation_started(&mut s, 5);
        set_test_listening(&mut s, true);
        set_test_preview(&mut s, 5, "spoken");
        key(&mut s, &KeyEvent { key: Key::Left, mods: rune::Mods::default() }, &mut tx);
        assert_eq!(s.draft.text, "typed spoken");
        assert!(!dictation_listening(&s));

        dictation_started(&mut s, 5);
        let generation = s.dictation_fx.generation;
        s.dictation_fx.pending_final = Some(vec![1]);
        s.voice.busy = true;
        assert!(crate::app::on_key(&mut s, &KeyEvent { key: Key::Escape, mods: rune::Mods::default() }, &mut tx));
        apply_final(&mut s, generation, Ok(partial("discarded")), &mut tx);
        assert_eq!(s.draft.text, "typed spoken");
        assert!(!s.voice.busy);
        assert_nothing_drawn(&s, "pending final cancelled");
    }

    #[test]
    fn ticket_goal_dictation_lands_partial_then_final_once_and_leaves_the_composer_alone() {
        let (mut s, mut tx) = dictation_state();
        s.draft = TextEdit::new("composer stays");
        s.ticket_new.open = true;
        s.ticket_new.goal = TextEdit::new("existing ");
        let at = s.ticket_new.goal.text.len();
        dictation_started(&mut s, at);
        assert_eq!(s.dictation_fx.target, DictationTarget::TicketGoal);
        apply_test_partial(&mut s, "hello");
        assert_eq!(ticket_goal_display(&s).text, "existing hello");
        assert_eq!(s.ticket_new.goal.text, "existing ", "a preview never enters the goal");
        assert_eq!(dictation_display(&s).text, "composer stays", "the composer draws no preview");
        assert_eq!(s.draft.text, "composer stays");
        s.voice.busy = true;
        apply_test_final(&mut s, "hello world", &mut tx);
        assert_eq!(s.ticket_new.goal.text, "existing hello world", "the final lands once");
        assert_eq!(s.draft.text, "composer stays", "the composer draft is untouched");
        assert!(s.dictation_fx.preview.is_none());
    }

    #[test]
    fn composer_dictation_still_targets_the_composer_when_the_form_is_closed() {
        let (mut s, mut tx) = dictation_state();
        s.draft = TextEdit::new("composer ");
        s.ticket_new.goal = TextEdit::new("ticket stays");
        let at = s.draft.text.len();
        dictation_started(&mut s, at);
        assert_eq!(s.dictation_fx.target, DictationTarget::Composer);
        apply_test_partial(&mut s, "hello");
        assert_eq!(dictation_display(&s).text, "composer hello");
        assert_eq!(ticket_goal_display(&s).text, "ticket stays");
        s.voice.busy = true;
        apply_test_final(&mut s, "hello world", &mut tx);
        assert_eq!(s.draft.text, "composer hello world");
        assert_eq!(s.ticket_new.goal.text, "ticket stays");
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    #[test]
    fn submit_during_ticket_recording_waits_for_the_final_and_submits_once() {
        let (mut s, mut tx) = dictation_state();
        s.ticket_new.open = true;
        dictation_started(&mut s, 0);
        s.voice.recording = Some(crate::voice::Recorder::test_capture(&[0.5; 4_000], 16_000));
        let generation = test_generation(&s);
        assert!(crate::ticket_new::can_create(&s), "the buttons are usable while only dictation is in the form");
        crate::ticket_new::submit(&mut s, true);
        assert!(crate::ticket_new::can_create(&s), "the buttons stay usable while transcribing");
        crate::ticket_new::submit(&mut s, false);
        assert!(!s.ticket_new.busy, "nothing is posted while recording");
        assert_eq!(s.send_after_dictation.as_deref(), Some("ticket-start"), "the first start choice wins");
        assert!(s.ticket_new.open);
        apply_test_final_of(&mut s, generation, Ok("spoken words"), &mut tx);
        assert_eq!(s.ticket_new.goal.text, "spoken words");
        assert_eq!(s.send_after_dictation, None);
        assert!(s.ticket_new.busy, "the create was submitted once after the final transcript");
        apply_test_final_of(&mut s, generation, Ok("duplicate"), &mut tx);
        assert_eq!(s.ticket_new.goal.text, "spoken words", "a late duplicate final is ignored");
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    #[test]
    fn a_failed_ticket_transcription_does_not_submit_and_keeps_the_form_open() {
        let (mut s, mut tx) = dictation_state();
        s.ticket_new.open = true;
        s.ticket_new.goal = TextEdit::new("typed goal");
        let at = s.ticket_new.goal.text.len();
        dictation_started(&mut s, at);
        s.voice.recording = Some(crate::voice::Recorder::test_capture(&[0.5; 4_000], 16_000));
        let generation = test_generation(&s);
        crate::ticket_new::submit(&mut s, false);
        apply_test_final_of(&mut s, generation, Err("boom"), &mut tx);
        assert_eq!(s.notice.as_deref(), Some("Transcription failed: boom"));
        assert!(!s.ticket_new.busy, "no ticket was posted");
        assert!(s.ticket_new.open, "the form stays open");
        assert_eq!(s.ticket_new.goal.text, "typed goal");
        assert_eq!(s.send_after_dictation, None);
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    #[test]
    fn closing_the_form_while_recording_keeps_the_words_in_the_ticket_draft() {
        let (mut s, mut tx) = dictation_state();
        s.draft = TextEdit::new("composer");
        s.ticket_new.open = true;
        s.ticket_new.project = Some("p1".into());
        s.ticket_new.goal = TextEdit::new("goal ");
        let at = s.ticket_new.goal.text.len();
        dictation_started(&mut s, at);
        s.voice.recording = Some(crate::voice::Recorder::test_capture(&[0.5; 4_000], 16_000));
        apply_test_partial(&mut s, "so far");
        let generation = test_generation(&s);
        crate::ticket_new::close(&mut s);
        assert!(!s.ticket_new.open);
        assert!(s.voice.recording.is_none());
        assert_eq!(s.ticket_new.goal.text, "goal so far");
        assert_eq!(s.draft.text, "composer");
        apply_test_final_of(&mut s, generation, Ok("all of it"), &mut tx);
        assert_eq!(s.ticket_new.goal.text, "goal all of it");
        assert_eq!(s.draft.text, "composer", "words never land in the composer");
        assert_eq!(s.ticket_new.project.as_deref(), Some("p1"), "the kept draft keeps its project");
    }

    #[test]
    fn escape_cancels_ticket_dictation_first_and_leaves_the_form_open() {
        let (mut s, mut tx) = dictation_state();
        s.ticket_new.open = true;
        s.ticket_new.goal = TextEdit::new("typed");
        let at = s.ticket_new.goal.text.len();
        dictation_started(&mut s, at);
        set_test_listening(&mut s, true);
        set_test_preview(&mut s, at, "spoken");
        let generation = test_generation(&s);
        assert!(crate::app::on_key(&mut s, &KeyEvent { key: Key::Escape, mods: rune::Mods::default() }, &mut tx));
        assert!(s.ticket_new.open, "the first Escape cancels dictation, not the form");
        assert_eq!(s.ticket_new.goal.text, "typed");
        assert_eq!(ticket_goal_display(&s).text, "typed");
        assert!(!dictation_listening(&s));
        apply_test_final_of(&mut s, generation, Ok("late"), &mut tx);
        assert_eq!(s.ticket_new.goal.text, "typed");
    }

    #[test]
    fn typing_in_the_ticket_form_commits_the_preview_to_the_goal() {
        let (mut s, _) = dictation_state();
        s.ticket_new.open = true;
        s.ticket_new.goal = TextEdit::new("typed ");
        let at = s.ticket_new.goal.text.len();
        dictation_started(&mut s, at);
        set_test_listening(&mut s, true);
        set_test_preview(&mut s, at, "spoken");
        let ev = KeyEvent { key: Key::Text("x".into()), mods: rune::Mods::default() };
        assert!(!crate::ticket_new::key(&mut s, &ev));
        assert_eq!(s.ticket_new.goal.text, "typed spoken");
        assert!(!dictation_listening(&s));
        assert_eq!(s.draft.text, "");
    }

    fn partial(text: &str) -> Value { json!({"text": text}) }

    #[test]
    fn final_voice_note_follows_shared_scenario() {
        let scenario: Value = serde_json::from_str(nexus_interface::scenarios::get("voice-transcript").unwrap()).unwrap();
        let seconds = scenario["minSeconds"].as_f64().unwrap();
        assert_eq!(scenario["notice"].as_str().unwrap(), VOICE_NOTE);
        for (duration, expected) in [(seconds, &scenario["message"]), (seconds - 0.001, &scenario["shortRecording"]["message"])] {
            let (mut s, mut tx) = dictation_state();
            s.draft = TextEdit::new(&format!("{}\n", scenario["typed"].as_str().unwrap()));
            let at = s.draft.text.len();
            dictation_started(&mut s, at);
            s.dictation_fx.final_seconds = duration;
            apply_test_final(&mut s, scenario["transcript"].as_str().unwrap(), &mut tx);
            assert_eq!(s.draft.text, expected.as_str().unwrap());
            if duration >= seconds {
                let at = s.draft.text.len();
                dictation_started(&mut s, at);
                s.dictation_fx.final_seconds = duration;
                apply_test_final(&mut s, "again", &mut tx);
                assert_eq!(s.draft.text.matches(VOICE_NOTE).count(), 1);
            }
        }
        let (mut s, mut tx) = dictation_state();
        dictation_started(&mut s, 0);
        s.dictation_fx.final_seconds = seconds;
        apply_test_final(&mut s, "  ", &mut tx);
        assert!(s.draft.text.is_empty());
    }

    /// Nothing of a dictation may remain drawn or pending: the display is exactly the draft.
    fn assert_nothing_drawn(s: &State, why: &str) {
        assert!(s.dictation_fx.preview.is_none(), "{why}: a preview is still set");
        assert!(s.dictation_fx.anchor.is_none(), "{why}: an anchor is still set");
        assert!(s.dictation_fx.pending_final.is_none(), "{why}: a final is still pending");
        assert_eq!(dictation_display(s).text, s.draft.text, "{why}: the display differs from the draft");
    }

    #[test]
    fn a_full_dictation_cycle_leaves_the_transcript_once_and_nothing_drawn() {
        let (mut s, mut tx) = dictation_state();
        dictation_started(&mut s, 0);
        let generation = s.dictation_fx.generation;
        assert!(apply_partial(&mut s, generation, Some(&partial("hello"))));
        assert!(apply_partial(&mut s, generation, Some(&partial("hello world"))));
        assert_eq!(dictation_display(&s).text, "hello world");
        assert_eq!(s.draft.text, "", "a preview never enters the draft");
        s.voice.busy = true;
        apply_final(&mut s, generation, Ok(partial("hello world")), &mut tx);
        assert_eq!(s.draft.text, "hello world");
        assert!(!s.voice.busy);
        assert_nothing_drawn(&s, "after the final");
    }

    #[test]
    fn a_partial_that_arrives_after_typing_took_over_is_dropped() {
        let (mut s, mut tx) = dictation_state();
        dictation_started(&mut s, 0);
        let generation = s.dictation_fx.generation;
        s.dictation_fx.pacer.begin(1.0);
        assert!(apply_partial(&mut s, generation, Some(&partial("hello"))));
        s.dictation_fx.pacer.finish();
        // A second partial is in flight when the user types.
        s.dictation_fx.pacer.begin(2.0);
        s.dictation_fx.listening = true;
        let typed = KeyEvent { key: Key::Text("x".into()), mods: rune::Mods::default() };
        key(&mut s, &typed, &mut tx);
        s.draft.insert("x");
        assert_eq!(s.draft.text, "hellox", "the preview was committed once, then the typed letter");
        assert!(!apply_partial(&mut s, generation, Some(&partial("hello there"))), "the late partial is ignored");
        assert_nothing_drawn(&s, "after a late partial");
    }

    #[test]
    fn a_partial_that_arrives_after_an_empty_stop_or_escape_is_dropped() {
        let (mut s, _) = dictation_state();
        dictation_started(&mut s, 0);
        let generation = s.dictation_fx.generation;
        s.dictation_fx.pacer.begin(1.0);
        stop_dictation(&mut s);
        assert!(!apply_partial(&mut s, generation, Some(&partial("late words"))));
        assert_nothing_drawn(&s, "after stop");
        // A new recording is not touched by the old one's answer either.
        dictation_started(&mut s, 0);
        assert!(!apply_partial(&mut s, generation, Some(&partial("old words"))));
        assert!(s.dictation_fx.preview.is_none());
    }

    #[test]
    fn a_failed_or_empty_final_clears_the_preview() {
        for answer in [Err("boom".to_owned()), Ok(partial("  "))] {
            let (mut s, mut tx) = dictation_state();
            dictation_started(&mut s, 0);
            let generation = s.dictation_fx.generation;
            apply_partial(&mut s, generation, Some(&partial("hello")));
            apply_final(&mut s, generation, answer, &mut tx);
            assert_eq!(s.draft.text, "");
            assert_nothing_drawn(&s, "after a failed final");
        }
    }

    #[test]
    fn dictation_field_only_shows_before_live_text_and_finalization() {
        assert!(show_dictation_field(true, false, None));
        assert!(show_dictation_field(true, false, Some("  ")));
        assert!(!show_dictation_field(true, false, Some("hello")));
        assert!(!show_dictation_field(false, true, None));
        assert!(!show_dictation_field(false, false, None));
    }

    #[test]
    fn dictation_previews_are_a_transient_insertion() {
        let original = TextEdit::new("before  after");
        let shown = display_dictation(&original, Some("hello world"), Some(7));
        assert_eq!(shown.text, "before hello world after");
        assert_eq!(original.text, "before  after", "the canonical draft must not change");
        assert_eq!(display_dictation(&original, None, Some(7)).text, original.text);
        assert_eq!(display_dictation(&original, Some("   "), Some(7)).text, original.text);

        let end = TextEdit::new("hello");
        assert_eq!(display_dictation(&end, Some("world"), Some(5)).text, "hello world");
        let middle = TextEdit::new("a b");
        assert_eq!(display_dictation(&middle, Some("x"), Some(1)).text, "a x b");
    }

    #[test]
    fn previews_are_single_flight_and_need_four_tenths_new_audio() {
        let mut pacer = PreviewPacer::default();
        assert!(!pacer.can_request(0.399));
        assert!(pacer.begin(0.4));
        assert!(!pacer.begin(10.0), "never overlap a preview");
        pacer.finish();
        assert!(!pacer.can_request(0.799));
        assert!(pacer.can_request(0.8));
    }

    #[test]
    fn the_recording_anchor_follows_draft_edits() {
        assert_eq!(map_anchor(5, "hello world", "oh hello world"), 8);
        assert_eq!(map_anchor(5, "hello world", "hello brave world"), 5);
        assert_eq!(map_anchor(11, "hello world", "hello world!"), 11);
    }

    #[test]
    fn pasted_image_markers_are_space_separated() {
        let mut draft = TextEdit::new("");
        insert_marker(&mut draft, "[Image A]");
        insert_marker(&mut draft, "[Image B]");
        assert_eq!(draft.text, "[Image A] [Image B] ");
    }

    #[test]
    fn pasted_image_after_text_gets_a_leading_space() {
        let mut draft = TextEdit::new("hello");
        draft.set_caret(5);
        insert_marker(&mut draft, "[Image A]");
        assert_eq!(draft.text, "hello [Image A] ");
    }

    fn image_state(names: &[&str]) -> (State, Tx) {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        for (n, name) in names.iter().enumerate() {
            insert_marker(&mut s.draft, &format!("[{name}]"));
            s.images.push(Image { id: format!("id{n}"), name: (*name).to_owned(), data_url: String::new(), preview: None });
        }
        (s, Tx::default())
    }

    #[test]
    fn backspace_and_delete_remove_an_image_marker_and_its_attachment() {
        for (caret, k) in [(9, Key::Backspace), (10, Key::Backspace), (4, Key::Backspace), (0, Key::Delete), (4, Key::Delete)] {
            let (mut s, mut tx) = image_state(&["Image A"]);
            s.draft.insert("tail");
            s.draft.set_caret(caret);
            let ev = KeyEvent { key: k, mods: rune::Mods::default() };
            assert!(key(&mut s, &ev, &mut tx), "caret {caret}: the image key was not consumed");
            assert_eq!(s.draft.text, "tail", "caret {caret}");
            assert!(s.images.is_empty(), "caret {caret}: the attachment survived");
            assert_eq!(s.draft.range(), (0, 0), "caret {caret}: the caret did not land at the marker start");
        }
    }

    #[test]
    fn selection_deletion_reconciles_and_renames_the_remaining_image() {
        let (mut s, _) = image_state(&["Image A", "Image B"]);
        s.draft.insert("tail");
        s.draft.set_selection(0, 10);
        s.draft.insert("");
        reconcile_images(&mut s);
        assert_eq!(s.draft.text, "[Image A] tail");
        assert_eq!(s.images.len(), 1);
        assert_eq!(s.images[0].name, "Image A");
    }

    #[test]
    fn removing_either_of_two_images_keeps_the_renamed_marker_consistent() {
        let (mut first, _) = image_state(&["Image A", "Image B"]);
        remove_image(&mut first, "id0");
        assert_eq!(first.draft.text, "[Image A] ");
        assert_eq!(first.images.len(), 1);
        assert_eq!(first.images[0].name, "Image A");

        let (mut second, _) = image_state(&["Image A", "Image B"]);
        remove_image(&mut second, "id1");
        assert_eq!(second.draft.text, "[Image A] ");
        assert_eq!(second.images.len(), 1);
        assert_eq!(second.images[0].name, "Image A");
    }

    #[test]
    fn removing_an_image_leaves_no_double_space_and_renames() {
        let old = vec!["Image A".to_owned(), "Image B".to_owned()];
        assert_eq!(
            text_without_image("[Image A] [Image B] ", &old, 0),
            "[Image A] "
        );
    }

    #[test]
    fn base64_and_paste_labels() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
        assert_eq!(paste_label(&"x".repeat(800)), "[Pasted ~200 tokens]");
        assert_eq!(normalise("a\r\nb\tc\u{7}"), "a\nb    c");
    }

    #[test]
    fn slash_names_filter_only_while_the_draft_is_a_bare_slash_word() {
        let names = vec![
            ("model".to_owned(), "model.change", "Change model"),
            ("search".to_owned(), "session.search", "Search sessions"),
        ];
        assert_eq!(slash_items_in("/mo", &names).iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["model"]);
        assert!(slash_items_in("/model claude", &names).is_empty());
        assert!(slash_items_in("hello", &names).is_empty());
        assert!(slash_names().iter().any(|(n, id, _)| n == "model" && *id == "model.change"));
        let available = available_slash_names();
        assert!(available.iter().all(|(_, id, _)| crate::commands::by_id(id).is_some_and(|c| !crate::commands::not_available(c))));
        assert!(available.iter().any(|(n, id, _)| n == "btw" && *id == "session.btw"));
    }

    #[test]
    fn mentions_start_after_space_and_follow_the_caret() {
        assert_eq!(mention_token("see @src/ma", 11), Some((4, "src/ma".into())));
        assert_eq!(mention_token("@REA", 4), Some((0, "REA".into())));
        assert_eq!(mention_token("mail me@host", 12), None);
        assert_eq!(mention_token("@done rest", 10), None);
        assert_eq!(mention_token("!@not", 6), None);
    }

    #[test]
    fn mention_rows_rank_names_and_fall_back_to_the_pool() {
        let pool: Vec<String> = ["src/main.rs", "src/model.rs", "README.md", "docs/readme.md"]
            .iter().map(|s| (*s).to_owned()).collect();
        let rows = file_menu("rea", &[], Some(&pool));
        assert_eq!(rows[0], "README.md");
        assert!(rows.contains(&"docs/readme.md".to_owned()));
        let cache = vec![("see @".to_owned(), vec!["src/main.rs".to_owned(), "src/model.rs".to_owned()])];
        let hits = file_candidates(&cache, "see @").unwrap();
        assert_eq!(hits, ["src/main.rs", "src/model.rs"]);
        let narrowed = vec![("see @mo".to_owned(), vec!["src/model.rs".to_owned()])];
        assert_eq!(file_candidates(&narrowed, "see @mo").unwrap(), ["src/model.rs"]);
        assert!(file_candidates(&cache, "other @m").is_none());
        assert_eq!(file_menu("", &["a".to_owned()], None), ["a"]);
    }

    #[test]
    fn pending_selection_steps_inside_the_stack() {
        let input = |id: &str, mode: &str| Input { id: id.into(), mode: mode.into(), label: id.into(), text: String::new() };
        let items = vec![input("a", "queue"), input("b", "steer"), input("c", "queue")];
        assert_eq!(pending_step(&items, None, -1).as_deref(), Some("c"));
        assert_eq!(pending_step(&items, Some("c"), -1).as_deref(), Some("b"));
        assert_eq!(pending_step(&items, Some("b"), 1).as_deref(), Some("c"));
        assert_eq!(pending_step(&items, Some("c"), 1).as_deref(), Some("c"));
        assert_eq!(pending_step(&[], None, -1), None);
    }

    fn composer_state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "n", "created": 1.0, "path": "/tmp/n"}],
            "sessions": [{"id": "s", "project_id": "p", "title": "T", "status": "busy", "model": "x/m", "agent": "build"}],
            "running": [], "approvals": [], "questions": []
        }));
        s.model.select(Some("s".into()));
        s
    }

    #[test]
    fn draft_caret_and_selection_survive_stream_activity_and_reconnect() {
        let mut s = composer_state();
        s.draft = TextEdit::new("keep this draft");
        s.draft.anchor = 5;
        s.draft.focus = 9;
        s.draft.focused = true;
        let before = (s.draft.text.clone(), s.draft.anchor, s.draft.focus, s.draft.focused);
        let mut tx = Tx::default();
        let events = [
            json!({"type": "message.delta", "session_id": "s", "data": {"text": "streaming"}}),
            json!({"type": "session.status", "session_id": "s", "data": {"status": "busy"}}),
            json!({"type": "activity.updated", "session_id": "s", "data": {}}),
        ];
        for ev in events { crate::app::on_sync(&mut s, net::SyncMsg::Event(ev), &mut tx); }
        crate::app::on_sync(&mut s, net::SyncMsg::Offline("down".into()), &mut tx);
        crate::app::on_sync(&mut s, net::SyncMsg::Reconnecting { attempt: 1, retry_in: 0.5, reason: "x".into() }, &mut tx);
        crate::app::on_sync(&mut s, net::SyncMsg::Live(Some("stream-2".into())), &mut tx);
        assert_eq!((s.draft.text.clone(), s.draft.anchor, s.draft.focus, s.draft.focused), before);
    }

    fn pending(id: &str, mode: &str, text: &str) -> Input {
        Input { id: id.into(), mode: mode.into(), label: text.into(), text: text.into() }
    }

    #[test]
    fn edit_restores_the_text_and_keeps_the_input_in_the_stack_with_its_id_and_mode() {
        let mut s = composer_state();
        s.inputs.by_session.insert("s".into(), (vec![pending("inp1", "steer", "fix the bug")], false));
        input_action(&mut s, "inp1", "edit");
        assert_eq!(s.draft.text, "fix the bug");
        assert_eq!(s.editing, Some(Editing { session: "s".into(), id: "inp1".into() }));
        // The stack row stays (nothing was DELETEd), so mode, id and attachments remain Core's.
        let (items, _) = &s.inputs.by_session["s"];
        assert_eq!((items[0].id.as_str(), items[0].mode.as_str()), ("inp1", "steer"));
        s.draft.clear();
        s.editing = None;
        s.draft = TextEdit::new("typed");
        input_action(&mut s, "inp1", "edit");
        assert!(s.editing.is_none(), "an edit never overwrites a draft in progress");
        assert_eq!(s.draft.text, "typed");
    }

    #[test]
    fn input_text_excludes_image_markers_and_collapsed_pastes() {
        let item = json!({"id": "i", "mode": "queue", "parts": [
            {"type": "text", "text": "look [Image A]"}, {"type": "text", "text": "[Image A]"},
            {"type": "text", "text": "BIG PASTE", "collapsed": true}, {"type": "image", "data_url": "data:x"}]});
        assert_eq!(input_of(&item).unwrap().text, "look [Image A]");
    }

    #[test]
    fn an_input_dispatched_during_an_edit_keeps_the_text_as_an_unsent_draft() {
        let mut s = composer_state();
        s.inputs.by_session.insert("s".into(), (vec![pending("inp1", "steer", "fix the bug")], false));
        input_action(&mut s, "inp1", "edit");
        s.draft.replace_text("fix the bug properly");
        edit_dispatched(&mut s, "s");
        assert!(s.editing.is_none());
        assert_eq!(s.draft.text, "fix the bug properly", "the edited text stays in the composer");
        assert!(s.alerts.toasts.iter().any(|t| t.text.contains("already sent")), "the user is told it was sent");
        assert!(!s.sending, "nothing was sent again");
    }

    #[test]
    fn recall_walks_history_and_returns_to_the_draft() {
        let entries = vec!["newer".to_owned(), "older".to_owned()];
        let mut recall = None;
        assert_eq!(recall_step(&entries, "draft", &mut recall, true).as_deref(), Some("newer"));
        assert_eq!(recall_step(&entries, "newer", &mut recall, true).as_deref(), Some("older"));
        assert_eq!(recall_step(&entries, "older", &mut recall, true).as_deref(), Some("older"));
        assert_eq!(recall_step(&entries, "older", &mut recall, false).as_deref(), Some("newer"));
        assert_eq!(recall_step(&entries, "newer", &mut recall, false).as_deref(), Some("draft"));
        assert_eq!(recall_step(&entries, "draft", &mut recall, false), None);
        assert_eq!(recall_step(&[], "draft", &mut recall, true), None);
    }

    #[test]
    fn composer_content_includes_live_dictation_and_returns_to_empty() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        crate::app::on_sync(&mut s, net::SyncMsg::Live(Some("stream".into())), &mut rune::Tx::default());
        assert!(!has_send_content(&s));
        s.draft = TextEdit::new("hello");
        assert!(has_send_content(&s));
        assert!(can_send(&s));
        s.draft.clear();
        set_test_listening(&mut s, true);
        assert!(has_send_content(&s));
        assert!(can_send(&s));
        set_test_preview(&mut s, 0, "spoken words");
        assert!(can_send(&s));
        s.send_after_dictation = Some("send".into());
        assert!(!can_send(&s));
        s.send_after_dictation = None;
        set_test_listening(&mut s, false);
        s.dictation_fx.reset();
        assert!(!has_send_content(&s));
    }

    #[test]
    fn offline_and_reconnecting_disable_send_and_recover_on_live() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.draft = TextEdit::new("hello");

        assert!(!can_send(&s));
        assert_eq!(placeholder(&s, true, false), "Connecting to Core…");

        crate::app::on_sync(&mut s, net::SyncMsg::Live(Some("stream-1".into())), &mut rune::Tx::default());
        assert!(s.is_live());
        assert!(can_send(&s));
        assert_eq!(placeholder(&s, true, false), "Type a message…");

        crate::app::on_sync(
            &mut s,
            net::SyncMsg::Reconnecting { attempt: 1, retry_in: 0.5, reason: "stream broke".into() },
            &mut rune::Tx::default(),
        );
        assert!(!s.is_live());
        assert!(!can_send(&s));
        assert_eq!(s.connection_status(), Some(("reconnecting", "Offline — reconnecting…")));
        assert_eq!(placeholder(&s, true, false), "Offline — reconnecting…");

        crate::app::on_sync(&mut s, net::SyncMsg::Offline("Core unreachable".into()), &mut rune::Tx::default());
        assert!(!can_send(&s));
        assert_eq!(s.connection_status(), Some(("offline", "Core is offline: read-only")));
        assert_eq!(placeholder(&s, true, false), "Core is offline: read-only");

        crate::app::on_sync(&mut s, net::SyncMsg::Live(Some("stream-2".into())), &mut rune::Tx::default());
        assert!(s.is_live());
        assert!(can_send(&s));
        assert_eq!(s.connection_status(), None);
        assert_eq!(placeholder(&s, true, false), "Type a message…");
    }

    #[test]
    fn placeholder_names_the_general_agent_of_the_selected_conversation() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        crate::app::on_sync(&mut s, net::SyncMsg::Live(Some("stream".into())), &mut rune::Tx::default());
        s.model.apply_general_agents(&json!({
            "agents": [{"id":"annie","name":"Annie","description":"Everyday things","toolboxes":["web"]}], "problems": []
        }));
        s.model.apply_snapshot(&json!({
            "watermark": {"generation":"g","head":1}, "projects": [],
            "sessions": [{"id":"m2","project_id":null,"kind":"manager","general_agent":"annie","title":"Annie","status":"idle","created":1.0,"updated":1.0}],
            "running": [], "approvals": [], "questions": []
        }));
        s.model.select(Some("m2".into()));
        assert_eq!(placeholder(&s, true, false), "Message Annie");
        assert_eq!(placeholder(&s, true, true), "Message Annie");
    }

    #[test]
    fn removed_pending_parts_are_restored_above_the_draft_with_images_and_pastes() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.draft = TextEdit::new("current draft");
        let parts = vec![
            json!({"type": "text", "text": "queued text"}),
            json!({"type": "text", "text": "a pasted block", "collapsed": true}),
            json!({"type": "text", "text": "[Image A]"}),
            json!({"type": "image", "name": "restored.png", "data_url": "data:image/png;base64,AA=="}),
        ];
        restore_pending_parts(&mut s, &parts);
        assert_eq!(s.draft.text, "queued text\n[Pasted ~3 tokens]\ncurrent draft");
        assert_eq!(s.pastes.len(), 1);
        assert_eq!(s.pastes[0].marker, "[Pasted ~3 tokens]");
        assert_eq!(s.images.len(), 1);
        assert_eq!(s.images[0].name, "restored.png");
        assert_eq!(s.images[0].data_url, "data:image/png;base64,AA==", "the image marker alone is not restored as text");
    }

    fn paste_state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        State::new(app.handle())
    }

    fn clip(t: &str) -> ClipboardContent { ClipboardContent::new(t) }

    #[test]
    fn large_paste_collapses_and_repeat_expands() {
        let mut s = paste_state();
        let mut tx = Tx::default();
        let big = "x".repeat(600);
        assert!(on_paste(&mut s, &clip(&big), &mut tx));
        assert_eq!(s.draft.text, "[Pasted ~150 tokens]");
        assert!(on_paste(&mut s, &clip(&big), &mut tx));
        assert_eq!(s.draft.text, big);
        assert!(s.pastes.is_empty());
        assert_eq!(s.draft.range(), (600, 600));
        assert!(on_paste(&mut s, &clip(&big), &mut tx));
        assert!(s.draft.text.ends_with("[Pasted ~150 tokens]"), "a third paste collapses again");
        assert_eq!(s.pastes.len(), 1);
        s.draft.undo();
        assert!(s.draft.text.starts_with(&big), "undo steps back");
    }

    #[test]
    fn image_attachment_is_rejected_with_notice_while_a_desktop_question_waits() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.view = Some(crate::model::View { session_id: "s".into(), loaded: true, ..Default::default() });
        s.model.questions.insert("q".into(), crate::model::Question {
            id: "q".into(), session_id: "s".into(), call_id: String::new(),
            items: vec![crate::model::QuestionItem { id: "x".into(), question: "Why?".into(), multiple: false, options: Vec::new() }],
        });
        add_image(&mut s, "pasted.png".into(), "image/png", &[1, 2, 3]);
        assert!(s.images.is_empty());
        assert!(s.notice.as_deref().is_some_and(|n| n.contains("Images cannot be attached to a question answer")));
    }

    #[test]
    fn repeating_a_paste_reveals_its_marker_wherever_the_cursor_is() {
        let mut s = paste_state();
        let mut tx = Tx::default();
        let big = "y".repeat(600);
        assert!(on_paste(&mut s, &clip(&big), &mut tx));
        s.draft.insert(" and more");
        s.draft.set_caret(0);
        assert!(on_paste(&mut s, &clip(&big), &mut tx));
        assert_eq!(s.draft.text, format!("{big} and more"));
        assert_eq!(s.draft.range(), (600, 600));
        // With a selection a new marker is inserted instead.
        let other = "z".repeat(600);
        assert!(on_paste(&mut s, &clip(&other), &mut tx));
        let len = s.draft.text.len();
        s.draft.set_selection(0, len);
        assert!(on_paste(&mut s, &clip(&other), &mut tx));
        assert_eq!(s.pastes.len(), 2);
    }

    #[test]
    fn quote_block_formats_lines_and_drops_outer_blank_lines() {
        assert_eq!(quote_block("one line").as_deref(), Some("> one line"));
        assert_eq!(quote_block("First paragraph.\n\nSecond paragraph.").as_deref(),
            Some("> First paragraph.\n>\n> Second paragraph."));
        assert_eq!(quote_block("    fn main() {\n        go();\n    }").as_deref(),
            Some(">     fn main() {\n>         go();\n>     }"));
        assert_eq!(quote_block("> already quoted").as_deref(), Some("> > already quoted"));
        assert_eq!(quote_block("a\r\nb\rc").as_deref(), Some("> a\n> b\n> c"));
        assert_eq!(quote_block("\n \nfirst\nsecond\n\n").as_deref(), Some("> first\n> second"));
        assert_eq!(quote_block(" \n\t\n"), None);
    }

    #[test]
    fn append_quote_layout_and_one_undo() {
        let mut s = paste_state();
        assert!(append_quote(&mut s, "First paragraph.\n\nSecond paragraph."));
        assert_eq!(s.draft.text, "> First paragraph.\n>\n> Second paragraph.\n\n");
        assert_eq!(s.draft.range(), (s.draft.text.len(), s.draft.text.len()));
        s.draft.undo();
        assert_eq!(s.draft.text, "", "one undo removes the quote");

        let mut s = paste_state();
        s.draft.replace_text_recorded("Check this");
        assert!(append_quote(&mut s, "Quoted."));
        assert_eq!(s.draft.text, "Check this\n\n> Quoted.\n\n");
        s.draft.undo();
        assert_eq!(s.draft.text, "Check this", "one undo removes the quote and keeps the draft");
    }

    #[test]
    fn stacked_quotes_have_one_blank_line_between_them() {
        let mut s = paste_state();
        assert!(append_quote(&mut s, "One."));
        assert!(append_quote(&mut s, "Two."));
        assert_eq!(s.draft.text, "> One.\n\n> Two.\n\n");
        assert_eq!(s.draft.range(), (s.draft.text.len(), s.draft.text.len()));
        s.draft.undo();
        assert_eq!(s.draft.text, "> One.\n\n", "the second quote is one undo step");
        assert!(!append_quote(&mut s, "  \n "));
        assert_eq!(s.draft.text, "> One.\n\n", "whitespace adds nothing");
    }

    #[test]
    fn quoting_keeps_images_and_collapsed_pastes() {
        let mut s = paste_state();
        let mut tx = Tx::default();
        let big = "x".repeat(600);
        assert!(on_paste(&mut s, &clip(&big), &mut tx));
        add_image(&mut s, "shot.png".into(), "image/png", &[1, 2, 3]);
        assert_eq!(s.images.len(), 1);
        assert_eq!(s.images[0].name, "Image A");
        let before = s.draft.text.clone();
        assert!(before.starts_with("[Pasted ~150 tokens]"), "{before:?}");
        assert!(append_quote(&mut s, "quoted reply"));
        assert_eq!(s.draft.text, format!("{before}\n\n> quoted reply\n\n"));
        assert_eq!(s.pastes.len(), 1, "the collapsed paste survives");
        assert_eq!(s.pastes[0].marker, "[Pasted ~150 tokens]");
        assert_eq!(s.images.len(), 1, "the image attachment survives");
        assert_eq!(s.images[0].name, "Image A");
        assert_eq!(s.images[0].data_url, "data:image/png;base64,AQID");
    }

    #[test]
    fn slash_aliases_from_the_manifest_are_offered() {
        let names = slash_names();
        assert!(names.iter().any(|(name, id, _)| name == "compact" && *id == "session.handoff"));
        assert!(names.iter().any(|(name, id, _)| name == "handoff" && *id == "session.handoff"));
        assert_eq!(slash_items_in("/han", &names).iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["handoff"]);
    }

    #[test]
    fn a_send_waits_for_the_final_dictation_transcript() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        crate::app::on_sync(&mut s, net::SyncMsg::Live(Some("stream-1".into())), &mut rune::Tx::default());
        s.draft = TextEdit::new("hello");
        s.voice.busy = true;
        let mut tx = rune::Tx::default();
        send(&mut s, "send", &mut tx);
        assert_eq!(s.send_after_dictation.as_deref(), Some("send"));
        assert_eq!(s.draft.text, "hello", "the draft stays until the transcript commits");
        assert!(!s.sending, "nothing is posted while dictation finishes");
        // A second press does not replace the mode already waiting.
        send(&mut s, "queue", &mut tx);
        assert_eq!(s.send_after_dictation.as_deref(), Some("send"));
    }

    fn optimistic() -> Value {
        serde_json::from_str(nexus_interface::scenarios::get("optimistic-send").expect("optimistic-send scenario")).unwrap()
    }

    fn live_state(session: &str) -> (State, Tx) {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        let mut tx = Tx::default();
        crate::app::on_sync(&mut s, net::SyncMsg::Live(Some("stream-1".into())), &mut tx);
        s.model.sessions.insert(session.to_owned(), crate::model::Session { id: session.to_owned(), ..Default::default() });
        s.model.view = Some(crate::model::View { session_id: session.to_owned(), loaded: true, ..Default::default() });
        (s, tx)
    }

    fn scenario_images(send: &Value) -> Vec<Image> {
        send["images"].as_array().into_iter().flatten().map(|i| Image {
            id: i["id"].as_str().unwrap_or_default().to_owned(),
            name: i["name"].as_str().unwrap_or_default().to_owned(),
            data_url: i["data_url"].as_str().unwrap_or_default().to_owned(),
            preview: None,
        }).collect()
    }

    #[test]
    fn a_send_shows_the_scenario_row_immediately_and_message_added_replaces_it() {
        let scenario = optimistic();
        let session = scenario["session"].as_str().unwrap();
        let (mut s, mut tx) = live_state(session);
        let send_spec = &scenario["send"];
        s.draft = TextEdit::new(send_spec["text"].as_str().unwrap());
        s.images = scenario_images(send_spec);
        send(&mut s, "send", &mut tx);

        let rows = &s.pending_rows[session];
        assert_eq!(rows.len(), 1, "the local row is there before Core answers");
        let pending = &rows[0];
        assert_eq!(pending.kind, PendingKind::Send);
        assert_eq!(pending.text, "Please inspect ", "the image marker becomes a thumbnail, as on a confirmed row");
        assert_eq!(pending.images.len(), 1);
        assert_eq!(pending.images[0].name, "Image A");
        assert_eq!(SENDING_NOTE, scenario["sending_note"].as_str().unwrap(), "the note is the shared wording");
        let rendered = crate::rows::pending_row(pending);
        let crate::rows::Row::Pending { key, text, note, .. } = &rendered else { panic!("not a pending row") };
        assert_eq!(key, &pending.key);
        assert_eq!(text, &pending.text);
        assert_eq!(note, SENDING_NOTE);
        assert!(s.model.view.as_ref().unwrap().messages.is_empty(), "a local row never enters model context");

        // Another session's confirmation leaves it alone.
        let confirmation = &send_spec["confirmation"];
        let data = &confirmation["data"];
        settle_pending_row(&mut s, "message.added", Some(scenario["other_session"].as_str().unwrap()), data);
        assert_eq!(s.pending_rows[session].len(), 1);
        // A reply is not the user's message either.
        settle_pending_row(&mut s, "message.added", Some(session), &json!({"role": "assistant"}));
        assert_eq!(s.pending_rows[session].len(), 1);
        // Core's own user message replaces it.
        settle_pending_row(&mut s, "message.added", Some(session), data);
        assert!(!s.pending_rows.contains_key(session));
        // The replacement is idempotent: a second identical event changes nothing.
        settle_pending_row(&mut s, "message.added", Some(session), data);
        assert!(!s.pending_rows.contains_key(session));
    }

    #[test]
    fn steer_and_queue_rows_wait_for_input_added_and_keep_fifo_order() {
        let scenario = optimistic();
        let session = scenario["session"].as_str().unwrap();
        let (mut s, mut tx) = live_state(session);
        s.model.running.insert(session.to_owned());

        let steer = &scenario["steer"];
        s.draft = TextEdit::new(steer["text"].as_str().unwrap());
        send(&mut s, "steer", &mut tx);
        s.sending = false;
        assert_eq!(s.pending_rows[session][0].kind, PendingKind::Input);
        let confirmation = &steer["confirmation"];
        settle_pending_row(&mut s, "input.added", Some(scenario["other_session"].as_str().unwrap()), &confirmation["data"]);
        assert_eq!(s.pending_rows[session].len(), 1, "other sessions' input rows are untouched");
        settle_pending_row(&mut s, "input.added", Some(session), &confirmation["data"]);
        assert!(!s.pending_rows.contains_key(session));

        // Two queued rows are replaced oldest first.
        let queue = &scenario["queue"];
        for text in [queue["text"].as_str().unwrap(), "a second queued message"] {
            s.draft = TextEdit::new(text);
            send(&mut s, "queue", &mut tx);
            s.sending = false;
        }
        let keys: Vec<String> = s.pending_rows[session].iter().map(|p| p.key.clone()).collect();
        assert_eq!(keys.len(), 2);
        assert_eq!(s.pending_rows[session][1].text, "a second queued message");
        settle_pending_row(&mut s, "message.added", Some(session), &json!({"role": "user"}));
        assert_eq!(s.pending_rows[session].len(), 2, "a send confirmation does not consume a queued row");
        settle_pending_row(&mut s, "input.added", Some(session), &queue["confirmation"]["data"]);
        assert_eq!(s.pending_rows[session].len(), 1);
        assert_eq!(s.pending_rows[session][0].key, keys[1], "the first row went first");
        settle_pending_row(&mut s, "input.added", Some(session), &queue["confirmation"]["data"]);
        assert!(!s.pending_rows.contains_key(session));
    }

    #[test]
    fn a_failed_post_removes_the_row_and_restores_the_draft_and_attachments() {
        let scenario = optimistic();
        let session = scenario["session"].as_str().unwrap();
        let (mut s, mut tx) = live_state(session);
        let failure = &scenario["failure"];
        s.draft = TextEdit::new(failure["text"].as_str().unwrap());
        s.images = scenario_images(&scenario["send"]);
        let (kept_images, kept_pastes) = (s.images.clone(), s.pastes.clone());
        send(&mut s, "send", &mut tx);
        let pending = s.pending_rows[session][0].clone();
        assert!(s.draft.text.is_empty(), "the draft cleared when the row appeared");

        restore_failed_send(&mut s, session, &pending.key, scenario["failure"]["text"].as_str().unwrap().to_owned(),
            kept_pastes, kept_images, failure["error"].as_str().unwrap());
        assert!(!s.pending_rows.contains_key(session));
        assert_eq!(s.draft.text, failure["text"].as_str().unwrap(), "the text returns to the empty composer");
        assert_eq!(s.images.len(), 1, "the attachments return too");
        assert_eq!(s.notice.as_deref(), Some(failure["error"].as_str().unwrap()), "the existing error notice shows");

        // A composer that is no longer empty keeps what the user typed, then gets the failed text.
        s.draft = TextEdit::new("typed since");
        restore_failed_send(&mut s, session, "missing", "old".into(), Vec::new(), Vec::new(), "offline");
        assert_eq!(s.draft.text, "typed since\n\nold", "newer text stays first and the failed text is kept");
    }

    #[test]
    fn the_sync_handler_uses_core_events_to_replace_local_rows() {
        let scenario = optimistic();
        let session = scenario["session"].as_str().unwrap();
        let (mut s, mut tx) = live_state(session);
        s.draft = TextEdit::new(scenario["send"]["text"].as_str().unwrap());
        s.images = scenario_images(&scenario["send"]);
        send(&mut s, "send", &mut tx);
        assert_eq!(s.pending_rows[session].len(), 1);
        crate::app::on_sync(&mut s, net::SyncMsg::Event(scenario["send"]["confirmation"].clone()), &mut tx);
        assert!(!s.pending_rows.contains_key(session), "the stream's confirmation replaces the row");

        s.sending = false;
        s.model.running.insert(session.to_owned());
        s.draft = TextEdit::new(scenario["queue"]["text"].as_str().unwrap());
        send(&mut s, "queue", &mut tx);
        assert_eq!(s.pending_rows[session][0].kind, PendingKind::Input);
        crate::app::on_sync(&mut s, net::SyncMsg::Event(scenario["queue"]["confirmation"].clone()), &mut tx);
        assert!(!s.pending_rows.contains_key(session), "the queued input's event replaces its row");
    }

    #[test]
    fn a_confirmed_send_moves_the_prompt_anchor_to_the_message_id() {
        let scenario = optimistic();
        let session = scenario["session"].as_str().unwrap();
        let (mut s, mut tx) = live_state(session);
        s.draft = TextEdit::new(scenario["send"]["text"].as_str().unwrap());
        s.images = scenario_images(&scenario["send"]);
        send(&mut s, "send", &mut tx);
        assert!(s.prompt_anchors[session].key.starts_with("pending:"), "anchors the local row");
        let confirmation = scenario["send"]["confirmation"].clone();
        let id = confirmation["data"]["id"].as_str().expect("confirmation id").to_owned();
        crate::app::on_sync(&mut s, net::SyncMsg::Event(confirmation), &mut tx);
        assert_eq!(s.prompt_anchors[session].key, id, "the anchor follows the confirmed message");
    }

    fn first_turn_bundle(n: i64) -> Value {
        let messages: Vec<Value> = (1..=n).map(|i| json!({"id": format!("msg_{i}"), "seq": i, "role": "user",
            "created": 1.0, "parts": [{"type": "text", "text": "same"}]})).collect();
        let turns: Vec<Value> = (1..=n).map(|i| json!({"id": format!("trn_{i}"), "start_seq": i - 1, "status": "running"})).collect();
        json!({"messages": messages, "turns": turns})
    }

    fn send_same(s: &mut State, tx: &mut Tx, session: &str) -> String {
        s.sending = false;
        s.pending.clear();
        s.draft = TextEdit::new("same");
        send(s, "send", tx);
        s.pending_rows[session].last().unwrap().key.clone()
    }

    #[test]
    fn history_and_the_202_settle_the_row_in_either_order_without_the_live_event() {
        for history_first in [true, false] {
            let (mut s, mut tx) = live_state("s");
            let key = send_same(&mut s, &mut tx, "s");
            let answer = json!({"status": "busy", "turn_id": "trn_1"});
            if !history_first {
                accept_prompt(&mut s, "s", &key, &answer);
                assert_eq!(s.pending_rows["s"].len(), 1, "no gap: the row stays until the message is loaded");
            }
            s.model.apply_history("s", &first_turn_bundle(1));
            reconcile_pending_rows(&mut s, "s");
            if history_first {
                assert_eq!(s.pending_rows["s"].len(), 1, "nothing yet says this message is the row's");
                accept_prompt(&mut s, "s", &key, &answer);
            }
            assert!(!s.pending_rows.contains_key("s"), "history_first={history_first}");
            assert_eq!(s.prompt_anchors["s"].key, "msg_1");
        }
    }

    #[test]
    fn a_late_live_event_does_not_settle_the_next_identical_send() {
        let (mut s, mut tx) = live_state("s");
        let first = send_same(&mut s, &mut tx, "s");
        s.model.apply_history("s", &first_turn_bundle(1));
        accept_prompt(&mut s, "s", &first, &json!({"turn_id": "trn_1"}));
        let second = send_same(&mut s, &mut tx, "s");
        accept_prompt(&mut s, "s", &second, &json!({"turn_id": "trn_2"}));
        assert_eq!(s.pending_rows["s"].len(), 1, "the first message is not the second's");
        let data = first_turn_bundle(1)["messages"][0].clone();
        crate::app::on_sync(&mut s, net::SyncMsg::Event(json!({"type": "message.added", "session_id": "s", "data": data})), &mut tx);
        assert_eq!(s.pending_rows["s"][0].key, second, "one row per unconfirmed message");
        s.model.apply_history("s", &first_turn_bundle(2));
        reconcile_pending_rows(&mut s, "s");
        assert!(!s.pending_rows.contains_key("s"));
    }

    #[test]
    fn another_inputs_confirmation_leaves_an_accepted_queued_row() {
        let (mut s, mut tx) = live_state("s");
        s.model.running.insert("s".to_owned());
        s.model.sessions.get_mut("s").unwrap().status = "busy".into();
        s.draft = TextEdit::new("same");
        send(&mut s, "queue", &mut tx);
        let key = s.pending_rows["s"][0].key.clone();
        accept_prompt(&mut s, "s", &key, &json!({"input_id": "inp_mine"}));
        let added = |id: &str| net::SyncMsg::Event(json!({"type": "input.added", "session_id": "s", "data": {"id": id}}));
        crate::app::on_sync(&mut s, added("inp_other"), &mut tx);
        assert_eq!(s.pending_rows["s"].len(), 1);
        crate::app::on_sync(&mut s, added("inp_mine"), &mut tx);
        assert!(!s.pending_rows.contains_key("s"));
    }

    #[test]
    fn the_202_decides_the_kind_whether_the_event_comes_before_or_after_it() {
        // Core never answers a mode with the other shape today; the row follows the answer anyway.
        for (guess, turn) in [("queue", true), ("send", false)] {
            for event_first in [true, false] {
                let (mut s, mut tx) = live_state("s");
                if guess == "queue" {
                    s.model.sessions.get_mut("s").unwrap().status = "busy".into();
                }
                s.draft = TextEdit::new("same");
                send(&mut s, guess, &mut tx);
                let key = s.pending_rows["s"][0].key.clone();
                let answer = if turn { json!({"turn_id": "trn_1"}) } else { json!({"input_id": "inp_1"}) };
                let events = if turn {
                    vec![json!({"type": "session.status", "session_id": "s", "data": {"status": "busy", "turn_id": "trn_1"}}),
                        json!({"type": "message.added", "session_id": "s", "data": first_turn_bundle(1)["messages"][0]})]
                } else {
                    vec![json!({"type": "input.added", "session_id": "s", "data": {"id": "inp_1"}})]
                };
                if !event_first { accept_prompt(&mut s, "s", &key, &answer); }
                for e in events { crate::app::on_sync(&mut s, net::SyncMsg::Event(e), &mut tx); }
                if event_first { accept_prompt(&mut s, "s", &key, &answer); }
                assert!(!s.pending_rows.contains_key("s"), "{guess} event_first={event_first}");
            }
        }
    }

    #[test]
    fn a_turn_summary_settles_a_row_whose_turn_was_unknown() {
        let (mut s, mut tx) = live_state("s");
        let key = send_same(&mut s, &mut tx, "s");
        let mut bundle = first_turn_bundle(1);
        let turn = bundle["turns"][0].clone();
        bundle["turns"] = json!([]);
        s.model.apply_history("s", &bundle);
        accept_prompt(&mut s, "s", &key, &json!({"turn_id": "trn_1"}));
        assert_eq!(s.pending_rows["s"].len(), 1);
        crate::app::on_sync(&mut s, net::SyncMsg::Event(json!({"type": "turn.summary", "session_id": "s", "data": turn})), &mut tx);
        assert!(!s.pending_rows.contains_key("s"));
    }

    #[test]
    fn a_snapshot_clears_local_rows() {
        let scenario = optimistic();
        let session = scenario["session"].as_str().unwrap();
        let (mut s, mut tx) = live_state(session);
        s.draft = TextEdit::new(scenario["send"]["text"].as_str().unwrap());
        s.images = scenario_images(&scenario["send"]);
        send(&mut s, "send", &mut tx);
        assert_eq!(s.pending_rows[session].len(), 1);
        s.model.generation = Some("gen-before".into());
        crate::app::on_sync(&mut s, net::SyncMsg::Snapshot(json!({
            "watermark": {"generation": "gen-after", "head": 1},
            "projects": [], "sessions": [], "approvals": [], "questions": [], "running": []
        })), &mut tx);
        assert!(s.pending_rows.is_empty(), "the snapshot holds the truth");
    }
}
