//! Pure editor text operations over `(text, carets)`: find/replace options, line move/duplicate,
//! next occurrence, comments, indentation, save formatting and indentation detection. Kept free
//! of UI state so every operation has focused unit tests.

use regex::{Captures, Regex, RegexBuilder};
use rune::Caret;

pub const MAX_MATCHES: usize = 5000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FindOptions {
    pub case_sensitive: bool,
    pub regex: bool,
    pub whole_word: bool,
}

impl FindOptions {
    pub fn literal(case_sensitive: bool) -> Self {
        Self { case_sensitive, ..Self::default() }
    }
}

fn is_word_char(c: char) -> bool { c.is_alphanumeric() || c == '_' }

fn compile(query: &str, opts: FindOptions) -> Result<Regex, String> {
    let pattern = if opts.regex { query.to_owned() } else { regex::escape(query) };
    RegexBuilder::new(&pattern)
        .case_insensitive(!opts.case_sensitive)
        .build()
        .map_err(|e| e.to_string())
}

fn words_ok(text: &str, start: usize, end: usize) -> bool {
    let before = text[..start].chars().next_back();
    let after = text[end..].chars().next();
    !before.is_some_and(is_word_char) && !after.is_some_and(is_word_char)
}

/// Byte ranges of every match of `query` in `text` under the three find options. An invalid
/// regex is an `Err` so the find bar can show it quietly; a literal query is always valid.
pub fn find_matches(text: &str, query: &str, opts: FindOptions) -> Result<Vec<(usize, usize)>, String> {
    if query.is_empty() { return Ok(Vec::new()); }
    let re = compile(query, opts)?;
    let mut out = Vec::new();
    for m in re.find_iter(text) {
        if m.start() == m.end() { continue; }
        if opts.whole_word && !words_ok(text, m.start(), m.end()) { continue; }
        out.push((m.start(), m.end()));
        if out.len() >= MAX_MATCHES { break; }
    }
    Ok(out)
}

fn numeric_groups(with: &str) -> String {
    // VS Code-style `$1X` means group 1 followed by X; the regex crate's `$name` syntax would
    // read `1X` as a group name, so spell numeric groups as `${1}` before expanding.
    let mut out = String::with_capacity(with.len());
    let mut chars = with.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '$' {
            let mut digits = String::new();
            while let Some(d) = chars.peek().copied().filter(|d| d.is_ascii_digit()) {
                digits.push(d);
                chars.next();
            }
            if !digits.is_empty() {
                out.push_str("${");
                out.push_str(&digits);
                out.push('}');
                continue;
            }
        }
        out.push(c);
    }
    out
}

fn expand(caps: &Captures, with: &str, opts: FindOptions) -> String {
    if !opts.regex { return with.to_owned(); }
    let mut out = String::new();
    caps.expand(&numeric_groups(with), &mut out);
    out
}

fn matches_whole(text: &str, caps: &Captures, opts: FindOptions) -> bool {
    let m = caps.get(0);
    let Some(m) = m else { return false };
    m.start() != m.end() && (!opts.whole_word || words_ok(text, m.start(), m.end()))
}

/// Replace every match under the find options; regex replacements expand `$1`/`$name` captures
/// while literal replacements are taken verbatim.
pub fn replace_all_matches(text: &str, query: &str, with: &str, opts: FindOptions) -> Result<(String, usize), String> {
    if query.is_empty() { return Ok((text.to_owned(), 0)); }
    let re = compile(query, opts)?;
    let mut out = String::with_capacity(text.len());
    let mut at = 0usize;
    let mut count = 0usize;
    for caps in re.captures_iter(text) {
        if !matches_whole(text, &caps, opts) { continue; }
        let m = caps.get(0).unwrap();
        if count >= MAX_MATCHES { break; }
        out.push_str(&text[at..m.start()]);
        out.push_str(&expand(&caps, with, opts));
        at = m.end();
        count += 1;
    }
    out.push_str(&text[at..]);
    Ok((out, count))
}

/// Replace one match (the `nth` match, 0-based) under the find options. Returns the new text and
/// the byte range of the inserted replacement, or `None` when there is no such match.
pub fn replace_nth_matches(text: &str, query: &str, with: &str, opts: FindOptions, nth: usize) -> Result<(String, Option<(usize, usize)>), String> {
    if query.is_empty() { return Ok((text.to_owned(), None)); }
    let re = compile(query, opts)?;
    let mut index = 0usize;
    let mut replacement = None;
    for caps in re.captures_iter(text) {
        if !matches_whole(text, &caps, opts) { continue; }
        if index == nth {
            let m = caps.get(0).unwrap();
            replacement = Some((m.start(), m.end(), expand(&caps, with, opts)));
            break;
        }
        index += 1;
    }
    let Some((start, end, inserted)) = replacement else { return Ok((text.to_owned(), None)); };
    let mut out = String::with_capacity(text.len() - (end - start) + inserted.len());
    out.push_str(&text[..start]);
    out.push_str(&inserted);
    out.push_str(&text[end..]);
    Ok((out, Some((start, start + inserted.len()))))
}

// ------------------------------------------------------------------------------------- indentation

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Indent {
    Spaces(usize),
    Tabs,
}

impl Indent {
    pub fn width(self) -> usize {
        match self { Indent::Spaces(n) => n.clamp(1, 16), Indent::Tabs => 4 }
    }
    pub fn unit(self) -> String {
        match self { Indent::Spaces(n) => " ".repeat(n.clamp(1, 16)), Indent::Tabs => "\t".to_owned() }
    }
}

