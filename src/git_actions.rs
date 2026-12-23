//! Git actions in the Source Control pane (manifest `git.*`; Core's `POST …/git/action`, keyed):
//! commit (including amend, sign-off and commit-all), switch / create / delete a branch, fetch, pull, push,
//! sync, stash, resolve and discard. Every mutation Core requires confirmation for first reads which
//! sessions are working in the checkout (`GET …/git/live`) and confirms with the user, naming them; Core
//! rechecks that list under its lock. Hooks run on commit and push never forces.

use rune::{El, Tx, col, el, row, text};
use rune_kit::{ButtonVariant, Dialog, Kit, TextInput};
use serde_json::{Value, json};

use crate::app::State;
use crate::commands::{Confirm, ConfirmRun};
use crate::net;
use crate::scm;
use crate::theme::Tokens;
use crate::ui::{BASE, META};

#[derive(Clone, Debug, PartialEq)]
pub struct Branch { pub name: String, pub local: bool, pub current: bool }

/// A confirmed action, ready to send. `args` carries action-specific fields (`amend`, `signoff`,
/// `include_untracked`, `sha`, `branch`, `from`, `paths`); `all` stages everything before a commit.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub action: String,
    pub value: Option<String>,
    pub live: Vec<String>,
    pub project: String,
    pub worktree: Option<String>,
    pub args: Value,
    pub all: bool,
}

impl Job {
    pub fn new(action: &str, value: Option<String>, live: Vec<String>, project: String, worktree: Option<String>) -> Job {
        Job { action: action.to_owned(), value, live, project, worktree, args: Value::Null, all: false }
    }
}

#[derive(Default)]
pub struct GitUi {
    /// The text dialog (new branch name, branch to delete).
    pub input: Option<(String, rune::TextEdit)>,
    /// The ref `branch_create` starts from (`create from…`).
    pub from: Option<String>,
    /// The branch picker dialog is open.
    pub picker: bool,
    /// The picker's "Create from…" list is expanded.
    pub from_open: bool,
    /// The picker opens on its remote-branch list (`git.checkout_remote`).
    pub remote_open: bool,
}

pub fn title(action: &str) -> String {
    match action {
        "commit" => "Commit".into(), "switch" => "Switch branch".into(), "branch_create" => "Create branch".into(),
        "branch_delete" => "Delete branch".into(), "branch_delete_force" => "Force delete branch".into(),
        "sync" => "Sync".into(), "stash_push" => "Stash".into(), "stash_apply" => "Apply stash".into(),
        "stash_pop" => "Pop stash".into(), "stash_drop" => "Drop stash".into(),
        "checkout_remote" => "Checkout remote branch".into(),
        other => format!("Git {}", other.replace('_', " ")),
    }
}

/// The request body of a confirmed action.
pub fn body(job: &Job) -> Value {
    let mut b = json!({"action": job.action, "confirmed_live": job.live});
    if let Some(v) = &job.value { if job.action == "discard" { b["paths"] = json!([v]); } else { b["value"] = json!(v); } }
    if let Some(args) = job.args.as_object() {
        for (k, v) in args {
            if job.action == "discard" && k == "paths" { b["paths"] = v.clone(); }
            else { b[k] = v.clone(); }
        }
    }
    if let Some(w) = &job.worktree { b["worktree"] = json!(w); }
    if job.action == "branch_delete_force" { b["force_confirmed"] = json!(true); }
    b
}

