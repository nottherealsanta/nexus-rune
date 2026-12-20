//! Headless checks for the Rune tools/skills/MCP inventory work: `/skills`, `/tools` and `/mcp`
//! open NSH's entry list and switch through the same Core calls; `/learn` previews and installs;
//! the starting-context card lists entries; MCP settings has its empty state. A tiny fake Core
//! records the exact requests.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

type Log = Arc<Mutex<Vec<String>>>;

fn session_json(disabled: Value) -> Value {
    json!({
        "id":"s1","project_id":"p1","title":"Inventory session","agent":"build","model":"copilot/gpt-6-luna",
        "effort":"high","status":"idle","revision":8,"created":1.0,"updated":1.0,"archived":false,
        "tools":["read","bash"],"disabled_tools":disabled,
        "skills":[
            {"name":"pdf","description":"Make PDFs","scope":"project","state":"on","locked":false},
            {"name":"lockedskill","description":"Already off","scope":"global","state":"off","locked":true}
        ],
        "mcp":[
            {"server":"git","tools":3,"state":"on","locked":false,"scope":"project"},
            {"server":"bad","state":"unavailable","locked":true,"error":"no such command","scope":"global"}
        ],
        "worktree_request":{"state":"entered","entered_branch":"feat/x"}
    })
}

fn session() -> Value {
    json!({
        "id":"s1","project_id":"p1","title":"Inventory session","agent":"build","model":"copilot/gpt-6-luna",
        "effort":"high","status":"idle","revision":7,"created":1.0,"updated":1.0,"archived":false,
        "tools":["read","bash"],"disabled_tools":[],
        "skills":[
            {"name":"pdf","description":"Make PDFs","scope":"project","state":"on","locked":false},
            {"name":"lockedskill","description":"Already off","scope":"global","state":"off","locked":true}
        ],
        "mcp":[
            {"server":"git","tools":3,"state":"on","locked":false,"scope":"project"},
            {"server":"bad","state":"unavailable","locked":true,"error":"no such command","scope":"global"}
        ],
        "worktree_request":{"state":"entered","entered_branch":"feat/x"}
    })
}

fn starting() -> Value {
    json!({
        "system_prompt":"You are Nexus.",
        "instruction_file":{"path":"/tmp/skills-smoke/AGENTS.md","status":"loaded","bytes":40,"content":"Project rules"},
        "tools":["read","bash"],
        "tool_definitions":{
            "read":{"description":"Read a file.","parameters":{"type":"object"}},
            "bash":{"description":"Run a shell command.","parameters":{"type":"object"}}
        },
        "skills":{"items":{"pdf":{"description":"Make PDFs","scope":"project"}},"off":{"lockedskill":{"description":"Already off","scope":"global"}}},
        "mcp":{"servers":["git"]},
        "workspace":{"active":false}
    })
}

fn body_of(request: &str) -> String { request.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()).unwrap_or_default() }

fn respond(stream: &mut TcpStream, json: String) {
    let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", json.len(), json);
}

