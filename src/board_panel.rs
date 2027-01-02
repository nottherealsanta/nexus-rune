//! The ticket modal (`plans/102-tickets.md`), opened from the board: its state in one line, its question and
//! answer box, what goes on and what it is about, and the one next step (Start, Continue, Send answer,
//! Accept / Send back or Open session).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, atomic::AtomicBool};

use rune::{El, TextStyle, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{Dialog, Kit, Markdown, Placement, Popover, ScrollBar, TextArea};
use serde_json::{Value, json};

use crate::app::{self, State};
use crate::icons as ic;
use crate::metrics as m;
use crate::net::{self, StreamMsg};
use crate::start_choice::Slot;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META, META_MED, MONO};

const MODAL_W: f32 = 940.0;
const MODAL_H: f32 = 740.0;
const EDGE: f32 = 24.0;
/// The background beside the story, where the window is wide enough for both.
const SIDE_W: f32 = 310.0;
const TWO_COLUMNS: f32 = 860.0;
/// The log entries shown before "Show earlier".
const LOG_PAGE: usize = 6;
/// Where the work stands is read first.
const NOW: TextStyle = TextStyle::new(15.0, 400.0).lh(23.0);
const IMAGE_LIMIT: usize = 16 * 1024 * 1024;
const TITLE: TextStyle = TextStyle::new(20.0, 700.0).lh(28.0);
/// The question, over the answers.
const ASK: TextStyle = TextStyle::new(16.0, 500.0).lh(23.0);
/// Two answers that stand side by side are this wide each; one alone is too.
const ANSWER_W: f32 = 146.0;

/// The ticket panel's detail, drafts, request state and pictures, kept while Rune runs.
pub struct Panel {
    pub open: bool,
    pub id: Option<String>,
    pub detail: Option<Value>,
    pub loading: bool,
    pub error: Option<String>,
    pub action_error: Option<String>,
    pub comment_error: Option<String>,
    /// The last request hit a stale revision (409): say the ticket changed.
    pub changed: bool,
    pub busy: bool,
    pub drafts: HashMap<String, TextEdit>,
    pub chosen: HashMap<String, Option<usize>>,
    pub comments: HashMap<String, TextEdit>,
    /// The agent, model and effort picked for a start, by ticket.
    pub choices: HashMap<String, crate::start_choice::Choice>,
    pub menu_open: bool,
    pub delete_confirm: bool,
    /// Show the whole log, not only its latest entries.
    pub log_all: bool,
    pub images: HashMap<(String, String), rune::Image>,
    pub image_requested: HashSet<(String, String)>,
    pub image_failed: HashSet<(String, String)>,
    pub image_pending: HashMap<(String, String), Vec<u8>>,
    pub preview: Option<(String, String)>,
    seq: u64,
}

impl Default for Panel {
    fn default() -> Self {
        Panel {
            open: false,
            id: None,
            detail: None,
            loading: false,
            error: None,
            action_error: None,
            comment_error: None,
            changed: false,
            busy: false,
            drafts: HashMap::new(),
            chosen: HashMap::new(),
            comments: HashMap::new(),
            choices: HashMap::new(),
            menu_open: false,
            delete_confirm: false,
            log_all: false,
            images: HashMap::new(),
            image_requested: HashSet::new(),
            image_failed: HashSet::new(),
            image_pending: HashMap::new(),
            preview: None,
            seq: 0,
        }
    }
}

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn nonempty<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|x| !x.trim().is_empty())
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn month_name(m: u32) -> &'static str {
    MONTHS.get(m.saturating_sub(1) as usize).copied().unwrap_or("")
}

fn same_year(y: i32) -> bool {
    crate::fmt::local_ymd(crate::fmt::now()).map(|(now, ..)| now) == Some(y)
}

/// An ISO date or date-time (`2027-01-01` or `2027-01-01 14:03`): `1 Jan` or `1 Jan 14:03` this year.
pub(crate) fn stamp_text(value: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        return String::new();
    }
    let date = value.split_once([' ', 'T']).map(|(d, _)| d).unwrap_or(value);
    let mut parts = date.split('-');
    let (Some(y), Some(m), Some(d)) = (parts.next(), parts.next(), parts.next()) else {
        return value.to_owned();
    };
    let (Ok(y), Ok(m), Ok(d)) = (y.parse::<i32>(), m.parse::<u32>(), d.parse::<u32>()) else {
        return value.to_owned();
    };
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return value.to_owned();
    }
    let month = month_name(m);
    let clock = value
        .split_once([' ', 'T'])
        .map(|(_, rest)| rest.trim())
        .and_then(|rest| {
            let hh = rest.get(0..2)?;
            let mm = rest.get(3..5)?;
            if rest.as_bytes().get(2) != Some(&b':') {
                return None;
            }
            let (h, mi) = (hh.parse::<u32>().ok()?, mm.parse::<u32>().ok()?);
            if h < 24 && mi < 60 {
                Some(format!("{h:02}:{mi:02}"))
            } else {
                None
            }
        });
    match (clock, same_year(y)) {
        (Some(c), true) => format!("{d} {month} {c}"),
        (Some(c), false) => format!("{d} {month} {y} {c}"),
        (None, true) => format!("{d} {month}"),
        (None, false) => format!("{d} {month} {y}"),
    }
}

pub(crate) fn kind_words(kind: &str) -> &'static str {
    match kind {
        "decision" => "Needs a decision",
        "review" => "Ready for your review",
        "blocked" => "Blocked",
        "session" => "Waiting in its session",
        _ => "Needs you",
    }
}

/// Clear the panel's open ticket, keeping drafts and loaded pictures by ticket id.
pub(crate) fn close(s: &mut State) {
    crate::pickers::drop_start(s);
    let p = &mut s.board.panel;
    p.open = false;
    p.id = None;
    p.detail = None;
    p.loading = false;
    p.error = None;
    p.action_error = None;
    p.comment_error = None;
    p.changed = false;
    p.busy = false;
    p.menu_open = false;
    p.delete_confirm = false;
    p.log_all = false;
    p.preview = None;
    p.seq = p.seq.wrapping_add(1);
    s.model.bump();
}

