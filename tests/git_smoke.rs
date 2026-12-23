//! Source Control pane smoke tests against a fake Core: commit box and draft, confirmations, the
//! branch picker, stash, sync errors with the Git output dialog, conflicts and per-file actions.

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
    mode: String,
    stale_stash_seen: bool,
    failed_once: bool,
}

fn json(path: &str, mode: &str) -> Option<String> {
    let git = if mode == "conflicts" {
        r#"{"worktree":"/tmp/nexus-rune-git","branch":"main","head":{"branch":null,"sha":"abc1234","detached":false},"upstream":"origin/main","ahead":1,"behind":2,"operation":null,"conflicts":[{"path":"a.txt","code":"UU"}],"stash_count":0,
            "changes":[{"path":"a.txt","status":"UU","staged":false,"unstaged":true,"added":0,"removed":0,"staged_added":0,"staged_removed":0,"unstaged_added":0,"unstaged_removed":0}]}"#
    } else if mode == "detached" {
        r#"{"worktree":"/tmp/nexus-rune-git","branch":"HEAD (no branch)","head":{"branch":null,"sha":"0123456789abcdef","detached":true},"upstream":null,"ahead":null,"behind":null,"operation":null,"conflicts":[],"stash_count":0,
            "changes":[{"path":"a.txt","status":"M ","staged":true,"unstaged":false,"added":2,"removed":1,"staged_added":2,"staged_removed":1,"unstaged_added":0,"unstaged_removed":0}],
            "branches":[{"name":"main","local":true,"current":false},{"name":"origin/main","local":false,"current":false}],"push_upstream":null}"#
    } else if mode == "no_staged" {
        r#"{"worktree":"/tmp/nexus-rune-git","branch":"main","head":{"branch":"main","sha":"abc1234","detached":false},"upstream":"origin/main","ahead":1,"behind":2,"operation":null,"conflicts":[],"stash_count":0,
            "changes":[{"path":"b.txt","status":" M","staged":false,"unstaged":true,"added":3,"removed":0,"staged_added":0,"staged_removed":0,"unstaged_added":3,"unstaged_removed":0}],
            "branches":[{"name":"main","local":true,"current":true}],"push_upstream":null}"#
    } else if mode == "ahead_zero" {
        r#"{"worktree":"/tmp/nexus-rune-git","branch":"main","head":{"branch":"main","sha":"abc1234","detached":false},"upstream":"origin/main","ahead":0,"behind":0,"operation":null,"conflicts":[],"stash_count":0,
            "changes":[{"path":"a.txt","status":"M ","staged":true,"unstaged":false,"added":2,"removed":1,"staged_added":2,"staged_removed":1,"unstaged_added":0,"unstaged_removed":0}],
            "branches":[{"name":"main","local":true,"current":true},{"name":"feature","local":true,"current":false},{"name":"origin/main","local":false,"current":false}],"push_upstream":null}"#
    } else {
        r#"{"worktree":"/tmp/nexus-rune-git","branch":"main","head":{"branch":"main","sha":"abc1234","detached":false},"upstream":"origin/main","ahead":1,"behind":2,"operation":null,"conflicts":[],"stash_count":1,
            "changes":[{"path":"a.txt","status":"M ","staged":true,"unstaged":false,"added":2,"removed":1,"staged_added":2,"staged_removed":1,"unstaged_added":0,"unstaged_removed":0},
                       {"path":"new.txt","status":"??","staged":false,"unstaged":true,"added":0,"removed":0,"staged_added":0,"staged_removed":0,"unstaged_added":0,"unstaged_removed":0},
                       {"path":"b.txt","status":" M","staged":false,"unstaged":true,"added":3,"removed":0,"staged_added":0,"staged_removed":0,"unstaged_added":3,"unstaged_removed":0}],
            "branches":[{"name":"main","local":true,"current":true},{"name":"feature","local":true,"current":false},{"name":"origin/main","local":false,"current":false}],"push_upstream":null}"#
    };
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
        "/api/project/p1/git" => git.into(),
        "/api/project/p1/git/log" => r#"{"commits":[{"subject":"last commit message"}],"more":false}"#.into(),
        "/api/project/p1/git/stash" => r#"{"entries":[{"index":0,"sha":"1111111111111111","message":"wip save","time":1.0,"branch":"main"}]}"#.into(),
        "/api/project/p1/git/output" => r#"{"entries":[{"time":1.0,"action":"sync","command":"git pull --ff-only","exit":1,"duration_ms":12.5,"output":"fatal: not possible to fast-forward","clipped":false}]}"#.into(),
        "/api/project/p1/git/live" => r#"{"working":[{"id":"s3","title":"Needs approval"}],"idle":[]}"#.into(),
        "/api/project/p1/git/action" => "{}".into(),
        "/api/project/p1/files" if mode == "conflicts" => r#"{"path":"","entries":[{"name":"a.txt","kind":"file"}]}"#.into(),
        "/api/project/p1/file" if mode == "conflicts" => r#"{"content":"top\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> other\n","revision":"rev1"}"#.into(),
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
    if path == "/api/project/p1/git/action" && guard.conflict_once && !guard.conflict_seen {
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
    if path == "/api/project/p1/git/action" {
        let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
        let action = parsed["action"].as_str().unwrap_or("");
        let mode = guard.mode.clone();
        let respond = |conn: &mut TcpStream, status: &str, b: String| {
            let _ = write!(conn, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", b.len(), b);
        };
        if mode == "fail_commit" && action == "commit" && !guard.failed_once {
            guard.failed_once = true;
            respond(&mut conn, "500 Internal Server Error", r#"{"error":"commit failed: hook rejected"}"#.into());
            return;
        }
        if mode == "sync_fail" && action == "sync" {
            respond(&mut conn, "500 Internal Server Error", r#"{"error":"sync pull failed: not possible to fast-forward"}"#.into());
            return;
        }
        if mode == "stale_stash" && action == "stash_apply" && !guard.stale_stash_seen {
            guard.stale_stash_seen = true;
            respond(&mut conn, "409 Conflict", r#"{"error":"stash entry is gone","code":"stale_stash"}"#.into());
            return;
        }
        if mode == "conflicts" && action == "resolve" && parsed["keep"].as_str() == Some("working") {
            respond(&mut conn, "409 Conflict", r#"{"error":"conflict markers remain","code":"markers_left"}"#.into());
            return;
        }
    }
    drop(guard);
    let bare = path.split('?').next().unwrap_or(&path);
    if bare.starts_with("/api/event") {
        let _ = conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {}\n\n");
        return;
    }
    let mode = seen.lock().map(|g| g.mode.clone()).unwrap_or_default();
    match json(bare, &mode) {
        Some(b) => { let _ = write!(conn, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", b.len(), b); }
        None => { let _ = conn.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"); }
    }
}

fn mode_of(name: &str) -> &'static str {
    if name.starts_with("git-conflicts") { "conflicts" }
    else if name.starts_with("git-conflict") { "conflict_live" }
    else if name.starts_with("git-fail-commit") { "fail_commit" }
    else if name.starts_with("git-sync-fail") { "sync_fail" }
    else if name.starts_with("git-stale-stash") { "stale_stash" }
    else if name.starts_with("git-markers") { "conflicts" }
    else if name.starts_with("git-detached") { "detached" }
    else if name.starts_with("git-amend-warning") { "ahead_zero" }
    else if name.starts_with("git-commit-all") { "no_staged" }
    else { "" }
}

fn run_theme(name: &str, script: &str, at: &str, theme: Option<&str>) -> (Vec<serde_json::Value>, Vec<(String, String, String)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Seen>> = Arc::default();
    {
        let mut g = seen.lock().unwrap();
        let m = mode_of(name);
        g.conflict_once = m == "conflict_live";
        g.mode = if m == "conflict_live" { String::new() } else { m.to_owned() };
    }
    let log = seen.clone();
    thread::spawn(move || { for conn in listener.incoming().flatten() { let seen = seen.clone(); thread::spawn(move || answer(conn, seen)); } });
    let dir = std::env::temp_dir().join(format!("nexus-rune-git-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (tree, snap, file) = (dir.join("tree.json"), dir.join("shot.png"), dir.join("script.json"));
    std::fs::write(&file, script).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
    cmd.args(["--realtime", "--at", at, "--size", "1440x900", "--snap"]).arg(&snap).arg("--tree").arg(&tree).arg("--script").arg(&file);
    if let Some(theme) = theme { cmd.args(["--theme", theme]); }
    let out = cmd.env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).output().unwrap();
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

fn run(name: &str, script: &str, at: &str) -> (Vec<serde_json::Value>, Vec<(String, String, String)>) {
    run_theme(name, script, at, None)
}

fn texts(els: &[serde_json::Value]) -> Vec<&str> { els.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str())).collect() }

fn post(reqs: &[(String, String, String)], action: &str) -> serde_json::Value {
    reqs.iter().filter(|r| r.0 == "POST /api/project/p1/git/action")
        .filter_map(|r| serde_json::from_str::<serde_json::Value>(&r.2).ok())
        .find(|b| b["action"].as_str() == Some(action))
        .unwrap_or_else(|| panic!("no {action} action sent: {:?}", reqs.iter().map(|r| &r.0).collect::<Vec<_>>()))
}

#[test]
fn commit_asks_for_a_message_confirms_the_live_sessions_and_posts_a_keyed_action() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"commit-message"},{"t":4.8,"type":"type","text":"fix the bug"},{"t":5.4,"type":"key","name":"Enter","cmd":true},{"t":6.5,"type":"tap","key":"ok"}]"#;
    let (els, reqs) = run("git-commit", script, "8");
    let _ = texts(&els);
    assert!(reqs.iter().any(|r| r.0 == "GET /api/project/p1/git/live"), "{:?}", reqs.iter().map(|r| &r.0).collect::<Vec<_>>());
    let post = reqs.iter().find(|r| r.0 == "POST /api/project/p1/git/action").expect("the action was sent");
    assert!(post.1.contains("idempotency-key: rune-"), "{}", post.1);
    let b: serde_json::Value = serde_json::from_str(&post.2).unwrap();
    assert_eq!(b["action"], "commit");
    assert_eq!(b["value"], "fix the bug");
    assert_eq!(b["confirmed_live"], serde_json::json!(["s3"]));
    assert_eq!(b["amend"], false);
}

#[test]
fn the_branch_picker_lists_local_branches_and_switching_confirms_first() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"branch-name"},{"t":5.0,"type":"tap","key":"branch:feature"},{"t":6.0,"type":"tap","key":"ok"}]"#;
    let (_, reqs) = run("git-switch", script, "8");
    let b = post(&reqs, "switch");
    assert_eq!(b["value"].as_str(), Some("feature"));
}

#[test]
fn the_commit_box_and_branch_picker_render() {
    let (els, _) = run("git-ui-commit", r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"commit-message"},{"t":4.6,"type":"type","text":"fix the bug"}]"#, "6");
    let t = texts(&els);
    assert!(t.contains(&"Source Control") && t.iter().any(|x| x.contains("Commit to main")), "{t:?}");
    let (els, _) = run("git-ui-picker", r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"branch-name"}]"#, "6");
    let t = texts(&els);
    for want in ["feature", "current", "origin/main", "Create branch…", "Create from…", "Checkout remote branch", "main"] {
        assert!(t.iter().any(|x| x.contains(want)), "{want} missing: {t:?}");
    }
}

