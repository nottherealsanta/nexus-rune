//! New ticket dialog (`ticket.new`, and the board header's **New ticket** button, plan 102): the
//! title, goal, project and worktree choice are posted to `/api/ticket`; **Create and start**
//! then starts the ticket. A failed start leaves the created ticket on the board and says so.

use rune::{El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit, Select, SelectAppearance, SelectOption, SelectState, TextArea};
use serde_json::json;

use crate::app::State;
use crate::net;
use crate::start_choice::{self, Slot};
use crate::theme::Tokens;
use crate::metrics as m;
use crate::ui::{BASE, BASE_MED, META};

const TITLE_MAX: usize = 120;
const NO_PROJECT: &str = "none";

/// The dialog's state. The title, goal, project and worktree choice stay as a draft when the dialog
/// is dismissed without creating; a successful create clears them.
pub struct TicketNew {
    pub open: bool,
    pub title: TextEdit,
    pub goal: TextEdit,
    /// Chosen project id; `None` is **No project**.
    pub project: Option<String>,
    pub worktree: bool,
    /// The agent, model and effort the ticket is created with.
    pub choice: start_choice::Choice,
    pub busy: bool,
    pub error: Option<String>,
    pub project_select: SelectState,
}

impl Default for TicketNew {
    fn default() -> Self {
        TicketNew {
            open: false,
            title: TextEdit::new(""),
            goal: TextEdit::new(""),
            project: None,
            worktree: false,
            choice: Default::default(),
            busy: false,
            error: None,
            project_select: SelectState::default(),
        }
    }
}

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(crate) fn has_draft(s: &State) -> bool {
    !s.ticket_new.title.text.trim().is_empty() || !s.ticket_new.goal.text.trim().is_empty()
}

pub(crate) fn goal_title(s: &State) -> String {
    let line = s.ticket_new.goal.text.lines().map(str::trim)
        .find(|line| !line.is_empty() && *line != crate::compose::VOICE_NOTE)
        .unwrap_or("");
    let sentence = first_sentence(line);
    if sentence.chars().count() <= 80 {
        return sentence;
    }
    let head: String = sentence.chars().take(80).collect();
    match head.rfind(char::is_whitespace) {
        Some(at) if at > 0 => head[..at].trim_end().to_owned(),
        _ => head.trim_end().to_owned(),
    }
}

fn first_sentence(line: &str) -> String {
    let mut chars = line.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if matches!(c, '.' | '?' | '!') {
            let next = chars.peek().map(|&(_, c)| c);
            if next.is_none() || next == Some(' ') {
                return if c == '.' { line[..at].trim_end().to_owned() } else { line[..at + c.len_utf8()].to_owned() };
            }
        }
    }
    line.to_owned()
}

/// The title sent and shown as the placeholder fallback when the title field is empty.
pub(crate) fn title(s: &State) -> String {
    let typed = s.ticket_new.title.text.trim();
    if !typed.is_empty() {
        return typed.chars().take(TITLE_MAX).collect();
    }
    goal_title(s)
}

pub(crate) fn can_create(s: &State) -> bool {
    !s.ticket_new.busy && (!title(s).is_empty() || crate::compose::dictating_into_ticket(s))
}

/// Open the form. A fresh dialog defaults the project to the selected project; a kept draft keeps
/// its own project and worktree choice. The form state and its requests do not depend on the
/// desktop dialog, so a phone sheet can drive the same functions.
pub fn open(s: &mut State, tx: &mut Tx) {
    if !s.ticket_new.open {
        crate::compose::leave_dictation(s);
    }
    if !s.ticket_new.busy && !has_draft(s) {
        s.ticket_new.project = if s.general { None } else { s.project.clone() };
        s.ticket_new.worktree = false;
    }
    s.ticket_new.open = true;
    s.ticket_new.error = None;
    s.ticket_new.project_select = SelectState::default();
    start_choice::reopen(s, &Slot::New);
    start_choice::ensure(s, &Slot::New);
    s.model.bump();
    tx.focus_when_shown("ticket-new-title", false);
}