/// The confirmation text: what will happen, then who is working in the checkout.
pub fn confirm_text(action: &str, value: Option<&str>, upstream: Option<(&str, &str)>, working: &[String], idle: &[String]) -> String {
    let detail = match (action, upstream, value) {
        ("push", Some((remote, branch)), _) => format!("Set upstream to {remote}/{branch}\n"),
        ("sync", Some((remote, branch)), _) => format!("Pull, then set upstream to {remote}/{branch}\n"),
        ("branch_delete_force", _, Some(v)) => format!("{v} (force delete; unmerged commits may be lost)\n"),
        ("commit", _, Some(v)) => format!("Commit staged changes: {v}\n"),
        ("discard", _, Some(v)) => format!("{}\n", scm::discard_prompt(&[(v, false)])),
        (_, _, Some(v)) => format!("{v}\n"),
        _ => String::new(),
    };
    let names = |l: &[String]| if l.is_empty() { "none".to_owned() } else { l.join(", ") };
    format!("{detail}Working sessions: {}\nIdle sessions: {}", names(working), names(idle))
}

fn sessions(v: &Value, key: &str) -> Vec<(String, String)> {
    v[key].as_array().into_iter().flatten().filter_map(|x| {
        let id = x["id"].as_str()?.to_owned();
        let label = match x["title"].as_str().filter(|t| !t.is_empty()) { Some(t) => format!("{t} ({id})"), None => id.clone() };
        Some((id, label))
    }).collect()
}

/// The wording for a confirmed action, with the special prompts for discard, commit-all, amend and stash.
pub fn confirmation_body(s: &State, action: &str, value: Option<&str>, args: &Value, all: bool,
                         upstream: Option<(&str, &str)>, working: &[String], idle: &[String]) -> String {
    let names = |l: &[String]| if l.is_empty() { "none".to_owned() } else { l.join(", ") };
    let sessions_line = format!("Working sessions: {}\nIdle sessions: {}", names(working), names(idle));
    if action == "discard" {
        let paths: Vec<String> = args.get("paths").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_else(|| value.map(|v| vec![v.to_owned()]).into_iter().flatten().collect());
        let untracked = |p: &str| s.scm.status.as_ref().and_then(|r| r.as_ref().ok())
            .is_some_and(|st| st.changes.iter().any(|c| c.path == p && c.status == "??"));
        let files: Vec<(&str, bool)> = paths.iter().map(|p| (p.as_str(), untracked(p))).collect();
        return format!("{}\n{sessions_line}", scm::discard_prompt(&files));
    }
    if action == "stash_push" {
        let untracked = args.get("include_untracked").and_then(Value::as_bool).unwrap_or(false);
        let detail = if untracked { "Stash all changes including untracked files\n" } else { "Stash changes\n" };
        return format!("{detail}{sessions_line}");
    }
    if matches!(action, "stash_apply" | "stash_pop" | "stash_drop") {
        let sha = args.get("sha").and_then(Value::as_str).unwrap_or("");
        let entry = s.scm.stash.as_ref().and_then(|r| r.as_ref().ok()).and_then(|es| es.iter().find(|e| e.sha == sha));
        let label = entry.map(|e| if e.message.is_empty() { e.sha.chars().take(7).collect::<String>() } else { e.message.clone() })
            .unwrap_or_else(|| sha.chars().take(7).collect());
        if action == "stash_drop" {
            let prompt = entry.map(scm::stash_drop_prompt).unwrap_or_else(|| format!("Drop stash entry “{label}”? This cannot be undone."));
            return format!("{prompt}\n{sessions_line}");
        }
        let verb = if action == "stash_apply" { "Apply" } else { "Pop" };
        return format!("{verb} stash entry “{label}”\n{sessions_line}");
    }
    if action == "commit" {
        let amend = args.get("amend").and_then(Value::as_bool).unwrap_or(false);
        let mut detail = String::new();
        if let Some(st) = s.scm.status.as_ref().and_then(|r| r.as_ref().ok()) {
            if amend {
                if let Some(w) = scm::amend_warning(st) { detail.push_str(w); detail.push('\n'); }
            }
        }
        if all { detail.push_str("Nothing is staged. Stage all changes and then commit.\n"); }
        if amend {
            match value.filter(|v| !v.trim().is_empty()) {
                Some(v) => detail.push_str(&format!("Amend the last commit: {v}\n")),
                None => detail.push_str("Amend the last commit keeping its message\n"),
            }
        } else if let Some(v) = value.filter(|v| !v.trim().is_empty()) {
            detail.push_str(&format!("Commit staged changes: {v}\n"));
        }
        return format!("{detail}{sessions_line}");
    }
    if action == "checkout_remote" {
        let branch = args.get("branch").and_then(Value::as_str).or(value).unwrap_or("");
        return format!("Checkout remote branch {branch}\n{sessions_line}");
    }
    if action == "branch_create" {
        let v = value.unwrap_or("");
        if let Some(from) = args.get("from").and_then(Value::as_str) {
            return format!("Create branch {v} from {from}\n{sessions_line}");
        }
    }
    if action == "sync" && upstream.is_none() {
        return format!("Pull, then push\n{sessions_line}");
    }
    confirm_text(action, value, upstream, working, idle)
}

