//! Hunk and line staging, unstaging and discarding from Rune's Git diff tabs (`plan 07` items
//! 2 and 7). Requests are keyed `patch` actions carrying the section's complete-diff id and
//! diff-text line numbers; results are never guessed locally. Every success and `stale_diff`
//! reloads the diff and keeps the scroll position.

use std::cell::{Cell as StdCell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use rune::Tx;
use serde_json::{Value, json};

use crate::app::State;
use crate::commands::{Confirm, ConfirmRun};
use crate::diff::{DiffArea, LineKind, Section};
use crate::layout::Tab;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchTarget {
    pub view_key: String,
    pub path: String,
    pub worktree: Option<String>,
    pub area: DiffArea,
    pub diff_id: String,
    pub lines: Vec<usize>,
}

/// A confirmed line discard, held by the dialog until the user confirms it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscardJob {
    pub target: PatchTarget,
    pub project: String,
    pub live: Vec<String>,
}

#[derive(Default)]
pub struct StageState {
    /// Selected diff-text line numbers per view key and section area.
    pub selection: HashMap<String, BTreeSet<usize>>,
    /// Diff views with an in-flight request: their action buttons stay disabled.
    pub running: HashSet<String>,
    /// Last seen scroll offset per diff view, so a reload can keep it.
    scroll: RefCell<HashMap<String, Rc<StdCell<f32>>>>,
}

fn sel_key(view_key: &str, area: DiffArea) -> String { format!("{view_key}\x1f{}", area.as_str()) }

/// The scroll offset handle for one diff view's scroll viewport.
pub fn scroll_handle(s: &State, view_key: &str) -> Rc<StdCell<f32>> {
    s.diff.stage.scroll.borrow_mut().entry(view_key.to_owned()).or_insert_with(|| Rc::new(StdCell::new(0.0))).clone()
}

/// Split a Git diff view key (`git:<worktree>\0<path>`) into worktree and path.
pub fn parse_view_key(view_key: &str) -> Option<(Option<String>, String)> {
    let rest = view_key.strip_prefix("git:")?;
    let (wt, path) = rest.split_once('\0')?;
    Some(((!wt.is_empty()).then(|| wt.to_owned()), path.to_owned()))
}

/// The active tab's Git diff view key, when the focused tab is a Git diff.
pub fn active_view(s: &State) -> Option<String> {
    match s.layout.focused().active_tab()? {
        Tab::Diff(path, worktree) => Some(crate::diff_view::git_key(path, worktree.as_deref())),
        _ => None,
    }
}

pub fn busy(s: &State, view_key: &str) -> bool { s.diff.stage.running.contains(view_key) }

pub fn selected_set(s: &State, view_key: &str, area: DiffArea) -> BTreeSet<usize> {
    s.diff.stage.selection.get(&sel_key(view_key, area)).cloned().unwrap_or_default()
}

pub fn is_selected(s: &State, view_key: &str, area: DiffArea, line: usize) -> bool {
    s.diff.stage.selection.get(&sel_key(view_key, area)).is_some_and(|set| set.contains(&line))
}

/// Toggle one changed diff line in the selection (a single selected line acts as a caret on it).
pub fn toggle_line(s: &mut State, view_key: &str, area: DiffArea, line: usize) {
    let key = sel_key(view_key, area);
    let set = s.diff.stage.selection.entry(key).or_default();
    if !set.remove(&line) { set.insert(line); }
    s.model.bump();
}

pub fn clear_selection(s: &mut State, view_key: &str, area: DiffArea) {
    s.diff.stage.selection.remove(&sel_key(view_key, area));
}

/// The changed diff-text line numbers a section can patch, in ascending order.
pub fn changed_lines(section: &Section) -> Vec<usize> {
    let mut lines: Vec<usize> = section.hunks.iter().flat_map(|h| h.lines.iter())
        .filter(|l| matches!(l.kind, LineKind::Add | LineKind::Del))
        .filter_map(|l| l.diff_line).collect();
    lines.sort_unstable();
    lines.dedup();
    lines
}