/// Detect spaces/tabs and width from the leading whitespace of non-blank lines. Returns `None`
/// when the text has no indented line.
pub fn detect_indentation(text: &str) -> Option<Indent> {
    let mut tabs = 0usize;
    let mut spaces = 0usize;
    let mut widths: Vec<usize> = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.trim().is_empty() { continue; }
        let leading: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        if leading.is_empty() { continue; }
        if leading.starts_with('\t') { tabs += 1; continue; }
        spaces += 1;
        widths.push(leading.len());
    }
    if tabs == 0 && spaces == 0 { return None; }
    if tabs > spaces { return Some(Indent::Tabs); }
    let gcd = widths.iter().copied().fold(0usize, gcd);
    if gcd > 1 { return Some(Indent::Spaces(gcd.min(8))); }
    let mut counts: std::collections::BTreeMap<usize, usize> = std::collections::BTreeMap::new();
    for w in widths { *counts.entry(w).or_default() += 1; }
    counts.into_iter().max_by_key(|(w, n)| (*n, *w)).map(|(w, _)| Indent::Spaces(w.clamp(1, 8)))
}

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 { let r = a % b; a = b; b = r; }
    if a == 0 { 1 } else { a }
}

// ------------------------------------------------------------------------------------------- lines

#[derive(Clone, Debug, PartialEq, Eq)]
struct Line { text: String, eol: &'static str }

fn split_lines(text: &str) -> Vec<Line> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let (end, eol) = if i > start && bytes[i - 1] == b'\r' { (i - 1, "\r\n") } else { (i, "\n") };
            out.push(Line { text: text[start..end].to_owned(), eol });
            start = i + 1;
        }
        i += 1;
    }
    out.push(Line { text: text[start..].to_owned(), eol: "" });
    out
}

fn join_lines(lines: &[Line]) -> String {
    let mut out = String::new();
    for l in lines { out.push_str(&l.text); out.push_str(l.eol); }
    out
}

fn preferred_eol(text: &str) -> &'static str {
    match text.find('\n') {
        Some(i) if i > 0 && text.as_bytes()[i - 1] == b'\r' => "\r\n",
        _ => "\n",
    }
}

fn normalize_lines(lines: &mut [Line], eol: &'static str) {
    let last = lines.len().saturating_sub(1);
    for (i, l) in lines.iter_mut().enumerate() {
        if i != last && l.eol.is_empty() { l.eol = eol; }
    }
}

fn line_starts(lines: &[Line]) -> Vec<usize> {
    let mut out = Vec::with_capacity(lines.len());
    let mut at = 0usize;
    for l in lines {
        out.push(at);
        at += l.text.len() + l.eol.len();
    }
    out
}

fn locate(lines: &[Line], starts: &[usize], offset: usize) -> (usize, usize) {
    if lines.is_empty() { return (0, 0); }
    for (i, l) in lines.iter().enumerate() {
        let start = starts[i];
        let text_end = start + l.text.len();
        let next = text_end + l.eol.len();
        if i == lines.len() - 1 || offset < next {
            if offset <= text_end {
                let mut col = offset.saturating_sub(start).min(l.text.len());
                while col > 0 && !l.text.is_char_boundary(col) { col -= 1; }
                return (i, col);
            }
            return (i, l.text.len());
        }
    }
    let last = lines.len() - 1;
    (last, lines[last].text.len())
}

fn caret_at(lines: &[Line], starts: &[usize], line: usize, col: usize) -> usize {
    let line = line.min(lines.len().saturating_sub(1));
    let text_len = lines[line].text.len();
    let mut col = col.min(text_len);
    while col > 0 && !lines[line].text.is_char_boundary(col) { col -= 1; }
    starts[line] + col
}

/// Selected line blocks `(first, last)` for the carets, merged when adjacent. A non-empty
/// selection ending at column 0 of a later line does not include that later line.
fn selected_blocks(lines: &[Line], starts: &[usize], carets: &[Caret], merge_adjacent: bool) -> Vec<(usize, usize)> {
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    for c in carets {
        let (a, b) = c.range();
        let (la, _) = locate(lines, starts, a);
        let (lb, col_b) = locate(lines, starts, b);
        let end = if b > a && col_b == 0 && lb > la { lb - 1 } else { lb };
        blocks.push((la, end.max(la)));
    }
    blocks.sort();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s, e) in blocks {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 || (merge_adjacent && s == last.1 + 1) { last.1 = last.1.max(e); continue; }
        }
        merged.push((s, e));
    }
    merged
}

fn move_lines(text: &str, carets: &[Caret], up: bool) -> (String, Vec<Caret>) {
    let lines = split_lines(text);
    let starts = line_starts(&lines);
    let blocks = selected_blocks(&lines, &starts, carets, true);
    let eol = preferred_eol(text);
    let movable: Vec<(usize, usize)> = blocks.iter().copied()
        .filter(|(s, e)| if up { *s > 0 } else { *e + 1 < lines.len() })
        .collect();
    if movable.is_empty() { return (text.to_owned(), carets.to_vec()); }
    let mut new_lines = lines.clone();
    let old_eols: Vec<&'static str> = lines.iter().map(|l| l.eol).collect();
    for &(s, e) in &movable {
        if up {
            for i in s..=e { let a = new_lines[i].text.clone(); new_lines[i].text = new_lines[i - 1].text.clone(); new_lines[i - 1].text = a; }
        } else {
            for i in (s..=e).rev() { let a = new_lines[i].text.clone(); new_lines[i].text = new_lines[i + 1].text.clone(); new_lines[i + 1].text = a; }
        }
    }
    for (i, l) in new_lines.iter_mut().enumerate() { l.eol = old_eols[i]; }
    normalize_lines(&mut new_lines, eol);
    let new_starts = line_starts(&new_lines);
    let map_line = |old: usize| -> usize {
        for &(s, e) in &movable {
            if up {
                if old >= s && old <= e { return old - 1; }
                if old == s - 1 { return e; }
            } else {
                if old >= s && old <= e { return old + 1; }
                if old == e + 1 { return s; }
            }
        }
        old
    };
    let out = carets.iter().map(|c| {
        let map = |pos: usize| {
            let (line, col) = locate(&lines, &starts, pos);
            caret_at(&new_lines, &new_starts, map_line(line), col)
        };
        Caret::selection(map(c.anchor), map(c.focus))
    }).collect();
    (join_lines(&new_lines), out)
}

