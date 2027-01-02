//! The resources view NSH and the TUI share (docs/tools.md "Tabs in the resources view"): the viewed
//! session tree's live kernels, background shells, agent browser tabs and subagents, reached from the
//! location line's counts and `session.resources`/`session.subagents`/`/resources`. Core owns every
//! resource; this module reads them, renders one browser tab as a refreshing screenshot (on its own CDP
//! session), and forwards front, close and stop to Core.
//!
//! Every section has its own icon and count, and each row leads with a live indicator: a spinner for a
//! busy kernel, a running shell, a working subagent or the focused browser tab; a dot otherwise. Live
//! rows sort above idle, finished and closed ones, which read in the muted tokens. Each row is two
//! lines: a body-size title (monospace only for ids and commands) and a muted detail line.

use rune::{El, Icon, Key, KeyEvent, ScrollSpec, Span, TextStyle, Tx, col, el, icon, row, text};
use rune_kit::{Dialog, Kit, Placement, Popover, Spinner, popover};
use serde_json::Value;

use crate::app::State;
use crate::fmt;
use crate::icons as ic;
use crate::resources::{self, BrowserTab, Kind, SharedEntry, SubagentEntry, TabState};
use crate::theme::{Tokens, agent_color};
use crate::ui::{BASE, BASE_MED, META, MONO};

/// How the location line draws its counts as width runs out: all of them, or none.
#[derive(Clone, Copy, PartialEq)]
pub enum Chips { Full, Hidden }

/// The counts the location line shows, in order.
fn chip_list(s: &State) -> Vec<(Kind, String, &'static str, &'static Icon, bool)> {
    let (kernels, shells, tabs) = resources::counts(s);
    let kernel_live = resources::view_kernels(s).iter().any(|k| resources::kernel_active(k));
    let tab_live = resources::view_tabs(s).iter().any(|tab| resources::tab_state(s, tab) != TabState::Background);
    let mut list = Vec::new();
    if kernels > 0 { list.push((Kind::Kernels, format!("{kernels} {}", if kernels == 1 { "kernel" } else { "kernels" }), "location-resources", &ic::CODE, kernel_live)); }
    if shells > 0 { list.push((Kind::Shells, format!("{shells} {}", if shells == 1 { "shell" } else { "shells" }), "location-background-shell", &ic::SHELL, true)); }
    if tabs > 0 { list.push((Kind::Browser, format!("{tabs} {}", if tabs == 1 { "tab" } else { "tabs" }), "location-browser-tabs", &ic::WEB, tab_live)); }
    let (working, children) = resources::child_counts(s);
    if children > 0 {
        list.push((Kind::Subagents, format!("{working}/{children} {}", if children == 1 { "subagent" } else { "subagents" }), "location-subagents", &ic::BRANCH, working > 0));
    }
    list
}

/// The figure a count draws beside its icon; its name and hover say what it counts.
fn chip_text(label: &str) -> &str { label.split(' ').next().unwrap_or(label) }

/// The width the counts take, for the location line's fit.
pub fn chips_width(s: &State, chips: Chips, tight: bool) -> f32 {
    if chips == Chips::Hidden { return 0.0; }
    let widths: Vec<f32> = chip_list(s).iter().map(|(_, label, ..)| 2.0 * chip_pad(tight) + 19.0 + crate::ui::mono_width(chip_text(label))).collect();
    widths.iter().sum::<f32>() + CHIP_GAP * widths.len().saturating_sub(1) as f32
}

/// The press area around a count, and the space between two.
fn chip_pad(tight: bool) -> f32 { if tight { 3.0 } else { 7.0 } }
const CHIP_GAP: f32 = 6.0;

/// One count: its icon and figure with no box, brighter while that work is live.
#[allow(clippy::too_many_arguments)]
fn chip(label: String, shown: String, pad: f32, key: &'static str, mark: &'static Icon, live: bool, t: &Tokens, kind: Kind, active: bool) -> El {
    let tone = if live { t.text } else { t.muted };
    let body = row().gap(5.0).center_y().shrink().min_w(0.0)
        .child(icon(mark, 14.0).color(tone))
        .child(text(shown).font(MONO).color(tone).truncate().shrink().min_w(0.0).key(format!("{key}-text")));
    el().key(key).h(20.0).px(pad).radius(crate::metrics::RADIUS_SMALL).center().shrink().min_w(0.0)
        .fill(if active { t.row_selected } else { rune::Color::TRANSPARENT }).hover_fill(t.hover)
        .role("button").label(label.clone()).help(label)
        .child(body)
        .on_press(move |s: &mut State| {
            if kind == Kind::Subagents && s.phone_layout.get() { resources::open(s, kind); }
            else { resources::press_chip(s, kind); }
        })
}

/// The outside-press scrim closes the popover, except over another location-line chip: that
/// chip's kind opens in its place, as the TUI peer re-arms the chip hit areas above its scrim.
fn dismiss_popover(s: &mut State, tx: &mut Tx) {
    let was_anchored = s.resources.open && s.resources.anchored;
    let old_kind = s.resources.kind;
    resources::close(s);
    if !was_anchored { return; }
    let Some(p) = tx.press_point() else { return; };
    let (px, py) = (p.window().x, p.window().y);
    for (key, kind) in [("location-resources", Kind::Kernels), ("location-background-shell", Kind::Shells), ("location-browser-tabs", Kind::Browser), ("location-subagents", Kind::Subagents)] {
        tx.read_layout(key, move |s: &mut State, rect, _| {
            let Some([x, y, w, h]) = rect else { return; };
            if px >= x && px <= x + w && py >= y && py <= y + h && kind != old_kind {
                resources::open_chip(s, kind);
            }
        });
    }
}

