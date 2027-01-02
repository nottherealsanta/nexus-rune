//! The ticket board (`board.open`, plan 102): To do, In progress and Done for this project or all
//! projects. The middle column holds Needs you over Working. Only a card that needs you is filled; To do
//! and Done are lines. Clicking a ticket opens it over the board (`board_panel.rs`). Look: Nexus Prime's DESIGN.md.

use std::collections::HashMap;

use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Kit, ScrollBar};
use serde_json::Value;

use crate::app::State;
use crate::icons as ic;
use crate::layout::Tab;
use crate::net;
use crate::theme::Tokens;
use crate::metrics as m;
use crate::ui::{BASE, BASE_MED, META, META_MED, MONO};

const PAGE_TITLE: rune::TextStyle = rune::TextStyle::new(20.0, 700.0).lh(28.0);
/// How long a ticket stays under Done before it is archived: one day, in seconds.
const ARCHIVE_AFTER: f64 = 86_400.0;
pub(crate) const EMPTY_BOARD_TEXT: &str =
    "A ticket is work you hand to an agent. It keeps the goal, the progress and any question for you.";

/// The board's data, scope and selection, remembered while the app runs.
pub struct Board {
    /// Whether the desktop Board tab is open (one global pinned tab, persisted).
    pub open: bool,
    /// All projects (`a` or the switch); otherwise this project only.
    pub all: bool,
    /// Core's list for the current scope, `None` until the first answer.
    pub list: Option<Vec<Value>>,
    /// The Core has no ticket route (404): show one calm line, never an error dialog.
    pub unavailable: bool,
    pub error: Option<String>,
    pub selected: Option<String>,
    /// The Archived list under Done is open.
    pub show_archived: bool,
    /// The header's project switch is open.
    pub scope_open: bool,
    /// Tickets that need the user across all projects, for the rail entry.
    pub needs_count: usize,
    /// The ticket each session works on, as its id and title, for the session rows.
    pub of_session: HashMap<String, (String, String)>,
    /// The ticket open over the board (`board_panel.rs`).
    pub panel: crate::board_panel::Panel,
    seq: u64,
}

impl Default for Board {
    fn default() -> Self {
        Board {
            open: false,
            all: true,
            list: None,
            unavailable: false,
            error: None,
            selected: None,
            show_archived: false,
            scope_open: false,
            needs_count: 0,
            of_session: HashMap::new(),
            panel: Default::default(),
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

/// Whether anything works on the ticket: its session or any subagent under it. Core's `busy` is the main
/// agent's alone, which is idle while it waits for its subagents.
pub(crate) fn working(s: &State, v: &Value) -> bool {
    is_busy(v) || v["session"]["id"].as_str().is_some_and(|id| s.model.busy(id))
}

/// Working dots have the colour of the session's agent, as on its row.
pub(crate) fn work_color(s: &State, v: &Value, t: &Tokens) -> rune::Color {
    v["session"]["id"].as_str().and_then(|id| s.model.sessions.get(id)).map_or(t.info, |x| crate::theme::agent_color(t, &x.agent))
}

/// What the ticket's session and its subagents keep open: running shells and browser tabs.
fn open_work(s: &State, v: &Value) -> (u64, usize) {
    let Some(ses) = v["session"]["id"].as_str().and_then(|id| s.model.sessions.get(id)) else { return (0, 0) };
    (ses.running_shells, crate::ui::open_tabs(s, &ses.id))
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

pub fn columns<'a>(tickets: &'a [Value], all: bool, project: Option<&str>, working: impl Fn(&Value) -> bool) -> Columns<'a> {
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
            } else if working(v) {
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

/// When the ticket was done; a hand-edited file may not say, then when it last changed.
fn done_at(v: &Value) -> f64 {
    v["done_at"].as_f64().or_else(|| v["updated"].as_f64()).unwrap_or(0.0)
}

/// Done tickets, newest first, as those of the last day and the archived rest.
pub(crate) fn split_done<'a, 'b>(done: &'b [&'a Value], now: f64) -> (&'b [&'a Value], &'b [&'a Value]) {
    done.split_at(done.partition_point(|v| now - done_at(v) < ARCHIVE_AFTER))
}

