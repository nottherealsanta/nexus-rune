//! The Files editor (plan 64 audit 5.1; NSH `ui/editor.tsx`, Core's K10 write): a file tab is an editable buffer over
//! the file Core read. Save writes it back with the `revision` that read returned (`PUT …/file`, 409 when the file
//! moved on); the dirty marker, the close-with-unsaved prompt, find/replace and the Markdown source/preview toggle live
//! here, over rune-kit's `CodeEditor` and `FindBar`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, atomic::AtomicBool};

use rune::{Caret, El, Key, KeyEvent, Mods, Player, PlayerState, ScrollSpec, Span, TextEdit, TextHighlight, Tx, col, el, row, text};
use rune_kit::{CodeEditor, FindBar, IndentStyle, Kit, ScrollBar, Slider, Switch};
use serde_json::{Value, json};

use crate::app::State;
use crate::icons;
use crate::layout::{FileDoc, FileInfo, FileRef, ImageDoc, Tab, VideoDoc};
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META, MONO};

pub mod markdown_edit;
pub mod ops;
pub mod settings;
pub mod status;
pub mod tabs;

/// One open file: the text being edited and what Core last had.
pub struct FileBuf {
    pub edit: TextEdit,
    /// The saved text (what Core last had), so dirty is a comparison.
    pub base: String,
    pub revision: String,
    /// The project, workspace root and path this buffer belongs to, and the session that resolved it.
    pub file: crate::layout::FileRef,
    pub session: Option<String>,
    pub saving: bool,
    /// The file changed on disk since it was read: reload, or the text stays unsaved.
    pub stale: bool,
    pub error: Option<String>,
}

impl FileBuf {
    pub fn dirty(&self) -> bool { self.edit.text != self.base }
}

/// A `files.changed` event names the buffer it touches: same project and workspace, and the path (or
/// `polling`/`all`/an omitted count, which Core uses when it could not list every path).
pub fn touches(project: &str, workspace: &str, path: &str, revision: &str, ev: &Value) -> bool {
    let d = ev.get("data").unwrap_or(ev);
    let text = |k: &str| d.get(k).and_then(Value::as_str);
    if text("project_id") != Some(project) { return false; }
    if let Some(w) = text("workspace") { if w != workspace { return false; } }
    if text("revision").is_some_and(|r| r == revision) { return false; }
    let paths = || d.get("paths").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
    text("path") == Some(path) || paths().any(|p| p == path)
        || d.get("polling").and_then(Value::as_bool) == Some(true)
        || d.get("all").and_then(Value::as_bool) == Some(true)
        || d.get("omitted").and_then(Value::as_u64).unwrap_or(0) > 0
}

pub struct Find {
    pub query: TextEdit,
    pub replace: TextEdit,
    pub case: bool,
    pub regex: bool,
    pub word: bool,
    pub current: usize,
}

pub struct Editor {
    pub goto: Option<(String, TextEdit)>,
    pub bufs: HashMap<String, FileBuf>,
    pub find: Option<Find>,
    /// A line/column to reveal as soon as Core's file read fills the buffer.
    pub pending_lines: HashMap<String, (usize, Option<usize>)>,
    /// Files whose line jump waits for the editor's measured height before scrolling.
    pub pending_reveal: HashSet<String>,
    /// The tab body's measured height per open file: the editor fills it instead of shrinking to its text.
    pub heights: HashMap<String, f32>,
    /// Markdown editing views and their persisted Rune-local default.
    pub markdown: markdown_edit::State,
    /// Rune-local editor settings (save formatting and indentation guides), saved per client.
    pub settings: settings::EditorSettings,
    /// Whether the non-Markdown Editor settings row is open.
    pub settings_open: bool,
    pub wrap: bool,
    pub whitespace: bool,
    pub status_picker: Option<status::Picker>,
    pub language_overrides: HashMap<String, String>,
    pub indent_overrides: HashMap<String, status::IndentChoice>,
}

impl Default for Editor {
    fn default() -> Self {
        Editor {
            goto: None,
            bufs: HashMap::new(),
            find: None,
            pending_lines: HashMap::new(),
            pending_reveal: HashSet::new(),
            heights: HashMap::new(),
            markdown: Default::default(),
            settings: settings::load(),
            settings_open: false,
            wrap: true,
            whitespace: false,
            status_picker: None,
            language_overrides: HashMap::new(),
            indent_overrides: HashMap::new(),
        }
    }
}

pub fn is_markdown(path: &str) -> bool { path.ends_with(".md") || path.ends_with(".markdown") }

/// Rune's `ImageCache` decodes these (SVG included): a file tab for one shows the image viewer instead of text.
pub fn is_image(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg")
}

/// Containers Rune's native (AVPlayer/Media Foundation) and web video backends open: a file tab plays them.
pub fn is_video(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    matches!(ext.as_str(), "mp4" | "m4v" | "mov" | "webm")
}

/// A failed player (an unsupported platform, such as iOS, or a clip Core could not serve) falls back to
/// the same info card as other binaries.
pub fn video_failed(state: &PlayerState) -> bool { matches!(state, PlayerState::Failed(_)) }

/// The MIME type a file's extension names, for the image header and the info card.
pub fn mime_for(path: &str) -> Option<String> {
    let ext = path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "gif" => "image/gif", "webp" => "image/webp",
        "bmp" => "image/bmp", "ico" => "image/x-icon", "svg" => "image/svg+xml", "mp4" => "video/mp4",
        "m4v" => "video/x-m4v", "webm" => "video/webm", "mov" => "video/quicktime", "pdf" => "application/pdf",
        "rs" => "text/plain", "md" => "text/markdown", "json" => "application/json", "toml" => "text/plain",
        _ => return None,
    }.to_owned())
}

/// Core's text route said the file is not text (`415 not_text`): its body names why.
pub fn not_text(e: &net::ApiError) -> bool {
    e.status == Some(415) && (e.code.as_deref() == Some("not_text")
        || e.body.as_ref().is_some_and(|b| b.get("error").and_then(serde_json::Value::as_str) == Some("not_text")))
}

/// The facts the info card shows from the 415 body (and the message as a fallback).
pub fn file_info(e: &net::ApiError) -> FileInfo {
    let body = e.body.as_ref();
    let text = |k: &str| body.and_then(|b| b.get(k)).and_then(serde_json::Value::as_str).map(str::to_owned);
    FileInfo {
        mime: text("mime"),
        size: body.and_then(|b| b.get("size")).and_then(serde_json::Value::as_u64),
        reason: text("reason").unwrap_or_else(|| "binary".into()),
    }
}

/// The info card's reason line, exactly as the TUI says it.
pub fn reason_label(reason: &str) -> &'static str {
    match reason {
        "too_large" => "File too large for the editor (max 1 MiB)",
        _ => "Binary file",
    }
}

/// The extra note for a file over the 1 MiB editor cap: why it opens in the system editor instead.
pub fn large_file_note(reason: &str) -> Option<&'static str> {
    (reason == "too_large").then_some("Files over 1 MiB open in your system editor.")
}

pub fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut v = n as f64;
    let mut unit = 0;
    while v >= 1024.0 && unit + 1 < UNITS.len() { v /= 1024.0; unit += 1; }
    if unit == 0 { format!("{n} B") } else { format!("{v:.1} {}", UNITS[unit]) }
}

/// The image viewer's one-line facts: dimensions once decoded, plus the file size.
pub fn image_caption(doc: &ImageDoc) -> String {
    let size = doc.size.map(format_bytes);
    match (doc.image.as_ref().and_then(rune::Image::intrinsic_size), size) {
        (Some([w, h]), Some(s)) => format!("{} × {} · {s}", w.round() as u64, h.round() as u64),
        (Some([w, h]), None) => format!("{} × {}", w.round() as u64, h.round() as u64),
        (None, Some(s)) => s,
        (None, None) => String::new(),
    }
}

/// A clip position as `m:ss` or `h:mm:ss`.
pub fn format_time(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// The video header's facts: resolution and duration once the player knows them, plus the file size.
pub fn video_caption(doc: &VideoDoc) -> String {
    let mut parts = Vec::new();
    if let Some((w, h)) = doc.player.natural_size() { parts.push(format!("{w} × {h}")); }
    if let Some(d) = doc.player.duration() { parts.push(format_time(d)); }
    if let Some(size) = doc.info.size { parts.push(format_bytes(size)); }
    parts.join(" · ")
}

/// Rune-kit's highlighter language name for a path: the toolkit's full basename/extension path
/// table (Dockerfile, Makefile, TSX, TOML, YAML, SQL, Swift, Kotlin, ...) plus shell dotfiles
/// that have no extension.
pub fn language(path: &str) -> Option<String> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    let dotfile = match lower.as_str() {
        ".zshrc" | ".zshenv" | ".zprofile" | ".zlogin" | ".zlogout" => Some("zsh"),
        ".bashrc" | ".bash_profile" | ".bash_login" | ".bash_logout" | ".profile" => Some("bash"),
        ".gitignore" | ".gitattributes" | ".dockerignore" | ".editorconfig" => Some("plain"),
        "containerfile" => Some("dockerfile"),
        _ => None,
    };
    if let Some(lang) = dotfile { return Some(lang.to_owned()); }
    rune_kit::syntax::lang_for_path(path).filter(|lang| !lang.is_empty()).map(str::to_owned)
}

