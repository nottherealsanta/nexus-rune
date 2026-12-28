//! The Source Control panel: commit draft and menu, staged / changes / merge sections, branch and
//! sync controls, stash menu, Git output log and the confirmations for Git actions (plan 25/07).

use std::collections::{BTreeMap, HashMap, HashSet};

use rune::{Color, El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::{ButtonVariant, Dialog, Kit, ScrollBar, Spinner, TextArea};
use serde_json::Value;

use crate::app::State;
use crate::git_actions::{Branch, confirm_action};
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META, MONO};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitChange {
    pub path: String,
    pub status: String,
    pub old_path: Option<String>,
    pub staged: bool,
    pub unstaged: bool,
    pub added: u64,
    pub removed: u64,
    pub staged_added: u64,
    pub staged_removed: u64,
    pub unstaged_added: u64,
    pub unstaged_removed: u64,
}

/// One entry of `GET /git/conflicts`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict { pub path: String, pub code: String }

/// One entry of `GET /git/stash`.
#[derive(Clone, Debug, PartialEq)]
pub struct StashEntry { pub index: u64, pub sha: String, pub message: String, pub time: f64, pub branch: Option<String> }

/// One entry of `GET /git/output`.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputEntry { pub time: f64, pub action: String, pub command: String, pub exit: i64, pub duration_ms: f64, pub output: String, pub clipped: bool }

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Head { pub branch: Option<String>, pub sha: Option<String>, pub detached: bool }

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub worktree: String,
    pub branch: String,
    pub head: Head,
    pub upstream: Option<String>,
    pub ahead: Option<i64>,
    pub behind: Option<i64>,
    pub operation: Option<String>,
    pub conflicts: Vec<Conflict>,
    pub stash_count: usize,
    pub changes: Vec<GitChange>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Section {
    pub name: &'static str,
    pub changes: Vec<GitChange>,
    pub conflicts: Vec<Conflict>,
    pub added: u64,
    pub removed: u64,
}

/// One directory of a section's changed-file tree; `name` is VS Code's compact label (`src/ui`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitTreeFolder {
    pub name: String,
    pub path: String,
    pub folders: Vec<GitTreeFolder>,
    pub files: Vec<GitChange>,
}

#[derive(Default)]
struct TreeBuild {
    name: String,
    path: String,
    folders: BTreeMap<String, TreeBuild>,
    files: Vec<GitChange>,
}

pub fn git_tree(changes: impl IntoIterator<Item = GitChange>) -> GitTreeFolder {
    let mut root = TreeBuild::default();
    for change in changes {
        let mut node = &mut root;
        let parts: Vec<&str> = change.path.split('/').collect();
        for part in &parts[..parts.len().saturating_sub(1)] {
            let path = if node.path.is_empty() { (*part).to_owned() } else { format!("{}/{part}", node.path) };
            node = node.folders.entry((*part).to_owned()).or_insert_with(|| TreeBuild { name: (*part).to_owned(), path, ..TreeBuild::default() });
        }
        node.files.push(change);
    }
    finish(root, false)
}

fn finish(build: TreeBuild, compact: bool) -> GitTreeFolder {
    let mut folder = GitTreeFolder { name: build.name, path: build.path, folders: Vec::new(), files: build.files };
    for child in build.folders.into_values() { folder.folders.push(finish(child, true)); }
    folder.files.sort_by(|a, b| file_name(&a.path).cmp(&file_name(&b.path)).then_with(|| a.path.cmp(&b.path)));
    folder.folders.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()).then_with(|| a.name.cmp(&b.name)));
    if compact && folder.files.is_empty() && folder.folders.len() == 1 {
        let mut child = folder.folders.remove(0);
        child.name = format!("{}/{}", folder.name, child.name);
        return child;
    }
    folder
}

fn file_name(path: &str) -> &str { path.rsplit('/').next().unwrap_or(path) }

pub fn in_git_section(c: &GitChange, section: &str) -> bool {
    if section == "Staged Changes" { c.staged } else { c.status == "??" || c.unstaged }
}

/// The single-letter status: the index side in Staged Changes, the worktree side in Changes.
pub fn git_letter(c: &GitChange, section: &str) -> char {
    if c.status == "??" || c.status.trim().is_empty() { return if section == "Staged Changes" { 'A' } else { 'U' }; }
    let raw = if section == "Staged Changes" { c.status.chars().next() } else { c.status.chars().nth(1).or_else(|| c.status.chars().next()) };
    match raw.unwrap_or(' ') {
        'A' => 'A', 'D' => 'D', 'R' => 'R', 'M' => 'M', 'U' => 'U', '?' => 'U', _ => 'M',
    }
}

pub fn git_letter_color(letter: char, t: &Tokens) -> Color {
    match letter {
        'A' | 'U' => t.success,
        'D' => t.error,
        'R' => t.info,
        'M' => t.warning,
        _ => t.muted,
    }
}

/// The per-section line counts come from the new `staged_*` / `unstaged_*` fields.
pub fn change_counts(c: &GitChange, section: &str) -> (u64, u64) {
    if section == "Staged Changes" { (c.staged_added, c.staged_removed) } else { (c.unstaged_added, c.unstaged_removed) }
}

/// Merge Changes (conflicts, only when present), Staged Changes and Changes. Conflicted paths
/// live only in Merge Changes.
pub fn sections(status: &Status) -> Vec<Section> {
    let conflicted: HashSet<&str> = status.conflicts.iter().map(|c| c.path.as_str()).collect();
    let mut out = Vec::new();
    if !status.conflicts.is_empty() {
        out.push(Section { name: "Merge Changes", conflicts: status.conflicts.clone(), ..Section::default() });
    }
    let staged: Vec<GitChange> = status.changes.iter().filter(|c| !conflicted.contains(c.path.as_str()) && in_git_section(c, "Staged Changes")).cloned().collect();
    let (sa, sr) = staged.iter().fold((0, 0), |a, c| (a.0 + c.staged_added, a.1 + c.staged_removed));
    out.push(Section { name: "Staged Changes", changes: staged, added: sa, removed: sr, ..Section::default() });
    let changed: Vec<GitChange> = status.changes.iter().filter(|c| !conflicted.contains(c.path.as_str()) && in_git_section(c, "Changes")).cloned().collect();
    let (ua, ur) = changed.iter().fold((0, 0), |a, c| (a.0 + c.unstaged_added, a.1 + c.unstaged_removed));
    out.push(Section { name: "Changes", changes: changed, added: ua, removed: ur, ..Section::default() });
    out
}

/// The branch name, or a short commit id when HEAD is detached (or a bare `HEAD` on an unborn
/// branch with no name yet).
pub fn branch_label(status: &Status) -> String {
    if let Some(name) = status.head.branch.as_deref().filter(|b| !b.trim().is_empty()) { return name.to_owned(); }
    if let Some(sha) = status.head.sha.as_deref().filter(|s| !s.is_empty()) { return sha.chars().take(7).collect(); }
    let b = status.branch.trim().trim_start_matches("## ").split("...").next().unwrap_or("").trim();
    if b.is_empty() || b == "HEAD (no branch)" || b.starts_with("HEAD ") { "HEAD".into() } else { if b.len() > 7 && b.chars().all(|c| c.is_ascii_hexdigit()) { b.chars().take(7).collect() } else { b.to_owned() } }
}

/// Operations that must be finished in a terminal: Core refuses their mutations.
pub fn terminal_operation(status: &Status) -> Option<&'static str> {
    match status.operation.as_deref()? {
        "rebase" => Some("rebase"),
        "cherry-pick" => Some("cherry-pick"),
        "revert" => Some("revert"),
        "bisect" => Some("bisect"),
        _ => None,
    }
}

pub fn operation_banner(operation: &str) -> String {
    format!("{operation} in progress — finish or abort it in a terminal")
}

/// Whether an action is refused while a rebase/cherry-pick/revert/bisect runs. `resolve`, refresh and
/// output are reads/conflict resolution Core allows during those operations.
pub fn refused_by_operation(status: &Status, action: &str) -> bool {
    terminal_operation(status).is_some() && !matches!(action, "resolve" | "refresh" | "output")
}

/// Amend rewrites a commit already pushed when `ahead` is 0.
pub fn amend_warning(status: &Status) -> Option<&'static str> {
    (status.ahead == Some(0)).then_some("Amending a commit already on the upstream rewrites published history.")
}

pub fn discard_prompt(files: &[(&str, bool)]) -> String {
    let untracked = files.iter().any(|(_, u)| *u);
    let what = match files {
        [(path, _)] => format!("Discard changes to {path}?"),
        _ => format!("Discard changes to {} files?", files.len()),
    };
    if untracked { format!("{what} Untracked files will be deleted. This cannot be undone.") }
    else { format!("{what} This cannot be undone.") }
}

