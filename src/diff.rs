//! Pure diff model for Rune's shared diff viewer: a line diff from two texts or a unified patch,
//! word-level highlights with a similarity cut-off, collapsed unchanged regions, change numbering
//! and multi-edit grouping. No UI, so it is tested here.

use serde_json::Value;

/// Below this fraction of shared characters a changed line pair is shown as two changed lines,
/// not as confetti of matching punctuation.
pub const WORD_SIMILARITY: f32 = 0.5;
/// Unchanged context lines kept beside a change before a region is collapsed.
pub const COLLAPSE_KEEP: usize = 3;
/// How many lines one up/down expansion step reveals.
pub const EXPAND_STEP: usize = 20;
/// Insertions plus deletions above which a full two-text line diff degrades instead of searching
/// further. Ordinary edits stay far below this; a rewritten file falls back to a region block (or
/// to Git's own hunks for a Git diff).
pub const MAX_LINE_EDIT_DISTANCE: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind { Ctx, Add, Del }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WordPart {
    pub text: String,
    pub changed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    pub old_no: Option<usize>,
    pub new_no: Option<usize>,
    pub text: String,
    pub words: Vec<WordPart>,
    /// One-based change block number; `None` on unchanged context.
    pub change: Option<usize>,
    /// Zero-based line number in the original unified diff text, counted by splitting on `\n`
    /// (headers and hunk headers occupy numbers too). `None` for diffs built from two texts.
    pub diff_line: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffArea { Staged, Unstaged }

impl DiffArea {
    pub fn as_str(self) -> &'static str { match self { DiffArea::Staged => "staged", DiffArea::Unstaged => "unstaged" } }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    /// The stored `@@ … @@` header, or `None` for a full-file diff.
    pub label: Option<String>,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    /// "Staged", "Unstaged", or "Edit N" when a file was edited several times.
    pub label: Option<String>,
    pub hunks: Vec<Hunk>,
    /// True when the whole file's two texts were diffed and unchanged regions can be expanded.
    pub full: bool,
    /// Honest reason when only stored hunks or no text are available.
    pub note: Option<String>,
    /// Git diff id (`sha256:…`) of this section's complete diff text; line actions send it back.
    pub diff_id: Option<String>,
    /// The index side this Git section applies to, if any.
    pub area: Option<DiffArea>,
    /// True when the stored diff text was truncated: line actions are not offered.
    pub clipped: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub old_path: Option<String>,
    pub added: usize,
    pub removed: usize,
    pub sections: Vec<Section>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct DiffDoc {
    pub title: String,
    pub files: Vec<FileDiff>,
    pub added: usize,
    pub removed: usize,
    pub changes: usize,
    pub note: Option<String>,
}

/// One side of a Git file read (`GET /api/project/{id}/git/file`): text, or why it is unavailable.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct FileText {
    pub exists: bool,
    pub text: Option<String>,
    pub reason: Option<String>,
}

impl FileText {
    pub fn missing() -> Self { FileText { exists: false, text: None, reason: None } }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TokClass { Word, Space, Punct }

fn class(c: char) -> TokClass {
    if c.is_alphanumeric() || c == '_' { TokClass::Word } else if c.is_whitespace() { TokClass::Space } else { TokClass::Punct }
}

fn tokenize(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut kind = TokClass::Punct;
    for (i, c) in s.char_indices() {
        let k = class(c);
        if k == TokClass::Punct {
            if let Some(st) = start.take() { out.push(&s[st..i]); }
            out.push(&s[i..i + c.len_utf8()]);
            continue;
        }
        if start.is_some() && k != kind {
            out.push(&s[start.take().unwrap()..i]);
        }
        if start.is_none() { start = Some(i); kind = k; }
    }
    if let Some(st) = start { out.push(&s[st..]); }
    out
}

/// Word-level diff of one removed line against its paired added line. Unicode safe; whitespace runs
/// are tokens so whitespace-only changes highlight just the whitespace; unrelated lines fall back
/// to whole-line marks at [`WORD_SIMILARITY`].
pub fn word_diff(old: &str, new: &str) -> (Vec<WordPart>, Vec<WordPart>) {
    let whole = |s: &str| if s.is_empty() { Vec::new() } else { vec![WordPart { text: s.to_owned(), changed: true }] };
    if old == new { return (vec![WordPart { text: old.to_owned(), changed: false }], vec![WordPart { text: new.to_owned(), changed: false }]); }
    if old.is_empty() || new.is_empty() { return (whole(old), whole(new)); }
    let a = tokenize(old);
    let b = tokenize(new);
    if a.len().saturating_mul(b.len()) > 4_000_000 { return (whole(old), whole(new)); }
    let (n, m) = (a.len(), b.len());
    let mut lcs = vec![0u32; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[at(i, j)] = if a[i] == b[j] { lcs[at(i + 1, j + 1)] + 1 } else { lcs[at(i + 1, j)].max(lcs[at(i, j + 1)]) };
        }
    }
    let mut left: Vec<WordPart> = Vec::new();
    let mut right: Vec<WordPart> = Vec::new();
    let mut same_chars = 0usize;
    let push = |parts: &mut Vec<WordPart>, text: &str, changed: bool| {
        if text.is_empty() { return; }
        if let Some(last) = parts.last_mut().filter(|p| p.changed == changed) { last.text.push_str(text); }
        else { parts.push(WordPart { text: text.to_owned(), changed }); }
    };
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            same_chars += a[i].chars().count();
            push(&mut left, a[i], false);
            push(&mut right, b[j], false);
            i += 1; j += 1;
        } else if lcs[at(i + 1, j)] >= lcs[at(i, j + 1)] {
            push(&mut left, a[i], true);
            i += 1;
        } else {
            push(&mut right, b[j], true);
            j += 1;
        }
    }
    while i < n { push(&mut left, a[i], true); i += 1; }
    while j < m { push(&mut right, b[j], true); j += 1; }
    let longest = old.chars().count().max(new.chars().count()).max(1);
    if (same_chars as f32 / longest as f32) < WORD_SIMILARITY { return (whole(old), whole(new)); }
    (left, right)
}

/// Text split into logical lines: CRLF normalised, one trailing newline dropped, an empty text has
/// no lines. A file without a trailing newline therefore yields the same lines as one with it.
pub fn split_text(text: &str) -> Vec<String> {
    if text.is_empty() { return Vec::new(); }
    let normalized = text.replace("\r\n", "\n");
    let body = normalized.strip_suffix('\n').unwrap_or(&normalized);
    body.split('\n').map(str::to_owned).collect()
}

fn pair_words(lines: &mut [DiffLine]) {
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind == LineKind::Ctx { i += 1; continue; }
        let start = i;
        while i < lines.len() && lines[i].kind != LineKind::Ctx { i += 1; }
        let dels: Vec<usize> = (start..i).filter(|k| lines[*k].kind == LineKind::Del).collect();
        let adds: Vec<usize> = (start..i).filter(|k| lines[*k].kind == LineKind::Add).collect();
        for k in 0..dels.len().min(adds.len()) {
            let (dl, al) = (dels[k], adds[k]);
            let (left, right) = word_diff(&lines[dl].text, &lines[al].text);
            lines[dl].words = left;
            lines[al].words = right;
        }
    }
}

/// A line diff and whether the differing region exceeded [`MAX_LINE_EDIT_DISTANCE`] and was shown
/// as one replacement block (after trimming the common prefix and suffix).
#[derive(Clone, Debug)]
pub struct LineDiff {
    pub lines: Vec<DiffLine>,
    pub bounded: bool,
}

#[derive(Clone, Copy, Debug)]
enum Step { Ctx(usize, usize), Del(usize), Add(usize) }

