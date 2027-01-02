//! Tabs and groups (docs/layout.md, the manifest's `navigation.layout`): each group has its own tab
//! strip and active tab; one group is focused and owns the composer. The groups sit in a tree of
//! row and column splits with draggable ratios, as NSH's `layout.ts` does.

use std::collections::HashMap;

use serde_json::Value;

use crate::app::{self, State};
use crate::model::View;
use crate::net;

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize)]
pub struct FileRef {
    /// The project Core serves the file from.
    pub project: String,
    /// The workspace root the path is relative to: the project checkout or a worktree.
    pub root: String,
    /// The path relative to `root`.
    pub path: String,
}

impl FileRef {
    /// The buffer and tab identity: the same relative path in two roots is two files.
    pub fn id(&self) -> String { format!("{}\u{1f}{}\u{1f}{}", self.project, self.root, self.path) }
}

/// Saved layouts from before roots were carried store just `File("path")`; read them as a path whose
/// project and root are filled in when that layout is restored.
impl<'de> serde::Deserialize<'de> for FileRef {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Path(String),
            Full { project: String, root: String, path: String },
        }
        Ok(match Repr::deserialize(d)? {
            Repr::Path(path) => FileRef { project: String::new(), root: String::new(), path },
            Repr::Full { project, root, path } => FileRef { project, root, path },
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Tab {
    Session(String),
    /// A project file: its path plus the project and workspace root it belongs to.
    File(FileRef),
    /// A Git change, by path.
    Diff(String, Option<String>),
    /// A tool-edit or changed-files diff kept in `s.diff.docs`, by id (Rune only).
    DiffDoc(String),
    /// A Core terminal (docs/terminals.md), by id.
    Terminal(String),
    /// An agent browser tab (`GET /api/browser/tabs`), by id: its preview and controls.
    Browser(String),
    /// A checkout's or a file's commit log (Rune only; see `git_history.rs`).
    History(crate::git_history::HistoryTab),
    /// The new-session draft of a project: in memory only, never a Core session id (see `new_draft.rs`).
    NewSession,
    /// The ticket board: one global pinned tab, open or closed by `State.board.open`.
    Board,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Group {
    pub id: u32,
    pub tabs: Vec<Tab>,
    pub active: Option<usize>,
    #[serde(skip)]
    pub tab_views: HashMap<String, String>,
    /// The file/diff tab shown as an italic preview (replaced by the next single click). Not
    /// persisted: a layout restored from an older version, or after a restart, has no preview, so
    /// the tab is pinned.
    #[serde(skip)]
    pub preview: Option<Tab>,
}

impl Group {
    pub fn active_tab(&self) -> Option<&Tab> { self.active.and_then(|i| self.tabs.get(i)) }
    /// Drop a preview flag that no longer names an open tab of this group.
    fn prune_preview(&mut self) {
        if self.preview.as_ref().is_some_and(|p| !self.tabs.contains(p)) { self.preview = None; }
    }
}

/// The layout tree: a leaf group or a row/column split with children and ratios (summing to 1).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum Node {
    Group(u32),
    Split { id: u32, row: bool, children: Vec<Node>, ratios: Vec<f32> },
}

/// A direction for focus and move commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir { Left, Right, Up, Down }

impl Dir {
    fn delta(self) -> (i8, i8) {
        match self { Dir::Left => (-1, 0), Dir::Right => (1, 0), Dir::Up => (0, -1), Dir::Down => (0, 1) }
    }
}

/// A rectangle in layout space, for geometric neighbour and drop calculations.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }

/// The smallest a pane may be, in points (docs/layout.md; NSH's 200 x 120).
pub const MIN_W: f32 = 200.0;
pub const MIN_H: f32 = 120.0;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Layout {
    /// Every group, in tree order (pre-order), so existing tab code can walk them.
    pub groups: Vec<Group>,
    focus: u32,
    root: Node,
    next_id: u32,
    /// The new-session draft this layout holds, saved with its tab (see `new_draft.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_draft: Option<crate::new_draft::SavedDraft>,
}

impl Default for Layout {
    fn default() -> Self { Layout { groups: vec![Group { id: 1, ..Group::default() }], focus: 1, root: Node::Group(1), next_id: 2, new_draft: None } }
}

impl Layout {
    /// Keep exactly one Board tab at index 0 of the first group in reading order while it is open,
    /// and remove every Board tab while it is closed.
    pub fn ensure_board(&mut self, open: bool) {
        let first = groups_of(&self.root).first().copied();
        let count = self.groups.iter().flat_map(|g| &g.tabs).filter(|t| **t == Tab::Board).count();
        let at_first = first.is_some_and(|id| self.group(id).is_some_and(|g| g.tabs.first() == Some(&Tab::Board)));
        if (open && count == 1 && at_first) || (!open && count == 0) {
            return;
        }
        for g in &mut self.groups {
            while let Some(i) = g.tabs.iter().position(|t| *t == Tab::Board) {
                g.tabs.remove(i);
                g.preview = g.preview.take().filter(|p| g.tabs.contains(p));
                if let Some(a) = g.active {
                    g.active = if g.tabs.is_empty() {
                        None
                    } else if i < a {
                        Some(a - 1)
                    } else if i == a {
                        Some(i.min(g.tabs.len() - 1))
                    } else {
                        Some(a.min(g.tabs.len() - 1))
                    };
                }
            }
        }
        if !open {
            return;
        }
        let Some(first) = first else { return };
        let Some(g) = self.group_mut(first) else { return };
        let was_empty = g.tabs.is_empty();
        g.tabs.insert(0, Tab::Board);
        if was_empty && g.active.is_none() {
            g.active = Some(0);
        } else if let Some(a) = g.active {
            g.active = Some(a + 1);
        }
    }

    /// Restore only structurally sound trees. Untrusted storage must not be able to create
    /// dangling groups, duplicate IDs, invalid ratios, or colliding future IDs.
    pub fn from_saved(text: &str) -> Option<Self> {
        let mut l: Self = serde_json::from_str(text).ok()?;
        let mut ids = std::collections::HashSet::new();
        fn valid(n: &Node, ids: &mut std::collections::HashSet<u32>) -> bool {
            match n {
                Node::Group(id) => *id > 0 && ids.insert(*id),
                Node::Split { id, children, ratios, .. } => {
                    *id > 0 && ids.insert(*id) && children.len() >= 2 && children.len() == ratios.len()
                        && ratios.iter().all(|r| r.is_finite() && *r > 0.0)
                        && children.iter().all(|c| valid(c, ids))
                }
            }
        }
        if !valid(&l.root, &mut ids) { return None; }
        let group_ids = groups_of(&l.root);
        if l.groups.len() != group_ids.len() || l.groups.iter().any(|g| !group_ids.contains(&g.id))
            || l.groups.iter().map(|g| g.id).collect::<std::collections::HashSet<_>>().len() != l.groups.len() {
            return None;
        }
        for g in &mut l.groups {
            if g.active.is_some_and(|i| i >= g.tabs.len()) { g.active = if g.tabs.is_empty() { None } else { Some(0) }; }
        }
        l.next_id = l.next_id.max(ids.iter().copied().max()?.checked_add(1)?);
        l.root = normalize(l.root);
        l.refresh();
        Some(l)
    }

    /// Remove unavailable tabs, repair active tabs, and collapse empty split leaves.
    pub fn retain_tabs(&mut self, mut exists: impl FnMut(&Tab) -> bool) {
        for g in &mut self.groups {
            let active = g.active_tab().cloned();
            g.tabs.retain(|t| exists(t));
            g.active = active.and_then(|a| g.tabs.iter().position(|t| *t == a)
                .or_else(|| (!g.tabs.is_empty()).then_some(0)));
        }
        let empty: Vec<_> = self.groups.iter().filter(|g| g.tabs.is_empty()).map(|g| g.id).collect();
        for id in empty { if self.groups.len() > 1 { self.remove_group(id); } }
    }

    pub fn has_draft(&self) -> bool { self.groups.iter().any(|g| g.tabs.contains(&Tab::NewSession)) }

    /// Insert the draft tab after the active tab of the focused group.
    pub fn add_draft(&mut self, active: bool) {
        let g = self.focused_mut();
        let at = g.active.map_or(g.tabs.len(), |i| i + 1);
        g.tabs.insert(at, Tab::NewSession);
        if active { g.active = Some(at); }
    }

    /// The draft tab becomes the session's tab, in place.
    pub fn replace_draft(&mut self, with: Tab) {
        for g in &mut self.groups {
            if let Some(t) = g.tabs.iter_mut().find(|t| **t == Tab::NewSession) { *t = with; return; }
        }
    }

    pub fn root(&self) -> &Node { &self.root }
    pub fn focus_id(&self) -> u32 { self.focus }
    /// The groups in reading order (left to right, then top to bottom), which is the tree order of
    /// a guillotine layout. Group numbers 1..N index this list.
    pub fn reading_order(&self) -> Vec<u32> { groups_of(&self.root) }
    pub fn focused(&self) -> &Group { self.group(self.focus).unwrap_or(&self.groups[0]) }
    pub fn group(&self, id: u32) -> Option<&Group> { self.groups.iter().find(|g| g.id == id) }
    /// The group holding `tab`, if it is open.
    pub fn group_with(&self, tab: &Tab) -> Option<u32> {
        self.groups.iter().find(|g| g.tabs.contains(tab)).map(|g| g.id)
    }
    fn group_mut(&mut self, id: u32) -> Option<&mut Group> { self.groups.iter_mut().find(|g| g.id == id) }
    pub fn is_focused(&self, id: u32) -> bool { self.focus == id }
    pub fn focused_mut(&mut self) -> &mut Group {
        let id = self.focus;
        let i = self.groups.iter().position(|g| g.id == id).unwrap_or(0);
        &mut self.groups[i]
    }
    pub fn sessions(&self) -> impl Iterator<Item = &str> {
        self.groups.iter().flat_map(|g| g.tabs.iter()).filter_map(|t| match t { Tab::Session(id) => Some(id.as_str()), _ => None })
    }

    /// Rebuild `groups` from the tree, drop stale groups and point `focus` at an existing group.
    fn refresh(&mut self) {
        let ids = groups_of(&self.root);
        self.groups.retain(|g| ids.contains(&g.id));
        for id in &ids {
            if !self.groups.iter().any(|g| g.id == *id) { self.groups.push(Group { id: *id, ..Group::default() }); }
        }
        self.groups.sort_by_key(|g| ids.iter().position(|x| *x == g.id).unwrap_or(usize::MAX));
        for g in &mut self.groups { g.prune_preview(); }
        if !self.groups.iter().any(|g| g.id == self.focus) {
            self.focus = self.groups.first().map_or(1, |g| g.id);
        }
    }

    fn new_group(&mut self, tabs: Vec<Tab>, active: Option<usize>) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        let active = if tabs.is_empty() { None } else { Some(active.unwrap_or(0).min(tabs.len() - 1)) };
        self.groups.push(Group { id, tabs, active, ..Group::default() });
        id
    }

    /// Focus a group by id; returns whether the focus changed.
    pub fn focus(&mut self, id: u32) -> bool {
        if self.group(id).is_none() { return false; }
        let changed = self.focus != id;
        self.focus = id;
        changed
    }

    /// The focused group's active tab is cleared (the New session view).
    pub fn clear_active(&mut self) { self.focused_mut().active = None; }

    /// Add a group beside the focused one, showing its active tab. Returns the new group id.
    pub fn split_group(&mut self, column: bool) -> Option<u32> {
        let tab = self.focused().active_tab().cloned();
        let tab = tab.filter(|t| *t != Tab::Board);
        let view = match &tab { Some(Tab::Session(root)) => self.focused().tab_views.get(root).cloned().map(|v| (root.clone(), v)), _ => None };
        let side = if column { Zone::Bottom } else { Zone::Right };
        let id = self.split_with(self.focus, side, tab.into_iter().collect())?;
        if let Some((root, view)) = view { self.group_mut(id)?.tab_views.insert(root, view); }
        Some(id)
    }

    /// Add an empty group beside the focused one (a terminal opens in it).
    pub fn split_empty(&mut self, column: bool) -> Option<u32> {
        let side = if column { Zone::Bottom } else { Zone::Right };
        self.split_with(self.focus, side, Vec::new())
    }

    /// Split `target` on `side`, putting `tabs` in the new group.
    pub fn split_with(&mut self, target: u32, side: Zone, tabs: Vec<Tab>) -> Option<u32> {
        let side = match side { Zone::Left | Zone::Right | Zone::Top | Zone::Bottom => side, Zone::Centre => Zone::Right };
        let path = path_to(&self.root, target)?;
        let id = self.new_group(tabs, Some(0));
        let split_id = self.next_id;
        self.next_id += 1;
        let row = matches!(side, Zone::Left | Zone::Right);
        let before = matches!(side, Zone::Left | Zone::Top);
        let old = node_at(&self.root, &path).cloned()?;
        let fresh = Node::Group(id);
        let children = if before { vec![fresh, old] } else { vec![old, fresh] };
        let next = Node::Split { id: split_id, row, children, ratios: vec![0.5, 0.5] };
        self.root = normalize(replace_at(&self.root, &path, next));
        self.focus = id;
        self.refresh();
        Some(id)
    }

    /// Take `tab` out of group `id`, dropping the group with its last tab (unless it is the last).
    fn take(&mut self, id: u32, tab: &Tab) -> bool {
        let Some(g) = self.group_mut(id) else { return false };
        let Some(ti) = g.tabs.iter().position(|t| t == tab) else { return false };
        g.tabs.remove(ti);
        if let Tab::Session(root) = tab { g.tab_views.remove(root); }
        g.active = group_active(g, ti);
        if g.tabs.is_empty() && self.groups.len() > 1 { self.remove_group(id); } else { self.refresh(); }
        true
    }

    /// Drop a dragged tab on a strip at `index` (`copy` keeps the source, except a terminal).
    pub fn drop_on_strip(&mut self, drag: &TabDrag, to: u32, index: usize, copy: bool) -> bool {
        if drag.tab == Tab::Board { return false; }
        if self.group(to).is_none() { return false; }
        let view = match &drag.tab { Tab::Session(root) => self.group(drag.group).and_then(|g| g.tab_views.get(root)).cloned().map(|v| (root.clone(), v)), _ => None };
        let copy = copy && !matches!(drag.tab, Tab::Terminal(_)) && drag.group != to;
        let mut index = index.min(self.group(to).map_or(0, |g| g.tabs.len()));
        if index == 0 && self.board_group() == Some(to) { index = 1.min(self.group(to).map_or(1, |g| g.tabs.len())); }
        if let Some(at) = self.group(to).and_then(|g| g.tabs.iter().position(|t| *t == drag.tab)) {
            let g = self.group_mut(to).unwrap();
            let tab = g.tabs.remove(at);
            if at < index { index -= 1; }
            let index = index.min(g.tabs.len());
            g.tabs.insert(index, tab);
            g.active = Some(index);
            if !copy && drag.group != to { self.take(drag.group, &drag.tab); }
            if self.group(to).is_some() {
                if drag.group != to {
                    if let Tab::Session(root) = &drag.tab { self.group_mut(to).unwrap().tab_views.remove(root); }
                    if let Some((root, view)) = view { self.group_mut(to).unwrap().tab_views.insert(root, view); }
                }
                self.focus = to;
                self.refresh();
                return true;
            }
            return false;
        }
        if !copy && !self.take(drag.group, &drag.tab) { return false; }
        let Some(g) = self.group_mut(to) else { return false };
        if let Tab::Session(root) = &drag.tab { g.tab_views.remove(root); }
        if let Some((root, view)) = view { g.tab_views.insert(root, view); }
        index = index.min(g.tabs.len());
        g.tabs.insert(index, drag.tab.clone());
        g.active = Some(index);
        self.focus = to;
        self.refresh();
        true
    }

    /// Drop a dragged tab on a group body: the middle moves it in; any edge splits that way.
    pub fn drop_on_body(&mut self, drag: &TabDrag, to: u32, zone: Zone, copy: bool) -> bool {
        if drag.tab == Tab::Board { return false; }
        if matches!(zone, Zone::Left | Zone::Top) && self.board_group() == Some(to) {
            return self.drop_on_strip(drag, to, 1, copy);
        }
        if zone == Zone::Centre {
            let end = self.group(to).map_or(0, |g| g.tabs.len());
            return self.drop_on_strip(drag, to, end, copy);
        }
        let copy = copy && !matches!(drag.tab, Tab::Terminal(_));
        let view = match &drag.tab { Tab::Session(root) => self.group(drag.group).and_then(|g| g.tab_views.get(root)).cloned().map(|v| (root.clone(), v)), _ => None };
        let Some(fresh) = self.split_with(to, zone, vec![drag.tab.clone()]) else { return false };
        if let Some((root, view)) = view { self.group_mut(fresh).unwrap().tab_views.insert(root, view); }
        if !copy { self.take(drag.group, &drag.tab); }
        if self.group(fresh).is_some() {
            self.focus = fresh;
            self.refresh();
            true
        } else {
            false
        }
    }

    fn board_group(&self) -> Option<u32> {
        self.groups.iter().find(|g| g.tabs.contains(&Tab::Board)).map(|g| g.id)
    }

    /// Close the focused group and its tabs; false for the last group.
    pub fn close_focused_group(&mut self) -> bool {
        if self.groups.len() < 2 { return false; }
        self.remove_group(self.focus);
        true
    }

    /// Remove a group, giving its space to the adjacent sibling; focus follows the space.
    fn remove_group(&mut self, id: u32) {
        let Some(path) = path_to(&self.root, id) else { return };
        if path.is_empty() { return; }
        let parent_path = &path[..path.len() - 1];
        let idx = *path.last().unwrap();
        let Some(Node::Split { id: parent_id, row, children, ratios }) = node_at(&self.root, parent_path).cloned() else { return };
        if idx >= children.len() { return; }
        let heir = if idx > 0 {
            children.get(idx - 1).and_then(last_group)
        } else {
            children.get(idx + 1).and_then(first_group)
        };
        let mut kids = children;
        let mut rs = ratios;
        kids.remove(idx);
        if idx < rs.len() { rs.remove(idx); }
        let next = if kids.len() == 1 { kids.remove(0) } else { Node::Split { id: parent_id, row, children: kids, ratios: rs } };
        self.root = normalize(replace_at(&self.root, parent_path, next));
        if self.focus == id { self.focus = heir.unwrap_or_else(|| groups_of(&self.root).first().copied().unwrap_or(1)); }
        self.refresh();
    }

    /// Move the focused group's active tab to its neighbour in `dir`; false when there is none.
    pub fn move_toward(&mut self, dir: Dir) -> bool {
        let Some(to) = self.neighbour(self.focus, dir) else { return false };
        let Some(tab) = self.focused().active_tab().cloned() else { return false };
        let from = self.focus;
        let end = self.group(to).map_or(0, |g| g.tabs.len());
        self.drop_on_strip(&TabDrag { group: from, tab }, to, end, false)
    }

    /// Join the focused group's tabs into its neighbour that way and close the split.
    pub fn join(&mut self, dir: Dir) -> bool {
        let Some(to) = self.neighbour(self.focus, dir) else { return false };
        let from = self.focus;
        let Some(src) = self.group(from).cloned() else { return false };
        let active = src.active_tab().cloned();
        let Some(dst) = self.group_mut(to) else { return false };
        for tab in &src.tabs { if let Tab::Session(root) = tab { dst.tab_views.remove(root); } }
        dst.tab_views.extend(src.tab_views);
        for t in src.tabs { if !dst.tabs.contains(&t) { dst.tabs.push(t); } }
        if let Some(t) = active {
            dst.active = dst.tabs.iter().position(|x| *x == t).or(dst.active);
        }
        self.remove_group(from);
        if self.group(to).is_some() { self.focus = to; self.refresh(); true } else { false }
    }

    /// The nearest group in `dir`, by geometry: touching or past the edge, sharing some of its span.
    pub fn neighbour(&self, id: u32, dir: Dir) -> Option<u32> {
        let all = rects(&self.root, Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 });
        let me = *all.get(&id)?;
        let (dx, dy) = dir.delta();
        let mut best: Option<(u32, f32, f32)> = None;
        for (other, r) in all {
            if other == id { continue; }
            let (gap, shared) = match (dx, dy) {
                (-1, 0) => (me.x - (r.x + r.w), overlap(me.y, me.y + me.h, r.y, r.y + r.h)),
                (1, 0) => (r.x - (me.x + me.w), overlap(me.y, me.y + me.h, r.y, r.y + r.h)),
                (0, -1) => (me.y - (r.y + r.h), overlap(me.x, me.x + me.w, r.x, r.x + r.w)),
                _ => (r.y - (me.y + me.h), overlap(me.x, me.x + me.w, r.x, r.x + r.w)),
            };
            if gap < -0.001 || shared <= 0.001 { continue; }
            if best.is_none_or(|(_, g, s)| gap < g - 0.001 || ((gap - g).abs() <= 0.001 && shared > s)) {
                best = Some((other, gap, shared));
            }
        }
        best.map(|(id, _, _)| id)
    }

    pub fn has_neighbour(&self, dir: Dir) -> bool { self.neighbour(self.focus, dir).is_some() }

    /// A layout change from a divider drag: the ratio between child `index` and the rest of the split.
    pub fn resize_split(&mut self, id: u32, index: usize, ratio: f32) {
        let Some(split) = find_split_mut(&mut self.root, id) else { return };
        let Node::Split { children, ratios, .. } = split else { return };
        if index + 1 >= children.len() || !ratio.is_finite() { return; }
        let pair: f32 = ratios[index..].iter().sum();
        let after: f32 = ratios[index + 1..].iter().sum();
        if pair <= 0.0 { return; }
        let first = (ratio.clamp(0.01, 0.99) * pair).clamp(0.001, pair - 0.001);
        let rest = pair - first;
        ratios[index] = first;
        if after > 0.0 {
            let scale = rest / after;
            for r in &mut ratios[index + 1..] { *r *= scale; }
        }
    }

    /// The rectangle of every group in a `w` by `h` layout space.
    pub fn rects(&self, w: f32, h: f32) -> HashMap<u32, Rect> {
        rects(&self.root, Rect { x: 0.0, y: 0.0, w, h })
    }
}

