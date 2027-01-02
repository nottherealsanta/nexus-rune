//! File-tab state and pure logic for the tabs scope (plan 25 step 05 §4): preview tabs, the
//! closed-tab stack, MRU order, batch close, save all and auto-save scheduling. The layout owns the
//! tabs; this module owns the behaviour around them so the view and layout stay small.

use std::collections::{HashMap, HashSet};

use rune::{El, Tx, col, el, text};

use crate::app::{self, State};
use crate::layout::Tab;
use crate::theme::Tokens;

/// How many closed tabs are remembered for `layout.tab_reopen` (most recent first).
pub const CLOSED_LIMIT: usize = 20;
/// Seconds after the last edit before auto-save writes a file (the "after delay" setting).
pub const AUTOSAVE_DELAY: f64 = 1.0;
/// How long repeated MRU switches keep walking the same frozen order before it is committed.
const MRU_CYCLE_SECS: f64 = 1.5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AutoSave {
    #[default]
    Off,
    AfterDelay,
    OnFocusChange,
}

impl AutoSave {
    pub fn key(self) -> &'static str {
        match self {
            AutoSave::Off => "off",
            AutoSave::AfterDelay => "after delay",
            AutoSave::OnFocusChange => "on focus change",
        }
    }

    pub fn parse(value: &str) -> AutoSave {
        match value {
            "after delay" => AutoSave::AfterDelay,
            "on focus change" => AutoSave::OnFocusChange,
            _ => AutoSave::Off,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClosedTab {
    pub tab: Tab,
    pub group: u32,
    pub index: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MruCycle {
    pub group: u32,
    pub order: Vec<Tab>,
    pub at: usize,
    pub until: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TabMenu {
    pub group: u32,
    pub tab: usize,
    pub at: (f32, f32),
}

#[derive(Default)]
pub struct TabState {
    /// Most recently closed first; capped at `CLOSED_LIMIT`.
    pub closed: Vec<ClosedTab>,
    /// Per group, tabs most recently active first.
    pub mru: HashMap<u32, Vec<Tab>>,
    /// An in-progress Ctrl+Tab walk over a frozen order (no key-up is available, so the walk
    /// commits when it settles).
    pub cycle: Option<MruCycle>,
    /// The right-click menu on a tab.
    pub menu: Option<TabMenu>,
    pub auto_save: AutoSave,
    /// Last frame clock each buffer's edit text changed.
    pub last_edit: HashMap<String, f64>,
    /// The edit text seen per buffer last poll, to timestamp edits and pin previews.
    pub seen: HashMap<String, String>,
    /// The focused group and its active tab last observed (for focus-change auto-save).
    pub active_marker: Option<(u32, Option<Tab>)>,
}

/// File and diff tabs take part in preview; sessions, terminals, browsers and drafts are unaffected.
pub fn preview_eligible(tab: &Tab) -> bool { matches!(tab, Tab::File(_) | Tab::Diff(..)) }

/// The working-copy buffer a tab shows on its right side: a file tab's own buffer, a Git diff's
/// working copy (even while staged or loading), or a compare tab's right file.
pub fn buffer_of(s: &State, tab: &Tab) -> Option<String> {
    match tab {
        Tab::File(f) => Some(f.id()),
        Tab::Diff(path, worktree) => Some(crate::diff_edit::git_file(s, path, worktree.as_deref())?.id()),
        Tab::DiffDoc(id) => s.compare.tabs.get(id).map(|t| t.file.id()),
        _ => None,
    }
}

pub fn slot_dirty(s: &State, tab: &Tab) -> bool {
    buffer_of(s, tab).and_then(|id| s.editor.bufs.get(&id)).is_some_and(|b| b.dirty())
}

/// The group's MRU order with every open tab present once and the active tab first.
pub fn mru_order(active: Option<&Tab>, tabs: &[Tab], mru: &[Tab]) -> Vec<Tab> {
    let mut out = Vec::with_capacity(tabs.len());
    if let Some(a) = active.filter(|a| tabs.contains(*a)) { out.push(a.clone()); }
    for t in mru {
        if tabs.contains(t) && !out.contains(t) { out.push(t.clone()); }
    }
    for t in tabs {
        if !out.contains(t) { out.push(t.clone()); }
    }
    out
}

/// The index `step` steps (1 forward, -1 backward) from `current` in a list, wrapping.
pub fn step_index(len: usize, current: usize, step: i32) -> usize {
    if len == 0 { return 0; }
    let cur = current as i32;
    (cur + step).rem_euclid(len as i32) as usize
}

/// The tab a fresh MRU switch picks (one step away from the current tab in `order`).
pub fn mru_pick(order: &[Tab], forward: bool) -> Option<usize> {
    if order.len() < 2 { return None; }
    Some(if forward { 1 } else { order.len() - 1 })
}

/// Remember `tab` as the most recently used tab of `group`.
pub fn note_mru(s: &mut State, group: u32, tab: &Tab) {
    commit_cycle(s);
    touch_mru(s, group, tab);
}

fn touch_mru(s: &mut State, group: u32, tab: &Tab) {
    let list = s.file_tabs.mru.entry(group).or_default();
    list.retain(|t| t != tab);
    list.insert(0, tab.clone());
}

/// Commit an in-progress MRU walk: the tab it settled on becomes the group's most recent.
fn commit_cycle(s: &mut State) {
    let Some(cycle) = s.file_tabs.cycle.take() else { return };
    if let Some(tab) = cycle.order.get(cycle.at) { touch_mru(s, cycle.group, tab); }
}

/// Forget closed/mru entries that refer to tabs no longer open (called after layout changes).
pub fn drop_closed_mru_entries(s: &mut State, group: u32, tab: &Tab) {
    if let Some(list) = s.file_tabs.mru.get_mut(&group) { list.retain(|t| t != tab); }
    if let Some(cycle) = s.file_tabs.cycle.as_mut() {
        if cycle.group == group && cycle.order.get(cycle.at) == Some(tab) { cycle.order.retain(|t| t != tab); }
    }
}

/// Record a tab just closed so `reopen_closed` can put it back.
pub fn record_close(s: &mut State, group: u32, index: usize, tab: &Tab) {
    drop_closed_mru_entries(s, group, tab);
    if !matches!(tab, Tab::File(_) | Tab::Diff(..) | Tab::Session(_)) { return; }
    let closed = &mut s.file_tabs.closed;
    closed.retain(|c| !(c.tab == *tab && c.group == group));
    closed.insert(0, ClosedTab { tab: tab.clone(), group, index });
    if closed.len() > CLOSED_LIMIT { closed.truncate(CLOSED_LIMIT); }
}

/// `layout.tab_reopen`: restore the most recently closed tab at its old group and position.
pub fn reopen_closed(s: &mut State) {
    loop {
        if s.file_tabs.closed.is_empty() { return; }
        let entry = s.file_tabs.closed.remove(0);
        if matches!(entry.tab, Tab::NewSession) { continue; }
        let group_exists = s.layout.groups.iter().any(|g| g.id == entry.group);
        if group_exists {
            let already = s.layout.groups.iter().find(|g| g.id == entry.group).and_then(|g| g.tabs.iter().position(|t| *t == entry.tab));
            if let Some(i) = already {
                s.layout.focus(entry.group);
                if let Some(g) = s.layout.groups.iter_mut().find(|g| g.id == entry.group) { g.active = Some(i); }
                note_mru(s, entry.group, &entry.tab);
                s.centre = app::Centre::Session;
                crate::layout::follow(s);
                return;
            }
            let at = {
                let g = s.layout.groups.iter_mut().find(|g| g.id == entry.group).unwrap();
                let at = entry.index.min(g.tabs.len());
                g.tabs.insert(at, entry.tab.clone());
                g.active = Some(at);
                at
            };
            let _ = at;
            s.layout.focus(entry.group);
            s.tab_reveal = Some((entry.group, entry.index.min(s.layout.groups.iter().find(|g| g.id == entry.group).map_or(0, |g| g.tabs.len() - 1))));
            note_mru(s, entry.group, &entry.tab);
            s.centre = app::Centre::Session;
            crate::layout::follow(s);
            return;
        }
        let gid = s.layout.focus_id();
        let at = {
            let g = s.layout.focused_mut();
            let at = g.active.map_or(g.tabs.len(), |i| (i + 1).min(g.tabs.len()));
            g.tabs.insert(at, entry.tab.clone());
            g.active = Some(at);
            at
        };
        s.tab_reveal = Some((gid, at));
        note_mru(s, gid, &entry.tab);
        s.centre = app::Centre::Session;
        crate::layout::follow(s);
        return;
    }
}

/// Pin the tab at `(group, tab)` (double-click, edit or save): it stops being a preview.
pub fn pin_tab(s: &mut State, group: u32, tab: usize) {
    if let Some(g) = s.layout.groups.iter_mut().find(|g| g.id == group) {
        if g.tabs.get(tab).is_some_and(|t| g.preview.as_ref() == Some(t)) { g.preview = None; }
    }
}

/// Pin every preview tab showing this buffer (editing or saving it), file, diff or compare.
pub fn pin_file(s: &mut State, id: &str) {
    let pins: Vec<u32> = s.layout.groups.iter()
        .filter(|g| g.preview.as_ref().is_some_and(|t| buffer_of(s, t).as_deref() == Some(id)))
        .map(|g| g.id).collect();
    for gid in pins {
        if let Some(g) = s.layout.groups.iter_mut().find(|g| g.id == gid) { g.preview = None; }
    }
}

/// Switch the focused group to its next/previous most-recently-used tab (`Ctrl+Tab` / `Ctrl+Shift+Tab`).
/// Rune reports no key-up for Tab, so each press activates the tab immediately and repeated presses
/// walk a frozen order; the MRU history commits when the walk settles (a short timeout or another
/// activation). This is the VS Code-style MRU cycle without needing a release event.
pub fn mru_switch(s: &mut State, forward: bool) -> bool {
    let gid = s.layout.focus_id();
    let Some(g) = s.layout.group(gid) else { return false };
    if g.tabs.len() < 2 { return false; }
    let active_tab = g.active_tab().cloned();
    let tabs = g.tabs.clone();
    let now = s.frame_clock;
    let (order, at) = match s.file_tabs.cycle.clone().filter(|c| c.group == gid && now <= c.until) {
        Some(mut cycle) => {
            cycle.at = if forward { step_index(cycle.order.len(), cycle.at, 1) } else { step_index(cycle.order.len(), cycle.at, -1) };
            cycle.until = now + MRU_CYCLE_SECS;
            let at = cycle.at;
            s.file_tabs.cycle = Some(cycle.clone());
            (cycle.order, at)
        }
        None => {
            commit_cycle(s);
            let mru = s.file_tabs.mru.get(&gid).cloned().unwrap_or_default();
            let order = mru_order(active_tab.as_ref(), &tabs, &mru);
            let Some(at) = mru_pick(&order, forward) else { return false };
            s.file_tabs.cycle = Some(MruCycle { group: gid, order: order.clone(), at, until: now + MRU_CYCLE_SECS });
            (order, at)
        }
    };
    let Some(tab) = order.get(at).cloned() else { return false };
    let Some(i) = tabs.iter().position(|t| *t == tab) else { return false };
    let Some(g) = s.layout.groups.iter_mut().find(|g| g.id == gid) else { return false };
    g.active = Some(i);
    s.tab_reveal = Some((gid, i));
    s.centre = app::Centre::Session;
    crate::layout::follow(s);
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchClose { Others, Right }

/// Tabs a batch close would remove (cloned, and the index they occupy now).
fn batch_targets(s: &State, group: u32, tab: usize, kind: BatchClose) -> Vec<(u32, Tab)> {
    let Some(g) = s.layout.group(group) else { return Vec::new() };
    g.tabs.iter().enumerate().filter_map(|(i, t)| {
        let take = !matches!(t, Tab::Board) && match kind { BatchClose::Others => i != tab, BatchClose::Right => i > tab };
        take.then(|| (group, t.clone()))
    }).collect()
}

/// Dirty buffers shown by a batch whose last tab is in the batch (a buffer still shown elsewhere
/// keeps its text and needs no prompt). Returns their buffer ids and paths.
fn dirty_in_batch(s: &State, targets: &[(u32, Tab)]) -> Vec<(String, String)> {
    let closing: HashSet<(u32, Tab)> = targets.iter().cloned().collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (_, tab) in targets {
        let Some(id) = buffer_of(s, tab) else { continue };
        if !seen.insert(id.clone()) { continue; }
        let Some(buf) = s.editor.bufs.get(&id).filter(|b| b.dirty()) else { continue };
        // A copy of the tab in any group that is not closing keeps the buffer alive.
        let also_open = s.layout.groups.iter().any(|g| g.tabs.iter().any(|t|
            buffer_of(s, t).as_deref() == Some(id.as_str()) && !closing.contains(&(g.id, t.clone()))));
        if !also_open { out.push((id, buf.file.path.clone())); }
    }
    out
}

/// Close every tab of a group except `tab`, honouring the dirty guard once for the batch.
pub fn close_others(s: &mut State, group: u32, tab: usize) { batch_close(s, group, tab, BatchClose::Others); }
/// Close every tab of a group to the right of `tab`, honouring the dirty guard once for the batch.
pub fn close_right(s: &mut State, group: u32, tab: usize) { batch_close(s, group, tab, BatchClose::Right); }

pub fn batch_close(s: &mut State, group: u32, tab: usize, kind: BatchClose) {
    let targets = batch_targets(s, group, tab, kind);
    if targets.is_empty() { return; }
    let dirty = dirty_in_batch(s, &targets);
    if dirty.is_empty() { close_targets(s, &targets); return; }
    let paths = dirty.iter().map(|(_, p)| format!("• {p}")).collect::<Vec<_>>().join("\n");
    let title = format!("Close {} tabs?", targets.len());
    let body = format!("{}\n{}", crate::commands::ui_text("layout.unsaved.group", &[("count", dirty.len().to_string())]), paths);
    s.confirm = Some(crate::commands::Confirm::new(title, body,
        crate::commands::ui_text("layout.unsaved.discard", &[]),
        crate::commands::ConfirmRun::DiscardBatch(targets)));
}

/// Close confirmed batch tabs (called after the user agreed to discard their unsaved text).
pub fn close_targets(s: &mut State, targets: &[(u32, Tab)]) -> bool {
    let candidates: HashSet<String> = targets.iter().filter_map(|(_, t)| buffer_of(s, t)).collect();
    let mut any = false;
    for (gid, tab) in targets {
        while let Some(ti) = s.layout.group(*gid).and_then(|g| g.tabs.iter().position(|t| t == tab)) {
            if !crate::layout::close_tab_no_follow(s, *gid, ti) { break; }
            any = true;
        }
    }
    if any {
        for id in candidates {
            let still_shown = s.layout.groups.iter().any(|g| g.tabs.iter().any(|t| buffer_of(s, t).as_deref() == Some(id.as_str())));
            if !still_shown {
                s.editor.bufs.remove(&id);
                s.toggled.remove(&format!("source:{id}"));
            }
        }
        crate::layout::follow(s);
    }
    any
}

fn dirty_paths(s: &mut State) -> Vec<String> {
    let mut ids: Vec<String> = s.editor.bufs.iter()
        .filter(|(_, b)| b.dirty() && !b.saving && !b.stale && b.error.is_none() && !b.file.path.is_empty())
        .map(|(id, _)| id.clone()).collect();
    ids.sort();
    ids
}

/// `editor.save_all`: save every dirty file, each through the existing revisioned save. A stale file
/// is still sent with its old expected revision, so Core refuses it (409) through the existing
/// stale-save flow and its text stays unsaved; nothing is overwritten.
pub fn save_all(s: &mut State) {
    let mut ids: Vec<String> = Vec::new();
    let mut stale: Vec<String> = Vec::new();
    for (id, b) in &s.editor.bufs {
        if !b.dirty() || b.saving || b.file.path.is_empty() { continue; }
        if b.stale { stale.push(b.file.path.clone()); } else { ids.push(id.clone()); }
    }
    ids.sort();
    stale.sort();
    if !stale.is_empty() {
        s.notice = Some(format!("Not saved (changed on disk): {}", stale.join(", ")));
    }
    for id in ids { crate::editor::save(s, &id); }
}

/// Save every dirty, eligible buffer (auto-save on focus change). A stale buffer or one with a
/// save error is left alone so a conflict is never overwritten and does not retry.
fn auto_save_now(s: &mut State) -> bool {
    let ids = dirty_paths(s);
    if ids.is_empty() { return false; }
    for id in ids { crate::editor::save(s, &id); }
    true
}

/// Auto-save on focus change: a tab, pane/group or window focus change saves every dirty file.
pub fn on_active_change(s: &mut State) {
    let marker = (s.layout.focus_id(), s.layout.focused().active_tab().cloned());
    if s.file_tabs.active_marker.as_ref() == Some(&marker) { return; }
    let prev = s.file_tabs.active_marker.replace(marker);
    if prev.is_some() && s.file_tabs.auto_save == AutoSave::OnFocusChange {
        auto_save_now(s);
    }
}

/// Window focus changed (presence focus hook): leaving the window triggers focus-change auto-save.
pub fn on_window_focus(s: &mut State, focused: bool) {
    if !focused && s.file_tabs.auto_save == AutoSave::OnFocusChange {
        auto_save_now(s);
    }
}

/// Per-frame housekeeping: pin edited previews, timestamp edits, run delayed auto-save, and
/// commit a settled MRU cycle. Returns whether anything changed for the frame.
pub fn poll(s: &mut State, clock: f64, _tx: &mut Tx) -> bool {
    let mut changed = false;
    // A dirty preview is pinned (an edit, reload or programmatic change made it dirty).
    let previews: Vec<(u32, Tab)> = s.layout.groups.iter().filter_map(|g| g.preview.as_ref().map(|t| (g.id, t.clone()))).collect();
    for (gid, tab) in previews {
        if slot_dirty(s, &tab) {
            if let Some(g) = s.layout.groups.iter_mut().find(|g| g.id == gid) {
                if g.preview.as_ref() == Some(&tab) { g.preview = None; changed = true; }
            }
        }
    }
    // Timestamp edits by comparing each buffer's text with what the previous poll saw.
    let open: HashSet<String> = s.editor.bufs.keys().cloned().collect();
    s.file_tabs.seen.retain(|id, _| open.contains(id));
    s.file_tabs.last_edit.retain(|id, _| open.contains(id));
    let mut edits: Vec<String> = Vec::new();
    for (id, buf) in &s.editor.bufs {
        match s.file_tabs.seen.get(id) {
            Some(prev) if *prev != buf.edit.text => edits.push(id.clone()),
            Some(_) => {}
            None => { s.file_tabs.seen.insert(id.clone(), buf.edit.text.clone()); }
        }
    }
    for id in edits {
        let text = s.editor.bufs.get(&id).map(|b| b.edit.text.clone()).unwrap_or_default();
        s.file_tabs.seen.insert(id.clone(), text);
        s.file_tabs.last_edit.insert(id.clone(), clock);
        changed = true;
    }
    if s.file_tabs.auto_save == AutoSave::AfterDelay {
        let due: Vec<String> = s.editor.bufs.iter().filter_map(|(id, b)| {
            let dirty = b.dirty() && !b.saving && !b.stale && b.error.is_none() && !b.file.path.is_empty();
            (dirty && clock - s.file_tabs.last_edit.get(id).copied().unwrap_or(clock) >= AUTOSAVE_DELAY).then(|| id.clone())
        }).collect();
        let mut due = due;
        due.sort();
        for id in due { crate::editor::save(s, &id); changed = true; }
    }
    if let Some(cycle) = s.file_tabs.cycle.clone() {
        if clock > cycle.until {
            s.file_tabs.cycle = None;
            if let Some(tab) = cycle.order.get(cycle.at) { touch_mru(s, cycle.group, tab); }
        }
    }
    changed
}

/// The right-click menu on a tab: Close, Close others, Close to the right and Reopen closed tab.
pub fn menu_view(s: &State, t: &Tokens, window: (f32, f32), layer: &mut Vec<El>) {
    let Some(menu) = &s.file_tabs.menu else { return };
    let (gid, ti) = (menu.group, menu.tab);
    let items: [(&str, &str); 4] = [
        ("tab-menu-close", "Close"),
        ("tab-menu-close-others", "Close others"),
        ("tab-menu-close-right", "Close to the right"),
        ("tab-menu-reopen", "Reopen closed tab"),
    ];
    let mut list = col().key("tab-menu").gap(1.0).padding(4.0).radius(4.0).fill(t.raised).border(1.0, t.border_strong);
    for (i, (key, label)) in items.iter().enumerate() {
        list = list.child(el().key(*key).w_full().h(30.0).px(10.0).center_y().radius(3.0)
            .role("button").label(*label).hover_fill(t.hover)
            .child(text(*label).font(crate::ui::BASE).color(t.text))
            .on_press(move |s: &mut State, tx: &mut Tx| {
                s.file_tabs.menu = None;
                match i {
                    0 => crate::layout::close(s, gid, ti),
                    1 => close_others(s, gid, ti),
                    2 => close_right(s, gid, ti),
                    _ => reopen_closed(s),
                }
                let _ = tx;
            }));
    }
    let width = 200.0;
    let height = items.len() as f32 * 31.0 + 8.0;
    let x = menu.at.0.min(window.0 - width - 8.0).max(8.0);
    let y = menu.at.1.min(window.1 - height - 8.0).max(8.0);
    layer.push(el().key("tab-menu-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut State| s.file_tabs.menu = None)
        .on_secondary_press(|s: &mut State, _, _| s.file_tabs.menu = None)
        .child(list.w(width).absolute(x, y)));
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::FileBuf;
    use crate::layout::FileRef;
    use rune::{TextEdit, Tx};

    fn state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        State::new(app.handle())
    }

    fn file(path: &str) -> FileRef { FileRef { project: "p1".into(), root: "/w".into(), path: path.into() } }

    fn insert_buf(s: &mut State, path: &str, dirty: bool, stale: bool, error: Option<&str>) {
        let f = file(path);
        s.editor.bufs.insert(f.id(), FileBuf {
            edit: TextEdit::new(if dirty { "changed" } else { "same" }),
            base: "same".into(), revision: "r1".into(), file: f, session: None, saving: false, stale,
            error: error.map(str::to_owned),
        });
    }

    fn group_with(s: &mut State, tabs: Vec<Tab>) {
        s.layout.groups[0].tabs = tabs;
        s.layout.groups[0].active = Some(0);
        s.layout.groups[0].preview = None;
    }

    fn diff_tab(_s: &State, path: &str) -> Tab {
        Tab::Diff(path.into(), Some("/w".into()))
    }

    fn compare_tab(s: &mut State, path: &str) -> Tab {
        let f = file(path);
        let id = format!("compare:{}", path);
        s.compare.tabs.insert(id.clone(), crate::compare::CompareTab {
            file: f.clone(), left_label: "old".into(), right_label: path.into(), title: format!("old ↔ {path}"),
            left_text: Some("same\n".into()), left_pending: false, right_pending: false, note: None,
        });
        s.diff.docs.insert(id.clone(), crate::diff::doc_from_texts(path, path, "same\n", "changed\n", None));
        Tab::DiffDoc(id)
    }

    fn diff_state(path: &str, dirty: bool) -> State {
        let mut s = state();
        s.project = Some("p1".into());
        insert_buf(&mut s, path, dirty, false, None);
        s
    }

    #[test]
    fn dirty_diff_and_compare_tabs_use_the_shared_buffer_and_autosave_save_all_include_it() {
        let mut s = diff_state("a.rs", true);
        let diff = diff_tab(&s, "a.rs");
        group_with(&mut s, vec![diff.clone()]);
        s.layout.groups[0].preview = Some(diff.clone());
        let id = file("a.rs").id();
        assert_eq!(buffer_of(&s, &diff).as_deref(), Some(id.as_str()));
        assert!(slot_dirty(&s, &diff), "a dirty working buffer makes its Git diff tab dirty");
        let mut tx = Tx::default();
        // A dirty preview is pinned by poll; the buffer is the same one the Source tab uses.
        assert!(poll(&mut s, 0.0, &mut tx));
        assert_eq!(s.layout.focused().preview, None, "editing pins the diff preview");
        // Save all includes a dirty buffer shown only by a diff tab.
        save_all(&mut s);
        assert!(s.editor.bufs.get(&id).unwrap().saving, "Save all saves the diff buffer");
        // Auto-save on focus change includes it as well.
        let mut s = diff_state("a.rs", true);
        let diff = diff_tab(&s, "a.rs");
        group_with(&mut s, vec![diff]);
        s.file_tabs.auto_save = AutoSave::OnFocusChange;
        on_window_focus(&mut s, false);
        assert!(s.editor.bufs.get(&file("a.rs").id()).unwrap().saving, "focus-change auto-save saves the diff buffer");
        // Auto-save after delay saves it once the edit settles.
        let mut s = diff_state("a.rs", true);
        let diff = diff_tab(&s, "a.rs");
        group_with(&mut s, vec![diff]);
        s.file_tabs.auto_save = AutoSave::AfterDelay;
        poll(&mut s, 0.0, &mut tx);
        s.editor.bufs.get_mut(&file("a.rs").id()).unwrap().edit = TextEdit::new("changed again");
        poll(&mut s, 0.2, &mut tx);
        poll(&mut s, 0.25, &mut tx);
        assert!(!s.editor.bufs.get(&file("a.rs").id()).unwrap().saving, "still inside the delay");
        poll(&mut s, 1.3, &mut tx);
        assert!(s.editor.bufs.get(&file("a.rs").id()).unwrap().saving, "delay auto-save fires");

        // Compare tabs point at the same right-side buffer.
        let mut s = diff_state("a.rs", true);
        let cmp = compare_tab(&mut s, "a.rs");
        assert_eq!(buffer_of(&s, &cmp).as_deref(), Some(file("a.rs").id().as_str()));
        assert!(slot_dirty(&s, &cmp));
    }

    #[test]
    fn a_dirty_diff_preview_is_pinned_and_never_replaced_by_the_next_git_row() {
        let mut s = diff_state("a.rs", true);
        let first = diff_tab(&s, "a.rs");
        let second = diff_tab(&s, "b.rs");
        crate::layout::open_preview(&mut s, first.clone());
        assert_eq!(s.layout.focused().preview, Some(first.clone()));
        crate::layout::open_preview(&mut s, second.clone());
        assert_eq!(s.layout.focused().tabs, vec![first.clone(), second.clone()], "the dirty diff stays open");
        assert_eq!(s.layout.focused().preview, Some(second), "the new Git row opens beside it");
        assert_eq!(s.editor.bufs.get(&file("a.rs").id()).unwrap().edit.text, "changed", "the edit is still in the shared buffer");
    }

    #[test]
    fn batch_close_guards_a_dirty_diff_whose_last_tab_is_closing_and_keeps_shared_buffers() {
        let mut s = diff_state("a.rs", true);
        insert_buf(&mut s, "b.rs", true, false, None);
        let a = diff_tab(&s, "a.rs");
        let b = diff_tab(&s, "b.rs");
        group_with(&mut s, vec![a.clone(), b.clone()]);
        close_right(&mut s, 1, 0);
        let confirm = s.confirm.as_ref().expect("dirty diff batch asks once");
        assert!(confirm.body.contains("b.rs") && !confirm.body.contains("a.rs"), "{}", confirm.body);
        let crate::commands::ConfirmRun::DiscardBatch(targets) = confirm.run.clone() else { unreachable!() };
        close_targets(&mut s, &targets);
        assert_eq!(s.layout.focused().tabs, vec![a]);
        assert!(s.editor.bufs.contains_key(&file("a.rs").id()));
        assert!(!s.editor.bufs.contains_key(&file("b.rs").id()), "discarded diff buffer is dropped");
        // Still shown in another group: no prompt and the buffer stays.
        let mut s = diff_state("a.rs", true);
        let d = diff_tab(&s, "a.rs");
        group_with(&mut s, vec![Tab::Session("s1".into()), d.clone()]);
        s.layout.split_group(false);
        s.layout.focused_mut().tabs = vec![d.clone()];
        let first = s.layout.groups[0].id;
        close_right(&mut s, first, 0);
        assert!(s.confirm.is_none(), "another tab still shows the buffer");
        assert!(s.editor.bufs.contains_key(&file("a.rs").id()));
    }

    #[test]
    fn forget_unused_keeps_dirty_diff_buffers_and_reopen_restores_their_tab() {
        let mut s = diff_state("a.rs", true);
        let d = diff_tab(&s, "a.rs");
        group_with(&mut s, vec![d.clone()]);
        let id = file("a.rs").id();
        crate::layout::close_tab_no_follow(&mut s, 1, 0);
        crate::editor::forget_unused(&mut s);
        assert!(s.editor.bufs.contains_key(&id), "a dirty buffer without a tab is kept as a safety net");
        assert!(s.file_tabs.closed.iter().any(|c| c.tab == d));
        reopen_closed(&mut s);
        assert_eq!(s.layout.focused().tabs, vec![d.clone()]);
        assert_eq!(s.editor.bufs[&id].edit.text, "changed", "reopening finds the dirty text");
        assert!(slot_dirty(&s, &d));
    }

    #[test]
    fn preview_replaces_until_dirty_or_pinned_and_is_one_per_group() {
        let mut s = state();
        let (a, b) = (Tab::File(file("a.rs")), Tab::File(file("b.rs")));
        insert_buf(&mut s, "a.rs", false, false, None);
        group_with(&mut s, vec![a.clone()]);
        // The next single click in the same group replaces the preview in place.
        crate::layout::open_preview(&mut s, a.clone());
        assert_eq!(s.layout.focused().preview, Some(a.clone()));
        crate::layout::open_preview(&mut s, b.clone());
        insert_buf(&mut s, "b.rs", false, false, None);
        assert_eq!(s.layout.focused().tabs, vec![b.clone()]);
        assert_eq!(s.layout.focused().preview, Some(b.clone()));
        // A dirty preview is never replaced: editing pins it, and a new tab opens beside it.
        s.editor.bufs.get_mut(&file("b.rs").id()).unwrap().edit = TextEdit::new("edited");
        let mut tx = Tx::default();
        assert!(poll(&mut s, 0.1, &mut tx));
        assert_eq!(s.layout.focused().preview, None, "editing pins the preview");
        crate::layout::open_preview(&mut s, a.clone());
        assert_eq!(s.layout.focused().tabs, vec![b.clone(), a.clone()]);
        assert_eq!(s.layout.focused().preview, Some(a.clone()));
        // Double-clicking (open pinned) pins it too, even before an edit.
        crate::layout::open(&mut s, a.clone());
        assert_eq!(s.layout.focused().preview, None);
        // Second group gets its own preview; the first stays pinned.
        let first = s.layout.focus_id();
        s.layout.split_group(false);
        crate::layout::open_preview(&mut s, b.clone());
        assert_eq!(s.layout.focused().preview, Some(b.clone()));
        assert_eq!(s.layout.group(first).unwrap().preview, None);
        // Non-file tabs are unaffected: opening a session does not take or replace preview.
        let mut s = state();
        let a = Tab::File(file("a.rs"));
        insert_buf(&mut s, "a.rs", false, false, None);
        group_with(&mut s, vec![Tab::Session("s1".into()), a.clone()]);
        crate::layout::open_preview(&mut s, a.clone());
        assert_eq!(s.layout.focused().preview, Some(a.clone()));
        crate::layout::open(&mut s, Tab::Session("s2".into()));
        assert_eq!(s.layout.focused().preview, Some(a));
    }

    #[test]
    fn batch_close_asks_once_for_dirty_files_with_a_list_and_closes_nothing_early() {
        let mut s = state();
        let (a, b, c) = (Tab::File(file("a.rs")), Tab::File(file("b.rs")), Tab::File(file("c.rs")));
        insert_buf(&mut s, "a.rs", true, false, None);
        insert_buf(&mut s, "b.rs", true, false, None);
        insert_buf(&mut s, "c.rs", true, false, None);
        group_with(&mut s, vec![a.clone(), b.clone(), c.clone()]);
        close_right(&mut s, 1, 0);
        let first = &s.layout.focused().tabs;
        assert_eq!(first.len(), 3, "nothing closes before the dirty guard is confirmed");
        let confirm = s.confirm.as_ref().expect("dirty guard shown once");
        let body = confirm.body.clone();
        assert!(body.contains("b.rs") && body.contains("c.rs") && body.contains('2'), "{body}");
        assert!(matches!(confirm.run, crate::commands::ConfirmRun::DiscardBatch(_)));
        let crate::commands::ConfirmRun::DiscardBatch(targets) = confirm.run.clone() else { unreachable!() };
        close_targets(&mut s, &targets);
        assert_eq!(s.layout.focused().tabs, vec![a.clone()]);
        s.confirm = None;
        // Clean batch closes immediately; Close others keeps the active tab.
        let mut s = state();
        insert_buf(&mut s, "b.rs", false, false, None);
        insert_buf(&mut s, "c.rs", false, false, None);
        group_with(&mut s, vec![b.clone(), c.clone()]);
        s.layout.groups[0].active = Some(0);
        close_others(&mut s, 1, 0);
        assert_eq!(s.layout.focused().tabs, vec![b.clone()]);
        assert!(s.confirm.is_none());
        // A file still open in another group keeps its buffer, so it needs no prompt.
        let mut s = state();
        let a = Tab::File(file("a.rs"));
        insert_buf(&mut s, "a.rs", true, false, None);
        group_with(&mut s, vec![a.clone(), Tab::Diff("x".into(), None), Tab::Diff("y".into(), None)]);
        s.layout.split_group(false);
        crate::layout::open(&mut s, a.clone());
        let left = s.layout.groups[0].id;
        close_right(&mut s, left, 0);
        assert!(s.confirm.is_none(), "the dirty file stays open in the other group");
        assert_eq!(s.layout.group(left).unwrap().tabs, vec![a]);
    }

    #[test]
    fn reopened_tabs_restore_position_and_walk_back_twenty() {
        let mut s = state();
        let tabs: Vec<Tab> = (0..22).map(|i| Tab::File(file(&format!("{i}.rs")))).collect();
        for t in &tabs { if let Tab::File(f) = t { insert_buf(&mut s, &f.path, false, false, None); } }
        group_with(&mut s, tabs.clone());
        // Closing a middle tab and reopening restores it at its old position.
        crate::layout::close_tab_no_follow(&mut s, 1, 1);
        let without_one: Vec<Tab> = tabs.iter().enumerate().filter(|(i, _)| *i != 1).map(|(_, t)| t.clone()).collect();
        assert_eq!(s.layout.focused().tabs, without_one);
        reopen_closed(&mut s);
        assert_eq!(s.layout.focused().tabs, tabs.clone());
        assert_eq!(s.layout.focused().active, Some(1));
        // Repeated presses walk back; only the last 20 closed tabs are kept.
        s.file_tabs.closed.clear();
        for _ in 0..22 { crate::layout::close_tab_no_follow(&mut s, 1, 0); }
        assert_eq!(s.file_tabs.closed.len(), CLOSED_LIMIT);
        for _ in 0..CLOSED_LIMIT { reopen_closed(&mut s); }
        let reopened = s.layout.focused().tabs.clone();
        assert!(reopened.contains(&tabs[2]) && reopened.contains(&tabs[21]));
        assert!(!reopened.contains(&tabs[0]) && !reopened.contains(&tabs[1]), "only the last 20 are kept");
    }

    #[test]
    fn reopen_restores_a_closed_tab_when_no_tab_is_open() {
        let mut s = state();
        let a = Tab::File(file("a.rs"));
        insert_buf(&mut s, "a.rs", false, false, None);
        group_with(&mut s, vec![a.clone()]);
        crate::layout::close_tab_no_follow(&mut s, 1, 0);
        assert!(s.layout.focused().tabs.is_empty(), "closing the last tab leaves an empty group");
        reopen_closed(&mut s);
        assert_eq!(s.layout.focused().tabs, vec![a]);
        assert_eq!(s.layout.focused().active, Some(0));
        let cmd = crate::commands::by_id("layout.tab_reopen").expect("layout.tab_reopen");
        assert_eq!(cmd.when, vec!["always".to_owned()], "reopen works with no tab open");
    }

    #[test]
    fn mru_order_and_switch_walks_back_and_commits_when_settled() {
        let tabs: Vec<Tab> = (0..3).map(|i| Tab::Session(format!("s{i}"))).collect();
        let order = mru_order(Some(&tabs[0]), &tabs, &[tabs[2].clone(), tabs[1].clone(), tabs[0].clone()]);
        assert_eq!(order, vec![tabs[0].clone(), tabs[2].clone(), tabs[1].clone()]);
        assert_eq!(step_index(3, 2, 1), 0);
        assert_eq!(step_index(3, 0, -1), 2);
        let mut s = state();
        group_with(&mut s, tabs.clone());
        for t in &tabs { note_mru(&mut s, 1, t); }
        // Active s2, MRU order is s2, s1, s0.
        s.layout.groups[0].active = Some(2);
        s.frame_clock = 10.0;
        let mut tx = Tx::default();
        assert!(mru_switch(&mut s, true));
        assert_eq!(s.layout.focused().active, Some(1));
        assert!(mru_switch(&mut s, true));
        assert_eq!(s.layout.focused().active, Some(0), "second press keeps walking the frozen order");
        assert!(mru_switch(&mut s, false));
        assert_eq!(s.layout.focused().active, Some(1));
        // The walk settles after its timeout: the settled tab becomes most recent.
        poll(&mut s, 20.0, &mut tx);
        assert_eq!(s.file_tabs.mru.get(&1).unwrap()[0], tabs[1]);
    }

    #[test]
    fn auto_save_delay_saves_once_after_the_last_edit_but_not_stale_or_pathless() {
        let mut s = state();
        let a = Tab::File(file("a.rs"));
        insert_buf(&mut s, "a.rs", false, false, None);
        group_with(&mut s, vec![a]);
        s.file_tabs.auto_save = AutoSave::AfterDelay;
        let mut tx = Tx::default();
        poll(&mut s, 0.0, &mut tx);
        // An edit starts the 1 s countdown.
        s.editor.bufs.get_mut(&file("a.rs").id()).unwrap().edit = TextEdit::new("changed");
        poll(&mut s, 0.1, &mut tx);
        assert!(!s.editor.bufs.get(&file("a.rs").id()).unwrap().saving);
        poll(&mut s, 1.0, &mut tx);
        assert!(!s.editor.bufs.get(&file("a.rs").id()).unwrap().saving, "still under the 1 s delay");
        poll(&mut s, 1.11, &mut tx);
        assert!(s.editor.bufs.get(&file("a.rs").id()).unwrap().saving, "auto-save fired after the delay");
        // A stale buffer (conflict) stops auto-save: its existing conflict state stays and nothing is sent.
        let mut s = state();
        let a = Tab::File(file("a.rs"));
        insert_buf(&mut s, "a.rs", true, true, Some("Save failed: conflict"));
        group_with(&mut s, vec![a]);
        s.file_tabs.auto_save = AutoSave::AfterDelay;
        let mut tx = Tx::default();
        poll(&mut s, 0.0, &mut tx);
        poll(&mut s, 5.0, &mut tx);
        let buf = s.editor.bufs.get(&file("a.rs").id()).unwrap();
        assert!(!buf.saving, "a stale conflict is never auto-saved over");
        assert!(buf.stale && buf.error.is_some(), "the existing conflict state stays");
        // A buffer without a path is never auto-saved.
        let mut s = state();
        let f = FileRef { project: "p1".into(), root: "/w".into(), path: String::new() };
        let tab = Tab::File(f.clone());
        s.editor.bufs.insert(f.id(), FileBuf { edit: TextEdit::new("changed"), base: "same".into(), revision: "r1".into(), file: f.clone(), session: None, saving: false, stale: false, error: None });
        group_with(&mut s, vec![tab]);
        s.file_tabs.auto_save = AutoSave::AfterDelay;
        poll(&mut s, 0.0, &mut tx);
        poll(&mut s, 5.0, &mut tx);
        assert!(!s.editor.bufs.get(&f.id()).unwrap().saving);
    }

    #[test]
    fn auto_save_on_focus_change_saves_on_tab_group_or_window_blur() {
        let mut s = state();
        let (a, b) = (Tab::File(file("a.rs")), Tab::File(file("b.rs")));
        insert_buf(&mut s, "a.rs", true, false, None);
        insert_buf(&mut s, "b.rs", false, false, None);
        group_with(&mut s, vec![a.clone(), b.clone()]);
        s.file_tabs.auto_save = AutoSave::OnFocusChange;
        let mut tx = Tx::default();
        s.frame_clock = 1.0;
        poll(&mut s, 1.0, &mut tx);
        on_active_change(&mut s);
        assert!(!s.editor.bufs.get(&file("a.rs").id()).unwrap().saving, "nothing to save on first observation");
        // Switching tabs saves the dirty buffer.
        crate::layout::activate(&mut s, 1, 1);
        assert!(s.editor.bufs.get(&file("a.rs").id()).unwrap().saving, "tab change saves");
        // Window blur saves too.
        let mut s = state();
        let a = Tab::File(file("a.rs"));
        insert_buf(&mut s, "a.rs", true, false, None);
        group_with(&mut s, vec![a]);
        s.file_tabs.auto_save = AutoSave::OnFocusChange;
        on_window_focus(&mut s, false);
        assert!(s.editor.bufs.get(&file("a.rs").id()).unwrap().saving, "window blur saves");
    }

    #[test]
    fn save_all_saves_dirty_path_files_and_reports_stale_conflicts_without_overwriting() {
        let mut s = state();
        let a = Tab::File(file("a.rs"));
        let b = Tab::File(file("b.rs"));
        let c = Tab::File(file("c.rs"));
        insert_buf(&mut s, "a.rs", true, false, None);
        insert_buf(&mut s, "b.rs", true, true, None);
        insert_buf(&mut s, "c.rs", false, false, None);
        group_with(&mut s, vec![a, b, c]);
        save_all(&mut s);
        assert!(s.editor.bufs.get(&file("a.rs").id()).unwrap().saving, "clean path file is saved");
        let stale = s.editor.bufs.get(&file("b.rs").id()).unwrap();
        assert!(!stale.saving, "stale file is not written over");
        assert!(stale.stale, "its conflict state stays");
        assert!(s.notice.as_deref().is_some_and(|n| n.contains("b.rs")), "the stale conflict is reported per file: {:?}", s.notice);
        assert!(!s.editor.bufs.get(&file("c.rs").id()).unwrap().saving, "clean file is not saved");
    }

    #[test]
    fn preview_is_not_persisted_and_old_layouts_still_load() {
        let mut l = crate::layout::Layout::default();
        l.focused_mut().tabs = vec![Tab::Session("s1".into()), Tab::File(file("a.rs"))];
        l.focused_mut().active = Some(0);
        l.focused_mut().preview = Some(Tab::File(file("a.rs")));
        let saved = serde_json::to_string(&l).unwrap();
        assert!(!saved.contains("preview"), "the preview flag is not persisted: {saved}");
        let again = match crate::layout::Layout::from_saved(&saved) { Some(l) => l, None => panic!("a layout without preview loads: {saved}") };
        assert_eq!(again.group(1).unwrap().tabs, l.group(1).unwrap().tabs);
        assert_eq!(again.group(1).unwrap().preview, None, "older layouts load and a restart pins the preview");
    }

    #[test]
    fn the_new_tab_commands_have_rune_keys_and_palette_rows() {
        for (id, key) in [("layout.tab_reopen", "cmd+shift+t"), ("layout.tab_mru_next", "ctrl+tab"), ("layout.tab_mru_prev", "ctrl+shift+tab"), ("editor.save_all", "cmd+alt+s")] {
            let c = crate::commands::by_id(id).expect(id);
            assert_eq!(c.key.as_deref(), Some(key), "{id}");
            assert_eq!(c.clients, "nsh");
            assert!(crate::commands::implemented(id));
        }
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let s = State::new(app.handle());
        let rows = crate::commands::all().iter().filter(|c| c.id == "editor.save_all").count();
        assert_eq!(rows, 1);
        // None of the new chords was taken by another command.
        for key in ["cmd+shift+t", "ctrl+tab", "ctrl+shift+tab", "cmd+alt+s"] {
            let owners: Vec<&str> = crate::commands::all().iter().filter(|c| c.key.as_deref() == Some(key) || c.aliases.iter().any(|a| a == key)).map(|c| c.id.as_str()).collect();
            assert_eq!(owners.len(), 1, "{key} is owned only once: {owners:?}");
        }
        let _ = s;
    }
}
