//! Rune input for a live browser page. The engine consumes coordinates in logical points.
use rune::{Drag, El, Ime, KeyEvent, Phase, PointerButton, PointerEvent, Tx, WheelEvent};
use crate::app::State;
use super::{keys, protocol::{HostMsg, PointerBtn}, viewer};

pub fn logical(x: f32, y: f32, _scale: f32) -> (f32, f32) { (x, y) }
fn button(b: PointerButton) -> PointerBtn {
    match b { PointerButton::Secondary => PointerBtn::Secondary, PointerButton::Middle => PointerBtn::Middle, _ => PointerBtn::Primary }
}
fn send_key(s: &mut State, id: &str, ev: &KeyEvent, down: bool) -> bool {
    let Some(tab_id) = s.live_browser.tab_id(id) else { return false };
    let Some((text, named)) = keys::key(ev) else { return false };
    viewer::input(s, id, HostMsg::Key { tab_id, down, text, named, mods: keys::modifiers(ev.mods) }, true);
    true
}

fn ime_message(tab_id: u64, event: &Ime) -> Option<HostMsg<'static>> {
    let (commit, preedit) = match event {
        Ime::Commit(text) => (Some(text.clone()), None),
        Ime::Preedit(text, ..) => (None, Some(text.clone())),
        Ime::Disabled => (None, Some(String::new())),
        _ => return None,
    };
    Some(HostMsg::Ime { tab_id, commit, preedit })
}

pub fn ime(s: &mut State, event: &Ime, _tx: &mut Tx) -> bool {
    let Some(id) = s.live_browser.focused.clone() else { return false };
    let Some(tab_id) = s.live_browser.tab_id(&id) else { return false };
    let Some(msg) = ime_message(tab_id, event) else { return false };
    viewer::input(s, &id, msg, true);
    true
}

pub fn attach(mut el: El, s: &State, id: &str) -> El {
    let focused = s.live_browser.focused.as_deref() == Some(id);
    el = el.focusable(true).cursor(s.live_browser.cursor(id)).pointer_buttons([PointerButton::Middle]);
    if focused { el = el.ime_cursor(); }
    let move_id = id.to_owned();
    let leave_id = id.to_owned();
    let drag_id = id.to_owned();
    let right_id = id.to_owned();
    let wheel_id = id.to_owned();
    let key_id = id.to_owned();
    let up_id = id.to_owned();
    let focus_id = id.to_owned();
    el.on_pointer_move_local(move |s: &mut State, p: PointerEvent, tx| {
        if let Some(tab_id) = s.live_browser.tab_id(&move_id) {
            let (x, y) = logical(p.x, p.y, tx.scale());
            viewer::input(s, &move_id, HostMsg::MouseMove { tab_id, x, y, mods: keys::modifiers(tx.mods()), leave: false }, true);
        }
        tx.live_only();
    }).on_hover_change(move |s: &mut State, inside, tx| {
        if !inside { if let Some(tab_id) = s.live_browser.tab_id(&leave_id) {
            viewer::input(s, &leave_id, HostMsg::MouseMove { tab_id, x: -1.0, y: -1.0, mods: keys::modifiers(tx.mods()), leave: true }, false);
        }}
        tx.live_only();
    }).on_drag(move |s: &mut State, d: &mut Drag, tx| {
        let Some(tab_id) = s.live_browser.tab_id(&drag_id) else { return };
        let (x, y) = logical(d.x, d.y, tx.scale());
        let mods = keys::modifiers(tx.mods());
        if d.phase == Phase::Down {
            s.live_browser.focused = Some(drag_id.clone());
            tx.focus("browser-pane-live", false);
            s.live_browser.send(&HostMsg::FocusTab { tab_id });
        }
        let msg = match d.phase {
            Phase::Down | Phase::Up => HostMsg::MouseButton { tab_id, x, y, button: button(tx.button()), up: d.phase == Phase::Up, clicks: d.clicks.clamp(1, 3), mods },
            Phase::Move => HostMsg::MouseMove { tab_id, x, y, mods, leave: false },
        };
        viewer::input(s, &drag_id, msg, d.phase == Phase::Down);
    }).on_secondary_press_local(move |s: &mut State, p: PointerEvent, tx| {
        let Some(tab_id) = s.live_browser.tab_id(&right_id) else { return };
        s.live_browser.focused = Some(right_id.clone());
        tx.focus("browser-pane-live", false);
        s.live_browser.send(&HostMsg::FocusTab { tab_id });
        let (x, y) = logical(p.x, p.y, tx.scale());
        for up in [false, true] { viewer::input(s, &right_id, HostMsg::MouseButton { tab_id, x, y, button: PointerBtn::Secondary, up, clicks: 1, mods: keys::modifiers(tx.mods()) }, !up); }
    }).on_wheel(move |s: &mut State, w: WheelEvent, tx| {
        let Some(tab_id) = s.live_browser.tab_id(&wheel_id) else { return false };
        let (x, y) = logical(w.x, w.y, tx.scale());
        viewer::input(s, &wheel_id, HostMsg::Wheel { tab_id, x, y, dx: w.dx, dy: w.dy, mods: keys::modifiers(w.mods) }, true);
        tx.live_only();
        true
    }).on_key(move |s: &mut State, ev: &KeyEvent, tx| {
        let handled = send_key(s, &key_id, ev, true);
        if handled { tx.live_only(); }
        handled
    }).on_key_up(move |s: &mut State, ev: &KeyEvent, tx| {
        let handled = send_key(s, &up_id, ev, false);
        if handled { tx.live_only(); }
        handled
    }).on_focus_change(move |s: &mut State, focused, _| {
        if !focused && s.live_browser.focused.as_deref() == Some(&focus_id) { s.live_browser.focused = None; }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn surface_coordinates_are_points_at_any_backing_scale() {
        assert_eq!(logical(23.5, 42.0, 1.0), logical(23.5, 42.0, 2.0));
    }
    #[test]
    fn synthetic_composition_preedit_commit_and_cancel_use_engine_messages() {
        let preedit = ime_message(7, &Ime::Preedit("に".into(), None, vec![])).unwrap();
        let commit = ime_message(7, &Ime::Commit("日".into())).unwrap();
        let cancel = ime_message(7, &Ime::Disabled).unwrap();
        assert_eq!(serde_json::to_value(preedit).unwrap(), serde_json::json!({"type":"ime","tab_id":7,"commit":null,"preedit":"に"}));
        assert_eq!(serde_json::to_value(commit).unwrap(), serde_json::json!({"type":"ime","tab_id":7,"commit":"日","preedit":null}));
        assert_eq!(serde_json::to_value(cancel).unwrap(), serde_json::json!({"type":"ime","tab_id":7,"commit":null,"preedit":""}));
    }
}
