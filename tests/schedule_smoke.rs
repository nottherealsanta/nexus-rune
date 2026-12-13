//! Headless `/schedule` modal runs against a fake Core (the same harness as `btw_smoke.rs`): the built
//! binary opens the modal from the composer's slash command and writes its rendered tree back.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Smoke session","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}"#;

const SS1: &str = r#"{"id":"ss_1","project":"p1","directory":null,"agent":"plan","model":null,"effort":null,"worktree":false,"text":"Run the nightly report\nthen summarise","deliver_at":"2030-01-15T09:00:00Z","created_at":"2030-01-01T00:00:00Z","state":"pending","session_id":null,"sent_at":null,"late":false,"error":null}"#;
const SS2: &str = r#"{"id":"ss_2","project":"p1","directory":null,"agent":null,"model":"copilot/gpt-6-luna","effort":null,"worktree":false,"text":"Check the deploy","deliver_at":"2030-01-15T10:30:00Z","created_at":"2030-01-01T00:00:00Z","state":"pending","session_id":null,"sent_at":null,"late":false,"error":null}"#;

#[derive(Clone, Copy)]
struct Core {
    empty: bool,
    /// Core remembers no model (`/api/model/last` answers null).
    no_model: bool,
    /// Push `scheduled_send.updated` (ss_1 cancelled, ss_3 pending) on the event stream after this long.
    event_after_ms: Option<u64>,
}

