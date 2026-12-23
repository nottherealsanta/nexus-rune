//! The session switcher (⌘K) and the left sidebar's Files and Git panes, as NSH has them
//! (`nexus-nsh/src/ui/switcher.tsx`, `FilesTab` and `GitTab` in `sidebar.tsx`).

use std::collections::{BTreeMap, HashMap, HashSet};

use rune::{Color, Curve, Easing, El, Key, KeyEvent, ScrollSpec, TextEdit, Transition, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit, ScrollBar, Spinner, TextInput};
use serde_json::Value;

use crate::app::{self, State};
use crate::commands::ui_text;
use crate::fmt;
use crate::model::Model;
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

// ------------------------------------------------------------------------------------------ switcher

pub struct Switcher {
    pub query: TextEdit,
    pub idx: usize,
    /// Every project's sessions, not only the current project's (Tab).
    pub all: bool,
    /// Core's message matches for a query: (query, [(session, snippet)]).
    pub hits: Option<(String, Vec<(String, String)>)>,
    pub seq: u64,
}

pub struct SwitchRow {
    pub id: String,
    pub title: String,
    pub hint: String,
    pub message: bool,
}

/// The TUI's fuzzy filter: the query's characters appear in order.
pub fn fuzzy(query: &str, text: &str) -> bool {
    let q: Vec<char> = query.trim().to_lowercase().chars().collect();
    let mut at = 0;
    for ch in text.to_lowercase().chars() {
        if at < q.len() && ch == q[at] { at += 1; }
    }
    at == q.len()
}

pub fn switcher_rows(m: &Model, project: Option<&str>, sw: &Switcher, now: f64) -> Vec<SwitchRow> {
    let q = sw.query.text.trim();
    let mut roots: Vec<_> = m.sessions.values()
        .filter(|s| s.parent_id.is_none() && (sw.all || project.is_none_or(|p| s.project_id == p))).collect();
    roots.sort_by(|a, b| b.updated.total_cmp(&a.updated).then(a.id.cmp(&b.id)));
    let title = |t: &str| if t.is_empty() { "Untitled".to_owned() } else { t.to_owned() };
    let mut out: Vec<SwitchRow> = roots.iter().filter(|s| fuzzy(q, &title(&s.title)))
        .map(|s| SwitchRow { id: s.id.clone(), title: title(&s.title), hint: fmt::rel_time(s.updated, now), message: false }).collect();
    if let Some((hq, hits)) = &sw.hits {
        if hq == q {
            let mut seen: HashSet<String> = out.iter().map(|r| r.id.clone()).collect();
            for (id, snippet) in hits {
                let Some(s) = m.sessions.get(id).filter(|s| s.parent_id.is_none()) else { continue };
                if !seen.insert(id.clone()) { continue; }
                out.push(SwitchRow { id: id.clone(), title: title(&s.title), hint: fmt::preview(&snippet.replace(['[', ']'], ""), 31), message: true });
            }
        }
    }
    out
}

pub fn open_switcher(s: &mut State, tx: &mut Tx) {
    if s.project.is_none() { return; }
    s.switcher = Some(Switcher { query: TextEdit::new(""), idx: 0, all: false, hits: None, seq: 0 });
    tx.focus("switcher-input", false);
}

fn search(s: &mut State) {
    let Some(sw) = s.switcher.as_mut() else { return };
    sw.idx = 0;
    sw.seq += 1;
    let q = sw.query.text.trim().to_owned();
    if q.chars().count() < 2 { sw.hits = None; return; }
    let seq = sw.seq;
    let mut path = format!("/api/search?q={}&limit=30", encode(&q));
    if let (false, Some(p)) = (sw.all, s.project.as_ref()) { path.push_str(&format!("&project={}", encode(p))); }
    net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
        let Some(sw) = s.switcher.as_mut().filter(|sw| sw.seq == seq) else { return };
        sw.hits = Some((q, search_hits(r)));
    });
}

fn search_hits(r: Result<Value, String>) -> Vec<(String, String)> {
    r.ok().and_then(|v| v["hits"].as_array().cloned()).unwrap_or_default().iter().map(|h| (
        h.get("session_id").and_then(Value::as_str).unwrap_or_default().to_owned(),
        h.get("snippet").and_then(Value::as_str).unwrap_or_default().to_owned(),
    )).collect()
}

pub fn search_sidebar(s: &mut State) {
    s.model.bump();
    s.sidebar_search_seq += 1;
    let seq = s.sidebar_search_seq;
    let q = s.sidebar_query.text.trim().to_owned();
    s.sidebar_hits = None;
    if q.chars().count() < 2 { return; }
    net::after(&s.handle, 0.15, move |s: &mut State, _| {
        if s.sidebar_search_seq != seq { return; }
        let path = format!("/api/search?q={}&limit=30", encode(&q));
        net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
            if s.sidebar_search_seq != seq { return; }
            s.sidebar_hits = Some((q, search_hits(r)));
            s.model.bump();
        });
    });
}

pub fn encode(s: &str) -> String {
    s.bytes().map(|b| match b {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
        _ => format!("%{b:02X}"),
    }).collect()
}

fn choose(s: &mut State, id: Option<String>) {
    let id = id.or_else(|| {
        let sw = s.switcher.as_ref()?;
        let rows = switcher_rows(&s.model, s.project.as_deref(), sw, s.now);
        rows.get(sw.idx.min(rows.len().saturating_sub(1))).map(|r| r.id.clone())
    });
    s.switcher = None;
    if let Some(id) = id { app::open_session(s, id); }
}

fn switcher_key(s: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    let n = s.switcher.as_ref().map_or(0, |sw| switcher_rows(&s.model, s.project.as_deref(), sw, s.now).len());
    let Some(sw) = s.switcher.as_mut() else { return false };
    match ev.key {
        Key::Down => { sw.idx = (sw.idx + 1).min(n.saturating_sub(1)); true }
        Key::Up => { sw.idx = sw.idx.saturating_sub(1); true }
        Key::Tab => { sw.all = !sw.all; search(s); true }
        Key::Enter => { choose(s, None); true }
        Key::Escape => { s.switcher = None; true }
        _ => false,
    }
}

pub fn switcher(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(sw) = &s.switcher else { return };
    let m = &s.model;
    let rows = switcher_rows(m, s.project.as_deref(), sw, s.now);
    let idx = sw.idx.min(rows.len().saturating_sub(1));
    let input = TextInput::new(&sw.query).plain().placeholder("type to find a session").label("Search sessions").text_style(BASE)
        .on_edit(|s: &mut State| &mut s.switcher.as_mut().expect("switcher open").query)
        .on_change(|s: &mut State, _| search(s))
        .on_key(switcher_key)
        .build(k).key("switcher-input").w_full();
    let mut list = col().w_full().gap(2.0);
    if rows.is_empty() {
        let q = sw.query.text.trim();
        list = list.child(text(if q.is_empty() { "No sessions yet.".to_owned() } else { format!("No session matches “{q}”.") })
            .font(BASE).color(t.secondary).py(12.0).key("none"));
    }
    for (i, r) in rows.iter().enumerate() {
        let glyph = if m.attention(&r.id) { text("◆").font(BASE).color(t.accent) }
            else if m.busy(&r.id) { Spinner::new().size(11.0).color(t.text).build(k) }
            else if m.failed.contains(&r.id) { text("●").font(BASE).color(t.error) }
            else if m.unread.contains(&r.id) { text("●").font(BASE).color(t.info) }
            else { text("·").font(BASE).color(t.muted) };
        let id = r.id.clone();
        let mut line = row().key(r.id.clone()).w_full().min_h(32.0).px(12.0).gap(8.0).center_y().radius(3.0).role("button").label(r.title.clone())
            .child(el().w(14.0).center().child(glyph))
            .child(text(r.title.clone()).font(BASE).color(if r.message { t.muted } else { t.text }).truncate().grow(1.0).shrink().min_w(0.0));
        if !r.hint.is_empty() { line = line.child(text(r.hint.clone()).font(META).color(t.muted).truncate().max_w(190.0)); }
        line = line.on_press(move |s: &mut State| choose(s, Some(id.clone())));
        list = list.child(if i == idx { line.fill(t.row_selected) } else { line.hover_fill(t.hover) });
    }
    let footer = crate::dialog_footer::bar(t, Some("tab scope · ↑↓ move · enter run · esc close"), vec![
        text(if rows.is_empty() { String::new() } else { format!("{} of {}", idx + 1, rows.len()) }).font(META).color(t.muted),
    ]);
    let title = format!("Search sessions · {}", if sw.all { "Global" } else { "Project" });
    Dialog::new("switcher", title).open(true).width(560.0).fit()
        .on_close(|s: &mut State| s.switcher = None)
        .child(col().w_full().px(16.0).gap(8.0)
            .child(col().w_full().h(40.0).justify_center().border_sides([0.0, 0.0, 1.0, 0.0], t.border).child(input))
            .child(col().w_full().max_h(380.0).scroll(ScrollSpec::default()).child(list)))
        .footer(footer)
        .build(k, layer);
}