/// Ask Core who is working in the checkout, then confirm.
pub fn confirm_action(s: &mut State, action: &str, value: Option<String>) { confirm_action_args(s, action, value, Value::Null); }

pub fn confirm_action_args(s: &mut State, action: &str, value: Option<String>, args: Value) {
    confirm_action_full(s, action, value, args, false, None);
}

fn confirm_action_full(s: &mut State, action: &str, value: Option<String>, args: Value, all: bool, token: Option<u64>) {
    let Some(project) = s.project.clone() else { return };
    confirm_at(s, action, value, args, all, project, s.scm.worktree.clone(), token);
}

/// The same live-session check from a confirm dialog: failures stay in that dialog.
pub fn confirm_action_confirm(s: &mut State, action: &str, value: Option<String>, token: Option<u64>) {
    confirm_action_full(s, action, value, Value::Null, false, token);
}

fn confirm_at(s: &mut State, action: &str, value: Option<String>, args: Value, all: bool, project: String, worktree: Option<String>, token: Option<u64>) {
    let proposal = matches!(action, "push" | "sync").then(|| s.scm.push_upstream.clone()).flatten();
    let action = action.to_owned();
    let query = worktree.as_ref().map(|w| format!("?worktree={}", scm::encode(w))).unwrap_or_default();
    net::send(&s.handle, "GET", format!("/api/project/{project}/git/live{query}"), None, move |s: &mut State, r, _| {
        let live = match r {
            Ok(v) => v,
            Err(e) => {
                if let Some(t) = token { crate::commands::confirm_done(s, t, Err(format!("Git {action} failed: {e}"))); }
                else { s.notice = Some(format!("Git {action} failed: {e}")); }
                return;
            }
        };
        let (working, idle) = (sessions(&live, "working"), sessions(&live, "idle"));
        let value = match &proposal { Some((remote, _)) => Some(remote.clone()), None => value };
        let upstream_refs = proposal.as_ref().map(|(r, b)| (r.as_str(), b.as_str()));
        let body_text = confirmation_body(s, &action, value.as_deref(), &args, all, upstream_refs,
            &working.iter().map(|w| w.1.clone()).collect::<Vec<_>>(), &idle.iter().map(|w| w.1.clone()).collect::<Vec<_>>());
        let heading = if all { "Commit all".to_owned() } else if action == "commit" && args.get("amend").and_then(Value::as_bool) == Some(true) && value.as_deref().is_some_and(|v| v.trim().is_empty()) { "Amend last commit".to_owned() } else { title(&action) };
        let job = Job { action, value, live: working.into_iter().map(|w| w.0).collect(), project, worktree, args, all };
        s.confirm = Some(Confirm::new(heading, body_text, "Continue", ConfirmRun::Git(job)));
    });
}

/// Ask before discarding `paths` (each with whether it is untracked); the prompt names them.
pub fn confirm_discard(s: &mut State, paths: Vec<(String, bool)>) {
    if paths.is_empty() { return; }
    let names: Vec<String> = paths.into_iter().map(|(p, _)| p).collect();
    confirm_action_args(s, "discard", None, json!({ "paths": names }));
}

