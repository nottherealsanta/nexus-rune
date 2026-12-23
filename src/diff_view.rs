//! The one diff tab component: Git diffs, buffer diffs and tool-edit diffs share the same model
//! (`diff.rs`), header, side-by-side / inline layout, word highlights, collapsed regions and change
//! navigation. The right side is laid out separately so a later editor can replace it.

use std::collections::{HashMap, HashSet};

use rune::{El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Kit, ScrollBar};
use serde_json::Value;

use crate::app::State;
use crate::diff::{self, DiffDoc, DiffLine, Expansion, FileDiff, FileText, LineKind, Segment, EXPAND_STEP};
use crate::layout::Tab;
use crate::theme::Tokens;
use crate::ui::{ARG, BASE, BASE_MED, META, MONO, SPLIT_MIN_WIDTH};

/// The most diff rows drawn at once; larger diffs say so rather than stalling the frame.
pub const MAX_DIFF_ROWS: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style { SideBySide, Inline }

impl Default for Style { fn default() -> Self { Style::SideBySide } }

impl Style {
    fn key(self) -> &'static str { match self { Style::SideBySide => "side_by_side", Style::Inline => "inline" } }
    fn from_key(s: &str) -> Option<Style> { match s { "side_by_side" | "split" => Some(Style::SideBySide), "inline" | "unified" => Some(Style::Inline), _ => None } }
    fn json(self) -> String { format!("{{\"style\":\"{}\"}}", self.key()) }
    fn parse(raw: &str) -> Option<Style> {
        serde_json::from_str::<Value>(raw).ok().and_then(|v| v.get("style").and_then(Value::as_str).and_then(Style::from_key))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn pref_path() -> Option<std::path::PathBuf> {
    std::env::var_os("NEXUS10_HOME").map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".nexus")))
        .map(|h| h.join("rune-diff-style.json"))
}
#[cfg(not(target_arch = "wasm32"))]
fn load_style() -> Option<Style> {
    pref_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| Style::parse(&s))
}
#[cfg(not(target_arch = "wasm32"))]
fn save_style(style: Style) -> Result<(), String> {
    let path = pref_path().ok_or("NEXUS10_HOME and HOME are not set")?;
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    std::fs::write(path, style.json()).map_err(|e| e.to_string())
}
#[cfg(target_arch = "wasm32")]
fn load_style() -> Option<Style> {
    use wasm_bindgen::JsCast;
    let storage = js_sys::Reflect::get(&wasm_bindgen::JsValue::from(web_sys::window()?), &wasm_bindgen::JsValue::from_str("localStorage")).ok()?;
    let f: js_sys::Function = js_sys::Reflect::get(&storage, &wasm_bindgen::JsValue::from_str("getItem")).ok()?.dyn_into().ok()?;
    f.call1(&storage, &wasm_bindgen::JsValue::from_str("nexus.rune.diff")).ok()?.as_string().and_then(|s| Style::parse(&s))
}
#[cfg(target_arch = "wasm32")]
fn save_style(style: Style) -> Result<(), String> {
    use wasm_bindgen::JsCast;
    let window = web_sys::window().ok_or("Browser storage is unavailable")?;
    let storage = js_sys::Reflect::get(&wasm_bindgen::JsValue::from(window), &wasm_bindgen::JsValue::from_str("localStorage")).map_err(|_| "Browser storage is unavailable")?;
    let f: js_sys::Function = js_sys::Reflect::get(&storage, &wasm_bindgen::JsValue::from_str("setItem")).map_err(|_| "Browser storage is unavailable")?.dyn_into().map_err(|_| "Browser storage is unavailable")?;
    f.call2(&storage, &wasm_bindgen::JsValue::from_str("nexus.rune.diff"), &wasm_bindgen::JsValue::from_str(&style.json())).map_err(|_| "Browser storage is unavailable")?;
    Ok(())
}

/// Partial answers for one Git diff load: the stored patch plus HEAD, `:index` and working texts.
#[derive(Default)]
pub struct GitParts {
    pub load_gen: u64,
    pub patch: Option<Result<(String, String, crate::diff::GitDiffIds), String>>,
    pub head: Option<FileText>,
    pub index: Option<FileText>,
    pub work: Option<FileText>,
}

impl GitParts {
    pub fn complete(&self) -> bool { self.patch.is_some() && self.head.is_some() && self.index.is_some() && self.work.is_some() }
}

pub struct DiffState {
    pub style: Style,
    /// Documents opened from a timeline tool row (`Tab::DiffDoc`), by id.
    pub docs: HashMap<String, DiffDoc>,
    /// In-flight Git diff reads, by `diff_key`.
    pub loads: HashMap<String, GitParts>,
    /// Per-tab collapsed unchanged region expansions, by placement key.
    pub expansions: HashMap<String, Expansion>,
    /// Per-tab current change (0-based).
    pub current: HashMap<String, usize>,
    /// Collapsed file rows in a multi-file tab, by `{tab key}\x1f{file index}`.
    pub collapsed: HashSet<String>,
    /// Buffer-diff documents computed when the editor's changes view opens or its buffer reloads.
    pub buffers: HashMap<String, DiffDoc>,
    /// Generation for Git diff loads; stale replies from an older load are dropped.
    pub next_load: u64,
    /// Line-selection and in-flight request state for Git diff line actions.
    pub stage: crate::diff_stage::StageState,
}

impl Default for DiffState {
    fn default() -> Self {
        DiffState { style: load_style().unwrap_or_default(), docs: HashMap::new(), loads: HashMap::new(),
            expansions: HashMap::new(), current: HashMap::new(), collapsed: HashSet::new(),
            buffers: HashMap::new(), next_load: 0, stage: Default::default() }
    }
}

pub fn git_key(path: &str, worktree: Option<&str>) -> String {
    format!("git:{}", crate::layout::diff_key(path, worktree))
}

/// The active diff view's state key: a Git/tool diff tab, or a file tab showing its buffer diff.
pub fn active_key(s: &State) -> Option<String> {
    match s.layout.focused().active_tab()? {
        Tab::Diff(path, worktree) => Some(git_key(path, worktree.as_deref())),
        Tab::DiffDoc(id) => Some(format!("doc:{id}")),
        Tab::File(f) if s.toggled.contains(&format!("diff:{}", f.id())) => Some(format!("buffer:{}", f.id())),
        _ => None,
    }
}

pub fn doc_for_key(s: &State, key: &str) -> Option<DiffDoc> {
    if let Some(id) = key.strip_prefix("doc:") { return s.diff.docs.get(id).cloned(); }
    if let Some(dkey) = key.strip_prefix("git:") { return s.docs.diffs.get(dkey).and_then(|r| r.as_ref().ok()).cloned(); }
    if let Some(id) = key.strip_prefix("buffer:") {
        if let Some(doc) = s.diff.buffers.get(id) { return Some(doc.clone()); }
        let buf = s.editor.bufs.get(id)?;
        return Some(diff::doc_from_texts(&buf.file.path, &buf.file.path, &buf.base, &buf.edit.text, Some("Against saved file")));
    }
    None
}

/// The layout used for drawing at this width: inline below the readable split threshold, whatever
/// the remembered preference is.
pub fn effective_style(pref: Style, window_w: f32) -> Style {
    if window_w < SPLIT_MIN_WIDTH { Style::Inline } else { pref }
}

pub fn toggle_style(s: &mut State) {
    s.diff.style = if s.diff.style == Style::SideBySide { Style::Inline } else { Style::SideBySide };
    match save_style(s.diff.style) { Ok(()) => {} Err(e) => s.notice = Some(format!("Could not save diff layout preference: {e}")) }
    s.model.bump();
}

pub fn goto_relative(s: &mut State, tx: &mut Tx, key: &str, forward: bool) {
    let Some(doc) = doc_for_key(s, key) else { return };
    let total = doc.changes;
    if total == 0 { return; }
    let cur = s.diff.current.get(key).copied().filter(|c| *c < total).unwrap_or(0);
    let Some(next) = diff::step_change(Some(cur), total, forward) else { return };
    s.diff.current.insert(key.to_owned(), next);
    if let Some(pos) = diff::change_positions(&doc).get(next) {
        s.diff.collapsed.remove(&format!("{key}\x1f{}", pos.file));
    }
    s.model.bump();
    tx.scroll_into_view_in(format!("diff-scroll:{key}"), format!("diff-change-{}", next + 1));
    tx.instant();
}

