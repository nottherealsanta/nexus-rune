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
    /// The request that last took the keys, so a card takes them once each time it comes into view.
    seen: Option<String>,
    /// The request whose card had focus last frame: when it is answered, focus moves on.
    focused: Option<String>,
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

/// The answer field of question `page`, for the text area's edit accessor.
pub fn input_mut<'a>(s: &'a mut State, qid: &str, page: usize) -> &'a mut TextEdit {
    let total = s.model.questions.get(qid).map_or(0, |q| q.items.len()).max(page + 1);
    let d = s.asks.drafts.entry(qid.to_owned()).or_default();
    if d.picks.len() < total { d.picks.resize_with(total, Pick::default); }
    &mut d.picks[page].input
}

fn question(s: &State, qid: &str) -> Option<Question> {
    s.model.questions.get(qid).cloned()
}

pub fn field_key(qid: &str, item: &QuestionItem) -> String { format!("answer-{qid}-{}", item.id) }

pub fn options_key(qid: &str) -> String { format!("question-scroll-{qid}") }

/// The element that takes the keys on this request's page: the answer field when the question has
/// no options, else the option list (or the review).
pub fn focus_key(s: &State, q: &Question) -> String {
    match q.items.get(page_of(s, q)) {
        Some(item) if item.options.is_empty() && !is_review(s, q) => field_key(&q.id, item),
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
    let field = field_key(qid, item);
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
    let at = page_of(s, &q);
    let target = if forward { (at + 1).min(total) } else { at.saturating_sub(1) };
    if target == at { return; }
    draft_mut(s, &q).page = target;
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
    if total >= 2 && at >= total { return submit(s, qid, tx); }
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
    if total == 1 { return submit(s, qid, tx); }
    draft_mut(s, &q).page = at + 1;
    land(s, &q, tx);
}

fn read_only(s: &mut State) {
    s.notice = Some("Core is not connected: the view is read-only.".into());
}

/// Send every answer. A page that is not ready is shown instead of the POST being rejected by Core.
pub fn submit(s: &mut State, qid: &str, tx: &mut Tx) {
    let Some(q) = question(s, qid) else { return };
    if s.answering.contains(qid) { return; }
    if !s.is_live() { return read_only(s); }
    let picks = draft_mut(s, &q).picks.clone();
    let bad = q.items.iter().enumerate().find_map(|(i, item)| problem(item, &picks[i]).map(|why| (i, why)));
    if let Some((at, why)) = bad {
        if q.items.len() >= 2 { draft_mut(s, &q).page = at; }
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
            // Typing starts the answer: the field takes the keys, and the character is its first.
            let Some(item) = q.items.get(at) else { return false };
            if t.chars().any(char::is_control) { return false; }
            let input = input_mut(s, &qid, at);
            input.set_caret(input.text.len());
            input.insert(t);
            tx.focus(field_key(&qid, item), false);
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

/// The viewed card's context line has the caret and there are options to go back to.
pub fn field_focused(s: &State) -> bool {
    s.answer_focused && crate::commands::current_question(s).is_some_and(|q| {
        !is_review(s, &q) && q.items.get(page_of(s, &q)).is_some_and(|i| !i.options.is_empty())
    })
}

/// Every frame: a new question takes the keys (its answer field when it asks for a string), drafts
/// of answered ones go, and when the answered card had the focus the next one, or the composer, takes it.
pub fn sync(s: &mut State, tx: &mut Tx) {
    let ids: Vec<String> = s.model.questions.keys().cloned().collect();
    s.asks.drafts.retain(|id, _| s.model.questions.contains_key(id) || s.answering.contains(id));
    let current = crate::commands::current_question(s);
    // The composer is not on screen while a question replaces it, and its model must not keep the
    // focus for when it comes back.
    if current.is_some() { s.draft.focused = false; }
    // A question takes the keys when it becomes the card in view.
    let shown = current.as_ref().filter(|_| s.centre == crate::app::Centre::Session).map(|q| q.id.clone());
    if shown != s.asks.seen {
        s.asks.seen = shown;
        if let Some(q) = current.as_ref().filter(|q| s.asks.seen.as_ref() == Some(&q.id)) {
            draft_mut(s, q);
            land(s, q, tx);
        }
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
}
