//! The timeline as NSH builds it (`buildStableRows` and `groupActivities` in nexus-nsh/src/ui/timeline.tsx):
//! user bands, assistant text, runs of tool calls and thoughts folded into one activity row, and a footer
//! closing each finished turn. Pure: no UI, so it is tested here.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::fmt;
use crate::model::{ImagePart, Message, Model, Part, Turn, View};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ToolState { Running, Done, Error }

#[derive(Debug)]
pub struct ToolItem<'a> {
    pub key: String,
    pub id: &'a str,
    pub name: &'a str,
    pub args: &'a str,
    pub state: ToolState,
    pub output: Option<&'a str>,
    pub diff: Option<&'a str>,
    pub media: &'a [ImagePart],
    /// Still arriving on the stream (not a stored message yet).
    pub live: bool,
}

#[derive(Debug)]
pub struct Thought<'a> {
    pub key: String,
    pub text: &'a str,
    pub running: bool,
}

#[derive(Debug)]
pub enum Item<'a> {
    Tool(ToolItem<'a>),
    Thought(Thought<'a>),
}

impl Item<'_> {
    pub fn key(&self) -> &str { match self { Item::Tool(t) => &t.key, Item::Thought(t) => &t.key } }
    fn live(&self) -> bool { match self { Item::Tool(t) => t.live, Item::Thought(t) => t.running } }
}

#[derive(Clone, Copy, Debug, PartialEq, Hash)]
pub enum Tone { Error, Warning, Info }

#[derive(Clone, Copy, Debug, PartialEq, Hash)]
pub enum ChildState { Running, Waiting, Done, Failed, Idle }

