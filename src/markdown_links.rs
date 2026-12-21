//! Markdown links in the timeline (NSH `markdown-links.ts` and Rune's `Markdown::on_link`): web
//! links open in the system browser, workspace file links open as file tabs. The path rules are
//! pure so they are tested without a window.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rune::Tx;
use serde_json::{Value, json};

use crate::app::State;
use crate::layout::Tab;
use crate::net;

/// The notice when Core cannot open a tab in the Nexus browser and the link goes to the system one.
pub const NEXUS_UNAVAILABLE: &str = "Nexus browser unavailable — opened in system browser";

/// A workspace file link, including the optional 1-based line and column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileTarget {
    pub path: String,
    pub line: Option<usize>,
    pub col: Option<usize>,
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

/// Inline code that names a file path or web URL, as `Markdown::code_link` draws it.
pub fn code_span_link(text: &str) -> Option<String> {
    const REJECT: &[char] = &['(', ')', '[', ']', '{', '}', '<', '>', '"', '\'', '=', '*', '|', ';', ',', '`', '$'];
    let text = text.trim();
    if text.is_empty()
        || text.chars().any(char::is_whitespace)
        || text.starts_with('-')
        || text.chars().any(|c| REJECT.contains(&c))
    {
        return None;
    }
    if text.starts_with("http://") || text.starts_with("https://") {
        return Some(text.to_owned());
    }
    let (path, _, _) = parse_line_suffix(text);
    path_like(path).then(|| text.to_owned())
}

fn path_like(path: &str) -> bool {
    path.contains('/') || dotfile(path) || known_extension(path)
}

const MAX_EXISTS_PATHS: usize = 500;

/// Whether Core found a workspace path as a file, a directory, or not at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathKind { File, Dir, Missing }

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PathKey { project: String, session: String, path: String }

#[derive(Clone, Debug)]
struct PathRequest {
    project: String,
    session: String,
    paths: Vec<String>,
    keys: Vec<PathKey>,
}

#[derive(Default)]
struct PathState {
    known: HashMap<PathKey, PathKind>,
    requested: HashSet<PathKey>,
    pending: Vec<PathKey>,
    scheduled: bool,
    version: u64,
}

/// Per-app-session existence answers for inline-code path links, keyed by project, session and
/// workspace path. Filled asynchronously from `POST /api/project/{id}/files/exists`.
#[derive(Clone, Default)]
pub struct PathCache { inner: Rc<RefCell<PathState>> }

impl PathCache {
    pub fn version(&self) -> u64 { self.inner.borrow().version }

    fn lookup_or_queue(&self, key: PathKey) -> (Option<PathKind>, bool) {
        let mut st = self.inner.borrow_mut();
        if let Some(kind) = st.known.get(&key) { return (Some(*kind), false); }
        if st.requested.contains(&key) { return (None, false); }
        st.requested.insert(key.clone());
        st.pending.push(key);
        if st.scheduled { (None, false) } else {
            st.scheduled = true;
            (None, true)
        }
    }

    fn take_requests(&self) -> Vec<PathRequest> {
        let mut st = self.inner.borrow_mut();
        st.scheduled = false;
        let pending = std::mem::take(&mut st.pending);
        if pending.is_empty() { return Vec::new(); }
        let mut groups: Vec<(String, String, Vec<PathKey>)> = Vec::new();
        for key in pending {
            if let Some((_, _, keys)) = groups.iter_mut().find(|(p, s, _)| *p == key.project && *s == key.session) {
                keys.push(key);
            } else {
                groups.push((key.project.clone(), key.session.clone(), vec![key]));
            }
        }
        let mut requests = Vec::new();
        for (project, session, keys) in groups {
            for chunk in keys.chunks(MAX_EXISTS_PATHS) {
                let mut seen = HashSet::new();
                let mut paths = Vec::new();
                for key in chunk {
                    if seen.insert(key.path.clone()) { paths.push(key.path.clone()); }
                }
                requests.push(PathRequest { project: project.clone(), session: session.clone(), paths, keys: chunk.to_vec() });
            }
        }
        requests
    }

