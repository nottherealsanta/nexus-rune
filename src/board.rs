//! The ticket board (`board.open`, plan 102): To do, In progress and Done for this project or all
//! projects. Cards show only the title, id, question or Now, checklist progress and whether an
//! agent is running; clicking selects a card for the ticket panel that follows in the next task.

use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use rune_kit::Kit;
use rune_kit::ScrollBar;
use serde_json::Value;

use crate::app::{Centre, State};
use crate::icons as ic;
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

const PAGE_TITLE: rune::TextStyle = rune::TextStyle::new(24.0, 400.0).lh(32.0);
const DONE_PAGE: usize = 20;
pub(crate) const EMPTY_BOARD_TEXT: &str =
    "A ticket is work you hand to an agent. It keeps the goal, the progress and any question for you.";

/// The board's data, scope and selection, remembered while the app runs.
#[derive(Default)]
pub struct Board {
    /// All projects (`a` or the switch); otherwise this project only.
    pub all: bool,
    /// Core's list for the current scope, `None` until the first answer.
    pub list: Option<Vec<Value>>,
    /// The Core has no ticket route (404): show one calm line, never an error dialog.
    pub unavailable: bool,
    pub error: Option<String>,
    pub selected: Option<String>,
    pub show_all_done: bool,
    /// Tickets that need the user across all projects, for the rail entry.
    pub needs_count: usize,
    /// The ticket panel at the right (`board_panel.rs`).
    pub panel: crate::board_panel::Panel,
    seq: u64,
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

fn path(all: bool, project: Option<&str>) -> String {
    if all {
        return "/api/ticket".to_owned();
    }
    match project {
        Some(p) => format!("/api/ticket?project={}", enc(p)),
        None => "/api/ticket?project=global".to_owned(),
    }
}

fn needs_you(v: &Value) -> Option<&Value> {
    v.get("needs_you").filter(|n| !n.is_null())
}

fn is_busy(v: &Value) -> bool {
    v["session"]["busy"].as_bool() == Some(true)
}

fn scope_tickets<'a>(tickets: &'a [Value], all: bool, project: Option<&str>) -> Vec<&'a Value> {
    if all {
        return tickets.iter().collect();
    }
    match project {
        Some(p) => tickets
            .iter()
            .filter(|t| t["project_id"].as_str() == Some(p))
            .collect(),
        None => tickets
            .iter()
            .filter(|t| t["project_id"].is_null())
            .collect(),
    }
}

pub struct Columns<'a> {
    pub todo: Vec<&'a Value>,
    pub progress: Vec<&'a Value>,
    pub done: Vec<&'a Value>,
}

pub fn columns<'a>(tickets: &'a [Value], all: bool, project: Option<&str>) -> Columns<'a> {
    let visible = scope_tickets(tickets, all, project);
    let mut todo = Vec::new();
    let mut progress = Vec::new();
    let mut done = Vec::new();
    for t in visible {
        match t["status"].as_str().unwrap_or("todo") {
            "in_progress" => progress.push(t),
            "done" => done.push(t),
            _ => todo.push(t),
        }
    }
    todo.sort_by(|a, b| {
        let av = a["created"].as_f64().unwrap_or(0.0);
        let bv = b["created"].as_f64().unwrap_or(0.0);
        bv.total_cmp(&av)
            .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
    });
    progress.sort_by(|a, b| {
        let rank = |v: &Value| {
            if needs_you(v).is_some() {
                0
            } else if is_busy(v) {
                1
            } else {
                2
            }
        };
        let (ar, br) = (rank(a), rank(b));
        if ar != br {
            return ar.cmp(&br);
        }
        if ar == 0 {
            let av = needs_you(a)
                .and_then(|n| n["asked"].as_f64())
                .unwrap_or(f64::MAX);
            let bv = needs_you(b)
                .and_then(|n| n["asked"].as_f64())
                .unwrap_or(f64::MAX);
            return av
                .total_cmp(&bv)
                .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()));
        }
        let av = a["updated"].as_f64().unwrap_or(0.0);
        let bv = b["updated"].as_f64().unwrap_or(0.0);
        bv.total_cmp(&av)
            .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
    });
    done.sort_by(|a, b| {
        let done_at = |v: &Value| {
            v["done_at"]
                .as_f64()
                .unwrap_or_else(|| v["updated"].as_f64().unwrap_or(0.0))
        };
        done_at(b)
            .total_cmp(&done_at(a))
            .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
    });
    Columns {
        todo,
        progress,
        done,
    }
}

