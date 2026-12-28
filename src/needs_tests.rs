use super::*;
use crate::phone_ui::phone_checks::fake_core;
use serde_json::json;

type Rt = rune::Runtime<State>;

fn need(state: &str, since: f64, by: &str) -> Value {
    json!({"state": state, "since": since, "reason": format!("{state} reason"), "session_id": by})
}

fn session(id: &str, project: &str, attention: Value) -> Value {
    json!({"id": id, "project_id": project, "title": format!("Title {id}"), "status": "idle", "model": "x/m", "agent": "build",
        "updated": 10.0, "revision": 1, "attention": attention})
}

/// Two projects; a wait asked by a sub agent in the second one.
fn sessions(tag: &str) -> Vec<Value> {
    let id = |n: &str| format!("{tag}-{n}");
    let mut child = session(&id("child"), "q", Value::Null);
    child["parent_id"] = json!(id("wait"));
    vec![
        session(&id("review"), "p", need("review", 50.0, &id("review"))),
        session(&id("done-old"), "p", need("finished", 20.0, &id("done-old"))),
        session(&id("done-new"), "q", need("finished", 30.0, &id("done-new"))),
        session(&id("failed"), "p", need("failed", 5.0, &id("failed"))),
        session(&id("wait"), "q", need("waiting", 40.0, &id("child"))),
        child,
        session(&id("idle"), "p", Value::Null),
    ]
}

fn snapshot(sessions: Vec<Value>) -> Value {
    json!({"watermark": {"generation": "g", "head": 1},
        "projects": [{"id": "p", "name": "alpha", "created": 1.0, "path": "/tmp/alpha"}, {"id": "q", "name": "beta", "created": 2.0, "path": "/tmp/beta"}],
        "sessions": sessions, "running": [], "questions": [], "approvals": []})
}

fn state(sessions: Vec<Value>) -> State {
    let app = rune::App::new(rune::AppSpec::new("Test", (1440.0, 900.0), || unreachable!(), |_, _| rune::el()));
    let mut s = State::new(app.handle());
    s.model.apply_snapshot(&snapshot(sessions));
    s.project = Some("p".into());
    s.conn = crate::model::Conn::Live;
    s
}

fn runtime(s: State) -> Rt {
    let mut rt = rune::Runtime::new(s, crate::ui::view, (1440.0, 900.0), rune::Env::new(false, 1.0));
    rt.on_key = Some(app::on_key);
    wait(&mut rt);
    rt
}

fn wait(rt: &mut Rt) { for _ in 0..30 { rt.frame(1.0 / 60.0); } }

fn has(rt: &Rt, key: &str) -> bool { rt.elements().iter().any(|e| e.key.as_deref() == Some(key)) }

fn focused(rt: &Rt) -> String { rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key).unwrap_or_default() }

fn label(rt: &Rt, key: &str) -> String {
    rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.label).unwrap_or_default()
}

fn press(rt: &mut Rt, key: rune::Key) {
    rt.key(rune::KeyEvent { key, mods: rune::Mods::default() });
    wait(rt);
}

fn open_list(rt: &mut Rt) {
    rt.update(|s, tx| crate::commands::run(s, "attention.open", tx));
    wait(rt);
}

fn requests(seen: &std::sync::Arc<std::sync::Mutex<Vec<String>>>, part: &str) -> usize {
    std::thread::sleep(std::time::Duration::from_millis(300));
    seen.lock().unwrap().iter().filter(|l| l.contains(part)).count()
}

