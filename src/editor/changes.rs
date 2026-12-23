//! Gutter change markers for Source editor tabs: the current buffer (unsaved edits included)
//! diffed against `HEAD`, a per-change peek with revert-this-change, and F7/⇧F7 navigation.
//! Markers are cached per file on load, HEAD reply and edit; nothing is diffed while drawing.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use rune::{El, Tx, col, el, row, text};
use rune_kit::{CodeLayoutHandle, GutterLineFill, GutterMarker, MarkerEvent};
use serde_json::Value;

use crate::app::State;
use crate::diff::{self, DiffLine, LineKind};
use crate::layout::FileRef;
use crate::theme::Tokens;
use crate::ui::META;

/// Files at or over this size defer marker recomputation until edits settle.
pub const BIG_LINES: usize = 4000;
pub const BIG_BYTES: usize = 128 * 1024;
pub const DEBOUNCE_SECS: f64 = 0.25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind { Added, Modified, Deleted }

/// The identity of one change, kept by the peek so revert can re-find the same block in the
/// current buffer instead of trusting a stale line number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeSig {
    pub old_lines: Vec<String>,
    pub new_lines: Vec<String>,
    pub context_before: Option<String>,
    pub context_after: Option<String>,
    pub old_start: usize,
    pub new_start: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeBlock {
    pub sig: ChangeSig,
    /// The one-based change number from the shared line-diff numbering.
    pub number: usize,
    pub lines: Vec<DiffLine>,
    /// 0-based current-buffer line for the gutter marker (deletions use the boundary line).
    pub marker_line: usize,
    pub new_start: usize,
    pub new_count: usize,
    pub kind: ChangeKind,
}

/// Parse the cached full-text diff into its change blocks.
pub fn blocks(head: &str, current: &str) -> Vec<ChangeBlock> {
    let doc = diff::doc_from_texts("HEAD", "", head, current, None);
    let Some(file) = doc.files.first() else { return Vec::new() };
    let mut out = Vec::new();
    for section in &file.sections {
        for hunk in &section.hunks {
            let lines = &hunk.lines;
            let mut i = 0;
            while i < lines.len() {
                let Some(no) = lines[i].change else { i += 1; continue };
                let start = i;
                while i < lines.len() && lines[i].change == Some(no) { i += 1; }
                let block_lines = &lines[start..i];
                let prev = start.checked_sub(1).and_then(|p| lines.get(p)).filter(|l| l.kind == LineKind::Ctx);
                let next = lines.get(i).filter(|l| l.kind == LineKind::Ctx);
                let dels: Vec<&DiffLine> = block_lines.iter().filter(|l| l.kind == LineKind::Del).collect();
                let adds: Vec<&DiffLine> = block_lines.iter().filter(|l| l.kind == LineKind::Add).collect();
                let kind = if !adds.is_empty() && !dels.is_empty() { ChangeKind::Modified }
                    else if !adds.is_empty() { ChangeKind::Added } else { ChangeKind::Deleted };
                let new_start = if let Some(a) = adds.first() {
                    a.new_no.map(|n| n.saturating_sub(1)).unwrap_or(0)
                } else if let Some(n) = next.and_then(|l| l.new_no) {
                    n.saturating_sub(1)
                } else if let Some(p) = prev.and_then(|l| l.new_no) {
                    p
                } else { 0 };
                let old_start = if let Some(d) = dels.first() {
                    d.old_no.map(|n| n.saturating_sub(1)).unwrap_or(0)
                } else if let Some(n) = next.and_then(|l| l.old_no) {
                    n.saturating_sub(1)
                } else if let Some(p) = prev.and_then(|l| l.old_no) {
                    p
                } else { 0 };
                let new_count = adds.len();
                let marker_line = if new_count > 0 { new_start }
                    else if let Some(n) = next.and_then(|l| l.new_no) { n.saturating_sub(1) }
                    else if let Some(p) = prev.and_then(|l| l.new_no) { p.saturating_sub(1) }
                    else { 0 };
                let sig = ChangeSig {
                    old_lines: dels.iter().map(|l| l.text.clone()).collect(),
                    new_lines: adds.iter().map(|l| l.text.clone()).collect(),
                    context_before: prev.map(|l| l.text.clone()),
                    context_after: next.map(|l| l.text.clone()),
                    old_start,
                    new_start,
                };
                out.push(ChangeBlock { sig, number: no, lines: block_lines.to_vec(), marker_line, new_start, new_count, kind });
            }
        }
    }
    out
}

