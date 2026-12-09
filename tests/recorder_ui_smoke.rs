//! Headless fake-Core runs for the recorder modal's NSH states and actions: exact Core requests,
//! the 8-bar level meter, timestamped transcript rows, the Recent page focus model, the delete
//! confirmation and the quit confirmation.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Smoke session","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}"#;
const REC_ID: &str = "cccccccccccccccccccccccccccccccc";
const ROW1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const ROW2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

type Deleted = Arc<Mutex<HashSet<String>>>;
type Body = fn(&str, &Deleted) -> Option<String>;
type Log = Arc<Mutex<Vec<String>>>;

fn base(path: &str) -> Option<String> {
    Some(match path.split('?').next().unwrap_or(path) {
        "/api/info" => r#"{"pid":4242,"home":"/tmp/nexus-rune-smoke/home","version":"0.10.0","api_version":{"major":1,"minor":7}}"#.into(),
        "/api/snapshot" => format!(
            r#"{{"watermark":{{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}}],
                "sessions":[{SESSION}],"running":[],"approvals":[],"questions":[]}}"#
        ),
        "/api/model" => r#"{"models":[{"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1050000,"efforts":["low","medium","high"]}]}"#.into(),
        "/api/config" => r#"{"values":{},"revision":"rev1"}"#.into(),
        "/api/manager" => r#"{"enabled":false}"#.into(),
        "/api/project/p1/prompts" => r#"{"prompts":[]}"#.into(),
        "/api/project/p1/worktrees" => r#"{"worktrees":[{"path":"/tmp/nexus-rune-smoke","branch":"main","main":true}]}"#.into(),
        "/api/session/s1/open" => format!(
            r#"{{"session":{SESSION},"messages":[
                {{"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{{"type":"text","text":"smoke prompt"}}]}},
                {{"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[{{"type":"text","text":"smoke reply"}}]}}
            ],"messages_more":false,"turns":[],"starting":null}}"#
        ),
        "/api/session/s1/context" => r#"{"used":0,"window":0}"#.into(),
        "/api/session/s1/input" => r#"{"inputs":[],"held":false}"#.into(),
        "/api/session/s1/seen" => String::new(),
        _ => return None,
    })
}