pub fn stash_drop_prompt(entry: &StashEntry) -> String {
    let label = if entry.message.is_empty() { entry.sha.chars().take(7).collect::<String>() } else { entry.message.clone() };
    format!("Drop stash entry “{label}”? This cannot be undone.")
}

pub fn short_error(e: &str) -> String {
    let line = e.lines().find(|l| !l.trim().is_empty()).unwrap_or(e).trim();
    if line.chars().count() > 140 { line.chars().take(139).collect::<String>() + "…" } else { line.to_owned() }
}

pub fn commit_shortcut(ev: &KeyEvent, focused: bool) -> bool {
    focused && ev.key == Key::Enter && (ev.mods.cmd || ev.mods.ctrl) && !ev.mods.shift && !ev.mods.alt
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prefs { pub list: bool, pub signoff: bool }

impl Prefs {
    fn parse(raw: &str) -> Option<Prefs> {
        let v: Value = serde_json::from_str(raw).ok()?;
        Some(Prefs { list: v.get("list").and_then(Value::as_bool).unwrap_or(false), signoff: v.get("signoff").and_then(Value::as_bool).unwrap_or(false) })
    }
    fn json(&self) -> String { format!("{{\"list\":{},\"signoff\":{}}}", self.list, self.signoff) }
}

#[cfg(not(target_arch = "wasm32"))]
fn pref_path() -> Option<std::path::PathBuf> {
    std::env::var_os("NEXUS10_HOME").map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".nexus")))
        .map(|h| h.join("rune-scm.json"))
}
#[cfg(not(target_arch = "wasm32"))]
pub fn load_prefs() -> Prefs {
    pref_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| Prefs::parse(&s)).unwrap_or_default()
}
#[cfg(not(target_arch = "wasm32"))]
pub fn save_prefs(p: &Prefs) {
    if let Some(path) = pref_path() {
        if let Some(parent) = path.parent() { let _ = std::fs::create_dir_all(parent); }
        let _ = std::fs::write(path, p.json());
    }
}
#[cfg(target_arch = "wasm32")]
pub fn load_prefs() -> Prefs {
    use wasm_bindgen::JsCast;
    (|| {
        let storage = js_sys::Reflect::get(&wasm_bindgen::JsValue::from(web_sys::window()?), &wasm_bindgen::JsValue::from_str("localStorage")).ok()?;
        let f: js_sys::Function = js_sys::Reflect::get(&storage, &wasm_bindgen::JsValue::from_str("getItem")).ok()?.dyn_into().ok()?;
        f.call1(&storage, &wasm_bindgen::JsValue::from_str("nexus.rune.scm")).ok()?.as_string().and_then(|s| Prefs::parse(&s))
    })().unwrap_or_default()
}
#[cfg(target_arch = "wasm32")]
pub fn save_prefs(p: &Prefs) {
    use wasm_bindgen::JsCast;
    let _ = (|| -> Option<()> {
        let window = web_sys::window()?;
        let storage = js_sys::Reflect::get(&wasm_bindgen::JsValue::from(window), &wasm_bindgen::JsValue::from_str("localStorage")).ok()?;
        let f: js_sys::Function = js_sys::Reflect::get(&storage, &wasm_bindgen::JsValue::from_str("setItem")).ok()?.dyn_into().ok()?;
        f.call2(&storage, &wasm_bindgen::JsValue::from_str("nexus.rune.scm"), &wasm_bindgen::JsValue::from_str(&p.json())).ok()?;
        Some(())
    })();
}

pub struct Scm {
    pub project: Option<String>,
    pub selected: Option<String>,
    pub worktree: Option<String>,
    pub worktrees: Vec<(String, String)>,
    pub worktree_picker: bool,
    pub seq: u64,
    pub status: Option<Result<Status, String>>,
    pub branches: Vec<Branch>,
    pub push_upstream: Option<(String, String)>,
    pub error_raw_open: bool,
    pub open: HashSet<String>,
    pub hover: Option<String>,
    pub focus: Option<String>,
    /// The commit message box for the selected worktree.
    pub draft: TextEdit,
    /// Saved drafts of the other worktrees, keyed by worktree path (empty string for the default).
    pub drafts: HashMap<String, String>,
    pub last_message: Option<String>,
    pub amend_warning: bool,
    pub prefs: Prefs,
    pub commit_menu: bool,
    pub stash_menu: bool,
    pub stash: Option<Result<Vec<StashEntry>, String>>,
    pub output_open: bool,
    pub output: Option<Result<Vec<OutputEntry>, String>>,
    pub running: bool,
    /// What the location line asked for (`switch`, `sync`, `push`), done when the status now loading arrives.
    pub line_press: Option<&'static str>,
    pub error: Option<String>,
    pub log_seq: u64,
    pub stash_seq: u64,
    pub output_seq: u64,
}

impl Default for Scm {
    fn default() -> Scm {
        let prefs = load_prefs();
        Scm { project: None, selected: None, worktree: None, worktrees: Vec::new(), worktree_picker: false, seq: 0,
            status: None, branches: Vec::new(), push_upstream: None, error_raw_open: false, open: HashSet::new(),
            hover: None, focus: None, draft: TextEdit::new(""), drafts: HashMap::new(), last_message: None,
            amend_warning: false, prefs, commit_menu: false, stash_menu: false, stash: None, output_open: false,
            output: None, running: false, line_press: None, error: None, log_seq: 0, stash_seq: 0, output_seq: 0 }
    }
}

impl Scm {
    /// Save the active draft text under the current worktree.
    pub fn save_draft(&mut self) { self.drafts.insert(slot_key(self.worktree.as_deref()), self.draft.text.clone()); }
    /// Forget the active worktree's draft after a successful commit.
    pub fn clear_draft(&mut self) {
        self.drafts.remove(&slot_key(self.worktree.as_deref()));
        self.draft = TextEdit::new("");
    }
    pub fn set_worktree(&mut self, path: Option<String>) {
        self.save_draft();
        self.worktree = path;
        let text = self.drafts.get(&slot_key(self.worktree.as_deref())).cloned().unwrap_or_default();
        self.draft = TextEdit::new(&text);
        self.selected = None;
        self.focus = None;
        self.commit_menu = false;
        self.stash_menu = false;
        self.amend_warning = false;
        self.error = None;
        self.status = None;
        self.stash = None;
        self.line_press = None;
    }
    pub fn set_signoff(&mut self, on: bool) { self.prefs.signoff = on; save_prefs(&self.prefs); }
    pub fn set_list(&mut self, list: bool) { self.prefs.list = list; save_prefs(&self.prefs); }
}

pub fn slot_key(worktree: Option<&str>) -> String { worktree.unwrap_or("").to_owned() }

/// A reply belongs to the current request only when both the load generation and the selected
/// worktree still match (a worktree switch drops replies for the old one).
pub fn stale_reply(seq: u64, current_seq: u64, worktree: &Option<String>, current_worktree: &Option<String>) -> bool {
    seq != current_seq || worktree != current_worktree
}

pub fn parse_status(v: &Value) -> Status {
    let s_ = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    let n_ = |v: &Value, k: &str| v.get(k).and_then(Value::as_i64);
    let head_v = v.get("head").cloned().unwrap_or(Value::Null);
    let head = Head {
        branch: head_v.get("branch").and_then(Value::as_str).map(str::to_owned),
        sha: head_v.get("sha").and_then(Value::as_str).map(str::to_owned),
        detached: head_v.get("detached").and_then(Value::as_bool).unwrap_or(false),
    };
    let changes = v["changes"].as_array().into_iter().flatten().map(|c| {
        let staged = c.get("staged").and_then(Value::as_bool).unwrap_or(false);
        let unstaged = c.get("unstaged").and_then(Value::as_bool).unwrap_or(false);
        let added = c.get("added").and_then(Value::as_u64).unwrap_or(0);
        let removed = c.get("removed").and_then(Value::as_u64).unwrap_or(0);
        let staged_added = c.get("staged_added").and_then(Value::as_u64).unwrap_or(if staged { added } else { 0 });
        let staged_removed = c.get("staged_removed").and_then(Value::as_u64).unwrap_or(if staged { removed } else { 0 });
        let unstaged_added = c.get("unstaged_added").and_then(Value::as_u64).unwrap_or(if unstaged && !staged { added } else { 0 });
        let unstaged_removed = c.get("unstaged_removed").and_then(Value::as_u64).unwrap_or(if unstaged && !staged { removed } else { 0 });
        GitChange { path: s_(c, "path"), status: s_(c, "status"), old_path: c.get("old_path").and_then(Value::as_str).map(str::to_owned),
            staged, unstaged, added, removed, staged_added, staged_removed, unstaged_added, unstaged_removed }
    }).collect();
    let conflicts = v["conflicts"].as_array().into_iter().flatten().filter_map(|c| Some(Conflict {
        path: c["path"].as_str()?.to_owned(), code: c["code"].as_str().unwrap_or("UU").to_owned() })).collect();
    let mut status = Status {
        worktree: s_(v, "worktree"), branch: s_(v, "branch"), head,
        upstream: v.get("upstream").and_then(Value::as_str).map(str::to_owned),
        ahead: n_(v, "ahead"), behind: n_(v, "behind"),
        operation: v.get("operation").and_then(Value::as_str).filter(|o| !o.is_empty()).map(str::to_owned),
        conflicts, stash_count: v.get("stash_count").and_then(Value::as_u64).unwrap_or(0) as usize,
        changes,
    };
    // Older test/status shapes carry only the porcelain `branch` header.
    if status.head.branch.is_none() && !status.head.detached {
        let b = status.branch.trim().trim_start_matches("## ").split("...").next().unwrap_or("").trim();
        if !b.is_empty() && b != "HEAD (no branch)" && !b.starts_with("HEAD ") { status.head.branch = Some(b.to_owned()); }
        else if b.starts_with("HEAD (") || v.get("head").is_some() { status.head.detached = true; }
    }
    status
}