pub fn move_lines_up(text: &str, carets: &[Caret]) -> (String, Vec<Caret>) { move_lines(text, carets, true) }
pub fn move_lines_down(text: &str, carets: &[Caret]) -> (String, Vec<Caret>) { move_lines(text, carets, false) }

fn duplicate_lines(text: &str, carets: &[Caret], up: bool) -> (String, Vec<Caret>) {
    let lines = split_lines(text);
    let starts = line_starts(&lines);
    let blocks = selected_blocks(&lines, &starts, carets, false);
    if blocks.is_empty() || carets.is_empty() { return (text.to_owned(), carets.to_vec()); }
    let eol = preferred_eol(text);
    let mut new_lines: Vec<Line> = Vec::with_capacity(lines.len() + blocks.len() * 2);
    // Map old line -> new line of the inserted copy for lines in each block.
    let mut copy_of: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    let mut old_to_original: Vec<usize> = vec![0; lines.len()];
    let mut at_old = 0usize;
    for &(s, e) in &blocks {
        while at_old < s {
            old_to_original[at_old] = new_lines.len();
            new_lines.push(lines[at_old].clone());
            at_old += 1;
        }
        let copy_start = if up { new_lines.len() } else { new_lines.len() + (e - s + 1) };
        if up {
            for i in s..=e { copy_of.insert(i, new_lines.len()); new_lines.push(lines[i].clone()); }
            for i in s..=e { old_to_original[i] = new_lines.len(); new_lines.push(lines[i].clone()); }
        } else {
            for i in s..=e { old_to_original[i] = new_lines.len(); new_lines.push(lines[i].clone()); }
            for i in s..=e { copy_of.insert(i, new_lines.len()); new_lines.push(lines[i].clone()); }
        }
        let _ = copy_start;
        at_old = e + 1;
    }
    while at_old < lines.len() {
        old_to_original[at_old] = new_lines.len();
        new_lines.push(lines[at_old].clone());
        at_old += 1;
    }
    normalize_lines(&mut new_lines, eol);
    let new_starts = line_starts(&new_lines);
    let out = carets.iter().map(|c| {
        let map = |pos: usize| {
            let (line, col) = locate(&lines, &starts, pos);
            let target = copy_of.get(&line).copied().unwrap_or(old_to_original[line]);
            caret_at(&new_lines, &new_starts, target, col)
        };
        Caret::selection(map(c.anchor), map(c.focus))
    }).collect();
    (join_lines(&new_lines), out)
}

pub fn duplicate_lines_up(text: &str, carets: &[Caret]) -> (String, Vec<Caret>) { duplicate_lines(text, carets, true) }
pub fn duplicate_lines_down(text: &str, carets: &[Caret]) -> (String, Vec<Caret>) { duplicate_lines(text, carets, false) }

// ------------------------------------------------------------------------------- next occurrence

fn word_at(text: &str, byte: usize) -> Option<(usize, usize)> {
    if text.is_empty() { return None; }
    let mut at = byte.min(text.len());
    while at > 0 && !text.is_char_boundary(at) { at -= 1; }
    let is_word = |c: char| is_word_char(c);
    let before = text[..at].chars().next_back();
    let after = text[at..].chars().next();
    // A caret just after a word selects that word; inside/before a word select the word around it.
    if !before.is_some_and(is_word) && !after.is_some_and(is_word) { return None; }
    let mut start = at;
    if !after.is_some_and(is_word) {
        if let Some(c) = before { start -= c.len_utf8(); }
    }
    let mut end = at;
    while start > 0 {
        let Some(c) = text[..start].chars().next_back() else { break };
        if !is_word(c) { break; }
        start -= c.len_utf8();
    }
    while end < text.len() {
        let Some(c) = text[end..].chars().next() else { break };
        if !is_word(c) { break; }
        end += c.len_utf8();
    }
    (start < end).then_some((start, end))
}

/// `⌘D`: with a collapsed primary caret select the word under it; with a selection add the next
/// uncovered occurrence of that selected text (wrapping around).
pub fn next_occurrence(text: &str, carets: &[Caret]) -> Vec<Caret> {
    let Some(&primary) = carets.first() else { return Vec::new() };
    let (pa, pb) = primary.range();
    if pa == pb {
        let Some((ws, we)) = word_at(text, pa) else { return carets.to_vec() };
        let mut out = carets.to_vec();
        out[0] = Caret::selection(ws, we);
        return out;
    }
    let needle = &text[pa..pb];
    if needle.is_empty() { return carets.to_vec(); }
    let forward = primary.focus >= primary.anchor;
    let mut covered: Vec<(usize, usize)> = carets.iter().map(|c| c.range()).collect();
    covered.sort();
    let tail = covered.iter().map(|(_, b)| *b).max().unwrap_or(pb);
    let overlaps = |s: usize, e: usize| covered.iter().any(|&(a, b)| s < b && e > a || (a == b && a == s));
    let find_from = |base: usize, slice: &str| -> Option<(usize, usize)> {
        let mut from = 0usize;
        while let Some(off) = slice[from..].find(needle) {
            let s = base + from + off;
            let e = s + needle.len();
            if !overlaps(s, e) { return Some((s, e)); }
            from = from + off + 1;
            if from >= slice.len() { break; }
        }
        None
    };
    let found = find_from(tail, &text[tail..]).or_else(|| find_from(0, &text[..tail]));
    let Some((s, e)) = found else { return carets.to_vec() };
    let mut out = carets.to_vec();
    out.push(if forward { Caret::selection(s, e) } else { Caret::selection(e, s) });
    out
}

