//! Compare diffs from the Files tree and command palette: the clicked file's working copy on the
//! right, another file or a Git ref on the left. The picker searches workspace files (and accepts
//! an absolute or `~` host path through `/api/fs/stat` + `/api/fs/file`) or lists branches with a
//! free-text commit. The resulting diff is an ordinary `Tab::DiffDoc` document; its right side is
//! the clicked file's shared editor buffer and is editable through `diff_edit`.

use std::collections::HashMap;

use rune::{El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, row, text};
use rune_kit::{Kit, TextInput};
use serde_json::Value;

use crate::app::State;
use crate::diff::{self, DiffDoc, FileText};
use crate::layout::{FileRef, Tab};
use crate::net::ApiError;
use crate::theme::Tokens;
use crate::ui::{BASE, META};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerKind { File, Ref }

pub struct Picker {
    pub kind: PickerKind,
    pub right: FileRef,
    pub query: TextEdit,
    pub idx: usize,
    pub results: Vec<String>,
    pub seq: u64,
    pub loading: bool,
    pub error: Option<String>,
}

pub struct CompareTab {
    pub file: FileRef,
    pub left_label: String,
    pub right_label: String,
    pub title: String,
    pub left_text: Option<String>,
    pub left_pending: bool,
    pub right_pending: bool,
    pub note: Option<String>,
}

#[derive(Default)]
pub struct CompareState {
    pub picker: Option<Picker>,
    /// Tabs by diff doc id (`compare:N`).
    pub tabs: HashMap<String, CompareTab>,
    /// The Files-tree file a compare command runs on; `None` means the active editor file.
    pub menu_target: Option<FileRef>,
    next_id: u64,
}

pub fn set_menu_target(s: &mut State, file: FileRef) { s.compare.menu_target = Some(file); }

/// Whether a compare command has a file to run on (the Files menu target or the active file).
pub fn has_target(s: &State) -> bool {
    s.compare.menu_target.is_some() || crate::editor::active_file(s).is_some()
        || s.files.menu.as_ref().is_some_and(|m| matches!(m.target, crate::panes::FileMenuTarget::Entry { dir: false, .. }))
}

fn take_target(s: &mut State) -> Option<FileRef> {
    s.compare.menu_target.take().or_else(|| crate::editor::active_file(s))
}

pub fn command(s: &mut State, id: &str, tx: &mut Tx) {
    let Some(right) = take_target(s) else { s.notice = Some("Open a file first.".into()); return };
    match id {
        "diff.compare_with" => crate::quick_open::open_compare(s, tx, right),
        "diff.compare_head" => start_ref(s, right, "HEAD"),
        "diff.compare_ref" => {
            if s.git.branches.is_empty() { crate::panes::load_git(s); }
            open_picker(s, tx, PickerKind::Ref, right);
        }
        _ => {}
    }
}

/// A file chosen through Quick Open for Compare with…: a workspace file goes through the project
/// route, a host path through `/api/fs/stat` and `/api/fs/file`.
pub fn choose_quick(s: &mut State, tx: &mut Tx, right: FileRef, workspace: Option<String>, absolute: Option<String>) {
    if let Some(path) = workspace {
        start_file(s, right, path);
        tx.instant();
    } else if let Some(raw) = absolute {
        choose_absolute(s, tx, right, raw);
    }
}

fn open_picker(s: &mut State, tx: &mut Tx, kind: PickerKind, right: FileRef) {
    let placeholder = match kind { PickerKind::File => "Search files or type / or ~ path", PickerKind::Ref => "Branch, tag or commit" };
    let _ = placeholder;
    s.compare.picker = Some(Picker { kind, right, query: TextEdit::new(""), idx: 0, results: Vec::new(), seq: 0, loading: kind == PickerKind::File, error: None });
    tx.instant();
    tx.focus("compare-input", true);
    if kind == PickerKind::File { search(s); }
}