/// Next/previous change for the active diff view (`F7` / `⇧F7`).
pub fn step_change(s: &mut State, tx: &mut Tx, forward: bool) -> bool {
    let Some(key) = active_key(s) else { return false };
    goto_relative(s, tx, &key, forward);
    true
}

pub fn open_tool_diff(s: &mut State, tool_id: &str, name: &str, args: &str, diff: Option<&str>) {
    let Some(patch) = diff.map(str::to_owned).or_else(|| diff::synthesized_diff(name, args)) else { return };
    let v: Value = serde_json::from_str(args).unwrap_or(Value::Null);
    let default_path = v.get("path").and_then(Value::as_str).unwrap_or("edit");
    let mut doc = diff::parse_patch(&patch, Some(default_path));
    doc.title = if doc.files.len() == 1 {
        let f = &doc.files[0];
        f.old_path.as_ref().map_or_else(|| f.path.clone(), |old| format!("{old} → {}", f.path))
    } else if doc.files.is_empty() {
        default_path.to_owned()
    } else {
        format!("Changed files ({} files)", doc.files.len())
    };
    let id = format!("tool:{tool_id}");
    s.diff.docs.insert(id.clone(), doc);
    crate::layout::open(s, Tab::DiffDoc(id));
}

pub fn open_changes(s: &mut State, id: &str, doc: DiffDoc) {
    s.diff.docs.insert(id.to_owned(), doc);
    crate::layout::open(s, Tab::DiffDoc(id.to_owned()));
}

/// Recompute the cached buffer diff when the editor's changes view is open (or drop the cache
/// when it is closed or the buffer is gone). Called on toggle, load, reload and save, never per
/// frame.
pub fn refresh_buffer_doc(s: &mut State, id: &str) {
    if !s.toggled.contains(&format!("diff:{id}")) { s.diff.buffers.remove(id); return; }
    let Some(buf) = s.editor.bufs.get(id) else { s.diff.buffers.remove(id); return; };
    let doc = diff::doc_from_texts(&buf.file.path, &buf.file.path, &buf.base, &buf.edit.text, Some("Against saved file"));
    s.diff.buffers.insert(id.to_owned(), doc);
}

/// The compact inline preview of a stored patch inside a tool row (the tab uses the full component).
pub fn inline_patch(s: &State, key: &str, patch: &str, window_w: f32, t: &Tokens) -> El {
    let doc = diff::parse_patch(patch, None);
    body(s, &format!("preview:{key}"), &doc, window_w, t, None)
}

/// One change block's old/new lines drawn by the shared diff renderer (the editor gutter peek).
pub fn change_lines(s: &State, key: &str, lines: &[DiffLine], window_w: f32, t: &Tokens) -> El {
    let mut numbered: Vec<DiffLine> = lines.to_vec();
    for line in &mut numbered { if line.change.is_some() { line.change = Some(1); } }
    let mut doc = DiffDoc { changes: 1, ..Default::default() };
    doc.files.push(FileDiff { path: String::new(), old_path: None, added: 0, removed: 0, note: None,
        sections: vec![crate::diff::Section { label: None, note: None, full: true, diff_id: None, area: None, clipped: false,
            hunks: vec![crate::diff::Hunk { label: None, lines: numbered }] }] });
    body(s, key, &doc, window_w, t, None)
}

/// One monospace cell's advance in points, from the active text system.
pub(crate) fn mono_advance() -> f32 {
    if let Some((advance, _, _)) = rune::text::ascii_metrics(MONO) {
        let w = (b'0'..=b'9').map(|b| advance[(b - 0x20) as usize]).fold(0.0_f32, f32::max);
        if w.is_finite() && w > 0.0 { return w; }
    }
    0.6 * MONO.size
}

/// A diff code line's leading spaces become left padding, so every wrapped row, continuation
/// included, starts where the code begins. An indent at least half the available width is dropped.
pub(crate) fn hang_indent(line: &str, avail: f32) -> (f32, &str) {
    let body = line.trim_start_matches(' ');
    let indent = line.len() - body.len();
    let pad = indent as f32 * mono_advance();
    if indent == 0 || pad * 2.0 >= avail { (0.0, line) } else { (pad, body) }
}

fn styled_body(line: &DiffLine, avail: f32, word_color: rune::Color, t: &Tokens) -> El {
    let normalized = line.text.replace('\t', "    ");
    let (pad, _) = hang_indent(&normalized, avail);
    let indent = normalized.len() - normalized.trim_start_matches(' ').len();
    let trim = if pad > 0.0 { indent } else { 0 };
    let has_words = line.words.iter().any(|w| w.changed);
    if !has_words {
        let body = &normalized[trim.min(normalized.len())..];
        return text(body.to_owned()).font(MONO).color(t.text).pl(6.0 + pad).pr(8.0)
            .wrap_anywhere().grow(1.0).shrink().min_w(0.0);
    }
    let mut spans = Vec::new();
    let mut body = String::new();
    let mut trim_left = trim;
    for part in &line.words {
        let mut txt = part.text.replace('\t', "    ");
        if trim_left > 0 {
            let lead = txt.chars().take_while(|c| *c == ' ').count().min(trim_left);
            txt = txt[lead..].to_owned();
            trim_left -= lead;
        }
        let start = body.len();
        body.push_str(&txt);
        if part.changed && !txt.is_empty() {
            let mut sp = rune::Span::new(start, body.len());
            sp.bg = Some(word_color);
            spans.push(sp);
        }
    }
    rune::rich(body, spans).font(MONO).color(t.text).pl(6.0 + pad).pr(8.0)
        .wrap_anywhere().grow(1.0).shrink().min_w(0.0)
}

fn cell(num: String, line: &DiffLine, tint: rune::Color, num_color: rune::Color, word_color: rune::Color, avail: f32, t: &Tokens, key: String, current: bool) -> El {
    let mut c = row().key(key.clone()).grow(1.0).shrink().min_w(0.0).min_h(20.0).self_stretch().fill(tint).items_start();
    if current { c = c.child(el().key(format!("{key}-current")).w(3.0).self_stretch().fill(t.accent)); }
    c.child(text(num).font(MONO).color(num_color).w(44.0).pr(8.0).align(rune::Align::End))
        .child(styled_body(line, avail, word_color, t))
}

fn empty_cell(t: &Tokens, current: bool) -> El {
    let e = el().grow(1.0).shrink().min_w(0.0).min_h(20.0).self_stretch().fill(t.border.alpha(0.08));
    if current { e.child(el().w(3.0).self_stretch().fill(t.accent)) } else { e }
}

fn fmt_no(n: Option<usize>) -> String { n.map_or_else(String::new, |v| v.to_string()) }

fn tint_for(kind: LineKind, surface: rune::Color, t: &Tokens) -> rune::Color {
    match kind { LineKind::Add => t.add_bg, LineKind::Del => t.del_bg, LineKind::Ctx => surface }
}

fn word_color(kind: LineKind, t: &Tokens) -> rune::Color {
    match kind { LineKind::Add => t.add_bg.mix(t.success, 0.45), LineKind::Del => t.del_bg.mix(t.error, 0.45), LineKind::Ctx => t.hover }
}

fn button(label: String, help: String, on: impl Fn(&mut State, &mut Tx) + 'static, t: &Tokens) -> El {
    el().h(24.0).px(8.0).radius(3.0).center().role("button").label(label.clone()).help(help).hover_fill(t.hover)
        .child(text(label).font(META).color(t.secondary))
        .on_press(move |s: &mut State, tx: &mut Tx| on(s, tx))
}

fn stage_action_button(label: String, help: String, key: String, busy: bool, on: impl Fn(&mut State, &mut Tx) + 'static, t: &Tokens) -> El {
    let b = el().key(key).h(24.0).px(8.0).radius(3.0).center().role("button").label(label.clone()).help(help).hover_fill(t.hover)
        .child(text(label).font(META).color(t.secondary));
    if busy { b.opacity(0.5) } else { b.on_press(move |s: &mut State, tx: &mut Tx| on(s, tx)) }
}

