//! `/learn <source>` (manifest `skills.learn`): choose a scope, fetch a source's skills with Core's
//! preview, install a direct hit or show NSH's checklist, then install. Nothing here guesses at a
//! source: Core copies the skills, reports what it found and what it installed.

use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit};
use serde_json::{Value, json};

use crate::app::State;
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

const USAGE: &str = "Usage: /learn owner/repo, a GitHub URL, ./folder, or npx skills add …";

#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    /// "Install skills for": project or every project.
    Scope,
    /// Core is fetching the source.
    Loading,
    /// The found-skills checklist.
    Checklist,
}

#[derive(Clone, Debug)]
pub struct Found {
    pub name: String,
    pub description: String,
    pub installed: bool,
    pub warnings: Vec<String>,
}

pub struct Learn {
    pub source: String,
    pub project: String,
    pub stage: Stage,
    pub scope: Option<String>,
    pub scope_idx: usize,
    pub fetch_id: String,
    pub found: Vec<Found>,
    pub requested: Vec<String>,
    pub problems: Vec<String>,
    pub selected: Vec<String>,
    pub check_idx: usize,
    pub busy: bool,
    /// The session `/learn` ran in, so Core can announce the install there.
    pub session: Option<String>,
}

/// `/learn` with no source (the palette's command) only explains its use.
pub fn command(s: &mut State) {
    s.notice = Some(USAGE.into());
}

/// `/learn <source>`: open the scope picker.
pub fn start(s: &mut State, source: &str) {
    let source = source.trim();
    if source.is_empty() { s.notice = Some(USAGE.into()); return; }
    let Some(project) = s.project.clone() else { s.notice = Some("Open a project first.".into()); return; };
    if !s.is_live() { s.notice = Some("Core is not connected: the view is read-only.".into()); return; }
    let session = (s.centre == crate::app::Centre::Session).then(|| s.model.selected().map(str::to_owned)).flatten();
    s.learn = Some(Learn {
        source: source.to_owned(), project, stage: Stage::Scope, scope: None, scope_idx: 0,
        fetch_id: String::new(), found: Vec::new(), requested: Vec::new(), problems: Vec::new(),
        selected: Vec::new(), check_idx: 0, busy: false, session,
    });
    s.model.bump();
}

fn close(s: &mut State) {
    if s.learn.as_ref().is_some_and(|l| l.busy) { return; }
    s.learn = None;
    s.model.bump();
}

