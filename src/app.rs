//! Nexus on Rune: the app state, its actions, and the view.
//!
//! The layout follows NSH (projects and sessions on the left, the session timeline in the middle,
//! the composer at the bottom) with a calmer design: one reading column, quiet tool rows that open on
//! click, and pending approvals and questions docked above the composer where the reply is typed.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rune::{AppHandle, El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, memo, row, text};
use rune_kit::shell::{PaneState, RowStatus, Sidebar, SidebarRow, SidebarSection};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Markdown, Spinner, TextArea};
use serde_json::{Value, json};

use crate::model::{Applied, Approval, Conn, Message, Model, Part, Question};
use crate::net::{self, SyncMsg};
use crate::theme::{Tokens, kit, tokens};

/// Root sessions listed per project before "Show more".
const PER_PROJECT: usize = 8;
const COLUMN: f32 = 760.0;

pub struct State {
    pub model: Model,
    pub conn: Conn,
    pub handle: AppHandle<State>,
    pub resync: Arc<AtomicBool>,
    pub sidebar: PaneState,
    pub draft: TextEdit,
    pub sending: bool,
    pub notice: Option<String>,
    /// Tool rows the user opened, by call id.
    pub open_tools: HashSet<String>,
    /// Projects whose session list is collapsed, and those showing every session.
    pub collapsed: HashSet<String>,
    pub expanded: HashSet<String>,
    /// Selected options per question item, and free-text answers.
    pub picks: std::collections::HashMap<(String, String), Vec<String>>,
    pub answer: TextEdit,
    pub dark: Option<bool>,
}

impl State {
    pub fn new(handle: AppHandle<State>) -> State {
        State {
            model: Model::default(),
            conn: Conn::Connecting,
            handle,
            resync: Arc::new(AtomicBool::new(false)),
            sidebar: PaneState::new(280.0).range(200.0, 440.0),
            draft: TextEdit::new(""),
            sending: false,
            notice: None,
            open_tools: HashSet::new(),
            collapsed: HashSet::new(),
            expanded: HashSet::new(),
            picks: Default::default(),
            answer: TextEdit::new(""),
            dark: None,
        }
    }
}

// --------------------------------------------------------------------------------------- sync glue

pub fn start(s: &mut State) {
    net::start_sync(s.handle.clone(), s.resync.clone(), on_sync);
}

fn on_sync(s: &mut State, m: SyncMsg, tx: &mut Tx) {
    match m {
        SyncMsg::Connecting => s.conn = Conn::Connecting,
        SyncMsg::Live => {
            let was = s.conn.clone();
            s.conn = Conn::Live;
            // A reconnect may have missed messages of the open session: read its history again.
            if was != Conn::Live { load_selected(s); }
        }
        SyncMsg::Offline(why) => s.conn = Conn::Offline(why),
        SyncMsg::Snapshot(v) => {
            let first = s.model.generation.is_none();
            s.model.apply_snapshot(&v);
            if first && s.model.selected().is_none() { pick_initial(s); }
            load_selected(s);
        }
        SyncMsg::Event(v) => {
            let stuck = s.model.selected().map(str::to_owned).filter(|id| s.model.busy(id));
            if let Applied::Resync(_) = s.model.apply(&v) { s.resync.store(true, Ordering::SeqCst); }
            // Follow the end of the timeline while the open session works.
            if stuck.is_some() { tx.scroll_to_bottom("timeline"); }
        }
    }
}

fn pick_initial(s: &mut State) {
    let first = s.model.ordered_projects().into_iter().find_map(|p| s.model.roots_of(&p.id, 1).first().map(|x| x.id.clone()));
    if let Some(id) = first { s.model.select(Some(id)); }
}

fn load_selected(s: &mut State) {
    let Some(id) = s.model.selected().map(str::to_owned) else { return };
    let path = format!("/api/session/{id}/open?limit=200");
    net::send(&s.handle, "GET", path, None, move |s: &mut State, r, tx| {
        match r {
            Ok(b) => { s.model.apply_history(&id, &b); tx.scroll_to_bottom_instant("timeline"); }
            Err(e) => s.model.history_failed(&id, e),
        }
    });
    let seen = format!("/api/session/{}/seen", s.model.selected().unwrap_or_default());
    net::send(&s.handle, "POST", seen, Some(json!({})), |_: &mut State, _, _| {});
}

