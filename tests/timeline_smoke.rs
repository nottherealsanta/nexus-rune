//! Headless fake-Core tests and PNG snapshots for the Rune timeline parity items.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Timeline parity","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}"#;
const LONG_SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"A deliberately overflowing tab title for truncation snapshot inspection","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}"#;
const CHILD: &str = r#"{"id":"c1","project_id":"p1","parent_id":"s1","title":"Inspect parser","agent":"build","model":"copilot/gpt-6-luna","effort":"high","status":"idle","revision":1,"created":10.0,"updated":15.2,"archived":false}"#;
const FORK: &str = r#"{"id":"f1","project_id":"p1","parent_id":"s1","parent_call_id":"call_fork","title":"Fork check","agent":"fork","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":20.0,"updated":22.0,"archived":false}"#;

const SCALED_DIAGRAM: &str = r#"flowchart LR
  A[Internet] --- B["Archer C5<br/>192.168.0.1"]
  B -->|5 GHz Wi-Fi, now preferred| D[steve]
  B -->|uplink, likely 2.4 GHz| C["TL-WR840N<br/>192.168.10.1"]
  C -->|Ethernet, 100 Mbps| D"#;

const LONG_INLINE: &str = "src/{alerts,ask_ui,browser_comment,browser_comment_bar,browser_pane,commands,compose,composer_usage,diagram_view,…}";
const LONG_URL: &str = "https://example.com/releases/2026/12/20/a-very-long-url-without-any-natural-break-opportunity-0123456789abcdefghijklmnopqrstuvwxyz";

const FORKED: &str = r#"{"id":"fk1","project_id":"p1","title":"Timeline parity","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":30.0,"updated":30.0,"archived":false}"#;

// 1x1 PNG in base64
const TINY_PNG_URL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

type Log = Arc<Mutex<Vec<String>>>;

