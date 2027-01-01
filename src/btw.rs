//! `/btw question` (`session.btw`): a hidden, read-only fork of the settled conversation that answers
//! a side question without touching the session's context (NSH's `src/btw.ts` + `src/ui/btw.tsx`, the
//! TUI's `btw.rs`). Core owns the fork; this module starts it, follows its events and its polled state,
//! and draws the live modal. Closing the modal while the question still runs interrupts the side session.

use std::collections::BTreeMap;

use rune::{El, Key, KeyEvent, ScrollSpec, TextStyle, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit, Markdown, ScrollBar, Spinner};
use serde_json::{Value, json};

use crate::app::State;
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META, MONO};

/// One side question: what Core was asked, the side session it made, and what it has streamed so far.
#[derive(Clone, Debug)]
pub struct Btw {
    pub parent: String,
    pub question: String,
    pub request_id: String,
    pub session: Option<String>,
    pub inherited: u64,
    pub inherited_context: String,
    pub inherited_open: bool,
    pub context_open: bool,
    pub tools_open: bool,
    pub calls: u64,
    pub tools: BTreeMap<String, String>,
    pub tool_args: BTreeMap<String, String>,
    /// The tool keys in the order they were first seen, so the list reads like the stream.
    tool_order: Vec<String>,
    pub messages: Vec<Value>,
    pub answer: String,
    pub error: Option<String>,
    pub started: f64,
    pub finished: Option<f64>,
    pub running: bool,
    pub refreshing: bool,
    pub synced: bool,
    last_refresh: f64,
    head: i64,
    partials: BTreeMap<String, u64>,
}

impl Btw {
    pub fn new(parent: String, question: String) -> Self {
        Self {
            parent,
            question,
            request_id: new_key(),
            session: None,
            inherited: 0,
            inherited_context: String::new(),
            inherited_open: false,
            context_open: false,
            tools_open: false,
            calls: 0,
            tools: BTreeMap::new(),
            tool_args: BTreeMap::new(),
            tool_order: Vec::new(),
            messages: Vec::new(),
            answer: String::new(),
            error: None,
            started: crate::fmt::now(),
            finished: None,
            running: true,
            refreshing: false,
            synced: false,
            last_refresh: 0.0,
            head: 0,
            partials: BTreeMap::new(),
        }
    }

    fn tool_event(&mut self, kind: &str, d: &Value) {
        if kind == "code.call" {
            let id = format!("{}:{}:{}", d["parent_call_id"], d["cell"], d["index"]);
            if !self.tools.contains_key(&id) { self.tool_order.push(id.clone()); }
            let state = if d["error"].is_null() { "done" } else { "refused or failed" };
            self.tools.insert(id, format!("- `{}` · {state} (nested)", d["tool"].as_str().unwrap_or("tool")));
            return;
        }
        let call = &d["call"];
        let Some(id) = call["id"].as_str() else { return };
        if !self.tools.contains_key(id) { self.tool_order.push(id.to_owned()); }
        let state = if kind == "tool_start" { "running" } else if d["result"]["is_error"] == true { "refused or failed" } else { "done" };
        if let Some(args) = call["arguments"].as_str() { self.tool_args.insert(id.to_owned(), args.to_owned()); }
        self.tools.insert(id.to_owned(), format!("- `{}` · {state}", call["name"].as_str().unwrap_or("tool")));
    }

