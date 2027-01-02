//! The timeline as NSH builds it (`buildStableRows` and `groupActivities` in nexus-nsh/src/ui/timeline.tsx):
//! user bands, assistant text, runs of tool calls and thoughts folded into one activity row, and a footer
//! closing each finished turn. Pure: no UI, so it is tested here.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::fmt;
use crate::model::{ImagePart, Message, Model, Part, Turn, View};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ToolState { Running, Waiting, Denied, Done, Error }

#[derive(Clone, Debug)]
pub struct ToolItem {
    pub key: String,
    pub id: String,
    pub name: String,
    pub args: String,
    pub state: ToolState,
    pub output: Option<String>,
    pub diff: Option<String>,
    pub media: Vec<ImagePart>,
    pub sidechain: Option<Value>,
    pub duration: Option<f64>,
    pub fork_id: Option<String>,
    /// Still arriving on the stream (not a stored message yet).
    pub live: bool,
}

#[derive(Clone, Debug)]
pub struct Thought {
    pub key: String,
    pub text: String,
    pub running: bool,
}

#[derive(Clone, Debug)]
pub enum Item {
    Tool(ToolItem),
    Thought(Thought),
}

impl Item {
    pub fn key(&self) -> &str { match self { Item::Tool(t) => &t.key, Item::Thought(t) => &t.key } }
    fn live(&self) -> bool { match self { Item::Tool(t) => t.live, Item::Thought(t) => t.running } }
}

#[derive(Clone, Copy, Debug, PartialEq, Hash)]
pub enum Tone { Error, Warning, Info }

#[derive(Clone, Copy, Debug, PartialEq, Hash)]
pub enum ChildState { Running, Waiting, Done, Failed, Idle }

