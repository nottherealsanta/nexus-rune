//! The first message of a new session through the real client and a fake Core: create, prompt 202,
//! history and the live `message.added` in different orders. It must end as exactly one row.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

const TEXT: &str = "first words here";
const SESSION: &str = r#"{"id":"s9","project_id":"p1","title":"Fresh","status":"idle","agent":"build","model":"copilot/gpt-6-luna","created":2.0,"updated":2.0,"revision":1}"#;
const MESSAGE: &str = r#"{"id":"msg_1","seq":1,"role":"user","created":3.0,"parts":[{"type":"text","text":"first words here"}]}"#;

/// Milliseconds after Core receives the prompt at which each answer goes out.
#[derive(Clone, Copy)]
struct Order {
    accepted: u64,
    /// `None`: the history was read before the message was stored.
    history: Option<u64>,
    live: Option<u64>,
}

#[derive(Default)]
struct Prompted(Mutex<bool>, Condvar);

impl Prompted {
    fn set(&self) {
        *self.0.lock().unwrap() = true;
        self.1.notify_all();
    }
    /// Wait for the prompt, then `ms` more.
    fn after(&self, ms: u64) {
        let guard = self.0.lock().unwrap();
        drop(self.1.wait_timeout_while(guard, Duration::from_secs(20), |p| !*p).unwrap());
        thread::sleep(Duration::from_millis(ms));
    }
}

fn reply(stream: &mut TcpStream, status: &str, body: &str) {
    let _ = write!(stream, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
}

fn answer(order: Order, mut stream: TcpStream, prompted: Arc<Prompted>) {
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
    let request = String::from_utf8_lossy(&data);
    let mut words = request.split_whitespace();
    let method = words.next().unwrap_or("GET");
    let path = words.next().unwrap_or("/").split('?').next().unwrap_or("/");
    let body = match (method, path) {
        (_, "/api/event") => {
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-pending\"}\n\n");
            if let Some(ms) = order.live {
                prompted.after(ms);
                let event = format!(r#"{{"id":2,"cursor":"log_smoke:2","type":"message.added","session_id":"s9","data":{MESSAGE}}}"#);
                let _ = write!(stream, "event: message.added\ndata: {event}\n\n");
            }
            for _ in 0..80 {
                thread::sleep(Duration::from_millis(100));
                if stream.write_all(b": keepalive\n\n").is_err() { break; }
            }
            return;
        }
        ("POST", "/api/session/s9/prompt") => {
            prompted.set();
            prompted.after(order.accepted);
            return reply(&mut stream, "202 Accepted", r#"{"status":"busy","turn_id":"trn_1","origin":"prompt"}"#);
        }
        ("GET", "/api/session/s9/open") => {
            prompted.after(order.history.unwrap_or(0));
            let (messages, turns) = match order.history {
                Some(_) => (MESSAGE, r#"{"id":"trn_1","start_seq":0,"status":"running","started":3.0}"#),
                None => ("", ""),
            };
            format!(r#"{{"session":{SESSION},"messages":[{messages}],"messages_more":false,"turns":[{turns}],"starting":null}}"#)
        }
        ("POST", "/api/session") => SESSION.into(),
        (_, "/api/info") => r#"{"pid":4242,"home":"/tmp/nexus-rune-smoke/home","version":"0.10.0","api_version":{"major":1,"minor":7}}"#.into(),
        (_, "/api/snapshot") => r#"{"watermark":{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0},"projects":[{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}],"sessions":[],"running":[],"approvals":[],"questions":[]}"#.into(),
        (_, "/api/model") => r#"{"models":[{"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1050000,"efforts":["medium"]}]}"#.into(),
        (_, "/api/model/last") => r#"{"model":"copilot/gpt-6-luna","source":"agent"}"#.into(),
        (_, "/api/agent") => r#"{"agents":[{"name":"build","mode":"primary"}]}"#.into(),
        (_, "/api/project/p1/worktrees") => r#"{"worktrees":[{"path":"/tmp/nexus-rune-smoke","branch":"main","main":true}]}"#.into(),
        (_, "/api/session/s9/input") => r#"{"inputs":[],"held":false}"#.into(),
        _ => return reply(&mut stream, "404 Not Found", ""),
    };
    reply(&mut stream, "200 OK", &body);
}

/// The texts on screen once every answer of `order` has arrived.
fn run(name: &str, order: Order) -> Vec<String> {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let prompted: Arc<Prompted> = Arc::default();
    let seen = prompted.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let seen = seen.clone();
            thread::spawn(move || answer(order, conn, seen));
        }
    });
    let dir = std::env::temp_dir().join(format!("nexus-rune-pending-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let tree = dir.join("tree.json");
    let script = dir.join("script.json");
    std::fs::write(&script, format!(r#"[{{"t":1.2,"type":"tap","key":"composer"}},{{"t":1.5,"type":"type","text":"{TEXT}"}},{{"t":2.2,"type":"tap","key":"send"}}]"#)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", "5.0", "--size", "1440x900", "--theme", "dark", "--snap"]).arg(dir.join("shot.png"))
        .arg("--tree").arg(&tree).arg("--script").arg(&script)
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env_remove("NEXUS_RUNE_SESSION")
        .output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {}", String::from_utf8_lossy(&output.stderr));
    assert!(*prompted.0.lock().unwrap(), "the prompt was never posted");
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree")).expect("tree is JSON");
    let _ = std::fs::remove_dir_all(&dir);
    value["elements"].as_array().expect("elements").iter()
        .filter_map(|e| e["text"].as_str().map(str::to_owned)).collect()
}

fn one_row(name: &str, order: Order) {
    let texts = run(name, order);
    // One message header; the text itself is also in the sticky bar.
    assert_eq!(texts.iter().filter(|t| t.starts_with("#1 · ")).count(), 1, "{name}: {texts:?}");
    assert!(!texts.iter().any(|t| t.starts_with("#2")), "{name}: {texts:?}");
    assert!(!texts.iter().any(|t| t.contains("sending…")), "{name}: {texts:?}");
}

#[test]
fn history_before_the_202_without_a_live_event() {
    one_row("history-first", Order { accepted: 900, history: Some(300), live: None });
}

#[test]
fn history_after_the_202_without_a_live_event() {
    one_row("accepted-first", Order { accepted: 200, history: Some(900), live: None });
}

#[test]
fn a_live_event_before_the_202() {
    one_row("live-first", Order { accepted: 900, history: Some(1400), live: Some(300) });
}

#[test]
fn a_live_event_after_the_202() {
    one_row("live-last", Order { accepted: 200, history: None, live: Some(900) });
}
