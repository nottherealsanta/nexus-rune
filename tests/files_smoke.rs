//! The Files pane against a fake Core: context menus, inline create/rename, Trash, drag and drop,
//! added outside folders, auto-reveal, watcher and the leased workspace watcher.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const PROJECT: &str = "/tmp/nexus-rune-files";
const WORKTREE: &str = "/tmp/nexus-rune-files-worktree";
const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Files","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false,"directory":"/tmp/nexus-rune-files-worktree"}"#;
const SESSION2: &str = r#"{"id":"s2","project_id":"p1","title":"Other","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false,"directory":"/tmp/nexus-rune-files-worktree"}"#;

type Log = Arc<Mutex<Vec<String>>>;

#[derive(Clone, Debug)]
struct Entry {
    name: String,
    dir: bool,
    git_status: Option<String>,
    ignored: bool,
}

impl Entry {
    fn dir(name: &str) -> Self { Self { name: name.into(), dir: true, git_status: None, ignored: false } }
    fn file(name: &str) -> Self { Self { name: name.into(), dir: false, git_status: None, ignored: false } }
    fn status(mut self, s: &str) -> Self { self.git_status = Some(s.into()); self }
    fn ignored(mut self) -> Self { self.ignored = true; self }
    fn json(&self) -> serde_json::Value {
        serde_json::json!({"name": self.name, "kind": if self.dir { "directory" } else { "file" },
            "git_status": self.git_status, "ignored": self.ignored})
    }
}

fn norm_dir(dir: &str) -> String {
    if dir.is_empty() || dir == "/" { dir.to_owned() } else { dir.trim_end_matches('/').to_owned() }
}

fn split_path(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some((dir, name)) => (dir, name),
        None => ("", path),
    }
}

fn join_path(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_owned() }
    else if dir.ends_with('/') { format!("{dir}{name}") }
    else { format!("{dir}/{name}") }
}

fn duplicate_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let mut n = 1;
    loop {
        let candidate = if n == 1 { format!("{stem} copy{ext}") } else { format!("{stem} copy {n}{ext}") };
        if !taken(&candidate) { return candidate; }
        n += 1;
    }
}

struct MutErr { status: u16, code: &'static str, message: String }
impl MutErr {
    fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self { Self { status, code, message: message.into() } }
}

#[derive(Clone, Default)]
struct Tree { dirs: HashMap<String, Vec<Entry>> }

impl Tree {
    fn entries(&self, dir: &str) -> Vec<Entry> {
        self.dirs.get(&norm_dir(dir)).cloned().unwrap_or_default()
    }
    fn has(&self, dir: &str, name: &str) -> bool {
        self.dirs.get(&norm_dir(dir)).is_some_and(|v| v.iter().any(|e| e.name == name))
    }
    fn apply(&mut self, action: &str, path: &str, to: Option<&str>, trash_unavailable: bool, reject_rename_to: Option<&str>, recreate_root_after_move: Option<&str>) -> Result<Option<String>, MutErr> {
        let path = norm_dir(path);
        match action {
            "create_file" | "create_dir" => {
                let (dir, name) = split_path(&path);
                let dir = norm_dir(dir);
                if name.is_empty() { return Err(MutErr::new(400, "invalid_path", "a name is required")); }
                if self.has(&dir, name) { return Err(MutErr::new(409, "exists", format!("“{name}” already exists"))); }
                let is_dir = action == "create_dir";
                self.dirs.entry(dir).or_default().push(Entry { name: name.into(), dir: is_dir, git_status: None, ignored: false });
                if is_dir { self.dirs.entry(path.clone()).or_default(); }
                Ok(None)
            }
            "rename" => {
                let Some(to) = to else { return Err(MutErr::new(400, "invalid_path", "rename requires a destination")) };
                let to = norm_dir(to);
                if reject_rename_to.is_some_and(|r| norm_dir(r) == to) {
                    return Err(MutErr::new(409, "exists", "destination already exists"));
                }
                let (fdir, fname) = split_path(&path);
                let fdir = norm_dir(fdir);
                let pos = self.dirs.get(&fdir).and_then(|v| v.iter().position(|e| e.name == fname))
                    .ok_or_else(|| MutErr::new(404, "not_found", format!("{path} does not exist")))?;
                let (tdir, tname) = split_path(&to);
                let tdir = norm_dir(tdir);
                if tdir == fdir && tname == fname { return Ok(Some(to)); }
                if self.has(&tdir, tname) { return Err(MutErr::new(409, "exists", "destination already exists")); }
                let entry = self.dirs.get_mut(&fdir).unwrap().remove(pos);
                let is_dir = entry.dir;
                self.dirs.entry(tdir).or_default().push(Entry { name: tname.into(), ..entry });
                if is_dir {
                    let old_prefix = format!("{}/", path.trim_end_matches('/'));
                    let keys: Vec<String> = self.dirs.keys().filter(|k| *k == &path || k.starts_with(&old_prefix)).cloned().collect();
                    for k in keys {
                        if let Some(v) = self.dirs.remove(&k) {
                            let nk = if k == path { to.clone() } else { format!("{}/{}", to.trim_end_matches('/'), &k[old_prefix.len()..]) };
                            self.dirs.insert(nk, v);
                        }
                    }
                    self.dirs.entry(to.clone()).or_default();
                }
                if let Some(old_name) = recreate_root_after_move {
                    if !to.is_empty() && !self.has("", old_name) {
                        self.dirs.entry(String::new()).or_default().push(Entry::file(old_name));
                    }
                }
                Ok(Some(to))
            }
            "duplicate" => {
                let (dir, name) = split_path(&path);
                let dir = norm_dir(dir);
                let entry = self.dirs.get(&dir).and_then(|v| v.iter().find(|e| e.name == name)).cloned()
                    .ok_or_else(|| MutErr::new(404, "not_found", format!("{path} does not exist")))?;
                let new_name = duplicate_name(name, |candidate| self.has(&dir, candidate));
                let to = join_path(&dir, &new_name);
                self.dirs.entry(dir).or_default().push(Entry { name: new_name, ..entry.clone() });
                if entry.dir {
                    let old_prefix = format!("{}/", path.trim_end_matches('/'));
                    let keys: Vec<String> = self.dirs.keys().filter(|k| *k == &path || k.starts_with(&old_prefix)).cloned().collect();
                    for k in keys {
                        if let Some(v) = self.dirs.get(&k).cloned() {
                            let nk = if k == path { to.clone() } else { format!("{}/{}", to.trim_end_matches('/'), &k[old_prefix.len()..]) };
                            self.dirs.insert(nk, v);
                        }
                    }
                }
                Ok(Some(to))
            }
            "trash" => {
                if trash_unavailable { return Err(MutErr::new(503, "trash_unavailable", "trash is unavailable")); }
                let (dir, name) = split_path(&path);
                let dir = norm_dir(dir);
                let pos = self.dirs.get(&dir).and_then(|v| v.iter().position(|e| e.name == name))
                    .ok_or_else(|| MutErr::new(404, "not_found", format!("{path} does not exist")))?;
                let entry = self.dirs.get_mut(&dir).unwrap().remove(pos);
                if entry.dir {
                    let prefix = format!("{}/", path.trim_end_matches('/'));
                    self.dirs.retain(|k, _| k != &path && !k.starts_with(&prefix));
                }
                Ok(None)
            }
            _ => Err(MutErr::new(400, "invalid", format!("unknown action {action}"))),
        }
    }
}

#[derive(Clone)]
struct Fake {
    ws: Arc<Mutex<Tree>>,
    host: Arc<Mutex<Tree>>,
    ws_content: Arc<Mutex<HashMap<String, String>>>,
    host_content: Arc<Mutex<HashMap<String, String>>>,
    host_local_only: bool,
    trash_unavailable: bool,
    reject_rename_to: Option<String>,
    recreate_root_after_move: Option<String>,
    delay_worktree_ms: u64,
    worktree_entries: Option<Vec<Entry>>,
    two_sessions: bool,
    changed_after: Option<(String, Duration)>,
    changed_sent: Arc<AtomicBool>,
}

impl Fake {
    fn default_fake() -> Self {
        let mut ws = Tree::default();
        ws.dirs.insert(String::new(), vec![
            Entry::dir("src"),
            Entry::file("README.md").status(" M"),
            Entry::file("ignored.log").ignored(),
        ]);
        ws.dirs.insert("src".into(), vec![]);
        let mut host = Tree::default();
        host.dirs.insert("/tmp/nexus-rune-files".into(), vec![Entry::dir("outside"), Entry::file("README.md")]);
        host.dirs.insert("/tmp".into(), vec![Entry::dir("outside"), Entry::dir("other")]);
        host.dirs.insert("/tmp/outside".into(), vec![Entry::dir("sub"), Entry::file("notes.txt")]);
        host.dirs.insert("/tmp/outside/sub".into(), vec![Entry::file("deep.txt")]);
        let mut ws_content = HashMap::new();
        ws_content.insert("README.md".into(), "# Files\n".into());
        let mut host_content = HashMap::new();
        host_content.insert("/tmp/outside/notes.txt".into(), "host notes\n".into());
        host_content.insert("/tmp/outside/sub/deep.txt".into(), "deep host\n".into());
        Self {
            ws: Arc::new(Mutex::new(ws)),
            host: Arc::new(Mutex::new(host)),
            ws_content: Arc::new(Mutex::new(ws_content)),
            host_content: Arc::new(Mutex::new(host_content)),
            host_local_only: false,
            trash_unavailable: false,
            reject_rename_to: None,
            recreate_root_after_move: None,
            delay_worktree_ms: 0,
            worktree_entries: None,
            two_sessions: false,
            changed_after: None,
            changed_sent: Arc::new(AtomicBool::new(false)),
        }
    }

