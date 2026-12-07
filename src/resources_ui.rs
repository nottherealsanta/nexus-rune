//! The resources view's UI: the location line's kernel/shell/browser counts and the modal that lists
//! the viewed session tree's resources (NSH's `resources.tsx` and the TUI's resources modal). A browser
//! tab's details carry its refreshing screenshot.

use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit};
use serde_json::Value;

use crate::app::State;
use crate::fmt;
use crate::resources::{self, Kind};
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META, MONO};

fn chip(label: String, key: &'static str, t: &Tokens, kind: Kind) -> El {
    el().key(key).h(20.0).px(7.0).radius(3.0).center().shrink().min_w(0.0).fill(t.raised).hover_fill(t.hover)
        .role("button").label(label.clone())
        .child(text(label).font(MONO).color(t.secondary).truncate().shrink().min_w(0.0).offset(0.0, 0.5).key(format!("{key}-text")))
        .on_press(move |s: &mut State| resources::open(s, kind))
}

/// The location line's counts; empty when the tree has none.
pub fn indicators(s: &State, t: &Tokens) -> El {
    let (kernels, shells, tabs) = resources::counts(s);
    let mut line = row().gap(6.0).center_y().shrink().min_w(0.0).key("location-indicators");
    if kernels > 0 { line = line.child(chip("kernel".into(), "location-resources", t, Kind::Kernels)); }
    if shells > 0 { line = line.child(chip(format!("{shells} shell"), "location-background-shell", t, Kind::Shells)); }
    if tabs > 0 { line = line.child(chip(format!("{tabs} {}", if tabs == 1 { "tab" } else { "tabs" }), "location-browser-tabs", t, Kind::Browser)); }
    let (active, children) = resources::child_counts(s);
    if children > 0 {
        line = line.child(chip(format!("{active}/{children} {}", if children == 1 { "subagent" } else { "subagents" }), "location-subagents", t, Kind::Subagents));
    }
    let terminals = s.resources.terminal_shells;
    if terminals > 0 {
        let label = format!("{terminals} terminal shell");
        line = line.child(el().key("location-shell").h(20.0).px(7.0).radius(3.0).center().shrink().min_w(0.0).fill(t.raised).hover_fill(t.hover)
            .role("button").label(label.clone())
            .child(text(label).font(MONO).color(t.secondary).truncate().shrink().min_w(0.0).offset(0.0, 0.5).key("location-shell-text"))
            .on_press_tx(|s: &mut State, tx: &mut Tx| crate::terminal::open(s, tx)));
    }
    line
}

fn action(label: &'static str, t: &Tokens) -> El {
    el().h(24.0).px(8.0).radius(3.0).center().hover_fill(t.hover).role("button").label(label).help(label)
        .child(text(label).font(META).color(t.secondary))
}

fn key(s: &mut State, ev: &KeyEvent, _: &mut Tx) -> bool {
    let n = resources::total(s);
    match &ev.key {
        Key::Escape => { resources::close(s); true }
        Key::Down => { s.resources.selected = (s.resources.selected + 1).min(n.saturating_sub(1)); true }
        Key::Up => { s.resources.selected = s.resources.selected.saturating_sub(1); true }
        Key::Enter if s.resources.kind.subagents() => {
            let id = resources::view_children(s).get(s.resources.selected).map(|c| c.id.clone());
            if let Some(id) = id { resources::close(s); crate::app::open_session(s, id); }
            true
        }
        Key::Enter => { let i = s.resources.selected; resources::toggle_expanded(s, i); true }
        Key::Text(k) if !ev.mods.alt && !ev.mods.ctrl && !ev.mods.cmd && k == "f" => {
            if let Some(id) = resources::selected_tab(s) { resources::front(s, &id); }
            true
        }
        Key::Text(k) if !ev.mods.alt && !ev.mods.ctrl && !ev.mods.cmd && k == "x" => {
            if let Some(id) = resources::selected_tab(s) { resources::close_tab(s, &id); }
            true
        }
        Key::Text(k) if !ev.mods.alt && !ev.mods.ctrl && !ev.mods.cmd && k == "s" => {
            if let Some((id, _)) = resources::selected_job(s).filter(|(_, r)| *r) { resources::stop_job(s, &id); }
            true
        }
        _ => false,
    }
}

