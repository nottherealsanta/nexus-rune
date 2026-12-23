//! Headless checks for Rune's breadcrumbs, numbered group focus and zen mode against a fake Core.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

const PROJECT: &str = "/tmp/nexus-rune-chrome";
const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Chrome session","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}"#;
const SOURCE: &str = "fn main() {\n    println!(\"chrome\");\n}\n";
const README: &str = "# Read me\n\nSibling file.\n";

type Log = Arc<Mutex<Vec<String>>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode { Plain, Approval }

fn body(path: &str, mode: Mode) -> Option<String> {
    let bare = path.split('?').next().unwrap_or(path);
    let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
    Some(match bare {
        "/api/info" => format!(r#"{{"pid":4242,"home":"{PROJECT}/home","version":"0.10.0","api_version":{{"major":1,"minor":7}}}}"#),
        "/api/snapshot" => if mode == Mode::Approval {
            format!(r#"{{"watermark":{{"generation":"log_ic","head":1,"head_cursor":"log_ic:1","floor":0}},
                "projects":[{{"id":"p1","name":"chrome","path":"{PROJECT}","position":0,"status":"current","created":1.0}}],
                "sessions":[{SESSION},{{"id":"s2","project_id":"p1","title":"Hidden session","agent":"build","model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":1.0,"updated":2.0,"archived":false}}],
                "running":[{{"session_id":"s2","id":"trn_s2"}}],
                "approvals":[{{"id":"ap1","session_id":"s2","call_id":"c1","tool":"bash","title":"Run tests","args":{{"command":"cargo test"}}}}],
                "questions":[]}}"#)
        } else {
            format!(r#"{{"watermark":{{"generation":"log_ic","head":1,"head_cursor":"log_ic:1","floor":0}},
                "projects":[{{"id":"p1","name":"chrome","path":"{PROJECT}","position":0,"status":"current","created":1.0}}],
                "sessions":[{SESSION}],"running":[],"approvals":[],"questions":[]}}"#)
        },
        "/api/model" => r#"{"models":[{"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1050000,"efforts":["low","medium","high"]}]}"#.into(),
        "/api/config" => r#"{"values":{},"revision":"rev1"}"#.into(),
        "/api/manager" => r#"{"enabled":false}"#.into(),
        "/api/project/p1/worktrees" => format!(r#"{{"worktrees":[{{"path":"{PROJECT}","branch":"main","main":true}}]}}"#),
        "/api/project/p1/git" => r#"{"branches":[],"changes":[]}"#.into(),
        "/api/project/p1/prompts" => r#"{"prompts":[]}"#.into(),
        "/api/project/p1/watch" => "{}".into(),
        "/api/project/p1/files" => {
            let entries = if query.contains("path=src%2Fui") {
                r#"[{"name":"editor.rs","kind":"file"},{"name":"tabs.rs","kind":"file"}]"#
            } else if query.contains("path=src") {
                r#"[{"name":"ui","kind":"directory"},{"name":"lib.rs","kind":"file"},{"name":"main.rs","kind":"file"}]"#
            } else {
                r#"[{"name":"README.md","kind":"file"},{"name":"src","kind":"directory"}]"#
            };
            format!(r#"{{"path":"","entries":{entries}}}"#)
        }
        "/api/project/p1/file" => {
            if query.contains("README.md") {
                serde_json::json!({"content": README, "revision": "rev1", "language": "markdown"}).to_string()
            } else {
                serde_json::json!({"content": SOURCE, "revision": "rev1", "language": "rust"}).to_string()
            }
        }
        "/api/fs/stat" => {
            let is_readme = query.contains("README.md");
            let rel = if is_readme { "README.md" } else { "src/ui/editor.rs" };
            serde_json::json!({
                "path": format!("{PROJECT}/{rel}"), "requested": format!("{PROJECT}/{rel}"),
                "kind": "file", "size": 20, "mime": "text/plain", "editable": true, "too_large": false,
                "project": {"project_id": "p1", "directory": PROJECT, "path": rel}
            }).to_string()
        }
        "/api/terminal" | "/api/kernel" | "/api/bash" => "[]".into(),
        "/api/browser/tabs" => r#"{"tabs":[]}"#.into(),
        "/api/session/s1/open" | "/api/session/s2/open" => {
            let id = if bare.ends_with("s2/open") { "s2" } else { "s1" };
            let title = if id == "s2" { "Hidden session" } else { "Chrome session" };
            format!(r#"{{"session":{{"id":"{id}","project_id":"p1","title":"{title}","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}},"messages":[],"messages_more":false,"turns":[],"starting":null}}"#)
        }
        "/api/session/s1/context" | "/api/session/s2/context" => r#"{"used":0,"window":0}"#.into(),
        "/api/session/s1/input" | "/api/session/s2/input" => r#"{"inputs":[],"held":false}"#.into(),
        "/api/session/s1/seen" | "/api/session/s2/seen" => String::new(),
        _ => return None,
    })
}

fn answer(mut stream: TcpStream, log: Log, mode: Mode) {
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
    let path = raw.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
    log.lock().unwrap().push(path.to_owned());
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"eq\"}\n\n");
        for _ in 0..80 { thread::sleep(std::time::Duration::from_millis(100)); if stream.write_all(b": keepalive\n\n").is_err() { break; } }
        return;
    }
    let (status, body) = match body(path, mode) {
        Some(b) => (200, b),
        None => (404, String::new()),
    };
    let _ = write!(stream, "HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
}

fn texts(els: &[serde_json::Value]) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
        if let Some(t) = v.get("text").and_then(|x| x.as_str()) { out.push(t.to_owned()); }
        for key in ["children", "elements"] {
            if let Some(list) = v.get(key).and_then(|x| x.as_array()) { for c in list { walk(c, out); } }
        }
    }
    for e in els { walk(e, &mut out); }
    out
}

