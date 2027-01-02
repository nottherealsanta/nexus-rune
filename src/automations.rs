//! The Automations list (`automations.open`, plan 56): every automation of this project (or of all
//! projects), its schedule and last check, an opened automation's details and recent checks, and the
//! pause/resume, run-now, edit and delete actions. This is NSH's `automations.ts` + `src/ui/automations.tsx`
//! and the TUI's `app/automations.rs`; the Core endpoints are `/api/automation`.

use std::collections::HashMap;

use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit, ScrollBar};
use serde_json::{Value, json};

use crate::app::State;
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META, MONO};

/// The delete confirmation shown over the list (`d`).
#[derive(Clone, Debug)]
pub struct Delete {
    pub id: String,
    pub name: String,
    pub path: String,
}

/// The list's data and view state, kept in the client while the dialog is open or closed.
#[derive(Default)]
pub struct Automations {
    pub open: bool,
    /// All projects (`a` switches); otherwise this project and the global ones that run in it.
    pub all: bool,
    /// Core's list, `None` until the first answer.
    pub list: Option<Vec<Value>>,
    pub error: Option<String>,
    /// Each opened automation's details (its file and recent checks), by id.
    pub details: HashMap<String, Value>,
    pub selected: usize,
    /// The row whose details are shown inline, if any.
    pub opened: Option<usize>,
    /// The id whose details are open, so a refresh reads them again.
    pub open_id: Option<String>,
    pub confirm: Option<Delete>,
    /// Incremented per list read so a stale answer does not overwrite a newer scope.
    seq: u64,
}

impl Automations {
    fn entries(&self) -> &[Value] { self.list.as_deref().unwrap_or(&[]) }

    fn clamp(&mut self) {
        let n = self.entries().len();
        self.selected = self.selected.min(n.saturating_sub(1));
        self.opened = self.opened.filter(|i| *i < n);
    }

    fn entry(&self, index: usize) -> Option<&Value> { self.entries().get(index) }
}

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') { out.push(b as char); }
        else { out.push_str(&format!("%{b:02X}")); }
    }
    out
}

/// `automations.open`: open the list on this project and read it from Core.
pub fn open(s: &mut State) {
    s.automations = Automations { open: true, ..Default::default() };
    s.model.bump();
    load(s);
}

pub fn close(s: &mut State) {
    s.automations.open = false;
    s.automations.confirm = None;
    s.model.bump();
}

/// `GET /api/automation` for the rail: how many automations exist in any project.
pub fn load_rail(s: &mut State) {
    net::send(&s.handle, "GET", "/api/automation", None, |s: &mut State, r, _| {
        let Ok(v) = r else { return };
        s.rail_automations = v["automations"].as_array().map_or(0, Vec::len);
        s.model.bump();
    });
}

/// Read the list again (and the open automation's details).
pub fn load(s: &mut State) {
    if !s.automations.open { return; }
    s.automations.seq = s.automations.seq.wrapping_add(1);
    let seq = s.automations.seq;
    let project = if s.automations.all { None } else { s.project.clone() };
    let path = project.as_ref().map_or_else(|| "/api/automation".to_owned(), |p| format!("/api/automation?project={}", enc(p)));
    net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
        if !s.automations.open || s.automations.seq != seq { return; }
        match r {
            Ok(v) => {
                s.automations.list = Some(v["automations"].as_array().cloned().unwrap_or_default());
                s.automations.error = None;
            }
            Err(e) => s.automations.error = Some(e),
        }
        s.automations.clamp();
        if let Some(id) = s.automations.open_id.clone() { load_detail(s, &id); }
        s.model.bump();
    });
}

/// Read one automation's details (its file and recent checks).
pub fn load_detail(s: &mut State, id: &str) {
    let id = id.to_owned();
    let key = id.clone();
    net::send(&s.handle, "GET", format!("/api/automation/{}", enc(&id)), None, move |s: &mut State, r, _| {
        if let Ok(v) = r {
            s.automations.details.insert(key, v);
            s.model.bump();
        }
    });
}

/// Select a row; its details are read, as NSH's selection effect does.
fn select(s: &mut State, index: usize) {
    let n = s.automations.entries().len();
    if n == 0 { return; }
    let index = index.min(n - 1);
    s.automations.selected = index;
    if let Some(id) = s.automations.entry(index).and_then(|a| a["id"].as_str()).map(str::to_owned) {
        s.automations.open_id = Some(id.clone());
        load_detail(s, &id);
    }
    s.model.bump();
}