    fn complete(&self, keys: &[PathKey], result: Option<&Value>) {
        let paths = result.and_then(|v| v.get("paths"));
        let mut st = self.inner.borrow_mut();
        for key in keys {
            let kind = paths.and_then(|p| p.get(&key.path)).and_then(Value::as_str).map(|kind| match kind {
                "file" => PathKind::File,
                "dir" => PathKind::Dir,
                _ => PathKind::Missing,
            }).unwrap_or(PathKind::Missing);
            st.known.insert(key.clone(), kind);
            st.requested.insert(key.clone());
        }
        st.version = st.version.wrapping_add(1);
    }

    #[cfg(test)]
    fn set_known(&self, project: &str, session: &str, path: &str, kind: PathKind) {
        let key = PathKey { project: project.into(), session: session.into(), path: path.into() };
        let mut st = self.inner.borrow_mut();
        st.known.insert(key.clone(), kind);
        st.requested.insert(key);
        st.version = st.version.wrapping_add(1);
    }
}

/// Resolve inline code to a link: web URLs stay links as written; paths become links only once
/// Core confirms they exist. Unknown paths queue one batched existence request (the returned flag
/// says a flush is needed). Until then, and for missing or failed paths, the result is plain code.
pub fn resolve_code_span(text: &str, project: &str, session: &str, root: &str, cache: &PathCache) -> (Option<String>, bool) {
    let Some(candidate) = code_span_link(text) else { return (None, false) };
    if candidate.starts_with("http://") || candidate.starts_with("https://") {
        return (Some(candidate), false);
    }
    let Some(target) = markdown_file_target(&candidate, Some(root), None) else { return (None, false) };
    let key = PathKey { project: project.to_owned(), session: session.to_owned(), path: target.path };
    let (kind, queued) = cache.lookup_or_queue(key);
    let link = match kind {
        Some(PathKind::File | PathKind::Dir) => Some(candidate),
        Some(PathKind::Missing) | None => None,
    };
    (link, queued)
}

/// The `code_link` callback for the viewed session: resolves paths against its root and schedules
/// a batched Core existence request for unknown ones.
pub fn code_span_resolver(s: &State) -> impl Fn(&str) -> Option<String> + 'static {
    let cache = s.path_links.clone();
    let handle = s.handle.clone();
    let project = s.project.clone().unwrap_or_default();
    let session = s.model.selected().map(str::to_owned).unwrap_or_default();
    let root = link_root(s);
    move |text: &str| {
        let (link, queued) = resolve_code_span(text, &project, &session, &root, &cache);
        if queued {
            let handle = handle.clone();
            handle.update(|s: &mut State, tx: &mut Tx| flush(s, tx));
        }
        link
    }
}

/// Ordinary Markdown links (`[text](url)`) draw in the body text colour with a resting underline.
pub fn text_link_style(color: rune::Color) -> impl Fn(&str) -> Option<(rune::Span, rune::LinkPaint)> + 'static {
    move |_| Some((
        rune::Span::new(0, 0).color(color).underline(color),
        rune::LinkPaint::new().color(color).underline(color),
    ))
}

/// Send the queued inline-code path existence checks, batched per project and session.
pub fn flush(s: &mut State, _tx: &mut Tx) {
    for req in s.path_links.take_requests() {
        let route = format!("/api/project/{}/files/exists", crate::panes::encode(&req.project));
        let mut body = json!({"paths": req.paths});
        if !req.session.is_empty() { body["session"] = json!(req.session); }
        let keys = req.keys;
        net::send(&s.handle, "POST", route, Some(body), move |s: &mut State, r, _tx: &mut Tx| {
            s.path_links.complete(&keys, r.ok().as_ref());
            s.model.bump();
        });
    }
}

