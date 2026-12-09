//! Git actions in the Git pane (manifest `git.*`; NSH `commands.ts` `confirmGit`; Core's `POST …/git/action`, keyed):
//! commit with a message, switch / create / delete a branch, fetch, pull and push. Every action but stage and
//! unstage first reads which sessions are working in the checkout (`GET …/git/live`) and confirms with the user,
//! naming them; Core rechecks that list under its lock. Hooks run on commit and push never forces.

use rune::{El, Tx, col, el, row, text};
use rune_kit::{ButtonVariant, Dialog, Kit, TextInput};
use serde_json::{Value, json};

use crate::app::State;
use crate::commands::{Confirm, ConfirmRun};
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, META};

#[derive(Clone, Debug, PartialEq)]
pub struct Branch { pub name: String, pub local: bool, pub current: bool }

/// A confirmed action, ready to send.
#[derive(Clone, Debug, PartialEq)]
pub struct Job { pub action: String, pub value: Option<String>, pub live: Vec<String>, pub project: String, pub worktree: Option<String> }

#[derive(Default)]
pub struct GitUi {
    /// The text dialog (commit message, new branch name, branch to delete).
    pub input: Option<(String, rune::TextEdit)>,
    /// The branch picker is open.
    pub picker: bool,
}

pub fn title(action: &str) -> String {
    match action {
        "commit" => "Commit message".into(), "switch" => "Switch branch".into(), "branch_create" => "Create branch".into(),
        "branch_delete" => "Delete branch".into(), "branch_delete_force" => "Force delete branch".into(),
        other => format!("Git {}", other.replace('_', " ")),
    }
}

/// The request body of a confirmed action.
pub fn body(job: &Job) -> Value {
    let mut b = json!({"action": job.action, "confirmed_live": job.live});
    if let Some(v) = &job.value { if job.action == "discard" { b["paths"] = json!([v]); } else { b["value"] = json!(v); } }
    if let Some(w) = &job.worktree { b["worktree"] = json!(w); }
    if job.action == "branch_delete_force" { b["force_confirmed"] = json!(true); }
    b
}

/// The confirmation text: what will happen, then who is working in the checkout.
pub fn confirm_text(action: &str, value: Option<&str>, upstream: Option<(&str, &str)>, working: &[String], idle: &[String]) -> String {
    let detail = match (action, upstream, value) {
        ("push", Some((remote, branch)), _) => format!("Set upstream to {remote}/{branch}\n"),
        ("branch_delete_force", _, Some(v)) => format!("{v} (force delete; unmerged commits may be lost)\n"),
        ("commit", _, Some(v)) => format!("Commit staged changes: {v}\n"),
        ("discard", _, Some(v)) => format!("Discard changes to {v}? This cannot be undone.\n"),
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

/// Ask Core who is working in the checkout, then confirm.
pub fn confirm_action(s: &mut State, action: &str, value: Option<String>) { confirm_action_confirm(s, action, value, None); }

/// The same live-session check from a confirm dialog: failures stay in that dialog.
pub fn confirm_action_confirm(s: &mut State, action: &str, value: Option<String>, token: Option<u64>) {
    let Some(project) = s.project.clone() else { return };
    confirm_at(s, action, value, project, s.git.worktree.clone(), token);
}

fn confirm_at(s: &mut State, action: &str, value: Option<String>, project: String, worktree: Option<String>, token: Option<u64>) {
    let upstream = (action == "push").then(|| s.git.push_upstream.clone()).flatten();
    let action = action.to_owned();
    let query = worktree.as_ref().map(|w| format!("?worktree={}", crate::panes::encode(w))).unwrap_or_default();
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
        let value = match &upstream { Some((remote, _)) => Some(remote.clone()), None => value };
        let body = confirm_text(&action, value.as_deref(), upstream.as_ref().map(|(r, b)| (r.as_str(), b.as_str())),
            &working.iter().map(|w| w.1.clone()).collect::<Vec<_>>(), &idle.iter().map(|w| w.1.clone()).collect::<Vec<_>>());
        s.confirm = Some(Confirm::new(title(&action), body, "Continue",
            ConfirmRun::Git(Job { action, value, live: working.into_iter().map(|w| w.0).collect(), project, worktree })));
    });
}

/// The user confirmed: send it keyed, then read the pane again.
pub fn run(s: &mut State, job: Job) { run_confirm(s, job, None); }

/// The confirmed action from a dialog: keep it open with the error when Core refuses.
pub fn run_confirm(s: &mut State, job: Job, token: Option<u64>) {
    let project = job.project.clone();
    let what = job.action.clone();
    net::send_keyed_detailed(&s.handle, "POST", format!("/api/project/{project}/git/action"), Some(body(&job)), move |s: &mut State, r, _| {
        let outcome = match &r {
            Ok(_) => { s.notice = Some(format!("Git {} done", what.replace('_', " "))); Ok(()) }
            Err(e) if e.status == Some(409) && e.code.as_deref() == Some("worktree_live") => {
                confirm_at(s, &job.action, job.value, project, job.worktree, None); return;
            }
            Err(e) => { s.notice = Some(format!("Git {} failed: {e}", what.replace('_', " "))); Err(format!("Git {} failed: {e}", what.replace('_', " "))) }
        };
        if let Some(t) = token { crate::commands::confirm_done(s, t, outcome); }
        crate::panes::load_git(s);
    });
}