    fn with_workspace(self, dirs: HashMap<String, Vec<Entry>>) -> Self {
        *self.ws.lock().unwrap() = Tree { dirs };
        self
    }
    fn with_content(self, path: &str, text: &str) -> Self {
        self.ws_content.lock().unwrap().insert(path.into(), text.into());
        self
    }
    fn host_local_only(mut self) -> Self { self.host_local_only = true; self }
    fn trash_unavailable(mut self) -> Self { self.trash_unavailable = true; self }
    fn reject_rename_to(mut self, to: &str) -> Self { self.reject_rename_to = Some(to.into()); self }
    fn recreate_root_after_move(mut self, name: &str) -> Self { self.recreate_root_after_move = Some(name.into()); self }
    fn delay_worktree(mut self, ms: u64) -> Self { self.delay_worktree_ms = ms; self }
    fn worktree_entries(mut self, entries: Vec<Entry>) -> Self { self.worktree_entries = Some(entries); self }
    fn two_sessions(mut self) -> Self { self.two_sessions = true; self }
    fn changed_after(mut self, marker: &str, delay_ms: u64) -> Self { self.changed_after = Some((marker.into(), Duration::from_millis(delay_ms))); self }
}

struct Reply { status: u16, body: String }
impl Reply {
    fn json(body: impl Into<String>) -> Self { Self { status: 200, body: body.into() } }
    fn status(status: u16, body: impl Into<String>) -> Self { Self { status, body: body.into() } }
    fn err(status: u16, code: &str, message: &str) -> Self {
        Self { status, body: serde_json::json!({"error": message, "code": code}).to_string() }
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) { out.push(v); i += 3; continue; }
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_value(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (k == key).then(|| percent_decode(v))
    })
}

fn request_json(request: &str) -> Option<serde_json::Value> {
    let body = request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    serde_json::from_str(body).ok()
}

fn request_body(request: &str) -> String {
    request.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()).unwrap_or_default()
}

fn entries_json(entries: &[Entry]) -> String {
    serde_json::Value::Array(entries.iter().map(Entry::json).collect()).to_string()
}