#[test]
fn discard_selected_file_asks_before_sending() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":5.0,"type":"tap","key":"Changes-b.txt"},{"t":6.0,"type":"tap","key":"discard:b.txt"},{"t":7.0,"type":"tap","key":"ok"}]"#;
    let (_, reqs) = run("git-discard", script, "9");
    let sent = reqs.iter().find(|r| r.0 == "POST /api/project/p1/git/action").expect("discard sent");
    assert!(sent.1.contains("idempotency-key: rune-"));
    let b = post(&reqs, "discard");
    assert_eq!(b["paths"], serde_json::json!(["b.txt"]));
    assert_eq!(b["confirmed_live"], serde_json::json!(["s3"]));
}

#[test]
fn live_conflict_reasks_before_retry_with_a_new_key() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"key","name":"p","cmd":true,"shift":true},{"t":4.5,"type":"type","text":"Fetch"},{"t":5.2,"type":"key","name":"Enter"},{"t":6.5,"type":"tap","key":"ok"},{"t":8.0,"type":"tap","key":"ok"}]"#;
    let (_, reqs) = run("git-conflict", script, "10");
    assert_eq!(reqs.iter().filter(|r| r.0 == "GET /api/project/p1/git/live").count(), 2);
    let posts: Vec<_> = reqs.iter().filter(|r| r.0 == "POST /api/project/p1/git/action").collect();
    assert_eq!(posts.len(), 2);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&posts[1].2).unwrap()["confirmed_live"], serde_json::json!(["s4"]));
    assert_ne!(posts[0].1.lines().find(|l| l.starts_with("idempotency-key:")), posts[1].1.lines().find(|l| l.starts_with("idempotency-key:")));
}

