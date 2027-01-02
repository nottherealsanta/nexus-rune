//! The ticket panel on Rune's Board page: open a card, answer its question, start or continue it,
//! accept or send back a review, keep drafts across refetches, and the narrow overlay layout.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Smoke session","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}"#;

const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAACgAAAAeCAIAAADRv8uKAAAAKklEQVR4nO3NMQ0AAAgDsMlBIu5BBhxN+jfTdSJisVgsFovFYrFYLP4bLxy3mbpfrx6XAAAAAElFTkSuQmCC";

#[derive(Clone, Default)]
struct Scenario {
    review_options: bool,
    /// The first mutation answers 409, and the next detail read is changed.
    conflict: bool,
    /// After this many milliseconds on the event stream, send ticket.updated for NEX-1.
    event_ms: Option<u64>,
    /// A short detail (no Now, checklist, Goal or Decisions) so the comment field is on screen.
    short: bool,
    /// The board has no tickets at all.
    empty: bool,
    /// SRC-6's idle session has 2 shells and 2 browser tabs in its tree; `Some(true)`: its subagent is working.
    subagent: Option<bool>,
}

struct Seen {
    requests: Vec<(String, String, String)>,
    scenario: Scenario,
    mutated: bool,
    list: Vec<Value>,
    details: HashMap<String, Value>,
}

fn fixture() -> Value {
    serde_json::from_str(nexus_interface::scenarios::get("tickets").expect("tickets scenario")).unwrap()
}

fn build_details(f: &Value) -> HashMap<String, Value> {
    let base = f["detail"].clone();
    let mut out = HashMap::new();
    for t in f["tickets"].as_array().unwrap() {
        let id = t["id"].as_str().unwrap().to_owned();
        let mut d = if id == "NEX-1" {
            base.clone()
        } else {
            let session = t.get("session").filter(|s| !s.is_null()).cloned();
            let mut sessions = Vec::new();
            if let Some(s) = &session {
                let mut s = s.clone();
                s["created"] = json!(t["created"]);
                sessions.push(s);
            }
            json!({
                "id": id, "title": t["title"], "project_id": t["project_id"], "project_name": t["project_name"],
                "status": t["status"], "needs_you": t["needs_you"], "now": t["now"], "checks": t["checks"],
                "session": t["session"], "worktree": t["worktree"], "branch": t["branch"], "plan": t["plan"],
                "agent": t["agent"], "model": t["model"], "effort": t["effort"], "run_in": t["run_in"],
                "created": t["created"], "updated": t["updated"], "done_at": t["done_at"],
                "revision": t["revision"], "error": t["error"],
                "goal": format!("The goal of {}.", t["title"].as_str().unwrap_or(&id)),
                "done_when": [{"text":"First check","done":true},{"text":"Second check","done":false}],
                "decisions": [{"date":"2027-01-01","text":"A recorded decision"}],
                "log": [
                    {"time":"2027-01-01 13:20","by":"user","text":"Opened the ticket","images":[]},
                    {"time":"2027-01-01 13:42","by": t["session"]["id"].as_str().or_else(|| t["session"]["id"].as_str()).unwrap_or("nexus"),"text":"Worked on it","images":[]}
                ],
                "sessions": sessions,
                "path": format!("/tmp/nexus-fixture/tickets/{id}.md"),
                "other": "",
            })
        };
        if id == "NEX-8" {
            d["path"] = json!("/tmp/nexus-fixture/tickets/NEX-8.md");
        }
        if id == "NEX-1" {
            if let Some(decisions) = d["decisions"].as_array_mut() {
                decisions.push(json!({
                    "date": "2027-01-01",
                    "text": "Keep the old index as a read-only fallback for one release, then remove it once the new index has rebuilt cleanly on two separate checkouts and the timing check still stays under 100 ms."
                }));
            }
        }
        out.insert(id, d);
    }
    out
}

