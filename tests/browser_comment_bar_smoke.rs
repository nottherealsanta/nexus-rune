#![cfg(debug_assertions)]

use std::{io::{Read, Write}, net::TcpListener, process::Command, sync::{Arc, Mutex}, thread};
use serde_json::Value;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_RUN: AtomicUsize = AtomicUsize::new(0);

fn run(fixture: &str, script: &str) -> (Vec<Value>, Vec<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = log.clone();
    thread::spawn(move || for mut stream in listener.incoming().flatten() {
        let seen = seen.clone();
        thread::spawn(move || {
            let mut data = Vec::new();
            let mut buf = [0; 4096];
            loop {
                if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&data[..at]).to_ascii_lowercase();
                    let len = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|s| s.trim().parse::<usize>().ok()).unwrap_or(0);
                    if data.len() >= at + 4 + len { break; }
                }
                match stream.read(&mut buf) { Ok(0) | Err(_) => return, Ok(n) => data.extend_from_slice(&buf[..n]) }
            }
            let request = String::from_utf8_lossy(&data).into_owned();
            let first = request.lines().next().unwrap_or("").to_owned();
            if first.contains("/api/browser/tabs/") { seen.lock().unwrap().push(request.clone()); }
            let body = if request.contains("\"action\":\"pause\"") { r#"{"paused":true,"animations":1,"media":0,"svg":0,"images":0,"timers":0,"frames":0}"# }
                else { r#"{"paused":false,"animations":1,"media":0,"svg":0,"images":0,"timers":0,"frames":0}"# };
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
        });
    });
    let dir = std::env::temp_dir().join(format!("nexus-comment-bar-{}-{}", std::process::id(), NEXT_RUN.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    let tree = dir.join("tree.json");
    let script_file = dir.join("script.json");
    std::fs::write(&script_file, script).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", "1.8", "--size", "900x600", "--tree"]).arg(&tree)
        .arg("--script").arg(&script_file).env("NEXUS_URL", url).env("NEXUS10_HOME", &dir)
        .env("NEXUS_RUNE_COMMENT_BAR_TEST", fixture).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let value: Value = serde_json::from_slice(&std::fs::read(tree).unwrap()).unwrap();
    let elements = value["elements"].as_array().unwrap().clone();
    let calls = log.lock().unwrap().clone();
    (elements, calls)
}

fn has(elements: &[Value], key: &str) -> bool { elements.iter().any(|e| e["key"] == key) }
fn text(elements: &[Value], label: &str) -> bool { elements.iter().any(|e| e["text"] == label) }

#[test]
fn pins_dropdown_opens_closes_and_shows_the_pending_count() {
    let (tree, _) = run("collapsed", "[]");
    assert!(has(&tree, "browser-comment-pins-fixture") && text(&tree, "Pins 3"));
    assert!(!has(&tree, "browser-comment-pin-list"));
    let (tree, _) = run("collapsed", r#"[{"t":0.3,"type":"tap","key":"browser-comment-pins-fixture"}]"#);
    assert!(has(&tree, "browser-comment-list-open-fixture-1"));
    let (tree, _) = run("collapsed", r#"[{"t":0.3,"type":"tap","key":"browser-comment-pins-fixture"},{"t":0.7,"type":"key","name":"Escape"}]"#);
    assert!(!has(&tree, "browser-comment-pin-list"));
}

#[test]
fn pause_remove_and_clear_buttons_update_the_toolbar() {
    let (tree, calls) = run("collapsed", r#"[{"t":0.2,"type":"tap","key":"browser-comment-animations-fixture"},{"t":0.5,"type":"tap","key":"browser-comment-pins-fixture"},{"t":0.8,"type":"tap","key":"browser-comment-list-remove-fixture-3"}]"#);
    assert!(text(&tree, "Resume") && text(&tree, "Paused") && has(&tree, "browser-pane-paused-fixture"));
    assert!(!has(&tree, "browser-comment-list-open-fixture-3"));
    assert!(calls.iter().any(|r| r.contains("\"action\":\"pause\"")));
    let (tree, _) = run("expanded", r#"[{"t":0.3,"type":"tap","key":"browser-comment-clear-fixture"}]"#);
    assert!(!has(&tree, "browser-comment-list-open-fixture-1"));
}

#[test]
fn toggle_open_send_resume_and_escape_dispatch_actions() {
    let (tree, _) = run("collapsed", r#"[{"t":0.2,"type":"tap","key":"browser-comment-toggle-fixture"},{"t":0.5,"type":"tap","key":"browser-comment-pins-fixture"},{"t":0.9,"type":"tap","key":"browser-comment-list-open-fixture-1"}]"#);
    assert!(text(&tree, "● Comment on"));
    let (_, calls) = run("collapsed", r#"[{"t":0.2,"type":"tap","key":"browser-comment-send-all-fixture"}]"#);
    assert!(calls.iter().any(|r| r.contains("POST /api/browser/tabs/fixture/comment") && r.contains("Make this heading clearer")));
    let (tree, calls) = run("collapsed", r#"[{"t":0.2,"type":"tap","key":"browser-comment-animations-fixture"},{"t":0.8,"type":"tap","key":"browser-comment-animations-fixture"}]"#);
    assert!(text(&tree, "Pause") && !text(&tree, "Paused") && !text(&tree, "Resume"));
    assert!(calls.iter().any(|r| r.contains("\"action\":\"resume\"")));
    // Esc peels one layer per press (editor, comment mode, then the bar) and keeps the pending pins.
    let (tree, _) = run("expanded", r#"[{"t":0.3,"type":"key","name":"Escape"},{"t":0.5,"type":"key","name":"Escape"},{"t":0.7,"type":"key","name":"Escape"}]"#);
    assert!(has(&tree, "browser-comment-pins-fixture"));
    assert!(text(&tree, "Pins 3"));
}
