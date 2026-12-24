//! First-run onboarding (plans/52, docs/inspector.md-adjacent manifest `[onboarding]`): the same tour as
//! NSH (`ui/onboarding.tsx`) and the TUI. The steps, agent rows and wording come from the manifest; this
//! module keeps the state, provider/model/search/browser actions and completion (`ui.onboarded`).

use rune::{TextEdit, Tx};
use serde_json::{Value, json};

use crate::app::{self, State};
use crate::commands;
use crate::model::Conn;
use crate::net;

pub fn tour() -> &'static Value { &commands::manifest()["onboarding"] }
pub fn steps() -> Vec<&'static Value> { tour()["step"].as_array().map(|a| a.iter().collect()).unwrap_or_default() }
pub fn agents() -> Vec<&'static Value> { tour()["agent"].as_array().map(|a| a.iter().collect()).unwrap_or_default() }
pub fn current(s: &Onboarding) -> &'static Value {
    let all = steps();
    all.get(s.step.min(all.len().saturating_sub(1))).copied().unwrap_or(&Value::Null)
}
pub fn kind(s: &Onboarding) -> &'static str { current(s)["kind"].as_str().unwrap_or("info") }
pub fn is_last(s: &Onboarding) -> bool { s.step + 1 >= steps().len() }
pub fn line_text(s: &Onboarding) -> Vec<String> { current(s)["lines"].as_array().into_iter().flatten().filter_map(Value::as_str).map(fill_keys).collect() }
pub fn title(s: &Onboarding) -> String { current(s)["title"].as_str().unwrap_or("").to_owned() }
pub fn tip(s: &Onboarding) -> Option<String> { current(s)["tip"].as_str().map(fill_keys) }
pub fn hints(s: &Onboarding) -> String {
    let key = match kind(s) { "agents" => "hints_agents", "provider" => "hints_rows", "search" => "hints_search", "browser" => "hints_browser", _ => "hints_info" };
    tour()[key].as_str().unwrap_or("").to_owned()
}

/// `{key:command}` becomes the command's GUI key, or its slash name.
pub fn fill_keys(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("{key:") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 5..];
        let Some(end) = after.find('}') else { out.push_str(&rest[start..]); return out };
        let id = &after[..end];
        let label = commands::by_id(id).and_then(|c| c.key.as_deref()).map(commands::key_label)
            .or_else(|| commands::manifest()["command"].as_array().into_iter().flatten().find(|c| c["id"].as_str() == Some(id)).and_then(|c| c["slash"].as_str()).map(|s| format!("/{s}")))
            .unwrap_or_else(|| id.to_owned());
        out.push_str(&label);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

#[derive(Default)]
pub struct Pick {
    /// The agent row the picker belongs to; empty means effort selection for `model`.
    pub agent: String,
    pub model: String,
    pub effort: bool,
    pub query: TextEdit,
    pub idx: usize,
}

#[derive(Default)]
pub struct Onboarding {
    pub open: bool,
    /// Offered or closed in this run, so a config reload never opens it again.
    pub offered: bool,
    pub step: usize,
    pub row: usize,
    pub pick: Option<Pick>,
    pub search_asked: bool,
    pub last_poll: Option<f64>,
}

fn config_value<'a>(s: &'a State, path: &str) -> Option<&'a Value> {
    let mut v = s.config.as_ref()?.get("values")?;
    for key in path.split('.') { v = v.get(key)?; }
    Some(v)
}

pub fn should_offer(config: Option<&Value>) -> bool {
    config.is_some_and(|c| c["values"]["ui"]["onboarded"] == json!(false))
}

pub fn maybe_offer(s: &mut State) {
    if s.onboarding.open || s.onboarding.offered || s.is_phone() || s.conn != Conn::Live { return; }
    if should_offer(s.config.as_ref()) { open(s); }
}

