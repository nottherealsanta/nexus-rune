//! Headless CPU benchmark for the Sessions list with the real snapshot's size: 2,476 sessions,
//! 666 roots, 662 of them archived, a few roots with 30+ subagents and a few running.
//!
//! Run with:
//!   cargo test --release --locked --test phone_sessions_perf -- --ignored --nocapture
//!
//! These are Mac CPU numbers, not iPhone ones.

use std::collections::HashSet;
use std::time::Instant;

use rune::Runtime;
use serde_json::json;

use nexus_rune::app::State;
use nexus_rune::model::{Approval, Project, Session};
use nexus_rune::phone::Page;
use nexus_rune::phone_ui;

type Rt = Runtime<State>;

const DT: f64 = 1.0 / 60.0;
const NOW: f64 = 1_700_000_000.0;
const ACTIVE: &str = "root-active-0";

fn session(id: &str, title: String, archived: bool, parent: Option<&str>, status: &str, at: f64) -> Session {
    Session {
        id: id.into(),
        project_id: "p".into(),
        title,
        agent: "build".into(),
        model: "x/m".into(),
        effort: "medium".into(),
        parent_id: parent.map(str::to_owned),
        status: status.into(),
        archived,
        revision: 1,
        updated: at,
        last_user: at,
        created: at - 900.0,
        directory: "/tmp/nexus".into(),
        ..Default::default()
    }
}

fn state(show_archived: bool) -> State {
    let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
    let mut s = State::new(app.handle());
    s.phone_layout.set(true);
    s.phone.page = Page::Sessions;
    s.phone.all_projects = true;
    s.project = Some("p".into());
    s.show_archived = show_archived;
    s.now = NOW;
    s.model.projects.insert("p".into(), Project { id: "p".into(), name: "nexus".into(), path: "/tmp/nexus".into(), status: "current".into(), created: 1.0, ..Default::default() });

    let title = |id: &str| format!("Fix the phone sessions list lag when scrolling and going back ({id})");
    let mut add = |ses: Session| { s.model.sessions.insert(ses.id.clone(), ses); };

    // Four active roots: two have 30+ direct children, one has a nested running descendant, one is waiting on an approval.
    let active_plans: [(&str, usize, usize); 4] = [
        ("root-active-0", 45, 5),
        ("root-active-1", 40, 0),
        ("root-active-2", 10, 0),
        ("root-active-3", 8, 0),
    ];
    for (i, (rid, direct, nested)) in active_plans.iter().enumerate() {
        let at = NOW - (i as f64 + 1.0) * 60.0;
        let status = if *rid == "root-active-2" { "busy" } else if *rid == "root-active-1" { "blocked" } else { "idle" };
        add(session(rid, title(rid), false, None, status, at));
        for k in 0..*direct {
            let cid = format!("{rid}-child-{k}");
            let child_status = if *rid == "root-active-0" && k == 0 { "busy" } else { "idle" };
            add(session(&cid, format!("Subagent {k} of {rid}, working on a slice of the session"), false, Some(rid), child_status, at - (k as f64 + 1.0) * 2.0));
        }
        for k in 0..*nested {
            let cid = format!("{rid}-grandchild-{k}");
            add(session(&cid, format!("Nested subagent {k}"), false, Some(&format!("{rid}-child-0")), if k == 2 { "busy" } else { "idle" }, at - (k as f64 + 1.0)));
        }
    }
    s.model.running.insert("root-active-2".into());
    s.model.running.insert("root-active-0-child-0".into());
    s.model.running.insert("root-active-0-grandchild-2".into());
    s.model.unread.insert("root-active-3".into());
    s.model.approvals.insert("per-1".into(), Approval {
        id: "per-1".into(),
        session_id: "root-active-1".into(),
        call_id: "call-1".into(),
        tool: "bash".into(),
        title: None,
        reason: Some("Run the release test suite".into()),
        args: json!({"command": "cargo test --release --lib"}),
        grantable: true,
    });

    // 662 archived roots, three of them with 30+ subagents, the rest with two or three each.
    let mut child_n = 0usize;
    let big = [65usize, 55, 45];
    for r in 0..662 {
        let rid = format!("root-archived-{r}");
        let at = NOW - 10_000.0 - r as f64 * 100.0;
        add(session(&rid, title(&rid), true, None, "idle", at));
        let kids = if r < big.len() { big[r] } else if r < 219 + 3 { 3 } else { 2 };
        for k in 0..kids {
            let cid = format!("arch-{r}-child-{k}");
            add(session(&cid, format!("Archived subagent {k} of {r}"), true, Some(&rid), "idle", at - (k as f64 + 1.0) * 3.0));
            child_n += 1;
        }
    }
    assert_eq!(s.model.sessions.len(), 2476, "roots and children: {child_n} children");
    assert_eq!(s.model.sessions.values().filter(|x| x.parent_id.is_none()).count(), 666);
    assert_eq!(s.model.sessions.values().filter(|x| x.parent_id.is_none() && x.archived).count(), 662);
    s.model.bump();
    s
}

