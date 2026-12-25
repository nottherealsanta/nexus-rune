//! A failed denial or a failed send never loses the user's text and never puts it in another
//! session's composer. The built binary runs against a fake Core.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

#[derive(Clone, Copy)]
enum Fault {
    /// Core refuses after `.0` milliseconds.
    Reject(u64),
    /// Core takes the request, then the connection closes without a response.
    Drop,
    /// The request was resolved elsewhere and a similar one is waiting; its card arrives late.
    Stale,
    /// A question takes the composer while the request is pending; Core then refuses the request,
    /// and the question is resolved two seconds later.
    Question,
    /// The first session is busy with queued inputs, and taking each one back is slow.
    Queue(Reclaim),
    /// The first session has a queued input to edit; a prompt is refused late, and saving the edit
    /// answers with this status.
    Edit(&'static str),
}

#[derive(Clone, Copy)]
enum Reclaim {
    Two,
    /// As `Two`, with a question taking the composer while they come back.
    Asked,
    /// One queued input with an image and this text, in the parts Core stores.
    Image(&'static str),
}

#[derive(Default)]
struct Seen {
    /// `(path, headers, body)` of every POST.
    posts: Vec<(String, String, String)>,
}

#[derive(Clone)]
struct Fake {
    fault: Fault,
    approval: bool,
    /// A conversation long enough to scroll.
    long: bool,
    seen: Arc<Mutex<Seen>>,
    events: Arc<Mutex<Vec<mpsc::Sender<String>>>>,
}

impl Fake {
    fn publish(&self, seq: u32, kind: &str, data: Value) {
        let event = json!({"seq": seq, "time": 3.0, "type": kind, "session_id": "s1", "data": data, "id": null});
        for stream in self.events.lock().unwrap().iter() {
            let _ = stream.send(format!("event: {kind}\ndata: {event}\n\n"));
        }
    }
}

fn approval(id: &str, command: &str) -> Value {
    json!({"id": id, "session_id": "s1", "call_id": format!("call-{id}"), "tool": "bash", "args": {"command": command}})
}

fn session(id: &str, title: &str, updated: f64) -> Value {
    json!({"id": id, "project_id": "p1", "title": title, "agent": "build", "model": "copilot/gpt-6-luna",
        "status": "idle", "revision": 1, "created": 1.0, "updated": updated, "archived": false})
}

fn reply(stream: &mut TcpStream, status: &str, body: &str) {
    let _ = write!(stream, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
}

fn answer(mut stream: TcpStream, fake: Fake) {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let (head, body) = loop {
        let Ok(n) = stream.read(&mut chunk) else { return };
        if n == 0 { return }
        raw.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&raw).into_owned();
        let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
        let length = head.lines()
            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()))
            .unwrap_or(0);
        if body.len() >= length { break (head.to_owned(), body.to_owned()) }
    };
    let mut words = head.split_whitespace();
    let method = words.next().unwrap_or_default().to_owned();
    let path = words.next().unwrap_or_default().split('?').next().unwrap_or_default().to_owned();
    if method == "POST" {
        fake.seen.lock().unwrap().posts.push((path.clone(), head.to_ascii_lowercase(), body.clone()));
    }
    if let (Fault::Queue(Reclaim::Image(text)), "DELETE") = (fake.fault, method.as_str()) {
        let parts = json!([{"type": "text", "text": text}, {"type": "text", "text": "[Image A]"},
            {"type": "image", "name": "Image A", "mime": "image/png", "data_url": PIXEL}]);
        return reply(&mut stream, "200 OK", &json!({"parts": parts}).to_string());
    }
    if let (Fault::Queue(kind), "DELETE", Some(input)) = (fake.fault, method.as_str(), path.strip_prefix("/api/session/s1/input/")) {
        if matches!(kind, Reclaim::Asked) && input == "i1" {
            fake.publish(3, "question.asked", json!({"id": "q1", "session_id": "s1", "call_id": "ask",
                "questions": [{"id": "why", "question": "Why?", "options": []}]}));
            let fake = fake.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(5000));
                fake.publish(4, "question.replied", json!({"id": "q1", "session_id": "s1"}));
            });
        }
        thread::sleep(Duration::from_millis(1200));
        let mut parts = vec![json!({"type": "text", "text": if input == "i1" { "queued one" } else { "queued two" }})];
        if input == "i2" { parts.push(json!({"type": "image", "name": "queued.png", "data_url": PIXEL})); }
        return reply(&mut stream, "200 OK", &json!({"parts": parts}).to_string());
    }
    if let (Fault::Edit(status), "PATCH") = (fake.fault, method.as_str()) {
        fake.seen.lock().unwrap().posts.push((path, head, body));
        return reply(&mut stream, status, r#"{"error":"the save answer","parts":[]}"#);
    }
    if method == "POST" && path.ends_with("/interrupt") { return reply(&mut stream, "200 OK", "{}"); }
    if method == "POST" && (path.contains("/permission/") || path.ends_with("/prompt")) {
        match fake.fault {
            Fault::Reject(ms) => {
                thread::sleep(Duration::from_millis(ms));
                reply(&mut stream, "500 Internal Server Error", r#"{"error":"Core refused"}"#);
            }
            Fault::Drop => {
                if path.contains("/permission/") {
                    fake.publish(2, "permission.replied", json!({"id": "a1", "session_id": "s1", "outcome": "denied", "allow": false}));
                }
                thread::sleep(Duration::from_millis(300));
            }
            Fault::Question => {
                thread::sleep(Duration::from_millis(200));
                if path.contains("/permission/") {
                    fake.publish(2, "permission.replied", json!({"id": "a1", "session_id": "s1", "outcome": "denied", "allow": false}));
                }
                fake.publish(3, "question.asked", json!({"id": "q1", "session_id": "s1", "call_id": "ask",
                    "questions": [{"id": "why", "question": "Why?", "options": []}]}));
                thread::sleep(Duration::from_millis(2000));
                reply(&mut stream, "500 Internal Server Error", r#"{"error":"Core refused"}"#);
                thread::sleep(Duration::from_millis(2000));
                fake.publish(4, "question.replied", json!({"id": "q1", "session_id": "s1"}));
            }
            Fault::Queue(_) => {}
            Fault::Edit(_) => {
                thread::sleep(Duration::from_millis(2000));
                reply(&mut stream, "500 Internal Server Error", r#"{"error":"Core refused"}"#);
            }
            Fault::Stale => {
                reply(&mut stream, "404 Not Found", r#"{"error":"no pending permission a1"}"#);
                fake.publish(2, "permission.asked", approval("a2", "rm -rf build"));
            }
        }
        return;
    }
    if path == "/api/event" {
        let (tx, rx) = mpsc::channel();
        fake.events.lock().unwrap().push(tx);
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-1\"}\n\n");
        loop {
            let next = rx.recv_timeout(Duration::from_millis(200)).unwrap_or_else(|_| ": keepalive\n\n".to_owned());
            if stream.write_all(next.as_bytes()).is_err() { return }
        }
    }
    let approvals = if fake.approval { vec![approval("a1", "rm -rf build")] } else { vec![] };
    let messages: Vec<Value> = if fake.long {
        (0..40).map(|n| json!({"id": format!("m{n}"), "seq": n + 1, "role": if n % 2 == 0 { "user" } else { "assistant" },
            "created": 2.0 + n as f64, "parts": [{"type": "text", "text": format!("message number {n}")}]})).collect()
    } else { vec![] };
    let open = |id: &str, title: &str| json!({"session": session(id, title, 5.0), "messages": messages, "messages_more": false, "turns": [], "starting": null});
    let queue = matches!(fake.fault, Fault::Queue(_));
    let edit = matches!(fake.fault, Fault::Edit(_));
    let origin = || {
        let mut s = session("s1", "Origin session", 5.0);
        if queue { s["status"] = json!("busy"); }
        s
    };
    let running = if queue { vec![json!({"session_id": "s1"})] } else { vec![] };
    let ids: &[&str] = match fake.fault {
        Fault::Queue(Reclaim::Image(_)) | Fault::Edit(_) => &["i1"],
        Fault::Queue(_) => &["i1", "i2"],
        _ => &[],
    };
    let inputs: Vec<Value> = if edit { vec![json!({"id": "i1", "mode": "queue", "parts": [{"type": "text", "text": "queued"}]})] } else if queue { ids.iter().map(|id| json!({"id": id, "mode": "queue", "text": "queued"})).collect() } else { vec![] };
    let body = match path.as_str() {
        "/api/info" => json!({"pid": 1, "home": "/tmp/h", "version": "0.10.0", "api_version": {"major": 1, "minor": 7}}),
        "/api/snapshot" => json!({
            "watermark": {"generation": "log_d", "head": 1, "head_cursor": "log_d:1", "floor": 0},
            "projects": [{"id": "p1", "name": "smoke", "path": "/tmp/p", "position": 0, "status": "current", "created": 1.0}],
            "sessions": [origin(), session("s2", "Other session", 9.0)],
            "running": running, "approvals": approvals, "questions": []}),
        "/api/model" => json!({"models": [{"ref": "copilot/gpt-6-luna", "name": "GPT-6 Luna", "context": 1000, "efforts": []}]}),
        "/api/config" => json!({"values": {}, "revision": "r"}),
        "/api/session/s1/open" => open("s1", "Origin session"),
        "/api/session/s2/open" => open("s2", "Other session"),
        "/api/session/s1/input" => json!({"inputs": inputs, "held": false}),
        "/api/session/s2/input" => json!({"inputs": [], "held": false}),
        _ => return reply(&mut stream, "404 Not Found", ""),
    };
    reply(&mut stream, "200 OK", &body.to_string());
}

struct Run {
    elements: Vec<Value>,
    seen: Arc<Mutex<Seen>>,
}

impl Run {
    fn keyed(&self, key: &str) -> bool {
        self.elements.iter().any(|e| e["key"].as_str() == Some(key))
    }
    fn composer(&self) -> String {
        let field = self.elements.iter().find(|e| e["path"].as_str().is_some_and(|p| p.ends_with("/composer/scroll/input")))
            .unwrap_or_else(|| panic!("no composer: {:?}", self.texts()));
        field["text"].as_str().unwrap_or_default().to_owned()
    }
    fn texts(&self) -> Vec<&str> {
        self.elements.iter().filter_map(|e| e["text"].as_str()).collect()
    }
    fn says(&self, needle: &str) -> bool {
        self.texts().iter().any(|t| t.contains(needle))
    }
    fn posts(&self, part: &str) -> Vec<(String, String, String)> {
        self.seen.lock().unwrap().posts.iter().filter(|p| p.0.contains(part)).cloned().collect()
    }
}

const PHONE: &str = "390x844";
const DESKTOP: &str = "1200x800";

fn run(name: &str, fault: Fault, approval: bool, images: bool, script: &[Value], at: f64) -> Run {
    run_at(PHONE, name, fault, approval, images, script, at)
}

fn run_at(size: &str, name: &str, fault: Fault, approval: bool, images: bool, script: &[Value], at: f64) -> Run {
    let fake = Fake { fault, approval, long: name.starts_with("scroll"), seen: Arc::default(), events: Arc::default() };
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = fake.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let fake = server.clone();
            thread::spawn(move || answer(conn, fake));
        }
    });
    static RUN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("nexus-rune-decision-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(dir.join("script.json"), Value::from(script.to_vec()).to_string()).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
    cmd.args(["--realtime", "--size", size, "--at", &at.to_string(), "--tree"]).arg(dir.join("tree.json"))
        .arg("--script").arg(dir.join("script.json"))
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1");
    if images { cmd.env("NEXUS_RUNE_IMAGES_TEST", "1"); }
    for theme in ["light", "dark"] {
        if name.ends_with(theme) { cmd.args(["--theme", theme]); }
    }
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        std::fs::create_dir_all(&keep).expect("snapshot dir");
        cmd.arg("--snap").arg(std::path::Path::new(&keep).join(format!("{name}.png")));
    }
    let output = cmd.output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {}", String::from_utf8_lossy(&output.stderr));
    let tree: Value = serde_json::from_slice(&std::fs::read(dir.join("tree.json")).expect("tree")).expect("tree is JSON");
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements: tree["elements"].as_array().expect("elements").clone(), seen: fake.seen }
}