pub fn find_options(f: &Find) -> ops::FindOptions {
    ops::FindOptions { case_sensitive: f.case, regex: f.regex, whole_word: f.word }
}

// ----------------------------------------------------------------------------------------------- find

/// The file a pane action names: the focused session's workspace (a worktree) or the project root.
pub fn file_ref(s: &State, path: &str) -> FileRef {
    let project = s.project.clone().unwrap_or_default();
    let root = s.model.selected().and_then(|id| s.model.sessions.get(id))
        .map(|v| v.directory.clone()).filter(|d| !d.is_empty())
        .or_else(|| s.model.projects.get(&project).map(|p| p.path.clone())).unwrap_or_default();
    FileRef { project, root: root.trim_end_matches('/').to_owned(), path: path.to_owned() }
}

/// A session that reads `root` (the focused one when it matches), so a restored or carried tab reads its own worktree.
pub fn session_for_root(s: &State, project: &str, root: &str) -> Option<String> {
    let want = root.trim_end_matches('/');
    let matches = |v: &&crate::model::Session| v.project_id == project && v.directory.trim_end_matches('/') == want;
    s.model.selected().and_then(|id| s.model.sessions.get(id)).filter(|v| matches(v)).map(|v| v.id.clone())
        .or_else(|| s.model.sessions.values().filter(|v| matches(v)).min_by_key(|v| v.id.clone()).map(|v| v.id.clone()))
}

/// Byte ranges of every match of `query` in `text` (at most 5,000).
pub fn matches(text: &str, query: &str, case: bool) -> Vec<(usize, usize)> {
    ops::find_matches(text, query, ops::FindOptions::literal(case)).unwrap_or_default()
}

/// `text` with every match replaced, and how many were.
pub fn replace_all(text: &str, query: &str, with: &str, case: bool) -> (String, usize) {
    ops::replace_all_matches(text, query, with, ops::FindOptions::literal(case)).unwrap_or_else(|_| (text.to_owned(), 0))
}

/// The match count line: `3 matches`, `2 of 3`, or nothing.
pub fn count_label(query: &str, total: usize, current: Option<usize>) -> String {
    if query.is_empty() { return String::new(); }
    match current { Some(c) if total > 0 => format!("{} of {total}", c + 1), _ => format!("{total} {}", if total == 1 { "match" } else { "matches" }) }
}

/// The file of the focused group's file tab.
pub fn active_file(s: &State) -> Option<FileRef> {
    match s.layout.focused().active_tab() { Some(Tab::File(f)) => Some(f.clone()), _ => None }
}

pub mod navigation;

pub fn open_find(s: &mut State, tx: &mut Tx) {
    show_search(s, tx, "file-find-input");
}

pub fn open_replace(s: &mut State, tx: &mut Tx) {
    show_search(s, tx, "file-replace-input");
}

fn show_search(s: &mut State, tx: &mut Tx, focus: &str) {
    let Some(file) = active_file(s) else { return };
    if !s.editor.bufs.contains_key(&file.id()) { return; }
    navigation::source(s, &file);
    s.editor.goto = None;
    s.editor.find.get_or_insert_with(|| Find { query: TextEdit::new(""), replace: TextEdit::new(""), case: false, regex: false, word: false, current: 0 });
    tx.focus(focus.to_owned(), true);
}

/// Move to the next or previous match: the buffer's caret goes there and the view follows.
pub fn step(s: &mut State, forward: bool, tx: &mut Tx) {
    let Some(file) = active_file(s) else { return };
    let id = file.id();
    let Some(find) = s.editor.find.as_mut() else { return };
    let Some(buf) = s.editor.bufs.get_mut(&id) else { return };
    let all = ops::find_matches(&buf.edit.text, &find.query.text, find_options(find)).unwrap_or_default();
    if all.is_empty() { return; }
    find.current = if forward { (find.current + 1) % all.len() } else { (find.current + all.len() - 1) % all.len() };
    let (a, b) = all[find.current];
    buf.edit.anchor = a;
    buf.edit.focus = b;
    // The CodeEditor's active-line marker is laid out at the caret's visual row (wrapped lines included),
    // so revealing it scrolls exactly to the match instead of estimating by logical line number.
    tx.scroll_into_view_in(format!("editor-scroll:{}", file.path), "active-line");
}

/// The byte range `(anchor, focus)` for a 1-based line and optional 1-based column.
fn line_selection(text: &str, line: usize, col: Option<usize>) -> (usize, usize) {
    let line = line.max(1);
    let (mut start, mut current, mut end) = (0usize, 1usize, text.len());
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            if current == line { end = i; break; }
            current += 1;
            start = i + 1;
        }
    }
    let Some(col) = col else { return (start, end) };
    let col = col.max(1);
    let focus = start + text[start..end].char_indices().nth(col - 1).map_or(end - start, |(i, _)| i);
    (start, focus)
}

fn apply_line(buf: &mut FileBuf, line: usize, col: Option<usize>) {
    let (anchor, focus) = line_selection(&buf.edit.text, line, col);
    buf.edit.anchor = anchor;
    buf.edit.focus = focus;
}

/// Scroll to and select a 1-based line in a file tab, or remember the target until the buffer loads.
pub fn jump_to_line(s: &mut State, tx: &mut Tx, file: &FileRef, line: usize, col: Option<usize>) {
    if is_image(&file.path) || is_video(&file.path) { return; }
    let id = file.id();
    if is_markdown(&file.path) {
        let key = format!("source:{id}");
        if !s.toggled.contains(&key) { s.toggle(&key); }
    }
    if let Some(buf) = s.editor.bufs.get_mut(&id) {
        apply_line(buf, line, col);
        reveal_line(tx, &file.path);
        s.model.bump();
    } else {
        s.editor.pending_lines.insert(id, (line, col));
    }
}

/// Reveal the editor's active-line marker (laid out at the caret's visual row, wrapped lines included).
pub fn reveal_line(tx: &mut Tx, path: &str) {
    tx.focus(format!("editor:{path}"), false);
    tx.scroll_into_view_in(format!("editor-scroll:{path}"), "active-line");
}

fn replace_current(s: &mut State) {
    let Some(file) = active_file(s) else { return };
    let id = file.id();
    let (Some(find), Some(buf)) = (s.editor.find.as_mut(), s.editor.bufs.get_mut(&id)) else { return };
    let opts = find_options(find);
    let (text, range) = ops::replace_nth_matches(&buf.edit.text, &find.query.text, &find.replace.text, opts, find.current)
        .unwrap_or_else(|_| (buf.edit.text.clone(), None));
    let Some((_, end)) = range else { return };
    if text != buf.edit.text {
        buf.edit.replace_text_recorded(text);
        buf.edit.set_caret(end);
        s.model.bump();
    }
}

fn replace_everything(s: &mut State) {
    let Some(file) = active_file(s) else { return };
    let id = file.id();
    let (Some(find), Some(buf)) = (s.editor.find.as_ref(), s.editor.bufs.get_mut(&id)) else { return };
    let (t, n) = ops::replace_all_matches(&buf.edit.text, &find.query.text, &find.replace.text, find_options(find))
        .unwrap_or_else(|_| (buf.edit.text.clone(), 0));
    if n > 0 {
        buf.edit.replace_text_recorded(t);
        s.notice = Some(format!("Replaced {n}"));
        s.model.bump();
    }
}

// ------------------------------------------------------------------------------------- editing ops

fn active_id(s: &State) -> Option<String> { active_file(s).map(|f| f.id()) }

fn apply_text_carets(edit: &mut TextEdit, text: String, carets: Vec<Caret>) -> bool {
    let changed = text != edit.text;
    if changed { edit.replace_text_recorded(text); }
    if let Some((primary, rest)) = carets.split_first() {
        edit.set_carets(*primary, rest.iter().copied());
    }
    changed
}

pub fn language_for(s: &State, id: &str, path: &str) -> Option<String> {
    s.editor.language_overrides.get(id).cloned().or_else(|| language(path))
}

pub fn indent_choice(s: &State, id: &str) -> status::IndentChoice {
    s.editor.indent_overrides.get(id).copied().unwrap_or_default()
}

pub fn effective_indent(s: &State, id: &str, text: &str) -> ops::Indent {
    indent_choice(s, id).effective(text)
}

pub fn indent_style(indent: ops::Indent) -> IndentStyle {
    match indent { ops::Indent::Spaces(n) => IndentStyle::Spaces(n), ops::Indent::Tabs => IndentStyle::Tabs }
}

pub fn next_occurrence(s: &mut State) {
    let Some(id) = active_id(s) else { return };
    let Some(buf) = s.editor.bufs.get_mut(&id) else { return };
    let carets = ops::next_occurrence(&buf.edit.text, &buf.edit.carets());
    let text = buf.edit.text.clone();
    if apply_text_carets(&mut buf.edit, text, carets) { s.model.bump(); }
    s.model.bump();
}

