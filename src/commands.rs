//! Commands from `nexus-interface `manifest.toml`` (the one source of truth the TUI shares): titles, `nsh` keys
//! (the GUI clients' column), `when` availability and the palette. `run` implements the ids Rune has;
//! commands this client cannot run never reach the palette or slash completion.

use std::sync::OnceLock;

use rune::{El, Key, KeyEvent, ScrollSpec, TextEdit, Transition, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit, ScrollBar, TextInput};
use serde_json::{Value, json};

use crate::app::{self, Centre, LeftTab, State};
use crate::net;
use crate::panes::fuzzy;
use crate::pickers::{self, Kind};
use crate::theme::Tokens;
use crate::ui::{BASE, META, MONO};

pub const MANIFEST: &str = nexus_interface::MANIFEST;

#[derive(Clone, Debug)]
pub struct Cmd {
    pub id: String,
    pub title: String,
    pub key: Option<String>,
    /// Further chords for the same command (`key_aliases.nsh`).
    pub aliases: Vec<String>,
    /// The TUI's Ctrl+X leader keys (`leader`).
    pub leader: Vec<String>,
    pub context: String,
    pub category: String,
    pub placement: Vec<String>,
    pub clients: String,
    pub status: Option<String>,
    pub when: Vec<String>,
    pub reason: Option<String>,
}

pub fn manifest() -> &'static Value {
    static M: OnceLock<Value> = OnceLock::new();
    M.get_or_init(|| toml::from_str::<Value>(MANIFEST).expect("nexus-interface `manifest.toml` parses"))
}

pub fn all() -> &'static [Cmd] {
    static C: OnceLock<Vec<Cmd>> = OnceLock::new();
    C.get_or_init(|| {
        manifest()["command"].as_array().into_iter().flatten().map(|c| {
            let st = |k: &str| c.get(k).and_then(Value::as_str).map(str::to_owned);
            let list = |k: &str| c[k].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
            Cmd {
                id: st("id").unwrap_or_default(),
                title: st("title").unwrap_or_default(),
                key: c.pointer("/keys/nsh").and_then(Value::as_str).map(str::to_owned),
                aliases: c.pointer("/key_aliases/nsh").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
                leader: list("leader"),
                context: st("key_context").unwrap_or_default(),
                category: st("category").unwrap_or_default(),
                placement: list("placement"),
                clients: st("clients").unwrap_or_else(|| "both".into()),
                status: st("status"),
                when: list("when"),
                reason: st("unavailable_reason"),
            }
        }).collect()
    })
}

pub fn by_id(id: &str) -> Option<&'static Cmd> { all().iter().find(|c| c.id == id) }

/// A `[strings]` text with `{name}` placeholders filled.
pub fn ui_text(key: &str, args: &[(&str, String)]) -> String {
    let mut s = manifest()["strings"].get(key).and_then(Value::as_str).unwrap_or(key).to_owned();
    for (k, v) in args { s = s.replace(&format!("{{{k}}}"), v); }
    s
}

/// A key as the GUI clients print it: `⌘⇧K`.
pub fn key_label(chord: &str) -> String {
    let mut out = String::new();
    for part in chord.split('+') {
        let named = match part {
            "cmd" => "⌘", "ctrl" => "⌃", "alt" => "⌥", "shift" => "⇧",
            "enter" => "↩", "esc" => "Esc", "tab" => "⇥", "space" => "Space", "up" => "↑", "down" => "↓",
            "left" => "←", "right" => "→", "backspace" => "⌫", "pageup" => "PgUp", "pagedown" => "PgDn",
            _ => "",
        };
        if named.is_empty() { out.push_str(&part.to_uppercase()); } else { out.push_str(named); }
    }
    out
}

/// Whether a key event is this manifest chord (`cmd+shift+k`, `alt+]`, `ctrl+r`).
pub fn chord_matches(chord: &str, ev: &KeyEvent) -> bool {
    let parts: Vec<&str> = chord.split('+').collect();
    let Some((key, mods)) = parts.split_last() else { return false };
    let want = |m: &str| mods.contains(&m);
    let m = ev.mods;
    if want("alt") != m.alt || want("shift") != m.shift { return false; }
    if want("ctrl") {
        // The web reports Ctrl as the primary modifier too (`cmd`), and off macOS so does Rune;
        // a chord that names Ctrl needs the Control key, not an absence of the primary one.
        if !m.ctrl { return false; }
    } else {
        if want("cmd") != m.cmd || (m.ctrl && !m.cmd) { return false; }
    }
    let name = match &ev.key {
        Key::Command(c) => c.to_string(),
        // The tilde is Shift+` (terminal.open's alias spells it that way).
        Key::Text(t) => if t == "~" { "`".to_owned() } else { t.to_lowercase() },
        Key::Enter => "enter".into(), Key::Escape => "esc".into(), Key::Tab => "tab".into(),
        Key::Up => "up".into(), Key::Down => "down".into(), Key::Left => "left".into(), Key::Right => "right".into(),
        Key::Backspace => "backspace".into(), Key::PageUp => "pageup".into(), Key::PageDown => "pagedown".into(),
        Key::Function(n) => format!("f{n}"),
        _ => return false,
    };
    // Shift+= types `+`; the manifest spells the shifted chord as its physical key (`cmd+shift+=`).
    let name = if name == "+" && *key == "=" { "=".to_owned() } else { name };
    name == *key || (*key == "space" && name == " ")
}

/// The TUI's Ctrl+X leader: a prefix, then a manifest `leader` key within three seconds.
pub const LEADER_PREFIX: &str = "ctrl+x";
pub const LEADER_SECS: f64 = 3.0;

/// The next key an armed leader takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaderAction {
    /// Run this command id and disarm.
    Run(&'static str),
    /// Esc or any other key: disarm and consume the key.
    Cancel,
}

/// What an armed leader does with `ev`, given the seconds left in its window. `None` when the
/// window has elapsed: the key is not the leader's and is handled normally.
pub fn leader_action(ev: &KeyEvent, remaining: f64) -> Option<LeaderAction> {
    if remaining <= 0.0 { return None; }
    if ev.key == Key::Escape { return Some(LeaderAction::Cancel); }
    if let Some(c) = all().iter().find(|c| c.leader.iter().any(|k| chord_matches(k, ev))) {
        return Some(LeaderAction::Run(&c.id));
    }
    Some(LeaderAction::Cancel)
}

/// The session the `session.*` commands act on. The phone's long-press sheet names its row without opening it.
fn subject(s: &State) -> Option<&str> {
    match &s.row_menu {
        Some(crate::row_menu::RowMenu { target: crate::row_menu::Target::Session(id), .. }) if s.is_phone() => Some(id),
        _ => s.model.selected(),
    }
}

/// The `when` terms Rune can tell; a term it cannot is taken as true (the command still checks).
fn term(s: &State, t: &str) -> bool {
    let m = &s.model;
    let ses = subject(s).and_then(|id| m.sessions.get(id));
    let busy = ses.is_some_and(|x| m.busy(&x.id));
    match t {
        "always" => true,
        "has_project" => s.project.is_some(),
        "has_session" => ses.is_some(),
        "has_turns" => m.view.as_ref().is_some_and(|v| v.messages.iter().any(|x| x.role == "user")),
        "session.busy" => busy,
        "dictation.recording" => s.voice.recording.is_some(),
        "session.idle" => ses.is_some() && !busy,
        "session.handoff_active" => ses.and_then(|x| x.user_handoff()).is_some(),
        "session.handoff_stopped" => ses.is_some_and(|x| !x.stopped_handoffs.is_empty()),
        "session.archived" => ses.is_some_and(|x| x.archived),
        "session.child" => ses.is_some_and(|x| x.parent_id.is_some()),
        "timeline.has_older" => m.view.as_ref().is_some_and(|v| v.more),
        "timeline.scrolled_up" => s.rail.get("timeline").is_some_and(|x| x.offset() + x.view_h < x.content_h - 0.5),
        "timeline.selection" => crate::quote_selection::has_selection(s),
        "composer.has_text" => !s.draft.text.trim().is_empty(),
        "composer.empty" => s.draft.text.trim().is_empty(),
        "has_waiting" => !m.approvals.is_empty() || !m.questions.is_empty(),
        "session.continued" => ses.is_some_and(|x| x.continued_from.is_some()),
        "session.linked_worktree" => app::linked_worktree(s),
        "waiting.approval" => ses.is_some_and(|x| m.approvals.values().any(|a| a.session_id == x.id)),
        "waiting.question" => ses.is_some_and(|x| m.questions.values().any(|q| m.in_tree(&q.session_id, &x.id))),
        "waiting.question_field" => crate::ask::field_focused(s),
        "connection.lost" => s.conn != crate::model::Conn::Live,
        "connection.no_daemon" => matches!(s.conn, crate::model::Conn::Offline(_)) && s.alerts.no_daemon,
        "core.stale" => s.alerts.stale,
        "alert.open" => s.alerts.detail.is_some() || !s.alerts.toasts.is_empty()
            || crate::alerts::banners(s).iter().any(|b| b.dismissible),
        "dialog.open" => s.confirm.is_some() || s.alerts.detail.is_some() || s.retry_detail.is_some(),
        "view.settings" => s.centre == Centre::Settings,
        "overlay.open" => s.palette.is_some() || s.quick_open.is_some() || s.switcher.is_some() || s.turn_picker.is_some() || s.picker.is_some() || s.inspector.is_some() || s.resources.open || s.image_edit.is_some() || s.context_detail.is_some() || s.text_detail.is_some() || s.subagent_done.is_some() || s.learn.is_some() || s.btw.is_some() || s.automations.open || s.scheduled.open,
        "project.current" | "project.passive" | "project.inactive" => !s.general && s.project.as_ref().and_then(|p| m.projects.get(p))
            .is_some_and(|p| p.status == t.trim_start_matches("project.")),
        "layout.tab_active" => s.layout.focused().active.is_some(),
        "layout.split_multiple" => s.layout.groups.len() > 1,
        "project.can_move_up" => !s.general && s.project.as_ref().is_some_and(|p| m.ordered_projects().first().is_some_and(|f| &f.id != p)),
        "project.can_move_down" => !s.general && s.project.as_ref().is_some_and(|p| m.ordered_projects().last().is_some_and(|f| &f.id != p)),
        "layout.has_left" => s.layout.has_neighbour(crate::layout::Dir::Left),
        "layout.has_right" => s.layout.has_neighbour(crate::layout::Dir::Right),
        "layout.has_up" => s.layout.has_neighbour(crate::layout::Dir::Up),
        "layout.has_down" => s.layout.has_neighbour(crate::layout::Dir::Down),
        "layout.group_1" => s.layout.reading_order().len() >= 1,
        "layout.group_2" => s.layout.reading_order().len() >= 2,
        "layout.group_3" => s.layout.reading_order().len() >= 3,
        "layout.group_4" => s.layout.reading_order().len() >= 4,
        "layout.can_join_right" => s.layout.has_neighbour(crate::layout::Dir::Right),
        "layout.can_join_down" => s.layout.has_neighbour(crate::layout::Dir::Down),
        "recorder.active" => s.recorder.phase.active(),
        "recorder.owner" => s.recorder.recording.is_some() && s.recorder.phase.active(),
        "recorder.modal" => s.recorder.open,
        "manager.voice" => crate::manager::voice_live(s) || s.manager_ui.voice_connecting,
        "manager.in_call" => s.manager_ui.call.is_some() || crate::manager::voice_live(s),
        "manager.speaking" => s.manager_ui.speaking,
        "manager.listening" => s.manager_ui.listening,
        "manager.card_focused" => s.manager_ui.card.is_some(),
        "manager.last_card" => s.manager_ui.last_card.is_some(),
        "focus.file" => crate::panes::selected_entry(s).is_some_and(|e| !e.dir) || crate::panes::host_selected(s).is_some_and(|e| !e.dir),
        "focus.file_entry" => crate::panes::selected_entry(s).is_some() || crate::panes::host_selected(s).is_some(),
        "has_extra_folder" => crate::panes::active_extra(s).is_some(),
        "panel.file" => crate::editor::active_file(s).is_some(),
        "editor.dirty" => crate::editor::active_file(s).is_some_and(|f| s.editor.bufs.get(&f.id()).is_some_and(|b| b.dirty())),
        "editor.markdown" => crate::editor::active_file(s).is_some_and(|f| crate::editor::is_markdown(&f.path)),
        "focus.git_file" => s.scm.selected.is_some(),
        "panel.diff" => crate::diff_view::active_key(s).is_some() || crate::editor::changes::active_source(s).is_some(),
        "panel.git_diff" => crate::diff_stage::active_view(s).is_some(),
        "terminal.open" => (s.general && !s.is_phone()) || crate::terminal::any_open(s),
        "terminal.selected" => crate::terminal::active_id(s).is_some(),
        "terminal.controlled" => crate::terminal::active_id(s).is_some_and(|id| s.terms.items.get(&id).is_some_and(|t| t.controlled)),
        "has_notifications" => s.alerts.unread() > 0,
        "focus.user_message" => s.row_focus.as_ref().is_some_and(|f| f.kind == crate::timeline_menu::FocusKind::UserMessage),
        "focus.assistant_block" => s.row_focus.as_ref().is_some_and(|f| f.kind == crate::timeline_menu::FocusKind::AssistantBlock),
        "focus.code_block" => s.row_focus.as_ref().is_some_and(|f| f.kind == crate::timeline_menu::FocusKind::CodeBlock),
        "focus.tool" => s.row_focus.as_ref().is_some_and(|f| f.kind == crate::timeline_menu::FocusKind::Tool),
        _ => true,
    }
}

/// `Ok` when the command can run now, else the reason the palette shows.
pub fn availability(s: &State, c: &Cmd) -> Result<(), String> {
    if matches!(s.conn, crate::model::Conn::Incompatible { .. }) {
        return Err("Incompatible Core: no requests are sent until it changes.".into());
    }
    if s.is_phone() && crate::phone::desktop_only(&c.id) && !(c.id == "voice.dictate" && s.ticket_new.open) { return Err(crate::phone::UNAVAILABLE.into()); }
    if c.id == "attention.open" && !s.model.has_attention { return Err("Needs a newer Core.".into()); }
    if subject(s).and_then(|id| s.model.sessions.get(id)).is_some_and(|x| x.kind == "chat")
        && matches!(c.id.as_str(),
            "session.send" | "composer.steer" | "composer.queue" | "composer.interrupt_send"
            | "session.continue" | "session.handoff" | "session.handoff_stop" | "session.handoff_remove"
            | "model.change" | "model.effort" | "model.effort_cycle" | "agent.change" | "agent.cycle"
            | "message.fork" | "tools.configure" | "skills.configure" | "mcp.configure")
    {
        return Err("Not available for WhatsApp chats.".into());
    }
    // Core's file/open only accepts loopback requests, so the browser build disables these up front
    // instead of offering a command that Core must refuse.
    if cfg!(target_arch = "wasm32") && matches!(c.id.as_str(), "files.open_system" | "files.open_location" | "file.open_external") {
        return Err("Open with the system only works from the machine Core runs on.".into());
    }
    match c.status.as_deref() {
        Some("blocked_core") => return Err(c.reason.clone().unwrap_or_else(|| "Not in Core yet.".into())),
        Some("deferred") => return Err(format!("Deferred: {}", c.reason.clone().unwrap_or_else(|| "not built yet".into()))),
        _ => {}
    }
    if !implemented(&c.id) { return Err("Not in the Rune client yet.".into()); }
    if c.id == "tools.copy_ripgrep" {
        if let Some(reason) = crate::settings::ripgrep_copy_reason(s) { return Err(reason); }
    }
    if matches!(c.id.as_str(), "diff.compare_with" | "diff.compare_head" | "diff.compare_ref") && !crate::compare::has_target(s) {
        return Err(c.reason.clone().unwrap_or_else(|| "Open a file first.".into()));
    }
    let ok = when_ok(&c.when, |w| term(s, w));
    if ok { Ok(()) } else { Err(c.reason.clone().unwrap_or_else(|| "Not available here.".into())) }
}

