//! File tabs and the Git tree against a fake Core: a short text file fills its tab, images come from
//! `/file/raw`, 415 answers become the shared info card, and Git changes render as a nested tree.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

const PROJECT: &str = "/tmp/nexus-rune-file-views";
const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Files","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false,"directory":"/tmp/nexus-rune-file-views"}"#;
const FILES: &str = r#"{"path":"","entries":[
    {"name":"short.txt","kind":"file"},
    {"name":"long.txt","kind":"file"},
    {"name":"edit.txt","kind":"file"},
    {"name":"stale.txt","kind":"file"},
    {"name":"hero.svg","kind":"file"},
    {"name":"binary.bin","kind":"file"},
    {"name":"big.txt","kind":"file"},
    {"name":"clip.mp4","kind":"file"},
    {"name":"broken.mp4","kind":"file"},
    {"name":"pic.png","kind":"file"},
    {"name":"anim.gif","kind":"file"},
    {"name":"sound.wav","kind":"file"},
    {"name":"broken.ogg","kind":"file"},
    {"name":"doc.pdf","kind":"file"}
]}"#;
const CLIP: &[u8] = include_bytes!("../assets/fixtures/rgbw.mp4");
const PIC: &[u8] = include_bytes!("../assets/fixtures/clipboard.png");
const WAV: &[u8] = include_bytes!("../assets/fixtures/nexus_positive.wav");
const ANIM_GIF_B64: &str = "R0lGODlheABQAIEAAP///yts/wAAAAAAACH/C05FVFNDQVBFMi4wAwEAAAAh+QQAFAAAACwAAAAAeABQAAAI/wADCBxIsKDBgwgTKlzIsKHDhxAjSpxIsaLFixgzatzIsaPHjyBDihxJsqTJkyhTqlzJsqXLlzBjypzJs6bNmzhz6tzJs6fPn0CDCh1KtGhKAEiTJjVqUqnTp0xBPp0KNapGqlirWq2YtavSrRS9ikUKNuLYs2Udnl2bduHat20Rvp0b1+BcuHUH3qWbN8BevHX/8o0rGHDbwmwJI06cdjHjso7RHo4sVjHlrpYvY82seSrnzk4/g14qGnTe0VonoyYdeDWAvn5dw449ejZt07Zr2xbYeTfBy74LRg5uFzHxg4WPJ7yrnKHk5mqpQp9Ovbr169iza9/Ovbv37+DDiwkfT768+fM6AwIAIfkEARQAAgAsAAAAAHgAUACB////8qZaAAAAAAAACP8AAwgcSLCgwYMIEypcyLChw4cQI0qcSLGixYsYM2rcyLGjx48gQ4ocSbKkyZMoU6pcybKly5cwY8qcSbOmzZs4c+rcybOnz59AgwodSrRoSgFIkyY1alKp06dMQT6dCjWqRqpYq1qtmLWr0q0UvYpFCjbi2LNlHZ5dm3bh2rdtEb6dG9fgXLh1B96lmzfAXrx1//KNKxhw28JsCSNOnHYx47KO0R6OLFYx5a6WL2PNrHkq585OP4NeKhp03tFaJ6MmHXi1gL5+XcOOPXo2bdO2a9sW2Hk3wcu+C0YObhcx8YOFjye8q5yh5OZqqUKfTr269evYs2vfzr279+/gw4sJH0++vPnzOgMCADs=";
const SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="640" height="360" viewBox="0 0 640 360"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#2b6cff"/><stop offset="1" stop-color="#f2a65a"/></linearGradient></defs><rect width="640" height="360" fill="url(#g)"/><circle cx="470" cy="120" r="64" fill="#ffffff" fill-opacity="0.35"/><rect x="48" y="250" width="320" height="18" rx="9" fill="#ffffff" fill-opacity="0.55"/></svg>"##;
const GIT: &str = r#"{"worktree":"/tmp/nexus-rune-file-views","branch":"main","changes":[
    {"path":"src/ui/button.tsx","status":"M ","staged":true,"unstaged":false,"added":4,"removed":2},
    {"path":"src/ui/tree.rs","status":"A ","staged":true,"unstaged":false,"added":80,"removed":0},
    {"path":"src/main.rs","status":" M","staged":false,"unstaged":true,"added":3,"removed":1},
    {"path":"edit.txt","status":" M","staged":false,"unstaged":true,"added":1,"removed":1},
    {"path":"src/core/engine.rs","status":"??","staged":false,"unstaged":true,"added":0,"removed":0},
    {"path":"README.md","status":" D","staged":false,"unstaged":true,"added":0,"removed":9},
    {"path":"docs/guide/intro.md","status":" M","staged":false,"unstaged":true,"added":1,"removed":1},
    {"path":"a/b/c/deep.txt","status":"??","staged":false,"unstaged":true,"added":0,"removed":0}
],"branches":[{"name":"main","local":true,"current":true}],"push_upstream":null}"#;

static STALE_MOVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

type Log = Arc<Mutex<Vec<String>>>;

fn text_file(content: &str) -> String { serde_json::json!({"content": content, "revision": "rev1"}).to_string() }

fn long_file() -> String {
    let mut s = String::new();
    for i in 1..=120 { s.push_str(&format!("line {i:03}: the quick brown fox jumps over the lazy dog\n")); }
    text_file(&s)
}

