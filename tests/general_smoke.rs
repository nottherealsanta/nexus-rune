//! General: not a project and not on the rail; the Manager dropdown's View all sessions lists the Manager's sessions,
//! and a Manager session shows its ordinary timeline with the Manager composer.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::thread;

use serde_json::{Value, json};

fn project_session() -> Value {
    json!({"id":"s1","project_id":"p1","title":"Project work","agent":"build","model":"m/one","effort":"high","status":"idle",
        "revision":3,"created":1.0,"updated":1.0,"archived":false,"tools":[],"disabled_tools":[]})
}

fn manager_session() -> Value {
    json!({"id":"m1","project_id":null,"kind":"manager","title":"Manager episode one","agent":"build","model":"m/one","effort":"high",
        "status":"idle","revision":2,"created":2.0,"updated":2.0,"last_user":2.0,"archived":false,"tools":[],"disabled_tools":[]})
}

fn answer(mut stream: TcpStream, empty: bool) {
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
    let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let path_only = path.split('?').next().unwrap_or(&path).to_owned();
    if path_only == "/api/session" && path.contains("kind=chat") {
        let body = r#"{"error":{"message":"kind must be 'user' or 'manager'"}}"#;
        let _ = write!(stream, "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
        return;
    }
    if path_only == "/api/event" {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-general\"}\n\n");
        return;
    }
    let open = |session: Value| serde_json::to_string(&json!({"session": session,
        "messages":[{"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"Plan the release"}]}],
        "messages_more":false,"turns":[],"starting":null})).unwrap();
    let body: String = match path_only.as_str() {
        "/api/info" => r#"{"pid":4242,"home":"/tmp/nexus-rune-general/home","version":"0.10.0","api_version":{"major":1,"minor":7}}"#.into(),
        "/api/snapshot" => serde_json::to_string(&json!({
            "watermark":{"generation":"log_general","head":1,"head_cursor":"log_general:1","floor":0},
            "projects":[{"id":"p1","name":"alpha","path":"/tmp/nexus-rune-general","position":0,"status":"current","created":1.0}],
            "sessions": if empty { vec![] } else { vec![project_session(), manager_session()] },"running":[],"approvals":[],"questions":[]
        })).unwrap(),
        "/api/model" => r#"{"models":[{"ref":"m/one","name":"One","context":200000,"efforts":["low","high"]}]}"#.into(),
        "/api/config" => r#"{"values":{},"revision":"rev1"}"#.into(),
        "/api/manager" => r#"{"enabled":true,"call":null}"#.into(),
        "/api/project/p1/worktrees" => r#"{"worktrees":[]}"#.into(),
        "/api/session/s1/open" => open(project_session()),
        "/api/session/m1/open" => open(manager_session()),
        "/api/services" | "/api/browser" => "{}".into(),
        _ => String::new(),
    };
    if body.is_empty() {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    } else {
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
    }
}

fn run(name: &str, script: &str) -> Vec<Value> { run_with(name, script, false) }

fn run_with(name: &str, script: &str, empty: bool) -> Vec<Value> {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || for conn in listener.incoming().flatten() { thread::spawn(move || answer(conn, empty)); });
    let dir = std::env::temp_dir().join(format!("nexus-rune-general-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let (tree, snap, file) = (dir.join("tree.json"), dir.join("shot.png"), dir.join("script.json"));
    std::fs::write(&file, script).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", "3.0", "--size", "1200x800", "--snap"]).arg(&snap).arg("--tree").arg(&tree).arg("--script").arg(&file)
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1")
        .output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(&snap, std::path::Path::new(&keep).join(format!("general-{name}.png")));
    }
    let value: Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).expect("tree is JSON");
    let elements = value["elements"].as_array().expect("elements").clone();
    let _ = std::fs::remove_dir_all(&dir);
    elements
}

fn has_key(els: &[Value], key: &str) -> bool { els.iter().any(|e| e["key"].as_str() == Some(key)) }
fn has_text(els: &[Value], text: &str) -> bool { els.iter().any(|e| e["text"].as_str() == Some(text)) }

#[test]
fn view_all_sessions_in_the_manager_dropdown_lists_manager_sessions() {
    let rail = run("rail", "[]");
    assert!(!has_key(&rail, "general") && has_key(&rail, "p1"), "the rail has projects only");
    let els = run("list", r#"[{"t":1.2,"type":"secondary-click","key":"manager"},{"t":1.6,"type":"tap","key":"manager-menu-all-sessions"}]"#);
    assert!(!has_key(&els, "manager-dropdown"), "the dropdown closes");
    assert!(has_text(&els, "Manager episode one"));
    assert!(has_key(&els, "m1"), "the Manager session is listed");
    assert!(has_key(&els, "general-head") && !has_key(&els, "new"), "the header reads General in place of New session");
}

#[test]
fn an_empty_session_list_says_nothing_unless_it_shows_archived_sessions() {
    let project = run_with("empty-project", "[]", true);
    let general = run_with("empty-general", r#"[{"t":1.2,"type":"secondary-click","key":"manager"},{"t":1.6,"type":"tap","key":"manager-menu-all-sessions"}]"#, true);
    for (els, head) in [(&project, "new"), (&general, "general-head")] {
        assert!(has_key(els, head) && has_key(els, "show-archived"));
        assert!(!has_key(els, "empty"));
        assert!(!has_text(els, "No sessions yet") && !has_text(els, "No Manager sessions yet"));
    }
    let archived = run_with("empty-archived", r#"[{"t":1.6,"type":"tap","key":"show-archived"}]"#, true);
    assert!(has_text(&archived, "No archived sessions"));
}

#[test]
fn a_manager_session_shows_its_timeline_and_a_real_composer() {
    let els = run("session", r#"[{"t":1.2,"type":"secondary-click","key":"manager"},{"t":1.6,"type":"tap","key":"manager-menu-all-sessions"},{"t":2.2,"type":"tap","key":"m1"}]"#);
    assert!(has_text(&els, "Plan the release"), "the ordinary timeline shows");
    assert!(has_key(&els, "composer") && !has_key(&els, "manager-note"), "a Manager session has a composer");
    assert!(has_text(&els, "Manager"), "labelled Manager");
}

#[test]
fn a_kind_chat_error_leaves_the_manager_list_working() {
    let els = run("chat-error", r#"[{"t":1.2,"type":"secondary-click","key":"manager"},{"t":1.6,"type":"tap","key":"manager-menu-all-sessions"}]"#);
    assert!(has_text(&els, "Manager episode one"));
    assert!(has_key(&els, "m1"), "the Manager session is listed");
    assert!(!has_key(&els, "whatsapp-head"), "no WhatsApp group when Core refuses kind=chat");
    assert!(!els.iter().any(|e| e["text"].as_str().is_some_and(|t| t.contains("kind must be"))), "no error is shown: {els:?}");
}