/// Dismiss without creating: keep the typed draft, but forget an empty dialog's default project.
pub fn close(s: &mut State) {
    if s.ticket_new.busy {
        return;
    }
    if crate::pickers::drop_start(s) {
        return;
    }
    let dictating = crate::compose::leave_dictation(s);
    if !has_draft(s) && !dictating {
        s.ticket_new.title = TextEdit::new("");
        s.ticket_new.goal = TextEdit::new("");
        s.ticket_new.project = None;
        s.ticket_new.worktree = false;
        s.ticket_new.choice = Default::default();
    }
    s.ticket_new.open = false;
    s.ticket_new.error = None;
    s.ticket_new.project_select = SelectState::default();
    s.model.bump();
}

/// Cmd/Ctrl+Enter creates (the board's **Create**, or **Create** for No project).
pub fn key(s: &mut State, ev: &KeyEvent) -> bool {
    if !s.ticket_new.open {
        return false;
    }
    if ev.key == Key::Escape && crate::compose::cancel_dictation(s) {
        return true;
    }
    if crate::compose::typing_starts_dictation(s, ev) {
        crate::compose::stop_dictation_for_typing(s);
    }
    if ev.key == Key::Enter && (ev.mods.cmd || ev.mods.ctrl) && !ev.mods.shift && !ev.mods.alt {
        if can_create(s) || crate::compose::dictating_into_ticket(s) {
            submit(s, false);
        }
        return true;
    }
    false
}

/// Close the dialog, show the new ticket selected on the board, and switch to All projects when
/// the current scope hides it. On the phone the new ticket's page opens over the list.
fn finish_create(s: &mut State, id: &str, project_id: Option<&str>) {
    crate::pickers::drop_start(s);
    s.ticket_new = TicketNew::default();
    if s.is_phone() {
        s.phone.page = crate::phone::Page::Board;
        let hidden = if s.general { project_id.is_some() } else if s.phone.all_projects { false } else { s.project.as_deref() != project_id };
        if hidden {
            s.general = false;
            s.phone.all_projects = true;
        }
    } else {
        s.board.open = true;
        if !s.board.all && s.project.as_deref() != project_id {
            s.board.all = true;
            s.board.list = None;
            s.board.unavailable = false;
            s.board.error = None;
        }
        s.layout.ensure_board(true);
    }
    s.board.selected = Some(id.to_owned());
    s.board.show_archived = false;
    s.model.bump();
    if s.is_phone() {
        crate::board::load(s);
    } else if let Some(gid) = s.layout.reading_order().first().copied() {
        if let Some(ti) = s.layout.group(gid).and_then(|g| g.tabs.iter().position(|t| *t == crate::layout::Tab::Board)) {
            crate::layout::activate(s, gid, ti);
        }
    }
    crate::board::load_rail(s);
    if s.is_phone() {
        crate::board_panel::open_ticket(s, id);
    }
}

fn start_ticket(s: &mut State, id: String) {
    let path = format!("/api/ticket/{}/start", enc(&id));
    net::send_detailed(&s.handle, "POST", path, Some(json!({})), move |s: &mut State, r, _: &mut Tx| {
        match r {
            Ok(_) => {
                crate::board::load(s);
                crate::board::load_rail(s);
            }
            Err(e) => {
                if s.is_phone() && !(s.board.panel.open && s.board.panel.id.as_deref() == Some(id.as_str())) {
                    s.phone.page = crate::phone::Page::Board;
                    crate::board_panel::open_ticket(s, &id);
                }
                s.notice = Some(format!("Ticket {id} was created but not started: {}", e.message));
                crate::board::load(s);
            }
        }
        s.model.bump();
    });
}