fn open_session(s: &mut State, id: String) {
    if s.model.selected() == Some(id.as_str()) { return; }
    s.model.select(Some(id));
    s.open_tools.clear();
    s.notice = None;
    load_selected(s);
}

// ------------------------------------------------------------------------------------------ actions

fn send_prompt(s: &mut State, tx: &mut Tx) {
    let Some(id) = s.model.selected().map(str::to_owned) else { return };
    let text = s.draft.text.trim().to_owned();
    if text.is_empty() || s.sending { return; }
    // A message typed while the session works is a steer, as in the TUI and NSH.
    let mode = if s.model.busy(&id) { "steer" } else { "send" };
    s.sending = true;
    s.notice = None;
    let draft = s.draft.text.clone();
    s.draft.clear();
    tx.scroll_to_bottom("timeline");
    net::send(&s.handle, "POST", format!("/api/session/{id}/prompt"), Some(json!({"text": text, "mode": mode})), move |s: &mut State, r, _| {
        s.sending = false;
        if let Err(e) = r {
            s.notice = Some(format!("Not sent: {e}"));
            if s.draft.text.is_empty() { s.draft = TextEdit::new(draft); }
        }
    });
}

fn interrupt(s: &mut State) {
    let Some(id) = s.model.selected().map(str::to_owned) else { return };
    net::send(&s.handle, "POST", format!("/api/session/{id}/interrupt"), Some(json!({})), |s: &mut State, r, _| {
        if let Err(e) = r { s.notice = Some(format!("Could not stop: {e}")); }
    });
}

fn new_session(s: &mut State, project: String) {
    net::send(&s.handle, "POST", "/api/session", Some(json!({"project": project})), |s: &mut State, r, tx| match r {
        Ok(v) => {
            let ses = crate::model::session_of(&v);
            let id = ses.id.clone();
            s.model.sessions.insert(id.clone(), ses);
            open_session(s, id);
            tx.focus("composer", false);
        }
        Err(e) => s.notice = Some(format!("Could not create a session: {e}")),
    });
}

fn reply_approval(s: &mut State, a: &Approval, reply: &'static str, scope: Option<&'static str>) {
    let mut body = json!({"reply": reply});
    if let Some(sc) = scope { body["scope"] = json!(sc); }
    let path = format!("/api/session/{}/permission/{}", a.session_id, a.id);
    net::send(&s.handle, "POST", path, Some(body), |s: &mut State, r, _| {
        if let Err(e) = r { s.notice = Some(format!("Reply failed: {e}")); }
    });
}

fn answer_question(s: &mut State, q: &Question) {
    let free = s.answer.text.trim().to_owned();
    let answers: Vec<Value> = q.items.iter().enumerate().map(|(i, item)| {
        let sel = s.picks.get(&(q.id.clone(), item.id.clone())).cloned().unwrap_or_default();
        let text = if i == 0 && !free.is_empty() { Value::String(free.clone()) } else { Value::Null };
        json!({"question_id": item.id, "selected": sel, "text": text})
    }).collect();
    let path = format!("/api/session/{}/question/{}", q.session_id, q.id);
    s.answer.clear();
    net::send(&s.handle, "POST", path, Some(json!({"answers": answers})), |s: &mut State, r, _| {
        if let Err(e) = r { s.notice = Some(format!("Answer failed: {e}")); }
    });
}

pub fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if rune_kit::shell::is_sidebar_toggle(ev) || (ev.is_command('b') && !ev.mods.shift) {
        s.sidebar.toggle();
        return true;
    }
    if ev.key == Key::Escape && s.model.selected().is_some_and(|id| s.model.busy(id)) {
        interrupt(s);
        return true;
    }
    if ev.is_command('n') {
        if let Some(p) = s.model.selected().and_then(|id| s.model.sessions.get(id)).map(|x| x.project_id.clone()) {
            new_session(s, p);
            return true;
        }
    }
    if ev.is_command('l') { tx.focus("composer", true); return true; }
    false
}

// --------------------------------------------------------------------------------------------- view

