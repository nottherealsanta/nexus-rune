//! Tools, skills and MCP servers: the inventory rows NSH shares (`skills-mcp.ts`) and the switches
//! over a session's `disabled_tools`. A live session is switched with one `PATCH /api/session/{id}`
//! carrying Core's optimistic revision; a draft records the same keys and asks Core to replan the
//! starting context. Locked rows (not on when the session started) can only change in a new session.

use serde_json::{Value, json};

use crate::app::State;
use crate::entry_list::{Entry, EntryLoad, EntrySwitch};
use crate::model::{McpRow, Session, SkillRow};
use crate::net;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Tool, Skill, Mcp }

impl Kind {
    /// The `disabled_tools` key: a tool's name, `skill:<name>` or `mcp:<server>`.
    pub fn key(self, name: &str) -> String {
        match self {
            Kind::Tool => name.to_owned(),
            Kind::Skill => format!("skill:{name}"),
            Kind::Mcp => format!("mcp:{name}"),
        }
    }

    /// The entry list's test-id stem and the slash command that switches it.
    pub fn id(self) -> &'static str {
        match self { Kind::Tool => "tool", Kind::Skill => "skill", Kind::Mcp => "mcp" }
    }

    /// The section as the starting-context detail modal titles it (NSH's "Tools", "Skills", "MCP").
    pub fn title(self) -> &'static str {
        match self { Kind::Tool => "Tools", Kind::Skill => "Skills", Kind::Mcp => "MCP" }
    }

    pub fn command(self) -> &'static str {
        match self { Kind::Tool => "/tools", Kind::Skill => "/skills", Kind::Mcp => "/mcp" }
    }
}

pub fn disabled_key(kind: Kind, name: &str) -> String { kind.key(name) }

/// Return `disabled` with `key` set off or on, preserving unrelated keys and their order.
pub fn set_disabled(disabled: &mut Vec<String>, key: &str, off: bool) {
    let at = disabled.iter().position(|k| k == key);
    match (off, at) {
        (true, None) => disabled.push(key.to_owned()),
        (false, Some(at)) => { disabled.remove(at); }
        _ => {}
    }
}

/// Switch one tool, skill or MCP server in the open session (Core changes it from the next call),
/// or in the new-session draft (Core replans the starting context).
pub fn toggle(s: &mut State, kind: Kind, name: &str, locked: bool) {
    if locked { s.notice = Some("Available in a new session.".into()); return; }
    let key = disabled_key(kind, name);
    let Some(sid) = s.model.selected().map(str::to_owned) else {
        crate::draft_context::toggle(s, key);
        return;
    };
    let Some(ses) = s.model.sessions.get(&sid).cloned() else { return; };
    let mut disabled = ses.disabled_tools.clone();
    let off = !disabled.iter().any(|k| *k == key);
    set_disabled(&mut disabled, &key, off);
    let body = json!({"disabled_tools": disabled, "expected_revision": ses.revision});
    net::send(&s.handle, "PATCH", format!("/api/session/{sid}"), Some(body), move |s: &mut State, r, _| match r {
        Ok(v) => {
            let row = crate::model::session_of(&v);
            if row.id == sid && s.model.sessions.get(&row.id).is_none_or(|x| x.revision <= row.revision) {
                s.model.sessions.insert(row.id.clone(), row);
                s.model.bump();
            }
            s.notice = None;
        }
        Err(e) => s.notice = Some(e),
    });
}

fn first_line(text: &str) -> String { text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim().to_owned() }

fn skill_entry(row: &SkillRow, off: &[String], project: &str) -> Entry {
    let key = disabled_key(Kind::Skill, &row.name);
    let on = row.state == "on" && !off.iter().any(|k| *k == key);
    let mut meta: Vec<String> = Vec::new();
    if !row.scope.is_empty() { meta.push(row.scope.clone()); }
    if row.locked { meta.push("new session".to_owned()); }
    meta.push(if on { "on" } else { "off" }.to_owned());
    Entry {
        key: row.name.clone(),
        name: row.name.clone(),
        kind: Kind::Skill,
        meta,
        description: first_line(&row.description),
        error: None,
        switch: Some(EntrySwitch { on, locked: row.locked, interactive: true }),
        full: None,
        markdown: true,
        load: Some(EntryLoad::Skill { name: row.name.clone(), project: project.to_owned(), description: row.description.clone() }),
        action: None,
        extra: None,
    }
}

