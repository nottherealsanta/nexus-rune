//! A Manager session has a real composer: a violet "Manager" label, the session's model and effort, plain sends
//! to `POST /api/session/{id}/prompt`, no steer or queue, no agent/model/effort pickers, no directory line, and a
//! read-only note when archived.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

type Log = Arc<Mutex<Vec<String>>>;

fn manager_session(archived: bool, with_model: bool) -> Value {
    let mut v = json!({"id":"m1","project_id":null,"kind":"manager","title":"Manager episode","agent":"build","status":"idle","revision":2,
        "created":2.0,"updated":2.0,"archived":archived,"tools":[],"disabled_tools":[],"directory":"/tmp/should-not-show"});
    if with_model { v["model"] = json!("anthropic/claude-x"); v["effort"] = json!("high"); }
    v
}

fn answer(mut stream: TcpStream, log: Log, archived: bool, with_model: bool) {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = stream.read(&mut buf).unwrap_or(0);
        if n == 0 { break; }
        raw.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&raw).to_string();
        if let Some(head) = text.split_once("\r\n\r\n") {
            let len = head.0.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
            if head.1.len() >= len { break; }
        }
    }
    let request = String::from_utf8_lossy(&raw).to_string();
    let method = request.split_whitespace().next().unwrap_or("GET").to_owned();
    let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let path_only = path.split('?').next().unwrap_or(&path).to_owned();
    let body = request.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()).unwrap_or_default();
    log.lock().unwrap().push(format!("{method} {path_only} {body}"));
    if path_only == "/api/event" {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-mc\"}\n\n");
        return;
    }
    let session = manager_session(archived, with_model);
    let json = match path_only.as_str() {
        "/api/info" => r#"{"pid":4242,"home":"/tmp/nexus-rune-mc/home","version":"0.10.0","api_version":{"major":1,"minor":7}}"#.into(),
        "/api/snapshot" => serde_json::to_string(&json!({
            "watermark":{"generation":"log_mc","head":1,"head_cursor":"log_mc:1","floor":0},
            "projects":[{"id":"p1","name":"alpha","path":"/tmp/nexus-rune-mc","position":0,"status":"current","created":1.0}],
            "sessions":[session],"running":[],"approvals":[],"questions":[]
        })).unwrap(),
        "/api/model" => r#"{"models":[]}"#.into(),
        "/api/config" => r#"{"values":{},"revision":"rev1"}"#.into(),
        "/api/manager" => r#"{"enabled":true,"call":null}"#.into(),
        "/api/project/p1/worktrees" => r#"{"worktrees":[]}"#.into(),
        "/api/session/m1/open" => serde_json::to_string(&json!({"session": session,
            "messages":[{"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"Plan the release"}]}],
            "messages_more":false,"turns":[],"starting":null})).unwrap(),
        "/api/session/m1/prompt" => "{}".into(),
        "/api/services" | "/api/browser" => "{}".into(),
        _ => String::new(),
    };
    if json.is_empty() {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    } else {
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", json.len(), json);
    }
}

struct Run { elements: Vec<Value>, log: Vec<String> }

impl Run {
    fn has_key(&self, key: &str) -> bool { self.elements.iter().any(|e| e["key"].as_str() == Some(key)) }
    fn has_text(&self, text: &str) -> bool { self.elements.iter().any(|e| e["text"].as_str() == Some(text)) }
    fn text_of(&self, key: &str) -> Option<String> {
        self.elements.iter().find(|e| e["key"].as_str() == Some(key)).and_then(|e| e["text"].as_str().map(str::to_owned))
    }
    fn prompts(&self) -> Vec<&String> { self.log.iter().filter(|l| l.starts_with("POST /api/session/m1/prompt")).collect() }
}

fn run(name: &str, script: &str, archived: bool, with_model: bool, size: &str) -> Run {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    thread::spawn(move || for conn in listener.incoming().flatten() {
        let seen = seen.clone();
        thread::spawn(move || answer(conn, seen, archived, with_model));
    });
    let dir = std::env::temp_dir().join(format!("nexus-rune-mc-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let (tree, snap, file) = (dir.join("tree.json"), dir.join("shot.png"), dir.join("script.json"));
    std::fs::write(&file, script).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", "4.0", "--size", size, "--snap"]).arg(&snap).arg("--tree").arg(&tree).arg("--script").arg(&file)
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "m1")
        .output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(&snap, std::path::Path::new(&keep).join(format!("manager-composer-{name}.png")));
    }
    let value: Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).expect("tree is JSON");
    let elements = value["elements"].as_array().expect("elements").clone();
    let log = log.lock().unwrap().clone();
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements, log }
}

#[test]
fn a_manager_session_has_a_manager_composer_with_core_defaults_and_no_directory() {
    let r = run("defaults", "[]", false, false, "1200x800");
    assert!(r.has_key("composer") && !r.has_key("manager-note"));
    assert_eq!(r.text_of("agent").as_deref().or(Some("")), Some(""), "the label is a child of the chip");
    assert!(r.has_text("Manager"), "the label reads Manager");
    assert!(r.has_text("gpt-6-luna"), "the default model shows");
    assert!(r.has_text("medium"), "the default effort shows");
    assert!(!r.has_text("Build"), "not the stored agent");
    assert!(r.elements.iter().all(|e| !e["text"].as_str().is_some_and(|t| t.contains("should-not-show"))), "no directory line");
}

#[test]
fn a_manager_session_shows_its_own_model_and_effort() {
    let r = run("own", "[]", false, true, "1200x800");
    assert!(r.has_text("high") && !r.has_text("medium"));
}

#[test]
fn send_posts_a_plain_prompt_and_a_bang_is_plain_text() {
    let r = run("send", r#"[{"t":1.5,"type":"tap","key":"composer"},{"t":1.8,"type":"type","text":"!ls -la"},{"t":2.4,"type":"tap","key":"send"}]"#, false, false, "1200x800");
    let prompts = r.prompts();
    assert_eq!(prompts.len(), 1, "{:?}", r.log);
    assert!(prompts[0].contains(r#""text":"!ls -la""#) && prompts[0].contains(r#""mode":"send""#), "{}", prompts[0]);
    assert!(r.has_text("Manager"), "the label stays Manager for a ! draft, never Shell");
    assert!(!r.has_text("Shell"));
}

#[test]
fn steer_queue_and_interrupt_are_refused_with_a_toast() {
    let r = run("steer", r#"[{"t":1.5,"type":"tap","key":"composer"},{"t":1.8,"type":"type","text":"hello"},{"t":2.4,"type":"key","name":"Enter","alt":true}]"#, false, false, "1200x800");
    assert!(r.prompts().is_empty(), "{:?}", r.log);
    assert!(r.has_text("Steer and queue are not available for Manager sessions"));
}

#[test]
fn the_agent_model_and_effort_chips_open_nothing() {
    let r = run("chips", r#"[{"t":1.5,"type":"tap","key":"agent"},{"t":2.0,"type":"tap","key":"model"},{"t":2.5,"type":"tap","key":"effort"}]"#, false, false, "1200x800");
    assert!(!r.has_key("picker"), "no picker opens");
}

#[test]
fn an_archived_manager_session_is_read_only() {
    let r = run("archived", "[]", true, false, "1200x800");
    assert!(r.has_text("Archived Manager session"));
    assert!(!r.has_key("composer"));
}

#[test]
fn the_phone_composer_reads_manager_too() {
    let r = run("phone", "[]", false, false, "390x844");
    assert!(r.has_key("composer") && !r.has_key("manager-note"));
    assert!(r.has_text("Manager"));
}
