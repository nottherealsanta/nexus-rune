//! Accept buttons above merge-conflict blocks in Source editor tabs, and Mark resolved once a
//! saved file has none left.

use std::ops::Range;

use rune::{El, Tx, el, row, text};

use crate::app::State;
use crate::theme::Tokens;
use crate::ui::META;

/// One complete conflict block, as 0-based line numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub start: usize,
    pub base: Option<usize>,
    pub separator: usize,
    pub end: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice { Current, Incoming, Both }

fn marker(line: &str, mark: &str) -> bool {
    line.strip_prefix(mark).is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
}

/// The complete blocks of `text`. A new opening marker restarts the block; a marker out of order drops it.
pub fn parse(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut open: Option<(usize, Option<usize>, Option<usize>)> = None;
    for (n, line) in text.lines().enumerate() {
        if marker(line, "<<<<<<<") {
            open = Some((n, None, None));
        } else if marker(line, "|||||||") {
            open = match open { Some((start, None, None)) => Some((start, Some(n), None)), _ => None };
        } else if line == "=======" {
            open = match open { Some((start, base, None)) => Some((start, base, Some(n))), _ => None };
        } else if marker(line, ">>>>>>>") {
            if let Some((start, base, Some(separator))) = open { out.push(Block { start, base, separator, end: n }); }
            open = None;
        }
    }
    out
}

/// Replace `block` with the chosen side(s), keeping every other byte and the final-newline state.
/// `None` when `block` is no longer in `text`.
pub fn resolve_text(text: &str, block: &Block, choice: Choice) -> Option<String> {
    if !parse(text).contains(block) { return None; }
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let part = |r: Range<usize>| lines[r].concat();
    let current = part(block.start + 1..block.base.unwrap_or(block.separator));
    let incoming = part(block.separator + 1..block.end);
    let chosen = match choice {
        Choice::Current => current,
        Choice::Incoming => incoming,
        Choice::Both => current + &incoming,
    };
    let mut out = part(0..block.start) + &chosen + &part(block.end + 1..lines.len());
    if block.end + 1 == lines.len() && !text.ends_with('\n') && out.ends_with('\n') {
        out.pop();
        if out.ends_with('\r') { out.pop(); }
    }
    Some(out)
}

/// A file was just loaded: read the Git status that says whether it is conflicted.
pub fn loaded(s: &mut State, id: &str) {
    let Some(buf) = s.editor.bufs.get(id) else { return };
    if s.project.as_deref() != Some(buf.file.project.as_str()) { return; }
    if parse(&buf.edit.text).is_empty() { crate::scm::ensure(s) } else { crate::scm::load(s) }
}

fn accept(s: &mut State, id: &str, block: &Block, choice: Choice, tx: &mut Tx) {
    let Some(buf) = s.editor.bufs.get_mut(id) else { return };
    let Some(next) = resolve_text(&buf.edit.text, block, choice) else { return };
    buf.edit.replace_text_recorded(next);
    super::source_changed(s, id, tx);
    s.model.bump();
    tx.instant();
}

/// The repository path to mark resolved, when this saved buffer is still listed as conflicted.
fn unresolved_path(s: &State, id: &str) -> Option<String> {
    let buf = s.editor.bufs.get(id)?;
    if buf.dirty() || buf.stale || buf.saving { return None; }
    let project = Some(buf.file.project.as_str());
    if s.project.as_deref() != project || s.scm.project.as_deref() != project { return None; }
    let root = s.scm.worktree.as_deref().or_else(|| s.model.projects.get(&buf.file.project).map(|p| p.path.as_str()))?;
    if root.trim_end_matches('/') != buf.file.root.trim_end_matches('/') { return None; }
    let status = s.scm.status.as_ref()?.as_ref().ok()?;
    status.conflicts.iter().any(|c| c.path == buf.file.path).then(|| buf.file.path.clone())
}

fn button(key: String, label: &'static str, t: &Tokens) -> El {
    el().key(key).h(18.0).px(6.0).radius(3.0).center().role("button").label(label).hover_fill(t.hover)
        .child(text(label).font(META).color(t.secondary))
}

fn bar(t: &Tokens) -> El { row().gap(4.0).center_y().radius(3.0).fill(t.raised).border(1.0, t.border_strong) }

