//! The Files pane against a fake Core: its context menus, new/rename/delete dialogs, ignored filter,
//! project/session root toggle, composer mention and the leased workspace watcher.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const PROJECT: &str = "/tmp/nexus-rune-files";
const WORKTREE: &str = "/tmp/nexus-rune-files-worktree";
const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Files","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false,"directory":"/tmp/nexus-rune-files-worktree"}"#;
const FILES: &str = r#"{"path":"","entries":[
    {"name":"src","kind":"directory"},
    {"name":"README.md","kind":"file","git_status":" M"},
    {"name":"ignored.log","kind":"file","ignored":true}
]}"#;

type Log = Arc<Mutex<Vec<String>>>;

fn body(path: &str, log: &Log, method: &str, request: &str) -> Option<String> {
    log.lock().unwrap().push(format!("{method} {path}"));
    if method == "POST" && path.starts_with("/api/project/p1/files") {
        let body = request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("").to_owned();
        log.lock().unwrap().push(format!("FILES_BODY {body}"));
        return Some(r#"{"path":"notes.txt"}"#.into());
    }
    if method == "POST" && path.starts_with("/api/project/p1/watch") {
        let body = request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("").to_owned();
        log.lock().unwrap().push(format!("WATCH_BODY {body}"));
        let status = if body.contains("release") { "stopped" } else { "watching" };
        return Some(format!(r#"{{"status":"{status}","lease_seconds":60}}"#));
    }
    let path = path.split('?').next().unwrap_or(path);
    match path {
        "/api/info" => Some(r#"{"pid":4242,"home":"/tmp/nexus-rune-files/home"}"#.into()),
        "/api/snapshot" => Some(format!(
            r#"{{"watermark":{{"generation":"log_files","head":1,"head_cursor":"log_files:1","floor":0}},
                "projects":[{{"id":"p1","name":"files","path":"{PROJECT}","position":0,"status":"current","created":1.0}}],
                "sessions":[{SESSION}],"running":[],"approvals":[],"questions":[]}}"#
        )),
        "/api/model" => Some(r#"{"models":[]}"#.into()),
        "/api/config" => Some(r#"{"values":{},"revision":"rev1"}"#.into()),
        "/api/manager" => Some(r#"{"enabled":false}"#.into()),
        "/api/project/p1/worktrees" => Some(format!(
            r#"{{"worktrees":[{{"path":"{PROJECT}","branch":"main","main":true}},{{"path":"{WORKTREE}","branch":"files","main":false}}]}}"#
        )),
        "/api/project/p1/files" => Some(FILES.into()),
        "/api/project/p1/file" => Some(r##"{"content":"# Files\n","revision":"rev1"}"##.into()),
        "/api/project/p1/file/open" => Some(r#"{"opened":"/tmp/nexus-rune-files/README.md"}"#.into()),
        "/api/terminal" | "/api/kernel" | "/api/bash" => Some("[]".into()),
        "/api/browser/tabs" => Some(r#"{"tabs":[]}"#.into()),
        "/api/session/s1/open" => Some(format!(
            r#"{{"session":{SESSION},"messages":[],"messages_more":false,"turns":[],"starting":null}}"#
        )),
        "/api/session/s1/context" => Some(r#"{"used":0,"window":0}"#.into()),
        "/api/session/s1/input" => Some(r#"{"inputs":[],"held":false}"#.into()),
        "/api/session/s1/seen" => Some(String::new()),
        _ => None,
    }
}

fn answer(mut stream: TcpStream, log: Log) {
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
    let method = raw.lines().next().and_then(|l| l.split_whitespace().next()).unwrap_or("GET");
    let path = raw.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"files\"}\n\n");
        // Core's fallback watcher announces polling once the client has leased a watcher; the Files header shows
        // it. The client ignores the event before it has a watch target, so wait for the lease (not a fixed delay,
        // which races a slow runner) and repeat the announcement until the run ends.
        let leased = |log: &Log| log.lock().unwrap().iter().any(|l| l.starts_with("WATCH_BODY ") && l.contains(r#""action":"renew""#));
        let event = b"event: files.watch\ndata: {\"id\":2,\"cursor\":\"log_files:2\",\"type\":\"files.watch\",\"data\":{\"project_id\":\"p1\",\"workspace\":\"/tmp/nexus-rune-files\",\"status\":\"polling\"}}\n\n";
        for tick in 0..300 {
            thread::sleep(Duration::from_millis(100));
            let announce = leased(&log) && tick % 5 == 0;
            if stream.write_all(if announce { event } else { b": keepalive\n\n" }).is_err() { break; }
        }
        return;
    }
    let reply = |stream: &mut TcpStream, body: &str| {
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
    };
    match body(path, &log, method, &raw) {
        Some(b) => reply(&mut stream, &b),
        None => { let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"); }
    }
}

struct Run { elements: Vec<serde_json::Value>, log: Vec<String> }

impl Run {
    fn keyed(&self, key: &str) -> bool {
        self.elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
    }
    fn texts(&self) -> Vec<&str> {
        self.elements.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str())).collect()
    }
}

fn run_client(name: &str, script: &str, at: &str) -> Run {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let log = seen.clone();
            thread::spawn(move || answer(conn, log));
        }
    });
    let dir = std::env::temp_dir().join(format!("nexus-rune-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tree = dir.join("tree.json");
    let script_file = dir.join("script.json");
    std::fs::write(&script_file, script).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", at, "--size", "1200x800", "--tree"]).arg(&tree)
        .arg("--script").arg(&script_file)
        .env("NEXUS_URL", &url).env("NEXUS_RUNE_SESSION", "s1").env("NEXUS10_HOME", &dir)
        .output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements: value["elements"].as_array().unwrap().clone(), log: log.lock().unwrap().clone() }
}

fn file_bodies(r: &Run) -> Vec<serde_json::Value> {
    r.log.iter().filter_map(|l| l.strip_prefix("FILES_BODY ")).map(|b| serde_json::from_str(b).expect("file body json")).collect()
}

#[test]
fn a_files_entry_and_the_blank_area_open_the_manifest_context_menus() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"secondary-click","key":"README.md"}]"#;
    let r = run_client("files-menu", script, "2.8");
    assert!(r.keyed("file-menu"), "the file context menu opens: {:?}", r.texts());
    for id in ["files.open_system", "files.open_location", "files.new_file", "files.new_folder", "files.rename", "files.delete", "copy.file_path", "file.insert_mention", "layout.open_to_side"] {
        assert!(r.keyed(id), "{id} is in the file menu");
    }
    assert!(!r.keyed("session.rename"), "the session menu did not open");

    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"secondary-click","key":"files-blank"}]"#;
    let r = run_client("files-blank-menu", script, "2.8");
    assert!(r.keyed("file-menu"), "the blank-area menu opens: {:?}", r.texts());
    for id in ["files.open_location", "files.new_file", "files.new_folder"] { assert!(r.keyed(id), "{id}"); }
    assert!(!r.keyed("files.delete"), "blank area has no entry to delete");
}

#[test]
fn copy_path_runs_from_the_file_menu_and_from_its_key_binding() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"secondary-click","key":"README.md"},
        {"t":2.6,"type":"tap","key":"copy.file_path"}
    ]"#;
    let r = run_client("files-copy-menu", script, "3.4");
    assert!(r.texts().contains(&"Copied path"), "menu Copy Path shows its notice: {:?}", r.texts());

    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"tap","key":"README.md"},
        {"t":2.6,"type":"key","name":"y"}
    ]"#;
    let r = run_client("files-copy-key", script, "3.4");
    assert!(r.texts().contains(&"Copied path"), "y copies the selected file path: {:?}", r.texts());

    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"tap","key":"src"},
        {"t":2.6,"type":"key","name":"y"}
    ]"#;
    let r = run_client("files-copy-key-dir", script, "3.4");
    assert!(r.texts().contains(&"Copied path"), "y copies the selected folder path: {:?}", r.texts());
}

