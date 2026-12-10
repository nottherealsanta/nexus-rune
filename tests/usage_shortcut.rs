use nexus_rune::app::State;
use rune::{col, El, Env, Key, KeyEvent, Mods, Runtime, TextEdit};
use rune_kit::{Kit, TextArea};

fn view(s: &State, _: &mut rune::Cx<State>) -> El {
    col().child(
        TextArea::new(&s.draft).plain()
            .on_edit(|s: &mut State| &mut s.draft)
            .on_key_preview(nexus_rune::compose::key)
            .build(&Kit::neutral(true)).key("composer"),
    )
}

#[test]
fn ctrl_u_opens_usage_from_composer_without_deleting_the_draft() {
    let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
    let mut state = State::new(app.handle());
    state.draft = TextEdit::new("keep this draft");
    let mut rt = Runtime::new(state, view, (520.0, 260.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt.click("composer");
    rt.frame(0.1);
    rt.key(KeyEvent { key: Key::Text("u".into()), mods: Mods { ctrl: true, ..Mods::default() } });
    rt.frame(0.1);
    assert!(rt.state.usage_open);
    assert_eq!(rt.state.draft.text, "keep this draft");
}