/// Escape closes the preview, menu or delete confirmation first, then the ticket.
pub fn escape(s: &mut State, _: &mut Tx) -> bool {
    if !s.board.panel.open {
        return false;
    }
    dismiss(s);
    true
}
/// Open a card in the panel and read its detail.
pub(crate) fn open_ticket(s: &mut State, id: &str) {
    let p = &mut s.board.panel;
    let same = p.open && p.id.as_deref() == Some(id);
    p.open = true;
    p.id = Some(id.to_owned());
    if !same {
        p.detail = None;
        p.error = None;
        p.action_error = None;
        p.comment_error = None;
        p.changed = false;
        p.busy = false;
        p.menu_open = false;
        p.delete_confirm = false;
        p.preview = None;
    }
    p.loading = true;
    p.drafts.entry(id.to_owned()).or_insert_with(|| TextEdit::new(""));
    p.chosen.entry(id.to_owned()).or_insert(None);
    p.comments.entry(id.to_owned()).or_insert_with(|| TextEdit::new(""));
    if !same {
        crate::start_choice::reopen(s, &Slot::Ticket(id.to_owned()));
    }
    load_detail(s);
    s.model.bump();
}

/// The open ticket's detail arrived: ask what its start would use, or drop a list that no longer applies.
fn plan_start(s: &mut State, id: &str) {
    if s.board.panel.detail.as_ref().is_some_and(crate::start_choice::starts_session) {
        crate::start_choice::ensure(s, &Slot::Ticket(id.to_owned()));
    } else {
        crate::pickers::drop_start(s);
    }
}

/// Read the open ticket's detail; a deletion (404) closes the panel.
pub(crate) fn load_detail(s: &mut State) {
    let Some(id) = s.board.panel.id.clone() else {
        return;
    };
    s.board.panel.seq = s.board.panel.seq.wrapping_add(1);
    let seq = s.board.panel.seq;
    let path = format!("/api/ticket/{}", enc(&id));
    net::send_detailed(&s.handle, "GET", path, None, move |s: &mut State, r, _: &mut Tx| {
        if s.board.panel.seq != seq || s.board.panel.id.as_deref() != Some(id.as_str()) || !s.board.panel.open {
            return;
        }
        match r {
            Ok(v) => {
                s.board.panel.detail = Some(v.clone());
                s.board.panel.loading = false;
                s.board.panel.error = None;
                s.board.panel.action_error = None;
                start_images(s, &id, &v);
                plan_start(s, &id);
            }
            Err(e) if e.status == Some(404) => {
                close(s);
                return;
            }
            Err(e) => {
                s.board.panel.loading = false;
                s.board.panel.error = Some(e.message);
            }
        }
        s.model.bump();
    });
}

/// `ticket.updated`: refetch the open ticket, keeping typed text, the chosen option and scroll.
pub(crate) fn event(s: &mut State, e: &Value) {
    if !s.board.panel.open {
        return;
    }
    let Some(id) = s.board.panel.id.as_deref() else {
        return;
    };
    let relevant = e
        .get("ids")
        .and_then(Value::as_array)
        .is_none_or(|ids| ids.iter().any(|v| v.as_str() == Some(id)));
    if relevant {
        load_detail(s);
    }
}

fn start_images(s: &mut State, id: &str, detail: &Value) {
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: &str| {
        if !name.trim().is_empty() && !names.iter().any(|x| x == name) {
            names.push(name.to_owned());
        }
    };
    if let Some(n) = detail.get("needs_you").filter(|n| !n.is_null()) {
        if let Some(a) = n["images"].as_array() {
            for v in a {
                if let Some(name) = v.as_str() {
                    add(name);
                }
            }
        }
    }
    if let Some(log) = detail["log"].as_array() {
        for entry in log {
            if let Some(a) = entry["images"].as_array() {
                for v in a {
                    if let Some(name) = v.as_str() {
                        add(name);
                    }
                }
            }
        }
    }
    for name in names {
        let key = (id.to_owned(), name.clone());
        let p = &mut s.board.panel;
        if p.images.contains_key(&key) || p.image_requested.contains(&key) || p.image_failed.contains(&key) {
            continue;
        }
        p.image_requested.insert(key.clone());
        p.image_pending.insert(key.clone(), Vec::new());
        let path = format!("/api/ticket/{}/file/{}", enc(id), enc(&name));
        net::open_stream(
            &s.handle,
            path,
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |s: &mut State, event, tx| {
                let key = key.clone();
                match event {
                    StreamMsg::Data(chunk) => {
                        if let Some(buf) = s.board.panel.image_pending.get_mut(&key) {
                            if buf.len().saturating_add(chunk.len()) <= IMAGE_LIMIT {
                                buf.extend(chunk);
                            } else {
                                s.board.panel.image_pending.remove(&key);
                                s.board.panel.image_failed.insert(key);
                            }
                        }
                    }
                    StreamMsg::End(error) => {
                        let Some(bytes) = s.board.panel.image_pending.remove(&key) else {
                            return;
                        };
                        if error.is_none() && !bytes.is_empty() {
                            if let Some(cache) = &s.image_cache {
                                let image = cache.load(bytes);
                                s.board.panel.images.insert(key, image);
                                s.model.bump();
                                return;
                            }
                        }
                        s.board.panel.image_failed.insert(key);
                        tx.animated();
                    }
                    StreamMsg::Open { .. } => {}
                }
            }),
        );
    }
}

fn detail_from_response(v: &Value) -> Option<Value> {
    if v.get("id").is_some() && v.get("title").is_some() {
        return Some(v.clone());
    }
    if let Some(ticket) = v.get("ticket").filter(|t| t.is_object()) {
        if ticket.get("goal").is_some() || ticket.get("log").is_some() || ticket.get("done_when").is_some() {
            return Some(ticket.clone());
        }
    }
    None
}

fn mutation(
    s: &mut State,
    id: &str,
    method: &'static str,
    path: String,
    body: Value,
    clear_answer: bool,
    clear_comment: bool,
    comment_slot: bool,
) {
    if s.board.panel.busy {
        return;
    }
    s.board.panel.busy = true;
    s.board.panel.action_error = None;
    s.board.panel.comment_error = None;
    s.model.bump();
    let id = id.to_owned();
    let path = path;
    net::send_detailed(&s.handle, method, path, Some(body), move |s: &mut State, r, _: &mut Tx| {
        s.board.panel.busy = false;
        let same = s.board.panel.open && s.board.panel.id.as_deref() == Some(id.as_str());
        match r {
            Ok(v) => {
                if same {
                    s.board.panel.action_error = None;
                    s.board.panel.comment_error = None;
                    s.board.panel.changed = false;
                    s.board.panel.delete_confirm = false;
                    if clear_answer {
                        s.board.panel.drafts.insert(id.clone(), TextEdit::new(""));
                        s.board.panel.chosen.insert(id.clone(), None);
                    }
                    if clear_comment {
                        s.board.panel.comments.insert(id.clone(), TextEdit::new(""));
                    }
                    if let Some(detail) = detail_from_response(&v) {
                        s.board.panel.detail = Some(detail.clone());
                        start_images(s, &id, &detail);
                        plan_start(s, &id);
                    } else {
                        load_detail(s);
                    }
                }
                crate::board::load(s);
                s.model.bump();
            }
            Err(e) => {
                if same {
                    if e.status == Some(409) {
                        s.board.panel.changed = true;
                        s.board.panel.action_error = None;
                        s.board.panel.comment_error = None;
                        load_detail(s);
                        crate::board::load(s);
                    } else if comment_slot {
                        s.board.panel.comment_error = Some(e.message);
                    } else {
                        s.board.panel.action_error = Some(e.message);
                    }
                } else {
                    crate::board::load(s);
                }
                s.model.bump();
            }
        }
    });
}

