//! The new-session view's starting-context preview (NSH `newsession.tsx`, plan K4): Core plans the session the way
//! creation does (`POST /api/draft/context`) and answers with the first request it would send, so every line here
//! is what the model will receive, not a client guess. Tools, skills and MCP servers switch off in the draft
//! (`disabled_tools`, sent when the session is created); the answer is asked again whenever the draft changes.

use rune::{El, ScrollSpec, Tx, col, el, row, text};
use serde_json::{Value, json};

use crate::app::State;
use crate::model::Conn;
use crate::net;
use crate::pickers::{ctx_tokens, thousands};
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, MONO};

#[derive(Default)]
pub struct DraftCtx {
    pub worktree: bool,
    /// `disabled_tools` of the draft: tool names, `skill:<name>`, `mcp:<server>`.
    pub disabled: Vec<String>,
    /// Core's last answer (kept while a changed draft is asked again, so rows do not blink).
    pub answer: Option<Value>,
    pub error: Option<String>,
    asked: Option<String>,
    seq: u64,
}

/// The `disabled_tools` key of a switch.
pub fn disabled_key(kind: &str, name: &str) -> String { if kind == "tool" { name.to_owned() } else { format!("{kind}:{name}") } }

/// The request body for the draft, or `None` without a project.
pub fn body(s: &State) -> Option<Value> {
    let project = s.project.as_ref()?;
    let d = &s.draft_choice;
    let mut b = json!({"project": project, "disabled_tools": s.draft_ctx.disabled});
    if s.draft_ctx.worktree { b["worktree"] = json!(true); }
    if !d.agent.is_empty() { b["agent"] = json!(d.agent); }
    if !d.model.is_empty() { b["model"] = json!(d.model); }
    if !d.effort.is_empty() { b["effort"] = json!(d.effort); }
    Some(b)
}

/// Whether the new-session view is what the user is looking at.
fn showing(s: &State) -> bool {
    s.model.selected().is_none() && s.project.is_some() && s.centre == crate::app::Centre::Session && s.conn == Conn::Live
        && s.layout.focused().active_tab().is_none() && !s.is_phone()
}

/// Ask Core for the draft's context when the view shows and the draft differs from what was last asked.
pub fn ensure(s: &mut State) {
    if !showing(s) { return; }
    let Some(b) = body(s) else { return };
    let key = b.to_string();
    if s.draft_ctx.asked.as_deref() == Some(key.as_str()) { return; }
    s.draft_ctx.asked = Some(key);
    s.draft_ctx.seq += 1;
    let seq = s.draft_ctx.seq;
    net::send(&s.handle, "POST", "/api/draft/context", Some(b), move |s: &mut State, r, _| {
        if s.draft_ctx.seq != seq { return; }
        match r {
            Ok(v) => { s.draft_ctx.answer = Some(v); s.draft_ctx.error = None; }
            Err(e) => s.draft_ctx.error = Some(e),
        }
        s.model.bump();
    });
}

/// Switch one tool, skill or server in the draft.
pub fn toggle(s: &mut State, key: String) {
    let d = &mut s.draft_ctx.disabled;
    if let Some(at) = d.iter().position(|k| *k == key) { d.remove(at); } else { d.push(key); }
    s.model.bump();
    ensure(s);
}

/// A new session was created (or the view reset): the draft starts over.
pub fn reset(s: &mut State) {
    s.draft_ctx = DraftCtx::default();
}