fn hunk_ops_row(key: &str, section: &crate::diff::Section, lines: &[DiffLine], s: &State, t: &Tokens, fi: usize, si: usize, hi: usize) -> Option<El> {
    let target = crate::diff_stage::hunk_target(key, section, lines)?;
    let busy = crate::diff_stage::busy(s, key);
    let mut r = row().w_full().min_h(22.0).px(12.0).gap(8.0).center_y();
    for op in crate::diff_stage::ops_for(target.area) {
        let label = match *op { "stage" => "Stage", "discard" => "Discard", "unstage" => "Unstage", _ => *op };
        let help = match *op {
            "stage" => "Stage this hunk's changed lines",
            "discard" => "Discard this hunk's changed lines (asks first)",
            "unstage" => "Unstage this hunk's changed lines",
            _ => op,
        }.to_owned();
        let target = target.clone();
        let op = op.to_owned();
        r = r.child(stage_action_button(label.to_owned(), help, format!("diff-hunk-{op}-{fi}-{si}-{hi}"), busy,
            move |s, tx| crate::diff_stage::submit(s, tx, target.clone(), &op), t));
    }
    Some(r)
}

fn selection_ops_row(key: &str, section: &crate::diff::Section, s: &State, t: &Tokens, fi: usize, si: usize) -> Option<El> {
    let target = crate::diff_stage::selection_target(s, key, section)?;
    let busy = crate::diff_stage::busy(s, key);
    let n = target.lines.len();
    let mut r = row().key(format!("diff-selection-{fi}-{si}")).w_full().min_h(28.0).px(12.0).gap(8.0).center_y().fill(t.hover);
    r = r.child(text(format!("{n} selected")).font(META).color(t.secondary));
    for op in crate::diff_stage::ops_for(target.area) {
        let label = crate::diff_stage::op_label(*op, n);
        let help = match *op {
            "stage" => "Stage the selected changed lines",
            "discard" => "Discard the selected changed lines (asks first)",
            "unstage" => "Unstage the selected changed lines",
            _ => op,
        }.to_owned();
        let target = target.clone();
        let op = op.to_owned();
        r = r.child(stage_action_button(label, help, format!("diff-selection-{op}-{fi}-{si}"), busy,
            move |s, tx| crate::diff_stage::submit(s, tx, target.clone(), &op), t));
    }
    Some(r)
}

fn header(s: &State, key: &str, title: &str, doc: &DiffDoc, window_w: f32, t: &Tokens) -> El {
    let cur = s.diff.current.get(key).copied().filter(|c| *c < doc.changes).unwrap_or(0);
    let effective = effective_style(s.diff.style, window_w);
    let narrow = effective == Style::Inline && s.diff.style == Style::SideBySide;
    let mut h = row().key("diff-head").w_full().min_h(36.0).px(12.0).gap(8.0).center_y().fill(t.sidebar)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(text(title.to_owned()).font(MONO).color(t.secondary).truncate_middle().shrink().min_w(0.0).key("diff-title"))
        .child(text(format!("+{}", doc.added)).font(META).color(t.success).key("diff-added"))
        .child(text(format!("−{}", doc.removed)).font(META).color(t.error).key("diff-removed"))
        .child(el().grow(1.0));
    if doc.changes > 0 {
        let (kf, kb) = (key.to_owned(), key.to_owned());
        h = h.child(button("↑".to_owned(), "Previous change (⇧F7)".to_owned(), move |s, tx| goto_relative(s, tx, &kb, false), t).key("diff-prev"))
            .child(text(format!("{} of {}", cur + 1, doc.changes)).font(META).color(t.secondary).key("diff-position"))
            .child(button("↓".to_owned(), "Next change (F7)".to_owned(), move |s, tx| goto_relative(s, tx, &kf, true), t).key("diff-next"));
    }
    let (style_label, style_help) = if narrow {
        (format!("Inline · side-by-side needs ≥{} px", SPLIT_MIN_WIDTH as i32), "The window is too narrow for readable side-by-side columns; showing inline. The remembered choice still applies when widened.".to_owned())
    } else if effective == Style::SideBySide {
        ("Side by side".to_owned(), "Switch to inline diff".to_owned())
    } else {
        ("Inline".to_owned(), "Switch to side-by-side diff".to_owned())
    };
    if let Some(target) = crate::diff_edit::editable_for(s, key) {
        if let Some(buf) = s.editor.bufs.get(&target.buffer_id) {
            let status = if buf.saving { "saving…" } else if buf.stale { "changed on disk · reload" } else if buf.dirty() { "● modified" } else { "" };
            if !status.is_empty() {
                h = h.child(text(status.to_owned()).font(META).color(if buf.stale { t.warning } else { t.muted }).key("diff-buffer-status"));
            }
        }
    }
    h.child(button(style_label, style_help, |s, _| toggle_style(s), t).key("diff-style"))
}

fn region_row(place_key: &str, key_prefix: &str, hidden: usize, len: usize, t: &Tokens) -> El {
    let surface = t.panel.mix(t.canvas, 0.5);
    let mut r = row().key(format!("diff-region-{key_prefix}")).w_full().min_h(24.0).px(12.0).gap(8.0).center_y().fill(surface);
    let whole_key = place_key.to_owned();
    r = r.child(el().key(format!("{key_prefix}-all")).h(22.0).px(8.0).radius(3.0).center().role("button").label(format!("Expand {hidden} lines")).hover_fill(t.hover)
        .child(text(format!("⋯ Expand {hidden} lines")).font(META).color(t.accent))
        .on_press(move |s: &mut State| {
            s.diff.expansions.entry(whole_key.clone()).or_default().expand_all();
            s.model.bump();
        }));
    if hidden > EXPAND_STEP {
        let up_key = place_key.to_owned();
        r = r.child(el().key(format!("{key_prefix}-up")).h(22.0).px(8.0).radius(3.0).center().role("button").label(format!("Expand {EXPAND_STEP} lines up")).hover_fill(t.hover)
            .child(text(format!("↑ {EXPAND_STEP} lines")).font(META).color(t.secondary))
            .on_press(move |s: &mut State| {
                s.diff.expansions.entry(up_key.clone()).or_default().step(len, true);
                s.model.bump();
            }));
        let down_key = place_key.to_owned();
        r = r.child(el().key(format!("{key_prefix}-down")).h(22.0).px(8.0).radius(3.0).center().role("button").label(format!("Expand {EXPAND_STEP} lines down")).hover_fill(t.hover)
            .child(text(format!("↓ {EXPAND_STEP} lines")).font(META).color(t.secondary))
            .on_press(move |s: &mut State| {
                s.diff.expansions.entry(down_key.clone()).or_default().step(len, false);
                s.model.bump();
            }));
    }
    r
}

/// The identity of an editable change block, for the Edit button and double-click.
#[derive(Clone)]
struct EditStart {
    key: String,
    target: crate::diff_edit::EditableTarget,
    start: usize,
    count: usize,
}

fn edit_button(start: EditStart, change: usize, t: &Tokens) -> El {
    let st = start;
    button("Edit".to_owned(), "Edit these lines in the working copy (Esc leaves)".to_owned(),
        move |s, tx| crate::diff_edit::start_block(s, tx, &st.key, &st.target, st.start, st.count), t)
        .key(format!("diff-edit-button-{change}"))
}

fn double_click(el: El, start: EditStart) -> El {
    el.on_press(move |s: &mut State, tx: &mut Tx| {
        if tx.press_clicks() > 1 {
            crate::diff_edit::start_block(s, tx, &start.key, &start.target, start.start, start.count);
        }
    })
}

fn diff_edit_range(lines: &[DiffLine], change: Option<usize>) -> Option<(usize, usize)> {
    crate::diff_edit::range_in_lines(lines, change?)
}

struct Renderer<'a> {
    s: &'a State,
    key: &'a str,
    t: &'a Tokens,
    k: Option<&'a Kit>,
    edit: Option<crate::diff_edit::EditableTarget>,
    split: bool,
    cur: Option<usize>,
    surface: rune::Color,
    side_avail: f32,
    unified_avail: f32,
    shown: usize,
    truncated: bool,
    rendered_edit: bool,
}

impl<'a> Renderer<'a> {
    fn budget(&mut self) -> bool {
        if self.shown >= MAX_DIFF_ROWS { self.truncated = true; false } else { true }
    }

    fn line_tint(&self, line: &DiffLine, select: Option<crate::diff::DiffArea>) -> rune::Color {
        let tint = tint_for(line.kind, self.surface, self.t);
        if matches!(line.kind, LineKind::Add | LineKind::Del) {
            if let (Some(area), Some(dl)) = (select, line.diff_line) {
                if crate::diff_stage::is_selected(self.s, self.key, area, dl) {
                    return tint.mix(self.t.accent, 0.3);
                }
            }
        }
        tint
    }