/// Show the tour from its first step (first run, palette, `/onboarding`, Settings › About).
pub fn open(s: &mut State) {
    s.onboarding = Onboarding { open: true, offered: true, ..Default::default() };
    s.provider_detail = None;
    s.provider_keying = false;
    s.settings_confirm = None;
    s.palette = None;
    s.switcher = None;
    s.picker = None;
    s.row_menu = None;
    s.centre = app::Centre::Session;
    crate::settings::load(s);
    app::load_config(s);
}

/// Finish or Skip: both mark this Core home as onboarded; Finish without a project opens Add project.
pub fn finish(s: &mut State, finished: bool, tx: &mut Tx) {
    s.onboarding.open = false;
    s.provider_detail = None;
    s.provider_keying = false;
    s.settings_confirm = None;
    app::set_config(s, "ui.onboarded", json!(true));
    if finished && s.project.is_none() { commands::run(s, "project.add", tx); }
}

pub fn back(s: &mut State) {
    if s.onboarding.pick.is_some() { s.onboarding.pick = None; return; }
    if s.onboarding.step > 0 { goto(s, s.onboarding.step - 1); }
}

pub fn next(s: &mut State) {
    if !is_last(&s.onboarding) { goto(s, s.onboarding.step + 1); }
}

fn goto(s: &mut State, step: usize) {
    s.onboarding.step = step;
    s.onboarding.row = 0;
    s.onboarding.pick = None;
    match kind(&s.onboarding) {
        "search" => { s.onboarding.search_asked = false; load_services(s); }
        "browser" => load_browser(s),
        _ => {}
    }
}

pub fn rows(s: &State) -> usize {
    match kind(&s.onboarding) {
        "provider" => providers(s).len(),
        "agents" => agents().len(),
        _ => 0,
    }
}

pub fn providers(s: &State) -> Vec<&Value> {
    s.settings_data.get("provider").and_then(Value::as_array).into_iter().flatten()
        .filter(|p| p["id"].as_str() != Some("mock") && !crate::accounts::is_pending(p)).collect()
}

pub fn connected(s: &State) -> bool { providers(s).iter().any(|p| p["connected"] == true) }

pub fn provider_status(s: &State, p: &Value) -> String {
    let id = p["id"].as_str().unwrap_or_default();
    let count = s.catalog_order.iter().filter(|r| r.starts_with(&format!("{id}/"))).count();
    if p["connected"] == true {
        let source = if p["key_source"].as_str() == Some("env") { format!("Using ${}", p["key_env"].as_str().unwrap_or("")) } else { "Connected".into() };
        format!("{source} · {count} model{}", if count == 1 { "" } else { "s" })
    } else {
        let mut parts = vec!["Not connected".to_owned()];
        if p["methods"].as_array().is_some_and(|m| m.iter().any(|x| x == "api_key")) { parts.push("API key".into()); }
        if p["verified"] != true { parts.push("unverified".into()); }
        parts.join(" · ")
    }
}

pub fn root_agent(s: &State, options: &[String]) -> String {
    config_value(s, "defaults.agent").and_then(Value::as_str).filter(|v| options.iter().any(|o| o == v))
        .map(str::to_owned).or_else(|| options.first().cloned()).unwrap_or_else(|| "build".into())
}

pub fn next_root_agent(s: &State, options: &[String]) -> String {
    let now = root_agent(s, options);
    let at = options.iter().position(|o| *o == now).unwrap_or(0);
    options.get((at + 1) % options.len().max(1)).cloned().unwrap_or(now)
}

pub fn agent_models(s: &State, name: &str) -> Vec<String> {
    config_value(s, &format!("agents.models.{name}")).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}