/// Myers O(ND) difference of two line slices, bounded at `max_d` edits. Returns `None` when the
/// minimal edit distance exceeds the bound. The trace keeps only each shell's diagonal band, so
/// memory is O(D²) and the search is O((N+M)·D) at worst.
fn myers(a: &[String], b: &[String], max_d: usize) -> Option<Vec<Step>> {
    let (n, m) = (a.len(), b.len());
    let max_d = max_d.min(n + m);
    let off = max_d as isize + 1;
    let mut v = vec![0i32; 2 * max_d + 3];
    let idx = |k: isize| (off + k) as usize;
    let mut trace: Vec<Vec<i32>> = Vec::new();
    let mut found = None;
    for d in 0..=max_d {
        let di = d as isize;
        for k in (-di..=di).step_by(2) {
            let x0 = if k == -di || (k != di && v[idx(k - 1)] < v[idx(k + 1)]) {
                v[idx(k + 1)] as usize
            } else {
                v[idx(k - 1)] as usize + 1
            };
            let mut x = x0;
            let mut y = x as isize - k;
            while x < n && y >= 0 && (y as usize) < m && a[x] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[idx(k)] = x as i32;
            if x >= n && y >= m as isize && x <= n {
                found = Some(d);
                break;
            }
        }
        let lo = (off - di) as usize;
        let hi = (off + di) as usize;
        trace.push(v[lo..=hi].to_vec());
        if found.is_some() { break; }
    }
    let total = found?;
    let mut rev = Vec::with_capacity(n + m);
    let (mut x, mut y) = (n as isize, m as isize);
    for d in (0..=total).rev() {
        let band = &trace[d];
        let di = d as isize;
        let get = |k: isize| band[(k + di) as usize] as isize;
        let k = x - y;
        let prev_k = if d == 0 {
            0
        } else if k == -di || (k != di && get(k - 1) < get(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = if d == 0 { 0 } else { get(prev_k) };
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            rev.push(Step::Ctx(x as usize, y as usize));
        }
        if d > 0 {
            if x == prev_x {
                y -= 1;
                rev.push(Step::Add(y as usize));
            } else {
                x -= 1;
                rev.push(Step::Del(x as usize));
            }
        }
        x = prev_x;
        y = prev_y;
    }
    rev.reverse();
    Some(rev)
}

fn context_line(old_no: usize, new_no: usize, text: String) -> DiffLine {
    DiffLine { kind: LineKind::Ctx, old_no: Some(old_no), new_no: Some(new_no), text, words: Vec::new(), change: None, diff_line: None }
}

fn flush_block(out: &mut Vec<DiffLine>, a: &[String], b: &[String], p: usize, dels: &mut Vec<usize>, adds: &mut Vec<usize>) {
    for ix in dels.drain(..) {
        out.push(DiffLine { kind: LineKind::Del, old_no: Some(p + ix + 1), new_no: None, text: a[p + ix].clone(), words: Vec::new(), change: None, diff_line: None });
    }
    for iy in adds.drain(..) {
        out.push(DiffLine { kind: LineKind::Add, old_no: None, new_no: Some(p + iy + 1), text: b[p + iy].clone(), words: Vec::new(), change: None, diff_line: None });
    }
}

fn lines_with_context(a: &[String], b: &[String], p: usize, suffix: usize, steps: Option<&[Step]>) -> Vec<DiffLine> {
    let (n, m) = (a.len(), b.len());
    let mut out = Vec::new();
    for i in 0..p { out.push(context_line(i + 1, i + 1, a[i].clone())); }
    let mut dels = Vec::new();
    let mut adds = Vec::new();
    if let Some(steps) = steps {
        for step in steps {
            match *step {
                Step::Ctx(ix, iy) => {
                    flush_block(&mut out, a, b, p, &mut dels, &mut adds);
                    out.push(context_line(p + ix + 1, p + iy + 1, a[p + ix].clone()));
                }
                Step::Del(ix) => dels.push(ix),
                Step::Add(iy) => adds.push(iy),
            }
        }
    } else {
        for ix in 0..(n - p - suffix) { dels.push(ix); }
        for iy in 0..(m - p - suffix) { adds.push(iy); }
    }
    flush_block(&mut out, a, b, p, &mut dels, &mut adds);
    for j in 0..suffix {
        out.push(context_line(n - suffix + j + 1, m - suffix + j + 1, a[n - suffix + j].clone()));
    }
    out
}

/// Line diff of two texts: common prefix/suffix trimmed, then Myers O(ND) on the differing
/// region. When the edit distance exceeds [`MAX_LINE_EDIT_DISTANCE`] the region is shown as a
/// replacement block (`bounded = true`) instead of searching further; the untouched prefix and
/// suffix stay context.
pub fn line_diff_bounded(old: &str, new: &str) -> LineDiff {
    let a = split_text(old);
    let b = split_text(new);
    let (n, m) = (a.len(), b.len());
    let mut p = 0;
    while p < n && p < m && a[p] == b[p] { p += 1; }
    let mut suffix = 0;
    while suffix < n - p && suffix < m - p && a[n - 1 - suffix] == b[m - 1 - suffix] { suffix += 1; }
    let (mid_a, mid_b) = (&a[p..n - suffix], &b[p..m - suffix]);
    let (steps, bounded) = if mid_a.is_empty() && mid_b.is_empty() {
        (Some(Vec::new()), false)
    } else if mid_a.is_empty() {
        (Some((0..mid_b.len()).map(Step::Add).collect()), false)
    } else if mid_b.is_empty() {
        (Some((0..mid_a.len()).map(Step::Del).collect()), false)
    } else {
        match myers(mid_a, mid_b, MAX_LINE_EDIT_DISTANCE) {
            Some(steps) => (Some(steps), false),
            None => (None, true),
        }
    };
    let mut lines = lines_with_context(&a, &b, p, suffix, steps.as_deref());
    if !bounded { pair_words(&mut lines); }
    LineDiff { lines, bounded }
}

/// Line diff of two texts for rendering. A region larger than the edit-distance bound is kept as
/// one replacement block rather than a whole-file phantom change.
pub fn line_diff(old: &str, new: &str) -> Vec<DiffLine> {
    line_diff_bounded(old, new).lines
}

fn parse_hunk_numbers(line: &str) -> (Option<usize>, Option<usize>) {
    let Some(rest) = line.strip_prefix("@@ ") else { return (None, None) };
    let mut parts = rest.split_whitespace();
    let old_no = parts.next().and_then(|s| s.strip_prefix('-')).and_then(|s| s.split(',').next()).and_then(|s| s.parse::<usize>().ok());
    let new_no = parts.next().and_then(|s| s.strip_prefix('+')).and_then(|s| s.split(',').next()).and_then(|s| s.parse::<usize>().ok());
    (old_no, new_no)
}

fn full_section(label: Option<&str>, old: &str, new: &str) -> Section {
    let diff = line_diff_bounded(old, new);
    let note = diff.bounded.then(|| "the texts differ too much for a line-by-line diff; showing the differing region as a block".to_owned());
    Section { label: label.map(str::to_owned), hunks: vec![Hunk { label: None, lines: diff.lines }], full: true, note, diff_id: None, area: None, clipped: false }
}

fn git_full_section(label: Option<&str>, old: &str, new: &str) -> Option<Section> {
    let diff = line_diff_bounded(old, new);
    (!diff.bounded).then(|| Section { label: label.map(str::to_owned), hunks: vec![Hunk { label: None, lines: diff.lines }], full: true, note: None, diff_id: None, area: None, clipped: false })
}

/// The old-side text a full section's lines were diffed from (context and deleted lines in order).
/// Editing a full section's right side needs it to re-diff after each edit without the distant Git
/// texts; the new side is the working buffer. Missing trailing newline and CRLF do not matter to a
/// line diff, which normalizes both.
pub fn old_text_from_section(section: &Section) -> String {
    let mut out = String::new();
    for hunk in &section.hunks {
        for line in &hunk.lines {
            if matches!(line.kind, LineKind::Ctx | LineKind::Del) {
                out.push_str(&line.text);
                out.push('\n');
            }
        }
    }
    out
}

/// Recompute one full section from two whole texts (a working-copy edit in a diff tab) and
/// re-total the document's counts and change numbers. Other sections and the title stay.
pub fn refresh_full_section(doc: &mut DiffDoc, fi: usize, si: usize, old: &str, new: &str) {
    let Some(file) = doc.files.get_mut(fi) else { return };
    let Some(section) = file.sections.get_mut(si) else { return };
    if !section.full { return; }
    let label = section.label.clone();
    let (diff_id, area, clipped) = (section.diff_id.clone(), section.area, section.clipped);
    *section = full_section(label.as_deref(), old, new);
    section.diff_id = diff_id;
    section.area = area;
    section.clipped = clipped;
    finalize(doc);
}

/// Number every changed block across the document and total added/removed lines.
fn finalize(doc: &mut DiffDoc) {
    let mut change = 0usize;
    doc.added = 0;
    doc.removed = 0;
    for file in &mut doc.files {
        let (mut add, mut del) = (0usize, 0usize);
        for section in &mut file.sections {
            for hunk in &mut section.hunks {
                let mut in_change = false;
                for line in &mut hunk.lines {
                    match line.kind {
                        LineKind::Ctx => { line.change = None; in_change = false; }
                        LineKind::Add | LineKind::Del => {
                            if !in_change { change += 1; in_change = true; }
                            line.change = Some(change);
                            if line.kind == LineKind::Add { add += 1; } else { del += 1; }
                        }
                    }
                }
            }
        }
        file.added = add;
        file.removed = del;
        doc.added += add;
        doc.removed += del;
    }
    doc.changes = change;
}

struct Parser {
    files: Vec<FileDiff>,
    file: Option<usize>,
    section: Option<usize>,
    hunk: Option<usize>,
    in_hunk: bool,
    binary: bool,
    old_no: Option<usize>,
    new_no: Option<usize>,
}

impl Parser {
    fn new() -> Self {
        Parser { files: Vec::new(), file: None, section: None, hunk: None, in_hunk: false, binary: false, old_no: None, new_no: None }
    }
    fn start_file(&mut self, path: String, old_path: Option<String>) {
        self.files.push(FileDiff { path, old_path, added: 0, removed: 0, sections: Vec::new(), note: None });
        self.file = Some(self.files.len() - 1);
        self.section = None;
        self.hunk = None;
        self.in_hunk = false;
        self.binary = false;
    }
    fn ensure_file(&mut self, default_path: Option<&str>) {
        if self.file.is_none() { self.start_file(default_path.unwrap_or("diff").to_owned(), None); }
    }
    fn ensure_section(&mut self) {
        if self.section.is_none() {
            let fi = self.file.expect("file ensured");
            let exists = self.files[fi].sections.iter().position(|s| !s.full);
            if let Some(ix) = exists { self.section = Some(ix); }
            else {
                self.files[fi].sections.push(Section { label: None, hunks: Vec::new(), full: false, note: None, diff_id: None, area: None, clipped: false });
                self.section = Some(self.files[fi].sections.len() - 1);
            }
        }
    }
    fn current_lines(&mut self) -> &mut Vec<DiffLine> {
        self.ensure_section();
        let fi = self.file.expect("file ensured");
        let si = self.section.expect("section ensured");
        if self.hunk.is_none() {
            self.files[fi].sections[si].hunks.push(Hunk { label: None, lines: Vec::new() });
            self.hunk = Some(self.files[fi].sections[si].hunks.len() - 1);
        }
        let hi = self.hunk.unwrap();
        &mut self.files[fi].sections[si].hunks[hi].lines
    }
}

/// Parse a unified diff (or `apply_patch` text) into files, sections and hunks. Plumbing lines
/// (`index …`, `diff --git`, `---`/`+++`, modes, similarity) never become rows; renames keep the
/// old path; binary patches become a note.
pub fn parse_patch(text: &str, default_path: Option<&str>) -> DiffDoc {
    let title = default_path.unwrap_or("Diff").to_owned();
    let mut p = Parser::new();
    for (diff_line, line) in text.lines().enumerate() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let (a, b) = match rest.rsplit_once(" b/") {
                Some((a, b)) => (a.trim_start_matches("a/").to_owned(), b.to_owned()),
                None => (rest.to_owned(), rest.to_owned()),
            };
            let old = (a != b).then_some(a);
            p.start_file(b, old);
            continue;
        }
        if let Some(path) = line.strip_prefix("*** Update File: ") {
            p.start_file(path.trim().to_owned(), None);
            continue;
        }
        if let Some(path) = line.strip_prefix("*** Add File: ").or_else(|| line.strip_prefix("*** Delete File: ")) {
            p.start_file(path.trim().to_owned(), None);
            p.in_hunk = true;
            continue;
        }
        if line.starts_with("*** ") { continue; }
        if p.binary { continue; }
        if let Some(path) = line.strip_prefix("rename to ") {
            if let Some(f) = p.file { p.files[f].path = path.trim().to_owned(); }
            continue;
        }
        if let Some(path) = line.strip_prefix("rename from ") {
            if let Some(fi) = p.file && p.files[fi].old_path.is_none() { p.files[fi].old_path = Some(path.trim().to_owned()); }
            continue;
        }
        if line.starts_with("Binary files ") || line == "GIT binary patch" {
            if p.file.is_none() { p.start_file(default_path.unwrap_or("diff").to_owned(), None); }
            if let Some(f) = p.file { p.files[f].note = Some("Binary file".to_owned()); }
            p.binary = true;
            continue;
        }
        if line.starts_with("@@") {
            p.ensure_file(default_path);
            p.ensure_section();
            let (o, n) = parse_hunk_numbers(line);
            p.old_no = o;
            p.new_no = n;
            let fi = p.file.unwrap();
            let si = p.section.unwrap();
            p.files[fi].sections[si].hunks.push(Hunk { label: Some(line.to_owned()), lines: Vec::new() });
            p.hunk = Some(p.files[fi].sections[si].hunks.len() - 1);
            p.in_hunk = true;
            continue;
        }
        if !p.in_hunk { continue; }
        if line.starts_with('\\') { continue; }
        if let Some(rest) = line.strip_prefix('+') {
            let no = p.new_no;
            p.current_lines().push(DiffLine { kind: LineKind::Add, old_no: None, new_no: no, text: rest.to_owned(), words: Vec::new(), change: None, diff_line: Some(diff_line) });
            if let Some(n) = &mut p.new_no { *n += 1; }
        } else if let Some(rest) = line.strip_prefix('-') {
            let no = p.old_no;
            p.current_lines().push(DiffLine { kind: LineKind::Del, old_no: no, new_no: None, text: rest.to_owned(), words: Vec::new(), change: None, diff_line: Some(diff_line) });
            if let Some(o) = &mut p.old_no { *o += 1; }
        } else if let Some(rest) = line.strip_prefix(' ') {
            let (o, n) = (p.old_no, p.new_no);
            p.current_lines().push(DiffLine { kind: LineKind::Ctx, old_no: o, new_no: n, text: rest.to_owned(), words: Vec::new(), change: None, diff_line: Some(diff_line) });
            if let Some(o) = &mut p.old_no { *o += 1; }
            if let Some(n) = &mut p.new_no { *n += 1; }
        } else if line.is_empty() {
            let (o, n) = (p.old_no, p.new_no);
            p.current_lines().push(DiffLine { kind: LineKind::Ctx, old_no: o, new_no: n, text: String::new(), words: Vec::new(), change: None, diff_line: Some(diff_line) });
            if let Some(o) = &mut p.old_no { *o += 1; }
            if let Some(n) = &mut p.new_no { *n += 1; }
        }
    }
    for file in &mut p.files {
        for section in &mut file.sections {
            for hunk in &mut section.hunks { pair_words(&mut hunk.lines); }
        }
    }
    let mut doc = DiffDoc { title, files: p.files, ..Default::default() };
    finalize(&mut doc);
    doc
}

