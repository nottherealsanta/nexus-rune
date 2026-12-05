//! The composer's inline pickers (model, agent, reasoning effort; NSH's `openInlinePicker`) and the
//! starting-context card at the top of a session (NSH's `StartingContext`, fixed form).

use rune::{El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, row, text};
use rune_kit::{Kit, TextInput};
use serde_json::{Value, json};

use crate::app::State;
use crate::fmt;
use crate::net;
use crate::panes::fuzzy;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META, MONO};

/// What the new-session view sends with the session it creates; empty fields follow Core's defaults.
#[derive(Clone, Debug, Default)]
pub struct DraftChoice {
    pub agent: String,
    pub model: String,
    pub effort: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind { Model, Agent, Effort }

#[derive(Clone, Debug)]
pub struct PickItem {
    pub id: String,
    pub label: String,
    pub hint: String,
    pub detail: Vec<String>,
}

pub struct Picker {
    pub kind: Kind,
    pub query: TextEdit,
    pub idx: usize,
    pub items: Vec<PickItem>,
    pub note: Option<String>,
}

/// The composer's agent, model and effort: the open session's, else the draft's.
pub fn current(s: &State) -> (String, String, String) {
    match s.model.selected().and_then(|id| s.model.sessions.get(id)) {
        Some(x) => (x.agent.clone(), x.model.clone(), x.effort.clone()),
        None => {
            let d = &s.draft_choice;
            (if d.agent.is_empty() { "build".into() } else { d.agent.clone() }, d.model.clone(), d.effort.clone())
        }
    }
}

/// A fresh draft: the default agent and the model Core remembers for it.
pub fn reset_draft(s: &mut State) {
    s.draft_choice = DraftChoice { agent: "build".into(), ..DraftChoice::default() };
    remember_model(s);
}

fn remember_model(s: &mut State) {
    let agent = s.draft_choice.agent.clone();
    net::send(&s.handle, "GET", format!("/api/model/last?agent={agent}"), None, move |s: &mut State, r, _| {
        if s.model.selected().is_some() || s.draft_choice.agent != agent { return; }
        if let Some(m) = r.ok().and_then(|v| v.get("model").and_then(Value::as_str).map(str::to_owned)) { s.draft_choice.model = m; }
    });
}

pub fn open(s: &mut State, kind: Kind, tx: &mut Tx) {
    if s.picker.as_ref().is_some_and(|p| p.kind == kind) { s.picker = None; tx.focus("composer", false); return; }
    let (agent, model, _) = current(s);
    let mut p = Picker { kind, query: TextEdit::new(""), idx: 0, items: Vec::new(), note: None };
    match kind {
        Kind::Model => {
            let child = s.model.selected().and_then(|id| s.model.sessions.get(id)).is_some_and(|x| x.parent_id.is_some());
            for r in &s.catalog_order {
                let Some(c) = s.catalog.get(r).filter(|c| !c.zmx || child) else { continue };
                p.items.push(PickItem {
                    id: r.clone(),
                    label: c.name.clone(),
                    hint: format!("{}{}", c.provider, if *r == model { " · current" } else { "" }),
                    detail: vec![
                        r.clone(),
                        format!("Context: {}", if c.context > 0 { format!("{} tokens", thousands(c.context)) } else { "unknown".into() }),
                        format!("Efforts: {}", if c.efforts.is_empty() { "none listed".into() } else { c.efforts.join(" / ") }),
                    ],
                });
            }
            if p.items.is_empty() { p.note = Some("Nothing to choose from.".into()); }
            p.idx = p.items.iter().position(|i| i.id == model).unwrap_or(0);
        }
        Kind::Effort => {
            let efforts = s.catalog.get(&model).map(|c| c.efforts.clone()).filter(|e| !e.is_empty())
                .unwrap_or_else(|| vec!["low".into(), "medium".into(), "high".into()]);
            p.items = efforts.into_iter().map(|e| PickItem { id: e.clone(), label: e, hint: "reasoning effort".into(), detail: vec![] }).collect();
            p.items.push(PickItem { id: String::new(), label: "(default)".into(), hint: "follow the agent/provider".into(), detail: vec![] });
        }
        Kind::Agent => {
            p.note = Some("loading…".into());
            let project = s.model.selected().and_then(|id| s.model.sessions.get(id)).map(|x| x.project_id.clone()).or_else(|| s.project.clone()).unwrap_or_default();
            let sub = s.model.selected().and_then(|id| s.model.sessions.get(id)).is_some_and(|x| x.parent_id.is_some());
            net::send(&s.handle, "GET", format!("/api/agent?project={project}"), None, move |s: &mut State, r, _| {
                let Some(p) = s.picker.as_mut().filter(|p| p.kind == Kind::Agent) else { return };
                match r {
                    Ok(v) => {
                        p.items = eligible(&v, sub).into_iter().map(|a| {
                            let st = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
                            let name = st("name");
                            PickItem { hint: [st("source"), st("mode")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · "),
                                detail: vec![st("description")], label: name.clone(), id: name }
                        }).collect();
                        p.idx = p.items.iter().position(|i| i.id == agent).unwrap_or(0);
                        p.note = p.items.is_empty().then(|| "Nothing to choose from.".into());
                    }
                    Err(e) => { p.items.clear(); p.note = Some(e); }
                }
            });
        }
    }
    s.picker = Some(p);
    tx.focus("picker-input", false);
}

/// Agents that can own this conversation: `all`, or `primary` for a root and `subagent` for a child.
fn eligible(v: &Value, sub: bool) -> Vec<Value> {
    let mode = if sub { "subagent" } else { "primary" };
    v["agents"].as_array().into_iter().flatten()
        .filter(|a| matches!(a.get("mode").and_then(Value::as_str), Some(m) if m == "all" || m == mode)).cloned().collect()
}

/// Shift+Tab: the next eligible agent, wrapping.
pub fn cycle_agent(s: &mut State) {
    let (agent, _, _) = current(s);
    let project = s.model.selected().and_then(|id| s.model.sessions.get(id)).map(|x| x.project_id.clone()).or_else(|| s.project.clone()).unwrap_or_default();
    let sub = s.model.selected().and_then(|id| s.model.sessions.get(id)).is_some_and(|x| x.parent_id.is_some());
    net::send(&s.handle, "GET", format!("/api/agent?project={project}"), None, move |s: &mut State, r, _| {
        let Ok(v) = r else { return };
        let names: Vec<String> = eligible(&v, sub).iter().filter_map(|a| a.get("name").and_then(Value::as_str).map(str::to_owned)).collect();
        if names.is_empty() { return; }
        let at = names.iter().position(|n| *n == agent).map_or(0, |i| (i + 1) % names.len());
        apply(s, Kind::Agent, names[at].clone());
    });
}

fn shown(p: &Picker) -> Vec<&PickItem> {
    let q = p.query.text.trim();
    p.items.iter().filter(|i| fuzzy(q, &i.label) || fuzzy(q, &i.id)).collect()
}

fn choose(s: &mut State, tx: &mut Tx, id: Option<String>) {
    let Some(p) = s.picker.take() else { return };
    let id = id.or_else(|| { let v = shown(&p); v.get(p.idx.min(v.len().saturating_sub(1))).map(|i| i.id.clone()) });
    tx.focus("composer", false);
    if let Some(id) = id { apply(s, p.kind, id); }
}

/// The cache-warning text of `GET …/switch-cost` (K9), or `None` when nothing cached would be lost.
pub fn switch_warning(cost: &Value) -> Option<String> {
    if cost.get("cache_lost").and_then(Value::as_bool) != Some(true) { return None; }
    let reasons: Vec<&str> = cost["reasons"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let cached = cost.get("cached_tokens").and_then(Value::as_u64).unwrap_or(0);
    Some(format!("{}. The next request starts cold: about {cached} cached tokens are read again at full price.", reasons.join("; ")))
}

/// Apply a choice to the open session, or to the draft. Switching an open session's model or agent first asks Core
/// what it would cost (`switch-cost`, K9) and confirms with the user only when something cached would be lost; a
/// failed check does not block.
pub fn apply(s: &mut State, kind: Kind, value: String) {
    let Some(ses) = s.model.selected().and_then(|id| s.model.sessions.get(id)).cloned() else { return apply_now(s, kind, value) };
    let what = match kind { Kind::Model => "model", Kind::Agent => "agent", Kind::Effort => return apply_now(s, kind, value) };
    if kind == Kind::Agent && ses.agent == value { return; }
    let path = format!("/api/session/{}/switch-cost?{what}={}", ses.id, crate::panes::encode(&value));
    let sid = ses.id.clone();
    net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
        // The open session may have changed while Core answered.
        if s.model.selected() != Some(sid.as_str()) { return; }
        match r.ok().as_ref().and_then(switch_warning) {
            Some(body) => s.confirm = Some(crate::commands::Confirm {
                title: if kind == Kind::Model { "Switch model" } else { "Switch agent" }.into(),
                body, action: "Switch".into(),
                run: crate::commands::ConfirmRun::Switch(kind, value),
            }),
            None => apply_now(s, kind, value),
        }
    });
}

/// Apply a choice to the open session (Core changes it from the next call), or to the draft.
pub fn apply_now(s: &mut State, kind: Kind, value: String) {
    let Some(ses) = s.model.selected().and_then(|id| s.model.sessions.get(id)).cloned() else {
        let d = &mut s.draft_choice;
        match kind {
            Kind::Model => d.model = value,
            Kind::Agent => { if d.agent != value { d.agent = value; remember_model(s); } }
            Kind::Effort => d.effort = value,
        }
        crate::draft_context::ensure(s);
        return;
    };
    let (method, path, body, word) = match kind {
        Kind::Model => ("POST", format!("/api/session/{}/model", ses.id), json!({"model": value}), "Model changed from the next call"),
        Kind::Agent => {
            if ses.agent == value { return; }
            ("POST", format!("/api/session/{}/agent", ses.id), json!({"agent": value}), "Agent changed from the next call")
        }
        Kind::Effort => ("PATCH", format!("/api/session/{}", ses.id), json!({"effort": value}), "Effort changed from the next call"),
    };
    let mut body = body;
    body["expected_revision"] = json!(ses.revision);
    net::send(&s.handle, method, path, Some(body), move |s: &mut State, r, _| match r {
        Ok(v) => {
            // Apply the committed row too, so the composer shows it before the event arrives.
            let row = crate::model::session_of(&v);
            if row.id == ses.id && s.model.sessions.get(&row.id).is_none_or(|x| x.revision <= row.revision) {
                s.model.sessions.insert(row.id.clone(), row);
                s.model.bump();
            }
            s.notice = None;
            let _ = word;
        }
        Err(e) => s.notice = Some(e),
    });
}

fn picker_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(p) = s.picker.as_mut() else { return false };
    let n = shown(p).len();
    match ev.key {
        Key::Down => { p.idx = (p.idx + 1).min(n.saturating_sub(1)); true }
        Key::Up => { p.idx = p.idx.saturating_sub(1); true }
        Key::Enter => { choose(s, tx, None); true }
        Key::Escape => { s.picker = None; tx.focus("composer", false); true }
        _ => false,
    }
}

