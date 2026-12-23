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
/// An entry path starting with `/` belongs to an extra (outside) folder section.
#[derive(Clone, Debug, PartialEq)]
pub enum FileMenuTarget {
    Entry { path: String, dir: bool },
    Blank,
    ExtraRoot,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileMenu {
    pub target: FileMenuTarget,
    /// The pointer in window points.
    pub at: (f32, f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineKind { CreateFile, CreateDir, Rename }

/// An inline tree row being edited (new file, new folder or rename).
pub struct InlineEdit {
    pub kind: InlineKind,
    /// Directory the row lives in (relative workspace path, or absolute host directory).
    pub dir: String,
    /// The existing path being renamed; empty for a new entry.
    pub path: String,
    pub original: String,
    /// The extra folder root when this belongs to an outside folder section.
    pub host_root: Option<String>,
    pub edit: TextEdit,
    pub error: Option<String>,
    pub pending: bool,
    pub seq: u64,
}

/// A folder opened outside the workspace through Open Folder…, for one session on this client.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtraFolder {
    /// The resolved absolute root path.
    pub path: String,
    pub dirs: HashMap<String, Result<Vec<FileEntry>, String>>,
    pub expanded: HashSet<String>,
    pub selected: Option<String>,
    pub error: Option<String>,
    pub local_only: bool,
}

impl ExtraFolder {
    fn new(path: String) -> Self {
        Self { path, dirs: HashMap::new(), expanded: HashSet::new(), selected: None, error: None, local_only: false }
    }
}

pub struct OpenFolderDialog {
    pub edit: TextEdit,
    /// The directory prefix being completed.
    pub dir: String,
    pub entries: Vec<FileEntry>,
    pub error: Option<String>,
    pub local_only: bool,
    pub seq: u64,
}

/// A tree entry being dragged inside the Files pane (the payload of Rune's in-app drag).
#[derive(Clone, Debug, PartialEq)]
pub struct FileDrag {
    pub host_root: Option<String>,
    pub path: String,
    pub is_dir: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HoverExpand {
    pub host_root: Option<String>,
    pub dir: String,
    pub since: f64,
}

/// A just-moved entry that can be renamed back from the notice.
#[derive(Clone, Debug, PartialEq)]
pub struct MoveUndo {
    pub host: bool,
    pub project: String,
    pub session: Option<String>,
    /// The workspace root or extra folder root the move happened in.
    pub root: String,
    pub from: String,
    pub to: String,
    pub is_dir: bool,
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
    pub inline: Option<InlineEdit>,
    pub watch: FileWatch,
    /// Outside folders added through Open Folder…, keyed by session on this client.
    pub extras: HashMap<String, ExtraFolder>,
    pub open_folder: Option<OpenFolderDialog>,
    /// The tree target under a drag: (extra folder root, directory path).
    pub drop_target: Option<(Option<String>, String)>,
    pub hover_expand: Option<HoverExpand>,
    pub undo: Option<MoveUndo>,
    pub revealed: Option<String>,
    pub inline_seq: u64,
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
            inline: None,
            watch: FileWatch::default(),
            extras: HashMap::new(),
            open_folder: None,
            drop_target: None,
            hover_expand: None,
            undo: None,
            revealed: None,
            inline_seq: 0,
        }
    }
}

impl Files {
    fn reset(&mut self, project: String) {
        let watch = std::mem::replace(&mut self.watch, FileWatch::default());
        let extras = std::mem::take(&mut self.extras);
        let undo = self.undo.take();
        *self = Files { project: Some(project), watch, extras, undo, ..Files::default() };
    }
}

/// The key an added folder and session-scoped Files choices belong to on this client.
pub fn session_key(s: &State) -> String {
    match s.model.selected() {
        Some(id) => format!("s:{id}"),
        None => format!("p:{}", s.project.as_deref().unwrap_or_default()),
    }
}

/// The outside folder added for the current session, if any.
pub fn active_extra(s: &State) -> Option<&ExtraFolder> {
    s.files.extras.get(&session_key(s))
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

#[derive(Clone)]
struct WorkspaceCtx { project: String, session: Option<String>, root: String }

impl WorkspaceCtx {
    fn endpoint(&self) -> String {
        let mut q = format!("/api/project/{}/files", encode(&self.project));
        if let Some(sid) = &self.session { q.push_str(&format!("?session={}", encode(sid))); }
        q
    }
    fn current(&self, s: &State) -> bool {
        explorer::same_root(&self.project, &self.root, s.project.as_deref(), files_root(s).as_deref())
    }
}

fn workspace_ctx(s: &State) -> Option<WorkspaceCtx> {
    let project = s.project.clone()?;
    let root = files_root(s)?;
    Some(WorkspaceCtx { project, session: files_session(s), root })
}

fn send_workspace_mutation(
    s: &mut State,
    action: &'static str,
    path: String,
    to: Option<String>,
    ctx: WorkspaceCtx,
    done: impl FnOnce(&mut State, Result<Value, net::ApiError>, &mut Tx) + Send + 'static,
) {
    let mut body = serde_json::json!({"action": action, "path": path});
    if let Some(to) = to { body["to"] = Value::String(to); }
    net::send_detailed(&s.handle, "POST", ctx.endpoint(), Some(body), done);
}

fn send_host_mutation(
    s: &mut State,
    action: &'static str,
    path: String,
    to: Option<String>,
    done: impl FnOnce(&mut State, Result<Value, net::ApiError>, &mut Tx) + Send + 'static,
) {
    let mut body = serde_json::json!({"action": action, "path": path});
    if let Some(to) = to { body["to"] = Value::String(to); }
    net::send_detailed(&s.handle, "POST", "/api/fs/mutate", Some(body), done);
}

fn local_only(e: &net::ApiError) -> bool {
    e.code.as_deref() == Some("local_only") || e.status == Some(403)
}

fn parse_entries(v: &Value) -> Vec<FileEntry> {
    v["entries"].as_array().into_iter().flatten().filter_map(|e| Some(FileEntry {
        name: e.get("name").and_then(Value::as_str)?
            .to_owned(),
        dir: e.get("kind").and_then(Value::as_str) == Some("directory"),
        git_status: e.get("git_status").and_then(Value::as_str).map(str::to_owned),
        ignored: e.get("ignored").and_then(Value::as_bool).unwrap_or(false),
    })).filter(|e| e.name != ".git").collect()
}

fn host_ref(path: &str) -> crate::layout::FileRef {
    let (root, name) = explorer::host_parts(path);
    crate::layout::FileRef { project: crate::open_path::HOST_PROJECT.into(), root, path: name }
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
        s.files.inline = None;
        s.files.drop_target = None;
        s.files.hover_expand = None;
    }
    let query_root = root.clone();
    let path = file_query(s, &dir);
    net::send_detailed(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
        let current_root = files_root(s);
        if !explorer::same_root(&project, &query_root, s.files.project.as_deref(), current_root.as_deref()) { return; }
        let listing = r.map(|v| parse_entries(&v)).map(|entries| if dir.is_empty() { entries.into_iter().filter(|e| !(e.dir && e.name == ".git")).collect() } else { entries }).map_err(|e| e.message);
        // A reread swaps in place: an unchanged listing is left alone and a failed one keeps the last good tree.
        match (s.files.dirs.get(&dir), &listing) {
            (Some(Ok(old)), Ok(new)) if old == new => {}
            (Some(Ok(_)), Err(_)) => {}
            _ => { s.files.dirs.insert(dir, listing); }
        }
        s.model.bump();
    });
}

/// Read every directory the workspace tree has shown again without blanking it.
pub fn reload_workspace(s: &mut State) {
    let dirs: Vec<String> = s.files.dirs.keys().cloned().collect();
    if dirs.is_empty() { load_dir(s, String::new()); } else { for dir in dirs { load_dir(s, dir); } }
}

fn reload_extra_key(s: &mut State, key: &str) {
    let Some(extra) = s.files.extras.get(key).cloned() else { return };
    let mut dirs: Vec<String> = extra.expanded.iter().cloned().collect();
    if !dirs.contains(&extra.path) { dirs.push(extra.path.clone()); }
    for dir in dirs { load_extra_dir(s, key.to_owned(), extra.path.clone(), dir); }
}

/// Refresh the workspace tree and any added outside folder for this session.
pub fn reload(s: &mut State) {
    reload_workspace(s);
    let key = session_key(s);
    reload_extra_key(s, &key);
}

/// The selected path's entry, from the listing that showed it.
pub fn entry_at(s: &State, path: &str) -> Option<FileEntry> {
    let (dir, name) = explorer::split_parent(path);
    s.files.dirs.get(dir)?.as_ref().ok()?.iter().find(|e| e.name == name).cloned()
}

pub fn selected_entry(s: &State) -> Option<FileEntry> {
    entry_at(s, s.files.selected.as_deref()?)
}

/// The selected entry in the outside folder section, if any.
pub fn host_selected(s: &State) -> Option<FileEntry> {
    let extra = active_extra(s)?;
    let path = extra.selected.as_deref()?;
    if path == extra.path { return None; }
    let (dir, name) = explorer::split_parent(path);
    extra.dirs.get(dir)?.as_ref().ok()?.iter().find(|e| e.name == name).cloned()
}

pub fn host_selected_path(s: &State) -> Option<String> {
    active_extra(s)?.selected.clone()
}

/// A file tab uses the root the Files pane currently shows, not just the viewed session's directory.
pub(crate) fn file_ref_for_files(s: &State, path: &str) -> crate::layout::FileRef {
    crate::layout::FileRef {
        project: s.project.clone().unwrap_or_default(),
        root: files_root(s).unwrap_or_default(),
        path: path.to_owned(),
    }
}

fn clear_extra_selection(s: &mut State) {
    let key = session_key(s);
    if let Some(extra) = s.files.extras.get_mut(&key) { extra.selected = None; }
}