/// Selected lines that still exist as `+`/`-` lines of this section.
pub fn valid_selection(s: &State, view_key: &str, area: DiffArea, section: &Section) -> Vec<usize> {
    let chosen = selected_set(s, view_key, area);
    if chosen.is_empty() { return Vec::new(); }
    let available: BTreeSet<usize> = changed_lines(section).into_iter().collect();
    chosen.intersection(&available).copied().collect()
}

fn target(view_key: &str, section: &Section, lines: Vec<usize>) -> Option<PatchTarget> {
    if lines.is_empty() || section.clipped { return None; }
    let area = section.area?;
    let diff_id = section.diff_id.clone().filter(|id| !id.is_empty())?;
    let (worktree, path) = parse_view_key(view_key)?;
    Some(PatchTarget { view_key: view_key.to_owned(), path, worktree, area, diff_id, lines })
}

/// The patch target for every changed line of one hunk, if its section supports line actions.
pub fn hunk_target(view_key: &str, section: &Section, lines: &[crate::diff::DiffLine]) -> Option<PatchTarget> {
    let mut numbers: Vec<usize> = lines.iter()
        .filter(|l| matches!(l.kind, LineKind::Add | LineKind::Del))
        .filter_map(|l| l.diff_line).collect();
    numbers.sort_unstable();
    numbers.dedup();
    target(view_key, section, numbers)
}

/// The patch target for the valid selected lines of one section.
pub fn selection_target(s: &State, view_key: &str, section: &Section) -> Option<PatchTarget> {
    let area = section.area?;
    target(view_key, section, valid_selection(s, view_key, area, section))
}

/// The op (`stage`, `unstage`, `discard`) a section's area offers.
pub fn ops_for(area: DiffArea) -> &'static [&'static str] {
    match area { DiffArea::Staged => &["unstage"], DiffArea::Unstaged => &["stage", "discard"] }
}

pub fn op_label(op: &str, lines: usize) -> String {
    let noun = if lines == 1 { "line" } else { "lines" };
    match op {
        "stage" => format!("Stage {lines} {noun}"),
        "unstage" => format!("Unstage {lines} {noun}"),
        "discard" => format!("Discard {lines} {noun}"),
        _ => format!("Patch {lines} {noun}"),
    }
}

/// A manifest command (`git.stage_selection`, `git.unstage_selection`, `git.discard_selection`).
pub fn command(s: &mut State, op: &str, tx: &mut Tx) {
    let Some(view_key) = active_view(s) else { return };
    let Some((worktree, path)) = parse_view_key(&view_key) else { return };
    let Some(doc) = s.docs.diffs.get(&crate::layout::diff_key(&path, worktree.as_deref())).and_then(|r| r.as_ref().ok()) else { return };
    let want = match op { "unstage" => DiffArea::Staged, _ => DiffArea::Unstaged };
    let mut found = None;
    for file in &doc.files {
        for section in &file.sections {
            if section.area == Some(want) {
                if let Some(t) = selection_target(s, &view_key, section) { found = Some(t); break; }
            }
        }
        if found.is_some() { break; }
    }
    match found {
        Some(t) => submit(s, tx, t, op),
        None => s.notice = Some("Select changed lines in the diff first.".into()),
    }
}

/// Start a line operation for a target (button or manifest command).
pub fn submit(s: &mut State, tx: &mut Tx, target: PatchTarget, op: &str) {
    if busy(s, &target.view_key) { return; }
    if op == "discard" {
        ask_discard(s, target);
        return;
    }
    send_patch(s, target, op, None, None, tx);
}

fn body(target: &PatchTarget, op: &str, live: Option<&[String]>) -> Value {
    let mut b = json!({
        "action": "patch", "path": target.path, "area": target.area.as_str(),
        "op": op, "diff_id": target.diff_id, "lines": target.lines,
    });
    if let Some(w) = &target.worktree { b["worktree"] = json!(w); }
    if let Some(live) = live { b["confirmed_live"] = json!(live); }
    b
}