    /// Fold one Core event into the run. `true` when it changed something on screen.
    pub fn event(&mut self, e: &Value) -> bool {
        let d = e.get("data").unwrap_or(&Value::Null);
        let ty = e.get("type").and_then(Value::as_str).unwrap_or("");
        let owner = e.get("session_id").and_then(Value::as_str);
        if ty == "btw.started" && owner == Some(self.parent.as_str())
            && d["request_id"].as_str() == Some(self.request_id.as_str())
        {
            self.session = d["session"].as_str().map(str::to_owned);
            self.inherited = d["inherited"].as_u64().unwrap_or(self.inherited);
            return true;
        }
        if self.session.as_deref() != owner { return false; }
        let id = e.get("id").and_then(Value::as_i64).unwrap_or(0);
        if id > 0 && id <= self.head { return false; }
        if id > 0 { self.head = id; }
        if let (Some(req), Some(seq)) = (d["request_id"].as_str(), d["seq"].as_u64()) {
            let seen = self.partials.entry(req.to_owned()).or_default();
            if seq <= *seen { return false; }
            *seen = seq;
        }
        match ty {
            "step_start" => self.answer.clear(),
            "btw.budget" => self.calls = d["calls"].as_u64().unwrap_or(self.calls),
            "tool_start" | "tool_end" | "code.call" => self.tool_event(ty, d),
            "text_delta" => self.answer.push_str(d["text"].as_str().unwrap_or("")),
            "message.added" => {
                if !self.messages.iter().any(|m| m["id"] == d["id"]) { self.messages.push(d.clone()); }
                if d["role"] == "assistant" { self.answer.clear(); }
            }
            "session.error" => {
                let message = d["message"].as_str().unwrap_or("Side question failed").to_owned();
                self.error = Some(message.clone());
                self.answer = message;
            }
            "session.status" if d["status"] == "idle" => {
                self.running = false;
                if self.finished.is_none() { self.finished = Some(crate::fmt::now()); }
            }
            _ => return false,
        }
        true
    }

    /// The full state `GET /api/session/{side}/btw` returns: messages, the partial answer, budget and tools.
    pub fn apply_state(&mut self, state: &Value) {
        self.refreshing = false;
        if state["head"].as_i64().unwrap_or(0) < self.head { return; }
        let partial = &state["partial"];
        if let Some(req) = partial["request_id"].as_str() {
            let seq = partial["seq"].as_u64().unwrap_or(0);
            if self.partials.get(req).is_some_and(|seen| *seen > seq) { return; }
            self.partials.insert(req.to_owned(), seq);
        }
        self.head = state["head"].as_i64().unwrap_or(self.head);
        self.calls = state["calls"].as_u64().unwrap_or(self.calls);
        self.inherited = state["inherited"].as_u64().unwrap_or(self.inherited);
        self.running = state["running"].as_bool().unwrap_or(false);
        if !self.running && self.finished.is_none() { self.finished = Some(crate::fmt::now()); }
        self.error = state["error"].as_str().filter(|e| !e.is_empty()).map(str::to_owned);
        self.synced = !self.running;
        self.messages = state["messages"].as_array().cloned().unwrap_or_default();
        self.answer = partial["parts"].as_array().into_iter().flatten()
            .filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n");
        if let Some(error) = state["error"].as_str() { self.answer = error.to_owned(); }
        self.tools.clear();
        self.tool_order.clear();
        for e in state["events"].as_array().into_iter().flatten() {
            self.tool_event(e["type"].as_str().unwrap_or(""), &e["data"]);
        }
    }

    /// The answer messages' text, separated by blank lines.
    fn answers(&self) -> String {
        self.messages.iter().filter(|m| m["role"] == "assistant")
            .flat_map(|m| m["parts"].as_array().into_iter().flatten())
            .filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>().join("\n\n")
    }

    /// Structured tool rows for the modal, parsed from the Core event summaries.
    fn tool_rows(&self) -> Vec<ToolRow> {
        self.tool_order.iter().filter_map(|id| {
            let line = self.tools.get(id)?;
            let rest = line.strip_prefix("- `")?;
            let (name, rest) = rest.split_once("` · ")?;
            let nested = rest.ends_with(" (nested)");
            let state = rest.trim_end_matches(" (nested)").to_owned();
            let args = self.tool_args.get(id).cloned().unwrap_or_default();
            Some(ToolRow { name: name.to_owned(), state, nested, arg: crate::rows::tool_arg(name, &args) })
        }).collect()
    }

