//! The Scheduled messages dialog (`scheduled.open`, `/scheduled`): every pending scheduled send of
//! every project, plus the failed ones until they are dismissed. It shares the list code (fetch,
//! sort, rows, actions and live upserts) with the Schedule modal in `schedule.rs`.
//!
//! The session sidebar's Scheduled group is the same data for the current project only (pending
//! sends, never failed ones); its rows open this dialog, or send now / cancel from their own menu.

use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{Dialog, Kit, ScrollBar};
use serde_json::{Value, json};

use crate::app::State;
use crate::icons as ic;
use crate::metrics as m;
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

/// The dialog's data and view state.
#[derive(Default)]
pub struct Scheduled {
    pub open: bool,
    /// Core's list, `None` until the first answer.
    pub list: Option<Vec<Value>>,
    pub error: Option<String>,
    pub selected: usize,
    /// The send awaiting a cancel confirmation: id and one-line summary.
    pub confirm: Option<(String, String)>,
    /// Incremented per list read so a stale answer does not overwrite a newer one.
    seq: u64,
}

impl Scheduled {
    pub fn entries(&self) -> &[Value] { self.list.as_deref().unwrap_or(&[]) }
    fn clamp(&mut self) { self.selected = self.selected.min(self.entries().len().saturating_sub(1)); }
}

/// The session sidebar's Scheduled group: the current project's pending sends, with the row menu
/// and its cancel confirmation.
#[derive(Default)]
pub struct Sidebar {
    /// The project the list was loaded for; `None` until the sidebar first knows one.
    pub project: Option<String>,
    /// Pending sends of `project`, sorted by delivery time.
    pub list: Vec<Value>,
    /// The row menu while it is open: the send and the pointer in window points.
    pub menu: Option<Menu>,
    /// The send awaiting a cancel confirmation: id and one-line summary.
    pub confirm: Option<(String, String)>,
    /// Incremented per list read so a stale answer does not overwrite a newer one.
    seq: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    pub id: String,
    /// The pointer in window points.
    pub at: (f32, f32),
}

// ---- shared list state --------------------------------------------------------------------------------

pub fn deliver_at(v: &Value) -> i64 {
    v["deliver_at"].as_str().and_then(crate::schedule::parse_rfc3339).unwrap_or(i64::MAX)
}

pub fn sort(list: &mut [Value]) { list.sort_by_key(deliver_at); }

pub fn is_failed(r: &Value) -> bool { r["state"].as_str() == Some("failed") }

fn is_pending(r: &Value) -> bool { r["state"].as_str().is_none_or(|st| st == "pending") }

/// A record the list keeps: pending, or failed until dismissed. Sent, cancelled and dismissed
/// records leave.
pub fn kept(r: &Value) -> bool { r["dismissed"] != true && (is_pending(r) || is_failed(r)) }

/// Apply one record to a list: kept ones are added or replaced, any other state removes it.
pub fn upsert(list: &mut Vec<Value>, record: &Value) {
    let Some(id) = record["id"].as_str() else { return };
    list.retain(|r| r["id"].as_str() != Some(id));
    if kept(record) { list.push(record.clone()); }
    sort(list);
}

