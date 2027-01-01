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

fn now() -> f64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64() }

/// The second pass's world: ordinary times, sessions in every state, and conversations with real content.
/// `v2`, `v2-approval`, `v2-question` and `v2-empty`.
fn v2(path: &str, fixture: &str) -> Option<String> {
    let now = now();
    let session = |id: &str, project: &str, title: &str, status: &str, ago: f64| json!({"id":id,"project_id":project,"title":title,"agent":"build","model":"copilot/gpt-6-luna","effort":"medium","status":status,"revision":1,"created":now - ago - 900.0,"updated":now - ago,"last_user_message_at":now - ago,"archived":false,"directory":"/tmp/nexus-rune-phone"});
    let path = path.split('?').next().unwrap_or(path);
    let call = |id: &str, name: &str, args: Value| json!({"type":"tool_call","id":id,"name":name,"arguments":args.to_string()});
    let done = |id: &str, error: bool| json!({"type":"tool_result","call_id":id,"output":if error { "exit 1" } else { "ok" },"is_error":error});
    let said = |id: &str, seq: u32, role: &str, ago: f64, parts: Value| json!({"id":id,"seq":seq,"role":role,"created":now - ago,"parts":parts});
    let open = |s: Value, messages: Vec<Value>| json!({"session":s,"messages":messages,"messages_more":false,"turns":[],"starting":null}).to_string();
    let answer = "The release build stalls while linking. Two things cause it:\n\n- `lto = \"fat\"` links the whole tree in one unit\n- the icon step reruns on every build\n\nSwitching to thin LTO brings the link from 6 minutes to under one.\n\n```toml\n[profile.release]\nlto = \"thin\"\ncodegen-units = 16\n```\n\nI have not measured the binary size yet.";
    let first = vec![
        said("u1", 1, "user", 600.0, json!([{"type":"text","text":"Why does the release build of the phone client take so long?"}])),
        said("a1", 2, "assistant", 590.0, json!([{"type":"reasoning","summary":"look"}, call("t1","read",json!({"path":"Cargo.toml"})), call("t2","bash",json!({"command":"cargo build --timings"}))])),
        said("r1", 3, "tool", 580.0, json!([done("t1", false), done("t2", true)])),
        said("a2", 4, "assistant", 560.0, json!([{"type":"text","text":answer}])),
    ];
    let rows_answer = "Done. The release build now links in 52 seconds.\n\n| Step | Before | After |\n|---|---:|---:|\n| Link | 6m 10s | 52s |\n| Icon step | every build | cached |\n| Bundle | 41 MB | 38 MB |\n\n```mermaid\nflowchart LR\n  phone --> core --> provider\n  core --> build[build]\n```\n\nI have not measured the binary size yet.";
    Some(match path {
        "/api/session/run/input" if fixture == "v2-waiting" => r#"{"inputs":[{"id":"i1","session_id":"run","mode":"queue","parts":[{"type":"text","text":"Then run the full test suite"}]},{"id":"i2","session_id":"run","mode":"steer","parts":[{"type":"text","text":"Check the cache header too"}]}],"held":true}"#.into(),
        "/api/session/run/open" if fixture == "v2-stopped" => {
            let mut v: Value = serde_json::from_str(&open(session("run", "p2", "Investigate why the pairing screen loses the address", "idle", 45.0), vec![
                said("u1", 1, "user", 75.0, json!([{"type":"text","text":"The address I type on the pairing screen disappears when I rotate the phone."}])),
                said("a1", 2, "assistant", 60.0, json!([call("t1","read",json!({"path":"src/phone_connect.rs"}))])),
                said("r1", 3, "tool", 55.0, json!([done("t1", false)])),
                said("a2", 4, "assistant", 50.0, json!([{"type":"text","text":"The pairing screen rebuilds its text field on rotation."}])),
            ])).expect("json");
            v["turns"] = json!([{"id":"turn1","session_id":"run","status":"interrupted","created":now - 75.0,"completed":now - 45.0}]);
            v.to_string()
        }
        "/api/session/s1/open" if fixture == "v2-rows" => open(session("s1", "p1", "Speed up the release build", "idle", 540.0), vec![
            said("u1", 1, "user", 600.0, json!([{"type":"text","text":"Make the change."}])),
            said("a1", 2, "assistant", 590.0, json!([call("t3","bash",json!({"command":"cargo build"}))])),
            said("r1", 3, "tool", 580.0, json!([done("t3", false)])),
            said("a2", 4, "assistant", 560.0, json!([{"type":"text","text":rows_answer}])),
        ]),
        "/api/snapshot" => {
            let mut sessions = vec![
                session("s1", "p1", "Speed up the release build", "idle", 540.0),
                session("s3", "p1", "Clean the generated files", "busy", 120.0),
                session("run", "p2", "Investigate why the pairing screen loses the typed address after rotation", "busy", 45.0),
                session("run2", "p1", "Port the usage meter", "busy", 400.0),
                session("unread", "p2", "Write the pairing guide", "idle", 3600.0),
                session("bad", "p1", "Upgrade the TLS library", "failed", 7200.0),
                session("old", "p2", "Triage yesterday's crash reports", "idle", 90_000.0),
                session("older", "p1", "Draft the changelog", "idle", 260_000.0),
                session("oldest", "p1", "Rename the settings keys", "idle", 500_000.0),
                session("ask", "p1", "Choose a cache strategy", "idle", 800.0),
            ];
            let mut child = session("kid", "p2", "Check the rotation handlers", "busy", 30.0);
            child["agent"] = json!("scout");
            child["parent_id"] = json!("run");
            child["parent_call_id"] = json!("c1");
            sessions.push(child);
            let approvals = if fixture == "v2-question" || fixture == "v2-multi" { json!([]) } else { json!([{"id":"per1","session_id":"s3","tool":"bash","reason":"Clean the generated files","args":{"command":"rm -rf build dist\nnpm ci"},"grantable":true}]) };
            let questions = if fixture == "v2-question" { json!([{"id":"q1","session_id":"ask","call_id":"ask-call","questions":[{"id":"cache","question":"Which cache should the client use?","options":[{"id":"a","label":"In memory only"},{"id":"b","label":"On disk, cleared on upgrade"}]}]}]) } else if fixture == "v2-multi" { json!([{"id":"q1","session_id":"ask","call_id":"ask-call","questions":[
                {"id":"keep","question":"What should the cache keep?","multiple":true,"options":[{"id":"a","label":"Session titles"},{"id":"b","label":"Last messages","preview":"The newest twenty per session"},{"id":"c","label":"Usage numbers"}]},
                {"id":"when","question":"When should it be cleared?","options":[{"id":"a","label":"On every upgrade"},{"id":"b","label":"Only when the format changes"}]}]}]) } else { json!([]) };
            let (sessions, running, approvals) = if fixture == "v2-five" {
                let mut five = Vec::new();
                for (i, (id, title, project, ago, agent)) in [("run", "Investigate why the pairing screen loses the address", "p2", 60.0, "build"), ("run2", "Port the usage meter", "p1", 420.0, "quick"), ("r3", "Audit the recorder spool", "p1", 120.0, "scout"), ("r4", "Rewrite the onboarding copy", "p2", 240.0, "designer"), ("r5", "Profile the startup path", "p1", 720.0, "fork")].into_iter().enumerate() {
                    let mut x = session(id, project, title, "busy", ago);
                    x["agent"] = json!(agent);
                    x["created"] = json!(now - 900.0 - i as f64);
                    five.push(x);
                }
                five.push(session("s1", "p1", "Speed up the release build", "idle", 540.0));
                five.push(session("ask", "p1", "Choose a cache strategy", "idle", 800.0));
                (five, json!(["run","run2","r3","r4","r5"]), json!([]))
            } else if fixture == "v2-stopped" {
                for x in sessions.iter_mut().filter(|x| x["id"] == "run" || x["id"] == "kid") { x["status"] = json!("idle"); }
                (sessions, json!(["s3","run2"]), approvals)
            } else if fixture == "v2-empty" { (vec![], json!([]), json!([])) } else { (sessions, json!(["s3","run","run2","kid"]), approvals) };
            json!({"watermark":{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0},
                "projects":[{"id":"p1","name":"nexus","path":"/tmp/nexus-rune-phone","position":0,"status":"current","created":1.0},{"id":"p2","name":"rune","path":"/tmp/rune","position":1,"status":"current","created":2.0}],
                "sessions":sessions,"running":running,"approvals":approvals,"questions":questions}).to_string()
        }
        "/api/session/s1/open" => open(session("s1", "p1", "Speed up the release build", "idle", 540.0), {
            let mut m = first;
            m.push(said("u2", 5, "user", 550.0, json!([{"type":"text","text":"Make the change."}])));
            m.push(said("a3", 6, "assistant", 545.0, json!([call("t3","bash",json!({"command":"cargo build"}))])));
            m.push(said("r3", 7, "tool", 544.0, json!([done("t3", false)])));
            m.push(said("a4", 8, "assistant", 540.0, json!([{"type":"text","text":"Done. The release build now links in 52 seconds."}])));
            m
        }),
        "/api/session/run/open" => open(session("run", "p2", "Investigate why the pairing screen loses the typed address after rotation", "busy", 45.0), vec![
            said("u1", 1, "user", 75.0, json!([{"type":"text","text":"The address I type on the pairing screen disappears when I rotate the phone."}])),
            said("a1", 2, "assistant", 60.0, json!([call("t1","read",json!({"path":"src/phone_connect.rs"})), call("c1","session",json!({"agent":"scout","prompt":"Check the rotation handlers"}))])),
            said("r1", 3, "tool", 55.0, json!([done("t1", false)])),
        ]),
        "/api/session/s3/open" => open(session("s3", "p1", "Clean the generated files", "busy", 120.0), vec![
            said("u1", 1, "user", 150.0, json!([{"type":"text","text":"Clean the generated files and reinstall."}])),
            said("a1", 2, "assistant", 130.0, json!([{"type":"text","text":"I will remove the build output and reinstall the packages."}])),
        ]),
        "/api/session/ask/open" => open(session("ask", "p1", "Choose a cache strategy", "idle", 800.0), vec![
            said("u1", 1, "user", 850.0, json!([{"type":"text","text":"Add a cache for the session list."}])),
        ]),
        "/api/session/s1/context" => r#"{"used":134000,"window":1050000}"#.into(),
        p if p.starts_with("/api/session/") && p.ends_with("/context") => r#"{"used":0,"window":0}"#.into(),
        p if p.starts_with("/api/session/") && p.ends_with("/input") => r#"{"inputs":[],"held":false}"#.into(),
        p if p.starts_with("/api/session/") && p.ends_with("/seen") => String::new(),
        "/api/model" => r#"{"models":[{"ref":"copilot/gpt-6-luna","context":1050000,"efforts":["low","medium","high"]},{"ref":"copilot/gpt-6-terra","context":1050000,"efforts":["low","medium","high"]},{"ref":"copilot/claude-opus-5","context":400000,"efforts":["medium","high"]}]}"#.into(),
        "/api/info" => r#"{"url":"http://127.0.0.1:4747","pid":4242,"home":"~/.nexus","version":"0.10.0","api_version":{"major":1,"minor":8}}"#.into(),
        "/api/config" => r#"{"values":{"manager":{"enabled":true,"mode":"cascade","model":"copilot/gpt-6-luna"},"notifications":{"sound":true}},"revision":"rev1"}"#.into(),
        "/api/session/ask/question/q1" => "{}".into(),
        "/api/provider" => r#"[{"id":"copilot","label":"GitHub Copilot","connected":true},{"id":"codex","label":"Codex","connected":true},{"id":"anthropic","label":"Anthropic","connected":false}]"#.into(),
        "/api/voice" => r#"{"stt":{"repo":"nvidia/parakeet-tdt-0.6b","state":"ready","size":2400000000},"tts":{"repo":"hexgrad/Kokoro-82M","state":"absent","size":330000000}}"#.into(),
        "/api/project/p1/files" => r#"{"entries":[{"name":"src","kind":"directory"},{"name":"tests","kind":"directory"},{"name":"Cargo.toml","kind":"file"},{"name":"Cargo.lock","kind":"file"},{"name":"README.md","kind":"file"}]}"#.into(),
        "/api/project/p1/file" => r#"{"content":"[package]\nname = \"nexus-rune\"\nedition = \"2024\"\n\n[profile.release]\nlto = \"thin\"\ncodegen-units = 16\n"}"#.into(),
        _ => return None,
    })
}

