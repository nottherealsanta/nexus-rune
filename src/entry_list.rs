//! The shared expanding entry list (NSH's `ui/entry-list.tsx`): a switch column, the fold chevron,
//! the name and its facts, one description line, optional row actions, and the entry's details
//! under it once opened. The details are either known (a tool's recorded schema) or loaded from
//! Core the first time (a skill's body, a server's settings), with NSH's loading and error text.
//!
//! Keyboard use (`key`) is for a dialog's focused list: Up/Down move, Return folds, Space flips a
//! switch. The starting-context cards use the same rows with pointer presses.

use std::collections::{HashMap, HashSet};

use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{Kit, Markdown};
use serde_json::Value;

use crate::app::State;
use crate::icons as ic;
use crate::inventory::Kind;
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META, MONO};

/// What an entry's details come from when they are not already known.
#[derive(Clone, Debug)]
pub enum EntryLoad {
    Skill { name: String, project: String, description: String },
    Mcp { name: String, project: String, summary: String },
}

#[derive(Clone, Debug)]
pub struct EntrySwitch {
    pub on: bool,
    pub locked: bool,
    /// A live or draft inventory row: the marker is a switch, not just state.
    pub interactive: bool,
}

/// A right-aligned action on the name line.
#[derive(Clone, Debug)]
pub struct RowAction {
    pub label: String,
    pub key: String,
    pub run: Action,
}

#[derive(Clone, Debug)]
pub enum Action {
    ToggleInventory { kind: Kind, name: String, locked: bool },
    Command(String),
    Copy(String),
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub key: String,
    pub name: String,
    pub kind: Kind,
    /// Facts after the name, such as a server's scope or tool count.
    pub meta: Vec<String>,
    pub description: String,
    pub error: Option<String>,
    pub switch: Option<EntrySwitch>,
    /// Details already known (a recorded tool schema).
    pub full: Option<String>,
    pub markdown: bool,
    pub load: Option<EntryLoad>,
    /// A primary action left of the extra one, such as a resource's Stop.
    pub action: Option<RowAction>,
    /// A second action left of `action`, such as a browser tab's Front.
    pub extra: Option<RowAction>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Loaded {
    Text(String),
    Error(String),
}

#[derive(Default)]
pub struct EntryUi {
    /// Entry ids whose details are open, keyed by list scope.
    pub open: HashSet<String>,
    /// Loaded detail text or error, by entry id.
    pub loaded: HashMap<String, Loaded>,
    /// Entry ids whose detail request is in flight.
    pub loading: HashSet<String>,
    /// The selected row of each keyboard-driven list scope.
    pub selected: HashMap<String, usize>,
}

/// An id safe for a DOM/test key: NSH's `entryId`.
pub fn entry_id(key: &str) -> String {
    key.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect()
}

fn scope_id(scope: &str, key: &str) -> String { format!("{scope}:{key}") }

fn marker(on: bool, locked: bool) -> &'static str {
    if locked { " " } else if on { "●" } else { "○" }
}

/// The details text of an entry: known, loaded, loading, or the failure.
pub(crate) fn detail(e: &Entry, loaded: Option<&Loaded>, loading: bool) -> Option<Result<String, String>> {
    if let Some(full) = &e.full { return Some(Ok(full.clone())); }
    match loaded {
        Some(Loaded::Text(text)) => Some(Ok(text.clone())),
        Some(Loaded::Error(error)) => Some(Err(error.clone())),
        None if loading => None,
        None => Some(Ok(if e.load.is_some() { String::new() } else { "Nothing more recorded.".into() })),
    }
}

