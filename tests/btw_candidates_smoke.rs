//! Candidate-stage snapshots of the `/btw` modal prototypes (plan 21b) against a fake Core.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::Value;

const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Smoke session","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}"#;

struct Ctx {
    scenario: Value,
    state: Arc<Mutex<String>>,
}

fn serve(path: &str, ctx: &Ctx) -> Option<String> {
    let path = path.split('?').next().unwrap_or(path);
    Some(match path {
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
            r#"{{"session":{SESSION},
                "messages":[
                    {{"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{{"type":"text","text":"smoke prompt"}}]}},
                    {{"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[{{"type":"text","text":"smoke reply"}}]}}
                ],"messages_more":false,"turns":[],"starting":null}}"#
        ),
        "/api/session/s1/context" => r#"{"used":0,"window":0}"#.into(),
        "/api/session/s1/input" => r#"{"inputs":[],"held":false}"#.into(),
        "/api/session/s1/seen" => String::new(),
        "/api/session/s1/btw" => {
            let inherited = ctx.scenario["inherited"].as_u64().unwrap_or(0);
            let inherited_context = ctx.scenario["inherited_context"].as_str().unwrap_or("{}");
            serde_json::json!({
                "session": "bs1", "request_id": "r", "inherited": inherited, "inherited_context": inherited_context
            }).to_string()
        }
        "/api/session/bs1/btw" => ctx.state.lock().unwrap().clone(),
        "/api/session/bs1/interrupt" => String::new(),
        _ => return None,
    })
}

fn answer(mut stream: TcpStream, ctx: Arc<Ctx>) {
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
    let path = request.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/").to_owned();
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-btw\"}\n\n");
        return;
    }
    match serve(&path, &ctx) {
        Some(json) => {
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", json.len(), json);
        }
        None => {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        }
    }
}

fn fake_core(scenario: Value, state: Value) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let ctx = Arc::new(Ctx { scenario, state: Arc::new(Mutex::new(state.to_string())) });
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let ctx = ctx.clone();
            thread::spawn(move || answer(conn, ctx));
        }
    });
    url
}

fn snap(state_name: &str, scenario: &Value, candidate: &str, size: &str, out_dir: &str, stem: &str) {
    let url = fake_core(scenario.clone(), scenario["states"][state_name]["state"].clone());
    let dir = std::env::temp_dir().join(format!("nexus-rune-btw-{state_name}-{}-{size}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let tree = dir.join("tree.json");
    let snap = dir.join("shot.png");
    let script_file = dir.join("script.json");
    let question = scenario["question"].as_str().unwrap();
    let script = format!(r#"[{{"t":0.4,"type":"tap","key":"composer"}},{{"t":0.6,"type":"type","text":"/btw {question}"}},{{"t":5.2,"type":"tap","key":"send"}}]"#);
    std::fs::write(&script_file, script).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", "6.2", "--size", size, "--theme", "dark", "--snap"]).arg(&snap).arg("--tree").arg(&tree)
        .arg("--script").arg(&script_file)
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1")
        .env("NEXUS_BTW_CANDIDATE", candidate)
        .env("NEXUS_BTW_MOCK_ELAPSED", if state_name == "running" { "8.4" } else { "12.3" })
        .output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
    std::fs::create_dir_all(out_dir).unwrap();
    std::fs::copy(&snap, std::path::Path::new(out_dir).join(format!("{stem}.png"))).expect("copy snap");
    let value: Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).expect("tree is JSON");
    std::fs::write(std::path::Path::new(out_dir).join(format!("{stem}.json")), serde_json::to_string_pretty(&value).unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn btw_candidates_snap_all_states() {
    let path = std::env::var("BTW_SCENARIO_PATH")
        .expect("BTW_SCENARIO_PATH must point at btw-candidates.json");
    let out_dir = std::env::var("BTW_OUT_DIR").expect("BTW_OUT_DIR must name the output folder");
    let scenario: Value = serde_json::from_str(&std::fs::read_to_string(path).expect("read scenario")).unwrap();
    let candidate = std::env::var("NEXUS_BTW_CANDIDATE").unwrap_or_else(|_| "A".into());
    for name in ["running", "short", "long", "error"] {
        snap(name, &scenario, &candidate, "1200x800", &out_dir, &format!("rune-{}-{name}", candidate.to_ascii_lowercase()));
    }
    if std::env::var("BTW_PHONE").is_ok() {
        snap("short", &scenario, &candidate, "390x844", &out_dir, &format!("rune-{}-phone", candidate.to_ascii_lowercase()));
    }
}
