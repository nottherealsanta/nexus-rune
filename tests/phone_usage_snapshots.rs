//! The phone's Usage row and page from a fake Core. Run with `NEXUS_RUNE_SNAP_DIR` to keep the PNGs.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::thread;

use serde_json::{Value, json};

fn usage(fixture: &str) -> Value {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let window = |label: &str, used: f64, resets: f64, period: f64| json!({"label": label, "used_percent": used, "resets_at": now + resets, "period_seconds": period, "kind": "weekly"});
    if fixture == "empty" { return json!({"fetched": now - 30.0, "providers": []}); }
    json!({"fetched": now - 120.0, "providers": [
        {"id": "claude", "base": "claude", "label": "Claude", "plan": "Max", "dashboard_url": "https://claude.ai/settings/usage",
         "windows": [window("5-hour session", 36.0, 11_000.0, 18_000.0), window("Weekly (all models)", 62.0, 345_600.0, 604_800.0)],
         "reset_credits": {"available": 2, "expires_at": [now + 280_000.0]}},
        {"id": "claude-2", "base": "claude", "label": "Claude 2", "plan": "Pro", "windows": [window("Weekly (all models)", 93.0, 400_000.0, 604_800.0)]},
        {"id": "openai", "label": "OpenAI", "windows": [], "notes": ["No plan limits; token usage is in the session totals."]},
        {"id": "opencode", "label": "OpenCode Go", "windows": []},
        {"id": "grok", "label": "xAI", "plan": "SuperGrok", "windows": [], "error": "request timed out"}
    ]})
}

fn run(name: &str, size: &str, theme: &str, scale: &str, fixture: &'static str, keys: &[&str], scroll: f32) -> Vec<Value> {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || for conn in listener.incoming().flatten() {
        thread::spawn(move || {
            let mut stream = conn;
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).into_owned();
            let mut words = request.split_whitespace();
            let (method, path) = (words.next().unwrap_or("GET"), words.next().unwrap_or("/").split('?').next().unwrap().to_owned());
            if path == "/api/event" {
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"s\"}\n\n");
                while stream.write_all(b": keepalive\n\n").is_ok() { thread::sleep(std::time::Duration::from_millis(200)); }
                return;
            }
            let body = match (method, path.as_str()) {
                ("GET", "/api/usage") => Some(usage(fixture).to_string()),
                ("GET", "/api/info") => Some(r#"{"pid":1,"home":"~/.nexus","version":"0.10.0","api_version":{"major":1,"minor":8}}"#.into()),
                ("GET", "/api/snapshot") => Some(r#"{"watermark":{"generation":"g","head":1,"head_cursor":"g:1","floor":0},"projects":[],"sessions":[],"running":[],"approvals":[],"questions":[]}"#.into()),
                ("GET", "/api/config") => Some(r#"{"values":{},"revision":"r"}"#.into()),
                ("GET", "/api/model") => Some(r#"{"models":[]}"#.into()),
                _ => None,
            };
            let _ = match body {
                Some(b) => write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{b}", b.len()),
                None => stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"),
            };
        });
    });
    let dir = std::env::temp_dir().join(format!("nexus-rune-usage-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let (tree, snap, script) = (dir.join("tree.json"), dir.join("shot.png"), dir.join("script.json"));
    let mut steps: Vec<Value> = keys.iter().enumerate().map(|(i, k)| json!({"t": 1.0 + 0.7 * i as f64, "type": "tap", "key": k})).collect();
    if scroll > 0.0 { steps.push(json!({"t": 3.6, "type": "scroll", "x": 195, "y": 400, "dy": -scroll, "dur": 0.2})); }
    std::fs::write(&script, Value::Array(steps).to_string()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", "4.6", "--size", size, "--theme", theme, "--snap"]).arg(&snap).arg("--tree").arg(&tree)
        .arg("--script").arg(&script)
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_TEXT_SCALE", scale).env_remove("NEXUS_RUNE_SESSION")
        .output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {}", String::from_utf8_lossy(&output.stderr));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        std::fs::create_dir_all(&keep).unwrap();
        std::fs::copy(&snap, std::path::Path::new(&keep).join(format!("{name}.png"))).unwrap();
    }
    let value: Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree")).expect("json");
    let _ = std::fs::remove_dir_all(&dir);
    value["elements"].as_array().cloned().unwrap_or_default()
}

#[test]
fn phone_usage_snapshots() {
    // The first tap only ends the splash at some sizes.
    let settings = ["Settings", "Settings"];
    let page = ["Settings", "usage"];
    for (suffix, size, theme, scale) in [("390-dark", "390x844", "dark", "1"), ("390-light", "390x844", "light", "1"), ("320", "320x568", "dark", "1"), ("xl", "390x844", "light", "1.3")] {
        for (screen, fixture, keys) in [("row", "full", &settings[..]), ("page", "full", &page[..]), ("error", "full", &["Settings", "usage", "usage-refresh"][..]), ("empty", "empty", &page[..])] {
            let name = format!("usage-{screen}-{suffix}");
            let els = run(&name, size, theme, scale, fixture, keys, 0.0);
            let key = if screen == "row" { "usage" } else { "usage-page" };
            assert!(els.iter().any(|e| e["key"] == key), "{name}");
        }
        run(&format!("usage-page-end-{suffix}"), size, theme, scale, "full", &page, 2000.0);
    }
}
