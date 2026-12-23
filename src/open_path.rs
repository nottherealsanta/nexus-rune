//! One path opener shared by Quick Open and links (plans/25 02 and 04), plus Core-host file tabs.
//! Targets are absolute, `~/...`, or relative to the focused Files root; `/api/fs/stat` decides
//! whether a path is a workspace file/folder, a host file/folder, missing, or untrusted.

use rune::Tx;
use serde_json::{Value, json};

use crate::app::State;
use crate::layout::{FileDoc, FileInfo, FileRef, Tab};
use crate::net;

pub const HOST_PROJECT: &str = "host";
pub const LOCAL_ONLY_NOTICE: &str = "This only works on the machine Core runs on";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place { Preview, Tab, Side }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub path: String,
    pub line: Option<u32>,
    pub col: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { File, Directory, Other }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub project_id: String,
    pub directory: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stat {
    pub path: String,
    pub kind: Kind,
    pub mime: Option<String>,
    pub size: Option<u64>,
    pub editable: bool,
    pub too_large: bool,
    pub project: Option<Project>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteError {
    LocalOnly,
    NotFound(String),
    Other(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    OpenTab { project: String, root: String, path: String },
    RevealWorkspace { path: String },
    OpenHost { path: String },
    OpenSystem { path: String, action: String },
    Info { project: String, root: String, path: String, mime: Option<String>, size: Option<u64>, reason: String },
    NotFound(String),
    LocalOnly,
    Notice(String),
}

fn scheme(url: &str) -> Option<&str> {
    let mut chars = url.char_indices();
    let (_, first) = chars.next()?;
    if !first.is_ascii_alphabetic() { return None; }
    for (i, c) in chars {
        if c == ':' { return Some(&url[..i]); }
        if !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) { return None; }
    }
    None
}

fn percent_decode(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = path.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn parse_line_suffix(path: &str) -> (&str, Option<u32>, Option<u32>) {
    let mut keep = path;
    let mut nums: Vec<u32> = Vec::new();
    while nums.len() < 2 {
        let Some((head, tail)) = keep.rsplit_once(':') else { break };
        if tail.is_empty() || !tail.chars().all(|c| c.is_ascii_digit()) { break; }
        if head.len() == 1 && head.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) { break; }
        let Ok(n) = tail.parse::<u32>() else { break };
        nums.push(n);
        keep = head;
    }
    match nums.as_slice() {
        [] => (keep, None, None),
        [line] => (keep, Some(*line), None),
        [col, line, ..] => (keep, Some(*line), Some(*col)),
    }
}

fn normalize_absolute(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        if part.is_empty() || part == "." { continue; }
        if part == ".." { parts.pop(); } else { parts.push(part); }
    }
    format!("/{}", parts.join("/"))
}

fn resolve_path(path: &str, root: Option<&str>) -> Option<String> {
    let path = path.trim();
    if path.is_empty() { return None; }
    if path == "~" || path.starts_with("~/") { return Some(path.to_owned()); }
    if path.starts_with('/') { return Some(normalize_absolute(path)); }
    let root = root?.trim().trim_end_matches('/');
    if root.is_empty() { return None; }
    if root.starts_with('~') { return Some(format!("{root}/{path}")); }
    Some(normalize_absolute(&format!("{root}/{path}")))
}

/// Strip `file://`, parse a trailing `:line[:col]`, and resolve relatives against the focused root.
pub fn parse(input: &str, root: Option<&str>) -> Option<Target> {
    let input = input.trim();
    if input.is_empty() || input.starts_with('#') { return None; }
    if let Some(sc) = scheme(input)
        && !sc.eq_ignore_ascii_case("file")
    {
        return None;
    }
    let page = input.split('#').next().unwrap_or(input);
    let raw = page.strip_prefix("file://").or_else(|| page.strip_prefix("file:")).unwrap_or(page);
    let (path, line, col) = parse_line_suffix(raw);
    let path = percent_decode(path).unwrap_or_else(|| path.to_owned());
    let path = resolve_path(&path, root)?;
    Some(Target { path, line, col })
}

pub fn parse_stat(v: &Value) -> Stat {
    let kind = match v.get("kind").and_then(Value::as_str) {
        Some("file") => Kind::File,
        Some("directory") => Kind::Directory,
        _ => Kind::Other,
    };
    let project = v.get("project").filter(|p| !p.is_null()).and_then(|p| Some(Project {
        project_id: p.get("project_id")?.as_str()?.to_owned(),
        directory: p.get("directory")?.as_str()?.to_owned(),
        path: p.get("path")?.as_str()?.to_owned(),
    }));
    Stat {
        path: v.get("path").and_then(Value::as_str).unwrap_or_default().to_owned(),
        kind,
        mime: v.get("mime").and_then(Value::as_str).map(str::to_owned),
        size: v.get("size").and_then(Value::as_u64),
        editable: v.get("editable").and_then(Value::as_bool).unwrap_or(false),
        too_large: v.get("too_large").and_then(Value::as_bool).unwrap_or(false),
        project,
    }
}

