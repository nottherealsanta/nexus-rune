//! Phone revamp snapshots (plan 24/05): every audited phone screen at 390x844 and 430x932, light and dark,
//! plus the desktop equivalents, from one deterministic fake Core. Run with `NEXUS_RUNE_SNAP_DIR` to keep
//! the PNGs.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

type Log = Arc<Mutex<Vec<String>>>;

const SESSIONS: &str = r#"[
  {"id":"s1","project_id":"p1","title":"Phone session","agent":"build","model":"copilot/gpt-6-luna","effort":"medium","status":"idle","revision":1,"created":1.0,"updated":50.0,"last_user_message_at":40.0,"archived":false,"directory":"/tmp/nexus-rune-phone"},
  {"id":"s2","project_id":"p1","title":"Scout child","agent":"scout","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":41.0,"updated":49.0,"archived":false,"parent_id":"s1","parent_call_id":"call1","directory":"/tmp/nexus-rune-phone"},
  {"id":"s3","project_id":"p1","title":"Needs approval","agent":"build","model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":2.0,"updated":60.0,"last_user_message_at":55.0,"archived":false,"directory":"/tmp/nexus-rune-phone"},
  {"id":"s4","project_id":"p1","title":"Still running","agent":"build","model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":3.0,"updated":30.0,"last_user_message_at":30.0,"archived":false,"directory":"/tmp/nexus-rune-phone"}
]"#;

fn serve(path: &str, thinking: bool) -> Option<String> {
    let path = path.split('?').next().unwrap_or(path);
    Some(match path {
        "/api/info" => r#"{"pid":4242,"home":"/tmp/nexus-rune-phone/home","version":"0.10.0","api_version":{"major":1,"minor":7}}"#.into(),
        "/api/snapshot" => format!(
            r#"{{"watermark":{{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-phone","position":0,"status":"current","created":1.0}}],
                "sessions":{SESSIONS},"running":["s3","s4"],
                "approvals":[{{"id":"per1","session_id":"s3","tool":"bash","args":{{"command":"rm -rf build"}},"grantable":true}}],"questions":[]}}"#
        ),
        "/api/model" => r#"{"models":[]}"#.into(),
        "/api/config" => r#"{"values":{},"revision":"rev1"}"#.into(),
        "/api/services" | "/api/browser" => "{}".into(),
        "/api/manager" if thinking => r#"{"enabled":true,"session_id":"mgr1","consent":{"provider":"copilot","version":"v2","required":false,"accepted_at":1.0,"notice":""},"live_consent":{"provider":"codex","version":"v1","required":false,"accepted_at":1.0,"notice":""},"call":null}"#.into(),
        "/api/manager" => r#"{"enabled":true,"session_id":"mgr1","consent":{"provider":"copilot","version":"v2","required":false,"accepted_at":1.0,"notice":""},"live_consent":{"provider":"codex","version":"v1","required":false,"accepted_at":1.0,"notice":""},"call":null}"#.into(),
        "/api/manager/start" => r#"{"call_id":"call1","holder":"rune","mode":"live"}"#.into(),
        "/api/manager/say" => "{}".into(),
        "/api/manager/live/start" => "{}".into(),
        "/api/manager/live/stop" | "/api/manager/stop" | "/api/manager/cancel" => String::new(),
        "/api/session/s1/open" => r#"{"session":{"id":"s1","project_id":"p1","title":"Phone session","agent":"build","model":"copilot/gpt-6-luna","effort":"medium","status":"idle","revision":1,"created":1.0,"updated":50.0,"archived":false},
            "messages":[
              {"id":"u1","seq":1,"role":"user","created":40.0,"parts":[{"type":"text","text":"scan the repo"}]},
              {"id":"a1","seq":2,"role":"assistant","created":41.0,"parts":[
                {"type":"reasoning","summary":"thinking about it"},
                {"type":"tool_call","id":"t1","name":"read","arguments":"{\"path\":\"README.md\"}"},
                {"type":"tool_call","id":"t2","name":"bash","arguments":"{\"command\":\"ls\"}"},
                {"type":"tool_call","id":"call1","name":"session","arguments":"{\"agent\":\"scout\",\"prompt\":\"Scan the repo\"}"}]},
              {"id":"r1","seq":3,"role":"tool","created":42.0,"parts":[
                {"type":"tool_result","call_id":"t1","output":"x","is_error":false},
                {"type":"tool_result","call_id":"t2","output":"y","is_error":false},
                {"type":"tool_result","call_id":"call1","output":"all done","is_error":false}]},
              {"id":"a2","seq":4,"role":"assistant","created":50.0,"parts":[{"type":"text","text":"phone reply\n\n```rust\nfn main() {}\n```"}]}
            ],"messages_more":false,"turns":[],"starting":null}"#.into(),
        "/api/session/s3/open" => r#"{"session":{"id":"s3","project_id":"p1","title":"Needs approval","agent":"build","model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":2.0,"updated":60.0,"last_user_message_at":55.0,"archived":false},"messages":[],"messages_more":false,"turns":[],"starting":null}"#.into(),
        "/api/session/s1/context" => r#"{"used":134000,"window":1050000}"#.into(),
        "/api/session/s3/context" => r#"{"used":0,"window":0}"#.into(),
        "/api/session/s1/input" | "/api/session/s3/input" => r#"{"inputs":[],"held":false}"#.into(),
        "/api/session/s1/seen" | "/api/session/s3/seen" => String::new(),
        _ => return None,
    })
}