pub fn agent_model_ref(s: &State, name: &str) -> Option<String> { agent_models(s, name).into_iter().next() }
pub fn agent_model_line(s: &State, name: &str) -> String {
    let refs = agent_models(s, name);
    match refs.len() { 0 => "the session's model".into(), 1 => refs[0].clone(), _ => format!("{} +{}", refs[0], refs.len() - 1) }
}
pub fn agent_effort(s: &State, name: &str, model: &str) -> Option<String> {
    config_value(s, &format!("agents.efforts.{name}.{model}")).and_then(Value::as_str).map(str::to_owned)
}
pub fn default_effort(s: &State, name: &str) -> Option<String> {
    s.settings_data.get("agents")?["agents"].as_array()?.iter().find(|a| a["name"].as_str() == Some(name))
        .and_then(|a| a["effort"].as_str()).map(str::to_owned)
}
pub fn effort_line(s: &State, name: &str, model: &str) -> String {
    agent_effort(s, name, model).or_else(|| default_effort(s, name)).unwrap_or_else(|| "default".into())
}

fn patch_agent_models(s: &mut State, name: &str, model: Option<&str>) {
    let mut all = config_value(s, "agents.models").and_then(Value::as_object).cloned().unwrap_or_default();
    match model { Some(m) => { all.insert(name.to_owned(), json!([m])); }, None => { all.remove(name); } }
    app::set_config(s, "agents.models", Value::Object(all));
}

fn patch_agent_effort(s: &mut State, name: &str, model: &str, effort: Option<&str>) {
    let mut all = config_value(s, "agents.efforts").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut mine = all.get(name).and_then(Value::as_object).cloned().unwrap_or_default();
    if let Some(e) = effort { mine.insert(model.to_owned(), json!(e)); } else { mine.remove(model); }
    if mine.is_empty() { all.remove(name); } else { all.insert(name.to_owned(), Value::Object(mine)); }
    app::set_config(s, "agents.efforts", Value::Object(all));
}

fn remember_session(s: &mut State, model: &str, effort: Option<&str>) {
    s.draft_choice.model = model.to_owned();
    s.draft_choice.effort = effort.unwrap_or_default().to_owned();
    let root = root_agent(s, &["build".into(), "orchestrate".into()]);
    let mut body = json!({"agent": root, "model": model});
    if let Some(e) = effort { body["effort"] = json!(e); }
    net::send(&s.handle, "POST", "/api/model/last", Some(body), |_, _, _| {});
}

pub fn model_efforts(s: &State, model: &str) -> Vec<String> { s.catalog.get(model).map(|m| m.efforts.clone()).unwrap_or_default() }

