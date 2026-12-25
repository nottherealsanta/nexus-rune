//! "Needs me": Core's attention (docs/api.md) as one list across projects, its header button, and
//! marking a result seen while its session is on screen.

use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use rune_kit::Kit;
use serde_json::{Value, json};

use crate::app::{self, Centre, State};
use crate::model::{Model, NeedState, Session};
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

pub struct NeedsList {
    pub idx: usize,
    /// What had focus when the list opened; Escape gives it back.
    restore: Option<String>,
}

const GROUPS: [(NeedState, &str); 4] = [
    (NeedState::Waiting, "Waiting for you"),
    (NeedState::Failed, "Failed"),
    (NeedState::Finished, "Finished"),
    (NeedState::Review, "Ready for review"),
];

fn row_key(id: &str) -> String { format!("needs-row-{id}") }

pub fn open(s: &mut State, tx: &mut Tx) {
    if s.needs.is_some() { close(s, tx); return; }
    let restore = tx.focused().filter(|k| !k.starts_with("palette")).map(str::to_owned);
    s.notifications_open = false;
    s.needs = Some(NeedsList { idx: 0, restore });
    if let Some((first, _)) = s.model.needs().first() { tx.focus_when_shown(row_key(&first.id), true); }
}

fn close(s: &mut State, tx: &mut Tx) {
    let Some(n) = s.needs.take() else { return };
    tx.focus(n.restore.unwrap_or_else(|| "composer".into()), false);
}

/// Open the session behind a row: for a wait, the session that asks (maybe a sub agent).
fn choose(s: &mut State, id: &str) {
    let Some(need) = s.model.sessions.get(id).and_then(|x| x.need.as_ref()) else { return };
    let target = if need.state == NeedState::Waiting && s.model.sessions.contains_key(&need.session_id) {
        need.session_id.clone()
    } else {
        id.to_owned()
    };
    s.needs = None;
    app::open_session(s, target);
}

/// `POST /api/attention/seen`; Core's `session.attention` events then update every client. `None` marks all.
pub fn mark_seen(s: &mut State, id: Option<&str>) {
    let body = id.map_or_else(|| json!({}), |id| json!({"ids": [id]}));
    net::send(&s.handle, "POST", "/api/attention/seen", Some(body), |s: &mut State, r: Result<Value, String>, _| {
        if let Err(e) = r { s.notice = Some(format!("Mark seen: {e}")); }
    });
}

pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(idx) = s.needs.as_ref().map(|n| n.idx) else { return false };
    let ids: Vec<String> = s.model.needs().iter().map(|(x, _)| x.id.clone()).collect();
    let focused = tx.focused().map(str::to_owned);
    let at = focused.as_deref().and_then(|f| ids.iter().position(|id| row_key(id) == f))
        .unwrap_or(idx).min(ids.len().saturating_sub(1));
    match ev.key {
        Key::Escape => close(s, tx),
        Key::Down | Key::Up => {
            let next = if ev.key == Key::Down { (at + 1).min(ids.len().saturating_sub(1)) } else { at.saturating_sub(1) };
            if let Some(n) = s.needs.as_mut() { n.idx = next; }
            if let Some(id) = ids.get(next) { tx.focus(row_key(id), true); }
        }
        // A focused button presses itself.
        Key::Enter if focused.as_deref().is_some_and(|f| f.starts_with("needs-seen") || f.ends_with("-close")) => return false,
        Key::Enter => if let Some(id) = ids.get(at).cloned() { choose(s, &id); },
        Key::Tab => return false,
        _ => {}
    }
    true
}

fn quiet_button(key: String, label: &str, t: &Tokens) -> El {
    el().key(key).h(26.0).px(10.0).center().radius(3.0).hover_fill(t.hover).role("button").focusable(true).label(label.to_owned())
        .child(text(label.to_owned()).font(META).color(t.secondary))
}