fn done_slice<'a>(done: &[&'a Value], show_all: bool) -> Vec<&'a Value> {
    if show_all || done.len() <= DONE_PAGE {
        done.to_vec()
    } else {
        done[..DONE_PAGE].to_vec()
    }
}

/// Whether the board is the page on screen (desktop centre view or the phone's Board tab).
pub(crate) fn visible(s: &State) -> bool {
    s.centre == Centre::Board || (s.is_phone() && s.phone.page == crate::phone::Page::Board)
}

/// The scope the board shows: the desktop switch or, on the phone, Sessions' project switcher.
pub(crate) fn scope(s: &State) -> (bool, Option<&str>) {
    if s.is_phone() {
        (s.phone.page == crate::phone::Page::Board && !s.general && s.phone.all_projects,
         if s.general { None } else { s.project.as_deref() })
    } else {
        (s.board.all, s.project.as_deref())
    }
}

/// `board.open`: show the board and read the current scope (or all projects when there is no project).
pub fn open(s: &mut State) {
    if s.is_phone() {
        crate::phone::goto(s, crate::phone::Page::Board);
        crate::board_panel::close(s);
        s.board.selected = None;
        s.board.show_all_done = false;
        s.model.bump();
        load(s);
        return;
    }
    crate::board_panel::close(s);
    s.centre = Centre::Board;
    s.board.selected = None;
    s.board.show_all_done = false;
    s.model.bump();
    load(s);
}

/// The switch: remember the scope for this session and read the board again.
pub fn set_all(s: &mut State, all: bool) {
    if s.board.all == all {
        return;
    }
    crate::board_panel::close(s);
    s.board.all = all;
    s.board.list = None;
    s.board.error = None;
    s.board.unavailable = false;
    s.board.selected = None;
    s.board.show_all_done = false;
    s.model.bump();
    load(s);
}

pub fn toggle_show_all(s: &mut State) {
    s.board.show_all_done = !s.board.show_all_done;
    s.model.bump();
}

pub fn load(s: &mut State) {
    if !visible(s) {
        return;
    }
    s.board.seq = s.board.seq.wrapping_add(1);
    let seq = s.board.seq;
    let (all, project) = scope(s);
    let path = path(all, project);
    net::send_detailed(
        &s.handle,
        "GET",
        path,
        None,
        move |s: &mut State, r, _: &mut Tx| {
            if !visible(s) || s.board.seq != seq {
                return;
            }
            match r {
                Ok(v) => {
                    s.board.list = Some(v["tickets"].as_array().cloned().unwrap_or_default());
                    s.board.unavailable = false;
                    s.board.error = None;
                }
                Err(e) if e.status == Some(404) => {
                    s.board.list = None;
                    s.board.unavailable = true;
                    s.board.error = None;
                }
                Err(e) => {
                    s.board.list = None;
                    s.board.unavailable = false;
                    s.board.error = Some(e.message);
                }
            }
            s.model.bump();
        },
    );
}

/// `GET /api/ticket` for the rail's count of tickets that need the user, across all projects.
pub fn load_rail(s: &mut State) {
    net::send(
        &s.handle,
        "GET",
        "/api/ticket",
        None,
        |s: &mut State, r, _: &mut Tx| {
            let count = match r {
                Ok(v) => v["tickets"].as_array().map_or(0, |list| {
                    list.iter().filter(|t| needs_you(t).is_some()).count()
                }),
                Err(_) => 0,
            };
            if s.board.needs_count != count {
                s.board.needs_count = count;
                s.model.bump();
            }
        },
    );
}

/// `ticket.updated`: refetch the open board and the rail count.
pub fn event(s: &mut State, e: &Value) {
    if e.get("type").and_then(Value::as_str) == Some("ticket.updated") {
        load_rail(s);
        crate::board_panel::event(s, e);
        if visible(s) {
            load(s);
        }
    }
}

