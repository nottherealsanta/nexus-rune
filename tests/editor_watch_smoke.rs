//! A `files.changed` event against a fake Core: a clean file buffer follows the new disk text, while a
//! dirty buffer only turns stale (its text stays), as NSH's files watcher does.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

const WORKSPACE: &str = "/tmp/nexus-rune-watch";
/// A one-shot signal from the request handler to the event stream: the client has made the request that
/// only follows the edit, so Core may report the file now. A fixed sleep raced the scripted edit when
/// frames fell behind under load.
#[derive(Default)]
struct Gate { open: Mutex<bool>, cv: Condvar }

impl Gate {
    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.cv.notify_all();
    }

    fn wait(&self) {
        let open = self.open.lock().unwrap();
        let _ = self.cv.wait_timeout_while(open, Duration::from_secs(15), |open| !*open).unwrap();
    }
}

const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Watch","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false,"directory":"/tmp/nexus-rune-watch"}"#;

fn body(path: &str, reads: &Arc<Mutex<usize>>) -> Option<String> {
    match path.split('?').next().unwrap_or(path) {
        "/api/info" => Some(r#"{"pid":4242,"home":"/tmp/nexus-rune-watch/home"}"#.into()),
        "/api/snapshot" => Some(format!(
            r#"{{"watermark":{{"generation":"log_watch","head":1,"head_cursor":"log_watch:1","floor":0}},
                "projects":[{{"id":"p1","name":"watch","path":"{WORKSPACE}","position":0,"status":"current","created":1.0}}],
                "sessions":[{SESSION}],"running":[],"approvals":[],"questions":[]}}"#
        )),
        "/api/model" => Some(r#"{"models":[]}"#.into()),
        "/api/config" => Some(r#"{"values":{},"revision":"rev1"}"#.into()),
        "/api/manager" => Some(r#"{"enabled":false}"#.into()),
        "/api/project/p1/worktrees" => Some(r#"{"worktrees":[]}"#.into()),
        "/api/project/p1/git" => Some(r#"{"branches":[],"changes":[]}"#.into()),
        "/api/terminal" | "/api/kernel" | "/api/bash" => Some("[]".into()),
        "/api/browser/tabs" => Some(r#"{"tabs":[]}"#.into()),
        "/api/project/p1/files" => Some(r#"{"entries":[{"name":"README.md","kind":"file"}]}"#.into()),
        "/api/session/s1/open" => Some(format!(
            r#"{{"session":{SESSION},"messages":[],"messages_more":false,"turns":[],"starting":null}}"#
        )),
        "/api/session/s1/context" => Some(r#"{"used":0,"window":0}"#.into()),
        "/api/session/s1/input" => Some(r#"{"inputs":[],"held":false}"#.into()),
        "/api/session/s1/seen" => Some(String::new()),
        "/api/project/p1/file" => {
            let mut n = reads.lock().unwrap();
            *n += 1;
            if *n == 1 {
                Some(r##"{"content":"# Title\nhello\n","revision":"rev1"}"##.into())
            } else {
                Some(r##"{"content":"# Title\nhello from disk\n","revision":"rev2"}"##.into())
            }
        }
        _ => None,
    }
}

fn answer(mut stream: TcpStream, reads: Arc<Mutex<usize>>, gate: Option<(Arc<Gate>, String)>) {
    let mut data = Vec::new();
    let mut buf = [0u8; 16384];
    loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..at]).to_ascii_lowercase();
            let want = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
            if data.len() >= at + 4 + want { break; }
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
    }
    let raw = String::from_utf8_lossy(&data);
    let path = raw.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
    if let Some((gate, trigger)) = &gate {
        if path.split('?').next() == Some(trigger.as_str()) { gate.open(); }
    }
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"watch\"}\n\n");
        // The watcher reports the file after the tab and any edit are in place.
        match &gate {
            Some((gate, _)) => gate.wait(),
            None => thread::sleep(Duration::from_millis(4000)),
        }
        let event = r#"{"id":2,"cursor":"log_watch:2","type":"files.changed","data":{"project_id":"p1","workspace":"/tmp/nexus-rune-watch","source":"disk","paths":["README.md"],"revision":"rev2"}}"#;
        let _ = write!(stream, "event: files.changed\ndata: {event}\n\n");
        for _ in 0..40 { thread::sleep(Duration::from_millis(100)); if stream.write_all(b": keepalive\n\n").is_err() { break; } }
        return;
    }
    let reply = |stream: &mut TcpStream, body: &str| {
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
    };
    match body(path.split('?').next().unwrap_or(path), &reads) {
        Some(b) => reply(&mut stream, &b),
        None => { let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"); }
    }
}

/// `gate` names the request Core waits for before sending `files.changed`; `None` uses a fixed delay.
fn run(name: &str, script: &str, gate: Option<&str>) -> (serde_json::Value, Vec<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let reads: Arc<Mutex<usize>> = Arc::default();
    let seen = reads.clone();
    let gate = gate.map(|trigger| (Arc::new(Gate::default()), trigger.to_owned()));
    let seen_gate = gate.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let reads = seen.clone();
            let gate = seen_gate.clone();
            thread::spawn(move || answer(conn, reads, gate));
        }
    });
    let dir = std::env::temp_dir().join(format!("nexus-rune-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tree = dir.join("tree.json");
    let script_file = dir.join("script.json");
    std::fs::write(&script_file, script).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", "6", "--size", "1200x800", "--tree"]).arg(&tree)
        .arg("--script").arg(&script_file)
        .env("NEXUS_URL", &url).env("NEXUS_RUNE_SESSION", "s1").env("NEXUS10_HOME", &dir)
        .output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let texts = value["elements"].as_array().unwrap().iter().filter_map(|e| e.get("text").and_then(|t| t.as_str()).map(str::to_owned)).collect();
    (value, texts)
}

const OPEN: &str = r#"{"t":1.0,"type":"tap","key":"Files","wait_s":10},{"t":1.6,"type":"tap","key":"README.md","wait_s":10},{"t":2.2,"type":"tap","key":"preview","wait_s":10}"#;

#[test]
fn a_clean_buffer_follows_the_file_when_core_reports_a_disk_change() {
    let (tree, texts) = run("watch-clean", &format!(r#"[{OPEN}]"#), None);
    assert!(texts.iter().any(|t| t.contains("hello from disk")), "the clean buffer reloaded: {texts:?}");
    assert!(texts.iter().all(|t| !t.contains("changed on disk")), "{texts:?}");
    assert!(tree["elements"].as_array().unwrap().iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some("diff")), "the Diff toggle is in the header");
}

#[test]
fn a_dirty_buffer_turns_stale_and_keeps_its_text() {
    // The Git tab tap is only a Core request after the edit: the fake Core sends `files.changed` when it
    // arrives, so the event cannot overtake the scripted `Z` even when frames fall behind.
    let script = format!(r#"[{OPEN},{{"t":2.8,"type":"tap","key":"editor:README.md","wait_s":10}},{{"t":3.2,"type":"type","text":"Z"}},{{"t":3.4,"type":"tap","key":"Git"}}]"#);
    let (tree, texts) = run("watch-dirty", &script, Some("/api/project/p1/git"));
    assert!(texts.iter().any(|t| t.contains("changed on disk · reload")), "stale marker: {texts:?}");
    assert!(texts.iter().any(|t| t == "README.md"), "file tab title: {texts:?}");
    assert!(tree["elements"].as_array().unwrap().iter().any(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("tab-dirty:"))), "dirty tab dot: {tree:?}");
}