/// All `when` terms hold; a leading `!` negates one.
fn when_ok(when: &[String], mut term: impl FnMut(&str) -> bool) -> bool {
    when.iter().all(|w| match w.strip_prefix('!') { Some(t) => !term(t), None => term(w) })
}

const IMPLEMENTED: &[&str] = &[
    "palette.open", "files.quick_open", "app.settings", "app.theme", "app.help_keys", "app.reconnect", "app.reload_window",
    "view.zoom_in", "view.zoom_out", "view.zoom_reset",
    "app.sign_in", "app.sign_out",
    "sidebar.left.toggle", "sidebar.step_back", "sidebar.tab.sessions", "sidebar.tab.files", "sidebar.tab.git", "composer.focus",
    "composer.history_search",
    "composer.undo", "composer.redo",
    "session.new", "session.switch", "session.search", "session.tab_close", "layout.tab_close", "session.tab_next",
    "session.tab_prev", "session.rename", "session.archive", "session.unarchive", "session.delete", "session.copy_id",
    "session.interrupt", "session.continue", "session.handoff", "session.handoff_stop", "session.handoff_remove", "session.open_origin", "session.export",
    "session.worktree_info", "session.send", "composer.steer", "composer.queue", "composer.interrupt_send",
    "composer.newline", "composer.paste", "waiting.go_to", "timeline.quote_selection",
    "session.speak", "session.speak_stop", "model.change", "model.effort", "model.effort_cycle", "agent.change", "agent.cycle",
    "sessions.archived_filter", "sessions.scope_toggle", "sessions.automation_filter", "timeline.detail_cycle", "git.refresh", "git.history", "git.file_history", "project.status.current",
    "tools.configure", "tools.copy_ripgrep", "skills.configure", "mcp.configure", "skills.learn",
    "project.status.passive", "project.status.inactive", "project.move_up", "project.move_down", "search.start",
    "session.jump_latest", "copy.final_message", "copy.user_message", "copy.assistant_block", "copy.code_block",
    "copy.tool_input", "copy.tool_output", "copy.file_path", "overlay.close", "turn.prev", "turn.next", "turn.unfold_all", "turn.load_older",
    "file.open_editor", "file.open_external", "file.insert_mention", "files.open_system", "files.open_location",
    "files.new_file", "files.new_folder", "files.rename", "files.delete", "files.refresh", "files.toggle_ignored", "files.root_toggle",
    "files.duplicate", "copy.file_relative_path", "files.collapse_all", "files.open_terminal", "files.open_folder", "files.remove_folder",
    "layout.open_to_side",
    "session.resources", "session.subagents", "session.btw", "board.open", "ticket.new", "automations.open", "schedule.open", "scheduled.open",
    "turn.fold_all_but_last", "nav.back", "nav.root", "layout.split_right", "layout.split_down", "layout.group_close",
    "layout.join_right", "layout.join_down",
    "layout.focus_left", "layout.focus_right", "layout.focus_up", "layout.focus_down", "layout.move_left", "layout.move_right",
    "layout.move_up", "layout.move_down", "layout.group_menu", "sidebar.right.toggle", "notifications.open", "attention.open",
    "layout.focus_group_1", "layout.focus_group_2", "layout.focus_group_3", "layout.focus_group_4", "layout.zen",
    "notifications.mark_all_read", "app.start_daemon", "app.restart_core", "alert.dismiss", "alert.confirm", "alert.cancel", "manager.header", "manager.open_session", "manager.all_sessions", "manager.card_dismiss",
    "manager.audio_toggle", "manager.mute_toggle", "manager.talk", "manager.start", "manager.speech_stop", "manager.turn_cancel",
    "manager.stop", "manager.context",
    "manager.card_mic", "manager.reopen_card",
    "recorder.open", "recorder.start", "recorder.stop", "recorder.minimize", "recorder.copy_transcript", "recorder.back", "recorder.recent", "recorder.recover", "recorder.retry", "recorder.delete", "recorder.seek_back", "recorder.seek_forward", "recorder.toggle_playback", "app.quit", "app.usage", "voice.dictate",
    "voice.download_stt", "voice.remove_stt", "voice.download_tts", "voice.remove_tts", "voice.test_tts",
    "project.add", "project.remove", "project.overview", "project.open", "session.open", "terminal.open", "terminal.new", "terminal.rename", "terminal.close",
    "terminal.acquire", "terminal.release", "terminal.copy", "terminal.attach", "browser.download", "browser.clear", "git.commit", "git.commit_amend", "git.stage_all", "git.unstage_all", "git.sync", "git.stash", "git.stash_untracked", "git.output", "git.checkout_remote", "git.switch", "git.branch_create", "git.branch_delete", "git.branch_delete_force", "git.fetch", "git.pull", "git.push", "git.discard",
    "git.stage", "git.unstage", "git.open_diff", "git.stage_selection", "git.unstage_selection", "git.discard_selection", "diff.next_change", "diff.prev_change", "diff.toggle_style",
    "diff.compare_with", "diff.compare_head", "diff.compare_ref",
    #[cfg(target_os = "macos")]
    "file.open_local",
    "editor.save", "editor.save_all", "editor.find", "editor.replace", "editor.goto_line", "editor.find_in_files", "editor.preview", "editor.reload", "editor.close",
    "layout.tab_close_others", "layout.tab_close_right", "layout.tab_reopen", "layout.tab_mru_next", "layout.tab_mru_prev",
    "editor.next_occurrence", "editor.add_cursor_above", "editor.add_cursor_below", "editor.move_line_up", "editor.move_line_down",
    "editor.duplicate_line_up", "editor.duplicate_line_down", "editor.toggle_comment", "editor.toggle_word_wrap",
    "editor.toggle_whitespace", "editor.indent", "editor.outdent", "editor.settings",
    "git.toggle_blame",
    "app.open_inspector", "session.open_inspector", "tool.open_inspector", "inspector.toggle_panel", "app.onboarding", "onboarding.back",
    "inspector.view_timing", "inspector.view_conversation", "inspector.view_steps", "inspector.view_requests",
    "inspector.view_raw", "inspector.view_questions", "inspector.refresh", "inspector.live_toggle",
    "inspector.session_next", "inspector.session_prev", "inspector.search", "inspector.filter_kind",
    "inspector.filter_status", "inspector.filter_type", "inspector.filter_clear", "inspector.select_next",
    "inspector.select_prev", "inspector.expand", "inspector.load_full", "inspector.older", "inspector.newer",
    "inspector.copy", "inspector.cache_info", "inspector.zoom_in", "inspector.zoom_out", "inspector.pan_left",
    "inspector.pan_right", "inspector.fit", "sidebar.focus", "timeline.focus", "project.switch",
    "waiting.allow_once", "waiting.allow_session", "waiting.deny", "waiting.deny_note",
    "waiting.submit_answers", "waiting.next", "waiting.prev", "waiting.scroll_up", "waiting.scroll_down",
    "waiting.focus", "waiting.options", "tool.expand_toggle", "tool.raw_toggle", "tool.show_all_output", "turn.fold_toggle",
    "message.fork", "turn.go_to", "terminal.focus_list", "terminal.find",
];

pub fn implemented(id: &str) -> bool { IMPLEMENTED.contains(&id) }

/// A command that cannot run in this client at all (manifest status or not
/// implemented), as opposed to one only unavailable in the current state.
pub fn not_available(c: &Cmd) -> bool {
    matches!(c.status.as_deref(), Some("blocked_core" | "deferred")) || !implemented(&c.id)
}

/// The text a `copy.*` command takes from the focused timeline row (empty when nothing matches).
pub fn copy_for(focus: &crate::timeline_menu::Focus, id: &str) -> String {
    match id {
        "copy.tool_input" => focus.tool_input.clone(),
        "copy.tool_output" => focus.tool_output.clone(),
        "copy.user_message" | "copy.assistant_block" | "copy.code_block" => focus.copy.clone(),
        _ => String::new(),
    }
}

/// The first timeline row a scrolled-up reader can read below the pinned prompt, to hold while the
/// detail level changes: Rune's own anchor may be a tool row that the change removes. Groups change
/// height themselves; a reader at the bottom keeps following.
fn passage_to_hold(elements: &[rune::ElementInfo]) -> Option<String> {
    let timeline = elements.iter().find(|e| e.key.as_deref() == Some("timeline"))?.rect;
    let content = elements.iter().find(|e| e.key.as_deref().is_some_and(|k| k.starts_with("timeline-content:")))?;
    if content.rect[1] + content.rect[3] <= timeline[1] + timeline[3] + 1.0 { return None; }
    elements.iter().find(|e| {
        let Some((parent, key)) = e.path.rsplit_once('/') else { return false };
        e.path.starts_with(&content.path) && parent.rsplit('/').next().is_some_and(|p| p.starts_with("section:"))
            && !key.starts_with("group:") && !key.starts_with("sticky:")
            && e.rect[1] + e.rect[3] > timeline[1] + 28.0 && e.rect[1] < timeline[1] + timeline[3]
    }).and_then(|e| e.key.clone())
}