pub fn add_caret_vertical(s: &mut State, down: bool) {
    let Some(id) = active_id(s) else { return };
    let Some(buf) = s.editor.bufs.get_mut(&id) else { return };
    let added = if down { buf.edit.add_caret_below(None) } else { buf.edit.add_caret_above(None) };
    if added { s.model.bump(); }
}

/// Escape with several carets collapses to the primary caret first.
pub fn collapse_carets(s: &mut State) -> bool {
    let Some(id) = active_id(s) else { return false };
    let Some(buf) = s.editor.bufs.get_mut(&id) else { return false };
    let had = buf.edit.carets().len() > 1;
    buf.edit.clear_extra_carets();
    had
}

pub fn move_line(s: &mut State, up: bool) {
    let Some(id) = active_id(s) else { return };
    let Some(buf) = s.editor.bufs.get_mut(&id) else { return };
    let (text, carets) = if up { ops::move_lines_up(&buf.edit.text, &buf.edit.carets()) } else { ops::move_lines_down(&buf.edit.text, &buf.edit.carets()) };
    apply_text_carets(&mut buf.edit, text, carets);
    s.model.bump();
}

pub fn duplicate_line(s: &mut State, up: bool) {
    let Some(id) = active_id(s) else { return };
    let Some(buf) = s.editor.bufs.get_mut(&id) else { return };
    let (text, carets) = if up { ops::duplicate_lines_up(&buf.edit.text, &buf.edit.carets()) } else { ops::duplicate_lines_down(&buf.edit.text, &buf.edit.carets()) };
    apply_text_carets(&mut buf.edit, text, carets);
    s.model.bump();
}

pub fn toggle_comment(s: &mut State) {
    let Some(file) = active_file(s) else { return };
    let id = file.id();
    let lang = language_for(s, &id, &file.path);
    let Some(buf) = s.editor.bufs.get_mut(&id) else { return };
    let (text, carets) = ops::toggle_comment(&buf.edit.text, &buf.edit.carets(), lang.as_deref());
    apply_text_carets(&mut buf.edit, text, carets);
    s.model.bump();
}

pub fn indent_selection(s: &mut State, outdent: bool) {
    let Some(id) = active_id(s) else { return };
    let indent = s.editor.bufs.get(&id).map(|b| effective_indent(s, &id, &b.edit.text)).unwrap_or(ops::Indent::Spaces(4));
    let Some(buf) = s.editor.bufs.get_mut(&id) else { return };
    let (text, carets) = if outdent { ops::outdent_selection(&buf.edit.text, &buf.edit.carets(), indent) } else { ops::indent_selection(&buf.edit.text, &buf.edit.carets(), indent) };
    apply_text_carets(&mut buf.edit, text, carets);
    s.model.bump();
}

pub fn indent_tab(s: &mut State) {
    let Some(id) = active_id(s) else { return };
    let indent = s.editor.bufs.get(&id).map(|b| effective_indent(s, &id, &b.edit.text)).unwrap_or(ops::Indent::Spaces(4));
    let Some(buf) = s.editor.bufs.get_mut(&id) else { return };
    let (text, carets) = ops::indent_tab(&buf.edit.text, &buf.edit.carets(), indent);
    apply_text_carets(&mut buf.edit, text, carets);
    s.model.bump();
}

pub fn toggle_wrap(s: &mut State) { s.editor.wrap = !s.editor.wrap; s.model.bump(); }
pub fn toggle_whitespace(s: &mut State) { s.editor.whitespace = !s.editor.whitespace; s.model.bump(); }
pub fn toggle_settings(s: &mut State) { s.editor.settings_open = !s.editor.settings_open; s.model.bump(); }

pub fn set_trim_trailing(s: &mut State, on: bool) {
    s.editor.settings.trim_trailing = on;
    if let Err(e) = settings::save(s.editor.settings) { s.notice = Some(format!("Could not save editor settings: {e}")); }
    s.model.bump();
}

pub fn set_final_newline(s: &mut State, on: bool) {
    s.editor.settings.final_newline = on;
    if let Err(e) = settings::save(s.editor.settings) { s.notice = Some(format!("Could not save editor settings: {e}")); }
    s.model.bump();
}

pub fn set_indent_guides(s: &mut State, on: bool) {
    s.editor.settings.indent_guides = on;
    if let Err(e) = settings::save(s.editor.settings) { s.notice = Some(format!("Could not save editor settings: {e}")); }
    s.model.bump();
}

pub fn choose_language(s: &mut State, language: Option<String>) {
    let Some(id) = active_id(s) else { return };
    match language {
        Some(lang) => { s.editor.language_overrides.insert(id, lang); }
        None => { s.editor.language_overrides.remove(&id); }
    }
    s.editor.status_picker = None;
    s.model.bump();
}

pub fn choose_indent(s: &mut State, choice: status::IndentChoice) {
    let Some(id) = active_id(s) else { return };
    if choice == status::IndentChoice::Detect { s.editor.indent_overrides.remove(&id); }
    else { s.editor.indent_overrides.insert(id, choice); }
    s.editor.status_picker = None;
    s.model.bump();
}

/// Key chords for the active source editor. Handled before the toolkit's editing keys so chords
/// like `⌥↑`/`⇧⌥↓`/`⌘D` never reach the text field's own movement or the app's global map.
pub fn editor_key(s: &mut State, id: &str, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !s.editor.bufs.contains_key(id) { return false; }
    let plain = ev.mods == Mods::default();
    if ev.key == Key::Escape && plain {
        if collapse_carets(s) { tx.instant(); return true; }
        return false;
    }
    if ev.key == Key::Tab && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt {
        let composing = s.editor.bufs.get(id).is_some_and(|b| b.edit.is_composing());
        if composing { return false; }
        if ev.mods.shift { indent_selection(s, true); } else { indent_tab(s); }
        tx.instant();
        return true;
    }
    let chord = |c: &str| crate::commands::chord_matches(c, ev);
    if chord("cmd+d") {
        next_occurrence(s);
    } else if chord("cmd+alt+up") {
        add_caret_vertical(s, false);
    } else if chord("cmd+alt+down") {
        add_caret_vertical(s, true);
    } else if chord("alt+up") {
        move_line(s, true);
    } else if chord("alt+down") {
        move_line(s, false);
    } else if chord("alt+shift+up") {
        duplicate_line(s, true);
    } else if chord("alt+shift+down") {
        duplicate_line(s, false);
    } else if chord("cmd+/") {
        toggle_comment(s);
    } else if chord("alt+z") {
        toggle_wrap(s);
    } else if chord("alt+shift+z") {
        toggle_whitespace(s);
    } else {
        return false;
    }
    tx.instant();
    true
}

fn format_before_save(s: &mut State, id: &str) {
    let settings = s.editor.settings;
    if !settings.trim_trailing && !settings.final_newline { return; }
    let Some(buf) = s.editor.bufs.get_mut(id) else { return };
    if !buf.dirty() { return; }
    let next = ops::format_on_save(&buf.edit.text, settings.trim_trailing, settings.final_newline);
    if next != buf.edit.text {
        buf.edit.replace_text_recorded(next);
        s.model.bump();
    }
}

// ------------------------------------------------------------------------------------ load, save, close

/// Core read a file (`GET …/file`): its text and revision become the buffer (replacing an unedited or reloaded one).
pub fn loaded(s: &mut State, file: FileRef, r: &Result<Value, String>) {
    let id = file.id();
    match r {
        Ok(v) => {
            let content = v.get("content").and_then(Value::as_str).unwrap_or_default().to_owned();
            let revision = v.get("revision").and_then(Value::as_str).unwrap_or_default().to_owned();
            let session = session_for_root(s, &file.project, &file.root);
            markdown_edit::forget(s, &id);
            let mut buf = FileBuf { edit: TextEdit::new(content.clone()), base: content, revision, file, session, saving: false, stale: false, error: None };
            let pending = s.editor.pending_lines.remove(&id);
            if let Some((line, col)) = pending {
                apply_line(&mut buf, line, col);
                s.editor.pending_reveal.insert(id.clone());
            }
            s.editor.bufs.insert(id, buf);
        }
        Err(e) => {
            s.editor.bufs.remove(&id);
            s.editor.pending_lines.remove(&id);
            s.editor.pending_reveal.remove(&id);
            let _ = e;
        }
    }
}

fn file_query(buf: &FileBuf) -> String {
    let mut q = format!("/api/project/{}/file?path={}", crate::panes::encode(&buf.file.project), crate::panes::encode(&buf.file.path));
    if let Some(sid) = &buf.session { q.push_str(&format!("&session={sid}")); }
    q
}

/// The raw file route for `file`, resolved through its worktree's session when one exists.
fn raw_query(file: &FileRef, session: Option<String>) -> String {
    let mut q = format!("/api/project/{}/file/raw?path={}", crate::panes::encode(&file.project), crate::panes::encode(&file.path));
    if let Some(sid) = session { q.push_str(&format!("&session={sid}")); }
    q
}

/// File images may be larger than timeline attachments; stream up to this and report anything bigger.
const IMAGE_FILE_LIMIT: usize = 64 * 1024 * 1024;

enum PendingImage { Bytes(Vec<u8>), TooLarge }