fn mcp_entry(row: &McpRow, off: &[String], project: &str) -> Entry {
    let key = disabled_key(Kind::Mcp, &row.server);
    let unavailable = row.state == "unavailable";
    let on = row.state == "on" && !off.iter().any(|k| *k == key);
    let mut meta = Vec::new();
    if let Some(tools) = row.tools { meta.push(format!("{tools} {}", if tools == 1 { "tool" } else { "tools" })); }
    if !row.scope.is_empty() { meta.push(row.scope.clone()); }
    if row.locked { meta.push("new session".to_owned()); }
    meta.push(if unavailable { "unavailable" } else if on { "on" } else { "off" }.to_owned());
    let mut summary = vec![format!("{}: {}", row.server, if on { "on" } else { "off" })];
    if !row.description().is_empty() { summary.push(row.description()); }
    if let Some(tools) = row.tools { summary.push(format!("{tools} tools")); }
    if let Some(error) = &row.error { summary.push(format!("unavailable: {error}")); }
    if !row.warnings.is_empty() { summary.push(format!("warning: {}", row.warnings.join(" · "))); }
    if row.locked { summary.push("new session required to enable".into()); }
    Entry {
        key: row.server.clone(),
        name: row.server.clone(),
        kind: Kind::Mcp,
        meta,
        description: row.warnings.join(" · "),
        error: unavailable.then(|| row.error.clone().unwrap_or_else(|| "unavailable".into())),
        switch: Some(EntrySwitch { on, locked: row.locked, interactive: true }),
        full: None,
        markdown: false,
        load: Some(EntryLoad::Mcp { name: row.server.clone(), project: project.to_owned(), summary: summary.join("\n") }),
        action: None,
        extra: None,
    }
}

impl McpRow {
    fn description(&self) -> String {
        if self.state == "unavailable" { self.error.clone().unwrap_or_default() } else { String::new() }
    }
}

/// A started session's tools: the frozen snapshot's names plus Core's live list and any switched
/// off tool (so it stays listed and can come back), with its recorded schema as the details.
pub fn started_tool_entries(st: &Value, session: &Session) -> Vec<Entry> {
    let off = &session.disabled_tools;
    let mut names = tool_names(&st["tool_order"], &st["tools"]);
    for name in &session.tools { if !names.contains(name) { names.push(name.clone()); } }
    for key in off.iter().filter(|k| !k.contains(':')) { if !names.contains(key) { names.push(key.clone()); } }
    names.into_iter().map(|name| tool_entry(&name, &st["tool_definitions"], off, false)).collect()
}

/// The draft's tools: Core's planned names, its switched-off plan, and the draft's disabled keys.
pub fn draft_tool_entries(a: &Value, off: &[String]) -> Vec<Entry> {
    let mut names = tool_names(&a["snapshot"]["tool_order"], &a["tools"]);
    for key in off.iter().filter(|k| !k.contains(':')) { if !names.contains(key) { names.push(key.clone()); } }
    let defs = if a["details"]["tools"].is_object() { &a["details"]["tools"] } else { &a["tool_info"] };
    names.into_iter().map(|name| tool_entry(&name, defs, off, true)).collect()
}

fn tool_names(order: &Value, active: &Value) -> Vec<String> {
    let strings = |v: &Value| v.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>();
    let Some(_) = order.as_array() else { return strings(active) };
    let mut names = Vec::new();
    for name in strings(order).into_iter().chain(strings(active)) {
        if !names.contains(&name) { names.push(name); }
    }
    names
}