fn group_active(g: &Group, removed: usize) -> Option<usize> {
    if g.tabs.is_empty() { None } else { Some(g.active.unwrap_or(0).min(removed.saturating_sub(1)).min(g.tabs.len() - 1)) }
}

fn overlap(a0: f32, a1: f32, b0: f32, b1: f32) -> f32 { (a1.min(b1) - a0.max(b0)).max(0.0) }

fn groups_of(node: &Node) -> Vec<u32> {
    match node {
        Node::Group(id) => vec![*id],
        Node::Split { children, .. } => children.iter().flat_map(groups_of).collect(),
    }
}

fn first_group(node: &Node) -> Option<u32> { groups_of(node).first().copied() }
fn last_group(node: &Node) -> Option<u32> { groups_of(node).last().copied() }

fn path_to(node: &Node, id: u32) -> Option<Vec<usize>> {
    match node {
        Node::Group(g) => (*g == id).then(Vec::new),
        Node::Split { children, .. } => {
            for (i, c) in children.iter().enumerate() {
                if let Some(mut p) = path_to(c, id) { p.insert(0, i); return Some(p); }
            }
            None
        }
    }
}

fn node_at<'a>(node: &'a Node, path: &[usize]) -> Option<&'a Node> {
    let Some((&i, rest)) = path.split_first() else { return Some(node) };
    match node { Node::Split { children, .. } => children.get(i).and_then(|c| node_at(c, rest)), Node::Group(_) => None }
}

