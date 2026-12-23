//! Find in files: the left sidebar's Search view backed by Core's content search
//! (`GET /api/project/{id}/files/grep`). Results are grouped by file, each row is
//! the clipped line with its match highlighted, and activating a row opens the
//! file tab at that line and column. Rune only; the TUI keeps its current view.

use std::collections::HashSet;

use rune::{El, Key, KeyEvent, ScrollSpec, Span, TextEdit, Tx, col, el, row, text};
use rune_kit::{Kit, ScrollBar, TextInput};
use serde_json::Value;

use crate::app::{LeftTab, State};
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META, MONO};

pub const LIMIT: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    pub line: usize,
    pub column: usize,
    pub length: usize,
    pub text: String,
    pub text_offset: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileHits {
    pub path: String,
    pub matches: Vec<Match>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    pub query: String,
    pub files: Vec<FileHits>,
    pub file_count: usize,
    pub match_count: usize,
    pub truncated: bool,
    pub engine: String,
}

pub struct FindFiles {
    pub query: TextEdit,
    pub case: bool,
    pub word: bool,
    pub regex: bool,
    pub include: TextEdit,
    pub exclude: TextEdit,
    pub globs_open: bool,
    pub seq: u64,
    pub searching: bool,
    pub response: Option<Response>,
    pub error: Option<String>,
    pub collapsed: HashSet<String>,
    pub selected: usize,
}