#[derive(Clone, Debug, PartialEq)]
pub struct InlineSegment {
    pub text: String,
    pub label: Option<String>,
    /// A collapsed paste: `label` is its bracketed marker and `text` the full content.
    pub paste: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SubagentNotice {
    pub session_id: String,
    pub agent: String,
    pub title: String,
    pub model: String,
    pub duration: String,
    pub state: String,
    pub known: bool,
}

/// The control a compaction timeline entry offers. The handoff id is captured when drawn.
#[derive(Clone, Debug, PartialEq)]
pub enum CompactionAction {
    Stop { session_id: String, handoff_id: String, stopping: bool },
    Remove { session_id: String, handoff_id: String },
}

#[derive(Clone, Debug)]
pub enum Row {
    /// A user message. `turn` is its turn's fold key; `folded` carries the folded row's summary.
    /// `chat` holds a parsed WhatsApp channel message; `text` remains the raw stored text.
    User { key: String, text: String, inline: Vec<InlineSegment>, images: Vec<ImagePart>, meta: String, turn: String, folded: Option<String>, chat: Option<crate::whatsapp::Chat>, input: Option<crate::general_input::Input> },
    /// A locally sent message Core has not confirmed yet: drawn like a user row, dimmed, with `note`.
    Pending { key: String, text: String, inline: Vec<InlineSegment>, images: Vec<ImagePart>, note: String },
    Notice { key: String, text: String, subagent: Option<SubagentNotice> },
    /// A divider before the first message carried from the previous session by a handoff.
    Divider { key: String, text: String },
    Text { key: String, text: String, live: bool },
    Thought(Thought),
    Activity { key: String, items: Vec<Item>, running: bool, waiting: bool, live: bool, summary: String, diff: Option<(usize, usize)>, denied: usize, failed: usize },
    /// A sub agent the turn started or messaged (`session`, `message_session`).
    Child { key: String, child: Option<String>, agent: String, title: String, state: ChildState, background: bool, stale: bool, provider: Option<String>, meta: String, outcome: String },
    /// A continued session's first user message: the handoff summary it starts from.
    Handoff { key: String, from: String, summary: String, time: String, origin: Option<String>, omitted: Option<String> },
    /// A diagnostic: a turn's error, a recovery, a live provider error.
    Diag { key: String, text: String, tone: Tone },
    Footer { key: String, text: String, details: Vec<String>, copy: String, copy_all: String },
    /// A handoff summary is being written, or a stopped user compaction entry; `action` carries the handoff id.
    Compacting { key: String, text: String, action: Option<CompactionAction> },
    /// Older messages exist before the first loaded one.
    Older { key: String, loading: bool },
}

/// The row a local, unconfirmed send shows in its session's timeline.
pub fn pending_row(p: &crate::compose::PendingMessage) -> Row {
    Row::Pending {
        key: p.key.clone(), text: p.text.clone(), inline: p.inline.clone(),
        images: p.images.clone(), note: crate::compose::SENDING_NOTE.to_owned(),
    }
}

impl Row {
    pub fn key(&self) -> &str {
        match self {
            Row::User { key, .. } | Row::Notice { key, .. } => key,
            Row::Text { key, .. } | Row::Activity { key, .. } | Row::Footer { key, .. } | Row::Child { key, .. }
            | Row::Diag { key, .. } | Row::Older { key, .. } | Row::Compacting { key, .. } | Row::Pending { key, .. }
            | Row::Divider { key, .. } => key,
            Row::Handoff { key, .. } => key,
            Row::Thought(t) => &t.key,
        }
    }
    /// Changes with the live stream, not only with the model's version.
    pub fn live(&self) -> bool {
        match self {
            Row::Text { live, .. } | Row::Activity { live, .. } => *live,
            Row::Thought(t) => t.running,
            _ => false,
        }
    }
}

pub fn error_text(kind: &str, message: &str) -> String {
    // Core words a full disk for the user already.
    if kind == "disk_full" && !message.is_empty() { return message.to_owned(); }
    let k = if kind.is_empty() { "error" } else { kind };
    if message.is_empty() { return k.to_owned(); }
    if message.to_lowercase().contains(&k.to_lowercase()) { return capitalise(message); }
    format!("{k}: {message}")
}

fn is_notice(text: &str) -> bool {
    ["[Nexus notice", "[Nexus recovery", "[Notification", "→ Background Shell Done:"].iter().any(|p| text.starts_with(p))
}

/// `[Handoff from session ses_x]` and the summary after it (NSH's `handoffParts`).
pub fn handoff_parts(body: &str) -> (String, String) {
    const HEAD: &str = "[Handoff from session ";
    if let Some(rest) = body.strip_prefix(HEAD)
        && let Some((id, summary)) = rest.split_once(']')
    {
        return (id.chars().take(12).collect(), summary.trim_start().to_owned());
    }
    ("an earlier session".to_owned(), body.to_owned())
}

/// One turn's copy format, shared with the terminal client (NSH's `copyTurn`): the last assistant
/// reply, and the whole turn with its tool arguments and outputs fenced.
pub fn copy_turn(messages: &[Message]) -> (String, String) {
    use std::collections::HashMap as Map;
    let results: Map<&str, &str> = messages.iter().flat_map(|m| &m.parts).filter_map(|p| match p {
        Part::ToolResult { call_id, output, .. } => Some((call_id.as_str(), output.as_str())),
        _ => None,
    }).collect();
    let fence = |body: &str| {
        let mut run = 0usize;
        let mut longest = 0usize;
        for c in body.chars() {
            if c == '`' { run += 1; longest = longest.max(run); } else { run = 0; }
        }
        let marks = "`".repeat(3.max(longest + 1));
        format!("{marks}\n{body}\n{marks}")
    };
    let mut sections: Vec<String> = Vec::new();
    let mut copy = String::new();
    for m in messages {
        let body = m.parts.iter().filter_map(|p| match p { Part::Text { text, .. } => Some(text.as_str()), _ => None })
            .collect::<Vec<_>>().join("\n");
        if m.role == "user" {
            if !body.is_empty() { sections.push(format!("## User\n\n{body}")); }
        } else if m.role == "assistant" {
            if !body.is_empty() { copy = body; }
            let mut pending: Vec<&str> = Vec::new();
            for p in &m.parts {
                match p {
                    Part::Text { text, .. } if !text.is_empty() => pending.push(text),
                    Part::ToolCall { id, name, arguments } => {
                        if !pending.is_empty() {
                            sections.push(format!("## Assistant\n\n{}", pending.join("\n")));
                            pending.clear();
                        }
                        let name = if name.is_empty() { "tool" } else { name.as_str() };
                        let output = results.get(id.as_str()).copied().unwrap_or("");
                        sections.push(format!("## Tool: {name}\n\n### Arguments\n\n{}\n\n### Output\n\n{}", fence(arguments), fence(output)));
                    }
                    _ => {}
                }
            }
            if !pending.is_empty() { sections.push(format!("## Assistant\n\n{}", pending.join("\n"))); }
        }
    }
    (copy, sections.join("\n\n"))
}

const DECLINED: &str = "the user declined this tool call";

/// `[Image A]` synthetic label inserted immediately before an image part when no labelled chip is present.
fn is_image_placeholder(p: &Part, next: Option<&Part>, labelled: bool) -> bool {
    if labelled { return false; }
    let Part::Text { text, .. } = p else { return false };
    let Some(rest) = text.strip_prefix("[Image ") else { return false };
    let Some(letter) = rest.strip_suffix(']') else { return false };
    letter.len() == 1 && letter.chars().all(|c| c.is_ascii_uppercase()) && matches!(next, Some(Part::Image { .. }))
}

/// A user message's text, its collapsed pastes (with full text for opening), and inline segments
/// (plain text or labelled collapsed chips such as browser pins/regions).
fn user_parts(m: &Message) -> (String, Vec<InlineSegment>) {
    let labelled = m.parts.iter().any(|p| matches!(p, Part::Text { collapsed: true, label: Some(_), .. }));
    let mut text = String::new();
    let mut inline: Vec<InlineSegment> = Vec::new();
    for (i, p) in m.parts.iter().enumerate() {
        match p {
            Part::Text { text: t, collapsed: true, label: None } => {
                let marker = crate::compose::paste_label(t);
                text.push_str(&marker);
                inline.push(InlineSegment { text: t.clone(), label: Some(marker), paste: true });
            }
            Part::Text { text: t, collapsed: true, label: Some(lbl) } => {
                text.push('[');
                text.push_str(lbl);
                text.push(']');
                inline.push(InlineSegment { text: t.clone(), label: Some(lbl.clone()), paste: false });
            }
            Part::Text { text: t, .. } => {
                if is_image_placeholder(p, m.parts.get(i + 1), labelled) { continue; }
                text.push_str(t);
                inline.push(InlineSegment { text: t.clone(), label: None, paste: false });
            }
            _ => {}
        }
    }
    (text, inline)
}

fn user_text(m: &Message) -> String {
    user_parts(m).0
}

pub fn parse_subagent_notice(text: &str) -> Option<(String, String, String)> {
    let body = text.strip_prefix("[Notification: sub agent finished]")?;
    let line = body.lines().map(str::trim).find(|l| !l.is_empty())?;
    let rest = line.strip_prefix("Sub agent ")?;
    let (session_id, rest) = rest.split_once(" (")?;
    let (label, outcome) = rest.split_once(") ")?;
    let state = if outcome.starts_with("finished") {
        "finished"
    } else if outcome.starts_with("failed") {
        "failed"
    } else if outcome.starts_with("was interrupted by the user") {
        "interrupted"
    } else {
        return None;
    };
    let agent = label.strip_prefix("agent ").unwrap_or(label);
    Some((session_id.to_owned(), agent.to_owned(), state.to_owned()))
}

pub fn subagent_notice_of(model: &Model, m: &Message, text: &str) -> Option<SubagentNotice> {
    let meta = m.notices.iter().find(|n| n.get("kind").and_then(Value::as_str) == Some("subagent"));
    let parsed = if meta.is_some() { None } else { parse_subagent_notice(text) };
    if meta.is_none() && parsed.is_none() { return None; }
    let session_id = meta.and_then(|n| n.get("session_id").and_then(Value::as_str)).map(str::to_owned)
        .or_else(|| parsed.as_ref().map(|p| p.0.clone())).unwrap_or_default();
    let agent = meta.and_then(|n| n.get("agent").and_then(Value::as_str)).map(str::to_owned)
        .or_else(|| parsed.as_ref().map(|p| p.1.clone())).unwrap_or_default();
    let state = meta.and_then(|n| n.get("state").and_then(Value::as_str)).map(str::to_owned)
        .or_else(|| parsed.as_ref().map(|p| p.2.clone())).unwrap_or_default();
    let child = model.sessions.get(&session_id);
    let title = meta.and_then(|n| n.get("title").and_then(Value::as_str)).filter(|s| !s.is_empty()).map(str::to_owned)
        .or_else(|| child.map(|c| c.title.clone())).unwrap_or_default();
    let model_id = meta.and_then(|n| n.get("model").and_then(Value::as_str)).filter(|s| !s.is_empty()).map(str::to_owned)
        .or_else(|| child.map(|c| c.model.clone())).unwrap_or_default();
    let effort = meta.and_then(|n| n.get("effort").and_then(Value::as_str)).filter(|s| !s.is_empty()).map(str::to_owned)
        .or_else(|| child.map(|c| c.effort.clone())).unwrap_or_default();
    let model_ref = if !effort.is_empty() && effort != "default" && effort != "none" && !model_id.is_empty() {
        format!("{model_id}/{effort}")
    } else {
        model_id
    };
    let duration = meta.and_then(|n| n.get("duration").and_then(Value::as_f64))
        .or_else(|| child.map(|c| (c.updated - c.created).max(0.0)))
        .map(fmt::duration)
        .unwrap_or_default();
    Some(SubagentNotice { session_id, agent, title, model: model_ref, duration, state, known: child.is_some() })
}

/// Count nouns in first-seen order; edits count the files they touch.
pub fn activity_summary(items: &[Item]) -> String {
    let mut order: Vec<&str> = Vec::new();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut files: HashSet<String> = HashSet::new();
    for item in items {
        let noun = match item {
            Item::Thought(_) => "thought",
            Item::Tool(t) => match t.name.as_str() {
                "bash" => "command",
                "read" => "read",
                "edit" | "patch" | "write" => {
                    let v: Value = serde_json::from_str(&t.args).unwrap_or(Value::Null);
                    files.insert(v.get("path").and_then(Value::as_str).map_or_else(|| t.id.clone(), str::to_owned));
                    "edit"
                }
                "code" => "cell",
                "ask" => "question",
                "web_search" => "search",
                "web_fetch" | "firecrawl" => "page",
                "session" => "session",
                "fork" => "fork",
                _ => "tool",
            },
        };
        if !counts.contains_key(noun) { order.push(noun); }
        *counts.entry(noun).or_default() += 1;
    }
    if let Some(n) = counts.get_mut("edit") { *n = files.len().max(1); }
    order.iter().map(|noun| fmt::plural(counts[noun], noun)).collect::<Vec<_>>().join(", ")
}

/// One turn's footer facts, from its messages and summaries.
struct TurnMeta {
    models: Vec<String>,
    tools: usize,
    usage: Option<(u64, u64, u64, u64)>,
    unknown: bool,
    duration: f64,
    finished: Option<f64>,
    running: bool,
    effort: Option<String>,
    /// Aggregate output tokens per second over the turn's requests.
    speed: Option<f64>,
    /// The closed turns' errors and recoveries, from their summaries.
    diags: Vec<(String, String, Tone, Option<i64>)>,
    /// The status glyph a folded band shows.
    glyph: &'static str,
    /// The code changed after the newest recorded checks.
    code_changed: bool,
}

fn turn_meta(msgs: &[Message], starts: &[usize], n: usize, turns: &[Turn], busy: bool, name: &dyn Fn(&str) -> String) -> TurnMeta {
    let start = starts[n];
    let last = n + 1 == starts.len();
    let end = if last { msgs.len() } else { starts[n + 1] };
    let from = msgs[start].seq;
    let to = if last { i64::MAX } else { msgs[starts[n + 1]].seq };
    // Turns are sorted by start_seq; a binary search keeps building every footer linear instead of
    // scanning all turns once per user turn.
    let lo = turns.partition_point(|t| t.start_seq + 1 < from);
    let hi = turns.partition_point(|t| t.start_seq + 1 < to);
    let group = &turns[lo..hi];
    let mut models = Vec::new();
    let (mut input, mut cached, mut output, mut reasoning, mut known, mut unknown) = (0, 0, 0, 0, 0, false);
    let mut effort = None;
    let (mut speed_tokens, mut speed_time) = (0u64, 0.0f64);
    let window = &msgs[start..end];
    let mut end_time = window.last().map_or(msgs[start].created, |m| m.created);
    for t in group {
        if let Some(f) = t.finished { end_time = end_time.max(f); }
        for r in &t.requests {
            if !r.model.is_empty() {
                let m = name(&r.model);
                if !models.contains(&m) { models.push(m); }
            }
            if r.effort.is_some() { effort.clone_from(&r.effort); }
            match r.usage {
                Some(u) => {
                    known += 1; input += u.input; cached += u.cached; output += u.output; reasoning += u.reasoning;
                    if let Some(tps) = r.output_tps.filter(|t| *t > 0.0).filter(|_| u.output > 0) {
                        speed_tokens += u.output;
                        speed_time += u.output as f64 / tps;
                    }
                }
                None if !r.running => unknown = true,
                None => {}
            }
            if !r.running { end_time = end_time.max(r.time); }
        }
    }
    let mut ids = HashSet::new();
    for m in window {
        for p in &m.parts { if let Part::ToolCall { id, .. } = p { ids.insert(id.as_str()); } }
    }
    TurnMeta {
        models,
        tools: ids.len(),
        usage: (known > 0).then_some((input, cached, output, reasoning)),
        unknown,
        duration: end_time - msgs[start].created,
        finished: group.last().and_then(|t| t.finished),
        code_changed: group.iter().rev().find_map(|t| t.code_changed).unwrap_or(false),
        running: busy && last,
        effort,
        speed: (speed_time > 0.0).then(|| speed_tokens as f64 / speed_time),
        diags: group.iter().filter(|t| t.status != "running").flat_map(|t| {
            let mut d = Vec::new();
            // The diagnostic sits before the next turn's first message, not at the end of the window.
            let anchor = turns.iter().find(|n| n.start_seq > t.start_seq).map(|n| n.start_seq);
            // Failures and interruptions are status, not permanent timeline rows: they go once the model continues.
            if let Some((k, m, status)) = t.error.as_ref().filter(|_| !busy && turns.last().is_some_and(|last| last.id == t.id)) {
                let mut text = error_text(k, m);
                if let Some(s) = status.filter(|s| !text.contains(&format!("HTTP {s}"))) { text += &format!(" (HTTP {s})"); }
                d.push((format!("error-{}", t.id), text, if k == "interrupted" { Tone::Warning } else { Tone::Error }, anchor));
            }
            d
        }).collect(),
        glyph: if busy && last { "◐" } else {
            match group.last() {
                Some(t) if t.error.as_ref().is_some_and(|e| e.0 != "interrupted") => "✕",
                Some(t) if t.error.is_some() || t.status == "interrupted" => "◌",
                _ => "✓",
            }
        },
    }
}

fn turn_details(m: &TurnMeta) -> Vec<String> {
    let mut details = vec!["Turn details".to_owned()];
    if let Some(effort) = m.effort.as_deref().filter(|e| !e.is_empty() && *e != "none" && *e != "default") {
        details.push(format!("Effort: {effort}"));
    }
    if let Some((input, cached, _, reasoning)) = m.usage {
        details.push(format!("Reasoning: {} tokens", fmt::count(reasoning)));
        if input > 0 {
            details.push(format!(
                "Cached input: {} tokens ({:.0}%)",
                fmt::count(cached),
                100.0 * cached as f64 / input as f64
            ));
        }
    }
    if m.unknown {
        details.push(if m.usage.is_some() { "Some usage unknown" } else { "Usage unknown" }.to_owned());
    }
    if let Some(speed) = m.speed {
        details.push(format!("Speed: {:.0} tok/s", speed));
    }
    if m.code_changed { details.push(crate::status::CODE_CHANGED.to_owned()); }
    details
}

fn footer_text(m: &TurnMeta, fallback_model: &str, time_format: &str) -> String {
    let mut seg: Vec<String> = Vec::new();
    if !m.models.is_empty() { seg.push(m.models.join(" → ")); }
    else if !fallback_model.is_empty() && fallback_model != "default" { seg.push(fallback_model.to_owned()); }
    seg.push(format!("{} tool{}", m.tools, if m.tools == 1 { "" } else { "s" }));
    if let Some((i, c, o, r)) = m.usage {
        seg.push(format!("{}i", fmt::count(i)));
        seg.push(format!("{}o", fmt::count(o)));
        seg.push(format!("{}r", fmt::count(r)));
        if i > 0 { seg.push(format!("{}%c", (100.0 * c as f64 / i as f64).round())); }
    } else if m.unknown {
        seg.push("usage unknown".into());
    }
    seg.push(fmt::duration(m.duration));
    if let Some(f) = m.finished { let c = fmt::clock_with(f, time_format); if !c.is_empty() { seg.push(c); } }
    seg.join(" · ")
}

/// The timeline rows of the open session, live stream included. `name` gives a model ref's display name;
/// `folded` holds the turn keys (`turn:<n>`) the user folded; `time_format` is `ui.time_format`.
pub fn build(model: &Model, v: &View, name_fn: &dyn Fn(&str) -> String, folded: &HashSet<String>, time_format: &str) -> Vec<Row> {
    build_at(model, v, name_fn, folded, time_format, fmt::now())
}

/// `build` with the wall clock (`now`) a working sub agent card counts up from, supplied by the caller so
/// a once-per-second redraw only changes the live cards and tests can step the clock.
pub fn build_at(model: &Model, v: &View, name_fn: &dyn Fn(&str) -> String, folded: &HashSet<String>, time_format: &str, now: f64) -> Vec<Row> {
    build_inner(model, v, name_fn, folded, time_format, now, true)
}

/// The rows of a timeline without the live reply still streaming in (see [`live_at`]). It changes
/// only when the stored view or an interaction does, not on every token delta.
pub fn settled_at(model: &Model, v: &View, name_fn: &dyn Fn(&str) -> String, folded: &HashSet<String>, time_format: &str, now: f64) -> Vec<Row> {
    build_inner(model, v, name_fn, folded, time_format, now, false)
}

/// The trailing rows of a reply still streaming in: reasoning, text, running tools and a live error.
pub fn live_at(model: &Model, v: &View) -> Vec<Row> {
    let sid = v.session_id.as_str();
    let waiting_calls: HashSet<&str> = model.approvals.values().filter_map(|a| (!a.call_id.is_empty()).then_some(a.call_id.as_str()))
        .chain(model.questions.values().filter_map(|q| (!q.call_id.is_empty()).then_some(q.call_id.as_str())))
        .collect();
    let mut flat: Vec<Row> = Vec::new();
    append_live(model, v, sid, &waiting_calls, &mut flat);
    flat
}

fn chat_day_of(created: f64) -> String {
    fmt::local_ymd(created).map_or_else(String::new, |(y, m, d)| format!("{y:04}-{m:02}-{d:02}"))
}

fn push_chat_day(flat: &mut Vec<Row>, last: &mut Option<String>, day: String) {
    if day.is_empty() || last.as_deref() == Some(day.as_str()) { return; }
    last.replace(day.clone());
    flat.push(Row::Divider { key: format!("chat-date:{day}"), text: day });
}

fn build_inner(model: &Model, v: &View, name_fn: &dyn Fn(&str) -> String, folded: &HashSet<String>, time_format: &str, now: f64, live: bool) -> Vec<Row> {
    let name = name_fn;
    let sid = v.session_id.as_str();
    let busy = model.busy(sid);
    let chat_session = model.sessions.get(sid).is_some_and(|s| s.kind == "chat");
    let manager_session = model.sessions.get(sid).is_some_and(|s| s.kind == "manager");
    let answer_name: Option<String> = if chat_session {
        Some(crate::whatsapp::answer_name().to_owned())
    } else {
        model.sessions.get(sid).and_then(|s| model.general_agent_title(s))
    };
    let mut chat_day: Option<String> = None;
    let mut chat_answer = false;
    let msgs = &v.messages;
    let mut results: HashMap<&str, (&str, bool, Option<&str>, &[ImagePart], Option<&Value>)> = HashMap::new();
    for m in msgs {
        for p in &m.parts {
            if let Part::ToolResult { call_id, output, is_error, diff, media, sidechain } = p {
                results.insert(call_id.as_str(), (output, *is_error, diff.as_deref(), media, sidechain.as_ref()));
            }
        }
    }
    let mut traces: HashMap<&str, &crate::model::ToolTrace> = HashMap::new();
    for t in &v.turns {
        for tr in &t.tools { traces.insert(tr.call_id.as_str(), tr); }
    }
    for (cid, tr) in &v.live_tools { traces.insert(cid.as_str(), tr); }
    let waiting_calls: HashSet<&str> = model.approvals.values().filter_map(|a| (!a.call_id.is_empty()).then_some(a.call_id.as_str()))
        .chain(model.questions.values().filter_map(|q| (!q.call_id.is_empty()).then_some(q.call_id.as_str())))
        .collect();
    // Turn starts: user messages that are not notices, handoffs or steers inside a turn.
    let mut starts = Vec::new();
    for (i, m) in msgs.iter().enumerate() {
        if m.role != "user" { continue; }
        let text = user_text(m);
        let d = m.delivery.as_deref();
        if is_notice(&text) || d == Some("handoff") || (d == Some("steer") && !starts.is_empty()) { continue; }
        starts.push(i);
    }
    let fallback = model.sessions.get(sid).map(|s| name(&s.model)).unwrap_or_default();
    let metas: Vec<TurnMeta> = (0..starts.len()).map(|n| turn_meta(msgs, &starts, n, &v.turns, busy, name)).collect();
    let start_set: HashSet<usize> = starts.iter().copied().collect();
    // The latest `message_session` call per child re-renders its card; earlier ones stay quiet.
    let mut followups: HashMap<String, &str> = HashMap::new();
    for m in msgs.iter().filter(|m| m.role == "assistant") {
        for p in &m.parts {
            if let Part::ToolCall { id, name, arguments } = p {
                if name == "message_session" {
                    if let Some(c) = serde_json::from_str::<Value>(arguments).ok().and_then(|a| a["session"].as_str().map(str::to_owned)) { followups.insert(c, id); }
                }
            }
        }
    }

    let mut flat: Vec<Row> = Vec::new();
    if v.more { flat.push(Row::Older { key: format!("older:{sid}"), loading: v.loading_older }); }
    let mut turn_at = 0usize;
    let mut emitted: HashSet<String> = HashSet::new();
    let mut turn_start = 0usize;
    let mut hide = false;
    let mut diags = v.diags.iter().peekable();
    // A running/stopping handoff and the stopped entries sit where their started time falls.
    struct CompactRow { time: f64, key: String, text: String, action: Option<CompactionAction> }
    let mut compact_rows: Vec<CompactRow> = Vec::new();
    if let Some(ses) = model.sessions.get(sid) {
        let legacy = ses.handing_off && ses.handoff.is_none();
        if legacy {
            compact_rows.push(CompactRow { time: 0.0, key: format!("compacting:{sid}"), text: "Compacting · a new session opens soon".to_owned(), action: None });
        }
        if let Some(h) = &ses.handoff {
            let user = h.reason == "user" && !h.id.is_empty();
            let (text, action) = if user {
                if h.stopping {
                    ("Stopping…".to_owned(), Some(CompactionAction::Stop { session_id: sid.to_owned(), handoff_id: h.id.clone(), stopping: true }))
                } else {
                    ("Compacting · a new session opens soon".to_owned(), Some(CompactionAction::Stop { session_id: sid.to_owned(), handoff_id: h.id.clone(), stopping: false }))
                }
            } else {
                ("Compacting · a new session opens soon".to_owned(), None)
            };
            compact_rows.push(CompactRow { time: h.started_at, key: format!("compacting:{sid}"), text, action });
        }
        for h in &ses.stopped_handoffs {
            compact_rows.push(CompactRow {
                time: h.started_at,
                key: format!("stopped-handoff:{sid}:{}", h.id),
                text: "Compaction stopped".to_owned(),
                action: Some(CompactionAction::Remove { session_id: sid.to_owned(), handoff_id: h.id.clone() }),
            });
        }
    }
    compact_rows.sort_by(|a, b| {
        let ta = if a.time > 0.0 { a.time } else { f64::INFINITY };
        let tb = if b.time > 0.0 { b.time } else { f64::INFINITY };
        ta.total_cmp(&tb)
    });
    let mut compact_at = 0usize;
    let emit_compact = |flat: &mut Vec<Row>, at: &mut usize| {
        let row = &compact_rows[*at];
        flat.push(Row::Compacting { key: row.key.clone(), text: row.text.clone(), action: row.action.clone() });
        *at += 1;
    };
    // With older messages not loaded, an older diagnostic belongs to the page above.
    if let (true, Some(first)) = (v.more, msgs.first()) {
        while diags.next_if(|d| d.time < first.created).is_some() {}
        while compact_at < compact_rows.len() && compact_rows[compact_at].time > 0.0 && compact_rows[compact_at].time < first.created {
            emit_compact(&mut flat, &mut compact_at);
        }
    }
    for (mi, msg) in msgs.iter().enumerate() {
        // Stored diagnostics and compaction entries sit where their time falls. A finished child's
        // diagnostic is redundant: its card already says finished or failed.
        loop {
            let next_compact = compact_rows.get(compact_at).filter(|r| r.time > 0.0).map(|r| r.time);
            let diag_due = diags.peek().is_some_and(|d| d.time < msg.created);
            let compact_due = next_compact.is_some_and(|t| t < msg.created);
            if !diag_due && !compact_due { break; }
            if compact_due && (!diag_due || next_compact.unwrap() <= diags.peek().unwrap().time) {
                emit_compact(&mut flat, &mut compact_at);
            } else {
                let d = diags.next().unwrap();
                if !hide && !is_child_finished_diag(&d.text) {
                    flat.push(Row::Diag { key: format!("ev-{}", d.id), text: d.text.clone(), tone: Tone::Info });
                }
            }
        }
        if msg.origin.as_deref() == Some("handoff_tail") {
            if let Some(n) = msg.notices.iter().find(|n| {
                n["kind"] == "handoff_tail"
                    && n["omitted"].as_str().map_or(true, str::is_empty)
                    && n["from"].as_str().is_some_and(|f| !f.is_empty())
            }) {
                let from = n["from"].as_str().unwrap_or("").to_owned();
                let text = if n["partial"].as_bool() == Some(true) {
                    crate::commands::ui_text("handoff.tail.steps", &[
                        ("from", from),
                        ("steps", n["steps"].as_u64().unwrap_or(0).to_string()),
                    ])
                } else {
                    crate::commands::ui_text("handoff.tail", &[
                        ("from", from),
                        ("turns", n["turns"].as_u64().unwrap_or(0).to_string()),
                    ])
                };
                flat.push(Row::Divider { key: format!("carried:{}", msg.id), text });
            }
        }
        match msg.role.as_str() {
            "user" => {
                let (text, inline) = user_parts(msg);
                if !chat_session && msg.delivery.as_deref() == Some("handoff") {
                    // A continued session opens with its handoff summary inside the turn around it.
                    let (from, summary) = handoff_parts(&text);
                    let time = fmt::clock_with(msg.created, time_format);
                    let origin = model.sessions.get(sid).and_then(|s| s.continued_from.clone());
                    let omitted = msg.notices.iter()
                        .find(|n| n["kind"] == "handoff_tail" && n["omitted"] == "oversized")
                        .map(|n| crate::commands::ui_text("handoff.omitted", &[
                            ("tokens", n["tokens"].as_u64().unwrap_or(0).to_string()),
                            ("limit", n["limit"].as_u64().unwrap_or(0).to_string()),
                        ]));
                    flat.push(Row::Handoff { key: msg.id.clone(), from, summary, time, origin, omitted });
                } else if !chat_session && is_notice(&text) {
                    if !hide {
                        if let Some(Part::Text { text, .. }) = msg.parts.iter().find(|p| matches!(p, Part::Text { .. })) {
                            let subagent = subagent_notice_of(model, msg, text);
                            flat.push(Row::Notice { key: msg.id.clone(), text: text.clone(), subagent });
                        }
                    }
                } else {
                    let steer = msg.delivery.as_deref() == Some("steer") && turn_at > 0;
                    let n = if steer { turn_at - 1 } else { turn_at };
                    if !steer && start_set.contains(&mi) { turn_at += 1; turn_start = mi; }
                    let turn = format!("turn:{n}");
                    if steer && hide { continue; }
                    let mut meta: Vec<String> = Vec::new();
                    if let Some(d) = msg.delivery.as_deref().filter(|d| *d == "steer" || *d == "queued") { meta.push(d.to_owned()); }
                    if let Some(o) = msg.origin.as_deref().filter(|o| *o != "user" && *o != "handoff_tail") { meta.push(format!("via {}", capitalise(o))); }
                    meta.push(format!("#{}", n + 1));
                    let c = fmt::clock_with(msg.created, time_format);
                    if !c.is_empty() { meta.push(c); }
                    hide = !steer && folded.contains(&turn);
                    let summary = hide.then(|| metas.get(n).map(|m| {
                        let mut s = Vec::new();
                        if m.tools > 0 { s.push(format!("{} tool{}", m.tools, if m.tools == 1 { "" } else { "s" })); }
                        s.push(fmt::duration(m.duration));
                        format!("{} · {}", s.join(" · "), m.glyph)
                    }).unwrap_or_default());
                    let images = msg.parts.iter().filter_map(|p| match p { Part::Image { name, data_url, artifact, mime } => Some(ImagePart { name: name.clone(), data_url: data_url.clone(), artifact: artifact.clone(), mime: mime.clone() }), _ => None }).collect();
                    let chat = chat_session.then(|| crate::whatsapp::Chat { parsed: crate::whatsapp::parse(&text) });
                    if answer_name.is_some() && !hide {
                        if chat_session {
                            let day = chat.as_ref().and_then(|c| c.parsed.as_ref()).and_then(|p| p.day()).map(str::to_owned)
                                .unwrap_or_else(|| chat_day_of(msg.created));
                            push_chat_day(&mut flat, &mut chat_day, day);
                        }
                        chat_answer = false;
                    }
                    let mut text = text;
                    let mut inline = inline;
                    let mut input = None;
                    if manager_session {
                        if let Some(parsed) = crate::general_input::parse(&text) {
                            text = parsed.text.clone();
                            inline = vec![InlineSegment { text: text.clone(), label: None, paste: false }];
                            input = Some(parsed);
                        }
                    }
                    flat.push(Row::User { key: msg.id.clone(), text, inline, images, meta: meta.join(" · "), turn, folded: summary, chat, input });
                }
            }
            "assistant" if !hide => {
                if answer_name.is_some() && msg.parts.iter().any(|p| !matches!(p, Part::Text { text, .. } if text.trim().is_empty())) {
                    if chat_session { push_chat_day(&mut flat, &mut chat_day, chat_day_of(msg.created)); }
                    if !chat_answer {
                        flat.push(Row::Divider { key: format!("chat-answer:{}", msg.id), text: answer_name.clone().unwrap_or_default() });
                        chat_answer = true;
                    }
                }
                for (i, p) in msg.parts.iter().enumerate() {
                    let key = format!("{}-{i}", msg.id);
                    match p {
                        Part::Text { text, .. } if !text.trim().is_empty() => flat.push(Row::Text { key, text: text.clone(), live: false }),
                        Part::Reasoning(text) => flat.push(Row::Thought(Thought { key, text: text.clone(), running: false })),
                        Part::ToolCall { id, name, arguments } if name == "session" || name == "message_session" => {
                            flat.push(child_row(model, sid, id, name, arguments, results.get(id.as_str()).map(|r| (r.0, r.1, r.2)), &followups, time_format, name_fn, now));
                        }
                        Part::ToolCall { id, name, arguments } => {
                            let res = results.get(id.as_str());
                            let tr = traces.get(id.as_str()).copied();
                            let is_denied = v.denied_calls.contains(id.as_str())
                                || res.is_some_and(|r| r.1 && r.0 == DECLINED);
                            let state = if waiting_calls.contains(id.as_str()) {
                                ToolState::Waiting
                            } else if is_denied {
                                ToolState::Denied
                            } else if res.is_some_and(|r| r.1) || tr.is_some_and(|t| t.is_error) {
                                ToolState::Error
                            } else if res.is_some() || tr.is_some_and(|t| t.finished.is_some()) || !busy {
                                ToolState::Done
                            } else {
                                ToolState::Running
                            };
                            let duration = tr.and_then(|t| {
                                let s = t.started?;
                                let e = t.finished?;
                                let d = (e - s).max(0.0);
                                (name == "bash" && d >= 1.0).then_some(d)
                            });
                            let fork_id = (name == "fork")
                                .then(|| model.sessions.values().find(|s| s.parent_id.as_deref() == Some(sid) && s.parent_call_id == *id).map(|s| s.id.clone()))
                                .flatten();
                            flat.push(Row::Activity { key: format!("tool:{id}"), items: vec![Item::Tool(ToolItem {
                                key: format!("tool:{id}"), id: id.clone(), name: name.clone(), args: arguments.clone(), state,
                                output: res.map(|r| r.0.to_owned()), diff: res.and_then(|r| r.2.map(str::to_owned)), media: res.map_or_else(Vec::new, |r| r.3.to_vec()),
                                sidechain: res.and_then(|r| r.4.cloned()), duration, fork_id, live: false,
                            })], running: false, waiting: false, live: false, summary: String::new(), diff: None, denied: 0, failed: 0 });
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        // A finished turn's diagnostics, then its footer, follow its last message.
        if turn_at > 0 && !hide {
            if let Some(next) = msgs.get(mi + 1) {
                for (key, text, tone, anchor) in &metas[turn_at - 1].diags {
                    if anchor.is_some_and(|a| next.seq >= a) && emitted.insert(key.clone()) {
                        flat.push(Row::Diag { key: key.clone(), text: text.clone(), tone: *tone });
                    }
                }
            }
        }
        let next_starts = msgs.get(mi + 1).is_none() || start_set.contains(&(mi + 1));
        if turn_at > 0 && next_starts && !hide {
            let meta = &metas[turn_at - 1];
            for (key, text, tone, _) in &meta.diags {
                if emitted.insert(key.clone()) { flat.push(Row::Diag { key: key.clone(), text: text.clone(), tone: *tone }); }
            }
            if !meta.running && !chat_session {
                let (copy, copy_all) = copy_turn(&msgs[turn_start..=mi]);
                flat.push(Row::Footer { key: format!("footer:{sid}:{turn_at}"), text: footer_text(meta, &fallback, time_format), details: turn_details(meta), copy, copy_all });
            }
        }
    }
    loop {
        let next_compact = compact_rows.get(compact_at).filter(|r| r.time > 0.0).map(|r| r.time);
        match diags.peek() {
            Some(d) if next_compact.is_none_or(|t| d.time < t) => {
                let d = diags.next().unwrap();
                if !hide && !is_child_finished_diag(&d.text) {
                    flat.push(Row::Diag { key: format!("ev-{}", d.id), text: d.text.clone(), tone: Tone::Info });
                }
            }
            _ => match next_compact {
                Some(_) => emit_compact(&mut flat, &mut compact_at),
                None => break,
            },
        }
    }
    for d in diags {
        if !hide && !is_child_finished_diag(&d.text) {
            flat.push(Row::Diag { key: format!("ev-{}", d.id), text: d.text.clone(), tone: Tone::Info });
        }
    }
    while compact_at < compact_rows.len() {
        emit_compact(&mut flat, &mut compact_at);
    }
    if live && !chat_answer && answer_name.is_some() && model.streaming.get(sid).is_some_and(|st|
        !st.reasoning.trim().is_empty() || !st.text.is_empty() || !st.tools.is_empty()) {
        if chat_session { push_chat_day(&mut flat, &mut chat_day, chat_day_of(now)); }
        flat.push(Row::Divider { key: format!("chat-answer-live:{sid}"), text: answer_name.unwrap_or_default() });
    }
    if live { append_live(model, v, sid, &waiting_calls, &mut flat); }
    group(flat, busy)
}

fn append_live(model: &Model, v: &View, sid: &str, waiting_calls: &HashSet<&str>, flat: &mut Vec<Row>) {
    if let Some(st) = model.streaming.get(sid) {
        if !st.reasoning.trim().is_empty() {
            // Reply text ends the thought, so the group above it folds before the message is stored.
            flat.push(Row::Thought(Thought { key: format!("stream-r:{sid}"), text: st.reasoning.clone(), running: st.text.is_empty() }));
        }
        if !st.text.is_empty() { flat.push(Row::Text { key: format!("stream-t:{sid}"), text: st.text.clone(), live: true }); }
        for (id, name, args) in &st.tools {
            let state = if waiting_calls.contains(id.as_str()) { ToolState::Waiting } else { ToolState::Running };
            flat.push(Row::Activity { key: format!("tool:{id}"), items: vec![Item::Tool(ToolItem {
                key: format!("tool:{id}"), id: id.clone(), name: name.clone(), args: args.clone(), state, output: None, diff: None, media: Vec::new(),
                sidechain: None, duration: None, fork_id: None, live: true,
            })], running: true, waiting: state == ToolState::Waiting, live: true, summary: String::new(), diff: None, denied: 0, failed: 0 });
        }
    }
    if let Some((k, m)) = &v.live_error {
        flat.push(Row::Diag { key: format!("live-error:{sid}"), text: error_text(k, m), tone: if k == "interrupted" { Tone::Warning } else { Tone::Error } });
    }
}

/// The stored `session.notified` diagnostic that repeats a child card's own finished/failed state.
fn is_child_finished_diag(text: &str) -> bool {
    text.starts_with("child finished: ")
}

/// Whether a `session` tool result is Core's `_child_report` failure string.
fn is_child_report_error(output: &str) -> bool {
    let first = fmt::first_line(output);
    first.starts_with("Sub agent ") && first.contains(") failed:")
}

/// A sub agent's card: who it is, what it was asked, and where it stands (NSH's child row).
fn child_row(
    model: &Model,
    sid: &str,
    call: &str,
    name: &str,
    args: &str,
    res: Option<(&str, bool, Option<&str>)>,
    followups: &HashMap<String, &str>,
    _time_format: &str,
    model_name: &dyn Fn(&str) -> String,
    now: f64,
) -> Row {
    let a: Value = serde_json::from_str(args).unwrap_or(Value::Null);
    let follow = name == "message_session";
    let base_id = if follow {
        a["session"].as_str().map(str::to_owned)
    } else {
        model.sessions.values().find(|s| s.parent_id.as_deref() == Some(sid) && s.parent_call_id == call).map(|s| s.id.clone())
    };
    let (child, continued) = base_id.as_deref()
        .and_then(|id| model.continuation_head(id))
        .map_or((None, 0), |(head, count)| (Some(head), count));
    let stale = base_id.as_ref().is_some_and(|id| {
        let latest = followups.get(id.as_str()).or_else(|| child.and_then(|c| followups.get(&c.id))).copied();
        match latest { Some(latest) => latest != call, None => follow }
    });
    let running = !stale && child.is_some_and(|c| model.busy(&c.id));
    let waiting = child.is_some_and(|c| model.attention(&c.id));
    let background = follow || a["wait"] == false || res.is_some_and(|r| r.0.starts_with("Started sub agent "));
    let done = res.filter(|r| !(background && running && !r.1));
    let report_failed = done.is_some_and(|r| r.1 || is_child_report_error(r.0));
    let child_failed = child.is_some_and(|c| model.failed.contains(&c.id) || c.status == "failed");
    let failed = report_failed || (!running && !waiting && child_failed);
    let state = if waiting && (done.is_none() || background) && !failed { ChildState::Waiting }
        else if running && done.is_none() { ChildState::Running }
        else if failed { ChildState::Failed }
        else if done.is_some() { ChildState::Done } else { ChildState::Idle };
    let title = if follow { String::new() } else { a["title"].as_str().map(str::to_owned).or_else(|| a["prompt"].as_str().map(|p| fmt::first_line(p).to_owned())).unwrap_or_default() };
    let title = if title.is_empty() { child.map(|c| c.title.clone()).unwrap_or_default() } else { title };
    let agent = if child.is_some_and(|c| c.agent == "fork") || a["agent"].as_str() == Some("fork") {
        "fork".to_owned()
    } else {
        child.map(|c| c.agent.clone()).or_else(|| a["agent"].as_str().map(str::to_owned)).unwrap_or_else(|| "child".into())
    };
    let mut meta = Vec::new();
    let mut provider = None;
    if let Some(c) = child {
        if !c.model.is_empty() && c.model != "default" {
            provider = c.model.split('/').next().filter(|p| !p.is_empty()).map(str::to_owned);
            let mut m = model_name(&c.model);
            if !c.effort.is_empty() && c.effort != "none" && c.effort != "default" {
                m = format!("{m}/{}", c.effort);
            }
            meta.push(m);
        }
        // Only the current or most recently finished run shows a duration; an earlier card for a
        // child that was continued stays quiet, and a zero-length run shows no `0.0s`. A run starts
        // at its latest prompt turn (Core's `run_started_at`), so a steer does not restart it;
        // older Core falls back to the latest user message or session creation. A fork's inherited
        // messages predate the session. A working run counts up to `now`; a finished one stays at
        // its final `updated`.
        let start = c.run_started.unwrap_or_else(|| c.created.max(c.last_user));
        if !stale && start > 0.0 {
            let end = if running { now } else { c.updated };
            let duration = (end - start).max(0.0);
            if duration >= 0.05 {
                meta.push(fmt::duration(duration));
            }
        }
        if continued > 0 {
            meta.push(crate::commands::ui_text("subagent.continued", &[("count", continued.to_string())]));
        }
    }
    let outcome = if state == ChildState::Failed {
        let detail = done.filter(|r| r.1 || is_child_report_error(r.0)).map(|r| {
            let line = fmt::first_line(r.0);
            let reason = line.split_once("failed:").map_or(line, |(_, rest)| rest).trim();
            fmt::preview(reason, 60)
        }).unwrap_or_default();
        if detail.is_empty() { "failed".to_owned() } else { format!("failed {detail}") }
    } else if state == ChildState::Waiting {
        "waiting for input".to_owned()
    } else {
        String::new()
    };
    Row::Child {
        key: format!("child:{call}"),
        child: child.map(|c| c.id.clone()),
        agent,
        title: fmt::preview(&title, 48),
        state,
        background: background && !follow,
        stale,
        provider,
        meta: meta.join(" · "),
        outcome,
    }
}

fn detail_lines_count(value: &str) -> usize {
    let mut n = value.split('\n').count();
    if value.ends_with('\n') && n > 0 { n -= 1; }
    n
}

/// Added and removed line counts for an edit/patch/write tool (shared by activity group totals and tool summaries).
pub fn diff_counts(name: &str, args: &str, diff: Option<&str>) -> Option<(usize, usize)> {
    if let Some(d) = diff {
        let (mut add, mut del) = (0, 0);
        for line in d.lines() {
            if line.starts_with('+') && !line.starts_with("+++") { add += 1; }
            else if line.starts_with('-') && !line.starts_with("---") { del += 1; }
        }
        return Some((add, del));
    }
    let v: Value = serde_json::from_str(args).ok()?;
    if let Some(lines) = v.get("lines").and_then(Value::as_array) {
        let mut add = 0;
        let mut del = 0;
        for r in lines {
            add += detail_lines_count(r.get("text").and_then(Value::as_str).unwrap_or_default());
            let (start, end) = (r.get("start").and_then(Value::as_i64).unwrap_or(0), r.get("end").and_then(Value::as_i64).unwrap_or(0));
            del += (end - start + 1).max(0) as usize;
        }
        return Some((add, del));
    }
    if let Some(patch) = v.get("patch").and_then(Value::as_str) {
        let (mut add, mut del) = (0, 0);
        for line in patch.lines() {
            if line.starts_with('+') && !line.starts_with("+++") { add += 1; }
            else if line.starts_with('-') && !line.starts_with("---") { del += 1; }
        }
        return Some((add, del));
    }
    if name == "write" {
        return Some((detail_lines_count(v.get("content").and_then(Value::as_str).unwrap_or_default()), 0));
    }
    let old = v.get("old_string").or_else(|| v.get("old")).and_then(Value::as_str).unwrap_or_default();
    let new = v.get("new_string").or_else(|| v.get("new")).and_then(Value::as_str).unwrap_or_default();
    if old.is_empty() && new.is_empty() { None } else { Some((detail_lines_count(new), detail_lines_count(old))) }
}

/// The last group of a busy timeline counts as running; once a live row other than a tool or
/// thought follows it, only its own members decide. `None` when the row stays as it is.
pub fn followed_tail(row: &Row) -> Option<Row> {
    let Row::Activity { items, running: true, .. } = row else { return None };
    let active = items.iter().any(|i| match i {
        Item::Thought(t) => t.running,
        Item::Tool(t) => t.state == ToolState::Running || t.state == ToolState::Waiting,
    });
    if active { return None; }
    let mut row = row.clone();
    if let Row::Activity { running, summary, items, .. } = &mut row {
        *running = false;
        *summary = activity_summary(items);
    }
    Some(row)
}

/// Runs of tool calls and thoughts become one activity row; a run of only thoughts stays as thought rows.
pub(crate) fn group(flat: Vec<Row>, busy: bool) -> Vec<Row> {
    let mut out = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    fn flush(items: &mut Vec<Item>, out: &mut Vec<Row>, running_tail: bool) {
        if items.is_empty() { return; }
        if items.iter().all(|i| matches!(i, Item::Thought(_))) {
            out.extend(items.drain(..).map(|i| match i { Item::Thought(t) => Row::Thought(t), Item::Tool(_) => unreachable!() }));
            return;
        }
        let waiting = items.iter().any(|i| matches!(i, Item::Tool(t) if t.state == ToolState::Waiting));
        let running = running_tail || items.iter().any(|i| match i {
            Item::Thought(t) => t.running,
            Item::Tool(t) => t.state == ToolState::Running || t.state == ToolState::Waiting,
        });
        let summary = if running { "Working".to_owned() } else { activity_summary(items) };
        let live = items.iter().any(Item::live);
        let denied = items.iter().filter(|i| matches!(i, Item::Tool(t) if t.state == ToolState::Denied)).count();
        let failed = items.iter().filter(|i| matches!(i, Item::Tool(t) if t.state == ToolState::Error)).count();
        let mut has_diff = false;
        let (mut add, mut del) = (0usize, 0usize);
        for item in items.iter() {
            if let Item::Tool(t) = item
                && matches!(t.name.as_str(), "edit" | "patch" | "write")
                && !matches!(t.state, ToolState::Error | ToolState::Denied)
                && let Some((a, d)) = diff_counts(&t.name, &t.args, t.diff.as_deref())
            {
                add += a;
                del += d;
                has_diff = true;
            }
        }
        let diff = has_diff.then_some((add, del));
        out.push(Row::Activity {
            key: format!("group:{}", items[0].key()),
            items: std::mem::take(items),
            running,
            waiting,
            live,
            summary,
            diff,
            denied,
            failed,
        });
    }
    for row in flat {
        match row {
            Row::Activity { items: mut it, .. } => items.append(&mut it),
            Row::Thought(t) => items.push(Item::Thought(t)),
            other => { flush(&mut items, &mut out, false); out.push(other); }
        }
    }
    flush(&mut items, &mut out, busy);
    out
}

pub fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// The label and icon name a tool row shows (NSH's `VERB` and `verbIcon`).
pub fn verb(name: &str) -> String {
    match name {
        "bash" => "Shell".into(),
        "read" => "Read".into(),
        "edit" | "patch" => "Edit".into(),
        "write" => "Write".into(),
        "code" => "Code".into(),
        "ask" => "Ask".into(),
        "web_search" => "Search".into(),
        "web_fetch" => "Fetch".into(),
        "firecrawl" => "Firecrawl".into(),
        "fork" => "Fork".into(),
        "browser_exec" => "Browser".into(),
        "browser_screenshot" => "Screenshot".into(),
        "mcp_call" => "MCP call".into(),
        "mcp_tool_search" => "MCP Tool Search".into(),
        other => other.split('_').filter(|w| !w.is_empty()).map(capitalise).collect::<Vec<_>>().join(" "),
    }
}

/// The argument a tool row shows in mono (NSH's `toolArg`).
pub fn tool_arg(name: &str, args: &str) -> String {
    let v: Value = serde_json::from_str(args).unwrap_or(Value::Null);
    if !v.is_object() { return String::new(); }
    let st = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    let first = |k: &str| fmt::preview(v.get(k).and_then(Value::as_str).unwrap_or_default().lines().next().unwrap_or_default(), 80);
    match name {
        "edit" | "write" | "read" => st("path"),
        "patch" => v.get("patch").and_then(Value::as_str).and_then(|p| {
            p.lines().find_map(|l| ["*** Update File: ", "*** Add File: ", "*** Delete File: "].iter().find_map(|h| l.strip_prefix(h)).map(str::to_owned))
        }).unwrap_or_default(),
        "bash" => first("command"),
        "code" => String::new(),
        "firecrawl" => [st("action"), st("url")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" "),
        "ask" => v.pointer("/questions/0/question").and_then(Value::as_str).unwrap_or_default().to_owned(),
        "fork" | "session" => { let t = first("title"); if t.is_empty() { first("prompt") } else { t } }
        "browser_exec" => fmt::preview(v.get("code").and_then(Value::as_str).unwrap_or_default().lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim(), 80),
        "browser_screenshot" => if v.get("full") == Some(&Value::Bool(true)) { "full page".into() } else { String::new() },
        _ => ["pattern", "path", "query", "url", "name"].iter().find_map(|k| v.get(*k).and_then(Value::as_str)).unwrap_or_default().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Model, Request, Turn, Usage};
    use serde_json::json;

    fn model_with(messages: Value, busy: bool) -> Model {
        let mut m = Model::default();
        m.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0}],
            "sessions": [{"id": "s", "project_id": "p", "title": "T", "status": if busy { "busy" } else { "idle" }, "model": "x/m"}],
            "running": [], "approvals": [], "questions": []
        }));
        m.select(Some("s".into()));
        m.apply_history("s", &json!({"messages": messages, "turns": []}));
        m
    }

    #[test]
    #[ignore]
    fn benchmark_200_messages() {
        let messages: Vec<Value> = (0..200).map(|i| json!({"id": format!("m{i}"), "seq": i + 1,
            "role": if i % 2 == 0 { "user" } else { "assistant" }, "created": i as f64,
            "parts": [{"type": "text", "text": "A representative message with some markdown."}]})).collect();
        let m = model_with(json!(messages), false);
        let v = m.view.as_ref().unwrap();
        let folded = HashSet::new();
        let start = std::time::Instant::now();
        for _ in 0..1000 { std::hint::black_box(build(&m, v, &|r| r.to_owned(), &folded, "24h")); }
        eprintln!("200 messages, 1000 builds: {:?}", start.elapsed());
    }

    fn call(id: &str, name: &str, args: Value) -> Value {
        json!({"type": "tool_call", "id": id, "name": name, "arguments": args.to_string()})
    }

    #[test]
    fn provider_error_is_status_until_a_later_turn_finishes() {
        let mut m = model_with(json!([
            {"id":"u", "seq":1, "role":"user", "created":1.0, "parts":[{"type":"text", "text":"hi"}]},
            {"id":"a", "seq":2, "role":"assistant", "created":2.0, "parts":[{"type":"text", "text":"done"}]}
        ]), false);
        let failed = Turn { id:"failed".into(), start_seq:0, status:"failed".into(), error:Some(("provider".into(), "ReadError".into(), None)), ..Turn::default() };
        m.view.as_mut().unwrap().turns.push(failed);
        let has_error = |m: &Model| build(m, m.view.as_ref().unwrap(), &|r| r.to_owned(), &HashSet::new(), "24h")
            .iter().any(|r| matches!(r, Row::Diag { text, .. } if text.contains("ReadError")));
        assert!(has_error(&m));
        m.view.as_mut().unwrap().turns.push(Turn { id:"completed".into(), start_seq:1, status:"completed".into(), ..Turn::default() });
        assert!(!has_error(&m));
        assert!(m.view.as_ref().unwrap().turns[0].error.is_some());

        // A newer turn is running and has no summary yet: the failures are not shown as current.
        let mut busy = model_with(json!([
            {"id":"u", "seq":1, "role":"user", "created":1.0, "parts":[{"type":"text", "text":"hi"}]},
            {"id":"a", "seq":2, "role":"assistant", "created":2.0, "parts":[{"type":"text", "text":"working"}]}
        ]), true);
        for (n, id) in ["one", "two"].into_iter().enumerate() {
            busy.view.as_mut().unwrap().turns.push(Turn { id: id.into(), start_seq: n as i64, status: "failed".into(), error: Some(("provider".into(), "codex: HTTP 429".into(), Some(429))), ..Turn::default() });
        }
        assert!(!has_error(&busy));
        let text = |m: &Model| build(m, m.view.as_ref().unwrap(), &|r| r.to_owned(), &HashSet::new(), "24h").iter()
            .filter_map(|r| match r { Row::Diag { text, .. } => Some(text.clone()), _ => None }).collect::<Vec<_>>();
        busy.sessions.get_mut("s").unwrap().status = "idle".into();
        assert_eq!(text(&busy), ["provider: codex: HTTP 429"], "one error row, no doubled HTTP status");
    }

    #[test]
    fn interrupted_turn_warning_goes_once_later_turns_exist() {
        let mut m = model_with(json!([
            {"id":"u0", "seq":100, "role":"user", "created":1.0, "parts":[{"type":"text", "text":"go"}]},
            {"id":"a118", "seq":118, "role":"assistant", "created":2.0, "parts":[{"type":"text", "text":"working"}]},
            {"id":"n119", "seq":119, "role":"user", "created":3.0, "parts":[{"type":"text", "text":"[Notification: sub agent finished] x"}]},
            {"id":"n120", "seq":120, "role":"user", "created":4.0, "parts":[{"type":"text", "text":"[Notification: sub agent finished] y"}]},
            {"id":"r121", "seq":121, "role":"user", "created":5.0, "parts":[{"type":"text", "text":"[Nexus recovery: interrupted turn] z"}]},
            {"id":"a122", "seq":122, "role":"assistant", "created":6.0, "parts":[{"type":"text", "text":"later answer"}]},
            {"id":"a131", "seq":131, "role":"assistant", "created":7.0, "parts":[{"type":"text", "text":"even later"}]}
        ]), false);
        let v = m.view.as_mut().unwrap();
        v.turns.push(Turn { id:"t1".into(), start_seq:100, status:"completed".into(), ..Turn::default() });
        v.turns.push(Turn { id:"t2".into(), start_seq:118, status:"interrupted".into(), recovered:true,
            error:Some(("interrupted".into(), "the daemon restarted while the turn was running".into(), None)), ..Turn::default() });
        v.turns.push(Turn { id:"t3".into(), start_seq:121, status:"completed".into(), ..Turn::default() });
        v.turns.push(Turn { id:"t4".into(), start_seq:130, status:"completed".into(), ..Turn::default() });
        let rows = build(&m, m.view.as_ref().unwrap(), &|r| r.to_owned(), &HashSet::new(), "24h");
        let diags: Vec<usize> = rows.iter().enumerate().filter(|(_, r)| matches!(r, Row::Diag { .. })).map(|(i, _)| i).collect();
        assert!(diags.is_empty(), "the model continued, so no warning: {diags:?}");
    }

    #[test]
    fn stored_diagnostics_sit_between_messages_by_time_and_use_nsh_wording() {
        let mut m = model_with(json!([
            {"id": "u1", "seq": 1, "role": "user", "created": 100.0, "parts": [{"type": "text", "text": "one"}]},
            {"id": "a1", "seq": 2, "role": "assistant", "created": 101.0, "parts": [{"type": "text", "text": "done"}]},
            {"id": "u2", "seq": 3, "role": "user", "created": 200.0, "parts": [{"type": "text", "text": "two"}]}
        ]), false);
        let name = |r: &str| r.to_owned();
        let events = [
            json!({"id": 7, "type": "session.directory_changed", "time": 150.0, "data": {"from": "/a", "to": "/b"}}),
            json!({"id": 9, "type": "session.notified", "time": 250.0, "data": {"from": "ses_child"}}),
            json!({"id": 8, "type": "session.error", "time": 160.0, "data": {}}),
        ];
        let v = m.view.as_mut().unwrap();
        for e in &events { v.add_diag(e); }
        v.add_diag(&events[0]); // a repeat is ignored
        assert_eq!(v.diags.len(), 2);
        let v = m.view.as_ref().unwrap();
        let rows = build(&m, v, &name, &HashSet::new(), "24h");
        let diags: Vec<(usize, String)> = rows.iter().enumerate().filter_map(|(i, r)| match r { Row::Diag { text, .. } => Some((i, text.clone())), _ => None }).collect();
        assert_eq!(diags.iter().map(|d| d.1.as_str()).collect::<Vec<_>>(), ["directory changed: /a → /b"]);
        let user_two = rows.iter().position(|r| matches!(r, Row::User { key, .. } if *key == "u2")).unwrap();
        assert!(diags[0].0 < user_two, "placed by time: {diags:?} / u2 at {user_two}");
        assert!(
            !rows.iter().any(|r| matches!(r, Row::Diag { text, .. } if text.starts_with("child finished: "))),
            "a child's finished state belongs on its card, not a diagnostic row"
        );
    }

    #[test]
    fn tools_and_thoughts_fold_into_one_activity_row_with_a_footer() {
        let mut m = model_with(json!([
            {"id": "u1", "seq": 1, "role": "user", "created": 100.0, "parts": [{"type": "text", "text": "hi"}]},
            {"id": "a1", "seq": 2, "role": "assistant", "created": 101.0, "parts": [
                {"type": "reasoning", "summary": "Look first"},
                call("c1", "bash", json!({"command": "ls"})),
                call("c2", "edit", json!({"path": "a.rs"})),
                call("c3", "edit", json!({"path": "a.rs"})),
            ]},
            {"id": "t1", "seq": 3, "role": "tool", "created": 102.0, "parts": [
                {"type": "tool_result", "call_id": "c1", "output": "ok"},
                {"type": "tool_result", "call_id": "c2", "output": "ok"},
                {"type": "tool_result", "call_id": "c3", "output": "ok"}]},
            {"id": "a2", "seq": 4, "role": "assistant", "created": 110.0, "parts": [{"type": "text", "text": "Done."}]},
        ]), false);
        m.view.as_mut().unwrap().turns = vec![Turn { id: "t".into(), status: "completed".into(), started: 100.0, finished: Some(112.0), start_seq: 0,
            requests: vec![Request { model: "x/m".into(), usage: Some(Usage { input: 2000, cached: 1000, output: 50, reasoning: 0 }), running: false, time: 112.0, status: "completed".into(), attempts: Vec::new(), ..Request::default() }],
            ..Turn::default() }];
        let v = m.view.as_ref().unwrap();
        let name = |r: &str| r.rsplit('/').next().unwrap().to_uppercase();
        let rows = build(&m, v, &name, &HashSet::new(), "24h");
        let kinds: Vec<&str> = rows.iter().map(|r| match r {
            Row::User { .. } => "user", Row::Activity { .. } => "activity", Row::Text { .. } => "text",
            Row::Footer { .. } => "footer", Row::Thought(_) => "thought", Row::Notice { .. } => "notice",
            Row::Child { .. } => "child", Row::Diag { .. } => "diag", Row::Older { .. } => "older",
            Row::Handoff { .. } => "handoff", Row::Compacting { .. } => "compacting",
            Row::Pending { .. } => "pending", Row::Divider { .. } => "divider",
        }).collect();
        // Folding the turn leaves only its band, with the turn's summary.
        let folded: HashSet<String> = ["turn:0".to_owned()].into();
        let rows_folded = build(&m, v, &name, &folded, "24h");
        assert_eq!(rows_folded.len(), 1);
        let Row::User { folded: Some(sum), .. } = &rows_folded[0] else { panic!() };
        assert_eq!(sum, "3 tools · 12s · ✓");
        assert_eq!(kinds, ["user", "activity", "text", "footer"]);
        let Row::Activity { summary, items, running, .. } = &rows[1] else { panic!() };
        assert_eq!(summary, "1 thought, 1 command, 1 edit");
        assert_eq!(items.len(), 4);
        assert!(!running);
        let Row::User { meta, .. } = &rows[0] else { panic!() };
        assert!(meta.starts_with("#1"));
        let Row::Footer { text, .. } = &rows[3] else { panic!() };
        assert!(text.starts_with("M · 3 tools · 2.0Ki · 50o · 0r · 50%c · 12s"), "{text}");
    }

    #[test]
    fn turn_details_aggregate_speed_and_keep_the_compact_footer_unchanged() {
        let mut m = model_with(json!([
            {"id": "u1", "seq": 1, "role": "user", "created": 100.0, "parts": [{"type": "text", "text": "hi"}]},
            {"id": "a1", "seq": 2, "role": "assistant", "created": 101.0, "parts": [{"type": "text", "text": "Done."}]}
        ]), false);
        m.view.as_mut().unwrap().turns = vec![Turn {
            id: "t".into(), status: "completed".into(), started: 100.0, finished: Some(112.0), start_seq: 0,
            requests: vec![
                Request { model: "x/m".into(), effort: Some("high".into()), usage: Some(Usage { input: 2000, cached: 1000, output: 100, reasoning: 10 }),
                    output_tps: Some(10.0), first_output_at: Some(101.0), running: false, time: 112.0, status: "completed".into(), attempts: Vec::new() },
                Request { model: "x/m".into(), usage: Some(Usage { input: 1000, cached: 500, output: 200, reasoning: 20 }),
                    output_tps: Some(20.0), running: false, time: 112.0, status: "completed".into(), attempts: Vec::new(), ..Request::default() },
                Request { model: "x/m".into(), usage: Some(Usage { input: 100, cached: 0, output: 500, reasoning: 0 }),
                    output_tps: None, running: false, time: 112.0, status: "completed".into(), attempts: Vec::new(), ..Request::default() },
            ],
            ..Turn::default()
        }];
        let v = m.view.as_ref().unwrap();
        let rows = build(&m, v, &|r: &str| r.to_owned(), &HashSet::new(), "24h");
        let Row::Footer { text, details, .. } = rows.iter().find(|r| matches!(r, Row::Footer { .. })).unwrap() else { panic!() };
        assert!(!text.contains("tok/s"), "the compact footer stays unchanged: {text}");
        assert_eq!(details, &[
            "Turn details".to_owned(),
            "Effort: high".to_owned(),
            "Reasoning: 30 tokens".to_owned(),
            "Cached input: 1.5K tokens (48%)".to_owned(),
            "Speed: 15 tok/s".to_owned(),
        ]);

        // With no request speed the Speed row is omitted.
        m.view.as_mut().unwrap().turns[0].requests.iter_mut().for_each(|r| r.output_tps = None);
        let rows = build(&m, m.view.as_ref().unwrap(), &|r: &str| r.to_owned(), &HashSet::new(), "24h");
        let Row::Footer { details, .. } = rows.iter().find(|r| matches!(r, Row::Footer { .. })).unwrap() else { panic!() };
        assert!(!details.iter().any(|d| d.starts_with("Speed")), "{details:?}");

    }

    #[test]
    fn a_running_turn_has_an_open_working_group_and_no_footer() {
        let m = model_with(json!([
            {"id": "u1", "seq": 1, "role": "user", "created": 100.0, "parts": [{"type": "text", "text": "hi"}]},
            {"id": "a1", "seq": 2, "role": "assistant", "created": 101.0, "parts": [call("c1", "read", json!({"path": "x"}))]},
        ]), true);
        let rows = build(&m, m.view.as_ref().unwrap(), &|r: &str| r.to_owned(), &HashSet::new(), "24h");
        assert_eq!(rows.len(), 2);
        let Row::Activity { summary, running, .. } = &rows[1] else { panic!() };
        assert!(running);
        assert_eq!(summary, "Working");
    }

    #[test]
    fn a_group_settles_as_soon_as_reply_text_streams_below_it() {
        let fresh = || model_with(json!([
            {"id": "u1", "seq": 1, "role": "user", "created": 100.0, "parts": [{"type": "text", "text": "hi"}]},
            {"id": "a1", "seq": 2, "role": "assistant", "created": 101.0, "parts": [call("c1", "read", json!({"path": "x"}))]},
            {"id": "t1", "seq": 3, "role": "tool", "created": 102.0, "parts": [{"type": "tool_result", "call_id": "c1", "output": "ok", "is_error": false}]},
        ]), true);
        let mut m = fresh();
        let name = |r: &str| r.to_owned();
        let first_group = |m: &Model| {
            let rows = build(m, m.view.as_ref().unwrap(), &name, &HashSet::new(), "24h");
            let Row::Activity { summary, running, .. } = &rows[1] else { panic!() };
            (summary.clone(), *running)
        };
        // The phone appends live text to cached settled rows instead of regrouping them.
        let phone_group = |m: &Model| {
            use crate::timeline_window::{Entry, with_live};
            let v = m.view.as_ref().unwrap();
            let entries = |rows: Vec<Row>| rows.into_iter().map(|r| Entry::new(r, 0.0, false)).collect::<Vec<_>>();
            let settled = std::rc::Rc::new(entries(settled_at(m, v, &name, &HashSet::new(), "24h", 0.0)));
            let all = with_live(settled, live_at(m, v), |_, _| 0.0, || entries(build(m, v, &name, &HashSet::new(), "24h")));
            let Row::Activity { summary, running, .. } = &*all[1].row else { panic!() };
            (summary.clone(), *running)
        };
        assert_eq!(phone_group(&m), ("Working".to_owned(), true));
        let mut plain = fresh();
        plain.apply(&json!({"id": null, "type": "text_delta", "session_id": "s", "data": {"text": "It worked"}}));
        assert_eq!(phone_group(&plain), ("1 read".to_owned(), false));

        m.apply(&json!({"id": null, "type": "reasoning_delta", "session_id": "s", "data": {"text": "thinking"}}));
        assert_eq!(first_group(&m), ("Working".to_owned(), true));
        m.apply(&json!({"id": null, "type": "text_delta", "session_id": "s", "data": {"text": "It worked"}}));
        assert_eq!(first_group(&m), ("1 read, 1 thought".to_owned(), false));
        assert_eq!(phone_group(&m), first_group(&m));
        m.apply(&json!({"id": null, "type": "tool_call_started", "session_id": "s", "data": {"id": "c2", "name": "bash"}}));
        assert!(!first_group(&m).1, "the next group does not reopen it");
    }

    #[test]
    fn a_handoff_message_is_a_card_inside_the_turn_not_a_user_band() {
        let m = model_with(json!([
            {"id": "u1", "seq": 1, "role": "user", "created": 100.0, "parts": [{"type": "text", "text": "continue"}]},
            {"id": "h1", "seq": 2, "role": "user", "delivery": "handoff", "created": 101.0,
             "parts": [{"type": "text", "text": "[Handoff from session ses_parent_123] # Summary\n\nDid the work."}]},
            {"id": "a1", "seq": 3, "role": "assistant", "created": 102.0, "parts": [{"type": "text", "text": "Hello"}]}
        ]), false);
        let v = m.view.as_ref().unwrap();
        let rows = build(&m, v, &|r: &str| r.to_owned(), &HashSet::new(), "24h");
        assert!(!rows.iter().any(|r| matches!(r, Row::User { key, .. } if *key == "h1")));
        let Row::Handoff { from, summary, .. } = rows.iter().find(|r| matches!(r, Row::Handoff { .. })).unwrap() else { panic!() };
        assert_eq!(from, "ses_parent_1");
        assert!(summary.starts_with("# Summary"), "{summary}");
        assert!(rows.iter().any(|r| matches!(r, Row::Footer { .. })));
    }

    #[test]
    fn a_handoff_tail_draws_the_divider_and_oversized_note() {
        let m = model_with(json!([
            {"id": "h1", "seq": 1, "role": "user", "delivery": "handoff", "created": 100.0,
             "notices": [{"kind": "handoff_tail", "from": "ses_old", "turns": 0, "omitted": "oversized", "tokens": 30000, "limit": 20000}],
             "parts": [{"type": "text", "text": "[Handoff from session ses_old] # Summary\n\nDid the work."}]},
            {"id": "h2", "seq": 2, "role": "assistant", "origin": "handoff_tail", "created": 101.0,
             "notices": [{"kind": "handoff_tail", "from": "ses_old", "turns": 1, "steps": 7, "partial": true}],
             "parts": [{"type": "text", "text": "old reply"}]},
            {"id": "h3", "seq": 3, "role": "user", "origin": "handoff_tail", "created": 102.0,
             "parts": [{"type": "text", "text": "old prompt"}]}
        ]), false);
        let v = m.view.as_ref().unwrap();
        let rows = build(&m, v, &|r: &str| r.to_owned(), &HashSet::new(), "24h");
        let Row::Handoff { omitted, .. } = rows.iter().find(|r| matches!(r, Row::Handoff { .. })).unwrap() else { panic!() };
        assert_eq!(omitted.as_deref(), Some("Recent turns not carried (too large: 30000 of 20000 tokens)"));
        let dividers: Vec<&str> = rows.iter().filter_map(|r| match r { Row::Divider { text, .. } => Some(text.as_str()), _ => None }).collect();
        assert_eq!(dividers, ["Carried from ses_old (last 7 steps)"]);
        let Row::User { meta, .. } = rows.iter().find(|r| matches!(r, Row::User { key, .. } if *key == "h3")).unwrap() else { panic!() };
        assert!(!meta.contains("Handoff_tail"), "{meta}");
    }

    #[test]
    fn a_handoff_in_progress_adds_the_compacting_row() {
        let mut m = model_with(json!([
            {"id": "u1", "seq": 1, "role": "user", "created": 100.0, "parts": [{"type": "text", "text": "go"}]}
        ]), true);
        m.sessions.get_mut("s").unwrap().handing_off = true;
        let rows = build(&m, m.view.as_ref().unwrap(), &|r: &str| r.to_owned(), &HashSet::new(), "24h");
        let Row::Compacting { text, .. } = rows.last().unwrap() else { panic!("{rows:?}") };
        assert_eq!(text, "Compacting · a new session opens soon");
    }

    #[test]
    fn copy_turn_writes_the_reply_and_the_whole_turn_with_fenced_tools() {
        let msgs = vec![
            Message { id: "u1".into(), seq: 1, role: "user".into(), origin: None, delivery: None, created: 1.0,
                parts: vec![Part::Text { text: "do it".into(), collapsed: false, label: None }], notices: Vec::new() },
            Message { id: "a1".into(), seq: 2, role: "assistant".into(), origin: None, delivery: None, created: 2.0,
                parts: vec![Part::Text { text: "the reply".into(), collapsed: false, label: None },
                    Part::ToolCall { id: "c1".into(), name: "bash".into(), arguments: "{\"command\":\"ls\"}".into() }], notices: Vec::new() },
            Message { id: "t1".into(), seq: 3, role: "tool".into(), origin: None, delivery: None, created: 3.0,
                parts: vec![Part::ToolResult { call_id: "c1".into(), output: "a.txt".into(), is_error: false, diff: None, media: Vec::new(), sidechain: None }], notices: Vec::new() },
        ];
        let (copy, all) = copy_turn(&msgs);
        assert_eq!(copy, "the reply");
        assert!(all.contains("## User\n\ndo it"), "{all}");
        assert!(all.contains("## Assistant\n\nthe reply"), "{all}");
        assert!(all.contains("## Tool: bash\n\n### Arguments\n\n```\n{\"command\":\"ls\"}\n```"), "{all}");
        assert!(all.contains("### Output\n\n```\na.txt\n```"), "{all}");
    }

    #[test]
    fn rail_marks_and_counts() {
        let mut m = Model::default();
        m.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "a", "name": "nexus", "created": 1.0}, {"id": "b", "name": "notes", "created": 2.0}, {"id": "c", "name": "no", "created": 3.0}],
            "sessions": [
                {"id": "s1", "project_id": "a", "status": "busy"},
                {"id": "s2", "project_id": "a", "status": "idle"},
                {"id": "s3", "project_id": "a", "status": "idle"},
                {"id": "k", "project_id": "a", "parent_id": "s3", "status": "idle"}],
            "running": [], "questions": [],
            "approvals": [{"id": "ap", "session_id": "k", "tool": "bash", "args": {}}]
        }));
        let l = m.project_marks();
        assert_eq!(l["a"], "NX");
        assert_eq!(l["b"], "NT");
        assert_eq!(l["c"], "NO");
        assert_ne!(l["a"], l["b"]);
        assert_eq!(m.project_counts("a"), [1, 0, 1, 1]);
    }
}