/// Open or close the selected row's details.
fn toggle_details(s: &mut State) {
    if s.automations.entries().is_empty() { return; }
    let selected = s.automations.selected;
    s.automations.opened = (s.automations.opened != Some(selected)).then_some(selected);
    if s.automations.opened.is_some() { select(s, selected); }
    s.model.bump();
}

/// `a`: switch between this project and all projects.
fn toggle_scope(s: &mut State) {
    s.automations.all = !s.automations.all;
    s.automations.list = None;
    s.automations.selected = 0;
    s.automations.opened = None;
    s.automations.open_id = None;
    s.model.bump();
    load(s);
}

/// `o`: open the selected automation's newest run.
fn open_newest_run(s: &mut State) {
    let id = s.automations.entry(s.automations.selected)
        .and_then(|a| a["last"]["sessions"].as_array()).and_then(|x| x.last()).and_then(Value::as_str).map(str::to_owned);
    match id {
        Some(id) => { close(s); crate::app::open_session(s, id); }
        None => s.notice = Some("No run yet".into()),
    }
}

/// `e`: open the selected automation's file in the editor, when it is one of this project's files.
fn edit(s: &mut State) {
    let path = s.automations.entry(s.automations.selected).and_then(|a| a["path"].as_str()).map(str::to_owned);
    let Some(path) = path else { return };
    let project = s.project.clone();
    let root = project.as_ref().and_then(|p| s.model.projects.get(p)).map(|p| p.path.clone());
    let relative = root.as_ref().and_then(|root| {
        let root = root.trim_end_matches('/');
        path.strip_prefix(&format!("{root}/")).map(str::to_owned)
    });
    let Some(relative) = relative.filter(|r| !r.is_empty()) else {
        s.notice = Some(format!("Not in this project's files: {path}"));
        return;
    };
    let Some(project) = project else { return };
    close(s);
    crate::layout::open(s, crate::layout::Tab::File(crate::layout::FileRef { project, root: root.unwrap_or_default(), path: relative }));
}

/// Ask before deleting the selected automation's file and check history.
fn ask_delete(s: &mut State) {
    let Some(a) = s.automations.entry(s.automations.selected) else { return };
    let Some(id) = a["id"].as_str().map(str::to_owned) else { return };
    s.automations.confirm = Some(Delete {
        id,
        name: a["name"].as_str().unwrap_or("automation").to_owned(),
        path: a["path"].as_str().unwrap_or("").to_owned(),
    });
    s.model.bump();
}

fn delete_confirmed(s: &mut State) {
    let Some(d) = s.automations.confirm.take() else { return };
    s.automations.details.remove(&d.id);
    if s.automations.open_id.as_deref() == Some(d.id.as_str()) {
        s.automations.open_id = None;
        s.automations.opened = None;
    }
    s.model.bump();
    net::send(&s.handle, "DELETE", format!("/api/automation/{}", enc(&d.id)), None, move |s: &mut State, r, _| {
        match r {
            Ok(_) => s.notice = Some("Automation deleted".into()),
            Err(e) => s.notice = Some(format!("Automation action failed: {e}")),
        }
        load(s);
    });
}

/// Pause or resume (`toggle`), or check now (`run`).
fn action(s: &mut State, action: &str) {
    let Some(entry) = s.automations.entry(s.automations.selected).cloned() else { return };
    let Some(id) = entry["id"].as_str().map(str::to_owned) else { return };
    if entry["error"].as_str().is_some() {
        s.notice = Some("Fix the automation's file first".into());
        return;
    }
    let verb = if action == "toggle" {
        if entry["paused"].as_bool() == Some(true) { "resume" }
        else if entry["enabled"].as_bool() == Some(false) {
            s.notice = Some("This automation is off in its file (enabled: false)".into());
            return;
        } else { "pause" }
    } else { action };
    let verb = verb.to_owned();
    net::send(&s.handle, "POST", format!("/api/automation/{}/{verb}", enc(&id)), Some(json!({})), move |s: &mut State, r, _| {
        match r {
            Ok(v) => s.notice = Some(match verb.as_str() {
                "pause" => "Automation paused".into(),
                "resume" => "Automation resumed".into(),
                _ => format!("Checked: {}", firing_outcome(&v)),
            }),
            Err(e) => s.notice = Some(format!("Automation action failed: {e}")),
        }
        load(s);
    });
}

