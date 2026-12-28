//! Sheets under a finger and the conversation under the keyboard (docs/phone-design.md §6). The XL-text pass is
//! `NEXUS_RUNE_TEXT_SCALE=1.3 cargo test phone_sheet`.

use super::*;
use rune::TouchPhase;
use serde_json::json;

type Rt = rune::Runtime<State>;
const DT: f64 = 1.0 / 60.0;
const WIDTHS: [f32; 2] = [390.0, 320.0];

fn runtime(w: f32, reduced: bool, messages: usize) -> Rt {
    let app = rune::App::new(rune::AppSpec::new("Test", (w, 844.0), || unreachable!(), |_, _| rune::el()));
    let mut state = State::new(app.handle());
    state.system_reduced_motion.set(reduced);
    state.model.apply_snapshot(&json!({
        "watermark": {"generation": "g", "head": 1},
        "projects": [{"id": "p", "name": "nexus", "created": 1.0, "path": "/tmp/nexus"}],
        "sessions": [{"id": "s", "project_id": "p", "title": "Session", "status": "idle", "model": "x/m0", "agent": "build"}],
        "running": [], "approvals": [], "questions": []
    }));
    for i in 0..14 {
        let id = format!("x/m{i}");
        state.catalog_order.push(id.clone());
        state.catalog.insert(id, crate::app::CatalogModel { name: format!("Model {i}"), provider: "x".into(), context: 0, efforts: Vec::new(), zmx: false, input_cost: None, output_cost: None, cache_read_cost: None, tiers: Vec::new() });
    }
    state.project = Some("p".into());
    state.phone_layout.set(true);
    state.phone.page = Page::Conversation;
    state.model.select(Some("s".into()));
    let messages: Vec<_> = (0..messages).map(|i| json!({"id": format!("m{i}"), "seq": i + 1, "role": if i % 2 == 0 { "user" } else { "assistant" },
        "created": i as f64, "parts": [{"type": "text", "text": format!("message number {i}")}]})).collect();
    state.model.apply_history("s", &json!({"messages": messages, "turns": []}));
    state.draft = rune::TextEdit::new("half a thought");
    let mut rt = rune::Runtime::new(state, |s, cx| view(s, cx, false), (w, 844.0), rune::Env::new(false, 1.0));
    rt.set_system_reduced_motion(reduced);
    rt.check_live_only(false);
    frames(&mut rt, 60);
    rt
}

fn frames(rt: &mut Rt, n: usize) { for _ in 0..n { rt.frame(DT); } }

fn info(rt: &Rt, key: &str) -> Option<rune::ElementInfo> { rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)) }
fn rect(rt: &Rt, key: &str) -> [f32; 4] { info(rt, key).unwrap_or_else(|| panic!("{key} missing")).rect }

/// The named control holding the focus: the composer, or the sheet's filter.
fn focused(rt: &Rt) -> Option<&'static str> {
    let path = rt.elements().into_iter().find(|e| e.focused)?.path;
    ["picker-input", "composer"].into_iter().find(|k| path.contains(&format!("/{k}")))
}

fn models(rt: &mut Rt) {
    rt.update(|s, tx| crate::pickers::open(s, crate::pickers::Kind::Model, tx));
    frames(rt, 60);
}

fn menu(rt: &mut Rt) {
    rt.update(|s, tx| { crate::row_menu::open_session(s, "s".into(), (0.0, 0.0)); tx.animated(); });
    frames(rt, 60);
}

fn touch(rt: &mut Rt, phase: TouchPhase, at: (f32, f32)) {
    let clock = rt.clock();
    rt.touch(1, phase, at.0, at.1, clock);
}

/// Down at `from` and moved by `dy` over `n` frames; the finger stays down.
fn pull(rt: &mut Rt, from: (f32, f32), dy: f32, n: usize) {
    touch(rt, TouchPhase::Started, from);
    frames(rt, 1);
    for i in 1..=n {
        touch(rt, TouchPhase::Moved, (from.0, from.1 + dy * i as f32 / n as f32));
        frames(rt, 1);
    }
}

fn lift(rt: &mut Rt, at: (f32, f32)) {
    touch(rt, TouchPhase::Ended, at);
    frames(rt, 60);
}

/// A point on the sheet's handle, and one in the middle of its list.
fn head(rt: &Rt, card: &str) -> (f32, f32) { let r = rect(rt, card); (r[0] + r[2] / 2.0, r[1] + 8.0) }
fn row_point(rt: &Rt) -> (f32, f32) { let r = rect(rt, "items"); (r[0] + r[2] / 2.0, r[1] + 80.0) }

fn model(rt: &Rt) -> String { rt.state.model.sessions["s"].model.clone() }

