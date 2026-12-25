//! Page motion, driven by a finger in the headless runtime.

use super::*;
use rune::TouchPhase;
use serde_json::json;

type Rt = rune::Runtime<State>;

const DT: f64 = 1.0 / 60.0;

fn runtime(reduced: bool, page: Page) -> Rt {
    let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
    let mut state = State::new(app.handle());
    state.system_reduced_motion.set(reduced);
    let sessions: Vec<_> = (0..24).map(|i| json!({"id": format!("s{i}"), "project_id": "p", "title": format!("Session {i}"), "status": "idle", "model": "x/m", "agent": "build"})).collect();
    state.model.apply_snapshot(&json!({
        "watermark": {"generation": "g", "head": 1},
        "projects": [{"id": "p", "name": "nexus", "created": 1.0, "path": "/tmp/nexus"}],
        "sessions": sessions, "running": [], "approvals": [], "questions": []
    }));
    state.project = Some("p".into());
    state.phone_layout.set(true);
    state.phone.page = page;
    let mut rt = rune::Runtime::new(state, |s, cx| view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
    rt.set_system_reduced_motion(reduced);
    rt.check_live_only(false);
    frames(&mut rt, 30);
    rt
}

fn frames(rt: &mut Rt, n: usize) { for _ in 0..n { rt.frame(DT); } }

fn rect(rt: &Rt, key: &str) -> Option<[f32; 4]> { rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect) }

fn x(rt: &Rt) -> f32 { rect(rt, "phone-top").expect("top page")[0] }

fn touch(rt: &mut Rt, phase: TouchPhase, at: (f32, f32)) {
    let clock = rt.clock();
    rt.touch(1, phase, at.0, at.1, clock);
}

fn tap(rt: &mut Rt, at: (f32, f32)) {
    touch(rt, TouchPhase::Started, at);
    rt.frame(DT);
    touch(rt, TouchPhase::Ended, at);
    rt.frame(DT);
}

fn tap_key(rt: &mut Rt, key: &str) {
    let r = rect(rt, key).unwrap_or_else(|| panic!("no {key}"));
    tap(rt, (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0));
}

/// Press at the left edge and move right to `to`, one step a frame, without lifting.
fn edge_drag(rt: &mut Rt, to: f32, steps: usize) {
    touch(rt, TouchPhase::Started, (5.0, 400.0));
    for i in 1..=steps {
        rt.frame(DT);
        touch(rt, TouchPhase::Moved, (5.0 + (to - 5.0) * i as f32 / steps as f32, 400.0));
    }
    rt.frame(DT);
}

fn lift(rt: &mut Rt, at: f32) {
    touch(rt, TouchPhase::Ended, (at, 400.0));
    rt.frame(DT);
}

/// Hold still long enough that the release carries no speed.
fn rest(rt: &mut Rt, at: f32) {
    for _ in 0..12 { rt.frame(DT); touch(rt, TouchPhase::Moved, (at, 400.0)); }
}

fn settle(rt: &mut Rt) -> usize {
    for n in 0..120 {
        rt.frame(DT);
        if !rt.animating() && rt.state.phone.motion.moving.is_none() { return n; }
    }
    panic!("never settled: {:?} at {}", rt.state.phone.motion.moving, x(rt));
}

fn conversation(reduced: bool) -> Rt {
    let mut rt = runtime(reduced, Page::Sessions);
    tap_key(&mut rt, "s0");
    settle(&mut rt);
    assert_eq!(rt.state.phone.page, Page::Conversation);
    rt
}

#[test]
fn a_tap_pushes_and_back_pops_without_overshoot() {
    let mut rt = runtime(false, Page::Sessions);
    tap_key(&mut rt, "s0");
    assert!(rt.state.phone.motion.moving.is_some());
    let mut seen = Vec::new();
    for _ in 0..90 { rt.frame(DT); seen.push(x(&rt)); if rt.state.phone.motion.moving.is_none() { break; } }
    assert!(seen.iter().any(|x| (20.0..370.0).contains(x)), "no slide: {seen:?}");
    assert!(seen.windows(2).all(|w| w[1] <= w[0] + 0.01) && seen.iter().all(|x| *x >= -0.01), "not monotonic: {seen:?}");
    assert!(seen.len() < 32, "a push takes about 300 ms and takes taps again by half a second: {}", seen.len());
    settle(&mut rt);
    assert_eq!(x(&rt), 0.0);
    tap_key(&mut rt, "back");
    assert_eq!(rt.state.phone.page, Page::Conversation, "the page leaves before the state changes");
    assert!(rect(&rt, "phone-under").is_some());
    settle(&mut rt);
    assert_eq!(rt.state.phone.page, Page::Sessions);
    assert!(rect(&rt, "phone-under").is_none());
    assert_eq!(rt.next_wake(), None, "idle");
}

