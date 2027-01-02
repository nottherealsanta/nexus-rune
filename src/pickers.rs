//! The composer's inline pickers (model, agent, reasoning effort; NSH's `openInlinePicker`) and the
//! starting-context card at the top of a session (NSH's `StartingContext`, fixed form).

use rune::{El, Key, PointerButton, PointerEvent, KeyEvent, ScrollSpec, TextEdit, Tx, col, icon, row, text};
use rune_kit::{Kit, TextInput};
use serde_json::{Value, json};

use crate::app::State;
use crate::net;
use crate::metrics as m;
use crate::panes::fuzzy;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

/// What the new-session view sends with the session it creates; empty fields follow Core's defaults.
#[derive(Clone, Debug, Default)]
pub struct DraftChoice {
    pub agent: String,
    pub model: String,
    pub effort: String,
    // An explicitly picked default must not fall back to the planned effort in the picker or cycle.
    pub effort_default_selected: bool,
    /// Counts fresh drafts and the user's own choices, so a late answer from Core never overwrites a newer one.
    pub epoch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind { Model, Agent, Effort }

/// What a choice applies to: the composer (the open session, else the draft), or a ticket about to start.
#[derive(Clone, Debug, PartialEq)]
pub enum Target { Composer, Start(crate::start_choice::Slot) }

#[derive(Clone, Debug, Default)]
pub struct PickItem {
    pub id: String,
    pub label: String,
    pub hint: String,
    pub current: bool,
    pub detail: Vec<String>,
    pub favorite: bool,
}

pub struct Picker {
    pub kind: Kind,
    pub target: Target,
    pub query: TextEdit,
    pub idx: usize,
    pub items: Vec<PickItem>,
    pub note: Option<String>,
}

/// The composer's agent, model and effort: the open session's, else the draft's.
pub fn current(s: &State) -> (String, String, String) {
    match s.model.selected().and_then(|id| s.model.sessions.get(id)) {
        Some(x) if x.kind == "manager" => {
            let agent = x.general_agent.clone().unwrap_or_else(|| "manager".to_owned());
            let from_agent = |f: fn(&crate::general_agents::Agent) -> Option<String>| {
                x.general_agent.as_deref().and_then(|id| s.model.general.agent(id)).and_then(f)
            };
            let model = if x.model.is_empty() {
                from_agent(|a| a.model.clone()).unwrap_or_else(|| crate::model::MANAGER_DEFAULT_MODEL.to_owned())
            } else { x.model.clone() };
            let effort = if x.effort.is_empty() {
                from_agent(|a| a.effort.clone()).unwrap_or_else(|| crate::model::MANAGER_DEFAULT_EFFORT.to_owned())
            } else { x.effort.clone() };
            (agent, model, effort)
        }
        Some(x) => (x.agent.clone(), x.model.clone(), x.effort.clone()),
        None => {
            let d = &s.draft_choice;
            (if d.agent.is_empty() { "build".into() } else { d.agent.clone() }, d.model.clone(),
             if d.effort.is_empty() && !d.effort_default_selected { planned_effort(s).unwrap_or_default() } else { d.effort.clone() })
        }
    }
}

/// Core's planned effort for the draft (`session.effort`): the last selected for the model, else the agent,
/// else the configured default. `None` until Core answers.
fn planned_effort(s: &State) -> Option<String> {
    s.draft_ctx.answer.as_ref()?.get("session")?.get("effort")?.as_str().filter(|e| !e.is_empty()).map(str::to_owned)
}

/// A fresh draft: the agent last selected for a root session (`build` until Core answers or when none was),
/// and the model Core remembers for it.
pub fn reset_draft(s: &mut State) {
    let epoch = s.draft_choice.epoch + 1;
    s.draft_choice = DraftChoice { agent: "build".into(), epoch, ..DraftChoice::default() };
    let project = s.project.clone().unwrap_or_default();
    net::send(&s.handle, "GET", format!("/api/draft/agent?project={project}"), None, move |s: &mut State, r, _| {
        if s.model.selected().is_some() || s.draft_choice.epoch != epoch { return; }
        if let Some(a) = r.ok().and_then(|v| v.get("agent").and_then(Value::as_str).filter(|a| !a.is_empty()).map(str::to_owned)) { s.draft_choice.agent = a; }
        remember_model(s);
    });
}

fn remember_model(s: &mut State) {
    let agent = s.draft_choice.agent.clone();
    let epoch = s.draft_choice.epoch;
    net::send(&s.handle, "GET", format!("/api/model/last?agent={agent}"), None, move |s: &mut State, r, _| {
        if s.model.selected().is_some() || s.draft_choice.agent != agent || s.draft_choice.epoch != epoch { return; }
        if let Some(m) = r.ok().and_then(|v| v.get("model").and_then(Value::as_str).filter(|m| !m.is_empty()).map(str::to_owned)) { s.draft_choice.model = m; }
    });
}

fn selected_manager(s: &State) -> Option<&crate::model::Session> {
    s.model.selected().and_then(|id| s.model.sessions.get(id)).filter(|x| x.kind == "manager")
}

fn nex_manager(s: &State) -> bool {
    selected_manager(s).is_some_and(|x| x.general_agent.as_deref() == Some("nex"))
}

/// Whether the composer chip has a menu. A General conversation keeps its agent, and an agent other
/// than Nex takes its model and effort from its agent.md.
pub fn opens_menu(s: &State, kind: Kind) -> bool {
    if selected_manager(s).is_none() { return true; }
    match kind {
        Kind::Agent => false,
        Kind::Model | Kind::Effort => nex_manager(s),
    }
}

/// A General agent other than Nex: its model and effort are set in its agent.md (the display name).
pub fn agent_file_name(s: &State) -> Option<String> {
    let id = selected_manager(s)?.general_agent.as_deref()?;
    (id != "nex").then(|| s.model.general_agent_display_name(id))
}

/// An older Manager session keeps its locked chips, as before General agents existed.
fn manager_locked(s: &State) -> bool { selected_manager(s).is_some_and(|_| !nex_manager(s)) }

pub fn open(s: &mut State, kind: Kind, tx: &mut Tx) {
    if matches!(kind, Kind::Agent | Kind::Model | Kind::Effort) && !opens_menu(s, kind) { return; }
    if let Some((k, at)) = s.picker_dismissed.take() {
        if k == kind && s.picker.is_none() && crate::fmt::now() - at < 0.6 { return; }
    }
    if s.picker.as_ref().is_some_and(|p| p.kind == kind) { s.picker = None; settle(s, tx); tx.focus("composer", false); return; }
    let ses = s.model.selected().and_then(|id| s.model.sessions.get(id));
    let child = ses.is_some_and(|x| x.parent_id.is_some());
    let project = ses.map(|x| x.project_id.clone()).or_else(|| s.project.clone()).unwrap_or_default();
    show(s, Target::Composer, kind, current(s), child, project);
    s.phone.sheet.reset();
    settle(s, tx);
    tx.focus("picker-input", false);
}

/// Open a list for the agent, model or effort a ticket starts with.
pub fn open_start(s: &mut State, slot: &crate::start_choice::Slot, kind: Kind, tx: &mut Tx) {
    let target = Target::Start(slot.clone());
    if s.picker.as_ref().is_some_and(|p| p.kind == kind && p.target == target) { return dismiss(s, tx); }
    let project = crate::start_choice::project(s, slot).unwrap_or_default();
    show(s, target, kind, crate::start_choice::current(s, slot), false, project);
    s.model.bump();
    tx.instant();
    tx.focus_when_shown("picker-input", false);
}

/// Forget an open list of a ticket start whose form or ticket is going away.
pub fn drop_start(s: &mut State) -> bool {
    if !s.picker.as_ref().is_some_and(|p| p.target != Target::Composer) { return false; }
    s.picker = None;
    s.model.bump();
    true
}

fn show(s: &mut State, target: Target, kind: Kind, (agent, model, effort): (String, String, String), child: bool, project: String) {
    let mut p = Picker { kind, target: target.clone(), query: TextEdit::new(""), idx: 0, items: Vec::new(), note: None };
    match kind {
        Kind::Model => {
            let favs = favorites(s);
            for r in &s.catalog_order {
                let Some(c) = s.catalog.get(r).filter(|c| !c.zmx || child) else { continue };
                p.items.push(PickItem {
                    id: r.clone(),
                    label: c.name.clone(),
                    hint: crate::accounts::provider_text(s, &c.provider),
                    current: *r == model,
                    detail: Vec::new(),
                    favorite: favs.contains(r),
                });
            }
            if p.items.is_empty() { p.note = Some("Nothing to choose from.".into()); }
            p.idx = p.items.iter().position(|i| i.id == model).unwrap_or(0);
        }
        Kind::Effort => {
            let efforts = s.catalog.get(&model).map(|c| c.efforts.clone()).filter(|e| !e.is_empty())
                .unwrap_or_else(|| vec!["low".into(), "medium".into(), "high".into()]);
            p.items = efforts.into_iter().map(|e| PickItem { current: e == effort, id: e.clone(), label: e, hint: String::new(), detail: vec![], favorite: false }).collect();
            // A ticket's start has no way to ask for the default over the ticket's own effort.
            if target == Target::Composer {
                p.items.push(PickItem { id: String::new(), label: "(default)".into(), hint: "follow the agent/provider".into(), current: effort.is_empty(), detail: vec![], favorite: false });
            }
            p.idx = p.items.iter().position(|i| i.current).unwrap_or(0);
        }
        Kind::Agent => {
            p.note = Some("loading…".into());
            net::send(&s.handle, "GET", format!("/api/agent?project={project}"), None, move |s: &mut State, r, _| {
                let Some(p) = s.picker.as_mut().filter(|p| p.kind == Kind::Agent && p.target == target) else { return };
                match r {
                    Ok(v) => {
                        p.items = eligible(&v, child).into_iter().map(|a| {
                            let st = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
                            let name = st("name");
                            PickItem { hint: [st("source"), st("mode")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · "),
                                current: name == agent, detail: vec![st("description")], label: name.clone(), id: name, favorite: false }
                        }).collect();
                        p.idx = p.items.iter().position(|i| i.id == agent).unwrap_or(0);
                        p.note = p.items.is_empty().then(|| "Nothing to choose from.".into());
                    }
                    Err(e) => { p.items.clear(); p.note = Some(e); }
                }
                s.model.bump();
            });
        }
    }
    s.picker = Some(p);
}

/// Agents that can own this conversation: `all`, or `primary` for a root and `subagent` for a child.
pub(crate) fn eligible(v: &Value, sub: bool) -> Vec<Value> {
    let mode = if sub { "subagent" } else { "primary" };
    v["agents"].as_array().into_iter().flatten()
        .filter(|a| matches!(a.get("mode").and_then(Value::as_str), Some(m) if m == "all" || m == mode)).cloned().collect()
}

/// Shift+Tab: the next eligible agent, wrapping.
pub fn cycle_agent(s: &mut State) {
    if selected_manager(s).is_some() || manager_locked(s) { return; }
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

/// Ctrl+T: the next effort level of the current model (then the model default), wrapping, applied like the picker.
pub fn cycle_effort(s: &mut State) {
    if manager_locked(s) { return; }
    let (_, model, effort) = current(s);
    let mut levels = s.catalog.get(&model).map(|c| c.efforts.clone()).filter(|e| !e.is_empty())
        .unwrap_or_else(|| vec!["low".into(), "medium".into(), "high".into()]);
    levels.push(String::new());
    let at = levels.iter().position(|e| *e == effort).unwrap_or(levels.len() - 1);
    apply(s, Kind::Effort, levels[(at + 1) % levels.len()].clone());
}

fn shown(p: &Picker) -> Vec<&PickItem> {
    let q = p.query.text.trim();
    let mut v: Vec<&PickItem> = p.items.iter().filter(|i| fuzzy(q, &i.label) || fuzzy(q, &i.id) || fuzzy(q, &i.hint)).collect();
    v.sort_by_key(|i| !i.favorite);
    v
}

/// The starred model refs (`ui.favorite_models`), listed first by every model picker.
pub fn favorites(s: &State) -> Vec<String> {
    s.config.as_ref().and_then(|c| c.pointer("/values/ui/favorite_models")).and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

/// Star or unstar a model ref for both clients.
pub fn toggle_favorite_ref(s: &mut State, r: &str) {
    let mut favs = favorites(s);
    match favs.iter().position(|f| f == r) { Some(at) => { favs.remove(at); } None => favs.push(r.to_owned()) }
    crate::app::set_config(s, "ui.favorite_models", json!(favs));
}

fn toggle_favorite(s: &mut State) {
    let Some(p) = s.picker.as_mut().filter(|p| p.kind == Kind::Model) else { return };
    let v = shown(p);
    let Some(id) = v.get(p.idx.min(v.len().saturating_sub(1))).map(|i| i.id.clone()) else { return };
    if let Some(it) = p.items.iter_mut().find(|i| i.id == id) { it.favorite = !it.favorite; }
    p.idx = shown(p).iter().position(|i| i.id == id).unwrap_or(0);
    toggle_favorite_ref(s, &id);
}

fn choose(s: &mut State, tx: &mut Tx, id: Option<String>) {
    let Some(p) = s.picker.take() else { return };
    let id = id.or_else(|| { let v = shown(&p); v.get(p.idx.min(v.len().saturating_sub(1))).map(|i| i.id.clone()) });
    settle(s, tx);
    match p.target {
        Target::Composer => {
            tx.focus("composer", false);
            if let Some(id) = id { apply(s, p.kind, id); }
        }
        Target::Start(slot) => {
            tx.focus(crate::start_choice::chip_key(&slot, p.kind), false);
            if let Some(id) = id { crate::start_choice::pick(s, &slot, p.kind, id); }
            s.model.bump();
        }
    }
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
    if nex_manager(s) && matches!(kind, Kind::Model | Kind::Effort) {
        apply_manager_setting(s, kind, value);
        return;
    }
    let Some(ses) = s.model.selected().and_then(|id| s.model.sessions.get(id)).cloned() else { return apply_now(s, kind, value) };
    let what = match kind { Kind::Model => "model", Kind::Agent => "agent", Kind::Effort => return apply_now(s, kind, value) };
    if kind == Kind::Agent && ses.agent == value { return; }
    let path = format!("/api/session/{}/switch-cost?{what}={}", ses.id, crate::panes::encode(&value));
    let sid = ses.id.clone();
    net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
        // The open session may have changed while Core answered.
        if s.model.selected() != Some(sid.as_str()) { return; }
        match r.ok().as_ref().and_then(switch_warning) {
            Some(body) => s.confirm = Some(crate::commands::Confirm::new(
                if kind == Kind::Model { "Switch model" } else { "Switch agent" }, body, "Switch",
                crate::commands::ConfirmRun::Switch(kind, value))),
            None => apply_now(s, kind, value),
        }
    });
}

/// Nex's model and effort are the Manager's settings (`[manager] model` / `[manager] effort`).
fn apply_manager_setting(s: &mut State, kind: Kind, value: String) {
    let path = match kind { Kind::Model => "manager.model", Kind::Effort => "manager.effort", Kind::Agent => return };
    if let Some(id) = s.model.selected().map(str::to_owned) {
        if let Some(ses) = s.model.sessions.get_mut(&id) {
            match kind {
                Kind::Model => ses.model = value.clone(),
                Kind::Effort => ses.effort = value.clone(),
                Kind::Agent => {}
            }
        }
    }
    crate::app::set_config(s, path, json!(value));
    s.model.bump();
}

/// Apply a choice to the open session (Core changes it from the next call), or to the draft.
pub fn apply_now(s: &mut State, kind: Kind, value: String) { apply_now_with(s, kind, value, None); }

/// The same choice confirmed from a dialog: keep it open with the error when Core refuses.
pub fn apply_now_confirm(s: &mut State, kind: Kind, value: String, token: u64) { apply_now_with(s, kind, value, Some(token)); }

fn apply_now_with(s: &mut State, kind: Kind, value: String, token: Option<u64>) {
    let Some(ses) = s.model.selected().and_then(|id| s.model.sessions.get(id)).cloned() else {
        let d = &mut s.draft_choice;
        d.epoch += 1;
        match kind {
            // A draft's effort belongs to the model it was picked for; let Core's remembered effort for
            // the newly selected model show instead of carrying a stale explicit choice over.
            Kind::Model => { if d.model != value { d.model = value; d.effort.clear(); d.effort_default_selected = false; } }
            Kind::Agent => { if d.agent != value { d.agent = value; remember_model(s); } }
            Kind::Effort => { d.effort_default_selected = value.is_empty(); d.effort = value; }
        }
        crate::draft_context::ensure(s);
        if let Some(t) = token { crate::commands::confirm_done(s, t, Ok(())); }
        return;
    };
    let (method, path, body, word) = match kind {
        Kind::Model => ("POST", format!("/api/session/{}/model", ses.id), json!({"model": value}), "Model changed from the next call"),
        Kind::Agent => {
            if ses.agent == value {
                if let Some(t) = token { crate::commands::confirm_done(s, t, Ok(())); }
                return;
            }
            ("POST", format!("/api/session/{}/agent", ses.id), json!({"agent": value}), "Agent changed from the next call")
        }
        Kind::Effort => ("PATCH", format!("/api/session/{}", ses.id), json!({"effort": value}), "Effort changed from the next call"),
    };
    let mut body = body;
    body["expected_revision"] = json!(ses.revision);
    net::send(&s.handle, method, path, Some(body), move |s: &mut State, r, _| {
        match &r {
            Ok(v) => {
                // Apply the committed row too, so the composer shows it before the event arrives.
                let row = crate::model::session_of(v);
                if row.id == ses.id && s.model.sessions.get(&row.id).is_none_or(|x| x.revision <= row.revision) {
                    s.model.sessions.insert(row.id.clone(), row);
                    s.model.bump();
                }
                s.notice = None;
                let _ = word;
            }
            Err(e) => s.notice = Some(e.clone()),
        }
        if let Some(t) = token { crate::commands::confirm_done(s, t, r.map(|_| ())); }
    });
}

/// Close the picker without choosing. Focus goes back to the composer (or the ticket's chip) unless the user
/// has put it on another surface: only an empty focus or the picker's own filter field counts as "nowhere else".
pub fn dismiss(s: &mut State, tx: &mut Tx) {
    let Some(p) = s.picker.take() else { return };
    settle(s, tx);
    let back = match &p.target { Target::Composer => "composer".to_owned(), Target::Start(slot) => crate::start_choice::chip_key(slot, p.kind) };
    if p.target != Target::Composer { s.model.bump(); }
    if tx.focused().is_none() || tx.focus_within("picker-input") || tx.focus_within("composer") { tx.focus(back, false); }
}

/// The phone's sheet slides; the desktop's list comes and goes at once.
fn settle(s: &State, tx: &mut Tx) {
    if s.is_phone() { tx.animated() } else { tx.instant() }
}

fn picker_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(p) = s.picker.as_mut() else { return false };
    let n = shown(p).len();
    match ev.key {
        Key::Down => { p.idx = (p.idx + 1).min(n.saturating_sub(1)); true }
        Key::Up => { p.idx = p.idx.saturating_sub(1); true }
        Key::Tab if p.kind == Kind::Model => { toggle_favorite(s); true }
        Key::Tab | Key::Enter => { choose(s, tx, None); true }
        Key::Escape => { dismiss(s, tx); true }
        _ => false,
    }
}

pub(crate) fn title(kind: Kind) -> &'static str {
    match kind { Kind::Model => "Change model", Kind::Agent => "Change agent", Kind::Effort => "Reasoning effort" }
}

