//! Phone interaction checks with a real finger (`Runtime::touch`): wrong-target releases and the passage
//! anchor. The desktop's, with history loading and reopening, are in `tests/interaction_checks.rs`.

use super::*;
use rune::{ElementInfo, TouchPhase};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

type Seen = Arc<Mutex<Vec<String>>>;
type Rt = rune::Runtime<State>;

pub(crate) fn use_fake_core() { fake_core(); }

/// Records the request lines sent to Core. The override is process-wide, so every test shares one fake
/// and tells its own requests apart by the ids it uses.
pub(crate) fn fake_core() -> Seen {
    static CORE: std::sync::OnceLock<Seen> = std::sync::OnceLock::new();
    CORE.get_or_init(|| {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        crate::net::set_core_override(&format!("http://{}", listener.local_addr().unwrap()), None);
        let seen: Seen = Arc::default();
        let log = seen.clone();
        std::thread::spawn(move || for mut c in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            let n = c.read(&mut buf).unwrap_or(0);
            let mut request = String::from_utf8_lossy(&buf[..n]).into_owned();
            // The body of an attention request may arrive after its headers.
            if request.contains("/api/attention") && request.ends_with("\r\n\r\n") {
                let n = c.read(&mut buf).unwrap_or(0);
                request.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
            let mut line = request.lines().next().unwrap_or_default().to_owned();
            // "Mark seen" and "Mark all seen" differ only in the body.
            if line.contains("/api/attention") { line.push_str(request.split("\r\n\r\n").nth(1).unwrap_or_default()); }
            log.lock().unwrap().push(line);
            let _ = c.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n");
        });
        seen
    }).clone()
}

/// How many requests naming `part` arrived, after giving them time to.
fn sent(seen: &Seen, part: &str) -> usize {
    std::thread::sleep(std::time::Duration::from_millis(300));
    seen.lock().unwrap().iter().filter(|l| l.contains(part)).count()
}

fn session(id: &str, at: f64, revision: u64) -> Value {
    json!({"id": id, "project_id": "p", "title": format!("Session {id}"), "status": "idle", "model": "x/m", "agent": "build",
        "updated": at, "last_user_message_at": at, "revision": revision})
}

fn approval(session: &str) -> Value {
    json!({"id": format!("per-{session}"), "session_id": session, "tool": "bash", "args": {"command": "ls"}, "grantable": true})
}

/// Sessions `{tag}1..3`, and a long conversation in the first.
fn runtime(tag: &str, page: Page, approvals: Vec<Value>) -> Rt {
    let id = |n: u8| format!("{tag}{n}");
    let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
    let mut state = State::new(app.handle());
    state.model.apply_snapshot(&json!({
        "watermark": {"generation": "g", "head": 1},
        "projects": [{"id": "p", "name": "nexus", "created": 1.0, "path": "/tmp/nexus"}],
        "sessions": [session(&id(1), 30.0, 1), session(&id(2), 20.0, 1), session(&id(3), 10.0, 1)],
        "running": [], "questions": [], "approvals": approvals
    }));
    state.project = Some("p".into());
    // `ui::view` sets this from the window width; these tests draw the phone view directly.
    state.phone_layout.set(true);
    state.phone.page = page;
    if page == Page::Conversation {
        state.model.select(Some(id(1)));
        let messages: Vec<_> = (0..30).map(|i| json!({"id": format!("m{i}"), "seq": i + 1, "role": if i % 2 == 0 { "user" } else { "assistant" },
            "created": i as f64, "parts": [{"type": "text", "text": format!("message number {i}")}]})).collect();
        state.model.apply_history(&id(1), &json!({"messages": messages, "turns": []}));
    }
    let mut rt = rune::Runtime::new(state, |s, cx| view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
    wait(&mut rt, 1.0);
    rt
}

fn wait(rt: &mut Rt, secs: f64) {
    for _ in 0..(secs * 60.0) as usize { rt.frame(1.0 / 60.0); }
}

fn find(rt: &Rt, key: &str) -> Option<ElementInfo> {
    rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key))
}

fn centre(r: [f32; 4]) -> (f32, f32) { (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0) }