#[test]
fn a_drag_follows_the_finger_without_rebuilding_and_cancels_below_the_distance() {
    let mut rt = conversation(false);
    rt.state.draft.text = "half a thought".into();
    edge_drag(&mut rt, 105.0, 5);
    assert!((x(&rt) - 100.0).abs() < 1.0, "{}", x(&rt));
    let under = rect(&rt, "phone-under").expect("previous page")[0];
    assert!((under - (100.0 / 390.0 - 1.0) * 0.3 * 390.0).abs() < 1.0, "{under}");
    let commits = rt.stats.commits;
    for i in 1..=8 { touch(&mut rt, TouchPhase::Moved, (105.0 + 5.0 * i as f32, 400.0)); rt.frame(DT); assert!((x(&rt) - (100.0 + 5.0 * i as f32)).abs() < 1.0); }
    assert_eq!(rt.stats.commits, commits, "the drag rebuilt the view");
    rest(&mut rt, 145.0);
    lift(&mut rt, 145.0);
    settle(&mut rt);
    assert_eq!((rt.state.phone.page, x(&rt)), (Page::Conversation, 0.0));
    assert_eq!(rt.state.draft.text, "half a thought");
}

#[test]
fn a_drag_completes_by_distance() {
    let mut rt = conversation(false);
    edge_drag(&mut rt, 205.0, 10);
    rest(&mut rt, 205.0);
    lift(&mut rt, 205.0);
    settle(&mut rt);
    assert_eq!(rt.state.phone.page, Page::Sessions);
}

#[test]
fn a_fling_completes_from_a_short_way() {
    let mut rt = conversation(false);
    edge_drag(&mut rt, 105.0, 3);
    lift(&mut rt, 105.0);
    settle(&mut rt);
    assert_eq!(rt.state.phone.page, Page::Sessions);
}

#[test]
fn a_touch_takes_over_a_moving_page_and_taps_do_nothing() {
    let mut rt = runtime(false, Page::Sessions);
    tap_key(&mut rt, "s0");
    frames(&mut rt, 5);
    let at = x(&rt);
    assert!(at > 20.0, "{at}");
    // A tap on the moving page presses nothing and lets it carry on.
    tap(&mut rt, (370.0, 80.0));
    assert!(!rt.state.phone.files.open);
    settle(&mut rt);
    assert_eq!(rt.state.phone.page, Page::Conversation);
    tap_key(&mut rt, "back");
    frames(&mut rt, 5);
    let at = x(&rt);
    touch(&mut rt, TouchPhase::Started, (300.0, 400.0));
    frames(&mut rt, 10);
    assert!((x(&rt) - at).abs() < 40.0, "the touch holds the page: {at} then {}", x(&rt));
    let held = x(&rt);
    touch(&mut rt, TouchPhase::Moved, (260.0, 400.0));
    rt.frame(DT);
    assert!((x(&rt) - (held - 40.0).max(0.0)).abs() < 1.0, "{held} {}", x(&rt));
    for _ in 0..12 { rt.frame(DT); touch(&mut rt, TouchPhase::Moved, (40.0, 400.0)); }
    lift(&mut rt, 40.0);
    settle(&mut rt);
    assert_eq!(rt.state.phone.page, Page::Conversation, "taken back");
}

#[test]
fn a_new_navigation_finishes_the_old_one() {
    let mut rt = conversation(false);
    tap_key(&mut rt, "back");
    rt.update(|s, tx| phone::push(s, tx, |s, _| phone::open(s, "s1".into())));
    assert_eq!(rt.state.model.selected(), Some("s1"));
    settle(&mut rt);
    assert_eq!((rt.state.phone.page, x(&rt)), (Page::Conversation, 0.0));
}

#[test]
fn an_open_from_elsewhere_does_not_animate() {
    let mut rt = runtime(false, Page::Sessions);
    rt.update(|s, _| phone::open(s, "s0".into()));
    rt.frame(DT);
    assert!(rt.state.phone.motion.moving.is_none());
    assert_eq!(x(&rt), 0.0);
}

#[test]
fn reduced_motion_crossfades_and_the_edge_drag_still_works() {
    let mut rt = runtime(true, Page::Sessions);
    tap_key(&mut rt, "s0");
    for _ in 0..90 { assert_eq!(x(&rt), 0.0, "slid"); rt.frame(DT); }
    assert!(rt.state.phone.motion.moving.is_none());
    edge_drag(&mut rt, 205.0, 10);
    assert!((x(&rt) - 200.0).abs() < 1.0);
    rest(&mut rt, 205.0);
    lift(&mut rt, 205.0);
    assert_eq!(rt.state.phone.page, Page::Sessions);
    assert_eq!(x(&rt), 0.0);
}
