//! General is the fixed first rail tile: the Manager dropdown's View all sessions and a diamond on the rail
//! list Manager episodes and WhatsApp chats, while project files, Git and terminals stay unavailable.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering}};
use std::thread;

use serde_json::{Value, json};

const GENERAL: &str = "general";
static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);
static RUN_LOCK: Mutex<()> = Mutex::new(());

fn project_session(id: &str, project: &str) -> Value {
    json!({"id":id,"project_id":project,"title":format!("Project work {project}"),"agent":"build","model":"m/one","effort":"high","status":"idle",
        "revision":3,"created":1.0,"updated":1.0,"archived":false,"tools":[],"disabled_tools":[]})
}

fn manager_session(busy: bool) -> Value {
    json!({"id":"m1","project_id":null,"kind":"manager","title":"Manager episode one","agent":"build","model":"m/one","effort":"high",
        "status":if busy { "busy" } else { "idle" },"revision":2,"created":2.0,"updated":2.0,"last_user":2.0,"archived":false,"tools":[],"disabled_tools":[]})
}

fn chat_session(busy: bool) -> Value {
    json!({"id":"c1","project_id":null,"kind":"chat","title":"Asha","agent":"build","model":"m/one","effort":"high",
        "status":if busy { "busy" } else { "idle" },"revision":1,"created":3.0,"updated":3.0,"last_user":3.0,"archived":false,"tools":[],"disabled_tools":[]})
}

#[derive(Clone)]
struct Fixture {
    projects: Vec<&'static str>,
    sessions: bool,
    chats: bool,
    refuse_chats: bool,
    running_chat: bool,
    manager_busy: bool,
    agents: bool,
    broken_agent: bool,
    choice_status: u16,
    live_agents: bool,
    agent_loads: Arc<AtomicUsize>,
    last_message: bool,
    /// Annie writes her memory after it was read, so the first save meets a conflict.
    memory_changes: bool,
    memory_saves: Arc<AtomicUsize>,
    create_status: u16,
}

impl Fixture {
    fn projects(names: &[&'static str]) -> Self {
        Fixture { projects: names.to_vec(), sessions: true, chats: false, refuse_chats: false, running_chat: false, manager_busy: false,
            agents: false, broken_agent: false, choice_status: 0, live_agents: false, agent_loads: Arc::new(AtomicUsize::new(0)), last_message: false,
            memory_changes: false, memory_saves: Arc::new(AtomicUsize::new(0)), create_status: 201 }
    }
    fn with_chats(mut self) -> Self { self.chats = true; self }
    fn refusing_chats(mut self) -> Self { self.chats = false; self.refuse_chats = true; self }
    fn empty_sessions(mut self) -> Self { self.sessions = false; self.chats = false; self }
    fn running(mut self) -> Self { self.running_chat = true; self }
    fn manager_busy(mut self) -> Self { self.manager_busy = true; self }
    fn with_agents(mut self) -> Self { self.agents = true; self }
    fn with_broken_agent(mut self) -> Self { self.agents = true; self.broken_agent = true; self }
    fn refusing_choice(mut self, status: u16) -> Self { self.choice_status = status; self }
    fn with_live_agents(mut self) -> Self { self.agents = true; self.live_agents = true; self }
    fn with_changing_memory(mut self) -> Self { self.agents = true; self.memory_changes = true; self }
    fn refusing_create(mut self) -> Self { self.agents = true; self.create_status = 409; self }
    fn with_last_message(mut self) -> Self { self.agents = true; self.last_message = true; self }
}

fn annie_session(id: &str, busy: bool) -> Value {
    json!({"id":id,"project_id":null,"kind":"manager","general_agent":"annie","title":"Annie","agent":"build","model":"m/one","effort":"high",
        "status":if busy { "busy" } else { "idle" },"revision":2,"created":2.0,"updated":2.0,"last_user":2.0,"archived":false,"tools":[],"disabled_tools":[]})
}

fn manager_session_for(id: &str, fixture: &Fixture) -> Value {
    let mut session = if id == "m1" { manager_session(fixture.manager_busy) } else { annie_session(id, false) };
    if fixture.agents { session["general_agent"] = json!(if id == "m1" { "nex" } else { "annie" }); }
    if fixture.last_message && id == "m2" {
        session["last_user_message"] = json!(ANNIE_INPUT);
    }
    session
}

fn meta_for(id: &str, fixture: &Fixture) -> Option<Value> {
    match id {
        "s1" if fixture.projects.contains(&"p1") => Some(project_session("s1", "p1")),
        "s2" if fixture.projects.contains(&"p2") => Some(project_session("s2", "p2")),
        "m1" => Some(manager_session_for("m1", fixture)),
        "m2" | "new-annie" | "new-nex" if fixture.agents => Some(manager_session_for(id, fixture)),
        "c1" if fixture.chats && !fixture.refuse_chats => Some(chat_session(fixture.running_chat)),
        _ => None,
    }
}

const ANNIE_INPUT: &str = "<soul>\nYou are Annie: warm, sassy and quick.\n</soul>\n<user_view>\nThe user is looking at General.\n</user_view>\n<user_said source=\"typed\">\nWhat's on today?\n</user_said>";
const ANNIE_ASKED: &str = "<soul>\nYou are Annie: warm, sassy and quick.\n</soul>\n<user_said source=\"forwarded\">\nwhere are my keys?\n</user_said>\n<asked_by agent=\"knuth\">\nKnuth wrote this for the user. Do what serves the user's words above.\nfind the keys\n</asked_by>";

fn open_body(session: Value) -> String {
    let id = session["id"].as_str().unwrap_or_default();
    if id == "m2" {
        return serde_json::to_string(&json!({"session": session,
            "messages":[
                {"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":ANNIE_INPUT}]},
                {"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[{"type":"text","text":"Here is your day: tea and a walk."}]},
                {"id":"u2","seq":3,"role":"user","created":4.0,"parts":[{"type":"text","text":ANNIE_ASKED}]},
                {"id":"a2","seq":4,"role":"assistant","created":5.0,"parts":[{"type":"text","text":"Knuth says they are on the kitchen table."}]}
            ],
            "messages_more":false,"turns":[],"starting":null})).unwrap();
    }
    if id.starts_with("new-") {
        return serde_json::to_string(&json!({"session": session, "messages":[], "messages_more":false, "turns":[], "starting":null})).unwrap();
    }
    let text = match id {
        "s1" | "s2" => "Project timeline text",
        "m1" => "Plan the release",
        "c1" => "WhatsApp chat timeline text",
        _ => "Session text",
    };
    serde_json::to_string(&json!({"session": session,
        "messages":[{"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":text}]}],
        "messages_more":false,"turns":[],"starting":null})).unwrap()
}