/// The commit flow from the message box/button or the menu.
pub fn confirm_commit(s: &mut State, amend: bool, all: bool) {
    if let Some(Ok(st)) = &s.scm.status {
        if let Some(op) = scm::terminal_operation(st) {
            s.notice = Some(scm::operation_banner(op));
            return;
        }
        if all && scm::sections(st).iter().any(|sec| sec.name == "Staged Changes" && !sec.changes.is_empty()) {
            s.notice = Some("Commit all is only offered when nothing is staged.".into());
            return;
        }
    }
    if amend {
        if s.scm.draft.text.trim().is_empty() {
            if let Some(msg) = s.scm.last_message.clone() {
                s.scm.draft.replace_text(msg);
                let end = s.scm.draft.text.len();
                s.scm.draft.set_caret(end);
            }
        }
    } else if s.scm.draft.text.trim().is_empty() {
        s.notice = Some("Write a commit message first.".into());
        return;
    }
    let message = s.scm.draft.text.clone();
    let warning = amend && s.scm.status.as_ref().and_then(|r| r.as_ref().ok()).is_some_and(|st| st.ahead == Some(0));
    s.scm.amend_warning = warning;
    let args = json!({ "amend": amend, "signoff": s.scm.prefs.signoff });
    let value = if message.trim().is_empty() { None } else { Some(message) };
    confirm_action_full(s, "commit", value, args, all, None);
}

/// The stash entry actions.
pub fn stash_action(s: &mut State, op: &str, sha: Option<String>) {
    let args = match sha { Some(sha) => json!({ "sha": sha }), None => json!({ "include_untracked": op == "stash_untracked" }) };
    let action = if op == "stash_untracked" { "stash_push" } else { op };
    s.scm.stash_menu = false;
    confirm_action_args(s, action, None, args);
}

/// The user confirmed: send it keyed, then read the pane again.
pub fn run(s: &mut State, job: Job) { run_confirm(s, job, None); }

fn fail_job(s: &mut State, what: &str, message: String, token: Option<u64>) {
    s.scm.running = false;
    let short = scm::short_error(&message);
    s.scm.error = Some(short.clone());
    s.notice = Some(format!("Git {} failed: {short}", what.replace('_', " ")));
    if what == "sync" { if let Some(t) = token { crate::commands::confirm_done(s, t, Ok(())); } }
    else if let Some(t) = token { crate::commands::confirm_done(s, t, Err(format!("Git {} failed: {short}", what.replace('_', " ")))); }
    scm::load(s);
}

/// The confirmed action from a dialog: keep it open with the error when Core refuses.
pub fn run_confirm(s: &mut State, job: Job, token: Option<u64>) {
    let project = job.project.clone();
    if job.all {
        let mut stage = json!({"action": "stage_all", "confirmed_live": []});
        if let Some(w) = &job.worktree { stage["worktree"] = json!(w); }
        s.scm.running = true;
        let commit_job = Job { all: false, ..job.clone() };
        net::send_keyed_detailed(&s.handle, "POST", format!("/api/project/{project}/git/action"), Some(stage), move |s: &mut State, r, _| {
            match r {
                Ok(_) => send_confirmed_job(s, commit_job, token),
                Err(e) => fail_job(s, "stage all", e.to_string(), token),
            }
        });
        return;
    }
    send_confirmed_job(s, job, token);
}

