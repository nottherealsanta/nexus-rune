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

/// The list's offset, read from where its first row is drawn.
fn top_of(rt: &Rt, key: &str) -> f32 { rect(rt, key).unwrap_or_else(|| panic!("no {key}"))[1] }

fn scroll(rt: &mut Rt, key: &str, to: f32) {
    let key = key.to_owned();
    rt.update(move |_, tx| tx.scroll_to_instant(key, 0.0, to));
    frames(rt, 5);
}

#[test]
fn sessions_keeps_its_offset_and_never_jumps() {
    let mut rt = runtime(false, Page::Sessions);
    scroll(&mut rt, "list", 300.0);
    let was = top_of(&rt, "s12");
    tap_key(&mut rt, "s14");
    settle(&mut rt);
    assert_eq!(rt.state.phone.page, Page::Conversation);
    tap_key(&mut rt, "back");
    // Already in place under the leaving page, then exactly where it was left.
    frames(&mut rt, 2);
    let under = top_of(&rt, "s12");
    assert!((under - was).abs() < 0.5, "under the page: {under} {was}");
    settle(&mut rt);
    assert!((top_of(&rt, "s12") - was).abs() < 0.5, "{} {was}", top_of(&rt, "s12"));
    // Another tab and back.
    tap_key(&mut rt, "Settings");
    frames(&mut rt, 5);
    tap_key(&mut rt, "Sessions");
    frames(&mut rt, 5);
    assert!((top_of(&rt, "s12") - was).abs() < 0.5);
    // The active tab goes to the top, smoothly.
    tap_key(&mut rt, "Sessions");
    frames(&mut rt, 3);
    let mid = top_of(&rt, "s12");
    assert!(mid > was + 1.0 && mid < was + 299.0, "not a glide: {was} {mid}");
    frames(&mut rt, 120);
    assert!((top_of(&rt, "s12") - was - 300.0).abs() < 0.5);
    scroll(&mut rt, "list", 200.0);
    tap(&mut rt, (100.0, 20.0));
    frames(&mut rt, 120);
    assert!((top_of(&rt, "s12") - was - 300.0).abs() < 0.5, "the title bar");
    assert!(!rt.animating());
}

#[test]
fn the_large_title_collapses_with_the_scroll_without_rebuilding() {
    let mut rt = runtime(false, Page::Sessions);
    scroll(&mut rt, "list", 6.0);
    let commits = rt.stats.commits;
    let mut last = rt.state.phone.titles[0].large.get();
    for y in [12.0, 20.0, 28.0, 36.0] {
        scroll(&mut rt, "list", y);
        let large = rt.state.phone.titles[0].large.get();
        assert!(large < last, "{y}: {large} {last}");
        last = large;
    }
    assert_eq!(rt.state.phone.titles[0].compact.get(), 1.0);
    // A scroll request commits once; the watcher adds none.
    assert!(rt.stats.commits - commits <= 4, "{}", rt.stats.commits - commits);
}

#[test]
fn a_conversation_keeps_its_place_across_files() {
    let mut rt = conversation(false);
    rt.update(|s, _| {
        let messages: Vec<_> = (0..30).map(|i| json!({"id": format!("m{i}"), "seq": i + 1, "role": if i % 2 == 0 { "user" } else { "assistant" },
            "created": i as f64, "parts": [{"type": "text", "text": format!("message number {i}")}]})).collect();
        s.model.apply_history("s0", &json!({"messages": messages, "turns": []}));
    });
    frames(&mut rt, 60);
    // A finger scrolls up from the end.
    touch(&mut rt, TouchPhase::Started, (200.0, 300.0));
    for i in 1..=10 { rt.frame(DT); touch(&mut rt, TouchPhase::Moved, (200.0, 300.0 + 20.0 * i as f32)); }
    frames(&mut rt, 20);
    touch(&mut rt, TouchPhase::Ended, (200.0, 500.0));
    frames(&mut rt, 600);
    let line = |rt: &Rt| rt.elements().into_iter().find(|e| e.text.as_deref() == Some("message number 24")).expect("row").rect[1];
    let was = line(&rt);
    tap_key(&mut rt, "files");
    settle(&mut rt);
    tap_key(&mut rt, "back");
    settle(&mut rt);
    frames(&mut rt, 10);
    assert!((line(&rt) - was).abs() < 1.0, "{} {was}", line(&rt));
}

#[test]
fn a_press_shows_on_touch_down_and_lets_go_when_the_finger_scrolls() {
    let mut rt = runtime(false, Page::Sessions);
    let fill = |rt: &Rt| {
        let i = rt.elements().iter().position(|e| e.key.as_deref() == Some("open")).expect("row");
        format!("{:?}", rt.core().effective_surface_fill(i))
    };
    let r = rect(&rt, "open").unwrap();
    let at = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
    let resting = fill(&rt);
    touch(&mut rt, TouchPhase::Started, at);
    // Inside a scroll viewport Rune waits 120 ms before showing it, as UIKit does, so a swipe never flashes.
    frames(&mut rt, 14);
    assert_ne!(fill(&rt), resting, "no pressed state");
    for i in 1..=6 { touch(&mut rt, TouchPhase::Moved, (at.0, at.1 - 12.0 * i as f32)); rt.frame(DT); }
    assert_eq!(fill(&rt), resting, "still pressed while scrolling");
    touch(&mut rt, TouchPhase::Ended, (at.0, at.1 - 72.0));
    rt.frame(DT);
    // A touch that lands on a list still gliding stops it and presses nothing.
    scroll(&mut rt, "list", 0.0);
    touch(&mut rt, TouchPhase::Started, (200.0, 600.0));
    for i in 1..=5 { rt.frame(DT); touch(&mut rt, TouchPhase::Moved, (200.0, 600.0 - 40.0 * i as f32)); }
    touch(&mut rt, TouchPhase::Ended, (200.0, 400.0));
    frames(&mut rt, 2);
    let resting = fill(&rt);
    touch(&mut rt, TouchPhase::Started, at);
    rt.frame(DT);
    assert_eq!(fill(&rt), resting, "a catch of a gliding list flashed");
    assert_eq!(rt.state.phone.page, Page::Sessions);
}