fn answer(mut stream: TcpStream, log: Log) {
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
    let logged = if path_only.starts_with("/api/skill/") && path_only.ends_with("/reveal") {
        format!("{method} {path}")
    } else if body.is_empty() { format!("{method} {path_only}") } else { format!("{method} {path_only} {body}") };
    log.lock().unwrap().push(logged.clone());
    if path_only == "/api/event" {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-skills\"}\n\n");
        return;
    }
    let json = match (method.as_str(), path_only.as_str()) {
        ("GET", "/api/info") => r#"{"pid":4242,"home":"/tmp/skills-smoke/home","version":"0.10.0","api_version":{"major":1,"minor":7}}"#.into(),
        ("GET", "/api/snapshot") => serde_json::to_string(&json!({
            "watermark":{"generation":"log_skills","head":1,"head_cursor":"log_skills:1","floor":0},
            "projects":[{"id":"p1","name":"smoke","path":"/tmp/skills-smoke","position":0,"status":"current","created":1.0}],
            "sessions":[session()],"running":[],"approvals":[],"questions":[]
        })).unwrap(),
        ("GET", "/api/model") => r#"{"models":[{"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1050000,"efforts":["low","medium","high"]}]}"#.into(),
        ("GET", "/api/config") => r#"{"values":{},"revision":"rev1"}"#.into(),
        ("GET", "/api/manager") => r#"{"enabled":false}"#.into(),
        ("GET", "/api/project/p1/worktrees") => r#"{"worktrees":[{"path":"/tmp/skills-smoke","branch":"main","main":true}]}"#.into(),
        ("GET", "/api/session/s1/open") => serde_json::to_string(&json!({
            "session": session(),
            "messages":[
                {"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"start"}]},
                {"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[{"type":"text","text":"ok"}]}
            ],
            "messages_more":false,"turns":[],"starting":starting()
        })).unwrap(),
        ("GET", "/api/session/s1/context") => r#"{"used":1200,"window":100000}"#.into(),
        ("GET", "/api/session/s1/input") => r#"{"inputs":[],"held":false}"#.into(),
        ("GET", "/api/session/s1/seen") => String::new(),
        ("PATCH", "/api/session/s1") => {
            let v: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
            serde_json::to_string(&session_json(v["disabled_tools"].clone())).unwrap()
        }
        ("GET", "/api/skill/pdf") => serde_json::to_string(&json!({
            "name":"pdf","description":"Make PDFs","content":"---\nname: pdf\n---\n# Make a PDF\nUse the printer.","children":["scripts/make.py"]
        })).unwrap(),
        ("GET", "/api/mcp/git") => serde_json::to_string(&json!({"server":"git","state":"connected","transport":"http","url":"https://mcp.example.com/git","tools":3})).unwrap(),
        ("GET", "/api/mcp/bad") => serde_json::to_string(&json!({"server":"bad","state":"failed","error":"no such command"})).unwrap(),
        ("GET", "/api/mcp") | ("GET", "/api/project/p1/mcp") => r#"{"servers":[]}"#.into(),
        ("POST", "/api/skill/pdf/reveal") => r#"{"path":"/tmp/skills-smoke/pdf/SKILL.md"}"#.into(),
        ("POST", "/api/skill/preview") => {
            let v: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
            match v["source"].as_str().unwrap_or_default() {
                "direct" => serde_json::to_string(&json!({"fetch_id":"f2","found":[{"name":"solo","description":"Solo skill","installed":false}],"requested":["solo"],"problems":[]})).unwrap(),
                "bad" => { let err = r#"{"error":"no such repository"}"#; let _ = write!(stream, "HTTP/1.1 404 Not Found\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", err.len(), err); return; }
                _ => serde_json::to_string(&json!({"fetch_id":"f1","found":[
                    {"name":"alpha","description":"Alpha skill","installed":false},
                    {"name":"beta","description":"Beta skill","installed":true}
                ],"requested":[],"problems":[]})).unwrap(),
            }
        }
        ("POST", "/api/skill/install") => {
            let v: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
            let installed: Vec<Value> = v["skills"].as_array().into_iter().flatten().map(|name| {
                let replaced = name.as_str() == Some("beta");
                json!({"name": name, "replaced": replaced})
            }).collect();
            serde_json::to_string(&json!({"installed": installed, "skipped": [], "problems": [], "available": []})).unwrap()
        }
        _ => String::new(),
    };
    if json.is_empty() {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    } else {
        respond(&mut stream, json);
    }
}

fn fake_core() -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let seen = seen.clone();
            thread::spawn(move || answer(conn, seen));
        }
    });
    (url, log)
}

struct Run { elements: Vec<Value>, log: Vec<String> }

impl Run {
    fn keyed(&self, key: &str) -> bool { self.elements.iter().any(|e| e.get("key").and_then(Value::as_str) == Some(key)) }
    fn texts(&self) -> Vec<&str> { self.elements.iter().filter_map(|e| e.get("text").and_then(Value::as_str)).collect() }
    fn body_after(&self, prefix: &str) -> Option<&str> { self.log.iter().find_map(|l| l.strip_prefix(prefix)) }
}

fn value_with_key<'a>(r: &'a Run, key: &str) -> Option<&'a Value> {
    r.elements.iter().find(|e| e.get("key").and_then(Value::as_str) == Some(key))
}