fn runtime(s: State) -> Rt {
    let mut rt = Runtime::new(s, |s, cx| phone_ui::view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
    rt.check_live_only(false);
    rt
}

fn settle(rt: &mut Rt) {
    for _ in 0..40 { rt.frame(DT); }
}

fn rect(rt: &Rt, key: &str) -> Option<[f32; 4]> {
    rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect)
}

fn tap_key(rt: &mut Rt, key: &str) {
    let r = rect(rt, key).unwrap_or_else(|| panic!("no {key}"));
    let (x, y) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
    rt.touch(1, rune::TouchPhase::Started, x, y, rt.clock());
    rt.frame(DT);
    rt.touch(1, rune::TouchPhase::Ended, x, y, rt.clock());
    rt.frame(DT);
}

fn ms(secs: f64) -> f64 { secs * 1000.0 }

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[v.len() / 2]
}

fn worst(v: &[f64]) -> (usize, f64) {
    let mut at = 0;
    for i in 1..v.len() { if v[i] > v[at] { at = i; } }
    (at, v[at])
}

struct Report {
    build_median: f64,
    build_worst: f64,
    build_rebuilds: u64,
    scroll_median: f64,
    scroll_worst: f64,
    scroll_worst_frame: usize,
    scroll_rebuilds: u64,
    scroll_commits: u64,
    scroll_remounts: u64,
    scroll_relayouts: u64,
    back_median: f64,
    back_worst: f64,
    back_worst_frame: usize,
    back_frames: usize,
    mounted_rows_after: usize,
}

