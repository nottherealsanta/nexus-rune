//! Headless `/btw` and Automations dialog runs against a fake Core: a tiny HTTP server answers the
//! endpoints the client reads, and the built binary opens each dialog from the composer's slash
//! command, then writes its rendered tree back. These live apart from `headless_smoke.rs` so the two
//! feature ports can land without touching the same test file.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Smoke session","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}"#;

fn automations() -> &'static str {
    r#"{"automations":[
        {"id":"a1","project_id":"p1","scope":"project","name":"Nightly check","schedule":"every 30m","active":true,"enabled":true,
         "description":"Checks new issues","condition":{"summary":"new issues"},"path":"/tmp/nexus-rune-smoke/.nexus/automations/a1.md",
         "last":{"status":"started","sessions":["run1"]},"repeat":"new","batch":"one","run_in":"checkout",
         "limits":{"steps":10,"minutes":5},"agent":"build","model":"x/y"},
        {"id":"a2","project_id":"p1","scope":"global","name":"Global sweep","schedule":"daily","active":false,"paused":true,"enabled":true,
         "last":{"status":"skipped"},"condition":{},"path":"/tmp/nexus-rune-smoke/.nexus/automations/a2.md"}
    ]}"#
}

fn serve(path: &str) -> Option<String> {
    let path = path.split('?').next().unwrap_or(path);
    Some(match path {
        "/api/info" => r#"{"pid":4242,"home":"/tmp/nexus-rune-smoke/home","version":"0.10.0","api_version":{"major":1,"minor":7}}"#.into(),
        "/api/snapshot" => format!(
            r#"{{"watermark":{{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}}],
                "sessions":[{SESSION}],"running":[],"approvals":[],"questions":[]}}"#
        ),
        "/api/model" => r#"{"models":[{"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1050000,"efforts":["low","medium","high"]}]}"#.into(),
        "/api/config" => r#"{"values":{},"revision":"rev1"}"#.into(),
        "/api/manager" => r#"{"enabled":false}"#.into(),
        "/api/project/p1/prompts" => r#"{"prompts":[]}"#.into(),
        "/api/project/p1/worktrees" => r#"{"worktrees":[{"path":"/tmp/nexus-rune-smoke","branch":"main","main":true}]}"#.into(),
        "/api/session/s1/open" => format!(
            r#"{{"session":{SESSION},
                "messages":[
                    {{"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{{"type":"text","text":"smoke prompt"}}]}},
                    {{"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[{{"type":"text","text":"smoke reply"}}]}}
                ],"messages_more":false,"turns":[],"starting":null}}"#
        ),
        "/api/session/s1/context" => r#"{"used":0,"window":0}"#.into(),
        "/api/session/s1/input" => r#"{"inputs":[],"held":false}"#.into(),
        "/api/session/s1/seen" => String::new(),
        // `/btw`: the side session and its polled state.
        "/api/session/s1/btw" => r#"{"session":"bs1","inherited":7,"inherited_context":"{\"messages\":[{\"role\":\"user\",\"parts\":[{\"type\":\"text\",\"text\":\"settled context\"}]}]}"}"#.into(),
        "/api/session/bs1/btw" => r#"{"head":5,"inherited":7,"calls":1,"running":false,
            "partial":{"request_id":"r","seq":1,"parts":[{"type":"text","text":"partial answer"}]},
            "messages":[{"id":"bm1","role":"assistant","parts":[{"type":"text","text":"side answer text"}]}],
            "events":[{"type":"tool_end","data":{"call":{"id":"c1","name":"read"},"result":{"is_error":false}}}]}"#.into(),
        "/api/session/bs1/interrupt" => String::new(),
        // Automations: the list, one automation's details and its actions.
        "/api/automation" => automations().into(),
        "/api/automation/a1" => r#"{"firings":[{"started":100.0,"status":"started","sessions":["run1"],"trigger":"manual",
            "data":{"matched":2,"new":1,"matches":[{"key":"PROJ-1"}],"notifications":[{"title":"Did it","message":"yes"}],
                    "check":{"model":"gpt","input":"is it new?","answer":"yes"}}}]}"#.into(),
        "/api/automation/a2" => r#"{"firings":[]}"#.into(),
        "/api/automation/a1/pause" | "/api/automation/a1/resume" => r#"{"id":"a1"}"#.into(),
        "/api/automation/a1/run" => r#"{"status":"started","sessions":["run2"]}"#.into(),
        _ => return None,
    })
}