    fn clickable(&self, row_el: El, line: &DiffLine, select: Option<crate::diff::DiffArea>) -> El {
        if let (Some(area), Some(dl)) = (select, line.diff_line) {
            if matches!(line.kind, LineKind::Add | LineKind::Del) {
                let view_key = self.key.to_owned();
                return row_el.on_press(move |s: &mut State| crate::diff_stage::toggle_line(s, &view_key, area, dl));
            }
        }
        row_el
    }

    fn line_rows(&mut self, fi: usize, si: usize, hi: usize, start: usize, end: usize, lines: &[DiffLine], select: Option<crate::diff::DiffArea>, out: &mut El, keyed: &mut HashSet<usize>) {
        let mut i = start;
        while i < end {
            if !self.budget() { return; }
            let line = &lines[i];
            if self.split && line.kind == LineKind::Ctx {
                let lc = cell(fmt_no(line.old_no), line, self.surface, self.t.muted, word_color(LineKind::Ctx, self.t), self.side_avail, self.t, format!("diff-left-ctx-{fi}-{si}-{hi}-{i}"), false);
                let rc = cell(fmt_no(line.new_no), line, self.surface, self.t.muted, word_color(LineKind::Ctx, self.t), self.side_avail, self.t, format!("diff-right-ctx-{fi}-{si}-{hi}-{i}"), false);
                out.push_child(row().key(format!("diff-ctx-{fi}-{si}-{hi}-{i}")).w_full().min_h(20.0)
                    .child(lc).child(el().w(1.0).self_stretch().fill(self.t.border_strong)).child(rc));
                self.shown += 1;
                i += 1;
                continue;
            }
            if self.split && matches!(line.kind, LineKind::Del | LineKind::Add) {
                let mut dels = Vec::new();
                let mut adds = Vec::new();
                let mut cursor = i;
                while cursor < end && lines[cursor].kind == LineKind::Del { dels.push(cursor); cursor += 1; }
                while cursor < end && lines[cursor].kind == LineKind::Add { adds.push(cursor); cursor += 1; }
                let len = dels.len().max(adds.len());
                let change = lines[i].change;
                let action = change.zip(diff_edit_range(lines, change)).zip(self.edit.as_ref()).map(|((_c, (start, count)), target)| EditStart {
                    key: self.key.to_owned(), target: target.clone(), start, count,
                });
                if action.as_ref().is_some_and(|a| crate::diff_edit::editing_block(self.s, self.key, a.start)) {
                    let current = change.is_some_and(|c| Some(c - 1) == self.cur);
                    let editor = self.k.and_then(|k| crate::diff_edit::editor_el(self.s, k, self.t, self.key, self.side_avail, 4.0));
                    if let Some(ed) = editor {
                        let mut left_col = col().grow(1.0).shrink().min_w(0.0).items_start();
                        for line_ix in &dels {
                            let l = &lines[*line_ix];
                            left_col = left_col.child(cell(fmt_no(l.old_no), l, tint_for(l.kind, self.surface, self.t), self.t.error,
                                word_color(LineKind::Del, self.t), self.side_avail, self.t, format!("diff-left-{fi}-{si}-{hi}-{line_ix}"), current));
                        }
                        for _ in dels.len()..len {
                            left_col = left_col.child(empty_cell(self.t, current));
                        }
                        let mut right = row().grow(1.0).shrink().min_w(0.0).min_h(20.0).self_stretch().fill(self.t.add_bg).items_start();
                        if current {
                            right = right.child(el().key(format!("diff-edit-accent-{fi}-{si}-{hi}-{change:?}")).w(3.0).self_stretch().fill(self.t.accent));
                        }
                        out.push_child(row().key(format!("diff-edit-block-{fi}-{si}-{hi}-{change:?}")).w_full().min_h(20.0).items_start()
                            .child(left_col)
                            .child(el().w(1.0).self_stretch().fill(self.t.border_strong))
                            .child(right.child(ed.grow(1.0).shrink().min_w(0.0))));
                        self.shown += len;
                        self.rendered_edit = true;
                        i = cursor;
                        continue;
                    }
                }
                for k in 0..len {
                    if !self.budget() { return; }
                    let l = dels.get(k).map(|ix| &lines[*ix]);
                    let r = adds.get(k).map(|ix| &lines[*ix]);
                    let current = change.is_some_and(|c| Some(c - 1) == self.cur);
                    let lc = l.map(|line| {
                        let c = cell(fmt_no(line.old_no), line, self.line_tint(line, select), self.t.error, word_color(LineKind::Del, self.t), self.side_avail, self.t, format!("diff-left-{fi}-{si}-{hi}-{}", i + k), current);
                        self.clickable(c, line, select)
                    });
                    let mut rc = r.map(|line| {
                        let c = cell(fmt_no(line.new_no), line, self.line_tint(line, select), self.t.success, word_color(LineKind::Add, self.t), self.side_avail, self.t, format!("diff-right-{fi}-{si}-{hi}-{}", i + k), current);
                        self.clickable(c, line, select)
                    });
                    if k == 0 {
                        if let (Some(a), Some(c)) = (action.as_ref(), change) {
                            let btn = edit_button(a.clone(), c, self.t);
                            rc = Some(match rc { Some(cell_el) => cell_el.child(btn), None => row().grow(1.0).shrink().min_w(0.0).min_h(20.0).self_stretch().fill(self.t.border.alpha(0.08)).items_center().child(btn) });
                        }
                    }
                    if let (Some(a), Some(line)) = (action.as_ref(), r) {
                        if line.kind == LineKind::Add { rc = rc.map(|el| double_click(el, a.clone())); }
                    }
                    let row_key = change.filter(|c| keyed.insert(*c)).map(|c| format!("diff-change-{c}"))
                        .unwrap_or_else(|| format!("diff-pair-{fi}-{si}-{hi}-{}", i + k));
                    out.push_child(row().key(row_key).w_full().min_h(20.0)
                        .child(lc.unwrap_or_else(|| empty_cell(self.t, current)))
                        .child(el().w(1.0).self_stretch().fill(self.t.border_strong))
                        .child(rc.unwrap_or_else(|| empty_cell(self.t, current))));
                    self.shown += 1;
                }
                i = cursor;
                continue;
            }
            if !self.split && matches!(line.kind, LineKind::Del | LineKind::Add) {
                let change = line.change;
                let mut cursor = i;
                while cursor < end && lines[cursor].kind != LineKind::Ctx && lines[cursor].change == change { cursor += 1; }
                let action = change.zip(diff_edit_range(lines, change)).zip(self.edit.as_ref()).map(|((_c, (start, count)), target)| EditStart {
                    key: self.key.to_owned(), target: target.clone(), start, count,
                });
                let editing = action.as_ref().is_some_and(|a| crate::diff_edit::editing_block(self.s, self.key, a.start));
                if editing {
                    for ix in i..cursor {
                        let line = &lines[ix];
                        if line.kind != LineKind::Del { continue; }
                        if !self.budget() { return; }
                        let current = change.is_some_and(|c| Some(c - 1) == self.cur);
                        let row_key = line.change.filter(|c| keyed.insert(*c)).map(|c| format!("diff-change-{c}"))
                            .unwrap_or_else(|| format!("diff-line-{fi}-{si}-{hi}-{ix}"));
                        let body_line = styled_body(line, self.unified_avail, word_color(LineKind::Del, self.t), self.t);
                        let mut row_el = row().key(row_key.clone()).w_full().min_h(20.0).fill(self.t.del_bg).items_start();
                        if current { row_el = row_el.child(el().key(format!("{row_key}-current")).w(3.0).self_stretch().fill(self.t.accent)); }
                        out.push_child(row_el
                            .child(text(fmt_no(line.old_no)).font(MONO).color(self.t.muted).w(44.0).pr(8.0).align(rune::Align::End))
                            .child(text("").font(MONO).color(self.t.muted).w(44.0).pr(8.0))
                            .child(text("-").font(MONO).color(self.t.error).w(18.0).center())
                            .child(body_line));
                        self.shown += 1;
                    }
                    let current = change.is_some_and(|c| Some(c - 1) == self.cur);
                    let editor = self.k.and_then(|k| crate::diff_edit::editor_el(self.s, k, self.t, self.key, self.unified_avail, 22.0));
                    if let Some(ed) = editor {
                        if self.budget() {
                            let mut edit_row = row().key(format!("diff-edit-row-{fi}-{si}-{hi}-{change:?}")).w_full().min_h(20.0).fill(self.t.add_bg).items_start();
                            if current {
                                edit_row = edit_row.child(el().key(format!("diff-edit-accent-row-{fi}-{si}-{hi}-{change:?}")).w(3.0).self_stretch().fill(self.t.accent));
                            }
                            out.push_child(edit_row
                                .child(text("").font(MONO).w(44.0))
                                .child(ed.grow(1.0).shrink().min_w(0.0)));
                            self.shown += 1;
                            self.rendered_edit = true;
                        }
                    }
                    i = cursor;
                    continue;
                }
                let mut first = true;
                for ix in i..cursor {
                    if !self.budget() { return; }
                    let line = &lines[ix];
                    let current = change.is_some_and(|c| Some(c - 1) == self.cur);
                    let tint = self.line_tint(line, select);
                    let (sign, sign_color, old_no, new_no) = match line.kind {
                        LineKind::Add => ("+", self.t.success, None, line.new_no),
                        LineKind::Del => ("-", self.t.error, line.old_no, None),
                        LineKind::Ctx => (" ", self.t.muted, line.old_no, line.new_no),
                    };
                    let row_key = if first { change.filter(|c| keyed.insert(*c)).map(|c| format!("diff-change-{c}")) }
                        else { None }.unwrap_or_else(|| format!("diff-line-{fi}-{si}-{hi}-{ix}"));
                    let body_line = styled_body(line, self.unified_avail, word_color(line.kind, self.t), self.t);
                    let mut row_el = row().key(row_key.clone()).w_full().min_h(20.0).fill(tint).items_start();
                    if current { row_el = row_el.child(el().key(format!("{row_key}-current")).w(3.0).self_stretch().fill(self.t.accent)); }
                    row_el = row_el
                        .child(text(fmt_no(old_no)).font(MONO).color(self.t.muted).w(44.0).pr(8.0).align(rune::Align::End))
                        .child(text(fmt_no(new_no)).font(MONO).color(self.t.muted).w(44.0).pr(8.0).align(rune::Align::End))
                        .child(text(sign).font(MONO).color(sign_color).w(18.0).center())
                        .child(body_line);
                    if first {
                        if let (Some(a), Some(c)) = (action.as_ref(), change) { row_el = row_el.child(edit_button(a.clone(), c, self.t)); }
                        first = false;
                    }
                    if let (Some(a), true) = (action.as_ref(), line.kind == LineKind::Add) { row_el = double_click(row_el, a.clone()); }
                    row_el = self.clickable(row_el, line, select);
                    out.push_child(row_el);
                    self.shown += 1;
                }
                i = cursor;
                continue;
            }
            let current = line.change.is_some_and(|c| Some(c - 1) == self.cur);
            let tint = self.line_tint(line, select);
            let (sign, sign_color, old_no, new_no) = match line.kind {
                LineKind::Add => ("+", self.t.success, None, line.new_no),
                LineKind::Del => ("-", self.t.error, line.old_no, None),
                LineKind::Ctx => (" ", self.t.muted, line.old_no, line.new_no),
            };
            let row_key = line.change.filter(|c| keyed.insert(*c)).map(|c| format!("diff-change-{c}"))
                .unwrap_or_else(|| format!("diff-line-{fi}-{si}-{hi}-{i}"));
            let body = styled_body(line, self.unified_avail, word_color(line.kind, self.t), self.t);
            let mut row_el = row().key(row_key.clone()).w_full().min_h(20.0).fill(tint).items_start();
            if current { row_el = row_el.child(el().key(format!("{row_key}-current")).w(3.0).self_stretch().fill(self.t.accent)); }
            row_el = self.clickable(row_el, line, select);
            out.push_child(row_el
                .child(text(fmt_no(old_no)).font(MONO).color(self.t.muted).w(44.0).pr(8.0).align(rune::Align::End))
                .child(text(fmt_no(new_no)).font(MONO).color(self.t.muted).w(44.0).pr(8.0).align(rune::Align::End))
                .child(text(sign).font(MONO).color(sign_color).w(18.0).center())
                .child(body));
            self.shown += 1;
            i += 1;
        }
    }

