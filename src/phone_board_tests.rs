//! The phone ticket page in the headless runtime: Back and the left-edge swipe, and the answer area
//! moving with the keyboard.

use super::*;
use crate::app::State;
use crate::phone::{self, Page, Route};
use rune::TouchPhase;
use serde_json::json;

type Rt = rune::Runtime<State>;

const DT: f64 = 1.0 / 60.0;

fn state() -> State {
    let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
    let mut s = State::new(app.handle());
    s.phone_layout.set(true);
    s.phone.page = Page::Board;
    s.project = Some("p".into());
    s.model.projects.insert("p".into(), crate::model::Project { id: "p".into(), name: "nexus".into(), path: "/tmp/nexus".into(), status: "current".into(), created: 1.0, ..Default::default() });
    s.model.bump();
    s.board.panel.open = true;
    s.board.panel.id = Some("NEX-1".into());
    s.board.panel.detail = Some(json!({
        "id": "NEX-1", "title": "Review the phone board", "project_id": "p", "project_name": "nexus", "status": "in_progress",
        "needs_you": {"kind": "review", "question": "Ready for your review?", "options": [], "images": [], "asked": 1.0},
        "now": "Next step", "checks": {"done": 0, "total": 1},
        "session": {"id": "s1", "title": "Session", "busy": false, "archived": false},
        "worktree": null, "branch": null, "plan": null, "agent": null, "model": null, "effort": null, "run_in": "checkout",
        "created": 1.0, "updated": 2.0, "done_at": null, "revision": "r", "error": null,
        "goal": "Goal", "done_when": [], "decisions": [], "log": [], "sessions": [], "path": "", "other": ""
    }));
    s.board.panel.drafts.insert("NEX-1".into(), rune::TextEdit::new(""));
    s.board.panel.comments.insert("NEX-1".into(), rune::TextEdit::new(""));
    s
}

fn frames(rt: &mut Rt, n: usize) { for _ in 0..n { rt.frame(DT); } }

fn settle(rt: &mut Rt) {
    for _ in 0..120 {
        rt.frame(DT);
        if !rt.animating() && rt.state.phone.motion.moving.is_none() { return; }
    }
    panic!("never settled: {:?}", rt.state.phone.motion.moving);
}

fn key_rect(rt: &Rt, key: &str) -> [f32; 4] {
    rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("{key} missing")).rect
}