fn run_client(name: &str, session: Option<&str>, script: Option<&str>, at: &str) -> Run {
    let (url, log) = fake_core();
    let dir = std::env::temp_dir().join(format!("nexus-rune-skills-{name}-{}", std::process::id()));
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
    cmd.env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir);
    match session { Some(s) => { cmd.env("NEXUS_RUNE_SESSION", s); } None => { cmd.env_remove("NEXUS_RUNE_SESSION"); } }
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
fn skills_opens_the_entry_list_with_state_and_loads_the_skill_body() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.4,"type":"type","text":"/skills"},{"t":1.9,"type":"key","name":"Enter"},{"t":2.6,"type":"tap","key":"entry-pdf"}]"#;
    let r = run_client("skills-open", Some("s1"), Some(script), "3.4");
    assert!(r.texts().contains(&"2 entries"), "the Skills detail modal is missing: {:?}", r.texts());
    for want in ["Skills [2]", "pdf", "Make PDFs", "lockedskill", "project · on"] {
        assert!(r.texts().contains(&want), "missing {want:?} in {:?}", r.texts());
    }
    let pdf_switch = value_with_key(&r, "sw:skill:pdf").expect("pdf switch");
    assert_eq!(pdf_switch["label"].as_str(), Some("pdf on"));
    let locked = value_with_key(&r, "sw:skill:lockedskill").expect("locked switch");
    assert_eq!(locked["label"].as_str(), Some("lockedskill off, new session"));
    assert!(r.log.iter().any(|l| l == "GET /api/skill/pdf"), "the opened skill is loaded: {:?}", r.log);
    let full = r.texts().join("\n");
    assert!(full.contains("Make PDFs") && (full.contains("SKILL.md") || full.contains("Use the printer")), "skill body missing: {:?}", r.texts());
}

#[test]
fn skills_open_location_reveals_the_selected_skill() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.4,"type":"type","text":"/skills"},{"t":1.9,"type":"key","name":"Enter"},{"t":2.5,"type":"tap","key":"entry-pdf"},{"t":3.1,"type":"tap","key":"open-location"}]"#;
    let r = run_client("skills-open-location", Some("s1"), Some(script), "3.8");
    let button = value_with_key(&r, "open-location").expect("Open location button");
    assert_eq!(button["label"].as_str(), Some("Open location"));
    assert!(r.log.iter().any(|l| l == "POST /api/skill/pdf/reveal?project=p1"), "reveal request missing: {:?}", r.log);
}

#[test]
fn skills_switches_pdf_off_with_cores_revision() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.4,"type":"type","text":"/skills"},{"t":1.9,"type":"key","name":"Enter"},{"t":2.5,"type":"tap","key":"sw:skill:pdf"}]"#;
    let r = run_client("skills-toggle", Some("s1"), Some(script), "3.4");
    let body = r.body_after("PATCH /api/session/s1 ").expect("PATCH body");
    let body: Value = serde_json::from_str(body).unwrap();
    assert_eq!(body, json!({"disabled_tools":["skill:pdf"],"expected_revision":7}));
    let pdf_switch = value_with_key(&r, "sw:skill:pdf").expect("pdf switch");
    assert_eq!(pdf_switch["label"].as_str(), Some("pdf off"), "the response row turns the switch off");
}

#[test]
fn a_locked_skill_says_it_is_for_a_new_session_and_sends_nothing() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.4,"type":"type","text":"/skills"},{"t":1.9,"type":"key","name":"Enter"},{"t":2.5,"type":"tap","key":"sw:skill:lockedskill"}]"#;
    let r = run_client("skills-locked", Some("s1"), Some(script), "3.2");
    assert!(!r.log.iter().any(|l| l.starts_with("PATCH /api/session/s1")), "a locked row sends no switch: {:?}", r.log);
    assert!(r.texts().iter().any(|t| t.contains("Available in a new session.")), "{:?}", r.texts());
}

#[test]
fn tools_and_mcp_switch_the_live_inventory() {
    let tools = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.4,"type":"type","text":"/tools"},{"t":1.9,"type":"key","name":"Enter"},{"t":2.5,"type":"tap","key":"sw:bash"}]"#;
    let r = run_client("tools-toggle", Some("s1"), Some(tools), "3.2");
    let body: Value = serde_json::from_str(r.body_after("PATCH /api/session/s1 ").expect("tools PATCH")).unwrap();
    assert_eq!(body, json!({"disabled_tools":["bash"],"expected_revision":7}));

    let mcp = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.4,"type":"type","text":"/mcp"},{"t":1.9,"type":"key","name":"Enter"},{"t":2.5,"type":"tap","key":"sw:mcp:git"}]"#;
    let r = run_client("mcp-toggle", Some("s1"), Some(mcp), "3.2");
    let body: Value = serde_json::from_str(r.body_after("PATCH /api/session/s1 ").expect("mcp PATCH")).unwrap();
    assert_eq!(body, json!({"disabled_tools":["mcp:git"],"expected_revision":7}));
}