pub(crate) fn send_start(s: &mut State, id: &str, directory: Option<String>) {
    let detail = s.board.panel.detail.clone().unwrap_or_else(|| json!({}));
    let text = s.board.panel.drafts.get(id).map(|d| d.text.trim().to_owned()).unwrap_or_default();
    let mut body = Value::Object(crate::start_choice::fields(s, &Slot::Ticket(id.to_owned())));
    if let Some(v) = detail.get("run_in").filter(|v| !v.is_null()) {
        body["run_in"] = v.clone();
    }
    if let Some(dir) = directory {
        body["directory"] = json!(dir);
    }
    if !text.is_empty() {
        body["text"] = json!(text);
    }
    mutation(s, id, "POST", format!("/api/ticket/{}/start", enc(id)), body, true, false, false);
}

pub(crate) fn send_answer(s: &mut State, id: &str) {
    let text = s.board.panel.drafts.get(id).map(|d| d.text.trim().to_owned()).unwrap_or_default();
    let chosen = s.board.panel.chosen.get(id).copied().flatten();
    if chosen.is_none() && text.is_empty() {
        s.board.panel.action_error = Some("Pick an option or write an answer.".into());
        s.model.bump();
        return;
    }
    let mut body = json!({});
    if let Some(i) = chosen {
        body["option"] = json!(i + 1);
    }
    if !text.is_empty() {
        body["text"] = json!(text);
    }
    mutation(s, id, "POST", format!("/api/ticket/{}/answer", enc(id)), body, true, false, false);
}

pub(crate) fn send_back(s: &mut State, id: &str) {
    let text = s.board.panel.drafts.get(id).map(|d| d.text.trim().to_owned()).unwrap_or_default();
    if text.is_empty() {
        s.board.panel.action_error = Some("Write what to send back.".into());
        s.model.bump();
        return;
    }
    mutation(s, id, "POST", format!("/api/ticket/{}/answer", enc(id)), json!({"text": text}), true, false, false);
}

pub(crate) fn accept(s: &mut State, id: &str) {
    let mut body = json!({"status": "done"});
    if let Some(rev) = s.board.panel.detail.as_ref().and_then(|d| d.get("revision")).filter(|v| !v.is_null()) {
        body["revision"] = rev.clone();
    }
    mutation(s, id, "PATCH", format!("/api/ticket/{}", enc(id)), body, false, false, false);
}

pub(crate) fn move_status(s: &mut State, id: &str, status: &str) {
    let mut body = json!({"status": status});
    if let Some(rev) = s.board.panel.detail.as_ref().and_then(|d| d.get("revision")).filter(|v| !v.is_null()) {
        body["revision"] = rev.clone();
    }
    mutation(s, id, "PATCH", format!("/api/ticket/{}", enc(id)), body, false, false, false);
}

pub(crate) fn comment(s: &mut State, id: &str) {
    let text = s.board.panel.comments.get(id).map(|d| d.text.trim().to_owned()).unwrap_or_default();
    if text.is_empty() {
        s.board.panel.comment_error = Some("Write a comment first.".into());
        s.model.bump();
        return;
    }
    mutation(s, id, "POST", format!("/api/ticket/{}/comment", enc(id)), json!({"text": text}), false, true, true);
}

pub(crate) fn delete(s: &mut State, id: &str) {
    if s.board.panel.busy {
        return;
    }
    s.board.panel.busy = true;
    s.board.panel.action_error = None;
    s.model.bump();
    let id = id.to_owned();
    net::send_detailed(&s.handle, "DELETE", format!("/api/ticket/{}", enc(&id)), None, move |s: &mut State, r, _: &mut Tx| {
        s.board.panel.busy = false;
        let same = s.board.panel.open && s.board.panel.id.as_deref() == Some(id.as_str());
        match r {
            Ok(_) => {
                if same {
                    close(s);
                }
                crate::board::load(s);
                s.model.bump();
            }
            Err(e) => {
                if same {
                    if e.status == Some(409) {
                        s.board.panel.changed = true;
                        s.board.panel.delete_confirm = false;
                        load_detail(s);
                        crate::board::load(s);
                    } else {
                        s.board.panel.action_error = Some(e.message);
                    }
                }
                s.model.bump();
            }
        }
    });
}

/// A panel button. The main one is almost white; all are the same size.
fn button(key: String, label: &str, primary: bool, destructive: bool, disabled: bool, t: &Tokens) -> El {
    let ink = if primary { t.on_contrast } else if destructive { t.error } else { t.text };
    let b = el().key(key).h(34.0).min_w(ANSWER_W).px(12.0).radius(m::RADIUS_CONTROL).center()
        .border(1.0, if primary { t.contrast } else { t.border_strong })
        .role("button").label(label.to_owned()).disabled(disabled)
        .child(text(label.to_owned()).font(BASE_MED).color(ink).truncate());
    let b = if primary { b.fill(t.contrast).hover_fill(t.contrast.mix(t.canvas, 0.12)) } else { b.hover_fill(t.hover) };
    if disabled { b.opacity(0.45) } else { b }
}

/// The answers of a card stand at its right.
fn answers(buttons: impl IntoIterator<Item = El>) -> El { row().w_full().gap(8.0).justify_end().children(buttons) }

/// A field names itself in its placeholder.
fn field(area: El, t: &Tokens) -> El {
    col().w_full().px(12.0).py(8.0).radius(m::RADIUS_CONTROL).border(1.0, t.border_strong).child(area)
}

fn field_kit(k: &Kit) -> Kit {
    let mut k = k.clone();
    k.ty.ui = BASE;
    k.metrics.text_area = Some(rune_kit::TextAreaMetrics { style: BASE, padding: 0.0 });
    k
}