fn tool_entry(name: &str, defs: &Value, off: &[String], draft: bool) -> Entry {
    let def = defs.get(name).filter(|d| !d.is_null());
    let on = !off.iter().any(|k| k == name);
    let mut meta = Vec::new();
    if let Some(d) = def.filter(|d| d.get("parameters").is_some()) {
        let tokens = (d.to_string().chars().count() as u64).div_ceil(4);
        meta.push(format!("~{} tok", crate::pickers::ctx_tokens(tokens)));
    }
    meta.push(if on { "on" } else { "off" }.to_owned());
    let description = def.and_then(|d| d.get("description")).and_then(Value::as_str).map(first_line).unwrap_or_default();
    let full = if draft && def.is_none_or(|d| d.get("parameters").is_none()) { Some("The schema is recorded when the session starts.".to_owned()) }
        else { Some(def.map(|d| serde_json::to_string_pretty(d).unwrap_or_default()).unwrap_or_else(|| "No schema was recorded for this tool.".to_owned())) };
    Entry {
        key: name.to_owned(),
        name: name.to_owned(),
        kind: Kind::Tool,
        meta,
        description,
        error: None,
        switch: Some(EntrySwitch { on, locked: false, interactive: true }),
        full,
        markdown: false,
        load: None,
        action: None,
        extra: None,
    }
}

pub fn started_skill_entries(session: &Session) -> Vec<Entry> {
    session.skills.iter().map(|row| skill_entry(row, &session.disabled_tools, &session.project_id)).collect()
}

pub fn started_mcp_entries(session: &Session) -> Vec<Entry> {
    session.mcp.iter().map(|row| mcp_entry(row, &session.disabled_tools, &session.project_id)).collect()
}

pub fn draft_skill_entries(a: &Value, off: &[String], project: &str) -> Vec<Entry> {
    a["skills"].as_array().into_iter().flatten().map(|r| {
        let row = SkillRow {
            name: r["name"].as_str().unwrap_or_default().to_owned(),
            description: r["description"].as_str().unwrap_or_default().to_owned(),
            scope: r["scope"].as_str().unwrap_or_default().to_owned(),
            state: r["state"].as_str().unwrap_or("on").to_owned(),
            locked: r["locked"].as_bool().unwrap_or(false),
        };
        let mut entry = skill_entry(&row, off, project);
        // A draft has not started: what its own switches turn off stays switchable.
        if let Some(sw) = &mut entry.switch { sw.locked = false; }
        entry
    }).collect()
}