/// Plan 25/18 variants of the fake Core: one approval per case, or ten running sessions beside the waiting one.
fn variant(path: &str, body: String, fixture: &str) -> String {
    if fixture.is_empty() || path.split('?').next() != Some("/api/snapshot") { return body; }
    let mut v: Value = serde_json::from_str(&body).expect("snapshot json");
    let reason = "Clean the generated files";
    let approval = |args: Value, tool: &str, reason: Option<&str>| {
        let mut a = json!({"id":"per1","session_id":"s3","tool":tool,"args":args,"grantable":true});
        if let Some(r) = reason { a["reason"] = json!(r); }
        json!([a])
    };
    match fixture {
        "captions" => {}
        "multiline-a" => v["approvals"] = approval(json!({"command":"cd web\nrm -rf build dist\nnpm ci\nnpm run build\nnpm test\nnpm run lint\ngit status --short\ngit diff --stat\necho done"}), "bash", Some(reason)),
        "multiline-b" => v["approvals"] = approval(json!({"command":"cd web\nrm -rf ~/Documents"}), "bash", Some(reason)),
        "longline" => v["approvals"] = approval(json!({"command":"find . -type f \\( -name '*.o' -o -name '*.rlib' -o -name '*.rmeta' \\) -newer Cargo.lock -not -path './vendor/*' -print0 | xargs -0 rm -f && cargo build --release --locked --target aarch64-apple-ios --features device,push && du -sh target/aarch64-apple-ios/release"}), "bash", None),
        "patch" => v["approvals"] = approval(json!({"patch":"*** Begin Patch\n*** Update File: src/phone_ui.rs\n@@\n-    let gap = 8.0;\n+    let gap = 12.0;\n*** Delete File: src/legacy/phone_drawer.rs\n*** End Patch"}), "patch", None),
        "ten" => {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
            v["projects"][0]["name"] = json!("nexus-prime-release-engineering-and-device-qualification");
            let sessions = v["sessions"].as_array_mut().unwrap();
            sessions.retain(|s| s["id"] != "s4");
            for s in sessions.iter_mut() {
                let ago = if s["id"] == "s3" { 130.0 } else { 86_400.0 };
                s["updated"] = json!(now - ago);
                s["last_user_message_at"] = json!(now - ago);
            }
            let mut running = vec![json!("s3")];
            for i in 0..10 {
                let id = format!("r{i}");
                let title = if i == 1 { "Investigate why the release build of the phone client stalls".to_owned() } else { format!("Running task {}", i + 1) };
                let at = now - if i % 2 == 0 { 120.0 } else { 86_400.0 };
                sessions.push(json!({"id":id,"project_id":"p1","title":title,"agent":"build","model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":3.0,"updated":at,"last_user_message_at":at,"archived":false,"directory":"/tmp/nexus-rune-phone"}));
                running.push(json!(id));
            }
            v["running"] = Value::Array(running);
        }
        other => panic!("unknown fixture {other}"),
    }
    v.to_string()
}

