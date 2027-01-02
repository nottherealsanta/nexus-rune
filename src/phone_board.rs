//! The phone's Board tab and ticket page (plans/102-tickets.md, docs/phone-design.md): one list of
//! tickets in sections, a full-page ticket with its answer area fixed at the bottom, and the New
//! ticket sheet. Requests and drafts live in `board`, `board_panel` and `ticket_new`.

use std::rc::Rc;

use rune::{El, GrowthSpec, ScrollSpec, Tx, VirtualFill, col, el, row, text};
use rune_kit::{ButtonVariant, Dialog, Kit, Markdown, TextArea};
use serde_json::Value;

use crate::app::State;
use crate::icons as ic;
use crate::phone;
use crate::phone_parts::{self as parts, glyph};
use crate::phone_style::{self as style, EDGE, GUTTER, Kind, RIGHT, SHEET, TARGET};
use crate::theme::{Tokens, composer_kit, prose};
use crate::{board, board_panel, ticket_new};

fn nonempty<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|x| !x.trim().is_empty())
}

/// A control disabled by its state dims like the desktop's.
fn disabled(e: El, off: bool) -> El {
    let e = e.disabled(off);
    if off { e.opacity(0.45) } else { e }
}

fn needs_you(v: &Value) -> Option<&Value> { v.get("needs_you").filter(|n| !n.is_null()) }

fn status_word(status: &str) -> &'static str {
    match status { "in_progress" => "In progress", "done" => "Done", _ => "To do" }
}

fn project_name(_s: &State, v: &Value) -> String {
    nonempty(v, "project_name").unwrap_or("Global").to_owned()
}

fn who(s: &State, by: &str, d: &Value) -> String {
    if by == "user" { return "You".to_owned(); }
    if by == "nexus" || by.is_empty() { return "Nexus".to_owned(); }
    if let Some(a) = d["sessions"].as_array()
        && let Some(title) = a.iter().find(|x| x["id"].as_str() == Some(by)).and_then(|x| x["title"].as_str()).filter(|x| !x.trim().is_empty())
    {
        return title.to_owned();
    }
    if let Some(title) = s.model.sessions.get(by).map(|x| x.title.clone()).filter(|x| !x.trim().is_empty()) { return title; }
    by.to_owned()
}

// --------------------------------------------------------------------------------------------- list

pub fn project_title(s: &State, t: &Tokens) -> El {
    let m = &s.model;
    let name = if s.general { "General".to_owned() } else if s.phone.all_projects { "All projects".to_owned() } else {
        s.project.as_ref().and_then(|p| m.projects.get(p)).map_or("Projects".to_owned(), |p| p.name.clone())
    };
    row().key("project").min_h(TARGET).gap(4.0).center_y().role("button").press_scale(0.98)
        .label(format!("Project: {name}. Switch project"))
        .child(text(name).font(style::display()).color(t.text).truncate().shrink().min_w(0.0))
        .child(glyph(&ic::CHEVRON_DOWN, 16.0, t.secondary))
        .on_press(|s: &mut State| { s.phone.sheet.reset(); s.phone.project_menu = true; })
}

#[derive(Clone)]
enum EntryKind {
    Head { key: &'static str, title: &'static str, count: usize },
    Ticket { v: Value, needs: bool, all: bool },
    Archived { count: usize, open: bool },
}

#[derive(Clone)]
struct Entry {
    key: String,
    kind: EntryKind,
    estimate: f32,
}

impl Entry {
    fn head(key: &'static str, title: &'static str, count: usize) -> Self {
        Self { key: format!("b-{key}"), kind: EntryKind::Head { key, title, count }, estimate: 38.0 }
    }
    fn ticket(v: &Value, all: bool) -> Self {
        let id = v["id"].as_str().unwrap_or_default().to_owned();
        let needs = needs_you(v).is_some();
        Self {
            key: id,
            kind: EntryKind::Ticket { v: v.clone(), needs, all },
            estimate: if needs { 96.0 } else if v["status"] == "in_progress" { 60.0 } else { TARGET },
        }
    }
    fn archived(count: usize, open: bool) -> Self {
        Self { key: "b-archived".into(), kind: EntryKind::Archived { count, open }, estimate: 48.0 }
    }
}

fn entries(s: &State) -> Vec<Entry> {
    let Some(list) = s.board.list.as_deref() else { return Vec::new(); };
    let (all, project) = board::scope(s);
    let c = board::columns(list, all, project, |v| board::working(s, v));
    let mut out = Vec::new();
    let needs: Vec<&Value> = c.progress.iter().copied().filter(|v| needs_you(v).is_some()).collect();
    let working: Vec<&Value> = c.progress.iter().copied().filter(|v| needs_you(v).is_none()).collect();
    if !needs.is_empty() {
        out.push(Entry::head("needs", "Needs you", needs.len()));
        for v in needs { out.push(Entry::ticket(v, all)); }
    }
    if !working.is_empty() {
        out.push(Entry::head("working", "Working", working.len()));
        for v in working { out.push(Entry::ticket(v, all)); }
    }
    if !c.todo.is_empty() {
        out.push(Entry::head("todo", "To do", c.todo.len()));
        for v in c.todo { out.push(Entry::ticket(v, all)); }
    }
    let (recent, archived) = board::split_done(&c.done, crate::fmt::now());
    if !recent.is_empty() {
        out.push(Entry::head("done", "Done", recent.len()));
        for v in recent { out.push(Entry::ticket(v, all)); }
    }
    if !archived.is_empty() {
        let open = s.board.show_archived;
        out.push(Entry::archived(archived.len(), open));
        if open { for v in archived { out.push(Entry::ticket(v, all)); } }
    }
    out
}

