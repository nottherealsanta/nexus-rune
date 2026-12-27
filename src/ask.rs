//! An agent's question card, as the TUI works it (`nexus-tui` `app.rs`, `ask_*`): one question per
//! page, the keys first, a review page before a multi-question reply is sent, and a lone question
//! answered in one step. The card itself is drawn by `ask_ui`.

use std::collections::HashMap;

use rune::{Key, KeyEvent, TextEdit, Tx};
use serde_json::{Value, json};

use crate::alerts::Level;
use crate::app::State;
use crate::model::{Question, QuestionItem};
use crate::net;

/// One question's in-progress answer. It survives page changes, so Back can revisit a question
/// and the review can show what was written.
#[derive(Clone, Default)]
pub struct Pick {
    /// The highlighted option.
    pub cursor: usize,
    /// Ticked option indices (multi-select) or the single picked option.
    pub chosen: Vec<usize>,
    /// The custom answer: "Add context…" beside options, the whole answer without any.
    pub input: TextEdit,
}

/// Answers collected so far for one `ask` request.
#[derive(Clone, Default)]
pub struct Draft {
    pub picks: Vec<Pick>,
    /// `0..items` is a question; `items` is the review page (only with two or more questions).
    pub page: usize,
}

#[derive(Default)]
pub struct Asks {
    pub drafts: HashMap<String, Draft>,
    /// The ordinary composer and attachments, parked while the desktop answers a question.
    pub normal_draft: Option<NormalComposer>,
    /// Long text-paste payloads for desktop question answers, expanded before the answer POST.
    pub question_pastes: HashMap<String, Vec<crate::compose::Paste>>,
    /// Question owning a dictation capture, even if another card becomes current before it ends.
    pub dictation_question: Option<String>,
    /// The request that last took the keys, so a card takes them once each time it comes into view.
    seen: Option<String>,
    /// The request whose card had focus last frame: when it is answered, focus moves on.
    focused: Option<String>,
}

pub struct NormalComposer {
    pub draft: TextEdit,
    pub pastes: Vec<crate::compose::Paste>,
    pub images: Vec<crate::compose::Image>,
}

pub(crate) fn restore_normal_composer(s: &mut State) {
    if let Some(normal) = s.asks.normal_draft.take() {
        s.draft = normal.draft;
        s.pastes = normal.pastes;
        s.images = normal.images;
    }
}

/// Before the selected session changes: if a question holds the composer, move its text into that
/// question's answer and give the session its own draft and attachments back, so neither is stashed
/// or collected under the other's owner. A dictation in flight still targets the live composer.
pub(crate) fn release(s: &mut State) -> bool {
    if crate::compose::dictation_pending(s) || crate::compose::dictation_listening(s) { return false; }
    let Some(qid) = s.asks.seen.take() else { return false };
    // A reply in flight has already moved its answer out of the composer.
    if let Some(q) = question(s, &qid).filter(|_| !s.answering.contains(&qid)) {
        let at = page_of(s, &q);
        if at < q.items.len() {
            let mut input = std::mem::take(&mut s.draft);
            input.focused = false;
            draft_mut(s, &q).picks[at].input = input;
        } else {
            append_review_details(s, &q, q.items.len() - 1);
        }
    }
    s.draft.clear();
    s.asks.dictation_question = None;
    restore_normal_composer(s);
    true
}

/// Why `Enter` on a page of `item` is not ready to go on, if it is not.
pub fn problem(item: &QuestionItem, pick: &Pick) -> Option<&'static str> {
    let selected = pick.chosen.iter().filter(|i| **i < item.options.len()).count();
    let typed = !pick.input.text.trim().is_empty();
    if item.options.is_empty() {
        if !typed { return Some("Type your answer in the question card"); }
    } else if item.multiple {
        if selected == 0 && !typed { return Some("Pick at least one option (space or enter)"); }
    } else {
        if selected > 1 { return Some("This question takes one option"); }
        if selected == 0 && !typed { return Some("Pick an option with up/down and enter, or type an answer"); }
    }
    None
}

/// The complete reply, in question order.
pub fn answers(q: &Question, picks: &[Pick]) -> Vec<Value> {
    q.items.iter().enumerate().map(|(i, item)| {
        let pick = picks.get(i).cloned().unwrap_or_default();
        let mut chosen: Vec<usize> = pick.chosen.iter().copied().filter(|i| *i < item.options.len()).collect();
        chosen.sort_unstable();
        chosen.dedup();
        let selected: Vec<&str> = chosen.iter().map(|i| item.options[*i].id.as_str()).collect();
        let text = pick.input.text.trim();
        json!({"question_id": item.id, "selected": selected, "text": if text.is_empty() { Value::Null } else { Value::from(text) }})
    }).collect()
}

pub(crate) fn expand_question_pastes(s: &State, qid: &str, picks: &mut [Pick]) {
    let Some(pastes) = s.asks.question_pastes.get(qid) else { return };
    for paste in pastes {
        for pick in picks.iter_mut() {
            if pick.input.text.contains(&paste.marker) {
                pick.input.replace_text(pick.input.text.replace(&paste.marker, &paste.text));
            }
        }
    }
}

