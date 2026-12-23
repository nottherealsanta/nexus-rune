//! Editing the working-copy (right) side of a diff in place: one change block at a time,
//! like live Markdown edits one block. The block editor is a local `TextEdit` over just those
//! buffer lines; every change is spliced into the file's own `FileBuf.edit` with `amend_text`, so
//! the dirty dot, undo, ⌘S, stale-save conflict, close guard and auto-save are the editor's.
//! The diff recomputes on each commit (debounced for large files), never per frame.

use std::collections::HashMap;

use rune::{El, Key, KeyEvent, Mods, TextEdit, Tx};
use rune_kit::{CodeEditor, CodeLayoutOptions, CodeLayoutSnapshot, Kit};

use crate::app::State;
use crate::diff::{DiffDoc, DiffLine, LineKind};
use crate::layout::FileRef;
use crate::theme::Tokens;

const EDIT_STYLE: rune::TextStyle = rune::TextStyle::new(12.0, 400.0).lh(20.0).mono();
const GUTTER_W: f32 = 46.0;

/// Files above this many lines debounce the diff recompute while typing.
pub const DEBOUNCE_LINES: usize = 2000;
/// Delay of the debounced recompute, seconds.
pub const DEBOUNCE_SECS: f64 = 0.25;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditKind {
    Buffer,
    Git { dkey: String, fi: usize, si: usize },
    Compare { id: String },
}

/// Where an editable right side comes from and which working buffer it is.
#[derive(Clone, Debug)]
pub struct EditableTarget {
    pub buffer_id: String,
    pub file: FileRef,
    pub kind: EditKind,
}

pub struct BlockEdit {
    pub buffer_id: String,
    pub start_line: usize,
    pub count: usize,
    pub edit: TextEdit,
    /// The block text last committed to the buffer.
    pub baseline: String,
}

#[derive(Clone)]
struct PendingBlock {
    buffer_id: String,
    start_line: usize,
    count: usize,
}

#[derive(Default)]
pub struct EditState {
    /// The active block being edited in each diff tab, by diff key.
    pub edits: HashMap<String, BlockEdit>,
    /// Edits asked for before the working buffer finished loading.
    pending: HashMap<String, PendingBlock>,
    /// Generation of the latest debounced refresh per buffer; stale timers do nothing.
    publish: HashMap<String, u64>,
    next_seq: u64,
}

/// Whether this diff key's right side is the working copy, and which buffer it is.
pub fn editable_for(s: &State, key: &str) -> Option<EditableTarget> {
    if let Some(id) = key.strip_prefix("buffer:") {
        let buf = s.editor.bufs.get(id)?;
        return Some(EditableTarget { buffer_id: id.to_owned(), file: buf.file.clone(), kind: EditKind::Buffer });
    }
    if let Some(dkey) = key.strip_prefix("git:") {
        let doc = s.docs.diffs.get(dkey)?.as_ref().ok()?;
        let (fi, si) = unstaged_full_section(doc)?;
        let (wt, path) = dkey.split_once('\0')?;
        let file = git_file(s, path, (!wt.is_empty()).then_some(wt))?;
        return Some(EditableTarget { buffer_id: file.id(), file, kind: EditKind::Git { dkey: dkey.to_owned(), fi, si } });
    }
    if let Some(id) = key.strip_prefix("doc:") {
        let tab = s.compare.tabs.get(id)?;
        tab.left_text.as_ref()?;
        let doc = s.diff.docs.get(id)?;
        if !doc.files.iter().any(|f| f.sections.iter().any(|s| s.full)) { return None; }
        return Some(EditableTarget { buffer_id: tab.file.id(), file: tab.file.clone(), kind: EditKind::Compare { id: id.to_owned() } });
    }
    None
}

/// The working-copy file behind a Git diff tab, independent of whether its document is loaded or
/// its right side is currently editable (a staged or failed load still belongs to the same file).
pub fn git_file(s: &State, path: &str, worktree: Option<&str>) -> Option<FileRef> {
    let project = s.project.clone()?;
    let root = worktree.map(str::to_owned).unwrap_or_else(|| s.model.projects.get(&project).map(|p| p.path.clone()).unwrap_or_default());
    Some(FileRef { project, root, path: path.to_owned() })
}

/// The full section labelled "Unstaged" in a Git diff, when it exists (staged, tool and
/// stored-hunk-only sections are never editable).
fn unstaged_full_section(doc: &DiffDoc) -> Option<(usize, usize)> {
    if doc.files.len() != 1 { return None; }
    let file = &doc.files[0];
    file.sections.iter().position(|s| s.full && s.label.as_deref() == Some("Unstaged")).map(|si| (0, si))
}