/// **Create** (`start = false`) or **Create and start** (`start = true`). The ticket is posted once;
/// if its start then fails the ticket stays created and the board says it was not started.
pub fn submit(s: &mut State, start: bool) {
    if s.ticket_new.busy {
        return;
    }
    if crate::compose::dictating_into_ticket(s) {
        if s.send_after_dictation.is_none() {
            s.send_after_dictation = Some(if start { "ticket-start" } else { "ticket-create" }.into());
        }
        if s.voice.recording.is_some() {
            crate::compose::stop_dictation(s);
        }
        s.model.bump();
        return;
    }
    if !can_create(s) {
        return;
    }
    // A microphone still being opened would record into the composer once the form is gone.
    if s.voice.dictation != crate::voice::DictationPhase::Idle {
        crate::voice::cancel_dictation(s);
    }
    let title = title(s);
    let goal = s.ticket_new.goal.text.trim().to_owned();
    let project = s.ticket_new.project.clone();
    let worktree = project.is_some() && s.ticket_new.worktree;
    let mut body = json!({"title": title});
    if !goal.is_empty() {
        body["goal"] = json!(goal);
    }
    if let Some(p) = project {
        body["project"] = json!(p);
        for (key, value) in start_choice::fields(s, &Slot::New) {
            body[key] = value;
        }
    }
    if worktree {
        body["run_in"] = json!("worktree");
    }
    s.ticket_new.busy = true;
    s.ticket_new.error = None;
    s.model.bump();
    net::send_detailed(&s.handle, "POST", "/api/ticket", Some(body), move |s: &mut State, r, _: &mut Tx| {
        s.ticket_new.busy = false;
        match r {
            Ok(v) => match v["id"].as_str().filter(|id| !id.is_empty()) {
                Some(id) => {
                    let id = id.to_owned();
                    let project_id = v["project_id"].as_str().map(str::to_owned);
                    finish_create(s, &id, project_id.as_deref());
                    if start {
                        start_ticket(s, id);
                    }
                }
                None => s.ticket_new.error = Some("Core did not return a ticket id.".into()),
            },
            Err(e) => s.ticket_new.error = Some(e.message),
        }
        s.model.bump();
    });
}

pub(crate) fn project_choices(s: &State) -> Vec<SelectOption> {
    let mut choices = vec![SelectOption::new(NO_PROJECT, "No project")];
    for p in s.model.ordered_projects() {
        choices.push(SelectOption::new(p.id.clone(), p.name.clone()));
    }
    if let Some(id) = s.ticket_new.project.as_deref() {
        if !choices.iter().any(|o| o.id() == id) {
            let name = s.model.projects.get(id).map(|p| p.name.clone()).unwrap_or_else(|| id.to_owned());
            choices.push(SelectOption::new(id.to_owned(), name));
        }
    }
    choices
}

fn project_select(s: &State, choices: &[SelectOption], current: &str) -> Select {
    Select::options("ticket-new-project", choices.to_vec())
        .label("Project")
        .current(Some(current))
        .appearance(SelectAppearance::Inline)
        .open_state(&s.ticket_new.project_select, |s: &mut State| &mut s.ticket_new.project_select)
        .on_choose(|s: &mut State, value: &str, _: &mut Tx| {
            s.ticket_new.project = if value == NO_PROJECT { None } else { Some(value.to_owned()) };
            if s.ticket_new.project.is_none() {
                s.ticket_new.worktree = false;
            }
            s.ticket_new.error = None;
            start_choice::ensure(s, &Slot::New);
            s.model.bump();
        })
}

const TITLE: rune::TextStyle = rune::TextStyle::new(18.0, 500.0).lh(25.0);
const GOAL: rune::TextStyle = rune::TextStyle::new(15.0, 400.0).lh(23.0);

