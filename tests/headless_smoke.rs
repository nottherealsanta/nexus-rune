//! A headless smoke run with no real Core: a tiny HTTP server answers the endpoints the client
//! reads, and the built binary renders a session into `--tree`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::thread;

const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Smoke session","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}"#;

fn body(path: &str) -> Option<String> {
    let path = path.split('?').next().unwrap_or(path);
    Some(match path {
        "/api/info" => r#"{"pid":4242,"home":"/tmp/nexus-rune-smoke/home"}"#.into(),
        "/api/snapshot" => format!(
            r#"{{"watermark":{{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}}],
                "sessions":[{SESSION}],"running":[],"approvals":[],"questions":[]}}"#
        ),
        "/api/model" => r#"{"models":[{"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1050000,"efforts":["low","medium","high"]}]}"#.into(),
        "/api/config" => r#"{"values":{},"revision":"rev1"}"#.into(),
        "/api/manager" => r#"{"enabled":false}"#.into(),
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
        _ => return None,
    })
}

fn answer(mut stream: TcpStream) {
    let mut buf = [0u8; 8192];
    let n = stream.read(&mut buf).unwrap_or(0);
    let request = String::from_utf8_lossy(&buf[..n]).to_owned();
    let path = request
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/");
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {}\n\n");
        return;
    }
    match body(path) {
        Some(json) => {
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                json.len(),
                json
            );
        }
        None => {
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
        }
    }
}

#[test]
fn the_built_client_renders_a_snapshot_without_a_real_core() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            thread::spawn(move || answer(conn));
        }
    });

    let dir = std::env::temp_dir().join(format!("nexus-rune-smoke-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let tree = dir.join("tree.json");
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", "2", "--size", "1200x800", "--tree"])
        .arg(&tree)
        .env("NEXUS_URL", &url)
        .env("NEXUS_RUNE_SESSION", "s1")
        .env_remove("NEXUS10_HOME")
        .output()
        .expect("run the Rune binary");
    assert!(
        output.status.success(),
        "client exited: {:?}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );

    let value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&tree).expect("tree was written"))
            .expect("tree is JSON");
    let elements = value["elements"].as_array().expect("elements");
    let keyed = |key: &str| {
        elements
            .iter()
            .any(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
    };
    let texts: Vec<&str> = elements
        .iter()
        .filter_map(|e| e.get("text").and_then(|t| t.as_str()))
        .collect();
    for key in ["top", "composer", "timeline-box", "s1"] {
        assert!(keyed(key), "missing element key {key}");
    }
    assert!(
        texts.contains(&"Smoke session"),
        "session title is not rendered: {texts:?}"
    );
    assert!(
        texts.contains(&"smoke reply"),
        "history is not rendered: {texts:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
