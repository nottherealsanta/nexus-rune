//! The phone client's rules and state (plans/05 "Mobile scope"; plans/64 step 8): three tabs, a conversation
//! of messages and tool-group summaries, a read-only Files browser and a typed Manager chat. Pure rules live
//! here and are tested; the views are in `phone_ui.rs`. Ported from nexus-nsh/src/mobile.ts and
//! nexus-nsh/src/ui/mobile/*.

use std::collections::{HashMap, HashSet};

use std::cell::Cell;

use rune::{Live, Phase, ScrollAnchor, Spring, TextEdit, Tx};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::JsCast;
use serde_json::{Value, json};

use crate::app::State;
use crate::fmt;
use crate::model::{Approval, Message, Part};
use crate::net;
use crate::panes::encode;
use crate::rows::{self, ChildState, Item, Row};

/// The phone client replaces the desktop shell below this logical width (and on a landscape phone, whose
/// viewport is wider than this but whose shorter side is not).
pub const PHONE_MAX_WIDTH: f32 = 600.0;

/// The layout rule, pure and testable. A phone is: an iPhone in any orientation; any window narrower than
/// 600 px; or, on the web, a coarse/touch primary pointer whose viewport's shorter side is under 600 (a
/// landscape phone). An iPad is desktop, as NSH decides by idiom.
pub fn phone_layout(width: f32, height: f32, iphone: bool, web_touch: bool) -> bool {
    if iphone { return true; }
    if width <= 0.0 { return false; }
    if width < PHONE_MAX_WIDTH { return true; }
    web_touch && height > 0.0 && width.min(height) < PHONE_MAX_WIDTH
}

/// The window-only rule (`phone_layout` without platform idioms), kept for callers that have just a width.
pub fn is_phone(width: f32) -> bool { phone_layout(width, 0.0, false, false) }

/// Whether this process is an iPhone (not an iPad): the iOS host's `UIDevice.userInterfaceIdiom`, read through
/// the Objective-C runtime. Every other target is not an iPhone.
#[cfg(target_os = "ios")]
pub fn iphone() -> bool {
    use objc2::runtime::AnyClass;
    // UIUserInterfaceIdiomPhone is 0; pad is 1, mac 5, tv 2, watch 3, vision 6.
    unsafe {
        let Some(cls) = AnyClass::get(c"UIDevice") else { return false };
        let device: *mut objc2::runtime::AnyObject = objc2::msg_send![cls, currentDevice];
        let idiom: isize = objc2::msg_send![device, userInterfaceIdiom];
        idiom == 0
    }
}
#[cfg(not(target_os = "ios"))]
pub fn iphone() -> bool { false }

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Page { #[default] Sessions, Board, Manager, Settings, Conversation }

/// The four tabs, in order.
pub const TABS: [(Page, &str); 4] = [(Page::Sessions, "Sessions"), (Page::Board, "Board"), (Page::Manager, "Manager"), (Page::Settings, "Settings")];

/// The root tabs belong to the three sections, not to a conversation.
pub fn tab_bar_visible(page: Page) -> bool { page != Page::Conversation }

/// The shell's bottom inset: the tab bar carries the home-indicator inset itself; a conversation has no bar, so the
/// shell does, unless the software keyboard already covers that area.
pub fn shell_bottom_inset(page: Page, keyboard: f32, safe_bottom: f32) -> f32 {
    if page != Page::Conversation { return 0.0; }
    if keyboard > 0.0 { keyboard } else { safe_bottom }
}

/// The keyboard inset the phone shell pads with: the measured keyboard height, unchanged. A standalone iOS PWA's
/// form accessory bar (previous/next/✓) is already inside the measured height (seen on device 2026-12-10: adding
/// another 44 pt left that much empty space under the composer), so nothing is added for it.
pub fn keyboard_inset(measured: f32, ios_standalone: bool) -> f32 {
    let _ = ios_standalone;
    measured
}

/// A rightward drag from the left edge goes back: far enough and mostly horizontal.
pub fn swipe_back(dx: f32, dy: f32) -> bool { dx > 56.0 && dx > dy.abs() * 1.6 }

// ------------------------------------------------------------------------------------------ sessions

pub struct Section<T> { pub id: &'static str, pub title: &'static str, pub items: Vec<T> }

/// Needs you, Working, New since you looked and Earlier, each item once, in the order given; empty ones are left out.
pub fn sections<T>(items: Vec<T>, waiting: impl Fn(&T) -> bool, running: impl Fn(&T) -> bool, new: impl Fn(&T) -> bool) -> Vec<Section<T>> {
    let mut out = vec![
        Section { id: "needs", title: "Needs you", items: Vec::new() },
        Section { id: "running", title: "Working", items: Vec::new() },
        Section { id: "results", title: "New since you looked", items: Vec::new() },
        Section { id: "recent", title: "Earlier", items: Vec::new() },
    ];
    for it in items {
        let at = if waiting(&it) { 0 } else if running(&it) { 1 } else if new(&it) { 2 } else { 3 };
        out[at].items.push(it);
    }
    out.retain(|s| !s.items.is_empty());
    out
}

/// A session and everything below it.
pub fn tree(s: &State, id: &str) -> Vec<String> {
    let mut out = vec![id.to_owned()];
    let mut i = 0;
    while i < out.len() && out.len() < 512 {
        let kids: Vec<String> = s.model.children_of(&out[i]).iter().map(|c| c.id.clone()).collect();
        out.extend(kids);
        i += 1;
    }
    out
}

/// The approval a waiting session (or one of its subagents) asks for.
pub fn pending_approval<'a>(s: &'a State, id: &str) -> Option<&'a Approval> {
    let ids: HashSet<String> = tree(s, id).into_iter().collect();
    let mut found: Vec<&Approval> = s.model.approvals.values().filter(|a| ids.contains(&a.session_id)).collect();
    found.sort_by(|a, b| a.id.cmp(&b.id));
    found.into_iter().next()
}

/// Roots a phone lists: not archived, subagents only inside their parent, newest first, filtered by project and search.
pub fn listed(s: &State, query: &str) -> Vec<String> {
    let q = query.trim().to_lowercase();
    let mut v: Vec<&crate::model::Session> = s.model.sessions.values().filter(|x| {
        x.parent_id.is_none() && (s.show_archived || !x.archived)
            && if s.general { x.kind == "manager" } else {
                x.kind != "manager" && (s.phone.all_projects || s.project.as_ref().is_none_or(|p| *p == x.project_id))
            }
            && (q.is_empty() || x.title.to_lowercase().contains(&q))
    }).collect();
    let at = |x: &crate::model::Session| if x.last_user > 0.0 { x.last_user.max(x.updated) } else { x.updated };
    v.sort_by(|a, b| at(b).total_cmp(&at(a)).then(a.id.cmp(&b.id)));
    v.into_iter().map(|x| x.id.clone()).collect()
}

/// Pull to refresh: ask the event stream to reload the snapshot and show the brief refreshing state.
pub fn refresh_sessions(s: &mut State, clock: f64) {
    s.resync.store(true, std::sync::atomic::Ordering::SeqCst);
    s.phone.refreshing_until = clock + 0.9;
    s.model.bump();
}

/// Sessions in Needs you (roots, not archived): the Sessions tab's badge.
pub fn waiting_count(s: &State) -> usize {
    s.model.sessions.values().filter(|x| x.parent_id.is_none() && !x.archived && s.model.needs_you(&x.id)).count()
}

/// The root session other than the open one's that waits on you, for the mark beside Back (and how many wait).
pub fn other_waiting(s: &State) -> Option<(String, usize)> {
    let open = s.model.selected().map(|id| s.model.root_of(id).to_owned());
    let mut v: Vec<&crate::model::Session> = s.model.sessions.values()
        .filter(|x| x.parent_id.is_none() && !x.archived && Some(&x.id) != open.as_ref() && s.model.attention(&x.id)).collect();
    v.sort_by(|a, b| b.updated.total_cmp(&a.updated));
    v.first().map(|x| (x.id.clone(), v.len()))
}

// --------------------------------------------------------------------------------------- conversation

/// The session header's status word and whether it needs attention (`warning`), is live (`info`) or is quiet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone { Warning, Info, Muted }

pub fn status(waiting: bool, running: bool, archived: bool) -> (&'static str, Tone) {
    if waiting { ("Waiting for you", Tone::Warning) }
    else if running { ("Working", Tone::Info) }
    else { (if archived { "Archived" } else { "Idle" }, Tone::Muted) }
}

/// The rows a phone timeline keeps: user messages, agent replies, older-history control, error diagnostics, tool
/// groups (as one summary row, only when they hold a tool) and subagent cards. Thoughts and notices stay
/// on the desktop.
pub fn keeps(row: &Row) -> bool {
    match row {
        Row::User { .. } | Row::Pending { .. } | Row::Text { .. } | Row::Older { .. } | Row::Child { .. }
        | Row::Handoff { .. } | Row::Compacting { .. } | Row::Divider { .. } | Row::Footer { .. } => true,
        Row::Activity { items, .. } => items.iter().any(|i| matches!(i, Item::Tool(_))),
        Row::Diag { tone, .. } => *tone == rows::Tone::Error,
        Row::Notice { .. } | Row::Thought(_) => false,
    }
}

/// The word and tone of a subagent card.
pub fn child_status(state: ChildState) -> (&'static str, Tone) {
    match state {
        ChildState::Waiting => ("Needs you", Tone::Warning),
        ChildState::Failed => ("Failed", Tone::Warning),
        ChildState::Running => ("Working", Tone::Info),
        ChildState::Done => ("Done", Tone::Muted),
        ChildState::Idle => ("Idle", Tone::Muted),
    }
}

