//! Headless checks for the small parity sweep: the Manager context debug modal, the composer's
//! context tooltip, dictation's consent/download state, the voice model commands and provider
//! sign-in routing.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

type Log = Arc<Mutex<Vec<String>>>;

fn session() -> Value {
    json!({
        "id":"s1","project_id":"p1","title":"Sweep session","agent":"build","model":"m/one",
        "effort":"high","status":"idle","revision":3,"created":1.0,"updated":1.0,"archived":false,
        "tools":["read"],"disabled_tools":[]
    })
}

fn body_of(request: &str) -> String { request.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()).unwrap_or_default() }

fn answer(mut stream: TcpStream, log: Log, removable: bool) {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = stream.read(&mut buf).unwrap_or(0);
        if n == 0 { break; }
        raw.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&raw).to_string();
        if let Some(head) = text.split_once("\r\n\r\n") {
            let len = head.0.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
            if head.1.as_bytes().len() >= len { break; }
        }
    }
    let request = String::from_utf8_lossy(&raw).to_string();
    let method = request.split_whitespace().next().unwrap_or("GET").to_owned();
    let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let path_only = path.split('?').next().unwrap_or(&path).to_owned();
    let body = body_of(&request);
    log.lock().unwrap().push(if body.is_empty() { format!("{method} {path_only}") } else { format!("{method} {path_only} {body}") });
    if path_only == "/api/event" {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-sweep\"}\n\n");
        return;
    }
    let json = match (method.as_str(), path_only.as_str()) {
        ("GET", "/api/info") => r#"{"pid":4242,"home":"/tmp/nexus-rune-sweep/home","version":"0.10.0","api_version":{"major":1,"minor":7}}"#.into(),
        ("GET", "/api/snapshot") => serde_json::to_string(&json!({
            "watermark":{"generation":"log_sweep","head":1,"head_cursor":"log_sweep:1","floor":0},
            "projects":[{"id":"p1","name":"sweep","path":"/tmp/nexus-rune-sweep","position":0,"status":"current","created":1.0}],
            "sessions":[session()],"running":[],"approvals":[],"questions":[]
        })).unwrap(),
        ("GET", "/api/model") => r#"{"models":[{"ref":"m/one","name":"One","context":200000,"efforts":["low","high"],"input_cost":3.0,"output_cost":15.0,"cache_read_cost":0.3,"tiers":[100000,200000]}]}"#.into(),
        ("GET", "/api/config") => r#"{"values":{},"revision":"rev1"}"#.into(),
        ("GET", "/api/manager") => r#"{"enabled":true,"call":null}"#.into(),
        ("GET", "/api/manager/context") => r#"{"title":"Manager context","document":"EPISODE 1\nrecap: the hidden context"}"#.into(),
        ("GET", "/api/project/p1/worktrees") => r#"{"worktrees":[{"path":"/tmp/nexus-rune-sweep","branch":"main","main":true}]}"#.into(),
        ("GET", "/api/session/s1/open") => serde_json::to_string(&json!({
            "session": session(),
            "messages":[{"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"start"}]}],
            "messages_more":false,"turns":[{"id":"t","status":"completed","started":2.0,"finished":3.0,"start_seq":1}],"starting":null,
            "usage":{"since":2.0,"models":{"m/one":{"requests":2,"input":50000,"cached":10000,"output":5000,"reasoning":0}}}
        })).unwrap(),
        ("GET", "/api/session/s1/context") => r#"{"used":45000,"window":200000,"exact":true,"totals":{"input":50000,"cached":10000,"output":5000,"cost":{"total":0.198}}}"#.into(),
        ("GET", "/api/session/s1/input") => r#"{"inputs":[],"held":false}"#.into(),
        ("GET", "/api/session/s1/seen") => String::new(),
        ("GET", "/api/voice") => if removable {
            r#"{"stt":{"state":"ready","repo":"org/whisper","size":200000000},"tts":{"state":"absent","repo":"org/voice","size":100000000}}"#.into()
        } else {
            r#"{"stt":{"state":"absent","repo":"org/whisper","size":200000000},"tts":{"state":"absent","repo":"org/voice","size":100000000}}"#.into()
        },
        ("POST", "/api/voice/stt/download") => r#"{"state":"downloading","repo":"org/whisper","bytes_done":0,"bytes_total":200000000}"#.into(),
        ("DELETE", "/api/voice/stt") => r#"{"repo":"org/whisper","freed":200000000}"#.into(),
        ("GET", "/api/provider") => r#"[{"id":"copilot","label":"Copilot","connected":true,"verified":true,"methods":["device"]}]"#.into(),
        ("GET", "/api/services") => "{}".into(),
        ("GET", "/api/browser") => "{}".into(),
        _ => String::new(),
    };
    if json.is_empty() {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    } else {
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", json.len(), json);
    }
}

fn fake_core(removable: bool) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let seen = seen.clone();
            thread::spawn(move || answer(conn, seen, removable));
        }
    });
    (url, log)
}

