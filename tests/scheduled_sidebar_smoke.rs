//! Headless checks for the session sidebar's Scheduled group (the harness of `scheduled_smoke.rs`):
//! the current project's pending sends sit at the top of the session list with a count, keep live
//! from `scheduled_send.updated`, open the Scheduled messages dialog, and their row menu sends now or
//! cancels after asking. Failed, other-project, cancelled and sent sends are not in the group.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Smoke session","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}"#;

const PENDING: &str = r#"{"id":"ss_1","project":"p1","project_name":"smoke","directory":null,"agent":"plan","model":null,"effort":null,"worktree":false,"text":"Run the nightly report\nthen summarise","deliver_at":"2030-01-15T09:00:00Z","created_at":"2030-01-01T00:00:00Z","state":"pending","session_id":null,"sent_at":null,"late":false,"error":null,"dismissed":false}"#;
const PENDING2: &str = r#"{"id":"ss_6","project":"p1","project_name":"smoke","directory":null,"agent":"build","model":"copilot/gpt-6-luna","effort":null,"worktree":false,"text":"Second send","deliver_at":"2030-01-15T10:30:00Z","created_at":"2030-01-01T00:00:00Z","state":"pending","session_id":null,"sent_at":null,"late":false,"error":null,"dismissed":false}"#;
const FAILED: &str = r#"{"id":"ss_2","project":"p1","project_name":"smoke","directory":null,"agent":null,"model":"copilot/gpt-6-luna","effort":null,"worktree":false,"text":"Check the deploy","deliver_at":"2030-01-15T08:00:00Z","created_at":"2030-01-01T00:00:00Z","state":"failed","session_id":null,"sent_at":null,"late":false,"error":"provider signed out","dismissed":false}"#;
const OTHER: &str = r#"{"id":"ss_7","project":"p2","project_name":"other","text":"Other project","deliver_at":"2030-01-15T08:00:00Z","state":"pending","error":null,"dismissed":false}"#;
const CANCELLED: &str = r#"{"id":"ss_3","project":"p1","project_name":"smoke","text":"old", "deliver_at":"2030-01-14T08:00:00Z","state":"cancelled","error":null,"dismissed":false}"#;
const DISMISSED: &str = r#"{"id":"ss_4","project":"p1","project_name":"smoke","text":"dismissed send","deliver_at":"2030-01-14T09:00:00Z","state":"failed","error":"old","dismissed":true}"#;
const SENT: &str = r#"{"id":"ss_5","project":"p1","project_name":"smoke","text":"already sent","deliver_at":"2030-01-14T10:00:00Z","state":"sent","error":null,"dismissed":false}"#;

#[derive(Clone, Copy)]
struct Core {
    empty: bool,
    /// Four more pending sends in p1, to check the five-row cap.
    many: bool,
    /// Push ss_1 sent after this long.
    event_after_ms: Option<u64>,
}