fn tap(t: f64, key: &str) -> Value { json!({"t": t, "type": "tap", "key": key}) }
fn typed(t: f64, text: &str) -> Value { json!({"t": t, "type": "type", "text": text}) }

const NOTE: &str = "use the staging folder instead";
const PROMPT: &str = "ship the release";
const ANSWER: &str = "because";
const PIXEL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGD4DwABBAEAX+XDSgAAAABJRU5ErkJggg==";

fn deny() -> Vec<Value> {
    vec![tap(1.2, "composer"), typed(1.5, NOTE), tap(2.8, "deny-a1")]
}

fn send() -> Vec<Value> {
    vec![tap(1.2, "composer"), typed(1.5, PROMPT), tap(2.6, "send")]
}

/// Back to the session list, then the row titled `title` (by its place: every row's button has the
/// same key, and the list's order follows what the run did before).
fn switch(t: f64, approval: bool, title: &str) -> Vec<Value> {
    switch_from(Fault::Reject(2000), &[], t, approval, false, title)
}

fn switch_from(fault: Fault, before: &[Value], t: f64, approval: bool, images: bool, title: &str) -> Vec<Value> {
    let mut probe = before.to_vec();
    let back = if before.is_empty() { 1.2 } else { t };
    probe.push(tap(back, "back"));
    let list = run("rows", fault, approval, images, &probe, back + 1.0);
    let row = list.elements.iter().find(|e| e["text"].as_str() == Some(title))
        .unwrap_or_else(|| panic!("no {title} row: {:?}", list.texts()));
    let at = |i: usize| row["rect"][i].as_f64().expect("rect");
    vec![tap(t, "back"), json!({"t": t + 0.8, "type": "tap", "x": at(0) + at(2) / 2.0, "y": at(1) + at(3) / 2.0})]
}