    fn segment(&mut self, fi: usize, si: usize, hi: usize, hunk_lines: &[DiffLine], seg: Segment, select: Option<crate::diff::DiffArea>, out: &mut El, keyed: &mut HashSet<usize>) {
        match seg {
            Segment::Lines { start, end } => self.line_rows(fi, si, hi, start, end, hunk_lines, select, out, keyed),
            Segment::Region { region, start, len } => {
                let place = format!("{}\x1f{fi}\x1f{si}\x1f{hi}\x1f{region}", self.key);
                let key_prefix = format!("diff-expand-{fi}-{si}-{hi}-{region}");
                let exp = self.s.diff.expansions.get(&place).copied().unwrap_or_default();
                let hidden = exp.hidden(len);
                let (top, bottom) = if exp.all || hidden == 0 { (len, 0) } else {
                    let top = exp.top.min(len);
                    let bottom = exp.bottom.min(len.saturating_sub(top));
                    (top, bottom)
                };
                if top > 0 { self.line_rows(fi, si, hi, start, start + top, hunk_lines, select, out, keyed); }
                if hidden > 0 && self.budget() {
                    out.push_child(region_row(&place, &key_prefix, hidden, len, self.t));
                    self.shown += 1;
                }
                if bottom > 0 { self.line_rows(fi, si, hi, start + len - bottom, start + len, hunk_lines, select, out, keyed); }
            }
        }
    }
}

fn file_block_title(file: &FileDiff, t: &Tokens, collapsed: bool) -> El {
    let name = file.old_path.as_ref().filter(|old| *old != &file.path).map_or_else(|| file.path.clone(), |old| format!("{old} → {}", file.path));
    row().w_full().min_h(28.0).px(12.0).gap(8.0).center_y()
        .child(text(if collapsed { "⏵" } else { "⏷" }).font(META).color(t.muted))
        .child(text(name).font(ARG).color(t.secondary).truncate_middle().shrink().min_w(0.0))
        .child(text(format!("+{}", file.added)).font(META).color(t.success))
        .child(text(format!("−{}", file.removed)).font(META).color(t.error))
}

/// Rows a line slice draws: every line inline, or one row per context/paired changed line in
/// side-by-side layout.
fn line_rows_count(lines: &[DiffLine], start: usize, end: usize, split: bool) -> usize {
    if !split { return end.saturating_sub(start); }
    let mut rows = 0;
    let mut i = start;
    while i < end {
        if lines[i].kind == LineKind::Ctx {
            rows += 1;
            i += 1;
            continue;
        }
        let mut dels = 0;
        let mut adds = 0;
        while i < end && lines[i].kind == LineKind::Del { dels += 1; i += 1; }
        while i < end && lines[i].kind == LineKind::Add { adds += 1; i += 1; }
        rows += dels.max(adds);
    }
    rows
}

/// Visible rows after collapsing and expanding, matching what the renderer counts toward
/// [`MAX_DIFF_ROWS`]. Used for the capped message's hidden-row count.
fn visible_rows(s: &State, key: &str, doc: &DiffDoc, split: bool) -> usize {
    let multi = doc.files.len() > 1 || doc.title == "Changed files";
    let mut rows = 0;
    for (fi, file) in doc.files.iter().enumerate() {
        let collapsed = multi && s.diff.collapsed.contains(&format!("{key}\x1f{fi}"));
        if multi {
            rows += 1;
            if collapsed { continue; }
        }
        if file.note.is_some() && !multi && !file.sections.iter().any(|s| s.note.is_some()) { rows += 1; }
        if file.note.is_none() && file.sections.iter().any(|s| !s.full && s.note.is_none()) { rows += 1; }
        for (si, section) in file.sections.iter().enumerate() {
            if section.label.is_some() { rows += 1; }
            if section.note.is_some() { rows += 1; }
            for (hi, hunk) in section.hunks.iter().enumerate() {
                if hunk.label.is_some() { rows += 1; }
                for seg in diff::layout_lines(&hunk.lines, diff::can_collapse(section)) {
                    match seg {
                        Segment::Lines { start, end } => rows += line_rows_count(&hunk.lines, start, end, split),
                        Segment::Region { region, start, len } => {
                            let place = format!("{key}\x1f{fi}\x1f{si}\x1f{hi}\x1f{region}");
                            let exp = s.diff.expansions.get(&place).copied().unwrap_or_default();
                            let hidden = exp.hidden(len);
                            let (top, bottom) = if exp.all || hidden == 0 { (len, 0) } else {
                                (exp.top.min(len), exp.bottom.min(len.saturating_sub(exp.top)))
                            };
                            if top > 0 { rows += line_rows_count(&hunk.lines, start, start + top, split); }
                            if hidden > 0 { rows += 1; }
                            if bottom > 0 { rows += line_rows_count(&hunk.lines, start + len - bottom, start + len, split); }
                        }
                    }
                }
            }
        }
    }
    rows
}

