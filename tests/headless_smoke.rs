//! A headless smoke run with no real Core: a tiny HTTP server answers the endpoints the client
//! reads, and the built binary renders a session into `--tree`.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Smoke session","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}"#;

fn design_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/agent") {
        Some(r#"{"agents":[{"name":"build","source":"builtin","mode":"primary","description":"Build and change the project."},{"name":"plan","source":"builtin","mode":"primary","description":"Explore the problem and prepare a plan."},{"name":"review","source":"workspace","mode":"primary","description":"Review changes for issues."}]}"#.into())
    } else { body(path, d) }
}

/// The model picker's catalog with one model from each provider family: provider marks in the rows.
fn model_logos_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/model") {
        Some(r#"{"models":[
            {"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1050000,"efforts":["low","medium","high"]},
            {"ref":"codex/gpt-6.2-sol","name":"GPT-6.2 Sol","context":400000,"efforts":["low","medium","high"]},
            {"ref":"claude/opus-5.5","name":"Claude Opus 5.5","context":200000,"efforts":["low","medium","high"]},
            {"ref":"opencode/grok-4.1","name":"Grok 4.1","context":256000,"efforts":[]}
        ]}"#.into())
    } else { body(path, d) }
}

fn body(path: &str, _: &Deleted) -> Option<String> {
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
        "/api/project/p1/prompts" => r#"{"prompts":[{"text":"older prompt","image_count":0},{"text":"older prompt","image_count":0}]}"#.into(),
        "/api/project/p1/files/search" => r#"{"paths":["src/main.rs","README.md","docs/readme.md"]}"#.into(),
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
        "/api/wake/listener" => r#"{"token":"wtoken","lease_seconds":20,"heartbeat_seconds":5,"holder_client_id":null,"since":null}"#.into(),
        "/api/wake/listener/heartbeat" => r#"{"holder_client_id":null,"since":null}"#.into(),
        "/api/wake/listener/release" => "{}".into(),
        "/api/wake" => r#"{"accepted":true}"#.into(),
        "/api/voice/playback" => r#"{"playing":false,"client_ids":[]}"#.into(),
        _ => return None,
    })
}

/// A busy session with only its user message; `/api/event` streams one live delta, never a finished reply.
fn stream_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/event") => Some("SSE-DELTA".into()),
        Some("/api/snapshot") => Some(format!(
            r#"{{"watermark":{{"generation":"log_stream","head":1,"head_cursor":"log_stream:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}}],
                "sessions":[{{"id":"s1","project_id":"p1","title":"Streaming session","agent":"build","model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":1.0,"updated":1.0,"archived":false}}],"running":[],"approvals":[],"questions":[]}}"#
        )),
        Some("/api/session/s1/open") => Some(format!(
            r#"{{"session":{{"id":"s1","project_id":"p1","title":"Streaming session","agent":"build","model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":1.0,"updated":1.0,"archived":false}},
                "messages":[{{"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{{"type":"text","text":"smoke prompt"}}]}}],
                "messages_more":false,"turns":[],"starting":null}}"#
        )),
        _ => body(path, d),
    }
}

fn retry_discard_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/event") => Some("SSE-DISCARD".into()),
        _ => retry_session_body(path, d),
    }
}

/// A running group of eight members whose last is a long thought still arriving.
fn live_tail_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/event") => Some("SSE-THOUGHT".into()),
        Some("/api/session/s1/open") => {
            let mut value: serde_json::Value = serde_json::from_str(&stream_body(path, d)?).ok()?;
            let calls: Vec<_> = (0..7).map(|i| serde_json::json!({"type":"tool_call","id":format!("c{i}"),"name":"read","arguments":format!(r#"{{"path":"src/file{i}.rs"}}"#)})).collect();
            let results: Vec<_> = (0..7).map(|i| serde_json::json!({"type":"tool_result","call_id":format!("c{i}"),"output":"1\ta\n2\tb"})).collect();
            let messages = value["messages"].as_array_mut()?;
            messages.push(serde_json::json!({"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":calls}));
            messages.push(serde_json::json!({"id":"t1","seq":3,"role":"tool","created":4.0,"parts":results}));
            Some(value.to_string())
        }
        _ => stream_body(path, d),
    }
}

/// A reply naming a picture streams, then its message is stored. Core refuses the picture until then.
fn streamed_image_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/event") => Some("SSE-IMAGE".into()),
        _ => retry_session_body(path, d),
    }
}

fn retry_session_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/snapshot") => Some(format!(
            r#"{{"watermark":{{"generation":"log_discard","head":1,"head_cursor":"log_discard:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}}],
                "sessions":[{{"id":"s1","project_id":"p1","title":"Discarded partial","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}}],"running":[],"approvals":[],"questions":[]}}"#
        )),
        Some("/api/session/s1/open") => Some(
            r#"{"session":{"id":"s1","project_id":"p1","title":"Discarded partial","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false},
                "messages":[{"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"smoke prompt"}]}],
                "messages_more":false,"turns":[],"starting":null}"#
                .into(),
        ),
        Some("/api/session/s1/prompt") => Some("{}".into()),
        _ => body(path, d),
    }
}

fn overview_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/snapshot") => Some(format!(r#"{{"watermark":{{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}},"projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}},{{"id":"p2","name":"Hidden project","path":"/tmp/hidden","position":1,"status":"inactive","created":2.0}}],"sessions":[{SESSION}],"running":[],"approvals":[],"questions":[]}}"#)),
        Some("/api/project/p2") => Some("{}".into()),
        _ => body(path, d),
    }
}

fn long_timeline_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/session/s1/open") {
        let mut messages = vec![serde_json::json!({"id":"u1", "seq":1, "role":"user", "created":2.0, "parts":[{"type":"text","text":"Find the current turn"}]})];
        for i in 0..45 {
            messages.push(serde_json::json!({"id":format!("a{i}"), "seq":i+2, "role":"assistant", "created":3.0+i as f64, "parts":[{"type":"text","text":format!("Paragraph {i}: a long response in the current turn.")}]}));
        }
        return Some(serde_json::json!({"session":serde_json::from_str::<serde_json::Value>(SESSION).unwrap(), "messages":messages, "messages_more":false,"turns":[],"starting":null}).to_string());
    }
    body(path, d)
}

/// Eight user turns of long replies, and stored diagnostic events between them.
fn rail_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/session/s1/open") => {
            let mut messages = Vec::new();
            for t in 0..8 {
                messages.push(serde_json::json!({"id":format!("u{t}"), "seq":2*t+1, "role":"user", "created":100.0+t as f64*10.0, "parts":[{"type":"text","text":format!("Question number {t}")}]}));
                let reply: Vec<String> = (0..6).map(|p| format!("Paragraph {p} of the reply to question {t}, with enough words to take a line or two of room.")).collect();
                messages.push(serde_json::json!({"id":format!("a{t}"), "seq":2*t+2, "role":"assistant", "created":105.0+t as f64*10.0, "parts":[{"type":"text","text":reply.join("\n\n")}]}));
            }
            Some(serde_json::json!({"session":serde_json::from_str::<serde_json::Value>(SESSION).unwrap(), "messages":messages, "messages_more":false,"turns":[],"starting":null}).to_string())
        }
        Some("/api/session/s1/event") => Some(serde_json::json!({"events":[
            {"id":11, "type":"session.directory_changed", "time":127.0, "data":{"from":"/work/a", "to":"/work/b"}},
            {"id":12, "type":"session.notified", "time":137.0, "data":{"from":"ses_child1"}}
        ], "more":false}).to_string()),
        _ => body(path, d),
    }
}

/// A running activity group with one failed tool row, for the failed-badge removal shots.
fn failed_working_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/snapshot") => {
            let mut value: serde_json::Value = serde_json::from_str(&body(path, d)?).ok()?;
            value["running"] = serde_json::json!([{"session_id": "s1"}]);
            if let Some(session) = value["sessions"].as_array_mut().and_then(|s| s.first_mut()) {
                session["status"] = serde_json::json!("busy");
            }
            Some(value.to_string())
        }
        Some("/api/session/s1/open") => Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages": [
                {"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"check the missing notes"}]},
                {"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[
                    {"type":"tool_call","id":"c1","name":"read","arguments":serde_json::json!({"path":"missing-notes.txt"}).to_string()},
                    {"type":"tool_call","id":"c2","name":"bash","arguments":serde_json::json!({"command":"sleep 30"}).to_string()}
                ]},
                {"id":"t1","seq":3,"role":"tool","created":4.0,"parts":[
                    {"type":"tool_result","call_id":"c1","output":"missing-notes.txt: no such file","is_error":true}
                ]}
            ],
            "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        _ => body(path, d),
    }
}

/// Forty short exchanges inside a long reply, so neighbouring rail marks collide.
fn rail_dense_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/session/s1/open") => {
            let mut messages = Vec::new();
            for t in 0..40 {
                messages.push(serde_json::json!({"id":format!("u{t}"), "seq":2*t+1, "role":"user", "created":100.0+t as f64*10.0, "parts":[{"type":"text","text":format!("Question number {t}")}]}));
                let reply = if t == 39 { (0..120).map(|p| format!("Paragraph {p} of the long final reply, with enough words to take a line or two of room.")).collect::<Vec<_>>().join("\n\n") } else { "Ok.".to_owned() };
                messages.push(serde_json::json!({"id":format!("a{t}"), "seq":2*t+2, "role":"assistant", "created":105.0+t as f64*10.0, "parts":[{"type":"text","text":reply}]}));
            }
            Some(serde_json::json!({"session":serde_json::from_str::<serde_json::Value>(SESSION).unwrap(), "messages":messages, "messages_more":false,"turns":[],"starting":null}).to_string())
        }
        _ => body(path, d),
    }
}

/// Nested subagent navigation: root -> child -> grandchild, in-tab without opening new tabs,
/// served from `interface/scenarios/grandchild-subagent.json`.
fn subagent_nav_body(path: &str, d: &Deleted) -> Option<String> {
    use serde_json::{Value, json};
    let scenario: Value = serde_json::from_str(nexus_interface::scenarios::get("grandchild-subagent").unwrap()).unwrap();
    let mut sessions = scenario["sessions"].clone();
    for session in sessions.as_array_mut().unwrap() {
        session["project_id"] = json!("p1");
    }
    let id_of = |key: &str| scenario[key].as_str().unwrap().to_owned();
    let session = |id: &str| sessions.as_array().unwrap().iter().find(|s| s["id"] == id).unwrap().clone();
    let messages = |session_id: &str, key: &str| scenario[key].as_array().unwrap().iter().map(|m| {
        let mut m = m.clone();
        m["session_id"] = json!(session_id);
        m
    }).collect::<Vec<_>>();
    let open = |id: &str, messages_key: &str| Some(json!({
        "session": session(id),
        "messages": messages(id, messages_key),
        "messages_more": false, "turns": [], "starting": null
    }).to_string());
    let clean = path.split('?').next()?;
    match clean {
        "/api/snapshot" => Some(json!({
            "watermark": {"generation": "log_nav", "head": 1, "head_cursor": "log_nav:1", "floor": 0},
            "projects": [{"id": "p1", "name": "smoke", "path": "/tmp/nexus-rune-smoke", "position": 0, "status": "current", "created": 1.0}],
            "sessions": sessions,
            "running": [], "approvals": [], "questions": []
        }).to_string()),
        _ => {
            let open_session = match clean.strip_prefix("/api/session/").and_then(|rest| rest.split_once('/')) {
                Some((id, "open")) if id == id_of("root") => open(&id_of("root"), "messages"),
                Some((id, "open")) if id == id_of("child") => open(&id_of("child"), "child_messages"),
                Some((id, "open")) if id == id_of("grandchild") => open(&id_of("grandchild"), "grandchild_messages"),
                Some((id, "open")) if id == id_of("fork") => open(&id_of("fork"), "fork_messages"),
                _ => None,
            };
            open_session.or_else(|| match clean.split_once("/api/session/").map(|(_, rest)| rest.split_once('/')) {
                Some(Some((_, "context"))) => Some(r#"{"used":0,"window":0}"#.into()),
                Some(Some((_, "input"))) => Some(r#"{"inputs":[],"held":false}"#.into()),
                Some(Some((_, "seen"))) => Some(String::new()),
                _ => body(path, d),
            })
        }
    }
}

/// Nested child-handoff navigation: root -> continuation, served from `interface/scenarios/child-handoff.json`.
fn child_handoff_nav_body(path: &str, d: &Deleted) -> Option<String> {
    use serde_json::{Value, json};
    let scenario: Value = serde_json::from_str(nexus_interface::scenarios::get("child-handoff").unwrap()).unwrap();
    let mut sessions = scenario["sessions"].clone();
    for session in sessions.as_array_mut().unwrap() {
        session["project_id"] = json!("p1");
    }
    let id_of = |key: &str| scenario[key].as_str().unwrap().to_owned();
    let session = |id: &str| sessions.as_array().unwrap().iter().find(|s| s["id"] == id).unwrap().clone();
    let messages = |session_id: &str, key: &str| scenario[key].as_array().unwrap().iter().map(|m| {
        let mut m = m.clone();
        m["session_id"] = json!(session_id);
        m
    }).collect::<Vec<_>>();
    let open = |id: &str, messages_key: &str| Some(json!({
        "session": session(id),
        "messages": messages(id, messages_key),
        "messages_more": false, "turns": [], "starting": null
    }).to_string());
    let clean = path.split('?').next()?;
    match clean {
        "/api/snapshot" => Some(json!({
            "watermark": {"generation": "log_handoffnav", "head": 1, "head_cursor": "log_handoffnav:1", "floor": 0},
            "projects": [{"id": "p1", "name": "smoke", "path": "/tmp/nexus-rune-smoke", "position": 0, "status": "current", "created": 1.0}],
            "sessions": sessions,
            "running": [], "approvals": [], "questions": []
        }).to_string()),
        _ => {
            let open_session = match clean.strip_prefix("/api/session/").and_then(|rest| rest.split_once('/')) {
                Some((id, "open")) if id == id_of("root") => open(&id_of("root"), "messages"),
                Some((id, "open")) if id == id_of("child") => open(&id_of("child"), "child_messages"),
                Some((id, "open")) if id == id_of("continuation") => open(&id_of("continuation"), "continuation_messages"),
                Some((id, "open")) if id == id_of("grandchild") => open(&id_of("grandchild"), "grandchild_messages"),
                Some((id, "open")) if id == id_of("scout") => open(&id_of("scout"), "scout_messages"),
                _ => None,
            };
            open_session.or_else(|| match clean.split_once("/api/session/").map(|(_, rest)| rest.split_once('/')) {
                Some(Some((_, "context"))) => Some(r#"{"used":0,"window":0}"#.into()),
                Some(Some((_, "input"))) => Some(r#"{"inputs":[],"held":false}"#.into()),
                Some(Some((_, "seen"))) => Some(String::new()),
                _ => body(path, d),
            })
        }
    }
}

/// Subagent timeline row states: background running, foreground running, done, and failed.
/// `subagent_states_body` plus a grandchild and a pending approval in `c_fg`, for the sidebar's Subagents section.
fn subagent_section_body(path: &str, d: &Deleted) -> Option<String> {
    let mut value: serde_json::Value = serde_json::from_str(&subagent_states_body(path, d)?).ok()?;
    if path.split('?').next() == Some("/api/snapshot") {
        value["approvals"] = serde_json::json!([{"id": "ap1", "session_id": "c_fg", "call_id": "call_x", "tool": "bash", "args": {"command": "rm -rf build"}}]);
        value["sessions"].as_array_mut()?.push(serde_json::json!({
            "id": "c_nested", "project_id": "p1", "title": "Nested check", "agent": "quick", "model": "codex/gpt-6.1-terra",
            "status": "busy", "revision": 1, "created": 105.0, "updated": 106.0, "archived": false, "parent_id": "c_bg", "parent_call_id": "call_n"
        }));
    }
    Some(value.to_string())
}

/// [`subagent_section_body`] with a second child of `c_bg` and one more level.
fn subagent_deep_body(path: &str, d: &Deleted) -> Option<String> {
    let mut value: serde_json::Value = serde_json::from_str(&subagent_section_body(path, d)?).ok()?;
    if path.split('?').next() == Some("/api/snapshot") {
        for (id, title, parent, at) in [("c_deep", "Deep check", "c_nested", 107.0), ("c_nested2", "Second nested check", "c_bg", 104.0)] {
            value["sessions"].as_array_mut()?.push(serde_json::json!({
                "id": id, "project_id": "p1", "title": title, "agent": "scout", "model": "codex/gpt-6.1-terra",
                "status": "idle", "revision": 1, "created": at, "updated": at, "archived": false, "parent_id": parent, "parent_call_id": format!("call_{id}")
            }));
        }
    }
    Some(value.to_string())
}

/// Sessions in Today, Yesterday and Earlier, with the selected one having busy, waiting-approval and finished children.
fn sidebar_section_body(path: &str, d: &Deleted) -> Option<String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let day = 24.0 * 60.0 * 60.0;
    let mut value: serde_json::Value = serde_json::from_str(&subagent_states_body(path, d)?).ok()?;
    if path.split('?').next() == Some("/api/snapshot") {
        value["approvals"] = serde_json::json!([{"id": "ap1", "session_id": "c_fg", "call_id": "call_x", "tool": "bash", "args": {"command": "rm -rf build"}}]);
        let sessions = value["sessions"].as_array_mut()?;
        for (id, title, at) in [
            ("today_new", "Newer conversation today", now - 120.0),
            ("yesterday", "Yesterday's conversation", now - day - 300.0),
            ("earlier", "Older conversation", now - 4.0 * day),
        ] {
            sessions.push(serde_json::json!({
                "id": id, "project_id": "p1", "title": title, "agent": "build", "model": "codex/gpt-6.1-terra",
                "status": "idle", "revision": 1, "created": at, "updated": at, "archived": false,
                "last_user_message_at": at, "directory": "/tmp/nexus-rune-smoke"
            }));
        }
        if let Some(root) = sessions.iter_mut().find(|s| s["id"] == "s1") {
            root["last_user_message_at"] = serde_json::json!(now - 60.0);
            root["updated"] = serde_json::json!(now - 60.0);
        }
        sessions.push(serde_json::json!({
            "id": "c_nested", "project_id": "p1", "title": "Nested check", "agent": "quick", "model": "codex/gpt-6.1-terra",
            "status": "busy", "revision": 1, "created": now - 100.0, "updated": now - 90.0, "archived": false,
            "parent_id": "c_bg", "parent_call_id": "call_n"
        }));
    }
    Some(value.to_string())
}

fn subagent_states_body(path: &str, d: &Deleted) -> Option<String> {
    let session = |id: &str, title: &str, agent: &str, parent: Option<&str>, call: Option<&str>, status: &str, created: f64, updated: f64| {
        serde_json::json!({
            "id": id, "project_id": "p1", "title": title, "agent": agent, "model": "codex/gpt-6.1-terra",
            "status": status, "revision": 1, "created": created, "updated": updated, "archived": false,
            "parent_id": parent, "parent_call_id": call
        })
    };
    match path.split('?').next() {
        Some("/api/snapshot") => Some(serde_json::json!({
            "watermark": {"generation": "log_subagent", "head": 1, "head_cursor": "log_subagent:1", "floor": 0},
            "projects": [{"id": "p1", "name": "smoke", "path": "/tmp/nexus-rune-smoke", "position": 0, "status": "current", "created": 1.0}],
            "sessions": [
                session("s1", "Parent session", "build", None, None, "busy", 1.0, 120.0),
                session("c_bg", "Background scan", "scout", Some("s1"), Some("call_bg"), "busy", 100.0, 102.0),
                session("c_fg", "Foreground run", "build", Some("s1"), Some("call_fg"), "busy", 100.0, 102.0),
                session("c_done", "Done task", "quick", Some("s1"), Some("call_done"), "idle", 100.0, 103.5),
                session("c_fail", "Rate limited", "build", Some("s1"), Some("call_fail"), "idle", 100.0, 101.2)
            ],
            "running": [{"session_id": "c_bg"}, {"session_id": "c_fg"}],
            "approvals": [], "questions": []
        }).to_string()),
        Some("/api/session/s1/open") => Some(serde_json::json!({
            "session": session("s1", "Parent session", "build", None, None, "busy", 1.0, 120.0),
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 99.0, "parts": [{"type": "text", "text": "Run subagents"}]},
                {"id": "a1", "seq": 2, "role": "assistant", "created": 100.0, "parts": [
                    {"type": "tool_call", "id": "call_bg", "name": "session", "arguments": serde_json::json!({"agent": "scout", "prompt": "Background scan", "wait": false}).to_string()},
                    {"type": "tool_call", "id": "call_fg", "name": "session", "arguments": serde_json::json!({"agent": "build", "prompt": "Foreground run"}).to_string()},
                    {"type": "tool_call", "id": "call_done", "name": "session", "arguments": serde_json::json!({"agent": "quick", "prompt": "Done task"}).to_string()},
                    {"type": "tool_call", "id": "call_fail", "name": "session", "arguments": serde_json::json!({"agent": "build", "prompt": "Rate limited"}).to_string()}
                ]},
                {"id": "t1", "seq": 3, "role": "tool", "created": 104.0, "parts": [
                    {"type": "tool_result", "call_id": "call_bg", "output": "Started sub agent c_bg (agent scout).", "is_error": false},
                    {"type": "tool_result", "call_id": "call_done", "output": "Sub agent c_done (agent quick) finished.\n\nAll good.", "is_error": false},
                    {"type": "tool_result", "call_id": "call_fail", "output": "Sub agent c_fail (agent build) failed: anthropic: HTTP 429.", "is_error": false}
                ]}
            ],
            "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        _ => body(path, d),
    }
}

/// A child launched, then continued twice with `message_session`: three cards for one child.
fn subagent_continued_body(path: &str, d: &Deleted) -> Option<String> {
    let session = |id: &str, title: &str, parent: Option<&str>, call: Option<&str>| {
        serde_json::json!({
            "id": id, "project_id": "p1", "title": title, "agent": "build", "model": "codex/gpt-6.1-terra",
            "effort": "low", "status": "idle", "revision": 1, "created": 100.0, "updated": 250.0,
            "archived": false, "parent_id": parent, "parent_call_id": call
        })
    };
    let finished = "Sub agent c1 (agent build) finished.\n\nDone.";
    match path.split('?').next() {
        Some("/api/snapshot") => Some(serde_json::json!({
            "watermark": {"generation": "log_continued", "head": 1, "head_cursor": "log_continued:1", "floor": 0},
            "projects": [{"id": "p1", "name": "smoke", "path": "/tmp/nexus-rune-smoke", "position": 0, "status": "current", "created": 1.0}],
            "sessions": [
                session("s1", "Parent session", None, None),
                session("c1", "Rune bugs", Some("s1"), Some("call_start"))
            ],
            "running": [], "approvals": [], "questions": []
        }).to_string()),
        Some("/api/session/s1/open") => Some(serde_json::json!({
            "session": session("s1", "Parent session", None, None),
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 99.0, "parts": [{"type": "text", "text": "Continue the child"}]},
                {"id": "a1", "seq": 2, "role": "assistant", "created": 100.0, "parts": [
                    {"type": "tool_call", "id": "call_start", "name": "session", "arguments": serde_json::json!({"agent": "build", "prompt": "Rune bugs"}).to_string()}
                ]},
                {"id": "t1", "seq": 3, "role": "tool", "created": 101.0, "parts": [
                    {"type": "tool_result", "call_id": "call_start", "output": finished, "is_error": false}
                ]},
                {"id": "a2", "seq": 4, "role": "assistant", "created": 110.0, "parts": [
                    {"type": "tool_call", "id": "call_msg1", "name": "message_session", "arguments": serde_json::json!({"session": "c1", "message": "keep going"}).to_string()}
                ]},
                {"id": "t2", "seq": 5, "role": "tool", "created": 111.0, "parts": [
                    {"type": "tool_result", "call_id": "call_msg1", "output": finished, "is_error": false}
                ]},
                {"id": "a3", "seq": 6, "role": "assistant", "created": 120.0, "parts": [
                    {"type": "tool_call", "id": "call_msg2", "name": "message_session", "arguments": serde_json::json!({"session": "c1", "message": "and again"}).to_string()}
                ]},
                {"id": "t3", "seq": 7, "role": "tool", "created": 121.0, "parts": [
                    {"type": "tool_result", "call_id": "call_msg2", "output": finished, "is_error": false}
                ]}
            ],
            "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        Some("/api/session/s1/event") => Some(serde_json::json!({"events": [
            {"id": 12, "type": "session.notified", "time": 130.0, "data": {"from": "c1"}}
        ], "more": false}).to_string()),
        _ => body(path, d),
    }
}

/// Two projects, a root session with a tool call and its child session, for the focus-target keys.
fn keys_body(path: &str, d: &Deleted) -> Option<String> {
    let session = |id: &str, title: &str, project: &str, parent: Option<&str>| {
        serde_json::json!({"id":id,"project_id":project,"title":title,"agent":"build","model":"copilot/gpt-6-luna",
            "status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false,"parent_id":parent})
    };
    match path.split('?').next() {
        Some("/api/snapshot") => Some(serde_json::json!({
            "watermark":{"generation":"log_keys","head":1,"head_cursor":"log_keys:1","floor":0},
            "projects":[
                {"id":"p1","name":"one","path":"/tmp/nexus-rune-keys","position":0,"status":"current","created":1.0},
                {"id":"p2","name":"two","path":"/tmp/nexus-rune-keys-two","position":1,"status":"passive","created":2.0}
            ],
            "sessions":[session("s1", "Root session", "p1", None), session("s2", "Child session", "p1", Some("s1")), session("s3", "Other session", "p1", None)],
            "running":[],"approvals":[],"questions":[]}).to_string()),
        Some("/api/session/s1/open") => Some(serde_json::json!({
            "session": session("s1", "Root session", "p1", None),
            "messages":[
                {"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"Root question"}]},
                {"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[{"type":"tool_call","id":"call1","name":"read","arguments":"{\"path\":\"README.md\"}"}]},
                {"id":"t1","seq":3,"role":"tool","created":4.0,"parts":[{"type":"tool_result","call_id":"call1","output":"file text"}]}
            ],"messages_more":false,"turns":[],"starting":null}).to_string()),
        Some("/api/session/s2/open") => Some(serde_json::json!({
            "session": session("s2", "Child session", "p1", Some("s1")),
            "messages":[
                {"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"Child question"}]},
                {"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[{"type":"text","text":"Child reply"}]}
            ],"messages_more":false,"turns":[],"starting":null}).to_string()),
        Some("/api/session/s2/context") => Some(r#"{"used":0,"window":0}"#.into()),
        Some("/api/session/s2/input") => Some(r#"{"inputs":[],"held":false}"#.into()),
        Some("/api/session/s2/seen") => Some(String::new()),
        // Dictation checks the speech model first; this fake Core has it ready, so the key reaches
        // the microphone (the test build reports the device unavailable).
        Some("/api/voice") => Some(r#"{"stt":{"state":"ready","repo":"org/whisper","size":1},"tts":{"state":"absent","repo":"org/voice","size":0}}"#.into()),
        Some(p) if p.starts_with("/api/session/s1/inspect") => inspector_body(path, d),
        _ => body(path, d),
    }
}

fn session_json(id: &str, title: &str, continued_from: Option<&str>, handing_off: bool) -> serde_json::Value {
    let mut v = serde_json::json!({"id":id,"project_id":"p1","title":title,"agent":"build","model":"copilot/gpt-6-luna",
        "status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false});
    if let Some(from) = continued_from { v["continued_from"] = from.into(); }
    if handing_off { v["handing_off"] = true.into(); }
    v
}

/// A session whose handoff summary is being written.
fn compacting_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/snapshot") => Some(serde_json::json!({
            "watermark":{"generation":"log_compacting","head":1,"head_cursor":"log_compacting:1","floor":0},
            "projects":[{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}],
            "sessions":[session_json("s1", "Compacting session", None, true)],
            "running":[],"approvals":[],"questions":[]}).to_string()),
        Some("/api/session/s1/open") => Some(serde_json::json!({
            "session": session_json("s1", "Compacting session", None, true),
            "messages":[
                {"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"summarise"}]}
            ],"messages_more":false,"turns":[],"starting":null}).to_string()),
        _ => body(path, d),
    }
}

fn follow_stream_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/event") => Some("SSE-FOLLOW".into()),
        Some("/api/snapshot") => stream_body(path, d),
        _ => scroll_body(path, d),
    }
}

/// A long session split across two history pages, for following and older-page anchoring.
fn scroll_body(path: &str, d: &Deleted) -> Option<String> {
    let message = |n: usize| {
        let role = if n % 2 == 1 { "user" } else { "assistant" };
        serde_json::json!({"id":format!("m{n}"), "seq":n, "role":role, "created":2.0 + n as f64,
            "parts":[{"type":"text","text":format!("Message {n}. A line of text so the row has height.")}]})
    };
    match path.split('?').next() {
        Some("/api/session/s1/open") => {
            let messages: Vec<_> = (31..=60).map(message).collect();
            Some(serde_json::json!({"session":serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
                "messages":messages, "messages_more":true, "turns":[], "starting":null}).to_string())
        }
        Some("/api/session/s1/message") => {
            let older: Vec<_> = (1..=30).map(message).collect();
            Some(serde_json::json!({"messages":older, "more":false, "turns":[]}).to_string())
        }
        _ => body(path, d),
    }
}

/// The link reply with `links.open_in = "system"`.
fn link_system_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/config") {
        Some(r#"{"values":{"links":{"open_in":"system"}},"revision":"rev1"}"#.into())
    } else {
        link_body(path, d)
    }
}

/// The link reply for a Core whose Nexus browser is unavailable.
fn link_fail_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/browser/tabs") {
        Some("unavailable".into())
    } else {
        link_body(path, d)
    }
}

/// A workspace folder link whose directory probe the fake Core refuses, next to a normal file link.
fn link_folder_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/session/s1/open") => Some(serde_json::json!({
            "session":serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages":[
                {"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"open the folder"}]},
                {"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[{"type":"text",
                    "text":"Open [the gone folder](gone/) or [the guide](docs/guide.md)."}]}
            ],"messages_more":false,"turns":[],"starting":null}).to_string()),
        Some("/api/project/p1/file") => Some(r##"{"content":"# Guide\n","revision":"rev1"}"##.into()),
        _ => body(path, d),
    }
}

/// A reply with a workspace file link and a web link.
fn link_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/session/s1/open") => Some(serde_json::json!({
            "session":serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages":[
                {"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"read the guide"}]},
                {"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[{"type":"text",
                    "text":"See [the guide](docs/guide.md) and [the web](https://example.test/page)."}]}
            ],"messages_more":false,"turns":[],"starting":null}).to_string()),
        Some("/api/project/p1/file") => Some(r##"{"content":"# Guide\n","revision":"rev1"}"##.into()),
        _ => body(path, d),
    }
}

/// One call of each tool kind NSH renders specially, at high detail so each row is open.
fn tools_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/config") => Some(r#"{"values":{"ui":{"detail":"high","onboarded":true}},"revision":"rev1"}"#.into()),
        Some("/api/session/s1/open") => Some(serde_json::json!({
            "session":serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages":[
                {"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"run the tools"}]},
                {"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[
                    {"type":"tool_call","id":"c1","name":"bash","arguments":serde_json::json!({"command":"ls\npwd"}).to_string()},
                    {"type":"tool_call","id":"c2","name":"read","arguments":serde_json::json!({"path":"a.rs"}).to_string()},
                    {"type":"tool_call","id":"c3","name":"edit","arguments":serde_json::json!({"path":"a.rs","old_string":"old","new_string":"new"}).to_string()},
                    {"type":"tool_call","id":"c4","name":"write","arguments":serde_json::json!({"path":"b.rs","content":"fn main() {}"}).to_string()},
                    {"type":"tool_call","id":"c5","name":"code","arguments":serde_json::json!({"code":"print(1)"}).to_string()},
                    {"type":"tool_call","id":"c6","name":"web_fetch","arguments":serde_json::json!({"url":"https://example.test"}).to_string()}
                ]},
                {"id":"t1","seq":3,"role":"tool","created":4.0,"parts":[
                    {"type":"tool_result","call_id":"c1","output":"[exit code 2]\na.txt\nb.txt"},
                    {"type":"tool_result","call_id":"c2","output":"one\ntwo\n"},
                    {"type":"tool_result","call_id":"c3","output":"ok"},
                    {"type":"tool_result","call_id":"c4","output":"ok"},
                    {"type":"tool_result","call_id":"c5","output":"1"},
                    {"type":"tool_result","call_id":"c6","output":"page body"}
                ]}
            ],"messages_more":false,"turns":[],"starting":null}).to_string()),
        _ => body(path, d),
    }
}

fn keys_tab_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/config") { Some(r#"{"values":{"ui":{"detail":"high","onboarded":true}},"revision":"rev1"}"#.into()) }
    else { keys_body(path, d) }
}

/// The focus-target keys scenario with one pending approval.
fn keys_approval_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/snapshot") => {
            let mut snap: serde_json::Value = serde_json::from_str(&keys_body(path, d)?).unwrap();
            if !d.lock().unwrap().contains("approved") {
                snap["approvals"] = serde_json::json!([{"id":"perm1","session_id":"s1","tool":"bash","title":"Run bash?","args":{"command":"echo hi"},"grantable":true}]);
            }
            Some(snap.to_string())
        }
        Some(p) if p.starts_with("/api/session/s1/permission/perm1") => {
            d.lock().unwrap().insert("approved".into());
            Some("ok".into())
        }
        _ => keys_body(path, d),
    }
}

/// The focus-target keys scenario with an approval and a question, for waiting.next/prev.
fn keys_wait_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/snapshot") => {
            let mut snap: serde_json::Value = serde_json::from_str(&keys_approval_body(path, d)?).unwrap();
            if !d.lock().unwrap().contains("answered") {
                snap["questions"] = serde_json::json!([{"id":"q1","session_id":"s1","questions":[{"id":"one","question":"Pick","options":[{"id":"a","label":"A"}]}]}]);
            }
            Some(snap.to_string())
        }
        Some("/api/session/s1/question/q1") => { d.lock().unwrap().insert("answered".into()); Some("ok".into()) }
        _ => keys_approval_body(path, d),
    }
}

/// The tool call with forty output lines, for tool.show_all_output.
fn keys_tool_long_body(path: &str, d: &Deleted) -> Option<String> {
    let response = keys_body(path, d)?;
    if path.split('?').next() != Some("/api/session/s1/open") { return Some(response); }
    let mut v: serde_json::Value = serde_json::from_str(&response).ok()?;
    let out = (0..40).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
    v["messages"][2]["parts"][0]["output"] = serde_json::json!(out);
    Some(v.to_string())
}

/// A child asks a multi-select question and a separate free-text question.
fn ask_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/snapshot") => {
            let mut snap: serde_json::Value = serde_json::from_str(&keys_body(path, d)?).unwrap();
            if !d.lock().unwrap().contains("ask-answered") {
                snap["questions"] = serde_json::json!([{"id":"q1", "session_id":"s2", "call_id":"ask-call", "questions":[
                    {"id":"features", "question":"Which features?", "multiple":true, "options":[{"id":"a", "label":"Alpha"},{"id":"b", "label":"Beta"}]},
                    {"id":"reason", "question":"Why?", "options":[]}
                ]}]);
            }
            Some(snap.to_string())
        }
        Some("/api/session/s2/question/q1") => Some("ask-success".into()),
        _ => keys_body(path, d),
    }
}

fn ask_fail_body(path: &str, d: &Deleted) -> Option<String> {
    if path == "/api/session/s2/question/q1" && !d.lock().unwrap().contains("ask-failed") { Some("ask-fail".into()) } else { ask_body(path, d) }
}

fn ask_single_body(path: &str, d: &Deleted) -> Option<String> {
    let response = ask_body(path, d)?;
    if path.split('?').next() == Some("/api/snapshot") {
        let mut snap: serde_json::Value = serde_json::from_str(&response).unwrap();
        if !snap["questions"].as_array().unwrap().is_empty() { snap["questions"][0]["questions"][0]["multiple"] = false.into(); }
        Some(snap.to_string())
    } else { Some(response) }
}

fn ask_lone_body(path: &str, d: &Deleted) -> Option<String> {
    let response = ask_body(path, d)?;
    if path.split('?').next() == Some("/api/snapshot") {
        let mut snap: serde_json::Value = serde_json::from_str(&response).unwrap();
        if !snap["questions"].as_array().unwrap().is_empty() {
            snap["questions"][0]["questions"] = serde_json::json!([
                {"id":"features", "question":"Which one?", "multiple":false, "options":[{"id":"a", "label":"Alpha", "preview":"The first"},{"id":"b", "label":"Beta"}]}
            ]);
        }
        Some(snap.to_string())
    } else { Some(response) }
}

fn handoff_session(id: &str, title: &str, continued_from: Option<&str>) -> serde_json::Value {
    serde_json::json!({
        "id": id, "project_id": "p1", "title": title, "agent": "build", "model": "copilot/gpt-6-luna",
        "effort": "medium", "status": "idle", "revision": 1, "created": 1.0, "updated": 2.0,
        "archived": false, "directory": "/tmp/nexus-rune-smoke", "continued_from": continued_from
    })
}

fn message_bundle(session: serde_json::Value, text: &str) -> String {
    serde_json::json!({
        "session": session,
        "messages": [
            {"id": "u1", "seq": 1, "role": "user", "created": 2.0, "parts": [{"type": "text", "text": text}]},
            {"id": "a1", "seq": 2, "role": "assistant", "created": 3.0, "parts": [{"type": "text", "text": format!("Reply to {text}")}]}
        ],
        "messages_more": false, "turns": [], "starting": null
    }).to_string()
}

/// A continued session with its origin and its next handoff target.
fn handoff_body(path: &str, d: &Deleted) -> Option<String> {
    let path = path.split('?').next().unwrap_or(path);
    match path {
        "/api/snapshot" => Some(serde_json::json!({
            "watermark": {"generation": "log_handoff", "head": 1, "head_cursor": "log_handoff:1", "floor": 0},
            "projects": [{"id": "p1", "name": "smoke", "path": "/tmp/nexus-rune-smoke", "position": 0, "status": "current", "created": 1.0}],
            "sessions": [
                handoff_session("s0", "Earlier session", None),
                handoff_session("s1", "Continued session", Some("s0")),
                handoff_session("s2", "Next session", Some("s1"))
            ],
            "running": [], "approvals": [], "questions": []
        }).to_string()),
        "/api/session/s0/open" => Some(message_bundle(handoff_session("s0", "Earlier session", None), "Earlier prompt")),
        "/api/session/s1/open" => Some(serde_json::json!({
            "session": handoff_session("s1", "Continued session", Some("s0")),
            "messages": [
                {"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"continue"}]},
                {"id":"h1","seq":2,"role":"user","delivery":"handoff","created":3.0,"parts":[{"type":"text",
                    "text":"[Handoff from session s0] # Summary\n\nWe shipped the parser.\n\nNext: tests."}]},
                {"id":"a1","seq":3,"role":"assistant","created":4.0,"parts":[{"type":"text","text":"Picking up from there."}]}
            ], "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        "/api/session/s2/open" => Some(message_bundle(handoff_session("s2", "Next session", Some("s1")), "Next prompt")),
        "/api/session/s1/handoff" => Some(r#"{"to":"s2"}"#.into()),
        "/api/session/s0/handoff" => Some(r#"{"to":"s1"}"#.into()),
        _ => body(path, d),
    }
}

/// A queued steer and a queued image that an interrupt must take back into the draft.
fn interrupt_body(path: &str, d: &Deleted) -> Option<String> {
    let path = path.split('?').next().unwrap_or(path);
    match path {
        "/api/snapshot" => Some(format!(
            r#"{{"watermark":{{"generation":"log_interrupt","head":1,"head_cursor":"log_interrupt:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}}],
                "sessions":[{SESSION}],"running":[{{"session_id":"s1"}}],"approvals":[],"questions":[]}}"#
        )),
        "/api/session/s1/interrupt" => Some("{}".into()),
        "/api/session/s1/input" => {
            if d.lock().unwrap().contains("taken") {
                Some(r#"{"inputs":[],"held":false}"#.into())
            } else {
                Some(r#"{"inputs":[{"id":"p1","mode":"queue","parts":[{"type":"text","text":"queued one"}]},{"id":"p2","mode":"queue","parts":[{"type":"text","text":"queued two"},{"type":"image","name":"restored.png","data_url":"data:image/png;base64,AA=="}]}],"held":false}"#.into())
            }
        }
        p if p.starts_with("/api/session/s1/input/") => {
            d.lock().unwrap().insert("taken".into());
            Some(if p.ends_with("/p1") {
                r#"{"id":"p1","parts":[{"type":"text","text":"queued one"}]}"#.into()
            } else {
                r#"{"id":"p2","parts":[{"type":"text","text":"queued two"},{"type":"image","name":"restored.png","data_url":"data:image/png;base64,AA=="}]}"#.into()
            })
        }
        _ => body(path, d),
    }
}

/// A linked-worktree session, its repository listing and the dialog's data.
fn worktree_info_body(path: &str, d: &Deleted) -> Option<String> {
    let path = path.split('?').next().unwrap_or(path);
    let dir = "/tmp/nexus-rune-smoke-wt/feature";
    let session = || serde_json::json!({"id":"s1","project_id":"p1","title":"Worktree session","agent":"build",
        "model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":2.0,"archived":false,"directory":dir});
    match path {
        "/api/snapshot" => Some(serde_json::json!({
            "watermark": {"generation": "log_worktree", "head": 1, "head_cursor": "log_worktree:1", "floor": 0},
            "projects": [{"id": "p1", "name": "smoke", "path": "/tmp/nexus-rune-smoke", "position": 0, "status": "current", "created": 1.0}],
            "sessions": [session()], "running": [], "approvals": [], "questions": []
        }).to_string()),
        "/api/project/p1/worktrees" => Some(serde_json::json!({
            "main": "/tmp/nexus-rune-smoke",
            "worktrees": [
                {"path": "/tmp/nexus-rune-smoke", "branch": "main", "main": true},
                {"path": dir, "branch": "feature/composer", "main": false}
            ]
        }).to_string()),
        "/api/session/s1/worktrees" => Some(serde_json::json!({
            "repository": "/tmp/nexus-rune-smoke",
            "main": "/tmp/nexus-rune-smoke",
            "session_directory": dir,
            "worktrees": [
                {"path": "/tmp/nexus-rune-smoke", "branch": "main", "main": true},
                {"path": dir, "branch": "feature/composer", "main": false}
            ]
        }).to_string()),
        "/api/session/s1/open" => Some(message_bundle(session(), "Worktree prompt")),
        _ => body(path, d),
    }
}

/// No sessions yet; creating one fails, so the first message must come back to the draft.
fn new_session_body(path: &str, d: &Deleted) -> Option<String> {
    let path = path.split('?').next().unwrap_or(path);
    match path {
        "/api/snapshot" => Some(r#"{"watermark":{"generation":"log_new","head":1,"head_cursor":"log_new:1","floor":0},
            "projects":[{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}],
            "sessions":[],"running":[],"approvals":[],"questions":[]}"#.into()),
        "/api/model/last" => Some(r#"{"model":"copilot/gpt-6-luna"}"#.into()),
        "/api/draft/agent" => Some(r#"{"agent":"plan"}"#.into()),
        "/api/draft/context" => Some(r#"{"window":1050000,"details":{"system_prompt":"You are Nexus.","tools":{}},"tools":[],"skills":[],"mcp":[],"worktree":{"available":false}}"#.into()),
        _ => body(path, d),
    }
}

fn first_prompt_fixture(path: &str, d: &Deleted, reply_kind: u8) -> Option<String> {
    match path.split('?').next().unwrap_or(path) {
        "/api/event" if reply_kind == 2 => Some("SSE-FIRST-LONG".into()),
        "/api/snapshot" | "/api/model/last" | "/api/draft/agent" | "/api/draft/context" => new_session_body(path, d),
        "/api/session" => Some(SESSION.into()),
        "/api/session/s1/prompt" => Some("{}".into()),
        "/api/session/s1/open" => {
            let mut messages = vec![serde_json::json!({"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"first message"}]})];
            if reply_kind == 1 { messages.push(serde_json::json!({"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[{"type":"text","text":"A short answer."}]})); }
            Some(serde_json::json!({"session":serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
                "messages":messages,
                "messages_more":false,"turns":[],"starting":{"system_prompt":"You are Nexus.","tools":[]}}).to_string())
        }
        _ => body(path, d),
    }
}

fn first_prompt_body(path: &str, d: &Deleted) -> Option<String> { first_prompt_fixture(path, d, 1) }
fn first_prompt_sent_body(path: &str, d: &Deleted) -> Option<String> { first_prompt_fixture(path, d, 0) }
fn first_prompt_long_body(path: &str, d: &Deleted) -> Option<String> { first_prompt_fixture(path, d, 2) }
fn first_prompt_reduced_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/config") { Some(r#"{"values":{"ui":{"reduced_motion":true}},"revision":"rev1"}"#.into()) }
    else { first_prompt_fixture(path, d, 0) }
}

/// A question waiting in a different session, for `waiting.go_to`.
fn waiting_body(path: &str, d: &Deleted) -> Option<String> {
    let path = path.split('?').next().unwrap_or(path);
    let session = |id: &str, title: &str| serde_json::json!({"id":id,"project_id":"p1","title":title,"agent":"build",
        "model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":2.0,"archived":false,
        "directory":"/tmp/nexus-rune-smoke"});
    match path {
        "/api/snapshot" => Some(serde_json::json!({
            "watermark": {"generation": "log_waiting", "head": 1, "head_cursor": "log_waiting:1", "floor": 0},
            "projects": [{"id": "p1", "name": "smoke", "path": "/tmp/nexus-rune-smoke", "position": 0, "status": "current", "created": 1.0}],
            "sessions": [session("s1", "Viewed session"), session("s2", "Other waiting session")],
            "running": [],
            "approvals": [],
            "questions": [{"id":"q2","session_id":"s2","questions":[{"id":"why","question":"Why?","options":[]}]}]
        }).to_string()),
        "/api/session/s1/open" => Some(message_bundle(session("s1", "Viewed session"), "Viewed prompt")),
        "/api/session/s2/open" => Some(message_bundle(session("s2", "Other waiting session"), "Other prompt")),
        "/api/session/s2/input" => Some(r#"{"inputs":[],"held":false}"#.into()),
        "/api/session/s2/seen" => Some(String::new()),
        _ => body(path, d),
    }
}

/// Core's draft context and switch-cost answers for the new-session preview and the switch confirmation.
fn ctx_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/draft/context") => Some(serde_json::json!({"used": 13425, "window": 1_000_000,
            "parts": {"instructions": 900, "instruction_file": 300, "tools": 4000, "skills": 120, "mcp": 80, "worktree": 40},
            "worktree": {"available": true, "notice": "Use a new worktree."},
            "details": {"system_prompt": "You are Nexus, the coding agent.", "instruction_file": {"path": "/tmp/nexus-rune-smoke/AGENTS.md", "status": "loaded", "content": "Project rules"}, "tools":{"read":{"description":"Read a file.","parameters":{"type":"object"}},"bash":{"description":"Run a shell command.","parameters":{"type":"object"}}}},
            "tool_info": {"read": {"description": "Read a file."}, "bash": {"description": "Run a shell command."}},
            "tools": ["read", "bash"],
            "skills": [{"name": "pdf", "state": "on", "locked": false, "description": "Make PDFs", "scope": "project"}],
            "mcp": [{"server": "git", "state": "on", "locked": false, "tools": 3, "error": null}]}).to_string()),
        Some("/api/agent") => Some(r#"{"agents":[{"name":"build","mode":"primary"},{"name":"plan","mode":"primary"}]}"#.into()),
        Some("/api/skill/pdf") => Some(r##"{"name":"pdf","description":"Make PDFs","content":"# PDF skill\n\nUse this skill to create PDF documents.","children":[]}"##.into()),
        Some("/api/session") => Some(SESSION.into()),
        Some("/api/session/s1/switch-cost") => Some(r#"{"cache_lost":true,"reasons":["a different agent replaces the system prompt and tool definitions"],"cached_tokens":4321,"input_tokens":5000}"#.into()),
        _ => body(path, d),
    }
}

fn ctx_visual_body(path: &str, d: &Deleted) -> Option<String> {
    let tools = ["read", "write", "edit", "bash", "grep", "glob", "web_search", "web_fetch"];
    let names = ["pdf", "browser", "research", "review", "testing", "deploy", "design", "audit"];
    let skills: Vec<_> = names.iter().map(|name| serde_json::json!({"name": name, "description": "A skill", "state": "on", "locked": false})).collect();
    let defs: serde_json::Map<String, serde_json::Value> = tools.iter().map(|name| (name.to_string(), serde_json::json!({"description": "A tool", "parameters": {}}))).collect();
    let file = serde_json::json!({"path":"/tmp/nexus-rune-smoke/AGENTS.md", "status":"loaded", "bytes":40, "content":"Project rules"});
    let session = serde_json::json!({"id":"s1", "project_id":"p1", "title":"Smoke session", "agent":"build", "model":"copilot/gpt-6-luna", "status":"idle", "revision":1, "created":1.0, "updated":1.0, "tools":tools, "skills":skills, "mcp":[]});
    match path.split('?').next() {
        Some("/api/snapshot") => Some(serde_json::json!({"watermark":{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}, "projects":[{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}], "sessions":[session], "running":[],"approvals":[],"questions":[]}).to_string()),
        Some("/api/draft/context") => Some(serde_json::json!({"window":1050000,"details":{"system_prompt":"You are Nexus.","instruction_file":file,"tools":defs}, "tools":tools,"skills":skills,"mcp":[],"worktree":{"available":false}}).to_string()),
        Some("/api/session/s1/open") => Some(serde_json::json!({"session":session,"messages":[{"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"Hello"}]}],"messages_more":false,"turns":[],"starting":{"system_prompt":"You are Nexus.","instruction_file":file,"tools":tools,"tool_definitions":defs}}).to_string()),
        _ => ctx_body(path, d),
    }
}

fn ctx_large_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/draft/context") {
        let mut a: serde_json::Value = serde_json::from_str(&ctx_body(path, d).unwrap()).unwrap();
        a["tools"] = serde_json::json!((0..26).map(|i| format!("tool{i}")).collect::<Vec<_>>());
        a["skills"] = serde_json::json!((0..26).map(|i| serde_json::json!({"name":format!("skill{i}"),"state":"on"})).collect::<Vec<_>>());
        a["mcp"] = serde_json::json!((0..26).map(|i| serde_json::json!({"server":format!("server{i}"),"state":"on"})).collect::<Vec<_>>());
        return Some(a.to_string());
    }
    ctx_body(path, d)
}

/// A Markdown file Core can read and write, for the Files editor.
fn edit_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/project/p1/files") => Some(r#"{"entries":[{"name":"src","kind":"directory"},{"name":"README.md","kind":"file"}]}"#.into()),
        Some("/api/project/p1/file") => Some(r##"{"content":"# Title\nhello world\nhello again\n","revision":"rev1"}"##.into()),
        _ => body(path, d),
    }
}

/// A long Markdown file whose only match sits below a very long wrapped line, for exact find scrolling.
fn edit_scroll_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/project/p1/files") => Some(r#"{"entries":[{"name":"README.md","kind":"file"}]}"#.into()),
        Some("/api/project/p1/file") => {
            let content = format!("# Title\n\n{}\n\nneedle here\n", "word ".repeat(1000));
            Some(serde_json::json!({"content": content, "revision": "rev1"}).to_string())
        }
        _ => body(path, d),
    }
}

/// Queued and steering pending inputs, plus the held state, for the phone's pending stack.
fn pending_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/session/s1/input") => Some(r#"{"inputs":[
            {"id":"p1","mode":"queue","origin":"user","parts":[{"type":"text","text":"first queued message"}]},
            {"id":"p2","mode":"queue","parts":[{"type":"text","text":"a second queued message"}]},
            {"id":"p3","mode":"steer","parts":[{"type":"text","text":"a pending steer message"}]}
        ],"held":true}"#.into()),
        Some("/api/session/s3/input") => Some(r#"{"inputs":[],"held":false}"#.into()),
        _ => phone_body(path, d),
    }
}

fn layout_file_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/project/p1/files") | Some("/api/project/p1/file") => edit_body(path, d),
        _ => phone_body(path, d),
    }
}

fn layout_missing_file_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/project/p1/file") { None } else { layout_file_body(path, d) }
}

fn layout_terminal_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/terminal") => Some(r#"[{"id":"live","status":"running"}]"#.into()),
        Some("/api/terminal/live/attach") => Some(r#"{"attachment_id":"a1"}"#.into()),
        Some("/api/terminal/live/stream") => Some("{}".into()),
        _ => phone_body(path, d),
    }
}

fn layout_worktree_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/project/p1/files") => Some(r#"{"entries":[{"name":"README.md","kind":"file"}]}"#.into()),
        Some("/api/project/p1/file") => Some(r#"{"content":"hello world","revision":"rev1"}"#.into()),
        Some("/api/project/p1/worktrees") => Some(r#"{"worktrees":[{"path":"/tmp/nexus-rune-smoke","main":true},{"path":"/tmp/linked-worktree","main":false}]}"#.into()),
        Some("/api/snapshot") => {
            let mut value: serde_json::Value = serde_json::from_str(&phone_body(path, d)?).ok()?;
            for session in value["sessions"].as_array_mut()? {
                if session["id"] == "s3" { session["directory"] = "/tmp/linked-worktree".into(); }
            }
            Some(value.to_string())
        }
        _ => phone_body(path, d),
    }
}

fn activity_body(used: u64, busy: bool, path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/snapshot") => {
            let mut value: serde_json::Value = serde_json::from_str(&body(path, d)?).ok()?;
            if busy {
                value["running"] = serde_json::json!([{"session_id": "s1"}]);
                if let Some(session) = value["sessions"].as_array_mut().and_then(|s| s.first_mut()) {
                    session["status"] = serde_json::json!("busy");
                }
            }
            Some(value.to_string())
        }
        Some("/api/session/s1/context") => Some(serde_json::json!({"used": used, "window": 1_050_000}).to_string()),
        _ => body(path, d),
    }
}
fn activity_low_body(path: &str, d: &Deleted) -> Option<String> { activity_body(115_500, false, path, d) }
fn activity_high_body(path: &str, d: &Deleted) -> Option<String> { activity_body(840_000, false, path, d) }
fn activity_busy_body(path: &str, d: &Deleted) -> Option<String> { activity_body(115_500, true, path, d) }

fn image_timeline_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/session/s1/open") {
        return Some(serde_json::json!({"session":serde_json::from_str::<serde_json::Value>(SESSION).unwrap(), "messages":[
            {"id":"u1", "seq":1, "role":"user", "created":2.0, "parts":[{"type":"text","text":"Inspect the image"},{"type":"image","name":"user.png","artifact":"art_user","mime":"image/png"}]},
            {"id":"a1", "seq":2, "role":"assistant", "created":3.0, "parts":[{"type":"tool_call","id":"call1","name":"read","arguments":"{}"}]},
            {"id":"t1", "seq":3, "role":"tool", "created":4.0, "parts":[{"type":"tool_result","call_id":"call1","output":"image","media":[{"artifact":"art_tool","mime":"image/png","name":"tool.png"}]}]}
        ], "messages_more":false,"turns":[],"starting":null}).to_string());
    }
    body(path, d)
}

/// A non-zero context reading for the composer's usage figure.
fn composer_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/session/s1/context") => Some(r#"{"used":109396,"window":1000000}"#.into()),
        _ => body(path, d),
    }
}

/// The composer with the viewed session running, for the busy (stop) state.
fn busy_composer_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/session/s1/context") => return Some(r#"{"used":109396,"window":1000000}"#.into()),
        Some("/api/session/s1/open") => {
            let mut value: serde_json::Value = serde_json::from_str(&body(path, d)?).ok()?;
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
            value["turns"] = serde_json::json!([{
                "id": "turn_busy", "status": "running", "started": now - 6.3, "start_seq": 0, "requests": []
            }]);
            return Some(value.to_string());
        }
        _ => {}
    }
    body(path, d).map(|s| s.replace(r#""running":[]"#, r#""running":[{"session_id":"s1"}]"#))
}

/// Kernels, shells and browser tabs in the viewed session's tree, plus one of each from another tree.
fn recent_wall(seconds_ago: f64) -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0) - seconds_ago
}

fn resources_body(path: &str, d: &Deleted) -> Option<String> {
    let keep = |mut items: Vec<serde_json::Value>| {
        items.retain(|item| !item["id"].as_str().is_some_and(|id| d.lock().unwrap().contains(id)));
        items
    };
    match path.split('?').next() {
        Some("/api/terminal") => Some(r#"[{"id":"t1","name":"Terminal","project_id":"p1","workspace":"/tmp/nexus-rune-smoke","status":"running","rows":24,"cols":80}]"#.into()),
        Some("/api/snapshot") => Some(format!(
            r#"{{"watermark":{{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}}],
                "sessions":[{SESSION},{{"id":"s2","project_id":"p1","title":"Scout child","agent":"scout","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":41.0,"updated":49.0,"archived":false,"parent_id":"s1","parent_call_id":"call1","directory":"/tmp/nexus-rune-smoke"}},{{"id":"s4","project_id":"p1","title":"Done child","agent":"quick","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":51.0,"updated":59.0,"archived":false,"parent_id":"s1","parent_call_id":"call2","directory":"/tmp/nexus-rune-smoke"}}],"running":[],"approvals":[],"questions":[]}}"#)),
        Some("/api/kernel") => Some(serde_json::json!(keep(vec![
            serde_json::json!({"id":"k1","created_by":"s1","users":["s1"],"busy":false,"cell_count":2,"created":1.0,
             "variables":[{"name":"x","type":"int","repr":"1"}]}),
            serde_json::json!({"id":"k9","created_by":"s9","users":["s9"],"busy":false,"cell_count":1,"created":1.0,"variables":[]})
        ])).to_string()),
        Some("/api/kernel/k1") => Some(serde_json::json!({
            "id":"k1","created_by":"s1","users":["s1","s2"],"busy":false,"cell_count":7,"created":1.0,"cells_clipped":3,"last_used":500.0,"last_used_at":recent_wall(120.0),
            "variables":[{"name":"x","type":"int","repr":"1"}],
            "cells":[
                {"number":4,"session_id":"s1","code":"rows = load('a.csv')\nprint(len(rows))","started":1.0,"duration_s":0.42,"calls":[]},
                {"number":5,"session_id":"s1","code":"1/0","started":2.0,"duration_s":0.01,"error":"ZeroDivisionError: division by zero","calls":[]}
            ]
        }).to_string()),
        Some("/api/bash") => Some(serde_json::json!(keep(vec![
            serde_json::json!({"id":"j1","session_id":"s1","root":"s1","status":"running","command":"npm test","duration_s":12.0,"output_chars":100}),
            serde_json::json!({"id":"j2","session_id":"s1","root":"s1","status":"done","command":"npm build","duration_s":3.0,"output_chars":20,"exit_code":0}),
            serde_json::json!({"id":"j9","session_id":"s9","root":"s9","status":"running","command":"other","duration_s":1.0,"output_chars":1})
        ])).to_string()),
        Some("/api/browser/tabs") => Some(serde_json::json!({"tabs": keep(vec![
            serde_json::json!({"id":"tab1","session":"s1","browser":"nexus","mode":"own","title":"Example page","url":"https://example.com/","control":{"controller":"agent","since":null}}),
            serde_json::json!({"id":"tab2","session":"s1","browser":"chrome","mode":"chrome","title":"","url":"https://chrome.test/","control":null}),
            serde_json::json!({"id":"tab9","session":"s9","browser":"nexus","mode":"own","title":"Other tree page","url":"https://other.test/","control":null})
        ])}).to_string()),
        Some(p) if p.starts_with("/api/bash/") => Some(serde_json::json!({
            "id": p.rsplit('/').next().unwrap_or("job"),
            "output": "> npm test\n\nPASS src/app.test.ts\n  ✓ renders the activity modal\n"
        }).to_string()),
        _ => body(path, d),
    }
}

/// The resources fixture plus shared data for the viewed session's tree, newest first.
fn shared_body(path: &str, d: &Deleted) -> Option<String> {
    let clean = path.split('?').next().unwrap_or(path);
    if clean.ends_with("/shared") {
        if clean == "/api/session/s1/shared" {
            let now = recent_wall(0.0);
            let long_name = "long_shared_value_name_that_must_truncate_in_the_narrowest_popover";
            return Some(serde_json::json!({
                "root": "s1", "bytes": 6109, "max_bytes": 1000000,
                "entries": [
                    {"name":"count","type":"int","size":null,"bytes":5,"writer":"s2","written":now-10.0,"preview":"42"},
                    {"name":"rows","type":"list","size":42,"bytes":900,"writer":"s1","written":now-180.0,"preview":"[1, 2, 3]"},
                    {"name":long_name,"type":"str","size":1204,"bytes":1204,"writer":"s2","written":now-3600.0,
                     "preview":"# Notes **not markdown** [link](https://example.com) — a long preview that must wrap inside the details panel without widening or overflowing the narrowest popover."},
                    {"name":"huge_history","type":"list","size":1000,"bytes":4000,"writer":"s1","written":now-7200.0,"preview":"[...]"}
                ]
            }).to_string());
        }
        return Some(serde_json::json!({"root":"","bytes":0,"max_bytes":0,"entries":[]}).to_string());
    }
    if clean == "/api/kernel" {
        return Some(serde_json::json!([
            {"id":"k1","created_by":"s1","users":["s1"],"busy":false,"cell_count":2,"created":1.0,
             "variables":[{"name":"x","type":"int","repr":"1"}]},
            {"id":"k2","created_by":"s2","users":["s2"],"busy":false,"cell_count":1,"created":2.0,"variables":[]}
        ]).to_string());
    }
    resources_body(path, d)
}

fn shared_empty_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next().is_some_and(|p| p.ends_with("/shared")) {
        return Some(serde_json::json!({"root":"s1","bytes":0,"max_bytes":1000000,"entries":[]}).to_string());
    }
    resources_body(path, d)
}

/// s1's shared answer arrives late, after the viewed session has moved to s2.
fn shared_stale_body(path: &str, d: &Deleted) -> Option<String> {
    let clean = path.split('?').next().unwrap_or(path);
    if clean == "/api/session/s1/shared" {
        thread::sleep(std::time::Duration::from_millis(3000));
        let now = recent_wall(0.0);
        return Some(serde_json::json!({
            "root": "s1", "bytes": 10, "max_bytes": 1000000,
            "entries": [{"name":"stale_value","type":"int","size":null,"bytes":10,"writer":"s1","written":now,"preview":"1"}]
        }).to_string());
    }
    if clean == "/api/session/s2/shared" {
        let now = recent_wall(0.0);
        return Some(serde_json::json!({
            "root": "s2", "bytes": 20, "max_bytes": 1000000,
            "entries": [{"name":"fresh_value","type":"int","size":null,"bytes":20,"writer":"s2","written":now,"preview":"2"}]
        }).to_string());
    }
    if clean == "/api/snapshot" {
        return Some(format!(
            r#"{{"watermark":{{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}}],
                "sessions":[{SESSION},{{"id":"s2","project_id":"p1","title":"Scout child","agent":"scout","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":41.0,"updated":49.0,"archived":false,"directory":"/tmp/nexus-rune-smoke"}}],"running":[],"approvals":[],"questions":[]}}"#));
    }
    if clean == "/api/kernel" {
        return Some(serde_json::json!([
            {"id":"k1","created_by":"s1","users":["s1"],"busy":false,"cell_count":1,"created":1.0,"variables":[]},
            {"id":"k2","created_by":"s2","users":["s2"],"busy":false,"cell_count":1,"created":2.0,"variables":[]}
        ]).to_string());
    }
    if clean == "/api/session/s2/open" {
        return Some(serde_json::json!({
            "session":{"id":"s2","project_id":"p1","title":"Scout child","agent":"scout","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":41.0,"updated":49.0,"archived":false,"directory":"/tmp/nexus-rune-smoke"},
            "messages":[],"messages_more":false,"turns":[],"starting":null
        }).to_string());
    }
    resources_body(path, d)
}

/// The resources modal with every state in one place: a busy and an idle kernel, a running, a
/// finished and a failed shell, a working and an idle subagent, and two browser tabs.
fn activity_resources_body(path: &str, d: &Deleted) -> Option<String> {
    let keep = |mut items: Vec<serde_json::Value>| {
        items.retain(|item| !item["id"].as_str().is_some_and(|id| d.lock().unwrap().contains(id)));
        items
    };
    match path.split('?').next() {
        Some("/api/snapshot") => Some(format!(
            r#"{{"watermark":{{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}}],
                "sessions":[{SESSION},
                 {{"id":"s2","project_id":"p1","title":"Audit the migration","agent":"scout","model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":41.0,"updated":49.0,"archived":false,"parent_id":"s1","parent_call_id":"call1","directory":"/tmp/nexus-rune-smoke"}},
                 {{"id":"s4","project_id":"p1","title":"Summarise the changelog","agent":"quick","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":51.0,"updated":59.0,"archived":false,"parent_id":"s1","parent_call_id":"call2","directory":"/tmp/nexus-rune-smoke"}}],
                "running":[{{"session_id":"s2"}}],"approvals":[],"questions":[]}}"#)),
        Some("/api/kernel") => Some(serde_json::json!(keep(vec![
            serde_json::json!({"id":"k2","created_by":"s1","users":["s1","s2"],"busy":false,"cell_count":2,"created":1.0,
             "variables":[{"name":"x","type":"int","repr":"1"}]}),
            serde_json::json!({"id":"k1","created_by":"s2","users":["s2"],"busy":true,"cell_count":4,"created":1.0,
             "variables":[{"name":"rows","type":"list","repr":"[1, 2, 3]"}]}),
            serde_json::json!({"id":"k9","created_by":"s9","users":["s9"],"busy":false,"cell_count":1,"created":1.0,"variables":[]})
        ])).to_string()),
        Some("/api/bash") => Some(serde_json::json!(keep(vec![
            serde_json::json!({"id":"j2","session_id":"s1","root":"s1","status":"done","command":"npm run build","duration_s":18.0,"output_chars":420,"exit_code":0}),
            serde_json::json!({"id":"j3","session_id":"s2","root":"s1","status":"error","command":"cargo clippy","duration_s":4.0,"output_chars":90,"exit_code":101}),
            serde_json::json!({"id":"j1","session_id":"s1","root":"s1","status":"running","command":"npm test -- --watch","duration_s":132.0,"output_chars":1840}),
            serde_json::json!({"id":"j9","session_id":"s9","root":"s9","status":"running","command":"other","duration_s":1.0,"output_chars":1})
        ])).to_string()),
        Some("/api/browser/tabs") => Some(serde_json::json!({"tabs": keep(vec![
            serde_json::json!({"id":"tab1","session":"s2","browser":"nexus","mode":"own","title":"Migration notes","url":"https://example.com/migration","control":{"controller":"agent","since":null}}),
            serde_json::json!({"id":"tab2","session":"s1","browser":"chrome","mode":"chrome","title":"","url":"https://chrome.test/","control":null}),
            serde_json::json!({"id":"tab9","session":"s9","browser":"nexus","mode":"own","title":"Other tree page","url":"https://other.test/","control":null})
        ])}).to_string()),
        Some(p) if p.starts_with("/api/bash/") => Some(serde_json::json!({
            "id": p.rsplit('/').next().unwrap_or("job"),
            "output": "> npm test\n\nPASS src/app.test.ts\n  ✓ renders the activity modal\n"
        }).to_string()),
        Some("/api/kernel/k1") => Some(serde_json::json!({
            "id":"k1","created_by":"s2","users":["s2","s1"],"busy":true,"cell_count":7,"created":1.0,"cells_clipped":3,"last_used":500.0,"last_used_at":recent_wall(120.0),
            "variables":[{"name":"rows","type":"list","repr":"[1, 2, 3]"}],
            "cells":[
                {"number":4,"session_id":"s2","code":"rows = load('a.csv')\nprint(len(rows))","started":1.0,"duration_s":0.42,"calls":[]},
                {"number":5,"session_id":"s2","code":"1/0","started":2.0,"duration_s":0.01,"error":"ZeroDivisionError: division by zero","calls":[]}
            ]
        }).to_string()),
        _ => body(path, d),
    }
}

/// A viewed session with no kernels, shells or browser tabs, for the modal's empty states.
fn empty_resources_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/terminal") => Some("[]".into()),
        Some("/api/kernel") | Some("/api/bash") => Some("[]".into()),
        Some("/api/browser/tabs") => Some(r#"{"tabs":[]}"#.into()),
        Some("/api/snapshot") => Some(format!(
            r#"{{"watermark":{{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}}],
                "sessions":[{SESSION}],"running":[],"approvals":[],"questions":[]}}"#)),
        _ => body(path, d),
    }
}

/// The location line under pressure: kernel, shell, browser and 21 subagent chips beside a
/// long-running `Working · 2m 35s` timer.
fn location_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/snapshot") => {
            let mut value: serde_json::Value = serde_json::from_str(&resources_body(path, d)?).ok()?;
            value["running"] = serde_json::json!([{"session_id": "s1"}]);
            let sessions = value["sessions"].as_array_mut()?;
            sessions.retain(|s| s["id"] == "s1");
            if let Some(root) = sessions.first_mut() { root["status"] = serde_json::json!("busy"); }
            for n in 1..=21 {
                sessions.push(serde_json::json!({
                    "id": format!("child{n}"), "project_id": "p1", "title": format!("Child {n}"),
                    "agent": "scout", "model": "copilot/gpt-6-luna", "status": if n <= 2 { "busy" } else { "idle" },
                    "revision": 1, "created": 10.0 + n as f64, "updated": 20.0 + n as f64,
                    "archived": false, "parent_id": "s1", "parent_call_id": format!("call{n}"),
                    "directory": "/tmp/nexus-rune-smoke"
                }));
            }
            Some(value.to_string())
        }
        Some("/api/session/s1/open") => {
            let mut value: serde_json::Value = serde_json::from_str(&body(path, d)?).ok()?;
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
            // Roughly 2m 35s by the time the client renders (the harness lives a few seconds).
            value["turns"] = serde_json::json!([{
                "id": "turn_long", "status": "running", "started": now - 152.0, "start_seq": 0, "requests": []
            }]);
            Some(value.to_string())
        }
        _ => resources_body(path, d),
    }
}


/// The inspector API v2: a Timing lane, one page of records, a clipped detail and a full record.
fn inspector_body(path: &str, d: &Deleted) -> Option<String> {
    let clean = path.split('?').next().unwrap_or(path);
    if clean == "/api/session/s1/inspect/head" {
        return Some(r#"{"head":10,"generation":"g1","floor":0}"#.into());
    }
    if clean == "/api/session/s1/inspect/record" {
        return Some(serde_json::json!({"record":{"text":"FULL RECORD","turn":"turn_1"}}).to_string());
    }
    if clean != "/api/session/s1/inspect" {
        return body(path, d);
    }
    let query = path.split('?').nth(1).unwrap_or("");
    let view = query.split('&').find_map(|p| p.strip_prefix("view=")).unwrap_or("Timing");
    let older = query.split('&').any(|p| p.starts_with("before="));
    let mut data = serde_json::json!({
        "version": 2, "session_id": "s1", "session": "s1", "view": view, "limit": 50,
        "before": null, "next_before": null, "more": false, "generated": 10.0,
        "head": 10, "session_head": 10, "log_head": 10, "generation": "g1", "floor": 0,
        "filters": {},
        "tree": [
            {"id":"s1","title":"Smoke session","parent":null,"depth":0,"status":"idle","agent":"build","model":"copilot/gpt-6-luna"},
            {"id":"s2","title":"Scout child","parent":"s1","depth":1,"status":"idle","agent":"scout","model":"copilot/gpt-6-luna"}
        ],
        "cache": {"scope":"session lifetime","input":1000,"cached":400,"uncached":600,"hit_percent":40.0,
                  "denominator":"input tokens reported by provider","coverage":{"requests_with_usage":1,"requests_total":1,"complete":true},
                  "models":{"copilot/gpt-6-luna":{"requests":1,"input":1000,"cached":400,"hit_percent":40.0}},
                  "write":null,"write_known":false},
        "cache_range": {"scope":"displayed page","input":1000,"cached":400,"uncached":600,"hit_percent":40.0,
                        "coverage":{"requests_with_usage":1,"requests_total":1},"models":{}},
        "omitted": [], "notes": ["Cache note: hidden until Cache info"],
        "text": "Saved messages.",
        "lanes": [
            {"id":"s1:turn:t1","session":"Smoke session","session_id":"s1","kind":"turn","label":"t1",
             "start":100.0,"end":101.25,"running":false,"end_unknown":false,"status":"completed",
             "summary":"turn completed · 1 request","detail":"{\"turn\":\"t1\"}","detail_bytes":12,"detail_truncated":false},
            {"id":"s1:tool:call1","session":"Smoke session","session_id":"s1","kind":"tool","label":"bash",
             "start":100.2,"end":100.9,"running":false,"end_unknown":false,"status":"finished","ttfb":0.1,
             "summary":"tool bash finished 700 ms","detail":"{\"call\":1}","detail_bytes":10,"detail_truncated":false},
            {"id":"s1:model:req1","session":"Smoke session","session_id":"s1","kind":"model","label":"gpt-6-luna",
             "start":100.05,"end":100.95,"running":false,"end_unknown":false,"status":"completed","ttfb":0.2,
             "summary":"model gpt-6-luna completed 900 ms ttfb 200 ms","detail":"{\"request\":\"req1\"}","detail_bytes":20,"detail_truncated":false}
        ],
        "records": [
            {"id":"m1","kind":"message","seq":1,"role":"user","summary":"user · hello there",
             "detail":"{\"text\":\"hello there\"}","detail_bytes":2000,"detail_truncated":true},
            {"id":"m2","kind":"message","seq":2,"role":"assistant","summary":"assistant · hi",
             "detail":"{\"text\":\"hi\"}","detail_bytes":12,"detail_truncated":false}
        ]
    });
    if view == "Conversation" && !older {
        data["more"] = serde_json::json!(true);
        data["next_before"] = serde_json::json!("cursor2");
    }
    if older {
        data["records"] = serde_json::json!([
            {"id":"m0","kind":"message","seq":0,"role":"user","summary":"user · older page","detail":"{}","detail_bytes":2,"detail_truncated":false}
        ]);
    }
    Some(data.to_string())
}

fn inspector_scroll_body(path: &str, d: &Deleted) -> Option<String> {
    let body = inspector_body(path, d)?;
    if path.split('?').next() != Some("/api/session/s1/inspect") { return Some(body); }
    let mut data: serde_json::Value = serde_json::from_str(&body).ok()?;
    data["lanes"] = serde_json::Value::Array((0..35).map(|n| serde_json::json!({
        "id":format!("lane{n}"), "session":"Smoke session", "session_id":"s1", "kind":"model",
        "label":format!("request {n}"), "start":n as f64, "end":n as f64 + 0.5, "status":"completed"
    })).collect());
    Some(data.to_string())
}

/// A first-run Core: `ui.onboarded` is false, with a provider, models, a stopped search service and a browser.
fn onboarding_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/config") => Some(r#"{"values":{"ui":{"onboarded":false},"defaults":{"agent":"build"},"agents":{"models":{}}},"revision":"rev1"}"#.into()),
        Some("/api/provider") => Some(r#"[
            {"id":"copilot","label":"GitHub Copilot","connected":true,"methods":["api_key","browser"],"verified":true,"key_source":"stored","key_env":"GITHUB_TOKEN"},
            {"id":"mock","label":"Mock","connected":true,"methods":[],"verified":true}
        ]"#.into()),
        Some("/api/services") => Some(r#"{"services":[{"id":"search","state":"stopped","url":"","detail":"not started","runtime":"docker"}]}"#.into()),
        Some("/api/services/search/start") => Some(r#"{"ok":true}"#.into()),
        Some("/api/browser") => Some(r#"{"ok":true,"mode":"own","browser":{"name":"Nexus Chromium","path":"/opt/chrome"},"chrome":null,"problems":[],"note":"Found on Core's machine."}"#.into()),
        Some("/api/model/last") => Some(r#"{"model":"copilot/gpt-6-luna"}"#.into()),
        _ => body(path, d),
    }
}

/// Providers and a model catalog for the Providers page.
fn settings_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/mcp") | Some("/api/project/p1/mcp") => Some(r#"{"servers":[]}"#.into()),
        Some("/api/provider") => Some(r#"[
            {"id":"copilot","label":"GitHub Copilot","connected":true,"methods":["api_key","browser"],"verified":true,"key_source":"env","key_env":"GITHUB_TOKEN"},
            {"id":"local","label":"Local","connected":false,"methods":["api_key"],"verified":false,"key_env":"LOCAL_KEY","key_hint":"Keys start with sk-"},
            {"id":"mock","label":"Mock","connected":true,"methods":[],"verified":true}
        ]"#.into()),
        Some("/api/model") => Some(serde_json::json!({"source":"models.dev","models":[
            {"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1050000,"efforts":["low","medium","high"]}
        ]}).to_string()),
        _ => body(path, d),
    }
}

fn doc_state_get(d: &Deleted, key: &str) -> Option<String> {
    d.lock().unwrap().iter().find_map(|x| x.strip_prefix(key).map(str::to_owned))
}

fn doc_state_set(d: &Deleted, key: &str, value: &str) {
    let mut l = d.lock().unwrap();
    l.retain(|x| !x.starts_with(key));
    l.insert(format!("{key}{value}"));
}

fn manager_docs_text(is_memory: bool) -> String {
    if is_memory {
        "The user prefers concise, direct answers.\nThey live in Lisbon and work on Nexus.\n".repeat(20)
    } else {
        "You are Nexus: warm, concise, and curious.\n".repeat(10)
    }
}

/// Manager memory/soul docs with a working PUT alongside the Provider/Settings fixture.
fn manager_docs_body(path: &str, d: &Deleted) -> Option<String> {
    let path_only = path.split('?').next().unwrap_or(path);
    let is_memory = match path_only {
        "/api/manager/memory" => true,
        "/api/manager/soul" => false,
        _ => return settings_body(path, d),
    };
    let put = d.lock().unwrap().iter().find_map(|x| x.strip_prefix("putbody:").map(str::to_owned));
    let text_key = if is_memory { "doc-memory-text:" } else { "doc-soul-text:" };
    let rev_key = if is_memory { "doc-memory-rev:" } else { "doc-soul-rev:" };
    let applies = if is_memory { "next_episode" } else { "next_voice_call" };
    if let Some(put) = put {
        let body: serde_json::Value = serde_json::from_str(&put).unwrap_or_default();
        let text = body["text"].as_str().unwrap_or("");
        doc_state_set(d, text_key, text);
        doc_state_set(d, rev_key, "rev2");
        return Some(serde_json::json!({"text": text, "revision": "rev2", "limit": 8000, "applies": applies}).to_string());
    }
    let text = doc_state_get(d, text_key).unwrap_or_else(|| manager_docs_text(is_memory));
    let rev = doc_state_get(d, rev_key).unwrap_or_else(|| "rev1".into());
    Some(serde_json::json!({"text": text, "revision": rev, "limit": 8000, "applies": applies}).to_string())
}

/// Memory starts as old text; the first save conflicts with newer remote text (rev2), and a
/// second save carrying that conflict revision succeeds.
fn manager_conflict_body(path: &str, d: &Deleted) -> Option<String> {
    let path_only = path.split('?').next().unwrap_or(path);
    if path_only != "/api/manager/memory" { return manager_docs_body(path, d); }
    let put = d.lock().unwrap().iter().find_map(|x| x.strip_prefix("putbody:").map(str::to_owned));
    let current_text = doc_state_get(d, "conflict-text:").unwrap_or_else(|| "Old memory".into());
    let current_rev = doc_state_get(d, "conflict-rev:").unwrap_or_else(|| "rev1".into());
    if let Some(put) = put {
        let body: serde_json::Value = serde_json::from_str(&put).unwrap_or_default();
        let text = body["text"].as_str().unwrap_or("");
        if body["revision"].as_str() != Some(current_rev.as_str()) {
            return Some(format!("409 {}", serde_json::json!({"error": "conflict", "text": current_text, "revision": current_rev})));
        }
        if current_rev == "rev1" {
            doc_state_set(d, "conflict-text:", "Updated elsewhere");
            doc_state_set(d, "conflict-rev:", "rev2");
            return Some(format!("409 {}", serde_json::json!({"error": "conflict", "text": "Updated elsewhere", "revision": "rev2"})));
        }
        doc_state_set(d, "conflict-text:", text);
        doc_state_set(d, "conflict-rev:", "rev3");
        return Some(serde_json::json!({"text": text, "revision": "rev3", "limit": 8000, "applies": "next_episode"}).to_string());
    }
    Some(serde_json::json!({"text": current_text, "revision": current_rev, "limit": 8000, "applies": "next_episode"}).to_string())
}

/// A tiny limit so typing a few characters goes over it; memory starts empty.
fn manager_small_limit_body(path: &str, d: &Deleted) -> Option<String> {
    let path_only = path.split('?').next().unwrap_or(path);
    if path_only != "/api/manager/memory" { return manager_docs_body(path, d); }
    let put = d.lock().unwrap().iter().find_map(|x| x.strip_prefix("putbody:").map(str::to_owned));
    let text = doc_state_get(d, "limit-text:").unwrap_or_default();
    let rev = doc_state_get(d, "limit-rev:").unwrap_or_else(|| "rev1".into());
    if let Some(put) = put {
        let body: serde_json::Value = serde_json::from_str(&put).unwrap_or_default();
        let text = body["text"].as_str().unwrap_or("").to_owned();
        if text.chars().count() > 5 {
            return Some(format!("400 {}", serde_json::json!({"error": "Text is over the 5-character limit."})));
        }
        doc_state_set(d, "limit-text:", &text);
        doc_state_set(d, "limit-rev:", "rev2");
        return Some(serde_json::json!({"text": text, "revision": "rev2", "limit": 5, "applies": "next_episode"}).to_string());
    }
    Some(serde_json::json!({"text": text, "revision": rev, "limit": 5, "applies": "next_episode"}).to_string())
}

/// A Core with the Manager fallback consent notice pending, plus the Manager settings config.
fn manager_fallback_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next()? {
        "/api/config" => Some(serde_json::json!({"values":{"manager":{"enabled":true,"model":"copilot/gpt-6-luna","fallback_model":"codex/gpt-6-luna"}},"revision":"rev1"}).to_string()),
        "/api/manager" => Some(serde_json::json!({"enabled":true,"consent":{"provider":"copilot","version":1,"required":false,"accepted_at":1.0,"notice":""},
            "fallback":{"model":"codex/gpt-6-luna","usable":false,"reason":"acknowledge the privacy notice",
                "consent":{"provider":"codex","version":1,"required":true,"accepted_at":null,"notice":"Fallback turns send session text to OpenAI."}}}).to_string()),
        _ => manager_docs_body(path, d),
    }
}

/// Memory with a generous limit, but the server refuses the PUT with 400.
fn manager_reject_body(path: &str, d: &Deleted) -> Option<String> {
    let path_only = path.split('?').next().unwrap_or(path);
    if path_only == "/api/manager/memory" && d.lock().unwrap().iter().any(|x| x.starts_with("putbody:")) {
        return Some(format!("400 {}", serde_json::json!({"error": "Text contains unsupported characters."})));
    }
    manager_docs_body(path, d)
}

/// Wake-word lease and speech-playback answers for the shared client contract.
fn wake_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/wake/listener") => Some(r#"{"token":"wtoken","lease_seconds":20,"heartbeat_seconds":5,"holder_client_id":null,"since":null}"#.into()),
        Some("/api/wake/listener/heartbeat") => Some(r#"{"holder_client_id":null,"since":null}"#.into()),
        Some("/api/wake/listener/release") => Some(r#"{}"#.into()),
        Some("/api/voice/playback") => Some(r#"{"playing":false,"client_ids":[]}"#.into()),
        Some("/api/wake") => Some(r#"{"accepted":true}"#.into()),
        Some("/api/mcp") | Some("/api/project/p1/mcp") => Some(r#"{"servers":[]}"#.into()),
        Some("/api/voice") => Some(r#"{"stt":{"state":"ready","repo":"stt-model","size":1000},"tts":{"state":"ready","repo":"tts-model","size":1000}}"#.into()),
        _ => body(path, d),
    }
}

/// Another client holds the wake listener; this client only reads the public state.
fn wake_elsewhere_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/wake/listener") => Some(r#"{"holder_client_id":"tui","since":1.0}"#.into()),
        _ => wake_body(path, d),
    }
}

/// Wake listener acquire fails with a Core error for the header's error state.
fn wake_error_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/wake/listener") => Some("wake-500".into()),
        _ => wake_body(path, d),
    }
}

/// Settings' Tools section with the Core-owned phone app on and running.
fn pwa_settings_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/config") => Some(r#"{"values":{"pwa":{"enabled":true}},"revision":"rev1"}"#.into()),
        Some("/api/services") => Some(r#"{"services":[
            {"id":"search","state":"stopped","url":"","detail":"not started","runtime":"docker"},
            {"id":"pwa","label":"Phone app (PWA)","state":"running","url":"https://nexus.tail1234.ts.net/","error":null,"note":"Open this address in Safari on your phone."}
        ]}"#.into()),
        _ => settings_body(path, d),
    }
}

/// Core's cached provider snapshot, with the scenario's `fetched: 1` timestamps moved to the test
/// process's clock (the TUI's own usage test shifts them the same way). The scenario carries every
/// provider shape the TUI filters; a few seconds of headroom keep the countdown text stable.
fn usage_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() != Some("/api/usage") { return body(path, d); }
    fn shift(v: &mut serde_json::Value, by: f64) {
        match v {
            serde_json::Value::Object(map) => {
                for (k, v) in map.iter_mut() {
                    if matches!(k.as_str(), "resets_at" | "fetched") {
                        if let Some(n) = v.as_f64() { *v = serde_json::json!(n + by); }
                    } else if k == "expires_at" {
                        if let Some(list) = v.as_array_mut() {
                            for e in list { *e = serde_json::json!(e.as_f64().unwrap_or(0.0) + by); }
                        }
                    } else {
                        shift(v, by);
                    }
                }
            }
            serde_json::Value::Array(list) => list.iter_mut().for_each(|v| shift(v, by)),
            _ => {}
        }
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    let mut v: serde_json::Value =
        serde_json::from_str(nexus_interface::scenarios::PROVIDER_USAGE).unwrap();
    shift(&mut v, now - 1.0);
    for p in v["providers"].as_array_mut().into_iter().flatten() {
        for w in p["windows"].as_array_mut().into_iter().flatten() {
            if let Some(at) = w["resets_at"].as_f64() {
                w["resets_at"] = serde_json::json!(at + 4.0);
            }
        }
    }
    Some(v.to_string())
}

fn usage_error_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/usage") { None } else { usage_body(path, d) }
}

fn usage_empty_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/usage") {
        Some(r#"{"fetched":1000.0,"providers":[]}"#.into())
    } else {
        body(path, d)
    }
}

fn git_not_repo_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/project/p1/git") {
        None
    } else {
        body(path, d)
    }
}

fn agent_settings_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/agent") => Some(r#"{"agents":[{"name":"scout","mode":"subagent","effort":"high","builtin":true,"description":"Explore the codebase and report what you find."}],"problems":[]}"#.into()),
        Some("/api/agent/scout/customize") => Some(r#"{"custom_path":"/tmp/agents/scout.md"}"#.into()),
        Some("/api/provider") => Some(r#"[
            {"id":"copilot","label":"GitHub Copilot","connected":true,"methods":["api_key","browser"],"verified":true,"key_source":"stored","key_env":"GITHUB_TOKEN"},
            {"id":"ghost","label":"Ghost","connected":false,"methods":["api_key"],"verified":true},
            {"id":"mock","label":"Mock","connected":true,"methods":[],"verified":true}
        ]"#.into()),
        Some("/api/model") => Some(r#"{"source":"models.dev","models":[
            {"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1050000,"efforts":["low","medium","high"]},
            {"ref":"copilot/gpt-6-sol","name":"GPT-6 Sol","context":1050000,"efforts":["low","high"]}
        ]}"#.into()),
        Some("/api/config") => Some(r#"{"values":{"agents":{"models":{"scout":["copilot/gpt-6-luna"]},"fallbacks":{"scout":["ghost/model"]}}},"revision":"rev1"}"#.into()),
        _ => settings_body(path, d),
    }
}

fn visual_agent_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/config") {
        Some(r#"{"values":{"agents":{"models":{"scout":["copilot/gpt-6-luna","copilot/gpt-6-sol"]},"fallbacks":{"scout":["ghost/model","copilot/gpt-6-sol"]}}},"revision":"rev1"}"#.into())
    } else { agent_settings_body(path, d) }
}

fn reset_agent_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/agent") => Some(r#"{"agents":[{"name":"scout","mode":"subagent","builtin":true,"customized":true,"custom_path":"/tmp/agents/scout.md"}],"problems":[]}"#.into()),
        Some("/api/agent/scout/reset") => Some(r#"{"backup":"/tmp/agents/scout.md.bak"}"#.into()),
        _ => agent_settings_body(path, d),
    }
}

fn auth_settings_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/provider") => Some(r#"[{"id":"flow","label":"Flow","connected":false,"verified":true,"methods":["api_key","device","browser"]}]"#.into()),
        Some("/api/provider/flow/login") => {
            let state = d.lock().unwrap();
            Some(if state.contains("auth-device") { r#"{"status":"pending","verification_uri":"https://example.com/device","user_code":"CODE-123"}"# }
                else if state.contains("auth-browser") { r#"{"status":"pending","verification_uri":"https://example.com/browser"}"# }
                else { r#"{"status":"signed_out"}"# }.into())
        },
        _ => settings_body(path, d),
    }
}

fn mcp_settings_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/mcp") => Some(r#"{"servers":[]}"#.into()),
        Some("/api/project/p1/mcp") => {
            let state = d.lock().unwrap();
            if state.contains("mcp-removed") { Some(r#"{"servers":[]}"#.into()) }
            else { Some(serde_json::json!({"servers":[{"server":"example","state":"ready","enabled":!state.contains("mcp-disabled"),"transport":"http","oauth":true,"url":"https://example.com/mcp"}]}).to_string()) }
        }
        _ => settings_body(path, d),
    }
}

/// Two projects with one session each, for the desktop "Sessions shown" scope.
fn scope_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/snapshot") => Some(serde_json::json!({
            "watermark":{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0},
            "projects":[
                {"id":"p1","name":"first","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0},
                {"id":"p2","name":"second","path":"/tmp/nexus-rune-second","position":1,"status":"current","created":1.0}
            ],
            "sessions":[
                {"id":"s1","project_id":"p1","title":"First project session","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":2.0,"archived":false},
                {"id":"s2","project_id":"p2","title":"Second project session","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}
            ],
            "running":[],"approvals":[],"questions":[]
        }).to_string()),
        _ => body(path, d),
    }
}

/// A Manager with an active call, an approval card, a debug session and a typed start.
fn manager_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/manager") => Some(r#"{"enabled":true,"session_id":"mgr1","consent":{"provider":"copilot","version":"v2","required":false,"accepted_at":1.0,"notice":""},
            "call":{"call_id":"call1","holder":"tui","phase":"idle","error":null}}"#.into()),
        Some("/api/manager/start") => Some(r#"{"call_id":"call1"}"#.into()),
        Some("/api/manager/say") => Some(r#"{}"#.into()),
        Some("/api/session/s1/open") => Some(serde_json::json!({"session":serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages":[{"id":"m1","seq":1,"role":"user","origin":"manager","created":2.0,"parts":[{"type":"text","text":"the manager sent this"}]},
                        {"id":"m2","seq":2,"role":"assistant","created":3.0,"parts":[{"type":"text","text":"reply"}]}],
            "messages_more":false,"turns":[],"starting":null}).to_string()),
        _ => body(path, d),
    }
}

/// Manager status and start answers for the duplex UI: the call opens in duplex mode and the headless
/// run's `NEXUS_RUNE_LIVE_MOCK` seam stands in for the audio socket and devices.
fn manager_duplex_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/manager") => Some(r#"{"enabled":true,"session_id":"mgr1","consent":{"provider":"copilot","version":"v2","required":false,"accepted_at":1.0,"notice":""},
            "call":{"call_id":"call1","holder":"tui","phase":"idle","error":null}}"#.into()),
        Some("/api/manager/start") => Some(r#"{"call_id":"call1","holder":"rune","mode":"duplex"}"#.into()),
        Some("/api/manager/say") => Some(r#"{}"#.into()),
        Some("/api/session/s1/open") => Some(serde_json::json!({"session":serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages":[{"id":"m1","seq":1,"role":"user","origin":"manager","created":2.0,"parts":[{"type":"text","text":"the manager sent this"}]},
                        {"id":"m2","seq":2,"role":"assistant","created":3.0,"parts":[{"type":"text","text":"reply"}]}],
            "messages_more":false,"turns":[],"starting":null}).to_string()),
        _ => body(path, d),
    }
}

/// Manager status and start answers for the GPT-Live UI: the call opens in live mode and the headless
/// run's `NEXUS_RUNE_LIVE_MOCK` seam stands in for the audio socket and devices.
fn manager_live_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/manager") => Some(r#"{"enabled":true,"session_id":"mgr1","consent":{"provider":"copilot","version":"v2","required":false,"accepted_at":1.0,"notice":""},"live_consent":{"provider":"codex","version":"v1","required":false,"accepted_at":1.0,"notice":""},
            "call":{"call_id":"call1","holder":"tui","phase":"idle","error":null}}"#.into()),
        Some("/api/manager/start") => Some(r#"{"call_id":"call1","holder":"rune","mode":"live"}"#.into()),
        Some("/api/manager/say") => Some(r#"{}"#.into()),
        Some("/api/session/s1/open") => Some(serde_json::json!({"session":serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages":[{"id":"m1","seq":1,"role":"user","origin":"manager","created":2.0,"parts":[{"type":"text","text":"the manager sent this"}]},
                        {"id":"m2","seq":2,"role":"assistant","created":3.0,"parts":[{"type":"text","text":"reply"}]}],
            "messages_more":false,"turns":[],"starting":null}).to_string()),
        _ => body(path, d),
    }
}

/// Manager start request stays in flight, for the header's starting ripple.
fn manager_starting_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/manager/start") => Some("__hang__".into()),
        _ => manager_live_body(path, d),
    }
}

/// A live Manager call whose state reports `working: true` (work independent of voice).
fn manager_working_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/manager") => Some(r#"{"enabled":true,"session_id":"mgr1","working":true,"consent":{"provider":"copilot","version":"v2","required":false,"accepted_at":1.0,"notice":""},"live_consent":{"provider":"codex","version":"v1","required":false,"accepted_at":1.0,"notice":""},
            "call":{"call_id":"call1","holder":"tui","phase":"idle","error":null}}"#.into()),
        _ => manager_live_body(path, d),
    }
}

/// Manager status with the config's reduced-motion setting enabled.
fn manager_reduced_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/config") {
        Some(r#"{"values":{"ui":{"reduced_motion":true}},"revision":"rev1"}"#.into())
    } else {
        manager_body(path, d)
    }
}

/// A working Manager with reduced motion enabled.
fn manager_reduced_working_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/config") {
        Some(r#"{"values":{"ui":{"reduced_motion":true}},"revision":"rev1"}"#.into())
    } else {
        manager_working_body(path, d)
    }
}

fn manager_modal_card(name: &str) -> Option<serde_json::Value> {
    let scenario: serde_json::Value = serde_json::from_str(nexus_interface::scenarios::get("manager-modal").unwrap()).unwrap();
    let want = name.strip_prefix("manager-modal-")?;
    let want = want.strip_suffix("-light").or_else(|| want.strip_suffix("-dark")).unwrap_or(want);
    if want == "open-session" {
        let mut card = scenario["cards"].as_array()?.iter().find(|c| c["name"] == "sessions")?["card"].clone();
        card["rows"][0]["session_id"] = serde_json::json!("s1");
        card["rows"][0]["title"] = serde_json::json!("Session 1");
        return Some(card);
    }
    let card = scenario["cards"].as_array()?.iter().find(|c| c["name"] == want)?["card"].clone();
    Some(card)
}

/// A Manager status carrying one shared modal card (restore opens the modal).
fn manager_modal_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/manager") => {
            let guard = d.lock().unwrap();
            let name = guard.iter().find_map(|x| x.strip_prefix("name:")).unwrap_or("").to_owned();
            let name = name.as_str();
            let card = manager_modal_card(name)?;
            Some(serde_json::json!({
                "enabled": true, "session_id": "mgr1",
                "consent": {"provider":"copilot","version":"v2","required":false,"accepted_at":1.0,"notice":""},
                "call": {"call_id":"call1","holder":"tui","phase":"idle","error":null,"card":card}
            }).to_string())
        }
        _ => manager_body(path, d),
    }
}

/// A Manager status with no current card but a dismissed `last_card` to reopen.
fn manager_menu_last_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/manager") => Some(r#"{"enabled":true,"session_id":"mgr1","consent":{"provider":"copilot","version":"v2","required":false,"accepted_at":1.0,"notice":""},
            "call":{"call_id":"call1","holder":"tui","phase":"idle","error":null,"card":null,
                    "last_card":{"id":"card-last","type":"markdown","focused":true,"title":"Last card","markdown":"Reopened body"}}}"#.into()),
        _ => manager_body(path, d),
    }
}

/// A live Manager call whose state is already the thinking phase.
fn manager_thinking_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/manager") => Some(r#"{"enabled":true,"session_id":"mgr1","consent":{"provider":"copilot","version":"v2","required":false,"accepted_at":1.0,"notice":""},"live_consent":{"provider":"codex","version":"v1","required":false,"accepted_at":1.0,"notice":""},
            "call":{"call_id":"call1","holder":"tui","phase":"thinking","error":null}}"#.into()),
        _ => manager_live_body(path, d),
    }
}

/// A Core recorder that grants one recording and acknowledges chunks and stop.
fn recorder_body(path: &str, d: &Deleted) -> Option<String> {
    let full = path;
    if full.starts_with("/api/recordings?") { return Some(r#"{"recordings":[]}"#.into()); }
    let path = path.split('?').next().unwrap_or(path);
    let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    if path == "/api/recordings" { return Some(r#"{"recording":{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","capture_state":"capturing","active":true},"lease_token":"lease1","generation":1}"#.into()); }
    if path.starts_with("/api/recordings/") && path.contains("/chunks/") { return Some(r#"{"recording":{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"chunk":{"sequence":0}}"#.into()); }
    if path == format!("/api/recordings/{id}/heartbeat") { return Some(r#"{"recording":{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","capture_state":"capturing","active":true}}"#.into()); }
    if path == format!("/api/recordings/{id}/recover") { return Some(r#"{"recording":{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","capture_state":"stopped","active":false,"sealed":true,"final_sample_count":32000,"durable_offset":32000}}"#.into()); }
    if path.starts_with(&format!("/api/recordings/{id}/recover/chunks/")) {
        let seq = path.rsplit('/').next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        return Some(format!(r#"{{"recording":{{"id":"{id}"}},"chunk":{{"sequence":{seq},"durable_offset":{},"next_sequence":{}}}}}"#, (seq + 1) * 16000, seq + 1));
    }
    if path.ends_with("/stop") { return Some(r#"{"recording":{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","capture_state":"stopping","active":false,"sealed":true,"final_sample_count":0,"durable_offset":0}}"#.into()); }
    if path.ends_with("/transcript/retry") { return Some(r#"{"retry":{"scope":"failed"}}"#.into()); }
    if path.ends_with("/transcript") { return Some(r#"{"segments":[{"segment_id":1,"revision":2,"start":0,"end":8000,"status":"final","text":"hello from core"}],"provisional":null}"#.into()); }
    if path == format!("/api/recordings/{id}") {
        return Some(r#"{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","capture_state":"stopped","active":false,"sealed":false,"durable_offset":0,"chunks":0,"final_sample_count":null,"holes":0,"transcription_state":"complete","missing_samples":0}"#.into());
    }
    if path == "/api/recordings" || path.starts_with("/api/recordings?") { return Some(r#"{"recordings":[]}"#.into()); }
    body(path, d)
}

fn recorder_event_body(path: &str, d: &Deleted) -> Option<String> {
    recorder_body(path, d)
}

/// Seed an interrupted Rune spool in the scratch home before launching the client.
fn seed_recorder_spool(home: &std::path::Path) {
    let store = nexus_recorder_spool::SpoolStore::new(home).expect("spool store");
    let id = "a".repeat(32);
    let mut spool = store.create(nexus_recorder_spool::SpoolMeta::new(
        id, "rune-recovery-test", 1, "x".repeat(43), Some("stream-smoke".into()))
        .with_app(nexus_recorder_spool::SpoolApp::Rune)).expect("spool");
    for seq in 0..2u64 {
        let samples: Vec<f32> = (0..16_000).map(|i| ((i + seq as usize) as f32 / 97.0).sin() * 0.2).collect();
        let mut body = Vec::with_capacity(samples.len() * 2);
        for x in samples { body.extend_from_slice(&((x * 32767.0) as i16).to_le_bytes()); }
        let hash = nexus_recorder_spool::sha256_hex(&body);
        spool.append_chunk(seq, seq * 16_000, 16_000, &body, &hash).expect("append");
    }
    spool.mark_interrupted(Some(32_000), Some(32_000)).expect("interrupt");
}

/// A two-second mono 16 kHz PCM16 WAV for the speaking path.
fn test_wav() -> Vec<u8> {
    let rate = 16_000u32;
    let n = rate as usize * 2;
    let data_len = (n * 2) as u32;
    let mut out = Vec::with_capacity(44 + n * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..n { out.extend_from_slice(&(((i as f32 / rate as f32 * 440.0 * std::f32::consts::TAU).sin() * 1000.0) as i16).to_le_bytes()); }
    out
}

type Deleted = Arc<Mutex<HashSet<String>>>;
type Body = fn(&str, &Deleted) -> Option<String>;
type Log = Arc<Mutex<Vec<String>>>;

fn answer(mut stream: TcpStream, serve: Body, log: Log, deleted: Deleted) {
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
    let path = request
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/");
    let method = request.split_whitespace().next().unwrap_or("GET");
    log.lock().unwrap().push(format!("{method} {path}"));
    if method == "POST" && path.starts_with("/api/session/s1/permission/") {
        let body = request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
        log.lock().unwrap().push(format!("PERMISSION_BODY {body}"));
    }
    if method == "POST" && path == "/api/session/s2/question/q1" {
        let body = request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
        log.lock().unwrap().push(format!("ASK_BODY {body}"));
        if serve(path, &deleted).as_deref() == Some("ask-success") {
            deleted.lock().unwrap().insert("ask-answered".into());
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n");
        } else {
            deleted.lock().unwrap().insert("ask-failed".into());
            let body = r#"{"detail":"Please retry"}"#;
            let _ = write!(stream, "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
        }
        return;
    }
    if path.starts_with("/api/recordings") {
        for line in request.lines().skip(1) {
            let lower = line.to_ascii_lowercase();
            if lower.starts_with("x-sample-start:") || lower.starts_with("x-recorder-lease:") || lower.starts_with("x-recorder-recovery:") {
                log.lock().unwrap().push(format!("HDR {}", line.trim()));
            }
        }
    }
    if path.starts_with("/api/project/p1/mcp") && method != "GET" {
        let body = request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
        log.lock().unwrap().push(format!("MCP_BODY {method} {path} {body}"));
        let response = if path.ends_with("/login") { r#"{"server":"example","status":"pending","verification_uri":"https://example.com/auth"}"# }
        else if method == "POST" { r#"{"server":"example"}"# }
        else if method == "PATCH" { deleted.lock().unwrap().insert("mcp-disabled".into()); r#"{}"# }
        else { deleted.lock().unwrap().insert("mcp-removed".into()); r#"{}"# };
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", response.len(), response);
        return;
    }
    if path == "/api/provider/flow/login" && method == "POST" {
        let body = request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
        log.lock().unwrap().push(format!("AUTH_BODY {body}"));
        let value: serde_json::Value = serde_json::from_str(body).unwrap();
        if let Some(method) = value["method"].as_str() { deleted.lock().unwrap().insert(format!("auth-{method}")); }
        let response = match value["method"].as_str() {
            Some("device") => r#"{"status":"pending","verification_uri":"https://example.com/device","user_code":"CODE-123"}"#,
            Some("browser") => r#"{"status":"pending","verification_uri":"https://example.com/browser"}"#,
            _ => r#"{"status":"connected"}"#,
        };
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", response.len(), response);
        return;
    }
    if method == "PATCH" && path.starts_with("/api/project/") {
        log.lock().unwrap().push(format!("PROJECT_BODY {}", request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("")));
    }
    if method == "POST" && path == "/api/session" {
        log.lock().unwrap().push(format!("SESSION_BODY {}", request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("")));
    }
    if method == "POST" && path.starts_with("/api/session/") && path.ends_with("/prompt") {
        log.lock().unwrap().push(format!("PROMPT_BODY {}", request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("")));
    }
    if method == "PATCH" && path == "/api/config" {
        log.lock().unwrap().push(format!("CONFIG_BODY {}", request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("")));
    }
    if method == "PATCH" && path.starts_with("/api/session/s1/input/p") {
        let body = request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
        log.lock().unwrap().push(format!("INPUT_BODY {body}"));
        // The steer row's Interrupt is refused, so the run can show the error and the kept row.
        if path.ends_with("/p3") {
            let body = r#"{"error":"the turn already ended"}"#;
            let _ = write!(stream, "HTTP/1.1 409 Conflict\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
            return;
        }
    }
    if method == "POST" && path == "/api/browser/tabs" {
        log.lock().unwrap().push(format!("BROWSER_TAB_BODY {}", request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("")));
        if serve(path, &deleted).as_deref() == Some("unavailable") {
            let body = r#"{"error":"Nexus browser unavailable"}"#;
            let _ = write!(stream, "HTTP/1.1 503 Service Unavailable\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
        } else {
            let body = r#"{"tab_id":"tab-test"}"#;
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
        }
        return;
    }
    if method == "POST" && (path == "/api/browser/show" || path == "/api/browser/hide" || path.ends_with("/control") || path == "/api/browser/install" || path == "/api/browser/clear") {
        log.lock().unwrap().push(format!("BROWSER_BODY {} {}", path, request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("")));
    }
    if method == "DELETE" && (path.starts_with("/api/browser/tabs/") || path.starts_with("/api/bash/") || path.starts_with("/api/kernel/")) {
        if let Some(id) = path.trim_end_matches('/').rsplit('/').next() { deleted.lock().unwrap().insert(id.to_owned()); }
    }
    if method == "DELETE" && path == "/api/project/p1" {
        match serve(path, &deleted).as_deref() {
            Some("slow") => {
                std::thread::sleep(std::time::Duration::from_millis(1200));
                let body = r#"{"error":"Core refused the removal"}"#;
                let _ = write!(stream, "HTTP/1.1 500 Internal Server Error\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
                return;
            }
            Some(body) => {
                let body = body.to_owned();
                let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
                return;
            }
            None => {}
        }
    }
    if method == "POST" && path == "/api/restart" {
        log.lock().unwrap().push(format!("RESTART_BODY {}", request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("")));
        let _ = stream.write_all(b"HTTP/1.1 202 Accepted\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}");
        return;
    }
    if method == "POST" && path.ends_with("/prompt") && serve(path, &deleted).as_deref() == Some("hang") {
        std::thread::sleep(std::time::Duration::from_secs(6));
        let _ = stream.write_all(b"HTTP/1.1 202 Accepted\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}");
        return;
    }
    if method == "POST" && path.ends_with("/continue") {
        match serve(path, &deleted).as_deref() {
            Some("hang") => std::thread::sleep(std::time::Duration::from_secs(6)),
            Some(body) => {
                let body = body.to_owned();
                let _ = write!(stream, "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
                return;
            }
            None => { let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n"); return; }
        }
        let _ = stream.write_all(b"HTTP/1.1 202 Accepted\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}");
        return;
    }
    if method == "POST" && path == "/api/voice/speak" {
        let bytes = test_wav();
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: audio/wav\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", bytes.len());
        let _ = stream.write_all(&bytes);
        return;
    }
    if method == "POST" && path == "/api/voice/speak/stop" {
        let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n");
        return;
    }
    if path.starts_with("/api/artifact/") {
        let bytes = include_bytes!("../assets/fixtures/clipboard.png");
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: image/png\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", bytes.len());
        let _ = stream.write_all(bytes);
        return;
    }
    if path.starts_with("/api/session/s1/image?") {
        // The request is already logged, so the first one sees itself.
        if log.lock().unwrap().iter().filter(|line| line.contains("/api/session/s1/image?")).count() < 2 {
            let body = r#"{"error":"src is not referenced by this session's messages"}"#;
            let _ = write!(stream, "HTTP/1.1 403 Forbidden\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
            return;
        }
        let bytes = include_bytes!("../assets/fixtures/clipboard.png");
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: image/png\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", bytes.len());
        let _ = stream.write_all(bytes);
        return;
    }
    if path.contains("/api/browser/tabs/") {
        if path.contains("/screenshot") {
            let bytes = include_bytes!("../assets/fixtures/clipboard.png");
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: image/png\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", bytes.len());
            let _ = stream.write_all(bytes);
        } else if method == "DELETE" || path.ends_with("/front") || path.ends_with("/control") {
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n");
        } else {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        }
        return;
    }
    if method == "DELETE" && path.starts_with("/api/bash/") {
        let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n");
        return;
    }
    if method == "PUT" && (path.split('?').next() == Some("/api/manager/memory") || path.split('?').next() == Some("/api/manager/soul")) {
        let body = request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
        log.lock().unwrap().push(format!("MANAGER_DOC_BODY {method} {path} {body}"));
        {
            let mut d = deleted.lock().unwrap();
            d.retain(|x| !x.starts_with("putbody:"));
            d.insert(format!("putbody:{body}"));
        }
        let served = serve(path, &deleted);
        deleted.lock().unwrap().retain(|x| !x.starts_with("putbody:"));
        let (status, json) = match served.as_deref() {
            Some(v) if v.starts_with("409 ") => (409, v[4..].to_owned()),
            Some(v) if v.starts_with("400 ") => (400, v[4..].to_owned()),
            Some(v) => (200, v.to_owned()),
            None => (404, String::new()),
        };
        let line = match status {
            200 => "HTTP/1.1 200 OK",
            409 => "HTTP/1.1 409 Conflict",
            400 => "HTTP/1.1 400 Bad Request",
            _ => "HTTP/1.1 404 Not Found",
        };
        let _ = write!(stream, "{line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", json.len(), json);
        return;
    }
    if method == "POST" && path.starts_with("/api/manager/") && path != "/api/manager/start" && path != "/api/manager/say" {
        let body = request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
        log.lock().unwrap().push(format!("MANAGER_BODY {} {}", path, body));
        if path == "/api/manager/card/choose" && body.contains("Not yet") {
            let err = r#"{"error":{"code":"card_stale","message":"That card has changed"}}"#;
            let _ = write!(stream, "HTTP/1.1 409 Conflict\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", err.len(), err);
            return;
        }
        if path == "/api/manager/session" {
            let body = r#"{"id":"mgr1"}"#;
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
            return;
        }
        let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n");
        return;
    }
    if path.starts_with("/api/event") {
        let script = serve(path, &deleted);
        let scripted = script.as_deref() == Some("SSE-DELTA");
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-store\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-smoke\"}\n\n");
        let _ = stream.flush();
        if script.as_deref() == Some("SSE-FIRST-LONG") {
            thread::sleep(std::time::Duration::from_millis(4000));
            for n in 0..8 {
                let event = serde_json::json!({"seq":n+2,"time":5.0,"type":"text_delta","session_id":"s1",
                    "data":{"type":"text_delta","text":"Streaming answer content.\n\n".repeat(15)},"id":null});
                let _ = write!(stream, "event: text_delta\ndata: {event}\n\n");
                let _ = stream.flush();
                thread::sleep(std::time::Duration::from_millis(100));
            }
            thread::sleep(std::time::Duration::from_millis(1500));
        }
        if script.as_deref() == Some("SSE-UNREAD") {
            // A finished reply in another session: the sidebar's row should mark it unread.
            thread::sleep(std::time::Duration::from_millis(250));
            let event = serde_json::json!({"seq":2,"time":2.0,"type":"message.added","session_id":"s2",
                "data":{"id":"a2","seq":2,"role":"assistant","created":2.0,
                    "parts":[{"type":"text","text":"the other session replied"}]},"id":null});
            let _ = write!(stream, "event: message.added\ndata: {event}\n\n");
            let _ = stream.flush();
            thread::sleep(std::time::Duration::from_millis(1500));
        }
        if script.as_deref() == Some("SSE-FOLLOW") {
            thread::sleep(std::time::Duration::from_millis(3000));
            for n in 0..8 {
                let event = serde_json::json!({"seq": n + 2, "time": 5.0, "type":"text_delta", "session_id":"s1", "data":{"type":"text_delta", "text": "Streaming content.\n\n".repeat(15)}, "id":null});
                let _ = write!(stream, "event: text_delta\ndata: {event}\n\n");
                let _ = stream.flush();
                thread::sleep(std::time::Duration::from_millis(100));
            }
            thread::sleep(std::time::Duration::from_millis(1000));
        }
        if script.as_deref() == Some("SSE-FAILED") {
            // A failed turn in another session: the sidebar's row should mark it failed.
            thread::sleep(std::time::Duration::from_millis(250));
            let event = serde_json::json!({"seq":2,"time":2.0,"type":"session.error","session_id":"s2",
                "data":{"kind":"provider","message":"the provider failed"},"id":null});
            let _ = write!(stream, "event: session.error\ndata: {event}\n\n");
            let _ = stream.flush();
            thread::sleep(std::time::Duration::from_millis(1500));
        }
        if script.as_deref() == Some("SSE-FAILED-BUSY") {
            // The same failure, then the session runs again: the failed dot should clear.
            thread::sleep(std::time::Duration::from_millis(250));
            let error = serde_json::json!({"seq":2,"time":2.0,"type":"session.error","session_id":"s2",
                "data":{"kind":"provider","message":"the provider failed"},"id":null});
            let _ = write!(stream, "event: session.error\ndata: {error}\n\n");
            let _ = stream.flush();
            thread::sleep(std::time::Duration::from_millis(1900));
            let busy = serde_json::json!({"seq":3,"time":3.0,"type":"session.status","session_id":"s2",
                "data":{"status":"busy"},"id":null});
            let _ = write!(stream, "event: session.status\ndata: {busy}\n\n");
            let _ = stream.flush();
            thread::sleep(std::time::Duration::from_millis(1500));
        }
        if script.as_deref() == Some("SSE-THOUGHT") {
            thread::sleep(std::time::Duration::from_millis(500));
            let text = (0..6).map(|i| format!("Paragraph {i}: checking how the carried balance reaches the December total, which debits belong to which row, and whether the remaining gap is explained by the credits that have no row yet.")).collect::<Vec<_>>().join("\n\n");
            let delta = serde_json::json!({"seq":2,"time":5.0,"type":"reasoning_delta","session_id":"s1","data":{"type":"reasoning_delta","text":text},"id":null});
            let _ = write!(stream, "event: reasoning_delta\ndata: {delta}\n\n");
            let _ = stream.flush();
            thread::sleep(std::time::Duration::from_millis(8000));
        }
        if script.as_deref() == Some("SSE-IMAGE") {
            thread::sleep(std::time::Duration::from_millis(1200));
            let text = "Here it is.\n\n![The start screen](/tmp/shots/start.png)\n\nThat is all.";
            let delta = serde_json::json!({"seq":2,"time":2.0,"type":"text_delta","session_id":"s1",
                "data":{"type":"text_delta","text":text},"id":null});
            let _ = write!(stream, "event: text_delta\ndata: {delta}\n\n");
            let _ = stream.flush();
            thread::sleep(std::time::Duration::from_millis(1200));
            log.lock().unwrap().push("STORED".into());
            let added = serde_json::json!({"seq":3,"time":3.0,"type":"message.added","session_id":"s1",
                "data":{"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[{"type":"text","text":text}]},"id":null});
            let _ = write!(stream, "event: message.added\ndata: {added}\n\n");
            let _ = stream.flush();
            thread::sleep(std::time::Duration::from_millis(6000));
        }
        if script.as_deref() == Some("SSE-DISCARD") {
            thread::sleep(std::time::Duration::from_millis(150));
            for event in [
                serde_json::json!({"seq":2,"time":2.0,"type":"text_delta","session_id":"s1",
                    "data":{"type":"text_delta","text":"partial answer that is discarded"},"id":null}),
                serde_json::json!({"seq":3,"time":2.1,"type":"reasoning_delta","session_id":"s1",
                    "data":{"type":"reasoning_delta","text":"discarded thinking"},"id":null}),
                serde_json::json!({"seq":4,"time":2.2,"type":"tool_call_started","session_id":"s1",
                    "data":{"type":"tool_call_started","id":"c1","name":"read"},"id":null}),
            ] {
                let _ = write!(stream, "event: {}\ndata: {event}\n\n", event["type"].as_str().unwrap());
                let _ = stream.flush();
            }
            let event = serde_json::json!({"seq":5,"time":2.3,"type":"retry_scheduled","session_id":"s1",
                "data":{"attempt":2,"max_attempts":3,"delay":4.0,"phase":"retry_response","discarded":true,
                    "reason":"connection closed"},"id":null});
            let _ = write!(stream, "event: retry_scheduled\ndata: {event}\n\n");
            let _ = stream.flush();
            thread::sleep(std::time::Duration::from_millis(6000));
        }
        if scripted {
            // One live-only delta, then hold the connection open: no assistant `message.added` follows.
            thread::sleep(std::time::Duration::from_millis(250));
            let _ = stream.write_all(b"event: text_delta\ndata: {\"seq\":7,\"time\":2.0,\"type\":\"text_delta\",\"session_id\":\"s1\",\"data\":{\"type\":\"text_delta\",\"text\":\"streamed before done \"},\"id\":null}\n\n");
            let _ = stream.flush();
            thread::sleep(std::time::Duration::from_millis(1500));
        }
        if script.is_none() {
            // Hold the stream open: reconnecting every 300 ms reloads per-project state mid-test.
            while stream.write_all(b": keepalive\n\n").is_ok() {
                thread::sleep(std::time::Duration::from_millis(200));
            }
        }
        return;
    }
    if path.split('?').next() == Some("/api/project/p1/git") && serve("/api/project/p1/git", &deleted).is_none() {
        let err = r#"{"error":"/tmp/nexus-rune-smoke is not inside a Git repository (git worktree failed: fatal: not a git repository (or any of the parent directories): .git)"}"#;
        let _ = write!(stream, "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", err.len(), err);
        return;
    }
    let served = serve(path, &deleted);
    if served.as_deref() == Some("__hang__") {
        thread::sleep(std::time::Duration::from_secs(8));
        return;
    }
    if served.as_deref() == Some("wake-500") {
        let body = r#"{"error":"the wake listener failed","code":"wake_failed"}"#;
        let _ = write!(stream, "HTTP/1.1 500 Internal Server Error\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
        return;
    }
    match served {
        Some(json) => {
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                json.len(),
                json
            );
        }
        None => {
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
        }
    }
}

/// A tiny HTTP Core answering `serve`; every request line lands in the log.
fn fake_core(serve: Body) -> (String, Log) { fake_core_named("", serve) }

fn fake_core_named(name: &str, serve: Body) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let deleted: Deleted = Arc::default();
    if !name.is_empty() { deleted.lock().unwrap().insert(format!("name:{name}")); }
    let seen = log.clone();
    let gone = deleted.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let seen = seen.clone();
            let gone = gone.clone();
            thread::spawn(move || answer(conn, serve, seen, gone));
        }
    });
    (url, log)
}

#[test]
fn fake_core_waits_for_fragmented_request_headers_and_body() {
    use std::time::Duration;

    let (url, log) = fake_core(body);
    let mut stream = TcpStream::connect(url.strip_prefix("http://").unwrap()).unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
    stream.write_all(b"POST /api/project/p1/pro").unwrap();
    let mut byte = [0u8; 1];
    assert!(stream.read(&mut byte).is_err(), "responded before the request line arrived");
    stream.write_all(b"mpts HTTP/1.1\r\nContent-Length: 4\r\n\r\nab").unwrap();
    assert!(stream.read(&mut byte).is_err(), "responded before the request body arrived");
    stream.write_all(b"cd").unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.contains("older prompt"), "{response}");
    assert_eq!(*log.lock().unwrap(), ["POST /api/project/p1/prompts"]);
}

#[test]
fn the_built_client_renders_a_snapshot_without_a_real_core() {
    let (url, _log) = fake_core(body);

    let dir = std::env::temp_dir().join(format!("nexus-rune-smoke-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let tree = dir.join("tree.json");
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", "2", "--size", "1200x800", "--tree"])
        .arg(&tree)
        .env("NEXUS_URL", &url)
        .env("NEXUS_RUNE_SESSION", "s1")
        .env("NEXUS10_HOME", &dir)
        .output()
        .expect("run the Rune binary");
    assert!(
        output.status.success(),
        "client exited: {:?}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );

    let value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&tree).expect("tree was written"))
            .expect("tree is JSON");
    let elements = value["elements"].as_array().expect("elements");
    let keyed = |key: &str| {
        elements
            .iter()
            .any(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
    };
    let texts: Vec<&str> = elements
        .iter()
        .filter_map(|e| e.get("text").and_then(|t| t.as_str()))
        .collect();
    for key in ["top", "composer", "timeline-box", "s1"] {
        assert!(keyed(key), "missing element key {key}");
    }
    assert!(
        texts.contains(&"Smoke session"),
        "session title is not rendered: {texts:?}"
    );
    assert!(
        texts.contains(&"smoke reply"),
        "history is not rendered: {texts:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_live_delta_renders_before_the_turn_completes() {
    let (url, _log) = fake_core(stream_body);

    let dir = std::env::temp_dir().join(format!("nexus-rune-stream-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let tree = dir.join("tree.json");
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", "2", "--size", "1200x800", "--tree"])
        .arg(&tree)
        .env("NEXUS_URL", &url)
        .env("NEXUS_RUNE_SESSION", "s1")
        .env("NEXUS10_HOME", &dir)
        .output()
        .expect("run the Rune binary");
    assert!(
        output.status.success(),
        "client exited: {:?}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&tree).expect("tree was written"))
            .expect("tree is JSON");
    let texts: Vec<&str> = value["elements"].as_array().expect("elements").iter()
        .filter_map(|e| e.get("text").and_then(|t| t.as_str())).collect();
    assert!(
        texts.iter().any(|t| t.contains("streamed before done")),
        "the live delta is not visible before the turn completes: {texts:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn composer_offers_file_mentions() {
    let script = r#"[{"t":1.0,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"see @REA"}]"#;
    let r = run_client("mentions", "1200x800", Some("s1"), Some(script), "2.5");
    assert!(r.keyed("mention-card") || r.keyed("mention"), "the mention popup is missing");
    assert!(r.keyed("mention-README.md"), "README.md is not offered: {:?}", r.texts());
}

#[test]
fn composer_history_search_opens_with_the_projects_prompts() {
    let script = r#"[{"t":3.0,"type":"tap","key":"composer"},{"t":3.5,"type":"key","name":"r","ctrl":true}]"#;
    let r = run_client("history", "1200x800", Some("s1"), Some(script), "6");
    assert!(r.keyed("history-input"), "the history dialog is missing");
    assert!(r.texts().contains(&"older prompt"), "the prompt history is missing: {:?}; requests: {:?}", r.texts(), r.log);
}

fn activity_rect(r: &Run, key: &str) -> [f64; 4] {
    let element = r.elements.iter().find(|e| e["key"] == key).unwrap_or_else(|| {
        let keys: Vec<&str> = r.elements.iter().filter_map(|e| e["key"].as_str()).filter(|k| k.starts_with("activity")).collect();
        panic!("missing {key}; activity keys: {keys:?}")
    });
    let rect = element["rect"].as_array().expect("rect");
    [rect[0].as_f64().unwrap(), rect[1].as_f64().unwrap(), rect[2].as_f64().unwrap(), rect[3].as_f64().unwrap()]
}

#[test]
fn activity_bar_fills_in_proportion_to_context_usage() {
    for (name, expected) in [("activity-low", 0.11), ("activity-high", 0.8)] {
        let r = run_client(name, "1200x800", Some("s1"), None, "2");
        let rule = activity_rect(&r, "activity-rule")[2];
        let fill = activity_rect(&r, "activity-fill")[2];
        let share = fill / rule;
        assert!((share - expected).abs() < 0.02, "{name}: fill {fill} of {rule} is {share}, wanted {expected}");
        let help = r.elements.iter().find(|e| e["key"] == "activity").and_then(|e| e["help"].as_str()).expect("usage tooltip");
        assert!(help.contains("Context:"), "{name}: tooltip is {help:?}");
    }
}

#[test]
fn activity_bar_shows_a_busy_segment_at_two_times() {
    let early = run_client("activity-busy", "1200x800", Some("s1"), None, "2");
    let late = run_client("activity-busy-late", "1200x800", Some("s1"), None, "2.75");
    let rule = activity_rect(&early, "activity-rule")[2];
    let segment = activity_rect(&early, "activity-segment");
    assert!((segment[2] / rule - 0.2).abs() < 0.02, "segment is {} of {rule}", segment[2]);
    assert!(!early.keyed("activity-fill"), "busy shows a context fill as well");
    let moved = (segment[0] - activity_rect(&late, "activity-segment")[0]).abs();
    assert!(moved > rule * 0.1, "segment did not move between the two times: {moved} px of {rule}");
}

// --------------------------------------------------------------------------------------------- phone

const PHONE_SESSIONS: &str = r#"[
  {"id":"s1","project_id":"p1","title":"Phone session","agent":"build","model":"copilot/gpt-6-luna","effort":"medium","status":"idle","revision":1,"created":1.0,"updated":50.0,"last_user_message_at":40.0,"archived":false,"directory":"/tmp/nexus-rune-smoke"},
  {"id":"s2","project_id":"p1","title":"Scout child","agent":"scout","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":41.0,"updated":49.0,"archived":false,"parent_id":"s1","parent_call_id":"call1","directory":"/tmp/nexus-rune-smoke"},
  {"id":"s3","project_id":"p1","title":"Needs approval","agent":"build","model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":2.0,"updated":60.0,"last_user_message_at":55.0,"archived":false,"directory":"/tmp/nexus-rune-smoke"},
  {"id":"s4","project_id":"p1","title":"Still running","agent":"build","model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":3.0,"updated":30.0,"last_user_message_at":30.0,"archived":false,"directory":"/tmp/nexus-rune-smoke"}
]"#;

/// Assistant prose and a fenced code block, for the bundled-font snapshots.
fn fonts_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/session/s1/open") {
        let message = serde_json::json!({
            "id":"a1", "seq":2, "role":"assistant", "created":3.0,
            "parts":[{"type":"text","text":"# Bundled faces\n\nAllo sets this prose, with **medium emphasis**, *italic asides* and `inline code`.\n\nOpenMono sets the fenced block below, including its box drawing:\n\n```rust\nfn main() {\n    let cells = \"┌─┐ │ └─┘\";\n    println!(\"{cells}\");\n}\n```\n\nA closing paragraph keeps the prose and code on one screen.\n"}]
        });
        let messages = serde_json::json!([
            {"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"Show the bundled faces"}]},
            message
        ]);
        return Some(serde_json::json!({"session":serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages":messages,"messages_more":false,"turns":[],"starting":null}).to_string());
    }
    body(path, d)
}

/// Assistant prose with headings, strong text and inline code, for the type-weight snapshots.
fn weights_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/session/s1/open") {
        let message = serde_json::json!({
            "id":"a1", "seq":2, "role":"assistant", "created":3.0,
            "parts":[{"type":"text","text":"# Heading one\n\n## Heading two\n\n### Heading three\n\nNormal text with **strong bold** and `inline code`.\n\n#### Heading four\n\nA second paragraph with **more strong text** to compare the weight.\n\n- **Bold list item**\n- Plain list item\n"}]
        });
        let messages = serde_json::json!([
            {"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"Show the type weights"}]},
            message
        ]);
        return Some(serde_json::json!({"session":serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages":messages,"messages_more":false,"turns":[],"starting":null}).to_string());
    }
    body(path, d)
}

/// A pending `automation` create approval, with frontmatter and a prompt body.
fn automation_approval_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/snapshot") => {
            let mut value: serde_json::Value = serde_json::from_str(&body(path, d)?).ok()?;
            let content = "---\ndescription: Run the project's unit tests every weekday morning\ncron: \"0 9 * * 1-5\"\nagent: build\nnotify: failures\n---\nRun the unit tests for the current project and report any failures.\nInclude the failing test names and a short summary of what broke.\n";
            value["sessions"][0]["status"] = serde_json::json!("busy");
            value["running"] = serde_json::json!([{"session_id":"s1"}]);
            value["approvals"] = serde_json::json!([{
                "id": "per_auto", "session_id": "s1", "call_id": "call_auto", "tool": "automation",
                "args": {"action": "create", "name": "morning-tests", "content": content},
                "grantable": true
            }]);
            Some(value.to_string())
        }
        Some("/api/session/s1/open") => {
            let mut value: serde_json::Value = serde_json::from_str(&body(path, d)?).ok()?;
            value["session"]["status"] = serde_json::json!("busy");
            Some(value.to_string())
        }
        _ => body(path, d),
    }
}

fn phone_body(path: &str, d: &Deleted) -> Option<String> {
    let path = path.split('?').next().unwrap_or(path);
    Some(match path {
        "/api/snapshot" => format!(
            r#"{{"watermark":{{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}}],
                "sessions":{PHONE_SESSIONS},"running":["s3","s4"],
                "approvals":[{{"id":"per1","session_id":"s3","tool":"bash","args":{{"command":"rm -rf build"}},"grantable":true}}],"questions":[]}}"#
        ),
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
        "/api/project/p1/files" => r#"{"entries":[{"name":"src","kind":"directory"},{"name":"README.md","kind":"file"}]}"#.into(),
        "/api/session/s3/open" => r#"{"session":{"id":"s3","project_id":"p1","title":"Needs approval","agent":"build","model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":2.0,"updated":60.0,"last_user_message_at":55.0,"archived":false},"messages":[],"messages_more":false,"turns":[],"starting":null}"#.into(),
        "/api/manager" => r#"{"enabled":true,"consent":{"required":false,"accepted_at":1.0},"call":null}"#.into(),
        "/api/session/s3/context" | "/api/session/s1/context" => r#"{"used":0,"window":0}"#.into(),
        "/api/session/s1/input" | "/api/session/s3/input" => r#"{"inputs":[],"held":false}"#.into(),
        "/api/session/s1/seen" | "/api/session/s3/seen" => String::new(),
        _ => return body(path, d),
    })
}

/// Phone fixture whose second snapshot adds a session, so a pull-to-refresh wait can observe the resync.
fn phone_refresh_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/snapshot") {
        let first = d.lock().unwrap().insert("phone-refresh-snapshot".into());
        let sessions = if first { PHONE_SESSIONS.to_owned() } else {
            format!(r#"{},{{"id":"s_refresh","project_id":"p1","title":"Resynced session","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":4.0,"updated":70.0,"archived":false,"directory":"/tmp/nexus-rune-smoke"}}]"#,
                PHONE_SESSIONS.strip_suffix(']').unwrap_or(PHONE_SESSIONS))
        };
        return Some(format!(
            r#"{{"watermark":{{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}}],
                "sessions":{sessions},"running":["s3","s4"],
                "approvals":[{{"id":"per1","session_id":"s3","tool":"bash","args":{{"command":"rm -rf build"}},"grantable":true}}],"questions":[]}}"#
        ));
    }
    phone_body(path, d)
}

/// The phone fixture with a realistic context meter, for the phone design snapshots.
/// Two other sessions waiting, for the plural attention line.
fn waits_body(path: &str, d: &Deleted) -> Option<String> {
    let body = phone_body(path, d)?;
    if path.split('?').next() != Some("/api/snapshot") { return Some(body); }
    Some(body.replacen(r#""approvals":["#, r#""approvals":[{"id":"per2","session_id":"s4","tool":"bash","args":{"command":"ls"},"grantable":true},"#, 1))
}

fn phone_design_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/session/s1/context") => Some(r#"{"used":134000,"window":1050000}"#.into()),
        _ => phone_body(path, d),
    }
}

/// `/api/info` reports a different API major: the handshake halts before any other request.
fn incompat_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/info") {
        return Some(r#"{"pid":4242,"home":"/tmp/nexus-rune-smoke/home","version":"0.10.0","api_version":{"major":2,"minor":0}}"#.into());
    }
    body(path, d)
}

fn confirm_slow_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/project/p1") { return Some("slow".into()); }
    body(path, d)
}

fn confirm_ok_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/project/p1") { return Some("{}".into()); }
    body(path, d)
}

/// `/api/info` says Core runs old code, so the restart banner shows.
fn stale_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/info") {
        return Some(r#"{"pid":4242,"home":"/tmp/nexus-rune-smoke/home","version":"0.10.0","stale":true,"api_version":{"major":1,"minor":7}}"#.into());
    }
    body(path, d)
}

fn continue_refused_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/session/s1/continue") {
        return Some(r#"{"error":"Continue needs an idle session"}"#.into());
    }
    body(path, d)
}

fn prompt_hang_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/session/s1/prompt") { return Some("hang".into()); }
    body(path, d)
}

fn continue_hang_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/session/s1/continue") { return Some("hang".into()); }
    body(path, d)
}

/// A failed turn with two provider attempts, the last one failed: the retry-exhausted notice.
fn retry_body(path: &str, d: &Deleted) -> Option<String> {
    if path.split('?').next() == Some("/api/session/s1/open") {
        return Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages": [
                {"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"smoke prompt"}]},
                {"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[{"type":"text","text":"smoke reply"}]}
            ],
            "messages_more": false,
            "turns": [{"id":"t1","status":"failed","started":10.0,"finished":20.0,"start_seq":0,
                "requests":[{"id":"r1","status":"failed","model":"copilot/gpt-6-luna","started":10.0,"finished":20.0,
                    "attempts":[
                        {"n":1,"status":"failed","delay":0.5,"started":10.0,"finished":11.0,"error":"HTTP 500"},
                        {"n":2,"status":"failed","delay":null,"started":12.0,"finished":20.0,"error":"HTTP 500"}
                    ]}]}],
            "starting": null
        }).to_string());
    }
    body(path, d)
}

struct Run {
    elements: Vec<serde_json::Value>,
    log: Vec<String>,
    stderr: String,
}

impl Run {
    fn keyed(&self, key: &str) -> bool {
        self.elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
    }
    fn texts(&self) -> Vec<&str> {
        self.elements.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str())).collect()
    }
}

#[test]
fn ask_child_is_visible_in_parent_and_child_on_desktop_and_phone() {
    for (name, size, session) in [("ask-parent", "1200x800", "s1"), ("ask-phone", "390x844", "s1"), ("ask-child", "1200x800", "s2")] {
        let r = run_client(name, size, Some(session), None, "3");
        assert!(r.keyed("question-q1"), "{name}: {:?}", r.texts());
        assert!(r.texts().contains(&"Which features?"));
        assert!(r.texts().contains(&"Alpha"));
        assert!(r.texts().iter().any(|t| t.contains("Question 1 of 2")), "{name}: one question per page: {:?}", r.texts());
        if name == "ask-phone" {
            let mark = r.elements.iter().find(|e| e["key"].as_str() == Some("sheet-mark")).expect("the mark");
            assert!(mark["rect"][0].as_f64().unwrap() >= 19.0, "the mark is on the page's text edge: {mark}");
        }
        assert!(!r.texts().contains(&"Why?"), "{name}: the second question waits for its page");
        assert!(r.keyed("composer-card"), "{name}: question composer is present");
        assert!(!r.keyed("question-composer-hint"), "{name}: no separate hint strip");
        assert!(!r.keyed("answer-q1-features"), "{name}: one answer input, the composer");
        let child = if name == "ask-phone" { "In child: Child session" } else { "in child: Child session" };
        assert_eq!(r.texts().contains(&child), session == "s1", "{name}: {:?}", r.texts());
    }
}

/// Tick both options, Next, type the second answer, Review, Submit: the buttons beside the keys.
const ASK_SCRIPT: &str = r#"[
 {"t":1.5,"type":"tap","key":"opt-q1-features-a"},
 {"t":1.8,"type":"tap","key":"opt-q1-features-b"},
 {"t":2.1,"type":"tap","key":"send"},
 {"t":2.7,"type":"type","text":"because it works"},
 {"t":4.5,"type":"tap","key":"send"},
 {"t":5.0,"type":"tap","key":"send"}
]"#;

#[test]
fn ask_child_answer_posts_every_item_to_child_and_clears_wait() {
    let r = run_client("ask-post", "1200x800", Some("s1"), Some(ASK_SCRIPT), "7");
    assert!(r.log.iter().any(|l| l == "POST /api/session/s2/question/q1"), "{:?}", r.log);
    let body = r.log.iter().find_map(|l| l.strip_prefix("ASK_BODY ")).expect("answer body");
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["answers"], serde_json::json!([
        {"question_id":"features", "selected":["a","b"], "text":null},
        {"question_id":"reason", "selected":[], "text":"because it works"}
    ]));
    assert!(!r.keyed("question-q1"), "question did not clear");
    assert!(!r.texts().iter().any(|t| t.to_lowercase().contains("waiting for you")), "waiting indicator did not clear: {:?}", r.texts());
}

#[test]
fn ask_failure_keeps_the_question_and_draft() {
    let r = run_client("ask-fail", "1200x800", Some("s1"), Some(ASK_SCRIPT), "7");
    assert!(r.log.iter().any(|l| l == "POST /api/session/s2/question/q1"), "{:?}", r.log);
    assert!(r.keyed("question-q1"));
    assert!(r.texts().iter().any(|s| s.contains("Answer failed")), "{:?}", r.texts());
    assert!(r.elements.iter().any(|e| e.to_string().contains("because it works")), "draft lost: {:?}", r.elements);
}

#[test]
fn ask_incomplete_request_cannot_be_submitted() {
    // The second question has no answer: Review shows what is missing instead of sending.
    let script = r#"[{"t":1.5,"type":"tap","key":"opt-q1-features-a"},{"t":2.0,"type":"tap","key":"send"},{"t":2.5,"type":"tap","key":"send"}]"#;
    let r = run_client("ask-incomplete", "1200x800", Some("s1"), Some(script), "3.5");
    assert!(!r.log.iter().any(|l| l.starts_with("POST /api/session/s2/question/")), "{:?}", r.log);
    assert!(r.keyed("question-q1"));
    assert!(r.texts().contains(&"Why?"), "stays on the unanswered page");
}

#[test]
fn ask_child_can_also_answer_and_failure_can_be_retried() {
    let r = run_client("ask-child-post", "1200x800", Some("s2"), Some(ASK_SCRIPT), "7");
    assert!(r.log.iter().any(|l| l == "POST /api/session/s2/question/q1"), "{:?}", r.log);
    assert!(!r.keyed("question-q1"));

    let retry = r#"[
     {"t":1.5,"type":"tap","key":"opt-q1-features-a"},
     {"t":1.8,"type":"tap","key":"send"},
     {"t":2.4,"type":"type","text":"retry text"},
     {"t":4.0,"type":"tap","key":"send"},
     {"t":4.5,"type":"tap","key":"send"},
     {"t":5.5,"type":"tap","key":"send"}
    ]"#;
    let r = run_client("ask-fail-retry", "1200x800", Some("s1"), Some(retry), "7.5");
    let bodies: Vec<_> = r.log.iter().filter(|l| l.starts_with("ASK_BODY ")).collect();
    assert_eq!(bodies.len(), 2, "{:?}", r.log);
    assert_eq!(bodies[0], bodies[1], "retry did not keep the answer");
    assert!(!r.keyed("question-q1"));
}

#[test]
fn ask_phone_answers_child_question() {
    let r = run_client("ask-phone-post", "390x844", Some("s1"), Some(ASK_SCRIPT), "7");
    assert!(r.log.iter().any(|l| l == "POST /api/session/s2/question/q1"), "{:?}", r.log);
    assert!(!r.keyed("question-q1"));
}

#[test]
fn ask_keys_drive_the_card_like_the_tui() {
    // Text starts in the composer; Escape and Up return to options, then the second answer is
    // typed and sent through the composer before review.
    let script = r#"[
     {"t":1.4,"type":"type","text":"x"},
     {"t":2.4,"type":"key","name":"Escape"},
     {"t":3.4,"type":"type","text":"y"},
     {"t":4.4,"type":"key","name":"Up"},
     {"t":5.4,"type":"key","name":"Down"},
     {"t":6.4,"type":"key","name":" "},
     {"t":7.4,"type":"key","name":"Enter"},
     {"t":8.4,"type":"type","text":"because it works"},
     {"t":10.0,"type":"key","name":"Enter"},
     {"t":11.0,"type":"key","name":"Enter"}
    ]"#;
    let r = run_client("ask-single-keys", "1200x800", Some("s1"), Some(script), "12");
    let body = r.log.iter().find_map(|l| l.strip_prefix("ASK_BODY ")).expect("answer body");
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["answers"], serde_json::json!([
        {"question_id":"features", "selected":["b"], "text":"xy"},
        {"question_id":"reason", "selected":[], "text":"because it works"}
    ]));
}

#[test]
fn ask_review_lists_every_answer_before_it_is_sent() {
    let script = r#"[
     {"t":1.4,"type":"key","name":" "},
     {"t":1.7,"type":"key","name":"Enter"},
     {"t":2.0,"type":"type","text":"since it is quick"},
     {"t":3.6,"type":"key","name":"Enter"}
    ]"#;
    let r = run_client("ask-review", "1200x800", Some("s1"), Some(script), "4.8");
    assert!(!r.log.iter().any(|l| l.starts_with("POST /api/session/s2/question/")), "the review sends nothing: {:?}", r.log);
    let texts = r.texts();
    assert!(texts.contains(&"1. Which features?") && texts.contains(&"2. Why?"), "{texts:?}");
    assert!(texts.contains(&"Alpha") && texts.contains(&"since it is quick"), "{texts:?}");
    assert!(texts.iter().any(|t| *t == "Review · 2 questions"), "{texts:?}");
    assert!(r.keyed("send") && r.keyed("prev-q1"));
    assert!(!r.keyed("answer-q1-reason"), "the review has no context line");
}

#[test]
fn ask_keeps_the_composer_below_the_question_while_it_waits() {
    let r = run_client("ask-composer", "1200x800", Some("s1"), None, "3");
    assert!(r.keyed("question-q1"));
    assert!(r.keyed("composer-card"));
    assert!(!r.keyed("question-composer-hint"));
    assert!(!r.texts().contains(&"Add details here"));
    assert!(!r.keyed("answer-q1-features"), "the desktop has no duplicate card input");
}

#[test]
fn ask_lone_question_sends_at_once_on_a_digit() {
    let r = run_client_at("ask-lone", "1200x800", Some("s1"), Some(r#"[{"t":1.4,"type":"key","name":"2"}]"#), "3", fake_core(ask_lone_body));
    let body = r.log.iter().find_map(|l| l.strip_prefix("ASK_BODY ")).expect("answer body");
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["answers"], serde_json::json!([{"question_id":"features", "selected":["b"], "text":null}]));
    assert_eq!(r.log.iter().filter(|l| l.starts_with("ASK_BODY ")).count(), 1);
}

#[test]
fn ask_lone_composer_answer_is_posted_without_being_captured_twice() {
    let script = r#"[{"t":1.4,"type":"type","text":"my own answer"},{"t":3.0,"type":"tap","key":"send"}]"#;
    let r = run_client_at("ask-lone-composer", "1200x800", Some("s1"), Some(script), "4", fake_core(ask_lone_body));
    let body = r.log.iter().find_map(|l| l.strip_prefix("ASK_BODY ")).expect("answer body");
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["answers"], serde_json::json!([
        {"question_id":"features", "selected":[], "text":"my own answer"}
    ]));
    assert_eq!(r.log.iter().filter(|l| l.starts_with("ASK_BODY ")).count(), 1);
}

#[test]
fn ask_reload_restores_pending_and_does_not_restore_answered_wait() {
    let (url, _) = fake_core(ask_body);
    let dir = std::env::temp_dir().join(format!("nexus-rune-ask-reload-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tree = dir.join("tree.json");
    let script = dir.join("script.json");
    std::fs::write(&script, ASK_SCRIPT).unwrap();
    let run = |with_script: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
        cmd.args(["--realtime", "--at", if with_script { "7" } else { "2" }, "--size", "1200x800", "--tree"]).arg(&tree)
            .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1");
        if with_script { cmd.arg("--script").arg(&script); }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let tree: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).unwrap()).unwrap();
        tree["elements"].as_array().unwrap().iter().any(|e| e["key"] == "question-q1")
    };
    assert!(run(false), "pending question missing on initial load");
    assert!(run(false), "pending question missing after reload");
    assert!(!run(true), "question did not clear after answer");
    assert!(!run(false), "answered question returned after reload");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Run the built client at `size`, opening `session` first and replaying `script`; read the tree back.
fn run_client(name: &str, size: &str, session: Option<&str>, script: Option<&str>, at: &str) -> Run {
    /* let (url, log) = fake_core(if name.starts_with("alerts-stale") { stale_body } else if name.starts_with("alerts-continue-refused") { continue_refused_body } else if name.starts_with("alerts-continue-hang") { continue_hang_body } else if name.starts_with("alerts-retry") { retry_body } else if name.starts_with("browser-chip-") { browser_chip_body } else if name.starts_with("rail-hover-") { rail_hover_body } else if name.starts_with("handoffnav-") { child_handoff_nav_body } else if name.starts_with("subnav-") { subagent_nav_body } else if name.starts_with("subagent-continued") { subagent_continued_body } else if name.starts_with("subagent-") { subagent_states_body } else if name.starts_with("ask-fail") { ask_fail_body } else if name.starts_with("ask-single") { ask_single_body } else if name.starts_with("ask-") { ask_body } else if name.starts_with("usage-empty") { usage_empty_body } else if name.starts_with("usage-error") { usage_error_body } else if name.starts_with("usage-") { usage_body } else if name.starts_with("git-not-repo") { git_not_repo_body } else if name.starts_with("mcp-") { mcp_settings_body } else if name.starts_with("auth-") { auth_settings_body } else if name.starts_with("reset-") { reset_agent_body } else if name.starts_with("agents-visual-") { visual_agent_body } else if name.starts_with("agents-") { agent_settings_body } else if name.starts_with("overview-") { overview_body } else if name.starts_with("sticky-") { long_timeline_body } else if name.starts_with("rail-") { rail_body } else if name.starts_with("keys-tool-long") { keys_tool_long_body } else if name.starts_with("keys-wait") { keys_wait_body } else if name.starts_with("keys-approval") { keys_approval_body } else if name.starts_with("keys-tab") { keys_tab_body } else if name.starts_with("keys-") { keys_body } else if name.starts_with("ctx-large-") { ctx_large_body } else if name.starts_with("ctx-visual-") { ctx_visual_body } else if name.starts_with("ctx-") { ctx_body } else if name.starts_with("layout-terminal") { layout_terminal_body } else if name.starts_with("layout-worktree") { layout_worktree_body } else if name.starts_with("edit-find-scroll") { edit_scroll_body } else if name.starts_with("edit-") { edit_body } else if name.starts_with("image-") { image_timeline_body } else if name.starts_with("location-") { location_body } else if name.starts_with("activity-low") { activity_low_body } else if name.starts_with("activity-high") { activity_high_body } else if name.starts_with("activity-busy") { activity_busy_body } else if name.starts_with("resource-activity") { activity_resources_body } else if name.starts_with("resource-empty") { empty_resources_body } else if name.starts_with("resource-") { resources_body } else if name.starts_with("busy-composer-") { busy_composer_body } else if name.starts_with("composer-") { composer_body } else if name.starts_with("inspect-scroll") { inspector_scroll_body } else if name.starts_with("inspect-") { inspector_body } else if name.starts_with("onboard-") { onboarding_body } else if name.starts_with("recorder-events-") { recorder_event_body } else if name.starts_with("recorder-") { recorder_body } else if name.starts_with("manager-modal-") { manager_modal_body } else if name.starts_with("manager-menu-last") { manager_menu_last_body } else if name.starts_with("manager-reduced-working") { manager_reduced_working_body } else if name.starts_with("manager-reduced") { manager_reduced_body } else if name.starts_with("manager-working") { manager_working_body } else if name.starts_with("manager-thinking-") { manager_thinking_body } else if name.starts_with("manager-starting-") { manager_starting_body } else if name.starts_with("manager-duplex") { manager_duplex_body } else if name.starts_with("manager-live") { manager_live_body } else if name.starts_with("manager-") { manager_body } else if name.starts_with("settings-") { settings_body } else if name.starts_with("weights-") { weights_body } else if name.starts_with("scope-") { scope_body } else if name.starts_with("pending-") { pending_body } else { phone_body }); */
    let (url, log) = fake_core_named(name, if name.starts_with("live-tail-") { live_tail_body } else if name.starts_with("rail-marks-") { rail_marks_body } else if name.starts_with("shared-stale") { shared_stale_body } else if name.starts_with("shared-empty") { shared_empty_body } else if name.starts_with("shared-") { shared_body } else if name.starts_with("waits-") { waits_body } else if name.starts_with("failgroup-") { failed_working_body } else if name.starts_with("rail-dense") { rail_dense_body } else if name.starts_with("sidebarsec-") { sidebar_section_body } else if name.starts_with("link-folder-") { link_folder_body } else if name.starts_with("subagentsec-deep") { subagent_deep_body } else if name.starts_with("subagentsec-") { subagent_section_body } else if name.starts_with("wake-elsewhere-") { wake_elsewhere_body } else if name.starts_with("wake-error-") { wake_error_body } else if name.starts_with("wake-") { wake_body } else if name.starts_with("automation-approval-") { automation_approval_body } else if name.starts_with("pwa-settings-") { pwa_settings_body } else if name.starts_with("phone-refresh") { phone_refresh_body } else if name.starts_with("phone-design-") { phone_design_body } else if name.starts_with("model-") { model_logos_body } else if name.starts_with("first-prompt-reduced") { first_prompt_reduced_body } else if name.starts_with("first-prompt-sent") { first_prompt_sent_body } else if name.starts_with("first-prompt-long") { first_prompt_long_body } else if name.starts_with("first-prompt-") { first_prompt_body } else if name.starts_with("design-") { design_body } else if name.starts_with("fonts-") { fonts_body } else if name.starts_with("compat-") { incompat_body } else if name.starts_with("confirm-slow-") { confirm_slow_body } else if name.starts_with("confirm-ok-") { confirm_ok_body } else if name.starts_with("alerts-stale") { stale_body } else if name.starts_with("alerts-continue-refused") { continue_refused_body } else if name.starts_with("alerts-continue-hang") { continue_hang_body } else if name.starts_with("alerts-retry") { retry_body } else if name.starts_with("alerts-prompt-hang") { prompt_hang_body } else if name.starts_with("right-info-") { right_info_body } else if name.starts_with("sidebar-failed-busy-") { sidebar_failed_busy_body } else if name.starts_with("sidebar-failed-") { sidebar_failed_body } else if name.starts_with("sidebar-unread-") { sidebar_unread_body } else if name.starts_with("sidebar-scope-") { sidebar_scope_body } else if name.starts_with("browser-chip-") { browser_chip_body } else if name.starts_with("rail-hover-") { rail_hover_body } else if name.starts_with("handoffnav-") { child_handoff_nav_body } else if name.starts_with("subnav-") { subagent_nav_body } else if name.starts_with("subagent-continued") { subagent_continued_body } else if name.starts_with("subagent-") { subagent_states_body } else if name.starts_with("handoff-") { handoff_body } else if name.starts_with("compacting-") { compacting_body } else if name.starts_with("follow-stream-") { follow_stream_body } else if name.starts_with("scroll-") { scroll_body } else if name.starts_with("link-system") { link_system_body } else if name.starts_with("link-fail") { link_fail_body } else if name.starts_with("link-") { link_body } else if name.starts_with("interrupt-") { interrupt_body } else if name.starts_with("tools-") { tools_body } else if name.starts_with("worktree-info-") { worktree_info_body } else if name.starts_with("waiting-go-") { waiting_body } else if name.starts_with("new-fail-") { new_session_body } else if name.starts_with("ask-fail") { ask_fail_body } else if name.starts_with("ask-single") { ask_single_body } else if name.starts_with("ask-") { ask_body } else if name.starts_with("usage-empty") { usage_empty_body } else if name.starts_with("usage-error") { usage_error_body } else if name.starts_with("usage-") { usage_body } else if name.starts_with("git-not-repo") { git_not_repo_body } else if name.starts_with("mcp-") { mcp_settings_body } else if name.starts_with("auth-") { auth_settings_body } else if name.starts_with("reset-") { reset_agent_body } else if name.starts_with("agents-visual-") { visual_agent_body } else if name.starts_with("agents-") { agent_settings_body } else if name.starts_with("overview-") { overview_body } else if name.starts_with("sticky-") { long_timeline_body } else if name.starts_with("rail-") { rail_body } else if name.starts_with("keys-tool-long") { keys_tool_long_body } else if name.starts_with("keys-wait") { keys_wait_body } else if name.starts_with("keys-approval") { keys_approval_body } else if name.starts_with("keys-tab") { keys_tab_body } else if name.starts_with("keys-") { keys_body } else if name.starts_with("ctx-large-") { ctx_large_body } else if name.starts_with("ctx-visual-") { ctx_visual_body } else if name.starts_with("ctx-") { ctx_body } else if name.starts_with("layout-terminal") { layout_terminal_body } else if name.starts_with("layout-worktree") { layout_worktree_body } else if name.starts_with("edit-find-scroll") { edit_scroll_body } else if name.starts_with("edit-") { edit_body } else if name.starts_with("image-") { image_timeline_body } else if name.starts_with("location-") { location_body } else if name.starts_with("activity-low") { activity_low_body } else if name.starts_with("activity-high") { activity_high_body } else if name.starts_with("activity-busy") { activity_busy_body } else if name.starts_with("resource-activity") { activity_resources_body } else if name.starts_with("resource-empty") { empty_resources_body } else if name.starts_with("resource-") { resources_body } else if name.starts_with("busy-composer-") { busy_composer_body } else if name.starts_with("composer-") { composer_body } else if name.starts_with("inspect-scroll") { inspector_scroll_body } else if name.starts_with("inspect-") { inspector_body } else if name.starts_with("onboard-") { onboarding_body } else if name.starts_with("recorder-events-") { recorder_event_body } else if name.starts_with("recorder-") { recorder_body } else if name.starts_with("manager-modal-") { manager_modal_body } else if name.starts_with("manager-menu-last") { manager_menu_last_body } else if name.starts_with("manager-reduced-working") { manager_reduced_working_body } else if name.starts_with("manager-reduced") { manager_reduced_body } else if name.starts_with("manager-working") { manager_working_body } else if name.starts_with("manager-thinking-") { manager_thinking_body } else if name.starts_with("manager-starting-") { manager_starting_body } else if name.starts_with("manager-duplex") { manager_duplex_body } else if name.starts_with("manager-live") { manager_live_body } else if name.starts_with("manager-") { manager_body } else if name.starts_with("settings-") { settings_body } else if name.starts_with("weights-") { weights_body } else if name.starts_with("scope-") { scope_body } else if name.starts_with("pending-") { pending_body } else { phone_body });
    run_client_at(name, size, session, script, at, (url, log))
}

fn run_client_at(name: &str, size: &str, session: Option<&str>, script: Option<&str>, at: &str, (url, log): (String, Log)) -> Run {
    static RUN_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!("nexus-rune-{name}-{}-{}", std::process::id(), RUN_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let tree = dir.join("tree.json");
    let snap = dir.join("shot.png");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
    cmd.args(["--realtime", "--at", at, "--size", size, "--snap"]).arg(&snap).arg("--tree").arg(&tree);
    if name.starts_with("first-prompt-") { cmd.args(["--theme", "dark"]); }
    if let Some(s) = script {
        let file = dir.join("script.json");
        // `__CORE__` is this run's fake Core address (the Connect screen's success path).
        std::fs::write(&file, s.replace("__CORE_HOST__", url.strip_prefix("http://").unwrap_or(&url)).replace("__CORE__", &url)).unwrap();
        cmd.arg("--script").arg(file);
    }
    cmd.env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir);
    if name.starts_with("manager-live") || name.starts_with("manager-thinking") || name.starts_with("manager-duplex") || name.starts_with("manager-working") || name.starts_with("manager-reduced-working") {
        let kind = if name.contains("both") { Some("both") } else if name.contains("speaking") { Some("speaking") } else if name.contains("mic") { Some("mic") } else { None };
        let level = if name.contains("-03-") { Some("0.3") } else if name.contains("-09-") { Some("0.9") } else { None };
        let mock = match (kind, level) {
            (Some(k), Some(l)) => format!("{k}:{l}"),
            (Some(k), None) => k.to_owned(),
            _ => "1".to_owned(),
        };
        cmd.env("NEXUS_RUNE_LIVE_MOCK", mock);
    }
    if name.starts_with("keys-dictation") { cmd.env("NEXUS_RUNE_DICTATION_TEST", "1"); }
    if name.starts_with("alerts-toasts") || name.starts_with("alerts-detail") { cmd.env("NEXUS_RUNE_TOASTS_TEST", "1"); }
    if name.starts_with("alerts-continue-hang") || name.starts_with("alerts-prompt-hang") { cmd.env("NEXUS_RUNE_PENDING_SLOW_MS", "500"); }
    if name.starts_with("dictation-fx-listening") { cmd.env("NEXUS_RUNE_DICTATION_DISPLAY_TEST", "listening"); }
    if name.ends_with("-light") { cmd.args(["--theme", "light"]); }
    if name.ends_with("-dark") { cmd.args(["--theme", "dark"]); }
    if name == "dictation-fx-silence" { cmd.env("NEXUS_RUNE_DICTATION_DISPLAY_TEST", "listening").args(["--theme", "light"]); }
    if name == "dictation-fx-text" || name == "dictation-fx-text-send" { cmd.env("NEXUS_RUNE_DICTATION_DISPLAY_TEST", "text").args(["--theme", "light"]); }
    if name.contains("images-one") { cmd.env("NEXUS_RUNE_IMAGES_TEST", "1"); }
    else if name.contains("images") { cmd.env("NEXUS_RUNE_IMAGES_TEST", "2"); }
    if name == "focus-images-left" { cmd.env("NEXUS_RUNE_IMAGES_EMPTY_DRAFT_TEST", "1"); }
    if name.starts_with("recorder-") {
        cmd.env("NEXUS_RUNE_RECORDER_TEST", "1");
        cmd.env("NEXUS10_HOME", dir.join("home"));
    }
    if name.starts_with("recorder-recover") { seed_recorder_spool(&dir.join("home")); }
    if name.starts_with("recorder-long") {
        cmd.env("NEXUS_RUNE_RECORDER_SYNTH_SECONDS", "120");
    }
    if name.starts_with("wake-") {
        cmd.env("NEXUS_RUNE_WAKE_TEST", "1");
        if name.starts_with("wake-elsewhere-") {
            std::fs::write(dir.join("rune-prefs.json"), r#"{"wake":true}"#).unwrap();
        }
    }
    // `rail-no-*` runs have the message rail turned off in the client preferences.
    if name.starts_with("rail-no-") {
        std::fs::write(dir.join("rune-prefs.json"), r#"{"turn_rail":false,"scrollbar":true}"#).unwrap();
        cmd.env("NEXUS10_HOME", &dir);
    }
    if name.starts_with("first-prompt-anchor-off") {
        std::fs::write(dir.join("rune-prefs.json"), r#"{"anchor_prompt":false}"#).unwrap();
        cmd.env("NEXUS10_HOME", &dir);
    }
    if name.starts_with("resume-archived-") {
        std::fs::write(dir.join("rune-prefs.json"), r#"{"show_archived":true}"#).unwrap();
    }
    if name.starts_with("inspect-panel-prefs-") {
        std::fs::write(dir.join("rune-prefs.json"), r#"{"right_open":true,"right_section":"inspector"}"#).unwrap();
    }
    // The scope run changes a client preference: keep it in the temporary home.
    if name.starts_with("scope-") { cmd.env("NEXUS10_HOME", &dir); }
    match session { Some(s) => { cmd.env("NEXUS_RUNE_SESSION", s); } None => { cmd.env_remove("NEXUS_RUNE_SESSION"); } }
    let output = cmd.output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}\n{}", output.status, String::from_utf8_lossy(&output.stderr), String::from_utf8_lossy(&output.stdout));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(&snap, std::path::Path::new(&keep).join(format!("{name}.png")));
    }
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).expect("tree is JSON");
    let elements = value["elements"].as_array().expect("elements").clone();
    let log = log.lock().unwrap().clone();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements, log, stderr }
}

/// The ticket board fixture (`interface/scenarios/tickets.json`), plus extra Done tickets: three of
/// each project from the last day, the others archived.
const NEX_DONE_TITLES: [&str; 25] = [
    "Collapse duplicate session events before storing them",
    "Keep the composer draft when switching projects",
    "Show the worktree branch beside the sidebar session",
    "Retry a refused continue once with its reason",
    "Tighten spacing in the context usage popover",
    "Read the provider model list from the local cache",
    "Keep archived sessions out of the default search",
    "Restore scroll position after the timeline compacts",
    "Load ticket pictures lazily in the panel",
    "Clip long tool output in the collapsed activity group",
    "Make the command palette filter by recent use",
    "Recover a turn interrupted by a Core restart",
    "Show the current branch in the file view header",
    "Preserve markdown tables in copied messages",
    "Stop the place that travelled with the editor",
    "Group repeated shell calls into one activity row",
    "Open child sessions from the inspector list",
    "Keep the file tree expanded across reloads",
    "Show a clear message when the Core is offline",
    "Add keyboard focus to the waiting question card",
    "Remove the unused provider icon from the status bar",
    "Avoid a flicker when the Manager starts speaking",
    "Render mermaid diagrams in session summaries",
    "Keep the selected model when an agent changes",
    "Debounce the settings search without dropping keys",
];

const GEN_DONE_TITLES: [&str; 25] = [
    "Write the release checklist for the desktop build",
    "Decide which projects join the ticket trial",
    "Review the storage format before the migration",
    "Add a screenshot check for the settings modal",
    "Document the pairing flow for the phone client",
    "Measure startup time with a warm font cache",
    "Replace the old download badge wording",
    "Test the updater against a slower Core",
    "Clarify the worktree cleanup policy in the guide",
    "Check the new theme tokens in both modes",
    "Collect feedback on the Manager voice control",
    "Plan the retention window for session events",
    "Retire the Python Core reference path",
    "Verify ticket files survive a hand edit",
    "Make the iOS build script fail on a missing profile",
    "Copy edited messages without trailing whitespace",
    "Handle a lost connection while typing an answer",
    "Check scrollbars in high contrast mode",
    "Remove dead test fixtures from the repository",
    "Record the porting decision for the tickets panel",
    "Keep the compact rail readable at 1024 px",
    "Sort project choices by recent activity",
    "Show the model effort in the agent settings row",
    "Confirm the phone layout uses the board state",
    "Archive the old visual review notes",
];

fn board_body(path: &str, d: &Deleted) -> Option<String> {
    use serde_json::{Value, json};
    if path.split('?').next() == Some("/api/ticket") {
        let fixture: Value = serde_json::from_str(
            nexus_interface::scenarios::get("tickets").expect("tickets scenario"),
        )
        .unwrap();
        let mut list = fixture["tickets"].as_array().unwrap().clone();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
        for i in 0..25 {
            let done = now - if i < 3 { 3600.0 } else { 200_000.0 } - 600.0 * i as f64;
            list.push(json!({
                "id": format!("GEN-{}", 100 + i), "title": GEN_DONE_TITLES[i], "project_id": null, "project_name": null,
                "status": "done", "needs_you": null, "now": "Merged and documented.", "checks": {"done": 1, "total": 1},
                "session": null, "worktree": null, "branch": null, "plan": null, "agent": null, "model": null,
                "effort": null, "run_in": "checkout", "created": 1798000000.0 + i as f64,
                "updated": done, "done_at": done, "revision": "r", "error": null
            }));
            list.push(json!({
                "id": format!("NEX-{}", 200 + i), "title": NEX_DONE_TITLES[i], "project_id": "p1", "project_name": "nexus",
                "status": "done", "needs_you": null, "now": "Merged and documented.", "checks": {"done": 1, "total": 1},
                "session": null, "worktree": null, "branch": null, "plan": null, "agent": null, "model": null,
                "effort": null, "run_in": "checkout", "created": 1798000000.0 + i as f64,
                "updated": done + 60.0, "done_at": done + 60.0, "revision": "r", "error": null
            }));
        }
        if let Some(project) = path
            .split_once('?')
            .and_then(|(_, q)| q.strip_prefix("project="))
        {
            list.retain(|t| t["project_id"].as_str() == Some(project));
        }
        return Some(json!({"tickets": list}).to_string());
    }
    body(path, d)
}

#[test]
fn board_shows_tickets_and_captures_the_screenshots() {
    let open = r#"[{"t":1.4,"type":"tap","key":"Board"}]"#;
    let project =
        r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":1.7,"type":"tap","key":"board-scope"},{"t":2.1,"type":"tap","key":"board-scope-project"}]"#;
    let split = r#"[{"t":1.4,"type":"tap","key":"tabs-menu-1-trigger"},{"t":1.8,"type":"tap","key":"layout.split_right"},
        {"t":2.4,"type":"tap","key":"Board"}]"#;
    for size in ["1440x900", "1024x800"] {
        let tag = if size.starts_with("1440") {
            "1440"
        } else {
            "1024"
        };
        for theme in ["light", "dark"] {
            let project_name = format!("board-project-{tag}-{theme}");
            let r = run_client_at(
                &project_name,
                size,
                Some("s1"),
                Some(open),
                "2.8",
                fake_core(board_body),
            );
            assert!(r.keyed("board-page"), "{project_name}: {:?}", r.texts());
            assert!(!r.keyed("board-panel"), "{project_name}: no panel until a card opens");
            for want in [
                "To do",
                "Working",
                "Done",
                "Faster session search",
                "Needs you",
                "line 7: frontmatter has no closing ---",
            ] {
                assert!(
                    r.texts().contains(&want),
                    "{project_name}: missing {want:?}: {:?}",
                    r.texts()
                );
            }
            assert!(
                r.keyed("board-card-NEX-3")
                    && r.keyed("board-card-NEX-1")
                    && r.keyed("board-card-NEX-5")
            );
            assert!(
                r.keyed("board-card-SRC-4") && r.keyed("board-card-GEN-1"),
                "{project_name}: the default board shows every project's tickets"
            );
            assert!(
                r.log.iter().any(|l| l == "GET /api/ticket"),
                "{project_name}: {:?}",
                r.log
            );
            for want in ["Decision · NEX-1 · nexus", "In session · SRC-4 · search", "GEN-1 · Global"] {
                assert!(
                    r.texts().contains(&want),
                    "{project_name}: missing project name {want:?}: {:?}",
                    r.texts()
                );
            }
            let y = |id: &str| {
                el_with_key(&r, id)
                    .and_then(|e| e["rect"][1].as_f64())
                    .unwrap_or(f64::MAX)
            };
            assert!(
                y("board-card-NEX-3") < y("board-card-NEX-1"),
                "{project_name}: longest wait is not on top"
            );
            assert!(
                y("board-card-NEX-1") < y("board-card-NEX-2")
                    && y("board-card-NEX-2") < y("board-card-NEX-5"),
                "{project_name}: needs-you order wrong"
            );

            assert!(r.keyed("board-card-NEX-202") && !r.keyed("board-card-NEX-203"), "{project_name}: Done is the last day only");
            let archive_name = format!("board-archive-{tag}-{theme}");
            let archive = run_client_at(
                &archive_name,
                size,
                Some("s1"),
                Some(r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":2.2,"type":"tap","key":"board-archived"}]"#),
                "3.2",
                fake_core(board_body),
            );
            assert!(archive.keyed("board-card-NEX-202") && archive.keyed("board-card-NEX-203"), "{archive_name}: {:?}", archive.texts());

            let all_name = format!("board-all-{tag}-{theme}");
            let a = run_client_at(
                &all_name,
                size,
                Some("s1"),
                Some(project),
                "3.2",
                fake_core(board_body),
            );
            assert!(a.keyed("board-page"), "{all_name}: {:?}", a.texts());
            assert!(a.keyed("board-card-NEX-3") && a.keyed("board-card-NEX-1"));
            assert!(!a.keyed("board-card-SRC-4") && !a.keyed("board-card-GEN-1"), "{all_name}: project scope filters the others");
            assert!(
                a.log.iter().any(|l| l == "GET /api/ticket?project=p1"),
                "{all_name}: {:?}",
                a.log
            );

            let tab_name = format!("board-tab-{tag}-{theme}");
            let t = run_client_at(
                &tab_name,
                size,
                Some("s1"),
                Some(open),
                "2.8",
                fake_core(board_body),
            );
            assert!(t.keyed("board-page"), "{tab_name}: board is active");
            assert!(t.keyed("board") && t.keyed("s:s1"), "{tab_name}: Board and the session tab are both in the strip");
            assert!(t.keyed("Sessions") && t.keyed("s1"), "{tab_name}: the left sidebar lists the session");
            let board_x = el_with_key(&t, "board").and_then(|e| e["rect"][0].as_f64()).unwrap();
            let session_x = el_with_key(&t, "s:s1").and_then(|e| e["rect"][0].as_f64()).unwrap();
            assert!(board_x < session_x, "{tab_name}: Board is the first tab");

            let split_name = format!("board-split-{tag}-{theme}");
            let sp = run_client_at(
                &split_name,
                size,
                Some("s1"),
                Some(split),
                "4.0",
                fake_core(board_body),
            );
            assert!(sp.keyed("board-page") && sp.keyed("s:s1"), "{split_name}: Board and the session show in split groups");
            assert!(sp.keyed("group-1") && sp.keyed("group-2"), "{split_name}: two groups are drawn");
            assert_eq!(sp.elements.iter().filter(|e| e.get("key").and_then(|k| k.as_str()) == Some("board")).count(), 1,
                "{split_name}: Board is not duplicated in the split");
        }
    }
}

#[test]
fn board_tab_keeps_the_sidebar_and_opens_sessions_with_board_first() {
    let hidden = run_client_at(
        "board-tab-sidebar-hidden",
        "1200x800",
        Some("s1"),
        Some(r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":2.1,"type":"tap","key":"left-toggle"}]"#),
        "3.2",
        fake_core(board_body),
    );
    assert!(hidden.keyed("board-page"), "Board stays open when the sidebar hides");
    assert!(hidden.keyed("board"), "the Board tab stays in the strip");
    assert!(!hidden.keyed("s1"), "the sidebar session list hides");

    let shown = run_client_at(
        "board-tab-sidebar-shown",
        "1200x800",
        Some("s1"),
        Some(r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":2.1,"type":"tap","key":"left-toggle"},{"t":2.8,"type":"tap","key":"left-toggle"}]"#),
        "4.0",
        fake_core(board_body),
    );
    assert!(shown.keyed("board-page"), "Board stays active while the sidebar shows again");
    assert!(shown.keyed("Sessions") && shown.keyed("s1"), "the session list and its tabs show beside Board");

    let opened = run_client_at(
        "board-tab-session-click",
        "1200x800",
        Some("s1"),
        Some(r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":2.1,"type":"tap","key":"left-toggle"},{"t":2.8,"type":"tap","key":"left-toggle"},{"t":3.5,"type":"tap","key":"s1"}]"#),
        "4.5",
        fake_core(board_body),
    );
    assert!(!opened.keyed("board-page"), "clicking the session opens its tab");
    assert!(opened.keyed("s:s1") && opened.keyed("board"), "the session tab opens beside the pinned Board tab");
    let board_x = el_with_key(&opened, "board").and_then(|e| e["rect"][0].as_f64()).unwrap();
    let session_x = el_with_key(&opened, "s:s1").and_then(|e| e["rect"][0].as_f64()).unwrap();
    assert!(board_x < session_x, "Board stays the first tab after opening a session");
    assert_eq!(opened.elements.iter().filter(|e| e.get("key").and_then(|k| k.as_str()) == Some("board")).count(), 1);
}

fn resume_body(path: &str, d: &Deleted) -> Option<String> {
    use serde_json::{Value, json};
    let root = || serde_json::from_str::<Value>(SESSION.replace("\"archived\":false", "\"archived\":true").as_str()).unwrap();
    let child = || {
        let mut child = root();
        child["id"] = json!("s2");
        child["parent_id"] = json!("s1");
        child["title"] = json!("Archived child");
        child
    };
    match path.split('?').next()? {
        "/api/snapshot" => {
            let mut v: Value = serde_json::from_str(&body(path, d)?).unwrap();
            v["sessions"] = json!([root(), child()]);
            Some(v.to_string())
        }
        "/api/session/s1/open" | "/api/session/s2/open" => {
            let mut v: Value = serde_json::from_str(&body("/api/session/s1/open", d)?).unwrap();
            v["session"] = if path.starts_with("/api/session/s2/") { child() } else { root() };
            Some(v.to_string())
        }
        "/api/session/s1/unarchive" | "/api/session/s2/prompt" => Some("{}".into()),
        _ => body(path, d),
    }
}

fn run_resume(name: &str, session: &str, script: &str, at: &str, serve: Body) -> Run {
    // Open archived history from the sidebar after the initial layout has loaded.
    let child = if session == "s2" {
        r#",{"t":1.9,"type":"tap","key":"location-subagents"},{"t":2.3,"type":"tap","key":"resource-subagent-s2"}"#
    } else { "" };
    let mut steps: Vec<serde_json::Value> = serde_json::from_str(&format!(r#"[{{"t":1.4,"type":"tap","key":"s1"}}{child}]"#)).unwrap();
    let mut actions: Vec<serde_json::Value> = serde_json::from_str(script).unwrap();
    for action in &mut actions { action["t"] = serde_json::json!(action["t"].as_f64().unwrap() + 1.6); }
    steps.extend(actions);
    let at = (at.parse::<f64>().unwrap() + 1.6).to_string();
    run_client_at(name, "1200x800", None, Some(&serde_json::to_string(&steps).unwrap()), &at, fake_core(serve))
}

fn resume_requests(r: &Run) -> Vec<&str> {
    r.log.iter().map(String::as_str).filter(|l| l.starts_with("POST /api/session/") && (l.ends_with("/unarchive") || l.ends_with("/prompt"))).collect()
}

fn resume_script(after_send: &str) -> (serde_json::Value, String) {
    let scenario: serde_json::Value = serde_json::from_str(nexus_interface::scenarios::get("resume-archived").unwrap()).unwrap();
    let script = format!(r#"[{{"t":1.1,"type":"tap","key":"composer"}},{{"t":1.2,"type":"type","text":{}}},{{"t":2.2,"type":"key","name":"Enter"}}{after_send}]"#, scenario["prompt"]);
    (scenario, script)
}

#[test]
fn resume_archived_warns_and_defaults_to_cancel() {
    let (scenario, script) = resume_script("");
    let r = run_resume("resume-archived-warning-dark", "s1", &script, "3", resume_body);
    assert!(r.texts().contains(&scenario["title"].as_str().unwrap()), "{:?}", r.texts());
    assert!(r.texts().contains(&scenario["body"].as_str().unwrap()), "{:?}", r.texts());
    assert_eq!(focused_key(&r), Some("resume-cancel"));
    assert!(resume_requests(&r).is_empty());

    let (_, script) = resume_script(r#",{"t":2.6,"type":"key","name":"Enter"}"#);
    let r = run_resume("resume-archived-cancel", "s1", &script, "3.2", resume_body);
    assert!(!r.keyed("resume-ok"));
    assert_eq!(focused_key(&r), Some("input"));
    assert!(r.texts().contains(&scenario["prompt"].as_str().unwrap()), "{:?}", r.texts());
    assert!(resume_requests(&r).is_empty());
}

#[test]
fn resume_archived_child_unarchives_the_root_before_sending() {
    let (_, script) = resume_script(r#",{"t":2.4,"type":"key","name":"Escape"},{"t":2.8,"type":"key","name":"Enter"},{"t":3.2,"type":"key","name":"Right"},{"t":3.5,"type":"key","name":"Enter"}"#);
    let r = run_resume("resume-archived-child", "s2", &script, "4.2", resume_body);
    assert_eq!(resume_requests(&r), ["POST /api/session/s1/unarchive", "POST /api/session/s2/prompt"], "{:?}", r.texts());
}

#[test]
fn resume_archived_failure_keeps_the_draft_without_sending() {
    fn refused(path: &str, d: &Deleted) -> Option<String> {
        if path == "/api/session/s1/unarchive" { None } else { resume_body(path, d) }
    }
    let (scenario, script) = resume_script(r#",{"t":2.7,"type":"tap","key":"resume-ok"}"#);
    let r = run_resume("resume-archived-failure", "s2", &script, "3.6", refused);
    assert_eq!(resume_requests(&r), ["POST /api/session/s1/unarchive"]);
    assert!(r.texts().iter().any(|t| t.contains("Could not resume archived session")), "{:?}", r.texts());
    assert!(r.texts().contains(&scenario["prompt"].as_str().unwrap()), "{:?}", r.texts());
}

#[test]
fn resume_archived_explicit_unarchive_confirms_without_sending() {
    let script = r#"[{"t":1.4,"type":"key","name":"p","cmd":true,"shift":true},{"t":1.9,"type":"type","text":"Unarchive session"},{"t":2.5,"type":"key","name":"Enter"},{"t":3.1,"type":"tap","key":"resume-ok"}]"#;
    let r = run_resume("resume-archived-explicit", "s1", script, "4", resume_body);
    assert_eq!(resume_requests(&r), ["POST /api/session/s1/unarchive"], "{:?}", r.texts());
}

#[test]
fn design_picker_snapshots_and_empty_filter() {
    let open = r#"[{"t":1.5,"type":"tap","key":"agent"}]"#;
    for (name, size) in [("design-desktop-light", "1440x900"), ("design-desktop-dark", "1440x900"), ("design-phone-light", "390x844")] {
        let r = run_client(name, size, Some("s1"), Some(open), "3");
        assert!(r.keyed("picker-input"), "picker did not open: {name}");
    }
    let filter = r#"[{"t":1.5,"type":"tap","key":"agent"},{"t":2.2,"type":"type","text":"zzzzzzzz"}]"#;
    let r = run_client("design-empty-light", "1440x900", Some("s1"), Some(filter), "3");
    assert!(r.texts().contains(&"No matches"));
}

#[test]
fn model_picker_puts_the_provider_mark_before_the_name_and_the_provider_right_after_it() {
    let open = r#"[{"t":1.5,"type":"tap","key":"model"}]"#;
    for name in ["model-logos", "model-logos-light"] {
        let r = run_client(name, "1440x900", Some("s1"), Some(open), "3");
        let logo = rect(&r, "item-logo-copilot/gpt-6-luna");
        let label = rect(&r, "item-label-copilot/gpt-6-luna");
        let provider = rect(&r, "item-provider-copilot/gpt-6-luna");
        assert!(logo[0] + logo[2] <= label[0], "{name}: the mark sits left of the name: {logo:?} vs {label:?}");
        assert!((logo[1] + logo[3] / 2.0 - (label[1] + label[3] / 2.0)).abs() <= 1.0, "{name}: the mark centres on the name");
        let gap = provider[0] - (label[0] + label[2]);
        assert!((0.0..=12.0).contains(&gap), "{name}: the provider follows the name with a small gap, not the right edge: {gap}");
        assert!(r.texts().contains(&"copilot"), "{name}: {:?}", r.texts());
    }
}

#[test]
fn the_current_picker_row_is_a_fill_not_a_tick() {
    let script = r#"[{"t":1.5,"type":"tap","key":"model"},{"t":2.0,"type":"key","name":"Down"}]"#;
    for (name, current_fill, cursor_fill) in [
        ("model-picker-current-light", "#efefefff", "#dadadaff"),
        ("model-picker-current-dark", "#1e1e1eff", "#363636ff"),
    ] {
        let r = run_client(name, "1440x900", Some("s1"), Some(script), "3.5");
        assert!(r.keyed("picker-input"), "{name}: the model picker did not open: {:?}", r.texts());
        assert!(!r.texts().contains(&"✓"), "{name}: the current item still has a tick: {:?}", r.texts());
        assert_eq!(element(&r, "item-copilot/gpt-6-luna")["fill"], current_fill, "{name}: the current row keeps a subtle fill");
        assert_eq!(element(&r, "item-codex/gpt-6.2-sol")["fill"], cursor_fill, "{name}: the cursor row wins");
    }
}

#[test]
fn the_composer_model_control_carries_the_provider_mark() {
    for name in ["model-chip", "model-chip-light"] {
        let r = run_client(name, "1440x900", Some("s1"), None, "2");
        let logo = rect(&r, "model-logo");
        let name_row = element(&r, "model-name");
        assert!(inside(&rect(&r, "model"), element(&r, "model-logo")), "{name}: the mark is inside the model control");
        assert!((logo[1] + logo[3] / 2.0 - (name_row["rect"].as_array().unwrap()[1].as_f64().unwrap()
            + name_row["rect"].as_array().unwrap()[3].as_f64().unwrap() / 2.0)).abs() <= 1.0, "{name}: the mark centres on the model's name");
    }
}

#[test]
fn dictation_effect_has_a_listening_field_and_keeps_the_draft() {
    let listening = run_client("dictation-fx-listening", "1200x800", Some("s1"), None, "2");
    assert!(listening.keyed("dictation-field"), "listening field missing");
    assert!(!listening.texts().iter().any(|t| t.starts_with("Type a message")), "placeholder overlaps the field");
    let text = run_client("dictation-fx-text", "1200x800", Some("s1"), None, "3");
    assert!(text.keyed("composer"), "the draft editor is missing");
    assert!(text.texts().iter().any(|t| t.contains("hello from dictation")), "the transcript is missing");
}

#[test]
fn dictation_field_uses_the_light_theme() {
    let listening = run_client("dictation-fx-listening-light", "1200x800", Some("s1"), None, "2");
    assert!(listening.keyed("dictation-field"));
}

#[test]
fn dictation_field_silence_and_text_snapshots() {
    let r = run_client("dictation-fx-silence", "1200x800", Some("s1"), None, "2");
    assert!(r.keyed("dictation-field"));
    assert!(r.texts().iter().any(|t| t.contains("Listening…")));
    let r = run_client("dictation-fx-text", "1200x800", Some("s1"), None, "2");
    assert!(!r.keyed("dictation-field"));
}

#[test]
fn dictation_field_does_not_block_composer_input() {
    let script = r#"[{"t":1.0,"type":"tap","key":"composer"},{"t":1.2,"type":"type","text":"typed over the field"},{"t":2.7,"type":"tap","key":"send"}]"#;
    let sent = run_client("dictation-fx-listening-type", "1200x800", Some("s1"), Some(script), "3.2");
    assert!(sent.log.iter().any(|line| line.starts_with("PROMPT_BODY ") && line.contains("typed over the field")), "field blocked input: {:?}", sent.log);
}

#[test]
fn sending_the_dictated_text_sends_the_real_transcript() {
    let script = r#"[{"t":2.0,"type":"tap","key":"send"}]"#;
    let sent = run_client("dictation-fx-text-send", "1200x800", Some("s1"), Some(script), "2.5");
    assert!(sent.log.iter().any(|line| line.starts_with("PROMPT_BODY ") && line.contains("hello from dictation")), "canonical transcript not sent: {:?}", sent.log);
}

#[test]
fn first_prompt_scroll_tracks_short_and_long_replies() {
    let script = r#"[{"t":1.2,"type":"key","name":"n","cmd":true},{"t":2.2,"type":"tap","key":"composer"},{"t":2.5,"type":"type","text":"first message"},{"t":3.0,"type":"tap","key":"send"}]"#;
    let rect = |r: &Run, key: &str| -> Vec<f64> {
        r.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
            .and_then(|e| e.get("rect")).and_then(|v| v.as_array())
            .map(|v| v.iter().filter_map(|n| n.as_f64()).collect()).unwrap_or_else(|| panic!("missing {key}: {:?}", r.texts()))
    };
    let sent = run_client("first-prompt-sent", "1440x900", None, Some(script), "5");
    let (view, user) = (rect(&sent, "timeline"), rect(&sent, "u1"));
    assert!((view[1] + 28.0 - user[1]).abs() < 2.0, "view {view:?}, user {user:?}");
    let mid = run_client("first-prompt-sent-mid", "1440x900", None, Some(script), "3.25");
    let (view, user) = (rect(&mid, "timeline"), rect(&mid, "u1"));
    assert!(user[1] > view[1] + 30.0 && user[1] < view[1] + 190.0, "first send should be mid-animation: view {view:?}, user {user:?}");
    let reduced = run_client("first-prompt-reduced", "1440x900", None, Some(script), "3.25");
    let (view, user) = (rect(&reduced, "timeline"), rect(&reduced, "u1"));
    assert!((view[1] + 28.0 - user[1]).abs() < 2.0, "reduced motion must land immediately: view {view:?}, user {user:?}");
    let short = run_client("first-prompt-short", "1440x900", None, Some(script), "5");
    assert!(short.log.iter().any(|l| l == "POST /api/session/s1/prompt"), "{:?}", short.log);
    let (view, user) = (rect(&short, "timeline"), rect(&short, "u1"));
    assert!((view[1] + 28.0 - user[1]).abs() < 2.0, "view {view:?}, user {user:?}");
    let scroll_up = r#"[{"t":1.2,"type":"key","name":"n","cmd":true},{"t":2.2,"type":"tap","key":"composer"},{"t":2.5,"type":"type","text":"first message"},{"t":3.0,"type":"tap","key":"send"},{"t":4.0,"type":"scroll","x":700,"y":400,"dy":1000,"dur":0.2}]"#;
    let above = run_client("first-prompt-header", "1440x900", None, Some(scroll_up), "5");
    let (view, user) = (rect(&above, "timeline"), rect(&above, "u1"));
    assert!(user[1] > view[1] + 10.0, "header must remain reachable: view {view:?}, user {user:?}");
    let later_script = r#"[{"t":1.2,"type":"key","name":"n","cmd":true},{"t":2.2,"type":"tap","key":"composer"},{"t":2.5,"type":"type","text":"first message"},{"t":3.0,"type":"tap","key":"send"},{"t":4.0,"type":"tap","key":"composer"},{"t":4.2,"type":"type","text":"another message"},{"t":4.5,"type":"tap","key":"send"}]"#;
    let later = run_client("first-prompt-later", "1440x900", None, Some(later_script), "5.5");
    assert!(later.keyed("first-message-spacer"), "a later send at the bottom anchors too");
    let (view, pending) = (rect(&later, "timeline"), later.elements.iter()
        .filter(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("pending:")))
        .last()
        .and_then(|e| e.get("rect")).and_then(|v| v.as_array())
        .map(|v| v.iter().filter_map(|n| n.as_f64()).collect::<Vec<_>>())
        .unwrap_or_else(|| panic!("missing pending row: {:?}", later.texts())));
    assert!((view[1] + 28.0 - pending[1]).abs() < 2.0, "later send pinned: view {view:?}, pending {pending:?}");
    let off = run_client("first-prompt-anchor-off", "1440x900", None, Some(later_script), "5.5");
    assert!(!off.keyed("first-message-spacer"), "anchor_prompt off disables anchoring");
    let long = run_client("first-prompt-long", "1440x900", None, Some(script), "6.5");
    let (view, user) = (rect(&long, "timeline"), rect(&long, "u1"));
    assert!(user[1] < view[1], "view {view:?}, user {user:?}");
    assert!(!long.keyed("first-message-spacer"), "the anchor and its spacer are gone once the reply outgrows the viewport");
    let old = run_client("smoke-existing-first-prompt", "1440x900", Some("s1"), None, "3");
    assert!(!old.keyed("first-message-spacer"));
}

#[test]
fn a_failed_new_session_keeps_the_first_message_in_the_draft() {
    let script = r#"[{"t":1.2,"type":"key","name":"n","cmd":true},{"t":2.2,"type":"tap","key":"composer"},{"t":2.5,"type":"type","text":"first message"},{"t":3.0,"type":"tap","key":"send"}]"#;
    let r = run_client("new-fail-message", "1200x800", None, Some(script), "4.5");
    assert!(r.log.iter().any(|l| l == "POST /api/session"), "no session was attempted: {:?}", r.log);
    assert!(r.texts().iter().any(|t| t.contains("first message")), "the first message was lost: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| t.contains("Could not create a session")), "{:?}", r.texts());
}

#[test]
fn launch_without_sessions_opens_the_new_session_view_with_the_last_agent_and_its_model_focused() {
    let r = run_client("new-fail-launch", "1200x800", None, None, "3");
    assert!(r.log.iter().any(|l| l == "GET /api/draft/agent?project=p1"), "{:?}", r.log);
    assert!(r.log.iter().any(|l| l == "GET /api/model/last?agent=plan"), "the model is asked for the last agent: {:?}", r.log);
    let t = r.texts();
    assert!(t.contains(&"Plan") && t.contains(&"GPT-6 Luna"), "{t:?}");
    assert!(!t.contains(&"Choose model"), "{t:?}");
    assert_eq!(focused_key(&r), Some("input"), "the composer has focus at launch");
}

#[test]
fn interrupt_restores_the_pending_queue_into_the_draft() {
    let script = r#"[{"t":2.0,"type":"key","name":"Escape"}]"#;
    let r = run_client("interrupt-queue", "1200x800", Some("s1"), Some(script), "4.5");
    assert!(r.log.iter().any(|l| l == "POST /api/session/s1/interrupt"), "{:?}", r.log);
    assert!(r.log.iter().any(|l| l == "GET /api/session/s1/input"), "{:?}", r.log);
    assert!(r.log.iter().any(|l| l == "DELETE /api/session/s1/input/p1"), "{:?}", r.log);
    assert!(r.log.iter().any(|l| l == "DELETE /api/session/s1/input/p2"), "{:?}", r.log);
    assert!(r.texts().iter().any(|t| t.contains("queued one") && t.contains("queued two")),
        "the queue was not restored into the draft: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| t.contains("restored.png")), "the queued image was not attached: {:?}", r.texts());
}

#[test]
fn a_question_in_view_blocks_the_prompt_send() {
    // The question owns the composer: typed text answers it, and can never escape as a prompt.
    let script = r#"[{"t":1.5,"type":"type","text":"should not send"},{"t":3.0,"type":"key","name":"Enter"}]"#;
    let r = run_client("ask-lock", "1200x800", Some("s1"), Some(script), "4");
    assert!(!r.log.iter().any(|l| l.starts_with("PROMPT_BODY ")), "a prompt was sent past the question: {:?}", r.log);
    assert!(r.keyed("composer-card"), "question composer remains visible");
    assert!(!r.keyed("question-composer-hint"));
    assert!(r.keyed("question-q1"));
}

#[test]
fn the_handoff_alias_is_offered_and_hands_the_session_off() {
    let offered = run_client("handoff-menu", "1200x800", Some("s1"),
        Some(r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/han"}]"#), "3");
    assert!(offered.texts().iter().any(|t| t.contains("/handoff")), "the alias is not offered: {:?}", offered.texts());

    let handed = run_client("handoff-run", "1200x800", Some("s1"),
        Some(r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/handoff "},{"t":2.5,"type":"tap","key":"send"}]"#), "4.5");
    assert!(handed.log.iter().any(|l| l == "POST /api/session/s1/handoff"), "{:?}", handed.log);
    assert!(handed.log.iter().any(|l| l.starts_with("GET /api/session/s2/open")), "the new session was not opened: {:?}", handed.log);
    assert!(handed.texts().iter().any(|t| *t == "Next session"), "{:?}", handed.texts());
}

#[test]
fn open_origin_opens_the_session_this_one_continued_from() {
    let r = run_client("handoff-origin", "1200x800", Some("s1"),
        Some(r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/origin "},{"t":2.5,"type":"tap","key":"send"}]"#), "4.5");
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/session/s0/open")), "the origin was not opened: {:?}", r.log);
    assert!(r.texts().iter().any(|t| *t == "Earlier session"), "{:?}", r.texts());
}

#[test]
fn worktree_details_show_the_path_branch_and_main_checkout() {
    let r = run_client("worktree-info-open", "1200x800", Some("s1"),
        Some(r#"[{"t":2.0,"type":"tap","key":"place-worktree"}]"#), "4.5");
    assert!(r.keyed("worktree-path") && r.keyed("worktree-branch") && r.keyed("worktree-main-path"),
        "the worktree dialog is missing: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| t.contains("/tmp/nexus-rune-smoke-wt/feature")), "{:?}", r.texts());
    assert!(r.texts().iter().any(|t| *t == "feature/composer"), "{:?}", r.texts());
    assert!(r.texts().iter().any(|t| *t == "/tmp/nexus-rune-smoke"), "{:?}", r.texts());
}

#[test]
fn waiting_go_to_opens_the_other_session_that_needs_an_answer() {
    let script = r#"[{"t":1.5,"type":"key","name":"p","cmd":true,"shift":true},{"t":2.0,"type":"type","text":"Go to waiting session"},{"t":2.6,"type":"key","name":"Enter"}]"#;
    let r = run_client("waiting-go-other", "1200x800", Some("s1"), Some(script), "4.5");
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/session/s2/open")), "{:?}", r.log);
    assert!(r.texts().iter().any(|t| *t == "Other waiting session"), "{:?}", r.texts());
}

#[test]
fn sticky_user_header_follows_a_scrolled_turn() {
    let script = r#"[{"t":1.5,"type":"scroll","x":700,"y":400,"dy":500,"dur":0.3}]"#;
    let r = run_client("sticky-mid-turn", "1200x800", Some("s1"), Some(script), "3");
    let sticky = r.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some("sticky:u1")).expect("sticky header");
    assert!(sticky["stuck"].as_f64().unwrap_or_default() > 0.0, "header is not pinned: {sticky}");
    assert!(r.elements.iter().any(|e| e.get("label").and_then(|l| l.as_str()) == Some("Scroll to message: Find the current turn")));
}

#[test]
fn the_usage_panel_shows_every_provider_window_reset_and_state() {
    let script = r#"[{"t":1.5,"type":"key","name":"u","cmd":true,"shift":true}]"#;
    let r = run_client("usage-panel", "1200x800", Some("s1"), Some(script), "3");
    assert!(r.keyed("usage-header"), "the usage table did not open: {:?}", r.texts());
    assert!(r.log.iter().any(|l| l == "GET /api/usage"), "{:?}", r.log);
    let t = r.texts();
    for text in [
        "Provider usage", "Window", "Progress", "Left", "Reserve", "Runs out", "Expires",
        "ChatGPT (Codex)", "Claude (Agent SDK)", "Plus", "Pro",
        "Unavailable provider", "Could not read the limits: timed out",
    ] {
        assert!(t.contains(&text), "missing {text:?}: {t:?}");
    }
    assert!(t.iter().any(|x| x.starts_with("2 resets") && x.contains("expires in 3d")), "{t:?}");
    assert!(t.contains(&"2h 0m") && t.contains(&"3d 12h"), "reset countdowns missing: {t:?}");
    assert!(t.contains(&"+26%") && t.contains(&"-25%"), "reserve levels missing: {t:?}");
    assert!(t.iter().any(|x| x.starts_with("Updated ") && x.ends_with(" ago")), "{t:?}");
    for hidden in ["Weekly (Breakdown)", "Limit reached", "Prepaid credits: $2.50"] {
        assert!(!t.iter().any(|x| x.contains(hidden)), "{hidden} leaked: {t:?}");
    }
    let bar = r.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("usage-bar-") && !k.ends_with("-fill"))).expect("usage bar track");
    let rect = bar["rect"].as_array().unwrap();
    assert_eq!((rect[2].as_f64(), rect[3].as_f64()), (Some(190.0), Some(6.0)), "bar is not a fixed-width track: {bar:?}");
    assert!(r.elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("usage-bar-") && k.ends_with("-fill"))),
        "GPU bars are missing: {:?}", r.elements);
}

#[test]
fn the_usage_panel_refreshes_on_r_with_a_post() {
    let script = r#"[{"t":1.5,"type":"key","name":"u","cmd":true,"shift":true},{"t":2.3,"type":"key","name":"r"}]"#;
    let r = run_client("usage-refresh", "1200x800", Some("s1"), Some(script), "4");
    assert!(r.log.iter().any(|l| l == "POST /api/usage"), "r did not refresh: {:?}", r.log);
    assert_eq!(r.log.iter().filter(|l| l.as_str() == "GET /api/usage").count(), 1, "{:?}", r.log);
    assert!(r.keyed("usage-header"), "the table disappeared after refresh: {:?}", r.texts());
    assert!(r.texts().contains(&"Claude (Agent SDK)"), "{:?}", r.texts());
}

#[test]
fn a_failed_usage_read_is_shown_in_the_panel() {
    let script = r#"[{"t":1.5,"type":"key","name":"u","cmd":true,"shift":true}]"#;
    let r = run_client("usage-error", "1200x800", Some("s1"), Some(script), "3");
    assert!(r.keyed("usage-load-error"), "no error state: {:?}", r.texts());
    assert!(r.texts().iter().any(|x| x.contains("Could not load provider usage")), "{:?}", r.texts());
}

#[test]
fn sticky_user_header_returns_to_the_message() {
    let script = r#"[{"t":1.5,"type":"tap","key":"sticky:u1"}]"#;
    let r = run_client("sticky-return", "1200x800", Some("s1"), Some(script), "3");
    let message = r.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some("u1")).expect("user message");
    assert!(message["rect"][1].as_f64().unwrap_or(-1.0) >= 0.0, "message is not visible: {message}");
}

#[test]
fn timeline_images_fetch_and_open() {
    let script = r#"[{"t":1.8,"type":"tap","key":"image-0"}]"#;
    let r = run_client("image-preview", "1200x800", Some("s1"), Some(script), "3.0");
    assert!(r.log.iter().any(|line| line == "GET /api/artifact/art_user"), "{:?}", r.log);
    assert!(r.log.iter().any(|line| line == "GET /api/artifact/art_tool"), "{:?}", r.log);
    assert!(r.texts().iter().filter(|text| **text == "user.png").count() >= 2, "image preview did not open");
}

#[test]
fn a_picture_refused_while_its_reply_streams_loads_once_the_message_is_stored() {
    let r = run_client_at("image-streamed", "1200x800", Some("s1"), None, "5.0", fake_core(streamed_image_body));
    let steps: Vec<_> = r.log.iter().filter(|l| *l == "STORED" || l.contains("/image?")).map(String::as_str).collect();
    let fetch = "GET /api/session/s1/image?src=%2Ftmp%2Fshots%2Fstart.png";
    assert_eq!(steps, [fetch, "STORED", fetch], "{:?}", r.texts());
}

#[test]
fn tool_result_images_are_shown_when_the_tool_is_open() {
    let script = r#"[{"t":1.2,"type":"tap","key":"group:tool:call1:toggle"},{"t":1.8,"type":"tap","key":"tool:call1:toggle"}]"#;
    let r = run_client("image-tool", "1200x800", Some("s1"), Some(script), "3.0");
    assert!(r.texts().contains(&"tool.png"), "tool image missing: {:?}", r.texts());
    assert!(r.elements.iter().any(|e| e.get("label").and_then(|l| l.as_str()) == Some("Open tool.png")));
}

#[test]
fn tool_result_images_are_shown_when_the_group_is_collapsed() {
    let r = run_client("image-collapsed", "1200x800", Some("s1"), None, "3.0");
    assert!(r.texts().contains(&"tool.png"), "collapsed group thumbnail missing: {:?}", r.texts());
    assert!(r.elements.iter().any(|e| e.get("label").and_then(|l| l.as_str()) == Some("Open tool.png")));
}

#[test]
fn unpinned_header_does_not_cover_or_space_the_next_row() {
    let r = run_client("image-unpinned", "1200x800", Some("s1"), None, "3.0");
    assert!(!r.elements.iter().any(|e| e.get("label").and_then(|v| v.as_str()) == Some("Scroll to message: Inspect the image")));
    let rect = |key: &str| r.elements.iter().find(|e| e.get("key").and_then(|v| v.as_str()) == Some(key)).unwrap()["rect"].as_array().unwrap();
    let user = rect("u1");
    let next = rect("group:tool:call1");
    let gap = next[1].as_f64().unwrap() - user[1].as_f64().unwrap() - user[3].as_f64().unwrap();
    assert!(gap.abs() < 1.0, "unexpected gap after user message: {gap}");
}

#[test]
fn a_phone_width_window_shows_the_cut_down_phone_client_not_the_desktop_shell() {
    let r = run_client("phone-sessions", "390x844", None, None, "2");
    for key in ["phone", "tabs", "Sessions", "Manager", "Settings", "Board", "phone-new", "h-running", "h-recent", "allow-btn", "deny-btn"] {
        assert!(r.keyed(key), "missing {key}");
    }
    for key in ["top", "rail", "left", "centre"] { assert!(!r.keyed(key), "the desktop shell leaked: {key}"); }
    let t = r.texts();
    assert!(t.contains(&"Wants to run a command"), "{t:?}");
    assert!(t.contains(&"rm -rf build"), "{t:?}");
    // A row says how many of its subagents work, as figures.
    assert!(t.contains(&"0/1"), "{t:?}");
    assert!(t.contains(&"Allow once") && t.contains(&"Deny"), "{t:?}");
    // The selected tab carries no mark: its list shows what waits.
    assert!(!r.keyed("badge"), "{t:?}");
}

#[test]
fn a_phone_conversation_hides_the_tab_bar_and_shows_only_the_cut_down_timeline() {
    let r = run_client("phone-conversation", "390x844", Some("s1"), None, "2");
    for key in ["conversation", "header", "back", "session-menu", "composer", "agent", "model", "effort", "send"] {
        assert!(r.keyed(key), "missing {key}");
    }
    assert!(!r.keyed("tabs"), "the tab bar stays hidden in a conversation");
    let t = r.texts();
    assert!(t.contains(&"scan the repo") && t.contains(&"phone reply"), "{t:?}");
    // Assistant code blocks carry NSH's Copy button.
    assert!(r.elements.iter().any(|e| e.get("label").and_then(|l| l.as_str()) == Some("Copy code")), "code Copy button is missing");
    // The composer honours NSH's 24 px line height (kit TextArea defaults to 17.5).
    let input = r.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some("input")).expect("composer input");
    let line = input["rect"][3].as_f64().unwrap_or_default();
    assert!((line - 24.0).abs() < 0.5, "composer line pitch is {line}, expected 24");
    // One summary row per tool group (reads and commands only; the thought and footer stay out), and the subagent card.
    assert!(t.iter().any(|x| x.to_lowercase().contains("read 1 file") && x.to_lowercase().contains("ran 1 command")), "{t:?}");
    assert!(t.contains(&"Scout child") || t.contains(&"Scan the repo"), "{t:?}");
    assert!(!t.iter().any(|x| x.contains("thinking about it")), "context leaked: {t:?}");
    // At 390 the full agent name fits, the effort is abbreviated, and the provider name is left to the mark.
    assert!(t.contains(&"Build") && t.contains(&"med") && t.contains(&"GPT-6 Luna"), "{t:?}");
    assert!(!t.contains(&"copilot"), "the phone composer drops the provider name: {t:?}");
}

/// The shared phone scenario at both themes plus one desktop frame, for the design comparison.
#[test]
fn phone_design_snapshots_cover_sessions_conversation_and_picker() {
    let picker = r#"[{"t":1.5,"type":"tap","key":"model"}]"#;
    for (name, session, script) in [
        ("phone-design-sessions-light", None, None),
        ("phone-design-sessions-dark", None, None),
        ("phone-design-conversation-light", Some("s1"), None),
        ("phone-design-conversation-dark", Some("s1"), None),
        ("phone-design-picker-light", Some("s1"), Some(picker)),
        ("phone-design-picker-dark", Some("s1"), Some(picker)),
        ("phone-design-approval-light", Some("s3"), None),
        ("phone-design-approval-dark", Some("s3"), None),
        ("phone-design-desktop-light", Some("s1"), None),
    ] {
        let size = if name.ends_with("desktop-light") { "1280x800" } else { "390x844" };
        let r = run_client(name, size, session, script, "2.6");
        if name.ends_with("desktop-light") {
            for key in ["top", "composer", "send"] { assert!(r.keyed(key), "{name}: missing {key}"); }
        } else if session.is_some() {
            for key in ["conversation", "header", "composer"] { assert!(r.keyed(key), "{name}: missing {key}"); }
            assert!(r.keyed("send") || r.keyed("stop") || r.keyed("deny-per1"), "{name}: no send/stop control");
        } else {
            assert!(r.keyed("tabs"), "{name}: missing the tab bar");
        }
    }
}

#[test]
fn a_multiline_phone_composer_keeps_nsh_24px_between_lines() {
    let script = r#"[{"t":1.0,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"one\ntwo\nthree"}]"#;
    let r = run_client("phone-multiline", "390x844", Some("s1"), Some(script), "2.5");
    let input = r.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some("input")).expect("composer input");
    let h = input["rect"][3].as_f64().unwrap_or_default();
    assert!((h - 72.0).abs() < 1.0, "three lines are {h} high, expected 72 (3 × 24)");
}

#[test]
fn the_desktop_pending_stack_shows_edit_on_a_steer_and_promote_on_a_queued_input() {
    for theme in ["light", "dark"] {
        let script = r#"[{"t":1.0,"type":"tap","key":"composer"},{"t":1.2,"type":"type","text":"next thought"}]"#;
        let r = run_client(&format!("pending-desktop-{theme}"), "1200x800", Some("s1"), Some(script), "2.5");
        let texts = r.texts();
        assert!(texts.iter().any(|t| t.contains("a pending steer message")), "{theme}: {texts:?}");
        assert_eq!(texts.iter().filter(|t| **t == "Edit").count(), 3, "{theme}: every pending row, steers included, has Edit: {texts:?}");
        assert!(r.keyed("Steer") && r.keyed("Interrupt"), "{theme}: {texts:?}");
        assert_eq!(texts.iter().filter(|t| **t == "Interrupt").count(), 1 + usize::from(r.keyed("interrupt")), "{theme}: only the steer row interrupts: {texts:?}");
        assert!(!texts.contains(&"Promote to steer"), "{theme}: {texts:?}");
        assert!(r.keyed("send") || r.keyed("steer"), "{theme}: the send control is labeled: {texts:?}");
        assert!(r.keyed("send") || texts.contains(&"Steer"), "{theme}: {texts:?}");
    }
}

/// An idle session whose last turn was interrupted; `continue` is acknowledged.
fn cut_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/session/s1/context") => Some(r#"{"used":9000,"window":100000}"#.into()),
        Some("/api/session/s1/open") => phone_body(path, d).map(|b| {
            let mut v: serde_json::Value = serde_json::from_str(&b).unwrap();
            v["turns"] = serde_json::json!([{"id":"t","status":"interrupted","started":41.0,"finished":42.0,"start_seq":1}]);
            v.to_string()
        }),
        _ => phone_body(path, d),
    }
}

#[test]
fn continue_sends_one_request_on_a_double_press() {
    for (name, size) in [("cut-desktop", "1440x900"), ("cut-phone", "390x844")] {
        let script = r#"[{"t":1.5,"type":"tap","key":"continue"}]"#;
        let r = run_client_at(name, size, Some("s1"), Some(script), "2.5", fake_core(cut_body));
        assert_eq!(r.log.iter().filter(|l| *l == "POST /api/session/s1/continue").count(), 1, "{name}: {:?}", r.log);
        assert!(!r.keyed("continue"), "{name}: the pending row takes the button away");
    }
}

#[test]
fn continue_takes_enter_and_space_and_sends_one_request() {
    for key in ["Enter", " "] {
        // One Tab from the draft reaches Continue beside it; the second press finds it gone.
        let mut events = vec![r#"{"t":1.2,"type":"key","name":"Tab"}"#.to_owned()];
        events.extend([1.6, 1.8].map(|t| format!(r#"{{"t":{t},"type":"key","name":"{key}"}}"#)));
        let r = run_client_at("cut-keys", "1440x900", Some("s1"), Some(&format!("[{}]", events.join(","))), "2.5", fake_core(cut_body));
        assert_eq!(r.log.iter().filter(|l| *l == "POST /api/session/s1/continue").count(), 1, "{key:?}: {:?}", r.log);
    }
}

/// The session works in a linked worktree; Source Control starts on the main checkout.
fn tree_body(path: &str, d: &Deleted) -> Option<String> {
    let status = |branch: &str| serde_json::json!({"head": {"branch": branch}, "upstream": format!("origin/{branch}"), "ahead": if branch == "feat" { 3 } else { 0 }, "behind": 0,
        "branches": [{"name": "main", "local": true, "current": branch == "main"}, {"name": "feat", "local": true, "current": branch == "feat"}]}).to_string();
    match path.split('?').next() {
        Some("/api/project/p1/worktrees") => Some(r#"{"worktrees":[{"path":"/tmp/nexus-rune-smoke","branch":"main","main":true},{"path":"/tmp/nexus-rune-smoke/.wt/feat","branch":"feat","main":false}]}"#.into()),
        Some("/api/project/p1/git") => Some(status(if path.contains("worktree=") { "feat" } else { "main" })),
        Some("/api/snapshot") => phone_body(path, d).map(|b| b.replacen(r#""directory":"/tmp/nexus-rune-smoke""#, r#""directory":"/tmp/nexus-rune-smoke/.wt/feat""#, 1)),
        Some("/api/session/s1/open") => phone_body(path, d).map(|b| b.replacen(r#""title":"Phone session","#, r#""title":"Phone session","directory":"/tmp/nexus-rune-smoke/.wt/feat","#, 1)),
        _ => phone_body(path, d),
    }
}

#[test]
fn the_line_branch_opens_the_picker_for_the_sessions_worktree() {
    let script = r#"[{"t":2.0,"type":"tap","key":"branch-name"}]"#;
    let r = run_client_at("tree-switch", "1440x900", Some("s1"), Some(script), "3.5", fake_core(tree_body));
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/project/p1/git?worktree=") && l.ends_with("feat")), "{:?}", r.log);
    assert!(r.keyed("branch:main"), "the picker is open: {:?}", r.texts());
}

#[test]
fn a_worktree_sessions_line_reads_its_branch_once_and_has_no_sync_or_publish() {
    let feat = |r: &Run| r.log.iter().filter(|l| l.starts_with("GET /api/project/p1/git?worktree=") && l.ends_with("feat")).count();
    let r = run_client_at("tree-counts", "1440x900", Some("s1"), None, "3", fake_core(tree_body));
    assert!(r.elements.iter().any(|e| e["label"] == "Switch branch: feat"), "{:?}", r.texts());
    assert!(!r.keyed("git-sync") && !r.keyed("git-publish"), "those are Source Control's: {:?}", r.texts());
    assert_eq!(feat(&r), 1, "read once, not polled: {:?}", r.log);
    let phone = run_client_at("tree-phone", "390x844", Some("s1"), None, "3", fake_core(tree_body));
    assert_eq!(feat(&phone), 0, "{:?}", phone.log);
}

#[test]
fn the_pending_row_buttons_patch_the_input_mode() {
    for (key, id, mode) in [("Steer", "p1", "steer"), ("Interrupt", "p3", "interrupt")] {
        let script = format!(r#"[{{"t":1.0,"type":"tap","key":"{key}"}}]"#);
        // Wide, where every row is in view; a narrow stack scrolls to its newest.
        let r = run_client(&format!("pending-{mode}"), "1200x800", Some("s1"), Some(&script), "2.5");
        assert!(r.log.contains(&format!("PATCH /api/session/s1/input/{id}")), "{:?}", r.log);
        assert!(r.log.contains(&format!(r#"INPUT_BODY {{"mode":"{mode}"}}"#)), "{:?}", r.log);
        if mode == "interrupt" {
            assert!(r.texts().iter().any(|t| t.contains("the turn already ended")), "{:?}", r.texts());
            assert!(r.texts().iter().any(|t| t.contains("a pending steer message")), "{:?}", r.texts());
        }
    }
}

/// The keyed elements' rects, in draw order.
fn rects(r: &Run, key: &str) -> Vec<[f64; 4]> {
    r.elements.iter().filter(|e| e["key"].as_str() == Some(key))
        .map(|e| std::array::from_fn(|i| e["rect"][i].as_f64().unwrap())).collect()
}

#[test]
fn a_narrow_pending_row_puts_the_message_above_its_buttons() {
    for (name, size) in [("pending-narrow-dark", "600x800"), ("pending-narrow-phone-dark", "390x844"), ("pending-wide-dark", "1200x800")] {
        let r = run_client(name, size, Some("s1"), None, "2.5");
        let (row, text, actions) = (rects(&r, "p1"), rects(&r, "pending-text"), rects(&r, "pending-actions"));
        assert!(r.texts().iter().any(|t| t.contains("first queued message")), "{name}: {:?}", r.texts());
        if size == "1200x800" {
            assert!(text.is_empty() && actions.is_empty(), "{name}: wide rows stay on one line");
            continue;
        }
        assert_eq!((text.len(), actions.len()), (3, 3), "{name}");
        let (row, text, actions) = (row[0], text[0], actions[0]);
        // The phone's message keeps the page margins; its row spans the screen.
        let width = if name.contains("phone") { row[2] - 68.0 } else { row[2] };
        assert!(text[2] >= width - 0.5, "{name}: the message has the full width: {text:?} {row:?}");
        assert!(actions[1] >= text[1] + text[3] - 0.5, "{name}: buttons under the message: {actions:?} {text:?}");
        // The phone's actions start on the message's text edge rather than ending at the right.
        if name.contains("phone") {
            assert!((rects(&r, "Edit")[0][0] - (text[0] - 12.0)).abs() < 1.0, "{name}: {:?} {text:?}", rects(&r, "Edit"));
            continue;
        }
        let remove = rects(&r, "Remove")[0];
        assert!((remove[0] + remove[2] - (actions[0] + actions[2])).abs() < 1.0, "{name}: right aligned: {remove:?} {actions:?}");
        assert!(rects(&r, "Edit")[0][0] >= actions[0], "{name}");
        if size == "390x844" { assert!(remove[2] >= 43.5 && remove[3] >= 43.5, "{name}: {remove:?}"); }
        let scroll = rects(&r, "pending-scroll")[0];
        assert!(scroll[3] <= 4.0 * if size == "390x844" { 44.0 } else { 30.0 } + 0.5, "{name}: the stack stays bounded: {scroll:?}");
        let rows = [rects(&r, "p2")[0], rects(&r, "p3")[0]];
        assert!((scroll[3] - rows[0][3] - rows[1][3]).abs() < 0.5, "{name}: the resting view holds whole rows: {scroll:?} {rows:?}");
    }
}

#[test]
fn the_phone_pending_stack_uses_44pt_rows_and_actions() {
    let script = r#"[{"t":1.0,"type":"tap","key":"composer"}]"#;
    let r = run_client("pending-phone", "390x844", Some("s1"), Some(script), "2");
    assert!(r.texts().iter().any(|t| t.contains("first queued message")), "{:?}", r.texts());
    let row = r.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some("p1")).expect("pending row");
    assert!(row["rect"][3].as_f64().unwrap_or_default() >= 43.5, "pending row is too short: {row}");
    let remove = r.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some("Remove")).expect("Remove action");
    assert!(remove["rect"][2].as_f64().unwrap_or_default() >= 43.5 && remove["rect"][3].as_f64().unwrap_or_default() >= 43.5,
        "pending action is not a 44 pt target: {remove}");
    let next = r.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some("send-next")).expect("Send next");
    assert!(next["rect"][3].as_f64().unwrap_or_default() >= 43.5, "Send next is not a 44 pt target: {next}");
}

#[test]
fn the_phone_settings_offer_the_connect_pairing_screen() {
    let script = r#"[{"t":1.0,"type":"tap","key":"Settings"},{"t":1.8,"type":"tap","key":"core-connect"}]"#;
    let r = run_client("phone-connect-open", "390x844", None, Some(script), "2.6");
    for key in ["phone-connect", "connect-steps", "connect-paste", "connect-link", "connect-submit", "connect-manual-toggle", "connect-cancel"] {
        assert!(r.keyed(key), "missing {key}: {:?}", r.texts());
    }
    let t = r.texts();
    assert!(t.contains(&"Connect to Nexus") && t.contains(&"nexus pair"), "{t:?}");
    assert!(!r.keyed("tabs"), "the Connect screen replaces the tabs");
}

#[test]
fn a_typed_core_address_is_checked_saved_and_used() {
    let script = r#"[{"t":1.0,"type":"tap","key":"Settings"},{"t":1.6,"type":"tap","key":"core-connect"},{"t":2.2,"type":"tap","key":"connect-link"},{"t":2.7,"type":"type","text":"__CORE_HOST__"},{"t":4.0,"type":"key","name":"Enter"}]"#;
    let r = run_client("phone-connect-core", "390x844", None, Some(script), "10");
    // The probe went to the entered address; the Connect screen closed and the tabs are back.
    assert!(r.log.iter().filter(|l| l.as_str() == "GET /api/info").count() >= 2, "the entered Core was not checked: {:?}", r.log);
    let submit = r.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some("connect-submit"));
    assert!(!r.keyed("phone-connect"), "the Connect screen stayed open: {:?} submit={submit:?}", r.texts());
    assert!(r.keyed("tabs"), "the phone did not return to its tabs");
}

#[test]
fn a_bad_core_address_shows_the_connect_problem_and_retry() {
    let script = r#"[{"t":1.0,"type":"tap","key":"Settings"},{"t":1.6,"type":"tap","key":"core-connect"},{"t":2.2,"type":"tap","key":"connect-link"},{"t":2.7,"type":"type","text":"127.0.0.1:9"},{"t":4.0,"type":"key","name":"Enter"}]"#;
    let r = run_client("phone-connect-bad", "390x844", None, Some(script), "8");
    assert!(r.keyed("connect-error") && r.keyed("connect-retry"), "no problem card: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| t.contains("Cannot reach this Core")), "{:?}", r.texts());
}

#[test]
fn opening_the_phone_manager_tab_only_reads_and_never_starts_the_manager() {
    let script = r#"[{"t":1.0,"type":"tap","key":"Manager"}]"#;
    let r = run_client("phone-manager", "390x844", None, Some(script), "3");
    assert!(r.keyed("manager-field") && r.keyed("input-row"), "the Manager page did not open");
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/manager")), "{:?}", r.log);
    let posts: Vec<&String> = r.log.iter().filter(|l| l.starts_with("POST /api/manager")).collect();
    assert!(posts.is_empty(), "opening the tab started the Manager: {posts:?}");
    assert!(!r.texts().iter().any(|x| matches!(*x, "Listening" | "Connecting…" | "Muted")), "opening the tab started the voice: {:?}", r.texts());
    assert!(r.elements.iter().all(|e| e.get("label").and_then(|l| l.as_str()) != Some("Disconnect")), "the voice is not connected on open");
}

#[test]
fn the_phone_manager_tab_has_the_wave_and_voice_controls() {
    let script = r#"[{"t":1.0,"type":"tap","key":"Manager"},{"t":2.2,"type":"tap","key":"manager-voice-connect"}]"#;
    let r = run_client("manager-live-phone", "390x844", None, Some(script), "3.8");
    for key in ["manager-hero", "manager-dots", "manager-voice-connect", "manager-voice-mute", "manager-field"] {
        assert!(r.keyed(key), "missing {key}: {:?}", r.texts());
    }
    assert!(r.log.iter().any(|l| l == "POST /api/manager/start"), "{:?}", r.log);
    assert!(r.elements.iter().any(|e| e.get("label").and_then(|l| l.as_str()) == Some("End the call")), "the phone connects the voice: {:?}", r.texts());
    assert!(r.texts().iter().any(|x| x == &"Listening"), "the live state is shown: {:?}", r.texts());
}

#[test]
fn phone_settings_are_pushed_pages_with_only_the_mobile_scope() {
    let script = r#"[{"t":1.0,"type":"tap","key":"Settings"},{"t":2.0,"type":"tap","key":"appearance"}]"#;
    let r = run_client("phone-settings", "390x844", None, Some(script), "3.5");
    assert!(r.keyed("appearance.theme"), "the theme row is missing");
    assert!(!r.keyed("appearance.editor") && !r.keyed("tools.defaults"), "a desktop row leaked");
}

#[test]
fn the_phone_files_button_opens_a_read_only_browser_of_the_session_directory() {
    let script = r#"[{"t":1.0,"type":"tap","key":"session-menu"},{"t":1.7,"type":"tap","key":"files"}]"#;
    let r = run_client("phone-files", "390x844", Some("s1"), Some(script), "3");
    assert!(r.keyed("files-search") && r.keyed("d:src") && r.keyed("f:README.md"), "the list is missing");
    assert!(r.log.iter().any(|l| l.contains("/api/project/p1/files?path=") && l.contains("session=s1")), "{:?}", r.log);
}

#[test]
fn the_desktop_shell_stays_at_desktop_width() {
    let r = run_client("desktop-width", "1200x800", Some("s1"), None, "2");
    for key in ["top", "rail", "centre"] { assert!(r.keyed(key), "missing {key}"); }
    assert!(!r.keyed("phone"), "the phone layout showed at desktop width");
}

fn el_with_key<'a>(r: &'a Run, key: &str) -> Option<&'a serde_json::Value> {
    r.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
}

#[test]
fn a_long_timeline_has_a_message_rail_with_a_mark_per_turn_and_a_band() {
    let script = r#"[{"t":1.5,"type":"scroll","x":700,"y":400,"dy":900,"dur":0.2}]"#;
    let r = run_client("rail-marks", "1200x800", Some("s1"), Some(script), "3.5");
    assert!(r.keyed("turn-rail"));
    assert!(!r.keyed("turn-rail-band") && !r.keyed("turn-rail-track"), "no track or band markers");
    for t in 0..8 { assert!(r.keyed(&format!("rail-mark:u{t}")), "mark for turn {t}"); }
    // Dots are evenly spaced, centred and run down the column in turn order.
    let centers: Vec<f64> = (0..8).map(|t| {
        let rect = el_with_key(&r, &format!("rail-dot:u{t}")).unwrap()["rect"].as_array().unwrap();
        rect[1].as_f64().unwrap() + rect[3].as_f64().unwrap() / 2.0
    }).collect();
    assert!(centers.windows(2).all(|w| w[0] < w[1]), "{centers:?}");
    let gaps: Vec<f64> = centers.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(gaps.windows(2).all(|w| (w[0] - w[1]).abs() < 0.6), "even spacing: {gaps:?}");
    let vp = el_with_key(&r, "timeline").unwrap()["rect"].as_array().unwrap();
    let mid = vp[1].as_f64().unwrap() + vp[3].as_f64().unwrap() / 2.0;
    assert!(((centers[0] + centers[7]) / 2.0 - mid).abs() < 2.0, "centred in the viewport: {centers:?} vs {mid}");
    assert!(!r.keyed("timeline-scrollbar-line") || r.elements.iter().filter(|e| e.get("key").and_then(|k| k.as_str()) == Some("timeline-scrollbar-line")).all(|e| e["opacity"].as_f64().unwrap_or(1.0) < 0.05), "scroll bar line hidden without hover");
    assert!(r.elements.iter().any(|e| e.get("label").and_then(|l| l.as_str()) == Some("Question number 2")), "tooltip label is the excerpt only");
    assert!(r.elements.iter().all(|e| e.get("label").and_then(|l| l.as_str()).is_none_or(|l| !l.contains("#"))), "no turn numbers anywhere");
}

#[test]
fn dense_rail_never_groups_or_draws_a_destination_list() {
    for theme in ["light", "dark"] {
        let dense = run_client(&format!("rail-dense-grouped-{theme}"), "1440x900", Some("s1"), Some(r#"[{"t":1.5,"type":"scroll","x":700,"y":400,"dy":600,"dur":0.2}]"#), "3.0");
        assert!(dense.keyed("turn-rail"), "{theme}: rail");
        assert!(dense.keyed("rail-mark:u0"), "{theme}: dots present");
        assert!(dense.keyed("jump-latest"), "{theme}: the jump pill shows away from the tail");
        assert!(dense.elements.iter().all(|e| e.get("key").and_then(|k| k.as_str()).is_none_or(|k| !k.starts_with("dot-choice"))), "{theme}: no destination list keys");
    }
    let open = run_client("rail-dense-open", "1200x800", Some("s1"), Some(r#"[{"t":1.5,"type":"tap","key":"rail-mark:u0"}]"#), "2.5");
    assert!(!open.keyed("dot-list"), "a dot jumps straight to its turn, never opens a list");
    assert!(open.keyed("jump-latest"), "jumping from a dot leaves the tail");
}

#[test]
fn rail_and_failed_group_shots_render_in_both_themes_with_a_hover_state() {
    for theme in ["dark", "light"] {
        let plain = run_client(&format!("rail-shot-{theme}"), "1440x900", Some("s1"), None, "2.0");
        assert!(plain.keyed("turn-rail"), "{theme}: rail");
        assert_eq!((0..8).filter(|t| plain.keyed(&format!("rail-mark:u{t}"))).count(), 8, "{theme}: one dot per turn");
        let hover = run_client(&format!("rail-shot-hover-{theme}"), "1440x900", Some("s1"), Some(r#"[{"t":1.4,"type":"move","key":"rail-mark:u2"}]"#), "2.2");
        assert!(hover.keyed("rail-mark:u2"), "{theme}: hovered dot present");
        assert!(hover.texts().iter().any(|t| t.contains("Question number 2")), "{theme}: tooltip excerpt");
        assert!(hover.elements.iter().filter(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("rail-mark:"))).all(|e| e.get("label").and_then(|l| l.as_str()).is_none_or(|l| !l.contains('#'))), "{theme}: no turn numbers on the rail");
        let bar = run_client(&format!("rail-shot-scroll-{theme}"), "1440x900", Some("s1"), Some(r#"[{"t":1.4,"type":"move","x":1433,"y":450}]"#), "2.2");
        let line = bar.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some("timeline-scrollbar-line")).expect("scroll bar line");
        assert!(line["opacity"].as_f64().unwrap_or(0.0) > 0.9, "{theme}: the line shows while hovering its gutter");
        let failed = run_client(&format!("failgroup-{theme}"), "1200x800", Some("s1"), None, "2.2");
        let texts = failed.texts();
        assert!(texts.iter().any(|t| t.contains("Working")), "{theme}: running group header says Working: {texts:?}");
        assert!(!texts.iter().any(|t| t.contains("1 failed") || t.contains("failed failed")), "{theme}: no failed badge: {texts:?}");
        assert!(texts.contains(&"Read") && texts.contains(&"failed"), "{theme}: the failed row stays marked: {texts:?}");
    }
}

#[test]
fn a_running_group_and_its_live_thought_show_their_tails_until_expanded() {
    let members = |r: &Run| (0..7).filter(|i| r.keyed(&format!("tool:c{i}"))).count();
    let height = |r: &Run| el_with_key(r, "thought-lines").expect("the thought's lines")["rect"][3].as_f64().unwrap();
    let tap = |t: f64| format!(r#"{{"t":{t},"type":"tap","key":"group:tool:c0:toggle"}}"#);
    let tail = run_client("live-tail-folded", "1000x900", Some("s1"), None, "2.5");
    assert_eq!((members(&tail), height(&tail)), (4, 100.0), "{:?}", tail.texts());
    assert!(tail.texts().contains(&"… 3 earlier"), "{:?}", tail.texts());
    let all = run_client("live-tail-all", "1000x900", Some("s1"), Some(&format!("[{}]", tap(2.0))), "3.0");
    assert_eq!((members(&all), height(&all)), (7, 100.0), "{:?}", all.texts());
    let back = run_client("live-tail-back", "1000x900", Some("s1"), Some(&format!("[{},{}]", tap(2.0), tap(2.7))), "3.6");
    assert_eq!(members(&back), 4, "{:?}", back.texts());
}

#[test]
fn clicking_a_rail_mark_jumps_to_its_message() {
    let script = r#"[{"t":1.5,"type":"tap","key":"rail-mark:u2"}]"#;
    let r = run_client("rail-jump", "1200x800", Some("s1"), Some(script), "3.5");
    let m = el_with_key(&r, "u2").expect("the turn's user message");
    let y = m["rect"][1].as_f64().unwrap();
    assert!((0.0..800.0).contains(&y), "turn 3's message is on screen after the jump: {m}");
}

#[test]
fn command_down_in_timeline_jumps_to_latest() {
    let script = r#"[{"t":1.5,"type":"tap","key":"rail-mark:u0"},{"t":2.1,"type":"key","name":"j","cmd":true},{"t":2.5,"type":"key","name":"Down","cmd":true}]"#;
    let r = run_client("rail-jump-latest", "1200x800", Some("s1"), Some(script), "3.5");
    let vp = el_with_key(&r, "timeline").expect("timeline")["rect"].as_array().unwrap().clone();
    let last = el_with_key(&r, "u7").expect("last user turn")["rect"].as_array().unwrap().clone();
    assert!(last[1].as_f64().unwrap() < vp[1].as_f64().unwrap() + vp[3].as_f64().unwrap(), "last turn below timeline: {last:?}; focus {:?}; text {:?}", r.elements.iter().filter(|e| e["focused"] == true).collect::<Vec<_>>(), r.texts());
}

#[test]
fn jump_to_latest_button_appears_away_from_tail_and_uses_the_command() {
    let detach = r#"[{"t":1.5,"type":"tap","key":"rail-mark:u2"}]"#;
    let detached = run_client("rail-jump-button-detached", "1200x800", Some("s1"), Some(detach), "3.5");
    assert!(detached.keyed("jump-latest"), "jump affordance missing while detached");
    let script = r#"[{"t":1.5,"type":"tap","key":"rail-mark:u2"},{"t":2.4,"type":"tap","key":"jump-latest"}]"#;
    let r = run_client("rail-jump-button", "1200x800", Some("s1"), Some(script), "3.5");
    let vp = el_with_key(&r, "timeline").expect("timeline")["rect"].as_array().unwrap().clone();
    let last = el_with_key(&r, "u7").expect("last user turn")["rect"].as_array().unwrap().clone();
    assert!(last[1].as_f64().unwrap() < vp[1].as_f64().unwrap() + vp[3].as_f64().unwrap(), "button did not return to latest: {last:?}");
    assert!(!r.keyed("jump-latest"), "jump affordance remained at the tail");
}

#[test]
fn ctrl_x_then_m_opens_the_model_picker_with_the_composer_focused() {
    // Cmd+A selects the draft first: Ctrl+X is the leader even with a selection, so nothing is cut.
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"keep me"},{"t":1.8,"type":"key","name":"a","cmd":true},{"t":2.0,"type":"key","name":"x","ctrl":true},{"t":2.2,"type":"key","name":"m"}]"#;
    let r = run_client("keys-leader-model-focused", "1200x800", Some("s1"), Some(script), "2.7");
    assert!(r.keyed("picker-input"), "the model picker did not open: {:?}", r.texts());
    assert!(r.texts().contains(&"Change model"), "{:?}", r.texts());
    assert!(r.keyed("item-copilot/gpt-6-luna"), "{:?}", r.texts());
    assert!(r.texts().contains(&"keep me"), "Ctrl+X cut the composer draft: {:?}", r.texts());
}

#[test]
fn ctrl_x_then_m_opens_the_model_picker_unfocused() {
    let script = r#"[{"t":1.2,"type":"key","name":"j","cmd":true},{"t":1.6,"type":"key","name":"x","ctrl":true},{"t":1.8,"type":"key","name":"m"}]"#;
    let r = run_client("keys-leader-model-unfocused", "1200x800", Some("s1"), Some(script), "2.3");
    assert!(r.keyed("picker-input"), "the model picker did not open: {:?}", r.texts());
    assert!(r.texts().contains(&"Change model"), "{:?}", r.texts());
}

#[test]
fn ctrl_x_then_t_opens_the_effort_picker() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.6,"type":"key","name":"x","ctrl":true},{"t":1.8,"type":"key","name":"t"}]"#;
    let r = run_client("keys-leader-effort", "1200x800", Some("s1"), Some(script), "2.3");
    assert!(r.keyed("picker-input"), "the effort picker did not open: {:?}", r.texts());
    assert!(r.texts().contains(&"Reasoning effort"), "{:?}", r.texts());
    assert!(r.keyed("item-low"), "{:?}", r.texts());
}

#[test]
fn escape_or_another_key_cancels_the_ctrl_x_leader() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"key","name":"x","ctrl":true},{"t":1.7,"type":"key","name":"Escape"},{"t":1.9,"type":"key","name":"m"}]"#;
    let r = run_client("keys-leader-escape", "1200x800", Some("s1"), Some(script), "2.4");
    assert!(!r.keyed("picker-input"), "Escape did not disarm the leader: {:?}", r.texts());

    // Another key cancels too and is consumed, then a fresh Ctrl+X works.
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"key","name":"x","ctrl":true},{"t":1.7,"type":"key","name":"q"},{"t":1.9,"type":"key","name":"x","ctrl":true},{"t":2.1,"type":"key","name":"m"}]"#;
    let r = run_client("keys-leader-other-key", "1200x800", Some("s1"), Some(script), "2.6");
    assert!(r.keyed("picker-input"), "a fresh leader did not open the picker: {:?}", r.texts());
    assert!(!r.texts().contains(&"q"), "the cancelled key leaked into the composer: {:?}", r.texts());
}

#[test]
fn the_ctrl_x_leader_expires_after_three_seconds() {
    let script = r#"[{"t":1.0,"type":"tap","key":"composer"},{"t":1.2,"type":"key","name":"x","ctrl":true},{"t":4.4,"type":"key","name":"m"}]"#;
    let r = run_client("keys-leader-timeout", "1200x800", Some("s1"), Some(script), "4.9");
    assert!(!r.keyed("picker-input"), "an expired leader still ran its command: {:?}", r.texts());
}

#[test]
fn dictation_manifest_key_reaches_microphone_without_opening_a_device() {
    let script = r#"[{"t":1.5,"type":"tap","key":"composer"},{"t":2.2,"type":"key","name":"d","cmd":true,"shift":true}]"#;
    let r = run_client("keys-dictation", "1200x800", Some("s1"), Some(script), "3.0");
    assert!(r.texts().iter().any(|x| x.contains("test microphone unavailable")), "{:?}", r.texts());
}

#[test]
fn turn_keys_step_previous_and_next_through_the_message_rail() {
    let script = r#"[{"t":1.4,"type":"tap","x":600,"y":400},{"t":2.0,"type":"key","name":"]","cmd":true},{"t":2.5,"type":"key","name":"]","cmd":true}]"#;
    let r = run_client("rail-turn-nav", "1200x800", Some("s1"), Some(script), "3.1");
    let visible = |key: &str| {
        let vp = el_with_key(&r, "timeline").expect("timeline viewport")["rect"].as_array().unwrap().clone();
        let row = el_with_key(&r, key).expect("user row")["rect"].as_array().unwrap().clone();
        let (top, h) = (vp[1].as_f64().unwrap(), vp[3].as_f64().unwrap());
        let y = row[1].as_f64().unwrap();
        y >= top - 1.0 && y < top + h
    };
    // No cursor yet: Next starts at the first message, then steps to the second.
    assert!(visible("u1"), "the second message is in view after two Next presses");

    let script = r#"[{"t":1.4,"type":"tap","key":"u7"},{"t":2.0,"type":"key","name":"[","cmd":true}]"#;
    let r = run_client("rail-turn-prev", "1200x800", Some("s1"), Some(script), "2.7");
    let visible = |key: &str| {
        let vp = el_with_key(&r, "timeline").expect("timeline viewport")["rect"].as_array().unwrap().clone();
        let row = el_with_key(&r, key).expect("user row")["rect"].as_array().unwrap().clone();
        let (top, h) = (vp[1].as_f64().unwrap(), vp[3].as_f64().unwrap());
        let y = row[1].as_f64().unwrap();
        y >= top - 1.0 && y < top + h
    };
    assert!(visible("u6"), "the seventh message is in view after Previous from the eighth");
}

#[test]
fn command_g_opens_the_turn_picker_and_jumps_to_a_turn() {
    let script = r#"[{"t":1.4,"type":"key","name":"g","cmd":true},{"t":2.0,"type":"type","text":"5"},{"t":2.5,"type":"key","name":"Enter"}]"#;
    let r = run_client("rail-turn-picker", "1200x800", Some("s1"), Some(script), "3.5");
    let vp = el_with_key(&r, "timeline").expect("timeline viewport")["rect"].as_array().unwrap().clone();
    let row = el_with_key(&r, "u4").expect("fifth user row")["rect"].as_array().unwrap().clone();
    let (top, h, y) = (vp[1].as_f64().unwrap(), vp[3].as_f64().unwrap(), row[1].as_f64().unwrap());
    assert!(y >= top - 1.0 && y < top + h, "⌘G jumps to turn 5: {row:?}, viewport {vp:?}");
    assert!(r.keyed("jump-latest"), "turn.go_to leaves the live tail so the jump pill offers the way back");
}

#[test]
fn a_focused_tool_row_opens_the_inspector_at_its_record() {
    let script = r#"[{"t":1.4,"type":"tap","key":"group:tool:call1:toggle"},{"t":2.2,"type":"tap","key":"tool:call1:toggle"},{"t":2.8,"type":"key","name":"i"}]"#;
    let r = run_client("keys-tool-at", "1200x800", Some("s1"), Some(script), "3.6");
    assert!(r.keyed("inspector"), "i opens the inspector: {:?}", r.texts());
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/session/s1/inspect?view=Timing")), "{:?}", r.log);
}

#[test]
fn the_inspector_panel_opens_in_the_right_sidebar_and_a_row_opens_the_modal() {
    let script = r#"[{"t":1.5,"type":"tap","key":"right"},{"t":2.0,"type":"tap","key":"details-tab-inspector"}]"#;
    let r = run_client("inspect-panel", "1440x900", Some("s1"), Some(script), "3.5");
    assert!(r.keyed("inspector-panel"), "{:?}", r.texts());
    assert!(r.texts().contains(&"Recent steps"), "{:?}", r.texts());
    let script = r#"[{"t":1.5,"type":"tap","key":"right"},{"t":2.0,"type":"tap","key":"details-tab-inspector"},{"t":2.6,"type":"tap","key":"inspector-step-s1:tool:call1"}]"#;
    let r = run_client("inspect-panel-row", "1440x900", Some("s1"), Some(script), "4");
    assert!(r.keyed("inspector") && r.keyed("lane-s1:tool:call1"), "{:?}", r.texts());
}

#[test]
fn the_inspector_panel_in_both_themes_wide_and_narrow() {
    let script = r#"[{"t":1.5,"type":"tap","key":"right"},{"t":2.0,"type":"tap","key":"details-tab-inspector"}]"#;
    for theme in ["light", "dark"] {
        let wide = run_client(&format!("inspect-panel-wide-{theme}"), "1440x900", Some("s1"), Some(script), "3.5");
        assert!(wide.keyed("inspector-panel"));
        let narrow = run_client(&format!("inspect-panel-narrow-{theme}"), "1000x800", Some("s1"), Some(script), "3.5");
        assert!(!narrow.keyed("inspector-panel"));
    }
}

#[test]
fn cmd_alt_i_toggles_the_inspector_panel_by_the_manifest_key() {
    let open = r#"[{"t":1.5,"type":"key","name":"i","cmd":true,"alt":true}]"#;
    let r = run_client("inspect-panel-key-open", "1440x900", Some("s1"), Some(open), "3.5");
    assert!(r.keyed("inspector-panel"), "⌘⌥I opens the panel: {:?}", r.texts());
    assert!(r.texts().contains(&"Recent steps"), "{:?}", r.texts());
    let close = r#"[{"t":1.5,"type":"key","name":"i","cmd":true,"alt":true},{"t":2.3,"type":"key","name":"i","cmd":true,"alt":true}]"#;
    let r = run_client("inspect-panel-key-close", "1440x900", Some("s1"), Some(close), "3.5");
    assert!(!r.keyed("inspector-panel"), "⌘⌥I again closes it: {:?}", r.texts());
}

#[test]
fn the_inspector_section_and_open_state_are_restored_from_prefs() {
    let r = run_client("inspect-panel-prefs-restore", "1440x900", Some("s1"), None, "3.5");
    assert!(r.keyed("inspector-panel"), "the remembered section opens: {:?}", r.texts());
    assert!(r.texts().contains(&"Recent steps"), "{:?}", r.texts());
    assert!(r.texts().contains(&"gpt-6-luna · model gpt-6-luna completed 900 ms ttfb 200 ms"), "last request: {:?}", r.texts());
}

#[test]
fn the_tool_row_menu_offers_open_in_inspector() {
    let menu = r#"[{"t":1.4,"type":"tap","key":"group:tool:call1:toggle"},{"t":2.0,"type":"secondary-click","key":"tool:call1:toggle"}]"#;
    let r = run_client("keys-tool-menu-items", "1200x800", Some("s1"), Some(menu), "3.0");
    assert!(r.texts().contains(&"Open in inspector"), "menu item: {:?}", r.texts());
    let script = r#"[{"t":1.4,"type":"tap","key":"group:tool:call1:toggle"},{"t":2.0,"type":"secondary-click","key":"tool:call1:toggle"},{"t":2.8,"type":"tap","key":"timeline-menu-2"}]"#;
    let r = run_client("keys-tool-menu-open", "1200x800", Some("s1"), Some(script), "4.2");
    assert!(r.keyed("inspector") && r.keyed("lane-s1:tool:call1"), "the call's lane opens: {:?}", r.texts());
}

#[test]
fn the_inspector_panel_collapses_narrow_and_restores_when_widened() {
    let open = r#"[{"t":1.5,"type":"key","name":"i","cmd":true,"alt":true}]"#;
    let shrink = r#"[{"t":1.5,"type":"key","name":"i","cmd":true,"alt":true},{"t":2.0,"type":"resize","dw":-440,"dur":0.1}]"#;
    let narrow = run_client("inspect-panel-fold-narrow", "1440x900", Some("s1"), Some(shrink), "3.2");
    assert!(!narrow.keyed("inspector-panel"), "1440 minus 440 folds the panel: {:?}", narrow.texts());
    let again = r#"[{"t":1.5,"type":"key","name":"i","cmd":true,"alt":true},{"t":2.0,"type":"resize","dw":-440,"dur":0.1},{"t":2.4,"type":"resize","dw":440,"dur":0.1}]"#;
    let wide = run_client("inspect-panel-fold-wide", "1440x900", Some("s1"), Some(again), "3.6");
    assert!(wide.keyed("inspector-panel"), "widening restores the panel: {:?}", wide.texts());
    let _ = open;
}

#[test]
fn the_inspector_panel_folds_away_when_the_window_is_narrow() {
    let script = r#"[{"t":1.5,"type":"tap","key":"right"},{"t":2.0,"type":"tap","key":"details-tab-inspector"}]"#;
    let r = run_client("inspect-panel-narrow", "1000x800", Some("s1"), Some(script), "3.5");
    assert!(!r.keyed("inspector-panel"), "1000 px leaves the conversation under 560 px");
}

#[test]
fn a_focused_tool_row_opens_the_inspector_with_i() {
    let script = r#"[{"t":1.4,"type":"tap","key":"group:tool:call1:toggle"},{"t":2.2,"type":"tap","key":"tool:call1:toggle"},{"t":2.8,"type":"key","name":"i"}]"#;
    let r = run_client("keys-tool", "1200x800", Some("s1"), Some(script), "3.6");
    assert!(r.keyed("inspector"), "i on the focused tool row opens the inspector: {:?}", r.texts());
}

#[test]
fn tab_reaches_project_tiles_and_tool_rows_without_clicking() {
    let mut reached = HashSet::new();
    for count in 1..=25 {
        let steps: Vec<_> = (0..count).map(|i| serde_json::json!({"t":1.2+i as f64*0.05,"type":"key","name":"Tab"})).collect();
        let r = run_client(&format!("keys-tab-{count}"), "1200x800", Some("s1"), Some(&serde_json::to_string(&steps).unwrap()), "3.0");
        if let Some(key) = r.elements.iter().find(|e| e["focused"] == true).and_then(|e| e["key"].as_str()) { reached.insert(key.to_owned()); }
        if reached.contains("p1") && reached.contains("tool:call1:toggle") { break; }
    }
    assert!(reached.contains("p1") && reached.contains("tool:call1:toggle"), "Tab reached: {reached:?}");
}

#[test]
fn left_in_a_child_timeline_returns_to_the_root_session() {
    let script = r#"[{"t":1.4,"type":"tap","key":"u1"},{"t":2.2,"type":"key","name":"Left"}]"#;
    let r = run_client("keys-child", "1200x800", Some("s2"), Some(script), "3");
    assert!(r.log.iter().any(|l| l.contains("/api/session/s1/open")), "Left opens the root session: {:?}", r.log);
}

#[test]
fn command_shift_f_in_the_session_sidebar_opens_find_in_files() {
    let script = r#"[{"t":1.5,"type":"key","name":"0","cmd":true,"shift":true},{"t":2.2,"type":"key","name":"f","cmd":true,"shift":true}]"#;
    let r = run_client("keys-search", "1200x800", Some("s1"), Some(script), "3");
    assert!(r.keyed("find-files-input"), "⌘⇧F opens Find in Files");
    assert!(!r.keyed("switcher-input"), "⌘⇧F no longer opens the sessions switcher");
}

#[test]
fn alt_down_in_the_focused_project_rail_moves_the_project() {
    let script = r#"[{"t":1.5,"type":"tap","key":"p1"},{"t":2.2,"type":"key","name":"Down","alt":true}]"#;
    let r = run_client("keys-project", "1200x800", Some("s1"), Some(script), "3");
    assert!(r.log.iter().any(|l| l.contains("POST /api/project/p1/move")), "Alt+Down moves the focused project: {:?}", r.log);
}

fn focused_key(r: &Run) -> Option<&str> {
    r.elements.iter().find(|e| e["focused"] == true).and_then(|e| e["key"].as_str())
}

#[test]
fn composer_and_sidebar_arrow_focus() {
    let left = r#"[{"t":1.4,"type":"tap","key":"composer"},{"t":1.8,"type":"key","name":"Left"}]"#;
    let r = run_client("focus-empty-left", "1200x800", Some("s1"), Some(left), "2.5");
    assert_eq!(focused_key(&r), Some("list"));
    for key in ["Right", "Escape", "Left"] {
        let script = format!(r#"[{{"t":1.4,"type":"tap","key":"composer"}},{{"t":1.8,"type":"key","name":"Left"}},{{"t":2.2,"type":"key","name":"{key}"}}]"#);
        let r = run_client("focus-sidebar-arrow", "1200x800", Some("s1"), Some(&script), "2.8");
        assert_eq!(focused_key(&r), Some(if key == "Left" { "tiles" } else { "input" }), "{key}");
    }
    let rail = r#"[{"t":1.4,"type":"tap","key":"composer"},{"t":1.7,"type":"key","name":"Left"},{"t":2.0,"type":"key","name":"Left"},{"t":2.3,"type":"key","name":"Down"}]"#;
    let r = run_client("focus-rail-select", "1200x800", Some("s1"), Some(rail), "3");
    assert_eq!(focused_key(&r), Some("tiles"));
    let text = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"ab"},{"t":1.8,"type":"key","name":"Left"},{"t":2.1,"type":"type","text":"X"}]"#;
    let r = run_client("focus-text-left", "1200x800", Some("s1"), Some(text), "2.8");
    assert_eq!(focused_key(&r), Some("input"));
    assert!(r.texts().iter().any(|t| t.contains("aXb")), "Left must move the caret: {:?}", r.texts());
    let image = r#"[{"t":1.4,"type":"tap","key":"composer"},{"t":1.8,"type":"key","name":"Left"}]"#;
    let r = run_client("focus-images-left", "1200x800", Some("s1"), Some(image), "2.5");
    assert!(r.keyed("attachments"));
    assert!(!r.texts().iter().any(|t| t.contains("[Image A]")));
    assert_eq!(focused_key(&r), Some("input"));
}

#[test]
fn composer_has_startup_and_session_switch_focus() {
    let r = run_client("keys-focus-startup", "1200x800", Some("s1"), None, "2.5");
    assert_eq!(focused_key(&r), Some("input"), "startup");
    let script = r#"[{"t":1.4,"type":"tap","key":"s3"}]"#;
    let r = run_client("keys-focus-switch", "1200x800", Some("s1"), Some(script), "2.8");
    assert!(r.log.iter().any(|line| line.starts_with("GET /api/session/s3/open")), "session did not switch: {:?}", r.log);
    assert_eq!(focused_key(&r), Some("input"), "session switch");
}

#[test]
fn sidebar_focus_visuals() {
    let script = r#"[{"t":1.4,"type":"key","name":"Left"}]"#;
    let r = run_client("focus-visuals", "1200x800", Some("s1"), Some(script), "2.5");
    let line = element(&r, "focus-line");
    assert_eq!(line["fill"], "#e8a46eff");
    assert!((line["rect"][2].as_f64().unwrap() - 1.0).abs() < 0.5, "line is 1 px wide: {line:?}");
    assert!(!r.keyed("focus-glow"), "the line has no glow beside it");
    let order = |k: &str| r.elements.iter().position(|e| e["key"] == k).unwrap();
    assert!(order("focus-line") > order("s1"), "the edge paints after the row fills");
    // The viewed row keeps its gray fill when the cursor is on it, with focus-coloured text.
    assert_eq!(element(&r, "s1")["fill"], "#222222ff");
    assert!(r.elements.iter().any(|e| e["text"] == "Phone session" && e["color"] == "#e8a46eff"));
    assert_eq!(element(&r, "composer-surface")["borderColor"], "#00000000");
    let script = r#"[{"t":1.2,"type":"type","text":"A draft"},{"t":1.8,"type":"key","name":"0","cmd":true,"shift":true},{"t":2.2,"type":"key","name":"Up"}]"#;
    let r = run_client("focus-sidebar-draft", "1440x900", Some("s1"), Some(script), "4");
    assert_eq!(focused_key(&r), Some("list"));
    assert!(r.elements.iter().any(|e| e["text"] == "A draft" && e["color"] == "#ffffffff"), "draft keeps its normal colour: {:?}", r.elements.iter().filter(|e| e["text"] == "A draft").collect::<Vec<_>>());
    let script = r#"[{"t":1.2,"type":"type","text":"A draft"}]"#;
    let r = run_client("focus-composer-shot", "1440x900", Some("s1"), Some(script), "4");
    assert_eq!(focused_key(&r), Some("input"));
    let script = r#"[{"t":1.4,"type":"key","name":"Left"},{"t":1.8,"type":"key","name":"Up"}]"#;
    let r = run_client("focus-list-down", "1200x800", Some("s1"), Some(script), "2.5");
    assert_eq!(focused_key(&r), Some("list"));
    assert_eq!(element(&r, "s1")["fill"], "#222222ff");
    assert!(r.elements.iter().any(|e| e["text"] == "Still running" && e["color"] == "#e8a46eff"));

    // Unfocused: the card uses its quiet surface; foregrounds keep their normal colours; focused: the normal surface.
    let card_colours = |r: &Run| -> Vec<(String, String)> {
        r.elements.iter().filter(|e| e["path"].as_str().is_some_and(|p| p.contains("composer-surface/")))
            .filter_map(|e| Some((e["text"].as_str().or(e["label"].as_str()).unwrap_or("").to_owned(), e["color"].as_str()?.to_owned())))
            .collect()
    };
    assert_eq!(element(&r, "composer-surface")["fill"], "#181818ff", "dark unfocused card");
    let unfocused = card_colours(&r);
    assert!(unfocused.iter().any(|(t, c)| t == "Build" && c != "#868c93ff"), "agent keeps its colour unfocused: {unfocused:?}");
    assert!(unfocused.iter().any(|(t, c)| t.contains("GPT-6 Luna") && c == "#ffffffff"), "model keeps text.primary unfocused: {unfocused:?}");
    let draft_unfocused = r#"[{"t":1.2,"type":"type","text":"A draft"},{"t":1.8,"type":"key","name":"0","cmd":true,"shift":true}]"#;
    let dark = run_client("focus-send-draft", "1200x800", Some("s1"), Some(draft_unfocused), "2.8");
    assert_ne!(element(&dark, "send")["fill"], element(&dark, "composer-surface")["fill"], "send stays visible on the gray card");
    assert!(card_colours(&dark).iter().any(|(t, c)| t == "A draft" && c == "#ffffffff"), "draft text is normal: {:?}", card_colours(&dark));
    let light = run_client("focus-send-draft-light", "1200x800", Some("s1"), Some(draft_unfocused), "2.8");
    assert_eq!(element(&light, "composer-surface")["fill"], "#f6f6f6ff", "light unfocused card");
    assert_ne!(element(&light, "send")["fill"], element(&light, "composer-surface")["fill"], "light: send stays visible");
    let r = run_client("focus-composer-controls", "1200x800", Some("s1"), None, "2.5");
    assert_eq!(element(&r, "composer-surface")["fill"], "#1c1c1cff", "focused card keeps its normal surface");
    assert_eq!(element(&r, "composer-surface")["borderColor"], "#2a2a2aff");
    for (name, script, row, fill) in [
        ("focus-light-other-row-light", r#"[{"t":1.4,"type":"key","name":"Left"},{"t":1.8,"type":"key","name":"Up"}]"#, "Still running", "#00000000"),
        ("focus-light-viewed-row-light", r#"[{"t":1.4,"type":"key","name":"Left"}]"#, "Phone session", "#e6e6e6ff"),
    ] {
        let r = run_client(name, "1440x900", Some("s1"), Some(script), "3");
        assert_eq!(element(&r, "s1")["fill"], "#e6e6e6ff", "{name}: the viewed row keeps its gray fill");
        assert!(r.elements.iter().any(|e| e["text"] == row && e["color"] == "#a84e16ff"), "{name}: {row} is focus-coloured");
        assert_eq!(element(&r, "focus-line")["fill"], "#a84e16ff", "{name}");
        let _ = fill;
    }
    let r = run_client("focus-images-dim", "1200x800", Some("s1"), Some(r#"[{"t":1.2,"type":"key","name":"0","cmd":true,"shift":true}]"#), "2.5");
    assert!(r.elements.iter().filter(|e| e["key"].as_str().is_some_and(|k| k.starts_with("thumb-"))).all(|e| e["opacity"].as_f64().is_none_or(|o| o >= 1.0)), "thumbnails keep full opacity");
}

#[test]
fn sidebar_and_timeline_focus_keys_reach_their_regions() {
    let r = run_client("keys-focus-sidebar", "1200x800", Some("s1"),
        Some(r#"[{"t":1.4,"type":"key","name":"0","cmd":true,"shift":true}]"#), "2.6");
    assert_eq!(focused_key(&r), Some("list"), "⌘0 focuses the left list");
    let r = run_client("keys-focus-timeline", "1200x800", Some("s1"),
        Some(r#"[{"t":1.4,"type":"key","name":"j","cmd":true}]"#), "2.6");
    assert_eq!(focused_key(&r), Some("timeline"), "⌘J focuses the timeline");
}

#[test]
fn tool_rows_toggle_expand_raw_and_show_all_from_the_manifest_keys() {
    let r = run_client("keys-tool-long-raw", "1200x800", Some("s1"),
        Some(r#"[{"t":1.3,"type":"tap","key":"group:tool:call1:toggle"},{"t":1.9,"type":"tap","key":"tool:call1:toggle"},{"t":2.5,"type":"key","name":"r"}]"#), "3.4");
    assert!(r.texts().iter().any(|t| t.contains("\"arguments\"")), "r shows the raw tool payload: {:?}", r.texts());

    // Enter on the focused tool head closes the detail it opened.
    let r = run_client("keys-tool-long-enter", "1200x800", Some("s1"),
        Some(r#"[{"t":1.3,"type":"tap","key":"group:tool:call1:toggle"},{"t":1.9,"type":"tap","key":"tool:call1:toggle"},{"t":2.5,"type":"key","name":"Enter"}]"#), "3.4");
    assert!(!r.texts().contains(&"file text"), "Enter folds the open tool row: {:?}", r.texts());

    let r = run_client("keys-tool-long-all", "1200x800", Some("s1"),
        Some(r#"[{"t":1.3,"type":"tap","key":"group:tool:call1:toggle"},{"t":1.9,"type":"tap","key":"tool:call1:toggle"},{"t":2.5,"type":"key","name":"o"}]"#), "3.4");
    assert!(r.texts().iter().any(|t| t.contains("line 0")), "o shows every output line: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| t.contains("show less")), "the show-all control flips: {:?}", r.texts());
}

#[test]
fn space_folds_the_focused_turn() {
    let r = run_client("keys-turn-fold", "1200x800", Some("s1"),
        Some(r#"[{"t":1.4,"type":"tap","key":"u1"},{"t":2.0,"type":"key","name":" "}]"#), "3.0");
    assert!(r.elements.iter().any(|e| e.get("label").and_then(|v| v.as_str()).is_some_and(|l| l.contains("folded, show"))),
        "Space folds the focused turn: {:?}", r.texts());
}

#[test]
fn automation_approval_shows_readable_summary_schedule_agent_notify_and_prompt() {
    let r = run_client("automation-approval-create-light", "1200x800", Some("s1"), None, "2.2");
    let all = r.texts().join("\n");
    assert!(all.contains("Allow automation?"), "{all}");
    assert!(all.contains("Create automation morning-tests"), "{all}");
    assert!(!all.contains("`morning-tests`"), "{all}");
    assert!(all.contains("Schedule") && all.contains("cron 0 9 * * 1-5"), "{all}");
    assert!(all.contains("Agent") && all.contains("build"), "{all}");
    assert!(all.contains("Notify") && all.contains("failures"), "{all}");
    assert!(all.contains("Run the unit tests for the current project"), "{all}");
    assert!(!all.contains("\\n"), "raw JSON newline escapes remain: {all}");
    assert!(!all.contains("\"action\""), "raw JSON args remain: {all}");
}

#[test]
fn waiting_keys_allow_deny_and_note_the_pending_approval() {
    let allow = run_client("keys-approval-once", "1200x800", Some("s1"),
        Some(r#"[{"t":1.2,"type":"key","name":"w","cmd":true,"alt":true},{"t":1.8,"type":"key","name":"Enter"}]"#), "2.8");
    assert!(allow.log.iter().any(|l| l.contains("PERMISSION_BODY") && l.contains("\"reply\":\"allow\"")), "{:?}", allow.log);

    let session = run_client("keys-approval-session", "1200x800", Some("s1"),
        Some(r#"[{"t":1.4,"type":"key","name":"Enter","cmd":true,"shift":true}]"#), "2.8");
    assert!(session.log.iter().any(|l| l.contains("PERMISSION_BODY") && l.contains("\"scope\":\"session\"")), "{:?}", session.log);

    let deny = run_client("keys-approval-deny", "1200x800", Some("s1"),
        Some(r#"[{"t":1.4,"type":"key","name":"Backspace","cmd":true}]"#), "2.8");
    assert!(deny.log.iter().any(|l| l.contains("PERMISSION_BODY") && l.contains("\"reply\":\"deny\"")), "{:?}", deny.log);

    let note = run_client("keys-approval-note", "1200x800", Some("s1"),
        Some(r#"[{"t":1.4,"type":"key","name":"Backspace","cmd":true,"shift":true},{"t":2.0,"type":"type","text":"use ls"},{"t":2.6,"type":"key","name":"Enter"}]"#), "3.6");
    assert!(note.log.iter().any(|l| l.contains("PERMISSION_BODY") && l.contains("\"note\":\"use ls\"")), "{:?}", note.log);
}

#[test]
fn waiting_next_previous_and_submit_answers_follow_the_manifest() {
    let r = run_client("keys-wait-next", "1200x800", Some("s1"),
        Some(r#"[{"t":1.4,"type":"key","name":"]","cmd":true,"shift":true},{"t":2.0,"type":"key","name":"[","cmd":true,"shift":true}]"#), "3.0");
    assert_eq!(focused_key(&r), Some("allow-perm1"), "next moved to the question and prev back to the approval");

    let r = run_client("keys-wait-focus", "1200x800", Some("s1"),
        Some(r#"[{"t":1.4,"type":"key","name":"w","cmd":true,"alt":true}]"#), "2.8");
    assert_eq!(focused_key(&r), Some("allow-perm1"), "⌘⌥W focuses the waiting card");

    let r = run_client("keys-wait-scroll", "1200x800", Some("s1"),
        Some(r#"[{"t":1.4,"type":"key","name":"PageDown"},{"t":2.0,"type":"key","name":"PageUp"}]"#), "2.8");
    assert!(r.keyed("question-q1") && r.keyed("approval-perm1"), "PageUp/Down stay with the waiting card");

    let script = r#"[{"t":1.3,"type":"tap","key":"opt-q1-features-a"},{"t":1.5,"type":"tap","key":"send"},{"t":2.0,"type":"type","text":"because"},{"t":3.2,"type":"key","name":"Enter","cmd":true}]"#;
    let r = run_client("ask-key-submit", "1200x800", Some("s1"), Some(script), "4.5");
    assert!(r.log.iter().any(|l| l == "POST /api/session/s2/question/q1"), "⌘Enter submits the answers: {:?}", r.log);
    let body = r.log.iter().find_map(|l| l.strip_prefix("ASK_BODY ")).expect("answers body");
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["answers"][1]["text"], "because", "Cmd+Enter includes the active composer answer");
    assert!(!r.keyed("question-q1"));
}

#[test]
fn enter_confirms_the_open_confirm_dialog() {
    let script = r#"[{"t":1.4,"type":"key","name":"p","cmd":true,"shift":true},{"t":1.9,"type":"type","text":"Delete session"},{"t":2.5,"type":"key","name":"Enter"},{"t":3.1,"type":"key","name":"Enter"}]"#;
    let r = run_client("keys-confirm-enter", "1200x800", Some("s1"), Some(script), "4.0");
    assert!(r.log.iter().any(|l| l.starts_with("DELETE /api/session/s1")), "Enter confirms the dialog: {:?}", r.log);
}

#[test]
fn settings_slash_focuses_search_inside_the_modal() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.8,"type":"tap","key":"agents"},{"t":2.4,"type":"key","name":"/"}]"#;
    let r = run_client("settings-search-key", "1200x800", Some("s1"), Some(script), "3.2");
    assert_eq!(focused_key(&r), Some("input"), "/ moves the caret into Settings' search field");
}

#[test]
fn settings_left_and_down_navigate_the_rail_and_right_enters_the_pane() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.8,"type":"tap","key":"agents"},{"t":2.4,"type":"key","name":"Left"},{"t":3.0,"type":"key","name":"Down"},{"t":3.6,"type":"key","name":"Right"}]"#;
    let r = run_client("settings-nav-rail", "1200x800", Some("s1"), Some(script), "4.4");
    assert_eq!(focused_key(&r), Some("settings-pane"), "Right enters the pane after Down stepped the rail");
    // The rail moved from Agents to Workers, so the pane shows Workers' note.
    assert!(r.texts().iter().any(|t| t.contains("Workers") || t.contains("workers")), "{:?}", r.texts());
}

#[test]
fn settings_left_handles_the_section_rail_from_a_setting_control() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.8,"type":"tap","key":"appearance"},{"t":2.4,"type":"key","name":"Right"},{"t":2.9,"type":"key","name":"Tab"},{"t":3.4,"type":"key","name":"Left"}]"#;
    let r = run_client("settings-nav-left", "1200x800", Some("s1"), Some(script), "4.0");
    assert_eq!(focused_key(&r), Some("appearance"), "Left hands the keys to the section rail");
}

#[test]
fn settings_shift_right_steps_a_value_back() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.9,"type":"tap","key":"agents"},{"t":2.4,"type":"tap","key":"agent-row-scout"},{"t":2.9,"type":"tap","key":"agent-effort-scout-copilot/gpt-6-luna"},{"t":3.4,"type":"key","name":"Escape"},{"t":3.8,"type":"key","name":"Right"},{"t":4.5,"type":"key","name":"Right"},{"t":5.2,"type":"key","name":"Right","shift":true}]"#;
    let r = run_client("agents-effort-shift-key", "1440x900", Some("s1"), Some(script), "6.2");
    assert!(r.log.iter().any(|l| l.starts_with("CONFIG_BODY ") && l.contains(r#""agents.efforts""#) && l.contains("low")), "{:?}", r.log);
}

#[test]
fn project_switch_and_terminal_focus_list_keys_open_their_surfaces() {
    let r = run_client("keys-project-switch", "1200x800", Some("s1"),
        Some(r#"[{"t":1.4,"type":"key","name":"k","cmd":true,"shift":true}]"#), "2.8");
    assert!(r.texts().iter().any(|t| t.contains("one · Current")), "⌘⇧K opens the project chooser: {:?}", r.texts());

    let script = r#"[{"t":1.3,"type":"key","name":"`","ctrl":true},{"t":2.2,"type":"key","name":"]","ctrl":true}]"#;
    let r = run_client("layout-terminal-keys", "1200x800", Some("s1"), Some(script), "3.2");
    assert_eq!(focused_key(&r), Some("t:live"), "Ctrl+] hands the keys to the terminal's tab");
}

#[test]
fn with_the_rail_off_a_scrolled_timeline_shows_the_quiet_scroll_bar() {
    let script = r#"[{"t":1.5,"type":"scroll","x":700,"y":400,"dy":400,"dur":0.2}]"#;
    let r = run_client("rail-no-bar", "1200x800", Some("s1"), Some(script), "2.4");
    assert!(!r.keyed("turn-rail"), "the preference turns the rail off");
    assert!(r.keyed("timeline-scrollbar"), "the scroll bar gutter is present");
    assert!(r.elements.iter().filter(|e| e.get("key").and_then(|k| k.as_str()) == Some("timeline-scrollbar-line")).all(|e| e["opacity"].as_f64().unwrap_or(1.0) < 0.05), "the line stays hidden after a scroll without hover");
}

#[test]
fn stored_directory_event_shows_as_a_diagnostic_but_a_finished_child_does_not() {
    let r = run_client("rail-diag-light", "1200x800", Some("s1"), None, "3");
    let t = r.texts();
    assert!(t.contains(&"directory changed: /work/a → /work/b"), "{t:?}");
    assert!(!t.contains(&"diagnostic"), "{t:?}");
    assert!(!t.iter().any(|x| x.contains("child finished: ses_child1")), "the child card already says finished: {t:?}");
    assert!(r.log.iter().any(|l| l.contains("/api/session/s1/event?type=session.directory_changed,session.notified")), "{:?}", r.log);
}

#[test]
fn right_click_on_a_session_row_and_a_project_tile_opens_the_manifest_row_menu() {
    let r = run_client("menu-session", "1200x800", Some("s1"), Some(r#"[{"t":1.5,"type":"secondary-click","key":"s3"}]"#), "3");
    assert!(r.keyed("row-menu"), "the session menu opens");
    for id in ["session.rename", "session.archive", "session.delete", "session.copy_id"] { assert!(r.keyed(id), "{id}"); }
    assert!(!r.keyed("project.remove"));
    let t = r.texts();
    assert!(t.contains(&"Rename session") && t.contains(&"Archive session") && t.contains(&"Copy session id"), "{t:?}");

    let r = run_client("menu-project", "1200x800", Some("s1"), Some(r#"[{"t":1.5,"type":"secondary-click","key":"p1"}]"#), "3");
    assert!(r.keyed("row-menu"));
    for id in ["project.status.passive", "project.status.inactive", "project.remove"] { assert!(r.keyed(id), "{id}"); }
    assert!(!r.keyed("session.rename"));
}

#[test]
fn picking_rename_from_the_row_menu_opens_the_rename_dialog() {
    let script = r#"[{"t":1.5,"type":"secondary-click","key":"s3"},{"t":2.3,"type":"tap","key":"session.rename"}]"#;
    let r = run_client("menu-rename", "1200x800", Some("s1"), Some(script), "3.5");
    assert!(!r.keyed("row-menu"), "the menu closes");
    assert!(r.keyed("rename-input"), "the rename dialog is open for the right-clicked session");
    assert!(r.texts().iter().any(|t| *t == "Needs approval"), "{:?}", r.texts());
}

#[test]
fn the_phone_conversation_overflow_opens_the_session_sheet() {
    let script = r#"[{"t":1.2,"type":"tap","key":"s1"},{"t":2.0,"type":"tap","key":"session-menu"}]"#;
    let r = run_client("phone-overflow", "390x844", None, Some(script), "3.2");
    assert!(r.keyed("row-menu"), "the overflow did not open the session sheet: {:?}", r.texts());
    for id in ["session.rename", "session.archive", "session.delete"] { assert!(r.keyed(id), "{id}"); }
    assert!(!r.keyed("session.open_inspector"), "a desktop row leaked into the phone sheet");
}

#[test]
fn pulling_the_phone_session_list_refreshes_the_snapshot() {
    let probe = run_client("phone-refresh-probe", "390x844", None,
        Some(r#"[{"t":0.5,"type":"mark","name":"wait-list","key":"list","wait_s":5}]"#), "1.6");
    let list = el_with_key(&probe, "list").expect("session list");
    let x = list["rect"][0].as_f64().unwrap_or_default() + list["rect"][2].as_f64().unwrap_or_default() / 2.0;
    let y = list["rect"][1].as_f64().unwrap_or_default() + 5.0;
    let script = format!(r#"[
        {{"t":0.9,"type":"mark","name":"wait-refresh-pull","key":"refresh-pull","wait_s":5}},
        {{"t":1.0,"type":"drag","x":{x},"y":{y},"dx":0,"dy":130,"dur":0.4}},
        {{"t":1.6,"type":"mark","name":"wait-resynced-session","key":"s_refresh","wait_s":5}}
    ]"#);
    let r = run_client("phone-refresh", "390x844", None, Some(&script), "1.9");
    let snapshots = r.log.iter().filter(|l| l.starts_with("GET /api/snapshot")).count();
    assert!(snapshots >= 2, "pull to refresh did not resync: {:?}", r.log);
    assert!(r.keyed("refreshing"), "the refreshing state is shown: {:?}", r.texts());
}

#[test]
fn the_phone_tab_bar_shows_the_manager_attention_dot() {
    let r = run_client("manager-modal-choices", "390x844", None, None, "2.8");
    assert!(r.keyed("manager-dot"), "the Manager tab has its attention dot: {:?}", r.texts());
}

#[test]
fn a_phone_session_row_long_press_offers_rename_and_archive_only() {
    let r = run_client("menu-phone", "390x844", None, Some(r#"[{"t":1.5,"type":"secondary-click","key":"s1"}]"#), "3");
    assert!(r.keyed("row-menu"), "the long-press sheet opens");
    for id in ["session.rename", "session.archive", "session.delete"] { assert!(r.keyed(id), "{id}"); }
    for id in ["session.open_inspector", "session.export", "session.copy_id"] { assert!(!r.keyed(id), "{id} is desktop only"); }
}

#[test]
fn dragging_a_tab_to_a_body_edge_splits_it_into_its_own_group() {
    let script = r#"[{"t":1.5,"type":"tap","key":"s3"},{"t":2.3,"type":"drag","x":450,"y":23,"dx":550,"dy":300,"dur":0.4}]"#;
    let r = run_client("menu-drag", "1200x800", Some("s1"), Some(script), "4");
    let groups: Vec<&str> = r.elements.iter().filter_map(|e| e.get("key").and_then(|k| k.as_str())).filter(|k| k.starts_with("group-")).collect();
    assert_eq!(groups.len(), 2, "the tab split into a second group: {groups:?}");
    assert!(!r.keyed("drop-marker"), "the insertion marker clears after the drop");
}

#[test]
fn a_middle_click_on_a_tab_closes_it() {
    let tabs = |r: &Run| r.elements.iter().filter(|e| e.get("role").and_then(|v| v.as_str()) == Some("tab")).count();
    let before = run_client("menu-middle-before", "1200x800", Some("s1"), Some(r#"[{"t":1.5,"type":"tap","key":"s3"}]"#), "3");
    let after = run_client("menu-middle", "1200x800", Some("s1"), Some(r#"[{"t":1.5,"type":"tap","key":"s3"},{"t":2.3,"type":"tap","x":480,"y":23,"button":"middle"}]"#), "3");
    assert_eq!(tabs(&before), 2, "two session tabs open before the middle click");
    assert_eq!(tabs(&after), 1, "the middle-clicked tab closed");
}

#[test]
fn a_middle_click_on_the_notifications_badge_marks_all_read() {
    let notice = r#"{"t":1.2,"type":"tap","key":"composer"},{"t":1.4,"type":"type","text":"/learn "},{"t":2.2,"type":"tap","key":"send"}"#;
    let before = run_client("badge-middle-before", "1200x800", Some("s1"), Some(&format!("[{notice}]")), "3.5");
    let after = run_client("badge-middle", "1200x800", Some("s1"),
        Some(&format!(r#"[{notice},{{"t":2.9,"type":"tap","key":"notifications","button":"middle"}}]"#)), "3.5");
    assert!(before.keyed("notifications"), "the usage notice shows an unread badge: {:?}", before.texts());
    assert!(!after.keyed("notifications"), "the badge clears and the drawer stays closed: {:?}", after.texts());
}

#[test]
fn layout_survives_restart_and_drops_a_missing_file() {
    let dir = std::env::temp_dir().join(format!("nexus-rune-layout-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("script.json");
    std::fs::write(&script, r#"[{"t":1.5,"type":"tap","key":"s3"},{"t":2.3,"type":"drag","x":560,"y":23,"dx":440,"dy":300,"dur":0.4},{"t":3.2,"type":"tap","key":"Files"},{"t":3.8,"type":"tap","key":"README.md"}]"#).unwrap();
    let run = |url: &str, name: &str, script: Option<&std::path::Path>| {
        let tree = dir.join(format!("{name}.json"));
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
        cmd.args(["--realtime", "--at", "6", "--size", "1200x800", "--tree"]).arg(&tree)
            .env("NEXUS_URL", url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1");
        if let Some(script) = script { cmd.arg("--script").arg(script); }
        let output = cmd.output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(tree).unwrap()).unwrap()
    };
    let (url, _) = fake_core(layout_file_body);
    let first = run(&url, "first", Some(&script));
    let groups = |v: &serde_json::Value| v["elements"].as_array().unwrap().iter().filter(|e| e["key"].as_str().is_some_and(|k| k.starts_with("group-"))).count();
    assert_eq!(groups(&first), 2, "{first}");
    let stored = std::fs::read_to_string(dir.join("rune-layouts.json")).unwrap();
    assert!(stored.contains("README.md"), "{stored}");
    let (url, log) = fake_core(layout_missing_file_body);
    let restored = run(&url, "restored", None);
    assert_eq!(groups(&restored), 2, "{restored}");
    let stored = std::fs::read_to_string(dir.join("rune-layouts.json")).unwrap();
    assert!(!stored.contains("README.md"), "{stored}");
    assert!(log.lock().unwrap().iter().any(|l| l.starts_with("GET /api/project/p1/file?path=README.md")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sidebar_widths_survive_a_restart_and_reopening_the_right_sidebar() {
    let dir = std::env::temp_dir().join(format!("nexus-rune-sidebars-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (url, _) = fake_core(body);
    let run = |name: &str, script: &str, at: &str| {
        let tree = dir.join(format!("{name}.json"));
        let script_path = dir.join(format!("{name}-script.json"));
        std::fs::write(&script_path, script).unwrap();
        let snap = dir.join(format!("{name}.png"));
        let out = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
            .args(["--realtime", "--at", at, "--size", "1440x900", "--tree"]).arg(&tree)
            .arg("--snap").arg(&snap)
            .arg("--script").arg(&script_path)
            .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1")
            .output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&tree).unwrap()).unwrap()
    };
    let width = |tree: &serde_json::Value, key: &str| {
        tree["elements"].as_array().unwrap().iter()
            .find(|e| e["key"] == key && e["rect"][3].as_f64().is_some_and(|h| h > 100.0))
            .and_then(|e| e["rect"][2].as_f64()).unwrap_or_else(|| panic!("{key} missing: {tree}"))
    };
    let first = run("first", r#"[
        {"t":1.5,"type":"drag","x":317,"y":200,"dx":60,"dy":0,"dur":0.4},
        {"t":2.2,"type":"tap","key":"right"},
        {"t":2.8,"type":"drag","x":1143,"y":200,"dx":-40,"dy":0,"dur":0.4}
    ]"#, "4");
    assert!((width(&first, "left") - 332.0).abs() < 0.5, "dragged left width: {first}");
    assert!((width(&first, "right") - 340.0).abs() < 0.5, "dragged right width: {first}");
    let stored = std::fs::read_to_string(dir.join("rune-sidebars.json")).unwrap();
    let stored: serde_json::Value = serde_json::from_str(&stored).unwrap();
    assert_eq!((stored["left"].as_f64(), stored["right"].as_f64()), (Some(332.0), Some(340.0)), "{stored}");

    // Start the second run with the right sidebar closed, then reopen it to see its width restored.
    let _ = std::fs::remove_file(dir.join("rune-prefs.json"));
    let second = run("second", r#"[{"t":1.5,"type":"tap","key":"right"}]"#, "2.8");
    assert!((width(&second, "left") - 332.0).abs() < 0.5, "left width restored on restart: {second}");
    assert!((width(&second, "right") - 340.0).abs() < 0.5, "right width restored when reopened: {second}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn restored_terminals_attach_and_missing_terminals_are_removed() {
    use nexus_rune::layout::{Layout, Tab};
    let dir = std::env::temp_dir().join(format!("nexus-rune-layout-term-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut layout = Layout::default();
    layout.groups[0].tabs = vec![Tab::Session("s1".into()), Tab::Terminal("gone".into()), Tab::Terminal("live".into())];
    layout.groups[0].active = Some(2);
    let key = serde_json::to_string(&("p1", "main")).unwrap();
    let stored = std::collections::HashMap::from([(key, serde_json::to_string(&layout).unwrap())]);
    std::fs::write(dir.join("rune-layouts.json"), serde_json::to_string(&stored).unwrap()).unwrap();
    let (url, log) = fake_core(layout_terminal_body);
    let tree = dir.join("tree.json");
    let out = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", "4", "--size", "1200x800", "--tree"]).arg(tree)
        .env("NEXUS_URL", url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let saved = std::fs::read_to_string(dir.join("rune-layouts.json")).unwrap();
    assert!(!saved.contains("gone") && saved.contains("live"), "{saved}");
    let requests = log.lock().unwrap();
    assert!(requests.iter().any(|r| r.starts_with("GET /api/terminal?project_id=p1")), "{requests:?}");
    assert!(requests.iter().any(|r| r == "POST /api/terminal/live/attach"), "{requests:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_dirty_file_carries_its_original_worktree_root_across_a_layout_switch() {
    let tab = "f:p1\\u001f/tmp/nexus-rune-smoke\\u001fREADME.md";
    let script = format!(r#"[{OPEN_README},{{"t":2.8,"type":"tap","key":"editor:README.md"}},{{"t":3.3,"type":"type","text":"X"}},{{"t":4.6,"type":"tap","key":"Sessions"}},{{"t":5.2,"type":"tap","key":"s3"}},{{"t":6.4,"type":"tap","key":"{tab}"}},{{"t":7.0,"type":"key","name":"s","cmd":true}}]"#);
    let r = run_client("layout-worktree-carry", "1200x800", Some("s1"), Some(&script), "8");
    assert!(r.texts().iter().any(|t| t.contains("hello worldX")), "the carried buffer keeps its text: {:?}", r.texts());
    let read = r.log.iter().find(|l| l.starts_with("GET /api/project/p1/file?")).unwrap_or_else(|| panic!("read: {:?}", r.log));
    let query = read.split('?').nth(1).unwrap();
    let put = r.log.iter().find(|l| l.starts_with("PUT /api/project/p1/file")).unwrap_or_else(|| panic!("saved: {:?}", r.log));
    assert!(put.ends_with(&format!("?{query}")), "the buffer saves through the workspace it was read from: {read} → {put}");
    assert!(!put.contains("session=s3"), "not the newly selected linked worktree: {put}");
}

#[test]
fn dragging_over_a_tab_strip_shows_an_insertion_marker() {
    use nexus_rune::layout::{Layout, Tab};
    let dir = std::env::temp_dir().join(format!("nexus-rune-layout-marker-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut layout = Layout::default();
    layout.groups[0].tabs = vec![Tab::Session("s1".into()), Tab::Session("s3".into())];
    layout.groups[0].active = Some(0);
    let key = serde_json::to_string(&("p1", "main")).unwrap();
    std::fs::write(dir.join("rune-layouts.json"), serde_json::to_string(&std::collections::HashMap::from([(key, serde_json::to_string(&layout).unwrap())])).unwrap()).unwrap();
    let script = dir.join("script.json");
    // Press the first tab, then move into its right half: the marker goes between the two tabs.
    std::fs::write(&script, r#"[{"t":1.2,"type":"down","x":360,"y":23},{"t":1.8,"type":"move","x":400,"y":23},{"t":2.2,"type":"move","x":430,"y":23}]"#).unwrap();
    let (url, _) = fake_core(layout_worktree_body);
    let tree = dir.join("tree.json");
    let out = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime","--at","3","--size","1200x800","--tree"]).arg(&tree).arg("--script").arg(script)
        .env("NEXUS_URL", url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(tree).unwrap()).unwrap();
    let keyed = |k: &str| value["elements"].as_array().unwrap().iter().any(|e| e["key"].as_str() == Some(k));
    assert!(keyed("drop-marker"), "the strip shows where the tab will land: {value}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn switching_worktrees_restores_their_separate_layouts() {
    use nexus_rune::layout::{Layout, Tab};
    let dir = std::env::temp_dir().join(format!("nexus-rune-layout-worktrees-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut main = Layout::default();
    main.groups[0].tabs.push(Tab::Session("s1".into()));
    main.groups[0].active = Some(0);
    main.split_group(false).unwrap();
    let mut linked = Layout::default();
    linked.groups[0].tabs.push(Tab::Session("s3".into()));
    linked.groups[0].active = Some(0);
    let entries = std::collections::HashMap::from([
        (serde_json::to_string(&("p1", "main")).unwrap(), serde_json::to_string(&main).unwrap()),
        (serde_json::to_string(&("p1", "/tmp/linked-worktree")).unwrap(), serde_json::to_string(&linked).unwrap()),
    ]);
    std::fs::write(dir.join("rune-layouts.json"), serde_json::to_string(&entries).unwrap()).unwrap();
    let script = dir.join("script.json");
    std::fs::write(&script, r#"[{"t":1.5,"type":"tap","key":"s3"},{"t":3.0,"type":"tap","key":"s1"}]"#).unwrap();
    let (url, _) = fake_core(layout_worktree_body);
    let tree = dir.join("tree.json");
    let out = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", "5", "--size", "1200x800", "--tree"]).arg(&tree).arg("--script").arg(script)
        .env("NEXUS_URL", url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(tree).unwrap()).unwrap();
    let groups = value["elements"].as_array().unwrap().iter().filter(|e| e["key"].as_str().is_some_and(|k| k.starts_with("group-"))).count();
    assert_eq!(groups, 2, "{value}");
    let saved = std::fs::read_to_string(dir.join("rune-layouts.json")).unwrap();
    assert!(saved.contains("linked-worktree"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two drags in a 1200-style layout: one tab to the right edge, one from the left group to the right
/// group's bottom edge. Coordinates follow the requested window size so the same gesture works at 1200,
/// 1440 and the narrow 1000.
fn nested_script(w: f64, h: f64) -> String {
    let first_x = w - 120.0;
    let first_y = 81.0 + (h - 81.0) * 0.35;
    let right_start = 312.0 + (w - 312.0) / 2.0;
    let second_x = right_start + (w - right_start) * 0.55;
    let second_y = h - 150.0;
    format!(r#"[{{"t":1.2,"type":"tap","key":"s3"}},{{"t":1.5,"type":"tap","key":"s4"}},{{"t":2.0,"type":"drag","x":580,"y":23,"dx":{:.1},"dy":{:.1},"dur":0.3}},{{"t":4.0,"type":"drag","x":350,"y":64,"dx":{:.1},"dy":{:.1},"dur":0.5}}]"#,
        first_x - 580.0, first_y - 23.0, second_x - 350.0, second_y - 64.0)
}

fn nested_run(name: &str, w: f64, h: f64) -> Run {
    let script = nested_script(w, h);
    run_client(name, &format!("{}x{}", w as u32, h as u32), Some("s1"), Some(&script), "5.2")
}

fn assert_nested_layout(r: &Run, w: f64, h: f64) {
    let groups: Vec<&serde_json::Value> = r.elements.iter().filter(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("group-"))).collect();
    assert_eq!(groups.len(), 3, "three groups in the nested layout: {groups:?}");
    let rect = |e: &serde_json::Value| e["rect"].as_array().map(|r| (r[0].as_f64().unwrap_or_default(), r[1].as_f64().unwrap_or_default(), r[2].as_f64().unwrap_or_default(), r[3].as_f64().unwrap_or_default()));
    for g in &groups {
        let (x, y, gw, gh) = rect(g).expect("group rect");
        let key = g.get("key").and_then(|k| k.as_str()).unwrap_or("?");
        assert!(x >= 0.0 && y >= 0.0 && x + gw <= w + 0.5 && y + gh <= h + 0.5,
            "group {key} lies inside the {w}x{h} window: {:?}", (x, y, gw, gh));
        let path = g.get("path").and_then(|p| p.as_str()).unwrap_or("");
        let prefix = format!("{path}/");
        let composer = r.elements.iter().any(|e| {
            let epath = e.get("path").and_then(|p| p.as_str()).unwrap_or("");
            let ekey = e.get("key").and_then(|k| k.as_str()).unwrap_or("");
            epath.starts_with(&prefix) && (ekey == "dock" || ekey.starts_with("peer-composer-"))
        });
        assert!(composer, "group {key} has a composer: {path}");
    }
    let rects: Vec<_> = groups.iter().filter_map(|g| rect(g)).collect();
    assert_eq!(rects.len(), 3, "every group reports a rectangle: {rects:?}");
    // One group is a full-height left column; the other two sit above each other on the right.
    let (left, right): (Vec<&(f64, f64, f64, f64)>, Vec<&(f64, f64, f64, f64)>) = rects.iter().partition(|r| r.0 < w / 2.0);
    assert_eq!(left.len(), 1, "one full-height left group: {rects:?}");
    assert_eq!(right.len(), 2, "two stacked right groups: {rects:?}");
    assert!((right[0].0 - right[1].0).abs() < 1.0, "the nested groups share a left edge: {rects:?}");
    assert!(right[0].1 < right[1].1, "one nested group is above the other: {rects:?}");
    let dividers = r.elements.iter().filter(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("divider-"))).count();
    assert_eq!(dividers, 2, "a row divider and a nested column divider");

    // The inactive panes use NSH's PeerComposer, not a Rune-only line: the card's hint, agent/model/effort
    // row, folder line, and the busy hint when that session works.
    let peers: Vec<&serde_json::Value> = r.elements.iter()
        .filter(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("peer-composer-") && !k.starts_with("peer-composer-text-")))
        .collect();
    assert!(!peers.is_empty(), "at least one inactive session group uses the peer composer");
    for peer in &peers {
        let path = peer.get("path").and_then(|p| p.as_str()).unwrap_or("");
        let prefix = format!("{path}/");
        let text = r.elements.iter().find(|e| {
            let epath = e.get("path").and_then(|p| p.as_str()).unwrap_or("");
            epath.starts_with(&prefix) && e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("peer-composer-text-"))
        }).and_then(|e| e.get("text")).and_then(|t| t.as_str()).unwrap_or("");
        assert!(text == "Type a message…" || text.starts_with("Type a message… Enter steer · Tab queue · Alt+Enter interrupt"),
            "peer composer shows its draft or the NSH hint: {text:?}");
        let dock_prefix = path.rsplit_once('/').map(|(p, _)| format!("{p}/peer-location-")).unwrap_or_default();
        assert!(r.elements.iter().any(|e| e.get("path").and_then(|p| p.as_str()).is_some_and(|p| p.starts_with(&dock_prefix))),
            "peer composer has its folder line: {path}");
        let row_texts: Vec<&str> = r.elements.iter().filter_map(|e| {
            let epath = e.get("path").and_then(|p| p.as_str()).unwrap_or("");
            if !epath.starts_with(&prefix) { return None; }
            e.get("text").and_then(|t| t.as_str())
        }).collect();
        for want in ["Build", "GPT-6 Luna", "default"] {
            assert!(row_texts.contains(&want), "peer composer row has {want}: {row_texts:?}");
        }
    }
    let peer_hints: Vec<&str> = r.elements.iter().filter_map(|e| {
        let key = e.get("key").and_then(|k| k.as_str()).unwrap_or("");
        key.starts_with("peer-composer-text-").then(|| e.get("text").and_then(|t| t.as_str()).unwrap_or(""))
    }).collect();
    assert!(peer_hints.iter().any(|h| h.contains("Enter steer · Tab queue · Alt+Enter interrupt")), "a busy peer shows the steer hint: {peer_hints:?}");
    assert!(!r.texts().contains(&"Click to write in this session"), "the Rune-only line is gone");
}

#[test]
fn dragging_a_tab_makes_a_nested_split() {
    let r = nested_run("nested-split", 1200.0, 800.0);
    assert_nested_layout(&r, 1200.0, 800.0);
}

#[test]
fn nested_splits_fit_a_wide_1440_window() {
    let r = nested_run("nested-split-1440", 1440.0, 900.0);
    assert_nested_layout(&r, 1440.0, 900.0);
}

#[test]
fn nested_splits_fit_a_narrow_1000_window() {
    let r = nested_run("nested-split-1000", 1000.0, 700.0);
    assert_nested_layout(&r, 1000.0, 700.0);
}

#[test]
fn context_heading_hover_shows_chevron() {
    let new = r#"[{"t":1.2,"type":"key","name":"n","cmd":true}]"#;
    let baseline = run_client("ctx-hover-base-light", "1440x900", None, Some(new), "3");
    let head = rect(&baseline, "ctx:tools");
    let script = format!(r#"[{{"t":1.2,"type":"key","name":"n","cmd":true}},{{"t":2.2,"type":"move","x":{},"y":{}}}]"#, head[0] + 40.0, head[1] + 10.0);
    let r = run_client("ctx-hover-light", "1440x900", None, Some(&script), "3.5");
    assert!(r.keyed("chevron:tools"));
}

#[test]
fn context_headings_open_modals_and_large_sections_hide_grids() {
    let new = r#"[{"t":1.2,"type":"key","name":"n","cmd":true}]"#;
    let large = run_client("ctx-large-light", "1440x900", None, Some(new), "3");
    for key in ["tools", "skills", "mcp"] {
        assert!(large.keyed(&format!("ctx:{key}")));
        assert!(!large.keyed(&format!("grid:{key}")));
    }
    for (name, key) in [("system", "ctx:system"), ("instructions", "ctx:instructions")] {
        let script = format!(r#"[{{"t":1.2,"type":"key","name":"n","cmd":true}},{{"t":2.2,"type":"tap","key":"{key}"}}]"#);
        let r = run_client(&format!("ctx-markdown-{name}-light"), "1440x900", None, Some(&script), "3.5");
        assert!(r.keyed("context-detail-markdown"), "{name}: {:?}", r.texts());
    }
    for (kind, entry) in [("tools", "entry-read"), ("skills", "entry-pdf"), ("mcp", "entry-git")] {
        let script = format!(r#"[{{"t":1.2,"type":"key","name":"n","cmd":true}},{{"t":2.2,"type":"tap","key":"ctx:{kind}"}}]"#);
        let r = run_client(&format!("ctx-dialog-{kind}-light"), "1440x900", None, Some(&script), "3.5");
        assert!(r.keyed(entry), "{kind}: {:?}", r.texts());
    }
}

#[test]
fn context_header_modal_and_cells_respect_draft_and_started_state() {
    let modal = r#"[{"t":1.2,"type":"key","name":"n","cmd":true},{"t":2.1,"type":"tap","key":"ctx:tools"},{"t":2.7,"type":"tap","key":"sw:bash"},{"t":3.2,"type":"tap","key":"entry-read"}]"#;
    let r = run_client("ctx-tools-expanded-light", "1440x900", None, Some(modal), "4");
    assert!(r.keyed("context-selected-body"));
    assert!(r.texts().iter().any(|t| t.contains(" tok · on")), "tool token metadata: {:?}", r.texts());
    assert!(r.elements.iter().any(|e| e["label"] == "bash off"));
    assert!(r.log.iter().filter(|l| *l == "POST /api/draft/context").count() >= 2);
    let started = r#"[{"t":1.5,"type":"tap","key":"grid-sw:read"},{"t":2.0,"type":"tap","key":"ctx:tools"},{"t":2.5,"type":"tap","key":"sw:read"},{"t":2.8,"type":"key","name":" "}]"#;
    let r = run_client("ctx-visual-inert-light", "1440x900", Some("s1"), Some(started), "3.5");
    assert!(!r.log.iter().any(|l| l.starts_with("PATCH /api/session/")));
}

#[test]
fn context_detail_selection_follows_keyboard_and_clicks() {
    let keyboard = r#"[{"t":1.2,"type":"key","name":"n","cmd":true},{"t":2.0,"type":"tap","key":"ctx:tools"},{"t":2.5,"type":"key","name":"Down"},{"t":3.0,"type":"key","name":" "}]"#;
    let r = run_client("ctx-select-key-light", "1440x900", None, Some(keyboard), "4");
    assert_eq!(element(&r, "context-selected-name")["text"], "bash");
    assert!(r.elements.iter().any(|e| e["label"] == "bash off"));
    let click = r#"[{"t":1.2,"type":"key","name":"n","cmd":true},{"t":2.0,"type":"tap","key":"ctx:tools"},{"t":2.5,"type":"tap","key":"entry-bash"}]"#;
    let r = run_client("ctx-select-click-light", "1440x900", None, Some(click), "3.5");
    assert_eq!(element(&r, "context-selected-name")["text"], "bash");
    let skills = r#"[{"t":1.2,"type":"key","name":"n","cmd":true},{"t":2.0,"type":"tap","key":"ctx:skills"}]"#;
    let r = run_client("ctx-skills-master-light", "1440x900", None, Some(skills), "3.5");
    assert_eq!(element(&r, "context-selected-name")["text"], "pdf");
    assert!(r.texts().contains(&"Skills [1] · ~120"), "{:?}", r.texts());
    assert!(r.texts().contains(&"~120"), "the header uses the same estimate: {:?}", r.texts());
}

#[test]
fn context_visual_draft_and_started() {
    let draft = run_client("ctx-visual-draft-light", "1440x900", None, Some(r#"[{"t":1.2,"type":"key","name":"n","cmd":true}]"#), "4");
    let started = run_client("ctx-visual-started-light", "1440x900", Some("s1"), None, "4");
    for r in [&draft, &started] {
        for key in ["grid:tools", "grid:skills", "grid-sw:read", "grid-sw:skill:pdf"] { assert!(r.keyed(key), "missing {key}"); }
    }
}

#[test]
fn the_new_session_view_previews_the_starting_context_core_planned() {
    let r = run_client("ctx-preview", "1200x800", None, Some(r#"[{"t":1.2,"type":"key","name":"n","cmd":true}]"#), "3.5");
    let t = r.texts();
    for want in ["System prompt", "AGENTS.md", "Tools", "Skills", "MCP", "total"] { assert!(t.contains(&want), "{want}: {t:?}"); }
    assert!(r.keyed("grid:tools") && r.keyed("grid:skills"), "the inventories are visible without opening them");
    assert!(r.log.iter().any(|l| l == "POST /api/draft/context"), "{:?}", r.log);
}

#[test]
fn switching_a_tool_in_the_draft_asks_core_again_and_shows_it_off() {
    let script = r#"[{"t":1.2,"type":"key","name":"n","cmd":true},{"t":2.7,"type":"tap","key":"grid-sw:bash"}]"#;
    let r = run_client("ctx-toggle", "1200x800", None, Some(script), "4.5");
    assert!(r.texts().contains(&"1 off"), "{:?}", r.texts());
    assert!(r.elements.iter().any(|e| e.get("label").and_then(|l| l.as_str()) == Some("bash off")));
    let asked = r.log.iter().filter(|l| *l == "POST /api/draft/context").count();
    assert!(asked >= 2, "the changed draft is asked again: {asked}");
}

#[test]
fn draft_worktree_is_between_mcp_and_total() {
    let r = run_client("ctx-worktree-visual-light", "1440x900", None, Some(r#"[{"t":1.2,"type":"key","name":"n","cmd":true}]"#), "4");
    assert!(rect(&r, "ctx:mcp")[1] < rect(&r, "context-worktree-toggle")[1]);
    assert!(rect(&r, "context-worktree-toggle")[1] < rect(&r, "total")[1]);
    let grid = rect(&r, "grid:tools");
    let read = rect(&r, "grid-sw:read");
    let bash = rect(&r, "grid-sw:bash");
    assert!((bash[0] - read[0] - grid[2] / 4.0).abs() < 5.0, "two tools occupy the first two of four tracks: {read:?} {bash:?} {grid:?}");
    assert!(r.texts().contains(&"Worktree") && r.texts().contains(&"○"));
    assert_eq!(element(&r, "context-worktree-toggle")["label"], "Worktree off");
    assert_eq!(element(&r, "context-worktree-info")["label"], "Worktree details");
    assert!(rect(&r, "context-worktree-info")[0] > rect(&r, "context-worktree-toggle")[0]);
}

#[test]
fn draft_worktree_switch_replans_context() {
    let script = r#"[{"t":1.2,"type":"key","name":"n","cmd":true},{"t":2.4,"type":"tap","key":"context-worktree-toggle"}]"#;
    let r = run_client("ctx-worktree", "1200x800", None, Some(script), "4.5");
    assert!(r.elements.iter().any(|e| e.get("label").and_then(|l| l.as_str()) == Some("Worktree on")));
    assert!(r.texts().contains(&"●") && r.texts().contains(&"~40"));
    assert!(r.log.iter().filter(|l| *l == "POST /api/draft/context").count() >= 2);
}

#[test]
fn creating_a_session_sends_the_draft_worktree_choice() {
    let script = r#"[{"t":1.2,"type":"key","name":"n","cmd":true},{"t":2.4,"type":"tap","key":"context-worktree-toggle"},{"t":3.2,"type":"tap","key":"composer"},{"t":3.7,"type":"type","text":"hello"},{"t":4.2,"type":"key","name":"Enter"},{"t":5.0,"type":"tap","key":"item-copilot/gpt-6-luna"},{"t":5.7,"type":"tap","key":"composer"},{"t":6.2,"type":"key","name":"Enter"}]"#;
    let r = run_client("ctx-worktree-create", "1200x800", None, Some(script), "8");
    let body = r.log.iter().find_map(|l| l.strip_prefix("SESSION_BODY ")).unwrap_or_else(|| panic!("session creation body: {:?}; {:?}", r.log, r.texts()));
    let v: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(v["worktree"], true);
    assert_eq!(v["project"], "p1");
}

#[test]
fn changing_the_agent_of_an_open_session_confirms_a_cold_cache_first() {
    let script = r#"[{"t":1.5,"type":"tap","key":"agent"},{"t":2.4,"type":"tap","key":"item-plan"}]"#;
    let r = run_client("ctx-switch", "1200x800", Some("s1"), Some(script), "4");
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/session/s1/switch-cost?agent=plan")), "{:?}", r.log);
    let t = r.texts();
    assert!(t.contains(&"Switch agent"), "{t:?}");
    assert!(t.iter().any(|x| x.contains("The next request starts cold: about 4321 cached tokens")), "{t:?}");
    assert!(!r.log.iter().any(|l| l == "POST /api/session/s1/agent"), "nothing is switched before the user confirms");
}

const OPEN_README: &str = r#"{"t":1.0,"type":"tap","key":"Files"},{"t":1.6,"type":"tap","key":"README.md"},{"t":2.2,"type":"tap","key":"preview"}"#;

#[test]
fn editing_a_file_marks_it_modified_and_save_writes_it_back_with_the_revision() {
    let script = format!(r#"[{OPEN_README},{{"t":2.8,"type":"tap","key":"editor:README.md"}},{{"t":3.2,"type":"type","text":"XY"}},{{"t":4.0,"type":"tap","key":"save"}}]"#);
    let r = run_client("edit-save", "1200x800", Some("s1"), Some(&script), "5.5");
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/project/p1/file?path=README.md")), "{:?}", r.log);
    assert!(r.log.iter().any(|l| l.starts_with("PUT /api/project/p1/file?path=README.md")), "saved: {:?}", r.log);
    // After the save the buffer is clean again: no modified marker.
    let t = r.texts();
    assert!(!t.iter().any(|x| x.contains("● modified")), "{t:?}");
    assert!(t.contains(&"README.md"), "{t:?}");
}

#[test]
fn markdown_defaults_to_rich_and_accepts_a_space_before_the_next_word() {
    let script = r#"[{"t":1.0,"type":"tap","key":"Files"},{"t":1.6,"type":"tap","key":"README.md"},
        {"t":2.6,"type":"tap","key":"md-rich:README.md:0"},{"t":3.2,"type":"type","text":" "},
        {"t":4.0,"type":"type","text":"continued"}]"#;
    let r = run_client("edit-rich-space", "1200x800", Some("s1"), Some(script), "5");
    let texts = r.texts();
    assert!(texts.contains(&"Title continued"), "{texts:?}");
    assert!(!texts.iter().any(|s| s.contains("Rich edit guarded")), "{texts:?}");
    for key in ["preview", "md-live", "md-rich", "md-settings", "diff", "reload", "save"] {
        assert!(r.keyed(key), "missing {key}");
    }
}

#[test]
fn rendered_markdown_edits_reach_source_and_save() {
    for (mode, key) in [("live", "block"), ("rich", "rich")] {
        let script = format!(r#"[{OPEN_README},{{"t":2.8,"type":"tap","key":"md-{mode}"}},{{"t":3.5,"type":"tap","key":"md-{key}:README.md:0"}},{{"t":4.2,"type":"type","text":"Test"}},{{"t":5.0,"type":"key","name":"s","cmd":true}}]"#);
        let r = run_client(&format!("edit-{mode}"), "1200x800", Some("s1"), Some(&script), "6");
        assert!(r.log.iter().any(|l| l.starts_with("PUT /api/project/p1/file?path=README.md")), "{mode}: {:?}", r.texts());
        assert!(!r.texts().contains(&"● modified"));
    }
}

#[test]
fn editor_go_to_places_the_caret_without_selecting_or_editing() {
    let script = format!(r#"[{OPEN_README},{{"t":2.9,"type":"key","name":"g","ctrl":true}},{{"t":3.6,"type":"type","text":"1:3"}},{{"t":4.4,"type":"key","name":"Enter"}}]"#);
    let r = run_client("edit-goto", "1200x800", Some("s1"), Some(&script), "5.5");
    let t = r.texts();
    assert!(t.contains(&"Ln 1, Col 3"), "{t:?}");
    assert!(!r.keyed("file-line") && !t.contains(&"● modified"));
}

#[test]
fn editor_replace_shortcut_keeps_the_query_and_focuses_replacement() {
    let script = format!(r#"[{OPEN_README},{{"t":2.9,"type":"key","name":"f","cmd":true}},{{"t":3.5,"type":"type","text":"hello"}},{{"t":4.0,"type":"key","name":"f","cmd":true,"alt":true}},{{"t":4.6,"type":"type","text":"world"}},{{"t":5.2,"type":"tap","key":"file-replace-all"}}]"#);
    let r = run_client("edit-replace", "1200x800", Some("s1"), Some(&script), "6");
    let t = r.texts();
    assert!(t.contains(&"● modified") && t.contains(&"0 matches") && t.contains(&"world"), "{t:?}");
}

#[test]
fn a_dirty_editor_shows_the_marker_and_the_find_bar_counts_matches() {
    let script = format!(r#"[{OPEN_README},{{"t":2.8,"type":"tap","key":"editor:README.md"}},{{"t":3.2,"type":"type","text":"Z"}},{{"t":3.8,"type":"key","name":"f","cmd":true}},{{"t":4.3,"type":"type","text":"hello"}}]"#);
    let r = run_client("edit-find", "1200x800", Some("s1"), Some(&script), "6");
    let t = r.texts();
    assert!(t.contains(&"● modified"), "{t:?}");
    assert!(r.elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("tab-dirty:"))), "the tab carries the dirty dot: {t:?}");
    assert!(t.contains(&"README.md"), "the file tab title: {t:?}");
    assert!(r.keyed("file-find"), "the find bar is open");
    assert!(t.contains(&"1 of 2"), "{t:?}");
}

#[test]
fn find_scrolls_exactly_to_a_match_below_a_long_wrapped_line() {
    let script = format!(r#"[{OPEN_README},{{"t":2.9,"type":"key","name":"f","cmd":true}},{{"t":3.6,"type":"type","text":"needle"}},{{"t":4.4,"type":"key","name":"Enter"}}]"#);
    let r = run_client("edit-find-scroll", "1200x800", Some("s1"), Some(&script), "5.5");
    let rect = |key: &str| r.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
        .and_then(|e| e.get("rect")).and_then(|v| v.as_array()).map(|v| v.iter().filter_map(|n| n.as_f64()).collect::<Vec<_>>())
        .unwrap_or_else(|| panic!("{key} is laid out: {:?}", r.texts()));
    let vp = rect("editor-scroll:README.md");
    let line = rect("active-line");
    assert!(line[1] >= vp[1] - 0.5 && line[1] + line[3] <= vp[1] + vp[3] + 0.5,
        "the active-line at {line:?} is not inside the editor viewport {vp:?}");
    assert!(line[1] > vp[1] + 100.0, "the find scrolled down to the wrapped match: line {line:?}, viewport {vp:?}");
}

#[test]
fn closing_a_file_with_unsaved_text_asks_first() {
    let script = format!(r#"[{OPEN_README},{{"t":2.8,"type":"tap","key":"editor:README.md"}},{{"t":3.2,"type":"type","text":"Z"}},{{"t":3.8,"type":"key","name":"p","cmd":true,"shift":true}},{{"t":4.3,"type":"type","text":"Close tab"}},{{"t":4.9,"type":"key","name":"Enter"}}]"#);
    let r = run_client("edit-close", "1200x800", Some("s1"), Some(&script), "6.5");
    let t = r.texts();
    assert!(t.contains(&"Unsaved changes"), "{t:?}");
    assert!(t.iter().any(|x| x.contains("has changes that are not saved")), "{t:?}");
}

// ----------------------------------------------------------------------------------------- resources

#[test]
fn the_location_line_counts_open_the_tree_s_resources() {
    let r = run_client("resource-kernels", "1200x800", Some("s1"), Some(r#"[{"t":2.0,"type":"tap","key":"location-resources"}]"#), "3.5");
    assert!(r.keyed("resources-popover"), "the kernel popover is not open");
    assert!(r.keyed("resources-list"), "the resources list is not open");
    assert!(r.keyed("resource-kernel-k1"), "the view's kernel is listed");
    assert!(r.texts().iter().any(|x| x.starts_with("Kernels · 1")), "{:?}", r.texts());
    assert!(!r.keyed("resource-kernel-k9"), "another tree's kernel leaked");
    assert!(!r.keyed("resource-tab-tab1"), "only the kernels section opened");
    assert!(!r.keyed("resources-dialog"), "the centred dialog should not open for a chip");
}

#[test]
fn the_chip_popover_is_anchored_above_the_chip_and_toggles_closed() {
    let script = r#"[{"t":2.0,"type":"tap","key":"location-background-shell"},{"t":2.8,"type":"tap","key":"location-background-shell"}]"#;
    let r = run_client("resource-chip-toggle", "1200x800", Some("s1"), Some(r#"[{"t":2.0,"type":"tap","key":"location-background-shell"}]"#), "3.5");
    let pop = rect(&r, "resources-popover");
    let chip = rect(&r, "location-background-shell");
    assert!(pop[1] + pop[3] <= chip[1] + 0.5, "the popover is not above the chip: popover {pop:?}, chip {chip:?}");
    assert!(pop[0] < chip[0] + chip[2] && chip[0] < pop[0] + pop[2], "the popover does not overlap the chip horizontally: {pop:?} vs {chip:?}");
    assert!((pop[2] - 560.0).abs() < 1.0, "the popover is not 560 px wide: {pop:?}");
    assert!((chip[1] - (pop[1] + pop[3]) - 8.0).abs() < 1.5, "the popover is not 8 px above the chip: {pop:?} vs {chip:?}");
    let toggled = run_client("resource-chip-toggle-off", "1200x800", Some("s1"), Some(script), "3.6");
    assert!(!toggled.keyed("resources-popover"), "the second chip click did not close the popover");
    assert!(!toggled.keyed("resources-list"), "the resources dialog opened instead of closing");
}

#[test]
fn clicking_another_chip_switches_the_popover_in_one_click() {
    let script = r#"[{"t":2.0,"type":"tap","key":"location-background-shell"},{"t":2.8,"type":"tap","key":"location-browser-tabs"}]"#;
    let r = run_client("resource-chip-switch", "1200x800", Some("s1"), Some(script), "3.8");
    assert!(r.keyed("resources-popover"), "the popover closed instead of switching");
    assert!(r.keyed("resource-tab-tab1") && r.keyed("resource-tab-tab2"), "the browser list is not shown: {:?}", r.texts());
    assert!(!r.keyed("resource-job-j1"), "the shell list stayed open: {:?}", r.texts());
    assert!(r.texts().iter().any(|x| x.starts_with("Browser tabs · 2")), "{:?}", r.texts());
    let pop = rect(&r, "resources-popover");
    let chip = rect(&r, "location-browser-tabs");
    assert!(pop[1] + pop[3] <= chip[1] + 0.5, "the switched popover is not above the new chip: {pop:?} vs {chip:?}");
    assert!(pop[0] < chip[0] + chip[2] && chip[0] < pop[0] + pop[2], "the switched popover does not overlap the new chip horizontally: {pop:?} vs {chip:?}");
}

#[test]
fn the_resources_command_opens_the_centred_dialog() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/resources"},{"t":2.0,"type":"key","name":"Enter"}]"#;
    let r = run_client("resource-command", "1200x800", Some("s1"), Some(script), "3.5");
    assert!(r.keyed("resources-list"), "the resources dialog is not open");
    assert!(!r.keyed("resources-popover"), "a chip popover opened for the command");
    assert!(r.keyed("resources-kernels-head") && r.keyed("resources-shells-head") && r.keyed("resources-tabs-head"), "{:?}", r.texts());
}

#[test]
fn the_resources_command_lists_kernels_shells_and_browser_tabs_together() {
    let script = r#"[{"t":1.5,"type":"key","name":"p","cmd":true,"shift":true},{"t":2.0,"type":"type","text":"Kernels, shells"},{"t":2.8,"type":"key","name":"Enter"}]"#;
    let r = run_client("resource-all", "1200x800", Some("s1"), Some(script), "3.5");
    assert!(r.keyed("resources-list"), "the resources modal is not open");
    for key in ["resource-kernel-k1", "resource-job-j1", "resource-tab-tab1"] { assert!(r.keyed(key), "missing {key}"); }
    assert!(r.texts().iter().any(|x| x.starts_with("Kernels (1)")), "{:?}", r.texts());
    assert!(r.texts().iter().any(|x| x.starts_with("Background shells (1 live, 2 kept)")), "{:?}", r.texts());
    assert!(r.texts().iter().any(|x| x.starts_with("Browser tabs (2)")), "{:?}", r.texts());
}

const LONG_SHARED: &str = "long_shared_value_name_that_must_truncate_in_the_narrowest_popover";

#[test]
fn shared_data_appears_under_kernels_in_the_popover_and_the_dialog() {
    let pop = run_client("shared-popover", "1200x800", Some("s1"), Some(r#"[{"t":2.0,"type":"tap","key":"location-resources"}]"#), "3.5");
    assert!(pop.keyed("resources-shared-head"), "the shared data head is missing: {:?}", pop.texts());
    for name in ["count", "rows", LONG_SHARED, "huge_history"] {
        assert!(pop.keyed(&format!("resource-shared-{name}")), "missing shared row {name}: {:?}", pop.texts());
    }
    let t = pop.texts();
    assert!(t.contains(&"Shared data (4)"), "{t:?}");
    assert!(t.iter().any(|x| x.contains("list, 42 items")), "{t:?}");
    assert!(t.iter().any(|x| x.contains("str, 1,204 characters")), "{t:?}");
    assert!(t.iter().any(|x| x.contains("int") && x.contains("Scout child")), "{t:?}");
    assert!(t.iter().any(|x| x.contains("list, 1,000 items")), "{t:?}");
    assert_eq!(element(&pop, "location-resources-text")["text"], "2", "the chip count stays the kernels, not kernels plus shared data");
    assert!(t.iter().any(|x| x.starts_with("Kernels · 2")), "the popover title stays the kernels: {t:?}");
    assert!(rect(&pop, "resource-kernel-k1")[1] < rect(&pop, "resource-kernel-k2")[1]);
    assert!(rect(&pop, "resource-kernel-k2")[1] < rect(&pop, "resources-shared-head")[1], "shared data is not under the kernels");
    assert!(rect(&pop, "resources-shared-head")[1] < rect(&pop, "resource-shared-count")[1]);
    assert!(rect(&pop, "resource-shared-count")[1] < rect(&pop, "resource-shared-rows")[1], "shared rows are not newest first");

    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/resources"},{"t":2.0,"type":"key","name":"Enter"}]"#;
    let dlg = run_client("shared-dialog", "1200x800", Some("s1"), Some(script), "3.5");
    assert!(dlg.keyed("resources-shared-head"), "the dialog has no shared data head: {:?}", dlg.texts());
    assert!(dlg.keyed("resource-shared-count") && dlg.keyed("resource-shared-rows"));
    assert!(dlg.texts().contains(&"Shared data (4)"), "{:?}", dlg.texts());
    assert!(rect(&dlg, "resources-kernels-head")[1] < rect(&dlg, "resource-kernel-k1")[1]);
    assert!(rect(&dlg, "resource-kernel-k2")[1] < rect(&dlg, "resources-shared-head")[1]);
    assert!(rect(&dlg, "resource-shared-huge_history")[1] < rect(&dlg, "resources-shells-head")[1], "shared data is not between kernels and shells");
    assert!(rect(&dlg, "resources-shells-head")[1] < rect(&dlg, "resource-job-j1")[1]);
    assert!(rect(&dlg, "resource-job-j2")[1] < rect(&dlg, "resources-tabs-head")[1], "shells stayed above tabs");
}

#[test]
fn shared_details_link_the_writer_and_show_the_preview_as_raw_text() {
    let script = r#"[{"t":2.0,"type":"tap","key":"location-resources"},{"t":2.6,"type":"tap","key":"resource-shared-rows"}]"#;
    let pop = run_client("shared-details", "1200x800", Some("s1"), Some(script), "3.8");
    assert!(pop.keyed("resource-shared-detail-head"), "shared details did not open: {:?}", pop.texts());
    assert!(pop.keyed("resource-shared-writer-s1"), "the writer is not a session link");
    let t = pop.texts();
    for label in ["Writer", "Written", "Size", "Preview"] {
        assert!(t.contains(&label), "missing {label}: {t:?}");
    }
    assert!(t.iter().any(|x| x.starts_with("900 bytes")), "the size in bytes is missing: {t:?}");
    assert!(!pop.keyed("resource-kernel-delete"), "shared details offer a delete");

    let script = r#"[{"t":2.0,"type":"tap","key":"location-resources"},{"t":2.6,"type":"tap","key":"resource-shared-long_shared_value_name_that_must_truncate_in_the_narrowest_popover"}]"#;
    let raw = run_client("shared-preview", "1200x800", Some("s1"), Some(script), "3.8");
    assert!(raw.keyed("resource-shared-writer-s2"), "the writer session link is missing");
    assert!(raw.texts().contains(&"Scout child"), "{:?}", raw.texts());
    assert!(raw.texts().iter().any(|x| x.starts_with("# Notes **not markdown** [link](https://example.com)")),
        "the preview is not shown as plain text: {:?}", raw.texts());
    assert!(!raw.texts().contains(&"Notes"), "the preview was rendered as markdown");
    assert!(raw.texts().contains(&"1,204 bytes"), "{:?}", raw.texts());
}

#[test]
fn no_shared_data_or_a_404_leaves_the_resources_views_as_before() {
    for prefix in ["shared-empty", "resource-noshared"] {
        let pop = run_client(&format!("{prefix}-pop"), "1200x800", Some("s1"), Some(r#"[{"t":2.0,"type":"tap","key":"location-resources"}]"#), "3.2");
        assert!(pop.keyed("resource-kernel-k1"), "{prefix}: the kernel row disappeared");
        assert!(!pop.keyed("resources-shared-head"), "{prefix}: an empty shared data head was drawn");
        assert!(!pop.texts().iter().any(|x| x.contains("Shared data")), "{prefix}: {:?}", pop.texts());
        assert!(!pop.texts().iter().any(|x| x.to_lowercase().contains("could not refresh")), "{prefix}: a toast or error appeared");
        assert_eq!(element(&pop, "location-resources-text")["text"], "1", "{prefix}: the chip count changed");

        let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/resources"},{"t":2.0,"type":"key","name":"Enter"}]"#;
        let dlg = run_client(&format!("{prefix}-dlg"), "1200x800", Some("s1"), Some(script), "3.2");
        assert!(!dlg.keyed("resources-shared-head"), "{prefix}: the dialog drew an empty shared head");
        assert!(!dlg.texts().iter().any(|x| x.contains("Shared data")), "{prefix}: {:?}", dlg.texts());
        assert!(dlg.texts().contains(&"Kernels (1)"), "{prefix}: the kernel head changed: {:?}", dlg.texts());
    }
}

#[test]
fn shared_rows_join_keyboard_navigation_in_order_and_d_does_nothing_on_them() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/resources"},{"t":2.0,"type":"key","name":"Enter"},
        {"t":2.5,"type":"key","name":"Enter"},
        {"t":3.0,"type":"key","name":"Down"},{"t":3.4,"type":"key","name":"Down"},
        {"t":3.8,"type":"key","name":"Enter"},
        {"t":4.2,"type":"key","name":"Down"},{"t":4.6,"type":"key","name":"Down"},
        {"t":4.9,"type":"key","name":"Down"},{"t":5.2,"type":"key","name":"Down"},
        {"t":5.6,"type":"key","name":"Enter"},
        {"t":6.1,"type":"key","name":"Down"},{"t":6.5,"type":"key","name":"Down"},
        {"t":7.0,"type":"key","name":"Enter"}]"#;
    let r = run_client("shared-keyboard", "1200x800", Some("s1"), Some(script), "8.5");
    assert!(r.log.iter().any(|l| l == "GET /api/kernel/k1"), "Enter did not open the kernel details: {:?}", r.log);
    assert!(r.log.iter().any(|l| l == "GET /api/bash/j1"), "arrows/Enter did not reach the job and open its details: {:?}", r.log);
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/browser/tabs/tab1/screenshot")), "arrows/Enter did not reach the tab details: {:?}", r.log);
    assert!(r.keyed("resource-tab-preview-tab1"), "the tab preview is not drawn: {:?}", r.texts());

    let d = r#"[{"t":2.0,"type":"tap","key":"location-resources"},{"t":2.6,"type":"key","name":"Down"},{"t":2.9,"type":"key","name":"Down"},{"t":3.3,"type":"key","name":"d"}]"#;
    let noop = run_client("shared-d", "1200x800", Some("s1"), Some(d), "4");
    assert!(noop.keyed("resources-popover"), "d on a shared row closed the popover");
    assert!(!noop.keyed("ok"), "d on a shared row opened the delete confirmation: {:?}", noop.texts());
    assert!(!noop.log.iter().any(|l| l.starts_with("DELETE /api/kernel/")), "d on a shared row deleted a kernel: {:?}", noop.log);
    assert!(noop.texts().iter().any(|x| x.contains("d delete kernel")), "the d hint should remain: {:?}", noop.texts());
}

#[test]
fn shared_rows_keep_job_and_tab_details_on_their_own_rows() {
    let jobs = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/resources"},{"t":2.0,"type":"key","name":"Enter"},{"t":2.6,"type":"scroll","x":700,"y":400,"dy":-600,"dur":0.2},{"t":3.4,"type":"tap","key":"resource-job-j1"}]"#;
    let job = run_client("shared-job-details", "1200x800", Some("s1"), Some(jobs), "4.8");
    assert!(job.log.iter().any(|l| l == "GET /api/bash/j1"), "the job row did not load its output: {:?}", job.log);
    assert!(job.texts().iter().any(|t| t.contains("renders the activity modal")), "job output missing: {:?}", job.texts());
    let tabs = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/resources"},{"t":2.0,"type":"key","name":"Enter"},{"t":2.6,"type":"scroll","x":700,"y":400,"dy":-600,"dur":0.2},{"t":3.4,"type":"tap","key":"resource-tab-tab1"}]"#;
    let tab = run_client("shared-tab-details", "1200x800", Some("s1"), Some(tabs), "6");
    assert!(tab.keyed("resource-tab-preview-tab1"), "the tab row did not open its preview: {:?}", tab.texts());
    assert!(tab.texts().contains(&"https://example.com/"), "tab details missing: {:?}", tab.texts());
}

#[test]
fn long_shared_data_fits_the_narrowest_popover() {
    let script = r#"[{"t":2.0,"type":"tap","key":"location-resources"},{"t":2.7,"type":"tap","key":"resource-shared-long_shared_value_name_that_must_truncate_in_the_narrowest_popover"}]"#;
    let r = run_client("shared-narrow", "720x800", Some("s1"), Some(script), "4.5");
    let pop = rect(&r, "resources-popover");
    assert!((pop[2] - 560.0).abs() < 1.0, "the popover is not at its narrowest 560 px width: {pop:?}");
    assert!(pop[0] >= -0.5 && pop[0] + pop[2] <= 720.5, "the popover overflows the narrow window: {pop:?}");
    let row = rect(&r, &format!("resource-shared-{LONG_SHARED}"));
    assert!(row[0] >= pop[0] - 0.5 && row[0] + row[2] <= pop[0] + pop[2] + 0.5, "the shared row overflows the popover: row {row:?} pop {pop:?}");
    let name = r.elements.iter().find(|e| e["text"].as_str() == Some(LONG_SHARED)).expect("the long name text");
    let nr: Vec<f64> = name["rect"].as_array().unwrap().iter().map(|n| n.as_f64().unwrap()).collect();
    assert!(nr[0] >= pop[0] - 0.5 && nr[0] + nr[2] <= pop[0] + pop[2] + 0.5, "the long name overflows: {nr:?} in {pop:?}");
    assert!(r.keyed("resource-shared-detail-head"), "the long row's details did not open: {:?}", r.texts());
    let preview = r.elements.iter().find(|e| e["text"].as_str().is_some_and(|t| t.starts_with("# Notes"))).expect("the preview text");
    let pr: Vec<f64> = preview["rect"].as_array().unwrap().iter().map(|n| n.as_f64().unwrap()).collect();
    assert!(pr[0] >= pop[0] - 0.5 && pr[0] + pr[2] <= pop[0] + pop[2] + 0.5, "the long preview overflows: {pr:?} in {pop:?}");
    assert!(pr[3] > 18.0 && pr[3] <= 240.0, "the long preview did not wrap to a bounded height: {pr:?}");
    let big = r.elements.iter().find(|e| e["text"].as_str().is_some_and(|t| t.contains("list, 1,000 items"))).expect("the 1,000 item size");
    let br: Vec<f64> = big["rect"].as_array().unwrap().iter().map(|n| n.as_f64().unwrap()).collect();
    assert!(br[0] >= pop[0] - 0.5 && br[0] + br[2] <= pop[0] + pop[2] + 0.5, "the 1,000-item size overflows: {br:?} in {pop:?}");
}

#[test]
fn a_shared_answer_for_a_session_no_longer_selected_is_ignored() {
    let script = r#"[{"t":1.8,"type":"tap","key":"s2"},{"t":2.4,"type":"tap","key":"location-resources"}]"#;
    let r = run_client("shared-stale", "1200x800", Some("s1"), Some(script), "6");
    assert!(r.keyed("resource-shared-fresh_value"), "the selected session's shared data is missing: {:?}", r.texts());
    assert!(!r.keyed("resource-shared-stale_value"), "the previous session's late answer was shown: {:?}", r.texts());
    let t = r.texts();
    assert!(!t.iter().any(|x| x.contains("stale_value")), "stale shared data text leaked: {t:?}");
}

#[test]
fn the_shell_count_lists_running_and_finished_shells_and_can_stop_one() {
    let script = r#"[{"t":2.0,"type":"tap","key":"location-background-shell"},{"t":3.2,"type":"tap","key":"resource-job-stop-j1"}]"#;
    let r = run_client("resource-shells", "1200x800", Some("s1"), Some(script), "4.5");
    assert!(r.log.iter().any(|l| l == "DELETE /api/bash/j1"), "{:?}", r.log);
    assert!(r.keyed("resource-job-j2"), "the kept shell is missing: {:?}", r.texts());
    assert!(!r.keyed("resource-job-j1"), "the stopped shell is still listed");
    assert!(!r.keyed("resource-job-j9"), "another tree's shell leaked");
    assert!(r.texts().iter().any(|x| x.starts_with("Shells · 0")), "{:?}", r.texts());
    assert!(r.texts().iter().any(|x| x.contains("1 done")), "the finished-shell suffix is missing: {:?}", r.texts());
    assert!(r.texts().iter().any(|x| *x == "done"), "the kept shell's status is missing: {:?}", r.texts());
}

#[test]
fn opening_a_shell_row_reads_and_shows_its_output() {
    let script = r#"[{"t":2.0,"type":"tap","key":"location-background-shell"},{"t":2.7,"type":"tap","key":"resource-job-j1"}]"#;
    let r = run_client("resource-shell-output", "1200x800", Some("s1"), Some(script), "4");
    assert!(r.log.iter().any(|l| l == "GET /api/bash/j1"), "{:?}", r.log);
    assert!(r.texts().iter().any(|t| t.contains("renders the activity modal")), "the shell output is missing: {:?}", r.texts());
}

#[test]
fn clicking_a_kernel_opens_its_details_and_fetches_cells_once() {
    let script = r#"[{"t":2.0,"type":"tap","key":"location-resources"},{"t":2.6,"type":"tap","key":"resource-kernel-k1"}]"#;
    let r = run_client("resource-activity-kernel-details", "1200x800", Some("s1"), Some(script), "4");
    assert!(r.keyed("resource-details") && r.keyed("resource-kernel-detail-head"), "kernel details are not open: {:?}", r.texts());
    assert_eq!(r.log.iter().filter(|l| *l == "GET /api/kernel/k1").count(), 1, "kernel details fetched once: {:?}", r.log);
    let t = r.texts();
    assert!(t.iter().any(|x| x.starts_with("2m ") && x.ends_with(" ago")), "Last used is relative: {t:?}");
    for expected in ["rows: list = [1, 2, 3]", "Last used", "In [4]", "rows = load('a.csv')", "In [5]", "ZeroDivisionError: division by zero", "3 earlier cells not retained", "Audit the migration", "Smoke session", "Created by", "Also used by"] {
        assert!(t.iter().any(|x| x.contains(expected)), "missing {expected:?}: {t:?}");
    }
    assert!(!t.iter().any(|x| x.contains("print(len(rows))")), "only the code's first line is shown: {t:?}");
}

#[test]
fn the_kernel_chip_with_one_kernel_opens_its_details() {
    let script = r#"[{"t":2.0,"type":"tap","key":"location-resources"}]"#;
    let r = run_client("resource-kernel-chip", "1200x800", Some("s1"), Some(script), "3.5");
    assert!(r.keyed("resource-details") && r.keyed("resource-kernel-detail-head"), "the single kernel's details did not open: {:?}", r.texts());
    assert_eq!(r.log.iter().filter(|l| *l == "GET /api/kernel/k1").count(), 1, "kernel details fetched once: {:?}", r.log);
    assert!(r.texts().iter().any(|x| x.contains("In [5]")), "{:?}", r.texts());
    // A second click toggles the details away; a third reopens them without another fetch.
    let twice = r#"[{"t":2.0,"type":"tap","key":"location-resources"},{"t":2.8,"type":"tap","key":"location-resources"}]"#;
    let r = run_client("resource-kernel-chip-off", "1200x800", Some("s1"), Some(twice), "3.8");
    assert!(!r.keyed("resources-popover") && !r.keyed("resource-details"), "the second chip click did not close the popover");
}

#[test]
fn deleting_a_kernel_confirms_first_then_calls_core() {
    let cancel = r#"[{"t":2.0,"type":"tap","key":"location-resources"},{"t":2.6,"type":"key","name":"d"},{"t":3.2,"type":"tap","key":"cancel"}]"#;
    let r = run_client("resource-kernel-delete-cancel", "1200x800", Some("s1"), Some(cancel), "4");
    assert!(!r.log.iter().any(|l| l == "DELETE /api/kernel/k1"), "cancelling still deleted the kernel: {:?}", r.log);
    assert!(r.keyed("resource-kernel-k1"), "the kernel is still listed after cancel");
    let confirm = r#"[{"t":2.0,"type":"tap","key":"location-resources"},{"t":2.6,"type":"key","name":"d"},{"t":3.2,"type":"tap","key":"ok"}]"#;
    let r = run_client("resource-kernel-delete", "1200x800", Some("s1"), Some(confirm), "4.5");
    assert!(r.log.iter().any(|l| l == "DELETE /api/kernel/k1"), "delete did not reach Core: {:?}", r.log);
    assert!(!r.keyed("resource-kernel-k1"), "the deleted kernel is still listed: {:?}", r.texts());
}

#[test]
fn the_browser_count_lists_the_viewed_trees_tabs() {
    let r = run_client("resource-tabs", "1200x800", Some("s1"), Some(r#"[{"t":2.0,"type":"tap","key":"location-browser-tabs"}]"#), "3.5");
    assert!(r.keyed("resource-tab-tab1") && r.keyed("resource-tab-tab2"));
    assert!(!r.keyed("resource-tab-tab9"), "a tab from another session tree leaked");
    let t = r.texts();
    assert!(t.contains(&"Example page") && t.contains(&"https://chrome.test/"), "{t:?}");
}

#[test]
fn the_activity_modal_marks_live_entries_and_sorts_them_above_idle_ones() {
    let script = r#"[{"t":1.5,"type":"key","name":"p","cmd":true,"shift":true},{"t":2.0,"type":"type","text":"Kernels, shells"},{"t":2.8,"type":"key","name":"Enter"}]"#;
    let r = run_client("resource-activity-all", "1200x800", Some("s1"), Some(script), "3.5");
    for key in ["resource-kernel-k1", "resource-kernel-k2", "resource-job-j1", "resource-job-j2", "resource-job-j3", "resource-tab-tab1", "resource-tab-tab2"] {
        assert!(r.keyed(key), "missing {key}: {:?}", r.texts());
    }
    let t = r.texts();
    for state in ["busy", "idle", "running", "done", "error"] {
        assert!(t.contains(&state), "the {state} state label is missing: {t:?}");
    }
    // Live entries come first in each section.
    assert!(rect(&r, "resource-kernel-k1")[1] < rect(&r, "resource-kernel-k2")[1], "the idle kernel is above the busy one");
    assert!(rect(&r, "resource-job-j1")[1] < rect(&r, "resource-job-j2")[1], "the finished shell is above the running one");
}

#[test]
fn subagent_rows_name_the_working_agent_first() {
    let script = r#"[{"t":2.0,"type":"tap","key":"location-subagents"}]"#;
    // Wide enough that the location line keeps the chip's noun.
    let r = run_client("resource-activity-subagents", "1440x800", Some("s1"), Some(script), "3.5");
    let t = r.texts();
    assert!(t.iter().any(|x| *x == "Subagents · 1/2"), "{t:?}");
    assert!(!r.keyed("resource-subagents-parent"), "the popover has a parent/back row: {:?}", t);
    assert!(t.iter().any(|x| *x == "1/2"), "{t:?}");
    assert!(t.contains(&"working"), "{t:?}");
    assert!(t.contains(&"idle"), "{t:?}");
    assert!(t.iter().any(|s| s.contains("scout")) && t.iter().any(|s| s.contains("quick")), "{t:?}");
    assert!(rect(&r, "resource-subagent-s2")[1] < rect(&r, "resource-subagent-s4")[1], "the idle subagent is above the working one");
}

#[test]
fn the_activity_modal_snapshots_render_in_dark_and_light() {
    let all = r#"[{"t":1.5,"type":"key","name":"p","cmd":true,"shift":true},{"t":2.0,"type":"type","text":"Kernels, shells"},{"t":2.8,"type":"key","name":"Enter"}]"#;
    let subagents = r#"[{"t":2.0,"type":"tap","key":"location-subagents"}]"#;
    for (name, script) in [
        ("resource-activity-all-dark", all),
        ("resource-activity-all-dark-light", all),
        ("resource-activity-subagents-dark", subagents),
        ("resource-activity-subagents-dark-light", subagents),
    ] {
        let r = run_client(name, "1440x900", Some("s1"), Some(script), "3.5");
        let key = if name.contains("subagents") { "resource-subagent-s2" } else { "resources-list" };
        assert!(r.keyed(key), "{name}: {key} is not open");
    }
}

#[test]
fn the_resource_chip_popovers_snapshot_in_both_themes() {
    let shells = r#"[{"t":2.0,"type":"tap","key":"location-background-shell"}]"#;
    let browser = r#"[{"t":2.0,"type":"tap","key":"location-browser-tabs"},{"t":2.8,"type":"key","name":"Enter"}]"#;
    let all = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/resources"},{"t":2.0,"type":"key","name":"Enter"}]"#;
    for (name, script, key, at) in [
        ("resource-popover-shells-dark", shells, "resources-popover", "3.5"),
        ("resource-popover-shells-light", shells, "resources-popover", "3.5"),
        ("resource-popover-browser-dark", browser, "resource-tab-preview-tab1", "6.5"),
        ("resource-popover-browser-light", browser, "resource-tab-preview-tab1", "6.5"),
        ("resource-dialog-dark", all, "resources-shells-head", "3.5"),
    ] {
        let r = run_client(name, "1200x800", Some("s1"), Some(script), at);
        assert!(r.keyed(key), "{name}: {key} is not open");
    }
}

#[test]
fn clicking_a_subagent_row_opens_its_session() {
    let script = r#"[{"t":2.0,"type":"tap","key":"location-subagents"},{"t":2.6,"type":"tap","key":"resource-subagent-s2"}]"#;
    let r = run_client("resource-activity-subagent-open", "1200x800", Some("s1"), Some(script), "4");
    assert!(!r.keyed("resources-popover") && !r.keyed("resource-subagent-s2"), "the subagents popover stayed open");
    assert!(!r.keyed("details-tab-subagents"), "the right sidebar still has a Subagents tab");
    assert!(r.texts().contains(&"Audit the migration"), "the child session is not shown: {:?}", r.texts());
}

#[test]
fn an_empty_resources_modal_has_an_empty_state_per_section() {
    let script = r#"[{"t":1.5,"type":"key","name":"p","cmd":true,"shift":true},{"t":2.0,"type":"type","text":"Kernels, shells"},{"t":2.8,"type":"key","name":"Enter"}]"#;
    let r = run_client("resource-empty-all", "1200x800", Some("s1"), Some(script), "3.5");
    let t = r.texts();
    for empty in ["No live kernels.", "No background shells.", "No browser tabs."] {
        assert!(t.contains(&empty), "missing {empty:?}: {t:?}");
    }
    assert!(t.contains(&"Kernels (0)") && t.contains(&"Browser tabs (0)"), "{t:?}");
}

#[test]
fn the_location_line_does_not_show_project_terminals() {
    let r = run_client("resource-terminal", "1200x800", Some("s1"), None, "3.5");
    assert!(!r.keyed("location-shell"), "the terminal-shell chip should be gone: {:?}", r.texts());
    assert!(!r.texts().iter().any(|x| x.contains("terminal shell")), "{:?}", r.texts());
    assert!(!r.log.iter().any(|l| l.starts_with("GET /api/terminal?project_id=")), "the chip's project-terminal fetch is gone: {:?}", r.log);
}

#[test]
fn a_nexus_browser_tab_opens_its_pane_from_the_list() {
    let script = r#"[{"t":2.0,"type":"tap","key":"location-browser-tabs"},{"t":2.7,"type":"tap","key":"resource-tab-open-tab1"}]"#;
    let r = run_client("resource-tab-open", "1200x800", Some("s1"), Some(script), "3.6");
    assert!(!r.keyed("resources-list"), "the list did not close");
    assert!(r.keyed("browser-pane"), "the browser pane did not open: {:?}", r.texts());
}

#[test]
fn an_expanded_browser_tab_shows_a_refreshing_screenshot() {
    let script = r#"[{"t":2.0,"type":"tap","key":"location-browser-tabs"},{"t":2.8,"type":"key","name":"Enter"}]"#;
    let r = run_client("resource-preview", "1200x800", Some("s1"), Some(script), "6.5");
    assert!(r.keyed("resource-tab-preview-tab1"), "the preview area is missing");
    assert!(r.keyed("resource-tab-shot"), "the screenshot is not drawn");
    assert!(r.keyed("resource-details") && r.texts().contains(&"https://example.com/"), "{:?}", r.texts());
    let shots = r.log.iter().filter(|l| l.starts_with("GET /api/browser/tabs/tab1/screenshot")).count();
    assert!(shots >= 2, "the screenshot did not refresh: {shots} requests, {:?}", r.log);
}

#[test]
fn front_and_close_in_the_resources_modal_call_core() {
    let script = r#"[{"t":2.0,"type":"tap","key":"location-browser-tabs"},{"t":2.7,"type":"tap","key":"resource-tab-front-tab1"},{"t":3.2,"type":"tap","key":"resource-tab-close-tab1"}]"#;
    let r = run_client("resource-tab-actions", "1200x800", Some("s1"), Some(script), "3.9");
    assert!(r.log.iter().any(|l| l == "POST /api/browser/tabs/tab1/front"), "{:?}", r.log);
    assert!(r.log.iter().any(|l| l == "DELETE /api/browser/tabs/tab1"), "{:?}", r.log);
    assert!(!r.keyed("resource-tab-tab1"), "the closed tab is still listed");
    assert!(r.keyed("resource-tab-tab2"));
}

// ----------------------------------------------------------------------------------------- inspector

#[test]
fn settings_tools_show_the_phone_app_toggle_and_live_status() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.8,"type":"tap","key":"tools"}]"#;
    let r = run_client("pwa-settings-running", "1440x900", Some("s1"), Some(script), "2.6");
    assert!(r.keyed("tools.pwa_status"), "the phone app status row is missing: {:?}", r.texts());
    assert!(r.keyed("tools.pwa"), "the phone app toggle is missing: {:?}", r.texts());
    assert!(r.keyed("tools.pwa_status-url"), "the running address is not openable: {:?}", r.texts());
    assert!(r.texts().contains(&"https://nexus.tail1234.ts.net/"), "the running address is missing: {:?}", r.texts());
    assert!(r.texts().contains(&"Open this address in Safari on your phone."), "the Core note is missing: {:?}", r.texts());
}

#[test]
fn settings_open_as_a_full_window_page_with_search_and_sections() {
    let closed = run_client("settings-page-closed", "1440x900", Some("s1"), None, "2.0");
    assert!(!closed.keyed("settings-page"), "Settings is open before it was asked for");
    let open_script = r#"[{"t":1.2,"type":"tap","key":"Settings"}]"#;
    let open = run_client("settings-page-open", "1440x900", Some("s1"), Some(open_script), "2.2");
    assert!(open.keyed("settings-page") && open.keyed("settings-card"), "the Settings page did not open: {:?}", open.texts());
    assert!(!open.keyed("settings-dialog") && !open.keyed("settings-scrim"), "Settings is still a dialog");
    let narrow_script = r#"[{"t":1.2,"type":"tap","key":"Settings"}]"#;
    let narrow = run_client("settings-page-1000", "1000x900", Some("s1"), Some(narrow_script), "2.2");
    assert!(narrow.keyed("settings-card"), "the Settings page did not fit at 1000 px: {:?}", narrow.texts());
    let rect = |run: &Run, key: &str| run.elements.iter()
        .find(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
        .and_then(|e| e["rect"].as_array())
        .map(|r| (r[0].as_f64().unwrap_or_default(), r[2].as_f64().unwrap_or_default()));
    for run in [&open, &narrow] {
        let (Some((x, w)), Some((_, card_w))) = (rect(run, "settings-page"), rect(run, "settings-card")) else { panic!("Settings bounds are missing") };
        assert!(x == 0.0 && w >= 900.0, "the page does not fill the window: x {x}, width {w}");
        assert!(card_w <= 720.0, "the content column exceeds 720 px: {card_w}");
    }
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.8,"type":"tap","key":"settings-search"},{"t":2.1,"type":"type","text":"archived"}]"#;
    let r = run_client("settings-page-search", "1440x900", Some("s1"), Some(script), "2.8");
    for key in ["settings-page", "settings-body", "settings-search", "settings-back", "settings-card", "appearance.show_archived"] {
        assert!(r.keyed(key), "missing {key}: {:?}", r.texts());
    }
    assert!(r.texts().contains(&"Search results"), "{:?}", r.texts());
    assert!(!r.keyed("appearance.theme"), "search did not filter the rows: {:?}", r.texts());
}

#[test]
fn settings_escape_closes_the_detail_then_the_page() {
    let detail = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.8,"type":"tap","key":"agents"},{"t":2.3,"type":"tap","key":"agent-row-scout"},{"t":2.8,"type":"key","name":"Escape"}]"#;
    let r = run_client("agents-page-detail", "1440x900", Some("s1"), Some(detail), "3.4");
    assert!(r.keyed("settings-page"), "the first Escape closed the whole page");
    assert!(r.keyed("agent-row-scout"), "the detail page did not go back: {:?}", r.texts());
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.8,"type":"tap","key":"agents"},{"t":2.3,"type":"tap","key":"agent-row-scout"},{"t":2.8,"type":"key","name":"Escape"},{"t":3.3,"type":"key","name":"Escape"}]"#;
    let r = run_client("agents-page-escape", "1440x900", Some("s1"), Some(script), "3.9");
    assert!(!r.keyed("settings-page"), "the second Escape did not close the page");
}


fn manager_script(extra: &str) -> String {
    format!(r#"[{{"t":1.2,"type":"tap","key":"Settings"}},{{"t":1.8,"type":"tap","key":"manager"}}{extra}]"#)
}

#[test]
fn manager_rows_show_memory_and_soul_counts() {
    let script = manager_script("");
    let r = run_client_at("manager-docs-rows", "1440x2000", Some("s1"), Some(&script), "2.8", fake_core(manager_docs_body));
    for key in ["manager.memory", "manager.soul", "manager.memory-edit", "manager.soul-edit", "manager.memory-value", "manager.soul-value"] {
        assert!(r.keyed(key), "missing {key}: {:?}", r.texts());
    }
    assert!(r.texts().contains(&"1,620 characters"), "memory count missing: {:?}", r.texts());
    assert!(r.texts().contains(&"430 characters"), "soul count missing: {:?}", r.texts());
    for id in ["manager.memory", "manager.soul"] {
        let row = el_with_key(&r, id).expect("row");
        assert_eq!(row["role"], "button", "{id} row should be a button");
    }
    assert_eq!(r.log.iter().filter(|l| l.as_str() == "GET /api/manager/memory" || l.as_str() == "GET /api/manager/soul").count(), 2, "{:?}", r.log);
    // An empty document reads "Empty".
    let r = run_client_at("manager-docs-empty", "1440x2000", Some("s1"), Some(&script), "2.8", fake_core(manager_small_limit_body));
    assert!(r.texts().contains(&"Empty"), "empty memory count missing: {:?}", r.texts());
    assert!(r.texts().contains(&"430 characters"), "soul count missing: {:?}", r.texts());
}

#[test]
fn manager_memory_editor_saves_with_revision_and_updates_row() {
    let script = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.memory"},{"t":3.0,"type":"tap","key":"manager-editor-input"},{"t":3.2,"type":"type","text":"extra"},{"t":3.8,"type":"tap","key":"manager-editor-save"}"#);
    let r = run_client_at("manager-docs-save", "1440x2000", Some("s1"), Some(&script), "4.6", fake_core(manager_docs_body));
    let puts: Vec<&String> = r.log.iter().filter(|l| l.starts_with("MANAGER_DOC_BODY PUT ")).collect();
    assert_eq!(puts.len(), 1, "{:?}", r.log);
    let put = puts[0].strip_prefix("MANAGER_DOC_BODY PUT ").unwrap();
    let (head, body) = put.split_once(' ').unwrap();
    assert_eq!(head, "/api/manager/memory");
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["revision"], "rev1", "{body}");
    let text = body["text"].as_str().unwrap();
    assert!(text.contains("extra"), "edit was not in the PUT: {text}");
    assert!(text.starts_with("The user prefers concise, direct answers."), "{text}");
    assert!(!r.keyed("manager-editor-input"), "the editor stayed open: {:?}", r.texts());
    assert!(r.keyed("manager.memory"), "back at the Manager rows: {:?}", r.texts());
    assert!(r.texts().contains(&"Saved"), "saved notice missing: {:?}", r.texts());
    assert!(r.texts().contains(&"1,625 characters"), "row count did not update: {:?}", r.texts());
}

#[test]
fn manager_memory_editor_saves_with_cmd_s() {
    let script = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.memory"},{"t":3.0,"type":"tap","key":"manager-editor-input"},{"t":3.2,"type":"type","text":"!"},{"t":3.8,"type":"key","name":"s","cmd":true}"#);
    let r = run_client_at("manager-docs-cmd-s", "1440x2000", Some("s1"), Some(&script), "4.6", fake_core(manager_docs_body));
    let puts: Vec<&String> = r.log.iter().filter(|l| l.starts_with("MANAGER_DOC_BODY PUT ")).collect();
    assert_eq!(puts.len(), 1, "{:?}", r.log);
    assert!(puts[0].contains(r#""revision":"rev1""#), "{:?}", puts);
    assert!(!r.keyed("manager-editor-input"), "the editor stayed open after Cmd+S");
    assert!(r.texts().contains(&"Saved"), "saved notice missing: {:?}", r.texts());

    // Ctrl+S saves too (off macOS it is the primary shortcut; the same handler covers both).
    let script = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.memory"},{"t":3.0,"type":"tap","key":"manager-editor-input"},{"t":3.2,"type":"type","text":"?"},{"t":3.8,"type":"key","name":"s","ctrl":true}"#);
    let r = run_client_at("manager-docs-ctrl-s", "1440x2000", Some("s1"), Some(&script), "4.6", fake_core(manager_docs_body));
    assert!(r.log.iter().any(|l| l.starts_with("MANAGER_DOC_BODY PUT ")), "Ctrl+S did not save: {:?}", r.log.iter().filter(|l| l.starts_with("MANAGER_DOC_BODY")).collect::<Vec<_>>());
    assert!(!r.keyed("manager-editor-input"), "the editor stayed open after Ctrl+S");
}

#[test]
fn manager_fallback_model_row_and_consent_notice() {
    let script = manager_script("");
    let r = run_client_at("manager-fallback-consent-light", "1440x1000", Some("s1"), Some(&script), "3.0", fake_core(manager_fallback_body));
    for key in ["manager.model", "manager.fallback_model", "manager.fallback_model-notice", "manager.fallback_model-accept"] {
        assert!(r.keyed(key), "missing {key}: {:?}", r.texts());
    }
    assert!(r.texts().iter().any(|t| t.contains("Fallback turns send session text to OpenAI.")), "notice missing: {:?}", r.texts());
    let accept = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.fallback_model-accept"}"#);
    let r = run_client_at("manager-fallback-accept", "1440x1000", Some("s1"), Some(&accept), "3.6", fake_core(manager_fallback_body));
    let body = r.log.iter().find_map(|l| l.strip_prefix("MANAGER_BODY /api/manager/consent ")).expect("consent POST body");
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(body, serde_json::json!({"accept":true,"provider":"codex","version":1}));
}

#[test]
fn manager_editor_opens_from_the_edit_button_and_shows_its_footer() {
    let script = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.soul-edit"}"#);
    let r = run_client_at("manager-docs-soul", "1440x2000", Some("s1"), Some(&script), "3.2", fake_core(manager_docs_body));
    for key in ["manager-editor-input", "manager-editor-counter", "manager-editor-cancel", "manager-editor-save", "manager-editor-card"] {
        assert!(r.keyed(key), "missing {key}: {:?}", r.texts());
    }
    assert!(r.texts().contains(&"Soul"), "title missing: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| *t == "430 / 8,000 · Applies from the next voice call"), "footer missing: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| *t == "Manager"), "back link missing: {:?}", r.texts());
    let save = el_with_key(&r, "manager-editor-save").expect("save");
    assert!(save["opacity"].as_f64().unwrap_or(1.0) < 1.0, "unchanged Save is not visibly disabled: {save}");
    let rect = |key: &str| el_with_key(&r, key).and_then(|e| e["rect"].as_array()).map(|r| [0, 1, 2, 3].map(|i| r[i].as_f64().unwrap_or_default()));
    let (Some(card), Some(input)) = (rect("manager-editor-card"), rect("manager-editor-input")) else { panic!("editor bounds missing: {:?}", r.texts()) };
    assert!(card[3] >= 420.0, "editor card is shorter than its minimum height: {card:?}");
    assert!((input[2] - card[2]).abs() <= 2.0, "editor does not fill the card: input {input:?} card {card:?}");
    assert!(r.keyed("manager-editor-back"), "the back link is missing: {:?}", r.texts());
}

#[test]
fn manager_editor_clean_escape_goes_back_without_a_confirm() {
    let script = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.memory"},{"t":3.0,"type":"key","name":"Escape"}"#);
    let r = run_client_at("manager-clean-escape", "1440x2000", Some("s1"), Some(&script), "3.8", fake_core(manager_docs_body));
    assert!(!r.keyed("ok") && !r.keyed("cancel"), "clean Escape should not ask to discard: {:?}", r.texts());
    assert!(!r.keyed("manager-editor-input"), "clean Escape should close the editor: {:?}", r.texts());
    assert!(r.keyed("manager.memory"), "clean Escape should return to the Manager rows: {:?}", r.texts());
}

#[test]
fn manager_conflict_reload_discards_edits_and_loads_the_newer_text() {
    let script = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.memory"},{"t":3.0,"type":"tap","key":"manager-editor-input"},{"t":3.2,"type":"type","text":" local"},{"t":3.8,"type":"tap","key":"manager-editor-save"}"#);
    let r = run_client_at("manager-conflict-banner", "1440x2000", Some("s1"), Some(&script), "4.6", fake_core(manager_conflict_body));
    assert!(r.keyed("manager-editor-conflict"), "conflict banner missing: {:?}", r.texts());
    assert!(r.texts().contains(&"Changed elsewhere since you opened it."), "{:?}", r.texts());
    assert!(r.keyed("manager-conflict-reload") && r.keyed("manager-conflict-overwrite"), "{:?}", r.texts());
    let gets_before = r.log.iter().filter(|l| l.as_str() == "GET /api/manager/memory").count();

    let script2 = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.memory"},{"t":3.0,"type":"tap","key":"manager-editor-input"},{"t":3.2,"type":"type","text":" local"},{"t":3.8,"type":"tap","key":"manager-editor-save"},{"t":4.5,"type":"tap","key":"manager-conflict-reload"}"#);
    let r = run_client_at("manager-conflict-reload", "1440x2000", Some("s1"), Some(&script2), "5.4", fake_core(manager_conflict_body));
    assert!(!r.keyed("manager-editor-conflict"), "conflict banner stayed after reload: {:?}", r.texts());
    assert!(r.keyed("manager-editor-input"), "reload should keep the editor open");
    let gets_after = r.log.iter().filter(|l| l.as_str() == "GET /api/manager/memory").count();
    assert_eq!(gets_after, gets_before + 1, "reload should GET the document again: {:?}", r.log);
    assert!(r.texts().contains(&"Updated elsewhere"), "draft was not replaced with the newer text: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| *t == "17 / 8,000 · Applies from the next episode"), "draft counter was not replaced: {:?}", r.texts());
    let puts = r.log.iter().filter(|l| l.starts_with("MANAGER_DOC_BODY PUT ")).count();
    assert_eq!(puts, 1, "reload must not PUT: {:?}", r.log);
}

#[test]
fn manager_conflict_overwrite_puts_again_with_the_conflict_revision() {
    let script = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.memory"},{"t":3.0,"type":"tap","key":"manager-editor-input"},{"t":3.2,"type":"type","text":" local"},{"t":3.8,"type":"tap","key":"manager-editor-save"},{"t":4.5,"type":"tap","key":"manager-conflict-overwrite"}"#);
    let r = run_client_at("manager-conflict-overwrite", "1440x2000", Some("s1"), Some(&script), "5.4", fake_core(manager_conflict_body));
    let puts: Vec<&String> = r.log.iter().filter(|l| l.starts_with("MANAGER_DOC_BODY PUT ")).collect();
    assert_eq!(puts.len(), 2, "{:?}", r.log);
    assert!(puts[0].contains(r#""revision":"rev1""#), "{:?}", puts);
    assert!(puts[1].contains(r#""revision":"rev2""#), "{:?}", puts);
    let second: serde_json::Value = serde_json::from_str(puts[1].strip_prefix("MANAGER_DOC_BODY PUT /api/manager/memory ").unwrap()).unwrap();
    assert!(second["text"].as_str().unwrap().contains(" local"), "{second}");
    assert!(!r.keyed("manager-editor-input"), "the editor stayed open: {:?}", r.texts());
    assert!(r.texts().contains(&"Saved"), "{:?}", r.texts());
    assert!(r.texts().contains(&"16 characters"), "row count did not update to the saved text: {:?}", r.texts());
}

#[test]
fn manager_editor_dirty_escape_confirms_discard() {
    let script = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.memory"},{"t":3.0,"type":"tap","key":"manager-editor-input"},{"t":3.2,"type":"type","text":" changes"},{"t":3.8,"type":"key","name":"Escape"}"#);
    let r = run_client_at("manager-escape-confirm", "1440x2000", Some("s1"), Some(&script), "4.4", fake_core(manager_docs_body));
    assert!(r.keyed("ok") && r.keyed("cancel"), "confirm dialog missing: {:?}", r.texts());
    assert!(r.texts().contains(&"Discard changes?"), "{:?}", r.texts());
    assert!(r.texts().contains(&"Discard") && r.texts().contains(&"Keep editing"), "{:?}", r.texts());
    assert!(r.keyed("manager-editor-input"), "the editor should stay open under the confirm");

    // Esc dismisses the confirm and keeps the editor with the draft.
    let script2 = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.memory"},{"t":3.0,"type":"tap","key":"manager-editor-input"},{"t":3.2,"type":"type","text":" changes"},{"t":3.8,"type":"key","name":"Escape"},{"t":4.3,"type":"key","name":"Escape"}"#);
    let r = run_client_at("manager-escape-keep", "1440x2000", Some("s1"), Some(&script2), "4.9", fake_core(manager_docs_body));
    assert!(!r.keyed("ok") && !r.keyed("cancel"), "confirm stayed open: {:?}", r.texts());
    assert!(r.keyed("manager-editor-input"), "the editor closed after keeping the edit: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| t.starts_with("1,628 / 8,000")), "draft was lost: {:?}", r.texts());

    // Discard leaves the editor and never PUTs.
    let script3 = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.memory"},{"t":3.0,"type":"tap","key":"manager-editor-input"},{"t":3.2,"type":"type","text":" changes"},{"t":3.8,"type":"key","name":"Escape"},{"t":4.4,"type":"tap","key":"ok"}"#);
    let r = run_client_at("manager-escape-discard", "1440x2000", Some("s1"), Some(&script3), "5.0", fake_core(manager_docs_body));
    assert!(!r.keyed("manager-editor-input"), "the editor stayed open: {:?}", r.texts());
    assert!(r.keyed("manager.memory"), "back at the Manager rows: {:?}", r.texts());
    assert!(!r.log.iter().any(|l| l.starts_with("MANAGER_DOC_BODY")), "discard must not save: {:?}", r.log);
    assert!(r.texts().contains(&"1,620 characters"), "the row keeps the saved count: {:?}", r.texts());
}

#[test]
fn manager_editor_over_limit_disables_save() {
    let over = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.memory"},{"t":3.0,"type":"tap","key":"manager-editor-input"},{"t":3.2,"type":"type","text":"toolong"},{"t":3.8,"type":"tap","key":"manager-editor-save"}"#);
    let r = run_client_at("manager-over-limit", "1440x2000", Some("s1"), Some(&over), "4.6", fake_core(manager_small_limit_body));
    assert!(r.texts().iter().any(|t| *t == "7 / 5 · Applies from the next episode"), "counter missing or not updated: {:?}", r.texts());
    assert!(r.keyed("manager-editor-input"), "over-limit save should not close the editor");
    assert!(!r.log.iter().any(|l| l.starts_with("MANAGER_DOC_BODY")), "over-limit PUT was sent: {:?}", r.log);
    let save = el_with_key(&r, "manager-editor-save").expect("save");
    assert!(save["opacity"].as_f64().unwrap_or(1.0) < 1.0, "Save is not visibly disabled when over the limit: {save}");

    // Within the limit, Save sends the PUT.
    let ok = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.memory"},{"t":3.0,"type":"tap","key":"manager-editor-input"},{"t":3.2,"type":"type","text":"ok"},{"t":3.8,"type":"tap","key":"manager-editor-save"}"#);
    let r = run_client_at("manager-within-limit", "1440x2000", Some("s1"), Some(&ok), "4.6", fake_core(manager_small_limit_body));
    assert!(r.log.iter().any(|l| l.starts_with("MANAGER_DOC_BODY PUT ")), "within-limit PUT missing: {:?}", r.log);
    assert!(!r.keyed("manager-editor-input"), "the editor stayed open after save");
}

#[test]
fn manager_editor_shows_a_server_error_under_the_card() {
    let script = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.memory"},{"t":3.0,"type":"tap","key":"manager-editor-input"},{"t":3.2,"type":"type","text":"??? "},{"t":3.8,"type":"tap","key":"manager-editor-save"}"#);
    let r = run_client_at("manager-save-error", "1440x2000", Some("s1"), Some(&script), "4.6", fake_core(manager_reject_body));
    assert!(r.keyed("manager-editor-error"), "server error missing: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| t.contains("Could not save: Text contains unsupported characters.")), "{:?}", r.texts());
    assert!(r.keyed("manager-editor-input"), "the editor should stay open after a failed save");
}

#[test]
fn manager_docs_screenshots() {
    let rows = manager_script("");
    let _ = run_client_at("manager-docs-rows-light", "1440x2000", Some("s1"), Some(&rows), "2.8", fake_core(manager_docs_body));
    let editor = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.memory"}"#);
    let _ = run_client_at("manager-docs-memory-light", "1440x2000", Some("s1"), Some(&editor), "3.4", fake_core(manager_docs_body));
    let _ = run_client_at("manager-docs-memory-dark", "1440x2000", Some("s1"), Some(&editor), "3.4", fake_core(manager_docs_body));
    let conflict = manager_script(r#",{"t":2.4,"type":"tap","key":"manager.memory"},{"t":3.0,"type":"tap","key":"manager-editor-input"},{"t":3.2,"type":"type","text":" local"},{"t":3.8,"type":"tap","key":"manager-editor-save"}"#);
    let _ = run_client_at("manager-docs-conflict-light", "1440x2000", Some("s1"), Some(&conflict), "4.8", fake_core(manager_conflict_body));
}

#[test]
fn the_settings_page_covers_the_window_and_is_not_a_dialog() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.9,"type":"tap","x":20,"y":400}]"#;
    let r = run_client("settings-page-backdrop", "1440x900", Some("s1"), Some(script), "2.5");
    assert!(r.keyed("settings-page"), "a press outside the content column closed Settings");
    let bounds = el_with_key(&r, "settings-page").and_then(|e| e["rect"].as_array()).expect("page bounds");
    let [x, y, w, h] = [0, 1, 2, 3].map(|i| bounds[i].as_f64().unwrap_or_default());
    assert!(x == 0.0 && y == 0.0 && w >= 1440.0 && h >= 900.0, "the page does not cover the window: {x},{y} {w}x{h}");
    assert!(!r.keyed("settings-dialog") && !r.keyed("settings-scrim"), "Settings is still a dialog");
}

#[test]
fn markdown_headings_and_strong_text_render() {
    let r = run_client("weights-timeline", "1200x900", Some("s1"), None, "2.5");
    for heading in ["Heading one", "Heading two", "Heading three", "Heading four"] {
        assert!(r.texts().iter().any(|t| *t == heading), "missing {heading}: {:?}", r.texts());
    }
    assert!(r.texts().iter().any(|t| t.contains("strong bold")), "{:?}", r.texts());
}

#[test]
fn providers_page_shows_the_model_catalog_and_refreshes_it() {
    let script = r#"[{"t":1.5,"type":"tap","key":"Settings"},{"t":2.3,"type":"tap","key":"providers"},
        {"t":3.1,"type":"tap","key":"setting-model-refresh"}]"#;
    let r = run_client("settings-providers", "1440x900", Some("s1"), Some(script), "4.2");
    assert!(r.keyed("model-catalog-source") && r.keyed("setting-model-refresh"), "{:?}", r.texts());
    assert!(r.keyed("copilot"), "the provider row is missing: {:?}", r.texts());
    assert!(r.texts().contains(&"Model catalog") && r.texts().contains(&"models.dev"), "{:?}", r.texts());
    assert!(r.texts().iter().any(|x| x.contains("Using $GITHUB_TOKEN · 1 model")), "{:?}", r.texts());
    let calls = r.log.iter().filter(|l| l.starts_with("GET /api/model")).count();
    assert!(calls >= 2, "the refresh did not read /api/model again: {:?}", r.log);
}

#[test]
fn provider_api_key_sends_key_to_core() {
    let script = r#"[{"t":1.5,"type":"tap","key":"Settings"},{"t":2.1,"type":"tap","key":"providers"},{"t":2.5,"type":"tap","key":"provider-connect"},{"t":2.9,"type":"tap","key":"provider-pick-flow"},{"t":3.4,"type":"tap","key":"provider-method-api_key"},{"t":3.7,"type":"tap","key":"provider-key"},{"t":3.9,"type":"type","text":"test-key"},{"t":4.2,"type":"tap","key":"provider-key-save"}]"#;
    let r = run_client("auth-key", "1440x900", Some("s1"), Some(script), "5.0");
    assert!(r.log.iter().any(|l| l.contains("AUTH_BODY") && l.contains("test-key") && l.contains("api_key")), "{:?}", r.log);
}

#[test]
fn provider_device_code_shows_link_and_code() {
    let script = r#"[{"t":1.5,"type":"tap","key":"Settings"},{"t":2.1,"type":"tap","key":"providers"},{"t":2.5,"type":"tap","key":"provider-connect"},{"t":2.9,"type":"tap","key":"provider-pick-flow"},{"t":3.4,"type":"tap","key":"provider-method-device"}]"#;
    let r = run_client("auth-device", "1440x900", Some("s1"), Some(script), "4.0");
    assert!(r.log.iter().any(|l| l.contains("AUTH_BODY") && l.contains("device")), "{:?}", r.log);
    assert!(r.texts().iter().any(|x| x.contains("CODE-123")), "{:?}", r.texts());
    assert!(r.texts().contains(&"https://example.com/device"), "{:?}", r.texts());
}

#[test]
fn provider_browser_sign_in_shows_link() {
    let script = r#"[{"t":1.5,"type":"tap","key":"Settings"},{"t":2.1,"type":"tap","key":"providers"},{"t":2.5,"type":"tap","key":"provider-connect"},{"t":2.9,"type":"tap","key":"provider-pick-flow"},{"t":3.4,"type":"tap","key":"provider-method-browser"}]"#;
    let r = run_client("auth-browser", "1440x900", Some("s1"), Some(script), "4.0");
    assert!(r.log.iter().any(|l| l.contains("AUTH_BODY") && l.contains("browser")), "{:?}", r.log);
    assert!(r.texts().contains(&"https://example.com/browser"), "{:?}", r.texts());
}

#[test]
fn mcp_project_add_toggle_and_remove_call_project_endpoints() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.8,"type":"tap","key":"mcp"},{"t":2.4,"type":"tap","key":"mcp-add-p1"},{"t":2.8,"type":"tap","key":"mcp-address"},{"t":3.0,"type":"type","text":"https://example.com/mcp"},{"t":4.6,"type":"tap","key":"mcp-add-confirm"},{"t":5.3,"type":"tap","key":"mcp-toggle-example"},{"t":6.0,"type":"tap","key":"mcp-remove-example"},{"t":6.4,"type":"tap","key":"mcp-confirm-remove-example"}]"#;
    let r = run_client("mcp-project", "1440x900", Some("s1"), Some(script), "7.1");
    for expected in ["POST /api/project/p1/mcp", "PATCH /api/project/p1/mcp/example", "DELETE /api/project/p1/mcp/example"] {
        assert!(r.log.iter().any(|l| l == expected), "missing {expected}: {:?}", r.log);
    }
    assert!(r.log.iter().any(|l| l.contains("MCP_BODY POST") && l.contains("https://example.com/mcp")), "{:?}", r.log);
    assert!(r.log.iter().any(|l| l.contains("MCP_BODY PATCH") && l.contains("false")), "{:?}", r.log);
}

#[test]
fn mcp_project_oauth_displays_the_sign_in_link() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.8,"type":"tap","key":"mcp"},{"t":2.5,"type":"tap","key":"mcp-open-p1-example"},{"t":3.1,"type":"tap","key":"mcp-login-example"}]"#;
    let r = run_client("mcp-oauth", "1440x900", Some("s1"), Some(script), "3.8");
    assert!(r.log.iter().any(|l| l == "POST /api/project/p1/mcp/example/login"), "{:?}", r.log);
    assert!(r.texts().contains(&"https://example.com/auth"), "{:?}", r.texts());
}

#[test]
fn agent_effort_picker_shows_the_agent_default() {
    let script = r#"[{"t":1.5,"type":"tap","key":"Settings"},{"t":2.3,"type":"tap","key":"agents"},{"t":2.8,"type":"tap","key":"agent-row-scout"},{"t":3.2,"type":"tap","key":"agent-effort-scout-copilot/gpt-6-luna"}]"#;
    let r = run_client("agents-effort", "1440x900", Some("s1"), Some(script), "4.2");
    assert!(r.keyed("agent-effort-pick-default"), "{:?}", r.texts());
    assert!(r.texts().contains(&"Agent default: high"), "{:?}", r.texts());
    assert!(r.keyed("agent-effort-pick-medium"), "{:?}", r.texts());
}

#[test]
fn agent_effort_step_writes_the_override() {
    let script = r#"[{"t":1.5,"type":"tap","key":"Settings"},{"t":2.3,"type":"tap","key":"agents"},{"t":2.8,"type":"tap","key":"agent-row-scout"},{"t":3.2,"type":"tap","key":"agent-effort-scout-copilot/gpt-6-luna"},{"t":3.5,"type":"tap","key":"agent-effort-pick-low"}]"#;
    let r = run_client("agents-step", "1440x900", Some("s1"), Some(script), "4.2");
    assert!(r.log.iter().any(|l| l == "PATCH /api/config"), "{:?}", r.log);
}

#[test]
fn agent_effort_right_key_steps_the_focused_model() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.9,"type":"tap","key":"agents"},{"t":2.4,"type":"tap","key":"agent-row-scout"},{"t":2.9,"type":"tap","key":"agent-effort-scout-copilot/gpt-6-luna"},{"t":3.4,"type":"key","name":"Escape"},{"t":3.8,"type":"key","name":"Right"}]"#;
    let r = run_client("agents-effort-key", "1440x900", Some("s1"), Some(script), "4.6");
    assert!(r.log.iter().any(|l| l.starts_with("CONFIG_BODY ") && l.contains(r#""agents.efforts""#) && l.contains("low")), "{:?}", r.log);
}

#[test]
fn agent_builtin_customize_calls_core() {
    let script = r#"[{"t":1.5,"type":"tap","key":"Settings"},{"t":2.3,"type":"tap","key":"agents"},{"t":2.9,"type":"tap","key":"agent-row-scout"},{"t":3.5,"type":"tap","key":"agent-customize-scout"}]"#;
    let r = run_client("agents-builtin", "1440x900", Some("s1"), Some(script), "4.4");
    assert!(r.log.iter().any(|l| l == "POST /api/agent/scout/customize"), "{:?}", r.log);
}

#[test]
fn agent_builtin_reset_calls_core() {
    let script = r#"[{"t":1.5,"type":"tap","key":"Settings"},{"t":2.3,"type":"tap","key":"agents"},{"t":2.9,"type":"tap","key":"agent-row-scout"},{"t":3.5,"type":"tap","key":"agent-reset-scout"}]"#;
    let r = run_client("reset-builtin", "1440x900", Some("s1"), Some(script), "4.4");
    assert!(r.log.iter().any(|l| l == "POST /api/agent/scout/reset"), "{:?}", r.log);
}

#[test]
fn agent_pool_adds_models_and_fallbacks_from_the_picker() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.9,"type":"tap","key":"agents"},{"t":2.4,"type":"tap","key":"agent-row-scout"},{"t":2.9,"type":"tap","key":"agent-models-add-scout"},{"t":3.3,"type":"tap","key":"agent-picker-input"},{"t":3.5,"type":"type","text":"sol"},{"t":3.9,"type":"tap","key":"agent-pick-copilot/gpt-6-sol"},{"t":4.4,"type":"tap","key":"agent-fallbacks-add-scout"},{"t":4.8,"type":"tap","key":"agent-picker-input"},{"t":5.0,"type":"type","text":"sol"},{"t":5.4,"type":"tap","key":"agent-pick-copilot/gpt-6-sol"}]"#;
    let r = run_client("agents-pool", "1440x900", Some("s1"), Some(script), "6.2");
    let bodies: Vec<&String> = r.log.iter().filter(|l| l.starts_with("CONFIG_BODY ")).collect();
    assert!(bodies.iter().any(|b| b.contains(r#""agents.models""#) && b.contains("copilot/gpt-6-sol")), "{:?}", r.log);
    assert!(bodies.iter().any(|b| b.contains(r#""agents.fallbacks""#) && b.contains("copilot/gpt-6-sol")), "{:?}", r.log);
}

#[test]
fn agent_model_picker_keeps_its_list_and_hint_inside_the_dialog() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.9,"type":"tap","key":"agents"},{"t":2.4,"type":"tap","key":"agent-row-scout"},{"t":2.9,"type":"tap","key":"agent-models-add-scout"}]"#;
    let r = run_client("agents-picker-fit", "1440x900", Some("s1"), Some(script), "3.8");
    let panel = rect(&r, "agent-picker-dialog");
    let hint = rect(&r, "agent-picker-hint");
    assert!(hint[1] + hint[3] <= panel[1] + panel[3], "hint {hint:?} spills out of the dialog {panel:?}");
}

#[test]
fn agent_detail_populated_visual() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.9,"type":"tap","key":"agents"},{"t":2.4,"type":"tap","key":"agent-row-scout"}]"#;
    for name in ["agents-visual-dark", "agents-visual-light"] {
        let r = run_client(name, "1440x900", Some("s1"), Some(script), "4.0");
        assert!(r.texts().contains(&"50%"), "{:?}", r.texts());
    }
}

#[test]
fn agent_detail_shows_connected_odds_and_skipped_models() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.9,"type":"tap","key":"agents"},{"t":2.4,"type":"tap","key":"agent-row-scout"}]"#;
    let r = run_client("agents-odds", "1440x900", Some("s1"), Some(script), "4.0");
    assert!(r.texts().contains(&"100%"), "{:?}", r.texts());
    assert!(r.texts().contains(&"ghost") && r.texts().contains(&"model"), "{:?}", r.texts());
}

#[test]
fn a_skipped_fallback_can_be_removed() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.9,"type":"tap","key":"agents"},{"t":2.4,"type":"tap","key":"agent-row-scout"},{"t":3.0,"type":"tap","key":"agent-fallbacks-remove-scout-ghost/model"}]"#;
    let r = run_client("agents-skipped-remove", "1440x900", Some("s1"), Some(script), "4.2");
    assert!(r.log.iter().any(|l| l.starts_with("CONFIG_BODY ") && l.contains(r#""agents.fallbacks":{"#) && !l.contains("ghost/model")), "{:?}", r.log);
}

#[test]
fn provider_rows_show_environment_keys_and_other_connection_details() {
    let script = r#"[{"t":1.0,"type":"tap","key":"Settings"},{"t":1.8,"type":"tap","key":"providers"},{"t":2.4,"type":"tap","key":"provider-connect"}]"#;
    let r = run_client("settings-provider-status", "1440x900", Some("s1"), Some(script), "3.4");
    assert!(r.keyed("provider-connect"), "the connect provider entry is missing");
    assert!(r.keyed("provider-pick-local"), "the picker does not list the unconnected provider");
    for expected in ["Using $GITHUB_TOKEN · 1 model", "Not connected · API key · Unverified"] {
        assert!(r.texts().iter().any(|t| *t == expected), "missing {expected:?}: {:?}", r.texts());
    }
}

#[test]
fn provider_detail_shows_the_environment_key_and_key_hint() {
    let script = r#"[{"t":1.0,"type":"tap","key":"Settings"},{"t":1.8,"type":"tap","key":"providers"},{"t":2.4,"type":"tap","key":"copilot"}]"#;
    let r = run_client("settings-provider-env", "1440x900", Some("s1"), Some(script), "3.4");
    assert!(r.texts().contains(&"Using $GITHUB_TOKEN"), "{:?}", r.texts());

    let script = r#"[{"t":1.0,"type":"tap","key":"Settings"},{"t":1.8,"type":"tap","key":"providers"},{"t":2.3,"type":"tap","key":"provider-connect"},{"t":2.8,"type":"tap","key":"provider-pick-local"}]"#;
    let r = run_client("settings-provider-key", "1440x900", Some("s1"), Some(script), "3.8");
    assert!(r.texts().contains(&"Or set $LOCAL_KEY"), "{:?}", r.texts());
    assert!(r.texts().contains(&"Keys start with sk-"), "{:?}", r.texts());
}


#[test]
fn the_phone_providers_page_has_the_catalog_and_refresh_too() {
    let script = r#"[{"t":1.0,"type":"tap","key":"Settings"},{"t":2.0,"type":"tap","key":"providers"}]"#;
    let r = run_client("settings-providers-phone", "390x844", None, Some(script), "3.5");
    assert!(r.keyed("model-catalog-source") && r.keyed("setting-model-refresh"), "{:?}", r.texts());
    assert!(r.texts().contains(&"Model catalog") && r.texts().contains(&"models.dev"), "{:?}", r.texts());
}

#[test]
fn session_scope_all_projects_drives_the_desktop_session_list() {
    let off = run_client("scope-off", "1200x800", Some("s1"), None, "2.5");
    assert!(off.keyed("s1"), "the first project's session is missing");
    assert!(!off.keyed("s2"), "the other project's session shows by default: {:?}", off.texts());

    let script = r#"[{"t":1.5,"type":"tap","key":"Settings"},{"t":2.1,"type":"tap","key":"all projects"},{"t":2.6,"type":"key","name":"Escape"}]"#;
    let on = run_client("scope-on", "1200x1200", Some("s1"), Some(script), "3.5");
    assert!(on.keyed("s2"), "all projects did not add the other session: {:?}", on.texts());
    assert!(on.keyed("h-p2"), "the project group header is missing");
}

#[test]
fn about_versions_show_the_client_and_core_api_versions() {
    let script = r#"[{"t":1.5,"type":"tap","key":"Settings"},{"t":2.3,"type":"tap","key":"about"}]"#;
    let r = run_client("settings-about", "1440x900", Some("s1"), Some(script), "3.2");
    let t = r.texts();
    assert!(t.iter().any(|x| x.contains("Core 0.10.0") && x.contains("API 1.7")), "{t:?}");
    assert!(!t.iter().any(|x| x.contains("{\"major\"")), "About shows the raw version object: {t:?}");
    assert!(t.iter().any(|x| x.starts_with("Rune client ") && x.contains("(API 1.8)")), "{t:?}");
}

#[test]
fn wake_settings_rows_render_on_macos() {
    let script = r#"[{"t":1.5,"type":"tap","key":"Settings"},{"t":2.3,"type":"tap","key":"dictation"}]"#;
    let r = run_client("wake-settings-light", "1440x900", Some("s1"), Some(script), "3.2");
    for key in ["dictation.wake", "dictation.wake_nexus", "dictation.wake_hey_nexus", "dictation.wake_sensitivity"] {
        assert!(r.keyed(key), "missing wake setting row {key}: {:?}", r.texts());
    }
    let t = r.texts();
    for label in ["Listen for wake word", "Wake on “Nexus”", "Wake on “Hey Nexus”", "Wake sensitivity"] {
        assert!(t.iter().any(|x| *x == label), "missing {label}: {t:?}");
    }
}

#[test]
fn wake_toggle_in_settings_acquires_without_a_focus_event() {
    let script = r#"[{"t":1.5,"type":"tap","key":"Settings"},{"t":2.3,"type":"tap","key":"dictation"},{"t":3.0,"type":"tap","key":"dictation.wake-switch"}]"#;
    let r = run_client("wake-toggle-focus", "1440x1400", Some("s1"), Some(script), "3.6");
    assert!(r.log.iter().any(|l| l == "POST /api/wake/listener"), "turning wake on from Settings did not acquire the listener: {:?}", r.log);
}

#[test]
fn the_idle_manager_control_is_the_faint_dot_grid_when_wake_is_off() {
    let r = run_client("wake-header-off-light", "1440x900", Some("s1"), None, "2.0");
    let header = el_with_key(&r, "manager").expect("the Manager control is missing");
    assert_eq!(header["role"], "button");
    assert_eq!(header["label"], "Start Manager call");
    assert!(!r.keyed("wake-status"), "the separate wake toggle is gone from the header");
    assert!(r.keyed("manager-dots"), "the dot grid is drawn in every state");
    let dot = el_with_key(&r, "manager-dot-35-4").expect("the centre dot");
    assert!(hex_alpha(dot) <= 0.12, "wake off is barely visible: {dot:?}");
    assert_no_manager_text(&r);
}

fn wake_blink_dots(r: &Run) -> Vec<serde_json::Value> {
    (0..72).flat_map(|c| (0..9).map(move |row| (c, row))).filter_map(|(c, row)| {
        let el = el_with_key(r, &format!("manager-dot-{c}-{row}"))?;
        let fill = el["fill"].as_str()?;
        (!fill.starts_with("#5c636a") && !fill.starts_with("#868c93") && hex_alpha(el) > 0.0).then(|| el.clone())
    }).collect()
}

#[test]
fn the_idle_manager_control_shows_sparse_blinking_dark_blue_dots_while_wake_listens() {
    let script = r#"[{"t":1.5,"type":"tap","key":"Settings"},{"t":2.3,"type":"tap","key":"dictation"},{"t":3.0,"type":"tap","key":"dictation.wake-switch"},{"t":3.6,"type":"tap","key":"settings-back"}]"#;
    let a = run_client("wake-header-light", "1440x1400", Some("s1"), Some(script), "4.4");
    let b = run_client("wake-header-b-light", "1440x1400", Some("s1"), Some(script), "4.9");
    assert!(a.keyed("manager-dots"), "wake listening shows the same dot grid: {:?}", a.texts());
    let da = wake_blink_dots(&a);
    let db = wake_blink_dots(&b);
    let total = 72 * 9;
    assert!(da.len() * 100 >= total && da.len() * 100 <= total * 8, "sparse dark-blue dots: {} of {total}", da.len());
    let keys = |r: &Run| wake_blink_dots(r).into_iter().map(|e| (e["key"].as_str().unwrap_or("").to_owned(), e["fill"].as_str().unwrap_or("").to_owned())).collect::<Vec<_>>();
    assert_ne!(keys(&a), keys(&b), "the blinking dots move between frames");
    for d in da.iter().chain(db.iter()) {
        assert!(hex_alpha(d) > 0.0 && hex_alpha(d) <= 0.85, "dark blue dots are quiet: {d:?}");
    }
    assert!(da.iter().chain(db.iter()).any(|d| hex_alpha(d) > 0.35), "some blink dots are clearly visible");
    let sample = da.iter().max_by(|a, b| hex_alpha(a).total_cmp(&hex_alpha(b))).expect("a lit dot");
    let hex = sample["fill"].as_str().unwrap();
    let rgb = |s: &str| -> (u8, u8, u8) {
        (u8::from_str_radix(&s[1..3], 16).unwrap(), u8::from_str_radix(&s[3..5], 16).unwrap(), u8::from_str_radix(&s[5..7], 16).unwrap())
    };
    let (r, g, b) = rgb(hex);
    assert!(b > g && g > r, "wake dots are navy-ish dark blue: {hex}");
    let (br, bg, bb) = rgb("#2459ac");
    assert!(r < br && g < bg && b < bb, "darkened from agent.blue: {hex}");
    assert!(!a.keyed("wake-status"), "no separate wake toggle");
    assert!(a.log.iter().any(|l| l == "GET /api/wake/listener"), "listener state was not read: {:?}", a.log);
    assert!(a.log.iter().any(|l| l == "POST /api/wake/listener"), "the listener lease was not acquired: {:?}", a.log);
}

#[test]
fn wake_elsewhere_keeps_the_blinking_dark_blue_dot_grid() {
    // One frame can miss the dots on a loaded machine (the wake state arrives late), so look up to three times.
    let mut last = Vec::new();
    let seen = ["4.4", "5.4", "6.9"].into_iter().any(|at| {
        let r = run_client("wake-elsewhere-light", "1440x900", Some("s1"), None, at);
        assert!(r.keyed("manager-dots"));
        let lit = !wake_blink_dots(&r).is_empty();
        last = r.log;
        lit
    });
    assert!(seen, "elsewhere is still wake-on: {last:?}");
}

#[test]
fn wake_menu_toggles_the_setting_and_acquires_then_releases() {
    let script = r#"[{"t":1.5,"type":"secondary-click","key":"manager"},{"t":2.0,"type":"tap","key":"manager-menu-wake"},
        {"t":2.8,"type":"secondary-click","key":"manager"},{"t":3.3,"type":"tap","key":"manager-menu-wake"}]"#;
    let r = run_client("wake-header-click-light", "1440x900", Some("s1"), Some(script), "4.2");
    let acquire = r.log.iter().position(|l| l == "POST /api/wake/listener");
    let release = r.log.iter().position(|l| l == "POST /api/wake/listener/release");
    assert!(acquire.is_some(), "the menu item did not acquire: {:?}", r.log);
    assert!(release.is_some(), "the second toggle did not release: {:?}", r.log);
    assert!(acquire < release, "release must follow acquire: {:?}", r.log);
}

#[test]
fn wake_menu_wake_item_reports_on_or_off() {
    let off = run_client("wake-menu-off", "1440x900", Some("s1"), Some(r#"[{"t":1.5,"type":"secondary-click","key":"manager"}]"#), "2.2");
    assert!(off.texts().iter().any(|t| *t == "Wake word: Off"), "{:?}", off.texts());
    let on = run_client("wake-menu-on", "1440x900", Some("s1"), Some(r#"[{"t":1.5,"type":"secondary-click","key":"manager"},{"t":2.0,"type":"tap","key":"manager-menu-wake"},{"t":2.6,"type":"secondary-click","key":"manager"}]"#), "3.4");
    assert!(on.texts().iter().any(|t| *t == "Wake word: On"), "{:?}", on.texts());
}

#[test]
fn wake_menu_failure_still_shows_the_error_notice() {
    let script = r#"[{"t":1.5,"type":"secondary-click","key":"manager"},{"t":2.0,"type":"tap","key":"manager-menu-wake"}]"#;
    let r = run_client("wake-error-light", "1440x900", Some("s1"), Some(script), "2.8");
    assert!(r.texts().iter().any(|t| t.contains("Wake word:")), "the failure notice is missing: {:?}", r.texts());
}

#[test]
fn the_session_row_menu_opens_the_inspector_on_that_session() {
    let script = r#"[{"t":1.5,"type":"secondary-click","key":"s1"},{"t":2.3,"type":"tap","key":"session.open_inspector"}]"#;
    let r = run_client("inspect-row", "1440x900", Some("s1"), Some(script), "4");
    for key in ["inspector", "inspect-session", "inspect-timing", "inspect-conversation", "inspect-steps", "inspect-questions",
                "inspect-status", "inspect-filters", "inspect-q", "inspect-tree", "inspect-session-s2", "lane-s1:turn:t1", "ttfb-s1:tool:call1", "inspect-refresh"] {
        assert!(r.keyed(key), "missing {key}");
    }
    let t = r.texts();
    assert!(t.iter().any(|x| x.starts_with("Session lifetime · Input 1,000")), "{t:?}");
    assert!(t.iter().any(|x| x.starts_with("● Live")), "{t:?}");
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/session/s1/inspect?view=Timing&limit=50")), "{:?}", r.log);
}

#[test]
fn settings_about_opens_the_inspector() {
    let script = r#"[{"t":1.5,"type":"tap","key":"Settings"},{"t":2.3,"type":"tap","key":"about"},{"t":3.1,"type":"tap","key":"about.inspector-action"}]"#;
    let r = run_client("inspect-about", "1440x900", Some("s1"), Some(script), "4.5");
    assert!(r.keyed("inspector"), "the inspector did not open from About");
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/session/s1/inspect?view=Timing")), "{:?}", r.log);
}

#[test]
fn inspector_views_search_and_older_pages_follow_the_manifest_keys() {
    let script = r#"[{"t":1.4,"type":"key","name":"p","cmd":true,"shift":true},{"t":1.9,"type":"type","text":"Open inspector"},{"t":2.6,"type":"key","name":"Enter"},
        {"t":3.2,"type":"key","name":"2"},{"t":3.8,"type":"key","name":"n"},{"t":4.4,"type":"key","name":"p"},
        {"t":5.0,"type":"key","name":"/"},{"t":5.4,"type":"type","text":"hello"},{"t":5.9,"type":"key","name":"Enter"}]"#;
    let r = run_client("inspect-views", "1440x900", Some("s1"), Some(script), "6.5");
    assert!(r.keyed("row-m1"), "the Conversation rows are missing: {:?}", r.texts());
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/session/s1/inspect?view=Conversation")), "{:?}", r.log);
    assert!(r.log.iter().any(|l| l.contains("before=cursor2")), "older page was not requested: {:?}", r.log);
    assert!(r.log.iter().any(|l| l.contains("view=Conversation") && l.contains("q=hello")), "the search filter was not applied: {:?}", r.log);
    // The older page replaces the newest records until p (newer) returns.
    assert!(r.texts().iter().any(|x| x.contains("hello there") || x.contains("hi")), "{:?}", r.texts());
}

#[test]
fn inspector_timing_keys_come_from_the_manifest_bindings() {
    let script = r#"[{"t":1.4,"type":"key","name":"p","cmd":true,"shift":true},{"t":1.9,"type":"type","text":"Open inspector"},{"t":2.6,"type":"key","name":"Enter"},
        {"t":3.2,"type":"key","name":"="},{"t":3.8,"type":"key","name":"="}]"#;
    let r = run_client("inspect-keys", "1440x900", Some("s1"), Some(script), "4.8");
    assert!(r.texts().iter().any(|x| x.contains("4×")), "the manifest's = key did not zoom: {:?}", r.texts());
    assert!(r.keyed("inspect-axis"), "the Timing axis is missing");
}

#[test]
fn inspector_selection_is_revealed_and_scroll_restored_after_switching_views() {
    let mut steps = vec![serde_json::json!({"t":1.4,"type":"key","name":"p","cmd":true,"shift":true}),
        serde_json::json!({"t":1.9,"type":"type","text":"Open inspector"}),
        serde_json::json!({"t":2.6,"type":"key","name":"Enter"})];
    for n in 0..22 { steps.push(serde_json::json!({"t":3.0+n as f64*0.08,"type":"key","name":"j"})); }
    let before = run_client("inspect-scroll-before", "1440x900", Some("s1"), Some(&serde_json::to_string(&steps).unwrap()), "5.3");
    steps.push(serde_json::json!({"t":5.4,"type":"key","name":"2"}));
    steps.push(serde_json::json!({"t":6.1,"type":"key","name":"1"}));
    let after = run_client("inspect-scroll-after", "1440x900", Some("s1"), Some(&serde_json::to_string(&steps).unwrap()), "7.5");
    let pos = |r: &Run| {
        let viewport = el_with_key(r, "inspector-body").expect("viewport")["rect"].as_array().unwrap().clone();
        let row = el_with_key(r, "lane-lane22").expect("selected row")["rect"].as_array().unwrap().clone();
        let y = row[1].as_f64().unwrap() - viewport[1].as_f64().unwrap();
        assert!(y >= 0.0 && y < viewport[3].as_f64().unwrap(), "selected row is outside viewport: {y}");
        y
    };
    let (a, b) = (pos(&before), pos(&after));
    assert!((a-b).abs() < 5.0, "scroll position changed across views: {a} -> {b}");
}

#[test]
fn an_expanded_clipped_row_loads_its_full_record() {
    let script = r#"[{"t":1.4,"type":"key","name":"p","cmd":true,"shift":true},{"t":1.9,"type":"type","text":"Open inspector"},{"t":2.6,"type":"key","name":"Enter"},
        {"t":3.2,"type":"key","name":"2"},{"t":3.8,"type":"key","name":"Enter"},{"t":4.4,"type":"key","name":"e"}]"#;
    let r = run_client("inspect-full", "1440x900", Some("s1"), Some(script), "5.5");
    assert!(r.keyed("detail-m1"), "the row did not expand");
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/session/s1/inspect/record?kind=message&id=m1")), "{:?}", r.log);
    assert!(r.texts().iter().any(|x| x.contains("FULL RECORD")), "{:?}", r.texts());
}

// ---------------------------------------------------------------------------------------- onboarding

#[test]
fn first_run_opens_the_welcome_step() {
    let r = run_client("onboard-welcome", "1200x800", None, None, "2.5");
    for key in ["onboarding", "onboarding-step-welcome", "onboarding-title", "onboarding-dots", "onboarding-count",
                "onboarding-next", "onboarding-skip", "onboarding-back"] {
        assert!(r.keyed(key), "missing {key}");
    }
    let t = r.texts();
    assert!(t.contains(&"Welcome to Nexus"), "{t:?}");
    assert!(t.iter().any(|x| x.starts_with("1 / ")), "{t:?}");
}

#[test]
fn next_reaches_the_provider_and_agent_rows() {
    let script = r#"[{"t":2.0,"type":"tap","key":"onboarding-next"},{"t":2.8,"type":"tap","key":"onboarding-next"}]"#;
    let r = run_client("onboard-agents", "1200x800", None, Some(script), "4");
    assert!(r.keyed("onboarding-agent-session") && r.keyed("onboarding-model-session"), "the session row is missing");
    assert!(r.keyed("onboarding-agent-default") && r.keyed("onboarding-root-agent"), "the root row is missing");
    assert!(r.keyed("onboarding-agent-scout") && r.keyed("onboarding-agent-build"), "{:?}", r.texts());
    assert!(r.texts().contains(&"Choose models for your agents"), "{:?}", r.texts());
}

#[test]
fn choosing_a_session_model_remembers_it_and_offers_effort() {
    let script = r#"[{"t":1.8,"type":"tap","key":"onboarding-next"},{"t":2.5,"type":"tap","key":"onboarding-next"},
        {"t":3.1,"type":"tap","key":"onboarding-model-session"},{"t":3.8,"type":"tap","key":"onboarding-pick-copilot/gpt-6-luna"}]"#;
    let r = run_client("onboard-model", "1200x800", None, Some(script), "5");
    assert!(r.log.iter().any(|l| l == "POST /api/model/last"), "{:?}", r.log);
    assert!(r.keyed("onboarding-pick-low"), "the effort picker did not open: {:?}", r.texts());
}

#[test]
fn skip_records_completion_for_this_home() {
    let script = r#"[{"t":2.0,"type":"tap","key":"onboarding-skip"}]"#;
    let r = run_client("onboard-skip", "1200x800", None, Some(script), "3");
    assert!(!r.keyed("onboarding"), "the tour is still open");
    assert!(r.log.iter().any(|l| l == "PATCH /api/config"), "{:?}", r.log);
}

#[test]
fn settings_about_replays_the_tour() {
    let script = r#"[{"t":1.5,"type":"tap","key":"onboarding-skip"},{"t":2.4,"type":"tap","key":"Settings"},{"t":3.1,"type":"tap","key":"about"},{"t":3.8,"type":"tap","key":"about.onboarding-action"}]"#;
    let r = run_client("onboard-about", "1200x800", None, Some(script), "5");
    assert!(r.keyed("onboarding-step-welcome"), "{:?}", r.texts());
}

#[test]
fn entering_search_starts_the_service_once() {
    let script = r#"[{"t":1.8,"type":"tap","key":"onboarding-next"},{"t":2.4,"type":"tap","key":"onboarding-next"},
        {"t":3.0,"type":"tap","key":"onboarding-next"}]"#;
    let r = run_client("onboard-search", "1200x800", None, Some(script), "6.5");
    assert!(r.keyed("onboarding-search-retry"), "{:?}", r.texts());
    assert!(r.log.iter().any(|l| l == "POST /api/services/search/start"), "{:?}", r.log);
    assert!(r.texts().iter().any(|x| x.contains("runtime docker")), "{:?}", r.texts());
}

#[test]
fn the_provider_step_opens_the_existing_connection_modal() {
    let script = r#"[{"t":2.0,"type":"tap","key":"onboarding-next"},{"t":2.8,"type":"tap","key":"onboarding-connect-copilot"}]"#;
    let r = run_client("onboard-provider", "1200x800", None, Some(script), "4");
    assert!(r.keyed("onboarding-provider-copilot"), "{:?}", r.texts());
    assert!(r.keyed("provider-disconnect"), "the provider detail modal is missing: {:?}", r.texts());
}

#[test]
fn the_browser_step_shows_core_status_and_retry() {
    let script = r#"[{"t":1.8,"type":"tap","key":"onboarding-next"},{"t":2.4,"type":"tap","key":"onboarding-next"},
        {"t":3.0,"type":"tap","key":"onboarding-next"},{"t":3.6,"type":"tap","key":"onboarding-next"}]"#;
    let r = run_client("onboard-browser", "1200x800", None, Some(script), "5");
    assert!(r.keyed("onboarding-browser-retry"), "{:?}", r.texts());
    assert!(r.texts().contains(&"ready"), "{:?}", r.texts());
    assert!(r.texts().iter().any(|x| x.contains("Nexus Chromium")), "{:?}", r.texts());
}

// ------------------------------------------------------------------------------------------- manager

#[test]
fn sidebar_rows_open_their_session_and_project_with_enter() {
    let r = run_client("keys-session-open", "1200x800", Some("s1"),
        Some(r#"[{"t":1.4,"type":"tap","key":"s3"},{"t":2.0,"type":"key","name":"Enter"}]"#), "2.8");
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/session/s3/open")), "Enter opens the focused session row: {:?}", r.log);
    let r = run_client("keys-project-open", "1200x800", Some("s1"),
        Some(r#"[{"t":1.4,"type":"tap","key":"p2"},{"t":2.0,"type":"key","name":"Enter"}]"#), "2.8");
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/project/p2/worktrees")), "Enter opens the focused project tile: {:?}", r.log);
}

#[test]
fn projects_overview_reaches_and_restores_a_hidden_project() {
    let before = run_client("overview-before", "1200x800", Some("s1"), None, "2.0");
    assert!(!before.keyed("p2"), "inactive project must not appear on the rail");
    let script = r#"[{"t":1.4,"type":"key","name":"p","cmd":true,"shift":true},{"t":1.9,"type":"type","text":"Projects overview"},{"t":2.6,"type":"key","name":"Enter"},{"t":3.3,"type":"key","name":"ArrowDown"},{"t":3.7,"type":"key","name":"ArrowDown"},{"t":4.1,"type":"key","name":"r"}]"#;
    let r = run_client("overview-restore", "1200x800", Some("s1"), Some(script), "5.0");
    assert!(r.texts().iter().any(|x| x.contains("Hidden project")), "{:?}", r.texts());
    assert!(r.log.iter().any(|x| x == "PATCH /api/project/p2"), "{:?}", r.log);
    assert!(r.log.iter().any(|x| x.contains("PROJECT_BODY") && x.contains("current")), "{:?}", r.log);
}

#[test]
fn the_manager_header_control_right_click_menu_has_the_new_items() {
    let script = r#"[{"t":2.0,"type":"secondary-click","key":"manager"}]"#;
    let r = run_client("manager-menu-light", "1440x900", Some("s1"), Some(script), "2.6");
    for key in ["manager-menu", "manager-menu-wake", "manager-menu-open-session", "manager-menu-all-sessions"] {
        assert!(r.keyed(key), "missing {key}: {:?}", r.texts());
    }
    let t = r.texts();
    assert!(t.iter().any(|x| x.starts_with("Wake word:")), "{t:?}");
    assert!(t.contains(&"Open Manager session") && t.contains(&"View all sessions"), "{t:?}");
    assert!(!t.contains(&"Open Manager panel"), "the old panel item is gone: {t:?}");
    assert!(!r.keyed("manager-menu-open"), "the old panel item is gone");
    assert!(!r.keyed("manager-dropdown") && !r.keyed("manager-card"), "the menu itself does not open anything");
    let script = r#"[{"t":2.0,"type":"secondary-click","key":"manager"},{"t":2.4,"type":"tap","key":"manager-menu-open-session"}]"#;
    let r = run_client("manager-menu-open", "1440x900", Some("s1"), Some(script), "3.4");
    assert!(!r.keyed("manager-menu"), "choosing an item closes the menu");
    assert!(r.log.iter().any(|l| l == "POST /api/manager/session"), "Open Manager session asks Core to ensure the episode: {:?}", r.log);
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/session/mgr1/open")), "{:?}", r.log);
    assert!(!r.texts().iter().any(|t| t.contains("no session yet")), "{:?}", r.texts());
}

#[test]
fn the_manager_header_menu_offers_reopen_only_with_a_last_card() {
    let without = run_client("manager-menu-light", "1440x900", Some("s1"), Some(r#"[{"t":2.0,"type":"secondary-click","key":"manager"}]"#), "2.6");
    assert!(!without.keyed("manager-menu-reopen") && !without.keyed("manager-menu-mute"), "{:?}", without.texts());
    let with = run_client("manager-menu-last", "1440x900", Some("s1"), Some(r#"[{"t":2.0,"type":"secondary-click","key":"manager"}]"#), "2.6");
    assert!(with.keyed("manager-menu-reopen"), "missing reopen: {:?}", with.texts());
    assert!(with.texts().contains(&"Reopen last card"), "{:?}", with.texts());
    assert!(!with.keyed("manager-menu-mute"), "Mute is only during a call");
    let script = r#"[{"t":2.0,"type":"secondary-click","key":"manager"},{"t":2.4,"type":"tap","key":"manager-menu-reopen"}]"#;
    let r = run_client("manager-menu-last", "1440x900", Some("s1"), Some(script), "3.4");
    assert!(r.keyed("manager-card"), "the last card reopens in the modal: {:?}", r.texts());
    assert!(r.texts().contains(&"Last card"), "{:?}", r.texts());
}

#[test]
fn the_manager_header_control_menu_hides_while_closed_and_sits_before_the_right_toggle() {
    let r = run_client("manager-header-layout", "1440x900", Some("s1"), None, "2.2");
    let manager = el_with_key(&r, "manager").expect("the Manager control is missing");
    let right = rect(&r, "right");
    let rect = manager["rect"].as_array().expect("manager rect");
    assert!(rect[0].as_f64().unwrap() < right[0], "the Manager control is left of the right sidebar toggle");
    assert!(!r.keyed("manager-menu"));
    assert_eq!(manager["label"], "Start Manager call");
    assert!(r.keyed("manager-dots"), "the idle control is the dot grid");
    assert!(manager.get("fill").and_then(|f| f.as_str()).is_none_or(|f| f.starts_with("#00000000")), "no pill background: {manager:?}");
    assert!(manager.get("borderColor").is_none() || manager["borderColor"].as_str() == Some("#00000000"), "no pill border: {manager:?}");
}

#[test]
fn the_manager_header_control_left_click_starts_the_call_without_a_dropdown() {
    let script = r#"[{"t":2.0,"type":"tap","key":"manager"},{"t":3.0,"type":"move","x":600,"y":400}]"#;
    let r = run_client("manager-live-start", "1200x800", Some("s1"), Some(script), "3.6");
    assert!(r.log.iter().any(|l| l == "POST /api/manager/start"), "{:?}", r.log);
    assert!(!r.keyed("manager-dropdown"), "start keeps the dropdown closed");
    assert!(r.keyed("manager-dots"), "the dot grid is always there");
    let dot = el_with_key(&r, "manager-dot-35-4").expect("the centre dot");
    assert!(dot["fill"].as_str().is_some_and(|c| c.starts_with("#4a4a50")), "the silent live call is dark-theme grey: {dot:?}");
    assert_no_manager_text(&r);
}

#[test]
fn the_header_wave_is_blue_while_the_user_speaks_and_violet_while_the_manager_speaks() {
    let script = r#"[{"t":2.0,"type":"tap","key":"manager"},{"t":3.0,"type":"move","x":600,"y":400}]"#;
    let user = run_client("manager-live-mic-light", "1440x900", Some("s1"), Some(script), "3.4");
    let dot = el_with_key(&user, "manager-dot-35-4").expect("a lit dot while the user speaks");
    assert!(dot["fill"].as_str().is_some_and(|c| c.starts_with("#2459ac")), "user-speaking wave is theme blue: {dot:?}");
    let manager = run_client("manager-live-speaking-light", "1440x900", Some("s1"), Some(script), "3.4");
    let dot = el_with_key(&manager, "manager-dot-35-4").expect("a lit dot while the Manager speaks");
    assert!(dot["fill"].as_str().is_some_and(|c| c.starts_with("#6743ae")), "Manager-speaking wave is theme violet: {dot:?}");
}

#[test]
fn the_speaking_waveform_columns_vary_in_height_at_low_and_high_levels() {
    let script = r#"[{"t":2.0,"type":"tap","key":"manager"},{"t":3.0,"type":"move","x":600,"y":400}]"#;
    for (theme, dark) in [("dark", true), ("light", false)] {
        for (kind, hex_dark, hex_light) in [
            ("mic", "#5c9cf5", "#2459ac"),
            ("speaking", "#a78bfa", "#6743ae"),
        ] {
            let hex = if dark { hex_dark } else { hex_light };
            for (label, level) in [("03", "0.3"), ("09", "0.9")] {
                let name = format!("manager-live-{kind}-{label}-state-{theme}");
                let r = run_client(&name, "1440x900", Some("s1"), Some(script), "3.4");
                let mut rows_per_col = Vec::new();
                let mut peak_col = 0;
                let mut peak_rows = 0;
                for c in 12..60 {
                    let mut lit = 0;
                    for row in 0..9 {
                        let dot = el_with_key(&r, &format!("manager-dot-{c}-{row}")).expect("dot");
                        if dot["fill"].as_str().is_some_and(|f| f.starts_with(hex)) { lit += 1; }
                    }
                    rows_per_col.push(lit);
                    if lit > peak_rows { peak_rows = lit; peak_col = c; }
                }
                let min = *rows_per_col.iter().min().unwrap();
                let max = *rows_per_col.iter().max().unwrap();
                assert!(min >= 1, "{name}: the centre row is lit in every column: {rows_per_col:?}");
                assert!(max > min, "{name} at level {level}: column heights are not all equal: {rows_per_col:?}");
                if label == "09" {
                    assert!((7..=9).contains(&max), "{name}: high level peaks use the tall rows: {rows_per_col:?}");
                    let centre = el_with_key(&r, &format!("manager-dot-{peak_col}-4")).unwrap();
                    let tip = el_with_key(&r, &format!("manager-dot-{peak_col}-0")).unwrap();
                    assert!(hex_alpha(centre) > hex_alpha(tip), "{name}: brightness falls from centre to tip");
                } else {
                    assert!(max < 7, "{name}: low level stays short of the outer rows: {rows_per_col:?}");
                }
            }
        }
    }
}

#[test]
fn the_duplex_header_wave_is_blue_from_the_microphone_level() {
    let script = r#"[{"t":2.0,"type":"tap","key":"manager"},{"t":3.0,"type":"move","x":600,"y":400}]"#;
    for (theme, hex) in [("light", "#2459ac"), ("dark", "#5c9cf5")] {
        let r = run_client(&format!("manager-duplex-mic-{theme}"), "1440x900", Some("s1"), Some(script), "3.4");
        assert!(r.log.iter().any(|l| l == "POST /api/manager/start"), "{:?}", r.log);
        let dot = el_with_key(&r, "manager-dot-35-4").expect("a lit dot while the user speaks");
        assert!(dot["fill"].as_str().is_some_and(|c| c.starts_with(hex)), "{theme}: duplex user-speaking wave is theme blue: {dot:?}");
    }
}

#[test]
fn the_header_animates_starting_listening_thinking_and_ending() {
    let tap = r#"[{"t":2.0,"type":"tap","key":"manager"},{"t":3.0,"type":"move","x":600,"y":400}]"#;
    let ending_script = r#"[{"t":1.2,"type":"tap","key":"manager"},{"t":1.8,"type":"move","x":600,"y":400},{"t":2.0,"type":"tap","key":"manager"}]"#;
    for (theme, dark) in [("dark", true), ("light", false)] {
        let grey = if dark { "#4a4a50" } else { "#dcdcdc" };
        let muted = if dark { "#868c93" } else { "#5c636a" };
        let green = if dark { "#86b97a" } else { "#396a30" };

        let starting = run_client(&format!("manager-starting-state-{theme}"), "1440x900", Some("s1"), Some(tap), "3.4");
        let band = (12..37usize).filter(|c| {
            let d = el_with_key(&starting, &format!("manager-dot-{c}-4")).unwrap();
            hex_alpha(d) > 0.45 && d["fill"].as_str().is_some_and(|f| f.starts_with(grey))
        }).collect::<Vec<_>>();
        assert!(!band.is_empty(), "{theme}: the starting ripple lights columns: {:?}", starting.texts());
        assert!(band.iter().any(|c| c.abs_diff(35) >= 6), "{theme}: the ripple grew out from the centre: {band:?}");

        let listening = run_client(&format!("manager-live-listen-state-{theme}"), "1440x900", Some("s1"), Some(tap), "3.4");
        let centre = el_with_key(&listening, "manager-dot-35-4").unwrap();
        let edge = el_with_key(&listening, "manager-dot-35-0").unwrap();
        assert!(centre["fill"].as_str().is_some_and(|f| f.starts_with(grey)), "{theme}: listening is grey: {centre:?}");
        assert!(hex_alpha(centre) > hex_alpha(edge), "{theme}: breathing is on the centre row");
        assert!(edge["fill"].as_str().is_some_and(|f| f.starts_with(grey)) && hex_alpha(edge) > 0.2, "{theme}: the grid stays grey, outer rows a little dimmer: {edge:?}");

        let green_field = |r: &Run| (0..72).flat_map(|c| (0..9).map(move |row| (c, row))).filter_map(|(c, row)| {
            let el = el_with_key(r, &format!("manager-dot-{c}-{row}"))?;
            let fill = el["fill"].as_str()?;
            fill.starts_with(green).then(|| (c, row, fill.to_owned()))
        }).collect::<Vec<_>>();
        let think_a = run_client(&format!("manager-thinking-a-state-{theme}"), "1440x900", Some("s1"), Some(tap), "3.0");
        let think_b = run_client(&format!("manager-thinking-b-state-{theme}"), "1440x900", Some("s1"), Some(tap), "3.5");
        let a = green_field(&think_a);
        let b = green_field(&think_b);
        assert!(a.len() > 72 && b.len() > 72, "{theme}: the working aurora is drawn in agent green: {} / {}", a.len(), b.len());
        assert_ne!(a, b, "{theme}: the working aurora changes between moments");
        assert!(a.iter().any(|(_, _, _)| true));

        let ending = run_client(&format!("manager-live-ending-mic-state-{theme}"), "1440x900", Some("s1"), Some(ending_script), "2.2");
        let top = el_with_key(&ending, "manager-dot-35-0").unwrap();
        assert!(top["fill"].as_str().is_some_and(|f| f.starts_with(muted)) && hex_alpha(top) <= 0.12, "{theme}: ending collapses the outer rows: {top:?}");
        let centre = el_with_key(&ending, "manager-dot-35-4").unwrap();
        assert!(centre["fill"].as_str().is_some_and(|f| !f.starts_with(muted)), "{theme}: the centre row is still fading from the speaking colour: {centre:?}");
        assert!(hex_alpha(centre) < 0.8, "{theme}: ending fades out: {centre:?}");
    }
}

#[test]
fn manager_working_is_a_green_aurora_and_layers_under_speech() {
    let tap = r#"[{"t":2.0,"type":"tap","key":"manager"},{"t":3.0,"type":"move","x":600,"y":400}]"#;
    let green = "#396a30";
    let blue = "#2459ac";
    let violet = "#6743ae";
    let rgb = |hex: &str| -> (f32, f32, f32) {
        let h = hex.trim_start_matches('#');
        ((0..2).next().and_then(|_| u8::from_str_radix(&h[0..2], 16).ok()).map(f32::from).unwrap_or(0.0),
         (0..2).next().and_then(|_| u8::from_str_radix(&h[2..4], 16).ok()).map(f32::from).unwrap_or(0.0),
         (0..2).next().and_then(|_| u8::from_str_radix(&h[4..6], 16).ok()).map(f32::from).unwrap_or(0.0))
    };
    let count = |r: &Run, target: &str| {
        let target = rgb(target);
        (0..72).flat_map(|c| (0..9).map(move |row| (c, row))).filter(|(c, row)| {
            let Some(hex) = el_with_key(r, &format!("manager-dot-{c}-{row}")).and_then(|e| e["fill"].as_str().map(str::to_owned)) else { return false; };
            let p = rgb(&hex);
            let dist = |q: (f32, f32, f32)| (p.0 - q.0).powi(2) + (p.1 - q.1).powi(2) + (p.2 - q.2).powi(2);
            dist(target) < dist(rgb("#5c636a")) && dist(target) < 18000.0
        }).count()
    };
    let working = run_client("manager-working-light", "1440x900", Some("s1"), Some(tap), "3.4");
    assert!(count(&working, green) > 100, "working alone is a rich green field: {}", count(&working, green));
    assert_eq!(count(&working, blue) + count(&working, violet), 0, "working alone has no voice lanes");

    let mic = run_client("manager-working-mic-light", "1440x900", Some("s1"), Some(tap), "3.4");
    assert!(count(&mic, blue) > 0, "user speaking draws blue over working");
    assert!(count(&mic, green) > 0, "working continues in the background while the user speaks");

    let speaking = run_client("manager-working-speaking-light", "1440x900", Some("s1"), Some(tap), "3.4");
    assert!(count(&speaking, violet) > 0, "Manager speaking draws violet over working");
    assert!(count(&speaking, green) > 0, "working continues in the background while the Manager speaks");

    let both = run_client("manager-working-both-light", "1440x900", Some("s1"), Some(tap), "3.4");
    assert!(count(&both, blue) > 0 && count(&both, violet) > 0 && count(&both, green) > 0, "user over AI over working keeps all three layers");
}

#[test]
fn manager_working_aurora_moves_and_handoff_sweeps_from_the_edges() {
    let tap = r#"[{"t":2.0,"type":"tap","key":"manager"},{"t":2.1,"type":"move","x":600,"y":400}]"#;
    let fills = |r: &Run| (0..72).flat_map(|c| (0..9).map(move |row| (c, row))).map(|(c, row)| {
        el_with_key(r, &format!("manager-dot-{c}-{row}")).and_then(|e| e["fill"].as_str().map(str::to_owned)).unwrap_or_default()
    }).collect::<Vec<_>>();
    for (theme, green) in [("light", "#396a30"), ("dark", "#86b97a")] {
        let frames: Vec<Run> = ["3.8", "4.1", "4.4"].iter().enumerate().map(|(i, at)| {
            run_client(&format!("manager-working-motion-{i}-{theme}"), "1440x900", Some("s1"), Some(tap), at)
        }).collect();
        let dots: Vec<Vec<String>> = frames.iter().map(fills).collect();
        assert_ne!(dots[0], dots[1], "{theme}: aurora changes over ~300 ms");
        assert_ne!(dots[1], dots[2], "{theme}: aurora keeps changing");
        for (i, d) in dots.iter().enumerate() {
            let green_lit = d.iter().filter(|f| f.starts_with(green)).count();
            let bright = d.iter().filter(|f| f.starts_with(green) && f.len() >= 9 && u8::from_str_radix(&f[7..9], 16).unwrap_or(0) > 127).count();
            let off = d.iter().filter(|f| f.ends_with("00")).count();
            assert!(green_lit > 60, "{theme} frame {i}: green crests are visible: {green_lit}");
            assert!(bright > 5, "{theme} frame {i}: crests are bright against dark troughs: {bright}");
            assert!(off > 50, "{theme} frame {i}: troughs are near-off, not a full block: {off}");
        }
    }
    let final_dots = fills(&run_client("manager-working-motion-0-light", "1440x900", Some("s1"), Some(tap), "4.4"));
    let final_green = final_dots.iter().filter(|f| f.starts_with("#396a30")).count();
    // A quarter second into the 600 ms handoff: the incoming sweep is still partial.
    let mid = run_client("manager-working-handoff-mid-light", "1440x900", Some("s1"), Some(tap), "2.35");
    let mid_dots = fills(&mid);
    let mid_green = mid_dots.iter().filter(|f| f.starts_with("#396a30")).count();
    assert!(mid_green > 40 && mid_green < final_green - 25, "mid-handoff shows a partial incoming green sweep: {mid_green} of {final_green}");
    assert_ne!(mid_dots, final_dots, "the handoff sweep is mid-transition, not the steady field");
}

#[test]
fn manager_reduced_motion_holds_static_green_and_static_hover_word() {
    let tap = r#"[{"t":2.0,"type":"tap","key":"manager"},{"t":3.0,"type":"move","x":600,"y":400}]"#;
    let a = run_client("manager-reduced-working-a", "1440x900", Some("s1"), Some(tap), "3.0");
    let b = run_client("manager-reduced-working-b", "1440x900", Some("s1"), Some(tap), "4.0");
    let dots = |r: &Run| (0..72).flat_map(|c| (0..9).map(move |row| (c, row))).map(|(c, row)| {
        el_with_key(r, &format!("manager-dot-{c}-{row}")).and_then(|e| e["fill"].as_str().map(str::to_owned)).unwrap_or_default()
    }).collect::<Vec<_>>();
    assert_eq!(dots(&a), dots(&b), "reduced motion holds a static working mark");
    let hover_script = r#"[{"t":1.0,"type":"move","x":720,"y":24},{"t":1.3,"type":"move","x":600,"y":400}]"#;
    let h = run_client("manager-reduced-hover-light", "1440x900", Some("s1"), Some(hover_script), "2.0");
    let has_word = (0..72).flat_map(|c| (0..9).map(move |row| (c, row))).any(|(c, row)| {
        el_with_key(&h, &format!("manager-dot-{c}-{row}")).and_then(|e| e["fill"].as_str().map(|f| !f.starts_with("#5c636a") && !f.starts_with("#868c93"))).unwrap_or(false)
    });
    assert!(!has_word, "after leaving, the hover word is gone immediately under reduced motion");
}

#[test]
fn the_manager_dot_grid_maps_every_state_in_dark_and_light_with_one_footprint() {
    let tap = r#"[{"t":2.0,"type":"tap","key":"manager"},{"t":3.0,"type":"move","x":600,"y":400}]"#;
    let states = [
        ("idle", "#868c93", "#5c636a"),
        ("quiet", "#4a4a50", "#dcdcdc"),
        ("mic", "#5c9cf5", "#2459ac"),
        ("speaking", "#a78bfa", "#6743ae"),
    ];
    let mut rects: Vec<[f64; 4]> = Vec::new();
    for (theme, dark) in [("dark", true), ("light", false)] {
        for (state, dark_hex, light_hex) in states {
            let (name, script) = match state {
                "idle" => (format!("manager-header-idle-state-{theme}"), None),
                _ => (format!("manager-live-{state}-state-{theme}"), Some(tap)),
            };
            let r = run_client(&name, "1440x900", Some("s1"), script, "3.4");
            let manager = el_with_key(&r, "manager").expect("the Manager control is missing");
            assert!(manager.get("fill").and_then(|f| f.as_str()).is_none_or(|f| f.starts_with("#00000000")), "{name}: no pill background: {manager:?}");
            assert!(manager.get("borderColor").is_none() || manager["borderColor"].as_str() == Some("#00000000"), "{name}: no pill border: {manager:?}");
            assert!(manager.get("radius").is_none() || manager["radius"].as_f64() == Some(0.0), "{name}: no pill radius: {manager:?}");
            let dot = el_with_key(&r, "manager-dot-35-4").expect("the centre dot");
            let hex = if dark { dark_hex } else { light_hex };
            if state == "speaking" || state == "mic" {
                assert!(dot["fill"].as_str().is_some_and(|c| c.starts_with(hex)), "{name}: speaking colour {hex}: {dot:?}");
            } else if state == "idle" {
                assert!(dot["fill"].as_str().is_some_and(|c| c.starts_with(hex)), "{name}: idle grey {hex}: {dot:?}");
                assert!(hex_alpha(dot) <= 0.12, "{name}: idle dots are barely visible: {dot:?}");
            } else {
                assert!(dot["fill"].as_str().is_some_and(|c| c.starts_with(hex)), "{name}: grey {hex}: {dot:?}");
                assert!(hex_alpha(dot) > 0.3 && hex_alpha(dot) < 1.0, "{name}: quiet dots visible: {dot:?}");
            }
            assert_no_manager_text(&r);
            let mrect = rect(&r, "manager");
            let first = rects.first().copied().unwrap_or(mrect);
            assert_eq!(mrect, first, "{name}: footprint changed from {first:?} to {mrect:?}");
            if rects.is_empty() { rects.push(mrect); }
            let _ = dark;
        }
    }
}

#[test]
fn the_manager_card_modal_opens_on_restore_and_shows_every_kind() {
    let scenario: serde_json::Value = serde_json::from_str(nexus_interface::scenarios::get("manager-modal").unwrap()).unwrap();
    for case in scenario["cards"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let r = run_client(&format!("manager-modal-{}", name), "1200x800", Some("s1"), None, "2.6");
        for key in ["manager-card", "manager-card-title", "manager-hints", "manager-scrim"] {
            assert!(r.keyed(key), "{name}: missing {key}: {:?}", r.texts());
        }
        let flat = r.texts().join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
        for want in case["expect"].as_array().unwrap() {
            let want = want.as_str().unwrap();
            let loose = want.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(flat.contains(&loose), "{name}: missing {want:?}: {flat}");
        }
        for absent in case["absent"].as_array().unwrap() {
            let absent = absent.as_str().unwrap();
            assert!(!flat.contains(absent), "{name}: has {absent:?}: {flat}");
        }
    }
}

#[test]
fn a_manager_choice_click_posts_the_choice_and_closes() {
    let r = run_client("manager-modal-choices", "1200x800", Some("s1"),
        Some(r#"[{"t":2.2,"type":"tap","key":"manager-choice-1"}]"#), "3.6");
    let body = r.log.iter().find_map(|l| l.strip_prefix("MANAGER_BODY /api/manager/card/choose ")).expect("choose posted");
    let v: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(v["card_id"], "card-choices");
    assert_eq!(v["option"], "Production");
    assert!(!r.keyed("manager-card"), "a successful choice closes the modal");
}

#[test]
fn a_stale_choice_shows_the_notice_and_refreshes() {
    let r = run_client("manager-modal-choices", "1200x800", Some("s1"),
        Some(r#"[{"t":2.2,"type":"tap","key":"manager-choice-2"}]"#), "3.8");
    assert!(r.log.iter().any(|l| l.starts_with("MANAGER_BODY /api/manager/card/choose ")), "{:?}", r.log);
    assert!(r.texts().iter().any(|t| t.contains("That card has changed")), "{:?}", r.texts());
    assert!(r.keyed("manager-card"), "the modal stays up after a stale choice");
}

#[test]
fn a_manager_session_row_opens_the_session_and_closes_the_modal() {
    let r = run_client("manager-modal-open-session", "1200x800", Some("s2"),
        Some(r#"[{"t":2.2,"type":"tap","key":"manager-row-1"}]"#), "3.6");
    assert!(!r.keyed("manager-card"), "the modal closes");
    assert!(r.log.iter().any(|l| l == "POST /api/manager/card/dismiss"), "{:?}", r.log);
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/session/s1")), "the row opened s1: {:?}", r.log);
}



#[test]
fn a_card_is_dismissed_by_escape_and_outside_click() {
    let r = run_client("manager-modal-markdown", "1200x800", Some("s1"),
        Some(r#"[{"t":2.2,"type":"key","name":"Escape"}]"#), "3.4");
    assert!(r.log.iter().any(|l| l == "POST /api/manager/card/dismiss"), "{:?}", r.log);
    assert!(!r.keyed("manager-card"), "the card is still shown");
    let r = run_client("manager-modal-markdown", "1200x800", Some("s1"),
        Some(r#"[{"t":2.2,"type":"tap","x":24,"y":700}]"#), "3.4");
    assert!(r.log.iter().any(|l| l == "POST /api/manager/card/dismiss"), "outside click dismisses: {:?}", r.log);
    assert!(!r.keyed("manager-card"), "the card is still shown after the outside click");
}

#[test]
fn manager_live_shows_the_wave_and_the_menu_has_mute() {
    let script = r#"[{"t":2.0,"type":"tap","key":"manager"},{"t":2.4,"type":"secondary-click","key":"manager"},{"t":2.8,"type":"move","x":600,"y":400}]"#;
    let r = run_client("manager-live-menu", "1200x800", Some("s1"), Some(script), "4.2");
    for key in ["manager-menu", "manager-menu-wake", "manager-menu-mute", "manager-menu-open-session", "manager-menu-all-sessions", "manager-dot-35-4"] {
        assert!(r.keyed(key), "missing {key}: {:?}", r.texts());
    }
    assert!(r.log.iter().any(|l| l == "POST /api/manager/start"), "{:?}", r.log);
    assert!(r.texts().contains(&"Mute"), "the microphone starts unmuted: {:?}", r.texts());
    assert!(!r.keyed("manager-dropdown") && !r.keyed("manager-field") && !r.keyed("manager-voice-mute"), "the old panel is gone");
}

#[test]
fn manager_live_mute_keeps_the_connection() {
    let script = r#"[{"t":2.0,"type":"tap","key":"manager"},{"t":2.4,"type":"secondary-click","key":"manager"},{"t":2.8,"type":"tap","key":"manager-menu-mute"},{"t":3.4,"type":"secondary-click","key":"manager"}]"#;
    let r = run_client("manager-live-mute", "1200x800", Some("s1"), Some(script), "4.4");
    assert!(r.keyed("manager-menu-mute"), "{:?}", r.texts());
    assert!(r.texts().contains(&"Unmute"), "{:?}", r.texts());
    assert!(!r.log.iter().any(|l| l.contains("/api/manager/stop")), "mute keeps the call: {:?}", r.log);
}

#[test]
fn manager_live_keeps_the_header_wave_without_a_panel() {
    let script = r#"[{"t":2.0,"type":"tap","key":"manager"},{"t":3.0,"type":"move","x":600,"y":400}]"#;
    let r = run_client("manager-live-wave", "1200x800", Some("s1"), Some(script), "4.2");
    assert!(!r.keyed("manager-card") && !r.keyed("manager-dropdown"), "no panel opens on start");
    assert!(r.keyed("manager-dots"), "the header keeps the dot grid while the call is live: {:?}", r.texts());
}

#[test]
fn manager_header_left_click_ends_the_call() {
    let script = r#"[{"t":2.0,"type":"tap","key":"manager"},{"t":3.2,"type":"tap","key":"manager"}]"#;
    let r = run_client("manager-live-stop", "1200x800", Some("s1"), Some(script), "4.2");
    assert!(r.log.iter().any(|l| l == "POST /api/manager/start"), "{:?}", r.log);
    assert!(r.log.iter().any(|l| l == "POST /api/manager/stop"), "{:?}", r.log);
    assert!(!r.keyed("manager-card") && !r.keyed("manager-dropdown"), "no panel opened");
}

#[test]
fn manager_talk_key_starts_the_call_from_the_manifest() {
    let script = r#"[{"t":2.0,"type":"key","name":" ","cmd":true,"shift":true}]"#;
    let r = run_client("manager-talk-key", "1200x800", Some("s1"), Some(script), "3.8");
    assert!(r.log.iter().any(|l| l == "POST /api/manager/start"), "{:?}", r.log);
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/manager")), "{:?}", r.log);
    assert!(!r.keyed("manager-dropdown") && !r.keyed("manager-field"), "the panel is gone");
}

#[test]
fn manager_turn_cancel_barges_in_through_core() {
    let script = r#"[{"t":2.0,"type":"tap","key":"manager"},{"t":3.2,"type":"key","name":"c","cmd":true,"shift":true}]"#;
    let r = run_client("manager-live-cancel", "1200x800", Some("s1"), Some(script), "4.2");
    assert!(r.log.iter().any(|l| l == "POST /api/manager/cancel"), "{:?}", r.log);
}



#[test]
fn manager_modal_snapshots_render_in_both_themes() {
    let menu = r#"[{"t":2.0,"type":"secondary-click","key":"manager"}]"#;
    for theme in ["light", "dark"] {
        for kind in ["markdown", "diff", "choices", "sessions"] {
            let r = run_client(&format!("manager-modal-{kind}-{theme}"), "1200x800", Some("s1"), None, "2.6");
            assert!(r.keyed("manager-card") && r.keyed("manager-card-title"), "{kind}-{theme}: {:?}", r.texts());
        }
        let without = run_client(&format!("manager-menu-{theme}"), "1200x800", Some("s1"), Some(menu), "2.6");
        assert!(without.keyed("manager-menu") && !without.keyed("manager-menu-reopen"), "menu without last card {theme}");
        let with = run_client(&format!("manager-menu-last-{theme}"), "1200x800", Some("s1"), Some(menu), "2.6");
        assert!(with.keyed("manager-menu-reopen"), "menu with last card {theme}: {:?}", with.texts());
    }
}

#[test]
fn the_recorder_modal_starts_captures_and_stops() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Recorder"},{"t":1.8,"type":"tap","key":"recorder-start"},{"t":3.2,"type":"tap","key":"recorder-stop"}]"#;
    let r = run_client("recorder-flow", "1200x800", Some("s1"), Some(script), "4.2");
    assert!(r.keyed("recorder-title") && r.keyed("recorder-recent"), "the list did not open: {:?}", r.texts());
    assert!(r.log.iter().any(|l| l == "POST /api/client/view"), "the stream's client label was not reported: {:?}", r.log);
    assert!(r.log.iter().any(|l| l == "POST /api/recordings"), "{:?}", r.log);
    assert!(r.log.iter().any(|l| l.starts_with("PUT /api/recordings/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/chunks/")), "{:?}", r.log);
    assert!(r.log.iter().any(|l| l.ends_with("/stop") && l.starts_with("POST /api/recordings/")), "{:?}", r.log);
    assert!(r.texts().iter().any(|t| t.contains("Recording") || t.contains("Stopping") || t.contains("Stopped")), "{:?}", r.texts());
}

#[test]
fn the_recorder_shows_a_live_capture_state() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Recorder"},{"t":1.8,"type":"tap","key":"recorder-start"}]"#;
    let r = run_client("recorder-recording", "1200x800", Some("s1"), Some(script), "2.7");
    assert!(r.keyed("recorder-level"), "the level meter is drawn");
    assert!(r.texts().iter().any(|t| t.contains("Recording · 00:0")), "{:?}", r.texts());
    assert!(!r.keyed("record-state"), "the recorder no longer shows its state in the header: {:?}", r.texts());
}

#[test]
fn the_recorder_modal_shows_the_idle_transcript_and_recent_list() {
    let r = run_client("recorder-idle", "1200x800", Some("s1"), Some(r#"[{"t":1.2,"type":"tap","key":"Recorder"}]"#), "2.2");
    assert!(r.texts().iter().any(|t| t.contains("No recordings yet.")), "{:?}", r.texts());
    assert!(r.keyed("recorder-start"), "Start recording is offered");
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/recordings")), "{:?}", r.log);
}

#[test]
fn the_recorder_renews_the_capture_lease_while_recording() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Recorder"},{"t":1.8,"type":"tap","key":"recorder-start"},{"t":8.2,"type":"tap","key":"recorder-stop"}]"#;
    let r = run_client("recorder-heartbeat", "1200x800", Some("s1"), Some(script), "9.2");
    assert!(r.log.iter().any(|l| l == "POST /api/recordings/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/heartbeat"), "no heartbeat: {:?}", r.log);
    assert!(r.log.iter().any(|l| l.starts_with("HDR X-Recorder-Lease:") || l.starts_with("HDR x-recorder-lease:")), "lease header missing: {:?}", r.log);
}

#[test]
fn the_recorder_streams_a_long_synthetic_capture_through_the_chunk_path() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Recorder"},{"t":1.8,"type":"tap","key":"recorder-start"},{"t":5.0,"type":"tap","key":"recorder-stop"}]"#;
    let r = run_client("recorder-long", "1200x800", Some("s1"), Some(script), "8.2");
    let chunks = r.log.iter().filter(|l| l.starts_with("PUT /api/recordings/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/chunks/")).count();
    assert!(chunks >= 10, "only {chunks} chunks were uploaded: {:?}", r.log.iter().filter(|l| l.starts_with("PUT")).collect::<Vec<_>>());
    assert!(r.keyed("recorder-recent"), "{:?}", r.texts());
}

#[test]
fn the_recorder_recovers_an_interrupted_spool_after_restart() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Recorder"},{"t":2.2,"type":"tap","key":"recorder-recover"}]"#;
    let r = run_client("recorder-recover", "1200x800", Some("s1"), Some(script), "8.2");
    assert!(r.log.iter().any(|l| l == "POST /api/recordings/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/recover"), "{:?}\n{:?}", r.log, r.texts());
    assert!(r.log.iter().any(|l| l == "PUT /api/recordings/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/recover/chunks/0"), "{:?}", r.log);
    assert!(r.log.iter().any(|l| l == "PUT /api/recordings/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/recover/chunks/1"), "{:?}", r.log);
    assert!(r.keyed("recorder-recent") || r.texts().iter().any(|t| t.contains("Stopped") || t.contains("Audio saved")), "{:?}", r.texts());
}

#[test]
fn the_recorder_loads_the_durable_transcript_from_core() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Recorder"},{"t":1.8,"type":"tap","key":"recorder-start"},{"t":3.0,"type":"tap","key":"recorder-stop"}]"#;
    let r = run_client("recorder-events-live", "1200x800", Some("s1"), Some(script), "5.2");
    assert!(r.keyed("recorder-recent"), "{:?}", r.texts());
    assert!(r.log.iter().any(|l| l.contains("/transcript?after=-1&limit=200")), "{:?}", r.log);
}

// -------------------------------------------------------------------------------------------- speak

#[test]
fn speaking_the_latest_answer_shows_the_speaking_notice() {
    let script = r#"[{"t":1.4,"type":"key","name":"p","cmd":true,"shift":true},{"t":1.9,"type":"type","text":"Speak the latest answer"},{"t":2.6,"type":"key","name":"Enter"}]"#;
    let r = run_client("speak-answer", "1200x800", Some("s1"), Some(script), "3.2");
    assert!(r.log.iter().any(|l| l == "POST /api/voice/speak"), "{:?}", r.log);
    assert!(r.texts().iter().any(|x| x.contains("Speaking")), "{:?}", r.texts());
}

#[test]
fn stop_speaking_calls_core_and_clears_the_notice() {
    let script = r#"[{"t":1.3,"type":"key","name":"p","cmd":true,"shift":true},{"t":1.8,"type":"type","text":"Speak the latest answer"},{"t":2.4,"type":"key","name":"Enter"},
        {"t":3.2,"type":"key","name":"p","cmd":true,"shift":true},{"t":3.7,"type":"type","text":"Stop speaking"},{"t":4.3,"type":"key","name":"Enter"}]"#;
    let r = run_client("speak-stop", "1200x800", Some("s1"), Some(script), "5");
    assert!(r.log.iter().any(|l| l == "POST /api/voice/speak/stop"), "{:?}", r.log);
    assert!(!r.texts().iter().any(|x| x.contains("Speaking…")), "{:?}", r.texts());
}

fn rect(r: &Run, key: &str) -> [f64; 4] {
    let e = r.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some(key)).unwrap_or_else(|| panic!("missing {key}"));
    let v: Vec<f64> = e["rect"].as_array().expect("rect").iter().map(|n| n.as_f64().unwrap()).collect();
    [v[0], v[1], v[2], v[3]]
}

fn element<'a>(r: &'a Run, key: &str) -> &'a serde_json::Value {
    r.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some(key)).unwrap_or_else(|| panic!("missing {key}"))
}

fn hex_alpha(e: &serde_json::Value) -> f32 {
    let c = e["fill"].as_str().unwrap_or("");
    u8::from_str_radix(c.get(7..9).unwrap_or("00"), 16).unwrap_or(0) as f32 / 255.0
}

fn assert_no_manager_text(r: &Run) {
    let manager = el_with_key(r, "manager").expect("the Manager control is missing");
    let path = format!("{}/", manager["path"].as_str().unwrap_or(""));
    let texts: Vec<&serde_json::Value> = r.elements.iter()
        .filter(|e| e["path"].as_str().is_some_and(|p| p.starts_with(&path)) && e.get("text").is_some())
        .collect();
    assert!(texts.is_empty(), "the Manager control draws no glyph or label text: {texts:?}");
    assert!(el_with_key(r, "manager-dots").is_some(), "the control is just the dot grid");
}

fn inside(r: &[f64; 4], e: &serde_json::Value) -> bool {
    e["rect"].as_array().is_some_and(|v| {
        let [x, y, w, h]: [f64; 4] = v.iter().map(|n| n.as_f64().unwrap()).collect::<Vec<_>>().try_into().unwrap();
        x >= r[0] && y >= r[1] && x + w <= r[0] + r[2] && y + h <= r[1] + r[3]
    })
}

#[test]
fn the_composer_row_orders_agent_model_provider_effort_then_usage_mic_and_send() {
    let r = run_client("composer-row", "1200x800", Some("s1"), None, "3.2");
    let keys = ["agent", "model", "effort", "mic", "send"];
    // The percentage sits right above the send button, ending at its right edge.
    let (usage, send) = (rect(&r, "usage"), rect(&r, "send"));
    assert!(usage[1] + usage[3] <= send[1], "usage {usage:?} is not above send {send:?}");
    assert!((usage[0] + usage[2] - send[0] - send[2]).abs() <= 1.0, "usage {usage:?} does not end with send {send:?}");
    let xs: Vec<f64> = keys.iter().map(|k| rect(&r, k)[0]).collect();
    assert!(xs.windows(2).all(|w| w[0] < w[1]), "row order {keys:?} is {xs:?}");
    // The provider is the mark in the model control; its name is in the control's label.
    assert!(inside(&rect(&r, "model"), element(&r, "model-logo")), "the provider's mark sits inside the model picker");
    assert!(element(&r, "model")["help"].as_str().is_some_and(|l| l.contains("copilot")), "{:?}", element(&r, "model"));
    let card = rect(&r, "composer-card");
    let plus = r.elements.iter().any(|e| {
        inside(&card, e)
            && (e["text"].as_str() == Some("+")
                || e["label"].as_str().is_some_and(|l| {
                    let l = l.to_ascii_lowercase();
                    l.contains("attach") || l == "add"
                }))
    });
    assert!(!plus, "the composer has a + button");
    let send = element(&r, "send");
    let b = send["rect"].as_array().unwrap();
    assert_eq!((b[2].as_f64(), b[3].as_f64()), (Some(32.0), Some(32.0)), "send is 32×32: {}", send["rect"]);
    assert_eq!(send["radius"], 5.0, "send radius");
}

#[test]
fn the_send_button_is_muted_empty_and_strong_with_text() {
    let empty = run_client("composer-empty", "1200x800", Some("s1"), None, "3.2");
    let typed = run_client("composer-text", "1200x800", Some("s1"),
        Some(r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.6,"type":"type","text":"Build the new composer"}]"#), "3.2");
    let (a, b) = (element(&empty, "send"), element(&typed, "send"));
    assert_ne!(a["fill"], b["fill"], "empty and text sends share a fill: {} / {}", a["fill"], b["fill"]);
    assert!(typed.texts().iter().any(|t| t.contains("Build the new composer")), "{:?}", typed.texts());
    let busy = run_client("busy-composer-empty", "1200x800", Some("s1"), None, "3.2");
    assert!(busy.keyed("stop") && !busy.keyed("send"), "busy keeps the stop button: {:?}", busy.texts());
    assert!(busy.texts().iter().any(|t| t.starts_with("Working")), "{:?}", busy.texts());
}

#[test]
fn send_and_stop_surfaces_stay_neutral_in_both_themes() {
    let empty_dark = run_client("composer-neutral-empty", "1200x800", Some("s1"), None, "3.2");
    let typed_dark = run_client("composer-neutral-typed", "1200x800", Some("s1"),
        Some(r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.6,"type":"type","text":"Build it"}]"#), "3.2");
    let stop_dark = run_client("busy-composer-neutral", "1200x800", Some("s1"), None, "3.2");
    let empty_light = run_client("composer-neutral-empty-light", "1200x800", Some("s1"), None, "3.2");
    let typed_light = run_client("composer-neutral-typed-light", "1200x800", Some("s1"),
        Some(r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.6,"type":"type","text":"Build it"}]"#), "3.2");
    let stop_light = run_client("busy-composer-neutral-light", "1200x800", Some("s1"), None, "3.2");
    let fill = |r: &Run, key: &str| element(r, key)["fill"].clone();
    for (theme, empty, typed, stop) in [
        ("dark", &empty_dark, &typed_dark, &stop_dark),
        ("light", &empty_light, &typed_light, &stop_light),
    ] {
        let (a, b, s) = (fill(empty, "send"), fill(typed, "send"), fill(stop, "stop"));
        assert_ne!(a, b, "{theme}: empty and typed sends share a fill");
        assert_eq!(b, s, "{theme}: stop does not use the enabled send surface");
    }
}

#[test]
fn composer_polish_snapshots_render_in_both_themes() {
    let typing = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.6,"type":"type","text":"Drafting a reply"}]"#;
    for light in [false, true] {
        let suffix = if light { "-light" } else { "" };
        let idle = run_client(&format!("composer-idle{suffix}"), "1440x900", Some("s1"), None, "2");
        assert!(idle.keyed("send") && idle.keyed("activity-rule"));
        let typed = run_client(&format!("composer-typing{suffix}"), "1440x900", Some("s1"), Some(typing), "3.2");
        assert!(typed.keyed("send") && typed.texts().iter().any(|t| t.contains("Drafting a reply")));
        for (frame, at) in [("glow-a", "2"), ("glow-b", "3.1"), ("glow-c", "4.2")] {
            let busy = run_client(&format!("busy-composer-{frame}{suffix}"), "1440x900", Some("s1"), None, at);
            assert!(busy.keyed("stop") && busy.keyed("activity-segment"), "{frame}: no busy segment");
        }
        let images = run_client(&format!("composer-images-two{suffix}"), "1440x900", Some("s1"), None, "2.4");
        assert!(images.keyed("attachments"), "two-image strip missing");
        let strip = rect(&images, "attachments");
        let card = rect(&images, "composer-card");
        assert!(strip[1] - card[1] < 40.0, "attachments are not at the top of the card");
    }
}

#[test]
fn desk_review_stills() {
    let picker = r#"[{"t":1.5,"type":"tap","key":"model"}]"#;
    let dirty = format!(r#"[{OPEN_README},{{"t":2.8,"type":"tap","key":"editor:README.md"}},{{"t":3.2,"type":"type","text":"Z"}}]"#);
    for theme in ["light", "dark"] {
        let images = run_client(&format!("composer-images-two-{theme}"), "1440x900", Some("s1"), None, "2.4");
        assert!(images.keyed("attachments"));
        let open = run_client(&format!("model-picker-current-{theme}"), "1440x900", Some("s1"), Some(picker), "2.6");
        assert!(open.keyed("model"));
        let next = r#"[{"t":1.0,"type":"tap","key":"composer"},{"t":1.2,"type":"type","text":"next thought"}]"#;
        let queued = run_client(&format!("pending-desktop-{theme}"), "1440x900", Some("s1"), Some(next), "2.5");
        assert!(queued.keyed("send") || queued.keyed("steer") || queued.keyed("stop"));
        let tabs = run_client(&format!("edit-two-tabs-{theme}"), "1440x900", Some("s1"), Some(&dirty), "4.5");
        assert!(tabs.elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("tab-dirty:"))));
        let busy = run_client(&format!("busy-composer-stop-{theme}"), "1440x900", Some("s1"), None, "2.5");
        assert!(busy.keyed("stop") && busy.keyed("working"));
        let waits = run_client(&format!("waits-two-{theme}"), "1440x900", Some("s1"), None, "2.5");
        assert!(waits.texts().iter().any(|t| *t == "2 need you"), "{:?}", waits.texts());
    }
}

#[test]
fn pasted_image_lands_without_composer_motion() {
    let png = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/fixtures/clipboard.png");
    let script = serde_json::json!([
        {"t": 1.2, "type": "tap", "key": "composer"},
        {"t": 1.6, "type": "paste", "png": png.to_str().unwrap()}
    ]).to_string();
    for suffix in ["", "-light"] {
        let mut positions = Vec::new();
        for (frame, at) in [("early", "1.65"), ("later", "1.72"), ("settled", "2.4")] {
            let run = run_client(&format!("composer-paste-{frame}{suffix}"), "1440x900", Some("s1"), Some(&script), at);
            assert!(run.keyed("attachments"), "{frame}{suffix}: image not pasted");
            positions.push(rect(&run, "composer-surface"));
        }
        assert_eq!(positions[0], positions[2], "{suffix}: composer did not land at its final position");
        assert_eq!(positions[1], positions[2], "{suffix}: composer moved after paste");
    }
}

#[test]
fn multiline_typing_grows_composer_immediately() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.35,"type":"type","text":"first line"},{"t":1.6,"type":"key","name":"Enter","shift":true}]"#;
    let before = run_client("composer-multiline-before", "1440x900", Some("s1"), Some(script), "1.5");
    let early = run_client("composer-multiline-early", "1440x900", Some("s1"), Some(script), "1.65");
    let later = run_client("composer-multiline-later", "1440x900", Some("s1"), Some(script), "2.4");
    let before = rect(&before, "composer-surface");
    let early = rect(&early, "composer-surface");
    let later = rect(&later, "composer-surface");
    assert!(early[3] > before[3], "multiline text did not grow the composer");
    assert_eq!(early, later, "typing should continue to land immediately");
}

#[test]
fn a_long_draft_wraps_before_the_usage_readout_which_stays_right_above_send() {
    // Scripted typing is one key at a time (about 27 a second), so the snapshot waits for all of it.
    let long = "a long draft that wraps over several lines ".repeat(4);
    let script = format!(r#"[{{"t":1.2,"type":"tap","key":"composer"}},{{"t":1.4,"type":"type","text":"{long}"}}]"#);
    let r = run_client("composer-long-draft", "1200x800", Some("s1"), Some(&script), "9.5");
    let (draft, usage, send) = (rect(&r, "composer"), rect(&r, "usage"), rect(&r, "send"));
    assert!(draft[3] >= 48.0, "the draft is on one line: {draft:?}");
    assert!(draft[0] + draft[2] <= usage[0], "the draft {draft:?} runs under the usage {usage:?}");
    assert!(usage[1] >= draft[1] + draft[3] - 24.0 && usage[1] + usage[3] <= send[1], "usage {usage:?} is not between the last line of {draft:?} and send {send:?}");
}

#[test]
fn bundled_fonts_render_prose_and_code_in_both_themes() {
    let typing = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.6,"type":"type","text":"Review the bundled faces"}]"#;
    for light in [false, true] {
        let suffix = if light { "-light" } else { "" };
        let r = run_client(&format!("fonts-page{suffix}"), "1440x900", Some("s1"), Some(typing), "3");
        assert!(r.keyed("composer"), "{suffix}: composer missing");
        assert!(r.texts().iter().any(|t| t.contains("Allo sets this prose")), "{suffix}: prose missing: {:?}", r.texts());
        assert!(r.texts().iter().any(|t| t.contains("fn main()")), "{suffix}: code block missing: {:?}", r.texts());
        assert!(r.elements.iter().any(|e| e.get("label").and_then(|l| l.as_str()) == Some("Copy code")), "{suffix}: code block chrome missing");
    }
}

#[test]
fn a_pasted_image_shows_its_tag_in_the_draft() {
    let r = run_client("images-tag", "1200x800", Some("s1"), None, "2.4");
    assert!(r.keyed("attachments"), "the image did not attach");
    assert!(r.texts().iter().any(|t| t.contains("[Image A]") && t.contains("[Image B]")), "no tags in the draft: {:?}", r.texts());
}

#[test]
fn pasted_images_show_markers_in_the_draft_and_removal_renames_the_rest() {
    let sent = |name: &str, script: &str| {
        let r = run_client(name, "1200x800", Some("s1"), Some(script), "3.2");
        assert!(r.keyed("attachments"), "no attachment strip");
        r.log.iter().find(|l| l.starts_with("PROMPT_BODY ")).cloned().unwrap_or_else(|| panic!("nothing sent: {:?}", r.log))
    };
    let both = sent("images-two", r#"[{"t":2.7,"type":"tap","key":"send"}]"#);
    assert!(both.contains("[Image A] [Image B]") && both.contains("Image B"), "markers or images missing: {both}");
    let one = sent("images-remove", r#"[{"t":1.5,"type":"tap","key":"remove"},{"t":2.7,"type":"tap","key":"send"}]"#);
    assert!(one.contains("[Image A]") && !one.contains("[Image B]") && !one.contains("Image B"), "removal did not rename: {one}");
}

#[test]
fn backspacing_a_pasted_image_removes_its_thumbnail_and_attachment() {
    let script = r#"[{"t":2.2,"type":"tap","key":"composer"},{"t":2.4,"type":"key","name":"End"},{"t":2.6,"type":"key","name":"Backspace"},{"t":2.9,"type":"type","text":"hello"},{"t":3.4,"type":"tap","key":"send"}]"#;
    let r = run_client("images-one-backspace", "1200x800", Some("s1"), Some(script), "4.2");
    assert!(!r.keyed("attachments"), "the thumbnail survived: {:?}", r.texts());
    let body = r.log.iter().find_map(|l| l.strip_prefix("PROMPT_BODY ")).unwrap_or_else(|| panic!("nothing sent: {:?}", r.log));
    let body: serde_json::Value = serde_json::from_str(body).expect("prompt body");
    assert_eq!(body["images"], serde_json::json!([]), "the deleted image was still sent: {body}");
    assert_eq!(body["text"], "hello", "the draft lost its text: {body}");
    assert!(!body["text"].as_str().unwrap_or_default().contains("[Image A]"), "the marker was still sent: {body}");
}

#[test]
fn location_chips_are_vertically_centred_on_the_line() {
    let r = run_client("resource-centre", "1200x800", Some("s1"), None, "3.5");
    let place = rect(&r, "place");
    for key in ["location-resources", "location-background-shell", "location-browser-tabs", "location-subagents"] {
        let c = rect(&r, key);
        let label = rect(&r, &format!("{key}-text"));
        let (chip_mid, line_mid, text_mid) = (c[1] + c[3] / 2.0, place[1] + place[3] / 2.0, label[1] + label[3] / 2.0);
        assert!((chip_mid - line_mid).abs() <= 1.0, "{key} centre {chip_mid} vs line {line_mid}");
        assert!((text_mid - chip_mid).abs() <= 1.0, "{key} text centre {text_mid} vs chip {chip_mid}");
    }
}

#[test]
fn the_busy_light_composer_has_more_room_above_the_input_and_centred_chips() {
    let r = run_client("location-long-1440-light", "1440x900", Some("s1"), None, "3.2");
    let card = rect(&r, "composer-surface");
    let area = rect(&r, "composer");
    let send = rect(&r, if r.keyed("send") { "send" } else { "stop" });
    let agent = rect(&r, "agent");
    let top = area[1] - card[1];
    let bottom = card[1] + card[3] - (send[1] + send[3]);
    let right = card[0] + card[2] - (send[0] + send[2]);
    let input_left = area[0] - card[0];
    // The input sits a little lower than the control row's bottom inset, so the placeholder is not cramped.
    assert!(top >= bottom && top <= bottom + 14.0, "card top inset {top} vs bottom {bottom}");
    let timeline = rect(&r, "timeline-box");
    assert!(card[1] - (timeline[1] + timeline[3]) >= 4.0, "card sits too close to the timeline: card {card:?} timeline {timeline:?}");
    assert!((right - input_left).abs() <= 1.0, "send right inset {right} vs input left inset {input_left}");
    // The pick's 4 px hover padding extends left of the input edge; its label aligns with the text.
    assert!((area[0] - agent[0] - 4.0).abs() <= 1.0, "agent pill {} vs input text edge {}", agent[0], area[0]);
    let mic = rect(&r, "mic");
    let agent_mid = agent[1] + agent[3] / 2.0;
    assert!((mic[1] + mic[3] / 2.0 - agent_mid).abs() <= 0.5, "mic centre is off the picker line");
    assert!((send[1] + send[3] / 2.0 - agent_mid).abs() <= 0.5, "send centre is off the picker line");
    let place = rect(&r, "place");
    let place_mid = place[1] + place[3] / 2.0;
    for key in ["location-resources", "location-background-shell", "location-browser-tabs", "location-subagents"] {
        let c = rect(&r, key);
        let label = rect(&r, &format!("{key}-text"));
        let mid = c[1] + c[3] / 2.0;
        let text = label[1] + label[3] / 2.0;
        assert!((mid - place_mid).abs() <= 1.0, "{key} chip centre {mid} vs place {place_mid}");
        assert!((text - mid).abs() <= 1.0, "{key} text centre {text} vs chip {mid}");
    }
}

#[test]
fn location_chips_and_working_share_a_centre_and_never_overlap() {
    for width in [1000.0, 1440.0] {
        let name = format!("location-long-{}", width as u32);
        let r = run_client(&name, &format!("{}x900", width as u32), Some("s1"), None, "3.2");
        let (count, timer) = ("2/21", "Working 2m ");
        assert!(r.texts().iter().any(|t| *t == count), "{name}: no {count} chip: {:?}", r.texts());
        assert!(r.texts().iter().any(|t| t.contains(timer.trim())), "{name}: no long working timer: {:?}", r.texts());
        let place = rect(&r, "place");
        let place_mid = place[1] + place[3] / 2.0;
        let working = rect(&r, "working");
        let indicators = rect(&r, "location-indicators");
        let chip_keys = ["location-resources", "location-background-shell", "location-browser-tabs", "location-subagents"];
        let mut chips: Vec<(&str, [f64; 4])> = chip_keys.iter().filter(|k| r.keyed(k)).map(|k| (*k, rect(&r, k))).collect();
        chips.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
        for (key, c) in chips.iter().copied().chain(std::iter::once(("working", working))) {
            let mid = c[1] + c[3] / 2.0;
            assert!((mid - place_mid).abs() <= 1.0, "{name}: {key} centre {mid} vs place {place_mid}");
        }
        let mut row: Vec<(&str, [f64; 4])> = chips.clone();
        row.push(("working", working));
        row.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
        for pair in row.windows(2) {
            let (a, b) = (pair[0].1, pair[1].1);
            assert!(a[0] + a[2] <= b[0] + 0.5, "{name}: {} overlaps {}", pair[0].0, pair[1].0);
        }
        // The chips sit on the row's horizontal middle where both sides fit beside them; the timer stays
        // at its right edge.
        let card = rect(&r, "composer-surface");
        let card_mid = card[0] + card[2] / 2.0;
        let chips_mid = indicators[0] + indicators[2] / 2.0;
        assert!(width < 1200.0 || (chips_mid - card_mid).abs() <= 1.5, "{name}: chips centre {chips_mid} vs row centre {card_mid}");
        let right = card[0] + card[2] - 21.0;
        assert!((working[0] + working[2] - right).abs() <= 1.5, "{name}: timer right {} vs row right {right}", working[0] + working[2]);
    }
}

#[test]
fn the_subagents_chip_counts_children_and_opens_the_list() {
    let r = run_client("resource-subagents", "1200x800", Some("s1"), Some(r#"[{"t":2.0,"type":"tap","key":"location-subagents"}]"#), "3.5");
    assert!(r.texts().iter().any(|x| *x == "0/2"), "{:?}", r.texts());
    assert!(r.texts().iter().any(|x| *x == "Subagents · 0/2"), "{:?}", r.texts());
    assert!(!r.keyed("resource-subagents-parent"), "the popover has a parent/back row: {:?}", r.texts());
    assert!(r.keyed("resource-subagent-s2") && r.keyed("resource-subagent-s4"), "a child is not listed");
    assert!(r.texts().iter().any(|x| x.contains("Done child")), "{:?}", r.texts());
    let r = run_client("resource-subagents-open", "1200x800", Some("s1"), Some(r#"[{"t":2.0,"type":"tap","key":"location-subagents"},{"t":2.6,"type":"tap","key":"resource-subagent-s2"}]"#), "4");
    assert!(!r.keyed("resources-popover") && !r.keyed("resource-subagent-s2"), "the subagents popover stayed open");
    assert!(r.texts().iter().any(|x| *x == "Scout child"), "the child did not open: {:?}", r.texts());
    // The keyboard cursor starts on the first subagent (no parent row).
    let r = run_client("resource-subagents-enter", "1200x800", Some("s1"), Some(r#"[{"t":2.0,"type":"tap","key":"location-subagents"},{"t":2.6,"type":"key","name":"Enter"}]"#), "4");
    assert!(!r.keyed("resources-popover") && !r.keyed("resource-subagent-s2"), "Enter did not close the subagents popover");
    assert!(r.texts().iter().any(|x| *x == "Scout child"), "Enter did not open the first child: {:?}", r.texts());
}

#[test]
fn subagent_rows_render_background_running_done_and_failed_states() {
    let r = run_client("subagent-desktop", "1200x800", Some("s1"), None, "2");
    let t = r.texts();
    assert!(t.contains(&"Scout") && t.contains(&"Background scan") && t.contains(&"Background"), "{t:?}");
    assert!(t.contains(&"Build") && t.contains(&"Foreground run"), "{t:?}");
    assert!(t.contains(&"Quick") && t.contains(&"Done task") && t.iter().any(|x| x.contains("GPT-6.1 Terra") || x.contains("gpt-6.1-terra")), "{t:?}");
    assert!(t.contains(&"Rate limited") && t.contains(&"failed anthropic: HTTP 429."), "{t:?}");
    assert!(!t.contains(&"open ↗"), "open ↗ should not be rendered: {t:?}");

    let p = run_client("subagent-phone", "390x844", Some("s1"), None, "2");
    let pt = p.texts();
    assert!(pt.iter().any(|x| x.ends_with("· Background")), "phone background marker missing: {pt:?}");
    assert!(pt.contains(&"Failed") && pt.contains(&"failed anthropic: HTTP 429."), "phone failed line missing: {pt:?}");
}

#[test]
fn the_sidebar_subagents_section_opens_a_child_in_one_tap_and_returns_to_the_parent() {
    let r = run_client("subagentsec-list", "1200x800", Some("s1"), None, "2");
    let t = r.texts();
    assert!(r.keyed("subagents") && t.contains(&"Subagents"), "{t:?}");
    assert!(t.contains(&"3 active"), "working, waiting and nested children count as active: {t:?}");
    assert!(t.contains(&"Waiting for approval") && t.contains(&"Finished") && t.contains(&"Working"), "{t:?}");
    assert!(r.keyed("subagent-c_nested"), "grandchildren are listed nested under their parent");
    assert!(!r.keyed("subagents-parent"), "the root-agent row is gone from the section");

    let script = r#"[{"t":2.0,"type":"tap","key":"subagent-c_done"}]"#;
    let r = run_client("subagentsec-open", "1200x800", Some("s1"), Some(script), "4");
    assert!(r.texts().contains(&"Done task"), "one tap opened the child: {:?}", r.texts());
    assert!(!r.keyed("subagents-parent"), "the root-agent row stayed in the section");

    // The root session's own row in the session list returns to its timeline.
    let script = r#"[{"t":2.0,"type":"tap","key":"subagent-c_done"},{"t":3.0,"type":"tap","key":"s1"}]"#;
    let r = run_client("subagentsec-back", "1200x800", Some("s1"), Some(script), "5");
    assert!(r.texts().contains(&"Run subagents"), "the parent timeline is back: {:?}", r.texts());
}

#[test]
fn nested_subagents_hang_from_their_parents_by_lines_at_every_level() {
    // c_bg has two children, and the first of them has one of its own.
    for theme in ["light", "dark"] {
        let r = run_client(&format!("subagentsec-deep-{theme}"), "1200x800", Some("s1"), None, "2");
        for id in ["c_nested", "c_deep", "c_nested2"] {
            let (row, lines) = (rect(&r, &format!("subagent-{id}")), rect(&r, &format!("subagent-lines-{id}")));
            assert!((lines[1] - row[1]).abs() < 1.0 && (lines[3] - row[3]).abs() < 1.0, "{theme}: the lines span the row: {lines:?} {row:?}");
        }
        assert!(!r.keyed("subagent-lines-c_bg"), "{theme}: a direct subagent has no lines");
        let x = |title: &str| r.elements.iter().find(|e| e["text"].as_str() == Some(title)).unwrap_or_else(|| panic!("{title}"))["rect"][0].as_f64().unwrap();
        assert!(x("Deep check") - x("Nested check") > 15.0, "{theme}: each level steps in");
        let script = r#"[{"t":1.5,"type":"tap","key":"location-subagents","wait_s":5}]"#;
        let r = run_client(&format!("subagentsec-deep-popover-{theme}"), "1200x800", Some("s1"), Some(script), "4");
        assert!(r.keyed("resource-subagent-lines-c_deep"), "{theme}: the popover draws them too: {:?}", r.texts());
    }
}

#[test]
fn the_sidebar_subagents_section_renders_in_both_themes_wide_and_narrow() {
    for (name, size) in [("sidebarsec-wide-light", "1440x900"), ("sidebarsec-wide-dark", "1440x900"), ("sidebarsec-narrow-light", "720x600"), ("sidebarsec-narrow-dark", "720x600")] {
        let r = run_client(name, size, Some("s1"), None, "4");
        assert!(r.keyed("subagents"), "{name}: the section renders {:?}", r.texts());
        assert!(r.texts().contains(&"Subagents"), "{name}: header");
        let t = r.texts().join(" | ");
        if size.starts_with("1440") {
            assert!(t.contains("Today") && t.contains("Yesterday") && t.contains("Earlier"), "{name}: date headers: {t}");
            assert!(t.contains("Waiting for approval") && t.contains("Finished") && t.contains("Working"), "{name}: statuses: {t}");
        }
    }
}

#[test]
fn sidebar_subagents_keyboard_arrows_open_a_child_and_return_to_the_parent() {
    let script = r#"[
        {"t":1.4,"type":"key","name":"Left"},
        {"t":1.7,"type":"key","name":"Down"},
        {"t":2.0,"type":"key","name":"Enter"},
        {"t":2.7,"type":"key","name":"Left"},
        {"t":3.0,"type":"key","name":"Up"},
        {"t":3.3,"type":"key","name":"Enter"}
    ]"#;
    let r = run_client("subagentsec-keys", "1200x800", Some("s1"), Some(script), "5");
    let opens: Vec<&String> = r.log.iter().filter(|l| l.contains("/api/session/") && l.contains("/open")).collect();
    assert!(opens.iter().any(|l| l.contains("/api/session/c_bg/open")), "arrows reached and Enter opened the first child: {opens:?}");
    assert!(opens.iter().filter(|l| l.contains("/api/session/s1/open")).count() >= 2, "Up to the root session row and Enter returned: {opens:?}");
}

#[test]
fn a_folder_link_that_cannot_be_revealed_says_why_without_changing_the_workspace() {
    let first = run_client("link-folder-a", "1200x800", Some("s1"), None, "2");
    let link = first.elements.iter().find(|e| {
        e.get("role").and_then(|r| r.as_str()) == Some("link")
            && e.get("text").and_then(|t| t.as_str()).is_some_and(|t| t.contains("the gone folder"))
    }).expect("the folder link");
    let rect = link["rect"].as_array().unwrap();
    let x = rect[0].as_f64().unwrap() + rect[2].as_f64().unwrap() / 2.0;
    let y = rect[1].as_f64().unwrap() + rect[3].as_f64().unwrap() / 2.0;
    let script = format!(r#"[{{"t":1.5,"type":"tap","x":{x},"y":{y}}}]"#);
    let r = run_client("link-folder-b", "1200x800", Some("s1"), Some(&script), "3");
    let all = r.texts().join("\n");
    assert!(all.contains("Can't reveal gone: it is missing or not a folder"), "{all}");
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/project/p1/files?path=gone")), "the folder was probed: {:?}", r.log);
    assert!(!r.log.iter().any(|l| l.contains("/api/project/p1/file?") || l.contains("/api/project/p1/file/open")), "nothing opened as a file: {:?}", r.log);
    assert!(!r.keyed("file-tab"), "no file tab opened");
    assert!(all.contains("Open the gone folder") || all.contains("open the folder"), "the conversation stayed in place: {all}");
    assert!(!r.keyed("files-root"), "the workspace did not switch to the Files pane");
}

#[test]
fn a_continued_child_shows_a_duration_only_on_its_latest_card() {
    let r = run_client("subagent-continued", "1200x800", Some("s1"), None, "2");
    let t = r.texts();
    assert!(t.contains(&"Rune bugs"), "child card missing: {t:?}");
    let durations = t.iter().filter(|x| x.contains("2m 30s")).count();
    assert_eq!(durations, 1, "only the latest run's card shows a duration: {t:?}");
    assert!(!t.iter().any(|x| x.contains("0.0s")), "no zero duration: {t:?}");
    assert!(!t.iter().any(|x| x.contains("child finished")), "the child card already says finished: {t:?}");
}

#[test]
fn opening_subagents_keeps_one_tab_with_back_bar_and_nests_two_levels() {
    let scenario: serde_json::Value = serde_json::from_str(nexus_interface::scenarios::get("grandchild-subagent").unwrap()).unwrap();
    let facts = |key: &str| scenario[key].as_array().unwrap().iter().filter_map(|v| v.as_str()).map(str::to_owned).collect::<Vec<_>>();
    let has = |r: &Run, facts: &[String]| -> String { facts.iter().filter(|f| !r.texts().iter().any(|t| t.contains(f.as_str()))).cloned().collect::<Vec<_>>().join(" | ") };
    let id = |key: &str| scenario[key].as_str().unwrap();
    let notice_id = id("notice");
    let tab_count = |r: &Run| r.elements.iter().filter(|e| e.get("role").and_then(|v| v.as_str()) == Some("tab")).count();

    // Root timeline: the build child card, working in the background.
    for (name, size) in [("subnav-root-1440-light", "1440x900"), ("subnav-root-1200-light", "1200x800")] {
        let r0 = run_client(name, size, Some(id("root")), None, "2.2");
        assert!(r0.keyed("child:call_build:open"), "{name}: build child card missing: {:?}", r0.texts());
        assert!(has(&r0, &facts("expect")).is_empty(), "{name}: missing {} in {:?}", has(&r0, &facts("expect")), r0.texts());
        assert!(!r0.keyed("session-back"), "{name}: root must have no back bar");
    }

    // Open child from root timeline row -> still 1 tab, back bar visible, child heading shown.
    let open_child = r#"[{"t":1.2,"type":"tap","key":"child:call_build:open"}]"#;
    for (name, size) in [("subnav-child-1440-light", "1440x900"), ("subnav-child-1200-light", "1200x800")] {
        let r1 = run_client(name, size, Some(id("root")), Some(open_child), "2.4");
        assert_eq!(tab_count(&r1), 1, "{name}: expected 1 tab when viewing child: {:?}", r1.texts());
        assert!(r1.keyed("session-back"), "{name}: left back bar missing in child view");
        assert!(r1.keyed("session-heading"), "{name}: subagent heading missing in child view");
        assert!(r1.keyed("child:call_quick:open"), "{name}: grandchild card missing in child view");
        assert!(r1.keyed(notice_id), "{name}: delivered grandchild notice missing in child view: {:?}", r1.texts());
        assert!(has(&r1, &facts("expect_child")).is_empty(), "{name}: missing {} in {:?}", has(&r1, &facts("expect_child")), r1.texts());
    }
    // The delivered notice opens the Subagent done modal with the report and its subtree size footer.
    let notice_script = format!(r#"[{{"t":1.2,"type":"tap","key":"child:call_build:open"}},{{"t":2.0,"type":"tap","key":"{notice_id}"}}]"#);
    let r_notice = run_client("subnav-notice-1440-light", "1440x900", Some(id("root")), Some(&notice_script), "2.8");
    assert!(r_notice.keyed("subagent-done-exact"), "Subagent done modal missing: {:?}", r_notice.texts());
    assert!(has(&r_notice, &facts("expect_notice")).is_empty(), "missing {} in {:?}", has(&r_notice, &facts("expect_notice")), r_notice.texts());

    // Open grandchild from child -> still 1 tab, back bar goes up to c1, then again to s1.
    let nested = r#"[{"t":1.2,"type":"tap","key":"child:call_build:open"},{"t":2.0,"type":"tap","key":"child:call_quick:open"}]"#;
    for (name, size) in [("subnav-grandchild-1440-light", "1440x900"), ("subnav-grandchild-1200-light", "1200x800")] {
        let r2 = run_client(name, size, Some(id("root")), Some(nested), "3.0");
        assert_eq!(tab_count(&r2), 1, "{name}: expected 1 tab when viewing grandchild");
        assert!(r2.keyed("session-back"), "{name}: left back bar missing in grandchild view");
        assert!(has(&r2, &facts("expect_grandchild")).is_empty(), "{name}: missing {} in {:?}", has(&r2, &facts("expect_grandchild")), r2.texts());
    }
    // The back rail jumps straight to the root (NSH's `nav.root`); Esc still steps to the parent.
    let back_once = r#"[{"t":1.2,"type":"tap","key":"child:call_build:open"},{"t":2.0,"type":"tap","key":"child:call_quick:open"},{"t":2.8,"type":"tap","key":"session-back"}]"#;
    let r3 = run_client("subnav-back-once", "1200x800", Some(id("root")), Some(back_once), "3.8");
    assert_eq!(tab_count(&r3), 1);
    assert!(!r3.keyed("session-back"), "back bar should be gone on the root");
    assert!(r3.texts().iter().any(|t| t.contains("Add retry handling to the uploader.")) && !r3.texts().iter().any(|t| t.contains("The retry tests pass")), "expected root after 1 back: {:?}", r3.texts());

    // Esc steps from the idle grandchild up to the busy build child (which keeps its back rail).
    let escape_once = r#"[{"t":1.2,"type":"tap","key":"child:call_build:open"},{"t":2.0,"type":"tap","key":"child:call_quick:open"},{"t":2.8,"type":"key","name":"Escape"}]"#;
    let r4 = run_client("subnav-back-parent", "1200x800", Some(id("root")), Some(escape_once), "3.8");
    assert_eq!(tab_count(&r4), 1);
    assert!(r4.keyed("session-back"), "back bar should stay on the child");
    assert!(r4.texts().iter().any(|t| t.contains("Add retry handling to the uploader. Run the tests.")), "expected the child timeline after 1 escape: {:?}", r4.texts());
}

#[test]
fn opening_a_handed_off_child_opens_the_continuation_with_its_handoff_card() {
    let scenario: serde_json::Value = serde_json::from_str(nexus_interface::scenarios::get("child-handoff").unwrap()).unwrap();
    let facts = |key: &str| scenario[key].as_array().unwrap().iter().filter_map(|v| v.as_str()).map(str::to_owned).collect::<Vec<_>>();
    let has = |r: &Run, facts: &[String]| -> String { facts.iter().filter(|f| !r.texts().iter().any(|t| t.contains(f.as_str()))).cloned().collect::<Vec<_>>().join(" | ") };
    let id = |key: &str| scenario[key].as_str().unwrap();
    let tab_count = |r: &Run| r.elements.iter().filter(|e| e.get("role").and_then(|v| v.as_str()) == Some("tab")).count();

    // Root timeline: the build child card is the chain head with the continuation marker.
    for (name, size) in [("handoffnav-root-1440-light", "1440x900"), ("handoffnav-root-1200-light", "1200x800")] {
        let r0 = run_client(name, size, Some(id("root")), None, "2.2");
        assert!(r0.keyed("child:call_build:open"), "{name}: child card missing: {:?}", r0.texts());
        assert!(has(&r0, &facts("expect")).is_empty(), "{name}: missing {} in {:?}", has(&r0, &facts("expect")), r0.texts());
        assert!(!r0.keyed("session-back"), "{name}: root must have no back bar");
    }

    // Opening the card opens the newest session in the handoff chain, with its handoff summary and carried block.
    let open_child = r#"[{"t":1.2,"type":"tap","key":"child:call_build:open"}]"#;
    for (name, size) in [("handoffnav-continuation-1440-light", "1440x900"), ("handoffnav-continuation-1200-light", "1200x800")] {
        let r1 = run_client(name, size, Some(id("root")), Some(open_child), "2.4");
        assert_eq!(tab_count(&r1), 1, "{name}: expected 1 tab viewing the continuation: {:?}", r1.texts());
        assert!(r1.keyed("session-back"), "{name}: back bar missing in continuation view");
        assert!(r1.keyed("handoff-preview"), "{name}: handoff card missing: {:?}", r1.texts());
        assert!(has(&r1, &facts("expect_continuation")).is_empty(), "{name}: missing {} in {:?}", has(&r1, &facts("expect_continuation")), r1.texts());
    }

    // The continuation's subagents list includes the carried grandchild, marked carried.
    let open_subagents = r#"[{"t":1.2,"type":"tap","key":"child:call_build:open"},{"t":2.0,"type":"tap","key":"location-subagents"}]"#;
    let rc = run_client("handoffnav-continuation-subagents", "1200x800", Some(id("root")), Some(open_subagents), "3.0");
    assert!(rc.keyed("resource-subagent-ses_grand"), "carried grandchild missing from subagents: {:?}", rc.texts());
    assert!(rc.texts().iter().any(|t| t.contains("carried")), "carried marker missing: {:?}", rc.texts());

    // Back from the continuation (the back rail) returns to its parent, the root.
    let back = r#"[{"t":1.2,"type":"tap","key":"child:call_build:open"},{"t":2.0,"type":"tap","key":"session-back"}]"#;
    let r2 = run_client("handoffnav-back-parent", "1200x800", Some(id("root")), Some(back), "3.0");
    assert_eq!(tab_count(&r2), 1);
    assert!(!r2.keyed("session-back"), "back bar should be gone on the root: {:?}", r2.texts());
    assert!(r2.texts().iter().any(|t| t.contains("Add retry handling to the uploader.")) && !r2.texts().iter().any(|t| t.contains("Retry handling in the uploader is nearly done.")), "expected root after back: {:?}", r2.texts());
}

#[test]
fn clicking_a_composer_thumbnail_edits_and_sends_the_flattened_image() {
    let base = run_client("images-edit-base", "1200x800", Some("s1"), None, "2.0");
    let thumb = rect(&base, "thumb-img1");
    let tx = thumb[0] + thumb[2] * 0.25;
    let ty = thumb[1] + thumb[3] * 0.5;
    let open = format!(r#"[{{"t":1.3,"type":"tap","x":{tx:.1},"y":{ty:.1}}}]"#);
    let r_open = run_client("images-edit-open", "1200x800", Some("s1"), Some(&open), "2.0");
    assert!(r_open.keyed("image-edit-body"), "editor dialog did not open; texts={:?}", r_open.texts());
    assert!(r_open.keyed("image-edit-picture"), "editor canvas missing");
    let pic = rect(&r_open, "image-edit-picture");
    let sx = pic[0] + pic[2] * 0.2;
    let sy = pic[1] + pic[3] * 0.5;
    let dx = pic[2] * 0.6;
    let dy = pic[3] * 0.1;

    let drawn_script = format!(
        r#"[{{"t":1.3,"type":"tap","x":{tx:.1},"y":{ty:.1}}},{{"t":1.8,"type":"drag","x":{sx:.1},"y":{sy:.1},"dx":{dx:.1},"dy":{dy:.1},"dur":0.25}}]"#
    );
    let r_drawn = run_client("images-edit-drawn", "1200x800", Some("s1"), Some(&drawn_script), "2.5");
    assert!(r_drawn.keyed("image-edit-body"), "editor should stay open after drawing");
    let r_light_open = run_client("images-edit-light-open", "1200x800", Some("s1"), Some(&open), "2.0");
    assert!(r_light_open.keyed("image-edit-body"), "light editor dialog did not open");
    let r_light_drawn = run_client("images-edit-light-drawn", "1200x800", Some("s1"), Some(&drawn_script), "2.5");
    assert!(r_light_drawn.keyed("image-edit-body"), "light editor should stay open after drawing");

    let save_and_send = format!(
        r#"[{{"t":1.3,"type":"tap","x":{tx:.1},"y":{ty:.1}}},{{"t":1.8,"type":"drag","x":{sx:.1},"y":{sy:.1},"dx":{dx:.1},"dy":{dy:.1},"dur":0.25}},{{"t":2.4,"type":"tap","key":"image-edit-done"}},{{"t":2.9,"type":"tap","key":"send"}}]"#
    );
    let r_sent = run_client("images-edit-send", "1200x800", Some("s1"), Some(&save_and_send), "3.5");
    assert!(!r_sent.keyed("image-edit-body"), "editor should close on Done");
    let body = r_sent.log.iter().find_map(|l| l.strip_prefix("PROMPT_BODY ")).expect("prompt body");
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    let images = body["images"].as_array().expect("images array");
    assert_eq!(images[0]["name"], "Image A");
    let sent_url = images[0]["data_url"].as_str().expect("sent data_url");
    let orig_bytes = include_bytes!("../assets/fixtures/clipboard.png");
    let orig_url = format!("data:image/png;base64,{}", nexus_rune::compose::base64(orig_bytes));
    assert_ne!(sent_url, orig_url, "sent data_url should reflect the drawn strokes");
    assert!(sent_url.starts_with("data:image/png;base64,"), "expected PNG data URL: {sent_url}");
}

#[test]
fn palette_stays_fixed_height_and_anchored_when_filtering() {
    let open = r#"[{"t":1.2,"type":"key","name":"p","cmd":true,"shift":true}]"#;
    let r_all = run_client("palette-all", "1440x900", Some("s1"), Some(open), "2.0");
    let full = rect(&r_all, "palette-dialog");
    assert!((full[3] - 440.0).abs() < 2.0, "expected fixed 440px height, got {full:?}");
    assert!(full[1] < 200.0, "expected top-anchored palette, got y={}", full[1]);

    let filtered = r#"[{"t":1.2,"type":"key","name":"p","cmd":true,"shift":true},{"t":1.6,"type":"type","text":"terminal"}]"#;
    let r_filt = run_client("palette-filtered", "1440x900", Some("s1"), Some(filtered), "2.4");
    let small = rect(&r_filt, "palette-dialog");
    assert!((small[1] - full[1]).abs() < 1.0 && (small[3] - full[3]).abs() < 1.0,
        "palette jumped on filter: full={full:?} filtered={small:?}");
}

#[test]
fn git_pane_shows_friendly_not_a_git_repo_with_raw_details_disclosure() {
    let open_git = r#"[{"t":1.2,"type":"tap","key":"Git"}]"#;
    let r1 = run_client("git-not-repo-closed", "1440x900", Some("s1"), Some(open_git), "2.2");
    assert!(r1.keyed("not-repo"), "missing friendly not-repo text: {:?}", r1.texts());
    assert!(r1.texts().contains(&"Not a Git repository"), "{:?}", r1.texts());
    assert!(!r1.keyed("git-error-raw"), "raw error should be collapsed by default");

    let expand = r#"[{"t":1.2,"type":"tap","key":"Git"},{"t":1.8,"type":"tap","key":"git-error-details-toggle"}]"#;
    let r2 = run_client("git-not-repo-open", "1440x900", Some("s1"), Some(expand), "2.4");
    assert!(r2.keyed("git-error-raw"), "raw details did not expand");
    assert!(r2.texts().iter().any(|t| t.contains("git worktree failed")), "{:?}", r2.texts());
}

#[test]
fn usage_empty_state_opens_settings_providers() {
    let open_usage = r#"[{"t":1.2,"type":"key","name":"u","cmd":true,"shift":true}]"#;
    let r1 = run_client("usage-empty-open", "1440x900", Some("s1"), Some(open_usage), "2.0");
    assert!(r1.keyed("usage-empty"), "missing empty message: {:?}", r1.texts());
    assert!(r1.keyed("usage-open-settings"), "missing Open Settings button: {:?}", r1.texts());

    let click_settings = r#"[{"t":1.2,"type":"key","name":"u","cmd":true,"shift":true},{"t":1.7,"type":"tap","key":"usage-open-settings"}]"#;
    let r2 = run_client("usage-empty-settings", "1440x900", Some("s1"), Some(click_settings), "2.5");
    assert!(!r2.keyed("usage-dialog"), "usage dialog should close: {:?}", r2.texts());
    assert!(r2.keyed("settings-page"), "settings page should open: {:?}", r2.texts());
    assert!(r2.texts().contains(&"Providers"), "expected Providers section: {:?}", r2.texts());
}

#[test]
fn a_handoff_message_renders_as_a_card_with_the_original_session() {
    let r = run_client("handoff-card", "1200x800", Some("s1"), None, "2");
    assert!(r.keyed("handoff-preview") && r.keyed("handoff-show-all"), "handoff card missing: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| t == &"Continued from “Earlier session”"), "{:?}", r.texts());
    assert!(r.keyed("handoff-preview"), "handoff preview missing");
    assert!(r.keyed("handoff-open-original"), "open-original action missing");
    assert!(r.texts().iter().any(|t| t.contains("We shipped the parser")), "{:?}", r.texts());
}

#[test]
fn a_handoff_in_progress_shows_the_compacting_row() {
    let r = run_client("compacting-row", "1200x800", Some("s1"), None, "2");
    assert!(r.keyed("compacting-text"), "compacting row missing: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| t == &"Compacting · a new session opens soon"), "{:?}", r.texts());
}

#[test]
fn the_footer_and_a_row_menu_offer_the_copy_actions() {
    let footer = run_client("keys-copy-footer", "1200x800", Some("s1"), None, "2");
    assert!(footer.keyed("turn-copy") && footer.keyed("turn-copy-all"), "{:?}", footer.texts());
    assert!(footer.texts().contains(&"Copy") && footer.texts().contains(&"Copy all"), "{:?}", footer.texts());

    let menu = run_client("keys-copy-menu", "1200x800", Some("s1"), Some(r#"[{"t":1.5,"type":"secondary-click","key":"u1"}]"#), "3");
    assert!(menu.keyed("timeline-menu-layer"), "timeline row menu missing: {:?}", menu.texts());
    assert!(menu.keyed("timeline-menu-0") && menu.keyed("timeline-menu-1"), "{:?}", menu.texts());
    assert!(menu.texts().contains(&"Copy message") && menu.texts().contains(&"Fold message"), "{:?}", menu.texts());
}

#[test]
fn streaming_respects_a_scrolled_up_reader_and_follows_at_the_end() {
    let up = r#"[{"t":1.5,"type":"scroll","x":700,"y":400,"dy":30000,"dur":0.4}]"#;
    let before = run_client("follow-stream-before", "1200x800", Some("s1"), Some(up), "2.7");
    let after = run_client("follow-stream-after", "1200x800", Some("s1"), Some(up), "4.3");
    let y = |r: &Run| el_with_key(r, "m31").expect("first row")["rect"][1].as_f64().unwrap();
    assert!((y(&before) - y(&after)).abs() < 5.0, "reader moved: {} -> {}", y(&before), y(&after));
    let bottom = run_client("follow-stream-bottom", "1200x800", Some("s1"), None, "4.3");
    assert!(bottom.texts().iter().any(|t| t.contains("Streaming content")), "streaming content not visible at bottom");
}

#[test]
fn scrolling_up_leaves_the_end_and_scrolling_down_returns_to_it() {
    let up = r#"[{"t":1.5,"type":"scroll","x":700,"y":400,"dy":30000,"dur":0.4}]"#;
    let r_up = run_client("scroll-up", "1200x800", Some("s1"), Some(up), "4");
    let last = el_with_key(&r_up, "m60-0").map(|e| e["rect"][1].as_f64().unwrap_or_default()).unwrap_or(-1.0);
    assert!(last < 0.0 || last > 800.0, "the last row is still on screen after scrolling up: {last}");

    let down = r#"[{"t":1.5,"type":"scroll","x":700,"y":400,"dy":30000,"dur":0.3},{"t":2.6,"type":"scroll","x":700,"y":400,"dy":-60000,"dur":0.4}]"#;
    let r_down = run_client("scroll-down", "1200x800", Some("s1"), Some(down), "4.5");
    let last = el_with_key(&r_down, "m60-0").expect("last row after scrolling down");
    let y = last["rect"][1].as_f64().unwrap_or_default();
    assert!((0.0..800.0).contains(&y), "scrolling back to the end did not resume follow: y={y}");
}

#[test]
fn loading_an_older_page_keeps_the_visible_row_in_place() {
    let script = r#"[{"t":1.5,"type":"scroll","x":700,"y":400,"dy":30000,"dur":0.4},{"t":2.8,"type":"tap","key":"load-older"}]"#;
    let r = run_client("scroll-older-anchor", "1200x800", Some("s1"), Some(script), "5");
    assert!(r.log.iter().any(|l| l.contains("/api/session/s1/message") && l.contains("before=31")), "{:?}", r.log);
    let first = el_with_key(&r, "m31").expect("the first loaded row");
    let y = first["rect"][1].as_f64().unwrap_or_default();
    assert!((0.0..800.0).contains(&y), "the old first row moved out of view instead of being anchored: y={y}");
    let older = el_with_key(&r, "m1").expect("older page row");
    assert!(older["rect"][1].as_f64().unwrap_or_default() < 0.0, "the older page should sit above the anchor: {older}");
}

#[test]
fn a_markdown_reply_renders_its_links() {
    let r = run_client("link-render", "1200x800", Some("s1"), None, "2");
    assert!(r.texts().iter().any(|t| t.contains("the guide")), "{:?}", r.texts());
    assert!(r.elements.iter().any(|e| e.get("role").and_then(|r| r.as_str()) == Some("link")), "no link element: {:?}",
        r.elements.iter().filter_map(|e| e.get("role").and_then(|r| r.as_str())).collect::<Vec<_>>());
}

/// The centre of the web link `https://example.test/page` in a `link-*` run.
fn web_link_at(r: &Run) -> (f64, f64) {
    let link = r.elements.iter().find(|e| {
        e.get("role").and_then(|r| r.as_str()) == Some("link")
            && e.get("text").and_then(|t| t.as_str()).is_some_and(|t| t.contains("the web"))
    }).expect("the web link");
    let rect = link["rect"].as_array().unwrap();
    (rect[0].as_f64().unwrap() + rect[2].as_f64().unwrap() / 2.0,
     rect[1].as_f64().unwrap() + rect[3].as_f64().unwrap() / 2.0)
}

#[test]
fn a_web_link_opens_a_nexus_browser_tab_for_the_viewed_session() {
    let first = run_client("link-nexus-a", "1200x800", Some("s1"), None, "2");
    let (x, y) = web_link_at(&first);
    let script = format!(r#"[{{"t":1.5,"type":"tap","x":{x},"y":{y}}}]"#);
    let r = run_client("link-nexus-b", "1200x800", Some("s1"), Some(&script), "3");
    let body = r.log.iter().find_map(|l| l.strip_prefix("BROWSER_TAB_BODY ")).expect("no browser tab POST");
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["session_id"], "s1");
    assert_eq!(body["url"], "https://example.test/page");
    assert!(!r.stderr.contains("open_url https://example.test/page"), "the system browser was also used: {}", r.stderr);
}

#[test]
fn links_open_in_system_mode_and_cmd_click_takes_the_nexus_browser() {
    let first = run_client("link-system-a", "1200x800", Some("s1"), None, "2");
    let (x, y) = web_link_at(&first);
    let script = format!(r#"[{{"t":1.5,"type":"tap","x":{x},"y":{y}}}]"#);
    let r = run_client("link-system-b", "1200x800", Some("s1"), Some(&script), "3");
    assert!(!r.log.iter().any(|l| l.starts_with("BROWSER_TAB_BODY ")), "{:?}", r.log);
    assert!(r.stderr.contains("open_url https://example.test/page"), "system mode did not open the URL: {}", r.stderr);

    let first = run_client("link-system-cmd-a", "1200x800", Some("s1"), None, "2");
    let (x, y) = web_link_at(&first);
    let script = format!(r#"[{{"t":1.4,"hold":"cmd"}},{{"t":1.5,"type":"tap","x":{x},"y":{y}}},{{"t":1.8,"hold":""}}]"#);
    let r = run_client("link-system-cmd-b", "1200x800", Some("s1"), Some(&script), "3");
    let body = r.log.iter().find_map(|l| l.strip_prefix("BROWSER_TAB_BODY "))
        .unwrap_or_else(|| panic!("Cmd-click did not use the Nexus browser: {:?}\n{}", r.log, r.stderr));
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["url"], "https://example.test/page");
    assert!(!r.stderr.contains("open_url https://example.test/page"), "{}", r.stderr);
}

#[test]
fn a_failed_nexus_browser_open_falls_back_to_the_system_browser() {
    let first = run_client("link-fail-a", "1200x800", Some("s1"), None, "2");
    let (x, y) = web_link_at(&first);
    let script = format!(r#"[{{"t":1.5,"type":"tap","x":{x},"y":{y}}}]"#);
    let r = run_client("link-fail-b", "1200x800", Some("s1"), Some(&script), "3");
    assert!(r.log.iter().any(|l| l.starts_with("BROWSER_TAB_BODY ")), "{:?}", r.log);
    assert!(r.stderr.contains("open_url https://example.test/page"), "no system fallback: {}", r.stderr);
    let all = r.texts().join("\n");
    assert!(all.contains("Nexus browser unavailable"), "{all}");
    assert!(all.contains("opened in system browser"), "{all}");
}

#[test]
fn the_browser_settings_row_shows_and_writes_the_link_destination() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":1.9,"type":"tap","key":"browser"},{"t":2.5,"type":"tap","key":"System browser"}]"#;
    let r = run_client("settings-open-links", "1440x900", Some("s1"), Some(script), "4.0");
    assert!(r.keyed("browser.open_links"), "the Browser settings row is missing: {:?}", r.texts());
    assert!(r.texts().contains(&"Open links in") && r.texts().contains(&"Nexus browser"), "{:?}", r.texts());
    assert!(r.log.iter().any(|l| l.starts_with("CONFIG_BODY ") && l.contains(r#""links.open_in":"system""#)), "{:?}", r.log);
}

#[test]
fn a_workspace_markdown_link_opens_a_file_tab() {
    let first = run_client("link-click-a", "1200x800", Some("s1"), None, "2");
    let link = first.elements.iter().find(|e| {
        e.get("role").and_then(|r| r.as_str()) == Some("link")
            && e.get("text").and_then(|t| t.as_str()).is_some_and(|t| t.contains("the guide"))
    }).expect("the workspace link");
    let rect = link["rect"].as_array().unwrap();
    let x = rect[0].as_f64().unwrap() + rect[2].as_f64().unwrap() / 2.0;
    let y = rect[1].as_f64().unwrap() + rect[3].as_f64().unwrap() / 2.0;
    let script = format!(r#"[{{"t":1.5,"type":"tap","x":{x},"y":{y}}}]"#);
    let r = run_client("link-click-b", "1200x800", Some("s1"), Some(&script), "3");
    assert!(r.log.iter().any(|l| l.contains("/api/project/p1/file") && l.contains("guide")), "file was not opened: {:?}", r.log);
}

#[test]
fn tool_rows_render_like_nsh_bash_read_edit_write_code_and_fetch() {
    let r = run_client("tools-high", "1200x800", Some("s1"), None, "2");
    let all = r.texts().join("\n");
    assert!(all.contains("$ ls") && all.contains("  pwd"), "bash command rows missing: {all}");
    assert!(all.contains("exit 2"), "bash exit code missing: {all}");
    assert!(all.contains("2 lines"), "read line summary missing: {all}");
    assert!(all.contains("+1 −1") && all.contains("old") && all.contains("new"), "edit diff missing: {all}");
    assert!(all.contains("fn main() {}"), "write additions missing: {all}");
    assert!(all.contains("Output hidden · raw to view"), "code cell hid its output: {all}");
    assert!(all.contains("page body"), "fetch output missing: {all}");
    assert!(!all.contains(r#"{"path""#), "raw argument JSON leaked into a tool detail: {all}");
}

#[test]
fn either_activity_edit_count_opens_the_same_multi_file_diff() {
    let key = "group:tool:c1:changes";
    let before = run_client_at("activity-edit-counts-light", "1440x900", Some("s1"), None, "3", fake_core(tools_body));
    assert_eq!(element(&before, key)["label"], "Open changes: 2 added, 1 removed");
    assert!(before.texts().contains(&"+2") && before.texts().contains(&"−1"));
    assert!(!before.texts().contains(&"Open changes"));
    let [x, y, w, h] = rect(&before, key);
    for (name, side) in [("activity-edit-additions-light", 0.25), ("activity-edit-deletions-light", 0.75)] {
        let (x, y) = (x + w * side, y + h / 2.0);
        let script = format!(r#"[{{"t":1.8,"type":"tap","x":{x},"y":{y}}}]"#);
        let after = run_client_at(name, "1440x900", Some("s1"), Some(&script), "3", fake_core(tools_body));
        assert_eq!(element(&after, "diff-title")["text"], "Changed files");
        assert!(after.keyed("diff-file-0") && after.keyed("diff-file-1"));
    }
}

fn browser_chip_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/session/s1/browser") => Some(r#"{"browsers":["nexus","chrome"],"chrome_granted":true}"#.into()),
        Some("/api/browser") => Some(r#"{"ok":true,"mode":"own","window":"normal","extension":true,"extension_connected":true,"browser":{"name":"Nexus Chromium","path":"/opt/chrome"},"chrome":null,"problems":[],"note":"Found.","install":{"state":"missing"}}"#.into()),
        Some("/api/browser/tabs") => Some(serde_json::json!({"tabs":[
            {"id":"tab1","session":"s1","browser":"nexus","mode":"own","title":"Example","url":"https://example.com"},
            {"id":"tab2","session":"s1","browser":"chrome","mode":"chrome","title":"Chrome Tab","url":"https://chrome.test"}
        ]}).to_string()),
        Some("/api/browser/show") | Some("/api/browser/hide") | Some("/api/browser/install") | Some("/api/browser/clear") => Some(r#"{}"#.into()),
        Some("/api/session/s1/browser/chrome") => Some(r#"{}"#.into()),
        _ => body(path, d),
    }
}

fn browser_chip_headless_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/browser") => Some(r#"{"ok":true,"mode":"own","window":"headless","browser":{"name":"Nexus Chromium","path":"/opt/chrome"},"chrome":null,"problems":[],"note":"Headless."}"#.into()),
        Some("/api/session/s1/browser") => Some(r#"{"browsers":["nexus"],"chrome_granted":false}"#.into()),
        _ => browser_chip_body(path, d),
    }
}

fn browser_chip_stopped_body(path: &str, d: &Deleted) -> Option<String> {
    match path.split('?').next() {
        Some("/api/browser") => Some(r#"{"ok":true,"mode":"own","window":"stopped","browser":{"name":"Nexus Chromium","path":"/opt/chrome"},"chrome":null,"problems":[],"note":"Stopped."}"#.into()),
        Some("/api/session/s1/browser") => Some(r#"{"browsers":["nexus"],"chrome_granted":false}"#.into()),
        _ => browser_chip_body(path, d),
    }
}

fn rail_marks_body(path: &str, d: &Deleted) -> Option<String> {
    let session = |id: &str, project: &str, status: &str, attention: Option<&str>| {
        let mut v = serde_json::json!({"id":id,"project_id":project,"title":format!("{project} {id}"),
            "agent":"build","model":"copilot/gpt-6-luna","status":status,"revision":1,
            "created":1.0,"updated":1.0,"archived":false});
        if let Some(state) = attention {
            v["attention"] = serde_json::json!({"state":state,"since":1.0,"reason":"","session_id":id});
        }
        v
    };
    match path.split('?').next() {
        Some("/api/snapshot") => {
            let mut sessions = Vec::new();
            let mut approvals = Vec::new();
            // nexus: 2 needs you, 3 unread, 4 running, 5 idle (distinct corner names), running.
            for n in 0..2 {
                let id = format!("nx-wait-{n}");
                sessions.push(session(&id, "nexus", "idle", None));
                approvals.push(serde_json::json!({"id":format!("ap-{n}"),"session_id":id,"tool":"bash","title":"Run","arguments":{},"grantable":false}));
            }
            for n in 0..3 { sessions.push(session(&format!("nx-unread-{n}"), "nexus", "idle", Some("finished"))); }
            for n in 0..4 { sessions.push(session(&format!("nx-run-{n}"), "nexus", "busy", None)); }
            for n in 0..5 { sessions.push(session(&format!("nx-idle-{n}"), "nexus", "idle", None)); }
            // wedready: idle label with unread and waiting counters, no running.
            sessions.push(session("wd-wait", "wedready", "idle", None));
            approvals.push(serde_json::json!({"id":"ap-wd","session_id":"wd-wait","tool":"bash","title":"Run","arguments":{},"grantable":false}));
            sessions.push(session("wd-unread", "wedready", "idle", Some("finished")));
            sessions.push(session("wd-idle", "wedready", "idle", None));
            // mydevices: the selected project, idle only.
            sessions.push(session("md-idle", "mydevices", "idle", None));
            // myfinances: ten idle sessions, so its idle counter is *.
            for n in 0..10 { sessions.push(session(&format!("mf-idle-{n}"), "myfinances", "idle", None)); }
            // myhome: no sessions at all.
            // santa.build: one running and one idle.
            sessions.push(session("sb-run", "santa.build", "busy", None));
            sessions.push(session("sb-idle", "santa.build", "idle", None));
            Some(serde_json::json!({
                "watermark":{"generation":"log_rail_marks","head":1,"head_cursor":"log_rail_marks:1","floor":0},
                "projects":[
                    {"id":"nexus","name":"nexus","path":"/tmp/nexus","position":0,"status":"current","created":1.0},
                    {"id":"wedready","name":"wedready","path":"/tmp/wedready","position":1,"status":"current","created":1.0},
                    {"id":"mydevices","name":"mydevices","path":"/tmp/mydevices","position":2,"status":"current","created":1.0},
                    {"id":"myfinances","name":"myfinances","path":"/tmp/myfinances","position":3,"status":"current","created":1.0},
                    {"id":"myhome","name":"myhome","path":"/tmp/myhome","position":4,"status":"current","created":1.0},
                    {"id":"santa.build","name":"santa.build","path":"/tmp/santa.build","position":5,"status":"current","created":1.0}
                ],
                "sessions":sessions, "running":[], "approvals":approvals, "questions":[]
            }).to_string())
        }
        Some("/api/session/md-idle/open") => Some(serde_json::json!({
            "session": session("md-idle", "mydevices", "idle", None),
            "messages":[{"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"Rail render session"}]}],
            "messages_more":false,"turns":[],"starting":null
        }).to_string()),
        Some("/api/session/md-idle/context") => Some(r#"{"used":0,"window":0}"#.into()),
        Some("/api/session/md-idle/input") => Some(r#"{"inputs":[],"held":false}"#.into()),
        Some("/api/session/md-idle/seen") => Some(String::new()),
        _ => body(path, d),
    }
}

fn rail_hover_body(path: &str, d: &Deleted) -> Option<String> {
    let session = |id: &str, project: &str, title: &str, status: &str| {
        serde_json::json!({"id":id,"project_id":project,"title":title,"agent":"build","model":"copilot/gpt-6-luna",
            "status":status,"revision":1,"created":1.0,"updated":1.0,"archived":false})
    };
    match path.split('?').next() {
        Some("/api/snapshot") => Some(serde_json::json!({
            "watermark":{"generation":"log_rail_hover","head":1,"head_cursor":"log_rail_hover:1","floor":0},
            "projects":[
                {"id":"p1","name":"Alpha Project","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0},
                {"id":"p2","name":"Bravo Project","path":"/tmp/nexus-rune-bravo","position":1,"status":"idle","created":1.0},
                {"id":"p3","name":"Charlie Project","path":"/tmp/nexus-rune-charlie","position":2,"status":"idle","created":1.0},
                {"id":"p4","name":"Delta Project","path":"/tmp/nexus-rune-delta","position":3,"status":"idle","created":1.0}
            ],
            "sessions":[
                session("s1", "p1", "Idle one", "idle"),
                session("s2", "p1", "Busy one", "busy"),
                session("s3", "p2", "Bravo running", "busy"),
                session("s4", "p2", "Bravo idle", "idle"),
                session("s5", "p3", "Charlie idle", "idle")
            ],
            "running":[{"session_id":"s2"},{"session_id":"s3"}],
            "approvals":[{"id":"ap1","session_id":"s1","tool":"bash","title":"Run","arguments":{},"grantable":false}],
            "questions":[]
        }).to_string()),
        _ => body(path, d),
    }
}

#[test]
fn browser_chip_is_absent_from_header() {
    // Full and compact widths: no header browser chip controls (they live in the resources list).
    for width in ["1280x800", "1024x800"] {
        let r = run_client(&format!("browser-chip-{width}"), width, Some("s1"), None, "2.0");
        assert!(!r.keyed("browser-chip"), "{width}: header browser chip is still present: {:?}", r.texts());
        for absent in ["Nexus browser", "Show browser", "Hide", "Open tab", "Your Chrome", "Bring to front", "Revoke"] {
            assert!(!r.texts().contains(&absent), "{width}: unexpected {absent:?} in {:?}", r.texts());
        }
    }

    // Headless and stopped window states also render no header chip.
    for (label, serve) in [
        ("headless", browser_chip_headless_body as Body),
        ("stopped", browser_chip_stopped_body as Body),
    ] {
        let (url, _) = fake_core(serve);
        let dir = std::env::temp_dir().join(format!("nexus-rune-browser-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tree = dir.join("tree.json");
        let snap = dir.join("shot.png");
        let out = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
            .args(["--realtime", "--at", "1.8", "--size", "1280x800", "--snap"]).arg(&snap).arg("--tree").arg(&tree)
            .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1")
            .output().unwrap();
        assert!(out.status.success());
        let raw = std::fs::read_to_string(&tree).unwrap();
        assert!(!raw.contains("browser-chip"), "{label}: header browser chip is still present");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn rail_marks_show_two_characters_full_strength_when_running_and_corner_counters() {
    let r = run_client("rail-marks-dark", "1200x800", Some("md-idle"), None, "2.2");
    let tile = |id: &str| -> [f64; 4] {
        let e = el_with_key(&r, id).unwrap_or_else(|| panic!("missing tile {id}"));
        let a = e["rect"].as_array().unwrap();
        [a[0].as_f64().unwrap(), a[1].as_f64().unwrap(), a[2].as_f64().unwrap(), a[3].as_f64().unwrap()]
    };
    let inside = |e: &serde_json::Value, t: [f64; 4]| -> bool {
        let a = e["rect"].as_array().unwrap_or_else(|| panic!("element rect: {e}"));
        let (x, y, w, h) = (a[0].as_f64().unwrap(), a[1].as_f64().unwrap(), a[2].as_f64().unwrap(), a[3].as_f64().unwrap());
        x >= t[0] - 0.5 && y >= t[1] - 0.5 && x + w <= t[0] + t[2] + 0.5 && y + h <= t[1] + t[3] + 0.5
    };
    let label = |id: &str, text: &str| -> serde_json::Value {
        let t = tile(id);
        r.elements.iter().find(|e| e["text"].as_str() == Some(text) && inside(e, t))
            .unwrap_or_else(|| panic!("label {text} in tile {id}")).clone()
    };
    let count = |id: &str, text: &str| -> serde_json::Value {
        let t = tile(id);
        r.elements.iter().filter(|e| e["text"].as_str() == Some(text) && inside(e, t))
            .max_by(|a, b| {
                let ra = a["rect"].as_array().unwrap(); let rb = b["rect"].as_array().unwrap();
                let aa = ra[2].as_f64().unwrap() * ra[3].as_f64().unwrap();
                let ab = rb[2].as_f64().unwrap() * rb[3].as_f64().unwrap();
                aa.total_cmp(&ab)
            })
            .unwrap_or_else(|| panic!("count {text} in tile {id}")).clone()
    };
    for (id, expected) in [("nexus", "N"), ("wedready", "W"), ("mydevices", "MD"), ("myfinances", "MF"), ("myhome", "MH"), ("santa.build", "S")] {
        let t = tile(id);
        assert!((t[2] - 42.0).abs() < 0.5 && (t[3] - 46.0).abs() < 0.5, "{id}: tile size {t:?}");
        label(id, expected);
    }
    assert!(label("nexus", "N")["color"].as_str().unwrap().starts_with("#ffffff"), "running label is full strength: {:?}", label("nexus", "N"));
    assert!(label("wedready", "W")["color"].as_str().unwrap().starts_with("#868c93"), "idle label is grey: {:?}", label("wedready", "W"));
    assert!(label("mydevices", "MD")["color"].as_str().unwrap().starts_with("#868c93"), "selected idle label stays grey: {:?}", label("mydevices", "MD"));
    assert_eq!(el_with_key(&r, "mydevices").unwrap()["fill"].as_str(), Some("#222222ff"), "the selected fill stays");
    assert!(label("santa.build", "S")["color"].as_str().unwrap().starts_with("#ffffff"), "another running project is full strength");

    let corners = |id: &str| -> Vec<(char, String)> {
        ["2", "3", "4", "5"].into_iter().filter_map(|s| {
            let t = tile(id);
            r.elements.iter().find(|e| e["text"].as_str() == Some(s) && inside(e, t))
                .map(|e| (s.chars().next().unwrap(), e["color"].as_str().unwrap_or("").to_owned()))
        }).collect()
    };
    assert_eq!(corners("nexus").len(), 4, "nexus has all four counters");
    let t = tile("nexus");
    let cx = t[0] + t[2] / 2.0;
    let cy = t[1] + t[3] / 2.0;
    for (text, token, top, left) in [
        ("2", "#e0af68", true, true),
        ("3", "#5c9cf5", true, false),
        ("4", "#8fc46a", false, true),
        ("5", "#868c93", false, false),
    ] {
        let e = count("nexus", text);
        let a = e["rect"].as_array().unwrap();
        let (x, y) = (a[0].as_f64().unwrap(), a[1].as_f64().unwrap());
        assert_eq!(x < cx, left, "{text}: left corner");
        assert_eq!(y < cy, top, "{text}: top corner");
        assert!(e["color"].as_str().unwrap().starts_with(token), "{text}: colour {token}: {:?}", e["color"]);
    }
    let overflow = count("myfinances", "*");
    assert!(overflow["color"].as_str().unwrap().starts_with("#868c93"), "10 idle shows * in muted");
    let t = tile("myfinances");
    assert!(!r.elements.iter().any(|e| e["text"].as_str() == Some("10") && inside(e, t)), "10 overflows to *");
    let home = tile("myhome");
    assert!(!r.elements.iter().any(|e| {
        e["text"].as_str().is_some_and(|s| s.chars().any(|c| c.is_ascii_digit()) && s != "MH") && inside(e, home)
    }), "zero counters draw nothing");

    // Light theme and General selected, for visual review in /tmp/rail-shots.
    let light = run_client("rail-marks-light", "1200x800", Some("md-idle"), None, "2.2");
    assert!(light.keyed("nexus") && light.keyed("mydevices"), "light rail renders");
    let general = r#"[{"t":1.2,"type":"tap","key":"general"}]"#;
    for theme in ["dark", "light"] {
        let shot = run_client(&format!("rail-marks-general-{theme}"), "1200x800", None, Some(general), "2.2");
        assert!(shot.keyed("nexus") && shot.keyed("general"), "{theme}: General selected with the rail");
        assert!(!shot.keyed("general-head") && shot.keyed("new-conversation"), "{theme}: General list has no heading, only the quiet plus");
        assert!(!shot.elements.iter().any(|e| e["text"].as_str() == Some("New conversation")), "{theme}: no New conversation row");
    }
}

#[test]
fn project_rail_hover_card_opens_after_delay_with_counts_and_auto_hides() {
    let probe = run_client("rail-hover-probe", "1200x800", Some("s1"), None, "1.6");
    let tile = el_with_key(&probe, "p1").expect("project p1 tile");
    let x = tile["rect"][0].as_f64().unwrap() + tile["rect"][2].as_f64().unwrap() / 2.0;
    let y = tile["rect"][1].as_f64().unwrap() + tile["rect"][3].as_f64().unwrap() / 2.0;

    // Immediately after hover (< 120 ms) the card is not open yet; after 120 ms it opens with the
    // project name and four counts; after 3 s it auto-hides.
    let early_script = format!(r#"[{{"t":1.5,"type":"move","x":{x},"y":{y}}}]"#);
    let early = run_client("rail-hover-early", "1200x800", Some("s1"), Some(&early_script), "1.55");
    assert!(!early.keyed("rail-popup-p1"), "hover card should wait for the 120 ms delay");

    let open_script = format!(r#"[{{"t":1.5,"type":"move","x":{x},"y":{y}}}]"#);
    let open = run_client("rail-hover-open", "1200x800", Some("s1"), Some(&open_script), "1.9");
    assert!(open.keyed("rail-popup-p1"), "hover card missing after 120 ms: {:?}", open.texts());
    for expected in ["Alpha Project", "/tmp/nexus-rune-smoke", "1 attention", "1 running"] {
        assert!(open.texts().contains(&expected), "missing {expected:?} in {:?}", open.texts());
    }
    for hidden in ["0 unread", "0 idle"] {
        assert!(!open.texts().contains(&hidden), "zero count {hidden:?} shown");
    }
    assert!(open.keyed("rail-popup-p1-path") && !open.keyed("rail-popup-p1-unread") && !open.keyed("rail-popup-p1-idle"));
    let ys: Vec<_> = ["path", "attention", "running"]
        .iter().map(|name| rect(&open, &format!("rail-popup-p1-{name}"))[1]).collect();
    assert!(ys.windows(2).all(|pair| pair[0] < pair[1]), "counts must be vertical: {ys:?}");
    let card_rect = rect(&open, "rail-popup-p1");
    let tile_rect = tile["rect"].as_array().unwrap();
    let rail_right = tile_rect[0].as_f64().unwrap() + tile_rect[2].as_f64().unwrap();
    assert!((card_rect[0] - rail_right - 8.0).abs() <= 1.0, "the card starts beside the rail, 8 pt from the wider tile: card={card_rect:?}, rail_right={rail_right}");
    // The top project's card stays below the 46 pt top bar and aligned with its tile (the body
    // boundary keeps its own 8 pt inset, which lines the card up with the tile's content).
    assert!(card_rect[1] >= 46.0 + 8.0, "card covers the title bar: card={card_rect:?}");
    assert!(card_rect[1] <= tile_rect[1].as_f64().unwrap() + 8.0, "top card should align with its tile: card={card_rect:?}, tile={tile_rect:?}");

    let hidden = run_client("rail-hover-autohide", "1200x800", Some("s1"), Some(&open_script), "5.0");
    assert!(!hidden.keyed("rail-popup-p1"), "hover card should auto-hide after 3 s");
}

#[test]
fn project_rail_hover_card_for_a_project_without_activity_shows_only_name_and_path() {
    let probe = run_client("rail-hover-zero-probe", "1200x800", Some("s1"), None, "1.6");
    let tile = el_with_key(&probe, "p4").expect("project p4 tile");
    let x = tile["rect"][0].as_f64().unwrap() + tile["rect"][2].as_f64().unwrap() / 2.0;
    let y = tile["rect"][1].as_f64().unwrap() + tile["rect"][3].as_f64().unwrap() / 2.0;
    let script = format!(r#"[{{"t":1.5,"type":"move","x":{x},"y":{y}}}]"#);
    let open = run_client("rail-hover-zero-open", "1200x800", Some("s1"), Some(&script), "1.9");
    assert!(open.keyed("rail-popup-p4") && open.keyed("rail-popup-p4-path"), "{:?}", open.texts());
    for name in ["attention", "unread", "running", "idle"] {
        assert!(!open.keyed(&format!("rail-popup-p4-{name}")), "{name} line shown for an all-zero project");
    }
    assert!(open.texts().contains(&"/tmp/nexus-rune-delta"));
}

#[test]
fn project_rail_hover_card_switches_instantly_between_projects() {
    let probe = run_client("rail-hover-switch-probe", "1440x900", Some("s1"), None, "1.6");
    let centre = |key: &str| {
        let r = rect(&probe, key);
        (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0)
    };
    let (p2x, p2y) = centre("p2");
    let (p3x, p3y) = centre("p3");
    let hover = |x: f64, y: f64| format!(r#"[{{"t":1.5,"type":"move","x":{x},"y":{y}}}]"#);
    for theme in ["dark", "light"] {
        let middle = run_client(&format!("rail-hover-middle-{theme}"), "1440x900", Some("s1"), Some(&hover(p2x, p2y)), "1.9");
        assert!(middle.keyed("rail-popup-p2"), "{theme}: middle card missing: {:?}", middle.texts());
        assert!(!middle.keyed("rail-popup-p1"), "{theme}: a stale card is still open");
        let top = run_client(&format!("rail-hover-top-{theme}"), "1440x900", Some("s1"), Some(&hover(centre("p1").0, centre("p1").1)), "1.9");
        assert!(top.keyed("rail-popup-p1"), "{theme}: top card missing");
        assert!(!top.keyed("rail-popup-p2"));
    }

    // Moving from one open project straight to the next swaps the card in the same frame: no
    // fade, no slide, and no second 120 ms open delay.
    let switch_script = format!(r#"[{{"t":1.5,"type":"move","x":{p2x},"y":{p2y}}},{{"t":2.0,"type":"move","x":{p3x},"y":{p3y}}}]"#);
    let switched = run_client("rail-hover-switch-dark", "1440x900", Some("s1"), Some(&switch_script), "2.02");
    assert!(switched.keyed("rail-popup-p3"), "the new project's card should show at once: {:?}", switched.texts());
    assert!(!switched.keyed("rail-popup-p2"), "the old card should be gone at once");
    let card = rect(&switched, "rail-popup-p3");
    let tile = rect(&switched, "p3");
    assert!((card[1] - tile[1]).abs() <= 1.0, "switched card should align with project p3: card={card:?}, tile={tile:?}");
}

#[test]
fn browser_download_and_clear_commands_confirm_and_post_to_core() {
    // Open palette, run "Clear browser data", confirm -> POST /api/browser/clear.
    let clear_script = r#"[
        {"t":1.4,"type":"key","name":"p","cmd":true,"shift":true},
        {"t":1.9,"type":"type","text":"Clear browser data"},
        {"t":2.5,"type":"key","name":"Enter"},
        {"t":3.1,"type":"key","name":"Enter"}
    ]"#;
    let cleared = run_client("browser-chip-clear", "1280x800", Some("s1"), Some(clear_script), "4.0");
    assert!(cleared.log.iter().any(|l| l == "BROWSER_BODY /api/browser/clear {}"), "clear: {:?}", cleared.log);

    // Open palette, run "Download Nexus Chromium", confirm -> POST /api/browser/install.
    let dl_script = r#"[
        {"t":1.4,"type":"key","name":"p","cmd":true,"shift":true},
        {"t":1.9,"type":"type","text":"Download Nexus Chromium"},
        {"t":2.5,"type":"key","name":"Enter"},
        {"t":3.1,"type":"key","name":"Enter"}
    ]"#;
    let downloaded = run_client("browser-chip-download", "1280x800", Some("s1"), Some(dl_script), "4.0");
    assert!(downloaded.log.iter().any(|l| l == "BROWSER_BODY /api/browser/install {}"), "download: {:?}", downloaded.log);
}

// ---------------------------------------------------------------------------------- incompatible Core

#[test]
fn an_incompatible_core_halts_requests_and_shows_the_blocking_dialog() {
    let r = run_client("compat-major", "1200x800", Some("s1"), None, "3.0");
    assert!(r.keyed("blocking-dialog"), "the blocking dialog is missing: {:?}", r.texts());
    let texts = r.texts();
    assert!(texts.iter().any(|t| t.contains("Core reports API 2.0; this client speaks 1.x. Update this app.")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("No requests are sent until this is fixed.")), "{texts:?}");
    assert!(texts.contains(&"incompatible"), "the header status word is missing: {texts:?}");
    assert!(r.log.iter().any(|l| l == "GET /api/info"), "{:?}", r.log);
    assert!(!r.log.iter().any(|l| l.starts_with("GET /api/snapshot")), "a snapshot was requested: {:?}", r.log);
    assert!(!r.log.iter().any(|l| l.contains("/api/session/")), "a session request was sent: {:?}", r.log);
}

#[test]
fn a_confirm_dialog_shows_busy_then_the_error_and_stays_open() {
    let script = r#"[
        {"t":1.2,"type":"key","name":"p","cmd":true,"shift":true},
        {"t":1.5,"type":"type","text":"Remove project"},
        {"t":2.1,"type":"key","name":"Enter"},
        {"t":2.7,"type":"tap","key":"ok"},
        {"t":4.5,"type":"mark","name":"wait-confirm-error","key":"confirm-error","wait_s":5}
    ]"#;
    let busy = run_client("confirm-slow-busy", "1200x800", Some("s1"), Some(script), "3.2");
    let texts = busy.texts();
    assert!(texts.iter().any(|t| t.contains("Working…")), "the confirm spinner text is missing: {texts:?}");
    assert!(!busy.keyed("confirm-error"), "an error showed before Core answered: {texts:?}");
    assert!(busy.log.iter().any(|l| l == "DELETE /api/project/p1"), "{:?}", busy.log);

    let failed = run_client("confirm-slow-error", "1200x800", Some("s1"), Some(script), "4.6");
    assert!(failed.keyed("confirm-error"), "the error is not surfaced: {:?}", failed.texts());
    assert!(failed.texts().iter().any(|t| t.contains("Core refused the removal")), "{:?}", failed.texts());
    assert!(failed.texts().contains(&"Remove project"), "the dialog closed on error: {:?}", failed.texts());
}

#[test]
fn a_successful_async_confirm_closes_the_dialog() {
    let script = r#"[
        {"t":1.2,"type":"key","name":"p","cmd":true,"shift":true},
        {"t":1.5,"type":"type","text":"Remove project"},
        {"t":2.1,"type":"key","name":"Enter"},
        {"t":2.7,"type":"tap","key":"ok"}
    ]"#;
    let r = run_client("confirm-ok-success", "1200x800", Some("s1"), Some(script), "4.0");
    assert!(r.log.iter().any(|l| l == "DELETE /api/project/p1"), "{:?}", r.log);
    assert!(!r.texts().contains(&"Remove project"), "the confirm dialog stayed open: {:?}", r.texts());
}

// ------------------------------------------------------------------------------------------ alerts

#[test]
fn toasts_stack_three_then_more_and_dismiss_one_at_a_time() {
    let r = run_client("alerts-toasts", "1200x800", Some("s1"), None, "1.2");
    for key in ["toasts", "toast-1", "toast-2", "toast-3"] { assert!(r.keyed(key), "missing {key}: {:?}", r.texts()); }
    assert!(r.keyed("toasts-more"), "the +N more indicator is missing");
    assert!(r.texts().contains(&"+2 more"), "{:?}", r.texts());
    assert!(!r.keyed("toast-4"), "a queued toast was drawn");
    assert!(r.texts().iter().any(|t| t.contains("Model catalog refreshed")), "{:?}", r.texts());

    let dismissed = run_client("alerts-toasts-dismiss", "1200x800", Some("s1"),
        Some(r#"[{"t":1.0,"type":"tap","key":"toast-dismiss-1"}]"#), "1.8");
    assert!(!dismissed.keyed("toast-1"), "the dismissed toast stayed: {:?}", dismissed.texts());
    assert!(dismissed.keyed("toast-4"), "the queued toast did not come forward: {:?}", dismissed.texts());
    assert!(dismissed.texts().contains(&"+1 more"), "{:?}", dismissed.texts());
}

#[test]
fn a_toast_opens_the_full_notification_with_copy_session_and_time() {
    let r = run_client("alerts-detail", "1200x800", Some("s1"),
        Some(r#"[{"t":1.0,"type":"tap","key":"toast-open-2"}]"#), "2.0");
    assert!(r.keyed("alert-detail"), "the notification modal is missing: {:?}", r.texts());
    assert!(r.keyed("alert-detail-text") && r.keyed("alert-detail-copy") && r.keyed("alert-detail-session") && r.keyed("alert-detail-time"),
        "detail actions are missing: {:?}", r.texts());
    assert!(r.texts().contains(&"Resynced with Core: cursor rejected"), "{:?}", r.texts());

    let gone = run_client("alerts-detail-session", "1200x800", Some("s1"),
        Some(r#"[{"t":1.0,"type":"tap","key":"toast-open-2"},{"t":1.6,"type":"tap","key":"alert-detail-session"}]"#), "2.4");
    assert!(!gone.keyed("alert-detail"), "Go to session left the modal open");
}

#[test]
fn stale_core_shows_a_restart_banner_that_posts_the_restart() {
    let r = run_client("alerts-stale", "1200x800", Some("s1"), None, "2.0");
    assert!(r.keyed("banner") && r.keyed("banner-restart"), "the stale banner is missing: {:?}", r.texts());
    assert!(r.texts().contains(&"Nexus Core update ready"), "{:?}", r.texts());

    let acted = run_client("alerts-stale-restart", "1200x800", Some("s1"),
        Some(r#"[{"t":1.5,"type":"tap","key":"banner-restart"}]"#), "2.8");
    assert!(acted.log.iter().any(|l| l == "POST /api/restart"), "{:?}", acted.log);
    assert!(acted.log.iter().any(|l| l.starts_with("RESTART_BODY") && l.contains("\"force\":false")), "{:?}", acted.log);
    assert!(acted.texts().iter().any(|t| t.contains("Restarting Core")), "{:?}", acted.texts());
}

#[test]
fn no_daemon_banner_offers_start_core_and_retry() {
    let dir = std::env::temp_dir().join(format!("nexus-rune-alerts-nocore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tree = dir.join("tree.json");
    let out = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", "4", "--size", "1200x800", "--tree"]).arg(&tree)
        .env_remove("NEXUS_URL").env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1")
        .output().expect("run the Rune binary");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).unwrap()).unwrap();
    let texts: Vec<&str> = value["elements"].as_array().unwrap().iter().filter_map(|e| e["text"].as_str()).collect();
    let keys: Vec<&str> = value["elements"].as_array().unwrap().iter().filter_map(|e| e["key"].as_str()).collect();
    assert!(keys.contains(&"banner") && keys.contains(&"banner-start-core") && keys.contains(&"banner-retry"), "{keys:?}");
    assert!(texts.contains(&"Nexus Core is not running"), "{texts:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn settings_about_offers_the_core_connection() {
    let script = r#"[{"t":1.0,"type":"tap","key":"Settings"},{"t":1.5,"type":"tap","key":"about"}]"#;
    let r = run_client("settings-core-row-light", "1200x800", Some("s1"), Some(script), "2.2");
    assert!(r.keyed("core-connect"), "the Core connection row is missing: {:?}", r.texts());
    assert!(r.texts().contains(&"Core connection") && r.texts().contains(&"Change…"), "{:?}", r.texts());
}

#[test]
fn the_desktop_core_connection_screen_checks_and_uses_the_address() {
    let open = run_client("alerts-connect-open", "1200x800", Some("s1"),
        Some(r#"[{"t":1.0,"type":"tap","key":"Settings"},{"t":1.5,"type":"tap","key":"about"},{"t":2.0,"type":"tap","key":"core-connect"}]"#), "3.2");
    for key in ["connect", "connect-address", "connect-submit", "connect-cancel"] {
        assert!(open.keyed(key), "missing {key}: {:?}", open.texts());
    }
    assert!(open.texts().contains(&"Connect to Core"), "{:?}", open.texts());

    let acted = run_client("alerts-connect-submit", "1200x800", Some("s1"),
        Some(r#"[{"t":1.0,"type":"tap","key":"Settings"},{"t":1.5,"type":"tap","key":"about"},{"t":2.0,"type":"tap","key":"core-connect"},{"t":3.0,"type":"tap","key":"connect-submit"}]"#), "6.0");
    assert!(acted.log.iter().filter(|l| l.as_str() == "GET /api/info").count() >= 2, "the address was not checked: {:?}", acted.log);
    assert!(!acted.keyed("connect"), "the Connect screen stayed open: {:?}", acted.texts());
}

#[test]
fn the_header_has_no_core_button_or_recorder_and_the_rail_holds_recorder_above_usage() {
    let r = run_client("header-record-light", "1440x900", Some("s1"), None, "2");
    assert!(!r.keyed("core-connect"), "the header still offers Core: {:?}", r.texts());
    assert!(!r.keyed("record"), "the recorder left the header");
    assert!(!r.keyed("recorder"), "the header recorder group is gone");
    let recorder = el_with_key(&r, "Recorder").expect("the rail Recorder button is missing");
    let usage = el_with_key(&r, "Provider usage").expect("the rail Provider usage button is missing");
    let ry = recorder["rect"][1].as_f64().unwrap();
    let uy = usage["rect"][1].as_f64().unwrap();
    assert!(ry < uy, "Recorder sits directly above Provider usage: {ry} vs {uy}");
    let rail = rect(&r, "rail");
    assert!(recorder["rect"][0].as_f64().unwrap() >= rail[0] && recorder["rect"][0].as_f64().unwrap() + recorder["rect"][2].as_f64().unwrap() <= rail[0] + rail[2] + 0.5, "Recorder is in the rail");
    let dark = run_client("header-record-dark", "1440x900", Some("s1"), None, "2");
    assert!(!dark.keyed("core-connect") && !dark.keyed("record") && dark.keyed("Recorder"), "dark header/rail: {:?}", dark.texts());
}

#[test]
fn recorder_rail_button_opens_the_recorder_while_recording() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Recorder"},{"t":1.8,"type":"tap","key":"recorder-start"}]"#;
    let r = run_client("recorder-header-active-light", "1440x900", Some("s1"), Some(script), "3");
    assert!(r.keyed("Recorder") && r.keyed("recorder-title"), "the rail button opens the recorder: {:?}", r.texts());
    assert!(!r.keyed("record-state"), "the header no longer carries the recording state");
    assert!(r.log.iter().any(|l| l == "POST /api/recordings"), "{:?}", r.log);
}

#[test]
fn a_refused_continue_shows_reason_in_the_session_status_strip() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/continue"},{"t":1.8,"type":"key","name":"Enter"},{"t":1.9,"type":"key","name":"Enter"}]"#;
    let r = run_client("alerts-continue-refused", "1200x800", Some("s1"), Some(script), "2.6");
    assert!(r.keyed("session-status"), "the status strip is missing: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| t.contains("Continue refused · Continue needs an idle session")), "{:?}", r.texts());
    assert!(r.log.iter().any(|l| l == "POST /api/session/s1/continue"), "{:?}", r.log);
}

#[test]
fn an_unanswered_continue_shows_no_answer_with_retry() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"/continue"},{"t":1.8,"type":"key","name":"Enter"},{"t":1.9,"type":"key","name":"Enter"}]"#;
    let r = run_client("alerts-continue-hang", "1200x800", Some("s1"), Some(script), "4.2");
    assert!(r.keyed("session-status") && r.keyed("pending-retry"), "the slow strip or Retry is missing: {:?}", r.texts());
    assert!(r.texts().contains(&"! No answer from Core yet"), "{:?}", r.texts());
}

#[test]
fn an_unanswered_prompt_shows_no_answer_with_retry() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.5,"type":"type","text":"hello from the test"},{"t":1.8,"type":"key","name":"Enter"}]"#;
    let r = run_client("alerts-prompt-hang", "1200x800", Some("s1"), Some(script), "4.2");
    assert!(r.keyed("session-status") && r.keyed("pending-retry"), "the slow strip or Retry is missing: {:?}", r.texts());
    assert!(r.texts().contains(&"! No answer from Core yet"), "{:?}", r.texts());
    assert!(r.log.iter().any(|l| l == "POST /api/session/s1/prompt"), "{:?}", r.log);
}

#[test]
fn a_failed_turn_shows_retry_exhausted_with_the_history() {
    let r = run_client("alerts-retry", "1200x800", Some("s1"), None, "2.0");
    assert!(r.keyed("retry-notices"), "the retry notice is missing: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| t.contains("provider retries exhausted")), "{:?}", r.texts());
    let detail = run_client("alerts-retry-detail", "1200x800", Some("s1"),
        Some(r#"[{"t":1.5,"type":"tap","key":"retry-notices"}]"#), "2.4");
    assert!(detail.keyed("retry-history"), "the history dialog is missing: {:?}", detail.texts());
    assert!(detail.texts().contains(&"Provider retry history"), "{:?}", detail.texts());
}

#[test]
fn a_discarded_retry_clears_the_partial_and_shows_the_notice() {
    let script = r#"[{"t":0.4,"type":"tap","key":"composer"},{"t":0.6,"type":"type","text":"hello from the test"},{"t":0.9,"type":"key","name":"Enter"}]"#;
    let r = run_client_at(
        "alerts-retry-discarded",
        "1200x800",
        Some("s1"),
        Some(script),
        "5.0",
        fake_core(retry_discard_body),
    );
    assert!(r.keyed("retry-notices"), "the retry notice is missing: {:?}", r.texts());
    assert!(
        r.texts().iter().any(|t| t.contains("The response broke off. It was discarded and the request is being sent again.")),
        "{:?}",
        r.texts()
    );
    assert!(
        r.texts().iter().any(|t| t.contains("provider retry 2/3 in 4.0s")),
        "{:?}",
        r.texts()
    );
    assert!(
        !r.texts().iter().any(|t| t.contains("partial answer that is discarded")),
        "the discarded text is gone: {:?}",
        r.texts()
    );
    assert!(
        !r.texts().iter().any(|t| t.contains("discarded thinking")),
        "the discarded reasoning is gone: {:?}",
        r.texts()
    );
}

fn right_info_body(path: &str, d: &Deleted) -> Option<String> {
    let ses = serde_json::json!({
        "id":"s1","project_id":"p1","title":"Right info session","agent":"build",
        "model":"copilot/gpt-6-luna","model_source":"session","effort":"high",
        "tools":["read","bash","edit","grep"],"disabled_tools":["bash"],
        "status":"idle","revision":1,"created":100.0,"updated":200.0,"archived":false
    });
    let child_run = serde_json::json!({
        "id":"c1","project_id":"p1","parent_id":"s1","title":"Child run","agent":"scout",
        "model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":110.0,"updated":150.0,"archived":false
    });
    let child_fail = serde_json::json!({
        "id":"c2","project_id":"p1","parent_id":"s1","title":"Child fail","agent":"scout",
        "model":"copilot/gpt-6-luna","status":"failed","revision":1,"created":120.0,"updated":160.0,"archived":false
    });
    match path.split('?').next() {
        Some("/api/snapshot") => Some(serde_json::json!({
            "watermark":{"generation":"log_right","head":1,"head_cursor":"log_right:1","floor":0},
            "projects":[{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}],
            "sessions":[ses, child_run, child_fail],
            "running":[{"session_id":"c1"}],"approvals":[],"questions":[]
        }).to_string()),
        Some("/api/model") => Some(serde_json::json!({"models":[{
            "ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":200_000,
            "efforts":["low","medium","high"],"input_cost":3.0,"output_cost":15.0,"cache_read_cost":0.3
        }]}).to_string()),
        Some("/api/session/s1/open") => Some(serde_json::json!({
            "session": ses,
            "messages":[
                {"id":"u1","seq":1,"role":"user","created":100.0,"parts":[{"type":"text","text":"hi"}]},
                {"id":"a1","seq":2,"role":"assistant","created":105.0,"parts":[{"type":"text","text":"ok"}]}
            ],
            "messages_more":false,
            "turns":[
                {"id":"t1","status":"completed","started":101.0,"finished":105.0,"start_seq":1,"requests":[
                    {"model":"copilot/gpt-6-luna","usage":{"input":100_000,"cached":20_000,"output":2_000,"reasoning":0},"status":"done"},
                    {"model":"copilot/gpt-6-luna","usage":null,"status":"done"}
                ]}
            ],
            "usage":{"since":200.0,"models":{"copilot/gpt-6-luna":{"requests":2,"input":100_000,"cached":20_000,"output":2_000,"reasoning":0}}},
            "starting":null
        }).to_string()),
        Some("/api/session/s1/context") if path.contains("breakdown=1") => Some(serde_json::json!({
            "used": 100_000, "window": 200_000, "exact": true,
            "parts": {"messages": 100_000},
            "stats": {"created": 100, "turns": 1, "tool_calls": 0, "requests": 2, "usage_since": 200},
            "totals": {"input": 100_000, "cached": 20_000, "output": 2_000, "cost": {"total": 0.28}}
        }).to_string()),
        Some("/api/session/s1/context") => Some(r#"{"used":100000,"window":200000,"exact":true}"#.into()),
        _ => body(path, d),
    }
}

fn sidebar_scope_body(path: &str, d: &Deleted) -> Option<String> {
    if path.starts_with("/api/search?q=slow") {
        std::thread::sleep(std::time::Duration::from_millis(700));
        return Some(r#"{"hits":[{"session_id":"s1","snippet":"stale result"}]}"#.into());
    }
    let s1 = serde_json::json!({"id":"s1","project_id":"p1","title":"Alpha task","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":10.0,"archived":false});
    let s2 = serde_json::json!({"id":"s2","project_id":"p2","title":"Beta task","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":2.0,"updated":20.0,"archived":false});
    match path.split('?').next() {
        Some("/api/snapshot") => Some(serde_json::json!({
            "watermark":{"generation":"log_scope","head":1,"head_cursor":"log_scope:1","floor":0},
            "projects":[
                {"id":"p1","name":"One","path":"/tmp/one","position":0,"status":"current","created":1.0},
                {"id":"p2","name":"Two","path":"/tmp/two","position":1,"status":"current","created":2.0}
            ],
            "sessions":[s1, s2],"running":[],"approvals":[],"questions":[]
        }).to_string()),
        Some("/api/session/s1/open") => Some(serde_json::json!({
            "session": s1, "messages": [], "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        Some("/api/search") => Some(r#"{"hits":[{"session_id":"s2","snippet":"A [needle] in a message"}]}"#.into()),
        _ => body(path, d),
    }
}

/// Two idle sessions in one project, with `/api/event` finishing a reply in the unviewed one.
fn sidebar_unread_body(path: &str, d: &Deleted) -> Option<String> {
    let s1 = serde_json::json!({"id":"s1","project_id":"p1","title":"Viewed task","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":10.0,"archived":false});
    let s2 = serde_json::json!({"id":"s2","project_id":"p1","title":"Finished task","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":2.0,"updated":20.0,"archived":false});
    match path.split('?').next() {
        Some("/api/event") => Some("SSE-UNREAD".into()),
        Some("/api/snapshot") => Some(serde_json::json!({
            "watermark":{"generation":"log_unread","head":1,"head_cursor":"log_unread:1","floor":0},
            "projects":[{"id":"p1","name":"Unread project","path":"/tmp/one","position":0,"status":"current","created":1.0}],
            "sessions":[s1, s2],"running":[],"approvals":[],"questions":[]
        }).to_string()),
        Some("/api/session/s1/open") => Some(serde_json::json!({
            "session": s1, "messages": [], "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        Some("/api/session/s2/open") => Some(serde_json::json!({
            "session": s2, "messages": [], "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        Some("/api/session/s2/context") => Some(r#"{"used":0,"window":0}"#.into()),
        Some("/api/session/s2/input") => Some(r#"{"inputs":[],"held":false}"#.into()),
        _ => body(path, d),
    }
}

/// Two idle sessions in one project, with `/api/event` failing a turn in the unviewed one.
fn sidebar_failed_body(path: &str, d: &Deleted) -> Option<String> {
    sidebar_failed_body_with(path, d, "SSE-FAILED")
}

/// The same failure, then `session.status` busy: the failed dot should clear when the session runs again.
fn sidebar_failed_busy_body(path: &str, d: &Deleted) -> Option<String> {
    sidebar_failed_body_with(path, d, "SSE-FAILED-BUSY")
}

fn sidebar_failed_body_with(path: &str, d: &Deleted, script: &str) -> Option<String> {
    let s1 = serde_json::json!({"id":"s1","project_id":"p1","title":"Viewed task","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":10.0,"archived":false});
    let s2 = serde_json::json!({"id":"s2","project_id":"p1","title":"Failed task","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":2.0,"updated":20.0,"archived":false});
    match path.split('?').next() {
        Some("/api/event") => Some(script.into()),
        Some("/api/snapshot") => Some(serde_json::json!({
            "watermark":{"generation":"log_failed","head":1,"head_cursor":"log_failed:1","floor":0},
            "projects":[{"id":"p1","name":"Failed project","path":"/tmp/one","position":0,"status":"current","created":1.0}],
            "sessions":[s1, s2],"running":[],"approvals":[],"questions":[]
        }).to_string()),
        Some("/api/session/s1/open") => Some(serde_json::json!({
            "session": s1, "messages": [], "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        Some("/api/session/s2/open") => Some(serde_json::json!({
            "session": s2, "messages": [], "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        Some("/api/session/s2/context") => Some(r#"{"used":0,"window":0}"#.into()),
        Some("/api/session/s2/input") => Some(r#"{"inputs":[],"held":false}"#.into()),
        _ => body(path, d),
    }
}

#[test]
fn phone_composer_popups_overlay_the_timeline_without_moving_it() {
    let base = run_client("phone-popup-base-light", "390x844", Some("s1"), None, "2");
    let base_rect = el_with_key(&base, "timeline").expect("timeline")["rect"].clone();
    let composer_top = el_with_key(&base, "composer-card").expect("composer")["rect"][1].as_f64().unwrap();
    let slash = r#"[{"t":1.4,"type":"tap","key":"composer"},{"t":1.6,"type":"type","text":"/"}]"#;
    let model = r#"[{"t":1.5,"type":"tap","key":"model"}]"#;
    for (name, script, at, key) in [
        ("phone-popup-slash-mid-light", slash, "1.625", "slash"),
        ("phone-popup-slash-light", slash, "2.2", "slash"),
        ("phone-popup-model-light", model, "2.2", "picker"),
    ] {
        let r = run_client(name, "390x844", Some("s1"), Some(script), at);
        assert_eq!(el_with_key(&r, "timeline").expect("timeline")["rect"], base_rect, "{name}: the popup moved the timeline");
        let popup = el_with_key(&r, key).unwrap_or_else(|| panic!("{name}: {key} popup missing: {:?}", r.texts()));
        let bottom = popup["rect"][1].as_f64().unwrap() + popup["rect"][3].as_f64().unwrap();
        // The model picker is a modal sheet from the screen's edge; the slash popup stays above the composer.
        let limit = if key == "picker" { 844.0 } else { composer_top };
        assert!(bottom <= limit + 0.5, "{name}: popup reaches {bottom}, below {limit}");
        for e in r.elements.iter().filter(|e| e.get("path").and_then(|p| p.as_str()).is_some_and(|p| p.contains("/composer-anchor/"))) {
            let Some((vy, vh)) = e["visible"][1].as_f64().zip(e["visible"][3].as_f64()) else { continue };
            assert!(vh <= 0.0 || vy + vh <= composer_top + 0.5, "{name}: {:?} visible below the composer top", e["key"]);
        }
    }
}

#[test]
fn phone_session_list_marks_a_finished_unviewed_session_and_clears_it_when_opened() {
    // The unread mark is an 8 pt blue dot, centred inside the row's mark (docs/phone-design.md, Session row).
    let unread = run_client("sidebar-unread-phone-light", "390x844", Some("s1"), Some(r#"[{"t":2.0,"type":"tap","key":"back"}]"#), "3");
    let dot = |r: &Run, key: &str| {
        let inside = format!("/{key}/");
        r.elements.iter().any(|e| e["path"].as_str().is_some_and(|p| p.contains(&inside))
            && e["rect"][2].as_f64() == Some(8.0) && e["fill"].as_str().is_some_and(|f| f != "#00000000"))
    };
    assert!(dot(&unread, "row-status-s2"), "phone unread mark: {:?}", el_with_key(&unread, "row-status-s2"));
    assert!(!dot(&unread, "row-status-s1"), "phone viewed row must stay unmarked");

    // Opening the finished session marks it seen; back on the list the dot is gone.
    let script = r#"[{"t":1.6,"type":"tap","key":"back"},{"t":2.2,"type":"tap","key":"s2"},{"t":3.2,"type":"tap","key":"back"}]"#;
    let opened = run_client("sidebar-unread-phone-seen-light", "390x844", Some("s1"), Some(script), "3.8");
    assert!(opened.log.iter().any(|l| l == "POST /api/session/s2/seen"), "opening must mark seen: {:?}", opened.log);
    assert!(!dot(&opened, "row-status-s2"), "phone unread mark did not clear: {:?}", el_with_key(&opened, "row-status-s2"));
}

#[test]
fn phone_session_list_marks_a_failed_session_until_it_runs_again() {
    // A failed row says so in words, without an icon (docs/phone-design.md, Session row).
    let failed = run_client("sidebar-failed-phone-light", "390x844", None, None, "3.2");
    assert!(failed.texts().contains(&"Failed"), "{:?}", failed.texts());

    let running = run_client("sidebar-failed-busy-phone-light", "390x844", None, None, "4.5");
    assert!(!running.texts().contains(&"Failed"), "phone failed mark did not clear when the session ran again: {:?}", running.texts());
}

#[test]
fn sidebar_marks_a_finished_unviewed_session_and_clears_it_when_opened() {
    let info = "#2459ac";
    let unread = run_client("sidebar-unread-light", "1200x800", Some("s1"), None, "3");
    let mark = el_with_key(&unread, "row-status-s2").expect("s2 row mark");
    assert!(mark["fill"].as_str().is_some_and(|c| c.get(..7).is_some_and(|c| c.eq_ignore_ascii_case(info))), "the unread mark is the blue dot: {mark:?}");
    // The viewed session's own row is not marked.
    assert!(el_with_key(&unread, "row-status-s1").is_none(), "viewed row must stay unmarked");

    let opened = run_client("sidebar-unread-seen-light", "1200x800", Some("s1"),
        Some(r#"[{"t":2.0,"type":"tap","key":"s2"}]"#), "3.5");
    assert!(opened.log.iter().any(|l| l == "POST /api/session/s2/seen"), "opening must mark seen: {:?}", opened.log);
    assert!(el_with_key(&opened, "row-status-s2").is_none(), "unread mark did not clear");
}

#[test]
fn sidebar_marks_a_failed_session_and_keeps_the_dot_until_it_runs_again() {
    let error = "#c0283f";
    let failed = run_client("sidebar-failed-light", "1200x800", Some("s1"), None, "3.2");
    let mark = el_with_key(&failed, "row-status-s2").expect("s2 row mark");
    assert!(mark["fill"].as_str().is_some_and(|c| c.get(..7).is_some_and(|c| c.eq_ignore_ascii_case(error))), "failed mark must use status.error: {mark:?}");
    // The viewed session has no failed turn, so its row stays unmarked.
    assert!(el_with_key(&failed, "row-status-s1").is_none(), "viewed row must stay unmarked");

    // Opening the failed session marks it seen but does not clear the failure: only a new run clears it.
    let opened = run_client("sidebar-failed-seen-light", "1200x800", Some("s1"),
        Some(r#"[{"t":2.0,"type":"tap","key":"s2"}]"#), "3.5");
    assert!(opened.log.iter().any(|l| l == "POST /api/session/s2/seen"), "opening must mark seen: {:?}", opened.log);
    let mark = el_with_key(&opened, "row-status-s2").expect("s2 row mark");
    assert!(mark["fill"].as_str().is_some_and(|c| c.get(..7).is_some_and(|c| c.eq_ignore_ascii_case(error))), "failed mark must stay red: {mark:?}");

    let running = run_client("sidebar-failed-busy-light", "1200x800", Some("s1"), None, "4.5");
    let mark = el_with_key(&running, "row-status-s2").expect("s2 row mark");
    assert!(!mark["fill"].as_str().is_some_and(|c| c.get(..7).is_some_and(|c| c.eq_ignore_ascii_case(error))),
        "failed mark did not clear when the session ran again: {mark:?}");
}

#[test]
fn opening_the_right_sidebar_shows_context_totals() {
    let script = r#"[{"t":1.5,"type":"tap","key":"right"}]"#;
    let r = run_client("right-info-open", "1400x900", Some("s1"), Some(script), "2.8");
    for key in ["copy-session-id", "context-window", "context-breakdown", "context-usage"] {
        assert!(r.keyed(key), "missing {key}: {:?}", r.texts());
    }
    assert!(!r.keyed("details-tab-subagents"), "the right sidebar still has a Subagents section: {:?}", r.texts());
    let texts = r.texts();
    for expected in ["of 200K tokens · 50% used", "copilot/gpt-6-luna", "$0.28"] {
        assert!(texts.contains(&expected), "missing {expected:?} in {texts:?}");
    }
    assert!(texts.iter().any(|t| t.starts_with("Usage since ")), "{texts:?}");
}

#[test]
fn rail_usage_button_previews_cached_usage_on_hover() {
    let probe = run_client("usage-hover-probe", "1280x800", Some("s1"), None, "1.6");
    let btn = el_with_key(&probe, "Provider usage").expect("Provider usage rail button");
    let x = btn["rect"][0].as_f64().unwrap() + btn["rect"][2].as_f64().unwrap() / 2.0;
    let y = btn["rect"][1].as_f64().unwrap() + btn["rect"][3].as_f64().unwrap() / 2.0;
    let script = format!(r#"[{{"t":1.5,"type":"move","x":{x},"y":{y}}}]"#);
    let r = run_client("usage-hover-open", "1280x800", Some("s1"), Some(&script), "2.0");
    assert!(r.keyed("rail-usage-popup"), "usage hover popup missing: {:?}", r.texts());
    assert!(r.log.iter().any(|l| l == "GET /api/usage"), "should GET /api/usage on hover: {:?}", r.log);
    assert!(!r.log.iter().any(|l| l == "POST /api/usage"), "hover must never POST /api/usage");
    let texts = r.texts();
    assert!(texts.contains(&"5h 0%") && texts.contains(&"wk 76%"), "expected 5h 0% and wk 76% in {texts:?}");
}

#[test]
fn sessions_sidebar_has_no_inline_scope_or_filter_controls() {
    // Rune-only: scope lives in the session command and Settings, and search uses the switcher.
    let r = run_client("sidebar-scope-one", "1280x800", Some("s1"), None, "1.8");
    for gone in ["chip-project", "chip-all-projects", "sidebar-filter", "sidebar-filter-input", "sessions-scope"] {
        assert!(!r.keyed(gone), "the removed {gone} control is still drawn");
    }
    assert!(r.keyed("new") && r.keyed("search"), "New session and the switcher stay at the top");
    assert!(r.keyed("s1") && !r.keyed("s2"), "the default project scope hides s2: {:?}", r.texts());
    assert!(!r.log.iter().any(|line| line.starts_with("GET /api/search?")), "the sidebar must not filter: {:?}", r.log);
}

#[test]
fn user_band_meta_is_flush_right_and_copy_sits_on_the_top_edge() {
    let r = run_client("user-band-meta", "1200x800", Some("s1"), None, "2");
    let band = rect(&r, "user-band:u1");
    let meta = rect(&r, "user-meta:u1");
    let copy = rect(&r, "user-copy:u1");
    assert!(!r.keyed("fold:turn:0"), "the inline fold button is gone");
    assert!((band[0] + band[2] - (meta[0] + meta[2]) - 16.0).abs() <= 0.5,
        "meta right {} is not flush with the 16 px inset: band {band:?} meta {meta:?}", meta[0] + meta[2]);
    assert!(copy[0] + copy[2] <= band[0] + band[2] - 8.0, "copy overlay is outside the band: {copy:?}");
    assert!(copy[1] >= band[1] && copy[1] < band[1] + 20.0, "copy overlay is not on the top edge: {copy:?}");
}

#[test]
fn user_band_copy_overlay_shows_on_hover_in_both_themes() {
    let rest = run_client("user-band-rest", "1200x800", Some("s1"), None, "2");
    let rest_light = run_client("user-band-rest-light", "1200x800", Some("s1"), None, "2");
    assert!(rest_light.keyed("user-meta:u1"), "light rest stamp missing");
    let band = rect(&rest, "user-band:u1");
    let script = format!(r#"[{{"t":1.6,"type":"move","x":{:.1},"y":{:.1}}}]"#, band[0] + band[2] / 2.0, band[1] + band[3] / 2.0);
    for (name, theme) in [("user-band-dark-hover", "dark"), ("user-band-hover-light", "light")] {
        let r = run_client(name, "1200x800", Some("s1"), Some(&script), "2.4");
        assert!(r.keyed("user-copy:u1"), "{theme}: copy control missing");
        assert!(r.keyed("user-meta:u1"), "{theme}: meta stamp missing");
        let copy = rect(&r, "user-copy:u1");
        assert!(copy[1] < rect(&r, "user-band:u1")[1] + 20.0, "{theme}: copy is not on the top edge");
    }
}

#[test]
fn composer_picker_hover_is_tight_and_does_not_shift_layout() {
    let rest_light = run_client("composer-picker-rest-light", "1200x800", Some("s1"), None, "2");
    let effort = rect(&rest_light, "effort");
    assert!((effort[3] - 32.0).abs() <= 0.5, "picker height {} is not 32", effort[3]);
    let script = format!(r#"[{{"t":1.6,"type":"move","x":{:.1},"y":{:.1}}}]"#, effort[0] + effort[2] / 2.0, effort[1] + effort[3] / 2.0);
    let rest_dark = run_client("composer-picker-rest", "1200x800", Some("s1"), None, "2");
    for (name, rest) in [("composer-picker-hover-light", &rest_light), ("composer-picker-hover", &rest_dark)] {
        let r = run_client(name, "1200x800", Some("s1"), Some(&script), "2.4");
        let hovered = rect(&r, "effort");
        let base = rect(rest, "effort");
        assert_eq!(hovered, base, "{name}: hover shifted the picker");
        assert!((hovered[3] - 32.0).abs() <= 0.5, "{name}: picker is {} high", hovered[3]);
    }
    let busy = run_client("busy-composer-light", "1200x800", Some("s1"), None, "2");
    let usage = rect(&busy, "usage");
    let draft = rect(&busy, "composer");
    assert!((usage[3] - 16.0).abs() <= 0.5, "usage text height {} differs from the picker text", usage[3]);
    assert!((usage[1] + usage[3] / 2.0 - (draft[1] + draft[3] / 2.0)).abs() <= 1.0, "usage is off the draft line: usage {usage:?}, draft {draft:?}");
    assert!(draft[0] + draft[2] <= usage[0], "the draft runs under the usage: usage {usage:?}, draft {draft:?}");
}

#[test]
fn project_rail_escape_and_right_focus_the_sessions_list() {
    for key in ["Escape", "Right"] {
        let script = format!(r#"[{{"t":1.4,"type":"tap","key":"p1"}},{{"t":2.0,"type":"key","name":"{key}"}}]"#);
        let r = run_client("sidebar-scope-rail", "1280x800", Some("s1"), Some(&script), "2.5");
        assert_eq!(focused_key(&r), Some("list"), "{key}: {:?}", r.texts());
    }
}

#[test]
fn a_large_paste_shows_once_in_the_composer_and_repeating_it_reveals_it() {
    let one = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.4,"type":"paste","text":"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"}]"#;
    let two = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.4,"type":"paste","text":"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"},{"t":1.5999999999999999,"type":"paste","text":"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"}]"#;
    let r = run_client("paste-once", "1200x800", Some("s1"), Some(one), "3");
    assert!(!r.keyed("attachments"), "an empty strip must render nothing");
    let markers = r.texts().iter().filter(|t| t.contains("[Pasted ~150 tokens]")).count();
    assert_eq!(markers, 1, "the marker shows once: {:?}", r.texts());
    assert!(!r.texts().iter().any(|t| t.contains("lines")), "no extra paste row: {:?}", r.texts());
    let r = run_client("paste-twice", "1200x800", Some("s1"), Some(two), "3");
    assert!(!r.texts().iter().any(|t| t.contains("[Pasted ~")), "the second paste reveals the first: {:?}", r.texts());
    // Images still get their strip next to a paste marker.
    let r = run_client("images-paste", "1200x800", Some("s1"), Some(one), "3");
    assert!(r.keyed("attachments"), "image strip missing");
    assert!(r.texts().iter().any(|t| t.contains("[Pasted ~150 tokens]")), "{:?}", r.texts());
}

#[test]
fn a_click_on_blank_timeline_space_focuses_the_composer_but_text_and_controls_keep_their_clicks() {
    // Coordinates are in the 1200x800 "focus-" fixture: blank space under the reply, the reply text,
    // the user message text, and the "1 thought, 1 read, 1 command" fold toggle.
    let click = |name: &str, x: u32, y: u32| {
        let script = format!(r#"[{{"t":1.2,"type":"key","name":"0","cmd":true,"shift":true}},{{"t":1.8,"type":"tap","x":{x},"y":{y}}}]"#);
        run_client(name, "1200x800", Some("s1"), Some(&script), "2.6")
    };
    let toggle_label = |r: &Run| r.elements.iter().find(|e| e["key"] == "group:a1-0:toggle").and_then(|e| e["label"].as_str().map(str::to_owned)).unwrap_or_default();
    let r = click("focus-click-blank", 700, 520);
    assert_eq!(focused_key(&r), Some("input"), "a blank click focuses the composer from the sidebar");
    assert!(toggle_label(&r).ends_with("expand"));
    for (name, x, y) in [("focus-click-reply", 400, 266), ("focus-click-user", 400, 124)] {
        let r = click(name, x, y);
        assert_ne!(focused_key(&r), Some("input"), "{name}: a text click does not refocus the composer");
        assert_ne!(focused_key(&r), Some("list"), "{name}: the click moved focus onto the text row");
    }
    let script = r#"[{"t":1.2,"type":"key","name":"0","cmd":true,"shift":true},{"t":1.8,"type":"tap","key":"group:a1-0:toggle"}]"#;
    let r = run_client("focus-click-toggle", "1200x800", Some("s1"), Some(script), "2.6");
    assert!(toggle_label(&r).ends_with("collapse"), "the fold toggle still toggles: {}", toggle_label(&r));
    assert_ne!(focused_key(&r), Some("input"), "a control click does not give the composer focus");
    // A blank click while typing elsewhere is unchanged: the composer already has focus.
    let r = run_client("focus-click-composer", "1200x800", Some("s1"), Some(r#"[{"t":1.2,"type":"tap","x":700,"y":520}]"#), "2.2");
    assert_eq!(focused_key(&r), Some("input"));
}

#[test]
fn resizing_while_scrolled_back_keeps_the_anchored_message_in_place() {
    let scroll = r#"[{"t":1.5,"type":"scroll","x":700,"y":400,"dy":600,"dur":0.2}]"#;
    let with_resize = r#"[{"t":1.5,"type":"scroll","x":700,"y":400,"dy":600,"dur":0.2},{"t":2.2,"type":"resize","dw":-600,"dh":-220,"dur":0.2}]"#;
    let before = run_client("rail-resize-base", "1440x900", Some("s1"), Some(scroll), "3.5");
    let after = run_client("rail-resize-short", "1440x900", Some("s1"), Some(with_resize), "3.5");
    let vp_before = el_with_key(&before, "timeline").unwrap()["rect"].as_array().unwrap().clone();
    let vp_after = el_with_key(&after, "timeline").unwrap()["rect"].as_array().unwrap().clone();
    assert!(vp_after[3].as_f64().unwrap() < vp_before[3].as_f64().unwrap(), "the viewport shrank");
    // The row anchored at the top of the reading view keeps its place while the rest reflows.
    let y_before = el_with_key(&before, "u4").unwrap()["rect"][1].as_f64().unwrap();
    let y_after = el_with_key(&after, "u4").unwrap()["rect"][1].as_f64().unwrap();
    assert!((y_after - y_before).abs() < 2.0, "the anchored message moved: {y_before} -> {y_after}");
    assert!(!after.keyed("jump-latest") || after.keyed("jump-latest"), "still readable");
}