/// A video's text-route 415 or OK answer gives its size and MIME, then the player opens the raw URL.
pub fn load_video(s: &mut State, file: FileRef, generation: u64) {
    let key = file.id();
    let mut q = format!("/api/project/{}/file?path={}", crate::panes::encode(&file.project), crate::panes::encode(&file.path));
    if let Some(sid) = session_for_root(s, &file.project, &file.root) { q.push_str(&format!("&session={sid}")); }
    net::send_detailed(&s.handle, "GET", q, None, move |s: &mut State, r, _| {
        if crate::layout_store::generation(s) != generation
            || !s.layout.groups.iter().any(|g| g.tabs.contains(&Tab::File(file.clone()))) { return; }
        let info = match &r {
            Err(e) if not_text(e) => file_info(e),
            _ => FileInfo { mime: mime_for(&file.path), size: None, reason: "binary".into() },
        };
        let raw = raw_query(&file, session_for_root(s, &file.project, &file.root));
        let (url, headers) = match net::media_url(&raw) {
            Ok(v) => v,
            Err(e) => {
                s.notice = Some(format!("Could not open the video: {e}"));
                s.docs.files.insert(key, FileDoc::Info(info));
                s.model.bump();
                return;
            }
        };
        let player = if headers.is_empty() {
            Player::url(url)
        } else {
            headers.iter().fold(Player::request(url), |r, (name, value)| r.header(name.clone(), value.clone())).video()
        };
        player.preload();
        let last_state = player.state();
        s.docs.files.insert(key, FileDoc::Video(VideoDoc { player, info, muted: true, last_state, last_tick: 0.0 }));
        s.model.bump();
    });
}

/// Read a workspace image from Core's raw file route and decode it through Rune's `ImageCache`.
pub fn load_image(s: &mut State, file: FileRef, generation: u64) {
    let key = file.id();
    let q = raw_query(&file, session_for_root(s, &file.project, &file.root));
    let mime = mime_for(&file.path);
    let pending = Arc::new(Mutex::new(PendingImage::Bytes(Vec::new())));
    let p = pending.clone();
    let f = file.clone();
    net::open_stream(&s.handle, q, Arc::new(AtomicBool::new(false)), Arc::new(move |s: &mut State, msg, _| {
        match msg {
            net::StreamMsg::Open { .. } => if let Ok(mut b) = p.lock() { *b = PendingImage::Bytes(Vec::new()); },
            net::StreamMsg::Data(chunk) => if let Ok(mut b) = p.lock() {
                if let PendingImage::Bytes(bytes) = &mut *b {
                    if bytes.len().saturating_add(chunk.len()) <= IMAGE_FILE_LIMIT { bytes.extend(chunk); }
                    else { *b = PendingImage::TooLarge; }
                }
            },
            net::StreamMsg::End(error) => {
                if crate::layout_store::generation(s) != generation
                    || !s.layout.groups.iter().any(|g| g.tabs.contains(&Tab::File(f.clone()))) { return; }
                let done = std::mem::replace(&mut *p.lock().unwrap(), PendingImage::Bytes(Vec::new()));
                let update = |s: &mut State, doc: ImageDoc| { s.docs.files.insert(key.clone(), FileDoc::Image(doc)); s.model.bump(); };
                if let Some(error) = error {
                    update(s, ImageDoc { image: None, mime: mime.clone(), size: None, error: Some(error) });
                    return;
                }
                let bytes = match done {
                    PendingImage::Bytes(bytes) if !bytes.is_empty() => bytes,
                    PendingImage::TooLarge => {
                        update(s, ImageDoc { image: None, mime: mime.clone(), size: None, error: Some(format!("Image is too large to display (max {})", format_bytes(IMAGE_FILE_LIMIT as u64))) });
                        return;
                    }
                    _ => {
                        update(s, ImageDoc { image: None, mime: mime.clone(), size: None, error: Some("Could not read the image".into()) });
                        return;
                    }
                };
                let size = bytes.len() as u64;
                let image = s.image_cache.as_ref().map(|cache| cache.load(bytes));
                update(s, ImageDoc { image, mime: mime.clone(), size: Some(size), error: None });
            }
        }
    }));
}

/// A `files.changed` event: Core says a project file moved on disk. A clean buffer follows the file; a dirty
/// buffer only turns stale, as NSH's `refreshChangedFile` does (the user's text stays and Reload is offered).
pub fn files_changed(s: &mut State, ev: &Value) {
    let touched: Vec<String> = s.editor.bufs.iter()
        .filter(|(_, buf)| !buf.saving && touches(&buf.file.project, &buf.file.root, &buf.file.path, &buf.revision, ev))
        .map(|(id, _)| id.clone()).collect();
    for id in touched { refresh(s, &id); }
}

fn refresh(s: &mut State, id: &str) {
    #[cfg(target_os = "macos")]
    if s.editor.bufs.get(id).is_some_and(|b| crate::local_file::is_local(&b.file)) { return; }
    let Some(q) = s.editor.bufs.get(id).map(file_query) else { return };
    let p = id.to_owned();
    net::send(&s.handle, "GET", q, None, move |s: &mut State, r, _| {
        let Some(buf) = s.editor.bufs.get_mut(&p) else { return };
        match r {
            Ok(v) => {
                let content = v.get("content").and_then(Value::as_str).unwrap_or_default().to_owned();
                let revision = v.get("revision").and_then(Value::as_str).unwrap_or_default().to_owned();
                if revision == buf.revision { return; }
                if buf.dirty() {
                    buf.stale = true;
                } else {
                    buf.edit = TextEdit::new(content.clone());
                    buf.base = content.clone();
                    buf.revision = revision;
                    buf.stale = false;
                    buf.error = None;
                    s.docs.files.insert(p.clone(), FileDoc::Text(content));
                }
                s.model.bump();
            }
            Err(e) => {
                buf.stale = true;
                buf.error = Some(format!("Could not re-read the file: {e}"));
                s.model.bump();
            }
        }
    });
}

pub fn save(s: &mut State, id: &str) {
    crate::editor::tabs::pin_file(s, id);
    format_before_save(s, id);
    #[cfg(target_os = "macos")]
    if crate::local_file::save(s, id) { return; }
    let Some(q) = s.editor.bufs.get(id).filter(|buf| !buf.file.project.is_empty()).map(file_query) else { return };
    let Some(buf) = s.editor.bufs.get_mut(id) else { return };
    if buf.saving || !buf.dirty() { return; }
    buf.saving = true;
    let (content, revision) = (buf.edit.text.clone(), buf.revision.clone());
    let (p, pq) = (id.to_owned(), q.clone());
    net::send(&s.handle, "PUT", q, Some(json!({"content": content.clone(), "expected_revision": revision})), move |s: &mut State, r, _| {
        let Some(buf) = s.editor.bufs.get_mut(&p) else { return };
        buf.saving = false;
        match r {
            Ok(done) => {
                buf.base = content;
                buf.revision = done.get("revision").and_then(Value::as_str).unwrap_or_default().to_owned();
                buf.stale = false;
                buf.error = None;
                s.docs.files.insert(p.clone(), FileDoc::Text(buf.base.clone()));
                s.notice = Some("Saved".into());
            }
            Err(e) => {
                buf.error = Some(format!("Save failed: {e}"));
                // A revision that moved on means the file changed on disk: reload, the text stays unsaved.
                net::send(&s.handle, "GET", pq, None, move |s: &mut State, r, _| {
                    let Some(buf) = s.editor.bufs.get_mut(&p) else { return };
                    if let Ok(v) = r { if v.get("revision").and_then(Value::as_str).is_some_and(|rev| rev != buf.revision) { buf.stale = true; } }
                    s.model.bump();
                });
            }
        }
        s.model.bump();
    });
}

/// Read the file again, dropping the buffer's text.
pub fn reload(s: &mut State, id: &str) {
    #[cfg(target_os = "macos")]
    if crate::local_file::reload(s, id) { return; }
    let Some(file) = s.editor.bufs.remove(id).map(|b| b.file) else { return };
    markdown_edit::forget(s, id);
    s.docs.files.remove(id);
    crate::layout::load_file(s, file);
}

/// A file tab closes straight away unless it has unsaved text, which asks first. True when the caller may close.
pub fn may_close(s: &mut State, id: &str) -> bool {
    if !s.editor.bufs.get(id).is_some_and(FileBuf::dirty) { return true; }
    let path = s.editor.bufs.get(id).map(|b| b.file.path.clone()).unwrap_or_default();
    s.confirm = Some(crate::commands::Confirm::new("Unsaved changes",
        format!("“{path}” has changes that are not saved. Closing the tab discards them."), "Discard",
        crate::commands::ConfirmRun::DiscardFile(id.to_owned())));
    false
}

/// A file tab is gone: forget its buffer (unless another group still shows it).
pub fn forget_unused(s: &mut State) {
    let open: std::collections::HashSet<String> = s.layout.groups.iter().flat_map(|g| g.tabs.iter()).filter_map(|t| match t { Tab::File(f) => Some(f.id()), _ => None }).collect();
    s.editor.bufs.retain(|id, _| open.contains(id));
    markdown_edit::retain_open(s, &open);
    s.docs.files.retain(|id, _| open.contains(id));
    if open.is_empty() { s.editor.find = None; }
    s.editor.goto.take_if(|(id, _)| !open.contains(id));
}

