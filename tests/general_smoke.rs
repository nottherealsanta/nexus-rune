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
}

impl Fixture {
    fn projects(names: &[&'static str]) -> Self {
        Fixture { projects: names.to_vec(), sessions: true, chats: false, refuse_chats: false, running_chat: false, manager_busy: false }
    }
    fn with_chats(mut self) -> Self { self.chats = true; self }
    fn refusing_chats(mut self) -> Self { self.chats = false; self.refuse_chats = true; self }
    fn empty_sessions(mut self) -> Self { self.sessions = false; self.chats = false; self }
    fn running(mut self) -> Self { self.running_chat = true; self }
    fn manager_busy(mut self) -> Self { self.manager_busy = true; self }
}

fn meta_for(id: &str, fixture: &Fixture) -> Option<Value> {
    match id {
        "s1" if fixture.projects.contains(&"p1") => Some(project_session("s1", "p1")),
        "s2" if fixture.projects.contains(&"p2") => Some(project_session("s2", "p2")),
        "m1" => Some(manager_session(fixture.manager_busy)),
        "c1" if fixture.chats && !fixture.refuse_chats => Some(chat_session(fixture.running_chat)),
        _ => None,
    }
}

fn open_body(session: Value) -> String {
    let id = session["id"].as_str().unwrap_or_default();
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
    log.lock().unwrap().push(format!("{method} {path}"));
    let path_only = path.split('?').next().unwrap_or(&path);
    if method != "GET" {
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
            sessions.push(manager_session(fixture.manager_busy));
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
    assert!(els.has_key("general-head") && !els.has_key("new"), "the header reads General in place of New session");
}

#[test]
fn general_is_the_diamond_first_tile_even_with_no_projects() {
    let fixture = Fixture { projects: vec![], sessions: true, chats: true, refuse_chats: false, running_chat: false, manager_busy: false };
    let run = run_in_fresh("no-projects", "[]", fixture.clone(), None, "3.0");
    assert!(run.has_key(GENERAL) && !run.has_key("p1"), "General stays when there are no projects");
    let selected = run_in_fresh("no-projects-general", r#"[{"t":1.4,"type":"tap","key":"general"}]"#, fixture, None, "3.0");
    assert!(selected.has_key("general-head"), "clicking the diamond lists General sessions");
    assert!(selected.has_key("m1") && selected.has_key("c1"), "with no projects General still lists Manager and WhatsApp");
}

#[test]
fn general_hover_tooltip_is_one_line_with_nonzero_counts_only() {
    let fixture = Fixture::projects(&["p1"]).with_chats().running().manager_busy();
    let run = run("hover", r#"[{"t":1.2,"type":"move","key":"general"}]"#, fixture);
    assert!(run.has_key("rail-popup-general"), "hovering General opens its tooltip");
    let line = run.text_at("rail-popup-general-counts");
    assert_eq!(line, "2 running", "only nonzero counts on one line: {line:?}");
    assert!(!run.has_key("rail-popup-general-path"), "General is not a project and has no path line");
    assert!(run.elements.iter().any(|e| e["label"].as_str() == Some("General details")), "the tooltip is named General");
    let counts = run.elements.iter().filter(|e| e["text"].as_str() == Some("2")).count();
    assert!(counts > 0, "the running corner count is drawn on the General tile");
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
    assert!(down.has_key("general-head"), "moving focus with Down does not activate a project");
    assert!(down.has_key("rail-popup-p1"), "Down moves from General to the first project: {:?}", down.elements.iter().filter_map(|e| e["key"].as_str()).collect::<Vec<_>>());
    let up = run("key-up", r#"[{"t":1.4,"type":"tap","key":"p1"},{"t":1.8,"type":"key","name":"Up"}]"#, fixture.clone());
    assert!(up.has_key("rail-popup-general"), "Up from the first project moves to General");
    let enter = run("key-enter", r#"[{"t":1.4,"type":"tap","key":"p1"},{"t":1.8,"type":"key","name":"Up"},{"t":2.2,"type":"key","name":"Enter"}]"#, fixture.clone());
    assert!(enter.has_key("general-head"), "Enter on focused General lists all General sessions");
    assert!(enter.has_key("m1") && enter.has_key("c1"));
    let back = run("key-back", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.8,"type":"key","name":"Down"},{"t":2.2,"type":"key","name":"Enter"}]"#, fixture);
    assert!(!back.has_key("general-head") && back.has_key("new"), "Enter on the project tile leaves General for that project");
}

#[test]
fn general_selection_is_active_and_picking_a_project_restores_its_layout() {
    let fixture = Fixture::projects(&["p1"]).with_chats();
    let general = run("selected", r#"[{"t":1.4,"type":"tap","key":"general"}]"#, fixture.clone());
    assert!(general.has_key("general-head"), "General is active");
    let styles = general.keyed(GENERAL).unwrap();
    assert_eq!(styles["itemSelected"], true, "the General tile is shown selected while active: {styles}");
    assert!(!general.keyed("p1").unwrap()["itemSelected"].as_bool().unwrap_or(false), "the project is not selected while General is active");
    let chat = run("chat-layout", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.8,"type":"tap","key":"c1"}]"#, fixture.clone());
    assert!(chat.has_key("general-head") && chat.has_text("WhatsApp chat timeline text"));
    let project = run("leave-general", r#"[{"t":1.4,"type":"tap","key":"general"},{"t":1.8,"type":"tap","key":"c1"},{"t":2.4,"type":"tap","key":"p1"}]"#, fixture.clone());
    assert!(!project.has_key("general-head") && project.has_key("new"), "picking the project leaves General");
    assert!(!project.keyed(GENERAL).unwrap()["itemSelected"].as_bool().unwrap_or(false), "General is not selected while a project is active");
    assert_eq!(project.keyed("p1").unwrap()["itemSelected"], true, "the picked project is selected");
    assert!(project.has_text("Project timeline text"), "the project's own layout and session return");
    assert!(!project.has_text("WhatsApp chat timeline text"), "General's chat tab does not leak into the project layout");
    let again = run("return-general", r#"[{"t":1.2,"type":"tap","key":"general"},{"t":1.5,"type":"tap","key":"c1"},{"t":1.9,"type":"tap","key":"p1"},{"t":2.4,"type":"tap","key":"general"}]"#, fixture);
    assert!(again.has_key("general-head") && again.has_text("WhatsApp chat timeline text"), "General keeps its own layout while a project keeps its own");
}

#[test]
fn general_is_remembered_after_restart() {
    let n = NEXT_DIR.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("nexus-rune-general-restore-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let fixture = Fixture::projects(&["p1"]).with_chats();
    let first = run_in(&dir, "restore-one", r#"[{"t":1.4,"type":"tap","key":"general"}]"#, fixture.clone(), Some("s1"), "3.0");
    assert!(first.has_key("general-head"));
    let restored = run_in(&dir, "restore-two", "[]", fixture, None, "3.0");
    assert!(restored.has_key("general-head") && !restored.has_key("new"), "General is restored as the last place");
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
    for (els, head) in [(&project, "new"), (&general, "general-head")] {
        assert!(els.has_key(head) && els.has_key("show-archived"));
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
