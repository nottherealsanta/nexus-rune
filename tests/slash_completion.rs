use nexus_rune::{app::State, model::Conn};
use rune::{El, Env, Key, KeyEvent, Mods, Runtime, TextEdit, col};
use rune_kit::{Kit, TextArea};

fn runtime(draft: &str) -> Runtime<State> {
    let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
    let mut state = State::new(app.handle());
    state.conn = Conn::Live;
    state.draft = TextEdit::new(draft);
    let mut rt = Runtime::new(state, |s: &State, _: &mut rune::Cx<State>| -> El {
        col().child(TextArea::new(&s.draft).plain().on_edit(|s: &mut State| &mut s.draft)
            .on_key_preview(nexus_rune::compose::key).build(&Kit::neutral(true)).key("composer"))
    }, (520.0, 260.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt.click("composer");
    rt.frame(0.1);
    rt
}

fn press(rt: &mut Runtime<State>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    rt.frame(0.1);
}

#[test]
fn enter_completes_the_highlighted_slash_command_without_running_it() {
    let mut rt = runtime("/sett");
    press(&mut rt, Key::Enter, Mods::default());
    assert_eq!(rt.state.draft.text, "/settings ");
    assert!(!matches!(rt.state.centre, nexus_rune::app::Centre::Settings));
}

#[test]
fn tab_completes_without_running_the_command() {
    let mut rt = runtime("/mod");
    press(&mut rt, Key::Tab, Mods::default());
    assert_eq!(rt.state.draft.text, "/model ");
    assert!(rt.state.picker.is_none());
}

#[test]
fn modified_enter_does_not_activate_the_suggestion() {
    let mut rt = runtime("/mod");
    press(&mut rt, Key::Enter, Mods { shift: true, ..Mods::default() });
    assert!(rt.state.picker.is_none());
    assert!(rt.state.draft.text.contains("/mod"));
}

#[test]
fn a_second_enter_runs_the_completed_slash_command() {
    let mut rt = runtime("/sett");
    press(&mut rt, Key::Enter, Mods::default());
    press(&mut rt, Key::Enter, Mods::default());
    assert!(rt.state.draft.text.is_empty());
    assert!(matches!(rt.state.centre, nexus_rune::app::Centre::Settings));
}