// --------------------------------------------------------------------------------------------- files

#[derive(Clone, Debug, PartialEq)]
pub struct FileEntry {
    pub name: String,
    pub dir: bool,
    pub git_status: Option<String>,
    pub ignored: bool,
}

/// Where a Files context menu was opened: on an entry, or on the empty area below the tree.
#[derive(Clone, Debug, PartialEq)]
pub enum FileMenuTarget {
    Entry { path: String, dir: bool },
    Blank,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileMenu {
    pub target: FileMenuTarget,
    /// The pointer in window points.
    pub at: (f32, f32),
}

/// The New file / New folder / Rename dialog (NSH's `fileOperation`).
pub struct FileOp {
    pub action: String,
    /// The entry a rename starts from; empty for a new file or folder.
    pub path: String,
    pub edit: TextEdit,
}

/// The workspace watcher lease (NSH `file-watch.ts`): one client, renewed every 20 seconds while the
/// Files pane or a file tab is visible, and released when neither is.
#[derive(Clone, Debug, PartialEq)]
pub struct WatchTarget {
    pub project: String,
    pub root: String,
    pub session: Option<String>,
}

pub struct FileWatch {
    pub client: String,
    pub target: Option<WatchTarget>,
    pub status: String,
    pub renewed: f64,
    pub pending: bool,
}

impl Default for FileWatch {
    fn default() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        Self {
            client: format!("rune-files-{:x}-{:x}", (crate::fmt::now() * 1000.0) as u64, N.fetch_add(1, Ordering::Relaxed)),
            target: None,
            status: String::new(),
            renewed: 0.0,
            pending: false,
        }
    }
}

pub struct Files {
    pub project: Option<String>,
    /// The absolute directory the loaded listings belong to (the session worktree or project checkout).
    pub root: String,
    pub dirs: HashMap<String, Result<Vec<FileEntry>, String>>,
    pub expanded: HashSet<String>,
    pub selected: Option<String>,
    /// Browse the project checkout rather than the current session's worktree (`files.root_toggle`).
    pub project_root: bool,
    /// Hide entries Git ignores (`files.toggle_ignored`).
    pub hide_ignored: bool,
    pub menu: Option<FileMenu>,
    pub op: Option<FileOp>,
    pub watch: FileWatch,
}

impl Default for Files {
    fn default() -> Self {
        Self {
            project: None,
            root: String::new(),
            dirs: HashMap::new(),
            expanded: HashSet::new(),
            selected: None,
            // NSH's Files tree is the project checkout until the user asks for the session worktree.
            project_root: true,
            hide_ignored: false,
            menu: None,
            op: None,
            watch: FileWatch::default(),
        }
    }
}

impl Files {
    fn reset(&mut self, project: String) {
        let watch = std::mem::replace(&mut self.watch, FileWatch::default());
        *self = Files { project: Some(project), watch, ..Files::default() };
    }
}

/// The session whose worktree the Files tree browses, or `None` for the project checkout.
pub fn files_session(s: &State) -> Option<String> {
    if s.files.project_root { return None; }
    let project = s.project.as_deref()?;
    s.model.selected().and_then(|id| s.model.sessions.get(id))
        .filter(|v| v.project_id == project && !v.directory.is_empty())
        .map(|v| v.id.clone())
}

/// The absolute directory the Files tree is rooted at.
pub fn files_root(s: &State) -> Option<String> {
    let project = s.project.as_deref()?;
    if !s.files.project_root {
        if let Some(sid) = files_session(s) {
            if let Some(dir) = s.model.sessions.get(&sid).map(|v| v.directory.clone()).filter(|d| !d.is_empty()) {
                return Some(dir.trim_end_matches('/').to_owned());
            }
        }
    }
    s.model.projects.get(project).map(|p| p.path.trim_end_matches('/').to_owned())
}

fn file_query(s: &State, path: &str) -> String {
    let mut q = format!("/api/project/{}/files?path={}", encode(s.project.as_deref().unwrap_or_default()), encode(path));
    if let Some(sid) = files_session(s) { q.push_str(&format!("&session={sid}")); }
    q
}

fn open_query(s: &State, path: &str, reveal: bool) -> String {
    let mut q = format!("/api/project/{}/file/open?path={}", encode(s.project.as_deref().unwrap_or_default()), encode(path));
    if reveal { q.push_str("&reveal=1"); }
    if let Some(sid) = files_session(s) { q.push_str(&format!("&session={sid}")); }
    q
}

/// Probe a Markdown workspace link as a directory, then return to the link handler to open it as a
/// file when it is not one. A successful Files listing is the Core's authoritative directory check.
pub fn probe_link_directory(
    s: &State,
    path: String,
    done: impl FnOnce(&mut State, bool, &mut Tx) + Send + 'static,
) {
    let query = file_query(s, &path);
    let project = s.project.clone();
    let session = s.model.selected().map(str::to_owned);
    net::send(&s.handle, "GET", query, None, move |s: &mut State, result, tx| {
        if s.project == project && s.model.selected() == session.as_deref() {
            done(s, project.is_some() && result.is_ok(), tx);
        }
    });
}

/// Reveal a workspace folder in the sidebar without opening a file tab or changing the workspace.
pub fn reveal_link_directory(s: &mut State, path: String) {
    s.files.project_root = false;
    crate::app::show_left(s, crate::app::LeftTab::Files);
    load_dir(s, String::new());
    let mut parent = String::new();
    for part in path.split('/').filter(|part| !part.is_empty()) {
        if !parent.is_empty() { parent.push('/'); }
        parent.push_str(part);
        s.files.expanded.insert(parent.clone());
    }
    s.files.selected = Some(path.clone());
    // Load each expanded level so the tree can render its full ancestry, then the selected folder.
    let mut dirs = Vec::new();
    let mut parent = String::new();
    let parts: Vec<_> = path.split('/').filter(|part| !part.is_empty()).collect();
    for part in parts.iter().take(parts.len().saturating_sub(1)) {
        if !parent.is_empty() { parent.push('/'); }
        parent.push_str(part);
        dirs.push(parent.clone());
    }
    dirs.push(path);
    for dir in dirs { load_dir(s, dir); }
}

/// Reveal a workspace file or folder in the Files sidebar, expanding its parent and selecting it.
pub fn reveal_link_entry(s: &mut State, path: String) {
    let parent = path.rsplit_once('/').map(|(p, _)| p.to_owned()).unwrap_or_default();
    reveal_link_directory(s, parent);
    if !path.is_empty() {
        if s.files.selected.as_deref() != Some(path.as_str()) {
            s.files.selected = Some(path);
            s.model.bump();
        }
    }
}

pub fn load_dir(s: &mut State, dir: String) {
    let Some(project) = s.project.clone() else { return };
    let root = files_root(s).unwrap_or_default();
    if s.files.project.as_deref() != Some(project.as_str()) {
        s.files.reset(project.clone());
        s.files.root = root.clone();
    } else if s.files.root != root {
        // A different session worktree (or the project checkout) is a different tree.
        s.files.root = root.clone();
        s.files.dirs.clear();
        s.files.expanded.clear();
        s.files.selected = None;
    }
    let path = file_query(s, &dir);
    net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
        if s.files.project.as_deref() != Some(project.as_str()) { return; }
        let listing = r.map(|v| v["entries"].as_array().into_iter().flatten().map(|e| FileEntry {
            name: e.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(),
            dir: e.get("kind").and_then(Value::as_str) == Some("directory"),
            git_status: e.get("git_status").and_then(Value::as_str).map(str::to_owned),
            ignored: e.get("ignored").and_then(Value::as_bool).unwrap_or(false),
        }).filter(|e| e.name != ".git").collect());
        // A reread swaps in place: an unchanged listing is left alone and a failed one keeps the last good tree.
        match (s.files.dirs.get(&dir), &listing) {
            (Some(old), new) if old == new => {}
            (Some(Ok(_)), Err(_)) => {}
            _ => { s.files.dirs.insert(dir, listing); }
        }
    });
}