fn body(path: &str, raw: &str, log: &Log) -> Response {
    let bare = path.split('?').next().unwrap_or(path);
    let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
    let method = raw.lines().next().and_then(|l| l.split_whitespace().next()).unwrap_or("GET");
    if method == "PUT" || method == "POST" {
        let req_body = raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
        log.lock().unwrap().push(format!("BODY {path} {req_body}"));
    }
    match bare {
        "/api/info" => json(r#"{"pid":4242,"home":"/tmp/nexus-rune-file-views/home"}"#),
        "/api/snapshot" => json(&format!(r#"{{"watermark":{{"generation":"log_fv","head":1,"head_cursor":"log_fv:1","floor":0}},
            "projects":[{{"id":"p1","name":"views","path":"{PROJECT}","position":0,"status":"current","created":1.0}}],
            "sessions":[{SESSION}],"running":[],"approvals":[],"questions":[]}}"#)),
        "/api/model" => json(r#"{"models":[]}"#),
        "/api/config" => json(r#"{"values":{},"revision":"rev1"}"#),
        "/api/manager" => json(r#"{"enabled":false}"#),
        "/api/project/p1/worktrees" => json(&format!(r#"{{"worktrees":[{{"path":"{PROJECT}","branch":"main","main":true}}]}}"#)),
        "/api/project/p1/files" => json(FILES),
        "/api/project/p1/git" => json(GIT),
        "/api/project/p1/git/diff" if query.contains("edit.txt") => json(r#"{"staged":"","unstaged":"--- a/edit.txt\n+++ b/edit.txt\n@@ -1,3 +1,3 @@\n one\n-old\n+new\n three\n"}"#),
        "/api/project/p1/git/diff" => json(r#"{"staged":"","unstaged":"--- a\n+++ b\n@@ -1 +1 @@\n-old\n+new"}"#),
        "/api/project/p1/files/search" => {
            let q = query.split('&').find_map(|p| p.strip_prefix("q=")).unwrap_or("");
            let paths: Vec<&str> = if q.is_empty() { vec!["short.txt", "long.txt", "edit.txt", "stale.txt"] }
                else { vec!["short.txt", "long.txt", "edit.txt", "stale.txt"].into_iter().filter(|p| p.contains(q)).collect() };
            json(&format!(r#"{{"query":"{q}","paths":{}}}"#, serde_json::json!(paths)))
        }
        "/api/project/p1/git/file" => {
            let path_q = query.split('&').find_map(|p| p.strip_prefix("path=")).unwrap_or("").replace("%2F", "/");
            let ref_q = query.split('&').find_map(|p| p.strip_prefix("ref=")).unwrap_or("HEAD").replace("%3A", ":");
            let text = |t: &str| json(&serde_json::json!({"path": path_q, "ref": ref_q, "exists": true, "text": t, "reason": null}).to_string());
            if path_q == "binary.bin" { json(r#"{"path":"binary.bin","exists":true,"text":null,"reason":"binary"}"#) }
            else if path_q == "big.txt" { json(r#"{"path":"big.txt","exists":true,"text":null,"reason":"too_large"}"#) }
            else if path_q == "edit.txt" { text(if ref_q == "main" { "one\nbranch\nthree\n" } else if ref_q == "abc123" { "one\ncommit\nthree\n" } else { "one\nold\nthree\n" }) }
            else if path_q == "stale.txt" { text("old\n") }
            else if path_q == "short.txt" {
                match ref_q.as_str() {
                    "HEAD" => text("fn main() {\n    println!(\"HEAD\");\n}\n"),
                    "main" => text("fn main() {\n    println!(\"branch\");\n}\n"),
                    "abc123" => text("fn main() {\n    println!(\"commit\");\n}\n"),
                    "missing" => json(r#"{"path":"short.txt","exists":false,"text":null,"reason":"not_found"}"#),
                    "binaryref" => json(r#"{"path":"short.txt","exists":true,"text":null,"reason":"binary"}"#),
                    "largeref" => json(r#"{"path":"short.txt","exists":true,"text":null,"reason":"too_large"}"#),
                    other => Response::status(400, &serde_json::json!({"error": format!("unknown ref: {other}")}).to_string()),
                }
            }
            else { json(r#"{"path":"none","exists":false,"text":null,"reason":"not_found"}"#) }
        }
        "/api/fs/stat" => {
            if query.contains("secret") { Response::status(403, r#"{"error":"local client only","code":"local_only"}"#) }
            else { json(r#"{"path":"/tmp/host.txt","requested":"/tmp/host.txt","kind":"file","size":12,"editable":true,"too_large":false}"#) }
        }
        "/api/fs/file" => {
            if query.contains("secret") { Response::status(403, r#"{"error":"local client only","code":"local_only"}"#) }
            else { json(r#"{"path":"/tmp/host.txt","requested":"/tmp/host.txt","content":"host text\n","revision":"h1"}"#) }
        }
        "/api/fs/list" => {
            if query.contains("secret") { Response::status(403, r#"{"error":"local client only","code":"local_only"}"#) }
            else { json(r#"{"path":"/tmp","requested":"/tmp/","entries":[{"name":"host.txt","kind":"file"},{"name":"secret.txt","kind":"file"}]}"#) }
        }
        "/api/terminal" | "/api/kernel" | "/api/bash" => json("[]"),
        "/api/browser/tabs" => json(r#"{"tabs":[]}"#),
        "/api/session/s1/open" => json(&format!(r#"{{"session":{SESSION},"messages":[],"messages_more":false,"turns":[],"starting":null}}"#)),
        "/api/session/s1/context" => json(r#"{"used":0,"window":0}"#),
        "/api/session/s1/input" => json(r#"{"inputs":[],"held":false}"#),
        "/api/session/s1/seen" => Response::ok("text/plain", Vec::new()),
        "/api/project/p1/file/raw" if query.contains("hero.svg") => {
            log.lock().unwrap().push("RAW hero.svg".into());
            Response::ok("image/svg+xml", SVG.to_vec())
        }
        "/api/project/p1/file/raw" if query.contains("clip.mp4") => {
            log.lock().unwrap().push("RAW clip.mp4".into());
            Response::ok("video/mp4", CLIP.to_vec())
        }
        "/api/project/p1/file/raw" if query.contains("broken.mp4") => Response::ok("video/mp4", b"not a movie".to_vec()),
        "/api/project/p1/file/raw" if query.contains("pic.png") => Response::ok("image/png", PIC.to_vec()),
        "/api/project/p1/file/raw" if query.contains("anim.gif") => {
            use base64::Engine;
            Response::ok("image/gif", base64::engine::general_purpose::STANDARD.decode(ANIM_GIF_B64).unwrap())
        }
        "/api/project/p1/file/raw" if query.contains("sound.wav") => Response::ok("audio/wav", WAV.to_vec()),
        "/api/project/p1/file/raw" if query.contains("broken.ogg") => Response::ok("audio/ogg", b"not ogg".to_vec()),
        "/api/project/p1/file" if query.contains("short.txt") => json(&text_file("fn main() {\n    println!(\"hi\");\n}\n")),
        "/api/project/p1/git/blame" => json(r#"{"path":"short.txt","revision":"rev1","clipped":false,"ranges":[{"start":1,"count":3,"sha":"0123456789abcdef"}],"commits":{"0123456789abcdef":{"author":"Ada","time":1700000000,"subject":"Greet the world"}}}"#),
        "/api/project/p1/file" if query.contains("long.txt") => json(&long_file()),
        "/api/project/p1/file" if query.contains("edit.txt") && method == "PUT" => json(r#"{"path":"edit.txt","requested":"edit.txt","revision":"rev2","bytes":1}"#),
        "/api/project/p1/file" if query.contains("stale.txt") && method == "PUT" => {
            STALE_MOVED.store(true, std::sync::atomic::Ordering::SeqCst);
            Response::status(409, r#"{"error":"file changed on disk","code":"stale_file","current_revision":"rev2"}"#)
        }
        "/api/project/p1/file" if query.contains("edit.txt") => json(&text_file("one\nnew\nthree\n")),
        "/api/project/p1/file" if query.contains("stale.txt") => {
            let rev = if STALE_MOVED.load(std::sync::atomic::Ordering::SeqCst) { "rev2" } else { "rev1" };
            json(&format!(r#"{{"content":"new\n","revision":"{rev}"}}"#))
        }
        "/api/project/p1/file" if query.contains("binary.bin") => Response::status(415,
            r#"{"error":"file is binary","code":"not_text","mime":"application/octet-stream","size":2048,"reason":"binary"}"#),
        "/api/project/p1/file" if query.contains("big.txt") => Response::status(415,
            r#"{"error":"file exceeds 1048576 bytes","code":"not_text","mime":"text/plain","size":2097152,"reason":"too_large"}"#),
        "/api/project/p1/file" if query.contains("clip.mp4") => Response::status(415, &format!(
            r#"{{"error":"file is binary","code":"not_text","mime":"video/mp4","size":{},"reason":"binary"}}"#, CLIP.len())),
        "/api/project/p1/file" if query.contains("broken.mp4") => Response::status(415,
            r#"{"error":"file is binary","code":"not_text","mime":"video/mp4","size":11,"reason":"binary"}"#),
        "/api/project/p1/file" if query.contains("sound.wav") => Response::status(415, &format!(
            r#"{{"error":"file is binary","code":"not_text","mime":"audio/wav","size":{},"reason":"binary"}}"#, WAV.len())),
        "/api/project/p1/file" if query.contains("broken.ogg") => Response::status(415,
            r#"{"error":"file is binary","code":"not_text","mime":"audio/ogg","size":7,"reason":"binary"}"#),
        "/api/project/p1/file" if query.contains("doc.pdf") => Response::status(415,
            r#"{"error":"file is binary","code":"not_text","mime":"application/pdf","size":1234,"reason":"binary"}"#),
        _ => Response::status(404, ""),
    }
}

struct Response { status: u16, content_type: &'static str, body: Vec<u8> }
impl Response {
    fn ok(content_type: &'static str, body: Vec<u8>) -> Self { Self { status: 200, content_type, body } }
    fn status(status: u16, body: &str) -> Self { Self { status, content_type: "application/json", body: body.as_bytes().to_vec() } }
}
fn json(body: &str) -> Response { Response::ok("application/json", body.as_bytes().to_vec()) }

fn answer(mut stream: TcpStream, log: Log) {
    let mut data = Vec::new();
    let mut buf = [0u8; 16384];
    loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..at]).to_ascii_lowercase();
            let want = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
            if data.len() >= at + 4 + want { break; }
        }
        match stream.read(&mut buf) { Ok(0) | Err(_) => break, Ok(n) => data.extend_from_slice(&buf[..n]) }
    }
    let raw = String::from_utf8_lossy(&data);
    let path = raw.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
    log.lock().unwrap().push(path.to_owned());
    if path.contains("/file/raw") && raw.to_ascii_lowercase().contains("authorization: bearer test-token") {
        log.lock().unwrap().push("AUTH raw".into());
    }
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"fv\"}\n\n");
        for _ in 0..60 { thread::sleep(std::time::Duration::from_millis(100)); if stream.write_all(b": keepalive\n\n").is_err() { break; } }
        return;
    }
    let mut r = body(path, &raw, &log);
    let mut extra = String::new();
    if let Some(spec) = raw.lines().find_map(|l| l.strip_prefix("range:").or_else(|| l.strip_prefix("Range:"))) {
        if let Some((a, b)) = spec.trim().strip_prefix("bytes=").and_then(|v| v.split_once('-')) {
            let start = a.trim().parse::<usize>().unwrap_or(0).min(r.body.len());
            let end = b.trim().parse::<usize>().unwrap_or(r.body.len().saturating_sub(1)).min(r.body.len().saturating_sub(1));
            if start <= end {
                let total = r.body.len();
                r.body = r.body[start..=end].to_vec();
                r.status = 206;
                extra = format!("content-range: bytes {start}-{end}/{total}\r\n");
            }
        }
    }
    let reason = match r.status { 200 => "OK", 206 => "Partial Content", 415 => "Unsupported Media Type", _ => "Not Found" };
    let _ = write!(stream, "HTTP/1.1 {} {reason}\r\ncontent-type: {}\r\ncontent-length: {}\r\n{}connection: close\r\n\r\n",
        r.status, r.content_type, r.body.len(), extra);
    let _ = stream.write_all(&r.body);
}

fn run(name: &str, script: &str, at: &str) -> (Vec<serde_json::Value>, Vec<String>) {
    let (tree, reqs) = run_tree(name, script, at, "light");
    (tree["elements"].as_array().unwrap().clone(), reqs)
}

fn run_themed(name: &str, script: &str, at: &str, theme: &str) -> (Vec<serde_json::Value>, Vec<String>) {
    let (tree, reqs) = run_tree(name, script, at, theme);
    (tree["elements"].as_array().unwrap().clone(), reqs)
}

fn run_tree(name: &str, script: &str, at: &str, theme: &str) -> (serde_json::Value, Vec<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    thread::spawn(move || { for conn in listener.incoming().flatten() { let log = seen.clone(); thread::spawn(move || answer(conn, log)); } });
    let dir = std::env::temp_dir().join(format!("nexus-rune-file-views-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (tree, snap, script_file) = (dir.join("tree.json"), dir.join("shot.png"), dir.join("script.json"));
    std::fs::write(&script_file, script).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", at, "--size", "1440x900", "--theme", theme, "--snap"]).arg(&snap)
        .arg("--tree").arg(&tree).arg("--script").arg(&script_file)
        .env("NEXUS_URL", &url).env("NEXUS_TOKEN", "test-token").env("NEXUS_RUNE_SESSION", "s1").env("NEXUS10_HOME", &dir)
        .output().expect("run the Rune binary");
    assert!(out.status.success(), "client exited: {:?}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(&snap, std::path::Path::new(&keep).join(format!("{name}.png")));
    }
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (value, log.lock().unwrap().clone())
}

fn has(els: &[serde_json::Value], key: &str) -> bool { els.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some(key)) }
fn text_key<'a>(els: &'a [serde_json::Value], key: &str) -> Option<&'a str> {
    els.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some(key)).and_then(|e| e.get("text").and_then(|t| t.as_str()))
}
fn texts(els: &[serde_json::Value]) -> Vec<&str> { els.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str())).collect() }

#[test]
fn a_short_text_file_fills_its_tab_and_a_long_one_scrolls() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"short.txt"}]"#;
    let (els, _) = run("short", script, "3.2");
    let body = els.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some("editor-scroll:short.txt"))
        .or_else(|| els.iter().find(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("editor-scroll:"))))
        .expect("the editor viewport is in the tree");
    let h = body.get("rect").and_then(|r| r.get(3)).and_then(|v| v.as_f64()).unwrap_or(0.0);
    assert!(h > 500.0, "the editor fills the tab body, got {h}: {body}");
    assert!(has(&els, "gutter"), "the gutter is drawn");

    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"long.txt"}]"#;
    let (els, _) = run("long", script, "3.2");
    assert!(els.iter().any(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("editor-scroll:"))));
}

#[test]
fn an_image_file_opens_the_viewer_from_the_raw_route() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"hero.svg"}]"#;
    let (els, reqs) = run("image", script, "7.0");
    assert!(reqs.iter().any(|r| r.starts_with("/api/project/p1/file/raw?path=hero.svg")), "{reqs:?}");
    assert!(has(&els, "image-stage") && has(&els, "file-image"), "{:?}", texts(&els));
    let t = texts(&els);
    assert!(t.iter().any(|s| s.contains("640 × 360")), "the caption shows pixel dimensions: {t:?}");
}

#[test]
fn binary_and_oversized_files_show_the_shared_info_card() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"binary.bin"}]"#;
    let (els, _) = run("binary", script, "3.2");
    let t = texts(&els);
    assert!(has(&els, "file-info") && has(&els, "open-default-app"), "{t:?}");
    assert!(t.contains(&"Binary file") && t.contains(&"application/octet-stream"), "{t:?}");
    assert!(t.contains(&"Open in default app"), "{t:?}");

    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"big.txt"}]"#;
    let (els, _) = run("too-large", script, "3.2");
    assert!(texts(&els).contains(&"File too large for the editor (max 1 MiB)"), "{:?}", texts(&els));
}

#[test]
fn a_video_file_opens_the_player_from_the_raw_route_and_a_broken_clip_falls_back() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"clip.mp4"}]"#;
    let (els, reqs) = run("video", script, "7.0");
    assert!(reqs.iter().any(|r| r.starts_with("/api/project/p1/file/raw?path=clip.mp4")), "{reqs:?}");
    assert!(reqs.iter().any(|r| r == "AUTH raw"), "native media requests carry Core's token as a header: {reqs:?}");
    let t = texts(&els);
    assert!(has(&els, "video-surface"), "the player is built over the raw URL: {t:?}");
    assert!(has(&els, "video-controls"), "the transport controls are drawn");
    assert!(has(&els, "video-play") && has(&els, "video-mute"), "play and mute");
    assert!(els.iter().any(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("video-seek:"))), "the seek bar");
    assert!(t.iter().any(|s| s.contains("64 × 36")), "resolution in the header: {t:?}");

    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"broken.mp4"}]"#;
    let (els, _) = run("video-broken", script, "7.0");
    assert!(has(&els, "file-info") && texts(&els).contains(&"Binary file"), "{:?}", texts(&els));
}

#[test]
fn space_toggles_the_video_when_the_file_tab_has_no_focused_control() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"clip.mp4"},{"t":4.5,"type":"tap","key":"video-stage"},{"t":5.0,"type":"key","name":" "}]"#;
    let (els, _) = run("video-space", script, "5.5");
    let t = texts(&els);
    assert!(t.contains(&"Pause"), "Space starts playback: {t:?}");
}

#[test]
fn an_audio_file_opens_the_audio_player_without_a_video_surface() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"sound.wav"}]"#;
    let (els, reqs) = run("audio", script, "6.0");
    assert!(reqs.iter().any(|r| r.starts_with("/api/project/p1/file/raw?path=sound.wav")), "{reqs:?}");
    let t = texts(&els);
    assert!(has(&els, "audio-play"), "audio-play: {t:?}");
    assert!(has(&els, "audio-mute"), "audio-mute: {t:?}");
    assert!(els.iter().any(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("audio-seek:"))), "the seek bar");
    assert!(!has(&els, "video-surface"), "audio has no video surface");
    assert!(t.contains(&"Play"), "no autoplay on open: {t:?}");
}

#[test]
fn pdf_shows_the_info_card_and_unsupported_audio_falls_back_to_it() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"doc.pdf"}]"#;
    let (els, _) = run("pdf", script, "3.2");
    let t = texts(&els);
    assert!(has(&els, "file-info") && has(&els, "open-default-app"), "{t:?}");
    assert!(t.contains(&"application/pdf"), "{t:?}");

    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"broken.ogg"}]"#;
    let (els, _) = run("ogg", script, "7.0");
    let t = texts(&els);
    assert!(has(&els, "file-info") && has(&els, "open-default-app"), "{t:?}");
    assert!(!has(&els, "audio-view"), "a failed audio player falls back to the info card");
}

#[test]
fn image_tabs_win_zoom_keys_and_toggle_fit_and_100_percent() {
    // Two ⌘= presses on a small fit image zoom it to 200% while the whole UI stays at 100%.
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"pic.png"},
        {"t":3.5,"type":"key","name":"=","cmd":true},{"t":3.9,"type":"key","name":"=","cmd":true}]"#;
    let baseline = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"pic.png"}]"#;
    let (base_tree, _) = run_tree("image-zoom-base", baseline, "4.0", "light");
    let base_scale = base_tree["scale"].as_f64().unwrap();
    let (tree, _) = run_tree("image-zoom-keys", script, "4.8", "light");
    let els = tree["elements"].as_array().unwrap();
    let t = texts(els);
    assert!(t.contains(&"200%"), "image zoomed to 200%: {t:?}");
    assert_eq!(tree["scale"].as_f64(), Some(base_scale), "whole-UI zoom stays put while an image tab is focused");

    // The same chord on a text tab still zooms the whole UI (manifest key).
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"short.txt"},{"t":3.2,"type":"key","name":"=","cmd":true}]"#;
    let (tree, _) = run_tree("text-zoom-key", script, "4.2", "light");
    let els = tree["elements"].as_array().unwrap();
    assert!(texts(els).iter().any(|s| s.contains("println!")), "text tab stays open");
    assert!((tree["scale"].as_f64().unwrap() - base_scale * 1.1).abs() < 1e-4, "the text tab keeps whole-UI zoom: {} vs {}", tree["scale"], base_scale);

    // Fit returns a zoomed image to the fit view; 100% returns it to actual size.
    let zoomed = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"pic.png"},
        {"t":3.2,"type":"key","name":"=","cmd":true},{"t":3.5,"type":"key","name":"=","cmd":true}]"#;
    let (els, _) = run("image-fit", &format!("{}", zoomed.replacen(']', r#",{"t":4.2,"type":"tap","key":"image-fit"}]"#, 1)), "4.8");
    assert_eq!(text_key(&els, "image-zoom"), Some("100%"), "Fit button returns to fit: {:?}", texts(&els));
    let actual_script = zoomed.replacen(']', r#",{"t":4.2,"type":"tap","key":"image-actual"}]"#, 1);
    let (els, _) = run("image-actual", &actual_script, "4.8");
    assert_eq!(text_key(&els, "image-zoom"), Some("100%"), "100% button sets actual size: {:?}", texts(&els));
    assert!(has(&els, "image-fit") && has(&els, "image-actual"), "{:?}", texts(&els));
}

#[test]
fn the_video_loop_toggle_turns_looping_on() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"clip.mp4"},{"t":3.4,"type":"tap","key":"video-loop"}]"#;
    let (els, _) = run("video-loop", script, "4.4");
    let button = els.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some("video-loop")).expect("loop button");
    assert_eq!(button.get("label").and_then(|v| v.as_str()), Some("Loop on"), "{button}");
}

