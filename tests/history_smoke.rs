//! The History tab against a fake Core: open it from the palette, select a merge commit and open
//! one file's diff.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

const LOG: &str = r#"{"more":false,"commits":[
{"sha":"aaaaaaa111","parents":["bbbbbbb222","ccccccc333"],"author":"Ada","email":"ada@x","time":1700000000,"subject":"Merge the feature branch","refs":["HEAD -> main","origin/main"]},
{"sha":"bbbbbbb222","parents":["ddddddd444"],"author":"Ada","email":"ada@x","time":1699990000,"subject":"Tidy the parser","refs":[]},
{"sha":"ccccccc333","parents":["eeeeeee555"],"author":"Grace","email":"g@x","time":1699980000,"subject":"Add the feature","refs":["feature"]},
{"sha":"eeeeeee555","parents":["ddddddd444"],"author":"Grace","email":"g@x","time":1699970000,"subject":"Start the feature","refs":[]},
{"sha":"ddddddd444","parents":[],"author":"Ada","email":"ada@x","time":1699900000,"subject":"Initial commit","refs":["tag: v1"]}]}"#;

fn json(path: &str) -> Option<&'static str> {
    Some(match path {
        "/api/info" => r#"{"pid":4242,"home":"/tmp/nexus-rune-history/home"}"#,
        "/api/snapshot" => r#"{"watermark":{"generation":"log_g","head":1,"head_cursor":"log_g:1","floor":0},
            "projects":[{"id":"p1","name":"smoke","path":"/tmp/nexus-rune-history","position":0,"status":"current","created":1.0}],
            "sessions":[],"running":[],"approvals":[],"questions":[]}"#,
        "/api/model" => r#"{"models":[]}"#,
        "/api/config" => r#"{"values":{},"revision":"rev1"}"#,
        "/api/manager" => r#"{"enabled":false}"#,
        "/api/project/p1/git/log" => LOG,
        "/api/project/p1/git/commit" => r#"{"commit":{"sha":"aaaaaaa111","parents":["bbbbbbb222","ccccccc333"],"author":"Ada","email":"ada@x","time":1700000000,"subject":"Merge the feature branch","refs":[],"body":"Brings in the feature."},
            "files":[{"path":"src/feature.rs","old_path":null,"status":"A","added":2,"removed":0}],"clipped":false}"#,
        "/api/project/p1/git/commit/diff" => r#"{"path":"src/feature.rs","diff":"diff --git a/src/feature.rs b/src/feature.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/feature.rs\n@@ -0,0 +1,2 @@\n+fn feature() {}\n+fn more() {}\n","clipped":false}"#,
        _ => return None,
    })
}

fn answer(mut conn: TcpStream, requests: Arc<Mutex<Vec<String>>>) {
    let mut data = Vec::new();
    let mut buf = [0u8; 8192];
    while !data.windows(4).any(|w| w == b"\r\n\r\n") {
        match conn.read(&mut buf) { Ok(0) | Err(_) => break, Ok(n) => data.extend_from_slice(&buf[..n]) }
    }
    let raw = String::from_utf8_lossy(&data);
    let target = raw.split_whitespace().nth(1).unwrap_or("/").to_owned();
    requests.lock().unwrap().push(target.clone());
    let (status, body) = match json(target.split('?').next().unwrap_or("")) { Some(b) => ("200 OK", b), None => ("404 Not Found", "{}") };
    let _ = write!(conn, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
}

fn run(name: &str, script: &str, at: &str) -> (Vec<String>, Vec<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let requests: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = requests.clone();
    thread::spawn(move || { for conn in listener.incoming().flatten() { let log = log.clone(); thread::spawn(move || answer(conn, log)); } });
    let dir = std::env::temp_dir().join(format!("nexus-rune-history-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (tree, snap, file) = (dir.join("tree.json"), dir.join("shot.png"), dir.join("script.json"));
    std::fs::write(&file, script).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nexus-rune"))
        .args(["--realtime", "--at", at, "--size", "1440x900", "--snap"]).arg(&snap).arg("--tree").arg(&tree).arg("--script").arg(&file)
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    if let Ok(keep) = std::env::var("NEXUS_RUNE_SNAP_DIR") {
        let _ = std::fs::create_dir_all(&keep);
        let _ = std::fs::copy(&snap, std::path::Path::new(&keep).join(format!("{name}.png")));
    }
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&tree).unwrap()).unwrap();
    let texts = v["elements"].as_array().unwrap().iter().filter_map(|e| e["text"].as_str().map(str::to_owned)).collect();
    let _ = std::fs::remove_dir_all(&dir);
    let requests = requests.lock().unwrap().clone();
    (texts, requests)
}

#[test]
fn history_selects_a_commit_and_opens_its_file_diff() {
    const OPEN: &str = r#"{"t":3.0,"type":"key","name":"p","cmd":true,"shift":true},{"t":3.6,"type":"type","text":"Git history"},{"t":4.4,"type":"key","name":"Enter"},{"t":5.4,"type":"tap","key":"history:aaaaaaa111"}"#;
    let (texts, _) = run("history-merge", &format!("[{OPEN}]"), "6.8");
    for want in ["Tidy the parser", "HEAD -> main", "src/feature.rs", "Copy"] {
        assert!(texts.iter().any(|t| t.contains(want)), "{want} missing: {texts:?}");
    }
    let script = format!(r#"[{OPEN},{{"t":6.6,"type":"tap","key":"history-file:src/feature.rs"}}]"#);
    let (texts, requests) = run("history-diff", &script, "8.0");
    assert!(requests.iter().any(|r| r.starts_with("/api/project/p1/git/commit/diff?") && r.contains("sha=aaaaaaa111")), "{requests:?}");
    assert!(texts.iter().any(|t| t.contains("feature.rs @ aaaaaaa")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("fn feature")), "{texts:?}");
}