fn has(els: &[serde_json::Value], key: &str) -> bool {
    els.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
}

fn run(name: &str, size: &str, theme: &str, script: &str, at: &str, mode: Mode) -> (Vec<serde_json::Value>, Vec<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    thread::spawn(move || { for conn in listener.incoming().flatten() { let log = seen.clone(); thread::spawn(move || answer(conn, log, mode)); } });
    let dir = std::env::temp_dir().join(format!("nexus-rune-ide-chrome-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (tree, snap, script_file) = (dir.join("tree.json"), dir.join("shot.png"), dir.join("script.json"));
    std::fs::write(&script_file, script).unwrap();
    let shot_path = std::env::var_os("NEXUS_RUNE_SHOTS").map(|d| {
        let p = PathBuf::from(d);
        let _ = std::fs::create_dir_all(&p);
        p.join(format!("{name}-{theme}.png"))
    });
    let out = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", at, "--size", size, "--theme", theme, "--snap"]).arg(shot_path.as_ref().unwrap_or(&snap))
        .arg("--tree").arg(&tree).arg("--script").arg(&script_file)
        .env("NEXUS_URL", &url).env("NEXUS_TOKEN", "test-token").env("NEXUS_RUNE_SESSION", "s1").env("NEXUS10_HOME", &dir)
        .output().expect("run the Rune binary");
    assert!(out.status.success(), "client exited: {:?}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (value["elements"].as_array().unwrap().clone(), log.lock().unwrap().clone())
}

const OPEN_NESTED: &str = r#"[
    {"t":1.1,"type":"tap","key":"Files"},
    {"t":1.8,"type":"tap","key":"src"},
    {"t":2.5,"type":"tap","key":"src/ui"},
    {"t":3.2,"type":"tap","key":"src/ui/editor.rs"}
]"#;

#[test]
fn breadcrumb_segments_list_siblings_drill_into_folders_and_open_a_preview() {
    let script = r#"[
        {"t":1.1,"type":"tap","key":"Files"},
        {"t":1.8,"type":"tap","key":"src"},
        {"t":2.5,"type":"tap","key":"src/ui"},
        {"t":3.2,"type":"tap","key":"src/ui/editor.rs"},
        {"t":4.2,"type":"tap","key":"crumb-0"},
        {"t":5.2,"type":"tap","key":"crumb-entry-0"}
    ]"#;
    let (els, log) = run("drill", "1200x800", "dark", script, "6.2", Mode::Plain);
    assert!(has(&els, "crumbs") && has(&els, "crumb-0") && has(&els, "crumb-1") && has(&els, "crumb-2"), "breadcrumb segments replace the path: {:?}", texts(&els));
    let t = texts(&els);
    assert!(t.contains(&"src".to_owned()) && t.contains(&"ui".to_owned()) && t.contains(&"editor.rs".to_owned()), "{t:?}");
    assert!(has(&els, "crumbs-menu"), "clicking a segment opens its dropdown");
    assert!(log.iter().any(|p| p.starts_with("/api/project/p1/files?path=")), "the dropdown listed the folder: {log:?}");
    assert!(log.iter().any(|p| p.contains("path=src")), "choosing a folder listed its contents: {log:?}");
    assert!(has(&els, "crumb-entry-0") && has(&els, "crumb-entry-1"), "the drilled folder shows its entries: {:?}", texts(&els));

    let open_script = r#"[
        {"t":1.1,"type":"tap","key":"Files"},
        {"t":1.8,"type":"tap","key":"src"},
        {"t":2.5,"type":"tap","key":"src/ui"},
        {"t":3.2,"type":"tap","key":"src/ui/editor.rs"},
        {"t":4.2,"type":"tap","key":"crumb-0"},
        {"t":5.4,"type":"tap","key":"crumb-entry-1"}
    ]"#;
    let (els2, log2) = run("open-sibling", "1200x800", "light", open_script, "6.6", Mode::Plain);
    assert!(log2.iter().any(|p| p.starts_with("/api/fs/stat?path=") && p.contains("README.md")), "choosing a file opens it through open_path: {log2:?}");
    assert!(!has(&els2, "crumbs-menu"), "choosing a file closes the dropdown");
    let t2 = texts(&els2);
    assert!(t2.iter().filter(|x| *x == "README.md").count() >= 2, "the preview tab and breadcrumb show the sibling: {t2:?}");
    assert!(els2.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some("crumb-0") && e.get("label").and_then(|l| l.as_str()) == Some("README.md")), "the breadcrumb now names the opened sibling: {t2:?}");
    assert!(t2.iter().any(|x| x.contains("Read me")), "the sibling file loaded in the same group");
}

