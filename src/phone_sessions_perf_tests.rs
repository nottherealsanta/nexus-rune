//! Validation for the indexed session tree and the windowed Sessions list.

use std::collections::HashSet;

use rune::{ElementInfo, Runtime, TouchPhase};
use serde_json::json;

use super::*;
use crate::model::{Approval, Model, Need, NeedState, Project, Session};
use crate::phone::Page;

type Rt = Runtime<State>;

const DT: f64 = 1.0 / 60.0;
const NOW: f64 = 1_700_000_000.0;

fn old_children<'a>(m: &'a Model, id: &str) -> Vec<&'a Session> {
    let mut ss: Vec<&Session> = m.sessions.values().filter(|s| s.parent_id.as_deref() == Some(id)).collect();
    ss.sort_by(|a, b| a.updated.total_cmp(&b.updated).then(a.id.cmp(&b.id)));
    ss
}

fn old_busy(m: &Model, id: &str) -> bool {
    m.running.contains(id) || m.sessions.get(id).is_some_and(|s| s.status == "busy")
        || m.sessions.values().any(|c| c.parent_id.as_deref() == Some(id) && old_busy(m, &c.id))
}

fn old_attention(m: &Model, id: &str) -> bool {
    if let Some(root) = m.sessions.get(id).filter(|x| m.has_attention && x.parent_id.is_none() && x.kind != "manager") {
        return root.need.as_ref().is_some_and(|n| n.state == NeedState::Waiting);
    }
    m.approvals.values().any(|a| a.session_id == id)
        || m.questions.values().any(|q| q.session_id == id)
        || m.saved_waiting.contains(id)
        || m.sessions.values().any(|c| c.parent_id.as_deref() == Some(id) && old_attention(m, &c.id))
}