/// Replace lines `start..end` of `text` with `with`, leaving every other byte alone (a file with
/// mixed line endings keeps them) and keeping whether the text ends in a newline.
fn splice_lines(text: &str, start: usize, end: usize, with: &[String]) -> Option<String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let start = start.min(lines.len());
    if end < start || end > lines.len() { return None; }
    let eol_of = |l: &&str| if l.ends_with("\r\n") { "\r\n" } else { "\n" };
    // The replaced lines' own ending, else a neighbour's.
    let eol = lines[start..end].first().or_else(|| lines[..start].last()).or_else(|| lines.first()).map_or("\n", eol_of);
    let mut out: String = lines[..start].concat();
    if !with.is_empty() && !out.is_empty() && !out.ends_with('\n') { out.push_str(eol); }
    for line in with { out.push_str(line); out.push_str(eol); }
    out.push_str(&lines[end..].concat());
    if !text.ends_with('\n') && out.ends_with('\n') {
        out.pop();
        if out.ends_with('\r') { out.pop(); }
    }
    Some(out)
}

/// Replace just the change described by `sig` in `current` with its HEAD lines, as a pure text
/// transform. Recomputes the diff against `current` and refuses (`None`) when the block no longer
/// matches, so a stale peek never edits another region. Line endings and final newline follow
/// `current`.
pub fn revert_text(head: &str, current: &str, sig: &ChangeSig) -> Option<String> {
    let current_blocks = blocks(head, current);
    let matches: Vec<&ChangeBlock> = current_blocks.iter().filter(|b| {
        b.sig.old_lines == sig.old_lines && b.sig.new_lines == sig.new_lines
            && b.sig.context_before == sig.context_before && b.sig.context_after == sig.context_after
    }).collect();
    let block = match matches.len() {
        0 => return None,
        1 => matches[0],
        _ => {
            let mut best: Option<(usize, &ChangeBlock)> = None;
            let mut tie = false;
            for b in matches {
                let d = b.new_start.abs_diff(sig.new_start);
                match best {
                    None => best = Some((d, b)),
                    Some((bd, _)) if d < bd => { best = Some((d, b)); tie = false; }
                    Some((bd, _)) if d == bd => tie = true,
                    _ => {}
                }
            }
            if tie { return None; }
            best?.1
        }
    };
    splice_lines(current, block.new_start, block.new_start.saturating_add(block.new_count), &block.sig.old_lines)
}

enum HeadStatus { Loading, Ready(String), None }

impl HeadStatus {
    fn text(&self) -> Option<&str> { match self { HeadStatus::Ready(s) => Some(s), _ => None } }
}

struct FileState {
    generation: u64,
    head: HeadStatus,
    blocks: Vec<ChangeBlock>,
    pending_at: Option<f64>,
    /// Index into `blocks` of the change F7 last visited.
    current: Option<usize>,
}

#[derive(Clone)]
pub struct Peek {
    pub file_id: String,
    pub number: usize,
    pub block: ChangeBlock,
    pub total: usize,
}

#[derive(Default)]
pub struct ChangesState {
    files: HashMap<String, FileState>,
    layout: HashMap<String, CodeLayoutHandle>,
    pub peek: Option<Peek>,
    next_gen: u64,
}

#[derive(Default)]
pub struct Gutter {
    pub markers: Vec<GutterMarker>,
    pub fills: Vec<GutterLineFill>,
    pub lanes: usize,
}

pub fn eligible(s: &State, id: &str) -> bool {
    s.editor.bufs.get(id).is_some_and(|b| !b.file.project.is_empty() && b.file.project != "local")
}

fn is_big(text: &str) -> bool {
    text.len() >= BIG_BYTES || text.bytes().filter(|b| *b == b'\n').take(BIG_LINES).count() >= BIG_LINES
}

fn next_gen(state: &mut ChangesState) -> u64 {
    state.next_gen = state.next_gen.wrapping_add(1).max(1);
    state.next_gen
}

fn ensure_layout(s: &mut State, id: &str) {
    if !s.editor.changes.layout.contains_key(id) {
        s.editor.changes.layout.insert(id.to_owned(), CodeLayoutHandle::new());
    }
}

pub fn layout_handle(s: &State, id: &str) -> Option<CodeLayoutHandle> {
    s.editor.changes.layout.get(id).cloned()
}

fn head_query(s: &State, file: &FileRef) -> String {
    let project = &file.project;
    let root = file.root.trim_end_matches('/');
    let main = s.model.projects.get(project).map(|p| p.path.trim_end_matches('/'));
    let mut q = format!("/api/project/{}/git/file?path={}&ref=HEAD",
        crate::panes::encode(project), crate::panes::encode(&file.path));
    if main != Some(root) && !root.is_empty() {
        q.push_str(&format!("&worktree={}", crate::panes::encode(root)));
    }
    q
}