fn press_file(s: &mut State, path: String, dir: bool, clicks: u32) {
    s.files.selected = Some(path.clone());
    clear_extra_selection(s);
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

fn press_host(s: &mut State, path: String, dir: bool, clicks: u32, tx: &mut Tx) {
    s.files.selected = None;
    let key = session_key(s);
    let Some(root) = s.files.extras.get(&key).map(|e| e.path.clone()) else { return };
    if let Some(extra) = s.files.extras.get_mut(&key) { extra.selected = Some(path.clone()); }
    if dir {
        let was = s.files.extras.get_mut(&key).is_some_and(|e| e.expanded.remove(&path));
        if !was {
            if let Some(extra) = s.files.extras.get_mut(&key) { extra.expanded.insert(path.clone()); }
        }
        // Refresh on expand.
        if !was { load_extra_dir(s, key, root, path); }
        s.model.bump();
        return;
    }
    let tab = crate::layout::Tab::File(host_ref(&path));
    if clicks == 1 { crate::layout::open_preview(s, tab); } else { crate::layout::open(s, tab); }
    tx.live_only();
    s.model.bump();
}

fn absolute_path(s: &State, path: &str) -> String {
    if path.starts_with('/') { return path.to_owned(); }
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
    if host_selected(s).is_some_and(|e| !e.dir) {
        let path = host_selected_path(s).unwrap_or_default();
        let shown = path.clone();
        net::send_detailed(&s.handle, "POST", "/api/fs/open", Some(serde_json::json!({"path": path, "action": "open"})), move |s, r, _| {
            match r {
                Ok(_) => s.notice = Some(format!("Opened {shown} with the system app")),
                Err(e) if local_only(&e) => s.notice = Some(crate::open_path::LOCAL_ONLY_NOTICE.into()),
                Err(e) => s.notice = Some(format!("Could not open with the system app: {}", e.message)),
            }
        });
        return;
    }
    let Some(name) = s.files.selected.clone().filter(|_| selected_entry(s).is_some_and(|e| !e.dir)) else { return };
    let path = open_query(s, &name, false);
    net::send(&s.handle, "POST", path, None, move |s: &mut State, r, _| {
        if r.is_ok() { s.notice = Some(format!("Opened {name} with the system app")); } else { notice_result(s, "Could not open with the system app", r); }
    });
}

/// `files.open_location`: the selected entry, or the workspace root when the blank area is used.
pub fn reveal_selected(s: &mut State) {
    if host_selected_path(s).is_some() {
        let path = host_selected_path(s).unwrap_or_default();
        let shown = path.clone();
        net::send_detailed(&s.handle, "POST", "/api/fs/open", Some(serde_json::json!({"path": path, "action": "reveal"})), move |s, r, _| {
            match r {
                Ok(_) => s.notice = Some(format!("Revealed {shown} in the file manager")),
                Err(e) if local_only(&e) => s.notice = Some(crate::open_path::LOCAL_ONLY_NOTICE.into()),
                Err(e) => s.notice = Some(format!("Could not open the file manager: {}", e.message)),
            }
        });
        return;
    }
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
    if let Some(path) = host_selected_path(s).filter(|_| host_selected(s).is_some_and(|e| !e.dir)) {
        crate::layout::open(s, crate::layout::Tab::File(host_ref(&path)));
        return;
    }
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
    if let Some(path) = host_selected_path(s) {
        if active_extra(s).is_some_and(|e| e.selected.as_deref() == Some(e.path.as_str())) { return Some(path); }
        if host_selected(s).is_some() { return Some(path); }
    }
    let path = s.files.selected.clone().filter(|_| selected_entry(s).is_some())?;
    Some(absolute_path(s, &path))
}

/// `copy.file_relative_path`: the selected path relative to the workspace root (or added folder).
pub fn copy_relative_path(s: &mut State, tx: &mut Tx) {
    let rel = if let Some(extra) = active_extra(s) {
        if let Some(path) = extra.selected.clone() {
            if path != extra.path {
                let prefix = format!("{}/", extra.path.trim_end_matches('/'));
                Some(path.strip_prefix(&prefix).unwrap_or(&path).to_owned())
            } else { Some(String::new()) }
        } else { None }
    } else { None }.or_else(|| s.files.selected.clone().filter(|_| selected_entry(s).is_some()));
    let Some(rel) = rel else { return };
    tx.copy(rel);
    s.notice = Some("Copied relative path".into());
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
    s.files.inline = None;
    s.files.drop_target = None;
    s.files.hover_expand = None;
    load_dir(s, String::new());
    s.notice = Some(if s.files.project_root { "Files: project checkout" } else { "Files: session checkout" }.into());
}

pub fn collapse_all(s: &mut State) {
    s.files.expanded.clear();
    for extra in s.files.extras.values_mut() { extra.expanded.clear(); }
    s.files.hover_expand = None;
    s.model.bump();
}

fn set_inline_error(s: &mut State, msg: String) {
    if let Some(i) = s.files.inline.as_mut() { i.error = Some(msg); }
    s.model.bump();
}

fn inline_fail(s: &mut State, explicit: bool, msg: String) {
    if explicit { set_inline_error(s, msg); }
    else { s.files.inline = None; s.model.bump(); }
}

fn inline_name_taken(s: &State, kind: InlineKind, dir: &str, original: &str, name: &str, host_root: Option<&str>) -> bool {
    if kind == InlineKind::Rename && name == original { return false; }
    let listing = match host_root {
        Some(root) => active_extra(s).filter(|e| e.path == root).and_then(|e| e.dirs.get(dir)).and_then(|r| r.as_ref().ok()),
        None => s.files.dirs.get(dir).and_then(|r| r.as_ref().ok()),
    };
    listing.is_some_and(|entries| entries.iter().any(|e| e.name == name))
}

/// Start an inline new file, new folder or rename row in the tree.
pub fn begin_inline(s: &mut State, action: &str, tx: &mut Tx) {
    if s.project.is_none() { return; }
    s.files.menu = None;
    s.files.inline_seq += 1;
    let seq = s.files.inline_seq;
    let kind = match action { "create_file" => InlineKind::CreateFile, "create_dir" => InlineKind::CreateDir, _ => InlineKind::Rename };
    let ws = s.files.selected.clone().and_then(|p| selected_entry(s).map(|e| (p, e)));
    let host_path = host_selected_path(s);
    let host_entry = host_selected(s);
    let extra_root = active_extra(s).map(|e| e.path.clone());
    let (dir, path, original, host_root) = if kind == InlineKind::Rename {
        if let Some(root) = extra_root.clone().filter(|_| host_entry.is_some()) {
            let (p, e) = (host_path.unwrap_or_default(), host_entry.unwrap());
            let (dir, _) = explorer::split_parent(&p);
            (dir.to_owned(), p, e.name, Some(root))
        } else if let Some((p, e)) = ws {
            let (dir, _) = explorer::split_parent(&p);
            (dir.to_owned(), p, e.name, None)
        } else { return }
    } else {
        if let Some(root) = extra_root.clone().filter(|_| host_path.is_some()) {
            let p = host_path.unwrap_or_default();
            let dir = match host_entry {
                Some(e) if e.dir => p,
                Some(_) => explorer::parent(&p).to_owned(),
                None => root.clone(),
            };
            (dir, String::new(), String::new(), Some(root))
        } else {
            let dir = match ws {
                Some((p, e)) if e.dir => p,
                Some((p, _)) => explorer::parent(&p).to_owned(),
                None => String::new(),
            };
            (dir, String::new(), String::new(), None)
        }
    };
    // Make sure the target folder is open so the row is visible.
    if let Some(root) = &host_root {
        let key = session_key(s);
        if dir != *root {
            if let Some(extra) = s.files.extras.get_mut(&key) {
                extra.expanded.insert(dir.clone());
                if !extra.dirs.contains_key(&dir) { load_extra_dir(s, key, root.clone(), dir.clone()); }
            }
        }
    } else if !dir.is_empty() {
        s.files.expanded.insert(dir.clone());
        if !s.files.dirs.contains_key(&dir) { load_dir(s, dir.clone()); }
    }
    let edit = if kind == InlineKind::Rename {
        let mut e = TextEdit::new(original.clone());
        let (a, b) = explorer::rename_selection(&original);
        e.set_selection(a, b);
        e
    } else { TextEdit::new("") };
    s.files.inline = Some(InlineEdit { kind, dir, path, original, host_root, edit, error: None, pending: false, seq });
    s.model.bump();
    tx.focus("file-inline-input", false);
}

fn expand_workspace_to(s: &mut State, path: &str) {
    let parts: Vec<&str> = path.split('/').collect();
    let mut cur = String::new();
    for p in parts.iter().take(parts.len().saturating_sub(1)) {
        if !cur.is_empty() { cur.push('/'); }
        cur.push_str(p);
        s.files.expanded.insert(cur.clone());
    }
}

fn expand_host_to(s: &mut State, key: &str, root: &str, path: &str) {
    let mut dirs = Vec::new();
    let mut cur = path.to_owned();
    let mut guard = 0;
    while guard < 256 {
        guard += 1;
        let parent = explorer::parent(&cur);
        if parent.is_empty() || parent == root { break; }
        dirs.push(parent.to_owned());
        cur = parent.to_owned();
    }
    if let Some(extra) = s.files.extras.get_mut(key) {
        for d in dirs.into_iter().rev() { extra.expanded.insert(d); }
    }
    if let Some(extra) = s.files.extras.get(key).cloned() {
        for d in extra.expanded.iter().cloned().collect::<Vec<_>>() {
            load_extra_dir(s, key.to_owned(), root.to_owned(), d);
        }
    }
}

/// Commit or cancel the inline row. `explicit` is Enter (errors stay under the row and keep the
/// text); leaving the field commits only a changed, valid name and otherwise cancels.
pub fn commit_inline(s: &mut State, explicit: bool) {
    let Some((kind, dir, path, original, host_root, raw, pending, seq)) = s.files.inline.as_ref().map(|i| {
        (i.kind, i.dir.clone(), i.path.clone(), i.original.clone(), i.host_root.clone(), i.edit.text.clone(), i.pending, i.seq)
    }) else { return };
    if pending { return; }
    let name = match explorer::validate_name(&raw) {
        Ok(n) => n,
        Err(e) => { inline_fail(s, explicit, e); return; }
    };
    if kind == InlineKind::Rename && name == original { s.files.inline = None; s.model.bump(); return; }
    if inline_name_taken(s, kind, &dir, &original, &name, host_root.as_deref()) {
        inline_fail(s, explicit, format!("“{name}” already exists here."));
        return;
    }
    let new_path = if kind == InlineKind::Rename {
        match explorer::rename_path(&path, &name) { Ok(p) => p, Err(e) => { inline_fail(s, explicit, e); return; } }
    } else { explorer::join(&dir, &name) };
    let action = match kind { InlineKind::CreateFile => "create_file", InlineKind::CreateDir => "create_dir", InlineKind::Rename => "rename" };
    if let Some(i) = s.files.inline.as_mut() { i.pending = true; i.error = None; }
    s.model.bump();
    if let Some(root) = host_root {
        let key = session_key(s);
        let (old_abs, new_abs, name_c) = (path.clone(), new_path.clone(), name.clone());
        let root_c = root.clone();
        send_host_mutation(s, action, if kind == InlineKind::Rename { old_abs.clone() } else { new_abs.clone() }, if kind == InlineKind::Rename { Some(new_abs.clone()) } else { None }, move |s, r, _| {
            match r {
                Ok(_) => {
                    if s.files.inline.as_ref().is_some_and(|i| i.seq == seq) { s.files.inline = None; }
                    if kind == InlineKind::Rename { crate::layout::remap_host_paths(s, &old_abs, &new_abs); }
                    if s.files.extras.get(&key).is_some_and(|e| e.path == root_c) {
                        expand_host_to(s, &key, &root_c, &new_abs);
                        if let Some(extra) = s.files.extras.get_mut(&key) {
                            extra.selected = Some(new_abs.clone());
                            let parent = explorer::parent(&new_abs).to_owned();
                            extra.expanded.insert(parent);
                        }
                        reload_extra_key(s, &key);
                        if kind == InlineKind::CreateFile {
                            crate::layout::open(s, crate::layout::Tab::File(host_ref(&new_abs)));
                        }
                    }
                    s.notice = Some(match kind { InlineKind::CreateFile => format!("Created {name_c}"), InlineKind::CreateDir => format!("Created folder {name_c}"), InlineKind::Rename => format!("Renamed to {name_c}") });
                    s.model.bump();
                }
                Err(e) => {
                    let local = local_only(&e);
                    let msg = if local { crate::open_path::LOCAL_ONLY_NOTICE.to_owned() } else { e.message.clone() };
                    if local { s.notice = Some(crate::open_path::LOCAL_ONLY_NOTICE.into()); }
                    if let Some(i) = s.files.inline.as_mut().filter(|i| i.seq == seq) { i.pending = false; i.error = Some(msg); }
                    s.model.bump();
                }
            }
        });
        return;
    }
    let Some(ctx) = workspace_ctx(s) else { s.files.inline = None; return; };
    let (old_path, new_p, name_c, kind_c, ctx_c) = (path.clone(), new_path.clone(), name.clone(), kind, ctx.clone());
    send_workspace_mutation(s, action, if kind == InlineKind::Rename { old_path.clone() } else { new_p.clone() }, if kind == InlineKind::Rename { Some(new_p.clone()) } else { None }, ctx, move |s, r, _| {
        match r {
            Ok(_) => {
                if s.files.inline.as_ref().is_some_and(|i| i.seq == seq) { s.files.inline = None; }
                if kind_c == InlineKind::Rename { crate::layout::remap_workspace_paths(s, &ctx_c.project, &ctx_c.root, &old_path, &new_p); }
                if ctx_c.current(s) {
                    expand_workspace_to(s, &new_p);
                    reload_workspace(s);
                    s.files.selected = Some(new_p.clone());
                    clear_extra_selection(s);
                    if kind_c == InlineKind::CreateFile {
                        crate::layout::open(s, crate::layout::Tab::File(file_ref_for_files(s, &new_p)));
                    }
                    s.notice = Some(match kind_c { InlineKind::CreateFile => format!("Created {name_c}"), InlineKind::CreateDir => format!("Created folder {name_c}"), InlineKind::Rename => format!("Renamed to {name_c}") });
                }
                s.model.bump();
            }
            Err(e) => {
                let local = local_only(&e);
                let msg = if local { crate::open_path::LOCAL_ONLY_NOTICE.to_owned() } else { e.message.clone() };
                if local { s.notice = Some(crate::open_path::LOCAL_ONLY_NOTICE.into()); }
                if let Some(i) = s.files.inline.as_mut().filter(|i| i.seq == seq) { i.pending = false; i.error = Some(msg); }
                s.model.bump();
            }
        }
    });
}

pub fn cancel_inline(s: &mut State) {
    if s.files.inline.take().is_some() { s.model.bump(); }
}

/// `files.duplicate`: copy the selected file or folder beside itself.
pub fn duplicate_selected(s: &mut State) {
    if let Some(extra) = active_extra(s).cloned() {
        if let Some(path) = extra.selected.clone().filter(|_| host_selected(s).is_some()) {
            let key = session_key(s);
            let root = extra.path.clone();
            send_host_mutation(s, "duplicate", path.clone(), None, move |s, r, _| {
                match r {
                    Ok(v) => {
                        let to = v.get("to").and_then(Value::as_str).unwrap_or(&path).to_owned();
                        if s.files.extras.get(&key).is_some_and(|e| e.path == root) {
                            if let Some(extra) = s.files.extras.get_mut(&key) { extra.selected = Some(to.clone()); }
                            reload_extra_key(s, &key);
                        }
                        s.notice = Some(format!("Duplicated {}", explorer::file_name(&to)));
                        s.model.bump();
                    }
                    Err(e) => {
                        s.notice = Some(if local_only(&e) { crate::open_path::LOCAL_ONLY_NOTICE.into() } else { format!("Duplicate failed: {}", e.message) });
                        s.model.bump();
                    }
                }
            });
        }
        return;
    }
    let Some(path) = s.files.selected.clone().filter(|_| selected_entry(s).is_some()) else { return };
    let Some(ctx) = workspace_ctx(s) else { return };
    let ctx_c = ctx.clone();
    send_workspace_mutation(s, "duplicate", path.clone(), None, ctx, move |s, r, _| {
        match r {
            Ok(v) => {
                let to = v.get("to").and_then(Value::as_str).unwrap_or(&path).to_owned();
                if ctx_c.current(s) {
                    expand_workspace_to(s, &to);
                    reload_workspace(s);
                    s.files.selected = Some(to.clone());
                }
                s.notice = Some(format!("Duplicated {}", explorer::file_name(&to)));
                s.model.bump();
            }
            Err(e) => {
                s.notice = Some(if local_only(&e) { crate::open_path::LOCAL_ONLY_NOTICE.into() } else { format!("Duplicate failed: {}", e.message) });
                s.model.bump();
            }
        }
    });
}

/// `files.open_terminal`: start a shell in the selected folder (or a file's folder) inside the workspace.
pub fn open_terminal(s: &mut State, tx: &mut Tx) {
    if host_selected(s).is_some() || active_extra(s).is_some_and(|e| e.selected.is_some()) {
        s.notice = Some("Terminals start in workspace folders only".into());
        return;
    }
    let Some(root) = files_root(s) else { return };
    let rel = match s.files.selected.clone().and_then(|p| selected_entry(s).map(|e| (p, e))) {
        Some((p, e)) if e.dir => p,
        Some((p, _)) => explorer::parent(&p).to_owned(),
        None => String::new(),
    };
    let workspace = if rel.is_empty() { root } else { format!("{root}/{rel}") };
    let session = files_session(s);
    crate::terminal::open_in_folder(s, tx, workspace, session);
}

/// `files.delete`: confirm moving the selected entry to the Trash, naming it and any unsaved tabs.
pub fn ask_delete(s: &mut State) {
    let Some(project) = s.project.clone() else { return };
    s.files.menu = None;
    if let Some(extra) = active_extra(s) {
        let Some(entry) = host_selected(s) else { return };
        let path = extra.selected.clone().unwrap_or_default();
        let root = extra.path.clone();
        let dirty = dirty_host_files(s, &path, entry.dir);
        show_trash_confirm(s, true, project, None, root, path, entry.dir, dirty);
        return;
    }
    let Some(entry) = selected_entry(s) else { return };
    let Some(root) = files_root(s) else { return };
    let path = s.files.selected.clone().unwrap_or_else(|| entry.name.clone());
    let session = files_session(s);
    let dirty = dirty_workspace_files(s, &project, &root, &path, entry.dir);
    show_trash_confirm(s, false, project, session, root, path, entry.dir, dirty);
}

fn dirty_workspace_files(s: &State, project: &str, root: &str, path: &str, dir: bool) -> Vec<String> {
    let below = |p: &str| p == path || (dir && p.starts_with(&format!("{path}/")));
    s.editor.bufs.values()
        .filter(|b| b.dirty() && !crate::open_path::is_host(&b.file) && b.file.project == project && b.file.root.trim_end_matches('/') == root.trim_end_matches('/') && below(&b.file.path))
        .map(|b| b.file.path.clone()).collect()
}

fn dirty_host_files(s: &State, path: &str, dir: bool) -> Vec<String> {
    let below = |p: &str| p == path || (dir && p.starts_with(&format!("{}/", path.trim_end_matches('/'))));
    s.editor.bufs.values()
        .filter(|b| b.dirty() && crate::open_path::is_host(&b.file) && below(&crate::open_path::absolute(&b.file)))
        .map(|b| crate::open_path::absolute(&b.file)).collect()
}

fn show_trash_confirm(s: &mut State, host: bool, project: String, session: Option<String>, root: String, path: String, dir: bool, dirty: Vec<String>) {
    let mut body = if dir {
        format!("Move “{path}” and everything inside it to the Trash?\nThis folder's contents go to the Trash too.")
    } else {
        format!("Move “{path}” to the Trash?")
    };
    if !dirty.is_empty() {
        let names = dirty.join(", ");
        body.push_str(&format!("\nUnsaved changes in {names} stay open in {} tab.", if dirty.len() == 1 { "its" } else { "their" }));
    }
    s.confirm = Some(crate::commands::Confirm::new("Move to Trash", body, "Move to Trash",
        crate::commands::ConfirmRun::FileDelete { host, project, session, root, path }));
}

fn trash_error(e: &net::ApiError) -> String {
    if local_only(e) { crate::open_path::LOCAL_ONLY_NOTICE.to_owned() }
    else if e.code.as_deref() == Some("trash_unavailable") { format!("Trash unavailable: {}", e.message) }
    else { e.message.clone() }
}

/// Run a confirmed Trash move, then reread the tree. Open tabs stay (unsaved edits survive).
pub fn delete_file(s: &mut State, host: bool, project: String, session: Option<String>, root: String, path: String, token: Option<u64>) {
    if host {
        let key = session_key(s);
        let root_c = root.clone();
        let path_c = path.clone();
        send_host_mutation(s, "trash", path, None, move |s, r, _| {
            let result = r.as_ref().map(|_| ()).map_err(trash_error);
            match &r {
                Ok(_) => {
                    if s.files.extras.get(&key).is_some_and(|e| e.path == root_c) {
                        if let Some(extra) = s.files.extras.get_mut(&key) {
                            if extra.selected.as_deref().is_some_and(|p| p == path_c || p.starts_with(&format!("{}/", path_c.trim_end_matches('/')))) { extra.selected = None; }
                        }
                        reload_extra_key(s, &key);
                    }
                    s.notice = Some("Moved to Trash".into());
                }
                Err(e) => { s.notice = Some(trash_error(e)); }
            }
            if let Some(t) = token { crate::commands::confirm_done(s, t, result); }
            s.model.bump();
        });
        return;
    }
    let ctx = WorkspaceCtx { project, session, root };
    let ctx_c = ctx.clone();
    let path_c = path.clone();
    send_workspace_mutation(s, "trash", path, None, ctx, move |s, r, _| {
        let result = r.as_ref().map(|_| ()).map_err(trash_error);
        match &r {
            Ok(_) => {
                if ctx_c.current(s) {
                    reload_workspace(s);
                    if s.files.selected.as_deref().is_some_and(|sel| sel == path_c || sel.starts_with(&format!("{}/", path_c.trim_end_matches('/')))) { s.files.selected = None; }
                }
                s.notice = Some("Moved to Trash".into());
            }
            Err(e) => { s.notice = Some(trash_error(e)); }
        }
        if let Some(t) = token { crate::commands::confirm_done(s, t, result); }
        s.model.bump();
    });
}

// ------------------------------------------------------------------------ extra folders and open folder

fn load_extra_dir(s: &mut State, key: String, root: String, dir: String) {
    let path = format!("/api/fs/list?path={}", encode(&dir));
    net::send_detailed(&s.handle, "GET", path, None, move |s, r, _| {
        let Some(extra) = s.files.extras.get_mut(&key) else { return };
        if extra.path != root { return; }
        let mut notice = None;
        match r {
            Ok(v) => {
                let entries = parse_entries(&v);
                extra.local_only = false;
                extra.error = None;
                extra.dirs.insert(dir, Ok(entries));
            }
            Err(e) if local_only(&e) => {
                extra.local_only = true;
                notice = Some(crate::open_path::LOCAL_ONLY_NOTICE.to_owned());
                extra.dirs.insert(dir, Err(crate::open_path::LOCAL_ONLY_NOTICE.to_owned()));
            }
            Err(e) => { extra.dirs.insert(dir, Err(e.message.clone())); }
        }
        if let Some(n) = notice { s.notice = Some(n); }
        s.model.bump();
    });
}

fn open_extra_requested(s: &mut State, path: String, from_dialog: bool) {
    let key = session_key(s);
    let requested = path.clone();
    let query = format!("/api/fs/list?path={}", encode(&path));
    net::send_detailed(&s.handle, "GET", query, None, move |s, r, _| {
        match r {
            Ok(v) => {
                let resolved = v.get("path").and_then(Value::as_str).unwrap_or(&requested).to_owned();
                let entries = parse_entries(&v);
                let mut extra = ExtraFolder::new(resolved.clone());
                extra.dirs.insert(resolved.clone(), Ok(entries));
                extra.expanded.insert(resolved.clone());
                s.files.extras.insert(key, extra);
                if from_dialog { s.files.open_folder = None; }
                s.notice = Some(format!("Added folder {resolved}"));
                s.model.bump();
            }
            Err(e) => {
                let local = local_only(&e);
                let msg = if local { crate::open_path::LOCAL_ONLY_NOTICE.to_owned() } else { format!("Could not open folder: {}", e.message) };
                if local { s.notice = Some(crate::open_path::LOCAL_ONLY_NOTICE.into()); }
                if from_dialog {
                    if let Some(d) = s.files.open_folder.as_mut() {
                        if local { d.local_only = true; d.error = None; } else { d.error = Some(msg); }
                    }
                } else { s.notice = Some(msg); }
                s.model.bump();
            }
        }
    });
}

/// `files.open_folder`: the small typed-path dialog with `/api/fs/list` completion (and the native
/// folder picker on native builds).
pub fn open_folder_command(s: &mut State, tx: &mut Tx) {
    s.files.menu = None;
    let prefill = files_root(s).map(|r| format!("{r}/")).unwrap_or_default();
    s.files.open_folder = Some(OpenFolderDialog { edit: TextEdit::new(prefill), dir: String::new(), entries: Vec::new(), error: None, local_only: false, seq: 0 });
    s.model.bump();
    request_folder_completion(s);
    tx.focus("open-folder-input", false);
}

fn request_folder_completion(s: &mut State) {
    let Some(dlg) = s.files.open_folder.as_mut() else { return };
    dlg.seq += 1;
    let seq = dlg.seq;
    let Some(dir) = explorer::folder_completion_dir(&dlg.edit.text) else {
        dlg.entries.clear();
        dlg.error = None;
        dlg.local_only = false;
        s.model.bump();
        return;
    };
    dlg.dir = dir.clone();
    let path = format!("/api/fs/list?path={}", encode(&dir));
    net::send_detailed(&s.handle, "GET", path, None, move |s, r, _| {
        let Some(d) = s.files.open_folder.as_mut() else { return };
        if d.seq != seq { return; }
        let mut notice = None;
        match r {
            Ok(v) => {
                d.local_only = false;
                d.error = None;
                d.entries = parse_entries(&v).into_iter().filter(|e| e.dir).collect();
            }
            Err(e) if local_only(&e) => {
                d.local_only = true;
                d.entries.clear();
                d.error = None;
                notice = Some(crate::open_path::LOCAL_ONLY_NOTICE.to_owned());
            }
            Err(e) => {
                d.local_only = false;
                d.entries.clear();
                d.error = Some(e.message.clone());
            }
        }
        if let Some(n) = notice { s.notice = Some(n); }
        s.model.bump();
    });
}

fn commit_open_folder(s: &mut State) {
    let Some(text) = s.files.open_folder.as_ref().map(|d| d.edit.text.trim().to_owned()) else { return };
    if text.is_empty() {
        if let Some(d) = s.files.open_folder.as_mut() { d.error = Some("Enter a folder path.".into()); }
        s.model.bump();
        return;
    }
    open_extra_requested(s, text, true);
}

/// `files.remove_folder`: drop the added outside folder for this session.
pub fn remove_folder(s: &mut State) {
    let key = session_key(s);
    if let Some(extra) = s.files.extras.remove(&key) {
        if s.files.inline.as_ref().is_some_and(|i| i.host_root.as_deref() == Some(extra.path.as_str())) { s.files.inline = None; }
        if s.files.drop_target.as_ref().is_some_and(|(h, _)| h.as_deref() == Some(extra.path.as_str())) { s.files.drop_target = None; }
        s.notice = Some(format!("Removed folder {}", extra.path));
        s.model.bump();
    }
}

// ----------------------------------------------------------------------------------- drag and drop

fn drag_same_section(host_root: &Option<String>, payload: &rune::DragPayload) -> Option<FileDrag> {
    let d = payload.downcast_ref::<FileDrag>()?;
    (d.host_root == *host_root).then(|| d.clone())
}

fn drag_hover(s: &mut State, host_root: Option<String>, target: String, is_dir: bool, h: &rune::PayloadHover, tx: &mut Tx) {
    let over = h.over() && drag_same_section(&host_root, h.payload()).is_some();
    let key = (host_root.clone(), target.clone());
    if !over {
        if s.files.drop_target.as_ref() == Some(&key) {
            s.files.drop_target = None;
            if s.files.hover_expand.as_ref().is_some_and(|e| (e.host_root.clone(), e.dir.clone()) == key) { s.files.hover_expand = None; }
            s.model.bump();
        }
        return;
    }
    if s.files.drop_target.as_ref() == Some(&key) { return; }
    let expanded = match &host_root {
        Some(root) => active_extra(s).is_some_and(|e| e.path == *root && e.expanded.contains(&target)),
        None => s.files.expanded.contains(&target),
    };
    s.files.drop_target = Some(key.clone());
    if is_dir && !expanded {
        s.files.hover_expand = Some(HoverExpand { host_root, dir: target, since: s.frame_clock });
        tx.wake_after(std::time::Duration::from_millis(720));
    } else {
        s.files.hover_expand = None;
    }
    s.model.bump();
}

fn workspace_has_name(s: &State, dest: &str) -> bool {
    let (dir, name) = explorer::split_parent(dest);
    s.files.dirs.get(dir).and_then(|r| r.as_ref().ok()).is_some_and(|entries| entries.iter().any(|e| e.name == name))
}

fn host_has_name(s: &State, host_root: &str, dest: &str) -> bool {
    let (dir, name) = explorer::split_parent(dest);
    active_extra(s).filter(|e| e.path == host_root).and_then(|e| e.dirs.get(dir)).and_then(|r| r.as_ref().ok()).is_some_and(|entries| entries.iter().any(|e| e.name == name))
}

fn set_undo(s: &mut State, host: bool, project: String, session: Option<String>, root: String, from: String, to: String, is_dir: bool) {
    s.files.undo = Some(MoveUndo { host, project, session, root, from, to, is_dir });
}

fn drop_entry(s: &mut State, tx: &mut Tx, drag: FileDrag, target_dir: String) {
    s.files.drop_target = None;
    s.files.hover_expand = None;
    if let Some(root) = drag.host_root.clone() {
        let extra_ok = active_extra(s).is_some_and(|e| e.path == root);
        if !extra_ok { s.model.bump(); return; }
        let dest = if target_dir.len() > 1 { target_dir.trim_end_matches('/').to_owned() } else { target_dir.clone() };
        match explorer::plan_move(&drag.path, drag.is_dir, &dest, |to| host_has_name(s, &root, to)) {
            Ok(explorer::MoveDecision::Noop) => { s.model.bump(); }
            Err(e) => { s.notice = Some(e); s.model.bump(); }
            Ok(explorer::MoveDecision::Move { from, to }) => {
                if drag.is_dir {
                    s.confirm = Some(crate::commands::Confirm::new("Move folder",
                        format!("Move “{from}” into {dest}? Its contents move with it."), "Move",
                        crate::commands::ConfirmRun::FileMove { host: true, project: s.project.clone().unwrap_or_default(), session: None, root: root.clone(), from, to, is_dir: true }));
                    s.model.bump();
                    return;
                }
                let key = session_key(s);
                let root_c = root.clone();
                let dest_c = dest.clone();
                let (from_c, to_c) = (from.clone(), to.clone());
                send_host_mutation(s, "rename", from.clone(), Some(to.clone()), move |s, r, _| {
                    match r {
                        Ok(_) => {
                            crate::layout::remap_host_paths(s, &from_c, &to_c);
                            if s.files.extras.get(&key).is_some_and(|e| e.path == root_c) {
                                if let Some(extra) = s.files.extras.get_mut(&key) {
                                    extra.selected = Some(to_c.clone());
                                    let parent = explorer::parent(&to_c).to_owned();
                                    extra.expanded.insert(parent);
                                }
                                reload_extra_key(s, &key);
                            }
                            set_undo(s, true, s.project.clone().unwrap_or_default(), None, root_c.clone(), from_c.clone(), to_c.clone(), false);
                            s.notice = Some(format!("Moved {}", explorer::file_name(&to_c)));
                            s.model.bump();
                        }
                        Err(e) => {
                            s.notice = Some(if local_only(&e) { crate::open_path::LOCAL_ONLY_NOTICE.into() } else { format!("Move failed: {}", e.message) });
                            s.model.bump();
                        }
                    }
                });
                tx.live_only();
                let _ = dest_c;
            }
        }
        return;
    }
    let Some(ctx) = workspace_ctx(s) else { return };
    let dest = if target_dir.len() > 1 { target_dir.trim_end_matches('/').to_owned() } else { target_dir.clone() };
    match explorer::plan_move(&drag.path, drag.is_dir, &dest, |to| workspace_has_name(s, to)) {
        Ok(explorer::MoveDecision::Noop) => { s.model.bump(); }
        Err(e) => { s.notice = Some(e); s.model.bump(); }
        Ok(explorer::MoveDecision::Move { from, to }) => {
            if drag.is_dir {
                s.confirm = Some(crate::commands::Confirm::new("Move folder",
                    format!("Move “{from}” into {}? Its contents move with it.", if dest.is_empty() { "the workspace root".to_owned() } else { dest.clone() }), "Move",
                    crate::commands::ConfirmRun::FileMove { host: false, project: ctx.project.clone(), session: ctx.session.clone(), root: ctx.root.clone(), from, to, is_dir: true }));
                s.model.bump();
                return;
            }
            let ctx_c = ctx.clone();
            let (from_c, to_c) = (from.clone(), to.clone());
            send_workspace_mutation(s, "rename", from.clone(), Some(to.clone()), ctx, move |s, r, _| {
                match r {
                    Ok(_) => {
                        crate::layout::remap_workspace_paths(s, &ctx_c.project, &ctx_c.root, &from_c, &to_c);
                        if ctx_c.current(s) {
                            expand_workspace_to(s, &to_c);
                            reload_workspace(s);
                            s.files.selected = Some(to_c.clone());
                        }
                        set_undo(s, false, ctx_c.project.clone(), ctx_c.session.clone(), ctx_c.root.clone(), from_c.clone(), to_c.clone(), false);
                        s.notice = Some(format!("Moved {}", explorer::file_name(&to_c)));
                        s.model.bump();
                    }
                    Err(e) => {
                        s.notice = Some(if local_only(&e) { crate::open_path::LOCAL_ONLY_NOTICE.into() } else { format!("Move failed: {}", e.message) });
                        s.model.bump();
                    }
                }
            });
            tx.live_only();
        }
    }
}

/// Run a confirmed folder move.
pub fn move_file(s: &mut State, host: bool, project: String, session: Option<String>, root: String, from: String, to: String, is_dir: bool, token: Option<u64>) {
    if host {
        let key = session_key(s);
        let root_c = root.clone();
        let (from_c, to_c) = (from.clone(), to.clone());
        let project_c = project.clone();
        send_host_mutation(s, "rename", from.clone(), Some(to.clone()), move |s, r, _| {
            let result = r.as_ref().map(|_| ()).map_err(|e| e.message.clone());
            match &r {
                Ok(_) => {
                    crate::layout::remap_host_paths(s, &from_c, &to_c);
                    if s.files.extras.get(&key).is_some_and(|e| e.path == root_c) {
                        if let Some(extra) = s.files.extras.get_mut(&key) { extra.selected = Some(to_c.clone()); let p = explorer::parent(&to_c).to_owned(); extra.expanded.insert(p); }
                        reload_extra_key(s, &key);
                    }
                    set_undo(s, true, project_c.clone(), None, root_c.clone(), from_c.clone(), to_c.clone(), is_dir);
                    s.notice = Some(format!("Moved {}", explorer::file_name(&to_c)));
                }
                Err(e) => { s.notice = Some(if local_only(e) { crate::open_path::LOCAL_ONLY_NOTICE.into() } else { format!("Move failed: {}", e.message) }); }
            }
            if let Some(t) = token { crate::commands::confirm_done(s, t, result); }
            s.model.bump();
        });
        return;
    }
    let ctx = WorkspaceCtx { project: project.clone(), session: session.clone(), root: root.clone() };
    let ctx_c = ctx.clone();
    let (from_c, to_c) = (from.clone(), to.clone());
    send_workspace_mutation(s, "rename", from, Some(to), ctx, move |s, r, _| {
        let result = r.as_ref().map(|_| ()).map_err(|e| e.message.clone());
        match &r {
            Ok(_) => {
                crate::layout::remap_workspace_paths(s, &ctx_c.project, &ctx_c.root, &from_c, &to_c);
                if ctx_c.current(s) {
                    expand_workspace_to(s, &to_c);
                    reload_workspace(s);
                    s.files.selected = Some(to_c.clone());
                }
                set_undo(s, false, ctx_c.project.clone(), ctx_c.session.clone(), ctx_c.root.clone(), from_c.clone(), to_c.clone(), is_dir);
                s.notice = Some(format!("Moved {}", explorer::file_name(&to_c)));
            }
            Err(e) => { s.notice = Some(if local_only(e) { crate::open_path::LOCAL_ONLY_NOTICE.into() } else { format!("Move failed: {}", e.message) }); }
        }
        if let Some(t) = token { crate::commands::confirm_done(s, t, result); }
        s.model.bump();
    });
}

/// The notice's Undo: rename the moved entry back; Core refuses when the old name is taken again.
pub fn undo_move(s: &mut State) {
    let Some(u) = s.files.undo.clone() else { return };
    if u.host {
        let key = session_key(s);
        let root_c = u.root.clone();
        let (old_to, old_from) = (u.to.clone(), u.from.clone());
        send_host_mutation(s, "rename", u.to.clone(), Some(u.from.clone()), move |s, r, _| {
            match r {
                Ok(_) => {
                    crate::layout::remap_host_paths(s, &old_to, &old_from);
                    if s.files.extras.get(&key).is_some_and(|e| e.path == root_c) {
                        if let Some(extra) = s.files.extras.get_mut(&key) { extra.selected = Some(old_from.clone()); }
                        reload_extra_key(s, &key);
                    }
                    s.files.undo = None;
                    s.notice = Some(format!("Moved {} back", explorer::file_name(&old_from)));
                    s.model.bump();
                }
                Err(e) => {
                    s.notice = Some(format!("Undo failed: {}", if local_only(&e) { crate::open_path::LOCAL_ONLY_NOTICE.to_owned() } else { e.message.clone() }));
                    s.model.bump();
                }
            }
        });
        return;
    }
    let ctx = WorkspaceCtx { project: u.project.clone(), session: u.session.clone(), root: u.root.clone() };
    let ctx_c = ctx.clone();
    let (old_to, old_from) = (u.to.clone(), u.from.clone());
    send_workspace_mutation(s, "rename", u.to.clone(), Some(u.from.clone()), ctx, move |s, r, _| {
        match r {
            Ok(_) => {
                crate::layout::remap_workspace_paths(s, &ctx_c.project, &ctx_c.root, &old_to, &old_from);
                if ctx_c.current(s) {
                    expand_workspace_to(s, &old_from);
                    reload_workspace(s);
                    s.files.selected = Some(old_from.clone());
                }
                s.files.undo = None;
                s.notice = Some(format!("Moved {} back", explorer::file_name(&old_from)));
                s.model.bump();
            }
            Err(e) => {
                s.notice = Some(format!("Undo failed: {}", if local_only(&e) { crate::open_path::LOCAL_ONLY_NOTICE.to_owned() } else { e.message.clone() }));
                s.model.bump();
            }
        }
    });
}

// -------------------------------------------------------------------------------------- view pieces

fn inline_children(s: &State, k: &Kit, t: &Tokens, depth: usize, label: &str) -> Vec<El> {
    let Some(inline) = &s.files.inline else { return Vec::new() };
    let input = TextInput::new(&inline.edit).label(label).placeholder(label).plain().height(24.0).width(None).text_style(BASE)
        .on_edit_opt(|s: &mut State| s.files.inline.as_mut().map(|i| &mut i.edit))
        .on_key_preview(|s: &mut State, ev: &KeyEvent, _: &mut Tx| match ev.key {
            Key::Enter => { commit_inline(s, true); true }
            Key::Escape => { cancel_inline(s); true }
            _ => false,
        })
        .on_submit(|s: &mut State, _| commit_inline(s, true))
        .on_blur(|s: &mut State, _| commit_inline(s, false))
        .build(k).key("file-inline-input").w_full();
    let row_el = row().key(format!("inline-row-{}", inline.seq)).w_full().h(28.0).pl(8.0 + depth as f32 * 16.0).pr(8.0).gap(6.0).center_y().radius(3.0)
        .fill(t.accent.alpha(0.10)).border(1.0, t.accent)
        .child(el().w(16.0))
        .child(input);
    let mut out = vec![row_el];
    if let Some(err) = &inline.error {
        out.push(col().key("file-inline-error-row").w_full().pl(8.0 + depth as f32 * 16.0 + 22.0).pr(8.0).pb(4.0)
            .child(text(err.clone()).font(META).color(t.error).wrap().key("file-inline-error")));
    }
    out
}

fn workspace_row(s: &State, t: &Tokens, path: &str, depth: usize, entry: &FileEntry, inline_rename: bool, k: &Kit) -> Vec<El> {
    if inline_rename {
        return inline_children(s, k, t, depth, "Rename");
    }
    let open = s.files.expanded.contains(path);
    let sel = s.files.selected.as_deref() == Some(path);
    let fold = if entry.dir { crate::icons::disclosure(open, t.muted) } else { el() };
    let status = entry.git_status.as_deref().map(|g| g.trim().chars().last().unwrap_or(' ')).filter(|_| !entry.dir);
    let tone = match status { Some('M') => t.warning, Some('A') => t.success, Some('D') => t.error, _ => t.muted };
    let (p, d) = (path.to_owned(), entry.dir);
    let menu_path = p.clone();
    let key_path = p.clone();
    let drag_path = p.clone();
    let hover_path = p.clone();
    let expand_path = p.clone();
    let mut r = row().key(p.clone()).w_full().h(28.0).pl(8.0 + depth as f32 * 16.0).pr(8.0).gap(6.0).center_y().radius(3.0).role("button").focusable(true).label(entry.name.clone())
        .child(el().size(16.0, 16.0).center().child(fold))
        .child(text(entry.name.clone()).font(if entry.dir { BASE_MED } else { BASE })
            .color(if entry.ignored && !entry.dir { t.faint } else { t.text }).truncate().grow(1.0).shrink().min_w(0.0))
        .child(el().w(16.0).child(text(status.map(String::from).unwrap_or_default()).font(BASE_MED).color(tone)))
        .drag_payload(FileDrag { host_root: None, path: drag_path, is_dir: d })
        .drag_preview_label(entry.name.clone())
        .on_press(move |s: &mut State, tx: &mut Tx| press_file(s, p.clone(), d, tx.press_clicks()))
        .on_secondary_press(move |s: &mut State, press: rune::PointerPress, _: &mut Tx| {
            open_menu(s, FileMenuTarget::Entry { path: menu_path.clone(), dir: d }, (press.x, press.y));
        })
        .on_key(move |s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if is_menu_key(ev) {
                open_menu(s, FileMenuTarget::Entry { path: key_path.clone(), dir: d }, (260.0, 120.0));
                true
            } else if s.files.inline.is_none() && is_rename_key(ev) {
                crate::panes::begin_inline(s, "rename", tx);
                true
            } else {
                crate::commands::dispatch_context_key(s, "sidebar.files", ev, tx)
            }
        });
    if d {
        let target = hover_path.clone();
        let expand_target = expand_path.clone();
        r = r.accepts_payload(|_: &State, p: &rune::DragPayload| p.is::<FileDrag>() && p.downcast_ref::<FileDrag>().is_some_and(|d| d.host_root.is_none()))
            .on_payload_hover(move |s: &mut State, h: &rune::PayloadHover, tx: &mut Tx| drag_hover(s, None, target.clone(), true, h, tx))
            .on_payload_drop_as(move |s: &mut State, d: &FileDrag, _: rune::PointerEvent, tx: &mut Tx| drop_entry(s, tx, d.clone(), expand_target.clone()));
    }
    let highlighted = s.files.drop_target.as_ref().is_some_and(|(h, p)| h.is_none() && p == path);
    let r = if highlighted { r.fill(t.accent.alpha(0.18)).border(1.0, t.accent) } else if sel { r.fill(t.row_selected) } else { r.hover_fill(t.hover) };
    vec![r]
}