#[test]
fn media_screenshots_cover_dark_and_light() {
    let Ok(dir) = std::env::var("NEXUS_RUNE_SNAP_DIR") else { return };
    let dir = std::path::PathBuf::from(dir);
    let _ = std::fs::create_dir_all(&dir);
    let cases: [(&str, &str, &str); 5] = [
        ("png-zoomed", r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"pic.png"},{"t":3.5,"type":"key","name":"=","cmd":true},{"t":3.9,"type":"key","name":"=","cmd":true}]"#, "4.8"),
        ("gif", r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"anim.gif"}]"#, "3.4"),
        ("svg", r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"hero.svg"}]"#, "7.5"),
        ("video", r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"clip.mp4"},{"t":3.4,"type":"tap","key":"video-play"}]"#, "4.2"),
        ("audio", r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"sound.wav"}]"#, "4.0"),
    ];
    let _ = &dir;
    for theme in ["dark", "light"] {
        for (name, script, at) in cases {
            let _ = run_themed(&format!("media-{name}-{theme}"), script, at, theme);
        }
    }
}

#[test]
fn the_git_pane_is_a_nested_tree_with_staged_and_changes_sections() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Git"}]"#;
    let (els, _) = run("git-tree", script, "2.4");
    let t = texts(&els);
    assert!(t.contains(&"Staged Changes") && t.contains(&"Changes"), "{t:?}");
    for key in ["git-section:Staged Changes", "git-section:Changes", "git-folder:Changes:src", "git-folder:Changes:src/core", "git-folder:Changes:docs/guide", "git-folder:Changes:a/b/c",
        "Staged-src/ui/button.tsx", "Changes-src/main.rs", "Changes-src/core/engine.rs", "Changes-a/b/c/deep.txt"] {
        assert!(has(&els, key), "{key} is in the Git tree: {t:?}");
    }
    assert!(!t.iter().any(|s| s.contains("Untracked") || s.contains("Unstaged")), "the old groups are gone: {t:?}");
    assert!(t.contains(&"+4") && t.contains(&"−2"), "per-file line counts show: {t:?}");
    assert!(!has(&els, "unstage:src/ui/button.tsx"), "the stage action waits for hover/selection");

    let row = els.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some("Staged-src/ui/button.tsx")).expect("a file row");
    let rect = row["rect"].as_array().expect("row rect");
    let (x, y) = (rect[0].as_f64().unwrap() + 40.0, rect[1].as_f64().unwrap() + rect[3].as_f64().unwrap() / 2.0);
    let script = format!(r#"[{{"t":1.2,"type":"tap","key":"Git"}},{{"t":2.4,"type":"move","x":{x},"y":{y}}}]"#);
    let (els, _) = run("git-hover", &script, "3.2");
    assert!(has(&els, "unstage:src/ui/button.tsx"), "hovering a file row reveals its stage action");
    assert!(!has(&els, "discard:src/ui/button.tsx"), "a staged file is unstaged first, not discarded");

    let script = r#"[{"t":1.2,"type":"tap","key":"Git"},{"t":2.0,"type":"tap","key":"Changes-src/core/engine.rs"}]"#;
    let (els, reqs) = run("git-untracked-diff", script, "3.2");
    assert!(reqs.iter().any(|r| r.starts_with("/api/project/p1/git/diff?path=src%2Fcore%2Fengine.rs")), "{reqs:?}");
    let t = texts(&els);
    assert!(t.iter().any(|s| s.contains("engine.rs (diff)")), "the diff tab opens: {t:?}");
}