fn ordered_ids(s: &State) -> Vec<String> {
    let Some(list) = s.board.list.as_deref() else {
        return Vec::new();
    };
    let c = columns(list, s.board.all, s.project.as_deref());
    let mut ids: Vec<String> = Vec::new();
    for group in [
        c.todo.clone(),
        c.progress.clone(),
        done_slice(&c.done, s.board.show_all_done),
    ] {
        for v in group {
            if let Some(id) = v["id"].as_str() {
                ids.push(id.to_owned());
            }
        }
    }
    ids
}

/// The board list's keys: Up/Down move the selected card, Enter keeps it selected.
pub fn key(s: &mut State, ev: &KeyEvent, _: &mut Tx) -> bool {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    match ev.key {
        Key::Escape if s.board.panel.open => {
            crate::board_panel::close(s);
            true
        }
        Key::Up | Key::Down => {
            let ids = ordered_ids(s);
            if ids.is_empty() {
                return true;
            }
            let current = s
                .board
                .selected
                .as_deref()
                .and_then(|id| ids.iter().position(|x| x == id));
            let next = match (current, ev.key == Key::Down) {
                (Some(i), true) => (i + 1).min(ids.len() - 1),
                (Some(i), false) => i.saturating_sub(1),
                (None, true) => 0,
                (None, false) => ids.len() - 1,
            };
            let id = ids[next].clone();
            s.board.selected = Some(id.clone());
            if s.board.panel.open {
                crate::board_panel::open_ticket(s, &id);
            } else {
                s.model.bump();
            }
            true
        }
        Key::Enter => {
            if !s.board.panel.open {
                if let Some(id) = s.board.selected.clone() {
                    crate::board_panel::open_ticket(s, &id);
                }
            }
            true
        }
        _ => false,
    }
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn day_label(secs: f64) -> String {
    if !(secs.is_finite() && secs > 0.0) {
        return String::new();
    }
    let Some((y, m, d)) = crate::fmt::local_ymd(secs) else {
        return String::new();
    };
    let Some(month) = MONTHS.get(m.saturating_sub(1) as usize) else {
        return String::new();
    };
    let now = crate::fmt::now();
    let same_year = crate::fmt::local_ymd(now).map(|(ny, ..)| ny) == Some(y);
    if same_year {
        format!("{d} {month}")
    } else {
        format!("{d} {month} {y}")
    }
}

fn waited_label(asked: f64) -> String {
    if !(asked.is_finite() && asked > 0.0) {
        return String::new();
    }
    let d = (crate::fmt::now() - asked).max(0.0);
    if d < 60.0 {
        "now".into()
    } else if d < 3600.0 {
        format!("{} m", (d / 60.0).round().max(1.0) as u64)
    } else if d < 86400.0 {
        format!("{} h", (d / 3600.0).round().max(1.0) as u64)
    } else if d < 86400.0 * 14.0 {
        format!("{} d", (d / 86400.0).round().max(1.0) as u64)
    } else {
        format!("{} w", (d / 604800.0).round().max(1.0) as u64)
    }
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "decision" => "Decision",
        "review" => "Review",
        "blocked" => "Blocked",
        "session" => "In session",
        _ => "Needs you",
    }
}

fn open_card(s: &mut State, id: &str, tx: &mut Tx) {
    s.board.selected = Some(id.to_owned());
    crate::board_panel::open_ticket(s, id);
    tx.focus("board-list", tx.by_keys());
}