/// A tool group's summary row: what was done (`Ran 3 commands, read 1 file`), its `+N −M` diff, and the status word, in the
/// order the user acts on it: waiting outranks running.
pub struct GroupSummary { pub counts: String, pub add: usize, pub del: usize, pub failed: usize, pub word: &'static str, pub tone: Tone }

pub fn group_summary(items: &[Item], running: bool, waiting: bool) -> GroupSummary {
    let (mut add, mut del, mut failed) = (0, 0, 0);
    for it in items {
        if let Item::Tool(t) = it {
            if t.state == rows::ToolState::Error { failed += 1; }
            for l in t.diff.as_deref().unwrap_or_default().lines() {
                if l.starts_with('+') && !l.starts_with("+++") { add += 1; } else if l.starts_with('-') && !l.starts_with("---") { del += 1; }
            }
        }
    }
    let (word, tone) = if waiting && running { ("Waiting", Tone::Warning) } else if running { ("Working", Tone::Info) } else { ("Done", Tone::Muted) };
    GroupSummary { counts: done_text(items), add, del, failed, word, tone }
}

/// What the finished tools of a group did, in the order they first ran: `Read 4 files, searched twice`.
pub fn done_text(items: &[Item]) -> String {
    let mut done: Vec<(&str, usize, HashSet<String>)> = Vec::new();
    for item in items {
        let Item::Tool(t) = item else { continue };
        if t.state == rows::ToolState::Running { continue; }
        let kind = match t.name.as_str() {
            "write" | "patch" => "edit",
            "firecrawl" => "web_fetch",
            n @ ("bash" | "read" | "edit" | "code" | "ask" | "web_search" | "web_fetch") => n,
            _ => "",
        };
        let at = done.iter().position(|d| d.0 == kind).unwrap_or_else(|| { done.push((kind, 0, HashSet::new())); done.len() - 1 });
        done[at].1 += 1;
        // Reads and edits count the files they touch.
        let args: Value = serde_json::from_str(&t.args).unwrap_or(Value::Null);
        done[at].2.insert(args.get("path").or_else(|| args.get("file_path")).and_then(Value::as_str).map_or_else(|| t.id.clone(), str::to_owned));
    }
    let times = |n: usize| match n { 1 => "once".to_owned(), 2 => "twice".to_owned(), n => format!("{n} times") };
    let text = done.iter().map(|(kind, n, files)| match *kind {
        "bash" => format!("ran {}", fmt::plural(*n, "command")),
        "read" => format!("read {}", fmt::plural(files.len(), "file")),
        "edit" => format!("edited {}", fmt::plural(files.len(), "file")),
        "code" => format!("ran {}", fmt::plural(*n, "cell")),
        "ask" => format!("asked {}", fmt::plural(*n, "question")),
        "web_search" => format!("searched {}", times(*n)),
        "web_fetch" => format!("read {}", fmt::plural(*n, "page")),
        _ => format!("used {}", fmt::plural(*n, "tool")),
    }).collect::<Vec<_>>().join(", ");
    rows::capitalise(&text)
}

/// What the newest running tool is doing, for the one live line: `Editing phone_connect.rs`.
pub fn doing(items: &[Item]) -> Option<String> {
    let t = items.iter().rev().find_map(|i| match i { Item::Tool(t) if t.state == rows::ToolState::Running => Some(t), _ => None })?;
    let args: Value = serde_json::from_str(&t.args).unwrap_or(Value::Null);
    let arg = |keys: &[&str]| keys.iter().find_map(|k| args.get(*k).and_then(Value::as_str)).map(one_line).filter(|v| !v.is_empty());
    let file = || arg(&["path", "file_path"]).map(|p| p.trim_end_matches('/').rsplit('/').next().unwrap_or_default().to_owned());
    let (verb, what) = match t.name.as_str() {
        "bash" => ("Running", arg(&["command", "cmd"])),
        "read" => ("Reading", file()),
        "edit" | "patch" | "write" => ("Editing", file()),
        "web_search" => ("Searching", arg(&["query"])),
        "web_fetch" | "firecrawl" => ("Reading", arg(&["url"])),
        other => return Some(format!("Using {}", rows::verb(other))),
    };
    Some(match what { Some(what) => format!("{verb} {what}"), None => format!("{verb}…") })
}

fn one_line(s: &str) -> String {
    let lines: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).collect();
    match lines.len() { 0 => String::new(), 1 => lines[0].trim().to_owned(), _ => format!("{} …", lines[0].trim()) }
}

/// One line for the compact approval card: Core's reason, else the command, path or first argument the tool wants.
pub fn compact_approval(a: &Approval) -> String {
    let reason = a.reason.as_deref().unwrap_or_default().trim();
    if !reason.is_empty() { return one_line(reason); }
    one_line(&primary_argument(a))
}

/// The argument that says what the tool acts on: the command, the patch's first file, a path and so on.
fn primary_argument(a: &Approval) -> String {
    let arg = |keys: &[&str]| keys.iter().find_map(|k| a.args.get(*k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned));
    let line = match a.tool.as_str() {
        "bash" => arg(&["command", "cmd"]),
        "patch" => a.args.get("patch").and_then(Value::as_str).and_then(|p| p.lines().find_map(|l| {
            ["*** Update File: ", "*** Add File: ", "*** Delete File: "].iter().find_map(|pre| l.strip_prefix(pre)).map(|f| f.trim().to_owned())
        })).or_else(|| arg(&["path"])),
        _ => arg(&["path", "file_path", "url", "query", "name"]),
    };
    let line = line.unwrap_or_else(|| match a.args.as_object().and_then(|o| o.values().next()) {
        Some(Value::String(x)) => x.clone(),
        Some(Value::Null) | None => String::new(),
        Some(v) => v.to_string(),
    });
    line
}

/// Core's reason for asking, on one line.
pub fn approval_reason(a: &Approval) -> Option<String> {
    Some(one_line(a.reason.as_deref().unwrap_or_default())).filter(|r| !r.is_empty())
}

/// What is literally being authorized, never the reason: the whole command, every file a patch touches, or the
/// primary argument.
pub fn approval_literal(a: &Approval) -> String {
    if a.tool == "patch" {
        let files: Vec<String> = a.args.get("patch").and_then(Value::as_str).unwrap_or_default().lines()
            .filter_map(|l| l.strip_prefix("*** ").and_then(|l| l.split_once(" File: ")).map(|(op, f)| format!("{op} {}", f.trim())))
            .collect();
        if !files.is_empty() { return files.join("\n"); }
    }
    primary_argument(a).trim_end().to_owned()
}

/// Every argument the client holds for an approval: the command or patch as written, then any others by name.
pub fn approval_arguments(a: &Approval) -> String {
    let show = |v: &Value| v.as_str().map_or_else(|| v.to_string(), |s| s.trim_end().to_owned());
    let Some(args) = a.args.as_object() else { return if a.args.is_null() { String::new() } else { show(&a.args) } };
    let main = match a.tool.as_str() { "bash" => ["command", "cmd"].iter().find(|k| args.contains_key(**k)).copied(), "patch" => Some("patch"), _ => None };
    let main = main.filter(|k| args.contains_key(*k));
    let mut lines: Vec<String> = main.map(|k| show(&args[k])).into_iter().collect();
    lines.extend(args.iter().filter(|(k, _)| Some(k.as_str()) != main).map(|(k, v)| format!("{k}: {}", show(v))));
    lines.join("\n")
}

/// The first `max` screen lines of monospace `text` at `cols` characters a line, and how many lines are left out.
pub fn clip_lines(text: &str, cols: usize, max: usize) -> (String, usize) {
    let cols = cols.max(1);
    let mut lines = Vec::new();
    for line in text.lines() {
        let chars: Vec<char> = line.chars().collect();
        let mut rest = &chars[..];
        // Break after a space where there is one, so a word is split only when it is longer than a line.
        while rest.len() > cols {
            let cut = rest[..cols].iter().rposition(|c| *c == ' ').map_or(cols, |i| i + 1);
            lines.push(rest[..cut].iter().collect::<String>());
            rest = &rest[cut..];
        }
        lines.push(rest.iter().collect());
    }
    let hidden = lines.len().saturating_sub(max);
    lines.truncate(max);
    (lines.join("\n"), hidden)
}

/// The composer's agent: its first three letters (`Bui`).
pub fn agent_label(agent: &str) -> String {
    if agent == "manager" { return "Manager".into(); }
    rows::capitalise(agent).chars().take(3).collect()
}

/// The composer's effort in two or three characters.
pub fn effort_short(effort: &str) -> String {
    match effort {
        "" | "default" => "def".into(),
        "minimal" => "min".into(),
        "low" => "low".into(),
        "medium" => "med".into(),
        "high" => "hi".into(),
        "xhigh" => "xhi".into(),
        "max" => "max".into(),
        "none" => "off".into(),
        e => e.chars().take(3).collect(),
    }
}

// ---------------------------------------------------------------------------------------- commands

/// Commands that reach a desktop surface; a phone neither lists nor runs them (also from the palette and keys).
const DESKTOP_PREFIXES: &[&str] = &["terminal.", "inspector.", "editor.", "git.", "file.", "files.", "tool.", "copy.tool_", "layout.", "recorder."];
const DESKTOP_IDS: &[&str] = &[
    "app.open_inspector", "session.open_inspector", "app.onboarding", "onboarding.back", "app.usage", "app.help_keys", "palette.open",
    "sidebar.left.toggle", "sidebar.right.toggle", "sidebar.tab.sessions", "sidebar.tab.files", "sidebar.tab.git", "sidebar.focus",
    "session.worktrees", "session.worktree_info", "session.worktree.integrate", "session.resources", "session.subagents", "session.change_directory", "session.wire_toggle",
    "session.tab_close", "session.tab_next", "session.tab_prev", "session.export", "session.copy_id", "session.switch", "session.search",
    "project.overview", "project.move_up", "project.move_down", "project.status.current", "project.status.passive",
    "project.status.inactive", "project.remove", "project.add",
    "timeline.detail_cycle", "turn.fold_toggle", "turn.fold_all_but_last", "turn.unfold_all", "composer.attach", "composer.mention",
    "tools.configure", "skills.configure", "skills.learn", "mcp.configure", "manager.open_session", "manager.all_sessions", "manager.context", "search.start",
    "browser.download", "browser.clear", "automations.open", "schedule.open", "scheduled.open", "sessions.automation_filter", "notifications.open", "attention.open", "voice.dictate",
];
pub const UNAVAILABLE: &str = "Not available on a phone: use Nexus on a desktop or the web.";

pub fn desktop_only(id: &str) -> bool { DESKTOP_IDS.contains(&id) || DESKTOP_PREFIXES.iter().any(|p| id.starts_with(p)) }

/// The Settings sections a phone shows (manifest order) and, for a non-page section, the rows it keeps.
pub fn mobile_sections() -> Vec<String> {
    let m = &crate::commands::manifest()["settings"]["mobile"]["sections"];
    let keep: Vec<&str> = m.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    crate::commands::manifest()["settings"]["section"].as_array().into_iter().flatten()
        .filter_map(|x| x["id"].as_str()).filter(|id| keep.contains(id)).map(str::to_owned).collect()
}

pub fn mobile_row(id: &str) -> bool {
    crate::commands::manifest()["settings"]["mobile"]["rows"].as_array().into_iter().flatten().filter_map(Value::as_str).any(|r| r == id)
}

// ------------------------------------------------------------------------------------------ files

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Touch { Edited, Written, Added, Deleted, Moved }

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Touched { pub path: String, pub kind: Touch, pub order: usize, pub outside: bool }