/// A footer answer: both are one size and only the main one is filled.
fn answer(key: &'static str, label: &'static str, main: bool, enabled: bool, start: bool, t: &Tokens) -> El {
    let b = el().key(key).h(34.0).w(146.0).center().radius(m::RADIUS_CONTROL).border(1.0, if main { t.contrast } else { t.border_strong })
        .role("button").label(label).focusable(true).press_on_return().focus_ring(2.0, 2.0, t.accent).disabled(!enabled)
        .child(text(label).font(BASE_MED).color(if main { t.on_contrast } else { t.text }));
    let b = if main { b.fill(t.contrast).hover_fill(t.contrast.mix(t.canvas, 0.12)) } else { b.hover_fill(t.hover) };
    if enabled { b.on_press(move |s: &mut State| submit(s, start)) } else { b.opacity(0.45) }
}

fn worktree_checkbox(s: &State, t: &Tokens) -> El {
    let on = s.ticket_new.worktree;
    let boxed = el().size(16.0, 16.0).radius(3.0).border(1.5, if on { t.text } else { t.muted }).center();
    let boxed = if on { boxed.fill(t.text).child(text("✓").font(META).color(t.canvas)) } else { boxed };
    let mut row_ = row()
        .key("ticket-new-worktree")
        .h(28.0)
        .gap(9.0)
        .center_y()
        .role("checkbox")
        .label("Work in a new worktree")
        .checked(on)
        .disabled(s.ticket_new.busy)
        .child(boxed)
        .child(text("Work in a new worktree").font(BASE).color(t.text));
    if !s.ticket_new.busy {
        row_ = row_.on_press(|s: &mut State| {
            s.ticket_new.worktree = !s.ticket_new.worktree;
            s.model.bump();
        });
    }
    row_
}

/// The New ticket desktop dialog, drawn over any desktop view (a phone sheet will draw the same
/// form state itself).
pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    if !s.ticket_new.open {
        return;
    }
    // Both are typed straight on the panel; each says what it is for while it is empty.
    let fallback = goal_title(s);
    let title_input = rune::text_input(&s.ticket_new.title, TITLE)
        .label("Title")
        .color(t.text)
        .caret_color(t.text)
        .placeholder(if fallback.is_empty() { "Title".to_owned() } else { fallback }, t.muted)
        .max_len(TITLE_MAX)
        .on_edit(|s: &mut State| &mut s.ticket_new.title)
        .on_key_preview(|s: &mut State, ev: &KeyEvent, _| key(s, ev))
        .key("ticket-new-title")
        .w_full()
        .h(32.0);
    let mut goal_kit = k.clone();
    goal_kit.metrics.text_area = Some(rune_kit::TextAreaMetrics { style: GOAL, padding: 0.0 });
    let goal_display = crate::compose::ticket_goal_display(s);
    let goal_placeholder = if crate::compose::ticket_goal_listening(s) { "Listening…" } else { "What should be done?" };
    let goal_input = TextArea::new(&goal_display)
        .plain()
        .label("What should be done?")
        .placeholder(goal_placeholder)
        .auto_grow(5, 12)
        .return_inserts_newline(true)
        .on_edit(|s: &mut State| &mut s.ticket_new.goal)
        .on_key_preview(|s: &mut State, ev: &KeyEvent, _| key(s, ev))
        .build(&goal_kit)
        .key("ticket-new-goal")
        .w_full();

    let choices = project_choices(s);
    let current = s.ticket_new.project.clone().unwrap_or_else(|| NO_PROJECT.to_owned());
    let trigger = project_select(s, &choices, &current).build_trigger(k);

    let mut body = col().w_full().px(16.0).pt(2.0).pb(16.0).gap(8.0).child(title_input).child(goal_input);
    if let Some(error) = &s.ticket_new.error {
        body = body.child(text(error.clone()).font(BASE).color(t.error).wrap().key("ticket-new-error"));
    }

    let enabled = can_create(s);
    let has_project = s.ticket_new.project.is_some();
    let mut over = Vec::new();
    if has_project {
        // The chips' own inset keeps their words in line with the title.
        body = body.child(row().w_full().ml(-m::SPACE_2).child(start_choice::chips(s, &Slot::New, s.ticket_new.busy, k, t, &mut over)));
    }
    let mut actions = vec![answer("ticket-new-create", "Create", !has_project, enabled, false, t)];
    if has_project { actions.push(answer("ticket-new-create-start", "Create and start", true, enabled, true, t)); }
    let mic = crate::ui::dictation_mic_button(s, t, k, "ticket-new-mic", "Dictate the ticket", 32.0, 18.0, s.ticket_new.busy);
    actions.insert(0, mic);
    let left = if has_project { worktree_checkbox(s, t) } else { el().grow(1.0) };
    let footer = crate::dialog_footer::with_left(left, actions);

    Dialog::new("ticket-new", "New ticket")
        .open(true)
        .width(620.0)
        .fit()
        .header_actions([trigger])
        .close_disabled(s.ticket_new.busy)
        .on_close(close)
        .on_key(|s: &mut State, ev: &KeyEvent, _: &mut Tx| key(s, ev))
        .child(body)
        .footer(footer)
        .build(k, layer);

    // Built after the dialog so the listbox is layered above it.
    project_select(s, &choices, &current).build_overlay(k, layer);
    layer.append(&mut over);
}