#[test]
fn back_button_and_left_edge_swipe_leave_the_ticket_for_the_board() {
    let mut rt = rune::Runtime::new(state(), |s, cx| crate::phone_ui::view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
    frames(&mut rt, 20);
    assert!(matches!(phone::route(&rt.state), Route::Ticket(_)), "the ticket page is open");
    let r = key_rect(&rt, "back");
    let p = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
    rt.touch(1, TouchPhase::Started, p.0, p.1, rt.clock());
    rt.frame(DT);
    rt.touch(1, TouchPhase::Ended, p.0, p.1, rt.clock());
    settle(&mut rt);
    assert_eq!(phone::route(&rt.state), Route::Root(Page::Board));
    assert!(!rt.state.board.panel.open);

    rt.update(|s, _| { s.board.panel.open = true; s.board.panel.id = Some("NEX-1".into()); s.board.panel.detail = Some(json!({
        "id": "NEX-1", "title": "Review the phone board", "project_id": "p", "project_name": "nexus", "status": "in_progress",
        "needs_you": null, "now": "Next step", "checks": {"done": 0, "total": 1},
        "session": {"id": "s1", "title": "Session", "busy": false, "archived": false},
        "worktree": null, "branch": null, "plan": null, "agent": null, "model": null, "effort": null, "run_in": "checkout",
        "created": 1.0, "updated": 2.0, "done_at": null, "revision": "r", "error": null,
        "goal": "Goal", "done_when": [], "decisions": [], "log": [], "sessions": [], "path": "", "other": ""
    })); s.model.bump(); });
    frames(&mut rt, 10);
    assert!(matches!(phone::route(&rt.state), Route::Ticket(_)));
    let clock = rt.clock();
    rt.touch(1, TouchPhase::Started, 5.0, 400.0, clock);
    for i in 1..=20 {
        rt.frame(DT);
        rt.touch(1, TouchPhase::Moved, 5.0 + 300.0 * i as f32 / 20.0, 400.0, clock + i as f64 * DT);
    }
    rt.frame(DT);
    rt.touch(1, TouchPhase::Ended, 305.0, 400.0, clock + 21.0 * DT);
    settle(&mut rt);
    assert_eq!(phone::route(&rt.state), Route::Root(Page::Board), "the edge swipe goes back to the list");
    assert!(!rt.state.board.panel.open);
}

#[test]
fn done_tickets_older_than_a_day_are_under_archived() {
    let mut s = state();
    s.board.panel.open = false;
    let now = crate::fmt::now();
    let ticket = |id: &str, age: f64| json!({
        "id": id, "title": id, "project_id": "p", "project_name": "nexus", "status": "done", "needs_you": null,
        "checks": {"done": 0, "total": 0}, "session": null, "updated": now, "done_at": now - age, "error": null
    });
    s.board.list = Some(vec![ticket("NEX-8", 3600.0), ticket("NEX-9", 200_000.0)]);
    let mut rt = rune::Runtime::new(s, |s, cx| crate::phone_ui::view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
    frames(&mut rt, 20);
    let drawn = |rt: &Rt, words: &str| rt.elements().iter().any(|e| e.text.as_deref() == Some(words));
    assert!(drawn(&rt, "NEX-8") && !drawn(&rt, "NEX-9"), "only the last day is under Done");
    let r = key_rect(&rt, "b-archived");
    let p = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
    rt.touch(1, TouchPhase::Started, p.0, p.1, rt.clock());
    rt.frame(DT);
    rt.touch(1, TouchPhase::Ended, p.0, p.1, rt.clock());
    settle(&mut rt);
    assert!(drawn(&rt, "NEX-9"), "a tap opens the archive");
}

#[test]
fn the_answer_area_moves_with_the_keyboard() {
    let mut rt = rune::Runtime::new(state(), |s, cx| crate::phone_ui::view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
    frames(&mut rt, 20);
    let first = key_rect(&rt, "board-answer");
    assert!(first[1] + first[3] > 700.0, "the answer area sits at the bottom: {first:?}");
    rt.set_keyboard_inset(300.0);
    frames(&mut rt, 60);
    let moved = key_rect(&rt, "board-answer");
    assert!(moved[1] + moved[3] <= 844.0 - 300.0 + 0.5, "the answer area stays above the keyboard: {moved:?}");
    assert!(moved[1] < first[1] - 100.0, "the answer area moved up: {first:?} -> {moved:?}");
}


#[test]
fn open_session_goes_to_the_conversation_and_back_returns_to_the_ticket() {
    let mut s = state();
    s.board.panel.detail.as_mut().unwrap()["needs_you"] = json!({
        "kind": "session", "question": "Waiting for you", "options": [], "images": [], "asked": 1.0
    });
    s.model.apply_snapshot(&json!({
        "watermark": {"generation": "g", "head": 1},
        "projects": [{"id": "p", "name": "nexus", "path": "/tmp/nexus", "created": 1.0}],
        "sessions": [{"id": "s1", "project_id": "p", "title": "Session", "status": "busy", "model": "x/m0", "agent": "build"}],
        "running": ["s1"], "approvals": [], "questions": []
    }));
    let mut rt = rune::Runtime::new(s, |s, cx| crate::phone_ui::view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
    frames(&mut rt, 20);
    assert!(matches!(phone::route(&rt.state), Route::Ticket(_)));
    let r = key_rect(&rt, "board-panel-open-session");
    let p = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
    rt.touch(1, TouchPhase::Started, p.0, p.1, rt.clock());
    rt.frame(DT);
    rt.touch(1, TouchPhase::Ended, p.0, p.1, rt.clock());
    settle(&mut rt);
    assert_eq!(phone::route(&rt.state), Route::Conversation(Some("s1".into())), "Open session shows the conversation");
    let r = key_rect(&rt, "back");
    let p = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
    rt.touch(1, TouchPhase::Started, p.0, p.1, rt.clock());
    rt.frame(DT);
    rt.touch(1, TouchPhase::Ended, p.0, p.1, rt.clock());
    settle(&mut rt);
    assert!(matches!(phone::route(&rt.state), Route::Ticket(_)), "Back returns to the ticket: {:?}", phone::route(&rt.state));
    assert!(rt.state.board.panel.open, "the ticket page stays open under the conversation");
}