fn answer(mut stream: TcpStream, scenario: &str, log: Log) {
    let mut data = Vec::new();
    let mut buf = [0u8; 16384];
    loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..at]).to_ascii_lowercase();
            let want = head.lines().find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
            if data.len() >= at + 4 + want { break; }
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
    }
    let raw = String::from_utf8_lossy(&data);
    let method = raw.lines().next().and_then(|l| l.split_whitespace().next()).unwrap_or("GET");
    let path = raw.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
    log.lock().unwrap().push(format!("{method} {path}"));
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"tl\"}\n\n");
        for _ in 0..80 { thread::sleep(Duration::from_millis(50)); if stream.write_all(b": keepalive\n\n").is_err() { break; } }
        return;
    }
    let reply = |stream: &mut TcpStream, body: &str| {
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
    };
    let clean = path.split('?').next().unwrap_or(path);
    let body = match (scenario, clean) {
        (_, "/api/info") => Some(r#"{"pid":4242,"home":"/tmp/nexus-rune-tl/home"}"#.into()),
        (_, "/api/model") => Some(r#"{"models":[{"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1050000,"efforts":["low","medium","high"]}]}"#.into()),
        (_, "/api/config") => Some(r#"{"values":{"ui":{"detail":"high","onboarded":true}},"revision":"rev1"}"#.into()),
        (_, "/api/manager") => Some(r#"{"enabled":false}"#.into()),
        (_, "/api/project/p1/worktrees") => Some(r#"{"worktrees":[{"path":"/tmp/nexus-rune-tl","branch":"main","main":true}]}"#.into()),
        (_, "/api/session/s1/context") => Some(r#"{"used":0,"window":0}"#.into()),
        (_, "/api/session/s1/input") => Some(r#"{"inputs":[],"held":false}"#.into()),
        (_, "/api/session/s1/seen") => Some(String::new()),
        (_, "/api/terminal") | (_, "/api/kernel") | (_, "/api/bash") => Some("[]".into()),
        (_, "/api/browser/tabs") => Some(r#"{"tabs":[]}"#.into()),
        ("waiting-denied", "/api/snapshot") => Some(format!(
            r#"{{"watermark":{{"generation":"log_tl","head":1,"head_cursor":"log_tl:1","floor":0}},
                "projects":[{{"id":"p1","name":"tl","path":"/tmp/nexus-rune-tl","position":0,"status":"current","created":1.0}}],
                "sessions":[{{"id":"s1","project_id":"p1","title":"Waiting & Denied","agent":"build","model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":1.0,"updated":1.0,"archived":false}}],
                "running":[{{"session_id":"s1"}}],
                "approvals":[{{"id":"ap1","session_id":"s1","call_id":"call_wait","tool":"bash","title":"Run deploy script","args":{{"command":"./deploy.sh"}},"grantable":true}}],
                "questions":[]}}"#
        )),
        ("waiting-denied", "/api/session/s1/open") => Some(serde_json::json!({
            "session": {"id":"s1","project_id":"p1","title":"Waiting & Denied","agent":"build","model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":1.0,"updated":1.0,"archived":false},
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 1.0, "parts": [{"type": "text", "text": "Deploy the service"}]},
                {"id": "a1", "seq": 2, "role": "assistant", "created": 2.0, "parts": [
                    {"type": "tool_call", "id": "call_deny", "name": "bash", "arguments": r#"{"command":"rm -rf build"}"#},
                    {"type": "tool_call", "id": "call_ok", "name": "bash", "arguments": r#"{"command":"cargo build --release"}"#},
                    {"type": "tool_call", "id": "call_wait", "name": "bash", "arguments": r#"{"command":"./deploy.sh"}"#}
                ]},
                {"id": "t1", "seq": 3, "role": "tool", "created": 5.0, "parts": [
                    {"type": "tool_result", "call_id": "call_deny", "output": "the user declined this tool call", "is_error": true},
                    {"type": "tool_result", "call_id": "call_ok", "output": "Compiled successfully", "is_error": false}
                ]}
            ],
            "messages_more": false,
            "turns": [{"id": "turn1", "status": "running", "started": 1.0, "start_seq": 1, "requests": [], "tools": [
                {"call_id": "call_ok", "name": "bash", "state": "done", "started": 2.0, "finished": 5.4, "is_error": false}
            ]}],
            "starting": null
        }).to_string()),
        ("table-long", "/api/snapshot") => Some(format!(
            r#"{{"watermark":{{"generation":"log_tl","head":1,"head_cursor":"log_tl:1","floor":0}},"projects":[{{"id":"p1","name":"tl","path":"/tmp/nexus-rune-tl","position":0,"status":"current","created":1.0}}],"sessions":[{LONG_SESSION}],"running":[],"approvals":[],"questions":[]}}"#
        )),
        ("ask-long" | "ask-long-light", "/api/snapshot") => Some(format!(
            r#"{{"watermark":{{"generation":"log_tl","head":1,"head_cursor":"log_tl:1","floor":0}},
                "projects":[{{"id":"p1","name":"tl","path":"/tmp/nexus-rune-tl","position":0,"status":"current","created":1.0}}],
                "sessions":[{{"id":"s1","project_id":"p1","title":"Ask row","agent":"build","model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":1.0,"updated":1.0,"archived":false}}],
                "running":[{{"session_id":"s1"}}],"approvals":[],"questions":[]}}"#
        )),
        ("fork" | "fork-light", "/api/snapshot") => Some(format!(
            r#"{{"watermark":{{"generation":"log_tl","head":1,"head_cursor":"log_tl:1","floor":0}},
                "projects":[{{"id":"p1","name":"tl","path":"/tmp/nexus-rune-tl","position":0,"status":"current","created":1.0}}],
                "sessions":[{SESSION},{FORKED}],"running":[],"approvals":[],"questions":[]}}"#
        )),
        (_, "/api/snapshot") => Some(format!(
            r#"{{"watermark":{{"generation":"log_tl","head":1,"head_cursor":"log_tl:1","floor":0}},
                "projects":[{{"id":"p1","name":"tl","path":"/tmp/nexus-rune-tl","position":0,"status":"current","created":1.0}}],
                "sessions":[{SESSION},{CHILD},{FORK}],
                "running":[],"approvals":[],"questions":[]}}"#
        )),
        ("table" | "table-long" | "mermaid" | "mermaid-scaled", "/api/session/s1/open") => Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(if scenario == "table-long" { LONG_SESSION } else { SESSION }).unwrap(),
            "messages": [
                {"id":"u1", "seq":1, "role":"user", "created":1.0, "parts":[{"type":"text","text":"Show a table"}]},
                {"id":"a1", "seq":2, "role":"assistant", "created":2.0, "parts":[{"type":"text","text":if scenario == "mermaid-scaled" {
                    format!("Before.\n\n```mermaid\n{SCALED_DIAGRAM}\n```\n\nAfter.")
                } else if scenario == "mermaid" {
                    "Before.\n\n```mermaid\nflowchart LR\n  A[Build A] --> C[Merge]\n  B[Build B] --> C\n  C --> D[Try it]\n```\n\nAfter.".to_owned()
                } else {
                    "Before.\n\n| **Name** | Value |\n| --- | --- |\n| a\\|b | [link](https://example.com) |\n\nAfter.".to_owned()
                }}]}
            ], "messages_more":false, "turns":[], "starting":null
        }).to_string()),
        ("inline-code", "/api/session/s1/open") => {
            let long_path = format!("src/{}", "module".repeat(25));
            let long_ident = "x".repeat(200);
            let body = format!(
                "A long URL: `{LONG_URL}`\n\nA long path: `{long_path}`\n\nA 200-char identifier: `{long_ident}`.\n\nHere is the span `{LONG_INLINE}` in a sentence."
            );
            Some(serde_json::json!({
                "session": serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
                "messages": [
                    {"id": "u1", "seq": 1, "role": "user", "created": 1.0, "parts": [{"type": "text", "text": "Show the long inline code"}]},
                    {"id": "a1", "seq": 2, "role": "assistant", "created": 2.0, "parts": [{"type": "text", "text": body}]}
                ],
                "messages_more": false, "turns": [], "starting": null
            }).to_string())
        }
        ("child-icons" | "child-icons-light", "/api/session/s1/open") => Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 99.0, "parts": [{"type": "text", "text": "Run the child"}]},
                {"id": "n_sub", "seq": 2, "role": "user", "created": 100.0, "parts": [
                    {"type": "text", "text": "[Notification: sub agent finished]\nSub agent c1 (agent build) finished.\n\nParsed 42 files cleanly."}
                ], "notices": [{"kind": "subagent", "session_id": "c1", "agent": "build", "state": "finished", "title": "Inspect parser", "duration": 5.2}]},
                {"id": "a1", "seq": 3, "role": "assistant", "created": 101.0, "parts": [
                    {"type": "reasoning", "summary": "Checking the parser"},
                    {"type": "tool_call", "id": "call1", "name": "session", "arguments": serde_json::json!({"agent": "build", "prompt": "Inspect parser"}).to_string()}
                ]},
                {"id": "t1", "seq": 4, "role": "tool", "created": 105.2, "parts": [
                    {"type": "tool_result", "call_id": "call1", "output": "Sub agent c1 (agent build) finished.\n\nParsed 42 files cleanly.", "is_error": false}
                ]}
            ], "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        ("full", "/api/session/s1/open") => {
            let long_user = (1..=50).map(|i| format!("Line {i} of a very long user prompt that exceeds forty lines.")).collect::<Vec<_>>().join("\n");
            let diff = "\
--- a/src/main.rs
+++ b/src/main.rs
@@ -10,4 +10,5 @@
 fn main() {
-    let old = 1;
-    println!(\"{old}\");
+    let updated = 2;
+    let extra = 3;
+    println!(\"{updated} {extra}\");
 }";
            Some(serde_json::json!({
                "session": serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
                "messages": [
                    {"id": "u1", "seq": 1, "role": "user", "created": 1.0, "parts": [
                        {"type": "text", "text": long_user, "collapsed": false},
                        {"type": "text", "text": "pasted payload line 1\npasted payload line 2", "collapsed": true},
                        {"type": "text", "text": "[element 1: button.primary]", "collapsed": true, "label": "element: button.primary"},
                        {"type": "image", "name": "shot.png", "data_url": TINY_PNG_URL, "mime": "image/png"}
                    ]},
                    {"id": "n_ctx", "seq": 2, "role": "user", "created": 2.0, "parts": [
                        {"type": "text", "text": "[Nexus notice: step limit]\nSummarize what was accomplished so far."}
                    ]},
                    {"id": "n_sub", "seq": 3, "role": "user", "created": 3.0, "parts": [
                        {"type": "text", "text": "[Notification: sub agent finished]\nSub agent c1 (agent build) finished.\n\nParsed 42 files cleanly."}
                    ], "notices": [{"kind": "subagent", "session_id": "c1", "agent": "build", "state": "finished", "title": "Inspect parser", "duration": 5.2}]},
                    {"id": "a1", "seq": 4, "role": "assistant", "created": 4.0, "parts": [
                        {"type": "tool_call", "id": "call_edit", "name": "edit", "arguments": r#"{"path":"src/main.rs"}"#},
                        {"type": "tool_call", "id": "call_fork", "name": "fork", "arguments": r#"{"prompt":"Check parser edge cases"}"#},
                        {"type": "tool_call", "id": "call_side", "name": "Agent", "arguments": r#"{}"#}
                    ]},
                    {"id": "t1", "seq": 5, "role": "tool", "created": 5.0, "parts": [
                        {"type": "tool_result", "call_id": "call_edit", "output": "ok", "is_error": false, "diff": diff},
                        {"type": "tool_result", "call_id": "call_fork", "output": "All edge cases hold.", "is_error": false},
                        {"type": "tool_result", "call_id": "call_side", "output": "Done", "is_error": false,
                         "raw": {"sidechain": {"agent_type": "Explore", "description": "Find routes", "finished": true,
                                               "entries": [{"kind": "tool", "name": "Read", "input": "src/main.rs"}]}}}
                    ]}
                ],
                "messages_more": false,
                "turns": [],
                "starting": null
            }).to_string())
        }
        ("full", "/api/session/f1/open") => Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(FORK).unwrap(),
            "messages": [
                {"id": "fu1", "seq": 1, "role": "user", "created": 20.0, "parts": [{"type": "text", "text": "Check parser edge cases"}]},
                {"id": "fa1", "seq": 2, "role": "assistant", "created": 21.0, "parts": [{"type": "text", "text": "Fork session verified."}]}
            ],
            "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        ("full", "/api/session/c1/open") => Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(CHILD).unwrap(),
            "messages": [
                {"id": "cu1", "seq": 1, "role": "user", "created": 10.0, "parts": [{"type": "text", "text": "Inspect parser"}]}
            ],
            "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        ("fork" | "fork-light", "/api/session/s1/open") => Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages": [
                {"id":"u1", "seq":1, "role":"user", "created":1.0, "parts":[{"type":"text","text":"Explain the parser"}]},
                {"id":"a1", "seq":2, "role":"assistant", "created":2.0, "parts":[{"type":"text","text":"It reads tokens."}]},
                {"id":"u2", "seq":3, "role":"user", "created":3.0, "parts":[{"type":"text","text":"Rewrite "},{"type":"text","text":"the whole parser","collapsed":true},{"type":"image","name":"shot.png","data_url":TINY_PNG_URL}]},
                {"id":"a2", "seq":4, "role":"assistant", "created":4.0, "parts":[{"type":"text","text":"Done."}]}
            ], "messages_more":false, "turns":[], "starting":null
        }).to_string()),
        ("fork" | "fork-light", "/api/session/fk1/open") => Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(FORKED).unwrap(),
            "messages": [
                {"id":"n1", "seq":1, "role":"user", "created":1.0, "parts":[{"type":"text","text":"Explain the parser"}]},
                {"id":"n2", "seq":2, "role":"assistant", "created":2.0, "parts":[{"type":"text","text":"It reads tokens."}]}
            ], "messages_more":false, "turns":[], "starting":null
        }).to_string()),
        ("fork" | "fork-light", "/api/session/s1/fork") => Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(FORKED).unwrap(),
            "draft": {"id":"u2", "role":"user", "parts":[{"type":"text","text":"Rewrite [Pasted ~4 tokens]"},
                {"type":"text","text":"the whole parser","collapsed":true},{"type":"image","name":"shot.png","data_url":TINY_PNG_URL}],
                "compose": {"text":"Rewrite [Pasted ~4 tokens]","pastes":[{"marker":"[Pasted ~3 tokens]","text":"the whole parser"}],
                    "images":[{"name":"shot.png","data_url":TINY_PNG_URL}]}}
        }).to_string()),
        ("paste-mid" | "paste-mid-light", "/api/session/s1/open") => Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 1.0, "parts": [
                    {"type": "text", "text": "Please review ", "collapsed": false},
                    {"type": "text", "text": "pasted payload line 1\npasted payload line 2", "collapsed": true},
                    {"type": "text", "text": " and fix it", "collapsed": false}
                ]},
                {"id": "u2", "seq": 2, "role": "user", "created": 2.0, "parts": [
                    {"type": "text", "text": "only paste body", "collapsed": true}
                ]}
            ],
            "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        ("paste-long-light", "/api/session/s1/open") => {
            let long = (0..120).map(|i| format!("pasted line {i}: {}", "lorem ipsum dolor sit amet ".repeat(8))).collect::<Vec<_>>().join("\n");
            Some(serde_json::json!({
                "session": serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
                "messages": [
                    {"id": "u1", "seq": 1, "role": "user", "created": 1.0, "parts": [
                        {"type": "text", "text": "Please review ", "collapsed": false},
                        {"type": "text", "text": long, "collapsed": true},
                        {"type": "text", "text": " and fix it", "collapsed": false}
                    ]}
                ],
                "messages_more": false, "turns": [], "starting": null
            }).to_string())
        }
        ("ask-long" | "ask-long-light", "/api/session/s1/open") => Some(serde_json::json!({
            "session": {"id":"s1","project_id":"p1","title":"Ask row","agent":"build","model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":1.0,"updated":1.0,"archived":false},
            "messages": [
                {"id":"u1","seq":1,"role":"user","created":1.0,"parts":[{"type":"text","text":"Plan the Scheduled view"}]},
                {"id":"a1","seq":2,"role":"assistant","created":2.0,"parts":[
                    {"type":"reasoning","summary":"Planning the Scheduled view"},
                    {"type":"tool_call","id":"call_ask","name":"ask","arguments": serde_json::json!({
                        "questions": [{"question":"Here's the plan for the Scheduled view. Automations is a dialog in both clients,\nand a scheduled message stays until you dismiss it.\nScheduling itself happens only in the composer. OK?",
                                       "options": [{"label":"Proceed"},{"label":"Change it"}]}]
                    }).to_string()}
                ]}
            ],
            "messages_more": false,
            "turns": [{"id":"turn1","status":"running","started":1.0,"start_seq":1,"requests":[],"tools":[
                {"call_id":"call_ask","name":"ask","state":"running","started":2.0}
            ]}],
            "starting": null
        }).to_string()),
        ("read-wrap-light", "/api/session/s1/open") => Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 1.0, "parts": [{"type": "text", "text": "Show main"}]},
                {"id": "a1", "seq": 2, "role": "assistant", "created": 2.0, "parts": [
                    {"type": "tool_call", "id": "call_r", "name": "read", "arguments": r#"{"path":"src/main.rs"}"#}
                ]},
                {"id": "t1", "seq": 3, "role": "tool", "created": 3.0, "parts": [
                    {"type": "tool_result", "call_id": "call_r", "is_error": false,
                     "output": format!("     1\tfn main() {{\n     2\t        let message = \"{}\";\n     3\t}}", "a long indented line that must wrap ".repeat(6))}
                ]}
            ],
            "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        ("user-only", "/api/session/s1/open") => Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 1.0, "parts": [
                    {"type": "text", "text": "Inspect ", "collapsed": false},
                    {"type": "text", "text": "pasted payload line 1\npasted payload line 2", "collapsed": true},
                    {"type": "text", "text": "[element 1: button.primary]", "collapsed": true, "label": "element: button.primary"},
                    {"type": "image", "name": "shot.png", "data_url": TINY_PNG_URL, "mime": "image/png"}
                ]}
            ],
            "messages_more": false,
            "turns": [],
            "starting": null
        }).to_string()),
        ("browser-comment", "/api/session/s1/open") => Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 1.0, "origin": "browser", "parts": [
                    {"type": "text", "text": "Browser comment on http://127.0.0.1:5176/station.html?id=alder-point (\"Tidewatch — Station\"):\n1. This card should show the next high tide, not the last one.\n", "collapsed": false},
                    {"type": "text", "text": "[element: article.summary-item:nth-of-type(2)]", "collapsed": true, "label": "element: article.summary-item:nth-of-type(2)"},
                    {"type": "text", "text": "[Image A]", "collapsed": true, "label": "Image A"},
                    {"type": "image", "name": "shot.png", "data_url": TINY_PNG_URL, "mime": "image/png"}
                ]}
            ],
            "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        ("user-long-url", "/api/session/s1/open") => Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 1.0, "origin": "manager", "delivery": "steer", "parts": [
                    {"type": "text", "text": format!("Open {LONG_URL} please"), "collapsed": false}
                ]}
            ],
            "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        ("user-paste-queued", "/api/session/s1/open") => Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 1.0, "delivery": "queued", "parts": [
                    {"type": "text", "text": format!("Please review {LONG_URL} and fix it "), "collapsed": false},
                    {"type": "text", "text": "pasted payload line 1\npasted payload line 2", "collapsed": true},
                    {"type": "image", "name": "shot.png", "data_url": TINY_PNG_URL, "mime": "image/png"}
                ]}
            ],
            "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        ("diff-only", "/api/session/s1/open") => {
            let diff = "\
--- a/src/main.rs
+++ b/src/main.rs
@@ -10,4 +10,5 @@
 fn main() {
-    let old_value = 1;
-    println!(\"old {old_value}\");
+    let new_value = 2;
+    let second = 3;
+    println!(\"new {new_value} {second}\");
 }";
            Some(serde_json::json!({
                "session": serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
                "messages": [
                    {"id": "u1", "seq": 1, "role": "user", "created": 1.0, "parts": [{"type": "text", "text": "Update main.rs"}]},
                    {"id": "a1", "seq": 2, "role": "assistant", "created": 2.0, "parts": [
                        {"type": "tool_call", "id": "call_edit", "name": "edit", "arguments": r#"{"path":"src/main.rs"}"#}
                    ]},
                    {"id": "t1", "seq": 3, "role": "tool", "created": 3.0, "parts": [
                        {"type": "tool_result", "call_id": "call_edit", "output": "ok", "is_error": false, "diff": diff}
                    ]}
                ],
                "messages_more": false, "turns": [], "starting": null
            }).to_string())
        }
        _ => None,
    };
    match body {
        Some(b) => reply(&mut stream, &b),
        None => { let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"); }
    }
}

struct Run {
    elements: Vec<serde_json::Value>,
    log: Vec<String>,
}

impl Run {
    fn keyed(&self, key: &str) -> bool {
        self.elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
    }
    fn texts(&self) -> Vec<&str> {
        self.elements.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str())).collect()
    }
    fn rect(&self, key: &str) -> [f64; 4] {
        let element = self.elements.iter().find(|e| e["key"] == key).unwrap_or_else(|| {
            let keys: Vec<&str> = self.elements.iter().filter_map(|e| e["key"].as_str()).filter(|k| k.contains("subagent")).collect();
            panic!("missing {key}; subagent keys: {keys:?}")
        });
        let rect = element["rect"].as_array().expect("rect");
        [rect[0].as_f64().unwrap(), rect[1].as_f64().unwrap(), rect[2].as_f64().unwrap(), rect[3].as_f64().unwrap()]
    }
}

