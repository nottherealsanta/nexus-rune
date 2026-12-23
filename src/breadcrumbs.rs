//! Breadcrumb path headers for source and media tabs (plan 25/08): the folders from the workspace
//! root (or `~`/`/` for host files) to the file, each a dropdown listing the entries beside it.

use std::collections::HashMap;

use rune::{Color, El, Key, KeyEvent, Tx, col, el, row, text};
use serde_json::Value;

use crate::app::State;
use crate::layout::FileRef;
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, META, MONO};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crumb {
    pub label: String,
    pub folder: bool,
    /// Workspace: the path relative to the root. Host: `~`- or `/`-anchored path.
    pub path: String,
    /// The `~` or `/` segment for host files (clicking it lists that root).
    pub root_anchor: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trail {
    pub host: bool,
    pub crumbs: Vec<Crumb>,
}

fn is_host_file(file: &FileRef) -> bool {
    crate::open_path::is_host(file) || file.project == "local"
}

/// Segments from the root to the file. Workspace and worktree paths are relative to their root;
/// host files start at `~` when under the home directory and `/` otherwise.
pub fn build(file: &FileRef, home: &str) -> Trail {
    if is_host_file(file) {
        let abs = crate::open_path::absolute(file);
        let home = home.trim_end_matches('/');
        let (base, rest) = if !home.is_empty() && abs != home && abs.starts_with(&format!("{home}/")) {
            ("~".to_owned(), abs[home.len() + 1..].to_owned())
        } else {
            ("/".to_owned(), abs.trim_start_matches('/').to_owned())
        };
        let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
        let mut crumbs = vec![Crumb { label: base.clone(), folder: true, path: base.clone(), root_anchor: true }];
        let mut path = base;
        for (i, part) in parts.iter().enumerate() {
            path = join_dir(&path, part);
            let folder = i + 1 < parts.len();
            crumbs.push(Crumb { label: (*part).to_owned(), folder, path: path.clone(), root_anchor: false });
        }
        return Trail { host: true, crumbs };
    }
    let parts: Vec<&str> = file.path.trim_matches('/').split('/').filter(|p| !p.is_empty()).collect();
    let mut crumbs = Vec::new();
    let mut path = String::new();
    for (i, part) in parts.iter().enumerate() {
        path = join_dir(&path, part);
        crumbs.push(Crumb {
            label: (*part).to_owned(),
            folder: i + 1 < parts.len(),
            path: path.clone(),
            root_anchor: false,
        });
    }
    Trail { host: false, crumbs }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Crumb(usize),
    Ellipsis,
}

/// Fit `n` crumbs into `room` displayed pieces (the ellipsis takes one piece). The first and last
/// breadcrumbs stay; the middle collapses into `…`, and the file (the last crumb) is always shown.
pub fn collapse(n: usize, room: usize) -> Vec<Slot> {
    if n == 0 { return Vec::new(); }
    if room <= 1 { return vec![Slot::Crumb(n - 1)]; }
    if n <= room { return (0..n).map(Slot::Crumb).collect(); }
    if room == 2 { return vec![Slot::Ellipsis, Slot::Crumb(n - 1)]; }
    let mut out = vec![Slot::Crumb(0), Slot::Ellipsis];
    let tail = room - 3;
    for i in (n - 1 - tail)..(n - 1) { out.push(Slot::Crumb(i)); }
    out.push(Slot::Crumb(n - 1));
    out
}

/// The directory to browse and the entry to mark when the crumb at `crumb` is clicked.
pub fn anchor_listing(crumb: &Crumb, host: bool) -> (String, String) {
    if crumb.root_anchor {
        return (crumb.path.clone(), String::new());
    }
    let parent = match crumb.path.rsplit_once('/') {
        Some((p, _)) if !p.is_empty() => p.to_owned(),
        Some(_) => if host { "/".into() } else { String::new() },
        None => if host { "~".into() } else { String::new() },
    };
    (parent, crumb.label.clone())
}

/// Join a directory and a child name in either the workspace-relative or host-absolute namespace.
pub fn join_dir(dir: &str, name: &str) -> String {
    match dir {
        "" => name.to_owned(),
        "/" => format!("/{name}"),
        "~" => format!("~/{name}"),
        _ => format!("{}/{}", dir.trim_end_matches('/'), name),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
}

/// Parse a project or host directory listing (`entries[{name, kind}]`), skipping `.git`.
pub fn parse_entries(value: &Value) -> Vec<Entry> {
    value.get("entries").and_then(Value::as_array).into_iter().flatten().filter_map(|e| {
        let name = e.get("name")?.as_str()?.to_owned();
        if name.is_empty() || name == ".git" { return None; }
        let is_dir = e.get("kind").and_then(Value::as_str) == Some("directory");
        Some(Entry { name, is_dir })
    }).collect()
}

/// Folders first, then names in case-insensitive order with a stable tie-break.
pub fn sort_entries(mut entries: Vec<Entry>) -> Vec<Entry> {
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir)
        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        .then_with(|| a.name.cmp(&b.name)));
    entries
}