/// Search workspace files for the file picker through the existing search route.
fn search(s: &mut State) {
    let Some(p) = s.compare.picker.as_mut() else { return };
    if p.kind != PickerKind::File { return; }
    let q = p.query.text.trim().to_owned();
    p.seq = p.seq.wrapping_add(1).max(1);
    let seq = p.seq;
    if q.starts_with('/') || q.starts_with('~') {
        p.results.clear();
        p.loading = false;
        p.error = None;
        return;
    }
    let Some(project) = s.project.clone() else { p.loading = false; return };
    p.loading = true;
    let mut path = format!("/api/project/{}/files/search?q={}&limit=30", crate::panes::encode(&project), crate::panes::encode(&q));
    if let Some(sid) = crate::panes::files_session(s) { path.push_str(&format!("&session={sid}")); }
    crate::net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
        let Some(p) = s.compare.picker.as_mut() else { return };
        if p.seq != seq { return; }
        p.loading = false;
        match r {
            Ok(v) => {
                p.results = v.get("paths").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
                p.idx = 0;
                p.error = None;
            }
            Err(e) => p.error = Some(e),
        }
        s.model.bump();
    });
}

fn query_changed(s: &mut State) {
    if let Some(p) = s.compare.picker.as_mut() {
        p.idx = 0;
        p.error = None;
    }
    search(s);
}

#[derive(Clone, Debug)]
enum PickChoice { Absolute(String), Workspace(String), Ref(String) }

struct PickRow { key: String, label: String, hint: String, choice: PickChoice }

fn rows_for(s: &State) -> Vec<PickRow> {
    let Some(p) = s.compare.picker.as_ref() else { return Vec::new() };
    let q = p.query.text.trim().to_owned();
    let mut out = Vec::new();
    match p.kind {
        PickerKind::File => {
            if q.starts_with('/') || q.starts_with('~') {
                out.push(PickRow { key: "compare-choice:absolute".into(), label: format!("Compare with “{q}”"), hint: "absolute host path".into(), choice: PickChoice::Absolute(q.clone()) });
            }
            for path in &p.results {
                out.push(PickRow { key: format!("compare-choice:file:{path}"), label: path.clone(), hint: String::new(), choice: PickChoice::Workspace(path.clone()) });
            }
        }
        PickerKind::Ref => {
            let branches: Vec<&crate::git_actions::Branch> = s.git.branches.iter().filter(|b| q.is_empty() || crate::panes::fuzzy(&q, &b.name)).collect();
            for b in branches {
                out.push(PickRow {
                    key: format!("compare-choice:ref:{}", b.name), label: b.name.clone(),
                    hint: if b.current { "current".into() } else if b.local { "branch".into() } else { "remote branch".into() },
                    choice: PickChoice::Ref(b.name.clone()),
                });
            }
            if !q.is_empty() && !s.git.branches.iter().any(|b| b.name == q) {
                out.push(PickRow { key: "compare-choice:ref-text".into(), label: format!("Compare with commit “{q}”"), hint: "commit, tag or ref".into(), choice: PickChoice::Ref(q.clone()) });
            }
        }
    }
    out
}

fn choose(s: &mut State, tx: &mut Tx, choice: PickChoice) {
    let Some(right) = s.compare.picker.as_ref().map(|p| p.right.clone()) else { return };
    match choice {
        PickChoice::Workspace(path) => {
            s.compare.picker = None;
            start_file(s, right, path);
            tx.instant();
        }
        PickChoice::Ref(r) => {
            s.compare.picker = None;
            start_ref(s, right, &r);
            tx.instant();
        }
        PickChoice::Absolute(raw) => choose_absolute(s, tx, right, raw),
    }
}

fn picker_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let n = rows_for(s).len();
    match ev.key {
        Key::Down => { if let Some(p) = s.compare.picker.as_mut() { p.idx = (p.idx + 1).min(n.saturating_sub(1)); } true }
        Key::Up => { if let Some(p) = s.compare.picker.as_mut() { p.idx = p.idx.saturating_sub(1); } true }
        Key::Escape => { s.compare.picker = None; tx.instant(); true }
        Key::Enter => {
            let rows = rows_for(s);
            let idx = s.compare.picker.as_ref().map_or(0, |p| p.idx.min(rows.len().saturating_sub(1)));
            if let Some(row) = rows.get(idx) { let choice = row.choice.clone(); choose(s, tx, choice); }
            true
        }
        _ => false,
    }
}

pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(p) = &s.compare.picker else { return };
    let (title, placeholder) = match p.kind {
        PickerKind::File => ("Compare with…", "Search workspace files, or type an absolute or ~ path"),
        PickerKind::Ref => ("Compare with branch or commit…", "Branch, tag or commit"),
    };
    let input = TextInput::new(&p.query).plain().placeholder(placeholder).label(title).text_style(BASE)
        .on_edit(|s: &mut State| &mut s.compare.picker.as_mut().expect("compare picker").query)
        .on_change(|s: &mut State, _| query_changed(s))
        .on_key(picker_key)
        .build(k).key("compare-input").w_full();
    let rows = rows_for(s);
    let mut list = col().w_full().gap(1.0);
    if let Some(e) = &p.error {
        list = list.child(text(e.clone()).font(BASE).color(t.error).px(10.0).py(8.0).key("compare-error"));
    }
    if rows.is_empty() {
        let msg = if p.loading { "Searching…" } else if p.kind == PickerKind::Ref { "No branches match; type a commit or ref." } else { "No files match." };
        list = list.child(text(msg.to_owned()).font(BASE).color(t.muted).px(10.0).py(10.0).key("compare-empty"));
    }
    let idx = p.idx.min(rows.len().saturating_sub(1));
    for (i, item) in rows.into_iter().enumerate() {
        let choice = item.choice.clone();
        let mut r = row().key(item.key).w_full().min_h(30.0).px(10.0).gap(8.0).center_y().radius(3.0).role("button").label(item.label.clone())
            .child(text(item.label).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0));
        if !item.hint.is_empty() { r = r.child(text(item.hint).font(META).color(t.muted)); }
        r = r.on_press(move |s: &mut State, tx: &mut Tx| choose(s, tx, choice.clone()));
        list = list.child(if i == idx { r.fill(t.row_selected) } else { r.hover_fill(t.hover) });
    }
    let footer = crate::dialog_footer::bar(t, Some("↑↓ move · enter choose · esc close"), vec![
        text(if p.kind == PickerKind::File { "Workspace files, or an absolute / ~ path" } else { "Branches from Git, or type a commit" }).font(META).color(t.muted),
    ]);
    rune_kit::Dialog::new("compare-picker", title).open(true).width(560.0).fit()
        .on_close(|s: &mut State| s.compare.picker = None)
        .child(col().w_full().px(16.0).gap(8.0)
            .child(col().w_full().h(40.0).justify_center().border_sides([0.0, 0.0, 1.0, 0.0], t.border).child(input))
            .child(list.max_h(360.0).scroll(ScrollSpec::default())))
        .footer(footer).build(k, layer);
}

// ------------------------------------------------------------------------------------------ starting

fn new_tab(s: &mut State, right: FileRef, left_label: String) -> String {
    s.compare.next_id = s.compare.next_id.wrapping_add(1).max(1);
    let id = format!("compare:{}", s.compare.next_id);
    let right_label = right.path.clone();
    let title = format!("{left_label} ↔ {right_label}");
    let right_pending = !s.editor.bufs.contains_key(&right.id());
    s.compare.tabs.insert(id.clone(), CompareTab {
        file: right.clone(), left_label, right_label, title: title.clone(),
        left_text: None, left_pending: true, right_pending, note: None,
    });
    s.diff.docs.insert(id.clone(), DiffDoc { title, note: Some("Loading compare…".into()), ..Default::default() });
    crate::layout::open(s, Tab::DiffDoc(id.clone()));
    if right_pending { crate::diff_edit::ensure_buffer(s, right); }
    id
}

fn set_left(s: &mut State, id: &str, result: LeftResult) {
    let Some(tab) = s.compare.tabs.get_mut(id) else { return };
    tab.left_pending = false;
    match result {
        LeftResult::Text(text) => { tab.left_text = Some(text); tab.note = None; }
        LeftResult::Note(note) => { tab.left_text = None; tab.note = Some(note); }
    }
    finish_tab(s, id);
}

enum LeftResult { Text(String), Note(String) }