fn send_head(s: &mut State, id: String, file: &FileRef, load_gen: u64) -> bool {
    if !eligible(s, &id) { return false; }
    let q = head_query(s, file);
    let id_cb = id.clone();
    crate::net::send(&s.handle, "GET", q, None, move |s: &mut State, r, _| {
        let Some(entry) = s.editor.changes.files.get_mut(&id_cb) else { return };
        let head = match r {
            Ok(v) if v.get("exists").and_then(Value::as_bool) == Some(true) => v.get("text").and_then(Value::as_str).map(str::to_owned),
            _ => None,
        };
        let text = s.editor.bufs.get(&id_cb).map(|b| b.edit.text.as_str());
        if !accept_head(entry, load_gen, head, text) { return; }
        sync_peek(s, &id_cb);
        s.model.bump();
    });
    true
}

fn accept_head(entry: &mut FileState, load_gen: u64, head: Option<String>, current: Option<&str>) -> bool {
    if entry.generation != load_gen { return false; }
    entry.head = head.map(HeadStatus::Ready).unwrap_or(HeadStatus::None);
    entry.pending_at = None;
    recompute_entry(entry, current);
    true
}

fn recompute_entry(entry: &mut FileState, current: Option<&str>) -> bool {
    let next = match (entry.head.text(), current) {
        (Some(head), Some(current)) => blocks(head, current),
        _ => Vec::new(),
    };
    let changed = next != entry.blocks;
    entry.blocks = next;
    changed
}

/// A file buffer was just loaded (or reloaded): start reading its HEAD text and reset markers.
pub fn on_load(s: &mut State, file: &FileRef) {
    let id = file.id();
    if !eligible(s, &id) {
        s.editor.changes.files.remove(&id);
        s.editor.changes.layout.remove(&id);
        if s.editor.changes.peek.as_ref().is_some_and(|p| p.file_id == id) { s.editor.changes.peek = None; }
        return;
    }
    ensure_layout(s, &id);
    let load_gen = next_gen(&mut s.editor.changes);
    s.editor.changes.files.insert(id.clone(), FileState { generation: load_gen, head: HeadStatus::Loading, blocks: Vec::new(), pending_at: None, current: None });
    if s.editor.changes.peek.as_ref().is_some_and(|p| p.file_id == id) { s.editor.changes.peek = None; }
    send_head(s, id, file, load_gen);
}

/// Follow a renamed or moved file, keeping its gutter state.
pub fn remap(s: &mut State, old: &str, new: &str) {
    if old == new { return; }
    if let Some(v) = s.editor.changes.files.remove(old) { s.editor.changes.files.insert(new.to_owned(), v); }
    if let Some(v) = s.editor.changes.layout.remove(old) { s.editor.changes.layout.insert(new.to_owned(), v); }
    if s.editor.changes.peek.as_ref().is_some_and(|p| p.file_id == old) {
        if let Some(p) = s.editor.changes.peek.as_mut() { p.file_id = new.to_owned(); }
    }
}

/// Drop all state for a closed file.
pub fn forget(s: &mut State, id: &str) {
    s.editor.changes.files.remove(id);
    s.editor.changes.layout.remove(id);
    if s.editor.changes.peek.as_ref().is_some_and(|p| p.file_id == id) { s.editor.changes.peek = None; }
}

pub fn retain_open(s: &mut State, open: &HashSet<String>) {
    s.editor.changes.files.retain(|id, _| open.contains(id));
    s.editor.changes.layout.retain(|id, _| open.contains(id));
    if s.editor.changes.peek.as_ref().is_some_and(|p| !open.contains(&p.file_id)) { s.editor.changes.peek = None; }
}

/// The buffer text changed (keyboard, paste or a programmatic edit). Small files update markers
/// now; big ones wait for a debounce tick in `poll`.
pub fn edited(s: &mut State, id: &str, clock: f64, tx: Option<&mut Tx>) {
    let big = s.editor.bufs.get(id).is_some_and(|b| is_big(&b.edit.text));
    let Some(entry) = s.editor.changes.files.get_mut(id) else { return };
    if entry.head.text().is_none() { return; }
    if big {
        entry.pending_at = Some(clock + DEBOUNCE_SECS);
        if let Some(tx) = tx { tx.wake_after(Duration::from_millis((DEBOUNCE_SECS * 1000.0) as u64)); }
        return;
    }
    entry.pending_at = None;
    let text = s.editor.bufs.get(id).map(|b| b.edit.text.as_str());
    recompute_entry(entry, text);
    sync_peek(s, id);
}