/// The workspace root a Markdown link resolves against: the viewed session's directory, else the
/// selected project's path.
fn link_root(s: &State) -> String {
    s.model.selected().and_then(|id| s.model.sessions.get(id))
        .map(|ses| ses.directory.clone()).filter(|d| !d.is_empty())
        .or_else(|| s.project.as_ref().and_then(|p| s.model.projects.get(p)).map(|p| p.path.clone()))
        .unwrap_or_default()
}

const KNOWN_EXTENSIONS: &[&str] = &[
    "rs", "py", "ts", "tsx", "js", "jsx", "mjs", "cjs", "json", "jsonl", "toml", "yaml", "yml", "md", "mdx",
    "txt", "html", "htm", "css", "scss", "svg", "png", "jpg", "jpeg", "gif", "webp", "mp4", "mov", "webm",
    "mp3", "wav", "pdf", "sh", "bash", "zsh", "lock", "swift", "kt", "java", "go", "c", "h", "cc", "cpp",
    "hpp", "m", "mm", "rb", "sql", "csv", "xml", "ini", "cfg", "env", "log", "ipynb", "vue", "svelte",
];

fn dotfile(path: &str) -> bool {
    path.strip_prefix('.').is_some_and(|rest| rest.chars().next().is_some_and(|c| c.is_ascii_alphabetic()))
}

fn known_extension(path: &str) -> bool {
    let Some((_, ext)) = path.rsplit_once('.') else { return false };
    KNOWN_EXTENSIONS.iter().any(|known| ext.eq_ignore_ascii_case(known))
}

/// Resolve a Markdown file target within the workspace (NSH's `markdownFilePath`). `None` for web
/// URLs, empty or fragment-only links, and paths escaping the root.
pub fn markdown_file_target(url: &str, root: Option<&str>, source: Option<&str>) -> Option<FileTarget> {
    if url.is_empty() || url.starts_with('#') { return None; }
    let page = url.split('#').next().unwrap_or(url);
    if let Some(sc) = scheme(page)
        && sc != "file"
    {
        let (base, line, _) = parse_line_suffix(page);
        if line.is_none() || scheme(base).is_some() || !path_like(base) {
            return None;
        }
    }
    let raw = page.strip_prefix("file://").unwrap_or(page);
    let (path, line, col) = parse_line_suffix(raw);
    let path = percent_decode(path)?;
    let mut path = path.as_str();
    let root = root.map(|r| r.trim_end_matches('/'));
    if let Some(root) = root.filter(|r| !r.is_empty())
        && path.starts_with('/')
    {
        let under = path.strip_prefix(root).and_then(|rest| rest.strip_prefix('/'))?;
        path = under;
    }
    let owned;
    if !path.starts_with('/')
        && let Some(source) = source
    {
        let dir = source.rfind('/').map_or("", |at| &source[..=at]);
        owned = format!("{dir}{path}");
        path = &owned;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        if part.is_empty() || part == "." { continue; }
        if part == ".." {
            if parts.pop().is_none() { return None; }
        } else {
            parts.push(part);
        }
    }
    (!parts.is_empty()).then(|| FileTarget { path: parts.join("/"), line, col })
}

/// Resolve just the workspace path of a Markdown file target.
pub fn markdown_file_path(url: &str, root: Option<&str>, source: Option<&str>) -> Option<String> {
    markdown_file_target(url, root, source).map(|target| target.path)
}

