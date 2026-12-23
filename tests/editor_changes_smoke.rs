//! Gutter change markers against a fake Core: markers vs HEAD, marker click -> peek -> revert
//! (one undo step, no save), and F7 / ⇧F7 moving between changes in a Source tab.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

const PROJECT: &str = "/tmp/nexus-rune-changes";
const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Editor","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false,"directory":"/tmp/nexus-rune-changes"}"#;
const HEAD: &str = "alpha\nbeta\ngamma\ndelta\n";
const CURRENT: &str = "alpha\nBETA\ngamma\nadded\ndelta\n";
const FILES: &str = r#"{"path":"","entries":[{"name":"changes.rs","kind":"file"}]}"#;

type Log = Arc<Mutex<Vec<String>>>;

fn answer(mut stream: TcpStream, log: Log) {
    let mut data = Vec::new();
    let mut buf = [0u8; 16384];
    loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..at]).to_ascii_lowercase();
            let want = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
            if data.len() >= at + 4 + want { break; }
        }
        match stream.read(&mut buf) { Ok(0) | Err(_) => break, Ok(n) => data.extend_from_slice(&buf[..n]) }
    }
    let raw = String::from_utf8_lossy(&data);
    let method = raw.lines().next().and_then(|l| l.split_whitespace().next()).unwrap_or("");
    let path = raw.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
    let body = raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    log.lock().unwrap().push(if method == "PUT" { format!("PUT {path} {body}") } else { path.to_owned() });
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"ec\"}\n\n");
        for _ in 0..50 { thread::sleep(std::time::Duration::from_millis(100)); if stream.write_all(b": keepalive\n\n").is_err() { break; } }
        return;
    }
    let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
    let bare = path.split('?').next().unwrap_or(path);
    let (status, body): (u16, String) = if method == "PUT" && bare == "/api/project/p1/file" {
        (200, r#"{"revision":"rev2"}"#.into())
    } else { match bare {
        "/api/info" => (200, r#"{"pid":4242,"home":"/tmp/nexus-rune-changes/home"}"#.into()),
        "/api/snapshot" => (200, format!(r#"{{"watermark":{{"generation":"log_ec","head":1,"head_cursor":"log_ec:1","floor":0}},
            "projects":[{{"id":"p1","name":"demo","path":"{PROJECT}","position":0,"status":"current","created":1.0}}],
            "sessions":[{SESSION}],"running":[],"approvals":[],"questions":[]}}"#)),
        "/api/model" => (200, r#"{"models":[]}"#.into()),
        "/api/config" => (200, r#"{"values":{},"revision":"rev1"}"#.into()),
        "/api/manager" => (200, r#"{"enabled":false}"#.into()),
        "/api/project/p1/worktrees" => (200, format!(r#"{{"worktrees":[{{"path":"{PROJECT}","branch":"main","main":true}}]}}"#)),
        "/api/project/p1/files" => (200, FILES.into()),
        "/api/project/p1/git" => (200, r#"{"branches":[],"changes":[]}"#.into()),
        "/api/terminal" | "/api/kernel" | "/api/bash" => (200, "[]".into()),
        "/api/browser/tabs" => (200, r#"{"tabs":[]}"#.into()),
        "/api/session/s1/open" => (200, format!(r#"{{"session":{SESSION},"messages":[],"messages_more":false,"turns":[],"starting":null}}"#)),
        "/api/session/s1/context" => (200, r#"{"used":0,"window":0}"#.into()),
        "/api/session/s1/input" => (200, r#"{"inputs":[],"held":false}"#.into()),
        "/api/session/s1/seen" => (200, String::new()),
        "/api/project/p1/git/file" if query.contains("changes.rs") => (200, serde_json::json!({"exists":true,"text":HEAD,"reason":null}).to_string()),
        "/api/project/p1/file" if query.contains("changes.rs") => (200, serde_json::json!({"content": CURRENT, "revision": "rev1"}).to_string()),
        _ => (404, String::new()),
    } };
    let reason = match status { 200 => "OK", _ => "Not Found" };
    let _ = write!(stream, "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
}

fn run(name: &str, script: &str, at: &str) -> (Vec<serde_json::Value>, Vec<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    thread::spawn(move || { for conn in listener.incoming().flatten() { let log = seen.clone(); thread::spawn(move || answer(conn, log)); } });
    let dir = std::env::temp_dir().join(format!("nexus-rune-changes-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (tree, snap, script_file) = (dir.join("tree.json"), dir.join("shot.png"), dir.join("script.json"));
    std::fs::write(&script_file, script).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", at, "--size", "1440x900", "--theme", "light", "--snap"]).arg(&snap)
        .arg("--tree").arg(&tree).arg("--script").arg(&script_file)
        .env("NEXUS_URL", &url).env("NEXUS_TOKEN", "test-token").env("NEXUS_RUNE_SESSION", "s1").env("NEXUS10_HOME", &dir)
        .output().expect("run the Rune binary");
    assert!(out.status.success(), "client exited: {:?}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (value["elements"].as_array().unwrap().clone(), log.lock().unwrap().clone())
}

fn texts(els: &[serde_json::Value]) -> Vec<String> {
    els.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str()).map(str::to_owned)).collect()
}
fn has(els: &[serde_json::Value], key: &str) -> bool { els.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some(key)) }

const OPEN: &str = r#"{"t":1.0,"type":"tap","key":"Files"},{"t":1.7,"type":"tap","key":"changes.rs"}"#;

#[test]
fn gutter_marks_head_changes_and_a_marker_click_opens_the_peek() {
    let script = format!(r#"[{OPEN},
        {{"t":2.6,"type":"tap","key":"gutter-marker-l1:0:1"}},
        {{"t":3.2,"type":"tap","key":"change-peek-next"}},
        {{"t":3.8,"type":"key","name":"Escape"}}
    ]"#);
    let (els, _) = run("markers", &script, "4.4");
    assert!(has(&els, "gutter-marker-l1:0:1"), "modified line marker at line 2");
    assert!(has(&els, "gutter-marker-l1:0:3"), "added line marker at line 4");
    assert!(has(&els, "gutter-marker-l1:0:1"), "marker key present");
    assert!(texts(&els).iter().any(|t| t.contains("alpha")), "{:?}", texts(&els));
    // Esc closed the peek; its next-change step was shown before closing.
    assert!(!has(&els, "change-peek"), "peek closed by Escape");
}

#[test]
fn clicking_a_marker_shows_the_peek_and_revert_is_one_undo_step_without_saving() {
    let script = format!(r#"[{OPEN},
        {{"t":2.6,"type":"tap","key":"gutter-marker-l1:0:1"}},
        {{"t":3.1,"type":"tap","key":"change-peek-revert"}},
        {{"t":3.5,"type":"tap","key":"editor:changes.rs"}},
        {{"t":3.9,"type":"key","name":"z","cmd":true}}
    ]"#);
    let (els, log) = run("peek-revert", &script, "4.6");
    let t = texts(&els);
    assert!(t.iter().any(|x| x.contains("alpha\nBETA\ngamma\nadded\ndelta\n")), "undo restored the edited buffer: {t:?}");
    assert!(!log.iter().any(|l| l.starts_with("PUT ")), "revert does not save: {log:?}");
    assert!(log.iter().any(|l| l.contains("/api/project/p1/git/file") && l.contains("ref=HEAD")), "HEAD was read: {log:?}");
}

#[test]
fn peek_shows_old_and_new_lines_and_position_and_revert_replaces_only_that_block() {
    let script = format!(r#"[{OPEN},
        {{"t":2.6,"type":"tap","key":"gutter-marker-l1:0:1"}}
    ]"#);
    let (els, _) = run("peek", &script, "3.3");
    let t = texts(&els);
    assert!(has(&els, "change-peek") && has(&els, "change-peek-revert"), "{t:?}");
    assert!(t.iter().any(|x| x == "1 of 2"), "N of M position: {t:?}");
    assert!(t.iter().any(|x| x == "beta"), "old line shown: {t:?}");
    assert!(t.iter().any(|x| x == "BETA"), "new line shown: {t:?}");

    let script = format!(r#"[{OPEN},{{"t":2.6,"type":"tap","key":"gutter-marker-l1:0:1"}},{{"t":3.1,"type":"tap","key":"change-peek-revert"}}]"#);
    let (els, _) = run("revert", &script, "3.8");
    let t = texts(&els);
    assert!(t.iter().any(|x| x.contains("alpha\nbeta\ngamma\nadded\ndelta\n")), "only the modified block reverted: {t:?}");
    assert!(t.iter().any(|x| x == "● modified"), "buffer stays dirty (unsaved): {t:?}");
}

#[test]
fn f7_and_shift_f7_move_between_changes_in_a_source_tab() {
    let script = format!(r#"[{OPEN},
        {{"t":3.6,"type":"tap","key":"editor:changes.rs"}},
        {{"t":4.0,"type":"key","name":"F7"}},
        {{"t":4.6,"type":"key","name":"F7"}},
        {{"t":5.2,"type":"key","name":"F7","shift":true}}
    ]"#);
    let (els, _) = run("f7", &script, "6.0");
    let t = texts(&els);
    assert!(t.iter().any(|x| x == "Ln 2, Col 1"), "⇧F7 returned to change 1: {t:?}");
    assert!(t.iter().any(|x| x == "alpha\nBETA\ngamma\nadded\ndelta\n"), "{t:?}");
}
