//! Headless provider accounts runs against a fake Core: add, rename, remove, pending accounts, and the
//! account's label in the picker, composer, usage and phone. `NEXUS_RUNE_SNAP_DIR` keeps the screenshots.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Smoke session","agent":"build","model":"claude-2/claude-sonnet-5","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}"#;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Current,
    Older,
    Named,
}

struct Core {
    kind: Kind,
    providers: Vec<Value>,
    log: Vec<String>,
    polling: bool,
}

fn sign_in(core: &mut Core) -> String {
    if let Some(p) = core.providers.iter_mut().find(|p| p["id"] == "claude-3") {
        p["connected"] = json!(true);
        p["state"] = json!("active");
    }
    r#"{"status":"connected"}"#.into()
}

fn row(id: &str, label: &str, base: &str, account: u32, state: &str, connected: bool) -> Value {
    json!({"id": id, "label": label, "base": base, "account": account, "state": state, "connected": connected,
        "methods": ["browser", "device"], "verified": true})
}

fn providers(kind: Kind) -> Vec<Value> {
    let mut rows = vec![
        row("claude", "Claude", "claude", 1, "active", true),
        row("claude-2", "Claude 2", "claude", 2, "active", true),
        row("claude-3", "Claude 3", "claude", 3, "pending", false),
        row("codex", "ChatGPT", "codex", 1, "active", false),
    ];
    rows[2]["methods"] = json!(["browser", "api_key"]);
    if kind == Kind::Named {
        rows[1]["label"] = json!("Work");
    }
    if kind == Kind::Older {
        rows.retain(|r| r["account"] == 1);
        for r in &mut rows {
            for key in ["base", "account", "state"] {
                r.as_object_mut().unwrap().remove(key);
            }
        }
    }
    rows
}

