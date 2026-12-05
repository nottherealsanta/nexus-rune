//! Tabs and groups (docs/layout.md, the manifest's `navigation.layout`): each group has its own tab
//! strip and active tab; one group is focused and owns the composer. Rune keeps one split direction
//! (side by side, or stacked) instead of NSH's nested tree.

use std::collections::HashMap;

use serde_json::Value;

use crate::app::{self, State};
use crate::model::View;
use crate::net;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    Session(String),
    /// A project file, by path relative to the project.
    File(String),
    /// A Git change, by path.
    Diff(String),
    /// A Core terminal (docs/terminals.md), by id.
    Terminal(String),
}

#[derive(Clone, Debug, Default)]
pub struct Group {
    pub id: u32,
    pub tabs: Vec<Tab>,
    pub active: Option<usize>,
}

impl Group {
    pub fn active_tab(&self) -> Option<&Tab> { self.active.and_then(|i| self.tabs.get(i)) }
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub groups: Vec<Group>,
    pub focused: usize,
    /// Groups stack top to bottom instead of side by side.
    pub column: bool,
    next_id: u32,
}

impl Default for Layout {
    fn default() -> Self { Layout { groups: vec![Group { id: 1, ..Group::default() }], focused: 0, column: false, next_id: 2 } }
}

/// What files and diffs the open tabs show, read from Core.
#[derive(Default)]
pub struct Docs {
    pub files: HashMap<String, Result<String, String>>,
    pub diffs: HashMap<String, Result<(String, String), String>>,
}

impl Layout {
    pub fn focused(&self) -> &Group { &self.groups[self.focused.min(self.groups.len() - 1)] }
    fn focused_mut(&mut self) -> &mut Group { let i = self.focused.min(self.groups.len() - 1); &mut self.groups[i] }
    pub fn sessions(&self) -> impl Iterator<Item = &str> {
        self.groups.iter().flat_map(|g| g.tabs.iter()).filter_map(|t| match t { Tab::Session(id) => Some(id.as_str()), _ => None })
    }

    /// Add a group beside the focused one, showing its active tab; false at four groups.
    pub fn split_group(&mut self, column: bool) -> bool {
        if self.groups.len() >= 4 { return false; }
        if self.groups.len() == 1 { self.column = column; }
        let tab = self.focused().active_tab().cloned();
        let id = self.next_id;
        self.next_id += 1;
        let at = self.focused + 1;
        self.groups.insert(at, Group { id, tabs: tab.into_iter().collect(), active: Some(0) });
        if self.groups[at].tabs.is_empty() { self.groups[at].active = None; }
        self.focused = at;
        true
    }

    /// Add an empty group after the focused one (a terminal opens in it); false at four groups.
    pub fn split_empty(&mut self, column: bool) -> bool {
        if !self.split_group(column) { return false; }
        let g = &mut self.groups[self.focused];
        g.tabs.clear();
        g.active = None;
        true
    }

    /// Close the focused group and its tabs; false for the last group.
    pub fn close_focused_group(&mut self) -> bool {
        if self.groups.len() < 2 { return false; }
        self.groups.remove(self.focused);
        self.focused = self.focused.saturating_sub(1).min(self.groups.len() - 1);
        true
    }

    /// Carry the focused tab into the neighbouring group; false when there is no neighbour.
    pub fn move_active(&mut self, delta: isize) -> bool {
        let to = self.focused as isize + delta;
        if to < 0 || to as usize >= self.groups.len() { return false; }
        let to = to as usize;
        let from = self.focused;
        let Some(ti) = self.groups[from].active else { return false };
        let tab = self.groups[from].tabs.remove(ti);
        let g = &mut self.groups[from];
        g.active = if g.tabs.is_empty() { None } else { Some(ti.min(g.tabs.len() - 1)) };
        let dest = &mut self.groups[to];
        let at = dest.tabs.iter().position(|t| *t == tab).unwrap_or_else(|| { dest.tabs.push(tab); dest.tabs.len() - 1 });
        dest.active = Some(at);
        if self.groups[from].tabs.is_empty() { self.groups.remove(from); }
        self.focused = if from < to && self.groups.len() < to + 1 { to - 1 } else { to.min(self.groups.len() - 1) };
        true
    }
}

