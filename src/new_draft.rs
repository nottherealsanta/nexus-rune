//! The new-session draft tab: opening one makes a "New session" tab that keeps its text and
//! choices across tab and project switches, and is saved with its layout.
use rune::TextEdit;
use serde::{Deserialize, Serialize};

use crate::app::State;
use crate::layout::Tab;

/// The choices the new-session view sends with its session, saved with its draft.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picks {
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub effort: String,
    #[serde(default)]
    pub effort_default_selected: bool,
    #[serde(default)]
    pub worktree: bool,
    #[serde(default)]
    pub disabled: Vec<String>,
}

/// A scope's new-session draft: its composer text and picks. Saved with the layout.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedDraft {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub picks: Picks,
    /// How many images the draft held; images stay in memory, so a restored one loses them.
    #[serde(default)]
    pub images: usize,
}

fn picks(s: &State) -> Picks {
    let d = &s.draft_choice;
    Picks {
        agent: d.agent.clone(),
        model: d.model.clone(),
        effort: d.effort.clone(),
        effort_default_selected: d.effort_default_selected,
        worktree: s.draft_ctx.worktree,
        disabled: s.draft_ctx.disabled.clone(),
    }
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

/// Keep the live new-session draft (text, picks and attachments) per scope.
pub fn sync(s: &mut State) {
    if s.is_phone() { return; }
    let here = crate::layout_store::scope(s);
    let Some(scope) = s.new_draft_scope.clone() else { return };
    if s.model.selected().is_some() { return; }
    if scope != here { return; }
    // A closed draft keeps its text for next time; do not overwrite it while its tab is gone.
    if !s.layout.has_draft() && !s.draft_tabs.contains(&scope) { return; }
    if !s.images.is_empty() { s.new_draft_lost = 0; }
    let images = if s.images.is_empty() && s.new_draft_lost > 0 { s.new_draft_lost } else { s.images.len() };
    s.new_drafts.insert(scope.clone(), SavedDraft { text: s.draft.text.clone(), picks: picks(s), images });
    save_new_attach(s, &scope);
}

/// The new-session view of the current scope takes the composer (`load` puts its stored text and picks in it).
pub fn enter(s: &mut State, load: bool, force: bool) {
    // Every way into the new-session view comes through here, so no caller can save a question's answer as a draft.
    let staying = !force && s.model.selected().is_none() && s.new_draft_scope.as_ref() == Some(&crate::layout_store::scope(s));
    let left = !staying && crate::compose::leave_dictation(s);
    if (crate::ask::release(s) || left) && s.is_phone() {
        // The phone's composer otherwise follows into the new session.
        if let Some(old) = s.model.selected().map(str::to_owned) {
            stash_attach(s, old.clone());
            let draft = std::mem::take(&mut s.draft);
            s.drafts.insert(old, draft);
        }
    }
    if s.is_phone() { return; }
    let scope = crate::layout_store::scope(s);
    if !force && s.model.selected().is_none() && s.new_draft_scope.as_ref() == Some(&scope) { return; }
    match s.model.selected().map(str::to_owned) {
        Some(old) => { stash_attach(s, old.clone()); s.drafts.insert(old, s.draft.clone()); }
        None => { sync(s); s.pastes.clear(); s.images.clear(); }
    }
    let saved = s.new_drafts.get(&scope).cloned().unwrap_or_default();
    let epoch = s.draft_choice.epoch + 1;
    s.draft = if load { TextEdit::new(saved.text.clone()) } else { TextEdit::default() };
    if load {
        let d = &saved.picks;
        s.draft_choice = crate::pickers::DraftChoice {
            agent: d.agent.clone(), model: d.model.clone(), effort: d.effort.clone(),
            effort_default_selected: d.effort_default_selected, epoch,
        };
        s.draft_ctx.worktree = d.worktree;
        s.draft_ctx.disabled = d.disabled.clone();
        s.draft_ctx.asked = None;
        let attach = s.draft_attach.get(&new_key(&scope));
        s.pastes = attach.map(|a| a.0.clone()).unwrap_or_default();
        s.images = attach.map(|a| a.1.clone()).unwrap_or_default();
        s.new_draft_lost = if saved.images > 0 && s.images.is_empty() { saved.images } else { 0 };
    } else {
        s.draft_choice = crate::pickers::DraftChoice { epoch, ..Default::default() };
        s.draft_ctx.worktree = false;
        s.draft_ctx.disabled.clear();
        s.draft_ctx.asked = None;
        s.new_draft_lost = 0;
    }
    s.new_draft_scope = Some(scope);
}

/// A session is about to take the composer: keep the new-session draft first.
pub fn leave(s: &mut State) {
    if s.model.selected().is_none() { sync(s); }
    s.new_draft_scope = None;
}

/// The layout is about to be swapped for another project's.
pub fn leaving(s: &mut State) {
    crate::compose::leave_dictation(s);
    sync(s);
    let scope = crate::layout_store::scope(s);
    if matches!(s.layout.focused().active_tab(), Some(Tab::NewSession)) { s.draft_active.insert(scope); } else { s.draft_active.remove(&scope); }
    s.new_draft_scope = None;
}

/// A layout was installed: bring back that scope's draft tab.
pub fn restore(s: &mut State, scope: &str) {
    if s.layout.has_draft() {
        s.draft_tabs.insert(scope.to_owned());
        return;
    }
    if !s.draft_tabs.contains(scope) { return; }
    s.layout.add_draft(s.draft_active.contains(scope));
}

/// The draft tab is closing: its text stays for next time, its picks do not.
pub fn closing(s: &mut State) {
    sync(s);
    let here = crate::layout_store::scope(s);
    s.draft_tabs.remove(&here);
    s.draft_active.remove(&here);
    if let Some(d) = s.new_drafts.get_mut(&here) { d.picks = Picks::default(); d.images = 0; }
    if s.new_draft_scope.as_ref() == Some(&here) && s.model.selected().is_none() {
        s.draft = TextEdit::default();
        s.pastes.clear();
        s.images.clear();
        let epoch = s.draft_choice.epoch + 1;
        s.draft_choice = crate::pickers::DraftChoice { epoch, ..Default::default() };
        s.draft_ctx.worktree = false;
        s.draft_ctx.disabled.clear();
        s.draft_ctx.asked = None;
        s.new_draft_lost = 0;
    }
}

/// The first prompt created a session: its tab replaces the draft tab and the draft is spent.
pub fn sent(s: &mut State, scope: &str, id: &str) {
    s.draft_tabs.remove(scope);
    s.draft_active.remove(scope);
    s.new_drafts.remove(scope);
    s.draft_attach.remove(&new_key(scope));
    s.new_draft_lost = 0;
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
    use std::sync::{Mutex, MutexGuard};

    fn home() -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        static HOME: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        HOME.get_or_init(|| {
            let dir = std::env::temp_dir().join(format!("rune-new-draft-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            unsafe { std::env::set_var("NEXUS10_HOME", dir); }
        });
        guard
    }

    fn fresh() -> State {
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
        s
    }

    fn clear_layouts() {
        let dir = std::path::Path::new(&std::env::var_os("NEXUS10_HOME").unwrap()).join("rune-layouts.json");
        let _ = std::fs::remove_file(dir);
    }

    /// Project `a` (session s1) is shown with its session open; project `b` has session s2.
    fn state() -> State {
        clear_layouts();
        let mut s = fresh();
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

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    fn record(s: &mut State) -> u64 {
        let end = s.draft.text.len();
        crate::compose::dictation_started(s, end);
        s.voice.recording = Some(crate::voice::Recorder::test_capture(&[0.5; 4_000], 16_000));
        crate::compose::test_generation(s)
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    #[test]
    fn new_session_and_closing_the_tab_stop_recording_and_keep_the_words_with_the_session() {
        let _guard = home();
        for close in [false, true] {
            let mut s = state();
            s.draft = TextEdit::new("typed");
            let generation = record(&mut s);
            if close {
                let at = s.layout.focused().tabs.iter().position(|t| *t == Tab::Session("s1".into())).unwrap();
                crate::layout::close(&mut s, 1, at);
            } else {
                new_session_view(&mut s);
            }
            assert!(s.voice.recording.is_none() && s.model.selected().is_none());
            crate::compose::apply_test_final_of(&mut s, generation, Ok("spoken"), &mut Tx::default());
            assert_eq!(s.draft.text, "");
            app::open_session(&mut s, "s1".into());
            assert_eq!(s.draft.text, "typed spoken");
        }
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    #[test]
    fn a_new_session_dictation_stays_with_the_new_session_draft() {
        let _guard = home();
        let mut s = state();
        new_session_view(&mut s);
        type_text(&mut s, "fresh");
        let generation = record(&mut s);
        app::open_session(&mut s, "s1".into());
        assert!(s.voice.recording.is_none());
        crate::compose::apply_test_final_of(&mut s, generation, Ok("spoken"), &mut Tx::default());
        assert_eq!(s.draft.text, "");
        new_session_view(&mut s);
        assert_eq!(s.draft.text, "fresh spoken");
    }

    #[test]
    fn opening_a_new_session_creates_one_draft_tab_at_once() {
        let _guard = home();
        let mut s = state();
        assert_eq!(drafts(&s), 0);
        new_session_view(&mut s);
        assert_eq!(drafts(&s), 1);
        assert_eq!(s.layout.focused().active_tab(), Some(&Tab::NewSession));
        assert_eq!(s.model.selected(), None);
        type_text(&mut s, "h");
        type_text(&mut s, "hello");
        assert_eq!(drafts(&s), 1);
        new_session_view(&mut s);
        assert_eq!(drafts(&s), 1);
        assert_eq!(s.draft.text, "hello");
    }

    #[test]
    fn the_draft_tab_and_text_survive_a_project_switch() {
        let _guard = home();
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
    fn new_session_changed_model_survives_a_notification_switch_and_return() {
        let _guard = home();
        let mut s = state();
        new_session_view(&mut s);
        s.draft_choice.model = "openai/gpt-6".into();
        s.draft_choice.effort = "high".into();
        s.draft_choice.agent = "plan".into();
        s.draft_ctx.worktree = true;
        s.draft_ctx.disabled = vec!["bash".into()];
        sync(&mut s);
        // A notification opens another session's tab (s1).
        app::open_session(&mut s, "s1".into());
        assert_eq!(s.model.selected(), Some("s1"));
        assert_eq!(drafts(&s), 1, "the New session tab is still in the strip");
        // Back to the New session tab: its model and picks are kept.
        let at = s.layout.focused().tabs.iter().position(|t| *t == Tab::NewSession).unwrap();
        crate::layout::activate(&mut s, 1, at);
        assert_eq!(s.model.selected(), None);
        assert_eq!(s.draft_choice.model, "openai/gpt-6");
        assert_eq!(s.draft_choice.effort, "high");
        assert_eq!(s.draft_choice.agent, "plan");
        assert_eq!(s.draft_ctx.worktree, true);
        assert_eq!(s.draft_ctx.disabled, ["bash"]);
    }

    #[test]
    fn switching_to_another_tab_and_back_restores_the_text() {
        let _guard = home();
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
        let _guard = home();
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
        let _guard = home();
        let mut s = state();
        new_session_view(&mut s);
        type_text(&mut s, "abc");
        s.draft_choice.agent = "plan".into();
        sync(&mut s);
        type_text(&mut s, "");
        assert_eq!(drafts(&s), 1);
        type_text(&mut s, "abc");
        let scope = crate::layout_store::scope(&s);
        let at = s.layout.focused().tabs.iter().position(|t| *t == Tab::NewSession).unwrap();
        crate::layout::close(&mut s, 1, at);
        assert_eq!(drafts(&s), 0);
        sync(&mut s);
        assert_eq!(drafts(&s), 0);
        assert_eq!(s.new_drafts.get(&scope).map(|d| d.text.as_str()), Some("abc"));
        new_session_view(&mut s);
        assert_eq!(s.draft.text, "abc");
        assert_eq!(s.draft_choice.agent, "build", "a fresh draft asks Core for its agent");
        sync(&mut s);
        assert_eq!(drafts(&s), 1);
    }

    #[test]
    fn a_created_session_replaces_the_draft_tab_in_place() {
        let _guard = home();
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
    fn a_new_session_opened_at_startup_survives_worktrees_arriving() {
        let _guard = home();
        clear_layouts();
        let mut s = fresh();
        s.worktrees.remove("a");
        s.project = Some("a".into());
        crate::layout_store::switch(&mut s, "a", "/tmp/a");
        app::start_new(&mut s, &mut Tx::default());
        assert_eq!(drafts(&s), 1);
        assert_eq!(s.layout.focused().active_tab(), Some(&Tab::NewSession));
        type_text(&mut s, "typed at startup");
        s.worktrees.insert("a".into(), vec![Worktree { path: "/tmp/a".into(), branch: None, main: true }]);
        crate::layout_store::switch(&mut s, "a", "/tmp/a");
        crate::layout::follow(&mut s);
        assert_eq!(drafts(&s), 1);
        assert_eq!(s.layout.focused().active_tab(), Some(&Tab::NewSession));
        assert_eq!(s.draft.text, "typed at startup");
        crate::layout_store::save(&mut s);
        let on_disk = std::fs::read_to_string(std::path::Path::new(&std::env::var_os("NEXUS10_HOME").unwrap()).join("rune-layouts.json")).unwrap();
        assert!(on_disk.contains("NewSession"));
        assert!(on_disk.contains("typed at startup"));
    }

    #[test]
    fn the_draft_tab_text_and_picks_are_saved_and_survive_a_restart() {
        let _guard = home();
        clear_layouts();
        let mut s = fresh();
        crate::layout_store::switch(&mut s, "a", "/tmp/a");
        app::open_session(&mut s, "s1".into());
        new_session_view(&mut s);
        type_text(&mut s, "not lost");
        s.draft_choice.model = "openai/gpt-6".into();
        s.draft_choice.effort = "high".into();
        s.draft_choice.effort_default_selected = true;
        s.draft_choice.agent = "plan".into();
        s.draft_ctx.worktree = true;
        s.draft_ctx.disabled = vec!["bash".into()];
        sync(&mut s);
        assert_eq!(drafts(&s), 1);
        crate::layout_store::save(&mut s);
        let on_disk = std::fs::read_to_string(std::path::Path::new(&std::env::var_os("NEXUS10_HOME").unwrap()).join("rune-layouts.json")).unwrap();
        assert!(on_disk.contains("NewSession"));
        assert!(on_disk.contains("not lost"));
        assert!(on_disk.contains("openai/gpt-6"));
        // A fresh app on the same home restores the tab, its text and its picks.
        let mut r = fresh();
        crate::layout_store::switch(&mut r, "a", "/tmp/a");
        crate::layout::follow(&mut r);
        assert_eq!(drafts(&r), 1);
        assert_eq!(r.layout.focused().active_tab(), Some(&Tab::NewSession));
        assert_eq!(r.draft.text, "not lost");
        assert_eq!(r.draft_choice.model, "openai/gpt-6");
        assert_eq!(r.draft_choice.effort, "high");
        assert!(r.draft_choice.effort_default_selected);
        assert_eq!(r.draft_choice.agent, "plan");
        assert!(r.draft_ctx.worktree);
        assert_eq!(r.draft_ctx.disabled, ["bash"]);
    }

    #[test]
    fn a_restored_draft_reports_images_that_were_not_kept() {
        let _guard = home();
        clear_layouts();
        let mut s = fresh();
        crate::layout_store::switch(&mut s, "a", "/tmp/a");
        app::open_session(&mut s, "s1".into());
        new_session_view(&mut s);
        s.draft = TextEdit::new("[Image A]");
        s.images.push(crate::compose::Image { id: "img1".into(), name: "Image A".into(), data_url: String::new(), preview: None });
        sync(&mut s);
        crate::layout_store::save(&mut s);
        let mut r = fresh();
        crate::layout_store::switch(&mut r, "a", "/tmp/a");
        crate::layout::follow(&mut r);
        assert_eq!(r.images.len(), 0);
        assert_eq!(r.new_draft_lost, 1);
    }
}