/// The working buffer behind a diff tab, when its right side is the working copy.
pub fn active_buffer_id(s: &State) -> Option<String> {
    let key = crate::diff_view::active_key(s)?;
    let target = editable_for(s, &key)?;
    s.editor.bufs.contains_key(&target.buffer_id).then_some(target.buffer_id)
}

/// Load the working-copy buffer for a file a diff tab edits, without opening a file tab. The same
/// FileRef gives the same buffer the file's editor tab uses.
pub fn ensure_buffer(s: &mut State, file: FileRef) {
    let id = file.id();
    if s.editor.bufs.contains_key(&id) || file.project.is_empty() { return; }
    let mut q = format!("/api/project/{}/file?path={}", crate::panes::encode(&file.project), crate::panes::encode(&file.path));
    if let Some(sid) = crate::editor::session_for_root(s, &file.project, &file.root) { q.push_str(&format!("&session={sid}")); }
    let f = file.clone();
    let key = id.clone();
    crate::net::send_detailed(&s.handle, "GET", q, None, move |s: &mut State, r, _| {
        if s.editor.bufs.contains_key(&key) { return; }
        match r {
            Ok(v) => {
                let session = crate::editor::session_for_root(s, &f.project, &f.root);
                let content = v.get("content").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
                let revision = v.get("revision").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
                s.editor.bufs.insert(key.clone(), crate::editor::FileBuf {
                    edit: TextEdit::new(content.clone()), base: content, revision, file: f.clone(), session,
                    saving: false, stale: false, error: None,
                });
                crate::diff_view::refresh_buffer_doc(s, &key);
                crate::compare::refresh_for_buffer(s, &key);
                crate::compare::buffer_loaded(s, &key);
                let pending: Vec<String> = s.diff_edit.pending.iter().filter(|(_, p)| p.buffer_id == key).map(|(k, _)| k.clone()).collect();
                for diff_key in pending {
                    if let Some(p) = s.diff_edit.pending.remove(&diff_key) {
                        let text = s.editor.bufs.get(&key).map(|b| b.edit.text.clone()).unwrap_or_default();
                        let count = p.count.min(lines_of(&text).saturating_sub(p.start_line));
                        let block = block_text_of(&text, p.start_line, count);
                        s.diff_edit.edits.insert(diff_key.clone(), BlockEdit {
                            buffer_id: key.clone(), start_line: p.start_line, count, edit: TextEdit::new(block.clone()), baseline: block,
                        });
                    }
                }
                s.model.bump();
            }
            Err(e) => {
                let why = crate::editor::reason_label(e.body.as_ref().and_then(|b| b.get("reason").and_then(serde_json::Value::as_str)).unwrap_or(""));
                s.notice = Some(format!("Could not load {} for editing: {why}", f.path));
                crate::compare::buffer_failed(s, &key, why);
            }
        }
    });
}

/// Begin editing the buffer lines for one block. If the working buffer is still loading, the
/// request is kept and starts as soon as it arrives.
pub fn start_block(s: &mut State, tx: &mut Tx, key: &str, target: &EditableTarget, start_line: usize, count: usize) {
    s.diff_edit.edits.remove(key);
    let Some(buf) = s.editor.bufs.get(&target.buffer_id).map(|b| b.edit.text.clone()) else {
        ensure_buffer(s, target.file.clone());
        s.diff_edit.pending.insert(key.to_owned(), PendingBlock { buffer_id: target.buffer_id.clone(), start_line, count });
        tx.instant();
        return;
    };
    let count = count.min(lines_of(&buf).saturating_sub(start_line));
    let text = block_text_of(&buf, start_line, count);
    s.diff_edit.edits.insert(key.to_owned(), BlockEdit {
        buffer_id: target.buffer_id.clone(), start_line, count, edit: TextEdit::new(text.clone()), baseline: text,
    });
    tx.focus(format!("diff-edit:{key}"), true);
    tx.instant();
    s.model.bump();
}

/// Leave the block editor; edits are already in the buffer.
pub fn leave(s: &mut State, key: &str, tx: &mut Tx) {
    if s.diff_edit.edits.remove(key).is_some() { s.model.bump(); }
    tx.instant();
}

pub fn is_editing(s: &State, key: &str) -> bool { s.diff_edit.edits.contains_key(key) }

/// Whether the block starting at `start_line` is the one currently being edited.
pub fn editing_block(s: &State, key: &str, start_line: usize) -> bool {
    s.diff_edit.edits.get(key).is_some_and(|e| e.start_line == start_line)
}