#[test]
fn a_rejected_denial_returns_the_note_to_its_composer() {
    let r = run("reject", Fault::Reject(200), true, false, &deny(), 4.3);
    assert_eq!(r.posts("/permission/").len(), 1);
    assert_eq!(r.composer(), NOTE);
}

// The desktop layout shows the same wording in its toasts.
#[test]
fn a_rejected_decision_says_it_failed() {
    let r = run_at(DESKTOP, "reject-desktop", Fault::Reject(200), true, false, &[tap(2.0, "deny-a1")], 3.5);
    assert!(r.says("Reply failed"), "{:?}", r.texts());
}

#[test]
fn a_rejected_denial_keeps_newer_text_first() {
    let mut script = deny();
    script.extend([tap(3.1, "composer"), typed(3.3, "newer thought")]);
    let r = run("newer", Fault::Reject(2000), true, false, &script, 6.0);
    assert_eq!(r.composer(), format!("newer thought\n\n{NOTE}"));
}

#[test]
fn a_rejected_denial_leaves_the_other_session_alone() {
    let mut script = deny();
    script.extend(switch(3.0, true, "Other session"));
    let r = run("away", Fault::Reject(2000), true, false, &script, 6.0);
    assert!(r.says("Other session"), "{:?}", r.texts());
    assert_eq!(r.composer(), "");

    script.extend(switch_from(Fault::Reject(2000), &script, 5.6, true, false, "Origin session"));
    let r = run("return", Fault::Reject(2000), true, false, &script, 7.6);
    assert!(r.says("Origin session"), "{:?}", r.texts());
    assert_eq!(r.composer(), NOTE);
}