/// One file of a commit's patch, as a read-only document (the History tab).
pub fn commit_doc(title: String, path: &str, patch: &str, clipped: bool) -> DiffDoc {
    let mut doc = parse_patch(patch, Some(path));
    doc.title = title;
    if clipped { doc.note = Some("The diff is cut at 1 MiB.".to_owned()); }
    doc
}

/// A one-file document from two full texts (Rune's buffer diff and tests).
pub fn doc_from_texts(title: &str, path: &str, old: &str, new: &str, label: Option<&str>) -> DiffDoc {
    let section = full_section(label, old, new);
    let mut doc = DiffDoc {
        title: title.to_owned(),
        files: vec![FileDiff { path: path.to_owned(), old_path: None, added: 0, removed: 0, sections: vec![section], note: None }],
        ..Default::default()
    };
    finalize(&mut doc);
    doc
}

#[derive(Default)]
struct PatchInfo {
    new_file: bool,
    deleted_file: bool,
    rename: bool,
    binary: bool,
    clipped: bool,
}

fn patch_info(patch: &str) -> PatchInfo {
    let mut info = PatchInfo::default();
    for line in patch.lines() {
        if line.starts_with("new file mode") { info.new_file = true; }
        else if line.starts_with("deleted file mode") { info.deleted_file = true; }
        else if line.starts_with("rename from") || line.starts_with("rename to") || line.starts_with("similarity index") { info.rename = true; }
        else if line.starts_with("Binary files ") || line == "GIT binary patch" { info.binary = true; }
        else if line.contains("lines hidden") { info.clipped = true; }
        else if line.starts_with("diff --git ") {
            let rest = &line["diff --git ".len()..];
            if let Some((a, b)) = rest.rsplit_once(" b/") {
                if a.trim_start_matches("a/") != b { info.rename = true; }
            }
        }
    }
    info
}