fn session_label(s: &State, id: &str) -> String {
    s.model.sessions.get(id).map(|x| if x.title.trim().is_empty() { x.id.clone() } else { x.title.clone() }).unwrap_or_else(|| id.to_owned())
}

fn kernel_detail(s: &State, k: &Value) -> String {
    let created = k.get("created_by").and_then(Value::as_str).unwrap_or("unknown");
    let users = k["users"].as_array().map_or(0, Vec::len);
    let age = s.now - k.get("created").and_then(Value::as_f64).unwrap_or(s.now);
    let vars: Vec<String> = k["variables"].as_array().into_iter().flatten().map(|v| {
        format!("{}: {} = {}", v.get("name").and_then(Value::as_str).unwrap_or("?"), v.get("type").and_then(Value::as_str).unwrap_or("?"), v.get("repr").and_then(Value::as_str).unwrap_or(""))
    }).collect();
    [format!("Created by {} · {users} {} · {} ago", session_label(s, created), if users == 1 { "user" } else { "users" }, fmt::duration(age.max(0.0))),
        if vars.is_empty() { "No variables.".to_owned() } else { vars.join("\n") }].join("\n")
}

fn job_detail(s: &State, j: &Value) -> String {
    let session = j.get("session_id").and_then(Value::as_str).unwrap_or("unknown");
    let chars = j.get("output_chars").and_then(Value::as_u64).unwrap_or(0);
    let dropped = j.get("dropped_chars").and_then(Value::as_u64).unwrap_or(0);
    let mut lines = vec![format!("$ {}", j.get("command").and_then(Value::as_str).unwrap_or("")), format!("Session: {}", session_label(s, session))];
    if let Some(d) = j.get("directory").and_then(Value::as_str).filter(|d| !d.is_empty()) { lines.push(format!("Directory: {d}")); }
    lines.push(format!("Output: {chars} chars{}", if dropped > 0 { format!(" · {dropped} dropped") } else { String::new() }));
    if let Some(secs) = j.get("timeout").and_then(Value::as_f64) { lines.push(format!("Timeout: {}", fmt::duration(secs))); }
    lines.join("\n")
}

fn tab_detail(s: &State, tab: &resources::BrowserTab) -> String {
    [format!("URL: {}", tab.url), format!("Session: {}", session_label(s, &tab.session)), format!("Browser: {}", tab.browser_label())].join("\n")
}