fn send_confirmed_job(s: &mut State, job: Job, token: Option<u64>) {
    let project = job.project.clone();
    let what = job.action.clone();
    s.scm.running = true;
    net::send_keyed_detailed(&s.handle, "POST", format!("/api/project/{project}/git/action"), Some(body(&job)), move |s: &mut State, r, _| {
        match &r {
            Ok(_) => {
                s.scm.running = false;
                s.scm.error = None;
                s.notice = Some(format!("Git {} done", what.replace('_', " ")));
                if what == "commit" { scm::commit_succeeded(s, job.worktree.as_deref()); }
                if what == "stash_drop" { s.scm.stash_menu = false; }
                if let Some(t) = token { crate::commands::confirm_done(s, t, Ok(())); }
            }
            Err(e) if e.status == Some(409) && e.code.as_deref() == Some("worktree_live") => {
                s.scm.running = false;
                confirm_at(s, &job.action, job.value, job.args, job.all, project, job.worktree, None);
                return;
            }
            Err(e) if e.status == Some(409) && e.code.as_deref() == Some("stale_stash") => {
                s.scm.running = false;
                s.scm.error = Some("Stash entry is gone; the list was refreshed.".into());
                s.notice = Some("Stash entry is gone; refreshed".into());
                if let Some(t) = token { crate::commands::confirm_done(s, t, Ok(())); }
                scm::load(s);
                return;
            }
            Err(e) => {
                fail_job(s, &what, e.to_string(), token);
                return;
            }
        }
        scm::load(s);
    });
}

/// A command from the manifest (`git.commit`, `git.switch`, …).
pub fn command(s: &mut State, id: &str, tx: &mut Tx) {
    let action = id.trim_start_matches("git.");
    match action {
        "switch" | "checkout_remote" => {
            s.git_ui.picker = true;
            s.git_ui.remote_open = action == "checkout_remote";
            s.git_ui.from_open = false;
            scm::load(s);
        }
        "commit" => { tx.focus("commit-message", false); }
        "commit_amend" => confirm_commit(s, true, false),
        "stage_all" => scm::simple_action(s, "stage_all"),
        "unstage_all" => scm::simple_action(s, "unstage_all"),
        "sync" => confirm_action(s, "sync", None),
        "stash" => stash_action(s, "stash", None),
        "stash_untracked" => stash_action(s, "stash_untracked", None),
        "output" => scm::open_output(s),
        "branch_create" | "branch_delete" | "branch_delete_force" => {
            s.git_ui.input = Some((action.to_owned(), rune::TextEdit::new("")));
            s.git_ui.from = None;
            tx.focus("git-input", false);
        }
        "fetch" | "pull" | "push" => confirm_action(s, action, None),
        "discard" => {
            if let Some(path) = s.scm.selected.clone() {
                let untracked = s.scm.status.as_ref().and_then(|r| r.as_ref().ok())
                    .is_some_and(|st| st.changes.iter().any(|c| c.path == path && c.status == "??"));
                confirm_discard(s, vec![(path, untracked)]);
            }
        }
        _ => {}
    }
}

/// The preliminary warning before force delete's live-session confirmation (NSH's `git.branch_delete_force`).
pub fn force_warning(value: &str) -> String {
    format!("Force deleting {value} can permanently lose unmerged commits. Continue to the live-session confirmation?")
}

fn submit(s: &mut State) {
    let Some((action, edit)) = s.git_ui.input.take() else { return };
    let from = s.git_ui.from.take();
    let value = edit.text.trim().to_owned();
    if value.is_empty() { return; }
    if action == "branch_delete_force" {
        s.confirm = Some(Confirm::new("Force delete branch", force_warning(&value), "Continue",
            ConfirmRun::GitConfirm(action, Some(value))));
        return;
    }
    let args = from.map(|f| json!({ "from": f })).unwrap_or(Value::Null);
    confirm_action_args(s, &action, Some(value), args);
}

fn open_from(s: &mut State, base: String) {
    s.git_ui.from = Some(base);
    s.git_ui.input = Some(("branch_create".into(), rune::TextEdit::new("")));
}

