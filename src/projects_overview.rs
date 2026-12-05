//! The projects overview: all projects, their root sessions and their archived sessions.
use std::collections::HashSet;
use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit};
use serde_json::json;
use crate::app::{self, State};
use crate::model::Model;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

#[derive(Default)]
pub struct Overview { pub cursor: usize, pub archived: HashSet<String> }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Group,
    Project(String),
    Empty(String),
    Session { id: String, project: String, archived: bool, last: bool },
    Toggle { project: String, count: usize, expanded: bool },
}
impl Row {
    fn project(&self) -> Option<&str> {
        match self { Row::Group => None, Row::Project(p) | Row::Empty(p) => Some(p), Row::Session { project, .. } | Row::Toggle { project, .. } => Some(project) }
    }
}

pub fn rows(model: &Model, expanded: &HashSet<String>) -> Vec<Row> {
    let mut projects: Vec<_> = model.projects.values().collect();
    projects.sort_by(|a, b| a.position.cmp(&b.position).then(a.created.total_cmp(&b.created)).then(a.id.cmp(&b.id)));
    let mut out = Vec::new();
    for inactive in [false, true] {
        let group: Vec<_> = projects.iter().filter(|p| (p.status == "inactive") == inactive).collect();
        if inactive && !group.is_empty() { out.push(Row::Group); }
        for p in group {
            out.push(Row::Project(p.id.clone()));
            let mut roots: Vec<_> = model.sessions.values().filter(|s| s.project_id == p.id && s.parent_id.is_none()).collect();
            roots.sort_by(|a, b| b.updated.total_cmp(&a.updated).then(a.id.cmp(&b.id)));
            let active: Vec<_> = roots.iter().filter(|s| !s.archived).collect();
            let archived: Vec<_> = roots.iter().filter(|s| s.archived).collect();
            if active.is_empty() { out.push(Row::Empty(p.id.clone())); }
            for (i, s) in active.iter().enumerate() { out.push(Row::Session { id: s.id.clone(), project: p.id.clone(), archived: false, last: i + 1 == active.len() && archived.is_empty() }); }
            if !archived.is_empty() {
                let open = expanded.contains(&p.id);
                out.push(Row::Toggle { project: p.id.clone(), count: archived.len(), expanded: open });
                if open { for (i, s) in archived.iter().enumerate() { out.push(Row::Session { id: s.id.clone(), project: p.id.clone(), archived: true, last: i + 1 == archived.len() }); } }
            }
        }
    }
    out
}

pub fn open(s: &mut State) { s.projects_overview = Some(Overview::default()); }
fn toggle(s: &mut State, project: &str) {
    if let Some(o) = s.projects_overview.as_mut() { if !o.archived.remove(project) { o.archived.insert(project.to_owned()); } }
}
fn activate(s: &mut State, item: Row) {
    match item {
        Row::Project(id) | Row::Empty(id) => { s.projects_overview = None; if s.project.as_deref() != Some(&id) { app::press_project(s, id); } else { s.left_open = true; s.left_tab = app::LeftTab::Sessions; } }
        Row::Session { id, .. } => { s.projects_overview = None; app::open_session(s, id); }
        Row::Toggle { project, .. } => toggle(s, &project),
        Row::Group => {}
    }
}
fn status(s: &mut State, project: &str, value: &str) {
    crate::net::send(&s.handle, "PATCH", format!("/api/project/{project}"), Some(json!({"status": value})), |s: &mut State, r, _: &mut Tx| { if let Err(e) = r { s.notice = Some(e); } });
}
fn key(s: &mut State, ev: &KeyEvent, _: &mut Tx) -> bool {
    let Some(o) = s.projects_overview.as_ref() else { return false };
    let items = rows(&s.model, &o.archived);
    let at = o.cursor.min(items.len().saturating_sub(1));
    let current = items.get(at).cloned();
    let letter = match &ev.key { Key::Text(t) => t.as_str(), _ => "" };
    match &ev.key {
        Key::Escape | Key::Right => { s.projects_overview = None; true }
        Key::Up | Key::Down => { let dir = if ev.key == Key::Up { -1 } else { 1 }; move_cursor(s, &items, at, dir); true }
        Key::Home | Key::End => {
            let target = if ev.key == Key::Home { items.iter().position(|r| *r != Row::Group) } else { items.iter().rposition(|r| *r != Row::Group) };
            if let (Some(o), Some(i)) = (&mut s.projects_overview, target) { o.cursor = i; }
            true
        }
        Key::Enter => { if let Some(item) = current { activate(s, item); } true }
        _ => match letter {
            "l" => { s.projects_overview = None; true }
            "j" | "k" => { move_cursor(s, &items, at, if letter == "j" { 1 } else { -1 }); true }
            " " => { if let Some(item) = current { activate(s, item); } true }
            "a" => { if let Some(p) = current.as_ref().and_then(Row::project) { toggle(s, p); } true }
            "1" | "2" | "3" | "r" => { if let Some(p) = current.as_ref().and_then(Row::project) { status(s, p, match letter { "2" => "passive", "3" => "inactive", _ => "current" }); } true }
            _ => false,
        }
    }
}
fn move_cursor(s: &mut State, items: &[Row], at: usize, dir: isize) {
    let mut i = at as isize + dir;
    while i >= 0 && (i as usize) < items.len() {
        if items[i as usize] != Row::Group { if let Some(o) = &mut s.projects_overview { o.cursor = i as usize; } break; }
        i += dir;
    }
}

pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(o) = &s.projects_overview else { return };
    let items = rows(&s.model, &o.archived);
    let mut list = col().w_full().gap(2.0);
    for (i, item) in items.iter().enumerate() {
        let label = match item {
            Row::Group => "Inactive".to_owned(),
            Row::Project(id) => { let p = &s.model.projects[id]; let status = match p.status.as_str() { "inactive" => "Inactive · r restore", "passive" => "Passive", _ => "Current" }; format!("{} · {status}", p.name) }
            Row::Empty(_) => "  └ No active sessions".into(),
            Row::Toggle { count, expanded, .. } => format!("  {} {} {count} archived", if *expanded { "├" } else { "└" }, if *expanded { "▾" } else { "▸" }),
            Row::Session { id, archived, last, .. } => { let ses = &s.model.sessions[id]; let state = session_state(&s.model, id, *archived); format!("  {} {} · {state}", if *last { "└" } else { "├" }, if ses.title.is_empty() { id } else { &ses.title }) }
        };
        if *item == Row::Group { list = list.child(text(label).font(BASE_MED).color(t.muted)); continue; }
        let entry = item.clone();
        let color = match item {
            Row::Project(id) if s.model.projects[id].status == "passive" => t.muted,
            Row::Empty(_) | Row::Toggle { .. } => t.muted,
            Row::Session { archived: true, .. } => t.muted,
            _ => t.text,
        };
        let content = if let Row::Session { id, archived, .. } = item {
            let state = session_state(&s.model, id, *archived);
            let title = label.strip_suffix(&format!(" · {state}")).unwrap_or(&label);
            let tone = match state { "failed" => t.error, "running" => t.info, "needs input" => t.violet, "finished" => t.success, _ => t.muted };
            row().min_w(0.0).child(text(title.to_owned()).font(BASE).color(color).truncate().shrink())
                .child(text(format!(" · {state}")).font(BASE).color(tone))
        } else { row().min_w(0.0).child(text(label.clone()).font(BASE).color(color).truncate()) };
        let line = el().key(format!("overview-row-{i}")).w_full().min_h(32.0).px(12.0).center_y().radius(3.0).role("button").label(label.clone())
            .fill(if o.cursor == i { t.row_selected } else { rune::Color::TRANSPARENT }).hover_fill(t.hover)
            .child(content)
            .on_press(move |s: &mut State| activate(s, entry.clone()));
        list = list.child(line);
    }
    if items.is_empty() { list = list.child(text("No projects yet.").font(BASE).color(t.secondary)); }
    let footer = row().w_full().px(16.0).py(10.0).child(text("↑↓ select · a archived · 1/2/3 current/passive/inactive · r restore · enter open · esc back").font(META).color(t.muted));
    Dialog::new("projects-overview", "Projects").open(true).width(800.0).fit().on_close(|s: &mut State| s.projects_overview = None)
        .child(col().key("projects-overview-body").focusable(true).autofocus().on_key(key).w_full().px(16.0)
            .child(col().w_full().max_h(480.0).scroll(ScrollSpec::default()).child(list)))
        .footer(footer).build(k, layer);
}

fn session_state(m: &Model, id: &str, archived: bool) -> &'static str {
    if archived { "archived" } else if m.attention(id) { "needs input" } else if m.failed.contains(id) { "failed" }
    else if m.busy(id) { "running" } else if m.unread.contains(id) { "finished" } else { "idle" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Project, Session};
    #[test]
    fn inactive_projects_are_last_and_archived_roots_are_expandable() {
        let mut m = Model::default();
        m.projects.insert("a".into(), Project { id: "a".into(), name: "Active".into(), status: "current".into(), position: 1, ..Default::default() });
        m.projects.insert("b".into(), Project { id: "b".into(), name: "Hidden".into(), status: "inactive".into(), position: 0, ..Default::default() });
        m.sessions.insert("s".into(), Session { id: "s".into(), project_id: "b".into(), archived: true, ..Default::default() });
        let closed = rows(&m, &HashSet::new());
        assert_eq!(closed, vec![Row::Project("a".into()), Row::Empty("a".into()), Row::Group, Row::Project("b".into()), Row::Empty("b".into()), Row::Toggle { project: "b".into(), count: 1, expanded: false }]);
        let open = rows(&m, &HashSet::from(["b".into()]));
        assert!(matches!(open.last(), Some(Row::Session { id, archived: true, .. }) if id == "s"));
        assert_eq!(m.ordered_projects().len(), 1);
    }

    #[test]
    fn failures_follow_snapshot_errors_and_new_turns() {
        let mut m = Model::default();
        m.apply_snapshot(&serde_json::json!({"sessions":[{"id":"s","status":"failed"}]}));
        assert_eq!(session_state(&m, "s", false), "failed");
        m.apply(&serde_json::json!({"type":"session.status","session_id":"s","data":{"status":"busy"}}));
        assert_eq!(session_state(&m, "s", false), "running");
        m.apply(&serde_json::json!({"type":"session.error","session_id":"s","data":{"kind":"provider"}}));
        assert_eq!(session_state(&m, "s", false), "failed");
        assert_eq!(session_state(&m, "s", true), "archived");
    }
}
