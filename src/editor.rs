//! The Files editor (plan 64 audit 5.1; NSH `ui/editor.tsx`, Core's K10 write): a file tab is an editable buffer over
//! the file Core read. Save writes it back with the `revision` that read returned (`PUT …/file`, 409 when the file
//! moved on); the dirty marker, the close-with-unsaved prompt, find/replace and the Markdown source/preview toggle live
//! here, over rune-kit's `CodeEditor` and `FindBar`.

use std::collections::HashMap;

use rune::{El, ScrollSpec, Span, TextEdit, Tx, col, el, row, text};
use rune_kit::{CodeEditor, FindBar, Kit, Markdown, ScrollBar};
use serde_json::{Value, json};

use crate::app::State;
use crate::layout::{FileRef, Tab};
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, META, MONO};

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
    pub current: usize,
}

#[derive(Default)]
pub struct Editor {
    pub bufs: HashMap<String, FileBuf>,
    pub find: Option<Find>,
}

pub fn is_markdown(path: &str) -> bool { path.ends_with(".md") || path.ends_with(".markdown") }

/// Rune-kit's highlighter name for a path's extension.
fn language(path: &str) -> Option<String> {
    let ext = path.rsplit('.').next().filter(|e| *e != path)?;
    Some(match ext {
        "rs" => "rust", "py" => "python", "ts" | "tsx" => "typescript", "js" | "jsx" | "mjs" => "javascript", "json" => "json",
        "toml" => "toml", "md" | "markdown" => "markdown", "sh" | "bash" | "zsh" => "bash", "yml" | "yaml" => "yaml", "html" => "html",
        "css" => "css", "go" => "go", "c" | "h" => "c", "cpp" | "cc" | "hpp" => "cpp", "java" => "java", "swift" => "swift", "rb" => "ruby",
        other => other,
    }.to_owned())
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
    if query.is_empty() { return Vec::new(); }
    let (hay, needle) = if case { (text.to_owned(), query.to_owned()) } else { (text.to_lowercase(), query.to_lowercase()) };
    // Lowercasing can change lengths for a few characters: only trust offsets when it did not.
    if hay.len() != text.len() { return Vec::new(); }
    hay.match_indices(&needle).take(5000).map(|(i, m)| (i, i + m.len())).collect()
}

/// `text` with every match replaced, and how many were.
pub fn replace_all(text: &str, query: &str, with: &str, case: bool) -> (String, usize) {
    let found = matches(text, query, case);
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (a, b) in &found { out.push_str(&text[at..*a]); out.push_str(with); at = *b; }
    out.push_str(&text[at..]);
    (out, found.len())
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

pub fn open_find(s: &mut State, tx: &mut Tx) {
    let Some(file) = active_file(s) else { return };
    let id = file.id();
    if is_markdown(&file.path) && !s.toggled.contains(&format!("source:{id}")) { s.toggle(&format!("source:{id}")); }
    let seed = s.editor.find.as_ref().map(|f| f.query.text.clone()).unwrap_or_default();
    s.editor.find = Some(Find { query: TextEdit::new(seed), replace: TextEdit::new(""), case: false, current: 0 });
    tx.focus("file-find-input", true);
}

/// Move to the next or previous match: the buffer's caret goes there and the view follows.
pub fn step(s: &mut State, forward: bool, tx: &mut Tx) {
    let Some(file) = active_file(s) else { return };
    let id = file.id();
    let Some(find) = s.editor.find.as_mut() else { return };
    let Some(buf) = s.editor.bufs.get_mut(&id) else { return };
    let all = matches(&buf.edit.text, &find.query.text, find.case);
    if all.is_empty() { return; }
    find.current = if forward { (find.current + 1) % all.len() } else { (find.current + all.len() - 1) % all.len() };
    let (a, b) = all[find.current];
    buf.edit.anchor = a;
    buf.edit.focus = b;
    // The CodeEditor's active-line marker is laid out at the caret's visual row (wrapped lines included),
    // so revealing it scrolls exactly to the match instead of estimating by logical line number.
    tx.scroll_into_view_in(format!("editor-scroll:{}", file.path), "active-line");
}

fn replace_current(s: &mut State) {
    let Some(file) = active_file(s) else { return };
    let id = file.id();
    let (Some(find), Some(buf)) = (s.editor.find.as_mut(), s.editor.bufs.get_mut(&id)) else { return };
    let all = matches(&buf.edit.text, &find.query.text, find.case);
    let Some(&(a, b)) = all.get(find.current.min(all.len().saturating_sub(1))) else { return };
    let with = find.replace.text.clone();
    let mut t = buf.edit.text.clone();
    t.replace_range(a..b, &with);
    buf.edit.replace_text(&t);
}

fn replace_everything(s: &mut State) {
    let Some(file) = active_file(s) else { return };
    let id = file.id();
    let (Some(find), Some(buf)) = (s.editor.find.as_ref(), s.editor.bufs.get_mut(&id)) else { return };
    let (t, n) = replace_all(&buf.edit.text, &find.query.text, &find.replace.text, find.case);
    if n > 0 { buf.edit.replace_text(&t); s.notice = Some(format!("Replaced {n}")); }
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
            s.editor.bufs.insert(id, FileBuf { edit: TextEdit::new(content.clone()), base: content, revision, file, session, saving: false, stale: false, error: None });
        }
        Err(e) => { s.editor.bufs.remove(&id); let _ = e; }
    }
}

