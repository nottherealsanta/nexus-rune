//! The phone's Board tab: list, ticket page, answer area, New ticket sheet and lazy rows, from the
//! fake Core. Screenshots go to /tmp/nexus-tickets/phone/.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAACgAAAAeCAIAAADRv8uKAAAAKklEQVR4nO3NMQ0AAAgDsMlBIu5BBhxN+jfTdSJisVgsFovFYrFYLP4bLxy3mbpfrx6XAAAAAElFTkSuQmCC";

fn now() -> f64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64() }

#[derive(Clone, Default)]
struct Scenario {
    answer_error_once: bool,
    event_ms: Option<u64>,
    kind: &'static str,
    long: bool,
    start_fails: bool,
    dictation: Option<&'static str>,
}

struct Seen {
    requests: Vec<(String, String, String)>,
    scenario: Scenario,
    answered_once: bool,
    list: Vec<Value>,
    details: HashMap<String, Value>,
}

fn project(id: Option<&str>) -> (Value, Value) {
    match id {
        Some("p1") => (json!("p1"), json!("nexus")),
        Some("p2") => (json!("p2"), json!("rune")),
        _ => (Value::Null, Value::Null),
    }
}

fn summary(id: &str, title: &str, project_id: Option<&str>, status: &str, needs: Option<Value>, created: f64, updated: f64, done_at: Option<f64>, busy: bool) -> Value {
    let (pid, pname) = project(project_id);
    let session = if status == "todo" { Value::Null } else {
        json!({"id": "s1", "title": "Smoke session", "busy": busy, "archived": false})
    };
    json!({
        "id": id, "title": title, "project_id": pid, "project_name": pname,
        "status": status, "needs_you": needs, "now": "Next step on this ticket.",
        "checks": {"done": 1, "total": 3}, "session": session,
        "worktree": if status == "in_progress" { json!("/Users/me/nexus/wt/ticket-board") } else { Value::Null },
        "branch": if status == "in_progress" { json!("ticket-board") } else { Value::Null },
        "plan": "plans/102-tickets.md", "agent": null, "model": null, "effort": null, "run_in": "checkout",
        "created": created, "updated": updated, "done_at": done_at, "revision": format!("rev-{}", id.to_lowercase()), "error": null
    })
}

fn detail(summary: &Value, project_id: Option<&str>) -> Value {
    let id = summary["id"].as_str().unwrap().to_owned();
    let busy = summary["session"]["busy"].as_bool().unwrap_or(false);
    let session = summary["session"].clone();
    let sessions = if session.is_null() { vec![] } else {
        let mut s = session.clone();
        s["created"] = summary["created"].clone();
        s["title"] = json!("Clean the generated files");
        vec![s]
    };
    let mut d = summary.clone();
    d["goal"] = json!("Make the phone board dense, quick and clear about what needs the person holding the phone.");
    d["done_when"] = json!([
        {"text": "The list reads at a glance", "done": true},
        {"text": "The answer area stays at the bottom", "done": false},
        {"text": "Checked with larger text", "done": false}
    ]);
    d["decisions"] = json!([{"date": "2027-01-01", "text": "One list with sections, not columns."}]);
    d["log"] = json!([
        {"time": "2027-01-01 13:20", "by": "user", "text": "Opened the ticket", "images": []},
        {"time": "2027-01-01 13:42", "by": "s1", "text": "Board list is ready; the phone page is next.", "images": ["compare.png"]}
    ]);
    d["sessions"] = json!(sessions);
    d["path"] = json!(format!("/Users/me/.nexus/tickets/{id}.md"));
    d["other"] = json!("");
    let _ = (project_id, busy);
    d
}