/// The selected option labels and free text of one answer, as the review shows them.
pub fn pick_text(item: &QuestionItem, pick: &Pick) -> Option<String> {
    let mut parts: Vec<String> = pick.chosen.iter().filter_map(|i| item.options.get(*i)).map(|o| o.label.clone()).collect();
    let text = pick.input.text.trim();
    if !text.is_empty() {
        if parts.is_empty() { parts.push(text.to_owned()); } else { parts.push(format!("\"{text}\"")); }
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// The page a request shows: a question, or the review (`== items`) once there are two or more.
pub fn page_of(s: &State, q: &Question) -> usize {
    let total = q.items.len();
    if total < 2 { return 0; }
    s.asks.drafts.get(&q.id).map_or(0, |d| d.page.min(total))
}

pub fn is_review(s: &State, q: &Question) -> bool {
    q.items.len() >= 2 && page_of(s, q) >= q.items.len()
}

/// The pick of question `page`, blank until first used.
pub fn pick_of(s: &State, q: &Question, page: usize) -> Pick {
    s.asks.drafts.get(&q.id).and_then(|d| d.picks.get(page)).cloned().unwrap_or_default()
}

fn draft_mut<'a>(s: &'a mut State, q: &Question) -> &'a mut Draft {
    let d = s.asks.drafts.entry(q.id.clone()).or_default();
    if d.picks.len() < q.items.len() { d.picks.resize_with(q.items.len(), Pick::default); }
    d
}

fn question(s: &State, qid: &str) -> Option<Question> {
    s.model.questions.get(qid).cloned()
}

pub fn options_key(qid: &str) -> String { format!("question-scroll-{qid}") }

/// The element that takes the keys on this request's page: the answer field when the question has
/// no options, else the option list (or the review).
pub fn focus_key(s: &State, q: &Question) -> String {
    match q.items.get(page_of(s, q)) {
        Some(item) if item.options.is_empty() && !is_review(s, q) => "composer".into(),
        _ => options_key(&q.id),
    }
}

/// Give the keys to the page's field or option list once it is on screen.
fn land(s: &State, q: &Question, tx: &mut Tx) {
    tx.focus_when_shown(focus_key(s, q), false);
}

fn notify(s: &mut State, why: &str) {
    let now = s.now;
    s.alerts.push(Level::Info, why, None, now);
}

/// Tick (multi-select) or choose option `i` of the current question. Choosing alone never sends.
pub fn pick(s: &mut State, qid: &str, i: usize) {
    let Some(q) = question(s, qid) else { return };
    if s.answering.contains(qid) || is_review(s, &q) { return; }
    let page = page_of(s, &q);
    let Some(item) = q.items.get(page) else { return };
    if i >= item.options.len() { return; }
    let multiple = item.multiple;
    let p = &mut draft_mut(s, &q).picks[page];
    p.cursor = i;
    if multiple {
        match p.chosen.iter().position(|c| *c == i) {
            Some(at) => { p.chosen.remove(at); }
            None => p.chosen.push(i),
        }
    } else {
        p.chosen = vec![i];
    }
}

/// A click, a digit or Space on a single choice: pick the option and go on, as Enter would. A
/// multi-select only ticks.
pub fn choose(s: &mut State, qid: &str, i: usize, tx: &mut Tx) {
    pick(s, qid, i);
    let Some(q) = question(s, qid) else { return };
    let go = q.items.get(page_of(s, &q)).is_some_and(|item| !item.multiple && i < item.options.len())
        && !is_review(s, &q) && !s.answering.contains(qid);
    if go { confirm(s, qid, true, tx); }
}

fn space(s: &mut State, qid: &str, tx: &mut Tx) {
    let Some(q) = question(s, qid) else { return };
    let page = page_of(s, &q);
    let cursor = pick_of(s, &q, page).cursor;
    if q.items.get(page).is_some_and(|i| i.multiple) { pick(s, qid, cursor); } else { choose(s, qid, cursor, tx); }
}

/// Move the option highlight. A single choice follows it; a multi-select only moves it. `Down`
/// from the last option steps into the context line.
fn move_cursor(s: &mut State, qid: &str, down: bool, enter_field: bool, tx: &mut Tx) {
    let Some(q) = question(s, qid) else { return };
    if s.answering.contains(qid) || is_review(s, &q) { return; }
    let page = page_of(s, &q);
    let Some(item) = q.items.get(page) else { return };
    let last = item.options.len().saturating_sub(1);
    let multiple = item.multiple;
    let field = "composer".to_owned();
    let p = &mut draft_mut(s, &q).picks[page];
    if down && enter_field && p.cursor >= last {
        tx.focus(field, false);
        return;
    }
    let target = if down { (p.cursor + 1).min(last) } else { p.cursor.saturating_sub(1) };
    p.cursor = target;
    if !multiple && !item.options.is_empty() { p.chosen = vec![target]; }
}