/// Split an optional `:line` or `:line:col` suffix without mistaking a Windows drive for one.
fn parse_line_suffix(path: &str) -> (&str, Option<usize>, Option<usize>) {
    let mut keep = path;
    let mut nums: Vec<usize> = Vec::new();
    while nums.len() < 2 {
        let Some((head, tail)) = keep.rsplit_once(':') else { break };
        if tail.is_empty() || !tail.chars().all(|c| c.is_ascii_digit()) { break; }
        // `C:` at the start is a drive, not a line.
        if head.len() == 1 && head.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) { break; }
        let Ok(n) = tail.parse::<usize>() else { break };
        nums.push(n);
        keep = head;
    }
    match nums.as_slice() {
        [] => (keep, None, None),
        [line] => (keep, Some(*line), None),
        [col, line, ..] => (keep, Some(*line), Some(*col)),
    }
}

fn alternate_click(tx: &Tx) -> bool {
    if cfg!(target_os = "macos") { tx.mods().cmd } else { tx.mods().ctrl }
}

/// `links.open_in`: the Nexus browser (the default) or the system browser.
fn configured(s: &State) -> &'static str {
    match s.config.as_ref().and_then(|c| c.pointer("/values/links/open_in")).and_then(serde_json::Value::as_str) {
        Some("system") => "system",
        _ => "nexus",
    }
}

/// The destination for one web link: `links.open_in`, or the other one for a Cmd-click (Ctrl on
/// other platforms).
fn destination(configured: &str, alternate: bool) -> &'static str {
    match (configured, alternate) {
        ("system", false) | ("nexus", true) => "system",
        _ => "nexus",
    }
}

/// Open a web link in the Nexus browser (a tab owned by the viewed session, which Core shows in
/// Rune's browser pane) or the system browser. A failed Core call falls back to the system browser.
fn open_web(s: &mut State, tx: &mut Tx, url: &str) {
    let configured = configured(s);
    let alternate = alternate_click(tx);
    if destination(configured, alternate) == "system" {
        if let Err(e) = tx.open_url(url) { s.notice = Some(format!("Could not open the link: {e}")); }
        return;
    }
    let Some(session) = s.model.selected().map(str::to_owned) else {
        let _ = tx.open_url(url);
        s.notice = Some(NEXUS_UNAVAILABLE.into());
        return;
    };
    let target = url.to_owned();
    let body = json!({"session_id": session, "url": url});
    net::send(&s.handle, "POST", "/api/browser/tabs", Some(body), move |s: &mut State, r, tx: &mut Tx| {
        if r.is_err() {
            let _ = tx.open_url(&target);
            s.notice = Some(NEXUS_UNAVAILABLE.into());
        }
        s.model.bump();
    });
}

fn open_file_tab(s: &mut State, tx: &mut Tx, file: &crate::layout::FileRef, line: Option<usize>, col: Option<usize>) {
    crate::layout::open(s, Tab::File(file.clone()));
    if let Some(line) = line {
        crate::editor::jump_to_line(s, tx, file, line, col);
    }
}

fn non_loopback_error(e: &net::ApiError) -> bool {
    let message = e.message.to_ascii_lowercase();
    message.contains("only works from the machine core runs on") || message.contains("loopback")
}

/// Cmd-click a file on a local Core: hand it to the system default app. A remote Core, the web
/// build, or a Core that refuses non-loopback requests falls back to the file tab.
fn open_file_system(s: &mut State, tx: &mut Tx, file: &crate::layout::FileRef, line: Option<usize>, col: Option<usize>) {
    if cfg!(target_arch = "wasm32") {
        open_file_tab(s, tx, file, line, col);
        return;
    }
    let mut q = format!("/api/project/{}/file/open?path={}", crate::panes::encode(&file.project), crate::panes::encode(&file.path));
    if let Some(sid) = crate::editor::session_for_root(s, &file.project, &file.root) {
        q.push_str(&format!("&session={}", crate::panes::encode(&sid)));
    }
    let fallback = file.clone();
    let path = file.path.clone();
    net::send_detailed(&s.handle, "POST", q, None, move |s: &mut State, r, tx: &mut Tx| {
        match r {
            Ok(_) => s.notice = Some(format!("Opened {path} with the system app")),
            Err(e) if non_loopback_error(&e) => open_file_tab(s, tx, &fallback, line, col),
            Err(e) if e.status == Some(404) => s.notice = Some(format!("File not found: {path}")),
            Err(e) => s.notice = Some(format!("Could not open {path} with the system app: {e}")),
        }
    });
}