pub fn view(s: &State, cx: &mut rune::Cx<State>) -> El {
    let dark = s.dark.unwrap_or_else(|| cx.system_dark());
    let k = kit(dark);
    let t = tokens(dark);
    let inset = cx.titlebar_inset();
    let main = col().w_full().h_full().fill(t.canvas)
        .child(header(s, k, t))
        .child(timeline(s, k, t))
        .child(dock(s, k, t));
    rune_kit::shell::SplitView::new(main)
        .sidebar(&s.sidebar, |s: &mut State| &mut s.sidebar, sidebar(s, k, t))
        .titlebar_inset(inset)
        .flat_main(true)
        .sidebar_padding(if inset > 0.0 { 36.0 } else { 10.0 }, 10.0)
        .build(k)
}

fn status_dot(color: rune::Color) -> El { el().size(7.0, 7.0).radius(3.5).fill(color) }

fn connection(s: &State, k: &Kit, t: &Tokens) -> El {
    let (label, color) = match &s.conn {
        Conn::Live => ("Connected".to_owned(), t.success),
        Conn::Connecting => ("Connecting…".to_owned(), t.warning),
        Conn::Offline(why) => (format!("Offline · {why}"), t.error),
    };
    row().gap(8.0).center_y().px(14.0).py(10.0)
        .child(status_dot(color))
        .child(text(label).font(k.ty.small).color(t.muted).truncate())
}

fn sidebar(s: &State, k: &Kit, t: &Tokens) -> El {
    let m = &s.model;
    let version = (m.version, s.collapsed.len(), s.expanded.len(), m.selected().map(str::to_owned));
    memo("sidebar", version, || {
        let mut sb = Sidebar::new().label("Projects").row_gap(2.0).inset(0.0)
            .header(row().w_full().px(10.0).pt(4.0).pb(10.0).center_y().gap(8.0)
                .child(el().size(10.0, 10.0).radius(3.0).fill(t.accent))
                .child(text("Nexus").font(k.ty.body_medium).color(t.text))
                .child(text("rune").font(k.ty.small).color(t.faint)))
            .footer(connection(s, k, t));
        for p in m.ordered_projects() {
            let pid = p.id.clone();
            let collapsed = s.collapsed.contains(&p.id);
            let show_all = s.expanded.contains(&p.id);
            let roots = m.roots_of(&p.id, if show_all { usize::MAX } else { PER_PROJECT });
            let total = m.sessions.values().filter(|x| x.project_id == p.id && x.parent_id.is_none() && !x.archived).count();
            let add = el().key(format!("new-{}", p.id)).role("button").label("New session").size(22.0, 22.0).radius(6.0).center()
                .hover_fill(t.row_selected)
                .child(text("+").font(k.ty.body).color(t.muted))
                .on_press({ let pid = pid.clone(); move |s: &mut State| new_session(s, pid.clone()) });
            let mut sec = SidebarSection::new(p.name.clone()).key(format!("p-{}", p.id)).collapsed(collapsed).count(total).action(add)
                .on_toggle({ let pid = pid.clone(); move |s: &mut State, _| { if !s.collapsed.remove(&pid) { s.collapsed.insert(pid.clone()); } } });
            for ses in roots {
                let id = ses.id.clone();
                let title = if ses.title.is_empty() { "New session".to_owned() } else { ses.title.clone() };
                let mut r = SidebarRow::new(title).height(30.0)
                    .selected(m.selected() == Some(ses.id.as_str()))
                    .on_select({ let id = id.clone(); move |s: &mut State, _| open_session(s, id.clone()) });
                if m.waiting(&ses.id) || m.children_of(&ses.id).iter().any(|c| m.waiting(&c.id)) { r = r.status(RowStatus::Attention) }
                else if m.busy(&ses.id) { r = r.status(RowStatus::Busy) }
                else if m.unread.contains(&ses.id) { r = r.status(RowStatus::Unread) }
                sec = sec.row(r.build(k).key(format!("s-{}", ses.id)));
            }
            if total > PER_PROJECT {
                let label = if show_all { "Show fewer".to_owned() } else { format!("Show all {total}") };
                sec = sec.row(row().key(format!("more-{}", p.id)).role("button").px(12.0).py(6.0).radius(6.0).hover_fill(t.hover)
                    .child(text(label).font(k.ty.small).color(t.muted))
                    .on_press({ let pid = pid.clone(); move |s: &mut State| { if !s.expanded.remove(&pid) { s.expanded.insert(pid.clone()); } } }));
            }
            sb = sb.section(sec);
        }
        sb.build(k)
    })
}

