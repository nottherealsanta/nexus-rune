//! The client model: a cache of what Core says (a cut-down port of nexus-nsh/src/core/reduce.ts).
//!
//! * A snapshot replaces everything and sets the watermark; events at or below `last_id` are duplicates.
//! * The selected session's history comes from `GET …/open`; live deltas fold into `streaming`.
//! * Nothing is invented: every row shown is a Core message, a pending wait, or the live partial.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use serde_json::Value;

#[derive(Clone, Debug, Default)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub path: String,
    pub position: i64,
    pub status: String,
    pub created: f64,
}

/// One skill of a session's frozen inventory (Core's `skills` rows).
#[derive(Clone, Debug, Default)]
pub struct SkillRow {
    pub name: String,
    pub description: String,
    pub scope: String,
    pub state: String,
    pub locked: bool,
}

/// One MCP server of a session's frozen inventory (Core's `mcp` rows).
#[derive(Clone, Debug, Default)]
pub struct McpRow {
    pub server: String,
    pub tools: Option<u64>,
    pub state: String,
    pub locked: bool,
    pub error: Option<String>,
    pub scope: String,
    pub warnings: Vec<String>,
}

/// What a Manager session runs with when its JSON carries no `model` / `effort` (Core's defaults).
pub const MANAGER_DEFAULT_MODEL: &str = "copilot/gpt-6-luna";
pub const MANAGER_DEFAULT_EFFORT: &str = "medium";

#[derive(Clone, Debug, PartialEq)]
pub struct Handoff {
    pub id: String,
    pub reason: String,
    pub stopping: bool,
    pub started_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoppedHandoff {
    pub id: String,
    pub started_at: f64,
    pub stopped_at: f64,
}

impl Session {
    /// The user-started handoff whose lifecycle the timeline and Esc can control.
    pub fn user_handoff(&self) -> Option<&Handoff> {
        self.handoff.as_ref().filter(|h| h.reason == "user" && !h.id.is_empty())
    }

    pub fn mark_handoff_stopping(&mut self, id: &str, stopping: bool) -> bool {
        match self.handoff.as_mut().filter(|h| h.id == id && h.reason == "user") {
            Some(h) => { h.stopping = stopping; true }
            None => false,
        }
    }

    pub fn handoff_stopped(&mut self, id: &str, started_at: f64, stopped_at: f64) {
        if !id.is_empty() && !self.stopped_handoffs.iter().any(|h| h.id == id) {
            self.stopped_handoffs.push(StoppedHandoff { id: id.to_owned(), started_at, stopped_at });
            self.stopped_handoffs.sort_by(|a, b| a.started_at.total_cmp(&b.started_at).then(a.stopped_at.total_cmp(&b.stopped_at)));
        }
        if self.handoff.as_ref().is_some_and(|h| h.id == id) { self.handoff = None; }
        self.handing_off = self.handoff.is_some();
    }

    pub fn handoff_removed(&mut self, id: &str) {
        self.stopped_handoffs.retain(|h| h.id != id);
    }

    pub fn clear_handoff(&mut self, id: Option<&str>) {
        match id.filter(|id| !id.is_empty()) {
            Some(id) => if self.handoff.as_ref().is_some_and(|h| h.id == id) { self.handoff = None; },
            None => self.handoff = None,
        }
        self.handing_off = self.handoff.is_some();
    }
}

#[derive(Clone, Debug, Default)]
pub struct Session {
    pub id: String,
    pub project_id: String,
    /// `manager` for a Manager episode (no project); empty for ordinary sessions.
    pub kind: String,
    /// Core's owning General agent id (`nex`, `annie`, `knuth` for chats), when the Core has it.
    pub general_agent: Option<String>,
    pub title: String,
    pub agent: String,
    pub model: String,
    pub effort: String,
    pub model_source: String,
    pub tools: Vec<String>,
    pub disabled_tools: Vec<String>,
    /// What the session started with and may switch (see Core's `session_json`).
    pub skills: Vec<SkillRow>,
    pub mcp: Vec<McpRow>,
    /// A session started with the worktree switch: `requested`, `entered` or `not_entered`.
    pub worktree_request: Option<Value>,
    pub parent_id: Option<String>,
    pub status: String,
    pub archived: bool,
    pub revision: i64,
    pub updated: f64,
    pub last_user: f64,
    /// The beginning of the latest user message, when Core's session row carries it.
    pub last_user_message: Option<String>,
    /// Start of the latest prompt-started turn (Core's `run_started_at`); absent on older Core.
    pub run_started: Option<f64>,
    /// Jobs still running in the session and its descendants (Core's `running_shells`).
    pub running_shells: u64,
    pub directory: String,
    pub created: f64,
    /// The tool call in the parent that started this session (`session` or `fork`).
    pub parent_call_id: String,
    pub launched_by: String,
    /// The session whose handoff summary this one starts from, and the one it was continued into.
    pub continued_from: Option<String>,
    pub continued_to: Option<String>,
    /// The continuation session this child was carried into across a handoff.
    pub carried_to: Option<String>,
    /// A handoff summary is being written: the session takes no new messages until the new one opens.
    pub handing_off: bool,
    /// An external worker child (Core's `worker` launch facts).
    pub worker: bool,
    /// The active handoff from session JSON (`handoff`); a legacy `handing_off` flag has an empty id.
    pub handoff: Option<Handoff>,
    /// Stopped handoffs kept in the timeline, oldest first (`stopped_handoffs`).
    pub stopped_handoffs: Vec<StoppedHandoff>,
    /// Core's `attention`: why the user is needed here (roots only).
    pub need: Option<Need>,
    /// A provider rate limit holding the root session (`rate_hold` in session JSON, `session.rate_hold`).
    pub rate_hold: Option<RateHold>,
}

/// Core holds a root session after a provider rate limit and continues it at `until` (if known).
#[derive(Clone, Debug, PartialEq)]
pub struct RateHold {
    pub until: Option<f64>,
    pub model: String,
    pub reason: String,
}

/// One row of the sidebar's Subagents section.
#[derive(Clone, Debug, PartialEq)]
pub struct SubagentRow { pub id: String, pub depth: usize, pub status: &'static str }

impl SubagentRow {
    pub fn active(&self) -> bool { matches!(self.status, "Working" | "Waiting for approval" | "Waiting for answer" | "Waiting on child") }
}

#[derive(Clone, Debug)]
pub enum Part {
    Text { text: String, collapsed: bool, label: Option<String> },
    Reasoning(String),
    Image { name: String, data_url: Option<String>, artifact: Option<String>, mime: Option<String> },
    ToolCall { id: String, name: String, arguments: String },
    ToolResult { call_id: String, output: String, is_error: bool, diff: Option<String>, media: Vec<ImagePart>, sidechain: Option<Value> },
    Other(String),
}

#[derive(Clone, Debug)]
pub struct ImagePart { pub name: String, pub data_url: Option<String>, pub artifact: Option<String>, pub mime: Option<String> }

#[derive(Clone, Debug)]
pub struct Message {
    pub id: String,
    pub seq: i64,
    pub role: String,
    pub origin: Option<String>,
    pub delivery: Option<String>,
    pub created: f64,
    pub parts: Vec<Part>,
    pub notices: Vec<Value>,
}

#[derive(Clone, Debug)]
pub struct Approval {
    pub id: String,
    pub session_id: String,
    pub call_id: String,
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
    pub preview: Option<String>,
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
    pub call_id: String,
    pub items: Vec<QuestionItem>,
}

#[derive(Clone, Debug, Default)]
pub struct Streaming {
    pub text: String,
    pub reasoning: String,
    /// Tool calls started in the running request, by call id, with their argument text so far.
    pub tools: Vec<(String, String, String)>,
    /// The latest `request_speed` value for the running request, and which request it describes.
    pub speed: Option<f64>,
    pub speed_request: Option<String>,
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
    /// Turn summaries (`turns` in the open bundle, then `turn.summary` events), oldest first.
    pub turns: Vec<Turn>,
    /// The starting context Core recorded for the session (`starting` in the open bundle), raw.
    pub starting: Option<Value>,
    /// The running turn's provider error, shown until its summary arrives.
    pub live_error: Option<(String, String)>,
    /// An older page is being read.
    pub loading_older: bool,
    /// The connection epoch this view's conversation was last asked for, `None` when it never was.
    pub fetched: Option<u64>,
    /// Stored `session.directory_changed` and `session.notified` events, by event id: diagnostic rows between messages.
    pub diags: Vec<StoredDiag>,
    /// Live retry and error events (`retry_scheduled`, `retry_started`, `retry_exhausted`, `session.error`),
    /// raw and in order, for the retry notices.
    pub retries: Vec<Value>,
    /// Core's usage ledger (`GET …/open` `usage`): per-model totals and `since` timestamp.
    pub usage_since: Option<f64>,
    pub usage_models: BTreeMap<String, LedgerRow>,
    /// Live tool start/end timings for the running turn (`tool_start`, `tool_end`).
    pub live_tools: HashMap<String, ToolTrace>,
    /// Approval id -> call id, and call ids denied in this session.
    pub approval_calls: HashMap<String, String>,
    pub denied_calls: HashSet<String>,
    /// Live events since the last turn summary that say whether the turn was cut short, oldest first:
    /// (cut short, from `session.error`).
    pub turn_evidence: Vec<(bool, bool)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LedgerRow {
    pub requests: u64,
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    pub reasoning: u64,
}

/// A stored diagnostic event, worded once (NSH's `diag()`), placed in the timeline by its time.
#[derive(Clone, Debug, PartialEq)]
pub struct StoredDiag {
    pub id: i64,
    pub time: f64,
    pub text: String,
}

/// The event types the timeline shows as diagnostic rows from the stored log.
pub const DIAG_EVENTS: &str = "session.directory_changed,session.notified";

/// A stored event's diagnostic wording (NSH `diag`): `directory changed: A → B`, `child finished: <id>`.
pub fn diag_text(ty: &str, d: &Value) -> Option<String> {
    let st = |k: &str, default: &str| d.get(k).and_then(Value::as_str).unwrap_or(default).to_owned();
    match ty {
        "session.directory_changed" => Some(format!("directory changed: {} → {}", st("from", ""), st("to", ""))),
        "session.notified" => Some(format!("child finished: {}", st("from", "child"))),
        _ => None,
    }
}

/// Token usage of one request; `None` on a request is unknown, never zero.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    pub reasoning: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Request {
    pub model: String,
    pub effort: Option<String>,
    pub usage: Option<Usage>,
    pub output_tps: Option<f64>,
    pub first_output_at: Option<f64>,
    pub running: bool,
    pub time: f64,
    pub status: String,
    pub attempts: Vec<Attempt>,
}

/// One provider request attempt (`attempts` in a turn summary): retry notices read these.
#[derive(Clone, Debug, Default)]
pub struct Attempt {
    pub n: u64,
    pub status: String,
    pub delay: Option<f64>,
    pub started: Option<f64>,
    pub finished: Option<f64>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ToolTrace {
    pub call_id: String,
    pub started: Option<f64>,
    pub finished: Option<f64>,
    pub is_error: bool,
}

/// A turn summary (`GET …/open` `turns`, `turn.summary`).
#[derive(Clone, Debug, Default)]
pub struct Turn {
    pub id: String,
    pub status: String,
    pub started: f64,
    pub finished: Option<f64>,
    pub start_seq: i64,
    pub requests: Vec<Request>,
    pub tools: Vec<ToolTrace>,
    /// The turn's error (kind, message, HTTP status) and whether it was recovered after a restart.
    pub error: Option<(String, String, Option<u64>)>,
    pub recovered: bool,
    /// The code changed after a check Core recorded; `None` from a turn without recorded checks.
    pub code_changed: Option<bool>,
}

fn usage_of(v: &Value) -> Option<Usage> {
    let u = v.as_object()?;
    let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
    Some(Usage { input: n("input"), cached: n("cached"), output: n("output"), reasoning: n("reasoning") })
}

pub fn turn_of(v: &Value) -> Turn {
    let started = f(v, "started");
    Turn {
        id: s(v, "id"),
        status: s(v, "status"),
        started,
        finished: v.get("finished").and_then(Value::as_f64),
        start_seq: v.get("start_seq").and_then(Value::as_i64).unwrap_or(0),
        error: v.get("error").filter(|e| e.is_object()).map(|e| (s(e, "kind"), s(e, "message"), e.get("status").and_then(Value::as_u64))),
        recovered: v.get("recovery").and_then(Value::as_str) == Some("done"),
        code_changed: v.get("checks").and_then(crate::status::code_changed),
        requests: v["requests"].as_array().into_iter().flatten().map(|r| Request {
            model: s(r, "model"),
            effort: opt(r, "effort"),
            usage: usage_of(&r["usage"]),
            output_tps: r.get("output_tps").and_then(Value::as_f64),
            first_output_at: r.get("first_output_at").and_then(Value::as_f64),
            running: r.get("status").and_then(Value::as_str) == Some("running"),
            time: r.get("finished").and_then(Value::as_f64).or_else(|| r.get("started").and_then(Value::as_f64)).unwrap_or(started),
            status: s(r, "status"),
            attempts: r["attempts"].as_array().into_iter().flatten().map(|a| Attempt {
                n: a.get("n").and_then(Value::as_u64).unwrap_or(0),
                status: s(a, "status"),
                delay: a.get("delay").and_then(Value::as_f64),
                started: a.get("started").and_then(Value::as_f64),
                finished: a.get("finished").and_then(Value::as_f64),
                error: a.get("error").and_then(Value::as_str).map(str::to_owned),
            }).collect(),
        }).collect(),
        tools: v["tools"].as_array().into_iter().flatten().map(|t| ToolTrace {
            call_id: s(t, "call_id"),
            started: t.get("started").and_then(Value::as_f64),
            finished: t.get("finished").and_then(Value::as_f64),
            is_error: t.get("is_error").and_then(Value::as_bool).unwrap_or(false),
        }).collect(),
    }
}

/// Core's attention for a root session (docs/api.md, Attention), in Core's precedence order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NeedState { Waiting, Failed, Finished, Review }

#[derive(Clone, Debug, PartialEq)]
pub struct Need {
    pub state: NeedState,
    pub since: f64,
    pub reason: String,
    /// The session that causes it: a sub agent for some waits, otherwise the root.
    pub session_id: String,
}

pub fn need_of(v: &Value) -> Option<Need> {
    let state = match v.get("state")?.as_str()? {
        "waiting" => NeedState::Waiting,
        "failed" => NeedState::Failed,
        "finished" => NeedState::Finished,
        "review" => NeedState::Review,
        _ => return None,
    };
    Some(Need { state, since: f(v, "since"), reason: s(v, "reason"), session_id: s(v, "session_id") })
}

#[derive(Clone, Debug, PartialEq)]
pub enum Conn {
    Connecting,
    Live,
    Offline(String),
    /// Core reports a different API major: nothing beyond `/api/info` is sent until it changes.
    Incompatible { core: String, client_older: bool },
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
    pub general: crate::general_agents::GeneralAgents,
    pub sessions: HashMap<String, Session>,
    pub running: HashSet<String>,
    pub approvals: BTreeMap<String, Approval>,
    pub questions: BTreeMap<String, Question>,
    /// Sessions a stored list marked as waiting, until the live snapshot says (see `saved_list`).
    pub saved_waiting: HashSet<String>,
    pub streaming: HashMap<String, Streaming>,
    pub unread: HashSet<String>,
    pub failed: HashSet<String>,
    /// Core sends `attention`; an older Core does not, and the marks above stand in.
    pub has_attention: bool,
    pub view: Option<View>,
    /// Bumped by every change, so memoised regions of the UI rebuild only when needed.
    pub version: u64,
    /// Bumped by live deltas only (the streaming row).
    pub stream_version: u64,
    /// Parent-to-children index rebuilt once per model version.
    pub(crate) children: RefCell<Option<(u64, usize, Rc<ChildIndex>)>>,
}

/// Sessions grouped by parent id, siblings in `children_of`'s order.
#[derive(Default)]
pub(crate) struct ChildIndex {
    by_parent: HashMap<String, Vec<String>>,
}

impl ChildIndex {
    fn build(sessions: &HashMap<String, Session>) -> Self {
        let mut by_parent: HashMap<String, Vec<&Session>> = HashMap::new();
        for session in sessions.values() {
            if let Some(parent) = session.parent_id.as_deref() {
                by_parent.entry(parent.to_owned()).or_default().push(session);
            }
        }
        let by_parent = by_parent.into_iter().map(|(parent, mut children)| {
            children.sort_by(|a, b| a.updated.total_cmp(&b.updated).then(a.id.cmp(&b.id)));
            (parent, children.into_iter().map(|s| s.id.clone()).collect())
        }).collect();
        Self { by_parent }
    }