/// Run a command by id; an unavailable one only says why.
pub fn run(s: &mut State, id: &str, tx: &mut Tx) {
    if let Some(c) = by_id(id) {
        if let Err(why) = availability(s, c) {
            // Nothing unread is already the wanted result; a notice here would itself become an unread notification.
            if id == "notifications.mark_all_read" { return; }
            if id != "timeline.quote_selection" || crate::quote_selection::has_selection(s) {
                s.notice = Some(format!("{}: {why}", c.title));
            }
            return;
        }
    }
    let sel = subject(s).map(str::to_owned);
    if s.is_phone() {
        // The phone has pages, not panes: Settings, the Manager and Back are its tabs and its back control.
        match id {
            "app.settings" | "app.theme" => { crate::phone::goto(s, crate::phone::Page::Settings); return; }
            "manager.header" => { crate::phone::goto(s, crate::phone::Page::Manager); return; }
            "nav.back" | "nav.root" => { crate::phone::back(s); return; }
            _ => {}
        }
    }
    match id {
        "palette.open" => open_palette(s, tx),
        "timeline.quote_selection" => crate::quote_selection::quote(s, tx),
        "files.quick_open" => crate::quick_open::open(s, tx),
        "app.settings" | "app.theme" => app::toggle_settings(s, None),
        "app.sign_in" | "app.sign_out" => {
            s.settings_search = TextEdit::new("");
            s.settings_select = None;
            app::toggle_settings(s, Some("providers"));
        }
        "app.help_keys" => app::toggle_settings(s, Some("keybindings")),
        "app.reconnect" | "app.reload_window" => s.resync.store(true, std::sync::atomic::Ordering::SeqCst),
        "view.zoom_in" => s.zoom = crate::zoom::step(s.zoom, 1),
        "view.zoom_out" => s.zoom = crate::zoom::step(s.zoom, -1),
        "view.zoom_reset" => s.zoom = crate::zoom::reset(),
        "app.start_daemon" => crate::alerts::start_daemon(s),
        "app.restart_core" => crate::alerts::restart_core(s),
        "alert.dismiss" => crate::alerts::dismiss_top(s),
        "alert.confirm" => {
            if s.confirm.is_some() { confirm_current(s, tx); }
            else if let Some(a) = s.alerts.detail.clone() {
                if let Some(id) = a.session.filter(|id| s.model.sessions.contains_key(id)) {
                    s.alerts.detail = None;
                    app::open_session(s, id);
                }
            }
        }
        "alert.cancel" => {
            if !s.confirm.as_ref().is_some_and(|c| c.busy) { s.confirm = None; }
            s.alerts.detail = None; s.retry_detail = None;
        }
        "sidebar.left.toggle" => s.left_open = !s.left_open,
        "sidebar.focus" => { s.left_open = true; tx.focus("list", true); }
        "sidebar.step_back" => { s.left_open = true; app::show_left(s, LeftTab::Sessions); s.rail_hover.dismiss(); tx.focus("list", true); }
        "timeline.focus" => tx.focus("timeline", true),
        "project.switch" => crate::projects_overview::open(s),
        "sidebar.tab.sessions" => app::show_left(s, LeftTab::Sessions),
        "sidebar.tab.files" => app::show_left(s, LeftTab::Files),
        "sidebar.tab.git" => app::show_left(s, LeftTab::Git),
        "composer.focus" => tx.focus("composer", true),
        "composer.history_search" => crate::compose::open_history(s, tx),
        "composer.undo" => { s.draft.undo(); s.model.bump(); }
        "composer.redo" => { s.draft.redo(); s.model.bump(); }
        "session.new" => app::start_new(s, tx),
        "session.switch" | "session.search" => crate::panes::open_switcher(s, tx),
        "session.open" => if let Some(id) = s.focused_session_row.clone().or_else(|| s.model.selected().map(str::to_owned)) {
            app::open_session(s, id);
        },
        "project.open" => if let Some(id) = s.focused_rail_project.clone().or_else(|| if s.general { None } else { s.project.clone() }) {
            if id == crate::ui::GENERAL_RAIL { app::show_general(s); } else { app::press_project(s, id); }
        },
        "session.tab_close" | "layout.tab_close" => {
            let g = s.layout.focus_id();
            if let Some(t) = s.layout.focused().active { crate::layout::close(s, g, t); }
        }
        "session.tab_next" | "session.tab_prev" => {
            let g = s.layout.focus_id();
            let n = s.layout.focused().tabs.len();
            if n > 0 {
                let at = s.layout.focused().active.unwrap_or(0);
                let next = if id == "session.tab_next" { (at + 1) % n } else { (at + n - 1) % n };
                crate::layout::activate(s, g, next);
            }
        }
        "editor.save" => {
            if let Some(f) = crate::editor::active_file(s) { crate::editor::save(s, &f.id()); }
            else if let Some(id) = crate::diff_edit::active_buffer_id(s) { crate::editor::save(s, &id); }
        }
        "editor.save_all" => crate::editor::tabs::save_all(s),
        "layout.tab_close_others" => { let g = s.layout.focus_id(); if let Some(t) = s.layout.focused().active { crate::editor::tabs::close_others(s, g, t); } }
        "layout.tab_close_right" => { let g = s.layout.focus_id(); if let Some(t) = s.layout.focused().active { crate::editor::tabs::close_right(s, g, t); } }
        "layout.tab_reopen" => crate::editor::tabs::reopen_closed(s),
        "layout.tab_mru_next" | "layout.tab_mru_prev" => {
            crate::editor::tabs::mru_switch(s, id == "layout.tab_mru_next");
            tx.instant();
        }
        "editor.find" => crate::editor::open_find(s, tx),
        "editor.replace" => crate::editor::open_replace(s, tx),
        "editor.goto_line" => crate::editor::navigation::open(s, tx),
        "editor.find_in_files" => crate::find_files::open(s, tx),
        #[cfg(target_os = "macos")]
        "file.open_local" => crate::local_file::pick(s, tx),
        "editor.reload" => if let Some(f) = crate::editor::active_file(s) { crate::editor::reload(s, &f.id()) },
        "editor.preview" => if let Some(f) = crate::editor::active_file(s) { s.toggle(&format!("source:{}", f.id())); s.editor.find = None; },
        "editor.close" => { let g = s.layout.focus_id(); if let Some(t) = s.layout.focused().active { crate::layout::close(s, g, t); } }
        "editor.next_occurrence" => crate::editor::next_occurrence(s),
        "editor.add_cursor_above" => crate::editor::add_caret_vertical(s, false),
        "editor.add_cursor_below" => crate::editor::add_caret_vertical(s, true),
        "editor.move_line_up" => crate::editor::move_line(s, true),
        "editor.move_line_down" => crate::editor::move_line(s, false),
        "editor.duplicate_line_up" => crate::editor::duplicate_line(s, true),
        "editor.duplicate_line_down" => crate::editor::duplicate_line(s, false),
        "editor.toggle_comment" => crate::editor::toggle_comment(s),
        "editor.toggle_word_wrap" => crate::editor::toggle_wrap(s),
        "git.toggle_blame" => crate::editor::blame::toggle(s),
        "editor.toggle_whitespace" => crate::editor::toggle_whitespace(s),
        "editor.indent" => crate::editor::indent_selection(s, false),
        "editor.outdent" => crate::editor::indent_selection(s, true),
        "editor.settings" => crate::editor::toggle_settings(s),
        "file.open_editor" => crate::panes::open_editor(s),
        "file.open_external" => crate::panes::open_external(s, tx),
        "file.insert_mention" => crate::panes::insert_mention(s, tx),
        "copy.file_path" => crate::panes::copy_path(s, tx),
        "files.open_system" => crate::panes::open_system(s),
        "files.open_location" => crate::panes::reveal_selected(s),
        "files.new_file" => crate::panes::begin_inline(s, "create_file", tx),
        "files.new_folder" => crate::panes::begin_inline(s, "create_dir", tx),
        "files.rename" => crate::panes::begin_inline(s, "rename", tx),
        "files.delete" => crate::panes::ask_delete(s),
        "files.duplicate" => crate::panes::duplicate_selected(s),
        "copy.file_relative_path" => crate::panes::copy_relative_path(s, tx),
        "files.collapse_all" => crate::panes::collapse_all(s),
        "files.open_terminal" => crate::panes::open_terminal(s, tx),
        "files.open_folder" => crate::panes::open_folder_command(s, tx),
        "files.remove_folder" => crate::panes::remove_folder(s),
        "files.refresh" => crate::panes::reload(s),
        "files.toggle_ignored" => crate::panes::toggle_ignored(s),
        "files.root_toggle" => crate::panes::toggle_root(s),
        "layout.open_to_side" => crate::panes::open_to_side(s),
        "terminal.open" => if s.general && !s.is_phone() {
            crate::layout::open(s, crate::layout::Tab::Terminal(crate::ui::GENERAL_RAIL.to_owned()));
        } else { crate::terminal::open(s, tx) },
        "terminal.new" => if s.general && !s.is_phone() {
            crate::layout::open(s, crate::layout::Tab::Terminal(crate::ui::GENERAL_RAIL.to_owned()));
        } else { crate::terminal::new_tab(s, tx) },
        "terminal.rename" => if let Some(t) = crate::terminal::active_id(s) { crate::terminal::begin_rename(s, &t, tx) },
        "terminal.close" => if let Some(t) = crate::terminal::active_id(s) { crate::terminal::request_close(s, &t) },
        "terminal.acquire" | "terminal.release" => if let Some(t) = crate::terminal::active_id(s) { crate::terminal::control(s, &t, id == "terminal.acquire") },
        "terminal.copy" => if let Some(t) = crate::terminal::active_id(s).and_then(|t| s.terms.items.get(&t).map(|x| crate::terminal::plain(&x.screen))) { tx.copy(t) },
        "terminal.attach" => if let Some(t) = crate::terminal::active_id(s) { crate::terminal::attach_selection(s, &t) },
        "terminal.focus_list" => if let Some(t) = crate::terminal::active_id(s) { tx.focus(format!("t:{t}"), false) },
        "terminal.find" => if let Some(t) = crate::terminal::active_id(s) { crate::terminal::open_find(s, &t, tx) },
        "browser.download" => crate::settings::ask_browser_download(s),
        "browser.clear" => crate::settings::ask_browser_clear(s),
        "waiting.allow_once" | "waiting.allow_session" | "waiting.deny" | "waiting.deny_note"
        | "waiting.submit_answers" | "waiting.next" | "waiting.prev" | "waiting.scroll_up"
        | "waiting.scroll_down" | "waiting.focus" | "waiting.options" => waiting_command(s, id, tx),
        "tool.expand_toggle" | "tool.raw_toggle" | "tool.show_all_output" => tool_command(s, id, tx),
        "turn.go_to" => open_turn_picker(s, tx),
        "turn.fold_toggle" => if let (Some(sid), Some(key)) = (sel.as_ref(), sel.as_ref().and_then(|x| s.fold_cursor.get(x)).cloned()) {
            if !s.folded.remove(&key) { s.folded.insert(key); }
            let _ = sid;
            s.ui_version += 1;
        },
        "layout.split_right" => crate::layout::split(s, false),
        "layout.split_down" => crate::layout::split(s, true),
        "layout.join_right" => crate::layout::join(s, crate::layout::Dir::Right),
        "layout.join_down" => crate::layout::join(s, crate::layout::Dir::Down),
        "layout.group_close" => crate::layout::close_group(s),
        "layout.focus_left" => crate::layout::focus_dir(s, crate::layout::Dir::Left),
        "layout.focus_right" => crate::layout::focus_dir(s, crate::layout::Dir::Right),
        "layout.focus_up" => crate::layout::focus_dir(s, crate::layout::Dir::Up),
        "layout.focus_down" => crate::layout::focus_dir(s, crate::layout::Dir::Down),
        "layout.focus_group_1" => { crate::layout::focus_number(s, 1); }
        "layout.focus_group_2" => { crate::layout::focus_number(s, 2); }
        "layout.focus_group_3" => { crate::layout::focus_number(s, 3); }
        "layout.focus_group_4" => { crate::layout::focus_number(s, 4); }
        "layout.move_left" => crate::layout::move_dir(s, crate::layout::Dir::Left),
        "layout.move_right" => crate::layout::move_dir(s, crate::layout::Dir::Right),
        "layout.move_up" => crate::layout::move_dir(s, crate::layout::Dir::Up),
        "layout.move_down" => crate::layout::move_dir(s, crate::layout::Dir::Down),
        "layout.group_menu" => s.group_menu = Some(s.layout.focus_id()),
        "layout.zen" => crate::app::toggle_zen(s),
        "sidebar.right.toggle" => app::set_details_open(s, !s.right_open),
        "inspector.toggle_panel" => app::toggle_inspector_panel(s),
        "notifications.open" => s.notifications_open = !s.notifications_open,
        "attention.open" => crate::needs::open(s, tx),
        "notifications.mark_all_read" => {
            s.alerts.mark_all_read();
            s.model.bump();
        }
        "manager.header" | "manager.open_session" | "manager.all_sessions" | "manager.card_dismiss" | "manager.reopen_card" | "manager.card_mic" | "manager.context" => { crate::manager::command(s, id, tx); }
        "manager.audio_toggle" => crate::manager::toggle_audio(s),
        "manager.mute_toggle" => crate::manager::toggle_mute(s),
        "manager.talk" => crate::manager::talk(s),
        "manager.start" => crate::manager::start(s),
        "manager.stop" => crate::manager::stop_call(s),
        "manager.speech_stop" => crate::manager::stop_speech(s),
        "manager.turn_cancel" => crate::manager::cancel_turn(s),
        "recorder.open" | "recorder.start" | "recorder.stop" | "recorder.minimize" | "recorder.copy_transcript" | "recorder.back" | "recorder.recent" | "recorder.recover" | "recorder.retry" | "recorder.delete" | "recorder.seek_back" | "recorder.seek_forward" | "recorder.toggle_playback" => { crate::recorder::command(s, id, tx); }
        "app.quit" => crate::recorder_ui::quit(s, tx),
        "session.rename" => if let Some(id) = sel {
            let title = s.model.sessions.get(&id).map(|x| x.title.clone()).unwrap_or_default();
            s.rename = Some((id, TextEdit::new(title)));
            tx.focus("rename-input", false);
        },
        "session.archive" => if let Some(ses) = sel {
            let root = s.model.root_of(&ses).to_owned();
            net::send(&s.handle, "POST", format!("/api/session/{root}/archive"), Some(json!({})), report);
        },
        "session.unarchive" => if let Some(ses) = sel {
            ask_resume(s, ConfirmRun::Unarchive(s.model.root_of(&ses).to_owned()), tx);
        },
        "session.delete" => if let Some(id) = sel {
            let title = s.model.sessions.get(&id).map(|x| x.title.clone()).unwrap_or_default();
            s.confirm = Some(Confirm::new("Delete session", format!("Delete “{title}” and its sub agents? This cannot be undone."),
                "Delete", ConfirmRun::DeleteSession(id)));
        },
        "session.copy_id" => if let Some(id) = sel { tx.copy(id) },
        "session.resources" => crate::resources::open(s, crate::resources::Kind::All),
        "session.subagents" => if s.phone_layout.get() {
            crate::resources::open(s, crate::resources::Kind::Subagents);
        } else {
            crate::resources::open_chip(s, crate::resources::Kind::Subagents);
        },
        "session.btw" => s.notice = Some("Usage: /btw your question".into()),
        "board.open" => {
            crate::board::open(s);
            tx.focus_when_shown("board-list", true);
        }
        "ticket.new" => crate::ticket_new::command(s, tx),
        "automations.open" => crate::automations::open(s),
        "schedule.open" => crate::schedule::open(s, tx),
        "scheduled.open" => crate::scheduled::open(s),
        "session.interrupt" => app::interrupt(s),
        "session.handoff_stop" => if let Some(id) = sel.clone() {
            let h = s.model.sessions.get(&id).and_then(|ses| ses.user_handoff())
                .map(|h| (h.id.clone(), h.stopping));
            if let Some((hid, _)) = h.filter(|(_, stopping)| !*stopping) {
                app::stop_handoff(s, id, hid);
            }
        },
        "session.handoff_remove" => if let Some(id) = sel.clone() {
            let hid = s.model.sessions.get(&id).and_then(|ses| ses.stopped_handoffs.last()).map(|h| h.id.clone());
            if let Some(hid) = hid { app::remove_handoff(s, id, hid); }
        },
        "session.speak" => if let Some(id) = sel.clone() { crate::voice::speak_answer(s, &id) },
        "session.speak_stop" => crate::voice::stop_speaking(s),
        "voice.test_tts" => if s.voice.speaking { crate::voice::stop_speaking(s) } else { crate::voice::speak_request(s, json!({"preview": true})) },
        "session.continue" => crate::alerts::continue_session(s, tx.clock()),
        "session.handoff" => if let Some(id) = sel {
            net::send_detailed(&s.handle, "POST", format!("/api/session/{id}/handoff"), Some(json!({})), |s: &mut State, r, _| match r {
                Ok(v) => match v["to"].as_str().filter(|t| !t.is_empty()) {
                    Some(to) => app::open_session(s, to.to_owned()),
                    None => s.notice = Some("Core did not name the continued session".into()),
                },
                // Stopping the compaction is not a hand-off failure: the timeline entry already says so.
                Err(e) if e.code.as_deref() == Some("handoff_stopped") => {}
                Err(e) => s.notice = Some(format!("Hand-off failed: {}", e.message)),
            });
        },
        "session.open_origin" => if let Some(origin) = sel.as_ref()
            .and_then(|id| s.model.sessions.get(id)).and_then(|x| x.continued_from.clone())
        {
            if s.model.sessions.contains_key(&origin) { app::open_session(s, origin); }
            else { s.notice = Some("That session is no longer in the list (deleted or archived)".into()); }
        },
        "session.export" => if let Some(id) = sel {
            match export_url(&id) {
                Some(url) => if let Err(e) = tx.open_url(&url) { s.notice = Some(format!("Could not open the export: {e}")); },
                None => s.notice = Some(format!("Export is served at /api/session/{id}/export on the host.")),
            }
        },
        "session.worktree_info" => app::open_worktree_info(s),
        "waiting.go_to" => if let Some(id) = other_waits(s).first().cloned() { app::open_session(s, id); },
        "session.send" => crate::compose::send(s, "send", tx),
        "composer.steer" => crate::compose::send(s, "steer", tx),
        "composer.queue" => crate::compose::send(s, "queue", tx),
        "composer.interrupt_send" => crate::compose::send(s, "interrupt", tx),
        "composer.newline" => s.draft.insert("\n"),
        "composer.paste" => tx.read_clipboard(|s: &mut State, c: &rune::ClipboardContent, tx: &mut Tx| {
            if !crate::compose::on_paste(s, c, tx) {
                let text = c.text().to_owned();
                if !text.is_empty() { s.draft.insert(&text); }
            }
        }),
        "model.change" => pickers::open(s, Kind::Model, tx),
        "model.effort" => pickers::open(s, Kind::Effort, tx),
        "model.effort_cycle" => pickers::cycle_effort(s),
        "agent.change" => pickers::open(s, Kind::Agent, tx),
        "agent.cycle" => pickers::cycle_agent(s),
        "tools.configure" => crate::context_detail::open(s, crate::inventory::Kind::Tool, None),
        "tools.copy_ripgrep" => crate::settings::copy_ripgrep_install(s, tx),
        "skills.configure" => crate::context_detail::open(s, crate::inventory::Kind::Skill, None),
        "mcp.configure" => crate::context_detail::open(s, crate::inventory::Kind::Mcp, None),
        "skills.learn" => crate::learn::command(s),
        "sessions.archived_filter" => { s.show_archived = !s.show_archived; s.model.bump(); }
        "sessions.scope_toggle" => { s.phone.all_projects = !s.phone.all_projects; s.model.bump(); }
        "sessions.automation_filter" => { s.show_automation_runs = !s.show_automation_runs; s.model.bump(); }
        // The last frame's rows are read first, to pick the one to hold.
        "timeline.detail_cycle" => tx.read_elements(|s: &mut State, elements, tx| {
            // Forgetting the groups' open state skips their ease: Rune keeps a row only through
            // its first commit, and each frame of the ease would anchor elsewhere.
            if let Some(key) = passage_to_hold(elements) { tx.keep_on_screen(key); s.groups = Default::default(); }
            let next = match s.detail.as_str() { "low" => "medium", "medium" => "high", _ => "low" };
            app::set_config(s, "ui.detail", json!(next));
            s.detail = next.into();
            s.toggled.clear();
            s.ui_version += 1;
        }),
        "git.refresh" => crate::scm::load(s),
        "git.history" | "git.file_history" => crate::git_history::command(s, id),
        "git.commit" | "git.commit_amend" | "git.stage_all" | "git.unstage_all" | "git.sync" | "git.stash" | "git.stash_untracked" | "git.output" | "git.checkout_remote" | "git.switch" | "git.branch_create" | "git.branch_delete" | "git.branch_delete_force" | "git.fetch" | "git.pull" | "git.push" | "git.discard" => crate::git_actions::command(s, id, tx),
        "git.stage" | "git.unstage" => if let Some(path) = s.scm.selected.clone() {
            crate::scm::git_action(s, if id == "git.stage" { "stage" } else { "unstage" }, path);
        },
        "git.open_diff" => if let Some(path) = s.scm.selected.clone() {
            crate::layout::open(s, crate::layout::Tab::Diff(path, s.scm.worktree.clone()));
        },
        "git.stage_selection" | "git.unstage_selection" | "git.discard_selection" => {
            let op = match id { "git.stage_selection" => "stage", "git.unstage_selection" => "unstage", _ => "discard" };
            crate::diff_stage::command(s, op, tx);
        },
        "diff.next_change" | "diff.prev_change" => {
            let forward = id == "diff.next_change";
            if crate::diff_view::active_key(s).is_some() {
                crate::diff_view::step_change(s, tx, forward);
            } else if let Some(file_id) = crate::editor::changes::active_source(s) {
                crate::editor::changes::step(s, &file_id, forward, tx);
            }
        }
        "diff.toggle_style" => crate::diff_view::toggle_style(s),
        "diff.compare_with" | "diff.compare_head" | "diff.compare_ref" => crate::compare::command(s, id, tx),
        "project.status.current" | "project.status.passive" | "project.status.inactive" => if let Some(p) = s.project.clone().filter(|_| !s.general) {
            let status = id.rsplit('.').next().unwrap_or("current");
            net::send(&s.handle, "PATCH", format!("/api/project/{p}"), Some(json!({"status": status})), report);
        },
        "project.move_up" | "project.move_down" => if let Some(p) = s.project.clone().filter(|_| !s.general) {
            let ids: Vec<String> = s.model.ordered_projects().iter().map(|x| x.id.clone()).collect();
            if let Some(i) = ids.iter().position(|x| *x == p) {
                let body = if id == "project.move_up" { i.checked_sub(1).map(|j| json!({"before": ids[j]})) } else { ids.get(i + 1).map(|n| json!({"after": n})) };
                if let Some(body) = body { net::send(&s.handle, "POST", format!("/api/project/{p}/move"), Some(body), report); }
            }
        },
        "search.start" => net::send(&s.handle, "POST", "/api/services/search/start", Some(json!({})), report),
        "app.open_inspector" | "session.open_inspector" => crate::inspector::open(s, sel, tx),
        "tool.open_inspector" => match s.row_focus.as_ref().and_then(|f| f.tool_id.clone()) {
            Some(call) => if let Some(sid) = sel { let row = format!("{sid}:tool:{call}"); crate::inspector::open_at(s, sid, row, tx) },
            None => crate::inspector::open(s, sel, tx),
        },
        "app.onboarding" | "onboarding.back" => { crate::onboarding::command(s, id, tx); }
        "app.usage" => app::load_usage(s),
        "voice.dictate" => {
            let starting = s.voice.recording.is_none() && s.voice.dictation == crate::voice::DictationPhase::Idle && !s.voice.busy;
            app::dictate(s);
            if starting { tx.focus(crate::compose::current_dictation_focus(s), true); }
        }
        "voice.download_stt" => crate::voice::ask_download(s, "stt"),
        "voice.remove_stt" => crate::voice::ask_remove(s, "stt"),
        "voice.download_tts" => crate::voice::ask_download(s, "tts"),
        "voice.remove_tts" => crate::voice::ask_remove(s, "tts"),
        "project.add" => add_project(s),
        "project.overview" => crate::projects_overview::open(s),
        "project.remove" => if let Some(p) = s.project.clone().filter(|_| !s.general) {
            let name = s.model.projects.get(&p).map(|x| x.name.clone()).unwrap_or_default();
            s.confirm = Some(Confirm::new("Remove project", format!("Remove “{name}” from Nexus? Its sessions stay on disk; the folder is not deleted."),
                "Remove", ConfirmRun::RemoveProject(p)));
        },
        "session.jump_latest" => tx.scroll_to_bottom("timeline"),
        "turn.prev" | "turn.next" => if let Some(sid) = sel {
            crate::timeline_rail::step_turn(s, &sid, if id == "turn.next" { 1 } else { -1 }, tx);
        },
        "copy.final_message" => {
            let text = s.model.view.as_ref().and_then(|v| v.messages.iter().rev().find(|m| m.role == "assistant").and_then(|m| {
                m.parts.iter().rev().find_map(|p| match p { crate::model::Part::Text { text, .. } if !text.trim().is_empty() => Some(text.clone()), _ => None })
            }));
            if let Some(t) = text { tx.copy(t); }
        }
        "copy.user_message" | "copy.assistant_block" | "copy.code_block" | "copy.tool_input" | "copy.tool_output" => {
            let focus = s.row_focus.clone().unwrap_or_default();
            let text = copy_for(&focus, id);
            if text.trim().is_empty() { s.notice = Some("Nothing to copy here".into()); }
            else { tx.copy(text); }
        }
        "message.fork" => {
            if let Some((session, message)) = s.row_focus.as_ref().and_then(|f| f.fork.clone()) {
                let preview = s.row_focus.as_ref().map(|f| crate::fmt::first_line(&f.copy).chars().take(80).collect::<String>()).unwrap_or_default();
                ask_fork_message(s, session, message, preview);
            }
        }
        "overlay.close" => {
            if s.btw.is_some() { crate::btw::close(s); }
            else if s.automations.open { crate::automations::close(s); }
            else if s.scheduled.open { crate::scheduled::close(s); }
            else if s.quick_open.is_some() { crate::quick_open::close(s, tx); }
            else { s.palette = None; s.switcher = None; crate::pickers::dismiss(s, tx); }
        }
        "turn.unfold_all" => { s.folded.clear(); s.ui_version += 1; }
        "turn.load_older" => app::load_older(s),
        "turn.fold_all_but_last" => {
            let n = s.model.view.as_ref().map_or(0, |v| v.messages.iter().filter(|m| m.role == "user" && m.delivery.as_deref() != Some("steer")).count());
            s.folded = (0..n.saturating_sub(1)).map(|i| format!("turn:{i}")).collect();
            s.ui_version += 1;
        }
        "nav.back" | "nav.root" => if let Some(cur) = sel {
            let target = if id == "nav.root" { Some(s.model.root_of(&cur).to_owned()) } else { s.model.sessions.get(&cur).and_then(|x| x.parent_id.clone()) };
            if let Some(t) = target.filter(|t| *t != cur) { app::open_session(s, t); }
        },
        _ if id.starts_with("inspector.") => { crate::inspector::command(s, id, tx); }
        _ => s.notice = Some(format!("{id}: not in the Rune client yet")),
    }
}

