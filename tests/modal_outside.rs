use rune::{El, Env, Runtime, col};
use rune_kit::{Button, Dialog, Kit};

#[derive(Default)]
struct State {
    open: bool,
    underlay_presses: usize,
    canceled: usize,
}

fn view(s: &State, _: &mut rune::Cx<State>) -> El {
    let kit = Kit::neutral(true);
    let mut layer = Vec::new();
    let underlay = Button::new("Underlying action")
        .on_press(|s: &mut State| s.underlay_presses += 1)
        .build(&kit)
        .key("underlay");
    Dialog::new("modal-outside-test", "Confirm")
        .open(s.open)
        .close_button(false)
        .on_close(|s: &mut State| {
            s.open = false;
            s.canceled += 1;
        })
        .build(&kit, &mut layer);
    col().child(underlay).children(layer)
}

#[test]
fn outside_click_requests_cancel_and_is_consumed_by_the_modal() {
    let mut rt = Runtime::new(State { open: true, ..State::default() }, view, (800.0, 600.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt.click("underlay");
    rt.frame(0.1);

    assert!(!rt.state.open, "outside click should close the modal");
    assert_eq!(rt.state.canceled, 1, "outside click should use the existing close/cancel callback");
    assert_eq!(rt.state.underlay_presses, 0, "outside click must not activate the underlay");
}
