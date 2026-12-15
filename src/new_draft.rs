//! The new-session draft tab: typing into a project's new-session view makes a "New session" tab that
//! keeps its text across tab and project switches. In memory only; the saved layout leaves it out.
use rune::TextEdit;

use crate::app::State;
use crate::layout::Tab;

fn in_new_view(s: &State) -> bool {
    s.model.selected().is_none() && matches!(s.layout.focused().active_tab(), None | Some(Tab::NewSession))
}

/// Save the live pastes and images under `key`, leaving the composer without them.
pub fn stash_attach(s: &mut State, key: String) {
    let held = (std::mem::take(&mut s.pastes), std::mem::take(&mut s.images));
    if held.0.is_empty() && held.1.is_empty() { s.draft_attach.remove(&key); } else { s.draft_attach.insert(key, held); }
}

/// Put the pastes and images saved under `key` (if any) in the composer.
pub fn take_attach(s: &mut State, key: &str) {
    let (pastes, images) = s.draft_attach.remove(key).unwrap_or_default();
    s.pastes = pastes;
    s.images = images;
}

fn new_key(scope: &str) -> String { format!("new:{scope}") }

fn save_new_attach(s: &mut State, scope: &str) {
    let held = (s.pastes.clone(), s.images.clone());
    if held.0.is_empty() && held.1.is_empty() { s.draft_attach.remove(&new_key(scope)); } else { s.draft_attach.insert(new_key(scope), held); }
}

/// Keep the composer text of the new-session view per scope, and make the tab once it holds something.
pub fn sync(s: &mut State) {
    if s.is_phone() { return; }
    let here = crate::layout_store::scope(s);
    if s.new_draft_scope.is_none() && in_new_view(s) { s.new_draft_scope = Some(here.clone()); }
    let Some(scope) = s.new_draft_scope.clone() else { return };
    if s.model.selected().is_some() { return; }
    let held = !s.draft.text.is_empty() || !s.images.is_empty();
    if held {
        s.new_drafts.insert(scope.clone(), s.draft.clone());
        save_new_attach(s, &scope);
        s.draft_tabs.insert(scope.clone());
    } else if s.draft_tabs.contains(&scope) {
        s.new_drafts.insert(scope.clone(), s.draft.clone());
        save_new_attach(s, &scope);
    }
    if held && scope == here && !s.layout.has_draft() {
        s.layout.add_draft(true);
    }
}

/// The new-session view of the current scope takes the composer (`load` puts its stored text in it).
pub fn enter(s: &mut State, load: bool, force: bool) {
    if s.is_phone() { return; }
    let scope = crate::layout_store::scope(s);
    if !force && s.model.selected().is_none() && s.new_draft_scope.as_ref() == Some(&scope) { return; }
    match s.model.selected().map(str::to_owned) {
        Some(old) => { stash_attach(s, old.clone()); s.drafts.insert(old, s.draft.clone()); }
        None => { sync(s); s.pastes.clear(); s.images.clear(); }
    }
    s.draft = if load { s.new_drafts.get(&scope).cloned().unwrap_or_default() } else { TextEdit::default() };
    if load { s.pastes = s.draft_attach.get(&new_key(&scope)).map(|a| a.0.clone()).unwrap_or_default(); s.images = s.draft_attach.get(&new_key(&scope)).map(|a| a.1.clone()).unwrap_or_default(); }
    s.new_draft_scope = Some(scope);
}

/// A session is about to take the composer: keep the new-session text first.
pub fn leave(s: &mut State) {
    if s.model.selected().is_none() { sync(s); }
    s.new_draft_scope = None;
}

/// The layout is about to be swapped for another project's.
pub fn leaving(s: &mut State) {
    sync(s);
    let scope = crate::layout_store::scope(s);
    if matches!(s.layout.focused().active_tab(), Some(Tab::NewSession)) { s.draft_active.insert(scope); } else { s.draft_active.remove(&scope); }
}