fn at(rt: &Rt, key: &str) -> (f32, f32) { centre(find(rt, key).unwrap_or_else(|| panic!("{key} missing")).rect) }

/// The `key` drawn inside the element `card`.
fn inside(rt: &Rt, card: &str, key: &str) -> (f32, f32) {
    let c = find(rt, card).unwrap_or_else(|| panic!("{card} missing")).rect;
    let found = rt.elements().into_iter().find(|e| {
        let (x, y) = centre(e.rect);
        e.key.as_deref() == Some(key) && x > c[0] && x < c[0] + c[2] && y > c[1] && y < c[1] + c[3]
    });
    centre(found.unwrap_or_else(|| panic!("{key} missing in {card}")).rect)
}

fn down(rt: &mut Rt, p: (f32, f32)) {
    rt.touch(1, TouchPhase::Started, p.0, p.1, rt.clock());
    wait(rt, 0.05);
}

fn drag(rt: &mut Rt, from: (f32, f32), to: (f32, f32)) {
    let mut clock = rt.clock();
    for i in 1..=10 {
        clock += 1.0 / 60.0;
        let f = i as f32 / 10.0;
        rt.touch(1, TouchPhase::Moved, from.0 + (to.0 - from.0) * f, from.1 + (to.1 - from.1) * f, clock);
        rt.frame(1.0 / 60.0);
    }
}

fn up(rt: &mut Rt, p: (f32, f32)) {
    rt.touch(1, TouchPhase::Ended, p.0, p.1, rt.clock());
    wait(rt, 0.5);
}

fn tap(rt: &mut Rt, p: (f32, f32)) {
    down(rt, p);
    up(rt, p);
}

/// A finger that starts on `from` and lifts on `to`.
fn swipe(rt: &mut Rt, from: (f32, f32), to: (f32, f32)) {
    down(rt, from);
    drag(rt, from, to);
    up(rt, to);
}

#[test]
fn a_reorder_between_press_and_release_never_opens_or_approves_another_session() {
    for target in ["allow-btn", "open-btn", "open"] {
        let seen = fake_core();
        let tag = format!("reorder-{target}-");
        let (two, three) = (format!("{tag}2"), format!("{tag}3"));
        let mut rt = runtime(&tag, Page::Sessions, vec![approval(&two), approval(&three)]);
        assert!(at(&rt, &two).1 < at(&rt, &three).1);
        let press = inside(&rt, &two, target);
        down(&mut rt, press);
        let row = session(&three, 90.0, 2);
        let moved = three.clone();
        rt.update(move |s, tx| {
            s.model.apply(&json!({"id": 2, "cursor": "g:2", "type": "session.updated", "session_id": moved, "data": row}));
            s.model.bump();
            tx.animated();
        });
        wait(&mut rt, 0.1);
        assert!(at(&rt, &three).1 < at(&rt, &two).1, "{target}: the list did not reorder");
        up(&mut rt, press);
        assert_eq!(sent(&seen, &format!("per-{three}")), 0, "{target}: approved the session that moved under the finger");
        assert_eq!(sent(&seen, &format!("/session/{three}/")), 0, "{target}: opened the session that moved under the finger");
        assert_ne!(rt.state.model.selected(), Some(three.as_str()), "{target}");
    }
}

#[test]
fn allow_once_takes_only_a_press_that_starts_and_ends_on_it() {
    for page in [Page::Sessions, Page::Conversation] {
        let seen = fake_core();
        let tag = format!("allow-{page:?}-");
        let session = format!("{tag}{}", if page == Page::Sessions { 2 } else { 1 });
        let mut rt = runtime(&tag, page, vec![approval(&session)]);
        let key = if page == Page::Sessions { "allow-btn".to_owned() } else { format!("allow-per-{session}") };
        let key = key.as_str();
        let reply = format!("/permission/per-{session}");
        let none = |what: &str| assert_eq!(sent(&seen, &reply), 0, "{page:?}: {what} answered");
        let button = at(&rt, key);
        swipe(&mut rt, (button.0, button.1 - 150.0), button);
        none("a press that started elsewhere");
        let button = at(&rt, key);
        swipe(&mut rt, button, (button.0 + 170.0, button.1));
        none("a press that ended elsewhere");
        let button = at(&rt, key);
        swipe(&mut rt, button, (button.0, button.1 - 120.0));
        none("a scroll up");
        wait(&mut rt, 2.0);
        let button = at(&rt, key);
        swipe(&mut rt, button, (button.0, button.1 + 30.0));
        none("a scroll down");
        wait(&mut rt, 2.0);
        let button = at(&rt, key);
        tap(&mut rt, button);
        assert_eq!(sent(&seen, &reply), 1, "{page:?}: a clean tap answers once");
    }
}