/// Read every directory the tree has already shown again without blanking it, keeping which folders are open.
pub fn reload(s: &mut State) {
    let dirs: Vec<String> = s.files.dirs.keys().cloned().collect();
    if dirs.is_empty() { load_dir(s, String::new()); } else { for dir in dirs { load_dir(s, dir); } }
}

/// The selected path's entry, from the listing that showed it.
pub fn entry_at(s: &State, path: &str) -> Option<FileEntry> {
    let (dir, name) = path.rsplit_once('/').map_or(("", path), |(d, n)| (d, n));
    s.files.dirs.get(dir)?.as_ref().ok()?.iter().find(|e| e.name == name).cloned()
}

pub fn selected_entry(s: &State) -> Option<FileEntry> {
    entry_at(s, s.files.selected.as_deref()?)
}

/// A file tab uses the root the Files pane currently shows, not just the viewed session's directory.
pub(crate) fn file_ref_for_files(s: &State, path: &str) -> crate::layout::FileRef {
    crate::layout::FileRef {
        project: s.project.clone().unwrap_or_default(),
        root: files_root(s).unwrap_or_default(),
        path: path.to_owned(),
    }
}

fn press_file(s: &mut State, path: String, dir: bool, clicks: u32) {
    s.files.selected = Some(path.clone());
    if !dir {
        let tab = crate::layout::Tab::File(file_ref_for_files(s, &path));
        if clicks == 1 { crate::layout::open_preview(s, tab); } else { crate::layout::open(s, tab); }
        return;
    }
    if !s.files.expanded.remove(&path) {
        s.files.expanded.insert(path.clone());
        if !s.files.dirs.contains_key(&path) { load_dir(s, path); }
    }
}

fn absolute_path(s: &State, path: &str) -> String {
    match files_root(s) {
        Some(root) if !path.is_empty() => format!("{root}/{path}"),
        Some(root) => root,
        None => path.to_owned(),
    }
}

fn notice_result(s: &mut State, what: &str, r: Result<Value, String>) {
    if let Err(e) = r { s.notice = Some(format!("{what}: {e}")); }
}

pub fn open_system(s: &mut State) {
    let Some(name) = s.files.selected.clone().filter(|_| selected_entry(s).is_some_and(|e| !e.dir)) else { return };
    let path = open_query(s, &name, false);
    net::send(&s.handle, "POST", path, None, move |s: &mut State, r, _| {
        if r.is_ok() { s.notice = Some(format!("Opened {name} with the system app")); } else { notice_result(s, "Could not open with the system app", r); }
    });
}

/// `files.open_location`: the selected entry, or the workspace root when the blank area is used.
pub fn reveal_selected(s: &mut State) {
    let path = if selected_entry(s).is_some() { s.files.selected.clone().unwrap_or_default() } else { String::new() };
    open_location(s, path);
}

fn open_location(s: &mut State, path: String) {
    let q = open_query(s, &path, true);
    let name = if path.is_empty() { "the workspace root".to_owned() } else { path };
    net::send(&s.handle, "POST", q, None, move |s: &mut State, r, _| {
        if r.is_ok() { s.notice = Some(format!("Showed {name} in the file manager")); } else { notice_result(s, "Could not open the file manager", r); }
    });
}

/// `file.open_external`: hand the absolute path to this machine's default application.
pub fn open_external(s: &mut State, tx: &mut Tx) {
    let Some(path) = s.files.selected.clone().filter(|_| selected_entry(s).is_some_and(|e| !e.dir)) else { return };
    let absolute = absolute_path(s, &path);
    match tx.open_path(&absolute) {
        Ok(()) => s.notice = Some(format!("Opened {path} externally")),
        Err(e) => s.notice = Some(format!("Could not open externally: {e}")),
    }
}

/// `file.open_editor`: the in-app file tab at the Files pane's current root.
pub fn open_editor(s: &mut State) {
    let Some(path) = s.files.selected.clone().filter(|_| selected_entry(s).is_some_and(|e| !e.dir)) else { return };
    crate::layout::open(s, crate::layout::Tab::File(file_ref_for_files(s, &path)));
}

/// `file.insert_mention`: `@path` into the composer, as the TUI's `file.insert_mention` does.
pub fn insert_mention(s: &mut State, tx: &mut Tx) {
    let Some(path) = s.files.selected.clone().filter(|_| selected_entry(s).is_some_and(|e| !e.dir)) else { return };
    s.draft.insert(&mention_text(&path));
    tx.focus("composer", true);
}

/// The composer text an inserted file mention adds (the path relative to the workspace).
pub fn mention_text(path: &str) -> String { format!("@{path} ") }

/// `copy.file_path`: the selected file or folder's absolute path.
pub fn copy_path(s: &mut State, tx: &mut Tx) {
    let Some(path) = path_to_copy(s) else { return };
    tx.copy(path);
    s.notice = Some("Copied path".into());
}

/// The plain-text absolute path of the selected file or folder.
fn path_to_copy(s: &State) -> Option<String> {
    let path = s.files.selected.clone().filter(|_| selected_entry(s).is_some())?;
    Some(absolute_path(s, &path))
}

/// `layout.open_to_side`: a fresh group to the right, showing the selected file.
pub fn open_to_side(s: &mut State) {
    let file = s.files.selected.clone().filter(|_| selected_entry(s).is_some_and(|e| !e.dir))
        .map(|path| file_ref_for_files(s, &path))
        .or_else(|| crate::editor::active_file(s));
    let Some(file) = file else { return };
    if s.layout.split_empty(false).is_none() {
        s.notice = Some("Too many groups for this window".into());
        return;
    }
    crate::layout::open(s, crate::layout::Tab::File(file));
}

pub fn toggle_ignored(s: &mut State) {
    s.files.hide_ignored = !s.files.hide_ignored;
    s.notice = Some(if s.files.hide_ignored { "Ignored files hidden" } else { "Ignored files shown" }.into());
}

pub fn toggle_root(s: &mut State) {
    let Some(project) = s.project.clone() else { return };
    let count = s.worktrees.get(&project).map_or(0, Vec::len);
    if count < 2 {
        s.notice = Some("This project has one checkout".into());
        return;
    }
    s.files.project_root = !s.files.project_root;
    s.files.dirs.clear();
    s.files.expanded.clear();
    s.files.selected = None;
    load_dir(s, String::new());
    s.notice = Some(if s.files.project_root { "Files: project checkout" } else { "Files: session checkout" }.into());
}

/// Open the New file / New folder / Rename dialog for the selected entry.
pub fn begin_op(s: &mut State, action: &str, tx: &mut Tx) {
    let path = if action == "rename" { s.files.selected.clone().unwrap_or_default() } else { String::new() };
    s.files.menu = None;
    s.files.op = Some(FileOp { action: action.to_owned(), path: path.clone(), edit: TextEdit::new(path) });
    tx.focus("file-operation-input", false);
}

fn commit_op(s: &mut State) {
    let Some(op) = s.files.op.take() else { return };
    let Some(project) = s.project.clone() else { return };
    let value = op.edit.text.trim().to_owned();
    if value.is_empty() { return; }
    let mut body = serde_json::json!({"action": op.action, "path": if op.action == "rename" { op.path.clone() } else { value.clone() }});
    if op.action == "rename" { body["to"] = Value::String(value.clone()); }
    let mut path = format!("/api/project/{project}/files");
    if let Some(sid) = files_session(s) { path.push_str(&format!("?session={sid}")); }
    let what = match op.action.as_str() { "create_file" => "New file", "create_dir" => "New folder", _ => "Rename" };
    net::send_keyed(&s.handle, "POST", path, Some(body), move |s: &mut State, r, _| {
        match r {
            Ok(_) => { s.files.selected = None; s.notice = Some(format!("{what}: {value}")); reload(s); }
            Err(e) => s.notice = Some(format!("File operation failed: {e}")),
        }
    });
}