fn report(s: &mut State, r: Result<Value, String>, _: &mut Tx) {
    if let Err(e) = r { s.notice = Some(e); }
}

/// Ask Core to open its native folder picker (the client may be on another machine), then add the
/// chosen folder. A picker that is unavailable or already open, or that fails, falls back to the
/// typed-path dialog with the error; a cancel does nothing.
fn add_project(s: &mut State) {
    let directory = s.project.as_ref().and_then(|id| s.model.projects.get(id)).map(|p| p.path.as_str()).and_then(parent_directory);
    net::send(&s.handle, "POST", "/api/project/pick", Some(json!({"directory": directory})), |s: &mut State, r, tx| match r {
        Ok(v) => match v.get("path") {
            Some(Value::String(path)) => add_project_path(s, path),
            None | Some(Value::Null) => {}
            Some(other) => open_project_add_prompt(s, Some(format!("The picker answered with a path that is not a string: {other}")), tx),
        },
        Err(e) => open_project_add_prompt(s, Some(e), tx),
    });
}

fn add_project_path(s: &mut State, path: &str) {
    let path = path.to_owned();
    net::send(&s.handle, "POST", "/api/project", Some(json!({"path": path})), |s: &mut State, r, _| {
        if let Err(e) = r { s.notice = Some(format!("Could not add project: {e}")); }
    });
}

/// The typed-path fallback, prefilled with the current project's parent directory.
fn open_project_add_prompt(s: &mut State, error: Option<String>, tx: &mut Tx) {
    let parent = s.project.as_ref().and_then(|id| s.model.projects.get(id)).map(|p| p.path.as_str()).and_then(parent_directory);
    let prefill = parent.map(|p| if p.ends_with('/') { p.to_owned() } else { format!("{p}/") }).unwrap_or_default();
    s.project_add = Some((error.unwrap_or_default(), TextEdit::new(prefill)));
    s.model.bump();
    tx.focus("project-add-input", false);
}

/// The directory holding `path` (the picker's starting point); `/foo` is in `/`, a bare name in none.
fn parent_directory(path: &str) -> Option<&str> {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() { return (!path.is_empty()).then_some("/"); }
    match trimmed.rfind(['/', '\\']) {
        Some(0) => Some("/"),
        Some(i) => Some(&trimmed[..i]),
        None => None,
    }
}

/// `session.export`'s Markdown transcript URL, on the Core this client is talking to.
fn export_url(id: &str) -> Option<String> {
    net::current_core_url().map(|base| export_url_at(&base, id))
}

fn export_url_at(base: &str, id: &str) -> String {
    format!("{}/api/session/{id}/export?format=markdown&scope=session", base.trim_end_matches('/'))
}

/// The manifest command bound to a key in one `key_context` (its `nsh` key or aliases).
pub fn binding_for(context: &str, ev: &KeyEvent) -> Option<&'static Cmd> {
    all().iter().find(|c| c.context == context && c.key.iter().chain(&c.aliases).any(|k| chord_matches(k, ev)))
}

/// Whole-UI zoom commands act before focus, overlays and fields, so they work everywhere (and the
/// web bridge consumes the key instead of applying browser zoom).
pub fn zoom_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if crate::media_view::image_zoom_key(s, ev, tx) { return true; }
    let Some(c) = binding_for("global", ev).filter(|c| c.id.starts_with("view.zoom_")) else { return false };
    if !implemented(&c.id) { return false; }
    let id = c.id.clone();
    run(s, &id, tx);
    tx.instant();
    true
}

/// Dispatch a key against one manifest context's `nsh` bindings. Used by overlays whose keys are
/// scoped by the manifest (the inspector), so the manifest stays the one source of the key map.
pub fn dispatch_context_key(s: &mut State, context: &str, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(c) = binding_for(context, ev) else { return false; };
    if !implemented(&c.id) || availability(s, c).is_err() { return false; }
    let id = c.id.clone();
    run(s, &id, tx);
    true
}

/// A key the focused terminal screen leaves to the app: a global manifest chord that includes Ctrl
/// (terminal.open's Ctrl+` and the layout chords), which never reach the shell. Ctrl+1..4 stay with
/// the terminal: it received them before group focus existed, so the terminal wins.
pub fn reserved_in_terminal(ev: &KeyEvent) -> bool {
    ev.mods.ctrl && all().iter().any(|c| c.context == "global" && implemented(&c.id) && !c.id.starts_with("layout.focus_group_")
        && c.key.iter().chain(&c.aliases).any(|k| k.split('+').any(|p| p == "ctrl") && chord_matches(k, ev)))
}

#[derive(Clone)]
enum Wait { Approval(String), Question(String) }

/// The approval and question cards the dock is showing, in drawing order.
fn waits(s: &State) -> Vec<Wait> {
    let Some(viewed) = s.model.selected() else { return Vec::new() };
    let mut out: Vec<Wait> = s.model.approvals.values()
        .filter(|a| a.session_id == viewed).map(|a| Wait::Approval(a.id.clone())).collect();
    out.extend(s.model.questions.values()
        .filter(|q| s.model.in_tree(&q.session_id, viewed)).map(|q| Wait::Question(q.id.clone())));
    out
}

fn current_wait(s: &State) -> Option<Wait> {
    let list = waits(s);
    (!list.is_empty()).then(|| list[s.wait_idx % list.len()].clone())
}

/// The selected waiting card shows a question: the composer and prompt sends are locked
/// (NSH's `questionLocked`).
pub fn question_locked(s: &State) -> bool {
    matches!(current_wait(s), Some(Wait::Question(_)))
}

/// The question the selected waiting card shows, when it is one.
pub fn current_question(s: &State) -> Option<crate::model::Question> {
    match current_wait(s)? {
        Wait::Question(id) => s.model.questions.get(&id).cloned(),
        Wait::Approval(_) => None,
    }
}

/// Sessions with a waiting approval or question outside the viewed session's tree, for `waiting.go_to`.
pub fn other_waits(s: &State) -> Vec<String> { crate::ui::waiting_elsewhere(&s.model) }

fn focus_wait(s: &State, tx: &mut Tx, w: &Wait) {
    match w {
        Wait::Approval(id) => tx.focus(format!("allow-{id}"), false),
        Wait::Question(id) => tx.focus(s.model.questions.get(id).map_or_else(|| crate::ask::options_key(id), |q| crate::ask::focus_key(s, q)), false),
    }
}

fn waiting_command(s: &mut State, id: &str, tx: &mut Tx) {
    let list = waits(s);
    if list.is_empty() { return; }
    if id == "waiting.next" || id == "waiting.prev" {
        let n = list.len();
        s.wait_idx = if id == "waiting.next" { (s.wait_idx + 1) % n } else { (s.wait_idx + n - 1) % n };
        focus_wait(s, tx, &list[s.wait_idx]);
        return;
    }
    let current = current_wait(s);
    if id == "waiting.focus" {
        if let Some(w) = current { focus_wait(s, tx, &w); }
        return;
    }
    if id == "waiting.scroll_up" || id == "waiting.scroll_down" {
        let key = current.as_ref().and_then(|w| match w { Wait::Question(q) => Some(q.clone()), _ => None })
            .or_else(|| list.iter().find_map(|w| match w { Wait::Question(q) => Some(q.clone()), _ => None }));
        if let Some(q) = key { tx.scroll_page(format!("question-scroll-{q}"), if id == "waiting.scroll_up" { -1 } else { 1 }); }
        return;
    }
    let approval = current.as_ref().and_then(|w| match w { Wait::Approval(a) => Some(a.clone()), _ => None })
        .or_else(|| list.iter().find_map(|w| match w { Wait::Approval(a) => Some(a.clone()), _ => None }));
    match id {
        "waiting.allow_once" | "waiting.allow_session" | "waiting.deny" | "waiting.deny_note" => {
            let Some(aid) = approval else { return };
            let Some(a) = s.model.approvals.get(&aid).cloned() else { return };
            match id {
                "waiting.allow_once" => app::reply_approval(s, &a, "allow", None),
                "waiting.allow_session" if a.grantable => app::reply_approval(s, &a, "allow", Some("session")),
                "waiting.deny" => app::reply_approval(s, &a, "deny", None),
                "waiting.deny_note" => { s.wait_note = Some((aid, TextEdit::new(""))); tx.focus("wait-note-input", false); }
                _ => {}
            }
        }
        "waiting.submit_answers" => {
            let qid = current.as_ref().and_then(|w| match w { Wait::Question(q) => Some(q.clone()), _ => None })
                .or_else(|| list.iter().find_map(|w| match w { Wait::Question(q) => Some(q.clone()), _ => None }));
            if let Some(q) = qid { crate::ask::submit(s, &q, tx); }
        }
        "waiting.options" => {
            if let Some(q) = current_question(s) { tx.focus(crate::ask::options_key(&q.id), false); }
        }
        _ => {}
    }
}