fn hold_row(rt: &mut Rt, row: &str) {
    let p = inside(rt, row, "open");
    down(rt, p);
    wait(rt, 0.8);
}

#[test]
fn the_long_press_menu_fires_nothing_when_the_finger_moves_off() {
    let seen = fake_core();
    let mut rt = runtime("menu-", Page::Sessions, vec![]);
    let row = "menu-2";
    let quiet = |rt: &Rt, what: &str| {
        assert!(rt.state.rename.is_none() && rt.state.confirm.is_none(), "{what}: an action ran");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let writes: Vec<String> = seen.lock().unwrap().iter().filter(|l| l.contains("menu-") && !l.starts_with("GET")).cloned().collect();
        assert!(writes.is_empty(), "{what}: wrote {writes:?}");
        assert_eq!(rt.state.phone.page, Page::Sessions, "{what}");
    };
    // The finger that opened the sheet lifts over one of its actions.
    hold_row(&mut rt, row);
    assert!(find(&rt, "row-menu").is_some(), "no sheet after a long press");
    let over = at(&rt, "session.archive");
    let from = inside(&rt, row, "open");
    drag(&mut rt, from, over);
    up(&mut rt, over);
    quiet(&rt, "lifting the opening finger over Archive");
    // A press inside the sheet that leaves its action, onto another action or out of the sheet.
    for to in ["session.delete", "outside"] {
        if find(&rt, "row-menu").is_none() {
            hold_row(&mut rt, row);
            let p = inside(&rt, row, "open");
            up(&mut rt, p);
        }
        let from = at(&rt, "session.archive");
        let to_at = if to == "outside" { (from.0, 100.0) } else { at(&rt, to) };
        swipe(&mut rt, from, to_at);
        quiet(&rt, to);
    }
    // The same actions do answer a clean tap.
    if find(&rt, "row-menu").is_none() {
        hold_row(&mut rt, row);
        let p = inside(&rt, row, "open");
        up(&mut rt, p);
    }
    let delete = at(&rt, "session.delete");
    tap(&mut rt, delete);
    assert!(rt.state.confirm.is_some(), "a tap on Delete asks first");
}

/// Where a message's text is drawn, and the timeline's lower edge.
fn line(rt: &Rt, n: usize) -> Option<[f32; 4]> {
    let want = format!("message number {n}");
    rt.elements().into_iter().find(|e| e.text.as_deref() == Some(want.as_str())).map(|e| e.rect)
}

fn arrive(rt: &mut Rt, tag: &str, what: &str) {
    let (tag, what) = (tag.to_owned(), what.to_owned());
    rt.update(move |s, tx| {
        let id = &format!("{tag}{}", if what == "needs-you strip" { 2 } else { 1 });
        match what.as_str() {
            "question card" => { s.model.apply(&json!({"id": 2, "cursor": "g:2", "type": "question.asked", "session_id": id, "data": {"id": "q", "session_id": id, "call_id": "c",
                "questions": [{"id": "a", "question": "Which one?", "options": [{"id": "x", "label": "This"}, {"id": "y", "label": "That"}]}]}})); }
            "failure line" => { s.alerts.push(crate::alerts::Level::Error, "The request failed", None, s.now); }
            _ => { s.model.apply(&json!({"id": 2, "cursor": "g:2", "type": "permission.asked", "session_id": id, "data": approval(id)})); }
        }
        s.model.bump();
        tx.animated();
    });
    wait(rt, 1.0);
}

const CARDS: [(&str, &str); 4] = [("approval card", "approval-per-{tag}1"), ("question card", "question-q"), ("failure line", "failure"), ("needs-you strip", "other-waiting")];