/// Open a tab in the focused group (or show it where it already is there) and make it active.
pub fn open(s: &mut State, tab: Tab) {
    s.centre = app::Centre::Session;
    let g = s.layout.focused_mut();
    let at = match g.tabs.iter().position(|t| *t == tab) {
        Some(i) => i,
        None => {
            let at = g.active.map_or(g.tabs.len(), |i| i + 1);
            g.tabs.insert(at, tab);
            at
        }
    };
    g.active = Some(at);
    follow(s);
}

/// Focus a group and one of its tabs.
pub fn activate(s: &mut State, group: usize, tab: usize) {
    if group >= s.layout.groups.len() { return; }
    s.layout.focused = group;
    if tab < s.layout.groups[group].tabs.len() { s.layout.groups[group].active = Some(tab); }
    s.centre = app::Centre::Session;
    follow(s);
}

pub fn focus_group(s: &mut State, group: usize) {
    if group >= s.layout.groups.len() || s.layout.focused == group { return; }
    s.layout.focused = group;
    follow(s);
}

/// The focused tab decides what is selected: a session tab selects its session (and loads it); a
/// file or diff tab reads its text. A group without tabs is the new-session view.
fn follow(s: &mut State) {
    match s.layout.focused().active_tab().cloned() {
        Some(Tab::Session(id)) => app::select_session(s, id),
        Some(Tab::File(path)) => { if !s.docs.files.contains_key(&path) { load_file(s, path); } }
        Some(Tab::Diff(path)) => load_diff(s, path),
        Some(Tab::Terminal(_)) => {}
        None => s.model.select(None),
    }
    for id in s.layout.sessions().map(str::to_owned).collect::<Vec<_>>() {
        if s.model.selected() != Some(id.as_str()) && !s.peers.contains_key(&id) { load_peer(s, id); }
    }
    s.peers.retain(|id, _| s.layout.groups.iter().any(|g| g.active_tab() == Some(&Tab::Session(id.clone()))));
    crate::terminal::sync(s);
}

/// Close a tab; an emptied group closes too unless it is the last. A terminal tab ends its terminal (asking
/// first while a command runs), and goes once Core has done it.
pub fn close(s: &mut State, group: usize, tab: usize) {
    if let Some(Tab::Terminal(id)) = s.layout.groups.get(group).and_then(|g| g.tabs.get(tab)).cloned() {
        crate::terminal::request_close(s, &id);
        return;
    }
    close_tab(s, group, tab);
}

fn close_tab(s: &mut State, group: usize, tab: usize) {
    let Some(g) = s.layout.groups.get_mut(group) else { return };
    if tab >= g.tabs.len() { return; }
    g.tabs.remove(tab);
    g.active = if g.tabs.is_empty() { None } else { Some(g.active.unwrap_or(0).min(g.tabs.len() - 1).max(tab.saturating_sub(1)).min(g.tabs.len() - 1)) };
    if g.tabs.is_empty() && s.layout.groups.len() > 1 {
        s.layout.groups.remove(group);
        s.layout.focused = s.layout.focused.min(s.layout.groups.len() - 1);
    }
    follow(s);
}

/// Open a terminal tab; `below` puts it in a new group under the focused one.
pub fn open_terminal(s: &mut State, id: &str, below: bool) {
    if below && s.layout.groups.len() < 4 && !s.layout.focused().tabs.iter().any(|t| matches!(t, Tab::Terminal(_))) {
        s.layout.split_empty(true);
    }
    open(s, Tab::Terminal(id.to_owned()));
}

/// Focus the group that has `tab` and make it active there.
pub fn show_tab(s: &mut State, tab: &Tab) {
    let found = s.layout.groups.iter().enumerate().find_map(|(gi, g)| g.tabs.iter().position(|t| t == tab).map(|ti| (gi, ti)));
    if let Some((gi, ti)) = found { activate(s, gi, ti); }
}

/// A terminal ended: its tabs go, in every group.
pub fn remove_terminal(s: &mut State, id: &str) {
    let tab = Tab::Terminal(id.to_owned());
    while let Some((gi, ti)) = s.layout.groups.iter().enumerate().find_map(|(gi, g)| g.tabs.iter().position(|t| *t == tab).map(|ti| (gi, ti))) {
        close_tab(s, gi, ti);
    }
    s.terms.items.remove(id);
    s.model.bump();
}

/// Close every tab of a session (it was deleted, or its tab's × was pressed in the focused group).
pub fn close_session(s: &mut State, id: &str) {
    let gi = s.layout.focused;
    if let Some(ti) = s.layout.groups.get(gi).and_then(|g| g.tabs.iter().position(|t| *t == Tab::Session(id.to_owned()))) {
        close(s, gi, ti);
    }
}

