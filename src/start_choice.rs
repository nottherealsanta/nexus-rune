//! The agent, model and reasoning effort beside a ticket's Start (`plans/102-tickets.md`). Until the user picks, they
//! show what Core would use (`POST /api/draft/context` with the fields the start would send), so nothing here
//! guesses a default; only the ticket's own fields and the user's picks are sent.

use rune::{El, Tx, el, icon, row, text};
use rune_kit::{Kit, Placement, Popover};
use serde_json::{Map, Value, json};

use crate::app::State;
use crate::metrics as m;
use crate::net;
use crate::pickers::{self, Kind, Target};
use crate::theme::Tokens;
use crate::ui::{BASE, META};

/// Where a start is being prepared: an open ticket, or the New ticket form.
#[derive(Clone, Debug, PartialEq)]
pub enum Slot { Ticket(String), New }

/// The user's picks for one start, and what Core plans with them.
#[derive(Clone, Debug, Default)]
pub struct Choice {
    pub agent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Core's last answer, kept while a changed choice is asked again.
    planned: Option<Value>,
    /// The request last sent; an answer to any other is dropped.
    asked: Option<String>,
    failed: bool,
}

fn get<'a>(s: &'a State, slot: &Slot) -> Option<&'a Choice> {
    match slot {
        Slot::Ticket(id) => s.board.panel.choices.get(id),
        Slot::New => Some(&s.ticket_new.choice),
    }
}

fn get_mut<'a>(s: &'a mut State, slot: &Slot) -> &'a mut Choice {
    match slot {
        Slot::Ticket(id) => s.board.panel.choices.entry(id.clone()).or_default(),
        Slot::New => &mut s.ticket_new.choice,
    }
}

fn ticket<'a>(s: &'a State, slot: &Slot) -> Option<&'a Value> {
    let Slot::Ticket(id) = slot else { return None };
    s.board.panel.detail.as_ref().filter(|d| d["id"].as_str() == Some(id.as_str()))
}

/// Whether the next step creates a session: an idle current session keeps its own agent and model.
pub fn starts_session(d: &Value) -> bool {
    match d["status"].as_str().unwrap_or("todo") {
        "todo" | "in_progress" => d["session"].is_null() || d["session"]["archived"].as_bool() == Some(true),
        _ => false,
    }
}

/// The agent, model and effort the start sends: the user's picks over the ticket's own fields.
pub fn fields(s: &State, slot: &Slot) -> Map<String, Value> {
    let choice = get(s, slot);
    let own = ticket(s, slot);
    let mut out = Map::new();
    for (key, pick) in [
        ("agent", choice.and_then(|c| c.agent.as_ref())),
        ("model", choice.and_then(|c| c.model.as_ref())),
        ("effort", choice.and_then(|c| c.effort.as_ref())),
    ] {
        let value = pick.map(String::as_str).or_else(|| own.and_then(|d| d[key].as_str())).filter(|v| !v.is_empty());
        if let Some(value) = value { out.insert(key.into(), json!(value)); }
    }
    out
}

/// The project the session would start in.
pub fn project(s: &State, slot: &Slot) -> Option<String> {
    if *slot == Slot::New { return s.ticket_new.project.clone(); }
    let d = ticket(s, slot)?;
    if let Some(id) = d["project_id"].as_str() { return Some(id.to_owned()); }
    let earlier = d["sessions"].as_array().into_iter().flatten().rev()
        .find_map(|x| s.model.sessions.get(x["id"].as_str()?)).map(|x| x.project_id.clone());
    if d["status"] == "in_progress" { earlier } else { s.project.clone() }
}

