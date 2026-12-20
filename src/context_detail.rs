//! Master-detail inventory dialogs for the starting header and the live inventory commands.

use rune::{El, Key, KeyEvent, ScrollSpec, TextStyle, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit, Markdown};

use crate::app::State;
use crate::entry_list::{self, Entry};
use crate::inventory::{self, Kind};
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META, MONO};

#[derive(Clone, Debug)]
pub struct ContextDetail {
    pub kind: Kind,
    pub focus: Option<String>,
    pub frozen: Option<Vec<Entry>>,
    pub tokens: Option<u64>,
}

const SCOPE: &str = "detail";

fn select(s: &mut State, entries: &[Entry], at: usize) {
    if entries.is_empty() { return; }
    let at = at.min(entries.len() - 1);
    s.entry_ui.selected.insert(SCOPE.into(), at);
    let e = &entries[at];
    entry_list::ensure_load(s, &format!("{SCOPE}:{}", e.key), e);
    s.model.bump();
}

pub fn open(s: &mut State, kind: Kind, focus: Option<String>) {
    let entries = inventory::section_entries(s, kind);
    let at = focus.as_ref().and_then(|name| entries.iter().position(|e| e.key == *name)).unwrap_or(0);
    let key = match kind { Kind::Tool => "tools", Kind::Skill => "skills", Kind::Mcp => "mcp" };
    let sections = if let Some(view) = s.model.view.as_ref() {
        view.starting.as_ref().map(|st| crate::starting_context::started_sections(st, s.model.sessions.get(&view.session_id)).0)
    } else {
        s.draft_ctx.answer.as_ref().map(|a| crate::starting_context::draft_sections(a, &s.draft_ctx.disabled, s.project.as_deref().unwrap_or_default()).0)
    };
    let tokens = sections.and_then(|sections| sections.into_iter().find(|section| section.key == key).and_then(|section| section.tokens));
    s.context_detail = Some(ContextDetail { kind, focus, frozen: None, tokens });
    select(s, &entries, at);
    s.model.bump();
}

pub fn open_header(s: &mut State, kind: Kind, frozen: Option<Vec<Entry>>, tokens: Option<u64>) {
    let entries = frozen.clone().unwrap_or_else(|| inventory::section_entries(s, kind));
    s.context_detail = Some(ContextDetail { kind, focus: None, frozen, tokens });
    select(s, &entries, 0);
    s.model.bump();
}

pub fn close(s: &mut State) {
    s.context_detail = None;
    s.model.bump();
}

fn entries(s: &State, d: &ContextDetail) -> Vec<Entry> {
    d.frozen.clone().unwrap_or_else(|| inventory::section_entries(s, d.kind))
}

fn show_description(e: &Entry, details: &Option<Result<String, String>>) -> bool {
    if e.description.is_empty() { return false; }
    !matches!((e.kind, details),
        (Kind::Skill, Some(Ok(body))) if body.starts_with("## Description\n\n"))
        && !matches!((e.kind, details),
            (Kind::Mcp, Some(Ok(body))) if body.contains(&e.description))
}

fn key(s: &mut State, ev: &KeyEvent, _: &mut Tx) -> bool {
    if ev.key == Key::Escape { close(s); return true; }
    let Some(d) = &s.context_detail else { return false };
    let list = entries(s, d);
    if list.is_empty() { return false; }
    let current = s.entry_ui.selected.get(SCOPE).copied().unwrap_or(0).min(list.len() - 1);
    match &ev.key {
        Key::Down => { select(s, &list, (current + 1).min(list.len() - 1)); true }
        Key::Up => { select(s, &list, current.saturating_sub(1)); true }
        Key::Text(k) if k == " " && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.cmd => {
            if d.frozen.is_none() {
                let e = &list[current];
                if let Some(sw) = &e.switch { if sw.interactive { inventory::toggle(s, e.kind, &e.name, sw.locked); } }
            }
            true
        }
        _ => false,
    }
}