fn board_rows(entries: Vec<Entry>, t: Tokens, w: f32) -> El {
    let count = entries.len();
    let rows = Rc::new(entries);
    let keys = rows.clone();
    let items = rows.clone();
    let estimates = rows.clone();
    col().key("board-rows").w_full().growth(GrowthSpec::default())
        .virtual_rows_key_with(count, 44.0,
            move |_: &State, i, emit| { if let Some(e) = keys.get(i) { emit(&e.key); } },
            move |s: &State, i| match &items.get(i).map(|e| &e.kind) {
                Some(EntryKind::Head { key, title, count }) => parts::section_head(format!("b-{key}"), title, *count, 18.0, &t),
                Some(EntryKind::Ticket { v, needs, all }) => ticket_row(s, v, *needs, *all, &t, w),
                Some(EntryKind::Archived { count, open }) => archived_row(&t, *count, *open),
                None => el(),
            })
        .virtual_row_estimates(move |_: &State, i| estimates.get(i).map(|e| e.estimate))
        .virtual_overscan(0.35, 0.15)
        .virtual_fill(VirtualFill::Budgeted)
        .virtual_keep_mounted_up_to(12)
}

fn archived_row(t: &Tokens, count: usize, open: bool) -> El {
    row().key("b-archived").w_full().min_h(TARGET).pl(EDGE).pr(RIGHT).gap(8.0).center_y().role("button").expanded(open)
        .label(format!("Archived, {count} tickets"))
        .press_fill(t.hover)
        .child(text("Archived").font(style::meta(400.0)).color(t.muted))
        .child(text(count.to_string()).font(style::meta(400.0)).color(t.muted))
        .child(ic::disclosure(open, t.muted))
        .on_press(|s: &mut State| board::toggle_archived(s))
}

/// Why a file cannot be read, under its ticket.
fn error_line(v: &Value, t: &Tokens) -> Option<El> {
    nonempty(v, "error").map(|e| text(e.to_owned()).font(style::meta(400.0)).color(t.error).wrap().max_lines(2))
}

/// A ticket in the list. Only one that needs you is a panel; the others follow the session row: a title, its
/// project and time, and a second line only for what there is to say.
fn ticket_row(s: &State, v: &Value, needs: bool, all: bool, t: &Tokens, _w: f32) -> El {
    let id = v["id"].as_str().unwrap_or_default();
    let title = board::title_of(v);
    let status = v["status"].as_str().unwrap_or("todo");
    let busy = board::working(s, v);
    let at = |x: &Value| x.as_f64().filter(|x| *x > 0.0).map(|x| crate::fmt::rel_time(x, s.now)).filter(|x| !x.is_empty());
    let n = needs_you(v).unwrap_or(&Value::Null);
    let when = match status { "in_progress" if needs => at(&n["asked"]), "in_progress" => at(&v["updated"]), "done" => at(&v["done_at"]).or_else(|| at(&v["updated"])), _ => None };
    let facts = [all.then(|| project_name(s, v)), when.or_else(|| (!all).then(|| id.to_owned()))].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let side = text(facts).font(style::note(400.0)).color(t.muted);
    let idc = id.to_owned();
    let open = move |s: &mut State, tx: &mut Tx| open_ticket(s, tx, &idc);
    if needs {
        let question = nonempty(n, "question").unwrap_or("Waiting for you").to_owned();
        let card = style::card(t).gap(3.0).px(14.0).py(12.0).role("button").label(format!("{title}, {id}, needs you. {question}"))
            .press_fill(style::pressed(t, style::raised(t)))
            .child(row().w_full().gap(10.0).center_y().child(parts::diamond(t, 9.0))
                .child(text(title.to_owned()).font(style::bar()).color(t.text).truncate().grow(1.0).shrink().min_w(0.0)).child(side))
            .child(text(question).font(style::list(400.0)).color(t.secondary).wrap().max_lines(3).pl(19.0))
            .children(error_line(v, t))
            .on_press(open);
        return col().key(id.to_owned()).w_full().px(style::PANEL_EDGE).pt(4.0).pb(4.0).child(card);
    }
    let done = status == "done";
    let mut line = row().w_full().gap(8.0).center_y()
        .child(text(title.to_owned()).font(style::title(400.0)).color(if done { t.secondary } else { t.text }).truncate().grow(1.0).shrink().min_w(0.0))
        .child(side);
    if busy { line = line.child(parts::matrix(board::work_color(s, v, t), id, t.canvas.r > 0.5, !crate::phone_ui::reduced(s))); }
    let (place, agents) = if status == "in_progress" { (board::place(v), board::subagents(s, v)) } else { (None, None) };
    let second = (place.is_some() || agents.is_some()).then(|| {
        let mut second = row().w_full().gap(5.0).center_y();
        if let Some((name, linked)) = place {
            if linked { second = second.child(glyph(&ic::WORKTREE, 14.0, t.muted)); }
            second = second.child(text(if linked { name } else { format!("⌥ {name}") }).font(style::note(400.0)).color(t.muted).truncate().shrink().min_w(0.0));
        }
        second = second.child(el().grow(1.0));
        if let Some((working, total)) = agents {
            let ink = if working > 0 { t.text } else { t.muted };
            second = second.child(glyph(&ic::BRANCH, 13.0, ink)).child(text(format!("{working}/{total}")).font(style::time()).color(ink));
        }
        second
    });
    let state = match status { "done" => "done", "in_progress" if busy => "working", "in_progress" => "in progress", _ => "to do" };
    col().key(id.to_owned()).w_full().child(col().w_full().min_h(TARGET).pl(EDGE).pr(RIGHT).py(9.0).gap(1.0).justify_center()
        .role("button").label(format!("{title}, {id}, {state}")).press_fill(t.hover)
        .child(line).children(second).children(error_line(v, t)).on_press(open))
}

fn open_ticket(s: &mut State, tx: &mut Tx, id: &str) {
    let id = id.to_owned();
    phone::push(s, tx, move |s, _| {
        s.board.selected = Some(id.clone());
        board_panel::open_ticket(s, &id);
    });
}