pub fn activate(s: &mut State, tx: &mut Tx) {
    let row = s.onboarding.row;
    match kind(&s.onboarding) {
        "provider" => {
            if let Some(id) = providers(s).get(row).and_then(|p| p["id"].as_str()).map(str::to_owned) {
                crate::settings::open_provider(s, id);
            }
        }
        "agents" => {
            let Some(agent) = agents().get(row).copied() else { return };
            let name = agent["name"].as_str().unwrap_or_default();
            if agent["kind"].as_str() == Some("root") {
                let opts: Vec<String> = agent["options"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
                let next = next_root_agent(s, &opts);
                app::set_config(s, "defaults.agent", json!(next));
            } else if !connected(s) {
                s.notice = Some(tour()["no_provider"].as_str().unwrap_or("Connect a provider first.").into());
            } else {
                open_model_pick(s, name);
            }
        }
        "search" => retry_search(s),
        "browser" => retry_browser(s),
        _ => { if is_last(&s.onboarding) { finish(s, true, tx); } else { next(s); } }
    }
}

pub fn open_model_pick(s: &mut State, agent: &str) {
    s.onboarding.pick = Some(Pick { agent: agent.to_owned(), query: TextEdit::new(""), ..Default::default() });
}

pub fn pick_title(s: &Onboarding) -> String {
    let p = s.pick.as_ref();
    if p.is_some_and(|p| p.effort) { "Reasoning effort".into() }
    else if p.is_some_and(|p| p.agent == "session") { "Session model".into() }
    else { format!("Model for {}", p.map(|p| p.agent.clone()).unwrap_or_default()) }
}

pub fn pick_items(s: &State) -> Vec<(String, String, String)> {
    let Some(p) = s.onboarding.pick.as_ref() else { return Vec::new() };
    if p.effort {
        let mut items: Vec<(String, String, String)> = model_efforts(s, &p.model).into_iter().map(|e| (e.clone(), e, String::new())).collect();
        items.push(("default".into(), "(default)".into(), String::new()));
        return items;
    }
    let q = p.query.text.to_lowercase();
    let mut items = Vec::new();
    if p.agent != "session" { items.push(("none".into(), "Use the session's model".into(), "no model set for this agent".into())); }
    for r in &s.catalog_order {
        let name = s.catalog.get(r).map(|m| m.name.clone()).unwrap_or_else(|| r.clone());
        if p.agent == "session" && s.catalog.get(r).is_some_and(|m| m.zmx) { continue; }
        if !q.is_empty() && !r.to_lowercase().contains(&q) && !name.to_lowercase().contains(&q) { continue; }
        items.push((r.clone(), r.clone(), name));
    }
    items
}

pub fn choose(s: &mut State, id: &str) {
    let Some(p) = s.onboarding.pick.take() else { return };
    if p.effort {
        if p.agent == "session" {
            let effort = if id == "default" { None } else { Some(id) };
            remember_session(s, &p.model, effort);
        } else {
            patch_agent_effort(s, &p.agent, &p.model, (id != "default").then_some(id));
        }
        return;
    }
    if p.agent == "session" {
        if id == "none" { return; }
        remember_session(s, id, None);
        if !model_efforts(s, id).is_empty() {
            s.onboarding.pick = Some(Pick { agent: "session".into(), model: id.to_owned(), effort: true, query: TextEdit::new(""), idx: 0 });
        }
    } else {
        let model = (id != "none").then_some(id);
        patch_agent_models(s, &p.agent, model);
        if let Some(m) = model.filter(|m| !model_efforts(s, m).is_empty()) {
            s.onboarding.pick = Some(Pick { agent: p.agent.clone(), model: m.to_owned(), effort: true, query: TextEdit::new(""), idx: 0 });
        }
    }
}

/// `e` on an agents row: open the effort picker for the model the row writes.
pub fn open_effort(s: &mut State) {
    if kind(&s.onboarding) != "agents" { return; }
    let Some(agent) = agents().get(s.onboarding.row).copied() else { return };
    let name = agent["name"].as_str().unwrap_or_default();
    if agent["kind"].as_str() == Some("root") { return; }
    let model = if name == "session" { (!s.draft_choice.model.is_empty()).then(|| s.draft_choice.model.clone()) } else { agent_model_ref(s, name) };
    match model {
        Some(m) if !model_efforts(s, &m).is_empty() => {
            s.onboarding.pick = Some(Pick { agent: name.to_owned(), model: m, effort: true, query: TextEdit::new(""), idx: 0 });
        }
        Some(_) => {}
        None => s.notice = Some("Pick a model first".into()),
    }
}

pub fn pick_move(s: &mut State, delta: isize) {
    let n = pick_items(s).len();
    if let Some(p) = s.onboarding.pick.as_mut() { p.idx = (p.idx as isize + delta).clamp(0, n.saturating_sub(1) as isize) as usize; }
}

pub fn pick_take(s: &State) -> Option<String> {
    let p = s.onboarding.pick.as_ref()?;
    pick_items(s).get(p.idx.min(pick_items(s).len().saturating_sub(1))).map(|(id, _, _)| id.clone())
}

// ---------------------------------------------------------------------------------------- support data

pub fn load_services(s: &mut State) {
    net::send(&s.handle, "GET", "/api/services", None, |s: &mut State, r, _| { if let Ok(v) = r { s.settings_data.insert("services", v); } });
}

pub fn load_browser(s: &mut State) {
    net::send(&s.handle, "GET", "/api/browser", None, |s: &mut State, r, _| { if let Ok(v) = r { s.settings_data.insert("browser", v); } });
}

pub fn search_service(s: &State) -> Option<&Value> {
    s.settings_data.get("services")?["services"].as_array()?.iter().find(|x| x["id"] == "search")
}

pub fn search_state(s: &State) -> String {
    search_service(s).and_then(|v| v["state"].as_str()).unwrap_or("loading").to_owned()
}

pub fn search_lines(s: &State) -> Vec<String> {
    let Some(status) = search_service(s) else { return vec![commands::ui_text("web_search.loading", &[])] };
    let key = match status["state"].as_str() {
        Some("running") => "web_search.state.running", Some("starting") => "web_search.state.starting",
        Some("stopped") => "web_search.state.stopped", Some("absent") => "web_search.state.absent", _ => "web_search.state.unavailable",
    };
    let mut lines = vec![commands::ui_text(key, &[])];
    if let Some(url) = status["url"].as_str().filter(|u| !u.is_empty()) { lines.push(url.to_owned()); }
    if let Some(detail) = status["detail"].as_str().filter(|d| !d.is_empty()) { lines.push(detail.to_owned()); }
    if let Some(runtime) = status["runtime"].as_str().filter(|r| !r.is_empty()) { lines.push(commands::ui_text("web_search.runtime", &[("runtime", runtime.to_owned())])); }
    lines
}

pub fn start_search(s: &mut State) {
    net::send(&s.handle, "POST", "/api/services/search/start", Some(json!({})), |s: &mut State, r, _| {
        if let Err(e) = r { s.notice = Some(e); }
        load_services(s);
    });
}

pub fn retry_search(s: &mut State) { s.onboarding.search_asked = true; start_search(s); }

pub fn retry_browser(s: &mut State) { s.settings_data.remove("browser"); load_browser(s); }

pub fn browser_lines(s: &State) -> Vec<String> {
    let Some(status) = s.settings_data.get("browser") else { return vec!["loading status…".into()] };
    let mine = status["mode"].as_str() == Some("chrome");
    let found = if mine { &status["chrome"] } else { &status["browser"] };
    let mut lines = vec![if status["ok"] == true { "ready".into() } else { "not ready".into() }];
    if let Some(name) = found["name"].as_str() { lines.push(format!("{name} · {}", if mine { "your Chrome profile" } else { "own profile" })); }
    lines.extend(status["problems"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
    if let Some(note) = status["note"].as_str().filter(|n| !n.is_empty()) { lines.push(note.to_owned()); }
    lines
}

/// While the search step is open, poll its status and start SearXNG once Core reports it can.
pub fn poll(s: &mut State) {
    if !s.onboarding.open { return; }
    let search = kind(&s.onboarding) == "search";
    let last = s.onboarding.last_poll;
    if search && last.is_none_or(|at| s.now - at >= 2.0) {
        s.onboarding.last_poll = Some(s.now);
        load_services(s);
        if !s.onboarding.search_asked {
            let state = search_service(s).and_then(|v| v["state"].as_str()).map(str::to_owned);
            if state.as_deref().is_some_and(|x| !matches!(x, "running" | "unavailable" | "starting")) {
                s.onboarding.search_asked = true;
                start_search(s);
            }
        }
    }
}

pub fn command(s: &mut State, id: &str, _tx: &mut Tx) -> bool {
    match id {
        "app.onboarding" => { open(s); true }
        "onboarding.back" => { back(s); true }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_an_explicit_false_offers_the_tour() {
        assert!(should_offer(Some(&json!({"values":{"ui":{"onboarded":false}}}))));
        assert!(!should_offer(Some(&json!({"values":{"ui":{"onboarded":true}}}))));
        assert!(!should_offer(Some(&json!({"values":{}}))));
    }

    #[test]
    fn keys_fill_from_the_manifest_and_fall_back_to_slashes() {
        assert_eq!(fill_keys("press {key:session.new}"), "press ⌘N");
        assert_eq!(fill_keys("run {key:made.up}"), "run made.up");
        assert!(fill_keys("run /onboarding").contains("/onboarding"));
    }
}
