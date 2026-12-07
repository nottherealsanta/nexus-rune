//! Ctrl+V in the composer reads the image first, then text, like the TUI.

use nexus_rune::app::State;
use rune::{ClipboardContent, El, Env, Key, KeyEvent, Mods, Runtime, TextEdit, col};
use rune_kit::{Kit, TextArea};

fn view(s: &State, _: &mut rune::Cx<State>) -> El {
    col().padding(12.0).child(
        TextArea::new(&s.draft)
            .plain()
            .on_edit(|s: &mut State| &mut s.draft)
            .on_key_preview(nexus_rune::compose::key)
            .on_input_paste(nexus_rune::compose::on_paste)
            .build(&Kit::neutral(true))
            .key("composer"),
    )
}

fn runtime() -> (Runtime<State>, rune::clipboard::MemoryClipboard) {
    let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
    let state = State::new(app.handle());
    let mut rt = Runtime::new(state, view, (520.0, 260.0), Env::new(true, 1.0));
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    rt.frame(0.0);
    rt.click("composer");
    rt.frame(0.1);
    (rt, clipboard)
}

fn ctrl_v() -> KeyEvent {
    KeyEvent { key: Key::Text("v".into()), mods: Mods { ctrl: true, ..Mods::default() } }
}

fn paste(rt: &mut Runtime<State>) {
    rt.key(ctrl_v());
    rt.frame(0.1);
    rt.frame(0.1);
}

#[test]
fn ctrl_v_inserts_short_text() {
    let (mut rt, clipboard) = runtime();
    clipboard.set_content(ClipboardContent::new("from the clipboard"));
    paste(&mut rt);
    assert_eq!(rt.state.draft.text, "from the clipboard");
}

#[test]
fn ctrl_v_collapses_long_text_to_a_marker() {
    let (mut rt, clipboard) = runtime();
    let long = "x".repeat(800);
    clipboard.set_content(ClipboardContent::new(long.clone()));
    paste(&mut rt);
    assert_eq!(rt.state.draft.text, "[Pasted ~200 tokens]");
    assert_eq!(rt.state.pastes.len(), 1);
    assert_eq!(rt.state.pastes[0].text, long);
}

#[test]
fn ctrl_v_keeps_an_image_from_the_clipboard() {
    let (mut rt, clipboard) = runtime();
    let png = include_bytes!("../../nexus-nsh/fixtures/clipboard.png");
    let image = rune::ClipboardImage::from_png(png.to_vec()).expect("fixture PNG decodes");
    clipboard.set_content(ClipboardContent::new("also text").with_image(image));
    paste(&mut rt);
    assert_eq!(rt.state.draft.text, "[Image A] ");
    assert_eq!(rt.state.images.len(), 1);
}

#[test]
fn ctrl_v_reports_an_empty_clipboard() {
    let (mut rt, _clipboard) = runtime();
    paste(&mut rt);
    assert_eq!(rt.state.notice.as_deref(), Some("The clipboard is empty"));
}

#[test]
fn an_injected_paste_uses_the_composer_hook() {
    let (mut rt, _clipboard) = runtime();
    let long = "x".repeat(800);
    rt.paste_content(ClipboardContent::new(long));
    rt.frame(0.1);
    rt.frame(0.1);
    assert_eq!(rt.state.draft.text, "[Pasted ~200 tokens]");
    assert_eq!(rt.state.pastes.len(), 1);
}

#[test]
fn ctrl_v_is_a_composer_command() {
    let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
    let mut state = State::new(app.handle());
    let hit = nexus_rune::commands::binding_for(
        "composer",
        &ctrl_v(),
    );
    assert_eq!(hit.map(|c| c.id.as_str()), Some("composer.paste"));
    // A second, longer draft is not needed to match the chord.
    state.draft = TextEdit::new("");
    let _ = state;
}
