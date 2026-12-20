//! Headless `scheduled.open` runs against a fake Core (the harness of `schedule_smoke.rs`): the rail
//! buttons dispatch their commands, and the Scheduled messages dialog lists pending and failed sends of
//! every project with the actions each state allows.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Smoke session","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}"#;

const PENDING: &str = r#"{"id":"ss_1","project":"p1","project_name":"smoke","directory":null,"agent":"plan","model":null,"effort":null,"worktree":false,"text":"Run the nightly report\nthen summarise","deliver_at":"2030-01-15T09:00:00Z","created_at":"2030-01-01T00:00:00Z","state":"pending","session_id":null,"sent_at":null,"late":false,"error":null,"dismissed":false}"#;
const FAILED: &str = r#"{"id":"ss_2","project":"gone","project_name":null,"directory":null,"agent":null,"model":"copilot/gpt-6-luna","effort":null,"worktree":false,"text":"Check the deploy","deliver_at":"2030-01-15T08:00:00Z","created_at":"2030-01-01T00:00:00Z","state":"failed","session_id":null,"sent_at":null,"late":false,"error":"provider signed out","dismissed":false}"#;
const CANCELLED: &str = r#"{"id":"ss_3","project":"p1","project_name":"smoke","text":"old", "deliver_at":"2030-01-14T08:00:00Z","state":"cancelled","error":null,"dismissed":false}"#;
const DISMISSED: &str = r#"{"id":"ss_4","project":"p1","project_name":"smoke","text":"dismissed send","deliver_at":"2030-01-14T09:00:00Z","state":"failed","error":"old","dismissed":true}"#;
const SENT: &str = r#"{"id":"ss_5","project":"p1","project_name":"smoke","text":"already sent","deliver_at":"2030-01-14T10:00:00Z","state":"sent","error":null,"dismissed":false}"#;

#[derive(Clone, Copy)]
struct Core {
    empty: bool,
    /// Push ss_1 failed, then ss_2 dismissed, once the dialog has loaded its list.
    events_after_dialog: bool,
}

