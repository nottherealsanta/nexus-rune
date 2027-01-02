//! The left sidebar's idle background-shell mark against a fake Core: shown under the status icon on
//! an unopened idle row, absent on busy, unread and ordinary rows, and aligned like the rows beside it;
//! and the browser tab count on the second line of rows whose session tree has tabs open.
//! `NEXUS_RUNE_SNAP_DIR` keeps a screenshot of every run.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::thread;

use serde_json::{Value, json};

#[derive(Clone, Copy, Default)]
struct Setup {
    reduced: bool,
}

fn session(id: &str, title: &str, status: &str, running_shells: Option<u64>, attention: Option<Value>) -> Value {
    let mut v = json!({"id":id,"project_id":"p1","title":title,"agent":"build","model":"m/one","status":status,
        "revision":1,"created":1.0,"updated":1.0,"last_user_message_at":1.0,"archived":false});
    if let Some(n) = running_shells { v["running_shells"] = json!(n); }
    if let Some(a) = attention { v["attention"] = a; }
    v
}

fn sessions() -> Vec<Value> {
    let mut child = session("s_child", "Subagent with a tab", "idle", None, None);
    child["parent_id"] = json!("s_both");
    let mut placed = session("s_placed", "Ticket in a worktree", "idle", None, None);
    placed["directory"] = json!("/tmp/nexus-rune-shells-wt");
    vec![
        session("s_shells", "Shells running", "idle", Some(2), None),
        session("s_plain", "Ordinary row", "idle", None, None),
        session("s_unread", "Unread row", "idle", None, Some(json!({"state":"finished","since":1.0,"reason":"","session_id":"s_unread"}))),
        session("s_busy", "Busy row", "busy", Some(3), None),
        session("s_open", "Open session", "idle", None, None),
        session("s_tabs", "Tabs open", "idle", None, None),
        session("s_busytabs", "Busy with a tab", "busy", None, None),
        session("s_both", "Shell and tabs", "idle", Some(1), None),
        session("s_ticket", "Works on a ticket", "idle", None, None),
        placed,
        child,
    ]
}

fn tabs() -> Value {
    let tab = |id: &str, session: &str| json!({"id":id,"session":session,"browser":"nexus","title":"Page","url":"https://example.com","mode":"own"});
    json!({"tabs":[tab("t1", "s_tabs"), tab("t2", "s_tabs"), tab("t3", "s_busytabs"), tab("t4", "s_both"), tab("t5", "s_child")]})
}

fn answer(mut stream: TcpStream, setup: Setup) {
    let mut buf = [0u8; 8192];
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
    if path == "/api/event" {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\nconnection: close\r\n\r\nevent: server.connected\ndata: {\"stream_id\":\"stream-shells\"}\n\n");
        thread::sleep(std::time::Duration::from_secs(30));
        return;
    }
    let body = match path {
        "/api/info" => json!({"pid":1,"home":"/tmp/nexus-rune-shells","version":"0.10.0","api_version":{"major":1,"minor":7}}),
        "/api/snapshot" => json!({"watermark":{"generation":"log_shells","head":1,"head_cursor":"log_shells:1","floor":0},
            "projects":[{"id":"p1","name":"shells","path":"/tmp/nexus-rune-shells","position":0,"status":"current","created":1.0}],
            "sessions":sessions(),"running":[],"approvals":[],"questions":[]}),
        "/api/config" => json!({"values":{"ui":{"reduced_motion":setup.reduced}},"revision":"r1"}),
        "/api/model" => json!({"models":[{"ref":"m/one","name":"One","context":100000,"efforts":["medium"]}]}),
        "/api/agent" => json!({"agents":[{"name":"build","mode":"primary"}]}),
        "/api/project/p1/worktrees" => json!({"worktrees":[{"path":"/tmp/nexus-rune-shells","branch":"main","main":true},
            {"path":"/tmp/nexus-rune-shells-wt","branch":"feat/a-rather-long-branch-name-for-a-row","main":false}]}),
        "/api/ticket" => json!({"tickets":[
            {"id":"NEX-3","title":"An older ticket","status":"done","updated":9.0,"session":{"id":"s_ticket"}},
            {"id":"NEX-14","title":"Faster session search on the real database","status":"in_progress","updated":5.0,"session":{"id":"s_ticket"}},
            {"id":"NEX-15","title":"In a worktree","status":"in_progress","updated":5.0,"session":{"id":"s_placed"}},
            {"id":"NEX-16","title":"Not started","status":"todo","updated":5.0,"session":null}]}),
        "/api/manager" => json!({"enabled":false}),
        "/api/browser/tabs" => tabs(),
        "/api/session/s_open/open" => json!({"session":session("s_open", "Open session", "idle", None, None),
            "messages":[{"id":"u1","seq":1,"role":"user","created":2.0,"parts":[{"type":"text","text":"hello"}]}],
            "messages_more":false,"turns":[],"starting":null}),
        "/api/session/s_open/context" => json!({"used":0,"window":0}),
        "/api/session/s_open/input" => json!({"inputs":[],"held":false}),
        "/api/session/s_open/seen" => json!({}),
        _ => {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
            return;
        }
    }.to_string();
    let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
}

