//! Rune interaction checks: picker dismissal, the passage anchor, releasing over the wrong target
//! and late reads. The built binary runs against a fake Core at 1200x800. A run has one tree (its
//! last frame), so a journey with stops is one run per prefix of it.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// A response is withheld until the log has `after`, then for `then` more milliseconds.
#[derive(Clone, Copy)]
struct Hold {
    path: &'static str,
    after: &'static str,
    then: u64,
}

#[derive(Clone, Default)]
struct Fake {
    sessions: Vec<Value>,
    approvals: Vec<Value>,
    holds: Vec<Hold>,
    /// Published this many milliseconds after the event stream opens.
    events: Vec<(u64, &'static str, Value)>,
    /// `s1` has a long conversation with tool groups and an older page.
    long: bool,
    /// Tool groups start expanded (timeline detail `high`).
    expanded: bool,
    older: Older,
    /// Keep what `PATCH /api/config` saves, for the runs of the same `Fake` to come (a restart).
    /// Off elsewhere: each prefix of a journey has to start from the same settings.
    persists: bool,
    /// Phone width, where the client draws its cut-down shell.
    phone: bool,
    saved: Arc<Mutex<serde_json::Map<String, Value>>>,
}

/// How Core answers the request for the older page.
#[derive(Clone, Copy, Debug, Default)]
enum Older {
    #[default]
    Page,
    Pending,
    Failed,
}

#[derive(Default)]
struct Log {
    lines: Mutex<Vec<String>>,
    changed: Condvar,
}

impl Log {
    fn push(&self, line: String) {
        self.lines.lock().unwrap().push(line);
        self.changed.notify_all();
    }

