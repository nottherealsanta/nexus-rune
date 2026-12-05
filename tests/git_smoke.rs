//! Git actions against a fake Core that records headers and bodies: commit with a message and switch branch each
//! read the live sessions, confirm, then POST a keyed `git/action` carrying the sessions they were confirmed against.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Default)]
struct Seen {
    /// `METHOD path`, the lower-cased head, and the body.
    requests: Vec<(String, String, String)>,
    conflict_once: bool,
    conflict_seen: bool,
}

fn json(path: &str) -> Option<String> {
    Some(match path {
        "/api/info" => r#"{"pid":4242,"home":"/tmp/nexus-rune-git/home"}"#.into(),
        "/api/snapshot" => r#"{"watermark":{"generation":"log_g","head":1,"head_cursor":"log_g:1","floor":0},
            "projects":[{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-git","position":0,"status":"current","created":1.0}],
            "sessions":[],"running":[],"approvals":[],"questions":[]}"#.into(),
        "/api/model" => r#"{"models":[]}"#.into(),
        "/api/config" => r#"{"values":{},"revision":"rev1"}"#.into(),
        "/api/manager" => r#"{"enabled":false}"#.into(),
        "/api/project/p1/worktrees" => r#"{"worktrees":[{"path":"/tmp/nexus-rune-git","branch":"main","main":true},{"path":"/tmp/feature","branch":"feature","main":false}]}"#.into(),
        "/api/project/p1/git/diff" => r#"{"staged":"","unstaged":"feature diff"}"#.into(),
        "/api/project/p1/git" => r#"{"worktree":"/tmp/nexus-rune-git","branch":"main","changes":[{"path":"a.txt","status":"M ","staged":true,"unstaged":false,"added":2,"removed":1}],
            "branches":[{"name":"main","local":true,"current":true},{"name":"feature","local":true,"current":false},{"name":"origin/main","local":false,"current":false}],"push_upstream":null}"#.into(),
        "/api/project/p1/git/live" => r#"{"working":[{"id":"s3","title":"Needs approval"}],"idle":[]}"#.into(),
        "/api/project/p1/git/action" => "{}".into(),
        _ => return None,
    })
}

fn answer(mut conn: TcpStream, seen: Arc<Mutex<Seen>>) {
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
    let mut guard = seen.lock().unwrap();
    guard.requests.push((format!("{method} {path}"), head.to_ascii_lowercase(), body.to_owned()));
    if path == "/api/project/p1/git/action" && guard.conflict_once {
        guard.conflict_once = false;
        guard.conflict_seen = true;
        let b = r#"{"error":"new sessions","code":"worktree_live"}"#;
        let _ = write!(conn, "HTTP/1.1 409 Conflict\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", b.len(), b);
        return;
    }
    if path == "/api/project/p1/git/live" && guard.conflict_seen {
        let b = r#"{"working":[{"id":"s4","title":"New worker"}],"idle":[]}"#;
        let _ = write!(conn, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", b.len(), b);
        return;
    }
    drop(guard);
    let bare = path.split('?').next().unwrap_or(&path);
    if bare.starts_with("/api/event") {
        let _ = conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {}\n\n");
        return;
    }
    match json(bare) {
        Some(b) => { let _ = write!(conn, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", b.len(), b); }
        None => { let _ = conn.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"); }
    }
}

fn run(name: &str, script: &str, at: &str) -> (Vec<serde_json::Value>, Vec<(String, String, String)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Seen>> = Arc::default();
    seen.lock().unwrap().conflict_once = name.starts_with("git-conflict");
    let log = seen.clone();
    thread::spawn(move || { for conn in listener.incoming().flatten() { let seen = seen.clone(); thread::spawn(move || answer(conn, seen)); } });
    let dir = std::env::temp_dir().join(format!("nexus-rune-git-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (tree, snap, file) = (dir.join("tree.json"), dir.join("shot.png"), dir.join("script.json"));
    std::fs::write(&file, script).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nexus-rune")).args(["--realtime", "--at", at, "--size", "1200x800", "--snap"]).arg(&snap)
        .arg("--tree").arg(&tree).arg("--script").arg(&file).env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(&snap, std::path::Path::new(&keep).join(format!("{name}.png")));
    }
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).unwrap()).unwrap();
    let els = v["elements"].as_array().unwrap().clone();
    let reqs = log.lock().unwrap().requests.clone();
    let _ = std::fs::remove_dir_all(&dir);
    (els, reqs)
}

fn texts(els: &[serde_json::Value]) -> Vec<&str> { els.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str())).collect() }

#[test]
fn commit_asks_for_a_message_confirms_the_live_sessions_and_posts_a_keyed_action() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"git.commit"},{"t":4.8,"type":"type","text":"fix the bug"},{"t":5.4,"type":"key","name":"Enter"},{"t":6.5,"type":"tap","key":"ok"}]"#;
    let (els, reqs) = run("git-commit", script, "8");
    let _ = texts(&els);
    assert!(reqs.iter().any(|r| r.0 == "GET /api/project/p1/git/live"), "{:?}", reqs.iter().map(|r| &r.0).collect::<Vec<_>>());
    let post = reqs.iter().find(|r| r.0 == "POST /api/project/p1/git/action").expect("the action was sent");
    assert!(post.1.contains("idempotency-key: rune-"), "{}", post.1);
    let b: serde_json::Value = serde_json::from_str(&post.2).unwrap();
    assert_eq!(b, serde_json::json!({"action": "commit", "value": "fix the bug", "confirmed_live": ["s3"]}));
}

