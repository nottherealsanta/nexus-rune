//! The header Manager control, headless against a tiny fake Core: where it sits at each window width,
//! what it is called and where its menu opens. `NEXUS_RUNE_SNAP_DIR` keeps a screenshot of every run.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::thread;

use serde_json::{Value, json};

#[derive(Clone, Copy, Default)]
struct Setup {
    /// The selected session and another one both wait for input.
    waiting: bool,
    right_open: bool,
    wake: bool,
    reduced: bool,
    working: bool,
    speaking: bool,
    live: bool,
}

fn session(id: &str) -> Value {
    json!({"id":id,"project_id":"p1","title":format!("Session {id}"),"agent":"build","model":"m/one","status":"idle",
        "revision":1,"created":1.0,"updated":1.0,"archived":false})
}

fn answer(mut stream: TcpStream, setup: Setup) {
    let mut buf = [0u8; 8192];
    // Read the whole request, body included: closing on unread bytes resets the connection.
    let mut data = Vec::new();
    loop {
        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..end]).to_ascii_lowercase();
            let length = head.lines().find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
            if data.len() >= end + 4 + length { break; }
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
    }
    let request = String::from_utf8_lossy(&data).to_string();
    let path = request.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap_or("/");
    let accepted = json!({"provider":"copilot","version":"v2","required":false,"accepted_at":1.0,"notice":""});
    let approvals: Vec<Value> = if setup.waiting {
        ["s1", "s2"].iter().map(|s| json!({"id":format!("a-{s}"),"session_id":s,"tool":"bash","summary":"ls"})).collect()
    } else { vec![] };
    if path == "/api/event" {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-dots\"}\n\n");
        thread::sleep(std::time::Duration::from_secs(30));
        return;
    }
    let body = match path {
        "/api/info" => json!({"pid":1,"home":"/tmp/nexus-rune-dots","version":"0.10.0","api_version":{"major":1,"minor":7}}),
        "/api/snapshot" => json!({"watermark":{"generation":"log_dots","head":1,"head_cursor":"log_dots:1","floor":0},
            "projects":[{"id":"p1","name":"dots","path":"/tmp/nexus-rune-dots","position":0,"status":"current","created":1.0}],
            "sessions":[session("s1"), session("s2")],"running":[],"approvals":approvals,"questions":[]}),
        "/api/config" => json!({"values":{"ui":{"reduced_motion":setup.reduced}},"revision":"r1"}),
        "/api/manager" => json!({"enabled":true,"session_id":"mgr1","working":setup.working,"consent":accepted,"live_consent":accepted,
            "call":if setup.working || setup.speaking || setup.live { json!({"call_id":"call1","holder":"tui","phase":if setup.working { "thinking" } else { "idle" },"error":null}) } else { Value::Null }}),
        "/api/wake/listener" => json!({"token":"w","lease_seconds":20,"heartbeat_seconds":5,"holder_client_id":null,"since":null}),
        "/api/wake/listener/heartbeat" => json!({"holder_client_id":null,"since":null}),
        "/api/voice/playback" => json!({"playing":false,"client_ids":[]}),
        "/api/manager/start" => json!({"call_id":"call1","holder":"rune","mode":"live"}),
        "/api/session/s1/open" => json!({"session":session("s1"),"messages":[{"id":"u1","seq":1,"role":"user","created":2.0,
            "parts":[{"type":"text","text":"hello"}]}],"messages_more":false,"turns":[],"starting":null}),
        "/api/session/s1/context" => json!({"used":0,"window":0}),
        "/api/session/s1/input" => json!({"inputs":[],"held":false}),
        _ => {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
            return;
        }
    }.to_string();
    let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
}

fn run(name: &str, size: &str, theme: &str, setup: Setup, script: &str, at: &str) -> Vec<Value> {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || for conn in listener.incoming().flatten() { thread::spawn(move || answer(conn, setup)); });
    let dir = std::env::temp_dir().join(format!("nexus-rune-dots-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(dir.join("rune-prefs.json"), json!({"right_open":setup.right_open,"wake":setup.wake}).to_string()).unwrap();
    std::fs::write(dir.join("script.json"), script).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
    cmd.args(["--realtime", "--at", at, "--size", size, "--theme", theme, "--snap"]).arg(dir.join("shot.png"))
        .arg("--tree").arg(dir.join("tree.json")).arg("--script").arg(dir.join("script.json"))
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s1").env_remove("NEXUS_RUNE_LIVE_MOCK");
    if setup.wake { cmd.env("NEXUS_RUNE_WAKE_TEST", "1"); }
    if setup.speaking { cmd.env("NEXUS_RUNE_LIVE_MOCK", "speaking"); } else if setup.working || setup.live { cmd.env("NEXUS_RUNE_LIVE_MOCK", "1"); }
    let output = cmd.output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {}", String::from_utf8_lossy(&output.stderr));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(dir.join("shot.png"), std::path::Path::new(&keep).join(format!("{name}.png")));
    }
    let tree: Value = serde_json::from_slice(&std::fs::read(dir.join("tree.json")).expect("tree")).expect("tree is JSON");
    let _ = std::fs::remove_dir_all(&dir);
    tree["elements"].as_array().expect("elements").clone()
}