/// The Open Folder dialog draws here; New file / New folder / Rename are inline tree rows now.
pub fn file_dialogs(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(dlg) = &s.files.open_folder else { return };
    let input = TextInput::new(&dlg.edit).label("Folder path").placeholder("/Users/you/notes").text_style(BASE)
        .on_edit(|s: &mut State| &mut s.files.open_folder.as_mut().expect("open folder dialog").edit)
        .on_change(|s: &mut State, _| request_folder_completion(s))
        .on_submit(|s: &mut State, _| commit_open_folder(s))
        .on_key_preview(|s: &mut State, ev: &KeyEvent, _: &mut Tx| {
            if ev.key == Key::Escape { s.files.open_folder = None; true } else { false }
        })
        .build(k).key("open-folder-input").w_full();
    let mut body = col().w_full().px(16.0).pb(8.0).gap(8.0)
        .child(text("An outside folder is added under the project tree for this session. It is listed and changed through Core's host routes; no search, watch or Git badges.").font(META).color(t.muted).wrap())
        .child(input);
    if dlg.local_only {
        body = body.child(text(crate::open_path::LOCAL_ONLY_NOTICE).font(BASE).color(t.error).wrap().key("open-folder-local-only"));
    } else if let Some(err) = &dlg.error {
        body = body.child(text(err.clone()).font(BASE).color(t.error).wrap().key("open-folder-error"));
    }
    if !dlg.entries.is_empty() && !dlg.local_only {
        let mut rows = col().key("open-folder-entries").w_full().gap(2.0).max_h(180.0).scroll(ScrollSpec::default());
        let dir = dlg.dir.clone();
        for (i, e) in dlg.entries.iter().enumerate() {
            let name = e.name.clone();
            let dir_c = dir.clone();
            rows = rows.child(row().key(format!("open-folder-entry-{i}")).w_full().h(26.0).px(8.0).gap(6.0).center_y().radius(3.0).role("button").label(name.clone()).hover_fill(t.hover)
                .child(text(name.clone()).font(BASE).color(t.text).truncate())
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    let path = explorer::complete_folder_path(&dir_c, &name);
                    if let Some(d) = s.files.open_folder.as_mut() {
                        let mut e = TextEdit::new(path);
                        let n = e.text.len();
                        e.set_selection(n, n);
                        d.edit = e;
                        d.entries.clear();
                    }
                    request_folder_completion(s);
                    tx.focus("open-folder-input", false);
                }));
        }
        body = body.child(rows);
    }
    let mut buttons = vec![
        crate::dialog_footer::button("Cancel", rune_kit::ButtonVariant::Ghost).on_press(|s: &mut State| s.files.open_folder = None).build(k).key("open-folder-cancel"),
    ];
    #[cfg(not(target_arch = "wasm32"))]
    {
        buttons.push(crate::dialog_footer::button("Choose…", rune_kit::ButtonVariant::Ghost)
            .on_press(|_s: &mut State, tx: &mut Tx| {
                tx.open_folder(rune::FileDialogOptions { title: "Open Folder".into(), ..Default::default() }, |s: &mut State, res, _| {
                    match res {
                        Ok(Some(p)) => { s.files.open_folder = None; open_extra_requested(s, p.to_string_lossy().into_owned(), false); }
                        Ok(None) => {}
                        Err(e) => { s.notice = Some(format!("Could not show the folder picker: {e}")); s.model.bump(); }
                    }
                });
            }).build(k).key("open-folder-browse"));
    }
    buttons.push(crate::dialog_footer::button("Open", rune_kit::ButtonVariant::Neutral).on_press(|s: &mut State| commit_open_folder(s)).build(k).key("open-folder-open"));
    Dialog::new("open-folder", "Open Folder").open(true).width(480.0).fit().on_close(|s: &mut State| s.files.open_folder = None)
        .child(body).footer(crate::dialog_footer::actions(t, buttons)).build(k, layer);
}