#[test]
fn selected_worktree_drives_status_diff_and_actions() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"worktree-selector"},{"t":4.8,"type":"tap","key":"worktree:/tmp/feature"},{"t":6.7,"type":"tap","key":"Changes-b.txt"},{"t":7.7,"type":"tap","key":"discard:b.txt"},{"t":9.0,"type":"tap","key":"ok"}]"#;
    let (_, reqs) = run("git-worktree", script, "11");
    let paths: Vec<_> = reqs.iter().map(|r| r.0.as_str()).collect();
    assert!(paths.iter().any(|p| p.starts_with("GET /api/project/p1/git?worktree=%2Ftmp%2Ffeature")), "{paths:?}");
    assert!(paths.iter().any(|p| p.starts_with("GET /api/project/p1/git/diff?path=b.txt&worktree=%2Ftmp%2Ffeature")), "{paths:?}");
    assert!(paths.iter().any(|p| p.starts_with("GET /api/project/p1/git/live?worktree=%2Ftmp%2Ffeature")), "{paths:?}");
    let b = post(&reqs, "discard");
    assert_eq!(b["worktree"], "/tmp/feature");
}

#[test]
fn force_delete_warns_before_asking_the_live_confirmation() {
    let script = r#"[{"t":2.0,"type":"key","name":"p","cmd":true,"shift":true},{"t":2.5,"type":"type","text":"Force delete branch"},{"t":3.4,"type":"key","name":"Enter"},{"t":4.6,"type":"type","text":"old"},{"t":5.2,"type":"key","name":"Enter"}]"#;
    let (els, reqs) = run("git-force-warning", script, "6");
    let t = texts(&els);
    assert!(t.iter().any(|x| x.contains("Force deleting old can permanently lose unmerged commits")), "{t:?}");
    assert!(!reqs.iter().any(|r| r.0.starts_with("GET /api/project/p1/git/live")), "no live check before the warning is accepted");
    assert!(!reqs.iter().any(|r| r.0 == "POST /api/project/p1/git/action"));
}