/// Ask Core what the start would use, unless that is what was last asked.
pub fn ensure(s: &mut State, slot: &Slot) {
    if s.is_phone() { return; }
    let Some(project) = project(s, slot) else { return };
    let mut body = fields(s, slot);
    body.insert("project".into(), json!(project));
    let body = Value::Object(body);
    let key = body.to_string();
    let choice = get_mut(s, slot);
    if choice.asked.as_deref() == Some(key.as_str()) { return; }
    choice.asked = Some(key.clone());
    choice.failed = false;
    let slot = slot.clone();
    net::send(&s.handle, "POST", "/api/draft/context", Some(body), move |s: &mut State, r, _| {
        let choice = get_mut(s, &slot);
        if choice.asked.as_deref() != Some(key.as_str()) { return; }
        match r {
            Ok(v) => choice.planned = Some(v),
            Err(_) => { choice.asked = None; choice.planned = None; choice.failed = true; }
        }
        s.model.bump();
    });
}

/// Ask again when the form or ticket opens: what Core remembers may have changed since.
pub fn reopen(s: &mut State, slot: &Slot) {
    get_mut(s, slot).asked = None;
}

/// The agent, model and effort to show; empty where Core has not answered or has none.
pub fn current(s: &State, slot: &Slot) -> (String, String, String) {
    let set = fields(s, slot);
    let planned = get(s, slot).and_then(|c| c.planned.as_ref());
    let shown = |key: &str, paths: [&str; 2]| {
        set.get(key).and_then(Value::as_str)
            .or_else(|| paths.iter().find_map(|p| planned?.pointer(p)?.as_str().filter(|v| !v.is_empty())))
            .unwrap_or_default().to_owned()
    };
    (shown("agent", ["/agent", "/session/agent"]), shown("model", ["/session/model", "/model"]), shown("effort", ["/session/effort", "/effort"]))
}

pub fn pick(s: &mut State, slot: &Slot, kind: Kind, value: String) {
    let before = current(s, slot);
    let choice = get_mut(s, slot);
    match kind {
        Kind::Agent => choice.agent = Some(value),
        // An effort belongs to the model it was picked for.
        Kind::Model => { if before.1 != value { choice.effort = None; } choice.model = Some(value); }
        Kind::Effort => choice.effort = Some(value),
    }
    ensure(s, slot);
    s.model.bump();
}

fn prefix(slot: &Slot) -> &'static str {
    match slot { Slot::Ticket(_) => "board-panel", Slot::New => "ticket-new" }
}

pub fn chip_key(slot: &Slot, kind: Kind) -> String {
    let part = match kind { Kind::Agent => "agent", Kind::Model => "model", Kind::Effort => "effort" };
    format!("{}-{part}", prefix(slot))
}