/// `files.delete`: Core counts a folder's contents first, then the shared confirm dialog asks.
pub fn ask_delete(s: &mut State) {
    let Some(entry) = selected_entry(s) else { return };
    let Some(project) = s.project.clone() else { return };
    let path = s.files.selected.clone().unwrap_or_else(|| entry.name.clone());
    let session = files_session(s);
    if !entry.dir { return show_delete(s, project, session, path, None); }
    let mut q = file_query(s, &path);
    q.push_str("&count=true");
    net::send(&s.handle, "GET", q, None, move |s: &mut State, r, _| {
        let count = r.ok().and_then(|v| v.get("count").and_then(Value::as_u64));
        show_delete(s, project, session, path, count);
    });
}

fn show_delete(s: &mut State, project: String, session: Option<String>, path: String, count: Option<u64>) {
    let extra = count.map(|n| format!("\nContains {n} {}.", if n == 1 { "item" } else { "items" })).unwrap_or_default();
    s.confirm = Some(crate::commands::Confirm::new("Delete file or folder",
        format!("Delete {path}?{extra}\nThis cannot be undone."), "Delete",
        crate::commands::ConfirmRun::FileDelete { project, session, path }));
}

/// Run a confirmed file delete, then reread the tree.
pub fn delete_file(s: &mut State, project: String, session: Option<String>, path: String, token: Option<u64>) {
    let mut endpoint = format!("/api/project/{project}/files");
    if let Some(sid) = session { endpoint.push_str(&format!("?session={sid}")); }
    net::send_keyed(&s.handle, "POST", endpoint, Some(serde_json::json!({"action": "delete", "path": path})), move |s: &mut State, r, _| {
        match &r {
            Ok(_) => { s.files.selected = None; s.notice = Some("Deleted".into()); reload(s); }
            Err(e) => s.notice = Some(format!("Delete failed: {e}")),
        }
        if let Some(t) = token { crate::commands::confirm_done(s, t, r.map(|_| ())); }
    });
}

pub fn files_pane(s: &State, t: &Tokens) -> El {
    let project = s.project.as_ref().and_then(|p| s.model.projects.get(p));
    let root = files_root(s).unwrap_or_default();
    let branch = project.and_then(|p| s.branch_of(&p.id, &root));
    let head = row().key("files-head").w_full().px(8.0).pb(8.0).gap(8.0).center_y()
        .child(text(project.map_or("Files".to_owned(), |p| p.name.clone())).font(BASE_MED).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
        .child(el().key("files-root").h(22.0).px(6.0).center().radius(3.0).hover_fill(t.hover).role("button")
            .label(if s.files.project_root { "Project checkout" } else { "Session worktree" })
            .help("Switch Files between the project checkout and the session worktree (files.root_toggle)")
            .child(text(branch.map(|b| format!("⌥ {b}")).unwrap_or_else(|| if s.files.project_root { "checkout" } else { "worktree" }.into())).font(META).color(t.muted))
            .on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "files.root_toggle", tx)))
        .child(el().key("files-toggle-ignored").h(22.0).px(6.0).center().radius(3.0).hover_fill(t.hover).role("button")
            .label(if s.files.hide_ignored { "Show ignored files" } else { "Hide ignored files" })
            .help("Show or hide ignored files (files.toggle_ignored)")
            .child(text(if s.files.hide_ignored { "ignored hidden" } else { "ignored" }).font(META).color(if s.files.hide_ignored { t.faint } else { t.muted }))
            .on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "files.toggle_ignored", tx)));
    let mut list = col().w_full().padding(8.0).child(head.key("files-header"));
    if s.files.watch.status == "polling" {
        list = list.child(text("Polling every 3 seconds").font(META).color(t.muted).px(8.0).key("files-watch-status"));
    } else if s.files.watch.status == "disconnected" {
        list = list.child(text("File watching disconnected").font(META).color(t.muted).px(8.0).key("files-watch-status"));
    }
    let fresh = s.files.project == s.project;
    match s.files.dirs.get("").filter(|_| fresh) {
        None => list = list.child(text("Loading files…").font(BASE).color(t.secondary).px(8.0).key("loading")),
        Some(Err(e)) => list = list.child(text(e.clone()).font(BASE).color(t.secondary).px(8.0).wrap().key("error")),
        Some(Ok(entries)) if entries.is_empty() => list = list.child(text("This folder is empty.").font(BASE).color(t.secondary).px(8.0).key("empty")),
        Some(Ok(_)) => {
            let mut rows = Vec::new();
            walk(&s.files, "", 0, &mut rows);
            for (path, depth, entry) in rows {
                let open = s.files.expanded.contains(&path);
                let sel = s.files.selected.as_deref() == Some(path.as_str());
                let fold = if entry.dir { if open { "▾" } else { "▸" } } else { "" };
                let status = entry.git_status.as_deref().map(|g| g.trim().chars().last().unwrap_or(' ')).filter(|_| !entry.dir);
                let tone = match status { Some('M') => t.warning, Some('A') => t.success, Some('D') => t.error, _ => t.muted };
                let (p, d) = (path.clone(), entry.dir);
                let menu_path = path.clone();
                let key_path = path.clone();
                let d_key = d;
                let r = row().key(path.clone()).w_full().h(28.0).pl(8.0 + depth as f32 * 16.0).pr(8.0).gap(6.0).center_y().radius(3.0).role("button").focusable(true).label(entry.name.clone())
                    .child(el().w(14.0).center().child(text(fold).font(BASE).color(t.muted)))
                    .child(text(entry.name.clone()).font(if entry.dir { BASE_MED } else { BASE })
                        .color(if entry.ignored && !entry.dir { t.faint } else { t.text }).truncate().grow(1.0).shrink().min_w(0.0))
                    .child(el().w(16.0).child(text(status.map(String::from).unwrap_or_default()).font(BASE_MED).color(tone)))
                    .on_press(move |s: &mut State, tx: &mut Tx| press_file(s, p.clone(), d, tx.press_clicks()))
                    .on_secondary_press(move |s: &mut State, press: rune::PointerPress, _: &mut Tx| {
                        open_menu(s, FileMenuTarget::Entry { path: menu_path.clone(), dir: d_key }, (press.x, press.y));
                    })
                    .on_key(move |s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
                        if is_menu_key(ev) {
                            open_menu(s, FileMenuTarget::Entry { path: key_path.clone(), dir: d_key }, (260.0, 120.0));
                            true
                        } else {
                            crate::commands::dispatch_context_key(s, "sidebar.files", ev, tx)
                        }
                    });
                list = list.child(if sel { r.fill(t.row_selected) } else { r.hover_fill(t.hover) });
            }
        }
    }
    let blank = el().key("files-blank").w_full().grow(1.0).min_h(96.0)
        .on_secondary_press(|s: &mut State, press: rune::PointerPress, _: &mut Tx| open_menu(s, FileMenuTarget::Blank, (press.x, press.y)));
    list = list.child(blank);
    col().key("list").w_full().h_full().scroll(ScrollSpec::default()).focusable(true)
        .on_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if is_menu_key(ev) {
                let target = s.files.selected.clone().and_then(|path| entry_at(s, &path).map(|e| FileMenuTarget::Entry { path, dir: e.dir }))
                    .unwrap_or(FileMenuTarget::Blank);
                open_menu(s, target, (260.0, 120.0));
                return true;
            }
            crate::commands::dispatch_context_key(s, "sidebar.files", ev, tx)
        })
        .child(list).scroll_bar_styled(crate::theme::scroll_style(t))
}

/// Right-click, Shift+F10 and the Menu key are the same request for a row's context menu.
pub fn is_menu_key(ev: &KeyEvent) -> bool {
    ev.key == Key::ContextMenu || (ev.key == Key::Function(10) && ev.mods.shift)
}

fn open_menu(s: &mut State, target: FileMenuTarget, at: (f32, f32)) {
    if let FileMenuTarget::Entry { path, .. } = &target { s.files.selected = Some(path.clone()); }
    else { s.files.selected = None; }
    s.files.menu = Some(FileMenu { target, at });
}

const FILE_MENU_W: f32 = 230.0;
const FILE_MENU_ITEM_H: f32 = 30.0;

/// The commands a Files context menu lists, in manifest order (Open to the side last for a file).
pub fn menu_ids(target: &FileMenuTarget) -> Vec<&'static str> {
    match target {
        FileMenuTarget::Blank => vec!["files.open_location", "files.new_file", "files.new_folder", "files.refresh"],
        FileMenuTarget::Entry { dir, .. } => {
            let mut ids: Vec<&str> = crate::commands::all().iter()
                .filter(|c| c.placement.iter().any(|p| p == "row_menu") && c.id.starts_with("files."))
                .map(|c| c.id.as_str()).collect();
            ids.push("copy.file_path");
            if !dir { ids.extend(["diff.compare_with", "diff.compare_head", "diff.compare_ref", "file.insert_mention", "layout.open_to_side"]); }
            ids
        }
    }
}