#[test]
fn a_sheet_rises_and_follows_the_finger_with_its_scrim() {
    for w in WIDTHS {
        let mut rt = runtime(w, false, 30);
        rt.update(|s, tx| crate::pickers::open(s, crate::pickers::Kind::Model, tx));
        frames(&mut rt, 2);
        let early = rect(&rt, "picker")[1];
        frames(&mut rt, 60);
        let rest = rect(&rt, "picker");
        assert!(early > rest[1] + 40.0, "did not rise: {early} to {}", rest[1]);
        assert!((rest[1] + rest[3] - 844.0).abs() < 0.5, "{rest:?}");
        let at = head(&rt, "picker");
        pull(&mut rt, at, 90.0, 20);
        assert!((rect(&rt, "picker")[1] - rest[1] - 90.0).abs() < 1.0, "not 1:1: {}", rect(&rt, "picker")[1] - rest[1]);
        let dim = info(&rt, "sheet-scrim").unwrap().opacity;
        assert!((dim - 0.75).abs() < 0.02, "scrim {dim}");
    }
}

#[test]
fn a_short_slow_drag_springs_back_and_keeps_focus_and_draft() {
    for w in WIDTHS {
        let mut rt = runtime(w, false, 30);
        models(&mut rt);
        let rest = rect(&rt, "picker")[1];
        let focus = focused(&rt);
        let at = head(&rt, "picker");
        pull(&mut rt, at, 80.0, 30);
        frames(&mut rt, 12);
        lift(&mut rt, (at.0, at.1 + 80.0));
        assert!(rt.state.picker.is_some());
        assert!((rect(&rt, "picker")[1] - rest).abs() < 0.5);
        assert_eq!(focused(&rt), focus);
        assert_eq!(rt.state.draft.text, "half a thought");
    }
}

#[test]
fn past_100_points_or_a_flick_closes_without_picking() {
    for w in WIDTHS {
        for (dy, n) in [(130.0, 40), (60.0, 4)] {
            let mut rt = runtime(w, false, 30);
            models(&mut rt);
            let at = row_point(&rt);
            pull(&mut rt, at, dy, n);
            if n > 10 { frames(&mut rt, 12); }
            lift(&mut rt, (at.0, at.1 + dy));
            assert!(rt.state.picker.is_none(), "{dy} over {n} frames did not close");
            assert!(info(&rt, "picker").is_none());
            assert_eq!(model(&rt), "x/m0", "the drag picked a row");
            assert_eq!(rt.state.draft.text, "half a thought");
            assert_eq!(focused(&rt), Some("composer"));
        }
    }
}

#[test]
fn a_scrolled_list_takes_the_drag_and_the_handle_still_moves_the_sheet() {
    for w in WIDTHS {
        let mut rt = runtime(w, false, 30);
        models(&mut rt);
        let rest = rect(&rt, "picker")[1];
        let at = row_point(&rt);
        let top = |rt: &Rt| rect(rt, "item-x/m0")[1];
        let first = top(&rt);
        // Upward from the top scrolls the list and leaves the sheet.
        pull(&mut rt, at, -150.0, 30);
        frames(&mut rt, 12);
        lift(&mut rt, (at.0, at.1 - 150.0));
        let scrolled = first - top(&rt);
        assert!(scrolled > 60.0, "list moved {scrolled}");
        assert!((rect(&rt, "picker")[1] - rest).abs() < 0.5);
        // Downward now scrolls back first.
        pull(&mut rt, at, 60.0, 30);
        assert!((rect(&rt, "picker")[1] - rest).abs() < 0.5, "the sheet moved while its list was scrolled");
        assert!(first - top(&rt) < scrolled, "the list did not scroll back");
        frames(&mut rt, 12);
        lift(&mut rt, (at.0, at.1 + 60.0));
        let handle = head(&rt, "picker");
        pull(&mut rt, handle, 130.0, 30);
        lift(&mut rt, (handle.0, handle.1 + 130.0));
        assert!(rt.state.picker.is_none(), "the handle did not close a scrolled sheet");
        assert_eq!(model(&rt), "x/m0");
    }
}

#[test]
fn reduced_motion_fades_and_the_drag_still_tracks() {
    let mut rt = runtime(390.0, true, 30);
    rt.update(|s, tx| crate::pickers::open(s, crate::pickers::Kind::Model, tx));
    frames(&mut rt, 2);
    let early = (rect(&rt, "picker")[1], info(&rt, "picker-scrim").unwrap().opacity);
    frames(&mut rt, 60);
    let rest = rect(&rt, "picker")[1];
    assert!((early.0 - rest).abs() < 0.5 && early.1 < 1.0, "{early:?} {rest}");
    let at = head(&rt, "picker");
    pull(&mut rt, at, 70.0, 20);
    assert!((rect(&rt, "picker")[1] - rest - 70.0).abs() < 1.0);
    frames(&mut rt, 12);
    lift(&mut rt, (at.0, at.1 + 70.0));
    assert!((rect(&rt, "picker")[1] - rest).abs() < 0.5);
}

