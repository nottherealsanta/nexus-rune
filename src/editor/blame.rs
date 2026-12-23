//! Blame for the caret's line (`git.toggle_blame`, docs/git.md `/git/blame`): a muted label drawn
//! over the editor after the line's text, with a hover card. It never touches the buffer.

use std::collections::HashMap;

use rune::{El, col, el, text};
use serde_json::Value;

use crate::app::State;
use crate::diff::LineKind;
use crate::theme::Tokens;
use crate::ui::META;

#[derive(Clone, Debug, PartialEq)]
pub struct Commit {
    pub sha: String,
    pub author: String,
    pub time: f64,
    pub subject: String,
}

#[derive(Debug, Default)]
pub struct Blame {
    pub revision: String,
    /// `(first line, count, commit)`; lines are 1-based, `None` is uncommitted.
    ranges: Vec<(usize, usize, Option<Commit>)>,
}

#[derive(Debug, PartialEq)]
pub enum Line<'a> {
    Committed(&'a Commit),
    Uncommitted,
}

#[derive(Default)]
pub struct BlameState {
    /// Per open file: the revision asked for and, once it arrives, its blame.
    files: HashMap<String, (String, Option<Blame>)>,
    /// Window position of the editor scroll content's origin.
    origin: Option<[f32; 2]>,
    hovered: bool,
}

/// A usable reply; `None` for a clipped or malformed one.
pub fn parse(v: &Value) -> Option<Blame> {
    if v.get("clipped").and_then(Value::as_bool).unwrap_or(false) { return None; }
    let commits = v.get("commits")?.as_object()?;
    let ranges = v.get("ranges")?.as_array()?.iter().map(|r| {
        let number = |k: &str| r.get(k).and_then(Value::as_u64).map(|n| n as usize);
        let commit = r.get("sha").and_then(Value::as_str).and_then(|sha| {
            let c = commits.get(sha)?;
            let text = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
            Some(Commit { sha: sha.to_owned(), author: text("author"), time: c.get("time").and_then(Value::as_f64).unwrap_or_default(), subject: text("subject") })
        });
        Some((number("start")?, number("count")?, commit))
    }).collect::<Option<Vec<_>>>()?;
    Some(Blame { revision: v.get("revision")?.as_str()?.to_owned(), ranges })
}

/// The 1-based saved line behind a 1-based buffer line: `Some(None)` for a new or changed line,
/// `None` past the end of the text.
pub fn saved_line(base: &str, text: &str, line: usize) -> Option<Option<usize>> {
    if base == text {
        return (line >= 1 && line <= text.lines().count()).then_some(Some(line));
    }
    // This runs on every draw: only the lines between the unchanged start and end are diffed.
    let (old, new): (Vec<&str>, Vec<&str>) = (base.lines().collect(), text.lines().collect());
    if line == 0 || line > new.len() { return None; }
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    if line <= start { return Some(Some(line)); }
    let end = old[start..].iter().rev().zip(new[start..].iter().rev()).take_while(|(a, b)| a == b).count();
    if line > new.len() - end { return Some(Some(line + old.len() - new.len())); }
    crate::diff::line_diff(&old[start..old.len() - end].join("\n"), &new[start..new.len() - end].join("\n"))
        .into_iter().find(|l| l.new_no == Some(line - start))
        .map(|l| if l.kind == LineKind::Ctx { l.old_no.map(|n| n + start) } else { None })
}

pub fn line_blame<'a>(blame: &'a Blame, base: &str, text: &str, line: usize) -> Option<Line<'a>> {
    let Some(saved) = saved_line(base, text, line)? else { return Some(Line::Uncommitted) };
    let (_, _, commit) = blame.ranges.iter().find(|(start, count, _)| saved >= *start && saved < start + count)?;
    Some(commit.as_ref().map_or(Line::Uncommitted, Line::Committed))
}