/// `/work/demo/src/a.rs` under `/work/demo` is `src/a.rs`; `./x` is `x`; a path elsewhere stays absolute.
pub fn workspace_path(path: &str, directory: &str) -> (String, bool) {
    let mut p = path.trim().replace('\\', "/");
    let root = directory.replace('\\', "/");
    let root = root.trim_end_matches('/');
    if p.starts_with('/') {
        match p.strip_prefix(&format!("{root}/")).filter(|_| !root.is_empty()) {
            Some(rest) => p = rest.to_owned(),
            None => return (p, true),
        }
    }
    while let Some(rest) = p.strip_prefix("./") { p = rest.to_owned(); }
    let outside = p == ".." || p.starts_with("../");
    (p, outside)
}

fn patch_ops(text: &str) -> Vec<(Touch, String, Option<String>)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        if let Some(f) = l.strip_prefix("*** Add File: ") { out.push((Touch::Added, f.trim().to_owned(), None)); }
        else if let Some(f) = l.strip_prefix("*** Delete File: ") { out.push((Touch::Deleted, f.trim().to_owned(), None)); }
        else if let Some(f) = l.strip_prefix("*** Update File: ") {
            if let Some(to) = lines.get(i + 1).and_then(|n| n.strip_prefix("*** Move to: ")) { out.push((Touch::Moved, to.trim().to_owned(), Some(f.trim().to_owned()))); i += 1; }
            else { out.push((Touch::Edited, f.trim().to_owned(), None)); }
        }
        i += 1;
    }
    out
}

/// The files a session changed, latest change first, from its successful `edit`, `write` and `patch` calls.
pub fn touched_files(messages: &[Message], directory: &str) -> Vec<Touched> {
    let mut failed = HashSet::new();
    let mut done = HashSet::new();
    for m in messages {
        for p in &m.parts {
            if let Part::ToolResult { call_id, is_error, .. } = p {
                done.insert(call_id.as_str());
                if *is_error { failed.insert(call_id.as_str()); }
            }
        }
    }
    let mut by_path: Vec<Touched> = Vec::new();
    let mut order = 0;
    let mut touch = |raw: &str, kind: Touch| {
        let (path, outside) = workspace_path(raw, directory);
        if path.is_empty() { return; }
        by_path.retain(|t| t.path != path);
        by_path.push(Touched { path, kind, order, outside });
        order += 1;
    };
    for m in messages.iter().filter(|m| m.role == "assistant") {
        for p in &m.parts {
            let Part::ToolCall { id, name, arguments } = p else { continue };
            if id.is_empty() || !done.contains(id.as_str()) || failed.contains(id.as_str()) { continue; }
            let Ok(args) = serde_json::from_str::<Value>(arguments) else { continue };
            match name.as_str() {
                "edit" | "write" => if let Some(path) = args.get("path").and_then(Value::as_str) {
                    touch(path, if name == "edit" { Touch::Edited } else { Touch::Written });
                },
                "patch" => if let Some(patch) = args.get("patch").and_then(Value::as_str) {
                    for (kind, path, from) in patch_ops(patch) {
                        if let Some(f) = from { touch(&f, Touch::Deleted); }
                        touch(&path, kind);
                    }
                },
                _ => {}
            }
        }
    }
    by_path.sort_by(|a, b| b.order.cmp(&a.order));
    by_path
}

pub fn parent_of(dir: &str) -> String {
    match dir.rsplit_once('/') { Some((p, _)) => p.to_owned(), None => String::new() }
}

pub fn join(dir: &str, name: &str) -> String { if dir.is_empty() { name.to_owned() } else { format!("{dir}/{name}") } }

/// Lines the viewer shows before "Show more".
pub const VIEW_PAGE_LINES: usize = 400;

#[derive(Clone, Debug)]
pub struct Entry { pub name: String, pub dir: bool }

/// What the Files surface shows: the list at `dir`, or the file `path`.
#[derive(Default)]
pub struct Files {
    pub open: bool,
    pub dir: String,
    pub path: Option<String>,
    pub query: TextEdit,
    pub pages: usize,
    pub listing: HashMap<(String, String), Result<Vec<Entry>, String>>,
    pub found: HashMap<(String, String), Result<Vec<String>, String>>,
    pub content: HashMap<(String, String), Result<String, String>>,
}

impl Files {
    /// Back: viewer to list, a folder to its parent, the root (or a search) to the session. Returns false when closed.
    pub fn back(&mut self) -> bool {
        if self.path.is_some() { self.path = None; }
        else if !self.dir.is_empty() && self.query.text.trim().is_empty() { self.dir = parent_of(&self.dir); }
        else { self.open = false; return false; }
        true
    }
}

/// What the viewer says when a file cannot be shown.
pub fn read_failure(error: &str) -> String {
    let e = error.to_lowercase();
    if e.contains("not_text") || e.contains("binary") || e.contains("utf-8") || e.contains("1 mib") || e.contains("415") {
        "This file is binary, not UTF-8 text, or larger than 1 MiB, so it cannot be shown.".into()
    } else if e.contains("404") || e.contains("not found") || e.contains("no such") {
        "This file no longer exists in the session's workspace: it was deleted or moved.".into()
    } else { error.to_owned() }
}

pub fn open_files(s: &mut State) {
    s.phone.scrolls.retain(|key, _| !key.starts_with("files-"));
    s.phone.files = Files { open: true, pages: 1, ..Files::default() };
    load_dir(s, String::new());
}

fn project_and_session(s: &State) -> Option<(String, String)> {
    let id = s.model.selected()?.to_owned();
    let project = s.model.sessions.get(&id)?.project_id.clone();
    Some((project, id))
}

pub fn load_dir(s: &mut State, dir: String) {
    let Some((project, sid)) = project_and_session(s) else { return };
    let path = format!("/api/project/{project}/files?path={}&session={sid}", encode(&dir));
    net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
        let listing = r.map(|v| {
            let mut e: Vec<Entry> = v["entries"].as_array().into_iter().flatten()
                .filter(|e| e.get("kind").and_then(Value::as_str) != Some("symlink"))
                .map(|e| Entry { name: e.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(), dir: e.get("kind").and_then(Value::as_str) == Some("directory") })
                .filter(|e| e.name != ".git").collect();
            e.sort_by(|a, b| b.dir.cmp(&a.dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
            e
        });
        s.phone.files.listing.insert((sid, dir), listing);
    });
}

pub fn search_files(s: &mut State) {
    let q = s.phone.files.query.text.trim().to_owned();
    let Some((project, sid)) = project_and_session(s) else { return };
    if q.is_empty() { return; }
    let path = format!("/api/project/{project}/files/search?q={}&limit=50&session={sid}", encode(&q));
    net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| {
        s.phone.files.found.insert((sid, q), r.map(|v| v["paths"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()));
    });
}

pub fn open_file(s: &mut State, path: String) {
    let Some((project, sid)) = project_and_session(s) else { return };
    s.phone.files.path = Some(path.clone());
    s.phone.files.pages = 1;
    let q = format!("/api/project/{project}/file?path={}&session={sid}", encode(&path));
    net::send(&s.handle, "GET", q, None, move |s: &mut State, r, _| {
        let r = r.map(|v| v.get("content").and_then(Value::as_str).unwrap_or_default().to_owned()).map_err(|e| read_failure(&e));
        s.phone.files.content.insert((sid, path), r);
    });
}

/// Share the open file: the system share sheet with the file itself when the platform has one (iOS shows the
/// Files sheet), else the browser's `navigator.share` with the text, else a notice.
pub fn share_file(s: &mut State, tx: &mut Tx, path: &str, text: &str) {
    let name = path.rsplit('/').next().unwrap_or(path);
    #[cfg(target_arch = "wasm32")]
    {
        let _ = tx;
        if !web_share(name, text) { s.notice = Some("Sharing is not available in this browser.".into()); }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let directory = s.model.selected().and_then(|id| s.model.sessions.get(id)).map(|x| x.directory.clone()).unwrap_or_default();
        let file = std::path::Path::new(path);
        let absolute = if file.is_absolute() { file.to_path_buf() } else { std::path::Path::new(&directory).join(file) };
        let mut share = rune::Share::new().title(name).text(text);
        if absolute.is_file() { share = share.file(absolute); }
        tx.share(share, "share", |s: &mut State, result, _| {
            if let Err(e) = result { s.notice = Some(format!("Share failed: {e}")); }
        });
    }
}

/// `navigator.share({title, text})`, when the browser has it (called through `Reflect`, which needs no web-sys feature).
#[cfg(target_arch = "wasm32")]
fn web_share(title: &str, text: &str) -> bool {
    use js_sys::{Function, Object, Reflect};
    let Some(w) = web_sys::window() else { return false };
    let Ok(nav) = Reflect::get(&w, &"navigator".into()) else { return false };
    let Ok(share) = Reflect::get(&nav, &"share".into()) else { return false };
    let Some(f) = share.dyn_ref::<Function>() else { return false };
    let data = Object::new();
    let _ = Reflect::set(&data, &"title".into(), &title.into());
    let _ = Reflect::set(&data, &"text".into(), &text.into());
    f.call1(&nav, &data).is_ok()
}

// -------------------------------------------------------------------------------------------- state

/// Which pages have content scrolled under their header: only then does the header show its hairline.
#[derive(Default)]
pub struct Under { pub settings: bool, pub files: bool }

#[derive(Default)]
pub struct Phone {
    pub under: Under,
    pub sheet: crate::phone_sheet::Sheet,
    pub page: Page,
    /// Settings drilled into one section (a pushed page).
    pub settings_page: Option<String>,
    pub usage: crate::phone_usage::PhoneUsage,
    pub query: TextEdit,
    pub all_projects: bool,
    /// The Sessions filter line holds the search field.
    pub search_open: bool,
    /// The sheet that chooses which project's sessions the list shows.
    pub project_menu: bool,
    pub files: Files,
    /// The long-press Send choice (Queue / Interrupt and send) is showing.
    pub send_choice: bool,
    /// Pull-to-refresh finished its visible spin at this wall-clock second.
    pub refreshing_until: f64,
    pub manager: ManagerChat,
    /// The Connect/pairing screen and Web Push's state.
    pub connect: crate::phone_connect::Connect,
    pub push: crate::phone_push::Push,
    /// Web only: the software keyboard's height above the layout viewport, and whether this page is an installed
    /// iOS home-screen app (`web_shell` keeps both current from `visualViewport`).
    pub web_keyboard: f32,
    pub ios_standalone: bool,
    /// Page push/back motion and the offsets pages return to.
    pub motion: Motion,
    pub scrolls: HashMap<String, f32>,
    /// The Sessions list's visible row and its place in the viewport, kept across pages.
    pub sessions_anchor: Option<ScrollAnchor>,
    /// The Board list's visible row and its place in the viewport, kept across pages.
    pub board_anchor: Option<ScrollAnchor>,
    /// The New ticket sheet's project chooser is open.
    pub ticket_project_menu: bool,
    /// A conversation opened from a ticket returns to that ticket on Back.
    pub from_ticket: bool,
    /// A conversation's kept offset, applied again once its rows are laid out: its windowed list
    /// mounts in that commit and would otherwise start at its end.
    pub restoring: Option<(String, f32)>,
    /// The parent conversation a subagent was opened from, drawn under it while backing out.
    pub parent_view: Option<crate::model::View>,
}