pub fn parse_stash(v: &Value) -> Vec<StashEntry> {
    v["entries"].as_array().into_iter().flatten().filter_map(|e| Some(StashEntry {
        index: e.get("index").and_then(Value::as_u64).unwrap_or(0),
        sha: e["sha"].as_str()?.to_owned(),
        message: e.get("message").and_then(Value::as_str).unwrap_or_default().to_owned(),
        time: e.get("time").and_then(Value::as_f64).unwrap_or(0.0),
        branch: e.get("branch").and_then(Value::as_str).map(str::to_owned),
    })).collect()
}

pub fn parse_output(v: &Value) -> Vec<OutputEntry> {
    v["entries"].as_array().into_iter().flatten().map(|e| OutputEntry {
        time: e.get("time").and_then(Value::as_f64).unwrap_or(0.0),
        action: e.get("action").and_then(Value::as_str).unwrap_or_default().to_owned(),
        command: e.get("command").and_then(Value::as_str).unwrap_or_default().to_owned(),
        exit: e.get("exit").and_then(Value::as_i64).unwrap_or(0),
        duration_ms: e.get("duration_ms").and_then(Value::as_f64).unwrap_or(0.0),
        output: e.get("output").and_then(Value::as_str).unwrap_or_default().to_owned(),
        clipped: e.get("clipped").and_then(Value::as_bool).unwrap_or(false),
    }).collect()
}

pub fn parse_branches(v: &Value) -> Vec<Branch> {
    v["branches"].as_array().into_iter().flatten().filter_map(|b| Some(Branch {
        name: b["name"].as_str()?.to_owned(), local: b["local"].as_bool().unwrap_or(false), current: b["current"].as_bool().unwrap_or(false) })).collect()
}

pub fn encode(s: &str) -> String { crate::panes::encode(s) }

#[cfg(test)]
mod tests {
    use super::*;

    fn change(path: &str, status: &str, staged: bool, unstaged: bool) -> GitChange {
        GitChange { path: path.into(), status: status.into(), old_path: None, staged, unstaged, added: 0, removed: 0,
            staged_added: 0, staged_removed: 0, unstaged_added: 0, unstaged_removed: 0 }
    }

    #[test]
    fn sections_put_conflicts_first_and_use_staged_and_unstaged_counts() {
        let mut a = change("a.rs", "MM", true, true);
        a.staged_added = 3; a.staged_removed = 1; a.unstaged_added = 4; a.unstaged_removed = 2;
        let mut u = change("new.txt", "??", false, true);
        u.unstaged_added = 7;
        let status = Status {
            head: Head { branch: Some("main".into()), sha: Some("abc".into()), detached: false },
            conflicts: vec![Conflict { path: "c.rs".into(), code: "UU".into() }],
            changes: vec![a, u, change("c.rs", "UU", false, true)],
            ..Status::default()
        };
        let s = sections(&status);
        assert_eq!(s.iter().map(|x| x.name).collect::<Vec<_>>(), ["Merge Changes", "Staged Changes", "Changes"]);
        assert_eq!(s[0].conflicts.len(), 1);
        assert_eq!((s[1].changes.len(), s[1].added, s[1].removed), (1, 3, 1), "staged uses staged_* fields");
        assert_eq!(s[2].changes.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(), ["a.rs", "new.txt"], "conflicts grouped out of Changes");
        assert_eq!((s[2].added, s[2].removed), (11, 2), "changes use unstaged_* fields");
        assert_eq!(change_counts(&s[1].changes[0], "Staged Changes"), (3, 1));
        assert_eq!(change_counts(&s[2].changes[0], "Changes"), (4, 2));
    }

    #[test]
    fn merge_changes_only_appears_with_conflicts() {
        let no = Status { head: Head { branch: Some("main".into()), ..Head::default() }, ..Status::default() };
        assert_eq!(sections(&no).iter().map(|s| s.name).collect::<Vec<_>>(), ["Staged Changes", "Changes"]);
    }

    #[test]
    fn untracked_status_letter_is_u_and_tree_compacts_chains() {
        let untracked = change("new.txt", "??", false, true);
        assert_eq!(git_letter(&untracked, "Changes"), 'U');
        let chain = git_tree([change("a/b/c/d.txt", "??", false, true)]);
        assert_eq!(chain.folders[0].name, "a/b/c");
        assert_eq!(chain.folders[0].files[0].path, "a/b/c/d.txt");
    }

    #[test]
    fn branch_label_uses_short_sha_when_detached_and_name_on_unborn_head() {
        let detached = Status { head: Head { branch: None, sha: Some("0123456789abcdef".into()), detached: true }, ..Status::default() };
        assert_eq!(branch_label(&detached), "0123456");
        let unborn = Status { branch: "main".into(), head: Head { branch: Some("main".into()), sha: None, detached: false }, ..Status::default() };
        assert_eq!(branch_label(&unborn), "main");
    }

    #[test]
    fn amend_warns_only_when_ahead_is_zero() {
        let mut st = Status { ahead: Some(0), ..Status::default() };
        assert!(amend_warning(&st).is_some());
        st.ahead = Some(1);
        assert!(amend_warning(&st).is_none());
        st.ahead = None;
        assert!(amend_warning(&st).is_none());
    }

    #[test]
    fn operation_banner_names_the_operation_and_disables_its_mutations() {
        for op in ["rebase", "cherry-pick", "revert", "bisect"] {
            let st = Status { operation: Some(op.into()), ..Status::default() };
            assert_eq!(terminal_operation(&st), Some(op));
            assert!(operation_banner(op).contains(op) && operation_banner(op).contains("terminal"));
            assert!(refused_by_operation(&st, "commit"));
            assert!(refused_by_operation(&st, "sync"));
            assert!(refused_by_operation(&st, "stage_all"));
            assert!(!refused_by_operation(&st, "resolve"));
        }
        let merge = Status { operation: Some("merge".into()), ..Status::default() };
        assert_eq!(terminal_operation(&merge), None, "a merge can be finished with resolve and commit");
        assert!(!refused_by_operation(&merge, "commit"));
    }

    #[test]
    fn discard_prompt_names_the_file_or_count_and_says_untracked_are_deleted() {
        let one = discard_prompt(&[("a.txt", false)]);
        assert!(one.contains("a.txt") && !one.contains("Untracked"));
        let untracked = discard_prompt(&[("new.txt", true)]);
        assert!(untracked.contains("new.txt") && untracked.contains("will be deleted"));
        let many = discard_prompt(&[("a.txt", false), ("b.txt", false), ("c.txt", true)]);
        assert!(many.contains("3 files") && many.contains("Untracked files will be deleted"));
    }

    #[test]
    fn cmd_enter_commits_only_while_the_box_is_focused() {
        let ev = KeyEvent { key: Key::Enter, mods: rune::Mods { cmd: true, ..rune::Mods::default() } };
        assert!(commit_shortcut(&ev, true));
        assert!(!commit_shortcut(&ev, false));
        let plain = KeyEvent::from(Key::Enter);
        assert!(!commit_shortcut(&plain, true));
        let shift = KeyEvent { key: Key::Enter, mods: rune::Mods { cmd: true, shift: true, ..rune::Mods::default() } };
        assert!(!commit_shortcut(&shift, true));
    }

    #[test]
    fn prefs_round_trip_tree_list_and_signoff() {
        let p = Prefs { list: true, signoff: true };
        assert_eq!(Prefs::parse(&p.json()), Some(p));
        assert_eq!(Prefs::parse("{\"list\":false,\"signoff\":true}"), Some(Prefs { list: false, signoff: true }));
    }