fn serve(core: &mut Core, method: &str, path: &str, body: &str) -> Option<(u16, String)> {
    let path = path.split('?').next().unwrap_or(path);
    let ok = |v: String| Some((200, v));
    match (method, path) {
        (_, "/api/info") => ok(r#"{"pid":4242,"home":"/tmp/nexus-rune-smoke/home","version":"0.10.0","api_version":{"major":1,"minor":7}}"#.into()),
        (_, "/api/snapshot") => ok(format!(
            r#"{{"watermark":{{"generation":"log_smoke","head":1,"head_cursor":"log_smoke:1","floor":0}},
                "projects":[{{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-smoke","position":0,"status":"current","created":1.0}}],
                "sessions":[{SESSION}],"running":[],"approvals":[],"questions":[]}}"#
        )),
        ("GET", "/api/provider") => ok(Value::from(core.providers.clone()).to_string()),
        (_, "/api/model") => {
            let models: Vec<Value> = [("claude", "Claude"), ("claude-2", "Claude 2"), ("claude-3", "Claude 3")].into_iter()
                .filter(|(id, _)| core.providers.iter().any(|p| p["id"] == *id && p["connected"] == true))
                .map(|(id, label)| {
                    let label = core.providers.iter().find(|p| p["id"] == id).map_or(json!(label), |p| p["label"].clone());
                    let mut m = json!({"ref": format!("{id}/claude-sonnet-5"), "name": "Claude Sonnet 5", "context": 1000000, "efforts": ["low", "high"]});
                    if core.kind == Kind::Current { m["provider_label"] = label; m["provider_base"] = json!("claude"); }
                    m
                }).collect();
            ok(json!({"models": models}).to_string())
        }
        (_, "/api/usage") => {
            let rows: Vec<Value> = core.providers.iter().filter(|p| p["connected"] == true).map(|p| json!({
                "id": p["id"], "base": p["base"], "label": p["label"], "plan": "Max",
                "windows": [{"label": "5 hour", "kind": "session", "used_percent": if p["id"] == "claude" { 62.0 } else { 8.0 },
                    "resets_at": 1893456000.0, "period_seconds": 18000.0}]})).collect();
            ok(json!({"fetched": 1.0, "providers": rows}).to_string())
        }
        (_, "/api/model/last") => ok(r#"{"model":"claude-2/claude-sonnet-5","source":"agent"}"#.into()),
        (_, "/api/mcp") | (_, "/api/project/p1/mcp") => ok(r#"{"servers":[]}"#.into()),
        (_, "/api/config") => ok(r#"{"values":{"ui":{"onboarded":true}},"revision":"rev1"}"#.into()),
        (_, "/api/manager") => ok(r#"{"enabled":false}"#.into()),
        (_, "/api/agent") => ok(r#"{"agents":[{"name":"build","mode":"primary"}]}"#.into()),
        (_, "/api/automation") => ok(r#"{"automations":[]}"#.into()),
        (_, "/api/project/p1/prompts") => ok(r#"{"prompts":[]}"#.into()),
        (_, "/api/project/p1/worktrees") => ok(r#"{"worktrees":[{"path":"/tmp/nexus-rune-smoke","branch":"main","main":true}]}"#.into()),
        (_, "/api/session/s1/open") => ok(format!(
            r#"{{"session":{SESSION},"messages":[
                {{"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{{"type":"text","text":"smoke prompt"}}]}},
                {{"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[{{"type":"text","text":"smoke reply"}}]}}
            ],"messages_more":false,"turns":[],"starting":null}}"#
        )),
        (_, "/api/session/s1/context") => ok(r#"{"used":0,"window":0}"#.into()),
        (_, "/api/session/s1/input") => ok(r#"{"inputs":[],"held":false}"#.into()),
        // A key signs in at once; a browser sign-in is pending until the client's next poll.
        ("POST", "/api/provider/claude-3/login") if body.contains("api_key") => ok(sign_in(core)),
        ("POST", "/api/provider/claude-3/login") => {
            core.polling = true;
            ok(r#"{"status":"pending"}"#.into())
        }
        ("GET", "/api/provider/claude-3/login") if core.polling => ok(sign_in(core)),
        ("GET", p) if p.starts_with("/api/provider/") => ok(r#"{"status":"signed_out"}"#.into()),
        ("POST", "/api/provider/claude/account") => {
            let added = row("claude-4", "Claude 4", "claude", 4, "pending", false);
            let at = core.providers.iter().rposition(|p| p["base"] == "claude").map_or(0, |i| i + 1);
            core.providers.insert(at, added.clone());
            Some((201, added.to_string()))
        }
        ("PATCH", "/api/provider/claude-2/account") => {
            let label = serde_json::from_str::<Value>(body).ok()?["label"].as_str()?.to_owned();
            if label == "Claude" { return Some((400, r#"{"error":"Another account is already called Claude"}"#.into())); }
            let at = core.providers.iter().position(|p| p["id"] == "claude-2")?;
            core.providers[at]["label"] = json!(label);
            ok(core.providers[at].to_string())
        }
        ("DELETE", "/api/provider/claude-2/account") => {
            core.providers.retain(|p| p["id"] != "claude-2");
            Some((204, String::new()))
        }
        ("DELETE", "/api/provider/claude-3/login") => {
            core.providers.retain(|p| p["id"] != "claude-3");
            ok("{}".into())
        }
        _ => None,
    }
}

fn answer(core: Arc<Mutex<Core>>, mut stream: TcpStream) {
    let mut buf = [0u8; 8192];
    let mut data = Vec::new();
    let mut body_at = 0;
    loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..at]).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            body_at = at + 4;
            if data.len() >= body_at + length {
                break;
            }
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
    }
    let request = String::from_utf8_lossy(&data).to_string();
    let mut first = request.split_whitespace();
    let (method, path) = (
        first.next().unwrap_or("GET").to_owned(),
        first.next().unwrap_or("/").to_owned(),
    );
    let body = String::from_utf8_lossy(data.get(body_at..).unwrap_or_default()).to_string();
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-accounts\"}\n\n");
        thread::sleep(std::time::Duration::from_secs(20));
        return;
    }
    // Slow enough that a second press lands while the first request is still running.
    if method == "POST" && path.ends_with("/account") {
        thread::sleep(std::time::Duration::from_millis(1500));
    }
    let reply = {
        let mut core = core.lock().unwrap();
        core.log
            .push(format!("{method} {path} {body}").trim_end().to_owned());
        serve(&mut core, &method, &path, &body)
    };
    let (status, json) = reply.unwrap_or((404, String::new()));
    let _ = write!(
        stream,
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{json}",
        json.len()
    );
}

struct Run {
    elements: Vec<Value>,
    log: Vec<String>,
}

impl Run {
    fn keyed(&self, key: &str) -> bool {
        self.elements.iter().any(|e| e["key"] == key)
    }
    fn says(&self, needle: &str) -> bool {
        self.elements
            .iter()
            .any(|e| e["text"].as_str().is_some_and(|t| t.contains(needle)))
    }
    fn count(&self, request: &str) -> usize {
        self.log.iter().filter(|l| l.starts_with(request)).count()
    }
}

/// Run the client through `steps` (0.7 s apart) and read the tree it ends on.
fn run(name: &str, kind: Kind, size: &str, theme: &str, steps: &[Value]) -> Run {
    let core = Arc::new(Mutex::new(Core {
        kind,
        providers: providers(kind),
        log: Vec::new(),
        polling: false,
    }));
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let shared = core.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let core = shared.clone();
            thread::spawn(move || answer(core, conn));
        }
    });
    let dir =
        std::env::temp_dir().join(format!("nexus-rune-accounts-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let (tree, snap, script) = (
        dir.join("tree.json"),
        dir.join("shot.png"),
        dir.join("script.json"),
    );
    let timed: Vec<Value> = steps
        .iter()
        .enumerate()
        .map(|(i, step)| {
            let mut step = step.clone();
            step["t"] = json!(1.2 + 0.7 * i as f64);
            step
        })
        .collect();
    std::fs::write(&script, Value::from(timed).to_string()).unwrap();
    let at = format!("{:.1}", 2.4 + 0.7 * steps.len() as f64);
    let mut client = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
    // The phone's tabs show on its root pages, not over an open session.
    if !size.starts_with("390") {
        client.env("NEXUS_RUNE_SESSION", "s1");
    }
    let output = client
        .args([
            "--realtime",
            "--at",
            &at,
            "--size",
            size,
            "--theme",
            theme,
            "--snap",
        ])
        .arg(&snap)
        .arg("--tree")
        .arg(&tree)
        .arg("--script")
        .arg(&script)
        .env("NEXUS_URL", &url)
        .env("NEXUS10_HOME", &dir)
        .output()
        .expect("run the Rune binary");
    assert!(
        output.status.success(),
        "client exited: {:?}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(
            &snap,
            std::path::Path::new(&keep).join(format!("{name}.png")),
        );
    }
    let value: Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written"))
        .expect("tree is JSON");
    let elements = value["elements"].as_array().expect("elements").clone();
    let log = core.lock().unwrap().log.clone();
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements, log }
}

fn tap(key: &str) -> Value {
    json!({"type": "tap", "key": key})
}

fn key(name: &str) -> Value {
    json!({"type": "key", "name": name})
}

/// A step that only lets time pass.
fn idle() -> Value {
    json!({"type": "scroll", "x": 1, "y": 1, "dy": 0, "dur": 0.1})
}

fn settings() -> Vec<Value> {
    vec![tap("Settings"), tap("providers")]
}

fn open(id: &str) -> Vec<Value> {
    let mut steps = settings();
    steps.push(tap(id));
    steps
}

fn with(mut steps: Vec<Value>, more: &[Value]) -> Vec<Value> {
    steps.extend_from_slice(more);
    steps
}

#[test]
fn provider_list_shows_extra_and_pending_accounts() {
    for theme in ["dark", "light"] {
        let r = run(
            &format!("list-{theme}"),
            Kind::Current,
            "1440x900",
            theme,
            &settings(),
        );
        assert!(r.keyed("claude") && r.keyed("claude-2") && r.keyed("claude-3"));
        assert!(r.says("Sign-in not finished"));
        let d = run(
            &format!("details-{theme}"),
            Kind::Current,
            "1440x900",
            theme,
            &open("claude-2"),
        );
        assert!(
            d.keyed("account-add") && d.keyed("account-rename-open") && d.keyed("account-remove")
        );
    }
}

#[test]
fn first_account_has_no_rename_or_remove_and_add_runs_once() {
    let r = run("first", Kind::Current, "1440x900", "dark", &open("claude"));
    assert!(
        r.keyed("account-add") && !r.keyed("account-rename-open") && !r.keyed("account-remove")
    );
    let r = run(
        "added",
        Kind::Current,
        "1440x900",
        "dark",
        &with(
            open("claude"),
            &[tap("account-add"), tap("account-add"), idle(), idle()],
        ),
    );
    assert_eq!(r.count("POST /api/provider/claude/account"), 1);
    assert!(r.says("Claude 4") && r.keyed("provider-method-browser") && r.keyed("account-discard"));
}

#[test]
fn rename_accepts_a_name_and_shows_a_rejection_in_place() {
    let rename = |name: &str, text: &str| {
        let erase = vec![key("Backspace"); 8];
        let steps = with(open("claude-2"), &[tap("account-rename-open")]);
        let steps = with(
            with(steps, &erase),
            &[json!({"type": "type", "text": text}), key("Enter")],
        );
        run(name, Kind::Current, "1440x900", "dark", &steps)
    };
    let ok = rename("renamed", "Work");
    assert_eq!(
        ok.count(r#"PATCH /api/provider/claude-2/account {"label":"Work"}"#),
        1,
        "{:?}",
        ok.log
    );
    assert!(ok.says("Work") && !ok.keyed("account-rename"));
    let bad = rename("rename-rejected", "Claude");
    assert!(
        bad.keyed("account-rename") && bad.says("already called Claude"),
        "{:?}",
        bad.log
    );
    let open_field = run(
        "rename",
        Kind::Current,
        "1440x900",
        "dark",
        &with(open("claude-2"), &[tap("account-rename-open")]),
    );
    assert!(open_field.keyed("account-rename"));
    let escaped = run(
        "rename-esc",
        Kind::Current,
        "1440x900",
        "dark",
        &with(
            open("claude-2"),
            &[tap("account-rename-open"), key("Escape")],
        ),
    );
    assert!(
        !escaped.keyed("account-rename") && escaped.keyed("account-rename-open"),
        "Esc leaves the details open"
    );
}

#[test]
fn remove_asks_first() {
    let ask = with(open("claude-2"), &[tap("account-remove")]);
    let r = run("remove-confirm", Kind::Current, "1440x900", "dark", &ask);
    assert!(r.says("Remove Claude 2?") && r.says("Its sign-in is deleted."));
    let r = run(
        "remove-cancel",
        Kind::Current,
        "1440x900",
        "dark",
        &with(ask.clone(), &[tap("cancel")]),
    );
    assert_eq!(r.count("DELETE"), 0);
    assert!(r.keyed("account-remove"));
    let r = run(
        "removed",
        Kind::Current,
        "1440x900",
        "dark",
        &with(ask, &[tap("ok")]),
    );
    assert_eq!(r.count("DELETE /api/provider/claude-2/account"), 1);
    assert!(!r.keyed("claude-2") && r.keyed("claude"));
}

#[test]
fn a_pending_account_is_cancelled_from_its_details() {
    let r = run(
        "pending",
        Kind::Current,
        "1440x900",
        "dark",
        &open("claude-3"),
    );
    assert!(r.says("Sign-in not finished") && r.keyed("account-discard"));
    let r = run(
        "pending-cancelled",
        Kind::Current,
        "1440x900",
        "dark",
        &with(open("claude-3"), &[tap("account-discard")]),
    );
    assert_eq!(r.count("DELETE /api/provider/claude-3/login"), 1);
    assert!(!r.keyed("claude-3") && r.keyed("claude-2"));
}

#[test]
fn an_older_core_has_no_account_actions() {
    let r = run("older", Kind::Older, "1440x900", "dark", &open("claude"));
    assert!(
        r.keyed("provider-disconnect") && !r.keyed("account-add") && !r.keyed("account-remove")
    );
}

#[test]
fn the_picker_composer_and_usage_name_the_account() {
    let r = run("composer", Kind::Current, "1440x900", "dark", &[]);
    assert!(r.says("Claude 2"));
    let r = run("picker", Kind::Current, "1440x900", "dark", &[tap("model")]);
    assert!(r.keyed("item-provider-claude-2/claude-sonnet-5") && r.says("Claude 2"));
    let r = run(
        "usage",
        Kind::Current,
        "1440x900",
        "dark",
        &[
            tap("composer"),
            json!({"type": "type", "text": "/usage"}),
            tap("send"),
        ],
    );
    assert!(
        r.keyed("usage-provider-claude")
            && r.keyed("usage-provider-claude-2")
            && r.says("Claude 2")
    );
}

#[test]
fn the_phone_lists_accounts_without_account_actions() {
    let steps = [tap("Settings"), tap("providers")];
    let r = run("phone-list", Kind::Current, "390x844", "dark", &steps);
    assert!(
        r.says("Claude 2"),
        "{:?}",
        r.elements
            .iter()
            .filter_map(|e| e["key"].as_str())
            .collect::<Vec<_>>()
    );
    let r = run(
        "phone-details",
        Kind::Current,
        "390x844",
        "dark",
        &with(steps.to_vec(), &[tap("claude-2")]),
    );
    assert!(r.keyed("provider-disconnect"));
    assert!(
        !r.keyed("account-add") && !r.keyed("account-rename-open") && !r.keyed("account-remove")
    );
}

#[test]
fn a_successful_sign_in_rereads_providers_models_and_usage() {
    let usage_then_details = with(
        vec![
            tap("composer"),
            json!({"type": "type", "text": "/usage"}),
            tap("send"),
            key("Escape"),
        ],
        &open("claude-3"),
    );
    let by_key = [
        tap("provider-method-api_key"),
        tap("provider-key"),
        json!({"type": "type", "text": "fake-key"}),
        key("Enter"),
        idle(),
    ];
    let by_poll = [
        tap("provider-method-browser"),
        idle(),
        idle(),
        idle(),
        idle(),
    ];
    for (name, sign_in) in [
        ("signed-in-key", &by_key[..]),
        ("signed-in-poll", &by_poll[..]),
    ] {
        let r = run(
            name,
            Kind::Current,
            "1440x900",
            "dark",
            &with(usage_then_details.clone(), sign_in),
        );
        let posted = r
            .log
            .iter()
            .position(|l| l.starts_with("POST /api/provider/claude-3/login"))
            .expect("signed in");
        for read in ["GET /api/provider", "GET /api/model", "GET /api/usage"] {
            assert!(
                r.log[posted..].iter().any(|l| l == read),
                "{name}: no {read} after sign-in: {:?}",
                r.log
            );
        }
        assert!(r.says("Connected · 1 model"), "{name}");
    }
}

#[test]
fn the_picker_finds_an_account_by_its_label() {
    let r = run(
        "picker-search",
        Kind::Named,
        "1440x900",
        "dark",
        &[tap("model"), json!({"type": "type", "text": "work"})],
    );
    assert!(r.keyed("item-claude-2/claude-sonnet-5") && !r.keyed("item-claude/claude-sonnet-5"));
}

#[test]
fn a_name_stops_at_forty_characters_typed_or_pasted() {
    for (name, kind, text) in [
        ("limit-typed", "type", "é".repeat(45)),
        ("limit-pasted", "paste", "Ünï 日本".repeat(9)),
    ] {
        let steps = with(open("claude-2"), &[tap("account-rename-open")]);
        let steps = with(steps, &vec![key("Backspace"); 8]);
        let steps = with(
            steps,
            &[
                json!({"type": kind, "text": text.clone()}),
                idle(),
                idle(),
                idle(),
                key("Enter"),
            ],
        );
        let r = run(name, Kind::Current, "1440x900", "dark", &steps);
        let kept: String = text.chars().take(40).collect();
        let sent = format!(
            "PATCH /api/provider/claude-2/account {}",
            json!({"label": kept.trim()})
        );
        assert!(r.log.contains(&sent), "{name}: {:?}", r.log);
    }
}

#[test]
fn tab_reaches_add_rename_and_remove_in_order_and_enter_presses_them() {
    // Tab starts where the pressed row was, so the account buttons come first.
    for (tabs, button) in [
        (1, "account-add"),
        (2, "account-rename-open"),
        (3, "account-remove"),
    ] {
        let steps = with(open("claude-2"), &vec![key("Tab"); tabs]);
        let r = run(
            &format!("focus-{button}"),
            Kind::Current,
            "1440x900",
            "dark",
            &steps,
        );
        assert!(
            r.elements
                .iter()
                .any(|e| e["key"] == button && e["focused"] == true),
            "{button} after {tabs} tabs: {:?}",
            r.elements
                .iter()
                .filter(|e| e["focused"] == true)
                .map(|e| e["key"].clone())
                .collect::<Vec<_>>()
        );
        let r = run(
            &format!("enter-{button}"),
            Kind::Current,
            "1440x900",
            "dark",
            &with(steps, &[key("Enter"), idle(), idle()]),
        );
        match button {
            "account-add" => assert_eq!(r.count("POST /api/provider/claude/account"), 1),
            "account-rename-open" => assert!(r.keyed("account-rename")),
            _ => assert!(r.says("Remove Claude 2?")),
        }
    }
}