fn answer(mut stream: TcpStream, log: Log, thinking: bool, fixture: &str) {
    let mut raw = Vec::new();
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
    raw.extend_from_slice(&data);
    let request = String::from_utf8_lossy(&raw).to_owned();
    let method = request.split_whitespace().next().unwrap_or("GET");
    let path = request.split_whitespace().nth(1).unwrap_or("/");
    let path_only = path.split('?').next().unwrap_or(path);
    log.lock().unwrap().push(format!("{method} {path}"));
    if path_only == "/api/event" {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-smoke\"}\n\n");
        let _ = stream.flush();
        if fixture == "captions" {
            // Captions count only for the client's own call, so send them after its typed message.
            while !log.lock().unwrap().iter().any(|l| l.starts_with("POST /api/manager/say")) { thread::sleep(std::time::Duration::from_millis(50)); }
            thread::sleep(std::time::Duration::from_millis(150));
            for (seq, role, text) in [(2, "user", "What is waiting on me?"), (3, "manager", "One session needs you: Needs approval wants to run a command. Nothing else is blocked.")] {
                let ev = json!({"seq": seq, "time": 3.0, "type": "manager.caption", "session_id": "mgr1", "data": {"call_id":"call1","role":role,"text":text}});
                let _ = write!(stream, "event: manager.caption\ndata: {ev}\n\n");
            }
            let _ = stream.flush();
        }
        if thinking {
            for _ in 0..80 {
                thread::sleep(std::time::Duration::from_millis(150));
                let ev = json!({"seq": 2, "time": 3.0, "type": "manager.state", "session_id": "mgr1",
                    "data": {"call_id":"call1","active":true,"phase":"thinking","working":true}});
                if write!(stream, "event: manager.state\ndata: {ev}\n\n").is_err() { return; }
                let _ = stream.flush();
            }
        }
        while stream.write_all(b": keepalive\n\n").is_ok() { thread::sleep(std::time::Duration::from_millis(200)); }
        return;
    }
    let served = serve(path, thinking).map(|body| variant(path, body, fixture));
    match served {
        Some(json) if json.is_empty() => { let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n"); }
        Some(json) => { let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", json.len(), json); }
        None => { let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"); }
    }
}

fn run(name: &str, size: &str, theme: &str, session: Option<&str>, script: Option<&str>, live_mock: Option<&str>, thinking: bool, at: &str) -> Vec<Value> {
    run_fixture(name, size, theme, session, script, live_mock, thinking, at, "")
}

#[allow(clippy::too_many_arguments)]
fn run_fixture(name: &str, size: &str, theme: &str, session: Option<&str>, script: Option<&str>, live_mock: Option<&str>, thinking: bool, at: &str, fixture: &'static str) -> Vec<Value> {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    thread::spawn(move || for conn in listener.incoming().flatten() {
        let seen = seen.clone();
        thread::spawn(move || answer(conn, seen, thinking, fixture));
    });
    let dir = std::env::temp_dir().join(format!("nexus-rune-phone-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let tree = dir.join("tree.json");
    let snap = dir.join("shot.png");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
    cmd.args(["--realtime", "--at", at, "--size", size, "--theme", theme, "--snap"]).arg(&snap).arg("--tree").arg(&tree);
    if let Some(s) = script {
        let file = dir.join("script.json");
        std::fs::write(&file, s).unwrap();
        cmd.arg("--script").arg(file);
    }
    cmd.env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir);
    match session { Some(s) => { cmd.env("NEXUS_RUNE_SESSION", s); } None => { cmd.env_remove("NEXUS_RUNE_SESSION"); } }
    match live_mock { Some(m) => { cmd.env("NEXUS_RUNE_LIVE_MOCK", m); } None => { cmd.env_remove("NEXUS_RUNE_LIVE_MOCK"); } }
    let output = cmd.output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(&snap, std::path::Path::new(&keep).join(format!("{name}.png")));
    }
    let value: Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree")).expect("json");
    let els = value["elements"].as_array().cloned().unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    els
}

fn has_key(els: &[Value], key: &str) -> bool {
    els.iter().any(|e| e.get("key").and_then(Value::as_str) == Some(key))
}

#[test]
fn phone_revamp_audit_snapshots() {
    let manager_open = r#"[{"t":1.0,"type":"tap","key":"Manager"},{"t":1.7,"type":"tap","key":"Manager"}]"#;
    let manager_live = r#"[{"t":1.0,"type":"tap","key":"Manager"},{"t":1.7,"type":"tap","key":"Manager"},{"t":2.5,"type":"tap","key":"manager-voice-connect"}]"#;
    let settings_open = r#"[{"t":1.0,"type":"tap","key":"Settings"},{"t":1.7,"type":"tap","key":"Settings"}]"#;
    let composer_typing = r#"[{"t":1.0,"type":"tap","key":"composer"},{"t":1.7,"type":"tap","key":"composer"},{"t":2.1,"type":"type","text":"Add a phone test for this screen"}]"#;
    for (size_name, size) in [("390", "390x844"), ("430", "430x932")] {
        for (theme_name, theme) in [("light", "light"), ("dark", "dark")] {
            for (screen, session, script, mock, is_manager, thinking) in [
                ("sessions", None, None, None, false, false),
                ("conversation", Some("s1"), None, None, false, false),
                ("composer", Some("s1"), Some(composer_typing), None, false, false),
                ("manager-idle", None, Some(manager_open), None, true, false),
                ("manager-listening", None, Some(manager_live), Some("1"), true, false),
                ("manager-thinking", None, Some(manager_live), Some("1"), true, true),
                ("manager-speaking", None, Some(manager_live), Some("speaking"), true, false),
                ("settings", None, Some(settings_open), None, false, false),
            ] {
                let name = format!("phone-{screen}-{size_name}-{theme_name}");
                let els = run(&name, size, theme, session, script, mock, thinking, "4.0");
                assert!(has_key(&els, "phone"), "{name}: not the phone layout");
                if is_manager {
                    assert!(has_key(&els, "manager-dots"), "{name}: no Manager dot field");
                }
            }
        }
    }
    // Desktop equivalents at 1440x900: header dot field must stay the same before/after.
    for (theme_name, theme) in [("light", "light"), ("dark", "dark")] {
        let name = format!("desktop-conversation-{theme_name}");
        let els = run(&name, "1440x900", theme, Some("s1"), None, None, false, "2.6");
        assert!(has_key(&els, "top") && has_key(&els, "manager-dots"), "{name}: desktop header dots missing");
    }
}