#[test]
fn rows_decode_attention_and_events_keep_it_current() {
    let mut s = state(sessions("a"));
    let at = |s: &State| s.model.sessions["a-idle"].need.clone();
    assert!(s.model.has_attention);
    assert_eq!(s.model.sessions["a-wait"].need.as_ref().unwrap().session_id, "a-child");
    s.model.apply(&json!({"type": "session.attention", "id": 2, "data": {"id": "a-idle", "attention": need("failed", 9.0, "a-idle")}}));
    assert_eq!(at(&s).unwrap().state, NeedState::Failed);
    let mut row = session("a-idle", "p", Value::Null);
    row.as_object_mut().unwrap().remove("attention");
    s.model.apply(&json!({"type": "session.updated", "id": 3, "data": row}));
    assert!(at(&s).is_some(), "a row without the field keeps the value");
    s.model.apply(&json!({"type": "session.attention", "id": 4, "data": {"id": "a-idle", "attention": null}}));
    assert_eq!(at(&s), None);
    s.model.apply(&json!({"type": "session.deleted", "id": 5, "data": {"id": "a-failed"}}));
    assert!(!s.model.needs().iter().any(|(x, _)| x.id == "a-failed"));
}

#[test]
fn the_list_is_in_cores_order() {
    let s = state(sessions("b"));
    let ids: Vec<&str> = s.model.needs().iter().map(|(x, _)| x.id.as_str()).collect();
    assert_eq!(ids, ["b-wait", "b-failed", "b-done-new", "b-done-old", "b-review"]);
}

#[test]
fn marks_follow_attention_and_an_older_core_keeps_the_local_ones() {
    let mut s = state(sessions("c"));
    s.model.unread.insert("c-idle".into());
    s.model.failed.insert("c-idle".into());
    let m = &s.model;
    assert!(m.is_failed("c-failed") && m.is_unread("c-done-old") && m.attention("c-wait"));
    assert!(!m.is_failed("c-idle") && !m.is_unread("c-idle"), "Core's word wins over local marks");
    assert!(m.needs_you("c-failed") && m.needs_you("c-done-new") && m.needs_you("c-wait") && !m.needs_you("c-review"));
    assert_eq!(crate::phone::waiting_count(&s), 4);

    let mut old = sessions("c");
    for row in &mut old { row.as_object_mut().unwrap().remove("attention"); }
    let mut s = state(old);
    s.model.unread.insert("c-idle".into());
    s.model.failed.insert("c-failed".into());
    assert!(!s.model.has_attention && s.model.is_unread("c-idle") && s.model.is_failed("c-failed"));
    assert!(!s.model.needs_you("c-failed") && !s.model.needs_you("c-idle"), "today's Needs you is waiting only");
    let command = crate::commands::by_id("attention.open").unwrap();
    assert!(crate::commands::availability(&s, command).is_err());
}