/// A layout was installed: bring back that scope's draft tab.
pub fn restore(s: &mut State, scope: &str) {
    if !s.draft_tabs.contains(scope) || s.layout.has_draft() { return; }
    s.layout.add_draft(s.draft_active.contains(scope));
}

/// The draft tab is closing: its text stays, its tab does not come back until the draft is opened again.
pub fn closing(s: &mut State) {
    sync(s);
    let here = crate::layout_store::scope(s);
    s.draft_tabs.remove(&here);
    s.draft_active.remove(&here);
    if s.new_draft_scope.as_ref() == Some(&here) && s.model.selected().is_none() { s.draft = TextEdit::default(); s.pastes.clear(); s.images.clear(); }
}

/// The first prompt created a session: its tab replaces the draft tab and the draft is spent.
pub fn sent(s: &mut State, scope: &str, id: &str) {
    s.draft_tabs.remove(scope);
    s.draft_active.remove(scope);
    s.new_drafts.remove(scope);
    s.draft_attach.remove(&new_key(scope));
    if crate::layout_store::scope(s) == scope {
        let root = s.model.root_of(id).to_owned();
        s.layout.replace_draft(Tab::Session(root));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{self, Worktree};
    use rune::Tx;

    fn home() {
        static HOME: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        HOME.get_or_init(|| {
            let dir = std::env::temp_dir().join(format!("rune-new-draft-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            unsafe { std::env::set_var("NEXUS10_HOME", dir); }
        });
    }

    /// Project `a` (session s1) is shown with its session open; project `b` has session s2.
    fn state() -> State {
        home();
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.apply_snapshot(&serde_json::json!({
            "projects":[{"id":"a","path":"/tmp/a"},{"id":"b","path":"/tmp/b"}],
            "sessions":[{"id":"s1","project_id":"a","directory":"/tmp/a"},{"id":"s2","project_id":"b","directory":"/tmp/b"}]
        }));
        for (p, path) in [("a", "/tmp/a"), ("b", "/tmp/b")] {
            s.worktrees.insert(p.into(), vec![Worktree { path: path.into(), branch: None, main: true }]);
        }
        s.project = Some("a".into());
        crate::layout_store::switch(&mut s, "a", "/tmp/a");
        app::open_session(&mut s, "s1".into());
        s
    }

    fn type_text(s: &mut State, text: &str) {
        s.draft = TextEdit::new(text);
        sync(s);
    }

    fn drafts(s: &State) -> usize {
        s.layout.groups.iter().map(|g| g.tabs.iter().filter(|t| **t == Tab::NewSession).count()).sum()
    }

    fn new_session_view(s: &mut State) { app::start_new(s, &mut Tx::default()); }

    #[test]
    fn typing_in_the_new_session_view_creates_one_draft_tab() {
        let mut s = state();
        new_session_view(&mut s);
        assert_eq!(drafts(&s), 0);
        type_text(&mut s, "h");
        type_text(&mut s, "hello");
        assert_eq!(drafts(&s), 1);
        assert_eq!(s.layout.focused().active_tab(), Some(&Tab::NewSession));
        assert_eq!(s.model.selected(), None);
        new_session_view(&mut s);
        assert_eq!(drafts(&s), 1);
        assert_eq!(s.draft.text, "hello");
    }

    #[test]
    fn the_draft_tab_and_text_survive_a_project_switch() {
        let mut s = state();
        new_session_view(&mut s);
        type_text(&mut s, "draft in a");
        app::press_project(&mut s, "b".into());
        assert_eq!(s.project.as_deref(), Some("b"));
        assert_eq!(drafts(&s), 0);
        assert_eq!(s.model.selected(), Some("s2"));
        app::press_project(&mut s, "a".into());
        assert_eq!(drafts(&s), 1);
        assert_eq!(s.layout.focused().active_tab(), Some(&Tab::NewSession));
        assert_eq!(s.model.selected(), None);
        assert_eq!(s.draft.text, "draft in a");
    }

    #[test]
    fn switching_to_another_tab_and_back_restores_the_text() {
        let mut s = state();
        new_session_view(&mut s);
        type_text(&mut s, "keep me");
        crate::layout::activate(&mut s, 1, 0);
        assert_eq!(s.model.selected(), Some("s1"));
        assert_ne!(s.draft.text, "keep me");
        let at = s.layout.focused().tabs.iter().position(|t| *t == Tab::NewSession).unwrap();
        crate::layout::activate(&mut s, 1, at);
        assert_eq!(s.draft.text, "keep me");
        assert_eq!(drafts(&s), 1);
    }

    #[test]
    fn an_image_stays_with_the_new_session_draft_and_does_not_follow_the_composer() {
        let mut s = state();
        new_session_view(&mut s);
        s.draft = TextEdit::new("[Image A]");
        s.images.push(crate::compose::Image { id: "img1".into(), name: "Image A".into(), data_url: String::new(), preview: None });
        sync(&mut s);
        crate::layout::activate(&mut s, 1, 0);
        assert_eq!(s.model.selected(), Some("s1"));
        assert!(s.images.is_empty(), "the session composer has no image");
        let at = s.layout.focused().tabs.iter().position(|t| *t == Tab::NewSession).unwrap();
        crate::layout::activate(&mut s, 1, at);
        assert_eq!(s.images.len(), 1);
        assert_eq!(s.draft.text, "[Image A]");
    }

    #[test]
    fn clearing_the_text_keeps_the_tab_and_closing_keeps_the_text() {
        let mut s = state();
        new_session_view(&mut s);
        type_text(&mut s, "abc");
        type_text(&mut s, "");
        assert_eq!(drafts(&s), 1);
        type_text(&mut s, "abc");
        let at = s.layout.focused().tabs.iter().position(|t| *t == Tab::NewSession).unwrap();
        crate::layout::close(&mut s, 1, at);
        assert_eq!(drafts(&s), 0);
        sync(&mut s);
        assert_eq!(drafts(&s), 0);
        new_session_view(&mut s);
        assert_eq!(s.draft.text, "abc");
        sync(&mut s);
        assert_eq!(drafts(&s), 1);
    }

    #[test]
    fn a_created_session_replaces_the_draft_tab_in_place() {
        let mut s = state();
        new_session_view(&mut s);
        type_text(&mut s, "first prompt");
        let scope = s.new_draft_scope.clone().unwrap();
        let before: Vec<Tab> = s.layout.focused().tabs.clone();
        let at = before.iter().position(|t| *t == Tab::NewSession).unwrap();
        s.draft.clear();
        s.model.apply_snapshot(&serde_json::json!({
            "projects":[{"id":"a","path":"/tmp/a"},{"id":"b","path":"/tmp/b"}],
            "sessions":[{"id":"s1","project_id":"a","directory":"/tmp/a"},{"id":"s2","project_id":"b","directory":"/tmp/b"},{"id":"n1","project_id":"a","directory":"/tmp/a"}]
        }));
        sent(&mut s, &scope, "n1");
        app::open_session(&mut s, "n1".into());
        let tabs = &s.layout.focused().tabs;
        assert_eq!(drafts(&s), 0);
        assert_eq!(tabs.len(), before.len());
        assert_eq!(tabs[at], Tab::Session("n1".into()));
        assert_eq!(s.layout.focused().active_tab(), Some(&Tab::Session("n1".into())));
        assert!(s.draft_tabs.is_empty() && s.new_drafts.is_empty());
        assert_eq!(s.model.selected(), Some("n1"));
    }

    #[test]
    fn the_saved_layout_omits_the_draft_tab() {
        let mut s = state();
        new_session_view(&mut s);
        type_text(&mut s, "not saved");
        assert_eq!(drafts(&s), 1);
        crate::layout_store::save(&mut s);
        let saved = serde_json::to_string(&s.layout.without_draft()).unwrap();
        assert!(!saved.contains("NewSession"));
        assert!(saved.contains("s1"));
        let on_disk = std::fs::read_to_string(std::path::Path::new(&std::env::var_os("NEXUS10_HOME").unwrap()).join("rune-layouts.json")).unwrap();
        assert!(!on_disk.contains("NewSession"));
    }
}