    fn final_answer(&self) -> String {
        let answers = self.answers();
        if answers.trim().is_empty() { self.answer.clone() } else { answers }
    }

    fn error_message(&self) -> Option<String> {
        self.error.clone().or_else(|| {
            self.answer.strip_prefix("Side question failed:").map(|e| e.trim().to_owned())
        })
    }

    fn elapsed_text(&self) -> String {
        let end = self.finished.unwrap_or_else(crate::fmt::now);
        let mock = std::env::var("NEXUS_BTW_MOCK_ELAPSED").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        let secs = (end - self.started + mock).max(0.0) as u64;
        format!("{}:{:02}", secs / 60, secs % 60)
    }

    /// Messages carried in the inherited request prefix, normalised to timeline messages.
    fn inherited_messages(&self) -> Vec<Value> {
        let raw = self.inherited_context.trim();
        if raw.is_empty() { return Vec::new(); }
        if let Ok(v) = serde_json::from_str::<Value>(raw) {
            let messages: Vec<Value> = v.get("messages").and_then(Value::as_array).map(|msgs| {
                msgs.iter().enumerate().map(|(i, m)| normalize_message(m, i)).collect()
            }).unwrap_or_default();
            if !messages.is_empty() { return messages; }
        }
        vec![json!({"id": "inherited-raw", "role": "assistant", "parts": [{"type": "text", "text": raw}]})]
    }


}

#[derive(Clone, Debug)]
struct ToolRow {
    name: String,
    state: String,
    nested: bool,
    arg: String,
}

fn normalize_message(v: &Value, index: usize) -> Value {
    if v.get("parts").is_some() { return v.clone(); }
    let mut parts = Vec::new();
    match v.get("content") {
        Some(Value::String(s)) => parts.push(json!({"type": "text", "text": s})),
        Some(Value::Array(a)) => {
            for p in a {
                if let Some(s) = p.as_str() { parts.push(json!({"type": "text", "text": s})); }
                else if let Some(s) = p.get("text").and_then(Value::as_str) {
                    parts.push(json!({"type": "text", "text": s}));
                }
            }
        }
        _ => {}
    }
    json!({
        "id": v.get("id").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| format!("inherited-{index}")),
        "role": v.get("role").and_then(Value::as_str).unwrap_or("message"),
        "parts": parts,
    })
}


fn new_key() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    format!("rune-btw-{:x}-{}", (crate::fmt::now() * 1000.0) as u64, N.fetch_add(1, Ordering::Relaxed))
}

/// `/btw question`: close any earlier side question and ask this one from the viewed session.
pub fn start(s: &mut State, question: &str) {
    let Some(parent) = s.model.selected().map(str::to_owned) else { return };
    close(s);
    let run = Btw::new(parent.clone(), question.to_owned());
    let request_id = run.request_id.clone();
    s.btw = Some(run);
    s.model.bump();
    net::send(&s.handle, "POST", format!("/api/session/{parent}/btw"), Some(json!({ "question": question, "request_id": request_id })), move |s: &mut State, r, _| {
        if s.btw.as_ref().map(|b| b.request_id.as_str()) != Some(request_id.as_str()) {
            // A newer `/btw` replaced this one while Core was answering: stop the orphaned fork.
            if let Ok(v) = r {
                if let Some(session) = v["session"].as_str() {
                    let session = session.to_owned();
                    net::send(&s.handle, "POST", format!("/api/session/{session}/interrupt"), Some(json!({})), |_: &mut State, _, _| {});
                }
            }
            return;
        }
        match r {
            Ok(v) => {
                if let Some(run) = s.btw.as_mut() {
                    run.session = v["session"].as_str().map(str::to_owned);
                    run.inherited = v["inherited"].as_u64().unwrap_or(run.inherited);
                    run.inherited_context = v["inherited_context"].as_str().unwrap_or_default().to_owned();
                    run.last_refresh = 0.0;
                }
            }
            Err(e) => {
                if let Some(run) = s.btw.as_mut() { run.running = false; run.finished = Some(crate::fmt::now()); run.error = Some(e.clone()); run.answer = e; }
            }
        }
        s.model.bump();
    });
}