/// Move to the previous or next page: a question, or the review at the end.
pub fn page(s: &mut State, qid: &str, forward: bool, tx: &mut Tx) {
    let Some(q) = question(s, qid) else { return };
    let total = q.items.len();
    if s.answering.contains(qid) || total < 2 { return; }
    if crate::compose::dictation_pending(s) || crate::compose::dictation_listening(s) { return; }
    let at = page_of(s, &q);
    let target = if forward { (at + 1).min(total) } else { at.saturating_sub(1) };
    if target == at { return; }
    if at < total { add_composer_details(s, &q, at); }
    draft_mut(s, &q).page = target;
    s.draft = if target < total { pick_of(s, &q, target).input } else { TextEdit::new("") };
    land(s, &q, tx);
}

/// Enter on a question locks its answer and goes to the next page (the review after the last one);
/// a lone question sends. Enter on the review sends. With nothing ticked, a multi-select's Enter
/// from the keyboard ticks the highlighted option and stays; a click on the button says what is missing.
pub fn confirm(s: &mut State, qid: &str, from_key: bool, tx: &mut Tx) {
    let Some(q) = question(s, qid) else { return };
    if s.answering.contains(qid) { return; }
    if !s.is_live() { return read_only(s); }
    let total = q.items.len();
    let at = page_of(s, &q);
    if crate::compose::dictation_pending(s) {
        crate::compose::send(s, "send", tx); return;
    }
    if crate::compose::dictation_listening(s) { return; }
    if total >= 2 && at >= total {
        if !s.draft.text.trim().is_empty() { append_review_details(s, &q, total - 1); }
        return submit_saved(s, qid, tx);
    }
    add_composer_details(s, &q, at);
    let Some(item) = q.items.get(at) else { return };
    let mut p = pick_of(s, &q, at);
    let n = item.options.len();
    let typed = !p.input.text.trim().is_empty();
    if !item.multiple && p.chosen.is_empty() && n > 0 && !typed { p.chosen = vec![p.cursor.min(n - 1)]; }
    if item.multiple && p.chosen.is_empty() && n > 0 && !typed && from_key {
        return pick(s, qid, p.cursor.min(n - 1));
    }
    if let Some(why) = problem(item, &p) { return notify(s, why); }
    draft_mut(s, &q).picks[at] = p;
    if total == 1 { return submit_saved(s, qid, tx); }
    draft_mut(s, &q).page = at + 1;
    let next = at + 1;
    s.draft = if next < total { pick_of(s, &q, next).input } else { TextEdit::new("") };
    land(s, &q, tx);
}

/// Move text typed or dictated in the composer into this page's answer draft.
fn add_composer_details(s: &mut State, q: &Question, at: usize) {
    let details = s.draft.text.trim().to_owned();
    let picks = &mut draft_mut(s, q).picks;
    let Some(pick) = picks.get_mut(at) else { return };
    pick.input.replace_text(details);
    s.draft.clear();
}

pub(crate) fn append_review_details(s: &mut State, q: &Question, at: usize) {
    let details = s.draft.text.trim().to_owned();
    if details.is_empty() { return; }
    let picks = &mut draft_mut(s, q).picks;
    let Some(pick) = picks.get_mut(at) else { return };
    let existing = pick.input.text.trim();
    let combined = if existing.is_empty() { details.to_owned() } else { format!("{existing}\n{details}") };
    pick.input.replace_text(combined);
    s.draft.clear();
}

/// The field holding this page's answer: the composer while its card is there, else the saved pick.
pub(crate) fn answer_field<'a>(s: &'a mut State, qid: &str, page: usize) -> Option<&'a mut TextEdit> {
    let q = question(s, qid)?;
    if s.asks.seen.as_deref() == Some(qid) && page_of(s, &q) == page { return Some(&mut s.draft); }
    draft_mut(s, &q).picks.get_mut(page).map(|p| &mut p.input)
}

/// The composer's send action continues the current question rather than sending a prompt.
pub fn composer_send(s: &mut State, tx: &mut Tx) -> bool {
    let q = s.asks.dictation_question.as_deref().and_then(|id| question(s, id))
        .or_else(|| crate::commands::current_question(s));
    let Some(q) = q else { return false };
    if s.answering.contains(&q.id) { return false; }
    s.asks.dictation_question = None;
    confirm(s, &q.id, false, tx);
    true
}

/// Whether the composer's answer action is valid for the active page, even with no free text.
pub fn composer_ready(s: &State) -> bool {
    let Some(q) = crate::commands::current_question(s) else { return false };
    if s.answering.contains(&q.id) { return false; }
    if is_review(s, &q) { return true; }
    let at = page_of(s, &q);
    let Some(item) = q.items.get(at) else { return false };
    let mut pick = pick_of(s, &q, at);
    pick.input = s.draft.clone();
    problem(item, &pick).is_none()
}