fn patch_section(patch: &str, path: &str, label: &str, note: String) -> Section {
    let parsed = parse_patch(patch, Some(path));
    let mut hunks = Vec::new();
    for file in parsed.files {
        for section in file.sections { hunks.extend(section.hunks); }
    }
    Section { label: Some(label.to_owned()), hunks, full: false, note: Some(note), diff_id: None, area: None, clipped: false }
}

fn reason_text(reason: &Option<String>) -> String {
    match reason.as_deref() {
        Some("too_large") => "the file is larger than 1 MiB".to_owned(),
        Some("binary") => "the file is binary or not UTF-8".to_owned(),
        Some(other) if !other.is_empty() => other.to_owned(),
        _ => "the full file text is unavailable".to_owned(),
    }
}

/// The complete-diff ids and clipping flags from `GET /api/project/{id}/git/diff`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitDiffIds {
    pub staged_id: String,
    pub unstaged_id: String,
    pub staged_clipped: bool,
    pub unstaged_clipped: bool,
}

/// Copy the original diff-text line numbers from a stored patch onto a full two-text section.
/// Line numbers stay valid across collapsing, word highlights and side-by-side pairing because
/// they live on the line model itself.
fn map_patch_lines(section: &mut Section, patch: &str) {
    let parsed = parse_patch(patch, None);
    let mut source: Vec<(LineKind, Option<usize>, Option<usize>, String, usize)> = Vec::new();
    for file in parsed.files {
        for sec in file.sections {
            for hunk in sec.hunks {
                for line in hunk.lines {
                    if matches!(line.kind, LineKind::Add | LineKind::Del) {
                        if let Some(diff_line) = line.diff_line {
                            source.push((line.kind, line.old_no, line.new_no, line.text, diff_line));
                        }
                    }
                }
            }
        }
    }
    let mut used = vec![false; source.len()];
    let mut take = |pred: &dyn Fn(&(LineKind, Option<usize>, Option<usize>, String, usize)) -> bool| -> Option<usize> {
        let at = source.iter().enumerate().position(|(i, item)| !used[i] && pred(item))?;
        used[at] = true;
        Some(source[at].4)
    };
    for hunk in &mut section.hunks {
        for line in &mut hunk.lines {
            if line.diff_line.is_some() || !matches!(line.kind, LineKind::Add | LineKind::Del) { continue; }
            let (kind, old_no, new_no, text) = (line.kind, line.old_no, line.new_no, line.text.clone());
            line.diff_line = take(&|item| item.0 == kind && item.1 == old_no && item.2 == new_no && item.3 == text)
                .or_else(|| take(&|item| item.0 == kind && item.1 == old_no && item.2 == new_no))
                .or_else(|| take(&|item| item.0 == kind && item.3 == text));
        }
    }
}

/// Build one Git path's document from the stored staged/unstaged patches and the full texts at
/// HEAD, `:index` and the working file. Full two-sided diffs are used when both texts are readable;
/// renames, binaries, large files and missing texts fall back to the stored hunks with a reason.
pub fn git_doc(path: &str, staged_patch: &str, unstaged_patch: &str, head: &FileText, index: &FileText, work: &FileText) -> DiffDoc {
    git_doc_with_ids(path, staged_patch, unstaged_patch, head, index, work, &GitDiffIds::default())
}

