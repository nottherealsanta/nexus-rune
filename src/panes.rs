//! The session switcher (⌘K) and the left sidebar's Files and Git panes, as NSH has them
//! (`nexus-nsh/src/ui/switcher.tsx`, `FilesTab` and `GitTab` in `sidebar.tsx`).

use std::collections::{HashMap, HashSet};

use rune::{Curve, Easing, El, Key, KeyEvent, ScrollSpec, TextEdit, Transition, Tx, col, el, row, text};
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
        let hits = r.ok().and_then(|v| v["hits"].as_array().cloned()).unwrap_or_default().iter().map(|h| (
            h.get("session_id").and_then(Value::as_str).unwrap_or_default().to_owned(),
            h.get("snippet").and_then(Value::as_str).unwrap_or_default().to_owned(),
        )).collect();
        sw.hits = Some((q, hits));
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
    let footer = row().w_full().px(16.0).py(10.0).justify_between()
        .child(text("tab scope · ↑↓ move · enter run · esc close").font(META).color(t.muted))
        .child(text(if rows.is_empty() { String::new() } else { format!("{} of {}", idx + 1, rows.len()) }).font(META).color(t.muted));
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

#[derive(Clone, Debug)]
pub struct FileEntry {
    pub name: String,
    pub dir: bool,
    pub git_status: Option<String>,
    pub ignored: bool,
}

#[derive(Default)]
pub struct Files {
    pub project: Option<String>,
    pub dirs: HashMap<String, Result<Vec<FileEntry>, String>>,
    pub expanded: HashSet<String>,
    pub selected: Option<String>,
}

pub fn load_dir(s: &mut State, dir: String) {
    let Some(project) = s.project.clone() else { return };
    if s.files.project.as_deref() != Some(project.as_str()) {
        s.files = Files { project: Some(project.clone()), ..Files::default() };
    }
    let mut path = format!("/api/project/{project}/files?path={}", encode(&dir));
    if let Some(sid) = s.model.selected() { path.push_str(&format!("&session={sid}")); }
    net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
        if s.files.project.as_deref() != Some(project.as_str()) { return; }
        let listing = r.map(|v| v["entries"].as_array().into_iter().flatten().map(|e| FileEntry {
            name: e.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(),
            dir: e.get("kind").and_then(Value::as_str) == Some("directory"),
            git_status: e.get("git_status").and_then(Value::as_str).map(str::to_owned),
            ignored: e.get("ignored").and_then(Value::as_bool).unwrap_or(false),
        }).filter(|e| e.name != ".git").collect());
        s.files.dirs.insert(dir, listing);
    });
}

fn press_file(s: &mut State, path: String, dir: bool) {
    s.files.selected = Some(path.clone());
    if !dir { crate::layout::open(s, crate::layout::Tab::File(crate::editor::file_ref(s, &path))); return; }
    if !s.files.expanded.remove(&path) {
        s.files.expanded.insert(path.clone());
        if !s.files.dirs.contains_key(&path) { load_dir(s, path); }
    }
}

pub fn files_pane(s: &State, t: &Tokens) -> El {
    let project = s.project.as_ref().and_then(|p| s.model.projects.get(p));
    let mut head = row().key("files-head").w_full().px(8.0).pb(8.0).gap(8.0).center_y()
        .child(text(project.map_or("Files".to_owned(), |p| p.name.clone())).font(BASE_MED).color(t.text).truncate().grow(1.0).shrink().min_w(0.0));
    if let Some(b) = project.and_then(|p| s.branch_of(&p.id, &p.path)) { head = head.child(text(format!("⌥ {b}")).font(META).color(t.muted)); }
    let mut list = col().w_full().padding(8.0).child(head);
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
                let r = row().key(path.clone()).w_full().h(28.0).pl(8.0 + depth as f32 * 16.0).pr(8.0).gap(6.0).center_y().radius(3.0).role("button").focusable(true).label(entry.name.clone())
                    .child(el().w(14.0).center().child(text(fold).font(BASE).color(t.muted)))
                    .child(text(entry.name.clone()).font(if entry.dir { BASE_MED } else { BASE })
                        .color(if entry.ignored && !entry.dir { t.faint } else { t.text }).truncate().grow(1.0).shrink().min_w(0.0))
                    .child(el().w(16.0).child(text(status.map(String::from).unwrap_or_default()).font(BASE_MED).color(tone)))
                    .on_press(move |s: &mut State| press_file(s, p.clone(), d));
                list = list.child(if sel { r.fill(t.row_selected) } else { r.hover_fill(t.hover) });
            }
        }
    }
    col().key("list").w_full().h_full().scroll(ScrollSpec::default()).focusable(true).child(list).scroll_bar_styled(crate::theme::scroll_style(t))
}

fn walk<'a>(f: &'a Files, dir: &str, depth: usize, out: &mut Vec<(String, usize, &'a FileEntry)>) {
    let Some(listing) = f.dirs.get(dir) else { return };
    let Ok(entries) = listing else { return };
    for e in entries {
        let path = if dir.is_empty() { e.name.clone() } else { format!("{dir}/{}", e.name) };
        let open = e.dir && f.expanded.contains(&path);
        out.push((path.clone(), depth, e));
        if open { walk(f, &path, depth + 1, out); }
    }
}

// ----------------------------------------------------------------------------------------------- git