/// Apply pending debounced marker recomputations; true when a marker set changed.
pub fn poll(s: &mut State, clock: f64) -> bool {
    let due: Vec<String> = s.editor.changes.files.iter()
        .filter(|(_, e)| e.pending_at.is_some_and(|at| at <= clock)).map(|(id, _)| id.clone()).collect();
    let mut any = false;
    for id in due {
        let text = s.editor.bufs.get(&id).map(|b| b.edit.text.as_str());
        if let Some(entry) = s.editor.changes.files.get_mut(&id) {
            entry.pending_at = None;
            if recompute_entry(entry, text) { any = true; }
        }
        sync_peek(s, &id);
    }
    any
}

/// Re-run the markers for one file from its cached HEAD text (after a revert).
fn recompute_id(s: &mut State, id: &str) {
    let text = s.editor.bufs.get(id).map(|b| b.edit.text.as_str());
    if let Some(entry) = s.editor.changes.files.get_mut(id) { recompute_entry(entry, text); }
    sync_peek(s, id);
}

fn sync_peek(s: &mut State, id: &str) {
    let Some(peek) = s.editor.changes.peek.as_ref().filter(|p| p.file_id == id) else { return };
    let Some(entry) = s.editor.changes.files.get(id) else { s.editor.changes.peek = None; return };
    let found = entry.blocks.iter().find(|b| {
        b.sig.old_lines == peek.block.sig.old_lines && b.sig.new_lines == peek.block.sig.new_lines
            && b.sig.context_before == peek.block.sig.context_before && b.sig.context_after == peek.block.sig.context_after
    });
    match found {
        Some(block) => {
            let number = block.number;
            let block = block.clone();
            let total = entry.blocks.len();
            s.editor.changes.peek = Some(Peek { file_id: id.to_owned(), number, block, total });
        }
        None => s.editor.changes.peek = None,
    }
}

fn reload_head(s: &mut State, id: &str) {
    let Some(file) = s.editor.bufs.get(id).map(|b| b.file.clone()) else { return };
    if !eligible(s, id) { return; }
    ensure_layout(s, id);
    if !s.editor.changes.files.contains_key(id) {
        let load_gen = next_gen(&mut s.editor.changes);
        s.editor.changes.files.insert(id.to_owned(), FileState { generation: load_gen, head: HeadStatus::Loading, blocks: Vec::new(), pending_at: None, current: None });
        send_head(s, id.to_owned(), &file, load_gen);
        return;
    }
    let load_gen = next_gen(&mut s.editor.changes);
    if let Some(entry) = s.editor.changes.files.get_mut(id) {
        entry.generation = load_gen;
        entry.head = HeadStatus::Loading;
        entry.blocks.clear();
        entry.pending_at = None;
    }
    sync_peek(s, id);
    send_head(s, id.to_owned(), &file, load_gen);
}

fn changed_head(s: &mut State, project: &str, workspace: Option<&str>) {
    let ids: Vec<String> = s.editor.bufs.iter().filter(|(_, b)| {
        b.file.project == project && workspace.is_none_or(|w| b.file.root.trim_end_matches('/') == w.trim_end_matches('/'))
    }).map(|(id, _)| id.clone()).collect();
    for id in ids { reload_head(s, &id); }
}

/// `git.changed`: HEAD or the index may have moved in this project/worktree.
pub fn git_event(s: &mut State, ev: &Value) {
    let d = ev.get("data").unwrap_or(ev);
    let project = d.get("project_id").and_then(Value::as_str).unwrap_or("");
    if project.is_empty() { return; }
    let workspace = d.get("worktree").or_else(|| d.get("workspace")).and_then(Value::as_str);
    changed_head(s, project, workspace);
}

/// `files.changed`: a Git-sourced or wide invalidation may mean HEAD moved.
pub fn files_event(s: &mut State, ev: &Value) {
    let d = ev.get("data").unwrap_or(ev);
    let project = d.get("project_id").and_then(Value::as_str).unwrap_or("");
    if project.is_empty() { return; }
    let wide = d.get("all").and_then(Value::as_bool) == Some(true)
        || d.get("polling").and_then(Value::as_bool) == Some(true)
        || d.get("omitted").and_then(Value::as_u64).unwrap_or(0) > 0;
    if d.get("source").and_then(Value::as_str) != Some("git") && !wide { return; }
    let workspace = d.get("worktree").or_else(|| d.get("workspace")).and_then(Value::as_str);
    changed_head(s, project, workspace);
}