    #[test]
    fn a_reply_for_an_older_generation_or_worktree_is_stale() {
        let a = Some("/w/a".to_owned());
        let b = Some("/w/b".to_owned());
        assert!(!stale_reply(3, 3, &a, &a));
        assert!(stale_reply(2, 3, &a, &a), "an older load generation is dropped");
        assert!(stale_reply(3, 3, &a, &b), "a reply for the previous worktree is dropped after switching");
    }

    #[test]
    fn a_failed_or_refreshed_load_keeps_the_draft() {
        let mut scm = Scm { prefs: Prefs::default(), ..Scm::default() };
        scm.set_worktree(Some("/w/a".into()));
        scm.draft = TextEdit::new("keep me");
        // A refresh replaces status/stash replies but never touches the draft or saved drafts.
        scm.status = Some(Err("network".into()));
        scm.stash = Some(Err("network".into()));
        assert_eq!(scm.draft.text, "keep me");
        assert_eq!(scm.drafts.get("/w/a").map(String::as_str), None);
        scm.save_draft();
        assert_eq!(scm.drafts.get("/w/a").map(String::as_str), Some("keep me"));
    }

    #[test]
    fn drafts_are_kept_per_worktree_and_cleared_only_on_commit() {
        let mut scm = Scm { prefs: Prefs::default(), ..Scm::default() };
        scm.set_worktree(Some("/w/a".into()));
        scm.draft = TextEdit::new("first draft");
        scm.set_worktree(Some("/w/b".into()));
        assert_eq!(scm.draft.text, "");
        scm.draft = TextEdit::new("second draft");
        scm.set_worktree(Some("/w/a".into()));
        assert_eq!(scm.draft.text, "first draft");
        scm.draft = TextEdit::new("edited draft");
        scm.set_worktree(Some("/w/b".into()));
        assert_eq!(scm.draft.text, "second draft");
        scm.set_worktree(Some("/w/a".into()));
        assert_eq!(scm.draft.text, "edited draft");
        scm.clear_draft();
        assert_eq!(scm.draft.text, "");
        scm.set_worktree(Some("/w/b".into()));
        assert_eq!(scm.draft.text, "second draft");
    }
}

// ------------------------------------------------------------------------------------------ loading

pub fn load(s: &mut State) {
    // Whatever makes Source Control read again may have changed the location line's checkout too.
    s.line_git.stale = true;
    let Some(project) = s.project.clone() else { return };
    if s.scm.project.as_deref() != Some(project.as_str()) {
        let prefs = s.scm.prefs.clone();
        s.scm = Scm { project: Some(project.clone()), prefs, ..Scm::default() };
    }
    let seq = { s.scm.seq += 1; s.scm.seq };
    let listing_project = project.clone();
    net::send(&s.handle, "GET", format!("/api/project/{project}/worktrees"), None, move |s: &mut State, r, _| {
        if s.scm.project != Some(listing_project.clone()) { return; }
        if let Ok(v) = r {
            s.scm.worktrees = v["worktrees"].as_array().into_iter().flatten().filter_map(|w| {
                let path = w["path"].as_str()?.to_owned();
                let branch = w["branch"].as_str().unwrap_or("detached");
                Some((path.clone(), format!("{} · {branch}", path.trim_end_matches('/').rsplit('/').next().unwrap_or(&path))))
            }).collect();
        }
    });
    let worktree = s.scm.worktree.clone();
    let query = worktree.as_ref().map(|w| format!("?worktree={}", encode(w))).unwrap_or_default();
    let q_status = query.clone();
    let project_status = project.clone();
    net::send(&s.handle, "GET", format!("/api/project/{project}/git{q_status}"), None, move |s: &mut State, r, _| {
        if stale_reply(seq, s.scm.seq, &worktree, &s.scm.worktree) || s.scm.project != Some(project_status.clone()) { return; }
        if let Ok(v) = &r {
            s.scm.branches = parse_branches(v);
            s.scm.push_upstream = v["push_upstream"]["remote"].as_str().zip(v["push_upstream"]["branch"].as_str()).map(|(r, b)| (r.to_owned(), b.to_owned()));
        }
        let press = s.scm.line_press.take().filter(|_| r.is_ok());
        s.scm.status = Some(r.map(|v| parse_status(&v)));
        // Only while the line still names this checkout.
        match press.filter(|_| crate::ui::line_checkout(s, s.model.selected()).is_some_and(|l| l.shown)) {
            Some("switch") => {
                s.git_ui.picker = true;
                s.git_ui.remote_open = false;
                s.git_ui.from_open = false;
            }
            Some(action) => confirm_action(s, action, None),
            None => {}
        }
    });
    let q_log = if query.is_empty() { "?limit=1".to_owned() } else { format!("{query}&limit=1") };
    let worktree_log = s.scm.worktree.clone();
    let seq_log = seq;
    let project_log = project.clone();
    net::send(&s.handle, "GET", format!("/api/project/{project_log}/git/log{q_log}"), None, move |s: &mut State, r, _| {
        if stale_reply(seq_log, s.scm.seq, &worktree_log, &s.scm.worktree) { return; }
        if let Ok(v) = r {
            if let Some(first) = v["commits"].as_array().and_then(|a| a.first()) {
                s.scm.last_message = first.get("subject").and_then(Value::as_str).map(str::to_owned);
            } else {
                s.scm.last_message = None;
            }
        } else {
            s.scm.last_message = None;
        }
    });
    let q_stash = query.clone();
    let worktree_stash = s.scm.worktree.clone();
    let stash_seq = { s.scm.stash_seq += 1; s.scm.stash_seq };
    let project_stash = project.clone();
    net::send(&s.handle, "GET", format!("/api/project/{project_stash}/git/stash{q_stash}"), None, move |s: &mut State, r, _| {
        if stale_reply(seq, s.scm.seq, &worktree_stash, &s.scm.worktree) || s.scm.stash_seq != stash_seq { return; }
        s.scm.stash = Some(r.map(|v| parse_stash(&v)));
    });
}

pub fn ensure(s: &mut State) {
    if s.project.is_some() && s.scm.project != s.project { load(s); }
}

pub fn load_output(s: &mut State) {
    let Some(project) = s.project.clone() else { return };
    let worktree = s.scm.worktree.clone();
    let query = worktree.as_ref().map(|w| format!("?worktree={}", encode(w))).unwrap_or_default();
    s.scm.output_seq += 1;
    let seq = s.scm.output_seq;
    net::send(&s.handle, "GET", format!("/api/project/{project}/git/output{query}"), None, move |s: &mut State, r, _| {
        if s.scm.output_seq != seq || s.scm.worktree != worktree || s.scm.project != Some(project) { return; }
        s.scm.output = Some(r.map(|v| parse_output(&v)));
    });
}

pub fn open_output(s: &mut State) {
    s.scm.output_open = true;
    s.scm.output = None;
    load_output(s);
}

pub fn select_worktree(s: &mut State, path: Option<String>) {
    s.scm.set_worktree(path);
    s.scm.worktree_picker = false;
    load(s);
}

/// The draft is cleared only after the commit succeeds.
pub fn commit_succeeded(s: &mut State, worktree: Option<&str>) {
    let key = slot_key(worktree);
    s.scm.drafts.remove(&key);
    if slot_key(s.scm.worktree.as_deref()) == key { s.scm.draft = TextEdit::new(""); }
    s.scm.amend_warning = false;
}

/// Stage or unstage one path (no live confirmation needed).
pub fn git_action(s: &mut State, action: &'static str, path: String) {
    let Some(project) = s.project.clone() else { return };
    if let Some(Ok(st)) = &s.scm.status {
        if refused_by_operation(st, action) {
            s.notice = Some(operation_banner(terminal_operation(st).unwrap_or("operation")));
            return;
        }
    }
    let mut body = serde_json::json!({"action": action, "paths": [path]});
    if let Some(w) = &s.scm.worktree { body["worktree"] = serde_json::json!(w); }
    s.scm.running = true;
    net::send_keyed_detailed(&s.handle, "POST", format!("/api/project/{project}/git/action"), Some(body), move |s: &mut State, r, _| {
        s.scm.running = false;
        if let Err(e) = r {
            let short = short_error(&e.to_string());
            s.scm.error = Some(short.clone());
            s.notice = Some(format!("Git {action} failed: {short}"));
        } else {
            s.scm.error = None;
        }
        load(s);
    });
}