#[test]
fn a_finger_leaves_no_hover_fill_behind() {
    let _seen = fake_core();
    // The phone's controls that do have a hover fill; its list and sheet rows have only a press fill.
    let cases: [(&str, Page, fn(&mut State)); 3] = [
        ("phone-new", Page::Sessions, |_| {}),
        ("session-menu", Page::Conversation, |_| {}),
        ("back", Page::Settings, |s| s.phone.settings_page = Some("dictation".into())),
    ];
    for (key, page, set) in cases {
        let mut rt = runtime("hover-", page, vec![]);
        let open = move |rt: &mut Rt| {
            rt.update(move |s, tx| {
                s.phone.page = page;
                s.model.select((page == Page::Conversation).then(|| "hover-1".into()));
                s.row_menu = None;
                set(s);
                tx.animated();
            });
            wait(rt, 1.0);
        };
        let fill = |rt: &Rt| {
            let i = rt.elements().iter().position(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("{key} missing"));
            format!("{:?}", rt.core().effective_surface_fill(i))
        };
        open(&mut rt);
        let resting = fill(&rt);
        let spot = at(&rt, key);
        tap(&mut rt, spot);
        // A page that Back pops leaves first.
        wait(&mut rt, 1.0);
        // Whatever the tap did, the same control comes back under the same point.
        open(&mut rt);
        assert_eq!(fill(&rt), resting, "{key}");
        rt.pointer_move(spot.0, spot.1);
        wait(&mut rt, 1.0);
        assert_ne!(fill(&rt), resting, "{key}: a mouse does fill it, so the reading above can tell");
    }
}

#[test]
fn a_long_press_leaves_the_session_unread_and_its_actions_act_on_it() {
    let seen = fake_core();
    let row = "unread-2";
    for action in ["session.archive", "session.rename", "session.delete"] {
        let mut rt = runtime("unread-", Page::Sessions, vec![]);
        rt.update(|s, tx| {
            // Another session was read last.
            s.model.select(Some("unread-1".into()));
            s.model.unread.insert("unread-2".into());
            s.model.bump();
            tx.animated();
        });
        wait(&mut rt, 0.5);
        hold_row(&mut rt, row);
        let p = inside(&rt, row, "open");
        up(&mut rt, p);
        assert!(find(&rt, "row-menu").is_some(), "no sheet after a long press");
        assert!(rt.state.model.unread.contains(row), "{action}: opening the menu cleared the unread mark");
        assert_eq!(sent(&seen, "/unread-2/seen"), 0, "{action}: opening the menu reported the session seen");
        let item = at(&rt, action);
        tap(&mut rt, item);
        match action {
            "session.archive" => assert_eq!(sent(&seen, "/session/unread-2/archive"), 1, "archive went elsewhere"),
            "session.rename" => assert_eq!(rt.state.rename.as_ref().map(|r| r.0.as_str()), Some(row)),
            _ => assert!(matches!(&rt.state.confirm, Some(c) if matches!(&c.run, crate::commands::ConfirmRun::DeleteSession(id) if id == row)), "delete asks about another session"),
        }
        assert!(rt.state.row_menu.is_none());
    }
    // Opening the session still reports it seen and clears the mark.
    let mut rt = runtime("read-", Page::Sessions, vec![]);
    rt.update(|s, tx| { s.model.unread.insert("read-2".into()); s.model.bump(); tx.animated(); });
    wait(&mut rt, 0.5);
    let p = inside(&rt, "read-2", "open");
    tap(&mut rt, p);
    assert!(!rt.state.model.unread.contains("read-2"), "opening left the mark");
    assert_eq!(sent(&seen, "/read-2/seen"), 1);
}

#[test]
fn the_root_titles_share_one_line() {
    let title = |page: Page, set: fn(&mut State)| {
        let _seen = fake_core();
        let mut rt = runtime("title-", page, vec![]);
        rt.update(move |s, tx| { set(s); tx.animated(); });
        wait(&mut rt, 1.0);
        let r = find(&rt, "root-title").expect("title bar").rect;
        (r[1], r[3])
    };
    let home = title(Page::Sessions, |_| {});
    assert_eq!(title(Page::Settings, |_| {}), home, "Settings");
    assert_eq!(title(Page::Manager, |_| {}), home, "Manager, idle");
    assert_eq!(title(Page::Manager, |s| s.phone.manager.call = Some(Default::default())), home, "Manager, in a call");
    assert_eq!(title(Page::Manager, |s| s.phone.manager.lines.push((true, "Hello".into()))), home, "Manager, transcript");
}