fn sessions(v: &Value, key: &str) -> Vec<(String, String)> {
    v[key].as_array().into_iter().flatten().filter_map(|x| {
        let id = x["id"].as_str()?.to_owned();
        let label = match x["title"].as_str().filter(|t| !t.is_empty()) { Some(t) => format!("{t} ({id})"), None => id.clone() };
        Some((id, label))
    }).collect()
}

fn discard_text(target: &PatchTarget, working: &[String], idle: &[String]) -> String {
    let n = target.lines.len();
    let noun = if n == 1 { "line" } else { "lines" };
    let names = |l: &[String]| if l.is_empty() { "none".to_owned() } else { l.join(", ") };
    format!("Discard {n} {noun} in {}? This cannot be undone.\nWorking sessions: {}\nIdle sessions: {}",
        target.path, names(working), names(idle))
}

fn ask_discard(s: &mut State, target: PatchTarget) {
    let Some(project) = s.project.clone() else { return };
    if s.diff.stage.running.contains(&target.view_key) { return; }
    // Check the shared editor buffer before asking: a dirty tab would be overwritten by the reload.
    let dirty = s.editor.bufs.values().any(|b| b.dirty() && b.file.path == target.path && match &target.worktree {
        Some(w) => b.file.root.trim_end_matches('/') == w.trim_end_matches('/'),
        None => s.model.projects.get(&project).is_some_and(|p| p.path.trim_end_matches('/') == b.file.root.trim_end_matches('/')),
    });
    if dirty {
        s.notice = Some(format!("Save or revert {} before discarding lines.", target.path));
        s.model.bump();
        return;
    }
    s.diff.stage.running.insert(target.view_key.clone());
    let worktree = target.worktree.clone();
    let query = worktree.as_ref().map(|w| format!("?worktree={}", crate::panes::encode(w))).unwrap_or_default();
    crate::net::send_detailed(&s.handle, "GET", format!("/api/project/{project}/git/live{query}"), None, move |s: &mut State, r, _| {
        s.diff.stage.running.remove(&target.view_key);
        let live = match r {
            Ok(v) => v,
            Err(e) => { s.notice = Some(format!("Could not check working sessions: {e}")); s.model.bump(); return; }
        };
        let (working, idle) = (sessions(&live, "working"), sessions(&live, "idle"));
        let job = DiscardJob { target: target.clone(), project: project.clone(), live: working.iter().map(|w| w.0.clone()).collect() };
        let body = discard_text(&target, &working.iter().map(|w| w.1.clone()).collect::<Vec<_>>(),
            &idle.iter().map(|w| w.1.clone()).collect::<Vec<_>>());
        s.confirm = Some(Confirm::new("Discard lines", body, "Discard", ConfirmRun::DiscardLines(job)));
        s.model.bump();
    });
}

/// The confirmed line discard: send it keyed with the confirmed live sessions.
pub fn run_discard_confirm(s: &mut State, job: DiscardJob, token: Option<u64>, tx: &mut Tx) {
    send_patch(s, job.target.clone(), "discard", Some(job.live.clone()), token, tx);
}