#[derive(Clone, Debug)]
pub struct GitChange {
    pub path: String,
    pub status: String,
    pub staged: bool,
    pub unstaged: bool,
    pub added: u64,
    pub removed: u64,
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
    /// The checkout's branches and the remote a first push would set as upstream (`GET …/git`).
    pub branches: Vec<crate::git_actions::Branch>,
    pub push_upstream: Option<(String, String)>,
}

const GROUPS: [&str; 3] = ["Staged", "Unstaged", "Untracked"];

fn in_group(c: &GitChange, g: &str) -> bool {
    match g {
        "Staged" => c.staged,
        "Untracked" => c.status == "??",
        _ => c.status != "??" && c.unstaged,
    }
}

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
                .on_press_tx(move |s: &mut State, tx: &mut Tx| crate::commands::run(s, id, tx));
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
                        .on_press_tx(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "git.switch", tx))))
                .child(row().key("git-actions").w_full().px(8.0).pb(8.0).gap(2.0).flex_wrap()
                    .child(act("Commit", "git.commit")).child(act("New branch", "git.branch_create"))
                    .child(act("Fetch", "git.fetch")).child(act("Pull", "git.pull")).child(act("Push", "git.push"))
                    .child(act("Discard", "git.discard")));
            if changes.is_empty() {
                c = c.child(text(ui_text("git.empty", &[])).font(META).color(t.muted).px(8.0).key("empty"));
            } else {
                let (added, removed): (u64, u64) = changes.iter().fold((0, 0), |a, x| (a.0 + x.added, a.1 + x.removed));
                let n = changes.len();
                let count = |g: &str| changes.iter().filter(|x| in_group(x, g)).count().to_string();
                let summary = ui_text(if n == 1 { "git.summary.one" } else { "git.summary.many" },
                    &[("files", n.to_string()), ("added", added.to_string()), ("removed", removed.to_string())]);
                c = c.child(text(summary).font(BASE).color(t.text).px(8.0).key("summary"))
                    .child(text(ui_text("git.groups", &[("staged", count("Staged")), ("unstaged", count("Unstaged")), ("untracked", count("Untracked"))]))
                        .font(META).color(t.muted).px(8.0).pb(8.0).key("groups"));
                // Changes by top-level folder (`./` for root files), sorted by name.
                let mut folders: Vec<(String, Vec<&GitChange>)> = Vec::new();
                for ch in changes {
                    let name = ch.path.find('/').map_or("./".to_owned(), |i| ch.path[..=i].to_owned());
                    match folders.iter_mut().find(|f| f.0 == name) { Some(f) => f.1.push(ch), None => folders.push((name, vec![ch])) }
                }
                folders.sort_by(|a, b| a.0.cmp(&b.0));
                for (name, files) in folders {
                    let open = s.git.open.contains(&name);
                    let key = name.clone();
                    c = c.child(row().key(format!("folder-{name}")).w_full().h(28.0).px(8.0).gap(8.0).center_y().radius(3.0).hover_fill(t.hover).role("button")
                        .child(text(if open { "▾" } else { "▸" }).font(META).color(t.muted))
                        .child(text(name.clone()).font(BASE).color(t.secondary))
                        .child(text(files.len().to_string()).font(META).color(t.muted))
                        .on_press(move |s: &mut State| { if !s.git.open.remove(&key) { s.git.open.insert(key.clone()); } }));
                    if !open { continue; }
                    for g in GROUPS {
                        for ch in files.iter().filter(|x| in_group(x, g)) {
                            let mark = match g { "Staged" => ch.status.chars().next(), "Untracked" => Some('?'), _ => ch.status.chars().nth(1) }.unwrap_or(' ');
                            let (open_path, act_path) = (ch.path.clone(), ch.path.clone());
                            let action = if g == "Staged" { "unstage" } else { "stage" };
                            let selected = s.git.selected.as_deref() == Some(ch.path.as_str());
                            c = c.child(row().key(format!("{g}-{}", ch.path)).w_full().h(28.0).pl(20.0).pr(4.0).gap(8.0).center_y().radius(3.0).fill(if selected { t.row_selected } else { t.panel }).hover_fill(t.hover)
                                .role("button").focusable(true).label(format!("Open diff of {}", ch.path))
                                .child(el().w(12.0).center().child(text(mark.to_string()).font(META).color(t.muted)))
                                .child(text(ch.path.clone()).font(BASE).color(t.secondary).truncate_middle().grow(1.0).shrink().min_w(0.0))
                                .child(el().key("act").size(22.0, 22.0).center().radius(3.0).hover_fill(t.row_selected).role("button").label(crate::rows::capitalise(action)).help(crate::rows::capitalise(action))
                                    .child(text(if action == "stage" { "+" } else { "−" }).font(BASE).color(t.muted))
                                    .on_press(move |s: &mut State| git_action(s, action, act_path.clone())))
                                .on_press(move |s: &mut State| { s.git.selected = Some(open_path.clone()); crate::layout::open(s, crate::layout::Tab::Diff(open_path.clone(), s.git.worktree.clone())); }));
                        }
                    }
                }
            }
        }
    }
    col().key("list").w_full().h_full().scroll(ScrollSpec::default()).focusable(true).child(c).scroll_bar_styled(crate::theme::scroll_style(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_matches_in_order() {
        assert!(fuzzy("brv", "Build Nexus Rune Variants"));
        assert!(!fuzzy("vrb", "Build Nexus Rune Variants"));
        assert!(fuzzy("", "x"));
    }
}