// ------------------------------------------------------------------------------------------- motion

/// A root page scrolled: remember where. Nothing on the page depends on it, so the view is not rebuilt.
pub fn root_scrolled(s: &mut State, page: Page, offset: f32, tx: &mut Tx) {
    s.phone.scrolls.insert(memory_key(&Route::Root(page)), offset);
    if page == Page::Sessions && route(s) == Route::Root(Page::Sessions) { s.phone.sessions_anchor = None; }
    if page == Page::Board && route(s) == Route::Root(Page::Board) { s.phone.board_anchor = None; }
    tx.live_only();
}

fn capture_anchors(s: &State, tx: &mut Tx) {
    match route(s) {
        Route::Root(Page::Sessions) => tx.read_anchor("sessions-rows", |s: &mut State, anchor, _| {
            s.phone.sessions_anchor = anchor.map(|(key, y)| ScrollAnchor::from_viewport_offset(key, f64::from(y)));
        }),
        Route::Root(Page::Board) => tx.read_anchor("board-rows", |s: &mut State, anchor, _| {
            s.phone.board_anchor = anchor.map(|(key, y)| ScrollAnchor::from_viewport_offset(key, f64::from(y)));
        }),
        _ => {}
    }
}

/// A transcript scrolled: only a place above its end is kept, the end is followed.
pub fn timeline_scrolled(s: &mut State, offset: f32, max: f32) {
    let Some(id) = s.model.selected() else { return };
    let key = format!("timeline-{id}");
    if offset < max - 1.0 { s.phone.scrolls.insert(key, offset); } else { s.phone.scrolls.remove(&key); }
}

/// The transcript's room changed. A reader whom more room brought to the end (the keyboard closing) follows it again.
pub fn timeline_resized(s: &mut State, h: f32, tx: &mut Tx) {
    let Some(id) = s.model.selected() else { return };
    let key = format!("timeline-{id}");
    let before = s.rail.get("timeline").map_or(0.0, |m| m.view_h);
    let content = s.rail.get("timeline-content").map_or(0.0, |m| m.view_h);
    if before > 0.0 && h > before + 0.5 && s.phone.scrolls.get(&key).is_none_or(|y| y + h >= content - 1.0) {
        s.phone.scrolls.remove(&key);
        tx.scroll_to_bottom_instant("timeline");
    }
}

/// A pushed page scrolled.
pub fn page_scrolled(s: &mut State, key: String, offset: f32) { s.phone.scrolls.insert(key, offset); }

/// Push and back: critically damped, so it never overshoots.
pub const PUSH: Spring = Spring::smooth(0.3, 0.0);
/// How far the page underneath sits to the left, as a share of the width, and how much it is dimmed.
const UNDER_SHIFT: f32 = 0.3;
const DIM: f32 = 0.12;
/// A released drag completes past this share of the width, or with this rightward speed (points per second).
const COMPLETE_AT: f32 = 0.4;
const FLING: f32 = 500.0;

/// What a page shows, enough to draw the one that Back returns to.
#[derive(Clone, PartialEq, Debug)]
pub enum Route { Root(Page), Settings(String), Ticket(String), Conversation(Option<String>), Files { dir: String, path: Option<String> } }

/// The page on top: its offset, the page under it, the dimming between them, and (reduced motion) a crossfade
/// with an unseen probe that says when it is done. All are live: a frame of motion never rebuilds the view.
pub struct Motion {
    pub x: Live<[f32; 2]>,
    pub under: Live<[f32; 2]>,
    pub dim: Live<f32>,
    pub fade: Live<f32>,
    pub probe: Live<[f32; 2]>,
    pub moving: Option<Moving>,
    /// Where the moving value is: set for a finger, and each frame's drawn rect of the top page during a spring.
    pub drawn: f32,
    pub rect: Live<[f32; 4]>,
    /// The pages' width and left edge, written by the view.
    pub width: Cell<f32>,
    pub left: Cell<f32>,
}

impl Default for Motion {
    fn default() -> Self {
        Motion { x: Live::new([0.0; 2]), under: Live::new([0.0; 2]), dim: Live::new(0.0), fade: Live::new(1.0), probe: Live::new([0.0; 2]),
            moving: None, drawn: 0.0, rect: Live::new([0.0; 4]), width: Cell::new(390.0), left: Cell::new(0.0) }
    }
}

impl Motion {
    fn rest(&self) {
        self.x.snap([0.0; 2]);
        self.under.snap([0.0; 2]);
        self.dim.snap(0.0);
        self.fade.snap(1.0);
        self.probe.snap([0.0; 2]);
    }

    fn cancel(&mut self) {
        if self.moving.take().is_some() { self.rest(); }
    }

    /// Place the pages at `x` at once, for a finger.
    fn place(&mut self, x: f32) {
        let w = self.width.get().max(1.0);
        self.drawn = x;
        self.x.snap([x, 0.0]);
        self.under.snap([(x / w - 1.0) * UNDER_SHIFT * w, 0.0]);
        self.dim.snap((1.0 - x / w) * DIM);
    }