pub fn composer_action(s: &State) -> &'static str {
    let Some(q) = crate::commands::current_question(s) else { return "Answer" };
    let at = page_of(s, &q);
    if is_review(s, &q) { "Submit" }
    else if q.items.len() < 2 { "Answer" }
    else if at + 1 < q.items.len() { "Next" }
    else { "Review" }
}

fn read_only(s: &mut State) {
    s.notice = Some("Core is not connected: the view is read-only.".into());
}

/// Send every answer. A page that is not ready is shown instead of the POST being rejected by Core.
pub fn submit(s: &mut State, qid: &str, tx: &mut Tx) {
    let Some(q) = question(s, qid) else { return };
    if s.answering.contains(qid) { return; }
    if !s.is_live() { return read_only(s); }
    if crate::compose::dictation_pending(s) {
        if s.send_after_dictation.is_none() {
            s.send_after_dictation = Some("question-submit".into());
            if s.voice.recording.is_some() { crate::compose::dictation_stopped(s); }
        }
        return;
    }
    if crate::compose::dictation_listening(s) { return; }
    let at = page_of(s, &q);
    if at < q.items.len() { add_composer_details(s, &q, at); }
    else if !s.draft.text.trim().is_empty() { append_review_details(s, &q, q.items.len().saturating_sub(1)); }
    s.asks.dictation_question = None;
    submit_saved(s, qid, tx);
}

/// Submit answers already transferred to the per-question drafts. `confirm` uses this directly
/// after saving its current page, avoiding a second (blank) capture that could erase a lone answer.
fn submit_saved(s: &mut State, qid: &str, tx: &mut Tx) {
    let Some(q) = question(s, qid) else { return };
    if s.answering.contains(qid) { return; }
    if !s.is_live() { return read_only(s); }
    let mut picks = draft_mut(s, &q).picks.clone();
    expand_question_pastes(s, qid, &mut picks);
    let bad = q.items.iter().enumerate().find_map(|(i, item)| problem(item, &picks[i]).map(|why| (i, why)));
    if let Some((at, why)) = bad {
        if q.items.len() >= 2 { draft_mut(s, &q).page = at; }
        s.draft = pick_of(s, &q, at).input;
        land(s, &q, tx);
        return notify(s, why);
    }
    let body = json!({"answers": answers(&q, &picks)});
    // A lone question stays on its page while the reply is in flight; several show their review.
    if q.items.len() >= 2 { draft_mut(s, &q).page = q.items.len(); }
    let path = format!("/api/session/{}/question/{}", q.session_id, q.id);
    let id = q.id.clone();
    s.answering.insert(id.clone());
    net::send_keyed(&s.handle, "POST", path, Some(body), move |s: &mut State, r, _| {
        s.answering.remove(&id);
        match r {
            Ok(_) => {
                s.asks.drafts.remove(&id);
                s.asks.question_pastes.remove(&id);
                s.model.questions.remove(&id);
                s.model.bump();
                if s.notice.as_deref().is_some_and(|n| n.starts_with("Answer failed:")) { s.notice = None; }
            }
            Err(e) => s.notice = Some(format!("Answer failed: {e}")),
        }
    });
}

/// The request whose card holds the focus now.
fn target(s: &State, tx: &Tx) -> Option<String> {
    s.model.questions.values().find(|q| tx.focus_within(&format!("question-{}", q.id))).map(|q| q.id.clone())
}

/// A key while a question card has the focus. Bare keys reach the answer field only when the
/// card says so: typing, the caret's own arrows, and Shift+Enter for a new line.
pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(qid) = target(s, tx) else { return false };
    let Some(q) = question(s, &qid) else { return false };
    if ev.mods.cmd || ev.mods.ctrl { return false; }
    let sent = s.answering.contains(&qid);
    let at = page_of(s, &q);
    let review = is_review(s, &q);
    let total = q.items.len();
    let options = q.items.get(at).map_or(0, |i| i.options.len());
    let field = !review && tx.text_focused();
    if ev.mods.alt {
        return match ev.key {
            Key::Left | Key::Right => { if !sent { page(s, &qid, ev.key == Key::Right, tx); } true }
            _ => false,
        };
    }
    if sent { return matches!(ev.key, Key::Enter | Key::Up | Key::Down | Key::Left | Key::Right); }
    match &ev.key {
        Key::Up if field => {
            let p = pick_of(s, &q, at);
            if options > 0 && p.input.line_of_byte(p.input.focus) == 0 {
                tx.focus(options_key(&qid), false);
                true
            } else { false }
        }
        Key::Up | Key::Down if review => false,
        Key::Down if field => false,
        Key::Up => { move_cursor(s, &qid, false, true, tx); true }
        Key::Down => { move_cursor(s, &qid, true, true, tx); true }
        Key::Left | Key::Right if field => false,
        Key::Left | Key::Right => {
            if total == 1 && options > 0 { move_cursor(s, &qid, ev.key == Key::Right, false, tx); }
            else { page(s, &qid, ev.key == Key::Right, tx); }
            true
        }
        Key::Enter if field && ev.mods.shift => false,
        Key::Enter => { confirm(s, &qid, true, tx); true }
        Key::Text(t) if !field && !review => {
            let one = t.chars().count() == 1;
            if one && t == " " && options > 0 { space(s, &qid, tx); return true; }
            if let Some(d) = t.chars().next().and_then(|c| c.to_digit(10)).filter(|_| one && options > 0) {
                choose(s, &qid, (d as usize + 9) % 10, tx);
                return true;
            }
            // Answers are typed in the normal composer.
            if q.items.get(at).is_none() { return false; }
            if t.chars().any(char::is_control) { return false; }
            s.draft.set_caret(s.draft.text.len());
            s.draft.insert(t);
            tx.focus("composer", false);
            true
        }
        _ => false,
    }
}