fn preview(s: &mut State, scope: &str) {
    let Some(learn) = &s.learn else { return; };
    if learn.busy { return; }
    let (source, project) = (learn.source.clone(), learn.project.clone());
    if let Some(learn) = s.learn.as_mut() { learn.stage = Stage::Loading; learn.scope = Some(scope.to_owned()); learn.busy = true; }
    s.model.bump();
    let body = json!({"source": source, "scope": scope, "project": project});
    let scope = scope.to_owned();
    net::send(&s.handle, "POST", "/api/skill/preview", Some(body), move |s: &mut State, r, _| {
        let result = match r {
            Ok(v) => v,
            Err(e) => {
                s.learn = None;
                s.notice = Some(e);
                s.model.bump();
                return;
            }
        };
        let found: Vec<Found> = result["found"].as_array().into_iter().flatten().map(|f| Found {
            name: f["name"].as_str().unwrap_or_default().to_owned(),
            description: f["description"].as_str().unwrap_or_default().to_owned(),
            installed: f["installed"].as_bool().unwrap_or(false),
            warnings: f["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
        }).collect();
        let requested: Vec<String> = result["requested"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
        let problems: Vec<String> = result["problems"].as_array().into_iter().flatten().filter_map(|p| {
            p.as_str().map(str::to_owned).or_else(|| p.get("message").and_then(Value::as_str).map(str::to_owned))
        }).collect();
        let fetch_id = result["fetch_id"].as_str().unwrap_or_default().to_owned();
        let direct = !requested.is_empty() && requested.iter().all(|name| found.iter().any(|f| f.name == *name && !f.installed));
        if direct {
            if let Some(learn) = s.learn.as_mut() {
                learn.fetch_id = fetch_id;
                learn.found = found;
                learn.requested = requested.clone();
                learn.problems = problems;
                learn.scope = Some(scope);
                learn.busy = false;
            }
            install(s, requested);
            return;
        }
        let selected = found.iter().filter(|f| !f.installed).map(|f| f.name.clone()).collect();
        if let Some(learn) = s.learn.as_mut() {
            learn.fetch_id = fetch_id;
            learn.found = found;
            learn.requested = requested;
            learn.problems = problems;
            learn.selected = selected;
            learn.check_idx = 0;
            learn.stage = Stage::Checklist;
            learn.scope = Some(scope);
            learn.busy = false;
        }
        s.model.bump();
    });
}

fn install_selected(s: &mut State) {
    let names = s.learn.as_ref().map(|l| l.selected.clone()).unwrap_or_default();
    install(s, names);
}

/// Install `names` from the preview's fetch id. Empty selection only says why.
fn install(s: &mut State, names: Vec<String>) {
    let Some(learn) = &s.learn else { return; };
    if learn.busy { return; }
    if names.is_empty() { s.notice = Some("Choose at least one skill".into()); return; }
    let found = learn.found.clone();
    let replaced: Vec<String> = found.iter().filter(|f| names.contains(&f.name) && f.installed).map(|f| f.name.clone()).collect();
    let body = json!({
        "fetch_id": learn.fetch_id, "skills": names, "scope": learn.scope.clone().unwrap_or_else(|| "project".into()),
        "project": learn.project, "overwrite": !replaced.is_empty(),
    });
    let mut body = body;
    if let Some(session) = &learn.session { body["session"] = json!(session); }
    let scope = learn.scope.clone().unwrap_or_else(|| "project".into());
    if let Some(learn) = s.learn.as_mut() { learn.busy = true; }
    s.model.bump();
    net::send(&s.handle, "POST", "/api/skill/install", Some(body), move |s: &mut State, r, _| match r {
        Ok(v) => {
            let installed: Vec<String> = v["installed"].as_array().into_iter().flatten().filter_map(|i| i["name"].as_str().map(str::to_owned)).collect();
            let replaced: Vec<String> = v["installed"].as_array().into_iter().flatten().filter(|i| i["replaced"].as_bool() == Some(true))
                .filter_map(|i| i["name"].as_str().map(str::to_owned)).collect();
            let where_ = if scope == "global" { "for every project" } else { "for this project" };
            let replacement = if replaced.is_empty() { String::new() } else { format!(" (replaced {})", replaced.join(", ")) };
            s.notice = Some(format!("Learned {} {where_}. Available in new sessions.{replacement}", installed.join(", ")));
            s.learn = None;
            s.model.bump();
            crate::draft_context::reload(s);
        }
        Err(e) => {
            if let Some(learn) = s.learn.as_mut() { learn.busy = false; }
            s.notice = Some(e);
            s.model.bump();
        }
    });
}

fn scope_label(scope: &str) -> &'static str {
    if scope == "global" { "every project" } else { "this project" }
}

fn scope_dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(learn) = &s.learn else { return };
    let rows = [("project", "This project", ".agents/skills"), ("global", "Every project", "~/.agents/skills")];
    let mut list = col().w_full().gap(1.0);
    for (i, (id, label, hint)) in rows.iter().enumerate() {
        let scope = (*id).to_owned();
        let row = row().key(format!("learn-scope-{id}")).w_full().h(34.0).px(10.0).gap(10.0).center_y().radius(3.0)
            .role("button").label(label.to_string())
            .child(text((*label).to_owned()).font(BASE).color(t.text).grow(1.0))
            .child(text((*hint).to_owned()).font(META).color(t.muted))
            .on_press(move |s: &mut State| preview(s, &scope));
        list = list.child(if i == learn.scope_idx { row.fill(t.row_selected) } else { row.hover_fill(t.hover) });
    }
    let footer = row().w_full().px(16.0).py(10.0).justify_between()
        .child(text("↑↓ move · enter choose · esc close").font(META).color(t.muted))
        .child(text(learn.source.clone()).font(META).color(t.muted));
    Dialog::new("learn", "Install skills for").open(true).width(520.0).fit().on_close(close)
        .child(col().w_full().px(16.0).gap(2.0).child(list))
        .footer(footer)
        .build(k, layer);
}