#[test]
fn force_delete_then_asks_the_live_confirmation_and_sends_force_confirmed() {
    let script = r#"[{"t":2.0,"type":"key","name":"p","cmd":true,"shift":true},{"t":2.5,"type":"type","text":"Force delete branch"},{"t":3.4,"type":"key","name":"Enter"},{"t":4.6,"type":"type","text":"old"},{"t":5.2,"type":"key","name":"Enter"},{"t":6.2,"type":"tap","key":"ok"},{"t":7.6,"type":"tap","key":"ok"}]"#;
    let (_, reqs) = run("git-force-delete", script, "9");
    assert_eq!(reqs.iter().filter(|r| r.0.starts_with("GET /api/project/p1/git/live")).count(), 1);
    let post = reqs.iter().find(|r| r.0 == "POST /api/project/p1/git/action").expect("force delete sent");
    let b: serde_json::Value = serde_json::from_str(&post.2).unwrap();
    assert_eq!((b["action"].as_str(), b["value"].as_str(), b["force_confirmed"].as_bool()), (Some("branch_delete_force"), Some("old"), Some(true)));
    assert_eq!(b["confirmed_live"], serde_json::json!(["s3"]));
}

#[test]
fn draft_survives_refresh_and_failed_commit() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"commit-message"},{"t":4.8,"type":"type","text":"keep me"},{"t":5.6,"type":"tap","key":"scm-refresh"},{"t":6.6,"type":"tap","key":"commit-button"},{"t":7.6,"type":"tap","key":"ok"}]"#;
    let (els, reqs) = run("git-fail-commit", script, "10");
    let t = texts(&els);
    assert!(t.contains(&"keep me"), "the draft survives the refresh and the failed commit: {t:?}");
    assert!(reqs.iter().any(|r| r.0 == "POST /api/project/p1/git/action"), "the commit was attempted");
    assert!(t.iter().any(|x| x.contains("hook rejected")) || t.iter().any(|x| x.contains("commit failed")), "the short error shows: {t:?}");
    assert!(els.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some("show-output")), "Show output is offered");
}