    fn children(&self, id: &str) -> &[String] {
        self.by_parent.get(id).map_or(&[], Vec::as_slice)
    }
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
        created: f(v, "created"),
    }
}

/// The first words of a last user message: the `<user_said>` body of a raw General prompt, else
/// the plain text, on one line and shortened.
fn last_user_preview(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() { return None; }
    let words = crate::general_input::parse(trimmed).map(|input| input.text)
        .or_else(|| user_said_body(trimmed))
        .unwrap_or_else(|| trimmed.to_owned());
    let flat = words.split_whitespace().collect::<Vec<_>>().join(" ");
    let short = crate::fmt::preview(&flat, 80);
    (!short.is_empty()).then_some(short)
}

fn user_said_body(raw: &str) -> Option<String> {
    let start = raw.find("<user_said")?;
    let open_end = raw[start..].find('>')? + start;
    let after = &raw[open_end + 1..];
    let after = after.strip_prefix('\n').unwrap_or(after);
    let end = after.find("</user_said>")?;
    Some(after[..end].strip_suffix('\n').unwrap_or(&after[..end]).to_owned())
}

pub fn session_of(v: &Value) -> Session {
    let legacy_handoff = v.get("handing_off").and_then(Value::as_bool).unwrap_or(false);
    let handoff = match v.get("handoff") {
        Some(Value::Object(h)) => {
            let h = Value::Object(h.clone());
            Some(Handoff {
                id: s(&h, "id"),
                reason: s(&h, "reason"),
                stopping: s(&h, "status") == "stopping",
                started_at: f(&h, "started_at"),
            })
        }
        Some(_) => None,
        None if legacy_handoff => Some(Handoff { id: String::new(), reason: String::new(), stopping: false, started_at: 0.0 }),
        None => None,
    };
    let stopped_handoffs = v["stopped_handoffs"].as_array().map(|a| a.iter().filter_map(|h| {
        let id = s(h, "id");
        (!id.is_empty()).then(|| StoppedHandoff { id, started_at: f(h, "started_at"), stopped_at: f(h, "stopped_at") })
    }).collect()).unwrap_or_default();
    let archived = match v.get("archived") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        _ => false,
    };
    Session {
        id: s(v, "id"),
        project_id: s(v, "project_id"),
        kind: s(v, "kind"),
        general_agent: opt(v, "general_agent"),
        worker: v.get("worker").is_some_and(Value::is_object),
        title: s(v, "title"),
        agent: s(v, "agent"),
        model: s(v, "model"),
        effort: s(v, "effort"),
        model_source: s(v, "model_source"),
        tools: v["tools"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
        disabled_tools: v["disabled_tools"].as_array().cloned().or_else(|| v["disabled_tools"].as_str().and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok())).unwrap_or_default().iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        skills: v["skills"].as_array().into_iter().flatten().map(|r| SkillRow {
            name: s(r, "name"),
            description: s(r, "description"),
            scope: s(r, "scope"),
            state: opt(r, "state").unwrap_or_else(|| "off".into()),
            locked: r.get("locked").and_then(Value::as_bool).unwrap_or(false),
        }).collect(),
        mcp: v["mcp"].as_array().into_iter().flatten().map(|r| McpRow {
            server: s(r, "server"),
            tools: r.get("tools").and_then(Value::as_u64),
            state: opt(r, "state").unwrap_or_else(|| "off".into()),
            locked: r.get("locked").and_then(Value::as_bool).unwrap_or(false),
            error: opt(r, "error"),
            scope: s(r, "scope"),
            warnings: r["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
        }).collect(),
        worktree_request: v.get("worktree_request").filter(|x| x.is_object()).cloned(),
        parent_id: opt(v, "parent_id"),
        status: opt(v, "status").unwrap_or_else(|| "idle".into()),
        archived,
        revision: v.get("revision").and_then(Value::as_i64).unwrap_or(0),
        updated: f(v, "updated"),
        last_user: f(v, "last_user_message_at"),
        last_user_message: opt(v, "last_user_message"),
        run_started: v.get("run_started_at").and_then(Value::as_f64),
        running_shells: v.get("running_shells").and_then(Value::as_u64).unwrap_or(0),
        directory: s(v, "directory"),
        created: f(v, "created"),
        parent_call_id: s(v, "parent_call_id"),
        launched_by: s(v, "launched_by"),
        continued_from: opt(v, "continued_from"),
        handing_off: handoff.is_some(),
        handoff,
        stopped_handoffs,
        continued_to: opt(v, "continued_to"),
        carried_to: opt(v, "carried_to"),
        need: v.get("attention").and_then(need_of),
        rate_hold: v.get("rate_hold").filter(|x| x.is_object()).map(|h| RateHold {
            until: h.get("until").and_then(Value::as_f64),
            model: s(h, "model"),
            reason: s(h, "reason"),
        }),
    }
}

// The discovery snapshot contains database rows, not session_json's derived inventory.
fn merge_inventory(session: &mut Session, row: &Value, old: &Session) {
    if row.get("tools").is_none() { session.tools = old.tools.clone(); }
    if row.get("skills").is_none() { session.skills = old.skills.clone(); }
    if row.get("mcp").is_none() { session.mcp = old.mcp.clone(); }
    if row.get("attention").is_none() { session.need = old.need.clone(); }
    if row.get("general_agent").and_then(Value::as_str).is_none() { session.general_agent = old.general_agent.clone(); }
    if row.get("disabled_tools").is_none() { session.disabled_tools = old.disabled_tools.clone(); }
    if row.get("last_user_message").is_none() { session.last_user_message = old.last_user_message.clone(); }
}

pub fn part_of(v: &Value) -> Part {
    match v.get("type").and_then(Value::as_str).unwrap_or("") {
        "text" => Part::Text { text: s(v, "text"), collapsed: v.get("collapsed").and_then(Value::as_bool).unwrap_or(false), label: opt(v, "label") },
        "reasoning" => Part::Reasoning(s(v, "summary")),
        "image" => Part::Image { name: s(v, "name"), data_url: opt(v, "data_url"), artifact: opt(v, "artifact"), mime: opt(v, "mime") },
        "tool_call" => Part::ToolCall { id: s(v, "id"), name: s(v, "name"), arguments: s(v, "arguments") },
        "tool_result" => Part::ToolResult {
            call_id: s(v, "call_id"),
            output: s(v, "output"),
            is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false),
            diff: opt(v, "diff"),
            media: v["media"].as_array().into_iter().flatten().filter(|m| m["mime"].as_str().is_some_and(|mime| mime.starts_with("image/"))).map(|m| ImagePart {
                name: s(m, "name"), data_url: opt(m, "data_url"), artifact: opt(m, "artifact"), mime: opt(m, "mime"),
            }).collect(),
            sidechain: v.pointer("/raw/sidechain").filter(|x| x.is_object()).cloned(),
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
        notices: v.get("notices").and_then(Value::as_array).cloned().unwrap_or_default(),
    }
}

fn approval_of(v: &Value) -> Approval {
    Approval {
        id: s(v, "id"),
        session_id: s(v, "session_id"),
        call_id: s(v, "call_id"),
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
                os.iter().map(|o| QuestionOption { id: s(o, "id"), label: s(o, "label"), preview: opt(o, "preview") }).collect()
            }).unwrap_or_default(),
        }).collect()
    }).unwrap_or_default();
    Question { id: s(v, "id"), session_id: s(v, "session_id"), call_id: s(v, "call_id"), items }
}

