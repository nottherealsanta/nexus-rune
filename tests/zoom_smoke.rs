//! Whole-UI zoom: Cmd+= steps the view, persists to rune-prefs.json and restores on restart.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;

use serde_json::{Value, json};

fn answer(mut stream: TcpStream) {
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
    let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let path_only = path.split('?').next().unwrap_or(&path).to_owned();
    if path_only == "/api/event" {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-zoom\"}\n\n");
        return;
    }
    let session = json!({"id":"s1","project_id":"p1","title":"Zoom proof","agent":"build","model":"m/one","effort":"high","status":"idle",
        "revision":3,"created":1.0,"updated":1.0,"archived":false,"tools":[],"disabled_tools":[]});
    let body: String = match path_only.as_str() {
        "/api/info" => r#"{"pid":4242,"home":"/tmp/nexus-rune-zoom/home","version":"0.10.0","api_version":{"major":1,"minor":8}}"#.into(),
        "/api/snapshot" => serde_json::to_string(&json!({
            "watermark":{"generation":"log_zoom","head":1,"head_cursor":"log_zoom:1","floor":0},
            "projects":[{"id":"p1","name":"alpha","path":"/tmp/nexus-rune-zoom","position":0,"status":"current","created":1.0}],
            "sessions":[session],"running":[],"approvals":[],"questions":[]
        })).unwrap(),
        "/api/model" => r#"{"models":[{"ref":"m/one","name":"One","context":200000,"efforts":["low","high"]}]}"#.into(),
        "/api/config" => r#"{"values":{},"revision":"rev1"}"#.into(),
        "/api/manager" => r#"{"enabled":false,"call":null}"#.into(),
        "/api/project/p1/worktrees" => r#"{"worktrees":[]}"#.into(),
        "/api/session/s1/open" => serde_json::to_string(&json!({"session": session,
            "messages":[{"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"Zoom the whole interface"}]},
                        {"id":"a1","seq":2,"role":"assistant","created":3.0,"parts":[{"type":"text","text":"Every icon, label and layout edge scales together, like browser page zoom."}]}],
            "messages_more":false,"turns":[],"starting":null})).unwrap(),
        "/api/services" | "/api/browser" => "{}".into(),
        _ => String::new(),
    };
    if body.is_empty() {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    } else {
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
    }
}

fn run(home: &Path, script: Option<&str>, label: &str) -> Value {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || for conn in listener.incoming().flatten() { thread::spawn(move || answer(conn)); });
    let snap = home.join(format!("{label}.png"));
    let tree = home.join(format!("{label}.json"));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
    cmd.args(["--realtime", "--at", "2.6", "--size", "1440x900", "--theme", "light", "--snap"]).arg(&snap).arg("--tree").arg(&tree);
    if let Some(script) = script {
        let file = home.join(format!("{label}-script.json"));
        std::fs::write(&file, script).unwrap();
        cmd.arg("--script").arg(&file);
    }
    let output = cmd.env("NEXUS_URL", &url).env("NEXUS10_HOME", home).env("NEXUS_RUNE_SESSION", "s1")
        .output().expect("run the Rune binary");
    assert!(output.status.success(), "client exited: {:?}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(&snap, PathBuf::from(&keep).join(format!("{label}.png")));
    }
    serde_json::from_slice(&std::fs::read(&tree).expect("tree was written")).expect("tree is JSON")
}

fn scale_of(tree: &Value) -> f64 { tree["scale"].as_f64().unwrap() }

#[test]
fn cmd_equals_zooms_the_whole_ui_persists_and_restores_on_restart() {
    let base = std::env::temp_dir().join(format!("nexus-rune-zoom-{}", std::process::id()));
    let zoomed = base.join("zoomed");
    let plain = base.join("plain");
    for d in [&zoomed, &plain] { let _ = std::fs::remove_dir_all(d); std::fs::create_dir_all(d).unwrap(); }

    let script = r#"[{"t":1.4,"type":"key","name":"=","cmd":true},{"t":1.8,"type":"key","name":"=","cmd":true}]"#;
    let at_100 = run(&plain, None, "zoom-100");
    let base_scale = scale_of(&at_100);
    assert_eq!(at_100["viewport"], json!([1440.0, 900.0]));

    let at_125 = run(&zoomed, Some(script), "zoom-125");
    assert!((scale_of(&at_125) - base_scale * 1.25).abs() < 1e-4, "scale {} vs {}", scale_of(&at_125), base_scale * 1.25);
    assert_eq!(at_125["viewport"], json!([1152.0, 720.0]));
    let prefs: Value = serde_json::from_str(&std::fs::read_to_string(zoomed.join("rune-prefs.json")).unwrap()).unwrap();
    assert_eq!(prefs["zoom"], json!(1.25));

    let restarted = run(&zoomed, None, "zoom-125-restart");
    assert!((scale_of(&restarted) - base_scale * 1.25).abs() < 1e-4);
    assert_eq!(restarted["viewport"], json!([1152.0, 720.0]));
    let _ = std::fs::remove_dir_all(&base);
}