#[test]
fn amend_fills_the_last_message_and_warns_when_ahead_is_zero() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"commit-menu"},{"t":5.0,"type":"tap","key":"commit-menu-amend"}]"#;
    let (els, _) = run("git-amend-warning", script, "6.5");
    let t = texts(&els);
    assert!(t.iter().any(|x| x.contains("rewrites published history")), "the confirm warns: {t:?}");
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"commit-menu"},{"t":5.0,"type":"tap","key":"commit-menu-amend"},{"t":6.5,"type":"tap","key":"ok"}]"#;
    let (_, reqs) = run("git-amend-warning-ok", script, "8");
    let b = post(&reqs, "commit");
    assert_eq!(b["amend"], true);
    assert_eq!(b["value"], "last commit message");
}

#[test]
fn cmd_enter_commits_only_while_the_box_is_focused() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"key","name":"Enter","cmd":true}]"#;
    let (_, reqs) = run("git-cmd-enter-unfocused", script, "6");
    assert!(!reqs.iter().any(|r| r.0.starts_with("GET /api/project/p1/git/live")), "no commit without focus: {:?}", reqs.iter().map(|r| &r.0).collect::<Vec<_>>());
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"commit-message"},{"t":4.8,"type":"type","text":"x"},{"t":5.4,"type":"key","name":"Enter","cmd":true}]"#;
    let (_, reqs) = run("git-cmd-enter-focused", script, "7");
    assert!(reqs.iter().any(|r| r.0.starts_with("GET /api/project/p1/git/live")), "cmd+enter commits while focused: {:?}", reqs.iter().map(|r| &r.0).collect::<Vec<_>>());
}

#[test]
fn discard_confirmation_names_the_file_or_the_count_and_says_untracked_are_deleted() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.5,"type":"tap","key":"Changes-b.txt"},{"t":5.5,"type":"tap","key":"discard:b.txt"}]"#;
    let (els, _) = run("git-discard-wording", script, "7");
    let t = texts(&els).join("\n");
    assert!(t.contains("Discard changes to b.txt?") && t.contains("This cannot be undone"), "{t}");
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.5,"type":"tap","key":"Changes-new.txt"},{"t":5.5,"type":"tap","key":"discard:new.txt"}]"#;
    let (els, _) = run("git-discard-untracked", script, "7");
    let t = texts(&els).join("\n");
    assert!(t.contains("new.txt") && t.contains("will be deleted"), "{t}");
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.5,"type":"tap","key":"discard-all"}]"#;
    let (els, _) = run("git-discard-all", script, "6");
    let t = texts(&els).join("\n");
    assert!(t.contains("Discard changes to 2 files?") && t.contains("Untracked files will be deleted"), "{t}");
}

#[test]
fn stale_stash_refreshes_the_list() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"stash-menu"},{"t":5.5,"type":"tap","key":"stash-apply-0"},{"t":7.5,"type":"tap","key":"ok"}]"#;
    let (els, reqs) = run("git-stale-stash", script, "10");
    let stashes = reqs.iter().filter(|r| r.0.starts_with("GET /api/project/p1/git/stash")).count();
    assert!(stashes >= 2, "stash refreshed after stale_stash: {stashes}");
    let t = texts(&els).join("\n");
    assert!(t.contains("Stash entry is gone") || t.contains("refreshed"), "{t}");
}