pub fn board_page(s: &State, _k: &Kit, t: &Tokens, top: f32, w: f32) -> El {
    // Docked over the tabs, as on Sessions.
    let add = row().key("board-new").h(TARGET).px(14.0).gap(10.0).center_y().radius(style::BUTTON_RADIUS).fill(style::raised(t)).border(1.0, t.border)
        .role("button").label("New ticket").hover_fill(t.active).press_fill(style::pressed(t, style::raised(t)))
        .child(glyph(&ic::PLUS, 18.0, t.secondary))
        .child(text("New ticket").font(style::body(400.0)).color(t.secondary))
        .on_press(|s: &mut State, tx: &mut Tx| {
            s.phone.sheet.reset();
            ticket_new::open(s, tx);
        });
    let head = parts::root_bar(project_title(s, t), t, top, None, Vec::new()).border_sides([0.0; 4], rune::Color::TRANSPARENT)
        .on_press(|s: &mut State, tx: &mut Tx| phone::scroll_to_top(s, tx));
    let mut content = col().w_full().pb(16.0);
    if let Some(lost) = crate::phone_ui::lost_block(s, t) { content = content.child(lost); }
    let empty = s.board.list.as_deref().is_some_and(|l| l.is_empty());
    let entries = entries(s);
    if s.board.unavailable {
        content = content.child(note("This Core has no tickets.", "Tickets are not available on this Core.", t));
    } else if let Some(err) = &s.board.error {
        content = content.child(note("Couldn't load tickets", err, t));
    } else if s.board.list.is_none() {
        content = content.child(col().key("board-loading").w_full().pt(24.0).pl(EDGE).pr(RIGHT)
            .child(text("Loading tickets…").font(style::meta(400.0)).color(t.muted)));
    } else if empty || entries.is_empty() {
        content = content.child(col().key("board-empty").w_full().pt(24.0).pl(EDGE).pr(RIGHT)
            .child(text(board::EMPTY_BOARD_TEXT).font(style::body(400.0)).color(t.secondary).wrap()));
    } else {
        content = content.child(board_rows(entries, *t, w));
    }
    let body = col().key("list").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
        .on_scroll_offset_state(|s: &mut State, pos, tx: &mut Tx| phone::root_scrolled(s, phone::Page::Board, pos.offset[1], tx))
        .child(content);
    col().w_full().h_full().child(head).child(body)
        .children(crate::status::phone_disk_line(s, t))
        .children(crate::phone_ui::failure_line(s, t))
        .children((!s.board.unavailable).then(|| col().w_full().px(GUTTER).pt(10.0).pb(10.0).child(add)))
}

fn note(title: &str, body: &str, t: &Tokens) -> El {
    col().key("board-empty").w_full().pt(24.0).pl(EDGE).pr(RIGHT).gap(4.0)
        .child(text(title.to_owned()).font(style::heading()).color(t.text).wrap())
        .child(text(body.to_owned()).font(style::meta(400.0)).color(t.muted).wrap())
}

// ----------------------------------------------------------------------------------------- ticket

pub fn ticket_page(s: &State, k: &Kit, t: &Tokens, dark: bool, top: f32, home: f32, (_w, _h): (f32, f32)) -> El {
    let id = s.board.panel.id.clone().unwrap_or_default();
    let detail = s.board.panel.detail.as_ref();
    let broken = detail.and_then(|d| nonempty(d, "error")).is_some();
    let status = detail.and_then(|d| d["status"].as_str()).unwrap_or("todo");
    let proj = detail.map(|d| project_name(s, d)).unwrap_or_else(|| "Global".into());
    let needs = detail.and_then(needs_you);
    let (word, ink) = match needs {
        Some(n) => {
            let waited = n["asked"].as_f64().filter(|x| *x > 0.0).map(|x| crate::fmt::rel_time(x, s.now)).unwrap_or_default();
            (format!("Waiting for you {waited}").trim_end().to_owned(), t.warning)
        }
        None if detail.is_some_and(|d| board::working(s, d)) => ("Working".to_owned(), t.info),
        None => (status_word(status).to_owned(), t.muted),
    };
    let sub = text(format!("{proj} · {word}")).font(style::note(400.0)).color(ink).truncate();
    let back = parts::icon_target(&ic::CHEVRON_LEFT, "Back to Board", 26.0, t).key("back").on_press(phone::pop);
    let mut actions = Vec::new();
    if detail.is_some() && !broken {
        actions.push(parts::icon_target(&ic::MORE, "Ticket actions", 22.0, t).key("ticket-menu")
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.phone.sheet.reset();
                s.board.panel.menu_open = true;
                s.model.bump();
                tx.instant();
            }));
    }
    let head = parts::compact_bar(t, top, Some(back), Some(id.clone()), Some(sub), actions, true).key("ticket-header");

    let mut content = col().key("board-panel-content").w_full().pb(16.0);
    if let Some(d) = detail {
        content = content.child(detail_content(s, &id, d, t));
        if !broken { content = content.child(sections(s, &id, d, k, t, dark)); }
    } else if let Some(e) = &s.board.panel.error {
        content = content.child(col().w_full().pl(EDGE).pr(RIGHT).pt(20.0).gap(4.0)
            .child(text("Couldn't load this ticket").font(style::heading()).color(t.error).wrap())
            .child(text(e.clone()).font(style::meta(400.0)).color(t.error).wrap().key("board-panel-load-error")));
    } else {
        content = content.child(col().key("board-panel-loading").w_full().pl(EDGE).pr(RIGHT).pt(20.0)
            .child(text("Loading ticket…").font(style::meta(400.0)).color(t.muted)));
    }
    let tid = id.clone();
    let scroll = col().key("ticket-scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
        .on_scroll_offset_state(move |s: &mut State, pos: rune::ScrollPos, _: &mut Tx| {
            phone::page_scrolled(s, format!("ticket-{tid}"), pos.offset[1]);
        })
        .child(content);
    let mut page = col().key("ticket-page").w_full().grow(1.0).min_h(0.0).child(head).child(scroll);
    if let Some(area) = answer_area(s, &id, k, t, dark, home) { page = page.child(area); }
    page
}

fn section(title: &str, body: El, t: &Tokens) -> El {
    let mut c = col().w_full().pl(EDGE).pr(RIGHT).pt(14.0).pb(14.0).gap(5.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border);
    c = c.child(text(title.to_owned()).font(style::note(500.0)).color(t.muted).w_full()).child(body);
    c
}

