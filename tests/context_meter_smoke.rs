//! Context meter against an isolated fake Core.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Session","agent":"build","model":"copilot/gpt-6","status":"idle","revision":1,"created":1700000000.0,"updated":1700000000.0}"#;
const SESSION2: &str = r#"{"id":"s2","project_id":"p1","title":"Second session","agent":"build","model":"copilot/gpt-6","status":"idle","revision":1,"created":1700000000.0,"updated":1700000000.0}"#;
fn fixture() -> serde_json::Value {
    serde_json::from_str(nexus_interface::scenarios::get("session-details").unwrap()).unwrap()
}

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
                "/api/snapshot" => {
                    let mut sessions = Vec::<serde_json::Value>::new();
                    if session {
                        sessions.extend([SESSION, SESSION2].map(|s| serde_json::from_str(s).unwrap()));
                        for mut child in fixture()["children"].as_array().unwrap().clone() {
                            child["parent_id"] = "s1".into();
                            child["project_id"] = "p1".into();
                            sessions.push(child);
                        }
                    }
                    format!(r#"{{"watermark":{{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}},"projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}}],"sessions":{},"running":[],"approvals":[],"questions":[]}}"#, serde_json::json!(sessions))
                },
                "/api/model" => serde_json::json!({"models":[fixture()["model"]]}).to_string(),
                "/api/config" => r#"{"values":{},"revision":"rev1"}"#.into(),
                "/api/manager" => r#"{"enabled":false}"#.into(),
                "/api/session/s1/open" => format!(r#"{{"session":{SESSION},"messages":[],"messages_more":false,"turns":[],"starting":null}}"#),
                "/api/session/s2/open" => format!(r#"{{"session":{SESSION2},"messages":[],"messages_more":false,"turns":[],"starting":null}}"#),
                "/api/session/s1/context" if slow && path.contains("breakdown=1") && first_breakdown => fixture()["context"].to_string().replace("3.46", "0.04"),
                "/api/session/s1/context" => fixture()["context"].to_string(),
                "/api/session/s2/context" => fixture()["context"].to_string().replace("45000", "22000").replace("3.46", "1.25"),
                "/api/session/s1/subagent-usage" => fixture()["subagent_usage"].to_string(),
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
    let size = if name == "details" { "1200x1160" } else { "1200x800" };
    cmd.args(["--realtime", "--at", "4", "--size", size, "--theme", "light", "--tree"]).arg(&tree)
        .arg("--snap").arg(dir.join("shot.png")).arg("--script").arg(script_file)
        .env("NEXUS_URL", url).env("NEXUS10_HOME", &dir);
    if session { cmd.env("NEXUS_RUNE_SESSION", "s1"); } else { cmd.env_remove("NEXUS_RUNE_SESSION"); }
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    if let Some(out) = std::env::var_os("NEXUS_DETAILS_SCREENSHOTS") {
        std::fs::copy(dir.join("shot.png"), std::path::Path::new(&out).join(format!("rune-{name}.png"))).unwrap();
    }
    let tree: serde_json::Value = serde_json::from_slice(&std::fs::read(tree).unwrap()).unwrap();
    if name == "open" {
        let rect = |key: &str| -> Vec<f64> {
            tree["elements"].as_array().unwrap().iter().find(|e| e["key"] == key)
                .unwrap_or_else(|| panic!("missing {key}"))["rect"].as_array().unwrap().iter().map(|n| n.as_f64().unwrap()).collect()
        };
        let card = rect("composer-card");
        let panel = rect("context-meter-content");
        let gap = card[1] - panel[1] - panel[3];
        assert!((6.0..=8.0).contains(&gap), "gap {gap}: card {card:?}, panel {panel:?}");
        assert!(((card[0] + card[2]) - (panel[0] + panel[2])).abs() < 1.0, "card {card:?}, panel {panel:?}");
        assert!(panel[3] < 300.0, "quick popover is too tall: {panel:?}");
    }
    if name == "details" {
        let copy = tree["elements"].as_array().unwrap().iter().find(|e| e["key"] == "copy-session-id").expect("session ID copy icon");
        assert_eq!(copy["help"], "Copy session id");
    }
    let texts = tree["elements"].as_array().unwrap().iter().filter_map(|e| e["text"].as_str().map(str::to_owned)).collect();
    let requests = log.lock().unwrap().clone();
    (texts, requests)
}

const METER: &str = r#"{"t":1.0,"type":"tap","key":"composer-meter","wait_s":5}"#;
const MORE: &str = r#"{"t":1.5,"type":"tap","key":"context-more","wait_s":5}"#;

#[test]
fn quick_context_only_loads_details_on_more() {
    let (texts, log) = run("open", &format!("[{METER}]"), true);
    assert!(texts.iter().any(|t| t == "More"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "45.0K / 200K · 23%"), "{texts:?}");
    for expected in ["Price tiers: 56.2% at 80.0K", "Provider usage", "Remaining", "155K", "Cached input", "89.2%", "$3.46", "Input $1.25 · cached $1.85 · output $0.36"] {
        assert!(texts.iter().any(|t| t == expected), "missing {expected}: {texts:?}");
    }
    assert!(texts.iter().any(|t| t.starts_with("Session: 650K in (580K cached)")), "{texts:?}");
    assert!(!texts.iter().any(|t| t == "Breakdown"));
    assert!(!log.iter().any(|p| p.ends_with("breakdown=1")), "{log:?}");

    let (texts, log) = run("details", &format!("[{METER},{MORE}]"), true);
    assert!(log.iter().any(|p| p == "/api/session/s1/context?summary=1&breakdown=1"), "{log:?}");
    for expected in ["Context", "Subagents", "Context window", "Breakdown", "System prompt", "AGENTS.md", "Tool definitions", "Skills", "MCP", "Conversation", "Tool calls & results", "Session", "Started", "Turns", "Tool calls", "Requests", "Usage", "Input", "Cached", "Output", "Reasoning", "Cost", "$3.46"] {
        assert!(texts.iter().any(|t| t == expected), "missing {expected}: {texts:?}");
    }
    assert!(!texts.iter().any(|t| t == "More"));
    assert!(!texts.iter().any(|t| t == "Copy"));
    assert!(!texts.iter().any(|t| t == "Conversation & tools"));
    assert!(texts.iter().any(|t| t == "89.2%"));
    assert!(texts.iter().any(|t| t == "39.0K"));
    assert!(!texts.iter().any(|t| t == "~39.0K" || t == "Estimated context"));
}

#[test]
fn subagents_tab_lists_the_viewed_sessions_children() {
    let (texts, log) = run("subagents", &format!(r#"[{METER},{MORE},{{"t":2.5,"type":"tap","key":"details-tab-subagents"}}]"#), true);
    assert!(log.iter().any(|p| p == "/api/session/s1/subagent-usage"), "{log:?}");
    for expected in ["2 total", "Background research", "Review findings", "scout · mock/fast"] {
        assert!(texts.iter().any(|t| t.starts_with(expected)), "missing {expected}: {texts:?}");
    }
    for expected in ["Last context", "34.4K / 200K · 17%", "Tool calls", "15", "0", "Est. cost", "$0.0042", "Not reported"] {
        assert!(texts.iter().any(|t| t == expected), "missing {expected}: {texts:?}");
    }
    assert!(!texts.iter().any(|t| t == "Breakdown"));
}

#[test]
fn draft_breakdown_omits_session_and_usage() {
    let (texts, _) = run("draft", &format!("[{METER},{MORE}]"), false);
    assert!(texts.iter().any(|t| t == "Breakdown"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Estimated context"), "{texts:?}");
    for count in ["11.0K", "989K", "1.4K"] {
        assert!(texts.iter().any(|t| t == count), "missing {count}: {texts:?}");
        assert!(!texts.iter().any(|t| t == &format!("~{count}")), "{texts:?}");
    }
    assert!(!texts.iter().any(|t| t == "Tool calls"));
    assert!(!texts.iter().any(|t| t == "Conversation" || t == "Tool calls & results"));
}

#[test]
fn switching_sessions_refreshes_the_open_sidebar() {
    let (texts, log) = run("switch", &format!(r#"[{METER},{MORE},{{"t":2.4,"type":"tap","key":"s2"}}]"#), true);
    assert!(log.iter().any(|p| p == "/api/session/s2/context?summary=1&breakdown=1"), "{log:?}");
    assert!(texts.iter().any(|t| t == "$1.25"), "{texts:?}");
    assert!(!texts.iter().any(|t| t == "$3.46"));
}

#[test]
fn late_breakdown_cannot_overwrite_a_newer_open() {
    let (texts, log) = run("stale", &format!(r#"[{METER},{MORE},{{"t":2.0,"type":"tap","key":"details-tab-context"}}]"#), true);
    assert_eq!(log.iter().filter(|p| *p == "/api/session/s1/context?summary=1&breakdown=1").count(), 2, "{log:?}");
    assert!(texts.iter().any(|t| t == "$3.46"), "{texts:?}");
    assert!(!texts.iter().any(|t| t == "$0.04"));
}