fn host_ref(abs: &str) -> FileRef {
    let trimmed = abs.trim_end_matches('/');
    let (root, path) = match trimmed.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some((dir, name)) if !dir.is_empty() => (dir, name),
        _ => (abs, ""),
    };
    FileRef { project: HOST_PROJECT.into(), root: root.to_owned(), path: path.to_owned() }
}

/// Whether a tab names the Core-host namespace (`/api/fs`), not a project route.
pub fn is_host(file: &FileRef) -> bool { file.project == HOST_PROJECT }

/// The absolute path of a host file (`root` + `path`), or a workspace file's path on disk.
pub fn absolute(file: &FileRef) -> String {
    if is_host(file) {
        if file.root == "/" { format!("/{}", file.path) } else { format!("{}/{}", file.root.trim_end_matches('/'), file.path) }
    } else {
        format!("{}/{}", file.root.trim_end_matches('/'), file.path.trim_start_matches('/'))
    }
}

fn workspace_rel(rel: &str) -> String {
    let rel = rel.trim_matches('/');
    if rel == "." { String::new() } else { rel.to_owned() }
}

fn same_dir(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim_end_matches('/').to_owned();
    norm(a) == norm(b)
}

/// Media the client can render in a tab: images and player-backed audio/video. PDFs stay on the
/// info card (`media_view::is_pdf`).
pub fn is_media(path: &str) -> bool {
    crate::media_view::is_image(path) || crate::media_view::is_player(path)
}

fn is_info_needed(st: &Stat, path: &str) -> bool {
    crate::media_view::is_pdf(path) || (!is_media(path) && (!st.editable || st.too_large))
}

fn info_reason(st: &Stat) -> String {
    if st.too_large { "too_large" } else { "binary" }.into()
}

fn host_file_action(st: &Stat, path: &str) -> Action {
    if is_info_needed(st, path) {
        let r = host_ref(path);
        return Action::Info {
            project: r.project, root: r.root, path: r.path,
            mime: st.mime.clone(), size: st.size, reason: info_reason(st),
        };
    }
    Action::OpenHost { path: path.to_owned() }
}

/// Decide the outcome from a stat result and the focused Files root/project.
pub fn route(stat: &Result<Stat, RouteError>, focused_root: Option<&str>, focused_project: Option<&str>) -> Action {
    route_in(stat, focused_root, focused_project, &[])
}

fn route_in(stat: &Result<Stat, RouteError>, focused_root: Option<&str>, focused_project: Option<&str>, extra_roots: &[String]) -> Action {
    let st = match stat {
        Ok(st) => st,
        Err(RouteError::LocalOnly) => return Action::LocalOnly,
        Err(RouteError::NotFound(path)) => return Action::NotFound(path.clone()),
        Err(RouteError::Other(message)) => return Action::Notice(message.clone()),
    };
    let focused_root = focused_root.map(str::trim).filter(|r| !r.is_empty());
    match st.kind {
        Kind::File => {
            if let Some(p) = &st.project {
                let in_project = focused_project.is_some_and(|fp| fp == p.project_id);
                let addressable = focused_root.is_some_and(|r| same_dir(r, &p.directory))
                    || extra_roots.iter().any(|r| same_dir(r, &p.directory));
                if !in_project || !addressable {
                    return host_file_action(st, &st.path);
                }
                if is_info_needed(st, &p.path) {
                    return Action::Info {
                        project: p.project_id.clone(), root: p.directory.clone(), path: p.path.clone(),
                        mime: st.mime.clone(), size: st.size, reason: info_reason(st),
                    };
                }
                return Action::OpenTab { project: p.project_id.clone(), root: p.directory.clone(), path: p.path.clone() };
            }
            host_file_action(st, &st.path)
        }
        Kind::Directory => {
            if let Some(p) = &st.project
                && focused_root.is_some_and(|r| same_dir(r, &p.directory))
                && focused_project.is_some_and(|proj| proj == p.project_id)
            {
                return Action::RevealWorkspace { path: workspace_rel(&p.path) };
            }
            Action::OpenSystem { path: st.path.clone(), action: "open".into() }
        }
        Kind::Other => Action::Notice(format!("Cannot open {}: not a file or folder", st.path)),
    }
}

fn stat_error(e: &net::ApiError, requested: &str) -> RouteError {
    if e.code.as_deref() == Some("local_only")
        || (e.status == Some(403) && e.message.to_ascii_lowercase().contains("only works from the machine"))
    {
        return RouteError::LocalOnly;
    }
    // A bare 404 is a Core without `/api/fs`: workspace paths still open through the project routes.
    match (e.status, e.code.as_deref()) {
        (_, Some("not_found")) => RouteError::NotFound(requested.to_owned()),
        (Some(404), _) => RouteError::LocalOnly,
        _ => RouteError::Other(format!("Could not open {requested}: {e}")),
    }
}

fn relative_to(path: &str, root: Option<&str>) -> Option<String> {
    let root = root?.trim_end_matches('/');
    if root.is_empty() { return None; }
    let rest = path.strip_prefix(root)?.strip_prefix('/')?;
    (!rest.is_empty()).then(|| rest.to_owned())
}