/// Drop tabs whose session no longer exists.
pub fn prune(s: &mut State) {
    let known = |t: &Tab| match t { Tab::Session(id) => s.model.sessions.contains_key(id), _ => true };
    let mut groups = s.layout.groups.clone();
    for g in &mut groups {
        let active = g.active_tab().cloned();
        g.tabs.retain(known);
        g.active = active.and_then(|a| g.tabs.iter().position(|t| *t == a)).or(if g.tabs.is_empty() { None } else { Some(0) });
    }
    s.layout.groups = groups;
}

/// `layout.split_right` / `layout.split_down`: a new group beside the focused one, showing its tab.
pub fn split(s: &mut State, column: bool) {
    if !s.layout.split_group(column) {
        s.notice = Some("Too many groups for this window".into());
        return;
    }
    follow(s);
}

/// Close the focused group; its tabs go away with it (sessions keep running).
pub fn close_group(s: &mut State) {
    if s.layout.close_focused_group() { follow(s); }
}

/// Move the focused tab to the neighbouring group (`layout.move_*`), or focus that group (`layout.focus_*`).
pub fn neighbour(s: &mut State, delta: isize, carry: bool) {
    let changed = if carry {
        s.layout.move_active(delta)
    } else {
        let to = s.layout.focused as isize + delta;
        let ok = to >= 0 && (to as usize) < s.layout.groups.len();
        if ok { s.layout.focused = to as usize; }
        ok
    };
    if changed { follow(s); }
}

fn load_peer(s: &mut State, id: String) {
    let sid = id.clone();
    s.peers.insert(id.clone(), View { session_id: id.clone(), ..View::default() });
    net::send(&s.handle, "GET", format!("/api/session/{id}/open?limit=120"), None, move |s: &mut State, r, _| {
        let Some(v) = s.peers.get_mut(&id) else { return };
        match r {
            Ok(b) => { s.model.fill_view(v, &b); }
            Err(e) => { v.loaded = true; v.error = Some(e); }
        }
        s.model.bump();
    });
    app::load_diags(s, &sid, true);
}

pub fn load_file(s: &mut State, path: String) {
    let Some(project) = s.project.clone() else { return };
    let mut q = format!("/api/project/{project}/file?path={}", crate::panes::encode(&path));
    if let Some(sid) = s.model.selected() { q.push_str(&format!("&session={sid}")); }
    net::send(&s.handle, "GET", q, None, move |s: &mut State, r, _| {
        s.docs.files.insert(path, r.map(|v| v.get("content").and_then(Value::as_str).unwrap_or_default().to_owned()));
        s.model.bump();
    });
}

pub fn load_diff(s: &mut State, path: String) {
    let Some(project) = s.project.clone() else { return };
    let q = format!("/api/project/{project}/git/diff?path={}", crate::panes::encode(&path));
    net::send(&s.handle, "GET", q, None, move |s: &mut State, r, _| {
        let st = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        s.docs.diffs.insert(path, r.map(|v| (st(&v, "staged"), st(&v, "unstaged"))));
        s.model.bump();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs(n: usize) -> Vec<Tab> { (0..n).map(|i| Tab::Session(format!("s{i}"))).collect() }

    #[test]
    fn split_move_and_close_keep_the_focused_group_in_bounds() {
        let mut l = Layout::default();
        l.groups[0].tabs = tabs(2);
        l.groups[0].active = Some(1);

        assert!(l.split_group(false));
        assert_eq!(l.groups.len(), 2);
        assert_eq!(l.focused, 1);
        assert_eq!(l.groups[1].active_tab(), Some(&Tab::Session("s1".into())));

        // A tab carried left into the group that already shows it leaves one group.
        assert!(l.move_active(-1));
        assert_eq!(l.groups.len(), 1);
        assert_eq!(l.groups[0].tabs, tabs(2));

        assert!(l.split_group(true));
        assert!(l.split_group(false));
        assert_eq!(l.groups.len(), 3);
        // A fourth group is allowed; a fifth is refused.
        assert!(l.split_group(false));
        assert!(!l.split_group(false));

        assert!(l.close_focused_group());
        assert!(l.groups.len() < 4);
        assert!(l.focused < l.groups.len());
    }
}