pub(crate) fn answer_box(s: &State, id: &str, k: &Kit, placeholder: &str, label: &str, t: &Tokens) -> El {
    let empty = TextEdit::new("");
    let draft = s.board.panel.drafts.get(id).unwrap_or(&empty);
    let idc = id.to_owned();
    let area = TextArea::new(draft)
        .placeholder(placeholder.to_owned())
        .plain()
        .auto_grow(1, 6)
        .label(label.to_owned())
        .on_edit(move |s: &mut State| {
            s.board.panel.drafts.entry(idc.clone()).or_insert_with(|| TextEdit::new(""))
        })
        .on_change(|s: &mut State, _| s.model.bump())
        .build(&field_kit(k))
        .key(format!("board-panel-input-{id}"))
        .w_full();
    field(area, t)
}

pub(crate) fn comment_box(s: &State, id: &str, k: &Kit, t: &Tokens) -> El {
    let empty = TextEdit::new("");
    let draft = s.board.panel.comments.get(id).unwrap_or(&empty);
    let idc = id.to_owned();
    let area = TextArea::new(draft)
        .placeholder("Add a comment".to_owned())
        .plain()
        .auto_grow(1, 4)
        .label("Comment")
        .on_edit(move |s: &mut State| {
            s.board.panel.comments.entry(idc.clone()).or_insert_with(|| TextEdit::new(""))
        })
        .on_change(|s: &mut State, _| s.model.bump())
        .build(&field_kit(k))
        .key(format!("board-panel-comment-{id}"))
        .w_full();
    let idc = id.to_owned();
    let busy = s.board.panel.busy;
    let b = button("board-panel-comment-button".into(), "Comment", false, false, busy, t)
        .on_press(move |s: &mut State, _: &mut Tx| comment(s, &idc));
    let mut c = col().key("board-panel-comment-block").w_full().gap(8.0).child(field(area, t))
        .children((!draft.text.trim().is_empty()).then(|| answers([b])));
    if let Some(e) = &s.board.panel.comment_error {
        c = c
            .child(text(e.clone()).font(META).color(t.error).wrap().key("board-panel-comment-error"));
    }
    c
}

/// One of the offered answers: a ring, its words, and which one the agent recommends.
pub(crate) fn option_row(id: &str, i: usize, label: &str, recommended: bool, chosen: bool, busy: bool, t: &Tokens) -> El {
    let ring = el().size(16.0, 16.0).radius(8.0).border(1.5, if chosen { t.text } else { t.muted }).center()
        .children(chosen.then(|| el().size(8.0, 8.0).radius(4.0).fill(t.text)));
    let idc = id.to_owned();
    row().key(format!("board-panel-option-{id}-{}", i + 1)).w_full().min_h(38.0).px(12.0).py(8.0).gap(11.0).items_start()
        .radius(m::RADIUS_CONTROL).border(1.0, if chosen { t.secondary } else { t.border_strong }).hover_fill(t.hover)
        .role("radio").label(format!("Option {}: {label}", i + 1)).checked(chosen).disabled(busy)
        .child(el().h(20.0).center().child(ring))
        .child(text(label.to_owned()).font(BASE).color(t.text).wrap().grow(1.0).shrink().min_w(0.0))
        .children(recommended.then(|| el().h(20.0).center().child(text("Recommended").font(META).color(t.muted))))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if s.board.panel.busy {
                return;
            }
            s.board.panel.chosen.insert(idc.clone(), Some(i));
            s.model.bump();
            tx.instant();
        })
}

pub(crate) fn thumbnails(s: &State, id: &str, names: &[String], t: &Tokens) -> El {
    let mut list = row().gap(8.0).flex_wrap();
    for (n, name) in names.iter().enumerate() {
        let key = (id.to_owned(), name.clone());
        let mut box_ = el()
            .key(format!("board-panel-image-{id}-{n}"))
            .size(112.0, 84.0)
            .radius(m::RADIUS_SMALL)
            .border(1.0, t.border)
            .fill(t.canvas);
        if let Some(pixels) = s.board.panel.images.get(&key) {
            box_ = box_.pixels_fit(pixels.pixels(), rune::SurfaceFit::Fill);
        }
        let key_for_click = key.clone();
        let title = name.clone();
        box_ = box_
            .role("button")
            .label(format!("Enlarge {name}"))
            .on_press(move |s: &mut State| s.board.panel.preview = Some(key_for_click.clone()));
        list = list.child(
            col()
                .key(format!("board-panel-image-cell-{id}-{n}"))
                .w(112.0)
                .gap(4.0)
                .child(box_)
                .child(text(title).font(META).color(t.muted).truncate()),
        );
    }
    list
}

fn who(s: &State, by: &str, d: &Value) -> String {
    if by == "user" {
        return "You".to_owned();
    }
    if by == "nexus" || by.is_empty() {
        return "Nexus".to_owned();
    }
    if let Some(a) = d["sessions"].as_array() {
        if let Some(title) = a
            .iter()
            .find(|x| x["id"].as_str() == Some(by))
            .and_then(|x| x["title"].as_str())
            .filter(|x| !x.trim().is_empty())
        {
            // With one session it is clear who wrote.
            return if a.len() == 1 { "Agent".to_owned() } else { title.to_owned() };
        }
    }
    if let Some(title) = s.model.sessions.get(by).map(|x| x.title.clone()).filter(|x| !x.trim().is_empty()) {
        return title;
    }
    "Agent".to_owned()
}

/// A part of the ticket under its quiet heading.
fn section(title: &str, body: El, t: &Tokens) -> El {
    col().w_full().gap(7.0)
        .child(text(title.to_owned()).font(META_MED).color(t.muted))
        .child(body)
}

pub(crate) fn start_target(s: &State, d: &Value) -> (String, Option<String>) {
    if d["project_id"].is_null() {
        match s.project.as_ref().and_then(|p| s.model.projects.get(p)) {
            Some(p) => (format!("Start in {}", p.name), Some(p.path.clone())),
            None => ("Start".to_owned(), None),
        }
    } else {
        ("Start".to_owned(), None)
    }
}