    fn wait_for(&self, part: &str) {
        let until = Instant::now() + Duration::from_secs(20);
        let mut lines = self.lines.lock().unwrap();
        while !lines.iter().any(|l| l.contains(part)) && Instant::now() < until {
            lines = self.changed.wait_timeout(lines, Duration::from_millis(100)).unwrap().0;
        }
    }
}

fn session(id: &str, title: &str, updated: f64) -> Value {
    json!({"id":id,"project_id":"p1","title":title,"agent":"build","model":"copilot/gpt-6-luna","status":"idle",
        "revision":1,"created":1.0,"updated":updated,"archived":false,"directory":"/tmp/nexus-rune-checks"})
}

fn message(id: String, seq: usize, role: &str, parts: Value) -> Value {
    json!({"id":id,"seq":seq,"role":role,"created":seq as f64,"parts":parts})
}

fn words(text: String) -> Value {
    json!([{"type":"text","text":text}])
}

/// Exchange `n`: a prompt, two reads and a reply.
fn exchange(n: usize) -> Vec<Value> {
    let seq = 4 * n;
    let calls: Vec<Value> = (0..2).map(|c| json!({"type":"tool_call","id":format!("c{n}-{c}"),"name":"read",
        "arguments":json!({"path":format!("notes-{n}-{c}.txt")}).to_string()})).collect();
    let results: Vec<Value> = (0..2).map(|c| json!({"type":"tool_result","call_id":format!("c{n}-{c}"),"output":"ok","is_error":false})).collect();
    vec![
        message(format!("u{n}"), seq, "user", words(format!("Question {n}"))),
        message(format!("a{n}"), seq + 1, "assistant", Value::from(calls)),
        message(format!("t{n}"), seq + 2, "tool", Value::from(results)),
        message(format!("r{n}"), seq + 3, "assistant", words(format!("Passage {n}. This paragraph stays put."))),
    ]
}

fn respond(path: &str, fake: &Fake) -> Option<Value> {
    let route = path.split('?').next().unwrap_or(path);
    Some(match route {
        "/api/info" => json!({"pid":1,"home":"/tmp/nexus-rune-checks/home","version":"0.10.0","api_version":{"major":1,"minor":7}}),
        "/api/snapshot" => json!({
            "watermark":{"generation":"log_checks","head":1,"head_cursor":"log_checks:1","floor":0},
            "projects":[{"id":"p1","name":"checks","path":"/tmp/nexus-rune-checks","position":0,"status":"current","created":1.0}],
            "sessions":fake.sessions,"running":[],"approvals":fake.approvals,"questions":[]}),
        "/api/model" => json!({"models":[
            {"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1000000,"efforts":["low","high"]},
            {"ref":"claude/opus-5.5","name":"Claude Opus 5.5","context":200000,"efforts":["low","high"]}]}),
        "/api/config" => {
            let mut ui = json!({"detail":if fake.expanded { "high" } else { "medium" }});
            for (path, value) in fake.saved.lock().unwrap().iter() {
                if let Some(name) = path.strip_prefix("ui.") { ui[name] = value.clone(); }
            }
            json!({"values":{"ui":ui},"revision":"r1"})
        }
        "/api/manager" => json!({"enabled":false}),
        "/api/project/p1/worktrees" => json!({"worktrees":[{"path":"/tmp/nexus-rune-checks","branch":"main","main":true}]}),
        "/api/project/p1/files/search" => {
            let narrow = path.contains("q=ab&");
            json!({"paths":[if narrow { "src/fresh_ab.rs" } else { "src/stale_a.rs" }]})
        }
        "/api/session/s1/model" => {
            let mut row = fake.sessions[0].clone();
            row["model"] = json!("claude/opus-5.5");
            row["revision"] = json!(2);
            row
        }
        _ => {
            let (id, rest) = route.strip_prefix("/api/session/")?.split_once('/')?;
            let row = fake.sessions.iter().find(|s| s["id"] == id)?;
            match rest {
                "open" => {
                    let messages = if fake.long && id == "s1" {
                        (10..22).flat_map(exchange).collect()
                    } else {
                        vec![message(format!("u-{id}"), 1, "user", words(format!("history of {id}")))]
                    };
                    json!({"session":row,"messages":messages,"messages_more":fake.long && id == "s1","turns":[],"starting":null})
                }
                "message" => match fake.older {
                    Older::Failed => return None,
                    _ => json!({"messages":(4..10).flat_map(exchange).collect::<Vec<_>>(),"more":false,"turns":[]}),
                },
                "context" => json!({"used":0,"window":0}),
                "input" => json!({"inputs":[],"held":false}),
                "switch-cost" => json!({}),
                _ => return None,
            }
        }
    })
}

fn serve(mut stream: TcpStream, fake: Arc<Fake>, log: Arc<Log>) {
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
    let mut first = head.split_whitespace();
    let method = first.next().unwrap_or_default();
    let path = first.next().unwrap_or_default();
    log.push(format!("{method} {path} {body}"));
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"s\"}\n\n");
        let mut now = 0;
        for (i, (at, kind, data)) in fake.events.iter().enumerate() {
            thread::sleep(Duration::from_millis(at - now));
            now = *at;
            let seq = i + 2;
            let id = data.get("session_id").or_else(|| data.get("id")).cloned().unwrap_or_default();
            let event = json!({"id":seq,"cursor":format!("log_checks:{seq}"),"seq":seq,"time":3.0,"type":kind,"session_id":id,"data":data});
            let _ = write!(stream, "event: {kind}\ndata: {event}\n\n");
            let _ = stream.flush();
            log.push(format!("event {kind}"));
        }
        thread::sleep(Duration::from_secs(30));
        return;
    }
    if matches!(fake.older, Older::Pending) && path.contains("/message?") {
        thread::sleep(Duration::from_secs(30));
        return;
    }
    if let Some(hold) = fake.holds.iter().find(|h| path.contains(h.path)) {
        log.wait_for(hold.after);
        thread::sleep(Duration::from_millis(hold.then));
    }
    if fake.persists && method == "PATCH" && path == "/api/config" {
        if let Some(set) = serde_json::from_str::<Value>(&body).ok().and_then(|b| b["set"].as_object().cloned()) {
            fake.saved.lock().unwrap().extend(set);
        }
    }
    let (status, text) = respond(path, &fake).map_or(("404 Not Found", "{}".to_owned()), |b| ("200 OK", b.to_string()));
    let _ = write!(stream, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}", text.len());
    let _ = stream.flush();
    log.push(format!("sent {path}"));
}

struct Run {
    elements: Vec<Value>,
    log: Vec<String>,
}

impl Run {
    fn find(&self, key: &str) -> Option<&Value> {
        self.elements.iter().find(|e| e["key"].as_str() == Some(key))
    }

    /// The element, which must exist and show on screen.
    fn visible(&self, key: &str) -> &Value {
        let e = self.find(key).unwrap_or_else(|| panic!("no element {key}: {:?}", self.keys()));
        let r = rect(e);
        assert!(r[2] > 0.0 && r[3] > 0.0 && r[0] < 1200.0 && r[1] < 800.0 && r[0] + r[2] > 0.0 && r[1] + r[3] > 0.0, "{key} is off screen: {e}");
        e
    }