/// The same document carrying each Git section's complete-diff id, area and clipping flag.
pub fn git_doc_with_ids(path: &str, staged_patch: &str, unstaged_patch: &str, head: &FileText, index: &FileText, work: &FileText, ids: &GitDiffIds) -> DiffDoc {
    let mut sections = Vec::new();
    let mut note = None;
    if !staged_patch.trim().is_empty() {
        let info = patch_info(staged_patch);
        let usable = !info.binary && !info.rename && !info.clipped;
        let old = if info.new_file { Some(String::new()) } else { head.text.clone() };
        let new = if info.deleted_file { Some(String::new()) } else { index.text.clone() };
        let mut section = match (usable, old, new) {
            (true, Some(o), Some(n)) => if let Some(mut section) = git_full_section(Some("Staged"), &o, &n) {
                map_patch_lines(&mut section, staged_patch);
                section
            } else {
                let why = "the texts differ too much for a full two-text diff: only the stored hunks are shown".to_owned();
                note = Some(why.clone());
                patch_section(staged_patch, path, "Staged", why)
            },
            _ => {
                let why = if info.binary { "binary file: only the stored hunks are shown".to_owned() }
                    else if info.rename { "renamed file: only the stored hunks are shown".to_owned() }
                    else if info.clipped { "large diff: only the stored hunks are shown".to_owned() }
                    else if !info.new_file && head.text.is_none() { format!("HEAD is unavailable: {}", reason_text(&head.reason)) }
                    else if !info.deleted_file && index.text.is_none() { format!("the index is unavailable: {}", reason_text(&index.reason)) }
                    else { "only the stored hunks are shown".to_owned() };
                note = Some(why.clone());
                patch_section(staged_patch, path, "Staged", why)
            }
        };
        section.diff_id = (!ids.staged_id.is_empty()).then(|| ids.staged_id.clone());
        section.area = Some(DiffArea::Staged);
        section.clipped = ids.staged_clipped || info.clipped;
        sections.push(section);
    }
    if !unstaged_patch.trim().is_empty() {
        let info = patch_info(unstaged_patch);
        let usable = !info.binary && !info.rename && !info.clipped;
        let old = if info.new_file { Some(String::new()) } else { index.text.clone() };
        let new = if info.deleted_file { Some(String::new()) } else { work.text.clone() };
        let mut section = match (usable, old, new) {
            (true, Some(o), Some(n)) => if let Some(mut section) = git_full_section(Some("Unstaged"), &o, &n) {
                map_patch_lines(&mut section, unstaged_patch);
                section
            } else {
                let why = "the texts differ too much for a full two-text diff: only the stored hunks are shown".to_owned();
                note = Some(why.clone());
                patch_section(unstaged_patch, path, "Unstaged", why)
            },
            _ => {
                let why = if info.binary { "binary file: only the stored hunks are shown".to_owned() }
                    else if info.rename { "renamed file: only the stored hunks are shown".to_owned() }
                    else if info.clipped { "large diff: only the stored hunks are shown".to_owned() }
                    else if !info.new_file && index.text.is_none() { format!("the index is unavailable: {}", reason_text(&index.reason)) }
                    else if !info.deleted_file && work.text.is_none() { format!("the working file is unavailable: {}", reason_text(&work.reason)) }
                    else { "only the stored hunks are shown".to_owned() };
                note = Some(why.clone());
                patch_section(unstaged_patch, path, "Unstaged", why)
            }
        };
        section.diff_id = (!ids.unstaged_id.is_empty()).then(|| ids.unstaged_id.clone());
        section.area = Some(DiffArea::Unstaged);
        section.clipped = ids.unstaged_clipped || info.clipped;
        sections.push(section);
    }
    let file = FileDiff { path: path.to_owned(), old_path: None, added: 0, removed: 0, sections, note: note.clone() };
    let mut doc = DiffDoc { title: path.to_owned(), files: vec![file], note: None, ..Default::default() };
    finalize(&mut doc);
    doc
}

/// Merge several stored edit patches (one per tool call, in order) into a multi-file document.
/// A file touched more than once keeps every edit in order as its own section (`Edit 1`, `Edit 2`).
pub fn merge_tool_diffs(parts: &[&str]) -> DiffDoc {
    let mut files: Vec<FileDiff> = Vec::new();
    for patch in parts {
        let parsed = parse_patch(patch, None);
        for file in parsed.files {
            if let Some(existing) = files.iter_mut().find(|f| f.path == file.path && f.old_path == file.old_path) {
                existing.sections.extend(file.sections);
                if existing.note.is_none() { existing.note = file.note; }
            } else {
                files.push(file);
            }
        }
    }
    for file in &mut files {
        if file.sections.len() > 1 {
            for (ix, section) in file.sections.iter_mut().enumerate() {
                section.label = Some(format!("Edit {}", ix + 1));
            }
        }
    }
    let mut doc = DiffDoc { title: "Changed files".to_owned(), files, ..Default::default() };
    finalize(&mut doc);
    doc
}

/// A unified diff for an edit/write/patch tool whose result has no stored diff yet. Hunk ranges are
/// omitted when the old position is unknown; never a claim about the current file.
pub fn synthesized_diff(name: &str, args: &str) -> Option<String> {
    let v: Value = serde_json::from_str(args).ok()?;
    let path = v.get("path").and_then(Value::as_str).unwrap_or("file");
    fn lines_of(text: &str) -> Vec<&str> { let mut l: Vec<&str> = text.split('\n').collect(); if l.last() == Some(&"") { l.pop(); } l }
    if name == "write" {
        let content = v.get("content").and_then(Value::as_str).unwrap_or_default();
        let lines = lines_of(content);
        let mut out = format!("diff --git a/{path} b/{path}\n--- /dev/null\n+++ b/{path}\n");
        if !lines.is_empty() {
            out.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len()));
            for line in lines { out.push('+'); out.push_str(line); out.push('\n'); }
        }
        return Some(out);
    }
    if let Some(ranges) = v.get("lines").and_then(Value::as_array) {
        let mut out = String::new();
        for r in ranges {
            let (start, end) = (r.get("start").and_then(Value::as_i64).unwrap_or(0), r.get("end").and_then(Value::as_i64).unwrap_or(0));
            let label = if end >= start { format!("@@ lines {start}–{end} → new @@") } else { format!("@@ insert before line {start} @@") };
            out.push_str(&format!("{label}\n"));
            for line in lines_of(r.get("text").and_then(Value::as_str).unwrap_or_default()) { out.push('+'); out.push_str(line); out.push('\n'); }
        }
        return (!out.is_empty()).then_some(out);
    }
    if let Some(patch) = v.get("patch").and_then(Value::as_str) { return Some(patch.to_owned()); }
    let old = v.get("old_string").or_else(|| v.get("old")).and_then(Value::as_str).unwrap_or_default();
    let new = v.get("new_string").or_else(|| v.get("new")).and_then(Value::as_str).unwrap_or_default();
    if old.is_empty() && new.is_empty() { return None; }
    let mut out = format!("diff --git a/{path} b/{path}\n");
    if old.is_empty() { out.push_str("--- /dev/null\n"); } else { out.push_str(&format!("--- a/{path}\n")); }
    if new.is_empty() { out.push_str("+++ /dev/null\n"); } else { out.push_str(&format!("+++ b/{path}\n")); }
    out.push_str("@@\n");
    for line in lines_of(old) { out.push('-'); out.push_str(line); out.push('\n'); }
    for line in lines_of(new) { out.push('+'); out.push_str(line); out.push('\n'); }
    Some(out)
}

// ------------------------------------------------------------------------------------------ collapsing

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Expansion {
    pub top: usize,
    pub bottom: usize,
    pub all: bool,
}

