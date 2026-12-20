//! The new-session view's starting-context preview (NSH `newsession.tsx`, plan K4): Core plans the
//! session the way creation does (`POST /api/draft/context`) and answers with the first request it
//! would send, so every line here is what the model will receive, not a client guess. Tools, skills
//! and MCP servers switch off in the draft (`disabled_tools`, sent when the session is created); the
//! answer is asked again whenever the draft changes. The card itself is in `starting_context`.

use rune::El;
use serde_json::{Value, json};

use crate::app::State;
use crate::model::Conn;
use crate::net;
use crate::theme::Tokens;

#[derive(Default)]
pub struct DraftCtx {
    pub worktree: bool,
    /// `disabled_tools` of the draft: tool names, `skill:<name>`, `mcp:<server>`.
    pub disabled: Vec<String>,
    /// Core's last answer (kept while a changed draft is asked again, so rows do not blink).
    pub answer: Option<Value>,
    pub error: Option<String>,
    pub(crate) asked: Option<String>,
    seq: u64,
}

/// The request body for the draft, or `None` without a project.
pub fn body(s: &State) -> Option<Value> {
    let project = s.project.as_ref()?;
    let d = &s.draft_choice;
    let mut b = json!({"project": project, "disabled_tools": s.draft_ctx.disabled});
    if s.draft_ctx.worktree { b["worktree"] = json!(true); }
    if !d.agent.is_empty() { b["agent"] = json!(d.agent); }
    if !d.model.is_empty() { b["model"] = json!(d.model); }
    if !d.effort.is_empty() { b["effort"] = json!(d.effort); }
    Some(b)
}

/// Whether the new-session view is what the user is looking at.
fn showing(s: &State) -> bool {
    s.model.selected().is_none() && s.project.is_some() && s.centre == crate::app::Centre::Session && s.conn == Conn::Live
        && matches!(s.layout.focused().active_tab(), None | Some(crate::layout::Tab::NewSession)) && !s.is_phone()
}

/// Ask Core for the draft's context when the view shows and the draft differs from what was last asked.
pub fn ensure(s: &mut State) {
    if !showing(s) { return; }
    let Some(b) = body(s) else { return };
    let key = b.to_string();
    if s.draft_ctx.asked.as_deref() == Some(key.as_str()) { return; }
    s.draft_ctx.asked = Some(key);
    s.draft_ctx.seq += 1;
    let seq = s.draft_ctx.seq;
    net::send(&s.handle, "POST", "/api/draft/context", Some(b), move |s: &mut State, r, _| {
        if s.draft_ctx.seq != seq { return; }
        match r {
            Ok(v) => { s.draft_ctx.answer = Some(v); s.draft_ctx.error = None; }
            Err(e) => s.draft_ctx.error = Some(e),
        }
        s.model.bump();
    });
}

/// Ask Core again even when the draft is unchanged (after `/learn` installs skills).
pub fn reload(s: &mut State) {
    s.draft_ctx.asked = None;
    ensure(s);
}

/// Switch one tool, skill or server in the draft.
pub fn toggle(s: &mut State, key: String) {
    let d = &mut s.draft_ctx.disabled;
    if let Some(at) = d.iter().position(|k| *k == key) { d.remove(at); } else { d.push(key); }
    s.model.bump();
    ensure(s);
}

/// A new session was created (or the view reset): the draft starts over.
pub fn reset(s: &mut State) {
    s.draft_ctx = DraftCtx::default();
}

/// The preview card at the top of the new-session view.
pub fn card(s: &State, t: &Tokens) -> El {
    crate::starting_context::draft_card(s, t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Conn;

    #[test]
    fn the_body_carries_the_drafts_choices_and_switches() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.project = Some("p1".into());
        s.draft_choice.agent = "plan".into();
        s.draft_choice.model = "codex/gpt-6".into();
        s.draft_ctx.disabled = vec!["bash".into(), "skill:pdf".into()];
        s.draft_ctx.worktree = true;
        let b = body(&s).expect("project present");
        assert_eq!(b["project"], "p1");
        assert_eq!(b["agent"], "plan");
        assert_eq!(b["model"], "codex/gpt-6");
        assert_eq!(b["worktree"], true);
        assert_eq!(b["disabled_tools"], json!(["bash", "skill:pdf"]));
        s.project = None;
        assert!(body(&s).is_none());
    }

    #[test]
    fn toggling_a_key_flips_it_and_keeps_the_order() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.conn = Conn::Live;
        toggle(&mut s, "bash".into());
        toggle(&mut s, "skill:pdf".into());
        assert_eq!(s.draft_ctx.disabled, ["bash", "skill:pdf"]);
        toggle(&mut s, "bash".into());
        assert_eq!(s.draft_ctx.disabled, ["skill:pdf"]);
    }
}