fn popover_key(kind: Kind) -> &'static str {
    match kind {
        Kind::Kernels => "resources-popover-kernels",
        Kind::Shells => "resources-popover-shells",
        Kind::Browser => "resources-popover-browser",
        Kind::Subagents => "resources-popover-subagents",
        _ => "resources-popover",
    }
}

/// The anchored popover's width; the framework clamps it to the window less its 8-point margins.
const POPOVER_W: f32 = 560.0;
/// The centred dialog's width.
const DIALOG_W: f32 = 760.0;

/// The location line's counts; empty when the tree has none. Each is its section's icon and figure.
pub fn indicators(s: &State, t: &Tokens, chips: Chips, tight: bool) -> El {
    indicators_inner(s, t, None, None, chips, tight)
}

/// The location line's counts with the chip popover mounted into the root layer.
pub fn indicators_with(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>, chips: Chips, tight: bool) -> El {
    indicators_inner(s, t, Some(k), Some(layer), chips, tight)
}

fn indicators_inner(s: &State, t: &Tokens, k: Option<&Kit>, mut layer: Option<&mut Vec<El>>, chips: Chips, tight: bool) -> El {
    let mut line = row().gap(CHIP_GAP).center_y().shrink().min_w(0.0).key("location-indicators");
    let mut anchored_shown = false;
    let mut add = |line: El, label: String, key: &'static str, mark: &'static Icon, live: bool, kind: Kind| -> El {
        let active = s.resources.open && s.resources.anchored && s.resources.kind == kind;
        let shown = chip_text(&label).to_owned();
        let chip = crate::ui::keyed(chip(label, shown, chip_pad(tight), key, mark, live, t, kind, active), s.is_phone()).focus_ring(2.0, -2.0, t.accent);
        let open = active;
        if open { anchored_shown = true; }
        match (k, layer.as_deref_mut()) {
            (Some(k), Some(l)) => {
                let mut p = Popover::new(popover_key(kind))
                    .trigger(chip).open(open).placement(Placement::TopStart).gutter(8.0)
                    .padding(0.0).width(POPOVER_W).label(kind.title())
                    .on_close_tx(dismiss_popover);
                if open { p = p.child(popover_body(s, k, t, kind)); }
                line.child(p.build(k, l))
            }
            _ => line.child(chip),
        }
    };
    if chips != Chips::Hidden {
        for (kind, label, key, mark, live) in chip_list(s) { line = add(line, label, key, mark, live, kind); }
    }
    // Stopping the last running shell (or the last subagent finishing) removes its chip while the
    // popover stays open: keep it anchored to the indicators row instead, so its entries remain reachable.
    let open_kind = s.resources.open && s.resources.anchored;
    if open_kind && !anchored_shown {
        if let (Some(k), Some(l)) = (k, layer) {
            let kind = s.resources.kind;
            line = Popover::new(popover_key(kind))
                .trigger(line).open(true).placement(Placement::TopStart).gutter(8.0)
                .padding(0.0).width(POPOVER_W).label(kind.title())
                .on_close_tx(dismiss_popover)
                .child(popover_body(s, k, t, kind))
                .build(k, l);
        }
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
            let id = resources::view_subagents(s).get(s.resources.selected).map(|c| c.id.clone());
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
        Key::Text(k) if !ev.mods.alt && !ev.mods.ctrl && !ev.mods.cmd && k == "d" => {
            if let Some(id) = selected_kernel(s) { ask_delete_kernel(s, id); }
            true
        }
        _ => false,
    }
}

/// The kernel row under the cursor, for `d` and the details' Delete button.
fn selected_kernel(s: &State) -> Option<String> {
    resources::view_kernels(s).get(s.resources.selected).and_then(|k| k.get("id")).and_then(Value::as_str).map(str::to_owned)
}

fn ask_delete_kernel(s: &mut State, id: String) {
    s.confirm = Some(crate::commands::Confirm::new("Delete kernel",
        format!("Delete kernel {id}? Its variables and retained cells are discarded."),
        "Delete", crate::commands::ConfirmRun::DeleteKernel(id)));
}

fn session_label(s: &State, id: &str) -> String {
    s.model.sessions.get(id).map(|x| if x.title.trim().is_empty() { x.id.clone() } else { x.title.clone() }).unwrap_or_else(|| id.to_owned())
}

/// `(label, value, monospace)` rows of a background shell's details, output last.
fn job_fields(s: &State, j: &Value) -> Vec<(String, String, bool)> {
    let session = j.get("session_id").and_then(Value::as_str).unwrap_or("unknown");
    let chars = j.get("output_chars").and_then(Value::as_u64).unwrap_or(0);
    let dropped = j.get("dropped_chars").and_then(Value::as_u64).unwrap_or(0);
    let mut rows = vec![
        ("Command".into(), format!("$ {}", j.get("command").and_then(Value::as_str).unwrap_or("")), true),
        ("Status".into(), j.get("status").and_then(Value::as_str).unwrap_or("unknown").to_owned(), false),
        ("Session".into(), session_label(s, session), false),
    ];
    if let Some(d) = j.get("directory").and_then(Value::as_str).filter(|d| !d.is_empty()) { rows.push(("Directory".into(), d.to_owned(), true)); }
    rows.push(("Output".into(), format!("{chars} chars{}", if dropped > 0 { format!(" · {dropped} dropped") } else { String::new() }), false));
    if let Some(secs) = j.get("timeout").and_then(Value::as_f64) { rows.push(("Timeout".into(), fmt::duration(secs), false)); }
    match j.get("id").and_then(Value::as_str).and_then(|id| resources::job_output(s, id)) {
        Some(Ok(output)) if !output.is_empty() => rows.push(("Captured output".into(), output.clone(), true)),
        Some(Ok(_)) => rows.push(("Captured output".into(), "No output yet.".into(), false)),
        Some(Err(e)) => rows.push(("Captured output".into(), format!("Could not read the output: {e}"), false)),
        None => rows.push(("Captured output".into(), "Reading output…".into(), false)),
    }
    rows
}