// ------------------------------------------------------------------------------------------------ diff

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind { Same, Add, Del }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine { pub kind: DiffKind, pub text: String }

/// Line diff of the saved text against the buffer, as NSH's Diff view shows it. A large pair falls back to a
/// whole-file replacement rather than an O(n·m) table.
pub fn diff_lines(old: &str, new: &str) -> Vec<DiffLine> {
    let a: Vec<&str> = old.split('\n').collect();
    let b: Vec<&str> = new.split('\n').collect();
    if a.len().saturating_mul(b.len()) > 1_000_000 {
        let mut out: Vec<DiffLine> = a.iter().map(|t| DiffLine { kind: DiffKind::Del, text: (*t).to_owned() }).collect();
        out.extend(b.iter().map(|t| DiffLine { kind: DiffKind::Add, text: (*t).to_owned() }));
        return out;
    }
    let (n, m) = (a.len(), b.len());
    let mut lcs = vec![0u32; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[at(i, j)] = if a[i] == b[j] { lcs[at(i + 1, j + 1)] + 1 } else { lcs[at(i + 1, j)].max(lcs[at(i, j + 1)]) };
        }
    }
    let mut out = Vec::with_capacity(n.max(m));
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] { out.push(DiffLine { kind: DiffKind::Same, text: a[i].to_owned() }); i += 1; j += 1; }
        else if lcs[at(i + 1, j)] >= lcs[at(i, j + 1)] { out.push(DiffLine { kind: DiffKind::Del, text: a[i].to_owned() }); i += 1; }
        else { out.push(DiffLine { kind: DiffKind::Add, text: b[j].to_owned() }); j += 1; }
    }
    out.extend(a[i..].iter().map(|t| DiffLine { kind: DiffKind::Del, text: (*t).to_owned() }));
    out.extend(b[j..].iter().map(|t| DiffLine { kind: DiffKind::Add, text: (*t).to_owned() }));
    out
}

// ---------------------------------------------------------------------------------------------- view

fn tool(glyph: &'static rune::Icon, label: &'static str, active: bool, t: &Tokens) -> El {
    el().w(28.0).h(26.0).center().radius(5.0).role("button").label(label).help(label)
        .fill(if active { t.row_selected } else { rune::Color::TRANSPARENT }).hover_fill(t.hover)
        .child(rune::icon(glyph, 16.0).color(if active { t.accent } else { t.secondary }))
}

fn button(label: &'static str, enabled: bool, t: &Tokens) -> El {
    el().h(24.0).px(8.0).radius(3.0).center().role("button").label(label).opacity(if enabled { 1.0 } else { 0.45 })
        .hover_fill(if enabled { t.hover } else { rune::Color::TRANSPARENT }).child(text(label).font(META).color(t.secondary))
}

/// The absolute path of a project file on this machine (the default app opens it).
fn absolute(file: &FileRef) -> String {
    format!("{}/{}", file.root.trim_end_matches('/'), file.path.trim_start_matches('/'))
}

/// The info card for a binary or oversized file, centered in its tab. Wording is shared with the TUI.
fn info_view(file: &FileRef, info: &FileInfo, t: &Tokens) -> El {
    let name = file.path.rsplit('/').next().unwrap_or(&file.path).to_owned();
    let path = absolute(file);
    let line = |label: &'static str, value: String| row().w_full().gap(8.0).center_y()
        .child(text(label).font(META).color(t.muted).w(72.0))
        .child(text(value).font(BASE).color(t.secondary).truncate_middle().grow(1.0).shrink().min_w(0.0));
    let mut card = col().key("file-info").w_full().max_w(440.0).padding(20.0).gap(10.0).radius(6.0).fill(t.card).border(1.0, t.border)
        .child(text(name.clone()).font(BASE_MED).color(t.text).truncate());
    if file.path != name { card = card.child(text(file.path.clone()).font(META).color(t.muted).truncate_middle()); }
    card = card.child(el().h(1.0).w_full().fill(t.border))
        .child(line("Type", info.mime.clone().unwrap_or_else(|| "Unknown".into())))
        .child(line("Size", info.size.map(format_bytes).unwrap_or_else(|| "Unknown".into())))
        .child(text(reason_label(&info.reason)).font(BASE).color(t.text).py(2.0));
    if let Some(note) = large_file_note(&info.reason) {
        card = card.child(text(note).font(META).color(t.secondary).py(2.0));
    }
    card = card
        .child(row().w_full().justify_center().child(el().h(24.0).px(10.0).center().radius(4.0).fill(t.panel).border(1.0, t.border)
            .hover_fill(t.hover).role("button").label("Open in default app").key("open-default-app")
            .child(text("Open in default app").font(META).color(t.text))
            .on_press(move |s: &mut State, tx: &mut Tx| match tx.open_path(&path) {
                Ok(()) => s.notice = Some(format!("Opened {name} in the default app")),
                Err(e) => s.notice = Some(format!("Could not open the file: {e}")),
            })));
    col().key("file-info-wrap").w_full().h_full().items_center().justify_center().padding(24.0).child(card)
}

/// The in-app video player: header facts, a fit-to-tab picture with neutral letterboxing, and transport
/// controls. No autoplay: the first frame is preloaded and paused.
fn video_view(file: &FileRef, doc: &VideoDoc, k: &Kit, t: &Tokens) -> El {
    let caption = video_caption(doc);
    let head = row().key("video-head").w_full().min_h(36.0).px(12.0).gap(8.0).center_y().fill(t.sidebar)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(text(file.path.clone()).font(MONO).color(t.secondary).truncate_middle().grow(1.0).shrink().min_w(0.0).key("video-name"))
        .child(text(caption).font(META).color(t.muted).key("video-caption"));
    let duration = doc.player.duration().unwrap_or(0.0);
    let current = doc.player.time().clamp(0.0, duration.max(0.0));
    let playing = doc.player.is_playing();
    let control = |key: &'static str, label: String, enabled: bool| {
        el().key(key).h(26.0).px(10.0).radius(3.0).center().opacity(if enabled { 1.0 } else { 0.5 })
            .hover_fill(if enabled { t.hover } else { rune::Color::TRANSPARENT }).role("button").label(label.clone())
            .child(text(label).font(META).color(t.text))
    };
    let id = file.id();
    let play_id = id.clone();
    let play = control("video-play", if playing { "Pause".into() } else { "Play".into() }, true)
        .on_press(move |s: &mut State| {
            if let Some(FileDoc::Video(d)) = s.docs.files.get(&play_id) {
                if d.player.is_playing() { d.player.pause(); } else { d.player.play(); }
                s.model.bump();
            }
        });
    let seek_id = id.clone();
    let seek = Slider::new(format!("video-seek:{id}"), current as f32).range(0.0..=duration.max(0.001) as f32)
        .knobless().fill().keyboard_step(5.0).label("Seek").hide_label()
        .value_text(format!("{} of {}", format_time(current), format_time(duration)))
        .on_change(move |s: &mut State, v: f32, done: bool| {
            if let Some(FileDoc::Video(d)) = s.docs.files.get(&seek_id) {
                if done { d.player.seek(v as f64); } else { d.player.seek_fast(v as f64); }
            }
            s.model.bump();
        })
        .build(k);
    let mute_id = id.clone();
    let mute = control("video-mute", if doc.muted { "Unmute".into() } else { "Mute".into() }, true)
        .on_press(move |s: &mut State| {
            if let Some(FileDoc::Video(d)) = s.docs.files.get_mut(&mute_id) {
                d.muted = !d.muted;
                d.player.set_muted(d.muted);
                s.model.bump();
            }
        });
    let controls = row().key("video-controls").w_full().h(44.0).px(10.0).gap(10.0).center_y()
        .fill(t.sidebar).border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .child(play)
        .child(text(format_time(current)).font(META).color(t.muted).key("video-time"))
        .child(el().grow(1.0).shrink().min_w(0.0).child(seek))
        .child(text(format_time(duration)).font(META).color(t.muted).key("video-duration"))
        .child(mute);
    col().key("video-view").w_full().grow(1.0).min_h(0.0)
        .child(head)
        .child(row().key("video-stage").grow(1.0).w_full().min_h(0.0).fill(t.canvas).items_center().justify_center().focusable(true).label("Video player")
            .on_press(|_: &mut State, tx: &mut Tx| tx.focus("video-stage", true))
            .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| {
                let space = matches!(&ev.key, rune::Key::Text(t) if t == " ") && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift;
                space && toggle_active_video(s)
            })
            .child(el().key("video-surface").w_full().h_full().video(&doc.player, rune::SurfaceFit::Fit)
                .on_press(|_: &mut State, tx: &mut Tx| tx.focus("video-stage", true))))
        .child(controls)
}