/// `tool.expand_toggle`, `tool.raw_toggle` and `tool.show_all_output` on the focused tool row.
fn tool_command(s: &mut State, id: &str, tx: &mut Tx) {
    let Some(key) = tx.focused().and_then(|k| k.strip_suffix(":toggle")).map(str::to_owned) else { return };
    match id {
        "tool.expand_toggle" => { if !s.open_tools.remove(&key) { s.open_tools.insert(key); } }
        "tool.raw_toggle" => { s.open_tools.insert(key.clone()); s.toggle(&format!("{key}:raw")); }
        "tool.show_all_output" => { s.toggle(&format!("{key}:all")); }
        _ => return,
    }
    s.ui_version += 1;
}

/// A `key_context = "waiting"` chord while the dock shows a waiting card. Bare keys stay with a
/// focused text field (the free-text answer), as NSH's `notEditing` bindings do.
pub fn dispatch_waiting_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if waits(s).is_empty() { return false; }
    let Some(c) = binding_for("waiting", ev) else { return false; };
    if !implemented(&c.id) || availability(s, c).is_err() { return false; }
    let modified = ev.mods.cmd || ev.mods.ctrl || ev.mods.alt;
    if !modified && tx.text_focused() { return false; }
    let id = c.id.clone();
    run(s, &id, tx);
    true
}

/// A global key from the manifest's `nsh` column, when no overlay or field took it first.
pub fn dispatch_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // The editor's keys (save, find, preview) act while a file tab is the focused group's.
    let in_file = crate::editor::active_file(s).is_some();
    let editor_focused = tx.focused().is_some_and(|k| k.starts_with("editor:"))
        || tx.focused_path().is_some_and(|p| p.starts_with("editor:") || p.contains("/editor:"));
    let new_editor = |id: &str| matches!(id,
        "editor.next_occurrence" | "editor.add_cursor_above" | "editor.add_cursor_below" | "editor.move_line_up"
        | "editor.move_line_down" | "editor.duplicate_line_up" | "editor.duplicate_line_down" | "editor.toggle_comment"
        | "editor.toggle_word_wrap" | "editor.toggle_whitespace" | "editor.indent" | "editor.outdent" | "editor.settings");
    let keyed = |c: &Cmd| c.key.iter().chain(&c.aliases).any(|k| chord_matches(k, ev));
    // In a focused editor its own commands win over a same-key global command (⌘/ toggles a
    // comment here while outside the editor it still opens the help shortcuts).
    let preferred = (in_file && editor_focused).then(|| all().iter().find(|c| c.context == "editor" && keyed(c))).flatten();
    let in_diff = crate::diff_view::active_key(s).is_some() || crate::editor::changes::active_source(s).is_some();
    let hit = preferred.or_else(|| all().iter().find(|c| {
        (c.context == "global" || (in_diff && c.context == "diff") || (in_file && c.context == "editor" && (!new_editor(&c.id) || editor_focused))) && keyed(c)
    }));
    match hit {
        Some(c) if implemented(&c.id) => { let id = c.id.clone(); run(s, &id, tx); true }
        _ => false,
    }
}

// ------------------------------------------------------------------------------------------ turn picker

pub struct TurnPicker {
    pub query: TextEdit,
    pub idx: usize,
}

struct TurnChoice { key: String, label: String, hint: String }

/// The timeline's user turns, oldest first, as `#n · first line` (the TUI's `PaletteMode::Turns`).
fn turn_choices(s: &State) -> Vec<TurnChoice> {
    let Some(v) = s.model.view.as_ref() else { return Vec::new() };
    let name = |r: &str| s.model_name(r);
    let rows = crate::rows::build(&s.model, v, &name, &s.folded, s.time_format());
    let mut out: Vec<TurnChoice> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for r in &rows {
        let crate::rows::Row::User { key, text, turn, meta, .. } = r else { continue };
        if !seen.insert(turn.clone()) { continue; }
        let n = turn.strip_prefix("turn:").and_then(|x| x.parse::<usize>().ok()).map_or(0, |n| n + 1);
        let line = crate::fmt::first_line(text);
        out.push(TurnChoice { key: (*key).to_owned(), label: format!("#{n} · {line}"), hint: meta.clone() });
    }
    out
}

fn filtered_turns(s: &State) -> Vec<TurnChoice> {
    let q = s.turn_picker.as_ref().map(|p| p.query.text.trim().to_owned()).unwrap_or_default();
    turn_choices(s).into_iter().filter(|t| fuzzy(&q, &t.label)).collect()
}

pub fn open_turn_picker(s: &mut State, tx: &mut Tx) {
    s.turn_picker = Some(TurnPicker { query: TextEdit::new(""), idx: 0 });
    tx.instant();
    tx.focus("turn-picker-input", false);
}

fn choose_turn(s: &mut State, key: Option<String>, tx: &mut Tx) {
    let key = key.or_else(|| {
        let p = s.turn_picker.as_ref()?;
        let rows = filtered_turns(s);
        rows.get(p.idx.min(rows.len().saturating_sub(1))).map(|r| r.key.clone())
    });
    s.turn_picker = None;
    tx.instant();
    if let (Some(key), Some(sid)) = (key, s.model.selected().map(str::to_owned)) {
        s.turn_cursor.insert(sid, key.clone());
        crate::timeline_rail::jump_to(s, "timeline", &key, tx);
    }
}

fn turn_picker_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let n = filtered_turns(s).len();
    let Some(p) = s.turn_picker.as_mut() else { return false };
    match ev.key {
        Key::Down => { p.idx = (p.idx + 1).min(n.saturating_sub(1)); true }
        Key::Up => { p.idx = p.idx.saturating_sub(1); true }
        Key::Escape => { s.turn_picker = None; tx.instant(); true }
        Key::Enter => { choose_turn(s, None, tx); true }
        _ => false,
    }
}

const PALETTE_HEIGHT: f32 = 440.0;
const PALETTE_TOP_OFFSET_Y: f32 = -130.0;

fn instant_palette_dialog(layer: &mut Vec<El>, start: usize, offset_y: f32) {
    for item in layer.iter_mut().skip(start) {
        let taken = std::mem::replace(item, el());
        *item = taken
            .transition(Transition::none())
            .instant_changes()
            .instant_entrances()
            .offset(0.0, offset_y);
    }
}

pub fn turn_picker_dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(p) = &s.turn_picker else { return };
    let rows = filtered_turns(s);
    let idx = p.idx.min(rows.len().saturating_sub(1));
    let input = TextInput::new(&p.query).plain().placeholder("type a turn number or words").label("Go to turn").text_style(BASE)
        .on_edit(|s: &mut State| &mut s.turn_picker.as_mut().expect("turn picker open").query)
        .on_change(|s: &mut State, _| { if let Some(p) = s.turn_picker.as_mut() { p.idx = 0; } })
        .on_key(turn_picker_key)
        .build(k).key("turn-picker-input").w_full();
    let mut list = col().w_full().gap(1.0);
    if rows.is_empty() {
        list = list.child(text("No turns match.").font(BASE).color(t.secondary).py(12.0).key("none"));
    }
    for (i, r) in rows.iter().enumerate() {
        let key = r.key.clone();
        let line = row().key(format!("turn-choice:{}", r.key)).w_full().min_h(32.0).px(12.0).gap(8.0).center_y().radius(3.0)
            .role("button").label(r.label.clone())
            .child(text(r.label.clone()).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
            .child(text(r.hint.clone()).font(META).color(t.muted).truncate().max_w(200.0))
            .on_press(move |s: &mut State, tx: &mut Tx| choose_turn(s, Some(key.clone()), tx));
        list = list.child(if i == idx { line.fill(t.row_selected) } else { line.hover_fill(t.hover) });
    }
    let count = rows.len();
    let footer = crate::dialog_footer::bar(t, Some("↑↓ move · enter jump · esc close"), vec![
        text(format!("{count} {}", if count == 1 { "turn" } else { "turns" })).font(META).color(t.muted),
    ]);
    let start = layer.len();
    Dialog::new("turn-picker", "Go to turn").open(true).width(600.0).height(PALETTE_HEIGHT)
        .on_close(|s: &mut State| s.turn_picker = None)
        .child(col().w_full().px(16.0).gap(8.0).grow(1.0).shrink().min_h(0.0)
            .child(col().w_full().h(40.0).justify_center().border_sides([0.0, 0.0, 1.0, 0.0], t.border).child(input))
            .child(col().w_full().grow(1.0).shrink().min_h(0.0).scroll(ScrollSpec::default()).child(list).scroll_bar_styled(crate::theme::scroll_style(t))))
        .footer(footer)
        .build(k, layer);
    instant_palette_dialog(layer, start, PALETTE_TOP_OFFSET_Y);
}

// ------------------------------------------------------------------------------------------- palette

pub struct Palette {
    pub query: TextEdit,
    pub idx: usize,
    /// Opened over a timeline selection: focus stays on the selection and this palette takes keys
    /// from `app::on_key`, so opening it does not drop the selection.
    pub unfocused: bool,
}

pub fn open_palette(s: &mut State, tx: &mut Tx) {
    open_palette_with(s, tx, "");
}

/// Open the command palette with an optional prefilled query (Quick Open's `>` hand-over).
pub fn open_palette_with(s: &mut State, tx: &mut Tx, query: &str) {
    let mut edit = TextEdit::new(query);
    edit.anchor = edit.text.len();
    edit.focus = edit.text.len();
    let unfocused = crate::quote_selection::keep_selection_for_palette(s, tx);
    s.palette = Some(Palette { query: edit, idx: 0, unfocused });
    tx.instant();
    if !unfocused { tx.focus("palette-input", false); }
}

/// Keys for a palette opened over a timeline selection (its search field is not focused, so
/// typing edits the query here while the selection stays).
pub fn palette_unfocused_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !s.palette.as_ref().is_some_and(|p| p.unfocused) { return false; }
    if tx.focused().is_some_and(|k| k.contains("palette-input")) { return false; }
    if palette_key(s, ev, tx) { return true; }
    let Some(p) = s.palette.as_mut() else { return true };
    let before = p.query.text.clone();
    p.query.key(ev, None);
    if p.query.text != before {
        p.idx = 0;
        tx.instant();
    }
    true
}

/// Palette grouping, identical to the TUI's `paint::palette_group`.
fn palette_group(category: &str) -> String {
    match category {
        "session" | "sessions" => "Session".to_owned(),
        "model" | "agent" => "Model and agent".to_owned(),
        other => {
            let mut c = other.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        }
    }
}

/// Where a palette group sorts when the query is empty, identical to the TUI.
fn palette_group_rank(category: &str) -> usize {
    const ORDER: [&str; 23] = [
        "session", "project", "model", "composer", "tools", "timeline", "tool", "waiting", "navigation",
        "files", "editor", "git", "copy", "inspect", "notifications", "connection", "auth", "appearance",
        "dictation", "recorder", "manager", "app", "",
    ];
    let key = match category { "sessions" => "session", "agent" => "model", other => other };
    ORDER.iter().position(|c| *c == key).unwrap_or(ORDER.len() - 1)
}

/// The TUI's fuzzy scoring, so both palettes rank a filtered query the same way.
fn palette_score(query: &str, text: &str) -> Option<i32> {
    let q: Vec<char> = query.to_lowercase().chars().filter(|c| *c != ' ').collect();
    if q.is_empty() { return Some(0); }
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let mut best: Option<i32> = None;
    for start in (0..t.len()).filter(|i| t[*i] == q[0]) {
        let (mut qi, mut score, mut last) = (0, 0i32, None::<usize>);
        for (i, c) in t.iter().enumerate().skip(start) {
            if qi < q.len() && *c == q[qi] {
                score += 10;
                if last == Some(i.wrapping_sub(1)) { score += 15; }
                if i == 0 || !t[i - 1].is_alphanumeric() { score += 20; }
                last = Some(i);
                qi += 1;
            }
        }
        if qi == q.len() {
            let span = last.unwrap_or(start) + 1 - start;
            if span <= 2 * q.len() + 2 {
                let s = score - span as i32 - (t.len() as i32) / 8;
                best = Some(best.map_or(s, |b| b.max(s)));
            }
        }
    }
    best
}

/// The shared palette plus Rune's supported desktop editor commands. Exclude other client-only (`nsh`),
/// Esc-chain actions, dialog keys and the palette's own opener, as the TUI.
fn palette_catalogue(q: &str) -> Vec<(&'static Cmd, i32, usize)> {
    all().iter().enumerate().filter_map(|(i, c)| {
        let desktop_editor = matches!(c.id.as_str(),
            "file.open_local" | "editor.goto_line" | "editor.replace" | "editor.find_in_files" | "editor.save_all"
            | "layout.tab_close_others" | "layout.tab_close_right" | "layout.tab_reopen" | "layout.tab_mru_next" | "layout.tab_mru_prev"
            | "editor.next_occurrence" | "editor.add_cursor_above" | "editor.add_cursor_below"
            | "editor.move_line_up" | "editor.move_line_down" | "editor.duplicate_line_up" | "editor.duplicate_line_down"
            | "editor.toggle_comment" | "editor.toggle_word_wrap" | "editor.toggle_whitespace"
            | "editor.indent" | "editor.outdent" | "editor.settings"
            | "diff.next_change" | "diff.prev_change" | "diff.toggle_style"
            | "diff.compare_with" | "diff.compare_head" | "diff.compare_ref") && implemented(&c.id);
        if (c.clients == "nsh" && !desktop_editor) || c.context == "escape_chain" || c.context == "dialog" || c.id == "palette.open" {
            return None;
        }
        let score = palette_score(q, &c.title).map(|s| s * 2)
            .or_else(|| palette_score(q, &c.id))
            .or_else(|| palette_score(q, &c.category))?;
        Some((c, score, i))
    }).collect()
}

fn palette_rows(s: &State) -> Vec<(&'static Cmd, Result<(), String>)> {
    let q = s.palette.as_ref().map(|p| p.query.text.trim().to_owned()).unwrap_or_default();
    let mut rows: Vec<_> = palette_catalogue(&q).into_iter()
        .filter(|(c, _, _)| !not_available(c))
        .map(|(c, score, i)| (c, score, i, availability(s, c))).collect();
    if q.is_empty() {
        // Manifest order within each group, runnable commands first.
        rows.sort_by_key(|(c, _, i, a)| (palette_group_rank(&c.category), a.is_err(), *i));
    } else {
        rows.sort_by(|a, b| {
            let key = |(_, score, _, avail): &(&'static Cmd, i32, usize, Result<(), String>)| {
                *score + if avail.is_ok() { 100 } else { 0 }
            };
            key(b).cmp(&key(a)).then(a.2.cmp(&b.2))
        });
    }
    rows.into_iter().map(|(c, _, _, a)| (c, a)).collect()
}

fn palette_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let n = palette_rows(s).len();
    let Some(p) = s.palette.as_mut() else { return false };
    match ev.key {
        Key::Down => { p.idx = (p.idx + 1).min(n.saturating_sub(1)); true }
        Key::Up => { p.idx = p.idx.saturating_sub(1); true }
        Key::Escape => { s.palette = None; tx.instant(); true }
        Key::Enter => {
            let idx = p.idx;
            let id = palette_rows(s).get(idx).filter(|(_, a)| a.is_ok()).map(|(c, _)| c.id.clone());
            s.palette = None;
            tx.instant();
            if let Some(id) = id { run(s, &id, tx); }
            true
        }
        _ => false,
    }
}