/// Draw the resources modal while open.
pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    if !s.resources.open { return; }
    let kind = s.resources.kind;
    let kernels = if kind.kernels() { resources::view_kernels(s) } else { Vec::new() };
    let jobs = if kind.jobs() { resources::view_jobs(s) } else { Vec::new() };
    let tabs = if kind.tabs() { resources::view_tabs(s) } else { Vec::new() };
    let children = if kind.subagents() { resources::view_children(s) } else { Vec::new() };
    let total = kernels.len() + jobs.len() + tabs.len() + children.len();
    let selected = s.resources.selected.min(total.saturating_sub(1));
    let mut list = col().w_full().gap(2.0);
    if let Some(e) = &s.resources.error { list = list.child(text(format!("Could not refresh: {e}")).font(BASE).color(t.error).py(6.0)); }
    if kind.kernels() {
        list = list.child(text(format!("Kernels ({})", kernels.len())).font(BASE_MED).color(t.secondary).pt(6.0).pb(2.0).key("resources-kernels-head"));
        if kernels.is_empty() { list = list.child(text("No live kernels.").font(BASE).color(t.muted).py(4.0)); }
    }
    for (i, kern) in kernels.iter().enumerate() {
        let id = kern.get("id").and_then(Value::as_str).unwrap_or("kernel").to_owned();
        let busy = kern.get("busy").and_then(Value::as_bool).unwrap_or(false);
        let cells = kern.get("cell_count").and_then(Value::as_u64).unwrap_or(0);
        let vars: Vec<String> = kern["variables"].as_array().into_iter().flatten().filter_map(|v| v.get("name").and_then(Value::as_str).map(str::to_owned)).collect();
        let index = i;
        let mut r = row().key(format!("resource-kernel-{id}")).w_full().min_h(32.0).px(10.0).gap(8.0).center_y().radius(3.0)
            .role("button").label(format!("Kernel {id}"))
            .child(text(id.clone()).font(MONO).color(t.text))
            .child(text(if busy { "busy" } else { "idle" }).font(META).color(if busy { t.warning } else { t.muted }))
            .child(text(format!("{cells} cells")).font(META).color(t.muted))
            .child(text(vars.join(" · ")).font(META).color(t.muted).truncate().grow(1.0).shrink().min_w(0.0))
            .on_press(move |s: &mut State| { s.resources.selected = index; resources::toggle_expanded(s, index); });
        if i == selected { r = r.fill(t.row_selected); } else { r = r.hover_fill(t.hover); }
        list = list.child(r);
    }
    if kind.jobs() {
        let running = jobs.iter().filter(|j| j.get("status").and_then(Value::as_str) == Some("running")).count();
        list = list.child(text(format!("Background shells ({running} live, {} kept)", jobs.len())).font(BASE_MED).color(t.secondary).pt(8.0).pb(2.0).key("resources-shells-head"));
        if jobs.is_empty() { list = list.child(text("No background shells.").font(BASE).color(t.muted).py(4.0)); }
    }
    for (i, job) in jobs.iter().enumerate() {
        let id = job.get("id").and_then(Value::as_str).unwrap_or("job").to_owned();
        let status = job.get("status").and_then(Value::as_str).unwrap_or("unknown");
        let running = status == "running";
        let exit = job.get("exit_code").and_then(Value::as_i64);
        let dur = job.get("duration_s").and_then(Value::as_f64).unwrap_or(0.0);
        let command = job.get("command").and_then(Value::as_str).unwrap_or("").to_owned();
        let index = kernels.len() + i;
        let color = match status { "running" => t.info, "done" => t.success, "error" => t.error, "timeout" | "killed" => t.warning, _ => t.muted };
        let (stop_id, stop_key) = (id.clone(), id.clone());
        let mut r = row().key(format!("resource-job-{id}")).w_full().min_h(32.0).px(10.0).gap(8.0).center_y().radius(3.0)
            .role("button").label(format!("Shell {id}"))
            .child(text(id.clone()).font(MONO).color(t.text))
            .child(text(status.to_owned()).font(META).color(color))
            .child(text(exit.map_or(String::new(), |e| format!("exit {e}"))).font(META).color(t.muted))
            .child(text(fmt::duration(dur.max(0.0))).font(META).color(t.muted))
            .child(text(format!("$ {command}")).font(MONO).color(t.muted).truncate().grow(1.0).shrink().min_w(0.0))
            .on_press(move |s: &mut State| { s.resources.selected = index; resources::toggle_expanded(s, index); });
        if running { r = r.child(action("Stop", t).key(format!("resource-job-stop-{stop_key}")).on_press(move |s: &mut State| resources::stop_job(s, &stop_id))); }
        if i + kernels.len() == selected { r = r.fill(t.row_selected); } else { r = r.hover_fill(t.hover); }
        list = list.child(r);
    }
    if kind.subagents() {
        list = list.child(text(format!("Subagents ({})", children.len())).font(BASE_MED).color(t.secondary).pt(6.0).pb(2.0).key("resources-subagents-head"));
    }
    for (i, child) in children.iter().enumerate() {
        let id = child.id.clone();
        let title = if child.title.trim().is_empty() { child.id.clone() } else { child.title.clone() };
        let color = match child.status.as_str() { "running" => t.info, "error" | "failed" => t.error, "waiting" => t.warning, _ => t.muted };
        let mut r = row().key(format!("resource-subagent-{id}")).w_full().min_h(32.0).px(10.0).gap(8.0).center_y().radius(3.0)
            .role("button").label(format!("Subagent {title}"))
            .child(text(title).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
            .child(text(child.status.clone()).font(META).color(color))
            .child(text(child.agent.clone()).font(META).color(t.muted))
            .on_press(move |s: &mut State| { resources::close(s); crate::app::open_session(s, id.clone()); });
        if i == selected { r = r.fill(t.row_selected); } else { r = r.hover_fill(t.hover); }
        list = list.child(r);
    }
    if kind.tabs() {
        list = list.child(text(format!("Browser tabs ({})", tabs.len())).font(BASE_MED).color(t.secondary).pt(8.0).pb(2.0).key("resources-tabs-head"));
        if tabs.is_empty() { list = list.child(text("No browser tabs.").font(BASE).color(t.muted).py(4.0)); }
    }
    for (i, tab) in tabs.iter().enumerate() {
        let index = kernels.len() + jobs.len() + i;
        let (fid, cid) = (tab.id.clone(), tab.id.clone());
        let mut r = row().key(format!("resource-tab-{}", tab.id)).w_full().min_h(36.0).px(10.0).gap(8.0).center_y().radius(3.0)
            .role("button").label(format!("Browser tab {}", tab.label()))
            .child(text(tab.label()).font(BASE).color(t.text).truncate().shrink().min_w(0.0).grow(1.0))
            .child(text(tab.browser_label()).font(META).color(t.muted))
            .child(text(if tab.user_has_control() { "You have control" } else { "" }).font(META).color(t.info))
            .child(action("Front", t).key(format!("resource-tab-front-{fid}")).on_press(move |s: &mut State| resources::front(s, &fid)))
            .child(action("Close", t).key(format!("resource-tab-close-{cid}")).on_press(move |s: &mut State| resources::close_tab(s, &cid)))
            .on_press(move |s: &mut State| { s.resources.selected = index; resources::toggle_expanded(s, index); });
        if index == selected { r = r.fill(t.row_selected); } else { r = r.hover_fill(t.hover); }
        list = list.child(r);
    }
    if let Some(index) = s.resources.expanded {
        let mut details = col().key("resource-details").w_full().gap(6.0).py(8.0).border_sides([1.0, 0.0, 0.0, 0.0], t.border);
        if let Some(kern) = kernels.get(index) {
            details = details.child(text(kernel_detail(s, kern)).font(MONO).color(t.secondary).wrap());
        } else if index >= kernels.len() && index < kernels.len() + jobs.len() {
            if let Some(job) = jobs.get(index - kernels.len()) { details = details.child(text(job_detail(s, job)).font(MONO).color(t.secondary).wrap()); }
        } else if let Some(tab) = index.checked_sub(kernels.len() + jobs.len()).and_then(|i| tabs.get(i)) {
            details = details.child(text(tab_detail(s, tab)).font(MONO).color(t.secondary).wrap());
            let mut preview = el().key(format!("resource-tab-preview-{}", tab.id)).w_full().h(200.0).items_center().justify_center();
            if let Some(image) = resources::shot(s, &tab.id) {
                preview = preview.child(el().key("resource-tab-shot").h(200.0).w_full().pixels_fit(image.pixels(), rune::SurfaceFit::Fit));
            } else if let Some(e) = resources::shot_error(s, &tab.id) {
                preview = preview.child(text(format!("preview unavailable: {e}")).font(BASE).color(t.warning).wrap());
            } else {
                preview = preview.child(text("preview: loading…").font(META).color(t.muted));
            }
            details = details.child(preview);
        }
        list = list.child(details);
    }
    let mut hints = Vec::new();
    if total > 0 { hints.extend(["↑↓ move", if kind.subagents() { "enter open" } else { "enter details" }]); }
    if !jobs.is_empty() { hints.push("s stop"); }
    if !tabs.is_empty() { hints.extend(["x close tab", "f front"]); }
    hints.push("esc close");
    let footer = row().w_full().px(16.0).py(10.0).justify_between()
        .child(text(hints.join(" · ")).font(META).color(t.muted))
        .child(text(format!("{total} {}", if total == 1 { "entry" } else { "entries" })).font(META).color(t.muted));
    Dialog::new("resources", kind.title()).open(true).width(620.0).fit().on_close(resources::close)
        .child(col().key("resources-list").w_full().px(16.0).gap(4.0).focusable(true).autofocus().on_key(key)
            .child(col().w_full().max_h(460.0).scroll(ScrollSpec::default()).child(list)))
        .footer(footer)
        .build(k, layer);
}