fn body(fake: &Fake, path: &str, log: &Log, method: &str, request: &str) -> Option<Reply> {
    log.lock().unwrap().push(format!("{method} {path}"));
    let (route, query) = path.split_once('?').map_or((path, ""), |(r, q)| (r, q));
    let body_log = |tag: &str, log: &Log, request: &str| {
        log.lock().unwrap().push(format!("{tag} {}", request_body(request).trim()));
    };

    if method == "POST" && route == "/api/project/p1/files" {
        body_log("FILES_BODY", log, request);
        let Some(v) = request_json(request) else { return Some(Reply::err(400, "invalid", "invalid json")); };
        let action = v["action"].as_str().unwrap_or("");
        let path = v["path"].as_str().unwrap_or("");
        let to = v.get("to").and_then(|t| t.as_str());
        let result = fake.ws.lock().unwrap().apply(action, path, to, fake.trash_unavailable, fake.reject_rename_to.as_deref(), fake.recreate_root_after_move.as_deref());
        return Some(match result {
            Ok(to) => Reply::json(serde_json::json!({"action": action, "path": path, "to": to}).to_string()),
            Err(e) => Reply::err(e.status, e.code, &e.message),
        });
    }
    if method == "POST" && route == "/api/fs/mutate" {
        body_log("HOST_BODY", log, request);
        if fake.host_local_only { return Some(Reply::err(403, "local_only", "this file route only works from the machine Core runs on")); }
        let Some(v) = request_json(request) else { return Some(Reply::err(400, "invalid", "invalid json")); };
        let action = v["action"].as_str().unwrap_or("");
        let path = v["path"].as_str().unwrap_or("");
        let to = v.get("to").and_then(|t| t.as_str());
        let result = fake.host.lock().unwrap().apply(action, path, to, fake.trash_unavailable, fake.reject_rename_to.as_deref(), None);
        return Some(match result {
            Ok(to) => Reply::json(serde_json::json!({"action": action, "path": path, "to": to}).to_string()),
            Err(e) => Reply::err(e.status, e.code, &e.message),
        });
    }
    if method == "POST" && route == "/api/terminal" {
        body_log("TERMINAL_BODY", log, request);
        let v = request_json(request).unwrap_or_default();
        let workspace = v["workspace"].as_str().unwrap_or("");
        return Some(Reply::json(serde_json::json!({"id": "t1", "name": "shell", "status": "running", "workspace": workspace, "rows": 24, "cols": 80}).to_string()));
    }
    if method == "POST" && route == "/api/recent-files" {
        return Some(Reply::json(r#"{"files":[]}"#));
    }
    if method == "POST" && route.starts_with("/api/fs/") {
        body_log("FS_POST", log, request);
        if fake.host_local_only { return Some(Reply::err(403, "local_only", "this file route only works from the machine Core runs on")); }
        return Some(Reply::json(r#"{"opened":"/tmp/outside/notes.txt"}"#));
    }
    if route.starts_with("/api/project/p1/watch") {
        if method == "POST" {
            body_log("WATCH_BODY", log, request);
            let b = request_body(request);
            let status = if b.contains("release") { "stopped" } else { "watching" };
            return Some(Reply::json(format!(r#"{{"status":"{status}","lease_seconds":60}}"#)));
        }
    }
    match route {
        "/api/info" => Some(Reply::json(r#"{"pid":4242,"home":"/tmp/nexus-rune-files/home"}"#)),
        "/api/snapshot" => {
            let sessions = if fake.two_sessions { format!("[{SESSION},{SESSION2}]") } else { format!("[{SESSION}]") };
            Some(Reply::json(format!(
                r#"{{"watermark":{{"generation":"log_files","head":1,"head_cursor":"log_files:1","floor":0}},
                    "projects":[{{"id":"p1","name":"files","path":"{PROJECT}","position":0,"status":"current","created":1.0}}],
                    "sessions":{sessions},"running":[],"approvals":[],"questions":[]}}"#
            )))
        }
        "/api/model" => Some(Reply::json(r#"{"models":[]}"#)),
        "/api/config" => Some(Reply::json(r#"{"values":{},"revision":"rev1"}"#)),
        "/api/manager" => Some(Reply::json(r#"{"enabled":false}"#)),
        "/api/project/p1/worktrees" => Some(Reply::json(format!(
            r#"{{"worktrees":[{{"path":"{PROJECT}","branch":"main","main":true}},{{"path":"{WORKTREE}","branch":"files","main":false}}]}}"#
        ))),
        "/api/project/p1/files" => {
            let path = query_value(query, "path").unwrap_or_default();
            let session = query_value(query, "session");
            if path.is_empty() && session.is_some() && fake.delay_worktree_ms > 0 {
                thread::sleep(Duration::from_millis(fake.delay_worktree_ms));
                log.lock().unwrap().push("WORKTREE_REPLY".into());
            }
            let entries = if path.is_empty() && session.is_some() {
                fake.worktree_entries.clone().unwrap_or_else(|| fake.ws.lock().unwrap().entries(""))
            } else {
                fake.ws.lock().unwrap().entries(&path)
            };
            Some(Reply::json(format!(r#"{{"path":"{path}","requested":"{path}","entries":{}}}"#, entries_json(&entries))))
        }
        "/api/project/p1/file" => {
            let p = query_value(query, "path").unwrap_or_default();
            let content = fake.ws_content.lock().unwrap().get(&p).cloned().unwrap_or_else(|| format!("content of {p}\n"));
            Some(Reply::json(serde_json::json!({"path": p, "content": content, "revision": "rev1"}).to_string()))
        }
        "/api/project/p1/file/open" => Some(Reply::json(format!(r#"{{"opened":"{PROJECT}/README.md"}}"#))),
        "/api/fs/list" => {
            if fake.host_local_only { return Some(Reply::err(403, "local_only", "this file route only works from the machine Core runs on")); }
            let p = query_value(query, "path").unwrap_or_default();
            let norm = norm_dir(&p);
            let tree = fake.host.lock().unwrap();
            let Some(entries) = tree.dirs.get(&norm) else {
                return Some(Reply::err(404, "not_found", &format!("not a directory: {p}")));
            };
            Some(Reply::json(format!(r#"{{"path":"{norm}","requested":"{p}","entries":{}}}"#, entries_json(entries))))
        }
        "/api/fs/file" => {
            if fake.host_local_only { return Some(Reply::err(403, "local_only", "this file route only works from the machine Core runs on")); }
            let p = query_value(query, "path").unwrap_or_default();
            let content = fake.host_content.lock().unwrap().get(&p).cloned().unwrap_or_else(|| format!("host content of {p}\n"));
            Some(Reply::json(serde_json::json!({"path": p, "requested": p, "content": content, "revision": "h1"}).to_string()))
        }
        "/api/fs/stat" => {
            if fake.host_local_only { return Some(Reply::err(403, "local_only", "this file route only works from the machine Core runs on")); }
            let p = query_value(query, "path").unwrap_or_default();
            Some(Reply::json(serde_json::json!({"path": p, "requested": p, "kind": "file", "size": 12, "editable": true, "too_large": false}).to_string()))
        }
        "/api/terminal" | "/api/kernel" | "/api/bash" => Some(Reply::json("[]")),
        "/api/browser/tabs" => Some(Reply::json(r#"{"tabs":[]}"#)),
        _ if route.starts_with("/api/session/") => {
            let rest = &route["/api/session/".len()..];
            let Some((id, endpoint)) = rest.split_once('/') else { return None };
            let session = if id == "s2" { SESSION2 } else { SESSION };
            match endpoint {
                "open" => Some(Reply::json(format!(r#"{{"session":{session},"messages":[],"messages_more":false,"turns":[],"starting":null}}"#))),
                "context" => Some(Reply::json(r#"{"used":0,"window":0}"#)),
                "input" => Some(Reply::json(r#"{"inputs":[],"held":false}"#)),
                "seen" => Some(Reply { status: 200, body: String::new() }),
                _ => None,
            }
        }
        _ => None,
    }
}

fn reason(status: u16) -> &'static str {
    match status { 200 => "OK", 400 => "Bad Request", 403 => "Forbidden", 404 => "Not Found", 409 => "Conflict", 503 => "Service Unavailable", _ => "Error" }
}

fn answer(mut stream: TcpStream, log: Log, fake: Fake) {
    let mut data = Vec::new();
    let mut buf = [0u8; 16384];
    loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..at]).to_ascii_lowercase();
            let want = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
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
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"files\"}\n\n");
        let leased = |log: &Log| log.lock().unwrap().iter().any(|l| l.starts_with("WATCH_BODY ") && l.contains(r#""action":"renew""#));
        let event = b"event: files.watch\ndata: {\"id\":2,\"cursor\":\"log_files:2\",\"type\":\"files.watch\",\"data\":{\"project_id\":\"p1\",\"workspace\":\"/tmp/nexus-rune-files\",\"status\":\"polling\"}}\n\n";
        let changed = b"event: files.changed\ndata: {\"id\":9,\"cursor\":\"log_files:9\",\"type\":\"files.changed\",\"data\":{\"project_id\":\"p1\",\"workspace\":\"/tmp/nexus-rune-files\",\"action\":\"rename\",\"path\":\"README.md\",\"to\":\"GUIDE.md\"}}\n\n";
        let mut triggered: Option<Instant> = None;
        for tick in 0..300 {
            thread::sleep(Duration::from_millis(100));
            let delegate = leased(&log) && tick % 5 == 0;
            if stream.write_all(if delegate { event } else { b": keepalive\n\n" }).is_err() { break; }
            if let Some((marker, delay)) = &fake.changed_after {
                if triggered.is_none() && log.lock().unwrap().iter().any(|l| l.starts_with(marker)) {
                    triggered = Some(Instant::now());
                }
                if let Some(t0) = triggered {
                    if t0.elapsed() >= *delay && !fake.changed_sent.swap(true, Ordering::SeqCst) {
                        log.lock().unwrap().push("CHANGED_SENT".into());
                        if stream.write_all(changed).is_err() { break; }
                    }
                }
            }
        }
        return;
    }
    let reply = match body(&fake, path, &log, method, &raw) {
        Some(r) => r,
        None => Reply::status(404, ""),
    };
    let _ = write!(stream, "HTTP/1.1 {} {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", reply.status, reason(reply.status), reply.body.len(), reply.body);
}

struct Run { elements: Vec<serde_json::Value>, log: Vec<String> }

impl Run {
    fn keyed(&self, key: &str) -> bool {
        self.elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
    }
    fn texts(&self) -> Vec<&str> {
        self.elements.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str())).collect()
    }
    fn element(&self, key: &str) -> Option<&serde_json::Value> {
        self.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
    }
    fn rect(&self, key: &str) -> [f32; 4] {
        let r = self.element(key).unwrap_or_else(|| panic!("missing element {key}")).get("rect").and_then(|r| r.as_array()).expect("rect");
        [r[0].as_f64().unwrap() as f32, r[1].as_f64().unwrap() as f32, r[2].as_f64().unwrap() as f32, r[3].as_f64().unwrap() as f32]
    }
    fn center(&self, key: &str) -> (f32, f32) {
        let r = self.rect(key);
        (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0)
    }
    fn focused_key(&self) -> Option<&str> {
        self.elements.iter().find(|e| e["focused"] == true).and_then(|e| e.get("key").and_then(|k| k.as_str()))
    }
}

fn run_with(name: &str, script: &str, at: &str, fake: Fake, theme: &str) -> Run {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    let f = fake.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let log = seen.clone();
            let fake = f.clone();
            thread::spawn(move || answer(conn, log, fake));
        }
    });
    let dir = std::env::temp_dir().join(format!("nexus-rune-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tree = dir.join("tree.json");
    let script_file = dir.join("script.json");
    std::fs::write(&script_file, script).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", at, "--size", "1200x800", "--theme", theme, "--tree"]).arg(&tree)
        .arg("--script").arg(&script_file)
        .env("NEXUS_URL", &url).env("NEXUS_RUNE_SESSION", "s1").env("NEXUS10_HOME", &dir)
        .output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements: value["elements"].as_array().unwrap().clone(), log: log.lock().unwrap().clone() }
}

fn run_client(name: &str, script: &str, at: &str) -> Run {
    run_with(name, script, at, Fake::default_fake(), "dark")
}

fn file_bodies(r: &Run) -> Vec<serde_json::Value> {
    r.log.iter().filter_map(|l| l.strip_prefix("FILES_BODY ")).map(|b| serde_json::from_str(b).expect("file body json")).collect()
}
fn host_bodies(r: &Run) -> Vec<serde_json::Value> {
    r.log.iter().filter_map(|l| l.strip_prefix("HOST_BODY ")).map(|b| serde_json::from_str(b).expect("host body json")).collect()
}
fn terminal_bodies(r: &Run) -> Vec<serde_json::Value> {
    r.log.iter().filter_map(|l| l.strip_prefix("TERMINAL_BODY ")).map(|b| serde_json::from_str(b).expect("terminal body json")).collect()
}

#[test]
fn a_files_entry_and_the_blank_area_open_the_manifest_context_menus() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"secondary-click","key":"README.md"}]"#;
    let r = run_client("files-menu", script, "2.8");
    assert!(r.keyed("file-menu"), "the file context menu opens: {:?}", r.texts());
    for id in ["files.open_system", "files.open_location", "files.new_file", "files.new_folder", "files.rename", "files.delete", "files.duplicate", "copy.file_path", "copy.file_relative_path", "files.open_terminal", "file.insert_mention", "layout.open_to_side"] {
        assert!(r.keyed(id), "{id} is in the file menu");
    }
    assert!(!r.keyed("session.rename"), "the session menu did not open");

    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"secondary-click","key":"files-blank"}]"#;
    let r = run_client("files-blank-menu", script, "2.8");
    assert!(r.keyed("file-menu"), "the blank-area menu opens: {:?}", r.texts());
    for id in ["files.open_location", "files.new_file", "files.new_folder", "files.open_folder", "files.collapse_all", "files.refresh"] { assert!(r.keyed(id), "{id}"); }
    assert!(!r.keyed("files.delete"), "blank area has no entry to delete");
}

#[test]
fn copy_path_runs_from_the_file_menu_and_from_its_key_binding() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"secondary-click","key":"README.md"},
        {"t":2.6,"type":"tap","key":"copy.file_path"}
    ]"#;
    let r = run_client("files-copy-menu", script, "3.4");
    assert!(r.texts().contains(&"Copied path"), "menu Copy Path shows its notice: {:?}", r.texts());

    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"tap","key":"README.md"},
        {"t":2.6,"type":"key","name":"y"}
    ]"#;
    let r = run_client("files-copy-key", script, "3.4");
    assert!(r.texts().contains(&"Copied path"), "y copies the selected file path: {:?}", r.texts());

    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"tap","key":"src"},
        {"t":2.6,"type":"key","name":"y"}
    ]"#;
    let r = run_client("files-copy-key-dir", script, "3.4");
    assert!(r.texts().contains(&"Copied path"), "y copies the selected folder path: {:?}", r.texts());
}

#[test]
fn inline_new_file_rename_and_trash_run_through_the_tree_and_core() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"secondary-click","key":"README.md"},
        {"t":2.4,"type":"tap","key":"files.new_file"},
        {"t":2.8,"type":"type","text":"notes.txt"},
        {"t":3.2,"type":"key","name":"Enter"},
        {"t":4.0,"type":"secondary-click","key":"README.md"},
        {"t":4.4,"type":"tap","key":"files.rename"},
        {"t":4.8,"type":"type","text":"GUIDE"},
        {"t":5.2,"type":"key","name":"Enter"},
        {"t":6.0,"type":"secondary-click","key":"GUIDE.md","wait_s":5},
        {"t":6.4,"type":"tap","key":"files.delete"},
        {"t":6.8,"type":"tap","key":"ok"}
    ]"#;
    let r = run_client("files-ops", script, "7.8");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 3, "three file mutations reached Core: {:?}", r.log);
    assert_eq!(bodies[0]["action"], "create_file");
    assert_eq!(bodies[0]["path"], "notes.txt");
    assert_eq!(bodies[1]["action"], "rename");
    assert_eq!(bodies[1]["path"], "README.md");
    assert_eq!(bodies[1]["to"], "GUIDE.md", "rename preselects the stem and keeps the extension");
    assert_eq!(bodies[2]["action"], "trash");
    assert_eq!(bodies[2]["path"], "GUIDE.md");
    assert!(r.keyed("editor:notes.txt"), "the new file opens after creation: {:?}", r.texts());
    assert!(!r.keyed("file-inline-input"), "the inline row is gone after each commit");
}

#[test]
fn a_new_folder_is_created_from_the_blank_area_menu() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"secondary-click","key":"files-blank"},
        {"t":2.4,"type":"tap","key":"files.new_folder"},
        {"t":2.8,"type":"type","text":"docs"},
        {"t":3.2,"type":"key","name":"Enter"}
    ]"#;
    let r = run_client("files-new-folder", script, "4.0");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 1, "one create reached Core: {:?}", r.log);
    assert_eq!(bodies[0]["action"], "create_dir");
    assert_eq!(bodies[0]["path"], "docs");
}

#[test]
fn ignored_files_hide_and_show_from_the_files_header() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"}]"#;
    let shown = run_client("files-ignored-shown", script, "2.2");
    assert!(shown.texts().contains(&"ignored.log"), "{:?}", shown.texts());
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"files-toggle-ignored"}]"#;
    let hidden = run_client("files-ignored-hidden", script, "2.8");
    assert!(!hidden.texts().contains(&"ignored.log"), "the ignored entry is hidden: {:?}", hidden.texts());
}

#[test]
fn the_root_toggle_reads_the_project_checkout_or_the_session_worktree() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.2,"type":"tap","key":"files-root"}]"#;
    let r = run_client("files-root", script, "3.2");
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/project/p1/files?path=&session=s1")), "the session worktree was read: {:?}", r.log);
    assert!(r.texts().contains(&"Files: session checkout"), "the toggle said which root: {:?}", r.texts());
}