#[test]
fn phone_v2_pass2_snapshots() {
    let tap = |keys: &[&str]| {
        let steps: Vec<Value> = keys.iter().enumerate().map(|(i, k)| json!({"t": 1.0 + 0.7 * i as f64, "type": "tap", "key": k})).collect();
        Value::Array(steps).to_string()
    };
    let said = r#"[{"t":1.0,"type":"tap","key":"Manager"},{"t":1.7,"type":"tap","key":"Manager"},{"t":2.2,"type":"tap","key":"manager-field"},{"t":2.6,"type":"type","text":"What is waiting on me?"},{"t":3.2,"type":"tap","key":"send"}]"#;
    let shot = |name: &str, size: &str, theme: &str, session: Option<&str>, script: String, mock: Option<&str>, fixture: &'static str| {
        let script = (!script.is_empty()).then_some(script);
        let at = 2.0 + script.as_deref().map_or(0.0, |s| s.matches("\"t\"").count() as f64 * 0.7);
        let els = run_fixture(&format!("{name}-{theme}"), size, theme, session, script.as_deref(), mock, false, &format!("{at:.1}"), fixture);
        assert!(has_key(&els, "phone"), "{name}: not the phone layout");
        els
    };
    let manager = ["Manager", "Manager"];
    let settings = ["Settings", "Settings"];
    let call = ["Manager", "Manager", "manager-voice-connect"];
    for (tag, size, theme) in [("390", "390x844", "light"), ("390", "390x844", "dark"), ("320", "320x568", "light")] {
        let small = tag == "320";
        let ask = Some("ask");
        assert!(has_key(&shot(&format!("question-{tag}"), size, theme, ask, String::new(), None, "v2-question"), "question-q1"));
        // A lone single choice sends at once, so a resting radio choice is one that was gone back to.
        shot(&format!("question-review-{tag}"), size, theme, ask, tap(&["opt-q1-keep-a", "send", "opt-q1-when-b"]), None, "v2-multi");
        shot(&format!("question-selected-{tag}"), size, theme, ask, tap(&["opt-q1-keep-a", "send", "opt-q1-when-b", "prev-q1"]), None, "v2-multi");
        shot(&format!("question-multi-{tag}"), size, theme, ask, tap(&["opt-q1-keep-a", "opt-q1-keep-b"]), None, "v2-multi");
        let second = shot(&format!("question-page2-{tag}"), size, theme, ask, tap(&["opt-q1-keep-a", "send"]), None, "v2-multi");
        assert!(has_key(&second, "prev-q1"), "the second page has no Back");
        shot(&format!("manager-idle-{tag}"), size, theme, None, tap(&manager), None, "v2");
        shot(&format!("settings-{tag}"), size, theme, None, tap(&settings), None, "v2");
        if small {
            shot(&format!("manager-transcript-{tag}"), size, theme, None, said.to_owned(), None, "v2-talk");
            continue;
        }
        shot(&format!("manager-listening-{tag}"), size, theme, None, tap(&call), Some("mic"), "v2");
        shot(&format!("manager-speaking-{tag}"), size, theme, None, tap(&call), Some("speaking"), "v2");
        shot(&format!("manager-transcript-{tag}"), size, theme, None, said.to_owned(), None, "v2-talk");
        for page in ["appearance", "providers", "dictation", "manager", "notifications", "about"] {
            // The tab and the section share a key on the Manager page only by name; tap the row by its list key.
            shot(&format!("settings-{page}-{tag}"), size, theme, None, tap(&["Settings", "Settings", page]), None, "v2");
        }
        shot(&format!("project-menu-{tag}"), size, theme, None, tap(&["project"]), None, "v2");
        shot(&format!("files-{tag}"), size, theme, Some("s1"), tap(&["session-menu", "files"]), None, "v2");
        shot(&format!("file-viewer-{tag}"), size, theme, Some("s1"), tap(&["session-menu", "files", "f:Cargo.toml"]), None, "v2");
        assert!(has_key(&shot(&format!("session-menu-{tag}"), size, theme, Some("s1"), tap(&["session-menu"]), None, "v2"), "row-menu"));
        shot(&format!("new-session-{tag}"), size, theme, None, tap(&["phone-new"]), None, "v2");
        assert!(has_key(&shot(&format!("pairing-{tag}"), size, theme, None, tap(&["Settings", "Settings", "core-connect"]), None, "v2"), "phone-connect"));
    }
}

