//! The starting-context card, shared by a started session's frozen header and the new-session
//! preview (NSH's `StartingContext` / `previewSections`). Each section opens to an entry list for
//! tools, skills and MCP servers: a state marker, a fold, the name and facts, the description, and
//! the entry's details (a tool's schema or a skill's body) under it once opened. A draft's markers
//! are live switches; a started header's are the frozen state.

use rune::{El, ScrollSpec, col, el, row, text};
use serde_json::Value;

use crate::app::State;
use crate::entry_list::{self, Entry};
use crate::fmt;
use crate::inventory;
use crate::model::Session;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, MONO};

pub struct CtxSection {
    pub key: &'static str,
    pub title: String,
    pub count: Option<usize>,
    pub tokens: Option<u64>,
    pub meta: String,
    pub detail: String,
    pub entries: Vec<Entry>,
    /// Tools, skills and MCP render as an entry list; the prompt and instruction file as text.
    pub inventory: bool,
}

fn est(s: &str) -> u64 { (s.chars().count() as u64).div_ceil(4) }

fn instruction(st: &Value) -> CtxSection {
    let file = &st["instruction_file"];
    let path = file.get("path").and_then(Value::as_str).unwrap_or_default();
    let status = match file.get("status").and_then(Value::as_str) {
        Some("loaded") => "loaded".to_owned(),
        Some("missing") => "not found".to_owned(),
        Some(other) => other.replace('_', " "),
        None => "not read".to_owned(),
    };
    let base = path.rsplit('/').find(|x| !x.is_empty()).unwrap_or("AGENTS.md").to_owned();
    CtxSection {
        key: "instructions",
        title: base,
        count: None,
        tokens: file.get("bytes").and_then(Value::as_u64).map(|b| b.div_ceil(4)),
        meta: [status, path.to_owned()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · "),
        detail: file.get("content").and_then(Value::as_str).map_or_else(|| serde_json::to_string_pretty(file).unwrap_or_default(), str::to_owned),
        entries: Vec::new(),
        inventory: false,
    }
}

/// A started session's sections (NSH's `startingSections`): the frozen snapshot's prompt, instruction
/// file, tools and recorded schemas, plus the session's own skills and MCP rows and their switches.
pub fn started_sections(st: &Value, session: Option<&Session>) -> (Vec<CtxSection>, u64) {
    let sys = st.get("system_prompt").and_then(Value::as_str).unwrap_or_default();
    let schemas = st.get("tool_definitions").filter(|d| d.as_object().is_some_and(|o| !o.is_empty()));
    let sys_tokens = est(sys);
    let tool_tokens = schemas.map_or(0, |d| est(&d.to_string()));
    let (tools, skills, mcp) = match session {
        Some(session) => (inventory::started_tool_entries(st, session), inventory::started_skill_entries(session), inventory::started_mcp_entries(session)),
        None => (Vec::new(), Vec::new(), Vec::new()),
    };
    let mut sections = vec![
        CtxSection { key: "system", title: "System prompt".into(), count: None, tokens: Some(sys_tokens), meta: String::new(),
            detail: if sys.is_empty() { "No system prompt was recorded.".into() } else { sys.to_owned() }, entries: Vec::new(), inventory: false },
        instruction(st),
        CtxSection { key: "tools", title: "Tools".into(), count: Some(tools.len()), tokens: (tool_tokens > 0).then_some(tool_tokens),
            meta: inventory::off_meta(&tools, ""), detail: "Nothing here.".into(), entries: tools, inventory: true },
        CtxSection { key: "skills", title: "Skills".into(), count: Some(skills.len()), tokens: None,
            meta: inventory::off_meta(&skills, "none"), detail: "No skills found.".into(), entries: skills, inventory: true },
        CtxSection { key: "mcp", title: "MCP".into(), count: Some(mcp.len()), tokens: None,
            meta: inventory::off_meta(&mcp, ""), detail: "No servers found.".into(), entries: mcp, inventory: true },
    ];
    if st["workspace"].get("active").and_then(Value::as_bool) == Some(true) {
        sections.push(CtxSection { key: "workspace", title: "Workspace tools".into(), count: None, tokens: None, meta: "active".into(),
            detail: serde_json::to_string_pretty(&st["workspace"]).unwrap_or_default(), entries: Vec::new(), inventory: false });
    }
    (sections, sys_tokens + tool_tokens)
}

/// The new-session preview's sections, from Core's `POST /api/draft/context` answer (plan K4). Every
/// count is Core's plan; `off` is the draft's `disabled_tools`.
pub fn draft_sections(a: &Value, off: &[String], project: &str) -> (Vec<CtxSection>, u64) {
    let parts = &a["parts"];
    let tok = |k: &str| parts.get(k).and_then(Value::as_u64);
    let tools = inventory::draft_tool_entries(a, off);
    let skills = inventory::draft_skill_entries(a, off, project);
    let mcp = inventory::draft_mcp_entries(a, off, project);
    let sys = a["details"]["system_prompt"].as_str().unwrap_or_default();
    let sys_tokens = est(sys);
    let tool_tokens = a["details"]["tools"].as_object().filter(|o| !o.is_empty())
        .map_or_else(|| tok("tools").unwrap_or(0), |_| est(&a["details"]["tools"].to_string()));
    let instruction_section = instruction(&serde_json::json!({"instruction_file": a["details"]["instruction_file"]}));
    let sections = vec![
        CtxSection { key: "system", title: "System prompt".into(), count: None, tokens: Some(sys_tokens), meta: String::new(),
            detail: a["details"]["system_prompt"].as_str().unwrap_or("No system prompt was returned.").to_owned(), entries: Vec::new(), inventory: false },
        instruction_section,
        CtxSection { key: "tools", title: "Tools".into(), count: Some(tools.len()), tokens: (tool_tokens > 0).then_some(tool_tokens),
            meta: inventory::off_meta(&tools, ""), detail: "Nothing here.".into(), entries: tools, inventory: true },
        CtxSection { key: "skills", title: "Skills".into(), count: Some(skills.len()), tokens: None,
            meta: inventory::off_meta(&skills, "none"), detail: "No skills found.".into(), entries: skills, inventory: true },
        CtxSection { key: "mcp", title: "MCP".into(), count: Some(mcp.len()), tokens: None,
            meta: inventory::off_meta(&mcp, ""), detail: "No servers found.".into(), entries: mcp, inventory: true },
    ];
    (sections, sys_tokens + tool_tokens)
}

fn grid_columns(width: f32, count: usize) -> usize {
    ((width / 150.0) as usize).clamp(1, 4).min(count.max(1))
}

fn grid(sec: &CtxSection, width: f32, read_only: bool, t: &Tokens) -> El {
    let columns = grid_columns(width, sec.entries.len());
    let rows = sec.entries.len().div_ceil(columns);
    let mut grid = row().key(format!("grid:{}", sec.key)).w_full().gap(4.0);
    for column in 0..columns {
        let mut c = col().grow(1.0).shrink().min_w(0.0);
        for e in sec.entries.iter().skip(column * rows).take(rows) {
            let mut line = row().w_full().min_w(0.0).min_h(24.0).center_y().gap(4.0);
            if let Some(sw) = &e.switch {
                let mut marker = el().key(format!("grid-sw:{}", inventory::disabled_key(e.kind, &e.name)))
                    .w(20.0).h(24.0).center().shrink().role("switch")
                    .label(format!("{} {}", e.name, if sw.on { "on" } else { "off" }))
                    .child(text(if sw.on { "●" } else { "○" }).font(BASE).color(t.muted));
                if sw.interactive && !read_only {
                    let (kind, name, locked) = (e.kind, e.name.clone(), sw.locked);
                    marker = marker.hover_fill(t.hover).on_press(move |s: &mut State| inventory::toggle(s, kind, &name, locked));
                }
                line = line.child(marker);
            }
            line = line.child(text(e.name.clone()).font(BASE).color(t.text).truncate().shrink().min_w(0.0));
            if !e.description.is_empty() { line = line.help(e.description.clone()); }
            c = c.child(line);
        }
        grid = grid.child(c);
    }
    grid
}

fn card(s: &State, secs: &[CtxSection], total: u64, window: u64, read_only: bool, scope: &str, t: &Tokens) -> El {
    let width = s.context_widths.get(scope).copied().unwrap_or(600.0);
    let scope = scope.to_owned();
    let mut c = col().w_full().px(16.0).pt(4.0).pb(8.0).gap(2.0).border_sides([0.0, 0.0, 1.0, 0.0], t.border.alpha(0.5))
        .on_layout_tx(move |s: &mut State, [_, _, w, _], tx: &mut rune::Tx| {
            let old = s.context_widths.insert(scope.clone(), w);
            if old.is_some_and(|old| grid_columns(old - 32.0, usize::MAX) == grid_columns(w - 32.0, usize::MAX)) { tx.live_only(); }
            else { s.model.bump(); }
        });
    for sec in secs {
        let (heading, open) = head(s, sec, "ctx", t);
        c = c.child(heading);
        if matches!(sec.key, "tools" | "skills") && !sec.entries.is_empty() {
            c = c.child(grid(sec, width - 32.0, read_only, t));
        }
        if open { c = c.child(section_body(s, sec, "ctx", true, read_only, t)); }
    }
    let mut row = row().key("total").gap(8.0).center_y()
        .child(text("total").font(BASE_MED).color(t.secondary))
        .child(text(format!("~{}", crate::pickers::thousands(total))).font(BASE).color(t.secondary));
    if window > 0 {
        let pct = total as f64 / window as f64 * 100.0;
        row = row.child(text(if pct > 0.0 && pct < 0.1 { "· <0.1%".to_owned() } else { format!("· {pct:.1}%") }).font(BASE).color(t.muted));
    }
    c.child(row)
}

fn head(s: &State, sec: &CtxSection, prefix: &str, t: &Tokens) -> (El, bool) {
    let key = format!("{prefix}:{}", sec.key);
    let open = s.is_open(&key, false);
    let k2 = key.clone();
    let mut r = row().key(key.clone()).w_full().min_h(24.0).gap(6.0).center_y().radius(3.0).hover_fill(t.hover)
        .role("button").label(format!("View {} details", sec.title))
        .child(text(sec.title.clone()).font(BASE_MED).color(t.secondary));
    if let Some(count) = sec.count { r = r.child(text(format!("[{count}]")).font(BASE).color(t.muted)); }
    if let Some(n) = sec.tokens { r = r.child(text(format!("~{}", crate::pickers::ctx_tokens(n))).font(BASE).color(t.secondary)); }
    if !sec.meta.is_empty() && (sec.tokens.is_none() || sec.meta.ends_with(" off")) {
        r = r.child(text(sec.meta.clone()).font(BASE).color(t.muted).truncate_middle().shrink().min_w(0.0).pl(4.0));
    }
    (r.on_press(move |s: &mut State| s.toggle(&k2)), open)
}

fn section_body(s: &State, sec: &CtxSection, prefix: &str, switches: bool, read_only: bool, t: &Tokens) -> El {
    if !sec.inventory {
        let body = if sec.detail.trim().is_empty() { "Nothing here.".to_owned() } else { fmt::preview(&sec.detail, 20_000) };
        return col().key(format!("{prefix}:{}-body", sec.key)).w_full().max_h(320.0).scroll(ScrollSpec::default()).radius(4.0)
            .fill(t.panel).padding(10.0).mb(4.0)
            .child(text(body).font(MONO).color(t.secondary).wrap().selectable(true));
    }
    if sec.entries.is_empty() {
        return col().key(format!("{prefix}:{}-body", sec.key)).w_full().radius(4.0).fill(t.panel).padding(10.0).mb(4.0)
            .child(text(sec.detail.clone()).font(BASE).color(t.muted));
    }
    let scope = format!("{prefix}-entry:{}", sec.key);
    col().key(format!("{prefix}:{}-body", sec.key)).w_full().max_h(320.0).scroll(ScrollSpec::default()).radius(4.0)
        .fill(t.panel).padding(6.0).mb(4.0)
        .child(entry_list::view(s, &sec.entries, &scope, switches, read_only, Some(crate::theme::kit(s.dark.unwrap_or(true))), t))
}

/// The fixed header a started session opens with: one line per section (opening to its entries or
/// text), then the total and the worktree line.
pub fn starting_card(s: &State, session_id: &str, st: &Value, window: u64, t: &Tokens) -> El {
    let session = s.model.sessions.get(session_id);
    let (secs, total) = started_sections(st, session);
    let mut c = col().w_full();
    if st.get("origin").and_then(Value::as_str) == Some("reconstructed") {
        c = c.child(text("reconstructed").font(BASE).color(t.warning).key("recon"));
    }
    c = c.child(card(s, &secs, total, window, true, session_id, t));
    if let Some((text_body, warning)) = session.and_then(worktree_status) {
        c = c.child(text(text_body).font(BASE).color(if warning { t.warning } else { t.muted }).key("context-worktree-status"));
    }
    c
}

/// The fixed header's worktree line (NSH's `worktreeStatus`).
pub fn worktree_status(session: &Session) -> Option<(String, bool)> {
    let request = session.worktree_request.as_ref()?;
    match request.get("state").and_then(Value::as_str) {
        Some("entered") => {
            let branch = request.get("entered_branch").and_then(Value::as_str).filter(|b| !b.is_empty()).unwrap_or("detached");
            Some((format!("⌥ {branch} · worktree entered"), false))
        }
        Some("not_entered") => Some(("⌥ new worktree requested · not entered".into(), true)),
        _ => Some(("⌥ new worktree requested".into(), false)),
    }
}

fn switch(on: bool, locked: bool, t: &Tokens) -> El {
    let knob = el().size(12.0, 12.0).radius(6.0).fill(if on { t.on_accent } else { t.muted });
    let r = row().w(28.0).h(16.0).px(2.0).center_y().radius(8.0).fill(if on { t.accent } else { t.panel }).border(1.0, if on { t.accent } else { t.border_strong });
    let r = if on { r.justify_end() } else { r };
    r.opacity(if locked { 0.45 } else { 1.0 }).child(knob)
}

/// The new-session preview card at the top of the empty state.
pub fn draft_card(s: &State, t: &Tokens) -> El {
    let dc = &s.draft_ctx;
    let mut c = col().key("draft-context").w_full().gap(2.0);
    let Some(a) = &dc.answer else {
        let msg = dc.error.clone().map(|e| format!("Could not read the starting context: {e}")).unwrap_or_else(|| "Loading the starting context…".into());
        return c.child(text(msg).font(BASE).color(if dc.error.is_some() { t.error } else { t.muted }).key("loading"));
    };
    let project = s.project.clone().unwrap_or_default();
    let (secs, used) = draft_sections(a, &dc.disabled, &project);
    let window = a.get("window").and_then(Value::as_u64).unwrap_or(0);
    c = c.child(card(s, &secs, used, window, false, "draft", t));
    if a["worktree"]["available"] == true {
        let on = dc.worktree;
        let mut r = row().key("context-worktree-toggle").w_full().min_h(24.0).gap(8.0).center_y().radius(3.0)
            .hover_fill(t.hover).role("switch").label(format!("Worktree {}", if on { "on" } else { "off" }))
            .child(switch(on, false, t)).child(text("Worktree").font(BASE_MED).color(t.secondary));
        if on {
            if let Some(n) = a["parts"]["worktree"].as_u64() { r = r.child(text(format!("~{}", crate::pickers::ctx_tokens(n))).font(BASE).color(t.secondary)); }
        }
        c = c.child(r.on_press(|s: &mut State| { s.draft_ctx.worktree = !s.draft_ctx.worktree; s.model.bump(); crate::draft_context::ensure(s); }));
        if let Some(notice) = a["worktree"]["notice"].as_str() {
            let notice = notice.to_owned();
            let open = s.is_open("draft:worktree-info", false);
            c = c.child(row().key("context-worktree-info").role("button").label("Worktree details").hover_fill(t.hover)
                .child(text("Worktree details").font(BASE).color(t.muted))
                .on_press(|s: &mut State| s.toggle("draft:worktree-info")));
            if open { c = c.child(text(format!("Turning this on asks the agent to start in a new worktree. Nexus adds this notice to the context before your first message:\n\n{notice}")).font(BASE).color(t.secondary).wrap()); }
        }
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use crate::model::{McpRow, SkillRow};

    fn session() -> Session {
        Session {
            id: "s1".into(), project_id: "p1".into(), tools: vec!["read".into(), "bash".into()],
            disabled_tools: vec!["bash".into(), "skill:old".into()],
            skills: vec![
                SkillRow { name: "pdf".into(), description: "Make PDFs".into(), scope: "project".into(), state: "on".into(), locked: false },
                SkillRow { name: "old".into(), description: "An old one".into(), scope: "global".into(), state: "off".into(), locked: true },
            ],
            mcp: vec![McpRow { server: "git".into(), tools: Some(3), state: "on".into(), ..Default::default() }],
            ..Default::default()
        }
    }

    #[test]
    fn the_fixed_header_lists_what_the_session_started_with_and_what_is_off() {
        let st = json!({"system_prompt": "abcdefgh", "tools": ["read", "bash"], "tool_definitions": {"read": {}, "bash": {}},
            "instruction_file": {"path": "/r/AGENTS.md", "status": "loaded", "bytes": 400, "content": "x"}});
        let (secs, total) = started_sections(&st, Some(&session()));
        assert_eq!(secs.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["System prompt", "AGENTS.md", "Tools", "Skills", "MCP"]);
        assert_eq!(secs[0].tokens, Some(2));
        assert_eq!(secs[1].tokens, Some(100));
        assert_eq!(secs[1].meta, "loaded · /r/AGENTS.md");
        assert_eq!(secs[2].count, Some(2));
        assert_eq!(secs[2].meta, "1 off");
        assert_eq!(secs[3].meta, "1 off");
        assert_eq!(secs[3].entries.len(), 2);
        assert_eq!(secs[4].entries[0].meta, ["3 tools"]);
        assert_eq!(total, 2 + secs[2].tokens.unwrap());
        assert_eq!(crate::pickers::thousands(1234567), "1,234,567");
    }

    #[test]
    fn the_draft_preview_uses_cores_plan_and_keeps_switches_alive() {
        let a = json!({"used": 13425, "window": 1_000_000,
            "parts": {"instructions": 900, "instruction_file": 300, "tools": 4000, "skills": 120, "mcp": 80},
            "details": {"system_prompt": "You are Nexus.", "instruction_file": {"path": "/w/AGENTS.md", "status": "loaded", "content": "rules"}},
            "tool_info": {"read": {"description": "Read a file.\nMore."}},
            "tools": ["read", "bash"],
            "skills": [{"name": "pdf", "state": "on", "locked": false, "description": "Make PDFs"}, {"name": "old", "state": "off", "locked": true}],
            "mcp": [{"server": "git", "state": "on", "locked": false, "tools": 3, "error": null}, {"server": "bad", "state": "unavailable", "locked": true, "error": "no such command"}]});
        let off = vec!["bash".to_owned(), "skill:pdf".to_owned(), "write".to_owned()];
        let (secs, total) = draft_sections(&a, &off, "p1");
        assert_eq!(secs.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["System prompt", "AGENTS.md", "Tools", "Skills", "MCP"]);
        assert_eq!(secs[0].tokens, Some(est("You are Nexus.")));
        let tools: Vec<(&str, Option<bool>)> = secs[2].entries.iter().map(|e| (e.name.as_str(), e.switch.as_ref().map(|s| s.on))).collect();
        assert_eq!(tools, [("read", Some(true)), ("bash", Some(false)), ("write", Some(false))]);
        assert_eq!(secs[2].meta, "2 off");
        assert_eq!(secs[2].entries[0].description, "Read a file.");
        assert_eq!(secs[3].meta, "2 off");
        assert_eq!(secs[3].entries[1].switch.as_ref().map(|s| (s.on, s.locked)), Some((false, false)), "a draft can switch its own rows");
        assert_eq!(secs[4].entries[1].error.as_deref(), Some("no such command"));
        assert_eq!(secs[4].entries[0].meta, ["3 tools"]);
        assert_eq!(total, est("You are Nexus.") + 4000);
    }

    #[test]
    fn grid_uses_up_to_four_columns_and_falls_back_at_narrow_widths() {
        assert_eq!(grid_columns(600.0, 10), 4);
        assert_eq!(grid_columns(450.0, 10), 3);
        assert_eq!(grid_columns(250.0, 10), 1);
        assert_eq!(grid_columns(600.0, 2), 2);
        let rows = 10usize.div_ceil(grid_columns(600.0, 10));
        assert_eq!((0..4).map(|c| (c * rows..(c * rows + rows).min(10)).collect::<Vec<_>>()).collect::<Vec<_>>(),
            [vec![0, 1, 2], vec![3, 4, 5], vec![6, 7, 8], vec![9]]);
    }

    #[test]
    fn the_worktree_line_matches_nsh() {
        let mut s = session();
        assert_eq!(worktree_status(&s), None);
        s.worktree_request = Some(json!({"state": "requested"}));
        assert_eq!(worktree_status(&s), Some(("⌥ new worktree requested".into(), false)));
        s.worktree_request = Some(json!({"state": "entered", "entered_branch": "feat/x"}));
        assert_eq!(worktree_status(&s), Some(("⌥ feat/x · worktree entered".into(), false)));
        s.worktree_request = Some(json!({"state": "entered"}));
        assert_eq!(worktree_status(&s), Some(("⌥ detached · worktree entered".into(), false)));
        s.worktree_request = Some(json!({"state": "not_entered"}));
        assert_eq!(worktree_status(&s), Some(("⌥ new worktree requested · not entered".into(), true)));
    }
}