impl View {
    /// Add a stored diagnostic event (from `GET …/event` or live); a repeat of an id is ignored.
    pub fn add_diag(&mut self, e: &Value) -> bool {
        let (Some(id), Some(ty)) = (e.get("id").and_then(Value::as_i64), e.get("type").and_then(Value::as_str)) else { return false };
        let Some(text) = diag_text(ty, e.get("data").unwrap_or(&Value::Null)) else { return false };
        if self.diags.iter().any(|d| d.id == id) { return false; }
        let time = e.get("time").and_then(Value::as_f64).unwrap_or(0.0);
        self.diags.push(StoredDiag { id, time, text });
        self.diags.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal).then(a.id.cmp(&b.id)));
        true
    }

    fn index_calls(&mut self) {
        for m in &self.messages {
            for p in &m.parts {
                if let Part::ToolCall { id, name, arguments } = p {
                    self.calls.insert(id.clone(), (name.clone(), arguments.clone()));
                }
            }
        }
    }
    pub fn insert(&mut self, m: Message) {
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
        let old_sessions = std::mem::take(&mut self.sessions);
        self.has_attention = snap["sessions"].as_array().is_some_and(|a| a.iter().any(|row| row.get("attention").is_some()));
        self.sessions = snap["sessions"].as_array().map(|a| a.iter().map(|row| {
            let mut session = session_of(row);
            if let Some(old) = old_sessions.get(&session.id) { merge_inventory(&mut session, row, old); }
            (session.id.clone(), session)
        }).collect()).unwrap_or_default();
        self.link_general_sessions();
        self.failed = self.sessions.values().filter(|s| s.status == "failed").map(|s| s.id.clone()).collect();
        self.approvals = snap["approvals"].as_array().map(|a| a.iter().map(approval_of).map(|x| (x.id.clone(), x)).collect()).unwrap_or_default();
        self.questions = snap["questions"].as_array().map(|a| a.iter().map(question_of).map(|x| (x.id.clone(), x)).collect()).unwrap_or_default();
        self.streaming.clear();
        self.saved_waiting.clear();
        if let Some(sel) = self.selected().map(str::to_owned) {
            if !self.sessions.contains_key(&sel) { self.view = None; }
        }
        self.bump();
    }

    pub fn apply_history(&mut self, id: &str, bundle: &Value) {
        let Some(mut v) = self.view.take() else { return };
        if v.session_id == id { self.fill_view(&mut v, bundle); }
        self.view = Some(v);
    }

    /// Fill a view from an open bundle (`GET …/open`): the selected session's, or another tab's.
    pub fn fill_view(&mut self, v: &mut View, bundle: &Value) {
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
        // Stored turn summaries.
        v.turns = bundle["turns"].as_array().map(|a| a.iter().map(turn_of).collect()).unwrap_or_default();
        v.turns.sort_by_key(|t| t.start_seq);
        v.live_tools.clear();
        if let Some(turn) = v.turns.last() {
            if turn.error.as_ref().is_some_and(|(kind, _, _)| kind != "interrupted") { self.failed.insert(v.session_id.clone()); }
            else { self.failed.remove(&v.session_id); }
        }
        v.starting = bundle.get("starting").filter(|x| x.is_object()).cloned();
        v.retries.clear();
        v.usage_since = bundle.pointer("/usage/since").and_then(Value::as_f64);
        v.usage_models.clear();
        if let Some(models) = bundle.pointer("/usage/models").and_then(Value::as_object) {
            for (model, row) in models {
                let n = |k: &str| row.get(k).and_then(Value::as_u64).unwrap_or(0);
                v.usage_models.insert(model.clone(), LedgerRow {
                    requests: n("requests"),
                    input: n("input"),
                    cached: n("cached"),
                    output: n("output"),
                    reasoning: n("reasoning"),
                });
            }
        }
        if let Some(row) = bundle.get("session") {
            let ses = session_of(row);
            if !ses.id.is_empty() { self.sessions.insert(ses.id.clone(), ses); }
        }
        self.bump();
    }

    /// An older page (`GET …/message?before=`) in front of what is loaded.
    pub fn prepend_history(&mut self, id: &str, page: &Value) {
        let Some(v) = self.view.as_mut().filter(|v| v.session_id == id) else { return };
        let older: Vec<Message> = page["messages"].as_array().map(|a| a.iter().map(message_of).collect()).unwrap_or_default();
        for m in older { v.insert(m); }
        v.more = page["more"].as_bool().unwrap_or(false);
        v.loading_older = false;
        for t in page["turns"].as_array().into_iter().flatten().map(turn_of) {
            if !v.turns.iter().any(|x| x.id == t.id) { v.turns.push(t); }
        }
        v.turns.sort_by_key(|t| t.start_seq);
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
        if let Some(v) = self.view.as_mut().filter(|v| Some(v.session_id.as_str()) == sid.as_deref()) {
            match ty {
                "turn_end" => v.turn_evidence.push((false, false)),
                "turn.recovered" => v.turn_evidence.push((true, false)),
                "session.error" => v.turn_evidence.push((true, true)),
                "session.status" if e.pointer("/data/status").and_then(Value::as_str) == Some("busy") => v.turn_evidence.push((false, false)),
                "turn.summary" => v.turn_evidence.clear(),
                // A live provider error goes once the turn continues or another message arrives.
                "step_start" | "message.added" => v.turn_evidence.retain(|(_, error)| !error),
                _ => {}
            }
        }
        if matches!(ty, "step_start" | "message.added") {
            if let Some(v) = self.view.as_mut().filter(|v| Some(v.session_id.as_str()) == sid.as_deref()) {
                v.live_error = None;
                v.retries.clear();
            }
        }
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
                    merge_inventory(&mut ses, &d, old);
                    ses.last_user = ses.last_user.max(old.last_user);
                }
                self.sessions.insert(ses.id.clone(), ses);
            }
            "session.attention" => {
                self.has_attention = true;
                let id = opt(&d, "id").or(sid.clone()).unwrap_or_default();
                if let Some(ses) = self.sessions.get_mut(&id) { ses.need = d.get("attention").and_then(need_of); }
            }
            "session.deleted" => {
                let gone = opt(&d, "id").or(sid.clone()).unwrap_or_default();
                self.sessions.remove(&gone);
                self.failed.remove(&gone);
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
                    if st == "busy" { self.failed.remove(sid); }
                    if let Some(ses) = self.sessions.get_mut(sid) { ses.status = st.clone(); }
                    let finished = d.get("turn_finished").and_then(Value::as_bool).unwrap_or(false);
                    if st == "busy" && !finished { self.running.insert(sid.clone()); }
                    else {
                        self.running.remove(sid); self.streaming.remove(sid);
                        if let Some(v) = self.view.as_mut().filter(|v| v.session_id == *sid) { v.retries.clear(); }
                    }
                }
            }
            "session.handoff_started" => {
                if let Some(ses) = sid.as_ref().and_then(|sid| self.sessions.get_mut(sid)) {
                    ses.handoff = Some(Handoff {
                        id: s(&d, "handoff_id"),
                        reason: s(&d, "reason"),
                        stopping: false,
                        started_at: d.get("started_at").and_then(Value::as_f64).unwrap_or(0.0),
                    });
                    ses.handing_off = true;
                }
            }
            "session.handoff_stopping" => {
                if let Some(ses) = sid.as_ref().and_then(|sid| self.sessions.get_mut(sid)) {
                    ses.mark_handoff_stopping(&s(&d, "handoff_id"), true);
                }
            }
            "session.handoff_stopped" => {
                if let Some(ses) = sid.as_ref().and_then(|sid| self.sessions.get_mut(sid)) {
                    ses.handoff_stopped(&s(&d, "handoff_id"), f(&d, "started_at"), f(&d, "stopped_at"));
                }
            }
            "session.handoff_removed" => {
                if let Some(ses) = sid.as_ref().and_then(|sid| self.sessions.get_mut(sid)) {
                    ses.handoff_removed(&s(&d, "handoff_id"));
                }
            }
            "session.handoff" | "session.handoff_failed" => {
                if let Some(ses) = sid.as_ref().and_then(|sid| self.sessions.get_mut(sid)) {
                    let hid = opt(&d, "handoff_id");
                    ses.clear_handoff(hid.as_deref());
                }
            }
            "session.directory_changed" | "session.notified" => {
                if let Some(v) = self.view.as_mut().filter(|v| Some(v.session_id.as_str()) == sid.as_deref()) { v.add_diag(e); }
            }
            "turn.recovered" => if let Some(sid) = &sid { self.running.remove(sid); self.streaming.remove(sid); },
            "session.rate_hold" => if let Some(sid) = &sid {
                if let Some(ses) = self.sessions.get_mut(sid) {
                    ses.rate_hold = if d.get("held").and_then(Value::as_bool).unwrap_or(false) {
                        Some(RateHold { until: d.get("until").and_then(Value::as_f64), model: s(&d, "model"), reason: s(&d, "reason") })
                    } else { None };
                }
            },
            "retry_scheduled" | "retry_started" | "retry_exhausted" => {
                if ty == "retry_scheduled" && d.get("discarded").and_then(Value::as_bool) == Some(true) {
                    if let Some(sid) = &sid { self.streaming.remove(sid); }
                }
                if let Some(v) = self.view.as_mut().filter(|v| Some(v.session_id.as_str()) == sid.as_deref()) {
                    v.retries.push(e.clone());
                }
            }
            "message.added" => {
                let m = message_of(&d);
                let owner = sid.clone().unwrap_or_default();
                // Notices (inbox/steer notices delivered mid-turn) are not a new prompt: Core's
                // `last_user_message_at` excludes them, and a child card's run start reads it.
                if m.role == "user" && m.notices.is_empty() { if let Some(ses) = self.sessions.get_mut(&owner) { ses.last_user = ses.last_user.max(m.created); } }
                if m.role == "assistant" {
                    self.streaming.remove(&owner);
                    // As in the TUI: a finished reply marks its root session unread, unless that root is
                    // the one being viewed (a child's reply belongs to its parent's row too).
                    if !owner.is_empty() {
                        let root = self.root_of(&owner).to_owned();
                        let viewed_root = self.selected().map(|id| self.root_of(id).to_owned());
                        if viewed_root.as_deref() != Some(root.as_str()) { self.unread.insert(root); }
                    }
                }
                if let Some(v) = self.view.as_mut().filter(|v| v.session_id == owner) { v.insert(m); }
            }
            "step_start" => if let Some(sid) = &sid { self.streaming.remove(sid); },
            "request_speed" => if let Some(sid) = &sid {
                let st = self.streaming.entry(sid.clone()).or_default();
                let rid = s(&d, "request_id");
                if st.speed_request.as_deref() != Some(rid.as_str()) {
                    st.speed_request = Some(rid);
                    st.speed = None;
                }
                st.speed = d.get("tokens_per_sec").and_then(Value::as_f64);
            },
            "text_delta" | "reasoning_delta" => {
                if let Some(v) = self.view.as_mut().filter(|v| Some(v.session_id.as_str()) == sid.as_deref()) {
                    if crate::retry_notices::running_discard(&v.retries).is_some() { v.retries.clear(); }
                }
                if let (Some(sid), Some(t)) = (&sid, d.get("text").and_then(Value::as_str)) {
                    let st = self.streaming.entry(sid.clone()).or_default();
                    if ty == "text_delta" { st.text.push_str(t) } else { st.reasoning.push_str(t) }
                }
            }
            "tool_call_started" => if let Some(sid) = &sid {
                if let Some(v) = self.view.as_mut().filter(|v| v.session_id == *sid) {
                    if crate::retry_notices::running_discard(&v.retries).is_some() { v.retries.clear(); }
                }
                let st = self.streaming.entry(sid.clone()).or_default();
                st.tools.push((s(&d, "id"), s(&d, "name"), String::new()));
            },
            "tool_args_delta" => if let Some(sid) = &sid {
                let st = self.streaming.entry(sid.clone()).or_default();
                let call = s(&d, "id");
                if let Some(t) = st.tools.iter_mut().find(|t| t.0 == call) { t.2.push_str(&s(&d, "delta")); }
            },
            "tool_start" => if let Some(cid) = d.pointer("/call/id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                let time = e.get("time").and_then(Value::as_f64);
                if let Some(v) = self.view.as_mut().filter(|v| Some(v.session_id.as_str()) == sid.as_deref()) {
                    let tr = v.live_tools.entry(cid.to_owned()).or_insert_with(|| ToolTrace { call_id: cid.to_owned(), ..ToolTrace::default() });
                    if tr.started.is_none() { tr.started = time; }
                }
            },
            "tool_end" => if let Some(cid) = d.pointer("/call/id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                let time = e.get("time").and_then(Value::as_f64);
                let is_error = d.pointer("/result/is_error").and_then(Value::as_bool).unwrap_or(false);
                if let Some(v) = self.view.as_mut().filter(|v| Some(v.session_id.as_str()) == sid.as_deref()) {
                    let tr = v.live_tools.entry(cid.to_owned()).or_insert_with(|| ToolTrace { call_id: cid.to_owned(), ..ToolTrace::default() });
                    tr.finished = time;
                    if is_error { tr.is_error = true; }
                }
            },
            "permission.asked" => {
                let a = approval_of(&d);
                if !a.call_id.is_empty() {
                    if let Some(v) = self.view.as_mut().filter(|v| Some(v.session_id.as_str()) == sid.as_deref()) {
                        v.approval_calls.insert(a.id.clone(), a.call_id.clone());
                    }
                }
                self.approvals.insert(a.id.clone(), a);
            }
            "permission.replied" => {
                let aid = s(&d, "id");
                if d.get("outcome").and_then(Value::as_str) == Some("denied") {
                    if let Some(v) = self.view.as_mut().filter(|v| Some(v.session_id.as_str()) == sid.as_deref()) {
                        if let Some(cid) = v.approval_calls.get(&aid).cloned() {
                            v.denied_calls.insert(cid);
                        }
                    }
                }
                self.approvals.remove(&aid);
            }
            "question.asked" => { let q = question_of(&d); self.questions.insert(q.id.clone(), q); }
            "question.replied" => { self.questions.remove(&s(&d, "id")); }
            "session.error" => {
                let owner = sid.clone().unwrap_or_default();
                if let Some(v) = self.view.as_mut().filter(|v| v.session_id == owner) { v.retries.push(e.clone()); }
                if d["kind"].as_str() != Some("interrupted") && !owner.is_empty() { self.failed.insert(owner.clone()); }
                if let Some(v) = self.view.as_mut().filter(|v| v.session_id == owner) { v.live_error = Some((s(&d, "kind"), s(&d, "message"))); }
            }
            "session.checks" => {
                let id = s(&d, "turn_id");
                let Some(turn) = self.view.as_mut().filter(|v| Some(v.session_id.as_str()) == sid.as_deref())
                    .and_then(|v| v.turns.iter_mut().find(|t| t.id == id)) else { return Applied::Applied };
                turn.code_changed = crate::status::code_changed(&d["checks"]);
            }
            "turn.summary" => {
                let t = turn_of(&d);
                let owner = sid.clone().unwrap_or_default();
                let Some(v) = self.view.as_mut().filter(|v| v.session_id == owner && !t.id.is_empty()) else { return Applied::Applied };
                v.live_error = None;
                v.live_tools.clear();
                if t.status != "running" {
                    if let Some(st) = self.streaming.get_mut(&owner) { st.speed = None; }
                }
                match v.turns.iter_mut().find(|x| x.id == t.id) {
                    Some(x) => *x = t,
                    None => { v.turns.push(t); v.turns.sort_by_key(|t| t.start_seq); }
                }
            }
            _ => return Applied::Applied,
        }
        if live { self.stream_version = self.stream_version.wrapping_add(1) } else { self.bump() }
        Applied::Applied
    }

    /// The newest session in the handoff chain starting at `id`, and how many continuations it is from `id`.
    pub fn continuation_head(&self, id: &str) -> Option<(&Session, usize)> {
        let mut head = self.sessions.get(id)?;
        let mut count = 0;
        for _ in 0..64 {
            let Some(next) = head.continued_to.as_deref().and_then(|next| self.sessions.get(next)) else { break; };
            head = next;
            count += 1;
        }
        Some((head, count))
    }

    fn children_index(&self) -> Rc<ChildIndex> {
        let len = self.sessions.len();
        if let Some((version, cached_len, index)) = self.children.borrow().as_ref()
            && *version == self.version && *cached_len == len
        {
            return index.clone();
        }
        let index = Rc::new(ChildIndex::build(&self.sessions));
        *self.children.borrow_mut() = Some((self.version, len, index.clone()));
        index
    }

    pub fn busy(&self, id: &str) -> bool {
        let index = self.children_index();
        self.busy_in(id, &index, &mut HashSet::new())
    }

    fn busy_in(&self, id: &str, index: &ChildIndex, seen: &mut HashSet<String>) -> bool {
        if !seen.insert(id.to_owned()) { return false; }
        self.running.contains(id) || self.sessions.get(id).is_some_and(|s| s.status == "busy")
            || index.children(id).iter().any(|c| self.busy_in(c, index, seen))
    }

    /// The sidebar's status word for a session from the evidence held: `Failed`, `Waiting for approval`, `Waiting for
    /// answer`, `Disconnected` (work seen running while Core is unreachable), `Waiting on child`, `Working` or `Finished`.
    pub fn work_status(&self, id: &str, offline: bool) -> &'static str {
        let direct = self.running.contains(id) || self.sessions.get(id).is_some_and(|s| s.status == "busy");
        if self.approvals.values().any(|a| a.session_id == id) { return "Waiting for approval"; }
        if self.questions.values().any(|q| q.session_id == id) { return "Waiting for answer"; }
        if self.is_failed(id) { return "Failed"; }
        if direct { return if offline { "Disconnected" } else { "Working" }; }
        if self.busy(id) { return if offline { "Disconnected" } else { "Waiting on child" }; }
        "Finished"
    }

    /// Direct children of `root` with their own children nested below, newest message first among siblings.
    pub fn subagent_rows(&self, root: &str, offline: bool) -> Vec<SubagentRow> {
        fn walk(m: &Model, id: &str, depth: usize, offline: bool, out: &mut Vec<SubagentRow>) {
            if depth > 6 { return; }
            let mut children = m.children_of(id);
            let at = |s: &Session| if s.last_user > 0.0 { s.last_user } else { s.created };
            children.sort_by(|a, b| at(b).total_cmp(&at(a)).then(a.id.cmp(&b.id)));
            for c in children {
                out.push(SubagentRow { id: c.id.clone(), depth, status: m.work_status(&c.id, offline) });
                walk(m, &c.id, depth + 1, offline, out);
            }
        }
        let mut out = Vec::new();
        walk(self, root, 0, offline, &mut out);
        out
    }

    pub fn waiting(&self, id: &str) -> bool {
        self.approvals.values().any(|a| a.session_id == id) || self.questions.values().any(|q| q.session_id == id) || self.saved_waiting.contains(id)
    }

    /// Sessions with work in flight (including input waits) lead their recency group in the sidebar.
    fn sidebar_working(&self, id: &str) -> bool {
        self.sessions.get(id).is_some_and(|s| s.status == "blocked")
            || matches!(self.work_status(id, false), "Working" | "Waiting for approval" | "Waiting for answer" | "Waiting on child")
    }

    /// Projects in the rail's saved order (hidden ones dropped).
    pub fn ordered_projects(&self) -> Vec<&Project> {
        let mut ps: Vec<&Project> = self.projects.values().filter(|p| p.status != "inactive").collect();
        ps.sort_by(|a, b| a.position.cmp(&b.position).then(a.created.total_cmp(&b.created)).then(a.id.cmp(&b.id)));
        ps
    }

    /// Root sessions of a project, most recent user message first (NSH's `sessionsByUserMessage`);
    /// archived ones only with `archived`, after the active ones.
    pub fn roots_of(&self, project: &str, archived: bool) -> Vec<&Session> {
        let mut ss: Vec<&Session> = self.sessions.values()
            .filter(|s| s.kind != "manager" && s.kind != "chat" && s.project_id == project && s.parent_id.is_none() && (archived || !s.archived))
            .collect();
        let at = |s: &Session| if s.last_user > 0.0 { s.last_user } else { s.created };
        ss.sort_by(|a, b| a.archived.cmp(&b.archived)
            .then(self.sidebar_working(&b.id).cmp(&self.sidebar_working(&a.id)))
            .then(at(b).total_cmp(&at(a))).then(a.id.cmp(&b.id)));
        ss
    }

    /// Manager episodes (the rail's General entry), newest first; archived ones only with `archived`.
    pub fn manager_roots(&self, archived: bool) -> Vec<&Session> {
        let mut ss: Vec<&Session> = self.sessions.values()
            .filter(|s| s.kind == "manager" && s.parent_id.is_none() && (archived || !s.archived))
            .collect();
        let at = |s: &Session| if s.last_user > 0.0 { s.last_user.max(s.updated) } else { s.updated.max(s.created) };
        ss.sort_by(|a, b| a.archived.cmp(&b.archived)
            .then(self.sidebar_working(&b.id).cmp(&self.sidebar_working(&a.id)))
            .then(at(b).total_cmp(&at(a))).then(a.id.cmp(&b.id)));
        ss
    }

    /// WhatsApp channel chats, newest last message first; superseded rollover sessions stay out.
    pub fn chat_roots(&self, archived: bool) -> Vec<&Session> {
        let mut ss: Vec<&Session> = self.sessions.values()
            .filter(|s| s.kind == "chat" && s.parent_id.is_none() && s.continued_to.is_none() && (archived || !s.archived))
            .collect();
        let at = |s: &Session| s.last_user.max(s.updated).max(s.created);
        ss.sort_by(|a, b| a.archived.cmp(&b.archived)
            .then(self.sidebar_working(&b.id).cmp(&self.sidebar_working(&a.id)))
            .then(at(b).total_cmp(&at(a))).then(a.id.cmp(&b.id)));
        ss
    }

    /// Merge `GET /api/session?kind=chat` into the model: chats are absent from the main snapshot.
    pub fn apply_chat_list(&mut self, rows: &[Value]) {
        let ids: HashSet<String> = rows.iter().filter_map(|row| row.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
        self.sessions.retain(|id, s| s.kind != "chat" || ids.contains(id));
        for row in rows {
            let mut session = session_of(row);
            if let Some(old) = self.sessions.get(&session.id) { merge_inventory(&mut session, row, old); }
            self.sessions.insert(session.id.clone(), session);
        }
        if let Some(sel) = self.selected().map(str::to_owned) {
            if !self.sessions.contains_key(&sel) { self.view = None; }
        }
        self.bump();
    }

    /// An archived Manager session is read-only: the composer is a note.
    pub fn is_archived_manager(&self, id: &str) -> bool {
        self.sessions.get(id).is_some_and(|s| s.kind == "manager" && s.archived)
    }

    /// Whether `id` is a Manager episode: Core rejects direct prompts to it.
    /// Whether the selected session's last turn was cut short, failed or recovered (the TUI's
    /// `last_turn_interrupted`): the newest live event wins, else the last turn's stored status.
    pub fn last_turn_interrupted(&self) -> bool {
        let Some(v) = self.view.as_ref().filter(|v| Some(v.session_id.as_str()) == self.selected()) else { return false };
        if let Some(&(cut_short, _)) = v.turn_evidence.last() { return cut_short; }
        if let Some(turn) = v.turns.last() {
            return match turn.status.as_str() {
                "completed" => false,
                "interrupted" | "failed" => true,
                _ => !self.busy(&v.session_id),
            };
        }
        v.messages.last().is_some_and(|m| m.role != "assistant")
    }

    pub fn is_manager(&self, id: &str) -> bool {
        self.sessions.get(id).is_some_and(|s| s.kind == "manager")
    }

    /// Whether `id` is a WhatsApp channel chat: Core refuses direct prompts and forks to it.
    pub fn is_chat(&self, id: &str) -> bool {
        self.sessions.get(id).is_some_and(|s| s.kind == "chat")
    }

    /// The quiet second-line name of a General session row: the General agent's name from
    /// `general_agent` and the agents list, else Manager as before; WhatsApp chats keep WhatsApp.
    pub fn general_agent_name(&self, ses: &Session) -> String {
        match ses.kind.as_str() {
            "manager" => self.general_agent_title(ses).unwrap_or_else(|| "Manager".to_owned()),
            "chat" => "WhatsApp".to_owned(),
            _ => "Agent".to_owned(),
        }
    }

    /// A row's title: Core's title, or the beginning of the last user message when Core titled the
    /// conversation with its agent's name and the row carries `last_user_message`.
    pub fn row_title(&self, ses: &Session, empty: &str) -> String {
        let title = if ses.title.trim().is_empty() { empty.to_owned() } else { ses.title.clone() };
        if title.trim() == self.general_agent_name(ses) {
            if let Some(words) = ses.last_user_message.as_deref().and_then(last_user_preview) {
                return words;
            }
        }
        title
    }

    pub fn children_of(&self, id: &str) -> Vec<&Session> {
        let index = self.children_index();
        index.children(id).iter().filter_map(|id| self.sessions.get(id)).collect()
    }

    /// Whether `id` is the viewed session or a descendant of it.
    pub fn in_tree(&self, id: &str, root: &str) -> bool {
        let mut current = id;
        for _ in 0..64 {
            if current == root { return true; }
            match self.sessions.get(current).and_then(|s| s.parent_id.as_deref()) {
                Some(parent) => current = parent,
                None => return false,
            }
        }
        false
    }

    /// A waiting approval or question in the session or anywhere below it.
    /// Waiting on the user: Core's word for a root, else the approvals and questions held here.
    pub fn attention(&self, id: &str) -> bool {
        let index = self.children_index();
        self.attention_in(id, &index, &mut HashSet::new())
    }

    fn attention_in(&self, id: &str, index: &ChildIndex, seen: &mut HashSet<String>) -> bool {
        if !seen.insert(id.to_owned()) { return false; }
        if let Some(root) = self.core_marks(id) { return root.need.as_ref().is_some_and(|n| n.state == NeedState::Waiting); }
        self.waiting(id) || index.children(id).iter().any(|c| self.attention_in(c, index, seen))
    }

    /// The row whose `attention` stands for this session's marks: a root, when Core sends it.
    fn core_marks(&self, id: &str) -> Option<&Session> {
        self.sessions.get(id).filter(|x| self.has_attention && x.parent_id.is_none() && x.kind != "manager")
    }

    pub fn is_failed(&self, id: &str) -> bool {
        match self.core_marks(id) {
            Some(x) => x.need.as_ref().is_some_and(|n| n.state == NeedState::Failed),
            None => self.failed.contains(id),
        }
    }

    pub fn is_unread(&self, id: &str) -> bool {
        match self.core_marks(id) {
            Some(x) => x.need.as_ref().is_some_and(|n| n.state == NeedState::Finished),
            None => self.unread.contains(id),
        }
    }

    /// The phone's Needs you: waiting, and with Core's attention also unseen failed and finished results.
    pub fn needs_you(&self, id: &str) -> bool {
        self.attention(id) || (self.core_marks(id).is_some() && (self.is_failed(id) || self.is_unread(id)))
    }

    /// "Needs me" in Core's order: waiting oldest first, then failed, finished and review, newest first.
    pub fn needs(&self) -> Vec<(&Session, &Need)> {
        let mut v: Vec<(&Session, &Need)> = self.sessions.values()
            .filter(|x| x.project_id.is_empty() || self.projects.contains_key(&x.project_id))
            .filter_map(|x| x.need.as_ref().map(|n| (x, n)))
            .collect();
        v.sort_by(|(a, x), (b, y)| (x.state as u8).cmp(&(y.state as u8))
            .then_with(|| if x.state == NeedState::Waiting { x.since.total_cmp(&y.since) } else { y.since.total_cmp(&x.since) })
            .then_with(|| a.id.cmp(&b.id)));
        v
    }

    pub fn automation_run_listed(&self, session: &Session, show_finished: bool) -> bool {
        session.launched_by != "automation" || show_finished || self.busy(&session.id) || self.attention(&session.id)
    }

    pub fn root_of<'a>(&'a self, id: &'a str) -> &'a str {
        let mut cur = id;
        for _ in 0..64 {
            match self.sessions.get(cur).and_then(|s| s.parent_id.as_deref()) {
                Some(p) if self.sessions.contains_key(p) => cur = p,
                _ => break,
            }
        }
        cur
    }

    /// The rail's counters over a project's root sessions: attention, finished (unread), running, idle.
    pub fn project_counts(&self, project: &str) -> [usize; 4] {
        let waiting: HashSet<&str> = self.approvals.values().map(|a| a.session_id.as_str())
            .chain(self.questions.values().map(|q| q.session_id.as_str()))
            .map(|id| self.root_of(id)).collect();
        let mut c = [0; 4];
        for s in self.sessions.values().filter(|s| s.project_id == project && s.parent_id.is_none() && !s.archived) {
            let i = if waiting.contains(s.id.as_str()) { 0 }
                else if self.running.contains(&s.id) || s.status == "busy" { 2 }
                else if self.is_unread(&s.id) { 1 }
                else { 3 };
            c[i] += 1;
        }
        c
    }

    /// The rail's counters over General's sessions (Manager episodes and WhatsApp chats):
    /// attention, finished (unread), running, idle. A WhatsApp chat never counts as needs you.
    pub fn general_counts(&self) -> [usize; 4] {
        let waiting: HashSet<&str> = self.approvals.values().map(|a| a.session_id.as_str())
            .chain(self.questions.values().map(|q| q.session_id.as_str()))
            .map(|id| self.root_of(id)).collect();
        let mut c = [0; 4];
        for s in self.sessions.values().filter(|s| matches!(s.kind.as_str(), "manager" | "chat") && s.parent_id.is_none() && !s.archived) {
            let chat = s.kind == "chat";
            let i = if !chat && waiting.contains(s.id.as_str()) { 0 }
                else if self.running.contains(&s.id) || s.status == "busy" { 2 }
                else if !chat && self.is_unread(&s.id) { 1 }
                else { 3 };
            c[i] += 1;
        }
        c
    }

    /// Running, or updated within the last hour (NSH's `projectActivity`).
    pub fn project_active(&self, project: &str, now: f64) -> bool {
        let mut latest = 0.0f64;
        for s in self.sessions.values().filter(|s| s.project_id == project) {
            if self.running.contains(&s.id) || s.status == "busy" { return true; }
            latest = latest.max(s.updated);
        }
        latest > 0.0 && now - latest < 3600.0
    }

    /// Rail marks: one letter per project, with a collision colour slot for names sharing that
    /// letter. Colours follow the projects' rail order within each collision group.
    pub fn project_marks(&self) -> HashMap<String, (String, Option<usize>)> {
        let ps = self.ordered_projects();
        let names: Vec<String> = ps.iter().map(|p| p.name.clone()).collect();
        let marks = rail_marks(&names);
        ps.into_iter().map(|p| p.id.clone()).zip(marks).collect()
    }
}