/// The rows to place in the editor's scroll area.
pub fn overlays(s: &State, id: &str, t: &Tokens) -> Vec<El> {
    let Some(buf) = s.editor.bufs.get(id) else { return Vec::new() };
    let blocks = parse(&buf.edit.text);
    if blocks.is_empty() {
        return unresolved_path(s, id).map(|path| {
            bar(t).child(button("conflict-resolved".into(), "Mark resolved", t)
                .on_press(move |s: &mut State| crate::scm::resolve(s, path.clone(), "working")))
                .absolute(240.0, 8.0)
        }).into_iter().collect();
    }
    let handle = super::changes::layout_handle(s, id);
    let viewport = s.editor.heights.get(id).copied().filter(|h| *h > 0.0).unwrap_or(f32::MAX);
    let scroll = handle.as_ref().map_or(0.0, |h| h.scroll_offset()[1]);
    blocks.into_iter().enumerate().filter_map(|(i, block)| {
        let line_y = handle.as_ref().and_then(|h| h.y_for_line_col(block.start, 0)).unwrap_or(block.start as f32 * 18.0);
        let y = 8.0 + line_y - scroll;
        if y < 0.0 || y > viewport { return None; }
        let mut r = bar(t);
        for (name, label, choice) in [("current", "Accept current", Choice::Current), ("incoming", "Accept incoming", Choice::Incoming), ("both", "Accept both", Choice::Both)] {
            let (id, block) = (id.to_owned(), block.clone());
            r = r.child(button(format!("conflict-{name}:{i}"), label, t)
                .on_press(move |s: &mut State, tx: &mut Tx| accept(s, &id, &block, choice, tx)));
        }
        // To the right of the marker text, which stays readable when the row is clamped onto its line.
        Some(r.absolute(240.0, (y - 18.0).max(0.0)))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(text: &str, choice: Choice) -> String {
        resolve_text(text, &parse(text)[0], choice).unwrap()
    }

    #[test]
    fn each_choice_replaces_the_block_in_lf_and_crlf() {
        for eol in ["\n", "\r\n"] {
            let text = "a\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> other\nz\n".replace('\n', eol);
            assert_eq!(all(&text, Choice::Current), "a\nours\nz\n".replace('\n', eol));
            assert_eq!(all(&text, Choice::Incoming), "a\ntheirs\nz\n".replace('\n', eol));
            assert_eq!(all(&text, Choice::Both), "a\nours\ntheirs\nz\n".replace('\n', eol));
        }
    }

    #[test]
    fn no_final_newline_stays_without_one() {
        for eol in ["\n", "\r\n"] {
            let text = "a\n<<<<<<<\nours\n=======\n>>>>>>>".replace('\n', eol);
            assert_eq!(all(&text, Choice::Current), "a\nours".replace('\n', eol));
            assert_eq!(all(&text, Choice::Incoming), "a");
        }
    }

    #[test]
    fn diff3_base_is_dropped_from_every_choice() {
        let text = "<<<<<<< a\nours\n||||||| base\nold\n=======\ntheirs\n>>>>>>> b\n";
        assert_eq!(all(text, Choice::Current), "ours\n");
        assert_eq!(all(text, Choice::Both), "ours\ntheirs\n");
    }

    #[test]
    fn several_blocks_resolve_one_at_a_time() {
        let text = "<<<<<<<\n1\n=======\n2\n>>>>>>>\nmid\n<<<<<<<\n3\n=======\n4\n>>>>>>>\n";
        let blocks = parse(text);
        assert_eq!(blocks.len(), 2);
        let next = resolve_text(text, &blocks[1], Choice::Incoming).unwrap();
        assert_eq!(next, "<<<<<<<\n1\n=======\n2\n>>>>>>>\nmid\n4\n");
        assert_eq!(resolve_text(&next, &blocks[1], Choice::Current), None);
    }

    #[test]
    fn nested_and_broken_markers() {
        for text in ["<<<<<<<\na\n=======\nb\n", "<<<<<<<\na\n>>>>>>>\n", "=======\n>>>>>>>\n<<<<<<<\n",
            "<<<<<<<\n=======\n=======\n>>>>>>>\n", "<<<<<<<\n=======\n|||||||\n>>>>>>>\n", "<<<<<<<<<\n=======\n>>>>>>>>>\n"] {
            assert!(parse(text).is_empty(), "{text:?}");
        }
        let nested = "<<<<<<<\n<<<<<<<\na\n=======\nb\n>>>>>>>\n=======\nc\n>>>>>>>\n";
        assert_eq!(parse(nested), [Block { start: 1, base: None, separator: 3, end: 5 }]);
    }
}