impl Expansion {
    pub fn hidden(&self, len: usize) -> usize {
        if self.all { return 0; }
        let top = self.top.min(len);
        let bottom = self.bottom.min(len.saturating_sub(top));
        len.saturating_sub(top + bottom)
    }
    /// Reveal up to [`EXPAND_STEP`] more lines from the top or bottom; also exposes the whole region.
    pub fn step(&mut self, len: usize, forward: bool) {
        if self.all { return; }
        if forward {
            self.top = (self.top + EXPAND_STEP).min(len.saturating_sub(self.bottom));
        } else {
            self.bottom = (self.bottom + EXPAND_STEP).min(len.saturating_sub(self.top));
        }
        if self.hidden(len) == 0 { self.all = true; }
    }
    pub fn expand_all(&mut self) { self.all = true; }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Segment {
    Lines { start: usize, end: usize },
    /// A collapsible unchanged run `start..start+len` inside `lines`.
    Region { region: usize, start: usize, len: usize },
}

fn is_collapsible(ctx_len: usize, at_edge: bool) -> bool {
    if at_edge { ctx_len > COLLAPSE_KEEP } else { ctx_len > 2 * COLLAPSE_KEEP }
}

/// Split one hunk's lines into visible ranges and collapsible unchanged regions. Patch-only hunks
/// (`full == false`) never collapse because the content between stored hunks is unknown.
pub fn layout_lines(lines: &[DiffLine], full: bool) -> Vec<Segment> {
    if !full || lines.is_empty() { return vec![Segment::Lines { start: 0, end: lines.len() }]; }
    let mut out = Vec::new();
    let mut i = 0;
    let mut region = 0usize;
    while i < lines.len() {
        if lines[i].kind != LineKind::Ctx {
            let start = i;
            while i < lines.len() && lines[i].kind != LineKind::Ctx { i += 1; }
            out.push(Segment::Lines { start, end: i });
            continue;
        }
        let start = i;
        while i < lines.len() && lines[i].kind == LineKind::Ctx { i += 1; }
        let end = i;
        let len = end - start;
        let at_start = start == 0;
        let at_end = end == lines.len();
        let (keep_before, keep_after) = if at_start && at_end {
            (COLLAPSE_KEEP.min(len), 0)
        } else if at_start {
            (0, COLLAPSE_KEEP.min(len))
        } else if at_end {
            (COLLAPSE_KEEP.min(len), 0)
        } else {
            (COLLAPSE_KEEP.min(len), COLLAPSE_KEEP.min(len))
        };
        if !is_collapsible(len, at_start || at_end) || keep_before + keep_after >= len {
            out.push(Segment::Lines { start, end });
            continue;
        }
        if keep_before > 0 { out.push(Segment::Lines { start, end: start + keep_before }); }
        let region_start = start + keep_before;
        let region_len = len - keep_before - keep_after;
        out.push(Segment::Region { region, start: region_start, len: region_len });
        region += 1;
        if keep_after > 0 { out.push(Segment::Lines { start: end - keep_after, end }); }
    }
    out
}

/// Whether a file section can collapse unchanged regions (only full-text sections can).
pub fn can_collapse(section: &Section) -> bool { section.full }

// ------------------------------------------------------------------------------------------ navigation

/// Index of the active change (0-based) after moving forward/back; wraps. `None` when there are no changes.
pub fn step_change(current: Option<usize>, total: usize, forward: bool) -> Option<usize> {
    if total == 0 { return None; }
    Some(match current {
        None => if forward { 0 } else { total - 1 },
        Some(cur) => if forward { (cur + 1) % total } else { (cur + total - 1) % total },
    })
}

/// A change's first line position: (file, section, hunk, line).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChangePos { pub file: usize, pub section: usize, pub hunk: usize, pub line: usize }

/// The first line of every change block, in change-number order.
pub fn change_positions(doc: &DiffDoc) -> Vec<ChangePos> {
    let mut out = Vec::new();
    for (fi, file) in doc.files.iter().enumerate() {
        for (si, section) in file.sections.iter().enumerate() {
            for (hi, hunk) in section.hunks.iter().enumerate() {
                let mut last = None;
                for (li, line) in hunk.lines.iter().enumerate() {
                    if let Some(change) = line.change && last != Some(change) {
                        out.push(ChangePos { file: fi, section: si, hunk: hi, line: li });
                        last = Some(change);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed_text(parts: &[WordPart]) -> String { parts.iter().filter(|p| p.changed).map(|p| p.text.as_str()).collect() }

    #[test]
    fn word_diff_handles_unicode_and_marks_only_changed_words() {
        let (old, new) = word_diff("héllo wörld — 你好", "héllo there — 世界");
        assert_eq!(changed_text(&old), "wörld你好");
        assert_eq!(changed_text(&new), "there世界");
        let (a, b) = word_diff("emoji 😀 stays", "emoji 😀 stays!");
        assert_eq!(changed_text(&a), "");
        assert_eq!(changed_text(&b), "!");
    }

    #[test]
    fn word_diff_highlights_only_whitespace_in_a_spacing_change() {
        let (old, new) = word_diff("a b c", "a  b c");
        for part in old.iter().filter(|p| p.changed) { assert!(part.text.chars().all(char::is_whitespace), "{:?}", old); }
        for part in new.iter().filter(|p| p.changed) { assert!(part.text.chars().all(char::is_whitespace), "{:?}", new); }
        assert!(new.iter().any(|p| p.changed && p.text == "  "));
        let (old, new) = word_diff("one\ttwo", "one two");
        assert_eq!(changed_text(&old), "\t");
        assert_eq!(changed_text(&new), " ");
    }

    #[test]
    fn word_diff_similarity_cutoff_avoids_confetti() {
        let (old, new) = word_diff("let x = compute(alpha, beta);", "return completely_different(12345);");
        assert_eq!(old.len(), 1);
        assert_eq!(new.len(), 1);
        assert!(old[0].changed && new[0].changed);
        let (old, new) = word_diff("let x = compute(alpha, beta);", "let y = compute(alpha, gamma);");
        assert!(old.iter().any(|p| p.changed));
        assert!(new.iter().any(|p| p.changed));
        assert!(old.iter().filter(|p| p.changed).map(|p| p.text.chars().count()).sum::<usize>() < "let x = compute(alpha, beta);".len());
    }

    #[test]
    fn unchanged_regions_collapse_and_expand_whole_or_by_twenty() {
        let old: String = (0..100).map(|i| format!("line {i}\n")).collect();
        let new = format!("{}changed\n{}", (0..50).map(|i| format!("line {i}\n")).collect::<String>(), (51..100).map(|i| format!("line {i}\n")).collect::<String>());
        let lines = line_diff(&old, &new);
        let segments = layout_lines(&lines, true);
        let regions: Vec<&Segment> = segments.iter().filter(|s| matches!(s, Segment::Region { .. })).collect();
        assert_eq!(regions.len(), 2, "{segments:?}");
        let first_len = match regions[0] { Segment::Region { len, .. } => *len, _ => unreachable!() };
        // 50 leading ctx lines: keep 3 against the change; 47 collapsed.
        assert_eq!(first_len, 47);
        let second_len = match regions[1] { Segment::Region { len, .. } => *len, _ => unreachable!() };
        assert_eq!(second_len, 46);
        let mut exp = Expansion::default();
        assert_eq!(exp.hidden(first_len), first_len);
        exp.step(first_len, true);
        assert_eq!((exp.top, exp.hidden(first_len)), (20, first_len - 20));
        exp.step(first_len, true);
        exp.step(first_len, true);
        assert_eq!(exp.hidden(first_len), 0);
        let all = Expansion { all: true, ..Default::default() };
        assert_eq!(all.hidden(first_len), 0);
        let mut bottom = Expansion::default();
        bottom.step(first_len, false);
        assert_eq!(bottom.bottom, 20);
        let mut tiny = Expansion::default();
        tiny.step(5, true);
        assert_eq!(tiny.hidden(5), 0);

        let patch = parse_patch("@@ -1 +1 @@\n-a\n+b", Some("x.rs"));
        assert_eq!(layout_lines(&patch.files[0].sections[0].hunks[0].lines, false), vec![Segment::Lines { start: 0, end: 2 }]);
    }

    #[test]
    fn change_numbers_and_navigation_cover_every_block() {
        let doc = doc_from_texts("x", "x.rs", "a\nb\nc\nd\n", "a\nB\nc\nd\nE\n", None);
        assert_eq!(doc.changes, 2);
        let positions = change_positions(&doc);
        assert_eq!(positions.len(), 2);
        assert_eq!(step_change(None, 0, true), None);
        assert_eq!(step_change(None, 2, true), Some(0));
        assert_eq!(step_change(None, 2, false), Some(1));
        assert_eq!(step_change(Some(0), 2, true), Some(1));
        assert_eq!(step_change(Some(1), 2, true), Some(0));
        assert_eq!(step_change(Some(0), 2, false), Some(1));
        assert_eq!(doc.files[0].added, 2);
        assert_eq!(doc.files[0].removed, 1);
    }

    #[test]
    fn multi_edit_file_keeps_each_edit_in_order() {
        let first = "diff --git a/a.rs b/a.rs\n@@ -1 +1 @@\n-one\n+two\n";
        let second = "diff --git a/a.rs b/a.rs\n@@ -5 +5 @@\n-five\n+six\ndiff --git a/b.rs b/b.rs\n@@ -1 +1 @@\n-x\n+y\n";
        let doc = merge_tool_diffs(&[first, second]);
        let a = doc.files.iter().find(|f| f.path == "a.rs").unwrap();
        let labels: Vec<&str> = a.sections.iter().map(|s| s.label.as_deref().unwrap_or("")).collect();
        assert_eq!(labels, ["Edit 1", "Edit 2"]);
        assert_eq!(a.sections[0].hunks[0].lines.iter().find(|l| l.kind == LineKind::Add).unwrap().text, "two");
        assert_eq!(a.sections[1].hunks[0].lines.iter().find(|l| l.kind == LineKind::Add).unwrap().text, "six");
        assert!(doc.files.iter().any(|f| f.path == "b.rs"));
        assert_eq!((doc.added, doc.removed, doc.changes), (3, 3, 3));
        assert_eq!(a.added + a.removed, 4);
    }

    #[test]
    fn no_trailing_newline_and_crlf_do_not_create_phantom_changes() {
        assert_eq!(split_text("a\nb"), ["a", "b"]);
        assert_eq!(split_text("a\nb\n"), ["a", "b"]);
        assert_eq!(split_text("a\r\nb\r\n"), ["a", "b"]);
        assert_eq!(split_text(""), Vec::<String>::new());
        assert_eq!(line_diff("a\nb", "a\nb\n").len(), 2);
        assert_eq!(line_diff("a\r\nb\r\n", "a\nb\n").len(), 2);
        let real = line_diff("a\r\nb\r\n", "a\r\nc\r\n");
        assert_eq!(real.iter().filter(|l| l.kind != LineKind::Ctx).count(), 2);
        let patch = parse_patch("@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+c", Some("x"));
        let lines = &patch.files[0].sections[0].hunks[0].lines;
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|l| !l.text.starts_with('\\')));
    }

    #[test]
    fn renames_and_untracked_files_are_honest() {
        let rename = parse_patch("diff --git a/old.txt b/new.txt\nsimilarity index 90%\nrename from old.txt\nrename to new.txt\n--- a/old.txt\n+++ b/new.txt\n@@ -1 +1 @@\n-a\n+b\n", None);
        let file = &rename.files[0];
        assert_eq!(file.path, "new.txt");
        assert_eq!(file.old_path.as_deref(), Some("old.txt"));
        assert_eq!(file.sections[0].hunks[0].lines[1].text, "b");

        let patch = "diff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,2 @@\n+hello\n+world\n";
        let doc = git_doc("new.txt", "", patch, &FileText::missing(), &FileText::missing(),
                          &FileText { exists: true, text: Some("hello\nworld\n".into()), reason: None });
        assert_eq!(doc.files[0].sections.len(), 1);
        assert!(doc.files[0].sections[0].full);
        assert_eq!((doc.added, doc.removed), (2, 0));
        assert_eq!(doc.files[0].added, 2);

        let head = FileText { exists: true, text: Some("a\n".into()), reason: None };
        let index = FileText { exists: true, text: Some("b\n".into()), reason: None };
        let work = FileText { exists: true, text: Some("c\n".into()), reason: None };
        let both = git_doc("f", "diff --git a/f b/f\n@@ -1 +1 @@\n-a\n+b\n", "diff --git a/f b/f\n@@ -1 +1 @@\n-b\n+c\n", &head, &index, &work);
        assert_eq!(both.files[0].sections.len(), 2);
        assert_eq!(both.files[0].sections[0].label.as_deref(), Some("Staged"));
        assert_eq!(both.files[0].sections[1].label.as_deref(), Some("Unstaged"));
        assert!(both.files[0].sections.iter().all(|s| s.full));
        assert_eq!(both.changes, 2);

        let binary = git_doc("bin", "", "diff --git a/bin b/bin\nBinary files a/bin and b/bin differ\n", &head,
                            &index, &FileText { exists: true, text: None, reason: Some("binary".into()) });
        assert!(!binary.files[0].sections[0].full);
        assert!(binary.files[0].sections[0].note.as_deref().unwrap().contains("binary"));
        assert!(binary.files[0].note.as_deref().unwrap().contains("binary"));
    }

    #[test]
    fn synthesized_edit_and_write_diffs_parse_honestly() {
        let edit = serde_json::json!({"path": "a.rs", "old_string": "old", "new_string": "new\nline"}).to_string();
        let doc = parse_patch(&synthesized_diff("edit", &edit).unwrap(), None);
        assert_eq!(doc.files[0].path, "a.rs");
        assert_eq!((doc.added, doc.removed), (2, 1));
        assert!(!doc.files[0].sections[0].full);
        let write = serde_json::json!({"path": "b.rs", "content": "fn main() {}\n"}).to_string();
        let text = synthesized_diff("write", &write).unwrap();
        assert!(text.contains("+fn main() {}"));
        let doc = parse_patch(&text, None);
        assert_eq!(doc.files[0].path, "b.rs");
        assert_eq!(doc.added, 1);
    }

    #[test]
    fn twenty_thousand_line_file_with_three_edits_is_exact_and_fast() {
        let old: String = (0..20_000).map(|i| format!("line {i}\n")).collect();
        let new: String = (0..20_000).map(|i| {
            if matches!(i, 3000 | 10_000 | 17_000) { format!("changed {i}\n") } else { format!("line {i}\n") }
        }).collect();
        let start = std::time::Instant::now();
        let diff = line_diff_bounded(&old, &new);
        let elapsed = start.elapsed();
        eprintln!("20,000-line diff with 3 edits took {elapsed:?}");
        assert!(!diff.bounded, "three edits must stay an exact diff");
        assert!(elapsed < std::time::Duration::from_secs(2), "20,000-line diff took {elapsed:?}");
        assert_eq!(diff.lines.iter().filter(|l| l.kind == LineKind::Ctx).count(), 19_997);
        let added: Vec<usize> = diff.lines.iter().filter(|l| l.kind == LineKind::Add).filter_map(|l| l.new_no).collect();
        let removed: Vec<usize> = diff.lines.iter().filter(|l| l.kind == LineKind::Del).filter_map(|l| l.old_no).collect();
        assert_eq!(added, [3001, 10_001, 17_001]);
        assert_eq!(removed, [3001, 10_001, 17_001]);
        let mut blocks = 0;
        let mut in_block = false;
        for line in &diff.lines {
            if line.kind == LineKind::Ctx { in_block = false; }
            else if !in_block { in_block = true; blocks += 1; }
        }
        assert_eq!(blocks, 3);
        let doc = doc_from_texts("big", "big.rs", &old, &new, None);
        assert_eq!((doc.changes, doc.added, doc.removed), (3, 3, 3));
    }

    #[test]
    fn very_different_large_texts_are_bounded_and_keep_common_edges() {
        let head: String = (0..100).map(|i| format!("head {i}\n")).collect();
        let tail: String = (0..100).map(|i| format!("tail {i}\n")).collect();
        let old_mid: String = (0..2000).map(|i| format!("old {i}\n")).collect();
        let new_mid: String = (0..2000).map(|i| format!("new {i}\n")).collect();
        let old = format!("{head}{old_mid}{tail}");
        let new = format!("{head}{new_mid}{tail}");
        let start = std::time::Instant::now();
        let diff = line_diff_bounded(&old, &new);
        let elapsed = start.elapsed();
        eprintln!("very different 4,200-line texts took {elapsed:?}");
        assert!(diff.bounded, "the changed region exceeds the edit bound");
        assert!(elapsed < std::time::Duration::from_secs(2), "bounded diff took {elapsed:?}");
        assert_eq!(diff.lines.iter().filter(|l| l.kind == LineKind::Ctx).count(), 200);
        assert_eq!(diff.lines.iter().filter(|l| l.kind == LineKind::Del).count(), 2000);
        assert_eq!(diff.lines.iter().filter(|l| l.kind == LineKind::Add).count(), 2000);
        assert_eq!(diff.lines.first().map(|l| l.text.as_str()), Some("head 0"));
        assert_eq!(diff.lines.last().map(|l| l.text.as_str()), Some("tail 99"));
        let doc = doc_from_texts("big", "big.rs", &old, &new, None);
        assert!(doc.files[0].sections[0].note.as_deref().unwrap().contains("differ too much"));
    }

    #[test]
    fn git_diff_falls_back_to_its_stored_hunks_when_texts_are_too_different() {
        let old: String = (0..1200).map(|i| format!("old {i}\n")).collect();
        let new: String = (0..1200).map(|i| format!("new {i}\n")).collect();
        let patch = "diff --git a/f b/f\n@@ -1 +1 @@\n-old 0\n+new 0\n";
        let doc = git_doc("f", "", patch, &FileText::missing(),
                          &FileText { exists: true, text: Some(old), reason: None },
                          &FileText { exists: true, text: Some(new), reason: None });
        let section = &doc.files[0].sections[0];
        assert!(!section.full, "a too-different Git diff uses Git's own hunks");
        assert!(section.note.as_deref().unwrap().contains("too much"), "{:?}", section.note);
        assert_eq!(section.hunks.len(), 1);
        assert_eq!(section.hunks[0].lines.len(), 2);
        assert!(doc.files[0].note.as_deref().unwrap().contains("too much"));
        assert_eq!((doc.added, doc.removed, doc.changes), (1, 1, 1), "never a whole-file replacement");
    }

    #[test]
    fn myers_matches_the_dynamic_programming_edit_cost_on_small_inputs() {
        fn cost(a: &[&str], b: &[&str]) -> usize {
            let mut dp = vec![vec![0usize; b.len() + 1]; a.len() + 1];
            for (i, row) in dp.iter_mut().enumerate() { row[0] = i; }
            for j in 0..=b.len() { dp[0][j] = j; }
            for i in 1..=a.len() {
                for j in 1..=b.len() {
                    dp[i][j] = if a[i - 1] == b[j - 1] { dp[i - 1][j - 1] } else { 1 + dp[i - 1][j].min(dp[i][j - 1]) };
                }
            }
            dp[a.len()][b.len()]
        }
        let alphabet = ["a", "b", "c", "d"];
        let mut seed = 0x9e3779b97f4a7c15u64;
        let mut next = |n: usize| { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; (seed as usize) % n };
        for _ in 0..500 {
            let alen = 1 + next(14);
            let blen = 1 + next(14);
            let a: Vec<&str> = (0..alen).map(|_| alphabet[next(alphabet.len())]).collect();
            let b: Vec<&str> = (0..blen).map(|_| alphabet[next(alphabet.len())]).collect();
            let old = format!("{}\n", a.join("\n"));
            let new = format!("{}\n", b.join("\n"));
            let lines = line_diff(&old, &new);
            let changes = lines.iter().filter(|l| l.kind != LineKind::Ctx).count();
            assert_eq!(changes, cost(&a, &b), "a={a:?} b={b:?} lines={lines:?}");
        }
    }
    #[test]
    fn parsed_patch_lines_keep_their_zero_based_diff_text_numbers() {
        let patch = "diff --git a/f.txt b/f.txt\nindex 1111111..2222222 100644\n--- a/f.txt\n+++ b/f.txt\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n\\ No newline at end of file\n";
        let doc = parse_patch(patch, Some("f.txt"));
        let lines: Vec<(LineKind, usize, &str, Option<usize>)> = doc.files[0].sections[0].hunks[0].lines.iter()
            .map(|l| (l.kind, l.old_no.or(l.new_no).unwrap(), l.text.as_str(), l.diff_line)).collect();
        assert_eq!(lines, vec![
            (LineKind::Ctx, 1, "one", Some(5)),
            (LineKind::Del, 2, "two", Some(6)),
            (LineKind::Add, 2, "TWO", Some(7)),
            (LineKind::Ctx, 3, "three", Some(8)),
        ], "headers and hunk headers occupy line numbers, and the no-newline marker is line 10");
        // Folding / layout and word pairing never renumber the lines.
        let mut doc = doc;
        for hunk in &mut doc.files[0].sections[0].hunks { pair_words(&mut hunk.lines); }
        let segments = layout_lines(&doc.files[0].sections[0].hunks[0].lines, true);
        assert!(matches!(segments.first(), Some(Segment::Lines { start: 0, .. })));
        let again: Vec<Option<usize>> = doc.files[0].sections[0].hunks[0].lines.iter().map(|l| l.diff_line).collect();
        assert_eq!(again, vec![Some(5), Some(6), Some(7), Some(8)]);
    }

    #[test]
    fn git_sections_carry_ids_area_clipped_and_patch_line_numbers_after_full_diff() {
        let head = FileText { exists: true, text: Some("one\ntwo\nthree\nfour\nfive\n".into()), reason: None };
        let index = FileText { exists: true, text: Some("one\nTWO\nthree\nfour\nfive\n".into()), reason: None };
        let work = FileText { exists: true, text: Some("one\nTWO\nthree\n4\nfive\n".into()), reason: None };
        let staged = "diff --git a/f.txt b/f.txt\nindex 1111111..2222222 100644\n--- a/f.txt\n+++ b/f.txt\n@@ -1,5 +1,5 @@\n one\n-two\n+TWO\n three\n four\n five\n";
        let unstaged = "diff --git a/f.txt b/f.txt\nindex 2222222..3333333 100644\n--- a/f.txt\n+++ b/f.txt\n@@ -2,4 +2,4 @@\n TWO\n three\n-four\n+4\n five\n";
        let ids = GitDiffIds { staged_id: "sha256:aaa".into(), unstaged_id: "sha256:bbb".into(), staged_clipped: false, unstaged_clipped: false };
        let doc = git_doc_with_ids("f.txt", staged, unstaged, &head, &index, &work, &ids);
        assert_eq!(doc.files[0].sections.len(), 2);
        let st = &doc.files[0].sections[0];
        assert_eq!((st.diff_id.as_deref(), st.area, st.clipped), (Some("sha256:aaa"), Some(DiffArea::Staged), false));
        assert!(st.full);
        let del = st.hunks[0].lines.iter().find(|l| l.kind == LineKind::Del).unwrap();
        let add = st.hunks[0].lines.iter().find(|l| l.kind == LineKind::Add).unwrap();
        assert_eq!((del.diff_line, add.diff_line), (Some(6), Some(7)), "full two-text diff keeps the stored patch's raw line numbers");
        let un = &doc.files[0].sections[1];
        assert_eq!((un.diff_id.as_deref(), un.area, un.clipped), (Some("sha256:bbb"), Some(DiffArea::Unstaged), false));
        let del = un.hunks[0].lines.iter().find(|l| l.kind == LineKind::Del).unwrap();
        let add = un.hunks[0].lines.iter().find(|l| l.kind == LineKind::Add).unwrap();
        assert_eq!((del.diff_line, add.diff_line), (Some(7), Some(8)));
        let clipped = git_doc_with_ids("f.txt", staged, "", &head, &index, &work,
            &GitDiffIds { staged_id: "sha256:aaa".into(), staged_clipped: true, ..Default::default() });
        assert!(clipped.files[0].sections[0].clipped, "clipped sections are marked");
    }

}