/// Build the gutter markers and line fills from the cached blocks.
pub fn gutter(s: &State, id: &str, t: &Tokens) -> Gutter {
    let Some(entry) = s.editor.changes.files.get(id) else { return Gutter::default() };
    if entry.blocks.is_empty() { return Gutter { lanes: usize::from(eligible(s, id)), ..Gutter::default() }; }
    let total = entry.blocks.len();
    let mut markers = Vec::new();
    let mut fills = Vec::new();
    for b in &entry.blocks {
        let (color, icon, name) = match b.kind {
            ChangeKind::Added => (t.success, &crate::icons::GIT_ADDED, "Added"),
            ChangeKind::Modified => (t.warning, &crate::icons::GIT_MODIFIED, "Modified"),
            ChangeKind::Deleted => (t.error, &crate::icons::GIT_DELETED, "Deleted"),
        };
        if b.new_count > 0 {
            for line in b.new_start..(b.new_start + b.new_count) {
                fills.push(GutterLineFill::line(line).left_bar(2.0, color).bg(color.alpha(0.14)));
            }
        }
        markers.push(GutterMarker::new(format!("change:{}", b.number), b.marker_line, icon)
            .lane(0).color(color)
            .label(format!("{name} lines at line {}", b.marker_line + 1))
            .help(format!("Show change {} of {total} ({})", b.number, name.to_lowercase())));
    }
    Gutter { markers, fills, lanes: usize::from(eligible(s, id)) }
}

/// A gutter marker was clicked: open the peek on its change.
pub fn marker_pressed(s: &mut State, file_id: &str, ev: &MarkerEvent, tx: &mut Tx) {
    let Some(number) = ev.id.strip_prefix("change:").and_then(|x| x.parse::<usize>().ok()) else { return };
    open_change(s, file_id, number, tx);
}

fn open_change(s: &mut State, file_id: &str, number: usize, tx: &mut Tx) {
    let Some(entry) = s.editor.changes.files.get(file_id) else { return };
    let Some((index, block)) = entry.blocks.iter().enumerate().find(|(_, b)| b.number == number).map(|(i, b)| (i, b.clone())) else { return };
    let total = entry.blocks.len();
    s.editor.changes.files.get_mut(file_id).unwrap().current = Some(index);
    s.editor.changes.peek = Some(Peek { file_id: file_id.to_owned(), number: block.number, block, total });
    s.model.bump();
    tx.instant();
}

pub fn escape(s: &mut State) -> bool {
    if s.editor.changes.peek.take().is_some() { s.model.bump(); true } else { false }
}

/// Previous/next change in the open peek.
pub fn peek_step(s: &mut State, forward: bool, tx: &mut Tx) {
    let Some(peek) = s.editor.changes.peek.clone() else { return };
    let id = peek.file_id.clone();
    let Some(entry) = s.editor.changes.files.get(&id) else { return };
    let total = entry.blocks.len();
    if total == 0 { return; }
    let cur = entry.blocks.iter().position(|b| b.number == peek.number).or_else(|| entry.blocks.iter().position(|b| b.sig == peek.block.sig));
    let Some(next) = diff::step_change(cur, total, forward) else { return };
    let block = entry.blocks[next].clone();
    if let Some(entry) = s.editor.changes.files.get_mut(&id) { entry.current = Some(next); }
    s.editor.changes.peek = Some(Peek { file_id: id, number: block.number, block, total });
    s.model.bump();
    tx.instant();
}

/// F7/⇧F7 in a Source editor tab: move the caret to the next/previous change.
pub fn step(s: &mut State, id: &str, forward: bool, tx: &mut Tx) {
    let caret_line = s.editor.bufs.get(id).map(|b| {
        let to = b.edit.focus.min(b.edit.text.len());
        b.edit.text[..to].bytes().filter(|c| *c == b'\n').count()
    }).unwrap_or(0);
    let Some(entry) = s.editor.changes.files.get_mut(id) else { return };
    let total = entry.blocks.len();
    if total == 0 { return; }
    let cur = entry.current.filter(|c| *c < total);
    let next = match cur {
        Some(c) => diff::step_change(Some(c), total, forward).unwrap_or(0),
        None => if forward {
            entry.blocks.iter().position(|b| b.marker_line >= caret_line).unwrap_or(0)
        } else {
            entry.blocks.iter().rposition(|b| b.marker_line <= caret_line).unwrap_or(total - 1)
        }
    };
    entry.current = Some(next);
    let block = entry.blocks[next].clone();
    let line = block.marker_line;
    if s.editor.changes.peek.as_ref().is_some_and(|p| p.file_id == id) {
        s.editor.changes.peek = Some(Peek { file_id: id.to_owned(), number: block.number, block, total });
    }
    if let Some(buf) = s.editor.bufs.get_mut(id) {
        super::apply_line(buf, line + 1, Some(1));
        let path = buf.file.path.clone();
        super::reveal_line(tx, &path);
    }
    s.model.bump();
    tx.instant();
}