pub fn palette(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(p) = &s.palette else { return };
    let rows = palette_rows(s);
    let idx = p.idx.min(rows.len().saturating_sub(1));
    let input = TextInput::new(&p.query).plain().placeholder("type a command").label("Command palette").text_style(BASE)
        .on_edit(|s: &mut State| &mut s.palette.as_mut().expect("palette open").query)
        .on_change(|s: &mut State, _| { if let Some(p) = s.palette.as_mut() { p.idx = 0; } })
        .on_key(palette_key)
        .build(k).key("palette-input").w_full();
    let mut list = col().w_full().gap(1.0);
    if rows.is_empty() {
        list = list.child(text("No commands match.").font(BASE).color(t.secondary).py(12.0).key("none"));
    }
    let grouped = p.query.text.trim().is_empty();
    let mut last_group: Option<String> = None;
    for (i, (c, avail)) in rows.iter().enumerate() {
        if grouped {
            let group = palette_group(&c.category);
            if last_group.as_ref() != Some(&group) {
                list = list.child(text(group.to_uppercase()).font(META).color(t.muted).px(12.0).pt(8.0));
                last_group = Some(group);
            }
        }
        let id = c.id.clone();
        let mut line = row().key(c.id.clone()).w_full().min_h(30.0).px(12.0).gap(8.0).center_y().radius(3.0).role("button").label(c.title.clone())
            .keeps_text_selection()
            .child(text(c.title.clone()).font(BASE).color(if avail.is_ok() { t.text } else { t.muted }).truncate().grow(1.0).shrink().min_w(0.0));
        match avail {
            Ok(()) => if let Some(kl) = &c.key { line = line.child(text(key_label(kl)).font(META).color(t.muted)); },
            Err(why) => line = line.child(text(why.clone()).font(META).color(t.faint).truncate().max_w(260.0)),
        }
        if avail.is_ok() { line = line.on_press(move |s: &mut State, tx: &mut Tx| { s.palette = None; tx.instant(); run(s, &id, tx); }); }
        list = list.child(if i == idx { line.fill(t.row_selected) } else { line.hover_fill(t.hover) });
    }
    let count = rows.len();
    let footer = crate::dialog_footer::bar(t, Some("↑↓ move · enter run · esc close"), vec![
        text(format!("{count} {}", if count == 1 { "command" } else { "commands" })).font(META).color(t.muted),
    ]);
    let start = layer.len();
    // Over a timeline selection the palette opens non-modal: modal focus would move to the
    // dialog's close button and clear the selection before the quote command could run.
    let palette_dialog = Dialog::new("palette", "Command palette").open(true).width(620.0).height(PALETTE_HEIGHT);
    let palette_dialog = if p.unfocused { palette_dialog.modal(false) } else { palette_dialog };
    palette_dialog
        .on_close(|s: &mut State| s.palette = None)
        .child(col().w_full().px(16.0).gap(8.0).grow(1.0).shrink().min_h(0.0)
            .child(col().w_full().h(40.0).justify_center().border_sides([0.0, 0.0, 1.0, 0.0], t.border).child(input))
            .child(col().w_full().grow(1.0).shrink().min_h(0.0).scroll(ScrollSpec::default()).child(list).scroll_bar_styled(crate::theme::scroll_style(t))))
        .footer(footer)
        .build(k, layer);
    instant_palette_dialog(layer, start, PALETTE_TOP_OFFSET_Y);
}

// -------------------------------------------------------------------------------- rename / confirm

#[derive(Clone)]
pub enum ConfirmRun { Git(crate::git_actions::Job), GitConfirm(String, Option<String>), DeleteSession(String), RemoveProject(String), CloseTerminal(String), Switch(Kind, String), DiscardFile(String), DiscardBatch(Vec<(u32, crate::layout::Tab)>), AttachTerminal(String), PasteTerminal(String, String), BrowserDownload, BrowserClear, RestartCore(bool), VoiceDownload(String), VoiceRemove(String), FileDelete { host: bool, project: String, session: Option<String>, root: String, path: String }, FileMove { host: bool, project: String, session: Option<String>, root: String, from: String, to: String, is_dir: bool }, ResumePrompt(String, String), Unarchive(String), ForkMessage { session: String, message_id: String, key: String }, DiscardManagerEdit, DeleteKernel(String), DiscardLines(crate::diff_stage::DiscardJob), RemoveAccount(String) }

impl ConfirmRun {
    fn is_resume(&self) -> bool { matches!(self, Self::ResumePrompt(..) | Self::Unarchive(_)) }
    fn cancel_label(&self) -> &'static str { match self { Self::DiscardManagerEdit => "Keep editing", _ => "Cancel" } }
}

const RESUME_CANCEL: &str = "resume-cancel";
const RESUME_OK: &str = "resume-ok";

pub fn ask_resume(s: &mut State, run: ConfirmRun, tx: &mut Tx) {
    s.confirm = Some(Confirm::new("Resume archived session",
        "This moves the session and its children out of the archive. The next request may start with an uncached large context, which can be slower and cost more. Archived code kernels restart with fresh state.",
        "Resume", run));
    tx.focus(RESUME_CANCEL, true);
}

/// Confirm a message fork and retain one idempotency key across any retry.
pub fn ask_fork_message(s: &mut State, session: String, message_id: String, preview: String) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_FORK: AtomicU64 = AtomicU64::new(1);
    let key = format!("rune-fork-{}-{}", (crate::fmt::now() * 1000.0) as u64, NEXT_FORK.fetch_add(1, Ordering::Relaxed));
    let title = s.model.sessions.get(&session).map(|x| x.title.clone()).unwrap_or_default();
    s.confirm = Some(Confirm::new(
        ui_text("fork.confirm.title", &[]),
        format!("{}\n{}\n{}", ui_text("fork.confirm.source", &[("message", format!("“{preview}”"))]),
            ui_text("fork.confirm.destination", &[("title", title)]), ui_text("fork.confirm.draft", &[])),
        ui_text("fork.confirm.action", &[]),
        ConfirmRun::ForkMessage { session, message_id, key },
    ));
}

pub fn resume_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(c) = s.confirm.as_ref().filter(|c| c.run.is_resume()) else { return false };
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.shift { return false; }
    match ev.key {
        Key::Escape | Key::Enter | Key::Left | Key::Right if c.busy => {},
        Key::Escape => s.confirm = None,
        Key::Enter if tx.focused() == Some(RESUME_OK) => commit_confirm(s, tx),
        Key::Enter => s.confirm = None,
        Key::Left | Key::Right => {
            let next = if tx.focused() == Some(RESUME_OK) { RESUME_CANCEL } else { RESUME_OK };
            tx.focus(next, true);
        }
        _ => return false,
    }
    true
}

pub struct Confirm {
    pub title: String,
    pub body: String,
    pub action: String,
    pub run: ConfirmRun,
    /// The action was sent and its answer is pending: both buttons stay disabled.
    pub busy: bool,
    /// Why the action failed; the dialog stays open so it can be retried or cancelled.
    pub error: Option<String>,
    /// Identifies this dialog's in-flight action, so a late answer cannot touch a newer dialog.
    pub token: u64,
}

impl Confirm {
    pub fn new(title: impl Into<String>, body: impl Into<String>, action: impl Into<String>, run: ConfirmRun) -> Confirm {
        Confirm { title: title.into(), body: body.into(), action: action.into(), run, busy: false, error: None, token: 0 }
    }
}

fn next_confirm_token() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// An asynchronous confirmed action finished: close the dialog on success, or keep it open
/// with the error when it still belongs to the same dialog.
pub fn confirm_done(s: &mut State, token: u64, result: Result<(), String>) {
    let Some(c) = s.confirm.as_mut().filter(|c| c.token == token) else { return };
    match result {
        Ok(()) => s.confirm = None,
        Err(e) => { c.busy = false; c.error = Some(e); }
    }
    s.model.bump();
}

pub fn dialogs(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    if let Some((_, edit)) = &s.rename {
        let input = TextInput::new(edit).label("Session title").text_style(BASE)
            .on_edit(|s: &mut State| &mut s.rename.as_mut().expect("rename open").1)
            .on_submit(|s: &mut State, _| commit_rename(s))
            .build(k).key("rename-input").w_full();
        let buttons = crate::dialog_footer::actions(t, vec![
            crate::dialog_footer::button("Cancel", rune_kit::ButtonVariant::Ghost).on_press(|s: &mut State| s.rename = None).build(k).key("cancel"),
            crate::dialog_footer::button("Rename", rune_kit::ButtonVariant::Neutral).on_press(|s: &mut State| commit_rename(s)).build(k).key("ok"),
        ]);
        Dialog::new("rename", "Rename session").open(true).width(440.0).fit().on_close(|s: &mut State| s.rename = None)
            .child(col().w_full().px(16.0).pb(8.0).child(input)).footer(buttons).build(k, layer);
    }
    if let Some((error, edit)) = &s.project_add {
        let input = TextInput::new(edit).label("Directory").placeholder("/Users/you/projects").text_style(BASE)
            .on_edit(|s: &mut State| &mut s.project_add.as_mut().expect("add project open").1)
            .on_submit(|s: &mut State, _| commit_project_add(s))
            .build(k).key("project-add-input").w_full();
        let mut body = col().w_full().px(16.0).pb(8.0).gap(8.0)
            .child(text("Absolute path of a directory on the machine running Core").font(META).color(t.muted).wrap());
        if !error.is_empty() {
            body = body.child(text(error.clone()).font(BASE).color(t.error).wrap().key("project-add-error"));
        }
        let buttons = crate::dialog_footer::actions(t, vec![
            crate::dialog_footer::button("Cancel", rune_kit::ButtonVariant::Ghost).on_press(|s: &mut State| s.project_add = None).build(k).key("cancel"),
            crate::dialog_footer::button("Add", rune_kit::ButtonVariant::Neutral).on_press(|s: &mut State| commit_project_add(s)).build(k).key("ok"),
        ]);
        Dialog::new("project-add", "Add project").open(true).width(440.0).fit().on_close(|s: &mut State| s.project_add = None)
            .child(body.child(input)).footer(buttons).build(k, layer);
    }
    if let Some((_, edit)) = &s.wait_note {
        let input = TextInput::new(edit).label("Deny with a note").text_style(BASE)
            .on_edit(|s: &mut State| &mut s.wait_note.as_mut().expect("wait note open").1)
            .on_submit(|s: &mut State, _| commit_wait_note(s))
            .build(k).key("wait-note-input").w_full();
        let buttons = crate::dialog_footer::actions(t, vec![
            crate::dialog_footer::button("Cancel", rune_kit::ButtonVariant::Ghost).on_press(|s: &mut State| s.wait_note = None).build(k).key("cancel"),
            crate::dialog_footer::button("Deny", rune_kit::ButtonVariant::Danger).on_press(|s: &mut State| commit_wait_note(s)).build(k).key("ok"),
        ]);
        Dialog::new("wait-note", "Deny with a note").open(true).width(440.0).fit().on_close(|s: &mut State| s.wait_note = None)
            .child(col().w_full().px(16.0).pb(8.0).child(input)).footer(buttons).build(k, layer);
    }
    if let Some(c) = &s.confirm {
        let busy = c.busy;
        let resume = c.run.is_resume();
        let cancel_key = if resume { RESUME_CANCEL } else { "cancel" };
        let ok_key = if resume { RESUME_OK } else { "ok" };
        let mut cancel = crate::dialog_footer::button(c.run.cancel_label(), rune_kit::ButtonVariant::Ghost);
        if !busy { cancel = cancel.on_press(|s: &mut State| s.confirm = None); }
        let mut ok = crate::dialog_footer::button(if busy { "Working…".to_owned() } else { c.action.clone() },
            if resume || matches!(c.run, ConfirmRun::Switch(..) | ConfirmRun::AttachTerminal(..) | ConfirmRun::PasteTerminal(..) | ConfirmRun::BrowserDownload | ConfirmRun::VoiceDownload(..) | ConfirmRun::ForkMessage { .. }) { rune_kit::ButtonVariant::Contrast } else { rune_kit::ButtonVariant::Danger });
        if busy {
            ok = ok.leading(rune_kit::Spinner::new().size(14.0).color(t.text).build(k));
        } else {
            ok = ok.on_press(|s: &mut State, tx: &mut Tx| commit_confirm(s, tx));
        }
        let cancel = if busy {
            el().h(28.0).px(10.0).center().child(text(c.run.cancel_label()).font(BASE).color(t.muted)).key(cancel_key)
        } else { cancel.build(k).key(cancel_key) };
        let hint = (resume && !s.is_phone()).then_some("←→ choose · Enter confirm · Esc cancel");
        let buttons = crate::dialog_footer::bar(t, hint, vec![
            cancel,
            ok.build(k).opacity(if busy { 0.65 } else { 1.0 }).key(ok_key),
        ]);
        let mut body = col().w_full().px(16.0).pb(8.0).gap(8.0)
            .child(text(c.body.clone()).font(BASE).color(t.secondary).wrap());
        if let Some(e) = &c.error {
            body = body.child(text(format!("✕ {e}")).font(BASE).color(t.error).wrap().key("confirm-error"));
        }
        Dialog::new("confirm", c.title.clone()).open(true).width(440.0).fit()
            .close_button(false)
            .on_close(|s: &mut State| { if !s.confirm.as_ref().is_some_and(|c| c.busy) { s.confirm = None; } })
            .child(body).footer(buttons).build(k, layer);
    }
    if let Some(info) = &s.worktree_info {
        let field = |key: &str, label: &str, value: String| {
            let copy = value.clone();
            row().key(key).w_full().gap(8.0).items_start()
                .child(text(label.to_owned()).font(META).color(t.muted).w(120.0))
                .child(col().grow(1.0).shrink().min_w(0.0).gap(6.0)
                    .child(text(if value.is_empty() { "unavailable".to_owned() } else { value.clone() })
                        .font(MONO).color(if value.is_empty() { t.muted } else { t.text }).wrap().selectable(true))
                    .child(rune_kit::Button::new("Copy").variant(rune_kit::ButtonVariant::Ghost)
                        .on_press(move |_: &mut State, tx: &mut Tx| { if !copy.is_empty() { tx.copy(copy.clone()); } })
                        .build(k).key(format!("{key}-copy"))))
        };
        let body = col().w_full().px(16.0).pb(12.0).gap(12.0)
            .child(text("This session is in a worktree.").font(BASE).color(t.secondary))
            .child(field("worktree-path", "Worktree path", info.path.clone()))
            .child(field("worktree-branch", "Branch", info.branch.clone()))
            .child(field("worktree-main-path", "Main checkout", info.main.clone()));
        let footer = crate::dialog_footer::actions(t, vec![
            crate::dialog_footer::button("Close", rune_kit::ButtonVariant::Ghost)
                .on_press(|s: &mut State| s.worktree_info = None).build(k).key("close"),
        ]);
        Dialog::new("worktree-info", "Worktree").open(true).width(560.0).fit()
            .on_close(|s: &mut State| s.worktree_info = None)
            .child(body).footer(footer).build(k, layer);
    }
    let _ = el;
}

fn commit_rename(s: &mut State) {
    let Some((id, edit)) = s.rename.take() else { return };
    let title = edit.text.trim().to_owned();
    if title.is_empty() { return; }
    net::send(&s.handle, "PATCH", format!("/api/session/{id}"), Some(json!({"title": title})), report);
}

fn commit_project_add(s: &mut State) {
    let Some((_, edit)) = &s.project_add else { return };
    let path = edit.text.trim().to_owned();
    if path.is_empty() { return; }
    s.project_add = None;
    s.model.bump();
    add_project_path(s, &path);
}