#[test]
fn new_file_rename_and_delete_run_through_the_dialogs_and_core() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"secondary-click","key":"README.md"},
        {"t":2.4,"type":"tap","key":"files.new_file"},
        {"t":2.8,"type":"type","text":"notes.txt"},
        {"t":3.2,"type":"tap","key":"file-operation-save"},
        {"t":4.0,"type":"secondary-click","key":"README.md"},
        {"t":4.4,"type":"tap","key":"files.rename"},
        {"t":4.8,"type":"type","text":"2"},
        {"t":5.2,"type":"tap","key":"file-operation-save"},
        {"t":6.0,"type":"secondary-click","key":"README.md"},
        {"t":6.4,"type":"tap","key":"files.delete"},
        {"t":6.8,"type":"tap","key":"ok"}
    ]"#;
    let r = run_client("files-ops", script, "7.5");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 3, "three file mutations reached Core: {:?}", r.log);
    assert_eq!(bodies[0]["action"], "create_file");
    assert_eq!(bodies[0]["path"], "notes.txt");
    assert_eq!(bodies[1]["action"], "rename");
    assert_eq!(bodies[1]["path"], "README.md");
    assert_eq!(bodies[1]["to"], "README.md2");
    assert_eq!(bodies[2]["action"], "delete");
    assert_eq!(bodies[2]["path"], "README.md");
    assert!(r.log.iter().any(|l| l.starts_with("POST /api/project/p1/files")), "{:?}", r.log);
}

