//! Selecting timeline text shows the quote button; the button, `⌘⇧.` and the command palette
//! add the drawn text to the composer as a `>` quote and never send it.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Quote selection","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}"#;
const BUSY_SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Quote selection","agent":"build","model":"copilot/gpt-6-luna","status":"busy","revision":1,"created":1.0,"updated":1.0,"archived":false}"#;

const FULL_QUOTE: &str = "> First paragraph.\n>\n> Second paragraph.";
const ONE_LINE_QUOTE: &str = "> First paragraph.";

type Log = Arc<Mutex<Vec<String>>>;

fn base(scenario: &str) -> &str {
    scenario.trim_end_matches("-light").trim_end_matches("-dark")
}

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
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"quote\"}\n\n");
        let _ = stream.flush();
        if base(scenario) == "stream" {
            thread::sleep(Duration::from_millis(250));
            let initial = serde_json::json!({"seq": 1, "time": 2.0, "type": "text_delta", "session_id": "s1",
                "data": {"type": "text_delta", "text": "First paragraph.\n\nSecond paragraph."}, "id": null});
            let _ = write!(stream, "event: text_delta\ndata: {initial}\n\n");
            let _ = stream.flush();
            thread::sleep(Duration::from_millis(2800));
            let appended = serde_json::json!({"seq": 2, "time": 3.0, "type": "text_delta", "session_id": "s1",
                "data": {"type": "text_delta", "text": " appended while streaming"}, "id": null});
            let _ = write!(stream, "event: text_delta\ndata: {appended}\n\n");
            let _ = stream.flush();
        }
        for _ in 0..80 { thread::sleep(Duration::from_millis(50)); if stream.write_all(b": keepalive\n\n").is_err() { break; } }
        return;
    }
    let reply = |stream: &mut TcpStream, body: &str| {
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
    };
    let clean = path.split('?').next().unwrap_or(path);
    let scenario = base(scenario);
    let busy = scenario == "stream";
    if method == "POST" && clean == "/api/browser/tabs" {
        let body = raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
        log.lock().unwrap().push(format!("BROWSER_TAB_BODY {body}"));
        reply(&mut stream, r#"{"tab_id":"tab-test"}"#);
        return;
    }
    let body = match clean {
        "/api/info" => Some(r#"{"pid":4242,"api_version":{"major":1,"minor":7},"home":"/tmp/nexus-rune-quote/home"}"#.into()),
        "/api/model" => Some(r#"{"models":[{"ref":"copilot/gpt-6-luna","name":"GPT-6 Luna","context":1050000,"efforts":["low","medium","high"]}]}"#.into()),
        "/api/config" => Some(r#"{"values":{"ui":{"detail":"high","onboarded":true}},"revision":"rev1"}"#.into()),
        "/api/manager" => Some(r#"{"enabled":false}"#.into()),
        "/api/project/p1/worktrees" => Some(r#"{"worktrees":[{"path":"/tmp/nexus-rune-quote","branch":"main","main":true}]}"#.into()),
        "/api/session/s1/context" => Some(r#"{"used":0,"window":0}"#.into()),
        "/api/session/s1/input" => Some(r#"{"inputs":[],"held":false}"#.into()),
        "/api/terminal" | "/api/kernel" | "/api/bash" => Some("[]".into()),
        "/api/browser/tabs" => Some(r#"{"tabs":[]}"#.into()),
        "/api/snapshot" => Some(format!(
            r#"{{"watermark":{{"generation":"log_q","head":1,"head_cursor":"log_q:1","floor":0}},
                "projects":[{{"id":"p1","name":"quote","path":"/tmp/nexus-rune-quote","position":0,"status":"current","created":1.0}}],
                "sessions":[{}],
                "running":{},"approvals":[],"questions":[]}}"#,
            if busy { BUSY_SESSION } else { SESSION },
            if busy { r#"[{"session_id":"s1"}]"# } else { "[]" },
        )),
        "/api/session/s1/open" if scenario == "quote" || scenario == "outside" || scenario == "palette" || scenario == "link" => Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 1.0, "parts": [{"type": "text", "text": "Summarise the release notes."}]},
                {"id": "a1", "seq": 2, "role": "assistant", "created": 2.0, "parts": [{"type": "text", "text": if scenario == "link" {
                    "Read [the docs](https://example.com) now."
                } else {
                    "First paragraph.\n\nSecond paragraph."
                }}]},
            ],
            "messages_more": false, "turns": [], "starting": null
        }).to_string()),
        "/api/session/s1/open" if scenario == "stream" => Some(serde_json::json!({
            "session": serde_json::from_str::<serde_json::Value>(BUSY_SESSION).unwrap(),
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 1.0, "parts": [{"type": "text", "text": "Summarise the release notes."}]},
            ],
            "messages_more": false,
            "turns": [{"id": "turn1", "status": "running", "started": 1.0, "start_seq": 1, "requests": [], "tools": []}],
            "starting": null
        }).to_string()),
        "/api/session/s1/open" if scenario == "long" => {
            let mut messages = Vec::new();
            let mut seq = 0;
            for i in 0..40 {
                seq += 1;
                messages.push(serde_json::json!({"id": format!("u{i}"), "seq": seq, "role": "user", "created": seq as f64,
                    "parts": [{"type": "text", "text": format!("Question {i} about the timeline.")}]}));
                seq += 1;
                messages.push(serde_json::json!({"id": format!("a{i}"), "seq": seq, "role": "assistant", "created": seq as f64,
                    "parts": [{"type": "text", "text": format!("Reply {i} first line.\n\nReply {i} second line.")}]}));
            }
            Some(serde_json::json!({
                "session": serde_json::from_str::<serde_json::Value>(SESSION).unwrap(),
                "messages": messages, "messages_more": false, "turns": [], "starting": null
            }).to_string())
        }
        "/api/session/s1/seen" => Some(String::new()),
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
    stderr: String,
}

impl Run {
    fn keyed(&self, key: &str) -> bool {
        self.elements.iter().any(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
    }
    fn element(&self, key: &str) -> &serde_json::Value {
        self.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
            .unwrap_or_else(|| panic!("missing element key {key}; keys: {:?}", self.elements.iter().filter_map(|e| e["key"].as_str()).collect::<Vec<_>>()))
    }
    fn texts(&self) -> Vec<&str> {
        self.elements.iter().filter_map(|e| e.get("text").and_then(|t| t.as_str())).collect()
    }
    fn rect(&self, key: &str) -> [f64; 4] {
        let rect = self.element(key)["rect"].as_array().expect("rect");
        [rect[0].as_f64().unwrap(), rect[1].as_f64().unwrap(), rect[2].as_f64().unwrap(), rect[3].as_f64().unwrap()]
    }
    fn focused_key(&self) -> Option<&str> {
        self.elements.iter().find(|e| e["focused"] == true).and_then(|e| e["key"].as_str())
    }
    fn composer_text(&self) -> String {
        self.element("input")["text"].as_str().unwrap_or("").to_owned()
    }
}

/// The drawn timeline text element whose visible text is exactly `want`.
fn timeline_text(r: &Run, want: &str) -> [f64; 4] {
    let e = r.elements.iter().find(|e| {
        e["role"] == "text" && e["text"].as_str() == Some(want) && e["path"].as_str().is_some_and(|p| p.contains("/timeline/"))
    }).unwrap_or_else(|| panic!("missing timeline text {want:?}; timeline texts: {:?}",
        r.elements.iter().filter(|e| e["role"] == "text" && e["path"].as_str().is_some_and(|p| p.contains("/timeline/")))
            .filter_map(|e| e["text"].as_str()).collect::<Vec<_>>()));
    let rect = e["rect"].as_array().unwrap();
    [rect[0].as_f64().unwrap(), rect[1].as_f64().unwrap(), rect[2].as_f64().unwrap(), rect[3].as_f64().unwrap()]
}

fn drag_step(x: f64, y: f64, to_x: f64, to_y: f64, t: f64, dur: f64) -> String {
    format!(r#"{{"t":{t},"type":"drag","x":{x:.2},"y":{y:.2},"dx":{:.2},"dy":{:.2},"dur":{dur}}}"#, to_x - x, to_y - y)
}

/// Drag over the two-paragraph reply from the start of its first line to the far right of its last.
fn reply_drag_script(base: &Run, t: f64, dur: f64) -> String {
    let first = timeline_text(base, "First paragraph.");
    let second = timeline_text(base, "Second paragraph.");
    let x = first[0] + 4.0;
    let y = first[1] + first[3] / 2.0;
    drag_step(x, y, first[0] + first[2] - 8.0, second[1] + second[3] / 2.0, t, dur)
}

fn one_line_drag_script(base: &Run, t: f64, dur: f64) -> String {
    let first = timeline_text(base, "First paragraph.");
    let y = first[1] + first[3] / 2.0;
    drag_step(first[0] + 4.0, y, first[0] + first[2] - 8.0, y, t, dur)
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
    let dir = std::env::temp_dir().join(format!("nexus-rune-quote-{name}-{}", std::process::id()));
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
    if let Some(p) = snap { cmd.arg("--snap").arg(p); }
    if scenario.ends_with("-light") { cmd.args(["--theme", "light"]); }
    if scenario.ends_with("-dark") { cmd.args(["--theme", "dark"]); }
    let output = cmd.output().expect("run the Rune binary");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "client exited: {:?}\n{stderr}", output.status);
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).unwrap();
    if let (Some(p), Ok(keep)) = (snap, std::env::var("NEXUS_RUNE_SNAP_DIR")) {
        let _ = std::fs::create_dir_all(&keep);
        if let Some(name) = p.file_name() { let _ = std::fs::copy(p, std::path::Path::new(&keep).join(name)); }
    }
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements: value["elements"].as_array().unwrap().clone(), log: log.lock().unwrap().clone(), stderr }
}