fn replace_at(node: &Node, path: &[usize], next: Node) -> Node {
    let Some((&i, rest)) = path.split_first() else { return next };
    match node {
        Node::Split { id, row, children, ratios } => {
            let mut kids = children.clone();
            if let Some(c) = kids.get(i) { kids[i] = replace_at(c, rest, next); }
            Node::Split { id: *id, row: *row, children: kids, ratios: ratios.clone() }
        }
        Node::Group(_) => node.clone(),
    }
}

fn find_split_mut<'a>(node: &'a mut Node, id: u32) -> Option<&'a mut Node> {
    match node {
        Node::Split { id: sid, .. } if *sid == id => Some(node),
        Node::Split { children, .. } => children.iter_mut().find_map(|c| find_split_mut(c, id)),
        Node::Group(_) => None,
    }
}

/// Collapse one-child splits, merge a split into a parent of its direction, and repair ratios.
fn normalize(node: Node) -> Node {
    match node {
        Node::Group(_) => node,
        Node::Split { id, row, children, ratios } => {
            let n = children.len();
            let mut kids: Vec<Node> = Vec::new();
            let mut rs: Vec<f32> = Vec::new();
            for (i, c0) in children.into_iter().enumerate() {
                let share = ratios.get(i).copied().unwrap_or(1.0 / n as f32);
                let c = normalize(c0);
                match c {
                    Node::Split { row: r2, children: cc, ratios: rr, .. } if r2 == row => {
                        for (j, g) in cc.into_iter().enumerate() { kids.push(g); rs.push(share * rr.get(j).copied().unwrap_or(0.0)); }
                    }
                    Node::Split { id: cid, row: r2, children: cc, ratios: rr } => {
                        kids.push(Node::Split { id: cid, row: r2, children: cc, ratios: rr });
                        rs.push(share);
                    }
                    g => { kids.push(g); rs.push(share); }
                }
            }
            if kids.len() == 1 { return kids.remove(0); }
            let total: f32 = rs.iter().copied().filter(|r| r.is_finite() && *r > 0.0).sum();
            let ok = total > 0.0 && rs.iter().all(|r| r.is_finite() && *r > 0.0);
            let rs = if ok { rs.into_iter().map(|r| r / total).collect() } else { kids.iter().map(|_| 1.0 / kids.len() as f32).collect() };
            Node::Split { id, row, children: kids, ratios: rs }
        }
    }
}

fn rects(node: &Node, rect: Rect) -> HashMap<u32, Rect> {
    fn walk(node: &Node, rect: Rect, out: &mut HashMap<u32, Rect>) {
        match node {
            Node::Group(id) => { out.insert(*id, rect); }
            Node::Split { row, children, ratios, .. } => {
                let total: f32 = ratios.iter().sum();
                let total = if total > 0.0 { total } else { 1.0 };
                let mut at = 0.0;
                for (i, c) in children.iter().enumerate() {
                    let share = ratios.get(i).copied().unwrap_or(0.0) / total;
                    let r = if *row {
                        Rect { x: rect.x + at * rect.w, y: rect.y, w: share * rect.w, h: rect.h }
                    } else {
                        Rect { x: rect.x, y: rect.y + at * rect.h, w: rect.w, h: share * rect.h }
                    };
                    at += share;
                    walk(c, r, out);
                }
            }
        }
    }
    let mut out = HashMap::new();
    walk(node, rect, &mut out);
    out
}

/// What a node needs along an axis so that every group in it keeps the minimum.
pub fn needed(node: &Node, horizontal: bool) -> f32 {
    match node {
        Node::Group(_) => if horizontal { MIN_W } else { MIN_H },
        Node::Split { row, children, .. } => {
            let parts = children.iter().map(|c| needed(c, horizontal));
            if *row == horizontal { parts.sum() } else { parts.fold(0.0, f32::max) }
        }
    }
}

/// True when a split layout is too small for every group at its minimum: the centre then shows only
/// the focused group and the strip says how many are hidden (NSH's `collapsed`).
pub fn collapsed(layout: &Layout, w: f32, h: f32) -> bool {
    layout.groups.len() > 1 && (w < needed(&layout.root, true) || h < needed(&layout.root, false))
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

/// The zone under a point of a body `w` by `h`: the nearest outer quarter of an edge splits, the rest moves in.
pub fn zone_at(x: f32, y: f32, w: f32, h: f32) -> Zone {
    let (fx, fy) = (x / w.max(1.0), y / h.max(1.0));
    let edges = [(Zone::Left, fx), (Zone::Right, 1.0 - fx), (Zone::Top, fy), (Zone::Bottom, 1.0 - fy)];
    let (zone, d) = edges.into_iter().fold((Zone::Centre, f32::INFINITY), |a, b| if b.1 < a.1 { b } else { a });
    if d < 0.25 { zone } else { Zone::Centre }
}

/// What a file tab shows once Core has answered: text in the editor, an image, or the info card for a file
/// the editor cannot show.
#[derive(Clone)]
pub enum FileDoc {
    Text(String),
    Image(ImageDoc),
    Video(VideoDoc),
    Info(FileInfo),
    Error(String),
}

/// A workspace image: decoded by Rune's `ImageCache`, with the file facts its viewer shows.
#[derive(Clone)]
pub struct ImageDoc {
    pub image: Option<rune::Image>,
    pub mime: Option<String>,
    pub size: Option<u64>,
    pub error: Option<String>,
}

/// An in-app video player over Core's raw file route. Dropping the last handle stops playback.
#[derive(Clone)]
pub struct VideoDoc {
    pub player: rune::Player,
    pub info: FileInfo,
    pub muted: bool,
    /// The last state and poll tick the controls were drawn for, so `poll` wakes the view while it changes.
    pub last_state: rune::PlayerState,
    pub last_tick: f64,
}

/// Why Core's text route answered 415: the MIME type, byte size and whether it is binary or over the limit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileInfo {
    pub mime: Option<String>,
    pub size: Option<u64>,
    pub reason: String,
}

/// What files and diffs the open tabs show, read from Core.
#[derive(Default)]
pub struct Docs {
    pub files: HashMap<String, FileDoc>,
    pub diffs: HashMap<String, Result<crate::diff::DiffDoc, String>>,
}

/// Open a tab in the focused group (or show it where it already is there) and make it active.
/// Switch to the project layout a session belongs to (a no-op when it is already shown).
pub fn switch_to_session_project(s: &mut State, id: &str) {
    if let Some(session) = s.model.sessions.get(id) {
        if session.kind == "manager" || session.kind == "chat" {
            crate::layout_store::switch_general(s);
        } else {
            let project = session.project_id.clone();
            let directory = if session.directory.is_empty() { s.model.projects.get(&project).map(|p| p.path.clone()).unwrap_or_default() } else { session.directory.clone() };
            crate::layout_store::switch(s, &project, &directory);
        }
    }
}

pub fn open(s: &mut State, tab: Tab) { open_tab(s, tab, false); }

/// A single click on a file or Git row opens a preview tab (italic; the next single click in the
/// same group replaces it). Editing, saving, or double-clicking pins it instead (`open`).
pub fn open_preview(s: &mut State, tab: Tab) { open_tab(s, tab, true); }