#[test]
fn a_conflict_block_offers_accept_and_incoming_edits_then_saves_and_marks_resolved() {
    let open = r#"{"t":3.0,"type":"tap","key":"Files"},{"t":4.0,"type":"tap","key":"a.txt"}"#;
    let (els, _) = run("git-conflicts-row", &format!("[{open}]"), "6");
    for want in ["Accept current", "Accept incoming", "Accept both"] {
        assert!(texts(&els).contains(&want), "{want}: {:?}", texts(&els));
    }
    let script = format!(r#"[{open},{{"t":5.5,"type":"tap","key":"conflict-incoming:0"}},{{"t":6.5,"type":"tap","key":"save"}}]"#);
    let (els, reqs) = run("git-conflicts-accept", &script, "8");
    let puts: Vec<_> = reqs.iter().filter(|r| r.0.starts_with("PUT /api/project/p1/file?")).collect();
    assert_eq!(puts.len(), 1, "only the user's save writes");
    let put = puts[0];
    let body: serde_json::Value = serde_json::from_str(&put.2).unwrap();
    assert_eq!(body["content"], "top\ntheirs\n");
    assert!(texts(&els).contains(&"Mark resolved") && !texts(&els).contains(&"Accept incoming"), "{:?}", texts(&els));
}

#[test]
fn markers_left_is_reported_for_mark_resolved() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.5,"type":"tap","key":"resolve-working:a.txt"}]"#;
    let (els, reqs) = run("git-markers", script, "6.5");
    let b = post(&reqs, "resolve");
    assert_eq!((b["path"].as_str(), b["keep"].as_str()), (Some("a.txt"), Some("working")));
    let t = texts(&els).join("\n");
    assert!(t.contains("Conflict markers remain in a.txt"), "{t}");
}

#[test]
fn sync_and_stash_confirm_live_sessions() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"git-sync"},{"t":5.5,"type":"tap","key":"ok"}]"#;
    let (_, reqs) = run("git-sync", script, "7");
    assert!(reqs.iter().any(|r| r.0 == "GET /api/project/p1/git/live"));
    let b = post(&reqs, "sync");
    assert_eq!(b["confirmed_live"], serde_json::json!(["s3"]));

    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"stash-menu"},{"t":5.0,"type":"tap","key":"stash-untracked"},{"t":6.5,"type":"tap","key":"ok"}]"#;
    let (_, reqs) = run("git-stash-live", script, "8");
    assert!(reqs.iter().any(|r| r.0 == "GET /api/project/p1/git/live"));
    let b = post(&reqs, "stash_push");
    assert_eq!(b["include_untracked"], true);
    assert_eq!(b["confirmed_live"], serde_json::json!(["s3"]));
}

#[test]
fn sync_failure_shows_a_short_error_and_the_output_dialog() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"git-sync"},{"t":5.5,"type":"tap","key":"ok"},{"t":7.5,"type":"tap","key":"show-output"}]"#;
    let (els, _) = run("git-sync-fail", script, "9");
    let t = texts(&els).join("\n");
    assert!(t.contains("sync pull failed"), "short error: {t}");
    assert!(t.contains("git pull --ff-only") && t.contains("exit 1") && t.contains("12 ms"), "output dialog: {t}");
}

#[test]
fn detached_head_shows_the_short_sha_on_the_commit_button() {
    let (els, _) = run("git-detached", r#"[{"t":3.0,"type":"tap","key":"Git"}]"#, "5");
    let t = texts(&els).join("\n");
    assert!(t.contains("Commit to 0123456"), "{t}");
}

#[test]
fn checkout_remote_creates_a_tracking_branch_after_confirmation() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"branch-name"},{"t":5.0,"type":"tap","key":"remote:origin/main"},{"t":6.5,"type":"tap","key":"ok"}]"#;
    let (_, reqs) = run("git-checkout-remote", script, "8");
    let b = post(&reqs, "checkout_remote");
    assert_eq!(b["branch"], "origin/main");
    assert_eq!(b["confirmed_live"], serde_json::json!(["s3"]));
}

