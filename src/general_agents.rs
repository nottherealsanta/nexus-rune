//! General agents (`GET /api/general/agents`): names for rows and conversations, the New
//! conversation picker, and the empty General list. An older Core has no route: nothing is shown.

use rune::{El, Key, KeyEvent, Tx, col, row, text};
use rune_kit::{ButtonVariant, Dialog, Kit};
use serde_json::{Value, json};

use crate::app::State;
use crate::model::Model;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub description: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub color: Option<String>,
    pub toolboxes: Vec<String>,
    pub builtin: bool,
    pub customized: bool,
    pub path: String,
    pub running: bool,
    pub session_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Problem {
    pub id: String,
    pub path: String,
    pub error: String,
}

#[derive(Clone, Debug, Default)]
pub struct GeneralAgents {
    pub agents: Vec<Agent>,
    pub problems: Vec<Problem>,
    pub loaded: bool,
}

#[derive(Clone, Debug, Default)]
pub struct PickerState {
    pub idx: usize,
}

fn string(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn optional_string(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

impl GeneralAgents {
    pub fn apply(&mut self, v: &Value) -> bool {
        let Some(obj) = v.as_object() else { return false; };
        let agents: Vec<Agent> = obj.get("agents").and_then(Value::as_array).into_iter().flatten().filter_map(|a| {
            let id = string(a, "id");
            (!id.is_empty()).then(|| Agent {
                id,
                name: string(a, "name"),
                description: string(a, "description"),
                model: optional_string(a, "model"),
                effort: optional_string(a, "effort"),
                color: optional_string(a, "color"),
                toolboxes: a.get("toolboxes").and_then(Value::as_array).into_iter().flatten()
                    .filter_map(Value::as_str).map(str::to_owned).collect(),
                builtin: a.get("builtin").and_then(Value::as_bool).unwrap_or(false),
                customized: a.get("customized").and_then(Value::as_bool).unwrap_or(false),
                path: string(a, "path"),
                running: a.get("running").and_then(Value::as_bool).unwrap_or(false),
                session_id: optional_string(a, "session_id"),
            })
        }).collect();
        let problems: Vec<Problem> = obj.get("problems").and_then(Value::as_array).into_iter().flatten().filter_map(|p| {
            let id = string(p, "id");
            (!id.is_empty()).then(|| Problem {
                id,
                path: string(p, "path"),
                error: string(p, "error"),
            })
        }).collect();
        let changed = agents != self.agents || problems != self.problems || !self.loaded;
        self.agents = agents;
        self.problems = problems;
        self.loaded = true;
        changed
    }

    pub fn has_agents(&self) -> bool { !self.agents.is_empty() || !self.problems.is_empty() }

    pub fn agent(&self, id: &str) -> Option<&Agent> {
        self.agents.iter().find(|a| a.id == id)
    }

    pub fn name_for(&self, id: &str) -> Option<&str> {
        self.agent(id).map(|a| a.name.as_str()).filter(|n| !n.is_empty())
    }

    pub fn has_whatsapp(&self, a: &Agent) -> bool {
        a.toolboxes.iter().any(|t| t == "whatsapp")
    }

    /// Agents that can start a conversation in General: Knuth only works on WhatsApp.
    pub fn offerable(&self) -> Vec<&Agent> {
        self.agents.iter().filter(|a| !self.has_whatsapp(a)).collect()
    }

    /// Broken agents that are not already covered by a working built-in with the same id.
    pub fn broken(&self) -> Vec<&Problem> {
        self.problems.iter().filter(|p| self.agent(&p.id).is_none()).collect()
    }

    pub fn apply_agent_event(&mut self, d: &Value) -> bool {
        let Some(id) = d.get("id").and_then(Value::as_str) else { return false; };
        let Some(agent) = self.agents.iter_mut().find(|a| a.id == id) else { return false; };
        let mut changed = false;
        if let Some(running) = d.get("running").and_then(Value::as_bool) {
            if agent.running != running { agent.running = running; changed = true; }
        }
        if let Some(session_id) = d.get("session_id") {
            let next = session_id.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
            if agent.session_id != next { agent.session_id = next; changed = true; }
        }
        changed
    }
}

impl Model {
    pub fn apply_general_agents(&mut self, v: &Value) -> bool {
        let changed = self.general.apply(v);
        let linked = self.link_general_sessions();
        changed || linked
    }

    /// The discovery snapshot's session rows are database rows and may omit `general_agent`;
    /// the agent list names each agent's current conversation, so fill the manager rows from it.
    pub fn link_general_sessions(&mut self) -> bool {
        let links: Vec<(String, String)> = self.general.agents.iter()
            .filter_map(|a| a.session_id.as_ref().map(|sid| (sid.clone(), a.id.clone())))
            .collect();
        let mut changed = false;
        for (sid, id) in links {
            if let Some(ses) = self.sessions.get_mut(&sid)
                && ses.kind == "manager" && ses.general_agent.is_none()
            {
                ses.general_agent = Some(id);
                changed = true;
            }
        }
        changed
    }

    pub fn apply_general_agent_event(&mut self, d: &Value) -> bool {
        let changed = self.general.apply_agent_event(d);
        let linked = self.link_general_sessions();
        changed || linked
    }

    pub fn upsert_session_json(&mut self, v: &Value) -> Option<String> {
        let id = v.get("id").and_then(Value::as_str).filter(|id| !id.is_empty())?.to_owned();
        let mut ses = crate::model::session_of(v);
        if v.get("general_agent").is_none()
            && let Some(old) = self.sessions.get(&id)
        {
            ses.general_agent = old.general_agent.clone();
        }
        self.sessions.insert(id.clone(), ses);
        self.bump();
        Some(id)
    }

    /// The agent's display name for a General (Manager) session when its agent is known.
    pub fn general_agent_title(&self, ses: &crate::model::Session) -> Option<String> {
        if ses.kind != "manager" { return None; }
        let id = ses.general_agent.as_deref()?;
        self.general.name_for(id).map(str::to_owned)
    }

    pub fn general_agent_display_name(&self, id: &str) -> String {
        self.general.name_for(id).map(str::to_owned)
            .unwrap_or_else(|| crate::rows::capitalise(id))
    }
}

/// Read the agent list; an older Core refuses the route and nothing changes.
pub fn load(s: &mut State) {
    crate::net::send(&s.handle, "GET", "/api/general/agents", None, |s: &mut State, r, _| {
        let Ok(v) = r else { return; };
        if s.model.apply_general_agents(&v) { s.model.bump(); }
    });
}

/// Apply one `general.*` live event. Returns true when the agent list must be read again.
pub fn event(s: &mut State, ty: &str, data: &Value) -> bool {
    match ty {
        "general.agents" => true,
        "general.agent" => {
            if s.model.apply_general_agent_event(data) { s.model.bump(); }
            false
        }
        _ => false,
    }
}

pub fn picker(s: &mut State, tx: &mut Tx) {
    if !s.model.general.has_agents() { return; }
    s.general_picker = Some(PickerState::default());
    s.model.bump();
    tx.instant();
}

pub fn picker_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(p) = s.general_picker.as_mut() else { return false; };
    let usable = s.model.general.offerable().len();
    match ev.key {
        Key::Down => {
            if usable > 0 { p.idx = (p.idx + 1).min(usable - 1); }
            s.model.bump();
            tx.instant();
            true
        }
        Key::Up => {
            p.idx = p.idx.saturating_sub(1);
            s.model.bump();
            tx.instant();
            true
        }
        Key::Escape => {
            s.general_picker = None;
            s.model.bump();
            tx.instant();
            true
        }
        Key::Enter => {
            let id = s.model.general.offerable().get(p.idx).map(|a| a.id.clone());
            if let Some(id) = id { choose(s, id, true, tx); }
            true
        }
        _ => true,
    }
}

pub fn choose(s: &mut State, id: String, new: bool, _tx: &mut Tx) {
    s.general_picker = None;
    s.model.bump();
    crate::net::send(&s.handle, "POST", format!("/api/general/agents/{id}/session"), Some(json!({"new": new})),
        move |s: &mut State, r, tx| match r {
            Ok(v) => match s.model.upsert_session_json(&v) {
                Some(sid) => {
                    crate::app::open_session(s, sid);
                    s.composer_focus_pending = true;
                    if crate::app::AUTO_FOCUS { tx.focus_when_shown("composer", true); }
                    s.model.bump();
                }
                None => {
                    s.alerts.toast(crate::alerts::Level::Error, "Core returned no conversation", crate::fmt::now());
                    s.model.bump();
                }
            },
            Err(e) => {
                s.alerts.toast(crate::alerts::Level::Error, e, crate::fmt::now());
                s.model.bump();
            }
        });
}

pub fn picker_dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(p) = &s.general_picker else { return; };
    let usable = s.model.general.offerable();
    let broken = s.model.general.broken();
    let idx = p.idx.min(usable.len().saturating_sub(1));
    let mut list = col().w_full().gap(2.0).key("general-picker-list");
    for (i, agent) in usable.iter().enumerate() {
        let id = agent.id.clone();
        let label = if agent.description.is_empty() { agent.name.clone() } else { format!("{}, {}", agent.name, agent.description) };
        let mut line = row().key(format!("agent-choice:{}", agent.id)).w_full().min_h(40.0).px(12.0).py(6.0).gap(8.0).center_y().radius(3.0)
            .role("button").label(label)
            .child(col().grow(1.0).shrink().min_w(0.0)
                .child(text(agent.name.clone()).font(BASE_MED).color(t.text).truncate())
                .children((!agent.description.is_empty()).then(|| text(agent.description.clone()).font(META).color(t.muted).wrap())))
            .on_press(move |s: &mut State, tx: &mut Tx| choose(s, id.clone(), true, tx));
        if i == idx { line = line.fill(t.row_selected); } else { line = line.hover_fill(t.hover); }
        list = list.child(line);
    }
    for problem in broken {
        let label = format!("{}, unavailable: {}", problem.id, problem.error);
        list = list.child(row().key(format!("agent-broken:{}", problem.id)).w_full().min_h(40.0).px(12.0).py(6.0).gap(8.0).center_y().radius(3.0)
            .role("button").label(label).disabled(true).opacity(0.55)
            .child(col().grow(1.0).shrink().min_w(0.0)
                .child(text(problem.id.clone()).font(BASE_MED).color(t.muted).truncate())
                .child(text(problem.error.clone()).font(META).color(t.error).wrap())
                .key(format!("agent-broken-error:{}", problem.id))));
    }
    if usable.is_empty() && broken_is_empty(&s.model) {
        list = list.child(text("No agents are available.").font(BASE).color(t.secondary).py(12.0).key("general-picker-empty"));
    }
    let footer = crate::dialog_footer::bar(t, Some("↑↓ move · enter start · esc close"), vec![
        crate::dialog_footer::button("Edit agents", ButtonVariant::Ghost)
            .on_press(|s: &mut State| {
                let first = s.general_picker.as_ref().and_then(|p| s.model.general.offerable().get(p.idx).map(|a| a.id.clone()))
                    .or_else(|| s.model.general.agents.first().map(|a| a.id.clone()));
                if let Some(id) = first { crate::general_edit::open(s, &id); }
            }).build(k).key("general-edit-open"),
        crate::dialog_footer::button("New agent", ButtonVariant::Ghost)
            .on_press(crate::general_edit::open_new).build(k).key("general-new-open"),
    ]);
    let body = col().w_full().px(16.0).pb(8.0).gap(4.0).child(list);
    Dialog::new("general-picker", "New conversation").open(true).width(460.0).fit()
        .on_close(|s: &mut State| { s.general_picker = None; s.model.bump(); })
        .child(body).footer(footer).build(k, layer);
}