#[derive(Clone, Debug)]
pub struct Open {
    pub group: u32,
    pub file: FileRef,
    pub host: bool,
    pub anchor: usize,
    /// Window point of the click, so the dropdown sits under the segment.
    pub at: (f32, f32),
    /// Workspace-relative or host path of the directory currently listed.
    pub browse: String,
    /// The entry in `browse` that matches the clicked crumb (empty while drilling into children).
    pub current: String,
    pub request: u64,
    pub entries: Vec<Entry>,
    pub idx: usize,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct Breadcrumbs {
    pub open: Option<Open>,
    pub seq: u64,
    /// Measured width of each file header's breadcrumb row, so short headers collapse early.
    pub widths: HashMap<String, f32>,
}

impl Breadcrumbs {
    pub fn next_request(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// Accept a listing reply only when it answers the open dropdown's current request and folder.
    pub fn apply(&mut self, request: u64, browse: &str, result: Result<Vec<Entry>, String>) -> bool {
        let Some(open) = self.open.as_mut() else { return false; };
        if open.request != request || open.browse != browse { return false; }
        open.loading = false;
        match result {
            Ok(entries) => {
                open.entries = sort_entries(entries);
                open.idx = 0;
                open.error = None;
            }
            Err(message) => {
                open.entries.clear();
                open.idx = 0;
                open.error = Some(message);
            }
        }
        true
    }
}

fn listing_query(s: &State, file: &FileRef, dir: &str, host: bool) -> String {
    if host {
        return format!("/api/fs/list?path={}", crate::panes::encode(dir));
    }
    let mut query = format!("/api/project/{}/files?path={}", crate::panes::encode(&file.project), crate::panes::encode(dir));
    let root = file.root.trim_end_matches('/');
    let project_root = s.model.projects.get(&file.project).map(|p| p.path.trim_end_matches('/'));
    if project_root != Some(root)
        && let Some(session) = crate::editor::session_for_root(s, &file.project, root)
    {
        query.push_str(&format!("&session={session}"));
    }
    query
}

fn send_list(s: &mut State, request: u64, file: FileRef, host: bool, browse: String) {
    let query = listing_query(s, &file, &browse, host);
    let wanted = browse.clone();
    net::send_detailed(&s.handle, "GET", query, None, move |s: &mut State, r, _| {
        let result = match r {
            Ok(value) => Ok(parse_entries(&value)),
            Err(e) if e.code.as_deref() == Some("local_only") || e.status == Some(403) => Err(crate::open_path::LOCAL_ONLY_NOTICE.to_owned()),
            Err(e) => Err(format!("Could not list {wanted}: {e}")),
        };
        if s.breadcrumbs.apply(request, &wanted, result) { s.model.bump(); }
    });
}

fn open_at(s: &mut State, group: u32, file: &FileRef, anchor: usize, at: (f32, f32)) {
    let trail = build(file, &s.home);
    let Some(crumb) = trail.crumbs.get(anchor).cloned() else { return };
    let (browse, current) = anchor_listing(&crumb, trail.host);
    let request = s.breadcrumbs.next_request();
    s.breadcrumbs.open = Some(Open {
        group, file: file.clone(), host: trail.host, anchor, at,
        browse: browse.clone(), current, request,
        entries: Vec::new(), idx: 0, loading: true, error: None,
    });
    send_list(s, request, file.clone(), trail.host, browse);
    s.model.bump();
}

fn choose(s: &mut State, tx: &mut Tx, entry: Entry) {
    let Some(open) = s.breadcrumbs.open.clone() else { return };
    let next = join_dir(&open.browse, &entry.name);
    if entry.is_dir {
        let request = s.breadcrumbs.next_request();
        if let Some(o) = s.breadcrumbs.open.as_mut() {
            o.browse = next.clone();
            o.current.clear();
            o.entries.clear();
            o.idx = 0;
            o.loading = true;
            o.error = None;
            o.request = request;
        }
        send_list(s, request, open.file, open.host, next);
        return;
    }
    let target = if open.host {
        next
    } else {
        let child = FileRef { project: open.file.project, root: open.file.root, path: next };
        crate::open_path::absolute(&child)
    };
    s.breadcrumbs.open = None;
    crate::layout::focus_group(s, open.group);
    crate::open_path::open(s, tx, crate::open_path::Target { path: target, line: None, col: None }, crate::open_path::Place::Preview);
}

/// Keyboard handling for the open dropdown: arrows move, Enter chooses, Esc closes.
pub fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.breadcrumbs.open.is_none() { return false; }
    if s.palette.is_some() || s.quick_open.is_some() || s.confirm.is_some() || s.switcher.is_some() || s.picker.is_some() {
        return false;
    }
    match ev.key {
        Key::Escape => {
            s.breadcrumbs.open = None;
            s.model.bump();
            true
        }
        Key::Down if !ev.mods.alt && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.shift => {
            if let Some(o) = s.breadcrumbs.open.as_mut() {
                if !o.entries.is_empty() { o.idx = (o.idx + 1).min(o.entries.len() - 1); }
            }
            s.model.bump();
            true
        }
        Key::Up if !ev.mods.alt && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.shift => {
            if let Some(o) = s.breadcrumbs.open.as_mut() { o.idx = o.idx.saturating_sub(1); }
            s.model.bump();
            true
        }
        Key::Enter if !ev.mods.alt && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.shift => {
            let entry = s.breadcrumbs.open.as_ref().and_then(|o| {
                let n = o.entries.len();
                (n > 0).then(|| o.entries[o.idx.min(n - 1)].clone())
            });
            if let Some(entry) = entry {
                choose(s, tx, entry);
                s.model.bump();
            }
            true
        }
        _ => false,
    }
}

fn label_width(label: &str) -> f32 {
    label.chars().count() as f32 * 7.2 + 8.0
}

fn fit(crumbs: &[Crumb], avail: f32) -> Vec<Slot> {
    let n = crumbs.len();
    if n == 0 { return Vec::new(); }
    let width = |slots: &[Slot]| -> f32 {
        let pieces: f32 = slots.iter().map(|s| match s {
            Slot::Crumb(i) => label_width(&crumbs[*i].label),
            Slot::Ellipsis => 18.0,
        }).sum();
        pieces + slots.len().saturating_sub(1) as f32 * 8.0
    };
    for room in (1..=n).rev() {
        let slots = collapse(n, room);
        if width(&slots) <= avail { return slots; }
    }
    vec![Slot::Crumb(n - 1)]
}

/// The path replaced by the breadcrumb row in a source or media header.
pub fn header(s: &State, group: u32, file: &FileRef, window_w: f32, t: &Tokens) -> El {
    let id = file.id();
    let trail = build(file, &s.home);
    let avail = s.breadcrumbs.widths.get(&id).copied().unwrap_or((window_w * 0.45).max(120.0));
    let slots = fit(&trail.crumbs, avail);
    let mut bar = row().key("crumbs").gap(2.0).center_y().grow(1.0).shrink().min_w(0.0);
    let measure = id.clone();
    bar = bar.on_layout(move |s: &mut State, rect: [f32; 4]| {
        let w = rect[2];
        if w > 1.0 && (s.breadcrumbs.widths.get(&measure).copied().unwrap_or(-1.0) - w).abs() > 0.5 {
            s.breadcrumbs.widths.insert(measure.clone(), w);
            s.model.bump();
        }
    });
    for (pos, slot) in slots.iter().enumerate() {
        if pos > 0 {
            bar = bar.child(text("›").font(MONO).color(t.muted));
        }
        match slot {
            Slot::Ellipsis => {
                bar = bar.child(text("…").font(MONO).color(t.muted).key("crumb-ellipsis"));
            }
            Slot::Crumb(index) => {
                let i = *index;
                let Some(crumb) = trail.crumbs.get(i).cloned() else { continue };
                let target = file.clone();
                bar = bar.child(el().key(format!("crumb-{i}")).h(26.0).px(4.0).center().radius(3.0)
                    .role("button").label(crumb.label.clone()).hover_fill(t.hover)
                    .child(text(crumb.label.clone()).font(MONO).color(t.secondary))
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        let at = tx.press_point().map_or((32.0, 80.0), |p| (p.window_x, p.window_y + 10.0));
                        open_at(s, group, &target, i, at);
                        tx.focus("crumbs-menu", true);
                    }));
            }
        }
    }
    bar
}