#[test]
fn an_edit_of_a_waiting_message_can_be_cancelled_by_touch() {
    let _seen = fake_core();
    let mut rt = runtime("edit-", Page::Conversation, vec![]);
    rt.update(|s, tx| {
        s.draft = rune::TextEdit::new("queued words");
        s.editing = Some(crate::compose::Editing { session: "edit-1".into(), id: "inp".into() });
        tx.animated();
    });
    wait(&mut rt, 0.5);
    assert!(find(&rt, "edit-note").is_some(), "nothing says this is an edit");
    let cancel = at(&rt, "edit-cancel");
    tap(&mut rt, cancel);
    wait(&mut rt, 0.5);
    assert!(rt.state.editing.is_none() && rt.state.draft.text.is_empty());
    assert!(find(&rt, "edit-note").is_none());
}

#[test]
fn what_may_be_a_failure_shows_on_the_phone_and_good_news_does_not() {
    let _seen = fake_core();
    for (tag, notice, shown) in [
        ("model-", "Pick a model first", true),
        ("read-only-", "Core is not connected: the view is read-only.", true),
        ("raw-", "HTTP 500 from /api/session", true),
        ("copied-", "Copied path", false),
        ("saved-", "Saved", false),
    ] {
        let mut rt = runtime(tag, Page::Conversation, vec![]);
        rt.update(move |s, tx| { s.notice = Some(notice.into()); crate::alerts::flush_notice(s); tx.animated(); });
        wait(&mut rt, 0.1);
        assert_eq!(find(&rt, "failure").is_some(), shown, "{notice}");
    }
}

#[test]
fn the_project_sheet_chooses_the_list_and_drags_closed() {
    let _seen = fake_core();
    let mut rt = runtime("sheet-", Page::Sessions, vec![]);
    let title = at(&rt, "project");
    tap(&mut rt, title);
    wait(&mut rt, 1.0);
    let r = find(&rt, "project-menu").expect("the sheet").rect;
    assert!((r[1] + r[3] - 844.0).abs() < 1.0, "not at the bottom: {r:?}");
    down(&mut rt, (195.0, r[1] + 8.0));
    drag(&mut rt, (195.0, r[1] + 8.0), (195.0, r[1] + 200.0));
    up(&mut rt, (195.0, r[1] + 200.0));
    wait(&mut rt, 1.0);
    assert!(!rt.state.phone.project_menu && find(&rt, "project-menu").is_none(), "a drag did not close it");
    tap(&mut rt, title);
    wait(&mut rt, 1.0);
    let all = at(&rt, "all");
    tap(&mut rt, all);
    wait(&mut rt, 1.0);
    assert!(rt.state.phone.all_projects && !rt.state.phone.project_menu);
}

#[test]
fn a_scrolled_up_reader_keeps_their_passage_when_something_arrives() {
    for (what, key) in CARDS {
        let _seen = fake_core();
        let (tag, key) = ("up-", key.replace("{tag}", "up-"));
        let mut rt = runtime(tag, Page::Conversation, vec![]);
        swipe(&mut rt, (200.0, 250.0), (200.0, 550.0));
        wait(&mut rt, 3.0);
        let n = (0..30).find(|&n| line(&rt, n).is_some_and(|r| r[1] > 120.0)).expect("a passage on screen");
        assert!(line(&rt, 29).is_none_or(|r| r[1] > 700.0), "{what}: not scrolled up");
        let before = line(&rt, n).unwrap()[1];
        arrive(&mut rt, tag, what);
        assert!(find(&rt, &key).is_some(), "{what} did not appear");
        let after = line(&rt, n).expect("the passage left the screen")[1];
        assert!((after - before).abs() <= 1.0, "{what}: the passage moved {before} -> {after}");
    }
}