/// How the question is answered.
fn actions_block(s: &State, id: &str, d: &Value, k: &Kit, t: &Tokens) -> Option<El> {
    let busy = s.board.panel.busy;
    let kind = d["needs_you"]["kind"].as_str().unwrap_or("");
    // A review's picked option is the answer: accepting would drop it.
    let picked = s.board.panel.chosen.get(id).copied().flatten().is_some();
    let session = d.get("session").filter(|x| !x.is_null());
    let session_id = session
        .and_then(|x| x["id"].as_str())
        .filter(|x| !x.is_empty())
        .or_else(|| {
            d["sessions"]
                .as_array()
                .and_then(|a| a.last())
                .and_then(|x| x["id"].as_str())
                .filter(|x| !x.is_empty())
        })
        .unwrap_or("")
        .to_owned();

    let mut block = col().key("board-panel-actions").w_full().gap(8.0);
    let mut has = false;
    let idc = id.to_owned();

    if kind == "session" {
        if !session_id.is_empty() {
            let sid = session_id.clone();
            block = block.child(answers([
                button("board-panel-open-session".into(), "Open session", true, false, busy, t).on_press(
                    move |s: &mut State, _: &mut Tx| open_session(s, &sid),
                ),
            ]));
            has = true;
        }
    } else if kind == "review" && !picked {
        block = block.child(answer_box(s, id, k, "What should change?", "Send back", t));
        let a = idc.clone();
        let sb = idc.clone();
        let buttons = answers([
            button("board-panel-send-back".into(), "Send back", false, false, busy, t)
                .on_press(move |s: &mut State, _: &mut Tx| send_back(s, &sb)),
            button("board-panel-accept".into(), "Accept", true, false, busy, t)
                .on_press(move |s: &mut State, _: &mut Tx| accept(s, &a)),
        ]);
        block = block.child(buttons);
        has = true;
    } else if matches!(kind, "decision" | "blocked" | "review") {
        let placeholder = if kind == "blocked" {
            "Write an answer"
        } else {
            "Add a note"
        };
        block = block.child(answer_box(s, id, k, placeholder, "Answer", t));
        let idc = idc.clone();
        block = block.child(answers([
            button("board-panel-send-answer".into(), "Send answer", true, false, busy, t)
                .on_press(move |s: &mut State, _: &mut Tx| send_answer(s, &idc)),
        ]));
        has = true;
    }
    let problem = problems(s, t);
    (has || problem.is_some()).then(|| block.children(problem))
}

/// What the ticket asks, and everything needed to answer it, in the ticket's one filled card.
fn question_card(s: &State, id: &str, d: &Value, n: &Value, k: &Kit, t: &Tokens) -> El {
    let kind = n["kind"].as_str().unwrap_or("");
    let question = nonempty(n, "question");
    // What kind of question it is, and since when, is in the state line above.
    let words = question.unwrap_or(if kind == "session" { "Its session waits for your answer." } else { "Nothing more was said." });
    let style = if words.chars().count() > 160 { NOW } else { ASK };
    let head = text(words.to_owned()).font(style).color(t.text).wrap().selectable(true);
    let mut q = col().key("board-panel-question").w_full().gap(12.0).px(16.0).py(15.0).radius(m::RADIUS_CARD)
        .fill(t.panel).border(1.0, t.border).child(head);
    let images: Vec<String> = n["images"].as_array()
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    if !images.is_empty() { q = q.child(thumbnails(s, id, &images, t)); }
    if let Some(opts) = n["options"].as_array().filter(|a| !a.is_empty()) {
        let rec = n["recommended"].as_u64();
        let chosen = s.board.panel.chosen.get(id).copied().flatten();
        q = q.child(col().w_full().gap(8.0).children(opts.iter().enumerate().map(|(i, opt)| {
            option_row(id, i, opt.as_str().unwrap_or(""), rec == Some((i + 1) as u64), chosen == Some(i), s.board.panel.busy, t)
        })));
    }
    q.children(actions_block(s, id, d, k, t))
}

/// A ticket whose file cannot be read: why, where it is, and a way to it.
fn broken_card(d: &Value, err: &str, t: &Tokens) -> El {
    let mut c = col().key("board-panel-file-error").w_full().gap(8.0).px(16.0).py(15.0).radius(m::RADIUS_CARD)
        .fill(t.panel).border(1.0, t.border)
        .child(text("This ticket's file could not be read").font(BASE_MED).color(t.error))
        .child(text(err.to_owned()).font(BASE).color(t.error).wrap().selectable(true));
    if let Some(path) = nonempty(d, "path").map(str::to_owned) {
        c = c.child(text(path.clone()).font(MONO).color(t.secondary).wrap().selectable(true).key("board-panel-file-path"))
            .child(answers([button("board-panel-reveal-file".into(), "Reveal file", false, false, false, t)
                .on_press(move |s: &mut State, _: &mut Tx| crate::open_path::reveal(s, &path))]));
    }
    c
}

/// What goes on, top to bottom: where it stands, what is left, and what happened. A ticket nobody has worked on
/// yet has only its goal to tell.
fn story(s: &State, id: &str, d: &Value, k: &Kit, t: &Tokens) -> El {
    let mut c = col().key("board-panel-story").w_full().gap(24.0).justify_start();
    if let Some(now) = nonempty(d, "now") {
        c = c.child(section("Now", text(now.to_owned()).font(NOW).color(t.text).wrap().selectable(true), t));
    } else {
        c = c.children(goal(d, t));
    }
    if let Some(items) = d["done_when"].as_array().filter(|a| !a.is_empty()) {
        let mut list = col().w_full().gap(4.0);
        for item in items {
            let done = item["done"].as_bool() == Some(true);
            let words = item["text"].as_str().unwrap_or("");
            list = list.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_start()
                    .child(el().size(14.0, 20.0).center().child(if done { text("✓").font(META).color(t.muted) }
                        else { el().size(11.0, 11.0).radius(5.5).border(1.5, t.secondary) }))
                    .child(
                        text(words.to_owned())
                            .font(BASE)
                            .color(if done { t.muted } else { t.text })
                            .wrap()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .selectable(true),
                    ),
            );
        }
        let (done, total) = (items.iter().filter(|x| x["done"].as_bool() == Some(true)).count(), items.len());
        c = c.child(section(&format!("Done when · {done} of {total}"), list, t));
    }

    let mut log = col().key("board-panel-log").w_full().gap(12.0);
    if let Some(entries) = d["log"].as_array() {
        let shown = if s.board.panel.log_all { entries.len() } else { LOG_PAGE };
        for entry in entries.iter().rev().take(shown) {
            let by = entry["by"].as_str().unwrap_or("");
            let author = who(s, by, d);
            let time = entry["time"].as_str().unwrap_or("");
            let words = entry["text"].as_str().unwrap_or("");
            let mut e = col()
                .w_full()
                .gap(3.0)
                .child(
                    text(format!("{} · {author}", stamp_text(time)))
                        .font(META)
                        .color(t.muted)
                        .wrap(),
                );
            if !words.trim().is_empty() {
                e = e.child(
                    text(words.to_owned())
                        .font(BASE)
                        .color(t.text)
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .selectable(true),
                );
            }
            let images: Vec<String> = entry["images"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default();
            if !images.is_empty() {
                e = e.child(thumbnails(s, id, &images, t));
            }
            log = log.child(e);
        }
    }
    let hidden = d["log"].as_array().map_or(0, |a| a.len().saturating_sub(LOG_PAGE));
    if hidden > 0 && !s.board.panel.log_all {
        log = log.child(row().key("board-panel-log-all").h(28.0).center_y().role("button").label("Show the whole log").hover_group()
            .child(text(format!("Show {hidden} earlier")).font(META).color(t.muted).group_color(t.text))
            .on_press(|s: &mut State, _: &mut Tx| { s.board.panel.log_all = true; s.model.bump(); }));
    }
    c = c.child(section(if d["log"].as_array().is_some_and(|a| !a.is_empty()) { "What happened" } else { "Comments" },
        log.child(comment_box(s, id, k, t)), t));

    c
}