fn send_patch(s: &mut State, target: PatchTarget, op: &str, live: Option<Vec<String>>, token: Option<u64>, tx: &mut Tx) {
    let op = op.to_owned();
    let Some(project) = s.project.clone() else { return };
    if s.diff.stage.running.contains(&target.view_key) { return; }
    s.diff.stage.running.insert(target.view_key.clone());
    s.model.bump();
    let body = body(&target, &op, live.as_deref());
    let job = DiscardJob { target: target.clone(), project: project.clone(), live: live.unwrap_or_default() };
    crate::net::send_keyed_detailed(&s.handle, "POST", format!("/api/project/{project}/git/action"), Some(body), move |s: &mut State, r, tx| {
        s.diff.stage.running.remove(&target.view_key);
        let close = |s: &mut State, err: Option<String>| {
            if let Some(t) = token {
                match err { Some(e) => crate::commands::confirm_done(s, t, Err(e)), None => crate::commands::confirm_done(s, t, Ok(())) }
            }
        };
        match r {
            Ok(_) => {
                clear_selection(s, &target.view_key, target.area);
                let n = target.lines.len();
                let noun = if n == 1 { "line" } else { "lines" };
                let what = match op.as_str() { "stage" => "Staged", "unstage" => "Unstaged", _ => "Discarded" };
                s.notice = Some(format!("{what} {n} {noun} in {}", target.path));
                close(s, None);
                reload_keep_scroll(s, &target, tx);
            }
            Err(e) if e.status == Some(409) && e.code.as_deref() == Some("stale_diff") => {
                clear_selection(s, &target.view_key, target.area);
                s.notice = Some(format!("{} changed on disk; the diff was reloaded and nothing was applied.", target.path));
                close(s, None);
                reload_keep_scroll(s, &target, tx);
            }
            Err(e) if e.status == Some(409) && e.code.as_deref() == Some("worktree_live") => {
                if token.is_some() {
                    // Working sessions changed: ask again with a fresh list rather than retrying silently.
                    s.confirm = None;
                    if let Some(body) = &e.body {
                        let (working, idle) = (sessions(body, "working"), sessions(body, "idle"));
                        let fresh = DiscardJob { target: target.clone(), project: job.project.clone(), live: working.iter().map(|w| w.0.clone()).collect() };
                        let text = discard_text(&target, &working.iter().map(|w| w.1.clone()).collect::<Vec<_>>(),
                            &idle.iter().map(|w| w.1.clone()).collect::<Vec<_>>());
                        s.confirm = Some(Confirm::new("Discard lines", text, "Discard", ConfirmRun::DiscardLines(fresh)));
                    } else {
                        ask_discard(s, target.clone());
                    }
                    s.model.bump();
                } else {
                    s.notice = Some(format!("Git patch failed: {e}"));
                }
            }
            Err(e) => {
                let msg = match e.code.as_deref() {
                    Some("binary") => "Binary files can't be patched by line; stage the whole file instead.".to_owned(),
                    Some("mode_change") => "Mode changes can't be patched by line; stage the whole file instead.".to_owned(),
                    Some("invalid_lines") => format!("Those lines can't be patched: {e}"),
                    Some("patch_check_failed") => format!("Git could not apply the patch, so nothing changed: {e}"),
                    Some("patch_failed") => format!("Git could not apply the patch: {e}"),
                    _ => format!("Git patch failed: {e}"),
                };
                if token.is_some() {
                    close(s, Some(msg));
                } else {
                    s.notice = Some(msg);
                }
            }
        }
        s.model.bump();
    });
    let _ = tx;
}

