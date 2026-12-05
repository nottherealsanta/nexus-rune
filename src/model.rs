//! The client model: a cache of what Core says (a cut-down port of nexus-nsh/src/core/reduce.ts).
//!
//! * A snapshot replaces everything and sets the watermark; events at or below `last_id` are duplicates.
//! * The selected session's history comes from `GET …/open`; live deltas fold into `streaming`.
//! * Nothing is invented: every row shown is a Core message, a pending wait, or the live partial.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::Value;

#[derive(Clone, Debug, Default)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub path: String,
    pub position: i64,
    pub status: String,
}

#[derive(Clone, Debug, Default)]
pub struct Session {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub agent: String,
    pub model: String,
    pub effort: String,
    pub parent_id: Option<String>,
    pub status: String,
    pub archived: bool,
    pub revision: i64,
    pub updated: f64,
    pub last_user: f64,
    pub directory: String,
}

#[derive(Clone, Debug)]
pub enum Part {
    Text { text: String, collapsed: bool },
    Reasoning(String),
    Image { name: String },
    ToolCall { id: String, name: String, arguments: String },
    ToolResult { call_id: String, output: String, is_error: bool, diff: Option<String> },
    Other(String),
}

#[derive(Clone, Debug)]
pub struct Message {
    pub id: String,
    pub seq: i64,
    pub role: String,
    pub origin: Option<String>,
    pub delivery: Option<String>,
    pub created: f64,
    pub parts: Vec<Part>,
}

#[derive(Clone, Debug)]
pub struct Approval {
    pub id: String,
    pub session_id: String,
    pub tool: String,
    pub title: Option<String>,
    pub reason: Option<String>,
    pub args: Value,
    pub grantable: bool,
}

#[derive(Clone, Debug)]
pub struct QuestionOption {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug)]
pub struct QuestionItem {
    pub id: String,
    pub question: String,
    pub options: Vec<QuestionOption>,
    pub multiple: bool,
}

#[derive(Clone, Debug)]
pub struct Question {
    pub id: String,
    pub session_id: String,
    pub items: Vec<QuestionItem>,
}