/// A link that names a folder by its trailing slash; such a link is never opened as a file.
pub fn link_is_folder(url: &str) -> bool {
    let page = url.split(['#', '?']).next().unwrap_or(url);
    page.len() > 1 && page.ends_with('/')
}

/// Why a path link cannot be revealed: it resolves outside the workspace.
pub fn link_outside_message(url: &str) -> String {
    format!("Can't reveal {url}: it is outside the workspace")
}

/// Why a folder link cannot be revealed: the Core's listing refused it.
pub fn folder_unavailable_message(path: &str) -> String {
    format!("Can't reveal {path}: it is missing or not a folder")
}

/// Open a Markdown link: a web URL in the configured browser (Nexus by default), a workspace path
/// as a file tab (Cmd/Ctrl-click on a local Core opens it with the system app). The phone has no
/// file tabs, so it returns for file links (as NSH does).
pub fn open_link(s: &mut State, tx: &mut Tx, url: &str) {
    if let Some(sc) = scheme(url)
        && sc != "file"
    {
        if sc.eq_ignore_ascii_case("http") || sc.eq_ignore_ascii_case("https") {
            open_web(s, tx, url);
            return;
        }
        let page = url.split('#').next().unwrap_or(url);
        let (base, line, _) = parse_line_suffix(page);
        if line.is_none() || scheme(base).is_some() || !path_like(base) {
            let _ = tx.open_url(url);
            return;
        }
    }
    if s.is_phone() { return; }
    let root = link_root(s);
    let Some(target) = markdown_file_target(url, Some(&root), None) else {
        if !url.is_empty() && !url.starts_with('#') {
            s.notice = Some(link_outside_message(url));
        }
        return;
    };
    let folder_link = link_is_folder(url);
    let file = crate::editor::file_ref(s, &target.path);
    if alternate_click(tx) {
        open_file_system(s, tx, &file, target.line, target.col);
    } else if target.line.is_some() || s.project.is_none() {
        open_file_tab(s, tx, &file, target.line, target.col);
    } else {
        crate::panes::probe_link_directory(s, target.path.clone(), move |s, is_dir, tx| {
            if is_dir {
                crate::panes::reveal_link_directory(s, target.path);
            } else if folder_link {
                s.notice = Some(folder_unavailable_message(&target.path));
            } else {
                open_file_tab(s, tx, &file, target.line, target.col);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_relative_and_absolute_workspace_paths_but_not_outside_or_web_urls() {
        assert_eq!(markdown_file_path("../src/main.rs#L4", Some("/work/demo"), Some("docs/readme.md")).as_deref(), Some("src/main.rs"));
        assert_eq!(markdown_file_path("/work/demo/docs/guide.md", Some("/work/demo"), None).as_deref(), Some("docs/guide.md"));
        assert_eq!(markdown_file_path("../../outside", Some("/work/demo"), Some("docs/readme.md")), None);
        assert_eq!(markdown_file_path("https://example.test", Some("/work/demo"), None), None);
    }

    #[test]
    fn folder_links_are_named_by_a_trailing_slash_and_failures_say_why() {
        assert!(link_is_folder("src/ui/"));
        assert!(link_is_folder("/work/demo/docs/#top"));
        assert!(!link_is_folder("src/main.rs"));
        assert!(!link_is_folder("/"));
        assert_eq!(markdown_file_target("../../outside/", Some("/work/demo"), Some("docs/a.md")).map(|t| t.path), None);
        assert_eq!(link_outside_message("/etc/"), "Can't reveal /etc/: it is outside the workspace");
        assert_eq!(folder_unavailable_message("gone"), "Can't reveal gone: it is missing or not a folder");
    }

    #[test]
    fn code_spans_link_only_urls_and_paths() {
        for text in [
            "homepage/video/logo_crt/",
            "reports/nexus-retro-crt.svg",
            "nexus-rune/src/rows.rs",
            "src/ui.rs:1820",
            "Cargo.toml",
            "Cargo.toml:42",
            "README.md",
            ".gitignore",
            "main.py:12",
            "https://example.com/x",
            "origin/main",
        ] {
            assert_eq!(code_span_link(text).as_deref(), Some(text), "{text}");
        }
        for text in [
            "cargo check",
            "7c0e0c4",
            "verb()",
            "\"mcp_call\" => \"MCP call\"",
            "900×1200",
            "v0.7.2",
            "0.10",
            "Tx::mods()",
            "--flag",
            "Loader.load",
            "self.cache",
            "os.path",
            "example.com",
        ] {
            assert_eq!(code_span_link(text), None, "{text}");
        }
    }

    #[test]
    fn file_targets_keep_line_and_column_suffixes() {
        assert_eq!(
            markdown_file_target("src/ui.rs:1820", Some("/work/demo"), None),
            Some(FileTarget { path: "src/ui.rs".into(), line: Some(1820), col: None })
        );
        assert_eq!(
            markdown_file_target("src/ui.rs:1820:7", Some("/work/demo"), None),
            Some(FileTarget { path: "src/ui.rs".into(), line: Some(1820), col: Some(7) })
        );
        assert_eq!(
            markdown_file_target("Cargo.toml:42", Some("/work/demo"), None),
            Some(FileTarget { path: "Cargo.toml".into(), line: Some(42), col: None })
        );
        assert_eq!(
            markdown_file_target("file:///work/demo/src/lib.rs:12:3", Some("/work/demo"), None),
            Some(FileTarget { path: "src/lib.rs".into(), line: Some(12), col: Some(3) })
        );
    }

    #[test]
    fn non_loopback_errors_are_recognised() {
        for message in [
            "Open with system only works from the machine Core runs on",
            "loopback only",
        ] {
            let e = net::ApiError { status: Some(400), code: None, message: message.into(), body: None };
            assert!(non_loopback_error(&e), "{message}");
        }
        let e = net::ApiError { status: Some(404), code: None, message: "no such file".into(), body: None };
        assert!(!non_loopback_error(&e));
    }

    #[test]
    fn a_cmd_click_takes_the_other_browser() {
        assert_eq!(destination("nexus", false), "nexus");
        assert_eq!(destination("system", false), "system");
        assert_eq!(destination("nexus", true), "system");
        assert_eq!(destination("system", true), "nexus");
    }

    #[test]
    fn only_http_and_https_are_web_links() {
        for url in ["https://example.test/a", "HTTP://example.test", "http://example.test"] {
            let scheme = scheme(url).expect("scheme");
            assert!(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"), "{url}");
        }
        for url in ["mailto:dev@example.test", "file:///tmp/a", "nexus://thing"] {
            let scheme = scheme(url).expect("scheme");
            assert!(!(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")), "{url}");
        }
    }

    #[test]
    fn file_urls_and_line_suffixes_resolve_inside_the_workspace() {
        assert_eq!(markdown_file_path("file:///work/demo/src/lib.rs:12:3", Some("/work/demo"), None).as_deref(), Some("src/lib.rs"));
        assert_eq!(markdown_file_path("docs/a%20b.md", Some("/work/demo"), None).as_deref(), Some("docs/a b.md"));
        assert_eq!(markdown_file_path("#section", Some("/work/demo"), None), None);
        assert_eq!(markdown_file_path("mailto:dev@example.test", Some("/work/demo"), None), None);
    }

    #[test]
    fn code_spans_link_only_when_the_path_is_known_to_exist() {
        let cache = PathCache::default();
        // Slash commands and paths outside the workspace are never paths, whatever the cache says.
        assert_eq!(resolve_code_span("/btw", "p", "s", "/work/demo", &cache), (None, false));
        assert_eq!(resolve_code_span("../outside", "p", "s", "/work/demo", &cache), (None, false));

        // Unknown paths are plain code while one batched check is queued.
        assert_eq!(resolve_code_span("src/ui.rs:1820", "p", "s", "/work/demo", &cache), (None, true));
        // A pending path is not requested twice.
        assert_eq!(resolve_code_span("src/ui.rs:1820:7", "p", "s", "/work/demo", &cache), (None, false));

        cache.set_known("p", "s", "src/ui.rs", PathKind::File);
        assert_eq!(
            resolve_code_span("src/ui.rs:1820", "p", "s", "/work/demo", &cache),
            (Some("src/ui.rs:1820".into()), false)
        );

        cache.set_known("p", "s", "docs", PathKind::Dir);
        assert_eq!(
            resolve_code_span("docs/", "p", "s", "/work/demo", &cache),
            (Some("docs/".into()), false)
        );

        cache.set_known("p", "s", "missing.rs", PathKind::Missing);
        assert_eq!(resolve_code_span("missing.rs", "p", "s", "/work/demo", &cache), (None, false));

        // Web URLs never need an existence check.
        assert_eq!(
            resolve_code_span("https://example.com/x", "p", "s", "/work/demo", &cache),
            (Some("https://example.com/x".into()), false)
        );
    }

    #[test]
    fn existence_requests_batch_unique_paths_with_line_suffixes_stripped() {
        let cache = PathCache::default();
        assert_eq!(resolve_code_span("src/ui.rs:1820", "p", "s", "/work/demo", &cache), (None, true));
        assert_eq!(resolve_code_span("src/ui.rs:1820:7", "p", "s", "/work/demo", &cache), (None, false));
        assert_eq!(resolve_code_span("docs/guide.md:12", "p", "s", "/work/demo", &cache), (None, false));
        assert_eq!(resolve_code_span("https://example.com/a", "p", "s", "/work/demo", &cache), (Some("https://example.com/a".into()), false));
        assert_eq!(resolve_code_span("src/ui.rs", "p", "s", "/work/demo", &cache), (None, false));
        assert_eq!(resolve_code_span("src/ui.rs", "other", "s", "/work/demo", &cache), (None, false));

        let requests = cache.take_requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].project, "p");
        assert_eq!(requests[0].session, "s");
        assert_eq!(requests[0].paths, ["src/ui.rs", "docs/guide.md"]);
        assert_eq!(requests[1].project, "other");
        assert_eq!(requests[1].paths, ["src/ui.rs"]);

        // A missing answer keeps the span plain and is not requested again.
        cache.complete(&requests[0].keys, Some(&json!({"paths": {"src/ui.rs": "file", "docs/guide.md": "missing"}})));
        assert_eq!(
            resolve_code_span("src/ui.rs:1820", "p", "s", "/work/demo", &cache),
            (Some("src/ui.rs:1820".into()), false)
        );
        assert_eq!(resolve_code_span("docs/guide.md", "p", "s", "/work/demo", &cache), (None, false));

        // A failed request (for example an older Core's 404) leaves its paths plain code too.
        cache.complete(&requests[1].keys, None);
        assert_eq!(resolve_code_span("src/ui.rs", "other", "s", "/work/demo", &cache), (None, false));
        assert!(cache.take_requests().is_empty());
    }

    #[test]
    fn ordinary_links_use_text_colour_with_a_resting_underline() {
        let color = rune::Color::WHITE;
        let (span, hover) = text_link_style(color)("https://example.com").expect("style");
        assert_eq!(span.color, Some(color));
        assert_eq!(span.underline, Some(color));
        assert_eq!(hover.color, Some(color));
        assert_eq!(hover.underline, Some(color));
    }
}