#[derive(Default)]
struct Gate {
    listed_gets: usize,
    dialog_loaded: bool,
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
        "/api/model/last" => r#"{"model":"copilot/gpt-6-luna","source":"agent"}"#.into(),
        "/api/config" => r#"{"values":{},"revision":"rev1"}"#.into(),
        "/api/manager" => r#"{"enabled":false}"#.into(),
        "/api/agent" => r#"{"agents":[{"name":"build","mode":"primary"}]}"#.into(),
        // Since 3ad7d8a the rail's Automations button shows only when an automation exists.
        "/api/automation" => r#"{"automations":[{"id":"a1","project_id":"p1","scope":"project","name":"Nightly check","schedule":"every 30m","active":true,"enabled":true,"condition":{},"path":"/tmp/nexus-rune-smoke/.nexus/automations/a1.md"}]}"#.into(),
        "/api/automation/a1" => r#"{"firings":[]}"#.into(),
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
            else { format!(r#"{{"scheduled_sends":[{PENDING},{FAILED},{CANCELLED},{DISMISSED},{SENT}]}}"#) }
        }
        "/api/scheduled-sends/ss_1/send-now" => PENDING.replace(r#""state":"pending""#, r#""state":"sent""#)
            .replace(r#"{"id""#, r#"{"scheduled_send":{"id""#) + "}",
        "/api/scheduled-sends/ss_1" if method == "DELETE" => PENDING.replace(r#""state":"pending""#, r#""state":"cancelled""#)
            .replace(r#"{"id""#, r#"{"scheduled_send":{"id""#) + "}",
        "/api/scheduled-sends/ss_2" if method == "DELETE" => FAILED.replace(r#""dismissed":false"#, r#""dismissed":true"#)
            .replace(r#"{"id""#, r#"{"scheduled_send":{"id""#) + "}",
        _ => return None,
    })
}

type Log = Arc<Mutex<Vec<String>>>;
type Signal = Arc<(Mutex<Gate>, Condvar)>;

fn answer(core: Core, mut stream: TcpStream, log: Log, signal: Signal) {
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
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-scheduled\"}\n\n");
        if core.events_after_dialog {
            let (lock, cv) = &*signal;
            let gate = lock.lock().unwrap();
            let (gate, _) = cv.wait_timeout_while(gate, std::time::Duration::from_secs(10), |g| !g.dialog_loaded).unwrap();
            let loaded = gate.dialog_loaded;
            drop(gate);
            if loaded {
                let failed = PENDING.replace(r#""state":"pending""#, r#""state":"failed""#)
                    .replace(r#""error":null"#, r#""error":"budget exhausted""#);
                let dismissed = FAILED.replace(r#""dismissed":false"#, r#""dismissed":true"#);
                // The dialog load and this stream can be applied in either order; keep announcing the
                // final state so a late list response cannot overwrite it.
                for _ in 0..40 {
                    for (id, record) in [(2, &failed), (3, &dismissed)] {
                        let event = format!(r#"{{"id":{id},"cursor":"log_smoke:{id}","type":"scheduled_send.updated","data":{{"scheduled_send":{record}}}}}"#);
                        let _ = write!(stream, "event: scheduled_send.updated\ndata: {event}\n\n");
                    }
                    thread::sleep(std::time::Duration::from_millis(100));
                    if stream.write_all(b": keepalive\n\n").is_err() { break; }
                }
            }
        }
        return;
    }
    let listed = method == "GET" && path == "/api/scheduled-sends";
    match serve(core, &method, &path) {
        Some(json) => {
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", json.len(), json);
        }
        None => {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        }
    }
    if listed {
        let _ = stream.shutdown(std::net::Shutdown::Both);
        let (lock, cv) = &*signal;
        let mut gate = lock.lock().unwrap();
        gate.listed_gets += 1;
        // Rail and sidebar load at startup; the dialog's list is the third GET.
        if gate.listed_gets >= 3 {
            gate.dialog_loaded = true;
        }
        cv.notify_all();
    }
}

fn fake_core(core: Core) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    let signal: Signal = Arc::default();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let seen = seen.clone();
            let signal = signal.clone();
            thread::spawn(move || answer(core, conn, seen, signal));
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

const CORE: Core = Core { empty: false, events_after_dialog: false };
const OPEN: &str = r#"{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/scheduled"},{"t":2.2,"type":"tap","key":"send"}"#;

#[test]
fn the_rail_footer_lists_automations_and_scheduled_above_usage() {
    let r = run_client("scheduled-rail", CORE, "[]", "1.6");
    let order: Vec<usize> = ["Automations", "Scheduled messages", "Provider usage", "Add project", "Settings"]
        .iter().map(|k| r.position(k).unwrap_or_else(|| panic!("{k} is not in the rail: {:?}", r.elements))).collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "rail order is {order:?}");
}

#[test]
fn the_rail_buttons_dispatch_their_commands() {
    let r = run_client("scheduled-rail-open", CORE,
        r#"[{"t":1.2,"type":"tap","key":"Scheduled messages"}]"#, "2.4");
    assert!(r.keyed("scheduled-list"), "the Scheduled dialog did not open: {:?}", r.texts());
    let r = run_client("automations-rail-open", CORE,
        r#"[{"t":1.2,"type":"tap","key":"Automations"}]"#, "2.4");
    assert!(r.keyed("automations-list"), "the Automations dialog did not open: {:?}", r.texts());
}

#[test]
fn slash_scheduled_lists_pending_and_failed_sends_of_all_projects() {
    let r = run_client("scheduled-open", CORE, &format!("[{OPEN}]"), "3.6");
    assert!(r.keyed("scheduled-list"), "the dialog did not open: {:?}", r.texts());
    assert!(r.asked("GET", "/api/scheduled-sends"), "{:?}", r.log);
    let texts = r.texts();
    for text in ["Scheduled messages", "Run the nightly report", "Check the deploy", "smoke", "gone", "failed", "plan"] {
        assert!(texts.iter().any(|x| x == &text), "missing {text:?}: {texts:?}");
    }
    assert!(texts.iter().any(|t| t.trim() == "provider signed out"), "the failure reason is missing: {texts:?}");
    assert!(!texts.contains(&"dismissed send"), "a dismissed record stayed: {texts:?}");
    assert!(!texts.contains(&"already sent"), "a sent record stayed: {texts:?}");
    assert!(!texts.contains(&"old"), "a cancelled record stayed: {texts:?}");
    assert!(r.keyed("scheduled-send-ss_1") && r.keyed("scheduled-cancel-ss_1"));
    assert!(r.keyed("scheduled-copy-ss_2") && r.keyed("scheduled-dismiss-ss_2"));
    assert!(!r.keyed("scheduled-send-ss_2"), "a failed row offers Send now");
}

#[test]
fn pending_rows_send_now_and_cancel_after_asking() {
    let send = run_client("scheduled-send-now", CORE,
        &format!(r#"[{OPEN},{{"t":2.9,"type":"tap","key":"scheduled-send-ss_1"}}]"#), "4.2");
    assert!(send.asked("POST", "/api/scheduled-sends/ss_1/send-now"), "{:?}", send.log);
    assert!(!send.texts().contains(&"Run the nightly report"), "a sent one stays listed: {:?}", send.texts());

    let ask = run_client("scheduled-cancel-ask", CORE,
        &format!(r#"[{OPEN},{{"t":2.9,"type":"tap","key":"scheduled-cancel-ss_1"}}]"#), "3.8");
    assert!(ask.texts().contains(&"Cancel this scheduled send?"), "{:?}", ask.texts());
    assert!(!ask.log.iter().any(|l| l.starts_with("DELETE")), "cancelled before asking: {:?}", ask.log);

    let done = run_client("scheduled-cancel", CORE,
        &format!(r#"[{OPEN},{{"t":2.9,"type":"tap","key":"scheduled-cancel-ss_1"}},{{"t":3.6,"type":"key","name":"Enter"}}]"#), "4.6");
    assert!(done.asked("DELETE", "/api/scheduled-sends/ss_1"), "{:?}", done.log);
    assert!(!done.texts().contains(&"Run the nightly report"), "{:?}", done.texts());
}

#[test]
fn failed_rows_copy_and_dismiss_without_asking() {
    let r = run_client("scheduled-dismiss", CORE,
        &format!(r#"[{OPEN},{{"t":2.9,"type":"tap","key":"scheduled-dismiss-ss_2"}}]"#), "4.2");
    assert!(r.asked("DELETE", "/api/scheduled-sends/ss_2"), "{:?}", r.log);
    assert!(!r.texts().contains(&"Cancel this scheduled send?"), "dismiss asked first: {:?}", r.texts());
    assert!(!r.texts().contains(&"Check the deploy"), "a dismissed one stays listed: {:?}", r.texts());
}

#[test]
fn the_event_stream_keeps_a_newly_failed_send_and_drops_a_dismissed_one() {
    let r = run_client("scheduled-event", Core { events_after_dialog: true, ..CORE }, &format!("[{OPEN}]"), "6.0");
    let texts = r.texts();
    assert!(texts.contains(&"Run the nightly report"), "a pending send that failed left the list: {texts:?}");
    assert!(texts.iter().any(|t| t.trim() == "budget exhausted"), "the failure reason is missing: {texts:?}");
    assert!(!texts.contains(&"Check the deploy"), "a dismissed send stayed: {texts:?}");
}

#[test]
fn an_empty_list_says_no_scheduled_messages() {
    let r = run_client("scheduled-empty", Core { empty: true, ..CORE }, &format!("[{OPEN}]"), "3.6");
    assert!(r.texts().contains(&"No scheduled messages"), "{:?}", r.texts());
}
