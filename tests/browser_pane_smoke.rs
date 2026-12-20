//! Headless browser tab-pane run against a fake Core: the resources list opens the pane, which shows
//! Core's screenshot and forwards Show / Close to Core's browser endpoints.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

const SESSION: &str = r#"{"id":"s1","project_id":"p1","title":"Smoke session","agent":"build","model":"copilot/gpt-6-luna","status":"idle","revision":1,"created":1.0,"updated":1.0,"archived":false}"#;
const TABS: &str = r#"{"tabs":[{"id":"t1","session":"s1","browser":"nexus","mode":"own","title":"Example","url":"https://example.com"}]}"#;

fn serve(path: &str) -> Option<String> {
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
        "/api/project/p1/prompts" => r#"{"prompts":[]}"#.into(),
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
        "/api/session/s1/browser" => r#"{"browsers":["nexus"],"chrome_granted":false}"#.into(),
        "/api/browser" => r#"{"window":"normal","extension":false,"extension_connected":false}"#.into(),
        "/api/browser/tabs" => TABS.into(),
        "/api/terminal" => "[]".into(),
        "/api/kernel" => "[]".into(),
        "/api/bash" => "[]".into(),
        "/api/browser/show" | "/api/browser/hide" | "/api/browser/tabs/t1/front" => String::new(),
        _ => return None,
    })
}

type Log = Arc<Mutex<Vec<String>>>;

fn answer(mut stream: TcpStream, log: Log) {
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
    let path = request.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/").to_owned();
    let method = request.split_whitespace().next().unwrap_or("GET").to_owned();
    log.lock().unwrap().push(format!("{method} {path}"));
    let body = request.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    if method != "GET" && (path.starts_with("/api/browser") || path.contains("/control")) {
        log.lock().unwrap().push(format!("BODY {method} {path} {body}"));
    }
    if path.starts_with("/api/event") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-browser\"}\n\n");
        return;
    }
    if path.starts_with("/api/browser/tabs/") && path.contains("/screenshot") {
        let bytes = include_bytes!("../assets/fixtures/clipboard.png");
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: image/png\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", bytes.len());
        let _ = stream.write_all(bytes);
        return;
    }
    match serve(&path) {
        Some(json) if json.is_empty() => {
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n");
        }
        Some(json) => {
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", json.len(), json);
        }
        None => {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        }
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
    fn logged(&self, start: &str) -> bool { self.log.iter().any(|l| l.starts_with(start)) }
    fn keyed_keys(&self) -> Vec<&str> {
        self.elements.iter().filter_map(|e| e.get("key").and_then(|k| k.as_str())).collect()
    }
}

fn run_client(name: &str, script: &str, at: &str) -> Run {
    run_client_sized(name, script, at, "1200x800", None)
}

fn run_client_sized(name: &str, script: &str, at: &str, size: &str, layout: Option<&str>) -> Run {
    let (url, log) = fake_core();
    let dir = std::env::temp_dir().join(format!("nexus-rune-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    if let Some(layout) = layout {
        std::fs::write(dir.join("rune-layouts.json"), layout).unwrap();
    }
    let tree = dir.join("tree.json");
    let snap = dir.join("shot.png");
    let script_file = dir.join("script.json");
    std::fs::write(&script_file, script).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", at, "--size", size, "--snap"]).arg(&snap).arg("--tree").arg(&tree)
        .arg("--script").arg(&script_file)
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1")
        .output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(&snap, std::path::Path::new(&keep).join(format!("{name}.png")));
    }
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).expect("tree is JSON");
    let elements = value["elements"].as_array().expect("elements").clone();
    let log = log.lock().unwrap().clone();
    let _ = std::fs::remove_dir_all(&dir);
    Run { elements, log }
}

#[test]
fn the_browser_chip_opens_a_pane_with_the_live_screenshot_and_controls() {
    let script = r#"[{"t":2.2,"type":"tap","key":"location-browser-tabs"},{"t":2.6,"type":"tap","key":"resource-tab-open-t1"}]"#;
    let r = run_client("browser-pane", script, "3.8");
    assert!(r.keyed("browser-pane"), "the browser pane did not open: {:?}", r.texts());
    assert!(r.keyed("browser-pane-shot"), "the screenshot did not render: {:?}", r.texts());
    assert!(r.logged("GET /api/browser/tabs/t1/screenshot?t="), "{:?}", r.log);
    assert!(!r.keyed("browser-chip"), "the header browser chip should be gone");
    let texts = r.texts();
    for text in [
        "Example",
        "https://example.com",
        "Screenshot",
        "Show browser",
        "Close tab",
        "Screenshot of Core's browser, refreshed every 2 s.",
    ] {
        assert!(texts.iter().any(|t| t == &text), "missing {text:?}: {texts:?}");
    }
    for key in ["browser-pane-toolbar", "browser-pane-refresh-t1", "browser-pane-external-t1", "browser-pane-dark-t1", "browser-comment-toggle-t1", "browser-comment-animations-t1", "browser-comment-send-all-t1", "browser-comment-pins-t1"] {
        assert!(r.keyed(key), "missing {key}: {:?}", r.keyed_keys());
    }
    assert!(!r.keyed("browser-pane-header"));
    for key in ["browser-pane-refresh-t1", "browser-pane-dark-t1", "browser-comment-toggle-t1", "browser-comment-animations-t1", "browser-comment-send-all-t1", "browser-comment-pins-t1"] {
        let element = r.elements.iter().find(|e| e["key"] == key).unwrap();
        assert!(element["opacity"].as_f64().unwrap_or(1.0) < 1.0, "{key} must be disabled in screenshot mode");
    }
    assert!(!r.keyed("browser-pane-take-t1") && !r.keyed("browser-pane-handback-t1"));
    assert!(!r.keyed("browser-pane-paused-t1"), "a fresh page is not paused");
}