fn file_query(buf: &FileBuf) -> String {
    let mut q = format!("/api/project/{}/file?path={}", crate::panes::encode(&buf.file.project), crate::panes::encode(&buf.file.path));
    if let Some(sid) = &buf.session { q.push_str(&format!("&session={sid}")); }
    q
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
                    s.docs.files.insert(p.clone(), Ok(content));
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
                s.docs.files.insert(p.clone(), Ok(buf.base.clone()));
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
    let Some(file) = s.editor.bufs.remove(id).map(|b| b.file) else { return };
    s.docs.files.remove(id);
    crate::layout::load_file(s, file);
}

/// A file tab closes straight away unless it has unsaved text, which asks first. True when the caller may close.
pub fn may_close(s: &mut State, id: &str) -> bool {
    if !s.editor.bufs.get(id).is_some_and(FileBuf::dirty) { return true; }
    let path = s.editor.bufs.get(id).map(|b| b.file.path.clone()).unwrap_or_default();
    s.confirm = Some(crate::commands::Confirm {
        title: "Unsaved changes".into(),
        body: format!("“{path}” has changes that are not saved. Closing the tab discards them."),
        action: "Discard".into(),
        run: crate::commands::ConfirmRun::DiscardFile(id.to_owned()),
    });
    false
}

