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
    let mut top = row().w_full().gap(6.0).center_y().child(
        text(meta)
            .font(META)
            .color(t.muted)
            .truncate()
            .grow(1.0)
            .shrink()
            .min_w(0.0),
    );
    if needs.is_some() {
        top = top.child(
            row()
                .gap(3.0)
                .center_y()
                .child(text("◆").font(META).color(t.warning))
                .child(text("Needs you").font(META).color(t.warning)),
        );
    }
    if busy {
        top = top.child(
            row()
                .gap(3.0)
                .center_y()
                .child(text("●").font(META).color(t.info))
                .child(text("Running").font(META).color(t.info)),
        );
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
        )
        .child(text(body.0).font(BASE).color(body.1).wrap().max_lines(2));
    if checks > 0 {
        let done = v["checks"]["done"].as_u64().unwrap_or(0);
        let color = if done >= checks { t.success } else { t.muted };
        body_col = body_col.child(text(format!("✓ {done}/{checks}")).font(META).color(color));
    }
    let label = format!(
        "{title}, {id}{}{}",
        if needs.is_some() { ", needs you" } else { "" },
        if busy { ", running" } else { "" }
    );
    let id_owned = id.to_owned();
    let card = el()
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
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.board.selected = Some(id_owned.clone());
            crate::board_panel::open_ticket(s, &id_owned);
            tx.focus("board-list", tx.by_keys());
        });
    if selected {
        card.fill(t.row_selected)
    } else {
        card.fill(t.panel).hover_fill(t.hover)
    }
}

fn column(key: &'static str, label: &str, cards: &[&Value], s: &State, t: &Tokens) -> El {
    let mut content = col()
        .key(format!("board-content-{key}"))
        .w_full()
        .gap(6.0)
        .justify_start();
    if cards.is_empty() {
        content = content.child(
            text(format!("No tickets in {label}"))
                .font(META)
                .color(t.muted)
                .py(8.0)
                .key(format!("board-empty-{key}")),
        );
    } else {
        for v in cards {
            content = content.child(card(s, t, v));
        }
    }
    let list = col()
        .key(format!("board-list-{key}"))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(content)
        .scroll_bar_styled(crate::theme::scroll_style(t));
    col()
        .key(format!("board-col-{key}"))
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .gap(8.0)
        .justify_start()
        .child(
            text(label.to_owned())
                .font(BASE_MED)
                .color(t.secondary)
                .px(2.0),
        )
        .child(list)
}

/// The Board centre view.
pub fn page(s: &State, k: &Kit, t: &Tokens, w: f32, h: f32, layer: &mut Vec<El>) -> El {
    let mut switch = row().key("board-scope").gap(2.0).shrink();
    for (all, label, key) in [
        (false, "This project", "board-scope-project"),
        (true, "All projects", "board-scope-all"),
    ] {
        let on = s.board.all == all;
        let mut b = el()
            .key(key)
            .h(28.0)
            .px(10.0)
            .radius(4.0)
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
    let new_ticket = el()
        .key("board-new-ticket")
        .h(28.0)
        .px(10.0)
        .radius(4.0)
        .center()
        .role("button")
        .label("New ticket")
        .fill(t.accent)
        .hover_fill(t.accent)
        .child(text("New ticket").font(BASE_MED).color(t.on_accent))
        .on_press(|s: &mut State, tx: &mut Tx| crate::ticket_new::open(s, tx));
    let header = row()
        .key("board-header")
        .w_full()
        .px(20.0)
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
        )
        .child(new_ticket)
        .child(switch);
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
        let done = done_slice(&cols.done, s.board.show_all_done);
        let done_refs: Vec<&Value> = done;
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
            .child(column("progress", "In progress", &cols.progress, s, t));
        let mut done_col = column("done", "Done", &done_refs, s, t);
        if !s.board.show_all_done && cols.done.len() > DONE_PAGE {
            let show = el()
                .key("board-show-all")
                .w_full()
                .h(28.0)
                .center()
                .radius(4.0)
                .role("button")
                .label("Show all tickets")
                .hover_fill(t.hover)
                .child(text("Show all").font(BASE_MED).color(t.accent))
                .on_press(|s: &mut State, tx: &mut Tx| {
                    toggle_show_all(s);
                    tx.focus("board-list", true);
                });
            done_col = done_col.child(show);
        }
        cols_row = cols_row.child(done_col);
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
}