/// Whether the board is the page on screen (desktop centre view or the phone's Board tab).
pub(crate) fn visible(s: &State) -> bool {
    if s.is_phone() {
        s.phone.page == crate::phone::Page::Board
    } else {
        s.layout.groups.iter().any(|g| g.active_tab() == Some(&Tab::Board))
    }
}

/// Whether the focused group's active tab is the Board tab (the rail icon's highlighted state).
pub(crate) fn focused_active(s: &State) -> bool {
    !s.is_phone() && s.layout.focused().active_tab() == Some(&Tab::Board)
}

/// The scope the board shows: the desktop switch or, on the phone, Sessions' project switcher.
pub(crate) fn scope(s: &State) -> (bool, Option<&str>) {
    if s.is_phone() {
        (s.phone.page == crate::phone::Page::Board && !s.general && s.phone.all_projects,
         if s.general { None } else { s.project.as_deref() })
    } else {
        (s.board.all, if s.general { None } else { s.project.as_deref() })
    }
}

/// `board.open`: show the board and read the current scope (or all projects when there is no project).
pub fn open(s: &mut State) {
    if s.is_phone() {
        crate::phone::goto(s, crate::phone::Page::Board);
        crate::board_panel::close(s);
        s.board.selected = None;
        s.board.show_archived = false;
        s.model.bump();
        load(s);
        return;
    }
    crate::board_panel::close(s);
    s.board.open = true;
    s.board.selected = None;
    s.board.show_archived = false;
    s.layout.ensure_board(true);
    if let Some(gid) = s.layout.reading_order().first().copied() {
        if let Some(ti) = s.layout.group(gid).and_then(|g| g.tabs.iter().position(|t| *t == Tab::Board)) {
            crate::layout::activate(s, gid, ti);
        }
    }
    s.model.bump();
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
    s.board.show_archived = false;
    s.model.bump();
    load(s);
}