fn answer(mut stream: TcpStream, fixture: Fixture, log: Arc<Mutex<Vec<String>>>) {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = stream.read(&mut buf).unwrap_or(0);
        if n == 0 { break; }
        raw.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&raw).to_string();
        if let Some(head) = text.split_once("\r\n\r\n") {
            let len = head.0.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
            if head.1.len() >= len { break; }
        }
    }
    let request = String::from_utf8_lossy(&raw).to_string();
    let line = request.lines().next().unwrap_or_default().to_owned();
    let method = line.split_whitespace().next().unwrap_or_default().to_owned();
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let req_body = request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    if req_body.is_empty() { log.lock().unwrap().push(format!("{method} {path}")); }
    else { log.lock().unwrap().push(format!("{method} {path} {req_body}")); }
    let path_only = path.split('?').next().unwrap_or(&path);
    if path_only.ends_with("/character") || path_only.ends_with("/memory") {
        let memory = path_only.ends_with("/memory");
        let (text, applies) = if memory { ("Likes tea", "next_episode") } else { ("You are warm.", "next_conversation") };
        let sent = serde_json::from_str::<Value>(req_body).unwrap_or(Value::Null);
        let (status, body) = if method == "GET" {
            ("200 OK", json!({"text": text, "revision": "r1", "limit": 8000, "applies": applies}))
        } else if memory && fixture.memory_changes && fixture.memory_saves.fetch_add(1, Ordering::SeqCst) == 0 {
            ("409 Conflict", json!({"error": "conflict", "text": "Likes coffee", "revision": "r2"}))
        } else {
            ("200 OK", json!({"text": sent["text"], "revision": "r3", "limit": 8000, "applies": applies}))
        };
        let body = body.to_string();
        let _ = write!(stream, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        return;
    }
    if method == "POST" && path_only == "/api/general/agents" {
        let (status, body) = if fixture.create_status == 201 { ("201 Created", req_body.to_owned()) }
            else { ("409 Conflict", json!({"error": "general agent \"chef\" already exists", "code": "agent_exists"}).to_string()) };
        let _ = write!(stream, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        return;
    }
    if method != "GET" {
        if path_only.starts_with("/api/general/agents/") && path_only.ends_with("/session") {
            let id = path_only.trim_start_matches("/api/general/agents/").trim_end_matches("/session");
            if fixture.choice_status != 0 {
                let (status, body) = if fixture.choice_status == 404 {
                    ("404 Not Found", r#"{"error":"unknown general agent \"annie\""}"#.to_owned())
                } else {
                    ("409 Conflict", r#"{"error":"a turn is running for this agent","code":"agent_busy"}"#.to_owned())
                };
                let _ = write!(stream, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                return;
            }
            let new = req_body.contains("\"new\":true") || req_body.contains("\"new\": true");
            let sid = if new { format!("new-{id}") } else if id == "annie" { "m2".to_owned() } else { "m1".to_owned() };
            let session = manager_session_for(&sid, &fixture);
            let body = serde_json::to_string(&session).unwrap();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
            return;
        }
        let meta = if path_only == "/api/terminal" {
            serde_json::to_string(&json!({"id":"t2","name":"General shell","status":"running","project_id":"p1","workspace":"/tmp/nexus-rune-general/p1","created":1.0,"rows":24,"cols":80})).unwrap()
        } else { "{}".to_owned() };
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", meta.len(), meta);
        return;
    }
    if path_only == "/api/session" && path.contains("kind=chat") {
        if fixture.refuse_chats {
            let body = r#"{"error":{"message":"kind must be 'user' or 'manager'"}}"#;
            let _ = write!(stream, "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
        } else {
            let body = serde_json::to_string(&if fixture.chats { vec![chat_session(fixture.running_chat)] } else { vec![] }).unwrap();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
        }
        return;
    }
    if path_only == "/api/event" {
        if fixture.live_agents {
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-general\"}\n\n");
            let _ = stream.flush();
            std::thread::sleep(std::time::Duration::from_millis(800));
            let e1 = json!({"seq":10,"time":2.0,"type":"general.agents","session_id":null,"data":{},"id":10});
            let _ = write!(stream, "event: general.agents\ndata: {e1}\n\n");
            let e2 = json!({"seq":11,"time":2.1,"type":"general.agent","session_id":null,"data":{"id":"annie","running":true,"session_id":"m2"},"id":11});
            let _ = write!(stream, "event: general.agent\ndata: {e2}\n\n");
            let _ = stream.flush();
            std::thread::sleep(std::time::Duration::from_millis(2500));
            return;
        }
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-general\"}\n\n");
        return;
    }
    let body: String = if path_only == "/api/info" {
        r#"{"pid":4242,"home":"/tmp/nexus-rune-general/home","version":"0.10.0","api_version":{"major":1,"minor":7}}"#.into()
    } else if path_only == "/api/snapshot" {
        let projects: Vec<Value> = fixture.projects.iter().enumerate().map(|(pos, id)| json!({
            "id": id, "name": if *id == "p1" { "alpha" } else { "beta" },
            "path": format!("/tmp/nexus-rune-general/{id}"), "position": pos, "status": "current", "created": 1.0
        })).collect();
        let mut sessions = Vec::new();
        if fixture.sessions {
            for (i, id) in fixture.projects.iter().enumerate() { sessions.push(project_session(&format!("s{}", i + 1), id)); }
            sessions.push(manager_session_for("m1", &fixture));
            if fixture.agents { sessions.push(manager_session_for("m2", &fixture)); }
        }
        serde_json::to_string(&json!({
            "watermark":{"generation":"log_general","head":1,"head_cursor":"log_general:1","floor":0},
            "projects": projects, "sessions": sessions, "running":[], "approvals":[], "questions":[]
        })).unwrap()
    } else if path_only == "/api/model" {
        r#"{"models":[{"ref":"m/one","name":"One","context":200000,"efforts":["low","high"]}]}"#.into()
    } else if path_only == "/api/config" {
        r#"{"values":{},"revision":"rev1"}"#.into()
    } else if path_only == "/api/manager" {
        r#"{"enabled":true,"call":null}"#.into()
    } else if path_only == "/api/ticket" {
        let only = path.split("project=").nth(1).map(|p| p.split('&').next().unwrap_or(p));
        let tickets: Vec<Value> = fixture.projects.iter().enumerate().filter(|(_, p)| only.map_or(true, |want| want == **p)).map(|(i, p)| json!({
            "id": format!("{}-1", p.to_uppercase()), "title": format!("Ticket for {p}"), "project_id": p, "project_name": p,
            "status": "todo", "needs_you": null, "now": null, "checks": {"done": 0, "total": 0},
            "session": null, "sessions": [], "worktree": null, "branch": null, "plan": null,
            "agent": null, "model": null, "effort": null, "run_in": null, "error": null,
            "created": 10.0 - i as f64, "updated": 10.0, "revision": 1
        })).collect();
        serde_json::to_string(&json!({"tickets": tickets})).unwrap()
    } else if path_only == "/api/general/agents" {
        if fixture.agents {
            let loads = fixture.agent_loads.fetch_add(1, Ordering::SeqCst);
            let mut agents = vec![
                json!({"id":"nex","name":"Nex","description":"Coding sessions and everything on the computer","model":null,"effort":null,"color":"#c96442",
                    "toolboxes":["sessions","computer"],"builtin":true,"customized":false,"path":"/tmp/general/nex/agent.md","running":false,"session_id":"m1"}),
                json!({"id":"annie","name":"Annie","description":"Everyday things: where you are, cabs, food, meetings","model":"m/one","effort":"high","color":"#5e81ac",
                    "toolboxes":["web","location"],"builtin":true,"customized":false,"path":"/tmp/general/annie/agent.md","running":false,"session_id":"m2"}),
                json!({"id":"knuth","name":"Knuth","description":"WhatsApp: your chats and your groups","model":"m/one","effort":"high","color":"#a3be8c",
                    "toolboxes":["web","whatsapp"],"builtin":true,"customized":false,"path":"/tmp/general/knuth/agent.md","running":false,"session_id":"c1"}),
            ];
            if fixture.live_agents && loads >= 1 {
                agents.push(json!({"id":"zed","name":"Zed","description":"Added on disk while General was open","model":"m/one","effort":"high",
                    "toolboxes":["web"],"builtin":false,"customized":true,"path":"/tmp/general/zed/agent.md","running":false,"session_id":null}));
            }
            let mut problems = Vec::new();
            if fixture.broken_agent { problems.push(json!({"id":"qa","path":"/tmp/general/qa/agent.md","error":"body is missing"})); }
            serde_json::to_string(&json!({"agents":agents,"problems":problems,"toolboxes":[]})).unwrap()
        } else { String::new() }
    } else if path_only.starts_with("/api/project/") && path_only.ends_with("/worktrees") {
        r#"{"worktrees":[]}"#.into()
    } else if path_only.starts_with("/api/session/") && path_only.ends_with("/open") {
        let id = path_only.trim_start_matches("/api/session/").trim_end_matches("/open");
        match meta_for(id, &fixture) {
            Some(session) => open_body(session),
            None => String::new(),
        }
    } else if path_only == "/api/terminal" {
        let live: Vec<Value> = fixture.projects.iter().map(|p| json!({
            "id": format!("t-{p}"), "name": format!("{p} shell"), "status":"running", "project_id": p,
            "workspace": format!("/tmp/nexus-rune-general/{p}"), "created":1.0, "rows":24, "cols":80
        })).collect();
        serde_json::to_string(&live).unwrap()
    } else if path_only == "/api/terminal/tGeneral/stream" {
        "{}".into()
    } else if path_only.starts_with("/api/project/") && path_only.ends_with("/files") {
        r#"{"entries":[{"name":"PROJECT_ONLY.txt","kind":"file"}]}"#.into()
    } else if path_only.starts_with("/api/project/") && path_only.ends_with("/git") {
        r#"{"head":{"branch":"main","sha":"abc"},"branches":[{"name":"main","local":true,"current":true}],"changes":[{"path":"PROJECT_ONLY_GIT.txt","status":"M","staged":false,"unstaged":true}],"push_upstream":null}"#.into()
    } else if path_only.starts_with("/api/project/") && path_only.ends_with("/git/log") {
        r#"{"commits":[]}"#.into()
    } else if path_only.starts_with("/api/project/") && path_only.ends_with("/git/stash") {
        r#"{"stashes":[]}"#.into()
    } else if path_only == "/api/services" || path_only == "/api/browser" {
        "{}".into()
    } else { String::new() };
    if body.is_empty() {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    } else {
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
    }
}

struct Run {
    elements: Vec<Value>,
    requests: Vec<String>,
}

impl Run {
    fn keyed(&self, key: &str) -> Option<&Value> { self.elements.iter().find(|e| e["key"].as_str() == Some(key)) }
    fn has_key(&self, key: &str) -> bool { self.keyed(key).is_some() }
    fn has_text(&self, text: &str) -> bool { self.elements.iter().any(|e| e["text"].as_str() == Some(text)) }
    fn text_at(&self, key: &str) -> String {
        self.keyed(key).and_then(|e| e["text"].as_str()).unwrap_or_default().to_owned()
    }
    fn rect(&self, key: &str) -> [f64; 4] {
        let e = self.keyed(key).unwrap_or_else(|| panic!("missing element {key}"));
        let r = e["rect"].as_array().expect("rect");
        [r[0].as_f64().unwrap(), r[1].as_f64().unwrap(), r[2].as_f64().unwrap(), r[3].as_f64().unwrap()]
    }
    fn centre(&self, key: &str) -> (f64, f64) {
        let r = self.rect(key);
        (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0)
    }
    fn moved(&self) -> bool { self.requests.iter().any(|r| r.starts_with("POST ") && r.contains("/move")) }
    fn help_at(&self, key: &str) -> Option<&str> { self.keyed(key).and_then(|e| e["help"].as_str()) }
    fn composer_focused(&self) -> bool {
        self.elements.iter().any(|e| e["focused"] == true
            && e["path"].as_str().is_some_and(|p| p.ends_with("/composer/scroll/input") || p == "composer/input"))
    }
    fn texts(&self) -> Vec<&str> { self.elements.iter().filter_map(|e| e["text"].as_str()).collect() }
    fn general_selected(&self) -> bool {
        self.keyed(GENERAL).is_some_and(|e| e["itemSelected"].as_bool().unwrap_or(false))
    }
}

fn run_in(dir: &std::path::Path, name: &str, script: &str, fixture: Fixture, session: Option<&str>, at: &str) -> Run {
    let _guard = RUN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let log2 = log.clone();
    thread::spawn(move || for conn in listener.incoming().flatten() { let f = fixture.clone(); let l = log2.clone(); thread::spawn(move || answer(conn, f, l)); });
    std::fs::create_dir_all(dir).expect("dir");
    let (tree, snap, file) = (dir.join(format!("{name}-tree.json")), dir.join(format!("{name}-shot.png")), dir.join(format!("{name}-script.json")));
    std::fs::write(&file, script).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
    cmd.args(["--realtime", "--at", at, "--size", "1200x800", "--snap"]).arg(&snap).arg("--tree").arg(&tree).arg("--script").arg(&file)
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", dir);
    if let Some(id) = session { cmd.env("NEXUS_RUNE_SESSION", id); }
    let output = cmd.output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
    let value: Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).expect("tree is JSON");
    let elements = value["elements"].as_array().expect("elements").clone();
    Run { elements, requests: log.lock().unwrap().clone() }
}

fn run_in_fresh(name: &str, script: &str, fixture: Fixture, session: Option<&str>, at: &str) -> Run {
    let n = NEXT_DIR.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("nexus-rune-general-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let run = run_in(&dir, name, script, fixture, session, at);
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(dir.join(format!("{name}-shot.png")), std::path::Path::new(&keep).join(format!("general-{name}.png")));
    }
    let _ = std::fs::remove_dir_all(&dir);
    run
}

fn run(name: &str, script: &str, fixture: Fixture) -> Run {
    let session = (fixture.projects.contains(&"p1") && fixture.sessions).then_some("s1");
    run_in_fresh(name, script, fixture, session, "3.0")
}

#[test]
fn view_all_sessions_in_the_manager_dropdown_list_general_and_the_rail_puts_general_first() {
    let rail = run("rail", "[]", Fixture::projects(&["p1"]).with_chats());
    assert!(rail.has_key(GENERAL) && rail.has_key("p1"), "the rail has General and its projects: {:?}",
        rail.elements.iter().filter_map(|e| e["key"].as_str()).collect::<Vec<_>>());
    assert!(rail.rect(GENERAL)[1] < rail.rect("p1")[1], "General is the first tile");
    assert!(rail.has_key("rail-general-sep"), "a thin separator follows the diamond");
    let els = run("list", r#"[{"t":1.2,"type":"secondary-click","key":"manager"},{"t":1.6,"type":"tap","key":"manager-menu-all-sessions"}]"#, Fixture::projects(&["p1"]).with_chats());
    assert!(!els.has_key("manager-dropdown"), "the dropdown closes");
    assert!(els.has_text("Manager episode one"));
    assert!(els.has_key("m1") && els.text_at("row-agent-m1") == "Manager", "the Manager session is listed with its agent name");
    assert!(els.has_key("c1") && els.text_at("row-agent-c1") == "WhatsApp", "the WhatsApp chat is listed with its own agent name");
    assert!(els.has_text("Asha"));
    assert!(!els.has_key("general-head") && !els.has_key("new") && els.has_key("new-conversation"),
        "General lists sessions without the General heading or New conversation row, with a quiet plus beside Search");
}

#[test]
fn general_is_the_diamond_first_tile_even_with_no_projects() {
    let fixture = Fixture { projects: vec![], sessions: true, chats: true, refuse_chats: false, running_chat: false, manager_busy: false,
        agents: false, broken_agent: false, choice_status: 0, live_agents: false, agent_loads: Arc::new(AtomicUsize::new(0)), last_message: false,
            memory_changes: false, memory_saves: Arc::new(AtomicUsize::new(0)), create_status: 201 };
    let run = run_in_fresh("no-projects", "[]", fixture.clone(), None, "3.0");
    assert!(run.has_key(GENERAL) && !run.has_key("p1"), "General stays when there are no projects");
    let selected = run_in_fresh("no-projects-general", r#"[{"t":1.4,"type":"tap","key":"general"}]"#, fixture, None, "3.0");
    assert!(selected.general_selected() && !selected.has_key("general-head"),
        "clicking the diamond lists General sessions without a heading");
    assert!(selected.has_key("m1") && selected.has_key("c1"), "with no projects General still lists Manager and WhatsApp");
}

#[test]
fn general_tile_has_no_hover_card_and_keeps_its_label() {
    let fixture = Fixture::projects(&["p1"]).with_chats().running().manager_busy();
    let hovered = run("hover", r#"[{"t":1.2,"type":"move","key":"general"}]"#, fixture);
    assert!(!hovered.has_key("rail-popup-general"), "hovering General opens no tooltip");
    assert!(!hovered.elements.iter().any(|e| e["label"].as_str() == Some("General details")), "no General details tooltip");
    let tile = hovered.keyed(GENERAL).expect("General tile");
    let label = tile["label"].as_str().unwrap_or_default();
    assert!(label.contains("General") && label.contains("2 running"), "the accessible label keeps the counts: {label:?}");
    let counts = hovered.elements.iter().filter(|e| e["text"].as_str() == Some("2")).count();
    assert!(counts > 0, "the running corner count is drawn on the General tile");
    let key = run("hover-key", r#"[{"t":1.4,"type":"tap","key":"p1"},{"t":1.8,"type":"key","name":"Up"}]"#, Fixture::projects(&["p1"]).with_chats());
    assert!(!key.has_key("rail-popup-general"), "keyboard focus on General opens no tooltip either");
}

#[test]
fn general_is_immovable_has_no_context_menu_and_refuses_drops_before_it() {
    let fixture = Fixture::projects(&["p1", "p2"]).with_chats();
    let baseline = run("drag-base", "[]", fixture.clone());
    let (gx, gy) = baseline.centre(GENERAL);
    let (p1x, p1y) = baseline.centre("p1");
    let (p2x, p2y) = baseline.centre("p2");
    let onto_general = format!(r#"[{{"t":1.8,"type":"drag","x":{p2x},"y":{p2y},"dx":{},"dy":{},"dur":0.4}}]"#, gx - p2x, gy - p2y);
    let from_general = format!(r#"[{{"t":1.8,"type":"drag","x":{gx},"y":{gy},"dx":{},"dy":{},"dur":0.4}}]"#, p1x - gx, p1y - gy);
    for (name, script) in [("drop-before", onto_general), ("drag-general", from_general)] {
        let after = run(name, &script, fixture.clone());
        assert!(!after.moved(), "{name}: no project move request may be sent: {:?}", after.requests);
        assert!(after.requests.iter().all(|r| !r.contains("/api/project/general")), "{name}: General is never sent as a project");
        assert!(after.rect("p1")[1] < after.rect("p2")[1], "{name}: the project order is unchanged");
    }
    let menu = run("general-menu", r#"[{"t":1.4,"type":"secondary-click","key":"general"}]"#, fixture);
    assert!(!menu.has_key("row-menu"), "General has no project context menu");
}

#[test]
fn keyboard_moves_through_general_and_projects_and_enter_opens_general() {
    let fixture = Fixture::projects(&["p1"]).with_chats();
    let down = run("key-down", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.8,"type":"key","name":"Down"}]"#, fixture.clone());
    assert!(down.general_selected(), "moving focus with Down does not activate a project");
    assert!(!down.has_key("general-head"), "General has no list heading");
    assert!(down.has_key("rail-popup-p1"), "Down moves from General to the first project: {:?}", down.elements.iter().filter_map(|e| e["key"].as_str()).collect::<Vec<_>>());
    let up = run("key-up", r#"[{"t":1.4,"type":"tap","key":"p1"},{"t":1.8,"type":"key","name":"Up"}]"#, fixture.clone());
    assert!(!up.has_key("rail-popup-general"), "Up from the first project moves to General, which has no tooltip");
    let enter = run("key-enter", r#"[{"t":1.4,"type":"tap","key":"p1"},{"t":1.8,"type":"key","name":"Up"},{"t":2.2,"type":"key","name":"Enter"}]"#, fixture.clone());
    assert!(enter.general_selected() && !enter.has_key("general-head"), "Enter on focused General lists all General sessions");
    assert!(enter.has_key("m1") && enter.has_key("c1"));
    let back = run("key-back", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.8,"type":"key","name":"Down"},{"t":2.2,"type":"key","name":"Enter"}]"#, fixture);
    assert!(!back.general_selected() && back.has_key("new"), "Enter on the project tile leaves General for that project");
}

#[test]
fn general_selection_is_active_and_picking_a_project_restores_its_layout() {
    let fixture = Fixture::projects(&["p1"]).with_chats();
    let general = run("selected", r#"[{"t":1.4,"type":"tap","key":"general"}]"#, fixture.clone());
    assert!(general.general_selected() && !general.has_key("general-head"), "General is active without a heading");
    let styles = general.keyed(GENERAL).unwrap();
    assert_eq!(styles["itemSelected"], true, "the General tile is shown selected while active: {styles}");
    assert!(!general.keyed("p1").unwrap()["itemSelected"].as_bool().unwrap_or(false), "the project is not selected while General is active");
    let chat = run("chat-layout", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.8,"type":"tap","key":"c1"}]"#, fixture.clone());
    assert!(chat.general_selected() && chat.has_text("WhatsApp chat timeline text"));
    let project = run("leave-general", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.8,"type":"tap","key":"c1"},{"t":2.4,"type":"tap","key":"p1"}]"#, fixture.clone());
    assert!(!project.general_selected() && project.has_key("new"), "picking the project leaves General");
    assert!(!project.keyed(GENERAL).unwrap()["itemSelected"].as_bool().unwrap_or(false), "General is not selected while a project is active");
    assert_eq!(project.keyed("p1").unwrap()["itemSelected"], true, "the picked project is selected");
    assert!(project.has_text("Project timeline text"), "the project's own layout and session return");
    assert!(!project.has_text("WhatsApp chat timeline text"), "General's chat tab does not leak into the project layout");
    let again = run("return-general", r#"[{"t":1.2,"type":"tap","key":"general"},{"t":1.5,"type":"tap","key":"c1"},{"t":1.9,"type":"tap","key":"p1"},{"t":2.4,"type":"tap","key":"general"}]"#, fixture);
    assert!(again.general_selected() && again.has_text("WhatsApp chat timeline text"), "General keeps its own layout while a project keeps its own");
}

#[test]
fn general_is_remembered_after_restart() {
    let n = NEXT_DIR.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("nexus-rune-general-restore-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let fixture = Fixture::projects(&["p1"]).with_chats();
    let first = run_in(&dir, "restore-one", r#"[{"t":1.4,"type":"tap","key":"general"}]"#, fixture.clone(), Some("s1"), "3.0");
    assert!(first.general_selected() && !first.has_key("general-head"));
    let restored = run_in(&dir, "restore-two", "[]", fixture, None, "3.0");
    assert!(restored.general_selected() && !restored.has_key("new"), "General is restored as the last place");
    assert!(restored.has_key("m1") && restored.has_key("c1"), "restored General lists Manager and WhatsApp sessions");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn general_hides_previous_project_files_git_and_terminals() {
    let fixture = Fixture::projects(&["p1"]).with_chats();
    let files = run("files-project", r#"[{"t":1.4,"type":"tap","key":"Files"}]"#, fixture.clone());
    assert!(files.has_text("PROJECT_ONLY.txt"), "the project Files listing loads first");
    let files_general = run("files-general", r#"[{"t":1.4,"type":"tap","key":"Files"},{"t":1.9,"type":"tap","key":"general"},{"t":2.4,"type":"tap","key":"Files"}]"#, fixture.clone());
    assert!(files_general.has_text("General has no files"));
    assert!(!files_general.has_text("PROJECT_ONLY.txt"), "previous project files do not show under General");
    let git = run("git-project", r#"[{"t":1.4,"type":"tap","key":"Git"}]"#, fixture.clone());
    assert!(git.has_text("PROJECT_ONLY_GIT.txt"), "the project Git listing loads first: {:?}", git.elements.iter().filter_map(|e| e["text"].as_str()).collect::<Vec<_>>());
    let git_general = run("git-general", r#"[{"t":1.4,"type":"tap","key":"Git"},{"t":1.9,"type":"tap","key":"general"},{"t":2.4,"type":"tap","key":"Git"}]"#, fixture.clone());
    assert!(git_general.has_text("General has no git"));
    assert!(!git_general.has_text("PROJECT_ONLY_GIT.txt"), "previous project Git changes do not show under General");
    let terminal = run("term-general", r#"[{"t":1.2,"type":"key","name":"`","ctrl":true},{"t":2.0,"type":"tap","key":"general"},{"t":2.6,"type":"key","name":"`","ctrl":true}]"#, fixture);
    assert!(terminal.has_text("General has no terminal"), "General shows the unavailable terminal line: {:?}", terminal.elements.iter().filter_map(|e| e["text"].as_str()).collect::<Vec<_>>());
    assert!(!terminal.has_key("term-t-p1"), "the previous project's terminal is not shown under General");
}

#[test]
fn an_empty_session_list_says_nothing_unless_it_shows_archived_sessions() {
    let project = run("empty-project", "[]", Fixture::projects(&["p1"]).empty_sessions());
    let general = run("empty-general", r#"[{"t":1.2,"type":"secondary-click","key":"manager"},{"t":1.6,"type":"tap","key":"manager-menu-all-sessions"}]"#, Fixture::projects(&["p1"]).empty_sessions());
    for (els, head) in [(&project, "new"), (&general, "new-conversation")] {
        assert!(els.has_key(head) && els.has_key("show-archived"));
        assert!(!els.has_key("general-head"));
        assert!(!els.has_key("empty"));
        assert!(!els.has_text("No sessions yet") && !els.has_text("No Manager sessions yet"));
    }
    let archived = run("empty-archived", r#"[{"t":1.6,"type":"tap","key":"show-archived"}]"#, Fixture::projects(&["p1"]).empty_sessions());
    assert!(archived.has_text("No archived sessions"));
}

#[test]
fn a_manager_session_shows_its_timeline_and_a_real_composer() {
    let els = run("session", r#"[{"t":1.2,"type":"secondary-click","key":"manager"},{"t":1.6,"type":"tap","key":"manager-menu-all-sessions"},{"t":2.2,"type":"tap","key":"m1"}]"#, Fixture::projects(&["p1"]).with_chats());
    assert!(els.has_text("Plan the release"), "the ordinary timeline shows");
    assert!(els.has_key("composer") && !els.has_key("manager-note"), "a Manager session has a composer");
    assert!(els.has_text("Manager"), "labelled Manager");
}

#[test]
fn a_kind_chat_error_leaves_the_manager_list_working() {
    let els = run("chat-error", r#"[{"t":1.2,"type":"secondary-click","key":"manager"},{"t":1.6,"type":"tap","key":"manager-menu-all-sessions"}]"#, Fixture::projects(&["p1"]).refusing_chats());
    assert!(els.has_text("Manager episode one"));
    assert!(els.has_key("m1"), "the Manager session is listed");
    assert!(!els.has_key("whatsapp-head"), "no WhatsApp group when Core refuses kind=chat");
    assert!(!els.elements.iter().any(|e| e["text"].as_str().is_some_and(|t| t.contains("kind must be"))), "no error is shown: {:?}", els.elements);
}

#[test]
fn general_rows_show_the_agent_names_from_the_agents_list() {
    let els = run("agent-rows", r#"[{"t":1.4,"type":"tap","key":"general"}]"#, Fixture::projects(&["p1"]).with_chats().with_agents());
    assert_eq!(els.text_at("row-agent-m1"), "Nex", "the Nex conversation shows its agent's name");
    assert_eq!(els.text_at("row-agent-m2"), "Annie", "the Annie conversation shows its agent's name");
    assert_eq!(els.text_at("row-agent-c1"), "WhatsApp", "WhatsApp chats keep WhatsApp");
    assert!(els.has_key("new-conversation") && !els.has_key("general-head"), "General has the plus beside Search and no heading");
    assert_eq!(els.keyed("new-conversation").unwrap()["label"].as_str(), Some("New conversation"));
}

#[test]
fn new_conversation_picker_lists_usable_agents_skips_knuth_and_shows_broken_agents() {
    let fixture = Fixture::projects(&["p1"]).with_agents().with_broken_agent();
    let picker = run("picker-open", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"tap","key":"new-conversation"}]"#, fixture.clone());
    assert!(picker.has_key("agent-choice:nex"), "Nex can be chosen: {:?}", picker.texts());
    assert!(picker.has_key("agent-choice:annie"), "Annie can be chosen");
    assert!(picker.has_text("Nex") && picker.has_text("Coding sessions and everything on the computer"));
    assert!(picker.has_text("Annie") && picker.has_text("Everyday things: where you are, cabs, food, meetings"));
    assert!(!picker.has_key("agent-choice:knuth") && !picker.has_text("Knuth"), "Knuth only works on WhatsApp and is not offered");
    assert!(picker.has_key("agent-broken:qa"), "a broken agent is listed disabled with its error");
    assert!(picker.has_text("body is missing"), "the broken agent's error is shown: {:?}", picker.texts());
    assert_eq!(picker.keyed("agent-broken:qa").unwrap()["disabled"], true, "the broken row is disabled");
    let escaped = run("picker-esc", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"tap","key":"new-conversation"},{"t":2.4,"type":"key","name":"Escape"}]"#, fixture.clone());
    assert!(!escaped.has_key("agent-choice:nex"), "Escape closes the picker");
    let shortcut = run("picker-shortcut", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"key","name":"n","cmd":true}]"#, fixture);
    assert!(shortcut.has_key("agent-choice:nex") && shortcut.has_key("agent-broken:qa"),
        "the new-session shortcut opens the picker while General is active: {:?}", shortcut.texts());
}

#[test]
fn keyboard_chooses_an_agent_and_opens_a_new_conversation_with_the_composer_focused() {
    let fixture = Fixture::projects(&["p1"]).with_agents();
    let els = run("picker-key-enter", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"tap","key":"new-conversation"},{"t":2.4,"type":"key","name":"Down"},{"t":2.9,"type":"key","name":"Enter"}]"#, fixture.clone());
    assert!(els.requests.iter().any(|r| r.starts_with("POST /api/general/agents/annie/session") && r.contains("\"new\":true")),
        "the choice starts a new conversation: {:?}", els.requests);
    assert!(els.has_key("new-annie") || els.has_text("Annie"), "the chosen agent's conversation opens: {:?}", els.texts());
    assert_eq!(els.text_at("session-heading-name"), "Annie", "the conversation header reads the agent's name");
    assert!(els.composer_focused(), "the cursor starts in the composer: {:?}",
        els.elements.iter().filter(|e| e["focused"] == true).collect::<Vec<_>>());
    let clicked = run("picker-click", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"tap","key":"new-conversation"},{"t":2.5,"type":"tap","key":"agent-choice:annie"}]"#, fixture);
    assert!(clicked.requests.iter().any(|r| r.starts_with("POST /api/general/agents/annie/session") && r.contains("\"new\":true")));
    assert!(clicked.composer_focused(), "clicking a choice also puts the cursor in the composer");
}

#[test]
fn empty_general_lists_agents_and_a_click_opens_their_current_conversation() {
    let fixture = Fixture::projects(&["p1"]).with_agents();
    let els = run_in_fresh("empty-general-agents", r#"[{"t":1.4,"type":"tap","key":"general"}]"#, fixture.clone(), None, "2.6");
    assert!(els.has_key("general-agents-list"), "an empty General lists the agents: {:?}", els.texts());
    assert!(els.has_key("empty-agent:nex") && els.has_key("empty-agent:annie"));
    assert!(!els.has_key("empty-agent:knuth") && !els.has_text("Knuth"), "Knuth is left out");
    assert!(els.has_text("Everyday things: where you are, cabs, food, meetings"));
    let opened = run_in_fresh("empty-general-open", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":2.0,"type":"tap","key":"empty-agent:annie"}]"#, fixture, None, "3.2");
    assert!(opened.requests.iter().any(|r| r.starts_with("POST /api/general/agents/annie/session") && r.contains("\"new\":false")),
        "opening from the empty list asks for the current conversation: {:?}", opened.requests);
    assert_eq!(opened.text_at("session-heading-name"), "Annie");
    assert!(opened.has_text("What's on today?"), "the current conversation opens in the centre");
}

#[test]
fn annie_conversation_folds_context_and_labels_answers_and_asked_by_messages() {
    let fixture = Fixture::projects(&["p1"]).with_agents();
    let els = run("annie-conversation", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"tap","key":"m2"}]"#, fixture.clone());
    assert_eq!(els.text_at("session-heading-name"), "Annie", "the header shows the agent name");
    assert!(els.has_text("What's on today?"), "the user's words are the message: {:?}", els.texts());
    assert!(!els.has_text(ANNIE_INPUT), "the stored input is not shown raw");
    assert!(!els.has_text("You are Annie: warm, sassy and quick."), "the folded soul is not shown before opening Context");
    assert!(els.has_key("user-context-toggle:u1") && els.has_text("Context"), "one quiet Context line folds the blocks");
    assert!(!els.has_key("user-context:u1"), "Context starts folded");
    assert_eq!(els.text_at("user-via:u2"), "via Knuth", "an asked_by message names the asking agent");
    assert!(els.has_text("where are my keys?"));
    assert_eq!(els.text_at("chat-answer:a1:name"), "Annie", "the agent name stands above its answer");
    assert_eq!(els.text_at("chat-answer:a2:name"), "Annie");
    assert!(els.has_text("Here is your day: tea and a walk."));
    let open = run("annie-context-open", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"tap","key":"m2"},{"t":2.5,"type":"tap","key":"user-context-toggle:u1"}]"#, fixture);
    let expected = "<soul>\nYou are Annie: warm, sassy and quick.\n</soul>\n<user_view>\nThe user is looking at General.\n</user_view>";
    assert_eq!(open.text_at("user-context:u1"), expected, "Context opens complete and in order");
    assert_eq!(open.keyed("user-context-toggle:u1").unwrap()["label"].as_str(), Some("Hide context"));
    let asked_open = run("annie-asked-context", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"tap","key":"m2"},{"t":2.5,"type":"tap","key":"user-context-toggle:u2"}]"#, Fixture::projects(&["p1"]).with_agents());
    let expected_asked = "<soul>\nYou are Annie: warm, sassy and quick.\n</soul>\n<asked_by agent=\"knuth\">\nKnuth wrote this for the user. Do what serves the user's words above.\nfind the keys\n</asked_by>";
    assert_eq!(asked_open.text_at("user-context:u2"), expected_asked, "asked_by stays complete in the folded Context");
}

#[test]
fn a_refused_choice_shows_the_reason_from_core() {
    for (status, reason) in [(409, "a turn is running for this agent"), (404, "unknown general agent \"annie\"")] {
        let fixture = Fixture::projects(&["p1"]).with_agents().refusing_choice(status);
        let els = run(&format!("choice-{status}"), r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"tap","key":"new-conversation"},{"t":2.5,"type":"tap","key":"agent-choice:annie"}]"#, fixture);
        assert!(els.has_text(reason), "{status}: the reason is shown: {:?}", els.texts());
        assert!(!els.has_key("agent-choice:annie"), "{status}: the picker closes");
        assert!(!els.has_key("session-heading"), "{status}: no conversation opens");
    }
}

#[test]
fn an_older_core_keeps_general_exactly_as_it_was() {
    let fixture = Fixture::projects(&["p1"]).with_chats();
    let els = run_in_fresh("old-core", r#"[{"t":1.4,"type":"tap","key":"general"}]"#, fixture.clone(), None, "2.6");
    assert!(!els.has_key("general-head"), "General has no heading even on an older Core");
    assert!(els.has_key("new-conversation") && !els.has_key("new"), "General keeps the quiet plus beside Search");
    let plus = run_in_fresh("old-core-plus", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"tap","key":"new-conversation"}]"#, fixture.clone(), None, "2.8");
    assert!(!plus.has_key("general-picker"), "no picker when the Core has no agents route");
    assert!(!els.has_key("general-agents-list"), "the empty General stays the quiet diamond");
    assert!(!els.has_key("general-agents-list"));
    assert_eq!(els.text_at("row-agent-m1"), "Manager", "Manager sessions keep the Manager label");
    assert_eq!(els.text_at("row-agent-c1"), "WhatsApp");
    assert!(!els.has_text("Nex") && !els.has_text("Annie") && !els.has_text("Knuth"));
    let shortcut = run_in_fresh("old-core-new", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"key","name":"n","cmd":true}]"#, fixture, None, "2.8");
    assert!(!shortcut.has_key("agent-choice:nex"), "the shortcut takes the old new-session path");
    assert!(shortcut.has_key("composer"), "the old new-session view opens");
}

#[test]
fn live_general_events_reload_the_agents_list() {
    let fixture = Fixture::projects(&["p1"]).with_agents().with_live_agents();
    let els = run_in_fresh("live-agents", r#"[{"t":1.6,"type":"tap","key":"general"}]"#, fixture, None, "3.2");
    let loads = els.requests.iter().filter(|r| r.as_str() == "GET /api/general/agents").count();
    assert!(loads >= 2, "general.agents asks for the agent list again: {:?}", els.requests);
    assert!(els.has_key("empty-agent:zed") || els.has_key("agent-choice:zed"), "the reloaded agent appears: {:?}", els.texts());
    assert!(els.has_text("Zed"));
}

#[test]
fn board_tab_shows_all_projects_and_stays_pinned_across_general_and_projects() {
    let fixture = Fixture::projects(&["p1", "p2"]);
    let project = run("board-project", r#"[{"t":1.5,"type":"tap","key":"Board"}]"#, fixture.clone());
    assert!(project.has_key("board-card-P1-1") && project.has_key("board-card-P2-1"),
        "the board opens on all projects' tickets: {:?}", project.texts());
    assert!(project.requests.iter().any(|r| r.as_str() == "GET /api/ticket"), "the board loads the all-projects list: {:?}", project.requests);
    let general = run("board-general", r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":1.9,"type":"tap","key":"general"}]"#, fixture.clone());
    assert!(general.has_key("board-card-P1-1") && general.has_key("board-card-P2-1"),
        "General's board shows every project's tickets: {:?}", general.texts());
    assert!(general.has_key("board"), "Board is an ordinary tab in General");
    let back = run_in_fresh(
        "board-leave-general",
        r#"[{"t":1.4,"type":"tap","key":"Board"},{"t":1.9,"type":"tap","key":"general"},{"t":2.4,"type":"tap","key":"p1"},{"t":3.0,"type":"tap","key":"board"}]"#,
        fixture, Some("s1"), "4.0",
    );
    assert!(back.has_key("board-card-P1-1") && back.has_key("board-card-P2-1"),
        "switching to the project keeps the all-projects scope: {:?}", back.texts());
    assert!(!back.requests.iter().any(|r| r.as_str() == "GET /api/ticket?project=p1"), "the scope did not switch to the project: {:?}", back.requests);
    assert!(back.has_key("board") && back.has_key("s:s1"), "the project layout has Board first beside its session tab");
    assert!(back.rect("board")[0] < back.rect("s:s1")[0], "Board is the first tab in the project layout");
}

#[test]
fn composer_chips_name_general_agents_and_only_nex_keeps_setting_menus() {
    let fixture = Fixture::projects(&["p1"]).with_agents();
    let nex = run("chip-nex", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"tap","key":"m1"}]"#, fixture.clone());
    assert!(nex.has_text("Nex"), "Nex's conversation names Nex: {:?}", nex.texts());
    let nex_agent = run("chip-nex-agent", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"tap","key":"m1"},{"t":2.4,"type":"tap","key":"agent"}]"#, fixture.clone());
    assert!(!nex_agent.has_key("picker"), "the agent chip has no menu");
    let nex_model = run("chip-nex-model", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"tap","key":"m1"},{"t":2.4,"type":"tap","key":"model"}]"#, fixture.clone());
    assert!(nex_model.has_key("picker"), "Nex's model chip still opens the Manager model picker");
    let nex_set = run("chip-nex-set", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"tap","key":"m1"},{"t":2.4,"type":"tap","key":"model"},{"t":2.9,"type":"tap","key":"item-m/one"}]"#, fixture.clone());
    assert!(nex_set.requests.iter().any(|r| r.starts_with("PATCH /api/config") && r.contains("manager.model") && r.contains("m/one")),
        "choosing a model changes the Manager's setting: {:?}", nex_set.requests);
    let annie = run("chip-annie", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"tap","key":"m2"}]"#, fixture.clone());
    assert!(annie.has_text("Annie"), "Annie's conversation names Annie: {:?}", annie.texts());
    assert_eq!(annie.help_at("model"), Some("Set in Annie's agent.md"));
    assert_eq!(annie.help_at("effort"), Some("Set in Annie's agent.md"));
    assert!(!annie.has_text("⌄"), "no chip in Annie's conversation has an arrow");
    for key in ["agent", "model", "effort"] {
        let script = format!(r#"[{{"t":1.4,"type":"tap","key":"general"}},{{"t":1.9,"type":"tap","key":"m2"}},{{"t":2.4,"type":"tap","key":"{key}"}}]"#);
        let tapped = run(&format!("chip-annie-{key}"), &script, fixture.clone());
        assert!(!tapped.has_key("picker"), "Annie's {key} chip opens no menu");
    }
    let ordinary = run("chip-ordinary", r#"[{"t":1.6,"type":"tap","key":"agent"}]"#, fixture);
    assert!(ordinary.has_text("Build"), "an ordinary session keeps its agent name: {:?}", ordinary.texts());
    assert!(ordinary.has_key("picker"), "an ordinary session's agent chip keeps its menu");
    assert!(ordinary.has_text("⌄"), "an ordinary session keeps its arrows");
}

const NEW_AGENT: &str = r#"{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"tap","key":"new-conversation"},{"t":2.4,"type":"tap","key":"general-new-open"},
    {"t":2.9,"type":"type","text":"Chef"},{"t":3.5,"type":"tap","key":"general-new-description"},{"t":3.7,"type":"type","text":"Recipes"},
    {"t":4.3,"type":"tap","key":"general-new-character"},{"t":4.5,"type":"type","text":"You cook."}"#;

#[test]
fn a_new_agent_is_made_in_general_and_its_conversation_opens() {
    let fixture = Fixture::projects(&["p1"]).with_agents();
    let form = run_in_fresh("new-agent-form", &format!("[{NEW_AGENT}]"), fixture.clone(), Some("s1"), "5.4");
    assert!(!form.keyed("general-new-create").unwrap()["disabled"].as_bool().unwrap_or(false), "a full form can be created: {:?}", form.texts());
    let made = run_in_fresh("new-agent-made", &format!(r#"[{NEW_AGENT},{{"t":5.4,"type":"tap","key":"general-new-create"}}]"#), fixture, Some("s1"), "6.8");
    let post = made.requests.iter().find(|r| r.starts_with("POST /api/general/agents {")).expect("the agent is posted");
    let body: Value = serde_json::from_str(post.trim_start_matches("POST /api/general/agents ")).unwrap();
    assert_eq!(body, json!({"id": "chef", "name": "Chef", "description": "Recipes", "character": "You cook."}));
    assert!(made.requests.iter().any(|r| r.starts_with("POST /api/general/agents/chef/session") && r.contains("\"new\":true")), "{:?}", made.requests);
    assert!(!made.has_key("general-new-create"), "the dialog closes");
}

#[test]
fn a_refused_new_agent_keeps_the_form_and_says_why() {
    let els = run_in_fresh("new-agent-refused", &format!(r#"[{NEW_AGENT},{{"t":5.4,"type":"tap","key":"general-new-create"}}]"#),
        Fixture::projects(&["p1"]).refusing_create(), Some("s1"), "6.6");
    assert!(els.text_at("general-edit-error").contains("already exists"), "{:?}", els.texts());
    assert!(els.has_key("general-new-create"));
    assert!(!els.requests.iter().any(|r| r.contains("/chef/session")));
}

const EDIT_ANNIE: &str = r#"{"t":1.4,"type":"tap","key":"general"},{"t":1.9,"type":"tap","key":"m2"},{"t":2.5,"type":"tap","key":"session-heading-edit"}"#;

#[test]
fn an_agents_character_is_edited_from_its_conversation() {
    let fixture = Fixture::projects(&["p1"]).with_agents();
    let edit = format!(r#"{EDIT_ANNIE},{{"t":3.2,"type":"tap","key":"general-edit-text:annie:character"}},{{"t":3.4,"type":"key","name":"a","cmd":true}},{{"t":3.6,"type":"type","text":"You are dry."}}"#);
    let typed = run_in_fresh("edit-character", &format!("[{edit}]"), fixture.clone(), Some("s1"), "4.6");
    assert!(typed.has_key("general-edit-agent:knuth"), "every agent can be edited, Knuth too");
    assert!(typed.has_text("Applies from the next conversation"), "{:?}", typed.texts());
    let saved = run_in_fresh("edit-character-saved", &format!(r#"[{edit},{{"t":4.6,"type":"tap","key":"general-edit-save"}}]"#), fixture.clone(), Some("s1"), "5.6");
    let put = saved.requests.iter().find(|r| r.starts_with("PUT /api/general/agents/annie/character")).expect("the character is saved");
    assert!(put.contains("You are dry.") && !put.contains("You are warm.") && put.contains("\"revision\":\"r1\""), "{put}");
    assert_eq!(saved.keyed("general-edit-save").unwrap()["disabled"], true, "nothing is left to save");
    let asked = run_in_fresh("edit-unsaved", &format!(r#"[{edit},{{"t":4.6,"type":"key","name":"Escape"}}]"#), fixture.clone(), Some("s1"), "5.4");
    assert!(asked.has_key("general-edit-discard") && asked.has_key("general-edit-keep"), "Escape asks before it loses words: {:?}", asked.texts());
    let gone = run_in_fresh("edit-discarded", &format!(r#"[{edit},{{"t":4.6,"type":"key","name":"Escape"}},{{"t":5.2,"type":"tap","key":"general-edit-discard"}}]"#), fixture, Some("s1"), "6.0");
    assert!(!gone.has_key("general-edit-agents"));
    assert!(!gone.requests.iter().any(|r| r.starts_with("PUT ")));
}

#[test]
fn an_agents_memory_is_read_and_a_change_it_made_itself_is_not_lost_silently() {
    let fixture = Fixture::projects(&["p1"]).with_changing_memory();
    let edit = format!(r#"{EDIT_ANNIE},{{"t":3.0,"type":"tap","key":"general-edit-memory"}}"#);
    let read = run_in_fresh("edit-memory", &format!("[{edit}]"), fixture.clone(), Some("s1"), "4.0");
    assert!(read.elements.iter().any(|e| e.to_string().contains("Likes tea")), "the memory is shown");
    let typed = format!(r#"{edit},{{"t":3.6,"type":"tap","key":"general-edit-text:annie:memory"}},{{"t":3.8,"type":"key","name":"a","cmd":true}},{{"t":4.0,"type":"type","text":"Likes milk"}},{{"t":5.0,"type":"tap","key":"general-edit-save"}}"#);
    let conflict = run_in_fresh("edit-memory-conflict", &format!("[{typed}]"), fixture.clone(), Some("s1"), "6.0");
    assert!(conflict.has_text("It changed while you were editing."), "{:?}", conflict.texts());
    assert!(conflict.elements.iter().any(|e| e.to_string().contains("Likes milk")), "the typed words stay");
    fixture.memory_saves.store(0, Ordering::SeqCst);
    let mine = run_in_fresh("edit-memory-mine", &format!(r#"[{typed},{{"t":6.0,"type":"tap","key":"general-edit-save"}}]"#), fixture, Some("s1"), "7.0");
    let puts: Vec<_> = mine.requests.iter().filter(|r| r.starts_with("PUT /api/general/agents/annie/memory")).collect();
    assert_eq!(puts.len(), 2, "{puts:?}");
    assert!(puts[1].contains("\"revision\":\"r2\"") && puts[1].contains("Likes milk"), "{puts:?}");
}

#[test]
fn row_titles_use_the_last_user_message_only_when_the_row_carries_it() {
    let without = run("title-without", r#"[{"t":1.4,"type":"tap","key":"general"}]"#, Fixture::projects(&["p1"]).with_agents());
    assert!(without.has_text("Annie"), "without the field the row stays titled Annie");
    assert!(!without.has_text("What's on today?"), "nothing is loaded per row");
    let with = run("title-with", r#"[{"t":1.4,"type":"tap","key":"general"}]"#, Fixture::projects(&["p1"]).with_agents().with_last_message());
    assert!(with.has_text("What's on today?"), "the raw user_said block supplies the title: {:?}", with.texts());
    assert_eq!(with.text_at("row-agent-m2"), "Annie", "the agent line stays Annie");
}
