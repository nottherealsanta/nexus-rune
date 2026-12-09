//! `Add project` asks Core for its native folder picker, then adds the chosen path. A cancelled picker does
//! nothing; an unavailable or failed picker opens the typed-path fallback with the error, and that path is
//! added the same way. The picker may stay open for minutes, so a slow answer is not cut off.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Default)]
struct Seen {
    /// `METHOD path` and the body.
    requests: Vec<(String, String)>,
}

const PICKED: &str = "/tmp/nexus-rune-picked";

fn answer(mut conn: TcpStream, seen: Arc<Mutex<Seen>>, picker: Picker) {
    let mut data: Vec<u8> = Vec::new();
    let mut buf = [0u8; 16384];
    let end = loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..at]).to_ascii_lowercase();
            let want = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
            if data.len() >= at + 4 + want { break at; }
        }
        match conn.read(&mut buf) { Ok(0) | Err(_) => break data.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(data.len()), Ok(n) => data.extend_from_slice(&buf[..n]) }
    };
    let raw = String::from_utf8_lossy(&data).to_string();
    let (head, body) = (&raw[..end.min(raw.len())], raw.get(end + 4..).unwrap_or(""));
    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let (method, path) = (first.next().unwrap_or("GET").to_owned(), first.next().unwrap_or("/").to_owned());
    let bare = path.split('?').next().unwrap_or(&path);
    seen.lock().unwrap().requests.push((format!("{method} {bare}"), body.to_owned()));
    let json = |conn: &mut TcpStream, status: &str, body: &str| {
        let _ = write!(conn, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    };
    match (method.as_str(), bare) {
        ("POST", "/api/project/pick") => {
            match picker {
                Picker::Choose | Picker::AddError => json(&mut conn, "200 OK", &format!(r#"{{"path":"{PICKED}"}}"#)),
                Picker::Cancel => json(&mut conn, "200 OK", r#"{"path":null}"#),
                Picker::Conflict => json(&mut conn, "409 Conflict", r#"{"error":"A folder picker is already open"}"#),
                Picker::Unavailable => json(&mut conn, "501 Not Implemented", r#"{"error":"No display"}"#),
                Picker::Slow => {
                    thread::sleep(Duration::from_secs(4));
                    json(&mut conn, "200 OK", &format!(r#"{{"path":"{PICKED}"}}"#));
                }
            }
        }
        ("POST", "/api/project") if picker == Picker::AddError => json(&mut conn, "409 Conflict", r#"{"error":"already a project"}"#),
        ("POST", "/api/project") => json(&mut conn, "200 OK", &format!(r#"{{"id":"p2","name":"picked","path":"{PICKED}","position":1,"status":"current","created":1.0}}"#)),
        (_, "/api/info") => json(&mut conn, "200 OK", r#"{"pid":4242,"home":"/tmp/nexus-rune-pick/home"}"#),
        (_, "/api/snapshot") => json(&mut conn, "200 OK", r#"{"watermark":{"generation":"log_p","head":1,"head_cursor":"log_p:1","floor":0},
            "projects":[{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-pick-project","position":0,"status":"current","created":1.0}],
            "sessions":[],"running":[],"approvals":[],"questions":[]}"#),
        (_, "/api/model") => json(&mut conn, "200 OK", r#"{"models":[]}"#),
        (_, "/api/config") => json(&mut conn, "200 OK", r#"{"values":{},"revision":"rev1"}"#),
        (_, "/api/manager") => json(&mut conn, "200 OK", r#"{"enabled":false}"#),
        _ if bare.starts_with("/api/event") => {
            let _ = conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {}\n\n");
        }
        _ => { let _ = conn.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"); }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Picker { Choose, Cancel, Conflict, Unavailable, Slow, AddError }

struct Run {
    elements: Vec<serde_json::Value>,
    requests: Vec<(String, String)>,
}

impl Run {
    fn texts(&self) -> Vec<&str> {
        self.elements.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str())).collect()
    }
    fn keyed(&self, key: &str) -> bool {
        self.elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
    }
    fn asked(&self, method: &str, path: &str) -> bool {
        self.requests.iter().any(|r| r.0 == format!("{method} {path}"))
    }
    fn body(&self, method: &str, path: &str) -> serde_json::Value {
        let raw = self.requests.iter().find(|r| r.0 == format!("{method} {path}")).unwrap_or_else(|| panic!("{method} {path} was not sent: {:?}", self.requests.iter().map(|r| &r.0).collect::<Vec<_>>())).1.clone();
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("{method} {path} body is not JSON: {e}: {raw}"))
    }
}

fn run(name: &str, picker: Picker, script: &str, at: &str) -> Run {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Seen>> = Arc::default();
    let log = seen.clone();
    thread::spawn(move || { for conn in listener.incoming().flatten() { let seen = log.clone(); thread::spawn(move || answer(conn, seen, picker)); } });
    let dir = std::env::temp_dir().join(format!("nexus-rune-pick-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (tree, file) = (dir.join("tree.json"), dir.join("script.json"));
    std::fs::write(&file, script).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", at, "--size", "1200x800", "--tree"]).arg(&tree)
        .arg("--script").arg(&file)
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir)
        .output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).unwrap()).unwrap();
    let elements = v["elements"].as_array().unwrap().clone();
    let requests = seen.lock().unwrap().requests.clone();
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements, requests }
}

const OPEN: &str = r#"[{"t":2.0,"type":"tap","key":"Add project"}]"#;

#[test]
fn a_chosen_folder_is_added_after_the_picker_answers() {
    let r = run("choose", Picker::Choose, OPEN, "4");
    assert_eq!(r.body("POST", "/api/project/pick"), serde_json::json!({"directory": "/tmp"}), "the picker starts in the current project's parent");
    assert_eq!(r.body("POST", "/api/project"), serde_json::json!({"path": PICKED}));
    assert!(!r.keyed("project-add-input"), "the fallback did not open: {:?}", r.texts());
}

#[test]
fn a_cancelled_picker_adds_nothing() {
    let r = run("cancel", Picker::Cancel, OPEN, "4");
    assert!(r.asked("POST", "/api/project/pick"));
    assert!(!r.asked("POST", "/api/project"), "a cancel must not add a project");
    assert!(!r.keyed("project-add-input"), "a cancel must not open the fallback: {:?}", r.texts());
}

#[test]
fn an_unavailable_picker_opens_the_typed_path_fallback_and_adds_the_typed_path() {
    let script = r#"[{"t":2.0,"type":"tap","key":"Add project"},
        {"t":4.0,"type":"key","name":"a","cmd":true},
        {"t":4.4,"type":"type","text":"/tmp/nexus-rune-typed"},
        {"t":5.8,"type":"key","name":"Enter"}]"#;
    let r = run("unavailable", Picker::Unavailable, script, "7");
    assert_eq!(r.body("POST", "/api/project"), serde_json::json!({"path": "/tmp/nexus-rune-typed"}));
}

#[test]
fn a_conflict_shows_the_error_and_prefills_the_parent_of_the_current_project() {
    let r = run("conflict", Picker::Conflict, OPEN, "4");
    let t = r.texts();
    assert!(r.keyed("project-add-input"), "the typed-path fallback did not open: {t:?}");
    assert!(t.contains(&"Add project"), "{t:?}");
    assert!(t.contains(&"Absolute path of a directory on the machine running Core"), "{t:?}");
    assert!(t.contains(&"A folder picker is already open"), "{t:?}");
    assert!(t.iter().any(|x| x.contains("/tmp/")), "the path is not prefilled with the project's parent: {t:?}");
    assert!(!r.asked("POST", "/api/project"));
}

#[test]
fn esc_closes_the_typed_path_fallback_without_adding() {
    let script = r#"[{"t":2.0,"type":"tap","key":"Add project"},{"t":4.0,"type":"key","name":"Escape"}]"#;
    let r = run("escape", Picker::Unavailable, script, "5");
    assert!(!r.keyed("project-add-input"), "Esc did not close the fallback: {:?}", r.texts());
    assert!(!r.asked("POST", "/api/project"));
}

#[test]
fn an_add_failure_is_a_notice() {
    let r = run("add-error", Picker::AddError, OPEN, "4");
    assert_eq!(r.body("POST", "/api/project"), serde_json::json!({"path": PICKED}));
    assert!(r.texts().contains(&"Could not add project: already a project"), "{:?}", r.texts());
}

#[test]
fn a_slow_picker_is_not_timed_out() {
    let r = run("slow", Picker::Slow, OPEN, "8");
    assert_eq!(r.body("POST", "/api/project"), serde_json::json!({"path": PICKED}), "the picker was cut off");
}
