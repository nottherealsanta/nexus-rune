//! Markdown links in the timeline (NSH `markdown-links.ts` and Rune's `Markdown::on_link`): web
//! links open in the system browser, workspace file links open as file tabs. The path rules are
//! pure so they are tested without a window.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rune::{El, Link, LinkPaint, Span, Tx, col, el, text};
use serde_json::{Value, json};

use crate::app::State;
use crate::layout::Tab;
use crate::net;
use crate::open_path::{self, Place};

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
    if (candidate.starts_with("~/") || candidate.starts_with("file://"))
        && open_path::parse(&candidate, Some(root)).is_some()
    {
        return (Some(candidate), false);
    }
    let Some(target) = markdown_file_target(&candidate, Some(root), None) else {
        let absolute_like = candidate.starts_with('/') && candidate[1..].contains('/');
        if absolute_like && open_path::parse(&candidate, Some(root)).is_some() {
            return (Some(candidate), false);
        }
        return (None, false);
    };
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
    open_link_place(s, tx, url, if alternate_click(tx) { Place::Side } else { Place::Tab });
}

fn open_link_place(s: &mut State, tx: &mut Tx, url: &str, place: Place) {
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
    let Some(target) = open_path::parse(url, Some(&root)) else {
        if !url.is_empty() && !url.starts_with('#') {
            s.notice = Some(link_outside_message(url));
        }
        return;
    };
    open_path::open_link_target(s, tx, target, place, link_is_folder(url));
}

/// The workspace roots a plain-text link resolves against, built once per tool row or message
/// rather than for every line of output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkContext {
    pub root: String,
    pub roots: Vec<String>,
    pub phone: bool,
}

