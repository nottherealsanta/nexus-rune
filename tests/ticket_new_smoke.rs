//! New ticket from the board and the command palette, against a stub Core: the posted body, create
//! and start (the start failing leaves the ticket made), the goal fallback title, No project, and
//! the draft kept across Esc. `NEXUS_RUNE_SNAP_DIR` keeps the screenshots.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Default)]
struct Core {
    requests: Vec<(String, String, String)>,
    tickets: Vec<serde_json::Value>,
    create_error: bool,
    start_error: bool,
    created: usize,
}

const SNAPSHOT: &str = r#"{"watermark":{"generation":"log_t","head":1,"head_cursor":"log_t:1","floor":0},
    "projects":[{"id":"p1","name":"nexus","path":"/tmp/nexus-rune-ticket-project","position":0,"status":"current","created":1.0},
                {"id":"p2","name":"search","path":"/tmp/nexus-rune-ticket-search","position":1,"status":"current","created":2.0}],
    "sessions":[],"running":[],"approvals":[],"questions":[]}"#;

fn answer(mut conn: TcpStream, core: Arc<Mutex<Core>>) {
    let mut data = Vec::new();
    let mut buf = [0u8; 16384];
    let end = loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..at]).to_ascii_lowercase();
            let want = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
            if data.len() >= at + 4 + want { break at; }
        }
        match conn.read(&mut buf) {
            Ok(0) | Err(_) => break data.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(data.len()),
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
    };
    let raw = String::from_utf8_lossy(&data).to_string();
    let head = &raw[..end.min(raw.len())];
    let body = raw.get(end + 4..).unwrap_or("").to_owned();
    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let (method, path) = (first.next().unwrap_or("GET").to_owned(), first.next().unwrap_or("/").to_owned());
    let bare = path.split('?').next().unwrap_or(&path).to_owned();
    let json = |conn: &mut TcpStream, status: &str, body: &str| {
        let _ = write!(conn, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    };
    {
        let mut c = core.lock().unwrap();
        c.requests.push((method.clone(), path.clone(), body.clone()));
        if method == "POST" && bare == "/api/ticket" {
            if c.create_error {
                json(&mut conn, "409 Conflict", r#"{"error":"a ticket with that title already exists"}"#);
                return;
            }
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            c.created += 1;
            let id = format!("NEX-{}", 13 + c.created);
            let project = v.get("project").cloned().unwrap_or(serde_json::Value::Null);
            let project_name = match project.as_str() {
                Some("p1") => serde_json::json!("nexus"),
                Some("p2") => serde_json::json!("search"),
                _ => serde_json::Value::Null,
            };
            let ticket = serde_json::json!({
                "id": id, "title": v["title"], "project_id": project, "project_name": project_name,
                "status": "todo", "needs_you": null, "now": "", "checks": {"done": 0, "total": 0},
                "session": null, "worktree": null, "branch": null, "plan": null, "agent": null,
                "model": null, "effort": null, "run_in": "checkout", "created": 1798900000.0,
                "updated": 1798900000.0, "done_at": null, "revision": "rev-1", "error": null
            });
            c.tickets.push(ticket.clone());
            json(&mut conn, "201 Created", &ticket.to_string());
            return;
        }
        if method == "POST" && bare.starts_with("/api/ticket/") && bare.ends_with("/start") {
            if c.start_error {
                json(&mut conn, "500 Internal Server Error", r#"{"error":"Core could not start the session"}"#);
            } else {
                json(&mut conn, "200 OK", r#"{"ticket":{},"session":{},"created":true}"#);
            }
            return;
        }
        if method == "GET" && bare == "/api/ticket" {
            let list = serde_json::json!({"tickets": c.tickets});
            json(&mut conn, "200 OK", &list.to_string());
            return;
        }
    }
    match (method.as_str(), bare.as_str()) {
        (_, "/api/info") => json(&mut conn, "200 OK", r#"{"pid":4242,"home":"/tmp/nexus-rune-ticket/home"}"#),
        (_, "/api/snapshot") => json(&mut conn, "200 OK", SNAPSHOT),
        (_, "/api/model") => json(&mut conn, "200 OK", r#"{"models":[
            {"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1050000,"efforts":["low","medium","high"]},
            {"ref":"codex/gpt-6","name":"GPT-6","context":1050000,"efforts":["low","high","xhigh"]}]}"#),
        ("POST", "/api/draft/context") => {
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            let (model, effort) = (v["model"].as_str().unwrap_or("copilot/gpt-6-luna"), v["effort"].as_str().unwrap_or("medium"));
            json(&mut conn, "200 OK", &serde_json::json!({"agent": v["agent"].as_str().unwrap_or("build"), "session": {"model": model, "effort": effort}}).to_string());
        }
        (_, "/api/config") => json(&mut conn, "200 OK", r#"{"values":{},"revision":"rev1"}"#),
        (_, "/api/manager") => json(&mut conn, "200 OK", r#"{"enabled":false}"#),
        (_, "/api/voice") => json(&mut conn, "200 OK", r#"{"stt":{"state":"absent","repo":"org/speech","size":1000}}"#),
        _ if bare.starts_with("/api/event") => {
            let _ = conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {}\n\n");
        }
        _ => { let _ = conn.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"); }
    }
}

struct Options {
    create_error: bool,
    start_error: bool,
    dictation: Option<&'static str>,
}

impl Default for Options {
    fn default() -> Self { Options { create_error: false, start_error: false, dictation: None } }
}

struct Run {
    elements: Vec<serde_json::Value>,
    requests: Vec<(String, String, String)>,
}

impl Run {
    fn keyed(&self, key: &str) -> bool {
        self.elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
    }
    fn texts(&self) -> Vec<&str> {
        self.elements.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str())).collect()
    }
    fn el(&self, key: &str) -> Option<&serde_json::Value> {
        self.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
    }
    fn asked(&self, method: &str, path: &str) -> bool {
        self.requests.iter().any(|r| r.0 == method && r.1 == path)
    }
    fn matching(&self, method: &str, bare: &str) -> Vec<&(String, String, String)> {
        self.requests.iter().filter(|r| r.0 == method && r.1.split('?').next() == Some(bare)).collect()
    }
    fn bodies(&self, method: &str, bare: &str) -> Vec<serde_json::Value> {
        self.matching(method, bare).iter().map(|r| {
            serde_json::from_str(&r.2).unwrap_or_else(|e| panic!("{method} {bare} body is not JSON: {e}: {:?}", r.2))
        }).collect()
    }
}

fn run(name: &str, size: &str, theme: &str, script: &str, at: &str, opts: Options) -> Run {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let core = Arc::new(Mutex::new(Core { create_error: opts.create_error, start_error: opts.start_error, ..Default::default() }));
    let server = core.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let core = server.clone();
            thread::spawn(move || answer(conn, core));
        }
    });
    let dir = std::env::temp_dir().join(format!("nexus-rune-ticket-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tree = dir.join("tree.json");
    let snap = dir.join("shot.png");
    let file = dir.join("script.json");
    std::fs::write(&file, script).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
    cmd.args(["--realtime", "--at", at, "--size", size, "--theme", theme, "--snap"]).arg(&snap)
        .arg("--tree").arg(&tree).arg("--script").arg(&file)
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir);
    if let Some(mode) = opts.dictation { cmd.env("NEXUS_RUNE_DICTATION_DISPLAY_TEST", mode); }
    else { cmd.env_remove("NEXUS_RUNE_DICTATION_DISPLAY_TEST"); }
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(&snap, std::path::Path::new(&keep).join(format!("{name}.png")));
    }
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).unwrap()).unwrap();
    let elements = value["elements"].as_array().unwrap().clone();
    let requests = core.lock().unwrap().requests.clone();
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements, requests }
}