    fn keys(&self) -> Vec<&str> {
        self.elements.iter().filter_map(|e| e["key"].as_str()).collect()
    }

    fn texts(&self) -> String {
        self.elements.iter().flat_map(|e| ["text", "value"].iter().filter_map(|k| e[*k].as_str())).collect::<Vec<_>>().join(" | ")
    }

    fn posts(&self) -> Vec<&String> {
        self.log.iter().filter(|l| ["POST ", "PATCH ", "PUT ", "DELETE "].iter().any(|m| l.starts_with(m)) && !l.contains("/seen") && !l.contains("/api/wake")).collect()
    }

    fn at(&self, part: &str) -> usize {
        self.log.iter().position(|l| l.contains(part)).unwrap_or_else(|| panic!("no {part} in {:#?}", self.log))
    }
}

fn rect(e: &Value) -> [f64; 4] {
    std::array::from_fn(|i| e["rect"][i].as_f64().unwrap_or_default())
}

/// Steps without a `t` run 0.6 s after the one before; the frame is taken `tail` after the last.
fn run(fake: &Fake, steps: &[Value], tail: f64) -> Run {
    static RUN: AtomicU64 = AtomicU64::new(0);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Arc<Log> = Arc::default();
    let size = if fake.phone { "390x844" } else { "1200x800" };
    let (fake, seen) = (Arc::new(fake.clone()), log.clone());
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let (fake, seen) = (fake.clone(), seen.clone());
            thread::spawn(move || serve(conn, fake, seen));
        }
    });
    let dir = std::env::temp_dir().join(format!("nexus-rune-checks-{}-{}", std::process::id(), RUN.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut t = 0.9;
    let script: Vec<Value> = steps.iter().map(|step| {
        let mut step = step.clone();
        t = step["t"].as_f64().unwrap_or(t + 0.6);
        step["t"] = json!(t);
        step
    }).collect();
    std::fs::write(dir.join("script.json"), Value::from(script).to_string()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--size", size, "--at", &(t + tail).to_string(), "--tree"]).arg(dir.join("tree.json"))
        .arg("--script").arg(dir.join("script.json"))
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1")
        .output().expect("run the Rune binary");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let tree: Value = serde_json::from_slice(&std::fs::read(dir.join("tree.json")).unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let log = log.lines.lock().unwrap().clone();
    Run { elements: tree["elements"].as_array().unwrap().clone(), log }
}

fn tap(key: &str) -> Value { json!({"type":"tap","key":key,"wait_s":10}) }
fn text(text: &str) -> Value { json!({"type":"type","text":text}) }
fn key(name: &str) -> Value { json!({"type":"key","name":name}) }

fn plain() -> Fake {
    Fake { sessions: vec![session("s1", "Session one", 30.0), session("s2", "Session two", 20.0), session("s3", "Session three", 10.0)], ..Fake::default() }
}

fn open_picker() -> Value { json!({"type":"key","name":"m","cmd":true,"shift":true}) }
fn wheel(dy: f64) -> Value { json!({"type":"wheel","x":700,"y":350,"dy":dy}) }
fn pointer(kind: &str, at: (f64, f64)) -> Value { json!({"type":kind,"x":at.0,"y":at.1}) }
/// Alt+D cycles detail from the timeline; in the composer it is a text editing key.
fn focus_timeline() -> Value { json!({"focus_key":"timeline","t":1.5}) }
fn detail_key() -> Value { json!({"type":"key","name":"d","alt":true}) }
fn center(e: &Value) -> (f64, f64) {
    let r = rect(e);
    (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0)
}

impl Run {
    fn composer_value(&self) -> String {
        self.visible("composer");
        self.under("/composer/")
    }

    /// The text drawn by the descendants of a path segment.
    fn under(&self, segment: &str) -> String {
        self.elements.iter().filter(|e| e["path"].as_str().is_some_and(|p| p.contains(segment)))
            .flat_map(|e| ["text", "value"].iter().filter_map(|k| e[*k].as_str())).collect::<Vec<_>>().join(" ")
    }

    fn focused(&self) -> Vec<&str> {
        self.elements.iter().filter(|e| e["focused"] == true).filter_map(|e| e["path"].as_str()).collect()
    }

    fn assert_focus(&self, segment: &str) {
        let focused = self.focused();
        assert!(focused.len() == 1 && focused[0].contains(segment), "focus should be in {segment}: {focused:?}");
    }

    /// Requests that change session or workspace state; presence and view reports do not.
    fn writes(&self) -> Vec<&String> {
        self.posts().into_iter().filter(|l| !["/api/presence", "/api/client/", "/api/browser/client"].iter().any(|p| l.contains(p))).collect()
    }
}

// ------------------------------------------------------------------------------- 1. picker dismissal

fn drafted_picker() -> Vec<Value> {
    vec![tap("composer"), text("keep"), open_picker(), key("ArrowDown")]
}

#[test]
fn escape_leaves_the_model_and_returns_focus_to_the_composer() {
    let open = run(&plain(), &drafted_picker(), 0.8);
    open.visible("picker");
    open.visible("item-claude/opus-5.5");
    open.assert_focus("/picker-input/");

    let mut steps = drafted_picker();
    steps.push(key("Escape"));
    let cancelled = run(&plain(), &steps, 0.8);
    assert!(cancelled.find("picker").is_none(), "Escape left the picker open");
    // Opened from the composer by keyboard, so the composer is the control focus returns to.
    cancelled.assert_focus("/composer/");
    assert_eq!(cancelled.composer_value(), "keep");

    steps.push(text("z"));
    let typed = run(&plain(), &steps, 0.8);
    assert!(typed.find("picker").is_none() && typed.find("picker-input").is_none());
    assert_eq!(typed.composer_value(), "keepz");
    typed.visible("model");
    assert!(typed.under("/selectors/model/").contains("GPT-6 Luna"), "{}", typed.under("/selectors/model/"));
    assert!(typed.writes().is_empty(), "cancel wrote: {:?}", typed.writes());
    assert!(!typed.log.iter().any(|l| l.contains("switch-cost")), "cancel started a switch");
}

#[test]
fn choosing_a_model_changes_only_the_model() {
    let before = run(&plain(), &[tap("composer"), text("keep")], 0.8);
    let mut steps = drafted_picker();
    steps.push(key("Enter"));
    let after = run(&plain(), &steps, 1.5);
    assert!(after.find("picker").is_none(), "the picker stayed open");
    let writes = after.writes();
    assert_eq!(writes.len(), 1, "{writes:?}");
    let (request, body) = writes[0].split_at(writes[0].find('{').expect("a body"));
    assert_eq!(request.trim(), "POST /api/session/s1/model");
    assert_eq!(serde_json::from_str::<Value>(body).unwrap(), json!({"model":"claude/opus-5.5","expected_revision":1}));
    for r in [&before, &after] {
        r.visible("model");
        r.visible("effort");
    }
    assert!(after.under("/selectors/model/").contains("Claude Opus 5.5"), "{}", after.under("/selectors/model/"));
    for chip in ["/selectors/agent", "/selectors/effort/"] {
        assert!(!before.under(chip).is_empty(), "no text in {chip}");
        assert_eq!(before.under(chip), after.under(chip), "{chip} changed");
    }
    assert_eq!(after.composer_value(), "keep");
    after.assert_focus("/composer/");
}

// ---------------------------------------------------------------------------------- 2. passage anchor

/// Scroll to the oldest loaded message, back down by `below` points, and expand its tool group.
fn expanded_near_top(below: f64) -> Vec<Value> {
    let mut steps = vec![wheel(20000.0)];
    if below > 0.0 { steps.push(wheel(-below)); }
    steps.push(tap("group:tool:c10-0:toggle"));
    steps
}

fn passage_y(r: &Run) -> f64 {
    rect(r.visible("r10-0"))[1]
}

/// The older page lands above the expanded group; the passage must not move.
fn load_older_above(fake: &Fake, steps: &mut Vec<Value>) -> Run {
    let expanded = run(fake, steps, 1.5);
    let toggle = rect(expanded.visible("group:tool:c10-0:toggle"));
    expanded.visible("load-older");
    let start = passage_y(&expanded);
    assert!(toggle[1] < start);

    steps.push(tap("load-older"));
    let loaded = run(fake, steps, 1.5);
    loaded.at("/api/session/s1/message?");
    assert!(loaded.find("u9").is_some(), "the older page did not arrive: {:?}", loaded.keys());
    let after = passage_y(&loaded);
    assert!((after - start).abs() < 1.0, "older history moved the passage: {start} -> {after}");
    loaded
}

#[test]
fn a_passage_below_an_expanded_group_stays_put_when_history_loads() {
    // 20 points down, so the viewport has room to compensate above (see the very-top test below).
    load_older_above(&Fake { long: true, expanded: true, ..plain() }, &mut vec![wheel(20000.0), wheel(-20.0)]);
}

/// Scrolled up, through every step of the detail cycle twice: high, low (collapse), medium, high
/// (expand). The first passage in view is held: a reply just under the pinned prompt, then a
/// prompt with its group and reply below it.
#[test]
fn a_passage_stays_put_through_the_detail_cycle() {
    for (below_top, passage) in [(28.0, "r11-0"), (200.0, "u11")] {
        let fake = Fake { long: true, expanded: true, ..plain() };
        let mut steps = vec![wheel(20000.0), wheel(-20.0)];
        let loaded = load_older_above(&fake, &mut steps);
        let height = |r: &Run| rect(r.find("group:tool:c10-0").expect("the group"))[3];

        // Read on until that group is above the view, so nothing in sight is what was activated.
        let top = rect(loaded.visible("timeline"))[1];
        steps.push(wheel(top + below_top - rect(loaded.find("r11-0").expect("the next passage"))[1]));
        let reading = run(&fake, &steps, 1.5);
        let group = rect(reading.find("group:tool:c10-0").expect("the group"));
        assert!(group[1] + group[3] <= top, "the group is still in view: {group:?}");
        let before = rect(reading.visible(passage))[1];
        let mut heights = vec![height(&reading)];
        for step in 1..=6 {
            steps.push(json!({"type":"key","name":"d","alt":true}));
            let r = run(&fake, &steps, 1.5);
            heights.push(height(&r));
            let after = rect(r.visible(passage))[1];
            assert!((after - before).abs() < 1.0, "step {step} from {below_top} moved {passage}: {before} -> {after}");
        }
        assert!(heights[1] + 20.0 < heights[0] && heights[3] > heights[2] + 20.0, "the group did not collapse and expand: {heights:?}");
    }
}

#[test]
fn a_reader_at_the_bottom_stays_there_through_the_detail_cycle() {
    let fake = Fake { long: true, expanded: true, ..plain() };
    let mut steps = vec![focus_timeline()];
    let start = run(&fake, &steps, 1.5);
    start.assert_focus("/timeline");
    let end = |r: &Run| {
        let e = rect(r.visible("r21-0"));
        e[1] + e[3]
    };
    let before = end(&start);
    let height = |r: &Run| rect(r.visible("group:tool:c21-0"))[3];
    let mut heights = vec![height(&start)];
    for step in 1..=3 {
        steps.push(detail_key());
        let r = run(&fake, &steps, 1.5);
        heights.push(height(&r));
        assert!((end(&r) - before).abs() < 1.0, "step {step} left the bottom: {before} -> {}", end(&r));
    }
    assert!(heights[1] + 20.0 < heights[0] && heights[3] > heights[2] + 20.0, "the detail level did not cycle: {heights:?}");
}

/// Clicking the toggle holds the toggle under the pointer, so what is below it closes up.
#[test]
fn collapsing_a_group_by_its_toggle_holds_the_toggle() {
    let fake = Fake { long: true, ..plain() };
    let mut steps = expanded_near_top(20.0);
    let expanded = run(&fake, &steps, 1.5);
    let before = rect(expanded.visible("group:tool:c10-0:toggle"))[1];
    steps.push(tap("group:tool:c10-0:toggle"));
    let collapsed = run(&fake, &steps, 1.5);
    let height = |r: &Run| rect(r.visible("group:tool:c10-0"))[3];
    assert!(height(&collapsed) + 20.0 < height(&expanded), "the group did not collapse");
    let after = rect(collapsed.visible("group:tool:c10-0:toggle"))[1];
    assert!((after - before).abs() < 1.0, "the toggle moved: {before} -> {after}");
}

#[test]
fn a_passage_stays_put_when_history_loads_at_the_very_top() {
    load_older_above(&Fake { long: true, ..plain() }, &mut expanded_near_top(0.0));
}

/// The Load older row while its request is pending and after it failed. The row going away with the
/// last page is the test above (`more` is false there).
#[test]
fn the_load_older_row_does_not_move_the_passage_in_any_state() {
    for older in [Older::Pending, Older::Failed] {
        let fake = Fake { long: true, older, ..plain() };
        let mut steps = expanded_near_top(0.0);
        let idle = run(&fake, &steps, 1.5);
        idle.visible("load-older");
        let start = passage_y(&idle);
        steps.push(tap("load-older"));
        let r = run(&fake, &steps, 1.5);
        r.at("GET /api/session/s1/message?");
        match older {
            Older::Pending => assert!(r.texts().contains("Loading older messages"), "{}", r.texts()),
            _ => assert!(r.find("load-older").is_some() && r.texts().contains("Older messages failed"), "{}", r.texts()),
        }
        let after = passage_y(&r);
        assert!((after - start).abs() < 1.0, "{older:?} moved the passage: {start} -> {after}");
    }
}

#[test]
fn a_reader_at_the_bottom_follows_live_output() {
    let reply: String = (0..6).map(|n| format!("Live line {n}.")).collect::<Vec<_>>().join("\n\n");
    let mut live = message("live".into(), 200, "assistant", words(reply));
    live["session_id"] = json!("s1");
    let quiet = Fake { long: true, ..plain() };
    let fake = Fake { events: vec![(2500, "message.added", live)], ..quiet.clone() };
    let before = run(&quiet, &[], 4.0);
    let passage = rect(before.visible("r21-0"));
    assert!(!before.texts().contains("Live line"));
    let after = run(&fake, &[], 4.0);
    after.at("event message.added");
    let view = rect(after.visible("timeline"));
    let last = after.elements.iter().find(|e| e["text"].as_str() == Some("Live line 5.")).unwrap_or_else(|| panic!("{}", after.texts()));
    let r = rect(last);
    assert!(r[1] >= view[1] && r[1] + r[3] <= view[1] + view[3], "the last live line is out of view: {r:?} in {view:?}");
    assert!(after.find("r21-0").is_none_or(|e| rect(e)[1] < passage[1] - 20.0), "the timeline did not move");
}

#[test]
fn the_cycled_detail_level_survives_a_restart() {
    let fake = Fake { long: true, persists: true, ..plain() };
    let expanded = |r: &Run| {
        r.visible("group:tool:c21-0");
        r.find("tool:c21-0").is_some()
    };
    let first = run(&fake, &[focus_timeline(), detail_key()], 1.5);
    assert!(expanded(&first), "medium did not cycle to high");
    first.at("PATCH /api/config");
    assert!(expanded(&run(&fake, &[], 3.0)), "the restart lost the level; saved {:?}", fake.saved.lock().unwrap());
}

// ------------------------------------------------------------------------------------ 3. wrong target

/// A live message lands while the picker is open, then the pointer goes from `from` to `to`.
fn drag_from_picker(from: (f64, f64), to: (f64, f64)) -> (Fake, Vec<Value>) {
    let mut live = message("live".into(), 200, "assistant", words("Live line.".into()));
    live["session_id"] = json!("s1");
    let fake = Fake { long: true, events: vec![(1500, "message.added", live)], ..plain() };
    let mut down = pointer("down", from);
    down["t"] = json!(3.5);
    let steps = vec![tap("composer"), open_picker(), down, pointer("move", to), pointer("up", to)];
    (fake, steps)
}

#[test]
fn a_release_outside_the_picker_fires_nothing_underneath() {
    let (fake, steps) = drag_from_picker((0.0, 0.0), (0.0, 0.0));
    let open = run(&fake, &steps[..2], 2.5);
    open.visible("picker");
    open.at("event message.added");
    let card = rect(open.visible("picker"));
    let inside = [center(open.visible("picker-search")), center(open.visible("item-claude/opus-5.5"))];
    // The lowest tool group toggle that the picker does not cover.
    let target = open.elements.iter()
        .filter(|e| e["key"].as_str().is_some_and(|k| k.starts_with("group:tool:") && k.ends_with(":toggle")))
        .filter(|e| rect(e)[1] > 200.0 && rect(e)[1] + rect(e)[3] < card[1])
        .max_by(|a, b| rect(a)[1].total_cmp(&rect(b)[1])).expect("a toggle above the picker");
    let (name, outside) = (target["key"].as_str().unwrap(), center(target));
    let closed = run(&fake, &[], 4.0);
    let height = |r: &Run| rect(r.visible(&name.replace(":toggle", "")))[3];
    // The point does activate that toggle on an ordinary click.
    let clicked = run(&fake, &[json!({"type":"tap","x":outside.0,"y":outside.1,"t":3.0})], 1.5);
    assert!(height(&clicked) > height(&closed) + 20.0, "the control click did not expand {name}");

    for from in inside {
        let (fake, steps) = drag_from_picker(from, outside);
        let r = run(&fake, &steps, 1.5);
        assert_eq!(height(&r), height(&closed), "releasing from {from:?} expanded {name}");
        assert!(r.writes().is_empty(), "releasing from {from:?} wrote: {:?}", r.writes());
        assert!(!r.log.iter().any(|l| l.contains("switch-cost")), "releasing from {from:?} chose a model");
        assert!(r.under("/selectors/model/").contains("GPT-6 Luna"));
    }
}

fn waiting() -> Fake {
    let approval = |s: &str| json!({"id":format!("p-{s}"),"session_id":s,"call_id":format!("call-{s}"),"tool":"bash","args":{"command":"ls"}});
    Fake { approvals: vec![approval("s2"), approval("s3")], ..plain() }
}

#[test]
fn a_reorder_between_press_and_release_opens_no_other_session() {
    let still = run(&waiting(), &[], 2.0);
    let at = center(still.visible("s2"));
    assert!(rect(still.visible("s2"))[1] < rect(still.visible("s3"))[1]);
    let clicked = run(&waiting(), &[json!({"type":"tap","x":at.0,"y":at.1,"t":2.0})], 1.5);
    clicked.at("GET /api/session/s2/open");

    let mut raised = session("s3", "Session three", 40.0);
    raised["revision"] = json!(2);
    raised["last_user_message_at"] = json!(40.0);
    let fake = Fake { events: vec![(4000, "session.updated", raised)], ..waiting() };
    let mut down = pointer("down", at);
    down["t"] = json!(2.0);
    let mut up = pointer("up", at);
    up["t"] = json!(6.0);
    let r = run(&fake, &[down, up], 1.5);
    r.at("event session.updated");
    assert!(rect(r.visible("s3"))[1] < rect(r.visible("s2"))[1], "the list did not reorder");
    let s3 = rect(r.visible("s3"));
    assert!(at.1 > s3[1] && at.0 > s3[0], "the release point is not on a row: {at:?} {s3:?}");
    assert!(!r.log.iter().any(|l| l.contains("/api/session/s3/open")), "opened the session that moved under the pointer: {:#?}", r.log);
    assert!(r.writes().is_empty(), "{:?}", r.writes());
}

// ------------------------------------------------------------------------------------- 4. stale reads

const SEARCH_A: &str = "/api/project/p1/files/search?q=a&";
const SEARCH_AB: &str = "/api/project/p1/files/search?q=ab&";

fn search() -> Vec<Value> {
    vec![json!({"type":"key","name":"p","cmd":true}), text("a"), text("b")]
}

fn assert_newest_search(r: &Run) {
    r.visible("quick-open-dialog");
    r.visible("quick-open-row:src/fresh_ab.rs");
    assert!(r.find("quick-open-row:src/stale_a.rs").is_none(), "the old result replaced the list");
    r.assert_focus("/quick-open-input/");
    assert_eq!(r.under("/quick-open-input/"), "ab");
}

#[test]
fn a_late_search_reply_does_not_replace_the_newer_list() {
    let fake = Fake { holds: vec![Hold { path: SEARCH_A, after: "sent /api/project/p1/files/search?q=ab&", then: 500 }], ..plain() };
    let r = run(&fake, &search(), 2.5);
    assert!(r.at(&format!("sent {SEARCH_AB}")) < r.at(&format!("sent {SEARCH_A}")));
    assert_newest_search(&r);
}

#[test]
fn an_old_search_reply_that_arrives_first_is_not_shown() {
    let a = Hold { path: SEARCH_A, after: "GET /api/project/p1/files/search?q=ab&", then: 100 };
    let never = Hold { path: SEARCH_AB, after: "never", then: 0 };
    let pending = run(&Fake { holds: vec![a, never], ..plain() }, &search(), 2.5);
    pending.at(&format!("sent {SEARCH_A}"));
    pending.visible("quick-open-dialog");
    assert!(pending.find("quick-open-row:src/stale_a.rs").is_none(), "the old result shows for the new query");

    let b = Hold { path: SEARCH_AB, after: "sent /api/project/p1/files/search?q=a&", then: 500 };
    let r = run(&Fake { holds: vec![a, b], ..plain() }, &search(), 2.5);
    assert!(r.at(&format!("sent {SEARCH_A}")) < r.at(&format!("sent {SEARCH_AB}")));
    assert_newest_search(&r);
}

fn assert_session_three(r: &Run) {
    r.visible("timeline");
    r.visible("user-text:u-s3");
    assert!(r.find("user-text:u-s2").is_none() && !r.texts().contains("history of s2"), "{}", r.texts());
    r.assert_focus("/composer/");
    assert_eq!(r.composer_value(), "typed");
    assert!(r.writes().is_empty(), "{:?}", r.writes());
}

/// Open session two, then three, and type once both replies are in.
fn switch() -> Vec<Value> {
    let mut typed = text("typed");
    typed["t"] = json!(4.5);
    vec![tap("s2"), tap("s3"), typed]
}

#[test]
fn a_late_session_load_does_not_replace_the_newer_session() {
    let fake = Fake { holds: vec![Hold { path: "/api/session/s2/open", after: "sent /api/session/s3/open", then: 500 }], ..plain() };
    let r = run(&fake, &switch(), 1.0);
    assert!(r.at("sent /api/session/s3/open") < r.at("sent /api/session/s2/open"));
    assert_session_three(&r);
}

#[test]
fn an_old_session_load_that_arrives_first_is_not_shown() {
    let a = Hold { path: "/api/session/s2/open", after: "GET /api/session/s3/open", then: 100 };
    let never = Hold { path: "/api/session/s3/open", after: "never", then: 0 };
    let pending = run(&Fake { holds: vec![a, never], ..plain() }, &switch()[..2], 2.0);
    pending.at("sent /api/session/s2/open");
    pending.visible("timeline");
    assert!(!pending.texts().contains("history of s2"), "{}", pending.texts());

    let b = Hold { path: "/api/session/s3/open", after: "sent /api/session/s2/open", then: 500 };
    let r = run(&Fake { holds: vec![a, b], ..plain() }, &switch(), 1.0);
    assert!(r.at("sent /api/session/s2/open") < r.at("sent /api/session/s3/open"));
    assert_session_three(&r);
}

// ------------------------------------------------------------------------------------------- 5. phone
// The finger checks (wrong-target releases, arriving cards) are in `src/phone_checks.rs`.

fn phone_wheel(dy: f64) -> Value { json!({"type":"wheel","x":200,"y":350,"dy":dy}) }

#[test]
fn a_phone_passage_stays_put_when_history_loads_beside_a_live_update() {
    let mut live = message("live".into(), 200, "assistant", words("Live line.".into()));
    live["session_id"] = json!("s1");
    let quiet = Fake { long: true, phone: true, ..plain() };
    let mut steps = vec![phone_wheel(20000.0), phone_wheel(-20.0)];
    let idle = run(&quiet, &steps, 1.5);
    idle.visible("load-older");
    let start = passage_y(&idle);

    steps.push(tap("load-older"));
    // The update lands as the older page is asked for.
        let fake = Fake { events: vec![(2000, "message.added", live)], ..quiet };
    let r = run(&fake, &steps, 2.5);
    r.at("event message.added");
    r.at("/api/session/s1/message?");
    assert!(r.find("u9").is_some(), "the older page did not arrive: {:?}", r.keys());
    let after = passage_y(&r);
    assert!((after - start).abs() <= 1.0, "the passage moved: {start} -> {after}");
    // Rows far below the reader are not built, so the update shows once they go down to it.
    steps.push(phone_wheel(-20000.0));
    let down = run(&fake, &steps, 3.5);
    assert!(down.texts().contains("Live line."), "the live update is missing: {}", down.texts());
}

/// The phone draws live deltas on the next frame; the last one of a burst must still be drawn.
#[test]
fn a_phone_burst_of_deltas_is_shown_in_full() {
    let events = (0..40).map(|i| (1500, "text_delta", json!({"session_id":"s1","text":format!("tok{i} ")}))).collect();
    let fake = Fake { phone: true, events, ..plain() };
    let r = run(&fake, &[], 3.0);
    let all = (0..40).map(|i| format!("tok{i}")).collect::<Vec<_>>().join(" ");
    assert!(r.texts().contains(&all), "text was lost: {} {:#?}", r.texts(), r.log);
}

#[test]
fn a_phone_draft_scroll_place_and_search_survive_a_visit_to_the_list() {
    let fake = Fake { long: true, phone: true, ..plain() };
    let mut steps = vec![tap("composer"), text("keep me"), phone_wheel(20000.0), phone_wheel(-300.0)];
    let left = run(&fake, &steps, 1.5);
    let y = |r: &Run| rect(r.visible("r11-0"))[1];
    let before = y(&left);

    steps.extend([tap("back"), tap("search-input"), text("Session"), tap("s1")]);
    let back = run(&fake, &steps, 1.5);
    let after = y(&back);
    assert!((after - before).abs() <= 1.0, "the scroll place moved: {before} -> {after}");
    assert_eq!(back.composer_value(), "keep me");

    steps.push(tap("back"));
    let list = run(&fake, &steps, 1.5);
    assert_eq!(list.under("/search/"), "Session", "{}", list.texts());
}