fn open_tab(s: &mut State, tab: Tab, preview: bool) {
    if let Tab::Session(id) = &tab { switch_to_session_project(s, id); }
    s.centre = app::Centre::Session;
    let gid = s.layout.focus_id();
    let preview = preview && crate::editor::tabs::preview_eligible(&tab);
    let existing = s.layout.group(gid).and_then(|g| g.tabs.iter().position(|t| *t == tab));
    let preview_at = s.layout.group(gid).and_then(|g| g.preview.as_ref().and_then(|p| g.tabs.iter().position(|t| t == p)));
    let replaceable = preview_at.filter(|&i| {
        s.layout.group(gid).and_then(|g| g.tabs.get(i)).is_some_and(|t| !crate::editor::tabs::slot_dirty(s, t))
    });
    let g = s.layout.focused_mut();
    let at = match existing {
        Some(i) => {
            // Opening a preview tab pinned (double-click or a timeline link) pins it.
            if !preview && g.preview.as_ref() == Some(&tab) { g.preview = None; }
            if preview { g.preview = Some(tab.clone()); }
            g.active = Some(i);
            i
        }
        None => {
            if preview && let Some(i) = replaceable {
                if let Tab::Session(root) = &g.tabs[i] { g.tab_views.remove(root); }
                g.tabs[i] = tab.clone();
                g.active = Some(i);
                g.preview = Some(tab.clone());
                i
            } else {
                // A dirty preview is never replaced: it is pinned and the new tab opens beside it.
                // A pinned open beside a clean preview leaves that preview in place.
                if preview && preview_at.is_some() { g.preview = None; }
                let at = g.active.map_or(g.tabs.len(), |i| i + 1);
                g.tabs.insert(at, tab.clone());
                g.active = Some(at);
                if preview { g.preview = Some(tab.clone()); }
                at
            }
        }
    };
    s.tab_reveal = Some((gid, at));
    crate::editor::tabs::note_mru(s, gid, &tab);
    follow(s);
}

/// Modifier-click on a session row: open the session in a new group to the right (NSH's
/// `openSessionTab(id, true)`); a window without room says so instead.
pub fn open_session_to_side(s: &mut State, id: String) {
    let root = s.model.root_of(&id).to_owned();
    if s.layout.split_empty(false).is_none() {
        s.notice = Some("Too many groups for this window".into());
        return;
    }
    open(s, Tab::Session(root));
}

/// Follow a renamed or moved open file in tabs, previews, the closed stack and MRU order, and
/// hand its buffer and per-file editor state to the new identity (unsaved edits and undo stay).
pub fn remap_file_ref(s: &mut State, old: &FileRef, new: &FileRef) {
    if old == new { return; }
    let old_tab = Tab::File(old.clone());
    let new_tab = Tab::File(new.clone());
    for g in s.layout.groups.iter_mut() {
        for t in g.tabs.iter_mut() {
            if *t == old_tab { *t = new_tab.clone(); }
        }
        if g.preview.as_ref() == Some(&old_tab) { g.preview = Some(new_tab.clone()); }
    }
    for c in s.file_tabs.closed.iter_mut() { if c.tab == old_tab { c.tab = new_tab.clone(); } }
    for list in s.file_tabs.mru.values_mut() {
        for t in list.iter_mut() { if *t == old_tab { *t = new_tab.clone(); } }
    }
    if let Some(cycle) = s.file_tabs.cycle.as_mut() {
        for t in cycle.order.iter_mut() { if *t == old_tab { *t = new_tab.clone(); } }
    }
    crate::editor::remap_file(s, old, new);
}

fn remap_refs(s: &mut State, map: impl Fn(&FileRef) -> Option<FileRef>) {
    let mut refs: Vec<FileRef> = Vec::new();
    let mut add = |f: FileRef| if !refs.contains(&f) { refs.push(f); };
    for g in &s.layout.groups {
        for t in &g.tabs { if let Tab::File(f) = t { add(f.clone()); } }
        if let Some(Tab::File(f)) = &g.preview { add(f.clone()); }
    }
    for c in &s.file_tabs.closed { if let Tab::File(f) = &c.tab { add(f.clone()); } }
    for list in s.file_tabs.mru.values() { for t in list { if let Tab::File(f) = t { add(f.clone()); } } }
    for buf in s.editor.bufs.values() { add(buf.file.clone()); }
    for old in refs {
        if let Some(new) = map(&old) {
            if new != old { remap_file_ref(s, &old, &new); }
        }
    }
}

/// Rename or move a workspace path: every open file at or below `from` follows to `to`.
pub fn remap_workspace_paths(s: &mut State, project: &str, root: &str, from: &str, to: &str) {
    let (project, root, from, to) = (project.to_owned(), root.to_owned(), from.to_owned(), to.to_owned());
    remap_refs(s, |f| {
        if f.project != project || f.root.trim_end_matches('/') != root.trim_end_matches('/') || f.project.is_empty() { return None; }
        let path = crate::explorer::remap_path(&f.path, &from, &to)?;
        Some(FileRef { project: f.project.clone(), root: f.root.clone(), path })
    });
}