fn detail_content(s: &State, id: &str, d: &Value, t: &Tokens) -> El {
    let title = nonempty(d, "title").unwrap_or("Untitled");
    let heading = text(title.to_owned()).font(style::display()).color(t.text).wrap().selectable(true).key("board-panel-title");
    let mut c = col().key("board-panel-main").w_full().child(col().w_full().pl(EDGE).pr(RIGHT).pt(18.0).pb(18.0).child(heading));

    if let Some(err) = nonempty(d, "error") {
        let path = nonempty(d, "path").unwrap_or("").to_owned();
        let mut box_ = col().key("board-panel-file-error").w_full().pl(EDGE).pr(RIGHT).pt(14.0).pb(14.0).gap(6.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
            .child(text("This ticket's file could not be read").font(style::meta(700.0)).color(t.error))
            .child(text(err.to_owned()).font(style::body(400.0)).color(t.error).wrap().selectable(true));
        if !path.is_empty() {
            box_ = box_.child(text(path).font(style::mono()).color(t.secondary).wrap().selectable(true).key("board-panel-file-path"));
        }
        return c.child(box_);
    }

    if let Some(n) = d.get("needs_you").filter(|n| !n.is_null()) {
        let kind = n["kind"].as_str().unwrap_or("");
        let question = nonempty(n, "question");
        // A decision is its question; a review and a session's request say what they are first.
        let (title, body) = match question {
            Some(q) if matches!(kind, "decision" | "blocked") => (q.to_owned(), None),
            q => (board_panel::kind_words(kind).to_owned(), q),
        };
        let mut q = col().key("board-panel-question").w_full().pl(EDGE).pr(RIGHT).pb(20.0).gap(13.0)
            .child(row().w_full().gap(10.0).items_start()
                .child(el().h(style::title(500.0).line_height).center().child(parts::diamond(t, 9.0)))
                .child(text(title).font(style::title(500.0)).color(t.text).wrap().grow(1.0).shrink().min_w(0.0).selectable(true)));
        if let Some(body) = body { q = q.child(text(body.to_owned()).font(style::body(400.0)).color(t.text).wrap().selectable(true)); }
        let images: Vec<String> = n["images"].as_array()
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
        if !images.is_empty() { q = q.child(thumbnails(s, id, &images, t)); }
        if let Some(opts) = n["options"].as_array().filter(|a| !a.is_empty()) {
            let rec = n["recommended"].as_u64();
            let chosen = s.board.panel.chosen.get(id).copied().flatten();
            let busy = s.board.panel.busy;
            let mut rows = col().key("board-panel-options").w_full().gap(8.0);
            for (i, opt) in opts.iter().enumerate() {
                let label = opt.as_str().unwrap_or("");
                let on = chosen == Some(i);
                let idc = id.to_owned();
                let ring = el().size(18.0, 18.0).radius(9.0).border(1.5, if on { t.text } else { t.muted }).center()
                    .children(on.then(|| el().size(8.0, 8.0).radius(4.0).fill(t.text)));
                let mut words = col().grow(1.0).shrink().min_w(0.0).gap(1.0)
                    .child(text(label.to_owned()).font(style::title(400.0)).color(t.text).wrap());
                if rec == Some((i + 1) as u64) { words = words.child(text("Recommended").font(style::note(400.0)).color(t.muted)); }
                rows = rows.child(disabled(row().key(format!("board-panel-option-{id}-{}", i + 1)).w_full().min_h(TARGET).px(13.0).py(10.0).gap(11.0)
                    .items_start().radius(style::BUTTON_RADIUS).border(1.0, if on { t.secondary } else { t.border_strong })
                    .role("radio").label(format!("Option {}: {label}", i + 1)).checked(on), busy)
                    .press_fill(t.hover)
                    .child(el().h(22.0).center().child(ring))
                    .child(words)
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        if s.board.panel.busy { return; }
                        s.board.panel.chosen.insert(idc.clone(), Some(i));
                        s.model.bump();
                        tx.instant();
                    }));
            }
            q = q.child(rows);
        }
        c = c.child(q);
    }
    c
}