/// The active tab is a normal Source editor (not a diff, preview, image or video tab).
pub fn active_source(s: &State) -> Option<String> {
    let file = super::active_file(s)?;
    let id = file.id();
    if !s.editor.bufs.contains_key(&id) { return None; }
    if crate::editor::is_image(&file.path) || crate::editor::is_video(&file.path) { return None; }
    if s.toggled.contains(&format!("diff:{id}")) { return None; }
    if crate::editor::is_markdown(&file.path) && !s.toggled.contains(&format!("source:{id}")) { return None; }
    Some(id)
}

/// Revert the peeked change in the buffer as one undo step. Never saves.
pub fn revert(s: &mut State, tx: &mut Tx) {
    let Some(peek) = s.editor.changes.peek.clone() else { return };
    let id = peek.file_id.clone();
    let Some(head) = s.editor.changes.files.get(&id).and_then(|e| e.head.text().map(str::to_owned)) else {
        s.notice = Some("HEAD text is unavailable; this change cannot be reverted.".into());
        s.model.bump();
        return;
    };
    let Some(buf) = s.editor.bufs.get_mut(&id) else { return };
    let current = buf.edit.text.clone();
    match revert_text(&head, &current, &peek.block.sig) {
        Some(next) => {
            if next != current { buf.edit.replace_text_recorded(next); }
            s.editor.changes.peek = None;
            recompute_id(s, &id);
            s.model.bump();
            tx.instant();
        }
        None => {
            s.notice = Some("That change moved or changed in the buffer; reopen its marker to revert it.".into());
            s.model.bump();
        }
    }
}

fn peek_button(label: &'static str, key: &'static str, help: &'static str, on: impl Fn(&mut State, &mut Tx) + 'static, t: &Tokens) -> El {
    el().key(key).h(24.0).px(8.0).radius(3.0).center().role("button").label(label).help(help).hover_fill(t.hover)
        .child(text(label).font(META).color(t.secondary))
        .on_press(move |s: &mut State, tx: &mut Tx| on(s, tx))
}