/// Close the modal; a question still running is interrupted so its hidden session does not keep working.
pub fn close(s: &mut State) {
    let Some(run) = s.btw.take() else { return };
    s.model.bump();
    if run.running {
        if let Some(session) = run.session {
            net::send(&s.handle, "POST", format!("/api/session/{session}/interrupt"), Some(json!({})), |s: &mut State, r, _| {
                if let Err(e) = r { s.notice = Some(format!("Interrupt: {e}")); }
            });
        }
    }
}

pub fn toggle_inherited(s: &mut State) {
    if let Some(run) = s.btw.as_mut() { run.inherited_open = !run.inherited_open; s.model.bump(); }
}

pub fn toggle_context(s: &mut State) {
    if let Some(run) = s.btw.as_mut() { run.context_open = !run.context_open; s.model.bump(); }
}

pub fn toggle_tools(s: &mut State) {
    if let Some(run) = s.btw.as_mut() { run.tools_open = !run.tools_open; s.model.bump(); }
}

/// One Core event (called from the app's stream handler before the session model folds it).
pub fn event(s: &mut State, e: &Value) {
    let Some(run) = s.btw.as_mut() else { return };
    if run.event(e) { s.model.bump(); }
}

/// Read the side session's state while the reader waits on it, about once a second (NSH's timed refresh).
pub fn poll(s: &mut State, now: f64) {
    let Some(run) = s.btw.as_mut() else { return };
    let Some(session) = run.session.clone() else { return };
    if !run.running || run.refreshing || now - run.last_refresh < 1.0 { return; }
    let request_id = run.request_id.clone();
    run.refreshing = true;
    run.last_refresh = now;
    net::send(&s.handle, "GET", format!("/api/session/{session}/btw"), None, move |s: &mut State, r, _| {
        if s.btw.as_ref().map(|b| b.request_id.as_str()) != Some(request_id.as_str()) { return; }
        match r {
            Ok(state) => { if let Some(run) = s.btw.as_mut() { run.apply_state(&state); } }
            Err(e) => {
                if let Some(run) = s.btw.as_mut() {
                    run.refreshing = false;
                    if e.contains("404") { run.running = false; run.answer = "Side question is no longer available.".into(); }
                }
            }
        }
        s.model.bump();
    });
}

/// While the side-question modal is open it owns its keys: Esc closes (and cancels),
/// `i`, `c` and `t` expand its folds, and `y` copies the answer.
pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.btw.is_none() { return false; }
    if ev.key == Key::Escape { close(s); return true; }
    // Modified chords still reach the app's global commands.
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt { return false; }
    match &ev.key {
        Key::Text(k) if k.eq_ignore_ascii_case("i") => toggle_inherited(s),
        Key::Text(k) if k.eq_ignore_ascii_case("c") => toggle_context(s),
        Key::Text(k) if k.eq_ignore_ascii_case("t") => toggle_tools(s),
        Key::Text(k) if k.eq_ignore_ascii_case("y") => {
            let text = s.btw.as_ref()
                .filter(|run| run.error_message().is_none())
                .map(Btw::final_answer)
                .unwrap_or_default();
            if !text.trim().is_empty() { copy_answer(s, tx, text); }
        }
        // The scroll view is focusable; arrows belong to it.
        Key::Up | Key::Down | Key::PageUp | Key::PageDown => return false,
        _ => {}
    }
    true
}

fn prose(s: &State, md: String, k: &Kit) -> El {
    Markdown::new(md).style(crate::theme::prose(s.dark.unwrap_or(true)).clone()).selectable(true).wrap_code(true).wrap_anywhere(true).build(k).w_full()
}