#[test]
fn a_dropped_denial_response_is_not_resent_or_called_a_failure() {
    let r = run("dropped", Fault::Drop, true, false, &deny(), 4.5);
    assert_eq!(r.posts("/permission/").len(), 1, "no automatic resubmission");
    assert!(!r.keyed("approval-a1"), "the event settles the card");
    assert_eq!(r.composer(), NOTE);

    let r = run_at(DESKTOP, "dropped-desktop", Fault::Drop, true, false, &[tap(2.0, "deny-a1")], 4.0);
    assert_eq!(r.posts("/permission/").len(), 1, "no automatic resubmission");
    assert!(!r.says("Reply failed"), "{:?}", r.texts());
    assert!(r.says("may have"), "{:?}", r.texts());
}

#[test]
fn a_stale_card_replies_to_its_own_request_and_goes_away() {
    let r = run("stale", Fault::Stale, true, false, &[tap(2.0, "deny-a1")], 3.5);
    let posts = r.posts("/permission/");
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert!(posts[0].0.ends_with("/permission/a1"), "{posts:?}");
    assert!(!r.keyed("approval-a1"), "the stale card stays: {:?}", r.texts());
    assert!(r.keyed("approval-a2"), "the new request is untouched: {:?}", r.texts());
}

#[test]
fn a_failed_send_returns_to_its_own_session_with_attachments() {
    let mut script = send();
    script.extend(switch(2.9, false, "Other session"));
    let r = run("send-away", Fault::Reject(2000), false, true, &script, 6.0);
    assert!(r.says("Other session"), "{:?}", r.texts());
    assert_eq!(r.composer(), "");
    assert!(!r.says("Image A"), "{:?}", r.texts());

    script.extend(switch_from(Fault::Reject(2000), &script, 5.6, false, true, "Origin session"));
    let r = run("send-return", Fault::Reject(2000), false, true, &script, 7.6);
    assert!(r.composer().contains(PROMPT), "{:?}", r.texts());
    assert!(r.composer().contains("[Image A]"), "{:?}", r.composer());
    let posts = r.posts("/prompt");
    assert_eq!(posts.len(), 1);
    assert!(posts[0].2.contains("data:image/png"), "the image was sent");
}