fn goal(d: &Value, t: &Tokens) -> Option<El> {
    nonempty(d, "goal").map(|goal| section("Goal", text(goal.to_owned()).font(BASE).color(t.text).wrap().selectable(true), t))
}

/// The background: what was asked for, what was decided, and where the work is.
fn background(s: &State, d: &Value, k: &Kit, t: &Tokens) -> Option<El> {
    let listed = |key: &str| d[key].as_array().is_some_and(|a| !a.is_empty());
    let told = nonempty(d, "now").is_some() && nonempty(d, "goal").is_some();
    if !told && !listed("decisions") && !listed("sessions")
        && ["worktree", "branch", "plan", "other"].iter().all(|key| nonempty(d, key).is_none())
    {
        return None;
    }
    let mut c = col().key("board-panel-background").w_full().gap(24.0).justify_start();
    if let Some(items) = d["sessions"].as_array().filter(|a| !a.is_empty()) {
        let mut list = col().w_full().gap(2.0);
        for (n, se) in items.iter().enumerate() {
            let sid = se["id"].as_str().unwrap_or("");
            if sid.is_empty() {
                continue;
            }
            let title = se["title"].as_str().filter(|x| !x.trim().is_empty()).unwrap_or(sid);
            let busy = se["busy"].as_bool() == Some(true) || s.model.busy(sid);
            let archived = se["archived"].as_bool() == Some(true);
            let mut line = row().w_full().gap(6.0).center_y()
                .child(text(title.to_owned()).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0));
            if busy {
                line = line.child(rune_kit::Spinner::new().size(12.0).color(t.info).build(k));
            }
            // The last session is the current one, and the ticket's place is where it works.
            let place = (n + 1 == items.len()).then(|| crate::board::place(d)).flatten();
            if let Some((name, linked)) = place {
                line = line.children(linked.then(|| icon(&ic::WORKTREE, 13.0).color(t.muted)))
                    .child(text(if linked { name } else { format!("⌥ {name}") }).font(META).color(t.muted).truncate().max_w(160.0));
            } else if archived {
                line = line.child(text("Archived").font(META).color(t.muted));
            }
            line = line.child(icon(&ic::CHEVRON_RIGHT, 14.0).color(t.muted));
            let sidc = sid.to_owned();
            list = list.child(
                el()
                    .key(format!("board-panel-session-{sid}"))
                    .w_full()
                    .min_h(28.0)
                    .justify_center()
                    .radius(m::RADIUS_SMALL)
                    .role("button")
                    .label(format!("Open session {title}{}", if busy { ", working" } else { "" }))
                    .hover_fill(t.hover)
                    .child(line)
                    .on_press(move |s: &mut State, _: &mut Tx| open_session(s, &sidc)),
            );
        }
        c = c.child(section("Sessions", list, t));
    }

    if nonempty(d, "now").is_some() {
        c = c.children(goal(d, t));
    }

    if let Some(items) = d["decisions"].as_array().filter(|a| !a.is_empty()) {
        let list = items.iter().map(|item| {
            let words = item["text"].as_str().unwrap_or("").to_owned();
            col().w_full().gap(1.0)
                .child(text(stamp_text(item["date"].as_str().unwrap_or(""))).font(META).color(t.muted))
                .child(text(words).font(BASE).color(t.secondary).wrap().selectable(true))
        });
        c = c.child(section("Decisions", col().w_full().gap(10.0).children(list), t));
    }

    let wt = nonempty(d, "worktree");
    let br = nonempty(d, "branch");
    if wt.is_some() || br.is_some() {
        let mut ws = col().key("board-panel-workspace").w_full().gap(6.0);
        if let Some(wt) = wt {
            ws = ws.child(
                col().w_full().gap(2.0)
                    .child(text("Worktree").font(META).color(t.muted))
                    .child(text(wt.to_owned()).font(MONO).color(t.secondary).wrap().selectable(true)),
            );
        }
        if let Some(br) = br {
            ws = ws.child(
                col().w_full().gap(2.0)
                    .child(text("Branch").font(META).color(t.muted))
                    .child(text(br.to_owned()).font(MONO).color(t.secondary).wrap().selectable(true)),
            );
        }
        c = c.child(section("Workspace", ws, t));
    }

    if let Some(plan) = nonempty(d, "plan") {
        c = c.child(section("Plan", text(plan.to_owned()).font(MONO).color(t.secondary).wrap().selectable(true), t));
    }

    if let Some(other) = nonempty(d, "other") {
        let md = Markdown::new(other.to_owned())
            .style(crate::theme::prose(s.resolved_dark.get()).clone())
            .selectable(true)
            .wrap_code(true)
            .wrap_anywhere(true)
            .build(k)
            .w_full()
            .key("board-panel-other");
        c = c.child(section("More", md, t));
    }
    Some(c)
}

fn menu_action(key: &str, label: &str, t: &Tokens) -> El {
    el()
        .key(key)
        .w_full()
        .h(30.0)
        .px(10.0)
        .center_y()
        .radius(m::RADIUS_SMALL)
        .role("button")
        .label(label.to_owned())
        .hover_fill(t.hover)
        .child(text(label.to_owned()).font(BASE).color(t.text))
}

