//! Headless schedule-mode runs against a fake Core (the same harness as `btw_smoke.rs`): the built binary
//! puts the new-session composer in schedule mode from the `/schedule` slash command and writes its rendered
//! tree back.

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
    /// Core's provider usage reports a window of `copilot` that resets in 2100.
    usage: bool,
    /// `POST /api/scheduled-sends` answers 400.
    post_400: bool,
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
        "/api/usage" if core.usage => r#"{"providers":[{"id":"copilot","label":"GitHub Copilot","windows":[{"label":"Monthly","used_percent":100.0,"resets_at":4102444800.0}]}]}"#.into(),
        "/api/usage" => r#"{"providers":[]}"#.into(),
        "/api/draft/context" => r#"{"used":1200,"window":1050000,"session":{"effort":"medium"}}"#.into(),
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
    if core.post_400 && method == "POST" && path == "/api/scheduled-sends" {
        let body = r#"{"error":"deliver_at must be in the future"}"#;
        let _ = write!(stream, "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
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

const CORE: Core = Core { empty: false, no_model: false, event_after_ms: None, usage: false, post_400: false };
const OPEN: &str = r#"{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/schedule"},{"t":2.2,"type":"tap","key":"send"}"#;
const ENTER: &str = r#"{"t":4.4,"type":"key","name":"Enter"}"#;

fn write_text(text: &str) -> String {
    format!(r#"{{"t":2.8,"type":"tap","key":"composer"}},{{"t":3.1,"type":"type","text":"{text}"}}"#)
}

#[test]
fn slash_schedule_from_a_session_puts_the_new_composer_in_schedule_mode() {
    let r = run_client("schedule-mode", CORE, &format!("[{OPEN}]"), "3.6");
    assert!(r.keyed("schedule-strip"), "no strip: {:?}", r.texts());
    assert!(!r.keyed("schedule-form"), "the modal is gone");
    let texts = r.texts();
    for text in ["Schedule", "Project", "smoke", "Send at", "In 1 hour"] {
        assert!(texts.iter().any(|x| x == &text), "missing {text:?}: {texts:?}");
    }
    assert!(!texts.contains(&"Smoke session") || !texts.contains(&"smoke reply"), "the session is still shown: {texts:?}");
    // 3ad7d8a removed the composer's schedule toggle; the strip's chooser fields replace it.
    assert!(r.keyed("schedule-resolved") && r.keyed("schedule-close") && r.keyed("schedule-project") && r.keyed("schedule-sendat"), "{texts:?}");
    assert!(!texts.contains(&"Choose a model first"), "{texts:?}");
}

#[test]
fn enter_posts_the_composers_choices_and_clears_the_composer() {
    let script = format!("[{OPEN},{},{ENTER}]", write_text("write the report"));
    let r = run_client("schedule-submit", CORE, &script, "5.6");
    let body = r.body();
    assert_eq!(body["project"], "p1");
    assert_eq!(body["text"], "write the report");
    assert_eq!(body["agent"], "build");
    assert_eq!(body["model"], "copilot/gpt-6-luna");
    let at = body["deliver_at"].as_str().unwrap();
    assert!(at.len() == 20 && at.ends_with('Z') && &at[10..11] == "T", "{at}");
    assert_eq!(body["effort"], "medium", "the chip's planned effort: {body}");
    assert_eq!(body.as_object().unwrap().len(), 6, "{body}");
    let texts = r.texts();
    assert!(texts.iter().any(|t| t.starts_with("Scheduled for ")), "no toast: {texts:?}");
    assert!(!r.keyed("schedule-strip"), "still in schedule mode");
    assert!(!texts.contains(&"write the report"), "the composer kept the text: {texts:?}");
    for l in &r.log {
        assert!(l != "POST /api/session", "a session was created now: {l}");
    }
}

#[test]
fn with_no_model_schedule_is_disabled_and_the_strip_says_so() {
    let script = format!("[{OPEN},{},{ENTER}]", write_text("no model"));
    let r = run_client("schedule-no-model", Core { no_model: true, ..CORE }, &script, "5.6");
    assert!(r.texts().contains(&"Choose a model first"), "{:?}", r.texts());
    assert!(!r.log.iter().any(|l| l.starts_with("BODY")), "a schedule without a model was posted: {:?}", r.log);
    assert!(r.keyed("schedule-strip"));
}

#[test]
fn the_usage_reset_option_is_offered_computed_and_sent() {
    let core = Core { usage: true, ..CORE };
    let taps = [3.6, 3.9, 4.2].map(|t| format!(r#"{{"t":{t},"type":"tap","key":"schedule-sendat"}}"#)).join(",");
    let script = format!("[{OPEN},{},{taps},{{\"t\":4.6,\"type\":\"key\",\"name\":\"Enter\"}},{{\"t\":5.0,\"type\":\"key\",\"name\":\"Enter\"}}]", write_text("after the reset"));
    let shown = run_client("schedule-usage-reset", core, &format!("[{OPEN},{},{taps}]", write_text("after the reset")), "5.2");
    assert!(shown.texts().contains(&"When GitHub Copilot usage resets"), "{:?}", shown.texts());
    let r = run_client("schedule-usage-reset-sent", core, &script, "7.0");
    // 60 s after the window's reset, fixed when scheduled.
    assert_eq!(r.body()["deliver_at"], "2100-01-01T00:01:00Z");
    assert!(r.asked("GET", "/api/usage"), "{:?}", r.log);

    let script = format!("[{OPEN},{{\"t\":3.6,\"type\":\"tap\",\"key\":\"schedule-sendat\"}},{{\"t\":3.9,\"type\":\"tap\",\"key\":\"schedule-sendat\"}},{{\"t\":4.2,\"type\":\"tap\",\"key\":\"schedule-sendat\"}}]");
    let r = run_client("schedule-no-reset", CORE, &script, "5.0");
    assert!(r.keyed("schedule-custom"), "without a known reset the third step is Custom…: {:?}", r.texts());
    assert!(!r.texts().iter().any(|t| t.contains("usage resets")), "{:?}", r.texts());
}

#[test]
fn alt_up_focuses_the_strip_and_its_keys_change_fields_then_return() {
    let script = format!(r#"[{OPEN},{},{{"t":3.5,"type":"key","name":"Up","alt":true}},{{"t":3.8,"type":"key","name":"Tab"}},{{"t":4.1,"type":"key","name":"Right"}}]"#, write_text("keys"));
    let r = run_client("schedule-strip-focus", CORE, &script, "4.6");
    assert!(r.texts().contains(&"←/→ change · esc back"), "{:?}", r.texts());
    assert!(r.texts().contains(&"In 2 hours"), "→ did not change Send at: {:?}", r.texts());

    let script = format!(r#"[{OPEN},{},{{"t":3.5,"type":"key","name":"Up","alt":true}},{{"t":3.9,"type":"key","name":"Escape"}}]"#, write_text("keys"));
    let r = run_client("schedule-strip-back", CORE, &script, "4.6");
    assert!(r.keyed("schedule-strip") && !r.texts().contains(&"←/→ change · esc back"), "Esc should return to the composer, still scheduling: {:?}", r.texts());
}

#[test]
fn esc_in_the_composer_and_the_close_button_leave_schedule_mode_and_keep_the_text() {
    let script = format!(r#"[{OPEN},{},{{"t":3.6,"type":"key","name":"Escape"}}]"#, write_text("keep me"));
    let r = run_client("schedule-esc", CORE, &script, "4.4");
    assert!(!r.keyed("schedule-strip"), "{:?}", r.texts());
    assert!(r.texts().contains(&"keep me"), "the text was lost: {:?}", r.texts());

    let script = format!(r#"[{OPEN},{},{{"t":3.6,"type":"tap","key":"schedule-close"}}]"#, write_text("keep me too"));
    let r = run_client("schedule-close", CORE, &script, "4.4");
    assert!(!r.keyed("schedule-strip"), "{:?}", r.texts());
    assert!(r.texts().contains(&"keep me too"), "the text was lost: {:?}", r.texts());
    assert!(!r.log.iter().any(|l| l.starts_with("BODY")));
}

#[test]
fn a_refused_schedule_shows_core_s_error_in_the_strip_and_keeps_the_text() {
    let script = format!("[{OPEN},{},{ENTER}]", write_text("too soon"));
    let r = run_client("schedule-400", Core { post_400: true, ..CORE }, &script, "5.6");
    assert!(r.asked("POST", "/api/scheduled-sends"), "{:?}", r.log);
    assert!(r.texts().contains(&"deliver_at must be in the future"), "{:?}", r.texts());
    assert!(r.keyed("schedule-strip") && r.texts().contains(&"too soon"), "{:?}", r.texts());
}

#[test]
fn a_bad_custom_time_shows_its_help_and_sends_nothing() {
    let taps = [3.6, 3.9, 4.2].map(|t| format!(r#"{{"t":{t},"type":"tap","key":"schedule-sendat"}}"#)).join(",");
    let script = format!(r#"[{OPEN},{},{taps},{{"t":4.6,"type":"tap","key":"schedule-custom"}},{{"t":4.9,"type":"type","text":"tomorrow-ish"}},{{"t":5.3,"type":"tap","key":"composer"}},{{"t":5.6,"type":"key","name":"Enter"}}]"#, write_text("hello"));
    let r = run_client("schedule-custom-error", CORE, &script, "6.4");
    assert!(r.texts().contains(&"Use YYYY-MM-DD HH:MM or HH:MM."), "{:?}", r.texts());
    assert!(!r.log.iter().any(|l| l.starts_with("BODY")), "{:?}", r.log);
}

#[test]
fn the_phone_does_not_list_the_command() {
    assert!(nexus_rune::phone::desktop_only("schedule.open"));
}