fn rect_of(r: &Run, key: &str) -> [f64; 4] {
    let e = r.elements.iter().find(|e| e["key"] == key).unwrap_or_else(|| panic!("missing {key}: {:?}", r.keyed_keys()));
    let v = e["rect"].as_array().unwrap();
    [v[0].as_f64().unwrap(), v[1].as_f64().unwrap(), v[2].as_f64().unwrap(), v[3].as_f64().unwrap()]
}

#[test]
fn narrow_browser_toolbar_keeps_every_control_visible_and_overflows_the_rest() {
    let open = r#"{"t":2.2,"type":"tap","key":"location-browser-tabs"},{"t":2.6,"type":"tap","key":"resource-tab-open-t1"}"#;
    let r = run_client_sized("browser-pane-narrow", &format!("[{open}]"), "3.8", "800x700", None);
    let toolbar = rect_of(&r, "browser-pane-toolbar");
    let visible = ["browser-pane-refresh-t1", "browser-pane-external-t1", "browser-pane-dark-t1", "browser-comment-toggle-t1", "browser-pane-more-t1", "browser-pane-close-t1"];
    for key in visible {
        let item = rect_of(&r, key);
        assert!(item[0] >= toolbar[0] && item[0] + item[2] <= toolbar[0] + toolbar[2] + 0.5, "{key} is clipped horizontally: {item:?} in {toolbar:?}");
        assert!(item[1] >= toolbar[1] && item[1] + item[3] <= toolbar[1] + toolbar[3] + 0.5, "{key} is clipped vertically");
        assert_eq!(item[3], 24.0, "{key} must share the strip's control height");
    }
    for key in ["browser-comment-animations-t1", "browser-comment-send-all-t1", "browser-comment-pins-t1", "browser-pane-show-t1"] {
        assert!(!r.keyed(key), "{key} should be in the overflow menu at this width");
    }
    // The overflow menu lists what moved out and runs it.
    let r = run_client_sized("browser-pane-narrow-more", &format!("[{open},{{\"t\":3.2,\"type\":\"tap\",\"key\":\"browser-pane-more-t1\"}}]"), "4.0", "800x700", None);
    for key in ["browser-pane-more-menu", "browser-comment-animations-t1", "browser-comment-send-all-t1", "browser-comment-pins-t1", "browser-pane-show-t1"] {
        assert!(r.keyed(key), "the overflow menu is missing {key}: {:?}", r.keyed_keys());
    }
    let r = run_client_sized("browser-pane-narrow-show", &format!("[{open},{{\"t\":3.2,\"type\":\"tap\",\"key\":\"browser-pane-more-t1\"}},{{\"t\":3.6,\"type\":\"tap\",\"key\":\"browser-pane-show-t1\"}}]"), "4.4", "800x700", None);
    assert!(r.logged("POST /api/browser/show"), "{:?}", r.log);
    assert!(!r.keyed("browser-pane-more-menu"), "choosing an item closes the menu");
}

