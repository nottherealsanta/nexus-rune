//! Context meter against an isolated fake Core.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Session","agent":"build","model":"copilot/gpt-6","status":"idle","revision":1,"created":1700000000.0,"updated":1700000000.0}"#;
const SESSION2: &str = r#"{"id":"s2","project_id":"p1","title":"Second session","agent":"build","model":"copilot/gpt-6","status":"idle","revision":1,"created":1700000000.0,"updated":1700000000.0}"#;
const CONTEXT: &str = r#"{"used":11000,"window":1000000,"exact":false,"parts":{"instructions":1400,"instruction_file":500,"tools":3000,"skills":200,"mcp":100,"messages":5800},"stats":{"turns":4,"tool_calls":11,"requests":12,"created":1700000000,"usage_since":1700001000},"totals":{"input":10000,"cached":3000,"output":1000,"reasoning":50,"cost":{"total":0.04}}}"#;

fn core(session: bool, slow: bool) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    thread::spawn(move || for stream in listener.incoming().flatten() {
        let seen = seen.clone();
        thread::spawn(move || {
            let mut stream = stream;
            let mut buf = [0u8; 16384];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
            let first_breakdown = {
                let mut log = seen.lock().unwrap();
                let first = !log.iter().any(|p| p == "/api/session/s1/context?summary=1&breakdown=1");
                log.push(path.to_owned());
                first
            };
            if slow && path == "/api/session/s1/context?summary=1&breakdown=1" && first_breakdown {
                thread::sleep(std::time::Duration::from_secs(2));
            }
            let bare = path.split('?').next().unwrap_or(path);
            let body = match bare {
                "/api/info" => r#"{"version":"0.10.0","api_version":{"major":1,"minor":7}}"#.to_owned(),
                "/api/snapshot" => format!(r#"{{"watermark":{{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}},"projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}}],"sessions":[{}],"running":[],"approvals":[],"questions":[]}}"#, if session { format!("{SESSION},{SESSION2}") } else { String::new() }),
                "/api/model" => r#"{"models":[{"ref":"copilot/gpt-6","name":"GPT-6","context":1000000}]}"#.into(),
                "/api/config" => r#"{"values":{},"revision":"rev1"}"#.into(),
                "/api/manager" => r#"{"enabled":false}"#.into(),
                "/api/session/s1/open" => format!(r#"{{"session":{SESSION},"messages":[],"messages_more":false,"turns":[],"starting":null}}"#),
                "/api/session/s2/open" => format!(r#"{{"session":{SESSION2},"messages":[],"messages_more":false,"turns":[],"starting":null}}"#),
                "/api/session/s1/context" if slow && path.contains("breakdown=1") && !first_breakdown => CONTEXT.replace("11000", "33000"),
                "/api/session/s1/context" => CONTEXT.into(),
                "/api/session/s2/context" => CONTEXT.replace("11000", "22000"),
                "/api/draft/context" => r#"{"used":11000,"window":1000000,"parts":{"instructions":1400,"instruction_file":500,"tools":3000}}"#.into(),
                "/api/session/s1/input" => r#"{"inputs":[],"held":false}"#.into(),
                "/api/event" => { let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"test\"}\n\n"); return; },
                _ => "{}".into(),
            };
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
        });
    });
    (url, log)
}

fn run(name: &str, script: &str, session: bool) -> (Vec<String>, Vec<String>) {
    let (url, log) = core(session, name == "stale");
    let dir = std::env::temp_dir().join(format!("ctx-meter-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tree = dir.join("tree.json");
    let script_file = dir.join("script.json");
    std::fs::write(&script_file, script).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
    cmd.args(["--realtime", "--at", "4", "--size", if name == "short" { "1200x480" } else { "1200x800" }, "--theme", "light", "--tree"]).arg(&tree)
        .arg("--snap").arg(dir.join("shot.png")).arg("--script").arg(script_file)
        .env("NEXUS_URL", url).env("NEXUS10_HOME", &dir);
    if session { cmd.env("NEXUS_RUNE_SESSION", "s1"); } else { cmd.env_remove("NEXUS_RUNE_SESSION"); }
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    if name == "open" { std::fs::copy(dir.join("shot.png"), "/tmp/ctx-popover-rune.png").unwrap(); }
    let tree: serde_json::Value = serde_json::from_slice(&std::fs::read(tree).unwrap()).unwrap();
    if name == "open" || name == "short" {
        let rect = |key: &str| -> Vec<f64> {
            tree["elements"].as_array().unwrap().iter().find(|e| e["key"] == key)
                .unwrap_or_else(|| panic!("missing {key}"))["rect"].as_array().unwrap().iter().map(|n| n.as_f64().unwrap()).collect()
        };
        let card = rect("composer-card");
        let panel = rect("context-meter-content");
        let gap = card[1] - panel[1] - panel[3];
        assert!((6.0..=8.0).contains(&gap), "gap {gap}: card {card:?}, panel {panel:?}");
        assert!(((card[0] + card[2]) - (panel[0] + panel[2])).abs() < 1.0, "card {card:?}, panel {panel:?}");
        if name == "short" {
            let scroll = rect("context-meter-scroll");
            assert!(scroll[3] < 484.0, "scroll area was not capped: {scroll:?}");
            let footer = tree["elements"].as_array().unwrap().iter().find(|e| e["text"] == "Breakdown is estimated").unwrap();
            let y = footer["rect"][1].as_f64().unwrap();
            assert!(y >= scroll[1] && y < scroll[1] + scroll[3], "footer did not scroll into view: {footer:?}, viewport {scroll:?}");
        }
    }
    let texts = tree["elements"].as_array().unwrap().iter().filter_map(|e| e["text"].as_str().map(str::to_owned)).collect();
    let requests = log.lock().unwrap().clone();
    (texts, requests)
}

#[test]
fn short_window_caps_the_scrollable_popover_above_the_composer() {
    run("short", r#"[{"t":1.5,"type":"tap","key":"composer-meter"},{"t":2.5,"type":"scroll","x":1000,"y":180,"dy":-900,"dur":0.2}]"#, true);
}

#[test]
fn opens_and_closes() {
    let (texts, log) = run("open", r#"[{"t":1.5,"type":"tap","key":"composer-meter"}]"#, true);
    assert!(log.iter().any(|p| p == "/api/session/s1/context?summary=1&breakdown=1"), "{log:?}");
    let mut last = 0;
    for expected in ["Context", "Breakdown", "System prompt", "AGENTS.md", "Tools", "Skills", "MCP", "Messages", "Session", "Started", "Turns", "Tool calls", "Requests", "Usage", "Input", "Cached", "Output", "Reasoning", "Cost", "Breakdown is estimated"] {
        let i = texts.iter().enumerate().skip(last).find(|(_, t)| *t == expected).map(|(i, _)| i).unwrap_or_else(|| panic!("missing {expected}: {texts:?}"));
        last = i + 1;
    }
    for (name, action) in [("esc", r#"{"t":2.5,"type":"key","name":"Escape"}"#), ("again", r#"{"t":2.5,"type":"tap","key":"composer-meter"}"#), ("outside", r#"{"t":2.5,"type":"tap","key":"composer"}"#)] {
        let script = format!(r#"[{{"t":1.5,"type":"tap","key":"composer-meter"}},{action}]"#);
        let (texts, _) = run(name, &script, true);
        assert!(!texts.iter().any(|t| t == "Breakdown is estimated"), "{name}: {texts:?}");
    }
}

#[test]
fn draft_breakdown_omits_session_and_usage() {
    let (texts, _) = run("draft", r#"[{"t":1.5,"type":"tap","key":"composer-meter"}]"#, false);
    assert!(texts.iter().any(|t| t == "Breakdown is estimated"), "{texts:?}");
    assert!(!texts.iter().any(|t| t == "Tool calls"), "{texts:?}");
    assert!(!texts.iter().any(|t| t == "Messages"), "{texts:?}");
}

#[test]
fn switching_sessions_closes_and_reopens_with_the_new_reading() {
    let (texts, log) = run("switch", r#"[{"t":1.5,"type":"tap","key":"composer-meter"},{"t":2.0,"type":"tap","key":"s2"},{"t":2.3,"type":"tap","key":"s2"},{"t":3.0,"type":"tap","key":"composer-meter"}]"#, true);
    assert!(log.iter().any(|p| p == "/api/session/s2/context?summary=1&breakdown=1"), "{log:?}");
    assert!(texts.iter().any(|t| t.contains("~22.0K /")), "{texts:?}");
}

#[test]
fn late_breakdown_cannot_overwrite_a_newer_open() {
    let (texts, log) = run("stale", r#"[{"t":1.0,"type":"tap","key":"composer-meter"},{"t":1.4,"type":"tap","key":"composer-meter"},{"t":1.8,"type":"tap","key":"composer-meter"}]"#, true);
    assert_eq!(log.iter().filter(|p| *p == "/api/session/s1/context?summary=1&breakdown=1").count(), 2, "{log:?}");
    assert!(texts.iter().any(|t| t.contains("~33.0K /")), "{texts:?}");
}
