//! Markdown links in the timeline (NSH `markdown-links.ts` and Rune's `Markdown::on_link`): web
//! links open in the system browser, workspace file links open as file tabs. The path rules are
//! pure so they are tested without a window.

use rune::Tx;
use serde_json::json;

use crate::app::State;
use crate::layout::Tab;
use crate::net;

/// The notice when Core cannot open a tab in the Nexus browser and the link goes to the system one.
pub const NEXUS_UNAVAILABLE: &str = "Nexus browser unavailable — opened in system browser";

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

/// Resolve a Markdown file target within the workspace (NSH's `markdownFilePath`). `None` for web
/// URLs, empty or fragment-only links, and paths escaping the root.
pub fn markdown_file_path(url: &str, root: Option<&str>, source: Option<&str>) -> Option<String> {
    if url.is_empty() || url.starts_with('#') { return None; }
    if let Some(scheme) = scheme(url)
        && scheme != "file"
    {
        return None;
    }
    let mut path = url.strip_prefix("file://").unwrap_or(url);
    path = path.split('#').next().unwrap_or(path);
    let path = strip_line_suffix(path);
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
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Drop a `:line` or `:line:col` suffix without mistaking a Windows drive for one.
fn strip_line_suffix(path: &str) -> &str {
    let mut keep = path;
    for _ in 0..2 {
        let Some((head, tail)) = keep.rsplit_once(':') else { return keep };
        if tail.is_empty() || !tail.chars().all(|c| c.is_ascii_digit()) { return keep; }
        // `C:` at the start is a drive, not a line.
        if head.len() == 1 && head.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) { return keep; }
        keep = head;
    }
    keep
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
    let alternate = if cfg!(target_os = "macos") { tx.mods().cmd } else { tx.mods().ctrl };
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

/// Open a Markdown link: a web URL in the configured browser (Nexus by default), a workspace path
/// as a file tab. The phone has no file tabs, so it returns for file links (as NSH does).
pub fn open_link(s: &mut State, tx: &mut Tx, url: &str) {
    if let Some(scheme) = scheme(url)
        && scheme != "file"
    {
        if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
            open_web(s, tx, url);
        } else {
            let _ = tx.open_url(url);
        }
        return;
    }
    if s.is_phone() { return; }
    let root = s.model.selected().and_then(|id| s.model.sessions.get(id))
        .map(|ses| ses.directory.clone()).filter(|d| !d.is_empty())
        .or_else(|| s.project.as_ref().and_then(|p| s.model.projects.get(p)).map(|p| p.path.clone()))
        .unwrap_or_default();
    if let Some(path) = markdown_file_path(url, Some(&root), None) {
        crate::layout::open(s, Tab::File(crate::editor::file_ref(s, &path)));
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
}
