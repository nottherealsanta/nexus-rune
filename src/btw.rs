//! `/btw question` (`session.btw`): a hidden, read-only fork of the settled conversation that answers
//! a side question without touching the session's context (NSH's `src/btw.ts` + `src/ui/btw.tsx`, the
//! TUI's `btw.rs`). Core owns the fork; this module starts it, follows its events and its polled state,
//! and draws the live modal. Closing the modal while the question still runs interrupts the side session.

use std::collections::BTreeMap;

use rune::{El, Key, KeyEvent, ScrollSpec, col, el, row, text};
use rune_kit::{Dialog, Kit, Markdown, ScrollBar};
use serde_json::{Value, json};

use crate::app::State;
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, META};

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
    pub calls: u64,
    pub tools: BTreeMap<String, String>,
    /// The tool keys in the order they were first seen, so the list reads like the stream.
    tool_order: Vec<String>,
    pub messages: Vec<Value>,
    pub answer: String,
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
            calls: 0,
            tools: BTreeMap::new(),
            tool_order: Vec::new(),
            messages: Vec::new(),
            answer: String::new(),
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
            "session.error" => self.answer = d["message"].as_str().unwrap_or("Side question failed").to_owned(),
            "session.status" if d["status"] == "idle" => self.running = false,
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

    fn transcript(&self) -> String {
        let mut out = String::new();
        for m in &self.messages {
            out.push_str(&format!("\n\n**{}**\n\n", m["role"].as_str().unwrap_or("message")));
            for p in m["parts"].as_array().into_iter().flatten() {
                if p["type"] == "text" {
                    out.push_str(p["text"].as_str().unwrap_or(""));
                } else {
                    out.push_str(&format!("\n```json\n{}\n```\n", serde_json::to_string_pretty(p).unwrap_or_default()));
                }
            }
        }
        out
    }

    pub fn parts(&self) -> Parts {
        let tools = self.tool_order.iter().filter_map(|id| self.tools.get(id).cloned()).collect::<Vec<_>>().join("\n");
        Parts {
            inherited_line: format!("Inherited context · {} messages · [i] {}", self.inherited, if self.inherited_open { "collapse" } else { "expand" }),
            inherited_body: if self.inherited_open { format!("```json\n{}\n```", self.inherited_context) } else { String::new() },
            middle: format!("Read-only side question · {}/10 tool calls · {}\n\n{}\n\n{}\n\n{}",
                self.calls, if self.running { "Running…" } else { "Finished" }, tools, self.answers(), self.answer),
            context_line: format!("Context · [c] {}", if self.context_open { "collapse" } else { "expand" }),
            context_body: if self.context_open { self.transcript().trim().to_owned() } else { String::new() },
            tail: "Not added to the session's context.".into(),
        }
    }

    pub fn detail(&self) -> String {
        let p = self.parts();
        let mut out = p.inherited_line;
        if !p.inherited_body.is_empty() { out.push_str(&format!("\n\n{}", p.inherited_body)); }
        out.push_str(&format!("\n\n{}", p.middle));
        out.push_str(&format!("\n\n{}", p.context_line));
        if !p.context_body.is_empty() { out.push_str(&format!("\n\n{}", p.context_body)); }
        out.push_str(&format!("\n\n{}", p.tail));
        out
    }
}