fn header(s: &State, k: &Kit, t: &Tokens) -> El {
    let m = &s.model;
    let Some(ses) = m.selected().and_then(|id| m.sessions.get(id)) else {
        return row().h(52.0).w_full();
    };
    let project = m.projects.get(&ses.project_id).map(|p| p.name.clone()).unwrap_or_default();
    let busy = m.busy(&ses.id);
    let mut meta = row().gap(6.0).center_y()
        .child(text(project).font(k.ty.small).color(t.muted))
        .child(text("·").font(k.ty.small).color(t.faint))
        .child(text(ses.agent.clone()).font(k.ty.small).color(t.muted));
    if !ses.model.is_empty() {
        meta = meta.child(text("·").font(k.ty.small).color(t.faint)).child(text(ses.model.clone()).font(k.ty.small.mono()).color(t.muted));
    }
    if !ses.effort.is_empty() {
        meta = meta.child(text(ses.effort.clone()).font(k.ty.small).color(t.faint));
    }
    let mut right = row().gap(8.0).center_y();
    if busy {
        right = right.child(row().gap(6.0).center_y().child(Spinner::new().size(12.0).build(k)).child(text("Working").font(k.ty.small).color(t.secondary)))
            .child(Button::new("Stop").variant(ButtonVariant::Ghost).control_size(ControlSize::Small).shortcut("esc")
                .on_press(|s: &mut State| interrupt(s)).build(k).key("stop"));
    }
    row().key("header").w_full().h(52.0).px(24.0).center_y().justify_between().border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(col().gap(1.0).shrink().min_w(0.0)
            .child(text(if ses.title.is_empty() { "New session".to_owned() } else { ses.title.clone() }).font(k.ty.ui_medium).color(t.text).truncate())
            .child(meta))
        .child(right)
}

fn timeline(s: &State, k: &Kit, t: &Tokens) -> El {
    let m = &s.model;
    let body = match &m.view {
        None => empty_state(s, k, t),
        Some(v) if !v.loaded => col().w_full().py(80.0).items_center().child(Spinner::new().size(16.0).build(k)),
        Some(v) => {
            let settled = memo("settled", (m.version, s.open_tools.len(), s.open_tools.iter().map(|x| x.len()).sum::<usize>(), v.session_id.clone()), || {
                let mut c = col().w_full().gap(18.0);
                if v.more { c = c.child(text("Older messages are not shown here.").font(k.ty.small).color(t.faint)); }
                if let Some(e) = &v.error { c = c.child(callout(k, t, t.error, format!("History failed to load: {e}"))); }
                if v.messages.is_empty() && v.error.is_none() {
                    c = c.child(text("No messages yet. Say what you want done.").font(k.ty.body).color(t.muted));
                }
                for msg in &v.messages {
                    let folded = msg.role == "tool" && msg.parts.iter().all(|p| matches!(p, Part::ToolResult { call_id, .. } if v.calls.contains_key(call_id)));
                    if !folded { c = c.child(message(s, v, msg, k, t)); }
                }
                c
            });
            let live = memo("live", (m.stream_version, m.version), || streaming(s, &v.session_id, k, t));
            col().w_full().gap(18.0).child(settled).child(live)
        }
    };
    col().key("timeline").w_full().grow(1.0).shrink().min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: true }).scroll_edge_fade(12.0)
        .child(col().w_full().items_center().px(24.0).py(28.0).child(col().w_full().max_w(COLUMN).child(body)))
}

fn empty_state(s: &State, k: &Kit, t: &Tokens) -> El {
    let hint = match &s.conn {
        Conn::Live => "Pick a session on the left, or press + beside a project to start one.",
        Conn::Connecting => "Connecting to Nexus Core…",
        Conn::Offline(_) => "Nexus Core is not reachable. Start it with `nexus daemon start`.",
    };
    col().w_full().py(120.0).items_center().gap(10.0)
        .child(el().size(28.0, 28.0).radius(8.0).fill(t.accent))
        .child(text("Nexus").font(k.ty.body_medium).color(t.text))
        .child(text(hint).font(k.ty.ui).color(t.muted))
}