#[test]
fn the_files_file_menu_offers_compare_with_head_and_ref() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"secondary-click","key":"short.txt"}]"#;
    let (els, _) = run("compare-menu", script, "2.8");
    for key in ["diff.compare_with", "diff.compare_head", "diff.compare_ref"] { assert!(has(&els, key), "{key} is in the file menu"); }
    let t = texts(&els);
    assert!(t.contains(&"Compare with…") && t.contains(&"Compare with HEAD") && t.contains(&"Compare with branch or commit…"), "{t:?}");

    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"secondary-click","key":"short.txt"},
        {"t":2.6,"type":"tap","key":"diff.compare_head"}]"#;
    let (els, reqs) = run("compare-head", script, "4.0");
    assert!(reqs.iter().any(|r| r.starts_with("/api/project/p1/git/file?path=short.txt&ref=HEAD&worktree=")), "{reqs:?}");
    let t = texts(&els);
    assert!(t.iter().any(|s| s.contains("short.txt @ HEAD ↔ short.txt")), "the compare header names both sides: {t:?}");
    assert!(t.iter().any(|s| s.contains("println!(\"HEAD\")")), "left is HEAD: {t:?}");
    assert!(t.iter().any(|s| s.contains("println!(\"hi\")")), "right is the working copy: {t:?}");
}