/// Ask Core for an entry's full details the first time it opens. `id` is the list-scoped id.
pub fn ensure_load(s: &mut State, id: &str, e: &Entry) {
    if e.full.is_some() || s.entry_ui.loaded.contains_key(id) || s.entry_ui.loading.contains(id) { return; }
    let Some(load) = e.load.clone() else { return; };
    s.entry_ui.loading.insert(id.to_owned());
    let own = id.to_owned();
    match load {
        EntryLoad::Skill { name, project, description } => {
            let path = format!("/api/skill/{}?project={}", crate::panes::encode(&name), crate::panes::encode(&project));
            net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
                s.entry_ui.loading.remove(&own);
                let result = match r {
                    Ok(v) => Loaded::Text(skill_detail(&v, &description)),
                    Err(error) => Loaded::Error(error),
                };
                s.entry_ui.loaded.insert(own.clone(), result);
                s.model.bump();
            });
        }
        EntryLoad::Mcp { name, project, summary } => {
            let path = format!("/api/mcp/{}", crate::panes::encode(&name));
            let fallback = if project.is_empty() { None } else {
                Some(format!("/api/project/{}/mcp/{}", crate::panes::encode(&project), crate::panes::encode(&name)))
            };
            net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| match r {
                Ok(v) => {
                    s.entry_ui.loading.remove(&own);
                    s.entry_ui.loaded.insert(own.clone(), Loaded::Text(mcp_detail(&v, &summary)));
                    s.model.bump();
                }
                Err(error) => {
                    if let Some(path) = fallback {
                        let own = own.clone();
                        let summary = summary.clone();
                        net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
                            s.entry_ui.loading.remove(&own);
                            let result = match r {
                                Ok(v) => Loaded::Text(mcp_detail(&v, &summary)),
                                Err(error) => Loaded::Error(error),
                            };
                            s.entry_ui.loaded.insert(own.clone(), result);
                            s.model.bump();
                        });
                    } else {
                        s.entry_ui.loading.remove(&own);
                        s.entry_ui.loaded.insert(own.clone(), Loaded::Error(error));
                        s.model.bump();
                    }
                }
            });
        }
    }
}

fn skill_detail(v: &Value, description: &str) -> String {
    let resources: Vec<String> = v["children"].as_array().or_else(|| v["files"].as_array()).into_iter().flatten()
        .filter_map(Value::as_str).map(str::to_owned).collect();
    let content = v["content"].as_str().or_else(|| v["body"].as_str()).unwrap_or("This skill has no body.");
    let description = v["description"].as_str().unwrap_or(description);
    let resources = if resources.is_empty() { "No other files or folders.".to_owned() }
        else { resources.iter().map(|name| format!("- `{}`", name.replace('`', "\\`"))).collect::<Vec<_>>().join("\n") };
    format!("## Description\n\n{description}\n\n## Supporting resources\n\n{resources}\n\n## SKILL.md\n\n{}", fenced_frontmatter(content))
}

/// NSH wraps a SKILL.md frontmatter block in a YAML fence before rendering it as Markdown.
fn fenced_frontmatter(content: &str) -> String {
    let lines: Vec<&str> = content.lines().collect();
    if lines.first() != Some(&"---") { return content.to_owned(); }
    let Some(end) = lines.iter().skip(1).position(|l| *l == "---") else { return content.to_owned(); };
    let end = end + 1;
    format!("```yaml\n{}\n```\n{}", lines[..=end].join("\n"), lines[end + 1..].join("\n"))
}

fn mcp_detail(v: &Value, summary: &str) -> String {
    if v.as_object().is_none_or(|o| o.is_empty()) { return summary.to_owned(); }
    format!("{summary}\n\n{}", serde_json::to_string_pretty(v).unwrap_or_default())
}

/// Open or close one entry, loading its details on first open.
pub fn toggle_open(s: &mut State, scope: &str, e: &Entry) {
    let id = scope_id(scope, &e.key);
    if s.entry_ui.open.remove(&id) { s.model.bump(); return; }
    s.entry_ui.open.insert(id.clone());
    ensure_load(s, &id, e);
    s.model.bump();
}

fn run_action(s: &mut State, tx: &mut Tx, action: &Action) {
    match action {
        Action::ToggleInventory { kind, name, locked } => crate::inventory::toggle(s, *kind, name, *locked),
        Action::Command(id) => crate::commands::run(s, id, tx),
        Action::Copy(text) => tx.copy(text.clone()),
    }
}

fn action_button(a: &RowAction, primary: bool, t: &Tokens) -> El {
    let run = a.run.clone();
    el().key(a.key.clone()).h(24.0).px(8.0).radius(3.0).center().shrink().fill(t.raised).hover_fill(t.hover)
        .role("button").label(a.label.clone())
        .child(text(a.label.clone()).font(META).color(if primary { t.warning } else { t.info }))
        .on_press(move |s: &mut State, tx: &mut Tx| run_action(s, tx, &run))
}