/// Commit the block editor's text into the shared file buffer and schedule the diff refresh.
pub fn commit_block(s: &mut State, key: &str) {
    let Some(edit) = s.diff_edit.edits.get(key) else { return };
    let buffer_id = edit.buffer_id.clone();
    let (start, count) = (edit.start_line, edit.count);
    let block = edit.edit.text.clone();
    let Some(buf) = s.editor.bufs.get_mut(&buffer_id) else { return };
    let full = buf.edit.text.clone();
    let Some((new_full, new_count)) = replace_line_range(&full, start, count, &block) else { return };
    if new_full != full { buf.edit.amend_text(new_full.clone()); }
    if new_full != full {
        crate::editor::tabs::pin_file(s, &buffer_id);
        crate::editor::changes::edited(s, &buffer_id, crate::fmt::now(), None);
    }
    let baseline = block_text_of(&new_full, start, new_count);
    if let Some(e) = s.diff_edit.edits.get_mut(key) { e.count = new_count; e.baseline = baseline; }
    refresh_after_edit(s, &buffer_id);
    s.model.bump();
}

/// The lines the block editor covers (used by tests and the renderer's bounds checks).
pub fn block_bounds(s: &State, key: &str) -> Option<(usize, usize)> {
    s.diff_edit.edits.get(key).map(|e| (e.start_line, e.count))
}

/// Key chords for the block editor: Esc leaves, undo/redo act on the shared buffer, ⌘S saves the
/// shared buffer through the editor's normal path.
pub fn key(s: &mut State, diff_key: &str, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let plain = ev.mods == Mods::default();
    if ev.key == Key::Escape && plain {
        leave(s, diff_key, tx);
        return true;
    }
    let chord = |c: &str| crate::commands::chord_matches(c, ev);
    if chord("cmd+z") || chord("cmd+shift+z") {
        let Some(buffer_id) = s.diff_edit.edits.get(diff_key).map(|e| e.buffer_id.clone()) else { return false };
        let redo = chord("cmd+shift+z");
        let Some(buf) = s.editor.bufs.get_mut(&buffer_id) else { return false };
        if redo { buf.edit.redo(); } else { buf.edit.undo(); }
        crate::editor::changes::edited(s, &buffer_id, crate::fmt::now(), None);
        refresh_after_edit(s, &buffer_id);
        resync_edit(s, diff_key);
        tx.instant();
        return true;
    }
    if chord("cmd+s") {
        if let Some(buffer_id) = s.diff_edit.edits.get(diff_key).map(|e| e.buffer_id.clone()) {
            crate::editor::save(s, &buffer_id);
            return true;
        }
    }
    false
}

fn resync_edit(s: &mut State, key: &str) {
    let Some((buffer_id, start, old_count)) = s.diff_edit.edits.get(key).map(|e| (e.buffer_id.clone(), e.start_line, e.count)) else { return };
    let Some(text) = s.editor.bufs.get(&buffer_id).map(|b| b.edit.text.clone()) else { return };
    let count = block_count_at(s, key, start).unwrap_or(old_count).min(lines_of(&text).saturating_sub(start));
    let block = block_text_of(&text, start, count);
    if let Some(e) = s.diff_edit.edits.get_mut(key) {
        e.count = count;
        e.edit = TextEdit::new(block.clone());
        e.baseline = block;
    }
}

/// The number of new-side lines in a change block starting at `start_line` in the current doc.
fn block_count_at(s: &State, key: &str, start_line: usize) -> Option<usize> {
    let doc = crate::diff_view::doc_for_key(s, key)?;
    for file in &doc.files {
        for section in &file.sections {
            if !section.full { continue; }
            for hunk in &section.hunks {
                for range in block_ranges(&hunk.lines) {
                    if range.0 == start_line { return Some(range.1); }
                }
            }
        }
    }
    None
}

/// Every changed block's new-side buffer range: 0-based start line and line count (zero for a pure
/// deletion, where the start is the insertion point). Only full sections map to buffer lines.
pub fn block_ranges(lines: &[DiffLine]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let Some(change) = lines[i].change else { i += 1; continue };
        let block_start = i;
        while i < lines.len() && lines[i].change == Some(change) { i += 1; }
        let block = &lines[block_start..i];
        let adds: Vec<&DiffLine> = block.iter().filter(|l| l.kind == LineKind::Add).collect();
        if let Some(first) = adds.first().and_then(|l| l.new_no) {
            out.push((first.saturating_sub(1), adds.len()));
        } else {
            // Pure deletion: insert after the last new-side line before the block.
            let mut insertion = 0usize;
            for line in &lines[..block_start] {
                if let Some(n) = line.new_no { insertion = n; }
            }
            out.push((insertion, 0));
        }
    }
    out
}

/// The new-side buffer range of one change block by its one-based change number (from
/// [`crate::diff::change_positions`]) for a full section.
pub fn change_range(section: &crate::diff::Section, change: usize) -> Option<(usize, usize)> {
    if !section.full { return None; }
    for hunk in &section.hunks {
        if let Some(range) = range_in_lines(&hunk.lines, change) { return Some(range); }
    }
    None
}

