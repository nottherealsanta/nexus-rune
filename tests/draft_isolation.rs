//! A composer draft belongs to its session and an answer to its question: moving between sessions
//! never carries one into the other. The script has one tree per run, so each stop is a run of the
//! journey up to that point.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

const A: &str = "draftalpha";
const B: &str = "answerbeta";
const C: &str = "bdraftgamma";

#[derive(Clone, Copy)]
struct Fake {
    question: bool,
    /// Ask B's question this long after the event stream opens, instead of having it from the start.
    ask_after: Option<u64>,
    /// Resolve B's question this long after the event stream opens.
    resolve_after: Option<u64>,
    start: &'static str,
}

const ASKING: Fake = Fake { question: true, ask_after: None, resolve_after: None, start: "s1" };

fn session(id: &str, title: &str) -> Value {
    json!({"id":id,"project_id":"p1","title":title,"agent":"build","model":"copilot/gpt-6-luna",
        "status":"idle","revision":1,"created":1.0,"updated":2.0,"archived":false,"directory":"/tmp/nexus-rune-smoke"})
}

fn question() -> Value {
    json!({"id":"q2","session_id":"s2","questions":[{"id":"why","question":"Why?","options":[]}]})
}

fn body(path: &str, fake: Fake) -> Option<String> {
    let bundle = |id: &str, title: &str| json!({"session":session(id, title),
        "messages":[{"id":format!("u-{id}"),"seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"prompt"}]}],
        "messages_more":false,"turns":[],"starting":null});
    Some(match path.split('?').next()? {
        "/api/info" => json!({"pid":1,"home":"/tmp/nexus-rune-smoke/home","version":"0.10.0","api_version":{"major":1,"minor":7}}),
        "/api/snapshot" => json!({
            "watermark":{"generation":"log_drafts","head":1,"head_cursor":"log_drafts:1","floor":0},
            "projects":[{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}],
            "sessions":[session("s1", "Session A"), session("s2", "Session B")],
            "running":[],"approvals":[],
            "questions": if fake.question && fake.ask_after.is_none() { json!([question()]) } else { json!([]) }}),
        "/api/model" => json!({"models":[{"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1050000,"efforts":["low"]}]}),
        "/api/config" => json!({"values":{},"revision":"rev1"}),
        "/api/manager" => json!({"enabled":false}),
        "/api/session/s1/open" => bundle("s1", "Session A"),
        "/api/session/s2/open" => bundle("s2", "Session B"),
        "/api/session/s1/input" | "/api/session/s2/input" => json!({"inputs":[],"held":false}),
        "/api/session/s1/context" | "/api/session/s2/context" => json!({"used":0,"window":0}),
        _ => return None,
    }.to_string())
}

fn answer(mut stream: TcpStream, fake: Fake, log: Arc<Mutex<Vec<String>>>) {
    let mut buf = [0u8; 8192];
    let mut data = Vec::new();
    while !data.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
    }
    let request = String::from_utf8_lossy(&data);
    let mut words = request.split_whitespace();
    let (method, path) = (words.next().unwrap_or("GET"), words.next().unwrap_or("/"));
    log.lock().unwrap().push(format!("{method} {path}"));
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"s\"}\n\n");
        let _ = stream.flush();
        let events = [(fake.ask_after, "question.asked", question()), (fake.resolve_after, "question.replied", json!({"id":"q2"}))];
        let mut now = 0;
        for (seq, (at, kind, data)) in events.into_iter().enumerate() {
            let Some(at) = at else { continue };
            thread::sleep(Duration::from_millis(at - now));
            now = at;
            let seq = seq + 2;
            let event = json!({"id":seq,"cursor":format!("log_drafts:{seq}"),"seq":seq,"time":3.0,"type":kind,"session_id":"s2","data":data});
            let _ = write!(stream, "event: {kind}\ndata: {event}\n\n");
            let _ = stream.flush();
        }
        thread::sleep(Duration::from_secs(30));
        return;
    }
    let (status, text) = body(path, fake).map_or(("404 Not Found", "{}".to_owned()), |b| ("200 OK", b));
    let _ = write!(stream, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}", text.len());
}

struct Run {
    elements: Vec<Value>,
    log: Vec<String>,
}

impl Run {
    fn element(&self, key: &str) -> Option<&Value> {
        self.elements.iter().find(|e| e["key"].as_str() == Some(key))
    }

    /// Everything drawn inside the composer card, after checking that its input exists.
    fn composer(&self) -> String {
        assert!(self.element("composer").is_some(), "no composer input: {:?}", self.elements.iter().filter_map(|e| e["key"].as_str().or(e["text"].as_str())).collect::<Vec<_>>());
        let card = self.element("composer-card").expect("composer card")["rect"].clone();
        let n = |v: &Value, i: usize| v[i].as_f64().unwrap_or_default();
        self.elements.iter().filter(|e| {
            let r = &e["rect"];
            n(r, 0) >= n(&card, 0) - 1.0 && n(r, 1) >= n(&card, 1) - 1.0
                && n(r, 0) <= n(&card, 0) + n(&card, 2) && n(r, 1) <= n(&card, 1) + n(&card, 3)
        }).flat_map(|e| ["text", "value", "label"].iter().filter_map(|k| e[*k].as_str()))
            .collect::<Vec<_>>().join(" | ")
    }
}

fn run(fake: Fake, size: &str, steps: &[Value], images: bool) -> Run {
    static RUN: AtomicU64 = AtomicU64::new(0);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = log.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let seen = seen.clone();
            thread::spawn(move || answer(conn, fake, seen));
        }
    });
    let dir = std::env::temp_dir().join(format!("nexus-rune-drafts-{}-{}", std::process::id(), RUN.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script: Vec<Value> = steps.iter().enumerate().map(|(i, step)| {
        let mut step = step.clone();
        step["t"] = json!(1.5 + 0.6 * i as f64);
        step
    }).collect();
    std::fs::write(dir.join("script.json"), Value::from(script).to_string()).unwrap();
    let at = format!("{}", 2.5 + 0.6 * steps.len() as f64);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
    cmd.args(["--realtime", "--at", &at, "--size", size, "--tree"]).arg(dir.join("tree.json"))
        .arg("--script").arg(dir.join("script.json"))
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", fake.start);
    if images { cmd.env("NEXUS_RUNE_IMAGES_TEST", "1"); }
    let output = cmd.output().expect("run the Rune binary");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let tree: Value = serde_json::from_slice(&std::fs::read(dir.join("tree.json")).unwrap()).unwrap();
    let log = log.lock().unwrap().clone();
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements: tree["elements"].as_array().unwrap().clone(), log }
}

fn tap(key: &str) -> Value { json!({"type":"tap","key":key}) }
fn text(text: &str) -> Value { json!({"type":"type","text":text}) }
fn wait() -> Value { json!({"type":"scroll","x":1,"y":1,"dy":0,"dur":0.1}) }

/// Run the journey up to each stop and check the composer holds exactly the markers named there.
fn check(fake: Fake, size: &str, steps: &[Value], stops: &[(usize, &[&str])]) {
    for (upto, expected) in stops {
        let r = run(fake, size, &steps[..*upto], false);
        let composer = r.composer();
        for marker in [A, B, C] {
            assert_eq!(composer.contains(marker), expected.contains(&marker),
                "after step {upto}, {marker}: {composer}");
        }
        let posts: Vec<&String> = r.log.iter().filter(|l| l.starts_with("POST /api/session/") && (l.contains("/prompt") || l.contains("/question/"))).collect();
        assert!(posts.is_empty(), "navigation posted: {posts:?}");
    }
}

#[test]
fn a_draft_does_not_reach_another_sessions_answer_field() {
    let steps = [tap("composer"), text(A), tap("s2"), tap("s1"), tap("s2"), tap("s1")];
    check(ASKING, "1200x800", &steps, &[(2, &[A]), (3, &[]), (4, &[A]), (5, &[]), (6, &[A])]);
}

#[test]
fn a_partial_answer_stays_with_its_question() {
    let steps = [tap("composer"), text(A), tap("s2"), tap("composer"), text(B), tap("s1"), tap("s2"), tap("s1")];
    check(ASKING, "1200x800", &steps, &[(5, &[B]), (6, &[A]), (7, &[B]), (8, &[A])]);
}

#[test]
fn a_question_resolved_while_away_leaves_both_drafts_alone() {
    // The event stream opens at launch; the question is resolved while the user is back in A.
    let fake = Fake { resolve_after: Some(4000), ..ASKING };
    let steps = [tap("composer"), text(A), tap("s2"), tap("s1"), wait(), wait(), wait(), wait(), wait(), tap("s2"), tap("s1")];
    check(fake, "1200x800", &steps, &[(9, &[A]), (10, &[]), (11, &[A])]);
    assert!(run(fake, "1200x800", &steps[..10], false).element("question-q2").is_none());
}

#[test]
fn a_question_resolved_while_viewed_shows_that_sessions_own_draft() {
    let fake = Fake { resolve_after: Some(6500), ..ASKING };
    let steps = [tap("composer"), text(A), tap("s2"), tap("composer"), text(B), wait(), wait(), wait(), wait(), wait(), tap("s1"), tap("s2")];
    check(fake, "1200x800", &steps, &[(5, &[B]), (10, &[]), (11, &[A]), (12, &[])]);
    assert!(run(fake, "1200x800", &steps[..5], false).element("question-q2").is_some());
    assert!(run(fake, "1200x800", &steps[..10], false).element("question-q2").is_none());
}

#[test]
fn the_waiting_notice_keeps_drafts_apart() {
    let steps = [tap("composer"), text(A), tap("waiting-elsewhere"), tap("s1"), tap("waiting-elsewhere")];
    check(ASKING, "1200x800", &steps, &[(3, &[]), (4, &[A]), (5, &[])]);
    let r = run(ASKING, "1200x800", &steps[..3], false);
    assert!(r.element("question-q2").is_some(), "the notice did not open B");
}

#[test]
fn drafts_stay_apart_without_a_question() {
    let fake = Fake { question: false, ..ASKING };
    let steps = [tap("composer"), text(A), tap("s2"), tap("composer"), text(B), tap("s1"), tap("s2")];
    check(fake, "1200x800", &steps, &[(3, &[]), (5, &[B]), (6, &[A]), (7, &[B])]);
}

#[test]
fn an_attached_image_stays_with_its_draft() {
    let has_image = |r: &Run| r.composer().contains("Image A");
    let steps = [wait(), tap("s2"), tap("s1"), tap("s2"), tap("s1")];
    for (upto, expected) in [(1, true), (2, false), (3, true), (4, false), (5, true)] {
        let r = run(ASKING, "1200x800", &steps[..upto], true);
        assert_eq!(has_image(&r), expected, "after step {upto}: {}", r.composer());
    }
}

fn command(title: &str) -> [Value; 3] {
    [json!({"type":"key","name":"p","cmd":true,"shift":true}), text(title), json!({"type":"key","name":"Enter"})]
}

/// B gets its own draft, then its question arrives and gets a partial answer.
fn drafted_then_asked() -> Vec<Value> {
    vec![tap("composer"), text(C), wait(), wait(), wait(), tap("composer"), text(B)]
}

/// Leave B with `away`, return to it, then let the question resolve.
fn leave_and_return(size: &str, mut steps: Vec<Value>, away: &[Value], ask: u64, resolve: u64) {
    let fake = Fake { ask_after: Some(ask), resolve_after: Some(resolve), start: "s2", ..ASKING };
    let asked = steps.len();
    steps.extend_from_slice(away);
    let left = steps.len();
    // The phone has no sidebar: its way back goes through the session list.
    // From the new-session sheet that is a tap above the sheet.
    if size.starts_with("390") {
        steps.push(json!({"type":"tap","x":195,"y":20}));
        steps.push(tap("open"));
    } else { steps.push(tap("s2")); }
    let back = steps.len();
    while (1900 + 600 * steps.len() as u64) < resolve + 1000 { steps.push(wait()); }
    check(fake, size, &steps, &[(asked, &[B]), (left, &[]), (back, &[B]), (steps.len(), &[C])]);
    assert!(run(fake, size, &steps[..left], false).element("question-q2").is_none());
    assert!(run(fake, size, &steps[..back], false).element("question-q2").is_some());
}

#[test]
fn a_new_session_takes_neither_the_answer_nor_the_parked_draft() {
    leave_and_return("1200x800", drafted_then_asked(), &command("New session"), 3000, 14000);
}

#[test]
fn an_existing_new_session_tab_takes_neither() {
    let mut steps = command("New session").to_vec();
    steps.push(tap("s2"));
    steps.extend(drafted_then_asked());
    leave_and_return("1200x800", steps.clone(), &command("New session"), 5500, 16000);
    leave_and_return("1200x800", steps, &command("Close tab"), 5500, 16000);
}

#[test]
fn closing_the_only_tab_leaves_both_with_their_owners() {
    leave_and_return("1200x800", drafted_then_asked(), &command("Close tab"), 3000, 14000);
}

#[test]
fn a_phone_new_session_takes_neither() {
    leave_and_return("390x844", drafted_then_asked(), &[tap("back"), tap("phone-new")], 3000, 14000);
}

#[test]
fn a_phone_round_trip_keeps_drafts_apart() {
    // The waiting session is the first in the list; its title line opens it.
    let steps = [tap("composer"), text(A), tap("back"), tap("open"), tap("back"), tap("s1")];
    check(ASKING, "390x844", &steps, &[(2, &[A]), (4, &[]), (6, &[A])]);
}