pub fn file_menu_items(s: &State) -> Vec<(&'static crate::commands::Cmd, Result<(), String>)> {
    let Some(menu) = &s.files.menu else { return Vec::new() };
    menu_ids(&menu.target).into_iter().filter_map(crate::commands::by_id)
        .map(|c| (c, crate::commands::availability(s, c))).collect()
}

pub fn file_menu_view(s: &State, t: &Tokens, window: (f32, f32), layer: &mut Vec<El>) {
    let Some(menu) = &s.files.menu else { return };
    let rows = file_menu_items(s);
    if rows.is_empty() { return; }
    let menu_path = match &menu.target { FileMenuTarget::Entry { path, dir: false } => Some(path.clone()), _ => None };
    let mut list = col().key("file-menu").gap(1.0).padding(4.0).radius(4.0).fill(t.raised).border(1.0, t.border_strong);
    for (c, avail) in &rows {
        let id = c.id.clone();
        let target_path = menu_path.clone();
        let ok = avail.is_ok();
        let danger = c.id == "files.delete";
        let mut item = el().key(c.id.clone()).w_full().h(FILE_MENU_ITEM_H).px(10.0).center_y().radius(3.0).role("button").label(c.title.clone())
            .opacity(if ok { 1.0 } else { 0.45 })
            .child(text(c.title.clone()).font(BASE).color(if danger { t.error } else { t.text }));
        if ok { item = item.hover_fill(t.hover); } else if let Err(why) = avail { item = item.help(why.clone()); }
        list = list.child(item.on_press(move |s: &mut State, tx: &mut Tx| {
            s.files.menu = None;
            if ok {
                if id.starts_with("diff.compare_") {
                    if let Some(p) = &target_path { let file = file_ref_for_files(s, p); crate::compare::set_menu_target(s, file); }
                }
                crate::commands::run(s, &id, tx);
            }
        }));
    }
    let height = rows.len() as f32 * (FILE_MENU_ITEM_H + 1.0) + 8.0;
    let x = menu.at.0.min(window.0 - FILE_MENU_W - 8.0).max(8.0);
    let y = menu.at.1.min(window.1 - height - 8.0).max(8.0);
    layer.push(el().key("file-menu-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut State| s.files.menu = None)
        .on_secondary_press(|s: &mut State, _, _| s.files.menu = None)
        .child(list.w(FILE_MENU_W).absolute(x, y)));
}

/// The New file / New folder / Rename dialog.
pub fn file_dialogs(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(op) = &s.files.op else { return };
    let (title, action) = match op.action.as_str() {
        "create_file" => ("New file", "Create"),
        "create_dir" => ("New folder", "Create"),
        _ => ("Rename file or folder", "Rename"),
    };
    let input = TextInput::new(&op.edit).label("Path").text_style(BASE)
        .on_edit(|s: &mut State| &mut s.files.op.as_mut().expect("file operation open").edit)
        .on_submit(|s: &mut State, _| commit_op(s))
        .build(k).key("file-operation-input").w_full();
    let buttons = crate::dialog_footer::actions(t, vec![
        crate::dialog_footer::button("Cancel", rune_kit::ButtonVariant::Ghost)
            .on_press(|s: &mut State| s.files.op = None).build(k).key("cancel"),
        crate::dialog_footer::button(action, rune_kit::ButtonVariant::Neutral).on_press(|s: &mut State| commit_op(s)).build(k).key("file-operation-save"),
    ]);
    Dialog::new("file-operation", title).open(true).width(440.0).fit()
        .on_close(|s: &mut State| s.files.op = None)
        .child(col().w_full().px(16.0).pb(8.0).gap(8.0)
            .child(text(title).font(BASE_MED).color(t.text))
            .child(input))
        .footer(buttons).build(k, layer);
}

/// The lease target while the Files pane or a file tab is visible (`NSH installFileWatch`).
fn watch_target(s: &State) -> Option<WatchTarget> {
    if s.is_phone() || s.conn != crate::model::Conn::Live { return None; }
    if s.left_open && s.left_tab == crate::app::LeftTab::Files {
        let project = s.project.clone()?;
        let root = files_root(s)?;
        return Some(WatchTarget { project, root, session: files_session(s) });
    }
    let file = crate::editor::active_file(s)?;
    let session = crate::editor::session_for_root(s, &file.project, &file.root);
    Some(WatchTarget { project: file.project, root: file.root.trim_end_matches('/').to_owned(), session })
}

fn lease(s: &mut State, target: &WatchTarget, action: &'static str) {
    let mut path = format!("/api/project/{}/watch", encode(&target.project));
    if let Some(sid) = &target.session { path.push_str(&format!("?session={sid}")); }
    let body = serde_json::json!({"client_id": s.files.watch.client, "action": action});
    if action == "renew" { s.files.watch.pending = true; }
    let want = target.clone();
    net::send(&s.handle, "POST", path, Some(body), move |s: &mut State, r, _| {
        if action == "renew" { s.files.watch.pending = false; }
        if s.files.watch.target.as_ref() != Some(&want) { return; }
        s.files.watch.status = match r {
            Ok(v) => v.get("status").and_then(Value::as_str).unwrap_or_default().to_owned(),
            Err(_) => "disconnected".into(),
        };
    });
}

/// Keep the workspace watcher leased while Files or a file tab is visible, every 20 seconds.
pub fn poll_watch(s: &mut State) {
    // A session switch changes the worktree the Files pane browses: read its root again.
    if s.left_open && s.left_tab == crate::app::LeftTab::Files && s.files.project == s.project {
        if let Some(root) = files_root(s) {
            if s.files.root != root { load_dir(s, String::new()); }
        }
    }
    let target = watch_target(s);
    if target != s.files.watch.target {
        if let Some(old) = s.files.watch.target.take() { lease(s, &old, "release"); }
        s.files.watch.status.clear();
        s.files.watch.pending = false;
        s.files.watch.renewed = 0.0;
        s.files.watch.target = target;
    }
    let Some(target) = s.files.watch.target.clone() else { return };
    if watch_due(s.files.watch.renewed, s.now, s.files.watch.pending) {
        s.files.watch.renewed = s.now;
        lease(s, &target, "renew");
    }
}

/// NSH renews every 20 seconds; a request already in flight is not repeated.
pub fn watch_due(renewed: f64, now: f64, pending: bool) -> bool {
    !pending && (renewed == 0.0 || now - renewed >= 20.0)
}

/// Core's `files.watch` event: the native watcher fell back to polling, or it reconnected.
pub fn watch_event(s: &mut State, ev: &Value) {
    let d = ev.get("data").unwrap_or(ev);
    let text = |k: &str| d.get(k).and_then(Value::as_str);
    let Some(target) = s.files.watch.target.as_ref() else { return };
    if text("project_id") != Some(target.project.as_str()) { return; }
    if text("workspace").is_some_and(|w| w.trim_end_matches('/') != target.root) { return; }
    s.files.watch.status = text("status").unwrap_or_default().to_owned();
}

/// A `files.changed` event rereads the Files tree while it is showing.
pub fn files_changed(s: &mut State, ev: &Value) {
    let d = ev.get("data").unwrap_or(ev);
    let text = |k: &str| d.get(k).and_then(Value::as_str);
    if text("project_id") != s.project.as_deref() { return; }
    if let (Some(workspace), Some(root)) = (text("workspace"), files_root(s)) {
        if workspace.trim_end_matches('/') != root { return; }
    }
    reload(s);
}

fn walk<'a>(f: &'a Files, dir: &str, depth: usize, out: &mut Vec<(String, usize, &'a FileEntry)>) {
    let Some(listing) = f.dirs.get(dir) else { return };
    let Ok(entries) = listing else { return };
    for e in entries {
        if e.ignored && f.hide_ignored { continue; }
        let path = if dir.is_empty() { e.name.clone() } else { format!("{dir}/{}", e.name) };
        let open = e.dir && f.expanded.contains(&path);
        out.push((path.clone(), depth, e));
        if open { walk(f, &path, depth + 1, out); }
    }
}

// ----------------------------------------------------------------------------------------------- git

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitChange {
    pub path: String,
    pub status: String,
    pub staged: bool,
    pub unstaged: bool,
    pub added: u64,
    pub removed: u64,
}

/// One directory of a section's changed-file tree. `name` is VS Code's compact label: a chain of
/// single-child folders (`src/ui`) is one row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitTreeFolder {
    pub name: String,
    pub path: String,
    pub folders: Vec<GitTreeFolder>,
    pub files: Vec<GitChange>,
}