/// The image viewer: a filename/dimensions/size line over the image, centered and fit to the tab.
fn image_view(file: &FileRef, doc: &ImageDoc, t: &Tokens) -> El {
    let caption = image_caption(doc);
    let head = row().key("image-head").w_full().min_h(36.0).px(12.0).gap(8.0).center_y().fill(t.sidebar)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(text(file.path.clone()).font(MONO).color(t.secondary).truncate_middle().grow(1.0).shrink().min_w(0.0))
        .child(text(caption).font(META).color(t.muted).key("image-caption"));
    let body = if let Some(error) = &doc.error {
        col().key("image-error").grow(1.0).w_full().items_center().justify_center().padding(24.0)
            .child(text(error.clone()).font(BASE).color(t.error).wrap())
    } else if let (Some(image), Some([w, h])) = (doc.image.as_ref(), doc.image.as_ref().and_then(rune::Image::intrinsic_size)) {
        let ratio = if h > 0.0 { w / h } else { 1.0 };
        row().key("image-stage").grow(1.0).w_full().min_h(0.0).items_center().justify_center().padding(16.0)
            .child(el().key("file-image").aspect_fit(ratio).max_w(w.max(1.0)).max_h(h.max(1.0))
                .pixels_fit(image.pixels(), rune::SurfaceFit::Fit))
    } else {
        col().key("image-loading").grow(1.0).w_full().items_center().justify_center()
            .child(text("Loading image…").font(BASE).color(t.muted))
    };
    col().key("image-view").w_full().h_full().child(head).child(body)
}

/// The video tab's Space key: play or pause, unless the player cannot play on this platform.
pub fn toggle_active_video(s: &mut State) -> bool {
    let Some(Tab::File(file)) = s.layout.focused().active_tab().cloned() else { return false };
    let Some(FileDoc::Video(doc)) = s.docs.files.get(&file.id()) else { return false };
    if video_failed(&doc.player.state()) { return false; }
    if doc.player.is_playing() { doc.player.pause(); } else { doc.player.play(); }
    s.model.bump();
    true
}

/// Wake the view while a visible video is loading, playing or seeking, so its clock and controls follow.
pub fn poll_videos(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    let ids: Vec<String> = s.layout.groups.iter().filter_map(|g| match g.active_tab() {
        Some(Tab::File(f)) => Some(f.id()), _ => None,
    }).collect();
    let (mut dirty, mut ticking) = (false, false);
    for id in ids {
        let Some(FileDoc::Video(doc)) = s.docs.files.get_mut(&id) else { continue };
        let state = doc.player.state();
        if state != doc.last_state { doc.last_state = state.clone(); dirty = true; }
        if matches!(state, PlayerState::Loading | PlayerState::Playing) || doc.player.is_seeking() {
            ticking = true;
            if clock - doc.last_tick >= 0.2 { doc.last_tick = clock; dirty = true; }
        }
    }
    if ticking { tx.wake_after(std::time::Duration::from_millis(200)); }
    dirty
}

fn option_button(label: &'static str, active: bool, t: &Tokens) -> El {
    el().h(24.0).px(6.0).center().radius(3.0).role("button").label(label)
        .fill(if active { t.row_selected } else { rune::Color::TRANSPARENT }).hover_fill(t.hover)
        .child(text(label).font(META).color(if active { t.accent } else { t.secondary }))
}

fn editor_toggle(label: &'static str, on: bool, t: &Tokens, dark: bool, k: &Kit, key: &'static str, toggle: impl Fn(&mut State) + 'static) -> El {
    let mut neutral = k.clone();
    neutral.c.bg_accent = t.text;
    neutral.c.knob_on = t.canvas;
    if !dark { neutral.c.layer_04 = t.border_strong; }
    neutral.metrics.switch_look = crate::theme::settings_kit(dark).metrics.switch_look.clone();
    Switch::new(on).flat().label(label).on_toggle(move |s: &mut State| toggle(s)).build(&neutral).key(key)
}

fn editor_settings_row(s: &State, t: &Tokens, dark: bool, k: &Kit) -> El {
    let settings = s.editor.settings;
    row().key("editor-settings-row").w_full().px(12.0).py(6.0).gap(8.0).center_y().fill(t.sidebar)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(text("Editor settings").font(META).color(t.muted))
        .child(editor_toggle("Trim trailing whitespace on save", settings.trim_trailing, t, dark, k, "editor-trim-on-save",
            |s| set_trim_trailing(s, !s.editor.settings.trim_trailing)))
        .child(editor_toggle("Ensure final newline on save", settings.final_newline, t, dark, k, "editor-final-newline-on-save",
            |s| set_final_newline(s, !s.editor.settings.final_newline)))
        .child(editor_toggle("Indentation guides", settings.indent_guides, t, dark, k, "editor-indent-guides",
            |s| set_indent_guides(s, !s.editor.settings.indent_guides)))
        .child(el().grow(1.0))
        .child(text("Saved for this Rune client").font(META).color(t.muted))
}

fn status_picker_row(s: &State, buf: &FileBuf, t: &Tokens) -> Option<El> {
    let picker = s.editor.status_picker?;
    let id = buf.file.id();
    let close = option_button("Close", false, t).key("status-picker-close").on_press(|s: &mut State| { s.editor.status_picker = None; s.model.bump(); });
    let panel = match picker {
        status::Picker::Language => {
            let current = language_for(s, &id, &buf.file.path);
            let head = row().w_full().gap(8.0).center_y()
                .child(text("Language").font(META).color(t.muted))
                .child(option_button("Auto detect", current.is_none(), t).key("lang-choice-auto")
                    .on_press(|s: &mut State| choose_language(s, None)))
                .child(el().grow(1.0)).child(close);
            let mut rows = col().w_full().gap(4.0).child(head);
            for chunk in status::COMMON_LANGUAGES.chunks(9) {
                let mut line = row().w_full().gap(4.0).center_y();
                for &(key, label) in chunk {
                    let lang = key.to_owned();
                    line = line.child(option_button(label, current.as_deref() == Some(key), t)
                        .key(format!("lang-choice-{key}"))
                        .on_press(move |s: &mut State| choose_language(s, Some(lang.clone()))));
                }
                rows = rows.child(line);
            }
            rows
        }
        status::Picker::Indent => {
            let current = indent_choice(s, &id);
            let mut line = row().w_full().gap(8.0).center_y()
                .child(text("Indentation").font(META).color(t.muted));
            for &choice in status::IndentChoice::options() {
                line = line.child(option_button("", choice == current, t)
                    .child(text(choice.label()).font(META).color(if choice == current { t.accent } else { t.secondary }))
                    .key(format!("indent-choice-{}", choice.key()))
                    .label(choice.label())
                    .on_press(move |s: &mut State| choose_indent(s, choice)));
            }
            line.child(el().grow(1.0)).child(close)
        }
    };
    Some(col().key("status-picker").w_full().px(12.0).py(8.0).gap(4.0).fill(t.sidebar)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border).child(panel))
}

fn whitespace_highlights(text: &str, color: rune::Color) -> Vec<TextHighlight> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if matches!(bytes[i], b' ' | b'\t') {
            let start = i;
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') { i += 1; }
            out.push(TextHighlight::new(start..i, color).pad(0.0).radius(1.5).vpad(0.0));
        } else {
            i += 1;
        }
    }
    out
}

fn indent_guide_highlights(text: &str, width: usize, color: rune::Color) -> Vec<TextHighlight> {
    let width = width.clamp(1, 16);
    let mut out = Vec::new();
    let mut line_start = 0usize;
    for line in text.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let body = body.strip_suffix('\r').unwrap_or(body);
        if !body.trim().is_empty() {
            let mut col = 0usize;
            for (i, b) in body.bytes().enumerate() {
                if !matches!(b, b' ' | b'\t') { break; }
                col += if b == b'\t' { width - (col % width) } else { 1 };
                if col % width == 0 {
                    let pad = if b == b'\t' { -(width as f32 * 7.2 - 1.4) / 2.0 } else { -2.9 };
                    out.push(TextHighlight::new(line_start + i..line_start + i + 1, color).pad(pad).radius(0.5).vpad(2.0));
                }
            }
        }
        line_start += line.len();
    }
    out
}