#[test]
fn compare_with_branch_and_commit_uses_the_ref_picker_and_clear_states() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"secondary-click","key":"short.txt"},
        {"t":2.6,"type":"tap","key":"diff.compare_ref"}]"#;
    let (els, _) = run("compare-ref-picker", script, "3.6");
    assert!(has(&els, "compare-picker-dialog") && has(&els, "compare-choice:ref:main"), "branches come from Git data: {:?}", texts(&els));

    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"secondary-click","key":"short.txt"},
        {"t":2.6,"type":"tap","key":"diff.compare_ref"},{"t":3.2,"type":"tap","key":"compare-choice:ref:main"}]"#;
    let (els, reqs) = run("compare-branch", script, "4.6");
    assert!(reqs.iter().any(|r| r.contains("/api/project/p1/git/file") && r.contains("ref=main")), "{reqs:?}");
    let t = texts(&els);
    assert!(t.iter().any(|s| s.contains("short.txt @ main ↔ short.txt")), "{t:?}");
    assert!(t.iter().any(|s| s.contains("println!(\"branch\")")), "{t:?}");

    for (typed, expected) in [("abc123", "println!(\"commit\")"), ("binaryref", "is binary"), ("largeref", "larger than 1 MiB"), ("missing", "does not exist at missing"), ("nosuchref", "Unknown ref “nosuchref”")] {
        let script = format!(r#"[{{"t":1.2,"type":"tap","key":"Files"}},{{"t":2.0,"type":"secondary-click","key":"short.txt"}},
            {{"t":2.6,"type":"tap","key":"diff.compare_ref"}},{{"t":3.2,"type":"type","text":"{typed}"}},{{"t":3.8,"type":"tap","key":"compare-choice:ref-text"}}]"#);
        let (els, _) = run(&format!("compare-ref-{typed}"), &script, "5.2");
        let t = texts(&els);
        assert!(t.iter().any(|s| s.contains(expected)), "{typed}: expected {expected:?} in {t:?}");
        if typed == "abc123" {
            assert!(t.iter().any(|s| s.contains("short.txt @ abc123 ↔ short.txt")), "{t:?}");
        }
    }
}