/// Escape on the context line returns to the options first (the text stays). On a question
/// without options, or on the options, Escape keeps its normal meaning.
pub fn escape(s: &mut State, tx: &mut Tx) -> bool {
    if !tx.text_focused() { return false; }
    let Some(qid) = target(s, tx) else { return false };
    let Some(q) = question(s, &qid) else { return false };
    if is_review(s, &q) || q.items.get(page_of(s, &q)).is_none_or(|i| i.options.is_empty()) { return false; }
    tx.focus(options_key(&qid), false);
    true
}

/// Up from the first line or Escape in the composer returns focus to the current options.
pub fn composer_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !tx.text_focused() { return false; }
    let Some(q) = crate::commands::current_question(s) else { return false };
    if is_review(s, &q) { return false; }
    let Some(item) = q.items.get(page_of(s, &q)) else { return false };
    if item.options.is_empty() { return false; }
    match ev.key {
        Key::Escape => { tx.focus(options_key(&q.id), false); true }
        Key::Up if !ev.mods.alt && !ev.mods.shift && !ev.mods.ctrl && !ev.mods.cmd
            && tx.input_visual_line("input").is_some_and(|(line, _)| line == 0) => {
                tx.focus(options_key(&q.id), false); true
            }
        _ => false,
    }
}

/// The viewed card's context line has the caret and there are options to go back to.
pub fn field_focused(s: &State) -> bool {
    s.draft.focused && crate::commands::current_question(s).is_some_and(|q| {
        !is_review(s, &q) && q.items.get(page_of(s, &q)).is_some()
    })
}