fn tab_fields(s: &State, tab: &BrowserTab) -> Vec<(String, String, bool)> {
    vec![
        ("URL".into(), tab.url.clone(), true),
        ("Session".into(), session_label(s, &tab.session), false),
        ("Browser".into(), tab.browser_label().to_owned(), false),
    ]
}

/// A details panel row: muted label on the left, wrapped value on the right.
fn field_row(label: &str, value: &str, mono: bool, t: &Tokens) -> El {
    row().w_full().gap(10.0).items_start()
        .child(text(label.to_owned()).font(META).color(t.muted).w(104.0).shrink().pt(2.0))
        .child(text(value.to_owned()).font(if mono { MONO } else { BASE }).color(t.text).wrap().grow(1.0).shrink().min_w(0.0))
}

/// A section header: its icon, name and count, with the live count at the right.
fn section(t: &Tokens, mark: &'static Icon, title: String, live: Option<String>, head_key: &'static str) -> El {
    let mut head = row().w_full().gap(8.0).center_y().pt(12.0).pb(4.0).px(4.0)
        .child(el().w(18.0).center().child(icon(mark, 14.0).color(t.secondary)))
        .child(text(title).font(BASE_MED).color(t.secondary).key(head_key));
    if let Some(live) = live {
        head = head.child(el().grow(1.0)).child(text(live).font(META).color(t.muted).shrink());
    }
    head
}

fn empty_row(t: &Tokens, label: &str, key: &'static str) -> El {
    row().w_full().min_h(36.0).px(12.0).gap(10.0).center_y().key(key)
        .child(el().w(18.0))
        .child(text(label.to_owned()).font(BASE).color(t.muted))
}

fn entry(key: String, label: String, selected: bool, t: &Tokens, compact: bool) -> El {
    let r = row().key(key).w_full().min_h(if compact { 54.0 } else { 52.0 }).px(if compact { 10.0 } else { 12.0 }).py(6.0)
        .gap(10.0).center_y().radius(6.0)
        .role("button").label(label).hover_group();
    if selected { r.fill(t.row_selected) } else { r.hover_fill(t.hover) }
}

/// A row's two text lines: the title over its muted detail.
fn two_line(title: El, detail: El) -> El {
    col().grow(1.0).shrink().min_w(0.0).gap(1.0).child(title).child(detail)
}

/// A body-size title whose trailing id is monospace.
fn id_title(prefix: &str, id: &str, font: TextStyle, color: rune::Color) -> El {
    let body = format!("{prefix}{id}");
    text(body.clone()).font(font).color(color).truncate().shrink().min_w(0.0)
        .spans([Span::new(prefix.len(), body.len()).mono()])
}

fn detail_text(body: String, color: rune::Color) -> El {
    text(body).font(META).color(color).truncate().shrink().min_w(0.0)
}

/// The aligned right-hand state word.
fn state_text(label: &str, color: rune::Color, width: f32) -> El {
    row().w(width).shrink().justify_end().child(text(label.to_owned()).font(META).color(color).truncate().shrink().min_w(0.0))
}

/// The leading live mark: a spinner while work runs, a diamond while a subagent waits, else a dot.
fn mark(k: &Kit, t: &Tokens, state: &str, color: rune::Color) -> El {
    let inner = match state {
        "active" => Spinner::new().size(11.0).color(color).build(k),
        "waiting" => text("◆").font(BASE).color(color),
        "failed" => el().size(7.0, 7.0).radius(3.5).fill(t.error),
        _ => el().size(7.0, 7.0).radius(3.5).fill(t.faint),
    };
    el().w(18.0).shrink().center().child(inner)
}

struct View<'a> {
    kernels: Vec<&'a Value>,
    shared: Vec<&'a SharedEntry>,
    jobs: Vec<&'a Value>,
    tabs: Vec<&'a BrowserTab>,
    subagents: Vec<SubagentEntry>,
}

impl View<'_> {
    fn total(&self) -> usize {
        self.kernels.len() + self.shared.len() + self.jobs.len() + self.tabs.len() + self.subagents.len()
    }
}

fn view(s: &State, kind: Kind) -> View<'_> {
    View {
        kernels: if kind.kernels() { resources::view_kernels(s) } else { Vec::new() },
        shared: if kind.kernels() { resources::view_shared(s).iter().collect() } else { Vec::new() },
        jobs: if kind.jobs() { resources::view_jobs(s) } else { Vec::new() },
        tabs: if kind.tabs() { resources::view_tabs(s) } else { Vec::new() },
        subagents: if kind.subagents() { resources::view_subagents(s) } else { Vec::new() },
    }
}

fn empty_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Kernels => "No live kernels.",
        Kind::Shells => "No background shells.",
        Kind::Browser => "No browser tabs.",
        _ => "No subagents.",
    }
}

fn session_link(s: &State, id: &str, key: String, t: &Tokens) -> El {
    let title = session_label(s, id);
    let target = id.to_owned();
    el().key(key).h(24.0).px(6.0).radius(4.0).center_y().shrink().hover_fill(t.hover).role("button")
        .label(format!("Open session {title}")).focusable(true)
        .child(text(title).font(BASE).color(t.accent).truncate().shrink().min_w(0.0))
        .on_press(move |s: &mut State| { crate::app::open_session(s, target.clone()); })
}

/// A count with thousands separators: `1,204`.
fn grouped(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 { out.push(','); }
        out.push(ch);
    }
    out
}

/// A shared value's quiet shape: `list, 42 items`, `str, 1,204 characters`, `int`.
fn shared_shape(e: &SharedEntry) -> String {
    let unit = |n: u64, one: &'static str, many: &'static str| format!("{} {}", grouped(n), if n == 1 { one } else { many });
    match (e.kind.as_str(), e.size) {
        ("list" | "dict", Some(n)) => format!("{}, {}", e.kind, unit(n, "item", "items")),
        ("str", Some(n)) => format!("{}, {}", e.kind, unit(n, "character", "characters")),
        _ => e.kind.clone(),
    }
}