fn copy_answer(_s: &mut State, tx: &mut Tx, text: String) {
    if text.is_empty() { return; }
    let key = "btw-answer".to_owned();
    tx.copy_then(text, move |s: &mut State, result, _: &mut Tx| {
        if result.is_err() { return; }
        s.copy_feedback_seq = s.copy_feedback_seq.wrapping_add(1);
        let seq = s.copy_feedback_seq;
        s.copy_feedback.insert(key.clone(), seq);
        let feedback = key.clone();
        crate::net::after(&s.handle, 1.5, move |s: &mut State, _| {
            if s.copy_feedback.get(&feedback) == Some(&seq) { s.copy_feedback.remove(&feedback); }
        });
        s.model.bump();
    });
}

fn copy_answer_button(s: &State, run: &Btw, t: &Tokens) -> El {
    let copied = s.copy_feedback.contains_key("btw-answer");
    let text_copy = run.final_answer();
    el().key("btw-copy-answer").h(24.0).px(8.0).center().radius(3.0).hover_fill(t.hover)
        .role("button").label(if copied { "Copied" } else { "Copy answer" })
        .child(text(if copied { "✓ Copied" } else { "Copy answer" }).font(META).color(if copied { t.success } else { t.secondary }))
        .on_press(move |s: &mut State, tx: &mut Tx| copy_answer(s, tx, text_copy.clone()))
}

fn status_chip(run: &Btw, k: &Kit, t: &Tokens) -> El {
    let error = run.error_message();
    let (label, color) = if error.is_some() { ("Failed", t.error) }
        else if run.running { ("Running", t.info) }
        else { ("Finished", t.success) };
    let elapsed = run.elapsed_text();
    let calls = format!("{}/10 calls", run.calls);
    let mut chip = row().key("btw-status").h(24.0).px(8.0).radius(crate::metrics::RADIUS_SMALL).fill(t.raised).gap(6.0).center_y().items_center();
    if run.running {
        chip = chip.child(Spinner::new().size(11.0).color(t.info).build(k));
    } else {
        chip = chip.child(text(if error.is_some() { "✕" } else { "✓" }).font(BASE_MED).color(color));
    }
    chip.child(text(label).font(META).color(color))
        .child(text(format!("· {elapsed}")).font(META).color(t.muted))
        .child(text(format!("· {calls}")).font(META).color(t.muted))
}

fn tool_line(k: &Kit, t: &Tokens, tool: &ToolRow) -> El {
    let failed = tool.state == "refused or failed";
    let running = tool.state == "running";
    let (mark, color) = if running { (Spinner::new().size(10.0).color(t.info).build(k), t.secondary) }
        else if failed { (text("✕").font(BASE_MED).color(t.error), t.error) }
        else { (text("✓").font(BASE_MED).color(t.muted), t.secondary) };
    let mut line = row().key(format!("btw-tool:{}", tool.name)).w_full().min_h(22.0).gap(6.0).items_center().pl(4.0).pr(4.0).radius(3.0);
    line = line.child(el().w(14.0).center().child(mark))
        .child(text(crate::rows::verb(&tool.name)).font(BASE).color(color));
    if !tool.arg.is_empty() {
        line = line.child(text(tool.arg.clone()).font(MONO).color(t.muted).truncate_middle().shrink().min_w(0.0));
    }
    if tool.nested { line = line.child(text("nested").font(META).color(t.faint)); }
    line = line.child(el().grow(1.0));
    if running { line = line.child(text("running").font(META).color(t.info)); }
    else if failed { line = line.child(text("failed").font(META).color(t.error)); }
    line
}