#[test]
fn phone_v2_snapshots() {
    let draft = r#"[{"t":1.0,"type":"tap","key":"composer"},{"t":1.7,"type":"tap","key":"composer"},{"t":2.1,"type":"type","text":"Also check the debug build.\nKeep the timings report\nand tell me the binary size."}]"#;
    let picker = r#"[{"t":1.0,"type":"tap","key":"model"}]"#;
    let failed = r#"[{"t":1.0,"type":"tap","key":"composer"},{"t":1.7,"type":"tap","key":"composer"},{"t":2.1,"type":"type","text":"Run it again"},{"t":2.6,"type":"tap","key":"send"}]"#;
    // Sessions stills list every project, so running, unread and long-titled sessions show.
    let all = r#"[{"t":1.0,"type":"tap","key":"project"},{"t":1.7,"type":"tap","key":"all"}]"#;
    let scrolled = r#"[{"t":1.0,"type":"tap","key":"project"},{"t":1.7,"type":"tap","key":"all"},{"t":2.6,"type":"scroll","x":195,"y":400,"dy":-260,"dur":0.2}]"#;
    let top = r#"[{"t":1.2,"type":"scroll","x":195,"y":300,"dy":4000,"dur":0.2}]"#;
    let shot = |name: &str, size: &str, theme: &str, session: Option<&str>, script: Option<&str>, fixture: &'static str| {
        // Typing the three-line draft takes longer than the other scripts.
        let at = if name.starts_with("composer-draft") { "6.0" } else { "3.6" };
        let els = run_fixture(&format!("{name}-{theme}"), size, theme, session, script, None, false, at, fixture);
        assert!(has_key(&els, "phone"), "{name}: not the phone layout");
        els
    };
    for theme in ["light", "dark"] {
        shot("sessions-390", "390x844", theme, None, Some(all), "v2");
        shot("sessions-scrolled-390", "390x844", theme, None, Some(scrolled), "v2");
        shot("sessions-empty-390", "390x844", theme, None, None, "v2-empty");
        shot("conversation-top-390", "390x844", theme, Some("s1"), Some(top), "v2");
        shot("conversation-end-390", "390x844", theme, Some("s1"), None, "v2");
        shot("conversation-running-390", "390x844", theme, Some("run"), None, "v2");
        assert!(has_key(&shot("conversation-approval-390", "390x844", theme, Some("s3"), None, "v2-approval"), "approval-per1"));
        assert!(has_key(&shot("conversation-question-390", "390x844", theme, Some("ask"), None, "v2-question"), "question-q1"));
        assert!(has_key(&shot("conversation-failure-390", "390x844", theme, Some("s1"), Some(failed), "v2"), "failure"));
        shot("composer-draft-390", "390x844", theme, Some("s1"), Some(draft), "v2");
        shot("picker-390", "390x844", theme, Some("s1"), Some(picker), "v2");
    }
    for (tag, size) in [("430", "430x932"), ("320", "320x568")] {
        shot(&format!("sessions-{tag}"), size, "light", None, Some(all), "v2");
        shot(&format!("conversation-end-{tag}"), size, "light", Some("s1"), None, "v2");
    }
    // The smallest phone with the tallest dock content, and its project menu.
    shot("conversation-approval-320", "320x568", "light", Some("s3"), None, "v2-approval");
    shot("project-menu-320", "320x568", "light", None, Some(r#"[{"t":1.0,"type":"tap","key":"project"}]"#), "v2");
}

/// The open-page design's screens (docs/phone-design.md), each at the size and insets of its reference drawing.
#[test]
fn phone_design_snapshots() {
    let all = r#"[{"t":1.0,"type":"tap","key":"project"},{"t":1.7,"type":"tap","key":"all"}]"#;
    let scrolled = r#"[{"t":1.0,"type":"tap","key":"project"},{"t":1.7,"type":"tap","key":"all"},{"t":2.6,"type":"scroll","x":195,"y":400,"dy":-240,"dur":0.2}]"#;
    let up = r#"[{"t":2.0,"type":"scroll","x":195,"y":400,"dy":260,"dur":0.2}]"#;
    let shot = |name: &str, size: &str, theme: &str, session: Option<&str>, script: Option<&str>, fixture: &'static str| {
        let els = run_fixture(&format!("design-{name}-{theme}"), size, theme, session, script, None, false, "3.8", fixture);
        assert!(has_key(&els, "phone"), "{name}: not the phone layout");
        els
    };
    for theme in ["dark", "light"] {
        let both = [("390", "390x844")];
        let sizes = [("320", "320x568"), ("430", "430x932")];
        for (tag, size) in both.into_iter().chain(sizes) {
            shot(&format!("sessions-{tag}"), size, theme, None, Some(all), "v2");
            shot(&format!("long-{tag}"), size, theme, Some("s1"), None, "v2-rows");
        }
        shot("scrolled-390", "390x844", theme, None, Some(scrolled), "v2");
        shot("five-390", "390x844", theme, None, Some(all), "v2-five");
        shot("empty-390", "390x844", theme, None, None, "v2-empty");
        shot("lost-390", "390x844", theme, None, Some(all), "v2-lost");
        shot("run-390", "390x844", theme, Some("run"), None, "v2");
        shot("failure-390", "390x844", theme, Some("s1"), Some(r#"[{"t":1.0,"type":"tap","key":"composer"},{"t":1.6,"type":"type","text":"Run it again"},{"t":2.2,"type":"tap","key":"send"}]"#), "v2");
        shot("long-top-390", "390x844", theme, Some("s1"), Some(up), "v2");
        assert!(has_key(&shot("waiting-390", "390x844", theme, Some("run"), None, "v2-waiting"), "pending"));
        assert!(has_key(&shot("interrupted-390", "390x844", theme, Some("run"), None, "v2-stopped"), "continue"));
        assert!(has_key(&shot("approval-390", "390x844", theme, Some("s3"), None, "v2"), "approval-per1"));
        assert!(has_key(&shot("question-390", "390x844", theme, Some("ask"), None, "v2-question"), "question-q1"));
        shot("multi-390", "390x844", theme, Some("ask"), Some(r#"[{"t":1.6,"type":"tap","key":"opt-q1-keep-a"},{"t":2.2,"type":"tap","key":"opt-q1-keep-b"}]"#), "v2-multi");
        shot("review-390", "390x844", theme, Some("ask"), Some(r#"[{"t":1.2,"type":"tap","key":"opt-q1-keep-a"},{"t":1.9,"type":"tap","key":"send"},{"t":2.6,"type":"tap","key":"opt-q1-when-b"}]"#), "v2-multi");
    }
}

/// The screens that must hold on the smallest and largest phones. Run again with `NEXUS_RUNE_TEXT_SCALE=1.3`
/// for the large text size.
#[test]
fn phone_size_snapshots() {
    let all = r#"[{"t":1.0,"type":"tap","key":"project"},{"t":1.7,"type":"tap","key":"all"}]"#;
    let new = r#"[{"t":1.0,"type":"tap","key":"phone-new"}]"#;
    let settings = r#"[{"t":1.0,"type":"tap","key":"Settings"}]"#;
    for theme in ["dark", "light"] {
        for (tag, size) in [("390", "390x844"), ("320", "320x568"), ("430", "430x932")] {
            for (name, session, script, fixture) in [
                ("sessions", None, Some(all), "v2"),
                ("long", Some("s1"), None, "v2-rows"),
                ("run", Some("run"), None, "v2"),
                ("approval", Some("s3"), None, "v2"),
                ("new-session", None, Some(new), "v2"),
                ("settings", None, Some(settings), "v2"),
            ] {
                let els = run_fixture(&format!("size-{name}-{tag}-{theme}"), size, theme, session, script, None, false, "3.4", fixture);
                assert!(has_key(&els, "phone"), "{name}: not the phone layout");
            }
        }
    }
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
    // A Core whose stream drops: the list stays on screen, read-only.
    if path_only == "/api/event" && fixture == "v2-lost" {
        let _ = stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        return;
    }
    if path_only == "/api/event" {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-smoke\"}\n\n");
        let _ = stream.flush();
        if fixture == "v2" {
            // A reply in a session that is not open marks it unread.
            thread::sleep(std::time::Duration::from_millis(300));
            let ev = json!({"seq": 2, "time": now(), "type": "message.added", "session_id": "unread", "data": {"id":"m9","seq":9,"role":"assistant","created":now(),"parts":[{"type":"text","text":"Done"}]}});
            let _ = write!(stream, "event: message.added\ndata: {ev}\n\n");
            let _ = stream.flush();
        }
        if fixture == "captions" || fixture == "v2-talk" {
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
    let served = if fixture.starts_with("v2") { v2(path, fixture).or_else(|| if path_only.starts_with("/api/session/") { None } else { serve(path, thinking) }) }
        else { serve(path, thinking).map(|body| variant(path, body, fixture)) };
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
        let narrow = run(&format!("desktop-narrow-{theme_name}"), "900x900", theme, Some("s1"), None, None, false, "2.6");
        assert!(!has_key(&narrow, "phone"), "900 px is still the desktop layout");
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
    // The field's shape and colour follow the state, so no single dot stands for it.
    let dot_color = |els: &[Value]| {
        els.iter().filter(|e| e.get("key").and_then(Value::as_str).is_some_and(|k| k.starts_with("manager-dot-")))
            .map(|e| e["fill"].clone()).collect::<Vec<_>>()
    };
    let live = run("phone-dot-speaking-dark", "430x932", "dark", None,
        Some(r#"[{"t":1.0,"type":"tap","key":"Manager"},{"t":1.7,"type":"tap","key":"Manager"},{"t":2.5,"type":"tap","key":"manager-voice-connect"}]"#),
        Some("speaking"), false, "4.0");
    assert!(has_key(&live, "manager-dots"));
    let idle_c = dot_color(&idle);
    let live_c = dot_color(&live);
    assert_ne!(idle_c, live_c, "the dot field does not react to the Manager state: idle {idle_c:?} live {live_c:?}");
}