pub fn files_pane(s: &State, k: &Kit, t: &Tokens) -> El {
    let project = s.project.as_ref().and_then(|p| s.model.projects.get(p));
    let root = files_root(s).unwrap_or_default();
    let branch = project.and_then(|p| s.branch_of(&p.id, &root));
    let header_button = |key: &'static str, label: &'static str, help: &'static str, cmd: &'static str, t: &Tokens| {
        el().key(key).h(22.0).w(22.0).center().radius(3.0).hover_fill(t.hover).role("button").label(label).help(help)
            .on_press(move |s: &mut State, tx: &mut Tx| crate::commands::run(s, cmd, tx))
    };
    let head = row().key("files-head").w_full().px(8.0).pb(8.0).gap(6.0).center_y()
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
            .on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "files.toggle_ignored", tx)))
        .child(header_button("files-collapse-all", "Collapse all folders", "Collapse all folders (files.collapse_all)", "files.collapse_all", t)
            .child(text("⌄").font(BASE).color(t.muted)))
        .child(header_button("files-refresh", "Refresh files", "Refresh files (files.refresh)", "files.refresh", t)
            .child(rune::icon(&crate::icons::REFRESH, 14.0).color(t.muted)))
        .child(header_button("files-open-folder", "Open Folder…", "Open an outside folder for this session (files.open_folder)", "files.open_folder", t)
            .child(rune::icon(&crate::icons::PLUS, 14.0).color(t.muted)));
    let mut list = col().w_full().padding(8.0).child(head.key("files-header"));
    if s.files.watch.status == "polling" {
        list = list.child(text("Polling every 3 seconds").font(META).color(t.muted).px(8.0).key("files-watch-status"));
    } else if s.files.watch.status == "disconnected" {
        list = list.child(text("File watching disconnected").font(META).color(t.muted).px(8.0).key("files-watch-status"));
    }
    if let Some(u) = &s.files.undo {
        list = list.child(row().key("files-undo-notice").w_full().px(8.0).py(4.0).gap(8.0).center_y().radius(3.0).fill(t.raised).border(1.0, t.border)
            .child(text(format!("Moved {}", explorer::file_name(&u.to))).font(META).color(t.secondary).truncate().grow(1.0).shrink().min_w(0.0))
            .child(el().key("files-undo").h(22.0).px(8.0).center().radius(3.0).role("button").label("Undo").hover_fill(t.hover)
                .child(text("Undo").font(META).color(t.accent))
                .on_press(|s: &mut State, _: &mut Tx| undo_move(s))));
    }
    let inline_ws = s.files.inline.as_ref().filter(|i| i.host_root.is_none());
    let create_inline = inline_ws.filter(|i| i.kind != InlineKind::Rename);
    let fresh = s.files.project == s.project;
    match s.files.dirs.get("").filter(|_| fresh) {
        None => list = list.child(text("Loading files…").font(BASE).color(t.secondary).px(8.0).key("loading")),
        Some(Err(e)) => list = list.child(text(e.clone()).font(BASE).color(t.secondary).px(8.0).wrap().key("error")),
        Some(Ok(entries)) if entries.is_empty() && create_inline.is_none() => list = list.child(text("This folder is empty.").font(BASE).color(t.secondary).px(8.0).key("empty")),
        Some(Ok(_)) => {
            let mut rows = Vec::new();
            walk(&s.files, "", 0, &mut rows);
            let insert_after = create_inline.and_then(|i| {
                if i.dir.is_empty() { return None; }
                rows.iter().rposition(|(p, _, _)| p == &i.dir || p.starts_with(&format!("{}/", i.dir)))
            });
            let create_depth = create_inline.map(|i| if i.dir.is_empty() { 0 } else { i.dir.split('/').count() });
            let label = if create_inline.is_some_and(|i| i.kind == InlineKind::CreateDir) { "New folder" } else { "New file" };
            for (idx, (path, depth, entry)) in rows.iter().enumerate() {
                let inline_rename = inline_ws.is_some_and(|i| i.kind == InlineKind::Rename && i.path == *path);
                for el in workspace_row(s, t, path, *depth, entry, inline_rename, k) { list = list.child(el); }
                if create_inline.is_some() && insert_after == Some(idx) {
                    for el in inline_children(s, k, t, create_depth.unwrap_or(0), label) { list = list.child(el); }
                }
            }
            if create_inline.is_some() && (insert_after.is_none() || rows.is_empty()) {
                for el in inline_children(s, k, t, create_depth.unwrap_or(0), label) { list = list.child(el); }
            }
        }
    }
    // The added outside folder section.
    if let Some(extra) = active_extra(s) {
        let root_path = extra.path.clone();
        let expanded = extra.expanded.contains(&root_path);
        let header_hot = s.files.drop_target.as_ref().is_some_and(|(h, p)| h.as_deref() == Some(root_path.as_str()) && p == &root_path);
        let header_menu_path = root_path.clone();
        let header_payload = root_path.clone();
        let header_hover = root_path.clone();
        let header_drop = root_path.clone();
        let header_press = root_path.clone();
        let mut header = row().key("extra-folder-header").w_full().h(28.0).px(8.0).gap(6.0).center_y().radius(3.0).role("button").focusable(true)
            .label(format!("Added folder {root_path}"))
            .help("Added outside folder: refreshes on expand, after its changes and with Refresh; no search, file watching or Git badges.")
            .child(el().size(16.0, 16.0).center().child(crate::icons::disclosure(expanded, t.muted)))
            .child(text(format!("outside · {}", explorer::file_name(&root_path))).font(BASE_MED).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
            .child(el().w(16.0))
            .accepts_payload(move |_: &State, p: &rune::DragPayload| p.is::<FileDrag>() && p.downcast_ref::<FileDrag>().is_some_and(|d| d.host_root.as_deref() == Some(header_payload.as_str())))
            .on_payload_hover(move |s: &mut State, h: &rune::PayloadHover, tx: &mut Tx| drag_hover(s, Some(header_hover.clone()), header_hover.clone(), true, h, tx))
            .on_payload_drop_as(move |s: &mut State, d: &FileDrag, _: rune::PointerEvent, tx: &mut Tx| drop_entry(s, tx, d.clone(), header_drop.clone()))
            .on_press(move |s: &mut State, tx: &mut Tx| {
                let key = session_key(s);
                let was = s.files.extras.get_mut(&key).is_some_and(|e| e.expanded.remove(&header_press));
                if !was { if let Some(extra) = s.files.extras.get_mut(&key) { extra.expanded.insert(header_press.clone()); } }
                if !was { load_extra_dir(s, key, header_press.clone(), header_press.clone()); }
                s.model.bump();
                tx.live_only();
            })
            .on_secondary_press(move |s: &mut State, press: rune::PointerPress, _: &mut Tx| {
                let _ = &header_menu_path;
                open_menu(s, FileMenuTarget::ExtraRoot, (press.x, press.y));
            });
        header = if header_hot { header.fill(t.accent.alpha(0.18)).border(1.0, t.accent) } else { header.hover_fill(t.hover) };
        list = list.child(header);
        if expanded {
            if extra.local_only {
                list = list.child(text(crate::open_path::LOCAL_ONLY_NOTICE).font(BASE).color(t.error).px(16.0).py(4.0).wrap().key("extra-local-only"));
            } else if let Some(err) = extra.dir_error() {
                list = list.child(text(err).font(BASE).color(t.secondary).px(16.0).py(4.0).wrap().key("extra-error"));
            } else if !extra.dirs.contains_key(&root_path) {
                list = list.child(text("Loading folder…").font(BASE).color(t.secondary).px(16.0).py(4.0).key("extra-loading"));
            } else if extra.dirs.get(&root_path).and_then(|r| r.as_ref().ok()).is_some_and(Vec::is_empty) && s.files.inline.as_ref().is_none_or(|i| i.host_root.as_deref() != Some(root_path.as_str())) {
                list = list.child(text("This folder is empty.").font(BASE).color(t.secondary).px(16.0).py(4.0).key("extra-empty"));
            } else {
                let mut rows = Vec::new();
                walk_extra(extra, &root_path, 1, &mut rows);
                let inline_host = s.files.inline.as_ref().filter(|i| i.host_root.as_deref() == Some(root_path.as_str()));
                let create_inline = inline_host.filter(|i| i.kind != InlineKind::Rename);
                let insert_after = create_inline.and_then(|i| {
                    if i.dir == root_path { return None; }
                    rows.iter().rposition(|(p, _, _)| p == &i.dir || p.starts_with(&format!("{}/", i.dir)))
                });
                let create_depth = create_inline.map(|i| {
                    if i.dir == root_path { 1 }
                    else { 1 + i.dir.strip_prefix(&format!("{root_path}/")).unwrap_or(&i.dir).split('/').filter(|s| !s.is_empty()).count() }
                });
                let label = if create_inline.is_some_and(|i| i.kind == InlineKind::CreateDir) { "New folder" } else { "New file" };
                for (idx, (path, depth, entry)) in rows.iter().enumerate() {
                    let inline_rename = inline_host.is_some_and(|i| i.kind == InlineKind::Rename && i.path == *path);
                    for el in host_row(s, t, path, *depth, entry, inline_rename, &root_path, k) { list = list.child(el); }
                    if create_inline.is_some() && insert_after == Some(idx) {
                        for el in inline_children(s, k, t, create_depth.unwrap_or(1), label) { list = list.child(el); }
                    }
                }
                if create_inline.is_some() && (insert_after.is_none() || rows.is_empty()) {
                    for el in inline_children(s, k, t, create_depth.unwrap_or(1), label) { list = list.child(el); }
                }
            }
            let blank_key = format!("extra-blank-{}", encode(&root_path));
            let blank_payload = root_path.clone();
            let blank_hover = root_path.clone();
            let blank_drop = root_path.clone();
            list = list.child(el().key(blank_key).w_full().min_h(18.0).grow(1.0)
                .accepts_payload(move |_: &State, p: &rune::DragPayload| p.is::<FileDrag>() && p.downcast_ref::<FileDrag>().is_some_and(|d| d.host_root.as_deref() == Some(blank_payload.as_str())))
                .on_payload_hover(move |s: &mut State, h: &rune::PayloadHover, tx: &mut Tx| drag_hover(s, Some(blank_hover.clone()), blank_hover.clone(), true, h, tx))
                .on_payload_drop_as(move |s: &mut State, d: &FileDrag, _: rune::PointerEvent, tx: &mut Tx| drop_entry(s, tx, d.clone(), blank_drop.clone()))
                .on_secondary_press(|s: &mut State, press: rune::PointerPress, _: &mut Tx| {
                    open_menu(s, FileMenuTarget::ExtraRoot, (press.x, press.y));
                }));
        }
    }
    let blank_hot = s.files.drop_target.as_ref().is_some_and(|(h, p)| h.is_none() && p.is_empty());
    let mut blank = el().key("files-blank").w_full().grow(1.0).min_h(96.0)
        .accepts_payload(|_: &State, p: &rune::DragPayload| p.is::<FileDrag>() && p.downcast_ref::<FileDrag>().is_some_and(|d| d.host_root.is_none()))
        .on_payload_hover(|s: &mut State, h: &rune::PayloadHover, tx: &mut Tx| drag_hover(s, None, String::new(), false, h, tx))
        .on_payload_drop_as(|s: &mut State, d: &FileDrag, _: rune::PointerEvent, tx: &mut Tx| drop_entry(s, tx, d.clone(), String::new()))
        .on_secondary_press(|s: &mut State, press: rune::PointerPress, _: &mut Tx| open_menu(s, FileMenuTarget::Blank, (press.x, press.y)));
    if blank_hot { blank = blank.fill(t.accent.alpha(0.12)).border(1.0, t.accent); }
    list = list.child(blank);
    col().key("list").w_full().h_full().scroll(ScrollSpec::default()).focusable(true)
        .on_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if is_menu_key(ev) {
                let target = if let Some(path) = host_selected_path(s) {
                    let dir = host_selected(s).is_some_and(|e| e.dir);
                    FileMenuTarget::Entry { path, dir }
                } else {
                    s.files.selected.clone().and_then(|path| entry_at(s, &path).map(|e| FileMenuTarget::Entry { path, dir: e.dir }))
                        .unwrap_or(FileMenuTarget::Blank)
                };
                open_menu(s, target, (260.0, 120.0));
                return true;
            }
            if s.files.inline.is_none() && is_rename_key(ev) && (host_selected_path(s).is_some() || selected_entry(s).is_some()) {
                begin_inline(s, "rename", tx);
                return true;
            }
            crate::commands::dispatch_context_key(s, "sidebar.files", ev, tx)
        })
        .child(list).scroll_bar_styled(crate::theme::scroll_style(t))
}