#[cfg(test)]
mod subagent_tests {
    use super::*;
    use crate::model::Model;
    use serde_json::json;

    #[test]
    fn child_row_covers_background_running_done_and_failed_states() {
        let mut m = Model::default();
        m.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0}],
            "sessions": [
                {"id": "s", "project_id": "p", "title": "Parent", "status": "idle", "model": "x/m"},
                {"id": "c_bg", "project_id": "p", "parent_id": "s", "parent_call_id": "call_bg", "title": "Background scan", "agent": "scout", "model": "codex/gpt-6.1-terra", "effort": "high", "status": "busy", "created": 100.0, "updated": 104.2},
                {"id": "c_fg", "project_id": "p", "parent_id": "s", "parent_call_id": "call_fg", "title": "Foreground run", "agent": "build", "model": "codex/gpt-6.1-terra", "status": "busy", "created": 100.0, "updated": 102.0},
                {"id": "c_done", "project_id": "p", "parent_id": "s", "parent_call_id": "call_done", "title": "Done task", "agent": "quick", "model": "codex/gpt-6.1-terra", "status": "idle", "created": 100.0, "updated": 103.5},
                {"id": "c_fail_429", "project_id": "p", "parent_id": "s", "parent_call_id": "call_fail_429", "title": "Rate limited", "agent": "build", "model": "codex/gpt-6.1-terra", "status": "idle", "created": 100.0, "updated": 101.2},
                {"id": "c_fail_status", "project_id": "p", "parent_id": "s", "parent_call_id": "call_fail_status", "title": "Status failed", "agent": "build", "model": "codex/gpt-6.1-terra", "status": "failed", "created": 100.0, "updated": 105.0}
            ],
            "running": [{"session_id": "c_bg"}, {"session_id": "c_fg"}],
            "approvals": [], "questions": []
        }));
        m.select(Some("s".into()));
        m.apply_history("s", &json!({
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 99.0, "parts": [{"type": "text", "text": "go"}]},
                {"id": "a1", "seq": 2, "role": "assistant", "created": 100.0, "parts": [
                    {"type": "tool_call", "id": "call_bg", "name": "session", "arguments": json!({"agent": "scout", "prompt": "Scan", "wait": false}).to_string()},
                    {"type": "tool_call", "id": "call_fg", "name": "session", "arguments": json!({"agent": "build", "prompt": "Build"}).to_string()},
                    {"type": "tool_call", "id": "call_done", "name": "session", "arguments": json!({"agent": "quick", "prompt": "Check"}).to_string()},
                    {"type": "tool_call", "id": "call_fail_429", "name": "session", "arguments": json!({"agent": "build", "prompt": "Fail"}).to_string()},
                    {"type": "tool_call", "id": "call_fail_status", "name": "session", "arguments": json!({"agent": "build", "prompt": "Fail status"}).to_string()}
                ]},
                {"id": "t1", "seq": 3, "role": "tool", "created": 104.0, "parts": [
                    {"type": "tool_result", "call_id": "call_bg", "output": "Started sub agent c_bg (agent scout).", "is_error": false},
                    {"type": "tool_result", "call_id": "call_done", "output": "Sub agent c_done (agent quick) finished.\n\nAll good.", "is_error": false},
                    {"type": "tool_result", "call_id": "call_fail_429", "output": "Sub agent c_fail_429 (agent build) failed: anthropic: HTTP 429.", "is_error": false},
                    {"type": "tool_result", "call_id": "call_fail_status", "output": "Started sub agent c_fail_status (agent build).", "is_error": false}
                ]}
            ],
            "turns": []
        }));

        let v = m.view.as_ref().unwrap();
        let name = |r: &str| r.rsplit('/').next().unwrap_or(r).to_owned();
        let rows = build_at(&m, v, &name, &HashSet::new(), "24h", 105.0);
        let children: Vec<_> = rows.iter().filter_map(|r| match r {
            Row::Child { key, state, background, meta, outcome, .. } => Some((key.as_str(), *state, *background, meta.as_str(), outcome.as_str())),
            _ => None,
        }).collect();

        assert_eq!(children.len(), 5);
        assert_eq!(children[0], ("child:call_bg", ChildState::Running, true, "gpt-6.1-terra/high · 5.0s", ""));
        assert_eq!(children[1], ("child:call_fg", ChildState::Running, false, "gpt-6.1-terra · 5.0s", ""));
        assert_eq!(children[2], ("child:call_done", ChildState::Done, false, "gpt-6.1-terra · 3.5s", ""));
        assert_eq!(children[3], ("child:call_fail_429", ChildState::Failed, false, "gpt-6.1-terra · 1.2s", "failed anthropic: HTTP 429."));
        assert_eq!(children[4], ("child:call_fail_status", ChildState::Failed, true, "gpt-6.1-terra · 5.0s", "failed"));
    }

    #[test]
    fn child_cards_show_a_duration_only_on_the_latest_run() {
        let mut m = Model::default();
        m.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0}],
            "sessions": [
                {"id": "s", "project_id": "p", "title": "Parent", "status": "idle", "model": "x/m"},
                {"id": "c", "project_id": "p", "parent_id": "s", "parent_call_id": "call_start", "title": "Resumed child", "agent": "build", "model": "codex/gpt-6.1-terra", "status": "idle", "created": 100.0, "updated": 130.0}
            ],
            "running": [], "approvals": [], "questions": []
        }));
        m.select(Some("s".into()));
        let finished = "Sub agent c (agent build) finished.\n\nDone.";
        m.apply_history("s", &json!({
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 99.0, "parts": [{"type": "text", "text": "go"}]},
                {"id": "a1", "seq": 2, "role": "assistant", "created": 100.0, "parts": [
                    {"type": "tool_call", "id": "call_start", "name": "session", "arguments": json!({"agent": "build", "prompt": "Resumed child"}).to_string()}
                ]},
                {"id": "t1", "seq": 3, "role": "tool", "created": 101.0, "parts": [
                    {"type": "tool_result", "call_id": "call_start", "output": finished, "is_error": false}
                ]},
                {"id": "a2", "seq": 4, "role": "assistant", "created": 110.0, "parts": [
                    {"type": "tool_call", "id": "call_msg1", "name": "message_session", "arguments": json!({"session": "c", "message": "keep going"}).to_string()}
                ]},
                {"id": "t2", "seq": 5, "role": "tool", "created": 111.0, "parts": [
                    {"type": "tool_result", "call_id": "call_msg1", "output": finished, "is_error": false}
                ]},
                {"id": "a3", "seq": 6, "role": "assistant", "created": 120.0, "parts": [
                    {"type": "tool_call", "id": "call_msg2", "name": "message_session", "arguments": json!({"session": "c", "message": "and again"}).to_string()}
                ]},
                {"id": "t3", "seq": 7, "role": "tool", "created": 121.0, "parts": [
                    {"type": "tool_result", "call_id": "call_msg2", "output": finished, "is_error": false}
                ]}
            ],
            "turns": []
        }));

        let v = m.view.as_ref().unwrap();
        let name = |r: &str| r.rsplit('/').next().unwrap_or(r).to_owned();
        let rows = build(&m, v, &name, &HashSet::new(), "24h");
        let children: Vec<_> = rows.iter().filter_map(|r| match r {
            Row::Child { key, meta, provider, .. } => Some((key.as_str(), meta.as_str(), provider.as_deref())),
            _ => None,
        }).collect();
        assert_eq!(children, [
            ("child:call_start", "gpt-6.1-terra", Some("codex")),
            ("child:call_msg1", "gpt-6.1-terra", Some("codex")),
            ("child:call_msg2", "gpt-6.1-terra · 30s", Some("codex")),
        ]);
        assert!(children.iter().all(|(_, meta, _)| !meta.contains("message")), "follow-up meta must not say message: {children:?}");
    }

    #[test]
    fn a_zero_length_child_run_shows_no_duration() {
        let mut m = Model::default();
        m.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0}],
            "sessions": [
                {"id": "s", "project_id": "p", "title": "Parent", "status": "idle", "model": "x/m"},
                {"id": "c", "project_id": "p", "parent_id": "s", "parent_call_id": "call_start", "title": "Quick child", "agent": "quick", "model": "codex/gpt-6.1-terra", "status": "idle", "created": 100.0, "updated": 100.0}
            ],
            "running": [], "approvals": [], "questions": []
        }));
        m.select(Some("s".into()));
        m.apply_history("s", &json!({
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 99.0, "parts": [{"type": "text", "text": "go"}]},
                {"id": "a1", "seq": 2, "role": "assistant", "created": 100.0, "parts": [
                    {"type": "tool_call", "id": "call_start", "name": "session", "arguments": json!({"agent": "quick", "prompt": "Quick child"}).to_string()}
                ]},
                {"id": "t1", "seq": 3, "role": "tool", "created": 101.0, "parts": [
                    {"type": "tool_result", "call_id": "call_start", "output": "Sub agent c (agent quick) finished.", "is_error": false}
                ]}
            ],
            "turns": []
        }));

        let v = m.view.as_ref().unwrap();
        let name = |r: &str| r.rsplit('/').next().unwrap_or(r).to_owned();
        let rows = build(&m, v, &name, &HashSet::new(), "24h");
        let meta = rows.iter().find_map(|r| match r { Row::Child { meta, .. } => Some(meta.as_str()), _ => None }).unwrap();
        assert_eq!(meta, "gpt-6.1-terra");
        assert!(!meta.contains("0.0s"), "{meta}");
    }

    #[test]
    fn a_working_child_counts_up_with_the_clock_and_a_finished_one_stays_fixed() {
        let mut m = Model::default();
        m.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0}],
            "sessions": [
                {"id": "s", "project_id": "p", "title": "Parent", "status": "idle", "model": "x/m"},
                {"id": "c", "project_id": "p", "parent_id": "s", "parent_call_id": "call_work", "title": "Long sleep", "agent": "build", "model": "codex/gpt-6.1-terra", "status": "busy", "created": 100.0, "updated": 100.0}
            ],
            "running": [{"session_id": "c"}], "approvals": [], "questions": []
        }));
        m.select(Some("s".into()));
        m.apply_history("s", &json!({
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 99.0, "parts": [{"type": "text", "text": "go"}]},
                {"id": "a1", "seq": 2, "role": "assistant", "created": 100.0, "parts": [
                    {"type": "tool_call", "id": "call_work", "name": "session", "arguments": json!({"agent": "build", "prompt": "Long sleep", "wait": false}).to_string()}
                ]},
                {"id": "t1", "seq": 3, "role": "tool", "created": 100.1, "parts": [
                    {"type": "tool_result", "call_id": "call_work", "output": "Started sub agent c (agent build).", "is_error": false}
                ]}
            ],
            "turns": []
        }));
        let name = |r: &str| r.rsplit('/').next().unwrap_or(r).to_owned();
        let meta = |m: &Model, now: f64| {
            let v = m.view.as_ref().unwrap();
            let rows = build_at(m, v, &name, &HashSet::new(), "24h", now);
            rows.iter().find_map(|r| match r { Row::Child { meta, .. } => Some(meta.clone()), _ => None }).unwrap()
        };
        // No new events: only the clock moves.
        assert_eq!(meta(&m, 105.0), "gpt-6.1-terra · 5.0s");
        assert_eq!(meta(&m, 108.0), "gpt-6.1-terra · 8.0s");
        // Finished: the card keeps the final end - start (110 - 100) whatever the clock says.
        let c = m.sessions.get_mut("c").unwrap();
        c.status = "idle".into();
        c.updated = 110.0;
        m.running.clear();
        assert_eq!(meta(&m, 120.0), "gpt-6.1-terra · 10s");
        assert_eq!(meta(&m, 145.0), "gpt-6.1-terra · 10s");
    }

    #[test]
    fn a_continued_child_restarts_its_duration_from_the_new_run() {
        let finished = "Sub agent c (agent build) finished.\n\nDone.";
        let mut m = Model::default();
        m.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0}],
            "sessions": [
                {"id": "s", "project_id": "p", "title": "Parent", "status": "idle", "model": "x/m"},
                {"id": "c", "project_id": "p", "parent_id": "s", "parent_call_id": "call_start", "title": "Continued child", "agent": "build", "model": "codex/gpt-6.1-terra", "status": "busy", "created": 100.0, "updated": 121.0, "last_user_message_at": 120.0}
            ],
            "running": [{"session_id": "c"}], "approvals": [], "questions": []
        }));
        m.select(Some("s".into()));
        m.apply_history("s", &json!({
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 99.0, "parts": [{"type": "text", "text": "go"}]},
                {"id": "a1", "seq": 2, "role": "assistant", "created": 100.0, "parts": [
                    {"type": "tool_call", "id": "call_start", "name": "session", "arguments": json!({"agent": "build", "prompt": "Continued child"}).to_string()}
                ]},
                {"id": "t1", "seq": 3, "role": "tool", "created": 110.0, "parts": [
                    {"type": "tool_result", "call_id": "call_start", "output": finished, "is_error": false}
                ]},
                {"id": "a2", "seq": 4, "role": "assistant", "created": 120.0, "parts": [
                    {"type": "tool_call", "id": "call_msg", "name": "message_session", "arguments": json!({"session": "c", "message": "keep going"}).to_string()}
                ]}
            ],
            "turns": []
        }));
        let name = |r: &str| r.rsplit('/').next().unwrap_or(r).to_owned();
        let children_meta = |m: &Model, now: f64| -> Vec<(String, String)> {
            let v = m.view.as_ref().unwrap();
            let rows = build_at(m, v, &name, &HashSet::new(), "24h", now);
            rows.iter().filter_map(|r| match r {
                Row::Child { key, meta, .. } => Some((key.clone(), meta.clone())),
                _ => None,
            }).collect()
        };
        // The old card stays quiet; the new run counts from 120.0, not session creation at 100.0.
        assert_eq!(children_meta(&m, 123.0), vec![
            ("child:call_start".to_owned(), "gpt-6.1-terra".to_owned()),
            ("child:call_msg".to_owned(), "gpt-6.1-terra · 3.0s".to_owned()),
        ]);
        assert_eq!(children_meta(&m, 126.0)[1].1, "gpt-6.1-terra · 6.0s");
        let c = m.sessions.get_mut("c").unwrap();
        c.status = "idle".into();
        c.updated = 127.0;
        m.running.clear();
        assert_eq!(children_meta(&m, 200.0)[1].1, "gpt-6.1-terra · 7.0s");
    }
}