fn broken_is_empty(m: &Model) -> bool { m.general.broken().is_empty() }

/// The empty General centre: a quiet list of the agents, one click to open their current conversation.
pub fn empty_view(s: &State, t: &Tokens) -> Option<El> {
    let agents = s.model.general.offerable();
    if agents.is_empty() { return None; }
    let mut rows = col().key("general-agents-list").w_full().max_w(440.0).gap(2.0);
    for agent in agents {
        let id = agent.id.clone();
        let label = if agent.description.is_empty() { agent.name.clone() } else { format!("{}, {}", agent.name, agent.description) };
        rows = rows.child(row().key(format!("empty-agent:{}", agent.id)).w_full().min_h(42.0).px(12.0).py(6.0).gap(8.0).center_y()
            .radius(crate::metrics::RADIUS_CONTROL).hover_fill(t.hover).role("button").label(label)
            .child(col().grow(1.0).shrink().min_w(0.0)
                .child(text(agent.name.clone()).font(BASE_MED).color(t.text).truncate())
                .children((!agent.description.is_empty()).then(|| text(agent.description.clone()).font(META).color(t.muted).wrap())))
            .on_press(move |s: &mut State, tx: &mut Tx| choose(s, id.clone(), false, tx)));
    }
    Some(col().key("general-empty").grow(1.0).w_full().min_h(0.0).px(24.0).items_center().justify_center().gap(6.0)
        .child(rows))
}