/// The list's own keys; Esc and the arrows are shared overlay keys.
pub fn key(s: &mut State, ev: &KeyEvent) -> bool {
    if !s.automations.open { return false; }
    let modified = ev.mods.cmd || ev.mods.ctrl || ev.mods.alt;
    if s.automations.confirm.is_some() {
        if ev.key == Key::Escape { s.automations.confirm = None; s.model.bump(); return true; }
        if ev.key == Key::Enter { delete_confirmed(s); return true; }
        return !modified;
    }
    match &ev.key {
        Key::Escape => close(s),
        Key::Up => select(s, s.automations.selected.saturating_sub(1)),
        Key::Down => select(s, s.automations.selected + 1),
        Key::Enter => toggle_details(s),
        Key::Text(k) if modified => return false,
        Key::Text(k) if k == " " => action(s, "toggle"),
        Key::Text(k) if k.eq_ignore_ascii_case("r") => action(s, "run"),
        Key::Text(k) if k.eq_ignore_ascii_case("o") => open_newest_run(s),
        Key::Text(k) if k.eq_ignore_ascii_case("e") => edit(s),
        Key::Text(k) if k.eq_ignore_ascii_case("d") => ask_delete(s),
        Key::Text(k) if k.eq_ignore_ascii_case("a") => toggle_scope(s),
        _ => {}
    }
    true
}

/// A firing's outcome as one line: `started · 2 sessions`, `skipped · nothing new since the last run`.
pub fn firing_outcome(firing: &Value) -> String {
    let status = firing["status"].as_str().unwrap_or("unknown");
    let sessions = firing["sessions"].as_array().map_or(0, Vec::len);
    if status == "started" {
        return format!("started · {sessions} {}", if sessions == 1 { "session" } else { "sessions" });
    }
    match firing["reason"].as_str() {
        Some(reason) => format!("{status} · {reason}"),
        None => status.to_owned(),
    }
}

/// What a firing's condition found: `3 matched · 1 new: PROJ-1`.
pub fn condition_result(data: &Value) -> Option<String> {
    let matched = data["matched"].as_u64()?;
    let mut out = format!("{matched} matched");
    if let Some(new) = data["new"].as_u64() { out.push_str(&format!(" · {new} new")); }
    let keys: Vec<&str> = data["matches"].as_array().into_iter().flatten().filter_map(|m| m["key"].as_str()).collect();
    if !keys.is_empty() {
        out.push_str(": ");
        out.push_str(&keys.iter().take(5).cloned().collect::<Vec<_>>().join(", "));
        if keys.len() > 5 { out.push_str(&format!(" +{} more", keys.len() - 5)); }
    }
    Some(out)
}

/// Lines of a model's input or answer shown in an automation's details.
const MODEL_LINES: usize = 12;

fn clip_lines(text: &str, max: usize) -> Vec<String> {
    let text = text.trim_end_matches(['\r', '\n']);
    let all: Vec<String> = if text.is_empty() { Vec::new() } else { text.split('\n').map(|l| l.trim_end_matches('\r').to_owned()).collect() };
    if all.len() > max {
        let mut out: Vec<String> = all.iter().take(max).cloned().collect();
        out.push(format!("… {} more lines", all.len() - max));
        out
    } else { all }
}

fn clock(at: &Value, format: &str) -> String {
    match at.as_f64() {
        Some(at) => crate::fmt::clock_with(at, format),
        None => "?".into(),
    }
}

/// The name of the General agent that runs this automation.
fn general_agent(s: &State, summary: &Value) -> Option<String> {
    let id = summary["general_agent"].as_str()?;
    Some(s.model.general.name_for(id).unwrap_or(id).to_owned())
}