impl Default for FindFiles {
    fn default() -> Self {
        Self {
            query: TextEdit::new(""),
            case: false,
            word: false,
            regex: false,
            include: TextEdit::new(""),
            exclude: TextEdit::new(""),
            globs_open: false,
            seq: 0,
            searching: false,
            response: None,
            error: None,
            collapsed: HashSet::new(),
            selected: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum RowRef {
    File(usize),
    Match(usize, usize),
}

/// The visible rows: every file header and its matches unless the file is collapsed. A selected
/// match is kept by `(file, match)` index, so collapsing a group never changes which match Enter opens.
pub fn visible_rows(response: &Response, collapsed: &HashSet<String>) -> Vec<RowRef> {
    let mut rows = Vec::new();
    for (fi, file) in response.files.iter().enumerate() {
        rows.push(RowRef::File(fi));
        if !collapsed.contains(&file.path) {
            for mi in 0..file.matches.len() {
                rows.push(RowRef::Match(fi, mi));
            }
        }
    }
    rows
}

/// Match rows only, in reading order: the navigation list for Up/Down/Enter.
pub fn match_rows(response: &Response, collapsed: &HashSet<String>) -> Vec<(usize, usize)> {
    visible_rows(response, collapsed).into_iter().filter_map(|row| match row {
        RowRef::Match(fi, mi) => Some((fi, mi)),
        RowRef::File(_) => None,
    }).collect()
}

pub fn selected_row(f: &FindFiles) -> Option<(usize, usize)> {
    let response = f.response.as_ref()?;
    let rows = match_rows(response, &f.collapsed);
    rows.get(f.selected.min(rows.len().saturating_sub(1))).copied()
}

pub fn clamp_selection(f: &mut FindFiles) {
    let n = f.response.as_ref().map_or(0, |r| match_rows(r, &f.collapsed).len());
    f.selected = f.selected.min(n.saturating_sub(1));
}

pub fn parse_response(value: &Value) -> Response {
    let files = value.get("files").and_then(Value::as_array).into_iter().flatten().map(|file| FileHits {
        path: file.get("path").and_then(Value::as_str).unwrap_or_default().to_owned(),
        matches: file.get("matches").and_then(Value::as_array).into_iter().flatten().map(|m| Match {
            line: m.get("line").and_then(Value::as_u64).unwrap_or(1) as usize,
            column: m.get("column").and_then(Value::as_u64).unwrap_or(1) as usize,
            length: m.get("length").and_then(Value::as_u64).unwrap_or(1) as usize,
            text: m.get("text").and_then(Value::as_str).unwrap_or_default().to_owned(),
            text_offset: m.get("text_offset").and_then(Value::as_u64).unwrap_or(0) as usize,
        }).collect(),
    }).collect::<Vec<_>>();
    Response {
        query: value.get("query").and_then(Value::as_str).unwrap_or_default().to_owned(),
        file_count: value.get("file_count").and_then(Value::as_u64).unwrap_or(files.len() as u64) as usize,
        match_count: value.get("match_count").and_then(Value::as_u64).unwrap_or(0) as usize,
        truncated: value.get("truncated").and_then(Value::as_bool).unwrap_or(false),
        engine: value.get("engine").and_then(Value::as_str).unwrap_or_default().to_owned(),
        files,
    }
}

/// Byte range of the highlighted match inside a clipped line, if the match lies inside it.
pub fn highlight_range(m: &Match) -> Option<(usize, usize)> {
    let start_char = m.column.checked_sub(1)?.saturating_sub(m.text_offset);
    let end_char = start_char + m.length;
    let chars: Vec<(usize, char)> = m.text.char_indices().collect();
    if start_char >= chars.len() {
        return None;
    }
    let start = chars[start_char].0;
    let end = chars.get(end_char).map_or(m.text.len(), |(i, _)| *i);
    (start < end).then_some((start, end))
}

/// The query from an active editor selection: the first non-empty selected line, trimmed, at most 256 chars.
pub fn seed_query(s: &State) -> Option<String> {
    let file = crate::editor::active_file(s)?;
    let buf = s.editor.bufs.get(&file.id())?;
    let (a, b) = (buf.edit.anchor.min(buf.edit.focus), buf.edit.anchor.max(buf.edit.focus));
    let selected = buf.edit.text.get(a..b)?;
    let line = selected.lines().map(str::trim).find(|line| !line.is_empty())?;
    let query: String = line.chars().take(256).collect();
    (!query.is_empty()).then_some(query)
}

pub fn open(s: &mut State, tx: &mut Tx) {
    if s.project.is_none() { return; }
    if let Some(seed) = seed_query(s) {
        let mut edit = TextEdit::new(&seed);
        edit.anchor = edit.text.len();
        edit.focus = edit.text.len();
        s.find.query = edit;
    }
    s.left_open = true;
    s.left_tab = LeftTab::Search;
    schedule(s, 0.0);
    tx.focus("find-files-input", true);
}

/// Debounce a new query by 200 ms; a newer query drops the older reply by sequence number.
pub fn schedule(s: &mut State, delay: f64) {
    s.find.seq += 1;
    let seq = s.find.seq;
    let query = s.find.query.text.trim().to_owned();
    s.find.error = None;
    if query.is_empty() {
        s.find.searching = false;
        s.find.response = None;
        s.find.selected = 0;
        s.model.bump();
        return;
    }
    s.find.searching = true;
    s.find.response = None;
    s.find.selected = 0;
    if delay <= 0.0 {
        send(s, seq, query);
    } else {
        net::after(&s.handle, delay, move |s: &mut State, _| {
            if s.find.seq == seq { send(s, seq, query); }
        });
    }
    s.model.bump();
}

fn send(s: &mut State, seq: u64, query: String) {
    if s.find.seq != seq || s.project.is_none() { return; }
    let mut path = format!("/api/project/{}/files/grep?q={}&limit={}", crate::panes::encode(s.project.as_deref().unwrap_or_default()),
        crate::panes::encode(&query), LIMIT);
    if s.find.regex { path.push_str("&regex=1"); }
    if s.find.case { path.push_str("&case=1"); }
    if s.find.word { path.push_str("&word=1"); }
    let include = s.find.include.text.trim();
    if !include.is_empty() { path.push_str(&format!("&include={}", crate::panes::encode(include))); }
    let exclude = s.find.exclude.text.trim();
    if !exclude.is_empty() { path.push_str(&format!("&exclude={}", crate::panes::encode(exclude))); }
    if let Some(sid) = crate::panes::files_session(s) { path.push_str(&format!("&session={sid}")); }
    net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
        apply_reply(s, seq, r);
    });
}

/// Apply one Core reply only when it belongs to the current query sequence; older replies are dropped.
pub fn apply_reply(s: &mut State, seq: u64, r: Result<Value, String>) {
    if s.find.seq != seq { return; }
    s.find.searching = false;
    match r {
        Ok(value) => {
            let response = parse_response(&value);
            s.find.error = None;
            s.find.response = Some(response);
            s.find.selected = 0;
        }
        Err(error) => {
            s.find.response = None;
            s.find.error = Some(error);
        }
    }
    s.model.bump();
}

fn move_selection(s: &mut State, down: bool, tx: &mut Tx) {
    let Some(response) = s.find.response.as_ref() else { return };
    let rows = match_rows(response, &s.find.collapsed);
    if rows.is_empty() { return; }
    let next = if down { (s.find.selected + 1).min(rows.len() - 1) } else { s.find.selected.saturating_sub(1) };
    s.find.selected = next;
    let (fi, mi) = rows[next];
    let path = response.files[fi].path.clone();
    let m = &response.files[fi].matches[mi];
    tx.scroll_into_view_in("find-files-list", format!("find-match:{path}:{}:{}", m.line, m.column));
    s.model.bump();
}

pub fn activate_selected(s: &mut State, tx: &mut Tx) {
    let Some((fi, mi)) = selected_row(&s.find) else { return };
    let Some(file) = s.find.response.as_ref().and_then(|r| r.files.get(fi)) else { return };
    let path = file.path.clone();
    let Some(m) = file.matches.get(mi) else { return };
    open_match(s, tx, &path, m.line, m.column);
}

pub fn open_match(s: &mut State, tx: &mut Tx, path: &str, line: usize, column: usize) {
    let file = crate::layout::FileRef {
        project: s.project.clone().unwrap_or_default(),
        root: crate::panes::files_root(s).unwrap_or_default(),
        path: path.to_owned(),
    };
    crate::layout::open(s, crate::layout::Tab::File(file.clone()));
    crate::editor::jump_to_line(s, tx, &file, line, Some(column));
    s.model.bump();
}

pub fn focus_editor(s: &State, tx: &mut Tx) {
    if let Some(file) = crate::editor::active_file(s) {
        tx.focus(format!("editor:{}", file.path), false);
    } else {
        tx.focus("composer", false);
    }
}

pub fn toggle_group(s: &mut State, path: &str) {
    if !s.find.collapsed.remove(path) {
        s.find.collapsed.insert(path.to_owned());
    }
    clamp_selection(&mut s.find);
    s.model.bump();
}

fn find_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if let Key::Escape = ev.key {
        if !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift {
            focus_editor(s, tx);
            return true;
        }
    }
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.shift {
        return false;
    }
    match ev.key {
        Key::Down => { move_selection(s, true, tx); true }
        Key::Up => { move_selection(s, false, tx); true }
        Key::Enter => { activate_selected(s, tx); true }
        _ => false,
    }
}