struct Run { elements: Vec<Value>, log: Vec<String> }

impl Run {
    fn texts(&self) -> Vec<&str> { self.elements.iter().filter_map(|e| e.get("text").and_then(Value::as_str)).collect() }
    fn el(&self, key: &str) -> Option<&Value> { self.elements.iter().find(|e| e.get("key").and_then(Value::as_str) == Some(key)) }
    fn body_after(&self, prefix: &str) -> Option<&str> { self.log.iter().find_map(|l| l.strip_prefix(prefix)) }
}

fn run_client(name: &str, script: Option<&str>, at: &str) -> Run {
    let (url, log) = fake_core(name.starts_with("voice-remove"));
    let dir = std::env::temp_dir().join(format!("nexus-rune-sweep-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let tree = dir.join("tree.json");
    let snap = dir.join("shot.png");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
    cmd.args(["--realtime", "--at", at, "--size", "1200x800", "--snap"]).arg(&snap).arg("--tree").arg(&tree);
    if let Some(s) = script {
        let file = dir.join("script.json");
        std::fs::write(&file, s).unwrap();
        cmd.arg("--script").arg(file);
    }
    cmd.env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1");
    let output = cmd.output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(&snap, std::path::Path::new(&keep).join(format!("{name}.png")));
    }
    let value: Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).expect("tree is JSON");
    let elements = value["elements"].as_array().expect("elements").clone();
    let log = log.lock().unwrap().clone();
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements, log }
}

#[test]
fn manager_context_opens_cores_read_only_debug_text() {
    let script = r#"[{"t":1.2,"type":"key","name":"p","cmd":true,"shift":true},{"t":1.4,"type":"type","text":"Manager context"},{"t":2.6,"type":"key","name":"Enter"}]"#;
    let r = run_client("manager-context", Some(script), "3.0");
    assert!(r.log.iter().any(|l| l == "GET /api/manager/context"), "{:?}", r.log);
    assert_eq!(r.el("manager-context-text").and_then(|e| e["text"].as_str()), Some("EPISODE 1\nrecap: the hidden context"));
    assert!(r.texts().contains(&"Manager context"), "{:?}", r.texts());
}