/// Everything shown when an automation's entry opens (the TUI's `automation_details`).
/// The same data with extra accounts' refs named by their label.
fn named_models(s: &State, summary: &Value, detail: Option<&Value>) -> (Value, Option<Value>) {
    let name = |v: &mut Value| if let Some(r) = v.as_str() { *v = Value::from(crate::accounts::ref_text(s, r)); };
    let mut summary = summary.clone();
    if let Some(model) = summary.get_mut("model") { name(model); }
    // A routine's agent is a General agent, known by its name.
    if let Some(agent) = general_agent(s, &summary) { summary["agent"] = agent.into(); }
    let mut detail = detail.cloned();
    for firing in detail.iter_mut().flat_map(|d| d["firings"].as_array_mut()).flatten() {
        for key in ["check", "grouping"] {
            if let Some(model) = firing.get_mut("data").and_then(|d| d.get_mut(key)).and_then(|r| r.get_mut("model")) { name(model); }
        }
    }
    (summary, detail)
}

pub fn details_text(summary: &Value, detail: Option<&Value>, format: &str) -> String {
    if let Some(error) = summary["error"].as_str() {
        return format!("Error: {error}\nFile: {}", summary["path"].as_str().unwrap_or(""));
    }
    let mut lines = Vec::new();
    let next = if summary["active"] == true && summary["next_due"].is_number() {
        format!(" · next {}", clock(&summary["next_due"], format))
    } else { String::new() };
    lines.push(format!("Schedule: {}{next}", summary["schedule"].as_str().unwrap_or("")));
    lines.push(match summary["condition"]["summary"].as_str() {
        Some(c) if !c.is_empty() => format!("Condition: {c}"),
        None => "Condition: none (every check runs the prompt)".into(),
        Some(_) => "Condition: none (every check runs the prompt)".into(),
    });
    lines.push(format!("Repeat: {} · Batch: {} · Runs in: {}",
        summary["repeat"].as_str().unwrap_or("new"),
        summary["batch"].as_str().unwrap_or("one"),
        summary["run_in"].as_str().unwrap_or("checkout")));
    let limits = &summary["limits"];
    lines.push(match limits["tokens"].as_u64().filter(|t| *t > 0) {
        Some(tokens) => format!("Limits: {} steps · {} min · {tokens} tokens", limits["steps"].as_u64().unwrap_or(0), limits["minutes"].as_u64().unwrap_or(0)),
        None => format!("Limits: {} steps · {} min · no token cap", limits["steps"].as_u64().unwrap_or(0), limits["minutes"].as_u64().unwrap_or(0)),
    });
    lines.push(format!("Agent: {} · Model: {}",
        summary["agent"].as_str().unwrap_or("default"),
        summary["model"].as_str().unwrap_or("default")));
    lines.push(format!("File: {}", summary["path"].as_str().unwrap_or("")));
    lines.push(String::new());
    let firings = detail.and_then(|d| d["firings"].as_array());
    if firings.is_none() {
        lines.push("Recent checks: loading…".into());
    } else if firings.is_some_and(Vec::is_empty) {
        lines.push("Recent checks: none yet".into());
    } else {
        let firings = firings.unwrap();
        lines.push("Recent checks:".into());
        for f in firings.iter().take(10) {
            let manual = if f["trigger"].as_str() == Some("manual") { " (run now)" } else { "" };
            lines.push(format!("  {} {}{manual}", clock(&f["started"], format), firing_outcome(f)));
            if let Some(result) = condition_result(&f["data"]) { lines.push(format!("      {result}")); }
            for note in f["data"]["notifications"].as_array().into_iter().flatten() {
                lines.push(format!("      notified: {}: {}", note["title"].as_str().unwrap_or(""), note["message"].as_str().unwrap_or("")));
            }
        }
        // The newest model call (a plain-words check or a grouping), as the model read and answered it.
        let asked = firings.iter().find_map(|f| {
            [("check", "plain-words check"), ("grouping", "grouping")].into_iter()
                .find(|(key, _)| f["data"][key].is_object())
                .map(|(key, label)| (label, &f["data"][key]))
        });
        if let Some((label, record)) = asked {
            lines.push(String::new());
            lines.push(format!("Last {label} by {}:", record["model"].as_str().unwrap_or("a model")));
            for (name, key) in [("Asked", "input"), ("Answered", "answer")] {
                lines.push(format!("  {name}:"));
                for l in clip_lines(record[key].as_str().unwrap_or(""), MODEL_LINES) { lines.push(format!("    {l}")); }
            }
        }
    }
    lines.join("\n")
}