#[test]
fn the_phone_heads_results_new_results_in_cores_order() {
    let _core = fake_core();
    for waiting in [true, false] {
        let mut rows = sessions("p");
        if !waiting { rows.retain(|r| r["id"] != "p-wait" && r["id"] != "p-child"); }
        let mut s = state(rows);
        s.phone_layout.set(true);
        s.phone.all_projects = true;
        let mut rt = rune::Runtime::new(s, |s, cx| crate::phone_ui::view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
        wait(&mut rt);
        assert_eq!(label(&rt, "h-results"), "New results, 3");
        assert!(!has(&rt, "h-needs"));
        let y = |id: &str| rt.elements().into_iter().find(|e| e.key.as_deref() == Some(id)).unwrap().rect[1];
        assert!(y("p-failed") < y("p-done-new") && y("p-done-new") < y("p-done-old"), "failed first, each newest first");
    }
}

#[test]
fn the_header_dot_shows_only_while_sessions_need_you_and_opens_the_list() {
    let _core = fake_core();
    let mut s = state(sessions("d"));
    s.model.approvals.insert("a1".into(), crate::model::Approval { id: "a1".into(), session_id: "d-child".into(), call_id: String::new(), tool: "bash".into(),
        title: None, reason: None, args: json!({}), grantable: true });
    let mut rt = runtime(s);
    assert_eq!(label(&rt, "needs-me"), "4 sessions need you");
    assert!(!has(&rt, "waiting-elsewhere"), "the dot stands in for the other-waiting notice");
    rt.click("needs-me");
    wait(&mut rt);
    assert!(rt.state.needs.is_some());
    press(&mut rt, rune::Key::Escape);

    rt.update(|s, tx| { s.model.apply_snapshot(&snapshot(vec![session("d-r", "p", need("review", 1.0, "d-r"))])); tx.animated(); });
    wait(&mut rt);
    assert!(!has(&rt, "needs-me"), "review alone shows no dot");
}

#[test]
fn arrows_move_enter_opens_the_asking_sub_agent_and_escape_returns_focus() {
    let _core = fake_core();
    let mut rt = runtime(state(sessions("e")));
    rt.update(|_, tx| tx.focus("composer", false));
    wait(&mut rt);
    let before = focused(&rt);
    rt.update(|s, tx| crate::commands::run(s, "attention.open", tx));
    wait(&mut rt);
    assert_eq!(focused(&rt), "needs-row-e-wait");
    press(&mut rt, rune::Key::Down);
    assert_eq!(focused(&rt), "needs-row-e-failed");
    press(&mut rt, rune::Key::Up);
    assert_eq!(focused(&rt), "needs-row-e-wait");
    press(&mut rt, rune::Key::Escape);
    assert!(rt.state.needs.is_none());
    assert_eq!(focused(&rt), before);

    open_list(&mut rt);
    press(&mut rt, rune::Key::Enter);
    assert!(rt.state.needs.is_none());
    assert_eq!(rt.state.model.selected(), Some("e-child"));
    assert_eq!(rt.state.project.as_deref(), Some("q"), "across projects");

    open_list(&mut rt);
    rt.click("needs-row-e-failed");
    wait(&mut rt);
    assert_eq!(rt.state.model.selected(), Some("e-failed"));
}

#[test]
fn mark_seen_and_mark_all_seen_post_to_core() {
    let seen = fake_core();
    let mut rt = runtime(state(sessions("f")));
    open_list(&mut rt);
    for key in ["needs-seen-f-failed", "needs-seen-f-done-new", "needs-seen-all"] { assert!(has(&rt, key), "{key}"); }
    for key in ["needs-seen-f-wait", "needs-seen-f-review"] { assert!(!has(&rt, key), "{key}"); }
    rt.click("needs-seen-f-failed");
    wait(&mut rt);
    assert_eq!(requests(&seen, r#"/api/attention/seen HTTP/1.1{"ids":["f-failed"]}"#), 1);
    assert!(rt.state.needs.is_some(), "marking keeps the list open");
    let all = requests(&seen, "/api/attention/seen HTTP/1.1{}");
    rt.click("needs-seen-all");
    wait(&mut rt);
    assert_eq!(requests(&seen, "/api/attention/seen HTTP/1.1{}"), all + 1);
}

#[test]
fn an_empty_list_says_so() {
    let _core = fake_core();
    let mut rt = runtime(state(vec![session("g-idle", "p", Value::Null)]));
    open_list(&mut rt);
    assert!(has(&rt, "none"));
    assert!(!has(&rt, "needs-seen-all"));
    press(&mut rt, rune::Key::Escape);
    assert!(rt.state.needs.is_none());
}

#[test]
fn a_result_on_screen_is_reported_once_and_never_from_the_background() {
    let _core = fake_core();
    let mut s = state(sessions("h"));
    assert!(due_seen(&mut s, true).is_empty(), "nothing is open");
    app::open_session(&mut s, "h-done-old".into());
    assert!(due_seen(&mut s, false).is_empty(), "a background window marks nothing");
    assert_eq!(due_seen(&mut s, true), ["h-done-old"]);
    assert!(due_seen(&mut s, true).is_empty());
    s.model.apply(&json!({"type": "session.attention", "id": 2, "data": {"id": "h-done-old", "attention": need("failed", 99.0, "h-done-old")}}));
    s.centre = Centre::Settings;
    assert!(due_seen(&mut s, true).is_empty(), "Settings covers the session");
    s.centre = Centre::Session;
    assert_eq!(due_seen(&mut s, true), ["h-done-old"], "the next result is reported too");
}