// Title and goal short enough to finish before the next step (the script types about 20 chars a second).
const TITLE: &str = "Faster search";
const GOAL: &str = "Find faster";

fn filled(title_at: f64) -> String {
    format!(r#"[{{"t":1.4,"type":"tap","key":"Board"}},{{"t":1.8,"type":"tap","key":"board-new-ticket"}},
        {{"t":{title_at},"type":"type","text":"{TITLE}"}},{{"t":{},"type":"tap","key":"ticket-new-goal"}},
        {{"t":{},"type":"type","text":"{GOAL}"}}]"#, title_at + 1.1, title_at + 1.3)
}

#[test]
fn create_posts_the_ticket_and_shows_it_selected_on_the_board() {
    let script = format!(r#"{} ,{{"t":4.7,"type":"tap","key":"ticket-new-create"}}]"#, &filled(2.2)[..filled(2.2).len()-1]);
    let r = run("create", "1200x800", "light", &script, "6.4", Options::default());
    let bodies = r.bodies("POST", "/api/ticket");
    assert_eq!(bodies.len(), 1, "one create: {bodies:?}");
    assert_eq!(bodies[0], serde_json::json!({
        "title": TITLE, "goal": GOAL, "project": "p1"
    }));
    assert!(!r.asked("POST", "/api/ticket/NEX-14/start"));
    assert!(!r.keyed("ticket-new-title"), "the dialog closed: {:?}", r.texts());
    assert!(r.keyed("board-page"));
    assert!(r.keyed("board-card-NEX-14"), "new ticket on the board: {:?}", r.texts());
    assert!(r.asked("GET", "/api/ticket"), "the board reloaded with the default all-projects scope: {:?}", r.requests);
    assert!(r.keyed("board"), "the Board tab is open");
}

#[test]
fn create_and_start_posts_the_worktree_choice_and_starts_with_an_empty_body() {
    let script = format!(r#"{} ,{{"t":4.5,"type":"tap","key":"ticket-new-worktree"}},{{"t":4.8,"type":"tap","key":"ticket-new-create-start"}}]"#, &filled(2.2)[..filled(2.2).len()-1]);
    let r = run("create-start", "1200x800", "light", &script, "6.6", Options::default());
    let bodies = r.bodies("POST", "/api/ticket");
    assert_eq!(bodies.len(), 1, "one create: {bodies:?}");
    assert_eq!(bodies[0]["run_in"], "worktree");
    assert_eq!(bodies[0]["project"], "p1");
    let starts = r.bodies("POST", "/api/ticket/NEX-14/start");
    assert_eq!(starts, vec![serde_json::json!({})]);
    assert!(!r.keyed("ticket-new-title"));
    assert!(r.keyed("board-card-NEX-14"));
}

#[test]
fn a_failed_start_closes_the_dialog_keeps_the_ticket_and_never_creates_twice() {
    let script = format!(r#"{} ,{{"t":4.7,"type":"tap","key":"ticket-new-create-start"}}]"#, &filled(2.2)[..filled(2.2).len()-1]);
    let r = run("start-fail", "1200x800", "light", &script, "6.6", Options { start_error: true, ..Default::default() });
    assert_eq!(r.bodies("POST", "/api/ticket").len(), 1, "created once");
    assert_eq!(r.bodies("POST", "/api/ticket/NEX-14/start").len(), 1, "started once");
    assert!(!r.keyed("ticket-new-title"), "the dialog closed");
    assert!(r.keyed("board-card-NEX-14"), "the ticket exists on the board");
    assert!(
        r.texts().iter().any(|t| t.contains("created but not started") && t.contains("Core could not start the session")),
        "toast says it was created but not started: {:?}", r.texts()
    );
}

#[test]
fn an_empty_title_uses_the_goals_first_line_and_cmd_enter_creates() {
    let script = r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":1.8,"type":"tap","key":"board-new-ticket"},
        {"t":2.2,"type":"tap","key":"ticket-new-goal"},{"t":2.4,"type":"type","text":"Goal first line"},
        {"t":3.8,"type":"key","name":"Enter"},{"t":4.0,"type":"type","text":"Second line"},
        {"t":5.2,"type":"key","name":"Enter","cmd":true}]"#;
    let r = run("goal-title", "1200x800", "light", script, "6.6", Options::default());
    let bodies = r.bodies("POST", "/api/ticket");
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert_eq!(bodies[0], serde_json::json!({
        "title": "Goal first line", "goal": "Goal first line\nSecond line", "project": "p1"
    }));
    assert!(!r.keyed("ticket-new-title"));
}

#[test]
fn the_ticket_form_shows_the_mic_and_live_dictation_in_light_and_dark() {
    let open = r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":1.8,"type":"tap","key":"board-new-ticket"}]"#;
    for theme in ["light", "dark"] {
        let rest = run(&format!("dictation-desktop-{theme}-rest"), "1200x800", theme, open, "2.6", Options::default());
        let mic = rest.el("ticket-new-mic").expect("the ticket mic is in the footer");
        assert_eq!(mic["label"].as_str(), Some("Dictate the ticket"));
        assert!(rest.keyed("ticket-new-goal"));
        assert!(!rest.texts().contains(&"Listening…"));

        let listening = run(&format!("dictation-desktop-{theme}-listening"), "1200x800", theme, open, "2.6",
            Options { dictation: Some("listening"), ..Default::default() });
        let mic = listening.el("ticket-new-mic").expect("the ticket mic is in the footer");
        assert_eq!(mic["label"].as_str(), Some("Stop dictation and insert"));

        let preview = run(&format!("dictation-desktop-{theme}-preview"), "1200x800", theme, open, "2.8",
            Options { dictation: Some("ticket-text"), ..Default::default() });
        assert!(preview.texts().iter().any(|t| t.contains("hello from dictation")), "{:?}", preview.texts());
        assert!(preview.keyed("ticket-new-mic"));
    }
}

#[test]
fn no_project_hides_the_worktree_choice_and_create_and_start_and_switches_scope_to_all() {
    let ui = r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":1.8,"type":"tap","key":"board-new-ticket"},
        {"t":2.2,"type":"type","text":"Global idea"},{"t":3.6,"type":"tap","key":"ticket-new-project-trigger"},
        {"t":4.0,"type":"tap","key":"ticket-new-project-option-none"}]"#;
    let r = run("no-project-ui", "1200x800", "light", ui, "5.0", Options::default());
    assert!(r.keyed("ticket-new-title"));
    assert!(!r.keyed("ticket-new-worktree"), "worktree hidden for No project: {:?}", r.texts());
    assert!(!r.keyed("ticket-new-create-start"), "no Create and start for No project");
    assert!(r.keyed("ticket-new-create"), "Create stays");

    let submit = format!(r#"{} ,{{"t":4.5,"type":"tap","key":"ticket-new-create"}}]"#, &ui[..ui.len()-1]);
    let r = run("no-project", "1200x800", "light", &submit, "6.2", Options::default());
    let bodies = r.bodies("POST", "/api/ticket");
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert_eq!(bodies[0], serde_json::json!({"title": "Global idea"}));
    assert!(!r.asked("POST", "/api/ticket/NEX-14/start"));
    assert!(
        r.matching("GET", "/api/ticket").iter().any(|r| !r.1.contains("project=")),
        "the scope switched to All projects: {:?}", r.requests
    );
    assert!(r.keyed("board-card-NEX-14"), "{:?}", r.texts());
}

#[test]
fn the_picked_model_and_effort_are_created_with_the_ticket() {
    let pick = format!(r#"{} ,{{"t":4.7,"type":"tap","key":"ticket-new-model"}},{{"t":5.2,"type":"tap","key":"item-codex/gpt-6"}},
        {{"t":5.7,"type":"tap","key":"ticket-new-effort"}}]"#, &filled(2.2)[..filled(2.2).len()-1]);
    let r = run("choice-open", "1200x800", "light", &pick, "6.4", Options::default());
    assert!(r.keyed("item-xhigh") && r.keyed("ticket-new-title"), "{:?}", r.texts());
    let submit = format!(r#"{} ,{{"t":6.2,"type":"tap","key":"item-xhigh"}},{{"t":6.8,"type":"tap","key":"ticket-new-create-start"}}]"#, &pick[..pick.len()-1]);
    let r = run("choice-start", "1200x800", "light", &submit, "8.0", Options::default());
    let body = &r.bodies("POST", "/api/ticket")[0];
    assert_eq!((&body["agent"], &body["model"], &body["effort"]),
        (&serde_json::Value::Null, &serde_json::json!("codex/gpt-6"), &serde_json::json!("xhigh")));
    assert!(r.asked("POST", "/api/ticket/NEX-14/start"));
}

#[test]
fn a_create_error_stays_inline_and_keeps_the_text() {
    let script = format!(r#"{} ,{{"t":4.7,"type":"tap","key":"ticket-new-create"}}]"#, &filled(2.2)[..filled(2.2).len()-1]);
    let r = run("create-error", "1200x800", "light", &script, "6.2", Options { create_error: true, ..Default::default() });
    assert_eq!(r.bodies("POST", "/api/ticket").len(), 1);
    assert!(r.keyed("ticket-new-title"), "the dialog stays open");
    assert!(r.texts().contains(&"a ticket with that title already exists"), "{:?}", r.texts());
    assert!(r.elements.iter().any(|e| e.to_string().contains(TITLE)), "title kept");
    assert!(r.elements.iter().any(|e| e.to_string().contains(GOAL)), "goal kept");
}

#[test]
fn esc_keeps_the_draft_for_the_next_open() {
    let script = r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":1.8,"type":"tap","key":"board-new-ticket"},
        {"t":2.2,"type":"type","text":"Kept title"},{"t":3.2,"type":"tap","key":"ticket-new-goal"},
        {"t":3.4,"type":"type","text":"Kept goal"},{"t":4.4,"type":"key","name":"Escape"},
        {"t":5.0,"type":"tap","key":"board-new-ticket"}]"#;
    let r = run("esc-draft", "1200x800", "light", script, "6.2", Options::default());
    assert!(r.keyed("ticket-new-title"), "reopened");
    assert!(r.elements.iter().any(|e| e.to_string().contains("Kept title")), "title kept: {:?}", r.texts());
    assert!(r.elements.iter().any(|e| e.to_string().contains("Kept goal")), "goal kept: {:?}", r.texts());
    assert!(r.keyed("ticket-new-create"), "the buttons are enabled again");
    assert!(!r.asked("POST", "/api/ticket"));
}

#[test]
fn escape_cancels_ticket_dictation_first_and_the_next_escape_closes_the_form() {
    let once = r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":1.8,"type":"tap","key":"board-new-ticket"},{"t":2.4,"type":"key","name":"Escape"}]"#;
    let r = run("esc-dictation-cancel", "1200x800", "light", once, "3.0",
        Options { dictation: Some("listening"), ..Default::default() });
    assert!(r.keyed("ticket-new-title"), "the first Escape keeps the form open");
    assert_eq!(r.el("ticket-new-mic").unwrap()["label"].as_str(), Some("Dictate the ticket"), "dictation was cancelled");

    let twice = r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":1.8,"type":"tap","key":"board-new-ticket"},{"t":2.4,"type":"key","name":"Escape"},{"t":3.0,"type":"key","name":"Escape"}]"#;
    let r = run("esc-dictation-close", "1200x800", "light", twice, "3.6",
        Options { dictation: Some("listening"), ..Default::default() });
    assert!(!r.keyed("ticket-new-title"), "the next Escape closes the form");
    assert!(r.keyed("board-page"));
}

#[test]
fn the_model_download_consent_shows_above_the_new_ticket_form() {
    let script = r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":1.8,"type":"tap","key":"board-new-ticket"},
        {"t":2.6,"type":"tap","key":"ticket-new-mic"}]"#;
    let r = run("dictation-consent", "1200x800", "light", script, "3.8", Options::default());
    assert!(r.keyed("confirm-dialog"), "the consent dialog is shown");
    assert!(r.keyed("ticket-new-title"), "the form stays open behind it");
    assert!(r.texts().iter().any(|t| t.contains("Download speech recognition model?")), "{:?}", r.texts());
    let confirm = r.elements.iter().position(|e| e.get("key").and_then(|k| k.as_str()) == Some("confirm-layer")).unwrap();
    let form = r.elements.iter().position(|e| e.get("key").and_then(|k| k.as_str()) == Some("ticket-new-layer")).unwrap();
    assert!(confirm > form, "the consent layer is above the ticket form layer");
}

#[test]
fn the_command_palette_opens_new_ticket_from_another_view() {
    let script = r#"[{"t":1.4,"type":"key","name":"p","cmd":true,"shift":true},
        {"t":1.8,"type":"type","text":"New ticket"},{"t":2.6,"type":"key","name":"Enter"},
        {"t":3.0,"type":"type","text":"From palette"},{"t":4.0,"type":"tap","key":"ticket-new-create"}]"#;
    let r = run("palette", "1200x800", "light", script, "5.8", Options::default());
    let bodies = r.bodies("POST", "/api/ticket");
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert_eq!(bodies[0]["title"], "From palette");
    assert!(r.keyed("board-page"));
}

#[test]
#[ignore = "screenshots: NEXUS_RUNE_SNAP_DIR=/tmp/nexus-tickets/new cargo test --test ticket_new_smoke -- --ignored"]
fn screenshots_for_review() {
    for (short, size) in [("1440", "1440x900"), ("1024", "1024x800")] {
        for theme in ["light", "dark"] {
            let tag = format!("{short}-{theme}");
            let empty = r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":1.8,"type":"tap","key":"board-new-ticket"}]"#;
            run(&format!("ticket-new-empty-{tag}"), size, theme, empty, "2.6", Options::default());
            let filled_script = filled(2.2);
            run(&format!("ticket-new-filled-{tag}"), size, theme, &filled_script, "5.4", Options::default());
            let error = format!(r#"{} ,{{"t":5.0,"type":"tap","key":"ticket-new-create"}}]"#, &filled_script[..filled_script.len()-1]);
            run(&format!("ticket-new-error-{tag}"), size, theme, &error, "6.4", Options { create_error: true, ..Default::default() });
        }
    }
}