/// A key colour for the last check's status.
fn last_color(t: &Tokens, status: &str) -> rune::Color {
    match status {
        "started" => t.success,
        "error" => t.error,
        _ => t.muted,
    }
}

fn action_button(label: &'static str, key: String, enabled: bool, t: &Tokens, run: impl Fn(&mut State) + 'static) -> El {
    let color = if enabled { t.secondary } else { t.faint };
    let mut b = el().key(key).h(22.0).px(8.0).radius(3.0).center()
        .role("button").label(label);
    if enabled { b = b.hover_fill(t.hover).on_press(move |s: &mut State| run(s)); }
    b.child(text(label).font(META).color(color))
}

/// Draw the Automations modal while open.
pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    if !s.automations.open { return; }
    if let Some(d) = &s.automations.confirm {
        let body = col().w_full().gap(6.0)
            .child(text(format!("Delete {}?", d.name)).font(BASE).color(t.text))
            .child(text(format!("Removes {} and its check history.", d.path)).font(BASE).color(t.secondary).wrap())
            .child(text("This cannot be undone.").font(BASE).color(t.warning));
        let footer = crate::dialog_footer::bar(t, Some("enter delete · esc cancel"), vec![
            crate::dialog_footer::button("Delete", rune_kit::ButtonVariant::Danger)
                .on_press(|s: &mut State| delete_confirmed(s)).build(k)
                .key("automation-delete-confirm").tab_always(true),
        ]);
        Dialog::new("automation-delete", "Delete automation").open(true).width(480.0).fit()
            .on_close(|s: &mut State| { s.automations.confirm = None; s.model.bump(); })
            .child(col().w_full().px(16.0).child(body))
            .footer(footer).build(k, layer);
        return;
    }
    let all = s.automations.all;
    let title = if all { "Automations · All projects" } else { "Automations · This project" };
    let mut list = col().key("automations-list").w_full().gap(2.0);
    if let Some(e) = &s.automations.error {
        list = list.child(text(format!("Could not refresh: {e}")).font(BASE).color(t.warning).py(6.0));
    }
    let entries = s.automations.entries();
    if entries.is_empty() {
        let note = if s.automations.list.is_none() && s.automations.error.is_none() {
            "Loading…"
        } else {
            "No automations. Add a file under .nexus/automations/ or ask an agent to make one."
        };
        list = list.child(text(note).font(BASE).color(t.muted).py(8.0).key("automations-empty"));
    }
    let mut heading = String::new();
    for (i, a) in entries.iter().enumerate() {
        let group = if a["scope"].as_str() == Some("global") { "Global".to_owned() }
            else { a["project_id"].as_str().and_then(|p| s.model.projects.get(p)).map_or_else(|| "Project".to_owned(), |p| p.name.clone()) };
        if group != heading {
            heading = group;
            list = list.child(text(heading.clone()).font(BASE_MED).color(t.secondary).pt(8.0).pb(2.0).key(format!("automations-group-{i}")));
        }
        let id = a["id"].as_str().unwrap_or_default().to_owned();
        let name = a["name"].as_str().unwrap_or("automation").to_owned();
        let active = a["active"] == true;
        let enabled = a["enabled"] != false;
        let error = a["error"].as_str().map(str::to_owned);
        let mut meta: Vec<(String, rune::Color)> = Vec::new();
        if let Some(agent) = general_agent(s, a) { meta.push((agent, t.muted)); }
        if error.is_none() { meta.push((a["schedule"].as_str().unwrap_or("").to_owned(), t.muted)); }
        if error.is_some() { meta.push(("error".into(), t.error)); }
        else if !active && !enabled { meta.push(("off in its file".into(), t.muted)); }
        else if !active { meta.push(("paused".into(), t.warning)); }
        if a["running"] == true { meta.push(("checking".into(), t.info)); }
        else if let Some(status) = a["last"]["status"].as_str() { meta.push((format!("last {status}"), last_color(t, status))); }
        let description = error.clone().or_else(|| a["description"].as_str().filter(|d| !d.is_empty()).map(str::to_owned))
            .or_else(|| a["condition"]["summary"].as_str().filter(|d| !d.is_empty()).map(str::to_owned))
            .unwrap_or_else(|| "No condition: every check runs the prompt".into());
        let mut r = row().key(format!("automation-{id}")).w_full().min_h(34.0).px(10.0).py(3.0).gap(8.0).center_y().radius(3.0)
            .role("button").label(format!("Automation {name}"))
            .child(text(name.clone()).font(BASE).color(t.text).shrink())
            .child(text(description).font(META).color(t.muted).truncate().grow(1.0).shrink().min_w(0.0));
        for (m, c) in meta { r = r.child(text(m).font(META).color(c)); }
        let switch_id = id.clone();
        let switch = action_button(if active { "Pause" } else { "Resume" }, format!("automation-switch-{id}"), error.is_none() && enabled && active, t,
            move |s: &mut State| { select_by_id(s, &switch_id); action(s, "toggle"); });
        let run_id = id.clone();
        let run = action_button("Run", format!("automation-run-{id}"), error.is_none(), t,
            move |s: &mut State| { select_by_id(s, &run_id); action(s, "run"); });
        let index = i;
        r = r.child(switch).child(run)
            .on_press(move |s: &mut State| { s.automations.selected = index; toggle_details(s); });
        if i == s.automations.selected { r = r.fill(t.row_selected); } else { r = r.hover_fill(t.hover); }
        list = list.child(r);
        if s.automations.opened == Some(i) {
            let detail = a["id"].as_str().and_then(|id| s.automations.details.get(id));
            let (summary, detail) = named_models(s, a, detail);
                let body = details_text(&summary, detail.as_ref(), s.time_format());
            list = list.child(col().key(format!("automation-details-{id}")).w_full().px(10.0).py(8.0).mb(4.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
                .child(text(body).font(MONO).color(t.secondary).wrap()));
        }
    }
    // An open automation's details swap the list's keys for its file's (the TUI's `draw_automations`).
    let opened = s.automations.opened.is_some();
    let has = !entries.is_empty();
    let mut hints = Vec::new();
    if opened {
        hints.extend(["enter close", "r run now", "o open run", "e edit", "d delete"]);
    } else {
        if has { hints.extend(["enter details", "space pause", "r run now", "o open run", "e edit", "d delete"]); }
        hints.push(if all { "a this project" } else { "a all projects" });
    }
    hints.push("esc close");
    let footer = crate::dialog_footer::bar(t, Some(&hints.join(" · ")), vec![
        text(format!("{} {}", entries.len(), if entries.len() == 1 { "automation" } else { "automations" })).font(META).color(t.muted),
    ]);
    Dialog::new("automations", title).open(true).width(760.0).fit().on_close(close)
        .child(col().w_full().px(16.0).max_h(480.0).scroll(ScrollSpec::default()).focusable(true).autofocus()
            .on_key(|s: &mut State, ev: &KeyEvent, _: &mut Tx| key(s, ev))
            .child(list).scroll_bar_styled(crate::theme::scroll_style(t)))
        .footer(footer)
        .build(k, layer);
}