#[test]
fn a_new_folder_is_created_from_the_blank_area_menu() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"secondary-click","key":"files-blank"},
        {"t":2.4,"type":"tap","key":"files.new_folder"},
        {"t":2.8,"type":"type","text":"docs"},
        {"t":3.2,"type":"tap","key":"file-operation-save"}
    ]"#;
    let r = run_client("files-new-folder", script, "4.0");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 1, "one create reached Core: {:?}", r.log);
    assert_eq!(bodies[0]["action"], "create_dir");
    assert_eq!(bodies[0]["path"], "docs");
}

#[test]
fn ignored_files_hide_and_show_from_the_files_header() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"}]"#;
    let shown = run_client("files-ignored-shown", script, "2.2");
    assert!(shown.texts().contains(&"ignored.log"), "{:?}", shown.texts());
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"files-toggle-ignored"}]"#;
    let hidden = run_client("files-ignored-hidden", script, "2.8");
    assert!(!hidden.texts().contains(&"ignored.log"), "the ignored entry is hidden: {:?}", hidden.texts());
}

#[test]
fn the_root_toggle_reads_the_project_checkout_or_the_session_worktree() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.2,"type":"tap","key":"files-root"}]"#;
    let r = run_client("files-root", script, "3.2");
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/project/p1/files?path=&session=s1")), "the session worktree was read: {:?}", r.log);
    assert!(r.texts().contains(&"Files: session checkout"), "the toggle said which root: {:?}", r.texts());
}

#[test]
fn open_system_and_open_location_use_cores_file_open_endpoint() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"secondary-click","key":"README.md"},
        {"t":2.4,"type":"tap","key":"files.open_system"},
        {"t":3.2,"type":"secondary-click","key":"README.md"},
        {"t":3.6,"type":"tap","key":"files.open_location"}
    ]"#;
    let r = run_client("files-open", script, "4.4");
    assert!(r.log.iter().any(|l| l == "POST /api/project/p1/file/open?path=README.md"), "open with the system app: {:?}", r.log);
    assert!(r.log.iter().any(|l| l == "POST /api/project/p1/file/open?path=README.md&reveal=1"), "reveal the location: {:?}", r.log);
}

#[test]
fn open_to_the_side_opens_the_file_in_a_new_group() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"secondary-click","key":"README.md"},
        {"t":2.4,"type":"tap","key":"layout.open_to_side"}
    ]"#;
    let r = run_client("files-to-side", script, "3.2");
    let groups: Vec<&str> = r.elements.iter().filter_map(|e| e.get("key").and_then(|k| k.as_str()))
        .filter(|k| k.starts_with("group-")).collect();
    assert_eq!(groups.len(), 2, "the file opened in a second group: {groups:?}");
}

#[test]
fn insert_mention_puts_the_relative_path_in_the_composer() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"secondary-click","key":"README.md"},
        {"t":2.4,"type":"tap","key":"file.insert_mention"}
    ]"#;
    let r = run_client("files-mention", script, "3.0");
    assert!(r.keyed("composer"), "the composer is still there");
    assert!(r.texts().iter().any(|t| t.contains("@README.md")), "the mention is in the composer: {:?}", r.texts());
}

#[test]
fn cores_polling_watch_event_shows_in_the_files_header() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"}]"#;
    let r = run_client("files-watch-status", script, "3.2");
    assert!(r.keyed("files-watch-status"), "the watcher status line is shown: {:?}", r.texts());
    assert!(r.texts().contains(&"Polling every 3 seconds"), "{:?}", r.texts());
}

#[test]
fn the_files_surface_leases_and_releases_the_workspace_watcher() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.4,"type":"tap","key":"Git"}]"#;
    let r = run_client("files-watch", script, "3.2");
    let leases: Vec<&String> = r.log.iter().filter(|l| l.starts_with("WATCH_BODY ")).collect();
    assert!(leases.iter().any(|l| l.contains(r#""action":"renew""#)), "the Files pane leased a watcher: {:?}", r.log);
    assert!(leases.iter().any(|l| l.contains(r#""action":"release""#)), "leaving Files released it: {:?}", r.log);
    assert!(leases.iter().all(|l| l.contains("rune-files-")), "one client id is used: {leases:?}");
}