fn finish_tab(s: &mut State, id: &str) {
    let Some(tab) = s.compare.tabs.get(id) else { return };
    if tab.left_pending || tab.right_pending { return; }
    let right = s.editor.bufs.get(&tab.file.id()).map(|b| b.edit.text.clone()).unwrap_or_default();
    let doc = build_doc(&tab.title, &tab.file.path, tab.left_text.as_deref(), &right, tab.note.clone());
    s.diff.docs.insert(id.to_owned(), doc);
    s.model.bump();
}

/// Build a compare document: the left text or a clear note, against the working-copy right text.
fn build_doc(title: &str, path: &str, left: Option<&str>, right: &str, note: Option<String>) -> DiffDoc {
    if let Some(note) = note { return DiffDoc { title: title.to_owned(), note: Some(note), ..Default::default() }; }
    diff::doc_from_texts(title, path, left.unwrap_or(""), right, None)
}

fn start_file(s: &mut State, right: FileRef, left_path: String) {
    let left_label = left_path.clone();
    let id = new_tab(s, right.clone(), left_label);
    let Some(project) = s.project.clone() else { set_left(s, &id, LeftResult::Note("No project is open.".into())); return };
    let mut q = format!("/api/project/{}/file?path={}", crate::panes::encode(&project), crate::panes::encode(&left_path));
    if let Some(sid) = crate::editor::session_for_root(s, &project, &right.root) { q.push_str(&format!("&session={sid}")); }
    let tid = id.clone();
    crate::net::send_detailed(&s.handle, "GET", q, None, move |s: &mut State, r, _| {
        let result = match r {
            Ok(v) => match v.get("content").and_then(Value::as_str) {
                Some(text) => LeftResult::Text(text.to_owned()),
                None => LeftResult::Note(format!("The left side “{left_path}” is unavailable.")),
            },
            Err(e) => LeftResult::Note(file_error_note(&left_path, &e)),
        };
        set_left(s, &tid, result);
    });
}

fn start_ref(s: &mut State, right: FileRef, r: &str) {
    let left_label = format!("{} @ {r}", right.path);
    let id = new_tab(s, right.clone(), left_label);
    let Some(project) = s.project.clone() else { set_left(s, &id, LeftResult::Note("No project is open.".into())); return };
    let q = format!("/api/project/{}/git/file?path={}&ref={}&worktree={}", crate::panes::encode(&project),
        crate::panes::encode(&right.path), crate::panes::encode(r), crate::panes::encode(&right.root));
    let tid = id.clone();
    let r_owned = r.to_owned();
    let path = right.path.clone();
    crate::net::send_detailed(&s.handle, "GET", q, None, move |s: &mut State, resp, _| {
        let result = match resp {
            Ok(v) => {
                let text = v.get("text").and_then(Value::as_str).map(str::to_owned);
                let exists = v.get("exists").and_then(Value::as_bool).unwrap_or(text.is_some());
                let reason = v.get("reason").and_then(Value::as_str).unwrap_or("");
                if let Some(text) = text.filter(|_| exists) { LeftResult::Text(text) }
                else if reason == "not_found" || !exists { LeftResult::Note(format!("“{path}” does not exist at {r_owned}.")) }
                else { LeftResult::Note(reason_note(&path, Some(&r_owned), reason)) }
            }
            Err(e) => {
                let msg = error_message(&e);
                if msg.contains("unknown ref") { LeftResult::Note(format!("Unknown ref “{r_owned}”.")) }
                else { LeftResult::Note(format!("Could not read “{path}” at {r_owned}: {msg}")) }
            }
        };
        set_left(s, &tid, result);
    });
}

fn choose_absolute(s: &mut State, tx: &mut Tx, right: FileRef, raw: String) {
    let stat_q = format!("/api/fs/stat?path={}", crate::panes::encode(&raw));
    let right2 = right.clone();
    crate::net::send_detailed(&s.handle, "GET", stat_q, None, move |s: &mut State, r, tx| {
        match r {
            Ok(v) => {
                let kind = v.get("kind").and_then(Value::as_str).unwrap_or("");
                if kind != "file" {
                    picker_error(s, format!("“{raw}” is {}", if kind.is_empty() { "not a regular file" } else { kind }));
                    s.model.bump();
                    return;
                }
                let file_q = format!("/api/fs/file?path={}", crate::panes::encode(&raw));
                let right3 = right2.clone();
                let raw2 = raw.clone();
                crate::net::send_detailed(&s.handle, "GET", file_q, None, move |s: &mut State, r, _| {
                    match r {
                        Ok(v) => {
                            let text = v.get("content").and_then(Value::as_str).unwrap_or_default().to_owned();
                            s.compare.picker = None;
                            start_with_left(s, right3, raw2, text);
                            s.model.bump();
                        }
                        Err(e) => {
                            picker_error(s, short_error(&e));
                            s.model.bump();
                        }
                    }
                });
            }
            Err(e) => {
                picker_error(s, short_error(&e));
                s.model.bump();
            }
        }
        let _ = tx;
    });
    tx.instant();
}