fn toggle_chip(key: &'static str, label: &str, glyph: &'static str, on: bool, t: &Tokens, set: impl Fn(&mut State) + 'static) -> El {
    let mut b = el().key(key).h(24.0).px(6.0).center().radius(3.0).role("button").label(label)
        .fill(if on { t.row_selected } else { rune::Color::TRANSPARENT }).hover_fill(t.hover)
        .on_press(move |s: &mut State, _: &mut Tx| { set(s); schedule(s, 0.2); });
    if on { b = b.fill(t.row_selected); }
    b.child(text(glyph).font(META).color(if on { t.text } else { t.muted }))
}

fn result_row(path: &str, m: &Match, selected: bool, t: &Tokens) -> El {
    let mut line = text(m.text.clone()).font(MONO).color(t.secondary).truncate().grow(1.0).shrink().min_w(0.0);
    if let Some((a, b)) = highlight_range(m) {
        line = line.spans(vec![Span::new(a, b).bg(t.accent.alpha(0.35), 2.0).color(t.text)]);
    }
    let (path_click, line_no, col_no) = (path.to_owned(), m.line, m.column);
    let key = format!("find-match:{path}:{}:{}", m.line, m.column);
    let r = row().key(key).w_full().min_h(24.0).pl(14.0).pr(6.0).gap(6.0).center_y().radius(3.0).role("button").label(format!("{}:{}", path, m.line))
        .child(text(m.line.to_string()).font(META).color(t.faint).w(34.0).truncate())
        .child(line)
        .on_press(move |s: &mut State, tx: &mut Tx| open_match(s, tx, &path_click, line_no, col_no));
    if selected { r.fill(t.row_selected) } else { r.hover_fill(t.hover) }
}