fn commit_wait_note(s: &mut State) {
    let Some((id, edit)) = s.wait_note.take() else { return };
    let note = edit.text.trim().to_owned();
    if note.is_empty() { return; }
    if let Some(a) = s.model.approvals.get(&id).cloned() { app::reply_approval_note(s, &a, &note); }
}

/// `alert.confirm`: Enter in a confirm dialog when no control claimed it.
pub fn confirm_current(s: &mut State, tx: &mut Tx) {
    if !s.confirm.as_ref().is_some_and(|c| c.run.is_resume()) { commit_confirm(s, tx); }
}

fn commit_confirm(s: &mut State, tx: &mut Tx) {
    let Some(c) = s.confirm.as_ref() else { return };
    if c.busy { return; }
    let run = c.run.clone();
    let token = next_confirm_token();
    if let Some(c) = s.confirm.as_mut() { c.busy = true; c.error = None; c.token = token; }
    match run {
        ConfirmRun::ResumePrompt(id, mode) => {
            s.confirm = None;
            crate::compose::resume_send(s, &id, &mode, tx);
        }
        ConfirmRun::Unarchive(root) => net::send(&s.handle, "POST", format!("/api/session/{root}/unarchive"), Some(json!({})), move |s: &mut State, r, _| {
            confirm_done(s, token, r.map(|_| ()));
        }),
        ConfirmRun::DeleteSession(id) => {
            net::send(&s.handle, "DELETE", format!("/api/session/{id}"), None, move |s: &mut State, r, _| {
                if r.is_ok() { app::close_tab(s, &id); }
                confirm_done(s, token, r.map(|_| ()));
            });
        }
        ConfirmRun::RemoveProject(id) => net::send(&s.handle, "DELETE", format!("/api/project/{id}"), None, move |s: &mut State, r, _| {
            confirm_done(s, token, r.map(|_| ()));
        }),
        ConfirmRun::CloseTerminal(id) => crate::terminal::terminate_confirm(s, &id, Some(token)),
        ConfirmRun::BrowserDownload => crate::settings::perform_browser_action_confirm(s, "browser.download", token),
        ConfirmRun::BrowserClear => crate::settings::perform_browser_action_confirm(s, "browser.clear", token),
        ConfirmRun::VoiceDownload(target) => crate::voice::download_model(s, &target, Some(token)),
        ConfirmRun::VoiceRemove(target) => crate::voice::remove_model(s, &target, Some(token)),
        ConfirmRun::Switch(kind, value) => pickers::apply_now_confirm(s, kind, value, token),
        ConfirmRun::Git(job) => crate::git_actions::run_confirm(s, job, Some(token)),
        ConfirmRun::GitConfirm(action, value) => crate::git_actions::confirm_action_confirm(s, &action, value, Some(token)),
        ConfirmRun::DiscardFile(path) => { crate::layout::close_file(s, &path); s.confirm = None; }
        ConfirmRun::DiscardBatch(targets) => { crate::editor::tabs::close_targets(s, &targets); s.confirm = None; }
        ConfirmRun::AttachTerminal(payload) => { crate::compose::append_draft(s, &payload); s.confirm = None; }
        ConfirmRun::PasteTerminal(id, text) => { s.confirm = None; crate::terminal::confirm_paste(s, &id, &text); }
        ConfirmRun::FileDelete { host, project, session, root, path } => crate::panes::delete_file(s, host, project, session, root, path, Some(token)),
        ConfirmRun::FileMove { host, project, session, root, from, to, is_dir } => crate::panes::move_file(s, host, project, session, root, from, to, is_dir, Some(token)),
        ConfirmRun::RestartCore(force) => crate::alerts::post_restart(s, force, Some(token)),
        ConfirmRun::DiscardManagerEdit => { crate::settings::discard_manager_edit(s); s.confirm = None; }
        ConfirmRun::RemoveAccount(id) => crate::accounts::remove(s, id, token),
        ConfirmRun::DiscardLines(job) => crate::diff_stage::run_discard_confirm(s, job, Some(token), tx),
        ConfirmRun::DeleteKernel(id) => crate::resources::delete_kernel(s, &id, Some(token)),
        ConfirmRun::ForkMessage { session, message_id, key } => {
            crate::net::call_keyed(
                &s.handle,
                "POST",
                format!("/api/session/{session}/fork"),
                Some(json!({"message_id": message_id})),
                Some(key),
                Box::new(move |s: &mut State, result, tx| match result {
                    Ok(response) => {
                        let child = response["session"]["id"].as_str().map(str::to_owned);
                        let compose = response["draft"]["compose"].is_object().then(|| response["draft"]["compose"].clone());
                        match (child, compose) {
                            (Some(child), Some(compose)) => {
                                app::open_session(s, child);
                                crate::compose::load_fork_draft(s, &compose);
                                s.draft.set_caret(s.draft.text.len());
                                s.resync.store(true, std::sync::atomic::Ordering::SeqCst);
                                confirm_done(s, token, Ok(()));
                                tx.focus("composer", true);
                            }
                            _ => confirm_done(s, token, Err("Core returned an incomplete message fork response".into())),
                        }
                    }
                    Err(error) => confirm_done(s, token, Err(error)),
                }),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_parses_and_names_known_commands() {
        assert!(all().len() > 200);
        for id in IMPLEMENTED { assert!(by_id(id).is_some(), "{id} is not in the manifest"); }
        assert_eq!(key_label("cmd+shift+k"), "⌘⇧K");
        assert_eq!(ui_text("git.summary.one", &[("files", "1".into()), ("added", "2".into()), ("removed", "3".into())]), "1 file changed · +2 −3");
    }

    #[test]
    fn marking_all_read_with_nothing_unread_adds_no_notification() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        let mut tx = Tx::default();
        run(&mut s, "notifications.mark_all_read", &mut tx);
        assert!(s.notice.is_none());
        assert!(s.alerts.history.is_empty());
    }

    #[test]
    fn palette_hides_commands_this_client_cannot_run() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let s = State::new(app.handle());
        let rows = palette_rows(&s);
        assert!(rows.iter().all(|(c, _)| !not_available(c)));
        assert!(!rows.iter().any(|(c, _)| c.id == "session.worktree.integrate"));
        assert!(rows.iter().any(|(c, _)| c.id == "session.btw"));
    }

    #[test]
    fn desktop_editor_shortcuts_use_the_rune_manifest() {
        for (context, id, chord) in [
            ("global", "file.open_local", "cmd+o"),
            ("editor", "editor.goto_line", "ctrl+g"),
            ("editor", "editor.replace", "cmd+alt+f"),
            ("editor", "editor.next_occurrence", "cmd+d"),
            ("editor", "editor.add_cursor_above", "cmd+alt+up"),
            ("editor", "editor.move_line_up", "alt+up"),
            ("editor", "editor.duplicate_line_down", "alt+shift+down"),
            ("editor", "editor.toggle_comment", "cmd+/"),
            ("editor", "editor.toggle_word_wrap", "alt+z"),
            ("editor", "editor.toggle_whitespace", "alt+shift+z"),
            ("editor", "editor.indent", "tab"),
            ("editor", "editor.outdent", "shift+tab"),
            ("global", "editor.find_in_files", "cmd+shift+f"),
            ("editor", "editor.preview", "cmd+shift+v"),
        ] {
            let cmd = all().iter().find(|c| c.id == id).unwrap();
            assert_eq!(cmd.context, context);
            assert_eq!(cmd.key.as_deref(), Some(chord));
            assert_eq!(implemented(id), id != "file.open_local" || cfg!(target_os = "macos"));
        }
    }

    #[test]
    fn palette_builds_the_same_catalogue_and_group_order_as_the_tui() {
        let catalogue = palette_catalogue("");
        // Rune-only: +3 compare (diff.compare_with/head/ref), +6 Files (duplicate, copy relative path,
        // collapse all, open terminal, open folder, remove folder), +8 Source Control (commit_amend,
        // stage_all, unstage_all, sync, stash, stash_untracked, output, checkout_remote), +3 diff lines
        // (git.stage_selection, unstage_selection, discard_selection).
        // +1: git.toggle_blame.
        // +1: attention.open ("Needs me").
        // +2: board.open and ticket.new.
        let editor_commands = 25 + 3 + 6 + 8 + 3 + 1 + 1 + 2 + usize::from(cfg!(target_os = "macos"));
        // +6: Rune-only timeline.quote_selection, layout.focus_group_1..4 and layout.zen.
        assert_eq!(catalogue.len(), 261 + editor_commands);
        assert_eq!(catalogue.iter().any(|(c, _, _)| c.id == "file.open_local"), cfg!(target_os = "macos"));
        assert_eq!(catalogue.first().map(|(c, _, _)| c.id.as_str()), Some("app.help_keys"));
        assert!(catalogue.iter().any(|(c, _, _)| c.id == "session.new"), "commands without a palette placement are listed too");
        assert!(!catalogue.iter().any(|(c, _, _)| c.id == "palette.open" || c.context == "dialog" || c.context == "escape_chain"));
        let mut s = fork_state();
        s.palette = Some(Palette { query: TextEdit::new(""), idx: 0, unfocused: false });
        let rows = palette_rows(&s);
        // 242 = the manifest catalogue this client can run (including the
        // timeline's session.handoff_remove; session.handoff_stop is the Esc
        // rule). Rune-only: app.start_daemon, copy.tool_input, file.open_editor, files.quick_open,
        // timeline.quote_selection, layout.focus_group_1..4 and layout.zen.
        assert_eq!(rows.len(), 244 + editor_commands);
        assert_eq!(rows.first().map(|(c, _)| palette_group(&c.category)), Some("Session".to_owned()));
        assert!(rows.iter().any(|(c, _)| c.id == "session.new"));
        let ranks: Vec<usize> = rows.iter().map(|(c, _)| palette_group_rank(&c.category)).collect();
        assert!(ranks.windows(2).all(|w| w[0] <= w[1]), "groups stay in fixed rank order: {ranks:?}");
        for pair in rows.windows(2) {
            if palette_group_rank(&pair[0].0.category) == palette_group_rank(&pair[1].0.category) {
                assert!(!(pair[0].1.is_err() && pair[1].1.is_ok()), "runnable commands precede disabled ones");
            }
        }
        assert_eq!(palette_group("session"), "Session");
        assert_eq!(palette_group_rank("session"), 0);
        assert_eq!(palette_group_rank("app"), 21);
    }

    #[test]
    fn when_terms_all_hold_and_a_leading_bang_negates_one() {
        let terms = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let has = |t: &str| t == "has_project" || t == "has_session";
        assert!(when_ok(&terms(&["has_project", "has_session"]), has));
        assert!(!when_ok(&terms(&["has_project", "session.busy"]), has));
        assert!(when_ok(&terms(&["has_project", "!session.busy"]), has));
        assert!(!when_ok(&terms(&["!has_project"]), has));
    }

    fn fork_state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.apply_snapshot(&json!({"projects":[{"id":"a","path":"/tmp/a"}],"sessions":[{"id":"s1","project_id":"a","directory":"/tmp/a","title":"Parent"}]}));
        s.model.select(Some("s1".into()));
        s.row_focus = Some(crate::timeline_menu::Focus::user("revise this\nmore".into(), "turn:0".into()).with_fork("s1", "m3"));
        s
    }

    #[test]
    fn the_fork_key_asks_first_and_cancel_sends_nothing() {
        let mut s = fork_state();
        let c = by_id("message.fork").expect("manifest command");
        assert!(c.key.iter().any(|k| k == "f") && c.context == "turn");
        assert!(availability(&s, c).is_ok());
        let mut tx = Tx::default();
        use rune::{Key, KeyEvent, Mods};
        let f = KeyEvent { key: Key::Text("f".into()), mods: Mods::default() };
        let space = KeyEvent { key: Key::Text(" ".into()), mods: Mods::default() };
        assert_eq!(binding_for("turn", &f).map(|c| c.id.as_str()), Some("message.fork"));
        assert_eq!(binding_for("turn", &space).map(|c| c.id.as_str()), Some("turn.fold_toggle"));
        assert!(binding_for("timeline", &f).is_none(), "f is not bound in the timeline context");
        assert!(dispatch_context_key(&mut s, "turn", &f, &mut tx));
        let confirm = s.confirm.take().expect("confirmation open");
        assert_eq!(confirm.title, "Fork from this message");
        assert!(confirm.body.contains("Message: “revise this”") && confirm.body.contains("a new session") && confirm.body.contains("“Parent” stays unchanged"));
        assert!(matches!(&confirm.run, ConfirmRun::ForkMessage { session, message_id, .. } if session == "s1" && message_id == "m3"));
        assert!(!confirm.busy, "nothing was requested before Confirm");
    }

    #[test]
    fn a_fork_retry_reuses_its_idempotency_key() {
        let mut s = fork_state();
        ask_fork_message(&mut s, "s1".into(), "m3".into(), "x".into());
        let token = s.confirm.as_ref().unwrap().token;
        let key = |s: &State| match &s.confirm.as_ref().unwrap().run { ConfirmRun::ForkMessage { key, .. } => key.clone(), _ => unreachable!() };
        let first = key(&s);
        confirm_done(&mut s, token, Err("Core unreachable".into()));
        assert_eq!(s.confirm.as_ref().unwrap().error.as_deref(), Some("Core unreachable"));
        assert_eq!(key(&s), first, "the dialog, and so its key, stays for the retry");
        ask_fork_message(&mut s, "s1".into(), "m3".into(), "x".into());
        assert_ne!(key(&s), first, "a new confirmation is a new action");
    }

    #[test]
    fn the_fork_draft_loads_text_pastes_and_images_without_sending() {
        let mut s = fork_state();
        crate::compose::load_fork_draft(&mut s, &json!({"text":"look [Pasted ~4 tokens]","pastes":[{"marker":"[Pasted ~4 tokens]","text":"full body"}],
            "images":[{"name":"shot.png","data_url":"data:image/png;base64,AA=="}]}));
        assert_eq!(s.draft.text, "look [Pasted ~4 tokens]");
        assert_eq!((s.pastes.len(), s.pastes[0].text.as_str()), (1, "full body"));
        assert_eq!((s.images.len(), s.images[0].name.as_str()), (1, "shot.png"));
    }

    #[test]
    fn each_copy_command_reads_its_own_focused_row_text() {
        let user = crate::timeline_menu::Focus::user("hello".into(), "turn:0".into());
        assert_eq!(copy_for(&user, "copy.user_message"), "hello");
        assert_eq!(copy_for(&user, "copy.tool_input"), "");
        let tool = crate::timeline_menu::Focus::tool("ls".into(), "a.txt".into());
        assert_eq!(copy_for(&tool, "copy.tool_input"), "ls");
        assert_eq!(copy_for(&tool, "copy.tool_output"), "a.txt");
        let code = crate::timeline_menu::Focus::code("fn main() {}".into());
        assert_eq!(copy_for(&code, "copy.code_block"), "fn main() {}");
    }

    #[test]
    fn ui_zoom_keys_map_to_the_manifest_commands_and_inspector_zoom_stays_plain() {
        use rune::{Key, KeyEvent, Mods};
        let cmd = |c: char, shift: bool| KeyEvent { key: Key::Command(c), mods: Mods { cmd: true, shift, ..Mods::default() } };
        assert_eq!(binding_for("global", &cmd('=', false)).map(|c| c.id.as_str()), Some("view.zoom_in"));
        assert_eq!(binding_for("global", &cmd('+', true)).map(|c| c.id.as_str()), Some("view.zoom_in"));
        assert_eq!(binding_for("global", &cmd('-', false)).map(|c| c.id.as_str()), Some("view.zoom_out"));
        assert_eq!(binding_for("global", &cmd('0', false)).map(|c| c.id.as_str()), Some("view.zoom_reset"));
        let plain_eq = KeyEvent { key: Key::Text("=".into()), mods: Mods::default() };
        assert_eq!(binding_for("inspector", &plain_eq).map(|c| c.id.as_str()), Some("inspector.zoom_in"));
        assert!(binding_for("global", &plain_eq).is_none(), "plain = stays for the inspector");
    }

    #[test]
    fn manifest_chords_match_key_events() {
        use rune::{Key, KeyEvent, Mods};
        let cmd_p = KeyEvent { key: Key::Command('p'), mods: Mods { cmd: true, ..Mods::default() } };
        assert!(chord_matches("cmd+p", &cmd_p));
        assert!(!chord_matches("cmd+k", &cmd_p));
        let alt_enter = KeyEvent { key: Key::Enter, mods: Mods { alt: true, ..Mods::default() } };
        assert!(chord_matches("alt+enter", &alt_enter));
        assert!(!chord_matches("enter", &alt_enter));
        // The web and non-mac hosts report Ctrl as the primary modifier too (`cmd`): a Ctrl
        // chord matches, while a bare key does not match with either modifier held.
        let web_ctrl_r = KeyEvent { key: Key::Text("r".into()), mods: Mods { cmd: true, ctrl: true, ..Mods::default() } };
        assert!(chord_matches("ctrl+r", &web_ctrl_r));
        assert!(!chord_matches("r", &web_ctrl_r));
        let web_ctrl_x = KeyEvent { key: Key::Command('x'), mods: Mods { cmd: true, ctrl: true, ..Mods::default() } };
        assert!(chord_matches(LEADER_PREFIX, &web_ctrl_x));
        let web_cmd_x = KeyEvent { key: Key::Command('x'), mods: Mods { cmd: true, ..Mods::default() } };
        assert!(!chord_matches(LEADER_PREFIX, &web_cmd_x), "⌘X stays Cut");
        // Quote selection: the period key and the shifted glyph a browser reports, with Cmd on
        // macOS or Ctrl as the primary modifier on the web/Linux/Windows.
        let shift = Mods { cmd: true, shift: true, ..Mods::default() };
        let web_shift = Mods { cmd: true, ctrl: true, shift: true, ..Mods::default() };
        for ev in [
            KeyEvent { key: Key::Command('.'), mods: shift },
            KeyEvent { key: Key::Command('>'), mods: shift },
            KeyEvent { key: Key::Text(">".into()), mods: shift },
            KeyEvent { key: Key::Text(".".into()), mods: web_shift },
        ] {
            assert_eq!(binding_for("global", &ev).map(|c| c.id.as_str()), Some("timeline.quote_selection"), "{ev:?}");
        }
        assert!(binding_for("global", &KeyEvent { key: Key::Command('.'), mods: Mods { cmd: true, ..Mods::default() } }).is_none(),
            "the shortcut needs Shift");
    }

    #[test]
    fn provider_usage_accepts_ctrl_u_and_the_existing_gui_shortcut() {
        use rune::{Key, KeyEvent, Mods};
        let ctrl_u = KeyEvent { key: Key::Command('u'), mods: Mods { ctrl: true, ..Mods::default() } };
        let web_ctrl_u = KeyEvent { key: Key::Text("u".into()), mods: Mods { ctrl: true, cmd: true, ..Mods::default() } };
        let cmd_shift_u = KeyEvent { key: Key::Command('u'), mods: Mods { cmd: true, shift: true, ..Mods::default() } };
        for ev in [&ctrl_u, &web_ctrl_u, &cmd_shift_u] {
            assert_eq!(binding_for("global", ev).map(|c| c.id.as_str()), Some("app.usage"));
        }
    }

    #[test]
    fn ctrl_t_cycles_effort() {
        use rune::{Key, KeyEvent, Mods};
        let ctrl_t = KeyEvent { key: Key::Command('t'), mods: Mods { ctrl: true, ..Mods::default() } };
        let web_ctrl_t = KeyEvent { key: Key::Text("t".into()), mods: Mods { ctrl: true, cmd: true, ..Mods::default() } };
        for ev in [&ctrl_t, &web_ctrl_t] {
            assert_eq!(binding_for("global", ev).map(|c| c.id.as_str()), Some("model.effort_cycle"));
        }
    }

    #[test]
    fn the_ctrl_x_leader_runs_manifest_leader_keys_for_three_seconds() {
        use rune::{Key, KeyEvent, Mods};
        let plain = |k: Key| KeyEvent { key: k, mods: Mods::default() };
        let ctrl_x = KeyEvent { key: Key::Command('x'), mods: Mods { ctrl: true, ..Mods::default() } };
        assert!(chord_matches(LEADER_PREFIX, &ctrl_x));
        let run = |key: Key| leader_action(&plain(key), LEADER_SECS - 0.1);
        assert_eq!(run(Key::Text("m".into())), Some(LeaderAction::Run("model.change")));
        assert_eq!(run(Key::Text("t".into())), Some(LeaderAction::Run("model.effort")));
        assert_eq!(run(Key::Text("n".into())), Some(LeaderAction::Run("session.new")));
        assert_eq!(run(Key::Text("o".into())), Some(LeaderAction::Run("session.switch")));
        assert_eq!(run(Key::Text("b".into())), Some(LeaderAction::Run("session.switch")));
        assert_eq!(run(Key::Text("\\".into())), Some(LeaderAction::Run("layout.split_right")));
        assert_eq!(leader_action(&plain(Key::Escape), LEADER_SECS - 0.1), Some(LeaderAction::Cancel));
        assert_eq!(leader_action(&plain(Key::Text("q".into())), LEADER_SECS - 0.1), Some(LeaderAction::Cancel));
        assert_eq!(leader_action(&plain(Key::Text("m".into())), 0.0), None, "the window elapsed");
        // Every leader key names a command Rune implements, so none arms and then does nothing.
        for c in all().iter().filter(|c| !c.leader.is_empty()) {
            assert!(implemented(&c.id), "{} has leader keys but is not implemented", c.id);
        }
    }

    #[test]
    fn session_exports_the_markdown_transcript_url_and_new_commands_are_implemented() {
        assert_eq!(export_url_at("http://127.0.0.1:9/", "s1"), "http://127.0.0.1:9/api/session/s1/export?format=markdown&scope=session");
        for id in ["session.export", "session.handoff", "session.open_origin", "session.worktree_info",
            "waiting.go_to", "session.send", "composer.steer", "composer.queue", "composer.interrupt_send",
            "composer.newline", "composer.paste", "git.stage", "git.unstage", "git.open_diff",
            "git.commit_amend", "git.stage_all", "git.unstage_all", "git.sync", "git.stash", "git.stash_untracked", "git.output", "git.checkout_remote"] {
            assert!(implemented(id), "{id} is not implemented");
        }
    }

    #[test]
    fn question_waits_lock_the_composer_and_other_session_waits_are_listed() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        let session = |id: &str| crate::model::Session { id: id.into(), project_id: "p1".into(), ..Default::default() };
        s.model.sessions.insert("s1".into(), session("s1"));
        s.model.sessions.insert("s2".into(), session("s2"));
        s.model.select(Some("s1".into()));
        let question = |id: &str, sid: &str| crate::model::Question { id: id.into(), session_id: sid.into(), call_id: String::new(), items: Vec::new() };
        s.model.questions.insert("q1".into(), question("q1", "s2"));
        assert!(!question_locked(&s), "a question in another tree does not lock this composer");
        assert_eq!(other_waits(&s), ["s2"], "the other waiting session is reachable");
        s.model.select(None);
        assert_eq!(other_waits(&s), ["s2"], "it is reachable from a new-session draft too");
        s.model.select(Some("s1".into()));
        s.model.questions.insert("q2".into(), question("q2", "s1"));
        s.wait_idx = waits(&s).iter().position(|w| matches!(w, Wait::Question(id) if id == "q2")).unwrap();
        assert!(question_locked(&s));
    }

    #[test]
    fn diff_change_keys_are_rune_only_f7_and_shift_f7() {
        use rune::{Key, KeyEvent, Mods};
        let f7 = KeyEvent { key: Key::Function(7), mods: Mods::default() };
        let shift_f7 = KeyEvent { key: Key::Function(7), mods: Mods { shift: true, ..Mods::default() } };
        assert_eq!(binding_for("diff", &f7).map(|c| c.id.as_str()), Some("diff.next_change"));
        assert_eq!(binding_for("diff", &shift_f7).map(|c| c.id.as_str()), Some("diff.prev_change"));
        assert!(binding_for("timeline", &f7).is_none(), "F7 stays free for the TUI's @path insertion");
    }

    #[test]
    fn context_bindings_come_from_the_manifest() {
        use rune::{Key, KeyEvent, Mods};
        let plain = |k: Key| KeyEvent { key: k, mods: Mods::default() };
        let ident = |id: &str| binding_for("inspector", &plain(Key::Text(id.into()))).map(|c| c.id.as_str());
        // The inspector's single-key map, all of it from `key_context = "inspector"`.
        assert_eq!(ident("1"), Some("inspector.view_timing"));
        assert_eq!(ident("2"), Some("inspector.view_conversation"));
        assert_eq!(ident("5"), Some("inspector.view_raw"));
        assert_eq!(ident("["), Some("inspector.session_prev"));
        assert_eq!(ident("]"), Some("inspector.session_next"));
        assert_eq!(ident("="), Some("inspector.zoom_in"));
        assert_eq!(ident("z"), Some("inspector.fit"));
        assert_eq!(binding_for("inspector", &plain(Key::Enter)).map(|c| c.id.as_str()), Some("inspector.expand"));
        // A context does not answer another context's keys.
        assert_eq!(ident("q"), None);
        assert!(binding_for("global", &plain(Key::Text("2".into()))).is_none());
        // Manager chords are global's, and reach the dispatcher by their manifest chord.
        let talk = KeyEvent { key: Key::Command(' '), mods: Mods { cmd: true, shift: true, ..Mods::default() } };
        assert_eq!(binding_for("global", &talk).map(|c| c.id.as_str()), Some("manager.talk"));
        let cancel = KeyEvent { key: Key::Command('c'), mods: Mods { cmd: true, shift: true, ..Mods::default() } };
        assert_eq!(binding_for("global", &cancel).map(|c| c.id.as_str()), Some("manager.turn_cancel"));
        let stop = KeyEvent { key: Key::Command('s'), mods: Mods { cmd: true, shift: true, ..Mods::default() } };
        assert_eq!(binding_for("global", &stop).map(|c| c.id.as_str()), Some("manager.speech_stop"));
        assert_eq!(binding_for("manager.card", &plain(Key::Text(" ".into()))).map(|c| c.id.as_str()), Some("manager.card_mic"));
        // Every inspector binding in the manifest is a command Rune implements.
        for c in all().iter().filter(|c| c.context == "inspector" && c.key.is_some()) {
            assert!(implemented(&c.id), "{} is bound in the inspector but not implemented", c.id);
        }
        // The remaining `nsh` contexts Rune now dispatches by focus target.
        let chord = |c: char, m: Mods| KeyEvent { key: Key::Command(c), mods: m };
        assert_eq!(binding_for("global", &chord('g', Mods { cmd: true, ..Mods::default() })).map(|c| c.id.as_str()), Some("turn.go_to"));
        assert_eq!(binding_for("timeline", &plain(Key::Left)).map(|c| c.id.as_str()), Some("nav.root"));
        assert_eq!(binding_for("timeline", &chord(']', Mods { cmd: true, ..Mods::default() })).map(|c| c.id.as_str()), Some("turn.next"));
        assert_eq!(binding_for("timeline", &chord('[', Mods { cmd: true, ..Mods::default() })).map(|c| c.id.as_str()), Some("turn.prev"));
        assert!(binding_for("timeline", &KeyEvent { key: Key::Up, mods: Mods { alt: true, ..Mods::default() } }).is_none(),
            "alt+up is no longer previous turn");
        assert_eq!(binding_for("timeline", &KeyEvent { key: Key::Down, mods: Mods { cmd: true, ..Mods::default() } }).map(|c| c.id.as_str()), Some("session.jump_latest"));
        assert!(binding_for("sidebar.sessions", &chord('f', Mods { cmd: true, shift: true, ..Mods::default() })).is_none());
        assert_eq!(binding_for("global", &chord('f', Mods { cmd: true, shift: true, ..Mods::default() })).map(|c| c.id.as_str()), Some("editor.find_in_files"));
        assert_eq!(binding_for("sidebar.projects", &KeyEvent { key: Key::Up, mods: Mods { alt: true, ..Mods::default() } }).map(|c| c.id.as_str()), Some("project.move_up"));
        assert_eq!(binding_for("composer", &chord('d', Mods { cmd: true, shift: true, ..Mods::default() })).map(|c| c.id.as_str()), Some("voice.dictate"));
        assert_eq!(binding_for("tool", &plain(Key::Text("i".into()))).map(|c| c.id.as_str()), Some("tool.open_inspector"));
        assert_eq!(binding_for("tool", &plain(Key::Enter)).map(|c| c.id.as_str()), Some("tool.expand_toggle"));
        assert_eq!(binding_for("tool", &plain(Key::Text("r".into()))).map(|c| c.id.as_str()), Some("tool.raw_toggle"));
        assert_eq!(binding_for("tool", &plain(Key::Text("o".into()))).map(|c| c.id.as_str()), Some("tool.show_all_output"));
        assert_eq!(binding_for("turn", &plain(Key::Text(" ".into()))).map(|c| c.id.as_str()), Some("turn.fold_toggle"));
        assert_eq!(binding_for("waiting", &plain(Key::Enter)).map(|c| c.id.as_str()), Some("waiting.allow_once"));
        assert_eq!(binding_for("waiting", &chord(']', Mods { cmd: true, shift: true, ..Mods::default() })).map(|c| c.id.as_str()), Some("waiting.next"));
        assert_eq!(binding_for("waiting", &chord('[', Mods { cmd: true, shift: true, ..Mods::default() })).map(|c| c.id.as_str()), Some("waiting.prev"));
        for id in ["nav.root", "session.search", "session.jump_latest", "project.move_up", "project.move_down", "voice.dictate",
            "tool.open_inspector", "tool.expand_toggle", "tool.raw_toggle", "tool.show_all_output", "turn.fold_toggle",
            "waiting.go_to", "waiting.allow_once", "waiting.allow_session", "waiting.deny", "waiting.deny_note", "waiting.submit_answers",
            "waiting.next", "waiting.prev", "waiting.scroll_up", "waiting.scroll_down", "waiting.focus", "terminal.focus_list",
            "turn.prev", "turn.next", "turn.go_to"] {
            assert!(implemented(id), "{id} is bound by context but not implemented");
        }
    }

    #[test]
    fn the_project_picker_starts_in_the_current_projects_parent() {
        assert_eq!(parent_directory("/Users/me/projects/thing"), Some("/Users/me/projects"));
        assert_eq!(parent_directory("/Users/me/projects/thing/"), Some("/Users/me/projects"));
        assert_eq!(parent_directory("/thing"), Some("/"));
        assert_eq!(parent_directory("/"), Some("/"));
        assert_eq!(parent_directory("relative"), None);
        assert_eq!(parent_directory(""), None);
    }
}