#[test]
fn compare_with_another_workspace_file_an_absolute_path_and_local_only() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"secondary-click","key":"short.txt"},
        {"t":2.6,"type":"tap","key":"diff.compare_with"},{"t":3.2,"type":"type","text":"long"},
        {"t":3.8,"type":"tap","key":"quick-open-row:long.txt"}]"#;
    let (els, reqs) = run("compare-file", script, "5.2");
    assert!(reqs.iter().any(|r| r.starts_with("/api/project/p1/files/search?q=long")), "{reqs:?}");
    assert!(reqs.iter().any(|r| r.contains("/api/project/p1/file?path=long.txt")), "{reqs:?}");
    let t = texts(&els);
    assert!(t.iter().any(|s| s.contains("long.txt ↔ short.txt")), "{t:?}");
    assert!(t.iter().any(|s| s.contains("line 001")), "{t:?}");

    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"secondary-click","key":"short.txt"},
        {"t":2.6,"type":"tap","key":"diff.compare_with"},{"t":3.2,"type":"type","text":"/tmp/host.txt"},
        {"t":4.8,"type":"tap","key":"quick-open-row:/tmp/host.txt"}]"#;
    let (els, reqs) = run("compare-abs", script, "6.4");
    assert!(reqs.iter().any(|r| r.starts_with("/api/fs/stat?path=%2Ftmp%2Fhost.txt")), "{reqs:?}");
    assert!(reqs.iter().any(|r| r.starts_with("/api/fs/file?path=%2Ftmp%2Fhost.txt")), "{reqs:?}");
    let t = texts(&els);
    assert!(t.iter().any(|s| s.contains("/tmp/host.txt ↔ short.txt")), "{t:?}");
    assert!(t.iter().any(|s| s.contains("host text")), "{t:?}");

    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"secondary-click","key":"short.txt"},
        {"t":2.6,"type":"tap","key":"diff.compare_with"},{"t":3.2,"type":"type","text":"/tmp/secret.txt"},
        {"t":4.8,"type":"tap","key":"quick-open-row:/tmp/secret.txt"}]"#;
    let (els, reqs) = run("compare-403", script, "6.2");
    assert!(reqs.iter().any(|r| r.starts_with("/api/fs/stat?path=%2Ftmp%2Fsecret.txt")), "{reqs:?}");
    assert!(texts(&els).iter().any(|s| s.contains("local_only")), "403 local_only is named: {:?}", texts(&els));
}