fn callout(k: &Kit, t: &Tokens, color: rune::Color, msg: String) -> El {
    row().w_full().gap(10.0).padding(12.0).radius(10.0).fill(t.panel).border(1.0, color.alpha(0.5))
        .child(el().w(3.0).h(16.0).radius(2.0).fill(color))
        .child(text(msg).font(k.ty.ui).color(t.text).wrap().shrink())
}

fn markdown(src: &str, k: &Kit) -> El {
    Markdown::new(src.to_owned()).selectable(true).wrap_code(true).build(k).w_full()
}

fn message(s: &State, v: &crate::model::View, msg: &Message, k: &Kit, t: &Tokens) -> El {
    match msg.role.as_str() {
        "user" => {
            let mut body = col().gap(6.0);
            for p in &msg.parts {
                match p {
                    Part::Text { text: tx, collapsed } if *collapsed => {
                        let n = tx.len() / 4;
                        body = body.child(row().px(8.0).py(3.0).radius(6.0).fill(t.panel).child(text(format!("Pasted ~{n} tokens")).font(k.ty.small).color(t.secondary)));
                    }
                    Part::Text { text: tx, .. } => body = body.child(text(tx.clone()).font(k.ty.body).color(t.text).wrap().selectable(true)),
                    Part::Image { name } => body = body.child(text(format!("▣ {name}")).font(k.ty.small).color(t.secondary)),
                    _ => {}
                }
            }
            let mut tag = None;
            if let Some(o) = &msg.origin { tag = Some(format!("via {}", capitalise(o))); }
            if let Some(d) = msg.delivery.as_deref().filter(|d| *d == "steer" || *d == "queued") { tag = Some(d.to_owned()); }
            let mut c = col().key(msg.id.clone()).w_full().items_end().gap(4.0)
                .child(col().max_w(COLUMN * 0.85).px(14.0).py(10.0).radius(14.0).fill(t.raised).border(1.0, t.border).child(body));
            if let Some(tag) = tag { c = c.child(text(tag).font(k.ty.small).color(t.faint)); }
            c
        }
        "assistant" => {
            let mut c = col().key(msg.id.clone()).w_full().gap(10.0);
            for p in &msg.parts {
                match p {
                    Part::Text { text: tx, .. } if !tx.trim().is_empty() => c = c.child(markdown(tx, k)),
                    Part::Reasoning(r) if !r.trim().is_empty() => c = c.child(thought(r, k, t)),
                    Part::ToolCall { id, name, arguments } => c = c.child(tool_row(s, v, id, name, arguments, k, t)),
                    _ => {}
                }
            }
            c
        }
        // Tool results show inside their call's row; a result without a call (rare) shows alone.
        "tool" => {
            let mut c = col().key(msg.id.clone()).w_full().gap(6.0);
            for p in &msg.parts {
                if let Part::ToolResult { call_id, output, is_error, .. } = p {
                    if !v.calls.contains_key(call_id) {
                        c = c.child(text(clip(output, 400)).font(k.ty.small.mono()).color(if *is_error { t.error } else { t.secondary }).wrap());
                    }
                }
            }
            c
        }
        _ => el(),
    }
}

fn thought(r: &str, k: &Kit, t: &Tokens) -> El {
    row().w_full().gap(10.0)
        .child(el().w(2.0).h_full().radius(1.0).fill(t.border_strong))
        .child(text(clip(r.trim(), 1200)).font(k.ty.ui).color(t.muted).wrap().shrink())
}

/// The result of a call, found in the tool message that follows it.
fn result_of<'a>(v: &'a crate::model::View, call: &str) -> Option<(&'a str, bool, Option<&'a str>)> {
    v.messages.iter().rev().filter(|m| m.role == "tool").flat_map(|m| m.parts.iter()).find_map(|p| match p {
        Part::ToolResult { call_id, output, is_error, diff } if call_id == call => Some((output.as_str(), *is_error, diff.as_deref())),
        _ => None,
    })
}