#[test]
fn zen_hides_the_shell_only_shows_the_focused_group_and_esc_restores() {
    let zen = r#"[
        {"t":1.1,"type":"tap","key":"Files"},
        {"t":1.8,"type":"tap","key":"src"},
        {"t":2.5,"type":"tap","key":"src/ui"},
        {"t":3.2,"type":"tap","key":"src/ui/editor.rs"},
        {"t":4.0,"type":"key","name":"x","ctrl":true},
        {"t":4.4,"type":"key","name":"z"}
    ]"#;
    let (els, _) = run("zen", "1200x800", "dark", zen, "5.0", Mode::Plain);
    assert!(has(&els, "zen"), "zen root is drawn");
    for key in ["rail", "left", "right", "top"] { assert!(!has(&els, key), "zen hides {key}: {:?}", texts(&els)); }
    assert!(has(&els, "group-1") && has(&els, "crumbs"), "the focused group and its breadcrumbs stay");

    let back = r#"[
        {"t":1.1,"type":"tap","key":"Files"},
        {"t":1.8,"type":"tap","key":"src"},
        {"t":2.5,"type":"tap","key":"src/ui"},
        {"t":3.2,"type":"tap","key":"src/ui/editor.rs"},
        {"t":4.0,"type":"key","name":"x","ctrl":true},
        {"t":4.4,"type":"key","name":"z"},
        {"t":5.2,"type":"key","name":"Escape"}
    ]"#;
    let (els2, _) = run("zen-esc", "1200x800", "light", back, "5.8", Mode::Plain);
    assert!(!has(&els2, "zen") && has(&els2, "top") && has(&els2, "rail") && has(&els2, "left"), "Esc restores the shell: {:?}", texts(&els2));

    let palette = r#"[
        {"t":1.1,"type":"tap","key":"Files"},
        {"t":1.8,"type":"tap","key":"src"},
        {"t":2.5,"type":"tap","key":"src/ui"},
        {"t":3.2,"type":"tap","key":"src/ui/editor.rs"},
        {"t":4.0,"type":"key","name":"x","ctrl":true},
        {"t":4.4,"type":"key","name":"z"},
        {"t":5.0,"type":"key","name":"p","cmd":true,"shift":true}
    ]"#;
    let (els3, _) = run("zen-palette", "1200x800", "dark", palette, "5.6", Mode::Plain);
    assert!(has(&els3, "zen") && has(&els3, "zen") && texts(&els3).iter().any(|t| t.contains("palette") || t.contains("Command") || t.contains("commands")), "the palette opens inside zen: {:?}", texts(&els3));
}