/// The peek panel and its positioned content offset inside the editor's scroll area.
pub fn peek_overlay(s: &State, id: &str, t: &Tokens, window_w: f32) -> Option<(El, f32, f32)> {
    let peek = s.editor.changes.peek.as_ref().filter(|p| p.file_id == id)?;
    let width = 540.0_f32.min((window_w * 0.55).max(320.0));
    let header = row().w_full().gap(8.0).center_y()
        .child(text(format!("{} of {}", peek.number, peek.total)).font(META).color(t.secondary).key("change-peek-position"))
        .child(el().grow(1.0))
        .child(peek_button("↑", "change-peek-prev", "Previous change (⇧F7)", |s, tx| peek_step(s, false, tx), t))
        .child(peek_button("↓", "change-peek-next", "Next change (F7)", |s, tx| peek_step(s, true, tx), t))
        .child(peek_button("Close", "change-peek-close", "Close (Esc)", |s, _| { s.editor.changes.peek = None; s.model.bump(); }, t));
    let key = format!("peek:{id}:{}", peek.number);
    let diff = crate::diff_view::change_lines(s, &key, &peek.block.lines, width - 20.0, t);
    let footer = row().w_full().gap(8.0).center_y()
        .child(el().grow(1.0))
        .child(peek_button("Revert this change", "change-peek-revert", "Replace this block with the HEAD lines (does not save)", |s, tx| revert(s, tx), t));
    let panel = col().key("change-peek").w(width).padding(10.0).gap(6.0).radius(6.0)
        .fill(t.raised).border(1.0, t.border_strong).child(header).child(diff).child(footer);

    let line = peek.block.marker_line;
    let line_h = 18.0;
    let pad = 8.0;
    let viewport_h = s.editor.heights.get(id).copied().filter(|h| *h > 0.0).unwrap_or(420.0);
    let handle = s.editor.changes.layout.get(id);
    let (line_y, scroll_y) = match handle {
        Some(h) => (h.y_for_line_col(line, 0).unwrap_or(line as f32 * line_h), h.scroll_offset()[1]),
        None => (line as f32 * line_h, 0.0),
    };
    let est_h = 86.0 + peek.block.lines.len() as f32 * 20.0;
    let mut y = pad + line_y + line_h;
    if y + est_h - scroll_y > viewport_h - pad { y = pad + line_y - est_h; }
    let min_y = scroll_y + pad;
    let max_y = (scroll_y + viewport_h - est_h - pad).max(min_y);
    let y = y.clamp(min_y, max_y);
    let x = 68.0_f32.min((window_w * 0.06).max(24.0));
    Some((panel.absolute(x, y), x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(head: &str, current: &str) -> Vec<(ChangeKind, usize, usize)> {
        blocks(head, current).into_iter().map(|b| (b.kind, b.marker_line, b.new_start)).collect()
    }

    #[test]
    fn markers_cover_add_modify_and_delete_at_start_middle_end() {
        assert_eq!(kinds("a\nb\nc\n", "x\na\nb\nc\n"), [(ChangeKind::Added, 0, 0)]);
        assert_eq!(kinds("a\nb\nc\n", "a\nB\nc\n"), [(ChangeKind::Modified, 1, 1)]);
        assert_eq!(kinds("a\nb\nc\n", "a\nc\n"), [(ChangeKind::Deleted, 1, 1)]);
        assert_eq!(kinds("a\nb\nc\n", "a\nb\nc\nd\n"), [(ChangeKind::Added, 3, 3)]);
        assert_eq!(kinds("a\nb\nc\n", "a\nb\nX\n"), [(ChangeKind::Modified, 2, 2)]);
        assert_eq!(kinds("a\nb\nc\n", "a\nb\n"), [(ChangeKind::Deleted, 1, 2)]);
        assert_eq!(kinds("a\nb\nc\n", ""), [(ChangeKind::Deleted, 0, 0)]);
    }

    #[test]
    fn markers_handle_crlf_and_missing_final_newline() {
        let b = blocks("a\r\nb\r\nc\r\n", "a\r\nB\r\nc\r\n");
        assert_eq!(b.len(), 1);
        assert_eq!((b[0].kind, b[0].sig.old_lines.clone(), b[0].sig.new_lines.clone()), (ChangeKind::Modified, vec!["b".into()], vec!["B".into()]));
        let b = blocks("a\nb\nc", "a\nb\nc\nd");
        assert_eq!((b.len(), b[0].kind, b[0].marker_line), (1, ChangeKind::Added, 3));
        let b = blocks("a\nb\nc", "a\nb");
        assert_eq!((b.len(), b[0].kind, b[0].marker_line), (1, ChangeKind::Deleted, 1));
    }

    #[test]
    fn markers_follow_unsaved_buffer_edits() {
        let head = "one\ntwo\nthree\n";
        assert!(blocks(head, head).is_empty());
        assert_eq!(kinds(head, "one\ntwo\nthree\nfour\n"), [(ChangeKind::Added, 3, 3)]);
        assert_eq!(kinds(head, "one\nTWO\nthree\n"), [(ChangeKind::Modified, 1, 1)]);
        assert_eq!(kinds(head, "one\nthree\n"), [(ChangeKind::Deleted, 1, 1)]);
    }

    #[test]
    fn revert_text_handles_each_kind_and_keeps_line_endings_and_final_newline() {
        let sig = |head: &str, cur: &str| blocks(head, cur).into_iter().next().unwrap();
        // Added
        let (h, c) = ("a\nb\n", "x\na\nb\n");
        let s = sig(h, c);
        let back = revert_text(h, c, &s.sig).unwrap();
        assert_eq!(back, h);
        // Modified
        let (h, c) = ("a\nb\nc\n", "a\nB\nc\n");
        let s = sig(h, c);
        assert_eq!(revert_text(h, c, &s.sig).unwrap(), h);
        // Deleted (middle and end)
        let (h, c) = ("a\nb\nc\n", "a\nc\n");
        let s = sig(h, c);
        assert_eq!(revert_text(h, c, &s.sig).unwrap(), h);
        let (h, c) = ("a\nb\n", "a\n");
        let s = sig(h, c);
        assert_eq!(revert_text(h, c, &s.sig).unwrap(), h);
        // CRLF stays CRLF
        let (h, c) = ("a\r\nb\r\nc\r\n", "a\r\nB\r\nc\r\n");
        let s = sig(h, c);
        assert_eq!(revert_text(h, c, &s.sig).unwrap(), h);
        // No trailing newline stays without one
        let (h, c) = ("a\nb", "a\nB");
        let s = sig(h, c);
        assert_eq!(revert_text(h, c, &s.sig).unwrap(), h);
    }

    #[test]
    fn revert_leaves_mixed_line_endings_elsewhere_alone() {
        let (head, current) = ("a\nb\r\nc\nd\r\n", "a\nb\r\nC\nd\r\n");
        let sig = blocks(head, current).into_iter().next().unwrap().sig;
        assert_eq!(revert_text(head, current, &sig).unwrap(), head);
        assert_eq!(splice_lines("a\nb", 2, 2, &["c".to_owned()]).unwrap(), "a\nb\nc");
        assert_eq!(splice_lines("a\nb", 1, 2, &[]).unwrap(), "a");
        assert_eq!(splice_lines("a\n", 0, 5, &[]), None);
    }

    #[test]
    fn revert_after_edits_above_still_replaces_that_block_only() {
        let head = "a\nb\nc\nd\n";
        let edited = "a\nb\nC\nd\n";
        let peek_sig = blocks(head, edited).into_iter().next().unwrap().sig;
        // Insert a line and another change above; the peeked block moved down but is unchanged.
        let moved = "top\nmore\na\nnew\nb\nC\nd\n";
        let got = revert_text(head, moved, &peek_sig).unwrap();
        assert_eq!(got, "top\nmore\na\nnew\nb\nc\nd\n");
    }

    #[test]
    fn stale_signature_does_not_touch_a_changed_or_different_region() {
        let head = "a\nb\nc\n";
        let peek_sig = blocks(head, "a\nB\nc\n").into_iter().next().unwrap().sig;
        // The same block was edited again: its new lines differ, so revert refuses.
        assert_eq!(revert_text(head, "a\nB2\nc\n", &peek_sig), None);
        // Another region changed while the peeked block is gone: refuses rather than guessing.
        assert_eq!(revert_text(head, "a\nb\nc\nd\n", &peek_sig), None);
    }

    #[test]
    fn a_stale_head_reply_is_dropped_and_never_marks_the_file() {
        let head = "a\nb\n";
        let current = "a\nB\n";
        let mut entry = FileState { generation: 2, head: HeadStatus::Loading, blocks: Vec::new(), pending_at: None, current: None };
        assert!(!accept_head(&mut entry, 1, Some(head.to_owned()), Some(current)));
        assert!(matches!(entry.head, HeadStatus::Loading) && entry.blocks.is_empty(), "old generation dropped");
        assert!(accept_head(&mut entry, 2, Some(head.to_owned()), Some(current)));
        assert_eq!(entry.blocks.len(), 1);
        assert_eq!(entry.blocks[0].kind, ChangeKind::Modified);
    }

    fn state_with_head(head: &str, base: &str, current: &str) -> (State, FileRef) {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        let file = FileRef { project: "p1".into(), root: "/w".into(), path: "a.rs".into() };
        let id = file.id();
        s.editor.bufs.insert(id.clone(), crate::editor::FileBuf {
            edit: rune::TextEdit::new(current), base: base.to_owned(), revision: "r1".into(),
            file: file.clone(), session: None, saving: false, stale: false, error: None,
        });
        let generation = next_gen(&mut s.editor.changes);
        s.editor.changes.files.insert(id, FileState {
            generation, head: HeadStatus::Ready(head.to_owned()), blocks: blocks(head, current),
            pending_at: None, current: None,
        });
        (s, file)
    }

    #[test]
    fn editing_in_a_diff_updates_the_source_gutter_markers() {
        let (mut s, file) = state_with_head("a\nb\nc\n", "a\nb\nc\n", "a\nb\nc\n");
        let id = file.id();
        s.toggled.insert(format!("diff:{id}"));
        crate::diff_view::refresh_buffer_doc(&mut s, &id);
        let key = format!("buffer:{id}");
        let target = crate::diff_edit::editable_for(&s, &key).expect("buffer diff is editable");
        let mut tx = rune::Tx::default();
        crate::diff_edit::start_block(&mut s, &mut tx, &key, &target, 1, 1);
        s.diff_edit.edits.get_mut(&key).unwrap().edit.replace_text("B\nNEW");
        crate::diff_edit::commit_block(&mut s, &key);
        let entry = s.editor.changes.files.get(&id).expect("markers stay cached");
        assert_eq!(entry.blocks, blocks("a\nb\nc\n", "a\nB\nNEW\nc\n"), "diff edits refresh the Source gutter markers");
        assert_eq!((entry.blocks.len(), entry.blocks[0].kind), (1, ChangeKind::Modified));
    }

    #[test]
    fn editing_in_source_refreshes_the_buffer_diff_and_markers() {
        let (mut s, file) = state_with_head("a\nb\nc\n", "a\nb\nc\n", "a\nb\nc\n");
        let id = file.id();
        s.toggled.insert(format!("diff:{id}"));
        crate::diff_view::refresh_buffer_doc(&mut s, &id);
        let mut tx = rune::Tx::default();
        s.editor.bufs.get_mut(&id).unwrap().edit.replace_text("a\nB\nc\n");
        crate::editor::source_changed(&mut s, &id, &mut tx);
        let doc = s.diff.buffers.get(&id).expect("buffer diff refreshed");
        assert_eq!((doc.added, doc.removed), (1, 1));
        assert!(doc.files[0].sections[0].hunks[0].lines.iter().any(|l| l.kind == LineKind::Add && l.text == "B"));
        let entry = s.editor.changes.files.get(&id).expect("markers stay cached");
        assert_eq!(entry.blocks, blocks("a\nb\nc\n", "a\nB\nc\n"));
    }
}