fn tool_summary(name: &str, arguments: &str) -> String {
    let v: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    let pick = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    let s = match name {
        "bash" => pick("command"),
        "read" | "write" | "edit" | "ls" => pick("path"),
        "grep" => pick("pattern").map(|p| format!("{p}{}", pick("path").map(|x| format!("  in {x}")).unwrap_or_default())),
        "glob" => pick("pattern"),
        "web_search" => pick("query"),
        "web_fetch" | "firecrawl" => pick("url"),
        "skill" => pick("name"),
        "session" | "fork" => pick("title").or_else(|| pick("prompt")),
        "code" => pick("code").map(|c| c.lines().next().unwrap_or_default().to_owned()),
        _ => None,
    };
    s.unwrap_or_else(|| clip(arguments, 120)).lines().next().unwrap_or_default().to_owned()
}

fn tool_row(s: &State, v: &crate::model::View, id: &str, name: &str, arguments: &str, k: &Kit, t: &Tokens) -> El {
    let result = result_of(v, id);
    let open = s.open_tools.contains(id);
    let (mark, color) = match result {
        None => ("●", t.warning),
        Some((_, true, _)) => ("✕", t.error),
        Some(_) => ("✓", t.success),
    };
    let key = id.to_owned();
    let head = row().w_full().gap(10.0).center_y().px(10.0).py(7.0).radius(8.0).hover_fill(t.hover)
        .role("button").label(format!("{name} {}", if open { "(open)" } else { "" }))
        .child(text(mark).font(k.ty.small).color(color))
        .child(text(name.to_owned()).font(k.ty.ui_medium).color(t.text))
        .child(text(tool_summary(name, arguments)).font(k.ty.small.mono()).color(t.secondary).truncate().shrink().grow(1.0))
        .child(text(if open { "▾" } else { "▸" }).font(k.ty.small).color(t.faint))
        .on_press(move |s: &mut State| { if !s.open_tools.remove(&key) { s.open_tools.insert(key.clone()); } });
    let mut c = col().key(format!("tool-{id}")).w_full().radius(10.0).border(1.0, t.border).child(head);
    if open {
        let mut detail = col().w_full().gap(8.0).px(12.0).pb(12.0);
        detail = detail.child(text(clip(&pretty(arguments), 4000)).font(k.ty.small.mono()).color(t.secondary).wrap().selectable(true));
        if let Some((out, err, diff)) = result {
            if let Some(d) = diff {
                detail = detail.child(diff_view(d, k, t));
            }
            detail = detail.child(col().w_full().padding(10.0).radius(8.0).fill(t.panel)
                .child(text(clip(out, 12000)).font(k.ty.small.mono()).color(if err { t.error } else { t.text }).wrap().selectable(true)));
        }
        c = c.child(detail);
    }
    c
}

fn diff_view(d: &str, k: &Kit, t: &Tokens) -> El {
    let mut c = col().w_full().radius(8.0).clip_rounded(8.0).fill(t.panel).py(4.0);
    for line in d.lines().take(400) {
        let (bg, fg) = if line.starts_with('+') && !line.starts_with("+++") { (t.add_bg, t.success) }
            else if line.starts_with('-') && !line.starts_with("---") { (t.del_bg, t.error) }
            else if line.starts_with("@@") { (t.panel, t.info) }
            else { (t.panel, t.secondary) };
        c = c.child(row().w_full().px(10.0).fill(bg).child(text(line.to_owned()).font(k.ty.small.mono()).color(fg)));
    }
    c
}