#[test]
fn phone_polish_snapshots() {
    let manager_said = r#"[{"t":1.0,"type":"tap","key":"Manager"},{"t":1.7,"type":"tap","key":"Manager"},{"t":2.2,"type":"tap","key":"manager-field"},{"t":2.6,"type":"type","text":"What is waiting on me?"},{"t":3.2,"type":"tap","key":"send"}]"#;
    let all_projects = r#"[{"t":1.0,"type":"tap","key":"project"},{"t":1.7,"type":"tap","key":"all"}]"#;
    let texts = |els: &[Value]| els.iter().filter_map(|e| e.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n");
    for theme in ["light", "dark"] {
        let ten = run_fixture(&format!("phone-sessions-ten-390-{theme}"), "390x844", theme, None, Some(all_projects), None, false, "3.0", "ten");
        assert!(has_key(&ten, "allow-btn"), "ten running: the waiting request is not on screen");
        let end = r#"[{"t":1.0,"type":"tap","key":"project"},{"t":1.7,"type":"tap","key":"all"},{"t":2.3,"type":"scroll","x":195,"y":500,"dy":-2000,"dur":0.2}]"#;
        run_fixture(&format!("phone-sessions-ten-end-390-{theme}"), "390x844", theme, None, Some(end), None, false, "3.5", "ten");
        let said = run_fixture(&format!("phone-manager-populated-390-{theme}"), "390x844", theme, None, Some(manager_said), None, false, "4.5", "captions");
        assert!(texts(&said).contains("What is waiting on me?"), "the message was not said");
        let mut cards = Vec::new();
        for fixture in ["multiline-a", "multiline-b", "longline", "patch"] {
            let row = run_fixture(&format!("phone-approval-{fixture}-row-390-{theme}"), "390x844", theme, None, None, None, false, "3.0", fixture);
            assert!(has_key(&row, "allow-btn"), "{fixture}: no approval row");
            let card = run_fixture(&format!("phone-approval-{fixture}-card-390-{theme}"), "390x844", theme, Some("s3"), None, None, false, "3.0", fixture);
            assert!(has_key(&card, "approval-per1"), "{fixture}: no approval card");
            cards.push(texts(&card));
        }
        if std::env::var("NEXUS_RUNE_SNAP_BASELINE").is_err() {
            assert!(cards[0].contains("npm run build") && cards[1].contains("rm -rf ~/Documents"), "later command lines are missing");
            assert!(cards[3].contains("Delete File: src/legacy/phone_drawer.rs"), "the second patch file is missing");
        }
    }
}

#[test]
fn the_phone_manager_page_shows_the_animated_dot_field() {
    // Idle at rest shows the grid; live states change the dot colours over time.
    let idle = run("phone-dot-idle-dark", "430x932", "dark", None, Some(r#"[{"t":1.0,"type":"tap","key":"Manager"},{"t":1.7,"type":"tap","key":"Manager"}]"#), None, false, "3.2");
    assert!(has_key(&idle, "manager-dots"));
    let dot_color = |els: &[Value]| {
        els.iter().find(|e| e.get("key").and_then(Value::as_str) == Some("manager-dot-30-4"))
            .and_then(|e| e.get("fill").or_else(|| e.get("background")))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let live = run("phone-dot-speaking-dark", "430x932", "dark", None,
        Some(r#"[{"t":1.0,"type":"tap","key":"Manager"},{"t":1.7,"type":"tap","key":"Manager"},{"t":2.5,"type":"tap","key":"manager-voice-connect"}]"#),
        Some("speaking"), false, "4.0");
    assert!(has_key(&live, "manager-dots"));
    let idle_c = dot_color(&idle);
    let live_c = dot_color(&live);
    assert_ne!(idle_c, live_c, "the dot field does not react to the Manager state: idle {idle_c:?} live {live_c:?}");
}