/// The open breadcrumb dropdown, drawn above the shell as an anchored overlay.
pub fn dropdown(s: &State, t: &Tokens, window: (f32, f32), layer: &mut Vec<El>) {
    let Some(open) = &s.breadcrumbs.open else { return };
    const WIDTH: f32 = 280.0;
    const ITEM_H: f32 = 28.0;
    const MAX_H: f32 = 320.0;
    let mut list = col().key("crumbs-menu").gap(1.0).padding(4.0).radius(4.0).fill(t.raised).border(1.0, t.border_strong)
        .focusable(true).on_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| on_key(s, ev, tx));
    if open.loading {
        list = list.child(text("Loading…").font(BASE).color(t.muted).px(10.0).py(8.0));
    } else if let Some(error) = &open.error {
        list = list.child(text(error.clone()).font(BASE).color(t.error).px(10.0).py(8.0).wrap());
    } else if open.entries.is_empty() {
        list = list.child(text("Empty folder").font(BASE).color(t.muted).px(10.0).py(8.0));
    } else {
        let idx = open.idx.min(open.entries.len() - 1);
        let mut items = col().w_full().gap(1.0);
        for (i, entry) in open.entries.iter().enumerate() {
            let selected = i == idx;
            let current = !open.current.is_empty() && entry.name == open.current;
            let mut r = row().key(format!("crumb-entry-{i}")).w_full().h(ITEM_H).px(10.0).gap(6.0).center_y().radius(3.0)
                .role("button").label(if current { format!("{} (current)", entry.name) } else { entry.name.clone() })
                .fill(if selected { t.row_selected } else { Color::TRANSPARENT }).hover_fill(t.hover);
            if entry.is_dir {
                r = r.child(text("▸").font(BASE).color(t.muted).w(10.0));
            } else {
                r = r.child(el().w(10.0));
            }
            r = r.child(text(entry.name.clone()).font(BASE).color(if current { t.accent } else { t.text }).grow(1.0).shrink().min_w(0.0).truncate_middle());
            if current { r = r.child(text("✓").font(META).color(t.accent)); }
            let chosen = entry.clone();
            items = items.child(r.on_press(move |s: &mut State, tx: &mut Tx| {
                choose(s, tx, chosen.clone());
                s.model.bump();
            }));
        }
        // Cap the visible list without losing the keyboard selection: the scroll view keeps focus on the selected row.
        let scroll = if open.entries.len() > 10 {
            col().w_full().gap(1.0).max_h(MAX_H).scroll(rune::ScrollSpec::default()).child(items)
        } else {
            items
        };
        list = list.child(scroll);
    }
    let height = ((open.entries.len().max(1) as f32) * (ITEM_H + 1.0) + 8.0).min(MAX_H + 8.0);
    let x = open.at.0.min(window.0 - WIDTH - 8.0).max(8.0);
    let y = open.at.1.min(window.1 - height - 8.0).max(8.0);
    layer.push(el().key("crumbs-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut State| { s.breadcrumbs.open = None; s.model.bump(); })
        .on_secondary_press(|s: &mut State, _, _| { s.breadcrumbs.open = None; s.model.bump(); })
        .child(list.w(WIDTH).absolute(x, y)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_path::HOST_PROJECT;

    fn workspace(project: &str, root: &str, path: &str) -> FileRef {
        FileRef { project: project.into(), root: root.into(), path: path.into() }
    }

    fn labels(trail: &Trail) -> Vec<&str> {
        trail.crumbs.iter().map(|c| c.label.as_str()).collect()
    }

    #[test]
    fn segments_build_for_workspace_worktree_host_root_and_non_ascii() {
        let ws = build(&workspace("p1", "/src/app", "src/editor/tabs.rs"), "/Users/santa");
        assert!(!ws.host);
        assert_eq!(labels(&ws), ["src", "editor", "tabs.rs"]);
        assert_eq!(ws.crumbs.iter().map(|c| c.folder).collect::<Vec<_>>(), [true, true, false]);
        assert_eq!(ws.crumbs.last().unwrap().path, "src/editor/tabs.rs");

        let wt = build(&workspace("p1", "/src/app/.worktrees/feature", "docs/notes/todo.md"), "/Users/santa");
        assert!(!wt.host);
        assert_eq!(labels(&wt), ["docs", "notes", "todo.md"]);
        assert_eq!(wt.crumbs[1].path, "docs/notes");

        let root_file = build(&workspace("p1", "/src/app", "README.md"), "/Users/santa");
        assert_eq!(labels(&root_file), ["README.md"]);
        assert!(!root_file.crumbs[0].folder);

        let home_host = build(&FileRef { project: HOST_PROJECT.into(), root: "/Users/santa/repos".into(), path: "note.md".into() }, "/Users/santa");
        assert!(home_host.host);
        assert_eq!(labels(&home_host), ["~", "repos", "note.md"]);
        assert_eq!(home_host.crumbs[0].path, "~");
        assert_eq!(home_host.crumbs[1].path, "~/repos");
        assert_eq!(home_host.crumbs[2].path, "~/repos/note.md");
        assert!(home_host.crumbs[0].root_anchor);

        let root_host = build(&FileRef { project: HOST_PROJECT.into(), root: "/tmp/outside".into(), path: "x.rs".into() }, "/Users/santa");
        assert_eq!(labels(&root_host), ["/", "tmp", "outside", "x.rs"]);
        assert_eq!(root_host.crumbs[0].path, "/");
        assert_eq!(root_host.crumbs[2].path, "/tmp/outside");

        let top = build(&FileRef { project: HOST_PROJECT.into(), root: "/".into(), path: "top.txt".into() }, "/Users/santa");
        assert_eq!(labels(&top), ["/", "top.txt"]);

        let non_ascii = build(&workspace("p1", "/src/项目", "文档/日本語ファイル.rs"), "/Users/santa");
        assert_eq!(labels(&non_ascii), ["文档", "日本語ファイル.rs"]);
    }

    #[test]
    fn clicked_segments_list_their_parent_or_root() {
        let ws = build(&workspace("p1", "/w", "src/ui/editor.rs"), "/Users/santa");
        assert_eq!(anchor_listing(&ws.crumbs[0], false), ("".into(), "src".into()));
        assert_eq!(anchor_listing(&ws.crumbs[2], false), ("src/ui".into(), "editor.rs".into()));
        let host = build(&FileRef { project: HOST_PROJECT.into(), root: "/Users/santa/repo".into(), path: "a.rs".into() }, "/Users/santa");
        assert_eq!(anchor_listing(&host.crumbs[0], true), ("~".into(), String::new()));
        assert_eq!(anchor_listing(&host.crumbs[2], true), ("~/repo".into(), "a.rs".into()));
        assert_eq!(join_dir("", "src"), "src");
        assert_eq!(join_dir("~", "repo"), "~/repo");
        assert_eq!(join_dir("/", "tmp"), "/tmp");
    }

    #[test]
    fn collapse_keeps_the_file_and_hides_middle_segments() {
        assert_eq!(collapse(3, 3), [Slot::Crumb(0), Slot::Crumb(1), Slot::Crumb(2)]);
        assert_eq!(collapse(3, 5), [Slot::Crumb(0), Slot::Crumb(1), Slot::Crumb(2)]);
        assert_eq!(collapse(6, 3), [Slot::Crumb(0), Slot::Ellipsis, Slot::Crumb(5)]);
        assert_eq!(collapse(6, 4), [Slot::Crumb(0), Slot::Ellipsis, Slot::Crumb(4), Slot::Crumb(5)]);
        assert_eq!(collapse(6, 2), [Slot::Ellipsis, Slot::Crumb(5)]);
        assert_eq!(collapse(6, 1), [Slot::Crumb(5)]);
        assert_eq!(collapse(0, 4), Vec::<Slot>::new());
        for room in 1..=7 {
            let got = collapse(7, room);
            assert_eq!(got.last(), Some(&Slot::Crumb(6)), "the file name always stays visible at room {room}");
            assert!(got.len() <= room.max(1));
        }
    }

    #[test]
    fn fit_collapses_by_measured_width_and_keeps_the_file() {
        let trail = build(&workspace("p1", "/w", "a/very/long/folder/chain/file.rs"), "/Users/santa");
        let slots = fit(&trail.crumbs, 140.0);
        assert!(slots.contains(&Slot::Ellipsis));
        assert_eq!(slots.last(), Some(&Slot::Crumb(trail.crumbs.len() - 1)));
        let all = fit(&trail.crumbs, 2000.0);
        assert_eq!(all.len(), trail.crumbs.len());
    }

    #[test]
    fn entries_parse_sort_folders_first_and_keep_their_kind() {
        let value = serde_json::json!({"entries": [
            {"name": "zeta.txt", "kind": "file"},
            {"name": "Beta", "kind": "directory"},
            {"name": ".git", "kind": "directory"},
            {"name": "alpha", "kind": "directory"},
            {"name": "a.txt", "kind": "file"},
        ]});
        let sorted = sort_entries(parse_entries(&value));
        assert_eq!(sorted.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["alpha", "Beta", "a.txt", "zeta.txt"]);
        assert_eq!(sorted.iter().map(|e| e.is_dir).collect::<Vec<_>>(), [true, true, false, false]);
    }

    #[test]
    fn stale_listing_replies_are_dropped() {
        let mut b = Breadcrumbs::default();
        b.open = Some(Open {
            group: 1, file: workspace("p1", "/w", "src/a.rs"), host: false, anchor: 0, at: (10.0, 20.0),
            browse: "src".into(), current: "a.rs".into(), request: 2,
            entries: Vec::new(), idx: 0, loading: true, error: None,
        });
        assert!(!b.apply(1, "src", Ok(vec![Entry { name: "old".into(), is_dir: false }])));
        assert!(!b.apply(2, "other", Ok(vec![Entry { name: "wrong dir".into(), is_dir: false }])));
        assert!(b.open.as_ref().unwrap().entries.is_empty());
        assert!(b.apply(2, "src", Ok(vec![
            Entry { name: "z.rs".into(), is_dir: false },
            Entry { name: "lib".into(), is_dir: true },
        ])));
        let open = b.open.as_ref().unwrap();
        assert_eq!(open.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["lib", "z.rs"]);
        assert!(!open.loading);
        // A later request for a drilled folder drops the old folder's reply too.
        b.open.as_mut().unwrap().request = 3;
        assert!(!b.apply(2, "src", Ok(vec![Entry { name: "stale".into(), is_dir: false }])));
        assert_eq!(b.open.as_ref().unwrap().entries.len(), 2);
        b.open = None;
        assert!(!b.apply(3, "src", Ok(Vec::new())));
    }
}