/// `stage_all` and `unstage_all` (no confirmation).
pub fn simple_action(s: &mut State, action: &'static str) {
    let Some(project) = s.project.clone() else { return };
    if let Some(Ok(st)) = &s.scm.status {
        if refused_by_operation(st, action) {
            s.notice = Some(operation_banner(terminal_operation(st).unwrap_or("operation")));
            return;
        }
    }
    let mut body = serde_json::json!({"action": action});
    if let Some(w) = &s.scm.worktree { body["worktree"] = serde_json::json!(w); }
    s.scm.running = true;
    net::send_keyed_detailed(&s.handle, "POST", format!("/api/project/{project}/git/action"), Some(body), move |s: &mut State, r, _| {
        s.scm.running = false;
        if let Err(e) = r {
            let short = short_error(&e.to_string());
            s.scm.error = Some(short.clone());
            s.notice = Some(format!("Git {} failed: {short}", action.replace('_', " ")));
        } else {
            s.scm.error = None;
        }
        load(s);
    });
}

/// `resolve` one conflicted path (`keep`: working, ours, theirs, delete). No confirmation.
pub fn resolve(s: &mut State, path: String, keep: &'static str) {
    let Some(project) = s.project.clone() else { return };
    let mut body = serde_json::json!({"action": "resolve", "path": path, "keep": keep});
    if let Some(w) = &s.scm.worktree { body["worktree"] = serde_json::json!(w); }
    let shown = path.clone();
    net::send_keyed_detailed(&s.handle, "POST", format!("/api/project/{project}/git/action"), Some(body), move |s: &mut State, r, _| {
        match r {
            Ok(_) => { s.scm.error = None; }
            Err(e) if e.code.as_deref() == Some("markers_left") => {
                let msg = format!("Conflict markers remain in {shown}; resolve them before marking resolved.");
                s.scm.error = Some(msg.clone());
                s.notice = Some(msg);
            }
            Err(e) => {
                let short = short_error(&e.to_string());
                s.scm.error = Some(short.clone());
                s.notice = Some(format!("Git resolve failed: {short}"));
            }
        }
        load(s);
    });
}

// ----------------------------------------------------------------------------------------------- pane

fn commit_from_box(s: &mut State) {
    if let Some(Ok(st)) = &s.scm.status {
        if let Some(op) = terminal_operation(st) { s.notice = Some(operation_banner(op)); return; }
    }
    if s.scm.draft.text.trim().is_empty() { s.notice = Some("Write a commit message first.".into()); return; }
    crate::git_actions::confirm_commit(s, false, false);
}

fn error_view(s: &State, e: &str, t: &Tokens) -> El {
    let not_repo = e.to_ascii_lowercase().contains("not a git repository")
        || e.to_ascii_lowercase().contains("not inside a git repository");
    let mut box_ = col().w_full().px(8.0).gap(6.0).key("error");
    if not_repo {
        box_ = box_.child(text("Not a Git repository").font(BASE).color(t.secondary).key("not-repo"));
    } else {
        box_ = box_.child(text("Could not read Git status").font(BASE).color(t.secondary).key("git-error-summary"));
    }
    let arrow = if s.scm.error_raw_open { "▾" } else { "▸" };
    box_ = box_.child(
        row().key("git-error-details-toggle").h(24.0).px(6.0).gap(6.0).center_y().radius(3.0).hover_fill(t.hover)
            .role("button").label("Show details")
            .child(text(arrow).font(META).color(t.muted))
            .child(text("Details").font(META).color(t.muted))
            .on_press(|s: &mut State| s.scm.error_raw_open = !s.scm.error_raw_open),
    );
    if s.scm.error_raw_open {
        box_ = box_.child(
            col().key("git-error-raw").w_full().padding(8.0).radius(3.0).fill(t.panel).border(1.0, t.border)
                .child(text(e.to_owned()).font(META).color(t.muted).wrap().selectable(true)),
        );
    }
    box_
}

pub struct BranchFit<'a> {
    /// The line's own status when Source Control shows another checkout.
    pub other: Option<&'a crate::line_git::LineStatus>,
    /// The branch as drawn, `None` to leave it out.
    pub branch: Option<String>,
    pub upstream_label: bool,
    pub sync: bool,
}

fn branch_button(s: &State, t: &Tokens, shown: El, detached: bool) -> El {
    let mut b = row().key("branch-name").h(24.0).px(8.0).center_y().shrink().min_w(0.0).radius(3.0).hover_fill(t.hover).role("button")
        .child(shown.truncate().shrink().min_w(0.0));
    if detached { b = b.child(text("detached").font(META).color(t.muted)); }
    crate::ui::keyed(b, s.is_phone()).focus_ring(2.0, -2.0, t.accent)
}

/// The composer's location line's branch button, in the path's type; `shown` is `branch` as far as there is room.
pub fn line_branch_button(s: &State, t: &Tokens, shown: String, branch: &str, detached: bool) -> El {
    let label = format!("Switch branch: {branch}");
    branch_button(s, t, text(shown).font(MONO).color(t.muted), detached).label(label.clone()).help(label).on_press(crate::ui::switch_line_branch)
}

/// The branch picker button and sync/publish button, shared by the pane footer and the composer's
/// status area. `k` is optional so the status area can draw it without a kit in tests. `fit` is what
/// the composer's narrow location line has room for; `None` draws everything.
pub fn branch_sync_controls(s: &State, k: Option<&Kit>, t: &Tokens, fit: Option<&BranchFit<'_>>) -> El {
    let mut r = row().key("scm-branch-sync").gap(4.0).center_y().shrink().min_w(0.0).clip_rounded(0.0);
    let other = fit.and_then(|f| f.other);
    let st = if let Some(other) = other { &other.status } else {
        let Some(Ok(st)) = &s.scm.status else {
            let Some(Err(_)) = &s.scm.status else {
                return r.child(text("Reading Git…").font(META).color(t.muted));
            };
            return r;
        };
        st
    };
    let has_push = other.map_or_else(|| s.scm.push_upstream.is_some(), |o| o.push_upstream);
    let running = other.is_none() && s.scm.running;
    // Another checkout's controls point Source Control there before anything runs.
    let press = move |action: &'static str| {
        let own = other.is_none();
        move |s: &mut State, tx: &mut Tx| if own { confirm_action(s, action, None) } else { crate::ui::press_line(s, tx, action) }
    };
    let blocked = refused_by_operation(st, "refresh_block");
    let _ = blocked;
    let branch = branch_label(st);
    if let Some(f) = fit {
        if let Some(shown) = f.branch.clone() { r = r.child(line_branch_button(s, t, shown, &branch, st.head.detached)); }
    } else {
        let b = branch_button(s, t, text(branch.clone()).font(BASE).color(t.text), st.head.detached).label(format!("Branch: {branch}"));
        r = r.child(b.on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "git.switch", tx)));
    }
    if fit.is_some_and(|f| !f.sync) { return r; }
    // Rings inside these: the footer row clips, and would cut an outer one to a sliver.
    let inside = |el: El| el.focus_ring(2.0, -2.0, t.accent);
    if let Some(up) = &st.upstream {
        let behind = st.behind.unwrap_or(0);
        let ahead = st.ahead.unwrap_or(0);
        let disabled = refused_by_operation(st, "sync");
        let mut sync = el().key("git-sync").h(24.0).px(8.0).gap(4.0).center_y().radius(3.0).role("button")
            .label(format!("Sync, behind {behind}, ahead {ahead}"))
            .help(format!("Pull and push with {up} (git.sync)"))
            .child(if running {
                match k { Some(k) => Spinner::new().size(11.0).color(t.secondary).build(k), None => text("…").font(META).color(t.secondary) }
            } else { text(format!("↓{behind} ↑{ahead}")).font(META).color(if disabled { t.muted } else { t.secondary }) });
        if !disabled { sync = inside(crate::ui::keyed(sync, s.is_phone())).hover_fill(t.hover).on_press(press("sync")); }
        r = r.child(sync);
    } else if has_push {
        let disabled = refused_by_operation(st, "push");
        let mut publish = el().key("git-publish").h(24.0).px(8.0).gap(4.0).center_y().radius(3.0).role("button").label("Publish branch")
            .help("Push and set the upstream branch")
            .child(if running {
                match k { Some(k) => Spinner::new().size(11.0).color(t.secondary).build(k), None => text("…").font(META).color(t.secondary) }
            } else { text("Publish").font(META).color(if disabled { t.muted } else { t.secondary }) });
        if !disabled { publish = inside(crate::ui::keyed(publish, s.is_phone())).hover_fill(t.hover).on_press(press("push")); }
        r = r.child(publish);
    } else if fit.is_none_or(|f| f.upstream_label) {
        r = r.child(row().key("git-sync").h(24.0).px(8.0).center_y().shrink().min_w(0.0).clip_rounded(0.0).radius(3.0).label("No upstream")
            .child(text("No upstream").font(META).color(t.muted).truncate().shrink().min_w(0.0)));
    }
    r
}