pub fn dialogs(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    if let Some((action, edit)) = &s.git_ui.input {
        let heading = match (action.as_str(), s.git_ui.from.as_deref()) {
            ("branch_create", Some(from)) => format!("Create branch from {from}"),
            _ => title(action),
        };
        let input = TextInput::new(edit).label(heading.clone()).placeholder(if action == "commit" { "Describe the change" } else { "branch name" }).text_style(BASE)
            .on_edit(|s: &mut State| &mut s.git_ui.input.as_mut().expect("git input open").1)
            .on_submit(|s: &mut State, _| submit(s))
            .build(k).key("git-input").w_full();
        let buttons = crate::dialog_footer::actions(t, vec![
            crate::dialog_footer::button("Cancel", ButtonVariant::Ghost).on_press(|s: &mut State| { s.git_ui.input = None; s.git_ui.from = None; }).build(k).key("cancel"),
            crate::dialog_footer::button(if action == "commit" { "Commit" } else { "Continue" }, ButtonVariant::Neutral).on_press(|s: &mut State| submit(s)).build(k).key("ok"),
        ]);
        Dialog::new("git-input-dialog", heading).open(true).width(460.0).fit().on_close(|s: &mut State| { s.git_ui.input = None; s.git_ui.from = None; })
            .child(col().w_full().px(16.0).pb(8.0).child(input)).footer(buttons).build(k, layer);
    }
    if s.git_ui.picker {
        let mut list = col().w_full().gap(1.0);
        let section = |list: El, label: &str| list.child(text(label.to_owned()).font(META).color(t.muted).px(10.0).pt(8.0).pb(2.0));

        // Header actions: Create branch… and Create from….
        let mut head = row().w_full().gap(6.0).pb(4.0);
        head = head.child(el().key("create-branch").h(28.0).px(10.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Create branch…")
            .child(text("Create branch…").font(BASE).color(t.secondary))
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.git_ui.picker = false;
                s.git_ui.input = Some(("branch_create".into(), rune::TextEdit::new("")));
                s.git_ui.from = None;
                tx.focus("git-input", false);
            }));
        head = head.child(el().key("create-from").h(28.0).px(10.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Create from…")
            .child(text(if s.git_ui.from_open { "Create from… ▾" } else { "Create from… ▸" }).font(BASE).color(t.secondary))
            .on_press(|s: &mut State| s.git_ui.from_open = !s.git_ui.from_open));
        list = list.child(head);
        if s.git_ui.from_open {
            list = section(list, "Create from…");
            let refs: Vec<&Branch> = s.scm.branches.iter().collect();
            let mut any = false;
            for b in refs {
                any = true;
                let name = b.name.clone();
                let label = if b.local && b.current { format!("{} (current)", b.name) } else { b.name.clone() };
                list = list.child(el().key(format!("from:{}", b.name)).w_full().h(28.0).px(16.0).center_y().radius(3.0).hover_fill(t.hover).role("button")
                    .label(format!("Create branch from {label}"))
                    .child(text(format!("from {}", label)).font(BASE).color(t.secondary))
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        s.git_ui.picker = false;
                        s.git_ui.from_open = false;
                        open_from(s, name.clone());
                        tx.focus("git-input", false);
                    }));
            }
            if !any { list = list.child(text("No refs to branch from.").font(BASE).color(t.muted).px(12.0).py(6.0)); }
        }

        // Local branches: Switch.
        list = section(list, "Switch");
        let local: Vec<&Branch> = s.scm.branches.iter().filter(|b| b.local).collect();
        let mut any = false;
        for b in local {
            any = true;
            let name = b.name.clone();
            let mut r = row().key(format!("branch:{}", b.name)).w_full().h(30.0).px(10.0).gap(8.0).center_y().radius(3.0).role("button").label(b.name.clone())
                .child(text(b.name.clone()).font(BASE).color(if b.current { t.accent } else { t.text }).truncate().grow(1.0).shrink().min_w(0.0));
            if b.current { r = r.child(text("current").font(META).color(t.muted)); }
            else { r = r.hover_fill(t.hover).on_press(move |s: &mut State| { s.git_ui.picker = false; confirm_action(s, "switch", Some(name.clone())); }); }
            list = list.child(r);
        }
        if !any { list = list.child(text("No local branches.").font(BASE).color(t.muted).px(10.0).py(8.0)); }

        // Remote branches: Checkout remote branch.
        let remotes: Vec<&Branch> = s.scm.branches.iter().filter(|b| !b.local).collect();
        list = section(list, "Checkout remote branch");
        if remotes.is_empty() {
            list = list.child(text("No remote branches.").font(BASE).color(t.muted).px(10.0).py(6.0));
        } else {
            for b in remotes {
                let name = b.name.clone();
                list = list.child(row().key(format!("remote:{}", b.name)).w_full().h(30.0).px(10.0).gap(8.0).center_y().radius(3.0).hover_fill(t.hover).role("button")
                    .label(format!("Checkout {}", b.name))
                    .child(text(format!("Checkout {}", b.name)).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
                    .on_press(move |s: &mut State| {
                        s.git_ui.picker = false;
                        s.git_ui.remote_open = false;
                        confirm_action_args(s, "checkout_remote", None, json!({ "branch": name.clone() }));
                    }));
            }
        }

        // Worktrees.
        if !s.scm.worktrees.is_empty() {
            list = section(list, "Worktrees");
            for (path, label) in &s.scm.worktrees {
                let path = path.clone();
                let label = label.clone();
                list = list.child(row().key(format!("worktree-pick:{}", path)).w_full().h(30.0).px(10.0).center_y().radius(3.0).hover_fill(t.hover).role("button").label(label.clone())
                    .child(text(label).font(BASE).color(if s.scm.worktree.as_deref() == Some(path.as_str()) { t.accent } else { t.text }).truncate())
                    .on_press(move |s: &mut State| { s.git_ui.picker = false; scm::select_worktree(s, Some(path.clone())); }));
            }
        }
        let buttons = crate::dialog_footer::actions(t, vec![
            crate::dialog_footer::button("Cancel", ButtonVariant::Ghost).on_press(|s: &mut State| { s.git_ui.picker = false; s.git_ui.remote_open = false; }).build(k).key("cancel"),
        ]);
        Dialog::new("git-branches", "Branches").open(true).width(440.0).fit().on_close(|s: &mut State| { s.git_ui.picker = false; s.git_ui.remote_open = false; })
            .child(col().w_full().px(8.0).pb(8.0).max_h(420.0).scroll(rune::ScrollSpec::default()).child(list)).footer(buttons).build(k, layer);
    }
    let _ = el;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(action: &str, value: Option<&str>) -> Job {
        Job::new(action, value.map(str::to_owned), vec!["s1".into()], "p".into(), None)
    }

    #[test]
    fn actions_are_sent_with_the_live_sessions_they_were_confirmed_against() {
        assert_eq!(body(&job("commit", Some("fix it"))), json!({"action": "commit", "confirmed_live": ["s1"], "value": "fix it"}));
        let mut force = job("branch_delete_force", Some("old"));
        force.live.clear();
        assert_eq!(body(&force)["force_confirmed"], true);
        assert!(body(&job("fetch", None)).get("value").is_none());
        let mut d = job("discard", None);
        d.args = json!({"paths": ["a.txt"]});
        d.live.clear();
        assert_eq!(body(&d), json!({"action":"discard", "paths":["a.txt"], "confirmed_live":[]}));
        assert!(confirm_text("discard", Some("a.txt"), None, &[], &[]).contains("This cannot be undone"));
    }

    #[test]
    fn action_args_are_merged_into_the_body() {
        let mut j = job("stash_push", None);
        j.args = json!({"include_untracked": true});
        assert_eq!(body(&j)["include_untracked"], true);
        let mut a = job("commit", Some("m"));
        a.args = json!({"amend": true, "signoff": true});
        let b = body(&a);
        assert_eq!((b["amend"].as_bool(), b["signoff"].as_bool()), (Some(true), Some(true)));
        let mut s = job("checkout_remote", None);
        s.args = json!({"branch": "origin/feature"});
        assert_eq!(body(&s)["branch"], "origin/feature");
        let mut st = job("stash_pop", None);
        st.args = json!({"sha": "abcdef"});
        assert_eq!(body(&st)["sha"], "abcdef");
    }

    #[test]
    fn the_confirmation_names_working_and_idle_sessions_like_nsh() {
        let t = confirm_text("push", None, Some(("origin", "main")), &["Fix (s1)".into()], &[]);
        assert_eq!(t, "Set upstream to origin/main\nWorking sessions: Fix (s1)\nIdle sessions: none");
        assert!(confirm_text("branch_delete_force", Some("old"), None, &[], &[]).contains("force delete; unmerged commits may be lost"));
        assert_eq!(title("branch_create"), "Create branch");
        assert_eq!(title("fetch"), "Git fetch");
    }

    #[test]
    fn force_delete_warns_before_its_live_confirmation() {
        assert_eq!(force_warning("old"), "Force deleting old can permanently lose unmerged commits. Continue to the live-session confirmation?");
    }

    #[test]
    fn live_session_rows_use_titles_when_they_have_them() {
        let v = json!({"working": [{"id": "s1", "title": "Fix"}, {"id": "s2"}]});
        assert_eq!(sessions(&v, "working"), [("s1".to_owned(), "Fix (s1)".to_owned()), ("s2".to_owned(), "s2".to_owned())]);
    }

    #[test]
    fn confirmation_body_warns_on_amend_ahead_zero_and_says_commit_all_stages_all() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.scm.status = Some(Ok(crate::scm::Status { ahead: Some(0), ..Default::default() }));
        let b = confirmation_body(&state, "commit", Some("fix"), &json!({"amend": true}), false, None, &["Fix (s1)".into()], &[]);
        assert!(b.contains("rewrites published history"), "{b}");
        let mut state2 = State::new(app.handle());
        state2.scm.status = Some(Ok(crate::scm::Status::default()));
        let b = confirmation_body(&state2, "commit", Some("fix"), &json!({"amend": false}), true, None, &[], &[]);
        assert!(b.contains("Nothing is staged. Stage all changes and then commit."), "{b}");
    }

    #[test]
    fn discard_confirmation_names_a_file_or_count_and_untracked_deletion() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        let mut c = crate::scm::GitChange { path: "new.txt".into(), status: "??".into(), old_path: None, staged: false, unstaged: true, added: 0, removed: 0, staged_added: 0, staged_removed: 0, unstaged_added: 0, unstaged_removed: 0 };
        c.unstaged = true;
        state.scm.status = Some(Ok(crate::scm::Status { changes: vec![c], ..Default::default() }));
        let b = confirmation_body(&state, "discard", None, &json!({"paths": ["new.txt"]}), false, None, &[], &[]);
        assert!(b.contains("new.txt") && b.contains("will be deleted"), "{b}");
        let b = confirmation_body(&state, "discard", None, &json!({"paths": ["a.txt", "new.txt"]}), false, None, &[], &[]);
        assert!(b.contains("2 files") && b.contains("Untracked files will be deleted"), "{b}");
    }

    #[test]
    fn stash_confirmation_names_the_entry_and_drop_warns() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        let entry = crate::scm::StashEntry { index: 0, sha: "abcdef1234".into(), message: "wip".into(), time: 1.0, branch: Some("main".into()) };
        state.scm.stash = Some(Ok(vec![entry]));
        let b = confirmation_body(&state, "stash_drop", None, &json!({"sha": "abcdef1234"}), false, None, &[], &[]);
        assert!(b.contains("Drop stash entry") && b.contains("wip") && b.contains("cannot be undone"), "{b}");
        let b = confirmation_body(&state, "stash_push", None, &json!({"include_untracked": true}), false, None, &[], &[]);
        assert!(b.contains("including untracked"), "{b}");
    }
}
