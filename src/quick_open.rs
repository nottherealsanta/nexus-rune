//! Quick Open (`files.quick_open`, Rune only): a VS Code-style centred file picker.
//! Empty query lists the focused session's open file tabs then recent files; typing searches the
//! workspace through Core's fuzzy index; leading `/` or `~` lists host paths via `/api/fs/list`;
//! `:line[:col]` applies to the chosen file; `@` names the missing symbol support; `>` hands the
//! rest of the text to the command palette. Chosen paths go through the shared opener.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

use rune::{El, Key, KeyEvent, ScrollSpec, Span, TextEdit, Tx, col, row, text};
use rune_kit::{Dialog, Kit, ScrollBar, TextInput};
use serde_json::Value;

use crate::app::State;
use crate::compare;
use crate::layout::{FileRef, Tab};
use crate::net::{self, ApiError};
use crate::open_path::{self, Place, Target};
use crate::theme::Tokens;
use crate::ui::{BASE, META};

const LIMIT: usize = 30;
const DEBOUNCE: f64 = 0.04;
const HEIGHT: f32 = 440.0;

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Open,
    Compare(FileRef),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentEntry {
    pub project_id: Option<String>,
    pub directory: Option<String>,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FsEntry {
    pub name: String,
    pub is_dir: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub dir: String,
    pub entries: Vec<FsEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub dir: String,
    /// The literal path handed to the shared opener (no URL parsing or percent decoding).
    pub path: String,
    /// A workspace-relative path for Compare with…, when this row is a workspace file.
    pub workspace_path: Option<String>,
    /// Workspace identity for Compare with…, when this row belongs to a workspace.
    pub project: Option<String>,
    pub root: Option<String>,
    /// Literal absolute path for Compare with… when the workspace differs from the compared file's.
    pub absolute: String,
    /// A host path for Compare with…, when this row is outside the workspace.
    pub is_abs: bool,
    pub is_dir: bool,
    dedup: String,
}

pub struct QuickOpen {
    pub query: TextEdit,
    pub idx: usize,
    pub mode: Mode,
    pub prev_focus: Option<String>,
    id: u64,
    pub seq: u64,
    pub recent_seq: u64,
    pub recent: Vec<RecentEntry>,
    pub recent_loaded: bool,
    pub results: Vec<String>,
    pub listing: Option<Listing>,
    /// Directory of the latest path request, kept across prefix edits so the same directory sends no new request.
    pub list_dir: Option<String>,
    pub searching: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub local_only: bool,
    /// `>` handed the text to the command palette; cleared after the field's change handler returns.
    pub handed: bool,
    /// Enter pressed while a reply for the current text was pending: activate the first row when it arrives.
    pub pending_enter: Option<Place>,
}

pub fn open(s: &mut State, tx: &mut Tx) {
    open_with(s, tx, Mode::Open);
}

pub fn open_compare(s: &mut State, tx: &mut Tx, right: FileRef) {
    open_with(s, tx, Mode::Compare(right));
}

fn open_with(s: &mut State, tx: &mut Tx, mode: Mode) {
    let prev_focus = tx.focused().map(str::to_owned);
    let id = next_id();
    s.quick_open = Some(QuickOpen {
        query: TextEdit::new(""),
        idx: 0,
        mode,
        prev_focus,
        id,
        seq: 1,
        recent_seq: 1,
        recent: Vec::new(),
        recent_loaded: false,
        results: Vec::new(),
        listing: None,
        list_dir: None,
        searching: false,
        loading: false,
        error: None,
        local_only: false,
        handed: false,
        pending_enter: None,
    });
    tx.instant();
    tx.focus("quick-open-input", true);
    request_recent(s);
}

pub fn close(s: &mut State, tx: &mut Tx) {
    let prev = s.quick_open.take().and_then(|q| q.prev_focus);
    tx.instant();
    match prev {
        Some(key) => tx.focus(key, false),
        None => tx.blur(),
    }
}

fn request_recent(s: &mut State) {
    let Some((id, seq)) = s.quick_open.as_ref().map(|q| (q.id, q.recent_seq)) else { return };
    net::send(&s.handle, "GET", "/api/recent-files", None, move |s: &mut State, r, _| {
        apply_recent_reply(s, id, seq, r);
    });
}

pub fn parse_recent(value: &Value) -> Vec<RecentEntry> {
    value.get("files").and_then(Value::as_array).into_iter().flatten().filter_map(|v| {
        let path = v.get("path")?.as_str()?.to_owned();
        if path.is_empty() { return None; }
        let project_id = v.get("project_id").and_then(Value::as_str).map(str::to_owned);
        let directory = v.get("directory").and_then(Value::as_str).map(str::to_owned);
        Some(RecentEntry { project_id, directory, path })
    }).collect()
}

pub fn apply_recent_reply(s: &mut State, id: u64, seq: u64, r: Result<Value, String>) {
    let Some(q) = s.quick_open.as_mut() else { return };
    if q.id != id || q.recent_seq != seq { return; }
    q.recent_loaded = true;
    match r {
        Ok(v) => q.recent = parse_recent(&v),
        Err(_) => q.recent.clear(),
    }
    s.model.bump();
}

/// Split a trailing `:line[:col]` from a literal path, without URL parsing or percent decoding.
pub fn split_line_suffix(input: &str) -> (&str, Option<u32>, Option<u32>) {
    let mut keep = input;
    let mut nums: Vec<u32> = Vec::new();
    while nums.len() < 2 {
        let Some((head, tail)) = keep.rsplit_once(':') else { break };
        if tail.is_empty() || !tail.chars().all(|c| c.is_ascii_digit()) { break; }
        if head.len() == 1 && head.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) { break; }
        let Ok(n) = tail.parse::<u32>() else { break; };
        nums.push(n);
        keep = head;
    }
    match nums.as_slice() {
        [] => (keep, None, None),
        [line] => (keep, Some(*line), None),
        [col, line, ..] => (keep, Some(*line), Some(*col)),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathQuery {
    pub dir: String,
    pub prefix: String,
}

pub fn split_path_query(raw: &str) -> PathQuery {
    if let Some(i) = raw.rfind('/') {
        PathQuery { dir: raw[..=i].to_owned(), prefix: raw[i + 1..].to_owned() }
    } else if let Some(rest) = raw.strip_prefix('~') {
        PathQuery { dir: "~".to_owned(), prefix: rest.to_owned() }
    } else {
        PathQuery { dir: raw.to_owned(), prefix: String::new() }
    }
}

fn join_path(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

fn normalize(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    let joined = trimmed.split('/').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("/");
    if path.starts_with('/') { format!("/{joined}") } else { joined }
}

fn split_display(path: &str, is_dir: bool) -> (String, String) {
    let p = path.trim_end_matches('/');
    match p.rsplit_once('/') {
        Some(("", name)) => (name.to_owned(), "/".to_owned()),
        Some((dir, name)) if !dir.is_empty() => (name.to_owned(), format!("{dir}/")),
        _ if is_dir => (p.to_owned(), String::new()),
        _ => (p.to_owned(), String::new()),
    }
}

fn file_row(f: &FileRef) -> Row {
    let host = open_path::is_host(f);
    let abs = open_path::absolute(f);
    let (name, dir) = split_display(if host { &abs } else { &f.path }, false);
    Row {
        name,
        dir,
        dedup: normalize(&abs),
        path: abs.clone(),
        workspace_path: if host { None } else { Some(f.path.clone()) },
        project: if host { None } else { Some(f.project.clone()) },
        root: if host { None } else { Some(f.root.clone()) },
        absolute: abs,
        is_abs: host,
        is_dir: false,
    }
}

fn recent_row(s: &State, entry: &RecentEntry, focused_root: Option<&str>) -> Option<Row> {
    if let Some(project_id) = &entry.project_id {
        let dir = entry.directory.clone()
            .or_else(|| s.model.projects.get(project_id).map(|p| p.path.clone()))
            .or_else(|| s.project.as_deref().filter(|p| *p == project_id).and_then(|_| focused_root.map(str::to_owned)));
        let root = dir.clone();
        let abs = dir.filter(|d| !d.is_empty()).map(|d| join_path(d.trim_end_matches('/'), &entry.path)).unwrap_or_else(|| entry.path.clone());
        let (name, dir_display) = split_display(&entry.path, false);
        let dedup = if abs.starts_with('/') || abs.starts_with('~') { normalize(&abs) } else { format!("{project_id}\u{1f}{}", entry.path) };
        Some(Row {
            name,
            dir: dir_display,
            path: abs.clone(),
            workspace_path: Some(entry.path.clone()),
            project: Some(project_id.clone()),
            root,
            absolute: abs,
            is_abs: false,
            is_dir: false,
            dedup,
        })
    } else {
        let (name, dir) = split_display(&entry.path, false);
        Some(Row {
            name,
            dir,
            dedup: normalize(&entry.path),
            path: entry.path.clone(),
            workspace_path: None,
            project: None,
            root: None,
            absolute: entry.path.clone(),
            is_abs: true,
            is_dir: false,
        })
    }
}

fn search_row(path: &str, project: Option<String>, root: Option<String>) -> Row {
    let is_dir = path.ends_with('/');
    let (name, dir) = split_display(path, is_dir);
    let trimmed = path.trim_end_matches('/');
    let absolute = if trimmed.starts_with('/') || trimmed.starts_with('~') {
        trimmed.to_owned()
    } else {
        root.as_deref().map(|r| join_path(r.trim_end_matches('/'), trimmed)).unwrap_or_else(|| trimmed.to_owned())
    };
    Row {
        name,
        dir,
        dedup: path.to_owned(),
        path: path.to_owned(),
        workspace_path: Some(trimmed.to_owned()),
        project,
        root,
        absolute,
        is_abs: false,
        is_dir,
    }
}

fn listing_rows(listing: &Listing, prefix: &str) -> Vec<Row> {
    let needle = prefix.to_lowercase();
    listing.entries.iter().filter(|e| e.name.to_lowercase().starts_with(&needle)).map(|e| {
        let path = join_path(&listing.dir, &e.name);
        let dir_display = if listing.dir.ends_with('/') { listing.dir.clone() } else { format!("{}/", listing.dir) };
        Row {
            name: e.name.clone(),
            dir: dir_display,
            dedup: path.clone(),
            path: path.clone(),
            workspace_path: None,
            project: None,
            root: None,
            absolute: path,
            is_abs: true,
            is_dir: e.is_dir,
        }
    }).collect()
}

fn empty_rows(s: &State, q: &QuickOpen) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let focus = s.layout.focus_id();
    let mut groups: Vec<&crate::layout::Group> = Vec::new();
    if let Some(g) = s.layout.group(focus) { groups.push(g); }
    for g in &s.layout.groups { if g.id != focus { groups.push(g); } }
    for g in groups {
        for tab in &g.tabs {
            if let Tab::File(f) = tab {
                let r = file_row(f);
                if seen.insert(r.dedup.clone()) { out.push(r); }
            }
        }
    }
    let root = crate::panes::files_root(s);
    for entry in &q.recent {
        if let Some(r) = recent_row(s, entry, root.as_deref())
            && seen.insert(r.dedup.clone())
        {
            out.push(r);
        }
    }
    out
}

pub fn rows(s: &State) -> Vec<Row> {
    let Some(q) = &s.quick_open else { return Vec::new() };
    if q.handed { return Vec::new(); }
    let trimmed = q.query.text.trim();
    if trimmed.starts_with('>') || trimmed.starts_with('@') { return Vec::new(); }
    if trimmed.is_empty() { return empty_rows(s, q); }
    let (raw, _, _) = split_line_suffix(trimmed);
    if trimmed.starts_with('/') || trimmed.starts_with('~') {
        let pq = split_path_query(raw);
        let Some(listing) = &q.listing else { return Vec::new() };
        if listing.dir != pq.dir { return Vec::new(); }
        return listing_rows(listing, &pq.prefix);
    }
    let project = s.project.clone();
    let root = crate::panes::files_root(s);
    q.results.iter().map(|p| search_row(p, project.clone(), root.clone())).collect()
}

pub fn message(s: &State) -> Option<String> {
    let q = s.quick_open.as_ref()?;
    let trimmed = q.query.text.trim();
    if trimmed.starts_with('@') { return Some("Symbols are not available yet".into()); }
    if q.local_only { return Some(open_path::LOCAL_ONLY_NOTICE.into()); }
    q.error.clone()
}

pub fn empty_text(s: &State) -> Option<String> {
    let q = s.quick_open.as_ref()?;
    let trimmed = q.query.text.trim();
    if message(s).is_some() { return None; }
    if trimmed.starts_with('>') { return None; }
    if !rows(s).is_empty() { return None; }
    if trimmed.is_empty() {
        return Some(if q.recent_loaded { "No recent files.".into() } else { "Loading…".into() });
    }
    if q.searching || q.loading {
        return Some(if q.loading { "Loading…".into() } else { "Searching…".into() });
    }
    Some("No files match.".into())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Highlight {
    pub name: Vec<(usize, usize)>,
    pub dir: Vec<(usize, usize)>,
}

fn greedy_spans(text: &str, q: &[char], start: usize) -> (Vec<(usize, usize)>, usize) {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut qi = start;
    for (i, c) in text.char_indices() {
        if qi >= q.len() { break; }
        let lower = c.to_lowercase().next().unwrap_or(c);
        if lower == q[qi] {
            let end = i + c.len_utf8();
            if let Some(last) = spans.last_mut() {
                if last.1 == i { last.1 = end; qi += 1; continue; }
            }
            spans.push((i, end));
            qi += 1;
        }
    }
    (spans, qi)
}

/// Highlight the query's greedy subsequence, preferring the file name and falling back to the
/// whole relative path (directory then name) when the name alone does not match. Byte spans
/// follow the source string, so non-ASCII names stay aligned.
pub fn highlight(name: &str, dir: &str, query: &str) -> Highlight {
    let q: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    if q.is_empty() { return Highlight::default(); }
    let (name_spans, matched) = greedy_spans(name, &q, 0);
    if matched == q.len() { return Highlight { name: name_spans, dir: Vec::new() }; }
    let full = format!("{dir}{name}");
    let (_, full_matched) = greedy_spans(&full, &q, 0);
    if full_matched == q.len() {
        let (dir_spans, at) = greedy_spans(dir, &q, 0);
        let (name_spans, _) = greedy_spans(name, &q, at);
        Highlight { name: name_spans, dir: dir_spans }
    } else {
        Highlight { name: name_spans, dir: Vec::new() }
    }
}

/// On change: `>` hands the rest of the text to the command palette; anything else schedules
/// search or path completion after the debounce.
pub fn on_change(s: &mut State, tx: &mut Tx) {
    let Some(text) = s.quick_open.as_ref().map(|q| q.query.text.clone()) else { return };
    let leading = text.trim_start();
    if let Some(rest) = leading.strip_prefix('>') {
        let rest = rest.trim_start().to_owned();
        if let Some(q) = s.quick_open.as_mut() { q.handed = true; }
        crate::commands::open_palette_with(s, tx, &rest);
        // Clear Quick Open after the field's change handler returns (its on_edit accessor still
        // reads `s.quick_open` in this event).
        net::after(&s.handle, 0.0, |s: &mut State, _| {
            if s.quick_open.as_ref().is_some_and(|q| q.handed) { s.quick_open = None; }
            s.model.bump();
        });
        return;
    }
    schedule(s, DEBOUNCE);
}

#[derive(Debug, PartialEq, Eq)]
enum Planned {
    None,
    Search(String),
    List(String),
}

/// Apply a new query to the picker state without touching the network. Search keeps the previous
/// rows until the new reply; path mode reuses a listing for the same directory and drops rows of a
/// different directory. Any edit also cancels a pending Enter.
fn plan_query(s: &mut State) -> Planned {
    let project = s.project.clone();
    let Some(q) = s.quick_open.as_mut() else { return Planned::None };
    q.pending_enter = None;
    q.idx = 0;
    let trimmed = q.query.text.trim().to_owned();
    if trimmed.is_empty() || trimmed.starts_with('@') || trimmed.starts_with('>') {
        q.seq = q.seq.wrapping_add(1).max(1);
        q.searching = false;
        q.loading = false;
        q.error = None;
        q.local_only = false;
        q.results.clear();
        q.listing = None;
        q.list_dir = None;
        return Planned::None;
    }
    let (raw, _, _) = split_line_suffix(&trimmed);
    if trimmed.starts_with('/') || trimmed.starts_with('~') {
        let pq = split_path_query(raw);
        if q.list_dir.as_deref() == Some(pq.dir.as_str()) || q.listing.as_ref().is_some_and(|l| l.dir == pq.dir) {
            q.searching = false;
            return Planned::None;
        }
        q.seq = q.seq.wrapping_add(1).max(1);
        q.searching = false;
        q.loading = true;
        q.error = None;
        q.local_only = false;
        q.results.clear();
        q.listing = None;
        q.list_dir = Some(pq.dir.clone());
        return Planned::List(pq.dir);
    }
    q.seq = q.seq.wrapping_add(1).max(1);
    if q.listing.is_some() || q.list_dir.is_some() { q.results.clear(); }
    q.listing = None;
    q.list_dir = None;
    q.error = None;
    q.local_only = false;
    if project.is_none() {
        q.searching = false;
        q.loading = false;
        q.results.clear();
        q.error = Some("No project is open.".into());
        return Planned::None;
    }
    q.searching = true;
    q.loading = false;
    Planned::Search(raw.to_owned())
}

/// Debounce a new query by 40 ms; a newer query drops older replies by id and sequence number.
pub fn schedule(s: &mut State, delay: f64) {
    let planned = plan_query(s);
    let Some((id, seq)) = s.quick_open.as_ref().map(|q| (q.id, q.seq)) else { return };
    match planned {
        Planned::None => {}
        Planned::Search(query) => {
            if delay <= 0.0 {
                send_search(s, id, seq, query);
            } else {
                net::after(&s.handle, delay, move |s: &mut State, _| {
                    if s.quick_open.as_ref().is_some_and(|q| q.id == id && q.seq == seq) {
                        send_search(s, id, seq, query);
                    }
                });
            }
        }
        Planned::List(dir) => {
            if delay <= 0.0 {
                send_list(s, id, seq, dir);
            } else {
                net::after(&s.handle, delay, move |s: &mut State, _| {
                    if s.quick_open.as_ref().is_some_and(|q| q.id == id && q.seq == seq) {
                        send_list(s, id, seq, dir);
                    }
                });
            }
        }
    }
    s.model.bump();
}

fn send_search(s: &mut State, id: u64, seq: u64, query: String) {
    let Some(project) = s.project.clone() else { return };
    let mut path = format!("/api/project/{}/files/search?q={}&limit={LIMIT}&directories=1",
        crate::panes::encode(&project), crate::panes::encode(&query));
    if let Some(sid) = crate::panes::files_session(s) { path.push_str(&format!("&session={sid}")); }
    net::send(&s.handle, "GET", path, None, move |s: &mut State, r, tx| {
        if let Some((row, place)) = apply_search_reply(s, id, seq, r) { activate_row(s, tx, row, place); }
    });
}

fn send_list(s: &mut State, id: u64, seq: u64, dir: String) {
    let path = format!("/api/fs/list?path={}", crate::panes::encode(&dir));
    let requested = dir.clone();
    net::send_detailed(&s.handle, "GET", path, None, move |s: &mut State, r, tx| {
        if let Some((row, place)) = apply_list_reply(s, id, seq, &requested, r) { activate_row(s, tx, row, place); }
    });
}

pub fn parse_listing(value: &Value) -> Vec<FsEntry> {
    value.get("entries").and_then(Value::as_array).into_iter().flatten().filter_map(|e| {
        let name = e.get("name")?.as_str()?.to_owned();
        if name.is_empty() { return None; }
        let is_dir = e.get("kind").and_then(Value::as_str) == Some("directory");
        Some(FsEntry { name, is_dir })
    }).collect()
}

pub fn apply_search_reply(s: &mut State, id: u64, seq: u64, r: Result<Value, String>) -> Option<(Row, Place)> {
    let Some(q) = s.quick_open.as_mut() else { return None };
    if q.id != id || q.seq != seq { return None; }
    q.searching = false;
    match r {
        Ok(v) => {
            q.error = None;
            q.results = v.get("paths").and_then(Value::as_array).into_iter().flatten()
                .filter_map(Value::as_str).map(str::to_owned).collect();
        }
        Err(e) => {
            q.results.clear();
            q.error = Some(e);
        }
    }
    let pending = s.quick_open.as_mut().and_then(|q| q.pending_enter.take());
    let activation = pending.and_then(|place| rows(s).into_iter().next().map(|row| (row, place)));
    s.model.bump();
    activation
}

pub fn apply_list_reply(s: &mut State, id: u64, seq: u64, dir: &str, r: Result<Value, ApiError>) -> Option<(Row, Place)> {
    let Some(q) = s.quick_open.as_mut() else { return None };
    if q.id != id || q.seq != seq { return None; }
    q.loading = false;
    match r {
        Ok(v) => {
            q.error = None;
            q.local_only = false;
            q.listing = Some(Listing { dir: dir.to_owned(), entries: parse_listing(&v) });
        }
        Err(e) if e.code.as_deref() == Some("local_only") || e.status == Some(403) => {
            q.listing = None;
            q.error = None;
            q.local_only = true;
        }
        Err(e) => {
            q.listing = None;
            q.error = Some(format!("Could not list {dir}: {}", e.message));
        }
    }
    let pending = s.quick_open.as_mut().and_then(|q| q.pending_enter.take());
    let activation = pending.and_then(|place| rows(s).into_iter().next().map(|row| (row, place)));
    s.model.bump();
    activation
}

pub fn completion(s: &State) -> Option<String> {
    let q = s.quick_open.as_ref()?;
    let trimmed = q.query.text.trim();
    if !(trimmed.starts_with('/') || trimmed.starts_with('~')) { return None; }
    let (_, line, col) = split_line_suffix(trimmed);
    let rows = rows(s);
    let idx = q.idx.min(rows.len().saturating_sub(1));
    let row = rows.get(idx)?;
    let mut out = row.path.clone();
    if row.is_dir && !out.ends_with('/') { out.push('/'); }
    if !row.is_dir {
        if let Some(line) = line {
            out.push_str(&format!(":{line}"));
            if let Some(col) = col { out.push_str(&format!(":{col}")); }
        }
    }
    Some(out)
}

fn tab_complete(s: &mut State) {
    let Some(text) = completion(s) else { return };
    if let Some(q) = s.quick_open.as_mut() {
        q.query.text = text;
        q.query.anchor = q.query.text.len();
        q.query.focus = q.query.text.len();
    }
    schedule(s, 0.0);
}

fn move_selection(s: &mut State, down: bool) {
    let n = rows(s).len();
    let Some(q) = s.quick_open.as_mut() else { return };
    q.pending_enter = None;
    let next = if down { (q.idx + 1).min(n.saturating_sub(1)) } else { q.idx.saturating_sub(1) };
    q.idx = next.min(n.saturating_sub(1));
    s.model.bump();
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ComparePick {
    Workspace(String),
    Absolute(String),
}

fn same_root(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// Compare with… uses a workspace-relative path only when the row belongs to the compared file's
/// exact project and root; every other row (another project or worktree, a host file, or a search
/// run against a different Files root) uses its literal absolute path.
fn compare_pick(row: &Row, right: &FileRef) -> Option<ComparePick> {
    if row.project.as_deref() == Some(right.project.as_str())
        && row.root.as_deref().is_some_and(|r| same_root(r, &right.root))
        && let Some(ws) = &row.workspace_path
    {
        return Some(ComparePick::Workspace(ws.clone()));
    }
    if row.is_abs || row.path.starts_with('/') || row.path.starts_with('~') || row.root.is_some() {
        return Some(ComparePick::Absolute(row.absolute.clone()));
    }
    None
}

pub fn activate_row(s: &mut State, tx: &mut Tx, row: Row, place: Place) {
    let query = s.quick_open.as_ref().map(|q| q.query.text.trim().to_owned()).unwrap_or_default();
    let mode = s.quick_open.as_ref().map(|q| q.mode.clone()).unwrap_or(Mode::Open);
    s.quick_open = None;
    tx.instant();
    match mode {
        Mode::Open => {
            let target = target_for(&row.path, &query);
            open_path::open(s, tx, target, place);
        }
        Mode::Compare(right) => {
            if row.is_dir {
                s.notice = Some("Choose a file to compare.".into());
                return;
            }
            match compare_pick(&row, &right) {
                Some(ComparePick::Workspace(path)) => compare::choose_quick(s, tx, right, Some(path), None),
                Some(ComparePick::Absolute(path)) => compare::choose_quick(s, tx, right, None, Some(path)),
                None => s.notice = Some("Choose a file to compare.".into()),
            }
        }
    }
}

/// The literal chosen path plus the query's `:line[:col]` suffix, without URL parsing or percent decoding.
pub fn target_for(path: &str, query: &str) -> Target {
    let (_, line, col) = split_line_suffix(query.trim());
    Target { path: path.to_owned(), line, col }
}

fn activate_selected(s: &mut State, tx: &mut Tx, place: Place) {
    let rows = rows(s);
    let Some(row) = s.quick_open.as_ref().and_then(|q| rows.get(q.idx.min(rows.len().saturating_sub(1))).cloned()) else { return };
    activate_row(s, tx, row, place);
}

fn quick_open_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match ev.key {
        Key::Escape => { close(s, tx); true }
        Key::Down => { move_selection(s, true); true }
        Key::Up => { move_selection(s, false); true }
        Key::Tab => { tab_complete(s); true }
        Key::Enter => {
            let side = (ev.mods.cmd || ev.mods.ctrl) && !ev.mods.alt && !ev.mods.shift;
            if (ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.shift) && !side { return false; }
            let place = if side { Place::Side } else { Place::Tab };
            let pending = s.quick_open.as_ref().is_some_and(|q| q.searching || q.loading);
            if pending {
                if let Some(q) = s.quick_open.as_mut() { q.pending_enter = Some(place); }
                s.model.bump();
            } else {
                activate_selected(s, tx, place);
            }
            true
        }
        _ => false,
    }
}

fn highlight_spans(spans: Vec<(usize, usize)>, t: &Tokens, color: rune::Color) -> Vec<Span> {
    spans.into_iter().map(|(a, b)| Span::new(a, b).bg(t.accent.alpha(0.35), 2.0).color(color)).collect()
}

fn row_label(row: &Row) -> String {
    let name = if row.is_dir { format!("{}/", row.name) } else { row.name.clone() };
    if row.dir.is_empty() { name } else { format!("{name} {}", row.dir) }
}

fn query_term(q: &QuickOpen) -> String {
    let trimmed = q.query.text.trim();
    if trimmed.is_empty() || trimmed.starts_with('@') || trimmed.starts_with('>') { return String::new(); }
    let (raw, _, _) = split_line_suffix(trimmed);
    if trimmed.starts_with('/') || trimmed.starts_with('~') {
        split_path_query(raw).prefix
    } else {
        raw.to_owned()
    }
}

fn is_path_query(q: &QuickOpen) -> bool {
    let trimmed = q.query.text.trim();
    trimmed.starts_with('/') || trimmed.starts_with('~')
}

pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(q) = &s.quick_open else { return };
    if q.handed || s.palette.is_some() { return; }
    let rows = rows(s);
    let idx = q.idx.min(rows.len().saturating_sub(1));
    let term = query_term(q);
    let path_query = is_path_query(q);
    let input = TextInput::new(&q.query).plain()
        .placeholder("Search files, or type / or ~ path")
        .label("Quick Open").text_style(BASE)
        .on_edit(|s: &mut State| &mut s.quick_open.as_mut().expect("quick open").query)
        .on_change(|s: &mut State, tx| on_change(s, tx))
        .on_key(quick_open_key)
        .build(k).key("quick-open-input").w_full();
    let mut list = col().w_full().gap(1.0);
    if let Some(msg) = message(s) {
        list = list.child(text(msg).font(BASE).color(t.secondary).px(12.0).py(12.0).wrap().w_full().key("quick-open-message"));
    } else if rows.is_empty() {
        if let Some(msg) = empty_text(s) {
            list = list.child(text(msg).font(BASE).color(t.secondary).px(12.0).py(12.0).key("quick-open-empty"));
        }
    }
    for (i, item) in rows.iter().enumerate() {
        let hl = if term.is_empty() {
            Highlight::default()
        } else if path_query {
            highlight(&item.name, "", &term)
        } else {
            highlight(&item.name, &item.dir, &term)
        };
        let shown_name = if item.is_dir { format!("{}/", item.name) } else { item.name.clone() };
        let mut name_el = text(shown_name).font(BASE).color(t.text).truncate().shrink().min_w(0.0);
        if !hl.name.is_empty() {
            name_el = name_el.spans(highlight_spans(hl.name, t, t.text));
        }
        let mut r = row().key(format!("quick-open-row:{}", item.path)).w_full().min_h(30.0).px(10.0).gap(8.0)
            .center_y().radius(3.0).role("button").label(row_label(item)).child(name_el);
        if !item.dir.is_empty() {
            let mut dir_el = text(item.dir.clone()).font(META).color(t.muted).truncate().shrink().min_w(0.0);
            if !hl.dir.is_empty() {
                dir_el = dir_el.spans(highlight_spans(hl.dir, t, t.secondary));
            }
            r = r.child(dir_el);
        }
        let chosen = item.clone();
        r = r.on_press(move |s: &mut State, tx: &mut Tx| activate_row(s, tx, chosen.clone(), Place::Tab));
        list = list.child(if i == idx { r.fill(t.row_selected) } else { r.hover_fill(t.hover) });
    }
    let footer = crate::dialog_footer::bar(t, Some("↑↓ move · tab complete · enter open · ⌘↩ open to side · esc close"), vec![
        text("Quick Open").font(META).color(t.muted),
    ]);
    Dialog::new("quick-open", "Quick Open").open(true).width(620.0).height(HEIGHT)
        .on_close(|s: &mut State| s.quick_open = None)
        .child(col().w_full().px(16.0).gap(8.0).grow(1.0).shrink().min_h(0.0)
            .child(col().w_full().h(40.0).justify_center().border_sides([0.0, 0.0, 1.0, 0.0], t.border).child(input))
            .child(col().w_full().grow(1.0).shrink().min_h(0.0).scroll(ScrollSpec::default()).child(list)
                .scroll_bar_styled(crate::theme::scroll_style(t))))
        .footer(footer)
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 800.0), || unreachable!(), |_, _| rune::el()));
        State::new(app.handle())
    }

    fn quick(query: &str) -> QuickOpen {
        QuickOpen {
            query: TextEdit::new(query),
            idx: 0,
            mode: Mode::Open,
            prev_focus: Some("composer".into()),
            id: 7,
            seq: 3,
            recent_seq: 2,
            recent: Vec::new(),
            recent_loaded: false,
            results: Vec::new(),
            listing: None,
            list_dir: None,
            searching: false,
            loading: false,
            error: None,
            local_only: false,
            handed: false,
            pending_enter: None,
        }
    }

    fn file(path: &str) -> FileRef {
        FileRef { project: "p1".into(), root: "/work/demo".into(), path: path.into() }
    }

    #[test]
    fn empty_query_lists_focused_tabs_then_recent_without_duplicates() {
        let mut s = state();
        s.model.apply_snapshot(&json!({"projects":[{"id":"p1","path":"/work/demo"}],
            "sessions":[{"id":"s1","project_id":"p1","directory":"/work/demo"}]}));
        s.project = Some("p1".into());
        s.layout.groups[0].tabs = vec![
            Tab::Session("s1".into()),
            Tab::File(file("b.rs")),
            Tab::File(file("src/a.rs")),
        ];
        let mut q = quick("");
        q.recent_loaded = true;
        q.recent = vec![
            RecentEntry { project_id: Some("p1".into()), directory: Some("/work/demo".into()), path: "src/a.rs".into() },
            RecentEntry { project_id: Some("p1".into()), directory: Some("/work/demo".into()), path: "docs/readme.md".into() },
            RecentEntry { project_id: None, directory: None, path: "/tmp/notes.txt".into() },
            RecentEntry { project_id: None, directory: None, path: "/tmp/notes.txt".into() },
        ];
        s.quick_open = Some(q);
        let rows = rows(&s);
        assert_eq!(rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["b.rs", "a.rs", "readme.md", "notes.txt"]);
        assert_eq!(rows.iter().map(|r| r.dir.as_str()).collect::<Vec<_>>(), ["", "src/", "docs/", "/tmp/"]);
        assert_eq!(rows.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), [
            "/work/demo/b.rs", "/work/demo/src/a.rs", "/work/demo/docs/readme.md", "/tmp/notes.txt",
        ]);
        assert!(rows[0].workspace_path.is_some() && rows[3].is_abs);
    }

    #[test]
    fn search_rows_keep_core_order_and_put_the_file_name_before_the_directory() {
        let mut s = state();
        let mut q = quick("caf");
        q.results = vec!["src/café.rs".into(), "docs/".into(), "中文.rs".into()];
        s.quick_open = Some(q);
        let rows = rows(&s);
        assert_eq!(rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["café.rs", "docs", "中文.rs"]);
        assert_eq!(rows.iter().map(|r| r.dir.as_str()).collect::<Vec<_>>(), ["src/", "", ""]);
        assert!(rows[1].is_dir);
        assert_eq!(rows[0].workspace_path.as_deref(), Some("src/café.rs"));
    }

    #[test]
    fn highlighting_matches_the_name_first_then_the_path_and_keeps_non_ascii_offsets() {
        let name = "café.rs";
        let h = highlight(name, "src/", "caf");
        let (a, b) = h.name[0];
        assert_eq!(&name[a..b], "caf");
        assert!(h.dir.is_empty());
        let h = highlight(name, "src/", "é");
        let (a, b) = h.name[0];
        assert_eq!(&name[a..b], "é");
        let dir = "src/";
        let h = highlight("a.rs", dir, "src/a");
        let (a, b) = h.dir[0];
        assert_eq!(&dir[a..b], "src/");
        let (a, b) = h.name[0];
        assert_eq!(&"a.rs"[a..b], "a");
        let cjk = "中文.rs";
        let h = highlight(cjk, "", "中");
        let (a, b) = h.name[0];
        assert_eq!(&cjk[a..b], "中");
        let h = highlight(cjk, "", "文");
        let (a, b) = h.name[0];
        assert_eq!(&cjk[a..b], "文");
    }

    #[test]
    fn path_queries_split_directories_and_complete_folders_with_a_slash() {
        assert_eq!(split_path_query("/tmp/fo"), PathQuery { dir: "/tmp/".into(), prefix: "fo".into() });
        assert_eq!(split_path_query("~/Doc"), PathQuery { dir: "~/".into(), prefix: "Doc".into() });
        assert_eq!(split_path_query("~"), PathQuery { dir: "~".into(), prefix: String::new() });
        assert_eq!(split_path_query("/"), PathQuery { dir: "/".into(), prefix: String::new() });
        let mut s = state();
        let mut q = quick("/tmp/fo");
        q.listing = Some(Listing { dir: "/tmp/".into(), entries: vec![
            FsEntry { name: "foo".into(), is_dir: true },
            FsEntry { name: "foo.txt".into(), is_dir: false },
            FsEntry { name: "bar".into(), is_dir: true },
        ] });
        s.quick_open = Some(q);
        let rows = rows(&s);
        assert_eq!(rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["foo", "foo.txt"]);
        assert!(rows[0].is_dir && !rows[1].is_dir);
        assert_eq!(rows[0].path, "/tmp/foo");
        assert_eq!(completion(&s).as_deref(), Some("/tmp/foo/"));
        s.quick_open.as_mut().unwrap().idx = 1;
        assert_eq!(completion(&s).as_deref(), Some("/tmp/foo.txt"));
        let mut q = quick("/tmp/foo.txt:12:3");
        q.listing = Some(Listing { dir: "/tmp/".into(), entries: vec![FsEntry { name: "foo.txt".into(), is_dir: false }] });
        s.quick_open = Some(q);
        assert_eq!(completion(&s).as_deref(), Some("/tmp/foo.txt:12:3"));
        assert_eq!(target_for("/tmp/foo.txt", "/tmp/foo.txt:12:3").line, Some(12));
    }

    #[test]
    fn line_suffix_splits_without_touching_literal_hash_or_percent_names() {
        assert_eq!(split_line_suffix("a.rs:12"), ("a.rs", Some(12), None));
        assert_eq!(split_line_suffix("a.rs:12:3"), ("a.rs", Some(12), Some(3)));
        assert_eq!(split_line_suffix("C:12"), ("C:12", None, None));
        assert_eq!(split_line_suffix("a:b"), ("a:b", None, None));
        assert_eq!(split_line_suffix("a#1%.txt:7"), ("a#1%.txt", Some(7), None));
        assert_eq!(split_line_suffix("100%.txt"), ("100%.txt", None, None));
        let target = target_for("src/a#1%.txt", "src/a#1%.txt:4:2");
        assert_eq!(target, Target { path: "src/a#1%.txt".into(), line: Some(4), col: Some(2) });
        assert_eq!(target_for("src/100%.txt", "song#1.rs").path, "src/100%.txt");
    }

    #[test]
    fn leading_gt_switches_to_the_command_palette_with_the_rest_of_the_text() {
        let mut s = state();
        s.quick_open = Some(quick(">git co"));
        let mut tx = Tx::default();
        on_change(&mut s, &mut tx);
        assert!(s.quick_open.as_ref().is_some_and(|q| q.handed));
        assert!(rows(&s).is_empty());
        let p = s.palette.as_ref().expect("palette opened");
        assert_eq!(p.query.text, "git co");
        assert_eq!(p.query.focus, "git co".len());
    }

    #[test]
    fn stale_search_recent_and_list_replies_are_dropped() {
        let mut s = state();
        let mut q = quick("x");
        q.results = vec!["keep.rs".into()];
        s.quick_open = Some(q);
        assert!(apply_search_reply(&mut s, 7, 2, Ok(json!({"paths": ["stale.rs"]}))).is_none());
        assert_eq!(s.quick_open.as_ref().unwrap().results, ["keep.rs"]);
        assert!(apply_search_reply(&mut s, 8, 3, Ok(json!({"paths": ["other.rs"]}))).is_none());
        assert_eq!(s.quick_open.as_ref().unwrap().results, ["keep.rs"]);
        assert!(apply_search_reply(&mut s, 7, 3, Ok(json!({"paths": ["fresh.rs"]}))).is_none());
        assert_eq!(s.quick_open.as_ref().unwrap().results, ["fresh.rs"]);
        apply_recent_reply(&mut s, 7, 1, Ok(json!({"files": [{"path": "/tmp/stale"}]})));
        assert!(!s.quick_open.as_ref().unwrap().recent_loaded);
        apply_recent_reply(&mut s, 7, 2, Ok(json!({"files": [{"path": "/tmp/new"}]})));
        assert_eq!(s.quick_open.as_ref().unwrap().recent[0].path, "/tmp/new");
        s.quick_open.as_mut().unwrap().query.text = "/tmp/a".into();
        assert!(apply_list_reply(&mut s, 7, 2, "/tmp/", Ok(json!({"entries": [{"name": "a", "kind": "file"}]}))).is_none());
        assert!(s.quick_open.as_ref().unwrap().listing.is_none());
    }

    #[test]
    fn untrusted_path_completion_shows_the_local_only_line_instead_of_results() {
        let mut s = state();
        let mut q = quick("/tmp/secret");
        q.listing = Some(Listing { dir: "/tmp/".into(), entries: vec![FsEntry { name: "secret".into(), is_dir: false }] });
        s.quick_open = Some(q);
        assert!(apply_list_reply(&mut s, 7, 3, "/tmp/", Err(ApiError {
            status: Some(403), code: Some("local_only".into()), message: "local only".into(), body: None,
        })).is_none());
        let q = s.quick_open.as_ref().unwrap();
        assert!(q.local_only);
        assert!(rows(&s).is_empty());
        assert_eq!(message(&s).as_deref(), Some(open_path::LOCAL_ONLY_NOTICE));
        assert!(empty_text(&s).is_none());
        let mut ok = quick("/tmp/x");
        ok.listing = None;
        s.quick_open = Some(ok);
        assert!(apply_list_reply(&mut s, 7, 3, "/tmp/", Ok(json!({"entries": [{"name": "x", "kind": "directory"}]}))).is_none());
        let rows = rows(&s);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].is_dir && rows[0].path == "/tmp/x");
        assert!(message(&s).is_none());
    }

    #[test]
    fn symbols_query_says_symbols_are_not_available_yet() {
        let mut s = state();
        s.quick_open = Some(quick("@main"));
        assert!(rows(&s).is_empty());
        assert_eq!(message(&s).as_deref(), Some("Symbols are not available yet"));
    }

    #[test]
    fn escape_closes_and_restores_the_recorded_focus() {
        let mut s = state();
        let mut q = quick("");
        q.prev_focus = Some("composer".into());
        s.quick_open = Some(q);
        let mut tx = Tx::default();
        let esc = KeyEvent { key: Key::Escape, mods: rune::Mods::default() };
        assert!(quick_open_key(&mut s, &esc, &mut tx));
        assert!(s.quick_open.is_none());
    }

    #[test]
    fn manifest_binds_quick_open_palette_and_preview_and_keeps_the_tui_keys() {
        use crate::commands::{all, binding_for, implemented};
        let key = |c: char, cmd: bool, shift: bool, ctrl: bool, text: bool| {
            let key = if text { Key::Text(c.to_string()) } else { Key::Command(c) };
            KeyEvent { key, mods: rune::Mods { cmd, ctrl, shift, ..rune::Mods::default() } }
        };
        let quick = all().iter().find(|c| c.id == "files.quick_open").expect("manifest command");
        assert_eq!(quick.clients, "rune");
        assert_eq!(quick.context, "global");
        assert_eq!(quick.key.as_deref(), Some("cmd+p"));
        assert!(implemented("files.quick_open"));
        assert_eq!(binding_for("global", &key('p', true, false, false, false)).map(|c| c.id.as_str()), Some("files.quick_open"));
        assert_eq!(binding_for("global", &key('p', true, false, true, true)).map(|c| c.id.as_str()), Some("files.quick_open"));
        assert_eq!(binding_for("global", &key('p', true, true, false, false)).map(|c| c.id.as_str()), Some("palette.open"));
        let m = crate::commands::manifest();
        let command = |id: &str| m["command"].as_array().unwrap().iter().find(|c| c["id"].as_str() == Some(id)).unwrap();
        assert_eq!(command("palette.open")["keys"]["tui"].as_str(), Some("ctrl+p"));
        assert_eq!(command("editor.preview")["keys"]["tui"].as_str(), Some("ctrl+shift+p"));
        assert_eq!(command("editor.preview")["keys"]["nsh"].as_str(), Some("cmd+shift+v"));
        assert_eq!(command("palette.open")["keys"]["nsh"].as_str(), Some("cmd+shift+p"));
    }

    fn project_state(root: &str) -> State {
        let mut s = state();
        s.model.apply_snapshot(&json!({"projects":[{"id":"p1","path":root}]}));
        s.project = Some("p1".into());
        s
    }

    #[test]
    fn compare_pick_uses_workspace_only_for_the_same_project_and_root() {
        let right = FileRef { project: "p1".into(), root: "/work/demo".into(), path: "src/right.rs".into() };
        let same = file_row(&file("src/a.rs"));
        assert_eq!(compare_pick(&same, &right), Some(ComparePick::Workspace("src/a.rs".into())));
        let other_project = file_row(&FileRef { project: "p2".into(), root: "/work/demo".into(), path: "src/b.rs".into() });
        assert_eq!(compare_pick(&other_project, &right), Some(ComparePick::Absolute("/work/demo/src/b.rs".into())));
        let other_worktree = file_row(&FileRef { project: "p1".into(), root: "/work/demo--wt".into(), path: "src/a.rs".into() });
        assert_eq!(compare_pick(&other_worktree, &right), Some(ComparePick::Absolute("/work/demo--wt/src/a.rs".into())));
        let host = file_row(&FileRef { project: open_path::HOST_PROJECT.into(), root: "/".into(), path: "tmp/x.txt".into() });
        assert_eq!(compare_pick(&host, &right), Some(ComparePick::Absolute("/tmp/x.txt".into())));

        let mut s = project_state("/work/demo");
        let mut q = quick("");
        q.recent_loaded = true;
        q.recent = vec![
            RecentEntry { project_id: Some("p1".into()), directory: Some("/work/demo--wt".into()), path: "src/wt.rs".into() },
            RecentEntry { project_id: Some("p1".into()), directory: Some("/work/demo".into()), path: "src/here.rs".into() },
        ];
        s.quick_open = Some(q);
        let empty = rows(&s);
        assert_eq!(compare_pick(&empty[0], &right), Some(ComparePick::Absolute("/work/demo--wt/src/wt.rs".into())));
        assert_eq!(compare_pick(&empty[1], &right), Some(ComparePick::Workspace("src/here.rs".into())));

        let mut q = quick("caf");
        q.results = vec!["src/search.rs".into()];
        s.quick_open = Some(q);
        let searched = rows(&s);
        assert_eq!(compare_pick(&searched[0], &right), Some(ComparePick::Workspace("src/search.rs".into())));
        let far = FileRef { project: "p1".into(), root: "/work/other".into(), path: "src/right.rs".into() };
        assert_eq!(compare_pick(&searched[0], &far), Some(ComparePick::Absolute("/work/demo/src/search.rs".into())));
    }

    #[test]
    fn rows_persist_across_a_keystroke_until_the_new_reply_replaces_them() {
        let mut s = project_state("/work/demo");
        let mut q = quick("ol");
        q.results = vec!["old.rs".into()];
        s.quick_open = Some(q);
        s.quick_open.as_mut().unwrap().query.text = "new".into();
        let planned = plan_query(&mut s);
        assert!(matches!(planned, Planned::Search(ref t) if t == "new"));
        let q = s.quick_open.as_ref().unwrap();
        assert!(q.searching);
        assert_eq!(q.results, ["old.rs"]);
        assert_eq!(rows(&s).iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["old.rs"]);
        assert!(empty_text(&s).is_none());
        let seq = q.seq;
        assert!(apply_search_reply(&mut s, 7, seq - 1, Ok(json!({"paths": ["stale.rs"]}))).is_none());
        assert_eq!(s.quick_open.as_ref().unwrap().results, ["old.rs"]);
        assert!(apply_search_reply(&mut s, 7, seq, Ok(json!({"paths": ["new.rs"]}))).is_none());
        assert_eq!(rows(&s).iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["new.rs"]);
        assert!(!s.quick_open.as_ref().unwrap().searching);
    }

    #[test]
    fn late_old_reply_never_replaces_newer_rows() {
        let mut s = project_state("/work/demo");
        let q = quick("ne");
        s.quick_open = Some(q);
        let _ = plan_query(&mut s);
        let old_seq = s.quick_open.as_ref().unwrap().seq;
        s.quick_open.as_mut().unwrap().query.text = "new".into();
        let _ = plan_query(&mut s);
        let new_seq = s.quick_open.as_ref().unwrap().seq;
        assert!(new_seq != old_seq);
        assert!(apply_search_reply(&mut s, 7, new_seq, Ok(json!({"paths": ["new.rs"]}))).is_none());
        assert!(apply_search_reply(&mut s, 7, old_seq, Ok(json!({"paths": ["old.rs"]}))).is_none());
        assert_eq!(s.quick_open.as_ref().unwrap().results, ["new.rs"]);
    }

    #[test]
    fn pending_enter_opens_the_new_top_result_not_the_old_one() {
        let mut s = project_state("/work/demo");
        let mut q = quick("ol");
        q.results = vec!["old.rs".into()];
        s.quick_open = Some(q);
        s.quick_open.as_mut().unwrap().query.text = "new".into();
        let _ = plan_query(&mut s);
        let seq = s.quick_open.as_ref().unwrap().seq;
        let mut tx = Tx::default();
        let enter = KeyEvent { key: Key::Enter, mods: rune::Mods::default() };
        assert!(quick_open_key(&mut s, &enter, &mut tx));
        assert_eq!(s.quick_open.as_ref().unwrap().pending_enter, Some(Place::Tab));
        assert!(apply_search_reply(&mut s, 7, seq - 1, Ok(json!({"paths": ["stale.rs"]}))).is_none());
        assert_eq!(s.quick_open.as_ref().unwrap().pending_enter, Some(Place::Tab));
        let activated = apply_search_reply(&mut s, 7, seq, Ok(json!({"paths": ["new.rs", "other.rs"]})));
        let (row, place) = activated.expect("pending Enter activates the first new row");
        assert_eq!(row.name, "new.rs");
        assert_eq!(place, Place::Tab);
        assert!(s.quick_open.as_ref().unwrap().pending_enter.is_none());
    }

    #[test]
    fn pending_enter_is_cancelled_by_further_edit_and_selection_move() {
        let mut s = project_state("/work/demo");
        let mut q = quick("ne");
        q.searching = true;
        q.results = vec!["old.rs".into()];
        s.quick_open = Some(q);
        let mut tx = Tx::default();
        let enter = KeyEvent { key: Key::Enter, mods: rune::Mods::default() };
        assert!(quick_open_key(&mut s, &enter, &mut tx));
        assert!(s.quick_open.as_ref().unwrap().pending_enter.is_some());
        let down = KeyEvent { key: Key::Down, mods: rune::Mods::default() };
        assert!(quick_open_key(&mut s, &down, &mut tx));
        assert!(s.quick_open.as_ref().unwrap().pending_enter.is_none());
        assert!(quick_open_key(&mut s, &enter, &mut tx));
        assert!(s.quick_open.as_ref().unwrap().pending_enter.is_some());
        s.quick_open.as_mut().unwrap().query.text = "new".into();
        let _ = plan_query(&mut s);
        let q = s.quick_open.as_ref().unwrap();
        assert!(q.pending_enter.is_none() && q.searching);
        let seq = q.seq;
        assert!(apply_search_reply(&mut s, 7, seq, Ok(json!({"paths": ["new.rs"]}))).is_none());
    }

    #[test]
    fn path_prefix_change_in_the_same_directory_sends_no_request() {
        let mut s = state();
        let mut q = quick("/tmp/h");
        q.listing = Some(Listing { dir: "/tmp/".into(), entries: vec![
            FsEntry { name: "home.rs".into(), is_dir: false },
            FsEntry { name: "hello.rs".into(), is_dir: false },
            FsEntry { name: "other".into(), is_dir: true },
        ] });
        s.quick_open = Some(q);
        let seq = s.quick_open.as_ref().unwrap().seq;
        s.quick_open.as_mut().unwrap().query.text = "/tmp/he".into();
        assert_eq!(plan_query(&mut s), Planned::None);
        let q = s.quick_open.as_ref().unwrap();
        assert_eq!(q.seq, seq);
        assert!(q.listing.is_some() && !q.loading && !q.searching);
        assert_eq!(rows(&s).iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["hello.rs"]);

        let mut pending = quick("/tmp/");
        pending.list_dir = Some("/tmp/".into());
        pending.loading = true;
        pending.seq = 5;
        s.quick_open = Some(pending);
        s.quick_open.as_mut().unwrap().query.text = "/tmp/f".into();
        assert_eq!(plan_query(&mut s), Planned::None);
        let q = s.quick_open.as_ref().unwrap();
        assert_eq!(q.seq, 5);
        assert!(q.loading && q.listing.is_none());

        let mut q = quick("/tmp/he");
        q.listing = Some(Listing { dir: "/tmp/".into(), entries: vec![FsEntry { name: "hello.rs".into(), is_dir: false }] });
        q.list_dir = Some("/tmp/".into());
        s.quick_open = Some(q);
        s.quick_open.as_mut().unwrap().query.text = "/etc/pa".into();
        assert_eq!(plan_query(&mut s), Planned::List("/etc/".into()));
        let q = s.quick_open.as_ref().unwrap();
        assert!(q.listing.is_none() && q.loading && q.list_dir.as_deref() == Some("/etc/"));
        assert!(rows(&s).is_empty());
        assert_eq!(empty_text(&s).as_deref(), Some("Loading…"));

        let mut q = quick("/etc/pa");
        q.listing = Some(Listing { dir: "/tmp/".into(), entries: vec![FsEntry { name: "passwd".into(), is_dir: false }] });
        s.quick_open = Some(q);
        assert!(rows(&s).is_empty(), "never show rows of a different directory");
    }
}