fn project_roots(s: &State, project: &str, focused_root: Option<&str>) -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    let mut add = |root: &str| {
        let root = root.trim_end_matches('/');
        if !root.is_empty() && !roots.iter().any(|r| same_dir(r, root)) { roots.push(root.to_owned()); }
    };
    if let Some(root) = focused_root { add(root); }
    if let Some(path) = s.model.projects.get(project).map(|p| p.path.as_str()) { add(path); }
    for ses in s.model.sessions.values().filter(|v| v.project_id == project) { add(&ses.directory); }
    roots
}

fn lexical_root(roots: &[String], requested: &str) -> Option<(String, String)> {
    roots.iter()
        .filter_map(|root| relative_to(requested, Some(root)).map(|rel| (root.clone(), rel)))
        .max_by_key(|(root, _)| root.len())
}

fn focused_file_ref(action: Action, focused_project: Option<&str>, roots: &[String], requested: &str) -> Action {
    match action {
        Action::OpenTab { project, root, path }
            if focused_project.is_some_and(|fp| fp == project) =>
        {
            if let Some((root, path)) = lexical_root(roots, requested) {
                Action::OpenTab { project, root, path }
            } else {
                Action::OpenTab { project, root, path }
            }
        }
        Action::Info { project, root, path, mime, size, reason }
            if focused_project.is_some_and(|fp| fp == project) =>
        {
            if let Some((root, path)) = lexical_root(roots, requested) {
                Action::Info { project, root, path, mime, size, reason }
            } else {
                Action::Info { project, root, path, mime, size, reason }
            }
        }
        other => other,
    }
}

/// The `/api/fs/file` or project file URL for a tab's text read.
pub fn file_url(file: &FileRef, session: Option<String>) -> String {
    if is_host(file) {
        return format!("/api/fs/file?path={}", crate::panes::encode(&absolute(file)));
    }
    let mut q = format!("/api/project/{}/file?path={}", crate::panes::encode(&file.project), crate::panes::encode(&file.path));
    if let Some(sid) = session { q.push_str(&format!("&session={sid}")); }
    q
}

/// The raw byte URL for images/videos: `/api/fs/raw` for host files, the project raw route otherwise.
pub fn raw_url(file: &FileRef, session: Option<String>) -> String {
    if is_host(file) {
        return format!("/api/fs/raw?path={}", crate::panes::encode(&absolute(file)));
    }
    let mut q = format!("/api/project/{}/file/raw?path={}", crate::panes::encode(&file.project), crate::panes::encode(&file.path));
    if let Some(sid) = session { q.push_str(&format!("&session={sid}")); }
    q
}

/// Open a target in the current group as a preview or pinned tab, or in a new side group.
pub fn open(s: &mut State, tx: &mut Tx, target: Target, place: Place) {
    open_link_target(s, tx, target, place, false);
}

/// `open` for a link; `folder` says that the link names a folder (`docs/`), so it never opens as a file.
pub fn open_link_target(s: &mut State, _tx: &mut Tx, target: Target, place: Place, folder: bool) {
    let root = crate::panes::files_root(s);
    let focused_project = s.project.clone();
    let workspace_roots = focused_project.as_deref().map(|p| project_roots(s, p, root.as_deref())).unwrap_or_default();
    let Some(path) = resolve_path(&target.path, root.as_deref()) else {
        s.notice = Some(format!("File not found: {}", target.path));
        return;
    };
    let local_rel = relative_to(&path, root.as_deref());
    let q = format!("/api/fs/stat?path={}", crate::panes::encode(&path));
    let requested = path;
    let focused_root = root;
    let workspace_roots = workspace_roots;
    let (line, col) = (target.line, target.col);
    net::send_detailed(&s.handle, "GET", q, None, move |s: &mut State, r, tx: &mut Tx| {
        let result = match r {
            Ok(v) => Ok(parse_stat(&v)),
            Err(e) => Err(stat_error(&e, &requested)),
        };
        let action = route_in(&result, focused_root.as_deref(), focused_project.as_deref(), &workspace_roots);
        let action = focused_file_ref(action, focused_project.as_deref(), &workspace_roots, &requested);
        if action == Action::LocalOnly
            && let Some(rel) = local_rel.clone()
            && let Some(project) = focused_project.clone()
        {
            let root = focused_root.clone().unwrap_or_default();
            crate::panes::probe_link_directory(s, rel.clone(), move |s, is_dir, tx| {
                if is_dir {
                    crate::panes::reveal_link_directory(s, rel);
                } else if folder {
                    s.notice = Some(crate::markdown_links::folder_unavailable_message(&rel));
                } else {
                    let file = FileRef { project, root, path: rel };
                    open_file(s, tx, file.clone(), place, line, col);
                    record_recent_workspace(s, &file);
                }
            });
            return;
        }
        if folder && let Action::NotFound(path) = &action {
            s.notice = Some(crate::markdown_links::folder_unavailable_message(local_rel.as_deref().unwrap_or(path)));
            return;
        }
        apply(s, tx, action, line, col, place);
    });
}