#[test]
fn the_session_menu_drags_closed_and_a_tap_on_the_scrim_still_closes_it() {
    for w in WIDTHS {
        let mut rt = runtime(w, false, 30);
        menu(&mut rt);
        let r = rect(&rt, "row-menu");
        assert!((r[1] + r[3] - 844.0).abs() < 0.5, "{r:?}");
        let at = (w / 2.0, r[1] + 70.0);
        pull(&mut rt, at, 130.0, 30);
        lift(&mut rt, (at.0, at.1 + 130.0));
        assert!(rt.state.row_menu.is_none());
        assert!(info(&rt, "row-menu").is_none());
        menu(&mut rt);
        assert!((rect(&rt, "row-menu")[1] - r[1]).abs() < 0.5, "reopened where the finger left it");
        touch(&mut rt, TouchPhase::Started, (20.0, 100.0));
        frames(&mut rt, 2);
        lift(&mut rt, (20.0, 100.0));
        assert!(rt.state.row_menu.is_none());
    }
}

#[test]
fn a_request_sheet_has_no_scrim_and_does_not_drag_away() {
    let mut rt = runtime(390.0, false, 30);
    rt.update(|s, tx| {
        s.model.approvals.insert("a".into(), crate::model::Approval { id: "a".into(), session_id: "s".into(), tool: "bash".into(), call_id: "c".into(), title: None, reason: None, args: json!({"command": "ls"}), grantable: true });
        s.model.bump();
        tx.animated();
    });
    frames(&mut rt, 2);
    let early = rect(&rt, "approval-a")[1];
    frames(&mut rt, 60);
    let rest = rect(&rt, "approval-a");
    assert!(early > rest[1] + 20.0);
    assert!(info(&rt, "sheet-scrim").is_none());
    let at = (195.0, rest[1] + 20.0);
    pull(&mut rt, at, 200.0, 10);
    assert!((rect(&rt, "approval-a")[1] - rest[1]).abs() < 0.5);
    lift(&mut rt, (at.0, at.1 + 200.0));
    assert!(rt.state.model.approvals.contains_key("a"));
}

/// Where the message row `key` and the composer are drawn.
fn places(rt: &Rt, key: &str) -> (f32, f32) { (rect(rt, key)[1], rect(rt, "composer-card")[1]) }

fn last_message(rt: &Rt) -> String {
    rt.elements().into_iter().filter(|e| e.visible[3] > 0.0 && e.text.as_deref().is_some_and(|t| t.starts_with("message number")))
        .max_by(|a, b| a.rect[1].total_cmp(&b.rect[1])).and_then(|e| e.text).expect("a message on screen")
}

fn text_y(rt: &Rt, words: &str) -> f32 { rt.elements().into_iter().find(|e| e.text.as_deref() == Some(words)).unwrap_or_else(|| panic!("{words} gone")).rect[1] }

#[test]
fn the_keyboard_carries_a_reader_at_the_end_and_leaves_one_above_in_place() {
    for w in WIDTHS {
        let mut rt = runtime(w, false, 30);
        let words = last_message(&rt);
        let (y, composer) = (text_y(&rt, &words), places(&rt, "timeline").1);
        rt.set_keyboard_inset(300.0);
        frames(&mut rt, 60);
        let moved = composer - rect(&rt, "composer-card")[1];
        assert!(moved > 200.0);
        assert!((y - text_y(&rt, &words) - moved).abs() < 1.0, "end not kept: {} vs {moved}", y - text_y(&rt, &words));
        rt.set_keyboard_inset(0.0);
        frames(&mut rt, 60);
        assert!((text_y(&rt, &words) - y).abs() < 1.0);
        assert!((rect(&rt, "composer-card")[1] - composer).abs() < 0.5, "bottom inset not restored");

        rt.update(|_, tx| { tx.release_stick_bottom("timeline"); tx.scroll_to_instant("timeline", 0.0, 100.0); });
        frames(&mut rt, 30);
        let words = last_message(&rt);
        let bar = rect(&rt, "header");
        let words = rt.elements().into_iter().find(|e| e.text.as_deref().is_some_and(|t| t.starts_with("message number")) && e.rect[1] > bar[1] + bar[3] + 40.0)
            .and_then(|e| e.text).unwrap_or(words);
        let y = text_y(&rt, &words);
        for inset in [300.0, 0.0] {
            rt.set_keyboard_inset(inset);
            frames(&mut rt, 60);
            assert!((text_y(&rt, &words) - y).abs() < 1.0, "the passage moved at {inset}: {y} {}", text_y(&rt, &words));
        }
    }
}