/// `ticket.new`: open the New ticket dialog from any desktop/web view, or the phone's sheet.
pub fn command(s: &mut State, tx: &mut Tx) {
    if s.is_phone() {
        crate::phone::goto(s, crate::phone::Page::Board);
        s.phone.sheet.reset();
    }
    open(s, tx);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        State::new(app.handle())
    }

    #[test]
    fn the_fallback_title_is_the_goals_first_sentence_cut_at_80() {
        let mut s = state();
        s.ticket_new.title = TextEdit::new("  ");
        s.ticket_new.goal = TextEdit::new("First line of the goal\nSecond line");
        assert_eq!(title(&s), "First line of the goal");
        let long = "x".repeat(200);
        s.ticket_new.goal = TextEdit::new(format!("{long}\nsecond"));
        assert_eq!(title(&s).chars().count(), 80);
        assert!(can_create(&s));
        s.ticket_new.goal = TextEdit::new("   ");
        assert!(!can_create(&s));
    }

    #[test]
    fn the_fallback_title_ignores_the_voice_note_and_takes_the_first_sentence() {
        let mut s = state();
        s.ticket_new.goal = TextEdit::new("[ transcribed voice ]\nFix the search. Then make it fast");
        assert_eq!(title(&s), "Fix the search");
        s.ticket_new.goal = TextEdit::new("What should? More text.\nNext line");
        assert_eq!(title(&s), "What should?");
        s.ticket_new.goal = TextEdit::new("Do it! More");
        assert_eq!(title(&s), "Do it!");
        let spoken = format!("{} and more words after the limit", vec!["word"; 20].join(" "));
        s.ticket_new.goal = TextEdit::new(&spoken);
        let fallback = title(&s);
        assert!(fallback.chars().count() <= 80);
        assert!(fallback.split_whitespace().all(|w| w == "word"), "{fallback:?}");
        assert_eq!(fallback.split_whitespace().count(), 16);
    }

    #[test]
    fn creating_while_the_microphone_opens_cancels_it_and_none_opens_while_posting() {
        let mut s = state();
        s.ticket_new.open = true;
        s.ticket_new.goal = TextEdit::new("Typed");
        s.voice.dictation = crate::voice::DictationPhase::Requesting;
        submit(&mut s, false);
        assert!(s.ticket_new.busy);
        assert_eq!(s.voice.dictation, crate::voice::DictationPhase::Idle);
        crate::app::dictate(&mut s);
        assert_eq!(s.voice.dictation, crate::voice::DictationPhase::Idle, "the shortcut waits for the post");
    }

    #[test]
    fn the_title_falls_back_only_when_empty() {
        let mut s = state();
        s.ticket_new.title = TextEdit::new("Typed title");
        s.ticket_new.goal = TextEdit::new("Goal line\nmore");
        assert_eq!(title(&s), "Typed title");
    }
}
