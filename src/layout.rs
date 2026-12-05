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

/// A tab being dragged: where it started and what it is (the payload of Rune's in-app drag).
#[derive(Clone, Debug, PartialEq)]
pub struct TabDrag {
    pub group: u32,
    pub tab: Tab,
}

/// Where in a group's body a drop lands: the middle moves the tab in; an edge splits a new group that way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zone { Centre, Left, Right, Top, Bottom }

/// The zone under a point of a body `w` by `h`: the outer quarter of an edge splits, the rest moves in.
pub fn zone_at(x: f32, y: f32, w: f32, h: f32) -> Zone {
    let (fx, fy) = (x / w.max(1.0), y / h.max(1.0));
    if fx < 0.25 { Zone::Left } else if fx > 0.75 { Zone::Right } else if fy < 0.25 { Zone::Top } else if fy > 0.75 { Zone::Bottom } else { Zone::Centre }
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

    fn index_of(&self, id: u32) -> Option<usize> { self.groups.iter().position(|g| g.id == id) }

    /// Take `tab` out of group `id`, dropping the group if that empties it (unless it is the last).
    fn take(&mut self, id: u32, tab: &Tab) -> bool {
        let Some(gi) = self.index_of(id) else { return false };
        let g = &mut self.groups[gi];
        let Some(ti) = g.tabs.iter().position(|t| t == tab) else { return false };
        g.tabs.remove(ti);
        g.active = if g.tabs.is_empty() { None } else { Some(g.active.unwrap_or(0).min(g.tabs.len() - 1).max(ti.saturating_sub(1)).min(g.tabs.len() - 1)) };
        if g.tabs.is_empty() && self.groups.len() > 1 {
            self.groups.remove(gi);
            if self.focused >= gi { self.focused = self.focused.saturating_sub(1); }
        }
        true
    }

    /// Drop a dragged tab on a strip at `index` (a reorder inside its group, a move to another; `copy` leaves it
    /// where it was, except a terminal, which one view serves). The tab becomes active in the target, which is focused.
    pub fn drop_on_strip(&mut self, drag: &TabDrag, to: u32, index: usize, copy: bool) -> bool {
        let Some(ti) = self.index_of(to) else { return false };
        let copy = copy && !matches!(drag.tab, Tab::Terminal(_)) && drag.group != to;
        let mut index = index.min(self.groups[ti].tabs.len());
        // A tab the target already shows is moved within it, not duplicated.
        if let Some(at) = self.groups[ti].tabs.iter().position(|t| *t == drag.tab) {
            let g = &mut self.groups[ti];
            let tab = g.tabs.remove(at);
            if at < index { index -= 1; }
            g.tabs.insert(index.min(g.tabs.len()), tab);
            g.active = Some(index.min(g.tabs.len() - 1));
            self.focused = ti;
            if !copy && drag.group != to { self.take(drag.group, &drag.tab); self.focused = self.index_of(to).unwrap_or(0); }
            return true;
        }
        if !copy && !self.take(drag.group, &drag.tab) { return false; }
        let Some(ti) = self.index_of(to) else { return false };
        let g = &mut self.groups[ti];
        g.tabs.insert(index.min(g.tabs.len()), drag.tab.clone());
        g.active = Some(index.min(g.tabs.len() - 1));
        self.focused = ti;
        true
    }

    /// Drop a dragged tab on a group's body: the middle moves it into the group; an edge splits a new group beside it
    /// when the layout runs that way (one direction, up to four groups), else it moves in.
    pub fn drop_on_body(&mut self, drag: &TabDrag, to: u32, zone: Zone, copy: bool) -> bool {
        let (column, first) = match zone { Zone::Left => (false, true), Zone::Right => (false, false), Zone::Top => (true, true), Zone::Bottom => (true, false), Zone::Centre => (false, false) };
        let can_split = zone != Zone::Centre && self.groups.len() < 4 && (self.groups.len() == 1 || self.column == column)
            && !(self.groups.len() == 1 && self.groups[0].tabs.len() == 1 && drag.group == to && !copy);
        if !can_split {
            let end = self.index_of(to).map_or(0, |i| self.groups[i].tabs.len());
            return self.drop_on_strip(drag, to, end, copy);
        }
        let copy = copy && !matches!(drag.tab, Tab::Terminal(_));
        if !copy && !self.take(drag.group, &drag.tab) { return false; }
        let Some(ti) = self.index_of(to) else { return false };
        if self.groups.len() == 1 { self.column = column; }
        let id = self.next_id;
        self.next_id += 1;
        let at = if first { ti } else { ti + 1 };
        self.groups.insert(at, Group { id, tabs: vec![drag.tab.clone()], active: Some(0) });
        self.focused = at;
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

/// A dragged tab dropped on a strip (`index`) or a body (`zone`); the layout then follows its new focus.
pub fn drop_tab(s: &mut State, drag: &TabDrag, to: u32, at: Result<usize, Zone>, copy: bool) {
    let done = match at {
        Ok(index) => s.layout.drop_on_strip(drag, to, index, copy),
        Err(zone) => s.layout.drop_on_body(drag, to, zone, copy),
    };
    if done { s.centre = app::Centre::Session; follow(s); }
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
    crate::editor::forget_unused(s);
}

/// Close a tab; an emptied group closes too unless it is the last. A terminal tab ends its terminal (asking
/// first while a command runs), and goes once Core has done it.
pub fn close(s: &mut State, group: usize, tab: usize) {
    if let Some(Tab::Terminal(id)) = s.layout.groups.get(group).and_then(|g| g.tabs.get(tab)).cloned() {
        crate::terminal::request_close(s, &id);
        return;
    }
    if let Some(Tab::File(path)) = s.layout.groups.get(group).and_then(|g| g.tabs.get(tab)).cloned() {
        // Another group showing the same file keeps its buffer; the last tab asks first when there is unsaved text.
        let shown_elsewhere = s.layout.groups.iter().enumerate().any(|(gi, g)| g.tabs.iter().enumerate().any(|(ti, t)| *t == Tab::File(path.clone()) && (gi, ti) != (group, tab)));
        if !shown_elsewhere && !crate::editor::may_close(s, &path) { return; }
    }
    close_tab(s, group, tab);
}

/// Close every tab of a file once the user agreed to discard its unsaved text.
pub fn close_file(s: &mut State, path: &str) {
    let tab = Tab::File(path.to_owned());
    while let Some((gi, ti)) = s.layout.groups.iter().enumerate().find_map(|(gi, g)| g.tabs.iter().position(|t| *t == tab).map(|ti| (gi, ti))) {
        close_tab(s, gi, ti);
    }
    s.editor.bufs.remove(path);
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
    let dirty = s.layout.focused().tabs.iter().find_map(|t| match t { Tab::File(p) if s.editor.bufs.get(p).is_some_and(|b| b.dirty()) => Some(p.clone()), _ => None });
    if let Some(p) = dirty { s.notice = Some(format!("“{p}” has unsaved changes: save or close it first.")); return; }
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
        crate::editor::loaded(s, path.clone(), &r);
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

    fn drag(group: u32, tab: &Tab) -> TabDrag { TabDrag { group, tab: tab.clone() } }
    fn names(l: &Layout, g: usize) -> Vec<String> { l.groups[g].tabs.iter().map(|t| match t { Tab::Session(s) => s.clone(), _ => "?".into() }).collect() }

    #[test]
    fn dragging_on_a_strip_reorders_within_and_moves_between_groups() {
        let mut l = Layout::default();
        l.groups[0].tabs = tabs(3);
        l.groups[0].active = Some(0);
        let t0 = Tab::Session("s0".into());
        // s0 dropped at index 3 (the end) of its own strip.
        assert!(l.drop_on_strip(&drag(1, &t0), 1, 3, false));
        assert_eq!(names(&l, 0), ["s1", "s2", "s0"]);
        assert_eq!(l.groups[0].active, Some(2));
        // Into the middle: s0 before s2.
        assert!(l.drop_on_strip(&drag(1, &t0), 1, 1, false));
        assert_eq!(names(&l, 0), ["s1", "s0", "s2"]);

        // Move s2 to a second group's strip; the source keeps the others.
        l.split_group(false);
        let (a, b) = (l.groups[0].id, l.groups[1].id);
        l.groups[1].tabs = vec![Tab::Session("x".into())];
        l.groups[1].active = Some(0);
        let t2 = Tab::Session("s2".into());
        assert!(l.drop_on_strip(&drag(a, &t2), b, 0, false));
        assert_eq!(names(&l, 0), ["s1", "s0"]);
        assert_eq!(names(&l, 1), ["s2", "x"]);
        assert_eq!(l.focused, 1);
        // Alt copies: the source keeps it, and a tab already there is only moved.
        let t1 = Tab::Session("s1".into());
        assert!(l.drop_on_strip(&drag(a, &t1), b, 2, true));
        assert_eq!(names(&l, 0), ["s1", "s0"]);
        assert_eq!(names(&l, 1), ["s2", "x", "s1"]);
    }

    #[test]
    fn a_terminal_is_never_copied_and_an_emptied_group_goes() {
        let mut l = Layout::default();
        let term = Tab::Terminal("t1".into());
        l.groups[0].tabs = vec![term.clone()];
        l.groups[0].active = Some(0);
        l.split_group(false);
        l.groups[1].tabs = vec![Tab::Session("x".into())];
        let (a, b) = (l.groups[0].id, l.groups[1].id);
        assert!(l.drop_on_strip(&drag(a, &term), b, 0, true));
        assert_eq!(l.groups.len(), 1, "the terminal moved (copy refused) and its group closed");
        assert!(l.groups[0].tabs.contains(&term));
    }

    #[test]
    fn body_zones_split_in_the_layouts_direction_and_the_middle_moves_in() {
        assert_eq!(zone_at(10.0, 50.0, 100.0, 100.0), Zone::Left);
        assert_eq!(zone_at(90.0, 50.0, 100.0, 100.0), Zone::Right);
        assert_eq!(zone_at(50.0, 10.0, 100.0, 100.0), Zone::Top);
        assert_eq!(zone_at(50.0, 90.0, 100.0, 100.0), Zone::Bottom);
        assert_eq!(zone_at(50.0, 50.0, 100.0, 100.0), Zone::Centre);

        let mut l = Layout::default();
        l.groups[0].tabs = tabs(2);
        l.groups[0].active = Some(0);
        let a = l.groups[0].id;
        // Dropping s1 on the right edge of its own group splits it off to the right.
        assert!(l.drop_on_body(&drag(a, &Tab::Session("s1".into())), a, Zone::Right, false));
        assert_eq!((names(&l, 0), names(&l, 1)), (vec!["s0".to_owned()], vec!["s1".to_owned()]));
        assert!(!l.column);
        // A top/bottom drop in a side-by-side layout is not a split Rune has: it moves in instead.
        let (g0, g1) = (l.groups[0].id, l.groups[1].id);
        assert!(l.drop_on_body(&drag(g1, &Tab::Session("s1".into())), g0, Zone::Bottom, false));
        assert_eq!(l.groups.len(), 1);
        assert_eq!(names(&l, 0), ["s0", "s1"]);
    }
}