#[test]
fn a_short_conversation_stays_under_the_bar_through_the_keyboard() {
    let mut rt = runtime(390.0, false, 1);
    rt.update(|s, _| { s.model.sessions.get_mut("s").unwrap().status = "busy".into(); s.model.bump(); });
    frames(&mut rt, 60);
    let bar = rect(&rt, "header");
    let rest = text_y(&rt, "message number 0");
    assert!(rest > bar[1] + bar[3] && rest < bar[1] + bar[3] + 60.0, "not at the top: {rest}");
    for inset in [300.0, 0.0] {
        rt.set_keyboard_inset(inset);
        frames(&mut rt, 60);
        assert!((text_y(&rt, "message number 0") - rest).abs() < 1.0, "{inset}: {} was {rest}", text_y(&rt, "message number 0"));
    }
}

#[test]
fn pulling_the_conversation_over_the_composer_puts_the_keyboard_away() {
    let mut rt = runtime(390.0, false, 30);
    rt.update(|_, tx| tx.focus("composer", false));
    frames(&mut rt, 2);
    let top = rect(&rt, "composer-card")[1];
    let drag = |rt: &mut Rt, from: f32, y: f32| rt.update(|s, tx| { crate::phone_sheet::keyboard_drag(s, from, y, tx); });
    drag(&mut rt, top - 100.0, top - 10.0);
    drag(&mut rt, top + 10.0, top + 80.0);
    frames(&mut rt, 2);
    assert_eq!(focused(&rt), Some("composer"));
    drag(&mut rt, top - 100.0, top + 5.0);
    frames(&mut rt, 2);
    assert_eq!(focused(&rt), None);
    assert_eq!(rt.state.draft.text, "half a thought");
}

#[test]
fn a_reader_brought_to_the_end_by_the_keyboard_closing_follows_it_again() {
    let mut rt = runtime(390.0, false, 30);
    rt.set_keyboard_inset(300.0);
    frames(&mut rt, 30);
    let at = (195.0, 200.0);
    pull(&mut rt, at, 150.0, 20);
    frames(&mut rt, 12);
    lift(&mut rt, (at.0, at.1 + 150.0));
    rt.set_keyboard_inset(0.0);
    frames(&mut rt, 60);
    let gap = |rt: &Rt| rect(rt, "composer-card")[1] - text_y(rt, "message number 29");
    let end = gap(&rt);
    rt.set_keyboard_inset(300.0);
    frames(&mut rt, 60);
    assert!((gap(&rt) - end).abs() < 1.0, "{} was {end}", gap(&rt));
}

#[test]
fn a_sheet_holds_the_update_line_until_it_closes() {
    let mut rt = runtime(390.0, false, 4);
    let shown = |rt: &Rt| rt.elements().iter().any(|e| e.key.as_deref() == Some("banner-reload"));
    rt.update(|s, tx| crate::pickers::open(s, crate::pickers::Kind::Model, tx));
    frames(&mut rt, 60);
    let sheet = rect(&rt, "picker");
    rt.update(|s, _| s.alerts.update_ready = true);
    frames(&mut rt, 60);
    assert!(!shown(&rt), "the sheet stays on the edge, with nothing under it");
    assert_eq!(rect(&rt, "picker"), sheet);
    rt.update(|s, tx| crate::pickers::dismiss(s, tx));
    frames(&mut rt, 60);
    assert!(shown(&rt));
}

#[test]
fn an_update_line_stays_above_the_keyboard_and_under_the_composer() {
    let mut rt = runtime(390.0, false, 30);
    rt.update(|s, _| s.alerts.update_ready = true);
    for keyboard in [0.0, 300.0, 0.0] {
        rt.set_keyboard_inset(keyboard);
        frames(&mut rt, 60);
        let (composer, line) = (rect(&rt, "composer-card"), rect(&rt, "banner"));
        assert!(line[1] >= composer[1] + composer[3] - 0.5, "{keyboard}: {composer:?} {line:?}");
        assert!(line[1] + line[3] <= 844.0 - keyboard + 0.5, "{keyboard}: {line:?}");
    }
}

#[test]
fn a_request_that_arrives_from_core_rises() {
    let mut rt = runtime(390.0, false, 30);
    rt.update(|s, tx| crate::app::on_sync(s, crate::net::SyncMsg::Event(json!({"id": 2, "cursor": "g:2", "type": "permission.asked", "session_id": "s",
        "data": {"id": "a", "session_id": "s", "tool": "bash", "args": {"command": "ls"}, "grantable": true}})), tx));
    frames(&mut rt, 2);
    let early = rect(&rt, "approval-a")[1];
    frames(&mut rt, 60);
    assert!(early > rect(&rt, "approval-a")[1] + 20.0);
}