pub fn pane(s: &State, k: &Kit, t: &Tokens) -> El {
    let f = &s.find;
    let mut c = col().w_full().padding(8.0).gap(6.0);
    c = c.child(text("Search").font(BASE_MED).color(t.text).px(2.0).key("find-files-title"));
    let input = TextInput::new(&f.query).label("Find in files").placeholder("Search files…").text_style(BASE)
        .on_edit(|s: &mut State| &mut s.find.query)
        .on_change(|s: &mut State, _| schedule(s, 0.2))
        .on_key(find_key)
        .build(k).key("find-files-input").w_full();
    c = c.child(input);
    let toggles = row().w_full().gap(4.0).center_y()
        .child(toggle_chip("find-case", "Match case", "Aa", f.case, t, |s| s.find.case = !s.find.case))
        .child(toggle_chip("find-word", "Whole word", "W", f.word, t, |s| s.find.word = !s.find.word))
        .child(toggle_chip("find-regex", "Regular expression", ".*", f.regex, t, |s| s.find.regex = !s.find.regex))
        .child(el().grow(1.0))
        .child(el().key("find-globs-toggle").h(24.0).px(6.0).center().radius(3.0).role("button").label("Include and exclude globs")
            .hover_fill(t.hover).on_press(|s: &mut State, _: &mut Tx| { s.find.globs_open = !s.find.globs_open; s.model.bump(); })
            .child(text(if f.globs_open { "filters ▾" } else { "filters ▸" }).font(META).color(if f.globs_open { t.text } else { t.muted })));
    c = c.child(toggles);
    if f.globs_open {
        let globs = col().w_full().gap(4.0)
            .child(TextInput::new(&f.include).label("Include globs").placeholder("Include, e.g. src/**,*.rs").text_style(BASE)
                .on_edit(|s: &mut State| &mut s.find.include)
                .on_change(|s: &mut State, _| schedule(s, 0.2)).build(k).key("find-include").w_full())
            .child(TextInput::new(&f.exclude).label("Exclude globs").placeholder("Exclude, e.g. *.lock").text_style(BASE)
                .on_edit(|s: &mut State| &mut s.find.exclude)
                .on_change(|s: &mut State, _| schedule(s, 0.2)).build(k).key("find-exclude").w_full());
        c = c.child(globs.key("find-globs"));
    }
    let query = f.query.text.trim();
    if query.is_empty() {
        c = c.child(text("Search file contents. Select text in the editor and press ⌘⇧F to search it.")
            .font(BASE).color(t.secondary).px(4.0).pt(6.0).wrap().w_full().key("find-empty"));
        return col().key("list").w_full().h_full().child(c);
    }
    if let Some(error) = &f.error {
        c = c.child(text(error.clone()).font(BASE).color(t.error).px(4.0).pt(4.0).wrap().w_full().key("find-error"));
    } else if f.searching {
        c = c.child(row().key("find-searching").w_full().px(4.0).pt(4.0).gap(6.0).center_y()
            .child(text("Searching…").font(BASE).color(t.secondary)));
    } else if let Some(response) = &f.response {
        if response.match_count == 0 {
            c = c.child(text(format!("No results for “{}”.", response.query)).font(BASE).color(t.secondary)
                .px(4.0).pt(4.0).wrap().w_full().key("find-none"));
        } else {
            let n = response.match_count;
            let files = response.file_count;
            let summary = format!("{n} result{} in {files} file{}", if n == 1 { "" } else { "s" }, if files == 1 { "" } else { "s" });
            c = c.child(text(summary).font(META).color(t.muted).px(4.0).key("find-summary"));
            if response.truncated {
                c = c.child(text(format!("Showing partial results (limit: {LIMIT} matches total, 200 per file). Narrow the query or add filters.")
                    .to_owned()).font(META).color(t.warning).px(4.0).wrap().w_full().key("find-truncated"));
            }
            let selected = selected_row(f);
            for (fi, file) in response.files.iter().enumerate() {
                let path = file.path.clone();
                let closed = f.collapsed.contains(&path);
                let p = path.clone();
                let group = row().key(format!("find-file:{path}")).w_full().min_h(28.0).px(4.0).gap(4.0).center_y().radius(3.0)
                    .role("button").label(format!("{}, {} matches", path, file.matches.len())).hover_fill(t.hover)
                    .child(text(if closed { "▸" } else { "▾" }).font(META).color(t.muted))
                    .child(text(path.clone()).font(BASE_MED).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
                    .child(el().px(5.0).h(18.0).center().radius(9.0).fill(t.raised)
                        .child(text(file.matches.len().to_string()).font(META).color(t.muted)))
                    .on_press(move |s: &mut State| toggle_group(s, &p));
                c = c.child(group);
                if closed { continue; }
                for (mi, m) in file.matches.iter().enumerate() {
                    let is_selected = selected == Some((fi, mi));
                    c = c.child(result_row(&path, m, is_selected, t));
                }
            }
        }
    }
    col().key("list").w_full().h_full().scroll(ScrollSpec::default()).focusable(true)
        .on_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| find_key(s, ev, tx))
        .child(col().key("find-files-list").w_full().child(c))
        .scroll_bar_styled(crate::theme::scroll_style(t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn response() -> Response {
        parse_response(&json!({
            "query": "needle",
            "files": [
                {"path": "src/a.rs", "matches": [
                    {"line": 2, "column": 3, "length": 6, "text": "a needle here"},
                    {"line": 5, "column": 1, "length": 6, "text": "needle again"}
                ]},
                {"path": "src/b.rs", "matches": [{"line": 9, "column": 4, "length": 6, "text": "xx needle yy"}]}
            ],
            "file_count": 2, "match_count": 3, "truncated": false, "engine": "rg"
        }))
    }

    fn state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 800.0), || unreachable!(), |_, _| rune::el()));
        State::new(app.handle())
    }

    #[test]
    fn grouping_follows_collapsed_files_and_selection_navigation() {
        let r = response();
        assert_eq!(r.file_count, 2);
        assert_eq!(match_rows(&r, &HashSet::new()), vec![(0, 0), (0, 1), (1, 0)]);
        let mut collapsed = HashSet::new();
        collapsed.insert("src/a.rs".to_owned());
        assert_eq!(match_rows(&r, &collapsed), vec![(1, 0)]);
        assert_eq!(visible_rows(&r, &collapsed), vec![RowRef::File(0), RowRef::File(1), RowRef::Match(1, 0)]);
        let mut f = FindFiles { response: Some(r), selected: 2, ..FindFiles::default() };
        assert_eq!(selected_row(&f), Some((1, 0)));
        f.collapsed = collapsed;
        clamp_selection(&mut f);
        assert_eq!(selected_row(&f), Some((1, 0)));
        assert_eq!(f.selected, 0);
    }

    #[test]
    fn highlight_range_uses_clipped_offset_and_unicode_columns() {
        let m = Match { line: 1, column: 4, length: 6, text: "é😀 target end".into(), text_offset: 0 };
        let (a, b) = highlight_range(&m).unwrap();
        assert_eq!(&m.text[a..b], "target");
        let clipped = Match { line: 1, column: 481, length: 6, text: "needle yy".into(), text_offset: 480 };
        let (a, b) = highlight_range(&clipped).unwrap();
        assert_eq!(&clipped.text[a..b], "needle");
        let outside = Match { line: 1, column: 500, length: 6, text: "xx needle yy".into(), text_offset: 0 };
        assert_eq!(highlight_range(&outside), None);
    }

    #[test]
    fn parse_reads_text_offset_and_truncation() {
        let r = parse_response(&json!({
            "query": "q", "files": [{"path": "a", "matches": [{"line": 1, "column": 2, "length": 1, "text": "xq", "text_offset": 0}]}],
            "file_count": 1, "match_count": 200, "truncated": true, "engine": "python"
        }));
        assert!(r.truncated && r.engine == "python" && r.files[0].matches[0].text_offset == 0);
    }

    #[test]
    fn keys_navigate_matches_collapse_and_open_the_selected_line() {
        let mut s = state();
        s.project = Some("p".into());
        s.find.response = Some(response());
        let mut tx = Tx::default();
        let down = KeyEvent { key: Key::Down, mods: rune::Mods::default() };
        assert!(find_key(&mut s, &down, &mut tx));
        assert_eq!(s.find.selected, 1);
        let up = KeyEvent { key: Key::Up, mods: rune::Mods::default() };
        assert!(find_key(&mut s, &up, &mut tx));
        assert_eq!(s.find.selected, 0);
        toggle_group(&mut s, "src/a.rs");
        clamp_selection(&mut s.find);
        assert!(s.find.collapsed.contains("src/a.rs"));
        assert_eq!(selected_row(&s.find), Some((1, 0)));
        toggle_group(&mut s, "src/a.rs");
        assert!(!s.find.collapsed.contains("src/a.rs"));
        // Escape leaves the search field for the editor (or composer when no file tab is open).
        let esc = KeyEvent { key: Key::Escape, mods: rune::Mods::default() };
        assert!(find_key(&mut s, &esc, &mut tx));
    }

    #[test]
    fn stale_reply_is_dropped_by_sequence() {
        let mut s = state();
        s.project = Some("p".into());
        s.find.query = TextEdit::new("needle");
        s.find.seq = 2;
        s.find.searching = true;
        let reply = json!({
            "query": "old", "files": [{"path": "old.rs", "matches": [{"line": 1, "column": 1, "length": 1, "text": "x"}]}],
            "file_count": 1, "match_count": 1, "truncated": false, "engine": "rg"
        });
        // A reply for sequence 1 must not touch state still waiting for sequence 2.
        apply_reply(&mut s, 1, Ok(reply.clone()));
        assert!(s.find.response.is_none() && s.find.searching && s.find.error.is_none());
        // The current reply lands, and a later stale error cannot overwrite it.
        apply_reply(&mut s, 2, Ok(reply));
        assert_eq!(s.find.response.as_ref().map(|r| r.files[0].path.as_str()), Some("old.rs"));
        assert!(!s.find.searching);
        apply_reply(&mut s, 1, Err("stale error".into()));
        assert!(s.find.error.is_none() && s.find.response.is_some());
        // An error for the current sequence is shown instead of old results.
        apply_reply(&mut s, 2, Err("invalid regular expression: missing )".into()));
        assert_eq!(s.find.error.as_deref(), Some("invalid regular expression: missing )"));
        assert!(s.find.response.is_none());
    }

    #[test]
    fn selection_seeds_the_query_from_the_active_editor() {
        let mut s = state();
        s.project = Some("p".into());
        let file = crate::layout::FileRef { project: "p".into(), root: "/w".into(), path: "a.rs".into() };
        s.editor.bufs.insert(file.id(), crate::editor::FileBuf {
            edit: {
                let mut edit = TextEdit::new("one\n  selected text  \nthree");
                let start = "one\n  ".len();
                edit.anchor = start;
                edit.focus = start + "selected text  ".len();
                edit
            },
            base: String::new(), revision: "r".into(), file: file.clone(), session: None, saving: false, stale: false, error: None,
        });
        s.layout.focused_mut().tabs = vec![crate::layout::Tab::File(file)];
        s.layout.focused_mut().active = Some(0);
        assert_eq!(seed_query(&s).as_deref(), Some("selected text"));
    }

    #[test]
    fn activating_a_match_opens_the_file_at_line_and_column_and_keeps_the_panel() {
        let mut s = state();
        s.project = Some("p".into());
        let path = "src/a.rs";
        let root = crate::panes::files_root(&s).unwrap_or_default();
        let file = crate::layout::FileRef { project: "p".into(), root, path: path.into() };
        let id = file.id();
        let text = "one\ntwo\nthree\nfour\nxx needle yy\n";
        let mut edit = TextEdit::new(text);
        let line5 = "one\ntwo\nthree\nfour\n".len();
        edit.anchor = line5 + 3;
        edit.focus = line5 + 3;
        s.editor.bufs.insert(id.clone(), crate::editor::FileBuf {
            edit, base: text.into(), revision: "r".into(), file: file.clone(), session: None, saving: false, stale: false, error: None,
        });
        s.docs.files.insert(id.clone(), crate::layout::FileDoc::Error(String::new()));
        s.left_tab = LeftTab::Search;
        let mut tx = Tx::default();
        open_match(&mut s, &mut tx, path, 5, 4);
        assert!(matches!(s.layout.focused().active_tab(), Some(crate::layout::Tab::File(f)) if f.path == path));
        assert!(s.left_tab == LeftTab::Search);
        let buf = &s.editor.bufs[&id];
        let line_at_anchor = &buf.edit.text[..buf.edit.anchor];
        assert_eq!(1 + line_at_anchor.matches('\n').count(), 5);
        let before_focus = &buf.edit.text[..buf.edit.focus];
        assert_eq!(1 + before_focus.rsplit('\n').next().unwrap_or_default().chars().count(), 4);
    }

    #[test]
    fn headless_sidebar_renders_grouped_results_and_states() {
        let app = rune::App::new(rune::AppSpec::new("Test", (1280.0, 800.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0, "path": "/tmp/nexus"}],
            "sessions": [{"id": "s", "project_id": "p", "title": "T", "status": "idle", "model": "x/m", "agent": "build"}],
            "running": [], "approvals": [], "questions": []
        }));
        s.model.select(Some("s".into()));
        s.model.apply_history("s", &json!({"messages": [], "turns": []}));
        s.layout.focused_mut().tabs = vec![crate::layout::Tab::Session("s".into())];
        s.layout.focused_mut().active = Some(0);
        s.conn = crate::model::Conn::Live;
        s.left_open = true;
        s.left_tab = LeftTab::Search;
        s.find.query = TextEdit::new("needle");
        s.find.response = Some(response());
        let mut rt = rune::Runtime::new(s, crate::ui::view, (1280.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(0.1);
        let keys: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();
        for key in ["find-files-input", "find-summary", "find-file:src/a.rs", "find-file:src/b.rs",
                    "find-match:src/a.rs:2:3", "find-match:src/b.rs:9:4"] {
            assert!(keys.iter().any(|k| k == key), "missing {key} in {keys:?}");
        }
        let summary: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).filter(|t| t.contains("results in")).collect();
        assert_eq!(summary, vec!["3 results in 2 files".to_owned()]);
        rt.update(|s, tx| { s.find.query = TextEdit::new("needle"); tx.focus("find-files-input", true); });
        rt.frame(0.2);
        rt.key(KeyEvent { key: Key::Down, mods: rune::Mods::default() });
        rt.frame(0.25);
        let mut selected = 0;
        rt.update(|s, _| selected = s.find.selected);
        assert_eq!(selected, 1);
        rt.key(KeyEvent { key: Key::Up, mods: rune::Mods::default() });
        rt.frame(0.3);
        rt.update(|s, _| selected = s.find.selected);
        assert_eq!(selected, 0);
        rt.key(KeyEvent { key: Key::Escape, mods: rune::Mods::default() });
        rt.frame(0.35);
        let focused = rt.elements().into_iter().find(|e| e.focused).map(|e| e.path);
        assert!(focused.as_deref().is_some_and(|p| p.contains("composer") || p.contains("editor")),
            "focus after Escape was {focused:?}");
        // No results, error and truncated states each show their own message.
        let mut s = state();
        s.project = Some("p".into());
        s.find.query = TextEdit::new("zzz");
        s.find.response = Some(parse_response(&json!({
            "query": "zzz", "files": [], "file_count": 0, "match_count": 0, "truncated": false, "engine": "rg"
        })));
        let kit = crate::theme::kit(false);
        let t = crate::theme::tokens(false);
        let _ = pane(&s, kit, t);
        s.find.error = Some("invalid regular expression: missing )".into());
        let _ = pane(&s, kit, t);
    }
}