#[test]
fn open_system_and_open_location_use_cores_file_open_endpoint() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"secondary-click","key":"README.md"},
        {"t":2.4,"type":"tap","key":"files.open_system"},
        {"t":3.2,"type":"secondary-click","key":"README.md"},
        {"t":3.6,"type":"tap","key":"files.open_location"}
    ]"#;
    let r = run_client("files-open", script, "4.4");
    assert!(r.log.iter().any(|l| l == "POST /api/project/p1/file/open?path=README.md"), "open with the system app: {:?}", r.log);
    assert!(r.log.iter().any(|l| l == "POST /api/project/p1/file/open?path=README.md&reveal=1"), "reveal the location: {:?}", r.log);
}

#[test]
fn open_to_the_side_opens_the_file_in_a_new_group() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"secondary-click","key":"README.md"},
        {"t":2.4,"type":"tap","key":"layout.open_to_side"}
    ]"#;
    let r = run_client("files-to-side", script, "3.2");
    let groups: Vec<&str> = r.elements.iter().filter_map(|e| e.get("key").and_then(|k| k.as_str()))
        .filter(|k| k.starts_with("group-")).collect();
    assert_eq!(groups.len(), 2, "the file opened in a second group: {groups:?}");
}

#[test]
fn insert_mention_puts_the_relative_path_in_the_composer() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"secondary-click","key":"README.md"},
        {"t":2.4,"type":"tap","key":"file.insert_mention"}
    ]"#;
    let r = run_client("files-mention", script, "3.0");
    assert!(r.keyed("composer"), "the composer is still there");
    assert!(r.texts().iter().any(|t| t.contains("@README.md")), "the mention is in the composer: {:?}", r.texts());
}

#[test]
fn cores_polling_watch_event_shows_in_the_files_header() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"}]"#;
    let r = run_client("files-watch-status", script, "3.2");
    assert!(r.keyed("files-watch-status"), "the watcher status line is shown: {:?}", r.texts());
    assert!(r.texts().contains(&"Polling every 3 seconds"), "{:?}", r.texts());
}

#[test]
fn the_files_surface_leases_and_releases_the_workspace_watcher() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.4,"type":"tap","key":"Git"}]"#;
    let r = run_client("files-watch", script, "3.2");
    let leases: Vec<&String> = r.log.iter().filter(|l| l.starts_with("WATCH_BODY ")).collect();
    assert!(leases.iter().any(|l| l.contains(r#""action":"renew""#)), "the Files pane leased a watcher: {:?}", r.log);
    assert!(leases.iter().any(|l| l.contains(r#""action":"release""#)), "leaving Files released it: {:?}", r.log);
    assert!(leases.iter().all(|l| l.contains("rune-files-")), "one client id is used: {leases:?}");
}

fn tree_with(entries: Vec<(&str, Vec<Entry>)>) -> HashMap<String, Vec<Entry>> {
    entries.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

#[test]
fn inline_errors_keep_text_and_escape_and_blur_follow_the_rules() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.8,"type":"secondary-click","key":"README.md"},
        {"t":2.2,"type":"tap","key":"files.new_file"},
        {"t":2.5,"type":"type","text":"a/b"},
        {"t":2.9,"type":"key","name":"Enter"}
    ]"#;
    let r = run_client("inline-error", script, "3.6");
    assert_eq!(file_bodies(&r).len(), 0, "an invalid inline name sends nothing");
    assert!(r.keyed("file-inline-input"), "Enter keeps the inline row open on error");
    assert_eq!(r.element("file-inline-error").and_then(|e| e.get("text")).and_then(|t| t.as_str()), Some("A name cannot contain a path separator."));
    let inline_text = r.element("file-inline-input").and_then(|e| e.get("text")).and_then(|t| t.as_str());
    assert!(r.texts().iter().any(|t| t.contains("a/b")) || inline_text == Some("a/b"), "the invalid text is kept: {:?} {:?}", r.texts(), inline_text);

    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.8,"type":"secondary-click","key":"README.md"},
        {"t":2.2,"type":"tap","key":"files.new_file"},
        {"t":2.5,"type":"type","text":"discard.txt"},
        {"t":2.9,"type":"key","name":"Escape"}
    ]"#;
    let r = run_client("inline-escape", script, "3.6");
    assert_eq!(file_bodies(&r).len(), 0, "Esc cancels without a mutation");
    assert!(!r.keyed("file-inline-input"));

    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.8,"type":"secondary-click","key":"README.md"},
        {"t":2.2,"type":"tap","key":"files.rename"},
        {"t":2.6,"type":"key","name":"Escape"}
    ]"#;
    let r = run_client("inline-rename-escape", script, "3.2");
    assert_eq!(file_bodies(&r).len(), 0, "Esc cancels a rename without a mutation");
    assert!(!r.keyed("file-inline-input"));

    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.8,"type":"secondary-click","key":"README.md"},
        {"t":2.2,"type":"tap","key":"files.rename"},
        {"t":2.7,"type":"tap","key":"files-refresh"}
    ]"#;
    let r = run_client("inline-rename-blur-unchanged", script, "3.5");
    assert_eq!(file_bodies(&r).len(), 0, "blur with an unchanged rename cancels");
    assert!(!r.keyed("file-inline-input"));

    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.8,"type":"secondary-click","key":"README.md"},
        {"t":2.2,"type":"tap","key":"files.new_file"},
        {"t":2.5,"type":"type","text":"a/b"},
        {"t":2.9,"type":"tap","key":"files-refresh"}
    ]"#;
    let r = run_client("inline-invalid-blur", script, "4.0");
    assert_eq!(file_bodies(&r).len(), 0, "blur with an invalid name cancels instead of committing");
    assert!(!r.keyed("file-inline-input"));

    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.8,"type":"secondary-click","key":"README.md"},
        {"t":2.2,"type":"tap","key":"files.new_file"},
        {"t":2.5,"type":"type","text":"blurred.txt"},
        {"t":2.9,"type":"tap","key":"files-refresh"}
    ]"#;
    let r = run_client("inline-valid-blur", script, "4.0");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 1, "blur with a changed, valid name commits: {:?}", r.log);
    assert_eq!(bodies[0]["action"], "create_file");
    assert_eq!(bodies[0]["path"], "blurred.txt");
    assert!(!r.keyed("file-inline-input"));
}

#[test]
fn f2_renames_and_enter_keeps_its_open_meaning() {
    let dirs = tree_with(vec![("", vec![Entry::file("notes.txt")])]);
    let fake = Fake::default_fake().with_workspace(dirs).with_content("notes.txt", "one\ntwo\n");
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.8,"type":"tap","key":"notes.txt"},
        {"t":2.2,"type":"key","name":"F2"},
        {"t":2.6,"type":"type","text":"guide"},
        {"t":3.0,"type":"key","name":"Enter"},
        {"t":3.8,"type":"tap","key":"guide.txt","wait_s":5},
        {"t":4.3,"type":"key","name":"Enter"}
    ]"#;
    let r = run_with("files-f2-enter", script, "5.2", fake, "dark");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 1, "F2 opened an inline rename: {:?}", r.log);
    assert_eq!(bodies[0]["action"], "rename");
    assert_eq!(bodies[0]["path"], "notes.txt");
    assert_eq!(bodies[0]["to"], "guide.txt");
    assert!(r.keyed("editor:guide.txt"), "Enter still opens the selected file in the editor: {:?}", r.texts());
}

#[test]
fn trash_confirm_names_a_folder_and_cancel_sends_nothing() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.8,"type":"secondary-click","key":"src"},
        {"t":2.2,"type":"tap","key":"files.delete"}
    ]"#;
    let r = run_client("trash-folder-confirm", script, "2.9");
    let texts = r.texts();
    assert!(texts.iter().any(|t| t.contains("Move “src” and everything inside it to the Trash?")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("This folder's contents go to the Trash too.")), "{texts:?}");
    assert!(r.keyed("confirm") || r.keyed("ok"), "the confirm dialog is shown");
    assert_eq!(file_bodies(&r).len(), 0, "confirming is required before the mutation");

    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.8,"type":"secondary-click","key":"src"},
        {"t":2.2,"type":"tap","key":"files.delete"},
        {"t":2.6,"type":"tap","key":"cancel"}
    ]"#;
    let r = run_client("trash-folder-cancel", script, "3.3");
    assert_eq!(file_bodies(&r).len(), 0, "Cancel sends no Trash request");
    assert!(r.keyed("src"), "the folder is still in the tree");
}