/// One switchable line.
struct Entry { kind: &'static str, name: String, on: bool, locked: bool, note: String }

struct Sec { key: &'static str, title: String, count: Option<usize>, tokens: Option<u64>, meta: String, detail: String, entries: Vec<Entry> }

fn rows(a: &Value, key: &str) -> Vec<Value> { a.get(key).and_then(Value::as_array).cloned().unwrap_or_default() }

/// The sections of Core's answer in NSH's order; `off` is the draft's `disabled_tools`.
fn sections(a: &Value, off: &[String]) -> Vec<Sec> {
    let parts = &a["parts"];
    let tok = |k: &str| parts.get(k).and_then(Value::as_u64);
    let file = &a["details"]["instruction_file"];
    let path = file.get("path").and_then(Value::as_str).unwrap_or_default();
    let status = match file.get("status").and_then(Value::as_str) { Some("loaded") => "loaded".to_owned(), Some("missing") => "not found".into(), Some(o) => o.replace('_', " "), None => "not read".into() };
    let base = path.rsplit('/').find(|x| !x.is_empty()).unwrap_or("AGENTS.md").to_owned();
    let info = &a["tool_info"];
    let desc = |name: &str| info.get(name).and_then(|i| i.get("description")).and_then(Value::as_str).unwrap_or_default().lines().next().unwrap_or_default().to_owned();
    let mut names: Vec<String> = a["tools"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    // A tool switched off stays listed (Core replans without it) so it can be switched back on.
    for k in off.iter().filter(|k| !k.contains(':')) { if !names.contains(k) { names.push(k.clone()); } }
    let tools: Vec<Entry> = names.iter().map(|n| Entry { kind: "tool", name: n.clone(), on: !off.contains(n), locked: false, note: desc(n) }).collect();
    let skills: Vec<Entry> = rows(a, "skills").iter().map(|r| {
        let name = r["name"].as_str().unwrap_or_default().to_owned();
        Entry { kind: "skill", on: r["state"].as_str() == Some("on") && !off.contains(&disabled_key("skill", &name)), locked: r["locked"] == true,
            note: r["description"].as_str().unwrap_or_default().lines().next().unwrap_or_default().to_owned(), name }
    }).collect();
    let servers: Vec<Entry> = rows(a, "mcp").iter().map(|r| {
        let name = r["server"].as_str().unwrap_or_default().to_owned();
        let note = match (r["error"].as_str(), r["tools"].as_u64()) { (Some(e), _) => format!("unavailable: {e}"), (None, Some(n)) => format!("{n} tools"), _ => String::new() };
        Entry { kind: "mcp", on: r["state"].as_str() == Some("on") && !off.contains(&disabled_key("mcp", &name)), locked: r["locked"] == true, note, name }
    }).collect();
    let off_meta = |e: &[Entry], none: &str| { let n = e.iter().filter(|x| !x.on).count(); if e.is_empty() { none.to_owned() } else if n > 0 { format!("{n} off") } else { String::new() } };
    vec![
        Sec { key: "system", title: "System prompt".into(), count: None, tokens: tok("instructions"), meta: String::new(), entries: vec![],
            detail: a["details"]["system_prompt"].as_str().unwrap_or("No system prompt was returned.").to_owned() },
        Sec { key: "instructions", title: base.clone(), count: None, tokens: tok("instruction_file"), entries: vec![],
            meta: [status, path.to_owned()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · "),
            detail: file.get("content").and_then(Value::as_str).unwrap_or("The project instruction file is not part of this context.").to_owned() }
        ,
        Sec { key: "tools", title: "Tools".into(), count: Some(tools.len()), tokens: tok("tools"), meta: off_meta(&tools, ""), detail: String::new(), entries: tools },
        Sec { key: "skills", title: "Skills".into(), count: Some(skills.len()), tokens: tok("skills"), meta: off_meta(&skills, "none"), detail: String::new(), entries: skills },
        Sec { key: "mcp", title: "MCP".into(), count: Some(servers.len()), tokens: tok("mcp"), meta: off_meta(&servers, ""), detail: String::new(), entries: servers },
    ]
}

fn switch(on: bool, locked: bool, t: &Tokens) -> El {
    let knob = el().size(12.0, 12.0).radius(6.0).fill(if on { t.on_accent } else { t.muted });
    let r = row().w(28.0).h(16.0).px(2.0).center_y().radius(8.0).fill(if on { t.accent } else { t.panel }).border(1.0, if on { t.accent } else { t.border_strong });
    let r = if on { r.justify_end() } else { r };
    r.opacity(if locked { 0.45 } else { 1.0 }).child(knob)
}

/// The preview card at the top of the new-session view.
pub fn card(s: &State, t: &Tokens) -> El {
    let dc = &s.draft_ctx;
    let mut c = col().key("draft-context").w_full().pt(16.0).gap(2.0);
    let Some(a) = &dc.answer else {
        let msg = dc.error.clone().map(|e| format!("Could not read the starting context: {e}")).unwrap_or_else(|| "Loading the starting context…".into());
        return c.child(text(msg).font(BASE).color(if dc.error.is_some() { t.error } else { t.muted }).key("loading"));
    };
    let secs = sections(a, &dc.disabled);
    for sec in secs {
        let key = format!("draft:{}", sec.key);
        let open = s.is_open(&key, false);
        let k2 = key.clone();
        let mut head = row().key(key.clone()).w_full().min_h(24.0).gap(6.0).center_y().radius(3.0).hover_fill(t.hover).role("button").label(format!("View {} details", sec.title))
            .child(text(sec.title.clone()).font(BASE_MED).color(t.secondary));
        if let Some(n) = sec.count { head = head.child(text(format!("[{n}]")).font(BASE).color(t.muted)); }
        if let Some(n) = sec.tokens { head = head.child(text(format!("~{}", ctx_tokens(n))).font(BASE).color(t.secondary)); }
        if !sec.meta.is_empty() { head = head.child(text(sec.meta.clone()).font(BASE).color(t.muted).truncate_middle().shrink().min_w(0.0).pl(4.0)); }
        c = c.child(head.on_press(move |s: &mut State| s.toggle(&k2)));
        if !open { continue; }
        if sec.entries.is_empty() && sec.detail.is_empty() { c = c.child(text("Nothing here.").font(BASE).color(t.muted).pl(8.0)); }
        let mut list = col().key(format!("{key}-body")).w_full().max_h(320.0).scroll(ScrollSpec::default()).radius(4.0).fill(t.panel).padding(8.0).mb(4.0).gap(2.0);
        if sec.entries.is_empty() {
            list = list.child(text(crate::fmt::preview(&sec.detail, 20_000)).font(MONO).color(t.secondary).wrap().selectable(true));
        }
        for e in sec.entries {
            let id = disabled_key(e.kind, &e.name);
            let (locked, name) = (e.locked, e.name.clone());
            let mut r = row().key(format!("sw:{id}")).w_full().min_h(26.0).gap(8.0).center_y().radius(3.0).role("switch").label(format!("{} {}", e.name, if e.on { "on" } else { "off" })).hover_fill(t.hover)
                .child(switch(e.on, e.locked, t))
                .child(text(e.name.clone()).font(BASE).color(if e.on { t.text } else { t.muted }));
            if !e.note.is_empty() { r = r.child(text(e.note).font(BASE).color(t.muted).truncate().shrink().min_w(0.0)); }
            list = list.child(r.on_press_tx(move |s: &mut State, _: &mut Tx| {
                if locked { s.notice = Some("Available in a new session.".into()); } else { let _ = &name; toggle(s, id.clone()); }
            }));
        }
        c = c.child(list);
    }
    if a["worktree"]["available"] == true {
        let on = dc.worktree;
        let mut r = row().key("context-worktree-toggle").w_full().min_h(24.0).gap(8.0).center_y().radius(3.0)
            .hover_fill(t.hover).role("switch").label(format!("Worktree {}", if on { "on" } else { "off" }))
            .child(switch(on, false, t)).child(text("Worktree").font(BASE_MED).color(t.secondary));
        if on {
            if let Some(n) = a["parts"]["worktree"].as_u64() { r = r.child(text(format!("~{}", ctx_tokens(n))).font(BASE).color(t.secondary)); }
        }
        c = c.child(r.on_press(|s: &mut State| { s.draft_ctx.worktree = !s.draft_ctx.worktree; s.model.bump(); ensure(s); }));
        if let Some(notice) = a["worktree"]["notice"].as_str() {
            let notice = notice.to_owned();
            let open = s.is_open("draft:worktree-info", false);
            c = c.child(row().key("context-worktree-info").role("button").label("Worktree details").hover_fill(t.hover)
                .child(text("Worktree details").font(BASE).color(t.muted))
                .on_press(|s: &mut State| s.toggle("draft:worktree-info")));
            if open { c = c.child(text(format!("Turning this on asks the agent to start in a new worktree. Nexus adds this notice to the context before your first message:\n\n{notice}")).font(BASE).color(t.secondary).wrap()); }
        }
    }
    let used = a.get("used").and_then(Value::as_u64).unwrap_or(0);
    let window = a.get("window").and_then(Value::as_u64).unwrap_or(0);
    let mut total = row().key("total").gap(8.0).center_y()
        .child(text("total").font(BASE_MED).color(t.secondary))
        .child(text(format!("~{}", thousands(used))).font(BASE).color(t.secondary));
    if window > 0 {
        let pct = used as f64 / window as f64 * 100.0;
        total = total.child(text(if pct > 0.0 && pct < 0.1 { "· <0.1%".to_owned() } else { format!("· {pct:.1}%") }).font(BASE).color(t.muted));
    }
    c.child(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer() -> Value {
        json!({"used": 13425, "window": 1_000_000,
            "parts": {"instructions": 900, "instruction_file": 300, "tools": 4000, "skills": 120, "mcp": 80},
            "details": {"system_prompt": "You are Nexus.", "instruction_file": {"path": "/w/AGENTS.md", "status": "loaded", "content": "rules"}},
            "tool_info": {"read": {"description": "Read a file.\nMore."}},
            "tools": ["read", "bash"],
            "skills": [{"name": "pdf", "state": "on", "locked": false, "description": "Make PDFs"}, {"name": "old", "state": "off", "locked": true}],
            "mcp": [{"server": "git", "state": "on", "locked": false, "tools": 3, "error": null}, {"server": "bad", "state": "off", "locked": true, "error": "no such command"}]})
    }

    #[test]
    fn the_preview_lists_what_core_planned_with_its_counts_and_switches() {
        let secs = sections(&answer(), &["bash".to_owned(), "skill:pdf".to_owned(), "write".to_owned()]);
        let titles: Vec<&str> = secs.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["System prompt", "AGENTS.md", "Tools", "Skills", "MCP"]);
        assert_eq!(secs[0].tokens, Some(900));
        assert_eq!(secs[1].meta, "loaded · /w/AGENTS.md");
        // Tools keep one that is switched off (and not in Core's list) so it can come back.
        let tools: Vec<(&str, bool)> = secs[2].entries.iter().map(|e| (e.name.as_str(), e.on)).collect();
        assert_eq!(tools, [("read", true), ("bash", false), ("write", false)]);
        assert_eq!(secs[2].meta, "2 off");
        assert_eq!(secs[2].entries[0].note, "Read a file.");
        assert_eq!(secs[3].entries.iter().map(|e| (e.on, e.locked)).collect::<Vec<_>>(), [(false, false), (false, true)]);
        assert_eq!(secs[3].meta, "2 off");
        assert_eq!(secs[4].entries[1].note, "unavailable: no such command");
        assert_eq!(secs[4].entries[0].note, "3 tools");
    }

    #[test]
    fn switch_keys_follow_the_disabled_tools_convention() {
        assert_eq!(disabled_key("tool", "bash"), "bash");
        assert_eq!(disabled_key("skill", "pdf"), "skill:pdf");
        assert_eq!(disabled_key("mcp", "git"), "mcp:git");
    }
}