pub fn age(time: f64, now: f64) -> String {
    let d = (now - time).max(0.0) as u64;
    let (n, unit) = match d {
        0..60 => return "just now".into(),
        60..3_600 => (d / 60, "minute"),
        3_600..86_400 => (d / 3_600, "hour"),
        86_400..604_800 => (d / 86_400, "day"),
        604_800..2_592_000 => (d / 604_800, "week"),
        2_592_000..31_536_000 => (d / 2_592_000, "month"),
        _ => (d / 31_536_000, "year"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

pub fn label(line: &Line, now: f64) -> String {
    match line {
        Line::Committed(c) => format!("{}, {} · {}", c.author, age(c.time, now), c.subject),
        Line::Uncommitted => "Not committed yet".into(),
    }
}

fn exact_time(time: f64) -> String {
    match crate::fmt::local_ymd(time) {
        Some((y, m, d)) => format!("{y:04}-{m:02}-{d:02} {}", crate::fmt::clock(time)),
        None => String::new(),
    }
}

pub fn toggle(s: &mut State) {
    set(s, !s.editor.settings.blame);
}

pub fn set(s: &mut State, on: bool) {
    s.editor.settings.blame = on;
    if let Err(e) = super::settings::save(s.editor.settings) { s.notice = Some(format!("Could not save editor settings: {e}")); }
    s.editor.blame.hovered = false;
    s.model.bump();
}

fn ensure(s: &mut State, id: &str) {
    if !s.editor.settings.blame { return; }
    let Some(buf) = s.editor.bufs.get(id) else { return };
    if buf.file.project.is_empty() || crate::open_path::is_host(&buf.file) || buf.revision.is_empty() { return; }
    let revision = buf.revision.clone();
    if s.editor.blame.files.get(id).is_some_and(|(asked, _)| *asked == revision) { return; }
    let root = buf.file.root.trim_end_matches('/');
    let mut q = format!("/api/project/{}/git/blame?path={}", crate::panes::encode(&buf.file.project), crate::panes::encode(&buf.file.path));
    if !root.is_empty() && s.model.projects.get(&buf.file.project).map(|p| p.path.trim_end_matches('/')) != Some(root) {
        q.push_str(&format!("&worktree={}", crate::panes::encode(root)));
    }
    s.editor.blame.files.insert(id.to_owned(), (revision.clone(), None));
    let id = id.to_owned();
    crate::net::send(&s.handle, "GET", q, None, move |s: &mut State, r, _| {
        let Some(blame) = r.ok().as_ref().and_then(parse) else { return };
        if s.editor.bufs.get(&id).is_none_or(|b| b.revision != blame.revision) { return; }
        let Some(entry) = s.editor.blame.files.get_mut(&id).filter(|(asked, _)| *asked == revision) else { return };
        entry.1 = Some(blame);
        s.model.bump();
    });
}

/// Children for the editor's scroll content: an origin probe (which also asks for the blame the
/// first time this file and revision are shown) and the caret line's label.
pub fn overlay(s: &State, id: &str, t: &Tokens) -> Vec<El> {
    if !s.editor.settings.blame { return Vec::new(); }
    let Some(buf) = s.editor.bufs.get(id) else { return Vec::new() };
    let probe_id = id.to_owned();
    let probe = el().key(format!("blame-probe:{id}:{}", buf.revision)).w(1.0).h(1.0)
        .on_layout(move |s: &mut State, rect: [f32; 4]| {
            let origin = Some([rect[0], rect[1]]);
            if s.editor.blame.origin != origin { s.editor.blame.origin = origin; s.model.bump(); }
            ensure(s, &probe_id);
        })
        .absolute(0.0, 0.0);
    let mut out = vec![probe];
    out.extend(annotation(s, id, buf, t));
    out
}

fn annotation(s: &State, id: &str, buf: &super::FileBuf, t: &Tokens) -> Option<El> {
    let blame = s.editor.blame.files.get(id)?.1.as_ref().filter(|b| b.revision == buf.revision)?;
    let handle = super::changes::layout_handle(s, id)?;
    let (rect, origin) = (handle.text_rect()?, s.editor.blame.origin?);
    let text_now = &buf.edit.text;
    let caret = buf.edit.focus.min(text_now.len());
    let line = text_now.get(..caret)?.matches('\n').count();
    let end = text_now.split('\n').nth(line)?.chars().count();
    let found = line_blame(blame, &buf.base, text_now, line + 1)?;
    let x = rect[0] - origin[0] + handle.x_for_line_col(line, end)? + 24.0;
    let y = rect[1] - origin[1] + handle.y_for_line_col(line, end)?;
    let width = rect[0] - origin[0] + rect[2] - x;
    let height = s.editor.heights.get(id).copied().unwrap_or_default();
    if width < 40.0 || y < 0.0 || y + 18.0 > height { return None; }
    let now = crate::fmt::now();
    let mut note = el().key("blame-annotation").w(width).h(18.0)
        .on_hover_change(|s: &mut State, inside, _| { s.editor.blame.hovered = inside; s.model.bump(); })
        .child(text(label(&found, now)).font(META).color(t.muted).truncate().key("blame-label"));
    if let (true, Line::Committed(c)) = (s.editor.blame.hovered, &found) {
        let short: String = c.sha.chars().take(8).collect();
        let card = col().key("blame-card").w(360.0).padding(10.0).gap(4.0).radius(6.0).fill(t.raised).border(1.0, t.border_strong)
            .child(text(c.author.clone()).font(META))
            .child(text(exact_time(c.time)).font(META).color(t.secondary))
            .child(text(short).font(META).color(t.secondary))
            .child(text(c.subject.clone()).font(META));
        // Above the line when there is no room below it.
        let below = if y + 110.0 > height { -100.0 } else { 18.0 };
        note = note.child(card.absolute(0.0, below));
    }
    Some(note.absolute(x, y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn blame() -> Blame {
        parse(&json!({"revision": "r", "clipped": false, "ranges": [{"start": 1, "count": 2, "sha": "abc"}, {"start": 3, "count": 1, "sha": null}],
            "commits": {"abc": {"author": "Ada", "time": 100, "subject": "Start"}}})).unwrap()
    }

    #[test]
    fn saved_lines_map_through_edits_at_the_start_middle_and_end() {
        let base = "a\nb\nc\nd\ne\n";
        let map = |text: &str| (1..=text.lines().count()).map(|n| saved_line(base, text, n).unwrap()).collect::<Vec<_>>();
        assert_eq!(map("x\na\nb\nc\nd\ne\n"), [None, Some(1), Some(2), Some(3), Some(4), Some(5)]);
        assert_eq!(map("a\nb\nx\nd\ne\n"), [Some(1), Some(2), None, Some(4), Some(5)]);
        assert_eq!(map("a\ne\n"), [Some(1), Some(5)]);
        assert_eq!(map("a\nx\nc\ny\ne\nz\n"), [Some(1), None, Some(3), None, Some(5), None]);
        assert_eq!(map(base), [Some(1), Some(2), Some(3), Some(4), Some(5)]);
        assert_eq!((saved_line(base, "a\n", 0), saved_line(base, "a\n", 2)), (None, None));
    }

    #[test]
    fn blame_follows_unsaved_edits() {
        let (b, base) = (blame(), "a\nb\nc\n");
        let author = |text: &str, line| match line_blame(&b, base, text, line) {
            Some(Line::Committed(c)) => c.author.clone(),
            Some(Line::Uncommitted) => "-".into(),
            None => "none".into(),
        };
        assert_eq!([author(base, 1), author(base, 3), author(base, 4)], ["Ada", "-", "none"]);
        assert_eq!([author("new\na\nb\nc\n", 1), author("new\na\nb\nc\n", 3)], ["-", "Ada"]);
        assert_eq!([author("a\nB\nc\n", 1), author("a\nB\nc\n", 2)], ["Ada", "-"]);
    }

    #[test]
    fn blame_labels_and_clipped_replies() {
        let c = Commit { sha: "abc".into(), author: "Ada".into(), time: 0.0, subject: "Start".into() };
        assert_eq!(label(&Line::Committed(&c), 3.0 * 2_592_000.0), "Ada, 3 months ago · Start");
        assert_eq!(age(0.0, 3600.0), "1 hour ago");
        assert_eq!(label(&Line::Uncommitted, 0.0), "Not committed yet");
        assert!(parse(&json!({"revision": "r", "clipped": true, "ranges": [], "commits": {}})).is_none());
    }
}