fn shared_detail(s: &State, e: &SharedEntry) -> String {
    let mut parts = vec![shared_shape(e)];
    if !e.writer.is_empty() { parts.push(session_label(s, &e.writer)); }
    let when = fmt::ago(e.written, s.now);
    if !when.is_empty() { parts.push(when); }
    parts.join(" · ")
}

fn shared_panel(s: &State, t: &Tokens, e: &SharedEntry) -> El {
    let mut body = col().w_full().gap(6.0);
    body = body.child(row().w_full().gap(10.0).center_y().key("resource-shared-detail-head")
        .child(text(e.name.clone()).font(BASE_MED).color(t.text).truncate().shrink().min_w(0.0))
        .child(el().grow(1.0))
        .child(text(e.kind.clone()).font(META).color(t.muted).shrink()));
    if e.writer.is_empty() {
        body = body.child(field_row("Writer", "Unknown", false, t));
    } else {
        body = body.child(row().w_full().gap(10.0).center_y()
            .child(text("Writer".to_owned()).font(META).color(t.muted).w(104.0).shrink())
            .child(session_link(s, &e.writer, format!("resource-shared-writer-{}", e.writer), t).grow(1.0).shrink().min_w(0.0)));
    }
    let when = fmt::ago(e.written, s.now);
    body = body.child(field_row("Written", if when.is_empty() { "Unknown" } else { &when }, false, t));
    body = body.child(field_row("Size", &format!("{} bytes", grouped(e.bytes)), false, t));
    let preview = if e.preview.is_empty() { "None".to_owned() } else { e.preview.clone() };
    body = body.child(field_row("Preview", &preview, true, t));
    body
}

/// A kernel's information panel: header, times, who uses it, variables, recent cells and delete.
fn kernel_panel(s: &State, k: &Kit, t: &Tokens, summary: &Value) -> El {
    let id = summary.get("id").and_then(Value::as_str).unwrap_or("kernel").to_owned();
    let fetched = resources::kernel_detail(s, &id);
    let data = match fetched { Some(Ok(v)) => v, _ => summary };
    let busy = resources::kernel_active(summary) || resources::kernel_active(data);
    let mut body = col().w_full().gap(6.0);
    body = body.child(row().w_full().gap(10.0).center_y().key("resource-kernel-detail-head")
        .child(mark(k, t, if busy { "active" } else { "idle" }, if busy { t.accent } else { t.faint }))
        .child(id_title("Kernel ", &id, BASE_MED, if busy { t.text } else { t.secondary }))
        .child(el().grow(1.0))
        .child(state_text(if busy { "busy" } else { "idle" }, if busy { t.accent } else { t.faint }, 64.0)));
    let created = data.get("created").or_else(|| summary.get("created")).and_then(Value::as_f64).unwrap_or(0.0);
    if created > 0.0 {
        body = body.child(field_row("Created", &format!("{} ago", fmt::duration((s.now - created).max(0.0))), false, t));
    }
    match data.get("last_used_at").or_else(|| summary.get("last_used_at")).and_then(Value::as_f64).filter(|t| *t > 0.0) {
        Some(at) => body = body.child(field_row("Last used", &format!("{} ago", fmt::duration((s.now - at).max(0.0))), false, t)),
        None => body = body.child(field_row("Last used", "Not reported", false, t)),
    }
    let creator = data.get("created_by").or_else(|| summary.get("created_by")).and_then(Value::as_str).unwrap_or("unknown");
    body = body.child(row().w_full().gap(10.0).center_y()
        .child(text("Created by".to_owned()).font(META).color(t.muted).w(104.0).shrink())
        .child(session_link(s, creator, "resource-kernel-creator".into(), t).grow(1.0).shrink().min_w(0.0)));
    let users: Vec<String> = data.get("users").or_else(|| summary.get("users")).and_then(Value::as_array).into_iter().flatten()
        .filter_map(Value::as_str).filter(|u| *u != creator).map(str::to_owned).collect();
    if users.is_empty() {
        body = body.child(field_row("Also used by", "No other sessions", false, t));
    } else {
        let mut list = col().gap(2.0);
        for uid in &users { list = list.child(session_link(s, uid, format!("resource-kernel-user-{uid}"), t)); }
        body = body.child(row().w_full().gap(10.0).items_start()
            .child(text("Also used by".to_owned()).font(META).color(t.muted).w(104.0).shrink().pt(2.0))
            .child(list.grow(1.0).shrink().min_w(0.0)));
    }
    let vars: Vec<String> = data["variables"].as_array().into_iter().flatten().map(|v| {
        format!("{}: {} = {}", v.get("name").and_then(Value::as_str).unwrap_or("?"), v.get("type").and_then(Value::as_str).unwrap_or("?"), v.get("repr").and_then(Value::as_str).unwrap_or(""))
    }).collect();
    let vars_text = if vars.is_empty() { "None".to_owned() } else { vars.join("\n") };
    body = body.child(field_row("Variables", &vars_text, !vars.is_empty(), t));
    let count = data.get("cell_count").and_then(Value::as_u64).unwrap_or(0);
    let clipped = data.get("cells_clipped").and_then(Value::as_u64).unwrap_or(0);
    let cells_note = if clipped > 0 {
        format!("{count} · {clipped} earlier {} not retained", if clipped == 1 { "cell" } else { "cells" })
    } else {
        count.to_string()
    };
    body = body.child(field_row("Cells", &cells_note, false, t));
    match fetched {
        None => { body = body.child(field_row("Recent cells", "Loading…", false, t)); }
        Some(Err(e)) => { body = body.child(field_row("Recent cells", &format!("Could not read the kernel: {e}"), false, t)); }
        Some(Ok(v)) => {
            let cells = v["cells"].as_array().cloned().unwrap_or_default();
            if cells.is_empty() {
                let note = if clipped > 0 || count > 0 { "No retained cells." } else { "No cells yet." };
                body = body.child(field_row("Recent cells", note, false, t));
            } else {
                let mut list = col().w_full().gap(8.0);
                for cell in cells.iter().rev().take(4).rev() {
                    let number = cell.get("number").and_then(Value::as_u64).unwrap_or(0);
                    let code = cell.get("code").and_then(Value::as_str).unwrap_or("");
                    let first = code.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
                    let error = cell.get("error").and_then(Value::as_str).filter(|e| !e.trim().is_empty());
                    let duration = cell.get("duration_s").and_then(Value::as_f64);
                    let (state, tone) = if error.is_some() { ("error", t.error.alpha(0.85)) }
                        else if duration.is_some() { ("ok", t.secondary) } else { ("running", t.accent) };
                    let head = row().w_full().gap(8.0).center_y()
                        .child(text(format!("In [{number}]")).font(MONO).color(t.secondary))
                        .child(text(state.to_owned()).font(META).color(tone))
                        .child(el().grow(1.0))
                        .child(text(duration.map(|d| fmt::duration(d.max(0.0))).unwrap_or_default()).font(META).color(t.muted).shrink());
                    let mut block = col().key(format!("resource-kernel-cell-{number}")).w_full().gap(1.0).child(head)
                        .child(text(first.to_owned()).font(MONO).color(if error.is_some() { t.secondary } else { t.text }).truncate().shrink().min_w(0.0));
                    if let Some(err) = error {
                        let line = err.lines().next().unwrap_or("").trim().to_owned();
                        block = block.child(text(line).font(META).color(t.error).truncate().shrink().min_w(0.0));
                    }
                    list = list.child(block);
                }
                body = body.child(row().w_full().gap(10.0).items_start()
                    .child(text("Recent cells".to_owned()).font(META).color(t.muted).w(104.0).shrink().pt(2.0))
                    .child(list.grow(1.0).shrink().min_w(0.0)));
            }
        }
    }
    let delete_id = id.clone();
    body = body.child(row().w_full().pt(4.0).child(
        el().key("resource-kernel-delete").h(28.0).px(10.0).radius(5.0).center().fill(t.raised).border(1.0, t.border)
            .hover_fill(t.hover).role("button").label(format!("Delete kernel {id}")).focusable(true)
            .child(text("Delete kernel").font(META).color(t.error))
            .on_press(move |s: &mut State| ask_delete_kernel(s, delete_id.clone()))));
    body
}