#[test]
fn a_reader_at_the_bottom_still_sees_the_last_line_when_something_arrives() {
    for (what, key) in CARDS {
        let _seen = fake_core();
        let (tag, key) = ("end-", key.replace("{tag}", "end-"));
        let mut rt = runtime(tag, Page::Conversation, vec![]);
        arrive(&mut rt, tag, what);
        assert!(find(&rt, &key).is_some(), "{what} did not appear");
        wait(&mut rt, 1.0);
        let last = line(&rt, 29).unwrap_or_else(|| panic!("{what}: the last line is gone"));
        let view = find(&rt, "timeline").expect("timeline").rect;
        assert!(last[1] >= view[1] && last[1] + last[3] <= view[1] + view[3] + 1.0, "{what}: the last line is out of view {last:?} in {view:?}");
    }
}

#[test]
fn a_conversation_is_read_only_while_shown_and_once_per_connection() {
    use crate::net::SyncMsg;
    let seen = fake_core();
    let sync = |rt: &mut Rt, messages: Vec<SyncMsg>| {
        rt.update(move |s, tx| { for m in messages { crate::app::on_sync(s, m, tx); } tx.animated(); });
        wait(rt, 0.3);
    };
    let lost = || SyncMsg::Reconnecting { attempt: 1, retry_in: 0.1, reason: "gone".into() };

    // At launch on the list: seen is reported as before, the conversation is not read.
    let mut rt = runtime("lazy-", Page::Sessions, vec![]);
    rt.update(|s, tx| { crate::app::select_session(s, "lazy-1".into()); tx.animated(); });
    sync(&mut rt, vec![SyncMsg::Connecting, SyncMsg::Live(None)]);
    assert_eq!(sent(&seen, "/lazy-1/open"), 0);
    assert_eq!(sent(&seen, "/lazy-1/event"), 0);
    assert!(sent(&seen, "/lazy-1/seen") > 0);
    let p = inside(&rt, "lazy-1", "open");
    tap(&mut rt, p);
    assert_eq!(sent(&seen, "/lazy-1/open"), 1, "opening reads it");

    // A reconnect with the conversation open refreshes it once, however many messages announce it.
    sync(&mut rt, vec![lost(), SyncMsg::Live(None)]);
    assert_eq!(sent(&seen, "/lazy-1/open"), 2);
    sync(&mut rt, vec![SyncMsg::Live(None)]);
    assert_eq!(sent(&seen, "/lazy-1/open"), 2);

    // On the list it is only marked stale, and read again when opened.
    rt.update(|s, tx| { crate::phone::goto(s, Page::Sessions); tx.animated(); });
    wait(&mut rt, 1.0);
    sync(&mut rt, vec![lost(), SyncMsg::Live(None)]);
    assert_eq!(sent(&seen, "/lazy-1/open"), 2);
    rt.update(|s, tx| { crate::phone::open(s, "lazy-1".into()); tx.animated(); });
    wait(&mut rt, 0.5);
    assert_eq!(sent(&seen, "/lazy-1/open"), 3);
}

#[test]
fn pictures_load_near_the_screen_newest_first_four_at_a_time() {
    let seen = fake_core();
    let mut rt = runtime("pics-", Page::Conversation, vec![]);
    rt.update(|s, tx| {
        // Six old pictures far above the end, six at the end.
        let messages: Vec<_> = (0..60).map(|i| {
            let part = if i < 6 || i >= 54 { json!({"type": "image", "name": "shot.png", "artifact": format!("art-{i:02}"), "mime": "image/png"}) }
                else { json!({"type": "text", "text": format!("a line\n\n{}", "more\n\n".repeat(6))}) };
            json!({"id": format!("n{i}"), "seq": i + 100, "role": "user", "created": i as f64, "parts": [part]})
        }).collect();
        s.model.view = Some(crate::model::View { session_id: "pics-1".into(), ..Default::default() });
        s.model.apply_history("pics-1", &json!({"messages": messages, "turns": []}));
        tx.scroll_to_bottom_instant("timeline");
    });
    wait(&mut rt, 1.0);
    let fetched = |seen: &Seen| -> Vec<String> {
        std::thread::sleep(std::time::Duration::from_millis(300));
        seen.lock().unwrap().iter().filter_map(|l| l.split("/api/artifact/art-").nth(1).map(|x| x[..2].to_owned())).collect()
    };
    assert!(fetched(&seen).is_empty(), "nothing is asked for before a frame's poll");
    rt.update(|s, _| crate::timeline_images::poll(s));
    let mut first = fetched(&seen);
    first.sort();
    assert_eq!(first, ["56", "57", "58", "59"], "the four newest");
    rt.update(|s, _| crate::timeline_images::poll(s));
    assert_eq!(fetched(&seen).len(), 4, "no fifth while four are loading");
    rt.update(|s, _| { s.timeline_images.answered(); crate::timeline_images::poll(s); });
    let all = fetched(&seen);
    assert!(all.iter().all(|x| x.as_str() >= "54"), "far above the screen stays unasked: {all:?}");
    assert_eq!(all.len(), 6, "{all:?}");
}