fn card(s: &State, t: &Tokens, v: &Value) -> El {
    let id = v["id"].as_str().unwrap_or_default();
    let title = v["title"]
        .as_str()
        .filter(|x| !x.trim().is_empty())
        .unwrap_or("Untitled");
    let selected = s.board.selected.as_deref() == Some(id);
    let needs = needs_you(v);
    let busy = is_busy(v);
    let error = v["error"].as_str().filter(|x| !x.trim().is_empty());
    let project = if s.board.all {
        Some(
            v["project_name"]
                .as_str()
                .filter(|x| !x.trim().is_empty())
                .unwrap_or("Global"),
        )
    } else {
        None
    };
    let meta = match project {
        Some(p) => format!("{id} · {p}"),
        None => id.to_owned(),
    };
    let body = if let Some(e) = error {
        (e.to_owned(), t.error)
    } else if let Some(n) = needs {
        (
            n["question"]
                .as_str()
                .unwrap_or("Waiting for you")
                .to_owned(),
            t.text,
        )
    } else {
        (
            v["now"].as_str().unwrap_or_default().to_owned(),
            t.secondary,
        )
    };
    let mut top = row().w_full().gap(6.0).center_y();
    if let Some(n) = needs {
        let kind = n["kind"].as_str().unwrap_or("");
        top = top.child(
            text(kind_label(kind).to_owned())
                .font(META)
                .color(t.warning)
                .shrink(),
        );
    }
    top = top.child(
        text(meta)
            .font(META)
            .color(t.muted)
            .truncate()
            .grow(1.0)
            .shrink()
            .min_w(0.0),
    );
    if let Some(n) = needs {
        let wait = n["asked"].as_f64().map(waited_label).unwrap_or_default();
        if !wait.is_empty() {
            top = top.child(text(wait).font(META).color(t.muted).shrink());
        }
    } else if busy {
        top = top.child(text("Running").font(META).color(t.info).shrink());
    }
    let checks = v["checks"]["total"].as_u64().unwrap_or(0);
    let mut body_col = col()
        .w_full()
        .gap(4.0)
        .justify_start()
        .child(top)
        .child(
            text(title.to_owned())
                .font(BASE_MED)
                .color(t.text)
                .wrap()
                .max_lines(2),
        );
    if !body.0.trim().is_empty() {
        body_col = body_col.child(text(body.0).font(BASE).color(body.1).wrap().max_lines(2));
    }
    if checks > 0 {
        let done = v["checks"]["done"].as_u64().unwrap_or(0);
        body_col = body_col.child(text(format!("{done}/{checks}")).font(META).color(t.muted));
    }
    let label = format!(
        "{title}, {id}{}{}",
        if needs.is_some() { ", needs you" } else { "" },
        if busy { ", running" } else { "" }
    );
    let id_owned = id.to_owned();
    let base = el()
        .key(format!("board-card-{id}"))
        .w_full()
        .radius(6.0)
        .px(10.0)
        .py(8.0)
        .role("button")
        .label(label)
        .child(body_col)
        .focusable(true)
        .no_focus_ring()
        .focus_selected(selected)
        .on_press(move |s: &mut State, tx: &mut Tx| open_card(s, &id_owned, tx));
    if selected {
        base.fill(t.row_selected)
    } else if needs.is_some() {
        base.fill(t.panel).hover_fill(t.hover)
    } else {
        base.border(1.0, t.border).fill(rune::Color::TRANSPARENT).hover_fill(t.hover)
    }
}