fn recording(path: &str) -> Option<String> {
    let path = path.split('?').next().unwrap_or(path);
    if path == "/api/recordings" { return Some(format!(r#"{{"recording":{{"id":"{REC_ID}","capture_state":"capturing","active":true}},"lease_token":"lease1","generation":1}}"#)); }
    if path.starts_with(&format!("/api/recordings/{REC_ID}/chunks/")) { return Some(format!(r#"{{"recording":{{"id":"{REC_ID}"}},"chunk":{{"sequence":0}}}}"#)); }
    if path == format!("/api/recordings/{REC_ID}/heartbeat") { return Some(format!(r#"{{"recording":{{"id":"{REC_ID}","capture_state":"capturing","active":true}}}}"#)); }
    if path.ends_with("/stop") { return Some(format!(r#"{{"recording":{{"id":"{REC_ID}","capture_state":"stopped","active":false,"sealed":true,"final_sample_count":32000,"durable_offset":32000,"transcription_state":"failed","transcription_progress":{{"failed":1}}}}}}"#)); }
    if path.ends_with("/transcript/retry") { return Some(r#"{"retry":{"scope":"failed"}}"#.into()); }
    if path.ends_with("/transcript.json") { return Some(r#"{"segments":[{"segment_id":1,"status":"final","text":"hello"},{"segment_id":2,"status":"skipped","text":"skip"}],"complete":true}"#.into()); }
    if path.ends_with("/transcript") { return Some(r#"{"segments":[{"segment_id":1,"revision":2,"start":0,"end":16000,"status":"final","text":"hello from core"}],"provisional":null}"#.into()); }
    if path == format!("/api/recordings/{REC_ID}") {
        return Some(r#"{"id":"cccccccccccccccccccccccccccccccc","capture_state":"stopped","active":false,"sealed":false,"durable_offset":32000,"chunks":2,"final_sample_count":32000,"holes":0,"transcription_state":"complete","missing_samples":0}"#.into());
    }
    None
}

fn body_stopped(path: &str, _d: &Deleted) -> Option<String> {
    let bare = path.split('?').next().unwrap_or(path);
    if bare.ends_with("/stop") {
        return Some(format!(r#"{{"recording":{{"id":"{REC_ID}","capture_state":"stopped","active":false,"sealed":true,"final_sample_count":32000,"durable_offset":32000,"transcription_state":"complete","transcription_progress":{{"failed":0}}}}}}"#));
    }
    body_empty(path, _d)
}

fn body_empty(path: &str, _d: &Deleted) -> Option<String> {
    if path.starts_with("/api/recordings") {
        if path.contains('?') && path.split('?').next() == Some("/api/recordings") { return Some(r#"{"recordings":[]}"#.into()); }
        return recording(path).or_else(|| base(path));
    }
    base(path)
}

fn body_recent(path: &str, _d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/recordings") && !path.contains("/api/recordings/") {
        if !path.contains('?') { return recording(path); }
        return Some(format!(r#"{{"recordings":[
            {{"id":"{ROW1}","capture_state":"stopped","active":false,"created_at":"2026-11-26T14:02:11Z","durable_offset":12064000,"final_sample_count":12064000,"transcription_state":"complete","holes":0}},
            {{"id":"{ROW2}","capture_state":"interrupted","active":false,"created_at":"2026-11-26T09:40:00Z","durable_offset":12064000,"final_sample_count":12064000,"transcription_state":"interrupted","holes":2}}
        ]}}"#));
    }
    if path.starts_with("/api/recordings/") {
        if path.split('?').next() == Some("/api/recordings") { return recording(path); }
        if path == format!("/api/recordings/{ROW1}") || path == format!("/api/recordings/{ROW2}") {
            let id = if path.contains(ROW1) { ROW1 } else { ROW2 };
            let state = if id == ROW2 { "interrupted" } else { "stopped" };
            return Some(format!(r#"{{"id":"{id}","capture_state":"{state}","active":false,"sealed":true,"durable_offset":12064000,"final_sample_count":12064000,"holes":0,"transcription_state":"complete","missing_samples":0}}"#));
        }
        if path.ends_with("/transcript") { return Some(r#"{"segments":[],"provisional":null}"#.into()); }
        if path.ends_with("/transcript.json") { return Some(r#"{"segments":[],"complete":true}"#.into()); }
    }
    base(path)
}

fn answer(mut stream: TcpStream, serve: Body, log: Log, deleted: Deleted) {
    let mut buf = [0u8; 8192];
    let mut data = Vec::new();
    loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..at]).to_ascii_lowercase();
            let length = head.lines().find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
            if data.len() >= at + 4 + length { break; }
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
    }
    let request = String::from_utf8_lossy(&data).to_owned();
    let path = request.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
    let method = request.split_whitespace().next().unwrap_or("GET");
    log.lock().unwrap().push(format!("{method} {path}"));
    if path.starts_with("/api/recordings") {
        for line in request.lines().skip(1) {
            let lower = line.to_ascii_lowercase();
            if lower.starts_with("idempotency-key:") || lower.starts_with("x-recorder-lease:")
                || lower.starts_with("x-recorder-recovery:") || lower.starts_with("content-type:") {
                log.lock().unwrap().push(format!("HDR {}", line.trim()));
            }
        }
        if method == "DELETE" { log.lock().unwrap().push(format!("DELETE_BODY {path}")); }
    }
    if let Some(at) = request.find("\r\n\r\n") {
        let body = &request[at + 4..];
        if method == "POST" && path.ends_with("/transcript/retry") { log.lock().unwrap().push(format!("RETRY_BODY {body}")); }
    }
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-smoke\"}\n\n");
        let _ = stream.flush();
        // Live transcript and transcription state, after the create has landed.
        thread::sleep(std::time::Duration::from_millis(2200));
        let segment = format!(
            "event: recorder.segment\ndata: {{\"type\":\"recorder.segment\",\"data\":{{\"id\":\"{REC_ID}\",\"segment_id\":1,\"revision\":1,\"start\":0,\"end\":16000,\"status\":\"final\",\"text\":\"hello from core\"}}}}\n\n");
        let _ = stream.write_all(segment.as_bytes());
        let _ = stream.flush();
        return;
    }
    match serve(path, &deleted) {
        Some(json) => {
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", json.len(), json);
        }
        None if method == "DELETE" && path.starts_with("/api/recordings/") => {
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n");
        }
        None => { let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"); }
    }
}

fn fake_core(serve: Body) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let deleted: Deleted = Arc::default();
    let seen = log.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let seen = seen.clone();
            let gone = deleted.clone();
            thread::spawn(move || answer(conn, serve, seen, gone));
        }
    });
    (url, log)
}

struct Run {
    elements: Vec<serde_json::Value>,
    log: Vec<String>,
}

impl Run {
    fn keyed(&self, key: &str) -> bool {
        self.elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
    }
    fn texts(&self) -> Vec<&str> {
        self.elements.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str())).collect()
    }
    fn has_text(&self, text: &str) -> bool { self.texts().iter().any(|t| t.contains(text)) }
    fn request(&self, method: &str, path: &str) -> bool { self.log.iter().any(|l| l == &format!("{method} {path}")) }
    fn focused(&self) -> Vec<&str> {
        self.elements.iter().filter(|e| e.get("focused").and_then(|f| f.as_bool()) == Some(true))
            .filter_map(|e| e.get("key").and_then(|k| k.as_str())).collect()
    }
}

fn run_client(name: &str, script: Option<&str>, at: &str) -> Run {
    let serve: Body = if name.contains("stopped") { body_stopped } else if name.contains("recent") || name.contains("delete") || name.contains("open-row") { body_recent } else { body_empty };
    let (url, log) = fake_core(serve);
    let dir = std::env::temp_dir().join(format!("nexus-rune-rec-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let tree = dir.join("tree.json");
    let snap = dir.join("shot.png");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
    cmd.args(["--realtime", "--at", at, "--size", "1200x800", "--tree"]).arg(&tree);
    if std::env::var("NEXUS_RUNE_SNAP_DIR").is_ok() { cmd.arg("--snap").arg(&snap); }
    if let Some(s) = script {
        let file = dir.join("script.json");
        std::fs::write(&file, s).unwrap();
        cmd.arg("--script").arg(file);
    }
    cmd.env("NEXUS_URL", &url).env("NEXUS10_HOME", dir.join("home")).env("NEXUS_RUNE_RECORDER_TEST", "1")
        .env("NEXUS_RUNE_SESSION", "s1");
    let output = cmd.output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(&snap, std::path::Path::new(&keep).join(format!("{name}.png")));
    }
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).expect("tree is JSON");
    let elements = value["elements"].as_array().expect("elements").clone();
    let log = log.lock().unwrap().clone();
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements, log }
}

const OPEN: &str = r#"{"t":1.2,"type":"tap","key":"record"}"#;

#[test]
fn idle_shows_labelled_rows_and_only_reads_core() {
    let script = format!(r#"[{OPEN}]"#);
    let r = run_client("recorder-ui-idle", Some(&script), "2.2");
    assert!(r.request("GET", "/api/recordings?limit=50"), "{:?}", r.log);
    assert!(!r.log.iter().any(|l| l.starts_with("POST /api/recordings")), "opening must not create: {:?}", r.log);
    for key in ["recorder-status-capture", "recorder-status-audio", "recorder-status-transcript", "recorder-capture", "recorder-audio", "recorder-transcript"] {
        assert!(r.keyed(key), "missing {key}: {:?}", r.texts());
    }
    assert!(r.has_text("Not recording") && r.has_text("Audio saved") && r.has_text("The transcript appears here as you speak."), "{:?}", r.texts());
    assert!(r.keyed("recorder-start") && r.keyed("recorder-recent"), "{:?}", r.elements);
    assert!(r.has_text("Start recording") && r.has_text("Recent recordings"));
}

#[test]
fn tab_moves_focus_from_start_to_recent_and_enter_opens_the_page() {
    let script = format!(r#"[{OPEN},{{"t":2.0,"type":"key","name":"Tab"}}]"#);
    let r = run_client("recorder-ui-focus", Some(&script), "2.8");
    assert_eq!(r.focused(), ["recorder-recent"], "Tab must move focus from Start to Recent: {:?}", r.focused());

    let script = format!(r#"[{OPEN},{{"t":2.0,"type":"key","name":"Tab"}},{{"t":2.6,"type":"key","name":"Enter"}}]"#);
    let r = run_client("recorder-ui-focus-enter", Some(&script), "3.4");
    assert!(r.keyed("recorder-recent-empty"), "Tab+Enter did not open the Recent page; focus {:?}; {:?}", r.focused(), r.texts());
    assert!(r.has_text("enter open · delete… · esc back"), "{:?}", r.texts());
    assert!(r.request("GET", "/api/recordings?limit=50"), "{:?}", r.log);
}

#[test]
fn tab_cycles_the_stopped_actions_and_shift_tab_reverses() {
    // Stop with a complete transcription so the stopped state is exactly Copy · Recent · Start.
    let stopped = format!(r#"[{OPEN},{{"t":1.8,"type":"tap","key":"recorder-start"}},{{"t":2.6,"type":"tap","key":"recorder-stop"}}]"#);
    let run = |tabs: usize, shift: bool| {
        let keys: String = (0..tabs).map(|_| if shift {
            r#",{"t":3.2,"type":"key","name":"Tab","shift":true}"#
        } else {
            r#",{"t":3.2,"type":"key","name":"Tab"}"#
        }).collect();
        let script = format!("{}{keys}]", stopped.trim_end_matches(']'));
        run_client("recorder-ui-stopped", Some(&script), "4.0").focused().join(",")
    };
    assert_eq!(run(0, false), "recorder-copy", "the stopped state starts on Copy transcript");
    assert_eq!(run(1, false), "recorder-recent", "Tab must move Copy → Recent");
    assert_eq!(run(2, false), "recorder-start", "Tab must move Recent → Start");
    assert_eq!(run(3, false), "recorder-copy", "Tab must wrap Start → Copy");
    assert_eq!(run(1, true), "recorder-start", "Shift+Tab must move Copy → Start");
}

#[test]
fn recording_draws_the_eight_bar_meter_and_timestamped_transcript() {
    let script = format!(r#"[{OPEN},{{"t":1.8,"type":"tap","key":"recorder-start"}}]"#);
    let r = run_client("recorder-ui-recording", Some(&script), "4.8");
    assert!(r.request("POST", "/api/recordings"), "{:?}", r.log);
    assert!(r.log.iter().any(|l| l.starts_with("HDR Idempotency-Key:")), "idempotency key missing: {:?}", r.log);
    assert!(r.log.iter().any(|l| l.starts_with("HDR X-Recorder-Recovery:")), "recovery capability missing: {:?}", r.log);
    for i in 0..8 { assert!(r.keyed(&format!("recorder-level-bar-{i}")), "bar {i}: {:?}", r.texts()); }
    assert!(r.has_text("hello from core"), "transcript row missing: {:?}", r.texts());
    assert!(r.has_text("00:00–00:01"), "timestamp missing: {:?}", r.texts());
}

#[test]
fn recent_page_selects_and_opens_rows_with_core_reads() {
    let page = format!(r#"[{OPEN},{{"t":1.8,"type":"tap","key":"recorder-recent"}}]"#);
    let r = run_client("recorder-ui-recent", Some(&page), "2.8");
    assert!(r.request("GET", "/api/recordings?limit=50"), "{:?}", r.log);
    assert!(r.keyed("recent.0") && r.keyed("recent.1"), "rows: {:?}", r.elements);
    assert!(r.has_text("26 Nov 14:02 · 12:34 · Complete"), "{:?}", r.texts());
    assert!(r.has_text("26 Nov 09:40 · 12:34 · Interrupted · 2 gaps"), "{:?}", r.texts());
    assert!(r.has_text("Recent recordings") && r.has_text("enter open · delete… · esc back"), "{:?}", r.texts());

    let open = format!(r#"[{OPEN},{{"t":1.8,"type":"tap","key":"recorder-recent"}},{{"t":2.6,"type":"key","name":"Down"}},{{"t":3.2,"type":"key","name":"Enter"}}]"#);
    let r = run_client("recorder-ui-open-row", Some(&open), "4.0");
    assert!(r.request("GET", &format!("/api/recordings/{ROW2}")), "second row did not open: {:?}", r.log);
    assert!(r.request("GET", &format!("/api/recordings/{ROW2}/transcript?after=-1&limit=200")), "{:?}", r.log);
    assert!(r.has_text("Interrupted at 12:34"), "opened row is not on the recorder page: {:?}", r.texts());
}

#[test]
fn delete_from_recent_confirms_and_deletes_exactly_one_recording() {
    let script = format!(r#"[{OPEN},{{"t":1.8,"type":"tap","key":"recorder-recent"}},{{"t":2.6,"type":"key","name":"Delete"}},{{"t":3.2,"type":"tap","key":"recorder-delete-confirm"}},{{"t":4.0,"type":"key","name":"Escape"}}]"#);
    let r = run_client("recorder-ui-delete", Some(&script), "4.6");
    assert!(r.request("DELETE", &format!("/api/recordings/{ROW1}")), "{:?}", r.log);
    assert!(!r.log.iter().any(|l| l.starts_with("DELETE /api/recordings/") && !l.contains(ROW1)), "deleted more than the selected row: {:?}", r.log);
}

#[test]
fn copy_and_retry_use_the_exact_core_endpoints() {
    let script = format!(r#"[{OPEN},{{"t":1.8,"type":"tap","key":"recorder-start"}},{{"t":2.6,"type":"tap","key":"recorder-stop"}},{{"t":3.4,"type":"tap","key":"recorder-copy"}}]"#);
    let r = run_client("recorder-ui-copy", Some(&script), "4.4");
    assert!(r.request("GET", &format!("/api/recordings/{REC_ID}/transcript.json")), "{:?}", r.log);
    assert!(r.request("GET", &format!("/api/recordings/{REC_ID}/transcript?after=-1&limit=200")), "{:?}", r.log);
    assert!(r.has_text("Transcript copied"), "{:?}", r.texts());
    assert!(r.log.iter().any(|l| l.starts_with("RETRY_BODY") && l.contains(r#""scope":"failed""#)) == false, "retry must not run on Copy");
}

#[test]
fn retry_posts_the_failed_scope() {
    let script = format!(r#"[{OPEN},{{"t":1.8,"type":"tap","key":"recorder-start"}},{{"t":2.6,"type":"tap","key":"recorder-stop"}},{{"t":4.8,"type":"tap","key":"recorder-retry"}}]"#);
    let r = run_client("recorder-ui-retry", Some(&script), "5.4");
    assert!(r.request("POST", &format!("/api/recordings/{REC_ID}/transcript/retry")), "{:?}\n{:?}", r.log, r.texts());
    assert!(r.log.iter().any(|l| l.starts_with("RETRY_BODY") && l.contains(r#""scope":"failed""#)), "{:?}", r.log);
}

#[test]
fn quit_while_recording_confirms_and_keep_recording_cancels() {
    let prompt = format!(r#"[{OPEN},{{"t":1.8,"type":"tap","key":"recorder-start"}},{{"t":2.6,"type":"key","name":"p","cmd":true}},{{"t":3.2,"type":"tap","key":"app.quit"}}]"#);
    let r = run_client("recorder-ui-quit-prompt", Some(&prompt), "4.2");
    assert!(r.keyed("recorder-quit-dialog"), "quit confirmation missing: {:?}", r.texts());
    assert!(r.has_text("Stop recording and quit?") && r.has_text("Quitting closes this client's microphone"), "{:?}", r.texts());
    assert!(r.keyed("recorder-quit-keep") && r.keyed("recorder-quit-exit"), "{:?}", r.elements);

    let cancel = format!(r#"[{OPEN},{{"t":1.8,"type":"tap","key":"recorder-start"}},{{"t":2.6,"type":"key","name":"p","cmd":true}},{{"t":3.2,"type":"tap","key":"app.quit"}},{{"t":3.9,"type":"key","name":"Escape"}}]"#);
    let r = run_client("recorder-ui-quit", Some(&cancel), "4.6");
    assert!(r.keyed("recorder-stop"), "Keep recording/Escape left the recorder: {:?}", r.texts());
    assert!(!r.log.iter().any(|l| l == &format!("POST /api/recordings/{REC_ID}/stop")), "cancelling quit stopped the capture: {:?}", r.log);
}