/// The inline list over the composer: a filter line, the items, the selected item's details.
pub fn picker_view(s: &State, k: &Kit, t: &Tokens) -> Option<El> {
    let p = s.picker.as_ref()?;
    let items = shown(p);
    let idx = p.idx.min(items.len().saturating_sub(1));
    let title = match p.kind { Kind::Model => "Change model", Kind::Agent => "Change agent", Kind::Effort => "Reasoning effort" };
    let input = TextInput::new(&p.query).plain().placeholder("type to filter").label(title).text_style(BASE)
        .on_edit(|s: &mut State| &mut s.picker.as_mut().expect("picker open").query)
        .on_change(|s: &mut State, _| { if let Some(p) = s.picker.as_mut() { p.idx = 0; } })
        .on_key(picker_key)
        .build(k).key("picker-input").grow(1.0).shrink().min_w(0.0);
    let rh = if s.is_phone() { 44.0 } else { 30.0 };
    let mut list = col().w_full();
    if let Some(n) = &p.note { list = list.child(text(n.clone()).font(BASE).color(t.muted).px(12.0).py(8.0).key("note")); }
    else if items.is_empty() { list = list.child(text("No match.").font(BASE).color(t.muted).px(12.0).py(8.0).key("none")); }
    for (i, it) in items.iter().enumerate() {
        let id = it.id.clone();
        let line = row().key(format!("item-{}", it.id)).w_full().h(rh).px(12.0).gap(8.0).center_y().radius(3.0).role("button").label(it.label.clone())
            .child(text(it.label.clone()).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
            .child(text(it.hint.clone()).font(META).color(t.muted))
            .on_press_tx(move |s: &mut State, tx: &mut Tx| choose(s, tx, Some(id.clone())));
        list = list.child(if i == idx { line.fill(t.row_selected) } else { line.hover_fill(t.hover) });
    }
    let mut card = col().w_full().radius(4.0).fill(t.raised).border(1.0, t.border).py(6.0)
        .child(row().key("head").w_full().px(12.0).pb(4.0).gap(8.0).center_y()
            .child(text(title).font(BASE_MED).color(t.text))
            .child(input)
            .child(text(if s.is_phone() { "" } else { "↑↓ move · enter choose · esc close" }).font(META).color(t.muted)))
        .child(col().key("items").w_full().px(4.0).max_h(260.0).scroll(ScrollSpec::default()).child(list));
    if let Some(sel) = items.get(idx).filter(|i| !i.detail.is_empty()) {
        card = card.child(col().key("detail").w_full().px(12.0).pt(6.0).border_sides([1.0, 0.0, 0.0, 0.0], t.border)
            .child(text(sel.detail.join(" · ")).font(META).color(t.muted).wrap()));
    }
    Some(card)
}

// ------------------------------------------------------------------------------- starting context

pub fn thousands(n: u64) -> String {
    let d = n.to_string();
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 { out.push(','); }
        out.push(c);
    }
    out
}