fn fixture(kind: &str, long: bool) -> (Vec<Value>, HashMap<String, Value>) {
    let t = now();
    let decision = json!({
        "kind": "decision", "question": "Which layout should the phone board use for a ticket that needs a decision with several long choices?",
        "options": [
            "Keep the three desktop columns and make them horizontal swipeable pages on the phone",
            "Use one list with sections for Needs you, Working, To do and Done with a filter for project",
            "Put every ticket in one flat list sorted only by the time it was last updated by anyone",
            "Show only tickets that need the user and put everything else behind a separate menu"
        ],
        "recommended": 2, "images": ["compare.png"], "asked": t - 720.0
    });
    let review = json!({
        "kind": "review", "question": "The phone board is ready for your review. Should it ship with the next release?",
        "options": [], "recommended": null, "images": [], "asked": t - 180.0
    });
    let mut list: Vec<Value> = Vec::new();
    if kind != "empty" {
        let mut add = |id: &str, title: &str, pid: Option<&str>, status: &str, needs: Option<Value>, created: f64, updated: f64, done: Option<f64>, busy: bool| {
            let s = summary(id, title, pid, status, needs, created, updated, done, busy);
            let p = pid.map(str::to_owned);
            let d = detail(&s, p.as_deref());
            list.push(s);
            (id.to_owned(), d)
        };
        let mut details = HashMap::new();
        let many = kind == "many";
        if many {
            for i in 0..200u32 {
                let id = format!("T-{i:03}");
                let title = if i == 1 { "Investigate why the phone ticket list drops a row when the project switcher changes".to_owned() } else { format!("Ticket number {i} for the phone board") };
                let (k, s) = add(&id, &title, Some("p1"), if i % 7 == 0 { "in_progress" } else { "todo" }, None, t - i as f64 * 10.0, t - (2000.0 - i as f64), None, false);
                let _ = k;
                details.insert(id, s);
            }
            return (list, details);
        }
        let entries: Vec<(&str, &str, Option<&str>, &str, Option<Value>, f64, f64, Option<f64>, bool)> = vec![
            ("NEX-1", "Faster session search with a decision for the phone board", Some("p1"), "in_progress", Some(decision), t - 5000.0, t - 60.0, None, false),
            ("NEX-2", "Ready for review: the phone board and its ticket page", Some("p1"), "in_progress", Some(review), t - 4000.0, t - 120.0, None, false),
            ("NEX-3", "Investigate why the release build of the phone client stalls while linking", Some("p1"), "in_progress", None, t - 3000.0, t - 30.0, None, true),
            ("NEX-4", "Add keyboard shortcuts to the phone board and its ticket page", Some("p1"), "todo", None, t - 1000.0, t - 100.0, None, false),
            ("NEX-5", "Check the ticket list with two hundred tickets on a small phone", Some("p1"), "todo", None, t - 1100.0, t - 90.0, None, false),
            ("RUNE-1", "Make the ticket panel narrow overlay usable on a tablet", Some("p2"), "in_progress", None, t - 3500.0, t - 200.0, None, false),
            ("GEN-1", "Write down how tickets work for the user guide", None, "todo", None, t - 900.0, t - 80.0, None, false),
        ];
        for (i, (id, title, pid, status, needs, created, updated, done, busy)) in entries.into_iter().enumerate() {
            let id = if i == 0 { id.to_owned() } else { id.to_owned() };
            let title = if i == 2 { "Investigate why the release build of the phone client stalls while linking".to_owned() } else { title.to_owned() };
            let (k, d) = add(&id, &title, pid, status, needs, created, updated, done, busy);
            let _ = k;
            let mut d = d;
            if id == "NEX-3" { d["session"]["id"] = json!("s2"); d["session"]["busy"] = json!(true); }
            details.insert(id, d);
        }
        for i in 0..8 {
            let id = format!("DONE-{i}");
            let (k, d) = add(&id, &format!("Finished ticket number {i}"), Some("p1"), "done", None, t - 10_000.0 - i as f64, t - 900.0 - i as f64 * 60.0, Some(t - 800.0 - i as f64 * 60.0), false);
            let _ = k;
            details.insert(id, d);
        }
        if long && let Some(d) = details.get_mut("NEX-4") {
            let log = d["log"].as_array_mut().unwrap();
            for i in 0..35 {
                log.push(json!({
                    "time": "2027-01-01 13:00",
                    "by": "user",
                    "text": format!("Long history entry {i} to make the ticket page scroll past the fold before the comment box."),
                    "images": []
                }));
            }
        }
        return (list, details);
    }
    (list, HashMap::new())
}