/// The new-side buffer range of one change block within a full hunk's lines.
pub fn range_in_lines(lines: &[DiffLine], change: usize) -> Option<(usize, usize)> {
    let mut i = 0;
    while i < lines.len() {
        let Some(c) = lines[i].change else { i += 1; continue };
        let start = i;
        while i < lines.len() && lines[i].change == Some(c) { i += 1; }
        if c != change { continue; }
        let block = &lines[start..i];
        let adds: Vec<&DiffLine> = block.iter().filter(|l| l.kind == LineKind::Add).collect();
        if let Some(first) = adds.first().and_then(|l| l.new_no) {
            return Some((first.saturating_sub(1), adds.len()));
        }
        let mut insertion = 0usize;
        for line in &lines[..start] {
            if let Some(n) = line.new_no { insertion = n; }
        }
        return Some((insertion, 0));
    }
    None
}

/// One monospace block editor element over the active edit, sized to its wrapped text. `text_width`
/// is the same text column as the surrounding right-side diff rows; `pad_x` positions the code
/// beside the editor's own line-number gutter so the column and text start line up with them.
pub fn editor_el(s: &State, k: &Kit, t: &Tokens, key: &str, text_width: f32, pad_x: f32) -> Option<El> {
    let edit = s.diff_edit.edits.get(key)?;
    let style = EDIT_STYLE;
    let width = text_width.max(40.0);
    let snap = CodeLayoutSnapshot::build(&edit.edit.text, &[], CodeLayoutOptions {
        style,
        first_line: edit.start_line + 1,
        pad_y: 0.0,
        wrap_width: Some(width),
        wrap_anywhere: true,
        line_starts: None,
    });
    let height = snap.total_height().max(style.line_px());
    let _ = t;
    let k1 = key.to_owned();
    let k2 = key.to_owned();
    let k3 = key.to_owned();
    let ed = CodeEditor::new(&edit.edit).language_opt(None).style(style).wrap(true).wrap_anywhere(true)
        .wrap_width(Some(width))
        .line_numbers(true).first_line(edit.start_line + 1).gutter_width(GUTTER_W)
        .plain().internal_scroll(false).height(height)
        .padding(pad_x, 0.0).highlight_active_line(true)
        .label(format!("Editing diff block in {} line {}", edit.start_line + 1, edit.count))
        .on_edit(move |s: &mut State| &mut s.diff_edit.edits.get_mut(&k1).expect("diff edit").edit)
        .on_change(move |s: &mut State, _| commit_block(s, &k2))
        .on_key(move |s: &mut State, ev: &KeyEvent, tx: &mut Tx| crate::diff_edit::key(s, &k3, ev, tx));
    Some(ed.build(k).key(format!("diff-edit:{key}")).w_full())
}

// ---------------------------------------------------------------------------------------- text model

/// Lines with byte ranges: (start, content_end without CR/LF, end including terminator).
fn line_spans(full: &str) -> Vec<(usize, usize, usize)> {
    let bytes = full.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < full.len() {
        let start = i;
        match full[i..].find('\n') {
            Some(off) => {
                let nl = i + off;
                let content_end = if nl > start && bytes[nl - 1] == b'\r' { nl - 1 } else { nl };
                out.push((start, content_end, nl + 1));
                i = nl + 1;
                if i == full.len() { break; }
            }
            None => { out.push((start, full.len(), full.len())); i = full.len(); }
        }
    }
    out
}

pub fn lines_of(full: &str) -> usize { line_spans(full).len() }

/// The content of lines `start..start+count` joined by `\n` (empty when count is zero).
pub fn block_text_of(full: &str, start: usize, count: usize) -> String {
    let spans = line_spans(full);
    if count == 0 || start >= spans.len() { return String::new(); }
    let end = (start + count).min(spans.len());
    spans[start..end].iter().map(|&(s, ce, _)| &full[s..ce]).collect::<Vec<_>>().join("\n")
}

/// Whether a text is large enough to debounce its diff recompute.
pub fn debounce_for(full: &str) -> bool { lines_of(full) > DEBOUNCE_LINES }