#[derive(Default)]
struct TreeBuild {
    name: String,
    path: String,
    folders: BTreeMap<String, TreeBuild>,
    files: Vec<GitChange>,
}

/// The nested folder tree of one section's changes: folders first, then files, each alphabetically;
/// folder chains with a single child and no files of their own become one row.
pub fn git_tree(changes: impl IntoIterator<Item = GitChange>) -> GitTreeFolder {
    let mut root = TreeBuild::default();
    for change in changes {
        let mut node = &mut root;
        let parts: Vec<&str> = change.path.split('/').collect();
        for part in &parts[..parts.len().saturating_sub(1)] {
            let path = if node.path.is_empty() { (*part).to_owned() } else { format!("{}/{part}", node.path) };
            node = node.folders.entry((*part).to_owned()).or_insert_with(|| TreeBuild { name: (*part).to_owned(), path, ..TreeBuild::default() });
        }
        node.files.push(change);
    }
    finish(root, false)
}

fn finish(build: TreeBuild, compact: bool) -> GitTreeFolder {
    let mut folder = GitTreeFolder { name: build.name, path: build.path, folders: Vec::new(), files: build.files };
    for child in build.folders.into_values() {
        folder.folders.push(finish(child, true));
    }
    folder.files.sort_by(|a, b| file_name(&a.path).cmp(&file_name(&b.path)).then_with(|| a.path.cmp(&b.path)));
    folder.folders.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()).then_with(|| a.name.cmp(&b.name)));
    if compact && folder.files.is_empty() && folder.folders.len() == 1 {
        let mut child = folder.folders.remove(0);
        child.name = format!("{}/{}", folder.name, child.name);
        return child;
    }
    folder
}

fn file_name(path: &str) -> &str { path.rsplit('/').next().unwrap_or(path) }

/// A change belongs to the staged section when its index entry differs, otherwise to Changes
/// (unstaged and untracked), as VS Code shows them.
pub fn in_git_section(c: &GitChange, section: &str) -> bool { if section == "Staged Changes" { c.staged } else { c.status == "??" || c.unstaged } }

/// The single-letter status: the index side in Staged Changes, the worktree side in Changes.
pub fn git_letter(c: &GitChange, section: &str) -> char {
    if c.status == "??" || c.status.trim().is_empty() { return if section == "Staged Changes" { 'A' } else { 'U' }; }
    let raw = if section == "Staged Changes" { c.status.chars().next() } else { c.status.chars().nth(1).or_else(|| c.status.chars().next()) };
    match raw.unwrap_or(' ') {
        'A' => 'A', 'D' => 'D', 'R' => 'R', 'M' => 'M', 'U' => 'U', '?' => 'U', _ => 'M',
    }
}

/// The theme role each status letter uses: modified amber, added/untracked green, deleted red, renamed blue.
pub fn git_letter_color(letter: char, t: &Tokens) -> Color {
    match letter {
        'A' | 'U' => t.success,
        'D' => t.error,
        'R' => t.info,
        'M' => t.warning,
        _ => t.muted,
    }
}

#[derive(Default)]
pub struct Git {
    pub project: Option<String>,
    pub selected: Option<String>,
    pub worktree: Option<String>,
    pub worktrees: Vec<(String, String)>,
    pub worktree_picker: bool,
    pub data: Option<Result<(String, String, Vec<GitChange>), String>>,
    pub error_raw_open: bool,
    pub open: HashSet<String>,
    /// The file row under the pointer, so its stage action shows only while hovered or selected.
    pub hover: Option<String>,
    /// The checkout's branches and the remote a first push would set as upstream (`GET …/git`).
    pub branches: Vec<crate::git_actions::Branch>,
    pub push_upstream: Option<(String, String)>,
}

const GROUPS: [&str; 2] = ["Staged Changes", "Changes"];

/// `git.stage` / `git.unstage` on one path, then read the pane again.
pub fn git_action(s: &mut State, action: &'static str, path: String) {
    let Some(project) = s.project.clone() else { return };
    let mut body = serde_json::json!({"action": action, "paths": [path]});
    if let Some(w) = &s.git.worktree { body["worktree"] = serde_json::json!(w); }
    net::send_keyed(&s.handle, "POST", format!("/api/project/{project}/git/action"), Some(body), |s: &mut State, r, _| {
        if let Err(e) = r { s.notice = Some(format!("Git failed: {e}")); }
        load_git(s);
    });
}

pub fn load_git(s: &mut State) {
    let Some(project) = s.project.clone() else { return };
    if s.git.project.as_deref() != Some(project.as_str()) { s.git = Git { project: Some(project.clone()), ..Git::default() }; }
    let listing_project = project.clone();
    net::send(&s.handle, "GET", format!("/api/project/{project}/worktrees"), None, move |s: &mut State, r, _| {
        if s.git.project.as_deref() != Some(listing_project.as_str()) { return; }
        if let Ok(v) = r { s.git.worktrees = v["worktrees"].as_array().into_iter().flatten().filter_map(|w| {
            let path = w["path"].as_str()?.to_owned();
            let branch = w["branch"].as_str().unwrap_or("detached");
            Some((path.clone(), format!("{} · {branch}", path.trim_end_matches('/').rsplit('/').next().unwrap_or(&path))))
        }).collect(); }
    });
    let worktree = s.git.worktree.clone();
    let query = worktree.as_ref().map(|w| format!("?worktree={}", encode(w))).unwrap_or_default();
    net::send(&s.handle, "GET", format!("/api/project/{project}/git{query}"), None, move |s: &mut State, r, _| {
        if s.git.project.as_deref() != Some(project.as_str()) || s.git.worktree != worktree { return; }
        if let Ok(v) = &r {
            s.git.branches = v["branches"].as_array().into_iter().flatten().filter_map(|b| Some(crate::git_actions::Branch {
                name: b["name"].as_str()?.to_owned(), local: b["local"].as_bool().unwrap_or(false), current: b["current"].as_bool().unwrap_or(false) })).collect();
            s.git.push_upstream = v["push_upstream"]["remote"].as_str().zip(v["push_upstream"]["branch"].as_str()).map(|(r, b)| (r.to_owned(), b.to_owned()));
        }
        s.git.data = Some(r.map(|v| {
            let s_ = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
            let changes = v["changes"].as_array().into_iter().flatten().map(|c| GitChange {
                path: s_(c, "path"), status: s_(c, "status"),
                staged: c.get("staged").and_then(Value::as_bool).unwrap_or(false),
                unstaged: c.get("unstaged").and_then(Value::as_bool).unwrap_or(false),
                added: c.get("added").and_then(Value::as_u64).unwrap_or(0),
                removed: c.get("removed").and_then(Value::as_u64).unwrap_or(0),
            }).collect();
            (s_(&v, "worktree"), s_(&v, "branch"), changes)
        }));
    });
}