fn serve(mut conn: TcpStream, seen: Arc<Mutex<Seen>>) {
    let started = Instant::now();
    let mut data: Vec<u8> = Vec::new();
    let mut buf = [0u8; 16384];
    let end = loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..at]).to_ascii_lowercase();
            let want = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
            if data.len() >= at + 4 + want { break at; }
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
                    d["now"] = json!("Updated while the ticket page was open.");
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
    if bare.starts_with("/api/ticket/") && bare.contains("/file/") {
        let bytes = base64::engine::general_purpose::STANDARD.decode(PNG_B64).unwrap();
        let _ = write!(conn, "HTTP/1.1 200 OK\r\ncontent-type: image/png\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", bytes.len());
        let _ = conn.write_all(&bytes);
        return;
    }
    if let Some(rest) = bare.strip_prefix("/api/ticket/").map(str::to_owned) {
        let (id, action) = match rest.split_once('/') { Some((id, action)) => (id.to_owned(), Some(action.to_owned())), None => (rest.clone(), None) };
        match (method.as_str(), action.as_deref()) {
            ("GET", None) => {
                let found = seen.lock().unwrap().details.get(&id).cloned();
                match found {
                    Some(d) => write_json(&mut conn, "200 OK", &d.to_string()),
                    None => write_json(&mut conn, "404 Not Found", r#"{"error":"no such ticket"}"#),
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
                let req: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                if let Some(d) = s.details.get_mut(&id) {
                    if let Some(st) = req.get("status") { d["status"] = st.clone(); }
                    d["revision"] = json!("rev-next");
                }
                if let Some(t) = s.list.iter_mut().find(|t| t["id"].as_str() == Some(id.as_str())) {
                    if let Some(st) = req.get("status") { t["status"] = st.clone(); }
                }
                let response = s.details.get(&id).cloned().unwrap_or(Value::Null);
                write_json(&mut conn, "200 OK", &response.to_string());
                return;
            }
            ("POST", Some("answer")) => {
                let mut s = seen.lock().unwrap();
                if s.scenario.answer_error_once && !s.answered_once {
                    s.answered_once = true;
                    write_json(&mut conn, "422 Unprocessable Entity", r#"{"error":"Could not send the answer."}"#);
                    return;
                }
                let req: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                if let Some(d) = s.details.get_mut(&id) {
                    d["needs_you"] = Value::Null;
                    d["status"] = json!("in_progress");
                    d["revision"] = json!("rev-next");
                    d["log"].as_array_mut().unwrap().push(json!({"time":"2027-01-01 14:10","by":"user","text":req["text"].as_str().unwrap_or("Answered"),"images":[]}));
                }
                let ticket = s.details.get(&id).cloned().unwrap_or(Value::Null);
                write_json(&mut conn, "200 OK", &json!({"ticket": ticket, "session": {"id":"s1","title":"Smoke session","busy":false,"archived":false}, "created": false}).to_string());
                return;
            }
            ("POST", Some("start")) => {
                if seen.lock().unwrap().scenario.start_fails {
                    write_json(&mut conn, "500 Internal Server Error", r#"{"error":"The start failed."}"#);
                    return;
                }
                let mut s = seen.lock().unwrap();
                if let Some(d) = s.details.get_mut(&id) {
                    d["status"] = json!("in_progress");
                    d["revision"] = json!("rev-next");
                }
                let ticket = s.details.get(&id).cloned().unwrap_or(Value::Null);
                write_json(&mut conn, "200 OK", &json!({"ticket": ticket, "session": {"id":"s1","title":"Smoke session","busy":true,"archived":false}, "created": true}).to_string());
                return;
            }
            ("POST", Some("comment")) => {
                let mut s = seen.lock().unwrap();
                let req: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                if let Some(d) = s.details.get_mut(&id) {
                    d["log"].as_array_mut().unwrap().push(json!({"time":"2027-01-01 14:11","by":"user","text":req["text"].as_str().unwrap_or(""),"images":[]}));
                }
                let response = s.details.get(&id).cloned().unwrap_or(Value::Null);
                write_json(&mut conn, "200 OK", &response.to_string());
                return;
            }
            _ => { write_json(&mut conn, "404 Not Found", "{}"); return; }
        }
    }
    if bare == "/api/ticket" {
        match method.as_str() {
            "GET" => {
                let s = seen.lock().unwrap();
                let mut list = s.list.clone();
                if let Some(pid) = query.split('&').find_map(|p| p.strip_prefix("project=")) {
                    if pid == "global" {
                        list.retain(|t| t["project_id"].is_null());
                    } else {
                        list.retain(|t| t["project_id"].as_str() == Some(pid));
                    }
                }
                write_json(&mut conn, "200 OK", &json!({"tickets": list}).to_string());
                return;
            }
            "POST" => {
                let req: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                let id = "NEW-1";
                let pid = req["project"].as_str();
                let (p, pname) = project(pid);
                let mut s = seen.lock().unwrap();
                let sum = summary(id, req["title"].as_str().unwrap_or("Untitled"), pid, "todo", None, now(), now(), None, false);
                let mut d = detail(&sum, pid);
                d["goal"] = req["goal"].clone();
                d["project_id"] = p.clone();
                d["project_name"] = pname.clone();
                d["run_in"] = req.get("run_in").cloned().unwrap_or(json!("checkout"));
                s.list.push(sum.clone());
                s.details.insert(id.to_owned(), d.clone());
                write_json(&mut conn, "201 Created", &d.to_string());
                return;
            }
            _ => {}
        }
    }
    let reply = match (method.as_str(), bare.as_str()) {
        ("GET", "/api/info") => Some(r#"{"pid":4242,"home":"/tmp/nexus-rune-phone/home","version":"0.10.0","api_version":{"major":1,"minor":8}}"#.into()),
        ("GET", "/api/snapshot") => {
            let sessions = json!([
                {"id":"s1","project_id":"p1","title":"Clean the generated files","agent":"build","model":"copilot/gpt-6-luna","effort":"medium","status":"idle","revision":1,"created":1.0,"updated":now()-120.0,"last_user_message_at":now()-120.0,"archived":false,"directory":"/tmp/nexus"},
                {"id":"s2","project_id":"p1","title":"Speed up the release build","agent":"build","model":"copilot/gpt-6-luna","effort":"medium","status":"busy","revision":1,"created":2.0,"updated":now()-30.0,"last_user_message_at":now()-30.0,"archived":false,"directory":"/tmp/nexus"}
            ]);
            Some(json!({
                "watermark": {"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0},
                "projects":[{"id":"p1","name":"nexus","path":"/tmp/nexus","position":0,"status":"current","created":1.0},{"id":"p2","name":"rune","path":"/tmp/rune","position":1,"status":"current","created":2.0}],
                "sessions": sessions, "running": ["s2"], "approvals": [], "questions": []
            }).to_string())
        }
        ("GET", "/api/model") => Some(r#"{"models":[{"ref":"copilot/gpt-6-luna","context":1050000,"efforts":["low","medium","high"]}]}"#.into()),
        ("GET", "/api/config") => Some(r#"{"values":{"manager":{"enabled":true,"mode":"cascade","model":"copilot/gpt-6-luna"},"notifications":{"sound":true}},"revision":"rev1"}"#.into()),
        ("GET", "/api/manager") => Some(r#"{"enabled":true,"session_id":"mgr1","consent":{"provider":"copilot","version":"v2","required":false,"accepted_at":1.0,"notice":""},"live_consent":{"provider":"codex","version":"v1","required":false,"accepted_at":1.0,"notice":""},"call":null}"#.into()),
        ("GET", "/api/provider") => Some(r#"[{"id":"copilot","label":"GitHub Copilot","connected":true}]"#.into()),
        ("GET", "/api/voice") => Some(r#"{"stt":{"repo":"x","state":"absent","size":0},"tts":{"repo":"y","state":"absent","size":0}}"#.into()),
        ("GET", "/api/services") | ("GET", "/api/browser") => Some("{}".into()),
        _ => None,
    };
    match reply {
        Some(json) => write_json(&mut conn, "200 OK", &json),
        None => { let _ = conn.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"); }
    }
}

struct Run {
    elements: Vec<Value>,
    requests: Vec<(String, String, String)>,
    texts: Vec<String>,
}

impl Run {
    fn keyed(&self, key: &str) -> bool { self.elements.iter().any(|e| e.get("key").and_then(Value::as_str) == Some(key)) }
    fn el(&self, key: &str) -> Option<&Value> { self.elements.iter().find(|e| e.get("key").and_then(Value::as_str) == Some(key)) }
    fn asked(&self, method: &str, path: &str) -> bool { self.requests.iter().any(|r| r.0 == method && r.1 == path) }
    fn count(&self, method: &str, path: &str) -> usize { self.requests.iter().filter(|r| r.0 == method && r.1 == path).count() }
    fn body(&self, method: &str, path: &str) -> Value {
        let raw = self.requests.iter().find(|r| r.0 == method && r.1 == path)
            .unwrap_or_else(|| panic!("{method} {path} was not sent: {:?}", self.requests.iter().map(|r| &r.0).collect::<Vec<_>>())).2.clone();
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("{method} {path} body is not JSON: {e}: {raw}"))
    }
    fn has_text(&self, t: &str) -> bool { self.texts.iter().any(|x| x.contains(t)) }
}

fn run(name: &str, size: &str, theme: &str, script: &str, at: &str, scenario: Scenario, scale: Option<&str>) -> Run {
    let dictation = scenario.dictation;
    let (list, details) = fixture(scenario.kind, scenario.long);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Seen { requests: Vec::new(), scenario, answered_once: false, list, details }));
    let log = seen.clone();
    thread::spawn(move || for conn in listener.incoming().flatten() {
        let seen = log.clone();
        thread::spawn(move || serve(conn, seen));
    });
    let dir = std::env::temp_dir().join(format!("nexus-rune-phone-board-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (tree, snap, file) = (dir.join("tree.json"), dir.join("shot.png"), dir.join("script.json"));
    std::fs::write(&file, script).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
    cmd.args(["--realtime", "--at", at, "--size", size, "--theme", theme, "--snap"]).arg(&snap).arg("--tree").arg(&tree)
        .arg("--script").arg(&file)
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env_remove("NEXUS_RUNE_SESSION");
    if let Some(scale) = scale { cmd.env("NEXUS_RUNE_TEXT_SCALE", scale); } else { cmd.env_remove("NEXUS_RUNE_TEXT_SCALE"); }
    if let Some(mode) = dictation { cmd.env("NEXUS_RUNE_DICTATION_DISPLAY_TEST", mode); }
    else { cmd.env_remove("NEXUS_RUNE_DICTATION_DISPLAY_TEST"); }
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    if !name.starts_with("snap-") {
        let keep = std::path::Path::new("/tmp/nexus-tickets/phone");
        let _ = std::fs::create_dir_all(keep);
        let _ = std::fs::copy(&snap, keep.join(format!("{name}.png")));
        if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
            let _ = std::fs::create_dir_all(&keep);
            let _ = std::fs::copy(&snap, std::path::Path::new(&keep).join(format!("{name}.png")));
        }
    }
    let v: Value = serde_json::from_slice(&std::fs::read(&tree).unwrap()).unwrap();
    let elements = v["elements"].as_array().unwrap().clone();
    let texts = elements.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str()).map(str::to_owned)).collect();
    let requests = seen.lock().unwrap().requests.clone();
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements, requests, texts }
}

const OPEN_BOARD: &str = r#"[{"t":1.0,"type":"tap","key":"Board"}]"#;
fn board_then(more: &str) -> String { format!(r#"[{{"t":1.0,"type":"tap","key":"Board"}}{more}]"#) }

#[test]
fn tab_order_and_waiting_mark() {
    let r = run("tab-mark", "320x568", "light", OPEN_BOARD, "2.4", Scenario { kind: "main", ..Default::default() }, Some("1.3"));
    let tabs: Vec<&str> = ["Sessions", "Board", "Manager", "Settings"].into_iter().filter(|k| r.keyed(k)).collect();
    assert_eq!(tabs.len(), 4, "all four tabs exist: {tabs:?}");
    let x = |k: &str| r.el(k).unwrap()["rect"][0].as_f64().unwrap();
    let mut sorted = tabs.clone();
    sorted.sort_by(|a, b| x(a).total_cmp(&x(b)));
    assert_eq!(tabs, sorted, "tab order");
    assert!(!r.keyed("board-badge"), "the tab you are on has no mark: {:?}", r.texts);
    let r = run("tab-mark-elsewhere", "320x568", "light", "[]", "2.4", Scenario { kind: "main", ..Default::default() }, Some("1.3"));
    assert!(r.keyed("board-badge"), "from another tab the Board shows the waiting mark: {:?}", r.texts);
}

#[test]
fn opening_a_ticket_and_answering_with_option_and_text() {
    let script = board_then(r#",{"t":1.9,"type":"tap","key":"NEX-1"},{"t":3.1,"type":"tap","key":"board-panel-option-NEX-1-2"},{"t":3.3,"type":"tap","key":"board-panel-input-NEX-1"},{"t":3.5,"type":"type","text":"Keep for now"},{"t":4.8,"type":"tap","key":"board-panel-send-answer"}"#);
    let r = run("answer", "390x844", "light", &script, "6.0", Scenario { kind: "main", ..Default::default() }, None);
    assert_eq!(r.body("POST", "/api/ticket/NEX-1/answer"), json!({"option": 2, "text": "Keep for now"}));
    assert!(r.has_text("Keep for now"), "the answer is on the ticket page: {:?}", r.texts);
}

#[test]
fn send_back_without_text_is_refused_and_accept_sends_the_revision() {
    let script = board_then(r#",{"t":1.9,"type":"tap","key":"NEX-2"},{"t":3.2,"type":"tap","key":"board-panel-send-back"}"#);
    let r = run("send-back-empty", "390x844", "light", &script, "4.5", Scenario { kind: "main", ..Default::default() }, None);
    assert!(!r.asked("POST", "/api/ticket/NEX-2/answer"), "empty Send back must not post");
    assert!(r.has_text("Write what to send back."), "{:?}", r.texts);
    assert!(r.keyed("failure"), "the refusal is on the failure line");

    let script = board_then(r#",{"t":1.9,"type":"tap","key":"NEX-2"},{"t":3.2,"type":"tap","key":"board-panel-accept"}"#);
    let r = run("accept", "390x844", "light", &script, "4.5", Scenario { kind: "main", ..Default::default() }, None);
    assert_eq!(r.body("PATCH", "/api/ticket/NEX-2"), json!({"status": "done", "revision": "rev-nex-2"}));
    assert!(r.has_text("Done"), "the ticket shows its new state: {:?}", r.texts);
}

#[test]
fn text_kept_after_an_error_and_an_event() {
    let script = board_then(r#",{"t":1.9,"type":"tap","key":"NEX-1"},{"t":3.2,"type":"tap","key":"board-panel-input-NEX-1"},{"t":3.4,"type":"type","text":"keep this text"},{"t":4.6,"type":"tap","key":"board-panel-send-answer"}"#);
    let r = run("error-line", "390x844", "light", &script, "5.4", Scenario { kind: "main", answer_error_once: true, event_ms: None, long: false, start_fails: false, dictation: None }, None);
    assert!(r.keyed("failure"), "the error is on the failure line");
    assert!(r.has_text("Could not send the answer."), "{:?}", r.texts);
    assert!(r.has_text("keep this text"), "typed text stays after the error: {:?}", r.texts);

    let script = board_then(r#",{"t":1.9,"type":"tap","key":"NEX-1"},{"t":3.2,"type":"tap","key":"board-panel-input-NEX-1"},{"t":3.4,"type":"type","text":"keep this text"}"#);
    let r = run("event-keeps-text", "390x844", "light", &script, "6.4", Scenario { kind: "main", answer_error_once: false, event_ms: Some(3600), long: false, start_fails: false, dictation: None }, None);
    assert!(r.count("GET", "/api/ticket/NEX-1") >= 2, "the event refetched the ticket");
    assert!(r.has_text("Updated while the ticket page was open."), "{:?}", r.texts);
    assert!(r.has_text("keep this text"), "typed text stays after the event: {:?}", r.texts);
}

#[test]
fn back_returns_to_the_board_list() {
    let script = r#"[{"t":1.0,"type":"tap","key":"Board"},{"t":1.9,"type":"tap","key":"NEX-1"},{"t":3.2,"type":"tap","key":"back"}]"#;
    let r = run("back-list", "390x844", "light", script, "4.8", Scenario { kind: "main", ..Default::default() }, None);
    assert!(!r.keyed("ticket-header"), "Back returned to the board list");
    assert!(r.keyed("NEX-1"), "the list is back");
}

#[test]
fn new_ticket_sheet_creates_and_starts() {
    let script = board_then(r#",{"t":1.8,"type":"tap","key":"board-new"},{"t":2.6,"type":"tap","key":"ticket-new-title"},{"t":2.8,"type":"type","text":"Phone ticket"},{"t":3.2,"type":"tap","key":"ticket-new-goal"},{"t":3.4,"type":"type","text":"Do the phone thing"},{"t":4.6,"type":"tap","key":"ticket-new-create-start"}"#);
    let r = run("new-ticket", "390x844", "light", &script, "6.2", Scenario { kind: "main", ..Default::default() }, None);
    let body = r.body("POST", "/api/ticket");
    assert_eq!(body["title"], "Phone ticket");
    assert_eq!(body["goal"], "Do the phone thing");
    assert!(r.asked("POST", "/api/ticket/NEW-1/start"), "Create and start starts it");
    assert!(r.keyed("ticket-header"), "the new ticket's page opens on the phone");
}

#[test]
fn creating_a_ticket_on_the_phone_opens_its_page_and_back_returns_to_the_list() {
    for (button, starts) in [("ticket-new-create", false), ("ticket-new-create-start", true)] {
        let form = format!(r#",{{"t":1.8,"type":"tap","key":"board-new"}},{{"t":2.6,"type":"tap","key":"ticket-new-title"}},{{"t":2.8,"type":"type","text":"Phone ticket"}},{{"t":3.2,"type":"tap","key":"ticket-new-goal"}},{{"t":3.4,"type":"type","text":"Do the phone thing"}},{{"t":4.6,"type":"tap","key":"{button}"}}"#);
        let r = run(&format!("phone-create-{button}"), "390x844", "light", &board_then(&form), "6.4", Scenario { kind: "main", ..Default::default() }, None);
        assert_eq!(r.body("POST", "/api/ticket")["title"], "Phone ticket");
        assert_eq!(r.asked("POST", "/api/ticket/NEW-1/start"), starts, "{button}: only Create and start starts the ticket");
        assert!(r.keyed("ticket-header"), "{button}: the new ticket's page opens");
        assert!(r.has_text("NEW-1") && r.has_text("Phone ticket"), "{button}: the page shows the new ticket");

        let back = format!(r#"{form},{{"t":5.8,"type":"tap","key":"back"}}"#);
        let r = run(&format!("phone-create-back-{button}"), "390x844", "light", &board_then(&back), "7.8", Scenario { kind: "main", ..Default::default() }, None);
        assert!(r.keyed("NEW-1"), "{button}: Back returns to the list with the new ticket");
        assert!(!r.keyed("ticket-header"), "{button}: Back left the ticket page");
    }
}

#[test]
fn a_failed_start_opens_the_new_ticket_and_shows_the_error() {
    let script = board_then(r#",{"t":1.8,"type":"tap","key":"board-new"},{"t":2.6,"type":"tap","key":"ticket-new-title"},{"t":2.8,"type":"type","text":"Phone ticket"},{"t":4.6,"type":"tap","key":"ticket-new-create-start"}"#);
    let r = run("phone-create-start-error", "390x844", "light", &script, "6.8", Scenario { kind: "main", start_fails: true, ..Default::default() }, None);
    assert_eq!(r.body("POST", "/api/ticket")["title"], "Phone ticket");
    assert!(r.asked("POST", "/api/ticket/NEW-1/start"), "Create and start tried to start it");
    assert!(r.keyed("ticket-header"), "the created ticket's page stays open");
    assert!(r.keyed("failure"), "the start error is on the failure line");
    assert!(r.has_text("was created but not started"), "{:?}", r.texts);
}

#[test]
fn lazy_rows_with_200_tickets_and_scroll_survival() {
    let script = r#"[{"t":1.0,"type":"tap","key":"Board"},{"t":2.2,"type":"scroll","x":195,"y":400,"dy":-40000,"dur":0.25}]"#;
    let r = run("lazy-end", "390x844", "light", script, "3.8", Scenario { kind: "many", ..Default::default() }, None);
    let mounted = r.elements.iter().filter(|e| e.get("key").and_then(Value::as_str).is_some_and(|k| k.starts_with("T-"))).count();
    assert!(mounted > 0 && mounted <= 40, "mounted ticket rows stayed bounded: {mounted}");
    let ids: Vec<String> = r.elements.iter().filter_map(|e| e.get("key").and_then(Value::as_str)).filter(|k| k.starts_with("T-")).map(str::to_owned).collect();
    assert!(r.keyed("T-199"), "scrolling to the end mounts the last ticket; mounted: {ids:?}");

    let script = r#"[{"t":1.0,"type":"tap","key":"Board"},{"t":2.0,"type":"scroll","x":195,"y":400,"dy":-2600,"dur":0.2},{"t":3.0,"type":"tap","key":"Settings"},{"t":3.8,"type":"tap","key":"Board"}]"#;
    let r = run("lazy-return", "390x844", "light", script, "5.2", Scenario { kind: "many", ..Default::default() }, None);
    let mounted = r.elements.iter().filter(|e| e.get("key").and_then(Value::as_str).is_some_and(|k| k.starts_with("T-"))).count();
    assert!(mounted > 0 && mounted <= 40, "mounted ticket rows stayed bounded after returning: {mounted}");
    assert!(!r.keyed("T-000"), "returning to the tab keeps the scroll position instead of jumping to the top");
}

#[test]
fn every_option_is_reachable_by_scrolling_at_320_large_text() {
    for (option, dy) in [(1, -220), (2, -360), (3, -520), (4, -900)] {
        let script = board_then(&format!(r#",{{"t":1.9,"type":"tap","key":"NEX-1"}},{{"t":3.0,"type":"scroll","x":160,"y":240,"dy":{dy},"dur":0.2}},{{"t":4.0,"type":"tap","key":"board-panel-option-NEX-1-{option}"}},{{"t":4.8,"type":"tap","key":"board-panel-send-answer"}}"#));
        let r = run(&format!("option-{option}-scroll"), "320x568", "light", &script, "6.0", Scenario { kind: "main", ..Default::default() }, Some("1.3"));
        assert_eq!(r.body("POST", "/api/ticket/NEX-1/answer"), json!({"option": option}), "option {option} reachable by scrolling the page");
    }

    let script = board_then(r#",{"t":1.9,"type":"tap","key":"NEX-1"},{"t":2.8,"type":"tap","key":"board-panel-send-answer"},{"t":3.4,"type":"scroll","x":160,"y":240,"dy":-360,"dur":0.2},{"t":4.4,"type":"tap","key":"board-panel-option-NEX-1-2"}"#);
    let r = run("option-2-shown", "320x568", "light", &script, "5.6", Scenario { kind: "main", ..Default::default() }, Some("1.3"));
    assert!(!r.asked("POST", "/api/ticket/NEX-1/answer"), "Send answer is disabled until an option or text is there");
    assert!(r.asked("GET", "/api/ticket/NEX-1"), "{:?}", r.texts);
}

#[test]
fn a_comment_box_works_after_scrolling_a_long_ticket_page() {
    let script = board_then(r#",{"t":1.9,"type":"tap","key":"NEX-4"},{"t":3.2,"type":"scroll","x":195,"y":400,"dy":-6000,"dur":0.25},{"t":4.4,"type":"tap","key":"board-panel-comment-NEX-4"},{"t":4.6,"type":"type","text":"Phone comment"},{"t":5.6,"type":"tap","key":"board-panel-comment-button"}"#);
    let r = run("long-comment", "390x844", "light", &script, "6.8", Scenario { kind: "main", long: true, ..Default::default() }, None);
    assert_eq!(r.body("POST", "/api/ticket/NEX-4/comment"), json!({"text": "Phone comment"}), "typed comment reaches Core");
}

#[test]
fn phone_board_snapshots() {
    let keep = std::path::Path::new("/tmp/nexus-tickets/phone");
    let _ = std::fs::create_dir_all(keep);
    let board = r#"[{"t":1.0,"type":"tap","key":"Board"},{"t":1.7,"type":"tap","key":"project"},{"t":2.3,"type":"tap","key":"all"}]"#;
    let open = |id: &str| format!(r#"[{{"t":1.0,"type":"tap","key":"Board"}},{{"t":1.9,"type":"tap","key":"{id}"}}]"#);
    let new = r#"[{"t":1.0,"type":"tap","key":"Board"},{"t":1.8,"type":"tap","key":"board-new"}]"#;
    let empty = r#"[{"t":1.0,"type":"tap","key":"Board"}]"#;
    for theme in ["light", "dark"] {
        for (tag, size) in [("320", "320x568"), ("390", "390x844"), ("430", "430x932")] {
            for (name, script, kind, scale) in [
                ("list", board.to_owned(), "main", None),
                ("empty", empty.to_owned(), "empty", None),
                ("decision", open("NEX-1"), "main", None),
                ("review", open("NEX-2"), "main", None),
                ("running", open("NEX-3"), "main", None),
                ("new-ticket", new.to_owned(), "main", None),
            ] {
                let at = if name == "list" { "4.0" } else if name == "new-ticket" { "3.4" } else { "4.2" };
                let r = run(&format!("board-{name}-{tag}-{theme}"), size, theme, &script, at, Scenario { kind, ..Default::default() }, scale);
                assert!(r.keyed("phone"), "{name}: not the phone layout");
            }
        }
        for (tag, size) in [("320", "320x568"), ("390", "390x844"), ("430", "430x932")] {
            let script = board.to_owned();
            let r = run(&format!("board-list-{tag}-{theme}-large"), size, theme, &script, "4.0", Scenario { kind: "main", ..Default::default() }, Some("1.3"));
            assert!(r.keyed("phone"));
            let script = open("NEX-1");
            let r = run(&format!("board-decision-{tag}-{theme}-large"), size, theme, &script, "4.2", Scenario { kind: "main", ..Default::default() }, Some("1.3"));
            assert!(r.keyed("phone"));
        }
    }
}

#[test]
fn ticket_menu_moves_and_deletes_only_after_confirming() {
    let script = board_then(r#",{"t":1.9,"type":"tap","key":"NEX-1"},{"t":3.0,"type":"tap","key":"ticket-menu"},{"t":3.8,"type":"tap","key":"board-panel-move-done"}"#);
    let r = run("menu-move", "390x844", "light", &script, "5.2", Scenario { kind: "main", ..Default::default() }, None);
    assert_eq!(r.body("PATCH", "/api/ticket/NEX-1"), json!({"status": "done", "revision": "rev-nex-1"}));

    let script = board_then(r#",{"t":1.9,"type":"tap","key":"NEX-1"},{"t":3.0,"type":"tap","key":"ticket-menu"},{"t":3.8,"type":"tap","key":"board-panel-delete"}"#);
    let r = run("menu-delete-ask", "390x844", "light", &script, "5.0", Scenario { kind: "main", ..Default::default() }, None);
    assert!(!r.asked("DELETE", "/api/ticket/NEX-1"), "Delete asks first");
    assert!(r.keyed("ticket-delete-confirm"), "the confirmation sheet is shown");

    let script = board_then(r#",{"t":1.9,"type":"tap","key":"NEX-1"},{"t":3.0,"type":"tap","key":"ticket-menu"},{"t":3.8,"type":"tap","key":"board-panel-delete"},{"t":4.6,"type":"tap","key":"board-panel-delete-confirm-button"}"#);
    let r = run("menu-delete", "390x844", "light", &script, "6.2", Scenario { kind: "main", ..Default::default() }, None);
    assert!(r.asked("DELETE", "/api/ticket/NEX-1"), "confirming deletes the ticket");
    assert!(!r.keyed("ticket-header"), "the deleted ticket page closes");
    assert!(r.keyed("Board"), "the Board list is shown");
}

#[test]
fn a_picture_opens_the_phone_viewer() {
    let script = board_then(r#",{"t":1.9,"type":"tap","key":"NEX-1"},{"t":3.2,"type":"tap","key":"board-panel-image-NEX-1-0"}"#);
    let r = run("picture", "390x844", "light", &script, "4.8", Scenario { kind: "main", ..Default::default() }, None);
    assert!(r.keyed("image-preview-dialog"), "the viewer opens over the ticket");
    assert!(r.keyed("image-preview-close"), "the viewer has a close button");
}

#[test]
fn the_phone_ticket_sheet_has_the_mic_and_live_dictation_preview() {
    let script = board_then(r#",{"t":1.8,"type":"tap","key":"board-new"}"#);
    let rest = run("dictation-phone-rest", "390x844", "light", &script, "3.0", Scenario { kind: "main", ..Default::default() }, None);
    let mic = rest.el("ticket-new-mic").expect("the phone ticket sheet has a mic button");
    assert_eq!(mic["label"].as_str(), Some("Dictate the ticket"));
    assert!(rest.keyed("ticket-new-goal"));
    assert!(!rest.has_text("Listening…"));

    let preview = run("dictation-phone-preview", "390x844", "light", &script, "3.2",
        Scenario { kind: "main", dictation: Some("ticket-text"), ..Default::default() }, None);
    assert!(preview.has_text("hello from dictation"), "{:?}", preview.texts);
    assert!(preview.keyed("ticket-new-mic"));
}