#[test]
fn opening_search_or_settings_from_zen_shows_them() {
    let after_zen = |event: &str| format!(r#"[
        {{"t":1.1,"type":"tap","key":"Files"}},
        {{"t":2.0,"type":"key","name":"x","ctrl":true}},
        {{"t":2.4,"type":"key","name":"z"}},
        {event}
    ]"#);
    let search = after_zen(r#"{"t":3.2,"type":"key","name":"f","cmd":true,"shift":true}"#);
    let (els, _) = run("zen-search", "1200x800", "dark", &search, "4.0", Mode::Plain);
    assert!(!has(&els, "zen") && has(&els, "left") && has(&els, "find-files-input"), "Search shows: {:?}", texts(&els));
    let settings = after_zen(r#"{"t":3.2,"type":"key","name":",","cmd":true}"#);
    let (els, _) = run("zen-settings", "1200x800", "dark", &settings, "4.0", Mode::Plain);
    assert!(!has(&els, "zen") && texts(&els).iter().any(|t| t.contains("Back to app")), "Settings shows: {:?}", texts(&els));
}

#[test]
fn narrow_header_collapses_middle_segments_and_keeps_the_file_name() {
    let script = OPEN_NESTED;
    let (els, _) = run("narrow", "600x700", "dark", script, "4.0", Mode::Plain);
    assert!(has(&els, "crumbs"), "breadcrumbs present");
    assert!(has(&els, "crumb-ellipsis"), "a narrow header collapses the middle segments: {:?}", texts(&els));
    assert!(has(&els, "crumb-2"), "the file name stays visible");
}

#[test]
fn a_pending_approval_in_zen_shows_a_pill_that_leaves_zen_for_that_session() {
    let script = r#"[
        {"t":1.1,"type":"tap","key":"Files"},
        {"t":1.8,"type":"tap","key":"src"},
        {"t":2.5,"type":"tap","key":"src/ui"},
        {"t":3.2,"type":"tap","key":"src/ui/editor.rs"},
        {"t":4.0,"type":"key","name":"x","ctrl":true},
        {"t":4.4,"type":"key","name":"z"},
        {"t":5.4,"type":"tap","key":"zen-waiting"}
    ]"#;
    let (els, log) = run("zen-approval", "1200x800", "dark", script, "6.6", Mode::Approval);
    assert!(!has(&els, "zen") && has(&els, "top"), "clicking the indicator leaves zen");
    assert!(log.iter().any(|p| p.contains("/api/session/s2/open")), "it opened the hidden waiting session: {log:?}");
}

#[test]
#[ignore]
fn capture_screenshots() {
    let _ = std::env::var_os("NEXUS_RUNE_SHOTS");
    for (theme, name) in [("dark", "breadcrumbs"), ("light", "breadcrumbs")] {
        run(name, "1200x800", theme, OPEN_NESTED, "4.0", Mode::Plain);
    }
    let dropdown = r#"[
        {"t":1.1,"type":"tap","key":"Files"},
        {"t":1.8,"type":"tap","key":"src"},
        {"t":2.5,"type":"tap","key":"src/ui"},
        {"t":3.2,"type":"tap","key":"src/ui/editor.rs"},
        {"t":4.2,"type":"tap","key":"crumb-0"}
    ]"#;
    for theme in ["dark", "light"] { run("dropdown", "1200x800", theme, dropdown, "5.4", Mode::Plain); }
    for theme in ["dark", "light"] { run("narrow-header", "600x700", theme, OPEN_NESTED, "4.0", Mode::Plain); }
    let zen = r#"[
        {"t":1.1,"type":"tap","key":"Files"},
        {"t":1.8,"type":"tap","key":"src"},
        {"t":2.5,"type":"tap","key":"src/ui"},
        {"t":3.2,"type":"tap","key":"src/ui/editor.rs"},
        {"t":4.0,"type":"key","name":"x","ctrl":true},
        {"t":4.4,"type":"key","name":"z"}
    ]"#;
    for theme in ["dark", "light"] { run("zen", "1200x800", theme, zen, "5.0", Mode::Plain); }
}