/// The inline list over the composer.
pub fn picker_view(s: &State, k: &Kit, t: &Tokens) -> Option<El> {
    let p = s.picker.as_ref().filter(|p| p.target == Target::Composer)?;
    if s.is_phone() {
        let items = shown(p);
        return Some(phone_sheet(s, k, t, title(p.kind), &items, p.idx.min(items.len().saturating_sub(1))));
    }
    let card = picker_body(s, k, t)?.radius(m::RADIUS_CARD).fill(t.raised).border(1.0, t.border).on_any_press(press_outside);
    Some(k.elevate(card, &k.elevation.floating))
}

/// The list itself: filter header, scannable rows, and footer/detail when present.
pub(crate) fn picker_body(s: &State, k: &Kit, t: &Tokens) -> Option<El> {
    let p = s.picker.as_ref()?;
    let items = shown(p);
    let total = items.len();
    let idx = p.idx.min(total.saturating_sub(1));
    let title = title(p.kind);
    let input = TextInput::new(&p.query).placeholder("Filter…").label(title).text_style(BASE)
        .plain().leading_icon(&crate::icons::SEARCH).leading_icon_size(14.0).height(m::HEIGHT_COMPACT).width(None)
        .on_edit(|s: &mut State| match s.picker.as_mut() { Some(p) => &mut p.query, None => &mut s.picker_idle_query })
        .on_change(|s: &mut State, _| { if let Some(p) = s.picker.as_mut() { p.idx = 0; } })
        .on_key(picker_key)
        .build(k).key("picker-input");
    let rh = m::HEIGHT_ROW;
    let mut list = col().w_full().gap(1.0);
    if let Some(n) = &p.note { list = list.child(text(n.clone()).font(BASE).color(t.muted).px(m::SPACE_3).py(m::SPACE_2).key("note")); }
    else if items.is_empty() { list = list.child(text("No matches").font(BASE).color(t.muted).px(m::SPACE_3).py(m::SPACE_2).key("none")); }
    for (i, it) in items.iter().enumerate() {
        let id = it.id.clone();
        let on = i == idx;
        let provider_row = p.kind == Kind::Model && !it.hint.is_empty();
        let mut body = row().gap(6.0).grow(1.0).shrink().min_w(0.0).center_y();
        if p.kind == Kind::Model {
            body = body.child(icon(crate::icons::provider_mark(&crate::accounts::base(s, it.id.split('/').next().unwrap_or_default())), 16.0).color(t.text)
                .key(format!("item-logo-{}", it.id)));
        }
        body = body.child(text(it.label.clone()).font(if on { BASE_MED } else { BASE }).color(t.text).truncate().shrink().min_w(0.0)
            .key(format!("item-label-{}", it.id)));
        if provider_row {
            body = body.child(text(it.hint.clone()).font(META).color(t.muted).truncate().shrink().min_w(0.0)
                .key(format!("item-provider-{}", it.id)));
        }
        let mut line = row().key(format!("item-{}", it.id)).w_full().h(rh).px(m::SPACE_2).gap(m::SPACE_2).center_y().radius(m::RADIUS_CONTROL).role("button").label(it.label.clone());
        if p.kind == Kind::Model {
            line = line.child(text(if it.favorite { "★" } else { "" }).font(BASE).color(t.accent).w(14.0));
        }
        line = line.child(body);
        if !provider_row && !it.hint.is_empty() {
            line = line.child(text(it.hint.clone()).font(META).color(t.muted).truncate().shrink().min_w(0.0));
        }
        let line = line.on_press(move |s: &mut State, tx: &mut Tx| choose(s, tx, Some(id.clone())));
        list = list.child(if on { line.fill(t.row_selected) } else if it.current { line.fill(t.panel).hover_fill(t.hover) } else { line.hover_fill(t.hover) });
    }
    let matches = format!("{total} {}", if total == 1 { "match" } else { "matches" });
    let mut card = col().w_full().py(m::POPOVER_PADDING)
        .child(row().key("head").w_full().px(m::CARD_PADDING).pb(m::SPACE_2).gap(m::SPACE_2).center_y()
            .child(text(title).font(META).color(t.muted))
            .child(row().key("picker-search").w_full().grow(1.0).shrink().min_w(0.0).h(m::HEIGHT_COMPACT)
                .px(m::SPACE_2).radius(m::RADIUS_CONTROL).fill(t.panel).border(1.0, t.border.alpha(0.6)).child(input))
            .child(text(matches).font(META).color(t.muted)))
        .child(col().key("items").w_full().px(m::POPOVER_PADDING).max_h(260.0).scroll(ScrollSpec::default()).child(list));
    if let Some(sel) = items.get(idx).filter(|i| !i.detail.is_empty() && !i.detail[0].is_empty()) {
        card = card.child(col().key("detail").w_full().px(m::CARD_PADDING).pt(m::SPACE_2).max_h(40.0).border_sides([1.0, 0.0, 0.0, 0.0], t.border)
            .child(text(sel.detail.join(" · ")).font(META).color(t.muted).wrap().max_lines(2)));
    } else {
        let pos = format!("{} of {total}", if total == 0 { 0 } else { idx + 1 });
        card = card.child(row().key("foot").w_full().px(m::CARD_PADDING).pt(m::SPACE_2).gap(m::SPACE_2).center_y()
            .child(text(if p.kind == Kind::Model { "↑↓ move · enter select · tab favorite · esc close" } else { "↑↓ move · tab/enter accept · esc close" }).font(META).color(t.muted).grow(1.0).shrink().min_w(0.0))
            .child(text(pos).font(META).color(t.muted)));
    }
    Some(card)
}