#[cfg(test)]
mod timeline_parity_tests {
    use super::*;
    use crate::model::Model;
    use serde_json::json;

    #[test]
    fn user_parts_collects_pasted_markers_and_inline_labelled_chips() {
        let mut m = Model::default();
        m.apply_snapshot(&json!({"watermark": {"generation": "g", "head": 1}, "projects": [], "sessions": [{"id": "s", "project_id": "p"}], "running": [], "approvals": [], "questions": []}));
        m.select(Some("s".into()));
        m.apply_history("s", &json!({
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 10.0, "parts": [
                    {"type": "text", "text": "Look at ", "collapsed": false},
                    {"type": "text", "text": "pasted-body-here", "collapsed": true},
                    {"type": "text", "text": "[element 1: button]", "collapsed": true, "label": "element: button"}
                ]}
            ],
            "turns": []
        }));
        let v = m.view.as_ref().unwrap();
        let rows = build(&m, v, &|r| r.to_owned(), &HashSet::new(), "24h");
        let Row::User { text, inline, .. } = &rows[0] else { panic!("{rows:?}") };
        assert_eq!(text, "Look at [Pasted ~4 tokens][element: button]");
        assert_eq!(inline.len(), 3);
        assert!(inline[1].paste);
        assert_eq!(inline[1].text, "pasted-body-here");
        assert_eq!(inline[1].label.as_deref(), Some("[Pasted ~4 tokens]"));
        assert_eq!(inline[2].label.as_deref(), Some("element: button"));
        assert_eq!(inline[2].text, "[element 1: button]");
    }

    #[test]
    fn subagent_notice_parses_structured_metadata_and_legacy_text() {
        let mut m = Model::default();
        m.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [],
            "sessions": [
                {"id": "s", "project_id": "p"},
                {"id": "c1", "project_id": "p", "parent_id": "s", "title": "Inspect parser", "model": "anthropic/claude-opus", "effort": "high", "created": 10.0, "updated": 15.0}
            ],
            "running": [], "approvals": [], "questions": []
        }));
        m.select(Some("s".into()));
        m.apply_history("s", &json!({
            "messages": [
                {"id": "n1", "seq": 1, "role": "user", "created": 16.0,
                 "parts": [{"type": "text", "text": "[Notification: sub agent finished]\nSub agent c1 (agent build) finished."}],
                 "notices": [{"kind": "subagent", "session_id": "c1", "agent": "build", "state": "finished", "title": "Inspect parser", "duration": 5.2}]},
                {"id": "n2", "seq": 2, "role": "user", "created": 17.0,
                 "parts": [{"type": "text", "text": "[Notification: sub agent finished]\nSub agent c_gone (agent quick) failed: boom"}]}
            ],
            "turns": []
        }));
        let v = m.view.as_ref().unwrap();
        let rows = build(&m, v, &|r| r.to_owned(), &HashSet::new(), "24h");
        let Row::Notice { subagent: Some(s1), .. } = &rows[0] else { panic!() };
        assert_eq!(s1.session_id, "c1");
        assert_eq!(s1.agent, "build");
        assert_eq!(s1.title, "Inspect parser");
        assert_eq!(s1.duration, "5.2s");
        assert!(s1.known);
        let Row::Notice { subagent: Some(s2), .. } = &rows[1] else { panic!() };
        assert_eq!(s2.session_id, "c_gone");
        assert_eq!(s2.state, "failed");
        assert!(!s2.known);
    }

    #[test]
    fn tool_states_waiting_denied_duration_fork_sidechain_and_group_totals() {
        let mut m = Model::default();
        m.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [],
            "sessions": [
                {"id": "s", "project_id": "p", "status": "busy"},
                {"id": "f1", "project_id": "p", "parent_id": "s", "parent_call_id": "c_fork"}
            ],
            "running": [{"session_id": "s"}],
            "approvals": [{"id": "ap1", "session_id": "s", "call_id": "c_wait", "tool": "bash", "args": {}}],
            "questions": []
        }));
        m.select(Some("s".into()));
        m.apply_history("s", &json!({
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 1.0, "parts": [{"type": "text", "text": "go"}]},
                {"id": "a1", "seq": 2, "role": "assistant", "created": 2.0, "parts": [
                    {"type": "tool_call", "id": "c_wait", "name": "bash", "arguments": "{\"command\":\"rm -rf\"}"},
                    {"type": "tool_call", "id": "c_deny", "name": "bash", "arguments": "{\"command\":\"ls\"}"},
                    {"type": "tool_call", "id": "c_edit", "name": "edit", "arguments": "{\"path\":\"a.rs\",\"old_string\":\"a\",\"new_string\":\"b\\nc\"}"},
                    {"type": "tool_call", "id": "c_bash", "name": "bash", "arguments": "{\"command\":\"sleep 2\"}"},
                    {"type": "tool_call", "id": "c_fork", "name": "fork", "arguments": "{\"prompt\":\"check\"}"},
                    {"type": "tool_call", "id": "c_side", "name": "Agent", "arguments": "{}"},
                    {"type": "tool_call", "id": "c_fail", "name": "read", "arguments": "{\"path\":\"missing.txt\"}"}
                ]},
                {"id": "t1", "seq": 3, "role": "tool", "created": 5.0, "parts": [
                    {"type": "tool_result", "call_id": "c_deny", "output": "the user declined this tool call", "is_error": true},
                    {"type": "tool_result", "call_id": "c_edit", "output": "ok", "is_error": false},
                    {"type": "tool_result", "call_id": "c_bash", "output": "ok", "is_error": false},
                    {"type": "tool_result", "call_id": "c_fork", "output": "done", "is_error": false},
                    {"type": "tool_result", "call_id": "c_side", "output": "done", "is_error": false,
                     "raw": {"sidechain": {"agent_type": "Explore", "finished": true, "entries": [{"kind": "tool", "name": "Read", "input": "a.rs"}]}}},
                    {"type": "tool_result", "call_id": "c_fail", "output": "missing.txt: no such file", "is_error": true}
                ]}
            ],
            "turns": [{"id": "t1", "status": "running", "started": 1.0, "start_seq": 1, "requests": [], "tools": [
                {"call_id": "c_bash", "name": "bash", "state": "done", "started": 2.0, "finished": 4.5, "is_error": false}
            ]}]
        }));
        let v = m.view.as_ref().unwrap();
        let rows = build(&m, v, &|r| r.to_owned(), &HashSet::new(), "24h");
        let Row::Activity { items, waiting, diff, denied, failed, .. } = &rows[1] else { panic!("{rows:?}") };
        assert!(*waiting);
        assert_eq!(*denied, 1);
        assert_eq!(*failed, 1);
        assert_eq!(*diff, Some((2, 1)));
        let Item::Tool(t_wait) = &items[0] else { panic!() };
        assert_eq!(t_wait.state, ToolState::Waiting);
        let Item::Tool(t_deny) = &items[1] else { panic!() };
        assert_eq!(t_deny.state, ToolState::Denied);
        let Item::Tool(t_bash) = &items[3] else { panic!() };
        assert_eq!(t_bash.duration, Some(2.5));
        let Item::Tool(t_fork) = &items[4] else { panic!() };
        assert_eq!(t_fork.fork_id.as_deref(), Some("f1"));
        let Item::Tool(t_side) = &items[5] else { panic!() };
        assert!(t_side.sidechain.is_some());
        let Item::Tool(t_fail) = &items[6] else { panic!() };
        assert_eq!(t_fail.state, ToolState::Error);
    }
}