#[test]
fn a_stored_list_is_drawn_before_core_answers_and_holds_nothing_that_decides() {
    use crate::saved_list::{encode, restore};
    let seen = fake_core();
    let live = runtime("stored-", Page::Sessions, vec![approval("stored-2")]);
    let text = encode(&live.state.model, "http://core").expect("a list");
    for secret in ["per-stored-2", "\"ls\"", "args", "command", "bash", "/tmp/nexus", "x/m"] {
        assert!(!text.contains(secret), "{secret} was stored: {text}");
    }
    let fresh = || {
        let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.phone_layout.set(true);
        s
    };
    let mut s = fresh();
    for bad in ["", "not json", "{}", "[1]", &text.replace("\"v\":1", "\"v\":2"), &text[..text.len() / 2],
        r#"{"v":1,"core":"http://core","projects":[],"sessions":[{"title":"no id"}]}"#] {
        assert!(!restore(&mut s, bad, "http://core"), "{bad}");
    }
    assert!(!restore(&mut s, &text, "http://another"), "another Core's list");
    assert!(s.model.sessions.is_empty());

    assert!(restore(&mut s, &text, "http://core"));
    assert_eq!(s.connection_status(), Some(("connecting", "Updating…")));
    let mut rt = rune::Runtime::new(s, |s, cx| view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
    wait(&mut rt, 1.0);
    assert!(find(&rt, "stored-2").is_some() && find(&rt, "stored-1").is_some());
    assert!(find(&rt, "allow-btn").is_none() && find(&rt, "command").is_none(), "a stored waiting row decides nothing");
    assert!(find(&rt, "updating").is_some());
    assert!(rt.state.model.attention("stored-2"));
    hold_row(&mut rt, "stored-1");
    let p = inside(&rt, "stored-1", "open");
    up(&mut rt, p);
    assert!(rt.state.row_menu.is_none());
    assert_eq!(sent(&seen, "per-stored-"), 0);

    let before = find(&rt, "stored-2").unwrap().rect;
    rt.update(|s, tx| {
        crate::app::on_sync(s, crate::net::SyncMsg::Snapshot(json!({
            "watermark": {"generation": "g2", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0, "path": "/tmp/nexus"}],
            "sessions": [session("stored-1", 30.0, 1), session("stored-2", 20.0, 1), session("stored-3", 10.0, 1)],
            "running": [], "questions": [], "approvals": [approval("stored-2")]
        })), tx);
        tx.animated();
    });
    wait(&mut rt, 1.0);
    assert!(!rt.state.saved_list.showing && find(&rt, "updating").is_none());
    assert!(find(&rt, "allow-btn").is_some(), "the live row decides");
    // The waiting card grows downwards as its command arrives; what is above it does not move.
    assert_eq!(find(&rt, "stored-2").unwrap().rect[..2], before[..2], "replaced in place");

    let mut s = fresh();
    assert!(restore(&mut s, &text, "http://core"));
    rt.update(move |state, tx| {
        *state = s;
        crate::app::on_sync(state, crate::net::SyncMsg::Offline("401 unauthorized".into()), tx);
        assert!(state.model.sessions.is_empty(), "a rejected client keeps no list");
    });
}