#[test]
fn trash_unavailable_keeps_the_dialog_and_never_deletes_permanently() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.8,"type":"secondary-click","key":"README.md"},
        {"t":2.2,"type":"tap","key":"files.delete"},
        {"t":2.6,"type":"tap","key":"ok"}
    ]"#;
    let r = run_with("trash-unavailable", script, "3.8", Fake::default_fake().trash_unavailable(), "dark");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 1, "one Trash request reached Core: {:?}", r.log);
    assert_eq!(bodies[0]["action"], "trash", "no permanent delete fallback");
    assert!(bodies.iter().all(|b| b["action"] != "delete"));
    let err = r.element("confirm-error").and_then(|e| e.get("text")).and_then(|t| t.as_str()).unwrap_or("");
    assert!(err.contains("Trash unavailable: trash is unavailable"), "the dialog stays open with the error: {err:?}");
    assert!(r.keyed("ok"), "the confirm dialog is still up");
    assert!(r.keyed("README.md"), "the entry was not removed");
}

#[test]
fn dirty_open_files_are_named_in_the_trash_confirm_and_their_tabs_survive() {
    let dirs = tree_with(vec![("", vec![Entry::file("notes.txt")])]);
    let fake = || Fake::default_fake().with_workspace(dirs.clone()).with_content("notes.txt", "one\ntwo\n");
    let open_and_type = r#"
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.7,"type":"tap","key":"notes.txt"},
        {"t":2.1,"type":"tap","key":"editor:notes.txt","wait_s":5},
        {"t":2.6,"type":"type","text":"UNSAVEDZ"},
        {"t":3.2,"type":"secondary-click","key":"notes.txt"},
        {"t":3.6,"type":"tap","key":"files.delete"}
    "#;
    let script = format!("[{open_and_type}]");
    let r = run_with("trash-dirty-confirm", &script, "4.4", fake(), "dark");
    let texts = r.texts();
    assert!(texts.iter().any(|t| t.contains("Unsaved changes in notes.txt stay open in its tab.")), "{texts:?}");
    assert_eq!(file_bodies(&r).len(), 0);

    let script = format!("[{open_and_type},{{\"t\":4.0,\"type\":\"tap\",\"key\":\"ok\"}}]");
    let r = run_with("trash-dirty-ok", &script, "5.0", fake(), "dark");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["action"], "trash");
    assert_eq!(bodies[0]["path"], "notes.txt");
    assert!(r.keyed("editor:notes.txt"), "the tab stays open: {:?}", r.texts());
    assert!(r.elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("tab-dirty:"))), "the tab stays dirty");
    assert!(r.texts().iter().any(|t| t.contains("UNSAVEDZ")), "the unsaved edit survives in the buffer: {:?}", r.texts());
    assert!(!r.keyed("notes.txt"), "the tree reread showed the entry gone");
}

#[test]
fn rename_remaps_the_open_tab_with_edits_and_undo_intact() {
    let dirs = tree_with(vec![("", vec![Entry::file("notes.txt")])]);
    let fake = || Fake::default_fake().with_workspace(dirs.clone()).with_content("notes.txt", "one\ntwo\n");
    let rename = r#"
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.7,"type":"tap","key":"notes.txt"},
        {"t":2.1,"type":"tap","key":"editor:notes.txt","wait_s":5},
        {"t":2.6,"type":"type","text":"MARKERZ"},
        {"t":3.2,"type":"secondary-click","key":"notes.txt"},
        {"t":3.6,"type":"tap","key":"files.rename"},
        {"t":4.0,"type":"type","text":"guide"},
        {"t":4.4,"type":"key","name":"Enter"}
    "#;
    let script = format!("[{rename}]");
    let r = run_with("rename-remap-dirty", &script, "5.4", fake(), "dark");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 1, "only the rename mutation: {:?}", r.log);
    assert_eq!(bodies[0]["to"], "guide.txt");
    assert!(r.keyed("editor:guide.txt"), "the tab follows the rename: {:?}", r.texts());
    assert!(!r.keyed("editor:notes.txt"), "the old tab identity is gone");
    assert!(r.elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("tab-dirty:"))), "unsaved edits survive the rename");
    assert!(r.texts().iter().any(|t| t.contains("MARKERZ")), "unsaved edits stay in the buffer: {:?}", r.texts());

    let script = format!("[{rename},{{\"t\":5.2,\"type\":\"tap\",\"key\":\"editor:guide.txt\",\"wait_s\":5}},{{\"t\":5.8,\"type\":\"key\",\"name\":\"z\",\"cmd\":true}}]");
    let r = run_with("rename-remap-undo", &script, "6.6", fake(), "dark");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 1, "only the rename mutation: {:?}", r.log);
    assert_eq!(bodies[0]["to"], "guide.txt");
    assert!(r.keyed("editor:guide.txt"), "the tab follows the rename: {:?}", r.texts());
    assert!(!r.keyed("editor:notes.txt"), "the old tab identity is gone");
    let joined = r.texts().join("\n");
    assert!(joined.contains("one") && !joined.contains("MARKERZ"), "undo history followed the renamed buffer: {joined:?}");
}

#[test]
fn folder_move_remaps_open_tabs_below_it_with_unsaved_edits() {
    let dirs = tree_with(vec![
        ("", vec![Entry::dir("src"), Entry::dir("docs")]),
        ("src", vec![Entry::file("main.rs")]),
        ("docs", vec![]),
    ]);
    let fake = Fake::default_fake().with_workspace(dirs).with_content("src/main.rs", "fn main() {}\n");
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.7,"type":"tap","key":"src"},
        {"t":2.1,"type":"tap","key":"src/main.rs"},
        {"t":2.5,"type":"tap","key":"editor:src/main.rs","wait_s":5},
        {"t":2.9,"type":"type","text":"UNSAVEDF"},
        {"t":3.5,"type":"drag","key":"src","to":"docs","dur":0.2},
        {"t":4.2,"type":"tap","key":"ok"}
    ]"#;
    let r = run_with("folder-move-remap", script, "5.2", fake, "dark");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 1, "the confirmed folder move is one rename: {:?}", r.log);
    assert_eq!(bodies[0]["action"], "rename");
    assert_eq!(bodies[0]["path"], "src");
    assert_eq!(bodies[0]["to"], "docs/src");
    assert!(r.keyed("editor:docs/src/main.rs"), "the open tab follows the moved folder: {:?}", r.texts());
    assert!(!r.keyed("editor:src/main.rs"));
    assert!(r.texts().iter().any(|t| t.contains("UNSAVEDF")), "unsaved edits survive the folder move: {:?}", r.texts());
    assert!(r.elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("tab-dirty:"))), "the moved tab is still dirty");
}

#[test]
fn duplicate_copies_a_file_beside_itself_and_reports_the_new_name() {
    let dirs = tree_with(vec![
        ("", vec![Entry::dir("src"), Entry::file("README.md")]),
        ("src", vec![Entry::file("main.rs")]),
    ]);
    let fake = Fake::default_fake().with_workspace(dirs);
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.7,"type":"tap","key":"src"},
        {"t":2.2,"type":"secondary-click","key":"src/main.rs"},
        {"t":2.6,"type":"tap","key":"files.duplicate"},
        {"t":3.6,"type":"secondary-click","key":"src/main copy.rs","wait_s":5}
    ]"#;
    let r = run_with("files-duplicate", script, "4.4", fake, "dark");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 1, "one duplicate mutation: {:?}", r.log);
    assert_eq!(bodies[0]["action"], "duplicate");
    assert_eq!(bodies[0]["path"], "src/main.rs");
    assert!(r.keyed("src/main copy.rs"), "the copy appears beside the original: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| t.contains("Duplicated main copy.rs")), "the notice names the copy: {:?}", r.texts());
}

#[test]
fn copy_relative_path_collapse_all_and_open_in_terminal() {
    let dirs = tree_with(vec![
        ("", vec![Entry::dir("src"), Entry::dir("docs"), Entry::file("README.md")]),
        ("src", vec![Entry::file("main.rs")]),
        ("docs", vec![]),
    ]);
    let fake = || Fake::default_fake().with_workspace(dirs.clone());
    let copy = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.7,"type":"tap","key":"src"},
        {"t":2.2,"type":"secondary-click","key":"src/main.rs"},
        {"t":2.6,"type":"tap","key":"copy.file_relative_path"}
    ]"#;
    let r = run_with("files-copy-relative", copy, "3.4", fake(), "dark");
    assert!(r.texts().contains(&"Copied relative path"), "Copy Relative Path shows its notice: {:?}", r.texts());

    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.7,"type":"tap","key":"src"},
        {"t":2.2,"type":"tap","key":"files-collapse-all"},
        {"t":2.8,"type":"secondary-click","key":"src"},
        {"t":3.2,"type":"tap","key":"files.open_terminal"},
        {"t":3.9,"type":"secondary-click","key":"README.md"},
        {"t":4.3,"type":"tap","key":"files.open_terminal"}
    ]"#;
    let r = run_with("files-collapse-terminal", script, "5.3", fake(), "dark");
    assert!(!r.keyed("src/main.rs"), "Collapse all folds the folder: {:?}", r.texts());
    assert!(r.keyed("src"), "Collapse all leaves the folder row itself");
    let terms = terminal_bodies(&r);
    assert_eq!(terms.len(), 2, "two terminals started: {:?}", r.log);
    assert_eq!(terms[0]["project_id"], "p1");
    assert_eq!(terms[0]["workspace"], "/tmp/nexus-rune-files/src");
    assert_eq!(terms[1]["workspace"], "/tmp/nexus-rune-files");
}