fn body(s: &State, key: &str, doc: &DiffDoc, window_w: f32, t: &Tokens, k: Option<&Kit>) -> El {
    let split = effective_style(s.diff.style, window_w) == Style::SideBySide;
    let surface = t.panel.mix(t.canvas, 0.5);
    let cur = s.diff.current.get(key).copied().filter(|c| *c < doc.changes);
    let cur = cur.or_else(|| (doc.changes > 0).then_some(0));
    let mut r = Renderer {
        s, key, t, k, edit: crate::diff_edit::editable_for(s, key), split, cur, surface,
        side_avail: ((window_w - 1.0) / 2.0 - 58.0).max(1.0),
        unified_avail: (window_w - 114.0).max(1.0),
        shown: 0, truncated: false, rendered_edit: false,
    };
    let mut c = col().w_full().radius(4.0).clip_rounded(4.0).fill(surface).py(4.0);
    let multi = doc.files.len() > 1 || doc.title == "Changed files";
    let mut keyed: HashSet<usize> = HashSet::new();
    if doc.files.is_empty() {
        c = c.child(col().w_full().padding(16.0).child(text("No changes.").font(BASE).color(t.muted)));
    }
    if let Some(note) = &doc.note {
        c = c.child(col().w_full().min_h(22.0).px(12.0).center_y().child(text(note.clone()).font(META).color(t.warning).truncate()));
    }
    'files: for (fi, file) in doc.files.iter().enumerate() {
        let collapse_key = format!("{key}\x1f{fi}");
        let collapsed = multi && s.diff.collapsed.contains(&collapse_key);
        if multi {
            if !r.budget() { break; }
            let ck = collapse_key.clone();
            c = c.child(row().key(format!("diff-file-{fi}")).w_full().min_h(28.0).radius(3.0).hover_fill(t.hover).role("button")
                .label(format!("{} {} +{} −{}", if collapsed { "expand" } else { "collapse" }, file.path, file.added, file.removed))
                .child(file_block_title(file, t, collapsed))
                .on_press(move |s: &mut State| {
                    if !s.diff.collapsed.remove(&ck) { s.diff.collapsed.insert(ck.clone()); }
                    s.model.bump();
                }));
            r.shown += 1;
            if collapsed { continue; }
        }
        if let Some(note) = &file.note {
            if !multi && !file.sections.iter().any(|s| s.note.is_some()) {
                if !r.budget() { break 'files; }
                c = c.child(col().w_full().min_h(22.0).px(12.0).center_y().child(text(note.clone()).font(META).color(t.warning).truncate()));
                r.shown += 1;
            }
        }
        if file.note.is_none() && file.sections.iter().any(|s| !s.full && s.note.is_none()) {
            if !r.budget() { break 'files; }
            c = c.child(row().w_full().min_h(20.0).px(12.0).center_y()
                .child(text("Only the stored hunks are shown; the full file is not available.").font(META).color(t.muted).truncate()));
            r.shown += 1;
        }
        for (si, section) in file.sections.iter().enumerate() {
            if !r.budget() { break 'files; }
            if let Some(label) = &section.label {
                c = c.child(row().w_full().min_h(24.0).px(12.0).center_y()
                    .child(text(label.clone()).font(BASE_MED).color(t.secondary)));
                r.shown += 1;
            }
            if let Some(note) = &section.note {
                if !r.budget() { break 'files; }
                c = c.child(row().w_full().min_h(20.0).px(12.0).center_y()
                    .child(text(note.clone()).font(META).color(t.muted).truncate()));
                r.shown += 1;
            }
            if let Some(row_el) = selection_ops_row(key, section, s, t, fi, si) {
                if !r.budget() { break 'files; }
                c = c.child(row_el);
                r.shown += 1;
            }
            let select = if section.diff_id.as_deref().is_some_and(|id| !id.is_empty()) && !section.clipped {
                section.area
            } else { None };
            for (hi, hunk) in section.hunks.iter().enumerate() {
                if !r.budget() { break 'files; }
                if let Some(label) = &hunk.label {
                    let mut hr = row().w_full().min_h(22.0).px(12.0).gap(8.0).center_y()
                        .child(text(format!("⋯ {label}")).font(META).color(t.muted).truncate().grow(1.0).shrink().min_w(0.0));
                    if let Some(ops) = hunk_ops_row(key, section, &hunk.lines, s, t, fi, si, hi) {
                        // The ops row is a row of buttons; flatten its children into the header.
                        hr = hr.child(ops);
                    }
                    c = c.child(hr);
                    r.shown += 1;
                }
                let segments = diff::layout_lines(&hunk.lines, diff::can_collapse(section));
                for seg in segments {
                    r.segment(fi, si, hi, &hunk.lines, seg, select, &mut c, &mut keyed);
                    if r.truncated { break; }
                }
                if r.truncated { break; }
            }
            if r.truncated { break; }
        }
    }
    if r.truncated {
        let total = visible_rows(s, key, doc, split);
        let hidden = total.saturating_sub(r.shown);
        c = c.child(row().key("diff-capped").w_full().min_h(24.0).px(12.0).center_y()
            .child(text(format!("Diff capped: showing {} of {total} visible rows after collapsing; {hidden} rows hidden (large diff limit).", r.shown)).font(META).color(t.warning)));
    }
    if r.edit.is_some() && !r.rendered_edit {
        let editor = r.k.and_then(|k| crate::diff_edit::editor_el(s, k, t, key, (window_w - 114.0).max(40.0), 4.0));
        if let Some(ed) = editor {
            c = c.child(row().key("diff-edit-orphan").w_full().min_h(20.0).px(12.0).items_start()
                .child(text("Edit").font(META).color(t.secondary).w(36.0).key("diff-edit-orphan-label"))
                .child(ed.grow(1.0).shrink().min_w(0.0)));
        }
    }
    c
}

fn view(s: &State, key: &str, title: &str, doc: &DiffDoc, window_w: f32, t: &Tokens, k: Option<&Kit>) -> El {
    let scroll_cell = crate::diff_stage::scroll_handle(s, key);
    col().grow(1.0).min_h(0.0).w_full()
        .child(header(s, key, title, doc, window_w, t).key("diff-header"))
        .child(col().key(format!("diff-scroll:{key}")).on_scroll_offset(move |p| scroll_cell.set(p.offset[1] as f32)).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
            .child(col().w_full().padding(12.0).child(body(s, key, doc, window_w, t, k).key(format!("diff-body:{key}"))))
            .scroll_bar_styled(crate::theme::scroll_style(t)))
}

/// A Git change tab: the same component fed from `s.docs.diffs`, loaded by `layout::load_diff`.
pub fn git_tab(s: &State, path: &str, worktree: Option<&str>, t: &Tokens, window_w: f32, k: Option<&Kit>) -> El {
    let key = git_key(path, worktree);
    match s.docs.diffs.get(&crate::layout::diff_key(path, worktree)) {
        None => col().grow(1.0).min_h(0.0).w_full()
            .child(header(s, &key, path, &DiffDoc::default(), window_w, t).key("diff-header"))
            .child(col().w_full().padding(16.0).child(text("Loading…").font(BASE).color(t.muted))),
        Some(Err(e)) => col().grow(1.0).min_h(0.0).w_full()
            .child(header(s, &key, path, &DiffDoc::default(), window_w, t).key("diff-header"))
            .child(col().w_full().padding(16.0).child(text(e.clone()).font(BASE).color(t.error).wrap())),
        Some(Ok(doc)) => view(s, &key, path, doc, window_w, t, k),
    }
}

/// A tool-edit or changed-files diff tab (`Tab::DiffDoc`).
pub fn doc_tab(s: &State, id: &str, t: &Tokens, window_w: f32, k: Option<&Kit>) -> El {
    let key = format!("doc:{id}");
    let Some(doc) = s.diff.docs.get(id) else {
        return col().grow(1.0).min_h(0.0).w_full()
            .child(header(s, &key, "Diff", &DiffDoc::default(), window_w, t).key("diff-header"))
            .child(col().w_full().padding(16.0).child(text("This diff is no longer available; reopen it from the timeline.").font(BASE).color(t.muted).wrap()));
    };
    view(s, &key, &doc.title, doc, window_w, t, k)
}

/// The buffer diff view inside a file tab (Diff/Text toggle owned by the editor header). Its
/// document is cached by [`refresh_buffer_doc`], so drawing never computes a diff.
pub fn buffer_diff(s: &State, path: &str, id: &str, window_w: f32, t: &Tokens, k: Option<&Kit>) -> El {
    let key = format!("buffer:{id}");
    let Some(doc) = s.diff.buffers.get(id) else {
        return col().grow(1.0).min_h(0.0).w_full().padding(16.0)
            .child(text("Loading changes…").font(BASE).color(t.muted));
    };
    view(s, &key, path, doc, window_w, t, k)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::parse_patch;

    #[test]
    fn remembered_style_round_trips_and_narrow_forces_inline() {
        assert_eq!(Style::parse(&Style::SideBySide.json()), Some(Style::SideBySide));
        assert_eq!(Style::parse(&Style::Inline.json()), Some(Style::Inline));
        assert_eq!(Style::parse("{}"), None);
        assert_eq!(effective_style(Style::SideBySide, 1440.0), Style::SideBySide);
        assert_eq!(effective_style(Style::SideBySide, 800.0), Style::Inline);
        assert_eq!(effective_style(Style::Inline, 1440.0), Style::Inline);
    }

    #[test]
    fn narrow_header_explains_inline_and_shows_position() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.diff.style = Style::SideBySide;
        let key = "doc:test";
        let doc = parse_patch("@@ -1,2 +1,2 @@\n a\n-b\n+c", Some("f.rs"));
        state.diff.docs.insert("test".into(), doc);
        state.diff.current.insert(key.into(), 0);
        let render = |s: &State, _: &mut rune::Cx<State>| {
            col().w(800.0).child(doc_tab(s, "test", crate::theme::tokens(false), 800.0, None))
        };
        let mut rt = rune::Runtime::new(state, render, (800.0, 600.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let elements = rt.elements();
        let texts: Vec<String> = elements.iter().filter_map(|e| e.text.clone()).collect();
        let labels: Vec<String> = elements.iter().filter_map(|e| e.label.clone()).collect();
        assert!(texts.iter().any(|l| l.contains("1 of 1")), "{texts:?}");
        assert!(labels.iter().any(|l| l.contains("needs ≥1100 px")), "toggle says why: {labels:?}");
        assert!(texts.iter().any(|t| t == "+1"), "{texts:?}");
    }

    #[test]
    fn collapsed_region_expands_whole_and_by_twenty() {
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 800.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.diff.style = Style::Inline;
        let old: String = (0..80).map(|i| format!("line {i}\n")).collect();
        let new = format!("changed\n{}", (1..80).map(|i| format!("line {i}\n")).collect::<String>());
        let doc = diff::doc_from_texts("f", "f.rs", &old, &new, None);
        state.diff.docs.insert("big".into(), doc);
        let render = |s: &State, _: &mut rune::Cx<State>| {
            col().w(1200.0).child(doc_tab(s, "big", crate::theme::tokens(false), 1200.0, None))
        };
        let mut rt = rune::Runtime::new(state, render, (1200.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let elements = rt.elements();
        let labels: Vec<String> = elements.iter().filter_map(|e| e.label.clone()).collect();
        assert!(labels.iter().any(|l| l.starts_with("Expand 76 lines")), "{labels:?}");
        assert!(labels.iter().any(|l| l.contains("20 lines up")), "{labels:?}");
    }

    #[test]
    fn side_by_side_renders_paired_cells_and_inline_toggle() {
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 800.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.diff.style = Style::SideBySide;
        let doc = parse_patch("@@ -1,2 +1,2 @@\n ctx\n-old\n+new", Some("f.rs"));
        state.diff.docs.insert("c".into(), doc);
        let render = |s: &State, _: &mut rune::Cx<State>| {
            col().w(1200.0).child(doc_tab(s, "c", crate::theme::tokens(false), 1200.0, None))
        };
        let mut rt = rune::Runtime::new(state, render, (1200.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(elements.iter().any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("diff-left-"))));
        assert!(elements.iter().any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("diff-right-"))));
        let labels: Vec<String> = elements.iter().filter_map(|e| e.label.clone()).collect();
        assert!(labels.iter().any(|l| l == "Side by side"), "{labels:?}");
    }

    #[test]
    fn tool_edit_and_changed_files_open_tabs() {
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 800.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        let args = serde_json::json!({"path": "a.rs", "old_string": "old", "new_string": "new"}).to_string();
        open_tool_diff(&mut state, "call1", "edit", &args, None);
        assert!(matches!(state.layout.focused().active_tab(), Some(Tab::DiffDoc(id)) if id == "tool:call1"));
        assert_eq!(state.diff.docs["tool:call1"].files[0].path, "a.rs");
        let merged = diff::merge_tool_diffs(&[
            "diff --git a/a.rs b/a.rs\n@@ -1 +1 @@\n-one\n+two\n",
            "diff --git a/a.rs b/a.rs\n@@ -3 +3 @@\n-three\n+four\n",
        ]);
        open_changes(&mut state, "changes:g", merged);
        assert!(matches!(state.layout.focused().active_tab(), Some(Tab::DiffDoc(id)) if id == "changes:g"));
        let doc = &state.diff.docs["changes:g"];
        assert_eq!(doc.title, "Changed files");
        assert_eq!(doc.files[0].sections.len(), 2);
        assert_eq!(doc.files[0].sections[0].label.as_deref(), Some("Edit 1"));
    }

    #[test]
    fn twenty_thousand_line_diff_collapses_and_all_three_changes_are_reachable_with_f7() {
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 800.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.diff.style = Style::SideBySide;
        let old: String = (0..20_000).map(|i| format!("line {i}\n")).collect();
        let new: String = (0..20_000).map(|i| {
            if matches!(i, 3000 | 10_000 | 17_000) { format!("changed {i}\n") } else { format!("line {i}\n") }
        }).collect();
        let doc = diff::doc_from_texts("big", "big.rs", &old, &new, None);
        assert_eq!(doc.changes, 3);
        open_changes(&mut state, "big", doc);
        let render = |s: &State, _: &mut rune::Cx<State>| {
            col().w(1200.0).child(doc_tab(s, "big", crate::theme::tokens(false), 1200.0, None))
        };
        let mut rt = rune::Runtime::new(state, render, (1200.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let elements = rt.elements();
        for change in 1..=3 {
            assert!(elements.iter().any(|e| e.key.as_deref() == Some(&format!("diff-change-{change}"))), "change {change} is drawn after collapsing");
        }
        assert!(!elements.iter().any(|e| e.key.as_deref() == Some("diff-capped")), "20,000 raw lines collapse to visible rows under the cap");
        let f7 = rune::KeyEvent { key: rune::Key::Function(7), mods: rune::Mods::default() };
        let mut clock = 0.1;
        for expected in [1usize, 2, 0] {
            rt.update(|s, tx| { assert!(crate::commands::dispatch_key(s, &f7, tx), "F7 reaches the diff context"); });
            rt.frame(clock);
            clock += 0.1;
            rt.update(|s, _| assert_eq!(s.diff.current.get("doc:big"), Some(&expected)));
        }
    }

    #[test]
    fn row_cap_counts_visible_rows_after_collapsing_and_reports_hidden_rows() {
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 800.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.diff.style = Style::SideBySide;
        let old: String = (0..2400).map(|i| format!("old {i}\n")).collect();
        let new: String = (0..2400).map(|i| format!("new {i}\n")).collect();
        let doc = diff::doc_from_texts("capped", "capped.rs", &old, &new, None);
        state.diff.docs.insert("capped".into(), doc);
        let render = |s: &State, _: &mut rune::Cx<State>| {
            col().w(1200.0).child(doc_tab(s, "capped", crate::theme::tokens(false), 1200.0, None))
        };
        let mut rt = rune::Runtime::new(state, render, (1200.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(elements.iter().any(|e| e.key.as_deref() == Some("diff-capped")), "over 2,000 visible rows is capped");
        let texts: Vec<&str> = elements.iter().filter_map(|e| e.text.as_deref()).collect();
        assert!(texts.iter().any(|t| t.contains("showing 2000 of 2401 visible rows after collapsing") && t.contains("401 rows hidden")), "{texts:?}");
    }

    #[test]
    fn current_change_keeps_red_and_green_and_draws_accent_bars() {
        let t = crate::theme::tokens(false);
        let surface = t.panel.mix(t.canvas, 0.5);
        assert_eq!(tint_for(LineKind::Del, surface, &t), t.del_bg);
        assert_eq!(tint_for(LineKind::Add, surface, &t), t.add_bg);
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 800.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.diff.style = Style::SideBySide;
        let doc = parse_patch("@@ -1,4 +1,4 @@\n a\n-old\n+new\n b\n-c\n+d", Some("f.rs"));
        state.diff.docs.insert("mark".into(), doc);
        let render = |s: &State, _: &mut rune::Cx<State>| {
            col().w(1200.0).child(doc_tab(s, "mark", crate::theme::tokens(false), 1200.0, None))
        };
        let mut rt = rune::Runtime::new(state, render, (1200.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let bars: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).filter(|k| k.ends_with("-current")).collect();
        assert!(bars.len() >= 2, "both columns of the current change carry a left-edge accent bar: {bars:?}");
        rt.update(|s, _| { s.diff.current.insert("doc:mark".into(), 1); });
        rt.frame(0.1);
        let bars2: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).filter(|k| k.ends_with("-current")).collect();
        assert!(bars2.len() >= 2 && bars2 != bars, "moving to change 2 moves the bars: {bars:?} -> {bars2:?}");
    }

    #[test]
    fn buffer_diff_uses_the_cached_document_and_refreshes_only_on_change() {
        let app = rune::App::new(rune::AppSpec::new("Test", (900.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        let file = crate::layout::FileRef { project: "p1".into(), root: "/w".into(), path: "a.rs".into() };
        let id = file.id();
        state.editor.bufs.insert(id.clone(), crate::editor::FileBuf {
            edit: rune::TextEdit::new("a\nb\nc\n"), base: "a\nb\nc\n".into(), revision: "r".into(),
            file, session: None, saving: false, stale: false, error: None,
        });
        state.toggled.insert(format!("diff:{id}"));
        let render = |s: &State, _: &mut rune::Cx<State>| {
            let id = s.editor.bufs.keys().next().cloned().unwrap_or_default();
            col().w(900.0).child(buffer_diff(s, "a.rs", &id, 900.0, crate::theme::tokens(false), None))
        };
        let mut rt = rune::Runtime::new(state, render, (900.0, 600.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some("Loading changes…")), "drawing does not compute the diff");
        let rid = id.clone();
        rt.update(|s, tx| { refresh_buffer_doc(s, &rid); tx.instant(); });
        rt.frame(0.1);
        assert!(!rt.elements().iter().any(|e| e.text.as_deref() == Some("Loading changes…")));
        rt.update(|s, _| {
            s.editor.bufs.get_mut(&rid).unwrap().edit.replace_text("a\nB\nc\n");
            refresh_buffer_doc(s, &rid);
            let doc = doc_for_key(s, &format!("buffer:{rid}")).unwrap();
            assert_eq!((doc.changes, doc.added, doc.removed), (1, 1, 1));
        });
    }
    fn git_diff_state(area: crate::diff::DiffArea, clipped: bool) -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 800.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.project = Some("p1".into());
        state.diff.style = Style::Inline;
        let patch = "diff --git a/a.rs b/a.rs\nindex 1111111..2222222 100644\n--- a/a.rs\n+++ b/a.rs\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n";
        let ids = crate::diff::GitDiffIds {
            staged_id: (area == crate::diff::DiffArea::Staged).then(|| "sha256:s".into()).unwrap_or_default(),
            unstaged_id: (area == crate::diff::DiffArea::Unstaged).then(|| "sha256:u".into()).unwrap_or_default(),
            staged_clipped: clipped && area == crate::diff::DiffArea::Staged,
            unstaged_clipped: clipped && area == crate::diff::DiffArea::Unstaged,
        };
        let doc = if area == crate::diff::DiffArea::Staged {
            crate::diff::git_doc_with_ids("a.rs", patch, "", &crate::diff::FileText::missing(), &crate::diff::FileText::missing(), &crate::diff::FileText::missing(), &ids)
        } else {
            crate::diff::git_doc_with_ids("a.rs", "", patch, &crate::diff::FileText::missing(), &crate::diff::FileText::missing(), &crate::diff::FileText::missing(), &ids)
        };
        state.docs.diffs.insert(crate::layout::diff_key("a.rs", Some("/w")), Ok(doc));
        state
    }

    #[test]
    fn unstaged_hunk_headers_offer_stage_and_discard_and_selection_offers_line_actions() {
        let state = git_diff_state(crate::diff::DiffArea::Unstaged, false);
        let render = |s: &State, _: &mut rune::Cx<State>| {
            col().w(1200.0).child(git_tab(s, "a.rs", Some("/w"), crate::theme::tokens(false), 1200.0, None))
        };
        let mut rt = rune::Runtime::new(state, render, (1200.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let keys: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();
        assert!(keys.iter().any(|k| k == "diff-hunk-stage-0-0-0"), "{keys:?}");
        assert!(keys.iter().any(|k| k == "diff-hunk-discard-0-0-0"), "{keys:?}");
        assert!(!keys.iter().any(|k| k.contains("diff-hunk-unstage")), "unstaged has no Unstage");
        assert!(!keys.iter().any(|k| k.starts_with("diff-selection-")), "no selection row before a line is selected");
        rt.update(|s, _| {
            crate::diff_stage::toggle_line(s, "git:/w\0a.rs", crate::diff::DiffArea::Unstaged, 7);
        });
        rt.frame(0.1);
        let els = rt.elements();
        let keys: Vec<String> = els.iter().filter_map(|e| e.key.clone()).collect();
        assert!(keys.iter().any(|k| k.starts_with("diff-selection-")), "{keys:?}");
        let texts: Vec<String> = els.iter().filter_map(|e| e.text.clone()).collect();
        assert!(texts.iter().any(|t| t == "1 selected"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Stage 1 line"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Discard 1 line"), "{texts:?}");
        // While a request runs the buttons stay rendered but disabled (no press handler).
        rt.update(|s, _| { s.diff.stage.running.insert("git:/w\0a.rs".into()); });
        rt.frame(0.2);
        let busy_el = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("diff-hunk-stage-0-0-0")).unwrap();
        assert!(busy_el.opacity < 0.7, "busy button is visibly disabled: {}", busy_el.opacity);
    }

    #[test]
    fn staged_hunk_headers_offer_unstage_and_clipped_sections_offer_no_line_actions() {
        let state = git_diff_state(crate::diff::DiffArea::Staged, false);
        let render = |s: &State, _: &mut rune::Cx<State>| {
            col().w(1200.0).child(git_tab(s, "a.rs", Some("/w"), crate::theme::tokens(false), 1200.0, None))
        };
        let mut rt = rune::Runtime::new(state, render, (1200.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let keys: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();
        assert!(keys.iter().any(|k| k == "diff-hunk-unstage-0-0-0"), "{keys:?}");
        assert!(!keys.iter().any(|k| k.starts_with("diff-hunk-stage") || k.starts_with("diff-hunk-discard")));

        let clipped = git_diff_state(crate::diff::DiffArea::Unstaged, true);
        let render = |s: &State, _: &mut rune::Cx<State>| {
            col().w(1200.0).child(git_tab(s, "a.rs", Some("/w"), crate::theme::tokens(false), 1200.0, None))
        };
        let mut rt = rune::Runtime::new(clipped, render, (1200.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let keys: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();
        assert!(!keys.iter().any(|k| k.starts_with("diff-hunk-stage") || k.starts_with("diff-hunk-discard") || k.starts_with("diff-selection-")), "{keys:?}");
    }

}