/// Select a row by id (a row's switch or Run button was pressed).
fn select_by_id(s: &mut State, id: &str) {
    if let Some(i) = s.automations.entries().iter().position(|a| a["id"].as_str() == Some(id)) {
        s.automations.selected = i;
    }
}

/// An automation told the user something (its run's `notify`, or Nexus's notice of a failure).
pub fn event(s: &mut State, e: &Value) {
    let ty = e.get("type").and_then(Value::as_str).unwrap_or("");
    let data = e.get("data").unwrap_or(&Value::Null);
    match ty {
        "automation.updated" | "automation.fired" | "automation.run_stopped" => {
            if s.automations.open { load(s); }
            load_rail(s);
        }
        "automation.notified" => {
            let title = data["title"].as_str().unwrap_or("Automation");
            let message = data["message"].as_str().unwrap_or("");
            s.notice = Some(format!("{title}: {message}"));
            s.model.bump();
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn outcome_lines_match_nsh() {
        assert_eq!(firing_outcome(&json!({"status": "started", "sessions": ["a"]})), "started · 1 session");
        assert_eq!(firing_outcome(&json!({"status": "started", "sessions": ["a", "b"]})), "started · 2 sessions");
        assert_eq!(firing_outcome(&json!({"status": "skipped", "reason": "nothing new"})), "skipped · nothing new");
        assert_eq!(firing_outcome(&json!({"status": "error"})), "error");
    }

    #[test]
    fn condition_result_matches_nsh() {
        assert_eq!(condition_result(&json!({"matched": 3, "new": 1, "matches": [{"key": "PROJ-1"}]})).as_deref(),
            Some("3 matched · 1 new: PROJ-1"));
        let keys: Vec<Value> = (0..7).map(|i| json!({"key": format!("K{i}")})).collect();
        assert_eq!(condition_result(&json!({"matched": 7, "matches": keys})).as_deref(),
            Some("7 matched: K0, K1, K2, K3, K4 +2 more"));
        assert_eq!(condition_result(&json!({})), None);
    }

    #[test]
    fn a_routine_names_its_general_agent() {
        let app = rune::App::new(rune::AppSpec::new("Test", (100.0, 100.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.apply_general_agents(&json!({"agents": [{"id": "annie", "name": "Annie"}], "problems": []}));
        let routine = json!({"schedule": "cron 0 19 * * *", "general_agent": "annie", "agent": null, "path": "a.md"});
        assert_eq!(general_agent(&s, &routine).as_deref(), Some("Annie"));
        let (shown, _) = named_models(&s, &routine, None);
        assert!(details_text(&shown, None, "24h").contains("Agent: Annie"));
        assert_eq!(general_agent(&s, &json!({"agent": "build", "general_agent": null})), None);
    }

    #[test]
    fn details_show_schedule_condition_limits_and_no_checks() {
        let summary = json!({
            "schedule": "every 30m", "active": true, "next_due": 1000.0,
            "condition": {}, "repeat": "new", "batch": "one", "run_in": "checkout",
            "limits": {"steps": 12, "minutes": 5}, "agent": "build", "model": "x/y", "path": "/p/.nexus/automations/a.md"
        });
        let text = details_text(&summary, None, "24h");
        assert!(text.contains("Schedule: every 30m"), "{text}");
        assert!(text.contains("Condition: none (every check runs the prompt)"), "{text}");
        assert!(text.contains("Repeat: new · Batch: one · Runs in: checkout"), "{text}");
        assert!(text.contains("Limits: 12 steps · 5 min · no token cap"), "{text}");
        assert!(text.contains("Agent: build · Model: x/y"), "{text}");
        assert!(text.contains("Recent checks: loading…"), "{text}");
        let empty = details_text(&summary, Some(&json!({"firings": []})), "24h");
        assert!(empty.contains("Recent checks: none yet"), "{empty}");
    }

    #[test]
    fn details_list_firings_conditions_notifications_and_the_last_model_call() {
        let summary = json!({"schedule": "daily", "condition": {"summary": "new issues"}, "path": "a.md"});
        let detail = json!({"firings": [{
            "started": 100.0, "status": "started", "sessions": ["s1", "s2"], "trigger": "manual",
            "data": {"matched": 3, "new": 1, "matches": [{"key": "PROJ-1"}],
                "notifications": [{"title": "Did it", "message": "yes"}],
                "check": {"model": "gpt", "input": "line1\nline2", "answer": "ok"}}
        }]});
        let text = details_text(&summary, Some(&detail), "24h");
        assert!(text.contains("Recent checks:"), "{text}");
        assert!(text.contains("started · 2 sessions (run now)"), "{text}");
        assert!(text.contains("3 matched · 1 new: PROJ-1"), "{text}");
        assert!(text.contains("notified: Did it: yes"), "{text}");
        assert!(text.contains("Last plain-words check by gpt:"), "{text}");
        assert!(text.contains("Asked:"), "{text}");
        assert!(text.contains("Answered:"), "{text}");
    }

    #[test]
    fn an_error_entry_shows_only_the_error_and_file() {
        let text = details_text(&json!({"error": "bad condition", "path": "a.md"}), None, "24h");
        assert_eq!(text, "Error: bad condition\nFile: a.md");
    }

    #[test]
    fn clip_lines_caps_and_announces_the_rest() {
        let text = (0..15).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let clipped = clip_lines(&text, MODEL_LINES);
        assert_eq!(clipped.len(), MODEL_LINES + 1);
        assert_eq!(clipped.last().unwrap(), "… 3 more lines");
    }

    #[test]
    fn ids_are_percent_encoded_in_paths() {
        assert_eq!(enc("a b/c"), "a%20b%2Fc");
        assert_eq!(enc("auto_1.2~x-y"), "auto_1.2~x-y");
    }
}
