//! Editor quality headless checks against a fake Core: find options and match count, multi-cursor
//! and status-bar pickers, and the oversized-file info card reason.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

const PROJECT: &str = "/tmp/nexus-rune-editor-quality";
const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Editor","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false,"directory":"/tmp/nexus-rune-editor-quality"}"#;
const SOURCE: &str = "fn foo() {\n    // note\n}\nfn food() {}\n";
const FILES: &str = r#"{"path":"","entries":[
    {"name":"demo.rs","kind":"file"},
    {"name":"trim.rs","kind":"file"},
    {"name":"Makefile","kind":"file"},
    {"name":"big.txt","kind":"file"}
]}"#;
const TRIM: &str = "let x = 1;   \nlet y = 2;\t   ";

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
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"eq\"}\n\n");
        for _ in 0..50 { thread::sleep(std::time::Duration::from_millis(100)); if stream.write_all(b": keepalive\n\n").is_err() { break; } }
        return;
    }
    let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
    let bare = path.split('?').next().unwrap_or(path);
    let (status, body): (u16, String) = if method == "PUT" && bare == "/api/project/p1/file" {
        (200, r#"{"revision":"rev2"}"#.into())
    } else { match bare {
        "/api/info" => (200, r#"{"pid":4242,"home":"/tmp/nexus-rune-editor-quality/home"}"#.into()),
        "/api/snapshot" => (200, format!(r#"{{"watermark":{{"generation":"log_eq","head":1,"head_cursor":"log_eq:1","floor":0}},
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
        "/api/project/p1/file" if query.contains("demo.rs") => (200, serde_json::json!({"content": SOURCE, "revision": "rev1"}).to_string()),
        "/api/project/p1/file" if query.contains("trim.rs") => (200, serde_json::json!({"content": TRIM, "revision": "rev1"}).to_string()),
        "/api/project/p1/file" if query.contains("Makefile") => (200, serde_json::json!({"content": "all:\n\techo hi\n", "revision": "rev1"}).to_string()),
        "/api/project/p1/file" if query.contains("big.txt") => (415, r#"{"error":"file exceeds 1048576 bytes","code":"not_text","mime":"text/plain","size":2097152,"reason":"too_large"}"#.into()),
        _ => (404, String::new()),
    } };
    let reason = match status { 200 => "OK", 415 => "Unsupported Media Type", _ => "Not Found" };
    let _ = write!(stream, "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
}

fn run(name: &str, script: &str, at: &str) -> (Vec<serde_json::Value>, Vec<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    thread::spawn(move || { for conn in listener.incoming().flatten() { let log = seen.clone(); thread::spawn(move || answer(conn, log)); } });
    let dir = std::env::temp_dir().join(format!("nexus-rune-editor-quality-{name}-{}", std::process::id()));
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

#[test]
fn find_bar_has_regex_and_whole_word_options_match_count_and_quiet_invalid_regex() {
    let script = r#"[
        {"t":1.1,"type":"tap","key":"Files"},{"t":1.8,"type":"tap","key":"demo.rs"},
        {"t":2.4,"type":"key","name":"f","cmd":true},{"t":2.8,"type":"type","text":"foo"}
    ]"#;
    let (els, _) = run("find", script, "3.6");
    assert!(has(&els, "file-find-case") && has(&els, "file-find-regex") && has(&els, "file-find-word"), "{:?}", texts(&els));
    assert!(texts(&els).iter().any(|t| t == "1 of 2"), "match count shown: {:?}", texts(&els));

    let script = r#"[
        {"t":1.1,"type":"tap","key":"Files"},{"t":1.8,"type":"tap","key":"demo.rs"},
        {"t":2.4,"type":"key","name":"f","cmd":true},{"t":2.8,"type":"type","text":"foo"},
        {"t":3.2,"type":"tap","key":"file-find-word"}
    ]"#;
    let (els, _) = run("word", script, "3.8");
    assert!(texts(&els).iter().any(|t| t == "1 of 1"), "whole word leaves one match: {:?}", texts(&els));

    let script = r#"[
        {"t":1.1,"type":"tap","key":"Files"},{"t":1.8,"type":"tap","key":"demo.rs"},
        {"t":2.4,"type":"key","name":"f","cmd":true},{"t":2.8,"type":"type","text":"("},
        {"t":3.2,"type":"tap","key":"file-find-regex"}
    ]"#;
    let (els, _) = run("invalid", script, "4.0");
    assert!(texts(&els).iter().any(|t| t == "Invalid regex"), "invalid regex is quiet status text: {:?}", texts(&els));

    let script = r#"[
        {"t":1.1,"type":"tap","key":"Files"},{"t":1.8,"type":"tap","key":"demo.rs"},
        {"t":2.4,"type":"key","name":"f","cmd":true},{"t":2.8,"type":"type","text":"f(o+)"},
        {"t":3.1,"type":"tap","key":"file-find-regex"},{"t":3.5,"type":"tap","key":"file-replace-input"},
        {"t":3.8,"type":"type","text":"$1X"},{"t":4.2,"type":"tap","key":"file-replace-all"}
    ]"#;
    let (els, _) = run("replace", script, "5.0");
    let t = texts(&els);
    assert!(t.iter().any(|x| x.contains("fn ooX()") && x.contains("fn ooXd()")), "regex capture replace all: {t:?}");
}

#[test]
fn line_move_duplicate_and_toggle_comment_work_from_editor_keys() {
    let run_keys = |name: &str, moves: &str| {
        let script = format!(r#"[
            {{"t":1.1,"type":"tap","key":"Files"}},{{"t":1.8,"type":"tap","key":"demo.rs"}},
            {{"t":2.4,"type":"key","name":"g","ctrl":true}},{{"t":2.7,"type":"type","text":"1:1"}},
            {{"t":3.0,"type":"key","name":"Enter"}},
            {moves}
        ]"#);
        run(name, &script, "4.2").0
    };
    let down = run_keys("move", r#"{"t":3.4,"type":"key","name":"Down","alt":true}"#);
    let t = texts(&down);
    assert!(t.iter().any(|x| x.starts_with("    // note\nfn foo() {")), "alt+down moves the line: {t:?}");

    let dup = run_keys("dup", r#"{"t":3.4,"type":"key","name":"Down","alt":true,"shift":true}"#);
    let t = texts(&dup);
    assert!(t.iter().any(|x| x.starts_with("fn foo() {\nfn foo() {")), "alt+shift+down duplicates the line: {t:?}");

    let com = run_keys("comment", r#"{"t":3.4,"type":"key","name":"/","cmd":true}"#);
    let t = texts(&com);
    assert!(t.iter().any(|x| x.starts_with("// fn foo() {")), "cmd+/ comments the line: {t:?}");
}

#[test]
fn multi_cursor_and_status_pickers_update_the_footer() {
    let script = r#"[
        {"t":1.1,"type":"tap","key":"Files"},{"t":1.8,"type":"tap","key":"demo.rs"},
        {"t":2.4,"type":"key","name":"g","ctrl":true},{"t":2.8,"type":"type","text":"1:5"},
        {"t":3.2,"type":"key","name":"Enter"},
        {"t":3.5,"type":"key","name":"d","cmd":true},{"t":3.8,"type":"key","name":"d","cmd":true}
    ]"#;
    let (els, _) = run("multi", script, "4.6");
    let t = texts(&els);
    assert!(has(&els, "source-caret-count"), "two carets shown: {t:?}");
    assert!(t.iter().any(|x| x == "2 carets"), "{t:?}");
    assert!(t.iter().any(|x| x == "6 selected"), "two three-char selections: {t:?}");

    let script = r#"[
        {"t":1.1,"type":"tap","key":"Files"},{"t":1.8,"type":"tap","key":"demo.rs"},
        {"t":2.4,"type":"tap","key":"source-language"},{"t":2.8,"type":"tap","key":"lang-choice-toml"},
        {"t":3.2,"type":"tap","key":"source-indent"},{"t":3.6,"type":"tap","key":"indent-choice-spaces2"}
    ]"#;
    let (els, _) = run("pickers", script, "4.4");
    let t = texts(&els);
    assert!(t.iter().any(|x| x == "TOML"), "language override shown: {t:?}");
    assert!(t.iter().any(|x| x == "Spaces: 2"), "indent override shown: {t:?}");
    assert!(t.iter().any(|x| x == "UTF-8") && t.iter().any(|x| x == "LF"), "encoding/eol shown: {t:?}");
}

#[test]
fn oversized_file_card_says_why_and_keeps_open_in_default_app() {
    let script = r#"[{"t":1.1,"type":"tap","key":"Files"},{"t":1.8,"type":"tap","key":"big.txt"}]"#;
    let (els, _) = run("large", script, "3.2");
    let t = texts(&els);
    assert!(has(&els, "file-info") && has(&els, "open-default-app"), "{t:?}");
    assert!(t.iter().any(|s| s.contains("2.0 MiB")), "size shown: {t:?}");
    assert!(t.iter().any(|s| s.contains("Files over 1 MiB open in your system editor")), "{t:?}");
}

#[test]
fn save_settings_trim_trailing_whitespace_and_add_final_newline() {
    let script = r#"[
        {"t":1.1,"type":"tap","key":"Files"},{"t":1.8,"type":"tap","key":"trim.rs"},
        {"t":2.2,"type":"key","name":"g","ctrl":true},{"t":2.5,"type":"type","text":"2:1"},
        {"t":2.8,"type":"key","name":"Enter"},{"t":3.0,"type":"type","text":"x"},
        {"t":3.3,"type":"tap","key":"editor-settings"},
        {"t":3.6,"type":"tap","key":"editor-trim-on-save"},
        {"t":3.9,"type":"tap","key":"editor-final-newline-on-save"},
        {"t":4.2,"type":"key","name":"s","cmd":true}
    ]"#;
    let (els, log) = run("save-format", script, "5.2");
    let put = log.iter().find(|l| l.starts_with("PUT /api/project/p1/file") && l.contains("trim.rs"))
        .unwrap_or_else(|| panic!("save PUT sent: {log:?}"));
    let body: serde_json::Value = serde_json::from_str(put.splitn(3, ' ').nth(2).unwrap()).unwrap();
    assert_eq!(body["content"], "let x = 1;\nxlet y = 2;\n");
    assert!(texts(&els).iter().any(|t| t == "Saved"), "save confirmation: {:?}", texts(&els));
}