#[cfg(test)]
thread_local! {
    static ROOT_LIST_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Number of root lists built on this test thread (used to prove a row builds one, not one per line).
#[cfg(test)]
pub(crate) fn root_list_builds() -> usize { ROOT_LIST_BUILDS.with(|c| c.get()) }

/// Build the root context for one message or tool row. Phone layouts never attach text links,
/// so they skip walking the session list entirely.
pub fn link_context(s: &State) -> LinkContext {
    let root = link_root(s);
    if s.is_phone() { return LinkContext { root, roots: Vec::new(), phone: true }; }
    let roots = roots_for(s, &root);
    #[cfg(test)]
    ROOT_LIST_BUILDS.with(|c| c.set(c.get() + 1));
    LinkContext { root, roots, phone: false }
}

/// Every known workspace root the client can address: the focused root, the project path and its
/// sessions' directories, deduplicated with a `HashSet`.
pub fn link_roots(s: &State) -> Vec<String> {
    let root = link_root(s);
    roots_for(s, &root)
}

fn roots_for(s: &State, root: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut roots = Vec::new();
    let mut add = |root: &str| {
        let root = root.trim_end_matches('/');
        if !root.is_empty() && seen.insert(root.to_owned()) { roots.push(root.to_owned()); }
    };
    add(root);
    if let Some(project) = s.project.as_deref() {
        if let Some(path) = s.model.projects.get(project).map(|p| p.path.as_str()) { add(path); }
        for ses in s.model.sessions.values().filter(|v| v.project_id == project) { add(&ses.directory); }
    }
    roots
}

fn under_root(path: &str, root: &str) -> Option<String> {
    let root = root.trim_end_matches('/');
    if root.is_empty() { return None; }
    let rest = path.strip_prefix(root)?.strip_prefix('/')?;
    (!rest.is_empty()).then(|| rest.to_owned())
}

/// Hover text for a path link, classified from known roots without stat: the resolved path and
/// which action a click will take.
pub fn hover_text(url: &str, root: &str, roots: &[String], phone: bool) -> Option<String> {
    if phone { return None; }
    let target = open_path::parse(url, Some(root))?;
    let inside = under_root(&target.path, root).is_some()
        || roots.iter().any(|r| under_root(&target.path, r).is_some());
    let folder = link_is_folder(url);
    let action = match (inside, folder) {
        (true, true) => "Reveal in Files sidebar",
        (true, false) => "Open in a tab",
        (false, true) => "Open in Finder",
        (false, false) => "Open in a tab",
    };
    Some(format!("{}\n{action}", target.path))
}

/// The `link_help` callback for Markdown links and code spans: no state, no stat.
pub fn link_help_resolver(s: &State) -> impl Fn(&str) -> Option<String> + 'static {
    let ctx = link_context(s);
    let configured = configured(s).to_owned();
    move |url| {
        if let Some(sc) = scheme(url)
            && (sc.eq_ignore_ascii_case("http") || sc.eq_ignore_ascii_case("https"))
        {
            let dest = if destination(&configured, false) == "system" { "system browser" } else { "Nexus browser" };
            return Some(format!("{url}\nOpen in the {dest}"));
        }
        hover_text(url, &ctx.root, &ctx.roots, ctx.phone)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextLink {
    pub range: std::ops::Range<usize>,
    pub url: String,
    pub help: Option<String>,
}

const MAX_TEXT_LINKS: usize = 500;
const MAX_TEXT_LINK_BYTES: usize = 64 * 1024;

/// Real filesystem top-level directories that make an absolute plain-text candidate a path even
/// without a known extension. A bare route like `/api/fs/stat` is not one.
const FILESYSTEM_TOP_LEVEL: &[&str] = &[
    "Users", "home", "tmp", "private", "var", "etc", "opt", "usr", "Volumes", "Applications", "Library",
    "mnt", "srv", "root", "System", "bin", "sbin", "dev", "proc", "sys", "Network",
];

fn last_component(base: &str) -> &str {
    base.trim_end_matches('/').rsplit('/').next().unwrap_or(base)
}

fn plain_relative_candidate(candidate: &str) -> bool {
    let (base, _, _) = parse_line_suffix(candidate);
    let last = last_component(base);
    known_extension(last) || dotfile(last)
}

fn plain_absolute_candidate(candidate: &str) -> bool {
    let (base, _, _) = parse_line_suffix(candidate);
    let parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() < 2 { return false; }
    let last = parts[parts.len() - 1];
    known_extension(last) || dotfile(last) || FILESYSTEM_TOP_LEVEL.iter().any(|t| *t == parts[0])
}

/// File links in plain timeline/tool text: absolute paths, `~/...`, `file://` and relative paths.
/// Plain text is stricter than Markdown/code spans: relative candidates need a known extension or
/// dotfile in their last component, and absolute candidates need two components plus a known
/// extension, a dotfile, or a real filesystem top level. Scanning stops at 500 links or 64 KiB.
pub fn text_links(text: &str, ctx: &LinkContext) -> Vec<TextLink> {
    // Search output glues the matched text to its place (`src/a.rs:12:4:use x`): the link is the place only.
    fn match_location(token: &str) -> Option<usize> {
        let digits = |from: usize| token[from..].bytes().take_while(u8::is_ascii_digit).count();
        for (colon, _) in token.match_indices(':') {
            let line = digits(colon + 1);
            let mut end = colon + 1 + line;
            if colon == 0 || line == 0 || token.as_bytes().get(end) != Some(&b':') { continue; }
            let col = digits(end + 1);
            let after = end + 1 + col;
            if col > 0 && matches!(token.as_bytes().get(after), None | Some(b':')) { end = after; }
            return Some(end);
        }
        None
    }
    if ctx.root.is_empty() || ctx.phone { return Vec::new(); }
    let scan_end = if text.len() > MAX_TEXT_LINK_BYTES {
        let mut end = MAX_TEXT_LINK_BYTES;
        while end > 0 && !text.is_char_boundary(end) { end -= 1; }
        if text[end..].chars().next().is_some_and(|c| !c.is_whitespace()) {
            end = text[..end].rfind(char::is_whitespace).unwrap_or(0);
        }
        end
    } else {
        text.len()
    };
    let text = &text[..scan_end];
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() && out.len() < MAX_TEXT_LINKS {
        let mut chars = text[i..].char_indices();
        while let Some((at, c)) = chars.next() {
            if !c.is_whitespace() { break; }
            i += at + c.len_utf8();
        }
        if i >= text.len() { break; }
        let start = i;
        for (at, c) in text[i..].char_indices() {
            if c.is_whitespace() {
                i += at;
                break;
            }
            if at + c.len_utf8() == text.len() - i { i = text.len(); }
        }
        let raw = &text[start..i];
        let left = raw.len() - raw.trim_start_matches(|c: char| "([{<\"'`".contains(c)).len();
        let trimmed = raw.trim_start_matches(|c: char| "([{<\"'`".contains(c));
        let right = trimmed.trim_end_matches(|c: char| ".,;:!?)]}>\"'`".contains(c)).len();
        if right == 0 { continue; }
        let right = match_location(&trimmed[..right]).unwrap_or(right);
        let candidate = &trimmed[..right];
        if candidate.starts_with("http://") || candidate.starts_with("https://") || candidate.contains("://") && !candidate.starts_with("file://") { continue; }
        if candidate.starts_with('-') || candidate.contains('=') { continue; }
        let tilde_or_file = candidate.starts_with("~/") || candidate.starts_with("file://");
        let absolute_like = tilde_or_file
            || (candidate.starts_with('/') && candidate[1..].contains('/') && plain_absolute_candidate(candidate));
        let relative_like = !candidate.starts_with('/') && !tilde_or_file && plain_relative_candidate(candidate);
        if !(absolute_like || relative_like) { continue; }
        if open_path::parse(candidate, Some(&ctx.root)).is_none() { continue; }
        let range = start + left..start + left + right;
        let help = hover_text(candidate, &ctx.root, &ctx.roots, false);
        out.push(TextLink { range, url: candidate.to_owned(), help });
    }
    out
}

/// How a plain-text link looks: user messages keep the present accent at rest, while tool output
/// keeps the surrounding text colour with no underline until hovered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextLinkLook { Accent, Plain }

fn text_link_rest(range: std::ops::Range<usize>, color: rune::Color, look: TextLinkLook) -> Option<Span> {
    match look {
        TextLinkLook::Accent => Some(Span::new(range.start, range.end).color(color).underline(color)),
        TextLinkLook::Plain => None,
    }
}

fn text_link_hover(color: rune::Color) -> LinkPaint {
    LinkPaint::new().color(color).underline(color)
}

/// Give a plain text element file links for absolute, `~/`, `file://` and relative paths. The
/// context is built once per row/message; phone layouts return the element untouched, and the
/// plain tool look adds no spans so existing spans (error colours, line numbers) are not replaced.
pub fn attach_text_links(mut txt: El, ctx: &LinkContext, body: &str, color: rune::Color, look: TextLinkLook) -> El {
    if ctx.phone { return txt; }
    let links = text_links(body, ctx);
    if links.is_empty() { return txt; }
    let mut spans = Vec::new();
    for l in &links {
        if let Some(span) = text_link_rest(l.range.clone(), color, look) { spans.push(span); }
        let mut link = Link::new(l.range.clone(), l.url.clone()).hover(text_link_hover(color));
        if let Some(help) = &l.help { link = link.help(help.clone()); }
        txt = txt.link(link);
    }
    if !spans.is_empty() { txt = txt.spans(spans); }
    txt
        .on_link(|s: &mut State, url: &str, tx: &mut Tx| open_link(s, tx, url))
        .on_link_secondary(|s: &mut State, url: &str, p: rune::PointerPress, _: &mut Tx| open_menu(s, url, (p.x, p.y)))
}

#[derive(Clone, Debug, PartialEq)]
pub struct LinkMenu {
    pub url: String,
    pub at: (f32, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub enum LinkMenuAction {
    Open,
    OpenSide,
    RevealWorkspace { path: String, folder: bool },
    RevealHost(String),
    CopyPath(String),
}

/// Open the link context menu at `at` (desktop clients; the phone keeps its unchanged behaviour).
pub fn open_menu(s: &mut State, url: &str, at: (f32, f32)) {
    if s.is_phone() || url.is_empty() { return; }
    s.link_menu = Some(LinkMenu { url: url.to_owned(), at });
}

fn is_web(url: &str) -> bool {
    scheme(url).is_some_and(|s| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https"))
}

/// The context menu entries for a link, in order.
pub fn menu_entries(s: &State, url: &str) -> Vec<(String, LinkMenuAction)> {
    if is_web(url) {
        return vec![
            ("Open".into(), LinkMenuAction::Open),
            ("Open to the side".into(), LinkMenuAction::OpenSide),
            ("Copy link".into(), LinkMenuAction::CopyPath(url.to_owned())),
        ];
    }
    let root = link_root(s);
    let Some(target) = open_path::parse(url, Some(&root)) else { return Vec::new(); };
    let roots = link_roots(s);
    let focused_root = crate::panes::files_root(s).unwrap_or_else(|| root.clone());
    let rel_focused = under_root(&target.path, &focused_root);
    let workspace = rel_focused.is_some() || roots.iter().any(|r| under_root(&target.path, r).is_some());
    let folder = link_is_folder(url);
    let mut out = vec![
        ("Open".into(), LinkMenuAction::Open),
        ("Open to the side".into(), LinkMenuAction::OpenSide),
    ];
    if workspace && let Some(rel) = rel_focused {
        out.push(("Reveal in sidebar".into(), LinkMenuAction::RevealWorkspace { path: rel, folder }));
    } else if workspace && folder {
        out.push(("Reveal in Finder".into(), LinkMenuAction::RevealHost(target.path.clone())));
    } else {
        out.push(("Reveal in Finder".into(), LinkMenuAction::RevealHost(target.path.clone())));
    }
    out.push(("Copy path".into(), LinkMenuAction::CopyPath(target.path)));
    out
}

fn run_menu_action(s: &mut State, tx: &mut Tx, url: &str, action: &LinkMenuAction) {
    match action {
        LinkMenuAction::Open => open_link_place(s, tx, url, Place::Tab),
        LinkMenuAction::OpenSide => open_link_place(s, tx, url, Place::Side),
        LinkMenuAction::RevealWorkspace { path, folder } => {
            if *folder {
                crate::panes::reveal_link_directory(s, path.clone());
            } else {
                crate::panes::reveal_link_entry(s, path.clone());
            }
        }
        LinkMenuAction::RevealHost(path) => open_path::reveal(s, path),
        LinkMenuAction::CopyPath(path) => {
            tx.copy(path.clone());
            s.notice = Some("Copied path".into());
        }
    }
}

const MENU_WIDTH: f32 = 220.0;
const MENU_ITEM_H: f32 = 30.0;

/// The link context menu overlay, drawn beside the other popovers.
pub fn menu_view(s: &State, t: &crate::theme::Tokens, window: (f32, f32), layer: &mut Vec<El>) {
    let Some(menu) = &s.link_menu else { return };
    let entries = menu_entries(s, &menu.url);
    if entries.is_empty() { return; }
    let mut list = col().key("link-menu").gap(1.0).padding(4.0).radius(4.0).fill(t.raised).border(1.0, t.border_strong);
    for (i, (label, action)) in entries.into_iter().enumerate() {
        let url = menu.url.clone();
        list = list.child(el().key(format!("link-menu-{i}")).w_full().h(MENU_ITEM_H).px(10.0).center_y().radius(3.0)
            .role("button").label(label.clone()).hover_fill(t.hover)
            .child(text(label).font(crate::ui::BASE).color(t.text))
            .on_press(move |s: &mut State, tx: &mut Tx| {
                s.link_menu = None;
                run_menu_action(s, tx, &url, &action);
            }));
    }
    let height = entries_len(&menu.url, s) as f32 * (MENU_ITEM_H + 1.0) + 8.0;
    let x = menu.at.0.min(window.0 - MENU_WIDTH - 8.0).max(8.0);
    let y = menu.at.1.min(window.1 - height - 8.0).max(8.0);
    layer.push(el().key("link-menu-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut State| s.link_menu = None)
        .on_secondary_press(|s: &mut State, _, _| s.link_menu = None)
        .child(list.w(MENU_WIDTH).absolute(x, y)));
}

fn entries_len(url: &str, s: &State) -> usize {
    menu_entries(s, url).len()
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

    fn state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        State::new(app.handle())
    }

    #[test]
    fn hover_names_the_resolved_path_and_the_action_from_known_roots() {
        let roots = vec!["/work/demo".to_owned()];
        assert_eq!(hover_text("src/a.rs:12:4", "/work/demo", &roots, false).as_deref(), Some("/work/demo/src/a.rs\nOpen in a tab"));
        assert_eq!(hover_text("src/", "/work/demo", &roots, false).as_deref(), Some("/work/demo/src\nReveal in Files sidebar"));
        assert_eq!(hover_text("/tmp/x.txt", "/work/demo", &roots, false).as_deref(), Some("/tmp/x.txt\nOpen in a tab"));
        assert_eq!(hover_text("/tmp/dir/", "/work/demo", &roots, false).as_deref(), Some("/tmp/dir\nOpen in Finder"));
        assert_eq!(hover_text("~/note.md", "/work/demo", &roots, false).as_deref(), Some("~/note.md\nOpen in a tab"));
        assert_eq!(hover_text("/tmp/x.txt", "/work/demo", &roots, true), None);
    }

    #[test]
    fn context_menu_offers_open_side_reveal_and_copy_path() {
        let mut s = state();
        s.project = Some("p1".into());
        s.model.projects.insert("p1".into(), crate::model::Project {
            id: "p1".into(), name: "demo".into(), path: "/work/demo".into(), position: 0, status: "current".into(), created: 1.0,
        });
        let entries = menu_entries(&s, "src/a.rs:12");
        let labels: Vec<&str> = entries.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, ["Open", "Open to the side", "Reveal in sidebar", "Copy path"]);
        assert_eq!(entries[2].1, LinkMenuAction::RevealWorkspace { path: "src/a.rs".into(), folder: false });
        assert_eq!(entries[3].1, LinkMenuAction::CopyPath("/work/demo/src/a.rs".into()));

        let entries = menu_entries(&s, "/tmp/dir/");
        assert_eq!(entries[2], ("Reveal in Finder".into(), LinkMenuAction::RevealHost("/tmp/dir".into())));
        let entries = menu_entries(&s, "https://example.test/docs");
        assert_eq!(entries[0].0, "Open");
        assert_eq!(entries[2], ("Copy link".into(), LinkMenuAction::CopyPath("https://example.test/docs".into())));
    }

    #[test]
    fn plain_text_links_find_absolute_tilde_file_and_relative_paths() {
        let ctx = LinkContext { root: "/work/demo".into(), roots: vec!["/work/demo".to_owned()], phone: false };
        let body = "see /tmp/a.txt:3, ~/notes.md and file:///tmp/b.txt plus src/main.rs:9 (not https://x.test/a or /btw)";
        let links = text_links(body, &ctx);
        let urls: Vec<&str> = links.iter().map(|l| l.url.as_str()).collect();
        assert_eq!(urls, ["/tmp/a.txt:3", "~/notes.md", "file:///tmp/b.txt", "src/main.rs:9"]);
        for l in &links { assert_eq!(&body[l.range.clone()], l.url); }
        assert!(links[0].help.as_deref().unwrap_or_default().contains("/tmp/a.txt"));
        assert!(links[3].help.as_deref().unwrap_or_default().contains("/work/demo/src/main.rs"));
    }

    #[test]
    fn search_output_links_the_place_and_not_the_matched_text() {
        let ctx = LinkContext { root: "/work/demo".into(), roots: vec!["/work/demo".to_owned()], phone: false };
        let body = "src/a.tsx:1:// note\nsrc/a.tsx:2:export const x=1\nsrc/b.rs:12:4:use café::x;\n/tmp/c.py:7:url=http://x.test/a 12:30:45 src/d.rs:3:9";
        let links = text_links(body, &ctx);
        let urls: Vec<&str> = links.iter().map(|l| l.url.as_str()).collect();
        assert_eq!(urls, ["src/a.tsx:1", "src/a.tsx:2", "src/b.rs:12:4", "/tmp/c.py:7", "src/d.rs:3:9"]);
        for l in &links { assert_eq!(&body[l.range.clone()], l.url); }
    }

    #[test]
    fn plain_text_rejects_routes_slashes_and_years_but_keeps_real_paths() {
        let ctx = LinkContext { root: "/work/demo".into(), roots: vec!["/work/demo".to_owned()], phone: false };
        let body = "and/or application/json 2026/12/23 origin/main /api/fs/stat /api/fs/stat.json /tmp/a /Users/santa/repo /var/log /opt/foo/bar.txt /foo/bar /foo/bar.txt src/main.rs:9 src/.env .env ~/notes ~/.bashrc file:///tmp/x";
        let links = text_links(body, &ctx);
        let urls: Vec<&str> = links.iter().map(|l| l.url.as_str()).collect();
        assert_eq!(urls, [
            "/api/fs/stat.json", "/tmp/a", "/Users/santa/repo", "/var/log", "/opt/foo/bar.txt", "/foo/bar.txt",
            "src/main.rs:9", "src/.env", ".env", "~/notes", "~/.bashrc", "file:///tmp/x",
        ]);
    }

    #[test]
    fn plain_text_scanning_caps_at_500_links_and_64_kib() {
        let ctx = LinkContext { root: "/work/demo".into(), roots: vec!["/work/demo".to_owned()], phone: false };
        let many = "/tmp/a.txt ".repeat(600);
        assert_eq!(text_links(&many, &ctx).len(), 500);

        let mut body = "/tmp/first.txt\n".to_owned();
        body.push_str(&"x".repeat(MAX_TEXT_LINK_BYTES));
        body.push_str("\n/tmp/last.txt\n");
        let links = text_links(&body, &ctx);
        let urls: Vec<&str> = links.iter().map(|l| l.url.as_str()).collect();
        assert_eq!(urls, ["/tmp/first.txt"]);

        // A token cut by the 64 KiB boundary is not turned into a shorter link.
        let mut cut = "x".repeat(MAX_TEXT_LINK_BYTES - 4);
        cut.push_str(" /tmp/a.txt");
        assert!(text_links(&cut, &ctx).is_empty());
    }

    #[test]
    fn plain_text_looks_keep_accent_for_users_and_underline_only_on_hover_for_tools() {
        let accent = rune::Color::WHITE;
        assert_eq!(text_link_rest(0..4, accent, TextLinkLook::Plain), None);
        let hover = text_link_hover(accent);
        assert_eq!(hover.color, Some(accent));
        assert_eq!(hover.underline, Some(accent));
        let rest = text_link_rest(0..4, accent, TextLinkLook::Accent).expect("accent rest");
        assert_eq!(rest.color, Some(accent));
        assert_eq!(rest.underline, Some(accent));
    }

    #[test]
    fn phone_layout_returns_the_text_element_without_attaching_links() {
        let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.phone_layout.set(true);
        s.project = Some("p".into());
        s.model.projects.insert("p".into(), crate::model::Project { id: "p".into(), path: "/work/demo".into(), ..Default::default() });
        let builds = root_list_builds();
        let ctx = link_context(&s);
        assert!(ctx.phone && ctx.roots.is_empty());
        assert_eq!(root_list_builds(), builds);
        const BODY: &str = "see /tmp/a.txt and src/main.rs";
        let render = |s: &State, _: &mut rune::Cx<State>| {
            let ctx = link_context(s);
            let txt = text(BODY.to_owned()).key("phone-text").font(rune::TextStyle::new(16.0, 400.0)).color(rune::Color::WHITE).wrap().selectable(true);
            attach_text_links(txt, &ctx, BODY, rune::Color::BLACK, TextLinkLook::Plain)
        };
        let mut rt = rune::Runtime::new(s, render, (390.0, 844.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("/tmp/a.txt").is_none(), "phone text must not get links");
        assert!(rt.find("src/main.rs").is_none(), "phone text must not get links");
        let e = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("phone-text")).expect("text");
        assert_eq!(e.text.as_deref(), Some(BODY));
        assert_eq!(e.text_color, Some(rune::Color::WHITE));
    }

    #[test]
    fn link_roots_are_deduped_with_a_hash_set() {
        let mut s = state();
        s.project = Some("p".into());
        s.model.projects.insert("p".into(), crate::model::Project { id: "p".into(), path: "/work/demo/".into(), ..Default::default() });
        for i in 0..100 {
            let mut ses = crate::model::Session::default();
            ses.id = format!("s{i}");
            ses.project_id = "p".into();
            ses.directory = if i % 2 == 0 { "/work/demo".into() } else { "/work/demo/wt".into() };
            s.model.sessions.insert(ses.id.clone(), ses);
        }
        assert_eq!(link_roots(&s), ["/work/demo", "/work/demo/wt"]);
    }

    #[test]
    fn absolute_code_spans_are_links_without_an_existence_request() {
        let cache = PathCache::default();
        assert_eq!(resolve_code_span("/tmp/a.txt", "p", "s", "/work/demo", &cache), (Some("/tmp/a.txt".into()), false));
        assert_eq!(resolve_code_span("~/a.txt:2", "p", "s", "/work/demo", &cache), (Some("~/a.txt:2".into()), false));
        assert!(cache.take_requests().is_empty());
    }
}