fn picker_error(s: &mut State, message: String) {
    if let Some(p) = s.compare.picker.as_mut() { p.error = Some(message); }
    else { s.notice = Some(message); }
}

fn start_with_left(s: &mut State, right: FileRef, left_label: String, text: String) {
    let id = new_tab(s, right, left_label);
    let Some(tab) = s.compare.tabs.get_mut(&id) else { return };
    tab.left_text = Some(text);
    tab.left_pending = false;
    finish_tab(s, &id);
}

// ---------------------------------------------------------------------------------------- results

fn short_error(e: &ApiError) -> String {
    if e.code.as_deref() == Some("local_only") || e.status == Some(403) {
        return "Host files are only available to the trusted local client (local_only).".into();
    }
    error_message(e)
}

fn error_message(e: &ApiError) -> String {
    e.body.as_ref().and_then(|b| b.get("error").or_else(|| b.get("detail")).or_else(|| b.get("message")).and_then(Value::as_str))
        .map(str::to_owned).filter(|s| !s.is_empty()).unwrap_or_else(|| e.message.clone())
}

fn reason_note(path: &str, git_ref: Option<&str>, reason: &str) -> String {
    let at = git_ref.map(|r| format!(" at {r}")).unwrap_or_default();
    match reason {
        "binary" => format!("“{path}”{at} is binary, so its text cannot be compared."),
        "too_large" => format!("“{path}”{at} is larger than 1 MiB, so it is not compared here."),
        "not_found" => format!("“{path}” does not exist{at}."),
        "unreadable" => format!("“{path}”{at} could not be read."),
        other if !other.is_empty() => format!("“{path}”{at}: {other}"),
        _ => format!("“{path}”{at} has no text to compare."),
    }
}

fn file_error_note(path: &str, e: &ApiError) -> String {
    if e.status == Some(404) { return format!("“{path}” does not exist."); }
    let reason = e.body.as_ref().and_then(|b| b.get("reason").and_then(Value::as_str)).unwrap_or("");
    if !reason.is_empty() { return reason_note(path, None, reason); }
    if e.code.as_deref() == Some("local_only") || e.status == Some(403) { return short_error(e); }
    format!("“{path}” is unavailable: {}", error_message(e))
}

// -------------------------------------------------------------------------- hooks from the editor

/// A working buffer the compare tab was waiting for arrived.
pub fn buffer_loaded(s: &mut State, buffer_id: &str) {
    let ids: Vec<String> = s.compare.tabs.iter().filter(|(_, t)| t.right_pending && t.file.id() == buffer_id).map(|(id, _)| id.clone()).collect();
    for id in ids {
        if let Some(tab) = s.compare.tabs.get_mut(&id) { tab.right_pending = false; }
        finish_tab(s, &id);
    }
}

/// The right working copy could not be read (binary, too large, missing).
pub fn buffer_failed(s: &mut State, buffer_id: &str, why: &str) {
    let ids: Vec<String> = s.compare.tabs.iter().filter(|(_, t)| t.right_pending && t.file.id() == buffer_id).map(|(id, _)| id.clone()).collect();
    for id in ids {
        let path = s.compare.tabs.get(&id).map(|t| t.file.path.clone()).unwrap_or_default();
        if let Some(tab) = s.compare.tabs.get_mut(&id) {
            tab.right_pending = false;
            tab.note = Some(format!("The right side “{path}” could not be read: {why}"));
        }
        finish_tab(s, &id);
    }
}