fn serve(core: Core, method: &str, path: &str) -> Option<String> {
    let path = path.split('?').next().unwrap_or(path);
    Some(match path {
        "/api/info" => r#"{"pid":4242,"home":"/tmp/nexus-rune-smoke/home","version":"0.10.0","api_version":{"major":1,"minor":7}}"#.into(),
        "/api/snapshot" => format!(
            r#"{{"watermark":{{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}}],
                "sessions":[{SESSION}],"running":[],"approvals":[],"questions":[]}}"#
        ),
        "/api/model" => r#"{"models":[{"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1050000,"efforts":["low","medium","high"]}]}"#.into(),
        "/api/model/last" if core.no_model => r#"{"model":null,"source":"none"}"#.into(),
        "/api/model/last" => r#"{"model":"copilot/gpt-6-luna","source":"agent"}"#.into(),
        "/api/config" => r#"{"values":{},"revision":"rev1"}"#.into(),
        "/api/manager" => r#"{"enabled":false}"#.into(),
        "/api/agent" => r#"{"agents":[{"name":"build","mode":"primary"},{"name":"plan","mode":"primary"},{"name":"helper","mode":"subagent"}]}"#.into(),
        "/api/project/p1/prompts" => r#"{"prompts":[]}"#.into(),
        "/api/project/p1/worktrees" => r#"{"worktrees":[{"path":"/tmp/nexus-rune-smoke","branch":"main","main":true}]}"#.into(),
        "/api/session/s1/open" => format!(
            r#"{{"session":{SESSION},
                "messages":[
                    {{"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{{"type":"text","text":"smoke prompt"}}]}},
                    {{"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[{{"type":"text","text":"smoke reply"}}]}}
                ],"messages_more":false,"turns":[],"starting":null}}"#
        ),
        "/api/session/s1/context" => r#"{"used":0,"window":0}"#.into(),
        "/api/session/s1/input" => r#"{"inputs":[],"held":false}"#.into(),
        "/api/session/s1/seen" => String::new(),
        "/api/scheduled-sends" if method == "GET" => {
            if core.empty { r#"{"scheduled_sends":[]}"#.into() } else { format!(r#"{{"scheduled_sends":[{SS2},{SS1}]}}"#) }
        }
        "/api/scheduled-sends" if method == "POST" => format!(r#"{{"scheduled_send":{SS1}}}"#),
        "/api/scheduled-sends/ss_1" if method == "DELETE" => SS1.replace("pending", "cancelled").replace(r#"{"id""#, r#"{"scheduled_send":{"id""#) + "}",
        "/api/scheduled-sends/ss_1/send-now" => SS1.replace("pending", "sent").replace(r#"{"id""#, r#"{"scheduled_send":{"id""#) + "}",
        _ => return None,
    })
}

type Log = Arc<Mutex<Vec<String>>>;

fn answer(core: Core, mut stream: TcpStream, log: Log) {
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
    let request = String::from_utf8_lossy(&data).to_string();
    let path = request.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/").to_owned();
    let method = request.split_whitespace().next().unwrap_or("GET").to_owned();
    log.lock().unwrap().push(format!("{method} {path}"));
    let body = request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    if method == "POST" && path == "/api/scheduled-sends" {
        log.lock().unwrap().push(format!("BODY {body}"));
    }
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-schedule\"}\n\n");
        if let Some(ms) = core.event_after_ms {
            thread::sleep(std::time::Duration::from_millis(ms));
            let cancelled = SS1.replace("pending", "cancelled");
            let added = SS1.replace("ss_1", "ss_3").replace("Run the nightly report\\nthen summarise", "Brand new send");
            for (id, record) in [(2, cancelled), (3, added)] {
                let event = format!(r#"{{"id":{id},"cursor":"log_smoke:{id}","type":"scheduled_send.updated","data":{{"scheduled_send":{record}}}}}"#);
                let _ = write!(stream, "event: scheduled_send.updated\ndata: {event}\n\n");
            }
            for _ in 0..40 { thread::sleep(std::time::Duration::from_millis(100)); if stream.write_all(b": keepalive\n\n").is_err() { break; } }
        }
        return;
    }
    match serve(core, &method, &path) {
        Some(json) => {
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", json.len(), json);
        }
        None => {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        }
    }
}

fn fake_core(core: Core) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let seen = seen.clone();
            thread::spawn(move || answer(core, conn, seen));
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
    fn asked(&self, method: &str, path: &str) -> bool {
        self.log.iter().any(|l| l == &format!("{method} {path}"))
    }
    fn body(&self) -> serde_json::Value {
        let body = self.log.iter().find_map(|l| l.strip_prefix("BODY ")).expect("a POST body was sent");
        serde_json::from_str(body).expect("the body is JSON")
    }
}

fn run_client(name: &str, core: Core, script: &str, at: &str) -> Run {
    let (url, log) = fake_core(core);
    let dir = std::env::temp_dir().join(format!("nexus-rune-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let tree = dir.join("tree.json");
    let snap = dir.join("shot.png");
    let script_file = dir.join("script.json");
    std::fs::write(&script_file, script).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", at, "--size", "1440x900", "--theme", "light", "--snap"]).arg(&snap).arg("--tree").arg(&tree)
        .arg("--script").arg(&script_file)
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1")
        .output().expect("run the Rune binary");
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

const CORE: Core = Core { empty: false, no_model: false, event_after_ms: None };
const OPEN: &str = r#"{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/schedule"},{"t":2.2,"type":"tap","key":"send"}"#;

#[test]
fn slash_schedule_opens_the_modal_and_lists_pending_sends() {
    let r = run_client("schedule-open", CORE, &format!("[{OPEN}]"), "3.6");
    assert!(r.keyed("schedule-form"), "the schedule modal did not open: {:?}", r.texts());
    assert!(r.asked("GET", "/api/scheduled-sends"), "{:?}", r.log);
    let texts = r.texts();
    for text in ["Schedule a message", "Project", "Agent", "Model", "Effort", "Send at", "In 1 hour", "In 2 hours",
        "Tomorrow 09:00", "Custom…", "Scheduled · 2", "Run the nightly report", "Check the deploy", "plan", "smoke"] {
        assert!(texts.iter().any(|x| x == &text), "missing {text:?}: {texts:?}");
    }
    assert!(texts.iter().any(|t| t.starts_with("In 1 hour · ")), "no resolved time: {texts:?}");
    // The earlier send is listed first.
    let first = texts.iter().position(|t| *t == "Run the nightly report").unwrap();
    let second = texts.iter().position(|t| *t == "Check the deploy").unwrap();
    assert!(first < second, "{texts:?}");
}

#[test]
fn an_empty_list_says_so() {
    let r = run_client("schedule-empty", Core { empty: true, ..CORE }, &format!("[{OPEN}]"), "3.6");
    assert!(r.texts().contains(&"Nothing scheduled."), "{:?}", r.texts());
}

#[test]
fn submitting_posts_the_exact_body_and_choices_stay_in_the_modal() {
    let script = format!(r#"[{OPEN},
        {{"t":2.8,"type":"tap","key":"schedule-agent-value"}},
        {{"t":3.2,"type":"tap","key":"schedule-model-value"}},
        {{"t":3.6,"type":"tap","key":"schedule-text"}},{{"t":3.9,"type":"type","text":"write the report"}},
        {{"t":5.2,"type":"tap","key":"schedule-preset-1"}},
        {{"t":5.8,"type":"tap","key":"schedule-submit"}}]"#);
    let r = run_client("schedule-submit", CORE, &script, "7.2");
    let body = r.body();
    assert_eq!(body["project"], "p1");
    assert_eq!(body["text"], "write the report");
    assert_eq!(body["agent"], "build", "the first agent after Default: {body}");
    assert_eq!(body["model"], "copilot/gpt-6-luna");
    assert!(body.get("effort").is_none(), "{body}");
    let at = body["deliver_at"].as_str().unwrap();
    assert!(at.len() == 20 && at.ends_with('Z') && &at[10..11] == "T", "{at}");
    assert_eq!(body.as_object().unwrap().len(), 5, "{body}");
    let texts = r.texts();
    assert!(texts.iter().any(|t| t.starts_with("Scheduled for ")), "no toast: {texts:?}");
    assert!(!r.keyed("schedule-text"), "the form should be closed");
    // Choosing in the modal never changes the open session or the new-session draft.
    for l in &r.log {
        assert!(!l.contains("/api/session/s1/agent") && !l.contains("/api/session/s1/model") && !l.starts_with("PATCH")
            && !l.starts_with("POST /api/model/last") && !l.contains("switch-cost"), "the session or draft was touched: {l}");
    }
}

#[test]
fn default_resolves_to_the_remembered_model_and_is_sent() {
    let script = format!(r#"[{OPEN},
        {{"t":2.8,"type":"tap","key":"schedule-text"}},{{"t":3.0,"type":"type","text":"default model"}},
        {{"t":4.4,"type":"key","name":"Enter","ctrl":true}}]"#);
    let r = run_client("schedule-default-model", CORE, &script, "5.6");
    assert!(r.asked("GET", "/api/model/last?agent=build"), "{:?}", r.log);
    let body = r.body();
    assert_eq!(body["model"], "copilot/gpt-6-luna", "{body}");
    assert_eq!(body.as_object().unwrap().len(), 4, "{body}");
}

#[test]
fn with_no_default_model_schedule_is_disabled_and_says_so() {
    let script = format!(r#"[{OPEN},
        {{"t":2.8,"type":"tap","key":"schedule-text"}},{{"t":3.0,"type":"type","text":"no model"}},
        {{"t":4.4,"type":"key","name":"Enter","ctrl":true}}]"#);
    let r = run_client("schedule-no-model", Core { no_model: true, ..CORE }, &script, "5.6");
    assert!(r.texts().contains(&"Choose a model first"), "{:?}", r.texts());
    assert!(!r.log.iter().any(|l| l.starts_with("BODY")), "a schedule without a model was posted: {:?}", r.log);
}

#[test]
fn ctrl_enter_submits_and_d_then_enter_cancels_from_the_keyboard() {
    let script = format!(r#"[{OPEN},
        {{"t":2.8,"type":"tap","key":"schedule-text"}},{{"t":3.0,"type":"type","text":"by keys"}},
        {{"t":4.4,"type":"key","name":"Enter","ctrl":true}}]"#);
    let r = run_client("schedule-ctrl-enter", CORE, &script, "5.6");
    assert_eq!(r.body()["text"], "by keys");

    let script = format!(r#"[{OPEN},{{"t":2.8,"type":"tap","key":"schedule-text"}},{{"t":3.0,"type":"type","text":"x"}},
        {{"t":4.4,"type":"key","name":"Enter","ctrl":true}},{{"t":5.4,"type":"key","name":"d"}},{{"t":6.0,"type":"key","name":"Enter"}}]"#);
    let r = run_client("schedule-keys", CORE, &script, "7.0");
    assert!(r.asked("DELETE", "/api/scheduled-sends/ss_1"), "{:?}", r.log);
}

#[test]
fn a_bad_custom_time_shows_an_inline_error_and_sends_nothing() {
    let script = format!(r#"[{OPEN},
        {{"t":2.8,"type":"tap","key":"schedule-text"}},{{"t":3.0,"type":"type","text":"hello"}},
        {{"t":3.3,"type":"tap","key":"schedule-preset-3"}},
        {{"t":3.6,"type":"tap","key":"schedule-custom"}},{{"t":3.8,"type":"type","text":"tomorrow-ish"}},
        {{"t":4.2,"type":"tap","key":"schedule-submit"}}]"#);
    let r = run_client("schedule-custom-error", CORE, &script, "5.0");
    assert!(r.texts().contains(&"Use YYYY-MM-DD HH:MM or HH:MM."), "{:?}", r.texts());
    assert!(!r.log.iter().any(|l| l.starts_with("BODY")), "{:?}", r.log);
}

#[test]
fn send_now_and_cancel_use_the_core_endpoints() {
    let send = run_client("schedule-send-now", CORE, &format!(r#"[{OPEN},{{"t":2.9,"type":"tap","key":"schedule-send-ss_1"}}]"#), "4.2");
    assert!(send.asked("POST", "/api/scheduled-sends/ss_1/send-now"), "{:?}", send.log);
    assert!(!send.texts().contains(&"Run the nightly report"), "a sent one stays listed: {:?}", send.texts());

    let ask = run_client("schedule-cancel-ask", CORE, &format!(r#"[{OPEN},{{"t":2.9,"type":"tap","key":"schedule-cancel-ss_1"}}]"#), "3.8");
    assert!(ask.texts().contains(&"Cancel this scheduled send?"), "{:?}", ask.texts());
    assert!(!ask.log.iter().any(|l| l.starts_with("DELETE")), "cancelled before asking: {:?}", ask.log);

    let script = format!(r#"[{OPEN},{{"t":2.9,"type":"tap","key":"schedule-cancel-ss_1"}},{{"t":3.6,"type":"key","name":"Enter"}}]"#);
    let done = run_client("schedule-cancel", CORE, &script, "4.6");
    assert!(done.asked("DELETE", "/api/scheduled-sends/ss_1"), "{:?}", done.log);
    assert!(!done.texts().contains(&"Run the nightly report"), "{:?}", done.texts());
    assert!(done.texts().contains(&"Check the deploy"));
}

#[test]
fn the_event_stream_updates_the_open_list() {
    let r = run_client("schedule-event", Core { event_after_ms: Some(3000), ..CORE }, &format!("[{OPEN}]"), "6.0");
    let texts = r.texts();
    assert!(texts.contains(&"Brand new send"), "ss_3 was not added: {texts:?}");
    assert!(!texts.contains(&"Run the nightly report"), "ss_1 stayed after it was cancelled: {texts:?}");
    assert!(texts.contains(&"Check the deploy"), "{texts:?}");
}

#[test]
fn the_phone_does_not_list_the_command() {
    assert!(nexus_rune::phone::desktop_only("schedule.open"));
}

#[test]
fn a_filled_form_keeps_its_input_beside_the_pending_list() {
    let script = format!(r#"[{OPEN},
        {{"t":2.8,"type":"tap","key":"schedule-agent-value"}},{{"t":3.1,"type":"tap","key":"schedule-model-value"}},
        {{"t":3.5,"type":"tap","key":"schedule-text"}},{{"t":3.8,"type":"type","text":"Summarise the failing tests"}},
        {{"t":5.0,"type":"tap","key":"schedule-preset-2"}},
        {{"t":5.6,"type":"tap","key":"schedule-effort-value"}}]"#);
    let r = run_client("schedule-filled", CORE, &script, "7.0");
    let texts = r.texts();
    assert!(r.keyed("schedule-text") && r.keyed("schedule-list"), "{texts:?}");
    let months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    assert!(texts.iter().any(|t| t.strip_prefix("Tomorrow 09:00 · ").is_some_and(|d| months.iter().any(|m| d.starts_with(m)) && d.ends_with(" 09:00"))
        || t.starts_with("Tomorrow 09:00 · 20")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("←/→ change")), "no chooser hint: {texts:?}");
    assert!(texts.contains(&"GPT-6 Luna"), "{texts:?}");
}

#[test]
fn a_hidden_form_with_nothing_scheduled_hints_n_new() {
    let script = format!(r#"[{OPEN},{{"t":2.8,"type":"tap","key":"schedule-text"}},{{"t":3.0,"type":"type","text":"x"}},
        {{"t":4.4,"type":"key","name":"Enter","ctrl":true}}]"#);
    let r = run_client("schedule-hidden", Core { empty: true, ..CORE }, &script, "5.8");
    assert!(!r.keyed("schedule-form"));
    assert!(r.texts().iter().any(|t| t.contains("n new")), "{:?}", r.texts());
}