/// Replace `count` buffer lines at `start` with `block`'s lines, preserving CRLF and the presence
/// or absence of a final newline. Returns the new text and the new line count.
pub fn replace_line_range(full: &str, start: usize, count: usize, block: &str) -> Option<(String, usize)> {
    let spans = line_spans(full);
    let start = start.min(spans.len());
    let end = (start + count).min(spans.len());
    let eol = if full.contains("\r\n") { "\r\n" } else { "\n" };
    let start_byte = if start < spans.len() { spans[start].0 } else { full.len() };
    let at_eof = end == spans.len();
    let end_byte = if at_eof { full.len() } else { spans[end].0 };
    let term_of = |ix: usize| -> &str {
        if ix < spans.len() { &full[spans[ix].1..spans[ix].2] } else { "" }
    };
    let term_join = |ix: usize| -> &str {
        let t = term_of(ix);
        if t.is_empty() { eol } else { t }
    };
    let final_term = if count > 0 && end > start { term_of(end - 1) } else if let Some(&(_, _, e)) = spans.last() { &full[spans.last().unwrap().1..e] } else { "" };

    let new_contents: Vec<String> = if block.is_empty() {
        if count == 0 { Vec::new() } else { vec![String::new()] }
    } else {
        block.split('\n').map(str::to_owned).collect()
    };
    let mut new_text = String::new();
    if count == 0 && at_eof && !full.is_empty() && !full.ends_with('\n') {
        // Appending a line after a last line without a terminator needs a separator first.
        new_text.push_str(eol);
    }
    let last = new_contents.len().saturating_sub(1);
    for (i, content) in new_contents.iter().enumerate() {
        new_text.push_str(content);
        if new_contents.is_empty() { break; }
        if i == last {
            if at_eof {
                if count > 0 {
                    new_text.push_str(final_term);
                } else if !full.is_empty() && full.ends_with('\n') {
                    new_text.push_str(eol);
                }
            } else {
                let t = if count > 0 && i < count { term_join(start + i) } else { eol };
                new_text.push_str(t);
            }
        } else {
            let t = if count > 0 && i < count { term_join(start + i) } else { eol };
            new_text.push_str(t);
        }
    }
    let mut out = String::with_capacity(full.len() + new_text.len());
    out.push_str(&full[..start_byte]);
    out.push_str(&new_text);
    out.push_str(&full[end_byte..]);
    Some((out, new_contents.len()))
}

// --------------------------------------------------------------------------------------- refreshes

/// Recompute every document whose right side is this working buffer: the file tab's buffer diff,
/// compare tabs, and Git diff tabs with an unstaged full section. Debounced for large files.
pub fn refresh_after_edit(s: &mut State, buffer_id: &str) {
    let large = s.editor.bufs.get(buffer_id).is_some_and(|b| debounce_for(&b.edit.text));
    if !large {
        s.diff_edit.publish.remove(buffer_id);
        refresh_for_buffer(s, buffer_id);
        return;
    }
    s.diff_edit.next_seq = s.diff_edit.next_seq.wrapping_add(1).max(1);
    let token = s.diff_edit.next_seq;
    s.diff_edit.publish.insert(buffer_id.to_owned(), token);
    let id = buffer_id.to_owned();
    crate::net::after(&s.handle, DEBOUNCE_SECS, move |s: &mut State, _| {
        if s.diff_edit.publish.get(&id).copied() != Some(token) { return; }
        s.diff_edit.publish.remove(&id);
        refresh_for_buffer(s, &id);
    });
}

pub fn refresh_for_buffer(s: &mut State, buffer_id: &str) {
    crate::diff_view::refresh_buffer_doc(s, buffer_id);
    crate::compare::refresh_for_buffer(s, buffer_id);
    refresh_git_docs(s, buffer_id);
    s.model.bump();
}

fn refresh_git_docs(s: &mut State, buffer_id: &str) {
    let Some(project) = s.project.clone() else { return };
    let work = s.editor.bufs.get(buffer_id).map(|b| b.edit.text.clone());
    let keys: Vec<String> = s.docs.diffs.keys().cloned().collect();
    let mut hits = Vec::new();
    for dkey in keys {
        let Some((wt, path)) = dkey.split_once('\0') else { continue };
        let root = if wt.is_empty() { s.model.projects.get(&project).map(|p| p.path.clone()).unwrap_or_default() } else { wt.to_owned() };
        let file = FileRef { project: project.clone(), root, path: path.to_owned() };
        if file.id() != buffer_id { continue; }
        let Some(Ok(doc)) = s.docs.diffs.get(&dkey) else { continue };
        let Some((fi, si)) = unstaged_full_section(doc) else { continue };
        let old = crate::diff::old_text_from_section(&doc.files[fi].sections[si]);
        hits.push((dkey, fi, si, old));
    }
    let Some(new) = work else { return };
    for (dkey, fi, si, old) in hits {
        if let Some(Ok(doc)) = s.docs.diffs.get_mut(&dkey) { crate::diff::refresh_full_section(doc, fi, si, &old, &new); }
    }
}