fn serve(mut conn: TcpStream, seen: Arc<Mutex<Seen>>) {
    let started = Instant::now();
    let mut data: Vec<u8> = Vec::new();
    let mut buf = [0u8; 16384];
    let end = loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..at]).to_ascii_lowercase();
            let want = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if data.len() >= at + 4 + want {
                break at;
            }
        }
        match conn.read(&mut buf) {
            Ok(0) | Err(_) => break data.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(data.len()),
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
    };
    let raw = String::from_utf8_lossy(&data).to_string();
    let (head, body) = (&raw[..end.min(raw.len())], raw.get(end + 4..).unwrap_or(""));
    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("GET").to_owned();
    let path = first.next().unwrap_or("/").to_owned();
    let bare = path.split('?').next().unwrap_or(&path).to_owned();
    let query = path.split_once('?').map(|(_, q)| q.to_owned()).unwrap_or_default();
    seen.lock().unwrap().requests.push((method.clone(), bare.clone(), body.to_owned()));

    let write_json = |conn: &mut TcpStream, status: &str, body: &str| {
        let _ = write!(conn, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    };

    if bare.starts_with("/api/event") {
        let _ = conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {}\n\n");
        let _ = conn.flush();
        let event_ms = seen.lock().unwrap().scenario.event_ms;
        if let Some(ms) = event_ms {
            let left = Duration::from_millis(ms).saturating_sub(started.elapsed());
            thread::sleep(left);
            {
                let mut s = seen.lock().unwrap();
                if let Some(d) = s.details.get_mut("NEX-1") {
                    d["now"] = json!("Updated while the panel was open.");
                }
                s.requests.push(("EVENT".into(), "ticket.updated".into(), String::new()));
            }
            let _ = conn.write_all(b"event: ticket.updated\ndata: {\"type\":\"ticket.updated\",\"ids\":[\"NEX-1\"]}\n\n");
            let _ = conn.flush();
        }
        let _ = conn.write_all(b": keepalive\n\n");
        let _ = conn.flush();
        thread::sleep(Duration::from_millis(1500));
        return;
    }

    if let Some(name) = bare.strip_prefix("/api/ticket/").and_then(|rest| rest.split_once("/file/")).map(|(_, n)| n) {
        let _ = name;
        let bytes = base64::engine::general_purpose::STANDARD.decode(PNG_B64).unwrap();
        let _ = write!(conn, "HTTP/1.1 200 OK\r\ncontent-type: image/png\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", bytes.len());
        let _ = conn.write_all(&bytes);
        return;
    }

    let ticket_rest = bare.strip_prefix("/api/ticket/").map(str::to_owned);
    if let Some(rest) = &ticket_rest {
        let (id, action) = match rest.split_once('/') {
            Some((id, action)) => (id.to_owned(), Some(action.to_owned())),
            None => (rest.clone(), None),
        };
        match (method.as_str(), action.as_deref()) {
            ("GET", None) => {
                let (found, short) = {
                    let s = seen.lock().unwrap();
                    (s.details.get(&id).cloned(), s.scenario.short)
                };
                if let Some(mut d) = found {
                    if short {
                        d["now"] = json!("");
                        d["done_when"] = json!([]);
                        d["goal"] = json!("");
                        d["decisions"] = json!([]);
                        if let Some(log) = d["log"].as_array_mut() {
                            log.truncate(1);
                        }
                    }
                    write_json(&mut conn, "200 OK", &d.to_string());
                } else {
                    write_json(&mut conn, "404 Not Found", r#"{"error":"no such ticket"}"#);
                }
                return;
            }
            ("DELETE", None) => {
                let mut s = seen.lock().unwrap();
                s.details.remove(&id);
                s.list.retain(|t| t["id"].as_str() != Some(id.as_str()));
                write_json(&mut conn, "200 OK", r#"{"deleted":true}"#);
                return;
            }
            ("PATCH", None) => {
                let mut s = seen.lock().unwrap();
                if s.scenario.conflict && !s.mutated {
                    s.mutated = true;
                    if let Some(d) = s.details.get_mut(&id) {
                        d["revision"] = json!("rev-changed");
                        d["now"] = json!("Changed on disk while you were typing.");
                    }
                    write_json(&mut conn, "409 Conflict", r#"{"error":"revision is stale"}"#);
                    return;
                }
                let req: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                if let Some(d) = s.details.get_mut(&id) {
                    if let Some(st) = req.get("status") {
                        d["status"] = st.clone();
                    }
                    d["revision"] = json!("rev-next");
                }
                let response = s.details.get(&id).cloned().unwrap_or(Value::Null);
                write_json(&mut conn, "200 OK", &response.to_string());
                return;
            }
            ("POST", Some("answer")) => {
                let mut s = seen.lock().unwrap();
                if s.scenario.conflict && !s.mutated {
                    s.mutated = true;
                    if let Some(d) = s.details.get_mut(&id) {
                        d["revision"] = json!("rev-changed");
                        d["now"] = json!("Changed on disk while you were typing.");
                    }
                    write_json(&mut conn, "409 Conflict", r#"{"error":"revision is stale"}"#);
                    return;
                }
                let req: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                if let Some(d) = s.details.get_mut(&id) {
                    d["needs_you"] = Value::Null;
                    d["status"] = json!("in_progress");
                    d["revision"] = json!("rev-next");
                    let log = d["log"].as_array_mut().unwrap();
                    log.push(json!({"time":"2027-01-01 14:10","by":"user","text":req["text"].as_str().unwrap_or("Answered"),"images":[]}));
                }
                let ticket = s.details.get(&id).cloned().unwrap_or(Value::Null);
                write_json(&mut conn, "200 OK", &json!({"ticket": ticket, "session": {"id":"s1","title":"Smoke session","busy":false,"archived":false}, "created": false}).to_string());
                return;
            }
            ("POST", Some("start")) => {
                let mut s = seen.lock().unwrap();
                if s.scenario.conflict && !s.mutated {
                    s.mutated = true;
                    write_json(&mut conn, "409 Conflict", r#"{"error":"session is busy"}"#);
                    return;
                }
                let req: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                if let Some(d) = s.details.get_mut(&id) {
                    d["status"] = json!("in_progress");
                    d["revision"] = json!("rev-next");
                    let log = d["log"].as_array_mut().unwrap();
                    log.push(json!({"time":"2027-01-01 14:10","by":"user","text":req["text"].as_str().unwrap_or("Started"),"images":[]}));
                }
                let ticket = s.details.get(&id).cloned().unwrap_or(Value::Null);
                write_json(&mut conn, "200 OK", &json!({"ticket": ticket, "session": {"id":"s1","title":"Smoke session","busy":true,"archived":false}, "created": true}).to_string());
                return;
            }
            ("POST", Some("comment")) => {
                let mut s = seen.lock().unwrap();
                let req: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                if let Some(d) = s.details.get_mut(&id) {
                    let log = d["log"].as_array_mut().unwrap();
                    log.push(json!({"time":"2027-01-01 14:11","by":"user","text":req["text"].as_str().unwrap_or(""),"images":[]}));
                }
                let response = s.details.get(&id).cloned().unwrap_or(Value::Null);
                write_json(&mut conn, "200 OK", &response.to_string());
                return;
            }
            _ => {
                write_json(&mut conn, "404 Not Found", "{}");
                return;
            }
        }
    }

    match (method.as_str(), bare.as_str()) {
        (_, "/api/info") => write_json(&mut conn, "200 OK", r#"{"pid":4242,"home":"/tmp/nexus-rune-panel/home"}"#),
        ("GET", "/api/browser/tabs") if seen.lock().unwrap().scenario.subagent.is_some() => write_json(&mut conn, "200 OK",
            r#"{"tabs":[{"id":"T1","session":"s_src6","title":"Docs","url":"https://a.test"},{"id":"T2","session":"s_child","title":"App","url":"https://b.test"},{"id":"T3","session":"s1","title":"Other","url":"https://c.test"}]}"#),
        (_, "/api/snapshot") => {
            let sessions = seen.lock().unwrap().scenario.subagent.map_or_else(|| SESSION.to_owned(), |works| format!(
                r#"{SESSION},{{"id":"s_src6","project_id":"p2","title":"Ranking","agent":"build","model":"m/one","status":"idle","running_shells":2,"revision":1,"created":1.0,"updated":1.0,"archived":false}},
                   {{"id":"s_child","project_id":"p2","parent_id":"s_src6","title":"Child","agent":"quick","model":"m/one","status":"{}","revision":1,"created":1.0,"updated":1.0,"archived":false}}"#,
                if works { "busy" } else { "idle" }));
            write_json(&mut conn, "200 OK", &format!(
            r#"{{"watermark":{{"generation":"log_p","head":1,"head_cursor":"log_p:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}},
                            {{"id":"p2","name":"search","path":"/tmp/nexus-rune-search","position":1,"status":"current","created":1.0}}],
                "sessions":[{sessions}],"running":[],"approvals":[],"questions":[]}}"#));
        }
        (_, "/api/model") => write_json(&mut conn, "200 OK", r#"{"models":[
            {"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1050000,"efforts":["low","medium","high"]},
            {"ref":"codex/gpt-6","name":"GPT-6","context":1050000,"efforts":["low","high","xhigh"]}]}"#),
        ("GET", "/api/agent") => write_json(&mut conn, "200 OK",
            r#"{"agents":[{"name":"build","mode":"primary","source":"builtin","description":"Changes code."},{"name":"plan","mode":"primary","source":"builtin","description":"Plans first."},{"name":"scout","mode":"subagent"}]}"#),
        // As Core plans it: the fields asked for, else the agent's remembered model.
        ("POST", "/api/draft/context") => {
            let req: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let agent = req["agent"].as_str().unwrap_or("build");
            let model = req["model"].as_str().unwrap_or(if agent == "plan" { "codex/gpt-6" } else { "copilot/gpt-6-luna" });
            write_json(&mut conn, "200 OK", &json!({"agent": agent, "model": model,
                "session": {"model": model, "effort": req["effort"].as_str().unwrap_or("medium")}}).to_string());
        }
        (_, "/api/config") => write_json(&mut conn, "200 OK", r#"{"values":{},"revision":"rev1"}"#),
        (_, "/api/manager") => write_json(&mut conn, "200 OK", r#"{"enabled":false}"#),
        ("GET", "/api/ticket") => {
            let s = seen.lock().unwrap();
            let list = s.list.clone();
            drop(s);
            let want = query.strip_prefix("project=").and_then(|p| {
                if p == "global" { Some(Value::Null) } else { Some(Value::String(p.to_owned())) }
            });
            let list: Vec<Value> = list.into_iter().filter(|t| match &want {
                Some(Value::Null) => t["project_id"].is_null(),
                Some(Value::String(p)) => t["project_id"].as_str() == Some(p.as_str()),
                _ => true,
            }).collect();
            write_json(&mut conn, "200 OK", &json!({"tickets": list}).to_string());
        }
        _ => write_json(&mut conn, "404 Not Found", "{}"),
    }
}

struct Run {
    elements: Vec<Value>,
    requests: Vec<(String, String, String)>,
    texts: Vec<String>,
}

impl Run {
    fn keyed(&self, key: &str) -> bool {
        self.elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
    }
    fn el(&self, key: &str) -> Option<&Value> {
        self.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
    }
    fn rect(&self, key: &str) -> [f64; 4] {
        let r = self.el(key).unwrap_or_else(|| panic!("missing element {key}: {:?}", self.texts))["rect"].as_array().unwrap();
        [r[0].as_f64().unwrap(), r[1].as_f64().unwrap(), r[2].as_f64().unwrap(), r[3].as_f64().unwrap()]
    }
    fn asked(&self, method: &str, path: &str) -> bool {
        self.requests.iter().any(|r| r.0 == method && r.1 == path)
    }
    fn count(&self, method: &str, path: &str) -> usize {
        self.requests.iter().filter(|r| r.0 == method && r.1 == path).count()
    }
    fn body(&self, method: &str, path: &str) -> Value {
        let raw = self.requests.iter().find(|r| r.0 == method && r.1 == path)
            .unwrap_or_else(|| panic!("{method} {path} was not sent: {:?}", self.requests.iter().map(|r| &r.0).collect::<Vec<_>>())).2.clone();
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("{method} {path} body is not JSON: {e}: {raw}"))
    }
    fn has_text(&self, t: &str) -> bool {
        self.texts.iter().any(|x| x.contains(t))
    }
}

fn run(name: &str, size: &str, theme: &str, script: &str, at: &str, scenario: Scenario) -> Run {
    let f = fixture();
    let list = if scenario.empty {
        Vec::new()
    } else {
        f["tickets"].as_array().unwrap().clone()
    };
    let mut details = build_details(&f);
    if scenario.review_options {
        details.get_mut("NEX-2").unwrap()["needs_you"]["options"] = json!(["Merge it", "Something is wrong"]);
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Seen { requests: Vec::new(), scenario, mutated: false, list, details }));
    let log = seen.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let seen = log.clone();
            thread::spawn(move || serve(conn, seen));
        }
    });
    let dir = std::env::temp_dir().join(format!("nexus-rune-panel-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (tree, snap, file) = (dir.join("tree.json"), dir.join("shot.png"), dir.join("script.json"));
    std::fs::write(&file, script).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", at, "--size", size, "--theme", theme, "--snap"]).arg(&snap)
        .arg("--tree").arg(&tree)
        .arg("--script").arg(&file)
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1")
        .output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(&snap, std::path::Path::new(&keep).join(format!("{name}.png")));
    }
    if name.starts_with("panel-") || name.starts_with("board-empty-") {
        let keep = std::path::Path::new("/tmp/nexus-tickets/design");
        let _ = std::fs::create_dir_all(keep);
        let _ = std::fs::copy(&snap, keep.join(format!("{name}.png")));
    }
    let v: Value = serde_json::from_slice(&std::fs::read(&tree).unwrap()).unwrap();
    let elements = v["elements"].as_array().unwrap().clone();
    let texts = elements.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str()).map(str::to_owned)).collect();
    let requests = seen.lock().unwrap().requests.clone();
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements, requests, texts }
}

const OPEN_BOARD: &str = r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":2.0,"type":"tap","key":"board-card-%ID%"} %MORE%]"#;

fn open_script(id: &str, more: &str) -> String {
    OPEN_BOARD.replace("%ID%", id).replace("%MORE%", more)
}

#[test]
fn decision_answer_sends_the_chosen_option_and_text() {
    let pre = run("decision-open", "1440x900", "light", &open_script("NEX-1", ""), "3.2", Scenario::default());
    assert!(pre.asked("GET", "/api/ticket/NEX-1/file/compare.png"), "question picture loaded");
    for want in ["Keep the old index as a fallback?", "Remove it", "Keep it for one release", "Recommended", "Now", "Done when", "Goal", "Decisions", "What happened", "Sessions", "Worktree", "Branch"] {
        assert!(pre.has_text(want), "missing {want:?}: {:?}", pre.texts);
    }
    let more = r#",{"t":2.7,"type":"tap","key":"board-panel-option-NEX-1-2"},
        {"t":2.9,"type":"tap","key":"board-panel-input-NEX-1"},
        {"t":3.0,"type":"type","text":"Keep for now"},
        {"t":4.4,"type":"tap","key":"board-panel-send-answer"}"#;
    let r = run("answer", "1440x900", "light", &open_script("NEX-1", more), "5.2", Scenario::default());
    assert_eq!(r.body("POST", "/api/ticket/NEX-1/answer"), json!({"option": 2, "text": "Keep for now"}));
    assert!(r.keyed("board-page"), "the board stays after answering");
}

#[test]
fn send_back_without_text_is_refused_and_accept_sends_the_revision() {
    let more = r#",{"t":2.7,"type":"tap","key":"board-panel-send-back"}"#;
    let r = run("send-back-empty", "1440x900", "light", &open_script("NEX-2", more), "4", Scenario::default());
    assert!(!r.asked("POST", "/api/ticket/NEX-2/answer"), "empty Send back must not post");
    assert!(r.has_text("Write what to send back."), "{:?}", r.texts);

    let more = r#",{"t":2.7,"type":"tap","key":"board-panel-accept"}"#;
    let r = run("accept", "1440x900", "light", &open_script("NEX-2", more), "4", Scenario::default());
    assert_eq!(r.body("PATCH", "/api/ticket/NEX-2"), json!({"status": "done", "revision": "rev-nex-2"}));
    assert!(r.keyed("board-page"), "the board stays after Accept");
}

#[test]
fn a_409_reloads_the_ticket_keeps_the_text_and_says_it_changed() {
    let more = r#",{"t":2.7,"type":"tap","key":"board-panel-option-NEX-1-1"},
        {"t":2.9,"type":"tap","key":"board-panel-input-NEX-1"},
        {"t":3.0,"type":"type","text":"keep this text"},
        {"t":4.4,"type":"tap","key":"board-panel-send-answer"}"#;
    let r = run("conflict", "1440x900", "light", &open_script("NEX-1", more), "5.5", Scenario { conflict: true, ..Default::default() });
    assert_eq!(r.body("POST", "/api/ticket/NEX-1/answer"), json!({"option": 1, "text": "keep this text"}));
    assert!(r.has_text("This ticket changed."), "{:?}", r.texts);
    assert!(r.has_text("Changed on disk while you were typing."), "the ticket was reloaded: {:?}", r.texts);
    assert!(r.has_text("keep this text"), "the typed text stays: {:?}", r.texts);
    assert!(r.count("GET", "/api/ticket/NEX-1") >= 2, "detail was reloaded");
}

#[test]
fn a_ticket_updated_event_refetches_and_keeps_the_draft_and_choice() {
    let more = r#",{"t":2.7,"type":"tap","key":"board-panel-option-NEX-1-2"},
        {"t":2.9,"type":"tap","key":"board-panel-input-NEX-1"},
        {"t":3.0,"type":"type","text":"draft survives"},
        {"t":5.0,"type":"type","text":" after"}"#;
    let r = run("event", "1440x900", "light", &open_script("NEX-1", more), "6.2", Scenario { event_ms: Some(4200), ..Default::default() });
    assert!(r.count("GET", "/api/ticket/NEX-1") >= 2, "the event refetched the open ticket: {:?}", r.requests.iter().map(|r| &r.0).collect::<Vec<_>>());
    assert!(r.has_text("Updated while the panel was open."), "{:?}", r.texts);
    assert!(r.has_text("draft survives after"), "the answer box keeps focus and text: {:?}", r.texts);
    let chosen = r.el("board-panel-option-NEX-1-2").cloned();
    let other = r.el("board-panel-option-NEX-1-1").cloned();
    assert!(chosen.is_some() && other.is_some(), "the options stay");
    let edge = |e: &Option<Value>| e.as_ref().and_then(|e| e.get("borderColor")).and_then(Value::as_str).unwrap_or("").to_owned();
    assert_ne!(edge(&chosen), edge(&other), "the chosen option is still marked: {chosen:?} vs {other:?}");
}

#[test]
fn escape_closes_the_panel_and_leaves_the_board_open() {
    let script = open_script("NEX-1", r#",{"t":3.0,"type":"key","name":"Escape"},{"t":4.0,"type":"key","name":"Escape"}"#);
    let open = run("esc-none", "1440x900", "light", &script, "2.9", Scenario::default());
    assert!(open.keyed("board-panel"), "the ticket is open");
    let after_one = run("esc-one", "1440x900", "light", &script, "3.5", Scenario::default());
    assert!(after_one.keyed("board-page"), "the board stays after closing the panel");
    assert!(!after_one.keyed("board-panel"), "the first Esc closed the panel");
    let after_two = run("esc-two", "1440x900", "light", &script, "4.6", Scenario::default());
    assert!(after_two.keyed("board-page"), "the second Esc leaves the Board tab open");
    assert!(after_two.keyed("board"), "the Board tab is still in the strip");
    assert!(!after_two.keyed("board-panel"));
}

#[test]
fn a_ticket_opens_over_the_board_and_leaves_its_columns_as_they_are() {
    for (size, width, height, two) in [("1440x900", 1440.0, 900.0, true), ("800x640", 800.0, 640.0, false)] {
        let board = run("modal-board", size, "light", r#"[{"t":1.4,"type":"tap","key":"Board"}]"#, "3.2", Scenario::default());
        let open = run("modal-open", size, "light", &open_script("NEX-1", ""), "3.2", Scenario::default());
        assert_eq!(board.rect("board-columns"), open.rect("board-columns"), "{size}: the columns keep their place");
        let [x, y, w, h] = open.rect("board-panel");
        assert!((x + w / 2.0 - width / 2.0).abs() < 2.0, "{size}: in the middle: {x} {w}");
        assert!(x >= 0.0 && y >= 0.0 && y + h <= height, "{size}: inside the window: {y} {h}");
        assert_eq!(open.keyed("board-panel-side-NEX-1"), two, "{size}: the background has its own column only with room");
    }
}

#[test]
fn a_picked_option_on_a_review_is_sent_instead_of_accepting() {
    let more = r#",{"t":2.7,"type":"tap","key":"board-panel-option-NEX-2-1"}"#;
    let picked = run("review-picked", "1440x900", "light", &open_script("NEX-2", more), "3.4", Scenario { review_options: true, ..Default::default() });
    assert!(picked.keyed("board-panel-send-answer") && !picked.keyed("board-panel-accept"), "{:?}", picked.texts);
}

#[test]
fn broken_ticket_shows_the_error_and_path_with_only_the_file_action() {
    let r = run("broken", "1440x900", "light", &open_script("NEX-8", ""), "3.2", Scenario::default());
    assert!(r.has_text("line 7: frontmatter has no closing ---"), "{:?}", r.texts);
    assert!(r.has_text("/tmp/nexus-fixture/tickets/NEX-8.md"), "{:?}", r.texts);
    assert!(r.keyed("board-panel-reveal-file"));
    for key in ["board-panel-start", "board-panel-continue", "board-panel-send-answer", "board-panel-comment-button", "board-panel-menu"] {
        assert!(!r.keyed(key), "broken ticket must not offer {key}");
    }
}

#[test]
fn a_global_ticket_starts_in_the_rail_project_with_its_directory() {
    let script = r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":1.6,"type":"tap","key":"board-scope"},{"t":1.9,"type":"tap","key":"board-scope-all"},
        {"t":2.3,"type":"tap","key":"board-card-GEN-1"},{"t":2.9,"type":"tap","key":"board-panel-start"}]"#;
    let pre = run("global-open", "1440x900", "light", &script.replace(r#",{"t":2.9,"type":"tap","key":"board-panel-start"}"#, ""), "2.8", Scenario::default());
    assert!(pre.has_text("Start in smoke"), "{:?}", pre.texts);
    let r = run("global-start", "1440x900", "light", script, "4.2", Scenario::default());
    let body = r.body("POST", "/api/ticket/GEN-1/start");
    assert_eq!(body["directory"], "/tmp/nexus-rune-smoke");
}

#[test]
fn a_start_shows_cores_agent_model_and_effort_and_sends_only_what_was_picked() {
    let pre = run("panel-start-defaults", "1440x900", "light", &open_script("NEX-7", ""), "3.2", Scenario::default());
    for want in ["Build", "GPT-6 Luna", "medium"] { assert!(pre.has_text(want), "missing {want:?}: {:?}", pre.texts); }
    let (effort, start) = (pre.rect("board-panel-effort"), pre.rect("board-panel-start"));
    assert!(effort[0] + effort[2] <= start[0] && (effort[1] + effort[3] / 2.0 - start[1] - start[3] / 2.0).abs() < 2.0,
        "the choice stands beside Start: {effort:?} {start:?}");
    let r = run("start-untouched", "1440x900", "light", &open_script("NEX-7", r#",{"t":3.0,"type":"tap","key":"board-panel-start"}"#), "4.0", Scenario::default());
    assert_eq!(r.body("POST", "/api/ticket/NEX-7/start"), json!({"run_in": "checkout"}), "a default stays Core's to choose");

    let pick = r#",{"t":2.8,"type":"tap","key":"board-panel-agent"},{"t":3.3,"type":"tap","key":"item-plan"},
        {"t":3.9,"type":"tap","key":"board-panel-effort"},{"t":4.3,"type":"tap","key":"item-xhigh"}"#;
    let picked = run("panel-start-picked", "1440x900", "dark", &open_script("NEX-7", pick), "5.0", Scenario::default());
    for want in ["Plan", "GPT-6", "xhigh"] { assert!(picked.texts.iter().any(|x| x == want), "missing {want:?}: {:?}", picked.texts); }
    let more = format!(r#"{pick},{{"t":4.8,"type":"tap","key":"board-panel-start"}}"#);
    let r = run("start-picked", "1440x900", "light", &open_script("NEX-7", &more), "5.8", Scenario::default());
    assert_eq!(r.body("POST", "/api/ticket/NEX-7/start"), json!({"agent": "plan", "effort": "xhigh", "run_in": "checkout"}));
}

#[test]
fn the_start_model_list_filters_picks_by_keyboard_and_closes_before_the_ticket() {
    let open = r#",{"t":2.8,"type":"tap","key":"board-panel-model"}"#;
    for (name, size, theme) in [("panel-start-models-1440-dark", "1440x900", "dark"), ("panel-start-models-760-light", "760x700", "light")] {
        let r = run(name, size, theme, &open_script("NEX-7", open), "3.8", Scenario::default());
        assert!(r.keyed("picker-input") && r.keyed("item-codex/gpt-6"), "{name}: {:?}", r.texts);
    }
    let keys = format!(r#"{open},{{"t":3.4,"type":"type","text":"codex"}},{{"t":4.4,"type":"key","name":"Enter"}},{{"t":4.9,"type":"tap","key":"board-panel-start"}}"#);
    let r = run("start-model-keys", "1440x900", "light", &open_script("NEX-7", &keys), "5.8", Scenario::default());
    assert_eq!(r.body("POST", "/api/ticket/NEX-7/start")["model"], "codex/gpt-6");

    let esc = format!(r#"{open},{{"t":3.5,"type":"key","name":"Escape"}}"#);
    let r = run("start-model-esc", "1440x900", "light", &open_script("NEX-7", &esc), "4.2", Scenario::default());
    assert!(!r.keyed("picker-input") && r.keyed("board-panel"), "Escape closes only the list");
    let twice = format!(r#"{esc},{{"t":4.1,"type":"key","name":"Escape"}}"#);
    let r = run("start-model-esc-twice", "1440x900", "light", &open_script("NEX-7", &twice), "4.8", Scenario::default());
    assert!(!r.keyed("board-panel") && r.keyed("board-page"), "the next Escape closes the ticket");
    let outside = format!(r#"{open},{{"t":3.5,"type":"tap","key":"board-panel-title"}}"#);
    let r = run("start-model-outside", "1440x900", "light", &open_script("NEX-7", &outside), "4.2", Scenario::default());
    assert!(!r.keyed("picker-input") && r.keyed("board-panel"), "a press outside closes only the list");
}

#[test]
fn continuing_an_idle_session_offers_no_agent_or_model() {
    let r = run("continue-idle", "1440x900", "light", &open_script("SRC-6", ""), "3.2", Scenario::default());
    assert!(r.keyed("board-panel-continue"), "{:?}", r.texts);
    assert!(!r.keyed("board-panel-choice"), "its session keeps its own");
}

#[test]
fn comment_and_move_and_delete_use_their_routes() {
    let more = r#",{"t":2.7,"type":"tap","key":"board-panel-input-NEX-1"},
        {"t":2.9,"type":"tap","key":"board-panel-comment-NEX-1"},
        {"t":3.1,"type":"type","text":"A comment"},
        {"t":4.3,"type":"tap","key":"board-panel-comment-button"}"#;
    let scenario = Scenario { short: true, ..Default::default() };
    let r = run("comment", "1440x900", "light", &open_script("NEX-1", more), "5.2", scenario);
    assert_eq!(r.body("POST", "/api/ticket/NEX-1/comment"), json!({"text": "A comment"}));
    assert!(r.keyed("board-page"));

    let more = r#",{"t":2.7,"type":"tap","key":"board-panel-menu"},{"t":3.0,"type":"tap","key":"board-panel-move-todo"}"#;
    let r = run("move", "1440x900", "light", &open_script("NEX-1", more), "4.2", Scenario::default());
    assert_eq!(r.body("PATCH", "/api/ticket/NEX-1")["status"], "todo");

    let more = r#",{"t":2.7,"type":"tap","key":"board-panel-menu"},{"t":3.0,"type":"tap","key":"board-panel-delete"},
        {"t":3.5,"type":"tap","key":"board-panel-delete-confirm-button"}"#;
    let r = run("delete", "1440x900", "light", &open_script("NEX-1", more), "4.5", Scenario::default());
    assert!(r.asked("DELETE", "/api/ticket/NEX-1"));
    assert!(!r.keyed("board-panel"), "deleted ticket closes the panel");
    assert!(r.keyed("board-page"));
}

#[test]
fn comment_box_takes_focus_after_the_panel_scrolls() {
    let scroll = r#",{"t":3.0,"type":"scroll","x":500,"y":500,"dy":-1400,"dur":0.2}"#;
    let pre = run(
        "comment-scroll-probe",
        "1200x900",
        "dark",
        &open_script("NEX-1", scroll),
        "3.8",
        Scenario::default(),
    );
    let rect = pre.rect("board-panel-comment-NEX-1");
    let (x, y) = (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
    let more = format!(
        r#"{scroll},{{"t":4.8,"type":"tap","x":{x},"y":{y}}},
        {{"t":5.1,"type":"type","text":"After scroll"}},
        {{"t":6.8,"type":"tap","key":"board-panel-comment-button"}}"#
    );
    let r = run(
        "comment-scrolled",
        "1200x900",
        "dark",
        &open_script("NEX-1", &more),
        "7.6",
        Scenario { event_ms: Some(4200), ..Default::default() },
    );
    assert_eq!(
        r.body("POST", "/api/ticket/NEX-1/comment"),
        json!({"text": "After scroll"}),
        "the comment box took the text after scrolling: {:?}",
        r.texts
    );
}

#[test]
fn a_card_shows_its_subagents_at_work_and_its_shells_and_browser_tabs() {
    let script = r#"[{"t":1.4,"type":"tap","key":"Board"}]"#;
    for works in [true, false] {
        for theme in ["light", "dark"] {
            let name = format!("board-open-work-{}-{theme}", if works { "subagent" } else { "idle" });
            let r = run(&name, "1440x900", theme, script, "2.8", Scenario { subagent: Some(works), ..Default::default() });
            assert_eq!(r.keyed("board-working-SRC-6"), works, "{name}: working mark");
            assert_eq!(r.keyed("row-running-shells-SRC-6"), !works, "{name}: idle shell mark");
            assert!(r.keyed("board-shells-SRC-6") && r.keyed("board-tabs-SRC-6"), "{name}: {:?}", r.texts);
            let label = r.el("board-card-SRC-6").unwrap()["label"].as_str().unwrap().to_owned();
            assert_eq!(label.contains(", working"), works, "{label}");
            assert!(label.ends_with(", 2 shells running, 2 browser tabs"), "another session's tab is not counted: {label}");
        }
    }
}

#[test]
fn panel_screenshots() {
    for (tag, size) in [("1440", "1440x900"), ("1024", "1024x800")] {
        for theme in ["light", "dark"] {
            for (state, id) in [("decision", "NEX-1"), ("review", "NEX-2"), ("running", "NEX-5")] {
                let name = format!("panel-{state}-{tag}-{theme}");
                let r = run(&name, size, theme, &open_script(id, ""), "3.4", Scenario::default());
                assert!(r.keyed("board-panel"), "{name}: panel missing: {:?}", r.texts);
            }
            let scroll = if tag == "1440" {
                r#",{"t":2.8,"type":"scroll","x":1200,"y":500,"dy":-620,"dur":0.2}"#
            } else {
                r#",{"t":2.8,"type":"scroll","x":850,"y":450,"dy":-700,"dur":0.2}"#
            };
            let name = format!("panel-decision-scrolled-{tag}-{theme}");
            let r = run(&name, size, theme, &open_script("NEX-1", scroll), "3.7", Scenario::default());
            assert!(r.has_text("Decisions"), "{name}: decisions missing: {:?}", r.texts);
        }
    }
    for (state, id) in [("todo", "NEX-7"), ("broken", "NEX-8")] {
        let name = format!("panel-{state}-1440-light");
        let r = run(&name, "1440x900", "light", &open_script(id, ""), "3.4", Scenario::default());
        assert!(r.keyed("board-panel"), "{name}: panel missing: {:?}", r.texts);
    }
}

#[test]
fn empty_board_screenshots() {
    for (tag, size) in [("1440", "1440x900"), ("1024", "1024x800")] {
        for theme in ["light", "dark"] {
            let name = format!("board-empty-{tag}-{theme}");
            let script = r#"[{"t":1.4,"type":"tap","key":"Board"}]"#;
            let r = run(&name, size, theme, script, "2.8", Scenario { empty: true, ..Default::default() });
            assert!(r.keyed("board-page"), "{name}: {:?}", r.texts);
            assert!(r.keyed("board-new-ticket"), "{name}: no empty-state New ticket");
            assert!(!r.keyed("board-col-todo"), "{name}: columns must not show on an empty board");
        }
    }
}