#[test]
fn editing_in_a_diff_edits_the_shared_buffer_and_cmd_s_saves_or_reports_a_stale_conflict() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"secondary-click","key":"edit.txt"},
        {"t":2.6,"type":"tap","key":"diff.compare_head"},{"t":4.0,"type":"tap","key":"diff-edit-button-1"},
        {"t":4.6,"type":"type","text":"X"}]"#;
    let (els, _) = run("edit-diff", script, "5.4");
    let t = texts(&els);
    assert!(has(&els, "diff-buffer-status") && t.contains(&"● modified"), "the shared buffer is dirty: {t:?}");
    assert!(t.iter().any(|s| s.contains("diff-edit-row") || s.contains("Xnew")) || has(&els, "diff-edit-orphan") || els.iter().any(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("diff-edit:"))), "the inline block editor is drawn: {t:?}");

    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"secondary-click","key":"edit.txt"},
        {"t":2.6,"type":"tap","key":"diff.compare_head"},{"t":4.0,"type":"tap","key":"diff-edit-button-1"},
        {"t":4.6,"type":"type","text":"X"},{"t":5.2,"type":"key","name":"s","cmd":true}]"#;
    let (_, reqs) = run("edit-diff-save", script, "6.4");
    let put = reqs.iter().find(|r| r.starts_with("BODY /api/project/p1/file?path=edit.txt")).expect("save sent a PUT body");
    assert!(put.contains("\"expected_revision\":\"rev1\""), "the stale-save guard carries the buffer revision: {put}");
    assert!(put.contains("newX"), "the edited block text is saved: {put}");

    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"secondary-click","key":"stale.txt"},
        {"t":2.6,"type":"tap","key":"diff.compare_head"},{"t":4.0,"type":"tap","key":"diff-edit-button-1"},
        {"t":4.6,"type":"type","text":"X"},{"t":5.2,"type":"key","name":"s","cmd":true}]"#;
    let (els, reqs) = run("edit-diff-stale", script, "7.0");
    assert!(reqs.iter().any(|r| r.starts_with("BODY /api/project/p1/file?path=stale.txt")), "the save reached Core: {reqs:?}");
    let t = texts(&els);
    assert!(t.contains(&"changed on disk · reload"), "a stale-save conflict marks the shared buffer: {t:?}");
}