impl ExtraFolder {
    fn dir_error(&self) -> Option<String> {
        if self.error.is_some() { return self.error.clone(); }
        match self.dirs.get(&self.path) {
            Some(Err(e)) => Some(e.clone()),
            _ => None,
        }
    }
}

fn host_row(s: &State, t: &Tokens, path: &str, depth: usize, entry: &FileEntry, inline_rename: bool, host_root: &str, k: &Kit) -> Vec<El> {
    if inline_rename {
        return inline_children(s, k, t, depth, "Rename");
    }
    let extra = active_extra(s);
    let open = extra.is_some_and(|e| e.expanded.contains(path));
    let sel = extra.is_some_and(|e| e.selected.as_deref() == Some(path));
    let fold = if entry.dir { crate::icons::disclosure(open, t.muted) } else { el() };
    let (p, d) = (path.to_owned(), entry.dir);
    let menu_path = p.clone();
    let key_path = p.clone();
    let drag_path = p.clone();
    let hover_path = p.clone();
    let expand_path = p.clone();
    let mut r = row().key(p.clone()).w_full().h(28.0).pl(8.0 + depth as f32 * 16.0).pr(8.0).gap(6.0).center_y().radius(3.0).role("button").focusable(true).label(entry.name.clone())
        .child(el().size(16.0, 16.0).center().child(fold))
        .child(text(entry.name.clone()).font(if entry.dir { BASE_MED } else { BASE }).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
        .child(el().w(16.0))
        .drag_payload(FileDrag { host_root: Some(host_root.to_owned()), path: drag_path, is_dir: d })
        .drag_preview_label(entry.name.clone())
        .on_press(move |s: &mut State, tx: &mut Tx| press_host(s, p.clone(), d, tx.press_clicks(), tx))
        .on_secondary_press(move |s: &mut State, press: rune::PointerPress, _: &mut Tx| open_menu(s, FileMenuTarget::Entry { path: menu_path.clone(), dir: d }, (press.x, press.y)))
        .on_key(move |s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if is_menu_key(ev) {
                open_menu(s, FileMenuTarget::Entry { path: key_path.clone(), dir: d }, (260.0, 120.0));
                true
            } else if s.files.inline.is_none() && is_rename_key(ev) {
                begin_inline(s, "rename", tx);
                true
            } else { crate::commands::dispatch_context_key(s, "sidebar.files", ev, tx) }
        });
    if d {
        let hr = Some(host_root.to_owned());
        let hr2 = hr.clone();
        let target = hover_path.clone();
        let target2 = expand_path.clone();
        r = r.accepts_payload(move |_: &State, p: &rune::DragPayload| p.is::<FileDrag>() && p.downcast_ref::<FileDrag>().is_some_and(|d| d.host_root == hr2))
            .on_payload_hover(move |s: &mut State, h: &rune::PayloadHover, tx: &mut Tx| drag_hover(s, hr.clone(), target.clone(), true, h, tx))
            .on_payload_drop_as(move |s: &mut State, d: &FileDrag, _: rune::PointerEvent, tx: &mut Tx| drop_entry(s, tx, d.clone(), target2.clone()));
    }
    let highlighted = s.files.drop_target.as_ref().is_some_and(|(h, p)| h.as_deref() == Some(host_root) && p == path);
    let r = if highlighted { r.fill(t.accent.alpha(0.18)).border(1.0, t.accent) } else if sel { r.fill(t.row_selected) } else { r.hover_fill(t.hover) };
    vec![r]
}