#[test]
fn a_failed_send_keeps_newer_text_and_both_pastes() {
    let paste = |t: f64, c: &str| json!({"t": t, "type": "paste", "text": c.repeat(4000)});
    let script = [tap(1.2, "composer"), paste(1.5, "a"), tap(2.0, "send"), tap(2.4, "composer"), paste(2.6, "b"), tap(5.0, "send")];
    let r = run("send-newer", Fault::Reject(1500), false, false, &script, 7.5);
    let posts = r.posts("/prompt");
    assert_eq!(posts.len(), 2);
    let second: Value = serde_json::from_str(&posts[1].2).unwrap();
    let pastes = second["pastes"].as_array().unwrap();
    assert_eq!(pastes.len(), 2, "{}", second["text"]);
    assert_ne!(pastes[0]["marker"], pastes[1]["marker"]);
    let text = second["text"].as_str().unwrap();
    let at = |c: char| {
        let paste = pastes.iter().find(|p| p["text"].as_str().unwrap().starts_with(c)).unwrap();
        text.find(paste["marker"].as_str().unwrap()).unwrap()
    };
    assert!(at('b') < at('a') && text.contains("\n\n"), "newer first: {text}");
}

fn assert_failed_text_waits_behind_the_question(name: &str, mut script: Vec<Value>, approval: bool, images: bool, text: &str) {
    script.extend([tap(3.4, "composer"), typed(3.6, ANSWER)]);
    let r = run(name, Fault::Question, approval, images, &script, 6.0);
    assert_eq!(r.composer(), ANSWER, "the answer field changed: {:?}", r.texts());
    assert!(!r.says("Image A"), "{:?}", r.texts());

    let r = run(&format!("{name}-resolved"), Fault::Question, approval, images, &script, 8.5);
    assert!(r.composer().contains(text), "{:?}", r.texts());
    assert!(!r.composer().contains(ANSWER), "{:?}", r.composer());
    if images { assert!(r.says("Image A") && r.composer().contains("[Image A]"), "{:?}", r.texts()); }
}

#[test]
fn a_send_failing_behind_a_question_returns_to_the_ordinary_draft() {
    assert_failed_text_waits_behind_the_question("ask-send", send(), false, true, PROMPT);
}

#[test]
fn a_denial_failing_behind_a_question_returns_to_the_ordinary_draft() {
    assert_failed_text_waits_behind_the_question("ask-deny", deny(), true, false, NOTE);
}