// ----------------------------------------------------------------------------------- comments

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommentStyle {
    Line(&'static str),
    Block(&'static str, &'static str),
}

impl CommentStyle {
    pub fn for_language(language: Option<&str>) -> Option<Self> {
        let lang = language.unwrap_or("").to_ascii_lowercase();
        let style = match lang.as_str() {
            "rust" | "typescript" | "tsx" | "javascript" | "jsx" | "json" | "go" | "c" | "cpp" | "java"
            | "swift" | "kotlin" | "csharp" | "scala" | "dart" | "zig" | "php" | "kotlin_script" => CommentStyle::Line("//"),
            "python" | "py" | "ruby" | "bash" | "zsh" | "shell" | "shellscript" | "yaml" | "yml" | "toml"
            | "dockerfile" | "docker" | "makefile" | "make" | "perl" | "r" | "nix" | "elixir" | "julia"
            | "nim" | "cmake" | "powershell" => CommentStyle::Line("#"),
            "sql" | "lua" | "haskell" | "elm" | "ada" => CommentStyle::Line("--"),
            "html" | "xml" | "svg" | "markdown" | "md" | "mdx" => CommentStyle::Block("<!--", "-->"),
            "css" | "scss" | "sass" | "less" | "stylus" => CommentStyle::Block("/*", "*/"),
            _ => CommentStyle::Line("//"),
        };
        Some(style)
    }
}

fn line_edit_delta(line: &str, prefix: &str, insert: bool) -> (usize, usize, usize) {
    let bytes = line.as_bytes();
    let mut indent = 0usize;
    while indent < bytes.len() && matches!(bytes[indent], b' ' | b'\t') { indent += 1; }
    if insert {
        let ins = prefix.len() + 1;
        (indent, 0, ins)
    } else {
        let rest = &line[indent..];
        if !rest.starts_with(prefix) { return (indent, 0, 0); }
        let mut remove = prefix.len();
        if rest[remove..].starts_with(' ') { remove += 1; }
        (indent, remove, 0)
    }
}


/// Toggle line or block comment over the selected lines (or the caret line) for `language`.
pub fn toggle_comment(text: &str, carets: &[Caret], language: Option<&str>) -> (String, Vec<Caret>) {
    if carets.is_empty() { return (text.to_owned(), Vec::new()); }
    let style = CommentStyle::for_language(language).unwrap_or(CommentStyle::Line("//"));
    let lines = split_lines(text);
    let starts = line_starts(&lines);
    let blocks = selected_blocks(&lines, &starts, carets, false);
    let eol = preferred_eol(text);
    match style {
        CommentStyle::Line(prefix) => {
            let mut selected = Vec::new();
            for (s, e) in &blocks { for i in *s..=*e { selected.push(i); } }
            selected.sort();
            selected.dedup();
            let all_commented = selected.iter().all(|&i| {
                let trimmed = lines[i].text.trim_start_matches([' ', '\t']);
                trimmed.is_empty() || trimmed.starts_with(prefix)
            });
            let insert = !all_commented;
            let mut edits = Vec::new();
            for &i in &selected {
                let (at, removed, inserted) = line_edit_delta(&lines[i].text, prefix, insert);
                if removed > 0 || inserted > 0 { edits.push((i, at, removed, inserted)); }
            }
            if edits.is_empty() { return (text.to_owned(), carets.to_vec()); }
            let mut new_lines = lines.clone();
            for &(i, at, removed, inserted) in &edits {
                let l = &mut new_lines[i];
                let at = at.min(l.text.len());
                let end = (at + removed).min(l.text.len());
                let mut s = l.text.clone();
                // insert manually: prefix plus one space
                let ins = if inserted > 0 { format!("{prefix} ") } else { String::new() };
                s.replace_range(at..end, &ins);
                l.text = s;
            }
            normalize_lines(&mut new_lines, eol);
            let new_starts = line_starts(&new_lines);
            let out = carets.iter().map(|c| {
                let map = |pos: usize| {
                    let (line, col) = locate(&lines, &starts, pos);
                    let mut col = col;
                    for &(l, at, removed, inserted) in &edits {
                        if l != line { continue; }
                        if inserted > 0 {
                            if col >= at { col += inserted; }
                        } else if col > at {
                            let end = at + removed;
                            if col <= end { col = at; } else { col -= removed; }
                        }
                    }
                    caret_at(&new_lines, &new_starts, line, col)
                };
                Caret::selection(map(c.anchor), map(c.focus))
            }).collect();
            (join_lines(&new_lines), out)
        }
        CommentStyle::Block(open, close) => {
            let Some(&(s, e)) = blocks.first() else { return (text.to_owned(), carets.to_vec()) };
            let start = starts[s] + (lines[s].text.len() - lines[s].text.trim_start_matches([' ', '\t']).len());
            let end = starts[e] + lines[e].text.len();
            let target = &text[start..end];
            let trimmed = target.trim();
            let already = trimmed.starts_with(open) && trimmed.ends_with(close) && trimmed.len() >= open.len() + close.len();
            if already {
                let open_at = text[start..end].find(open).map_or(start, |i| start + i);
                let mut remove_open = open.len();
                if text[open_at + remove_open..].starts_with(' ') { remove_open += 1; }
                let close_at = text[open_at..end].rfind(close).map_or(end.saturating_sub(close.len()), |i| open_at + i);
                let mut remove_close_start = close_at;
                if close_at > open_at && text[open_at..close_at].ends_with(' ') { remove_close_start = close_at.saturating_sub(1); }
                let mut new_text = String::with_capacity(text.len());
                new_text.push_str(&text[..open_at]);
                new_text.push_str(&text[open_at + remove_open..remove_close_start]);
                new_text.push_str(&text[close_at + close.len()..]);
                let new_end = open_at + (remove_close_start - (open_at + remove_open));
                let delta_open = -(remove_open as isize);
                let delta_close = -((close_at + close.len()) as isize - remove_close_start as isize);
                let new_len = new_text.len();
                let map = |pos: usize| -> usize {
                    let mut p = pos as isize;
                    if pos >= open_at + remove_open { p += delta_open; }
                    if pos >= close_at + close.len() { p += delta_close; }
                    else if pos > remove_close_start { p += delta_close; }
                    p.clamp(0, new_len as isize) as usize
                };
                let _ = new_end;
                return (new_text, carets.iter().map(|c| Caret::selection(map(c.anchor), map(c.focus))).collect());
            }
            let open_text = format!("{open} ");
            let close_text = format!(" {close}");
            let mut new_text = String::with_capacity(text.len() + open_text.len() + close_text.len());
            new_text.push_str(&text[..start]);
            new_text.push_str(&open_text);
            new_text.push_str(target);
            new_text.push_str(&close_text);
            new_text.push_str(&text[end..]);
            let ins_open = open_text.len() as isize;
            let ins_close = close_text.len() as isize;
            let map = |pos: usize| -> usize {
                if pos < start { pos }
                else if pos <= end { (pos as isize + ins_open) as usize }
                else { (pos as isize + ins_open + ins_close) as usize }
            };
            (new_text, carets.iter().map(|c| Caret::selection(map(c.anchor), map(c.focus))).collect())
        }
    }
}

// ------------------------------------------------------------------------------------ indentation ops

fn apply_line_prefix(text: &str, carets: &[Caret], indent: Indent, insert: bool) -> (String, Vec<Caret>) {
    let lines = split_lines(text);
    let starts = line_starts(&lines);
    let blocks = selected_blocks(&lines, &starts, carets, false);
    let eol = preferred_eol(text);
    let unit = indent.unit();
    let width = unit.len();
    let mut edits: Vec<(usize, usize, usize, usize)> = Vec::new();
    if insert {
        // Collapsed carets insert at the caret; selections indent the touched lines.
        let mut lines_selected: Vec<usize> = Vec::new();
        let mut insertions: Vec<(usize, usize)> = Vec::new();
        for c in carets {
            let (a, b) = c.range();
            if a == b {
                let (line, col) = locate(&lines, &starts, a);
                let at_text_start = col == 0 || lines[line].text[..col].trim().is_empty();
                if at_text_start {
                    if !lines_selected.contains(&line) { lines_selected.push(line); }
                } else {
                    insertions.push((a, width));
                }
            } else {
                let (la, _) = locate(&lines, &starts, a);
                let (lb, col_b) = locate(&lines, &starts, b);
                let lb = if col_b == 0 && lb > la { lb - 1 } else { lb };
                for i in la..=lb { if !lines_selected.contains(&i) { lines_selected.push(i); } }
            }
        }
        lines_selected.sort();
        for &i in &lines_selected {
            edits.push((i, 0, 0, width));
        }
        // Caret-local Tab insertions cannot share the line-edit path; build them on top.
        if insertions.is_empty() {
            if edits.is_empty() { return (text.to_owned(), carets.to_vec()); }
            let mut new_lines = lines.clone();
            for &(i, at, removed, _inserted) in edits.iter().rev() {
                let l = &mut new_lines[i];
                let at = at.min(l.text.len());
                let end = (at + removed).min(l.text.len());
                l.text.replace_range(at..end, &unit);
            }
            let _ = &mut new_lines;
            normalize_lines(&mut new_lines, eol);
            let new_starts = line_starts(&new_lines);
            let line_ins: std::collections::HashSet<usize> = edits.iter().map(|e| e.0).collect();
            let out = carets.iter().map(|c| {
                let map = |pos: usize| {
                    let (line, col) = locate(&lines, &starts, pos);
                    let col = if line_ins.contains(&line) { col + width } else { col };
                    caret_at(&new_lines, &new_starts, line, col)
                };
                Caret::selection(map(c.anchor), map(c.focus))
            }).collect();
            return (join_lines(&new_lines), out);
        }
        // Rare mixed case: inserted prefixes plus mid-line tabs. Apply as string splices.
        let mut splices: Vec<(usize, usize)> = Vec::new();
        for &i in &lines_selected { splices.push((starts[i], width)); }
        for &(at, _) in &insertions { splices.push((at, width)); }
        splices.sort();
        let mut new_text = String::with_capacity(text.len() + splices.len() * width);
        let mut at = 0usize;
        for &(pos, _) in &splices { new_text.push_str(&text[at..pos]); new_text.push_str(&unit); at = pos; }
        new_text.push_str(&text[at..]);
        let map = |pos: usize| pos + splices.iter().filter(|(p, _)| *p < pos || (*p == pos && insertions.iter().any(|(ip, _)| ip == p))).count() * width;
        let out = carets.iter().map(|c| Caret::selection(map(c.anchor), map(c.focus))).collect();
        return (new_text, out);
    }
    // Outdent every selected line (or the caret line when collapsed).
    let mut selected: Vec<usize> = Vec::new();
    for &(s, e) in &blocks { for i in s..=e { if !selected.contains(&i) { selected.push(i); } } }
    selected.sort();
    let tab_width = indent.width();
    let mut new_lines = lines.clone();
    let mut deltas: std::collections::HashMap<usize, (usize, usize)> = std::collections::HashMap::new();
    for &i in &selected {
        let l = &mut new_lines[i];
        let bytes = l.text.as_bytes();
        let (at, remove) = if bytes.first() == Some(&b'\t') { (0usize, 1usize) }
            else {
                let mut n = 0usize;
                while n < tab_width && bytes.get(n) == Some(&b' ') { n += 1; }
                (0usize, n)
            };
        if remove > 0 {
            l.text.replace_range(at..at + remove, "");
            deltas.insert(i, (at, remove));
        }
    }
    if deltas.is_empty() { return (text.to_owned(), carets.to_vec()); }
    normalize_lines(&mut new_lines, eol);
    let new_starts = line_starts(&new_lines);
    let out = carets.iter().map(|c| {
        let map = |pos: usize| {
            let (line, col) = locate(&lines, &starts, pos);
            let col = match deltas.get(&line) {
                Some(&(at, remove)) if col > at => if col <= at + remove { at } else { col - remove },
                _ => col,
            };
            caret_at(&new_lines, &new_starts, line, col)
        };
        Caret::selection(map(c.anchor), map(c.focus))
    }).collect();
    (join_lines(&new_lines), out)
}

pub fn indent_selection(text: &str, carets: &[Caret], indent: Indent) -> (String, Vec<Caret>) {
    apply_line_prefix(text, carets, indent, true)
}

/// Tab at the carets, VS Code style: an empty caret or a same-line selection inserts to the next
/// tab stop (one tab character with tab indentation; a same-line selection is replaced), while a
/// selection spanning lines indents those lines. Every caret acts independently.
pub fn indent_tab(text: &str, carets: &[Caret], indent: Indent) -> (String, Vec<Caret>) {
    let lines = split_lines(text);
    let starts = line_starts(&lines);
    let unit = indent.unit();
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut line_inserts: Vec<usize> = Vec::new();
    for c in carets {
        let (a, b) = c.range();
        let (la, col_a) = locate(&lines, &starts, a);
        let (lb, col_b) = locate(&lines, &starts, b);
        if b > a && lb > la {
            let end = if col_b == 0 { lb - 1 } else { lb };
            for i in la..=end {
                if !line_inserts.contains(&i) { line_inserts.push(i); }
            }
            continue;
        }
        let insert = match indent {
            Indent::Tabs => unit.clone(),
            Indent::Spaces(_) => {
                let tab_w = indent.width();
                let mut col = 0usize;
                for ch in lines[la].text[..col_a.min(lines[la].text.len())].chars() {
                    if ch == '\t' { col += tab_w - (col % tab_w); } else { col += 1; }
                }
                " ".repeat(tab_w - (col % tab_w))
            }
        };
        edits.push((a, b, insert));
    }
    for i in line_inserts { edits.push((starts[i], starts[i], unit.clone())); }
    if edits.is_empty() { return (text.to_owned(), carets.to_vec()); }
    edits.sort_by_key(|e| (e.0, e.1));
    let map = |pos: usize| -> usize {
        let mut delta = 0isize;
        for (s, e, ins) in &edits {
            if pos < *s { break; }
            if s == e {
                delta += ins.len() as isize;
            } else if pos < *e {
                return (*s as isize + delta + ins.len() as isize).max(0) as usize;
            } else {
                delta += ins.len() as isize - (*e - *s) as isize;
            }
        }
        (pos as isize + delta).max(0) as usize
    };
    let out = carets.iter().map(|c| Caret::selection(map(c.anchor), map(c.focus))).collect();
    let mut new_text = text.to_owned();
    for (s, e, ins) in edits.iter().rev() { new_text.replace_range(*s..*e, ins); }
    (new_text, out)
}

pub fn outdent_selection(text: &str, carets: &[Caret], indent: Indent) -> (String, Vec<Caret>) {
    apply_line_prefix(text, carets, indent, false)
}

// ----------------------------------------------------------------------------------- save format

/// Apply the two optional on-save settings: trim trailing spaces/tabs on every line and ensure a
/// final newline (using the file's line ending). Both default off and leave the text untouched.
pub fn format_on_save(text: &str, trim_trailing: bool, final_newline: bool) -> String {
    if !trim_trailing && !final_newline { return text.to_owned(); }
    let mut lines = split_lines(text);
    if trim_trailing {
        for l in &mut lines {
            let trimmed = l.text.trim_end_matches([' ', '\t']);
            l.text = trimmed.to_owned();
        }
    }
    let mut out = join_lines(&lines);
    if final_newline && !out.is_empty() && !out.ends_with('\n') {
        out.push_str(preferred_eol(text));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caret(a: usize) -> Caret { Caret::caret(a) }
    fn sel(a: usize, b: usize) -> Caret { Caret::selection(a, b) }

    #[test]
    fn find_matches_honours_case_regex_and_whole_word() {
        let t = "Foo foo food foo!";
        let literal = FindOptions::literal(false);
        assert_eq!(find_matches(t, "foo", literal).unwrap(), [(0, 3), (4, 7), (8, 11), (13, 16)]);
        assert_eq!(find_matches(t, "foo", FindOptions::literal(true)).unwrap(), [(4, 7), (8, 11), (13, 16)]);
        assert_eq!(find_matches(t, "foo", FindOptions { case_sensitive: false, regex: false, whole_word: true }).unwrap(), [(0, 3), (4, 7), (13, 16)]);
        assert_eq!(find_matches("a1 a22 b", r"a\d+", FindOptions { regex: true, ..FindOptions::literal(true) }).unwrap(), [(0, 2), (3, 6)]);
        assert_eq!(find_matches("héllo héllo", "héllo", FindOptions::literal(true)).unwrap(), [(0, 6), (7, 13)]);
        assert!(find_matches("x", "", FindOptions::default()).unwrap().is_empty());
    }

    #[test]
    fn an_invalid_regex_is_reported_quietly_as_an_error() {
        assert!(find_matches("abc", "(", FindOptions { regex: true, ..Default::default() }).is_err());
        assert!(find_matches("abc", "(", FindOptions::default()).is_ok(), "literal text never fails");
        assert!(replace_all_matches("abc", "[", "x", FindOptions { regex: true, ..Default::default() }).is_err());
    }

    #[test]
    fn replace_all_honours_all_options_and_capture_groups() {
        let opts = FindOptions { regex: true, case_sensitive: true, whole_word: false };
        assert_eq!(replace_all_matches("ab12 cd34", r"([a-z]+)(\d+)", "$2-$1", opts).unwrap(), ("12-ab 34-cd".to_owned(), 2));
        assert_eq!(replace_all_matches("foo food", r"f(o+)", "$1X", opts).unwrap(), ("ooX ooXd".to_owned(), 2));
        let literal = FindOptions::literal(false);
        assert_eq!(replace_all_matches("foo foo!", "foo", "$1", literal).unwrap(), ("$1 $1!".to_owned(), 2));
        let word = FindOptions { case_sensitive: false, regex: false, whole_word: true };
        assert_eq!(replace_all_matches("foo food FOO", "foo", "x", word).unwrap(), ("x food x".to_owned(), 2));
        assert_eq!(replace_all_matches("a\r\nb", "b", "c", literal).unwrap(), ("a\r\nc".to_owned(), 1));
    }

    #[test]
    fn replace_nth_picks_the_requested_match_and_reports_its_range() {
        let opts = FindOptions::literal(false);
        let (t, range) = replace_nth_matches("a b a b", "b", "X", opts, 1).unwrap();
        assert_eq!(t, "a b a X");
        assert_eq!(range, Some((6, 7)));
        let (t, range) = replace_nth_matches("a b", "z", "X", opts, 0).unwrap();
        assert_eq!((t.as_str(), range), ("a b", None));
        let (t, range) = replace_nth_matches("héllo", "héllo", "x", opts, 0).unwrap();
        assert_eq!((t.as_str(), range), ("x", Some((0, 1))));
    }

    #[test]
    fn line_move_swaps_selected_lines_and_preserves_crlf_and_unicode() {
        let text = "one\r\ntwo\r\nthree\r\n";
        let (t, c) = move_lines_up(text, &[caret(5)]); // caret on "two" (after one\r\n)
        assert_eq!(t, "two\r\none\r\nthree\r\n");
        assert_eq!(c, [caret(0)], "caret follows its line");
        let (t, c) = move_lines_down("one\r\ntwo\r\nthree\r\n", &[caret(5)]);
        assert_eq!(t, "one\r\nthree\r\ntwo\r\n");
        assert_eq!(c, [caret(12)]);
        // First line up and last real line down (no trailing newline) are no-ops.
        assert_eq!(move_lines_up("a\nb", &[caret(0)]), ("a\nb".to_owned(), vec![caret(0)]));
        assert_eq!(move_lines_down("a\nb", &[caret(2)]), ("a\nb".to_owned(), vec![caret(2)]));
        // Unicode column is preserved and emoji bytes are not split.
        let text = "é😀\nsecond";
        let (t, c) = move_lines_down(text, &[caret("é😀".len())]);
        assert_eq!(t, "second\né😀");
        assert_eq!(c, [caret("second\n".len() + "é😀".len())]);
        // Multi-line selection moves as one block, CRLF intact.
        let (t, _) = move_lines_down("a\r\nb\r\nc\r\n", &[sel(0, 5)]);
        assert_eq!(t, "c\r\na\r\nb\r\n");
    }

    #[test]
    fn line_move_handles_multiple_carets() {
        let text = "a\nb\nc\nd\n";
        let (t, c) = move_lines_down(text, &[caret(0), caret(4)]); // lines a and c
        assert_eq!(t, "b\na\nd\nc\n");
        assert_eq!(c, [caret(2), caret(6)]);
        let (t, _) = move_lines_up(text, &[caret(2), caret(6)]); // lines b and d -> b up to 0; d up to 2
        assert_eq!(t, "b\na\nd\nc\n");
    }

    #[test]
    fn duplicate_lines_copies_down_and_up_and_follows_the_copy() {
        let (t, c) = duplicate_lines_down("a\nb\n", &[caret(2)]);
        assert_eq!(t, "a\nb\nb\n");
        assert_eq!(c, [caret(4)]);
        let (t, c) = duplicate_lines_up("a\nb\n", &[caret(2)]);
        assert_eq!(t, "a\nb\nb\n");
        assert_eq!(c, [caret(2)], "caret moves to the copy above");
        let (t, _) = duplicate_lines_down("a\r\nb", &[caret(0)]);
        assert_eq!(t, "a\r\na\r\nb");
        let (t, _) = duplicate_lines_down("a\nb", &[caret(2)]);
        assert_eq!(t, "a\nb\nb");
        // Multi-line selection duplicates as one block.
        let (t, _) = duplicate_lines_down("a\nb\nc\n", &[sel(0, 3)]);
        assert_eq!(t, "a\nb\na\nb\nc\n");
        // Two carets on different lines duplicate each line.
        let (t, _) = duplicate_lines_down("a\nb\nc\n", &[caret(0), caret(2)]);
        assert_eq!(t, "a\na\nb\nb\nc\n");
    }

    #[test]
    fn next_occurrence_selects_word_then_adds_uncovered_matches() {
        let text = "foo bar foo foo";
        let one = next_occurrence(text, &[caret(1)]);
        assert_eq!(one, [sel(0, 3)]);
        let two = next_occurrence(text, &one);
        assert_eq!(two, [sel(0, 3), sel(8, 11)]);
        let three = next_occurrence(text, &two);
        assert_eq!(three, [sel(0, 3), sel(8, 11), sel(12, 15)]);
        let wrapped = next_occurrence("foo x foo", &[sel(6, 9)]);
        assert_eq!(wrapped, [sel(6, 9), sel(0, 3)]);
        // Unicode word and bytes.
        let text = "héllo world héllo";
        let one = next_occurrence(text, &[caret(2)]);
        assert_eq!(one, [sel(0, 6)]);
        let two = next_occurrence(text, &one);
        assert_eq!(two.last(), Some(&sel(13, 19)));
        // No word under punctuation: unchanged.
        assert_eq!(next_occurrence("... ...", &[caret(1)]), [caret(1)]);
    }

    #[test]
    fn toggle_comment_uses_line_comments_per_language_and_preserves_crlf() {
        let t = "fn a() {\r\n    let x = 1;\r\n}\r\n";
        let (c, carets) = toggle_comment(t, &[caret(3)], Some("rust"));
        assert_eq!(c, "// fn a() {\r\n    let x = 1;\r\n}\r\n");
        assert_eq!(carets, [caret(6)], "caret shifts past inserted prefix");
        let (u, _) = toggle_comment(&c, &[caret(6)], Some("rust"));
        assert_eq!(u, t);
        // Selection across lines comments each and indentation stays.
        let (c, _) = toggle_comment("a\n  b\n", &[sel(0, 5)], Some("python"));
        assert_eq!(c, "# a\n  # b\n");
        let (c, _) = toggle_comment("SELECT 1;", &[caret(2)], Some("sql"));
        assert_eq!(c, "-- SELECT 1;");
        let (u, _) = toggle_comment("# a\n  # b\n", &[sel(0, 8)], Some("python"));
        assert_eq!(u, "a\n  b\n");
        // Multi-caret on two lines comments both.
        let (c, _) = toggle_comment("one\ntwo\n", &[caret(0), caret(4)], Some("rust"));
        assert_eq!(c, "// one\n// two\n");
    }

    #[test]
    fn toggle_comment_uses_block_comments_for_html_and_css() {
        let (c, carets) = toggle_comment("body { color: red; }", &[sel(0, 19)], Some("css"));
        assert_eq!(c, "/* body { color: red; } */");
        assert_eq!(carets, [sel(3, 22)]);
        let (u, _) = toggle_comment(&c, &[carets[0]], Some("css"));
        assert_eq!(u, "body { color: red; }");
        let (c, _) = toggle_comment("<div>x</div>", &[caret(1)], Some("html"));
        assert_eq!(c, "<!-- <div>x</div> -->");
        let (u, _) = toggle_comment(&c, &[caret(1)], Some("html"));
        assert_eq!(u, "<div>x</div>");
    }

    #[test]
    fn indent_and_outdent_selection_preserve_crlf_and_multi_caret() {
        let t = "a\r\nb\r\n";
        let (i, c) = indent_selection(t, &[sel(0, 4)], Indent::Spaces(2));
        assert_eq!(i, "  a\r\n  b\r\n");
        assert_eq!(c, [sel(2, 8)]);
        let (o, _) = outdent_selection(&i, &[sel(2, 8)], Indent::Spaces(2));
        assert_eq!(o, t);
        let (i, _) = indent_selection("a\n\tb\n", &[caret(0), caret(2)], Indent::Tabs);
        assert_eq!(i, "\ta\n\t\tb\n");
        let (o, _) = outdent_selection("\ta\n\t\tb\n", &[sel(0, 6)], Indent::Tabs);
        assert_eq!(o, "a\n\tb\n");
        // Collapsed caret at line start indents that line; mid-line inserts at the caret.
        let (i, _) = indent_selection("foo", &[caret(0)], Indent::Spaces(4));
        assert_eq!(i, "    foo");
        let (i, _) = indent_selection("foo", &[caret(1)], Indent::Spaces(4));
        assert_eq!(i, "f    oo");
        // Outdent removes at most the unit from a line with fewer spaces.
        assert_eq!(outdent_selection(" a", &[caret(1)], Indent::Spaces(4)).0, "a");
    }

    #[test]
    fn indent_tab_inserts_to_the_tab_stop_at_each_caret() {
        // Empty carets advance to the next stop from the caret's visual column.
        assert_eq!(indent_tab("foo", &[caret(0)], Indent::Spaces(4)).0, "    foo");
        assert_eq!(indent_tab("foo", &[caret(1)], Indent::Spaces(4)).0, "f   oo");
        assert_eq!(indent_tab("  foo", &[caret(1)], Indent::Spaces(4)), ("     foo".to_owned(), vec![caret(4)]));
        assert_eq!(indent_tab("foo", &[caret(1)], Indent::Tabs).0, "f\too");
        // A same-line selection is replaced to the next stop from its start.
        assert_eq!(indent_tab("foo bar", &[sel(0, 3)], Indent::Spaces(4)), ("     bar".to_owned(), vec![sel(4, 4)]));
        assert_eq!(indent_tab("  let a", &[sel(2, 5)], Indent::Spaces(4)), ("     a".to_owned(), vec![sel(4, 4)]));
        // A selection spanning lines indents those lines.
        assert_eq!(indent_tab("a\nb\n", &[sel(0, 3)], Indent::Spaces(2)).0, "  a\n  b\n");
        // Every caret acts independently, including a caret in leading whitespace.
        let (t, c) = indent_tab("  a\n  b", &[caret(1), caret(5)], Indent::Spaces(4));
        assert_eq!(t, "     a\n     b");
        assert_eq!(c, [caret(4), caret(11)]);
        // Outdent removes from each caret's line.
        assert_eq!(outdent_selection("  a\n  b", &[caret(1), caret(5)], Indent::Spaces(4)).0, "a\nb");
    }

    #[test]
    fn save_formatting_trims_trailing_whitespace_and_ensures_a_final_newline() {
        assert_eq!(format_on_save("a  \r\nb\t\r\n", false, false), "a  \r\nb\t\r\n");
        assert_eq!(format_on_save("a  \r\nb\t\r\n", true, false), "a\r\nb\r\n");
        assert_eq!(format_on_save("a\nb", true, true), "a\nb\n");
        assert_eq!(format_on_save("a\r\nb", false, true), "a\r\nb\r\n");
        assert_eq!(format_on_save("a  \r\nb  ", true, true), "a\r\nb\r\n");
        assert_eq!(format_on_save("", true, true), "");
        assert_eq!(format_on_save("héllo  \n", true, true), "héllo\n");
    }

    #[test]
    fn indentation_is_detected_from_content() {
        assert_eq!(detect_indentation("if x {\n    a();\n}"), Some(Indent::Spaces(4)));
        assert_eq!(detect_indentation("if x {\n  a();\n  if y {\n    b();\n  }\n}"), Some(Indent::Spaces(2)));
        assert_eq!(detect_indentation("a\n\tb\n\t\tc"), Some(Indent::Tabs));
        assert_eq!(detect_indentation("no indentation here\nplain"), None);
        assert_eq!(detect_indentation("a\r\n    b\r\n"), Some(Indent::Spaces(4)));
    }
}