/// Recompute compare documents whose right side is this working buffer (on each edit or save).
pub fn refresh_for_buffer(s: &mut State, buffer_id: &str) {
    let ids: Vec<String> = s.compare.tabs.iter().filter(|(_, t)| {
        t.file.id() == buffer_id && !t.left_pending && !t.right_pending && t.note.is_none() && t.left_text.is_some()
    }).map(|(id, _)| id.clone()).collect();
    if ids.is_empty() { return; }
    let Some(right) = s.editor.bufs.get(buffer_id).map(|b| b.edit.text.clone()) else { return };
    for id in ids {
        let Some(tab) = s.compare.tabs.get(&id) else { continue };
        let Some(left) = tab.left_text.as_deref() else { continue };
        let doc = diff::doc_from_texts(&tab.title, &tab.file.path, left, &right, None);
        s.diff.docs.insert(id, doc);
    }
    s.model.bump();
}

/// The full text of a compare tab's left side (tests and the editor's refresh).
pub fn left_text<'a>(s: &'a State, id: &str) -> Option<&'a str> { s.compare.tabs.get(id)?.left_text.as_deref() }

/// Full header text for a compare tab: both sides named fully.
pub fn header_text<'a>(s: &'a State, id: &str) -> Option<(&'a str, &'a str)> {
    let tab = s.compare.tabs.get(id)?;
    Some((&tab.left_label, &tab.right_label))
}

/// Compare tab title for a diff doc id, when it is a compare.
pub fn is_compare(s: &State, id: &str) -> bool { s.compare.tabs.contains_key(id) }

pub fn title_for(s: &State, id: &str) -> Option<String> { s.compare.tabs.get(id).map(|t| t.title.clone()) }

/// The placeholder note while a compare tab is loading or missing a side (tests).
pub fn tab_note(s: &State, id: &str) -> Option<String> { s.compare.tabs.get(id)?.note.clone() }

/// Unit-test helper: build a workspace `FileText` result, as `/git/file` returns it.
pub fn file_text_from_response(v: &Value) -> FileText {
    FileText {
        exists: v.get("exists").and_then(Value::as_bool).unwrap_or(true),
        text: v.get("text").and_then(Value::as_str).map(str::to_owned),
        reason: v.get("reason").and_then(Value::as_str).map(str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reason_notes_are_clear_for_missing_binary_and_large() {
        assert!(reason_note("a.rs", Some("HEAD"), "not_found").contains("does not exist at HEAD"));
        assert!(reason_note("a.rs", Some("main"), "binary").contains("is binary"));
        assert!(reason_note("a.rs", Some("main"), "too_large").contains("larger than 1 MiB"));
    }

    #[test]
    fn file_responses_and_errors_name_missing_binary_large_unknown_ref_and_local_only() {
        let missing = file_text_from_response(&serde_json::json!({"exists": false, "reason": "not_found"}));
        assert!(!missing.exists && missing.reason.as_deref() == Some("not_found"));
        let binary = file_text_from_response(&serde_json::json!({"exists": true, "text": null, "reason": "binary"}));
        assert_eq!(binary.reason.as_deref(), Some("binary"));
        let large = file_text_from_response(&serde_json::json!({"exists": true, "text": null, "reason": "too_large"}));
        assert_eq!(large.reason.as_deref(), Some("too_large"));
        let local = ApiError { status: Some(403), code: Some("local_only".into()), message: "forbidden".into(), body: None };
        assert!(short_error(&local).contains("local_only"));
        let unknown = ApiError { status: Some(400), code: None, message: "bad".into(), body: Some(serde_json::json!({"error": "unknown ref: nope"})) };
        assert!(error_message(&unknown).contains("unknown ref"));
    }

    #[test]
    fn compare_document_uses_left_and_working_copy_and_names_both_sides_in_the_title() {
        let title = "a.rs @ main ↔ a.rs";
        let doc = build_doc(title, "a.rs", Some("one\nold\n"), "one\nnew\n", None);
        assert_eq!(doc.title, title);
        assert_eq!((doc.changes, doc.added, doc.removed), (1, 1, 1));
        let note_doc = build_doc("a.rs @ main ↔ a.rs", "a.rs", None, "x", Some("“a.rs” at main is binary, so its text cannot be compared.".into()));
        assert!(note_doc.note.unwrap().contains("binary"));
    }
}