#[test]
fn the_composer_meter_explains_context_tiers_totals_and_cost_on_click() {
    let probe = run_client("meter-probe", None, "2.2");
    let meter = probe.el("composer-meter").expect("composer meter");
    let rect = meter["rect"].as_array().expect("rect");
    let x = rect[0].as_f64().unwrap() + rect[2].as_f64().unwrap() / 2.0;
    let y = rect[1].as_f64().unwrap() + rect[3].as_f64().unwrap() / 2.0;
    let script = format!(r#"[{{"t":1.4,"type":"move","x":{x},"y":{y}}}]"#);
    let r = run_client("meter-hover", Some(&script), "2.8");
    assert!(r.el("context-meter-content").is_none(), "hover opened the popover");
    let script = r#"[{"t":1.4,"type":"tap","key":"composer-meter"}]"#;
    let r = run_client("meter-click", Some(script), "2.8");
    let texts = r.texts().join("\n");
    for want in ["45.0K / 200K · 23%", "45.0% at 100K", "Provider usage", "Session: 50.0K in (10.0K cached)", "20.0%", "$0.20", "More"] {
        assert!(texts.contains(want), "missing {want:?} in {texts:?}");
    }
}

#[test]
fn dictation_without_a_speech_model_asks_for_download_consent() {
    let script = r#"[{"t":1.2,"type":"tap","key":"mic"}]"#;
    let r = run_client("dictation-consent", Some(script), "2.8");
    assert!(r.log.iter().any(|l| l == "GET /api/voice"), "{:?}", r.log);
    assert!(r.texts().contains(&"Speech model download consent is required."), "{:?}", r.texts());
    assert!(r.texts().contains(&"Download speech recognition model?"), "{:?}", r.texts());
    let body = r.texts().join("\n");
    assert!(body.contains("Repo: org/whisper") && body.contains("200 MB"), "{:?}", r.texts());
}

#[test]
fn confirming_the_speech_model_download_posts_to_core() {
    let script = r#"[{"t":1.2,"type":"tap","key":"mic"},{"t":2.4,"type":"key","name":"Enter"}]"#;
    let r = run_client("dictation-download", Some(script), "3.6");
    assert!(r.log.iter().any(|l| l == "POST /api/voice/stt/download {}"), "{:?}", r.log);
    assert!(r.texts().iter().any(|t| t.contains("Downloading org/whisper from Hugging Face…")), "{:?}", r.texts());
}

#[test]
fn the_voice_download_and_remove_commands_confirm_and_call_core() {
    let download = r#"[{"t":1.2,"type":"key","name":"p","cmd":true,"shift":true},{"t":1.4,"type":"type","text":"Download speech-to-text model"},{"t":2.6,"type":"key","name":"Enter"},{"t":4.0,"type":"key","name":"Enter"}]"#;
    let r = run_client("voice-download", Some(download), "4.8");
    assert!(r.log.iter().any(|l| l == "POST /api/voice/stt/download {}"), "log={:?} texts={:?}", r.log, r.texts());
    assert!(r.texts().iter().any(|t| t.contains("Hugging Face")), "{:?}", r.texts());

    let remove = r#"[{"t":1.2,"type":"key","name":"p","cmd":true,"shift":true},{"t":1.4,"type":"type","text":"Remove speech-to-text model"},{"t":2.6,"type":"key","name":"Enter"},{"t":4.0,"type":"key","name":"Enter"}]"#;
    let r = run_client("voice-remove", Some(remove), "4.8");
    assert!(r.log.iter().any(|l| l == "DELETE /api/voice/stt"), "{:?}", r.log);
}

#[test]
fn sign_in_opens_the_providers_settings_page() {
    let script = r#"[{"t":1.2,"type":"key","name":"p","cmd":true,"shift":true},{"t":1.4,"type":"type","text":"Sign in to a provider"},{"t":2.6,"type":"key","name":"Enter"}]"#;
    let r = run_client("sign-in", Some(script), "3.6");
    assert!(r.texts().contains(&"Model catalog") && r.texts().contains(&"models.dev"), "{:?}", r.texts());
    assert!(r.texts().contains(&"Copilot"), "{:?}", r.texts());
}

#[test]
fn voice_download_body_is_empty_json() {
    let script = r#"[{"t":1.2,"type":"key","name":"p","cmd":true,"shift":true},{"t":1.4,"type":"type","text":"Download text-to-speech model"},{"t":2.6,"type":"key","name":"Enter"},{"t":4.0,"type":"key","name":"Enter"}]"#;
    let r = run_client("voice-tts", Some(script), "4.8");
    assert_eq!(r.body_after("POST /api/voice/tts/download "), Some("{}"));
}
