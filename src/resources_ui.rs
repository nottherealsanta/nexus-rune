//! The resources view's UI: the location line's kernel/shell/browser counts and the modal that lists
//! the viewed session tree's resources (NSH's `resources.tsx` and the TUI's resources modal). A browser
//! tab's details carry its refreshing screenshot.
//!
//! Every section has its own icon and count, and each row leads with a live indicator: a spinner for a
//! busy kernel, a running shell, a working subagent or the focused browser tab; a dot otherwise. Live
//! rows sort above idle, finished and closed ones, which read in the muted tokens.

use rune::{El, Icon, Key, KeyEvent, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{Dialog, Kit, Spinner};
use serde_json::Value;

use crate::app::State;
use crate::fmt;
use crate::icons as ic;
use crate::resources::{self, Kind, TabState};
use crate::theme::{Tokens, agent_color};
use crate::ui::{BASE, BASE_MED, META, MONO};

fn chip(label: String, key: &'static str, mark: &'static Icon, live: bool, t: &Tokens, kind: Kind) -> El {
    let tone = if live { t.text } else { t.muted };
    let mut body = row().gap(5.0).center_y().shrink().min_w(0.0)
        .child(icon(mark, 12.0).color(if live { t.secondary } else { t.muted }))
        .child(text(label.clone()).font(MONO).color(tone).truncate().shrink().min_w(0.0).key(format!("{key}-text")));
    if live { body = body.child(el().size(5.0, 5.0).radius(2.5).fill(t.accent)); }
    el().key(key).h(20.0).px(7.0).radius(3.0).center().shrink().min_w(0.0).fill(t.raised).hover_fill(t.hover)
        .role("button").label(label.clone())
        .child(body)
        .on_press(move |s: &mut State| {
            if kind == Kind::Subagents && !s.phone_layout.get() { crate::app::open_details(s, true); }
            else { resources::open(s, kind); }
        })
}

/// The location line's counts; empty when the tree has none. Each chip carries its section's icon
/// and an accent dot while that section has live work.
pub fn indicators(s: &State, t: &Tokens) -> El {
    let (kernels, shells, tabs) = resources::counts(s);
    let kernel_live = resources::view_kernels(s).iter().any(|k| resources::kernel_active(k));
    let tab_live = resources::view_tabs(s).iter().any(|tab| resources::tab_state(s, tab) != TabState::Background);
    let mut line = row().gap(6.0).center_y().shrink().min_w(0.0).key("location-indicators");
    if kernels > 0 { line = line.child(chip("kernel".into(), "location-resources", &ic::CODE, kernel_live, t, Kind::Kernels)); }
    if shells > 0 { line = line.child(chip(format!("{shells} shell"), "location-background-shell", &ic::SHELL, true, t, Kind::Shells)); }
    if tabs > 0 { line = line.child(chip(format!("{tabs} {}", if tabs == 1 { "tab" } else { "tabs" }), "location-browser-tabs", &ic::WEB, tab_live, t, Kind::Browser)); }
    let (active, children) = resources::child_counts(s);
    if children > 0 {
        line = line.child(chip(format!("{active}/{children} {}", if children == 1 { "subagent" } else { "subagents" }), "location-subagents", &ic::BRANCH, active > 0, t, Kind::Subagents));
    }
    let terminals = s.resources.terminal_shells;
    if terminals > 0 {
        let label = format!("{terminals} terminal shell");
        line = line.child(el().key("location-shell").h(20.0).px(7.0).radius(3.0).center().shrink().min_w(0.0).fill(t.raised).hover_fill(t.hover)
            .role("button").label(label.clone())
            .child(row().gap(5.0).center_y().shrink().min_w(0.0)
                .child(icon(&ic::SHELL, 12.0).color(t.secondary))
                .child(text(label).font(MONO).color(t.text).truncate().shrink().min_w(0.0).key("location-shell-text"))
                .child(el().size(5.0, 5.0).radius(2.5).fill(t.accent)))
            .on_press_tx(|s: &mut State, tx: &mut Tx| crate::terminal::open(s, tx)));
    }
    line
}

fn action(label: &'static str, t: &Tokens, shown: bool) -> El {
    el().h(24.0).px(8.0).radius(3.0).center().hover_fill(t.hover).role("button").label(label).help(label)
        .group_opacity(if shown { 1.0 } else { 0.0 }, 1.0)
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
    match j.get("id").and_then(Value::as_str).and_then(|id| resources::job_output(s, id)) {
        Some(Ok(output)) if !output.is_empty() => {
            lines.push(String::new());
            lines.push(output.clone());
        }
        Some(Ok(_)) => lines.push("No output yet.".to_owned()),
        Some(Err(e)) => lines.push(format!("Could not read the output: {e}")),
        None => lines.push("Reading output…".to_owned()),
    }
    lines.join("\n")
}

fn tab_detail(s: &State, tab: &resources::BrowserTab) -> String {
    [format!("URL: {}", tab.url), format!("Session: {}", session_label(s, &tab.session)), format!("Browser: {}", tab.browser_label())].join("\n")
}

/// A section header: its icon, name and count, with the live count at the right.
fn section(t: &Tokens, mark: &'static Icon, title: String, live: Option<String>, head_key: &'static str) -> El {
    let mut head = row().w_full().gap(8.0).center_y().pt(10.0).pb(3.0)
        .child(el().w(18.0).center().child(icon(mark, 14.0).color(t.secondary)))
        .child(text(title).font(BASE_MED).color(t.secondary).key(head_key));
    if let Some(live) = live {
        head = head.child(el().grow(1.0)).child(text(live).font(META).color(t.muted));
    }
    head
}

fn empty_row(t: &Tokens, label: &str, key: &'static str) -> El {
    row().w_full().min_h(30.0).px(10.0).gap(8.0).center_y().key(key)
        .child(el().w(18.0))
        .child(text(label.to_owned()).font(BASE).color(t.muted))
}

fn entry(key: String, label: String, selected: bool, t: &Tokens) -> El {
    let r = row().key(key).w_full().min_h(34.0).px(10.0).gap(9.0).center_y().radius(4.0)
        .role("button").label(label).hover_group();
    if selected { r.fill(t.row_selected) } else { r.hover_fill(t.hover) }
}

/// The leading live mark: a spinner while work runs, a diamond while a subagent waits, else a dot.
fn mark(k: &Kit, t: &Tokens, state: &str, color: rune::Color) -> El {
    let inner = match state {
        "active" => Spinner::new().size(11.0).color(color).build(k),
        "waiting" => text("◆").font(BASE).color(color),
        "failed" => el().size(7.0, 7.0).radius(3.5).fill(t.error),
        _ => el().size(7.0, 7.0).radius(3.5).fill(t.faint),
    };
    el().w(18.0).center().child(inner)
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
        let busy = kernels.iter().filter(|k| resources::kernel_active(k)).count();
        let live = (busy > 0).then(|| format!("{busy} busy"));
        list = list.child(section(t, &ic::CODE, format!("Kernels ({})", kernels.len()), live, "resources-kernels-head"));
        if kernels.is_empty() { list = list.child(empty_row(t, "No live kernels.", "resources-kernels-empty")); }
    }
    for (i, kern) in kernels.iter().enumerate() {
        let id = kern.get("id").and_then(Value::as_str).unwrap_or("kernel").to_owned();
        let busy = resources::kernel_active(kern);
        let state = if busy { "active" } else { "idle" };
        let cells = kern.get("cell_count").and_then(Value::as_u64).unwrap_or(0);
        let vars: Vec<String> = kern["variables"].as_array().into_iter().flatten().filter_map(|v| v.get("name").and_then(Value::as_str).map(str::to_owned)).collect();
        let index = i;
        let (id_tone, detail_tone) = if busy { (t.text, t.secondary) } else { (t.faint, t.faint) };
        let last = if vars.is_empty() { "last: —".to_owned() } else { format!("last: {}", vars.join(" · ")) };
        let mut r = entry(format!("resource-kernel-{id}"), format!("Kernel {id}"), i == selected, t)
            .child(mark(k, t, state, if busy { t.accent } else { t.faint }))
            .child(text(id.clone()).font(MONO).color(id_tone).truncate().w(90.0))
            .child(text(if busy { "busy" } else { "idle" }).font(META).color(if busy { t.accent } else { t.faint }).w(56.0))
            .child(text(format!("{cells} {}", if cells == 1 { "cell" } else { "cells" })).font(META).color(detail_tone).w(58.0))
            .child(el().grow(1.0))
            .child(row().w(220.0).justify_end().child(text(last).font(META).color(detail_tone).truncate().shrink().min_w(0.0)))
            .on_press(move |s: &mut State| { s.resources.selected = index; resources::toggle_expanded(s, index); });
        if i == selected { r = r.fill(t.row_selected); }
        list = list.child(r);
    }
    if kind.jobs() {
        let running = jobs.iter().filter(|j| resources::job_active(j)).count();
        let live = (running > 0).then(|| format!("{running} running"));
        list = list.child(section(t, &ic::SHELL, format!("Background shells ({running} live, {} kept)", jobs.len()), live, "resources-shells-head"));
        if jobs.is_empty() { list = list.child(empty_row(t, "No background shells.", "resources-shells-empty")); }
    }
    for (i, job) in jobs.iter().enumerate() {
        let id = job.get("id").and_then(Value::as_str).unwrap_or("job").to_owned();
        let status = job.get("status").and_then(Value::as_str).unwrap_or("unknown");
        let running = resources::job_active(job);
        let exit = job.get("exit_code").and_then(Value::as_i64);
        let dur = job.get("duration_s").and_then(Value::as_f64).unwrap_or(0.0);
        let command = job.get("command").and_then(Value::as_str).unwrap_or("").to_owned();
        let index = kernels.len() + i;
        let status_tone = if running { t.accent } else if status == "error" { t.error.alpha(0.75) } else { t.faint };
        let id_tone = if running { t.text } else { t.faint };
        let detail_tone = if running { t.secondary } else { t.faint };
        let meta = [fmt::duration(dur.max(0.0)), exit.map_or(String::new(), |e| format!("exit {e}"))]
            .into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        let (stop_id, stop_key) = (id.clone(), id.clone());
        let mut r = entry(format!("resource-job-{id}"), format!("Shell {id}"), index == selected, t)
            .child(mark(k, t, if running { "active" } else if status == "error" { "failed" } else { "idle" }, if running { t.accent } else if status == "error" { t.error.alpha(0.75) } else { t.faint }))
            .child(text(id.clone()).font(MONO).color(id_tone).truncate().w(90.0))
            .child(text(status.to_owned()).font(META).color(status_tone).w(56.0))
            .child(text(format!("$ {command}")).font(MONO).color(detail_tone).truncate().grow(1.0).shrink().min_w(0.0))
            .child(row().w(112.0).justify_end().child(text(meta).font(META).color(if running { t.secondary } else { t.faint }).truncate().shrink().min_w(0.0)));
        if running { r = r.child(action("Stop", t, index == selected).key(format!("resource-job-stop-{stop_key}")).on_press(move |s: &mut State| resources::stop_job(s, &stop_id))); }
        r = r.on_press(move |s: &mut State| { s.resources.selected = index; resources::toggle_expanded(s, index); });
        if index == selected { r = r.fill(t.row_selected); }
        list = list.child(r);
    }
    if kind.subagents() {
        let working = children.iter().filter(|c| resources::child_active(s, c)).count();
        let live = (working > 0).then(|| format!("{working} working"));
        list = list.child(section(t, &ic::BRANCH, format!("Subagents ({})", children.len()), live, "resources-subagents-head"));
        if children.is_empty() { list = list.child(empty_row(t, "No subagents.", "resources-subagents-empty")); }
    }
    for (i, child) in children.iter().enumerate() {
        let id = child.id.clone();
        let title = if child.title.trim().is_empty() { child.id.clone() } else { child.title.clone() };
        let busy = s.model.busy(&child.id);
        let waiting = s.model.waiting(&child.id);
        let state = if busy { "active" } else if waiting { "waiting" } else if matches!(child.status.as_str(), "error" | "failed") { "failed" } else { "idle" };
        let label = match state { "active" => "working", "waiting" => "waiting", "failed" => "failed", _ => "idle" };
        let live = busy || waiting;
        let tone = match state { "active" => t.accent, "waiting" => t.warning, "failed" => t.error.alpha(0.75), _ => t.faint };
        let agent_tone = if live { agent_color(t, &child.agent) } else { t.faint };
        let mut r = entry(format!("resource-subagent-{id}"), format!("Subagent {title}"), i == selected, t)
            .child(mark(k, t, state, if live { t.accent } else if state == "failed" { t.error.alpha(0.75) } else { t.faint }))
            .child(text(title).font(if live { BASE_MED } else { BASE }).color(if live { t.text } else { t.faint }).truncate().grow(1.0).shrink().min_w(0.0))
            .child(text(label).font(META).color(tone).w(72.0))
            .child(row().w(110.0).justify_end().child(text(child.agent.clone()).font(META).color(agent_tone).truncate().shrink().min_w(0.0)))
            .on_press(move |s: &mut State| { resources::close(s); crate::app::open_session(s, id.clone()); });
        if i == selected { r = r.fill(t.row_selected); }
        list = list.child(r);
    }
    if kind.tabs() {
        let open = tabs.iter().filter(|tab| resources::tab_state(s, tab) != TabState::Background).count();
        let live = (open > 0).then(|| format!("{open} open"));
        list = list.child(section(t, &ic::WEB, format!("Browser tabs ({})", tabs.len()), live, "resources-tabs-head"));
        if tabs.is_empty() { list = list.child(empty_row(t, "No browser tabs.", "resources-tabs-empty")); }
    }
    for (i, tab) in tabs.iter().enumerate() {
        let index = kernels.len() + jobs.len() + i;
        let (fid, cid, oid) = (tab.id.clone(), tab.id.clone(), tab.id.clone());
        let state = resources::tab_state(s, tab);
        let live = state != TabState::Background;
        let (label, tone) = match state {
            TabState::Active => ("active", t.accent),
            TabState::Open => ("open", t.accent),
            TabState::Background => ("background", t.faint),
        };
        let mut r = entry(format!("resource-tab-{}", tab.id), format!("Browser tab {}", tab.label()), index == selected, t)
            .child(mark(k, t, if state == TabState::Active { "active" } else { "idle" }, tone))
            .child(text(tab.label()).font(if live { BASE_MED } else { BASE }).color(if live { t.text } else { t.faint }).truncate().shrink().min_w(0.0).grow(1.0))
            .child(text(label).font(META).color(tone).w(74.0))
            .child(row().w(94.0).justify_end().child(text(tab.browser_label()).font(META).color(if live { t.secondary } else { t.faint }).truncate().shrink().min_w(0.0)));
        if tab.browser_label() == "Nexus browser" {
            r = r.child(action("Open", t, index == selected).key(format!("resource-tab-open-{oid}")).on_press(move |s: &mut State| {
                resources::close(s);
                crate::browser_pane::open(s, &oid);
            }));
        }
        r = r.child(action("Front", t, index == selected).key(format!("resource-tab-front-{fid}")).on_press(move |s: &mut State| resources::front(s, &fid)))
            .child(action("Close", t, index == selected).key(format!("resource-tab-close-{cid}")).on_press(move |s: &mut State| resources::close_tab(s, &cid)))
            .on_press(move |s: &mut State| { s.resources.selected = index; resources::toggle_expanded(s, index); });
        if index == selected { r = r.fill(t.row_selected); }
        list = list.child(r);
    }
    if let Some(index) = s.resources.expanded {
        let mut details = col().key("resource-details").w_full().gap(6.0).py(8.0).px(10.0).border_sides([1.0, 0.0, 0.0, 0.0], t.border);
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
    let footer = crate::dialog_footer::bar(t, Some(&hints.join(" · ")), vec![
        text(format!("{total} {}", if total == 1 { "entry" } else { "entries" })).font(META).color(t.muted),
    ]);
    Dialog::new("resources", kind.title()).open(true).width(680.0).fit().on_close(resources::close)
        .child(col().key("resources-list").w_full().px(16.0).gap(4.0).focusable(true).autofocus().on_key(key)
            .child(col().w_full().max_h(460.0).scroll(ScrollSpec::default()).child(list)))
        .footer(footer)
        .build(k, layer);
}