/// The list's rows. `scope` keeps each list's open entries apart; `switches` draws the marker column.
pub fn view(s: &State, entries: &[Entry], scope: &str, switches: bool, read_only: bool, k: Option<&Kit>, t: &Tokens) -> El {
    let mut list = col().w_full().gap(1.0);
    let selected = s.entry_ui.selected.get(scope).copied();
    for (i, e) in entries.iter().enumerate() {
        let id = scope_id(scope, &e.key);
        let eid = entry_id(&e.key);
        let open = s.entry_ui.open.contains(&id);
        let mut line = row().key(format!("entry-{eid}")).w_full().min_h(30.0).px(8.0).gap(8.0).items_start().radius(3.0)
            .role("button").label(format!("{}, {}", e.name, if open { "collapse" } else { "expand" }));
        if switches {
            if let Some(sw) = &e.switch {
                let label = format!("{} {}{}", e.name, if sw.on { "on" } else { "off" }, if sw.locked { ", new session" } else { "" });
                let mut cell = el().key(format!("sw:{}", crate::inventory::disabled_key(e.kind, &e.name)))
                    .w(20.0).h(24.0).center().shrink().role("switch").label(label);
                if sw.interactive && !read_only {
                    let (kind, name, locked) = (e.kind, e.name.clone(), sw.locked);
                    cell = cell.hover_fill(t.hover)
                        .child(text(marker(sw.on, sw.locked)).font(META).color(t.muted))
                        .on_press(move |s: &mut State| crate::inventory::toggle(s, kind, &name, locked));
                } else {
                    cell = cell.child(text(marker(sw.on, sw.locked)).font(META).color(t.muted));
                }
                line = line.child(cell);
            } else {
                line = line.child(el().w(20.0).shrink());
            }
        }
        line = line.child(icon(if open { &ic::CHEVRON_DOWN } else { &ic::CHEVRON_RIGHT }, 12.0).color(t.muted));
        let mut name = row().gap(6.0).min_w(0.0).center_y()
            .child(text(e.name.clone()).font(if selected == Some(i) { BASE_MED } else { BASE }).color(t.text).truncate());
        for fact in &e.meta {
            name = name.child(text("·").font(BASE).color(t.muted)).child(text(fact.clone()).font(BASE).color(t.muted));
        }
        let mut body = col().grow(1.0).shrink().min_w(0.0).gap(1.0).child(name);
        if !e.description.is_empty() { body = body.child(text(e.description.clone()).font(BASE).color(t.muted).truncate()); }
        if let Some(error) = &e.error { body = body.child(text(error.clone()).font(BASE).color(t.warning).wrap()); }
        line = line.child(body);
        if let Some(a) = &e.extra { line = line.child(action_button(a, false, t)); }
        if let Some(a) = &e.action { line = line.child(action_button(a, true, t)); }
        let (scope2, entry) = (scope.to_owned(), e.clone());
        line = line.on_press(move |s: &mut State, _: &mut Tx| toggle_open(s, &scope2, &entry));
        line = if selected == Some(i) { line.fill(t.row_selected) } else { line.hover_fill(t.hover) };
        list = list.child(line);
        if open {
            let mut details = col().key(format!("entry-{eid}-full")).w_full().ml(if switches { 28.0 } else { 20.0 })
                .pl(10.0).py(6.0).mb(4.0).gap(6.0).border_sides([0.0, 0.0, 0.0, 1.0], t.border);
            match detail(e, s.entry_ui.loaded.get(&id), s.entry_ui.loading.contains(&id)) {
                None => details = details.child(text("Loading…").font(META).color(t.muted).key(format!("entry-{eid}-loading"))),
                Some(Err(error)) => details = details.child(text(format!("Could not load this: {error}")).font(BASE).color(t.warning).wrap()),
                Some(Ok(text_body)) if text_body.is_empty() => details = details.child(text("Loading…").font(META).color(t.muted)),
                Some(Ok(text_body)) if e.markdown && k.is_some() => {
                    details = details.child(crate::theme::flat_diagrams(Markdown::new(text_body), s.resolved_dark.get()).style(crate::theme::prose(s.resolved_dark.get()).clone()).selectable(true).wrap_code(true).wrap_anywhere(true).build(k.expect("checked")).w_full());
                }
                Some(Ok(text_body)) => details = details.child(text(text_body).font(MONO).color(t.secondary).wrap().selectable(true)),
            }
            list = list.child(details);
        }
    }
    list
}