type Log = Arc<Mutex<Vec<String>>>;

fn answer(mut stream: TcpStream, log: Log) {
    let mut buf = [0u8; 8192];
    let mut data = Vec::new();
    loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..at]).to_ascii_lowercase();
            let length = head.lines().find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
            if data.len() >= at + 4 + length { break; }
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
    }
    let request = String::from_utf8_lossy(&data).to_owned();
    let path = request.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/").to_owned();
    let method = request.split_whitespace().next().unwrap_or("GET").to_owned();
    log.lock().unwrap().push(format!("{method} {path}"));
    let body = request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    if method == "POST" && path == "/api/session/s1/btw" {
        log.lock().unwrap().push(format!("BTW_BODY {body}"));
    }
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-btw\"}\n\n");
        return;
    }
    match serve(&path) {
        Some(json) => {
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", json.len(), json);
        }
        None => {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        }
    }
}

fn fake_core() -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let seen = seen.clone();
            thread::spawn(move || answer(conn, seen));
        }
    });
    (url, log)
}

struct Run {
    elements: Vec<serde_json::Value>,
    log: Vec<String>,
}

impl Run {
    fn keyed(&self, key: &str) -> bool {
        self.elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
    }
    fn texts(&self) -> Vec<&str> {
        self.elements.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str())).collect()
    }
    fn asked(&self, method: &str, path: &str) -> bool {
        self.log.iter().any(|l| l == &format!("{method} {path}"))
    }
}

fn run_client(name: &str, script: &str, at: &str) -> Run {
    let (url, log) = fake_core();
    let dir = std::env::temp_dir().join(format!("nexus-rune-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let tree = dir.join("tree.json");
    let snap = dir.join("shot.png");
    let script_file = dir.join("script.json");
    std::fs::write(&script_file, script).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", at, "--size", "1200x800", "--snap"]).arg(&snap).arg("--tree").arg(&tree)
        .arg("--script").arg(&script_file)
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1")
        .output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(&snap, std::path::Path::new(&keep).join(format!("{name}.png")));
    }
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).expect("tree is JSON");
    let elements = value["elements"].as_array().expect("elements").clone();
    let log = log.lock().unwrap().clone();
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements, log }
}

/// Tap the composer, type the slash command and press send.
fn slash(command: &str) -> String {
    format!(r#"[{{"t":1.2,"type":"tap","key":"composer"}},{{"t":1.5,"type":"type","text":"{command}"}},{{"t":2.2,"type":"tap","key":"send"}}]"#)
}

#[test]
fn btw_asks_from_the_viewed_session_and_shows_the_side_answer() {
    let r = run_client("btw", &slash("/btw what changed?"), "3.5");
    assert!(r.keyed("btw-body"), "the side-question modal did not open: {:?}", r.texts());
    assert!(r.asked("POST", "/api/session/s1/btw"), "{:?}", r.log);
    assert!(r.asked("GET", "/api/session/bs1/btw"), "{:?}", r.log);
    let body = r.log.iter().find_map(|l| l.strip_prefix("BTW_BODY ")).expect("btw request body");
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["question"], "what changed?");
    assert!(body["request_id"].as_str().is_some_and(|k| !k.is_empty()), "{body}");
    let texts = r.texts();
    for text in [
        "Side question",
        "what changed?",
        "Copy answer",
        "side answer text",
        "Not added to the session's context",
    ] {
        assert!(texts.contains(&text), "missing {text:?}: {texts:?}");
    }
    assert!(texts.contains(&"Finished"), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("1/10 calls")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("1 tool call") && t.contains("finished")), "{texts:?}");
    assert!(r.keyed("btw-tools-fold"), "the finished tool list is folded: {:?}", r.texts());
    assert!(texts.iter().any(|t| t.contains("Inherited context · 7 messages")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("Side transcript · 1 message")), "{texts:?}");
}