fn find<'a>(tree: &'a [Value], key: &str) -> &'a Value {
    tree.iter().find(|e| e["key"].as_str() == Some(key)).unwrap_or_else(|| panic!("no element {key}"))
}

/// `[x, y, w, h]`.
fn rect(tree: &[Value], key: &str) -> [f64; 4] {
    let r = find(tree, key)["rect"].as_array().expect("rect");
    [0, 1, 2, 3].map(|i| r[i].as_f64().unwrap())
}

#[test]
fn the_control_sits_before_the_right_sidebar_toggle_and_never_overlaps() {
    for (width, cols) in [(600, 24), (900, 36), (1440, 48), (1920, 48)] {
        for (waiting, right_open) in [(false, false), (true, false), (true, true)] {
            let setup = Setup { waiting, right_open, ..Setup::default() };
            let tree = run(&format!("place-{width}-{waiting}-{right_open}"), &format!("{width}x800"), "dark", setup, "[]", "2.0");
            let [x, y, w, h] = rect(&tree, "manager");
            assert_eq!(w, cols as f64 * 2.75 - 0.75 + 8.0, "{width}: the width follows the window only");
            assert_eq!(x + w, width as f64 - 44.0, "{width}: directly before the toggle");
            let toggle = rect(&tree, "right");
            assert_eq!((toggle[0], toggle[0] + toggle[2]), (x + w + 4.0, width as f64 - 8.0), "{width}: the toggle stays in the window");
            assert!(y >= 0.0 && y + h <= 48.0);
            let left = rect(&tree, "Git");
            assert!(left[0] + left[2] <= x, "{width}: clear of the tabs: {left:?} {x}");
            for key in ["waiting", "waiting-elsewhere"] {
                if !waiting { break; }
                let n = rect(&tree, key);
                assert!(n[0] >= left[0] + left[2] && n[0] + n[2] <= x, "{width} {key}: {n:?} between tabs {left:?} and {x}");
            }
        }
    }
}

#[test]
fn the_label_says_start_or_end_and_the_menu_opens_under_the_control() {
    let idle = run("label-idle", "1440x900", "dark", Setup::default(), "[]", "2.0");
    assert_eq!(find(&idle, "manager")["label"], "Start Manager call");
    let script = r#"[{"t":2.0,"type":"tap","key":"manager"},{"t":3.0,"type":"move","x":600,"y":400}]"#;
    let live = run("label-live", "1440x900", "dark", Setup { speaking: true, ..Setup::default() }, script, "3.4");
    assert_eq!(find(&live, "manager")["label"], "End Manager call");
    for width in [600, 1440] {
        // The `manager.header` command: no pointer position, so the menu hangs from the control.
        let script = r#"[{"t":1.2,"type":"key","name":"p","cmd":true,"shift":true},{"t":1.6,"type":"type","text":"Manager"},{"t":2.4,"type":"key","name":"Enter"}]"#;
        let right_click = r#"[{"t":1.5,"type":"secondary-click","key":"manager"}]"#;
        for (name, script) in [("command", script), ("click", right_click)] {
            let tree = run(&format!("menu-{name}-{width}"), &format!("{width}x800"), "light", Setup::default(), script, "3.2");
            let [x, y, w, h] = rect(&tree, "manager-menu");
            let control = rect(&tree, "manager");
            assert!(x >= 8.0 && x + w <= width as f64 - 8.0 && y + h <= 800.0, "{width} {name}: inside the window: {x} {w}");
            assert!(x < control[0] + control[2] && x + w > control[0], "{width} {name}: under the control");
        }
    }
}

/// The review set: every header look at 1440 and 600 px, light and dark.
#[test]
#[ignore = "screenshots: NEXUS_RUNE_SNAP_DIR=<dir> cargo test --test manager_dots -- --ignored"]
fn shots() {
    let away = r#"{"t":3.0,"type":"move","x":300,"y":400}"#;
    let hover = r#"[{"t":2.0,"type":"move","key":"manager"}]"#.to_owned();
    let tap = r#"{"t":2.0,"type":"tap","key":"manager"}"#;
    let speaking = format!("[{tap},{away}]");
    let stop = format!(r#"[{tap},{away},{{"t":3.3,"type":"move","key":"manager"}}]"#);
    let base = Setup { waiting: true, ..Setup::default() };
    for width in [1440, 600] {
        for theme in ["dark", "light"] {
            for (name, setup, script, at) in [
                ("1-idle", base, "[]".to_owned(), "2.5"), ("2-wake", Setup { wake: true, ..base }, "[]".to_owned(), "2.5"),
                ("3-hover-a", base, hover.clone(), "2.6"), ("3-hover-b", base, hover.clone(), "3.1"), ("3-hover-c", base, hover.clone(), "3.7"),
                ("4-speaking", Setup { speaking: true, ..base }, speaking.clone(), "3.8"),
                ("5-stop-listening", Setup { live: true, ..base }, stop.clone(), "4.1"),
                ("5-stop-speaking", Setup { speaking: true, ..base }, stop.clone(), "4.1"),
                ("5-stop-silent", Setup { speaking: false, working: true, ..base }, stop.clone(), "4.1"),
                ("6-working", Setup { working: true, ..base }, speaking.clone(), "3.8"),
            ] {
                run(&format!("{width}-{theme}-{name}"), &format!("{width}x800"), theme, setup, &script, at);
            }
        }
    }
}