#[test]
fn the_branch_picker_lists_local_branches_and_switching_confirms_first() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"branch-name"},{"t":5.0,"type":"tap","key":"branch:feature"},{"t":6.0,"type":"tap","key":"ok"}]"#;
    let (els, reqs) = run("git-switch", script, "8");
    let _ = els;
    let post = reqs.iter().find(|r| r.0 == "POST /api/project/p1/git/action").expect("the switch was sent");
    let b: serde_json::Value = serde_json::from_str(&post.2).unwrap();
    assert_eq!((b["action"].as_str(), b["value"].as_str()), (Some("switch"), Some("feature")));
}

#[test]
fn the_commit_dialog_and_the_branch_picker_render() {
    let (els, _) = run("git-ui-commit", r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"git.commit"},{"t":4.6,"type":"type","text":"fix the bug"}]"#, "6");
    assert!(texts(&els).contains(&"Commit message"), "{:?}", texts(&els));
    let (els, _) = run("git-ui-picker", r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"branch-name"}]"#, "6");
    let t = texts(&els);
    assert!(t.contains(&"feature") && t.contains(&"current") && !t.contains(&"origin/main"), "{t:?}");
}

#[test]
fn discard_selected_file_asks_before_sending() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"folder-./"},{"t":5.0,"type":"tap","key":"Staged-a.txt"},{"t":6.0,"type":"tap","key":"git.discard"},{"t":7.0,"type":"tap","key":"ok"}]"#;
    let (_, reqs) = run("git-discard", script, "9");
    let post = reqs.iter().find(|r| r.0 == "POST /api/project/p1/git/action").expect("discard sent");
    assert!(post.1.contains("idempotency-key: rune-"));
    assert_eq!(serde_json::from_str::<serde_json::Value>(&post.2).unwrap(), serde_json::json!({"action":"discard","paths":["a.txt"],"confirmed_live":["s3"]}));
}