pub fn draft_mcp_entries(a: &Value, off: &[String], project: &str) -> Vec<Entry> {
    a["mcp"].as_array().into_iter().flatten().map(|r| {
        let row = McpRow {
            server: r["server"].as_str().unwrap_or_default().to_owned(),
            tools: r["tools"].as_u64(),
            state: r["state"].as_str().unwrap_or("on").to_owned(),
            locked: r["locked"].as_bool().unwrap_or(false),
            error: r["error"].as_str().map(str::to_owned),
            scope: r["scope"].as_str().unwrap_or_default().to_owned(),
            warnings: r["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
        };
        let mut entry = mcp_entry(&row, off, project);
        if let Some(sw) = &mut entry.switch { sw.locked = false; }
        entry
    }).collect()
}

/// One section's entries for a started session (from its frozen inventory) or the new-session
/// draft (from Core's `POST /api/draft/context` plan).
pub fn section_entries(s: &State, kind: Kind) -> Vec<Entry> {
    if let Some(sid) = s.model.selected().map(str::to_owned) {
        let Some(session) = s.model.sessions.get(&sid) else { return Vec::new() };
        let st = s.model.view.as_ref().filter(|v| v.session_id == sid).and_then(|v| v.starting.as_ref());
        return match kind {
            Kind::Tool => st.map(|st| started_tool_entries(st, session)).unwrap_or_default(),
            Kind::Skill => started_skill_entries(session),
            Kind::Mcp => started_mcp_entries(session),
        };
    }
    let Some(a) = s.draft_ctx.answer.as_ref() else { return Vec::new(); };
    let off = &s.draft_ctx.disabled;
    let project = s.project.clone().unwrap_or_default();
    match kind {
        Kind::Tool => draft_tool_entries(a, off),
        Kind::Skill => draft_skill_entries(a, off, &project),
        Kind::Mcp => draft_mcp_entries(a, off, &project),
    }
}

/// The sections' `off` count text, or the empty placeholder.
pub fn off_meta(entries: &[Entry], none: &str) -> String {
    let off = entries.iter().filter(|e| e.switch.as_ref().is_some_and(|s| !s.on)).count();
    if entries.is_empty() { none.to_owned() } else if off > 0 { format!("{off} off") } else { String::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(name: &str, state: &str, locked: bool) -> SkillRow {
        SkillRow { name: name.into(), description: "Make PDFs\nMore".into(), scope: "project".into(), state: state.into(), locked }
    }

    #[test]
    fn keys_and_switches_follow_the_disabled_tools_convention() {
        assert_eq!(disabled_key(Kind::Tool, "bash"), "bash");
        assert_eq!(disabled_key(Kind::Skill, "pdf"), "skill:pdf");
        assert_eq!(disabled_key(Kind::Mcp, "git"), "mcp:git");
        assert_eq!(Kind::Skill.title(), "Skills");
        assert_eq!(Kind::Skill.command(), "/skills");
        let mut list = vec!["bash".to_owned()];
        set_disabled(&mut list, "skill:pdf", true);
        set_disabled(&mut list, "bash", false);
        set_disabled(&mut list, "skill:pdf", false);
        assert!(list.is_empty());
        set_disabled(&mut list, "bash", false);
        assert!(list.is_empty(), "switching on a key that is already on is a no-op");
    }

    #[test]
    fn a_started_sessions_rows_carry_their_state_and_lock() {
        let session = Session {
            project_id: "p1".into(), disabled_tools: vec!["skill:old".into()],
            skills: vec![skill("pdf", "on", false), skill("old", "off", true)],
            mcp: vec![
                McpRow { server: "git".into(), tools: Some(3), state: "on".into(), ..Default::default() },
                McpRow { server: "bad".into(), state: "unavailable".into(), locked: true, error: Some("no such command".into()), ..Default::default() },
            ],
            ..Default::default()
        };
        let skills = started_skill_entries(&session);
        assert_eq!(skills[0].switch.as_ref().map(|s| (s.on, s.locked)), Some((true, false)));
        assert_eq!(skills[1].switch.as_ref().map(|s| (s.on, s.locked)), Some((false, true)));
        assert_eq!(skills[0].description, "Make PDFs");
        assert_eq!(skills[1].meta, ["project", "new session", "off"]);
        let mcp = started_mcp_entries(&session);
        assert_eq!(mcp[0].meta, ["3 tools", "on"]);
        assert_eq!(mcp[1].meta, ["new session", "unavailable"]);
        assert_eq!(mcp[1].error.as_deref(), Some("no such command"));
        assert_eq!(off_meta(&skills, "none"), "1 off");
        assert_eq!(off_meta(&[], "none"), "none");
    }

    #[test]
    fn the_draft_lists_a_switched_off_tool_again() {
        let answer = json!({"tools":["read"], "tool_info":{"read":{"description":"Read a file."}},
            "skills":[{"name":"pdf","state":"on","description":"Make PDFs","scope":"project"}],
            "mcp":[{"server":"git","state":"on","tools":3}]});
        let off = vec!["bash".to_owned(), "skill:pdf".to_owned()];
        let tools = draft_tool_entries(&answer, &off);
        assert_eq!(tools.iter().map(|e| (e.name.as_str(), e.switch.as_ref().map(|s| s.on))).collect::<Vec<_>>(), [("read", Some(true)), ("bash", Some(false))]);
        assert_eq!(tools[0].full.as_deref(), Some("The schema is recorded when the session starts."));
        let skills = draft_skill_entries(&answer, &off, "p1");
        assert_eq!(skills[0].switch.as_ref().map(|s| s.on), Some(false));
        assert_eq!(skills[0].switch.as_ref().map(|s| s.locked), Some(false));
        let mcp = draft_mcp_entries(&answer, &off, "p1");
        assert_eq!(mcp[0].meta, ["3 tools", "on"]);
    }

    #[test]
    fn row_facts_include_definition_tokens_scope_and_switch_state() {
        let a = json!({"tools":["read", "bash"], "details":{"tools":{"read":{"description":"Read", "parameters":{}}}},
            "skills":[{"name":"pdf", "scope":"project", "state":"on"}],
            "mcp":[{"server":"git", "tools":3, "state":"on"}]});
        let off = vec!["bash".into(), "skill:pdf".into(), "mcp:git".into()];
        let tools = draft_tool_entries(&a, &off);
        assert!(tools[0].meta[0].starts_with('~') && tools[0].meta[0].ends_with(" tok"));
        assert_eq!(tools[0].meta[1], "on");
        assert_eq!(tools[1].meta, ["off"]);
        assert_eq!(draft_skill_entries(&a, &off, "p")[0].meta, ["project", "off"]);
        assert_eq!(draft_mcp_entries(&a, &off, "p")[0].meta, ["3 tools", "off"]);
    }

    #[test]
    fn tool_order_keeps_disabled_tools_in_place_and_appends_unlisted_names() {
        let off = vec!["bash".to_owned(), "extra-off".to_owned(), "skill:pdf".to_owned()];
        let draft = json!({"snapshot":{"tool_order":["read", "bash", "write"]}, "tools":["read", "write", "extra-active"]});
        let started = json!({"tool_order":["read", "bash", "write"], "tools":["read", "write", "extra-active"]});
        let session = Session { tools: vec!["live".into(), "read".into()], disabled_tools: off.clone(), ..Default::default() };
        let names = |entries: Vec<Entry>| entries.into_iter().map(|e| (e.name, e.switch.unwrap().on)).collect::<Vec<_>>();
        assert_eq!(names(draft_tool_entries(&draft, &off)), [("read".into(), true), ("bash".into(), false), ("write".into(), true), ("extra-active".into(), true), ("extra-off".into(), false)]);
        assert_eq!(names(started_tool_entries(&started, &session)), [("read".into(), true), ("bash".into(), false), ("write".into(), true), ("extra-active".into(), true), ("live".into(), true), ("extra-off".into(), false)]);
        let legacy = json!({"tools":["read", "write"]});
        assert_eq!(names(draft_tool_entries(&legacy, &off)).into_iter().map(|(name, _)| name).collect::<Vec<_>>(), ["read", "write", "bash", "extra-off"]);
        assert_eq!(names(started_tool_entries(&legacy, &session)).into_iter().map(|(name, _)| name).collect::<Vec<_>>(), ["read", "write", "live", "bash", "extra-off"]);
    }

    #[test]
    fn skill_and_mcp_switches_do_not_reorder_entries() {
        let a = json!({"skills":[{"name":"first"},{"name":"second"}], "mcp":[{"server":"one"},{"server":"two"}]});
        let names = |entries: Vec<Entry>| entries.into_iter().map(|e| e.name).collect::<Vec<_>>();
        let off = vec!["skill:first".to_owned(), "mcp:one".to_owned()];
        assert_eq!(names(draft_skill_entries(&a, &[], "p")), names(draft_skill_entries(&a, &off, "p")));
        assert_eq!(names(draft_mcp_entries(&a, &[], "p")), names(draft_mcp_entries(&a, &off, "p")));
        let mut session = Session { skills: vec![skill("first", "on", false), skill("second", "on", false)], mcp: vec![McpRow { server: "one".into(), state: "on".into(), ..Default::default() }, McpRow { server: "two".into(), state: "on".into(), ..Default::default() }], ..Default::default() };
        let skills = names(started_skill_entries(&session));
        let mcp = names(started_mcp_entries(&session));
        session.disabled_tools = off;
        assert_eq!(skills, names(started_skill_entries(&session)));
        assert_eq!(mcp, names(started_mcp_entries(&session)));
    }
}