#[test]
fn the_starting_context_card_lists_entries_and_the_worktree_line() {
    let script = r#"[{"t":1.2,"type":"tap","key":"ctx:skills"},{"t":2.0,"type":"tap","key":"entry-pdf"}]"#;
    let r = run_client("starting-card", Some("s1"), Some(script), "3.0");
    for want in ["System prompt", "AGENTS.md", "Tools", "Skills", "MCP", "⌥ feat/x · worktree entered", "pdf", "●"] {
        assert!(r.texts().contains(&want), "missing {want:?} in {:?}", r.texts());
    }
    assert!(r.log.iter().any(|l| l == "GET /api/skill/pdf"), "the card's skill row loads its body: {:?}", r.log);
    assert!(!r.log.iter().any(|l| l.starts_with("PATCH /api/session/s1")), "the fixed header only shows state: {:?}", r.log);
}

#[test]
fn learn_checklist_lists_found_skills_with_installed_flags_and_default_selection() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.4,"type":"type","text":"/learn owner/repo"},{"t":2.0,"type":"key","name":"Enter"},{"t":2.6,"type":"tap","key":"learn-scope-project"}]"#;
    let r = run_client("learn-checklist-open", Some("s1"), Some(script), "3.4");
    assert!(r.keyed("learn-checklist") || r.texts().contains(&"Choose skills to install"), "{:?}", r.texts());
    for want in ["alpha", "Beta skill", "installed", "1 new, 0 will be replaced"] {
        assert!(r.texts().contains(&want), "missing {want:?} in {:?}", r.texts());
    }
}

#[test]
fn learn_shows_the_checklist_and_installs_the_selected_skills() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.4,"type":"type","text":"/learn owner/repo"},{"t":2.0,"type":"key","name":"Enter"},{"t":2.6,"type":"tap","key":"learn-scope-project"},{"t":3.4,"type":"tap","key":"learn-install"}]"#;
    let r = run_client("learn-checklist", Some("s1"), Some(script), "4.4");
    assert!(r.body_after("POST /api/skill/preview ").is_some(), "no preview: {:?}", r.log);
    let preview: Value = serde_json::from_str(r.body_after("POST /api/skill/preview ").unwrap()).unwrap();
    assert_eq!(preview, json!({"source":"owner/repo","scope":"project","project":"p1"}));
    let body: Value = serde_json::from_str(r.body_after("POST /api/skill/install ").expect("install request")).unwrap();
    assert_eq!(body, json!({"fetch_id":"f1","skills":["alpha"],"scope":"project","project":"p1","overwrite":false,"session":"s1"}));
    assert!(r.texts().iter().any(|t| t == &"Learned alpha for this project. Available in new sessions."), "{:?}", r.texts());
}

#[test]
fn learn_installs_a_direct_hit_without_a_checklist() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.4,"type":"type","text":"/learn direct"},{"t":2.0,"type":"key","name":"Enter"},{"t":2.6,"type":"tap","key":"learn-scope-global"}]"#;
    let r = run_client("learn-direct", Some("s1"), Some(script), "3.8");
    let body: Value = serde_json::from_str(r.body_after("POST /api/skill/install ").expect("install request")).unwrap();
    assert_eq!(body, json!({"fetch_id":"f2","skills":["solo"],"scope":"global","project":"p1","overwrite":false,"session":"s1"}));
    assert!(!r.keyed("learn-checklist"), "a direct hit skips the checklist");
    assert!(r.texts().iter().any(|t| t == &"Learned solo for every project. Available in new sessions."), "{:?}", r.texts());
}

#[test]
fn learn_reports_a_preview_failure() {
    let script = r#"[{"t":1.2,"type":"tap","key":"composer"},{"t":1.4,"type":"type","text":"/learn bad"},{"t":2.0,"type":"key","name":"Enter"},{"t":2.6,"type":"tap","key":"learn-scope-project"}]"#;
    let r = run_client("learn-bad", Some("s1"), Some(script), "3.4");
    assert!(!r.keyed("learn-checklist") && !r.keyed("learn-loading"), "the failed preview closes: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| t.contains("no such repository")), "{:?}", r.texts());
}

#[test]
fn the_mcp_settings_page_has_the_empty_state_guidance() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Settings"},{"t":2.0,"type":"tap","key":"mcp"}]"#;
    let r = run_client("mcp-empty", Some("s1"), Some(script), "3.0");
    assert!(r.texts().iter().any(|t| t.contains("No MCP servers yet. A remote one needs only its address; local ones are added with `nexus config import-mcp`.")), "{:?}", r.texts());
}