fn details(s: &State, k: &Kit, t: &Tokens, v: &View, index: usize, compact: bool) -> Option<El> {
    let mut block = if compact {
        col().w_full().gap(6.0).pt(2.0).pb(10.0).pl(38.0).pr(12.0)
    } else {
        col().w_full().gap(6.0).py(10.0).px(12.0).border_sides([1.0, 0.0, 0.0, 0.0], t.border)
    };
    block = block.key("resource-details");
    if let Some(kern) = v.kernels.get(index) {
        block = block.child(kernel_panel(s, k, t, kern));
    } else if index >= v.kernels.len() && index < v.kernels.len() + v.shared.len() {
        let shared = v.shared.get(index - v.kernels.len())?;
        block = block.child(shared_panel(s, t, shared));
    } else if index >= v.kernels.len() + v.shared.len() && index < v.kernels.len() + v.shared.len() + v.jobs.len() {
        let job = v.jobs.get(index - v.kernels.len() - v.shared.len())?;
        for (label, value, mono) in job_fields(s, job) { block = block.child(field_row(&label, &value, mono, t)); }
    } else if let Some(tab) = index.checked_sub(v.kernels.len() + v.shared.len() + v.jobs.len()).and_then(|i| v.tabs.get(i)) {
        for (label, value, mono) in tab_fields(s, tab) { block = block.child(field_row(&label, &value, mono, t)); }
        let h = 200.0;
        let mut preview = el().key(format!("resource-tab-preview-{}", tab.id)).w_full().h(h).items_center().justify_center();
        if compact { preview = preview.radius(6.0).clip_rounded(6.0); }
        if let Some(image) = resources::shot(s, &tab.id) {
            let fit = if compact { rune::SurfaceFit::Fill } else { rune::SurfaceFit::Fit };
            preview = preview.child(el().key("resource-tab-shot").h(h).w_full().pixels_fit(image.pixels(), fit));
        } else if let Some(e) = resources::shot_error(s, &tab.id) {
            preview = preview.child(text(format!("preview unavailable: {e}")).font(BASE).color(t.warning).wrap());
        } else {
            preview = preview.child(text("preview: loading…").font(META).color(t.muted));
        }
        block = block.child(preview);
    } else {
        return None;
    }
    Some(block)
}