/// Rename or move a host path: every open host file at or below `from` follows to `to`.
pub fn remap_host_paths(s: &mut State, from: &str, to: &str) {
    let (from, to) = (from.to_owned(), to.to_owned());
    remap_refs(s, |f| {
        if !crate::open_path::is_host(f) { return None; }
        let abs = crate::open_path::absolute(f);
        let next = crate::explorer::remap_path(&abs, &from, &to)?;
        let (root, path) = crate::explorer::host_parts(&next);
        Some(FileRef { project: crate::open_path::HOST_PROJECT.into(), root, path })
    });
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
pub fn activate(s: &mut State, group: u32, tab: usize) {
    let Some(g) = s.layout.group_mut(group) else { return };
    if tab < g.tabs.len() {
        if g.active != Some(tab) { s.tab_reveal = Some((group, tab)); }
        g.active = Some(tab);
    }
    let active = s.layout.group(group).and_then(|g| g.tabs.get(tab)).cloned();
    s.layout.focus(group);
    if let Some(tab) = active { crate::editor::tabs::note_mru(s, group, &tab); }
    s.centre = app::Centre::Session;
    follow(s);
}

/// Pin the tab at `(group, tab)` (double-click): it is no longer a preview.
pub fn pin_tab(s: &mut State, group: u32, tab: usize) {
    crate::editor::tabs::pin_tab(s, group, tab);
    s.model.bump();
}

pub fn focus_group(s: &mut State, group: u32) {
    if s.layout.focus(group) { follow(s); }
}

/// Focus group `number` (1-based, reading order); false when that group does not exist.
pub fn focus_number(s: &mut State, number: usize) -> bool {
    let Some(group) = number.checked_sub(1).and_then(|i| s.layout.reading_order().get(i).copied()) else { return false };
    focus_group(s, group);
    true
}

/// The focused tab decides what is selected: a session tab selects its session (and loads it); a
/// file or diff tab reads its text. A group without tabs is the new-session view.
pub(crate) fn follow(s: &mut State) {
    s.layout.ensure_board(s.board.open);
    if !matches!(s.layout.focused().active_tab(), Some(Tab::Session(_))) {
        app::leave_timeline(s);
    }
    match s.layout.focused().active_tab().cloned() {
        Some(Tab::Session(root)) => {
            let id = app::tab_session(s, s.layout.focus_id(), &root);
            app::select_session(s, id);
        }
        Some(Tab::File(file)) => {
            let id = file.id();
            if !s.docs.files.contains_key(&id) { load_file(s, file); }
        }
        Some(Tab::Diff(path, worktree)) => load_diff(s, path, worktree),
        Some(Tab::DiffDoc(_)) => {}
        Some(Tab::Terminal(_)) => {}
        Some(Tab::Browser(_)) => {}
        Some(Tab::Board) => crate::board::load(s),
        Some(Tab::History(tab)) => crate::git_history::ensure(s, &tab),
        Some(Tab::NewSession) => {
            crate::new_draft::enter(s, true, false);
            s.model.select(None);
        }
        None => {
            crate::new_draft::enter(s, false, false);
            s.model.select(None);
        }
    }
    let visible: HashMap<String, String> = s
        .layout
        .groups
        .iter()
        .filter_map(|g| {
            let Tab::Session(root) = g.active_tab()? else {
                return None;
            };
            let key = if s.layout.is_focused(g.id) {
                "timeline".to_owned()
            } else {
                format!("timeline-{}", g.id)
            };
            Some((key, app::tab_session(s, g.id, root)))
        })
        .collect();
    s.timeline_scrolls.borrow_mut().retain_viewports(&visible);
    if s.context_popover && s.context_popover_session.as_deref() != s.model.selected() {
        s.context_popover = false;
    }
    let visible_sessions: Vec<String> = s.layout.groups.iter().flat_map(|g| g.tabs.iter().filter_map(|t| match t { Tab::Session(root) => Some(app::tab_session(s, g.id, root)), _ => None })).collect();
    for id in &visible_sessions {
        if s.model.selected() != Some(id.as_str()) && !s.peers.contains_key(id) { load_peer(s, id.clone()); }
    }
    s.peers.retain(|id, _| visible_sessions.iter().any(|v| v == id));
    // A restored History tab showing in another group loads too.
    let visible_logs: Vec<_> = s.layout.groups.iter().filter_map(|g| match g.active_tab() { Some(Tab::History(tab)) => Some(tab.clone()), _ => None }).collect();
    for tab in &visible_logs { crate::git_history::ensure(s, tab); }
    crate::terminal::sync(s);
    crate::editor::forget_unused(s);
    crate::editor::tabs::on_active_change(s);
    crate::layout_store::save(s);
}

/// Close a tab; an emptied group closes too unless it is the last. A terminal tab ends its terminal (asking
/// first while a command runs), and goes once Core has done it.
pub fn close(s: &mut State, group: u32, tab: usize) {
    if let Some(Tab::Terminal(id)) = s.layout.group(group).and_then(|g| g.tabs.get(tab)).cloned() {
        crate::terminal::request_close(s, &id);
        return;
    }
    let Some(removed) = s.layout.group(group).and_then(|g| g.tabs.get(tab)).cloned() else { return };
    let buffer = crate::editor::tabs::buffer_of(s, &removed);
    let last = buffer.as_ref().is_some_and(|id| s.layout.groups.iter().flat_map(|g| g.tabs.iter())
        .filter(|t| crate::editor::tabs::buffer_of(s, t).as_deref() == Some(id.as_str())).count() <= 1);
    if let Some(id) = &buffer {
        // Another tab showing the same working buffer keeps its text; the last tab asks first.
        if last && !crate::editor::may_close(s, id) { return; }
    }
    close_tab(s, group, tab);
    if let (Tab::File(_), Some(id)) = (&removed, &buffer) {
        // A Markdown file opens as a preview again, whatever it showed when closed.
        if last { s.toggled.remove(&format!("source:{id}")); }
    }
}

/// Close every tab showing this working buffer once the user agreed to discard its unsaved text.
pub fn close_file(s: &mut State, id: &str) {
    while let Some((gid, ti)) = s.layout.groups.iter().find_map(|g|
        g.tabs.iter().position(|t| crate::editor::tabs::buffer_of(s, t).as_deref() == Some(id)).map(|ti| (g.id, ti))) {
        close_tab(s, gid, ti);
    }
    s.toggled.remove(&format!("source:{id}"));
    s.editor.bufs.remove(id);
    crate::editor::forget_unused(s);
}

fn close_tab(s: &mut State, group: u32, tab: usize) {
    if close_tab_no_follow(s, group, tab) { follow(s); }
}

/// Close one tab, record it for reopen and repair the group without rebuilding the view.
pub(crate) fn close_tab_no_follow(s: &mut State, group: u32, tab: usize) -> bool {
    if s.layout.group(group).and_then(|g| g.tabs.get(tab)) == Some(&Tab::NewSession) { crate::new_draft::closing(s); }
    let Some(g) = s.layout.group_mut(group) else { return false };
    if tab >= g.tabs.len() { return false; }
    let removed = g.tabs.remove(tab);
    if let Tab::Session(root) = &removed { g.tab_views.remove(root); }
    g.preview = g.preview.take().filter(|p| g.tabs.contains(p));
    g.active = group_active(g, tab);
    if let Some(at) = g.active { s.tab_reveal = Some((group, at)); }
    if g.tabs.is_empty() && s.layout.groups.len() > 1 {
        s.layout.remove_group(group);
    }
    crate::editor::tabs::record_close(s, group, tab, &removed);
    if removed == Tab::Board {
        s.board.open = false;
        s.layout.ensure_board(false);
    }
    true
}

/// Open a terminal tab; `below` puts it in a new group under the focused one.
pub fn open_terminal(s: &mut State, id: &str, below: bool) {
    if below && !s.layout.focused().tabs.iter().any(|t| matches!(t, Tab::Terminal(_))) {
        s.layout.split_empty(true);
    }
    open(s, Tab::Terminal(id.to_owned()));
}

/// Focus the group that has `tab` and make it active there.
pub fn show_tab(s: &mut State, tab: &Tab) {
    if let Some((gid, ti)) = s.layout.groups.iter().find_map(|g| g.tabs.iter().position(|t| t == tab).map(|ti| (g.id, ti))) {
        activate(s, gid, ti);
    }
}

/// A terminal ended: its tabs go, in every group.
pub fn remove_terminal(s: &mut State, id: &str) {
    let tab = Tab::Terminal(id.to_owned());
    while let Some((gid, ti)) = s.layout.groups.iter().find_map(|g| g.tabs.iter().position(|t| *t == tab).map(|ti| (g.id, ti))) {
        close_tab(s, gid, ti);
    }
    s.terms.items.remove(id);
    s.model.bump();
}

/// Close every tab of a session (it was deleted, or its tab's × was pressed in the focused group).
pub fn close_session(s: &mut State, id: &str) {
    let gid = s.layout.focus_id();
    let root = s.model.root_of(id).to_owned();
    if let Some(ti) = s.layout.group(gid).and_then(|g| g.tabs.iter().position(|t| *t == Tab::Session(root.clone()))) {
        if let Some(g) = s.layout.group_mut(gid) { g.tab_views.remove(&root); }
        close(s, gid, ti);
    }
}

/// Close archived session tabs in every group, without affecting other tabs.
pub fn close_archived_sessions(s: &mut State, ids: &std::collections::HashSet<String>) {
    while let Some((gid, ti, id)) = s.layout.groups.iter().find_map(|g| {
        g.tabs.iter().enumerate().find_map(|(i, t)| match t {
            Tab::Session(id) if ids.contains(id) => Some((g.id, i, id.clone())),
            _ => None,
        })
    }) {
        if let Some(g) = s.layout.group_mut(gid) { g.tab_views.remove(&id); }
        close_tab(s, gid, ti);
    }
}

/// Drop tabs whose session no longer exists.
pub fn prune(s: &mut State) {
    let known = |t: &Tab| match t {
        Tab::Session(id) => s.model.sessions.get(id).is_some_and(|x| x.parent_id.is_none()),
        _ => true,
    };
    for g in &mut s.layout.groups {
        g.tab_views.retain(|root, child| s.model.sessions.contains_key(root) && s.model.sessions.contains_key(child));
        let active = g.active_tab().cloned();
        g.tabs.retain(known);
        g.active = active.and_then(|a| g.tabs.iter().position(|t| *t == a)
            .or_else(|| (!g.tabs.is_empty()).then_some(0)));
    }
    let empty: Vec<u32> = s.layout.groups.iter().filter(|g| g.tabs.is_empty()).map(|g| g.id).collect();
    for id in empty {
        if s.layout.groups.len() > 1 { s.layout.remove_group(id); }
    }
    follow(s);
}

/// `layout.split_right` / `layout.split_down`: a new group beside the focused one, showing its tab.
pub fn split(s: &mut State, column: bool) {
    if s.layout.split_group(column).is_none() {
        s.notice = Some("Too many groups for this window".into());
        return;
    }
    follow(s);
}

/// Close the focused group; its tabs go away with it (sessions keep running).
pub fn close_group(s: &mut State) {
    let gid = s.layout.focus_id();
    let dirty = s.layout.group(gid).and_then(|g| g.tabs.iter().find_map(|t| {
        let id = crate::editor::tabs::buffer_of(s, t)?;
        let buf = s.editor.bufs.get(&id).filter(|b| b.dirty())?;
        let shown_elsewhere = s.layout.groups.iter().filter(|o| o.id != gid)
            .any(|o| o.tabs.iter().any(|ot| crate::editor::tabs::buffer_of(s, ot).as_deref() == Some(id.as_str())));
        (!shown_elsewhere).then(|| buf.file.path.clone())
    }));
    if let Some(p) = dirty { s.notice = Some(format!("“{p}” has unsaved changes: save or close it first.")); return; }
    if s.layout.close_focused_group() { follow(s); }
}

/// Move the focused tab toward a neighbour (`layout.move_*`), or focus that group (`layout.focus_*`).
pub fn move_dir(s: &mut State, dir: Dir) {
    if s.layout.move_toward(dir) { s.centre = app::Centre::Session; follow(s); }
}

pub fn focus_dir(s: &mut State, dir: Dir) {
    if let Some(id) = s.layout.neighbour(s.layout.focus_id(), dir) {
        s.layout.focus(id);
        follow(s);
    }
}

/// Join the focused group into its neighbour (`layout.join_*`).
pub fn join(s: &mut State, dir: Dir) {
    if s.layout.join(dir) { follow(s); }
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
        crate::compose::reconcile_pending_rows(s, &id);
        s.model.bump();
    });
    app::load_diags(s, &sid, true);
}

pub fn load_file(s: &mut State, mut file: FileRef) {
    if crate::open_path::is_host(&file) {
        crate::open_path::load_host(s, file, crate::layout_store::generation(s));
        return;
    }
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    if crate::local_file::load(s, file.clone()) { return; }
    if file.project.is_empty() { file.project = s.project.clone().unwrap_or_default(); }
    if file.root.is_empty() {
        file.root = s.model.selected().and_then(|id| s.model.sessions.get(id)).map(|v| v.directory.clone())
            .or_else(|| s.model.projects.get(&file.project).map(|p| p.path.clone())).unwrap_or_default();
    }
    let project = file.project.clone();
    let generation = crate::layout_store::generation(s);
    let key = file.id();
    if crate::editor::is_video(&file.path) {
        crate::editor::load_video(s, file, generation);
        return;
    }
    if crate::editor::is_image(&file.path) {
        s.docs.files.insert(key, FileDoc::Image(ImageDoc { image: None, mime: crate::editor::mime_for(&file.path), size: None, error: None }));
        crate::editor::load_image(s, file, generation);
        return;
    }
    let mut q = format!("/api/project/{}/file?path={}", crate::panes::encode(&project), crate::panes::encode(&file.path));
    if let Some(sid) = crate::editor::session_for_root(s, &project, &file.root) { q.push_str(&format!("&session={sid}")); }
    net::send_detailed(&s.handle, "GET", q, None, move |s: &mut State, r, _| {
        if crate::layout_store::generation(s) != generation || s.project.as_ref() != Some(&project)
            || !s.layout.groups.iter().any(|g| g.tabs.contains(&Tab::File(file.clone())))
            || s.editor.bufs.get(&key).is_some_and(|b| b.dirty()) { return; }
        if let Err(e) = &r {
            if crate::editor::not_text(e) {
                s.editor.bufs.remove(&key);
                s.editor.pending_lines.remove(&key);
                s.docs.files.insert(key, FileDoc::Info(crate::editor::file_info(e)));
                s.model.bump();
                return;
            }
            s.editor.bufs.remove(&key);
            s.editor.pending_lines.remove(&key);
            let message = if e.status == Some(404) { format!("File not found: {}", file.path) } else { e.message.clone() };
            s.docs.files.insert(key, FileDoc::Error(message));
            s.model.bump();
            return;
        }
        let r = r.map_err(|e| e.message);
        let text = r.as_ref().map(|v| v.get("content").and_then(Value::as_str).unwrap_or_default().to_owned()).unwrap_or_default();
        crate::editor::loaded(s, file, &r);
        s.docs.files.insert(key, FileDoc::Text(text));
        s.model.bump();
    });
}

pub fn diff_key(path: &str, worktree: Option<&str>) -> String { format!("{}\0{path}", worktree.unwrap_or("")) }

fn begin_diff_load(s: &mut State, key: &str) -> u64 {
    s.diff.next_load = s.diff.next_load.wrapping_add(1).max(1);
    let load_gen = s.diff.next_load;
    s.diff.loads.insert(key.to_owned(), crate::diff_view::GitParts { load_gen, ..Default::default() });
    load_gen
}

fn diff_load_current(s: &State, key: &str, load_gen: u64) -> bool {
    s.diff.loads.get(key).is_some_and(|p| p.load_gen == load_gen)
}

fn diff_load_patch(s: &mut State, key: &str, load_gen: u64, patch: Result<(String, String, crate::diff::GitDiffIds), String>) {
    if !diff_load_current(s, key, load_gen) { return; }
    if let Some(parts) = s.diff.loads.get_mut(key) { parts.patch = Some(patch); }
    finish_diff_load(s, key, load_gen);
}