fn streaming(s: &State, id: &str, k: &Kit, t: &Tokens) -> El {
    let m = &s.model;
    let mut c = col().w_full().gap(10.0);
    if let Some(st) = m.streaming.get(id) {
        if !st.reasoning.trim().is_empty() { c = c.child(thought(&st.reasoning, k, t)); }
        if !st.text.is_empty() {
            c = c.child(Markdown::new(st.text.clone()).streaming(true).build(k).w_full());
        }
        for (_, name, args) in &st.tools {
            c = c.child(row().w_full().gap(10.0).center_y().px(10.0).py(7.0).radius(8.0).border(1.0, t.border)
                .child(Spinner::new().size(10.0).build(k))
                .child(text(name.clone()).font(k.ty.ui_medium).color(t.text))
                .child(text(clip(args, 120)).font(k.ty.small.mono()).color(t.muted).truncate().shrink()));
        }
    }
    if m.busy(id) {
        let kids: Vec<_> = m.children_of(id).into_iter().filter(|c| m.busy(&c.id)).collect();
        for kid in kids {
            let kid_id = kid.id.clone();
            c = c.child(row().key(format!("child-{}", kid.id)).w_full().gap(10.0).center_y().px(12.0).py(8.0).radius(10.0).fill(t.panel).hover_fill(t.row_selected)
                .role("button").label(format!("Open sub agent {}", kid.title))
                .child(Spinner::new().size(10.0).build(k))
                .child(text(kid.agent.clone()).font(k.ty.small).color(t.violet))
                .child(text(if kid.title.is_empty() { "Sub agent".into() } else { kid.title.clone() }).font(k.ty.ui).color(t.text).truncate().shrink())
                .on_press(move |s: &mut State| open_session(s, kid_id.clone())));
        }
        if m.streaming.get(id).is_none_or(|st| st.text.is_empty() && st.tools.is_empty()) {
            c = c.child(row().gap(8.0).center_y().child(Spinner::new().size(12.0).build(k)).child(text("Working…").font(k.ty.ui).color(t.muted)));
        }
    }
    c
}

/// Approvals, questions and the composer: everything the user answers, in one place at the bottom.
fn dock(s: &State, k: &Kit, t: &Tokens) -> El {
    let m = &s.model;
    let Some(id) = m.selected().map(str::to_owned) else { return el() };
    let mut c = col().w_full().max_w(COLUMN).gap(10.0);
    for a in m.approvals.values().filter(|a| a.session_id == id) { c = c.child(approval_card(a, k, t)); }
    for q in m.questions.values().filter(|q| q.session_id == id) { c = c.child(question_card(s, q, k, t)); }
    if let Some(n) = &s.notice { c = c.child(callout(k, t, t.warning, n.clone())); }
    c = c.child(composer(s, &id, k, t));
    col().w_full().items_center().px(24.0).pb(18.0).pt(6.0).child(c)
}

fn approval_card(a: &Approval, k: &Kit, t: &Tokens) -> El {
    let title = a.title.clone().unwrap_or_else(|| format!("Allow {}?", a.tool));
    let detail = match a.args.get("command").and_then(Value::as_str) {
        Some(cmd) => cmd.to_owned(),
        None => clip(&serde_json::to_string_pretty(&a.args).unwrap_or_default(), 1500),
    };
    let (a1, a2, a3) = (a.clone(), a.clone(), a.clone());
    let mut buttons = row().gap(8.0)
        .child(Button::new("Allow").variant(ButtonVariant::Contrast).control_size(ControlSize::Small)
            .on_press(move |s: &mut State| reply_approval(s, &a1, "allow", None)).build(k).key(format!("allow-{}", a.id)));
    if a.grantable {
        buttons = buttons.child(Button::new("Allow for session").variant(ButtonVariant::Outline).control_size(ControlSize::Small)
            .on_press(move |s: &mut State| reply_approval(s, &a2, "allow", Some("session"))).build(k).key(format!("grant-{}", a.id)));
    }
    buttons = buttons.child(Button::new("Deny").variant(ButtonVariant::Ghost).control_size(ControlSize::Small)
        .on_press(move |s: &mut State| reply_approval(s, &a3, "deny", None)).build(k).key(format!("deny-{}", a.id)));
    let mut card = col().key(format!("approval-{}", a.id)).w_full().gap(10.0).padding(14.0).radius(12.0).fill(t.panel).border(1.0, t.warning.alpha(0.6))
        .child(row().gap(8.0).center_y().child(status_dot(t.warning)).child(text(title).font(k.ty.ui_medium).color(t.text)));
    if let Some(r) = &a.reason { card = card.child(text(r.clone()).font(k.ty.ui).color(t.secondary).wrap()); }
    card.child(col().w_full().padding(10.0).radius(8.0).fill(t.canvas).child(text(detail).font(k.ty.small.mono()).color(t.text).wrap().selectable(true)))
        .child(buttons)
}