#[cfg(test)]
mod run_started_tests {
    use super::*;
    use crate::model::Model;
    use serde_json::json;

    #[test]
    fn child_card_duration_starts_at_the_turn_not_a_steer_and_falls_back_for_older_core() {
        let mut m = Model::default();
        m.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0}],
            "sessions": [
                {"id": "s", "project_id": "p", "title": "Parent", "status": "idle", "model": "x/m"},
                {"id": "c", "project_id": "p", "parent_id": "s", "parent_call_id": "call_work", "title": "Steered child", "agent": "build", "model": "codex/gpt-6.1-terra", "status": "busy", "created": 100.0, "updated": 120.0, "last_user_message_at": 120.0, "run_started_at": 110.0},
                {"id": "old", "project_id": "p", "parent_id": "s", "parent_call_id": "call_old", "title": "Older Core child", "agent": "build", "model": "codex/gpt-6.1-terra", "status": "busy", "created": 100.0, "updated": 120.0, "last_user_message_at": 120.0}
            ],
            "running": [{"session_id": "c"}, {"session_id": "old"}], "approvals": [], "questions": []
        }));
        m.select(Some("s".into()));
        m.apply_history("s", &json!({
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 99.0, "parts": [{"type": "text", "text": "go"}]},
                {"id": "a1", "seq": 2, "role": "assistant", "created": 100.0, "parts": [
                    {"type": "tool_call", "id": "call_work", "name": "session", "arguments": json!({"agent": "build", "prompt": "Steered child"}).to_string()},
                    {"type": "tool_call", "id": "call_old", "name": "session", "arguments": json!({"agent": "build", "prompt": "Older Core child"}).to_string()}
                ]},
                {"id": "t1", "seq": 3, "role": "tool", "created": 100.1, "parts": [
                    {"type": "tool_result", "call_id": "call_work", "output": "Started sub agent c (agent build).", "is_error": false},
                    {"type": "tool_result", "call_id": "call_old", "output": "Started sub agent old (agent build).", "is_error": false}
                ]}
            ],
            "turns": []
        }));
        let v = m.view.as_ref().unwrap();
        let name = |r: &str| r.rsplit('/').next().unwrap_or(r).to_owned();
        let meta = |key: &str| {
            let rows = build_at(&m, v, &name, &HashSet::new(), "24h", 125.0);
            rows.iter().find_map(|r| match r {
                Row::Child { key: k, meta, .. } if k == key => Some(meta.clone()),
                _ => None,
            }).unwrap()
        };
        // Run started at 110 despite the steer at 120: 125 - 110 = 15s.
        assert_eq!(meta("child:call_work"), "gpt-6.1-terra · 15s");
        // Older Core has no run_started_at: fall back to max(created, last_user_message_at) = 120.
        assert_eq!(meta("child:call_old"), "gpt-6.1-terra · 5.0s");
    }
    fn scenario(name: &str) -> Value {
        serde_json::from_str(nexus_interface::scenarios::get(name).unwrap()).unwrap()
    }

    fn scenario_model(session: Value, messages: Value) -> Model {
        let mut m = Model::default();
        m.apply_snapshot(&json!({
            "watermark": {"generation":"g", "head": 1},
            "projects": [{"id":"prj_1", "name":"demo"}],
            "sessions": [session],
            "running": [], "approvals": [], "questions": []
        }));
        let id = m.sessions.values().next().unwrap().id.clone();
        m.select(Some(id.clone()));
        m.apply_history(&id, &json!({"messages": messages, "turns": []}));
        m
    }

    fn compaction_rows<'a>(rows: &'a [Row]) -> Vec<(&'a str, Option<&'a CompactionAction>)> {
        rows.iter().filter_map(|r| match r {
            Row::Compacting { text, action, .. } => Some((text.as_str(), action.as_ref())),
            _ => None,
        }).collect()
    }

    #[test]
    fn compaction_rows_show_controls_for_user_runs_only_and_follow_the_shared_scenario() {
        let running = scenario("compaction-running");
        let stopped = scenario("compaction-stopped");
        let labels = &running["labels"];
        let m = scenario_model(running["session_running"].clone(), running["messages"].clone());
        let rows = build(&m, m.view.as_ref().unwrap(), &|r| r.to_owned(), &HashSet::new(), "24h");
        let entries = compaction_rows(&rows);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, labels["running"].as_str().unwrap());
        assert_eq!(entries[0].1, Some(&CompactionAction::Stop { session_id:"ses_compact".into(), handoff_id:"hnd_compact_1".into(), stopping:false }));

        let m = scenario_model(running["session_stopping"].clone(), running["messages"].clone());
        let rows = build(&m, m.view.as_ref().unwrap(), &|r| r.to_owned(), &HashSet::new(), "24h");
        let entries = compaction_rows(&rows);
        assert_eq!(entries[0].0, labels["stopping"].as_str().unwrap());
        assert!(matches!(entries[0].1, Some(CompactionAction::Stop { stopping: true, .. })));

        let m = scenario_model(stopped["session_stopped"].clone(), stopped["messages"].clone());
        let rows = build(&m, m.view.as_ref().unwrap(), &|r| r.to_owned(), &HashSet::new(), "24h");
        let entries = compaction_rows(&rows);
        assert_eq!(entries[0].0, labels["stopped"].as_str().unwrap());
        assert_eq!(entries[0].1, Some(&CompactionAction::Remove { session_id:"ses_compact".into(), handoff_id:"hnd_compact_1".into() }));

        let m = scenario_model(running["session_auto"].clone(), running["messages"].clone());
        let rows = build(&m, m.view.as_ref().unwrap(), &|r| r.to_owned(), &HashSet::new(), "24h");
        let entries = compaction_rows(&rows);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, labels["running"].as_str().unwrap());
        assert_eq!(entries[0].1, None, "automatic compaction never gets controls");

        // Removed: the session JSON has no entries.
        let m = scenario_model(stopped["session_removed"].clone(), stopped["messages"].clone());
        let rows = build(&m, m.view.as_ref().unwrap(), &|r| r.to_owned(), &HashSet::new(), "24h");
        assert!(compaction_rows(&rows).is_empty());
    }

    #[test]
    fn compaction_entries_are_placed_by_started_time_among_messages_and_stay_in_place() {
        let stopped = scenario("compaction-stopped");
        let messages = json!([
            {"id":"m1","seq":1,"role":"user","created":100.0,"parts":[{"type":"text","text":"one"}]},
            {"id":"m2","seq":2,"role":"assistant","created":110.0,"parts":[{"type":"text","text":"two"}]},
            {"id":"m3","seq":3,"role":"user","created":200.0,"parts":[{"type":"text","text":"three"}]},
            {"id":"m4","seq":4,"role":"assistant","created":210.0,"parts":[{"type":"text","text":"four"}]}
        ]);
        let mut session = stopped["session_stopped"].clone();
        session["stopped_handoffs"] = json!([{"id":"hnd_compact_1","started_at":150.0,"stopped_at":151.0}]);
        let m = scenario_model(session, messages.clone());
        let rows = build(&m, m.view.as_ref().unwrap(), &|r| r.to_owned(), &HashSet::new(), "24h");
        let keys: Vec<&str> = rows.iter().map(|r| r.key()).collect();
        let stopped_at = keys.iter().position(|k| k.starts_with("stopped-handoff:")).unwrap();
        let m2 = keys.iter().position(|k| k.starts_with("m2")).unwrap();
        let m3 = keys.iter().position(|k| *k == "m3").unwrap();
        assert!(m2 < stopped_at && stopped_at < m3, "placed by time: {keys:?}");
        // The same entry stays in place when it turns from running/stopping into stopped.
        let running = scenario("compaction-running");
        let mut s_run = running["session_running"].clone();
        s_run["handoff"]["started_at"] = json!(150.0);
        let m = scenario_model(s_run, messages.clone());
        let rows = build(&m, m.view.as_ref().unwrap(), &|r| r.to_owned(), &HashSet::new(), "24h");
        let keys: Vec<&str> = rows.iter().map(|r| r.key()).collect();
        assert!(keys.iter().position(|k| *k == "compacting:ses_compact").unwrap() < keys.iter().position(|k| *k == "m3").unwrap());
        let _ = running;
        // Two stopped entries are listed oldest first, placed by time.
        let mut session = stopped["session_stopped"].clone();
        session["stopped_handoffs"] = json!([
            {"id":"hnd_a","started_at":150.0,"stopped_at":151.0},
            {"id":"hnd_b","started_at":250.0,"stopped_at":251.0}
        ]);
        let m = scenario_model(session, messages);
        let rows = build(&m, m.view.as_ref().unwrap(), &|r| r.to_owned(), &HashSet::new(), "24h");
        let entries = compaction_rows(&rows);
        assert_eq!(entries.len(), 2);
        assert!(matches!(entries[0].1, Some(CompactionAction::Remove { handoff_id, .. }) if handoff_id == "hnd_a"));
        assert!(matches!(entries[1].1, Some(CompactionAction::Remove { handoff_id, .. }) if handoff_id == "hnd_b"));
        let keys: Vec<&str> = rows.iter().map(|r| r.key()).collect();
        let at = |id: &str| keys.iter().position(|k| *k == id).unwrap();
        assert!(keys.iter().position(|k| k.contains("hnd_a")).unwrap() < at("m3"), "oldest entry placed at 150: {keys:?}");
        assert!(keys.iter().position(|k| k.contains("hnd_b")).unwrap() > keys.iter().position(|k| k.starts_with("m4")).unwrap(), "newer entry placed at 250: {keys:?}");
    }


    #[test]
    fn chat_messages_parse_or_keep_their_raw_text_and_skip_turn_footers() {
        let mut m = Model::default();
        m.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "channels", "name": "Channels", "created": 1.0}],
            "sessions": [{"id": "c", "project_id": "channels", "kind": "chat", "title": "Family", "status": "idle", "model": "mock/hello"}],
            "running": [], "approvals": [], "questions": []
        }));
        m.select(Some("c".into()));
        let good = "<whatsapp_message sender=\"Ravi\" role=\"owner\" time=\"2027-01-01 21:47\" answer=\"true\">\nthe text\n</whatsapp_message>";
        let bad = "not a fenced WhatsApp message";
        m.apply_history("c", &json!({"messages": [
            {"id": "u1", "seq": 1, "role": "user", "created": 2.0, "parts": [{"type": "text", "text": good}]},
            {"id": "a1", "seq": 2, "role": "assistant", "created": 3.0, "parts": [
                {"type": "tool_call", "id": "c1", "name": "bash", "arguments": "{\"command\":\"ls\"}"},
                {"type": "text", "text": "first answer part"}]},
            {"id": "t1", "seq": 3, "role": "tool", "created": 3.1, "parts": [
                {"type": "tool_result", "call_id": "c1", "output": "ok"}]},
            {"id": "a2", "seq": 4, "role": "assistant", "created": 3.2, "parts": [{"type": "text", "text": "second answer part"}]},
            {"id": "u2", "seq": 5, "role": "user", "created": 3.3, "parts": [{"type": "text", "text": bad}]}
        ], "turns": []}));
        let rows = build(&m, m.view.as_ref().unwrap(), &|r| r.to_owned(), &HashSet::new(), "24h");
        assert!(!rows.iter().any(|r| matches!(r, Row::Footer { .. })), "chat messages do not get prompt footers");
        let dates: Vec<&str> = rows.iter().filter_map(|r| match r { Row::Divider { key, text } if key.starts_with("chat-date:") => Some(text.as_str()), _ => None }).collect();
        assert_eq!(dates, ["2027-01-01", "1970-01-01"], "a day line before each new day: {rows:?}");
        let answers: Vec<&str> = rows.iter().filter_map(|r| match r { Row::Divider { key, text } if key.starts_with("chat-answer:") => Some(text.as_str()), _ => None }).collect();
        assert_eq!(answers, ["Nexus"], "one name above each answer, once across its tool rows and text");
        let answer_at = rows.iter().position(|r| matches!(r, Row::Divider { key, .. } if key.starts_with("chat-answer:"))).unwrap();
        let tool_at = rows.iter().position(|r| matches!(r, Row::Activity { .. })).unwrap();
        let text_at = rows.iter().position(|r| matches!(r, Row::Text { text, .. } if text == "first answer part")).unwrap();
        assert!(answer_at < tool_at && tool_at < text_at, "Nexus sits above the answer's tool rows: {rows:?}");
        let Row::User { text, chat, .. } = rows.iter().find(|r| matches!(r, Row::User { key, .. } if key == "u1")).unwrap() else { panic!("{rows:?}") };
        assert_eq!(text, good);
        assert_eq!(chat.as_ref().and_then(|c| c.parsed.as_ref()).map(|p| p.text.as_str()), Some("the text"));
        let Row::User { text, chat, .. } = rows.iter().find(|r| matches!(r, Row::User { key, .. } if key == "u2")).unwrap() else { panic!("{rows:?}") };
        assert_eq!(text, bad);
        assert!(chat.as_ref().is_some_and(|c| c.parsed.is_none()), "malformed text keeps its raw text");
    }

}