#[test]
fn the_strip_controls_share_one_height_when_wide() {
    let r = run_client("browser-pane-heights", r#"[{"t":2.2,"type":"tap","key":"location-browser-tabs"},{"t":2.6,"type":"tap","key":"resource-tab-open-t1"}]"#, "3.8");
    for key in ["browser-pane-refresh-t1", "browser-pane-dark-t1", "browser-comment-toggle-t1", "browser-comment-pins-t1", "browser-pane-show-t1", "browser-pane-close-t1"] {
        assert_eq!(rect_of(&r, key)[3], 24.0, "{key}");
    }
}

#[test]
fn the_browser_pane_has_no_take_or_hand_back_controls() {
    let script = r#"[{"t":2.2,"type":"tap","key":"location-browser-tabs"},{"t":2.6,"type":"tap","key":"resource-tab-open-t1"}]"#;
    let r = run_client("browser-pane-take", script, "4.6");
    assert!(!r.log.iter().any(|l| l.contains("/control")), "{:?}", r.log);
    assert!(!r.keyed_keys().iter().any(|k| k.contains("take") || k.contains("handback")), "{:?}", r.keyed_keys());
}

#[test]
fn hovering_a_session_row_reveals_its_archive_and_actions_controls() {
    let r = run_client("session-row-hover", r#"[{"t":1.6,"type":"move","x":150,"y":225}]"#, "2.4");
    for key in ["row-archive-s1", "row-menu-s1"] {
        assert!(r.keyed(key), "missing {key} on hover: {:?}", r.texts());
    }
    let labels: Vec<&str> = r.elements.iter().filter_map(|e| e.get("label").and_then(|l| l.as_str())).collect();
    assert!(labels.contains(&"Archive Smoke session"), "no archive label: {labels:?}");
    assert!(labels.contains(&"Actions for Smoke session"), "no actions label: {labels:?}");
    assert!(r.texts().iter().any(|t| t == &"⋯"), "{:?}", r.texts());
}

#[test]
fn the_group_menu_offers_a_new_terminal_as_nsh_does() {
    let script = r#"[{"t":2.2,"type":"tap","key":"tabs-menu-1-trigger"}]"#;
    let r = run_client("group-menu-terminal", script, "3.0");
    assert!(r.keyed("layout.terminal.split"), "New terminal is missing: {:?}", r.texts());
    assert!(r.texts().iter().any(|t| t == &"New terminal"), "{:?}", r.texts());
}

#[test]
fn timeline_copy_controls_are_hover_only() {
    let opacity = |r: &Run, key: &str| r.elements.iter()
        .find(|e| e.get("key").and_then(|k| k.as_str()) == Some(key))
        .and_then(|e| e.get("opacity").and_then(|o| o.as_f64())).unwrap_or(-1.0);
    let rect = |r: &Run, key: &str| {
        let e = r.elements.iter().find(|e| e.get("key").and_then(|k| k.as_str()) == Some(key)).expect(key);
        let r = e["rect"].as_array().unwrap();
        (r[0].as_f64().unwrap(), r[1].as_f64().unwrap(), r[2].as_f64().unwrap(), r[3].as_f64().unwrap())
    };
    let rest = run_client("copy-rest", "[]", "2.2");
    for key in ["user-copy:u1", "turn-copy", "turn-copy-all"] {
        assert_eq!(opacity(&rest, key), 0.0, "{key} should be hidden at rest");
    }
    // Hovering the user row reveals its copy control, not the reply footer's.
    let (x, y, w, h) = rect(&rest, "u1");
    let hover_user = format!(r#"[{{"t":1.6,"type":"move","x":{:.1},"y":{:.1}}}]"#, x + w / 2.0, y + h / 2.0);
    let user = run_client("copy-hover-user", &hover_user, "2.4");
    assert_eq!(opacity(&user, "user-copy:u1"), 1.0, "the user row copy control should show on hover");
    assert_eq!(opacity(&user, "turn-copy"), 0.0, "the footer stays hidden while the user row is hovered");
    // Hovering the copy footer reveals Copy and Copy all.
    let (x, y, w, h) = rect(&rest, "turn-copy");
    let hover_footer = format!(r#"[{{"t":1.6,"type":"move","x":{:.1},"y":{:.1}}}]"#, x + w / 2.0, y + h / 2.0);
    let footer = run_client("copy-hover-footer", &hover_footer, "2.4");
    assert_eq!(opacity(&footer, "turn-copy"), 1.0, "Copy should show when the footer is hovered");
    assert_eq!(opacity(&footer, "turn-copy-all"), 1.0, "Copy all should show when the footer is hovered");
}

#[test]
fn a_too_narrow_window_shows_only_the_focused_group_and_says_how_many_are_hidden() {
    use nexus_rune::layout::{Layout, Tab};
    let mut layout = Layout::default();
    layout.groups[0].tabs = vec![Tab::Session("s1".into())];
    layout.groups[0].active = Some(0);
    let second = layout.split_group(false).unwrap();
    if let Some(g) = layout.groups.iter_mut().find(|g| g.id == second) {
        g.tabs = vec![Tab::Session("s1".into())];
        g.active = Some(0);
    }
    let key = serde_json::to_string(&("p1", "main")).unwrap();
    let saved = serde_json::to_string(&std::collections::HashMap::from([
        (key, serde_json::to_string(&layout).unwrap()),
    ])).unwrap();
    let groups = |r: &Run| r.elements.iter().filter(|e| e.get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("group-"))).count();

    let narrow = run_client_sized("hidden-groups-narrow", "[]", "3.0", "640x700", Some(&saved));
    assert_eq!(groups(&narrow), 1, "only the focused group should show: {:?}", narrow.texts());
    assert!(narrow.keyed("hidden-groups"), "the hidden-groups hint is missing: {:?}", narrow.texts());
    assert!(narrow.texts().contains(&"1 group hidden"), "{:?}", narrow.texts());

    let wide = run_client_sized("hidden-groups-wide", "[]", "3.0", "1200x800", Some(&saved));
    assert_eq!(groups(&wide), 2, "both groups should show at the wider size: {:?}", wide.texts());
    assert!(!wide.keyed("hidden-groups"), "no hint is needed at the wider size: {:?}", wide.texts());
}

#[test]
fn pressing_the_active_session_tab_opens_the_rename_field() {
    let r = run_client("tab-rename", r#"[{"t":1.6,"type":"tap","x":450,"y":64}]"#, "2.4");
    assert!(r.keyed("rename-input"), "the active tab press did not open rename: {:?}", r.keyed_keys());
}