/// Follow a renamed or moved working buffer, keeping active block edits.
pub fn remap(s: &mut State, old: &str, new: &str) {
    if old == new { return; }
    for key in s.diff_edit.edits.keys().cloned().collect::<Vec<_>>() {
        if key == format!("buffer:{old}") {
            if let Some(mut e) = s.diff_edit.edits.remove(&key) {
                e.buffer_id = new.to_owned();
                s.diff_edit.edits.insert(format!("buffer:{new}"), e);
            }
        }
    }
    for p in s.diff_edit.pending.values_mut() { if p.buffer_id == old { p.buffer_id = new.to_owned(); } }
    if let Some(v) = s.diff_edit.publish.remove(old) { s.diff_edit.publish.insert(new.to_owned(), v); }
}

/// Keep working buffers alive while a file, compare or Git diff tab shows them, plus every dirty
/// buffer as a safety net: forget_unused never drops unsaved text without an explicit discard.
pub fn retain_buffers(s: &State, mut open: std::collections::HashSet<String>) -> std::collections::HashSet<String> {
    for g in &s.layout.groups {
        for t in &g.tabs {
            if let Some(id) = crate::editor::tabs::buffer_of(s, t) { open.insert(id); }
        }
    }
    for (id, buf) in &s.editor.bufs { if buf.dirty() { open.insert(id.clone()); } }
    open
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 800.0), || unreachable!(), |_, _| rune::el()));
        State::new(app.handle())
    }

    fn buf_state(base: &str, current: &str) -> (State, String, FileRef) {
        let mut s = test_state();
        let file = FileRef { project: "p1".into(), root: "/w".into(), path: "a.rs".into() };
        let id = file.id();
        s.editor.bufs.insert(id.clone(), crate::editor::FileBuf {
            edit: TextEdit::new(current), base: base.to_owned(), revision: "r".into(),
            file: file.clone(), session: None, saving: false, stale: false, error: None,
        });
        (s, id, file)
    }

    fn begin_edit(s: &mut State, key: &str, target: &EditableTarget, start: usize, count: usize) {
        let text = block_text_of(&s.editor.bufs[&target.buffer_id].edit.text, start, count);
        s.diff_edit.edits.insert(key.to_owned(), BlockEdit {
            buffer_id: target.buffer_id.clone(), start_line: start, count, edit: TextEdit::new(text.clone()), baseline: text,
        });
    }

    fn set_block(s: &mut State, key: &str, text: &str) {
        s.diff_edit.edits.get_mut(key).unwrap().edit.replace_text(text);
    }

    #[test]
    fn editing_in_the_diff_updates_the_buffer_and_diff_and_undo_restores_both() {
        let (mut s, id, _) = buf_state("a\nbase\nc\n", "a\nold\nc\n");
        let key = format!("buffer:{id}");
        s.toggled.insert(format!("diff:{id}"));
        refresh_for_buffer(&mut s, &id);
        let target = editable_for(&s, &key).expect("buffer diff right side is editable");
        assert_eq!(change_range(&crate::diff_view::doc_for_key(&s, &key).unwrap().files[0].sections[0], 1), Some((1, 1)));
        begin_edit(&mut s, &key, &target, 1, 1);
        set_block(&mut s, &key, "new\nmore");
        commit_block(&mut s, &key);
        assert_eq!(s.editor.bufs[&id].edit.text, "a\nnew\nmore\nc\n");
        assert!(s.editor.bufs[&id].dirty());
        assert_eq!(block_bounds(&s, &key), Some((1, 2)), "the block grew to two lines");
        let doc = crate::diff_view::doc_for_key(&s, &key).unwrap();
        assert_eq!((doc.changes, doc.added, doc.removed), (1, 2, 1));
        assert_eq!(change_range(&doc.files[0].sections[0], 1), Some((1, 2)));

        set_block(&mut s, &key, "new");
        commit_block(&mut s, &key);
        assert_eq!(s.editor.bufs[&id].edit.text, "a\nnew\nc\n", "the block shrinks");
        assert_eq!(block_bounds(&s, &key), Some((1, 1)));

        s.editor.bufs.get_mut(&id).unwrap().edit.undo();
        refresh_for_buffer(&mut s, &id);
        assert_eq!(s.editor.bufs[&id].edit.text, "a\nold\nc\n", "undo acts on the shared buffer");
        let doc = crate::diff_view::doc_for_key(&s, &key).unwrap();
        assert_eq!((doc.added, doc.removed), (1, 1));
        assert_eq!(s.editor.bufs[&id].base, "a\nbase\nc\n", "the saved base is unchanged until save");
    }

    #[test]
    fn editing_an_unstaged_git_diff_edits_the_working_buffer_and_refreshes_the_section() {
        let (mut s, id, file) = buf_state("a\nbase\nc\n", "a\nold\nc\n");
        s.project = Some("p1".into());
        let dkey = crate::layout::diff_key("a.rs", Some("/w"));
        let mut doc = crate::diff::doc_from_texts("a.rs", "a.rs", "a\nbase\nc\n", "a\nold\nc\n", Some("Unstaged"));
        doc.files[0].sections[0].label = Some("Unstaged".into());
        s.docs.diffs.insert(dkey, Ok(doc));
        let key = crate::diff_view::git_key("a.rs", Some("/w"));
        let target = editable_for(&s, &key).expect("unstaged full git section is editable");
        assert_eq!(target.buffer_id, id);
        begin_edit(&mut s, &key, &target, 1, 1);
        set_block(&mut s, &key, "new");
        commit_block(&mut s, &key);
        assert_eq!(s.editor.bufs[&id].edit.text, "a\nnew\nc\n");
        let doc = s.docs.diffs[&crate::layout::diff_key("a.rs", Some("/w"))].as_ref().unwrap();
        assert_eq!((doc.changes, doc.added, doc.removed), (1, 1, 1));
        assert_eq!(doc.files[0].sections[0].label.as_deref(), Some("Unstaged"));
        assert!(doc.files[0].sections[0].hunks[0].lines.iter().any(|l| l.kind == LineKind::Add && l.text == "new"));
        let _ = file;
    }

    #[test]
    fn staging_or_failing_to_load_the_git_diff_keeps_the_dirty_working_buffer_and_text() {
        let (mut s, id, _) = buf_state("a\nbase\nc\n", "a\nold\nc\n");
        s.project = Some("p1".into());
        let dkey = crate::layout::diff_key("a.rs", Some("/w"));
        let mut doc = crate::diff::doc_from_texts("a.rs", "a.rs", "a\nbase\nc\n", "a\nold\nc\n", Some("Unstaged"));
        doc.files[0].sections[0].label = Some("Unstaged".into());
        s.docs.diffs.insert(dkey.clone(), Ok(doc));
        let key = crate::diff_view::git_key("a.rs", Some("/w"));
        s.layout.groups[0].tabs = vec![crate::layout::Tab::Diff("a.rs".into(), Some("/w".into()))];
        let target = editable_for(&s, &key).expect("unstaged full section is editable");
        begin_edit(&mut s, &key, &target, 1, 1);
        set_block(&mut s, &key, "new");
        commit_block(&mut s, &key);
        assert_eq!(s.editor.bufs[&id].edit.text, "a\nnew\nc\n");

        // Staging makes the right side read-only, but the dirty working buffer is still open.
        let mut staged = crate::diff::doc_from_texts("a.rs", "a.rs", "a\nbase\nc\n", "a\nnew\nc\n", Some("Staged"));
        staged.files[0].sections[0].label = Some("Staged".into());
        s.docs.diffs.insert(dkey.clone(), Ok(staged));
        assert!(editable_for(&s, &key).is_none(), "staged sections are read-only");
        crate::editor::forget_unused(&mut s);
        assert_eq!(s.editor.bufs.get(&id).map(|b| b.edit.text.as_str()), Some("a\nnew\nc\n"), "staging keeps the dirty text");
        assert!(crate::editor::tabs::slot_dirty(&s, &crate::layout::Tab::Diff("a.rs".into(), Some("/w".into()))));

        // A failed Git document load (no document at all) also keeps the dirty text.
        s.docs.diffs.remove(&dkey);
        crate::editor::forget_unused(&mut s);
        assert_eq!(s.editor.bufs.get(&id).map(|b| b.edit.text.as_str()), Some("a\nnew\nc\n"), "a failed diff load keeps the dirty text");
    }

    #[test]
    fn staged_tool_and_hunk_only_diffs_stay_read_only() {
        let (mut s, id, file) = buf_state("a\nbase\nc\n", "a\nnew\nc\n");
        s.project = Some("p1".into());
        let mut staged = crate::diff::doc_from_texts("a.rs", "a.rs", "a\nbase\nc\n", "a\nnew\nc\n", Some("Staged"));
        staged.files[0].sections[0].label = Some("Staged".into());
        s.docs.diffs.insert(crate::layout::diff_key("a.rs", Some("/w")), Ok(staged));
        assert!(editable_for(&s, &crate::diff_view::git_key("a.rs", Some("/w"))).is_none(), "staged is read-only");
        let mut hunks = crate::diff::doc_from_texts("a.rs", "a.rs", "a\nbase\nc\n", "a\nnew\nc\n", Some("Unstaged"));
        hunks.files[0].sections[0].label = Some("Unstaged".into());
        hunks.files[0].sections[0].full = false;
        s.docs.diffs.insert(crate::layout::diff_key("a.rs", Some("/w")), Ok(hunks));
        assert!(editable_for(&s, &crate::diff_view::git_key("a.rs", Some("/w"))).is_none(), "stored hunks only are read-only");
        s.diff.docs.insert("tool:x".into(), crate::diff::doc_from_texts("a.rs", "a.rs", "a", "b", None));
        assert!(editable_for(&s, &"doc:tool:x").is_none(), "tool diffs are read-only");
        let _ = (id, file);
    }

    #[test]
    fn crlf_and_no_trailing_newline_survive_editing_through_the_block() {
        let (mut s, id, _) = buf_state("a\r\nb\r\nc\r\n", "a\r\nb\r\nc\r\n");
        let key = format!("buffer:{id}");
        s.toggled.insert(format!("diff:{id}"));
        refresh_for_buffer(&mut s, &id);
        let target = editable_for(&s, &key).unwrap();
        begin_edit(&mut s, &key, &target, 1, 1);
        set_block(&mut s, &key, "B\nB2");
        commit_block(&mut s, &key);
        assert_eq!(s.editor.bufs[&id].edit.text, "a\r\nB\r\nB2\r\nc\r\n");

        let (mut s2, id2, _) = buf_state("a\nb", "a\nb");
        let key2 = format!("buffer:{id2}");
        s2.toggled.insert(format!("diff:{id2}"));
        refresh_for_buffer(&mut s2, &id2);
        let target2 = editable_for(&s2, &key2).unwrap();
        begin_edit(&mut s2, &key2, &target2, 1, 1);
        set_block(&mut s2, &key2, "B\nB2");
        commit_block(&mut s2, &key2);
        assert_eq!(s2.editor.bufs[&id2].edit.text, "a\nB\nB2", "no trailing newline stays absent");
    }

    #[test]
    fn line_replacement_preserves_crlf_and_missing_final_newline() {
        let (out, n) = replace_line_range("a\r\nb\r\nc\r\n", 1, 1, "B\nB2").unwrap();
        assert_eq!(n, 2);
        assert_eq!(out, "a\r\nB\r\nB2\r\nc\r\n");

        let (out, n) = replace_line_range("a\nb", 1, 1, "B\nB2").unwrap();
        assert_eq!(n, 2);
        assert_eq!(out, "a\nB\nB2", "no trailing newline is preserved");

        let (out, n) = replace_line_range("a\nb\n", 0, 2, "x\ny").unwrap();
        assert_eq!(n, 2);
        assert_eq!(out, "x\ny\n", "a trailing newline is preserved");
    }

    #[test]
    fn growing_and_shrinking_blocks_change_the_line_count() {
        let (out, n) = replace_line_range("a\nb\nc\n", 1, 1, "b\nmore\nmore2").unwrap();
        assert_eq!(n, 3);
        assert_eq!(out, "a\nb\nmore\nmore2\nc\n");
        let (out, n) = replace_line_range(&out, 1, 3, "b").unwrap();
        assert_eq!(n, 1);
        assert_eq!(out, "a\nb\nc\n");
    }

    #[test]
    fn insertion_and_deletion_ranges_follow_the_editor_text() {
        let (out, n) = replace_line_range("a\nb\n", 1, 0, "x\ny").unwrap();
        assert_eq!(n, 2);
        assert_eq!(out, "a\nx\ny\nb\n");
        let (out, n) = replace_line_range("a\nb\n", 2, 0, "c").unwrap();
        assert_eq!(n, 1);
        assert_eq!(out, "a\nb\nc\n");
        let (out, n) = replace_line_range("a\nb", 2, 0, "c").unwrap();
        assert_eq!(n, 1);
        assert_eq!(out, "a\nb\nc");
        let (out, n) = replace_line_range("a\nb\n", 0, 0, "x").unwrap();
        assert_eq!(n, 1);
        assert_eq!(out, "x\na\nb\n");
    }

    #[test]
    fn change_ranges_map_added_and_deleted_blocks_to_new_side_lines() {
        let doc = crate::diff::doc_from_texts("t", "f.rs", "a\nold\nc\n", "a\nnew1\nnew2\nc\nd\n", None);
        let section = &doc.files[0].sections[0];
        assert_eq!(change_range(section, 1), Some((1, 2)));
        assert_eq!(change_range(section, 2), Some((4, 1)));
        let del = crate::diff::doc_from_texts("t", "f.rs", "a\nold\nc\n", "a\nc\n", None);
        assert_eq!(change_range(&del.files[0].sections[0], 1), Some((1, 0)));
        assert_eq!(block_text_of("a\nb\nc\n", 1, 2), "b\nc");
        assert_eq!(block_text_of("a\nb\r\nc\r\n", 0, 2), "a\nb");
    }

    #[test]
    fn debounce_threshold_is_line_based() {
        let small = "x\n".repeat(DEBOUNCE_LINES);
        assert!(!debounce_for(&small));
        let large = "x\n".repeat(DEBOUNCE_LINES + 1);
        assert!(debounce_for(&large));
    }
}