fn tools_section(run: &Btw, k: &Kit, t: &Tokens) -> Option<El> {
    let tools = run.tool_rows();
    if tools.is_empty() { return None; }
    if run.running || run.tools_open {
        let mut c = col().key("btw-tools").w_full().gap(2.0);
        for tool in &tools { c = c.child(tool_line(k, t, tool)); }
        if !run.running {
            let label = format!("{} tool calls · hide", tools.len());
            c = c.child(el().key("btw-tools-fold").shrink().self_start().h(22.0).px(4.0).radius(3.0).hover_fill(t.hover)
                .role("button").label(label.clone())
                .child(text(format!("▾ {label}")).font(META).color(t.secondary))
                .on_press(toggle_tools));
        }
        return Some(c);
    }
    let label = format!("{} tool call{} · finished", tools.len(), if tools.len() == 1 { "" } else { "s" });
    Some(el().key("btw-tools-fold").shrink().self_start().h(24.0).px(4.0).radius(3.0).hover_fill(t.hover)
        .role("button").label(label.clone())
        .child(text(format!("▸ {label}")).font(META).color(t.secondary))
        .on_press(toggle_tools))
}

fn fold_row(label: String, open: bool, key: &str, action: fn(&mut State), t: &Tokens) -> El {
    el().key(key.to_owned()).shrink().self_start().h(24.0).px(4.0).radius(3.0).hover_fill(t.hover)
        .role("button").label(label.clone())
        .child(text(format!("{} {}", if open { "▾" } else { "▸" }, label)).font(META).color(if open { t.accent } else { t.secondary }))
        .on_press(action)
}

fn timeline_rows_el(s: &State, k: &Kit, t: &Tokens, dark: bool, session: &str, messages: Vec<Value>, width: f32) -> El {
    if messages.is_empty() {
        return text("No message bodies to show.").font(META).color(t.muted);
    }
    let converted = messages.into_iter().map(|m| crate::model::message_of(&m)).collect::<Vec<_>>();
    let model = crate::model::Model::default();
    let view = crate::model::View { session_id: session.to_owned(), messages: converted, loaded: true, ..Default::default() };
    let name = |r: &str| s.model_name(r);
    let folded = std::collections::HashSet::new();
    let rows = crate::rows::build(&model, &view, &name, &folded, s.time_format());
    let mut out = col().w_full().gap(2.0);
    for (i, r) in rows.iter().enumerate() {
        let row_el = crate::ui::row_view(s, r, session, i == 0, k, t, dark, width, 0);
        out = out.child(el().w_full().max_h(220.0).child(row_el));
    }
    out
}

fn context_folds(s: &State, run: &Btw, k: &Kit, t: &Tokens, dark: bool, width: f32) -> El {
    let phone = s.is_phone();
    let mut c = col().key("btw-folds").w_full().gap(6.0);
    let inherited_label = format!("Inherited context · {} {}", run.inherited, if run.inherited == 1 { "message" } else { "messages" });
    let transcript_label = format!("Side transcript · {} {}", run.messages.len(), if run.messages.len() == 1 { "message" } else { "messages" });
    if phone {
        c = c.child(col().w_full().gap(2.0).items_start()
            .child(fold_row(inherited_label, run.inherited_open, "btw-inherited", toggle_inherited, t))
            .child(fold_row(transcript_label, run.context_open, "btw-context", toggle_context, t)));
    } else {
        let folds = row().w_full().gap(16.0).items_center()
            .child(fold_row(inherited_label, run.inherited_open, "btw-inherited", toggle_inherited, t))
            .child(fold_row(transcript_label, run.context_open, "btw-context", toggle_context, t));
        c = c.child(folds);
    }
    if run.inherited_open {
        let msgs = run.inherited_messages();
        c = c.child(el().key("btw-inherited-body").w_full().fill(t.panel).radius(4.0).px(8.0).py(6.0)
            .child(timeline_rows_el(s, k, t, dark, "btw-inherited", msgs, width)));
    }
    if run.context_open {
        c = c.child(el().key("btw-context-body").w_full().fill(t.panel).radius(4.0).px(8.0).py(6.0)
            .child(timeline_rows_el(s, k, t, dark, "btw-side", run.messages.clone(), width)));
    }
    c
}

fn question_meta(t: &Tokens, label: &str) -> El {
    text(label.to_owned()).font(META).color(t.muted)
}