fn snap_dir() -> PathBuf {
    let d = std::env::temp_dir().join("nexus-rune-quote-snaps");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn assert_no_send(r: &Run) {
    assert!(!r.log.iter().any(|l| l.starts_with("POST ") && l.contains("/prompt")), "quoting sent a prompt: {:?}", r.log);
}

fn assert_composer_focused(r: &Run) {
    assert_eq!(r.focused_key(), Some("input"), "the composer input has focus");
    let e = r.elements.iter().find(|e| e["focused"] == true).expect("an element has focus");
    assert!(e["path"].as_str().unwrap().contains("/composer/"), "focus is in the composer: {e}");
}

fn assert_button_above(r: &Run, first: [f64; 4], label: &str) {
    assert!(r.keyed("quote-selection-button"), "{label}: quote button is missing");
    let b = r.rect("quote-selection-button");
    let tl = r.rect("timeline");
    let el = r.element("quote-selection-button");
    assert_eq!(el["label"].as_str(), Some("Quote in composer (⌘⇧.)"), "{label}: button label");
    assert!(b[1] + b[3] <= first[1] + 0.5, "{label}: button {b:?} does not sit above the first selected line {first:?}");
    assert!(b[0] >= tl[0] - 0.5 && b[0] + b[2] <= tl[0] + tl[2] + 0.5, "{label}: button {b:?} is outside the timeline {tl:?}");
    assert!(b[1] >= tl[1] - 0.5 && b[1] + b[3] <= tl[1] + tl[3] + 0.5, "{label}: button {b:?} is outside the timeline {tl:?}");
}

#[test]
fn clicking_the_quote_button_and_pressing_the_shortcut_add_the_same_quote() {
    let base = run_client("quote-base", "quote", "1280x800", None, "2.0", None);
    let drag = reply_drag_script(&base, 1.6, 0.4);

    let selected_script = format!("[{drag}]");
    let selected = run_client("quote-selected", "quote", "1280x800", Some(&selected_script), "2.25", None);
    let first = timeline_text(&selected, "First paragraph.");
    assert_button_above(&selected, first, "selected reply");
    assert_eq!(selected.rect("timeline"), base.rect("timeline"), "the overlay button moves nothing");
    assert_eq!(selected.rect("composer-card"), base.rect("composer-card"), "the overlay button moves no composer");

    let click_script = format!(r#"[{drag},{{"t":2.3,"type":"tap","key":"quote-selection-button"}}]"#);
    let clicked = run_client("quote-click", "quote", "1280x800", Some(&click_script), "2.9", None);
    let draft = clicked.composer_text();
    assert_eq!(draft.trim_end(), FULL_QUOTE, "button quotes the drawn reply as one Markdown quote");
    assert_composer_focused(&clicked);
    assert!(!clicked.keyed("quote-selection-button"), "the selection clears after quoting");
    assert_no_send(&clicked);

    let shortcut_script = format!(
        r#"[{drag},{{"t":2.4,"type":"key","name":".","cmd":true,"shift":true}},{{"t":2.65,"type":"key","name":".","cmd":true,"shift":true}}]"#
    );
    let shortcut = run_client("quote-shortcut", "quote", "1280x800", Some(&shortcut_script), "3.1", None);
    assert_eq!(shortcut.composer_text(), draft, "⌘⇧. and the button give the same draft; a second press does nothing");
    assert_composer_focused(&shortcut);
    assert!(!shortcut.keyed("quote-selection-button"), "the selection clears after the shortcut");
    assert_no_send(&shortcut);

    let alias_script = format!(r#"[{drag},{{"t":2.4,"type":"key","name":">","cmd":true,"shift":true}}]"#);
    let alias = run_client("quote-alias", "quote", "1280x800", Some(&alias_script), "2.9", None);
    assert_eq!(alias.composer_text(), draft, "the shifted-character alias cmd+shift+> gives the same draft");
    assert_composer_focused(&alias);
    assert_no_send(&alias);
}

#[test]
fn one_line_selection_quotes_just_that_line() {
    let base = run_client("one-base", "quote", "1280x800", None, "2.0", None);
    let drag = one_line_drag_script(&base, 1.6, 0.3);
    let script = format!(r#"[{drag},{{"t":2.3,"type":"key","name":".","cmd":true,"shift":true}}]"#);
    let r = run_client("one-quote", "quote", "1280x800", Some(&script), "2.8", None);
    assert_eq!(r.composer_text().trim_end(), ONE_LINE_QUOTE, "only the first line is quoted");
    assert_composer_focused(&r);
    assert_no_send(&r);
}

#[test]
fn a_selection_outside_the_timeline_shows_no_button_and_the_shortcut_does_nothing() {
    let script = r#"[{"t":1.2,"type":"key","name":".","cmd":true,"shift":true},{"t":1.5,"type":"tap","key":"composer"},{"t":1.8,"type":"type","text":"draft text"},{"t":2.6,"type":"key","name":"a","cmd":true},{"t":2.9,"type":"key","name":".","cmd":true,"shift":true}]"#;
    let r = run_client("outside-composer", "quote", "1280x800", Some(script), "3.4", None);
    assert!(!r.keyed("quote-selection-button"), "a composer selection shows no quote button");
    assert_eq!(r.composer_text().trim(), "draft text", "the shortcut did not change the selected draft");
    let all = r.texts().join("\n");
    assert!(!all.contains("Select text in the timeline first."), "the shortcut is silent without a timeline selection: {all}");
    assert!(!all.contains("Quote selection in composer"), "no unavailable-command notice: {all}");
    assert_no_send(&r);

    // Clicking the composer after selecting timeline text clears the selection and the button.
    let base = run_client("outside-base", "quote", "1280x800", None, "2.0", None);
    let drag = reply_drag_script(&base, 1.6, 0.4);
    let script = format!(r#"[{drag},{{"t":2.25,"type":"tap","key":"composer"}}]"#);
    let cleared = run_client("outside-cleared", "quote", "1280x800", Some(&script), "2.75", None);
    assert!(!cleared.keyed("quote-selection-button"), "moving to the composer clears the timeline selection");
}

#[test]
fn the_quote_button_is_absent_while_dragging() {
    let base = run_client("drag-base", "quote", "1280x800", None, "2.0", None);
    let drag = reply_drag_script(&base, 1.6, 0.8);
    let script = format!("[{drag}]");
    let during = run_client("drag-mid", "quote", "1280x800", Some(&script), "1.95", None);
    assert!(!during.keyed("quote-selection-button"), "no button while the press is still making the selection");
    let after = run_client("drag-after", "quote", "1280x800", Some(&script), "2.7", None);
    assert_button_above(&after, timeline_text(&after, "First paragraph."), "after releasing a long drag");
}

#[test]
fn palette_opened_over_a_selection_keeps_it_and_quotes_from_the_palette() {
    let base = run_client("palette-base", "quote", "1280x800", None, "2.0", None);
    let drag = reply_drag_script(&base, 1.6, 0.4);

    let open_script = format!(r#"[{drag},{{"t":2.4,"type":"key","name":"p","cmd":true,"shift":true}},{{"t":2.55,"type":"type","text":"quote"}}]"#);
    let open = run_client("palette-open", "palette", "1280x800", Some(&open_script), "3.1", None);
    assert!(open.keyed("palette-dialog"), "the command palette opened: {:?}", open.texts());
    assert!(open.keyed("timeline.quote_selection"), "the quote command is listed: {:?}", open.texts());
    assert!(!open.keyed("quote-selection-button"), "the button hides while the palette is open");
    let all = open.texts().join("\n");
    assert!(!all.contains("Select text in the timeline first."), "the command stays available with a timeline selection: {all}");
    assert!(!open.composer_text().contains('>'), "opening the palette does not quote yet");

    let esc_script = format!(r#"[{drag},{{"t":2.4,"type":"key","name":"p","cmd":true,"shift":true}},{{"t":2.75,"type":"key","name":"Escape"}}]"#);
    let closed = run_client("palette-esc", "palette", "1280x800", Some(&esc_script), "3.2", None);
    assert!(!closed.keyed("palette-dialog"), "Escape closes the palette");
    assert!(closed.keyed("quote-selection-button"), "the selection and button survive opening and closing the palette");
    let esc_quote = format!(r#"[{drag},{{"t":2.4,"type":"key","name":"p","cmd":true,"shift":true}},{{"t":2.75,"type":"key","name":"Escape"}},{{"t":3.05,"type":"key","name":".","cmd":true,"shift":true}}]"#);
    let closed_quote = run_client("palette-esc-quote", "palette", "1280x800", Some(&esc_quote), "3.6", None);
    assert_eq!(closed_quote.composer_text().trim_end(), FULL_QUOTE, "the selection survives closing the palette");

    let enter_script = format!(
        r#"[{drag},{{"t":2.4,"type":"key","name":"p","cmd":true,"shift":true}},{{"t":2.55,"type":"type","text":"quote"}},{{"t":3.05,"type":"key","name":"Enter"}}]"#
    );
    let entered = run_client("palette-enter", "palette", "1280x800", Some(&enter_script), "3.6", None);
    assert_eq!(entered.composer_text().trim_end(), FULL_QUOTE, "Enter runs the palette's quote command");
    assert_composer_focused(&entered);
    assert!(!entered.keyed("palette-dialog") && !entered.keyed("quote-selection-button"));
    assert_no_send(&entered);

    let click_script = format!(
        r#"[{drag},{{"t":2.4,"type":"key","name":"p","cmd":true,"shift":true}},{{"t":2.55,"type":"type","text":"quote"}},{{"t":3.05,"type":"tap","key":"timeline.quote_selection"}}]"#
    );
    let clicked = run_client("palette-click", "palette", "1280x800", Some(&click_script), "3.6", None);
    assert_eq!(clicked.composer_text().trim_end(), FULL_QUOTE, "clicking the palette row quotes the held selection");
    assert_composer_focused(&clicked);
    assert_no_send(&clicked);

    let no_selection_script = r#"[{"t":1.5,"type":"key","name":"p","cmd":true,"shift":true},{"t":1.65,"type":"type","text":"quote"}]"#;
    let unavailable = run_client("palette-unavailable", "palette", "1280x800", Some(no_selection_script), "2.4", None);
    assert!(unavailable.keyed("palette-dialog"), "palette opened without a selection");
    let all = unavailable.texts().join("\n");
    assert!(all.contains("Select text in the timeline first."), "the palette shows why the command is unavailable: {all}");
}

#[test]
fn link_click_shows_no_quote_button_and_selecting_link_text_quotes_it() {
    let base = run_client("link-base", "link", "1280x800", None, "2.0", None);
    let link = base.elements.iter().find(|e| e["role"] == "link" && e["text"].as_str() == Some("the docs"))
        .expect("the docs link element");
    let lr = link["rect"].as_array().unwrap();
    let (lx, ly, lw, lh) = (lr[0].as_f64().unwrap(), lr[1].as_f64().unwrap(), lr[2].as_f64().unwrap(), lr[3].as_f64().unwrap());
    let (cx, cy) = (lx + lw / 2.0, ly + lh / 2.0);

    let click_script = format!(r#"[{{"t":1.6,"type":"tap","x":{cx:.2},"y":{cy:.2}}}]"#);
    let clicked = run_client("link-click", "link", "1280x800", Some(&click_script), "2.5", None);
    assert!(!clicked.keyed("quote-selection-button"), "clicking a link shows no quote button");
    assert!(!clicked.composer_text().contains('>'), "clicking a link quotes nothing");
    assert!(clicked.log.iter().any(|l| l.starts_with("BROWSER_TAB_BODY ")), "the link opened a Nexus browser tab: {:?}", clicked.log);
    assert!(!clicked.stderr.contains("open_url https://example.com"), "no system browser was used: {}", clicked.stderr);

    let y = ly + lh / 2.0;
    let drag = drag_step(lx + 2.0, y, lx + lw - 2.0, y, 1.6, 0.4);
    let select_script = format!(r#"[{drag},{{"t":2.3,"type":"key","name":".","cmd":true,"shift":true}}]"#);
    let selected = run_client("link-select", "link", "1280x800", Some(&select_script), "2.8", None);
    assert_eq!(selected.composer_text().trim_end(), "> the docs", "dragging across link text selects and quotes its drawn text");
    assert_composer_focused(&selected);
    assert_no_send(&selected);
}

#[test]
fn selection_survives_streaming_text_and_quoting_works_while_a_turn_runs() {
    let base = run_client("stream-base", "stream", "1280x800", None, "2.6", None);
    let first = timeline_text(&base, "First paragraph.");
    let second = timeline_text(&base, "Second paragraph.");
    assert!(!base.texts().iter().any(|t| t.contains("appended while streaming")), "the append has not arrived yet");
    let drag = drag_step(first[0] + 4.0, first[1] + first[3] / 2.0, first[0] + first[2] - 8.0, second[1] + second[3] / 2.0, 1.8, 0.4);

    let survive_script = format!("[{drag}]");
    let survived = run_client("stream-survive", "stream", "1280x800", Some(&survive_script), "4.0", None);
    let all = survived.texts().join("\n");
    assert!(all.contains("appended while streaming"), "the live delta arrived: {all}");
    assert!(survived.keyed("quote-selection-button"), "the selection and button survive new streaming text");

    let quote_script = format!(r#"[{drag},{{"t":3.8,"type":"key","name":".","cmd":true,"shift":true}}]"#);
    let quoted = run_client("stream-quote", "stream", "1280x800", Some(&quote_script), "4.4", None);
    assert_eq!(quoted.composer_text().trim_end(), FULL_QUOTE, "the selected text quotes while the turn is running");
    assert!(!quoted.composer_text().contains("appended while streaming"), "the quote is the text selected before the append");
    assert_composer_focused(&quoted);
    assert!(!quoted.keyed("quote-selection-button"));
    assert_no_send(&quoted);
}

#[test]
fn long_timeline_selection_quotes_the_last_reply() {
    let base = run_client("long-base", "long", "1280x800", None, "3.0", None);
    let first = timeline_text(&base, "Reply 39 first line.");
    let second = timeline_text(&base, "Reply 39 second line.");
    let drag = drag_step(first[0] + 4.0, first[1] + first[3] / 2.0, first[0] + first[2] - 8.0, second[1] + second[3] / 2.0, 2.8, 0.5);
    let selected_script = format!("[{drag}]");
    let selected = run_client("long-selected", "long", "1280x800", Some(&selected_script), "3.5", None);
    assert!(selected.keyed("quote-selection-button"), "a selection in a long timeline shows the button");
    let script = format!(r#"[{drag},{{"t":3.45,"type":"key","name":".","cmd":true,"shift":true}}]"#);
    let quoted = run_client("long-quote", "long", "1280x800", Some(&script), "4.0", None);
    assert_eq!(quoted.composer_text().trim_end(), "> Reply 39 first line.\n>\n> Reply 39 second line.");
    assert_composer_focused(&quoted);
    assert_no_send(&quoted);
}

#[test]
fn a_scrolled_away_selection_hides_the_button_and_returns_with_it() {
    let base = run_client("scroll-base", "long", "1280x800", None, "3.0", None);
    let first = timeline_text(&base, "Reply 39 first line.");
    let second = timeline_text(&base, "Reply 39 second line.");
    let drag = drag_step(first[0] + 4.0, first[1] + first[3] / 2.0, first[0] + first[2] - 8.0, second[1] + second[3] / 2.0, 2.8, 0.5);
    // Positive `dy` scrolls towards older messages.
    let away_script = format!(r#"[{drag},{{"t":3.5,"type":"scroll","x":640,"y":400,"dy":40000,"dur":0.2}}]"#);
    let away = run_client("scroll-away", "long", "1280x800", Some(&away_script), "4.2", None);
    assert!(!away.keyed("quote-selection-button"), "a selection scrolled out of view hides the button");
    let back_script = format!(
        r#"[{drag},{{"t":3.5,"type":"scroll","x":640,"y":400,"dy":40000,"dur":0.2}},{{"t":4.1,"type":"scroll","x":640,"y":400,"dy":-40000,"dur":0.2}}]"#
    );
    let back = run_client("scroll-back", "long", "1280x800", Some(&back_script), "5.0", None);
    assert!(back.keyed("quote-selection-button"), "the selection and button return when scrolled back into view");
}

#[test]
#[ignore]
fn long_timeline_drag_timing() {
    let base = run_client("bench-base", "long", "1280x800", None, "3.0", None);
    let first = timeline_text(&base, "Reply 39 first line.");
    let second = timeline_text(&base, "Reply 39 second line.");
    let drag = drag_step(first[0] + 4.0, first[1] + first[3] / 2.0, first[0] + first[2] - 8.0, second[1] + second[3] / 2.0, 2.8, 1.5);
    let script = format!("[{drag}]");
    for i in 0..3 {
        let r = run_client(&format!("bench-{i}"), "long", "1280x800", Some(&script), "4.6", None);
        let lines: Vec<&str> = r.stderr.lines().filter(|l| l.contains("frame cpu")).collect();
        println!("BENCH[{i}] {}", lines.join(" | "));
    }
}

#[test]
fn quote_screenshots_cover_light_and_dark_states() {
    let base = run_client("shot-base", "quote", "1280x800", None, "2.0", None);
    let first = timeline_text(&base, "First paragraph.");
    let one_line = one_line_drag_script(&base, 1.6, 0.3);
    let multi_line = reply_drag_script(&base, 1.6, 0.4);
    let user_line = base.rect("user-text:u1");
    let top_drag = drag_step(user_line[0] + 4.0, user_line[1] + user_line[3] / 2.0,
        user_line[0] + user_line[2] - 8.0, user_line[1] + user_line[3] / 2.0, 1.6, 0.4);
    for theme in ["light", "dark"] {
        let scenario = format!("quote-{theme}");
        let snap = |state: &str| snap_dir().join(format!("quote-{state}-{theme}.png"));

        let one_script = format!("[{one_line}]");
        let r = run_client(&format!("shot-one-{theme}"), &scenario, "1280x800", Some(&one_script), "2.25", Some(&snap("one-line")));
        assert_button_above(&r, first, "one-line selection");
        assert!(r.rect("quote-selection-button")[0] > first[0] + 20.0, "one-line button sits at the right end of the line");

        let multi_script = format!("[{multi_line}]");
        let r = run_client(&format!("shot-multi-{theme}"), &scenario, "1280x800", Some(&multi_script), "2.25", Some(&snap("multi-line")));
        assert_button_above(&r, timeline_text(&r, "First paragraph."), "multi-line selection");

        let top_script = format!("[{top_drag}]");
        let r = run_client(&format!("shot-top-{theme}"), &scenario, "1280x800", Some(&top_script), "2.25", Some(&snap("top-edge")));
        assert!(r.keyed("quote-selection-button"), "top-edge selection shows the button");
        let b = r.rect("quote-selection-button");
        let line = r.rect("user-text:u1");
        assert!(b[1] >= line[1] + line[3], "no room above the top-edge line, so the button goes below it: button {b:?}, line {line:?}");

        let quoted_script = format!(r#"[{multi_line},{{"t":2.4,"type":"key","name":".","cmd":true,"shift":true}}]"#);
        let r = run_client(&format!("shot-composer-{theme}"), &scenario, "1280x800", Some(&quoted_script), "2.9", Some(&snap("composer")));
        assert_composer_focused(&r);
        assert_eq!(r.composer_text().trim_end(), FULL_QUOTE);
        assert!(!r.keyed("quote-selection-button"), "button gone in the composer snapshot");
    }
}