fn old_tree(m: &Model, id: &str) -> Vec<String> {
    let mut out = vec![id.to_owned()];
    let mut i = 0;
    while i < out.len() && out.len() < 512 {
        let kids: Vec<String> = old_children(m, &out[i]).iter().map(|c| c.id.clone()).collect();
        out.extend(kids);
        i += 1;
    }
    out
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn random_state(seed: u64, has_attention: bool) -> State {
    let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
    let mut s = State::new(app.handle());
    let mut rng = Rng(seed);
    let n = 180usize;
    for i in 0..n {
        let id = format!("s{i}");
        let parent = if i == 0 || rng.next() % 6 == 0 { None } else { Some(format!("s{}", rng.next() as usize % i)) };
        let status = if rng.next() % 9 == 0 { "busy" } else { "idle" };
        let updated = (rng.next() % 16) as f64;
        let kind = if i % 37 == 0 { "manager" } else { "" };
        let need = if has_attention && parent.is_none() && rng.next() % 3 == 0 {
            Some(Need { state: match rng.next() % 3 { 0 => NeedState::Waiting, 1 => NeedState::Failed, _ => NeedState::Finished }, since: updated, reason: String::new(), session_id: id.clone() })
        } else { None };
        s.model.sessions.insert(id.clone(), Session {
            id: id.clone(), project_id: "p".into(), kind: kind.into(), title: format!("Session {i}"), agent: "build".into(),
            parent_id: parent, status: status.into(), updated, last_user: updated, created: updated, revision: 1, need,
            ..Default::default()
        });
        if rng.next() % 11 == 0 { s.model.running.insert(id.clone()); }
        if rng.next() % 5 == 0 { s.model.unread.insert(id.clone()); }
        if rng.next() % 13 == 0 { s.model.failed.insert(id.clone()); }
        if rng.next() % 17 == 0 {
            let aid = format!("a{i}");
            s.model.approvals.insert(aid.clone(), Approval { id: aid, session_id: id.clone(), call_id: String::new(), tool: "bash".into(), title: None, reason: None, args: json!({}), grantable: true });
        }
        if rng.next() % 23 == 0 { s.model.saved_waiting.insert(id); }
    }
    s.model.has_attention = has_attention;
    s.model.bump();
    s
}

#[test]
fn indexed_children_busy_attention_and_tree_match_the_old_scans() {
    for (seed, has_attention) in [(0x1234_5678_9abc_def0, false), (0x0fed_cba9_8765_4321, true)] {
        let s = random_state(seed, has_attention);
        let m = &s.model;
        let ids: Vec<String> = m.sessions.keys().cloned().collect();
        for id in &ids {
            let want: Vec<&str> = old_children(m, id).iter().map(|x| x.id.as_str()).collect();
            let got: Vec<&str> = m.children_of(id).iter().map(|x| x.id.as_str()).collect();
            assert_eq!(got, want, "children of {id}");
            assert_eq!(m.busy(id), old_busy(m, id), "busy {id}");
            assert_eq!(m.attention(id), old_attention(m, id), "attention {id}");
            assert_eq!(crate::phone::tree(&s, id), old_tree(m, id), "tree {id}");
        }
    }
}

#[test]
fn indexed_tree_keeps_the_512_cap_and_cycles_terminate() {
    let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
    let mut s = State::new(app.handle());
    let mut prev = String::new();
    for i in 0..600 {
        let id = format!("c{i}");
        let parent = if i == 0 { None } else { Some(prev.clone()) };
        s.model.sessions.insert(id.clone(), Session { id: id.clone(), parent_id: parent, updated: (600 - i) as f64, ..Default::default() });
        prev = id;
    }
    s.model.bump();
    let tree = crate::phone::tree(&s, "c0");
    assert_eq!(tree.len(), 512, "the cap");
    assert_eq!(tree, old_tree(&s.model, "c0"));

    s.model.sessions.insert("x".into(), Session { id: "x".into(), parent_id: Some("y".into()), updated: 1.0, ..Default::default() });
    s.model.sessions.insert("y".into(), Session { id: "y".into(), parent_id: Some("x".into()), updated: 2.0, ..Default::default() });
    s.model.bump();
    assert!(!s.model.busy("x"));
    assert!(!s.model.attention("x"));
    assert!(crate::phone::tree(&s, "x").len() <= 512);
    s.model.approvals.insert("a".into(), Approval { id: "a".into(), session_id: "y".into(), call_id: String::new(), tool: "bash".into(), title: None, reason: None, args: json!({}), grantable: true });
    assert!(s.model.attention("x"));
}

fn session(id: &str, archived: bool, parent: Option<&str>, status: &str, at: f64) -> Session {
    Session {
        id: id.into(), project_id: "p".into(), title: format!("Session {id} with a title long enough to wrap on a phone"),
        agent: "build".into(), model: "x/m".into(), effort: "medium".into(), parent_id: parent.map(str::to_owned), status: status.into(),
        archived, revision: 1, updated: at, last_user: at, created: at - 900.0, directory: "/tmp/nexus".into(), ..Default::default()
    }
}

fn big_state(show_archived: bool) -> State {
    let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
    let mut s = State::new(app.handle());
    s.phone_layout.set(true);
    s.phone.page = Page::Sessions;
    s.phone.all_projects = true;
    s.project = Some("p".into());
    s.show_archived = show_archived;
    s.now = NOW;
    s.model.projects.insert("p".into(), Project { id: "p".into(), name: "nexus".into(), path: "/tmp/nexus".into(), status: "current".into(), created: 1.0, ..Default::default() });
    let mut add = |ses: Session| { s.model.sessions.insert(ses.id.clone(), ses); };
    for i in 0..4 {
        let rid = format!("root-active-{i}");
        let at = NOW - (i as f64 + 1.0) * 60.0;
        add(session(&rid, false, None, if i == 2 { "busy" } else { "idle" }, at));
        let kids = if i == 0 { 45 } else if i == 1 { 40 } else if i == 2 { 10 } else { 8 };
        for k in 0..kids {
            add(session(&format!("{rid}-child-{k}"), false, Some(&rid), if i == 0 && k == 0 { "busy" } else { "idle" }, at - k as f64));
        }
        if i == 0 {
            for k in 0..5 {
                add(session(&format!("{rid}-grandchild-{k}"), false, Some(&format!("{rid}-child-0")), if k == 2 { "busy" } else { "idle" }, at - k as f64));
            }
        }
    }
    s.model.running.insert("root-active-2".into());
    s.model.running.insert("root-active-0-child-0".into());
    s.model.running.insert("root-active-0-grandchild-2".into());
    s.model.approvals.insert("per-1".into(), Approval {
        id: "per-1".into(), session_id: "root-active-1".into(), call_id: "call-1".into(), tool: "bash".into(),
        title: None, reason: Some("Run the release test suite".into()), args: json!({"command": "cargo test --release --lib"}), grantable: true,
    });
    for r in 0..662 {
        let rid = format!("root-archived-{r}");
        let at = NOW - 10_000.0 - r as f64 * 100.0;
        add(session(&rid, true, None, "idle", at));
        let kids = if r < 3 { [65usize, 55, 45][r] } else if r < 222 { 3 } else { 2 };
        for k in 0..kids { add(session(&format!("arch-{r}-child-{k}"), true, Some(&rid), "idle", at - (k as f64 + 1.0) * 3.0)); }
    }
    assert_eq!(s.model.sessions.len(), 2476);
    s.model.bump();
    s
}

fn big_runtime(show_archived: bool) -> Rt {
    let mut rt = Runtime::new(big_state(show_archived), |s, cx| view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
    rt.check_live_only(false);
    for _ in 0..20 { rt.frame(DT); }
    rt
}

fn settle(rt: &mut Rt) {
    for _ in 0..50 {
        rt.frame(DT);
        if rt.state.phone.motion.moving.is_none() { break; }
    }
}

fn mounted_roots(rt: &Rt) -> HashSet<String> {
    let ids: HashSet<&str> = rt.state.model.sessions.values().filter(|s| s.parent_id.is_none()).map(|s| s.id.as_str()).collect();
    rt.elements().into_iter().filter_map(|e: ElementInfo| e.key).filter(|k| ids.contains(k.as_str())).collect()
}

fn visible_root(rt: &Rt) -> Option<String> {
    let ids: HashSet<&str> = rt.state.model.sessions.values().filter(|s| s.parent_id.is_none()).map(|s| s.id.as_str()).collect();
    rt.elements().into_iter().find_map(|e| {
        let key = e.key?;
        (ids.contains(key.as_str()) && e.rect[1] > 70.0 && e.rect[1] + e.rect[3] < 760.0).then_some(key)
    })
}

fn tap_key(rt: &mut Rt, key: &str) {
    let e = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("no {key}"));
    let (x, y) = (e.rect[0] + e.rect[2] / 2.0, e.rect[1] + e.rect[3] / 2.0);
    rt.touch(1, TouchPhase::Started, x, y, rt.clock());
    rt.frame(DT);
    rt.touch(1, TouchPhase::Ended, x, y, rt.clock());
    rt.frame(DT);
}

fn scroll_to(rt: &mut Rt, y: f32) {
    rt.update(move |_, tx| tx.scroll_to_instant("list", 0.0, y));
    for _ in 0..8 { rt.frame(DT); }
}

#[test]
fn case_b_mounted_rows_stay_bounded_and_scroll_survives_back() {
    let mut rt = big_runtime(true);
    assert!(mounted_roots(&rt).len() <= 40, "at top: {}", mounted_roots(&rt).len());
    let mut max_mounted = mounted_roots(&rt).len();
    for step in 1..=12 {
        scroll_to(&mut rt, step as f32 * 2500.0);
        let n = mounted_roots(&rt).len();
        max_mounted = max_mounted.max(n);
        assert!(n > 0, "empty at step {step}");
        assert!(n <= 40, "too many mounted at step {step}: {n}");
    }
    // To the very end: repeat the oversized jump as measured extents replace the estimates.
    for _ in 0..4 {
        scroll_to(&mut rt, 10_000_000.0);
        max_mounted = max_mounted.max(mounted_roots(&rt).len());
    }
    let (_, end) = rt.scroll_offset_f64("list").expect("list offset");
    assert!(end > 20_000.0, "not near the end: {end}");
    assert!(mounted_roots(&rt).contains("root-archived-661"), "the last root is not mounted: {}", mounted_roots(&rt).len());
    assert!(max_mounted <= 40, "worst mounted rows: {max_mounted}");

    // A mid-list scroll position survives opening a visible session and going back.
    scroll_to(&mut rt, 9000.0);
    let before = rt.scroll_offset_f64("list").expect("list offset").1;
    assert!(before > 1000.0);
    let id = visible_root(&rt).expect("no visible root row");
    let top_before = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(id.as_str())).expect("row").rect[1];
    tap_key(&mut rt, &id);
    settle(&mut rt);
    assert_eq!(rt.state.phone.page, Page::Conversation);
    tap_key(&mut rt, "back");
    settle(&mut rt);
    for _ in 0..5 { rt.frame(DT); }
    assert_eq!(rt.state.phone.page, Page::Sessions);
    let top_after = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(id.as_str())).expect("row after back").rect[1];
    assert!((top_after - top_before).abs() < 0.5, "row jumped: {top_before} -> {top_after}");
    assert!(visible_root(&rt).is_some(), "no rows after back");
    assert!(mounted_roots(&rt).len() <= 40);
}