fn folder_rows(mut c: El, section: &str, folder: &GitTreeFolder, depth: usize, s: &State, t: &Tokens) -> El {
    if !folder.name.is_empty() {
        let key = format!("git-folder:{section}:{}", folder.path);
        let collapsed = s.scm.open.contains(&key);
        let toggle = key.clone();
        c = c.child(row().key(key).w_full().h(28.0).pl(8.0 + depth as f32 * 14.0).pr(8.0).gap(6.0).center_y().radius(3.0).hover_fill(t.hover).role("button")
            .label(format!("{} folder", folder.name))
            .child(el().w(12.0).center().child(text(if collapsed { "▸" } else { "▾" }).font(META).color(t.muted)))
            .child(text(folder.name.clone()).font(BASE).color(t.secondary).truncate_middle().grow(1.0).shrink().min_w(0.0))
            .on_press(move |s: &mut State| { if !s.scm.open.remove(&toggle) { s.scm.open.insert(toggle.clone()); } }));
        if collapsed { return c; }
    }
    let below = depth + usize::from(!folder.name.is_empty());
    for child in &folder.folders { c = folder_rows(c, section, child, below, s, t); }
    for ch in &folder.files { c = change_row(c, section, ch, below, s, t); }
    c
}

fn list_rows(mut c: El, section: &str, changes: &[GitChange], s: &State, t: &Tokens) -> El {
    let mut sorted: Vec<&GitChange> = changes.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    for ch in sorted { c = change_row(c, section, ch, 0, s, t); }
    c
}

fn change_row(mut c: El, section: &str, ch: &GitChange, depth: usize, s: &State, t: &Tokens) -> El {
    let letter = git_letter(ch, section);
    let deleted = letter == 'D';
    let display = if s.scm.prefs.list { ch.path.clone() } else { file_name(&ch.path).to_owned() };
    let (hover_path, act_path, discard_path, press_path, focus_path) = (ch.path.clone(), ch.path.clone(), ch.path.clone(), ch.path.clone(), ch.path.clone());
    let action = if section == "Staged Changes" { "unstage" } else { "stage" };
    let selected = s.scm.selected.as_deref() == Some(ch.path.as_str());
    let hovered = s.scm.hover.as_deref() == Some(ch.path.as_str());
    let focused = s.scm.focus.as_deref() == Some(ch.path.as_str());
    let reveal = hovered || selected || focused;
    let (added, removed) = change_counts(ch, section);
    let mut counts = row().gap(4.0).center_y();
    if added > 0 { counts = counts.child(text(format!("+{added}")).font(META).color(t.success).key("added")); }
    if removed > 0 { counts = counts.child(text(format!("−{removed}")).font(META).color(t.error).key("removed")); }
    let mut label = text(display.clone()).font(BASE).color(if deleted { t.muted } else { t.secondary }).truncate_middle().grow(1.0).shrink().min_w(0.0);
    if deleted { label = label.strike(0, display.len(), Some(t.muted)); }
    let act_key = format!("{}:{}", action, ch.path);
    let discard_key = format!("discard:{}", ch.path);
    let untracked = ch.status == "??";
    let mut acts = row().key("acts").gap(2.0).center_y();
    if reveal {
        let act_label = if action == "stage" { "Stage" } else { "Unstage" };
        acts = acts.child(el().key(act_key).h(20.0).px(4.0).center().radius(3.0).hover_fill(t.row_selected).role("button").label(act_label).help(act_label)
            .child(text(act_label).font(META).color(t.muted))
            .on_press(move |s: &mut State| git_action(s, action, act_path.clone())));
        // Core discards unstaged changes only.
        if action == "stage" { acts = acts.child(el().key(discard_key).h(20.0).px(4.0).center().radius(3.0).hover_fill(t.row_selected).role("button").label("Discard").help("Discard changes")
            .child(text("Discard").font(META).color(t.error))
            .on_press(move |s: &mut State| crate::git_actions::confirm_discard(s, vec![(discard_path.clone(), untracked)]))); }
    }
    let r = row().key(format!("{}-{}", if section == "Staged Changes" { "Staged" } else { "Changes" }, ch.path))
        .w_full().h(28.0).pl(8.0 + depth as f32 * 14.0).pr(4.0).gap(6.0).center_y().radius(3.0)
        .role("button").focusable(true).label(format!("Open diff of {}", ch.path))
        .on_hover_change(move |s: &mut State, inside, _| {
            if inside { s.scm.hover = Some(hover_path.clone()); }
            else if s.scm.hover.as_deref() == Some(hover_path.as_str()) { s.scm.hover = None; }
        })
        .on_focus_change(move |s: &mut State, inside, _| {
            if inside { s.scm.focus = Some(focus_path.clone()); }
            else if s.scm.focus.as_deref() == Some(focus_path.as_str()) { s.scm.focus = None; }
        })
        .child(label)
        .child(counts)
        .child(acts)
        .child(el().w(14.0).center().child(text(letter.to_string()).font(BASE_MED).color(git_letter_color(letter, t))))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.scm.selected = Some(press_path.clone());
            let tab = crate::layout::Tab::Diff(press_path.clone(), s.scm.worktree.clone());
            if tx.press_clicks() == 1 { crate::layout::open_preview(s, tab); } else { crate::layout::open(s, tab); }
        });
    let r = if selected { r.fill(t.row_selected) } else { r.hover_fill(t.hover) };
    c = c.child(r);
    c
}

fn conflict_row(mut c: El, section: &str, conflict: &Conflict, s: &State, t: &Tokens) -> El {
    let path = conflict.path.clone();
    let letter = match conflict.code.chars().next().unwrap_or('U') { 'A' => 'A', 'D' => 'D', _ => 'U' };
    let (open_path, cur_path, inc_path, res_path) = (path.clone(), path.clone(), path.clone(), path.clone());
    let selected = s.scm.selected.as_deref() == Some(path.as_str());
    let r = row().key(format!("{}-{}", if section == "Merge Changes" { "Merge" } else { "Changes" }, path))
        .w_full().h(28.0).pl(8.0).pr(4.0).gap(4.0).center_y().radius(3.0)
        .role("button").focusable(true).label(format!("Open {path}"))
        .child(text(path.clone()).font(BASE).color(t.secondary).truncate_middle().grow(1.0).shrink().min_w(0.0))
        .child(el().key(format!("accept-current:{}", path)).h(20.0).px(4.0).center().radius(3.0).hover_fill(t.row_selected).role("button").label("Accept current")
            .child(text("Take ours").font(META).color(t.muted)).on_press(move |s: &mut State| resolve(s, cur_path.clone(), "ours")))
        .child(el().key(format!("accept-incoming:{}", path)).h(20.0).px(4.0).center().radius(3.0).hover_fill(t.row_selected).role("button").label("Accept incoming")
            .child(text("Take theirs").font(META).color(t.muted)).on_press(move |s: &mut State| resolve(s, inc_path.clone(), "theirs")))
        .child(el().key(format!("resolve-working:{}", path)).h(20.0).px(4.0).center().radius(3.0).hover_fill(t.row_selected).role("button").label("Mark resolved")
            .child(text("Resolve").font(META).color(t.muted)).on_press(move |s: &mut State| resolve(s, res_path.clone(), "working")))
        .child(el().w(14.0).center().child(text(letter.to_string()).font(BASE_MED).color(t.error)))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.scm.selected = Some(open_path.clone());
            let tab = crate::layout::Tab::File(crate::layout::FileRef {
                project: s.project.clone().unwrap_or_default(), root: s.scm.worktree.clone().unwrap_or_default(), path: open_path.clone() });
            if tx.press_clicks() == 1 { crate::layout::open_preview(s, tab); } else { crate::layout::open(s, tab); }
        });
    let r = if selected { r.fill(t.row_selected) } else { r.hover_fill(t.hover) };
    c = c.child(r);
    c
}