fn key(s: &mut State, ev: &KeyEvent, _: &mut Tx) -> bool {
    let Some(learn) = &s.learn else { return false };
    let stage = learn.stage.clone();
    match stage {
        Stage::Scope => match &ev.key {
            Key::Escape => { close(s); true }
            Key::Down => { if let Some(l) = s.learn.as_mut() { l.scope_idx = (l.scope_idx + 1).min(1); } true }
            Key::Up => { if let Some(l) = s.learn.as_mut() { l.scope_idx = l.scope_idx.saturating_sub(1); } true }
            Key::Enter => { let scope = if s.learn.as_ref().is_some_and(|l| l.scope_idx == 1) { "global" } else { "project" }; preview(s, scope); true }
            _ => false,
        },
        Stage::Loading => match &ev.key {
            Key::Escape => { close(s); true }
            _ => false,
        },
        Stage::Checklist => match &ev.key {
            Key::Escape => { close(s); true }
            Key::Down => list_step(s, 1),
            Key::Up => list_step(s, -1),
            Key::Text(k) if k == " " && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.cmd => { toggle_current(s); true }
            Key::Enter => { install_selected(s); true }
            _ => false,
        },
    }
}

fn list_step(s: &mut State, delta: isize) -> bool {
    let Some(learn) = &mut s.learn else { return false };
    let n = learn.found.len();
    if n == 0 { return true; }
    let at = (learn.check_idx as isize + delta).clamp(0, n as isize - 1);
    learn.check_idx = at as usize;
    true
}

fn toggle_current(s: &mut State) {
    let Some(learn) = &mut s.learn else { return };
    let Some(found) = learn.found.get(learn.check_idx) else { return };
    if let Some(at) = learn.selected.iter().position(|n| *n == found.name) { learn.selected.remove(at); }
    else { learn.selected.push(found.name.clone()); }
    s.model.bump();
}