#[test]
fn btw_toggles_the_inherited_context_and_the_side_transcript() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/btw what changed?"},{"t":2.2,"type":"tap","key":"send"},{"t":3.0,"type":"key","name":"i"},{"t":3.4,"type":"key","name":"c"}]"#;
    let r = run_client("btw-expand", script, "4.2");
    let texts = r.texts();
    assert!(texts.iter().any(|t| t.contains("Inherited context · 7 messages")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("Side transcript · 1 message")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("settled context")), "inherited context is hidden: {texts:?}");
    assert!(texts.iter().any(|t| t.contains("smoke prompt") || t.contains("side answer text")), "transcript is hidden: {texts:?}");
}

#[test]
fn automations_list_details_and_actions_use_the_core_endpoints() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/automations"},{"t":2.2,"type":"tap","key":"send"},
        {"t":2.9,"type":"key","name":"Enter"},{"t":3.6,"type":"key","name":"r"},{"t":4.2,"type":"key","name":" "}]"#;
    let r = run_client("automations", script, "4.9");
    assert!(r.keyed("automations-list"), "the automations dialog did not open: {:?}", r.texts());
    assert!(r.asked("GET", "/api/automation?project=p1"), "{:?}", r.log);
    assert!(r.asked("GET", "/api/automation/a1"), "{:?}", r.log);
    assert!(r.asked("POST", "/api/automation/a1/run"), "{:?}", r.log);
    assert!(r.asked("POST", "/api/automation/a1/pause"), "{:?}", r.log);
    let texts = r.texts();
    for text in [
        "Automations · This project",
        "Nightly check",
        "every 30m",
        "Checks new issues",
        "Global sweep",
        "Global",
        "paused",
        "last started",
    ] {
        assert!(texts.iter().any(|x| x == &text), "missing {text:?}: {texts:?}");
    }
    // The opened automation's details (its file and recent checks) are shown inline.
    assert!(texts.iter().any(|t| t.contains("Schedule: every 30m") && t.contains("Condition: new issues")),
        "details missing: {texts:?}");
    assert!(texts.iter().any(|t| t.contains("started · 1 session (run now)")), "firing missing: {texts:?}");
}

#[test]
fn automations_scope_switch_reads_all_projects() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/automations"},{"t":2.2,"type":"tap","key":"send"},
        {"t":3.0,"type":"key","name":"a"}]"#;
    let r = run_client("automations-scope", script, "3.8");
    assert!(r.asked("GET", "/api/automation"), "scope switch did not read all projects: {:?}", r.log);
    let texts = r.texts();
    assert!(texts.contains(&"Automations · All projects"), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("a this project")), "{texts:?}");
}

#[test]
fn automations_delete_asks_then_calls_delete() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/automations"},{"t":2.2,"type":"tap","key":"send"},
        {"t":2.9,"type":"key","name":"d"}]"#;
    let ask = run_client("automations-delete-ask", script, "3.6");
    let texts = ask.texts();
    assert!(texts.contains(&"Delete automation"), "no delete confirmation: {texts:?}");
    assert!(texts.iter().any(|t| t == &"Delete Nightly check?"), "{texts:?}");
    assert!(texts.iter().any(|t| t == &"This cannot be undone."), "{texts:?}");
    assert!(!ask.log.iter().any(|l| l.starts_with("DELETE")), "deleted before asking: {:?}", ask.log);

    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/automations"},{"t":2.2,"type":"tap","key":"send"},
        {"t":2.9,"type":"key","name":"d"},{"t":3.6,"type":"key","name":"Enter"}]"#;
    let r = run_client("automations-delete", script, "4.2");
    assert!(r.asked("DELETE", "/api/automation/a1"), "{:?}", r.log);
    assert!(r.texts().iter().any(|t| t.contains("Automation deleted")), "no delete notice: {:?}", r.texts());
}
