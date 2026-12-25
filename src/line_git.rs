//! Git status for the composer location line's checkout while Source Control shows another one. It is
//! read on demand, never polled, and never moves the Source Control panel.

use serde_json::Value;

use crate::app::State;
use crate::net;
use crate::scm::{self, Status};

#[derive(Default)]
pub struct LineGit {
    /// The project and worktree (`None`: the project's own) `status` describes or is being read for.
    key: Option<(String, Option<String>)>,
    status: Option<LineStatus>,
    loading: bool,
    /// Git may have changed there since the last read was sent.
    pub stale: bool,
}

pub struct LineStatus {
    pub status: Status,
    pub push_upstream: bool,
}

impl LineGit {
    pub fn is_about(&self, worktree: &Option<String>) -> bool { self.key.as_ref().is_some_and(|k| &k.1 == worktree) }

    pub fn status_for(&self, project: &str, worktree: &Option<String>) -> Option<&LineStatus> {
        self.key.as_ref().filter(|k| k.0 == project && &k.1 == worktree).and(self.status.as_ref())
    }
}

/// The checkout the line needs read for itself.
fn wanted(s: &State) -> Option<(String, Option<String>)> {
    if s.is_phone() { return None; }
    let line = crate::ui::line_checkout(s, s.model.selected()).filter(|l| !l.shown && l.branch.is_some())?;
    Some((s.project.clone()?, line.worktree))
}

/// Called every frame: sends at most one read, and only when the checkout changed or went stale.
pub fn sync(s: &mut State) {
    let want = wanted(s);
    if want != s.line_git.key {
        // Returning to a checkout reads it again: nothing kept it current meanwhile.
        s.line_git.key = want;
        s.line_git.status = None;
        s.line_git.stale = true;
    }
    if !s.line_git.stale || s.line_git.loading { return; }
    let Some((project, worktree)) = s.line_git.key.clone() else { return };
    s.line_git.stale = false;
    s.line_git.loading = true;
    let query = worktree.as_ref().map(|w| format!("?worktree={}", scm::encode(w))).unwrap_or_default();
    net::send(&s.handle, "GET", format!("/api/project/{project}/git{query}"), None, move |s: &mut State, r: Result<Value, String>, _| {
        receive(s, (project, worktree), r);
    });
}

fn receive(s: &mut State, asked: (String, Option<String>), r: Result<Value, String>) {
    s.line_git.loading = false;
    if s.line_git.key.as_ref() != Some(&asked) { return; }
    s.line_git.status = r.ok().map(|v| LineStatus {
        push_upstream: v["push_upstream"]["remote"].as_str().is_some() && v["push_upstream"]["branch"].as_str().is_some(),
        status: scm::parse_status(&v),
    });
    s.model.bump();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn source_control_refreshes_and_turns_ending_in_the_checkout_mark_it_stale() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        let mut tx = rune::Tx::default();
        let mut event = |s: &mut State, v: Value| crate::app::on_sync(s, net::SyncMsg::Event(v), &mut tx);
        event(&mut s, json!({"type": "git.changed", "data": {"project_id": "p"}}));
        assert!(std::mem::take(&mut s.line_git.stale), "git.changed");
        s.model.apply_snapshot(&json!({"watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "n", "path": "/r"}],
            "sessions": [{"id": "here", "project_id": "p", "directory": "/w"}, {"id": "main", "project_id": "p", "directory": "/r"}]}));
        s.project = Some("p".into());
        s.line_git.key = Some(("p".into(), Some("/w".into())));
        s.worktrees.insert("p".into(), vec![crate::app::Worktree { path: "/r".into(), branch: None, main: true },
            crate::app::Worktree { path: "/w".into(), branch: Some("w".into()), main: false }]);
        event(&mut s, json!({"type": "turn.summary", "session_id": "main", "data": {"id": "t", "status": "completed"}}));
        assert!(!s.line_git.stale, "a turn elsewhere");
        event(&mut s, json!({"type": "turn.summary", "session_id": "here", "data": {"id": "u", "status": "completed"}}));
        assert!(s.line_git.stale, "a turn that ended there");
    }

    #[test]
    fn late_answers_are_ignored_and_one_read_runs_at_a_time() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        let key = |w: &str| ("p".to_owned(), Some(w.to_owned()));
        let answer = json!({"head": {"branch": "a"}, "upstream": "o/a", "ahead": 1, "behind": 0});
        s.line_git.key = Some(key("/b"));
        s.line_git.loading = true;
        receive(&mut s, key("/a"), Ok(answer.clone()));
        assert!(s.line_git.status_for("p", &Some("/b".into())).is_none() && !s.line_git.loading);
        receive(&mut s, key("/b"), Ok(answer));
        assert_eq!(s.line_git.status_for("p", &Some("/b".into())).map(|x| x.status.ahead), Some(Some(1)));
        assert!(s.line_git.status_for("p", &None).is_none(), "never another checkout's data");
        // While a read is out nothing else is sent: the stale mark waits for it.
        s.line_git.loading = true;
        s.line_git.stale = true;
        s.line_git.key = None;
        sync(&mut s);
        assert!(s.line_git.stale);
    }
}