#[test]
fn live_conflict_reasks_before_retry_with_a_new_key() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"git.fetch"},{"t":5.5,"type":"tap","key":"ok"},{"t":7.0,"type":"tap","key":"ok"}]"#;
    let (_, reqs) = run("git-conflict", script, "9");
    assert_eq!(reqs.iter().filter(|r| r.0 == "GET /api/project/p1/git/live").count(), 2);
    let posts: Vec<_> = reqs.iter().filter(|r| r.0 == "POST /api/project/p1/git/action").collect();
    assert_eq!(posts.len(), 2);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&posts[1].2).unwrap()["confirmed_live"], serde_json::json!(["s4"]));
    assert_ne!(posts[0].1.lines().find(|l| l.starts_with("idempotency-key:")), posts[1].1.lines().find(|l| l.starts_with("idempotency-key:")));
}

#[test]
fn selected_worktree_drives_status_diff_and_actions() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"worktree-selector"},{"t":4.8,"type":"tap","key":"worktree:/tmp/feature"},{"t":5.8,"type":"tap","key":"folder-./"},{"t":6.7,"type":"tap","key":"Staged-a.txt"},{"t":7.7,"type":"tap","key":"git.discard"},{"t":9.0,"type":"tap","key":"ok"}]"#;
    let (_, reqs) = run("git-worktree", script, "11");
    let paths: Vec<_> = reqs.iter().map(|r| r.0.as_str()).collect();
    assert!(paths.iter().any(|p| p.starts_with("GET /api/project/p1/git?worktree=%2Ftmp%2Ffeature")), "{paths:?}");
    assert!(paths.iter().any(|p| p.starts_with("GET /api/project/p1/git/diff?path=a.txt&worktree=%2Ftmp%2Ffeature")), "{paths:?}");
    assert!(paths.iter().any(|p| p.starts_with("GET /api/project/p1/git/live?worktree=%2Ftmp%2Ffeature")), "{paths:?}");
    let post = reqs.iter().find(|r| r.0 == "POST /api/project/p1/git/action").expect("discard sent");
    let b: serde_json::Value = serde_json::from_str(&post.2).unwrap();
    assert_eq!(b["worktree"], "/tmp/feature");
}

#[test]
fn force_delete_warns_before_asking_the_live_confirmation() {
    let script = r#"[{"t":2.0,"type":"key","name":"p","cmd":true},{"t":2.5,"type":"type","text":"Force delete branch"},{"t":3.4,"type":"key","name":"Enter"},{"t":4.6,"type":"type","text":"old"},{"t":5.2,"type":"key","name":"Enter"}]"#;
    let (els, reqs) = run("git-force-warning", script, "6");
    let t = texts(&els);
    assert!(t.iter().any(|x| x.contains("Force deleting old can permanently lose unmerged commits")), "{t:?}");
    assert!(!reqs.iter().any(|r| r.0.starts_with("GET /api/project/p1/git/live")), "no live check before the warning is accepted");
    assert!(!reqs.iter().any(|r| r.0 == "POST /api/project/p1/git/action"));
}

#[test]
fn force_delete_then_asks_the_live_confirmation_and_sends_force_confirmed() {
    let script = r#"[{"t":2.0,"type":"key","name":"p","cmd":true},{"t":2.5,"type":"type","text":"Force delete branch"},{"t":3.4,"type":"key","name":"Enter"},{"t":4.6,"type":"type","text":"old"},{"t":5.2,"type":"key","name":"Enter"},{"t":6.2,"type":"tap","key":"ok"},{"t":7.6,"type":"tap","key":"ok"}]"#;
    let (_, reqs) = run("git-force-delete", script, "9");
    assert_eq!(reqs.iter().filter(|r| r.0.starts_with("GET /api/project/p1/git/live")).count(), 1);
    let post = reqs.iter().find(|r| r.0 == "POST /api/project/p1/git/action").expect("force delete sent");
    let b: serde_json::Value = serde_json::from_str(&post.2).unwrap();
    assert_eq!((b["action"].as_str(), b["value"].as_str(), b["force_confirmed"].as_bool()), (Some("branch_delete_force"), Some("old"), Some(true)));
    assert_eq!(b["confirmed_live"], serde_json::json!(["s3"]));
}