/// How the ticket stands, in one line: its state first, then how far it is.
fn state_line(s: &State, id: &str, v: &Value, k: &Kit, t: &Tokens) -> El {
    let needs = v.get("needs_you").filter(|n| n.is_object());
    let busy = crate::board::working(s, v);
    let status = v["status"].as_str().unwrap_or("todo");
    let (mark, words) = if nonempty(v, "error").is_some() {
        (None, "Its file can't be read".to_owned())
    } else if let Some(n) = needs {
        (Some(crate::ui::needs_mark(t, 9.0)), kind_words(n["kind"].as_str().unwrap_or("")).to_owned())
    } else if busy {
        let spinner = rune_kit::Spinner::new().size(12.0).color(crate::board::work_color(s, v, t)).build(k);
        let words = match crate::board::subagents(s, v) {
            Some((working, total)) if working > 0 => format!("Working, with {working} of {total} subagents"),
            _ => "Working".to_owned(),
        };
        (Some(spinner.key(format!("board-panel-working-{id}"))), words)
    } else {
        (None, match status { "done" => "Done", "in_progress" => "Paused, nobody is working on it", _ => "To do" }.to_owned())
    };
    let mut facts = vec![crate::board::id_text(v, crate::board::mixed(s))];
    let at = needs.map_or(&v["updated"], |n| &n["asked"]).as_f64().filter(|x| *x > 0.0);
    if let Some(at) = at {
        let ago = crate::fmt::ago(at, s.now);
        facts.push(if needs.is_some() { format!("asked {ago}") } else { format!("updated {ago}") });
    }
    row().key("board-panel-state").w_full().gap(8.0).center_y()
        .children(mark)
        .child(text(words).font(BASE_MED).color(t.text))
        .child(text(facts.join(" · ")).font(META).color(t.muted).truncate().shrink().min_w(0.0))
}

/// Close what lies over the ticket first, then the ticket.
fn dismiss(s: &mut State) {
    if crate::pickers::drop_start(s) {
        return;
    }
    let p = &mut s.board.panel;
    if p.preview.take().is_some() || std::mem::take(&mut p.menu_open) || std::mem::take(&mut p.delete_confirm) {
        s.model.bump();
    } else {
        close(s);
    }
}

fn open_session(s: &mut State, id: &str) {
    close(s);
    app::open_session(s, id.to_owned());
}

/// The one thing to do next, with a message for it: start, continue, or look at the session at work. Where it
/// creates a session, its agent, model and effort stand before the button.
fn next_step(s: &State, id: &str, d: &Value, k: &Kit, t: &Tokens, over: &mut Vec<El>) -> Option<El> {
    let off = s.board.panel.busy;
    let status = d["status"].as_str().unwrap_or("todo");
    let idc = id.to_owned();
    let (button, message) = match status {
        "todo" => {
            let (label, directory) = start_target(s, d);
            (button("board-panel-start".into(), &label, true, false, off, t)
                .on_press(move |s: &mut State, _: &mut Tx| send_start(s, &idc, directory.clone())), true)
        }
        "in_progress" if crate::board::working(s, d) => {
            let sid = nonempty(&d["session"], "id")?.to_owned();
            (button("board-panel-open-session".into(), "Open session", true, false, off, t)
                .on_press(move |s: &mut State, _: &mut Tx| open_session(s, &sid)), false)
        }
        "in_progress" => (button("board-panel-continue".into(), "Continue", true, false, off, t)
            .on_press(move |s: &mut State, _: &mut Tx| send_start(s, &idc, None)), true),
        _ => return None,
    };
    let placeholder = if status == "todo" { "Anything to add before it starts?" } else { "Say what to do next" };
    let left = if message { answer_box(s, id, k, placeholder, "Message", t) } else { el() };
    let step = col().key("board-panel-actions").w_full().gap(8.0);
    let step = if message && crate::start_choice::starts_session(d) {
        let chips = crate::start_choice::chips(s, &Slot::Ticket(id.to_owned()), off, k, t, over);
        step.child(left).child(row().w_full().gap(10.0).center_y().justify_end().child(chips).child(button))
    } else {
        step.child(row().w_full().gap(10.0).items_end().child(el().grow(1.0).shrink().min_w(0.0).child(left)).child(button))
    };
    Some(step.children(problems(s, t)))
}

/// Why the last action did not go through.
fn problems(s: &State, t: &Tokens) -> Option<El> {
    let line = |key: &str, words: String, ink: rune::Color| text(words).font(BASE).color(ink).wrap().key(key.to_owned());
    if s.board.panel.changed {
        return Some(line("board-panel-changed", "This ticket changed. Review it and try again.".into(), t.warning));
    }
    s.board.panel.action_error.as_ref().map(|e| line("board-panel-error", e.clone(), t.error))
}