fn diff_load_file(s: &mut State, key: &str, load_gen: u64, which: u8, text: crate::diff::FileText) {
    if !diff_load_current(s, key, load_gen) { return; }
    if let Some(parts) = s.diff.loads.get_mut(key) {
        if which == 1 { parts.head = Some(text); } else { parts.index = Some(text); }
    }
    finish_diff_load(s, key, load_gen);
}

fn diff_load_work(s: &mut State, key: &str, load_gen: u64, text: crate::diff::FileText) {
    if !diff_load_current(s, key, load_gen) { return; }
    if let Some(parts) = s.diff.loads.get_mut(key) { parts.work = Some(text); }
    finish_diff_load(s, key, load_gen);
}

pub fn load_diff(s: &mut State, path: String, worktree: Option<String>) {
    let Some(project) = s.project.clone() else { return };
    let key = diff_key(&path, worktree.as_deref());
    let load_gen = begin_diff_load(s, &key);
    let encoded = crate::panes::encode(&path);
    let tree = worktree.as_ref().map(|w| format!("&worktree={}", crate::panes::encode(w))).unwrap_or_default();
    let q_patch = format!("/api/project/{project}/git/diff?path={encoded}{tree}");
    let q_head = format!("/api/project/{project}/git/file?path={encoded}&ref=HEAD{tree}");
    let q_index = format!("/api/project/{project}/git/file?path={encoded}&ref={}{tree}", crate::panes::encode(":index"));
    let file_text = |r: Result<Value, net::ApiError>| match r {
        Ok(v) => crate::diff::FileText {
            exists: v.get("exists").and_then(Value::as_bool).unwrap_or(false),
            text: v.get("text").and_then(Value::as_str).map(str::to_owned),
            reason: v.get("reason").and_then(Value::as_str).map(str::to_owned),
        },
        Err(e) => crate::diff::FileText {
            exists: false,
            text: None,
            reason: e.body.as_ref().and_then(|b| b.get("reason").and_then(Value::as_str)).map(str::to_owned)
                .or_else(|| e.code.clone()).or_else(|| Some(e.message)),
        },
    };
    let (k, q) = (key.clone(), q_patch);
    net::send(&s.handle, "GET", q, None, move |s: &mut State, r, _| {
        let st = |v: &Value, field: &str| v.get(field).and_then(Value::as_str).unwrap_or_default().to_owned();
        let flag = |v: &Value, field: &str| v.get(field).and_then(Value::as_bool).unwrap_or(false);
        let patch = r.map(|v| (st(&v, "staged"), st(&v, "unstaged"), crate::diff::GitDiffIds {
            staged_id: st(&v, "staged_id"), unstaged_id: st(&v, "unstaged_id"),
            staged_clipped: flag(&v, "staged_clipped"), unstaged_clipped: flag(&v, "unstaged_clipped"),
        }));
        diff_load_patch(s, &k, load_gen, patch);
    });
    for (q, which) in [(q_head, 1u8), (q_index, 2u8)] {
        let k = key.clone();
        net::send_detailed(&s.handle, "GET", q, None, move |s: &mut State, r, _| {
            diff_load_file(s, &k, load_gen, which, file_text(r));
        });
    }
    // The working copy: no text for a binary/oversized file, and a worktree without a session
    // leaves the stored hunks as the honest fallback.
    let session = worktree.as_ref().and_then(|w| crate::editor::session_for_root(s, &project, w));
    let mode = if worktree.is_some() && session.is_none() { None } else { Some(session) };
    let k = key.clone();
    match mode {
        None => {
            diff_load_work(s, &key, load_gen, crate::diff::FileText { exists: false, text: None, reason: Some("worktree working copy is unavailable outside a session".to_owned()) });
        }
        Some(sid) => {
            let mut q = format!("/api/project/{project}/file?path={encoded}");
            if let Some(sid) = sid { q.push_str(&format!("&session={sid}")); }
            net::send_detailed(&s.handle, "GET", q, None, move |s: &mut State, r, _| {
                let ft = match r {
                    Ok(v) => crate::diff::FileText {
                        exists: true,
                        text: v.get("content").and_then(Value::as_str).map(str::to_owned),
                        reason: None,
                    },
                    Err(e) => crate::diff::FileText {
                        exists: false,
                        text: None,
                        reason: e.body.as_ref().and_then(|b| b.get("reason").and_then(Value::as_str)).map(str::to_owned)
                            .or_else(|| e.code.clone()).or_else(|| Some(e.message)),
                    },
                };
                diff_load_work(s, &k, load_gen, ft);
            });
        }
    }
}