#[derive(Debug)]
pub enum Row<'a> {
    /// A user message. `turn` is its turn's fold key; `folded` carries the folded row's summary.
    User { key: &'a str, text: String, pasted: Vec<String>, images: Vec<ImagePart>, meta: String, turn: String, folded: Option<String> },
    Notice { key: &'a str, text: &'a str },
    Text { key: String, text: &'a str, live: bool },
    Thought(Thought<'a>),
    Activity { key: String, items: Vec<Item<'a>>, running: bool, live: bool, summary: String },
    /// A sub agent the turn started or messaged (`session`, `message_session`).
    Child { key: String, child: Option<String>, agent: String, title: String, state: ChildState, background: bool, stale: bool, meta: String, outcome: String },
    /// A continued session's first user message: the handoff summary it starts from.
    Handoff { key: &'a str, from: String, summary: String, time: String, origin: Option<String> },
    /// A diagnostic: a turn's error, a recovery, a live provider error.
    Diag { key: String, text: String, tone: Tone },
    Footer { key: String, text: String, copy: String, copy_all: String },
    /// A handoff summary is being written; a new session opens soon.
    Compacting { key: String, text: String },
    /// Older messages exist before the first loaded one.
    Older { key: String, loading: bool },
}

impl Row<'_> {
    pub fn key(&self) -> &str {
        match self {
            Row::User { key, .. } | Row::Notice { key, .. } => key,
            Row::Text { key, .. } | Row::Activity { key, .. } | Row::Footer { key, .. } | Row::Child { key, .. }
            | Row::Diag { key, .. } | Row::Older { key, .. } | Row::Compacting { key, .. } => key,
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

/// A user message's text, and its attachments as chips: paste markers and image names.
fn user_text(m: &Message) -> (String, Vec<String>) {
    let mut text = String::new();
    let mut chips = Vec::new();
    for p in &m.parts {
        match p {
            Part::Text { text: t, collapsed: true } => chips.push(crate::compose::paste_label(t)),
            Part::Text { text: t, .. } => { if !text.is_empty() { text.push('\n'); } text.push_str(t); }
            Part::Image { .. } => {},
            _ => {}
        }
    }
    (text, chips)
}

/// Count nouns in first-seen order; edits count the files they touch.
pub fn activity_summary(items: &[Item]) -> String {
    let mut order: Vec<&str> = Vec::new();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut files: HashSet<String> = HashSet::new();
    for item in items {
        let noun = match item {
            Item::Thought(_) => "thought",
            Item::Tool(t) => match t.name {
                "bash" => "command",
                "read" => "read",
                "edit" | "patch" | "write" => {
                    let v: Value = serde_json::from_str(t.args).unwrap_or(Value::Null);
                    files.insert(v.get("path").and_then(Value::as_str).map_or_else(|| t.id.to_owned(), str::to_owned));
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
    /// The closed turns' errors and recoveries, from their summaries.
    diags: Vec<(String, String, Tone)>,
    /// The status glyph a folded band shows.
    glyph: &'static str,
}

fn turn_meta(msgs: &[Message], starts: &[usize], n: usize, turns: &[Turn], busy: bool, name: &dyn Fn(&str) -> String) -> TurnMeta {
    let start = starts[n];
    let last = n + 1 == starts.len();
    let end = if last { msgs.len() } else { starts[n + 1] };
    let from = msgs[start].seq;
    let to = if last { i64::MAX } else { msgs[starts[n + 1]].seq };
    let group: Vec<&Turn> = turns.iter().filter(|t| t.start_seq + 1 >= from && t.start_seq + 1 < to).collect();
    let mut models = Vec::new();
    let (mut input, mut cached, mut output, mut reasoning, mut known, mut unknown) = (0, 0, 0, 0, 0, false);
    let window = &msgs[start..end];
    let mut end_time = window.last().map_or(msgs[start].created, |m| m.created);
    for t in &group {
        if let Some(f) = t.finished { end_time = end_time.max(f); }
        for r in &t.requests {
            if !r.model.is_empty() {
                let m = name(&r.model);
                if !models.contains(&m) { models.push(m); }
            }
            match r.usage {
                Some(u) => { known += 1; input += u.input; cached += u.cached; output += u.output; reasoning += u.reasoning; }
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
        running: busy && last,
        diags: group.iter().filter(|t| t.status != "running").flat_map(|t| {
            let mut d = Vec::new();
            if let Some((k, m, status)) = &t.error {
                let text = error_text(k, m) + &status.map(|s| format!(" (HTTP {s})")).unwrap_or_default();
                d.push((format!("error-{}", t.id), text, if k == "interrupted" { Tone::Warning } else { Tone::Error }));
            }
            if t.recovered { d.push((format!("recovered-{}", t.id), format!("turn {}: recovered after a daemon restart", t.status), Tone::Warning)); }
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
pub fn build<'a>(model: &'a Model, v: &'a View, name_fn: &dyn Fn(&str) -> String, folded: &HashSet<String>, time_format: &str) -> Vec<Row<'a>> {
    let name = name_fn;
    let sid = v.session_id.as_str();
    let busy = model.busy(sid);
    let msgs = &v.messages;
    let mut results: HashMap<&str, (&str, bool, Option<&str>, &[ImagePart])> = HashMap::new();
    for m in msgs {
        for p in &m.parts {
            if let Part::ToolResult { call_id, output, is_error, diff, media } = p { results.insert(call_id.as_str(), (output, *is_error, diff.as_deref(), media)); }
        }
    }
    // Turn starts: user messages that are not notices, handoffs or steers inside a turn.
    let mut starts = Vec::new();
    for (i, m) in msgs.iter().enumerate() {
        if m.role != "user" { continue; }
        let (text, _) = user_text(m);
        let d = m.delivery.as_deref();
        if is_notice(&text) || d == Some("handoff") || (d == Some("steer") && !starts.is_empty()) { continue; }
        starts.push(i);
    }
    let fallback = model.sessions.get(sid).map(|s| name(&s.model)).unwrap_or_default();
    let metas: Vec<TurnMeta> = (0..starts.len()).map(|n| turn_meta(msgs, &starts, n, &v.turns, busy, name)).collect();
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

    let mut flat: Vec<Row<'a>> = Vec::new();
    if v.more { flat.push(Row::Older { key: format!("older:{sid}"), loading: v.loading_older }); }
    let mut turn_at = 0usize;
    let mut turn_start = 0usize;
    let mut hide = false;
    let mut diags = v.diags.iter().peekable();
    // With older messages not loaded, an older diagnostic belongs to the page above.
    if let (true, Some(first)) = (v.more, msgs.first()) { while diags.next_if(|d| d.time < first.created).is_some() {} }
    for (mi, msg) in msgs.iter().enumerate() {
        // Stored diagnostics (a directory change, a finished child) sit where their time falls.
        while let Some(d) = diags.next_if(|d| d.time < msg.created) {
            if !hide { flat.push(Row::Diag { key: format!("ev-{}", d.id), text: d.text.clone(), tone: Tone::Info }); }
        }
        match msg.role.as_str() {
            "user" => {
                let (text, pasted) = user_text(msg);
                if msg.delivery.as_deref() == Some("handoff") {
                    // A continued session opens with its handoff summary inside the turn around it.
                    let (from, summary) = handoff_parts(&text);
                    let time = fmt::clock_with(msg.created, time_format);
                    let origin = model.sessions.get(sid).and_then(|s| s.continued_from.clone());
                    flat.push(Row::Handoff { key: &msg.id, from, summary, time, origin });
                } else if is_notice(&text) {
                    if !hide {
                        if let Some(Part::Text { text, .. }) = msg.parts.iter().find(|p| matches!(p, Part::Text { .. })) {
                            flat.push(Row::Notice { key: &msg.id, text });
                        }
                    }
                } else {
                    let steer = msg.delivery.as_deref() == Some("steer") && turn_at > 0;
                    let n = if steer { turn_at - 1 } else { turn_at };
                    if !steer && starts.contains(&mi) { turn_at += 1; turn_start = mi; }
                    let turn = format!("turn:{n}");
                    if steer && hide { continue; }
                    let mut meta: Vec<String> = Vec::new();
                    if let Some(d) = msg.delivery.as_deref().filter(|d| *d == "steer" || *d == "queued") { meta.push(d.to_owned()); }
                    if let Some(o) = msg.origin.as_deref().filter(|o| *o != "user") { meta.push(format!("via {}", capitalise(o))); }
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
                    flat.push(Row::User { key: &msg.id, text, pasted, images, meta: meta.join(" · "), turn, folded: summary });
                }
            }
            "assistant" if !hide => {
                for (i, p) in msg.parts.iter().enumerate() {
                    let key = format!("{}-{i}", msg.id);
                    match p {
                        Part::Text { text, .. } if !text.trim().is_empty() => flat.push(Row::Text { key, text, live: false }),
                        Part::Reasoning(text) => flat.push(Row::Thought(Thought { key, text, running: false })),
                        Part::ToolCall { id, name, arguments } if name == "session" || name == "message_session" => {
                            flat.push(child_row(model, sid, id, name, arguments, results.get(id.as_str()).map(|r| (r.0, r.1, r.2)), &followups, time_format, name_fn));
                        }
                        Part::ToolCall { id, name, arguments } => {
                            let res = results.get(id.as_str());
                            let state = match res {
                                Some((_, true, _, _)) => ToolState::Error,
                                Some(_) => ToolState::Done,
                                None if busy => ToolState::Running,
                                None => ToolState::Done,
                            };
                            flat.push(Row::Activity { key: format!("tool:{id}"), items: vec![Item::Tool(ToolItem {
                                key: format!("tool:{id}"), id, name, args: arguments, state,
                                output: res.map(|r| r.0), diff: res.and_then(|r| r.2), media: res.map_or(&[], |r| r.3), live: false,
                            })], running: false, live: false, summary: String::new() });
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        // A finished turn's diagnostics, then its footer, follow its last message.
        let next_starts = msgs.get(mi + 1).is_none() || starts.contains(&(mi + 1));
        if turn_at > 0 && next_starts && !hide {
            let meta = &metas[turn_at - 1];
            for (key, text, tone) in &meta.diags { flat.push(Row::Diag { key: key.clone(), text: text.clone(), tone: *tone }); }
            if !meta.running {
                let (copy, copy_all) = copy_turn(&msgs[turn_start..=mi]);
                flat.push(Row::Footer { key: format!("footer:{sid}:{turn_at}"), text: footer_text(meta, &fallback, time_format), copy, copy_all });
            }
        }
    }
    for d in diags {
        if !hide { flat.push(Row::Diag { key: format!("ev-{}", d.id), text: d.text.clone(), tone: Tone::Info }); }
    }
    if let Some(st) = model.streaming.get(sid) {
        if !st.reasoning.trim().is_empty() {
            flat.push(Row::Thought(Thought { key: format!("stream-r:{sid}"), text: &st.reasoning, running: true }));
        }
        if !st.text.is_empty() { flat.push(Row::Text { key: format!("stream-t:{sid}"), text: &st.text, live: true }); }
        for (id, name, args) in &st.tools {
            flat.push(Row::Activity { key: format!("tool:{id}"), items: vec![Item::Tool(ToolItem {
                key: format!("tool:{id}"), id, name, args, state: ToolState::Running, output: None, diff: None, media: &[], live: true,
            })], running: true, live: true, summary: String::new() });
        }
    }
    if let Some((k, m)) = &v.live_error {
        flat.push(Row::Diag { key: format!("live-error:{sid}"), text: error_text(k, m), tone: if k == "interrupted" { Tone::Warning } else { Tone::Error } });
    }
    if model.sessions.get(sid).is_some_and(|s| s.handing_off) {
        flat.push(Row::Compacting { key: format!("compacting:{sid}"), text: "Compacting · a new session opens soon".to_owned() });
    }
    group(flat, busy)
}

/// Whether a `session` tool result is Core's `_child_report` failure string.
fn is_child_report_error(output: &str) -> bool {
    let first = fmt::first_line(output);
    first.starts_with("Sub agent ") && first.contains(") failed:")
}

/// A sub agent's card: who it is, what it was asked, and where it stands (NSH's child row).
fn child_row<'a>(
    model: &'a Model,
    sid: &str,
    call: &str,
    name: &str,
    args: &str,
    res: Option<(&str, bool, Option<&str>)>,
    followups: &HashMap<String, &str>,
    _time_format: &str,
    model_name: &dyn Fn(&str) -> String,
) -> Row<'a> {
    let a: Value = serde_json::from_str(args).unwrap_or(Value::Null);
    let follow = name == "message_session";
    let child = if follow { a["session"].as_str().and_then(|c| model.sessions.get(c)) }
        else { model.sessions.values().find(|s| s.parent_id.as_deref() == Some(sid) && s.parent_call_id == call) };
    let stale = child.is_some_and(|c| match followups.get(&c.id) { Some(latest) => *latest != call, None => follow });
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
    if follow { meta.push("message".to_owned()); }
    if let Some(c) = child {
        if !c.model.is_empty() && c.model != "default" {
            let mut m = model_name(&c.model);
            if !c.effort.is_empty() && c.effort != "none" && c.effort != "default" {
                m = format!("{m}/{}", c.effort);
            }
            meta.push(m);
        }
        if !running && c.created > 0.0 && c.updated >= c.created {
            meta.push(fmt::duration(c.updated - c.created));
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
        meta: meta.join(" · "),
        outcome,
    }
}

/// Runs of tool calls and thoughts become one activity row; a run of only thoughts stays as thought rows.
fn group(flat: Vec<Row<'_>>, busy: bool) -> Vec<Row<'_>> {
    let mut out = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    fn flush<'a>(items: &mut Vec<Item<'a>>, out: &mut Vec<Row<'a>>, running_tail: bool) {
        if items.is_empty() { return; }
        if items.iter().all(|i| matches!(i, Item::Thought(_))) {
            out.extend(items.drain(..).map(|i| match i { Item::Thought(t) => Row::Thought(t), Item::Tool(_) => unreachable!() }));
            return;
        }
        let running = running_tail || items.iter().any(|i| match i {
            Item::Thought(t) => t.running,
            Item::Tool(t) => t.state == ToolState::Running,
        });
        let summary = if running { "Working".to_owned() } else { activity_summary(items) };
        let live = items.iter().any(Item::live);
        out.push(Row::Activity { key: format!("group:{}", items[0].key()), items: std::mem::take(items), running, live, summary });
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
        other => capitalise(other),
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

    fn call(id: &str, name: &str, args: Value) -> Value {
        json!({"type": "tool_call", "id": id, "name": name, "arguments": args.to_string()})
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
        assert_eq!(diags.iter().map(|d| d.1.as_str()).collect::<Vec<_>>(), ["directory changed: /a → /b", "child finished: ses_child"]);
        let user_two = rows.iter().position(|r| matches!(r, Row::User { key, .. } if *key == "u2")).unwrap();
        assert!(diags[0].0 < user_two && diags[1].0 > user_two, "placed by time: {diags:?} / u2 at {user_two}");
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
            requests: vec![Request { model: "x/m".into(), usage: Some(Usage { input: 2000, cached: 1000, output: 50, reasoning: 0 }), running: false, time: 112.0, status: "completed".into(), attempts: Vec::new() }],
            ..Turn::default() }];
        let v = m.view.as_ref().unwrap();
        let name = |r: &str| r.rsplit('/').next().unwrap().to_uppercase();
        let rows = build(&m, v, &name, &HashSet::new(), "24h");
        let kinds: Vec<&str> = rows.iter().map(|r| match r {
            Row::User { .. } => "user", Row::Activity { .. } => "activity", Row::Text { .. } => "text",
            Row::Footer { .. } => "footer", Row::Thought(_) => "thought", Row::Notice { .. } => "notice",
            Row::Child { .. } => "child", Row::Diag { .. } => "diag", Row::Older { .. } => "older",
            Row::Handoff { .. } => "handoff", Row::Compacting { .. } => "compacting",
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
                parts: vec![Part::Text { text: "do it".into(), collapsed: false }] },
            Message { id: "a1".into(), seq: 2, role: "assistant".into(), origin: None, delivery: None, created: 2.0,
                parts: vec![Part::Text { text: "the reply".into(), collapsed: false },
                    Part::ToolCall { id: "c1".into(), name: "bash".into(), arguments: "{\"command\":\"ls\"}".into() }] },
            Message { id: "t1".into(), seq: 3, role: "tool".into(), origin: None, delivery: None, created: 3.0,
                parts: vec![Part::ToolResult { call_id: "c1".into(), output: "a.txt".into(), is_error: false, diff: None, media: Vec::new() }] },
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
        assert_eq!(l["a"], ("N".to_owned(), Some(0)));
        assert_eq!(l["b"], ("N".to_owned(), Some(1)));
        assert_eq!(l["c"], ("N".to_owned(), Some(2)));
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
        let rows = build(&m, v, &name, &HashSet::new(), "24h");
        let children: Vec<_> = rows.iter().filter_map(|r| match r {
            Row::Child { key, state, background, meta, outcome, .. } => Some((key.as_str(), *state, *background, meta.as_str(), outcome.as_str())),
            _ => None,
        }).collect();

        assert_eq!(children.len(), 5);
        assert_eq!(children[0], ("child:call_bg", ChildState::Running, true, "gpt-6.1-terra/high", ""));
        assert_eq!(children[1], ("child:call_fg", ChildState::Running, false, "gpt-6.1-terra", ""));
        assert_eq!(children[2], ("child:call_done", ChildState::Done, false, "gpt-6.1-terra · 3.5s", ""));
        assert_eq!(children[3], ("child:call_fail_429", ChildState::Failed, false, "gpt-6.1-terra · 1.2s", "failed anthropic: HTTP 429."));
        assert_eq!(children[4], ("child:call_fail_status", ChildState::Failed, true, "gpt-6.1-terra · 5.0s", "failed"));
    }
}