/// A record's project: the name stored at create time, else this client's name for the project,
/// else its id.
pub fn project_name(s: &State, r: &Value) -> String {
    r["project_name"].as_str().filter(|n| !n.trim().is_empty()).map(str::to_owned)
        .or_else(|| r["project"].as_str().and_then(|p| s.model.projects.get(p)).map(|p| p.name.clone()))
        .or_else(|| r["project"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The first line of a send's text, clipped.
pub fn summary(r: &Value) -> String {
    let first = crate::fmt::first_line(r["text"].as_str().unwrap_or(""));
    crate::fmt::preview(first, 60)
}

/// Apply a record returned by Core or announced on `scheduled_send.updated` to both open lists.
pub fn apply_record(s: &mut State, record: &Value) {
    if let Some(list) = s.schedule.pending.as_mut() { upsert(list, record); }
    if let Some(list) = s.scheduled.list.as_mut() { upsert(list, record); }
    apply_sidebar(s, record);
    apply_rail(s, record);
    s.schedule.clamp_selected();
    s.scheduled.clamp();
    s.model.bump();
}

/// A send is now: `POST /api/scheduled-sends/{id}/send-now`.
pub fn send_now(s: &mut State, id: String) {
    net::send(&s.handle, "POST", format!("/api/scheduled-sends/{}/send-now", crate::panes::encode(&id)), Some(json!({})), move |s: &mut State, r, _| {
        match r {
            Ok(v) => {
                if let Some(record) = v.get("scheduled_send").filter(|r| r.is_object()) { apply_record(s, record); }
                s.notice = Some("Sent now".into());
            }
            Err(e) => s.notice = Some(format!("Could not send now: {e}")),
        }
        s.model.bump();
    });
}

/// `DELETE /api/scheduled-sends/{id}`: cancel a pending send or dismiss a failed one.
pub fn delete(s: &mut State, id: String, done: &'static str, failed: &'static str) {
    net::send(&s.handle, "DELETE", format!("/api/scheduled-sends/{}", crate::panes::encode(&id)), None, move |s: &mut State, r, _| {
        match r {
            Ok(v) => {
                if let Some(record) = v.get("scheduled_send").filter(|r| r.is_object()) {
                    apply_record(s, record);
                } else {
                    for list in [s.schedule.pending.as_mut(), s.scheduled.list.as_mut()].into_iter().flatten() {
                        list.retain(|r| r["id"].as_str() != Some(id.as_str()));
                    }
                    s.scheduled_sidebar.list.retain(|r| r["id"].as_str() != Some(id.as_str()));
                    s.schedule.clamp_selected();
                    s.scheduled.clamp();
                }
                s.notice = Some(done.into());
            }
            Err(e) => s.notice = Some(format!("{failed}: {e}")),
        }
        s.model.bump();
    });
}

/// The send's full text, for Copy on a failed row.
pub fn full_text(r: &Value) -> String { r["text"].as_str().unwrap_or_default().to_owned() }

// ---- sidebar group ------------------------------------------------------------------------------------

/// Whether a record belongs in the sidebar group: pending, and the current project's.
fn sidebar_keeps(s: &State, r: &Value) -> bool {
    is_pending(r) && s.scheduled_sidebar.project == s.project
        && s.project.as_deref().is_some_and(|p| r["project"].as_str() == Some(p))
}

/// `GET /api/scheduled-sends` for the sidebar group, on project open. The group is kept live from
/// `scheduled_send.updated` afterwards; asking again for the project already shown does nothing.
pub fn load_sidebar(s: &mut State) {
    if s.scheduled_sidebar.project == s.project && s.project.is_some() { return; }
    s.scheduled_sidebar.project = s.project.clone();
    s.scheduled_sidebar.list.clear();
    s.scheduled_sidebar.menu = None;
    s.scheduled_sidebar.confirm = None;
    s.scheduled_sidebar.seq = s.scheduled_sidebar.seq.wrapping_add(1);
    let seq = s.scheduled_sidebar.seq;
    let Some(project) = s.project.clone() else { s.model.bump(); return; };
    net::send(&s.handle, "GET", "/api/scheduled-sends", None, move |s: &mut State, r, _| {
        if s.scheduled_sidebar.seq != seq || s.scheduled_sidebar.project.as_deref() != Some(project.as_str()) { return; }
        let Ok(v) = r else { return };
        let mut list = v["scheduled_sends"].as_array().cloned().unwrap_or_default();
        list.retain(|r| is_pending(r) && r["project"].as_str() == Some(project.as_str()));
        sort(&mut list);
        s.scheduled_sidebar.list = list;
        s.model.bump();
    });
    s.model.bump();
}

/// `GET /api/scheduled-sends` for the rail: whether any send is pending or failed, in any project.
pub fn load_rail(s: &mut State) {
    net::send(&s.handle, "GET", "/api/scheduled-sends", None, |s: &mut State, r, _| {
        let Ok(v) = r else { return };
        s.rail_scheduled = v["scheduled_sends"].as_array().into_iter().flatten()
            .filter(|r| kept(r)).filter_map(|r| r["id"].as_str().map(str::to_owned)).collect();
        s.model.bump();
    });
}

fn apply_rail(s: &mut State, record: &Value) {
    let Some(id) = record["id"].as_str() else { return };
    if kept(record) { s.rail_scheduled.insert(id.to_owned()); } else { s.rail_scheduled.remove(id); }
}

/// Apply one record to the sidebar group; returns whether the group changed.
pub fn apply_sidebar(s: &mut State, record: &Value) -> bool {
    let Some(id) = record["id"].as_str() else { return false };
    let keep = sidebar_keeps(s, record);
    let list = &mut s.scheduled_sidebar.list;
    let at = list.iter().position(|r| r["id"].as_str() == Some(id));
    match (at, keep) {
        (Some(i), false) => { list.remove(i); true }
        (None, true) => { list.push(record.clone()); sort(list); true }
        (Some(i), true) if list[i] != *record => { list[i] = record.clone(); sort(list); true }
        _ => false,
    }
}

/// The group: a `Scheduled (N)` heading with the real count, then the pending sends, dimmed, at the
/// top of the session list. At most [`SHOWN`] rows show; `None` when the current project has none.
pub fn sidebar_group(s: &State, t: &Tokens) -> Option<El> {
    let entries = &s.scheduled_sidebar.list;
    if entries.is_empty() { return None; }
    let head = row().key("scheduled-group-head").w_full().min_h(m::HEIGHT_COMPACT).px(m::SPACE_3).py(m::SPACE_1)
        .radius(m::RADIUS_CONTROL).hover_fill(t.hover).role("button").label("Scheduled messages")
        .child(text(format!("Scheduled ({})", entries.len())).font(META).color(t.muted).truncate().key("scheduled-group-count"))
        .on_press(|s: &mut State| open(s));
    let now = crate::fmt::now() as i64;
    let mut group = col().key("scheduled-group").w_full().child(head);
    for r in entries.iter().take(SHOWN) { group = group.child(sidebar_row(s, t, r, now)); }
    Some(group)
}

const SHOWN: usize = 5;

fn sidebar_row(s: &State, t: &Tokens, r: &Value, now: i64) -> El {
    let id = r["id"].as_str().unwrap_or_default();
    let when = crate::schedule::label(deliver_at(r), now, &crate::schedule::utc_offset, s.time_format());
    let line = crate::fmt::first_line(r["text"].as_str().unwrap_or(""));
    let menu_id = id.to_owned();
    row().key(format!("scheduled-{id}")).w_full().min_h(m::HEIGHT_COMPACT).px(m::SPACE_3).py(m::SPACE_1)
        .gap(m::SPACE_2).center_y().radius(m::RADIUS_CONTROL).role("button").label(format!("Scheduled {when}"))
        .hover_fill(t.hover).press_fill(t.active)
        .child(icon(&ic::CLOCK, 13.0).color(t.muted))
        .child(text(when).font(META).color(t.muted).truncate().shrink().min_w(0.0))
        .child(text(line).font(BASE).color(t.muted).truncate().grow(1.0).shrink().min_w(0.0))
        .on_press(|s: &mut State| open(s))
        .on_secondary_press(move |s: &mut State, p: rune::PointerPress, _: &mut Tx| open_menu(s, menu_id.clone(), (p.x, p.y)))
}

fn open_menu(s: &mut State, id: String, at: (f32, f32)) {
    s.scheduled_sidebar.menu = Some(Menu { id, at });
    s.model.bump();
}

/// A pending send awaiting the sidebar menu's Cancel confirmation.
fn ask_sidebar_cancel(s: &mut State, id: String) {
    let line = s.scheduled_sidebar.list.iter().find(|r| r["id"].as_str() == Some(id.as_str())).map(summary).unwrap_or_default();
    s.scheduled_sidebar.confirm = Some((id, line));
    s.scheduled_sidebar.menu = None;
    s.model.bump();
}

fn cancel_sidebar_confirmed(s: &mut State) {
    let Some((id, _)) = s.scheduled_sidebar.confirm.take() else { return };
    delete(s, id, "Scheduled send cancelled", "Could not cancel");
}

const MENU_W: f32 = 180.0;

/// The row menu inside its own action list: Send now, and Cancel (after asking).
pub fn sidebar_menu_view(s: &State, t: &Tokens, window: (f32, f32), layer: &mut Vec<El>) {
    let Some(menu) = &s.scheduled_sidebar.menu else { return };
    if s.scheduled.open { return; }
    let send_id = menu.id.clone();
    let cancel_id = menu.id.clone();
    let item = |label: &'static str, key: &'static str, danger: bool, run: Box<dyn Fn(&mut State)>| {
        el().key(key).w_full().h(m::HEIGHT_ROW).px(m::SPACE_2).center_y().radius(m::RADIUS_CONTROL)
            .role("button").label(label).hover_fill(t.hover)
            .child(text(label).font(BASE).color(if danger { t.error } else { t.text }))
            .on_press(move |s: &mut State| { s.scheduled_sidebar.menu = None; s.model.bump(); run(s); })
    };
    let list = col().key("scheduled-row-menu").w_full().gap(1.0).padding(m::POPOVER_PADDING)
        .radius(m::RADIUS_CARD).fill(t.raised).border(1.0, t.border)
        .child(item("Send now", "scheduled-menu-send", false,
            Box::new(move |s: &mut State| send_now(s, send_id.clone()))))
        .child(item("Cancel", "scheduled-menu-cancel", true,
            Box::new(move |s: &mut State| ask_sidebar_cancel(s, cancel_id.clone()))));
    let height = 2.0 * (m::HEIGHT_ROW + 1.0) + m::POPOVER_PADDING * 2.0;
    let x = menu.at.0.min(window.0 - MENU_W - 8.0).max(8.0);
    let y = menu.at.1.min(window.1 - height - 8.0).max(8.0);
    layer.push(el().key("scheduled-row-menu-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut State| { s.scheduled_sidebar.menu = None; s.model.bump(); })
        .on_secondary_press(|s: &mut State, _, _| { s.scheduled_sidebar.menu = None; s.model.bump(); })
        .child(list.w(MENU_W).absolute(x, y)));
}

/// The sidebar menu's Cancel confirmation.
pub fn sidebar_dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some((_, line)) = &s.scheduled_sidebar.confirm else { return };
    if s.scheduled.open { return; }
    let body = col().w_full().gap(6.0)
        .child(text("Cancel this scheduled send?").font(BASE).color(t.text))
        .child(text(line.clone()).font(BASE).color(t.secondary).wrap());
    let footer = crate::dialog_footer::bar(t, Some("enter cancel send · esc keep"), vec![
        crate::dialog_footer::button("Cancel send", rune_kit::ButtonVariant::Danger)
            .on_press(|s: &mut State| cancel_sidebar_confirmed(s)).build(k)
            .key("scheduled-sidebar-cancel-confirm").tab_always(true),
    ]);
    Dialog::new("scheduled-sidebar-cancel", "Cancel scheduled send").open(true).width(480.0).fit()
        .on_close(|s: &mut State| { s.scheduled_sidebar.confirm = None; s.model.bump(); })
        .child(col().w_full().px(16.0).child(body)).footer(footer).build(k, layer);
}

/// The sidebar menu and confirmation own Escape and Enter; while they are open no other key acts.
fn sidebar_key(s: &mut State, ev: &KeyEvent) -> bool {
    if s.scheduled_sidebar.confirm.is_some() {
        if ev.key == Key::Escape { s.scheduled_sidebar.confirm = None; s.model.bump(); return true; }
        if ev.key == Key::Enter { cancel_sidebar_confirmed(s); return true; }
        return !modified(ev);
    }
    if s.scheduled_sidebar.menu.is_some() {
        if ev.key == Key::Escape { s.scheduled_sidebar.menu = None; s.model.bump(); return true; }
        return !modified(ev);
    }
    false
}

// ---- list rows ----------------------------------------------------------------------------------------

type RowAction = (&'static str, String, Box<dyn Fn(&mut State)>);

fn action_button(name: &'static str, key: String, t: &Tokens, run: impl Fn(&mut State) + 'static) -> El {
    el().key(key).h(22.0).px(8.0).radius(3.0).center().role("button").label(name).hover_fill(t.hover)
        .on_press(move |s: &mut State| run(s)).child(text(name).font(META).color(t.secondary))
}

/// One list row, pending or failed. `prefix` names the keys (`schedule` or `scheduled`).
pub fn row_view(s: &State, t: &Tokens, r: &Value, index: usize, selected: usize, prefix: &'static str) -> El {
    let id = r["id"].as_str().unwrap_or_default().to_owned();
    let failed = is_failed(r);
    let now = crate::fmt::now() as i64;
    let when = crate::schedule::label(deliver_at(r), now, &crate::schedule::utc_offset, s.time_format());
    let choice = [r["agent"].as_str().map(str::to_owned), r["model"].as_str().map(|m| crate::accounts::ref_text(s, m))].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let project = project_name(s, r);
    let mut line = row().key(format!("{prefix}-{id}")).w_full().min_h(30.0).px(10.0).py(3.0).gap(10.0).center_y().radius(3.0)
        .role("button").label(format!("Scheduled {when}"))
        .child(text(when).font(BASE_MED).color(t.text).w(120.0))
        .child(text(project).font(META).color(t.secondary).truncate().max_w(110.0))
        .child(text(if choice.is_empty() { "default".to_owned() } else { choice }).font(META).color(t.muted).truncate().max_w(160.0))
        .child(text(summary(r)).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0));
    if failed { line = line.child(text("failed").font(META).color(t.error)); }
    let actions: Vec<RowAction> = if failed {
        vec![("Dismiss", format!("{prefix}-dismiss-{id}"),
              Box::new({ let id = id.clone(); move |s: &mut State| delete(s, id.clone(), "Scheduled message dismissed", "Could not dismiss") }))]
    } else {
        vec![
            ("Send now", format!("{prefix}-send-{id}"),
             Box::new({ let id = id.clone(); move |s: &mut State| send_now(s, id.clone()) })),
            ("Cancel", format!("{prefix}-cancel-{id}"),
             Box::new({ let id = id.clone(); move |s: &mut State| ask_cancel(s, Some(id.clone()), prefix) })),
        ]
    };
    for (name, key, run) in actions { line = line.child(action_button(name, key, t, move |s: &mut State| run(s))); }
    if failed {
        let copy = full_text(r);
        line = line.child(el().key(format!("{prefix}-copy-{id}")).h(22.0).px(8.0).radius(3.0).center().role("button")
            .label("Copy text").hover_fill(t.hover)
            .on_press(move |_: &mut State, tx: &mut Tx| tx.copy(copy.clone()))
            .child(text("Copy text").font(META).color(t.secondary)));
    }
    let index_press = index;
    line = line.on_press(move |s: &mut State| select(s, index_press, prefix));
    let mut entry = col().w_full().gap(1.0);
    entry = entry.child(if index == selected { line.fill(t.row_selected) } else { line.hover_fill(t.hover) });
    if let Some(error) = r["error"].as_str().filter(|e| !e.is_empty()) {
        entry = entry.child(text(format!("    {error}")).font(META).color(t.error).truncate().key(format!("{prefix}-error-{id}")));
    }
    entry
}

fn list<'a>(s: &'a State, prefix: &str) -> &'a [Value] {
    if prefix == "schedule" { s.schedule.entries() } else { s.scheduled.entries() }
}

fn select(s: &mut State, index: usize, prefix: &str) {
    let n = list(s, prefix).len();
    if n == 0 { return; }
    let index = index.min(n - 1);
    if prefix == "schedule" { s.schedule.selected = index; } else { s.scheduled.selected = index; }
    s.model.bump();
}

/// A pending send awaiting the Cancel confirmation.
pub fn ask_cancel(s: &mut State, id: Option<String>, prefix: &str) {
    let id = id.or_else(|| {
        if prefix == "schedule" { s.schedule.entries().get(s.schedule.selected) } else { s.scheduled.entries().get(s.scheduled.selected) }
            .and_then(|r| r["id"].as_str()).map(str::to_owned)
    });
    let Some(id) = id else { return };
    let line = list(s, prefix).iter().find(|r| r["id"].as_str() == Some(id.as_str())).map(summary).unwrap_or_default();
    if prefix == "schedule" { s.schedule.confirm = Some((id, line)); } else { s.scheduled.confirm = Some((id, line)); }
    s.model.bump();
}

/// The Cancel confirmation's Enter.
pub fn cancel_confirmed(s: &mut State, prefix: &str) {
    let confirm = if prefix == "schedule" { s.schedule.confirm.take() } else { s.scheduled.confirm.take() };
    let Some((id, _)) = confirm else { return };
    let (done, failed) = if prefix == "schedule" { ("Scheduled send cancelled", "Could not cancel") } else { ("Scheduled message cancelled", "Could not cancel") };
    delete(s, id, done, failed);
}

/// The selected record, when it is failed.
fn selected_failed(s: &State) -> Option<&Value> {
    s.scheduled.entries().get(s.scheduled.selected).filter(|r| is_failed(r))
}

/// The selected record, when it is pending.
fn selected_pending(s: &State) -> Option<&Value> {
    s.scheduled.entries().get(s.scheduled.selected).filter(|r| !is_failed(r))
}

/// Copy the selected failed send's text.
fn copy_selected(s: &State, tx: &mut Tx) {
    if let Some(r) = selected_failed(s) { tx.copy(full_text(r)); }
}

/// Dismiss the selected failed send (no confirmation).
fn dismiss_selected(s: &mut State) {
    if let Some(id) = selected_failed(s).and_then(|r| r["id"].as_str()).map(str::to_owned) {
        delete(s, id, "Scheduled message dismissed", "Could not dismiss");
    }
}

// ---- actions ------------------------------------------------------------------------------------------

/// `scheduled.open`: a fresh list from Core.
pub fn open(s: &mut State) {
    s.scheduled = Scheduled { open: true, ..Default::default() };
    s.scheduled_sidebar.menu = None;
    s.scheduled_sidebar.confirm = None;
    s.model.bump();
    load(s);
}

pub fn close(s: &mut State) {
    s.scheduled.open = false;
    s.scheduled.confirm = None;
    s.model.bump();
}

pub fn load(s: &mut State) {
    if !s.scheduled.open { return; }
    s.scheduled.seq = s.scheduled.seq.wrapping_add(1);
    let seq = s.scheduled.seq;
    net::send(&s.handle, "GET", "/api/scheduled-sends", None, move |s: &mut State, r, _| {
        if !s.scheduled.open || s.scheduled.seq != seq { return; }
        match r {
            Ok(v) => {
                let mut list = v["scheduled_sends"].as_array().cloned().unwrap_or_default();
                list.retain(kept);
                sort(&mut list);
                s.scheduled.list = Some(list);
                s.scheduled.error = None;
            }
            Err(e) => s.scheduled.error = Some(e),
        }
        s.scheduled.clamp();
        s.model.bump();
    });
}

/// `scheduled_send.updated`: keep an open list current and notify a newly failed send once.
pub fn event(s: &mut State, e: &Value) {
    if e.get("type").and_then(Value::as_str) != Some("scheduled_send.updated") { return; }
    let record = &e["data"]["scheduled_send"];
    if !record.is_object() { return; }
    if s.scheduled.open { apply_record(s, record); }
    else {
        apply_rail(s, record);
        apply_sidebar(s, record);
        s.model.bump();
    }
    if is_failed(record) && record["dismissed"] != true {
        if let Some(id) = record["id"].as_str() {
            if s.scheduled_failed_notified.insert(id.to_owned()) {
                crate::os_notify::notify_scheduled_failed(s, &project_name(s, record), record["error"].as_str().unwrap_or(""));
            }
        }
    }
}

// ---- keys and view ------------------------------------------------------------------------------------

fn modified(ev: &KeyEvent) -> bool { ev.mods.cmd || ev.mods.ctrl || ev.mods.alt }

pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !s.scheduled.open { return sidebar_key(s, ev); }
    if s.scheduled.confirm.is_some() {
        if ev.key == Key::Escape { s.scheduled.confirm = None; s.model.bump(); return true; }
        if ev.key == Key::Enter { cancel_confirmed(s, "scheduled"); return true; }
        return !modified(ev);
    }
    if modified(ev) { return false; }
    match &ev.key {
        Key::Escape => close(s),
        Key::Up => select(s, s.scheduled.selected.saturating_sub(1), "scheduled"),
        Key::Down => select(s, s.scheduled.selected + 1, "scheduled"),
        Key::Enter => {
            if let Some(id) = selected_pending(s).and_then(|r| r["id"].as_str()).map(str::to_owned) { send_now(s, id); }
        }
        Key::Text(k) if k.eq_ignore_ascii_case("c") => copy_selected(s, tx),
        Key::Text(k) if k.eq_ignore_ascii_case("d") => {
            if selected_failed(s).is_some() { dismiss_selected(s); }
            else if let Some(id) = selected_pending(s).and_then(|r| r["id"].as_str()).map(str::to_owned) {
                ask_cancel(s, Some(id), "scheduled");
            }
        }
        _ => {}
    }
    true
}

pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    if !s.scheduled.open { return; }
    if let Some((_, line)) = &s.scheduled.confirm {
        let body = col().w_full().gap(6.0)
            .child(text("Cancel this scheduled send?").font(BASE).color(t.text))
            .child(text(line.clone()).font(BASE).color(t.secondary).wrap());
        let footer = crate::dialog_footer::bar(t, Some("enter cancel send · esc keep"), vec![
            crate::dialog_footer::button("Cancel send", rune_kit::ButtonVariant::Danger)
                .on_press(|s: &mut State| cancel_confirmed(s, "scheduled")).build(k)
                .key("scheduled-cancel-confirm").tab_always(true),
        ]);
        Dialog::new("scheduled-cancel", "Cancel scheduled send").open(true).width(480.0).fit()
            .on_close(|s: &mut State| { s.scheduled.confirm = None; s.model.bump(); })
            .child(col().w_full().px(16.0).child(body)).footer(footer).build(k, layer);
        return;
    }
    let entries = s.scheduled.entries();
    let mut list = col().key("scheduled-list").w_full().gap(2.0);
    if let Some(e) = &s.scheduled.error {
        list = list.child(text(format!("Could not refresh: {e}")).font(BASE).color(t.warning).py(4.0).key("scheduled-error"));
    }
    if entries.is_empty() {
        let note = if s.scheduled.list.is_none() && s.scheduled.error.is_none() { "Loading…" } else { "No scheduled messages" };
        list = list.child(text(note).font(BASE).color(t.muted).py(6.0).key("scheduled-empty"));
    }
    for (i, r) in entries.iter().enumerate() {
        list = list.child(row_view(s, t, r, i, s.scheduled.selected, "scheduled"));
    }
    let pending = entries.iter().any(|r| !is_failed(r));
    let failed = entries.iter().any(is_failed);
    let mut hints = Vec::new();
    if pending { hints.push("enter send now"); }
    if pending && failed { hints.push("d cancel or dismiss"); }
    else if pending { hints.push("d cancel"); }
    else if failed { hints.push("d dismiss"); }
    if failed { hints.push("c copy"); }
    hints.push("esc close");
    let footer = crate::dialog_footer::bar(t, Some(&hints.join(" · ")), vec![
        text(format!("{} {}", entries.len(), if entries.len() == 1 { "message" } else { "messages" })).font(META).color(t.muted),
    ]);
    Dialog::new("scheduled", "Scheduled messages").open(true).width(760.0).fit().on_close(close)
        .child(col().w_full().px(16.0).max_h(480.0).scroll(ScrollSpec::default()).focusable(true).autofocus()
            .on_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| key(s, ev, tx))
            .child(list).scroll_bar_styled(crate::theme::scroll_style(t)))
        .footer(footer)
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(id: &str, state: &str, at: &str) -> Value {
        json!({"id": id, "state": state, "deliver_at": at, "text": "x", "project": "p1", "error": "boom"})
    }

    #[test]
    fn upsert_keeps_pending_and_failed_until_finished_or_dismissed() {
        let mut list = vec![rec("ss_1", "pending", "2030-01-15T09:00:00Z")];
        upsert(&mut list, &rec("ss_2", "pending", "2030-01-15T08:00:00Z"));
        assert_eq!(list.iter().map(|r| r["id"].as_str().unwrap()).collect::<Vec<_>>(), ["ss_2", "ss_1"]);
        upsert(&mut list, &rec("ss_1", "failed", "2030-01-15T09:00:00Z"));
        assert_eq!(list.len(), 2, "a pending send that failed stays listed");
        assert!(is_failed(&list[1]));
        upsert(&mut list, &rec("ss_2", "sent", "2030-01-15T08:00:00Z"));
        assert_eq!(list.len(), 1);
        let mut dismissed = rec("ss_1", "failed", "2030-01-15T09:00:00Z");
        dismissed["dismissed"] = json!(true);
        upsert(&mut list, &dismissed);
        assert!(list.is_empty());
    }

    #[test]
    fn rows_keep_only_pending_and_failed() {
        assert!(kept(&rec("ss", "pending", "2030-01-15T09:00:00Z")));
        assert!(kept(&rec("ss", "failed", "2030-01-15T09:00:00Z")));
        assert!(!kept(&rec("ss", "sent", "2030-01-15T09:00:00Z")));
        assert!(!kept(&rec("ss", "cancelled", "2030-01-15T09:00:00Z")));
    }
}