#[test]
fn queued_inputs_reclaimed_after_a_switch_return_to_their_own_session() {
    let mut script = vec![tap(2.0, "stop")];
    script.extend(switch_from(Fault::Queue(Reclaim::Two), &[], 2.4, false, false, "Other session"));
    let r = run("queue-away", Fault::Queue(Reclaim::Two), false, false, &script, 6.5);
    assert_eq!(r.posts("/interrupt").len(), 1);
    assert!(r.says("Other session"), "{:?}", r.texts());
    assert_eq!(r.composer(), "", "{:?}", r.texts());
    assert!(!r.says("Image A"), "{:?}", r.texts());

    script.extend(switch_from(Fault::Queue(Reclaim::Two), &script, 6.0, false, false, "Origin session"));
    let r = run("queue-return", Fault::Queue(Reclaim::Two), false, false, &script, 8.0);
    assert!(r.composer().contains("queued one\nqueued two"), "{:?}", r.texts());
    assert!(r.says("Image A") || r.says("queued.png"), "{:?}", r.texts());
}

/// Send a prompt, then open the queued input for editing before Core refuses the send.
fn edit_during_a_failing_send() -> Vec<Value> {
    let mut script = send();
    script.push(tap(3.2, "Edit"));
    script
}

fn held(name: &str, status: &'static str, script: &[Value], at: f64) -> Run {
    held_at(PHONE, name, status, script, at)
}

fn held_at(size: &str, name: &str, status: &'static str, script: &[Value], at: f64) -> Run {
    let r = run_at(size, name, Fault::Edit(status), false, true, script, at);
    for (_, _, body) in r.posts("/input/i1") {
        assert!(!body.contains(PROMPT) && !body.contains("Image"), "returned text reached the queued entry: {body}");
    }
    r
}

fn assert_returned(r: &Run, text: &str) {
    assert_eq!(r.composer(), text, "{:?}", r.texts());
    assert!(r.says("Image A"), "{:?}", r.texts());
}

#[test]
fn a_send_failing_during_a_queue_edit_waits_until_cancel() {
    let mut script = edit_during_a_failing_send();
    let r = held("edit-open", "200 OK", &script, 6.0);
    assert_eq!(r.composer(), "queued", "the edit field changed");
    assert!(!r.says("Image A"), "{:?}", r.texts());

    // Escape cancels on desktop; the phone composer has no key for it.
    script.push(json!({"t": 6.0, "type": "key", "name": "Escape"}));
    assert_returned(&held_at(DESKTOP, "edit-esc", "200 OK", &script, 7.5), &format!("[Image A] {PROMPT}"));
}

#[test]
fn a_send_failing_during_a_queue_edit_returns_after_the_save() {
    let mut script = edit_during_a_failing_send();
    script.push(tap(6.0, "send"));
    let r = held("edit-save", "200 OK", &script, 7.5);
    assert_eq!(r.posts("/input/i1").len(), 1);
    assert_returned(&r, &format!("[Image A] {PROMPT}"));
}

#[test]
fn a_failed_save_keeps_the_edit_and_the_held_text_apart() {
    let mut script = edit_during_a_failing_send();
    script.push(tap(6.0, "send"));
    let r = held("edit-save-failed", "500 Internal Server Error", &script, 7.5);
    assert_eq!(r.composer(), "queued", "{:?}", r.texts());

    script.extend([tap(6.8, "composer"), json!({"t": 7.2, "type": "key", "name": "Escape"})]);
    assert_returned(&held_at(DESKTOP, "edit-save-failed-esc", "500 Internal Server Error", &script, 8.5), &format!("[Image A] {PROMPT}"));
}

#[test]
fn an_already_dispatched_edit_keeps_its_text_first() {
    let mut script = edit_during_a_failing_send();
    script.push(tap(6.0, "send"));
    assert_returned(&held("edit-gone", "404 Not Found", &script, 7.5), &format!("queued\n\n[Image A] {PROMPT}"));
}