    /// Spring to `to`, starting at `v` points per second, held to what a critical spring takes without overshoot.
    fn aim(&self, from: f32, to: f32, v: f32) {
        let w = self.width.get().max(1.0);
        let limit = PUSH.omega() * (to - from).abs();
        let v = if to > from { v.min(limit) } else { v.max(-limit) };
        self.x.set_with_velocity([to, 0.0], [v, 0.0]);
        self.under.set_with_velocity([(to / w - 1.0) * UNDER_SHIFT * w, 0.0], [v * UNDER_SHIFT, 0.0]);
        self.dim.set_with_velocity((1.0 - to / w) * DIM, -v / w * DIM);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Moving {
    /// Arriving applies Back: until then the state still shows the page that is leaving.
    pub pop: bool,
    pub to: f32,
    /// The springs have their target; a push waits for its first frame off screen.
    pub armed: bool,
    pub reduced: bool,
    /// A finger holds the page: where the page was when it took hold, and whether it has moved it.
    pub held: Option<(f32, bool)>,
}

pub fn route(s: &State) -> Route {
    match s.phone.page {
        Page::Settings => s.phone.settings_page.clone().map_or(Route::Root(Page::Settings), Route::Settings),
        Page::Board if s.board.panel.open => s.board.panel.id.clone().map_or(Route::Root(Page::Board), Route::Ticket),
        Page::Conversation if s.phone.files.open => Route::Files { dir: s.phone.files.dir.clone(), path: s.phone.files.path.clone() },
        Page::Conversation => Route::Conversation(s.model.selected().map(str::to_owned)),
        page => Route::Root(page),
    }
}

fn parent_of_session(s: &State, id: &str) -> Option<String> {
    s.model.sessions.get(id).and_then(|x| x.parent_id.clone()).filter(|p| s.model.sessions.contains_key(p))
}

fn parent_session(s: &State) -> Option<String> { s.model.selected().and_then(|id| parent_of_session(s, id)) }

/// The page Back would show, or none on a tab's root.
pub fn back_route(s: &State) -> Option<Route> {
    let f = &s.phone.files;
    Some(match route(s) {
        Route::Root(_) => return None,
        Route::Settings(_) => Route::Root(Page::Settings),
        Route::Ticket(_) => Route::Root(Page::Board),
        Route::Files { dir, path: Some(_) } => Route::Files { dir, path: None },
        Route::Files { dir, .. } if !dir.is_empty() && f.query.text.trim().is_empty() => Route::Files { dir: parent_of(&dir), path: None },
        Route::Files { .. } => Route::Conversation(s.model.selected().map(str::to_owned)),
        Route::Conversation(_) => parent_session(s).map_or_else(
            || if s.phone.from_ticket && s.board.panel.open { match route_root_ticket(s) { Some(id) => Route::Ticket(id), None => Route::Root(Page::Sessions) } } else { Route::Root(Page::Sessions) },
            |p| Route::Conversation(Some(p))),
    })
}

fn route_root_ticket(s: &State) -> Option<String> { s.board.panel.id.clone() }

fn depth(s: &State) -> usize {
    let subagents = || std::iter::successors(parent_session(s), |p| parent_of_session(s, p)).take(32).count();
    match route(s) {
        Route::Root(_) => 0,
        Route::Settings(_) | Route::Ticket(_) => 1,
        Route::Conversation(_) => 1 + subagents() + usize::from(s.phone.from_ticket),
        Route::Files { dir, path } => 2 + subagents() + dir.split('/').filter(|p| !p.is_empty()).count() + usize::from(path.is_some()),
    }
}

fn reduced(s: &State) -> bool { s.system_reduced_motion.get() || crate::activity::config_reduced_motion(s.config.as_ref()) }

/// End any motion where it was going.
pub fn finish(s: &mut State, tx: &mut Tx) {
    let Some(moving) = s.phone.motion.moving.take() else { return };
    // The pages change places without Rune's own enter and exit fades.
    tx.instant();
    if moving.pop { back_now(s); }
    s.phone.motion.rest();
    restore(s, tx);
}

/// The new-session sheet is open: it lies over the Sessions list rather than sliding in as a page.
pub fn drafting(s: &State) -> bool { route(s) == Route::Conversation(None) }

/// Run a navigation the user tapped: a deeper page slides in over the one it came from.
pub fn push(s: &mut State, tx: &mut Tx, open: impl FnOnce(&mut State, &mut Tx)) {
    capture_anchors(s, tx);
    finish(s, tx);
    let before = depth(s);
    open(s, tx);
    if drafting(s) { s.phone.sheet.reset(); tx.animated(); }
    else if s.is_phone() && depth(s) > before {
        tx.instant();
        let reduced = reduced(s);
        let m = &mut s.phone.motion;
        let w = m.width.get();
        if reduced { m.fade.snap(0.0); m.probe.snap([w, 0.0]); m.drawn = w; } else { m.place(w); }
        m.moving = Some(Moving { pop: false, to: 0.0, armed: false, reduced, held: None });
    }
    restore(s, tx);
}

/// Back, animated: the state changes when the page has left.
pub fn pop(s: &mut State, tx: &mut Tx) {
    finish(s, tx);
    if back_route(s).is_none() { return; }
    if drafting(s) { tx.blur(); tx.animated(); return back(s); }
    tx.instant();
    tx.blur();
    s.phone.send_choice = false;
    let reduced = reduced(s);
    let m = &mut s.phone.motion;
    let w = m.width.get();
    m.drawn = 0.0;
    if reduced { m.fade.set(0.0); m.probe.set([w, 0.0]); } else { m.aim(0.0, w, 0.0); }
    m.moving = Some(Moving { pop: true, to: w, armed: true, reduced, held: None });
    restore(s, tx);
}

/// The moving layer was drawn with its value at `x`.
pub fn drawn(s: &mut State, x: f32, tx: &mut Tx) {
    let m = &mut s.phone.motion;
    m.drawn = x;
    match m.moving {
        Some(mut moving) if moving.held.is_none() && !moving.armed => {
            if moving.reduced { m.fade.set(1.0); m.probe.set([moving.to, 0.0]); } else { m.aim(x, moving.to, 0.0); }
            moving.armed = true;
            m.moving = Some(moving);
            tx.live_only();
        }
        Some(moving) if moving.held.is_none() && (x - moving.to).abs() < 0.5 => finish(s, tx),
        _ => tx.live_only(),
    }
}

/// A finger on the left edge, or on a page in motion.
pub fn drag(s: &mut State, d: &mut rune::Drag, tx: &mut Tx) {
    if d.phase == Phase::Up { return release(s, (!d.cancelled()).then_some(d.velocity[0]), tx); }
    let begins = d.phase == Phase::Move && d.dx > 6.0 && d.dx > d.dy.abs() * 1.2;
    if s.phone.motion.moving.is_none() {
        if !begins || back_route(s).is_none() || drafting(s) { return tx.live_only(); }
        tx.blur();
        s.phone.send_choice = false;
        let reduced = reduced(s);
        let m = &mut s.phone.motion;
        m.place(d.dx.min(m.width.get()));
        m.moving = Some(Moving { pop: false, to: 0.0, armed: true, reduced, held: Some((0.0, true)) });
        return restore(s, tx);
    }
    let m = &mut s.phone.motion;
    let Some(mut moving) = m.moving else { return };
    let w = m.width.get();
    match moving.held {
        Some((base, moved)) => {
            m.place((base + d.dx).clamp(0.0, w));
            moving.held = Some((base, moved || d.dx.abs() > 4.0));
        }
        // A touch takes over a page in motion where it is.
        None => {
            // A spring reports only where it rests; the painted rect has where it is now.
            let x = if !moving.reduced { (m.rect.get()[0] - m.left.get()).clamp(0.0, w) } else if moving.pop { w } else { 0.0 };
            moving.held = Some((x - d.dx, false));
            moving.armed = true;
            moving.reduced = false;
            m.fade.snap(1.0);
            m.place(x);
        }
    }
    m.moving = Some(moving);
    tx.live_only();
}

fn release(s: &mut State, velocity: Option<f32>, tx: &mut Tx) {
    let reduce = reduced(s);
    let m = &mut s.phone.motion;
    let Some(mut moving) = m.moving else { return };
    let Some((_, moved)) = moving.held.take() else { return };
    let (x, w, v) = (m.drawn, m.width.get(), velocity.unwrap_or(0.0));
    // A tap (or a cancelled touch) that moved nothing lets the page carry on.
    if moved {
        let complete = velocity.is_some() && (v > FLING || (x > w * COMPLETE_AT && v > -FLING));
        moving.pop = complete;
        moving.to = if complete { w } else { 0.0 };
    }
    m.moving = Some(moving);
    if reduce || (x - moving.to).abs() < 0.5 { return finish(s, tx); }
    m.aim(x, moving.to, v);
}

/// Put the pages on screen back where they were scrolled to, in the commit that mounts them.
pub fn restore(s: &mut State, tx: &mut Tx) {
    s.phone.restoring = None;
    let top = route(s);
    for route in [Some(top.clone()), s.phone.motion.moving.and_then(|_| back_route(s))].into_iter().flatten() {
        if let Some(key) = scroll_key(&route) && let Some(y) = s.phone.scrolls.get(&memory_key(&route)).copied() {
            // A transcript read above its end must not be pulled back down.
            if let Route::Conversation(Some(id)) = &route {
                tx.release_stick_bottom(key.clone());
                if route == top { s.phone.restoring = Some((id.clone(), y)); }
            }
            let anchor = if matches!(route, Route::Root(Page::Sessions)) {
                s.phone.sessions_anchor.as_ref().filter(|a| sessions_anchor_valid(s, &a.key)).cloned()
            } else if matches!(route, Route::Root(Page::Board)) {
                s.phone.board_anchor.as_ref().filter(|a| board_anchor_valid(s, &a.key)).cloned()
            } else { None };
            if let Some(anchor) = anchor { tx.scroll_to_anchor(anchor); } else { tx.scroll_to_instant(key, 0.0, y); }
        }
    }
}

fn board_anchor_valid(s: &State, key: &str) -> bool {
    if matches!(key, "b-needs" | "b-working" | "b-todo" | "b-done" | "b-show-all" | "board-empty") { return true; }
    let Some(list) = s.board.list.as_deref() else { return false };
    let (all, project) = crate::board::scope(s);
    let c = crate::board::columns(list, all, project, |v| crate::board::working(s, v));
    c.todo.iter().chain(c.progress.iter()).chain(c.done.iter()).any(|v| v["id"].as_str() == Some(key))
}

fn sessions_anchor_valid(s: &State, key: &str) -> bool {
    if matches!(key, "h-needs" | "h-results" | "h-running" | "h-recent" | "empty" | "lost") { return true; }
    let Some(x) = s.model.sessions.get(key) else { return false };
    x.parent_id.is_none() && (s.show_archived || !x.archived)
        && if s.general { x.kind == "manager" } else {
            x.kind != "manager" && (s.phone.all_projects || s.project.as_ref().is_none_or(|p| *p == x.project_id))
        }
}

/// The scroll viewport of a page, by the key the view gives it.
pub fn scroll_key(route: &Route) -> Option<String> {
    Some(match route {
        Route::Root(Page::Sessions | Page::Settings | Page::Board) => "list".into(),
        Route::Settings(id) => format!("body-{id}"),
        Route::Ticket(_) => "ticket-scroll".into(),
        Route::Files { dir, path: None } => format!("files-list-{dir}"),
        Route::Conversation(_) => "timeline".into(),
        _ => return None,
    })
}

/// The name a page's offset is kept under: the two roots share a viewport key.
pub fn memory_key(route: &Route) -> String {
    match route {
        Route::Root(page) => format!("root-{page:?}"),
        Route::Ticket(id) => format!("ticket-{id}"),
        Route::Conversation(id) => format!("timeline-{}", id.as_deref().unwrap_or_default()),
        other => scroll_key(other).unwrap_or_default(),
    }
}

/// The active tab or the title bar was tapped.
pub fn scroll_to_top(s: &State, tx: &mut Tx) {
    if let Some(key) = scroll_key(&route(s)) { tx.scroll_to(key, 0.0, 0.0); }
}

/// A tab press: the tab already showing goes to its top.
pub fn tab(s: &mut State, page: Page, tx: &mut Tx) {
    if matches!(route(s), Route::Root(_)) && route(s) != Route::Root(page) { capture_anchors(s, tx); }
    if route(s) == Route::Root(page) && s.phone.motion.moving.is_none() { return scroll_to_top(s, tx); }
    goto(s, page);
    restore(s, tx);
}

/// Open a session full screen above the Sessions tab.
pub fn open(s: &mut State, id: String) {
    // An open from anywhere else (a notification, a link) does not animate, and drops a motion under way.
    s.phone.motion.cancel();
    s.phone.files.open = false;
    s.phone.send_choice = false;
    s.phone.from_ticket = false;
    crate::phone_device::impact(crate::phone_device::Impact::Light);
    if parent_of_session(s, &id).is_some_and(|p| s.model.selected() == Some(p.as_str())) { s.phone.parent_view = s.model.view.clone(); }
    crate::app::open_session(s, id);
    s.phone.page = Page::Conversation;
    crate::app::load_shown(s);
}

/// Back from a conversation: Files first, then a subagent to its parent, a root session to Sessions.
pub fn back(s: &mut State) {
    if s.phone.motion.moving.is_some_and(|m| m.pop) { s.phone.motion.cancel(); back_now(s); }
    s.phone.motion.cancel();
    back_now(s);
}

fn back_now(s: &mut State) {
    s.phone.send_choice = false;
    if s.phone.page == Page::Board && s.board.panel.open {
        crate::board_panel::close(s);
        return;
    }
    if s.phone.page == Page::Settings && let Some(id) = s.phone.settings_page.take() {
        s.phone.scrolls.remove(&format!("body-{id}"));
        s.phone.under.settings = false;
        return;
    }
    if s.phone.files.open {
        // A folder left behind starts at its top the next time.
        if s.phone.files.path.is_none() { s.phone.scrolls.remove(&format!("files-list-{}", s.phone.files.dir)); }
        s.phone.files.back();
        return;
    }
    match parent_session(s) {
        Some(p) => open(s, p),
        None if s.phone.from_ticket && s.board.panel.open => {
            s.phone.from_ticket = false;
            crate::compose::leave_dictation(s);
            crate::app::leave_timeline(s);
            s.phone.page = Page::Board;
            crate::board_panel::load_detail(s);
        }
        None => {
            s.phone.from_ticket = false;
            crate::compose::leave_dictation(s);
            crate::app::leave_timeline(s);
            s.phone.page = Page::Sessions;
        }
    }
}

pub fn new_session(s: &mut State, tx: &mut rune::Tx) {
    s.general = false;
    crate::app::start_new(s, tx);
    s.phone.page = Page::Conversation;
}

/// A tab press; leaves the Files surface and the keyboard behind.
pub fn goto(s: &mut State, page: Page) {
    s.phone.motion.cancel();
    if s.phone.page != page { crate::phone_device::selection(); }
    if s.phone.page == Page::Conversation && page != Page::Conversation {
        crate::compose::leave_dictation(s);
        crate::app::leave_timeline(s);
    }
    s.phone.page = page;
    s.phone.settings_page = None;
    if page != Page::Conversation { s.phone.from_ticket = false; }
    if page == Page::Board { crate::board::load(s); }
    if page == Page::Manager { load_manager_status(s); }
    if page == Page::Settings {
        crate::settings::load(s);
        crate::phone_usage::load(s, false);
    }
}

// ------------------------------------------------------------------------------------------ Manager

#[derive(Clone, Debug, PartialEq)]
pub struct Consent { pub provider: String, pub version: Value, pub notice: String }

/// The phone's typed conversation with the Manager. Opening the tab only reads `GET /api/manager`: the call
/// starts with the first typed message, never by opening the tab (and never with voice).
#[derive(Default)]
pub struct ManagerChat {
    pub input: TextEdit,
    pub lines: Vec<(bool, String)>,
    pub call: Option<String>,
    pub phase: String,
    pub error: Option<String>,
    pub consent: Option<Consent>,
    pub waiting_text: Option<String>,
    pub card: Vec<CardLine>,
    pub busy: bool,
    pub client: String,
    pub voice_off: bool,
    pub audio_requested: bool,
    pub live: bool,
    pub voice_connecting: bool,
    pub muted: bool,
    pub listening: bool,
    pub speaking: bool,
}

/// What the Manager's status says the user must do before typing.
pub fn manager_blocker(status: Option<&Value>) -> Option<&'static str> {
    let st = status?;
    if st.get("enabled").and_then(Value::as_bool) == Some(false) { Some("The Manager is off. Turn it on in Settings, then Manager.") } else { None }
}

pub fn manager_consent(status: Option<&Value>) -> Option<Consent> {
    let c = status?.get("consent")?;
    if c.get("required").and_then(Value::as_bool) != Some(true) || !c.get("accepted_at").is_none_or(Value::is_null) { return None; }
    Some(Consent {
        provider: c.get("provider").and_then(Value::as_str).unwrap_or_default().to_owned(),
        version: c.get("version").cloned().unwrap_or(Value::Null),
        notice: c.get("notice").and_then(Value::as_str).unwrap_or_default().to_owned(),
    })
}

/// A line of the Manager's card: a heading, or a row, which opens the session it names.
#[derive(Clone, Debug, PartialEq)]
pub struct CardLine { pub text: String, pub session: Option<String> }

/// A card's lines: its title and its rows (a sessions card) or board columns.
pub fn card_lines(card: &Value) -> Vec<CardLine> {
    let head = |text: String| CardLine { text, session: None };
    let mut out = Vec::new();
    if let Some(t) = card.get("title").and_then(Value::as_str).filter(|t| !t.is_empty()) { out.push(head(t.to_owned())); }
    let row = |r: &Value| r.get("title").or_else(|| r.get("handle")).and_then(Value::as_str).map(|t| CardLine {
        text: t.to_owned(), session: r.get("session_id").and_then(Value::as_str).map(str::to_owned),
    });
    if let Some(rows) = card.get("rows").and_then(Value::as_array) { out.extend(rows.iter().filter_map(row)); }
    if let Some(cols) = card.get("columns").and_then(Value::as_object) {
        let rank = |n: &str| ["needs_you", "running", "finished"].iter().position(|x| *x == n).unwrap_or(9);
        let mut cols: Vec<_> = cols.iter().collect();
        cols.sort_by_key(|(n, _)| rank(n));
        for (name, rows) in cols {
            out.push(head(rows::capitalise(&name.replace('_', " "))));
            out.extend(rows.as_array().into_iter().flatten().filter_map(row));
        }
    }
    out
}

pub fn load_manager_status(s: &mut State) {
    crate::app::load_manager(s);
}

fn client_id(s: &mut State) -> String {
    if s.phone.manager.client.is_empty() { s.phone.manager.client = format!("rune-phone-{:x}", (crate::fmt::now() * 1000.0) as u64); }
    s.phone.manager.client.clone()
}

/// Send the typed message; the first one starts the call (after the privacy notice, when Core requires it).
pub fn manager_say(s: &mut State) {
    let text = s.phone.manager.input.text.trim().to_owned();
    if text.is_empty() || s.phone.manager.busy { return; }
    if let Some(why) = manager_blocker(s.manager.as_ref()) { s.phone.manager.error = Some(why.into()); return; }
    let Some(stream) = s.stream_id.clone() else { s.phone.manager.error = Some("Core is not connected: the Manager is unavailable.".into()); return; };
    if let Some(c) = manager_consent(s.manager.as_ref()) {
        s.phone.manager.consent = Some(c);
        s.phone.manager.waiting_text = Some(text);
        s.phone.manager.input.clear();
        return;
    }
    s.phone.manager.input.clear();
    s.phone.manager.error = None;
    if s.phone.manager.call.is_some() { post_say(s, stream, text); return; }
    s.phone.manager.busy = true;
    if s.voice.notification_sounds.unwrap_or(true) { crate::voice::play_cue(crate::voice::Cue::ManagerStart); }
    let body = json!({"stream_id": stream, "client_id": client_id(s), "audio": false});
    net::send(&s.handle, "POST", "/api/manager/start", Some(body), move |s: &mut State, r, _| {
        s.phone.manager.busy = false;
        match r {
            Ok(v) => {
                s.phone.manager.call = v.get("call_id").and_then(Value::as_str).map(str::to_owned);
                post_say(s, stream, text);
            }
            Err(e) => { s.phone.manager.error = Some(e); s.phone.manager.input = TextEdit::new(text); }
        }
    });
}

fn post_say(s: &mut State, stream: String, text: String) {
    let body = json!({"stream_id": stream, "text": text, "source": "typed"});
    net::send(&s.handle, "POST", "/api/manager/say", Some(body), |s: &mut State, r, _| {
        if let Err(e) = r { s.phone.manager.error = Some(e); }
    });
}

pub fn manager_consent_answer(s: &mut State, accept: bool) {
    let Some(c) = s.phone.manager.consent.take() else { return };
    let text = s.phone.manager.waiting_text.take();
    if !accept { return; }
    let mut body = json!({"accept": true, "version": c.version});
    if c.provider == "codex" { body["provider"] = json!("codex"); }
    net::send(&s.handle, "POST", "/api/manager/consent", Some(body), move |s: &mut State, r, _| match r {
        Ok(_) => {
            crate::app::load_manager(s);
            if let Some(t) = text { s.phone.manager.input = TextEdit::new(t); if let Some(m) = s.manager.as_mut() { m["consent"]["required"] = json!(false); } manager_say(s); }
        }
        Err(e) => s.phone.manager.error = Some(e),
    });
}

/// Cancel the Manager's turn (the stop button).
pub fn manager_cancel(s: &mut State) {
    let Some(stream) = s.stream_id.clone() else { return };
    net::send(&s.handle, "POST", "/api/manager/cancel", Some(json!({"stream_id": stream})), |s: &mut State, r, _| {
        if let Err(e) = r { s.phone.manager.error = Some(e); }
    });
}

/// End the call; the conversation stays on screen.
pub fn manager_stop(s: &mut State) {
    let Some(stream) = s.stream_id.clone() else { return };
    let call = s.phone.manager.call.take();
    s.phone.manager.phase = "idle".into();
    let mut body = json!({"stream_id": stream});
    if let Some(id) = call { body["call_id"] = json!(id); }
    net::send(&s.handle, "POST", "/api/manager/stop", Some(body), |_: &mut State, _, _| {});
}

pub fn manager_voice_connected(s: &State) -> bool {
    let m = &s.phone.manager;
    !m.voice_off && (m.live || m.audio_requested)
}

/// Connect / Disconnect the phone's GPT-Live voice; the typed call and its conversation stay.
pub fn manager_voice_toggle(s: &mut State) {
    let connected = manager_voice_connected(s) || s.phone.manager.voice_connecting;
    if connected {
        s.phone.manager.voice_off = true;
        stop_manager_voice(s);
    } else {
        s.phone.manager.voice_off = false;
        start_manager_voice(s);
    }
}

pub fn manager_voice_mute(s: &mut State) {
    if !s.phone.manager.live { return; }
    let muted = !s.phone.manager.muted;
    s.phone.manager.muted = muted;
    if muted { s.phone.manager.listening = false; }
    crate::manager_live::set_muted(muted);
}

pub fn stop_manager_voice(s: &mut State) {
    let m = &mut s.phone.manager;
    m.audio_requested = false;
    m.live = false;
    m.voice_connecting = false;
    m.muted = false;
    m.listening = false;
    m.speaking = false;
    crate::manager_live::stop();
    if let Some(stream) = s.stream_id.clone() {
        let mut body = json!({"stream_id": stream});
        if let Some(id) = s.phone.manager.call.clone() { body["call_id"] = json!(id); }
        net::send(&s.handle, "POST", "/api/manager/live/stop", Some(body), |_: &mut State, _, _| {});
    }
}

fn start_manager_voice(s: &mut State) {
    let m = &s.phone.manager;
    if m.live || m.voice_connecting || m.voice_off { return; }
    if m.call.is_some() { start_manager_live(s); return; }
    let Some(stream) = s.stream_id.clone() else { s.phone.manager.error = Some("Core is not connected: the Manager is unavailable.".into()); return; };
    s.phone.manager.busy = true;
    s.phone.manager.voice_connecting = true;
    let body = json!({"stream_id": stream, "client_id": client_id(s), "audio": true});
    net::send(&s.handle, "POST", "/api/manager/start", Some(body), |s: &mut State, r, _| {
        s.phone.manager.busy = false;
        match r {
            Ok(v) => {
                s.phone.manager.call = v.get("call_id").and_then(Value::as_str).map(str::to_owned);
                s.phone.manager.audio_requested = true;
                match v.get("mode").and_then(Value::as_str).unwrap_or("duplex") {
                    "duplex" | "live" | "cascade" => start_manager_live(s),
                    other => {
                        s.phone.manager.voice_connecting = false;
                        s.phone.manager.audio_requested = false;
                        s.phone.manager.error = Some(format!("Manager voice mode \"{other}\" is not supported by this client."));
                    }
                }
            }
            Err(e) => { s.phone.manager.voice_connecting = false; s.phone.manager.error = Some(e); s.phone.manager.voice_off = true; }
        }
        s.model.bump();
    });
}

fn start_manager_live(s: &mut State) {
    let Some(stream) = s.stream_id.clone() else { return };
    s.phone.manager.voice_connecting = true;
    if std::env::var_os("NEXUS_RUNE_LIVE_MOCK").is_some() { crate::manager::live_ready(s); return; }
    let sid = stream.clone();
    net::send(&s.handle, "POST", "/api/manager/live/start", Some(json!({"stream_id": stream})), move |s: &mut State, r, _| match r {
        Ok(_) => {
            let path = format!("/api/manager/live/audio?stream_id={}", crate::panes::encode(&sid));
            match crate::net::socket_url(&path) {
                Ok(url) => crate::manager_live::start(s.handle.clone(), url),
                Err(e) => { crate::manager::live_lost(s, e); }
            }
        }
        Err(e) => crate::manager::live_lost(s, e),
    });
}

/// Core's `manager.*` events: captions build the conversation, state tracks the phase and the call.
pub fn manager_event(s: &mut State, ev: &Value) {
    let ty = ev.get("type").and_then(Value::as_str).unwrap_or_default();
    if !ty.starts_with("manager.") { return; }
    let d = ev.get("data").cloned().unwrap_or(Value::Null);
    let mine = s.phone.manager.call.clone();
    let call = d.get("call_id").and_then(Value::as_str);
    if mine.is_none() || call != mine.as_deref() { return; }
    let m = &mut s.phone.manager;
    match ty {
        "manager.state" => {
            if d.get("active").and_then(Value::as_bool) == Some(false) { m.call = None; m.phase = "idle".into(); return; }
            m.phase = d.get("phase").and_then(Value::as_str).unwrap_or("idle").to_owned();
            m.error = d.get("error").filter(|e| !e.is_null()).map(|e| e.get("message").and_then(Value::as_str).map_or_else(|| e.to_string(), str::to_owned));
        }
        "manager.caption" => {
            let text = d.get("text").and_then(Value::as_str).unwrap_or_default().trim();
            if !text.is_empty() { m.lines.push((d.get("role").and_then(Value::as_str) == Some("user"), text.to_owned())); }
        }
        "manager.card" => m.card = d.get("card").filter(|c| !c.is_null()).map(card_lines).unwrap_or_default(),
        _ => {}
    }
}

// ----------------------------------------------------------------------------------- denying with a note

/// With an approval waiting, the composer's text is "what to do instead": sending it denies with it as the note.
pub fn deny_with_note(s: &mut State, note: &str) -> bool {
    let Some(id) = s.model.selected().map(str::to_owned) else { return false };
    let Some(a) = s.model.approvals.values().filter(|a| a.session_id == id).min_by(|a, b| a.id.cmp(&b.id)).cloned() else { return false };
    crate::app::reply_approval_note(s, &a, note);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rows::ToolItem;

    fn approval(tool: &str, args: Value, reason: Option<&str>) -> Approval {
        Approval { id: "a".into(), session_id: "s".into(), call_id: String::new(), tool: tool.into(), title: None, reason: reason.map(str::to_owned), args, grantable: true }
    }

    /// A conversation with a draft and a running recording that has shown the preview "heard".
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    fn dictating() -> (State, rune::Tx, u64) {
        let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.conn = crate::model::Conn::Live;
        s.model.apply_snapshot(&serde_json::json!({"sessions":[{"id":"a"}]}));
        open(&mut s, "a".into());
        s.draft = rune::TextEdit::new("typed");
        crate::compose::dictation_started(&mut s, 5);
        s.voice.recording = Some(crate::voice::Recorder::test_capture(&[0.5; 4_000], 16_000));
        crate::compose::set_test_preview(&mut s, 5, "heard");
        let generation = crate::compose::test_generation(&s);
        (s, rune::Tx::default(), generation)
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    #[test]
    fn back_stops_dictation_and_returns_the_words_once() { leaving_stops_dictation(&[None]); }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    #[test]
    fn a_tab_change_stops_dictation_and_returns_the_words_once() { leaving_stops_dictation(&[Some(Page::Manager), Some(Page::Settings)]); }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    fn leaving_stops_dictation(ways: &[Option<Page>]) {
        for &tab in ways {
            for final_on_return in [false, true] {
                let (mut s, mut tx, generation) = dictating();
                s.manager_ui.call = Some("call".into());
                match tab { Some(page) => goto(&mut s, page), None => back(&mut s) }
                assert!(s.voice.recording.is_none() && !crate::compose::dictation_pending(&s), "{tab:?}: still recording");
                assert_eq!(s.manager_ui.call.as_deref(), Some("call"), "the Manager's call is another capture");
                if final_on_return { open(&mut s, "a".into()); }
                crate::compose::apply_test_final_of(&mut s, generation, Ok("spoken"), &mut tx);
                open(&mut s, "a".into());
                assert_eq!(s.draft.text, "typed spoken", "{tab:?}");
            }
        }
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    #[test]
    fn overlays_inside_the_conversation_keep_recording() {
        let (mut s, mut tx, _) = dictating();
        crate::pickers::open(&mut s, crate::pickers::Kind::Model, &mut tx);
        assert!(s.picker.is_some() && s.voice.recording.is_some());
        open_files(&mut s);
        assert!(s.phone.files.open);
        back(&mut s);
        assert!(!s.phone.files.open && s.voice.recording.is_some());
    }

    #[test]
    fn breakpoint_and_tabs() {
        assert!(is_phone(390.0) && is_phone(599.0));
        assert!(!is_phone(600.0) && !is_phone(1440.0) && !is_phone(0.0));
        assert_eq!(TABS.map(|t| t.1), ["Sessions", "Board", "Manager", "Settings"]);
    }

    #[test]
    fn phone_layout_rule() {
        // Narrow windows are phones on every target.
        assert!(phone_layout(390.0, 844.0, false, false));
        assert!(phone_layout(599.0, 900.0, false, false));
        assert!(!phone_layout(600.0, 900.0, false, false));
        assert!(!phone_layout(0.0, 900.0, false, false));
        // An iPhone is always the phone layout, landscape too; an iPad (not an iPhone) is desktop.
        assert!(phone_layout(844.0, 390.0, true, false));
        assert!(phone_layout(1024.0, 1366.0, true, false));
        assert!(!phone_layout(1024.0, 1366.0, false, false));
        // A coarse pointer with a short side under 600 is a landscape phone on the web...
        assert!(phone_layout(844.0, 390.0, false, true));
        assert!(phone_layout(390.0, 844.0, false, true));
        // ...but a mouse, or a coarse tablet wider than 600 on both sides, keeps the desktop.
        assert!(!phone_layout(844.0, 390.0, false, false));
        assert!(!phone_layout(1024.0, 1366.0, false, true));
        assert!(!phone_layout(1440.0, 900.0, false, true));
    }

    #[test]
    fn the_tab_bar_hides_in_a_conversation_and_the_shell_takes_the_inset() {
        for p in [Page::Sessions, Page::Board, Page::Manager, Page::Settings] {
            assert!(tab_bar_visible(p));
            assert_eq!(shell_bottom_inset(p, 0.0, 34.0), 0.0);
        }
        assert!(!tab_bar_visible(Page::Conversation));
        assert_eq!(shell_bottom_inset(Page::Conversation, 0.0, 34.0), 34.0);
        assert_eq!(shell_bottom_inset(Page::Conversation, 291.0, 34.0), 291.0);
    }

    #[test]
    fn the_keyboard_inset_is_the_measured_height_with_no_extra_accessory_bar() {
        assert_eq!(keyboard_inset(291.0, true), 291.0);
        assert_eq!(keyboard_inset(291.0, false), 291.0);
        assert_eq!(keyboard_inset(0.0, true), 0.0);
        assert_eq!(keyboard_inset(0.0, false), 0.0);
    }

    #[test]
    fn a_left_edge_swipe_goes_back_only_when_long_and_mostly_horizontal() {
        assert!(swipe_back(120.0, 10.0));
        assert!(!swipe_back(40.0, 0.0));
        assert!(!swipe_back(100.0, 90.0));
        assert!(!swipe_back(-120.0, 0.0));
    }

    #[test]
    fn sessions_fall_into_their_groups_once_each_in_order() {
        let items = vec![("read", false, false), ("both", true, true), ("running", false, true), ("waiting", true, false), ("new", false, false)];
        let s = sections(items, |x| x.1, |x| x.2, |x| x.0 == "new" || x.0 == "running");
        let flat: Vec<(&str, Vec<&str>)> = s.iter().map(|g| (g.title, g.items.iter().map(|x| x.0).collect())).collect();
        assert_eq!(flat, [("Needs you", vec!["both", "waiting"]), ("Working", vec!["running"]), ("New since you looked", vec!["new"]), ("Earlier", vec!["read"])]);
        assert!(sections(Vec::<u8>::new(), |_| false, |_| false, |_| false).is_empty());
    }

    #[test]
    fn the_approval_literal_is_never_the_reason_and_clipping_is_counted() {
        let a = approval("bash", json!({"command": "cd web\nrm -rf x"}), Some("Clean up"));
        assert_eq!(approval_reason(&a).as_deref(), Some("Clean up"));
        assert_eq!(approval_literal(&a), "cd web\nrm -rf x");
        let p = approval("patch", json!({"patch": "*** Update File: a.rs\n@@\n*** Delete File: b.rs"}), None);
        assert_eq!(approval_literal(&p), "Update a.rs\nDelete b.rs");
        assert_eq!(clip_lines("abcdef\ng\nh", 3, 2), ("abc\ndef".to_owned(), 2));
        assert_eq!(clip_lines("ls", 30, 3), ("ls".to_owned(), 0));
        assert_eq!(approval_arguments(&a), "cd web\nrm -rf x");
        let b = approval("bash", json!({"command": "ls", "cwd": "/tmp", "timeout": 5}), None);
        assert_eq!(approval_arguments(&b), "ls\ncwd: /tmp\ntimeout: 5");
    }

    #[test]
    fn the_compact_approval_is_one_line() {
        assert_eq!(compact_approval(&approval("bash", json!({"command": "ls\npwd"}), None)), "ls …");
        assert_eq!(compact_approval(&approval("bash", json!({"command": "cargo test"}), None)), "cargo test");
        assert_eq!(compact_approval(&approval("patch", json!({"patch": "*** Update File: a.txt\n@@"}), None)), "a.txt");
        assert_eq!(compact_approval(&approval("read", json!({"path": "src/x.rs"}), None)), "src/x.rs");
        assert_eq!(compact_approval(&approval("bash", json!({"command": "rm -rf x"}), Some("Deletes a folder"))), "Deletes a folder");
        assert_eq!(compact_approval(&approval("other", json!({"thing": "zzz"}), None)), "zzz");
    }

    #[test]
    fn the_header_status_puts_waiting_before_working() {
        assert_eq!(status(true, true, false).0, "Waiting for you");
        assert_eq!(status(false, true, false), ("Working", Tone::Info));
        assert_eq!(status(false, false, true).0, "Archived");
        assert_eq!(status(false, false, false).0, "Idle");
    }

    #[test]
    fn the_composer_shows_the_agent_in_three_letters_and_the_effort_short() {
        assert_eq!(agent_label("build"), "Bui");
        assert_eq!(agent_label("plan"), "Pla");
        assert_eq!(agent_label(""), "");
        for (e, short) in [("minimal", "min"), ("low", "low"), ("medium", "med"), ("high", "hi"), ("xhigh", "xhi"), ("max", "max"), ("none", "off"), ("", "def"), ("default", "def"), ("turbo", "tur")] {
            assert_eq!(effort_short(e), short);
        }
    }

    #[test]
    fn desktop_surfaces_are_unreachable_but_session_interactions_stay() {
        for id in ["terminal.open", "inspector.open", "file.open", "session.resources", "project.overview", "palette.open", "layout.split_right",
            "layout.tab_close", "layout.group_menu", "recorder.open", "git.refresh", "sidebar.tab.files", "app.usage", "notifications.open", "app.onboarding"] {
            assert!(desktop_only(id), "{id}");
        }
        for id in ["session.new", "session.interrupt", "model.change", "agent.change", "session.rename", "session.archive", "app.settings", "nav.back"] {
            assert!(!desktop_only(id), "{id}");
        }
    }

    #[test]
    fn settings_show_only_the_manifests_mobile_scope() {
        assert_eq!(mobile_sections(), ["appearance", "providers", "dictation", "manager", "notifications", "about"]);
        assert!(mobile_row("appearance.theme"));
        assert!(mobile_row("manager.enabled"));
        assert!(!mobile_row("appearance.editor"));
        assert!(!mobile_row("tools.defaults"));
    }

    fn tool(name: &str, diff: Option<&str>) -> Item {
        Item::Tool(ToolItem { key: "k".into(), id: "i".into(), name: name.into(), args: "{}".into(), state: rows::ToolState::Done, output: None, diff: diff.map(str::to_owned), media: Vec::new(), sidechain: None, duration: None, fork_id: None, live: false })
    }

    #[test]
    fn a_tool_group_is_one_summary_with_counts_diff_and_status() {
        let items = [tool("bash", None), tool("bash", None), tool("edit", Some("--- a\n+++ b\n+x\n+y\n-z\n"))];
        let g = group_summary(&items, false, false);
        assert_eq!(g.counts, "Ran 2 commands, edited 1 file");
        assert_eq!((g.add, g.del, g.word, g.tone), (2, 1, "Done", Tone::Muted));
        let w = group_summary(&items, true, true);
        assert_eq!((w.word, w.tone), ("Waiting", Tone::Warning));
        assert_eq!(group_summary(&items, true, false).word, "Working");
        let failed = [
            tool("bash", None),
            Item::Tool(ToolItem { key: "k2".into(), id: "i2".into(), name: "read".into(), args: "{}".into(), state: rows::ToolState::Error, output: None, diff: None, media: Vec::new(), sidechain: None, duration: None, fork_id: None, live: false }),
        ];
        let fg = group_summary(&failed, false, false);
        assert_eq!(fg.counts, "Ran 1 command, read 1 file");
        assert_eq!(fg.failed, 1);
        assert_eq!((fg.word, fg.tone), ("Done", Tone::Muted));
    }

    #[test]
    fn finished_tools_are_a_sentence_and_the_running_one_is_a_line_of_its_own() {
        let at = |name: &str, args: Value, state: rows::ToolState| match tool(name, None) { Item::Tool(t) => Item::Tool(ToolItem { args: args.to_string(), state, ..t }), other => other };
        let done = |name: &str, args: Value| at(name, args, rows::ToolState::Done);
        let mut items = vec![done("read", json!({"path": "a"})), done("read", json!({"path": "b"})), done("read", json!({"path": "a"})), done("web_search", json!({"query": "x"})), done("web_search", json!({"query": "y"}))];
        assert_eq!(done_text(&items), "Read 2 files, searched twice", "a file read twice counts once");
        assert_eq!(doing(&items), None);
        items.push(at("edit", json!({"path": "src/phone_connect.rs"}), rows::ToolState::Running));
        assert_eq!(done_text(&items), "Read 2 files, searched twice", "the running tool is not done");
        assert_eq!(doing(&items).as_deref(), Some("Editing phone_connect.rs"));
        assert_eq!(doing(&[at("bash", json!({"command": "cargo test\n--all"}), rows::ToolState::Running)]).as_deref(), Some("Running cargo test …"));
        assert_eq!(doing(&[at("read", json!({}), rows::ToolState::Running)]).as_deref(), Some("Reading…"));
        assert_eq!(done_text(&[]), "");
    }

    #[test]
    fn only_messages_replies_summaries_and_subagents_are_kept() {
        let t = Row::Thought(rows::Thought { key: "t".into(), text: "x".into(), running: false });
        assert!(!keeps(&t));
        assert!(keeps(&Row::Footer { key: "f".into(), text: "x".into(), details: Vec::new(), copy: String::new(), copy_all: String::new() }));
        assert!(!keeps(&Row::Notice { key: "n".into(), text: "x".into(), subagent: None }));
        assert!(keeps(&Row::Text { key: "a".into(), text: "hi".into(), live: false }));
        assert!(keeps(&Row::Diag { key: "d".into(), text: "x".into(), tone: rows::Tone::Error }));
        assert!(!keeps(&Row::Diag { key: "d".into(), text: "x".into(), tone: rows::Tone::Warning }));
        assert!(keeps(&Row::Activity { key: "g".into(), items: vec![tool("bash", None)], running: false, waiting: false, live: false, summary: String::new(), diff: None, denied: 0, failed: 0 }));
        let only_thoughts = Row::Activity { key: "g".into(), items: vec![Item::Thought(rows::Thought { key: "t".into(), text: "x".into(), running: false })], running: false, waiting: false, live: false, summary: String::new(), diff: None, denied: 0, failed: 0 };
        assert!(!keeps(&only_thoughts));
        assert!(keeps(&Row::Child { key: "c".into(), child: None, agent: "build".into(), title: String::new(), state: ChildState::Done, background: false, stale: false, provider: None, meta: String::new(), outcome: String::new() }));
        assert_eq!(child_status(ChildState::Waiting).0, "Needs you");
        assert_eq!(child_status(ChildState::Running).0, "Working");
    }

    fn msg(role: &str, parts: Vec<Part>) -> Message {
        Message { id: String::new(), seq: 0, role: role.into(), origin: None, delivery: None, created: 0.0, parts, notices: Vec::new() }
    }
    fn call(id: &str, name: &str, args: Value) -> Part { Part::ToolCall { id: id.into(), name: name.into(), arguments: args.to_string() } }
    fn result(id: &str, err: bool) -> Part { Part::ToolResult { call_id: id.into(), output: String::new(), is_error: err, diff: None, media: Vec::new(), sidechain: None } }

    #[test]
    fn changed_files_come_from_successful_edits_writes_and_patches() {
        let msgs = vec![
            msg("assistant", vec![call("1", "edit", json!({"path": "/w/src/a.rs"})), call("2", "write", json!({"path": "./b.txt"})),
                call("3", "edit", json!({"path": "failed.rs"})), call("4", "read", json!({"path": "r.rs"})), call("5", "edit", json!({"path": "unfinished.rs"})),
                call("6", "patch", json!({"patch": "*** Add File: n.rs\n*** Update File: old.rs\n*** Move to: new.rs\n*** Delete File: gone.rs"})),
                call("7", "edit", json!({"path": "/etc/hosts"}))]),
            msg("tool", vec![result("1", false), result("2", false), result("3", true), result("4", false), result("6", false), result("7", false)]),
        ];
        let t = touched_files(&msgs, "/w");
        let paths: Vec<&str> = t.iter().map(|x| x.path.as_str()).collect();
        assert_eq!(paths, ["/etc/hosts", "gone.rs", "new.rs", "old.rs", "n.rs", "b.txt", "src/a.rs"]);
        assert!(t[0].outside);
        assert_eq!(t.iter().find(|x| x.path == "new.rs").map(|x| x.kind), Some(Touch::Moved));
        assert_eq!(t.iter().find(|x| x.path == "old.rs").map(|x| x.kind), Some(Touch::Deleted));
    }

    #[test]
    fn files_back_goes_viewer_then_up_a_folder_then_closes() {
        let mut f = Files { open: true, dir: "src/ui".into(), path: Some("src/ui/a.rs".into()), ..Files::default() };
        assert!(f.back() && f.path.is_none() && f.dir == "src/ui");
        assert!(f.back() && f.dir == "src");
        assert!(f.back() && f.dir.is_empty());
        assert!(!f.back() && !f.open);
        assert_eq!(parent_of("a/b/c"), "a/b");
        assert_eq!(join("", "x"), "x");
        assert_eq!(join("a", "x"), "a/x");
    }

    #[test]
    fn a_workspace_path_is_relative_or_flagged_outside() {
        assert_eq!(workspace_path("/work/demo/src/a.rs", "/work/demo"), ("src/a.rs".into(), false));
        assert_eq!(workspace_path("./x", "/work/demo"), ("x".into(), false));
        assert_eq!(workspace_path("/etc/x", "/work/demo"), ("/etc/x".into(), true));
        assert_eq!(workspace_path("../x", "/work/demo"), ("../x".into(), true));
    }

    #[test]
    fn file_read_failures_are_explained() {
        assert!(read_failure("HTTP 415").contains("binary"));
        assert!(read_failure("not_text").contains("binary"));
        assert!(read_failure("HTTP 404").contains("no longer exists"));
        assert_eq!(read_failure("boom"), "boom");
    }

    #[test]
    fn the_manager_needs_the_notice_accepted_and_the_feature_on() {
        assert_eq!(manager_blocker(Some(&json!({"enabled": false}))), Some("The Manager is off. Turn it on in Settings, then Manager."));
        assert_eq!(manager_blocker(Some(&json!({"enabled": true}))), None);
        assert_eq!(manager_blocker(None), None);
        let st = json!({"consent": {"required": true, "accepted_at": null, "provider": "openai", "version": "v2", "notice": "Sends to a provider"}});
        assert_eq!(manager_consent(Some(&st)).map(|c| c.version), Some(json!("v2")));
        // Core's notice version is a number today; it is sent back exactly as read.
        let num = json!({"consent": {"required": true, "accepted_at": null, "provider": "copilot", "version": 1, "notice": "n"}});
        assert_eq!(manager_consent(Some(&num)).map(|c| c.version), Some(json!(1)));
        assert!(manager_consent(Some(&json!({"consent": {"required": false, "accepted_at": null}}))).is_none());
        assert!(manager_consent(Some(&json!({"consent": {"required": true, "accepted_at": 5.0}}))).is_none());
    }

    #[test]
    fn manager_cards_show_their_rows_and_columns() {
        let card = json!({"type": "sessions", "title": "Waiting", "rows": [{"n": 1, "title": "Fix tests", "session_id": "s1"}, {"n": 2, "title": "Docs"}]});
        let line = |text: &str, session: Option<&str>| CardLine { text: text.into(), session: session.map(str::to_owned) };
        assert_eq!(card_lines(&card), [line("Waiting", None), line("Fix tests", Some("s1")), line("Docs", None)]);
        assert!(card_lines(&json!({"type": "board", "columns": {"needs_you": [{"n": 1, "title": "A"}]}})).contains(&line("Needs you", None)));
    }
}