/// The section headers, rows and (when not inline) the expanded details, shared by the dialog
/// and the chip popover. `compact` lays each row out for the chip popover.
fn rows(s: &State, k: &Kit, t: &Tokens, kind: Kind, selected: usize, v: &View, compact: bool, with_sections: bool, inline_details: bool) -> (Vec<El>, Option<El>) {
    let mut list = Vec::new();
    let mut pending_details = None;
    let add_details = |list: &mut Vec<El>, pending: &mut Option<El>, index: usize| {
        if s.resources.expanded == Some(index) {
            if let Some(d) = details(s, k, t, v, index, compact) {
                if inline_details { list.push(d); } else { *pending = Some(d); }
            }
        }
    };
    if kind.kernels() && with_sections {
        let busy = v.kernels.iter().filter(|k| resources::kernel_active(k)).count();
        let live = (busy > 0).then(|| format!("{busy} busy"));
        list.push(section(t, &ic::CODE, format!("Kernels ({})", v.kernels.len()), live, "resources-kernels-head"));
        if v.kernels.is_empty() { list.push(empty_row(t, "No live kernels.", "resources-kernels-empty")); }
    }
    for (i, kern) in v.kernels.iter().enumerate() {
        let id = kern.get("id").and_then(Value::as_str).unwrap_or("kernel").to_owned();
        let busy = resources::kernel_active(kern);
        let state = if busy { "active" } else { "idle" };
        let cells = kern.get("cell_count").and_then(Value::as_u64).unwrap_or(0);
        let vars: Vec<String> = kern["variables"].as_array().into_iter().flatten().filter_map(|v| v.get("name").and_then(Value::as_str).map(str::to_owned)).collect();
        let index = i;
        let (title_tone, detail_tone) = if busy { (t.text, t.secondary) } else { (t.faint, t.faint) };
        let last = if vars.is_empty() { "no variables".to_owned() } else { format!("variables: {}", vars.join(" · ")) };
        let detail = format!("{cells} {} · {last}", if cells == 1 { "cell" } else { "cells" });
        let mut r = entry(format!("resource-kernel-{id}"), format!("Kernel {id}"), i == selected, t, compact)
            .child(mark(k, t, state, if busy { t.accent } else { t.faint }))
            .child(two_line(
                id_title("Kernel ", &id, if busy { BASE_MED } else { BASE }, title_tone),
                detail_text(detail, detail_tone),
            ))
            .child(state_text(if busy { "busy" } else { "idle" }, if busy { t.accent } else { t.faint }, 64.0));
        r = r.on_press(move |s: &mut State| { s.resources.selected = index; resources::toggle_expanded(s, index); });
        if i == selected { r = r.fill(t.row_selected); }
        list.push(r);
        add_details(&mut list, &mut pending_details, index);
    }
    if kind.kernels() && !v.shared.is_empty() {
        list.push(section(t, &ic::LAYERS, format!("Shared data ({})", v.shared.len()), None, "resources-shared-head"));
    }
    for (i, shared) in v.shared.iter().enumerate() {
        let index = v.kernels.len() + i;
        let id = shared.name.clone();
        // Data has no state, so the mark column stays empty and the titles keep one edge.
        let mut r = entry(format!("resource-shared-{id}"), format!("Shared data {id}"), index == selected, t, compact)
            .child(el().w(18.0).shrink())
            .child(two_line(
                text(id).font(BASE).color(t.text).truncate().shrink().min_w(0.0),
                detail_text(shared_detail(s, shared), t.muted),
            ));
        r = r.on_press(move |s: &mut State| { s.resources.selected = index; resources::toggle_expanded(s, index); });
        if index == selected { r = r.fill(t.row_selected); }
        list.push(r);
        add_details(&mut list, &mut pending_details, index);
    }
    if kind.jobs() && with_sections {
        let running = v.jobs.iter().filter(|j| resources::job_active(j)).count();
        let live = (running > 0).then(|| format!("{running} running"));
        list.push(section(t, &ic::SHELL, format!("Background shells ({running} live, {} kept)", v.jobs.len()), live, "resources-shells-head"));
        if v.jobs.is_empty() { list.push(empty_row(t, "No background shells.", "resources-shells-empty")); }
    }
    for (i, job) in v.jobs.iter().enumerate() {
        let id = job.get("id").and_then(Value::as_str).unwrap_or("job").to_owned();
        let status = job.get("status").and_then(Value::as_str).unwrap_or("unknown");
        let running = resources::job_active(job);
        let exit = job.get("exit_code").and_then(Value::as_i64);
        let dur = job.get("duration_s").and_then(Value::as_f64).unwrap_or(0.0);
        let command = job.get("command").and_then(Value::as_str).unwrap_or("").to_owned();
        let index = v.kernels.len() + v.shared.len() + i;
        let status_tone = if running { t.accent } else if status == "error" { t.error.alpha(0.75) } else { t.faint };
        let title_tone = if running { t.text } else { t.faint };
        let detail_tone = if running { t.secondary } else { t.faint };
        let meta = [fmt::duration(dur.max(0.0)), exit.map_or(String::new(), |e| format!("exit {e}"))]
            .into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        let (stop_id, stop_key) = (id.clone(), id.clone());
        let detail = if meta.is_empty() { format!("shell {id}") } else { format!("shell {id} · {meta}") };
        let mut r = entry(format!("resource-job-{id}"), format!("Shell {id}"), index == selected, t, compact)
            .child(mark(k, t, if running { "active" } else if status == "error" { "failed" } else { "idle" }, if running { t.accent } else if status == "error" { t.error.alpha(0.75) } else { t.faint }))
            .child(two_line(
                text(format!("$ {command}")).font(MONO).color(title_tone).truncate().shrink().min_w(0.0),
                detail_text(detail, detail_tone),
            ))
            .child(state_text(status, status_tone, 72.0));
        if running {
            r = r.child(action("Stop", t, index == selected).key(format!("resource-job-stop-{stop_key}")).on_press(move |s: &mut State| resources::stop_job(s, &stop_id)));
        }
        r = r.on_press(move |s: &mut State| { s.resources.selected = index; resources::toggle_expanded(s, index); });
        if index == selected { r = r.fill(t.row_selected); }
        list.push(r);
        add_details(&mut list, &mut pending_details, index);
    }
    if kind.subagents() {
        let working = v.subagents.iter().filter(|c| matches!(c.status, "Working" | "Waiting on child" | "Waiting for approval" | "Waiting for answer")).count();
        if with_sections {
            let live = (working > 0).then(|| format!("{working} working"));
            list.push(section(t, &ic::BRANCH, format!("Subagents ({})", v.subagents.len()), live, "resources-subagents-head"));
            if v.subagents.is_empty() { list.push(empty_row(t, "No subagents.", "resources-subagents-empty")); }
        }
        let guides = nexus_interface::tree_guides(&v.subagents.iter().map(|c| c.depth).collect::<Vec<_>>());
        for (i, (child, guides)) in v.subagents.iter().zip(guides).enumerate() {
            let index = i;
            let id = child.id.clone();
            let title = session_label(s, &id);
            let (label, tone, state) = match child.status {
                "Working" | "Waiting on child" => ("working", t.accent, "active"),
                "Waiting for approval" | "Waiting for answer" => ("waiting", t.warning, "waiting"),
                "Failed" => ("failed", t.error.alpha(0.75), "failed"),
                _ => ("idle", t.faint, "idle"),
            };
            let live = matches!(state, "active" | "waiting");
            let mut parts = vec![child.status.to_owned()];
            let mut agent_label = s.model.sessions.get(&id).map(|c| c.agent.clone()).unwrap_or_default();
            if let Some(model) = s.model.sessions.get(&id).map(|c| c.model.clone()).filter(|m| !m.is_empty()) { agent_label.push_str(&format!(" · {model}")); }
            if !agent_label.is_empty() { parts.push(agent_label); }
            if child.carried { parts.push(crate::commands::ui_text("subagent.carried", &[])); }
            if let Some(when) = subagent_when(live, s.model.sessions.get(&id), s.now) {
                parts.push(when);
            }
            let agent_tone = if live { s.model.sessions.get(&id).map(|c| agent_color(t, &c.agent)).unwrap_or(t.secondary) } else { t.faint };
            let lead = row().gap(0.0).shrink()
                .child(el().w(crate::ui::TREE_STEP * child.depth as f32))
                .child(mark(k, t, state, tone));
            let mut r = entry(format!("resource-subagent-{id}"), format!("Subagent {title}"), index == selected, t, compact)
                .children((!guides.is_empty()).then(|| crate::ui::tree_lines(&guides, if compact { 19.0 } else { 21.0 }, t).key(format!("resource-subagent-lines-{id}"))))
                .child(lead)
                .child(two_line(
                    text(title).font(if live { BASE_MED } else { BASE }).color(if live { t.text } else { t.faint }).truncate().shrink().min_w(0.0),
                    text(parts.join(" · ")).font(META).color(if live { t.secondary } else { agent_tone }).truncate().shrink().min_w(0.0),
                ))
                .child(state_text(label, tone, 72.0))
                .on_press(move |s: &mut State| { resources::close(s); crate::app::open_session(s, id.clone()); });
            if index == selected { r = r.fill(t.row_selected); }
            list.push(r);
        }
    }
    if kind.tabs() && with_sections {
        let open = v.tabs.iter().filter(|tab| resources::tab_state(s, tab) != TabState::Background).count();
        let live = (open > 0).then(|| format!("{open} open"));
        list.push(section(t, &ic::WEB, format!("Browser tabs ({})", v.tabs.len()), live, "resources-tabs-head"));
        if v.tabs.is_empty() { list.push(empty_row(t, "No browser tabs.", "resources-tabs-empty")); }
    }
    for (i, tab) in v.tabs.iter().enumerate() {
        let index = v.kernels.len() + v.shared.len() + v.jobs.len() + i;
        let (fid, cid, oid) = (tab.id.clone(), tab.id.clone(), tab.id.clone());
        let state = resources::tab_state(s, tab);
        let live = state != TabState::Background;
        let (label, tone) = match state {
            TabState::Active => ("active", t.accent),
            TabState::Open => ("open", t.accent),
            TabState::Background => ("background", t.faint),
        };
        let mut actions = Vec::new();
        if tab.browser_label() == "Nexus browser" {
            actions.push(action("Open", t, index == selected).key(format!("resource-tab-open-{oid}")).on_press(move |s: &mut State| {
                resources::close(s);
                crate::browser_pane::open(s, &oid);
            }));
        }
        actions.push(action("Front", t, index == selected).key(format!("resource-tab-front-{fid}")).on_press(move |s: &mut State| resources::front(s, &fid)));
        actions.push(action("Close", t, index == selected).key(format!("resource-tab-close-{cid}")).on_press(move |s: &mut State| resources::close_tab(s, &cid)));
        let mut r = entry(format!("resource-tab-{}", tab.id), format!("Browser tab {}", tab.label()), index == selected, t, compact)
            .child(mark(k, t, if state == TabState::Active { "active" } else if live { "waiting" } else { "idle" }, tone))
            .child(two_line(
                text(tab.label()).font(if live { BASE_MED } else { BASE }).color(if live { t.text } else { t.faint }).truncate().shrink().min_w(0.0),
                detail_text(format!("{} · {}", tab.browser_label(), tab.url), if live { t.secondary } else { t.faint }),
            ))
            .child(state_text(label, tone, 78.0))
            .child(row().shrink().gap(2.0).children(actions));
        r = r.on_press(move |s: &mut State| { s.resources.selected = index; resources::toggle_expanded(s, index); });
        if index == selected { r = r.fill(t.row_selected); }
        list.push(r);
        add_details(&mut list, &mut pending_details, index);
    }
    (list, pending_details)
}