/// The heading above a General agent's conversation: its name, and the way to its character and memory.
pub fn conversation_heading(s: &State, id: &str, t: &Tokens) -> Option<El> {
    let ses = s.model.sessions.get(id)?;
    let name = s.model.general_agent_title(ses)?;
    let agent = ses.general_agent.clone().filter(|id| s.model.general.agents.iter().any(|a| a.id == *id));
    let edit = agent.map(|agent| row().key("session-heading-edit").h(22.0).px(8.0).center_y().radius(crate::metrics::RADIUS_CONTROL).hover_fill(t.hover)
        .role("button").label(format!("Edit {name}'s character and memory"))
        .child(text("Edit").font(META).color(t.muted))
        .on_press(move |s: &mut State| crate::general_edit::open(s, &agent)));
    Some(row().key("session-heading").w_full().h(28.0).px(12.0).center_y().fill(t.canvas)
        .child(text(name).key("session-heading-name").font(BASE).color(t.secondary).truncate().grow(1.0).shrink().min_w(0.0))
        .children(edit))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> Value {
        json!({
            "agents": [
                {"id":"nex","name":"Nex","description":"Coding sessions","toolboxes":["sessions"],"running":false,"session_id":"m1"},
                {"id":"annie","name":"Annie","description":"Everyday things","toolboxes":["web"],"running":true,"session_id":"m2"},
                {"id":"knuth","name":"Knuth","description":"WhatsApp","toolboxes":["web","whatsapp"],"running":false,"session_id":"c1"}
            ],
            "problems": [{"id":"qa","path":"/tmp/qa","error":"body is missing"}],
            "toolboxes": []
        })
    }

    #[test]
    fn picker_skips_whatsapp_and_lists_broken_after_usable_agents() {
        let mut m = Model::default();
        assert!(m.apply_general_agents(&list()));
        let names: Vec<&str> = m.general.offerable().iter().map(|a| a.id.as_str()).collect();
        assert_eq!(names, ["nex", "annie"]);
        let broken: Vec<&str> = m.general.broken().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(broken, ["qa"]);
        assert_eq!(m.general.broken()[0].error, "body is missing");
    }

    #[test]
    fn rows_resolve_the_agent_name_from_general_agent_and_the_list() {
        let mut m = Model::default();
        m.apply_general_agents(&list());
        m.apply_snapshot(&json!({
            "watermark": {"generation":"g", "head":1}, "projects": [],
            "sessions": [
                {"id":"m1","project_id":null,"kind":"manager","general_agent":"nex","title":"Nex","status":"idle","created":1.0,"updated":1.0},
                {"id":"m2","project_id":null,"kind":"manager","general_agent":"annie","title":"Annie","status":"idle","created":2.0,"updated":2.0},
                {"id":"old","project_id":null,"kind":"manager","title":"Old","status":"idle","created":3.0,"updated":3.0}
            ], "running": [], "approvals": [], "questions": []
        }));
        m.apply_chat_list(&[json!({"id":"c1","project_id":null,"kind":"chat","general_agent":"knuth","title":"Asha","status":"idle","created":1.0,"updated":1.0})]);
        assert_eq!(m.general_agent_name(&m.sessions["m1"]), "Nex");
        assert_eq!(m.general_agent_name(&m.sessions["m2"]), "Annie");
        assert_eq!(m.general_agent_name(&m.sessions["old"]), "Manager");
        assert_eq!(m.general_agent_name(&m.sessions["c1"]), "WhatsApp");
        assert_eq!(m.general_agent_title(&m.sessions["m2"]).as_deref(), Some("Annie"));
        assert_eq!(m.general_agent_title(&m.sessions["c1"]), None);
    }

    #[test]
    fn snapshot_rows_without_general_agent_are_named_from_the_agent_list() {
        let snapshot = json!({
            "watermark": {"generation":"g", "head":1}, "projects": [],
            "sessions": [
                {"id":"m1","project_id":null,"kind":"manager","title":"Nex","status":"idle","created":1.0,"updated":1.0},
                {"id":"m2","project_id":null,"kind":"manager","title":"Annie","status":"idle","created":2.0,"updated":2.0},
                {"id":"old","project_id":null,"kind":"manager","title":"Old","status":"idle","created":3.0,"updated":3.0}
            ], "running": [], "approvals": [], "questions": []
        });
        let mut before = Model::default();
        before.apply_general_agents(&list());
        before.apply_snapshot(&snapshot);
        assert_eq!(before.general_agent_name(&before.sessions["m1"]), "Nex");
        assert_eq!(before.general_agent_name(&before.sessions["m2"]), "Annie");
        assert_eq!(before.general_agent_name(&before.sessions["old"]), "Manager");
        let mut after = Model::default();
        after.apply_snapshot(&snapshot);
        after.apply_general_agents(&list());
        assert_eq!(after.general_agent_name(&after.sessions["m1"]), "Nex");
        assert_eq!(after.general_agent_title(&after.sessions["m2"]).as_deref(), Some("Annie"));
        let mut old = Model::default();
        old.apply_snapshot(&snapshot);
        assert_eq!(old.general_agent_name(&old.sessions["m1"]), "Manager", "an older Core has no agent list");
    }

    #[test]
    fn an_older_core_leaves_general_as_it_was() {
        let mut m = Model::default();
        m.apply_snapshot(&json!({
            "watermark": {"generation":"g", "head":1}, "projects": [],
            "sessions": [{"id":"m1","project_id":null,"kind":"manager","title":"Manager episode","status":"idle","created":1.0,"updated":1.0}],
            "running": [], "approvals": [], "questions": []
        }));
        assert!(!m.general.loaded && !m.general.has_agents());
        assert_eq!(m.general_agent_name(&m.sessions["m1"]), "Manager");
        assert_eq!(m.general_agent_title(&m.sessions["m1"]), None);
    }

    #[test]
    fn live_agent_events_update_running_and_the_current_conversation() {
        let mut m = Model::default();
        m.apply_general_agents(&list());
        assert!(m.apply_general_agent_event(&json!({"id":"annie","running":false,"session_id":"m9"})));
        let annie = m.general.agent("annie").unwrap();
        assert!(!annie.running);
        assert_eq!(annie.session_id.as_deref(), Some("m9"));
        assert!(!m.apply_general_agent_event(&json!({"id":"nobody","running":true,"session_id":null})));
    }
}