pub fn ctx_tokens(n: u64) -> String { if n >= 1000 { format!("{:.1}K", n as f64 / 1000.0) } else { thousands(n) } }

fn est(s: &str) -> u64 { (s.chars().count() as u64).div_ceil(4) }

pub struct Section {
    pub key: &'static str,
    pub title: String,
    pub count: Option<usize>,
    pub tokens: Option<u64>,
    pub meta: String,
    pub detail: String,
}

/// NSH's `startingSections`: system prompt, the instruction file, tools, skills and MCP, with ~tokens.
pub fn sections(st: &Value) -> (Vec<Section>, u64) {
    let sys = st.get("system_prompt").and_then(Value::as_str).unwrap_or_default();
    let file = &st["instruction_file"];
    let names: Vec<&str> = st["tools"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let schemas = st.get("tool_definitions").filter(|d| d.as_object().is_some_and(|o| !o.is_empty()));
    let sys_tokens = est(sys);
    let tool_tokens = schemas.map_or(0, |d| est(&d.to_string()));
    let path = file.get("path").and_then(Value::as_str).unwrap_or_default();
    let status = match file.get("status").and_then(Value::as_str) {
        Some("loaded") => "loaded".to_owned(),
        Some("missing") => "not found".to_owned(),
        Some(o) => o.replace('_', " "),
        None => "not read".to_owned(),
    };
    let base = path.rsplit('/').find(|x| !x.is_empty()).unwrap_or("AGENTS.md").to_owned();
    let listed = |v: &Value| v.as_array().map_or(0, |a| a.len());
    let names_of = |v: &Value| v.as_array().into_iter().flatten()
        .filter_map(|x| x.get("name").and_then(Value::as_str).or_else(|| x.as_str()).map(str::to_owned)).collect::<Vec<_>>().join("\n");
    let mut out = vec![
        Section { key: "system", title: "System prompt".into(), count: None, tokens: Some(sys_tokens), meta: String::new(),
            detail: if sys.is_empty() { "No system prompt was recorded.".into() } else { sys.to_owned() } },
        Section { key: "instructions", title: base, count: None, tokens: file.get("bytes").and_then(Value::as_u64).map(|b| b.div_ceil(4)),
            meta: [status, path.to_owned()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · "),
            detail: file.get("content").and_then(Value::as_str).map_or_else(|| serde_json::to_string_pretty(file).unwrap_or_default(), str::to_owned) },
        Section { key: "tools", title: "Tools".into(), count: Some(names.len()), tokens: (tool_tokens > 0).then_some(tool_tokens), meta: String::new(),
            detail: names.join("\n") },
        Section { key: "skills", title: "Skills".into(), count: Some(listed(&st["skills"])), tokens: None,
            meta: if listed(&st["skills"]) == 0 { "none".into() } else { String::new() }, detail: names_of(&st["skills"]) },
        Section { key: "mcp", title: "MCP".into(), count: Some(listed(&st["mcp"])), tokens: None, meta: String::new(), detail: names_of(&st["mcp"]) },
    ];
    if st["workspace"].get("active").and_then(Value::as_bool) == Some(true) {
        out.push(Section { key: "workspace", title: "Workspace tools".into(), count: None, tokens: None, meta: "active".into(),
            detail: serde_json::to_string_pretty(&st["workspace"]).unwrap_or_default() });
    }
    (out, sys_tokens + tool_tokens)
}

/// The fixed header a started session opens with: one line per section (opening to its text), then the total.
pub fn starting_card(s: &State, st: &Value, window: u64, t: &Tokens) -> El {
    let (secs, total) = sections(st);
    let head = |sec: &Section| {
        let mut r = row().w_full().min_h(24.0).gap(6.0).center_y()
            .child(text(sec.title.clone()).font(BASE_MED).color(t.secondary));
        if let Some(c) = sec.count { r = r.child(text(format!("[{c}]")).font(BASE).color(t.muted)); }
        if let Some(n) = sec.tokens { r = r.child(text(format!("~{}", ctx_tokens(n))).font(BASE).color(t.secondary)); }
        if !sec.meta.is_empty() && sec.tokens.is_none() {
            r = r.child(text(sec.meta.clone()).font(BASE).color(t.muted).truncate_middle().shrink().min_w(0.0).pl(4.0));
        }
        r
    };
    let mut c = col().w_full().px(16.0).pt(4.0).pb(8.0).gap(2.0).border_sides([0.0, 0.0, 1.0, 0.0], t.border.alpha(0.5));
    if st.get("origin").and_then(Value::as_str) == Some("reconstructed") { c = c.child(text("reconstructed").font(BASE).color(t.warning).key("recon")); }
    for sec in &secs {
        let key = format!("ctx:{}", sec.key);
        let open = s.is_open(&key, false);
        let k2 = key.clone();
        c = c.child(head(sec).key(key.clone()).radius(3.0).hover_fill(t.hover).role("button").label(format!("View {} details", sec.title))
            .on_press(move |s: &mut State| s.toggle(&k2)));
        if open {
            let body = if sec.detail.trim().is_empty() { "Nothing here.".to_owned() } else { fmt::preview(&sec.detail, 20_000) };
            c = c.child(col().key(format!("{key}-body")).w_full().max_h(320.0).scroll(ScrollSpec::default()).radius(4.0).fill(t.panel).padding(10.0).mb(4.0)
                .child(text(body).font(MONO).color(t.secondary).wrap().selectable(true)));
        }
    }
    let mut total_row = row().key("total").gap(8.0).center_y()
        .child(text("total").font(BASE_MED).color(t.secondary))
        .child(text(format!("~{}", thousands(total))).font(BASE).color(t.secondary));
    if window > 0 {
        let pct = total as f64 / window as f64 * 100.0;
        total_row = total_row.child(text(if pct > 0.0 && pct < 0.1 { "· <0.1%".to_owned() } else { format!("· {pct:.1}%") }).font(BASE).color(t.muted));
    }
    c.child(total_row)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starting_sections_estimate_tokens() {
        let st = json!({"system_prompt": "abcdefgh", "tools": ["read", "bash"], "tool_definitions": {"read": {}},
            "instruction_file": {"path": "/r/AGENTS.md", "status": "loaded", "bytes": 400, "content": "x"}, "skills": [{"name": "a"}], "mcp": []});
        let (secs, total) = sections(&st);
        assert_eq!(secs.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["System prompt", "AGENTS.md", "Tools", "Skills", "MCP"]);
        assert_eq!(secs[0].tokens, Some(2));
        assert_eq!(secs[1].tokens, Some(100));
        assert_eq!(secs[1].meta, "loaded · /r/AGENTS.md");
        assert_eq!(secs[2].count, Some(2));
        assert_eq!(total, 2 + secs[2].tokens.unwrap());
        assert_eq!(thousands(1234567), "1,234,567");
    }

    #[test]
    fn a_model_picker_filters_on_the_ref_as_well_as_the_name() {
        let item = |id: &str, label: &str| PickItem { id: id.into(), label: label.into(), hint: String::new(), detail: Vec::new() };
        let mut p = Picker {
            kind: Kind::Model,
            query: TextEdit::new("claude-sonnet-5.5"),
            idx: 0,
            items: vec![item("copilot/claude-sonnet-5.5", "Claude Sonnet 5.5"), item("copilot/gpt-6-luna", "GPT-6 Luna")],
            note: None,
        };
        assert_eq!(shown(&p).iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["copilot/claude-sonnet-5.5"]);
        p.query = TextEdit::new("luna");
        assert_eq!(shown(&p).iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["copilot/gpt-6-luna"]);
    }
}