fn error_panel(message: String, t: &Tokens) -> El {
    el().key("btw-error").w_full().radius(4.0).fill(t.raised).px(12.0).py(10.0)
        .border_sides([3.0, 0.0, 0.0, 0.0], t.error)
        .child(text(message).font(BASE).color(t.error).wrap().selectable(true))
}

fn answer_section(s: &State, run: &Btw, k: &Kit, t: &Tokens) -> El {
    let mut c = col().key("btw-answer-section").w_full().gap(8.0);
    if let Some(error) = run.error_message() {
        c = c.child(error_panel(error, t));
        return c;
    }
    let answer = run.final_answer();
    if !answer.trim().is_empty() {
        c = c.child(prose(s, answer, k));
    } else if run.running {
        c = c.child(text("Waiting for the answer…").font(BASE).color(t.muted));
    }
    c
}

fn footer(run: &Btw, t: &Tokens, extra_key: Option<&str>, phone: bool) -> El {
    let left = text("Not added to the session's context").font(META).color(t.muted).truncate().shrink().min_w(0.0);
    let mut hints = if phone {
        if run.running { "esc cancel".to_owned() } else { "esc close".to_owned() }
    } else if run.running {
        "esc close & cancel · ↑↓ scroll".to_owned()
    } else {
        "esc close · ↑↓ scroll".to_owned()
    };
    if !phone && let Some(key) = extra_key { hints.push_str(&format!(" · {key}")); }
    crate::dialog_footer::with_left(left, vec![
        text(hints).font(META).color(t.muted).shrink().min_w(0.0),
    ])
}

fn modal_body(s: &State, run: &Btw, k: &Kit, t: &Tokens, dark: bool, width: f32) -> (El, El) {
    let mut body = col().key("btw-body").w_full().gap(12.0);
    body = body.child(row().w_full().justify_between().items_center()
        .child(question_meta(t, "SIDE QUESTION"))
        .child(status_chip(run, k, t)));
    body = body.child(text(run.question.clone()).font(TextStyle::new(17.0, 500.0).lh(24.0)).color(t.text).w_full().wrap().selectable(true));
    let answer_header = row().w_full().justify_between().items_center()
        .child(question_meta(t, "ANSWER"))
        .child(copy_answer_button(s, run, t));
    body = body.child(answer_header);
    body = body.child(answer_section(s, run, k, t));
    if let Some(tools) = tools_section(run, k, t) { body = body.child(tools); }
    body = body.child(el().w_full().h(1.0).fill(t.border));
    body = body.child(context_folds(s, run, k, t, dark, width));
    (body, footer(run, t, if run.tool_rows().is_empty() { None } else { Some("t tools") }, s.is_phone()))
}