fn stash_panel(s: &State, t: &Tokens) -> El {
    let mut c = col().key("stash-panel").w_full().px(8.0).pb(8.0).gap(2.0).fill(t.panel).border(1.0, t.border).radius(4.0);
    c = c.child(text("Stash").font(BASE_MED).color(t.text).px(4.0).pt(4.0));
    c = c.child(el().key("stash").w_full().h(26.0).px(6.0).center_y().radius(3.0).hover_fill(t.hover).role("button").label("Stash")
        .child(text("Stash").font(BASE).color(t.text))
        .on_press(|s: &mut State| crate::git_actions::stash_action(s, "stash", None)));
    c = c.child(el().key("stash-untracked").w_full().h(26.0).px(6.0).center_y().radius(3.0).hover_fill(t.hover).role("button").label("Stash including untracked")
        .child(text("Stash including untracked").font(BASE).color(t.text))
        .on_press(|s: &mut State| crate::git_actions::stash_action(s, "stash_untracked", None)));
    match s.scm.stash.as_ref() {
        None => c = c.child(text("Reading stash…").font(META).color(t.muted).px(6.0)),
        Some(Err(e)) => c = c.child(text(format!("Stash unavailable: {e}")).font(META).color(t.muted).px(6.0).wrap()),
        Some(Ok(entries)) if entries.is_empty() => c = c.child(text("No stash entries.").font(META).color(t.muted).px(6.0).py(4.0)),
        Some(Ok(entries)) => {
            for (i, e) in entries.iter().enumerate().take(12) {
                let sha = e.sha.clone();
                let label = if e.message.is_empty() { e.sha.chars().take(7).collect::<String>() } else { e.message.clone() };
                let mut entry = col().key(format!("stash-entry-{i}")).w_full().gap(1.0).py(2.0);
                entry = entry.child(row().w_full().gap(6.0).center_y()
                    .child(text(label).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
                    .child(text(e.branch.clone().unwrap_or_default()).font(META).color(t.muted)));
                let (s_apply, s_pop, s_drop) = (sha.clone(), sha.clone(), sha.clone());
                entry = entry.child(row().w_full().gap(4.0)
                    .child(el().key(format!("stash-apply-{i}")).h(22.0).px(6.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Apply")
                        .child(text("Apply").font(META).color(t.secondary)).on_press(move |s: &mut State| crate::git_actions::stash_action(s, "stash_apply", Some(s_apply.clone()))))
                    .child(el().key(format!("stash-pop-{i}")).h(22.0).px(6.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Pop")
                        .child(text("Pop").font(META).color(t.secondary)).on_press(move |s: &mut State| crate::git_actions::stash_action(s, "stash_pop", Some(s_pop.clone()))))
                    .child(el().key(format!("stash-drop-{i}")).h(22.0).px(6.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Drop")
                        .child(text("Drop").font(META).color(t.error)).on_press(move |s: &mut State| crate::git_actions::stash_action(s, "stash_drop", Some(s_drop.clone())))));
                c = c.child(entry);
            }
        }
    }
    c
}

fn section_header(mut c: El, section: &Section, status: &Status, s: &State, t: &Tokens) -> El {
    let name = section.name;
    let key = format!("git-section:{name}");
    let collapsed = s.scm.open.contains(&key);
    let toggle = key.clone();
    let count = if name == "Merge Changes" { section.conflicts.len() } else { section.changes.len() };
    let blocked = terminal_operation(status).is_some();
    let mut head = row().key(key).w_full().h(30.0).px(8.0).gap(5.0).center_y().radius(3.0).hover_fill(t.hover).role("button")
        .label(format!("{name}, {count} files"))
        .child(text(if collapsed { "▸" } else { "▾" }).font(META).color(t.muted))
        .child(text(name.to_owned()).font(BASE_MED).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
        .child(text(count.to_string()).font(META).color(t.muted))
        .on_press(move |s: &mut State| { if !s.scm.open.remove(&toggle) { s.scm.open.insert(toggle.clone()); } });
    if section.added > 0 || section.removed > 0 {
        if section.added > 0 { head = head.child(text(format!("+{}", section.added)).font(META).color(t.success)); }
        if section.removed > 0 { head = head.child(text(format!("−{}", section.removed)).font(META).color(t.error)); }
    }
    let mut header = col().key(format!("git-section-head:{name}")).w_full().gap(1.0).child(head);
    let any_actions = matches!(name, "Staged Changes" | "Changes");
    if any_actions {
        let mut acts = row().key(format!("git-section-actions:{name}")).w_full().px(8.0).pb(2.0).gap(4.0).center_y().justify_end();
        if name == "Staged Changes" {
            let disabled = section.changes.is_empty() || blocked;
            let mut b = el().key("unstage-all").h(22.0).px(5.0).center().radius(3.0).role("button").label("Unstage all")
                .child(text("Unstage all").font(META).color(if disabled { t.faint } else { t.secondary }));
            if !disabled { b = b.hover_fill(t.hover).on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "git.unstage_all", tx)); }
            acts = acts.child(b);
            let paths: Vec<(String, bool)> = section.changes.iter().map(|c| (c.path.clone(), c.status == "??")).collect();
            let mut d = el().key("discard-all-staged").h(22.0).px(5.0).center().radius(3.0).role("button").label("Discard all")
                .child(text("Discard all").font(META).color(if disabled { t.faint } else { t.error }));
            if !disabled { d = d.hover_fill(t.hover).on_press(move |s: &mut State| crate::git_actions::confirm_discard(s, paths.clone())); }
            acts = acts.child(d);
        } else {
            let disabled = section.changes.is_empty() || blocked;
            let mut b = el().key("stage-all").h(22.0).px(5.0).center().radius(3.0).role("button").label("Stage all")
                .child(text("Stage all").font(META).color(if disabled { t.faint } else { t.secondary }));
            if !disabled { b = b.hover_fill(t.hover).on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "git.stage_all", tx)); }
            acts = acts.child(b);
            let paths: Vec<(String, bool)> = section.changes.iter().map(|c| (c.path.clone(), c.status == "??")).collect();
            let mut d = el().key("discard-all").h(22.0).px(5.0).center().radius(3.0).role("button").label("Discard all")
                .child(text("Discard all").font(META).color(if disabled { t.faint } else { t.error }));
            if !disabled { d = d.hover_fill(t.hover).on_press(move |s: &mut State| crate::git_actions::confirm_discard(s, paths.clone())); }
            acts = acts.child(d);
        }
        header = header.child(acts);
    }
    c = c.child(header);
    if collapsed || count == 0 { return c; }
    if name == "Merge Changes" {
        for conflict in &section.conflicts { c = conflict_row(c, name, conflict, s, t); }
    } else if s.scm.prefs.list {
        c = list_rows(c, name, &section.changes, s, t);
    } else {
        c = folder_rows(c, name, &git_tree(section.changes.clone()), 0, s, t);
    }
    c
}

fn commit_area(s: &State, status: &Status, k: &Kit, t: &Tokens) -> El {
    let branch = branch_label(status);
    let blocked = terminal_operation(status).is_some();
    let area = TextArea::new(&s.scm.draft).plain().width(None).auto_grow(1, 8).label("Commit message")
        .placeholder("Message (⌘↩ to commit)")
        .on_edit(|s: &mut State| &mut s.scm.draft)
        .on_key_preview(|s: &mut State, ev: &KeyEvent, _| {
            if commit_shortcut(ev, true) { commit_from_box(s); true } else { false }
        })
        .build(k).key("commit-message").w_full();
    let can_commit = !s.scm.draft.text.trim().is_empty() && !blocked;
    let mut commit_btn = el().key("commit-button").h(28.0).px(10.0).center().radius(3.0).role("button")
        .label(format!("Commit to {branch}"))
        .child(text(format!("Commit to {branch}")).font(BASE_MED).color(if can_commit { t.on_accent } else { t.muted }));
    if can_commit {
        commit_btn = commit_btn.fill(t.accent).hover_fill(t.accent).on_press(|s: &mut State| commit_from_box(s));
    } else {
        commit_btn = commit_btn.fill(t.panel);
    }
    let menu_btn = el().key("commit-menu").size(28.0, 28.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Commit options")
        .child(text("▾").font(BASE).color(t.secondary))
        .on_press(|s: &mut State| { s.scm.commit_menu = !s.scm.commit_menu; s.scm.stash_menu = false; });
    let has_staged = sections(status).iter().any(|sec| sec.name == "Staged Changes" && !sec.changes.is_empty());
    let mut col_ = col().key("commit-area").w_full().px(8.0).pb(6.0).gap(4.0);
    col_ = col_.child(col().w_full().padding(6.0).radius(4.0).fill(t.panel).border(1.0, t.border).child(area));
    col_ = col_.child(row().key("commit-row").w_full().gap(6.0).center_y()
        .child(commit_btn)
        .child(menu_btn));
    if s.scm.amend_warning {
        col_ = col_.child(text(amend_warning(status).unwrap_or("Amending rewrites published history.")).font(META).color(t.warning).key("amend-warning"));
    }
    if s.scm.commit_menu {
        let mut menu = col().key("commit-menu-list").w_full().padding(4.0).gap(1.0).radius(4.0).fill(t.raised).border(1.0, t.border_strong);
        let base = |key: &'static str, label: String, enabled: bool, danger: bool| {
            let shown = label.clone();
            el().key(key).w_full().h(28.0).px(8.0).center_y().radius(3.0).role("button").label(label)
                .child(text(shown).font(BASE).color(if danger { t.error } else if enabled { t.text } else { t.muted }))
        };
        let mut commit = base("commit-menu-commit", "Commit".into(), !blocked, false);
        if !blocked { commit = commit.hover_fill(t.hover).on_press(|s: &mut State| { s.scm.commit_menu = false; commit_from_box(s); }); }
        menu = menu.child(commit);
        let mut amend = base("commit-menu-amend", "Amend last commit".into(), !blocked, false);
        if !blocked { amend = amend.hover_fill(t.hover).on_press(|s: &mut State| { s.scm.commit_menu = false; crate::git_actions::confirm_commit(s, true, false); }); }
        menu = menu.child(amend);
        let sign_label = if s.scm.prefs.signoff { "Sign off ✓" } else { "Sign off" };
        let mut sign = base("commit-menu-signoff", sign_label.into(), !blocked, false);
        if !blocked { sign = sign.hover_fill(t.hover).on_press(|s: &mut State| { let next = !s.scm.prefs.signoff; s.scm.set_signoff(next); s.scm.commit_menu = false; }); }
        menu = menu.child(sign);
        let all_label = if has_staged { "Commit all (nothing staged only)" } else { "Commit all" };
        let all_enabled = !blocked && !has_staged;
        let mut all_btn = base("commit-menu-all", all_label.into(), all_enabled, false);
        if all_enabled { all_btn = all_btn.hover_fill(t.hover).on_press(|s: &mut State| { s.scm.commit_menu = false; crate::git_actions::confirm_commit(s, false, true); }); }
        menu = menu.child(all_btn);
        col_ = col_.child(menu);
    }
    col_
}

pub fn pane(s: &State, k: &Kit, t: &Tokens) -> El {
    let mut c = col().w_full().padding(8.0).child(row().key("title-row").w_full().gap(4.0).center_y().padding(0.0).pb(6.0)
        .child(text("Source Control").font(BASE_MED).color(t.text).px(8.0).grow(1.0))
        .child(el().key("scm-view-toggle").h(24.0).px(6.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Tree or list view")
            .help("Switch between tree and list view")
            .child(text(if s.scm.prefs.list { "List" } else { "Tree" }).font(META).color(t.secondary))
            .on_press(|s: &mut State| { let list = !s.scm.prefs.list; s.scm.set_list(list); }))
        .child(el().key("scm-refresh").h(24.0).px(6.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Refresh Git")
            .child(text("↻").font(BASE).color(t.secondary))
            .on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "git.refresh", tx))));
    match s.scm.status.as_ref().filter(|_| s.scm.project == s.project) {
        None => c = c.child(text("Reading Git…").font(BASE).color(t.secondary).px(8.0).key("loading")),
        Some(Err(e)) => c = c.child(error_view(s, e, t)),
        Some(Ok(st)) => {
            if !s.scm.worktrees.is_empty() {
                let folder = st.worktree.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
                c = c.child(row().key("worktree-selector").w_full().h(26.0).px(8.0).center_y().hover_fill(t.hover).role("button").label("Select worktree")
                    .child(text(format!("Worktree: {folder} ▾")).font(BASE).color(t.secondary))
                    .on_press(|s: &mut State| s.scm.worktree_picker = !s.scm.worktree_picker));
                if s.scm.worktree_picker {
                    for (path, label) in &s.scm.worktrees {
                        let path = path.clone();
                        c = c.child(row().key(format!("worktree:{path}")).w_full().h(26.0).px(12.0).center_y().hover_fill(t.hover).role("button").label(label.clone())
                            .child(text(label.clone()).font(BASE).color(t.secondary))
                            .on_press(move |s: &mut State| select_worktree(s, Some(path.clone()))));
                    }
                }
            }
            if let Some(op) = &st.operation {
                let banner = if terminal_operation(st).is_some() { operation_banner(op) }
                    else { format!("{op} in progress — resolve conflicts, then commit to finish the merge") };
                c = c.child(text(banner).font(BASE).color(t.warning).px(8.0).py(4.0).key("operation-banner").wrap());
            }
            c = c.child(commit_area(s, st, k, t));
            let secs = sections(st);
            let changes_empty = st.changes.is_empty() && st.conflicts.is_empty();
            if changes_empty {
                c = c.child(text("No changes").font(META).color(t.muted).px(8.0).py(6.0).key("empty"));
            } else {
                for section in &secs {
                    if section.name == "Merge Changes" && section.conflicts.is_empty() { continue; }
                    c = section_header(c, section, st, s, t);
                }
            }
            let _ = s.scm.error.as_ref();
        }
    }
    let mut bottom: Vec<El> = Vec::new();
    if let Some(err) = &s.scm.error {
        bottom.push(row().key("git-error-row").w_full().px(8.0).py(4.0).gap(6.0).center_y()
            .child(text(err.clone()).font(META).color(t.error).truncate().grow(1.0).shrink().min_w(0.0).key("git-error-short"))
            .child(el().key("show-output").h(22.0).px(6.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Show output")
                .child(text("Show output").font(META).color(t.secondary))
                .on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "git.output", tx))));
    }
    if s.scm.stash_menu { bottom.push(stash_panel(s, t)); }
    let mut footer = row().key("scm-footer").w_full().px(8.0).py(4.0).gap(6.0).center_y()
        .child(branch_sync_controls(s, Some(k), t, None).grow(1.0).min_w(0.0));
    let delta = if s.scm.stash_count() > 0 { format!("Stash {}", s.scm.stash_count()) } else { "Stash".to_owned() };
    footer = footer.child(el().key("stash-menu").h(24.0).px(8.0).center_y().radius(3.0).hover_fill(t.hover).role("button").label("Stash menu")
        .child(text(format!("{delta} ▾")).font(META).color(t.secondary))
        .on_press(|s: &mut State| { s.scm.stash_menu = !s.scm.stash_menu; s.scm.commit_menu = false; }));
    let scroll = col().key("list").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).focusable(true)
        .child(c).scroll_bar_styled(crate::theme::scroll_style(t));
    let mut root = col().key("git-pane").w_full().h_full().child(scroll);
    for b in bottom { root = root.child(b); }
    root.child(footer)
}