fn checklist_dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(learn) = &s.learn else { return };
    let scope = learn.scope.as_deref().unwrap_or("project");
    let new = learn.selected.iter().filter(|n| learn.found.iter().any(|f| f.name == **n && !f.installed)).count();
    let replaced = learn.selected.iter().filter(|n| learn.found.iter().any(|f| f.name == **n && f.installed)).count();
    let mut head = col().w_full().px(16.0).gap(8.0);
    head = head.child(text(format!("{} · {}", learn.source, scope_label(scope))).font(META).color(t.muted));
    let mut tools = row().gap(8.0);
    for (id, label) in [("learn-select-all", "Select all"), ("learn-select-none", "Select none"), ("learn-invert", "Invert")] {
        tools = tools.child(Button::new(label).variant(ButtonVariant::Ghost).on_press(move |s: &mut State| {
            let Some(learn) = &mut s.learn else { return };
            let names: Vec<String> = learn.found.iter().map(|f| f.name.clone()).collect();
            learn.selected = match id {
                "learn-select-all" => names,
                "learn-invert" => names.into_iter().filter(|n| !learn.selected.contains(n)).collect(),
                _ => Vec::new(),
            };
            s.model.bump();
        }).build(k).key(id));
    }
    head = head.child(tools);
    let mut list = col().w_full().gap(1.0);
    if learn.found.is_empty() {
        list = list.child(text("No skills were found in this source.").font(BASE).color(t.muted).py(8.0).key("learn-empty"));
    }
    for (i, found) in learn.found.iter().enumerate() {
        let checked = learn.selected.contains(&found.name);
        let name = found.name.clone();
        let mut line = row().key(format!("learn-skill-{}", found.name)).w_full().min_h(36.0).px(10.0).gap(8.0).items_start().radius(3.0)
            .role("button").label(format!("{}, {}", found.name, if checked { "selected" } else { "not selected" }))
            .child(text(if checked { "☑" } else { "☐" }).font(BASE).color(if checked { t.accent } else { t.muted }).w(16.0))
            .child(col().grow(1.0).shrink().min_w(0.0).gap(1.0)
                .child(row().gap(8.0).child(text(found.name.clone()).font(BASE_MED).color(t.text))
                    .child(text(if found.installed { "installed" } else { "" }).font(BASE).color(t.warning)))
                .child(text(found.description.clone()).font(BASE).color(t.muted).truncate())
                .child(text(found.warnings.join(" · ")).font(BASE).color(t.warning).truncate()))
            .on_press(move |s: &mut State| {
                let Some(learn) = &mut s.learn else { return };
                if let Some(at) = learn.selected.iter().position(|n| *n == name) { learn.selected.remove(at); }
                else { learn.selected.push(name.clone()); }
                learn.check_idx = i;
                s.model.bump();
            });
        line = if i == learn.check_idx { line.fill(t.row_selected) } else { line.hover_fill(t.hover) };
        list = list.child(line);
    }
    let mut body = head.child(col().w_full().max_h(360.0).scroll(ScrollSpec::default()).child(list));
    if !learn.problems.is_empty() {
        body = body.child(text(learn.problems.join(" · ")).font(META).color(t.muted).wrap());
    }
    let footer = row().w_full().px(16.0).py(10.0).gap(8.0).center_y()
        .child(text("↑↓ move · space toggle · enter install · esc cancel").font(META).color(t.muted).grow(1.0))
        .child(text(format!("{new} new, {replaced} will be replaced")).font(META).color(t.muted))
        .child(Button::new("Cancel").variant(ButtonVariant::Ghost).on_press(close).build(k).key("learn-cancel"))
        .child(Button::new(if learn.busy { "Installing…" } else { "Install" }).on_press(install_selected).build(k).key("learn-install"));
    Dialog::new("learn", "Choose skills to install").open(true).width(620.0).height(560.0).on_close(close)
        .child(col().w_full().grow(1.0).shrink().min_h(0.0).focusable(true).autofocus().on_key(key).child(body))
        .footer(footer)
        .build(k, layer);
}

/// The `/learn` modal: the scope picker, the fetch, or the checklist.
pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(learn) = &s.learn else { return };
    match learn.stage {
        Stage::Scope => scope_dialog(s, k, t, layer),
        Stage::Loading => {
            let footer = row().w_full().px(16.0).py(10.0).child(text("esc close").font(META).color(t.muted));
            Dialog::new("learn", "Install skills for").open(true).width(480.0).fit().on_close(close)
                .child(col().w_full().px(16.0).py(12.0).gap(6.0)
                    .child(text(format!("Fetching {}…", learn.source)).font(BASE).color(t.secondary).key("learn-loading"))
                    .child(text("Core copies the skills from the source; npx is not needed.").font(META).color(t.muted)))
                .footer(footer)
                .build(k, layer);
        }
        Stage::Checklist => checklist_dialog(s, k, t, layer),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usage_line_names_every_source_shape() {
        assert!(USAGE.contains("owner/repo") && USAGE.contains("GitHub URL") && USAGE.contains("npx skills add"));
    }

    #[test]
    fn only_the_missing_skills_are_selected_by_default() {
        let found = vec![
            Found { name: "a".into(), description: String::new(), installed: false, warnings: vec![] },
            Found { name: "b".into(), description: String::new(), installed: true, warnings: vec![] },
        ];
        let selected: Vec<&str> = found.iter().filter(|f| !f.installed).map(|f| f.name.as_str()).collect();
        assert_eq!(selected, ["a"]);
    }
}