/// A command from the manifest (`git.commit`, `git.switch`, …).
pub fn command(s: &mut State, id: &str, tx: &mut Tx) {
    let action = id.trim_start_matches("git.");
    match action {
        "switch" => { s.git_ui.picker = true; crate::panes::load_git(s); }
        "commit" | "branch_create" | "branch_delete" | "branch_delete_force" => {
            s.git_ui.input = Some((action.to_owned(), rune::TextEdit::new("")));
            tx.focus("git-input", false);
        }
        "fetch" | "pull" | "push" => confirm_action(s, action, None),
        "discard" => { if let Some(path) = s.git.selected.clone() { confirm_action(s, action, Some(path)); } }
        _ => {}
    }
}

/// The preliminary warning before force delete's live-session confirmation (NSH's `git.branch_delete_force`).
pub fn force_warning(value: &str) -> String {
    format!("Force deleting {value} can permanently lose unmerged commits. Continue to the live-session confirmation?")
}

fn submit(s: &mut State) {
    let Some((action, edit)) = s.git_ui.input.take() else { return };
    let value = edit.text.trim().to_owned();
    if value.is_empty() { return; }
    if action == "branch_delete_force" {
        s.confirm = Some(Confirm::new("Force delete branch", force_warning(&value), "Continue",
            ConfirmRun::GitConfirm(action, Some(value))));
        return;
    }
    confirm_action(s, &action, Some(value));
}

pub fn dialogs(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    if let Some((action, edit)) = &s.git_ui.input {
        let input = TextInput::new(edit).label(title(action)).placeholder(if action == "commit" { "Describe the change" } else { "branch name" }).text_style(BASE)
            .on_edit(|s: &mut State| &mut s.git_ui.input.as_mut().expect("git input open").1)
            .on_submit(|s: &mut State, _| submit(s))
            .build(k).key("git-input").w_full();
        let buttons = crate::dialog_footer::actions(t, vec![
            crate::dialog_footer::button("Cancel", ButtonVariant::Ghost).on_press(|s: &mut State| s.git_ui.input = None).build(k).key("cancel"),
            crate::dialog_footer::button(if action == "commit" { "Commit" } else { "Continue" }, ButtonVariant::Neutral).on_press(|s: &mut State| submit(s)).build(k).key("ok"),
        ]);
        Dialog::new("git-input-dialog", title(action)).open(true).width(460.0).fit().on_close(|s: &mut State| s.git_ui.input = None)
            .child(col().w_full().px(16.0).pb(8.0).child(input)).footer(buttons).build(k, layer);
    }
    if s.git_ui.picker {
        let mut list = col().w_full().gap(1.0);
        let branches = s.git.branches.iter().filter(|b| b.local);
        let mut any = false;
        for b in branches {
            any = true;
            let name = b.name.clone();
            let mut r = row().key(format!("branch:{}", b.name)).w_full().h(30.0).px(10.0).gap(8.0).center_y().radius(3.0).role("button").label(b.name.clone())
                .child(text(b.name.clone()).font(BASE).color(if b.current { t.accent } else { t.text }).truncate().grow(1.0).shrink().min_w(0.0));
            if b.current { r = r.child(text("current").font(META).color(t.muted)); } else { r = r.hover_fill(t.hover).on_press(move |s: &mut State| { s.git_ui.picker = false; confirm_action(s, "switch", Some(name.clone())); }); }
            list = list.child(r);
        }
        if !any { list = list.child(text("No local branches.").font(BASE).color(t.muted).px(10.0).py(8.0)); }
        let buttons = crate::dialog_footer::actions(t, vec![
            crate::dialog_footer::button("Cancel", ButtonVariant::Ghost).on_press(|s: &mut State| s.git_ui.picker = false).build(k).key("cancel"),
        ]);
        Dialog::new("git-branches", "Switch branch").open(true).width(420.0).fit().on_close(|s: &mut State| s.git_ui.picker = false)
            .child(col().w_full().px(8.0).pb(8.0).max_h(360.0).scroll(rune::ScrollSpec::default()).child(list)).footer(buttons).build(k, layer);
    }
    let _ = el;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_are_sent_with_the_live_sessions_they_were_confirmed_against() {
        let job = Job { action: "commit".into(), value: Some("fix it".into()), live: vec!["s1".into()], project: "p".into(), worktree: None };
        assert_eq!(body(&job), json!({"action": "commit", "confirmed_live": ["s1"], "value": "fix it"}));
        let force = Job { action: "branch_delete_force".into(), value: Some("old".into()), live: vec![], project: "p".into(), worktree: None };
        assert_eq!(body(&force)["force_confirmed"], true);
        assert!(body(&Job { action: "fetch".into(), value: None, live: vec![], project: "p".into(), worktree: None }).get("value").is_none());
        assert_eq!(body(&Job { action: "discard".into(), value: Some("a.txt".into()), live: vec![], project: "p".into(), worktree: None }), json!({"action":"discard", "paths":["a.txt"], "confirmed_live":[]}));
        assert!(confirm_text("discard", Some("a.txt"), None, &[], &[]).contains("This cannot be undone"));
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
}