pub fn dialog(s: &State, k: &Kit, t: &Tokens, window: (f32, f32), layer: &mut Vec<El>) {
    let Some(d) = &s.context_detail else { return };
    let list = entries(s, d);
    let selected = s.entry_ui.selected.get(SCOPE).copied().unwrap_or(0).min(list.len().saturating_sub(1));
    let can_toggle = d.frozen.is_none();
    let hints = if can_toggle { "↑↓ select · space toggle · esc close" } else { "↑↓ select · esc close" };
    let footer = crate::dialog_footer::bar(t, Some(hints), vec![
        text(format!("{} {}", list.len(), if list.len() == 1 { "entry" } else { "entries" })).font(META).color(t.muted),
    ]);
    let width = (window.0 * 0.9).min(1400.0).min((window.0 - 32.0).max(1.0));
    let height = window.1 * 0.85;
    let body_height = (height - 120.0).max(100.0);
    let left_width = (width * 0.3).max(220.0).min(width * 0.5);
    let mut left = col().w_full().gap(1.0);
    for (i, e) in list.iter().enumerate() {
        let mut line = row().key(format!("entry-{}", entry_list::entry_id(&e.key))).w_full().min_h(30.0).center_y().gap(6.0).px(6.0).radius(3.0)
            .role("button").label(format!("Select {}", e.name));
        if let Some(sw) = &e.switch {
            let mut marker = el().key(format!("sw:{}", inventory::disabled_key(e.kind, &e.name))).w(20.0).h(26.0).center().shrink()
                .role("switch").label(format!("{} {}{}", e.name, if sw.on { "on" } else { "off" }, if sw.locked { ", new session" } else { "" }))
                .child(text(if sw.on { "●" } else { "○" }).font(META).color(t.muted));
            if can_toggle && sw.interactive {
                let (kind, name, locked) = (e.kind, e.name.clone(), sw.locked);
                marker = marker.hover_fill(t.hover).on_press(move |s: &mut State| inventory::toggle(s, kind, &name, locked));
            }
            line = line.child(marker);
        }
        line = line.child(text(e.name.clone()).font(if i == selected { BASE_MED } else { BASE }).color(t.text).truncate().shrink().min_w(0.0));
        let items = list.clone();
        line = line.on_press(move |s: &mut State| select(s, &items, i));
        left = left.child(if i == selected { line.fill(t.row_selected) } else { line.hover_fill(t.hover) });
    }
    let mut right = col().key("context-selected-detail").w_full().gap(10.0);
    if let Some(e) = list.get(selected) {
        let mut header = row().w_full().justify_between().gap(8.0).center_y()
            .child(text(e.name.clone()).font(TextStyle::new(18.0, 600.0).lh(24.0)).color(t.text).key("context-selected-name"));
        let local_open = !cfg!(target_arch = "wasm32") && !(s.is_phone() && crate::phone::desktop_only("files.open_location"));
        if local_open {
            if let Some(entry_list::EntryLoad::Skill { name, project, .. }) = &e.load {
                let (name, project) = (name.clone(), project.clone());
                let open = el().key("open-location").h(24.0).px(8.0).radius(3.0).center().shrink().fill(t.raised).hover_fill(t.hover)
                    .role("button").label("Open location")
                    .child(text("Open location").font(META).color(t.info))
                    .on_press(move |s: &mut State| {
                        let path = format!("/api/skill/{}/reveal?project={}", crate::panes::encode(&name), crate::panes::encode(&project));
                        let shown = name.clone();
                        crate::net::send(&s.handle, "POST", path, None, move |s: &mut State, r, _| {
                            match r {
                                Ok(_) => s.notice = Some(format!("Showed {shown} in the file manager")),
                                Err(e) => s.notice = Some(format!("Could not open the file manager: {e}")),
                            }
                        });
                    });
                header = header.child(open);
            }
        }
        right = right.child(header);
        if !e.meta.is_empty() { right = right.child(text(e.meta.join(" · ")).font(BASE).color(t.muted).wrap()); }
        let id = format!("{SCOPE}:{}", e.key);
        let details = entry_list::detail(e, s.entry_ui.loaded.get(&id), s.entry_ui.loading.contains(&id));
        if show_description(e, &details) { right = right.child(text(e.description.clone()).font(BASE).color(t.secondary).wrap().selectable(true)); }
        match details {
            None => right = right.child(text("Loading…").font(BASE).color(t.muted)),
            Some(Err(error)) => right = right.child(text(format!("Could not load this: {error}")).font(BASE).color(t.warning).wrap()),
            Some(Ok(body)) if body.is_empty() => right = right.child(text("Loading…").font(BASE).color(t.muted)),
            Some(Ok(body)) if e.markdown => right = right.child(Markdown::new(body).style(crate::theme::prose(s.resolved_dark.get()).clone()).selectable(true).wrap_code(true).wrap_anywhere(true).build(k).w_full()),
            Some(Ok(body)) => right = right.child(text(body).key("context-selected-body").font(MONO).color(t.secondary).wrap().selectable(true)),
        }
    } else { right = right.child(text("No entries found.").font(BASE).color(t.muted)); }
    let body = row().w_full().grow(1.0).shrink().min_h(0.0)
        .child(col().key("context-list-pane").w(left_width).h(body_height).shrink().scroll(ScrollSpec::default()).px(12.0).child(left))
        .child(col().key("context-detail-pane").grow(1.0).shrink().min_w(0.0).h(body_height).scroll(ScrollSpec::default()).px(20.0)
            .border_sides([0.0, 0.0, 0.0, 1.0], t.border).child(right));
    let mut title = format!("{} [{}]", d.kind.title(), list.len());
    if let Some(tokens) = d.tokens { title.push_str(&format!(" · ~{}", crate::pickers::ctx_tokens(tokens))); }
    Dialog::new("context-detail", title).open(true).width(width).height(height).on_close(close)
        .child(col().w_full().grow(1.0).shrink().min_h(0.0).focusable(true).autofocus().on_key(key).child(body))
        .footer(footer).build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_a_locked_entry_does_not_request_a_switch() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        open(&mut s, Kind::Skill, None);
        assert_eq!(s.context_detail.as_ref().map(|d| d.kind), Some(Kind::Skill));
        close(&mut s);
        assert!(s.context_detail.is_none());
    }

    #[test]
    fn loaded_skill_and_mcp_details_do_not_repeat_the_description() {
        let a = serde_json::json!({"skills":[{"name":"pdf", "description":"Make PDFs"}],
            "mcp":[{"server":"git", "warnings":["Check connection"]}]});
        let skill = inventory::draft_skill_entries(&a, &[], "p").remove(0);
        let mcp = inventory::draft_mcp_entries(&a, &[], "p").remove(0);
        for (entry, body) in [(&skill, "## Description\n\nMake PDFs\n\n## SKILL.md"), (&mcp, "git: on\nwarning: Check connection")] {
            assert!(!show_description(entry, &Some(Ok(body.into()))));
            assert!(show_description(entry, &None), "keep the description while loading");
            assert!(show_description(entry, &Some(Err("failed".into()))), "keep it on errors");
            assert!(show_description(entry, &Some(Ok("Other details".into()))), "keep it when details omit it");
        }
    }
}