fn finish_diff_load(s: &mut State, key: &str, load_gen: u64) {
    if !diff_load_current(s, key, load_gen) { return; }
    if !s.diff.loads.get(key).is_some_and(|p| p.complete()) { return; }
    let Some(parts) = s.diff.loads.remove(key) else { return };
    let path = key.split_once('\0').map_or("", |(_, p)| p).to_owned();
    let default_ids = crate::diff::GitDiffIds::default();
    let result = match parts.patch.unwrap_or_else(|| Ok((String::new(), String::new(), default_ids.clone()))) {
        Ok((staged, unstaged, ids)) => {
            let empty = crate::diff::FileText::missing();
            let doc = crate::diff::git_doc_with_ids(&path, &staged, &unstaged,
                parts.head.as_ref().unwrap_or(&empty), parts.index.as_ref().unwrap_or(&empty),
                parts.work.as_ref().unwrap_or(&empty), &ids);
            Ok(doc)
        }
        Err(e) => Err(e),
    };
    s.docs.diffs.insert(key.to_owned(), result);
    let (wt, path) = key.split_once('\0').unwrap_or(("", key));
    let gkey = crate::diff_view::git_key(path, (!wt.is_empty()).then_some(wt));
    if let Some(target) = crate::diff_edit::editable_for(s, &gkey) {
        let already = s.editor.bufs.contains_key(&target.buffer_id);
        crate::diff_edit::ensure_buffer(s, target.file);
        // A dirty working buffer carried across a reload or layout switch wins over the disk text.
        if already { crate::diff_edit::refresh_for_buffer(s, &target.buffer_id); }
    }
    s.model.bump();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs(n: usize) -> Vec<Tab> { (0..n).map(|i| Tab::Session(format!("s{i}"))).collect() }
    #[test]
    fn subagent_navigation_is_local_to_the_group() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.apply_snapshot(&serde_json::json!({"sessions":[{"id":"root"},{"id":"child","parent_id":"root"}]}));
        app::open_session(&mut s, "root".into());
        let left = s.layout.focus_id();
        let right = s.layout.split_group(false).unwrap();
        app::open_session(&mut s, "child".into());
        assert_eq!(app::tab_session(&s, left, "root"), "root");
        assert_eq!(app::tab_session(&s, right, "root"), "child");
        assert!(s.layout.groups.iter().all(|g| g.tabs == vec![Tab::Session("root".into())]));
        focus_group(&mut s, left);
        app::open_session(&mut s, "child".into());
        app::open_session(&mut s, "root".into());
        assert_eq!(app::tab_session(&s, left, "root"), "root");
        assert_eq!(app::tab_session(&s, right, "root"), "child");
    }
    #[test]
    fn splitting_and_moving_a_session_carries_its_subagent_view() {
        let mut l = Layout::default();
        l.focused_mut().tabs = vec![Tab::Session("root".into())];
        l.focused_mut().active = Some(0);
        l.focused_mut().tab_views.insert("root".into(), "child".into());
        let left = l.focus_id();
        let right = l.split_group(false).unwrap();
        assert_eq!(l.group(right).unwrap().tab_views.get("root").map(String::as_str), Some("child"));
        l.focused_mut().tab_views.insert("root".into(), "other".into());
        assert_eq!(l.group(left).unwrap().tab_views.get("root").map(String::as_str), Some("child"));
        assert!(l.move_toward(Dir::Left));
        assert_eq!(l.focused().tab_views.get("root").map(String::as_str), Some("other"));
    }
    #[test]
    fn archive_closes_session_tabs_in_all_groups() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.apply_snapshot(&serde_json::json!({"sessions":[{"id":"s0"},{"id":"s1"}]}));
        s.layout.groups[0].tabs = tabs(2);
        s.layout.groups[0].active = Some(0);
        s.layout.split_group(false).unwrap();
        close_archived_sessions(&mut s, &["s0".to_owned()].into_iter().collect());
        assert!(s.layout.groups.iter().all(|g| !g.tabs.contains(&Tab::Session("s0".into()))));
        assert!(s.layout.groups.iter().any(|g| g.tabs.contains(&Tab::Session("s1".into()))));
    }
    #[test]
    fn new_session_survives_snapshot_prune_and_tab_reconciliation() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.apply_snapshot(&serde_json::json!({"sessions":[{"id":"s0"}]}));
        s.layout.groups[0].tabs = tabs(1);
        s.layout.groups[0].active = Some(0);
        s.model.select(Some("s0".into()));
        // The state established by start_new, before a reconnect snapshot arrives.
        s.layout.clear_active();
        s.model.select(None);
        s.model.apply_snapshot(&serde_json::json!({"sessions":[{"id":"s0"}]}));
        prune(&mut s);
        assert_eq!(s.layout.focused().active_tab(), None);
        assert_eq!(s.model.selected(), None);
        s.layout.retain_tabs(|_| true);
        assert_eq!(s.layout.focused().active_tab(), None);
        assert_eq!(s.model.selected(), None);
    }

    #[test]
    fn pruning_a_removed_active_tab_selects_a_surviving_tab() {
        let mut l = Layout::default();
        l.groups[0].tabs = tabs(2);
        l.groups[0].active = Some(1);
        l.retain_tabs(|t| *t != Tab::Session("s1".into()));
        assert_eq!(l.focused().active_tab(), Some(&Tab::Session("s0".into())));

        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.apply_snapshot(&serde_json::json!({"sessions":[{"id":"s0"}]}));
        s.layout.groups[0].tabs = tabs(2);
        s.layout.groups[0].active = Some(1);
        prune(&mut s);
        assert_eq!(s.layout.focused().active_tab(), Some(&Tab::Session("s0".into())));
        assert_eq!(s.model.selected(), Some("s0"));
    }

    #[test]
    fn a_layout_collapses_below_the_size_every_group_needs() {
        let mut l = Layout::default();
        l.groups[0].tabs = tabs(1);
        l.groups[0].active = Some(0);
        assert!(!collapsed(&l, 100.0, 100.0), "one group always shows");
        l.split_group(false).unwrap();
        assert_eq!(needed(&l.root, true), MIN_W * 2.0);
        assert!(collapsed(&l, MIN_W * 2.0 - 1.0, 500.0), "too narrow for both groups");
        assert!(!collapsed(&l, MIN_W * 2.0, 500.0), "exactly enough for both groups");
        let mut down = Layout::default();
        down.groups[0].tabs = tabs(1);
        down.groups[0].active = Some(0);
        down.split_group(true).unwrap();
        assert!(collapsed(&down, 500.0, MIN_H * 2.0 - 1.0), "too short for both groups");
    }

    fn set_group(l: &mut Layout, id: u32, tabs: Vec<Tab>, active: usize) {
        let g = l.group_mut(id).unwrap();
        g.tabs = tabs;
        g.active = Some(active);
    }

    fn group_ids(l: &Layout) -> Vec<u32> { l.groups.iter().map(|g| g.id).collect() }

    #[test]
    fn group_numbers_follow_reading_order_in_nested_splits() {
        let one = || vec![Tab::Terminal("t".into())];
        let mut l = Layout::default();
        set_group(&mut l, 1, one(), 0);
        let right = l.split_with(1, Zone::Right, one()).unwrap();
        let down_right = l.split_with(right, Zone::Bottom, one()).unwrap();
        let down_left = l.split_with(1, Zone::Bottom, one()).unwrap();
        // [ [1, down_left], [right, down_right] ] read left-to-right, then top-to-bottom.
        assert_eq!(l.reading_order(), [1, down_left, right, down_right]);
        for (n, id) in [(1, 1), (2, down_left), (3, right), (4, down_right)] {
            let mut s = crate::app::State::new(rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el())).handle());
            s.layout = l.clone();
            assert!(focus_number(&mut s, n));
            assert_eq!(s.layout.focus_id(), id, "group {n}");
        }
        let mut s = crate::app::State::new(rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el())).handle());
        s.layout = l.clone();
        s.layout.focus(1);
        assert!(!focus_number(&mut s, 5));
        assert_eq!(s.layout.focus_id(), 1, "an unavailable number leaves focus alone");
    }

    #[test]
    fn saved_layout_round_trip_and_prune() {
        let mut l = Layout::default();
        set_group(&mut l, 1, tabs(2), 1);
        let second = l.split_with(1, Zone::Right, vec![Tab::File(FileRef { project: "p".into(), root: "/w".into(), path: "a.txt".into() })]).unwrap();
        l.split_with(second, Zone::Bottom, vec![Tab::Terminal("gone".into())]).unwrap();
        let text = serde_json::to_string(&l).unwrap();
        let mut restored = Layout::from_saved(&text).unwrap();
        assert_eq!(restored.focus_id(), l.focus_id());
        assert_eq!(restored.groups.len(), 3);
        restored.retain_tabs(|t| !matches!(t, Tab::Terminal(_)));
        assert_eq!(restored.groups.len(), 2);
        assert!(restored.group(second).is_some());
        assert_eq!(restored.group(1).unwrap().active_tab(), Some(&Tab::Session("s1".into())));
    }

    #[test]
    fn saved_layout_rejects_dangling_and_duplicate_groups() {
        let mut l = Layout::default();
        l.groups.push(Group { id: 1, ..Group::default() });
        assert!(Layout::from_saved(&serde_json::to_string(&l).unwrap()).is_none());
        l.groups.clear();
        assert!(Layout::from_saved(&serde_json::to_string(&l).unwrap()).is_none());
    }

    #[test]
    fn split_nests_rows_and_columns_and_keeps_focus() {
        let mut l = Layout::default();
        set_group(&mut l, 1, tabs(2), 1);
        let a = l.focus_id();
        let b = l.split_group(false).expect("split right");
        assert_eq!(l.focus_id(), b);
        assert_eq!(l.groups.len(), 2);
        assert_eq!(l.group(b).unwrap().active_tab(), Some(&Tab::Session("s1".into())));
        let c = l.split_group(true).expect("split down");
        assert_eq!(l.focus_id(), c);
        match &l.root {
            Node::Split { row: true, children, .. } => assert!(matches!(children[1], Node::Split { row: false, .. }), "the right group split into a column"),
            _ => panic!("the root is still the row split"),
        }
        assert_eq!(l.neighbour(c, Dir::Up), Some(b));
        assert_eq!(l.neighbour(b, Dir::Down), Some(c));
        assert_eq!(l.neighbour(b, Dir::Left), Some(a));
        assert!(!l.has_neighbour(Dir::Right));
    }

    #[test]
    fn moving_a_tab_up_and_down_the_tree_follows_the_target() {
        let mut l = Layout::default();
        set_group(&mut l, 1, tabs(3), 0);
        let a = l.focus_id();
        let b = l.split_group(false).unwrap();
        set_group(&mut l, b, vec![Tab::Session("x".into())], 0);
        l.focus(a);
        l.group_mut(a).unwrap().active = Some(1);
        assert!(l.move_toward(Dir::Right));
        assert_eq!(l.focus_id(), b);
        assert_eq!(l.group(b).unwrap().tabs, vec![Tab::Session("x".into()), Tab::Session("s1".into())]);
        assert_eq!(l.group(a).unwrap().tabs, vec![Tab::Session("s0".into()), Tab::Session("s2".into())]);
        l.focus(a);
        l.group_mut(a).unwrap().active = Some(0);
        assert!(l.move_toward(Dir::Right));
        l.focus(a);
        l.group_mut(a).unwrap().active = Some(0);
        assert!(l.move_toward(Dir::Right));
        assert_eq!(l.groups.len(), 1);
        assert_eq!(l.groups[0].tabs.len(), 4);
    }

    #[test]
    fn closing_a_group_collapses_the_split_and_focuses_the_heir() {
        let mut l = Layout::default();
        set_group(&mut l, 1, tabs(1), 0);
        let a = l.focus_id();
        let b = l.split_group(false).unwrap();
        let c = l.split_group(true).unwrap();
        assert_eq!(l.focus_id(), c);
        assert!(l.close_focused_group());
        assert_eq!(l.focus_id(), b, "focus follows the adjacent sibling");
        assert_eq!(group_ids(&l), vec![a, b]);
        assert!(l.close_focused_group());
        assert_eq!(l.groups.len(), 1);
        assert!(!l.close_focused_group());
    }

    #[test]
    fn closing_the_last_tab_of_a_group_removes_it_and_keeps_one_group() {
        let mut l = Layout::default();
        set_group(&mut l, 1, tabs(1), 0);
        let a = l.focus_id();
        let b = l.split_group(false).unwrap();
        let t = l.group(b).unwrap().tabs[0].clone();
        assert!(l.take(b, &t));
        assert_eq!(group_ids(&l), vec![a]);
        assert_eq!(l.focus_id(), a);
    }

    #[test]
    fn file_tabs_identify_their_project_and_root_and_read_legacy_paths() {
        let a = FileRef { project: "p1".into(), root: "/main".into(), path: "README.md".into() };
        let b = FileRef { root: "/worktree".into(), ..a.clone() };
        assert_ne!(a.id(), b.id(), "the same path in two worktrees is two files");
        assert_ne!(a.id(), FileRef { project: "p2".into(), ..a.clone() }.id());
        let saved = serde_json::to_string(&Tab::File(a.clone())).unwrap();
        assert_eq!(serde_json::from_str::<Tab>(&saved).unwrap(), Tab::File(a));
        // A layout saved before roots were kept reads its path and leaves the root to the restore.
        assert_eq!(serde_json::from_str::<Tab>(r#"{"File":"README.md"}"#).unwrap(),
            Tab::File(FileRef { project: String::new(), root: String::new(), path: "README.md".into() }));
    }

    #[test]
    fn body_zones_split_in_any_direction_and_the_middle_moves_in() {
        assert_eq!(zone_at(10.0, 50.0, 100.0, 100.0), Zone::Left);
        assert_eq!(zone_at(90.0, 50.0, 100.0, 100.0), Zone::Right);
        assert_eq!(zone_at(50.0, 10.0, 100.0, 100.0), Zone::Top);
        assert_eq!(zone_at(50.0, 90.0, 100.0, 100.0), Zone::Bottom);
        assert_eq!(zone_at(50.0, 50.0, 100.0, 100.0), Zone::Centre);

        let mut l = Layout::default();
        set_group(&mut l, 1, tabs(2), 0);
        let a = l.focus_id();
        let drag = TabDrag { group: a, tab: Tab::Session("s1".into()) };
        assert!(l.drop_on_body(&drag, a, Zone::Bottom, false));
        assert_eq!(l.groups.len(), 2);
        let bottom = l.focus_id();
        assert_eq!(l.group(a).unwrap().tabs, vec![Tab::Session("s0".into())]);
        assert_eq!(l.group(bottom).unwrap().tabs, vec![Tab::Session("s1".into())]);
        assert!(matches!(l.root, Node::Split { row: false, .. }));
        // A left drop on the lower group nests a row split beside it.
        set_group(&mut l, bottom, vec![Tab::Session("s1".into()), Tab::Session("s2".into())], 0);
        let drag = TabDrag { group: bottom, tab: Tab::Session("s1".into()) };
        let b = l.focus_id();
        assert!(l.drop_on_body(&drag, b, Zone::Left, false));
        assert_eq!(l.groups.len(), 3, "the source keeps its other tab");
        assert_ne!(l.focus_id(), b, "the new split group takes the focus");
        assert_eq!(l.group(b).unwrap().tabs, vec![Tab::Session("s2".into())]);
        assert!(matches!(l.root, Node::Split { row: false, .. }));
        match &l.root {
            Node::Split { children, .. } => assert!(matches!(children[1], Node::Split { row: true, .. }), "nested row split under the column"),
            _ => unreachable!(),
        }
    }

    #[test]
    fn a_divider_drag_keeps_the_other_ratios_proportional() {
        let mut l = Layout::default();
        set_group(&mut l, 1, tabs(1), 0);
        l.split_group(false).unwrap();
        let split_id = match &l.root { Node::Split { id, .. } => *id, _ => panic!("split") };
        l.resize_split(split_id, 0, 0.75);
        match &l.root {
            Node::Split { ratios, .. } => {
                assert!((ratios[0] - 0.75).abs() < 1e-4, "{ratios:?}");
                assert!((ratios[1] - 0.25).abs() < 1e-4, "{ratios:?}");
            }
            _ => panic!("split"),
        }
        let rects = l.rects(1000.0, 800.0);
        let ids = group_ids(&l);
        assert!((rects[&ids[0]].w - 750.0).abs() < 0.5);
        assert!((rects[&ids[1]].x - 750.0).abs() < 0.5);
    }

    #[test]
    fn joining_moves_the_tabs_into_the_neighbour_and_closes_the_split() {
        let mut l = Layout::default();
        set_group(&mut l, 1, tabs(2), 0);
        let a = l.focus_id();
        let b = l.split_group(false).unwrap();
        set_group(&mut l, b, vec![Tab::Session("x".into())], 0);
        l.focus(a);
        assert!(l.join(Dir::Right));
        assert_eq!(l.groups.len(), 1);
        assert_eq!(l.focus_id(), b);
        assert_eq!(l.group(b).unwrap().tabs, vec![Tab::Session("x".into()), Tab::Session("s0".into()), Tab::Session("s1".into())]);
    }

    #[test]
    fn stale_diff_load_replies_are_dropped_and_previous_doc_stays_while_reloading() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        let key = diff_key("f.rs", Some("wt"));
        let view_key = crate::diff_view::git_key("f.rs", Some("wt"));
        let text = |v: &str| crate::diff::FileText { exists: true, text: Some(v.to_owned()), reason: None };
        let patch = "diff --git a/f.rs b/f.rs\n@@ -1 +1 @@\n-old\n+new\n";
        let g1 = begin_diff_load(&mut s, &key);
        diff_load_patch(&mut s, &key, g1, Ok((String::new(), patch.to_owned(), crate::diff::GitDiffIds::default())));
        diff_load_file(&mut s, &key, g1, 1, crate::diff::FileText::missing());
        diff_load_file(&mut s, &key, g1, 2, text("old\n"));
        diff_load_work(&mut s, &key, g1, text("new\n"));
        let first = s.docs.diffs.get(&key).and_then(|r| r.as_ref().ok()).expect("first load completes");
        assert_eq!(first.files[0].sections[0].label.as_deref(), Some("Unstaged"));
        assert!(first.files[0].sections[0].hunks[0].lines.iter().any(|l| l.kind == crate::diff::LineKind::Add && l.text == "new"));
        s.diff.current.insert(view_key.clone(), 0);
        let exp_key = format!("{view_key}\x1f0\x1f0\x1f0\x1f0");
        s.diff.expansions.insert(exp_key.clone(), crate::diff::Expansion { top: 2, ..Default::default() });

        let g2 = begin_diff_load(&mut s, &key);
        assert!(s.docs.diffs.get(&key).and_then(|r| r.as_ref().ok()).is_some(), "the previous document stays while reloading");
        assert!(!diff_load_current(&s, &key, g1));
        assert!(diff_load_current(&s, &key, g2));
        // Replies from the older load arrive late: they must not fill or finish the new load.
        diff_load_patch(&mut s, &key, g1, Err("stale failure".into()));
        diff_load_file(&mut s, &key, g1, 2, text("STALE\n"));
        assert!(s.diff.loads.get(&key).is_some_and(|p| p.patch.is_none() && p.index.is_none()), "stale replies never mix into the new load");
        assert!(s.docs.diffs.get(&key).and_then(|r| r.as_ref().ok()).is_some(), "the old document is still shown");

        diff_load_patch(&mut s, &key, g2, Ok((String::new(), patch.to_owned(), crate::diff::GitDiffIds::default())));
        diff_load_file(&mut s, &key, g2, 1, crate::diff::FileText::missing());
        diff_load_file(&mut s, &key, g2, 2, text("fresh old\n"));
        diff_load_work(&mut s, &key, g2, text("fresh new\n"));
        let second = s.docs.diffs.get(&key).and_then(|r| r.as_ref().ok()).expect("fresh load completes");
        let texts: Vec<&str> = second.files[0].sections[0].hunks[0].lines.iter().map(|l| l.text.as_str()).collect();
        assert!(texts.contains(&"fresh old") && texts.contains(&"fresh new"), "the fresh reply is shown: {texts:?}");
        assert!(!texts.contains(&"STALE"));
        assert_eq!(s.diff.current.get(&view_key), Some(&0), "current change survives a reload");
        assert_eq!(s.diff.expansions.get(&exp_key).map(|e| e.top), Some(2), "expansions survive a reload");
    }

    fn dirty_diff_state() -> (State, FileRef, Tab) {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.project = Some("p1".into());
        let file = FileRef { project: "p1".into(), root: "/w".into(), path: "a.rs".into() };
        s.editor.bufs.insert(file.id(), crate::editor::FileBuf {
            edit: rune::TextEdit::new("changed"), base: "same".into(), revision: "r1".into(),
            file: file.clone(), session: None, saving: false, stale: false, error: None,
        });
        s.layout.groups[0].tabs = vec![Tab::File(FileRef { project: "p1".into(), root: "/w".into(), path: "other.rs".into() })];
        s.layout.groups[0].active = Some(0);
        (s, file, Tab::Diff("a.rs".into(), Some("/w".into())))
    }

    #[test]
    fn closing_a_dirty_diff_tab_asks_cancel_keeps_and_discard_drops_the_buffer() {
        let (mut s, file, diff) = dirty_diff_state();
        s.layout.groups[0].tabs.push(diff.clone());
        s.layout.groups[0].active = Some(1);
        close(&mut s, 1, 1);
        let confirm = s.confirm.as_ref().expect("closing a dirty diff asks first");
        assert!(confirm.body.contains("a.rs"), "{}", confirm.body);
        assert!(matches!(confirm.run, crate::commands::ConfirmRun::DiscardFile(ref id) if id == &file.id()));
        assert_eq!(s.layout.groups[0].tabs.last(), Some(&diff), "cancel-pending close keeps the tab");
        assert!(s.editor.bufs.contains_key(&file.id()), "cancel-pending close keeps the text");
        s.confirm = None;
        assert!(s.layout.groups[0].tabs.contains(&diff) && s.editor.bufs.contains_key(&file.id()), "cancel keeps both");
        close(&mut s, 1, 1);
        let mut tx = rune::Tx::default();
        crate::commands::confirm_current(&mut s, &mut tx);
        assert!(!s.layout.groups[0].tabs.contains(&diff), "discard closes the diff tab");
        assert!(!s.editor.bufs.contains_key(&file.id()), "discard drops the dirty working buffer");
        assert!(s.confirm.is_none());
        crate::editor::tabs::reopen_closed(&mut s);
        assert!(s.layout.groups.iter().any(|g| g.tabs.contains(&diff)), "reopen restores the closed diff tab");
    }

    #[test]
    fn closing_a_group_refuses_a_dirty_diff_that_is_only_shown_there_and_allows_a_shared_one() {
        let (mut s, file, diff) = dirty_diff_state();
        let first = s.layout.groups[0].id;
        s.layout.groups[0].tabs = vec![diff.clone()];
        s.layout.groups[0].active = Some(0);
        s.layout.split_empty(false);
        s.layout.focus(first);
        close_group(&mut s);
        assert!(s.notice.as_deref().is_some_and(|n| n.contains("a.rs")), "dirty diff group close is refused by name: {:?}", s.notice);
        assert!(s.layout.group(first).is_some(), "the group stays open");
        assert!(s.editor.bufs.contains_key(&file.id()));
        // The same buffer is also shown in the other group: closing this group loses no text.
        let other = s.layout.groups.iter().find(|g| g.id != first).unwrap().id;
        s.layout.group_mut(other).unwrap().tabs = vec![diff.clone()];
        s.notice = None;
        close_group(&mut s);
        assert!(s.notice.is_none(), "shared dirty buffer needs no refusal");
        assert!(s.layout.group(first).is_none(), "the focused group closes");
        assert!(s.editor.bufs.contains_key(&file.id()), "shared dirty buffer stays");
    }

    #[test]
    fn pinned_board_tab_cannot_move_or_copy_and_a_drop_at_zero_lands_at_one() {
        let mut l = Layout::default();
        set_group(&mut l, 1, vec![Tab::Session("s1".into()), Tab::Session("s2".into())], 0);
        l.ensure_board(true);
        assert_eq!(l.group(1).unwrap().tabs, vec![Tab::Board, Tab::Session("s1".into()), Tab::Session("s2".into())]);
        assert_eq!(l.group(1).unwrap().active, Some(1), "injecting Board keeps the existing active tab");
        let board_drag = TabDrag { group: 1, tab: Tab::Board };
        assert!(!l.drop_on_strip(&board_drag, 1, 2, false), "Board cannot be reordered");
        assert!(!l.drop_on_strip(&board_drag, 1, 2, true), "Board cannot be copied");
        let s2 = TabDrag { group: 1, tab: Tab::Session("s2".into()) };
        assert!(l.drop_on_strip(&s2, 1, 0, false));
        assert_eq!(l.group(1).unwrap().tabs, vec![Tab::Board, Tab::Session("s2".into()), Tab::Session("s1".into())],
            "a drop at index 0 lands after Board");

        set_group(&mut l, 1, vec![Tab::Board, Tab::Session("s1".into())], 0);
        let fresh = l.split_group(false).unwrap();
        assert_ne!(fresh, 1);
        assert!(l.group(fresh).unwrap().tabs.is_empty(), "split while Board is active copies no tab");
        assert_eq!(l.groups.iter().filter(|g| g.tabs.contains(&Tab::Board)).count(), 1, "one Board only");
        assert_eq!(l.group(1).unwrap().tabs[0], Tab::Board, "Board stays first in its group");
        let board = TabDrag { group: 1, tab: Tab::Board };
        assert!(!l.drop_on_strip(&board, fresh, 0, true), "Alt-copy never duplicates Board");
        assert!(!l.drop_on_body(&board, fresh, Zone::Centre, true), "Alt-copy never duplicates Board on a body");
        set_group(&mut l, fresh, vec![Tab::Session("s3".into()), Tab::Session("s4".into())], 0);
        let s3 = TabDrag { group: fresh, tab: Tab::Session("s3".into()) };
        assert!(l.drop_on_body(&s3, 1, Zone::Left, false), "a left-edge drop on Board's group puts the tab in it");
        assert_eq!(l.group(1).unwrap().tabs[0], Tab::Board);
        assert_eq!(l.group(1).unwrap().tabs[1], Tab::Session("s3".into()));
        assert!(l.group(fresh).is_some(), "no split was made before Board");
        assert_eq!(l.reading_order()[0], 1, "Board's group stays first in reading order");
    }
}