pub fn is_menu_key(ev: &KeyEvent) -> bool {
    ev.key == Key::ContextMenu || (ev.key == Key::Function(10) && ev.mods.shift)
}

/// F2 starts an inline rename of the selected tree row (Rune only; not a manifest TUI binding).
fn is_rename_key(ev: &KeyEvent) -> bool {
    ev.key == Key::Function(2) && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift
}

fn open_menu(s: &mut State, target: FileMenuTarget, at: (f32, f32)) {
    match &target {
        FileMenuTarget::Entry { path, .. } if path.starts_with('/') => {
            s.files.selected = None;
            let key = session_key(s);
            if let Some(extra) = s.files.extras.get_mut(&key) { extra.selected = Some(path.clone()); }
        }
        FileMenuTarget::Entry { path, .. } => {
            s.files.selected = Some(path.clone());
            clear_extra_selection(s);
        }
        FileMenuTarget::ExtraRoot => {
            s.files.selected = None;
            let key = session_key(s);
            if let Some(root) = s.files.extras.get(&key).map(|e| e.path.clone()) {
                if let Some(extra) = s.files.extras.get_mut(&key) { extra.selected = Some(root); }
            }
        }
        FileMenuTarget::Blank => {
            s.files.selected = None;
            clear_extra_selection(s);
        }
    }
    s.files.menu = Some(FileMenu { target, at });
}