fn run(name: &str, theme: &str, setup: Setup) -> Vec<Value> {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a fake Core");
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || for conn in listener.incoming().flatten() { thread::spawn(move || answer(conn, setup)); });
    let dir = std::env::temp_dir().join(format!("nexus-rune-shells-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(dir.join("script.json"), "[]").unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus-rune"));
    cmd.args(["--realtime", "--at", "2.0", "--size", "1440x800", "--theme", theme, "--snap"]).arg(dir.join("shot.png"))
        .arg("--tree").arg(dir.join("tree.json")).arg("--script").arg(dir.join("script.json"))
        .env("NEXUS_URL", &url).env("NEXUS10_HOME", &dir).env("NEXUS_RUNE_SESSION", "s_open").env_remove("NEXUS_RUNE_LIVE_MOCK");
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

fn find<'a>(tree: &'a [Value], key: &str) -> Option<&'a Value> {
    tree.iter().find(|e| e["key"].as_str() == Some(key))
}

fn rect(tree: &[Value], key: &str) -> [f64; 4] {
    let r = find(tree, key).unwrap_or_else(|| panic!("no element {key}"))["rect"].as_array().expect("rect");
    [0, 1, 2, 3].map(|i| r[i].as_f64().unwrap())
}

fn center(r: [f64; 4]) -> (f64, f64) { (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0) }