/// The ticket over the board: what goes on at the left, its background at the right, and the next step below.
pub fn modal(s: &State, k: &Kit, t: &Tokens, window_w: f32, layer: &mut Vec<El>) {
    if !s.board.panel.open {
        return;
    }
    let id = s.board.panel.id.clone().unwrap_or_default();
    let detail = s.board.panel.detail.as_ref();
    let broken = detail.and_then(|d| nonempty(d, "error")).is_some();
    let status = detail
        .and_then(|d| d["status"].as_str())
        .unwrap_or("todo")
        .to_owned();

    // The card is on the board before its detail arrives.
    let listed = s.board.list.as_ref().and_then(|l| l.iter().find(|v| v["id"].as_str() == Some(id.as_str())));
    let title = detail.or(listed).map_or("", crate::board::title_of).to_owned();
    let tool = |key: &'static str, label: &'static str, mark: &'static rune::Icon| el().key(key).size(28.0, 28.0).center()
        .radius(m::RADIUS_SMALL).role("button").label(label).hover_fill(t.hover).child(icon(mark, 16.0).color(t.secondary));
    // The menu lies over the modal, so it is layered after it.
    let mut over = Vec::new();
    let mut tools = row().gap(4.0).center_y();
    if detail.is_some() && !broken {
        let trigger = tool("board-panel-menu", "Ticket actions", &ic::MORE)
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.board.panel.menu_open = !s.board.panel.menu_open;
                s.model.bump();
                tx.instant();
            });
        let mut items = col().key("board-panel-menu-list").w(196.0).gap(1.0).padding(4.0);
        if status != "todo" {
            let idc = id.clone();
            items = items.child(
                menu_action("board-panel-move-todo", "Move to To do", t).on_press(move |s: &mut State, tx: &mut Tx| {
                    s.board.panel.menu_open = false;
                    move_status(s, &idc, "todo");
                    tx.instant();
                }),
            );
        }
        if status != "done" {
            let idc = id.clone();
            items = items.child(
                menu_action("board-panel-move-done", "Move to Done", t).on_press(move |s: &mut State, tx: &mut Tx| {
                    s.board.panel.menu_open = false;
                    move_status(s, &idc, "done");
                    tx.instant();
                }),
            );
        }
        items = items.child(
            menu_action("board-panel-delete", "Delete…", t).on_press(move |s: &mut State, tx: &mut Tx| {
                s.board.panel.menu_open = false;
                s.board.panel.delete_confirm = true;
                s.model.bump();
                tx.instant();
            }),
        );
        let popover = Popover::new("board-panel-menu-popover")
            .trigger(trigger)
            .open(s.board.panel.menu_open)
            .placement(Placement::BottomEnd)
            .gutter(4.0)
            .padding(0.0)
            .width(206.0)
            .label("Ticket actions")
            .on_close(|s: &mut State| s.board.panel.menu_open = false)
            .child(items)
            .build(k, &mut over);
        tools = tools.child(popover);
    }

    tools = tools.child(
        tool("board-panel-close", "Close ticket", &ic::X)
            .on_press(|s: &mut State, _: &mut Tx| close(s)),
    );
    let mut top = col().key("board-panel-header").w_full().border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(col().w_full().px(EDGE).pt(18.0).pb(14.0).gap(5.0)
            .child(row().w_full().gap(12.0).items_start()
                .child(text(title.clone()).font(TITLE).color(t.text).wrap().max_lines(3).selectable(true).grow(1.0).shrink().min_w(0.0).key("board-panel-title"))
                .child(tools))
            .children(detail.or(listed).map(|v| state_line(s, &id, v, k, t))));
    if s.board.panel.delete_confirm {
        let idc = id.clone();
        let busy = s.board.panel.busy;
        top = top.child(
            col()
                .key("board-panel-delete-confirm")
                .w_full()
                .gap(8.0)
                .px(22.0)
                .py(12.0)
                .fill(t.panel)
                .border_sides([1.0, 0.0, 1.0, 0.0], t.border)
                .child(text("Delete this ticket?").font(BASE_MED).color(t.text))
                .child(
                    text("Its sessions and worktrees stay.")
                        .font(META)
                        .color(t.secondary),
                )
                .child(
                    row().gap(8.0)
                        .child(button("board-panel-delete-cancel".into(), "Cancel", false, false, false, t)
                            .on_press(|s: &mut State, _: &mut Tx| { s.board.panel.delete_confirm = false; s.model.bump(); }))
                        .child(button("board-panel-delete-confirm-button".into(), "Delete", false, true, busy, t)
                            .on_press(move |s: &mut State, _: &mut Tx| delete(s, &idc))),
                ),
        );
    }

    let scroll = |key: String, content: El| col().key(key).min_h(0.0).h_full().justify_start()
        .scroll(rune::ScrollSpec::default())
        .maintain_visible_content_position(rune::MaintainVisibleContentPosition::new())
        .px(EDGE).pt(20.0).pb(24.0)
        .child(content)
        .scroll_bar_styled(crate::theme::scroll_style(t));
    let note = |key: &str, words: String, ink: rune::Color| text(words).font(BASE).color(ink).wrap().key(key.to_owned());
    let body = match detail {
        Some(d) if broken => scroll(format!("board-panel-scroll-{id}"), broken_card(d, nonempty(d, "error").unwrap_or_default(), t)).w_full(),
        Some(d) => {
            let needs = d.get("needs_you").filter(|n| !n.is_null());
            let main = col().key("board-panel-content").w_full().gap(24.0).justify_start()
                .children(needs.map(|n| question_card(s, &id, d, n, k, t)))
                .child(story(s, &id, d, k, t));
            let side = background(s, d, k, t);
            if let (Some(side), true) = (&side, window_w >= TWO_COLUMNS) {
                row().w_full().h_full().min_h(0.0).items_stretch()
                    .child(scroll(format!("board-panel-scroll-{id}"), main).grow(1.0).flex_basis(0.0).shrink().min_w(0.0))
                    .child(scroll(format!("board-panel-side-{id}"), side.clone()).w(SIDE_W).border_sides([0.0, 0.0, 0.0, 1.0], t.border))
            } else {
                scroll(format!("board-panel-scroll-{id}"), main.children(side)).w_full()
            }
        }
        None => el().w_full().padding(EDGE).child(match &s.board.panel.error {
            Some(e) => note("board-panel-load-error", format!("Couldn't load this ticket: {e}"), t.error),
            None => note("board-panel-loading", "Loading ticket…".into(), t.muted),
        }),
    };
    // A question is answered where it stands; anything else has its next step below.
    let next = detail.filter(|d| !broken && d["needs_you"].is_null()).and_then(|d| next_step(s, &id, d, k, t, &mut over));
    Dialog::new("ticket", if title.is_empty() { "Ticket".to_owned() } else { title })
        .open(true)
        .width(MODAL_W)
        .height(MODAL_H)
        .header(false)
        .body_padded(false)
        .body_scrollable(false)
        .focus_return("board-list")
        .on_close(|s: &mut State| dismiss(s))
        // The ticket takes the focus, so that nothing is typed into a comment by accident.
        .child(col().key("board-panel").focusable(true).autofocus().no_focus_ring().w_full().h_full().min_h(0.0).justify_start()
            .child(top)
            .child(el().w_full().grow(1.0).shrink().min_h(0.0).child(body))
            .children(next.map(|next| el().w_full().px(EDGE).py(14.0).border_sides([1.0, 0.0, 0.0, 0.0], t.border).child(next))))
        .build(k, layer);
    layer.append(&mut over);
}

/// The enlarged picture dialog, as the timeline's image preview.
pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some((tid, name)) = &s.board.panel.preview else {
        return;
    };
    let mut image = el().size(560.0, 440.0);
    if let Some(pixels) = s.board.panel.images.get(&(tid.clone(), name.clone())) {
        image = image.pixels_fit(pixels.pixels(), rune::SurfaceFit::Fit);
    }
    let footer = crate::dialog_footer::bar(
        t,
        Some("esc close"),
        vec![
            crate::dialog_footer::button("Close", rune_kit::ButtonVariant::Ghost)
                .on_press(|s: &mut State| s.board.panel.preview = None)
                .build(k)
                .key("board-panel-image-close"),
        ],
    );
    Dialog::new("board-panel-image-preview", name.clone())
        .open(true)
        .width(620.0)
        .fit()
        .on_close(|s: &mut State| s.board.panel.preview = None)
        .child(
            col()
                .w_full()
                .items_center()
                .padding(8.0)
                .radius(4.0)
                .fill(t.card)
                .child(image),
        )
        .footer(footer)
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_names_are_words() {
        assert_eq!(kind_words("decision"), "Needs a decision");
        assert_eq!(kind_words("review"), "Ready for your review");
        assert_eq!(kind_words("blocked"), "Blocked");
        assert_eq!(kind_words("session"), "Waiting in its session");
    }

    #[test]
    fn ticket_paths_are_encoded() {
        assert_eq!(
            format!("/api/ticket/{}/file/{}", enc("NEX-1"), enc("compare one.png")),
            "/api/ticket/NEX-1/file/compare%20one.png"
        );
    }
}