impl Scm {
    pub fn stash_count(&self) -> usize {
        if let Some(Ok(es)) = &self.stash { return es.len(); }
        if let Some(Ok(st)) = &self.status { return st.stash_count; }
        0
    }
}

/// The Git output dialog (`git.output`).
pub fn dialogs(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    if !s.scm.output_open { return; }
    let mut list = col().w_full().gap(6.0);
    match &s.scm.output {
        None => list = list.child(text("Reading Git output…").font(BASE).color(t.secondary).py(8.0)),
        Some(Err(e)) => list = list.child(text(format!("Could not read Git output: {e}")).font(BASE).color(t.error).wrap()),
        Some(Ok(entries)) if entries.is_empty() => list = list.child(text("No Git commands recorded for this worktree.").font(BASE).color(t.secondary).py(8.0)),
        Some(Ok(entries)) => {
            for (i, e) in entries.iter().enumerate().rev() {
                let copy = format!("$ {}\n(exit {}, {:.0} ms)\n{}", e.command, e.exit, e.duration_ms, e.output);
                let mut box_ = col().key(format!("output-entry-{i}")).w_full().gap(2.0).padding(6.0).radius(3.0).fill(t.panel).border(1.0, t.border);
                box_ = box_.child(row().w_full().gap(6.0).center_y()
                    .child(text(e.action.clone()).font(META).color(t.secondary))
                    .child(text(format!("exit {}", e.exit)).font(META).color(if e.exit == 0 { t.success } else { t.error }))
                    .child(text(format!("{:.0} ms", e.duration_ms)).font(META).color(t.muted).grow(1.0))
                    .child(el().key(format!("output-copy-{i}")).h(22.0).px(6.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Copy")
                        .child(text("Copy").font(META).color(t.secondary))
                        .on_press(move |_: &mut State, tx: &mut Tx| tx.copy(copy.clone()))));
                box_ = box_.child(text(e.command.clone()).font(MONO).color(t.text).wrap().selectable(true));
                if !e.output.is_empty() {
                    box_ = box_.child(text(format!("{}{}", e.output, if e.clipped { "\n[output clipped]" } else { "" }))
                        .font(MONO).color(t.secondary).wrap().selectable(true).key(format!("output-text-{i}")));
                }
                list = list.child(box_);
            }
        }
    }
    let footer = crate::dialog_footer::actions(t, vec![
        crate::dialog_footer::button("Close", ButtonVariant::Ghost).on_press(|s: &mut State| s.scm.output_open = false).build(k).key("output-close"),
    ]);
    Dialog::new("git-output", "Git output").open(true).width(640.0).fit().on_close(|s: &mut State| s.scm.output_open = false)
        .child(col().w_full().px(12.0).pb(8.0).max_h(480.0).scroll(ScrollSpec::default()).child(list)).footer(footer).build(k, layer);
}