/// The number of rail collision colours (`theme::RAIL_COLLISION_SLOTS`).
pub(crate) const RAIL_COLLISION_COUNT: usize = 6;

/// One uppercase letter per project: the first alphanumeric character of its display name.
/// Punctuation and emoji are skipped; a name with no letter or digit shows `?`.
pub(crate) fn rail_letter(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .and_then(|c| c.to_uppercase().next())
        .unwrap_or('?')
        .to_string()
}

/// Rail letters in display order, each with a collision colour slot. A letter shared by two or
/// more projects gets a distinct palette slot in that group's rail order, cycling if needed; a
/// unique letter gets `None` and keeps the normal text colour.
pub(crate) fn rail_marks(names: &[String]) -> Vec<(String, Option<usize>)> {
    let letters: Vec<String> = names.iter().map(|name| rail_letter(name)).collect();
    let mut totals: HashMap<String, usize> = HashMap::new();
    for letter in &letters {
        *totals.entry(letter.clone()).or_default() += 1;
    }
    let mut seen: HashMap<String, usize> = HashMap::new();
    letters
        .into_iter()
        .map(|letter| {
            let slot = if totals.get(&letter).copied().unwrap_or(0) > 1 {
                let next = seen.entry(letter.clone()).or_insert(0);
                let slot = *next % RAIL_COLLISION_COUNT;
                *next += 1;
                Some(slot)
            } else {
                None
            };
            (letter, slot)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resumed_activity_clears_only_its_session_live_error() {
        for kind in ["step_start", "message.added"] {
            let mut m = Model::default();
            m.apply_snapshot(&snap());
            m.select(Some("s1".into()));
            m.apply(&json!({"type":"session.error", "session_id":"s1", "data":{"kind":"provider", "message":"ReadError"}}));
            m.apply(&json!({"type":"retry_started", "session_id":"s1", "data":{}}));
            m.apply(&json!({"type":kind, "session_id":"other", "data":{}}));
            assert!(m.view.as_ref().unwrap().live_error.is_some());
            m.apply(&json!({"type":kind, "session_id":"s1", "data":{}}));
            let v = m.view.as_ref().unwrap();
            assert!(v.live_error.is_none());
            assert!(v.retries.is_empty());
        }
    }

    #[test]
    fn running_shells_is_parsed_and_defaults_to_zero_when_missing() {
        assert_eq!(session_of(&json!({"id":"s1", "running_shells":2})).running_shells, 2);
        assert_eq!(session_of(&json!({"id":"s1"})).running_shells, 0);
        let mut m = Model::default();
        m.apply(&json!({"type":"session.created", "data":{"id":"s1", "running_shells":3}}));
        assert_eq!(m.sessions["s1"].running_shells, 3);
        m.apply(&json!({"type":"session.updated", "data":{"id":"s1", "running_shells":1, "revision":2}}));
        assert_eq!(m.sessions["s1"].running_shells, 1);
        m.apply(&json!({"type":"session.updated", "data":{"id":"s1", "revision":3}}));
        assert_eq!(m.sessions["s1"].running_shells, 0);
    }

    #[test]
    fn sparse_snapshot_preserves_derived_inventory_but_explicit_empty_replaces_it() {
        let mut m = Model::default();
        m.apply(&json!({"type":"session.updated", "data":{"id":"s1", "revision":1,
            "tools":["read"], "skills":[{"name":"pdf"}], "mcp":[{"server":"test"}], "disabled_tools":["read"]}}));
        m.apply_snapshot(&json!({"sessions":[{"id":"s1", "revision":1, "disabled_tools":"[\"read\"]"}]}));
        let s = &m.sessions["s1"];
        assert_eq!(s.tools, ["read"]);
        assert_eq!(s.skills[0].name, "pdf");
        assert_eq!(s.mcp[0].server, "test");
        assert_eq!(s.disabled_tools, ["read"]);
        m.apply(&json!({"type":"session.updated", "data":{"id":"s1", "revision":2,
            "tools":[], "skills":[], "mcp":[], "disabled_tools":[]}}));
        let s = &m.sessions["s1"];
        assert!(s.tools.is_empty() && s.skills.is_empty() && s.mcp.is_empty() && s.disabled_tools.is_empty());
    }

    #[test]
    fn manager_sessions_are_filtered_from_projects_and_listed_newest_first() {
        let mut m = Model::default();
        for (id, kind, project, user) in [("m1", "manager", Value::Null, 1.0), ("m2", "manager", Value::Null, 5.0), ("p", "", json!("p1"), 9.0)] {
            m.apply(&json!({"type":"session.created", "data":{"id": id, "kind": kind, "project_id": project, "last_user_message_at": user, "revision": 1}}));
        }
        let ids: Vec<&str> = m.manager_roots(false).iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["m2", "m1"]);
        assert!(m.is_manager("m1") && !m.is_manager("p"));
        assert!(m.roots_of("p1", false).iter().all(|s| s.kind != "manager"));
        assert!(m.ordered_projects().is_empty(), "General is never a project");
    }

    #[test]
    fn sidebar_order_puts_unfinished_sessions_before_newer_finished_and_keeps_archives_last() {
        let mut m = Model::default();
        for v in [
            json!({"id":"finished_new", "project_id":"p", "status":"idle", "last_user_message_at":30.0}),
            json!({"id":"waiting_old", "project_id":"p", "status":"idle", "last_user_message_at":10.0}),
            json!({"id":"blocked_old", "project_id":"p", "status":"blocked", "last_user_message_at":5.0}),
            json!({"id":"archived_working", "project_id":"p", "status":"busy", "archived":true, "last_user_message_at":100.0}),
            json!({"id":"manager_finished_new", "kind":"manager", "status":"idle", "last_user_message_at":30.0, "updated":40.0}),
            json!({"id":"manager_waiting_old", "kind":"manager", "status":"idle", "last_user_message_at":10.0, "updated":15.0}),
            json!({"id":"manager_working_new", "kind":"manager", "status":"busy", "last_user_message_at":10.0, "updated":20.0}),
        ] {
            let session = session_of(&v);
            m.sessions.insert(session.id.clone(), session);
        }
        m.questions.insert("q".into(), Question {
            id: "q".into(), session_id: "waiting_old".into(), call_id: String::new(), items: vec![],
        });
        m.questions.insert("manager_q".into(), Question {
            id: "manager_q".into(), session_id: "manager_waiting_old".into(), call_id: String::new(), items: vec![],
        });

        // These are the exact ordered session slices consumed by the sidebar; the timestamps deliberately
        // span date groups so recency grouping cannot lift a newer finished row above unfinished work.
        let project_ids: Vec<&str> = m.roots_of("p", true).iter().map(|s| s.id.as_str()).collect();
        assert_eq!(project_ids, ["waiting_old", "blocked_old", "finished_new", "archived_working"]);
        let manager_ids: Vec<&str> = m.manager_roots(false).iter().map(|s| s.id.as_str()).collect();
        assert_eq!(manager_ids, ["manager_working_new", "manager_waiting_old", "manager_finished_new"]);
    }

    #[test]
    fn image_parts_keep_inline_and_artifact_sources() {
        let p = part_of(&json!({"type":"image", "name":"diagram.png", "data_url":"data:image/png;base64,YQ==", "artifact":"a1", "mime":"image/png"}));
        match p {
            Part::Image { name, data_url, artifact, mime } => {
                assert_eq!(name, "diagram.png");
                assert_eq!(data_url.as_deref(), Some("data:image/png;base64,YQ=="));
                assert_eq!(artifact.as_deref(), Some("a1"));
                assert_eq!(mime.as_deref(), Some("image/png"));
            }
            _ => panic!("expected an image"),
        }
    }

    fn snap() -> Value {
        json!({
            "watermark": {"generation": "log_a", "head": 10},
            "projects": [{"id": "p1", "name": "nexus", "path": "/x", "position": 0}],
            "sessions": [{"id": "s1", "project_id": "p1", "title": "One", "archived": 0, "revision": 1, "status": "idle"}],
            "running": [], "approvals": [], "questions": []
        })
    }

    #[test]
    fn automation_filter_keeps_busy_and_waiting_trees_visible() {
        let mut m = Model::default();
        let root = session_of(&json!({"id":"a", "launched_by":"automation"}));
        assert!(!m.automation_run_listed(&root, false));
        assert!(m.automation_run_listed(&root, true));
        m.running.insert("a".into());
        assert!(m.automation_run_listed(&root, false));
        m.running.clear();
        let child = session_of(&json!({"id":"child", "parent_id":"a"}));
        m.sessions.insert(child.id.clone(), child);
        m.questions.insert("q".into(), Question { id:"q".into(), session_id:"child".into(), call_id: String::new(), items: vec![] });
        assert!(m.automation_run_listed(&root, false));
        assert!(m.automation_run_listed(&Session::default(), false));
    }

    #[test]
    fn descendant_question_survives_snapshot_and_reply_clears_attention() {
        let mut snapshot = snap();
        snapshot["sessions"] = json!([
            {"id":"s1", "project_id":"p1"},
            {"id":"child", "project_id":"p1", "parent_id":"s1"},
            {"id":"grandchild", "project_id":"p1", "parent_id":"child"},
            {"id":"other", "project_id":"p1"}
        ]);
        snapshot["questions"] = json!([{"id":"q", "session_id":"grandchild", "questions":[{"id":"one", "question":"Why?"}]}]);
        let mut m = Model::default();
        m.apply_snapshot(&snapshot);
        assert!(m.in_tree("grandchild", "s1"));
        assert!(m.in_tree("grandchild", "child"));
        assert!(!m.in_tree("grandchild", "other"));
        assert!(m.attention("s1"));
        m.apply(&json!({"id":11, "cursor":"log_a:11", "type":"question.replied", "session_id":"grandchild", "data":{"id":"q"}}));
        assert!(!m.attention("s1"));
        assert!(!m.waiting("grandchild"));
    }

    #[test]
    fn request_speed_tracks_the_latest_live_value_and_resets_for_a_new_request() {
        let mut m = Model::default();
        m.apply_snapshot(&snap());
        m.select(Some("s1".into()));
        let ev = |request_id: &str, tps: Option<f64>| json!({"id": null, "type": "request_speed", "session_id": "s1",
            "data": {"request_id": request_id, "tokens_per_sec": tps, "estimated": true}});
        m.apply(&ev("req_1", Some(84.4)));
        assert_eq!(m.streaming["s1"].speed, Some(84.4));
        m.apply(&ev("req_1", None));
        assert_eq!(m.streaming["s1"].speed, None);
        m.apply(&ev("req_1", Some(12.0)));
        assert_eq!(m.streaming["s1"].speed, Some(12.0));
        m.apply(&ev("req_2", Some(5.0)));
        assert_eq!(m.streaming["s1"].speed, Some(5.0));
        m.apply(&json!({"id": null, "type": "step_start", "session_id": "s1", "data": {}}));
        assert!(!m.streaming.contains_key("s1"));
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
    fn subagent_rows_nest_grandchildren_and_report_evidence_based_status() {
        let mut m = Model::default();
        for v in [json!({"id":"root"}), json!({"id":"a","parent_id":"root","updated":1}), json!({"id":"b","parent_id":"root","updated":2}),
                  json!({"id":"c","parent_id":"root","updated":3}), json!({"id":"g","parent_id":"a","updated":4})] {
            let ses = session_of(&v);
            m.sessions.insert(ses.id.clone(), ses);
        }
        m.sessions.get_mut("a").unwrap().status = "idle".into();
        m.sessions.get_mut("b").unwrap().status = "busy".into();
        m.running.insert("g".into());
        m.approvals.insert("ap".into(), approval_of(&json!({"id":"ap","session_id":"c"})));
        let rows = m.subagent_rows("root", false);
        let seen: Vec<_> = rows.iter().map(|r| (r.id.as_str(), r.depth, r.status)).collect();
        assert_eq!(seen, [("a", 0, "Waiting on child"), ("g", 1, "Working"), ("b", 0, "Working"), ("c", 0, "Waiting for approval")]);
        assert_eq!(rows.iter().filter(|r| r.active()).count(), 4);
        m.running.clear();
        m.sessions.get_mut("b").unwrap().status = "idle".into();
        m.approvals.clear();
        assert!(m.subagent_rows("root", false).iter().all(|r| r.status == "Finished" && !r.active()));
        m.sessions.get_mut("b").unwrap().status = "busy".into();
        assert_eq!(m.work_status("b", true), "Disconnected");
        m.failed.insert("a".into());
        assert_eq!(m.work_status("a", false), "Failed");
    }

    #[test]
    fn subagent_siblings_follow_latest_user_message_or_launch() {
        let mut m = Model::default();
        for v in [json!({"id":"root"}), json!({"id":"old","parent_id":"root","created":1,"last_user_message_at":10}),
                  json!({"id":"new","parent_id":"root","created":5}), json!({"id":"nested","parent_id":"old","created":20})] {
            let ses = session_of(&v);
            m.sessions.insert(ses.id.clone(), ses);
        }
        let ids = |m: &Model| m.subagent_rows("root", false).into_iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids(&m), ["old", "nested", "new"]);
        m.sessions.get_mut("new").unwrap().last_user = 11.0;
        assert_eq!(ids(&m), ["new", "old", "nested"]);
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

    #[test]
    fn notice_messages_do_not_move_a_sessions_last_user_prompt() {
        let mut m = Model::default();
        m.apply_snapshot(&snap());
        let add = |id: u64, created: f64, notices: Value| json!({
            "id": id, "cursor": format!("log_a:{id}"), "type": "message.added", "session_id": "s1",
            "data": {"id": format!("m{id}"), "session_id": "s1", "seq": id, "created": created, "role": "user",
                     "notices": notices, "parts": [{"type": "text", "text": "hi"}]}
        });
        m.apply(&add(11, 100.0, json!([])));
        assert_eq!(m.sessions["s1"].last_user, 100.0);
        m.apply(&add(12, 130.0, json!([{"kind": "notice"}])));
        assert_eq!(m.sessions["s1"].last_user, 100.0);
    }

    #[test]
    fn rail_letters_take_the_first_alphanumeric_grapheme() {
        assert_eq!(rail_letter("nexus"), "N");
        assert_eq!(rail_letter("  notes"), "N");
        assert_eq!(rail_letter("42 things"), "4");
        assert_eq!(rail_letter("🚀 lab"), "L");
        assert_eq!(rail_letter("éclair"), "É");
        assert_eq!(rail_letter("日本語"), "日");
        assert_eq!(rail_letter("🚀"), "?");
        assert_eq!(rail_letter(""), "?");
    }

    #[test]
    fn rail_marks_colour_only_collisions_in_rail_order() {
        let unique = rail_marks(&["nexus".to_owned(), "site".to_owned()]);
        assert_eq!(unique, vec![("N".to_owned(), None), ("S".to_owned(), None)]);

        let three = rail_marks(&[
            "nexus".to_owned(),
            "notes".to_owned(),
            "nova".to_owned(),
            "site".to_owned(),
        ]);
        assert_eq!(three[0], ("N".to_owned(), Some(0)));
        assert_eq!(three[1], ("N".to_owned(), Some(1)));
        assert_eq!(three[2], ("N".to_owned(), Some(2)));
        assert_eq!(three[3], ("S".to_owned(), None));

        // An unrelated project does not move an existing collision group's colours.
        let added = rail_marks(&[
            "nexus".to_owned(),
            "notes".to_owned(),
            "nova".to_owned(),
            "alpha".to_owned(),
            "site".to_owned(),
        ]);
        assert_eq!(&added[..3], &three[..3]);
        assert_eq!(added[3], ("A".to_owned(), None));
    }

    #[test]
    fn rail_collision_colours_cycle_past_the_palette() {
        let names: Vec<String> = (0..RAIL_COLLISION_COUNT + 1)
            .map(|i| format!("node{i}"))
            .collect();
        let marks = rail_marks(&names);
        for (i, (_, slot)) in marks.iter().enumerate() {
            assert_eq!(*slot, Some(i % RAIL_COLLISION_COUNT));
        }
    }
    fn scenario(name: &str) -> Value {
        serde_json::from_str(nexus_interface::scenarios::get(name).unwrap()).unwrap()
    }

    #[test]
    fn user_handoff_lifecycle_follows_events_and_rebuilds_from_session_json() {
        let running = scenario("compaction-running");
        let stopped = scenario("compaction-stopped");
        let mut m = Model::default();
        m.apply(&json!({"type":"session.created", "data": running["session_running"]}));
        let ses = &m.sessions["ses_compact"];
        assert_eq!(ses.user_handoff().unwrap().id, "hnd_compact_1");
        assert!(ses.handing_off && !ses.user_handoff().unwrap().stopping);
        assert!(ses.stopped_handoffs.is_empty());
        // Stopping and stopped events, then removed.
        for (id, kind, data) in [
            (21, "session.handoff_stopping", json!({"handoff_id":"hnd_compact_1"})),
            (22, "session.handoff_stopped", json!({"handoff_id":"hnd_compact_1", "started_at":120.0, "stopped_at":121.0})),
        ] {
            m.apply(&json!({"id": id, "type": kind, "session_id":"ses_compact", "data": data}));
            if kind == "session.handoff_stopping" {
                let h = m.sessions["ses_compact"].user_handoff().unwrap();
                assert!(h.stopping && m.sessions["ses_compact"].handing_off);
            }
        }
        let ses = &m.sessions["ses_compact"];
        assert!(ses.handoff.is_none() && !ses.handing_off, "stopped clears the active handoff");
        assert_eq!(ses.stopped_handoffs, [StoppedHandoff { id: "hnd_compact_1".into(), started_at: 120.0, stopped_at: 121.0 }]);
        assert_eq!(ses.stopped_handoffs[0].id, stopped["session_stopped"]["stopped_handoffs"][0]["id"].as_str().unwrap());
        m.apply(&json!({"id": 23, "type": "session.handoff_removed", "session_id":"ses_compact", "data": {"handoff_id":"hnd_compact_1"}}));
        assert!(m.sessions["ses_compact"].stopped_handoffs.is_empty());
        // Reopening (session JSON in /open) rebuilds exactly the stopped entry.
        let mut m = Model::default();
        m.select(Some("ses_compact".into()));
        m.sessions.insert("ses_compact".into(), session_of(&stopped["session_stopped"]));
        m.apply_history("ses_compact", &json!({"session": stopped["session_stopped"], "messages": stopped["messages"], "turns": []}));
        assert_eq!(m.sessions["ses_compact"].stopped_handoffs.len(), 1);
        // A snapshot rebuilds the stopped entry too.
        m.apply_snapshot(&json!({
            "watermark": {"generation":"g", "head":1},
            "sessions": [stopped["session_stopped"]], "projects": [], "approvals": [], "questions": []
        }));
        assert_eq!(m.sessions["ses_compact"].stopped_handoffs[0].id, "hnd_compact_1");
        m.apply_snapshot(&json!({
            "watermark": {"generation":"g", "head":2},
            "sessions": [running["session_stopping"]], "projects": [], "approvals": [], "questions": []
        }));
        assert!(m.sessions["ses_compact"].user_handoff().unwrap().stopping);
    }

    #[test]
    fn completion_wins_the_stop_race_and_automatic_handoff_has_no_controls() {
        let running = scenario("compaction-running");
        let mut m = Model::default();
        m.apply(&json!({"type":"session.created", "data": running["session_running"]}));
        m.apply(&json!({"id": 30, "type":"session.handoff", "session_id":"ses_compact",
            "data":{"handoff_id":"hnd_compact_1", "reason":"user", "to":"ses_next"}}));
        let ses = &m.sessions["ses_compact"];
        assert!(ses.handoff.is_none() && !ses.handing_off && ses.stopped_handoffs.is_empty(), "completed shows no stopped entry");
        // Automatic compaction: active but not user-controllable, and no stopped entry on completion.
        let mut m = Model::default();
        m.apply(&json!({"type":"session.created", "data": running["session_auto"]}));
        assert!(m.sessions["ses_compact"].handing_off);
        assert!(m.sessions["ses_compact"].user_handoff().is_none());
        m.apply(&json!({"id": 31, "type":"session.handoff_failed", "session_id":"ses_compact",
            "data":{"handoff_id":"hnd_compact_auto", "reason":"auto", "error":"x"}}));
        let ses = &m.sessions["ses_compact"];
        assert!(ses.handoff.is_none() && !ses.handing_off && ses.stopped_handoffs.is_empty());
        // Older Core: handing_off without handoff fields still shows the active handoff, with no id to act on.
        let legacy = session_of(&json!({"id":"s", "handing_off": true}));
        assert!(legacy.handing_off && legacy.handoff.is_some());
        assert!(legacy.user_handoff().is_none());
        let old_event = session_of(&json!({"id":"s"}));
        let mut m = Model::default();
        m.sessions.insert("s".into(), old_event);
        m.apply(&json!({"id": 32, "type":"session.handoff_started", "session_id":"s", "data":{}}));
        assert!(m.sessions["s"].handing_off && m.sessions["s"].user_handoff().is_none());
    }

    #[test]
    fn stale_handoff_events_and_actions_do_not_clear_a_newer_run() {
        let running = scenario("compaction-running");
        let mut m = Model::default();
        m.apply(&json!({"type":"session.created", "data": running["session_running"]}));
        // The first run stops; a second run starts while the first stop event is still in flight.
        m.apply(&json!({"id": 40, "type":"session.handoff_stopped", "session_id":"ses_compact",
            "data":{"handoff_id":"hnd_compact_1", "started_at":120.0, "stopped_at":121.0}}));
        m.apply(&json!({"id": 41, "type":"session.handoff_started", "session_id":"ses_compact",
            "data":{"handoff_id":"hnd_compact_2", "reason":"user", "started_at":140.0}}));
        assert_eq!(m.sessions["ses_compact"].user_handoff().unwrap().id, "hnd_compact_2");
        // A late completion for the first run does not clear the second.
        m.apply(&json!({"id": 42, "type":"session.handoff", "session_id":"ses_compact",
            "data":{"handoff_id":"hnd_compact_1", "reason":"user", "to":"ses_old"}}));
        assert_eq!(m.sessions["ses_compact"].user_handoff().unwrap().id, "hnd_compact_2");
        // A stale stop event only adds the old entry; the active second run survives.
        m.apply(&json!({"id": 43, "type":"session.handoff_stopped", "session_id":"ses_compact",
            "data":{"handoff_id":"hnd_old", "started_at":100.0, "stopped_at":101.0}}));
        let ses = &m.sessions["ses_compact"];
        assert_eq!(ses.user_handoff().unwrap().id, "hnd_compact_2");
        assert_eq!(ses.stopped_handoffs.len(), 2, "oldest first: {:#?}", ses.stopped_handoffs);
        assert_eq!(ses.stopped_handoffs[0].id, "hnd_old");
        // The local action guard rejects a stale id.
        assert!(!m.sessions.get_mut("ses_compact").unwrap().mark_handoff_stopping("hnd_compact_1", true));
        assert!(!m.sessions["ses_compact"].user_handoff().unwrap().stopping);
    }

    #[test]
    fn handoff_controls_in_one_session_leave_another_session_alone() {
        let running = scenario("compaction-running");
        let mut other = running["session_running"].clone();
        other["id"] = json!("ses_other");
        other["handoff"] = json!({"id":"hnd_other", "reason":"user", "status":"running", "started_at":120.0});
        let mut m = Model::default();
        m.apply_snapshot(&json!({
            "watermark": {"generation":"g", "head": 1}, "projects": [], "approvals": [], "questions": [],
            "sessions": [running["session_running"], other], "running": []
        }));
        let compact = m.sessions.get_mut("ses_compact").unwrap();
        assert!(compact.mark_handoff_stopping("hnd_compact_1", true));
        assert!(!compact.mark_handoff_stopping("hnd_other", true), "another session's id is rejected");
        compact.handoff_stopped("hnd_compact_1", 120.0, 121.0);
        compact.handoff_removed("hnd_compact_1");
        let ses = &m.sessions["ses_other"];
        assert_eq!(ses.user_handoff().unwrap().id, "hnd_other", "the other session's run is untouched");
        assert!(!ses.user_handoff().unwrap().stopping, "the other session keeps running");
        assert!(ses.stopped_handoffs.is_empty());
    }

    #[test]
    fn discarded_retry_clears_streamed_state_and_keeps_the_notice() {
        let mut m = Model::default();
        m.apply_snapshot(&snap());
        m.select(Some("s1".into()));
        m.apply(&json!({"type":"text_delta","session_id":"s1","data":{"text":"partial"}}));
        m.apply(&json!({"type":"reasoning_delta","session_id":"s1","data":{"text":"thinking"}}));
        m.apply(&json!({"type":"tool_call_started","session_id":"s1","data":{"id":"c1","name":"read"}}));
        m.apply(&json!({"type":"tool_args_delta","session_id":"s1","data":{"id":"c1","delta":"{}"}}));
        assert_eq!(m.streaming["s1"].text, "partial");
        assert_eq!(m.streaming["s1"].reasoning, "thinking");
        assert_eq!(m.streaming["s1"].tools.len(), 1);
        m.apply(&json!({"id":40,"time":2.0,"type":"retry_scheduled","session_id":"s1",
            "data":{"attempt":2,"max_attempts":3,"delay":1.5,"phase":"retry_response","discarded":true,"reason":"broken"}}));
        assert!(!m.streaming.contains_key("s1"), "discarded streamed text, reasoning and tool call");
        let v = m.view.as_ref().unwrap();
        let notice = crate::retry_notices::notices(&v.turns, &v.retries).pop().unwrap();
        assert!(notice.text.starts_with("The response broke off. It was discarded and the request is being sent again."), "{}", notice.text);
        assert!(notice.text.contains("provider retry 2/3 in 1.5s"), "{}", notice.text);
        m.apply(&json!({"type":"retry_started","session_id":"s1","data":{"attempt":2}}));
        m.apply(&json!({"type":"text_delta","session_id":"s1","data":{"text":"fresh"}}));
        assert_eq!(m.streaming["s1"].text, "fresh");
        assert_eq!(m.streaming["s1"].reasoning, "");
        assert!(m.streaming["s1"].tools.is_empty());
    }

    #[test]
    fn retry_without_discarded_keeps_streamed_state() {
        let mut m = Model::default();
        m.apply_snapshot(&snap());
        m.select(Some("s1".into()));
        m.apply(&json!({"type":"text_delta","session_id":"s1","data":{"text":"keep"}}));
        m.apply(&json!({"type":"reasoning_delta","session_id":"s1","data":{"text":"thought"}}));
        m.apply(&json!({"type":"tool_call_started","session_id":"s1","data":{"id":"c1","name":"read"}}));
        m.apply(&json!({"type":"retry_scheduled","session_id":"s1","data":{"attempt":2,"max_attempts":3,"delay":1.5,"phase":"retry_response"}}));
        assert_eq!(m.streaming["s1"].text, "keep");
        assert_eq!(m.streaming["s1"].reasoning, "thought");
        assert_eq!(m.streaming["s1"].tools.len(), 1);
    }

    #[test]
    fn general_counts_include_manager_and_chat_roots_and_name_each_agent() {
        let mut m = Model::default();
        m.apply_snapshot(&json!({
            "watermark": {"generation":"g", "head": 1}, "projects": [], "approvals": [], "questions": [], "running": [],
            "sessions": [
                {"id":"m1","project_id":null,"kind":"manager","title":"Manager one","status":"idle","created":1.0,"updated":1.0},
                {"id":"m2","project_id":null,"kind":"manager","title":"Manager old","status":"idle","archived":true,"created":1.0,"updated":1.0}
            ]
        }));
        m.apply_chat_list(&[
            json!({"id":"c1","project_id":null,"kind":"chat","title":"Asha","status":"busy","created":2.0,"updated":2.0}),
            json!({"id":"c2","project_id":null,"kind":"chat","title":"Old chat","status":"idle","archived":true,"created":1.0,"updated":1.0}),
        ]);
        assert_eq!(m.general_counts(), [0, 0, 1, 1], "archived roots are left out; chat busy counts running");
        assert_eq!(m.general_agent_name(&m.sessions["m1"]), "Manager");
        assert_eq!(m.general_agent_name(&m.sessions["c1"]), "WhatsApp");
    }
}