#[test]
fn switching_session_during_a_queue_edit_keeps_both_texts() {
    let mut script = edit_during_a_failing_send();
    script.extend(switch_from(Fault::Edit("200 OK"), &script, 6.0, false, true, "Other session"));
    let r = held("edit-away", "200 OK", &script, 8.0);
    assert!(r.says("Other session"), "{:?}", r.texts());
    assert_eq!(r.composer(), "", "{:?}", r.texts());

    script.extend(switch_from(Fault::Edit("200 OK"), &script, 8.0, false, true, "Origin session"));
    assert_returned(&held("edit-back", "200 OK", &script, 10.0), &format!("queued\n\n[Image A] {PROMPT}"));
}

#[test]
fn queued_inputs_reclaimed_behind_a_question_go_to_the_ordinary_draft() {
    let script = [tap(2.0, "stop"), tap(2.8, "composer"), typed(3.0, ANSWER)];
    let r = run("queue-ask", Fault::Queue(Reclaim::Asked), false, false, &script, 6.0);
    assert_eq!(r.composer(), ANSWER, "the answer field changed: {:?}", r.texts());

    let r = run("queue-asked", Fault::Queue(Reclaim::Asked), false, false, &script, 9.0);
    assert!(r.composer().contains("queued one\nqueued two"), "{:?}", r.texts());
    assert!(!r.composer().contains(ANSWER), "{:?}", r.composer());
}

fn assert_reclaimed_image_is_sent_again(name: &str, text: &'static str) {
    let script = [tap(2.0, "stop"), tap(5.0, "send")];
    let r = run(name, Fault::Queue(Reclaim::Image(text)), false, false, &script, 7.0);
    let posts = r.posts("/prompt");
    assert_eq!(posts.len(), 1, "{:?}", r.texts());
    assert!(posts[0].2.contains("data:image/png"), "the image was lost: {}", posts[0].2);
}

#[test]
fn a_reclaimed_input_with_text_and_an_image_keeps_the_image() {
    assert_reclaimed_image_is_sent_again("reclaim-image", "[Image A] look");
}

#[test]
fn a_reclaimed_input_with_only_an_image_keeps_the_image() {
    assert_reclaimed_image_is_sent_again("reclaim-image-only", "[Image A]");
}

#[test]
fn a_dropped_send_response_warns_before_a_retry_can_duplicate_it() {
    let r = run("send-dropped", Fault::Drop, false, false, &send(), 4.5);
    let posts = r.posts("/prompt");
    assert_eq!(posts.len(), 1, "no automatic resubmission");
    assert_eq!(r.composer(), PROMPT);
    eprintln!("prompt request key: {:?}", posts[0].1.lines().find(|l| l.starts_with("idempotency-key:")));

    let r = run_at(DESKTOP, "send-dropped-desktop", Fault::Drop, false, false, &send(), 4.5);
    assert_eq!(r.posts("/prompt").len(), 1, "no automatic resubmission");
    assert!(r.says("may have been sent"), "a retry could duplicate the turn silently: {:?}", r.texts());
}

// ------------------------------------------------------------------------- the phone's failure line

impl Run {
    fn element(&self, key: &str) -> Option<&Value> {
        self.elements.iter().find(|e| e["key"].as_str() == Some(key))
    }
    fn rect(&self, key: &str) -> [f64; 4] {
        let e = self.element(key).unwrap_or_else(|| panic!("no {key}: {:?}", self.texts()));
        std::array::from_fn(|i| e["rect"][i].as_f64().expect("rect"))
    }
    /// The one polite status node saying `text`; its text is inside the line.
    fn line(&self, text: &str) -> String {
        let status: Vec<&Value> = self.elements.iter().filter(|e| e["role"].as_str() == Some("status")
            && e["label"].as_str().is_some_and(|l| l.contains(text))).collect();
        assert_eq!(status.len(), 1, "one status node for {text:?}: {:?}", self.texts());
        assert!(self.says(text), "the status is not visible: {:?}", self.texts());
        assert_eq!(status[0]["key"].as_str(), Some("failure"));
        status[0]["label"].as_str().unwrap().to_owned()
    }
    fn composer_focused(&self) -> bool {
        self.elements.iter().any(|e| e["path"].as_str().is_some_and(|p| p.ends_with("/composer/scroll/input")) && e["focused"] == true)
    }
}