/// A focused list's keys: Up/Down move, Return folds the selected entry, Space flips its switch.
/// Escape is left to the dialog that owns the list.
pub fn key(s: &mut State, scope: &str, entries: &[Entry], switches: bool, ev: &KeyEvent) -> bool {
    if entries.is_empty() { return false; }
    let n = entries.len();
    let mut idx = s.entry_ui.selected.get(scope).copied().unwrap_or(0).min(n - 1);
    match &ev.key {
        Key::Down => { idx = (idx + 1).min(n - 1); s.entry_ui.selected.insert(scope.to_owned(), idx); true }
        Key::Up => { idx = idx.saturating_sub(1); s.entry_ui.selected.insert(scope.to_owned(), idx); true }
        Key::Enter => { let e = entries[idx].clone(); toggle_open(s, scope, &e); true }
        Key::Text(k) if k == " " && switches && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.cmd => {
            let e = &entries[idx];
            if let Some(sw) = &e.switch {
                if sw.interactive {
                    crate::inventory::toggle(s, e.kind, &e.name, sw.locked);
                }
            }
            true
        }
        _ => false,
    }
}

/// A modal's entry list body: a scrollable list with the section's hint line.
pub fn dialog_body(s: &State, entries: &[Entry], scope: &str, switches: bool, read_only: bool, k: &Kit, t: &Tokens) -> El {
    col().w_full().px(16.0).gap(6.0)
        .child(col().w_full().max_h(460.0).scroll(ScrollSpec::default()).child(view(s, entries, scope, switches, read_only, Some(k), t)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> Entry {
        Entry {
            key: "pdf".into(), name: "pdf".into(), kind: Kind::Skill, meta: vec!["project".into()],
            description: "Make PDFs".into(), error: None,
            switch: Some(EntrySwitch { on: true, locked: false, interactive: true }),
            full: None, markdown: true, load: None, action: None, extra: None,
        }
    }

    #[test]
    fn entry_ids_are_safe_and_frontmatter_is_fenced() {
        assert_eq!(entry_id("skill:my server/x"), "skill-my-server-x");
        assert_eq!(fenced_frontmatter("---\nname: a\n---\nBody"), "```yaml\n---\nname: a\n---\n```\nBody");
        assert_eq!(fenced_frontmatter("Body"), "Body");
        assert_eq!(fenced_frontmatter("---\nunclosed"), "---\nunclosed");
    }

    #[test]
    fn details_prefer_a_recorded_body_then_loaded_text_and_report_errors() {
        let mut e = entry();
        assert_eq!(detail(&e, None, false), Some(Ok("Nothing more recorded.".into())));
        e.load = Some(EntryLoad::Skill { name: "pdf".into(), project: "p".into(), description: "d".into() });
        assert_eq!(detail(&e, None, false), Some(Ok(String::new())));
        assert_eq!(detail(&e, None, true), None);
        assert_eq!(detail(&e, Some(&Loaded::Text("body".into())), false), Some(Ok("body".into())));
        assert_eq!(detail(&e, Some(&Loaded::Error("offline".into())), false), Some(Err("offline".into())));
        e.full = Some("schema".into());
        assert_eq!(detail(&e, Some(&Loaded::Error("offline".into())), false), Some(Ok("schema".into())));
    }

    #[test]
    fn the_switch_marker_matches_nsh() {
        assert_eq!(marker(true, false), "●");
        assert_eq!(marker(false, false), "○");
        assert_eq!(marker(true, true), " ");
    }

    #[test]
    fn keys_move_fold_and_flip_the_selected_entry() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        let mut entries = vec![entry(), Entry { key: "other".into(), ..entry() }];
        entries[0].load = Some(EntryLoad::Skill { name: "pdf".into(), project: "p".into(), description: "d".into() });
        assert!(key(&mut s, "t", &entries, true, &KeyEvent { key: Key::Down, mods: Default::default() }));
        assert_eq!(s.entry_ui.selected.get("t"), Some(&1));
        assert!(key(&mut s, "t", &entries, true, &KeyEvent { key: Key::Up, mods: Default::default() }));
        assert!(key(&mut s, "t", &entries, true, &KeyEvent { key: Key::Enter, mods: Default::default() }));
        assert!(s.entry_ui.open.contains("t:pdf"));
        assert!(s.entry_ui.loading.contains("t:pdf"), "the first fold asks Core for the skill");
    }
}