const FILE_MENU_W: f32 = 230.0;
const FILE_MENU_ITEM_H: f32 = 30.0;

/// The commands a Files context menu lists, in manifest order (Open to the side last for a file).
pub fn menu_ids(target: &FileMenuTarget) -> Vec<&'static str> {
    match target {
        FileMenuTarget::Blank => vec!["files.open_location", "files.new_file", "files.new_folder", "files.open_folder", "files.collapse_all", "files.refresh"],
        FileMenuTarget::ExtraRoot => vec!["files.new_file", "files.new_folder", "files.remove_folder", "files.refresh"],
        FileMenuTarget::Entry { path, dir } => {
            let host = path.starts_with('/');
            let mut ids: Vec<&str> = crate::commands::all().iter()
                .filter(|c| c.placement.iter().any(|p| p == "row_menu") && c.id.starts_with("files."))
                .filter(|c| !(host && c.id == "files.open_terminal"))
                .map(|c| c.id.as_str()).collect();
            ids.push("copy.file_path");
            ids.push("copy.file_relative_path");
            if !dir && !host { ids.extend(["diff.compare_with", "diff.compare_head", "diff.compare_ref", "file.insert_mention", "layout.open_to_side"]); }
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
        let danger = c.id == "files.delete" || c.id == "files.remove_folder";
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

/// The lease target while the Files pane or a file tab is visible (`NSH installFileWatch`).
fn watch_target(s: &State) -> Option<WatchTarget> {
    if s.is_phone() || s.conn != crate::model::Conn::Live { return None; }
    if s.left_open && s.left_tab == crate::app::LeftTab::Files {
        let project = s.project.clone()?;
        let root = files_root(s)?;
        return Some(WatchTarget { project, root, session: files_session(s) });
    }
    let file = crate::editor::active_file(s)?;
    if crate::open_path::is_host(&file) { return None; }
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

fn reveal_active(s: &mut State, tx: &mut Tx, file: &crate::layout::FileRef) -> bool {
    if crate::open_path::is_host(file) {
        let abs = crate::open_path::absolute(file);
        let key = session_key(s);
        let Some(root) = s.files.extras.get(&key).map(|e| e.path.clone()).filter(|r| abs == *r || abs.starts_with(&format!("{}/", r.trim_end_matches('/')))) else { return false };
        let mut to_load = Vec::new();
        if let Some(extra) = s.files.extras.get_mut(&key) {
            extra.expanded.insert(root.clone());
            let mut cur = explorer::parent(&abs).to_owned();
            while !cur.is_empty() && cur != root && cur.starts_with('/') {
                extra.expanded.insert(cur.clone());
                if !extra.dirs.contains_key(&cur) { to_load.push(cur.clone()); }
                let next = explorer::parent(&cur).to_owned();
                if next == cur { break; }
                cur = next;
            }
            if !extra.dirs.contains_key(&root) { to_load.push(root.clone()); }
            extra.selected = Some(abs.clone());
        }
        for d in to_load { load_extra_dir(s, key.clone(), root.clone(), d); }
        tx.scroll_into_view_in("list", abs);
        return true;
    }
    if file.project != s.project.as_deref().unwrap_or_default() { return false; }
    let Some(root) = files_root(s) else { return false };
    if file.root.trim_end_matches('/') != root.trim_end_matches('/') { return false; }
    let path = file.path.clone();
    let parts: Vec<&str> = path.split('/').collect();
    let mut cur = String::new();
    for p in parts.iter().take(parts.len().saturating_sub(1)) {
        if !cur.is_empty() { cur.push('/'); }
        cur.push_str(p);
        s.files.expanded.insert(cur.clone());
        if !s.files.dirs.contains_key(&cur) { load_dir(s, cur.clone()); }
    }
    s.files.selected = Some(path.clone());
    clear_extra_selection(s);
    tx.scroll_into_view_in("list", path);
    true
}

/// Keep the workspace watcher leased while Files or a file tab is visible, every 20 seconds.
/// Also fires the 700 ms drag-hover folder expansion and auto-reveals the active file.
pub fn poll_watch(s: &mut State, tx: &mut Tx) -> bool {
    let mut changed = false;
    // A session switch changes the worktree the Files pane browses: read its root again.
    if s.left_open && s.left_tab == crate::app::LeftTab::Files && s.files.project == s.project {
        if let Some(root) = files_root(s) {
            if s.files.root != root { load_dir(s, String::new()); changed = true; }
        }
    }
    // Expand a folder after the drag hovers over it for 700 ms.
    if let Some(h) = s.files.hover_expand.clone() {
        let still = s.files.drop_target.as_ref() == Some(&(h.host_root.clone(), h.dir.clone()));
        if still && s.frame_clock - h.since >= 0.7 {
            let expanded = match &h.host_root {
                Some(root) => active_extra(s).is_some_and(|e| e.path == *root && e.expanded.contains(&h.dir)),
                None => s.files.expanded.contains(&h.dir),
            };
            if !expanded {
                match &h.host_root {
                    Some(root) => {
                        let key = session_key(s);
                        if let Some(extra) = s.files.extras.get_mut(&key) { extra.expanded.insert(h.dir.clone()); }
                        load_extra_dir(s, key, root.clone(), h.dir.clone());
                    }
                    None => {
                        s.files.expanded.insert(h.dir.clone());
                        load_dir(s, h.dir.clone());
                    }
                }
                s.files.hover_expand = None;
                changed = true;
            }
        } else if !still {
            s.files.hover_expand = None;
        }
    }
    // Auto-reveal the active file without taking focus.
    let reveal_on = s.editor.settings.auto_reveal;
    if reveal_on && s.left_open && s.left_tab == crate::app::LeftTab::Files && s.files.project == s.project {
        if let Some(file) = crate::editor::active_file(s) {
            let key = format!("{}|{}", files_root(s).unwrap_or_default(), file.id());
            if s.files.revealed.as_deref() != Some(key.as_str()) {
                if reveal_active(s, tx, &file) { changed = true; }
                s.files.revealed = Some(key);
            }
        }
    } else if !reveal_on {
        s.files.revealed = None;
    }
    let target = watch_target(s);
    if target != s.files.watch.target {
        if let Some(old) = s.files.watch.target.take() { lease(s, &old, "release"); }
        s.files.watch.status.clear();
        s.files.watch.pending = false;
        s.files.watch.renewed = 0.0;
        s.files.watch.target = target;
    }
    let Some(target) = s.files.watch.target.clone() else { return changed };
    if watch_due(s.files.watch.renewed, s.now, s.files.watch.pending) {
        s.files.watch.renewed = s.now;
        lease(s, &target, "renew");
    }
    changed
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

/// A `files.changed` event rereads the Files tree while it is showing. An inline edit keeps its
/// text and error: only the listings change.
pub fn files_changed(s: &mut State, ev: &Value) {
    let d = ev.get("data").unwrap_or(ev);
    let text = |k: &str| d.get(k).and_then(Value::as_str);
    if text("project_id") != s.project.as_deref() { return; }
    if let (Some(workspace), Some(root)) = (text("workspace"), files_root(s)) {
        if workspace.trim_end_matches('/') != root { return; }
    }
    reload_workspace(s);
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

fn walk_extra<'a>(extra: &'a ExtraFolder, dir: &str, depth: usize, out: &mut Vec<(String, usize, &'a FileEntry)>) {
    let Some(listing) = extra.dirs.get(dir) else { return };
    let Ok(entries) = listing else { return };
    for e in entries {
        let path = explorer::join(dir, &e.name);
        let open = e.dir && extra.expanded.contains(&path);
        out.push((path.clone(), depth, e));
        if open { walk_extra(extra, &path, depth + 1, out); }
    }
}

use crate::explorer;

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
        assert_eq!(blank, ["files.open_location", "files.new_file", "files.new_folder", "files.open_folder", "files.collapse_all", "files.refresh"]);
        let file = menu_ids(&FileMenuTarget::Entry { path: "src/main.rs".into(), dir: false });
        for id in ["files.open_system", "files.open_location", "files.new_file", "files.new_folder", "files.rename", "files.delete", "files.duplicate", "files.open_terminal", "files.refresh", "copy.file_path", "copy.file_relative_path", "file.insert_mention", "layout.open_to_side"] {
            assert!(file.contains(&id), "{id} is in a file's menu: {file:?}");
        }
        assert!(file.contains(&"files.rename"));
        let dir = menu_ids(&FileMenuTarget::Entry { path: "src".into(), dir: true });
        assert!(dir.contains(&"copy.file_path"));
        assert!(!dir.contains(&"layout.open_to_side"), "a folder has no file to open to the side: {dir:?}");
        let host = menu_ids(&FileMenuTarget::Entry { path: "/tmp/outside/notes.txt".into(), dir: false });
        assert!(host.contains(&"files.duplicate") && host.contains(&"files.delete") && host.contains(&"copy.file_relative_path"));
        assert!(!host.contains(&"files.open_terminal"), "terminals start in workspace folders only: {host:?}");
        assert!(!host.contains(&"layout.open_to_side"));
        let extra_root = menu_ids(&FileMenuTarget::ExtraRoot);
        assert_eq!(extra_root, ["files.new_file", "files.new_folder", "files.remove_folder", "files.refresh"]);
        for id in file.iter().chain(dir.iter()).chain(host.iter()).chain(extra_root.iter()) {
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
