//! Quick Open against a fake Core: empty (tabs then recent), fuzzy search with highlighting,
//! `/` path completion, `>` handing over to the command palette, and the old/new shortcut keys.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

const PROJECT: &str = "/tmp/nexus-rune-quick-open";
const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Quick","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false,"directory":"/tmp/nexus-rune-quick-open"}"#;
const FILES: &str = r#"{"path":"","entries":[
    {"name":"short.txt","kind":"file"},
    {"name":"long.txt","kind":"file"}
]}"#;

type Log = Arc<Mutex<Vec<String>>>;

fn text_file(content: &str) -> String { serde_json::json!({"content": content, "revision": "rev1"}).to_string() }

fn body(path: &str, raw: &str, log: &Log) -> Response {
    let bare = path.split('?').next().unwrap_or(path);
    let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
    let method = raw.lines().next().and_then(|l| l.split_whitespace().next()).unwrap_or("GET");
    if method == "PUT" || method == "POST" {
        let req_body = raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
        log.lock().unwrap().push(format!("BODY {path} {req_body}"));
    }
    match bare {
        "/api/info" => json(r#"{"pid":4242,"home":"/tmp/nexus-rune-quick-open/home"}"#),
        "/api/snapshot" => json(&format!(r#"{{"watermark":{{"generation":"log_qo","head":1,"head_cursor":"log_qo:1","floor":0}},
            "projects":[{{"id":"p1","name":"quick","path":"{PROJECT}","position":0,"status":"current","created":1.0}}],
            "sessions":[{SESSION}],"running":[],"approvals":[],"questions":[]}}"#)),
        "/api/model" => json(r#"{"models":[]}"#),
        "/api/config" => json(r#"{"values":{},"revision":"rev1"}"#),
        "/api/manager" => json(r#"{"enabled":false}"#),
        "/api/project/p1/worktrees" => json(&format!(r#"{{"worktrees":[{{"path":"{PROJECT}","branch":"main","main":true}}]}}"#)),
        "/api/project/p1/files" => json(FILES),
        "/api/project/p1/git" => json(r#"{"worktree":"/tmp/nexus-rune-quick-open","branch":"main","changes":[],"branches":[],"push_upstream":null}"#),
        "/api/project/p1/files/search" => {
            if query.contains("q=lon") {
                json(r#"{"query":"lon","paths":["src/long.txt","docs/longer.md","src/other.txt"]}"#)
            } else {
                json(&format!(r#"{{"query":"","paths":["src/short.txt","src/long.txt"]}}"#))
            }
        }
        "/api/recent-files" => json(r#"{"files":[
            {"project_id":"p1","directory":"/tmp/nexus-rune-quick-open","path":"short.txt"},
            {"project_id":"p1","directory":"/tmp/nexus-rune-quick-open","path":"long.txt"},
            {"path":"/tmp/host.txt"}
        ]}"#),
        "/api/fs/list" => json(r#"{"path":"/tmp","requested":"/tmp/","entries":[
            {"name":"host.txt","kind":"file"},
            {"name":"host-notes.md","kind":"file"},
            {"name":"secret.txt","kind":"file"}
        ]}"#),
        "/api/project/p1/file" if query.contains("short.txt") => json(&text_file("fn main() {\n    println!(\"hi\");\n}\n")),
        "/api/project/p1/file" if query.contains("long.txt") => json(&text_file("line 1\n")),
        "/api/terminal" | "/api/kernel" | "/api/bash" => json("[]"),
        "/api/browser/tabs" => json(r#"{"tabs":[]}"#),
        "/api/session/s1/open" => json(&format!(r#"{{"session":{SESSION},"messages":[],"messages_more":false,"turns":[],"starting":null}}"#)),
        "/api/session/s1/context" => json(r#"{"used":0,"window":0}"#),
        "/api/session/s1/input" => json(r#"{"inputs":[],"held":false}"#),
        "/api/session/s1/seen" => Response::ok("text/plain", Vec::new()),
        _ => Response::status(404, ""),
    }
}

struct Response { status: u16, content_type: &'static str, body: Vec<u8> }
impl Response {
    fn ok(content_type: &'static str, body: Vec<u8>) -> Self { Self { status: 200, content_type, body } }
    fn status(status: u16, body: &str) -> Self { Self { status, content_type: "application/json", body: body.as_bytes().to_vec() } }
}
fn json(body: &str) -> Response { Response::ok("application/json", body.as_bytes().to_vec()) }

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
    let path = raw.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
    log.lock().unwrap().push(path.to_owned());
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"qo\"}\n\n");
        for _ in 0..80 { thread::sleep(std::time::Duration::from_millis(100)); if stream.write_all(b": keepalive\n\n").is_err() { break; } }
        return;
    }
    let r = body(path, &raw, &log);
    let reason = match r.status { 200 => "OK", _ => "Not Found" };
    let _ = write!(stream, "HTTP/1.1 {} {reason}\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        r.status, r.content_type, r.body.len());
    let _ = stream.write_all(&r.body);
}

fn run(name: &str, theme: &str, script: &str, at: &str) -> (Vec<serde_json::Value>, Vec<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    thread::spawn(move || { for conn in listener.incoming().flatten() { let log = seen.clone(); thread::spawn(move || answer(conn, log)); } });
    let dir = std::env::temp_dir().join(format!("nexus-rune-quick-open-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (tree, snap, script_file) = (dir.join("tree.json"), dir.join("shot.png"), dir.join("script.json"));
    std::fs::write(&script_file, script).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", at, "--size", "1440x900", "--theme", theme, "--snap"]).arg(&snap)
        .arg("--tree").arg(&tree).arg("--script").arg(&script_file)
        .env("NEXUS_URL", &url).env("NEXUS_TOKEN", "test-token").env("NEXUS_RUNE_SESSION", "s1").env("NEXUS10_HOME", &dir)
        .output().expect("run the Rune binary");
    assert!(out.status.success(), "client exited: {:?}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(&snap, std::path::Path::new(&keep).join(format!("{name}.png")));
    }
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (value["elements"].as_array().unwrap().clone(), log.lock().unwrap().clone())
}

fn has(els: &[serde_json::Value], key: &str) -> bool { els.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some(key)) }
fn texts(els: &[serde_json::Value]) -> Vec<&str> { els.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str())).collect() }

#[test]
fn quick_open_states_render_from_cmd_p_and_gt_hands_over_to_the_palette() {
    let empty = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"short.txt"},
        {"t":3.0,"type":"key","name":"p","cmd":true}]"#;
    let (els, reqs) = run("quick-open-empty-dark", "dark", empty, "4.2");
    assert!(has(&els, "quick-open-dialog"), "{:?}", texts(&els));
    assert!(reqs.iter().any(|r| r.starts_with("/api/recent-files")), "{reqs:?}");
    assert!(has(&els, "quick-open-row:/tmp/nexus-rune-quick-open/short.txt"), "{:?}", texts(&els));
    assert!(has(&els, "quick-open-row:/tmp/nexus-rune-quick-open/long.txt"));
    assert!(has(&els, "quick-open-row:/tmp/host.txt"));

    let fuzzy = r#"[{"t":1.4,"type":"key","name":"p","cmd":true},{"t":2.0,"type":"type","text":"lon"}]"#;
    let (els, reqs) = run("quick-open-fuzzy-dark", "dark", fuzzy, "3.2");
    assert!(reqs.iter().any(|r| r.contains("/api/project/p1/files/search?q=lon") && r.contains("directories=1")), "{reqs:?}");
    assert!(has(&els, "quick-open-row:src/long.txt"), "{:?}", texts(&els));
    assert!(has(&els, "quick-open-row:docs/longer.md"));
    assert!(texts(&els).contains(&"src/"));

    let path = r#"[{"t":1.4,"type":"key","name":"p","cmd":true},{"t":2.0,"type":"type","text":"/tmp/host"}]"#;
    let (els, reqs) = run("quick-open-path-dark", "dark", path, "3.4");
    assert!(reqs.iter().any(|r| r.starts_with("/api/fs/list?path=%2Ftmp%2F")), "{reqs:?}");
    assert!(has(&els, "quick-open-row:/tmp/host.txt"), "{:?}", texts(&els));
    assert!(has(&els, "quick-open-row:/tmp/host-notes.md"));
    assert!(!has(&els, "quick-open-row:/tmp/secret.txt"));

    let handover = r#"[{"t":1.4,"type":"key","name":"p","cmd":true},{"t":2.0,"type":"type","text":">Quit"}]"#;
    let (els, _) = run("quick-open-handover-dark", "dark", handover, "3.2");
    assert!(!has(&els, "quick-open-dialog"), "{:?}", texts(&els));
    assert!(has(&els, "palette-dialog"), "{:?}", texts(&els));
    assert!(texts(&els).iter().any(|s| s.contains("Quit")), "{:?}", texts(&els));

    let (els, _) = run("quick-open-empty-light", "light", empty, "4.2");
    assert!(has(&els, "quick-open-row:/tmp/host.txt"), "{:?}", texts(&els));
}