#[test]
fn a_stored_list_is_bounded() {
    let mut rt = runtime("big-", Page::Sessions, vec![]);
    rt.update(|s, _| {
        let one = s.model.sessions["big-1"].clone();
        for i in 0..2000 {
            let mut x = one.clone();
            x.id = format!("big-x{i}");
            x.title = "t".repeat(5000);
            s.model.sessions.insert(x.id.clone(), x);
        }
    });
    let text = crate::saved_list::encode(&rt.state.model, "http://core").expect("a list");
    assert!(text.len() <= 128 * 1024, "{}", text.len());
}

/// A phone runtime driven as the browser drives it: the app's poll, then only the frames its
/// wake deadline asks for.
fn app_runtime(tag: &str, page: Page, reduced: bool) -> Rt {
    let _seen = fake_core();
    let id = |n: u8| format!("{tag}{n}");
    let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
    let mut state = State::new(app.handle());
    state.model.apply_snapshot(&json!({
        "watermark": {"generation": "g", "head": 1},
        "projects": [{"id": "p", "name": "nexus", "created": 1.0, "path": "/tmp/nexus"}],
        "sessions": [session(&id(1), 30.0, 1), session(&id(2), 20.0, 1)],
        "running": [], "questions": [], "approvals": []
    }));
    state.project = Some("p".into());
    state.phone_layout.set(true);
    state.phone.page = page;
    state.system_reduced_motion.set(reduced);
    state.splash.skip();
    let mut rt = rune::Runtime::new(state, |s, cx| view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
    rt.set_system_reduced_motion(reduced);
    rt.frame(0.0);
    rt
}

fn frame_clocks(rt: &mut Rt, secs: f64) -> Vec<f64> {
    let end = rt.clock() + secs;
    let mut clocks: Vec<f64> = Vec::new();
    while let Some(due) = rt.wake_deadline() {
        if due > end || clocks.len() > 2000 { break; }
        let clock = rt.clock();
        rt.update_retained(move |s, tx| { crate::app::poll(s, clock, tx); });
        rt.frame((due - clock).max(0.0));
        // Wakes a browser lands in one animation frame are one frame.
        if clocks.last().is_none_or(|last| rt.clock() - last > 0.02) { clocks.push(rt.clock()); }
    }
    clocks
}

#[test]
fn idle_phone_frames_are_ten_a_second_or_none() {
    let _seen = fake_core();
    let idle_frames = |tag: &str, page: Page, reduced: bool, running: bool, selected: bool, secs: f64| -> Vec<f64> {
        let mut rt = app_runtime(tag, page, reduced);
        let first = format!("{tag}1");
        rt.update(move |s, _| {
            if running { s.model.running.insert(first.clone()); }
            if selected {
                s.model.select(Some(first.clone()));
                s.model.apply_history(&first, &json!({"messages": [{"id": "m", "seq": 1, "role": "user", "created": 1.0, "parts": [{"type": "text", "text": "hello"}]}], "turns": []}));
            }
        });
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
            let clock = rt.clock();
            rt.update_retained(move |s, tx| { crate::app::poll(s, clock, tx); });
            rt.frame(0.0);
        }
        frame_clocks(&mut rt, secs)
    };
    // A running session's row on a phone draws its spinner at 10 frames a second, not 30.
    let list = idle_frames("fps-list-", Page::Sessions, false, true, false, 2.0);
    assert!((15..=24).contains(&list.len()), "running list: {} frames in 2 s", list.len());
    // Off screen (Settings), no running session, or reduced motion: no animation frames at all.
    assert!(idle_frames("fps-settings-", Page::Settings, false, true, false, 5.0).is_empty(), "Settings asked for frames");
    assert!(idle_frames("fps-quiet-", Page::Sessions, false, false, false, 5.0).is_empty(), "an idle list asked for frames");
    assert!(idle_frames("fps-still-", Page::Sessions, true, true, false, 5.0).is_empty(), "reduced motion asked for frames");
    // An open running conversation: only its timer's seconds.
    let conv = idle_frames("fps-conv-", Page::Conversation, false, true, true, 2.0);
    assert!((1..=6).contains(&conv.len()), "running conversation: {} frames in 2 s", conv.len());
    let still = idle_frames("fps-conv-still-", Page::Conversation, true, true, true, 5.0);
    // The seconds, and the layout settle each redraw takes.
    assert!(still.len() <= 15, "reduced-motion conversation drew {} frames in 5 s", still.len());
}