/// Agent, model and effort, as in the composer. Their lists open above them, in `over`.
pub fn chips(s: &State, slot: &Slot, busy: bool, k: &Kit, t: &Tokens, over: &mut Vec<El>) -> El {
    let (agent, model, effort) = current(s, slot);
    let waiting = get(s, slot).is_some_and(|c| c.planned.is_none() && !c.failed);
    let quiet = |words: &str| text(words.to_owned()).font(BASE).color(t.muted);
    let agent_body = if agent.is_empty() { quiet(if waiting { "…" } else { "Default agent" }) }
        else { text(crate::rows::capitalise(&agent)).font(BASE).color(crate::theme::agent_color(t, &agent)) };
    let (model_label, model_body) = if !model.is_empty() {
        let provider = s.catalog.get(&model).map(|c| c.provider.clone())
            .unwrap_or_else(|| model.split('/').next().unwrap_or_default().to_owned());
        let name = s.plain_model_name(&model);
        let shown = crate::accounts::extra_label(s, &provider).map_or_else(|| name.clone(), |account| format!("{name} · {account}"));
        (format!("Change model: {name} · {}", crate::accounts::provider_text(s, &provider)),
            row().gap(6.0).center_y().shrink().min_w(0.0)
                .child(icon(crate::icons::provider_mark(&crate::accounts::base(s, &provider)), 14.0).color(t.text))
                .child(text(shown).font(BASE).color(t.text).truncate().shrink().min_w(0.0)))
    } else if waiting { ("Change model".to_owned(), quiet("…")) }
    else if get(s, slot).is_some_and(|c| c.failed) { ("Change model".to_owned(), quiet("Default model")) }
    else { ("Change model".to_owned(), text("Choose model").font(BASE).color(t.accent)) };
    let effort_body = text(if effort.is_empty() { "default".to_owned() } else { effort }).font(BASE).color(t.secondary);

    let mut line = row().key(format!("{}-choice", prefix(slot))).shrink().min_w(0.0).gap(m::SPACE_1).center_y();
    for (kind, label, body, width) in [
        (Kind::Agent, "Change agent".to_owned(), agent_body, 400.0),
        (Kind::Model, model_label, model_body, 420.0),
        (Kind::Effort, "Reasoning effort".to_owned(), effort_body, 320.0),
    ] {
        let key = chip_key(slot, kind);
        let target = Target::Start(slot.clone());
        let open = s.picker.as_ref().is_some_and(|p| p.kind == kind && p.target == target);
        let sl = slot.clone();
        let mut chip = row().key(key.clone()).h(m::HEIGHT_COMPACT).px(m::SPACE_2).gap(m::SPACE_1).center_y().radius(m::RADIUS_CONTROL)
            .role("button").label(label).focusable(true).press_on_return().disabled(busy)
            .hover_fill(t.hover).child(body).child(text("⌄").font(META).color(t.muted))
            .on_press(move |s: &mut State, tx: &mut Tx| pickers::open_start(s, &sl, kind, tx));
        if open { chip = chip.fill(t.row_selected); }
        if busy { chip = chip.opacity(0.45); }
        line = line.child(if kind == Kind::Model { chip.shrink().min_w(0.0) } else { chip });
        if open {
            Popover::new(format!("{key}-list")).anchor_key(key).open(true).placement(Placement::TopStart)
                .gutter(6.0).padding(0.0).width(width).label(pickers::title(kind))
                .on_close_tx(pickers::dismiss)
                .child(pickers::picker_body(s, k, t).unwrap_or_else(el))
                .build_overlay(k, over);
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        State::new(app.handle())
    }

    #[test]
    fn picks_go_over_the_tickets_fields_and_cores_plan_is_only_shown() {
        let mut s = state();
        let slot = Slot::Ticket("NEX-1".into());
        s.board.panel.detail = Some(json!({"id": "NEX-1", "status": "todo", "agent": "orchestrate", "model": null}));
        get_mut(&mut s, &slot).planned = Some(json!({"agent": "build", "session": {"model": "codex/gpt-6", "effort": "high"}}));
        assert_eq!(current(&s, &slot), ("orchestrate".into(), "codex/gpt-6".into(), "high".into()));
        assert_eq!(Value::Object(fields(&s, &slot)), json!({"agent": "orchestrate"}));

        pick(&mut s, &slot, Kind::Effort, "low".into());
        pick(&mut s, &slot, Kind::Agent, "plan".into());
        assert_eq!(Value::Object(fields(&s, &slot)), json!({"agent": "plan", "effort": "low"}));
        pick(&mut s, &slot, Kind::Model, "codex/gpt-6-luna".into());
        assert_eq!(Value::Object(fields(&s, &slot)), json!({"agent": "plan", "model": "codex/gpt-6-luna"}), "the effort was for the other model");
    }

    #[test]
    fn only_a_step_that_creates_a_session_offers_the_choice() {
        for (d, want) in [
            (json!({"status": "todo", "session": null}), true),
            (json!({"status": "in_progress", "session": {"id": "s1", "archived": true}}), true),
            (json!({"status": "in_progress", "session": {"id": "s1", "archived": false}}), false),
            (json!({"status": "done", "session": null}), false),
        ] {
            assert_eq!(starts_session(&d), want, "{d}");
        }
    }
}