fn sections(s: &State, id: &str, d: &Value, k: &Kit, t: &Tokens, dark: bool) -> El {
    let mut c = col().key("board-panel-sections").w_full();
    if let Some(now) = nonempty(d, "now") {
        c = c.child(section("Now", text(now.to_owned()).font(style::body(400.0)).color(t.text).wrap().selectable(true), t));
    }
    if let Some(items) = d["done_when"].as_array().filter(|a| !a.is_empty()) {
        let mut list = col().w_full().gap(6.0);
        for item in items {
            let done = item["done"].as_bool() == Some(true);
            let words = item["text"].as_str().unwrap_or("");
            list = list.child(row().w_full().gap(8.0).items_start()
                .child(el().size(15.0, style::body(400.0).line_height).center().child(if done { text("✓").font(style::note(400.0)).color(t.muted) }
                    else { el().size(11.0, 11.0).radius(5.5).border(1.5, t.secondary) }))
                .child(text(words.to_owned()).font(style::body(400.0)).color(if done { t.muted } else { t.text }).wrap().grow(1.0).shrink().min_w(0.0).selectable(true)));
        }
        c = c.child(section("Done when", list, t));
    }
    if let Some(items) = d["sessions"].as_array().filter(|a| !a.is_empty()) {
        // Rows are 44 to press; the section keeps its own spacing.
        let mut list = col().w_full().my(-8.0);
        for se in items {
            let sid = se["id"].as_str().unwrap_or("");
            if sid.is_empty() { continue; }
            let title = se["title"].as_str().filter(|x| !x.trim().is_empty()).unwrap_or(sid);
            let busy = se["busy"].as_bool() == Some(true) || s.model.busy(sid);
            let archived = se["archived"].as_bool() == Some(true);
            let sidc = sid.to_owned();
            let mut line = row().w_full().gap(8.0).center_y()
                .child(text(title.to_owned()).font(style::list(400.0)).color(t.text).truncate().grow(1.0).shrink().min_w(0.0));
            if busy { line = line.child(parts::matrix(t.info, sid, !dark, !crate::phone_ui::reduced(s))); }
            else if archived { line = line.child(text("Archived").font(style::note(400.0)).color(t.muted)); }
            line = line.child(glyph(&ic::CHEVRON_RIGHT, 18.0, t.muted));
            list = list.child(row().key(format!("board-panel-session-{sid}")).w_full().min_h(TARGET).role("button")
                .label(format!("Open session {title}")).press_fill(t.hover).child(line)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    let sid = sidc.clone();
                    phone::push(s, tx, move |s, _| {
                        phone::open(s, sid.clone());
                        s.phone.from_ticket = true;
                    });
                }));
        }
        c = c.child(section("Sessions", list, t));
    }

    if let Some(goal) = nonempty(d, "goal") {
        c = c.child(section("Goal", text(goal.to_owned()).font(style::body(400.0)).color(t.text).wrap().selectable(true), t));
    }
    if let Some(items) = d["decisions"].as_array().filter(|a| !a.is_empty()) {
        let mut list = col().w_full().gap(6.0);
        for item in items {
            let date = item["date"].as_str().unwrap_or("");
            let words = item["text"].as_str().unwrap_or("");
            list = list.child(row().w_full().gap(8.0).items_start()
                .child(text(board_panel::stamp_text(date)).font(style::note(400.0)).color(t.muted).w(64.0))
                .child(text(words.to_owned()).font(style::body(400.0)).color(t.text).wrap().selectable(true)));
        }
        c = c.child(section("Decisions", list, t));
    }
    let mut log = col().key("board-panel-log").w_full().gap(10.0);
    if let Some(entries) = d["log"].as_array() {
        for entry in entries.iter().rev() {
            let by = entry["by"].as_str().unwrap_or("");
            let author = who(s, by, d);
            let time = entry["time"].as_str().unwrap_or("");
            let words = entry["text"].as_str().unwrap_or("");
            let mut e = col().w_full().gap(3.0)
                .child(text(format!("{} · {author}", board_panel::stamp_text(time))).font(style::note(400.0)).color(t.muted));
            if !words.trim().is_empty() {
                e = e.child(text(words.to_owned()).font(style::body(400.0)).color(t.text).wrap().selectable(true));
            }
            let images: Vec<String> = entry["images"].as_array()
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
            if !images.is_empty() { e = e.child(thumbnails(s, id, &images, t)); }
            log = log.child(e);
        }
    }
    log = log.child(comment_box(s, id, k, t, dark));
    c = c.child(section("Log", log, t));

    let wt = nonempty(d, "worktree");
    let br = nonempty(d, "branch");
    if wt.is_some() || br.is_some() {
        let mut ws = col().key("board-panel-workspace").w_full().gap(8.0);
        if let Some(wt) = wt {
            ws = ws.child(col().w_full().gap(2.0)
                .child(text("Worktree").font(style::small(500.0)).color(t.muted))
                .child(text(wt.to_owned()).font(style::mono()).color(t.text).wrap().selectable(true)));
        }
        if let Some(br) = br {
            ws = ws.child(col().w_full().gap(2.0)
                .child(text("Branch").font(style::small(500.0)).color(t.muted))
                .child(text(br.to_owned()).font(style::mono()).color(t.text).wrap().selectable(true)));
        }
        c = c.child(section("Workspace", ws, t));
    }
    if let Some(other) = nonempty(d, "other") {
        let md = Markdown::new(other.to_owned())
            .style(prose(s.resolved_dark.get()).clone())
            .selectable(true).wrap_code(true).wrap_anywhere(true).build(k).w_full().key("board-panel-other");
        c = c.child(section("More", md, t));
    }
    c
}

fn thumbnails(s: &State, id: &str, names: &[String], t: &Tokens) -> El {
    let mut list = row().gap(8.0).flex_wrap();
    for (n, name) in names.iter().enumerate() {
        let key = (id.to_owned(), name.clone());
        let mut box_ = el().key(format!("board-panel-image-{id}-{n}")).size(96.0, 84.0).radius(style::INSET)
            .border(1.0, t.border_strong).fill(t.panel);
        if let Some(pixels) = s.board.panel.images.get(&key) {
            box_ = box_.pixels_fit(pixels.pixels(), rune::SurfaceFit::Fill);
        }
        let click = key.clone();
        box_ = box_.role("button").label(format!("Enlarge {name}"))
            .on_press(move |s: &mut State| { s.board.panel.preview = Some(click.clone()); s.model.bump(); });
        list = list.child(col().w_full().max_w(96.0).gap(3.0)
            .child(box_)
            .child(text(name.clone()).font(style::small(400.0)).color(t.muted).truncate()));
    }
    list
}

fn draft_area(s: &State, id: &str, _k: &Kit, dark: bool, placeholder: &str, label: &str) -> El {
    let empty = rune::TextEdit::new("");
    let draft = s.board.panel.drafts.get(id).unwrap_or(&empty);
    let idc = id.to_owned();
    let area = TextArea::new(draft).plain().placeholder(placeholder.to_owned()).auto_grow(1, 4).label(label.to_owned())
        .on_edit(move |s: &mut State| s.board.panel.drafts.entry(idc.clone()).or_insert_with(|| rune::TextEdit::new("")))
        .on_change(|s: &mut State, _| s.model.bump());
    let mut field = composer_kit(dark).clone();
    field.metrics.text_area = Some(rune_kit::TextAreaMetrics { style: style::body(400.0), padding: 0.0 });
    // The field names itself in its placeholder.
    col().w_full().pl(EDGE).pr(RIGHT).py(2.0).child(area.build(&field).key(format!("board-panel-input-{id}")).w_full())
}

fn comment_box(s: &State, id: &str, _k: &Kit, t: &Tokens, dark: bool) -> El {
    let empty = rune::TextEdit::new("");
    let draft = s.board.panel.comments.get(id).unwrap_or(&empty);
    let idc = id.to_owned();
    let area = TextArea::new(draft).plain().placeholder("Add a comment".to_owned()).auto_grow(1, 4).label("Comment".to_owned())
        .on_edit(move |s: &mut State| s.board.panel.comments.entry(idc.clone()).or_insert_with(|| rune::TextEdit::new("")))
        .on_change(|s: &mut State, _| s.model.bump());
    let idc = id.to_owned();
    let busy = s.board.panel.busy;
    let b = disabled(style::button("board-panel-comment-button", "Comment", Kind::Outlined, t, t.canvas).w_full(), busy)
        .on_press(move |s: &mut State, _: &mut Tx| board_panel::comment(s, &idc));
    let mut field = composer_kit(dark).clone();
    field.metrics.text_area = Some(rune_kit::TextAreaMetrics { style: style::body(400.0), padding: 0.0 });
    col().key("board-panel-comment-block").w_full().gap(6.0)
        .child(area.build(&field).key(format!("board-panel-comment-{id}")).w_full())
        .child(b)
}