pub struct Parts {
    pub inherited_line: String,
    pub inherited_body: String,
    pub middle: String,
    pub context_line: String,
    pub context_body: String,
    pub tail: String,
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
                if let Some(run) = s.btw.as_mut() { run.running = false; run.answer = e; }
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

/// While the side-question modal is open it owns its keys: Esc closes (and cancels), `i` and `c` expand.
pub fn key(s: &mut State, ev: &KeyEvent) -> bool {
    if s.btw.is_none() { return false; }
    if ev.key == Key::Escape { close(s); return true; }
    // Modified chords still reach the app's global commands.
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt { return false; }
    match &ev.key {
        Key::Text(k) if k.eq_ignore_ascii_case("i") => toggle_inherited(s),
        Key::Text(k) if k.eq_ignore_ascii_case("c") => toggle_context(s),
        // The scroll view is focusable; arrows belong to it.
        Key::Up | Key::Down | Key::PageUp | Key::PageDown => return false,
        _ => {}
    }
    true
}

fn prose(s: &State, md: String, k: &Kit) -> El {
    Markdown::new(md).style(crate::theme::prose(s.dark.unwrap_or(true)).clone()).selectable(true).wrap_code(true).build(k).w_full()
}

/// Draw the side-question modal while one is open.
pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(run) = s.btw.as_ref() else { return };
    let p = run.parts();
    let mut body = col().key("btw-progress").w_full().gap(10.0);
    body = body.child(el().key("btw-inherited").shrink().self_start().h(24.0).px(4.0).radius(3.0).hover_fill(t.hover)
        .role("button").label(p.inherited_line.clone())
        .child(text(p.inherited_line.clone()).font(BASE).color(t.secondary))
        .on_press(toggle_inherited));
    if !p.inherited_body.is_empty() { body = body.child(prose(s, p.inherited_body, k)); }
    body = body.child(prose(s, p.middle, k));
    body = body.child(el().key("btw-context").shrink().self_start().h(24.0).px(4.0).radius(3.0).hover_fill(t.hover)
        .role("button").label(p.context_line.clone())
        .child(text(p.context_line.clone()).font(BASE).color(t.secondary))
        .on_press(toggle_context));
    if !p.context_body.is_empty() { body = body.child(prose(s, p.context_body, k)); }
    body = body.child(text(p.tail).font(META).color(t.muted));
    let hints = if run.running { "↑↓ scroll · esc close and cancel" } else { "↑↓ scroll · esc close" };
    let footer = row().w_full().px(16.0).py(10.0).justify_between()
        .child(text(hints).font(META).color(t.muted))
        .child(text(format!("{} messages", run.inherited)).font(META).color(t.muted));
    Dialog::new("btw", format!("Side question · {}", run.question)).open(true).width(720.0).fit().on_close(close)
        .child(col().w_full().px(16.0).max_h(480.0).scroll(ScrollSpec::default()).focusable(true).autofocus()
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
        assert!(run.detail().contains("- `read` · running"));
        assert!(run.detail().contains("1/10 tool calls"));
        assert!(!run.event(&event("text_delta", "side", 5, json!({"text": "dup"}))), "duplicate head is dropped");
        assert!(run.event(&event("session.status", "side", 6, json!({"status": "idle"}))));
        assert!(!run.running);
        assert!(run.detail().contains("Finished"));
        assert!(run.detail().ends_with("Not added to the session's context."));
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
        assert!(!run.running && run.synced);
        let d = run.detail();
        assert!(d.contains("final answer"), "{d}");
        assert!(d.contains("partial answer"), "{d}");
        assert!(d.contains("- `grep` · done"), "{d}");
        // A stale snapshot (older head) leaves the run untouched.
        run.apply_state(&json!({"head": 2, "messages": [], "running": true}));
        assert_eq!(run.head, 9);
        assert!(run.detail().contains("final answer"));
        run.apply_state(&json!({"head": 10, "running": false, "error": "Side question failed"}));
        assert!(run.answer == "Side question failed");
    }

    #[test]
    fn toggles_show_the_inherited_context_and_transcript() {
        let mut run = Btw::new("parent".into(), "q".into());
        run.inherited = 3;
        run.inherited_context = "{\"n\":1}".into();
        run.messages = vec![json!({"id": "m1", "role": "user", "parts": [{"type": "text", "text": "context line"}]})];
        let closed = run.detail();
        assert!(closed.contains("Inherited context · 3 messages · [i] expand"), "{closed}");
        assert!(!closed.contains("context line"), "{closed}");
        run.inherited_open = true;
        run.context_open = true;
        let open = run.detail();
        assert!(open.contains("[i] collapse"), "{open}");
        assert!(open.contains("```json"), "{open}");
        assert!(open.contains("context line"), "{open}");
        assert!(open.contains("Context · [c] collapse"), "{open}");
    }

    #[test]
    fn nested_code_calls_are_listed_as_tools() {
        let mut run = Btw::new("parent".into(), "q".into());
        run.session = Some("side".into());
        run.event(&event("code.call", "side", 2, json!({"parent_call_id": "p", "cell": "1", "index": 2, "tool": "bash", "error": null})));
        assert!(run.detail().contains("- `bash` · done (nested)"), "{}", run.detail());
    }
}