#[test]
fn git_output_command_opens_the_log() {
    let script = r#"[{"t":3.0,"type":"key","name":"p","cmd":true,"shift":true},{"t":3.5,"type":"type","text":"Git output"},{"t":4.3,"type":"key","name":"Enter"}]"#;
    let (els, reqs) = run("git-output-command", script, "6");
    assert!(reqs.iter().any(|r| r.0.starts_with("GET /api/project/p1/git/output")));
    let t = texts(&els).join("\n");
    assert!(t.contains("git pull --ff-only") && t.contains("exit 1"), "{t}");
}

#[test]
fn commit_all_stages_everything_first_and_says_so() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"commit-message"},{"t":4.7,"type":"type","text":"all of it"},{"t":5.5,"type":"tap","key":"commit-menu"},{"t":6.5,"type":"tap","key":"commit-menu-all"}]"#;
    let (els, _) = run("git-commit-all-confirm", script, "8");
    let t = texts(&els).join("\n");
    assert!(t.contains("Nothing is staged. Stage all changes and then commit."), "{t}");
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"commit-message"},{"t":4.7,"type":"type","text":"all of it"},{"t":5.5,"type":"tap","key":"commit-menu"},{"t":6.5,"type":"tap","key":"commit-menu-all"},{"t":8.0,"type":"tap","key":"ok"}]"#;
    let (_, reqs) = run("git-commit-all", script, "10");
    let actions: Vec<String> = reqs.iter().filter(|r| r.0 == "POST /api/project/p1/git/action")
        .filter_map(|r| serde_json::from_str::<serde_json::Value>(&r.2).ok()).filter_map(|b| b["action"].as_str().map(str::to_owned)).collect();
    assert_eq!(actions, ["stage_all", "commit"], "{actions:?}");
    let b = post(&reqs, "commit");
    assert_eq!(b["value"], "all of it");
}

#[test]
fn commit_all_is_not_offered_while_something_is_staged() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"commit-message"},{"t":4.7,"type":"type","text":"x"},{"t":5.5,"type":"tap","key":"commit-menu"},{"t":6.5,"type":"tap","key":"commit-menu-all"}]"#;
    let (_, reqs) = run("git-staged-commit-all", script, "8");
    assert!(!reqs.iter().any(|r| r.0.starts_with("GET /api/project/p1/git/live")), "nothing is committed when something is already staged");
}

#[test]
fn refresh_keeps_an_open_menu_and_selection() {
    let script = r#"[{"t":3.0,"type":"tap","key":"Git"},{"t":4.0,"type":"tap","key":"commit-menu"},{"t":5.0,"type":"tap","key":"scm-refresh"},{"t":6.0,"type":"tap","key":"Changes-b.txt"}]"#;
    let (els, reqs) = run("git-refresh-menu", script, "8");
    assert!(els.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some("commit-menu-list")), "the open menu survives the refresh");
    assert!(reqs.iter().filter(|r| r.0 == "GET /api/project/p1/git").count() >= 2, "the refresh ran");
    assert!(els.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some("discard:b.txt")), "the selection survives and reveals its actions");
}

#[test]
fn scm_screenshots() {
    let cases: [(&str, &str, &str); 5] = [
        ("scm-normal", r#"[{"t":2.0,"type":"tap","key":"Git"}]"#, "4"),
        ("scm-conflicts", r#"[{"t":2.0,"type":"tap","key":"Git"}]"#, "4"),
        ("scm-branch", r#"[{"t":2.0,"type":"tap","key":"Git"},{"t":3.0,"type":"tap","key":"branch-name"}]"#, "4.5"),
        ("scm-stash", r#"[{"t":2.0,"type":"tap","key":"Git"},{"t":3.0,"type":"tap","key":"stash-menu"}]"#, "4.5"),
        ("scm-sync-error", r#"[{"t":2.0,"type":"tap","key":"Git"},{"t":3.0,"type":"tap","key":"git-sync"},{"t":4.2,"type":"tap","key":"ok"},{"t":6.0,"type":"tap","key":"show-output"}]"#, "7.5"),
    ];
    for (base, script, at) in cases {
        for theme in ["dark", "light"] {
            let mode = if base == "scm-conflicts" { "git-conflicts" } else if base == "scm-sync-error" { "git-sync-fail" } else { base };
            let _ = run_theme(&format!("{mode}-{theme}"), script, at, Some(theme));
        }
    }
}