fn apply(s: &mut State, tx: &mut Tx, action: Action, line: Option<u32>, col: Option<u32>, place: Place) {
    match action {
        Action::OpenTab { project, root, path } => {
            let file = FileRef { project, root, path };
            open_file(s, tx, file.clone(), place, line, col);
            record_recent_workspace(s, &file);
        }
        Action::OpenHost { path } => {
            let file = host_ref(&path);
            open_file(s, tx, file, place, line, col);
            record_recent_host(s, &path);
        }
        Action::Info { project, root, path, mime, size, reason } => {
            let file = FileRef { project, root, path };
            let id = file.id();
            if s.editor.bufs.get(&id).is_some_and(|b| b.dirty()) {
                s.notice = Some(format!("“{}” has unsaved changes; keeping the tab open.", file.path));
                return;
            }
            s.editor.bufs.remove(&id);
            s.editor.pending_lines.remove(&id);
            s.docs.files.insert(id, FileDoc::Info(FileInfo { mime, size, reason }));
            open_file(s, tx, file.clone(), place, None, None);
            if is_host(&file) { record_recent_host(s, &absolute(&file)); } else { record_recent_workspace(s, &file); }
        }
        Action::RevealWorkspace { path } => crate::panes::reveal_link_directory(s, path),
        Action::OpenSystem { path, action } => system_open(s, path, action),
        Action::NotFound(path) => s.notice = Some(format!("File not found: {path}")),
        Action::LocalOnly => s.notice = Some(LOCAL_ONLY_NOTICE.into()),
        Action::Notice(message) => s.notice = Some(message),
    }
}

fn open_file(s: &mut State, tx: &mut Tx, file: FileRef, place: Place, line: Option<u32>, col: Option<u32>) {
    match place {
        Place::Preview => crate::layout::open_preview(s, Tab::File(file.clone())),
        Place::Tab => crate::layout::open(s, Tab::File(file.clone())),
        Place::Side => {
            let right = s.layout.neighbour(s.layout.focus_id(), crate::layout::Dir::Right);
            if let Some(group) = right {
                s.layout.focus(group);
            } else if s.layout.split_empty(false).is_none() {
                s.notice = Some("Too many groups for this window".into());
                return;
            }
            crate::layout::open(s, Tab::File(file.clone()));
        }
    }
    if let Some(line) = line {
        crate::editor::jump_to_line(s, tx, &file, line as usize, col.map(|c| c as usize));
    }
}

fn record_recent_workspace(s: &mut State, file: &FileRef) {
    let body = json!({"project_id": file.project, "directory": file.root, "path": file.path});
    net::send(&s.handle, "POST", "/api/recent-files", Some(body), move |_, _, _| {});
}

fn record_recent_host(s: &mut State, path: &str) {
    let body = json!({"path": path});
    net::send(&s.handle, "POST", "/api/recent-files", Some(body), move |_, _, _| {});
}

fn system_open(s: &mut State, path: String, action: String) {
    let first = action.clone();
    let shown = path.clone();
    net::send_detailed(&s.handle, "POST", "/api/fs/open", Some(json!({"path": path, "action": action})), move |s: &mut State, r, _| {
        match r {
            Ok(_) => s.notice = Some(if first == "reveal" { format!("Revealed {shown} in Finder") } else { format!("Opened {shown} in the system file manager") }),
            Err(e) if first == "open" && e.status == Some(400) && e.code.as_deref() == Some("not_regular_file") => {
                let retry_path = shown.clone();
                net::send_detailed(&s.handle, "POST", "/api/fs/open", Some(json!({"path": shown, "action": "reveal"})), move |s: &mut State, r, _| {
                    match r {
                        Ok(_) => s.notice = Some(format!("Opened {retry_path} in the system file manager")),
                        Err(e) if e.code.as_deref() == Some("local_only") => s.notice = Some(LOCAL_ONLY_NOTICE.into()),
                        Err(e) => s.notice = Some(format!("Could not open {retry_path}: {e}")),
                    }
                });
            }
            Err(e) if e.code.as_deref() == Some("local_only") => s.notice = Some(LOCAL_ONLY_NOTICE.into()),
            Err(e) => s.notice = Some(format!("Could not open {shown}: {e}")),
        }
    });
}

/// Reveal a host path in the system file manager (`POST /api/fs/open`, action `reveal`).
pub fn reveal(s: &mut State, path: &str) { system_open(s, path.to_owned(), "reveal".into()); }

/// Open a host file in its system default application (`POST /api/fs/open`, action `open`).
pub fn open_external(s: &mut State, path: &str) { system_open(s, path.to_owned(), "open".into()); }