#[derive(Clone, Debug, Default)]
pub struct Streaming {
    pub text: String,
    pub reasoning: String,
    /// Tool calls started in the running request, by call id, with their argument text so far.
    pub tools: Vec<(String, String, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct View {
    pub session_id: String,
    pub messages: Vec<Message>,
    pub more: bool,
    pub loaded: bool,
    pub error: Option<String>,
    /// Tool names and arguments a finished call's result belongs to, by call id.
    pub calls: HashMap<String, (String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Conn {
    Connecting,
    Live,
    Offline(String),
}

pub enum Applied {
    Applied,
    Duplicate,
    Resync(String),
}

#[derive(Default)]
pub struct Model {
    pub generation: Option<String>,
    pub last_id: i64,
    pub projects: BTreeMap<String, Project>,
    pub sessions: HashMap<String, Session>,
    pub running: HashSet<String>,
    pub approvals: BTreeMap<String, Approval>,
    pub questions: BTreeMap<String, Question>,
    pub streaming: HashMap<String, Streaming>,
    pub unread: HashSet<String>,
    pub view: Option<View>,
    /// Bumped by every change, so memoised regions of the UI rebuild only when needed.
    pub version: u64,
    /// Bumped by live deltas only (the streaming row).
    pub stream_version: u64,
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or_default().to_owned()
}
fn f(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}
fn opt(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

pub fn project_of(v: &Value) -> Project {
    Project {
        id: s(v, "id"),
        name: s(v, "name"),
        path: s(v, "path"),
        position: v.get("position").and_then(Value::as_i64).unwrap_or(i64::MAX),
        status: opt(v, "status").unwrap_or_else(|| "current".into()),
    }
}

pub fn session_of(v: &Value) -> Session {
    let archived = match v.get("archived") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        _ => false,
    };
    Session {
        id: s(v, "id"),
        project_id: s(v, "project_id"),
        title: s(v, "title"),
        agent: s(v, "agent"),
        model: s(v, "model"),
        effort: s(v, "effort"),
        parent_id: opt(v, "parent_id"),
        status: opt(v, "status").unwrap_or_else(|| "idle".into()),
        archived,
        revision: v.get("revision").and_then(Value::as_i64).unwrap_or(0),
        updated: f(v, "updated"),
        last_user: f(v, "last_user_message_at"),
        directory: s(v, "directory"),
    }
}

pub fn part_of(v: &Value) -> Part {
    match v.get("type").and_then(Value::as_str).unwrap_or("") {
        "text" => Part::Text { text: s(v, "text"), collapsed: v.get("collapsed").and_then(Value::as_bool).unwrap_or(false) },
        "reasoning" => Part::Reasoning(s(v, "summary")),
        "image" => Part::Image { name: s(v, "name") },
        "tool_call" => Part::ToolCall { id: s(v, "id"), name: s(v, "name"), arguments: s(v, "arguments") },
        "tool_result" => Part::ToolResult {
            call_id: s(v, "call_id"),
            output: s(v, "output"),
            is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false),
            diff: opt(v, "diff"),
        },
        other => Part::Other(other.to_owned()),
    }
}

pub fn message_of(v: &Value) -> Message {
    Message {
        id: s(v, "id"),
        seq: v.get("seq").and_then(Value::as_i64).unwrap_or(0),
        role: s(v, "role"),
        origin: opt(v, "origin"),
        delivery: opt(v, "delivery"),
        created: f(v, "created"),
        parts: v.get("parts").and_then(Value::as_array).map(|a| a.iter().map(part_of).collect()).unwrap_or_default(),
    }
}

fn approval_of(v: &Value) -> Approval {
    Approval {
        id: s(v, "id"),
        session_id: s(v, "session_id"),
        tool: s(v, "tool"),
        title: opt(v, "title"),
        reason: opt(v, "reason"),
        args: v.get("args").cloned().unwrap_or(Value::Null),
        grantable: v.get("grantable").and_then(Value::as_bool).unwrap_or(true),
    }
}

fn question_of(v: &Value) -> Question {
    let items = v.get("questions").and_then(Value::as_array).map(|qs| {
        qs.iter().map(|q| QuestionItem {
            id: s(q, "id"),
            question: s(q, "question"),
            multiple: q.get("multiple").and_then(Value::as_bool).unwrap_or(false),
            options: q.get("options").and_then(Value::as_array).map(|os| {
                os.iter().map(|o| QuestionOption { id: s(o, "id"), label: s(o, "label") }).collect()
            }).unwrap_or_default(),
        }).collect()
    }).unwrap_or_default();
    Question { id: s(v, "id"), session_id: s(v, "session_id"), items }
}

impl View {
    fn index_calls(&mut self) {
        for m in &self.messages {
            for p in &m.parts {
                if let Part::ToolCall { id, name, arguments } = p {
                    self.calls.insert(id.clone(), (name.clone(), arguments.clone()));
                }
            }
        }
    }
    fn insert(&mut self, m: Message) {
        if self.messages.iter().any(|x| x.id == m.id) { return; }
        for p in &m.parts {
            if let Part::ToolCall { id, name, arguments } = p {
                self.calls.insert(id.clone(), (name.clone(), arguments.clone()));
            }
        }
        let at = self.messages.iter().rposition(|x| x.seq <= m.seq).map_or(0, |i| i + 1);
        self.messages.insert(at, m);
    }
}

impl Model {
    pub fn cursor(&self) -> Option<String> {
        self.generation.as_ref().map(|g| format!("{g}:{}", self.last_id))
    }

    pub fn bump(&mut self) { self.version = self.version.wrapping_add(1); }

    pub fn select(&mut self, id: Option<String>) {
        if self.view.as_ref().map(|v| &v.session_id) == id.as_ref() { return; }
        self.view = id.map(|session_id| View { session_id, ..View::default() });
        if let Some(v) = &self.view { self.unread.remove(&v.session_id); }
        self.bump();
    }

    pub fn selected(&self) -> Option<&str> { self.view.as_ref().map(|v| v.session_id.as_str()) }

    pub fn apply_snapshot(&mut self, snap: &Value) {
        let wm = &snap["watermark"];
        self.generation = opt(wm, "generation");
        self.last_id = wm.get("head").and_then(Value::as_i64).unwrap_or(0);
        self.projects = snap["projects"].as_array().map(|a| a.iter().map(project_of).map(|p| (p.id.clone(), p)).collect()).unwrap_or_default();
        self.running = snap["running"].as_array().map(|a| a.iter().map(|t| s(t, "session_id")).collect()).unwrap_or_default();
        self.sessions = snap["sessions"].as_array().map(|a| a.iter().map(session_of).map(|s| (s.id.clone(), s)).collect()).unwrap_or_default();
        self.approvals = snap["approvals"].as_array().map(|a| a.iter().map(approval_of).map(|x| (x.id.clone(), x)).collect()).unwrap_or_default();
        self.questions = snap["questions"].as_array().map(|a| a.iter().map(question_of).map(|x| (x.id.clone(), x)).collect()).unwrap_or_default();
        self.streaming.clear();
        if let Some(sel) = self.selected().map(str::to_owned) {
            if !self.sessions.contains_key(&sel) { self.view = None; }
        }
        self.bump();
    }

    pub fn apply_history(&mut self, id: &str, bundle: &Value) {
        let Some(v) = self.view.as_mut().filter(|v| v.session_id == id) else { return };
        let fresh: Vec<Message> = bundle["messages"].as_array().map(|a| a.iter().map(message_of).collect()).unwrap_or_default();
        // Messages that arrived on the stream while the bundle loaded stay; the bundle fills in the rest.
        let mut merged = fresh;
        for m in v.messages.drain(..) {
            if !merged.iter().any(|x| x.id == m.id) { merged.push(m); }
        }
        merged.sort_by_key(|m| m.seq);
        v.messages = merged;
        v.more = bundle["messages_more"].as_bool().unwrap_or(false);
        v.loaded = true;
        v.error = None;
        v.index_calls();
        if let Some(row) = bundle.get("session") {
            let ses = session_of(row);
            if !ses.id.is_empty() { self.sessions.insert(ses.id.clone(), ses); }
        }
        self.bump();
    }

    pub fn history_failed(&mut self, id: &str, why: String) {
        if let Some(v) = self.view.as_mut().filter(|v| v.session_id == id) {
            v.loaded = true;
            v.error = Some(why);
            self.bump();
        }
    }

    /// One event from the stream. Live deltas change only `streaming`; anything else bumps `version`.
    pub fn apply(&mut self, e: &Value) -> Applied {
        let id = e.get("id").and_then(Value::as_i64);
        if let Some(id) = id {
            if let Some(cursor) = e.get("cursor").and_then(Value::as_str) {
                if let Some((g, _)) = cursor.rsplit_once(':') {
                    if self.generation.as_deref() != Some(g) { return Applied::Resync("generation changed".into()); }
                }
            }
            if id <= self.last_id { return Applied::Duplicate; }
            self.last_id = id;
        }
        let ty = e.get("type").and_then(Value::as_str).unwrap_or("");
        let sid = e.get("session_id").and_then(Value::as_str).map(str::to_owned);
        let d = e.get("data").cloned().unwrap_or(Value::Null);
        let live = matches!(ty, "text_delta" | "reasoning_delta" | "tool_call_started" | "tool_args_delta");
        match ty {
            "project.created" | "project.updated" => { let p = project_of(&d); self.projects.insert(p.id.clone(), p); }
            "project.deleted" => {
                let pid = s(&d, "id");
                self.projects.remove(&pid);
                self.sessions.retain(|_, x| x.project_id != pid);
            }
            "session.created" | "session.updated" => {
                if d.get("kind").and_then(Value::as_str) == Some("btw") { return Applied::Applied; }
                let mut ses = session_of(&d);
                if let Some(old) = self.sessions.get(&ses.id) {
                    if ses.revision < old.revision { return Applied::Applied; }
                    if d.get("status").is_none() { ses.status = old.status.clone(); }
                    ses.last_user = ses.last_user.max(old.last_user);
                }
                self.sessions.insert(ses.id.clone(), ses);
            }
            "session.deleted" => {
                let gone = opt(&d, "id").or(sid.clone()).unwrap_or_default();
                self.sessions.remove(&gone);
                if self.selected() == Some(gone.as_str()) { self.view = None; }
            }
            "session.archived" | "session.unarchived" => {
                for x in d["sessions"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    if let Some(ses) = self.sessions.get_mut(x) { ses.archived = ty == "session.archived"; }
                }
            }
            "session.seen" => {
                for k in ["session", "root"] { if let Some(x) = d.get(k).and_then(Value::as_str) { self.unread.remove(x); } }
            }
            "session.status" => {
                if let Some(sid) = &sid {
                    let st = s(&d, "status");
                    if let Some(ses) = self.sessions.get_mut(sid) { ses.status = st.clone(); }
                    let finished = d.get("turn_finished").and_then(Value::as_bool).unwrap_or(false);
                    if st == "busy" && !finished { self.running.insert(sid.clone()); } else { self.running.remove(sid); self.streaming.remove(sid); }
                }
            }
            "turn.recovered" => if let Some(sid) = &sid { self.running.remove(sid); self.streaming.remove(sid); },
            "message.added" => {
                let m = message_of(&d);
                let owner = sid.clone().unwrap_or_default();
                if m.role == "assistant" { self.streaming.remove(&owner); }
                if m.role == "user" { if let Some(ses) = self.sessions.get_mut(&owner) { ses.last_user = ses.last_user.max(m.created); } }
                if self.selected() != Some(owner.as_str()) { self.unread.insert(owner.clone()); }
                if let Some(v) = self.view.as_mut().filter(|v| v.session_id == owner) { v.insert(m); }
            }
            "step_start" => if let Some(sid) = &sid { self.streaming.remove(sid); },
            "text_delta" | "reasoning_delta" => {
                if let (Some(sid), Some(t)) = (&sid, d.get("text").and_then(Value::as_str)) {
                    let st = self.streaming.entry(sid.clone()).or_default();
                    if ty == "text_delta" { st.text.push_str(t) } else { st.reasoning.push_str(t) }
                }
            }
            "tool_call_started" => if let Some(sid) = &sid {
                let st = self.streaming.entry(sid.clone()).or_default();
                st.tools.push((s(&d, "id"), s(&d, "name"), String::new()));
            },
            "tool_args_delta" => if let Some(sid) = &sid {
                let st = self.streaming.entry(sid.clone()).or_default();
                let call = s(&d, "id");
                if let Some(t) = st.tools.iter_mut().find(|t| t.0 == call) { t.2.push_str(&s(&d, "delta")); }
            },
            "permission.asked" => { let a = approval_of(&d); self.approvals.insert(a.id.clone(), a); }
            "permission.replied" => { self.approvals.remove(&s(&d, "id")); }
            "question.asked" => { let q = question_of(&d); self.questions.insert(q.id.clone(), q); }
            "question.replied" => { self.questions.remove(&s(&d, "id")); }
            _ => return Applied::Applied,
        }
        if live { self.stream_version = self.stream_version.wrapping_add(1) } else { self.bump() }
        Applied::Applied
    }

    pub fn busy(&self, id: &str) -> bool {
        self.running.contains(id) || self.sessions.get(id).is_some_and(|s| s.status == "busy")
            || self.sessions.values().any(|c| c.parent_id.as_deref() == Some(id) && self.busy(&c.id))
    }

    pub fn waiting(&self, id: &str) -> bool {
        self.approvals.values().any(|a| a.session_id == id) || self.questions.values().any(|q| q.session_id == id)
    }

    /// Projects in the rail's saved order (hidden ones dropped).
    pub fn ordered_projects(&self) -> Vec<&Project> {
        let mut ps: Vec<&Project> = self.projects.values().filter(|p| p.status != "inactive").collect();
        ps.sort_by(|a, b| a.position.cmp(&b.position).then(a.name.cmp(&b.name)));
        ps
    }

    /// Root sessions of a project, most recently used first.
    pub fn roots_of(&self, project: &str, limit: usize) -> Vec<&Session> {
        let mut ss: Vec<&Session> = self.sessions.values()
            .filter(|s| s.project_id == project && s.parent_id.is_none() && !s.archived)
            .collect();
        ss.sort_by(|a, b| b.last_user.max(b.updated).total_cmp(&a.last_user.max(a.updated)));
        ss.truncate(limit);
        ss
    }

    pub fn children_of(&self, id: &str) -> Vec<&Session> {
        let mut ss: Vec<&Session> = self.sessions.values().filter(|s| s.parent_id.as_deref() == Some(id)).collect();
        ss.sort_by(|a, b| a.updated.total_cmp(&b.updated));
        ss
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn snap() -> Value {
        json!({
            "watermark": {"generation": "log_a", "head": 10},
            "projects": [{"id": "p1", "name": "nexus", "path": "/x", "position": 0}],
            "sessions": [{"id": "s1", "project_id": "p1", "title": "One", "archived": 0, "revision": 1, "status": "idle"}],
            "running": [], "approvals": [], "questions": []
        })
    }

    #[test]
    fn deltas_fold_and_an_assistant_message_clears_them() {
        let mut m = Model::default();
        m.apply_snapshot(&snap());
        m.select(Some("s1".into()));
        m.apply(&json!({"id": null, "type": "text_delta", "session_id": "s1", "data": {"text": "Hel"}}));
        m.apply(&json!({"id": null, "type": "text_delta", "session_id": "s1", "data": {"text": "lo"}}));
        assert_eq!(m.streaming["s1"].text, "Hello");
        m.apply(&json!({"id": 11, "cursor": "log_a:11", "type": "message.added", "session_id": "s1",
            "data": {"id": "m1", "seq": 1, "role": "assistant", "parts": [{"type": "text", "text": "Hello"}]}}));
        assert!(!m.streaming.contains_key("s1"));
        assert_eq!(m.view.as_ref().unwrap().messages.len(), 1);
    }

    #[test]
    fn duplicates_and_generation_changes() {
        let mut m = Model::default();
        m.apply_snapshot(&snap());
        assert!(matches!(m.apply(&json!({"id": 9, "cursor": "log_a:9", "type": "x"})), Applied::Duplicate));
        assert!(matches!(m.apply(&json!({"id": 12, "cursor": "log_b:12", "type": "x"})), Applied::Resync(_)));
    }

    #[test]
    fn busy_follows_status_events() {
        let mut m = Model::default();
        m.apply_snapshot(&snap());
        m.apply(&json!({"id": 11, "cursor": "log_a:11", "type": "session.status", "session_id": "s1", "data": {"status": "busy", "turn_id": "t"}}));
        assert!(m.busy("s1"));
        m.apply(&json!({"id": 12, "cursor": "log_a:12", "type": "session.status", "session_id": "s1", "data": {"status": "idle"}}));
        assert!(!m.busy("s1"));
    }
}