/// Every frame: a new question takes the keys (its answer field when it asks for a string), drafts
/// of answered ones go, and when the answered card had the focus the next one, or the composer, takes it.
pub fn sync(s: &mut State, tx: &mut Tx) {
    let ids: Vec<String> = s.model.questions.keys().cloned().collect();
    s.asks.drafts.retain(|id, _| s.model.questions.contains_key(id) || s.answering.contains(id));
    s.asks.question_pastes.retain(|id, _| s.model.questions.contains_key(id) || s.answering.contains(id));
    let current = crate::commands::current_question(s);
    // A question takes the keys when it becomes the card in view.
    let shown = current.as_ref().filter(|_| s.centre == crate::app::Centre::Session).map(|q| q.id.clone());
    if shown.as_ref().is_some_and(|id| Some(id) != s.asks.seen.as_ref())
        && s.asks.seen.as_ref().is_some_and(|id| s.model.questions.contains_key(id))
        && (crate::compose::dictation_pending(s) || crate::compose::dictation_listening(s))
    {
        return;
    }
    if shown != s.asks.seen {
        if let Some(previous) = s.asks.seen.as_deref().filter(|id| shown.as_deref() != Some(*id)) {
            if let Some(q) = question(s, previous) {
                let at = page_of(s, &q);
                if at < q.items.len() { add_composer_details(s, &q, at); }
            } else {
                s.draft.clear();
            }
        }
        if shown.is_some() && s.asks.normal_draft.is_none() {
            let mut draft = std::mem::replace(&mut s.draft, TextEdit::new(""));
            // A question owns focus; restoring the parked draft must not steal it from another wait.
            draft.focused = false;
            s.asks.normal_draft = Some(NormalComposer {
                draft,
                pastes: std::mem::take(&mut s.pastes),
                images: std::mem::take(&mut s.images),
            });
        } else if shown.is_none() {
            if !crate::compose::dictation_pending(s) && !crate::compose::dictation_listening(s) {
                restore_normal_composer(s);
            }
        }
        s.asks.seen = shown.clone();
        if !crate::compose::dictation_pending(s) && !crate::compose::dictation_listening(s) {
            s.asks.dictation_question = None;
        }
        if let Some(q) = current.as_ref().filter(|q| s.asks.seen.as_ref() == Some(&q.id)) {
            draft_mut(s, q);
            s.draft = pick_of(s, q, page_of(s, q)).input;
            land(s, q, tx);
        }
    }
    if shown.is_none() && !crate::compose::dictation_pending(s) && !crate::compose::dictation_listening(s) {
        restore_normal_composer(s);
        s.asks.dictation_question = None;
    }
    let now = ids.iter().find(|id| tx.focus_within(&format!("question-{id}"))).cloned();
    let answered = s.asks.focused.take().is_some_and(|id| now.is_none() && !s.model.questions.contains_key(&id));
    if answered {
        match current { Some(next) => land(s, &next, tx), None => tx.focus("composer", false) }
    }
    if now.is_some() { s.asks.focused = now; }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::QuestionOption;

    fn item(id: &str, multiple: bool, options: &[&str]) -> QuestionItem {
        QuestionItem {
            id: id.into(), question: format!("{id}?"), multiple,
            options: options.iter().map(|o| QuestionOption { id: (*o).into(), label: o.to_uppercase(), preview: None }).collect(),
        }
    }

    fn pick_with(chosen: &[usize], text: &str) -> Pick {
        Pick { cursor: 0, chosen: chosen.to_vec(), input: TextEdit::new(text) }
    }

    #[test]
    fn answers_keep_option_ids_in_order_and_the_free_text() {
        let q = Question {
            id: "q1".into(), session_id: "s1".into(), call_id: String::new(),
            items: vec![item("colour", false, &["red", "blue"]), item("why", true, &["a", "b", "c"]), item("note", false, &[])],
        };
        let picks = vec![pick_with(&[1], ""), pick_with(&[2, 0, 2], " because "), pick_with(&[], "")];
        let out = answers(&q, &picks);
        assert_eq!(out[0], json!({"question_id": "colour", "selected": ["blue"], "text": null}));
        assert_eq!(out[1], json!({"question_id": "why", "selected": ["a", "c"], "text": "because"}));
        assert_eq!(out[2], json!({"question_id": "note", "selected": [], "text": null}));
        assert_eq!(answers(&q, &[])[0]["selected"], json!([]));
    }

    #[test]
    fn a_page_is_ready_with_an_option_or_text_as_its_kind_asks() {
        let single = item("a", false, &["x", "y"]);
        assert!(problem(&single, &pick_with(&[], "")).is_some());
        assert!(problem(&single, &pick_with(&[1], "")).is_none());
        assert!(problem(&single, &pick_with(&[], "my own")).is_none());
        assert!(problem(&single, &pick_with(&[0, 1], "")).is_some());
        let multi = item("b", true, &["x", "y"]);
        assert!(problem(&multi, &pick_with(&[], "")).is_some());
        assert!(problem(&multi, &pick_with(&[0, 1], "")).is_none());
        let free = item("c", false, &[]);
        assert!(problem(&free, &pick_with(&[], "  ")).is_some());
        assert!(problem(&free, &pick_with(&[], "text")).is_none());
    }

    #[test]
    fn the_review_shows_labels_and_quotes_context_beside_them() {
        let it = item("a", true, &["x", "y"]);
        assert_eq!(pick_text(&it, &pick_with(&[], "")), None);
        assert_eq!(pick_text(&it, &pick_with(&[0, 1], "")).as_deref(), Some("X, Y"));
        assert_eq!(pick_text(&it, &pick_with(&[1], "soon")).as_deref(), Some("Y, \"soon\""));
        assert_eq!(pick_text(&it, &pick_with(&[], "soon")).as_deref(), Some("soon"));
    }

    #[test]
    fn a_session_switch_keeps_pastes_and_caret_with_their_draft_and_answer() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.questions.insert("q".into(), Question {
            id: "q".into(), session_id: "b".into(), call_id: String::new(), items: vec![item("why", false, &[])],
        });
        s.model.select(Some("b".into()));
        // B's question holds the composer, with B's own draft parked.
        s.asks.seen = Some("q".into());
        s.asks.normal_draft = Some(NormalComposer {
            draft: TextEdit::new("b draft"),
            pastes: vec![crate::compose::Paste { marker: "[Pasted]".into(), text: "long".into() }],
            images: Vec::new(),
        });
        s.draft = TextEdit::new("partial");
        s.draft.set_caret(3);
        crate::app::select_session(&mut s, "a".into());
        assert!(s.draft.text.is_empty() && s.pastes.is_empty() && s.asks.normal_draft.is_none());
        let answer = &s.asks.drafts["q"].picks[0].input;
        assert_eq!((answer.text.as_str(), answer.focus), ("partial", 3));
        crate::app::select_session(&mut s, "b".into());
        assert_eq!(s.draft.text, "b draft");
        assert_eq!(s.pastes.len(), 1);
    }

    /// A has a draft and B waits with a question. Recording starts in `from`, a preview "heard" is
    /// shown, and the user switches to `to`. Returns the recording's generation for its final.
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    fn dictate_and_switch(from: &str, to: &str, before: impl FnOnce(&mut State)) -> (State, Tx, u64) {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.conn = crate::model::Conn::Live;
        s.model.apply_snapshot(&json!({"sessions":[{"id":"a"},{"id":"b"}]}));
        s.model.questions.insert("q".into(), Question {
            id: "q".into(), session_id: "b".into(), call_id: String::new(), items: vec![item("why", false, &[])],
        });
        let mut tx = Tx::default();
        crate::app::select_session(&mut s, "a".into());
        s.draft = TextEdit::new("a draft");
        if from == "b" { crate::app::select_session(&mut s, "b".into()); }
        sync(&mut s, &mut tx);
        let end = s.draft.text.len();
        crate::compose::dictation_started(&mut s, end);
        s.voice.recording = Some(crate::voice::Recorder::test_capture(&[0.5; 4_000], 16_000));
        crate::compose::set_test_preview(&mut s, end, "heard");
        let generation = crate::compose::test_generation(&s);
        before(&mut s);
        crate::app::select_session(&mut s, to.into());
        sync(&mut s, &mut tx);
        assert!(s.voice.recording.is_none() && !crate::compose::dictation_pending(&s), "still recording");
        assert!(crate::compose::dictation_display(&s).text == s.draft.text, "a preview is drawn elsewhere");
        (s, tx, generation)
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    fn finish(s: &mut State, tx: &mut Tx, generation: u64, result: Result<&str, &str>) {
        let visible = s.draft.text.clone();
        crate::compose::apply_test_final_of(s, generation, result, tx);
        sync(s, tx);
        assert_eq!(s.draft.text, visible, "the visible composer changed");
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    #[test]
    fn a_dictated_answer_stays_with_its_question() {
        let (mut s, mut tx, generation) = dictate_and_switch("b", "a", |_| {});
        assert_eq!(s.draft.text, "a draft");
        assert_eq!(s.asks.drafts["q"].picks[0].input.text, "heard");
        finish(&mut s, &mut tx, generation, Ok("spoken"));
        assert_eq!(s.asks.drafts["q"].picks[0].input.text, "spoken");
        crate::app::select_session(&mut s, "b".into());
        sync(&mut s, &mut tx);
        assert_eq!(s.draft.text, "spoken");
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    #[test]
    fn a_dictated_draft_stays_with_its_session() {
        let (mut s, mut tx, generation) = dictate_and_switch("a", "b", |_| {});
        assert_eq!(s.draft.text, "");
        finish(&mut s, &mut tx, generation, Ok("spoken"));
        crate::app::select_session(&mut s, "a".into());
        sync(&mut s, &mut tx);
        assert_eq!(s.draft.text, "a draft spoken");
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    #[test]
    fn a_late_final_keeps_what_was_typed_since() {
        for (typed, after) in [("a draft heard typed", "a draft spoken typed"), ("a draft retyped", "a draft retyped")] {
            let (mut s, mut tx, generation) = dictate_and_switch("a", "b", |_| {});
            crate::app::select_session(&mut s, "a".into());
            sync(&mut s, &mut tx);
            assert_eq!(s.draft.text, "a draft heard");
            s.draft = TextEdit::new(typed);
            crate::compose::apply_test_final_of(&mut s, generation, Ok("spoken"), &mut tx);
            assert_eq!(s.draft.text, after);
        }
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    #[test]
    fn a_failed_final_leaves_the_preview_with_its_owner() {
        let (mut s, mut tx, generation) = dictate_and_switch("a", "b", |_| {});
        finish(&mut s, &mut tx, generation, Err("boom"));
        assert_eq!(s.drafts["a"].text, "a draft heard");
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    #[test]
    fn a_resolved_questions_dictation_goes_to_its_sessions_draft() {
        for result in [Ok("spoken"), Err("boom")] {
            let (mut s, mut tx, generation) = dictate_and_switch("b", "a", |_| {});
            s.model.questions.remove("q");
            sync(&mut s, &mut tx);
            finish(&mut s, &mut tx, generation, result);
            assert_eq!(s.drafts["b"].text, if result.is_ok() { "spoken" } else { "heard" });
        }
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    #[test]
    fn a_send_pressed_before_the_switch_is_dropped_and_the_transcript_stays_unsent() {
        let (mut s, mut tx, generation) = dictate_and_switch("a", "b", |s| s.send_after_dictation = Some("send".into()));
        assert!(s.send_after_dictation.is_none());
        finish(&mut s, &mut tx, generation, Ok("spoken"));
        assert!(!s.sending);
        assert_eq!(s.drafts["a"].text, "a draft spoken");
    }

    #[test]
    fn composer_dictation_becomes_question_answer_and_survives_back_edit() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.conn = crate::model::Conn::Live;
        s.draft = TextEdit::new("ordinary [Pasted ~3 tokens] [Image A]");
        s.pastes.push(crate::compose::Paste { marker: "[Pasted ~3 tokens]".into(), text: "ordinary pasted payload".into() });
        s.images.push(crate::compose::Image { id: "img1".into(), name: "Image A".into(), data_url: "data:image/png;base64,AA==".into(), preview: None });
        s.model.view = Some(crate::model::View { session_id: "s".into(), loaded: true, ..Default::default() });
        s.centre = crate::app::Centre::Session;
        let q = Question {
            id: "q".into(), session_id: "s".into(), call_id: String::new(),
            items: vec![item("choice", false, &["a", "b"]), item("next", false, &["x", "y"])],
        };
        s.model.questions.insert(q.id.clone(), q.clone());
        s.asks.drafts.insert(q.id.clone(), Draft { picks: vec![pick_with(&[1], ""), pick_with(&[0], "")], page: 0 });
        let mut tx = Tx::default();
        sync(&mut s, &mut tx);
        assert_eq!(s.asks.normal_draft.as_ref().unwrap().draft.text, "ordinary [Pasted ~3 tokens] [Image A]");
        assert_eq!(crate::compose::placeholder(&s, true, false), "Add more details here");
        assert!(s.pastes.is_empty() && s.images.is_empty(), "ordinary attachments are hidden from the question composer");
        assert!(s.draft.text.is_empty(), "the question gets its own composer draft");
        crate::compose::dictation_started(&mut s, 0);
        crate::compose::apply_test_final(&mut s, "spoken context", &mut tx);
        confirm(&mut s, "q", false, &mut tx);
        assert_eq!(page_of(&s, &q), 1);
        assert_eq!(s.asks.drafts["q"].picks[0].input.text, "spoken context");
        assert_eq!(s.asks.drafts["q"].picks[0].chosen, [1]);
        assert!(s.draft.text.is_empty());

        page(&mut s, "q", false, &mut tx);
        assert_eq!(s.draft.text, "spoken context", "Back restores that question's composer text");
        s.draft.replace_text("edited context");
        page(&mut s, "q", true, &mut tx);
        assert_eq!(s.asks.drafts["q"].picks[0].input.text, "edited context");
        assert_eq!(s.asks.drafts["q"].picks[0].chosen, [1], "the selected option stays selected");
        s.model.questions.remove("q");
        sync(&mut s, &mut tx);
        assert_eq!(crate::compose::placeholder(&s, true, false), "Type a message…");
        assert_eq!(s.draft.text, "ordinary [Pasted ~3 tokens] [Image A]", "the normal composer draft is restored after the answer");
        assert_eq!(s.pastes[0].text, "ordinary pasted payload");
        assert_eq!(s.images[0].data_url, "data:image/png;base64,AA==");
    }

    #[test]
    fn long_question_paste_is_collapsed_in_composer_and_expanded_for_answer() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.conn = crate::model::Conn::Live;
        s.model.view = Some(crate::model::View { session_id: "s".into(), loaded: true, ..Default::default() });
        s.centre = crate::app::Centre::Session;
        let q = Question {
            id: "paste-q".into(), session_id: "s".into(), call_id: String::new(),
            items: vec![item("why", false, &[]), item("next", false, &["a", "b"])],
        };
        s.model.questions.insert(q.id.clone(), q.clone());
        let mut tx = Tx::default();
        sync(&mut s, &mut tx);
        let pasted = "long question context ".repeat(40);
        assert!(crate::compose::on_paste(&mut s, &rune::ClipboardContent::new(&pasted), &mut tx));
        assert!(s.draft.text.starts_with("[Pasted ~"));
        assert!(s.pastes.is_empty(), "question payloads are not ordinary composer attachments");
        confirm(&mut s, "paste-q", false, &mut tx);
        let mut picks = s.asks.drafts["paste-q"].picks.clone();
        expand_question_pastes(&s, "paste-q", &mut picks);
        assert_eq!(picks[0].input.text, pasted, "the posted answer expands the full clipboard text");
    }

    #[test]
    fn submit_answers_waits_for_dictation_and_submits_its_transcript_not_just_next_page() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.conn = crate::model::Conn::Live;
        s.model.view = Some(crate::model::View { session_id: "s".into(), loaded: true, ..Default::default() });
        s.centre = crate::app::Centre::Session;
        let q = Question {
            id: "dictation-submit".into(), session_id: "s".into(), call_id: String::new(),
            items: vec![item("spoken", false, &[]), item("choice", false, &["a", "b"])],
        };
        s.model.questions.insert(q.id.clone(), q.clone());
        s.asks.drafts.insert(q.id.clone(), Draft { picks: vec![pick_with(&[], ""), pick_with(&[1], "")], page: 0 });
        let mut tx = Tx::default();
        sync(&mut s, &mut tx);
        crate::compose::dictation_started(&mut s, 0);
        s.voice.busy = true;
        submit(&mut s, &q.id, &mut tx);
        assert_eq!(s.send_after_dictation.as_deref(), Some("question-submit"));
        assert!(!s.answering.contains(&q.id), "submit waits for the final transcript");

        crate::compose::apply_test_final(&mut s, "the dictated answer", &mut tx);
        assert!(s.answering.contains(&q.id), "Cmd+Enter submits the whole request rather than advancing one page");
        assert_eq!(page_of(&s, &q), q.items.len(), "the request is on its submitted/review state");
        assert_eq!(s.asks.drafts[&q.id].picks[0].input.text, "the dictated answer");
        assert_eq!(answers(&q, &s.asks.drafts[&q.id].picks)[0]["text"], "the dictated answer");
    }
}