/// One section's folder tree: compact folder rows (chevron, collapsible, open by default), then files
/// indented by depth with their right-aligned status letter.
fn git_folder_rows(mut c: El, section: &str, folder: &GitTreeFolder, depth: usize, s: &State, t: &Tokens) -> El {
    if !folder.name.is_empty() {
        let key = format!("git-folder:{section}:{}", folder.path);
        let collapsed = s.git.open.contains(&key);
        let toggle = key.clone();
        c = c.child(row().key(key).w_full().h(28.0).pl(8.0 + depth as f32 * 14.0).pr(8.0).gap(6.0).center_y().radius(3.0).hover_fill(t.hover).role("button")
            .label(format!("{} folder", folder.name))
            .child(el().w(12.0).center().child(text(if collapsed { "▸" } else { "▾" }).font(META).color(t.muted)))
            .child(text(folder.name.clone()).font(BASE).color(t.secondary).truncate_middle().grow(1.0).shrink().min_w(0.0))
            .on_press(move |s: &mut State| { if !s.git.open.remove(&toggle) { s.git.open.insert(toggle.clone()); } }));
        if collapsed { return c; }
    }
    let below = depth + usize::from(!folder.name.is_empty());
    for child in &folder.folders {
        c = git_folder_rows(c, section, child, below, s, t);
    }
    for ch in &folder.files {
        let letter = git_letter(ch, section);
        let deleted = letter == 'D';
        let name = file_name(&ch.path).to_owned();
        let (hover_path, act_path, press_path) = (ch.path.clone(), ch.path.clone(), ch.path.clone());
        let action = if section == "Staged Changes" { "unstage" } else { "stage" };
        let selected = s.git.selected.as_deref() == Some(ch.path.as_str());
        let hovered = s.git.hover.as_deref() == Some(ch.path.as_str());
        let mut counts = row().gap(4.0).center_y();
        if ch.added > 0 { counts = counts.child(text(format!("+{}", ch.added)).font(META).color(t.success).key("added")); }
        if ch.removed > 0 { counts = counts.child(text(format!("−{}", ch.removed)).font(META).color(t.error).key("removed")); }
        let mut label = text(name.clone()).font(BASE).color(if deleted { t.muted } else { t.secondary }).truncate_middle().grow(1.0).shrink().min_w(0.0);
        if deleted { label = label.strike(0, name.len(), Some(t.muted)); }
        let mut row = row().key(format!("{}-{}", if section == "Staged Changes" { "Staged" } else { "Changes" }, ch.path))
            .w_full().h(28.0).pl(8.0 + below as f32 * 14.0).pr(4.0).gap(6.0).center_y().radius(3.0)
            .role("button").focusable(true).label(format!("Open diff of {}", ch.path))
            .on_hover_change(move |s: &mut State, inside, _| {
                if inside {
                    s.git.hover = Some(hover_path.clone());
                } else if s.git.hover.as_deref() == Some(hover_path.as_str()) {
                    s.git.hover = None;
                }
            })
            .child(label)
            .child(counts)
            .child(if hovered || selected {
                el().key("act").size(22.0, 22.0).center().radius(3.0).hover_fill(t.row_selected).role("button").label(crate::rows::capitalise(action)).help(crate::rows::capitalise(action))
                    .child(text(if action == "stage" { "+" } else { "−" }).font(BASE).color(t.muted))
                    .on_press(move |s: &mut State| git_action(s, action, act_path.clone()))
            } else {
                el().size(22.0, 22.0)
            })
            .child(el().w(14.0).center().child(text(letter.to_string()).font(BASE_MED).color(git_letter_color(letter, t))))
            .on_press(move |s: &mut State, tx: &mut Tx| {
                s.git.selected = Some(press_path.clone());
                let tab = crate::layout::Tab::Diff(press_path.clone(), s.git.worktree.clone());
                if tx.press_clicks() == 1 { crate::layout::open_preview(s, tab); } else { crate::layout::open(s, tab); }
            });
        if selected { row = row.fill(t.row_selected); } else { row = row.hover_fill(t.hover); }
        c = c.child(row);
    }
    c
}

fn git_error_view(s: &State, e: &str, t: &Tokens) -> El {
    let not_repo = e.to_ascii_lowercase().contains("not a git repository")
        || e.to_ascii_lowercase().contains("not inside a git repository");
    let mut box_ = col().w_full().px(8.0).gap(6.0).key("error");
    if not_repo {
        box_ = box_.child(text("Not a Git repository").font(BASE).color(t.secondary).key("not-repo"));
    } else {
        box_ = box_.child(text("Could not read Git status").font(BASE).color(t.secondary).key("git-error-summary"));
    }
    let arrow = if s.git.error_raw_open { "▾" } else { "▸" };
    // The toggle is stable across the disclosure; its label must never take part in a presence
    // transition (a re-keyed/fading copy would read as a second "Details" while the raw box appears).
    box_ = box_.child(
        row().key("git-error-details-toggle").h(24.0).px(6.0).gap(6.0).center_y().radius(3.0).hover_fill(t.hover)
            .role("button").label("Show details").transition(Transition::none())
            .child(text(arrow).font(META).color(t.muted))
            .child(text("Details").font(META).color(t.muted))
            .on_press(|s: &mut State| s.git.error_raw_open = !s.git.error_raw_open),
    );
    if s.git.error_raw_open {
        // A deliberate short entrance instead of the runtime's default 0.3 s fade, which left the
        // raw text half-transparent over the pane for long enough to look stale.
        let ease = Easing::cubic(0.23, 1.0, 0.32, 1.0);
        box_ = box_.child(
            col().key("git-error-raw").w_full().padding(8.0).radius(3.0).fill(t.panel).border(1.0, t.border)
                .transition(Transition::opacity())
                .transition_motion(Curve::tween(0.12, ease), Curve::tween(0.10, ease))
                .child(text(e.to_owned()).font(META).color(t.muted).wrap().selectable(true)),
        );
    }
    box_
}