#[test]
fn a_phone_denial_failure_shows_one_line_above_the_composer() {
    for name in ["conversation-light", "conversation-dark"] {
        let r = run(name, Fault::Reject(200), true, false, &deny(), 4.3);
        assert!(r.line("Reply failed").contains("Core refused"));
        let [line, card, composer] = ["failure", "approval-a1", "composer-card"].map(|k| r.rect(k));
        assert!(card[1] + card[3] <= line[1] && line[1] + line[3] <= composer[1], "{card:?} {line:?} {composer:?}");
        assert!(line[3] <= 64.0, "more than two lines: {line:?}");
    }
}

#[test]
fn a_phone_denial_failure_shows_on_the_sessions_screen() {
    let script = [tap(1.2, "back"), tap(2.2, "allow-btn")];
    for name in ["sessions-light", "sessions-dark"] {
        let r = run(name, Fault::Reject(200), true, false, &script, 4.0);
        r.line("Reply failed");
        let [line, tabs] = ["failure", "tabs"].map(|k| r.rect(k));
        assert!(line[1] + line[3] <= tabs[1] && line[1] > 500.0, "{line:?} {tabs:?}");
    }
}

#[test]
fn a_phone_send_failure_is_shown_and_a_tap_dismisses_it() {
    let mut script = send();
    let r = run("line-send", Fault::Reject(200), false, false, &script, 4.3);
    r.line("Not sent");
    assert_eq!(r.composer(), PROMPT);

    script.push(tap(4.3, "failure"));
    let r = run("line-dismiss", Fault::Reject(200), false, false, &script, 5.3);
    assert!(r.element("failure").is_none() && !r.says("Not sent"), "{:?}", r.texts());
    assert_eq!(r.composer(), PROMPT);
}

#[test]
fn a_phone_lost_response_says_it_may_have_been_sent() {
    let r = run("line-dropped", Fault::Drop, false, false, &send(), 4.5);
    r.line("may have been sent");
}

#[test]
fn the_phone_failure_line_leaves_focus_and_draft_alone() {
    let mut script = send();
    script.extend([tap(3.0, "composer"), typed(3.2, "next thought")]);
    let draft = format!("next thought\n\n{PROMPT}");
    let r = run("line-focus", Fault::Reject(2000), false, false, &script, 5.5);
    r.line("Not sent");
    assert!(r.composer_focused(), "the line took focus");
    assert_eq!(r.composer(), draft);

    script.push(tap(5.5, "failure"));
    let r = run("line-focus-dismiss", Fault::Reject(2000), false, false, &script, 6.5);
    assert!(r.element("failure").is_none());
    assert!(r.composer_focused(), "dismissing took focus");
    assert_eq!(r.composer(), draft);
}

#[test]
fn the_phone_failure_line_does_not_move_a_reader_who_scrolled_up() {
    let script = [json!({"t": 1.2, "type": "scroll", "x": 195, "y": 250, "dy": 600, "dur": 0.2}), tap(1.8, "deny-a1")];
    let position = |r: &Run| r.elements.iter()
        .find(|e| e["text"].as_str().is_some_and(|t| t.starts_with("message number")))
        .map(|e| (e["text"].clone(), e["rect"][1].clone())).expect("a message in view");
    let before = run("scroll-before", Fault::Reject(2000), true, false, &script, 3.0);
    assert!(before.element("failure").is_none());
    let after = run("scroll-after", Fault::Reject(2000), true, false, &script, 5.0);
    after.line("Reply failed");
    let last = after.elements.iter().find(|e| e["text"] == "message number 39").map(|e| e["rect"].clone());
    let composer_top = after.rect("composer-card")[1];
    assert!(last.as_ref().is_none_or(|r| r[1].as_f64().unwrap() > composer_top), "not scrolled up: {last:?}");
    // The same message, not the first mounted one: what is mounted beyond the screen may differ.
    let (message, y) = position(&before);
    let now = after.elements.iter().find(|e| e["text"] == message).map(|e| e["rect"][1].clone());
    assert_eq!(now, Some(y));
}