/// Draw the side-question modal while one is open.
pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(run) = s.btw.as_ref() else { return };
    let dark = s.dark.unwrap_or(true);
    let width = 720.0;
    let (body, footer) = modal_body(s, run, k, t, dark, width - 32.0);
    Dialog::new("btw", "Side question").open(true).width(width).fit().on_close(close)
        .child(col().w_full().px(16.0).max_h(560.0).scroll(ScrollSpec::default()).focusable(true).autofocus()
            .child(body).scroll_bar_styled(crate::theme::scroll_style(t)))
        .footer(footer)
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(ty: &str, owner: &str, id: i64, data: Value) -> Value {
        json!({ "id": id, "type": ty, "session_id": owner, "data": data })
    }

    #[test]
    fn started_matches_the_request_then_events_fold_into_the_answer_and_tools() {
        let mut run = Btw::new("parent".into(), "what changed?".into());
        let rid = run.request_id.clone();
        assert!(run.event(&event("btw.started", "parent", 1, json!({"request_id": rid, "session": "side", "inherited": 7}))));
        assert_eq!(run.session.as_deref(), Some("side"));
        assert_eq!(run.inherited, 7);
        assert!(run.event(&event("btw.budget", "side", 2, json!({"calls": 1}))));
        assert!(run.event(&event("tool_start", "side", 3, json!({"call": {"id": "c1", "name": "read"}}))));
        assert!(run.event(&event("text_delta", "side", 4, json!({"text": "the "}))));
        assert!(run.event(&event("text_delta", "side", 5, json!({"text": "answer"}))));
        assert_eq!(run.answer, "the answer");
        assert_eq!(run.calls, 1);
        assert_eq!(run.tool_rows().len(), 1);
        assert_eq!(run.tool_rows()[0].name, "read");
        assert_eq!(run.tool_rows()[0].state, "running");
        assert!(!run.event(&event("text_delta", "side", 5, json!({"text": "dup"}))), "duplicate head is dropped");
        assert!(run.event(&event("session.status", "side", 6, json!({"status": "idle"}))));
        assert!(!run.running && run.finished.is_some());
        assert_eq!(run.final_answer(), "the answer");
        assert!(run.error_message().is_none());
    }

    #[test]
    fn events_for_other_sessions_and_other_requests_are_ignored() {
        let mut run = Btw::new("parent".into(), "q".into());
        let rid = run.request_id.clone();
        assert!(!run.event(&event("btw.started", "parent", 1, json!({"request_id": "other", "session": "side"}))));
        assert!(run.event(&event("btw.started", "parent", 2, json!({"request_id": rid, "session": "side"}))));
        assert!(!run.event(&event("text_delta", "elsewhere", 3, json!({"text": "no"}))));
        assert!(run.answer.is_empty());
    }

    #[test]
    fn state_replaces_messages_and_partial_and_reads_errors() {
        let mut run = Btw::new("parent".into(), "q".into());
        run.session = Some("side".into());
        run.apply_state(&json!({
            "head": 9, "inherited": 4, "calls": 2, "running": false,
            "partial": {"request_id": "r", "seq": 3, "parts": [{"type": "text", "text": "partial answer"}]},
            "messages": [{"id": "m1", "role": "assistant", "parts": [{"type": "text", "text": "final answer"}]}],
            "events": [{"type": "tool_end", "data": {"call": {"id": "c1", "name": "grep"}, "result": {"is_error": false}}}]
        }));
        assert_eq!(run.calls, 2);
        assert_eq!(run.answer, "partial answer");
        assert_eq!(run.final_answer(), "final answer");
        assert_eq!(run.tool_rows()[0].name, "grep");
        assert_eq!(run.tool_rows()[0].state, "done");
        assert!(!run.running && run.synced);
        // A stale snapshot (older head) leaves the run untouched.
        run.apply_state(&json!({"head": 2, "messages": [], "running": true}));
        assert_eq!(run.head, 9);
        assert_eq!(run.final_answer(), "final answer");
        run.apply_state(&json!({"head": 10, "running": false, "error": "Side question failed"}));
        assert!(run.answer == "Side question failed");
        assert_eq!(run.error_message().as_deref(), Some("Side question failed"));
    }

    #[test]
    fn inherited_context_is_read_as_messages_not_a_json_blob() {
        let mut run = Btw::new("parent".into(), "q".into());
        run.inherited = 3;
        run.inherited_context = "{\"messages\":[{\"role\":\"user\",\"parts\":[{\"type\":\"text\",\"text\":\"context line\"}]}]}".into();
        let messages = run.inherited_messages();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["parts"][0]["text"], "context line");
        run.inherited_context = "{\"n\":1}".into();
        assert_eq!(run.inherited_messages()[0]["parts"][0]["text"], "{\"n\":1}");
    }

    #[test]
    fn nested_code_calls_are_listed_as_tools() {
        let mut run = Btw::new("parent".into(), "q".into());
        run.session = Some("side".into());
        run.event(&event("code.call", "side", 2, json!({"parent_call_id": "p", "cell": "1", "index": 2, "tool": "bash", "error": null})));
        let tools = run.tool_rows();
        assert_eq!((tools[0].name.as_str(), tools[0].state.as_str(), tools[0].nested), ("bash", "done", true));
    }
}
