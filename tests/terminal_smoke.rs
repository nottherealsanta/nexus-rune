//! A terminal tab against a fake Core (docs/terminals.md): Ctrl+` creates a terminal, the tab attaches and
//! replays the SSE stream, the first stream drops and the client reattaches after the last sequence, takes
//! control, and typed keys reach `/input` as base64.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const TERM: &str = r#"{"id":"t1","name":"Terminal","project_id":"p1","workspace":"/tmp/nexus-rune-term","session_id":null,"creator":"user","status":"running","created":1.0,"ended":null,"rows":24,"cols":80,"exit_code":null,"signal":null,"controller":null}"#;

#[derive(Default)]
struct Seen {
    /// `METHOD path` and the request body.
    requests: Vec<(String, String)>,
    attaches: usize,
}

fn frame(seq: u64, text: &str) -> String {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(text);
    format!("id: {seq}\nevent: output\ndata: {{\"version\":1,\"seq\":{seq},\"type\":\"output\",\"data\":\"{data}\"}}\n\n")
}

fn json(path: &str) -> Option<String> {
    Some(match path {
        "/api/info" => r#"{"pid":4242,"home":"/tmp/nexus-rune-term/home"}"#.into(),
        "/api/snapshot" => r#"{"watermark":{"generation":"log_t","head":1,"head_cursor":"log_t:1","floor":0},
            "projects":[{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-term","position":0,"status":"current","created":1.0}],
            "sessions":[],"running":[],"approvals":[],"questions":[]}"#.into(),
        "/api/model" => r#"{"models":[]}"#.into(),
        "/api/config" => r#"{"values":{},"revision":"rev1"}"#.into(),
        "/api/manager" => r#"{"enabled":false}"#.into(),
        "/api/project/p1/worktrees" => r#"{"worktrees":[]}"#.into(),
        _ => return None,
    })
}

fn answer(mut conn: TcpStream, seen: Arc<Mutex<Seen>>) {
    // Headers and body can arrive in separate segments: read until Content-Length is satisfied.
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
    let (method, path) = (first.next().unwrap_or("GET").to_owned(), first.next().unwrap_or("/").to_owned());
    let bare = path.split('?').next().unwrap_or(&path).to_owned();
    let attach_no = {
        let mut s = seen.lock().unwrap();
        s.requests.push((format!("{method} {path}"), body.to_owned()));
        if bare == "/api/terminal/t1/attach" { s.attaches += 1; }
        s.attaches
    };
    let reply = |conn: &mut TcpStream, body: &str| {
        let _ = write!(conn, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
    };
    if bare.starts_with("/api/event") {
        let _ = conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {}\n\n");
        return;
    }
    match (method.as_str(), bare.as_str()) {
        ("GET", "/api/terminal") => reply(&mut conn, "[]"),
        ("POST", "/api/terminal") | ("GET", "/api/terminal/t1") | ("POST", "/api/terminal/t1/resize") | ("POST", "/api/terminal/t1/control") => reply(&mut conn, TERM),
        ("POST", "/api/terminal/t1/attach") => reply(&mut conn, &format!(r#"{{"attachment_id":"a{attach_no}"}}"#)),
        ("POST", "/api/terminal/t1/input") => {
            let n = serde_json::from_str::<serde_json::Value>(body).ok().and_then(|v| v["input_seq"].as_u64()).unwrap_or(1);
            reply(&mut conn, &format!(r#"{{"input_seq":{n}}}"#));
        }
        ("POST", "/api/terminal/t1/detach") => reply(&mut conn, "{}"),
        ("GET", "/api/terminal/t1/stream") => {
            let _ = conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n");
            if path.contains("after=") {
                let _ = conn.write_all(frame(2, "resumed after the drop\r\n").as_bytes());
                // Stay attached until the client is gone.
                for _ in 0..200 { thread::sleep(Duration::from_millis(100)); if conn.write_all(b": keepalive\n\n").is_err() { break; } }
            } else {
                let _ = conn.write_all(frame(1, "hello terminal\r\n").as_bytes());
                // The first stream drops here.
            }
        }
        _ => match json(&bare) {
            Some(b) => reply(&mut conn, &b),
            None => { let _ = conn.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"); }
        },
    }
}

#[test]
fn a_terminal_tab_attaches_reconnects_after_a_dropped_stream_and_sends_typed_keys() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Seen>> = Arc::default();
    let log = seen.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let seen = seen.clone();
            thread::spawn(move || answer(conn, seen));
        }
    });

    let dir = std::env::temp_dir().join(format!("nexus-rune-term-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (tree, script) = (dir.join("tree.json"), dir.join("script.json"));
    std::fs::write(&script, r#"[{"t":3.0,"type":"key","name":"`","ctrl":true},{"t":4.5,"type":"key","name":"`","ctrl":true},{"t":6.0,"type":"key","name":"`","ctrl":true},{"t":9.0,"type":"type","text":"ls","every":0.3}]"#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", "12", "--size", "1200x700", "--tree"])
        .arg(&tree)
        .arg("--script")
        .arg(&script)
        .env("NEXUS_URL", &url)
        .env("NEXUS10_HOME", &dir)
        .output()
        .expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}", output.status, String::from_utf8_lossy(&output.stderr));

    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).unwrap();
    let elements = value["elements"].as_array().unwrap();
    let texts: Vec<&str> = elements.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str())).collect();
    let keyed = |k: &str| elements.iter().any(|e| e.get("key").and_then(|v| v.as_str()) == Some(k));
    assert!(keyed("t:t1"), "the terminal tab is open");
    // The screen is a `rune::grid`: its text lives in the accessibility tree, not in per-row text
    // elements, so the transport test looks for the grid itself (the content is checked in
    // `terminal::tests` and in the screenshots).
    assert!(keyed("terminal-grid"), "the terminal's cell grid is drawn: {:?}", elements.iter().filter_map(|e| e.get("key")).collect::<Vec<_>>());
    assert!(elements.iter().any(|e| e.get("label").and_then(|l| l.as_str()) == Some("Release control")), "control was taken");
    assert!(!texts.contains(&"Release control"), "the control is NSH's icon button, not a text button");
    assert!(elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some("t:t1-attach") || e.get("label").and_then(|l| l.as_str()) == Some("Attach selected output")), "the attach-output button is in the toolbar");

    let seen = log.lock().unwrap();
    let paths: Vec<&str> = seen.requests.iter().map(|(p, _)| p.as_str()).collect();
    let create = seen.requests.iter().find(|(p, _)| p == "POST /api/terminal").expect("a terminal was created");
    let body: serde_json::Value = serde_json::from_str(&create.1).unwrap();
    assert_eq!(body["project_id"], "p1");
    assert_eq!(body["workspace"], "/tmp/nexus-rune-term");
    assert!(body["rows"].as_u64().unwrap() >= 2 && body["cols"].as_u64().unwrap() >= 2);
    assert_eq!(seen.attaches, 2, "one attach, then one after the dropped stream: {paths:?}");
    assert!(paths.contains(&"GET /api/terminal/t1/stream?attachment_id=a2&after=1"), "resumes after seq 1: {paths:?}");
    assert!(paths.contains(&"POST /api/terminal/t1/control"), "{paths:?}");
    let control = seen.requests.iter().find(|(p, _)| p == "POST /api/terminal/t1/control").unwrap();
    assert!(control.1.contains("acquire"), "{}", control.1);

    use base64::Engine;
    let typed: Vec<u8> = seen.requests.iter().filter(|(p, _)| p == "POST /api/terminal/t1/input")
        .flat_map(|(_, b)| {
            let v: serde_json::Value = serde_json::from_str(b).unwrap();
            assert_eq!(v["attachment_id"], "a2", "input goes to the live attachment");
            base64::engine::general_purpose::STANDARD.decode(v["data"].as_str().unwrap()).unwrap()
        })
        .collect();
    assert_eq!(typed, b"ls");
    let _ = std::fs::remove_dir_all(&dir);
}