/// The popover's time: how long a working or waiting child has been running (`2m 05s`), or
/// how long since an idle, finished or failed child's last activity (`3m ago`, `just now`).
pub(crate) fn subagent_when(live: bool, ses: Option<&crate::model::Session>, now: f64) -> Option<String> {
    let ses = ses?;
    if live {
        let start = ses.run_started.unwrap_or_else(|| ses.created.max(ses.last_user));
        if start <= 0.0 { return None; }
        Some(crate::fmt::duration((now - start).max(0.0)))
    } else {
        let when = crate::fmt::ago(ses.updated, now);
        (!when.is_empty()).then_some(when)
    }
}

fn hints(kind: Kind, v: &View, total: usize) -> String {
    let mut h = Vec::new();
    if total > 0 { h.extend(["↑↓ move", if kind.subagents() { "enter open" } else { "enter details" }]); }
    if !v.kernels.is_empty() { h.push("d delete kernel"); }
    if !v.jobs.is_empty() { h.push("s stop"); }
    if !v.tabs.is_empty() { h.extend(["x close tab", "f front"]); }
    h.push("esc close");
    h.join(" · ")
}

/// The chip-opened popover: the same rows, actions and details as the dialog, laid out for a
/// 560 px card above the clicked chip.
fn popover_body(s: &State, k: &Kit, t: &Tokens, kind: Kind) -> El {
    let v = view(s, kind);
    let total = v.total();
    let selected = s.resources.selected.min(total.saturating_sub(1));
    let (title, title_note) = match kind {
        Kind::Kernels => (format!("Kernels · {}", v.kernels.len()), None),
        Kind::Shells => {
            let running = v.jobs.iter().filter(|job| resources::job_active(job)).count();
            let done = v.jobs.len().saturating_sub(running);
            (format!("Shells · {running}"), (done > 0).then(|| format!(" · {done} done")))
        }
        Kind::Browser => (format!("Browser tabs · {}", v.tabs.len()), None),
        Kind::Subagents => {
            let working = v.subagents.iter().filter(|c| matches!(c.status, "Working" | "Waiting on child" | "Waiting for approval" | "Waiting for answer")).count();
            (format!("Subagents · {working}/{}", v.subagents.len()), None)
        }
        _ => (kind.title().to_owned(), None),
    };
    let mut heading = row().gap(0.0).grow(1.0).shrink().min_w(0.0)
        .child(text(title).font(BASE_MED).color(t.text).truncate().shrink().min_w(0.0));
    if let Some(note) = title_note {
        heading = heading.child(text(note).font(BASE_MED).color(t.muted).shrink());
    }
    let header = row().key("resources-popover-header").w_full().px(14.0).h(44.0).center_y().gap(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(heading)
        .child(text("esc").font(META).color(t.muted).shrink());
    let mut content = col().w_full().gap(0.0);
    if let Some(e) = &s.resources.error {
        content = content.child(text(format!("Could not refresh: {e}")).font(BASE).color(t.error).wrap().px(14.0).pt(8.0));
    }
    if total == 0 {
        content = content.child(row().w_full().px(14.0).h(52.0).center_y()
            .child(text(empty_label(kind)).font(BASE).color(t.muted)));
    } else {
        let (items, _) = rows(s, k, t, kind, selected, &v, true, kind.subagents(), true);
        let list = col().key("resources-list").w_full().gap(2.0).px(6.0).py(6.0).children(items);
        content = content.child(col().w_full().min_h(0.0).max_h(460.0).child(popover::fit_scroll(list)));
    }
    let footer = row().key("resources-popover-footer").w_full().px(14.0).h(32.0).center_y().gap(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .child(text(hints(kind, &v, total)).font(META).color(t.muted).truncate().grow(1.0).shrink().min_w(0.0));
    col().key("resources-popover").w_full().min_h(0.0).focusable(true).autofocus().on_key(key).key_layer(key)
        .child(header).child(content).child(footer)
}

/// Draw the resources dialog while open. The chip popover is drawn by the location line.
pub fn dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    if !s.resources.open || s.resources.anchored { return; }
    let kind = s.resources.kind;
    let v = view(s, kind);
    let total = v.total();
    let selected = s.resources.selected.min(total.saturating_sub(1));
    let (items, pending) = rows(s, k, t, kind, selected, &v, false, true, false);
    let mut list = col().w_full().gap(2.0).children(items);
    if let Some(d) = pending { list = list.child(d); }
    let footer = crate::dialog_footer::bar(t, Some(&hints(kind, &v, total)), vec![
        text(format!("{total} {}", if total == 1 { "entry" } else { "entries" })).font(META).color(t.muted),
    ]);
    Dialog::new("resources", kind.title()).open(true).width(DIALOG_W).fit().on_close(resources::close)
        .child(col().key("resources-list").w_full().px(16.0).gap(4.0).focusable(true).autofocus().on_key(key)
            .child(col().w_full().max_h(460.0).scroll(ScrollSpec::default()).child(list)))
        .footer(footer)
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::subagent_when;
    use crate::model::Session;

    fn ses(created: f64, updated: f64, last_user: f64, run_started: Option<f64>) -> Session {
        Session { created, updated, last_user, run_started, ..Default::default() }
    }

    #[test]
    fn subagent_popover_shows_running_time_while_live_and_just_now_or_ago_when_done() {
        let s = ses(100.0, 130.0, 130.0, Some(100.0));
        assert_eq!(subagent_when(true, Some(&s), 225.0).as_deref(), Some("2m 05s"));
        assert_eq!(subagent_when(true, Some(&s), 227.0).as_deref(), Some("2m 07s"));
        let waiting = ses(100.0, 130.0, 130.0, Some(100.0));
        assert_eq!(subagent_when(true, Some(&waiting), 161.5).as_deref(), Some("1m 02s"));
        let recent = ses(900.0, 980.0, 950.0, Some(950.0));
        assert_eq!(subagent_when(false, Some(&recent), 1000.0).as_deref(), Some("just now"));
        let older = ses(700.0, 820.0, 800.0, Some(800.0));
        assert_eq!(subagent_when(false, Some(&older), 1000.0).as_deref(), Some("3m ago"));
        let legacy = ses(100.0, 125.0, 120.0, None);
        assert_eq!(subagent_when(true, Some(&legacy), 125.0).as_deref(), Some("5.0s"));
    }
}