pub fn toggle_archived(s: &mut State) {
    s.board.show_archived = !s.board.show_archived;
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

/// Each ticket's current session with the ticket's id and title. A session on several shows the one in
/// progress, then the latest changed, as Core's `ticket_for_session` does.
fn tickets_by_session(list: &[Value]) -> HashMap<String, (String, String)> {
    let rank = |v: &Value| (v["status"] == "in_progress", v["updated"].as_f64().unwrap_or(0.0));
    let mut best: HashMap<&str, &Value> = HashMap::new();
    for v in list {
        let Some(session) = v["session"]["id"].as_str() else { continue };
        let old = best.entry(session).or_insert(v);
        if rank(v) > rank(old) {
            *old = v;
        }
    }
    let word = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    best.into_iter().map(|(session, v)| (session.to_owned(), (word(&v["id"]), word(&v["title"])))).collect()
}

/// `GET /api/ticket` for the rail's count of tickets that need the user, across all projects, and the
/// session rows' tickets.
pub fn load_rail(s: &mut State) {
    net::send(
        &s.handle,
        "GET",
        "/api/ticket",
        None,
        |s: &mut State, r, _: &mut Tx| {
            if let Some(list) = r.as_ref().ok().and_then(|v| v["tickets"].as_array()) {
                let of_session = tickets_by_session(list);
                if s.board.of_session != of_session {
                    s.board.of_session = of_session;
                    s.model.bump();
                }
            }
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
    let (all, project) = scope(s);
    let c = columns(list, all, project, |v| working(s, v));
    let (recent, archived) = split_done(&c.done, crate::fmt::now());
    let shown: &[&Value] = if s.board.show_archived { archived } else { &[] };
    let mut ids: Vec<String> = Vec::new();
    for group in [c.todo.as_slice(), c.progress.as_slice(), recent, shown] {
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
            s.board.selected = Some(id);
            s.model.bump();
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
    let day = |back: f64| crate::fmt::local_ymd(now - back * 86400.0) == Some((y, m, d));
    if day(0.0) { return "Today".to_owned(); }
    if day(1.0) { return "Yesterday".to_owned(); }
    // A year is said once the day and month alone could mean another one.
    if now - secs < 300.0 * 86400.0 { format!("{d} {month}") } else { format!("{d} {month} {y}") }
}

/// A card's first words: what kind of answer it waits for.
fn kind_label(kind: &str) -> &'static str {
    match kind {
        "decision" => "Decision",
        "review" => "Review",
        "blocked" => "Blocked",
        "session" => "In session",
        _ => "Needs you",
    }
}

pub(crate) fn title_of(v: &Value) -> &str {
    v["title"].as_str().filter(|x| !x.trim().is_empty()).unwrap_or("Untitled")
}

/// `NEX-14`, with its project where tickets of several are mixed.
pub(crate) fn id_text(v: &Value, all: bool) -> String {
    let id = v["id"].as_str().unwrap_or_default();
    if !all { return id.to_owned(); }
    format!("{id} · {}", v["project_name"].as_str().filter(|x| !x.trim().is_empty()).unwrap_or("Global"))
}

/// Where a ticket's work is: its worktree's name, or its branch; nothing for the main checkout.
pub(crate) fn place(v: &Value) -> Option<(String, bool)> {
    let text = |key: &str| v[key].as_str().map(str::trim).filter(|x| !x.is_empty());
    if let Some(path) = text("worktree") {
        return Some((path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_owned(), true));
    }
    text("branch").filter(|b| !crate::app::main_branch(b)).map(|b| (b.to_owned(), false))
}

/// The done-when list as done of all; `None` without one.
pub(crate) fn checks(v: &Value) -> Option<(u64, u64)> {
    let total = v["checks"]["total"].as_u64().filter(|n| *n > 0)?;
    Some((v["checks"]["done"].as_u64().unwrap_or(0), total))
}

/// The ticket's session's subagents, as working of all.
pub(crate) fn subagents(s: &State, v: &Value) -> Option<(usize, usize)> {
    crate::ui::subagent_count(&s.model, v["session"]["id"].as_str()?, !s.is_live())
}

/// Whether tickets of several projects are on screen.
pub(crate) fn mixed(s: &State) -> bool {
    let projects: std::collections::HashSet<_> = s.board.list.iter().flatten().map(|v| v["project_id"].as_str()).collect();
    scope(s).0 && projects.len() > 1
}

fn open_card(s: &mut State, id: &str, tx: &mut Tx) {
    s.board.selected = Some(id.to_owned());
    crate::board_panel::open_ticket(s, id);
    tx.instant();
}

fn pressable(s: &State, id: &str, label: String, body: El) -> El {
    let id_owned = id.to_owned();
    body.key(format!("board-card-{id}"))
        .w_full()
        .role("button")
        .label(label)
        .focusable(true)
        .no_focus_ring()
        .focus_selected(s.board.selected.as_deref() == Some(id))
        .on_press(move |s: &mut State, tx: &mut Tx| open_card(s, &id_owned, tx))
}

/// A ticket in progress. One that needs you is filled and says what it asks; one being worked on is an
/// outline that says where the work stands, with its place and figures.
fn card(s: &State, k: &Kit, t: &Tokens, v: &Value) -> El {
    let id = v["id"].as_str().unwrap_or_default();
    let title = title_of(v);
    let selected = s.board.selected.as_deref() == Some(id);
    let needs = needs_you(v);
    let busy = working(s, v);
    let (shells, tabs) = open_work(s, v);
    let error = v["error"].as_str().filter(|x| !x.trim().is_empty());
    let mark = if needs.is_some() {
        Some(crate::ui::needs_mark(t, 8.0))
    } else if busy {
        Some(rune_kit::Spinner::new().size(12.0).color(work_color(s, v, t)).build(k).key(format!("board-working-{id}")))
    } else if crate::ui::show_running_shells(shells, busy) {
        // As on a session row: nobody works, but a shell still runs.
        Some(el().size(16.0, 20.0).child(crate::ui::running_shells_mark(id, t)))
    } else {
        None
    };
    let since = needs.map_or(&v["updated"], |n| &n["asked"]).as_f64().filter(|x| *x > 0.0);
    let mut head = row().w_full().gap(9.0).items_start()
        .child(el().w(14.0).h(20.0).center().children(mark))
        .child(text(title.to_owned()).font(BASE_MED).color(t.text).wrap().max_lines(2).grow(1.0).shrink().min_w(0.0));
    if let Some(at) = since {
        head = head.child(el().h(20.0).center().child(text(crate::fmt::rel_time(at, s.now)).font(META).color(t.muted)));
    }
    let said = match (error, needs) {
        (Some(e), _) => Some((e.to_owned(), t.error)),
        (None, Some(n)) => Some((n["question"].as_str().filter(|q| !q.trim().is_empty()).unwrap_or("Waiting for you").to_owned(), t.text)),
        (None, None) => v["now"].as_str().map(str::trim).filter(|now| !now.is_empty()).map(|now| (now.to_owned(), t.secondary)),
    };
    let who = match needs {
        Some(n) => format!("{} · {}", kind_label(n["kind"].as_str().unwrap_or("")), id_text(v, mixed(s))),
        None => id_text(v, mixed(s)),
    };
    let mut foot = row().w_full().h(18.0).pl(23.0).gap(12.0).center_y()
        .child(text(who).font(META).color(t.muted).truncate().shrink().min_w(0.0));
    if needs.is_none() {
        if let Some((name, linked)) = place(v) {
            foot = foot.child(row().gap(5.0).center_y().shrink().min_w(0.0)
                .children(linked.then(|| rune::icon(&ic::WORKTREE, 13.0).color(t.muted)))
                .child(text(if linked { name } else { format!("⌥ {name}") }).font(META).color(t.muted).truncate().shrink().min_w(0.0)));
        }
    }
    foot = foot.child(el().grow(1.0));
    if let Some((done, total)) = checks(v) { foot = foot.child(text(format!("✓ {done}/{total}")).font(MONO).color(t.muted)); }
    for (key, icon, n) in [("shells", &ic::SHELL, shells as usize), ("tabs", &ic::WEB, tabs)] {
        if n == 0 { continue; }
        foot = foot.child(row().key(format!("board-{key}-{id}")).gap(5.0).center_y().child(rune::icon(icon, 12.0).color(t.muted))
            .child(text(n.to_string()).font(MONO).color(t.muted)));
    }
    if needs.is_none() {
        if let Some((working, total)) = subagents(s, v) {
            let ink = if working > 0 { t.text } else { t.muted };
            foot = foot.child(row().gap(5.0).center_y().child(rune::icon(&ic::BRANCH, 12.0).color(ink))
                .child(text(format!("{working}/{total}")).font(MONO).color(ink)));
        }
    }
    let mut label = format!(
        "{title}, {id}{}{}",
        if needs.is_some() { ", needs you" } else { "" },
        if busy { ", working" } else { "" }
    );
    if shells > 0 { label.push_str(&format!(", {}", crate::ui::running_shells_label(shells))); }
    if tabs > 0 { label.push_str(&format!(", {}", crate::ui::open_tabs_label(tabs))); }
    let body = col().gap(3.0).px(13.0).py(11.0).radius(m::RADIUS_CARD)
        .border(1.0, if selected { t.secondary } else { t.border })
        .child(head)
        .children(said.map(|(words, ink)| text(words).font(BASE).color(ink).wrap().max_lines(if needs.is_some() { 3 } else { 2 }).pl(23.0)))
        .child(foot);
    let body = if needs.is_some() { body.fill(t.panel) } else { body.hover_fill(t.hover) };
    pressable(s, id, label, body)
}

/// A To do or Done ticket: one line over a hairline.
fn line(s: &State, t: &Tokens, v: &Value, done: bool) -> El {
    let id = v["id"].as_str().unwrap_or_default();
    let title = title_of(v);
    let selected = s.board.selected.as_deref() == Some(id);
    let error = v["error"].as_str().filter(|x| !x.trim().is_empty());
    // A narrow column has no room for the number and the date beside the title.
    let (right, below, label) = if done {
        let date = day_label(done_at(v));
        let label = if date.is_empty() { format!("{title}, {id}, done") } else { format!("{title}, {id}, done {date}") };
        if date.is_empty() { (id.to_owned(), None, label) }
        else if s.board_width < 1000.0 { (id.to_owned(), Some(date), label) }
        else { (format!("{id} · {date}"), None, label) }
    } else {
        (id_text(v, mixed(s)), None, format!("{title}, {id}, to do"))
    };
    let ink = if selected || !done { t.text } else { t.secondary };
    let mut body = col().py(8.0).gap(2.0).border_sides([0.0, 0.0, 1.0, 0.0], if selected { t.secondary } else { t.border })
        .child(row().w_full().gap(12.0).items_start()
            .child(text(title.to_owned()).font(BASE).color(ink).wrap().max_lines(2).grow(1.0).shrink().min_w(0.0))
            .child(col().items_end()
                .child(el().h(20.0).center().child(text(right).font(META).color(t.muted)))
                .children(below.map(|d| el().h(20.0).center().child(text(d).font(META).color(t.muted))))));
    if let Some(e) = error { body = body.child(text(e.to_owned()).font(META).color(t.error).wrap().max_lines(2)); }
    pressable(s, id, label, body.hover_fill(t.hover))
}

fn group_head(key: &str, label: &str, count: usize, t: &Tokens) -> El {
    row().key(format!("board-heading-{key}")).w_full().gap(8.0).pb(8.0).center_y().role("heading")
        .child(text(label.to_owned()).font(META_MED).color(t.muted))
        .child(text(count.to_string()).font(META).color(t.muted))
}

fn empty_line(key: &str, words: &str, t: &Tokens) -> El {
    text(words.to_owned()).font(META).color(t.muted).py(4.0).key(format!("board-empty-{key}"))
}

/// One column, scrolling on its own. The scroll bar stands in the gap, not over the rows.
fn column(key: &'static str, share: f32, content: El, t: &Tokens) -> El {
    col().key(format!("board-col-{key}")).grow(share).flex_basis(0.0).shrink().min_w(0.0).min_h(0.0).h_full().justify_start()
        .child(col().key(format!("board-list-{key}")).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
            .child(content.key(format!("board-content-{key}")).w_full().pb(16.0).justify_start())
            .scroll_bar_styled(crate::theme::scroll_style(t)))
}

fn todo_column(s: &State, t: &Tokens, rows: &[&Value]) -> El {
    let mut c = col().child(group_head("todo", "To do", rows.len(), t));
    if rows.is_empty() { c = c.child(empty_line("todo", "Nothing waits to be started", t)); }
    column("todo", 0.9, c.children(rows.iter().map(|v| line(s, t, v, false))), t)
}

fn progress_column(s: &State, k: &Kit, t: &Tokens, rows: &[&Value]) -> El {
    let (needs, rest): (Vec<&Value>, Vec<&Value>) = rows.iter().partition(|v| needs_you(v).is_some());
    // Begun, but no agent and no shell works on it now.
    let (working, paused): (Vec<&Value>, Vec<&Value>) = rest.iter().partition(|v| working(s, v) || open_work(s, v).0 > 0);
    let mut c = col().gap(20.0);
    for (key, label, rows) in [("needs", "Needs you", &needs), ("working", "Working", &working), ("paused", "Paused", &paused)] {
        if rows.is_empty() { continue; }
        c = c.child(col().key(format!("board-group-{key}")).w_full()
            .child(group_head(key, label, rows.len(), t))
            .child(col().w_full().gap(8.0).children(rows.iter().map(|v| card(s, k, t, v)))));
    }
    if rows.is_empty() {
        c = c.child(col().w_full().child(group_head("working", "Working", 0, t)).child(empty_line("progress", "Nothing is being worked on", t)));
    }
    column("progress", 1.35, c, t)
}

fn done_column(s: &State, t: &Tokens, rows: &[&Value]) -> El {
    let (recent, archived) = split_done(rows, crate::fmt::now());
    let mut c = col().child(group_head("done", "Done", recent.len(), t));
    if recent.is_empty() {
        c = c.child(empty_line("done", if archived.is_empty() { "Nothing is done yet" } else { "Nothing was done in the last day" }, t));
    }
    c = c.children(recent.iter().map(|v| line(s, t, v, true)));
    if !archived.is_empty() {
        let open = s.board.show_archived;
        c = c.child(row().key("board-archived").mt(12.0).h(34.0).gap(8.0).center_y().role("button").expanded(open)
            .label(format!("Archived, {} tickets", archived.len()))
            .child(text("Archived").font(META_MED).color(t.muted).group_color(t.text))
            .child(text(archived.len().to_string()).font(META).color(t.muted))
            .child(ic::disclosure(open, t.muted))
            .hover_group()
            .on_press(|s: &mut State, tx: &mut Tx| {
                toggle_archived(s);
                tx.focus("board-list", tx.by_keys());
            }));
        if open { c = c.children(archived.iter().map(|v| line(s, t, v, true))); }
    }
    column("done", 0.9, c, t)
}

fn new_ticket_button(key: &str, t: &Tokens) -> El {
    row().key(key.to_owned()).h(32.0).px(10.0).mr(-10.0).gap(7.0).center_y().radius(m::RADIUS_CONTROL)
        .role("button").label("New ticket").hover_fill(t.hover)
        .child(rune::icon(&ic::PLUS, 16.0).color(t.secondary))
        .child(text("New ticket").font(BASE).color(t.secondary))
        .on_press(|s: &mut State, tx: &mut Tx| crate::ticket_new::open(s, tx))
}

/// The page title's switch: this project's tickets or every project's.
fn scope_switch(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) -> El {
    let project = if s.general { None } else { s.project.as_ref().and_then(|p| s.model.projects.get(p)).map(|p| p.name.clone()) };
    let here = project.unwrap_or_else(|| "No project".to_owned());
    let (all_now, _) = scope(s);
    let name = if all_now { "All projects".to_owned() } else { here.clone() };
    let trigger = row().key("board-scope").h(32.0).px(8.0).gap(5.0).center_y().radius(m::RADIUS_CONTROL).hover_fill(t.hover)
        .role("button").label(format!("Tickets of {name}. Choose which tickets to show"))
        .child(text(name).font(BASE).color(t.secondary).truncate().max_w(280.0))
        .child(rune::icon(&ic::CHEVRON_DOWN, 13.0).color(t.muted))
        .on_press(|s: &mut State, tx: &mut Tx| { s.board.scope_open = !s.board.scope_open; s.model.bump(); tx.instant(); });
    let mut list = col().w_full().gap(1.0).padding(4.0);
    for (all, label, key) in [(false, here, "board-scope-project"), (true, "All projects".to_owned(), "board-scope-all")] {
        let on = all_now == all;
        list = list.child(row().key(key).w_full().h(30.0).px(10.0).gap(8.0).center_y().radius(m::RADIUS_SMALL).hover_fill(t.hover)
            .role("button").label(label.clone())
            .child(text(label).font(if on { BASE_MED } else { BASE }).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
            .children(on.then(|| text("✓").font(META).color(t.secondary)))
            .on_press(move |s: &mut State, tx: &mut Tx| {
                s.board.scope_open = false;
                set_all(s, all);
                s.model.bump();
                tx.focus("board-list", tx.by_keys());
            }));
    }
    rune_kit::Popover::new("board-scope-menu").trigger(trigger).open(s.board.scope_open)
        .placement(rune_kit::Placement::BottomStart).gutter(4.0).padding(0.0).width(220.0).label("Show tickets of")
        .on_close(|s: &mut State| s.board.scope_open = false)
        .child(list).build(k, layer)
}

/// The Board centre view.
pub fn page(s: &State, k: &Kit, t: &Tokens, w: f32, window_w: f32, layer: &mut Vec<El>) -> El {
    let edge = if w < 1000.0 { 28.0 } else { 40.0 };
    let note = |key: &str, words: String| el().w_full().grow(1.0).center()
        .child(text(words).font(BASE).color(t.muted).wrap().max_w(440.0).key(key.to_owned()));
    let mut body = col().w_full().grow(1.0).shrink().min_h(0.0).justify_start();
    let mut can_add = true;
    if s.board.unavailable {
        can_add = false;
        body = body.child(note("board-unavailable", "Tickets are not available on this Core.".into()));
    } else if let Some(e) = &s.board.error {
        body = body.child(note("board-error", format!("Couldn't load tickets: {e}")));
    } else if let Some(list) = s.board.list.as_deref() {
        let (all, project) = scope(s);
        let c = columns(list, all, project, |v| working(s, v));
        if c.todo.is_empty() && c.progress.is_empty() && c.done.is_empty() {
            can_add = false;
            body = body.child(el().w_full().grow(1.0).center().child(col().key("board-empty").gap(14.0).items_center()
                .child(text(EMPTY_BOARD_TEXT).font(BASE).color(t.secondary).wrap().max_w(440.0).key("board-empty-text"))
                .child(new_ticket_button("board-new-ticket", t))));
        } else {
            body = body.child(row().key("board-columns").w_full().grow(1.0).shrink().min_h(0.0)
                .gap(if w < 1000.0 { 28.0 } else { 44.0 }).px(edge).items_stretch()
                .child(todo_column(s, t, &c.todo))
                .child(progress_column(s, k, t, &c.progress))
                .child(done_column(s, t, &c.done)));
        }
    } else {
        body = body.child(note("board-loading", "Loading tickets…".into()));
    }
    let header = row().key("board-header").w_full().h(60.0).px(edge).gap(6.0).center_y()
        .child(text("Board").font(PAGE_TITLE).color(t.text))
        .child(scope_switch(s, k, t, layer))
        .child(el().grow(1.0))
        .children(can_add.then(|| new_ticket_button("board-new-ticket", t)));
    let main = col().key("board-main").grow(1.0).shrink().min_w(0.0).h_full().min_h(0.0).justify_start().child(header)
        .child(body.key("board-list").focusable(true).no_focus_ring()
            .on_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| key(s, ev, tx)));
    let page = row().key("board-page").grow(1.0).shrink().min_w(0.0).h_full().min_h(0.0).items_stretch().fill(t.canvas)
        .on_layout_tx(|s: &mut State, [_, _, w, _], tx: &mut Tx| {
            // The pane's width decides the board's margins.
            if (s.board_width - w).abs() > 0.5 { s.board_width = w; s.model.bump(); } else { tx.live_only(); }
        })
        .child(main);
    crate::board_panel::modal(s, k, t, window_w, layer);
    crate::board_panel::dialog(s, k, t, layer);
    page
}

/// What the rail's Board button is called; its tooltip tells how many tickets wait.
pub(crate) fn rail_label(s: &State) -> String {
    match s.board.needs_count {
        0 => "Board".to_owned(),
        1 => "Board, 1 ticket needs you".to_owned(),
        n => format!("Board, {n} tickets need you"),
    }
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
        let c = columns(list, true, None, is_busy);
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
        let this = columns(list, false, Some("p1"), is_busy);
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
        let other = columns(list, false, Some("p2"), is_busy);
        let other_ids: Vec<&str> = other
            .progress
            .iter()
            .chain(&other.done)
            .filter_map(|v| v["id"].as_str())
            .collect();
        assert_eq!(other_ids.len(), 3);
        let all_ids: Vec<&str> = columns(list, true, Some("p1"), is_busy)
            .todo
            .iter()
            .chain(&columns(list, true, Some("p1"), is_busy).progress)
            .filter_map(|v| v["id"].as_str())
            .collect();
        assert!(all_ids.iter().any(|id| id.starts_with("SRC-")) && all_ids.contains(&"GEN-1"));
        assert_eq!(path(false, Some("p1")), "/api/ticket?project=p1");
        assert_eq!(path(true, Some("p1")), "/api/ticket");
    }

    fn done_ticket(id: &str, done_at: Value, updated: f64) -> Value {
        json!({
            "id": id, "title": format!("Title of {id}"), "project_id": null, "project_name": null,
            "status": "done", "needs_you": null, "now": "", "checks": {"done": 1, "total": 1},
            "session": null, "worktree": null, "branch": null, "plan": null, "agent": null, "model": null,
            "effort": null, "run_in": "checkout", "created": 1.0, "updated": updated, "done_at": done_at, "revision": "r", "error": null
        })
    }

    #[test]
    fn a_done_ticket_is_archived_a_day_after_it_was_done() {
        let now = 1_000_000.0;
        let list = [
            done_ticket("OLD", json!(now - 86_400.0), now),
            done_ticket("NEW", json!(now - 86_399.0), now),
            done_ticket("HAND-OLD", Value::Null, now - 90_000.0),
            done_ticket("HAND-NEW", Value::Null, now - 60.0),
        ];
        let c = columns(&list, true, None, is_busy);
        let (recent, archived) = split_done(&c.done, now);
        assert_eq!(ids(recent), ["HAND-NEW", "NEW"]);
        assert_eq!(ids(archived), ["OLD", "HAND-OLD"], "a later edit does not bring a ticket back");
    }

    #[test]
    fn archived_tickets_open_under_done() {
        let now = crate::fmt::now();
        let list: Vec<Value> = (0..24)
            .map(|i| done_ticket(&format!("T-{i}"), json!(now - if i < 7 { 60.0 } else { 200_000.0 } - i as f64), now))
            .collect();
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.board.all = true;
        s.board.list = Some(list);
        s.layout.ensure_board(true);
        let mut rt = rune::Runtime::new(s, |s, _: &mut rune::Cx<State>| {
            let t = crate::theme::tokens(true);
            let k = crate::theme::kit(true);
            let mut layer = Vec::new();
            page(s, k, t, 900.0, 700.0, &mut layer)
        }, (900.0, 700.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        let cards = |rt: &rune::Runtime<State>| -> Vec<f32> {
            rt.elements().iter().filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("board-card-"))).map(|e| e.rect[1]).collect()
        };
        let closed = cards(&rt);
        assert_eq!(closed.len(), 7, "Done shows all of the last day and nothing older");
        assert_eq!(ordered_ids(&rt.state).len(), 7, "the arrow keys skip a closed archive");
        let elements = rt.elements();
        let count = |words: &str| elements.iter().any(|e| e.text.as_deref() == Some(words));
        assert!(count("7") && count("17"), "Done and Archived carry their own counts");
        assert!(count("T-0") && count(&day_label(now - 60.0)), "a done row has its number and date");
        let row = elements.iter().find(|e| e.key.as_deref() == Some("board-archived")).expect("Archived is drawn");
        assert!(closed.iter().all(|y| *y < row.rect[1]), "Archived sits after the last Done row");

        rt.update(|s, _| toggle_archived(s));
        rt.frame(0.1);
        assert!(cards(&rt).len() > 7, "the archive opens in place");
        assert_eq!(ordered_ids(&rt.state).len(), 24);
    }

    #[test]
    fn desktop_scope_defaults_to_all_and_survives_project_and_general_switches() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.general = false;
        s.project = Some("p1".into());
        assert_eq!(scope(&s), (true, Some("p1")), "the default scope is all projects");
        s.general = true;
        assert_eq!(scope(&s), (true, None), "General keeps the all-projects scope");
        s.general = false;
        s.project = Some("p2".into());
        assert_eq!(scope(&s), (true, Some("p2")), "switching project keeps the all-projects scope");
        s.board.all = false;
        assert_eq!(scope(&s), (false, Some("p2")), "the picker filter still narrows to the project");
        s.general = true;
        assert_eq!(scope(&s), (false, None), "General does not reset the filter");
        s.general = false;
        s.project = Some("p1".into());
        assert_eq!(scope(&s), (false, Some("p1")), "switching project does not reset the filter");
    }
}