#[test]
fn shell_mark_shows_on_an_unopened_idle_row_and_keeps_text_aligned() {
    for (name, theme) in [("light-running-shells", "light"), ("dark-running-shells", "dark")] {
        let tree = run(name, theme, Setup::default());
        let mark = find(&tree, "row-running-shells-s_shells").unwrap_or_else(|| panic!("{theme}: mark missing"));
        assert_eq!(mark["rect"].as_array().unwrap()[2], 14.0);
        assert_eq!(mark["rect"].as_array().unwrap()[3], 14.0);
        for absent in ["s_plain", "s_unread", "s_busy", "s_open"] {
            assert!(find(&tree, &format!("row-running-shells-{absent}")).is_none(), "{theme}: unexpected mark on {absent}");
        }
        let label = |id: &str| find(&tree, id).unwrap()["label"].as_str().unwrap().to_owned();
        assert!(label("s_shells").contains("2 shells running"), "{theme}: {}", label("s_shells"));
        assert_eq!(label("s_plain"), "Ordinary row, idle");
        assert_eq!(label("s_unread"), "Unread row, finished");
        assert_eq!(label("s_busy"), "Busy row, running");

        // An idle session has no mark of its own, so its shells take the mark's place, centred where the others' marks are.
        assert!(find(&tree, "row-status-s_plain").is_none(), "{theme}: an idle row has no mark");
        let (mx, _) = center(rect(&tree, "row-running-shells-s_shells"));
        let (ux, _) = center(rect(&tree, "row-status-s_unread"));
        assert!((mx - ux).abs() < 0.5, "{theme}: marks share one column: {mx} vs {ux}");

        let title = |text: &str| tree.iter().find(|e| e["text"].as_str() == Some(text) && e["role"].as_str() == Some("text"))
            .unwrap_or_else(|| panic!("{theme}: no title {text}"))["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect::<Vec<_>>();
        let title_at = |id: &str, a: Vec<f64>| {
            let r = rect(&tree, id);
            (a[0] - r[0], a[1] - r[1], r[3])
        };
        let (a, b, c) = (title("Shells running"), title("Ordinary row"), title("Unread row"));
        let (a, b, c) = (title_at("s_shells", a), title_at("s_plain", b), title_at("s_unread", c));
        assert!((a.0 - b.0).abs() < 0.01 && (a.0 - c.0).abs() < 0.01, "{theme}: title x moved: {a:?} {b:?} {c:?}");
        assert!((a.1 - b.1).abs() < 0.01 && (a.1 - c.1).abs() < 0.01, "{theme}: title y moved: {a:?} {b:?} {c:?}");
        assert!((a.2 - b.2).abs() < 0.01 && (a.2 - c.2).abs() < 0.01, "{theme}: row height changed: {a:?} {b:?} {c:?}");
    }
}

#[test]
fn browser_tabs_show_apart_from_the_shell_mark() {
    for (name, theme) in [("light-browser-tabs", "light"), ("dark-browser-tabs", "dark")] {
        let tree = run(name, theme, Setup::default());
        let label = |id: &str| find(&tree, id).unwrap()["label"].as_str().unwrap().to_owned();
        for (id, count) in [("s_tabs", "2 browser tabs"), ("s_busytabs", "1 browser tab"), ("s_both", "2 browser tabs")] {
            assert!(find(&tree, &format!("row-tabs-{id}")).is_some(), "{theme}: no tab count on {id}");
            assert!(label(id).contains(count), "{theme}: {}", label(id));
        }
        for absent in ["s_shells", "s_plain", "s_unread", "s_busy", "s_open"] {
            assert!(find(&tree, &format!("row-tabs-{absent}")).is_none(), "{theme}: unexpected tab count on {absent}");
            assert!(!label(absent).contains("browser"), "{theme}: {}", label(absent));
        }
        assert!(label("s_both").contains("shell running"), "{theme}: {}", label("s_both"));
        let (shell, tab) = (rect(&tree, "row-running-shells-s_both"), rect(&tree, "row-tabs-s_both"));
        assert!(shell[0] + shell[2] < tab[0], "{theme}: shell mark {shell:?} and tab count {tab:?} overlap");
        assert_eq!(rect(&tree, "s_tabs")[3], rect(&tree, "s_plain")[3], "{theme}: row height changed");
    }
}

#[test]
fn a_row_shows_its_sessions_ticket() {
    for (name, theme) in [("light-row-ticket", "light"), ("dark-row-ticket", "dark")] {
        let tree = run(name, theme, Setup::default());
        let shown = |text: &str| tree.iter().any(|e| e["text"].as_str() == Some(text));
        assert!(shown("NEX-14 Faster session search on the real database"), "{theme}: the ticket in progress, not the done one");
        assert!(shown("NEX-15") && !shown("NEX-15 In a worktree"), "{theme}: only the number beside a branch");
        assert!(find(&tree, "s_ticket").unwrap()["label"].as_str().unwrap().contains("ticket NEX-14"));
        for id in ["s_ticket", "s_placed"] {
            let (row, mark) = (rect(&tree, id), rect(&tree, &format!("row-ticket-{id}")));
            assert!(mark[0] >= row[0] && mark[0] + mark[2] <= row[0] + row[2], "{theme}: {mark:?} leaves {row:?}");
            assert_eq!(row[3], rect(&tree, "s_plain")[3], "{theme}: row height changed");
        }
        assert!(find(&tree, "row-ticket-s_plain").is_none());
    }
}

#[test]
fn reduced_motion_still_draws_the_held_mark() {
    let tree = run("reduced-shells", "dark", Setup { reduced: true });
    let mark = find(&tree, "row-running-shells-s_shells").expect("reduced-motion mark");
    assert_eq!(mark["rect"].as_array().unwrap()[2], 14.0);
    assert!(find(&tree, "row-running-shells-s_plain").is_none());
}