#[test]
fn drag_file_to_a_folder_moves_at_once_and_the_notice_undo_renames_it_back() {
    let dirs = tree_with(vec![
        ("", vec![Entry::dir("src"), Entry::dir("dest"), Entry::file("README.md")]),
        ("src", vec![]),
        ("dest", vec![]),
    ]);
    let fake = Fake::default_fake().with_workspace(dirs);
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.7,"type":"tap","key":"dest"},
        {"t":2.2,"type":"drag","key":"README.md","to":"dest","dur":0.2},
        {"t":3.2,"type":"tap","key":"files-undo","wait_s":5},
        {"t":4.2,"type":"secondary-click","key":"README.md","wait_s":5}
    ]"#;
    let r = run_with("drag-file-undo", script, "5.2", fake, "dark");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 2, "move then undo: {:?}", r.log);
    assert_eq!(bodies[0]["action"], "rename");
    assert_eq!(bodies[0]["path"], "README.md");
    assert_eq!(bodies[0]["to"], "dest/README.md");
    assert_eq!(bodies[1]["action"], "rename");
    assert_eq!(bodies[1]["path"], "dest/README.md");
    assert_eq!(bodies[1]["to"], "README.md");
    assert!(r.keyed("README.md"), "the file is back at the root");
    assert!(!r.keyed("dest/README.md"), "it is no longer in dest");
    assert!(!r.keyed("files-undo-notice"), "the undo notice is cleared after success");
}

#[test]
fn drag_file_to_the_root_area_works_and_drops_refuse_descendants_and_existing_names() {
    let root_dirs = tree_with(vec![
        ("", vec![Entry::dir("dest")]),
        ("dest", vec![Entry::file("notes.txt")]),
    ]);
    let fake = Fake::default_fake().with_workspace(root_dirs).with_content("dest/notes.txt", "root drop\n");
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.7,"type":"tap","key":"dest"},
        {"t":2.2,"type":"drag","key":"dest/notes.txt","to":"files-blank","dur":0.2},
        {"t":3.2,"type":"tap","key":"files-undo","wait_s":5}
    ]"#;
    let r = run_with("drag-root-area", script, "4.2", fake, "dark");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 2, "root drop then undo: {:?}", r.log);
    assert_eq!(bodies[0]["to"], "notes.txt", "the blank root area targets the workspace root");
    assert_eq!(bodies[1]["to"], "dest/notes.txt");

    let dirs = tree_with(vec![
        ("", vec![Entry::dir("src"), Entry::dir("docs"), Entry::file("README.md")]),
        ("src", vec![Entry::dir("ui")]),
        ("src/ui", vec![Entry::file("deep.rs")]),
        ("docs", vec![Entry::file("README.md")]),
    ]);
    let fake = || Fake::default_fake().with_workspace(dirs.clone());
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.7,"type":"tap","key":"src"},
        {"t":2.2,"type":"drag","key":"src","to":"src/ui","dur":0.2}
    ]"#;
    let r = run_with("drag-refuse-descendant", script, "3.0", fake(), "dark");
    assert_eq!(file_bodies(&r).len(), 0, "a folder cannot move into its descendant");
    assert!(r.texts().contains(&"Cannot move a folder into itself."), "{:?}", r.texts());

    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.7,"type":"tap","key":"docs"},
        {"t":2.2,"type":"drag","key":"README.md","to":"docs","dur":0.2}
    ]"#;
    let r = run_with("drag-refuse-existing", script, "3.0", fake(), "dark");
    assert_eq!(file_bodies(&r).len(), 0, "a move refuses an existing destination name");
    assert!(r.texts().contains(&"“README.md” already exists there."), "{:?}", r.texts());
}

#[test]
fn dragging_a_folder_confirms_before_moving_and_cancel_sends_nothing() {
    let dirs = tree_with(vec![
        ("", vec![Entry::dir("src"), Entry::dir("dest")]),
        ("src", vec![Entry::file("main.rs")]),
        ("dest", vec![]),
    ]);
    let fake = || Fake::default_fake().with_workspace(dirs.clone());
    let drag = r#"
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.7,"type":"tap","key":"dest"},
        {"t":2.2,"type":"drag","key":"src","to":"dest","dur":0.2}
    "#;
    let script = format!("[{drag}]");
    let r = run_with("drag-folder-confirm", &script, "3.2", fake(), "dark");
    assert_eq!(file_bodies(&r).len(), 0, "a folder move waits for confirmation");
    assert!(r.texts().iter().any(|t| t.contains("Move “src” into dest? Its contents move with it.")), "{:?}", r.texts());

    let script = format!("[{drag},{{\"t\":3.2,\"type\":\"tap\",\"key\":\"cancel\"}}]");
    let r = run_with("drag-folder-cancel", &script, "4.0", fake(), "dark");
    assert_eq!(file_bodies(&r).len(), 0, "Cancel sends no folder move");
    assert!(r.keyed("src"));

    let script = format!("[{drag},{{\"t\":3.2,\"type\":\"tap\",\"key\":\"ok\"}}]");
    let r = run_with("drag-folder-ok", &script, "4.4", fake(), "dark");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 1, "confirming sends the folder move: {:?}", r.log);
    assert_eq!(bodies[0]["action"], "rename");
    assert_eq!(bodies[0]["path"], "src");
    assert_eq!(bodies[0]["to"], "dest/src");
}

#[test]
fn dragging_over_a_collapsed_folder_highlights_it_and_expands_after_700_ms() {
    let dirs = tree_with(vec![
        ("", vec![Entry::file("README.md"), Entry::dir("dest")]),
        ("dest", vec![Entry::file("notes.txt")]),
    ]);
    let fake = Fake::default_fake().with_workspace(dirs);
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.5,"type":"move","key":"README.md"},
        {"t":1.6,"type":"down","key":"README.md"},
        {"t":1.9,"type":"move","key":"dest"}
    ]"#;
    let r = run_with("drag-hover-expand", script, "2.75", fake, "dark");
    assert_eq!(file_bodies(&r).len(), 0, "the held drag has not dropped");
    assert!(r.log.iter().any(|l| l == "GET /api/project/p1/files?path=dest"), "hover expansion loaded the folder: {:?}", r.log);
    assert!(r.keyed("dest/notes.txt"), "the collapsed folder expanded after 700 ms: {:?}", r.texts());
    let fill = r.element("dest").and_then(|e| e.get("fill")).and_then(|f| f.as_str()).unwrap_or("");
    assert!(!fill.is_empty() && fill != "#00000000", "the drop target is highlighted: fill={fill:?}");
}

#[test]
fn undo_of_a_move_whose_old_name_is_taken_reports_the_error_and_keeps_the_notice() {
    let dirs = tree_with(vec![
        ("", vec![Entry::dir("dest"), Entry::file("README.md")]),
        ("dest", vec![]),
    ]);
    let fake = Fake::default_fake().with_workspace(dirs).recreate_root_after_move("README.md");
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.7,"type":"tap","key":"dest"},
        {"t":2.2,"type":"drag","key":"README.md","to":"dest","dur":0.2},
        {"t":3.2,"type":"tap","key":"files-undo","wait_s":5}
    ]"#;
    let r = run_with("drag-undo-conflict", script, "4.4", fake, "dark");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 2, "move then attempted undo: {:?}", r.log);
    assert_eq!(bodies[1]["path"], "dest/README.md");
    assert_eq!(bodies[1]["to"], "README.md");
    assert!(r.texts().iter().any(|t| t.contains("Undo failed: destination already exists")), "{:?}", r.texts());
    assert!(r.keyed("files-undo-notice"), "the notice stays for another try after a refused undo");
}

#[test]
fn auto_reveal_is_off_by_default_and_when_on_expands_the_active_file_without_taking_focus() {
    let dirs = tree_with(vec![
        ("", vec![Entry::dir("src")]),
        ("src", vec![Entry::dir("deep")]),
        ("src/deep", vec![Entry::file("notes.txt")]),
    ]);
    let fake = || Fake::default_fake().with_workspace(dirs.clone()).with_content("src/deep/notes.txt", "auto reveal\n");
    let base = r#"
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.7,"type":"tap","key":"src"},
        {"t":2.1,"type":"tap","key":"src/deep"},
        {"t":2.5,"type":"tap","key":"src/deep/notes.txt"},
        {"t":3.0,"type":"tap","key":"files-collapse-all"}
    "#;
    let script = format!("[{base}]");
    let off = run_with("auto-reveal-off", &script, "3.8", fake(), "dark");
    assert!(!off.keyed("src/deep/notes.txt"), "auto-reveal is off by default: {:?}", off.texts());

    let script = format!("[{base},{{\"t\":3.4,\"type\":\"tap\",\"key\":\"Settings\"}},{{\"t\":4.0,\"type\":\"tap\",\"key\":\"editor\"}},{{\"t\":4.5,\"type\":\"tap\",\"key\":\"editor.auto_reveal-switch\"}},{{\"t\":5.0,\"type\":\"tap\",\"key\":\"settings-back\"}},{{\"t\":5.5,\"type\":\"tap\",\"key\":\"Files\"}}]");
    let on = run_with("auto-reveal-on", &script, "6.8", fake(), "dark");
    assert!(on.keyed("src/deep/notes.txt"), "auto-reveal expands the active file: {:?}", on.texts());
    assert!(on.keyed("editor:src/deep/notes.txt"), "the active tab stays open: {:?} focus={:?}", on.texts(), on.focused_key());
    assert_ne!(on.focused_key(), Some("src/deep/notes.txt"), "auto-reveal does not focus the tree row");
    assert_ne!(on.focused_key(), Some("file-inline-input"));
}

const OPEN_EXTRA: &str = r#"
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.8,"type":"tap","key":"files-open-folder"},
        {"t":2.4,"type":"key","name":"a","cmd":true},
        {"t":2.6,"type":"type","text":"/tmp/outside"},
        {"t":3.5,"type":"tap","key":"open-folder-open"}
"#;