fn run_client(name: &str, scenario: &str, size: &str, script: Option<&str>, at: &str, snap: Option<&PathBuf>) -> Run {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    let scen = scenario.to_owned();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let log = seen.clone();
            let s = scen.clone();
            thread::spawn(move || answer(conn, &s, log));
        }
    });
    let dir = std::env::temp_dir().join(format!("nexus-rune-tl-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tree = dir.join("tree.json");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
    cmd.args(["--realtime", "--at", at, "--size", size, "--tree"]).arg(&tree)
        .env("NEXUS_URL", &url).env("NEXUS_RUNE_SESSION", "s1").env("NEXUS10_HOME", &dir);
    if let Some(s) = script {
        let script_file = dir.join("script.json");
        std::fs::write(&script_file, s).unwrap();
        cmd.arg("--script").arg(&script_file);
    }
    if let Some(p) = snap {
        cmd.arg("--snap").arg(p);
    }
    if scenario.ends_with("-light") { cmd.args(["--theme", "light"]); }
    let output = cmd.output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements: value["elements"].as_array().unwrap().clone(), log: log.lock().unwrap().clone() }
}

fn snap_dir() -> PathBuf {
    let d = std::env::temp_dir().join("nexus-rune-timeline2-snaps");
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn table_copy_control_is_present() {
    let snap = snap_dir().join("table-copy.png");
    let r = run_client("table-copy", "table", "1280x800", None, "2.0", Some(&snap));
    assert!(r.elements.iter().any(|e| e.get("label").and_then(|v| v.as_str()) == Some("Copy table")), "{:?}", r.texts());
    assert!(r.texts().contains(&"Timeline parity"), "tab title is missing: {:?}", r.texts());
}

#[test]
fn mermaid_diagram_has_no_card_border() {
    let snap = snap_dir().join("mermaid-flat.png");
    let r = run_client("mermaid-flat", "mermaid", "1280x800", None, "2.0", Some(&snap));
    assert!(r.keyed("card"), "the diagram card is missing: {:?}", r.texts());
    assert!(r.keyed("diagram-copy-source"), "Copy source control missing");
}

#[test]
fn mermaid_full_screen_button_opens_a_zoomable_dialog() {
    let before = run_client("mermaid-full-before", "mermaid", "1280x800", None, "2.0", None);
    let [x, y, w, h] = before.rect("diagram-full-screen");
    assert!(!before.keyed("diagram-canvas"), "the dialog starts closed");
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    let script = format!(r#"[{{"t":1.5,"type":"move","x":{cx},"y":{cy}}},{{"t":1.6,"type":"down","x":{cx},"y":{cy}}},{{"t":1.7,"type":"up","x":{cx},"y":{cy}}}]"#);
    let snap = snap_dir().join("mermaid-full-screen.png");
    let after = run_client("mermaid-full-after", "mermaid", "1280x800", Some(&script), "2.5", Some(&snap));
    assert!(after.keyed("diagram-canvas"), "the full-screen dialog is missing: {:?}", after.texts());
    for key in ["diagram-zoom-in", "diagram-zoom-out", "diagram-fit"] { assert!(after.keyed(key), "{key}"); }
}

#[test]
fn mermaid_hover_edge_label_matches_the_scaled_base_label() {
    let base_snap = snap_dir().join("mermaid-scaled-base.png");
    let base = run_client("mermaid-scaled-base", "mermaid-scaled", "1000x800", None, "3.0", Some(&base_snap));
    let base_rect = base.rect("e:B>D.t0");
    let label = base.elements.iter().find(|e| e["key"] == "e:B>D.t0").expect("scaled edge label");
    assert_eq!(label["text"], "5 GHz Wi-Fi, now preferred", "edge label text: {label}");
    let scale = label["scale"].as_f64().expect("edge label scale");
    assert!(scale < 0.95, "the diagram must be scaled below 1 to exercise the hover fit: scale={scale}");
    let edge = base.rect("hover:e:B>D.0");
    let (x, y) = (edge[0] + 20.0, edge[1] + edge[3] / 2.0);
    let script = format!(r#"[{{"t":2.0,"type":"move","x":{x:.1},"y":{y:.1}}}]"#);
    let hover_snap = snap_dir().join("mermaid-scaled-hover.png");
    let hovered = run_client("mermaid-scaled-hover", "mermaid-scaled", "1000x800", Some(&script), "3.0", Some(&hover_snap));
    let hover_label = hovered.elements.iter()
        .find(|e| e["key"] == "t0" && e["text"] == "5 GHz Wi-Fi, now preferred"
            && e["path"].as_str().is_some_and(|p| p.contains("/hover:e:B>D.0/") && p.ends_with("/t0")))
        .expect("hover label for the hovered edge");
    assert!(hover_label["opacity"].as_f64().unwrap_or(0.0) > 0.9, "the hovered edge label is not lit: {hover_label}");
    let hover_path = hover_label["path"].as_str().expect("hover label path");
    let parent_path = hover_path.rsplit_once('/').expect("hover label parent").0;
    let parent_scale = hovered.elements.iter()
        .find(|e| e["path"] == parent_path).expect("hover label parent element")["scale"].as_f64().unwrap();
    assert!((parent_scale - 1.0).abs() < 0.01,
        "the hover label must carry the diagram scale itself, not sit inside a scaled container: parent scale={parent_scale}");
    let base_png = rune::image::png_rgba8(&std::fs::read(&base_snap).expect("base snapshot"))
        .expect("base snapshot PNG decodes");
    let hover_png = rune::image::png_rgba8(&std::fs::read(&hover_snap).expect("hover snapshot"))
        .expect("hover snapshot PNG decodes");
    let pixel_scale = base_png.width() as f64 / base.rect("kit-root")[2];
    let rgb = |img: &rune::image::RgbaImage, x: u32, y: u32| -> [u8; 3] {
        let p = img.get_pixel(x, y);
        [p[0], p[1], p[2]]
    };
    let columns = |img: &rune::image::RgbaImage, x0: f64, x1: f64, min_rows: usize| -> Vec<f64> {
        let ya = (base_rect[1] * pixel_scale).floor().max(0.0) as u32;
        let yb = ((base_rect[1] + base_rect[3]) * pixel_scale).ceil().min(img.height() as f64) as u32;
        let xa = (x0 * pixel_scale).floor().max(0.0) as u32;
        let xb = (x1 * pixel_scale).ceil().min(img.width() as f64) as u32;
        (xa..xb).filter(|&x| {
            (ya..yb).filter(|&y| rgb(img, x, y).into_iter().max().unwrap() > 180).count() >= min_rows
        }).map(|x| x as f64 / pixel_scale).collect()
    };
    let base_ink = columns(&base_png, base_rect[0], base_rect[0] + base_rect[2], 2);
    let base_start = *base_ink.first().expect("base label ink");
    let base_end = *base_ink.last().unwrap();
    let ya = (base_rect[1] * pixel_scale).floor().max(0.0) as u32;
    let yb = ((base_rect[1] + base_rect[3]) * pixel_scale).ceil().min(hover_png.height() as f64) as u32;
    let xa = ((base_rect[0] - 40.0).max(0.0) * pixel_scale).floor() as u32;
    let xb = ((base_rect[0] + base_rect[2] + 40.0) * pixel_scale).ceil().min(hover_png.width() as f64) as u32;
    let mut counts = std::collections::HashMap::new();
    for y in ya..yb {
        for x in (base_rect[0] * pixel_scale).ceil() as u32..((base_rect[0] + base_rect[2]) * pixel_scale).floor() as u32 {
            *counts.entry(rgb(&hover_png, x, y)).or_insert(0usize) += 1;
        }
    }
    let fill = *counts.iter().max_by_key(|(_, n)| **n).expect("label pixels").0;
    let mut best = (0u32, 0u32, 0u32);
    for y in ya..yb {
        let mut start = None;
        for x in xa..xb {
            let matches = rgb(&hover_png, x, y) == fill;
            if matches && start.is_none() { start = Some(x); }
            if !matches && let Some(s) = start.take() {
                if x - s > best.0 { best = (x - s, s, x); }
            }
        }
        if let Some(s) = start.take() {
            if xb - s > best.0 { best = (xb - s, s, xb); }
        }
    }
    assert!(best.0 as f64 / pixel_scale > base_rect[2] * 0.5,
        "highlight box fill not found around hovered label: best run {best:?} px at scale {pixel_scale}");
    let (box_left, box_right) = (best.1 as f64 / pixel_scale - 1.5, best.2 as f64 / pixel_scale + 1.5);
    let hover_ink = columns(&hover_png, box_left + 1.5, box_right - 1.5, 2);
    let hover_start = *hover_ink.first().expect("hovered label ink");
    let hover_end = *hover_ink.last().unwrap();
    assert!((hover_start - base_start).abs() <= 1.5,
        "hovered label ink starts at {hover_start}pt, base label ink at {base_start}pt (hover ink {hover_start}..{hover_end}, base ink {base_start}..{base_end}, box {box_left}..{box_right}, scale {scale})");
    let outside_left = columns(&hover_png, box_left - 10.0, box_left, 5);
    let outside_right = columns(&hover_png, box_right, box_right + 40.0, 5);
    assert!(outside_left.is_empty() && outside_right.is_empty(),
        "hovered label ink is not inside its highlight box {box_left}..{box_right}: left={outside_left:?}, right={outside_right:?} (hover ink {hover_start}..{hover_end}, base ink {base_start}..{base_end}, scale {scale})");
}

#[test]
fn compact_subagent_notice_icon_is_centred_on_its_label() {
    let snap = snap_dir().join("subagent-icon-alignment-light.png");
    let r = run_client("icon-centre", "child-icons-light", "1200x800", None, "2", Some(&snap));
    let icon = r.rect("subagent-icon:n_sub");
    let label = r.rect("subagent-label:n_sub");
    let icon_centre = icon[1] + icon[3] / 2.0;
    let label_centre = label[1] + label[3] / 2.0;
    assert!((icon_centre - label_centre).abs() <= 1.0,
        "icon centre {icon_centre} and label centre {label_centre} differ by more than 1px: icon {icon:?}, label {label:?}");
    assert!(icon[3] <= 12.0, "the icon is a fixed-size dots glyph, not a text line box: {icon:?}");
}

#[test]
fn table_hover_and_long_tab_title_snapshots() {
    let table_snap = snap_dir().join("table-copy-hover.png");
    let hover_table = r#"[{"t":1.5,"type":"move","x":400,"y":270}]"#;
    let table = run_client("table-hover", "table", "1280x800", Some(hover_table), "2.1", Some(&table_snap));
    assert!(table.keyed("table-copy"));
    // A long title truncates at the end; hovering no longer scrolls it.
    let tab_snap = snap_dir().join("tab-truncation-hover.png");
    let hover_tab = r#"[{"t":1.5,"type":"move","x":400,"y":65}]"#;
    let tab = run_client("tab-truncation", "table-long", "1280x800", Some(hover_tab), "2.8", Some(&tab_snap));
    assert!(tab.keyed("tab-title"));
    assert!(tab.elements.iter().any(|e| e["key"].as_str().is_some_and(|k| k.starts_with("tab-close:"))),
        "the hovered tab shows its close button");
}

#[test]
fn user_long_message_pastes_chips_and_image_preview_work() {
    let r = run_client("user-base", "full", "1280x1100", None, "2.0", None);
    assert!(r.keyed("user-full:u1"), "long user message toggle missing: {:?}", r.texts());
    assert!(r.texts().contains(&"▸ show full message (sent whole)"));
    assert!(r.keyed("chip0"), "pasted marker chip missing");

    let r_exp = run_client("user-expand", "full", "1280x1100", Some(r#"[{"t":1.5,"type":"scroll","x":700,"y":300,"dy":15000,"dur":0.3},{"t":2.2,"type":"tap","key":"user-full:u1"}]"#), "2.7", None);
    assert!(r_exp.texts().contains(&"▾ collapse message"));

    // In the full scenario, the user message is at the top of the timeline above notices/tools.
    // Test paste chip, inline chip, and image preview in a compact user-only scenario where the
    // user band sits directly in the viewport without scrolling.
    let r_paste = run_client("user-paste", "user-only", "1280x800", Some(r#"[{"t":1.5,"type":"tap","key":"chip0"}]"#), "2.1", None);
    assert!(r_paste.keyed("context-detail-text"), "paste dialog did not open: {:?}", r_paste.texts());
    assert!(r_paste.texts().iter().any(|t| t.contains("pasted payload line 1")), "{:?}", r_paste.texts());

    let r_chip = run_client("user-chip", "user-only", "1280x800", Some(r#"[{"t":1.5,"type":"tap","key":"inline-chip-2"}]"#), "2.1", None);
    assert!(r_chip.keyed("context-detail-text"), "inline chip dialog did not open: {:?}", r_chip.texts());
    assert!(r_chip.texts().iter().any(|t| t.contains("[element 1: button.primary]")), "{:?}", r_chip.texts());

    let r_img = run_client("user-img", "user-only", "1280x800", Some(r#"[{"t":1.5,"type":"tap","key":"image-0"}]"#), "2.1", None);
    assert!(r_img.keyed("image-preview-close"), "image preview close button missing: {:?}", r_img.texts());
    assert!(r_img.texts().contains(&"shot.png"), "image preview title missing: {:?}", r_img.texts());
}

#[test]
fn notices_subagent_done_modal_fork_and_sidechain_work() {
    let ctx_script = r#"[{"t":1.5,"type":"scroll","x":700,"y":300,"dy":2000,"dur":0.2},{"t":1.9,"type":"scroll","x":700,"y":300,"dy":-100,"dur":0.1},{"t":2.1,"type":"tap","key":"n_ctx"}]"#;
    let r_ctx = run_client("notice-ctx", "full", "1280x960", Some(ctx_script), "2.6", None);
    assert!(r_ctx.keyed("context-detail-text"), "context notice modal did not open: {:?}", r_ctx.texts());
    assert!(r_ctx.texts().iter().any(|t| t.contains("Summarize what was accomplished so far.")));

    let sub_snap = snap_dir().join("subagent-done-modal.png");
    let sub_script = r#"[{"t":1.5,"type":"scroll","x":700,"y":300,"dy":2000,"dur":0.2},{"t":1.9,"type":"scroll","x":700,"y":300,"dy":-100,"dur":0.1},{"t":2.1,"type":"tap","key":"n_sub"}]"#;
    let r_sub = run_client("notice-sub", "full", "1280x960", Some(sub_script), "2.6", Some(&sub_snap));
    assert!(r_sub.keyed("subagent-done-exact"), "subagent done modal missing: {:?}", r_sub.texts());
    assert!(r_sub.keyed("subagent-open-session"), "Open session button missing");
    assert!(r_sub.texts().iter().any(|t| t.contains("Parsed 42 files cleanly.")));

    let open_sub = r#"[{"t":1.5,"type":"scroll","x":700,"y":300,"dy":2000,"dur":0.2},{"t":1.9,"type":"scroll","x":700,"y":300,"dy":-100,"dur":0.1},{"t":2.1,"type":"tap","key":"n_sub"},{"t":2.4,"type":"tap","key":"subagent-open-session"}]"#;
    let r_open_sub = run_client("notice-sub-open", "full", "1280x960", Some(open_sub), "3.0", None);
    assert!(r_open_sub.log.iter().any(|l| l.contains("/api/session/c1/open")), "did not open c1: {:?}", r_open_sub.log);

    let r_tools = run_client("fork-side", "full", "1280x800", None, "2.0", None);
    assert!(r_tools.keyed("open-fork:call_fork"), "open fork button missing: {:?}", r_tools.texts());
    assert!(r_tools.texts().iter().any(|t| t.contains("Claude subagent · Explore · Find routes")));

    let fork_script = r#"[{"t":1.5,"type":"tap","key":"open-fork:call_fork"}]"#;
    let r_fork = run_client("fork-open", "full", "1280x800", Some(fork_script), "2.5", None);
    assert!(r_fork.log.iter().any(|l| l.contains("/api/session/f1/open")), "did not open f1: {:?}", r_fork.log);
}

#[test]
fn waiting_denied_duration_and_side_by_side_diff_render_and_snapshot() {
    let wait_snap = snap_dir().join("waiting-denied-tool-row.png");
    let r_wait = run_client("wait-deny", "waiting-denied", "1280x800", None, "2.0", Some(&wait_snap));
    let texts = r_wait.texts();
    assert!(texts.contains(&"waiting"), "waiting tool state missing: {texts:?}");
    assert!(texts.contains(&"denied"), "denied tool state missing: {texts:?}");
    assert!(texts.iter().any(|t| t.contains("1 denied")), "denied count missing in group header: {texts:?}");
    assert!(texts.contains(&"3.4s"), "bash duration missing: {texts:?}");

    let diff_snap = snap_dir().join("side-by-side-diff.png");
    let r_diff = run_client("split-diff", "diff-only", "1280x800", None, "2.0", Some(&diff_snap));
    let diff_texts = r_diff.texts();
    assert!(diff_texts.iter().any(|t| t.contains("let old_value = 1;")));
    assert!(diff_texts.iter().any(|t| t.contains("let new_value = 2;")));
    assert!(diff_texts.contains(&"10") && diff_texts.contains(&"11") && diff_texts.contains(&"12"), "line numbers missing: {diff_texts:?}");
}

#[test]
fn a_sent_paste_shows_inline_in_order_and_opens_its_full_text() {
    let snap = snap_dir().join("paste-inline-light.png");
    let r = run_client("paste-inline", "paste-mid-light", "1000x600", None, "2.0", Some(&snap));
    let chip = r.rect("chip0");
    let prose = r.elements.iter().find(|e| e["key"] == "chip0").unwrap()["textStyle"].clone();
    assert!(prose["family"] == "Allo" && prose["size"] == 16.0, "the marker uses the message's own font: {prose}");
    assert!(r.texts().contains(&"Please review [Pasted ~10 tokens] and fix it"), "one run of text: {:?}", r.texts());
    assert!(r.texts().contains(&"[Pasted ~3 tokens]"), "paste-only message is just the marker: {:?}", r.texts());
    let line = r.rect("user-text:u1");
    assert!(line[3] < 30.0, "a single line, no extra block: {line:?}");
    assert!(chip[1] >= line[1] - 0.5 && chip[1] + chip[3] <= line[1] + line[3] + 0.5, "the marker sits on the text line: {chip:?} in {line:?}");

    let open = run_client("paste-inline-open", "paste-mid", "1000x600", Some(r#"[{"t":1.5,"type":"tap","key":"chip0"}]"#), "2.1", None);
    assert!(open.keyed("context-detail-text"), "dialog did not open: {:?}", open.texts());
    assert!(open.texts().iter().any(|t| t.contains("pasted payload line 1")), "{:?}", open.texts());
}

#[test]
fn pasted_text_modal_is_large_prose_and_scrolls() {
    let snap = snap_dir().join("paste-modal-long-light.png");
    let r = run_client("paste-modal", "paste-long-light", "1800x1100", Some(r#"[{"t":1.5,"type":"tap","key":"chip0"}]"#), "2.1", Some(&snap));
    let body = r.elements.iter().find(|e| e["key"] == "context-detail-text").expect("modal body");
    let user = run_client("paste-modal-ref", "paste-long-light", "1800x1100", None, "2.0", None);
    let reference = user.elements.iter().find(|e| e["key"] == "chip0").expect("timeline user text");
    for field in ["family", "size", "weight"] {
        assert_eq!(body["textStyle"][field], reference["textStyle"][field], "{field}: {body} vs {reference}");
    }
    assert_eq!(body["textStyle"]["size"], 16.0);
    let scroll = r.rect("context-detail-scroll");
    let modal = r.rect("text-detail-dialog");
    assert!(modal[2] >= 1800.0 * 0.85, "modal is wide: {modal:?}");
    let title = r.elements.iter().find(|e| e["text"] == "Pasted text").expect("title");
    let (tx, bx) = (title["rect"][0].as_f64().unwrap(), r.rect("context-detail-text")[0] as f64);
    assert!((tx - bx).abs() <= 1.0, "body left edge matches the title: {tx} vs {bx}");
    assert!(r.rect("context-detail-text")[3] > scroll[3], "content overflows its scroll area");
}

#[test]
fn read_preview_wrapped_line_hangs_under_its_indent() {
    let snap = snap_dir().join("read-wrap-hang-light.png");
    // The tool is open by default at high detail; tapping it would close it.
    let r = run_client("read-wrap", "read-wrap-light", "700x700", None, "2.2", Some(&snap));
    let line = r.elements.iter().find(|e| e["text"].as_str().is_some_and(|t| t.starts_with("let message"))).expect("indented read line");
    assert!(line["rect"][3].as_f64().unwrap_or(0.0) > 30.0, "wraps: {line}");
    let pad = line["rect"][2].as_f64().unwrap() - line["textSize"][0].as_f64().unwrap();
    assert!(pad >= 8.0 * 7.0, "the 8-space indent is padding, so wrapped rows hang under it: {line}");
}

#[test]
fn ask_preview_is_one_prose_line_in_the_header() {
    for (name, scenario) in [("ask-row-light", "ask-long-light"), ("ask-row-dark", "ask-long")] {
        let snap = snap_dir().join(format!("{name}.png"));
        let r = run_client(name, scenario, "1440x900", None, "4.0", Some(&snap));
        let texts = r.texts();
        let preview = texts.iter().find(|t| t.starts_with("Here's the plan")).unwrap_or_else(|| panic!("{name}: ask preview missing: {texts:?}"));
        assert!(!preview.contains('\n'), "{name}: the ask preview is one line: {preview:?}");
        let arg = r.elements.iter().find(|e| e["text"].as_str() == Some(*preview)).expect("preview element");
        assert!(arg["rect"][3].as_f64().unwrap() <= 24.0, "{name}: the preview fits the header line: {arg}");
        assert_eq!(arg["textStyle"]["family"], "Allo", "{name}: the preview is prose, not mono: {arg}");
    }
}

#[test]
fn fork_control_sits_beside_copy_asks_first_and_opens_the_draft() {
    let shots = std::env::var("P90_FORK_SHOTS").ok().map(PathBuf::from);
    let shot = |name: &str| shots.as_ref().map(|d| { std::fs::create_dir_all(d).unwrap(); d.join(name) });
    for (scenario, tag) in [("fork", "dark"), ("fork-light", "light")] {
        let measure = run_client("fork-measure", scenario, "1440x900", None, "2.0", None);
        let band = measure.rect("user-actions:u2");
        let hover = format!(r#"[{{"t":1.5,"type":"move","x":{},"y":{}}}]"#, band[0] + band[2] - 20.0, band[1] + band[3] / 2.0);
        let r = run_client("fork-hover", scenario, "1440x900", Some(&hover), "2.4", shot(&format!("rune-fork-beside-copy-{tag}.png")).as_ref());
        let (copy, fork) = (r.rect("user-copy:u2"), r.rect("user-fork:u2"));
        assert!(fork[0] < copy[0] && (fork[1] - copy[1]).abs() < 1.0, "Fork sits beside Copy: {fork:?} {copy:?}");
        assert!(!r.log.iter().any(|l| l.contains("/fork")), "hovering requests nothing");

        let ask = r#"[{"t":1.5,"type":"tap","key":"user-fork:u2"}]"#;
        let r = run_client("fork-ask", scenario, "1440x900", Some(ask), "2.4", shot(&format!("rune-fork-confirm-{tag}.png")).as_ref());
        let texts = r.texts().join(" | ");
        assert!(texts.contains("Fork from this message") && texts.contains("Message: “Rewrite")
            && texts.contains("a new session"), "{texts}");
        assert!(!r.log.iter().any(|l| l.starts_with("POST") && l.contains("/fork")), "asking sends nothing");

        let cancel = r#"[{"t":1.5,"type":"tap","key":"user-fork:u2"},{"t":2.0,"type":"tap","key":"cancel"}]"#;
        let r = run_client("fork-cancel", scenario, "1440x900", Some(cancel), "2.8", None);
        assert!(!r.log.iter().any(|l| l.contains("/fork")), "Cancel makes no request: {:?}", r.log);

        // Keyboard path: focus the user message row and press f, then Confirm.
        let keys = r#"[{"t":1.5,"type":"tap","key":"user-band:u2"},{"t":1.9,"type":"key","name":"f"}]"#;
        let kb = run_client("fork-key", scenario, "1440x900", Some(keys), "2.6", None);
        assert!(kb.texts().iter().any(|t| t.contains("Fork from this message")), "the f key asks: {:?}", kb.texts());
        assert!(!kb.log.iter().any(|l| l.starts_with("POST") && l.ends_with("/fork")), "f sends nothing before Confirm: {:?}", kb.log);

        let confirm = r#"[{"t":1.5,"type":"tap","key":"user-fork:u2"},{"t":2.0,"type":"tap","key":"ok"}]"#;
        let r = run_client("fork-confirm", scenario, "1440x900", Some(confirm), "3.6", shot(&format!("rune-fork-draft-{tag}.png")).as_ref());
        assert_eq!(r.log.iter().filter(|l| l.starts_with("POST") && l.ends_with("/api/session/s1/fork")).count(), 1, "{:?}", r.log);
        assert!(r.log.iter().any(|l| l.contains("/api/session/fk1/open")), "the new session opens: {:?}", r.log);
        assert!(!r.log.iter().any(|l| l.starts_with("POST") && (l.ends_with("/prompt") || l.ends_with("/continue"))), "no run starts: {:?}", r.log);
        assert!(r.keyed("timeline-content:fk1"), "the new session is open: {:?}", r.log);
        assert!(r.texts().iter().any(|t| t.contains("Rewrite [Pasted ~4 tokens]")), "draft text is in the composer");
        assert!(r.keyed("thumb-restored-0"), "the image attachment chip is in the composer");
    }
}

#[test]
fn long_inline_code_wraps_inside_the_column_at_both_widths() {
    let long_path = format!("src/{}", "module".repeat(25));
    let long_ident = "x".repeat(200);
    let mut runs = Vec::new();
    for (size, width, tag) in [("1440x900", 1440.0, "1440"), ("700x900", 700.0, "700")] {
        let snap = snap_dir().join(format!("inline-code-wrap-{tag}.png"));
        let r = run_client(&format!("inline-code-{tag}"), "inline-code", size, None, "2.0", Some(&snap));
        runs.push((tag, width, r));
    }
    for (tag, width, r) in runs {
        for token in [LONG_INLINE, LONG_URL, long_path.as_str(), long_ident.as_str()] {
            let el = r.elements.iter().find(|e| e["text"].as_str().is_some_and(|t| t.contains(token)))
                .unwrap_or_else(|| panic!("{tag}: missing long inline code {token:?}: {:?}", r.texts()));
            let rect = el["rect"].as_array().expect("rect");
            let size = el["textSize"].as_array().expect("textSize");
            let (rect_w, text_w, text_h) = (rect[2].as_f64().unwrap(), size[0].as_f64().unwrap(), size[1].as_f64().unwrap());
            assert!(text_w <= rect_w + 1.0, "{tag}: inline code overflows the {rect_w}px column at {width}px wide: text width {text_w}");
            assert!(text_h > 24.0, "{tag}: inline code did not wrap onto multiple lines: height {text_h}");
        }
        assert!(r.texts().iter().any(|t| t.contains(LONG_INLINE)), "{tag}: the inline code text changed: {:?}", r.texts());
    }
}

fn rects_intersect(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

fn text_element<'a>(r: &'a Run, key: &str) -> &'a serde_json::Value {
    r.elements.iter().find(|e| e["key"].as_str().is_some_and(|k| k == key || k.starts_with(&format!("{key}:"))))
        .unwrap_or_else(|| panic!("missing text element {key}: {:?}", r.texts()))
}

fn assert_user_text_layout(r: &Run, tag: &str, key: &str) {
    let band = r.rect("user-band:u1");
    let meta = r.rect("user-meta:u1");
    let el = text_element(r, key);
    let v: Vec<f64> = el["rect"].as_array().expect("rect").iter().map(|n| n.as_f64().unwrap()).collect();
    let text = [v[0], v[1], v[2], v[3]];
    let size = el["textSize"].as_array().expect("textSize");
    let (text_w, text_h) = (size[0].as_f64().unwrap(), size[1].as_f64().unwrap());
    assert!(text[0] >= band[0] && text[0] + text[2] <= band[0] + band[2] + 0.5,
        "{tag}: text rect {text:?} runs outside band {band:?}");
    assert!(text_w <= text[2] + 1.0, "{tag}: text glyphs {text_w} overflow rect {text:?}");
    assert!(text_h > 24.0, "{tag}: long text did not wrap: {text_w}x{text_h}");
    assert!(!rects_intersect(text, meta), "{tag}: text {text:?} intersects label {meta:?}");
    assert!((band[0] + band[2] - (meta[0] + meta[2]) - 16.0).abs() <= 0.5,
        "{tag}: label {meta:?} is not flush with the 16 px inset in band {band:?}");
    for action in ["user-copy:u1", "user-fork:u1"] {
        let a = r.rect(action);
        assert!(!rects_intersect(text, a), "{tag}: text {text:?} intersects {action} {a:?}");
    }
}

#[test]
fn user_message_text_wraps_inside_its_band_and_clears_the_label_at_every_width() {
    // Pane widths ~500, ~590 and ~1000 px (window = pane + 40 px rail + 272 px left sidebar;
    // the reading column caps at 946 px, so the widest band is 936 px).
    let widths = [
        ("500", "812x800", "user-text:u1:0"),
        ("590", "902x800", "user-text:u1:0"),
        ("1000", "1312x800", "user-text:u1:0"),
    ];
    for (label, size, key) in widths {
        let r = run_client(&format!("user-wrap-{label}"), "browser-comment", size, None, "2.0", None);
        assert_user_text_layout(&r, &format!("browser-comment pane {label}"), key);
        let r = run_client(&format!("user-url-{label}"), "user-long-url", size, None, "2.0", None);
        assert_user_text_layout(&r, &format!("plain long URL pane {label}"), "user-text:u1");
        let text_h = text_element(&r, "user-text:u1")["textSize"][1].as_f64().unwrap();
        assert!(text_h >= 47.5, "pane {label}: the unbroken URL did not break inside itself: height {text_h}");
        let r = run_client(&format!("user-paste-{label}"), "user-paste-queued", size, None, "2.0", None);
        assert_user_text_layout(&r, &format!("paste+image queued pane {label}"), "user-text:u1");
    }
    // Below the width that fits both the label and a readable text column, the label moves onto
    // its own line above the text, still right-aligned, and the hover buttons clear the text.
    let r = run_client("user-wrap-narrow-label", "browser-comment", "600x800", None, "2.0", None);
    assert_user_text_layout(&r, "narrow label line", "user-text:u1:0");
    let meta = r.rect("user-meta:u1");
    let text = r.rect("user-text:u1:0");
    assert!(meta[1] + meta[3] <= text[1], "narrow: label {meta:?} is not above text {text:?}");
}

fn assert_rect(r: &Run, key: &str, want: [f64; 4], tag: &str) {
    let got = r.rect(key);
    for i in 0..4 {
        assert!((got[i] - want[i]).abs() <= 0.6, "{tag}: {key} moved from {want:?} to {got:?}");
    }
}

#[test]
fn user_message_normal_width_layout_is_unchanged() {
    let r = run_client("normal-only", "user-only", "1280x800", None, "2.0", None);
    assert_rect(&r, "user-band:u1", [344.0, 133.0, 904.0, 166.0], "1280 short message");
    assert_rect(&r, "user-text:u1:0", [360.0, 143.0, 59.3, 24.0], "1280 short message");
    assert_rect(&r, "chip0", [423.3, 147.0, 148.8, 20.0], "1280 short message");
    assert_rect(&r, "inline-chip-2", [576.1, 147.0, 192.0, 20.0], "1280 short message");
    assert_rect(&r, "image-0", [360.0, 173.0, 96.0, 116.0], "1280 short message");
    let band = r.rect("user-band:u1");
    let meta = r.rect("user-meta:u1");
    assert!((meta[1] - 143.0).abs() <= 0.6, "1280: label moved: {meta:?}");
    assert!((band[0] + band[2] - (meta[0] + meta[2]) - 16.0).abs() <= 0.5, "1280: label inset: {meta:?}");

    let r = run_client("normal-comment", "browser-comment", "1440x900", None, "2.0", None);
    assert_rect(&r, "user-band:u1", [403.0, 133.0, 946.0, 238.0], "1440 browser comment");
    assert_rect(&r, "user-text:u1:0", [419.0, 143.0, 701.2, 72.0], "1440 browser comment");
    assert_rect(&r, "inline-chip-1", [419.0, 219.0, 343.2, 20.0], "1440 browser comment");
    assert_rect(&r, "inline-chip-2", [766.2, 219.0, 76.8, 20.0], "1440 browser comment");
    assert_rect(&r, "image-0", [419.0, 245.0, 96.0, 116.0], "1440 browser comment");
    let band = r.rect("user-band:u1");
    let meta = r.rect("user-meta:u1");
    assert!((meta[1] - 143.0).abs() <= 0.6, "1440: label moved: {meta:?}");
    assert!((band[0] + band[2] - (meta[0] + meta[2]) - 16.0).abs() <= 0.5, "1440: label inset: {meta:?}");
}

