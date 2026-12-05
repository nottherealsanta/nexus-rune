//! The Files editor (plan 64 audit 5.1; NSH `ui/editor.tsx`, Core's K10 write): a file tab is an editable buffer over
//! the file Core read. Save writes it back with the `revision` that read returned (`PUT …/file`, 409 when the file
//! moved on); the dirty marker, the close-with-unsaved prompt, find/replace and the Markdown source/preview toggle live
//! here, over rune-kit's `CodeEditor` and `FindBar`.

use std::collections::HashMap;

use rune::{El, ScrollSpec, Span, TextEdit, Tx, col, el, row, text};
use rune_kit::{CodeEditor, FindBar, Kit, Markdown};
use serde_json::{Value, json};

use crate::app::State;
use crate::layout::Tab;
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, META, MONO};

/// One open file: the text being edited and what Core last had.
pub struct FileBuf {
    pub edit: TextEdit,
    /// The saved text (what Core last had), so dirty is a comparison.
    pub base: String,
    pub revision: String,
    pub saving: bool,
    /// The file changed on disk since it was read: reload, or the text stays unsaved.
    pub stale: bool,
    pub error: Option<String>,
}

impl FileBuf {
    pub fn dirty(&self) -> bool { self.edit.text != self.base }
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

/// The path of the focused group's file tab.
pub fn active_path(s: &State) -> Option<String> {
    match s.layout.focused().active_tab() { Some(Tab::File(p)) => Some(p.clone()), _ => None }
}

pub fn open_find(s: &mut State, tx: &mut Tx) {
    let Some(path) = active_path(s) else { return };
    if crate::editor::is_markdown(&path) && !s.toggled.contains(&format!("source:{path}")) { s.toggle(&format!("source:{path}")); }
    let seed = s.editor.find.as_ref().map(|f| f.query.text.clone()).unwrap_or_default();
    s.editor.find = Some(Find { query: TextEdit::new(seed), replace: TextEdit::new(""), case: false, current: 0 });
    tx.focus("file-find-input", true);
}

/// Move to the next or previous match: the buffer's caret goes there and the view follows.
pub fn step(s: &mut State, forward: bool, tx: &mut Tx) {
    let Some(path) = active_path(s) else { return };
    let Some(find) = s.editor.find.as_mut() else { return };
    let Some(buf) = s.editor.bufs.get_mut(&path) else { return };
    let all = matches(&buf.edit.text, &find.query.text, find.case);
    if all.is_empty() { return; }
    find.current = if forward { (find.current + 1) % all.len() } else { (find.current + all.len() - 1) % all.len() };
    let (a, b) = all[find.current];
    buf.edit.anchor = a;
    buf.edit.focus = b;
    let line = buf.edit.text[..a].matches('\n').count() as f32;
    tx.scroll_to_y(format!("editor:{path}"), (line * 18.0 - 120.0).max(0.0));
}

fn replace_current(s: &mut State) {
    let Some(path) = active_path(s) else { return };
    let (Some(find), Some(buf)) = (s.editor.find.as_mut(), s.editor.bufs.get_mut(&path)) else { return };
    let all = matches(&buf.edit.text, &find.query.text, find.case);
    let Some(&(a, b)) = all.get(find.current.min(all.len().saturating_sub(1))) else { return };
    let with = find.replace.text.clone();
    let mut t = buf.edit.text.clone();
    t.replace_range(a..b, &with);
    buf.edit.replace_text(&t);
}

fn replace_everything(s: &mut State) {
    let Some(path) = active_path(s) else { return };
    let (Some(find), Some(buf)) = (s.editor.find.as_ref(), s.editor.bufs.get_mut(&path)) else { return };
    let (t, n) = replace_all(&buf.edit.text, &find.query.text, &find.replace.text, find.case);
    if n > 0 { buf.edit.replace_text(&t); s.notice = Some(format!("Replaced {n}")); }
}

// ------------------------------------------------------------------------------------ load, save, close

/// Core read a file (`GET …/file`): its text and revision become the buffer (replacing an unedited or reloaded one).
pub fn loaded(s: &mut State, path: String, r: &Result<Value, String>) {
    match r {
        Ok(v) => {
            let content = v.get("content").and_then(Value::as_str).unwrap_or_default().to_owned();
            let revision = v.get("revision").and_then(Value::as_str).unwrap_or_default().to_owned();
            s.editor.bufs.insert(path, FileBuf { edit: TextEdit::new(content.clone()), base: content, revision, saving: false, stale: false, error: None });
        }
        Err(e) => { s.editor.bufs.remove(&path); let _ = e; }
    }
}

fn file_query(s: &State, path: &str) -> Option<(String, String)> {
    let project = s.project.clone()?;
    let mut q = format!("/api/project/{project}/file?path={}", crate::panes::encode(path));
    if let Some(sid) = s.model.selected() { q.push_str(&format!("&session={sid}")); }
    Some((project, q))
}

pub fn save(s: &mut State, path: &str) {
    let Some((_, q)) = file_query(s, path) else { return };
    let Some(buf) = s.editor.bufs.get_mut(path) else { return };
    if buf.saving || !buf.dirty() { return; }
    buf.saving = true;
    let (content, revision) = (buf.edit.text.clone(), buf.revision.clone());
    let (p, pq) = (path.to_owned(), q.clone());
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
pub fn reload(s: &mut State, path: &str) {
    s.editor.bufs.remove(path);
    s.docs.files.remove(path);
    crate::layout::load_file(s, path.to_owned());
}

/// A file tab closes straight away unless it has unsaved text, which asks first. True when the caller may close.
pub fn may_close(s: &mut State, path: &str) -> bool {
    if !s.editor.bufs.get(path).is_some_and(FileBuf::dirty) { return true; }
    s.confirm = Some(crate::commands::Confirm {
        title: "Unsaved changes".into(),
        body: format!("“{path}” has changes that are not saved. Closing the tab discards them."),
        action: "Discard".into(),
        run: crate::commands::ConfirmRun::DiscardFile(path.to_owned()),
    });
    false
}

/// A file tab is gone: forget its buffer (unless another group still shows it).
pub fn forget_unused(s: &mut State) {
    let open: std::collections::HashSet<&String> = s.layout.groups.iter().flat_map(|g| g.tabs.iter()).filter_map(|t| match t { Tab::File(p) => Some(p), _ => None }).collect();
    s.editor.bufs.retain(|p, _| open.contains(p));
    if open.is_empty() { s.editor.find = None; }
}

// ---------------------------------------------------------------------------------------------- view

fn button(label: &'static str, enabled: bool, t: &Tokens) -> El {
    el().h(24.0).px(8.0).radius(3.0).center().role("button").label(label).opacity(if enabled { 1.0 } else { 0.45 })
        .hover_fill(if enabled { t.hover } else { rune::Color::TRANSPARENT }).child(text(label).font(META).color(t.secondary))
}

pub fn view(s: &State, path: &str, k: &Kit, t: &Tokens, dark: bool) -> El {
    let Some(buf) = s.editor.bufs.get(path) else {
        return match s.docs.files.get(path) {
            Some(Err(e)) => col().grow(1.0).w_full().padding(16.0).child(text(e.clone()).font(BASE).color(t.error).wrap()),
            _ => col().grow(1.0).w_full().padding(16.0).child(text("Loading…").font(BASE).color(t.muted)),
        };
    };
    let md = is_markdown(path);
    let source_key = format!("source:{path}");
    let preview = md && !s.toggled.contains(&source_key);
    let status = if buf.saving { "saving…" } else if buf.stale { "changed on disk · reload" } else if buf.dirty() { "● modified" } else { "" };
    let mut head = row().key("head").w_full().min_h(36.0).px(12.0).gap(8.0).center_y().fill(t.sidebar).border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(text(path.to_owned()).font(MONO).color(t.secondary).truncate_middle().grow(1.0).shrink().min_w(0.0));
    if !status.is_empty() { head = head.child(text(status).font(META).color(if buf.stale { t.warning } else { t.muted }).key("status")); }
    if md {
        let sk = source_key.clone();
        head = head.child(button(if preview { "Source" } else { "Preview" }, true, t).key("preview").on_press(move |s: &mut State| { s.toggle(&sk); s.editor.find = None; }));
    }
    let (rp, sp) = (path.to_owned(), path.to_owned());
    head = head.child(button("Reload", true, t).key("reload").on_press(move |s: &mut State| reload(s, &rp)));
    let can_save = buf.dirty() && !buf.saving;
    head = head.child(button("Save", can_save, t).key("save").on_press(move |s: &mut State| if can_save { save(s, &sp) }));
    let mut out = col().grow(1.0).min_h(0.0).w_full().child(head);
    if let Some(e) = &buf.error { out = out.child(text(e.clone()).font(META).color(t.error).px(12.0).py(4.0).key("error")); }

    let find = s.editor.find.as_ref().filter(|_| !preview);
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
        col().key(format!("file:{path}")).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(
            col().w_full().items_center().px(32.0).py(20.0).child(col().w_full().max_w(crate::ui::COLUMN)
                .child(Markdown::new(buf.edit.text.clone()).style(crate::theme::prose(dark).clone()).selectable(true).wrap_code(true).build(k).w_full())))
    } else {
        let p = path.to_owned();
        let mut ed = CodeEditor::new(&buf.edit).language_opt(language(path)).style(MONO).wrap(true).label(format!("Editing {path}"))
            .on_edit(move |s: &mut State| &mut s.editor.bufs.get_mut(&p).expect("file open").edit);
        if !spans.is_empty() { ed = ed.spans(spans); }
        ed.build(k).key(format!("editor:{path}")).w_full().grow(1.0).min_h(0.0)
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
        let mut b = FileBuf { edit: TextEdit::new("a"), base: "a".into(), revision: "r".into(), saving: false, stale: false, error: None };
        assert!(!b.dirty());
        b.edit.replace_text("ab");
        assert!(b.dirty());
        b.base = "ab".into();
        assert!(!b.dirty());
    }

    #[test]
    fn languages_map_from_extensions() {
        assert_eq!(language("src/a.rs").as_deref(), Some("rust"));
        assert_eq!(language("x.tsx").as_deref(), Some("typescript"));
        assert_eq!(language("Makefile"), None);
    }
}