fn need_row(s: &State, m: &Model, x: &Session, selected: bool, t: &Tokens) -> El {
    let Some(need) = &x.need else { return el().key(x.id.clone()) };
    let title = if x.title.is_empty() { "Untitled".to_owned() } else { x.title.clone() };
    let project = m.projects.get(&x.project_id).map(|p| p.name.clone()).unwrap_or_default();
    let detail = [project.as_str(), need.reason.as_str()].iter().filter(|v| !v.is_empty()).copied()
        .collect::<Vec<_>>().join(" · ").replace(['\n', '\r'], " ");
    let age = crate::fmt::rel_time(need.since, s.now);
    let (glyph, color) = match need.state {
        NeedState::Waiting => ("◆", t.accent),
        NeedState::Failed => ("●", t.error),
        NeedState::Finished => ("●", t.info),
        NeedState::Review => ("○", t.muted),
    };
    let id = x.id.clone();
    let open = col().key(row_key(&x.id)).grow(1.0).shrink().min_w(0.0).px(8.0).py(5.0).gap(1.0).radius(3.0)
        .hover_fill(t.hover).role("button").focusable(true).label(format!("{title}, {detail}, {age}"))
        .child(row().w_full().gap(8.0).center_y()
            .child(el().w(12.0).center().child(text(glyph).font(META).color(color)))
            .child(text(title).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
            .child(text(age).font(META).color(t.muted)))
        .child(row().w_full().pl(20.0).child(text(detail).font(META).color(t.muted).truncate().grow(1.0).shrink().min_w(0.0)))
        .on_press(move |s: &mut State| choose(s, &id));
    let mut line = row().key(x.id.clone()).w_full().gap(4.0).center_y().radius(3.0).child(open);
    if selected { line = line.fill(t.raised); }
    if matches!(need.state, NeedState::Failed | NeedState::Finished) {
        let id = x.id.clone();
        line = line.child(quiet_button(format!("needs-seen-{}", x.id), "Mark seen", t)
            .on_press(move |s: &mut State| mark_seen(s, Some(&id))));
    }
    line
}

pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(state) = &s.needs else { return };
    let m = &s.model;
    let needs = m.needs();
    let idx = state.idx.min(needs.len().saturating_sub(1));
    let mut list = col().w_full().gap(2.0);
    if needs.is_empty() {
        list = list.child(text("Nothing needs you").font(BASE).color(t.muted).py(12.0).px(8.0).key("none"));
    }
    if needs.iter().any(|(_, n)| matches!(n.state, NeedState::Failed | NeedState::Finished)) {
        list = list.child(row().key("all").w_full().justify_end()
            .child(quiet_button("needs-seen-all".into(), "Mark all seen", t).on_press(|s: &mut State| mark_seen(s, None))));
    }
    for (group, title) in GROUPS {
        let mut rows = needs.iter().enumerate().filter(|(_, (_, n))| n.state == group).peekable();
        if rows.peek().is_none() { continue; }
        list = list.child(row().key(title).w_full().px(8.0).pt(8.0).pb(2.0)
            .child(text(title).font(BASE_MED).color(t.secondary)));
        for (i, (x, _)) in rows { list = list.child(need_row(s, m, x, i == idx, t)); }
    }
    rune_kit::Dialog::new("needs-me", "Needs me").open(true).width(520.0).fit()
        .on_close(|s: &mut State| s.needs = None)
        .child(col().w_full().px(12.0).pb(12.0).max_h(460.0).scroll(ScrollSpec::default()).child(list))
        .build(k, layer);
}

/// The header button: how many sessions wait, failed or finished (review is not counted).
pub fn header_button(s: &State, t: &Tokens) -> El {
    let n = s.model.needs().iter().filter(|(_, n)| n.state != NeedState::Review).count();
    let label = if n == 0 { "Needs me".to_owned() } else { format!("Needs me, {n}") };
    let mut b = row().key("needs-me").h(28.0).px(8.0).gap(6.0).center_y().radius(3.0).hover_fill(t.hover)
        .role("button").label(label)
        .child(text("Needs me").font(BASE).color(t.secondary))
        .on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "attention.open", tx));
    if n > 0 {
        b = b.child(el().h(18.0).min_w(18.0).px(5.0).center().radius(9.0).fill(t.raised)
            .child(text(n.to_string()).font(META).color(t.accent)));
    }
    b
}

/// The roots on screen right now whose result Core still holds as unseen.
fn unseen_on_screen(s: &State) -> Vec<(String, f64)> {
    let shown: Vec<String> = if s.is_phone() {
        if s.phone.page == crate::phone::Page::Conversation { s.model.selected().map(str::to_owned).into_iter().collect() } else { Vec::new() }
    } else if s.centre == Centre::Session {
        s.layout.groups.iter().filter_map(|g| match g.active_tab() {
            Some(crate::layout::Tab::Session(root)) => Some(root.clone()),
            _ => None,
        }).collect()
    } else {
        Vec::new()
    };
    let mut out: Vec<(String, f64)> = Vec::new();
    for id in shown {
        let root = s.model.root_of(&id);
        if let Some(need) = s.model.sessions.get(root).and_then(|x| x.need.as_ref())
            && matches!(need.state, NeedState::Failed | NeedState::Finished) && !out.iter().any(|(r, _)| r == root)
        {
            out.push((root.to_owned(), need.since));
        }
    }
    out
}

/// What to report as seen now: nothing from a background window or tab, and each result once.
fn due_seen(s: &mut State, focused: bool) -> Vec<String> {
    if !focused { return Vec::new(); }
    let due: Vec<(String, f64)> = unseen_on_screen(s).into_iter()
        .filter(|(id, since)| s.needs_reported.get(id) != Some(since)).collect();
    due.into_iter().map(|(id, since)| { s.needs_reported.insert(id.clone(), since); id }).collect()
}

/// Run on each attention change and once a second, so returning to the window marks what it shows.
pub fn mark_visible_seen(s: &mut State) {
    if !s.model.has_attention { return; }
    for id in due_seen(s, crate::os_notify::focused()) {
        net::send(&s.handle, "POST", format!("/api/session/{id}/seen"), Some(json!({})), |_: &mut State, _, _| {});
    }
}

#[cfg(test)]
#[path = "needs_tests.rs"]
mod tests;