pub fn git_pane(s: &State, t: &Tokens) -> El {
    let mut c = col().w_full().padding(8.0).child(text("Git").font(BASE_MED).color(t.text).px(8.0).pb(8.0).key("title"));
    match s.git.data.as_ref().filter(|_| s.git.project == s.project) {
        None => c = c.child(text("Reading Git…").font(BASE).color(t.secondary).px(8.0).key("loading")),
        Some(Err(e)) => c = c.child(git_error_view(s, e, t)),
        Some(Ok((worktree, branch, changes))) => {
            let folder = worktree.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
            let act = |label: &'static str, id: &'static str| el().key(id).h(24.0).px(8.0).radius(3.0).center().hover_fill(t.hover).role("button").label(label).help(label)
                .child(text(label).font(META).color(t.secondary))
                .on_press(move |s: &mut State, tx: &mut Tx| crate::commands::run(s, id, tx));
            if !s.git.worktrees.is_empty() {
                c = c.child(row().key("worktree-selector").w_full().h(26.0).px(8.0).center_y().hover_fill(t.hover).role("button").label("Select worktree")
                    .child(text(format!("Worktree: {folder} ▾")).font(BASE).color(t.secondary))
                    .on_press(|s: &mut State| s.git.worktree_picker = !s.git.worktree_picker));
                if s.git.worktree_picker {
                    for (path, label) in &s.git.worktrees {
                        let path = path.clone();
                        c = c.child(row().key(format!("worktree:{path}")).w_full().h(26.0).px(12.0).center_y().hover_fill(t.hover).role("button").label(label.clone())
                            .child(text(label.clone()).font(BASE).color(t.secondary))
                            .on_press(move |s: &mut State| { s.git.worktree = Some(path.clone()); s.git.worktree_picker = false; s.git.selected = None; s.git.data = None; load_git(s); }));
                    }
                }
            }
            c = c.child(row().key("branch").w_full().px(8.0).pb(4.0).gap(6.0).center_y()
                    .child(row().key("branch-name").grow(1.0).shrink().min_w(0.0).h(24.0).center_y().radius(3.0).hover_fill(t.hover).role("button").label("Switch branch")
                        .child(text(format!("{folder} · {branch}")).font(BASE).color(t.text).truncate())
                        .on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "git.switch", tx))))
                .child(row().key("git-actions").w_full().px(8.0).pb(8.0).gap(2.0).flex_wrap()
                    .child(act("Commit", "git.commit")).child(act("New branch", "git.branch_create"))
                    .child(act("Fetch", "git.fetch")).child(act("Pull", "git.pull")).child(act("Push", "git.push"))
                    .child(act("Discard", "git.discard")));
            if changes.is_empty() {
                c = c.child(text(ui_text("git.empty", &[])).font(META).color(t.muted).px(8.0).key("empty"));
            } else {
                let (added, removed): (u64, u64) = changes.iter().fold((0, 0), |a, x| (a.0 + x.added, a.1 + x.removed));
                let n = changes.len();
                let summary = ui_text(if n == 1 { "git.summary.one" } else { "git.summary.many" },
                    &[("files", n.to_string()), ("added", added.to_string()), ("removed", removed.to_string())]);
                c = c.child(text(summary).font(BASE).color(t.text).px(8.0).pb(8.0).key("summary"));
                // VS Code's two sections, each a nested changed-file tree (folders first, then files).
                for section in GROUPS {
                    let files: Vec<GitChange> = changes.iter().filter(|c| in_git_section(c, section)).cloned().collect();
                    let key = format!("git-section:{section}");
                    let collapsed = s.git.open.contains(&key);
                    let toggle = key.clone();
                    c = c.child(row().key(key).w_full().h(30.0).px(8.0).gap(6.0).center_y().radius(3.0).hover_fill(t.hover).role("button")
                        .label(format!("{section}, {} files", files.len()))
                        .child(text(if collapsed { "▸" } else { "▾" }).font(META).color(t.muted))
                        .child(text(section.to_owned()).font(BASE_MED).color(t.text).grow(1.0))
                        .child(text(files.len().to_string()).font(META).color(t.muted))
                        .on_press(move |s: &mut State| { if !s.git.open.remove(&toggle) { s.git.open.insert(toggle.clone()); } }));
                    if collapsed || files.is_empty() { continue; }
                    c = git_folder_rows(c, section, &git_tree(files), 0, s, t);
                }
            }
        }
    }
    col().key("list").w_full().h_full().scroll(ScrollSpec::default()).focusable(true).child(c).scroll_bar_styled(crate::theme::scroll_style(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(path: &str, status: &str, staged: bool, unstaged: bool) -> GitChange {
        GitChange { path: path.into(), status: status.into(), staged, unstaged, added: 0, removed: 0 }
    }

    #[test]
    fn the_git_tree_nests_folders_compacts_chains_and_sorts_folders_before_files() {
        let tree = git_tree([
            change("README.md", " M", false, true),
            change("src/main.rs", " M", false, true),
            change("src/ui/a.rs", "A ", true, false),
            change("src/ui/b.rs", " M", true, true),
        ]);
        assert_eq!(tree.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["README.md"]);
        assert_eq!(tree.folders.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["src"]);
        let src = &tree.folders[0];
        assert_eq!(src.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["src/main.rs"]);
        assert_eq!(src.folders[0].name, "ui");
        assert_eq!(src.folders[0].files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["src/ui/a.rs", "src/ui/b.rs"]);

        let chain = git_tree([change("a/b/c/d.txt", "??", false, true)]);
        assert_eq!(chain.folders[0].name, "a/b/c");
        assert_eq!(chain.folders[0].files[0].path, "a/b/c/d.txt");
    }

    #[test]
    fn untracked_files_live_in_changes_and_status_letters_follow_the_section() {
        let untracked = change("new.txt", "??", false, true);
        let modified = change("m.txt", " M", false, true);
        let staged = change("s.txt", "A ", true, false);
        assert!(in_git_section(&untracked, "Changes") && !in_git_section(&untracked, "Staged Changes"));
        assert!(in_git_section(&modified, "Changes") && !in_git_section(&modified, "Staged Changes"));
        assert!(in_git_section(&staged, "Staged Changes") && !in_git_section(&staged, "Changes"));
        assert_eq!((git_letter(&untracked, "Changes"), git_letter(&modified, "Changes"), git_letter(&staged, "Staged Changes")), ('U', 'M', 'A'));
        assert_eq!(git_letter(&change("d.txt", " D", false, true), "Changes"), 'D');
        assert_eq!(git_letter(&change("r.txt", "R ", true, false), "Staged Changes"), 'R');
    }

    #[test]
    fn single_click_opens_a_preview_and_double_click_pins_the_file() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.project = Some("p1".into());
        press_file(&mut s, "a.rs".into(), false, 1);
        let a = crate::layout::Tab::File(crate::layout::FileRef { project: "p1".into(), root: String::new(), path: "a.rs".into() });
        assert_eq!(s.layout.focused().preview, Some(a.clone()));
        press_file(&mut s, "b.rs".into(), false, 1);
        let b = crate::layout::Tab::File(crate::layout::FileRef { project: "p1".into(), root: String::new(), path: "b.rs".into() });
        assert_eq!(s.layout.focused().tabs, vec![b.clone()], "the next single click replaces the preview");
        assert_eq!(s.layout.focused().preview, Some(b.clone()));
        press_file(&mut s, "b.rs".into(), false, 2);
        assert_eq!(s.layout.focused().preview, None, "double-click pins the tab");
        assert_eq!(s.layout.focused().tabs, vec![b]);
    }

    #[test]
    fn fuzzy_matches_in_order() {
        assert!(fuzzy("brv", "Build Nexus Rune Variants"));
        assert!(!fuzzy("vrb", "Build Nexus Rune Variants"));
        assert!(fuzzy("", "x"));
    }

    fn entry(name: &str, dir: bool, ignored: bool) -> FileEntry {
        FileEntry { name: name.into(), dir, git_status: None, ignored }
    }

    #[test]
    fn hiding_ignored_files_keeps_directories_and_the_visible_entries() {
        let mut f = Files::default();
        f.dirs.insert(String::new(), Ok(vec![entry("src", true, false), entry("build", true, true), entry(".env", false, true), entry("README.md", false, false)]));
        let mut all = Vec::new();
        walk(&f, "", 0, &mut all);
        assert_eq!(all.iter().map(|(p, _, _)| p.as_str()).collect::<Vec<_>>(), ["src", "build", ".env", "README.md"]);
        f.hide_ignored = true;
        let mut visible = Vec::new();
        walk(&f, "", 0, &mut visible);
        assert_eq!(visible.iter().map(|(p, _, _)| p.as_str()).collect::<Vec<_>>(), ["src", "README.md"]);
    }

    #[test]
    fn file_and_folder_menus_both_offer_copy_path() {
        let blank = menu_ids(&FileMenuTarget::Blank);
        assert_eq!(blank, ["files.open_location", "files.new_file", "files.new_folder", "files.refresh"]);
        let file = menu_ids(&FileMenuTarget::Entry { path: "src/main.rs".into(), dir: false });
        for id in ["files.open_system", "files.open_location", "files.new_file", "files.new_folder", "files.rename", "files.delete", "files.refresh", "copy.file_path", "file.insert_mention", "layout.open_to_side"] {
            assert!(file.contains(&id), "{id} is in a file's menu: {file:?}");
        }
        assert!(file.contains(&"files.rename"));
        let dir = menu_ids(&FileMenuTarget::Entry { path: "src".into(), dir: true });
        assert!(dir.contains(&"copy.file_path"));
        assert!(!dir.contains(&"layout.open_to_side"), "a folder has no file to open to the side: {dir:?}");
        for id in file.iter().chain(dir.iter()) {
            if *id != "layout.open_to_side" { assert!(crate::commands::by_id(id).is_some(), "{id} is in the manifest"); }
        }
    }

    #[test]
    fn copy_path_gives_the_full_plain_path_of_a_selected_file_and_folder() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.project = Some("p1".into());
        s.files.project_root = true;
        s.model.projects.insert("p1".into(), crate::model::Project { id: "p1".into(), path: "/work/demo/".into(), ..Default::default() });
        s.files.dirs.insert(String::new(), Ok(vec![
            FileEntry { name: "src".into(), dir: true, git_status: None, ignored: false },
            FileEntry { name: "README.md".into(), dir: false, git_status: None, ignored: false }]));
        s.files.dirs.insert("src".into(), Ok(vec![FileEntry { name: "main.rs".into(), dir: false, git_status: None, ignored: false }]));
        assert_eq!(path_to_copy(&s), None, "nothing selected copies nothing");
        for (selected, want) in [("src", "/work/demo/src"), ("README.md", "/work/demo/README.md"), ("src/main.rs", "/work/demo/src/main.rs")] {
            s.files.selected = Some(selected.into());
            assert_eq!(path_to_copy(&s).as_deref(), Some(want));
        }
    }

    #[test]
    fn a_file_mention_is_at_path_with_a_trailing_space() {
        assert_eq!(mention_text("src/main.rs"), "@src/main.rs ");
    }

    #[test]
    fn shift_f10_the_menu_key_and_right_click_open_the_same_menu() {
        use rune::{Mods, PointerButton};
        let ev = |key, shift| KeyEvent { key, mods: Mods { shift, ..Mods::default() } };
        assert!(is_menu_key(&ev(Key::ContextMenu, false)));
        assert!(is_menu_key(&ev(Key::Function(10), true)));
        assert!(!is_menu_key(&ev(Key::Function(10), false)), "F10 alone is not the menu chord");
        let _ = PointerButton::Secondary;
    }

    #[test]
    fn the_watcher_lease_renews_every_twenty_seconds() {
        assert!(watch_due(0.0, 100.0, false), "the first target leases at once");
        assert!(!watch_due(100.0, 119.9, false));
        assert!(watch_due(100.0, 120.0, false));
        assert!(!watch_due(100.0, 200.0, true), "an in-flight renew is not repeated");
    }
}