fn apply_host_load(s: &mut State, file: FileRef, result: Result<Value, net::ApiError>) {
    let key = file.id();
    if s.editor.bufs.get(&key).is_some_and(|b| b.dirty()) {
        let message = match &result {
            Ok(_) => "File changed on disk. Copy your edits before closing the tab, then reload.".to_owned(),
            Err(e) if crate::editor::not_text(e) => "The file is no longer text; keeping your edits.".to_owned(),
            Err(e) if e.code.as_deref() == Some("local_only") || e.status == Some(403) => LOCAL_ONLY_NOTICE.to_owned(),
            Err(e) if e.status == Some(404) => format!("File not found: {}", file.path),
            Err(e) => format!("Could not re-read the file: {e}"),
        };
        if let Some(buf) = s.editor.bufs.get_mut(&key) {
            buf.stale = true;
            buf.error = Some(message.clone());
        }
        s.notice = Some(message);
        s.model.bump();
        return;
    }
    match result {
        Ok(v) => {
            let text = v.get("content").and_then(Value::as_str).unwrap_or_default().to_owned();
            let r = Ok(v);
            crate::editor::loaded(s, file, &r);
            s.docs.files.insert(key, FileDoc::Text(text));
        }
        Err(e) if crate::editor::not_text(&e) => {
            s.editor.bufs.remove(&key);
            s.editor.pending_lines.remove(&key);
            s.docs.files.insert(key, FileDoc::Info(crate::editor::file_info(&e)));
        }
        Err(e) if e.code.as_deref() == Some("local_only") || e.status == Some(403) => {
            s.editor.bufs.remove(&key);
            s.editor.pending_lines.remove(&key);
            s.docs.files.insert(key, FileDoc::Error(LOCAL_ONLY_NOTICE.into()));
            s.notice = Some(LOCAL_ONLY_NOTICE.into());
        }
        Err(e) => {
            s.editor.bufs.remove(&key);
            s.editor.pending_lines.remove(&key);
            let message = if e.status == Some(404) { format!("File not found: {}", file.path) } else { e.message.clone() };
            s.docs.files.insert(key, FileDoc::Error(message));
        }
    }
    s.model.bump();
}

/// Read a Core-host file through `/api/fs/file`; media uses the raw route.
pub fn load_host(s: &mut State, file: FileRef, generation: u64) -> bool {
    if !is_host(&file) { return false; }
    let key = file.id();
    if crate::editor::is_video(&file.path) {
        crate::editor::load_video(s, file, generation);
        return true;
    }
    if crate::editor::is_image(&file.path) {
        s.docs.files.insert(key, FileDoc::Image(crate::layout::ImageDoc {
            image: None, mime: crate::editor::mime_for(&file.path), size: None, error: None,
        }));
        crate::editor::load_image(s, file, generation);
        return true;
    }
    let q = file_url(&file, None);
    net::send_detailed(&s.handle, "GET", q, None, move |s: &mut State, r, _| {
        if crate::layout_store::generation(s) != generation
            || !s.layout.groups.iter().any(|g| g.tabs.contains(&Tab::File(file.clone())))
            || s.editor.bufs.get(&key).is_some_and(|b| b.dirty()) { return; }
        apply_host_load(s, file, r);
    });
    true
}

fn apply_host_save(s: &mut State, id: &str, content: String, result: Result<Value, net::ApiError>) {
    let Some(buf) = s.editor.bufs.get_mut(id) else { return; };
    buf.saving = false;
    match result {
        Ok(v) => {
            buf.base = content.clone();
            buf.revision = v.get("revision").and_then(Value::as_str).unwrap_or_default().to_owned();
            buf.stale = false;
            buf.error = None;
            s.docs.files.insert(id.to_owned(), FileDoc::Text(content));
            s.notice = Some("Saved".into());
        }
        Err(e) if e.code.as_deref() == Some("stale_file") || e.status == Some(409) => {
            buf.stale = true;
            buf.error = Some("Save conflict: file changed on disk. Copy your edits before closing the tab, then reload.".into());
        }
        Err(e) if e.code.as_deref() == Some("local_only") => {
            buf.error = Some(LOCAL_ONLY_NOTICE.into());
        }
        Err(e) => buf.error = Some(format!("Save failed: {e}")),
    }
    s.model.bump();
    crate::diff_view::refresh_buffer_doc(s, id);
}

/// Save a Core-host buffer with `PUT /api/fs/file` and the revision read returned. Returns true when
/// `id` is a host buffer so the caller skips the project PUT; a 409 `stale_file` keeps the edits.
pub fn save_host(s: &mut State, id: &str) -> bool {
    let is_host_buf = s.editor.bufs.get(id).is_some_and(|b| is_host(&b.file));
    if !is_host_buf {
        let unresolved = s.editor.bufs.get(id).is_none()
            && s.layout.groups.iter().flat_map(|g| g.tabs.iter()).any(|t| matches!(t, Tab::File(f) if f.id() == id && is_host(f)));
        if !unresolved { return false; }
        return true;
    }
    let Some(buf) = s.editor.bufs.get(id) else { return true; };
    if buf.saving || !buf.dirty() { return true; }
    let path = absolute(&buf.file);
    let content = buf.edit.text.clone();
    let revision = buf.revision.clone();
    if let Some(buf) = s.editor.bufs.get_mut(id) { buf.saving = true; }
    let p = id.to_owned();
    net::send_detailed(&s.handle, "PUT", "/api/fs/file", Some(json!({"path": path, "content": content.clone(), "revision": revision})), move |s: &mut State, r, _| {
        apply_host_save(s, &p, content, r);
    });
    true
}