fn answer_area(s: &State, id: &str, k: &Kit, t: &Tokens, dark: bool, home: f32) -> Option<El> {
    let d = s.board.panel.detail.as_ref()?;
    if nonempty(d, "error").is_some() { return None; }
    let busy = s.board.panel.busy;
    let kind = d["needs_you"]["kind"].as_str().unwrap_or("");
    let status = d["status"].as_str().unwrap_or("todo");
    let session = d.get("session").filter(|x| !x.is_null());
    let session_busy = session.and_then(|x| x["busy"].as_bool()).unwrap_or(false);
    let session_id = session.and_then(|x| x["id"].as_str()).filter(|x| !x.is_empty())
        .or_else(|| d["sessions"].as_array().and_then(|a| a.last()).and_then(|x| x["id"].as_str()).filter(|x| !x.is_empty()))
        .unwrap_or("").to_owned();

    let mut stack = col().w_full().gap(8.0);
    let mut has = false;
    let idc = id.to_owned();
    let padded = |e: El| row().w_full().pl(EDGE).pr(RIGHT).child(e);
    let full_button = |key: &str, label: &str, primary: bool, t: &Tokens| {
        style::button(key, label, if primary { Kind::Filled } else { Kind::Outlined }, t, t.canvas).w_full()
    };
    if kind == "session" {
        if !session_id.is_empty() {
            let sid = session_id.clone();
            stack = stack.child(padded(disabled(full_button("board-panel-open-session", "Open session", true, t), busy)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    let sid = sid.clone();
                    phone::push(s, tx, move |s, _| { phone::open(s, sid.clone()); s.phone.from_ticket = true; });
                })));
            has = true;
        }
    } else if kind == "review" {
        stack = stack.child(draft_area(s, id, k, dark, "What should change?", "Send back"));
        let a = idc.clone();
        let sb = idc.clone();
        stack = stack.child(row().w_full().pl(EDGE).pr(RIGHT).gap(10.0)
            .child(disabled(style::button("board-panel-send-back", "Send back", Kind::Outlined, t, t.canvas).grow(1.0).flex_basis(0.0), busy)
                .on_press(move |s: &mut State, _: &mut Tx| board_panel::send_back(s, &sb)))
            .child(disabled(style::button("board-panel-accept", "Accept", Kind::Filled, t, t.canvas).grow(1.0).flex_basis(0.0), busy)
                .on_press(move |s: &mut State, _: &mut Tx| board_panel::accept(s, &a))));
        has = true;
    } else if kind == "decision" || kind == "blocked" {
        let chosen = s.board.panel.chosen.get(id).copied().flatten();
        let placeholder = if kind == "blocked" { "Write an answer" } else { "Add a note" };
        stack = stack.child(draft_area(s, id, k, dark, placeholder, "Answer"));
        let send = idc.clone();
        let draft_empty = s.board.panel.drafts.get(id).map(|d| d.text.trim().is_empty()).unwrap_or(true);
        stack = stack.child(padded(disabled(full_button("board-panel-send-answer", "Send answer", true, t),
            busy || (chosen.is_none() && draft_empty))
            .on_press(move |s: &mut State, _: &mut Tx| board_panel::send_answer(s, &send))));
        has = true;
    } else if status == "todo" {
        stack = stack.child(draft_area(s, id, k, dark, "Add a message", "Message"));
        let (label, directory) = board_panel::start_target(s, d);
        let start = idc.clone();
        stack = stack.child(padded(disabled(full_button("board-panel-start", &label, true, t), busy)
            .on_press(move |s: &mut State, _: &mut Tx| board_panel::send_start(s, &start, directory.clone()))));
        has = true;
    } else if status == "in_progress" {
        if session_busy {
            if !session_id.is_empty() {
                let sid = session_id.clone();
                stack = stack.child(padded(disabled(full_button("board-panel-open-session", "Open session", true, t), busy)
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        let sid = sid.clone();
                        phone::push(s, tx, move |s, _| { phone::open(s, sid.clone()); s.phone.from_ticket = true; });
                    })));
                has = true;
            }
        } else {
            stack = stack.child(draft_area(s, id, k, dark, "Add a message", "Message"));
            let cont = idc.clone();
            stack = stack.child(padded(disabled(full_button("board-panel-continue", "Continue", true, t), busy)
                .on_press(move |s: &mut State, _: &mut Tx| board_panel::send_start(s, &cont, None))));
            has = true;
        }
    }
    if !has && !s.board.panel.changed && s.board.panel.action_error.is_none() { return None; }
    let mut dock = col().key("board-dock").w_full();
    if let Some(line) = crate::phone_ui::failure_line(s, t) { dock = dock.child(line); }
    let inner = col().key("board-answer").w_full().pl(0.0).pr(0.0).pt(10.0).pb(8.0 + home).gap(8.0)
        .fill(t.canvas).border_sides([1.0, 0.0, 0.0, 0.0], t.border);
    let inner = if has { inner.child(col().w_full().px(0.0).gap(8.0).child(stack)) } else { inner };
    Some(dock.child(inner.paint_order(1)
        .on_drawn_layout_tx(|s: &mut State, r: [f32; 4], tx: &mut Tx| { s.phone.sheet.composer_top.set(r[1]); tx.live_only(); })))
}

// ----------------------------------------------------------------------------------------- sheets

fn sheet_card(key: &'static str, d: &Tokens) -> El {
    col().key(key).w_full().corners([SHEET, SHEET, 0.0, 0.0]).fill(style::raised(d)).border_sides([1.0, 0.0, 0.0, 0.0], d.border_strong)
}