fn done_row(s: &State, t: &Tokens, v: &Value) -> El {
    let id = v["id"].as_str().unwrap_or_default();
    let title = v["title"]
        .as_str()
        .filter(|x| !x.trim().is_empty())
        .unwrap_or("Untitled");
    let selected = s.board.selected.as_deref() == Some(id);
    let at = v["done_at"]
        .as_f64()
        .unwrap_or_else(|| v["updated"].as_f64().unwrap_or(0.0));
    let date = day_label(at);
    let mut line = row()
        .w_full()
        .min_h(28.0)
        .gap(8.0)
        .center_y()
        .px(10.0)
        .py(4.0)
        .radius(6.0)
        .child(
            text(title.to_owned())
                .font(BASE)
                .color(if selected { t.text } else { t.secondary })
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
    if !date.is_empty() {
        line = line.child(text(date.clone()).font(META).color(t.muted).shrink());
    }
    let label = if date.is_empty() {
        format!("{title}, {id}, done")
    } else {
        format!("{title}, {id}, done {date}")
    };
    let id_owned = id.to_owned();
    let base = el()
        .key(format!("board-card-{id}"))
        .w_full()
        .role("button")
        .label(label)
        .child(line)
        .focusable(true)
        .no_focus_ring()
        .focus_selected(selected)
        .on_press(move |s: &mut State, tx: &mut Tx| open_card(s, &id_owned, tx));
    if selected {
        base.fill(t.row_selected)
    } else {
        base.hover_fill(t.hover)
    }
}

fn heading_row(key: &str, label: &str, count: usize, t: &Tokens, strong: bool) -> El {
    row()
        .key(format!("board-heading-{key}"))
        .w_full()
        .gap(6.0)
        .center_y()
        .px(10.0)
        .child(
            text(label.to_owned())
                .font(BASE_MED)
                .color(if strong { t.text } else { t.secondary })
                .shrink(),
        )
        .child(text(count.to_string()).font(META).color(t.muted).shrink())
}

fn empty_line(key: &str, label: &str, t: &Tokens) -> El {
    text(format!("No tickets in {label}"))
        .font(META)
        .color(t.muted)
        .px(10.0)
        .py(4.0)
        .key(format!("board-empty-{key}"))
}

fn scroll_list(key: &str, content: El, t: &Tokens) -> El {
    col()
        .key(format!("board-list-{key}"))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(content)
        .scroll_bar_styled(crate::theme::scroll_style(t))
}

fn column_shell(key: &'static str, label: &str, count: usize, grow: f32, content: El, t: &Tokens) -> El {
    col()
        .key(format!("board-col-{key}"))
        .grow(grow)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .gap(8.0)
        .justify_start()
        .child(heading_row(key, label, count, t, true))
        .child(scroll_list(key, content, t))
}

fn column(key: &'static str, label: &str, cards: &[&Value], s: &State, t: &Tokens) -> El {
    if key == "progress" {
        let needs: Vec<&Value> = cards
            .iter()
            .filter(|v| needs_you(v).is_some())
            .copied()
            .collect();
        let working: Vec<&Value> = cards
            .iter()
            .filter(|v| needs_you(v).is_none())
            .copied()
            .collect();
        let mut content = col()
            .key(format!("board-content-{key}"))
            .w_full()
            .gap(18.0)
            .justify_start();
        if needs.is_empty() && working.is_empty() {
            content = content.child(empty_line(key, label, t));
        } else {
            if !needs.is_empty() {
                let mut group = col()
                    .key("board-group-needs")
                    .w_full()
                    .gap(6.0)
                    .child(heading_row("needs", "Needs you", needs.len(), t, false));
                for v in needs {
                    group = group.child(card(s, t, v));
                }
                content = content.child(group);
            }
            if !working.is_empty() {
                let mut group = col()
                    .key("board-group-working")
                    .w_full()
                    .gap(6.0)
                    .child(heading_row("working", "Working", working.len(), t, false));
                for v in working {
                    group = group.child(card(s, t, v));
                }
                content = content.child(group);
            }
        }
        return column_shell(key, label, cards.len(), 1.3, content, t);
    }
    let visible: Vec<&Value> = if key == "done" {
        done_slice(cards, s.board.show_all_done)
    } else {
        cards.to_vec()
    };
    let mut content = col()
        .key(format!("board-content-{key}"))
        .w_full()
        .gap(if key == "done" { 2.0 } else { 6.0 })
        .justify_start();
    if cards.is_empty() {
        content = content.child(empty_line(key, label, t));
    } else {
        for v in &visible {
            content = content.child(if key == "done" { done_row(s, t, v) } else { card(s, t, v) });
        }
    }
    if key == "done" && !s.board.show_all_done && cards.len() > DONE_PAGE {
        let show = el()
            .key("board-show-all")
            .w_full()
            .h(28.0)
            .px(10.0)
            .radius(6.0)
            .role("button")
            .label("Show all tickets")
            .hover_fill(t.hover)
            .child(text("Show all").font(BASE_MED).color(t.secondary))
            .on_press(|s: &mut State, tx: &mut Tx| {
                toggle_show_all(s);
                tx.focus("board-list", tx.by_keys());
            });
        content = content.child(show);
    }
    column_shell(key, label, cards.len(), 1.0, content, t)
}

fn new_ticket_button(key: &str, t: &Tokens) -> El {
    el()
        .key(key.to_owned())
        .h(30.0)
        .px(12.0)
        .w_fit()
        .center()
        .radius(8.0)
        .role("button")
        .label("New ticket")
        .fill(t.panel)
        .border(1.0, t.border)
        .hover_fill(t.raised)
        .child(text("New ticket").font(BASE).color(t.text))
        .on_press(|s: &mut State, tx: &mut Tx| crate::ticket_new::open(s, tx))
}

/// The Board centre view.
pub fn page(s: &State, k: &Kit, t: &Tokens, w: f32, h: f32, layer: &mut Vec<El>) -> El {
    let mut switch = row()
        .key("board-scope")
        .h(30.0)
        .shrink()
        .padding(2.0)
        .gap(2.0)
        .radius(8.0)
        .fill(t.panel)
        .border(1.0, t.border);
    for (all, label, key) in [
        (false, "This project", "board-scope-project"),
        (true, "All projects", "board-scope-all"),
    ] {
        let on = s.board.all == all;
        let mut b = el()
            .key(key)
            .h(26.0)
            .px(10.0)
            .radius(6.0)
            .center()
            .role("button")
            .label(label.to_owned())
            .child(
                text(label)
                    .font(BASE_MED)
                    .color(if on { t.text } else { t.secondary }),
            )
            .on_press(move |s: &mut State, tx: &mut Tx| {
                set_all(s, all);
                tx.focus("board-list", tx.by_keys());
            });
        b = if on {
            b.fill(t.row_selected)
        } else {
            b.hover_fill(t.hover)
        };
        switch = switch.child(b);
    }
    let board_empty = s.board.list.as_deref().is_some_and(|list| {
        let cols = columns(list, s.board.all, s.project.as_deref());
        cols.todo.is_empty() && cols.progress.is_empty() && cols.done.is_empty()
    });
    let mut header = row()
        .key("board-header")
        .w_full()
        .px(30.0)
        .pt(14.0)
        .pb(10.0)
        .center_y()
        .gap(12.0)
        .child(
            text("Board")
                .font(PAGE_TITLE)
                .color(t.text)
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
    if !board_empty {
        header = header.child(new_ticket_button("board-new-ticket", t));
    }
    header = header.child(switch);
    let mut body = col().w_full().grow(1.0).shrink().min_h(0.0).justify_start();
    if s.board.unavailable {
        body = body.center().child(
            text("Tickets are not available on this Core.")
                .font(BASE)
                .color(t.muted)
                .key("board-unavailable"),
        );
    } else if let Some(e) = &s.board.error {
        body = body.center().child(
            text(format!("Couldn't load tickets: {e}"))
                .font(BASE)
                .color(t.muted)
                .wrap()
                .key("board-error"),
        );
    } else if let Some(list) = s.board.list.as_deref() {
        let cols = columns(list, s.board.all, s.project.as_deref());
        if cols.todo.is_empty() && cols.progress.is_empty() && cols.done.is_empty() {
            body = body.center().child(
                col()
                    .key("board-empty")
                    .gap(14.0)
                    .items_center()
                    .child(
                        text(EMPTY_BOARD_TEXT)
                            .font(BASE)
                            .color(t.secondary)
                            .wrap()
                            .max_w(440.0)
                            .key("board-empty-text"),
                    )
                    .child(new_ticket_button("board-new-ticket", t)),
            );
        } else {
            let mut cols_row = row()
                .key("board-columns")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .gap(12.0)
                .px(20.0)
                .pb(16.0)
                .items_stretch()
                .child(column("todo", "To do", &cols.todo, s, t))
                .child(column("progress", "In progress", &cols.progress, s, t))
                .child(column("done", "Done", &cols.done, s, t));
            if s.board.panel.open {
                let side_by_side = w - crate::board_panel::PANEL_W >= 720.0;
                let panel = crate::board_panel::view(s, k, t, h, layer);
                if side_by_side {
                    body = body.child(
                        row()
                            .key("board-body")
                            .w_full()
                            .grow(1.0)
                            .shrink()
                            .min_h(0.0)
                            .items_stretch()
                            .child(cols_row.grow(1.0).shrink().min_w(0.0))
                            .child(panel),
                    );
                } else {
                    let x = (w - crate::board_panel::PANEL_W).max(0.0);
                    body = body.child(
                        row()
                            .key("board-body")
                            .w_full()
                            .grow(1.0)
                            .shrink()
                            .min_h(0.0)
                            .items_stretch()
                            .child(cols_row)
                            .child(
                                panel
                                    .absolute(x, 0.0)
                                    .shadow(10.0, 28.0, rune::Color::BLACK.alpha(0.28))
                                    .paint_order(1),
                            ),
                    );
                }
            } else {
                body = body.child(cols_row);
            }
        }
    } else {
        body = body.center().child(
            text("Loading tickets…")
                .font(BASE)
                .color(t.muted)
                .key("board-loading"),
        );
    }
    crate::board_panel::dialog(s, k, t, layer);
    col()
        .key("board-page")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .justify_start()
        .fill(t.canvas)
        .child(header)
        .child(
            body.key("board-list")
                .grow(1.0)
                .min_h(0.0)
                .focusable(true)
                .no_focus_ring()
                .on_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| key(s, ev, tx)),
        )
}

/// The rail's Board entry, with a count of tickets that need the user in the attention colour.
pub fn rail_button(s: &State, t: &Tokens, on: bool) -> El {
    let count = s.board.needs_count;
    let label = if count > 0 {
        format!("Board, {count} need you")
    } else {
        "Board".to_owned()
    };
    el().key("Board")
        .w_full()
        .h(36.0)
        .center()
        .fill(if on {
            t.row_selected
        } else {
            rune::Color::TRANSPARENT
        })
        .hover_fill(t.hover)
        .role("button")
        .label(label.clone())
        .help(label)
        .press_scale(0.97)
        .press_motion(rune::tok::motion::INSTANT, rune::tok::motion::SNAP)
        .child(
            row()
                .gap(3.0)
                .center_y()
                .child(rune::icon(&ic::LAYERS, 16.0).color(if on { t.text } else { t.muted }))
                .children((count > 0).then(|| {
                    text(if count > 9 {
                        "*".to_owned()
                    } else {
                        count.to_string()
                    })
                    .font(
                        rune::TextStyle::new(10.0, 400.0)
                            .lh(12.0)
                            .mono()
                            .features("'tnum' 1"),
                    )
                    .color(t.violet)
                })),
        )
        .on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "board.open", tx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> Value {
        serde_json::from_str(nexus_interface::scenarios::get("tickets").expect("tickets scenario"))
            .expect("tickets scenario parses")
    }

    fn ids<'a>(rows: &[&'a Value]) -> Vec<&'a str> {
        rows.iter().filter_map(|v| v["id"].as_str()).collect()
    }

    #[test]
    fn columns_follow_the_contract_order_with_needs_you_pinned_first() {
        let f = fixture();
        let list = f["tickets"].as_array().unwrap();
        let c = columns(list, true, None);
        assert_eq!(
            ids(&c.progress),
            ["NEX-3", "NEX-1", "NEX-2", "SRC-4", "NEX-5", "SRC-6"]
        );
        assert_eq!(ids(&c.todo), ["GEN-1", "NEX-7", "NEX-8"]);
        assert_eq!(ids(&c.done), ["NEX-11", "SRC-9", "NEX-10"]);
        let kinds: Vec<&str> = c
            .progress
            .iter()
            .take(4)
            .filter_map(|v| v["needs_you"]["kind"].as_str())
            .collect();
        assert_eq!(kinds, ["blocked", "decision", "review", "session"]);
        let asked: Vec<f64> = c
            .progress
            .iter()
            .take(4)
            .map(|v| v["needs_you"]["asked"].as_f64().unwrap())
            .collect();
        assert!(
            asked.windows(2).all(|w| w[0] <= w[1]),
            "longest waiting is on top: {asked:?}"
        );
        assert!(
            c.progress.iter().take(4).all(|v| needs_you(v).is_some()),
            "needs-you cards come first"
        );
        assert!(
            is_busy(c.progress[4]) && !is_busy(c.progress[5]),
            "busy before the rest"
        );
        let broken = c.todo.iter().find(|v| v["id"] == "NEX-8").unwrap();
        assert_eq!(broken["error"], "line 7: frontmatter has no closing ---");
        let detail = &f["detail"];
        assert_eq!(detail["id"], "NEX-1");
        assert!(
            detail["goal"].is_string()
                && detail["done_when"].is_array()
                && detail["log"].is_array()
        );
    }

    #[test]
    fn scope_switch_filters_by_project_and_all_projects_includes_global() {
        let f = fixture();
        let list = f["tickets"].as_array().unwrap();
        let this = columns(list, false, Some("p1"));
        let this_ids: Vec<&str> = this
            .todo
            .iter()
            .chain(&this.progress)
            .chain(&this.done)
            .filter_map(|v| v["id"].as_str())
            .collect();
        assert!(this_ids.contains(&"NEX-1") && this_ids.contains(&"NEX-8"));
        assert!(
            !this_ids
                .iter()
                .any(|id| id.starts_with("SRC-") || *id == "GEN-1"),
            "{this_ids:?}"
        );
        let other = columns(list, false, Some("p2"));
        let other_ids: Vec<&str> = other
            .progress
            .iter()
            .chain(&other.done)
            .filter_map(|v| v["id"].as_str())
            .collect();
        assert_eq!(other_ids.len(), 3);
        let all_ids: Vec<&str> = columns(list, true, Some("p1"))
            .todo
            .iter()
            .chain(&columns(list, true, Some("p1")).progress)
            .filter_map(|v| v["id"].as_str())
            .collect();
        assert!(all_ids.iter().any(|id| id.starts_with("SRC-")) && all_ids.contains(&"GEN-1"));
        assert_eq!(path(false, Some("p1")), "/api/ticket?project=p1");
        assert_eq!(path(true, Some("p1")), "/api/ticket");
    }

    #[test]
    fn done_shows_the_latest_twenty_until_show_all() {
        let f = fixture();
        let mut list = f["tickets"].as_array().unwrap().clone();
        for i in 0..25 {
            list.push(json!({
                "id": format!("GEN-{}", 100 + i), "title": format!("Done {i}"), "project_id": null, "project_name": null,
                "status": "done", "needs_you": null, "now": "", "checks": {"done": 1, "total": 1},
                "session": null, "worktree": null, "branch": null, "plan": null, "agent": null, "model": null,
                "effort": null, "run_in": "checkout", "created": 1798000000.0 + i as f64,
                "updated": 1798900000.0 + i as f64, "done_at": 1798900000.0 + i as f64, "revision": "r", "error": null
            }));
        }
        let c = columns(&list, true, None);
        assert!(c.done.len() > 20);
        let limited = done_slice(&c.done, false);
        assert_eq!(limited.len(), 20);
        assert_eq!(limited[0]["id"], "GEN-124");
        assert_eq!(limited[19]["id"], "GEN-105");
        assert_eq!(done_slice(&c.done, true).len(), c.done.len());
    }

    #[test]
    fn done_column_counts_all_tickets_and_puts_show_all_after_the_last_row() {
        let list: Vec<Value> = (0..24)
            .map(|i| {
                json!({
                    "id": format!("DONE-{i}"), "title": format!("Done item {i}"), "project_id": null, "project_name": null,
                    "status": "done", "needs_you": null, "now": "", "checks": {"done": 1, "total": 1},
                    "session": null, "worktree": null, "branch": null, "plan": null, "agent": null, "model": null,
                    "effort": null, "run_in": "checkout", "created": 1798000000.0 + i as f64,
                    "updated": 1798900000.0 + i as f64, "done_at": 1798900000.0 + i as f64, "revision": "r", "error": null
                })
            })
            .collect();
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.board.all = true;
        s.board.list = Some(list);
        let mut rt = rune::Runtime::new(s, |s, _: &mut rune::Cx<State>| {
            let t = crate::theme::tokens(true);
            let k = crate::theme::kit(true);
            let mut layer = Vec::new();
            page(s, k, t, 900.0, 700.0, &mut layer)
        }, (900.0, 700.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(
            elements.iter().any(|e| e.text.as_deref() == Some("24")),
            "Done's count is all 24 tickets, not the visible 20"
        );
        let cards: Vec<_> = elements
            .iter()
            .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("board-card-")))
            .collect();
        assert_eq!(cards.len(), 20, "Done shows the latest 20 rows");
        let show = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("board-show-all"))
            .expect("Show all is drawn");
        let last_y = cards.iter().map(|e| e.rect[1]).fold(f32::NEG_INFINITY, f32::max);
        assert!(show.rect[1] > last_y, "Show all sits after the last Done row: show={:?} last_y={last_y}", show.rect);
    }
}
