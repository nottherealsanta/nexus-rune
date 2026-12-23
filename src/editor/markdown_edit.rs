//! Markdown editing views for the Files editor: Live (click a rendered block to edit its
//! Markdown, the other blocks stay rendered) and Rich (edit styled text with markup hidden).
//! The buffer's `FileBuf.edit` remains the authoritative source of truth; every edit is spliced
//! into it immediately with `amend_text`, so Source, dirty, save and undo stay in sync.

use std::collections::HashMap;
use std::ops::Range;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use rune::{Block, El, Mark, MarkRange, ScrollSpec, TextEdit, TextStyle, Tx, col, el, row, text};
use rune_kit::{CodeEditor, CodeLayoutOptions, CodeLayoutSnapshot, Kit, Markdown, ScrollBar};
use serde_json::{Value, json};

use crate::app::State as AppState;
use crate::editor::FileBuf;
use crate::layout::FileRef;
use crate::theme::Tokens;
use crate::ui::{BASE, META};

const MD_OPTIONS: Options = Options::ENABLE_TABLES.union(Options::ENABLE_STRIKETHROUGH).union(Options::ENABLE_TASKLISTS);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PreviewMode {
    Live,
    #[default]
    Rich,
}

impl PreviewMode {
    pub fn key(self) -> &'static str {
        match self { PreviewMode::Live => "live", PreviewMode::Rich => "rich" }
    }
    pub fn label(self) -> &'static str {
        match self { PreviewMode::Live => "Live", PreviewMode::Rich => "Rich" }
    }
    pub fn from_key(key: &str) -> Option<Self> {
        match key { "live" => Some(PreviewMode::Live), "rich" => Some(PreviewMode::Rich), _ => None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Paragraph,
    Heading(u8),
    Unsupported(&'static str),
}

#[derive(Clone, Debug)]
pub struct TopBlock {
    pub range: Range<usize>,
    pub kind: BlockKind,
    pub source: String,
}

fn classify(tag: &Tag, source: &str, start: usize) -> BlockKind {
    match tag {
        Tag::Paragraph => BlockKind::Paragraph,
        Tag::Heading { level, .. } if source[start..].trim_start().starts_with('#') => {
            BlockKind::Heading(match level {
                pulldown_cmark::HeadingLevel::H1 => 1,
                pulldown_cmark::HeadingLevel::H2 => 2,
                pulldown_cmark::HeadingLevel::H3 => 3,
                pulldown_cmark::HeadingLevel::H4 => 4,
                pulldown_cmark::HeadingLevel::H5 => 5,
                pulldown_cmark::HeadingLevel::H6 => 6,
            })
        }
        Tag::Heading { .. } => BlockKind::Unsupported("setext heading"),
        Tag::CodeBlock(_) => BlockKind::Unsupported("code block"),
        Tag::BlockQuote(_) => BlockKind::Unsupported("block quote"),
        Tag::List(_) | Tag::Item => BlockKind::Unsupported("list"),
        Tag::Table(_) | Tag::TableHead | Tag::TableRow | Tag::TableCell => BlockKind::Unsupported("table"),
        Tag::HtmlBlock => BlockKind::Unsupported("HTML block"),
        Tag::FootnoteDefinition(_) => BlockKind::Unsupported("footnote"),
        Tag::MetadataBlock(_) => BlockKind::Unsupported("metadata"),
        Tag::DefinitionList | Tag::DefinitionListTitle | Tag::DefinitionListDefinition => BlockKind::Unsupported("definition list"),
        _ => BlockKind::Unsupported("block"),
    }
}

/// Top-level Markdown blocks with exact source byte ranges. Gaps holding non-whitespace source
/// (for example link reference definitions) become uneditable blocks so nothing is hidden.
pub fn top_blocks(source: &str) -> Vec<TopBlock> {
    let parser = Parser::new_ext(source, MD_OPTIONS).into_offset_iter();
    let mut depth = 0usize;
    let mut open: Option<(usize, BlockKind)> = None;
    let mut found: Vec<(Range<usize>, BlockKind)> = Vec::new();
    for (event, range) in parser {
        match event {
            Event::Start(tag) => {
                if depth == 0 {
                    open = Some((range.start, classify(&tag, source, range.start)));
                }
                depth += 1;
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    if let Some((start, kind)) = open.take() {
                        let mut end = range.end.max(start).min(source.len());
                        while end > start && matches!(source.as_bytes()[end - 1], b'\n' | b'\r') { end -= 1; }
                        if end > start { found.push((start..end, kind)); }
                    }
                }
            }
            Event::Rule | Event::Html(_) if depth == 0 => {
                let mut end = range.end.min(source.len());
                while end > range.start && matches!(source.as_bytes()[end - 1], b'\n' | b'\r') { end -= 1; }
                if end > range.start {
                    found.push((range.start..end, BlockKind::Unsupported(if matches!(source.get(range.clone()), Some(s) if s.trim_start().starts_with('<')) { "HTML block" } else { "rule" })));
                }
            }
            _ => {}
        }
    }
    found.sort_by_key(|(r, _)| r.start);
    let mut out: Vec<TopBlock> = Vec::new();
    let mut at = 0usize;
    for (range, kind) in found {
        if range.start < at { continue; }
        if range.start > at && !source[at..range.start].trim().is_empty() {
            let start = source[at..range.start].find(|c: char| !c.is_whitespace()).map_or(at, |i| at + i);
            let raw = source[start..range.start].trim_end();
            if !raw.is_empty() {
                out.push(TopBlock {
                    range: start..start + raw.len(),
                    kind: BlockKind::Unsupported("link definition / raw block"),
                    source: raw.to_owned(),
                });
            }
        }
        let mut start = range.start;
        while start > at && matches!(source.as_bytes()[start - 1], b' ' | b'\t') { start -= 1; }
        let end = range.end.min(source.len());
        if end > start {
            out.push(TopBlock { range: start..end, kind, source: source[start..end].to_owned() });
        }
        at = end;
    }
    if source.trim().is_empty() {
        out.push(TopBlock { range: 0..source.len(), kind: BlockKind::Paragraph, source: source.to_owned() });
    }
    if at < source.len() && !source[at..].trim().is_empty() {
        let start = source[at..].find(|c: char| !c.is_whitespace()).map_or(at, |i| at + i);
        let raw = source[start..].trim_end();
        if !raw.is_empty() {
            out.push(TopBlock {
                range: start..start + raw.len(),
                kind: BlockKind::Unsupported("link definition / raw block"),
                source: raw.to_owned(),
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------------------- projection

#[derive(Clone, Debug)]
struct Frag {
    vis: Range<usize>,
    src: Range<usize>,
}

#[derive(Clone, Debug)]
struct StyleSpan {
    vis: Range<usize>,
    wrapper: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct Projection {
    pub source: String,
    pub visible: String,
    pub kind: BlockKind,
    frags: Vec<Frag>,
    marks: Vec<MarkRange>,
    styles: Vec<StyleSpan>,
}

impl Projection {
    fn to_edit(&self) -> TextEdit {
        // The input already has the prose heading font. Rune's Heading block would
        // apply a second size and weight multiplier. Projection keeps the Markdown level.
        TextEdit::from_parts(self.visible.clone(), self.marks.clone(), vec![Block::Paragraph]).rich()
    }
}

fn decode_text(src: &str, range: Range<usize>, text: &str) -> Option<Vec<Frag>> {
    let raw = src.get(range.clone())?;
    if raw == text {
        return Some(vec![Frag { vis: 0..text.len(), src: range }]);
    }
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    let mut decoded = String::new();
    let mut frags = Vec::new();
    while i < bytes.len() {
        let start = i;
        let ch = if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_punctuation() {
            i += 1;
            bytes[i] as char
        } else {
            let rest = &raw[i..];
            let c = rest.chars().next()?;
            i += c.len_utf8();
            c
        };
        if bytes[start] == b'\\' && i == start + 1 { i = start + 2; }
        let v_start = decoded.len();
        decoded.push(ch);
        frags.push(Frag {
            vis: v_start..decoded.len(),
            src: range.start + start..range.start + i,
        });
    }
    if decoded != text { return None; }
    Some(frags)
}

/// Build the hidden-markup projection of a supported block (paragraph or ATX heading).
/// Unsupported inline or block constructs return `None` so the editor never rewrites them.
pub fn build_projection(block: &str, kind: &BlockKind) -> Option<Projection> {
    let supported = matches!(kind, BlockKind::Paragraph | BlockKind::Heading(_));
    if !supported { return None; }
    let heading_level = match kind { BlockKind::Heading(l) => Some(*l), _ => None };
    if heading_level.is_some() && !block.trim_start().starts_with('#') { return None; }
    let parser = Parser::new_ext(block, MD_OPTIONS).into_offset_iter();
    let mut visible = String::new();
    let mut frags: Vec<Frag> = Vec::new();
    let mut marks: Vec<MarkRange> = Vec::new();
    let mut styles: Vec<StyleSpan> = Vec::new();
    let mut open: Vec<(Mark, usize, usize)> = Vec::new();
    let mut depth = 0usize;
    let mut top_seen = false;
    let mut content_start = usize::MAX;
    let mut content_end = 0usize;
    for (event, range) in parser {
        match event {
            Event::Start(tag) => {
                if depth > 0 {
                    content_start = content_start.min(range.start);
                    content_end = content_end.max(range.end);
                }
                match &tag {
                    Tag::Paragraph if depth == 0 => {
                        if top_seen { return None; }
                        top_seen = true;
                    }
                    Tag::Heading { level, .. } if depth == 0 => {
                        if top_seen { return None; }
                        top_seen = true;
                        let l = match level {
                            pulldown_cmark::HeadingLevel::H1 => 1,
                            pulldown_cmark::HeadingLevel::H2 => 2,
                            pulldown_cmark::HeadingLevel::H3 => 3,
                            pulldown_cmark::HeadingLevel::H4 => 4,
                            pulldown_cmark::HeadingLevel::H5 => 5,
                            pulldown_cmark::HeadingLevel::H6 => 6,
                        };
                        if heading_level != Some(l) { return None; }
                    }
                    Tag::Strong if depth >= 1 => {
                        open.push((Mark::Bold, visible.len(), range.start));
                    }
                    Tag::Emphasis if depth >= 1 => {
                        open.push((Mark::Italic, visible.len(), range.start));
                    }
                    Tag::Strikethrough if depth >= 1 => {
                        open.push((Mark::Strike, visible.len(), range.start));
                    }
                    Tag::Link { dest_url, .. } if depth >= 1 => {
                        open.push((Mark::Link(dest_url.to_string()), visible.len(), range.start));
                    }
                    Tag::Image { .. } => return None,
                    _ => return None,
                }
                depth += 1;
            }
            Event::End(end) => {
                depth = depth.saturating_sub(1);
                if depth > 0 {
                    content_start = content_start.min(range.start);
                    content_end = content_end.max(range.end);
                }
                match end {
                    TagEnd::Paragraph | TagEnd::Heading(_) if depth == 0 => {}
                    TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough | TagEnd::Link if depth >= 1 => {
                        let want = match end {
                            TagEnd::Strong => 0,
                            TagEnd::Emphasis => 1,
                            TagEnd::Strikethrough => 2,
                            TagEnd::Link => 3,
                            _ => 0,
                        };
                        let Some(pos) = open.iter().rposition(|(m, _, _)| matches!((m, want), (Mark::Bold, 0) | (Mark::Italic, 1) | (Mark::Strike, 2) | (Mark::Link(_), 3))) else { return None; };
                        let (mark, v_start, s_start) = open.remove(pos);
                        let vis = v_start..visible.len();
                        if v_start < visible.len() {
                            marks.push(MarkRange::new(vis.clone(), mark.clone()));
                            styles.push(StyleSpan { vis, wrapper: s_start..range.end.min(block.len()) });
                        }
                    }
                    _ => return None,
                }
            }
            Event::Text(t) => {
                content_start = content_start.min(range.start);
                content_end = content_end.max(range.end);
                let decoded = decode_text(block, range.clone(), &t)?;
                let base = visible.len();
                for f in decoded {
                    frags.push(Frag { vis: base + f.vis.start..base + f.vis.end, src: f.src });
                }
                visible.push_str(&t);
            }
            Event::Code(t) => {
                content_start = content_start.min(range.start);
                content_end = content_end.max(range.end);
                let raw = block.get(range.clone())?;
                let ticks = raw.bytes().take_while(|b| *b == b'`').count();
                if ticks == 0 || raw.len() < ticks * 2 { return None; }
                let inner = range.start + ticks..range.end - ticks;
                let mut inner_str = &block[inner.clone()];
                let mut mapped = inner.clone();
                if inner_str.len() >= 2 && inner_str.starts_with(' ') && inner_str.ends_with(' ') && inner_str.trim_matches(' ').len() > 0 {
                    mapped = mapped.start + 1..mapped.end - 1;
                    inner_str = &inner_str[1..inner_str.len() - 1];
                }
                let _ = inner_str;
                let decoded = decode_text(block, mapped, &t)?;
                let base = visible.len();
                for f in decoded {
                    frags.push(Frag { vis: base + f.vis.start..base + f.vis.end, src: f.src });
                }
                let v = base..base + t.len();
                visible.push_str(&t);
                if v.start < v.end {
                    marks.push(MarkRange::new(v.clone(), Mark::Code));
                    styles.push(StyleSpan { vis: v, wrapper: range.clone() });
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                content_start = content_start.min(range.start);
                content_end = content_end.max(range.end);
                let v = visible.len();
                frags.push(Frag { vis: v..v + 1, src: range.clone() });
                visible.push('\n');
            }
            Event::Rule | Event::Html(_) | Event::InlineHtml(_) | Event::FootnoteReference(_)
            | Event::TaskListMarker(_) | Event::InlineMath(_) | Event::DisplayMath(_) => return None,
        }
    }
    if !top_seen { return None; }
    // Markdown trims leading indentation and trailing spaces from paragraph/heading content.
    // Keep them literal in the projection so Rich edits, caret offsets and source round-trips
    // preserve the whitespace exactly as written instead of rejecting or dropping it.
    if content_start != usize::MAX && content_end <= block.len() {
        let prefix = &block[..content_start];
        let suffix = &block[content_end..];
        let prefix = if prefix.bytes().all(|b| b == b' ' || b == b'\t') { prefix } else { "" };
        let suffix = if suffix.bytes().all(|b| b == b' ' || b == b'\t') { suffix } else { "" };
        if !prefix.is_empty() || !suffix.is_empty() {
            let shift = prefix.len();
            let old_len = visible.len();
            for f in &mut frags {
                f.vis.start += shift;
                f.vis.end += shift;
            }
            for m in &mut marks {
                m.start += shift;
                m.end += shift;
            }
            for s in &mut styles {
                s.vis.start += shift;
                s.vis.end += shift;
            }
            let mut all_frags: Vec<Frag> = Vec::with_capacity(frags.len() + prefix.len() + suffix.len());
            for (i, _) in prefix.char_indices() {
                all_frags.push(Frag { vis: i..i + 1, src: i..i + 1 });
            }
            all_frags.extend(frags);
            for (i, _) in suffix.char_indices() {
                all_frags.push(Frag {
                    vis: shift + old_len + i..shift + old_len + i + 1,
                    src: content_end + i..content_end + i + 1,
                });
            }
            frags = all_frags;
            visible = format!("{prefix}{visible}{suffix}");
        }
    }
    Some(Projection { source: block.to_owned(), visible, kind: kind.clone(), frags, marks, styles })
}

fn map_visible_start(p: &Projection, pos: usize) -> Result<usize, ()> {
    if let Some(f) = p.frags.iter().find(|f| f.vis.start <= pos && pos < f.vis.end) {
        return Ok(f.src.start + (pos - f.vis.start));
    }
    if let Some(f) = p.frags.iter().find(|f| f.vis.start == pos) {
        return Ok(f.src.start);
    }
    if pos == p.visible.len() {
        if let Some(f) = p.frags.last() { return Ok(f.src.end); }
        return Ok(p.source.len());
    }
    Err(())
}

fn map_fragment_range(p: &Projection, vis: &Range<usize>) -> Result<Range<usize>, ()> {
    if vis.start > vis.end || vis.end > p.visible.len() { return Err(()); }
    if vis.start == vis.end {
        let at = map_visible_start(p, vis.start)?;
        return Ok(at..at);
    }
    let mut src_start = usize::MAX;
    let mut src_end = 0usize;
    let mut any = false;
    for f in &p.frags {
        if f.vis.end <= vis.start || f.vis.start >= vis.end { continue; }
        any = true;
        let a = if vis.start <= f.vis.start { f.src.start } else { f.src.start + (vis.start - f.vis.start) };
        let b = if vis.end >= f.vis.end { f.src.end } else { f.src.start + (vis.end - f.vis.start) };
        src_start = src_start.min(a);
        src_end = src_end.max(b);
    }
    if !any {
        if vis.start == p.visible.len() {
            let at = map_visible_start(p, vis.start)?;
            return Ok(at..at);
        }
        return Err(());
    }
    Ok(src_start..src_end)
}

fn char_boundary_floor(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) { i -= 1; }
    i
}

fn diff_visible(old: &str, new: &str) -> (Range<usize>, Range<usize>) {
    let mut pre = 0usize;
    let max_pre = old.len().min(new.len());
    while pre < max_pre && old.as_bytes()[pre] == new.as_bytes()[pre] { pre += 1; }
    pre = char_boundary_floor(old, pre);
    let mut suf = 0usize;
    let max_suf = (old.len() - pre).min(new.len() - pre);
    while suf < max_suf && old.as_bytes()[old.len() - 1 - suf] == new.as_bytes()[new.len() - 1 - suf] { suf += 1; }
    while suf > 0 && (!old.is_char_boundary(old.len() - suf) || !new.is_char_boundary(new.len() - suf)) { suf -= 1; }
    let old_end = old.len() - suf;
    let new_end = new.len() - suf;
    (pre..old_end, pre..new_end)
}

fn escape_markdown(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut line_start = true;
    let mut expected_list_punct = false;
    for ch in chars {
        if expected_list_punct {
            if matches!(ch, '.' | ')') { out.push('\\'); }
            expected_list_punct = false;
        }
        let escape = match ch {
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '&' | '~' | '|' => true,
            '#' | '-' | '+' | '=' if line_start => true,
            _ => false,
        };
        if escape { out.push('\\'); }
        out.push(ch);
        if line_start && ch.is_ascii_digit() { expected_list_punct = true; }
        else if !ch.is_ascii_digit() { expected_list_punct = false; }
        line_start = ch == '\n';
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MarkKey {
    Link(String),
    Bold,
    Italic,
    Strike,
    Code,
}

impl MarkKey {
    fn rank(&self) -> u8 {
        match self { MarkKey::Link(_) => 0, MarkKey::Bold => 1, MarkKey::Italic => 2, MarkKey::Strike => 3, MarkKey::Code => 4 }
    }
}

fn mark_key(m: &Mark) -> Result<MarkKey, ()> {
    match m {
        Mark::Bold => Ok(MarkKey::Bold),
        Mark::Italic => Ok(MarkKey::Italic),
        Mark::Strike => Ok(MarkKey::Strike),
        Mark::Code => Ok(MarkKey::Code),
        Mark::Link(url) => Ok(MarkKey::Link(url.clone())),
        Mark::Underline | Mark::Pill(_) | Mark::Color(_) => Err(()),
        _ => Err(()),
    }
}

fn code_fence(text: &str) -> String {
    let mut run = 0usize;
    let mut max = 0usize;
    for ch in text.chars() {
        if ch == '`' { run += 1; max = max.max(run); } else { run = 0; }
    }
    "`".repeat(max + 1)
}

fn opens_for(key: &MarkKey, text: &str) -> (String, String) {
    match key {
        MarkKey::Bold => ("**".into(), "**".into()),
        MarkKey::Italic => ("*".into(), "*".into()),
        MarkKey::Strike => ("~~".into(), "~~".into()),
        MarkKey::Code => {
            let fence = code_fence(text);
            let pad = if text.starts_with('`') || text.ends_with('`') || (text.starts_with(' ') && text.ends_with(' ') && !text.trim().is_empty()) { " " } else { "" };
            (format!("{fence}{pad}"), format!("{pad}{fence}"))
        }
        MarkKey::Link(url) => {
            let dest = if url.contains([' ', ')', '(']) { format!("<{url}>") } else { url.clone() };
            ("[".into(), format!("]({dest})"))
        }
    }
}

fn serialize_marked(text: &str, marks: &[MarkRange]) -> Result<String, ()> {
    if text.is_empty() {
        return Ok(String::new());
    }
    let mut clipped: Vec<(usize, usize, MarkKey)> = Vec::new();
    for m in marks {
        let a = m.start.max(0);
        let b = m.end.min(text.len());
        if a >= b { continue; }
        let key = mark_key(&m.mark)?;
        // Rich typing at the edge of a mark inherits it into the typed space, but Markdown
        // delimiters cannot wrap leading/trailing whitespace. Keep the space literal and outside
        // the mark; the reparsed projection restores the exact mark ranges afterwards.
        let slice = text.get(a..b).ok_or(())?;
        let trimmed = slice.trim();
        if trimmed.is_empty() { continue; }
        let lead = slice.len() - slice.trim_start().len();
        let a = a + lead;
        let b = a + trimmed.len();
        clipped.push((a, b, key));
    }
    let mut bounds = vec![0usize, text.len()];
    for (a, b, _) in &clipped { bounds.push(*a); bounds.push(*b); }
    bounds.sort_unstable();
    bounds.dedup();
    let mut out = String::new();
    let mut stack: Vec<(MarkKey, String)> = Vec::new();
    for pair in bounds.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if a >= b { continue; }
        let piece = text.get(a..b).ok_or(())?;
        let mut desired: Vec<MarkKey> = Vec::new();
        for (ma, mb, key) in &clipped {
            if *ma <= a && b <= *mb && !desired.contains(key) { desired.push(key.clone()); }
        }
        desired.sort_by_key(|k| k.rank());
        while let Some((key, close)) = stack.last() {
            if desired.contains(key) { break; }
            out.push_str(close);
            stack.pop();
        }
        for key in &desired {
            if stack.iter().any(|(k, _)| k == key) { continue; }
            let (open, close) = opens_for(key, if matches!(key, MarkKey::Code) { piece } else { "" });
            out.push_str(&open);
            stack.push((key.clone(), close));
        }
        let in_code = desired.iter().any(|k| matches!(k, MarkKey::Code));
        if in_code {
            out.push_str(piece);
        } else {
            out.push_str(&escape_markdown(piece));
        }
    }
    while let Some((_, close)) = stack.pop() {
        out.push_str(&close);
    }
    Ok(out)
}

/// Serialize an edit to a rich block, splicing only the affected source range. Untouched
/// formatting and blocks stay byte-for-byte; unsupported marks/structures return `Err`.
pub fn serialize_rich(p: &Projection, new_visible: &str, new_marks: &[MarkRange]) -> Result<String, ()> {
    let (old_changed, new_changed) = diff_visible(&p.visible, new_visible);
    let delta = new_changed.len() as isize - old_changed.len() as isize;
    // Expand the affected visible range to every old style span it touches, so whole Markdown
    // wrappers are rewritten and never left unclosed.
    let mut aff_start = old_changed.start;
    let mut aff_end = old_changed.end;
    loop {
        let mut changed = false;
        for s in &p.styles {
            let intersects = if old_changed.start == old_changed.end {
                s.vis.start < old_changed.start && old_changed.start < s.vis.end
                    || (s.vis.start == old_changed.start || s.vis.end == old_changed.start)
            } else {
                s.vis.start < aff_end && aff_start < s.vis.end
            };
            let touches_aff = s.vis.start < aff_end && aff_start < s.vis.end
                || (aff_start == aff_end && s.vis.start <= aff_start && aff_start <= s.vis.end);
            if intersects || touches_aff {
                let ns = aff_start.min(s.vis.start);
                let ne = aff_end.max(s.vis.end);
                if ns != aff_start || ne != aff_end { aff_start = ns; aff_end = ne; changed = true; }
            }
        }
        if !changed { break; }
    }
    if aff_start > aff_end || aff_end > p.visible.len() { return Err(()); }
    let new_aff_start = aff_start;
    let new_aff_end = (aff_end as isize + delta).max(new_aff_start as isize) as usize;
    if new_aff_end > new_visible.len() { return Err(()); }
    if !new_visible.is_char_boundary(new_aff_start) || !new_visible.is_char_boundary(new_aff_end) { return Err(()); }
    if !p.visible.is_char_boundary(aff_start) || !p.visible.is_char_boundary(aff_end) { return Err(()); }

    if new_visible == p.visible {
        if new_marks == p.marks.as_slice() { return Ok(p.source.clone()); }
        let candidate = serialize_marked(new_visible, new_marks)?;
        let check = build_projection(&candidate, &p.kind).ok_or(())?;
        if check.visible != new_visible { return Err(()); }
        return Ok(candidate);
    }

    // Source range covering the affected fragments and every touched style wrapper.
    let frag_range = if aff_start == aff_end {
        let at = map_visible_start(p, aff_start)?;
        at..at
    } else {
        map_fragment_range(p, &(aff_start..aff_end))?
    };
    let mut src_start = frag_range.start;
    let mut src_end = frag_range.end;
    for s in &p.styles {
        if s.vis.start < aff_end && aff_start < s.vis.end
            || (aff_start == aff_end && s.vis.start < aff_start && aff_start < s.vis.end)
            || (aff_start == aff_end && s.vis.start == aff_start && aff_end == s.vis.start && new_aff_end > new_aff_start && s.vis.start == aff_end && false)
        {
            src_start = src_start.min(s.wrapper.start);
            src_end = src_end.max(s.wrapper.end);
        }
    }
    if src_start > src_end || src_end > p.source.len() { return Err(()); }
    if !p.source.is_char_boundary(src_start) || !p.source.is_char_boundary(src_end) { return Err(()); }
    let region = new_visible.get(new_aff_start..new_aff_end).ok_or(())?;
    let local_marks: Vec<MarkRange> = new_marks.iter().filter_map(|m| {
        let a = m.start.max(new_aff_start);
        let b = m.end.min(new_aff_end);
        if a >= b { None } else { Some(MarkRange::new(a - new_aff_start..b - new_aff_start, m.mark.clone())) }
    }).collect();
    let region_md = if new_visible.is_empty() {
        String::new()
    } else {
        serialize_marked(region, &local_marks)?
    };
    let mut candidate = String::with_capacity(p.source.len() + region_md.len());
    candidate.push_str(&p.source[..src_start]);
    candidate.push_str(&region_md);
    candidate.push_str(&p.source[src_end..]);

    let check = build_projection(&candidate, &p.kind).ok_or(())?;
    if check.visible != new_visible { return Err(()); }
    Ok(candidate)
}

// --------------------------------------------------------------------------------------------- state

#[derive(Clone, Debug)]
pub struct LiveEdit {
    pub index: usize,
    pub range: Range<usize>,
    pub baseline: String,
    pub edit: TextEdit,
}

#[derive(Clone, Debug)]
pub struct RichBlock {
    pub index: usize,
    pub range: Range<usize>,
    pub source: String,
    pub proj: Projection,
    pub edit: TextEdit,
}

pub struct State {
    pub pref: PreviewMode,
    pub settings_open: bool,
    pub modes: HashMap<String, PreviewMode>,
    pub live: HashMap<String, LiveEdit>,
    pub rich: HashMap<String, Vec<RichBlock>>,
    rich_sources: HashMap<String, String>,
    /// Measured content width of each Markdown file's preview column, for Live block wrapping.
    live_widths: HashMap<String, f32>,
}

impl Default for State {
    fn default() -> Self {
        State { pref: load_pref().unwrap_or_default(), settings_open: false, modes: HashMap::new(), live: HashMap::new(), rich: HashMap::new(), rich_sources: HashMap::new(), live_widths: HashMap::new() }
    }
}

impl State {
    pub fn pref_path() -> Option<std::path::PathBuf> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            std::env::var_os("NEXUS10_HOME").map(std::path::PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".nexus")))
                .map(|h| h.join("rune-markdown-mode.json"))
        }
        #[cfg(target_arch = "wasm32")]
        { None }
    }
    pub fn pref_json(pref: PreviewMode) -> String {
        json!({"mode": pref.key()}).to_string()
    }
    pub fn parse_pref(raw: &str) -> Option<PreviewMode> {
        serde_json::from_str::<Value>(raw).ok().and_then(|v| v.get("mode").and_then(Value::as_str).and_then(PreviewMode::from_key))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn load_pref() -> Option<PreviewMode> {
    State::pref_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| State::parse_pref(&s))
}

#[cfg(target_arch = "wasm32")]
fn load_pref() -> Option<PreviewMode> {
    web_storage_get("nexus.rune.markdown").and_then(|s| State::parse_pref(&s))
}

#[cfg(not(target_arch = "wasm32"))]
fn save_pref(pref: PreviewMode) -> Result<(), String> {
    let path = State::pref_path().ok_or("NEXUS10_HOME and HOME are not set")?;
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    std::fs::write(path, State::pref_json(pref)).map_err(|e| e.to_string())
}

#[cfg(target_arch = "wasm32")]
fn save_pref(pref: PreviewMode) -> Result<(), String> {
    web_storage_set("nexus.rune.markdown", &State::pref_json(pref)).ok_or_else(|| "Browser storage is unavailable".to_owned())
}

#[cfg(target_arch = "wasm32")]
fn web_storage_get(key: &str) -> Option<String> {
    use wasm_bindgen::JsCast;
    let storage = js_sys::Reflect::get(&wasm_bindgen::JsValue::from(web_sys::window()?), &wasm_bindgen::JsValue::from_str("localStorage")).ok()?;
    let f: js_sys::Function = js_sys::Reflect::get(&storage, &wasm_bindgen::JsValue::from_str("getItem")).ok()?.dyn_into().ok()?;
    f.call1(&storage, &wasm_bindgen::JsValue::from_str(key)).ok()?.as_string()
}

#[cfg(target_arch = "wasm32")]
fn web_storage_set(key: &str, value: &str) -> Option<()> {
    use wasm_bindgen::JsCast;
    let storage = js_sys::Reflect::get(&wasm_bindgen::JsValue::from(web_sys::window()?), &wasm_bindgen::JsValue::from_str("localStorage")).ok()?;
    let f: js_sys::Function = js_sys::Reflect::get(&storage, &wasm_bindgen::JsValue::from_str("setItem")).ok()?.dyn_into().ok()?;
    f.call2(&storage, &wasm_bindgen::JsValue::from_str(key), &wasm_bindgen::JsValue::from_str(value)).ok()?;
    Some(())
}

// ------------------------------------------------------------------------------------------ actions

pub fn mode_for(s: &AppState, id: &str) -> PreviewMode {
    s.editor.markdown.modes.get(id).copied().unwrap_or(s.editor.markdown.pref)
}

pub fn is_source(s: &AppState, id: &str) -> bool {
    s.toggled.contains(&format!("source:{id}"))
}

/// Select Source (`None`) or Live/Rich for one file.
pub fn choose_mode(s: &mut AppState, id: &str, mode: Option<PreviewMode>) {
    let key = format!("source:{id}");
    s.editor.goto = None;
    s.toggled.remove(&format!("diff:{id}"));
    s.editor.markdown.live.remove(id);
    s.editor.markdown.rich.remove(id);
    s.editor.markdown.rich_sources.remove(id);
    if let Some(m) = mode {
        s.toggled.remove(&key);
        s.editor.markdown.modes.insert(id.to_owned(), m);
        if m == PreviewMode::Rich { ensure_rich(s, id); }
    } else {
        s.toggled.insert(key);
    }
    s.editor.find = None;
}

fn save_default(s: &mut AppState, mode: PreviewMode) {
    s.editor.markdown.pref = mode;
    match save_pref(mode) {
        Ok(()) => {}
        Err(e) => s.notice = Some(format!("Could not save Markdown view preference: {e}")),
    }
}

/// Change the persistent Rune-local default Markdown view, applying it to the active file too.
pub fn set_default_mode(s: &mut AppState, id: &str, mode: PreviewMode) {
    save_default(s, mode);
    if !is_source(s, id) {
        s.editor.markdown.modes.remove(id);
        if mode == PreviewMode::Live {
            s.editor.markdown.rich.remove(id);
            s.editor.markdown.rich_sources.remove(id);
        } else {
            s.editor.markdown.live.remove(id);
            s.editor.markdown.rich.remove(id);
            s.editor.markdown.rich_sources.remove(id);
            ensure_rich(s, id);
        }
    }
}

/// Change the default view from Settings › Editor; also applies to an active Markdown file.
pub fn set_pref(s: &mut AppState, mode: PreviewMode) {
    let active = crate::editor::active_file(s).filter(|f| super::is_markdown(&f.path)).map(|f| f.id());
    match active {
        Some(id) => set_default_mode(s, &id, mode),
        None => save_default(s, mode),
    }
}

/// Follow a renamed or moved file, keeping its Markdown view.
pub fn remap(s: &mut AppState, old: &str, new: &str) {
    if old == new { return; }
    if let Some(v) = s.editor.markdown.modes.remove(old) { s.editor.markdown.modes.insert(new.to_owned(), v); }
    if let Some(v) = s.editor.markdown.live.remove(old) { s.editor.markdown.live.insert(new.to_owned(), v); }
    if let Some(v) = s.editor.markdown.rich.remove(old) { s.editor.markdown.rich.insert(new.to_owned(), v); }
    if let Some(v) = s.editor.markdown.rich_sources.remove(old) { s.editor.markdown.rich_sources.insert(new.to_owned(), v); }
    if let Some(v) = s.editor.markdown.live_widths.remove(old) { s.editor.markdown.live_widths.insert(new.to_owned(), v); }
}

/// Drop every per-file Markdown editing view (file closed or reloaded).
pub fn forget(s: &mut AppState, id: &str) {
    s.editor.markdown.modes.remove(id);
    s.editor.markdown.live.remove(id);
    s.editor.markdown.rich.remove(id);
    s.editor.markdown.rich_sources.remove(id);
}

/// Drop Markdown editing state for files that are no longer open.
pub fn retain_open(s: &mut AppState, open: &std::collections::HashSet<String>) {
    s.editor.markdown.modes.retain(|id, _| open.contains(id));
    s.editor.markdown.live.retain(|id, _| open.contains(id));
    s.editor.markdown.rich.retain(|id, _| open.contains(id));
    s.editor.markdown.rich_sources.retain(|id, _| open.contains(id));
}

fn ensure_rich(s: &mut AppState, id: &str) -> bool {
    let Some(buf) = s.editor.bufs.get(id) else { return false };
    let full = buf.edit.text.clone();
    if s.editor.markdown.rich_sources.get(id).is_some_and(|old| old == &full) { return false; }
    let blocks = top_blocks(&full);
    let mut rich = Vec::new();
    for (index, b) in blocks.iter().enumerate() {
        let Some(proj) = build_projection(&b.source, &b.kind) else { continue };
        let edit = proj.to_edit();
        rich.push(RichBlock { index, range: b.range.clone(), source: b.source.clone(), proj, edit });
    }
    s.editor.markdown.rich.insert(id.to_owned(), rich);
    s.editor.markdown.rich_sources.insert(id.to_owned(), full);
    true
}

fn enter_live(s: &mut AppState, id: &str, index: usize, tx: &mut Tx, focus_key: &str) {
    let Some(buf) = s.editor.bufs.get(id) else { return };
    let blocks = top_blocks(&buf.edit.text);
    let Some(b) = blocks.get(index) else { return };
    let edit = TextEdit::new(b.source.clone());
    s.editor.markdown.live.insert(id.to_owned(), LiveEdit { index, range: b.range.clone(), baseline: b.source.clone(), edit });
    s.editor.markdown.rich.remove(id);
    s.editor.markdown.rich_sources.remove(id);
    tx.focus(focus_key, true);
}

/// Splice an edited block back into the full document, returning the new full text and range.
pub fn splice_block(full: &str, range: &Range<usize>, block: &str) -> Option<(String, Range<usize>)> {
    if range.start > range.end || range.end > full.len() || !full.is_char_boundary(range.start) || !full.is_char_boundary(range.end) { return None; }
    let mut out = String::with_capacity(full.len() - (range.end - range.start) + block.len());
    out.push_str(&full[..range.start]);
    out.push_str(block);
    out.push_str(&full[range.end..]);
    let end = range.start + block.len();
    Some((out, range.start..end))
}

fn sync_live(s: &mut AppState, id: &str) {
    let Some(buf) = s.editor.bufs.get(id) else { return };
    let full = buf.edit.text.clone();
    let Some(live) = s.editor.markdown.live.get(id) else { return };
    let block_text = live.edit.text.clone();
    if full.get(live.range.clone()) != Some(live.baseline.as_str()) {
        // The source moved on externally (undo, reload, disk update): never splice at a stale range.
        s.notice = Some("This Markdown block changed elsewhere; click it again to edit".into());
        return;
    }
    if block_text == live.baseline { return; }
    let Some((new_full, new_range)) = splice_block(&full, &live.range, &block_text) else { return };
    if new_full == full { return; }
    if let Some(buf) = s.editor.bufs.get_mut(id) { buf.edit.amend_text(new_full); }
    if let Some(live) = s.editor.markdown.live.get_mut(id) { live.range = new_range; live.baseline = block_text; }
}

fn sync_rich(s: &mut AppState, id: &str, rich_index: usize) {
    let Some(buf) = s.editor.bufs.get(id) else { return };
    let full = buf.edit.text.clone();
    let Some(blocks) = s.editor.markdown.rich.get_mut(id) else { return };
    let Some(rb) = blocks.get_mut(rich_index) else { return };
    if rb.range.end > full.len() || full.get(rb.range.clone()) != Some(rb.source.as_str()) {
        // The authoritative text moved on outside Rich mode; rebuild on the next frame.
        s.editor.markdown.rich_sources.remove(id);
        return;
    }
    let is_heading = matches!(rb.proj.kind, BlockKind::Heading(_));
    let mut new_visible = rb.edit.text.clone();
    if is_heading && new_visible.contains('\n') {
        new_visible = new_visible.replace(['\r', '\n'], " ");
        rb.edit.amend_text(new_visible.clone());
    } else if !is_heading {
        let collapsed = collapse_paragraph_newlines(&new_visible);
        if collapsed != new_visible {
            new_visible = collapsed;
            rb.edit.amend_text(new_visible.clone());
        }
    }
    let marks = rb.edit.marks().to_vec();
    let same_marks = marks == rb.proj.marks;
    if new_visible == rb.proj.visible && same_marks { return; }
    let candidate = match serialize_rich(&rb.proj, &new_visible, &marks) {
        Ok(c) => c,
        Err(()) => {
            rb.edit.amend_text(rb.proj.visible.clone());
            s.notice = Some("Rich edit guarded: this change would alter Markdown structure — use Source or Live".into());
            return;
        }
    };
    let full_prefix = full[..rb.range.start].to_owned();
    let full_suffix = full[rb.range.end..].to_owned();
    let new_full = format!("{full_prefix}{candidate}{full_suffix}");
    let new_range = rb.range.start..rb.range.start + candidate.len();
    if let Some(buf) = s.editor.bufs.get_mut(id) { buf.edit.amend_text(new_full.clone()); }
    // Rebuild mappings for every block from the new source while keeping each rich editor's text
    // and history; only the edited block's markup changed.
    let new_blocks = top_blocks(&new_full);
    let Some(blocks) = s.editor.markdown.rich.get_mut(id) else { return };
    let target_index = blocks.get(rich_index).map(|rb| rb.index);
    for rb in blocks.iter_mut() {
        let Some(b) = new_blocks.get(rb.index) else { continue };
        if !matches!(b.kind, BlockKind::Paragraph | BlockKind::Heading(_)) { continue; }
        rb.range = b.range.clone();
        if Some(rb.index) == target_index {
            rb.source = b.source.clone();
            if let Some(proj) = build_projection(&rb.source, &b.kind) {
                if proj.visible == rb.edit.text {
                    rb.edit.set_marks(proj.marks.clone());
                    rb.edit.set_blocks(vec![Block::Paragraph]);
                }
                rb.proj = proj;
            }
        }
    }
    let _ = new_range;
    s.editor.markdown.rich_sources.insert(id.to_owned(), new_full);
}

fn collapse_paragraph_newlines(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_nl = false;
    for ch in s.chars() {
        if ch == '\r' { continue; }
        if ch == '\n' {
            if prev_nl { continue; }
            prev_nl = true;
        } else {
            prev_nl = false;
        }
        out.push(ch);
    }
    out
}

fn visible_editor_style(kind: &BlockKind, dark: bool) -> TextStyle {
    let prose = crate::theme::prose(dark);
    match kind {
        BlockKind::Paragraph | BlockKind::Unsupported(_) => prose.body_text_style(),
        BlockKind::Heading(level) => crate::theme::prose_heading(*level),
    }
}

const LIVE_PAD: f32 = 4.0;
const LIVE_CUE_GAP: f32 = 6.0;
const LIVE_INSET: f32 = 32.0;

fn digit_count(n: usize) -> usize {
    if n < 10 { 1 } else { (n.ilog10() as usize) + 1 }
}

fn live_gutter_width(digits: usize) -> f32 {
    ((digits as f32) * 6.8 + 2.0).ceil()
}

/// One-based source line of `byte` in the current buffer text.
pub fn source_line_at(full: &str, byte: usize) -> usize {
    let at = byte.min(full.len());
    1 + full.as_bytes()[..at].iter().filter(|&&b| b == b'\n').count()
}

/// One-based source line where a Live block begins in the current buffer.
pub fn live_first_line(full: &str, range: &Range<usize>) -> usize {
    source_line_at(full, range.start)
}

/// The live editor's typography: prose at reading size for paragraphs, headings and lists, and
/// monospace for code fences and tables.
pub fn live_editor_style(kind: &BlockKind, dark: bool) -> TextStyle {
    match kind {
        BlockKind::Paragraph => crate::theme::prose(dark).body_text_style(),
        BlockKind::Heading(level) => crate::theme::prose_heading(*level),
        BlockKind::Unsupported("code block" | "table") => TextStyle::new(14.0, 400.0).lh(22.0).mono(),
        BlockKind::Unsupported(_) => crate::theme::prose(dark).body_text_style(),
    }
}

/// Measured layout of a Live block's text at `width` points in `style`.
pub fn live_snapshot(text: &str, style: TextStyle, first_line: usize, width: f32) -> CodeLayoutSnapshot {
    CodeLayoutSnapshot::build(text, &[], CodeLayoutOptions {
        style,
        first_line,
        pad_y: 0.0,
        wrap_width: Some(width.max(1.0)),
        wrap_anywhere: true,
        line_starts: None,
    })
}

/// Line-number gutter text: each physical line once, wrapped continuation rows blank.
fn live_gutter_text(snap: &CodeLayoutSnapshot, first_line: usize) -> String {
    let lines = snap.visible_lines();
    if lines.is_empty() { return first_line.to_string(); }
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 { out.push('\n'); }
        out.push_str(&line.line_number.to_string());
        for _ in 1..line.visual_row_count { out.push('\n'); }
    }
    out
}

/// Colour only Markdown syntax delimiters muted; ordinary prose keeps its normal ink.
fn markdown_syntax_spans(source: &str, muted: rune::Color) -> Vec<rune::Span> {
    let mut spans = Vec::new();
    let bytes = source.as_bytes();
    let mut line_start = 0usize;
    while line_start <= source.len() {
        let line_end = source[line_start..].find('\n').map_or(source.len(), |i| line_start + i);
        let line = &source[line_start..line_end];
        let trimmed = line.trim_start();
        let lead = line.len() - trimmed.len();
        // Heading / blockquote / list markers at line start.
        let marker_len = if trimmed.starts_with('#') {
            trimmed.bytes().take_while(|&b| b == b'#').count()
        } else if trimmed.starts_with('>') {
            1
        } else if trimmed.starts_with('-') || trimmed.starts_with('+') || trimmed.starts_with('*') {
            usize::from(lead + 1 < line.len() && line.as_bytes()[lead + 1] == b' ')
        } else {
            trimmed.bytes().take_while(|b| b.is_ascii_digit()).count()
                * usize::from(
                    !trimmed.is_empty()
                        && trimmed.bytes().take_while(|b| b.is_ascii_digit()).count() > 0
                        && trimmed.bytes().nth(trimmed.bytes().take_while(|b| b.is_ascii_digit()).count()).is_some_and(|b| b == b'.' || b == b')'),
                )
        };
        if marker_len > 0 {
            let start = line_start + lead;
            spans.push(rune::Span::new(start, (start + marker_len).min(line_end)).color(muted));
        }
        // Inline delimiters and table pipes.
        let mut i = line_start;
        while i < line_end {
            let b = bytes[i];
            if matches!(b, b'*' | b'_' | b'`' | b'~' | b'|') {
                let run = bytes[i..line_end].iter().take_while(|&&c| c == b).count();
                spans.push(rune::Span::new(i, i + run).color(muted));
                i += run;
            } else {
                i += 1;
            }
        }
        if line_end == source.len() { break; }
        line_start = line_end + 1;
    }
    spans
}

// -------------------------------------------------------------------------------------------- view

fn md_button(label: &'static str, key: &'static str, active: bool, t: &Tokens) -> El {
    el().key(key).h(24.0).px(8.0).radius(3.0).center().role("button").label(label)
        .fill(if active { t.row_selected } else { rune::Color::TRANSPARENT })
        .hover_fill(t.hover).child(text(label).font(META).color(if active { t.accent } else { t.secondary }))
}

pub fn header_controls(s: &AppState, id: &str, t: &Tokens) -> (El, El) {
    let source = is_source(s, id);
    let mode = mode_for(s, id);
    let sid = id.to_owned();
    let lid = id.to_owned();
    let rid = id.to_owned();
    use crate::icons;
    let controls = row().gap(2.0).center_y()
        .child(super::tool(&icons::CODE, "Source", source, t).key("preview").help("Source — edit the Markdown file").on_press(move |s: &mut AppState| choose_mode(s, &sid, None)))
        .child(super::tool(&icons::EDIT, "Live", !source && mode == PreviewMode::Live, t).key("md-live").help("Live — edit one Markdown block at a time").on_press(move |s: &mut AppState| choose_mode(s, &lid, Some(PreviewMode::Live))))
        .child(super::tool(&icons::TYPE, "Rich", !source && mode == PreviewMode::Rich, t).key("md-rich").help("Rich — edit formatted text").on_press(move |s: &mut AppState| choose_mode(s, &rid, Some(PreviewMode::Rich))))
        .child(el().px(5.0).child(el().w(1.0).h(16.0).fill(t.border)))
        .child(super::tool(&icons::SETTINGS, "Editor settings", s.editor.markdown.settings_open, t).key("md-settings")
            .on_press(|s: &mut AppState| { s.editor.markdown.settings_open = !s.editor.markdown.settings_open; }));
    let settings = if s.editor.markdown.settings_open {
        let pref = s.editor.markdown.pref;
        let idl = id.to_owned();
        let idr = id.to_owned();
        row().key("md-settings-row").w_full().px(12.0).py(6.0).gap(8.0).center_y().fill(t.sidebar)
            .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
            .child(text("Default Markdown view").font(META).color(t.muted))
            .child(md_button("Live", "md-default-live", pref == PreviewMode::Live, t)
                .on_press(move |s: &mut AppState| set_default_mode(s, &idl, PreviewMode::Live)))
            .child(md_button("Rich", "md-default-rich", pref == PreviewMode::Rich, t)
                .on_press(move |s: &mut AppState| set_default_mode(s, &idr, PreviewMode::Rich)))
            .child(el().grow(1.0))
            .child(text("Saved for this Rune client").font(META).color(t.muted))
    } else {
        el()
    };
    (controls, settings)
}

pub fn view(s: &AppState, file: &FileRef, buf: &FileBuf, k: &Kit, t: &Tokens, dark: bool) -> El {
    let path = file.path.clone();
    let id = file.id();
    let mode = mode_for(s, &id);
    let full_text = buf.edit.text.clone();
    let blocks = top_blocks(&full_text);
    let mut body = col().w_full().gap(6.0);

    match mode {
        PreviewMode::Live => {
            let active = s.editor.markdown.live.get(&id).filter(|live| {
                live.range.end <= full_text.len() && full_text.get(live.range.clone()) == Some(live.edit.text.as_str())
            }).map(|live| live.index);
            for (idx, b) in blocks.iter().enumerate() {
                if active == Some(idx) {
                    let live = &s.editor.markdown.live[&id];
                    let lid = id.clone();
                    let lid2 = id.clone();
                    let focus_key = format!("md-live:{path}:{idx}");
                    let first_line = source_line_at(&full_text, live.range.start);
                    let style = live_editor_style(&b.kind, dark);
                    let avail = s.editor.markdown.live_widths.get(&id).copied()
                        .filter(|w| w.is_finite() && *w > 0.0)
                        .unwrap_or(crate::ui::COLUMN - LIVE_PAD * 2.0);
                    let kind_digits = {
                        let lines = live.edit.text.matches('\n').count() + 1;
                        digit_count(first_line.saturating_add(lines - 1)).max(2)
                    };
                    let gutter_w = live_gutter_width(kind_digits);
                    // Put the quiet gutter in the page margin beside the 32 px preview inset plus our
                    // own 4 px block inset. Only very wide line numbers fall back inline.
                    let margin_ok = gutter_w + LIVE_CUE_GAP <= LIVE_INSET + LIVE_PAD;
                    let text_width = if margin_ok { avail } else { (avail - gutter_w - LIVE_CUE_GAP).max(80.0) };
                    let snap = live_snapshot(&live.edit.text, style, first_line, text_width);
                    let inner_h = snap.total_height().max(style.line_px());
                    let gutter_font = TextStyle::new(11.0, 400.0).lh(style.line_px()).mono();
                    let gutter_text = live_gutter_text(&snap, first_line);
                    let gutter = text(gutter_text).key("md-live-gutter").font(gutter_font)
                        .color(t.muted).align(rune::Align::End).w(gutter_w).min_h(inner_h).a11y_hidden();
                    let muted = t.muted;
                    let edit = CodeEditor::new(&live.edit).language_opt(None).style(style).wrap(true).wrap_anywhere(true)
                        .wrap_width(Some(text_width))
                        .line_numbers(false).plain().internal_scroll(false).height(inner_h)
                        .padding(0.0, 0.0).highlight_active_line(false)
                        .highlight_spans(move |source: &str| markdown_syntax_spans(source, muted))
                        .label(format!("Editing Markdown block in {path}"))
                        .on_edit(move |s: &mut AppState| &mut s.editor.markdown.live.get_mut(&lid).expect("live block").edit)
                        .on_change(move |s: &mut AppState, _| sync_live(s, &lid2))
                        .build(k)
                        .key(focus_key)
                        .w_full();
                    let cue = el().key("md-live-cue").absolute(0.0, LIVE_PAD).w(2.0).h(inner_h)
                        .fill(t.accent.alpha(0.7)).radius(1.0).inert().a11y_hidden();
                    let mut block = col().key(format!("md-block-wrap:{path}:{idx}")).w_full().padding(LIVE_PAD);
                    if margin_ok {
                        block = block
                            .child(cue)
                            .child(gutter.absolute(-(gutter_w + LIVE_CUE_GAP), LIVE_PAD))
                            .child(edit);
                    } else {
                        block = block.child(row().w_full().items_start().gap(LIVE_CUE_GAP)
                            .child(gutter)
                            .child(col().grow(1.0).min_w(0.0).child(cue.absolute(0.0, 0.0)).child(edit)));
                    }
                    let measure_id = id.clone();
                    body = body.child(block.on_layout(move |s: &mut AppState, rect: [f32; 4]| {
                        let w = rect[2] - LIVE_PAD * 2.0;
                        let changed = w > 0.0 && s.editor.markdown.live_widths.get(&measure_id).is_none_or(|old| (old - w).abs() > 0.5);
                        if changed {
                            s.editor.markdown.live_widths.insert(measure_id.clone(), w);
                            s.model.bump();
                        }
                    }));
                } else {
                    let bid = id.clone();
                    let focus_key = format!("md-live:{path}:{idx}");
                    let rendered = crate::theme::flat_diagrams(Markdown::new(b.source.clone()), dark)
                        .style(crate::theme::prose(dark).clone()).selectable(true).wrap_code(true).wrap_anywhere(true).build(k).w_full();
                    let wrap = el().key(format!("md-block:{path}:{idx}")).w_full().padding(4.0).radius(4.0)
                        .hover_fill(t.hover).role("button").label(format!("Edit Markdown block {}", idx + 1))
                        .on_press(move |s: &mut AppState, tx: &mut Tx| enter_live(s, &bid, idx, tx, &focus_key))
                        .child(if b.source.trim().is_empty() { text("Click to write Markdown").font(BASE).color(t.muted) } else { rendered });
                    body = body.child(wrap);
                }
            }
        }
        PreviewMode::Rich => {
            let fresh = s.editor.markdown.rich_sources.get(&id).is_some_and(|old| old == &full_text);
            if !fresh {
                // Initialize on the next layout pass; meanwhile show the rendered document.
                for (idx, b) in blocks.iter().enumerate() {
                    let rendered = crate::theme::flat_diagrams(Markdown::new(b.source.clone()), dark)
                        .style(crate::theme::prose(dark).clone()).selectable(true).wrap_code(true).wrap_anywhere(true).build(k).w_full();
                    body = body.child(el().key(format!("md-rich-wait:{path}:{idx}")).w_full().child(rendered));
                }
                let ensure_id = id.clone();
                let wrap = col().key(format!("md-rich-root:{path}")).w_full().gap(6.0).child(body)
                    .on_layout(move |s: &mut AppState, _: [f32; 4]| {
                        if ensure_rich(s, &ensure_id) { s.model.bump(); }
                    });
                return preview_scroll(&path, t, wrap);
            }
            for (idx, b) in blocks.iter().enumerate() {
                let rich = s.editor.markdown.rich.get(&id).and_then(|v| v.iter().find(|rb| rb.index == idx));
                match (b.kind.clone(), rich) {
                    (BlockKind::Paragraph | BlockKind::Heading(_), Some(rb)) if rb.source == b.source => {
                        let rid = id.clone();
                        let rid2 = id.clone();
                        let style = visible_editor_style(&b.kind, dark);
                        let input = rune::text_input(&rb.edit, style)
                            .key(format!("md-rich:{path}:{idx}"))
                            .label(format!("Editing {} in {path}", if matches!(b.kind, BlockKind::Heading(_)) { "heading" } else { "paragraph" }))
                            .color(t.text).caret_color(t.text).return_inserts_newline(true).w_full()
                            .on_edit(move |s: &mut AppState| {
                                let list = s.editor.markdown.rich.get_mut(&rid).expect("rich file");
                                &mut list.iter_mut().find(|r| r.index == idx).expect("rich block").edit
                            })
                            .on_input_change(move |s: &mut AppState, _| {
                                if let Some(pos) = s.editor.markdown.rich.get(&rid2).and_then(|v| v.iter().position(|r| r.index == idx)) {
                                    sync_rich(s, &rid2, pos);
                                }
                            });
                        body = body.child(el().key(format!("md-rich-wrap:{path}:{idx}")).w_full().padding(4.0).radius(4.0).child(input));
                    }
                    _ => {
                        let rendered = crate::theme::flat_diagrams(Markdown::new(b.source.clone()), dark)
                            .style(crate::theme::prose(dark).clone()).selectable(true).wrap_code(true).wrap_anywhere(true).build(k).w_full();
                        let guard = match &b.kind {
                            BlockKind::Unsupported(reason) => format!("Edit this {reason} in Live or Source"),
                            _ => "Edit this block in Live or Source".to_owned(),
                        };
                        body = body.child(col().key(format!("md-rich-guard:{path}:{idx}")).w_full().gap(2.0)
                            .child(rendered)
                            .child(text(guard).font(META).color(t.muted).key(format!("md-rich-guard-label:{path}:{idx}"))));
                    }
                }
            }
        }
    }
    preview_scroll(&path, t, body)
}

fn preview_scroll(path: &str, t: &Tokens, inner: El) -> El {
    col().key(format!("file:{path}")).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
        .child(col().w_full().items_center().px(32.0).py(20.0)
            .child(col().w_full().max_w(crate::ui::COLUMN).child(inner)))
        .scroll_bar_styled(crate::theme::scroll_style(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marks_after_edit(p: &Projection, new_visible: &str) -> Vec<MarkRange> {
        let (old_changed, new_changed) = diff_visible(&p.visible, new_visible);
        let delta = new_changed.len() as isize - old_changed.len() as isize;
        let _ = delta;
        p.marks.iter().filter_map(|m| {
            let a = if m.start <= old_changed.start { m.start } else if m.start >= old_changed.end { (m.start as isize + delta).max(0) as usize } else { old_changed.start };
            let b = if m.end <= old_changed.start { m.end } else if m.end >= old_changed.end { (m.end as isize + delta).max(a as isize) as usize } else { new_changed.end };
            if a < b && b <= new_visible.len() { Some(MarkRange::new(a..b, m.mark.clone())) } else { None }
        }).collect()
    }

    #[test]
    fn blocks_cover_paragraphs_headings_and_guard_unsupported_constructs() {
        let src = "# Title\n\npara **bold**\n\n```rs\nlet x = 1;\n```\n\n- item\n\n| a | b |\n| - | - |\n| 1 | 2 |\n";
        let b = top_blocks(src);
        let kinds: Vec<&BlockKind> = b.iter().map(|x| &x.kind).collect();
        assert_eq!(kinds[0], &BlockKind::Heading(1));
        assert_eq!(kinds[1], &BlockKind::Paragraph);
        assert!(matches!(kinds[2], BlockKind::Unsupported("code block")));
        assert!(matches!(kinds[3], BlockKind::Unsupported("list")));
        assert!(matches!(kinds[4], BlockKind::Unsupported("table")));
        assert_eq!(b.len(), 5);
        assert_eq!(b[0].source, "# Title");
        assert_eq!(b[1].source, "para **bold**");
    }

    #[test]
    fn formatting_untouched_and_other_blocks_are_preserved_byte_for_byte() {
        let src = "plain _italic_ and **bold** and `code` tail\n\nOther *block* stays\n";
        let blocks = top_blocks(src);
        let p = build_projection(&blocks[0].source, &blocks[0].kind).unwrap();
        assert_eq!(p.visible, "plain italic and bold and code tail");
        let new_visible = "plain italic and BOLD and code tail";
        let marks = marks_after_edit(&p, new_visible);
        let out = serialize_rich(&p, new_visible, &marks).unwrap();
        assert!(out.contains("_italic_"), "untouched italic keeps its original delimiter: {out:?}");
        assert!(out.contains("**BOLD**"), "edited bold stays bold: {out:?}");
        assert!(out.contains("`code`"), "untouched code preserved: {out:?}");
        assert!(out.contains("plain "), "{out:?}");
        assert!(src.ends_with("\n\nOther *block* stays\n"));
        let reparsed = build_projection(&out, &p.kind).unwrap();
        assert_eq!(reparsed.visible, new_visible);
        // A second untouched block is not part of the splice at all.
        let blocks2 = top_blocks(&full_splice(src, &blocks[0], &out));
        assert_eq!(blocks2[1].source, "Other *block* stays");
    }

    fn full_splice(src: &str, b: &TopBlock, new_block: &str) -> String {
        splice_block(src, &b.range, new_block).unwrap().0
    }

    #[test]
    fn unicode_edits_map_byte_ranges_without_corruption() {
        let src = "Café **naïve** 你好 and `é`";
        let b = &top_blocks(src)[0];
        let p = build_projection(&b.source, &b.kind).unwrap();
        assert_eq!(p.visible, "Café naïve 你好 and é");
        let new_visible = "Café 日本語 你好 and é";
        // Select "naïve" wholly inside bold, replace with Japanese.
        let marks = vec![MarkRange::new("Café ".len().."Café 日本語".len(), Mark::Bold)];
        let out = serialize_rich(&p, new_visible, &marks).unwrap();
        assert_eq!(out, "Café **日本語** 你好 and `é`");
        let reparsed = build_projection(&out, &p.kind).unwrap();
        assert_eq!(reparsed.visible, new_visible);
        // Inserting an emoji at a char boundary also verifies.
        let new_visible = "Café 日本語 你好 and é😀";
        let marks = vec![MarkRange::new("Café ".len().."Café 日本語".len(), Mark::Bold), MarkRange::new(new_visible.len() - "é😀".len()..new_visible.len(), Mark::Code)];
        let out2 = serialize_rich(&reparsed, new_visible, &marks).unwrap();
        assert_eq!(build_projection(&out2, &p.kind).unwrap().visible, new_visible);
        assert!(out2.contains("é😀"));
    }

    #[test]
    fn multiple_rich_edits_accumulate_and_preserve_untouched_markup() {
        let src = "Intro _keep_ and **change** end";
        let b = &top_blocks(src)[0];
        let mut source = b.source.clone();
        let mut p = build_projection(&source, &b.kind).unwrap();
        // First edit: change "change" inside bold.
        let v1 = "Intro keep and CHANGED end";
        let out1 = serialize_rich(&p, v1, &[MarkRange::new("Intro keep and ".len().."Intro keep and CHANGED".len(), Mark::Bold)]).unwrap();
        assert_eq!(out1, "Intro _keep_ and **CHANGED** end");
        source = out1;
        p = build_projection(&source, &b.kind).unwrap();
        // Second edit: append literal markdown characters at the end of the plain tail.
        let v2 = "Intro keep and CHANGED end *literal*";
        let out2 = serialize_rich(&p, v2, &[MarkRange::new("Intro keep and ".len().."Intro keep and CHANGED".len(), Mark::Bold)]).unwrap();
        assert!(out2.contains("_keep_"), "untouched italic stays exact: {out2:?}");
        assert!(out2.contains("**CHANGED**"), "first edit remains: {out2:?}");
        let p2 = build_projection(&out2, &p.kind).unwrap();
        assert_eq!(p2.visible, v2);
        assert!(out2.ends_with("end \\*literal\\*"), "literal stars are escaped in source: {out2:?}");
    }

    #[test]
    fn unsupported_inline_and_structurally_unsafe_edits_are_guarded() {
        // Images and inline HTML are not projected.
        assert!(build_projection("a ![img](x.png) b", &BlockKind::Paragraph).is_none());
        assert!(build_projection("a <span>x</span> b", &BlockKind::Paragraph).is_none());
        // A rich edit that would create a new block (blank line) is rejected by verification.
        let b = &top_blocks("hello world")[0];
        let p = build_projection(&b.source, &b.kind).unwrap();
        assert!(serialize_rich(&p, "hello\n\nworld", &[]).is_err());
        // Underline marks are not representable in Markdown and are guarded.
        assert!(serialize_rich(&p, "hello brave", &[MarkRange::new(6..11, Mark::Underline)]).is_err());
        // Deleting a whole block would erase it; guard rather than lossy serialize.
        assert!(serialize_rich(&p, "", &[]).is_err());
    }

    #[test]
    fn heading_edits_keep_the_heading_prefix_and_level() {
        let src = "## A **bold** title";
        let b = &top_blocks(src)[0];
        assert_eq!(b.kind, BlockKind::Heading(2));
        let p = build_projection(&b.source, &b.kind).unwrap();
        assert_eq!(p.visible, "A bold title");
        let new_visible = "A literal title";
        let out = serialize_rich(&p, new_visible, &[MarkRange::new(2..9, Mark::Bold)]).unwrap();
        assert_eq!(out, "## A **literal** title");
    }

    #[test]
    fn live_splice_updates_only_the_clicked_block_and_tracks_unicode_ranges() {
        let src = "# Head\n\nCafé block\n\nTail **x**\n";
        let blocks = top_blocks(src);
        let (full1, r1) = splice_block(src, &blocks[1].range, "Café edited\nline two").unwrap();
        assert_eq!(full1, "# Head\n\nCafé edited\nline two\n\nTail **x**\n");
        let blocks1 = top_blocks(&full1);
        assert_eq!(&full1[r1.clone()], "Café edited\nline two");
        let (full2, _) = splice_block(&full1, &r1, "Café edited again").unwrap();
        assert_eq!(full2, "# Head\n\nCafé edited again\n\nTail **x**\n");
        assert_eq!(blocks1[2].source, "Tail **x**");
        // Escaped markup typed in Live is preserved literally in Markdown source.
        let (full3, _) = splice_block("# H\n\nbody\n", &top_blocks("# H\n\nbody\n")[1].range, "*new* text").unwrap();
        assert_eq!(full3, "# H\n\n*new* text\n");
    }

    #[test]
    fn typing_space_and_continuing_in_a_paragraph_is_not_guarded() {
        let kind = BlockKind::Paragraph;
        let mut source = "hello".to_owned();
        let mut p = build_projection(&source, &kind).unwrap();
        for next in ["hello ", "hello w", "hello wo", "hello world", "hello world ", "hello world again"] {
            let marks = marks_after_edit(&p, next);
            let out = serialize_rich(&p, next, &marks)
                .unwrap_or_else(|()| panic!("guarded typing {next:?} from {:?}", p.source));
            assert_eq!(out, next);
            source = out;
            p = build_projection(&source, &kind).unwrap();
            assert_eq!(p.visible, next);
        }
        assert_eq!(source, "hello world again");
    }

    #[test]
    fn typing_space_and_continuing_in_a_heading_is_not_guarded() {
        let kind = BlockKind::Heading(2);
        let mut source = "## Title".to_owned();
        let mut p = build_projection(&source, &kind).unwrap();
        for next in ["Title ", "Title w", "Title word", "Title word ", "Title word now"] {
            let marks = marks_after_edit(&p, next);
            let out = serialize_rich(&p, next, &marks)
                .unwrap_or_else(|()| panic!("guarded typing {next:?} from {:?}", p.source));
            assert_eq!(out, format!("## {next}"));
            source = out;
            p = build_projection(&source, &kind).unwrap();
            assert_eq!(p.visible, next);
        }
        assert_eq!(source, "## Title word now");
    }

    #[test]
    fn repeated_leading_and_interior_spaces_are_preserved_literally() {
        let kind = BlockKind::Paragraph;
        let mut source = "word".to_owned();
        let mut p = build_projection(&source, &kind).unwrap();
        for next in [" word", "  word", "  word two", "  word  two", " word  two", "word  two", "word  two  "] {
            let marks = marks_after_edit(&p, next);
            let out = serialize_rich(&p, next, &marks)
                .unwrap_or_else(|()| panic!("guarded typing {next:?} from {:?}", p.source));
            assert_eq!(out, next);
            source = out;
            p = build_projection(&source, &kind).unwrap();
            assert_eq!(p.visible, next);
        }
        let b = &top_blocks("  word  ")[0];
        assert_eq!(b.source, "  word  ");
        assert_eq!(build_projection(&b.source, &b.kind).unwrap().visible, "  word  ");
    }

    #[test]
    fn spaces_after_bold_and_link_keep_marks_and_continue_typing() {
        let src = "Hello **bold** and [link](https://example.com)";
        let b = &top_blocks(src)[0];
        let mut p = build_projection(&b.source, &b.kind).unwrap();
        assert_eq!(p.visible, "Hello bold and link");
        let mut source = src.to_owned();
        for (next, expected) in [
            ("Hello bold  and link", "Hello **bold**  and [link](https://example.com)"),
            ("Hello bold  and link  end", "Hello **bold**  and [link](https://example.com)  end"),
            ("Hello bold  and link  end ", "Hello **bold**  and [link](https://example.com)  end "),
            ("Hello bold  and link  end w", "Hello **bold**  and [link](https://example.com)  end w"),
        ] {
            let marks = marks_after_edit(&p, next);
            let out = serialize_rich(&p, next, &marks)
                .unwrap_or_else(|()| panic!("guarded typing {next:?} from {:?}", p.source));
            assert_eq!(out, expected);
            source = out;
            p = build_projection(&source, &b.kind).unwrap();
            assert_eq!(p.visible, next);
            assert!(p.marks.iter().any(|m| m.mark == Mark::Bold), "bold mark kept: {:?}", p.marks);
            assert!(p.marks.iter().any(|m| matches!(m.mark, Mark::Link(_))), "link mark kept: {:?}", p.marks);
        }
        assert_eq!(source, "Hello **bold**  and [link](https://example.com)  end w");
    }

    #[test]
    fn inherited_mark_on_typed_trailing_space_stays_outside_the_delimiter() {
        let b = &top_blocks("Hello **bold** and [link](https://x)")[0];
        let p = build_projection(&b.source, &b.kind).unwrap();
        let next = "Hello bold and link ";
        let marks = vec![
            MarkRange::new("Hello ".len().."Hello bold ".len(), Mark::Bold),
            MarkRange::new("Hello bold and ".len().."Hello bold and link ".len(), Mark::Link("https://x".into())),
        ];
        let out = serialize_rich(&p, next, &marks).unwrap();
        assert_eq!(out, "Hello **bold** and [link](https://x) ");
        let q = build_projection(&out, &b.kind).unwrap();
        assert_eq!(q.visible, next);
        assert!(q.marks.iter().all(|m| !matches!(m.mark, Mark::Link(_)) || m.end == "Hello bold and link".len()));
    }

    #[test]
    fn rich_editor_style_uses_prose_body_and_heading_typography() {
        for dark in [false, true] {
            assert_eq!(
                visible_editor_style(&BlockKind::Paragraph, dark),
                crate::theme::prose(dark).body_text_style()
            );
            assert_eq!(visible_editor_style(&BlockKind::Heading(1), dark), TextStyle::new(20.0, 500.0).lh(28.0));
            assert_eq!(visible_editor_style(&BlockKind::Heading(2), dark), TextStyle::new(18.0, 500.0).lh(24.0));
            assert_eq!(visible_editor_style(&BlockKind::Heading(3), dark), TextStyle::new(17.0, 500.0).lh(24.0));
            assert_eq!(visible_editor_style(&BlockKind::Heading(6), dark), TextStyle::new(16.0, 500.0).lh(24.0));
        }
    }

    #[test]
    fn preference_roundtrips_and_defaults_to_rich() {
        for pref in [PreviewMode::Live, PreviewMode::Rich] {
            assert_eq!(State::parse_pref(&State::pref_json(pref)), Some(pref));
        }
        assert_eq!(State::parse_pref("{}"), None);
        assert_eq!(State::parse_pref("not json"), None);
        assert_eq!(PreviewMode::default(), PreviewMode::Rich);
    }

    #[test]
    fn escaped_literal_text_round_trips_through_projection() {
        let src = "plain text";
        let b = &top_blocks(src)[0];
        let p = build_projection(&b.source, &b.kind).unwrap();
        let new_visible = "plain *stars* [brackets] `tick` <tag> & end";
        let out = serialize_rich(&p, new_visible, &[]).unwrap();
        assert!(out.contains("\\*stars\\*"), "stars escaped: {out:?}");
        assert!(out.contains("\\[brackets\\]"), "brackets escaped: {out:?}");
        assert!(out.contains("\\`tick\\`"), "backticks escaped: {out:?}");
        assert_eq!(build_projection(&out, &p.kind).unwrap().visible, new_visible);
    }
    #[test]
    fn ordered_list_looking_literal_text_is_escaped() {
        let b = &top_blocks("plain")[0];
        let p = build_projection(&b.source, &b.kind).unwrap();
        let v = "1. item\n2) next";
        let out = serialize_rich(&p, v, &[]).unwrap();
        assert!(out.contains("1\\. item"), "period escaped: {out:?}");
        assert!(out.contains("2\\) next"), "paren escaped: {out:?}");
        assert_eq!(build_projection(&out, &p.kind).unwrap().visible, v);
    }

    #[test]
    fn mark_only_edits_serialize_and_round_trip() {
        let b = &top_blocks("plain words")[0];
        let p = build_projection(&b.source, &b.kind).unwrap();
        let out = serialize_rich(&p, "plain words", &[MarkRange::new(0..5, Mark::Bold)]).unwrap();
        assert_eq!(out, "**plain** words");
        assert_eq!(build_projection(&out, &p.kind).unwrap().visible, "plain words");
    }

    fn block_line(doc: &str, needle: &str) -> usize {
        let b = top_blocks(doc).into_iter().find(|b| b.source.contains(needle)).expect("block");
        live_first_line(doc, &b.range)
    }

    #[test]
    fn live_source_lines_follow_edits_above_wrapped_paragraph_and_multiline_block() {
        let doc = "# Title\n\nIntro.\n\n```rs\nfn main() {}\nlet x = 1;\n```\n\n- one\n- two\n\nThe current screenshots show several entry points to the same wait, a composer whose actions change while work runs, and a phone session with both tool and child rows.\n";
        assert_eq!(block_line(doc, "The current screenshots"), 13);
        assert_eq!(block_line(doc, "- one"), 10);
        // Insert two lines and a blank line above every block: each line shifts by 3.
        let inserted = format!("Intro added.\n\nMore added.\n\n{doc}");
        assert_eq!(block_line(&inserted, "The current screenshots"), 17);
        assert_eq!(block_line(&inserted, "- one"), 14);
        // Delete more lines above than were inserted: each line shifts back past the original.
        let deleted = inserted.replacen("Intro added.\n\nMore added.\n\n# Title\n\nIntro.\n\n", "", 1);
        assert_eq!(block_line(&deleted, "The current screenshots"), 9);
        assert_eq!(block_line(&deleted, "- one"), 6);
        // A block spliced with more physical lines updates its own following source lines in the buffer.
        let full = top_blocks(doc).into_iter().find(|b| b.source.starts_with("- one")).unwrap();
        let (new_doc, _) = splice_block(doc, &full.range, "- one\n  wrapped\n- two\n- three").unwrap();
        assert_eq!(block_line(&new_doc, "The current screenshots"), 15);
        assert_eq!(block_line(&new_doc, "- one"), 10);
    }

    #[test]
    fn live_height_follows_wrapping_text_and_width_and_gutter_counts_physical_lines_once() {
        let style = live_editor_style(&BlockKind::Paragraph, false);
        assert!(!matches!(style.family, rune::Family::Mono));
        assert!(matches!(live_editor_style(&BlockKind::Unsupported("code block"), false).family, rune::Family::Mono));
        assert!(matches!(live_editor_style(&BlockKind::Unsupported("table"), false).family, rune::Family::Mono));
        let text = "The current screenshots show several entry points to the same wait, a composer whose actions change while work runs, and a phone session with both tool and child rows.";
        let wide = live_snapshot(text, style, 11, 2000.0);
        let narrow = live_snapshot(text, style, 11, 300.0);
        assert_eq!(live_gutter_text(&wide, 11).lines().count(), 1, "one physical line numbered once");
        let narrow_gutter = live_gutter_text(&narrow, 11);
        assert_eq!(narrow_gutter.lines().filter(|l| *l == "11").count(), 1, "wrapped rows are not numbered");
        assert_eq!(narrow_gutter.split('\n').count(), narrow.visual_row_count());
        assert!(narrow.total_height() > wide.total_height(), "narrow width wraps and grows the block");
        assert_eq!(wide.total_height(), style.line_px());
        // Growth and shrink with text, and with a multiline block.
        let short = live_snapshot("one line", style, 11, 300.0);
        let long = live_snapshot("one line\ntwo lines\nthree lines", style, 11, 300.0);
        assert!(long.total_height() > short.total_height());
        assert_eq!(short.total_height(), style.line_px());
        assert_eq!(long.total_height(), 3.0 * style.line_px());
        let multi = "- one\n- two";
        let tall = live_snapshot(multi, style, 9, 300.0);
        let short_multi = live_snapshot("- one", style, 9, 300.0);
        assert!(tall.total_height() > short_multi.total_height());
        assert_eq!(live_gutter_text(&tall, 9), "9\n10");
    }

    #[test]
    fn live_syntax_spans_mute_only_markdown_markers_and_leave_prose_unhighlighted() {
        let src = "## Heading **bold** and `code` and a plain sentence.";
        let muted = rune::Color::BLACK;
        let spans = markdown_syntax_spans(src, muted);
        let marked: String = spans.iter().map(|s| &src[s.start as usize..s.end as usize]).collect();
        assert!(marked.contains("##"));
        assert!(marked.contains("**"));
        assert!(marked.contains("`"));
        assert!(!spans.iter().any(|s| s.start as usize <= 3 && (s.end as usize) > 3), "heading words are not highlighted");
        assert!(!marked.contains("plain"), "ordinary prose stays normal ink: {marked:?}");
        assert!(spans.iter().all(|s| s.color == Some(muted)));
    }

}