fn sheet_row(key: String, label: String, words: &str, on: bool, t: &Tokens, action: impl Fn(&mut State) + 'static) -> El {
    row().key(key).w_full().min_h(48.0).pl(EDGE).pr(RIGHT).gap(10.0).center_y().role("button").label(label)
        .press_fill(style::pressed(t, style::raised(t)))
        .child(text(words.to_owned()).font(style::list(if on { 700.0 } else { 400.0 })).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
        .child(text(if on { "✓" } else { " " }).font(style::list(500.0)).color(t.secondary))
        .on_press(move |s: &mut State| action(s))
}

/// The ticket page's menu, Delete confirmation, picture viewer and the New ticket sheet.
pub fn overlays(s: &State, k: &Kit, t: &Tokens, dark: bool, bottom: f32, h: f32, layer: &mut Vec<El>) {
    if matches!(phone::route(s), phone::Route::Ticket(_)) {
        ticket_menu(s, t, dark, bottom, layer);
    }
    ticket_new_sheet(s, k, t, dark, bottom, h, layer);
    project_chooser(s, t, dark, bottom, layer);
    image_viewer(s, k, t, layer);
}

fn ticket_menu(s: &State, t: &Tokens, dark: bool, bottom: f32, layer: &mut Vec<El>) {
    let id = s.board.panel.id.clone().unwrap_or_default();
    let status = s.board.panel.detail.as_ref().and_then(|d| d["status"].as_str()).unwrap_or("todo");
    if s.board.panel.menu_open {
        let mut list = col().w_full();
        if status != "todo" {
            let idc = id.clone();
            list = list.child(sheet_row("board-panel-move-todo".into(), "Move to To do".into(), "Move to To do", false, t, move |s| {
                s.board.panel.menu_open = false;
                board_panel::move_status(s, &idc, "todo");
            }));
        }
        if status != "done" {
            let idc = id.clone();
            list = list.child(sheet_row("board-panel-move-done".into(), "Move to Done".into(), "Move to Done", false, t, move |s| {
                s.board.panel.menu_open = false;
                board_panel::move_status(s, &idc, "done");
            }));
        }
        list = list.child(sheet_row("board-panel-delete".into(), "Delete…".into(), "Delete…", false, t, |s| {
            s.board.panel.menu_open = false;
            s.board.panel.delete_confirm = true;
            s.model.bump();
        }));
        let card = sheet_card("ticket-menu", t).pb(crate::row_menu::sheet_bottom(bottom))
            .child(parts::grabber(t))
            .child(text(format!("Ticket {id}")).font(style::note(500.0)).color(t.muted).pl(EDGE).pr(RIGHT).py(6.0))
            .child(list);
        layer.push(crate::phone_sheet::modal(s, "ticket-menu-layer", dark, card, |s| {
            s.board.panel.menu_open = false;
            s.model.bump();
        }));
    }
    if s.board.panel.delete_confirm {
        let idc = id.clone();
        let busy = s.board.panel.busy;
        let card = sheet_card("ticket-delete-confirm", t).pb(crate::row_menu::sheet_bottom(bottom))
            .child(parts::grabber(t))
            .child(col().w_full().pl(EDGE).pr(RIGHT).pt(8.0).pb(12.0).gap(8.0)
                .child(text("Delete this ticket?").font(style::heading()).color(t.text))
                .child(text("Its sessions and worktrees stay.").font(style::meta(400.0)).color(t.secondary).wrap())
                .child(row().w_full().gap(8.0)
                    .child(style::button("board-panel-delete-cancel", "Cancel", Kind::Outlined, t, style::raised(t)).grow(1.0).flex_basis(0.0)
                        .on_press(|s: &mut State| { s.board.panel.delete_confirm = false; s.model.bump(); }))
                    .child(disabled(style::button("board-panel-delete-confirm-button", "Delete", Kind::Filled, t, style::raised(t)).grow(1.0).flex_basis(0.0), busy)
                        .label("Delete this ticket")
                        .on_press(move |s: &mut State, _: &mut Tx| board_panel::delete(s, &idc)))));
        layer.push(crate::phone_sheet::modal(s, "ticket-delete-layer", dark, card, |s| {
            s.board.panel.delete_confirm = false;
            s.model.bump();
        }));
    }
}

fn ticket_new_sheet(s: &State, k: &Kit, t: &Tokens, dark: bool, bottom: f32, h: f32, layer: &mut Vec<El>) {
    if !s.ticket_new.open { return; }
    let busy = s.ticket_new.busy;
    let fallback = ticket_new::goal_title(s);
    let placeholder = if !s.ticket_new.title.text.trim().is_empty() { String::new() }
        else if fallback.is_empty() { "Title".to_owned() } else { fallback };
    let title_input = rune::text_input(&s.ticket_new.title, style::heading()).label("Title")
        .color(t.text).caret_color(t.text).placeholder(placeholder, t.muted).max_len(120)
        .on_edit(|s: &mut State| &mut s.ticket_new.title)
        .on_key_preview(|s: &mut State, ev: &rune::KeyEvent, _| ticket_new::key(s, ev))
        .key("ticket-new-title").w_full().h(TARGET);
    let mut field_kit = composer_kit(dark).clone();
    field_kit.metrics.text_area = Some(rune_kit::TextAreaMetrics { style: style::body(400.0), padding: 0.0 });
    let goal_display = crate::compose::ticket_goal_display(s);
    let goal_placeholder = if crate::compose::ticket_goal_listening(s) { "Listening…" } else { "What should be done?" };
    let goal = TextArea::new(&goal_display).plain().label("What should be done?")
        .placeholder(goal_placeholder)
        .auto_grow(4, 8).return_inserts_newline(true)
        .on_edit(|s: &mut State| &mut s.ticket_new.goal)
        .on_key_preview(|s: &mut State, ev: &rune::KeyEvent, _| ticket_new::key(s, ev))
        .build(&field_kit).key("ticket-new-goal").w_full();
    let project = s.ticket_new.project.as_ref()
        .and_then(|id| s.model.projects.get(id)).map(|p| p.name.clone()).unwrap_or_else(|| "No project".into());
    let project_chip = disabled(crate::phone_ui::chip("ticket-new-project", &format!("Project: {project}. Choose project"), None, project, true, t), busy)
        .on_press(|s: &mut State| { s.phone.ticket_project_menu = true; s.model.bump(); });
    let mut body = col().w_full().gap(4.0)
        .child(col().w_full().pl(EDGE).pr(RIGHT).child(title_input))
        .child(col().w_full().pl(EDGE).pr(RIGHT).child(goal));
    if s.ticket_new.project.is_some() {
        let on = s.ticket_new.worktree;
        let boxed = if on {
            el().size(20.0, 20.0).radius(3.0).fill(t.text).center().child(text("✓").font(style::small(700.0)).color(t.canvas))
        } else {
            el().size(20.0, 20.0).radius(3.0).border(1.5, t.border_strong)
        };
        body = body.child(disabled(row().key("ticket-new-worktree").w_full().min_h(TARGET).pl(EDGE).pr(RIGHT).gap(10.0).center_y()
            .role("checkbox").label("Work in a new worktree").checked(on), busy).press_fill(t.hover)
            .child(boxed)
            .child(text("Work in a new worktree").font(style::list(400.0)).color(t.text))
            .on_press(|s: &mut State| { if !s.ticket_new.busy { s.ticket_new.worktree = !s.ticket_new.worktree; s.model.bump(); } }));
    }
    if let Some(err) = &s.ticket_new.error {
        body = body.child(text(err.clone()).font(style::meta(500.0)).color(t.error).wrap().pl(EDGE).pr(RIGHT).key("ticket-new-error"));
    }
    let enabled = ticket_new::can_create(s);
    let has_project = s.ticket_new.project.is_some();
    // Both answers are one size, side by side.
    let answer = |key: &str, label: &str, main: bool, start: bool| disabled(style::button(key, label, if main { Kind::Filled } else { Kind::Outlined }, t, style::raised(t))
        .grow(1.0).flex_basis(0.0), !enabled)
        .on_press(move |s: &mut State, _: &mut Tx| ticket_new::submit(s, start));
    let buttons = row().key("ticket-new-buttons").w_full().pl(EDGE).pr(RIGHT).pt(8.0).pb(4.0).gap(10.0)
        .child(crate::ui::dictation_mic_button(s, t, k, "ticket-new-mic", "Dictate the ticket", TARGET, 20.0, busy))
        .child(answer("ticket-new-create", "Create", !has_project, false))
        .children(has_project.then(|| answer("ticket-new-create-start", "Create and start", true, true)));
    let form = col().w_full().max_h((h * 0.78).clamp(240.0, 620.0)).scroll(ScrollSpec::default()).child(body).child(buttons);
    let card = sheet_card("ticket-new-sheet", t).pb(crate::row_menu::sheet_bottom(bottom))
        .child(parts::grabber(t))
        .child(row().w_full().pl(EDGE).pr(RIGHT).pt(4.0).pb(4.0).gap(12.0).center_y()
            .child(text("New ticket").font(style::ask()).color(t.text).grow(1.0)).child(project_chip))
        .child(form);
    layer.push(crate::phone_sheet::modal(s, "ticket-new-layer", dark, card, |s| {
        s.phone.ticket_project_menu = false;
        ticket_new::close(s);
    }));
}

fn project_chooser(s: &State, t: &Tokens, dark: bool, bottom: f32, layer: &mut Vec<El>) {
    if !s.phone.ticket_project_menu || !s.ticket_new.open { return; }
    let busy = s.ticket_new.busy;
    let current = s.ticket_new.project.clone();
    let mut list = col().w_full();
    list = list.child(sheet_row("ticket-new-project-none".into(), "No project".into(), "No project", current.is_none(), t, |s| {
        if s.ticket_new.busy { return; }
        s.ticket_new.project = None;
        s.ticket_new.worktree = false;
        s.ticket_new.error = None;
        s.phone.ticket_project_menu = false;
        s.model.bump();
    }));
    for p in s.model.ordered_projects() {
        let id = p.id.clone();
        let on = current.as_deref() == Some(id.as_str());
        list = list.child(sheet_row(format!("ticket-new-project-{id}"), format!("Use project {}", p.name), &p.name, on, t, move |s| {
            if s.ticket_new.busy { return; }
            s.ticket_new.project = Some(id.clone());
            s.ticket_new.error = None;
            s.phone.ticket_project_menu = false;
            s.model.bump();
        }));
    }
    let _ = busy;
    let card = sheet_card("ticket-project-menu", t).pb(crate::row_menu::sheet_bottom(bottom))
        .child(parts::grabber(t))
        .child(text("Project").font(style::note(500.0)).color(t.muted).pl(EDGE).pr(RIGHT).py(6.0))
        .child(col().w_full().max_h(48.0 * 8.5).scroll(ScrollSpec::default())
            .on_scroll_offset_state(|s, pos, tx| crate::phone_sheet::list_scrolled(s, pos.offset[1], tx))
            .child(list));
    layer.push(crate::phone_sheet::modal(s, "ticket-project-layer", dark, card, |s| {
        if !s.ticket_new.busy { s.phone.ticket_project_menu = false; s.model.bump(); }
    }));
}

fn image_viewer(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some((tid, name)) = &s.board.panel.preview else { return; };
    let mut image = el().size(300.0, 300.0);
    if let Some(pixels) = s.board.panel.images.get(&(tid.clone(), name.clone())) {
        image = image.pixels_fit(pixels.pixels(), rune::SurfaceFit::Fit);
    }
    let footer = crate::dialog_footer::bar(t, Some("esc close"), vec![
        crate::dialog_footer::button("Close", ButtonVariant::Ghost)
            .on_press(|s: &mut State| s.board.panel.preview = None)
            .build(k).key("image-preview-close"),
    ]);
    Dialog::new("image-preview", name.clone()).open(true).width(340.0).fit()
        .on_close(|s: &mut State| s.board.panel.preview = None)
        .child(col().w_full().items_center().padding(8.0).radius(4.0).fill(t.card).child(image))
        .footer(footer)
        .build(k, layer);
}


#[cfg(test)]
#[path = "phone_board_tests.rs"]
mod phone_board_tests;