/// A file tab is gone: forget its buffer (unless another group still shows it).
pub fn forget_unused(s: &mut State) {
    let open: std::collections::HashSet<String> = s.layout.groups.iter().flat_map(|g| g.tabs.iter()).filter_map(|t| match t { Tab::File(f) => Some(f.id()), _ => None }).collect();
    s.editor.bufs.retain(|id, _| open.contains(id));
    if open.is_empty() { s.editor.find = None; }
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

fn button(label: &'static str, enabled: bool, t: &Tokens) -> El {
    el().h(24.0).px(8.0).radius(3.0).center().role("button").label(label).opacity(if enabled { 1.0 } else { 0.45 })
        .hover_fill(if enabled { t.hover } else { rune::Color::TRANSPARENT }).child(text(label).font(META).color(t.secondary))
}

pub fn view(s: &State, file: &FileRef, k: &Kit, t: &Tokens, dark: bool, window_w: f32) -> El {
    let path = &file.path;
    let id = file.id();
    let Some(buf) = s.editor.bufs.get(&id) else {
        return match s.docs.files.get(&id) {
            Some(Err(e)) => col().grow(1.0).w_full().padding(16.0).child(text(e.clone()).font(BASE).color(t.error).wrap()),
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
    if md {
        let sk = source_key.clone();
        head = head.child(button(if preview { "Source" } else { "Preview" }, true, t).key("preview").on_press(move |s: &mut State| { s.toggle(&sk); s.editor.find = None; }));
    }
    let dk = diff_key.clone();
    head = head.child(button(if show_diff { "Text" } else { "Diff" }, true, t).key("diff").on_press(move |s: &mut State| { s.toggle(&dk); s.editor.find = None; }));
    let (rp, sp) = (id.clone(), id.clone());
    head = head.child(button("Reload", true, t).key("reload").on_press(move |s: &mut State| reload(s, &rp)));
    let can_save = buf.dirty() && !buf.saving;
    head = head.child(button("Save", can_save, t).key("save").on_press(move |s: &mut State| if can_save { save(s, &sp) }));
    let mut out = col().grow(1.0).min_h(0.0).w_full().child(head);
    if let Some(e) = &buf.error { out = out.child(text(e.clone()).font(META).color(t.error).px(12.0).py(4.0).key("error")); }

    let find = s.editor.find.as_ref().filter(|_| !preview && !show_diff);
    let mut spans: Vec<Span> = Vec::new();
    if let Some(f) = find {
        let all = matches(&buf.edit.text, &f.query.text, f.case);
        for (i, (a, b)) in all.iter().enumerate() {
            let mut sp = Span::new(*a, *b);
            sp.bg = Some(if i == f.current { t.accent.alpha(0.55) } else { t.accent.alpha(0.22) });
            spans.push(sp);
        }
        let total = all.len();
        let cur = (total > 0).then(|| f.current.min(total - 1));
        let bar = FindBar::new(&f.query).input_key("file-find-input").autofocus().matches(cur, total)
            .status_text(count_label(&f.query.text, total, cur))
            .option(el().key("file-find-case").h(24.0).px(6.0).center().radius(3.0).role("button").label("Match case")
                .fill(if f.case { t.row_selected } else { rune::Color::TRANSPARENT }).hover_fill(t.hover)
                .child(text("Aa").font(META).color(t.secondary))
                .on_press(|s: &mut State| if let Some(f) = s.editor.find.as_mut() { f.case = !f.case; f.current = 0; }))
            .on_edit(|s: &mut State| &mut s.editor.find.as_mut().expect("find open").query)
            .on_change(|s: &mut State, _| if let Some(f) = s.editor.find.as_mut() { f.current = 0; })
            .on_step(|s: &mut State, forward, tx: &mut Tx| step(s, forward, tx))
            .on_close(|s: &mut State, _| s.editor.find = None)
            .build(k);
        let replace = row().w_full().gap(8.0).center_y()
            .child(rune_kit::TextInput::new(&f.replace).label("Replace in file").placeholder("Replace").text_style(BASE)
                .on_edit(|s: &mut State| &mut s.editor.find.as_mut().expect("find open").replace)
                .build(k).key("file-replace-input").grow(1.0).min_w(0.0))
            .child(button("Replace", total > 0, t).key("file-replace").on_press(|s: &mut State| replace_current(s)))
            .child(button("All", total > 0, t).key("file-replace-all").on_press(|s: &mut State| replace_everything(s)));
        out = out.child(col().key("file-find").w_full().px(12.0).py(6.0).gap(4.0).fill(t.sidebar).border_sides([0.0, 0.0, 1.0, 0.0], t.border).child(bar).child(replace));
    }

    let body = if preview {
        col().key(format!("file:{path}")).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
            .child(
            col().w_full().items_center().px(32.0).py(20.0).child(col().w_full().max_w(crate::ui::COLUMN)
                .child(Markdown::new(buf.edit.text.clone()).style(crate::theme::prose(dark).clone()).selectable(true).wrap_code(true).build(k).w_full())))
            .scroll_bar_styled(crate::theme::scroll_style(t))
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
        let mut ed = CodeEditor::new(&buf.edit).language_opt(language(path)).style(MONO).wrap(true).label(format!("Editing {path}"))
            .on_edit(move |s: &mut State| &mut s.editor.bufs.get_mut(&p).expect("file open").edit);
        if !spans.is_empty() { ed = ed.spans(spans); }
        // The editor's content is as tall as the file: a scroll viewport bounds it, and the find bar
        // reveals the caret's active-line marker through it.
        col().key(format!("editor-scroll:{path}")).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
            .child(ed.build(k).key(format!("editor:{path}")).w_full())
            .scroll_bar_styled(crate::theme::scroll_style(t))
    };
    out.child(body)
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
    fn languages_map_from_extensions() {
        assert_eq!(language("src/a.rs").as_deref(), Some("rust"));
        assert_eq!(language("x.tsx").as_deref(), Some("typescript"));
        assert_eq!(language("Makefile"), None);
    }
}