fn serve(core: Core, method: &str, path: &str) -> Option<String> {
    let path = path.split('?').next().unwrap_or(path);
    Some(match path {
        "/api/info" => r#"{"pid":4242,"home":"/tmp/nexus-rune-smoke/home","version":"0.10.0","api_version":{"major":1,"minor":7}}"#.into(),
        "/api/snapshot" => format!(
            r#"{{"watermark":{{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}},
                            {{"id":"p2","name":"other","path":"/tmp/nexus-rune-other","position":1,"status":"idle","created":1.0}}],
                "sessions":[{SESSION}],"running":[],"approvals":[],"questions":[]}}"#
        ),
        "/api/model" => r#"{"models":[{"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1050000,"efforts":["low","medium","high"]}]}"#.into(),
        "/api/model/last" => r#"{"model":"copilot/gpt-6-luna","source":"agent"}"#.into(),
        "/api/config" => r#"{"values":{},"revision":"rev1"}"#.into(),
        "/api/manager" => r#"{"enabled":false}"#.into(),
        "/api/agent" => r#"{"agents":[{"name":"build","mode":"primary"}]}"#.into(),
        "/api/automation" => r#"{"automations":[]}"#.into(),
        "/api/usage" => r#"{"providers":[]}"#.into(),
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
            if core.empty { r#"{"scheduled_sends":[]}"#.into() }
            else {
                let mut records = vec![PENDING.to_owned(), PENDING2.to_owned(), FAILED.to_owned(), OTHER.to_owned(),
                    CANCELLED.to_owned(), DISMISSED.to_owned(), SENT.to_owned()];
                if core.many {
                    for i in 0..4 {
                        records.push(PENDING.replace(r#""id":"ss_1""#, &format!(r#""id":"ss_m{i}""#)));
                    }
                }
                format!(r#"{{"scheduled_sends":[{}]}}"#, records.join(","))
            }
        }
        "/api/scheduled-sends/ss_1/send-now" => PENDING.replace(r#""state":"pending""#, r#""state":"sent""#)
            .replace(r#"{"id""#, r#"{"scheduled_send":{"id""#) + "}",
        "/api/scheduled-sends/ss_1" if method == "DELETE" => PENDING.replace(r#""state":"pending""#, r#""state":"cancelled""#)
            .replace(r#"{"id""#, r#"{"scheduled_send":{"id""#) + "}",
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
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-scheduled-sidebar\"}\n\n");
        if let Some(ms) = core.event_after_ms {
            thread::sleep(std::time::Duration::from_millis(ms));
            let sent = PENDING.replace(r#""state":"pending""#, r#""state":"sent""#);
            let event = format!(r#"{{"id":2,"cursor":"log_smoke:2","type":"scheduled_send.updated","data":{{"scheduled_send":{sent}}}}}"#);
            let _ = write!(stream, "event: scheduled_send.updated\ndata: {event}\n\n");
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
    fn position(&self, key: &str) -> Option<usize> {
        self.elements.iter().position(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
    }
    fn texts(&self) -> Vec<&str> {
        self.elements.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str())).collect()
    }
    fn asked(&self, method: &str, path: &str) -> bool {
        self.log.iter().any(|l| l == &format!("{method} {path}"))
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

const CORE: Core = Core { empty: false, many: false, event_after_ms: None };
const MENU: &str = r#"[{"t":1.6,"type":"secondary-click","key":"scheduled-ss_1"}]"#;

#[test]
fn the_current_projects_pending_sends_are_a_group_at_the_top_of_the_session_list() {
    let r = run_client("scheduled-sidebar", CORE, "[]", "1.8");
    assert!(r.asked("GET", "/api/scheduled-sends"), "the group did not load on project open: {:?}", r.log);
    assert!(r.keyed("scheduled-group"), "the group is missing: {:?}", r.texts());
    assert!(r.keyed("scheduled-group-count"), "{:?}", r.texts());
    let texts = r.texts();
    for text in ["Scheduled (2)", "Run the nightly report", "Second send"] {
        assert!(texts.contains(&text), "missing {text:?}: {texts:?}");
    }
    assert!(r.keyed("scheduled-ss_1") && r.keyed("scheduled-ss_6"), "{:?}", r.elements);
    assert!(r.position("scheduled-group-head") < r.position("s1"), "the group is not above the sessions");
}

#[test]
fn failed_other_project_cancelled_sent_and_dismissed_sends_stay_out() {
    let r = run_client("scheduled-sidebar-filter", CORE, "[]", "1.8");
    let texts = r.texts();
    for text in ["Check the deploy", "Other project", "old", "already sent", "dismissed send"] {
        assert!(!texts.contains(&text), "{text:?} is in the sidebar group: {texts:?}");
    }
    for key in ["scheduled-ss_2", "scheduled-ss_7", "scheduled-ss_3", "scheduled-ss_5", "scheduled-ss_4"] {
        assert!(!r.keyed(key), "{key} is in the sidebar group");
    }
}

#[test]
fn a_row_opens_the_scheduled_messages_view() {
    let r = run_client("scheduled-sidebar-open", CORE,
        r#"[{"t":1.6,"type":"tap","key":"scheduled-ss_1"}]"#, "2.8");
    assert!(r.keyed("scheduled-list"), "the Scheduled messages view did not open: {:?}", r.texts());
    assert!(r.texts().contains(&"Scheduled messages"), "{:?}", r.texts());
}

#[test]
fn the_group_header_opens_the_scheduled_messages_view() {
    let r = run_client("scheduled-sidebar-head-open", CORE,
        r#"[{"t":1.6,"type":"tap","key":"scheduled-group-head"}]"#, "2.8");
    assert!(r.keyed("scheduled-list"), "the header did not open the view: {:?}", r.texts());
}

#[test]
fn the_row_menu_sends_now() {
    let r = run_client("scheduled-sidebar-send-now", CORE,
        r#"[{"t":1.6,"type":"secondary-click","key":"scheduled-ss_1"},{"t":2.2,"type":"tap","key":"scheduled-menu-send"}]"#, "3.4");
    assert!(r.asked("POST", "/api/scheduled-sends/ss_1/send-now"), "{:?}", r.log);
    assert!(!r.keyed("scheduled-ss_1"), "the sent row stayed in the group");
    assert!(r.keyed("scheduled-ss_6"), "the other pending send left the group");
}

#[test]
fn the_row_menu_cancel_asks_first() {
    let ask = run_client("scheduled-sidebar-cancel-ask", CORE,
        r#"[{"t":1.6,"type":"secondary-click","key":"scheduled-ss_1"},{"t":2.2,"type":"tap","key":"scheduled-menu-cancel"}]"#, "3.2");
    assert!(ask.texts().contains(&"Cancel this scheduled send?"), "{:?}", ask.texts());
    assert!(!ask.log.iter().any(|l| l.starts_with("DELETE")), "cancelled before asking: {:?}", ask.log);

    let done = run_client("scheduled-sidebar-cancel", CORE,
        r#"[{"t":1.6,"type":"secondary-click","key":"scheduled-ss_1"},{"t":2.2,"type":"tap","key":"scheduled-menu-cancel"},{"t":2.9,"type":"key","name":"Enter"}]"#, "4.0");
    assert!(done.asked("DELETE", "/api/scheduled-sends/ss_1"), "{:?}", done.log);
    assert!(!done.keyed("scheduled-ss_1"), "the cancelled row stayed in the group");
}

#[test]
fn a_sent_event_removes_the_row() {
    let r = run_client("scheduled-sidebar-event", Core { event_after_ms: Some(2000), ..CORE }, "[]", "4.2");
    assert!(!r.keyed("scheduled-ss_1"), "a sent send stayed in the group: {:?}", r.texts());
    assert!(r.keyed("scheduled-ss_6"), "a pending send left the group");
}

#[test]
fn at_most_five_rows_show_but_the_header_counts_every_pending_send() {
    let r = run_client("scheduled-sidebar-many", Core { many: true, ..CORE }, "[]", "1.8");
    assert!(r.texts().contains(&"Scheduled (6)"), "the header does not count the real total: {:?}", r.texts());
    let shown = ["scheduled-ss_1", "scheduled-ss_m0", "scheduled-ss_m1", "scheduled-ss_m2", "scheduled-ss_m3"];
    for key in shown { assert!(r.keyed(key), "{key} is missing from the five shown rows"); }
    assert!(!r.keyed("scheduled-ss_6"), "a sixth row is shown");
}

#[test]
fn no_pending_sends_means_no_group() {
    let r = run_client("scheduled-sidebar-empty", Core { empty: true, ..CORE }, "[]", "1.8");
    assert!(!r.keyed("scheduled-group"), "an empty project still shows the group: {:?}", r.texts());
}

#[test]
fn the_group_screenshot_shows_two_pending_rows_and_the_menu() {
    let group = run_client("scheduled-sidebar-group", CORE, "[]", "1.8");
    assert!(group.keyed("scheduled-group-count"), "{:?}", group.texts());
    let menu = run_client("scheduled-sidebar-menu", CORE, MENU, "2.4");
    assert!(menu.keyed("scheduled-row-menu"), "{:?}", menu.texts());
    assert!(menu.texts().contains(&"Send now") && menu.texts().contains(&"Cancel"), "{:?}", menu.texts());
}
