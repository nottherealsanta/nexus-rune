//! The timeline row menu and the focused-row copy state (manifest `copy.*`, placement `timeline`).
//! Right-clicking a timeline row opens the same small popover the sidebar's row menu uses
//! (`row_menu`): copy the message, reply, turn or tool input/output, fold a turn, or open a
//! handoff's original session.

use rune::{El, Tx, col, el, text};

use crate::app::{self, State};
use crate::theme::Tokens;
use crate::ui::BASE;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FocusKind {
    #[default]
    None,
    UserMessage,
    AssistantBlock,
    CodeBlock,
    Tool,
}

/// What the last focused timeline row can copy, and the turn it can fold. The manifest's copy
/// commands read this so they are available exactly while a matching row has focus.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Focus {
    pub kind: FocusKind,
    pub copy: String,
    pub copy_all: String,
    pub tool_input: String,
    pub tool_output: String,
    /// The tool call id, so Open in inspector lands on its Steps record.
    pub tool_id: Option<String>,
    pub fold: Option<String>,
    /// The session and message a user row can fork from (`message.fork`).
    pub fork: Option<(String, String)>,
}

impl Focus {
    pub fn user(copy: String, fold: String) -> Focus {
        Focus { kind: FocusKind::UserMessage, copy, fold: Some(fold), ..Focus::default() }
    }
    pub fn with_fork(mut self, session: &str, message: &str) -> Focus {
        self.fork = Some((session.to_owned(), message.to_owned()));
        self
    }
    pub fn assistant(copy: String) -> Focus {
        Focus { kind: FocusKind::AssistantBlock, copy, ..Focus::default() }
    }
    pub fn code(copy: String) -> Focus {
        Focus { kind: FocusKind::CodeBlock, copy, ..Focus::default() }
    }
    pub fn with_tool_id(mut self, id: &str) -> Focus { self.tool_id = Some(id.to_owned()); self }
    pub fn tool(input: String, output: String) -> Focus {
        Focus { kind: FocusKind::Tool, tool_input: input, tool_output: output, ..Focus::default() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Copy(String),
    CopyAll(String),
    Fold(String),
    OpenSession(String),
    /// Open the inspector on the tool call's record (`tool.open_inspector`).
    OpenInspector(String),
    ForkMessage { session: String, message: String, preview: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub label: String,
    pub action: Action,
}

impl Item {
    pub fn new(label: &str, action: Action) -> Item {
        Item { label: label.to_owned(), action }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    /// The pointer in window points.
    pub at: (f32, f32),
    pub items: Vec<Item>,
}

pub fn open(s: &mut State, items: Vec<Item>, at: (f32, f32)) {
    if items.is_empty() { return; }
    s.timeline_menu = Some(Menu { at, items });
}

const WIDTH: f32 = 220.0;
const ITEM_H: f32 = 30.0;

/// The popover: a click-away backdrop and the action list, placed as the sidebar menu is.
pub fn view(s: &State, t: &Tokens, window: (f32, f32), layer: &mut Vec<El>) {
    let Some(menu) = &s.timeline_menu else { return };
    if menu.items.is_empty() { return; }
    let mut list = col().key("timeline-menu").gap(1.0).padding(4.0).radius(4.0).fill(t.raised).border(1.0, t.border_strong);
    for (i, item) in menu.items.iter().enumerate() {
        let item = item.clone();
        list = list.child(el().key(format!("timeline-menu-{i}")).w_full().h(ITEM_H).px(10.0).center_y().radius(3.0)
            .role("button").label(item.label.clone()).hover_fill(t.hover)
            .child(text(item.label.clone()).font(BASE).color(t.text))
            .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                s.timeline_menu = None;
                match &item.action {
                    Action::Copy(text) | Action::CopyAll(text) => tx.copy(text.clone()),
                    Action::Fold(key) => {
                        if !s.folded.remove(key) { s.folded.insert(key.clone()); }
                        s.ui_version += 1;
                    }
                    Action::OpenSession(id) => app::open_session(s, id.clone()),
                    Action::OpenInspector(call) => {
                        if let Some(sid) = s.model.selected().map(str::to_owned) {
                            let row = format!("{sid}:tool:{call}");
                            crate::inspector::open_at(s, sid, row, tx);
                        }
                    }
                    Action::ForkMessage { session, message, preview } => {
                        crate::commands::ask_fork_message(s, session.clone(), message.clone(), preview.clone());
                    }
                }
            }));
    }
    let height = menu.items.len() as f32 * (ITEM_H + 1.0) + 8.0;
    let x = menu.at.0.min(window.0 - WIDTH - 8.0).max(8.0);
    let y = menu.at.1.min(window.1 - height - 8.0).max(8.0);
    layer.push(el().key("timeline-menu-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut State| s.timeline_menu = None)
        .on_secondary_press(|s: &mut State, _, _| s.timeline_menu = None)
        .child(list.w(WIDTH).absolute(x, y)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_focus_kind_only_advertises_its_own_copy_command() {
        let user = Focus::user("hello".into(), "turn:0".into());
        assert_eq!(user.kind, FocusKind::UserMessage);
        assert_eq!(user.copy, "hello");
        assert_eq!(user.fold.as_deref(), Some("turn:0"));
        let tool = Focus::tool("{\"command\":\"ls\"}".into(), "a.txt".into());
        assert_eq!(tool.kind, FocusKind::Tool);
        assert_eq!(tool.tool_output, "a.txt");
    }
}