fn reload_keep_scroll(s: &mut State, target: &PatchTarget, tx: &mut Tx) {
    let y = s.diff.stage.scroll.borrow().get(&target.view_key).map_or(0.0, |c| c.get());
    if y > 0.0 { tx.scroll_to_y(format!("diff-scroll:{}", target.view_key), y); }
    crate::layout::load_diff(s, target.path.clone(), target.worktree.clone());
    crate::panes::load_git(s);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{parse_patch, GitDiffIds};

    fn git_doc_with_line_ids() -> crate::diff::DiffDoc {
        let patch = "diff --git a/a.rs b/a.rs\nindex 1111111..2222222 100644\n--- a/a.rs\n+++ b/a.rs\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n";
        crate::diff::git_doc_with_ids("a.rs", "", patch,
            &crate::diff::FileText::missing(), &crate::diff::FileText::missing(), &crate::diff::FileText::missing(),
            &GitDiffIds { unstaged_id: "sha256:abc".into(), ..Default::default() })
    }

    #[test]
    fn hunk_and_selection_targets_carry_the_section_id_area_and_diff_line_numbers() {
        let doc = git_doc_with_line_ids();
        let section = &doc.files[0].sections[0];
        let lines = &section.hunks[0].lines;
        let t = hunk_target("git:/w\0a.rs", section, lines).expect("unstaged hunk is actionable");
        assert_eq!(t.area, DiffArea::Unstaged);
        assert_eq!(t.diff_id, "sha256:abc");
        assert_eq!(t.lines, vec![6, 7], "the - and + lines, not context or headers");
        assert_eq!(body(&t, "stage", None), json!({
            "action": "patch", "path": "a.rs", "area": "unstaged", "op": "stage",
            "diff_id": "sha256:abc", "lines": [6, 7], "worktree": "/w"
        }));
        assert_eq!(body(&t, "discard", Some(&["s1".to_owned()]))["confirmed_live"], json!(["s1"]));
        assert!(body(&t, "stage", None).get("confirmed_live").is_none());
        assert_eq!(op_label("stage", 3), "Stage 3 lines");
        assert_eq!(op_label("stage", 1), "Stage 1 line");
    }

    #[test]
    fn clipped_binary_and_non_git_sections_offer_no_line_actions() {
        let doc = git_doc_with_line_ids();
        let mut section = doc.files[0].sections[0].clone();
        assert!(hunk_target("git:/w\0a.rs", &section, &section.hunks[0].lines).is_some());
        section.clipped = true;
        assert!(hunk_target("git:/w\0a.rs", &section, &section.hunks[0].lines).is_none(), "clipped sections offer no line actions");
        let mut parsed = parse_patch("@@ -1 +1 @@\n-a\n+b", Some("x")).files.remove(0).sections.remove(0);
        parsed.clipped = false;
        assert!(hunk_target("git:/w\0x", &parsed, &parsed.hunks[0].lines).is_none(), "non-Git sections have no id/area");
        parsed.area = Some(DiffArea::Unstaged);
        assert!(hunk_target("doc:x", &parsed, &parsed.hunks[0].lines).is_none(), "non-Git tabs never offer line actions");
    }

    #[test]
    fn selection_toggles_lines_and_only_valid_plus_minus_lines_are_used() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        let doc = git_doc_with_line_ids();
        let section = &doc.files[0].sections[0];
        let key = "git:/w\0a.rs";
        toggle_line(&mut s, key, DiffArea::Unstaged, 6);
        toggle_line(&mut s, key, DiffArea::Unstaged, 7);
        toggle_line(&mut s, key, DiffArea::Unstaged, 5);
        assert_eq!(selected_set(&s, key, DiffArea::Unstaged).into_iter().collect::<Vec<_>>(), vec![5, 6, 7]);
        let valid = valid_selection(&s, key, DiffArea::Unstaged, section);
        assert_eq!(valid, vec![6, 7], "context line 5 is not patchable");
        assert_eq!(selection_target(&s, key, section).unwrap().lines, vec![6, 7]);
        toggle_line(&mut s, key, DiffArea::Unstaged, 6);
        assert_eq!(valid_selection(&s, key, DiffArea::Unstaged, section), vec![7], "a single line acts as a caret");
        clear_selection(&mut s, key, DiffArea::Unstaged);
        assert!(selection_target(&s, key, section).is_none());
    }

    #[test]
    fn discard_confirmation_names_the_lines_file_and_working_sessions() {
        let doc = git_doc_with_line_ids();
        let section = &doc.files[0].sections[0];
        let t = hunk_target("git:/w\0a.rs", section, &section.hunks[0].lines).unwrap();
        let text = discard_text(&t, &["Fix (s1)".into()], &[]);
        assert!(text.contains("Discard 2 lines in a.rs? This cannot be undone."), "{text}");
        assert!(text.contains("Working sessions: Fix (s1)") && text.contains("Idle sessions: none"), "{text}");
    }

    #[test]
    fn staged_section_offers_only_unstage_and_unstaged_offers_stage_and_discard() {
        assert_eq!(ops_for(DiffArea::Staged), &["unstage"]);
        assert_eq!(ops_for(DiffArea::Unstaged), &["stage", "discard"]);
    }
}
