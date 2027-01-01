//! The ticket panel (`plans/102-tickets.md`): the right-hand panel opened from the board. It shows
//! the ticket, its question and answer box, the sections the reader needs, and the one main action
//! (Start, Continue, Send answer, Accept / Send back or Open session).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, atomic::AtomicBool};

use rune::{El, TextStyle, TextEdit, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit, Markdown, Placement, Popover, ScrollBar, TextArea};
use serde_json::{Value, json};

use crate::app::{self, State};
use crate::net::{self, StreamMsg};
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META, MONO};

pub const PANEL_W: f32 = 440.0;
const IMAGE_LIMIT: usize = 16 * 1024 * 1024;
const TITLE: TextStyle = TextStyle::new(18.0, 600.0).lh(24.0);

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
    pub menu_open: bool,
    pub delete_confirm: bool,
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
            menu_open: false,
            delete_confirm: false,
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

fn kind_words(kind: &str) -> &'static str {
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
    p.preview = None;
    p.seq = p.seq.wrapping_add(1);
    s.model.bump();
}

/// Escape closes the preview, menu or delete confirmation first, then the panel.
pub fn escape(s: &mut State, _: &mut Tx) -> bool {
    if !s.board.panel.open {
        return false;
    }
    if s.board.panel.preview.take().is_some() {
        s.model.bump();
        return true;
    }
    if s.board.panel.menu_open {
        s.board.panel.menu_open = false;
        s.model.bump();
        return true;
    }
    if s.board.panel.delete_confirm {
        s.board.panel.delete_confirm = false;
        s.model.bump();
        return true;
    }
    close(s);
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
    load_detail(s);
    s.model.bump();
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
    let mut body = json!({});
    for field in ["agent", "model", "effort", "run_in"] {
        if let Some(v) = detail.get(field).filter(|v| !v.is_null()) {
            body[field] = v.clone();
        }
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

fn button(key: String, label: &str, primary: bool, destructive: bool, disabled: bool, t: &Tokens) -> El {
    let fg = if primary {
        t.canvas
    } else if destructive {
        t.error
    } else {
        t.secondary
    };
    let mut b = el()
        .key(key)
        .min_h(30.0)
        .w_fit()
        .px(12.0)
        .radius(6.0)
        .center()
        .role("button")
        .label(label.to_owned())
        .disabled(disabled)
        .child(text(label.to_owned()).font(BASE_MED).color(fg).truncate());
    if primary {
        b = b.fill(t.text);
        if disabled {
            b = b.opacity(0.45);
        }
    } else {
        b = b.border(1.0, t.border).hover_fill(t.hover);
        if disabled {
            b = b.opacity(0.45);
        }
    }
    b
}

pub(crate) fn answer_box(s: &State, id: &str, k: &Kit, placeholder: &str, label: &str, t: &Tokens) -> El {
    let empty = TextEdit::new("");
    let draft = s.board.panel.drafts.get(id).unwrap_or(&empty);
    let idc = id.to_owned();
    let area = TextArea::new(draft)
        .placeholder(placeholder.to_owned())
        .auto_grow(1, 6)
        .label(label.to_owned())
        .width(None)
        .on_edit(move |s: &mut State| {
            s.board.panel.drafts.entry(idc.clone()).or_insert_with(|| TextEdit::new(""))
        })
        .on_change(|s: &mut State, _| s.model.bump())
        .build(k)
        .key(format!("board-panel-input-{id}"))
        .w_full();
    col()
        .w_full()
        .gap(6.0)
        .child(text(label.to_owned()).font(META).color(t.secondary))
        .child(area)
}

pub(crate) fn comment_box(s: &State, id: &str, k: &Kit, t: &Tokens) -> El {
    let empty = TextEdit::new("");
    let draft = s.board.panel.comments.get(id).unwrap_or(&empty);
    let idc = id.to_owned();
    let area = TextArea::new(draft)
        .placeholder("Add a comment".to_owned())
        .auto_grow(1, 4)
        .label("Comment")
        .width(None)
        .on_edit(move |s: &mut State| {
            s.board.panel.comments.entry(idc.clone()).or_insert_with(|| TextEdit::new(""))
        })
        .on_change(|s: &mut State, _| s.model.bump())
        .build(k)
        .key(format!("board-panel-comment-{id}"))
        .w_full();
    let idc = id.to_owned();
    let busy = s.board.panel.busy;
    let b = el()
        .key("board-panel-comment-button")
        .h(28.0)
        .px(10.0)
        .w_fit()
        .radius(6.0)
        .center()
        .role("button")
        .label("Comment")
        .disabled(busy)
        .border(1.0, t.border)
        .hover_fill(t.hover)
        .child(text("Comment").font(BASE_MED).color(t.secondary).truncate())
        .on_press(move |s: &mut State, _: &mut Tx| comment(s, &idc));
    let mut b = b;
    if busy {
        b = b.opacity(0.45);
    }
    let mut c = col()
        .key("board-panel-comment-block")
        .w_full()
        .gap(8.0)
        .child(area)
        .child(row().w_full().child(b));
    if let Some(e) = &s.board.panel.comment_error {
        c = c
            .child(text(e.clone()).font(META).color(t.error).wrap().key("board-panel-comment-error"));
    }
    c
}

pub(crate) fn option_row(
    id: &str,
    i: usize,
    label: &str,
    recommended: bool,
    chosen: bool,
    busy: bool,
    t: &Tokens,
) -> El {
    let ring = el().size(16.0, 16.0).radius(8.0).border(1.5, if chosen { t.text } else { t.faint }).center();
    let marker = if chosen {
        ring.child(el().size(8.0, 8.0).radius(4.0).fill(t.text))
    } else {
        ring
    };
    let mut words = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(
        text(label.to_owned())
            .font(if chosen { BASE_MED } else { BASE })
            .color(if chosen { t.text } else { t.secondary })
            .wrap(),
    );
    let idc = id.to_owned();
    let mut line = row().w_full().gap(8.0).items_start();
    line = line
        .child(el().h(20.0).center().child(marker))
        .child(el().h(20.0).center().child(text((i + 1).to_string()).font(MONO).color(t.muted).w(12.0)))
        .child(words);
    if recommended {
        line = line.child(
            el()
                .h(20.0)
                .center()
                .shrink()
                .child(text("Recommended").font(META).color(t.muted)),
        );
    }
    let r = el()
        .key(format!("board-panel-option-{id}-{}", i + 1))
        .w_full()
        .min_h(40.0)
        .px(10.0)
        .py(8.0)
        .radius(6.0)
        .border(1.0, t.border)
        .fill(if chosen { t.row_selected } else { rune::Color::TRANSPARENT })
        .hover_fill(t.hover)
        .role("radio")
        .checked(chosen)
        .disabled(busy)
        .child(line);
    r.on_press(move |s: &mut State, tx: &mut Tx| {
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
            .radius(3.0)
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
            return title.to_owned();
        }
    }
    if let Some(title) = s.model.sessions.get(by).map(|x| x.title.clone()).filter(|x| !x.trim().is_empty()) {
        return title;
    }
    by.to_owned()
}

pub(crate) fn section(title: &str, body: El, t: &Tokens) -> El {
    col()
        .w_full()
        .gap(6.0)
        .child(text(title.to_owned()).font(BASE_MED).color(t.secondary))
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

pub(crate) fn actions_block(s: &State, id: &str, d: &Value, k: &Kit, t: &Tokens) -> Option<El> {
    let busy = s.board.panel.busy;
    let kind = d["needs_you"]["kind"].as_str().unwrap_or("");
    let status = d["status"].as_str().unwrap_or("todo");
    let session = d.get("session").filter(|x| !x.is_null());
    let session_busy = session.and_then(|x| x["busy"].as_bool()).unwrap_or(false);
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
            block = block.child(
                button("board-panel-open-session".into(), "Open session", true, false, busy, t).on_press(
                    move |s: &mut State, _: &mut Tx| app::open_session(s, sid.clone()),
                ),
            );
            has = true;
        }
    } else if kind == "review" {
        block = block.child(answer_box(s, id, k, "What should be sent back?", "Send back", t));
        let a = idc.clone();
        let sb = idc.clone();
        let buttons = row()
            .w_full()
            .gap(8.0)
            .flex_wrap()
            .child(
                button("board-panel-accept".into(), "Accept", true, false, busy, t)
                    .on_press(move |s: &mut State, _: &mut Tx| accept(s, &a)),
            )
            .child(
                button("board-panel-send-back".into(), "Send back", false, false, busy, t)
                    .on_press(move |s: &mut State, _: &mut Tx| send_back(s, &sb)),
            );
        block = block.child(buttons);
        has = true;
    } else if kind == "decision" || kind == "blocked" {
        let placeholder = if kind == "blocked" {
            "Write an answer"
        } else {
            "Add a note with your choice"
        };
        block = block.child(answer_box(s, id, k, placeholder, "Answer", t));
        let idc = idc.clone();
        block = block.child(
            button("board-panel-send-answer".into(), "Send answer", true, false, busy, t)
                .on_press(move |s: &mut State, _: &mut Tx| send_answer(s, &idc)),
        );
        has = true;
    } else if status == "todo" {
        block = block.child(answer_box(s, id, k, "Optional message", "Message", t));
        let (label, directory) = start_target(s, d);
        let idc = idc.clone();
        block = block.child(
            button("board-panel-start".into(), &label, true, false, busy, t)
                .on_press(move |s: &mut State, _: &mut Tx| send_start(s, &idc, directory.clone())),
        );
        has = true;
    } else if status == "in_progress" {
        if session_busy {
            if !session_id.is_empty() {
                let sid = session_id.clone();
                block = block.child(
                    button("board-panel-open-session".into(), "Open session", true, false, busy, t).on_press(
                        move |s: &mut State, _: &mut Tx| app::open_session(s, sid.clone()),
                    ),
                );
                has = true;
            }
        } else {
            block = block.child(answer_box(s, id, k, "Optional message", "Message", t));
            let idc = idc.clone();
            block = block.child(
                button("board-panel-continue".into(), "Continue", true, false, busy, t)
                    .on_press(move |s: &mut State, _: &mut Tx| send_start(s, &idc, None)),
            );
            has = true;
        }
    }
    if s.board.panel.changed {
        block = block.child(
            text("This ticket changed. Review it and try again.")
                .font(BASE)
                .color(t.warning)
                .wrap()
                .key("board-panel-changed"),
        );
        has = true;
    }
    if let Some(e) = &s.board.panel.action_error {
        block = block
            .child(text(e.clone()).font(BASE).color(t.error).wrap().key("board-panel-error"));
        has = true;
    }
    if has { Some(block) } else { None }
}

fn heading(d: &Value, t: &Tokens) -> El {
    let title = nonempty(d, "title").unwrap_or("Untitled");
    let project = nonempty(d, "project_name").unwrap_or("Global");
    let mut heading = col()
        .key("board-panel-title")
        .w_full()
        .gap(4.0)
        .child(text(title.to_owned()).font(TITLE).color(t.text).wrap().selectable(true))
        .child(text(project.to_owned()).font(META).color(t.muted));
    if d["session"]["busy"].as_bool() == Some(true) {
        heading = heading.child(text("Running").font(META).color(t.info));
    }
    heading
}

/// The one filled area at the top of the panel: kind, question, pictures, options, answer box and
/// the main action, all inside one card.
fn question_card(s: &State, id: &str, d: &Value, n: &Value, k: &Kit, t: &Tokens) -> El {
    let kind = n["kind"].as_str().unwrap_or("");
    let mut q = col()
        .key("board-panel-question")
        .w_full()
        .gap(10.0)
        .padding(12.0)
        .radius(8.0)
        .fill(t.panel)
        .child(text(kind_words(kind)).font(BASE_MED).color(t.warning));
    if let Some(question) = nonempty(n, "question") {
        q = q.child(text(question.to_owned()).font(BASE).color(t.text).wrap().selectable(true));
    }
    let images: Vec<String> = n["images"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    if !images.is_empty() {
        q = q.child(thumbnails(s, id, &images, t));
    }
    if let Some(opts) = n["options"].as_array().filter(|a| !a.is_empty()) {
        let rec = n["recommended"].as_u64();
        let chosen = s.board.panel.chosen.get(id).copied().flatten();
        let mut rows = col().w_full().gap(6.0);
        for (i, opt) in opts.iter().enumerate() {
            let label = opt.as_str().unwrap_or("");
            rows = rows.child(option_row(
                id,
                i,
                label,
                rec == Some((i + 1) as u64),
                chosen == Some(i),
                s.board.panel.busy,
                t,
            ));
        }
        q = q.child(rows);
    }
    if let Some(actions) = actions_block(s, id, d, k, t) {
        q = q.child(actions);
    }
    q
}

pub(crate) fn detail_content(s: &State, id: &str, d: &Value, t: &Tokens) -> El {
    let mut c = col()
        .key("board-panel-main")
        .w_full()
        .gap(14.0)
        .justify_start()
        .child(heading(d, t));

    if let Some(err) = nonempty(d, "error") {
        let path = nonempty(d, "path").unwrap_or("").to_owned();
        let mut box_ = col()
            .key("board-panel-file-error")
            .w_full()
            .gap(8.0)
            .padding(12.0)
            .radius(6.0)
            .fill(t.panel)
            .border(1.0, t.border)
            .child(text("This ticket's file could not be read").font(BASE_MED).color(t.error))
            .child(text(err.to_owned()).font(BASE).color(t.error).wrap().selectable(true));
        if !path.is_empty() {
            box_ = box_.child(
                text(path.clone())
                    .font(META)
                    .color(t.secondary)
                    .wrap()
                    .selectable(true)
                    .key("board-panel-file-path"),
            );
            let reveal_path = path.clone();
            box_ = box_.child(
                button("board-panel-reveal-file".into(), "Reveal file", false, false, false, t)
                    .on_press(move |s: &mut State, _: &mut Tx| crate::open_path::reveal(s, &reveal_path)),
            );
        }
        return c.child(box_);
    }

    if let Some(n) = d.get("needs_you").filter(|n| !n.is_null()) {
        let kind = n["kind"].as_str().unwrap_or("");
        let mut q = col()
            .key("board-panel-question")
            .w_full()
            .gap(8.0)
            .child(text(kind_words(kind)).font(BASE_MED).color(t.warning));
        if let Some(question) = nonempty(n, "question") {
            q = q.child(text(question.to_owned()).font(BASE).color(t.text).wrap().selectable(true));
        }
        let images: Vec<String> = n["images"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        if !images.is_empty() {
            q = q.child(thumbnails(s, id, &images, t));
        }
        if let Some(opts) = n["options"].as_array().filter(|a| !a.is_empty()) {
            let rec = n["recommended"].as_u64();
            let chosen = s.board.panel.chosen.get(id).copied().flatten();
            let mut rows = col().w_full().gap(2.0);
            for (i, opt) in opts.iter().enumerate() {
                let label = opt.as_str().unwrap_or("");
                rows = rows.child(option_row(
                    id,
                    i,
                    label,
                    rec == Some((i + 1) as u64),
                    chosen == Some(i),
                    s.board.panel.busy,
                    t,
                ));
            }
            q = q.child(rows);
        }
        c = c.child(q);
    }

    c
}

/// The ticket's sections below the question and its answer box.
pub(crate) fn sections(s: &State, id: &str, d: &Value, k: &Kit, t: &Tokens) -> El {
    let mut c = col().key("board-panel-sections").w_full().gap(16.0).justify_start();
    if let Some(now) = nonempty(d, "now") {
        c = c.child(section(
            "Now",
            text(now.to_owned()).font(BASE).color(t.text).wrap().selectable(true),
            t,
        ));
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
                    .child(
                        text(if done { "✓" } else { "○" })
                            .font(BASE)
                            .color(if done { t.secondary } else { t.muted })
                            .w(14.0),
                    )
                    .child(
                        text(words.to_owned())
                            .font(BASE)
                            .color(if done { t.secondary } else { t.text })
                            .wrap()
                            .selectable(true),
                    ),
            );
        }
        c = c.child(section("Done when", list, t));
    }

    if let Some(goal) = nonempty(d, "goal") {
        c = c.child(section(
            "Goal",
            text(goal.to_owned()).font(BASE).color(t.text).wrap().selectable(true),
            t,
        ));
    }

    if let Some(items) = d["decisions"].as_array().filter(|a| !a.is_empty()) {
        let mut list = col().w_full().gap(8.0);
        for item in items {
            let date = item["date"].as_str().unwrap_or("");
            let words = item["text"].as_str().unwrap_or("");
            list = list.child(
                row()
                    .w_full()
                    .gap(10.0)
                    .items_start()
                    .child(
                        text(stamp_text(date))
                            .font(META)
                            .color(t.muted)
                            .w(84.0)
                            .shrink(),
                    )
                    .child(
                        text(words.to_owned())
                            .font(BASE)
                            .color(t.text)
                            .wrap()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .selectable(true),
                    ),
            );
        }
        c = c.child(section("Decisions", list, t));
    }

    let mut log = col().key("board-panel-log").w_full().gap(12.0);
    if let Some(entries) = d["log"].as_array() {
        for entry in entries.iter().rev() {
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
    log = log.child(comment_box(s, id, k, t));
    c = c.child(section("Log", log, t));

    if let Some(items) = d["sessions"].as_array().filter(|a| !a.is_empty()) {
        let mut list = col().w_full().gap(2.0);
        for se in items {
            let sid = se["id"].as_str().unwrap_or("");
            if sid.is_empty() {
                continue;
            }
            let title = se["title"].as_str().filter(|x| !x.trim().is_empty()).unwrap_or(sid);
            let busy = se["busy"].as_bool() == Some(true);
            let archived = se["archived"].as_bool() == Some(true);
            let mut line = row().w_full().gap(6.0).center_y()
                .child(text(title.to_owned()).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0));
            if busy {
                line = line.child(text("running").font(META).color(t.info));
            } else if archived {
                line = line.child(text("archived").font(META).color(t.muted));
            }
            let sidc = sid.to_owned();
            list = list.child(
                el()
                    .key(format!("board-panel-session-{sid}"))
                    .w_full()
                    .min_h(28.0)
                    .px(8.0)
                    .py(4.0)
                    .radius(4.0)
                    .role("button")
                    .label(format!("Open session {title}"))
                    .hover_fill(t.hover)
                    .child(line)
                    .on_press(move |s: &mut State, _: &mut Tx| app::open_session(s, sidc.clone())),
            );
        }
        c = c.child(section("Sessions", list, t));
    }

    let wt = nonempty(d, "worktree");
    let br = nonempty(d, "branch");
    if wt.is_some() || br.is_some() {
        let mut ws = col().key("board-panel-workspace").w_full().gap(6.0);
        if let Some(wt) = wt {
            ws = ws.child(
                col().w_full().gap(2.0)
                    .child(text("Worktree").font(META).color(t.muted))
                    .child(text(wt.to_owned()).font(MONO).color(t.text).wrap().selectable(true)),
            );
        }
        if let Some(br) = br {
            ws = ws.child(
                col().w_full().gap(2.0)
                    .child(text("Branch").font(META).color(t.muted))
                    .child(text(br.to_owned()).font(MONO).color(t.text).wrap().selectable(true)),
            );
        }
        c = c.child(section("Workspace", ws, t));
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

    c
}

fn menu_action(key: &str, label: &str, t: &Tokens) -> El {
    el()
        .key(key)
        .w_full()
        .h(30.0)
        .px(10.0)
        .center_y()
        .radius(3.0)
        .role("button")
        .label(label.to_owned())
        .hover_fill(t.hover)
        .child(text(label.to_owned()).font(BASE).color(t.text))
}

/// The panel at the right: its header, scrolling content and overlays.
pub fn view(s: &State, k: &Kit, t: &Tokens, _h: f32, layer: &mut Vec<El>) -> El {
    let id = s.board.panel.id.clone().unwrap_or_default();
    let detail = s.board.panel.detail.as_ref();
    let broken = detail.and_then(|d| nonempty(d, "error")).is_some();
    let status = detail
        .and_then(|d| d["status"].as_str())
        .unwrap_or("todo")
        .to_owned();

    let mut header = row()
        .key("board-panel-header")
        .w_full()
        .h(44.0)
        .shrink()
        .px(16.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(
            text(id.clone())
                .font(META)
                .color(t.muted)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );

    if detail.is_some() && !broken {
        let trigger = el()
            .key("board-panel-menu")
            .size(28.0, 28.0)
            .center()
            .radius(4.0)
            .role("button")
            .label("Ticket actions")
            .hover_fill(t.hover)
            .child(text("⋯").font(BASE_MED).color(t.secondary))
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
            .build(k, layer);
        header = header.child(popover);
    }

    header = header.child(
        el()
            .key("board-panel-close")
            .size(28.0, 28.0)
            .center()
            .radius(4.0)
            .role("button")
            .label("Close ticket panel")
            .hover_fill(t.hover)
            .child(text("×").font(BASE_MED).color(t.secondary))
            .on_press(|s: &mut State, _: &mut Tx| close(s)),
    );

    let mut body = col().key("board-panel-body").w_full().grow(1.0).shrink().min_h(0.0).justify_start();
    if s.board.panel.delete_confirm {
        let idc = id.clone();
        let busy = s.board.panel.busy;
        body = body.child(
            col()
                .key("board-panel-delete-confirm")
                .w_full()
                .gap(8.0)
                .px(16.0)
                .py(12.0)
                .fill(t.panel)
                .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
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

    let mut content = col().key("board-panel-content").w_full().gap(18.0).justify_start();
    if let Some(d) = detail {
        if !broken {
            if let Some(n) = d.get("needs_you").filter(|n| !n.is_null()) {
                content = content
                    .child(heading(d, t))
                    .child(question_card(s, &id, d, n, k, t))
                    .child(sections(s, &id, d, k, t));
            } else {
                content = content.child(heading(d, t));
                if let Some(actions) = actions_block(s, &id, d, k, t) {
                    content = content.child(actions);
                }
                content = content.child(sections(s, &id, d, k, t));
            }
        } else {
            content = content.child(detail_content(s, &id, d, t));
        }
    } else if let Some(e) = &s.board.panel.error {
        content = content.child(
            text(format!("Couldn't load this ticket: {e}"))
                .font(BASE)
                .color(t.error)
                .wrap()
                .key("board-panel-load-error"),
        );
    } else {
        content = content.child(text("Loading ticket…").font(BASE).color(t.muted).key("board-panel-loading"));
    }

    let scroll = col()
        .key(format!("board-panel-scroll-{id}"))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec::default())
        .maintain_visible_content_position(rune::MaintainVisibleContentPosition::new())
        .px(16.0)
        .py(14.0)
        .child(content)
        .scroll_bar_styled(crate::theme::scroll_style(t));
    body = body.child(scroll);

    col()
        .key("board-panel")
        .w(PANEL_W)
        .h_full()
        .shrink()
        .justify_start()
        .fill(t.canvas)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border)
        .child(header)
        .child(body)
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