fn press_outside(s: &mut State, btn: PointerButton, p: PointerEvent, tx: &mut Tx) {
    if btn == PointerButton::Primary && (p.x < 0.0 || p.y < 0.0 || p.x > p.w || p.y > p.h) {
        if let Some(kind) = s.picker.as_ref().map(|p| p.kind) {
            s.picker_dismissed = Some((kind, crate::fmt::now()));
            dismiss(s, tx);
        }
    }
}

/// The phone's picker: a bottom sheet of 48 pt rows (docs/phone-design.md), with the desktop's filter and keys.
fn phone_sheet(s: &State, k: &Kit, t: &Tokens, title: &'static str, items: &[&PickItem], idx: usize) -> El {
    use crate::phone_style as style;
    use rune::el;
    let Some(p) = s.picker.as_ref() else { return col() };
    let total = items.len();
    let input = TextInput::new(&p.query).placeholder("Filter…").label(title).text_style(style::body(400.0))
        .plain()
        .on_edit(|s: &mut State| match s.picker.as_mut() { Some(p) => &mut p.query, None => &mut s.picker_idle_query })
        .on_change(|s: &mut State, _| { if let Some(p) = s.picker.as_mut() { p.idx = 0; } })
        .on_key(picker_key)
        .build(k).key("picker-input");
    let note = |words: String, key: &'static str| text(words).font(style::meta(400.0)).color(t.muted).wrap().pl(style::EDGE).pr(style::RIGHT).py(16.0).key(key);
    let mut list = col().w_full();
    if let Some(n) = &p.note { list = list.child(note(n.clone(), "note")); }
    else if items.is_empty() { list = list.child(note("No matches".into(), "none")); }
    for (i, it) in items.iter().enumerate() {
        let id = it.id.clone();
        let on = i == idx;
        let model = p.kind == Kind::Model;
        let name_style = if model { style::scaled(rune::TextStyle::new(14.0, 500.0).lh(21.0).mono()) } else { style::list(500.0) };
        let mut line = row().key(format!("item-{}", it.id)).w_full().min_h(48.0).pl(style::TEXT).pr(style::RIGHT).gap(8.0).center_y()
            .role("button").label(it.label.clone())
            .child(row().grow(1.0).shrink().min_w(0.0).gap(6.0).center_y()
                .child(text(it.label.clone()).font(name_style).color(t.text).truncate().shrink().min_w(0.0).key(format!("item-label-{}", it.id)))
                .child(text(if model && it.favorite { "★" } else { "" }).font(style::meta(400.0)).color(t.accent)));
        let by = if on { t.secondary } else { t.muted };
        if model && !it.hint.is_empty() {
            line = line.child(icon(crate::icons::provider_mark(&crate::accounts::base(s, it.id.split('/').next().unwrap_or_default())), 16.0).color(by)
                .key(format!("item-logo-{}", it.id)));
            line = line.child(text(it.hint.clone()).font(style::meta(400.0)).color(by).truncate().shrink().min_w(0.0).key(format!("item-provider-{}", it.id)));
        } else if !it.hint.is_empty() {
            line = line.child(text(it.hint.clone()).font(style::meta(400.0)).color(by).truncate().shrink().min_w(0.0));
        }
        if it.current {
            line = line.child(el().absolute(style::EDGE, 12.0).size(16.0, 24.0).center()
                .child(text("✓").font(style::list(700.0)).color(t.accent)));
        }
        let line = line.on_press(move |s: &mut State, tx: &mut Tx| choose(s, tx, Some(id.clone())));
        list = list.child(if on { line.fill(t.row_selected) } else { line.press_fill(style::pressed(t, t.raised)) });
    }
    let matches = format!("{total} {}", if total == 1 { "match" } else { "matches" });
    let mut card = col().w_full().corners([style::SHEET, style::SHEET, 0.0, 0.0]).fill(t.raised).pb(12.0)
        .child(crate::phone_parts::grabber(t))
        .child(row().key("head").w_full().pl(style::EDGE).pr(style::RIGHT).gap(8.0).items_end()
            .child(text(title).font(style::heading()).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
            .child(text(matches).font(style::meta(400.0)).color(t.muted)))
        .child(row().key("picker-search").w_full().min_h(48.0).pl(style::TEXT).pr(style::RIGHT).center_y().border_sides([0.0, 0.0, 1.0, 0.0], t.border)
            .child(col().grow(1.0).shrink().min_w(0.0).child(input.w_full()))
            .child(el().absolute(style::EDGE, 15.0).child(icon(&crate::icons::SEARCH, 18.0).color(t.muted))))
        .child(col().key("items").w_full().max_h(48.0 * 6.5).scroll(ScrollSpec::default())
            .on_scroll_offset_state(|s: &mut State, pos, tx: &mut Tx| crate::phone_sheet::list_scrolled(s, pos.offset[1], tx))
            .child(list));
    if let Some(sel) = items.get(idx).filter(|i| !i.detail.is_empty() && !i.detail[0].is_empty()) {
        card = card.child(col().key("detail").w_full().pl(style::EDGE).pr(style::RIGHT).pt(8.0)
            .child(text(sel.detail.join(" · ")).font(style::small(400.0)).color(t.muted).wrap().max_lines(2)));
    }
    card.on_any_press(press_outside)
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

/// The fixed header a started session opens with (NSH's `StartingContext`).
pub fn starting_card(s: &State, session_id: &str, st: &Value, window: u64, t: &Tokens) -> El {
    crate::starting_context::starting_card(s, session_id, st, window, t)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_picker_filters_on_the_ref_and_provider_as_well_as_the_name() {
        let item = |id: &str, label: &str, hint: &str, current: bool| PickItem {
            id: id.into(),
            label: label.into(),
            hint: hint.into(),
            current,
            detail: Vec::new(),
            favorite: false,
        };
        let mut p = Picker {
            kind: Kind::Model,
            target: Target::Composer,
            query: TextEdit::new("claude-sonnet-5.5"),
            idx: 0,
            items: vec![
                item("copilot/claude-sonnet-5.5", "Claude Sonnet 5.5", "copilot", true),
                item("openrouter/gpt-6-luna", "GPT-6 Luna", "openrouter", false),
            ],
            note: None,
        };
        assert_eq!(shown(&p).iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["copilot/claude-sonnet-5.5"]);
        p.query = TextEdit::new("luna");
        assert_eq!(shown(&p).iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["openrouter/gpt-6-luna"]);
        p.query = TextEdit::new("openrouter");
        assert_eq!(shown(&p).iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["openrouter/gpt-6-luna"]);
    }

    #[test]
    fn a_new_draft_shows_the_effort_core_remembers_without_masking_an_explicit_choice() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.draft_choice.agent = "build".into();
        s.draft_choice.model = "claude/opus-5.5".into();
        assert_eq!(current(&s).2, "", "nothing is known before Core answers");
        s.draft_ctx.answer = Some(json!({"session": {"model": "claude/opus-5.5", "effort": "high"}}));
        assert_eq!(current(&s).2, "high", "the model's remembered effort is the draft's");
        let mut tx = Tx::default();
        open(&mut s, Kind::Effort, &mut tx);
        let p = s.picker.as_ref().expect("effort picker opened");
        assert!(p.items.iter().any(|i| i.id == "high" && i.current), "the picker highlights the resolved effort: {:?}",
            p.items.iter().map(|i| (&i.id, i.current)).collect::<Vec<_>>());
        s.picker = None;
        s.draft_choice.effort = "low".into();
        assert_eq!(current(&s).2, "low", "an explicit draft choice wins");
    }

    #[test]
    fn changing_a_drafts_model_drops_its_explicit_effort_for_the_new_models_remembered_one() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.draft_choice.agent = "build".into();
        s.draft_choice.model = "claude/opus-5.5".into();
        s.draft_choice.effort = "low".into();
        apply_now(&mut s, Kind::Model, "openai/gpt-6".into());
        assert_eq!(s.draft_choice.model, "openai/gpt-6");
        assert!(s.draft_choice.effort.is_empty(), "the old model's explicit effort is dropped");
        s.draft_ctx.answer = Some(json!({"session": {"model": "openai/gpt-6", "effort": "medium"}}));
        assert_eq!(current(&s).2, "medium", "Core's remembered effort for the new model shows");
        apply_now(&mut s, Kind::Effort, "low".into());
        assert_eq!(current(&s).2, "low", "an effort picked after the switch still wins");
        apply_now(&mut s, Kind::Model, "openai/gpt-6".into());
        assert_eq!(current(&s).2, "low", "re-choosing the same model keeps the explicit effort");
    }

    #[test]
    fn cycling_effort_advances_through_the_models_levels_then_default_and_wraps() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.draft_choice.model = "m/x".into();
        s.catalog.insert("m/x".into(), crate::app::CatalogModel { name: "X".into(), provider: "m".into(), context: 0, efforts: vec!["low".into(), "high".into()], zmx: false, input_cost: None, output_cost: None, cache_read_cost: None, tiers: Vec::new() });
        s.draft_ctx.answer = Some(json!({"session": {"effort": "low"}}));
        assert_eq!(current(&s).2, "low", "a fresh draft shows the planned effort");
        let mut seen = vec![];
        for _ in 0..4 { cycle_effort(&mut s); seen.push(current(&s).2); }
        assert_eq!(seen, ["high", "", "low", "high"]);
    }

    #[test]
    fn model_picker_renders_scannable_rows_without_model_info() {
        fn picker_only(s: &State, _: &mut rune::Cx<State>) -> El {
            let body = picker_view(s, crate::theme::kit(true), crate::theme::tokens(true)).expect("picker view");
            col().w_full().h_full().child(body)
        }
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.catalog_order = vec!["codex/gpt-6".into(), "claude/sonnet".into()];
        s.catalog.insert(
            "codex/gpt-6".into(),
            crate::app::CatalogModel {
                name: "GPT 6".into(),
                provider: "codex".into(),
                context: 400_000,
                efforts: vec!["low".into(), "medium".into(), "high".into()],
                zmx: false,
                input_cost: None,
                output_cost: None,
                cache_read_cost: None,
                tiers: Vec::new(),
            },
        );
        s.catalog.insert(
            "claude/sonnet".into(),
            crate::app::CatalogModel {
                name: "Sonnet".into(),
                provider: "claude".into(),
                context: 200_000,
                efforts: vec![],
                zmx: false,
                input_cost: None,
                output_cost: None,
                cache_read_cost: None,
                tiers: Vec::new(),
            },
        );
        s.draft_choice.model = "codex/gpt-6".into();
        let mut tx = rune::Tx::default();
        open(&mut s, Kind::Model, &mut tx);
        let p = s.picker.as_ref().expect("model picker opened");
        assert_eq!(p.items.len(), 2);
        assert!(p.items[0].current);
        assert!(!p.items[1].current);
        assert!(p.items.iter().all(|i| i.detail.is_empty()));
        let mut rt = rune::Runtime::new(s, picker_only, (800.0, 600.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        let elems = rt.elements();
        let texts: Vec<&str> = elems.iter().filter_map(|e| e.text.as_deref()).collect();
        assert!(texts.contains(&"Change model"), "{texts:?}");
        assert!(texts.contains(&"GPT 6"), "{texts:?}");
        assert!(texts.contains(&"codex"), "{texts:?}");
        assert!(!texts.contains(&"✓"), "the current item is marked by its row fill, not a tick: {texts:?}");
        assert!(texts.contains(&"2 matches"), "{texts:?}");
        assert!(texts.contains(&"1 of 2"), "{texts:?}");
        assert!(!texts.iter().any(|t| t.contains("codex/gpt-6") || t.contains("Context:") || t.contains("Efforts:")), "{texts:?}");
    }

    #[test]
    fn a_press_outside_the_picker_closes_it_and_a_press_inside_does_not() {
        fn picker_only(s: &State, _: &mut rune::Cx<State>) -> El {
            let body = picker_view(s, crate::theme::kit(true), crate::theme::tokens(true));
            col().w_full().h(600.0).pb(0.0).child(col().h(400.0).w_full()).children(body)
        }
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.catalog_order = vec!["codex/gpt-6".into()];
        let mut tx = rune::Tx::default();
        open(&mut s, Kind::Model, &mut tx);
        let mut rt = rune::Runtime::new(s, picker_only, (800.0, 600.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        rt.pointer_down(400.0, 500.0);
        rt.pointer_up(400.0, 500.0);
        rt.frame(0.0);
        assert!(rt.state.picker.is_some(), "a press inside keeps it open");
        rt.pointer_down(400.0, 100.0);
        rt.pointer_up(400.0, 100.0);
        rt.frame(0.0);
        assert!(rt.state.picker.is_none(), "a press outside closes it");
    }
}
