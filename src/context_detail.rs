//! `/tools`, `/skills` and `/mcp`: one section's entries in NSH's shared entry list, with live
//! switches for the open session (or the new-session draft) and the entry's full details loaded the
//! first time it opens. The starting-context header itself stays fixed; these commands switch the
//! inventory the next model call uses.

use rune::{El, Key, KeyEvent, Tx, col, row, text};
use rune_kit::{Dialog, Kit};

use crate::app::State;
use crate::entry_list::{self, Entry};
use crate::inventory::{self, Kind};
use crate::theme::Tokens;
use crate::ui::META;

#[derive(Clone, Debug)]
pub struct ContextDetail {
    pub kind: Kind,
    pub focus: Option<String>,
    pub frozen: Option<Vec<Entry>>,
}

const SCOPE: &str = "detail";

/// Open one section's list, optionally folded to the entry the user pressed.
pub fn open(s: &mut State, kind: Kind, focus: Option<String>) {
    let entries = inventory::section_entries(s, kind);
    if let Some(name) = &focus {
        if let Some(at) = entries.iter().position(|e| e.key == *name) {
            s.entry_ui.selected.insert(SCOPE.into(), at);
            let e = entries[at].clone();
            let id = format!("{SCOPE}:{}", e.key);
            s.entry_ui.open.insert(id.clone());
            entry_list::ensure_load(s, &id, &e);
        }
    }
    s.context_detail = Some(ContextDetail { kind, focus, frozen: None });
    s.model.bump();
}

pub fn open_header(s: &mut State, kind: Kind, frozen: Option<Vec<Entry>>) {
    s.entry_ui.selected.insert(SCOPE.into(), 0);
    s.context_detail = Some(ContextDetail { kind, focus: None, frozen });
    s.model.bump();
}

pub fn close(s: &mut State) {
    s.context_detail = None;
    s.model.bump();
}

fn section_entries(s: &State, kind: Kind) -> Vec<Entry> { inventory::section_entries(s, kind) }

fn key(s: &mut State, ev: &KeyEvent, _: &mut Tx) -> bool {
    match &ev.key {
        Key::Escape => { close(s); true }
        _ => {
            let Some(d) = &s.context_detail else { return false };
            let entries = d.frozen.clone().unwrap_or_else(|| section_entries(s, d.kind));
            let switches = d.frozen.is_none() && entries.iter().any(|e| e.switch.as_ref().is_some_and(|w| w.interactive));
            entry_list::key(s, SCOPE, &entries, switches, ev)
        }
    }
}

/// Draw the section's detail modal while open.
pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(d) = &s.context_detail else { return };
    let kind = d.kind;
    let entries = d.frozen.clone().unwrap_or_else(|| section_entries(s, kind));
    let switches = entries.iter().any(|e| e.switch.as_ref().is_some_and(|w| w.interactive));
    let can_toggle = d.frozen.is_none() && entries.iter().any(|e| e.switch.as_ref().is_some_and(|w| w.interactive && !w.locked));
    let hints = if entries.is_empty() {
        "esc close".to_owned()
    } else {
        let switch = if can_toggle { "space toggle".to_owned() } else { format!("{} switches", kind.command()) };
        format!("↑↓ move · enter details · {switch} · esc close")
    };
    let footer = row().w_full().px(16.0).py(10.0).justify_between()
        .child(text(hints).font(META).color(t.muted))
        .child(text(format!("{} {}", entries.len(), if entries.len() == 1 { "entry" } else { "entries" })).font(META).color(t.muted));
    let body = if entries.is_empty() {
        col().w_full().px(16.0).py(12.0).child(text(if kind == Kind::Tool { "Nothing here.".to_owned() } else { "No entries found.".to_owned() }).font(crate::ui::BASE).color(t.muted))
    } else {
        entry_list::dialog_body(s, &entries, SCOPE, switches, d.frozen.is_some(), k, t)
    };
    Dialog::new("context-detail", kind.title()).open(true).width(680.0).height(560.0)
        .on_close(close)
        .child(col().w_full().grow(1.0).shrink().min_h(0.0).focusable(true).autofocus().on_key(key).child(body))
        .footer(footer)
        .build(k, layer);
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
}