#[test]
fn toggling_blame_labels_the_caret_line() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"short.txt"},
        {"t":3.0,"type":"key","name":"p","cmd":true,"shift":true},{"t":3.6,"type":"type","text":"Toggle line blame"},
        {"t":4.2,"type":"key","name":"Enter"},{"t":5.0,"type":"tap","key":"editor:short.txt"},
        {"t":5.6,"type":"key","name":"ArrowUp"},{"t":5.9,"type":"key","name":"ArrowUp"}]"#;
    let (els, reqs) = run("blame", script, "7.0");
    assert!(reqs.iter().any(|r| r.starts_with("/api/project/p1/git/blame?path=short.txt")), "{reqs:?}");
    let label = text_key(&els, "blame-label").unwrap_or_else(|| panic!("no label: {:?}", texts(&els)));
    assert!(label.starts_with("Ada, ") && label.ends_with(" · Greet the world"), "{label}");
}

#[test]
fn the_palette_runs_compare_with_head_for_the_active_file() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Files"},{"t":2.0,"type":"tap","key":"edit.txt"},
        {"t":3.2,"type":"key","name":"p","cmd":true,"shift":true},{"t":3.8,"type":"type","text":"Compare with HEAD"},
        {"t":4.4,"type":"key","name":"Enter"}]"#;
    let (els, reqs) = run("palette-compare", script, "5.8");
    assert!(reqs.iter().any(|r| r.starts_with("/api/project/p1/git/file?path=edit.txt&ref=HEAD&worktree=")), "{reqs:?}");
    let t = texts(&els);
    assert!(t.iter().any(|s| s.contains("edit.txt @ HEAD ↔ edit.txt")), "the compare tab opens from the palette: {t:?}");
}

#[test]
fn editing_a_git_diff_pins_it_when_another_git_row_is_clicked_and_keeps_the_edit() {
    let script = r#"[{"t":1.2,"type":"tap","key":"Git"},{"t":2.0,"type":"tap","key":"Changes-edit.txt"},
        {"t":4.0,"type":"tap","key":"diff-edit-button-1"},{"t":4.6,"type":"type","text":"X"},
        {"t":5.6,"type":"tap","key":"Changes-src/main.rs"},{"t":7.2,"type":"tap","key":"Changes-edit.txt"}]"#;
    let (els, reqs) = run("git-diff-pin", script, "8.4");
    let t = texts(&els);
    assert!(reqs.iter().any(|r| r.starts_with("/api/project/p1/git/diff?path=edit.txt")), "{reqs:?}");
    assert!(t.iter().any(|s| s.contains("edit.txt (diff)")), "the edited diff tab stays open: {t:?}");
    assert!(t.iter().any(|s| s.contains("newX")), "the diff edit survives clicking another Git row and returning: {t:?}");
    assert!(has(&els, "diff-buffer-status") && t.contains(&"● modified"), "the shared buffer is still dirty: {t:?}");
    assert!(els.iter().any(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("tab-dirty:"))), "the diff tab shows its dirty dot");
}

#[test]
fn closing_a_dirty_diff_tab_asks_first_and_cancel_keeps_while_discard_drops_the_edit() {
    let edit = r#"{"t":1.2,"type":"tap","key":"Git"},{"t":2.0,"type":"tap","key":"Changes-edit.txt"},
        {"t":4.0,"type":"tap","key":"diff-edit-button-1"},{"t":4.6,"type":"type","text":"X"}"#;
    let open = format!(r#"{edit},{{"t":5.6,"type":"key","name":"p","cmd":true,"shift":true}},{{"t":6.2,"type":"type","text":"Close tab"}},{{"t":6.8,"type":"key","name":"Enter"}}"#);
    let (before, _) = run("diff-close-before", &format!(r#"[{edit}]"#), "5.2");
    assert!(texts(&before).iter().any(|s| s.contains("newX")), "the edit exists before closing: {:?}", texts(&before));
    let (els, _) = run("diff-close-ask", &format!(r#"[{open}]"#), "7.8");
    let t = texts(&els);
    assert!(t.contains(&"Unsaved changes"), "closing a dirty diff opens the confirm dialog: {t:?}");
    assert!(t.iter().any(|s| s.contains("edit.txt") && s.contains("not saved")), "the dialog names the file: {t:?}");
    assert!(t.contains(&"cancel") || t.contains(&"Cancel"), "{t:?}");
    // Cancel keeps the dirty tab and its edit.
    let (els, reqs) = run("diff-close-cancel", &format!(r#"[{open},{{"t":8.4,"type":"tap","key":"cancel"}}]"#), "9.4");
    let t = texts(&els);
    assert!(t.iter().any(|s| s.contains("newX")), "cancel keeps the diff edit: {t:?}");
    assert!(t.iter().any(|s| s.contains("edit.txt (diff)")), "cancel keeps the diff tab: {t:?}");
    assert!(t.contains(&"● modified"), "{t:?}");
    assert!(!reqs.iter().any(|r| r.starts_with("BODY /api/project/p1/file?path=edit.txt")), "nothing is saved or discarded: {reqs:?}");
    // Discard closes the tab and drops the unsaved text without a save.
    let (els, reqs) = run("diff-close-discard", &format!(r#"[{open},{{"t":8.4,"type":"tap","key":"ok"}}]"#), "9.4");
    let t = texts(&els);
    assert!(!t.iter().any(|s| s.contains("edit.txt (diff)")), "discard closes the diff tab: {t:?}");
    assert!(!t.iter().any(|s| s.contains("newX")), "discard drops the unsaved edit: {t:?}");
    assert!(!reqs.iter().any(|r| r.starts_with("BODY /api/project/p1/file?path=edit.txt")), "discard does not save: {reqs:?}");
}