fn question_card(s: &State, q: &Question, k: &Kit, t: &Tokens) -> El {
    let mut card = col().key(format!("question-{}", q.id)).w_full().gap(12.0).padding(14.0).radius(12.0).fill(t.panel).border(1.0, t.violet.alpha(0.6));
    for item in &q.items {
        let key = (q.id.clone(), item.id.clone());
        let picked = s.picks.get(&key).cloned().unwrap_or_default();
        let mut opts = col().w_full().gap(4.0);
        for o in &item.options {
            let on = picked.contains(&o.id);
            let (key, oid, multiple) = (key.clone(), o.id.clone(), item.multiple);
            opts = opts.child(row().key(format!("opt-{}-{}-{}", q.id, item.id, o.id)).w_full().gap(10.0).center_y().px(10.0).py(8.0).radius(8.0)
                .fill(if on { t.selection } else { t.canvas }).hover_fill(t.row_selected).role(if multiple { "checkbox" } else { "radio" }).checked(on)
                .child(text(if on { "◉" } else { "○" }).font(k.ty.small).color(if on { t.accent } else { t.faint }))
                .child(text(o.label.clone()).font(k.ty.ui).color(t.text).wrap().shrink())
                .on_press(move |s: &mut State| {
                    let e = s.picks.entry(key.clone()).or_default();
                    if multiple { if let Some(i) = e.iter().position(|x| *x == oid) { e.remove(i); } else { e.push(oid.clone()); } }
                    else { *e = vec![oid.clone()]; }
                }));
        }
        card = card.child(text(item.question.clone()).font(k.ty.ui_medium).color(t.text).wrap()).child(opts);
    }
    let q2 = q.clone();
    card.child(TextArea::new(&s.answer).placeholder("Or type an answer…").auto_grow(1, 4).on_edit(|s: &mut State| &mut s.answer).build(k).key(format!("answer-{}", q.id)))
        .child(row().child(Button::new("Answer").variant(ButtonVariant::Contrast).control_size(ControlSize::Small)
            .on_press(move |s: &mut State| answer_question(s, &q2)).build(k).key(format!("submit-{}", q.id))))
}

fn composer(s: &State, id: &str, k: &Kit, t: &Tokens) -> El {
    let busy = s.model.busy(id);
    let empty = s.draft.text.trim().is_empty();
    let hint = if busy { "Steer the running turn…" } else { "Ask Nexus to do something…" };
    let send = el().key("send").role("button").label(if busy { "Steer" } else { "Send" }).disabled(empty || s.sending)
        .size(32.0, 32.0).radius(16.0).center().fill(if empty { t.row_selected } else { t.accent })
        .child(text("↑").font(k.ty.body_medium).color(if empty { t.faint } else { t.on_accent }))
        .on_press_tx(send_prompt);
    let area = TextArea::new(&s.draft).plain().placeholder(hint).auto_grow(1, 10).label("Message")
        .on_edit(|s: &mut State| &mut s.draft)
        .on_key_preview(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            // Enter sends, Shift+Enter is a new line (as in the TUI and NSH).
            if ev.key == Key::Enter && !ev.mods.shift && !ev.mods.alt { send_prompt(s, tx); return true; }
            false
        })
        .build(k).key("composer").grow(1.0).shrink().min_w(0.0);
    let foot = row().w_full().px(4.0).gap(12.0).center_y()
        .child(text(if busy { "Enter steers · Esc stops" } else { "Enter sends · Shift+Enter new line" }).font(k.ty.small).color(t.faint));
    col().w_full().gap(6.0)
        .child(row().w_full().gap(10.0).items_end().padding(10.0).radius(16.0).fill(t.panel).border(1.0, t.border).child(area).child(send))
        .child(foot)
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn pretty(args: &str) -> String {
    serde_json::from_str::<Value>(args).ok().and_then(|v| serde_json::to_string_pretty(&v).ok()).unwrap_or_else(|| args.to_owned())
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max { return s.to_owned(); }
    let cut: String = s.chars().take(max).collect();
    format!("{cut}… [{} more characters]", s.chars().count() - max)
}