#[test]
fn open_folder_dialog_completes_from_fs_list_and_opens_files_as_host_tabs() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.8,"type":"tap","key":"files-open-folder"}
    ]"#;
    let r = run_client("open-folder-dialog", script, "2.9");
    assert!(r.keyed("open-folder-input"), "the typed-path dialog opened");
    assert!(r.keyed("open-folder-entry-0"), "completion listed a folder: {:?}", r.texts());
    assert!(r.texts().contains(&"outside"), "the completion entry names the folder: {:?}", r.texts());
    assert!(r.keyed("open-folder-browse"), "the native picker button is available on desktop");
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/fs/list?path=")), "completion asked /api/fs/list: {:?}", r.log);

    let script = format!("[{OPEN_EXTRA},{{\"t\":4.4,\"type\":\"tap\",\"key\":\"/tmp/outside/notes.txt\",\"wait_s\":5}},{{\"t\":5.2,\"type\":\"secondary-click\",\"key\":\"/tmp/outside/notes.txt\",\"wait_s\":5}}]");
    let r = run_client("open-folder-host-tab", &script, "6.2");
    assert!(r.keyed("extra-folder-header"), "the outside folder is a section under the tree: {:?}", r.texts());
    assert!(r.keyed("/tmp/outside/notes.txt"), "the host file is listed: {:?}", r.texts());
    assert!(r.keyed("/tmp/outside/sub"), "host folders are listed");
    let help = r.element("extra-folder-header").and_then(|e| e.get("help")).and_then(|h| h.as_str()).unwrap_or("");
    assert!(help.contains("no search, file watching or Git badges"), "the header tooltip says what the extra section lacks: {help:?}");
    assert!(r.log.iter().any(|l| l.starts_with("GET /api/fs/file?path=%2Ftmp%2Foutside%2Fnotes.txt")), "opening a host file reads /api/fs/file: {:?}", r.log);
    assert!(r.keyed("editor:notes.txt"), "the host file opens as a tab: {:?} keys={:?}", r.texts(), r.elements.iter().filter_map(|e| e.get("key").and_then(|k| k.as_str())).filter(|k| k.contains("note") || k.contains("host") || k.contains("editor")).collect::<Vec<_>>());
    assert!(r.texts().iter().any(|t| t.contains("host notes")), "the host content is shown: {:?}", r.texts());
    assert!(r.keyed("files.duplicate") && r.keyed("copy.file_relative_path"), "the host file menu offers host mutations and Copy Relative Path");
    assert!(!r.keyed("files.open_terminal"), "a host file cannot start a workspace terminal");
}

#[test]
fn extra_folder_host_mutations_refresh_and_the_button_refreshes_both_sections() {
    let script = format!(r#"[{OPEN_EXTRA},
        {{"t":4.2,"type":"secondary-click","key":"extra-folder-header","wait_s":5}},
        {{"t":4.6,"type":"tap","key":"files.new_file"}},
        {{"t":4.9,"type":"type","text":"new.txt"}},
        {{"t":5.4,"type":"key","name":"Enter"}},
        {{"t":6.2,"type":"secondary-click","key":"/tmp/outside/notes.txt","wait_s":5}},
        {{"t":6.6,"type":"tap","key":"files.duplicate"}},
        {{"t":7.4,"type":"tap","key":"/tmp/outside/sub","wait_s":5}},
        {{"t":8.0,"type":"tap","key":"/tmp/outside/sub"}},
        {{"t":8.4,"type":"tap","key":"/tmp/outside/sub"}},
        {{"t":8.9,"type":"tap","key":"files-refresh"}}
    ]"#);
    let r = run_client("extra-mutations", &script, "9.8");
    let bodies = host_bodies(&r);
    assert_eq!(bodies.len(), 2, "create and duplicate went to /api/fs/mutate: {:?}", r.log);
    assert_eq!(bodies[0]["action"], "create_file");
    assert_eq!(bodies[0]["path"], "/tmp/outside/new.txt");
    assert_eq!(bodies[1]["action"], "duplicate");
    assert_eq!(bodies[1]["path"], "/tmp/outside/notes.txt");
    assert!(r.keyed("/tmp/outside/new.txt"), "the created host file is listed after its mutation reloads: {:?}", r.texts());
    assert!(r.keyed("/tmp/outside/notes copy.txt"), "the duplicated host file is listed: {:?}", r.texts());
    let sub_expands = r.log.iter().filter(|l| l.as_str() == "GET /api/fs/list?path=%2Ftmp%2Foutside%2Fsub").count();
    assert!(sub_expands >= 2, "expanding a host folder asks /api/fs/list again: {sub_expands} {:?}", r.log);
    assert!(r.keyed("/tmp/outside/sub/deep.txt"), "the host subfolder expands: {:?}", r.texts());
    let extra_gets = r.log.iter().filter(|l| l.as_str() == "GET /api/fs/list?path=%2Ftmp%2Foutside").count();
    assert!(extra_gets >= 4, "own mutations, expands and Refresh reread the host root: {extra_gets} {:?}", r.log);
    let root_gets = r.log.iter().filter(|l| l.as_str() == "GET /api/project/p1/files?path=").count();
    assert!(root_gets >= 2, "Refresh also rereads the workspace tree: {root_gets} {:?}", r.log);
}

#[test]
fn host_rename_and_trash_remap_dirty_host_tabs_and_keep_them_open() {
    let prefix = format!(r#"{OPEN_EXTRA},
        {{"t":4.3,"type":"tap","key":"/tmp/outside/notes.txt","wait_s":5}},
        {{"t":4.7,"type":"tap","key":"editor:notes.txt","wait_s":5}},
        {{"t":5.1,"type":"type","text":"HOSTMARK"}},
        {{"t":5.6,"type":"secondary-click","key":"/tmp/outside/notes.txt","wait_s":5}},
        {{"t":6.0,"type":"tap","key":"files.rename"}},
        {{"t":6.3,"type":"type","text":"renamed"}},
        {{"t":6.8,"type":"key","name":"Enter"}},
        {{"t":7.5,"type":"secondary-click","key":"/tmp/outside/renamed.txt","wait_s":5}},
        {{"t":7.9,"type":"tap","key":"files.delete"}}"#);
    let script = format!("[{prefix}]");
    let r = run_client("host-rename-trash-confirm", &script, "8.6");
    assert!(r.keyed("editor:renamed.txt"), "the host tab follows the rename: {:?}", r.texts());
    assert!(!r.keyed("editor:notes.txt"), "the old host tab identity is gone");
    assert!(r.texts().iter().any(|t| t.contains("HOSTMARK")), "unsaved host edits survive the rename: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| t.contains("Unsaved changes in /tmp/outside/renamed.txt stay open in its tab.")), "the host Trash confirm names the dirty open file: {:?}", r.texts());
    let bodies = host_bodies(&r);
    assert_eq!(bodies.len(), 1, "only the rename sent before confirmation: {:?}", bodies);
    assert_eq!(bodies[0]["action"], "rename");
    assert_eq!(bodies[0]["path"], "/tmp/outside/notes.txt");
    assert_eq!(bodies[0]["to"], "/tmp/outside/renamed.txt");

    let script = format!("[{prefix},{{\"t\":8.4,\"type\":\"tap\",\"key\":\"ok\"}}]");
    let r = run_client("host-rename-trash-ok", &script, "9.6");
    let bodies = host_bodies(&r);
    assert_eq!(bodies.len(), 2, "rename then Trash: {:?}", bodies);
    assert_eq!(bodies[1]["action"], "trash");
    assert_eq!(bodies[1]["path"], "/tmp/outside/renamed.txt");
    assert!(r.keyed("editor:renamed.txt"), "the host tab stays open after Trash");
    assert!(r.texts().iter().any(|t| t.contains("HOSTMARK")), "the unsaved host edit survives Trash: {:?}", r.texts());
    assert!(!r.keyed("/tmp/outside/renamed.txt"), "the host tree no longer lists the trashed file");
}

#[test]
fn an_extra_folder_is_removed_from_its_menu_and_remembered_per_session() {
    let script = format!("[{OPEN_EXTRA},{{\"t\":4.2,\"type\":\"secondary-click\",\"key\":\"extra-folder-header\",\"wait_s\":5}},{{\"t\":4.7,\"type\":\"tap\",\"key\":\"files.remove_folder\"}}]");
    let r = run_client("extra-remove", &script, "5.6");
    assert!(!r.keyed("extra-folder-header"), "the added folder section is gone: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| t.contains("Removed folder /tmp/outside")), "{:?}", r.texts());

    let script = format!("[{OPEN_EXTRA},{{\"t\":4.2,\"type\":\"tap\",\"key\":\"Sessions\"}},{{\"t\":4.8,\"type\":\"tap\",\"key\":\"s2\",\"wait_s\":5}},{{\"t\":5.5,\"type\":\"tap\",\"key\":\"Files\",\"wait_s\":5}}]");
    let s2 = run_with("extra-session-s2", &script, "6.4", Fake::default_fake().two_sessions(), "dark");
    assert!(!s2.keyed("extra-folder-header"), "the outside folder is not shown in another session: {:?}", s2.texts());

    let script = format!("[{OPEN_EXTRA},{{\"t\":4.2,\"type\":\"tap\",\"key\":\"Sessions\"}},{{\"t\":4.8,\"type\":\"tap\",\"key\":\"s2\",\"wait_s\":5}},{{\"t\":5.5,\"type\":\"tap\",\"key\":\"s1\",\"wait_s\":5}},{{\"t\":6.2,\"type\":\"tap\",\"key\":\"Files\",\"wait_s\":5}}]");
    let back = run_with("extra-session-back", &script, "7.2", Fake::default_fake().two_sessions(), "dark");
    assert!(back.keyed("extra-folder-header"), "the outside folder is remembered for its session: {:?}", back.texts());
}

#[test]
fn untrusted_clients_get_the_local_only_notice_for_outside_folders() {
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.8,"type":"tap","key":"files-open-folder"}
    ]"#;
    let r = run_with("extra-local-only-dialog", script, "2.9", Fake::default_fake().host_local_only(), "dark");
    let notice = r.element("open-folder-local-only").and_then(|e| e.get("text")).and_then(|t| t.as_str()).unwrap_or("");
    assert_eq!(notice, "This only works on the machine Core runs on");
    assert!(!r.keyed("open-folder-entries"));

    let script = format!("[{OPEN_EXTRA}]");
    let r = run_with("extra-local-only-commit", &script, "4.5", Fake::default_fake().host_local_only(), "dark");
    let notice = r.element("open-folder-local-only").and_then(|e| e.get("text")).and_then(|t| t.as_str()).unwrap_or("");
    assert_eq!(notice, "This only works on the machine Core runs on");
    assert!(!r.keyed("extra-folder-header"), "no outside folder is added on an untrusted client");
    assert!(r.texts().iter().any(|t| t.contains("This only works on the machine Core runs on")), "{:?}", r.texts());
}

#[test]
fn a_server_rename_error_stays_under_the_inline_row_and_keeps_the_text() {
    let fake = Fake::default_fake().reject_rename_to("GUIDE.md");
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.8,"type":"secondary-click","key":"README.md"},
        {"t":2.2,"type":"tap","key":"files.rename"},
        {"t":2.5,"type":"type","text":"GUIDE"},
        {"t":2.9,"type":"key","name":"Enter"}
    ]"#;
    let r = run_with("inline-server-error", script, "3.8", fake, "dark");
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 1, "the rename reached Core: {:?}", r.log);
    assert_eq!(bodies[0]["to"], "GUIDE.md");
    assert!(r.keyed("file-inline-input"), "the inline row stays open");
    assert_eq!(r.element("file-inline-error").and_then(|e| e.get("text")).and_then(|t| t.as_str()), Some("destination already exists"));
    assert!(r.texts().iter().any(|t| t.contains("GUIDE.md")), "the typed text is kept: {:?}", r.texts());
}