fn measure(show_archived: bool) -> Report {
    // One Sessions view build: force a fresh model version so the whole view rebuilds, and time the frame.
    let mut rt = runtime(state(show_archived));
    settle(&mut rt);
    for _ in 0..2 {
        rt.update(|s, _| s.model.bump());
        rt.frame(DT);
    }
    let mut builds = Vec::new();
    let rebuilds0 = rt.stats.rebuilds;
    for _ in 0..5 {
        let t = Instant::now();
        rt.update(|s, _| s.model.bump());
        rt.frame(DT);
        builds.push(ms(t.elapsed().as_secs_f64()));
    }
    let build_rebuilds = rt.stats.rebuilds - rebuilds0;
    let build_median = median(builds.clone());
    let (_, build_worst) = worst(&builds);

    // 60 frames of a finger scroll: start at y=700 and move up 10 pt each frame.
    let commits0 = rt.stats.commits;
    let rebuilds_before = rt.stats.rebuilds;
    let remounts_before = rt.stats.remounts;
    let relayouts_before = rt.stats.relayouts;
    rt.touch(1, rune::TouchPhase::Started, 195.0, 700.0, rt.clock());
    rt.frame(DT);
    let mut scrolls = Vec::new();
    for i in 1..=60 {
        rt.touch(1, rune::TouchPhase::Moved, 195.0, 700.0 - 10.0 * i as f32, rt.clock());
        let t = Instant::now();
        rt.frame(DT);
        scrolls.push(ms(t.elapsed().as_secs_f64()));
    }
    rt.touch(1, rune::TouchPhase::Ended, 195.0, 100.0, rt.clock());
    let scroll_rebuilds = rt.stats.rebuilds - rebuilds_before;
    let scroll_commits = rt.stats.commits - commits0;
    let scroll_remounts = rt.stats.remounts - remounts_before;
    let scroll_relayouts = rt.stats.relayouts - relayouts_before;
    let scroll_median = median(scrolls.clone());
    let (scroll_worst_frame, scroll_worst) = worst(&scrolls);

    // Back from a conversation (the first active root, with a short history) to the Sessions list.
    let mut back_rt = runtime(state(show_archived));
    settle(&mut back_rt);
    tap_key(&mut back_rt, ACTIVE);
    settle(&mut back_rt);
    assert_eq!(back_rt.state.phone.page, Page::Conversation, "did not open the conversation");
    let messages: Vec<_> = (0..20).map(|i| json!({"id": format!("m{i}"), "seq": i + 1, "role": if i % 2 == 0 { "user" } else { "assistant" },
        "created": NOW - 100.0 + i as f64, "parts": [{"type": "text", "text": format!("message number {i} about the sessions list")}]})).collect();
    back_rt.update(|s, _| s.model.apply_history(ACTIVE, &json!({"messages": messages, "turns": []})));
    settle(&mut back_rt);
    let r = rect(&back_rt, "back").expect("back button");
    let (x, y) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
    back_rt.touch(1, rune::TouchPhase::Started, x, y, back_rt.clock());
    back_rt.frame(DT);
    back_rt.touch(1, rune::TouchPhase::Ended, x, y, back_rt.clock());
    let mut backs = Vec::new();
    for _ in 0..60 {
        let t = Instant::now();
        back_rt.frame(DT);
        backs.push(ms(t.elapsed().as_secs_f64()));
        if back_rt.state.phone.motion.moving.is_none() && back_rt.state.phone.page == Page::Sessions { break; }
    }
    assert_eq!(back_rt.state.phone.page, Page::Sessions, "never returned to Sessions");
    let back_frames = backs.len();
    let back_median = median(backs.clone());
    let (back_worst_frame, back_worst) = worst(&backs);
    let root_ids: HashSet<&str> = back_rt.state.model.sessions.values().filter(|s| s.parent_id.is_none()).map(|s| s.id.as_str()).collect();
    let mounted_rows_after = back_rt.elements().iter().filter_map(|e| e.key.as_deref()).filter(|k| root_ids.contains(k)).collect::<HashSet<_>>().len();

    Report { build_median, build_worst, build_rebuilds, scroll_median, scroll_worst, scroll_worst_frame, scroll_rebuilds, scroll_commits, scroll_remounts, scroll_relayouts,
        back_median, back_worst, back_worst_frame, back_frames, mounted_rows_after }
}

#[ignore = "release benchmark: cargo test --release --locked --lib phone_sessions_perf -- --ignored --nocapture"]
#[test]
fn sessions_list_cpu_benchmark() {
    for (case, show_archived) in [("A", false), ("B", true)] {
        let r = measure(show_archived);
        println!(
            "PHONE_PERF case={case} show_archived={show_archived} build_median={:.2}ms build_worst={:.2}ms build_rebuilds={} \
             scroll_median={:.2}ms scroll_worst={:.2}ms scroll_worst_frame={} scroll_rebuilds={} scroll_remounts={} scroll_relayouts={} scroll_commits={} \
             back_median={:.2}ms back_worst={:.2}ms back_worst_frame={} back_frames={} mounted_root_keys={}",
            r.build_median, r.build_worst, r.build_rebuilds,
            r.scroll_median, r.scroll_worst, r.scroll_worst_frame, r.scroll_rebuilds, r.scroll_remounts, r.scroll_relayouts, r.scroll_commits,
            r.back_median, r.back_worst, r.back_worst_frame, r.back_frames, r.mounted_rows_after
        );
    }
}