pub fn view(s: &State, file: &FileRef, k: &Kit, t: &Tokens, dark: bool, window_w: f32) -> El {
    let path = &file.path;
    let id = file.id();
    let Some(buf) = s.editor.bufs.get(&id) else {
        return match s.docs.files.get(&id) {
            Some(FileDoc::Info(info)) => info_view(file, info, t),
            Some(FileDoc::Image(doc)) => image_view(file, doc, t),
            Some(FileDoc::Video(doc)) if video_failed(&doc.player.state()) => info_view(file, &doc.info, t),
            Some(FileDoc::Video(doc)) => video_view(file, doc, k, t),
            Some(FileDoc::Error(e)) => col().grow(1.0).w_full().padding(16.0).child(text(e.clone()).font(BASE).color(t.error).wrap()),
            _ => col().grow(1.0).w_full().padding(16.0).child(text("Loading…").font(BASE).color(t.muted)),
        };
    };
    let md = is_markdown(path);
    let source_key = format!("source:{id}");
    let preview = md && !s.toggled.contains(&source_key);
    let diff_key = format!("diff:{id}");
    let show_diff = s.toggled.contains(&diff_key);
    let status = if buf.saving { "saving…" } else if buf.stale { "changed on disk · reload" } else if buf.dirty() { "● modified" } else { "" };
    let mut head = row().key("head").w_full().min_h(36.0).px(12.0).gap(8.0).center_y().fill(t.sidebar).border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(text(path.to_owned()).font(MONO).color(t.secondary).truncate_middle().grow(1.0).shrink().min_w(0.0));
    if !status.is_empty() { head = head.child(text(status).font(META).color(if buf.stale { t.warning } else { t.muted }).key("status")); }
    let md_controls = if md { Some(markdown_edit::header_controls(s, &id, t)) } else { None };
    if let Some((controls, _)) = &md_controls {
        head = head.child(controls.clone());
    }
    let dk = diff_key.clone();
    let actions = row().gap(2.0).center_y()
        .child(tool(&icons::DIFF, if show_diff { "Hide changes" } else { "Show changes" }, show_diff, t).key("diff").on_press(move |s: &mut State| { s.toggle(&dk); s.editor.find = None; s.editor.goto = None; }));
    let actions = if md { actions } else {
        actions.child(tool(&icons::SETTINGS, "Editor settings", s.editor.settings_open, t).key("editor-settings")
            .on_press(|s: &mut State| { s.editor.settings_open = !s.editor.settings_open; s.editor.status_picker = None; s.model.bump(); }))
    };
    let (rp, sp) = (id.clone(), id.clone());
    let actions = actions.child(tool(&icons::REFRESH, "Reload", false, t).key("reload").on_press(move |s: &mut State| reload(s, &rp)));
    let can_save = buf.dirty() && !buf.saving;
    let save_button = tool(&icons::SAVE, "Save", false, t).key("save").help("Save (⌘S)");
    head = head.child(actions.child(if can_save { save_button.on_press(move |s: &mut State| save(s, &sp)) } else { save_button.opacity(0.4) }));
    let mut out = col().grow(1.0).min_h(0.0).w_full().child(head);
    if let Some(e) = &buf.error { out = out.child(text(e.clone()).font(META).color(t.error).px(12.0).py(4.0).key("error")); }
    if let Some((_, settings)) = md_controls {
        if s.editor.markdown.settings_open { out = out.child(settings); }
    }
    if (md && s.editor.markdown.settings_open) || (!md && s.editor.settings_open) {
        out = out.child(editor_settings_row(s, t, dark, k));
    }

    let find = s.editor.find.as_ref().filter(|_| !preview && !show_diff);
    let mut spans: Vec<Span> = Vec::new();
    if let Some(f) = find {
        let found = ops::find_matches(&buf.edit.text, &f.query.text, find_options(f));
        let invalid = found.is_err();
        let all = found.unwrap_or_default();
        for (i, (a, b)) in all.iter().enumerate() {
            let mut sp = Span::new(*a, *b);
            sp.bg = Some(if i == f.current { t.accent.alpha(0.55) } else { t.accent.alpha(0.22) });
            spans.push(sp);
        }
        let total = all.len();
        let cur = (total > 0).then(|| f.current.min(total - 1));
        let status_text = if invalid { "Invalid regex".to_owned() } else { count_label(&f.query.text, total, cur) };
        let bar = FindBar::new(&f.query).input_key("file-find-input").autofocus().matches(cur, total)
            .status_text(status_text)
            .option(el().key("file-find-case").h(24.0).px(6.0).center().radius(3.0).role("button").label("Match case")
                .fill(if f.case { t.row_selected } else { rune::Color::TRANSPARENT }).hover_fill(t.hover)
                .child(text("Aa").font(META).color(t.secondary))
                .on_press(|s: &mut State| if let Some(f) = s.editor.find.as_mut() { f.case = !f.case; f.current = 0; }))
            .option(el().key("file-find-regex").h(24.0).px(6.0).center().radius(3.0).role("button").label("Regular expression")
                .fill(if f.regex { t.row_selected } else { rune::Color::TRANSPARENT }).hover_fill(t.hover)
                .child(text(".*").font(META).color(t.secondary))
                .on_press(|s: &mut State| if let Some(f) = s.editor.find.as_mut() { f.regex = !f.regex; f.current = 0; }))
            .option(el().key("file-find-word").h(24.0).px(6.0).center().radius(3.0).role("button").label("Whole word")
                .fill(if f.word { t.row_selected } else { rune::Color::TRANSPARENT }).hover_fill(t.hover)
                .child(text("ab").font(META).color(t.secondary))
                .on_press(|s: &mut State| if let Some(f) = s.editor.find.as_mut() { f.word = !f.word; f.current = 0; }))
            .on_edit(|s: &mut State| &mut s.editor.find.as_mut().expect("find open").query)
            .on_change(|s: &mut State, _| if let Some(f) = s.editor.find.as_mut() { f.current = 0; })
            .on_step(|s: &mut State, forward, tx: &mut Tx| step(s, forward, tx))
            .on_close(|s: &mut State, _| s.editor.find = None)
            .build(k);
        let replace = row().w_full().gap(8.0).center_y()
            .child(rune_kit::TextInput::new(&f.replace).label("Replace in file").placeholder("Replace").text_style(BASE)
                .on_edit(|s: &mut State| &mut s.editor.find.as_mut().expect("find open").replace)
                .build(k).key("file-replace-input").grow(1.0).min_w(0.0))
            .child(button("Replace", !invalid && total > 0, t).key("file-replace").on_press(|s: &mut State| replace_current(s)))
            .child(button("All", !invalid && total > 0, t).key("file-replace-all").on_press(|s: &mut State| replace_everything(s)));
        out = out.child(col().key("file-find").w_full().px(12.0).py(6.0).gap(4.0).fill(t.sidebar).border_sides([0.0, 0.0, 1.0, 0.0], t.border).child(bar).child(replace));
    }

    let body = if preview && !show_diff {
        markdown_edit::view(s, file, buf, k, t, dark)
    } else if show_diff {
        let mut items = Vec::new();
        let (mut old_no, mut new_no) = (1usize, 1usize);
        for l in diff_lines(&buf.base, &buf.edit.text) {
            match l.kind {
                DiffKind::Same => {
                    items.push(crate::ui::DiffItem { kind: crate::ui::DiffItemKind::Ctx, old_no: Some(old_no), new_no: Some(new_no), text: l.text });
                    old_no += 1;
                    new_no += 1;
                }
                DiffKind::Del => {
                    items.push(crate::ui::DiffItem { kind: crate::ui::DiffItemKind::Del, old_no: Some(old_no), new_no: None, text: l.text });
                    old_no += 1;
                }
                DiffKind::Add => {
                    items.push(crate::ui::DiffItem { kind: crate::ui::DiffItemKind::Add, old_no: None, new_no: Some(new_no), text: l.text });
                    new_no += 1;
                }
            }
        }
        let lines = crate::ui::diff_items_view(&items, window_w, t).key("file-diff-view");
        col().key(format!("file:{path}")).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
            .child(col().w_full().padding(12.0).child(lines)).scroll_bar_styled(crate::theme::scroll_style(t))
    } else {
        let p = id.clone();
        let key_id = id.clone();
        let lang = language_for(s, &id, path);
        let indent = effective_indent(s, &id, &buf.edit.text);
        let mut ed = CodeEditor::new(&buf.edit).language_opt(lang).style(MONO).wrap(s.editor.wrap).label(format!("Editing {path}"))
            .multi_caret_click(rune::MultiCaretClick::Alt)
            .auto_close_pairs(true)
            .auto_indent(true)
            .indent(indent_style(indent))
            .highlight_active_line(true)
            .highlight_matching_brackets(true)
            .scroll_bar_styled(crate::theme::scroll_style(t))
            .on_edit(move |s: &mut State| &mut s.editor.bufs.get_mut(&p).expect("file open").edit)
            .on_key(move |s: &mut State, ev: &KeyEvent, tx: &mut Tx| editor_key(s, &key_id, ev, tx));
        if !spans.is_empty() { ed = ed.spans(spans); }
        let mut marks = Vec::new();
        if s.editor.whitespace { marks.extend(whitespace_highlights(&buf.edit.text, t.border.alpha(0.55))); }
        if s.editor.settings.indent_guides { marks.extend(indent_guide_highlights(&buf.edit.text, indent.width(), t.border_strong.alpha(0.85))); }
        if !marks.is_empty() { ed = ed.text_highlights(marks); }
        // A real editor fills its tab: measure the body, give the CodeEditor that height (its gutter and text
        // background cover it, a click anywhere places the caret, long files scroll inside), and keep the
        // measured viewport as the scroll scope the find bar reveals matches through.
        if let Some(h) = s.editor.heights.get(&id).copied().filter(|h| *h > 0.0) {
            ed = ed.height(h);
        }
        let measure = id.clone();
        let reveal_id = id.clone();
        let reveal_path = path.clone();
        let mut body = col().key(format!("editor-scroll:{path}")).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
            .on_layout(move |s: &mut State, rect: [f32; 4]| {
                let h = rect[3];
                let changed = h > 0.0 && s.editor.heights.get(&measure).is_none_or(|old| (old - h).abs() > 0.5);
                if changed { s.editor.heights.insert(measure.clone(), h); s.model.bump(); }
            })
            .child(ed.build(k).key(format!("editor:{path}")).w_full()
                .on_layout_tx(move |s: &mut State, rect: [f32; 4], tx: &mut Tx| {
                    let sized = s.editor.heights.get(&reveal_id).is_some_and(|h| (*h - rect[3]).abs() < 0.5);
                    if sized && s.editor.pending_reveal.remove(&reveal_id) {
                        reveal_line(tx, &reveal_path);
                    }
                }));
        body = body.scroll_bar_styled(crate::theme::scroll_style(t));
        body
    };
    let mut out = out.child(body);
    if preview || show_diff { return out; }
    if let Some(picker) = status_picker_row(s, buf, t) { out = out.child(picker); }
    out.child(navigation::footer(s, buf, k, t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_follow_the_case_toggle_and_replacement_is_exact() {
        let t = "Foo foo FOO";
        assert_eq!(matches(t, "foo", false), [(0, 3), (4, 7), (8, 11)]);
        assert_eq!(matches(t, "foo", true), [(4, 7)]);
        assert!(matches(t, "", false).is_empty());
        assert_eq!(replace_all(t, "foo", "x", false), ("x x x".to_owned(), 3));
        assert_eq!(replace_all(t, "foo", "bar", true), ("Foo bar FOO".to_owned(), 1));
        assert_eq!(replace_all("héllo héllo", "héllo", "x", true), ("x x".to_owned(), 2));
    }

    #[test]
    fn a_line_jump_selects_that_line_and_column() {
        let text = "first\nsecond\nthird";
        assert_eq!(line_selection(text, 2, None), (6, 12));
        assert_eq!(line_selection(text, 2, Some(3)), (6, 8));
        assert_eq!(line_selection(text, 9, None), (13, 18));
    }

    #[test]
    fn the_count_line_reads_like_nsh() {
        assert_eq!(count_label("", 0, None), "");
        assert_eq!(count_label("a", 1, None), "1 match");
        assert_eq!(count_label("a", 3, None), "3 matches");
        assert_eq!(count_label("a", 3, Some(1)), "2 of 3");
        assert_eq!(count_label("a", 0, None), "0 matches");
    }

    #[test]
    fn dirty_compares_with_the_saved_text() {
        let mut b = FileBuf { edit: TextEdit::new("a"), base: "a".into(), revision: "r".into(), file: FileRef { project: "p1".into(), root: "/w".into(), path: "a.txt".into() }, session: None, saving: false, stale: false, error: None };
        assert!(!b.dirty());
        b.edit.replace_text("ab");
        assert!(b.dirty());
        b.base = "ab".into();
        assert!(!b.dirty());
    }

    #[test]
    fn a_change_touches_one_project_workspace_and_path_or_a_wide_event() {
        let ev = |data: Value| json!({"type": "files.changed", "data": data});
        assert!(touches("p1", "/w", "a.txt", "r1", &ev(json!({"project_id": "p1", "workspace": "/w", "path": "a.txt", "revision": "r2"}))));
        assert!(touches("p1", "/w", "a.txt", "r1", &ev(json!({"project_id": "p1", "paths": ["b.txt", "a.txt"]}))));
        assert!(touches("p1", "/w", "a.txt", "r1", &ev(json!({"project_id": "p1", "polling": true}))));
        assert!(touches("p1", "/w", "a.txt", "r1", &ev(json!({"project_id": "p1", "omitted": 2}))));
        // A workspace without the event's workspace matches; another project, workspace or revision does not.
        assert!(touches("p1", "/w", "a.txt", "r1", &ev(json!({"project_id": "p1", "path": "a.txt"}))));
        assert!(!touches("p1", "/w", "a.txt", "r1", &ev(json!({"project_id": "p2", "path": "a.txt"}))));
        assert!(!touches("p1", "/w", "a.txt", "r1", &ev(json!({"project_id": "p1", "workspace": "/other", "path": "a.txt"}))));
        assert!(!touches("p1", "/w", "a.txt", "r1", &ev(json!({"project_id": "p1", "path": "a.txt", "revision": "r1"}))));
        assert!(!touches("p1", "/w", "a.txt", "r1", &ev(json!({"project_id": "p1", "path": "b.txt"}))));
    }

    #[test]
    fn a_line_diff_marks_added_removed_and_unchanged_lines() {
        let d = diff_lines("a\nb\nc\n", "a\nB\nc\nd\n");
        let got: Vec<(DiffKind, &str)> = d.iter().map(|l| (l.kind, l.text.as_str())).collect();
        assert_eq!(got, [(DiffKind::Same, "a"), (DiffKind::Del, "b"), (DiffKind::Add, "B"), (DiffKind::Same, "c"), (DiffKind::Add, "d"), (DiffKind::Same, "")]);
        assert_eq!(diff_lines("", ""), [DiffLine { kind: DiffKind::Same, text: String::new() }]);
    }

    #[test]
    fn image_extensions_choose_the_image_viewer_and_text_stays_text() {
        for path in ["a.png", "b.JPG", "c.jpeg", "d.gif", "e.webp", "f.bmp", "g.ico", "h.svg"] {
            assert!(is_image(path), "{path} opens as an image");
        }
        for path in ["main.rs", "README.md", "movie.mp4", "archive.zip", "noext"] {
            assert!(!is_image(path), "{path} is not an image");
        }
        assert_eq!(mime_for("a.PNG").as_deref(), Some("image/png"));
        assert_eq!(mime_for("clip.webm").as_deref(), Some("video/webm"));
    }

    #[test]
    fn video_extensions_open_the_player_and_failed_players_fall_back_to_the_info_card() {
        for path in ["a.mp4", "b.M4V", "c.mov", "d.webm"] { assert!(is_video(path), "{path} plays in the tab"); }
        for path in ["main.rs", "image.png", "notes.md", "clip.avi", "noext"] { assert!(!is_video(path), "{path} is not a video tab"); }
        assert!(!video_failed(&PlayerState::Loading));
        assert!(!video_failed(&PlayerState::Ready));
        assert!(video_failed(&PlayerState::Failed("unsupported platform".into())));
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(65.0), "1:05");
        assert_eq!(format_time(3661.0), "1:01:01");
    }

    #[test]
    fn a_415_not_text_names_the_reason_the_info_card_shows() {
        let err = |body: serde_json::Value| net::ApiError { status: Some(415), code: Some("not_text".into()), message: "text".into(), body: Some(body) };
        let binary = err(json!({"error": "file is binary", "code": "not_text", "mime": "image/png", "size": 2048, "reason": "binary"}));
        assert!(not_text(&binary));
        assert_eq!(file_info(&binary), FileInfo { mime: Some("image/png".into()), size: Some(2048), reason: "binary".into() });
        assert_eq!(reason_label(&file_info(&binary).reason), "Binary file");
        let large = err(json!({"error": "file exceeds 1048576 bytes", "code": "not_text", "mime": null, "size": 2097152, "reason": "too_large"}));
        assert_eq!(file_info(&large).size, Some(2_097_152));
        assert_eq!(reason_label(&file_info(&large).reason), "File too large for the editor (max 1 MiB)");
        assert_eq!(large_file_note(&file_info(&large).reason), Some("Files over 1 MiB open in your system editor."));
        assert_eq!(large_file_note(&file_info(&binary).reason), None);
        let other = net::ApiError { status: Some(404), code: None, message: "missing".into(), body: None };
        assert!(!not_text(&other));
    }

    #[test]
    fn sizes_read_like_a_file_manager() {
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MiB");
    }

    #[test]
    fn languages_map_from_extensions() {
        assert_eq!(language("src/a.rs").as_deref(), Some("rust"));
        assert_eq!(language("x.tsx").as_deref(), Some("tsx"));
        assert_eq!(language("Makefile").as_deref(), Some("makefile"));
        assert_eq!(language("Dockerfile").as_deref(), Some("dockerfile"));
        assert_eq!(language(".zshrc").as_deref(), Some("zsh"));
        assert_eq!(language(".bashrc").as_deref(), Some("bash"));
        assert_eq!(language("Cargo.toml").as_deref(), Some("toml"));
        assert_eq!(language("a.yml").as_deref(), Some("yml"));
        assert_eq!(language("deploy/Containerfile").as_deref(), Some("dockerfile"));
        let common = [
            ("a.rs", "rust"), ("a.py", "python"), ("a.ts", "typescript"), ("a.tsx", "tsx"),
            ("a.js", "javascript"), ("a.jsx", "jsx"), ("a.json", "json"), ("a.toml", "toml"),
            ("a.yaml", "yaml"), ("a.md", "markdown"), ("a.html", "html"), ("a.css", "css"),
            ("a.go", "go"), ("a.c", "c"), ("a.cpp", "cpp"), ("a.java", "java"), ("a.swift", "swift"),
            ("a.kt", "kotlin"), ("a.rb", "ruby"), ("a.php", "php"), ("a.sql", "sql"), ("a.sh", "zsh"),
            ("Dockerfile", "dockerfile"), ("Makefile", "makefile"), ("a.cs", "csharp"),
        ];
        for (path, want) in common {
            assert_eq!(language(path).as_deref(), Some(want), "{path}");
        }
    }
}