#[test]
fn stale_root_replies_after_a_root_switch_are_dropped() {
    let fake = Fake::default_fake()
        .delay_worktree(1200)
        .worktree_entries(vec![Entry::file("stale-session.txt")]);
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":2.0,"type":"tap","key":"files-root"},
        {"t":2.5,"type":"tap","key":"files-root"}
    ]"#;
    let r = run_with("stale-root", script, "4.2", fake, "dark");
    assert!(r.log.iter().any(|l| l == "WORKTREE_REPLY"), "the delayed reply arrived: {:?}", r.log);
    assert!(!r.keyed("stale-session.txt"), "the stale worktree listing did not replace the project tree: {:?}", r.texts());
    assert!(r.keyed("README.md"), "the current project listing is still shown");
}

#[test]
fn a_watch_refresh_during_an_inline_edit_keeps_the_text_and_commits_it() {
    let fake = Fake::default_fake().changed_after("GET /api/project/p1/file?path=README.md", 1600);
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.6,"type":"tap","key":"README.md"},
        {"t":2.0,"type":"secondary-click","key":"README.md"},
        {"t":2.4,"type":"tap","key":"files.new_file"},
        {"t":2.8,"type":"type","text":"draft.txt"},
        {"t":4.2,"type":"key","name":"Enter"}
    ]"#;
    let r = run_with("watch-inline-edit", script, "4.9", fake, "dark");
    assert!(r.log.iter().any(|l| l == "CHANGED_SENT"), "files.changed fired while the inline row was open: {:?}", r.log);
    let root_gets = r.log.iter().filter(|l| l.as_str() == "GET /api/project/p1/files?path=").count();
    assert!(root_gets >= 2, "the watch event reread the workspace tree: {root_gets} {:?}", r.log);
    let bodies = file_bodies(&r);
    assert_eq!(bodies.len(), 1, "the inline text survived and Enter committed it: {:?}", bodies);
    assert_eq!(bodies[0]["action"], "create_file");
    assert_eq!(bodies[0]["path"], "draft.txt");
}

#[test]
fn a_watch_refresh_during_an_inline_error_keeps_the_error_and_its_text() {
    let fake = Fake::default_fake().changed_after("GET /api/project/p1/file?path=README.md", 1600);
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.6,"type":"tap","key":"README.md"},
        {"t":2.0,"type":"secondary-click","key":"README.md"},
        {"t":2.4,"type":"tap","key":"files.rename"},
        {"t":2.7,"type":"key","name":"a","cmd":true},
        {"t":2.8,"type":"type","text":"x/y"},
        {"t":3.1,"type":"key","name":"Enter"}
    ]"#;
    let r = run_with("watch-inline-error", script, "4.2", fake, "dark");
    assert!(r.log.iter().any(|l| l == "CHANGED_SENT"), "files.changed fired: {:?}", r.log);
    assert!(r.keyed("file-inline-input"), "the inline row survives the refresh");
    assert_eq!(r.element("file-inline-error").and_then(|e| e.get("text")).and_then(|t| t.as_str()), Some("A name cannot contain a path separator."));
    assert!(r.texts().iter().any(|t| *t == "x/y" || t.contains("x/y")), "the typed text survives the refresh: {:?}", r.texts());
    assert_eq!(file_bodies(&r).len(), 0, "no mutation was sent for the invalid name");
}

#[test]
fn finder_file_drops_do_not_move_tree_entries() {
    let dirs = tree_with(vec![
        ("", vec![Entry::file("README.md"), Entry::dir("dest")]),
        ("dest", vec![]),
    ]);
    let fake = Fake::default_fake().with_workspace(dirs);
    let script = r#"[
        {"t":1.2,"type":"tap","key":"Files"},
        {"t":1.7,"type":"tap","key":"dest"},
        {"t":2.2,"drop_files":{"paths":["/tmp/finder.txt"],"key":"dest","hover":0.2}}
    ]"#;
    let r = run_with("finder-drop", script, "3.2", fake, "dark");
    assert_eq!(file_bodies(&r).len(), 0, "a Finder file drop never renames tree entries: {:?}", r.log);
    assert!(r.keyed("README.md"), "the dragged-looking tree file stays in place");
    assert!(!r.keyed("/tmp/finder.txt"));
}

fn run_snap(name: &str, script: &str, at: &str, fake: Fake, theme: &str, out_dir: &std::path::Path) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    let f = fake.clone();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let log = seen.clone();
            let fake = f.clone();
            thread::spawn(move || answer(conn, log, fake));
        }
    });
    let dir = std::env::temp_dir().join(format!("nexus-rune-snap-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tree = dir.join("tree.json");
    let snap = dir.join("shot.png");
    let script_file = dir.join("script.json");
    std::fs::write(&script_file, script).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", at, "--size", "1200x800", "--theme", theme, "--snap"]).arg(&snap)
        .arg("--tree").arg(&tree)
        .arg("--script").arg(&script_file)
        .env("NEXUS_URL", &url).env("NEXUS_RUNE_SESSION", "s1").env("NEXUS10_HOME", &dir)
        .output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
    std::fs::create_dir_all(out_dir).unwrap();
    std::fs::copy(&snap, out_dir.join(format!("{name}.png"))).expect("copy screenshot");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "captures screenshots when NEXUS_RUNE_FILES_SNAP_DIR is set"]
fn capture_explorer_screenshots() {
    let Ok(out) = std::env::var("NEXUS_RUNE_FILES_SNAP_DIR") else { return };
    let out = std::path::PathBuf::from(out);
    let drag_tree = tree_with(vec![
        ("", vec![Entry::dir("dest"), Entry::dir("src"), Entry::file("README.md")]),
        ("dest", vec![Entry::file("notes.txt")]),
        ("src", vec![Entry::file("main.rs")]),
    ]);
    for (theme, suffix) in [("dark", "dark"), ("light", "light")] {
        let create = r#"[
            {"t":1.2,"type":"tap","key":"Files"},
            {"t":1.8,"type":"secondary-click","key":"README.md"},
            {"t":2.2,"type":"tap","key":"files.new_file"},
            {"t":2.6,"type":"type","text":"notes.txt"}
        ]"#;
        run_snap(&format!("inline-create-{suffix}"), create, "3.3", Fake::default_fake(), theme, &out);

        let rename_error = r#"[
            {"t":1.2,"type":"tap","key":"Files"},
            {"t":1.8,"type":"secondary-click","key":"README.md"},
            {"t":2.2,"type":"tap","key":"files.rename"},
            {"t":2.5,"type":"type","text":"GUIDE"},
            {"t":2.9,"type":"key","name":"Enter"}
        ]"#;
        run_snap(&format!("inline-rename-error-{suffix}"), rename_error, "3.8", Fake::default_fake().reject_rename_to("GUIDE.md"), theme, &out);

        let drag = r#"[
            {"t":1.2,"type":"tap","key":"Files"},
            {"t":1.5,"type":"move","key":"README.md"},
            {"t":1.6,"type":"down","key":"README.md"},
            {"t":1.9,"type":"move","key":"dest"}
        ]"#;
        run_snap(&format!("drag-target-{suffix}"), drag, "2.15", Fake::default_fake().with_workspace(drag_tree.clone()), theme, &out);

        let trash = r#"[
            {"t":1.2,"type":"tap","key":"Files"},
            {"t":1.8,"type":"secondary-click","key":"src"},
            {"t":2.2,"type":"tap","key":"files.delete"}
        ]"#;
        run_snap(&format!("trash-confirm-{suffix}"), trash, "3.0", Fake::default_fake(), theme, &out);

        let extra = format!(r#"[{OPEN_EXTRA},{{"t":4.2,"type":"tap","key":"/tmp/outside/sub","wait_s":5}}]"#);
        run_snap(&format!("extra-folder-{suffix}"), &extra, "5.2", Fake::default_fake(), theme, &out);
    }
}