/// Re-read a Core-host buffer from Core, dropping its text like the project Reload.
pub fn reload_host(s: &mut State, id: &str) -> bool {
    let file = if s.editor.bufs.get(id).is_some_and(|b| is_host(&b.file)) {
        s.editor.bufs.get(id).map(|b| b.file.clone())
    } else if s.editor.bufs.get(id).is_none() {
        s.layout.groups.iter().flat_map(|g| g.tabs.iter()).find_map(|t| match t {
            Tab::File(f) if f.id() == id && is_host(f) => Some(f.clone()),
            _ => None,
        })
    } else {
        None
    };
    let Some(file) = file else { return false; };
    s.editor.bufs.remove(id);
    s.editor.pending_lines.remove(id);
    s.docs.files.remove(id);
    load_host(s, file, crate::layout_store::generation(s));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec, TextEdit};
    use serde_json::json;

    fn state() -> State {
        let app = App::new(AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        State::new(app.handle())
    }

    fn stat(path: &str, kind: Kind, project: Option<Project>) -> Stat {
        Stat { path: path.into(), kind, mime: Some("text/plain".into()), size: Some(3), editable: true, too_large: false, project }
    }

    fn project(id: &str, dir: &str, path: &str) -> Option<Project> {
        Some(Project { project_id: id.into(), directory: dir.into(), path: path.into() })
    }

    #[test]
    fn parser_strips_file_urls_and_parses_line_and_column() {
        assert_eq!(parse("file:///tmp/a.txt:12:3", None), Some(Target { path: "/tmp/a.txt".into(), line: Some(12), col: Some(3) }));
        assert_eq!(parse("~/notes/x.md:7", None), Some(Target { path: "~/notes/x.md".into(), line: Some(7), col: None }));
        assert_eq!(parse("src/lib.rs:4:2", Some("/work/demo")), Some(Target { path: "/work/demo/src/lib.rs".into(), line: Some(4), col: Some(2) }));
        assert_eq!(parse("../other/a.rs", Some("/work/demo")), Some(Target { path: "/work/other/a.rs".into(), line: None, col: None }));
        assert_eq!(parse("docs/a%20b.md#L4", Some("/w")), Some(Target { path: "/w/docs/a b.md".into(), line: None, col: None }));
        assert_eq!(parse("src/a.rs", None), None);
        assert_eq!(parse("https://example.test/a", None), None);
        assert_eq!(parse("#section", None), None);
        assert_eq!(parse("Cargo.toml", Some("/work/demo")), Some(Target { path: "/work/demo/Cargo.toml".into(), line: None, col: None }));
        assert_eq!(parse("100%.md", Some("/work/demo")), Some(Target { path: "/work/demo/100%.md".into(), line: None, col: None }));
    }

    #[test]
    fn stat_parses_project_kind_and_caps() {
        let v = json!({"path": "/work/demo/src/a.rs", "requested": "/work/demo/src/a.rs", "kind": "file", "size": 42,
            "mime": "text/plain", "editable": true, "too_large": false,
            "project": {"project_id": "p1", "directory": "/work/demo", "path": "src/a.rs"}});
        let st = parse_stat(&v);
        assert_eq!(st.kind, Kind::File);
        assert_eq!(st.size, Some(42));
        assert_eq!(st.project, project("p1", "/work/demo", "src/a.rs"));
        let host = parse_stat(&json!({"path": "/tmp/x", "kind": "directory", "project": null}));
        assert_eq!(host.kind, Kind::Directory);
        assert_eq!(host.project, None);
    }

    #[test]
    fn route_covers_every_row_of_the_table() {
        let root = Some("/work/demo");
        let focused = Some("p1");
        assert_eq!(
            route(&Ok(stat("/work/demo/src/a.rs", Kind::File, project("p1", "/work/demo", "src/a.rs"))), root, focused),
            Action::OpenTab { project: "p1".into(), root: "/work/demo".into(), path: "src/a.rs".into() }
        );
        assert_eq!(
            route(&Ok(stat("/work/demo/src", Kind::Directory, project("p1", "/work/demo", "src"))), root, focused),
            Action::RevealWorkspace { path: "src".into() }
        );
        assert_eq!(
            route(&Ok(stat("/other/b.rs", Kind::File, project("p2", "/other", "b.rs"))), root, focused),
            Action::OpenHost { path: "/other/b.rs".into() }
        );
        // Same project but a worktree the client cannot address (not its root or a known session dir).
        assert_eq!(
            route(&Ok(stat("/work/orphan-wt/a.rs", Kind::File, project("p1", "/work/orphan-wt", "a.rs"))), root, focused),
            Action::OpenHost { path: "/work/orphan-wt/a.rs".into() }
        );
        assert_eq!(
            route(&Ok(stat("/tmp/x.txt", Kind::File, None)), root, focused),
            Action::OpenHost { path: "/tmp/x.txt".into() }
        );
        assert_eq!(
            route(&Ok(stat("/tmp/dir", Kind::Directory, None)), root, focused),
            Action::OpenSystem { path: "/tmp/dir".into(), action: "open".into() }
        );
        let mut bin = stat("/tmp/blob.bin", Kind::File, None);
        bin.editable = false;
        assert_eq!(
            route(&Ok(bin), root, focused),
            Action::Info { project: "host".into(), root: "/tmp".into(), path: "blob.bin".into(), mime: Some("text/plain".into()), size: Some(3), reason: "binary".into() }
        );
        let mut big = stat("/tmp/big.txt", Kind::File, None);
        big.too_large = true;
        assert_eq!(
            route(&Ok(big), root, focused),
            Action::Info { project: "host".into(), root: "/tmp".into(), path: "big.txt".into(), mime: Some("text/plain".into()), size: Some(3), reason: "too_large".into() }
        );
        assert_eq!(route(&Err(RouteError::NotFound("/nope".into())), root, focused), Action::NotFound("/nope".into()));
        assert_eq!(route(&Err(RouteError::LocalOnly), root, focused), Action::LocalOnly);
    }

    #[test]
    fn media_routes_to_a_tab_even_when_stat_says_not_editable() {
        let root = Some("/work/demo");
        let focused = Some("p1");
        for path in ["/tmp/pic.png", "/tmp/clip.mov", "/tmp/song.mp3"] {
            let mut st = stat(path, Kind::File, None);
            st.editable = false;
            assert_eq!(route(&Ok(st.clone()), root, focused), Action::OpenHost { path: path.into() }, "{path}");
            st.too_large = true;
            assert_eq!(route(&Ok(st), root, focused), Action::OpenHost { path: path.into() }, "{path}");
        }
        let mut ws = stat("/work/demo/pic.png", Kind::File, project("p1", "/work/demo", "pic.png"));
        ws.editable = false;
        assert_eq!(
            route(&Ok(ws), root, focused),
            Action::OpenTab { project: "p1".into(), root: "/work/demo".into(), path: "pic.png".into() }
        );
    }

    #[test]
    fn addressable_roots_and_lexical_focused_refs_route_to_workspace_tabs() {
        let focused = Some("p1");
        let wt = "/work/demo-wt";
        let st = stat("/work/demo-wt/src/a.rs", Kind::File, project("p1", "/work/demo-wt", "src/a.rs"));
        assert_eq!(
            route_in(&Ok(st.clone()), Some("/work/demo"), focused, &[wt.to_owned()]),
            Action::OpenTab { project: "p1".into(), root: wt.into(), path: "src/a.rs".into() }
        );
        let roots = vec!["/tmp/demo".to_owned()];
        let resolved = Action::OpenTab { project: "p1".into(), root: "/private/tmp/demo".into(), path: "src/a.rs".into() };
        assert_eq!(
            focused_file_ref(resolved, focused, &roots, "/tmp/demo/src/a.rs"),
            Action::OpenTab { project: "p1".into(), root: "/tmp/demo".into(), path: "src/a.rs".into() }
        );
    }

    #[test]
    fn dirty_buffers_survive_info_and_load_errors() {
        let mut s = state();
        let file = host_ref("/tmp/outside/note.txt");
        let id = file.id();
        s.docs.files.insert(id.clone(), FileDoc::Text("old\n".into()));
        s.editor.bufs.insert(id.clone(), crate::editor::FileBuf {
            edit: TextEdit::new("edited\n"), base: "old\n".into(), revision: "rev1".into(), file: file.clone(),
            session: None, saving: false, stale: false, error: None,
        });
        let mut tx = Tx::default();
        let info = Action::Info { project: "host".into(), root: "/tmp/outside".into(), path: "note.txt".into(),
            mime: Some("application/octet-stream".into()), size: Some(9), reason: "binary".into() };
        apply(&mut s, &mut tx, info, None, None, Place::Tab);
        assert!(s.editor.bufs.get(&id).is_some_and(|b| b.dirty() && b.edit.text == "edited\n"));
        assert!(matches!(s.docs.files.get(&id), Some(FileDoc::Text(t)) if t == "old\n"));
        assert!(s.notice.as_deref().unwrap_or_default().contains("unsaved"));

        let e403 = net::ApiError { status: Some(403), code: Some("local_only".into()), message: "forbidden".into(), body: None };
        apply_host_load(&mut s, file.clone(), Err(e403));
        assert!(s.editor.bufs.get(&id).is_some_and(|b| b.dirty() && b.edit.text == "edited\n"));
        assert!(matches!(s.docs.files.get(&id), Some(FileDoc::Text(t)) if t == "old\n"));
        assert!(s.notice.as_deref().unwrap_or_default().contains("Core runs on"));
    }

    #[test]
    fn side_placement_reuses_the_group_to_the_right() {
        let mut s = state();
        let file = host_ref("/tmp/outside/side.txt");
        s.docs.files.insert(file.id(), FileDoc::Text("x".into()));
        let left = s.layout.focus_id();
        let right = s.layout.split_with(left, crate::layout::Zone::Right, Vec::new()).unwrap();
        s.layout.focus(left);
        let mut tx = Tx::default();
        open_file(&mut s, &mut tx, file.clone(), Place::Side, None, None);
        assert_eq!(s.layout.groups.len(), 2);
        assert_eq!(s.layout.focus_id(), right);
        assert!(s.layout.group(right).unwrap().tabs.contains(&Tab::File(file)));
    }

    #[test]
    fn local_only_403_is_recognised_and_shows_a_notice_without_a_tab() {
        let e = net::ApiError { status: Some(403), code: Some("local_only".into()), message: "only works from the machine Core runs on".into(), body: None };
        assert_eq!(stat_error(&e, "/tmp/x"), RouteError::LocalOnly);
        let e404 = net::ApiError { status: Some(404), code: Some("not_found".into()), message: "path does not exist".into(), body: None };
        assert_eq!(stat_error(&e404, "/tmp/x"), RouteError::NotFound("/tmp/x".into()));
        let old_core = net::ApiError { status: Some(404), code: None, message: "Not Found".into(), body: None };
        assert_eq!(stat_error(&old_core, "/tmp/x"), RouteError::LocalOnly, "a Core without the route uses the project routes");
        let mut s = state();
        let mut tx = Tx::default();
        let before: usize = s.layout.groups.iter().map(|g| g.tabs.len()).sum();
        apply(&mut s, &mut tx, Action::LocalOnly, Some(1), None, Place::Tab);
        assert!(s.notice.as_deref().unwrap_or_default().contains("Core runs on"));
        let after: usize = s.layout.groups.iter().map(|g| g.tabs.len()).sum();
        assert_eq!(after, before);
    }

    #[test]
    fn host_ref_and_absolute_round_trip() {
        let f = host_ref("/tmp/outside/note.txt");
        assert_eq!(f, FileRef { project: "host".into(), root: "/tmp/outside".into(), path: "note.txt".into() });
        assert_eq!(absolute(&f), "/tmp/outside/note.txt");
        assert!(is_host(&f));
        assert_eq!(raw_url(&f, None), "/api/fs/raw?path=%2Ftmp%2Foutside%2Fnote.txt");
        assert_eq!(file_url(&f, None), "/api/fs/file?path=%2Ftmp%2Foutside%2Fnote.txt");
        let root = host_ref("/top.txt");
        assert_eq!(absolute(&root), "/top.txt");
    }

    #[test]
    fn host_load_applies_text_not_text_and_403() {
        let mut s = state();
        let file = host_ref("/tmp/outside/note.txt");
        apply_host_load(&mut s, file.clone(), Ok(json!({"content": "hello\n", "revision": "rev1"})));
        assert!(matches!(s.docs.files.get(&file.id()), Some(FileDoc::Text(t)) if t == "hello\n"));
        assert!(s.editor.bufs.get(&file.id()).is_some_and(|b| b.base == "hello\n" && b.revision == "rev1"));

        let e415 = net::ApiError { status: Some(415), code: Some("not_text".into()), message: "binary".into(),
            body: Some(json!({"error": "binary", "code": "not_text", "mime": "image/png", "size": 9, "reason": "binary"})) };
        apply_host_load(&mut s, file.clone(), Err(e415));
        assert!(matches!(s.docs.files.get(&file.id()), Some(FileDoc::Info(i)) if i.reason == "binary" && i.size == Some(9)));
        assert!(s.editor.bufs.get(&file.id()).is_none());

        let e403 = net::ApiError { status: Some(403), code: Some("local_only".into()), message: "forbidden".into(), body: None };
        apply_host_load(&mut s, file.clone(), Err(e403));
        assert!(matches!(s.docs.files.get(&file.id()), Some(FileDoc::Error(e)) if e.contains("Core runs on")));
        assert!(s.editor.bufs.get(&file.id()).is_none());
    }

    #[test]
    fn host_save_succeeds_and_a_409_stale_file_keeps_the_edits() {
        let mut s = state();
        let file = host_ref("/tmp/outside/note.txt");
        let id = file.id();
        apply_host_load(&mut s, file.clone(), Ok(json!({"content": "old\n", "revision": "rev1"})));
        s.editor.bufs.get_mut(&id).unwrap().edit = TextEdit::new("new\n");
        s.editor.bufs.get_mut(&id).unwrap().saving = true;
        assert!(s.editor.bufs[&id].dirty());
        let stale = net::ApiError { status: Some(409), code: Some("stale_file".into()), message: "stale".into(),
            body: Some(json!({"error": "stale", "code": "stale_file", "current_revision": "rev2"})) };
        apply_host_save(&mut s, &id, "new\n".into(), Err(stale));
        let buf = &s.editor.bufs[&id];
        assert!(buf.stale);
        assert!(buf.error.as_deref().unwrap_or_default().contains("Save conflict"));
        assert_eq!(buf.base, "old\n");
        assert_eq!(buf.edit.text, "new\n");
        assert!(!buf.saving);

        apply_host_save(&mut s, &id, "new\n".into(), Ok(json!({"revision": "rev3", "bytes": 4})));
        let buf = &s.editor.bufs[&id];
        assert!(!buf.stale && buf.error.is_none() && buf.revision == "rev3" && buf.base == "new\n");
        assert!(!buf.dirty());
    }
}
