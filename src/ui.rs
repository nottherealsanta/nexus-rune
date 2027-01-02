//! The view: NSH's desktop shell drawn with Rune.
//!
//! ```text
//! ┌ top bar: panel toggle, Sessions/Files/Git ─────────────────────── Record, right panel ┐
//! │rail│ sessions sidebar │ tab strip                                                    │
//! │    │ + New session    │ timeline (one reading column)                                │
//! │    │ Search ⌘K        │                                                              │
//! │    │ rows …           │ approvals / questions, composer card, location line          │
//! │    │ Show archived    │                                                              │
//! └────┴──────────────────┴──────────────────────────────────────────────────────────────┘
//! ```

use std::cell::RefCell;
use std::collections::HashMap;

use rune::{Curve, Cycle, DotCycle, DotCycleDot, Easing, Effect, El, Icon, KeyEvent, ScrollSpec, TextStyle, Transition, Tx, col, el, icon, memo, row, row_reverse, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Markdown, Placement, Popover, ScrollBar, Spinner, TextArea};
use serde_json::Value;

use crate::app::{self, LeftTab, State};
use crate::fmt;
use crate::icons as ic;
use crate::layout::Tab;
use crate::metrics as m;
use crate::pickers;
use crate::model::{Approval, Conn, Question, Session};
use crate::rows::{self, Item, Row, Thought, ToolItem, ToolState};
use crate::theme::{Tokens, agent_color, composer_kit, kit, prose, tokens};

/// The one bar at the top: the sidebar's controls, the tabs and the window's actions.
const TOP_H: f32 = 46.0;
/// The window-button strip above the tabs in zen (macOS only).
const ZEN_DRAG_H: f32 = 32.0;
/// A short pause after the last scroll step before re-running the view for rail marks and the bar.
const SCROLL_SETTLE_S: f64 = 0.12;

thread_local! {
    /// A sticky message bar's opacity, by timeline and message, so scrolling only moves live values.
    static STICKY_OPACITY: RefCell<HashMap<(u64, String), rune::Live<f32>>> = RefCell::new(HashMap::new());
}

fn sticky_opacity(key: &str) -> rune::Live<f32> {
    let id = (rune::current_runtime_id(), key.to_owned());
    STICKY_OPACITY.with(|all| {
        let mut all = all.borrow_mut();
        if all.len() >= 768 && !all.contains_key(&id) { all.clear(); }
        all.entry(id).or_insert_with(|| rune::Live::new(0.0)).clone()
    })
}
const RAIL_W: f32 = 48.0;
const STRIP_H: f32 = 32.0;
pub const DEFAULT_LEFT_W: f32 = 272.0;
pub const DEFAULT_RIGHT_W: f32 = 300.0;
pub const LEFT_MIN_W: f32 = 200.0;
pub const LEFT_MAX_W: f32 = 480.0;
pub const RIGHT_MIN_W: f32 = 240.0;
pub const RIGHT_MAX_W: f32 = 560.0;
const SIDEBAR_HANDLE_HIT_W: f32 = 6.0;
const SIDEBAR_HANDLE_STEP: f32 = 16.0;
/// The narrowest the conversation column may get before the Inspector panel folds away (the 560 px at
/// which the composer's provider joins its row); the remembered open state is not changed.
pub const CONVERSATION_MIN_W: f32 = 560.0;

/// Whether the right sidebar is drawn at window width `w`: open, and, for the Inspector section, only
/// while the conversation column keeps `CONVERSATION_MIN_W`.
pub fn right_docked(s: &State, w: f32) -> bool {
    s.right_open && (!s.right_inspector || w - RAIL_W - if s.left_open { s.left_w } else { 0.0 } - s.right_w >= CONVERSATION_MIN_W)
}

/// The drag limits for the left sidebar at window width `w`, keeping the conversation column at
/// `CONVERSATION_MIN_W` when the window leaves room for the minimum width.
fn left_width_bounds(s: &State, w: f32) -> (f32, f32) {
    let right = if right_docked(s, w) { s.right_w } else { 0.0 };
    let room = w - RAIL_W - right - CONVERSATION_MIN_W;
    (LEFT_MIN_W, LEFT_MAX_W.min(room).max(LEFT_MIN_W))
}

/// The drag limits for the right sidebar at window width `w`, keeping the conversation column at
/// `CONVERSATION_MIN_W` when the window leaves room for the minimum width.
fn right_width_bounds(s: &State, w: f32) -> (f32, f32) {
    let left = if s.left_open { s.left_w } else { 0.0 };
    let room = w - RAIL_W - left - CONVERSATION_MIN_W;
    (RIGHT_MIN_W, RIGHT_MAX_W.min(room).max(RIGHT_MIN_W))
}

pub fn clamp_left_w(s: &State, w: f32, width: f32) -> f32 {
    let (lo, hi) = left_width_bounds(s, w);
    if width.is_finite() { width.clamp(lo, hi) } else { DEFAULT_LEFT_W.clamp(lo, hi) }
}

pub fn clamp_right_w(s: &State, w: f32, width: f32) -> f32 {
    let (lo, hi) = right_width_bounds(s, w);
    if width.is_finite() { width.clamp(lo, hi) } else { DEFAULT_RIGHT_W.clamp(lo, hi) }
}

fn sidebar_drag(s: &mut State, d: &mut rune::Drag, window_w: f32, left: bool) {
    match d.phase {
        rune::Phase::Down => { d.data = if left { s.left_w } else { s.right_w }; }
        rune::Phase::Move => {
            let want = if left { d.data + d.dx } else { d.data - d.dx };
            if left { s.left_w = clamp_left_w(s, window_w, want); }
            else { s.right_w = clamp_right_w(s, window_w, want); }
        }
        rune::Phase::Up => {
            if d.cancelled() {
                if left { s.left_w = d.data; } else { s.right_w = d.data; }
            } else {
                crate::layout_store::save_sidebars(s);
            }
        }
    }
}

fn sidebar_reset(s: &mut State, window_w: f32, left: bool) {
    if left { s.left_w = clamp_left_w(s, window_w, DEFAULT_LEFT_W); }
    else { s.right_w = clamp_right_w(s, window_w, DEFAULT_RIGHT_W); }
    crate::layout_store::save_sidebars(s);
}

fn sidebar_step(s: &mut State, steps: i32, window_w: f32, left: bool) {
    let delta = steps as f32 * SIDEBAR_HANDLE_STEP;
    if left {
        let next = clamp_left_w(s, window_w, s.left_w + delta);
        if (next - s.left_w).abs() > f32::EPSILON { s.left_w = next; crate::layout_store::save_sidebars(s); }
    } else {
        let next = clamp_right_w(s, window_w, s.right_w - delta);
        if (next - s.right_w).abs() > f32::EPSILON { s.right_w = next; crate::layout_store::save_sidebars(s); }
    }
}

fn sidebar_handle(s: &State, t: &Tokens, window_w: f32, left: bool) -> El {
    let width = if left { s.left_w } else { s.right_w };
    let (lo, hi) = if left { left_width_bounds(s, window_w) } else { right_width_bounds(s, window_w) };
    let (key, line_key, label) = if left {
        ("sidebar-handle-left", "sidebar-line-left", "Resize left sidebar")
    } else {
        ("sidebar-handle-right", "sidebar-line-right", "Resize right sidebar")
    };
    let line = if left {
        el().key(line_key).w(1.0).pin(None, Some(0.0), Some(0.0), Some(0.0))
    } else {
        el().key(line_key).w(1.0).pin(Some(0.0), Some(0.0), None, Some(0.0))
    };
    // The step between the surfaces is the edge; the line only answers the pointer and keyboard.
    let line = line.fill(rune::Color::TRANSPARENT).group_fill(t.accent).group_press().press_fill(t.accent).a11y_hidden();
    let hit_pin = if left {
        (None, Some(0.0), Some(0.0), Some(0.0))
    } else {
        (Some(0.0), Some(0.0), None, Some(0.0))
    };
    el().key(key).w(SIDEBAR_HANDLE_HIT_W).pin(hit_pin.0, hit_pin.1, hit_pin.2, hit_pin.3)
        .hit().cursor(rune::Cursor::ResizeColumn)
        .role("separator").orientation(rune::Orientation::Vertical)
        .label(label).help(format!("{label}. Drag to resize, double-click to reset, arrow keys step {SIDEBAR_HANDLE_STEP:.0} px."))
        .range_value(f64::from(width), f64::from(lo), f64::from(hi))
        .range_step(f64::from(SIDEBAR_HANDLE_STEP))
        // A drag or a plain Tab never leaves the handle focused; with full keyboard access its line shows the focus.
        .focusable(true).preserve_focus_on_press(true).no_focus_ring()
        .hover_group().press_group()
        .on_drag(move |s: &mut State, d: &mut rune::Drag, _: &mut Tx| sidebar_drag(s, d, window_w, left))
        .on_double_press(move |s: &mut State| sidebar_reset(s, window_w, left))
        .on_step(move |s: &mut State, steps: i32, _: &mut Tx| sidebar_step(s, steps, window_w, left))
        .child(line)
}
pub const COLUMN: f32 = 946.0;

pub const BASE: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);
pub const BASE_MED: TextStyle = TextStyle::new(14.0, 500.0).lh(20.0);
pub const BASE_BOLD: TextStyle = TextStyle::new(14.0, 700.0).lh(20.0);
pub const META_MED: TextStyle = TextStyle::new(12.0, 500.0).lh(16.0).features("'tnum' 1");
pub const META: TextStyle = TextStyle::new(12.0, 400.0).lh(16.0).features("'tnum' 1");
const PROSE: TextStyle = TextStyle::new(16.0, 400.0).lh(24.0);
/// The composer input's text, as [`crate::theme::composer_kit`] sets it (16 on 24). Dictation
/// overlays use it so they sit on the TextArea's text line rather than a line of their own.
pub const COMPOSER_TEXT: TextStyle = TextStyle::new(16.0, 400.0).lh(24.0);
pub const MONO: TextStyle = TextStyle::new(12.0, 400.0).lh(18.0).mono();
pub(crate) const ARG: TextStyle = TextStyle::new(12.0, 400.0).lh(20.0).mono();
const RAIL_COUNT: TextStyle = TextStyle::new(10.0, 400.0).lh(12.0).mono().features("'tnum' 1");
const RAIL_LABEL: TextStyle = TextStyle::new(15.0, 500.0).lh(20.0).features("'tnum' 1");

/// A turn footer's open details popover: its footer key and rendered rows.
#[derive(Clone, Debug)]
pub struct OpenDetails {
    pub footer_key: String,
    pub details: Vec<String>,
}

/// The turn-details popover state: click-open, pointer-leave close with a short grace so the
/// pointer can cross from the footer into the card.
#[derive(Default)]
pub struct TurnDetails {
    pub open: Option<OpenDetails>,
    pub footer_hovered: bool,
    pub card_hovered: bool,
    pub close_at: Option<f64>,
    pub clock: f64,
}

pub(crate) fn details_popover_key(footer_key: &str) -> String { format!("turn-details:{footer_key}") }
pub(crate) fn details_trigger_key(footer_key: &str) -> String { format!("{}-trigger", details_popover_key(footer_key)) }
fn details_card_key(footer_key: &str) -> String { format!("{}-card", details_popover_key(footer_key)) }

impl TurnDetails {
    pub fn is_open(&self, footer_key: &str) -> bool {
        self.open.as_ref().is_some_and(|o| o.footer_key == footer_key)
    }

    pub fn toggle(&mut self, footer_key: &str, details: Vec<String>) {
        if self.is_open(footer_key) { self.close(); return; }
        self.open = Some(OpenDetails { footer_key: footer_key.to_owned(), details });
        self.footer_hovered = true;
        self.card_hovered = false;
        self.close_at = None;
    }

    pub fn close(&mut self) -> bool {
        let was = self.open.is_some();
        self.open = None;
        self.footer_hovered = false;
        self.card_hovered = false;
        self.close_at = None;
        was
    }

    pub fn footer_hover(&mut self, footer_key: &str, inside: bool, tx: &mut Tx) {
        if !self.is_open(footer_key) { return; }
        self.footer_hovered = inside;
        self.after_hover_change(tx);
    }

    pub fn card_hover(&mut self, inside: bool, tx: &mut Tx) {
        if self.open.is_none() { return; }
        self.card_hovered = inside;
        self.after_hover_change(tx);
    }

    fn after_hover_change(&mut self, tx: &mut Tx) {
        if self.footer_hovered || self.card_hovered || self.open.is_none() {
            self.close_at = None;
        } else if self.close_at.is_none() {
            self.close_at = Some(self.clock + 0.2);
            tx.wake_after(std::time::Duration::from_millis(200));
        }
    }

    pub fn poll(&mut self, clock: f64, tx: &mut Tx) -> bool {
        self.clock = clock;
        let Some(at) = self.close_at else { return false };
        if self.footer_hovered || self.card_hovered {
            self.close_at = None;
            return false;
        }
        if clock >= at {
            self.close_at = None;
            self.close();
            return true;
        }
        let rem = ((at - clock) * 1000.0).ceil().max(1.0) as u64;
        tx.wake_after(std::time::Duration::from_millis(rem));
        false
    }
}

fn turn_details_body(open: &OpenDetails, t: &Tokens) -> El {
    let footer_key = open.footer_key.clone();
    let trigger_key = details_trigger_key(&footer_key);
    let card_key = details_card_key(&footer_key);
    let mut rows = Vec::new();
    for (i, line) in open.details.iter().enumerate().skip(1) {
        rows.push(text(line.clone()).font(BASE).color(t.text).wrap_anywhere().max_w(520.0).key(format!("turn-details-row:{i}")));
    }
    let body = crate::rail_hover::popover_card("Turn details", rows, t).key("turn-details-body")
        .on_escape(|s: &mut State, _: &mut Tx| {
            if s.turn_details.close() { s.ui_version += 1; }
        });
    body.on_any_press(move |_s: &mut State, _btn: rune::PointerButton, p: rune::PointerEvent, tx: &mut Tx| {
        let (px, py) = (p.window().x, p.window().y);
        let trigger_key = trigger_key.clone();
        let card_key = card_key.clone();
        tx.read_layout(trigger_key, move |_s: &mut State, rect, tx: &mut Tx| {
            if rect.is_some_and(|[x, y, w, h]| px >= x && px <= x + w && py >= y && py <= y + h) { return; }
            let card_key = card_key.clone();
            tx.read_layout(card_key, move |s: &mut State, rect, _| {
                if rect.is_some_and(|[x, y, w, h]| px >= x && px <= x + w && py >= y && py <= y + h) { return; }
                if s.turn_details.close() { s.ui_version += 1; }
            });
        });
    })
}

fn turn_details_layer(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(open) = &s.turn_details.open else { return };
    let key = details_popover_key(&open.footer_key);
    let body = turn_details_body(open, t);
    let card = rune_kit::HoverCard::new(key)
        .open(true)
        .placement(Placement::BottomEnd)
        .gutter(8.0)
        .min_width(180.0)
        .max_width(520.0)
        .label("Turn details")
        .on_hover_tx(|s: &mut State, inside, tx| s.turn_details.card_hover(inside, tx))
        .child(body)
        .build(k, layer);
    let _ = card;
}

pub fn view(s: &State, cx: &mut rune::Cx<State>) -> El {
    cx.zoom(s.zoom);
    let system_reduced = cx.system_reduced_motion();
    s.system_reduced_motion.set(system_reduced);
    // Settings › Appearance › Animations (`ui.reduced_motion`) drives the same spring/reveal switches as
    // the system's Reduce Motion, and activity.rs honours both.
    let reduced = system_reduced || crate::activity::config_reduced_motion(s.config.as_ref());
    cx.reduced_motion(reduced);
    let dark = s.dark.unwrap_or_else(|| cx.system_dark());
    s.resolved_dark.set(dark);
    // A phone-width window (or any iPhone, or a coarse-pointer landscape phone) is the cut-down phone client,
    // not a squeezed desktop (plans/05 "Mobile scope").
    let (w, h) = cx.window_size();
    // The Android root is padded by the system bars and keyboard (`lib.rs`), so lay out in what is left.
    #[cfg(target_os = "android")]
    let h = {
        let [top, _, bottom, _] = cx.safe_area();
        h - top - bottom.max(cx.keyboard_inset())
    };
    let k = kit(dark);
    let t = tokens(dark);
    let web_touch = cfg!(target_arch = "wasm32") && cx.touch_controls();
    let phone = crate::phone::phone_layout(w, h, crate::phone::iphone(), web_touch);
    s.phone_layout.set(phone);
    crate::theme::use_phone(phone);
    if phone { return with_splash(s, t, w, h, crate::phone_ui::view(s, cx, dark)); }
    if s.onboarding.open { return with_splash(s, t, w, h, crate::onboarding_ui::view(s, cx, dark)); }
    // One focus ring for keyboard focus everywhere: the runtime's own ring is blue, while the kit's fields
    // already ring in the accent.
    cx.focus_ring(2.0, 2.0, t.accent);
    let inset = cx.titlebar_inset();
    let mut layer = Vec::new();
    let base = if s.zen.is_some() {
        s.hidden_groups.set(0);
        // On macOS a bare strip keeps the window buttons clear of the tabs and moves the window.
        let drag = (inset > 0.0).then(|| row().key("zen-drag").w_full().h(ZEN_DRAG_H).fill(t.sidebar).window_drag());
        col().key("zen").w_full().h_full().fill(t.canvas)
            .children(drag)
            .child(col().key("zen-centre").w_full().grow(1.0).min_h(0.0)
                .child(group_box(s, s.layout.focus_id(), k, t, dark, w, true, &mut layer)))
    } else if s.centre == app::Centre::Settings {
        crate::settings::page_view(s, k, t, (w, h), inset, &mut layer)
    } else {
        let mut body = row().key("body").w_full().grow(1.0).min_h(0.0).child(rail(s, k, t, dark, &mut layer).key("rail"));
        if s.left_open { body = body.child(left_sidebar(s, k, t, dark, w).key("left")); }
        let docked = right_docked(s, w);
        let centre_w = w - RAIL_W - if s.left_open { s.left_w } else { 0.0 } - if docked { s.right_w } else { 0.0 };
        // With one group on screen its tabs are in the top bar; a split keeps a strip over each group.
        let tabs_on_top = s.layout.groups.len() == 1 || crate::layout::collapsed(&s.layout, centre_w, h - TOP_H);
        body = body.child(centre(s, k, t, dark, centre_w, h - TOP_H, w, &mut layer).key("centre"));
        if docked { body = body.child(right_sidebar(s, t, w).key("right")); }
        col().w_full().h_full().fill(t.canvas)
            .child(top_bar(s, k, t, dark, inset, w, tabs_on_top, &mut layer).key("top"))
            .child(body)
    };
    crate::quote_selection::overlay(s, cx, t, &mut layer);
    turn_details_layer(s, k, t, &mut layer);
    zen_indicator(s, t, w, &mut layer);
    crate::breadcrumbs::dropdown(s, t, (w, h), &mut layer);
    crate::panes::switcher(s, k, t, &mut layer);
    // The recorder is a base modal: the command palette (and the quit confirmation it opens)
    // draws above it, as NSH's dialog stack does.
    crate::recorder_ui::stage(s, k, t, w, &mut layer);
    crate::commands::palette(s, k, t, &mut layer);
    crate::quick_open::dialog(s, k, t, &mut layer);
    crate::commands::turn_picker_dialog(s, k, t, &mut layer);
    crate::general_agents::picker_dialog(s, k, t, &mut layer);
    crate::general_edit::dialog(s, k, t, &mut layer);
    crate::projects_overview::dialog(s, k, t, &mut layer);
    crate::resources_ui::dialog(s, k, t, &mut layer);
    crate::context_detail::dialog(s, k, t, (w, h), &mut layer);
    crate::learn::dialog(s, k, t, &mut layer);
    crate::inspector_ui::dialog(s, k, t, &mut layer);
    crate::manager_ui::stage(s, k, t, (w, h), &mut layer);
    crate::manager_ui::context_dialog(s, k, t, &mut layer);
    crate::row_menu::view(s, t, (w, h), &mut layer);
    crate::scheduled::sidebar_menu_view(s, t, (w, h), &mut layer);
    crate::browser_comment::browser_comment_bar::popup(s, t, (w, h), &mut layer);
    crate::browser_pane::more_popup(s, t, (w, h), &mut layer);
    crate::timeline_menu::view(s, t, (w, h), &mut layer);
    crate::markdown_links::menu_view(s, t, (w, h), &mut layer);
    crate::editor::tabs::menu_view(s, t, (w, h), &mut layer);
    crate::panes::file_menu_view(s, t, (w, h), &mut layer);
    crate::ticket_new::dialog(s, k, t, &mut layer);
    // After New ticket: dictating there can ask to download the speech model.
    crate::commands::dialogs(s, k, t, &mut layer);
    crate::panes::file_dialogs(s, k, t, &mut layer);
    crate::compare::dialog(s, k, t, &mut layer);
    crate::git_actions::dialogs(s, k, t, &mut layer);
    crate::scm::dialogs(s, k, t, &mut layer);
    crate::compose::history_dialog(s, k, t, &mut layer);
    crate::timeline_images::dialog(s, k, &mut layer);
    crate::diagram_view::dialog(s, k, t, (w, h), &mut layer);
    crate::image_edit::dialog(s, k, t, &mut layer);
    text_detail_dialog(s, k, t, (w, h), &mut layer);
    subagent_done_dialog(s, k, t, &mut layer);
    notifications(s, k, t, &mut layer);
    crate::needs::dialog(s, k, t, &mut layer);
    crate::alerts::toasts_view(s, t, w, &mut layer);
    crate::alerts::dialog(s, k, t, &mut layer);
    crate::retry_notices::dialog(s, k, t, &mut layer);
    crate::alerts::blocking(s, k, t, &mut layer);
    if let Some(stage) = crate::connect_ui::stage(s, t, w, h) { layer.push(stage); }
    crate::usage_ui::dialog(s, k, t, (w, h), &mut layer);
    crate::btw::dialog(s, k, t, &mut layer);
    crate::automations::dialog(s, k, t, &mut layer);
    crate::scheduled::dialog(s, k, t, &mut layer);
    crate::scheduled::sidebar_dialog(s, k, t, &mut layer);
    dialogs_enter_with_scale(&mut layer, reduced);
    if let Some(splash) = s.splash.view(t, w, h) { layer.push(splash); }
    rune_kit::root(base, layer)
}

/// Small floating pill in zen for approvals or questions hidden by zen; clicking leaves zen and opens
/// the waiting session.
fn zen_indicator(s: &State, t: &Tokens, window_w: f32, layer: &mut Vec<El>) {
    let Some((id, count)) = app::zen_waiting(s) else { return };
    let label = if count == 1 { "1 item waiting for you. Leave zen and show it.".into() } else { format!("{count} items waiting for you. Leave zen and show the first.") };
    let words = if count == 1 { "1 waiting".to_owned() } else { format!("{count} waiting") };
    let pill = row().key("zen-waiting").h(28.0).px(10.0).gap(6.0).center_y().radius(m::RADIUS_CONTROL).fill(t.raised)
        .border(1.0, t.border_strong).hover_fill(t.hover).role("button").label(label.clone()).help(label)
        .child(text("◆").font(BASE).color(t.accent))
        .child(text(words).font(BASE).color(t.text))
        .on_press(move |s: &mut State| {
            crate::app::exit_zen(s);
            crate::app::open_session(s, id.clone());
        });
    layer.push(el().key("zen-waiting-layer").absolute((window_w - 172.0).max(12.0), 12.0).child(pill));
}

fn with_splash(s: &State, t: &Tokens, w: f32, h: f32, base: El) -> El {
    // Keep the outer root in place whether or not the splash is up, so removing it never
    // remounts the client beneath (a press that spans the final frame must still land).
    let mut root = el().key("splash-host").w_full().h_full().child(base.w_full().h_full());
    if let Some(splash) = s.splash.view(t, w, h) { root = root.child(splash); }
    root
}

/// `rune-kit`'s Dialog has no transition hook, so its panel and scrim mount on the runtime's
/// default 0.3 s opacity fade. Each dialog's panel layer (`<key>-layer`) gets a 0.98 scale that
/// settles over 180 ms and a separate 100 ms fade, both strong ease-out (exits run shorter), so
/// the panel reads solid while it is still settling. The scrim (`<key>-scrim`) is retimed to the
/// same 100 ms fade. Each wrapper lands the panel whole, so the entrances do not stack.
fn dialogs_enter_with_scale(layer: &mut Vec<El>, reduced: bool) {
    let ease = Easing::cubic(0.23, 1.0, 0.32, 1.0);
    for slot in layer.iter_mut() {
        let Some(key) = slot.key_ref().map(str::to_owned) else { continue };
        if key.ends_with("-scrim") {
            // `token_motion` only drives the scrim's fill; its presence fade is still the kit default.
            let scrim = std::mem::replace(slot, el());
            *slot = scrim
                .transition(Transition::opacity())
                .transition_motion(Curve::tween(0.10, ease), Curve::tween(0.09, ease));
            continue;
        }
        if !key.ends_with("-layer") { continue }
        let dialog = std::mem::replace(slot, el());
        // Land the dialog's own panel whole inside the fade, so only the wrappers' motion plays.
        let inner = el()
            .key(format!("{key}-motion-inner"))
            .w_full()
            .h_full()
            .instant_entrances()
            .child(dialog);
        let fade = el()
            .key(format!("{key}-motion-fade"))
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .transition(Transition::opacity())
            .transition_motion(Curve::tween(0.10, ease), Curve::tween(0.09, ease))
            .child(inner);
        let mut wrapper = el()
            .key(format!("{key}-motion"))
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .child(fade);
        if reduced {
            wrapper = wrapper.transition(Transition::none());
        } else {
            let settle = Effect { scale: 0.98, opacity: 1.0, ..Effect::IDENTITY };
            wrapper = wrapper
                .transition(Transition { insertion: settle, removal: settle, ..Transition::scale(0.98) })
                .transition_motion(Curve::tween(0.18, ease), Curve::tween(0.14, ease));
        }
        *slot = wrapper;
    }
}

// ------------------------------------------------------------------------------------------ pieces

fn glyph(i: &'static Icon, size: f32, c: rune::Color) -> El { icon(i, size).color(c) }
fn checkmark(c: rune::Color) -> El { el().size(12.0, 12.0).center().child(text("✓").font(META).color(c)) }

pub(crate) fn copy_confirmed(s: &State, key: &str) -> bool { s.copy_feedback.contains_key(key) }

fn record_copy_result(s: &mut State, key: String, success: bool) -> Option<u64> {
    if !success { return None; }
    s.copy_feedback_seq = s.copy_feedback_seq.wrapping_add(1);
    let seq = s.copy_feedback_seq;
    s.copy_feedback.insert(key, seq);
    // Timeline rows are memoized on the model's version; without this the mark waits for another change.
    s.model.bump();
    Some(seq)
}

fn clear_copy_feedback(s: &mut State, key: &str, seq: u64) -> bool {
    if s.copy_feedback.get(key) != Some(&seq) { return false; }
    s.copy_feedback.remove(key);
    s.model.bump();
    true
}

pub(crate) fn copy_with_feedback(_s: &mut State, tx: &mut Tx, key: String, text: String) {
    tx.copy_then(text, move |s: &mut State, result, _tx: &mut Tx| {
        let Some(seq) = record_copy_result(s, key.clone(), result.is_ok()) else { return; };
        crate::net::after(&s.handle, 1.5, move |s: &mut State, _| {
            clear_copy_feedback(s, &key, seq);
        });
    });
}

pub(crate) fn dots_full(size: f32, ink: rune::Color) -> El {
    let u = size / 16.0;
    let side = 2.0 * u;
    let mut e = el().size(size, size).pixel_snap(false);
    for gy in -2..=2 {
        for gx in -2..=2 {
            let x = (8.0 + f32::from(gx as i8) * 3.0 - 1.0) * u;
            let y = (8.0 + f32::from(gy as i8) * 3.0 - 1.0) * u;
            e = e.child(el().absolute(x, y).size(side, side).radius(side * 0.24).fill(ink).a11y_hidden());
        }
    }
    e
}

/// A square icon button: no fill at rest, a quiet one when selected.
fn icon_button(i: &'static Icon, label: &str, size: f32, selected: bool, t: &Tokens) -> El {
    let b = el().size(size, size).radius(m::RADIUS_SMALL).center().role("button").label(label.to_owned()).help(label.to_owned())
        .press_scale(0.97)
        .press_motion(rune::tok::motion::INSTANT, rune::tok::motion::SNAP)
        .child(glyph(i, 16.0, if selected { t.text } else { t.muted }));
    if selected { b.fill(t.sidebar_selected) } else { b.hover_fill(t.hover) }
}

/// The amber diamond: the one mark of "needs you".
pub(crate) fn needs_mark(t: &Tokens, size: f32) -> El { crate::phone_parts::diamond(t, size).a11y_hidden() }

/// Sessions waiting for an answer outside the selected session's tree, one id each, most recently updated first.
pub(crate) fn waiting_elsewhere(m: &crate::model::Model) -> Vec<String> {
    let selected = m.selected();
    let core = m.sessions.values().filter(|x| m.has_attention && x.parent_id.is_none() && !x.archived && m.attention(&x.id)).map(|x| x.id.clone());
    let mut ids: Vec<String> = m.approvals.values().map(|a| a.session_id.clone())
        .chain(m.questions.values().map(|q| q.session_id.clone()))
        // With Core's attention a root stands for its whole tree, so a subagent's request is not counted twice.
        .map(|id| if m.has_attention { m.root_of(&id).to_owned() } else { id })
        .chain(core)
        .filter(|id| selected.is_none_or(|sel| !m.in_tree(id, sel) && !m.in_tree(sel, id)))
        .collect();
    ids.sort();
    ids.dedup();
    ids.sort_by(|a, b| {
        let at = |id: &str| m.sessions.get(id).map_or(0.0, |s| s.updated);
        at(b).total_cmp(&at(a)).then(a.cmp(b))
    });
    ids
}

#[allow(clippy::too_many_arguments)]
fn top_bar(s: &State, k: &Kit, t: &Tokens, dark: bool, inset: f32, window_w: f32, tabs_on_top: bool, layer: &mut Vec<El>) -> El {
    let toggle = icon_button(&ic::PANEL_LEFT, "Toggle left sidebar", 32.0, false, t)
        .key("left-toggle")
        .on_press(|s: &mut State| s.left_open = !s.left_open);
    // The sidebar button follows the window's own buttons; without them it sits over the rail.
    let lead = if inset > 0.0 { inset + 2.0 } else { 0.0 };
    let toggle_w = if inset > 0.0 { 32.0 } else { RAIL_W };
    let mut left = row().center_y().gap(2.0).child(el().w(toggle_w).center().child(toggle));
    if s.left_open {
        // Search has no icon here: `editor.find_in_files` (⌘⇧F) and the palette open it.
        let tab = |which: LeftTab, cmd: &str, i: &'static Icon, label: &str| {
            let tip = match crate::commands::by_id(cmd).and_then(|c| c.key.as_deref()) {
                Some(k) => format!("{label}  {}", crate::commands::key_label(k)),
                None => label.to_owned(),
            };
            icon_button(i, label, 32.0, s.left_tab == which, t).key(label.to_owned()).help(tip)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    app::show_left(s, which);
                    tx.instant();
                })
        };
        // The views end at the sidebar's edge. The button and the three views are the narrowest this group may get.
        left = left.w(s.left_w + RAIL_W - lead).min_w(toggle_w + 110.0).shrink().child(el().grow(1.0)).child(
            row().key("left-views").gap(2.0).pr(m::SPACE_2)
                .child(tab(LeftTab::Sessions, "sidebar.sessions", &ic::SESSIONS, "Sessions"))
                .child(tab(LeftTab::Files, "sidebar.files", &ic::FILES, "Files"))
                .child(tab(LeftTab::Git, "sidebar.git", &ic::BRANCH, "Git")),
        );
    }
    let mut right = row().center_y().gap(4.0).px(8.0);
    // Only the sessions not on screen: the one that is shows its own request.
    let elsewhere = waiting_elsewhere(&s.model);
    if let Some(first) = elsewhere.first().cloned() {
        let n = elsewhere.len();
        let words = format!("{n} need{} you", if n == 1 { "s" } else { "" });
        let label = format!("{n} other session{} waiting for input", if n == 1 { "" } else { "s" });
        right = right.child(row().key("waiting-elsewhere").h(28.0).px(10.0).gap(8.0).center_y().radius(m::RADIUS_SMALL).fill(t.sidebar_selected).hover_fill(t.row_selected)
            .role("button").label(label.clone()).help(format!("{label}. Opens the waiting session."))
            .child(needs_mark(t, 7.0))
            .child(text(words).font(META_MED).color(t.text))
            .on_press(move |s: &mut State| { s.notifications_open = false; app::open_session(s, first.clone()); }));
    }
    if let Some((word, detail)) = s.connection_status() {
        if !crate::alerts::connection_banner_shown(s) {
            let c = if matches!(s.connection(), Conn::Connecting) { t.muted } else { t.error };
            let mark = match s.connection() { Conn::Connecting => "◌", Conn::Incompatible { .. } => "✕", _ => "!" };
            right = right.child(row().key("conn").gap(4.0).center_y()
                .child(text(mark).font(BASE).color(c))
                .child(text(word).font(BASE).color(c).help(detail)));
        }
    }
    let text_button = |key: &'static str, label: String, color: rune::Color, cmd: &'static str| {
        el().key(key).h(28.0).px(8.0).radius(3.0).center().hover_fill(t.hover).role("button").label(label.clone())
            .child(text(label).font(BASE).color(color))
            .on_press(move |s: &mut State, tx: &mut Tx| crate::commands::run(s, cmd, tx))
    };
    let unread = s.alerts.unread();
    if unread > 0 {
        right = right.child(text_button("notifications", unread.to_string(), t.secondary, "notifications.open")
            .label(format!("{unread} unread notification{}", if unread == 1 { "" } else { "s" }))
            .help("Notifications. Middle-click marks all read.")
            .on_middle_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "notifications.mark_all_read", tx)));
    }
    // One Manager control (navigation.header manager_button): left click starts/ends the call with voice,
    // right click opens its small menu, which also carries the wake-word toggle.
    let manager_on = s.manager.as_ref().and_then(|m| m["enabled"].as_bool()).unwrap_or(false);
    if manager_on || crate::wake::AVAILABLE {
        right = right.child(crate::manager_ui::header_control(s, t, dark, window_w, "manager"));
    }
    right = right.child(icon_button(&ic::PANEL_RIGHT, "Toggle right sidebar", 32.0, s.right_open, t).key("right")
        .on_press(|s: &mut State| app::set_details_open(s, !s.right_open)));
    let mut bar = row().w_full().h(TOP_H).center_y().fill(t.sidebar).window_drag().pl(lead).child(left.key("left"));
    if tabs_on_top { bar = bar.child(tab_strip(s, s.layout.focus_id(), true, k, t, layer).key("strip")); }
    bar.child(el().grow(1.0).key("gap")).child(right.key("actions"))
}

// ------------------------------------------------------------------------------------- project rail

/// The sessions list's group key for the Manager's sessions (real project ids are never this).
pub(crate) const GENERAL_RAIL: &str = "general";

/// Rail keyboard order: General first, then the projects in their stored order.
pub(crate) fn rail_order(m: &crate::model::Model) -> Vec<String> {
    std::iter::once(GENERAL_RAIL.to_owned()).chain(m.ordered_projects().iter().map(|p| p.id.clone())).collect()
}

fn rail_count(n: usize) -> String {
    if n == 0 { " ".to_owned() } else if n > 9 { "*".to_owned() } else { n.to_string() }
}

/// The top and bottom counter rows for a rail tile: needs you and unread above,
/// running and idle below.
fn rail_corners(counts: [usize; 4], t: &Tokens) -> (El, El) {
    let tones = [t.warning, t.agents[1], t.success, t.muted];
    let corner = |i: usize| text(rail_count(counts[i])).font(RAIL_COUNT).color(tones[i]);
    (
        row().w_full().px(4.0).justify_between().child(corner(0)).child(corner(1)),
        row().w_full().px(4.0).justify_between().child(corner(2)).child(corner(3)),
    )
}

/// The diamond General tile pinned first in the rail: not a project, never draggable or reorderable.
fn general_tile(s: &State, t: &Tokens) -> El {
    let m = &s.model;
    let counts = m.general_counts();
    let current = s.general;
    let keyed = s.project_rail_focused && s.focused_rail_project.as_deref().map_or(current, |id| id == GENERAL_RAIL);
    let colour = if keyed { t.accent } else if m.general_running() { t.text } else { t.muted };
    let (top, bottom) = rail_corners(counts, t);
    let names = ["attention", "unread", "running", "idle"];
    let detail = names.iter().enumerate().map(|(i, w)| format!("{} {w}", counts[i])).collect::<Vec<_>>().join(", ");
    let mut tile = col().key(GENERAL_RAIL).size(42.0, 46.0).radius(crate::metrics::RADIUS_SMALL).items_center().justify_center().role("button").focusable(true)
        .label(format!("General · {detail}")).focus_selected(current)
        .press_scale(0.97)
        .press_motion(rune::tok::motion::INSTANT, rune::tok::motion::SNAP)
        .child(top)
        .child(glyph(&ic::DIAMOND, 14.0, colour).key("general-diamond"))
        .child(bottom)
        .on_focus_change(|s: &mut State, focused, _: &mut Tx| {
            if focused { s.focused_rail_project = Some(GENERAL_RAIL.to_owned()); }
            else if s.focused_rail_project.as_deref() == Some(GENERAL_RAIL) { s.focused_rail_project = None; }
        })
        .on_press(|s: &mut State, tx: &mut Tx| { s.rail_hover.dismiss(); app::show_general(s); tx.instant(); });
    if counts.iter().all(|n| *n == 0) { tile = tile.child(el().w(12.0).h(1.0).fill(t.border.alpha(0.5))); }
    if current { tile.fill(t.sidebar_selected) } else if keyed { tile.fill(t.active) } else { tile.hover_fill(t.hover) }
}

fn rail(s: &State, k: &Kit, t: &Tokens, dark: bool, layer: &mut Vec<El>) -> El {
    let m = &s.model;
    let minute = (s.now / 60.0) as i64;
    let hovered_open = s.rail_hover.open.clone();
    let usage_open = s.usage_hover.open;
    let mut rail_body = memo("rail", (m.version, s.project.clone(), s.general, s.left_open, minute, dark, (s.centre, s.board.needs_count, crate::board::focused_active(s)), hovered_open.clone(), usage_open, s.project_rail_focused, s.session_list_focused, s.focused_rail_project.clone()), || {
        let marks = m.project_marks();
        let mut tiles = col().w_full().items_center().gap(6.0).pt(6.0).pb(8.0);
        let order: Vec<String> = m.ordered_projects().iter().map(|p| p.id.clone()).collect();
        tiles = tiles.child(general_tile(s, t))
            .child(row().key("rail-general-sep").w_full().px(12.0).py(2.0).child(el().grow(1.0).h(1.0).fill(t.border)));
        for (index, p) in m.ordered_projects().into_iter().enumerate() {
            let counts = m.project_counts(&p.id);
            let current = !s.general && s.project.as_deref() == Some(p.id.as_str());
            let keyed = s.project_rail_focused && s.focused_rail_project.as_deref().map_or(current, |id| id == p.id);
            let label = marks.get(&p.id).cloned().unwrap_or_else(|| "?".to_owned());
            let label_color = if keyed { t.accent } else if m.project_running(&p.id) { t.text } else { t.muted };
            let names = ["attention", "unread", "running", "idle"];
            let detail = names.iter().enumerate().map(|(i, w)| format!("{} {w}", counts[i])).collect::<Vec<_>>().join(", ");
            let (top, bottom) = rail_corners(counts, t);
            let pid = p.id.clone();
            let hover_pid = p.id.clone();
            let focus_pid = p.id.clone();
            let menu_pid = p.id.clone();
            let mut tile = col().key(p.id.clone()).size(42.0, 46.0).radius(crate::metrics::RADIUS_SMALL).items_center().justify_center().role("button").focusable(true)
                .label(format!("{} · {detail}", p.name)).focus_selected(current)
                .press_scale(0.97)
                .press_motion(rune::tok::motion::INSTANT, rune::tok::motion::SNAP)
                .child(top)
                .child(text(label).font(RAIL_LABEL).color(label_color))
                .child(bottom)
                .on_hover_change(move |s: &mut State, inside, tx: &mut Tx| {
                    if inside { s.rail_hover.enter(hover_pid.clone(), tx); }
                    else { s.rail_hover.leave(&hover_pid); }
                })
                .on_focus_change(move |s: &mut State, focused, _: &mut Tx| {
                    if focused { s.rail_hover.show_now(focus_pid.clone()); s.focused_rail_project = Some(focus_pid.clone()); }
                    else {
                        s.rail_hover.leave(&focus_pid);
                        if s.focused_rail_project.as_deref() == Some(&focus_pid) { s.focused_rail_project = None; }
                    }
                })
                .on_press(move |s: &mut State, tx: &mut Tx| { s.rail_hover.dismiss(); app::press_project(s, pid.clone()); if s.model.selected().is_none() { tx.focus("composer", false); } tx.instant(); })
                .on_secondary_press(move |s: &mut State, p: rune::PointerPress, _: &mut Tx| { s.rail_hover.dismiss(); crate::row_menu::open_project(s, menu_pid.clone(), (p.x, p.y)); })
                .drag_payload(crate::row_menu::ProjectDrag(p.id.clone()))
                .on_payload_drop_as({
                    let order = order.clone();
                    move |s: &mut State, d: &crate::row_menu::ProjectDrag, _: rune::PointerEvent, _: &mut Tx| {
                        if let Some(body) = crate::row_menu::drop_move(&order, &d.0, index) {
                            crate::net::send(&s.handle, "POST", format!("/api/project/{}/move", d.0), Some(body), |s: &mut State, r, _: &mut Tx| if let Err(e) = r { s.notice = Some(e); });
                        }
                    }
                });
            if counts.iter().all(|n| *n == 0) { tile = tile.child(el().w(12.0).h(1.0).fill(t.border.alpha(0.5))); }
            tile = if current { tile.fill(t.sidebar_selected) } else if keyed { tile.fill(t.active) } else { tile.hover_fill(t.hover) };
            let mut tile_layer = Vec::new();
            tile = crate::rail_hover::wrap_tile(s, &p.id, &p.name, &p.path, counts, tile, k, t, &mut tile_layer);
            tiles = tiles.child(tile);
        }
        let foot = |i: &'static Icon, label: &str, cmd: &'static str, on: bool, with_help: bool| {
            let mut b = el().key(label.to_owned()).size(32.0, 32.0).radius(crate::metrics::RADIUS_SMALL).center().fill(if on { t.sidebar_selected } else { rune::Color::TRANSPARENT }).hover_fill(t.hover)
                .role("button").label(label.to_owned())
                .press_scale(0.97)
                .press_motion(rune::tok::motion::INSTANT, rune::tok::motion::SNAP)
                .child(glyph(i, 16.0, if on { t.text } else { t.muted }))
                .on_press(move |s: &mut State, tx: &mut Tx| crate::commands::run(s, cmd, tx));
            if with_help { b = b.help(label.to_owned()); }
            b
        };
        let mut usage_btn = foot(&ic::GAUGE, "Provider usage", "app.usage", false, false)
            .on_hover_change(|s: &mut State, inside, tx: &mut Tx| {
                if inside {
                    crate::rail_hover::load_usage_snapshot(s);
                    s.usage_hover.enter(tx);
                } else {
                    s.usage_hover.leave();
                }
            });
        let mut usage_layer = Vec::new();
        usage_btn = crate::rail_hover::wrap_usage(s, usage_btn, k, t, &mut usage_layer);
        let rail_col = col().w(RAIL_W).h_full().fill(t.sidebar)
            .child(col().key("tiles").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).focusable(true).no_focus_ring()
                .on_focus_within_change(|s: &mut State, on, _| s.project_rail_focused = on)
                .on_key(|s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
                    if !ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.shift {
                        match ev.key {
                            rune::Key::Left => { crate::projects_overview::open(s); return true; }
                            rune::Key::Right | rune::Key::Escape => {
                                crate::commands::run(s, "sidebar.step_back", tx);
                                return true;
                            }
                            rune::Key::Up | rune::Key::Down => {
                                let ids = rail_order(&s.model);
                                if !ids.is_empty() {
                                    let current = s.focused_rail_project.as_deref().or(if s.general { Some(GENERAL_RAIL) } else { s.project.as_deref() });
                                    let at = current.and_then(|id| ids.iter().position(|v| v == id)).unwrap_or(0);
                                    let next = if ev.key == rune::Key::Up { at.saturating_sub(1) } else { (at + 1).min(ids.len() - 1) };
                                    s.focused_rail_project = Some(ids[next].clone());
                                    if ids[next] == GENERAL_RAIL { s.rail_hover.dismiss(); }
                                    else { s.rail_hover.show_now(ids[next].clone()); }
                                    tx.scroll_into_view_in("tiles", ids[next].clone());
                                }
                                return true;
                            }
                            rune::Key::Enter => {
                                if let Some(id) = s.focused_rail_project.clone().or_else(|| if s.general { Some(GENERAL_RAIL.to_owned()) } else { s.project.clone() }) {
                                    s.rail_hover.dismiss();
                                    if id == GENERAL_RAIL {
                                        app::show_general(s);
                                        if s.model.selected().is_none() { tx.focus("composer", false); } else if app::AUTO_FOCUS { tx.focus_when_shown("composer", true); }
                                    } else if !s.general && s.project.as_deref() == Some(id.as_str()) {
                                        crate::commands::run(s, "sidebar.step_back", tx);
                                    } else {
                                        app::press_project(s, id);
                                        if s.model.selected().is_none() { tx.focus("composer", false); } else if app::AUTO_FOCUS { tx.focus_when_shown("composer", true); }
                                    }
                                }
                                return true;
                            }
                            _ => {}
                        }
                    }
                    crate::commands::dispatch_context_key(s, "sidebar.projects", ev, tx)
                }).child(tiles))
            .child(col().key("foot").w_full().items_center().gap(4.0).pb(8.0)
                .children((s.rail_automations > 0).then(|| foot(&ic::REFRESH, "Automations", "automations.open", false, true)))
                .children((!s.rail_scheduled.is_empty()).then(|| foot(&ic::CLOCK, "Scheduled messages", "scheduled.open", false, true)))
                .child(foot(&ic::BOARD, "Board", "board.open", crate::board::focused_active(s), false).label(crate::board::rail_label(s)).help(crate::board::rail_label(s)))
                .child(foot(&ic::MIC, "Recorder", "recorder.open", false, true))
                .child(usage_btn)
                .child(foot(&ic::PLUS, "Add project", "project.add", false, true))
                .child(foot(&ic::SETTINGS, "Settings", "app.settings", s.centre == app::Centre::Settings, true)));
        // With the sessions sidebar closed the rail's own right edge faces the main area.
        if !s.left_open && (s.project_rail_focused || s.session_list_focused) { focus_edge(rail_col, t) } else { rail_col }
    });
    if let Some(pid) = hovered_open {
        if pid != GENERAL_RAIL {
            if let Some(p) = m.projects.get(&pid) {
                let counts = m.project_counts(&p.id);
                let mut dummy = el().size(0.0, 0.0);
                dummy = crate::rail_hover::wrap_tile(s, &p.id, &p.name, &p.path, counts, dummy, k, t, layer);
                let _ = dummy;
            }
        }
    }
    if usage_open {
        let mut dummy = el().size(0.0, 0.0);
        dummy = crate::rail_hover::wrap_usage(s, dummy, k, t, layer);
        let _ = dummy;
    }
    let _ = &mut rail_body;
    rail_body
}

// --------------------------------------------------------------------------------- sessions sidebar

fn left_sidebar(s: &State, k: &Kit, t: &Tokens, dark: bool, window_w: f32) -> El {
    let pane = match s.left_tab {
        LeftTab::Sessions => sessions_pane(s, k, t, dark),
        LeftTab::Files if s.general => unavailable_pane("General has no files", t),
        LeftTab::Git if s.general => unavailable_pane("General has no git", t),
        LeftTab::Files => crate::panes::files_pane(s, k, t),
        LeftTab::Git => crate::scm::pane(s, k, t),
        LeftTab::Search => crate::find_files::pane(s, k, t),
    };
    let mut side = col().w(s.left_w).h_full().fill(t.sidebar)
        .child(pane.key(format!("{:?}", s.left_tab as u8)))
        .child(sidebar_handle(s, t, window_w, true));
    if s.project_rail_focused || s.session_list_focused { side = focus_edge(side, t); }
    side
}

fn unavailable_pane(message: &'static str, t: &Tokens) -> El {
    col().key("general-unavailable").w_full().h_full().min_h(0.0).items_center().justify_center()
        .child(text(message).font(BASE).color(t.muted).key("general-unavailable-text"))
}

/// The focused sidebar's right edge: a solid 1 px `border.focus` line, no glow. Added last so it paints above the
/// rows' fills.
fn focus_edge(parent: El, t: &Tokens) -> El {
    let line = el().key("focus-line").w(1.0).pin(None, Some(0.0), Some(0.0), Some(0.0)).fill(t.accent);
    parent.child(line)
}

fn sessions_pane(s: &State, k: &Kit, t: &Tokens, dark: bool) -> El {
    let m = &s.model;
    let minute = (s.now / 60.0) as i64;
    let sel = m.selected().map(str::to_owned);
    let body = memo("sessions", (m.version, s.project.clone(), s.general, sel.clone(), s.show_archived, s.phone.all_projects, minute, s.worktrees.len(), dark, s.session_list_focused, s.focused_session_row.clone()), || {
        let general = s.general;
        let add = if general {
            icon_button(&ic::PLUS, "New conversation", m::HEIGHT_COMPACT, false, t).key("new-conversation")
                .on_press(|s: &mut State, tx: &mut Tx| crate::general_agents::picker(s, tx))
        } else {
            icon_button(&ic::PLUS, "New session", m::HEIGHT_COMPACT, false, t).key("new")
                .on_press(|s: &mut State, tx: &mut Tx| app::start_new(s, tx))
        };
        let search = row().key("search").grow(1.0).shrink().min_w(0.0).h(m::HEIGHT_COMPACT).px(10.0).gap(m::SPACE_2).center_y().radius(m::RADIUS_CONTROL)
            .border(1.0, t.border).hover_fill(t.hover).role("button").label("Search sessions")
            .child(glyph(&ic::SEARCH, 15.0, t.muted))
            .child(text("Search").font(BASE).color(t.muted).grow(1.0).truncate())
            .child(text("⌘K").font(META).color(t.muted))
            .on_press(|s: &mut State, tx: &mut Tx| crate::panes::open_switcher(s, tx));
        let archived = el().key("show-archived").size(m::HEIGHT_COMPACT, m::HEIGHT_COMPACT).center().radius(m::RADIUS_SMALL).role("button").label("Show archived").help("Show Archived")
            .fill(if s.show_archived { t.row_selected } else { rune::Color::TRANSPARENT }).hover_fill(t.hover)
            .on_press(|s: &mut State| { s.show_archived = !s.show_archived; s.model.bump(); })
            .child(glyph(&ic::ARCHIVE, 16.0, if s.show_archived { t.violet } else { t.muted }));
        let find = row().key("find").w_full().gap(m::SPACE_1).center_y().child(search).child(archived).child(add);
        let head = col().key("head").w_full().pl(m::SPACE_1).pr(m::SPACE_2).pt(6.0).pb(2.0).gap(6.0).child(find);

        let mut list = col().w_full().pl(m::SPACE_1).pr(m::SPACE_2).pb(8.0);
        // The current project's pending scheduled sends sit at the top of the list; they are not
        // sessions (see `scheduled::sidebar_group`).
        if let Some(group) = crate::scheduled::sidebar_group(s, t) { list = list.child(group); }
        // "Sessions shown · all projects" groups by project as NSH's sidebar does; one project is a flat list.
        let scoped: Vec<(&str, String, Vec<&crate::model::Session>)> = if general {
            let roots = m.manager_roots(s.show_archived);
            if roots.is_empty() { Vec::new() } else { vec![(GENERAL_RAIL, String::new(), roots)] }
        } else if s.phone.all_projects {
            m.ordered_projects().into_iter().map(|p| {
                let roots = m.roots_of(&p.id, s.show_archived).into_iter()
                    .filter(|session| m.automation_run_listed(session, s.show_automation_runs)).collect();
                (p.id.as_str(), p.name.clone(), roots)
            }).filter(|(_, _, roots): &(&str, String, Vec<&crate::model::Session>)| !roots.is_empty()).collect()
        } else {
            let roots: Vec<&crate::model::Session> = s.project.as_deref().map(|p| m.roots_of(p, s.show_archived)).unwrap_or_default().into_iter()
                .filter(|session| m.automation_run_listed(session, s.show_automation_runs)).collect();
            if roots.is_empty() { Vec::new() } else { vec![(s.project.as_deref().unwrap_or_default(), String::new(), roots)] }
        };
        let chats: Vec<&crate::model::Session> = if general { m.chat_roots(s.show_archived) } else { Vec::new() };
        let empty = scoped.is_empty() && chats.is_empty();
        for (pid, name, roots) in scoped {
            if s.phone.all_projects && !general {
                list = list.child(row().key(format!("h-{pid}")).w_full().px(14.0).pt(10.0).pb(4.0).gap(6.0).center_y()
                    .child(text(name).font(META).color(t.muted).truncate().grow(1.0))
                    .child(text(roots.len().to_string()).font(META).color(t.faint)));
            }
            for (index, group) in session_groups(m, roots, s.now).into_iter().enumerate() {
                if group.archived_rule { list = list.child(el().key(format!("archived-rule-{pid}")).w_full().h(1.0).my(4.0).fill(t.border)); }
                let mut header = row().key(format!("date-{pid}-{index}")).w_full().pt(13.0).px(10.0).pb(4.0).center_y()
                    .child(text(group.title).font(META_MED).color(t.muted).grow(1.0));
                // The states are counted; the dates are not.
                if group.state { header = header.label(format!("{}, {}", group.title, group.rows.len())).child(text(group.rows.len().to_string()).font(META).color(t.muted)); }
                list = list.child(header);
                for ses in group.rows {
                    let agent_name = general.then(|| m.general_agent_name(ses));
                    list = list.child(session_row(s, ses, sel.as_deref() == Some(ses.id.as_str()), None, agent_name.as_deref(), k, t));
                }
            }
        }
        if !chats.is_empty() {
            list = list.child(row().key("whatsapp-head").w_full().px(14.0).pt(12.0).pb(4.0).gap(6.0).center_y()
                .child(text("WhatsApp").font(META).color(t.muted).truncate().grow(1.0))
                .child(text(chats.len().to_string()).font(META).color(t.faint)));
            for ses in chats {
                list = list.child(chat_row(s, ses, sel.as_deref() == Some(ses.id.as_str()), t));
            }
        }
        if empty && s.show_archived {
            list = list.child(text("No archived sessions").font(BASE).color(t.muted).key("empty").padding(16.0));
        }
        col().w_full().grow(1.0).min_h(0.0)
            .child(head)
            .child(col().key("list").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).focusable(true).no_focus_ring()
                .on_focus_within_change(|s: &mut State, on, _| {
                    s.session_list_focused = on;
                    if !on { s.focused_session_row = None; }
                })
                .on_key(|s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
                    if !ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.shift {
                        match ev.key {
                            rune::Key::Right | rune::Key::Escape => { tx.focus("composer", true); return true; }
                            rune::Key::Left => { tx.focus("tiles", true); return true; }
                            rune::Key::Up | rune::Key::Down => {
                                let projects: Vec<String> = if s.general { Vec::new() } else if s.phone.all_projects {
                                    s.model.ordered_projects().iter().map(|p| p.id.clone()).collect()
                                } else { s.project.iter().cloned().collect() };
                                // The order on screen: each project's groups in turn.
                                let listed: Vec<Vec<&Session>> = if s.general { vec![s.model.manager_roots(s.show_archived)] } else { projects.iter().map(|p| s.model.roots_of(p, s.show_archived)).collect() };
                                let mut ids: Vec<String> = listed.into_iter()
                                    .map(|roots| roots.into_iter().filter(|session| s.general || s.model.automation_run_listed(session, s.show_automation_runs)).collect())
                                    .flat_map(|roots| session_groups(&s.model, roots, s.now))
                                    .flat_map(|group| group.rows).map(|session| session.id.clone()).collect();
                                if s.general { ids.extend(s.model.chat_roots(s.show_archived).into_iter().map(|session| session.id.clone())); }
                                // The Subagents section follows the session rows with each child.
                                if let Some(viewed) = s.model.selected() {
                                    let root = s.model.root_of(viewed).to_owned();
                                    let rows = s.model.subagent_rows(&root, !s.is_live());
                                    if !rows.is_empty() { ids.extend(rows.into_iter().map(|r| r.id)); }
                                }
                                if !ids.is_empty() {
                                    let current = s.focused_session_row.as_deref().or_else(|| s.model.selected());
                                    let at = current.and_then(|id| ids.iter().position(|v| v == id)).unwrap_or(0);
                                    let next = if ev.key == rune::Key::Up { at.saturating_sub(1) } else { (at + 1).min(ids.len() - 1) };
                                    s.focused_session_row = Some(ids[next].clone());
                                    tx.scroll_into_view_in("list", ids[next].clone());
                                }
                                return true;
                            }
                            rune::Key::Enter => {
                                if let Some(id) = s.focused_session_row.clone().or_else(|| s.model.selected().map(str::to_owned)) {
                                    app::open_session(s, id);
                                    tx.focus_when_shown("composer", true);
                                }
                                return true;
                            }
                            _ => {}
                        }
                    }
                    crate::commands::dispatch_context_key(s, "sidebar.sessions", ev, tx)
                })
                .child(list).scroll_bar_styled(crate::theme::scroll_style(t)))
    });
    match subagents_section(s, k, t) {
        Some(section) => col().w_full().h_full().child(body.grow(1.0).min_h(0.0)).child(section),
        None => body.grow(1.0).min_h(0.0),
    }
}

/// The width of one level in a nested list of subagents.
pub(crate) const TREE_STEP: f32 = 18.0;

/// The lines that tie a nested row to its parent, over the row's full height: one column per level, the first
/// centred on `x`, the middle of a top-level row's mark (`nexus_interface::tree_guides`).
pub(crate) fn tree_lines(guides: &[bool], x: f32, t: &Tokens) -> El {
    let mut all = el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).a11y_hidden();
    for (level, open) in guides.iter().enumerate() {
        let own = level + 1 == guides.len();
        let part = |on: bool| el().w(1.0).grow(1.0).fill(if on { t.border_strong } else { rune::Color::TRANSPARENT });
        let left = x + TREE_STEP * level as f32;
        all = all.child(col().pin(Some(left), Some(0.0), None, Some(0.0)).w(1.0).child(part(own || *open)).child(part(*open)));
        if own {
            all = all.child(row().pin(Some(left), Some(0.0), None, Some(0.0)).w(TREE_STEP - 9.0).center_y().child(el().grow(1.0).h(1.0).fill(t.border_strong)));
        }
    }
    all
}

/// The Subagents section below the session list: the viewed session tree's direct children, their own children
/// nested below at every level, one press to open.
fn subagents_section(s: &State, k: &Kit, t: &Tokens) -> Option<El> {
    let m = &s.model;
    let viewed = m.selected()?;
    let root = m.root_of(viewed).to_owned();
    let offline = !s.is_live();
    let rows = m.subagent_rows(&root, offline);
    if rows.is_empty() { return None; }
    let active = rows.iter().filter(|r| r.active()).count();
    let title_of = |id: &str| m.sessions.get(id).map(|c| if c.title.trim().is_empty() { "Untitled".to_owned() } else { c.title.clone() }).unwrap_or_default();
    let mut list = col().w_full().pb(6.0);
    let guides = nexus_interface::tree_guides(&rows.iter().map(|r| r.depth).collect::<Vec<_>>());
    for (r, guides) in rows.into_iter().zip(guides) {
        let id = r.id.clone();
        let id_for_focus = id.clone();
        let selected = viewed == r.id;
        let row_focus = s.session_list_focused && s.focused_session_row.as_deref() == Some(r.id.as_str());
        let title = title_of(&r.id);
        let tone = match r.status { "Failed" => t.error, "Waiting for approval" | "Waiting for answer" => t.warning, "Disconnected" => t.muted, "Finished" => t.muted, _ => t.text };
        let ink = m.sessions.get(&r.id).map(|c| agent_color(t, &c.agent)).unwrap_or(t.muted);
        let mark = match r.status {
            "Working" | "Waiting on child" => Spinner::new().size(11.0).color(ink).build(k),
            "Waiting for approval" | "Waiting for answer" => text("◆").font(BASE).color(t.accent),
            "Failed" => dots_full(11.0, t.error),
            "Finished" => dots_full(11.0, ink),
            _ => dots_full(11.0, t.muted),
        };
        let elapsed = m.sessions.get(&r.id).map(|c| fmt::rel_time(c.updated, s.now)).unwrap_or_default();
        list = list.child(row().key(format!("subagent-{}", r.id)).w_full().min_h(m::HEIGHT_COMPACT).pl(m::SPACE_3 + TREE_STEP * r.depth as f32).pr(m::SPACE_3).py(1.0).gap(m::SPACE_2).center_y()
            .fill(if selected { t.sidebar_selected } else { rune::Color::TRANSPARENT }).hover_fill(t.hover)
            .role("button").label(format!("{title}, {}", r.status)).focusable(true).no_focus_ring().focus_selected(selected)
            .on_focus_change(move |s: &mut State, on, _| {
                if on { s.focused_session_row = Some(id_for_focus.clone()); }
                else if s.focused_session_row.as_deref() == Some(id_for_focus.as_str()) { s.focused_session_row = None; }
            })
            .children((!guides.is_empty()).then(|| tree_lines(&guides, m::SPACE_3 + 7.0, t).key(format!("subagent-lines-{}", r.id))))
            .child(el().w(14.0).center().child(mark))
            .child(col().grow(1.0).shrink().min_w(0.0)
                .child(text(title).font(if selected { BASE_MED } else { BASE }).color(if row_focus { t.accent } else { t.text }).truncate())
                .child(row().gap(4.0)
                    .child(text(r.status).font(META).color(tone))
                    .child(text(if elapsed.is_empty() { String::new() } else { format!("· {elapsed}") }).font(META).color(t.muted))))
            .on_press(move |s: &mut State, tx: &mut Tx| { app::open_session(s, id.clone()); if app::AUTO_FOCUS { tx.focus_when_shown("composer", true); } }));
    }
    Some(col().key("subagents").w_full().border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .child(row().key("subagents-head").w_full().px(14.0).pt(8.0).pb(4.0).gap(6.0).center_y()
            .child(text("Subagents").font(META).color(t.muted).grow(1.0))
            .child(text(format!("{active} active")).font(META).color(if active > 0 { t.text } else { t.faint })))
        .child(col().w_full().max_h(312.0).scroll(ScrollSpec::default()).child(list).scroll_bar_styled(crate::theme::scroll_style(t))))
}

/// One headed run of the session list.
struct SessionGroup<'a> {
    title: &'static str,
    /// Needs you or Working, which show a count; the others are dates.
    state: bool,
    /// The first archived group, which a rule sets apart.
    archived_rule: bool,
    rows: Vec<&'a Session>,
}

/// The list's groups in order: what needs you, what is working, then the rest by date, archived last.
/// Each keeps the order it was given.
fn session_groups<'a>(m: &crate::model::Model, roots: Vec<&'a Session>, now: f64) -> Vec<SessionGroup<'a>> {
    let mut groups: Vec<SessionGroup<'a>> = [("Needs you", true), ("Working", true)].map(|(title, state)| SessionGroup { title, state, archived_rule: false, rows: Vec::new() }).into();
    let mut archived = false;
    for ses in roots {
        if !ses.archived && m.attention(&ses.id) { groups[0].rows.push(ses); continue; }
        if !ses.archived && m.busy(&ses.id) { groups[1].rows.push(ses); continue; }
        let title = session_date_group(if ses.last_user > 0.0 { ses.last_user } else { ses.created }, now);
        let first_archived = ses.archived && !archived;
        archived |= ses.archived;
        match groups.last_mut().filter(|g| !g.state && g.title == title && !first_archived) {
            Some(group) => group.rows.push(ses),
            None => groups.push(SessionGroup { title, state: false, archived_rule: first_archived, rows: vec![ses] }),
        }
    }
    groups.retain(|g| !g.rows.is_empty());
    groups
}

fn session_date_group(at: f64, now: f64) -> &'static str {
    date_group(crate::fmt::local_ymd(at), crate::fmt::local_ymd(now))
}

/// Today / Yesterday / Earlier by local calendar date: yesterday is the previous calendar day, not now minus a fixed span.
fn date_group(date: Option<(i32, u32, u32)>, today: Option<(i32, u32, u32)>) -> &'static str {
    let (Some(date), Some(today)) = (date, today) else { return "Earlier" };
    if date == today { return "Today"; }
    if date == previous_day(today) { return "Yesterday"; }
    "Earlier"
}

fn previous_day((y, m, d): (i32, u32, u32)) -> (i32, u32, u32) {
    if d > 1 { return (y, m, d - 1); }
    let (py, pm) = if m > 1 { (y, m - 1) } else { (y - 1, 12) };
    let leap = (py % 4 == 0 && py % 100 != 0) || py % 400 == 0;
    let days = match pm { 2 => if leap { 29 } else { 28 }, 4 | 6 | 9 | 11 => 30, _ => 31 };
    (py, pm, days)
}

#[cfg(test)]
mod sidebar_date_group_tests {
    use super::{date_group, session_date_group};

    #[test]
    fn session_dates_use_today_yesterday_and_earlier_buckets() {
        let now = crate::fmt::now();
        assert_eq!(session_date_group(now, now), "Today");
        assert_eq!(session_date_group(now - 72.0 * 60.0 * 60.0, now), "Earlier");
        assert_eq!(session_date_group(f64::NAN, now), "Earlier");
    }

    #[test]
    fn yesterday_is_the_previous_calendar_date_at_boundaries() {
        let today = Some((2026, 12, 19));
        assert_eq!(date_group(Some((2026, 12, 18)), today), "Yesterday");
        assert_eq!(date_group(Some((2026, 12, 17)), today), "Earlier");
        assert_eq!(date_group(None, today), "Earlier");
        // just after midnight: 23:59 the night before is still Yesterday
        assert_eq!(date_group(Some((2026, 12, 31)), Some((2027, 1, 1))), "Yesterday");
        assert_eq!(date_group(Some((2028, 2, 29)), Some((2028, 3, 1))), "Yesterday");
        assert_eq!(date_group(Some((2027, 2, 28)), Some((2027, 3, 1))), "Yesterday");
        assert_eq!(date_group(Some((2026, 4, 30)), Some((2026, 5, 1))), "Yesterday");
    }

    #[test]
    fn a_dst_length_day_still_buckets_by_date() {
        // 23h and 25h days: the previous date never depends on elapsed hours.
        assert_eq!(date_group(Some((2026, 3, 28)), Some((2026, 3, 29))), "Yesterday");
        assert_eq!(date_group(Some((2026, 10, 24)), Some((2026, 10, 25))), "Yesterday");
    }
}

/// The second line's idle shell mark: four dots under the status slot, pulsing slowly.
const SHELL_MARK_SIDE: f32 = 14.0;
const SHELL_MARK_X: f32 = 1.0;
const SHELL_MARK_Y: f32 = 3.0;
const SHELL_DOT_SIZE: f32 = 2.5;
const SHELL_DOT_GAP: f32 = 2.0;
const SHELL_PULSE_PERIOD: f32 = 2.4;
const SHELL_PULSE_FPS: f32 = 8.0;
const SHELL_PULSE_STILL: f32 = 0.8;
const SHELL_PULSE_LOW: f32 = 0.45;
const SHELL_PULSE_HIGH: f32 = 0.90;

fn shell_dots() -> &'static [DotCycleDot] {
    static DOTS: std::sync::LazyLock<&'static [DotCycleDot]> = std::sync::LazyLock::new(|| {
        let stops: &'static [(f32, f32)] = Box::leak((0..=24).map(|k| {
            let u = k as f32 / 24.0;
            (u, SHELL_PULSE_LOW + (SHELL_PULSE_HIGH - SHELL_PULSE_LOW) * (1.0 - (u * std::f32::consts::TAU).cos()) / 2.0)
        }).collect::<Vec<_>>().into_boxed_slice());
        let start = (SHELL_MARK_SIDE - (2.0 * SHELL_DOT_SIZE + SHELL_DOT_GAP)) / 2.0;
        let pitch = SHELL_DOT_SIZE + SHELL_DOT_GAP;
        let phases = [0.0, 0.05, 0.10, 0.15];
        let mut dots = Vec::with_capacity(4);
        for (i, phase) in phases.into_iter().enumerate() {
            let (row, col) = (i / 2, i % 2);
            dots.push(DotCycleDot {
                x: start + col as f32 * pitch,
                y: start + row as f32 * pitch,
                size: SHELL_DOT_SIZE,
                radius: SHELL_DOT_SIZE / 2.0,
                still: SHELL_PULSE_STILL,
                cycle: Some(Cycle { period: SHELL_PULSE_PERIOD, phase, stops, still: SHELL_PULSE_STILL, fps: SHELL_PULSE_FPS }),
            });
        }
        Box::leak(dots.into_boxed_slice())
    });
    *DOTS
}

/// The idle shell mark appears only on a quiet row; a busy row already has its spinner.
pub(crate) fn show_running_shells(running_shells: u64, busy: bool) -> bool {
    running_shells > 0 && !busy
}

pub(crate) fn running_shells_label(running_shells: u64) -> String {
    if running_shells == 1 { "shell running".into() } else { format!("{running_shells} shells running") }
}

pub(crate) fn running_shells_mark(id: &str, t: &Tokens) -> El {
    el().key(format!("row-running-shells-{id}")).absolute(SHELL_MARK_X, SHELL_MARK_Y)
        .size(SHELL_MARK_SIDE, SHELL_MARK_SIDE).a11y_hidden()
        .dot_cycle(DotCycle { view: SHELL_MARK_SIDE, color: t.accent, fps: SHELL_PULSE_FPS, dots: shell_dots(), essential: false })
}

/// Browser tabs the session and its descendants have open.
pub(crate) fn open_tabs(s: &State, id: &str) -> usize {
    s.resources.tabs.iter().filter(|tab| s.model.in_tree(&tab.session, id)).count()
}

pub(crate) fn open_tabs_label(tabs: usize) -> String {
    format!("{tabs} browser {}", if tabs == 1 { "tab" } else { "tabs" })
}

/// A row's one mark, in the TUI's order: waiting, running, failed, unread. An idle session has none.
fn status_slot(s: &State, ses: &Session, k: &Kit, t: &Tokens) -> Option<El> {
    let (m, id) = (&s.model, ses.id.as_str());
    let mark = if m.attention(id) { needs_mark(t, 8.0) }
    else if m.busy(id) { Spinner::new().size(12.0).color(agent_color(t, &ses.agent)).build(k) }
    else if m.is_failed(id) { el().size(7.0, 7.0).radius(3.5).fill(t.error) }
    else if m.is_unread(id) { el().size(7.0, 7.0).radius(3.5).fill(t.agents[1]) }
    else { return None };
    Some(mark.key(format!("row-status-{id}")))
}

/// A session's subagents as working of all, with the icon before the figures; `None` without any.
pub(crate) fn subagent_count(m: &crate::model::Model, id: &str, offline: bool) -> Option<(usize, usize)> {
    if m.children_of(id).is_empty() { return None; }
    let rows = m.subagent_rows(id, offline);
    Some((rows.iter().filter(|r| r.active()).count(), rows.len()))
}

fn chat_row(s: &State, ses: &Session, selected: bool, t: &Tokens) -> El {
    let focused = s.session_list_focused && s.focused_session_row.as_deref().map_or(selected, |id| id == ses.id);
    let title = s.model.row_title(ses, "WhatsApp chat");
    let at = ses.last_user.max(ses.updated).max(ses.created);
    let time = fmt::rel_time(at, s.now);
    let detail_color = if focused { t.accent } else { t.muted };
    let id = ses.id.clone();
    let focus_id = ses.id.clone();
    let menu_id = ses.id.clone();
    let label = format!("{title}, WhatsApp chat{}", if time.is_empty() { String::new() } else { format!(", {time}") });
    let title_line = row().w_full().h(20.0).gap(8.0).center_y()
        .child(el().w(16.0).center().child(glyph(&ic::SESSIONS, 14.0, t.muted)))
        .child(text(title).font(if selected { BASE_MED } else { BASE })
            .color(if focused { t.accent } else if selected { t.highlight } else { t.text })
            .truncate().grow(1.0).shrink().min_w(0.0));
    let detail_line = row().w_full().h(20.0).pl(24.0).gap(4.0).center_y()
        .child(text(s.model.general_agent_name(ses)).font(META).color(detail_color)
            .truncate().shrink().min_w(0.0).key(format!("row-agent-{}", ses.id)))
        .child(el().grow(1.0))
        .child(text(time).font(META).color(detail_color));
    let mut r = col().key(ses.id.clone()).w_full().min_h(SESSION_ROW).justify_center().px(m::SPACE_3).py(m::SPACE_1)
        .radius(m::RADIUS_CONTROL).role("button").focusable(true).no_focus_ring().focus_selected(selected).label(label).hover_group()
        .child(title_line).child(detail_line)
        .on_focus_change(move |s: &mut State, on, _| {
            if on { s.focused_session_row = Some(focus_id.clone()); }
            else if s.focused_session_row.as_deref() == Some(&focus_id) { s.focused_session_row = None; }
        })
        .on_press(move |s: &mut State, tx: &mut Tx| {
            let mods = tx.mods();
            if mods.cmd || mods.ctrl { crate::layout::open_session_to_side(s, id.clone()); }
            else { app::open_session(s, id.clone()); if app::AUTO_FOCUS { tx.focus_when_shown("composer", true); } }
            tx.instant();
        })
        .on_secondary_press(move |s: &mut State, p: rune::PointerPress, _: &mut Tx| crate::row_menu::open_session(s, menu_id.clone(), (p.x, p.y)));
    if selected { r = r.fill(t.sidebar_selected).radius(0.0); } else { r = r.hover_fill(t.hover); }
    r
}

/// Every row in the sessions list is this high, with or without a second line.
const SESSION_ROW: f32 = 50.0;

fn session_row(s: &State, ses: &Session, selected: bool, snippet: Option<&str>, agent: Option<&str>, k: &Kit, t: &Tokens) -> El {
    let m = &s.model;
    let focused = s.session_list_focused && s.focused_session_row.as_deref().map_or(selected, |id| id == ses.id);
    let detail_color = if focused { t.accent } else { t.muted };
    let title = s.model.row_title(ses, "Untitled");
    let show_shells = show_running_shells(ses.running_shells, m.busy(&ses.id));
    let mark = status_slot(s, ses, k, t);
    // The second line says where the work is, when that is not the main checkout, its ticket, and how many browser
    // tabs and subagents it has. Without any the title is centred in a row of the same height.
    let mut line2 = row().w_full().h(18.0).pl(23.0).gap(5.0).center_y();
    let mut full = snippet.is_some();
    if let Some(agent) = agent {
        full = true;
        line2 = line2.child(text(agent).font(META).color(detail_color).truncate().shrink().min_w(0.0).key(format!("row-agent-{}", ses.id)));
    }
    if let Some((label, linked)) = s.row_place(&ses.project_id, &ses.directory) {
        full = true;
        if linked { line2 = line2.child(glyph(&ic::WORKTREE, 13.0, detail_color).key(format!("row-worktree-{}", ses.id))); }
        line2 = line2.child(text(if linked { label } else { format!("⌥ {label}") }).font(META).color(detail_color).truncate().shrink().min_w(0.0));
    }
    let ticket = s.board.of_session.get(&ses.id);
    if let Some((id, name)) = ticket {
        // Beside a branch or an agent there is only room for the number.
        let words = if full || name.is_empty() { id.clone() } else { format!("{id} {name}") };
        let words = text(words).font(META).color(detail_color);
        let mark = row().key(format!("row-ticket-{}", ses.id)).gap(5.0).center_y().child(glyph(&ic::BOARD, 12.0, detail_color));
        line2 = line2.child(if full { mark.pl(7.0).child(words) } else { mark.shrink().min_w(0.0).child(words.truncate().shrink().min_w(0.0)) });
        full = true;
    }
    if let Some(snippet) = snippet {
        line2 = line2.child(text(format!("· {}", snippet.replace(['[', ']'], "").replace(['\n', '\r'], " ")))
            .font(META).color(detail_color).truncate().grow(1.0).shrink().min_w(0.0).key("search-snippet"));
    }
    if snippet.is_none() { line2 = line2.child(el().grow(1.0)); }
    let (tabs, agents) = (open_tabs(s, &ses.id), subagent_count(m, &ses.id, !s.is_live()));
    if tabs > 0 {
        full = true;
        // Seven more than the line's gap keeps the count apart from the subagents' after it.
        line2 = line2.child(row().key(format!("row-tabs-{}", ses.id)).gap(5.0).center_y().pr(if agents.is_some() { 7.0 } else { 0.0 })
            .child(glyph(&ic::WEB, 12.0, detail_color))
            .child(text(tabs.to_string()).font(MONO).color(detail_color)));
    }
    if let Some((working, total)) = agents {
        full = true;
        let ink = if focused { t.accent } else if working > 0 { t.text } else { t.muted };
        line2 = line2.child(glyph(&ic::BRANCH, 12.0, ink))
            .child(text(format!("{working}/{total}")).font(MONO).color(ink).key(format!("row-subagents-{}", ses.id)));
    }
    // An idle session's running shells take the empty mark, else the space under it.
    let shells = show_shells.then(|| running_shells_mark(&ses.id, t));
    let (mark, shells) = match (mark, shells) { (None, Some(shells)) => (Some(el().size(16.0, 20.0).child(shells)), None), other => other };
    if let Some(shells) = shells { full = true; line2 = line2.child(shells); }
    let id = ses.id.clone();
    let state = if m.attention(&ses.id) { "needs your input" } else if m.is_failed(&ses.id) { "failed" }
        else if m.busy(&ses.id) { "running" } else if ses.archived { "archived" }
        else if m.is_unread(&ses.id) { "finished" } else { "idle" };
    let menu_id = ses.id.clone();
    // The buttons float over the end of the title on row hover, so the title uses the full width at rest.
    let archive_id = ses.id.clone();
    let actions_id = ses.id.clone();
    let focus_id = ses.id.clone();
    let archive = el().key(format!("row-archive-{}", ses.id)).size(20.0, 20.0).radius(3.0).center().hover_fill(t.hover)
        .role("button").label(format!("Archive {title}"))
        .child(glyph(&ic::ARCHIVE, 13.0, t.secondary))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            app::open_session(s, archive_id.clone());
            crate::commands::run(s, "session.archive", tx);
        });
    let actions = el().key(format!("row-menu-{}", ses.id)).size(20.0, 20.0).radius(3.0).center().hover_fill(t.hover)
        .role("button").label(format!("Actions for {title}"))
        .child(text("⋯").font(BASE).color(t.secondary))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            let at = tx.press_point().map_or((0.0, 0.0), |p| (p.window_x, p.window_y));
            crate::row_menu::open_session(s, actions_id.clone(), at);
        });
    let mut label = format!("{title}, {state}");
    if let Some((id, name)) = ticket { label.push_str(&format!(", ticket {id} {name}")); }
    if show_shells { label.push_str(&format!(", {}", running_shells_label(ses.running_shells))); }
    if tabs > 0 { label.push_str(&format!(", {}", open_tabs_label(tabs))); }
    if let Some((working, total)) = agents { label.push_str(&format!(", {working} of {total} subagents working")); }
    let unread = m.is_unread(&ses.id) && !m.busy(&ses.id);
    let mut r = col().key(ses.id.clone()).w_full().min_h(SESSION_ROW).justify_center().px(10.0).py(6.0).radius(crate::metrics::RADIUS_SMALL).role("button").focusable(true).no_focus_ring().label(label).focus_selected(selected).hover_group()
        .child(row().w_full().h(20.0).gap(8.0).center_y()
            .child(el().w(15.0).h(20.0).center().children(mark))
            .child(text(title).font(if unread { BASE_BOLD } else if selected { BASE_MED } else { BASE }).color(if focused { t.accent } else if selected { t.highlight } else { t.text })
                .truncate().grow(1.0).shrink().min_w(0.0))
            .child(text(fmt::rel_time(ses.listed_at(), s.now)).font(META).color(detail_color).key("time"))
            .child(row().pin(None, Some(0.0), Some(0.0), Some(0.0)).h(20.0).gap(2.0).pl(6.0).center_y()
                .fill(if selected { t.sidebar_selected } else { t.hover }).group_opacity(0.0, 1.0)
                .child(archive).child(actions)))
        .children(full.then_some(line2))
        .press_fill(if selected { t.sidebar_selected } else { t.active })
        .on_focus_change(move |s: &mut State, on, _| {
            if on { s.focused_session_row = Some(focus_id.clone()); }
            else if s.focused_session_row.as_deref() == Some(&focus_id) { s.focused_session_row = None; }
        })
        .on_press(move |s: &mut State, tx: &mut Tx| {
            let mods = tx.mods();
            if mods.cmd || mods.ctrl { crate::layout::open_session_to_side(s, id.clone()); }
            else { app::open_session(s, id.clone()); if app::AUTO_FOCUS { tx.focus_when_shown("composer", true); } }
            tx.instant();
        })
        .on_secondary_press(move |s: &mut State, p: rune::PointerPress, _: &mut Tx| crate::row_menu::open_session(s, menu_id.clone(), (p.x, p.y)));
    if selected { r = r.fill(t.sidebar_selected); } else { r = r.hover_fill(t.hover); }
    r
}

#[cfg(test)]
mod running_shell_tests {
    use super::*;

    #[test]
    fn shell_mark_shows_only_when_idle_with_running_shells() {
        assert!(show_running_shells(1, false));
        assert!(show_running_shells(2, false));
        assert!(!show_running_shells(2, true));
        assert!(!show_running_shells(0, false));
        assert_eq!(running_shells_label(1), "shell running");
        assert_eq!(running_shells_label(3), "3 shells running");
    }

    #[test]
    fn shell_mark_pulses_four_round_out_of_phase_dots_between_45_and_90_percent() {
        let dots = shell_dots();
        assert_eq!(dots.len(), 4);
        let mut phases = Vec::new();
        for dot in dots {
            assert_eq!(dot.size, 2.5);
            assert_eq!(dot.radius, 1.25);
            assert_eq!(dot.still, 0.8);
            let cycle = dot.cycle.expect("pulsing");
            assert_eq!(cycle.period, 2.4);
            assert_eq!(cycle.fps, 8.0);
            assert_eq!(cycle.still, 0.8);
            let mut low = f32::INFINITY;
            let mut high = f32::NEG_INFINITY;
            for k in 0..=240 {
                let a = cycle.sample(f64::from(k) / 100.0);
                low = low.min(a);
                high = high.max(a);
            }
            assert!((low - 0.45).abs() < 0.01, "low {low}");
            assert!((high - 0.90).abs() < 0.01, "high {high}");
            phases.push(cycle.phase);
        }
        phases.sort_by(f32::total_cmp);
        assert!(phases[0] < phases[3], "dots are slightly out of phase: {phases:?}");
        let spec = DotCycle { view: SHELL_MARK_SIDE, color: crate::theme::tokens(false).accent, fps: SHELL_PULSE_FPS, dots, essential: false };
        assert!(spec.held(true), "reduced motion holds the dots still");
        assert!(!spec.held(false));
    }

    fn mark_view(state: &(bool, bool), cx: &mut rune::Cx<(bool, bool)>) -> El {
        cx.reduced_motion(state.1);
        if state.0 { running_shells_mark("s", crate::theme::tokens(false)) } else { el().size(20.0, 20.0) }
    }

    fn mark_runtime(show: bool, reduced: bool) -> rune::Runtime<(bool, bool)> {
        let mut rt = rune::Runtime::new((show, reduced), mark_view, (100.0, 100.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt
    }

    #[test]
    fn shell_mark_is_static_with_reduced_motion_and_schedules_nothing_when_hidden() {
        assert!(mark_runtime(true, false).wake_deadline().is_some(), "a visible pulsing mark schedules its low-rate wake");
        assert!(mark_runtime(false, false).wake_deadline().is_none(), "no mark, no wake");
        assert!(mark_runtime(true, true).wake_deadline().is_none(), "reduced motion holds the mark and schedules nothing");
        assert!(mark_runtime(false, true).wake_deadline().is_none());
    }
}

// ------------------------------------------------------------------------------------------- centre

fn centre(s: &State, k: &Kit, t: &Tokens, dark: bool, w: f32, h: f32, window_w: f32, layer: &mut Vec<El>) -> El {
    // A window too small for every split at its minimum shows only the focused group (NSH's collapsed
    // layout); the strip then says how many groups are hidden. The split tree takes the centre's
    // remaining space: without the grow/min-width wrapper the panes size against the window.
    let collapsed = crate::layout::collapsed(&s.layout, w, h);
    s.hidden_groups.set(if collapsed { s.layout.groups.len().saturating_sub(1) } else { 0 });
    if collapsed {
        return col().grow(1.0).min_w(0.0).min_h(0.0).w_full()
            .child(group_box(s, s.layout.focus_id(), k, t, dark, window_w, false, layer));
    }
    col().grow(1.0).min_w(0.0).min_h(0.0).w_full()
        .child(split_node(s, s.layout.root(), k, t, dark, window_w, layer))
}

/// One tree node: a group box, or a split rendered as nestable two-pane dividers.
fn split_node(s: &State, node: &crate::layout::Node, k: &Kit, t: &Tokens, dark: bool, window_w: f32, layer: &mut Vec<El>) -> El {
    match node {
        crate::layout::Node::Group(id) => group_box(s, *id, k, t, dark, window_w, s.layout.groups.len() > 1, layer),
        crate::layout::Node::Split { id, row, children, ratios } => build_split(s, *id, *row, children, ratios, 0, children.len(), k, t, dark, window_w, layer),
    }
}

fn build_split(s: &State, id: u32, row: bool, children: &[crate::layout::Node], ratios: &[f32], lo: usize, hi: usize, k: &Kit, t: &Tokens, dark: bool, window_w: f32, layer: &mut Vec<El>) -> El {
    let first = split_node(s, &children[lo], k, t, dark, window_w, layer);
    if hi - lo == 1 { return first; }
    let second = build_split(s, id, row, children, ratios, lo + 1, hi, k, t, dark, window_w, layer);
    let total: f32 = ratios[lo..hi].iter().sum();
    let ratio = if total > 0.0 { ratios[lo] / total } else { 1.0 / (hi - lo) as f32 };
    let min_first = crate::layout::needed(&children[lo], row);
    let min_second: f32 = children[lo + 1..hi].iter().map(|c| crate::layout::needed(c, row)).sum();
    let axis = if row { rune_kit::SplitAxis::Horizontal } else { rune_kit::SplitAxis::Vertical };
    let index = lo;
    rune_kit::SplitPane::new(axis, ratio, first, second)
        .key(format!("split-{id}-{index}"))
        .handle_key(format!("divider-{id}-{index}"))
        .min_sizes(min_first, min_second)
        .divider_width(1.0)
        .handle_size(10.0)
        .divider_color(t.border_strong)
        .active_color(t.accent)
        .label("Resize groups")
        .tab_stop(true)
        .on_change(move |s: &mut State, r| { s.layout.resize_split(id, index, r); crate::layout_store::save(s); })
        .build(k)
}

fn group_box(s: &State, gid: u32, k: &Kit, t: &Tokens, dark: bool, window_w: f32, strip: bool, layer: &mut Vec<El>) -> El {
    let focused = s.layout.is_focused(gid);
    let mut c = col().key(format!("group-{gid}")).grow(1.0).w_full().h_full().min_w(0.0).min_h(0.0).fill(t.canvas);
    if strip { c = c.child(tab_strip(s, gid, false, k, t, layer).key("strip")); }
    let mut body = group_body(s, gid, k, t, dark, window_w, layer).key("body")
        .on_payload_hover(move |s: &mut State, h: &rune::PayloadHover, tx: &mut Tx| {
            let hint = match (h.phase(), h.point()) {
                (rune::PayloadHoverPhase::Leave, _) | (_, None) => None,
                (_, Some(p)) => Some((gid, crate::layout::zone_at(p.x, p.y, p.w, p.h))),
            };
            if hint == s.drop_hint || (hint.is_none() && s.drop_hint.is_some_and(|(g, _)| g != gid)) { tx.live_only(); return; }
            s.drop_hint = hint;
        })
        .on_payload_drop_as(move |s: &mut State, d: &crate::layout::TabDrag, p: rune::PointerEvent, tx: &mut Tx| {
            s.drop_hint = None;
            crate::layout::drop_tab(s, d, gid, Err(crate::layout::zone_at(p.x, p.y, p.w, p.h)), tx.mods().alt);
        });
    if let Some((hg, zone)) = s.drop_hint.filter(|(hg, _)| *hg == gid) {
        let _ = hg;
        let area = el().key("drop-zone").fill(t.accent.alpha(0.18)).border(1.0, t.accent);
        body = body.child(match zone {
            crate::layout::Zone::Left => area.pin(Some(0.0), Some(0.0), None, Some(0.0)).w_frac(0.5),
            crate::layout::Zone::Right => area.pin(None, Some(0.0), Some(0.0), Some(0.0)).w_frac(0.5),
            crate::layout::Zone::Top => area.pin(Some(0.0), Some(0.0), Some(0.0), None).h_frac(0.5),
            crate::layout::Zone::Bottom => area.pin(Some(0.0), None, Some(0.0), Some(0.0)).h_frac(0.5),
            crate::layout::Zone::Centre => area.pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)),
        });
    }
    c = c.child(body);
    if !focused { c = c.on_any_press(move |s: &mut State, _, _, _| crate::layout::focus_group(s, gid)); }
    c
}

fn group_body(s: &State, gid: u32, k: &Kit, t: &Tokens, dark: bool, window_w: f32, layer: &mut Vec<El>) -> El {
    let Some(g) = s.layout.group(gid) else { return col(); };
    let focused = s.layout.is_focused(gid);
    if s.general && g.active_tab().is_none() {
        if let Some(list) = crate::general_agents::empty_view(s, t) { return list; }
        return col().key("general-empty").grow(1.0).w_full().min_h(0.0).items_center().justify_center().gap(6.0)
            .child(glyph(&ic::DIAMOND, 16.0, t.muted))
            .child(text("General").font(BASE).color(t.muted));
    }
    if s.general {
        let unavailable = match g.active_tab() {
            Some(Tab::File(_) | Tab::Diff(..) | Tab::DiffDoc(_)) => Some("General has no files"),
            Some(Tab::History(_)) => Some("General has no git"),
            Some(Tab::Terminal(_)) => Some("General has no terminal"),
            _ => None,
        };
        if let Some(message) = unavailable { return unavailable_pane(message, t).grow(1.0); }
    }
    let session_pane = |s: &State, id: &str, peer: Option<(u32, &crate::model::View)>, bottom: El| {
        let is_child = s.model.sessions.get(id).and_then(|x| x.parent_id.as_ref()).is_some();
        let heading = if is_child {
            subagent_heading(s, id, t, window_w)
        } else {
            crate::general_agents::conversation_heading(s, id, t).unwrap_or_else(|| el().h(0.0))
        };
        let mut main = col().grow(1.0).min_w(0.0).min_h(0.0).w_full()
            .child(heading);
        if peer.is_none() {
            if let Some(banner) = crate::alerts::banner_view(s, t) { main = main.child(banner); }
            if let Some(status) = crate::alerts::session_status(s, t) { main = main.child(status); }
            if let Some(retry) = crate::retry_notices::view(s, t) { main = main.child(retry); }
        }
        main = main.child(timeline(s, k, t, dark, window_w, peer, gid).key("timeline-box")).child(bottom);
        if !is_child {
            return main;
        }
        // NSH's back rail jumps straight to the root session; Esc still steps to the parent.
        let root_id = s.model.root_of(id).to_owned();
        let root_title = s.model.sessions.get(&root_id)
            .map(|p| if p.title.is_empty() { "Untitled" } else { p.title.as_str() })
            .unwrap_or("root session");
        let back_rail = el().key("session-back").w(40.0).h_full().fill(t.raised).hover_fill(t.active)
            .center().role("button").label(format!("Back to root session {root_title}")).help(format!("Back to {root_title}"))
            .child(glyph(&ic::ARROW_LEFT, 14.0, t.muted))
            .on_press(move |s: &mut State| { crate::layout::focus_group(s, gid); app::open_session(s, root_id.clone()); });
        row().grow(1.0).min_w(0.0).min_h(0.0).w_full().child(back_rail).child(main)
    };
    match g.active_tab() {
        Some(Tab::Session(root)) => {
            let id = app::tab_session(s, gid, root);
            if focused || s.model.selected() == Some(id.as_str()) {
                session_pane(s, &id, None, dock(s, k, t, dark, layer).key("dock"))
            } else {
                let withdrawn = peer_dock(s, gid, &id, t);
                match s.peers.get(&id) {
                    Some(v) if v.loaded => session_pane(s, &id, Some((g.id, v)), withdrawn),
                    Some(_) => col().grow(1.0).min_h(0.0).w_full()
                        .child(col().grow(1.0).w_full().py(80.0).items_center().child(Spinner::new().size(16.0).build(k))).child(withdrawn),
                    None => col().grow(1.0).min_h(0.0).w_full()
                        .child(col().grow(1.0).w_full().items_center().padding(24.0).child(text("Shown in the focused group.").font(BASE).color(t.muted))).child(withdrawn),
                }
            }
        }
        Some(Tab::File(file)) => crate::editor::view(s, gid, &file, k, t, dark, window_w),
        Some(Tab::Diff(path, worktree)) => crate::diff_view::git_tab(s, path, worktree.as_deref(), t, window_w, Some(k)),
        Some(Tab::DiffDoc(id)) => crate::diff_view::doc_tab(s, id, t, window_w, Some(k)),
        Some(Tab::Terminal(id)) => crate::terminal_ui::view(s, id, k, t, dark),
        Some(Tab::Browser(id)) => crate::browser_pane::view(s, id, k, t, dark),
        Some(Tab::Board) => {
            let w = if s.board_width > 0.0 { s.board_width } else { window_w };
            col().grow(1.0).w_full().h_full().min_w(0.0).min_h(0.0).child(crate::board::page(s, k, t, w, window_w, layer))
        }
        Some(Tab::History(tab)) => crate::git_history::view(s, tab, k, t),
        None | Some(Tab::NewSession) if focused => {
            let mut c = col().grow(1.0).min_h(0.0).w_full();
            if let Some(banner) = crate::alerts::banner_view(s, t) { c = c.child(banner); }
            if s.new_draft_lost > 0 {
                let n = s.new_draft_lost;
                let line = if n == 1 { "1 attached image was not kept across the restart.".to_owned() } else { format!("{n} attached images were not kept across the restart.") };
                c = c.child(row().key("draft-images-lost").w_full().px(14.0).py(6.0).fill(t.canvas)
                    .child(text(line).font(META).color(t.muted)));
            }
            c.child(timeline(s, k, t, dark, window_w, None, gid).key("timeline-box")).child(dock(s, k, t, dark, layer).key("dock"))
        }
        Some(Tab::NewSession) => col().grow(1.0).w_full().items_center().justify_center().child(text("New session").font(META).color(t.muted)),
        None => col().grow(1.0).w_full().items_center().justify_center().child(text("No open tabs").font(META).color(t.muted)),
    }
}

/// `room` cells, with an ellipsis when it does not fit (NSH's `headingEllipsis`).
fn heading_ellipsis(text: &str, room: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= room { return text.to_owned(); }
    if room == 0 { return String::new(); }
    if room == 1 { return "…".into(); }
    format!("{}…", chars[..room - 1].iter().collect::<String>())
}

/// Metadata room after reserving a readable title share: 40%, at least 14 cells (NSH's `headingMetaRoom`).
fn heading_meta_room(cells: usize) -> usize {
    cells.saturating_sub(14.max((cells as f32 * 0.4) as usize)).saturating_sub(1)
}

/// Join the heading fields in stable order, sharing the room fairly and ellipsising each (NSH's `headingMeta`).
fn heading_meta(parts: &[String], room: usize) -> String {
    if room == 0 || parts.is_empty() { return String::new(); }
    let full = parts.join(" · ");
    if full.chars().count() <= room { return full; }
    let tight = parts.join("·");
    if tight.chars().count() <= room { return tight; }
    let budget = room.saturating_sub(parts.len().saturating_sub(1));
    if budget < parts.len() { return heading_ellipsis(&tight, room); }
    let base = budget / parts.len();
    let extra = budget % parts.len();
    parts.iter().enumerate()
        .map(|(i, p)| heading_ellipsis(p, base + usize::from(i < extra)))
        .collect::<Vec<_>>().join("·")
}

fn subagent_heading(s: &State, id: &str, t: &Tokens, window_w: f32) -> El {
    let Some(ses) = s.model.sessions.get(id) else { return el().h(0.0) };
    let title = if ses.title.is_empty() { "Untitled".to_owned() } else { ses.title.clone() };
    let agent = rows::capitalise(if ses.agent.is_empty() { "subagent" } else { &ses.agent });
    let model_ref = if ses.model.is_empty() { "default".to_owned() } else { s.plain_model_name(&ses.model) };
    let provider = if ses.model.is_empty() {
        "default".to_owned()
    } else {
        let id = s.catalog.get(&ses.model).map(|c| c.provider.clone())
            .unwrap_or_else(|| ses.model.split('/').next().unwrap_or("default").to_owned());
        crate::accounts::provider_text(s, &id)
    };
    let effort = if ses.effort.is_empty() { "default".to_owned() } else { ses.effort.clone() };
    // The heading spans the centre minus the docked sidebars; about 7.8 points per cell at BASE.
    let available = window_w - RAIL_W
        - if s.left_open { s.left_w } else { 0.0 }
        - if right_docked(s, window_w) { s.right_w } else { 0.0 }
        - 32.0;
    let cells = (available / 7.8).max(1.0) as usize;
    let meta = heading_meta(&[agent, model_ref, provider, effort], heading_meta_room(cells));
    row().key("session-heading").w_full().h(28.0).px(12.0).gap(12.0).center_y().fill(t.canvas)
        .child(text(title).font(BASE).color(t.secondary).truncate().grow(1.0).shrink().min_w(0.0))
        .child(text(meta).font(BASE).color(t.muted).truncate().shrink().min_w(0.0))
}

/// The composer of a session shown in a group that is not focused (NSH's `PeerComposer`): the same card
/// as the live composer, with that session's saved draft, agent, model, effort and folder. Pressing it
/// focuses the group and gives that session the live composer.
fn peer_dock(s: &State, gid: u32, id: &str, t: &Tokens) -> El {
    let sid = id.to_owned();
    if s.model.is_chat(id) {
        return col().key(format!("peer-chat-note-{gid}")).w_full().max_w(COLUMN).px(14.0).pt(12.0).pb(8.0)
            .child(text(crate::compose::WHATSAPP_CHAT_NOTE).font(BASE).color(t.muted).key(format!("peer-chat-note-text-{id}")));
    }
    let ses = s.model.sessions.get(id);
    let busy = s.model.busy(id);
    let draft = s.drafts.get(id).map(|d| d.text.clone()).unwrap_or_default();
    let empty = draft.trim().is_empty();
    let hint = if !empty { draft.clone() }
        else if busy { "Type a message… Enter steer · Tab queue · Alt+Enter interrupt".to_owned() }
        else { "Type a message…".to_owned() };
    let agent = ses.map(|x| x.agent.clone()).filter(|a| !a.is_empty()).unwrap_or_else(|| "build".to_owned());
    let model_ref = ses.map(|x| x.model.clone()).unwrap_or_default();
    let effort = ses.map(|x| x.effort.clone()).filter(|e| !e.is_empty()).unwrap_or_else(|| "default".to_owned());
    let provider = s.catalog.get(&model_ref).map(|c| c.provider.clone())
        .unwrap_or_else(|| model_ref.split('/').next().unwrap_or_default().to_owned());
    let width = s.peer_widths.get(&gid).copied().unwrap_or(0.0);
    let (model_name, provider) = if model_ref.is_empty() {
        ("Select a model".to_owned(), String::new())
    } else {
        // The provider joins the row only on a wide group; the name carries the account otherwise.
        let name = if width >= 560.0 { s.plain_model_name(&model_ref) } else { s.model_name(&model_ref) };
        (name, crate::accounts::provider_text(s, &provider))
    };
    let dot = || text("·").font(META).color(t.muted.alpha(0.6));

    let mut labels = row().grow(1.0).shrink().min_w(0.0).center_y().gap(1.0)
        .child(text(rows::capitalise(&agent)).font(BASE).color(agent_color(t, &agent)).truncate().shrink().min_w(0.0))
        .child(dot())
        .child(text(model_name).font(BASE).color(t.secondary).truncate().shrink().min_w(0.0));
    if width >= 560.0 && !provider.is_empty() {
        labels = labels.child(text(provider).font(BASE).color(t.muted).truncate().shrink().min_w(0.0));
    }
    labels = labels.child(dot())
        .child(text(effort).font(BASE).color(t.secondary).truncate().shrink().min_w(0.0));
    let send = el().key("peer-send").size(30.0, 30.0).radius(m::RADIUS_CONTROL).center().fill(t.raised)
        .child(glyph(&ic::ARROW_UP, 15.0, t.muted));

    let content_inset = 14.0;
    let card = col().key(format!("peer-composer-{gid}")).w_full().max_w(COLUMN).px(content_inset).pt(12.0).pb(8.0)
        .radius(4.0).fill(t.card).border(1.0, t.border)
        .on_layout_tx(move |s: &mut State, [_, _, w, _], tx: &mut Tx| {
            let old = s.peer_widths.insert(gid, w);
            if old.is_some_and(|old| (old - w).abs() < 0.5) { tx.live_only(); }
        })
        .child(text(hint).font(PROSE).color(if empty { t.muted } else { t.text }).wrap()
            .key(format!("peer-composer-text-{id}")))
        .child(el().h(10.0))
        .child(row().w_full().min_h(30.0).gap(4.0).center_y().child(labels).child(send));

    let dir = ses.filter(|x| x.kind != "manager").map(|x| x.directory.clone()).unwrap_or_default();
    let place = fmt::home_path(&dir, &s.home);
    let mut c = col().key(format!("peer-dock-{gid}")).w_full().items_center().px(32.0).pb(10.0).pt(4.0)
        .child(card.on_press(move |s: &mut State, tx: &mut Tx| {
            if let Some(g) = s.layout.group(gid) {
                if let Some(ti) = g.tabs.iter().position(|t| *t == Tab::Session(sid.clone())) {
                    crate::layout::activate(s, gid, ti);
                }
            }
            tx.focus("composer", true);
        }))
        .child(row().key(format!("peer-location-{id}")).w_full().max_w(COLUMN).min_h(28.0).pl(content_inset).pr(21.0).center_y()
            .child(text(place).font(MONO).color(t.muted).truncate().shrink().min_w(0.0)));
    if busy {
        c = c.child(row().key(format!("activity-bar-{gid}")).w_full().max_w(COLUMN).h(2.0).fill(t.accent.alpha(0.7)));
    }
    c
}

/// The group menu's rows. The `⋯` trigger ([`tab_strip`]) anchors them as a popover under the strip,
/// so opening the menu never pushes the timeline down.
fn group_menu_body(s: &State, t: &Tokens) -> El {
    let item = |label: &'static str, cmd: &'static str| {
        let ok = crate::commands::by_id(cmd).map(|c| crate::commands::availability(s, c).is_ok()).unwrap_or(false);
        el().key(cmd).w_full().h(28.0).px(8.0).center_y().radius(3.0).hover_fill(t.hover).role("button").label(label).opacity(if ok { 1.0 } else { 0.45 })
            .child(text(label).font(BASE).color(t.text))
            .on_press(move |s: &mut State, tx: &mut Tx| { s.group_menu = None; crate::commands::run(s, cmd, tx); })
    };
    let mut menu = col().w_full().gap(1.0)
        .child(item("Split right", "layout.split_right")).child(item("Split down", "layout.split_down"));
    let can_join = |dir: crate::layout::Dir| s.layout.has_neighbour(dir);
    if can_join(crate::layout::Dir::Right) { menu = menu.child(item("Join right", "layout.join_right")); }
    if can_join(crate::layout::Dir::Down) { menu = menu.child(item("Join down", "layout.join_down")); }
    menu = menu.child(el().key("layout.terminal.split").w_full().h(28.0).px(8.0).center_y().radius(3.0).hover_fill(t.hover)
        .role("button").label("New terminal")
        .child(text("New terminal").font(BASE).color(t.text))
        .on_press(|s: &mut State, tx: &mut Tx| { s.group_menu = None; crate::terminal::new_tab(s, tx); }));
    menu.child(item("Close tab", "layout.tab_close"))
        .child(item("Close group", "layout.group_close"))
}

fn m_term_title(s: &State, id: &str) -> String { s.terms.items.get(id).map_or_else(|| "Terminal".to_owned(), |t| t.name.clone()) }

/// A terminal tab's mark: a diamond for a bell rung while it was not looked at, red once its command failed,
/// faint once it exited, else the shell icon.
fn terminal_status(s: &State, id: &str, looked_at: bool, t: &Tokens) -> El {
    match s.terms.items.get(id) {
        Some(x) if x.attention() && !looked_at => text("◆").font(BASE).color(t.accent),
        Some(x) if !x.running() && x.failed => glyph(&ic::SHELL, 12.0, t.error),
        Some(x) if !x.running() => glyph(&ic::SHELL, 12.0, t.faint),
        _ => glyph(&ic::SHELL, 12.0, t.muted),
    }
}

pub(crate) fn tab_key(tab: &Tab) -> String {
    match tab { Tab::Session(id) => format!("s:{id}"), Tab::File(f) => format!("f:{}", f.id()), Tab::Diff(p, w) => format!("d:{}:{p}", w.as_deref().unwrap_or("")), Tab::DiffDoc(id) => format!("e:{id}"), Tab::Terminal(id) => format!("t:{id}"), Tab::Browser(id) => format!("b:{id}"), Tab::Board => "board".to_owned(), Tab::History(h) => format!("h:{}:{}:{}", h.project, h.root, h.path.as_deref().unwrap_or("")), Tab::NewSession => "new-session-draft".to_owned() }
}

/// A group's tabs: in the top bar (`top`) when it is the only group on screen, else over the group.
fn tab_strip(s: &State, gid: u32, top: bool, k: &Kit, t: &Tokens, layer: &mut Vec<El>) -> El {
    // The strip's height, and the tab's: over a group the active tab covers the rule under the others.
    let (strip_h, tab_h) = if top { (TOP_H, TOP_H) } else { (STRIP_H + 1.0, STRIP_H) };
    let m = &s.model;
    let Some(g) = s.layout.group(gid) else { return row(); };
    let focused = s.layout.is_focused(gid);
    let scope = format!("tab-strip-{gid}");
    let mut list = row().gap(0.0).items_start().h(strip_h).w_fit().justify_start();
    let marker = |gid: u32, at: usize, t: &Tokens| {
        if s.strip_hint == Some((gid, at)) { el().key("drop-marker").mt((strip_h - 24.0) / 2.0).w(2.0).h(24.0).radius(1.0).fill(t.accent) } else { el().w(0.0).h(0.0) }
    };
    if !s.general && (g.tabs.is_empty() || (focused && m.selected().is_none() && g.active.is_none())) {
        list = list.child(row().key("new-tab").w(if top { 160.0 } else { 220.0 }).h(tab_h).px(16.0).center_y().fill(t.canvas)
            .child(text("New session").font(BASE_MED).color(t.text)));
    }
    for (ti, tab) in g.tabs.iter().enumerate() {
        list = list.child(marker(gid, ti, t));
        if ti > 0 && !top {
            list = list.child(el().mt(7.0).w(1.0).h(18.0).fill(t.border));
        }
        let active = g.active == Some(ti);
        let (title, status) = match tab {
            Tab::Session(id) => {
                let title = m.sessions.get(id).and_then(|x| m.general_agent_title(x))
                    .unwrap_or_else(|| m.sessions.get(id).map(|x| if x.title.is_empty() { "Untitled".to_owned() } else { x.title.clone() }).unwrap_or_else(|| "Session".into()));
                let agent = m.sessions.get(id).map(|x| x.agent.as_str()).unwrap_or_default();
                let st = if m.attention(id) { Some(needs_mark(t, 7.0)) }
                    else if m.busy(id) { Some(Spinner::new().size(11.0).color(agent_color(t, agent)).build(k)) }
                    else { None };
                (title, st)
            }
            Tab::File(f) => (f.path.rsplit('/').next().unwrap_or(&f.path).to_owned(), Some(glyph(&ic::FILES, 12.0, t.muted))),
            Tab::Diff(p, _) => (format!("{} (diff)", p.rsplit('/').next().unwrap_or(p)), Some(glyph(&ic::BRANCH, 12.0, t.muted))),
            Tab::DiffDoc(id) => (if crate::compare::is_compare(s, id) { crate::compare::title_for(s, id).unwrap_or_else(|| "Compare".into()) } else { s.diff.docs.get(id).map_or_else(|| "Diff".to_owned(), |d| d.title.rsplit('/').next().unwrap_or(&d.title).to_owned()) }, Some(glyph(&ic::BRANCH, 12.0, t.muted))),
            Tab::Terminal(id) => (m_term_title(s, id), Some(terminal_status(s, id, focused && active, t))),
            Tab::Browser(id) => (crate::browser_pane::title(s, id), Some(glyph(&ic::WEB, 12.0, t.muted))),
            Tab::Board => ("Board".to_owned(), Some(glyph(&ic::BOARD, 12.0, t.muted))),
            Tab::History(h) => (crate::git_history::title(h), Some(glyph(&ic::BRANCH, 12.0, t.muted))),
            Tab::NewSession => ("New session".to_owned(), Some(glyph(&ic::PLUS, 12.0, t.muted))),
        };
        let key = tab_key(tab);
        let tab_key = format!("{gid}:{key}");
        let hover_key = tab_key.clone();
        let preview = g.preview.as_ref() == Some(tab);
        let base_font = if active { BASE_MED } else { BASE };
        let font = if preview { base_font.italic() } else { base_font };
        let ink = if active { t.text } else { t.muted };
        let close_shown = s.tab_hover.as_deref() == Some(tab_key.as_str());
        let dirty = crate::editor::tabs::slot_dirty(s, tab);
        let title_view = el().shrink().min_w(0.0).h(24.0).center_y().clip_rounded(0.0)
            .child(text(title.clone()).key("tab-title").font(font).color(ink).truncate().shrink().min_w(0.0));
        let focus_terminal = match tab { Tab::Terminal(id) => Some(crate::terminal::key_of(id)), _ => None };
        // A press on the active session tab of the focused group renames it, as in NSH.
        let rename_on_press = matches!(tab, Tab::Session(id) if active && focused && s.model.selected() == Some(id.as_str()));
        let (drag_group, drag_tab, drop_gid) = (gid, tab.clone(), gid);
        let split_focus = active && focused && s.layout.groups.len() > 1;
        let reveal_key = key.clone();
        let reveal_scope = scope.clone();
        let tab_el = row().key(key).w_fit().min_w(if top { 120.0 } else { 160.0 }).max_w(if top { 260.0 } else { 280.0 }).h(if active { strip_h } else { tab_h }).center_y().focusable(true)
            // Inside the tab: the strip clips anything drawn around it.
            .focus_ring(2.0, -2.0, t.accent)
            .instant_changes()
            .on_hover_change(move |s: &mut State, inside, _: &mut Tx| {
                if inside {
                    s.tab_hover = Some(hover_key.clone());
                } else if s.tab_hover.as_deref() == Some(hover_key.as_str()) {
                    s.tab_hover = None;
                }
            })
            .fill(if active { t.canvas } else { rune::Color::TRANSPARENT }).hover_fill(if active { t.canvas } else { t.hover })
            .border_sides(if split_focus { [2.0, 0.0, 2.0, 0.0] } else { [0.0; 4] }, t.accent)
            .child({
                let mut inner = row().shrink().min_w(0.0).h_full().pl(16.0).pr(28.0).gap(8.0).center_y().role("tab").label(title.clone()).focus_selected(active)
                    .children(status.map(|status| el().w(14.0).center().child(status)));
                if dirty {
                    inner = inner.child(if close_shown { el().w(0.0).h(0.0) } else {
                        el().key(format!("tab-dirty:{gid}:{ti}")).w(7.0).h(7.0).radius(3.5).fill(t.text)
                    });
                }
                let mut inner = inner
                    .child(col().grow(1.0).shrink().min_w(0.0).h(24.0).child(title_view.w_full()))
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        if tx.press_clicks() >= 2 { crate::layout::pin_tab(s, gid, ti); }
                        if rename_on_press { crate::commands::run(s, "session.rename", tx); return; }
                        crate::layout::activate(s, gid, ti);
                        if let Some(k) = &focus_terminal { tx.focus(k.clone(), false); }
                        tx.scroll_into_view_in(reveal_scope.clone(), reveal_key.clone());
                        tx.instant();
                    })
                    .on_secondary_press(move |s: &mut State, p: rune::PointerPress, _: &mut Tx| {
                        s.file_tabs.menu = Some(crate::editor::tabs::TabMenu { group: gid, tab: ti, at: (p.x, p.y) });
                    });
                if drag_tab != Tab::Board {
                    inner = inner.drag_payload(crate::layout::TabDrag { group: drag_group, tab: drag_tab });
                }
                inner
            })
            .child(if close_shown {
                el().pin(None, Some(0.0), Some(0.0), Some(0.0)).w(28.0).center().role("button").label(format!("Close {title} tab"))
                    .fill(if active { t.canvas } else { t.hover })
                    .child(glyph(&ic::X, 14.0, t.muted).key(format!("tab-close:{gid}:{ti}")))
                    .on_press(move |s: &mut State| crate::layout::close(s, gid, ti))
            } else { el().w(0.0).h(0.0) })
            // A middle click anywhere on the tab closes it, as in NSH and browsers.
            .on_middle_press(move |s: &mut State, _: &mut Tx| crate::layout::close(s, gid, ti))
            // The insertion marker follows the half of a tab the drag is over, as NSH's strip does.
            .on_payload_hover(move |s: &mut State, h: &rune::PayloadHover, tx: &mut Tx| {
                let hint = match (h.phase(), h.point()) {
                    (rune::PayloadHoverPhase::Leave, _) | (_, None) => None,
                    (_, Some(p)) => Some((gid, if p.x > p.w / 2.0 { ti + 1 } else { ti })),
                };
                if hint == s.strip_hint { tx.live_only(); return; }
                s.strip_hint = hint;
            })
            // Dragging a tab (Rune's in-app drag) and dropping one on it: before or after, by the half it lands on.
            .on_payload_drop_as(move |s: &mut State, d: &crate::layout::TabDrag, p: rune::PointerEvent, tx: &mut Tx| {
                s.strip_hint = None;
                let at = if p.x > p.w / 2.0 { ti + 1 } else { ti };
                crate::layout::drop_tab(s, d, drop_gid, Ok(at), tx.mods().alt);
            });
        list = list.child(tab_el);
    }
    list = list.child(marker(gid, g.tabs.len(), t));
    // In the top bar the tabs take only their own width: the rest of the bar moves the window.
    let fill = |e: El| if top { e.shrink().min_w(0.0) } else { e.grow(1.0).shrink().min_w(0.0) };
    let viewport = fill(row().key(scope.clone())).h(strip_h).scroll_x().scroll_edge_fade(16.0).child(list);
    let mut tabs = fill(row().gap(0.0).center_y()).child(viewport);
    tabs = tabs.child(el().key("add").size(32.0, 32.0).radius(crate::metrics::RADIUS_SMALL).center().hover_fill(t.hover).role("button").label("New session")
        .focusable(true).press_on_return().preserve_focus_on_press(true)
        .focus_ring(2.0, -2.0, t.accent)
        .child(glyph(&ic::PLUS, 14.0, t.muted))
        .on_press(move |s: &mut State, tx: &mut Tx| { s.layout.focus(gid); app::start_new(s, tx); }));
    if s.hidden_groups.get() > 0 && focused {
        let n = s.hidden_groups.get();
        let label = if n == 1 {
            crate::commands::ui_text("layout.hidden_groups.one", &[])
        } else {
            crate::commands::ui_text("layout.hidden_groups.many", &[("count", n.to_string())])
        };
        tabs = tabs.child(text(label.clone()).font(META).color(t.muted).px(8.0).shrink().key("hidden-groups")
            .help(crate::commands::ui_text("layout.hidden_groups.hint", &[])));
    }
    let (end_gid, end_at) = (gid, g.tabs.len());
    let open = s.group_menu == Some(gid);
    let more = el().size(32.0, 32.0).radius(crate::metrics::RADIUS_SMALL).center().hover_fill(t.hover).role("button").label("Group menu")
        .focusable(true).press_on_return().preserve_focus_on_press(true)
        .focus_ring(2.0, -2.0, t.accent)
        .fill(if open { t.row_selected } else { rune::Color::TRANSPARENT })
        .child(text("⋯").font(BASE).color(t.muted))
        .on_press(move |s: &mut State| { s.layout.focus(gid); s.group_menu = if s.group_menu == Some(gid) { None } else { Some(gid) }; });
    // The popover's key names its trigger (`tabs-menu-{gid}-trigger`); keep it out of the `group-`
    // key prefix that group elements (and the layout tests) use.
    let more = Popover::new(format!("tabs-menu-{gid}"))
        .trigger(more)
        .open(open)
        .placement(Placement::BottomEnd)
        .gutter(6.0)
        .padding(4.0)
        .min_width(190.0)
        .max_width(240.0)
        .label("Group actions")
        .on_close(move |s: &mut State| { if s.group_menu == Some(gid) { s.group_menu = None; } })
        .child(group_menu_body(s, t))
        .build(k, layer);
    // The rule is drawn under the tabs, not as the strip's border, so the taller active tab covers it
    // and joins the canvas.
    let strip = if top { row().shrink().min_w(0.0) } else {
        row().w_full().child(el().key("strip-rule").pin(Some(0.0), None, Some(0.0), Some(0.0)).h(1.0).fill(t.border))
    };
    strip.h(strip_h).center_y().fill(t.sidebar)
        .on_payload_hover(move |s: &mut State, h: &rune::PayloadHover, _: &mut Tx| {
            if h.phase() == rune::PayloadHoverPhase::Leave && s.strip_hint.is_some_and(|(g, _)| g == end_gid) { s.strip_hint = None; }
        })
        .on_payload_drop_as(move |s: &mut State, d: &crate::layout::TabDrag, _: rune::PointerEvent, tx: &mut Tx| {
            s.strip_hint = None;
            crate::layout::drop_tab(s, d, end_gid, Ok(end_at), tx.mods().alt);
        })
        .child(tabs.key("tabs"))
        .child(more)
}

// ----------------------------------------------------------------------------------------- timeline

const FIRST_MESSAGE_GAP: f32 = 28.0;

/// A session's timeline: the selected one (`peer: None`), or another group's session.
fn timeline(s: &State, k: &Kit, t: &Tokens, dark: bool, window_w: f32, peer: Option<(u32, &crate::model::View)>, group: u32) -> El {
    let m = &s.model;
    let (view, scope, scroll_key) = match peer {
        Some((gid, v)) => (Some(v), format!("g{gid}:"), format!("timeline-{gid}")),
        None => (m.view.as_ref(), String::new(), "timeline".to_owned()),
    };
    let mut rail_users: Vec<(String, String)> = Vec::new();
    let mut first_spacer = 0.0;
    let body = match view {
        None => empty_state(s, t),
        Some(v) if !v.loaded => col().w_full().py(80.0).items_center().child(Spinner::new().size(16.0).build(k)),
        Some(v) => {
            let name = |r: &str| s.model_name(r);
            let rows = rows::build_at(m, v, &name, &s.folded, s.time_format(), s.now);
            rail_users = crate::timeline_rail::rail_users(&rows);
            let first_key = rows.iter().find_map(|r| match r { Row::User { key, chat: None, .. } => Some(key.clone()), _ => None });
            let first_prompt = s.first_prompt_sessions.contains(&v.session_id);
            let anchor_key: Option<String> = first_prompt.then(|| {
                match s.prompt_anchors.get(&v.session_id).map(|a| a.key.as_str()) {
                    Some(k) if !k.is_empty() => Some(k.to_owned()),
                    _ => first_key.clone(),
                }
            }).flatten();
            // After the eased opening, trailing room keeps the anchor's offset valid while tool
            // rows grow and shrink; it sits below the viewport, so it never moves the reply.
            let holding = first_prompt && s.rail.get(&scroll_key).is_some_and(|m| {
                m.first_hold.as_ref().is_some_and(|(id, _)| id == &v.session_id)
            });
            if first_prompt {
                first_spacer = s.rail.get(&scroll_key).and_then(|m| anchor_key.as_deref().and_then(|key| m.users.get(key).map(|&(y, _)| {
                    (m.view_h - FIRST_MESSAGE_GAP - (m.content_y + m.content_h - m.first_spacer - y)).max(0.0)
                }))).unwrap_or(0.0);
                if holding { first_spacer += s.rail.get(&scroll_key).map_or(0.0, |m| m.view_h); }
            }
            let mut c = col().w_full();
            // Subagent navigation now uses the left-side back rail and session heading above the timeline.
            // The starting context opens the session, before its first turn.
            let chat_session = m.sessions.get(&v.session_id).is_some_and(|x| x.kind == "chat");
            if let Some(st) = v.starting.as_ref().filter(|_| !v.more && !chat_session) {
                let window = m.sessions.get(&v.session_id).and_then(|x| s.catalog.get(&x.model)).map_or(0, |c| c.context);
                c = c.child(memo(format!("{scope}starting"), (m.version, s.ui_version, window, dark), || pickers::starting_card(s, &v.session_id, st, window, t)).key("starting"));
                if !rows.is_empty() { c = c.child(el().w_full().h(FIRST_MESSAGE_GAP)); }
            }
            if let Some(e) = &v.error { c = c.child(callout(t, t.error, format!("History failed to load: {e}")).key("error")); }
            if rows.is_empty() && v.error.is_none() {
                c = c.child(text("No messages yet. Say what you want done.").font(PROSE).color(t.muted).key("empty").px(16.0).wrap());
            }
            let split = window_w >= SPLIT_MIN_WIDTH;
            let base = (m.version, s.ui_version, s.open_tools.len(), dark, s.folded.len(), split, s.groups.tick.get(), rune_kit::mermaid::web_ready_generation());
            let mut section = None;
            for (i, r) in rows.iter().enumerate() {
                if matches!(r, Row::User { chat: None, .. }) {
                    if let Some(previous) = section.take() { c = c.child(previous); }
                    section = Some(col().w_full().key(format!("section:{}", r.key())));
                }
                let live = if r.live() { m.stream_version } else { 0 };
                let first = i == 0;
                // Only a working sub agent card reads the clock; its key changes once a second so the
                // other rows stay cached.
                let tick = if matches!(r, Row::Child { state, stale: false, .. } if matches!(state, rows::ChildState::Running | rows::ChildState::Waiting)) { s.now.floor() as i64 } else { 0 };
                let mut element = memo(format!("{scope}row:{}", r.key()), (base, live, first, group, tick), || row_view(s, r, &v.session_id, first, k, t, dark, window_w, group)).key(r.key().to_owned());
                if let Row::User { key, chat: None, .. } = r {
                    let (rail_scope, user_key) = (scroll_key.clone(), key.clone());
                    let first = anchor_key.as_deref() == Some(key.as_str());
                    let session_id = v.session_id.clone();
                    element = element.on_layout_tx(move |s: &mut State, [_, y, _, h], tx: &mut Tx| {
                        let m = s.rail.entry(rail_scope.clone()).or_default();
                        if first
                            && rail_scope == "timeline"
                            && s.prompt_anchors.get(&session_id).is_none_or(|a| !a.eased)
                            && m.first_animation.is_none()
                            && m.first_hold.is_none()
                        {
                            s.first_prompt_animated.insert(session_id.clone());
                            m.first_animation = Some((session_id.clone(), false));
                            m.first_motion = None;
                            tx.release_stick_bottom(rail_scope.clone());
                        }
                        if m.users.get(&user_key).is_some_and(|&(py, ph)| (py - y).abs() < 0.5 && (ph - h).abs() < 0.5) { tx.live_only(); return; }
                        m.users.insert(user_key.clone(), (y, h));
                        // The anchored row also determines the spacer; other rows need only live rail updates.
                        if !first || s.prompt_anchors.get(&session_id).is_some_and(|a| a.suspended) { tx.live_only(); }
                    });
                }
                // 16 px separate the answer from the request or the work above it; work rows sit 8 px apart.
                if matches!(r, Row::Text { .. }) && i > 0 && matches!(rows[i - 1], Row::User { .. } | Row::Activity { .. } | Row::Child { .. } | Row::Thought(_)) {
                    let gap = el().key(format!("answer-gap:{}", r.key())).w_full().h(8.0);
                    match section {
                        Some(ref mut current) => *current = std::mem::replace(current, col()).child(gap),
                        None => c = c.child(gap),
                    }
                }
                if let Some(ref mut current) = section {
                    *current = std::mem::replace(current, col()).child(element);
                    if let Row::User { key, text: body, meta, chat: None, .. } = r {
                        let label = fmt::first_line(body).to_owned();
                        let number = meta.split(" · ").find(|part| part.starts_with('#')).unwrap_or_default();
                        let pinned_key = format!("{scope}{}:{key}", v.session_id);
                        // The visual bar is always mounted, so scrolling only moves its live opacity.
                        // It stays out of accessibility and input; the sentinel carries the label,
                        // role and press target only while it is held and no gesture is running.
                        let bar = row().w_full().h(28.0).a11y_hidden().inert()
                            .child(el().w(2.0).self_stretch().fill(t.border_strong))
                            .child(row().w_full().pl(14.0).pr(16.0).gap(12.0).center_y()
                                .child(text(label.clone()).font(BASE).color(t.secondary).truncate().grow(1.0).shrink().min_w(0.0))
                                .child(text(format!("↑ {number}")).font(META).color(t.muted)));
                        let opacity = sticky_opacity(&pinned_key);
                        let top_scope = scroll_key.clone();
                        let layout_key = pinned_key.clone();
                        let mut sentinel = el().key(format!("sticky:{key}")).w_full().h(28.0).mb(-28.0).sticky_top(0.0)
                            .fill(t.band)
                            .live_opacity(&opacity)
                            .on_layout_tx(move |s: &mut State, [_, y, _, _], tx: &mut Tx| {
                                let top = s.rail.get(&top_scope).map_or(0.0, |m| m.view_y);
                                // Since Rune #9655 the laid-out y includes the sticky offset, so a pinned row sits at `top`.
                                let pinned = y <= top + 0.5;
                                opacity.set(if pinned { 1.0 } else { 0.0 });
                                if pinned { s.sticky_pinned.insert(layout_key.clone()); } else { s.sticky_pinned.remove(&layout_key); }
                                // The accessible label waits for the settle rebuild; keep this frame live.
                                tx.live_only();
                            })
                            .child(bar);
                        if !s.scroll_active.contains(&scroll_key) && s.sticky_pinned.contains(&pinned_key) {
                            let target = key.clone();
                            let viewport = if peer.is_some() { scroll_key.clone() } else { "timeline-box".to_owned() };
                            sentinel = sentinel.role("button").label(format!("Scroll to message: {label}"))
                                .hover_fill(t.hover)
                                .on_press(move |_: &mut State, tx: &mut Tx| tx.scroll_into_view_in(viewport.clone(), target.clone()));
                        }
                        *current = std::mem::replace(current, col()).child(sentinel);
                    }
                } else { c = c.child(element); }
            }
            if let Some(previous) = section { c = c.child(previous); }
            // Locally sent messages Core has not confirmed yet sit after the last confirmed row.
            for (n, pending) in s.pending_rows.get(&v.session_id).into_iter().flatten().enumerate() {
                let row = rows::pending_row(pending);
                let first = rows.is_empty() && n == 0;
                let (rail_scope, user_key) = (scroll_key.clone(), pending.key.clone());
                let anchor = anchor_key.as_deref() == Some(pending.key.as_str());
                let session_id = v.session_id.clone();
                let mut pending_el = memo(format!("{scope}row:{}", pending.key), (base, 0u64, first, group), || row_view(s, &row, &v.session_id, first, k, t, dark, window_w, group)).key(pending.key.clone());
                pending_el = pending_el.on_layout_tx(move |s: &mut State, [_, y, _, h], tx: &mut Tx| {
                    let m = s.rail.entry(rail_scope.clone()).or_default();
                    if anchor
                        && rail_scope == "timeline"
                        && s.prompt_anchors.get(&session_id).is_none_or(|a| !a.eased)
                        && m.first_animation.is_none()
                        && m.first_hold.is_none()
                    {
                        s.first_prompt_animated.insert(session_id.clone());
                        m.first_animation = Some((session_id.clone(), false));
                        m.first_motion = None;
                        tx.release_stick_bottom(rail_scope.clone());
                    }
                    if m.users.get(&user_key).is_some_and(|&(py, ph)| (py - y).abs() < 0.5 && (ph - h).abs() < 0.5) { tx.live_only(); return; }
                    m.users.insert(user_key.clone(), (y, h));
                    if !anchor || s.prompt_anchors.get(&session_id).is_some_and(|a| a.suspended) { tx.live_only(); }
                });
                c = c.child(pending_el);
            }
            if first_prompt {
                let mut spacer_el = el().key("first-message-spacer").w_full().h(first_spacer);
                if let Some(key) = anchor_key.clone() {
                    let rail_scope = scroll_key.clone();
                    let session_id = v.session_id.clone();
                    spacer_el = spacer_el.on_layout_tx(move |s: &mut State, _: [f32; 4], tx: &mut Tx| {
                        let suspended = s.prompt_anchors.get(&session_id).is_some_and(|a| a.suspended);
                        if !suspended || !s.first_prompt_sessions.contains(&session_id) {
                            tx.live_only();
                            return;
                        }
                        let Some(m) = s.rail.get(&rail_scope) else { tx.live_only(); return; };
                        let Some(&(row_y, _)) = m.users.get(&key) else { tx.live_only(); return; };
                        let base_spacer = m.view_h - FIRST_MESSAGE_GAP - (m.content_y + m.content_h - m.first_spacer - row_y);
                        if base_spacer > 0.0 { tx.live_only(); return; }
                        // The reply outgrew the viewport while suspended: drop the anchor and
                        // spacer. At the end, follow the bottom; scrolled away, keep the offset.
                        let at_end = s.timeline_scrolls.borrow().sessions.get(&session_id).is_some_and(|p| p.follow);
                        s.first_prompt_sessions.remove(&session_id);
                        s.prompt_anchors.remove(&session_id);
                        if let Some(m) = s.rail.get_mut(&rail_scope) {
                            m.first_hold = None;
                            m.first_animation = None;
                            m.first_motion = None;
                            m.first_follow = at_end;
                        }
                    });
                }
                c = c.child(spacer_el);
            }
            c
        }
    };
    let viewport_key = scroll_key.clone();
    let content_key = scroll_key.clone();
    let rail = crate::timeline_rail::view(s, &scroll_key, &scroll_key, &rail_users, t);
    if let Some(m) = s.rail.get(&scroll_key) { m.rail_shown.set(rail.is_some()); }
    let bar = crate::timeline_rail::bar(s, &scroll_key, t);
    let detached = peer.is_none() && view.filter(|v| v.loaded).is_some_and(|v| {
        s.timeline_scrolls.borrow().sessions.get(&v.session_id).is_some_and(|p| !p.follow)
    });
    let away_from_tail = peer.is_none() && s.rail.get("timeline").is_some_and(|m| {
        crate::scroll_follow::timeline_end_gap(m.content_h, m.offset(), m.view_h, m.first_spacer)
            > crate::scroll_follow::END_SLOP
    });
    let jump_latest = (detached || away_from_tail).then(|| {
        col().key("timeline-jump-overlay").absolute(0.0, 0.0).w_full().h_full()
            .items_end().justify_end().pr(30.0).pb(12.0)
            .child(row().key("jump-latest").h(30.0).px(12.0).gap(6.0).center_y().radius(m::RADIUS_CONTROL)
                .fill(t.raised).border(1.0, t.border).hover_fill(t.hover)
                .role("button").label("Jump to latest")
                .child(text("↓").font(META).color(t.accent))
                .child(text("Jump to latest").font(META).color(t.text))
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.timeline_scrolls.borrow_mut().attach("timeline");
                    crate::commands::run(s, "session.jump_latest", tx);
                }))
    });
    let claims_blank_clicks = peer.is_none();
    // While a first prompt is anchored, the viewport holds its offset instead of following the
    // bottom: a hand scroll suspends the anchor, and the reply outgrowing the viewport releases it.
    let waiting_first = peer.is_none() && view.is_some_and(|v| s.first_prompt_sessions.contains(&v.session_id));
    let hold_session = view.filter(|_| peer.is_none()).map(|v| v.session_id.clone());
    let observed = s.timeline_scrolls.clone();
    let observed_scope = scroll_key.clone();
    let manual_scope = scroll_key.clone();
    let manual = s.timeline_scrolls.clone();
    let observed_session = view.filter(|v| v.loaded).map(|v| v.session_id.clone());
    let layout_session = observed_session.clone();
    let selection_session = observed_session.clone();
    let selection_view = scroll_key.clone();
    let content_identity = observed_session
        .as_deref()
        .unwrap_or("loading")
        .to_owned();
    let scroller = col().key(scroll_key).w_full().grow(1.0).shrink().min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: !waiting_first }).scroll_anchor().scroll_edge_fade(12.0).focusable(true)
        .on_scroll_offset(move |pos| {
            if pos.source == rune::ScrollSource::Direct { manual.borrow_mut().note_manual(&manual_scope); }
            if let Some(id) = &observed_session {
                observed.borrow_mut().observe(&observed_scope, id, pos);
            }
        })
        // A primary click that no control, link, fold toggle, card header or selectable-text row inside
        // the timeline claims (each has its own press handler or focus target) lands here and gives the
        // composer the keys. Presses on those children never reach this handler.
        .on_press(move |_: &mut State, tx: &mut Tx| { if claims_blank_clicks && app::AUTO_FOCUS { tx.focus("composer", false); } })
        .on_key(|s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| crate::commands::dispatch_context_key(s, "timeline", ev, tx))
        .on_selection_change(move |s: &mut State, change: &rune::SelectionChange, tx: &mut Tx| {
            crate::quote_selection::timeline_changed(s, change, selection_session.as_deref(), group, &selection_view, tx);
        })
        .on_layout_tx(move |s: &mut State, [_, y, _, h], tx: &mut Tx| {
            let m = s.rail.entry(viewport_key.clone()).or_default();
            if (m.view_h - h).abs() < 0.5 && (m.view_y - y).abs() < 0.5 { tx.live_only(); return; }
            m.view_y = y;
            m.view_h = h;
        })
        .child(col().key(format!("timeline-content:{content_identity}")).w_full().items_center().px(32.0).pt(12.0).pb(24.0)
            .on_layout_tx(move |s: &mut State, [_, y, _, h], tx: &mut Tx| {
                let now = fmt::now();
                let scope = content_key.clone();
                if let Some(id) = &layout_session {
                    let saved = s.timeline_scrolls.borrow_mut().show(&scope, id);
                    if let Some(saved) = saved {
                        if s.first_prompt_sessions.contains(id)
                            && !s.prompt_anchors.get(id).is_some_and(|a| a.suspended)
                        {
                            s.timeline_scrolls.borrow_mut().forget_restoring(&scope);
                        } else {
                            let view_h = s.rail.get(&scope).map_or(0.0, |m| m.view_h);
                            tx.scroll_to_y(
                                scope.clone(),
                                if saved.follow {
                                    (h - view_h).max(0.0)
                                } else {
                                    saved.offset
                                },
                            );
                            if !saved.follow {
                                tx.release_stick_bottom(scope.clone());
                            }
                        }
                    }
                }
                let m = s.rail.entry(scope.clone()).or_default();
                if std::mem::take(&mut m.first_follow) { tx.scroll_to_bottom_instant(scope.clone()); }
                let moved = (m.content_y - y).abs() >= 0.5;
                let resized = (m.content_h - h).abs() >= 0.5 || (m.first_spacer - first_spacer).abs() >= 0.5;
                if !moved && !resized { tx.live_only(); return; }
                // A gesture's first step rebuilds once: the accessible sticky bar is mounted only
                // outside a gesture. Later steps move the rail, bar and sticky fills live.
                let new_gesture = !s.scroll_active.contains(&scope) || resized;
                if moved { m.scrolled_at = now.max(s.now); }
                m.content_y = y;
                m.content_h = h;
                m.first_spacer = first_spacer;
                let mut released = false;
                if let Some(sid) = &hold_session {
                    let manual = s.timeline_scrolls.borrow_mut().take_manual(&scope);
                    let anchored = s.first_prompt_sessions.contains(sid);
                    let suspended = s.prompt_anchors.get(sid).is_some_and(|a| a.suspended);
                    let holding = m.first_hold.as_ref().is_some_and(|(id, _)| id == sid);
                    if manual && anchored {
                        // A hand scroll suspends the anchor: keep the base spacer and the reader's
                        // offset; returning to the end re-arms the hold after the gesture settles.
                        let held = m.first_hold.as_ref().filter(|(id, _)| id == sid).map(|(_, a)| *a);
                        let anchor = held
                            .or_else(|| s.prompt_anchors.get(sid).and_then(|a| a.hold))
                            .unwrap_or_else(|| (h - m.view_h).max(0.0));
                        let a = s.prompt_anchors.entry(sid.clone()).or_default();
                        a.eased = true;
                        a.suspended = true;
                        a.hold = Some(anchor);
                        m.first_hold = None;
                        m.first_animation = None;
                        m.first_motion = None;
                        released = true;
                    } else if !holding
                        && anchored
                        && !suspended
                        && s.prompt_anchors.get(sid).is_some_and(|a| a.eased)
                        && first_spacer > 0.0
                    {
                        // Returning to an anchored session: restore its held offset from this
                        // session's own layout.
                        let anchor = (h - m.view_h).max(0.0);
                        m.first_hold = Some((sid.clone(), anchor));
                        if let Some(a) = s.prompt_anchors.get_mut(sid) { a.hold = Some(anchor); }
                        tx.scroll_to_y(scope.clone(), anchor);
                    } else if let Some((_, anchor)) = m.first_hold.clone().filter(|(id, _)| id == sid) {
                        // The reply reaching the viewport's bottom ends the hold; the spacer goes
                        // with it and normal bottom following takes over.
                        let natural = h - first_spacer;
                        if natural > anchor + m.view_h + 0.5 {
                            s.first_prompt_sessions.remove(sid);
                            s.prompt_anchors.remove(sid);
                            m.first_hold = None;
                            m.first_animation = None;
                            m.first_motion = None;
                            m.first_follow = true;
                            released = true;
                        }
                    }
                }
                if (first_spacer > 0.0 || h > m.view_h) && m.first_animation.as_ref().is_some_and(|(_, done)| !done) {
                    tx.wake_after(std::time::Duration::from_millis(16));
                }
                s.scroll_active.insert(scope.clone());
                crate::timeline_rail::sync_live(m, &scope);
                s.scroll_settle.insert(scope, now + SCROLL_SETTLE_S);
                tx.wake_after(std::time::Duration::from_millis(120));
                if released { return; }
                if new_gesture { return; }
                tx.live_only();
            })
            .child(col().w_full().max_w(COLUMN).child(body)));
    let mut outer = col().w_full().grow(1.0).shrink().min_h(0.0).child(scroller);
    if let Some(r) = rail { outer = outer.child(r); }
    if let Some(b) = bar { outer = outer.child(b); }
    if let Some(jump) = jump_latest { outer = outer.child(jump); }
    // A session or tab switch replaces every row at once. Landing the subtree in the switch's frame keeps
    // the old rows from fading out under the new ones, so no blank frame or ghost rows appear.
    outer.instant_changes()
}

fn empty_state(s: &State, t: &Tokens) -> El {
    let project = s.project.as_ref().and_then(|p| s.model.projects.get(p));
    if project.is_some() && s.conn == Conn::Live && !s.is_phone() {
        return crate::draft_context::card(s, t);
    }
    let (title, hint) = match (&s.conn, project) {
        (Conn::Live, Some(p)) => (format!("New session in {}", p.name), format!("Work starts in {}.", fmt::home_path(&p.path, &s.home))),
        (Conn::Live, None) => ("No project".to_owned(), "Add a project to start.".to_owned()),
        (Conn::Connecting, _) => ("Connecting…".to_owned(), "Waiting for Nexus Core.".to_owned()),
        (Conn::Offline(_), _) => ("Nexus Core is not reachable".to_owned(), "Start it with `nexus daemon start`.".to_owned()),
        (Conn::Incompatible { core, .. }, _) => ("Incompatible Nexus Core".to_owned(), format!("Core reports API {core}; this client speaks 1.x.")),
    };
    col().w_full().pt(120.0).px(16.0).gap(6.0)
        .child(text(title).font(TextStyle::new(20.0, 500.0).lh(28.0)).color(t.text))
        .child(text(hint).font(BASE).color(t.muted))
}

fn callout(t: &Tokens, color: rune::Color, msg: String) -> El {
    row().w_full().gap(10.0).padding(12.0).radius(4.0).fill(t.panel).border(1.0, color.alpha(0.5))
        .child(el().w(3.0).h(16.0).radius(2.0).fill(color))
        .child(text(msg).font(BASE).color(t.text).wrap().shrink())
}

/// A user message whose pastes are links inside one run of text: the body font, normal word
/// spacing, the accent colour and a faint background; pressing one opens its full text.
pub(crate) fn paste_text(inline: &[crate::rows::InlineSegment], font: rune::TextStyle, t: &Tokens) -> El {
    paste_text_colored(inline, font, t, t.text, t.accent)
}

/// `paste_text` in explicit colours, so a dimmed pending row keeps its chips readable.
pub(crate) fn paste_text_colored(inline: &[crate::rows::InlineSegment], font: rune::TextStyle, t: &Tokens, body_color: rune::Color, chip_color: rune::Color) -> El {
    let mut body = String::new();
    let mut spans = Vec::new();
    let mut links = Vec::new();
    let mut details = Vec::new();
    for part in inline {
        if part.paste {
            let label = part.label.as_deref().unwrap_or_default();
            let range = body.len()..body.len() + label.len();
            let id = format!("chip{}", details.len());
            spans.push(rune::Span::new(range.start, range.end).color(chip_color).bg(t.raised, 0.0));
            links.push(rune::Link::new(range, id.clone()).role("button").label(format!("Open pasted text, {label}"))
                .hover(rune::LinkPaint::new().bg(t.hover).underline(chip_color)));
            details.push((id, part.text.clone()));
            body.push_str(label);
        } else {
            body.push_str(&part.text);
        }
    }
    let mut txt = text(body).font(font).color(body_color).wrap_anywhere().selectable(true).spans(spans);
    for link in links { txt = txt.link(link); }
    txt.on_link(move |s: &mut State, id: &str, _: &mut Tx| {
        if let Some((_, detail)) = details.iter().find(|(d, _)| d == id) {
            s.text_detail = Some(crate::app::TextDetail { markdown: false, title: "Pasted text".to_owned(), detail: detail.clone() });
        }
    })
}

pub(crate) fn row_view(s: &State, r: &Row, session: &str, first: bool, k: &Kit, t: &Tokens, dark: bool, window_w: f32, group: u32) -> El {
    match r {
        Row::User { key, text: body, inline, images, meta, turn, folded, chat, input } => {
            if let Some(chat) = chat {
                let copy_text = (*body).to_owned();
                let copied = copy_confirmed(s, &format!("user:{key}"));
                let copy_body = copy_text.clone();
                let feedback_key = format!("user:{key}");
                let copy_button = {
                    el().key(format!("user-copy:{key}")).size(22.0, 22.0).center().radius(3.0).hover_fill(t.hover)
                        .role("button").label(if copied { "Copied" } else { "Copy message" }).help(if copied { "Copied" } else { "Copy message" }).focusable(true)
                        .child(if copied { checkmark(t.faint) } else { glyph(&ic::COPY, 12.0, t.faint) })
                        .on_press(move |s: &mut State, tx: &mut Tx| copy_with_feedback(s, tx, feedback_key.clone(), copy_body.clone()))
                };
                let focus = crate::timeline_menu::Focus {
                    kind: crate::timeline_menu::FocusKind::UserMessage,
                    copy: copy_text.clone(),
                    ..Default::default()
                };
                let menu = vec![crate::timeline_menu::Item::new("Copy message", crate::timeline_menu::Action::Copy(copy_text.clone()))];
                let answer = chat.parsed.as_ref().is_some_and(|p| p.answer);
                let sender_color = if answer { t.text } else { t.secondary };
                let body_color = if answer { t.text } else { t.muted };
                let mut content = col().grow(1.0).shrink().min_w(0.0).gap(3.0);
                if let Some(parsed) = chat.parsed.as_ref() {
                    let mut head = row().w_full().gap(6.0).center_y()
                        .child(text(parsed.sender.clone()).font(BASE_MED).color(sender_color).truncate().shrink().min_w(0.0));
                    if let Some(mark) = parsed.role.mark() {
                        head = head.child(el().px(5.0).py(1.0).radius(3.0).fill(t.sidebar)
                            .child(text(mark).font(MONO).color(if answer { t.secondary } else { t.muted })));
                    }
                    if let Some(time) = &parsed.time {
                        let shown = parsed.clock().unwrap_or(time);
                        head = head.child(text(shown.to_owned()).font(META).color(t.muted).help(time.clone()));
                    }
                    content = content.child(head);
                    if let Some(q) = &parsed.quoted {
                        let mut quote = col().w_full().gap(1.0).pl(8.0).border_sides([0.0, 0.0, 0.0, 1.0], t.border);
                        quote = quote.child(text(q.sender.clone()).font(META).color(t.muted).truncate());
                        if !q.text.is_empty() {
                            quote = quote.child(text(q.text.clone()).font(BASE).color(t.muted).wrap_anywhere().max_lines(2));
                        }
                        content = content.child(quote);
                    }
                    content = content.child(text(parsed.text.clone()).key(format!("user-text:{key}")).font(PROSE).color(body_color)
                        .wrap_anywhere().shrink().min_w(0.0).selectable(true));
                } else {
                    content = content.child(text((*body).clone()).key(format!("user-text:{key}")).font(PROSE).color(t.secondary)
                        .wrap_anywhere().shrink().min_w(0.0).selectable(true));
                }
                let row_key = (*key).to_owned();
                let focus_for_row = focus.clone();
                return col().w_full().pt(if first { 0.0 } else { 8.0 }).pb(2.0).focusable(true).hover_group()
                    .on_focus_change(move |s: &mut State, on: bool, _: &mut Tx| {
                        if on { s.row_focus = Some(focus_for_row.clone()); }
                        if on { if let Some(id) = s.model.selected().map(str::to_owned) {
                            s.turn_cursor.insert(id, row_key.clone());
                        } }
                    })
                    .on_key(|s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| crate::commands::dispatch_context_key(s, "turn", ev, tx))
                    .on_secondary_press(move |s: &mut State, p: rune::PointerPress, _: &mut Tx| {
                        crate::timeline_menu::open(s, menu.clone(), (p.x, p.y));
                    })
                    .child(row().w_full().gap(8.0).items_start()
                        .child(content)
                        .child(row().shrink().center_y().padding(2.0).radius(3.0).fill(t.raised)
                            .group_opacity(if copied { 1.0 } else { 0.0 }, 1.0)
                            .child(copy_button)))
            }
            let fold_key = turn.clone();
            let cursor_fold = turn.clone();
            let toggle_fold = move |s: &mut State| { if !s.folded.remove(&fold_key) { s.folded.insert(fold_key.clone()); } };
            let copy_text = body.clone();
            let fork_preview = crate::fmt::first_line(body).chars().take(80).collect::<String>();
            let focus = crate::timeline_menu::Focus::user(copy_text.clone(), turn.clone()).with_fork(session, key);
            let copy_key = (*key).to_owned();
            let feedback_key = format!("user:{copy_key}");
            let copied = copy_confirmed(s, &feedback_key);
            let copy_button = {
                let copy_body = copy_text.clone();
                el().key(format!("user-copy:{copy_key}")).size(22.0, 22.0).center().radius(3.0).hover_fill(t.hover)
                    .role("button").label(if copied { "Copied" } else { "Copy message" }).help(if copied { "Copied" } else { "Copy message" }).focusable(true)
                    .child(if copied { checkmark(t.faint) } else { glyph(&ic::COPY, 12.0, t.faint) })
                    .on_press(move |s: &mut State, tx: &mut Tx| copy_with_feedback(s, tx, feedback_key.clone(), copy_body.clone()))
            };
            let fork_button = {
                let (fork_session, fork_message, preview) = (session.to_owned(), (*key).to_owned(), fork_preview.clone());
                el().key(format!("user-fork:{copy_key}")).size(22.0, 22.0).center().radius(3.0).hover_fill(t.hover)
                    .role("button").label("Fork from this message").help("Fork from this message").focusable(true).group_opacity(0.0, 1.0)
                    .child(glyph(&ic::BRANCH, 12.0, t.faint))
                    .on_press(move |s: &mut State, _: &mut Tx| crate::commands::ask_fork_message(s, fork_session.clone(), fork_message.clone(), preview.clone()))
            };
            let menu_items = vec![
                crate::timeline_menu::Item::new("Copy message", crate::timeline_menu::Action::Copy(copy_text.clone())),
                crate::timeline_menu::Item::new(if folded.is_some() { "Show message" } else { "Fold message" },
                    crate::timeline_menu::Action::Fold(turn.clone())),
                crate::timeline_menu::Item::new("Fork from here…", crate::timeline_menu::Action::ForkMessage {
                    session: session.to_owned(), message: (*key).to_owned(), preview: fork_preview.clone(),
                }),
            ];
            if let Some(summary) = folded {
                let line = fmt::first_line(body).to_owned();
                let focus = focus.clone();
                let menu = menu_items.clone();
                return col().w_full().pt(if first { 0.0 } else { 16.0 }).pb(4.0)
                    .child(row().w_full().min_h(36.0).px(16.0).gap(8.0).center_y().radius(3.0).fill(t.band).hover_fill(t.hover)
                        .role("button").label(format!("{meta} folded, show"))
                        .child(glyph(&ic::CHEVRON_RIGHT, 12.0, t.muted))
                        .child(text(line).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
                        .child(text(summary.clone()).font(META).color(t.muted))
                        .child(text(meta.clone()).font(META).color(t.muted))
                        .on_press(toggle_fold))
                    .focusable(true)
                    .on_focus_change(move |s: &mut State, on: bool, _: &mut Tx| if on { s.row_focus = Some(focus.clone()); })
                    .on_secondary_press(move |s: &mut State, p: rune::PointerPress, _: &mut Tx| {
                        crate::timeline_menu::open(s, menu.clone(), (p.x, p.y));
                    });
            }
            let has_labelled = inline.iter().any(|part| part.label.is_some() && !part.paste);
            let has_flow = has_labelled;
            const USER_TEXT_MIN_W: f32 = 180.0;
            let mut content = col().grow(1.0).shrink().flex_basis(USER_TEXT_MIN_W).min_w(0.0).gap(6.0);
            if let Some(via) = input.as_ref().and_then(|i| i.via.as_deref()) {
                content = content.child(text(format!("via {}", s.model.general_agent_display_name(via))).font(META).color(t.muted)
                    .key(format!("user-via:{key}")));
            }
            if !has_labelled && !images.is_empty() { content = content.child(crate::timeline_images::thumbnails(s, images, t)); }
            let big = body.len() > 4096 || body.split('\n').count() > 40;
            let full_key = format!("user:{key}");
            let full = s.toggled.contains(&full_key);
            let link_ctx = crate::markdown_links::link_context(s);
            if !body.is_empty() {
                if has_flow {
                    let mut flow = row().w_full().gap(4.0).flex_wrap().items_end();
                    let mut pastes = 0;
                    for (i, part) in inline.iter().enumerate() {
                        if part.paste {
                            let detail = part.text.clone();
                            let marker = part.label.clone().unwrap_or_default();
                            flow = flow.child(el().key(format!("chip{pastes}")).px(6.0).py(1.0).radius(3.0).fill(t.raised)
                                .hover_fill(t.hover).role("button").label(format!("Open pasted text, {marker}"))
                                .child(text(marker).font(MONO).color(t.text))
                                .on_press(move |s: &mut State| {
                                    s.text_detail = Some(crate::app::TextDetail { markdown: false, title: "Pasted text".to_owned(), detail: detail.clone() });
                                }));
                            pastes += 1;
                        } else if let Some(lbl) = part.label.as_ref() {
                            let detail = part.text.clone();
                            let title = lbl.clone();
                            flow = flow.child(el().key(format!("inline-chip-{i}")).px(6.0).py(1.0).radius(3.0).fill(t.raised)
                                .hover_fill(t.hover).role("button").label(format!("Open {lbl}"))
                                .child(text(format!("[{lbl}]")).font(MONO).color(t.text))
                                .on_press(move |s: &mut State| {
                                    s.text_detail = Some(crate::app::TextDetail { markdown: false, title: title.clone(), detail: detail.clone() });
                                }));
                        } else if !part.text.is_empty() {
                            let mut txt = text(part.text.clone()).key(format!("user-text:{key}:{i}")).font(PROSE).color(t.text).wrap_anywhere().shrink().min_w(0.0).selectable(true);
                            if big && !full { txt = txt.max_lines(6); }
                            flow = flow.child(txt);
                        }
                    }
                    content = content.child(flow);
                } else {
                    let mut txt = if inline.iter().any(|part| part.paste) {
                        paste_text(inline, PROSE, t).key(format!("user-text:{key}"))
                    } else {
                        let txt = text(body.clone()).key(format!("user-text:{key}")).font(PROSE).color(t.text).wrap_anywhere().selectable(true);
                        crate::markdown_links::attach_text_links(txt, &link_ctx, body, t.accent, crate::markdown_links::TextLinkLook::Accent)
                    };
                    if big && !full { txt = txt.max_lines(6); }
                    content = content.child(txt);
                }
            }
            if has_labelled && !images.is_empty() { content = content.child(crate::timeline_images::thumbnails(s, images, t)); }
            if big {
                let fk = full_key.clone();
                content = content.child(el().key(format!("user-full:{key}")).pt(2.0).radius(3.0).hover_fill(t.hover)
                    .role("button").label(if full { "collapse message" } else { "show full message (sent whole)" })
                    .child(text(if full { "▾ collapse message" } else { "▸ show full message (sent whole)" }).font(META).color(t.muted))
                    .on_press(move |s: &mut State| s.toggle(&fk)));
            }
            if let Some(input) = input.as_ref().filter(|i| !i.context.is_empty()) {
                let open_key = format!("context:{key}");
                let open = s.toggled.contains(&open_key);
                let toggle_key = open_key.clone();
                content = content.child(row().key(format!("user-context-toggle:{key}")).gap(4.0).center_y().radius(3.0)
                    .hover_fill(t.hover).py(1.0).role("button").label(if open { "Hide context" } else { "Show context" })
                    .child(glyph(if open { &ic::CHEVRON_DOWN } else { &ic::CHEVRON_RIGHT }, 12.0, t.muted))
                    .child(text("Context").font(META).color(t.muted))
                    .on_press(move |s: &mut State| s.toggle(&toggle_key)));
                if open {
                    content = content.child(text(input.context_text()).key(format!("user-context:{key}"))
                        .font(BASE).color(t.secondary).wrap_anywhere().selectable(true));
                }
            }
            let row_key = (*key).to_owned();
            let focus_for_row = focus.clone();
            col().w_full().pt(if first { 0.0 } else { 16.0 }).pb(4.0).focusable(true).hover_group()
                .on_focus_change(move |s: &mut State, on: bool, _: &mut Tx| {
                    if on { s.row_focus = Some(focus_for_row.clone()); }
                    if on { if let Some(id) = s.model.selected().map(str::to_owned) {
                        s.turn_cursor.insert(id.clone(), row_key.clone());
                        s.fold_cursor.insert(id, cursor_fold.clone());
                    } }
                })
                .on_key(|s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| crate::commands::dispatch_context_key(s, "turn", ev, tx))
                .on_secondary_press(move |s: &mut State, p: rune::PointerPress, _: &mut Tx| {
                    crate::timeline_menu::open(s, menu_items.clone(), (p.x, p.y));
                })
                .child(row().key(format!("user-band:{key}")).w_full().fill(t.sidebar.mix(t.panel, 0.5))
                    .child(el().w(2.0).self_stretch().fill(t.secondary))
                    .child(row_reverse().grow(1.0).min_w(0.0).flex_wrap().pl(14.0).pr(16.0).py(10.0).gap(12.0).items_start()
                        .child(row().shrink().center_y().child(text(meta.clone()).font(META).color(t.muted).group_opacity(1.0, 0.0).key(format!("user-meta:{key}"))))
                        .child(content))
                    .child(row().key(format!("user-actions:{key}")).pin(None, Some(6.0), Some(8.0), None)
                        .gap(2.0).padding(2.0).radius(3.0).fill(t.raised).group_opacity(if copied { 1.0 } else { 0.0 }, 1.0)
                        .child(fork_button)
                        .child(copy_button)))
        }
        Row::Pending { key, text: body, inline, images, note } => {
            // The same shape as the user's own row, in muted tokens and without its actions: Core
            // has not confirmed this message, so it has no turn, fold, copy target or rail entry.
            let mut content = col().grow(1.0).shrink().min_w(0.0).gap(6.0);
            if !images.is_empty() {
                content = content.child(el().opacity(0.6).child(crate::timeline_images::thumbnails(s, images, t)));
            }
            if !body.is_empty() {
                let mut txt = if inline.iter().any(|part| part.paste) {
                    paste_text_colored(inline, PROSE, t, t.muted, t.muted).key(format!("pending-text:{key}"))
                } else {
                    text(body.clone()).font(PROSE).color(t.muted).wrap_anywhere().selectable(true)
                };
                if body.len() > 4096 || body.split('\n').count() > 40 { txt = txt.max_lines(6); }
                content = content.child(txt);
            }
            col().w_full().pt(if first { 0.0 } else { 16.0 }).pb(4.0)
                .child(row().key(format!("pending-band:{key}")).w_full().fill(t.band)
                    .child(el().w(2.0).self_stretch().fill(t.border))
                    .child(row().grow(1.0).min_w(0.0).pl(14.0).pr(16.0).py(10.0).gap(12.0).items_start()
                        .child(content)
                        .child(row().shrink().center_y().child(text(note.clone()).font(META).color(t.faint).key(format!("pending-note:{key}"))))))
        }
        Row::Notice { key, text: body, subagent } => {
            if let Some(n) = subagent.clone() {
                let outcome = match n.state.as_str() {
                    "failed" => "failed",
                    "interrupted" => "interrupted",
                    _ => "",
                };
                let label = if n.title.is_empty() {
                    rows::capitalise(&n.agent)
                } else {
                    format!("{} · {}", rows::capitalise(&n.agent), n.title)
                };
                let body_text = (*body).to_owned();
                let notice = n.clone();
                let mut r = row().key(format!("notice:{key}")).w_full().px(16.0).py(6.0).gap(6.0).center_y()
                    .radius(3.0).hover_fill(t.hover).role("button")
                    .label(if outcome.is_empty() { label.clone() } else { format!("{label}, {outcome}") })
                    .child(el().key(format!("subagent-icon:{key}")).w(16.0).center()
                        .child(dots_full(11.0, agent_color(t, &n.agent))))
                    .child(text(label).font(BASE).color(t.muted).truncate().shrink().min_w(0.0)
                        .key(format!("subagent-label:{key}")));
                if !outcome.is_empty() {
                    r = r.child(text(format!("· {outcome}")).font(BASE).color(t.error));
                }
                r.on_press(move |s: &mut State| {
                    s.subagent_done = Some(crate::app::SubagentDoneModal { text: body_text.clone(), notice: notice.clone() });
                })
            } else {
                let shell = body.starts_with("→ Background Shell Done:") || body.starts_with("[Notification: background bash");
                let head = fmt::first_line(body).trim_start_matches("→ ").trim_start_matches('[').trim_end_matches(']');
                let label = if shell { "Background Shell Done".to_owned() } else { format!("context · {head} · show details") };
                let title = if shell { "Background shell".to_owned() } else { "Context".to_owned() };
                let detail = (*body).to_owned();
                row().key(format!("notice:{key}")).w_full().px(16.0).py(6.0).gap(6.0).center_y()
                    .radius(3.0).hover_fill(t.hover).role("button").label(label.clone())
                    .child(el().w(16.0).center().child(glyph(if shell { &ic::SHELL } else { &ic::CHEVRON_RIGHT }, 12.0, t.muted)))
                    .child(text(label).font(BASE).color(t.muted).truncate().grow(1.0).shrink().min_w(0.0))
                    .on_press(move |s: &mut State| {
                        s.text_detail = Some(crate::app::TextDetail { markdown: false, title: title.clone(), detail: detail.clone() });
                    })
            }
        }
        Row::Text { key, text: body, live } => {
            let focus = crate::timeline_menu::Focus::assistant((*body).to_owned());
            let menu = vec![crate::timeline_menu::Item::new("Copy message", crate::timeline_menu::Action::Copy((*body).to_owned()))];
            col().w_full().px(16.0).py(4.0)
                .focusable(true)
                .on_focus_change(move |s: &mut State, on: bool, _: &mut Tx| if on { s.row_focus = Some(focus.clone()); })
                .on_secondary_press(move |s: &mut State, p: rune::PointerPress, _: &mut Tx| {
                    crate::timeline_menu::open(s, menu.clone(), (p.x, p.y));
                })
                .child(assistant_markdown(s, key, body, *live, dark, k, t, &s.markdown_images.session_pictures(session)))
        }
        Row::Thought(th) => col().w_full().px(16.0).py(4.0).child(thought_row(s, th, t)),
        Row::Activity { key, items, running, waiting, summary, diff, denied, failed, .. } => activity(s, key, items, *running, *waiting, summary, *diff, *denied, *failed, window_w, k, t),
        Row::Child { key, child, agent, title, state, background, stale, provider, meta, outcome } => {
            // TUI/NSH two-line child card:
            // line 1: glyph (18px) + agent (capitalised, agent colour) + title (secondary) + optional Background pill
            // line 2 (indented 18px): meta (model[/effort] · duration)
            // line 3 (indented 18px): outcome ("failed …" in error colour, or "waiting for input" in muted/accent)
            let mark_color = if *stale { t.muted } else if *state == rows::ChildState::Failed { t.error } else { agent_color(t, agent) };
            let mark = match state {
                rows::ChildState::Running => Spinner::new().size(11.0).color(mark_color).build(k),
                rows::ChildState::Waiting => text("◆").font(BASE).color(if *stale { t.muted } else { t.accent }),
                rows::ChildState::Done | rows::ChildState::Failed => dots_full(11.0, mark_color),
                rows::ChildState::Idle => text("·").font(BASE).color(t.muted),
            };
            let agent_text_color = if *stale { t.muted } else { agent_color(t, agent) };
            let title_color = if *stale { t.muted } else { t.text };
            let mut line1 = row().w_full().gap(6.0).center_y()
                .child(el().w(14.0).center().child(mark))
                .child(text(rows::capitalise(agent)).font(BASE_MED).color(agent_text_color))
                .child(text(if title.is_empty() { "Sub agent".to_owned() } else { title.clone() }).font(BASE).color(title_color).truncate().shrink().min_w(0.0));
            if *background {
                line1 = line1.child(
                    el().px(6.0).py(1.0).radius(3.0).fill(t.sidebar)
                        .child(text("Background").font(MONO).color(t.secondary))
                );
            }
            let mut inner = col().w_full().gap(4.0).child(line1);
            if !meta.is_empty() {
                let mut meta_line = row().gap(4.0).center_y();
                if let Some(provider) = provider {
                    meta_line = meta_line.child(icon(crate::icons::provider_mark(&crate::accounts::base(s, provider)), 12.0).color(t.muted));
                }
                inner = inner.child(el().pl(20.0).child(meta_line.child(text(meta.clone()).font(BASE).color(t.muted).truncate())));
            }
            if !outcome.is_empty() {
                let outcome_color = if *state == rows::ChildState::Failed { t.error } else { t.muted };
                inner = inner.child(el().pl(20.0).child(text(outcome.clone()).font(BASE).color(outcome_color).truncate()));
            }
            let mut card = el().w_full().py(4.0).radius(4.0).hover_fill(t.hover).child(inner);
            if let Some(id) = child.clone() {
                card = card.key(format!("{key}:open")).role("button").label(format!("{} {}", rows::capitalise(agent), title))
                    .on_press(move |s: &mut State| { crate::layout::focus_group(s, group); app::open_session(s, id.clone()); });
            }
            col().w_full().px(16.0).child(card)
        }
        Row::Handoff { key, from, summary, time, origin, omitted } => {
            let open_key = format!("handoff:{key}");
            let expanded = s.toggled.contains(&open_key);
            let name = origin.as_ref().and_then(|id| s.model.sessions.get(id))
                .filter(|ses| !ses.title.is_empty())
                .map_or_else(|| from.clone(), |ses| format!("“{}”", ses.title));
            let mut lines: Vec<String> = summary.lines()
                .map(|l| l.trim_start_matches('#').trim().to_owned())
                .filter(|l| !l.is_empty())
                .collect();
            if !expanded { lines.truncate(3); }
            let toggle = open_key.clone();
            let mut card = col().key(format!("handoff:{key}")).w_full().gap(4.0).padding(12.0).radius(4.0).fill(t.raised)
                .on_press(move |s: &mut State| s.toggle(&toggle));
            card = card.child(row().w_full().gap(12.0).center_y()
                .child(text(format!("Continued from {name}")).font(BASE_MED).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
                .child(text(["handoff".to_owned(), time.clone()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ")).font(META).color(t.muted)));
            let preview = lines.join("\n");
            if !preview.is_empty() {
                card = card.child(text(preview).font(BASE).color(t.text).wrap().selectable(true).key("handoff-preview"));
            }
            let mut actions = row().w_full().gap(12.0);
            actions = actions.child(el().key("handoff-show-all").role("button").label(if expanded { "Show less" } else { "Show all" })
                .child(text(if expanded { "Show less" } else { "Show all" }).font(META).color(t.muted)).on_press({
                    let key = open_key.clone();
                    move |s: &mut State| s.toggle(&key)
                }));
            if origin.is_some() {
                actions = actions.child(el().key("handoff-open-original").role("button").label("Open the original session")
                    .child(text("Open the original session").font(META).color(t.secondary))
                    .on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "session.open_origin", tx)));
            }
            let card = card.child(actions);
            if let Some(note) = omitted {
                col().w_full().gap(4.0)
                    .child(card)
                    .child(text(note.clone()).font(META).color(t.muted).px(16.0).key("handoff-omitted"))
            } else {
                card
            }
        }
        Row::Divider { key, text: label } => {
            if key.starts_with("chat-answer:") || key.starts_with("chat-answer-live:") {
                col().w_full().px(16.0).pt(8.0).child(text(label.clone()).font(BASE_MED).color(t.text).key(format!("{key}:name")))
            } else if key.starts_with("chat-date:") {
                row().w_full().px(16.0).py(4.0).gap(10.0).center_y().key(format!("{key}:line"))
                    .child(el().grow(1.0).h(1.0).fill(t.border))
                    .child(text(label.clone()).font(META).color(t.muted))
                    .child(el().grow(1.0).h(1.0).fill(t.border))
            } else {
                row().w_full().px(16.0).py(4.0).gap(10.0).center_y().key("carried-divider")
                    .child(el().grow(1.0).h(1.0).fill(t.border))
                    .child(text(label.clone()).font(META).color(t.muted))
                    .child(el().grow(1.0).h(1.0).fill(t.border))
            }
        }
        Row::Compacting { key: row_key, text: message, action } => {
            let active = row_key.starts_with("compacting:");
            let stopped = matches!(action, Some(rows::CompactionAction::Remove { .. }));
            let mut line = row().w_full().px(16.0).py(6.0).gap(8.0).center_y()
                .key(if active { "compacting-row".to_owned() } else { format!("{row_key}-row") });
            line = line.child(if stopped {
                text("✓").font(BASE).color(t.muted)
            } else {
                Spinner::new().size(11.0).color(t.accent).build(k)
            });
            line = line.child(text(message.clone()).font(BASE).color(t.secondary)
                .key(if active { "compacting-text".to_owned() } else { format!("{row_key}-text") }));
            match action.clone() {
                Some(rows::CompactionAction::Stop { session_id, handoff_id, stopping }) => {
                    let button = el().key(format!("handoff-stop:{handoff_id}")).h(24.0).px(8.0).center().radius(3.0)
                        .role("button").label(if stopping { "Stopping compaction" } else { "Stop compaction" })
                        .disabled(stopping).opacity(if stopping { 0.5 } else { 1.0 })
                        .child(text("Stop").font(META).color(if stopping { t.muted } else { t.secondary }));
                    let button = if stopping { button } else {
                        button.hover_fill(t.hover).on_press(move |s: &mut State| crate::app::stop_handoff(s, session_id.clone(), handoff_id.clone()))
                    };
                    line = line.child(button);
                }
                Some(rows::CompactionAction::Remove { session_id, handoff_id }) => {
                    line = line.child(el().key(format!("handoff-remove:{handoff_id}")).h(24.0).px(8.0).center().radius(3.0)
                        .hover_fill(t.hover).role("button").label("Remove stopped compaction")
                        .child(text("Remove").font(META).color(t.secondary))
                        .on_press(move |s: &mut State| crate::app::remove_handoff(s, session_id.clone(), handoff_id.clone())));
                }
                None => {}
            }
            line
        }
        Row::Diag { text: d, tone, .. } => {
            let c = match tone { rows::Tone::Error => t.error, rows::Tone::Warning => t.warning, rows::Tone::Info => t.info };
            let message = diag_with_child_title(&s.model, d);
            row().w_full().px(16.0).py(4.0).items_start()
                .child(row_icon(glyph(&ic::WARNING, 14.0, c)).h(20.0).role("img").label("Diagnostic"))
                .child(text(message).font(BASE).color(t.secondary).wrap().shrink().min_w(0.0).selectable(true))
        }
        Row::Older { loading, .. } => row().w_full().px(16.0).pb(10.0).justify_center().no_scroll_anchor()
            .child(if *loading { el().h(28.0).center().child(text("Loading older messages…").font(META).color(t.muted)) } else {
                el().key("load-older").h(28.0).px(12.0).center().radius(3.0).border(1.0, t.border).hover_fill(t.hover).role("button").label("Load older messages")
                    .child(text("Load older messages").font(BASE).color(t.secondary))
                    .on_press(|s: &mut State| app::load_older(s))
            }),
        Row::Footer { key: footer_key, text: f, details, copy, copy_all } => {
            let (turn_copy, all_copy) = (copy.clone(), copy_all.clone());
            let enabled = !copy.is_empty();
            let button = |label: &str, key: &str, feedback_key: String, copy: String, enabled: bool| {
                let copied = copy_confirmed(s, &feedback_key);
                let display = if copied { "✓" } else { label };
                let mut b = el().key(key.to_owned()).h(24.0).px(6.0).center().radius(3.0)
                    .role("button").label(if copied { "Copied" } else { label }).opacity(if enabled { 1.0 } else { 0.5 })
                    .focusable(true).group_opacity(if copied { 1.0 } else { 0.0 }, 1.0)
                    .child(text(display).font(META).color(t.secondary));
                if label == "Copy" { b = b.w(44.0); } else { b = b.w(58.0); }
                if enabled { b = b.hover_fill(t.hover).on_press(move |s: &mut State, tx: &mut Tx| copy_with_feedback(s, tx, feedback_key.clone(), copy.clone())); }
                b
            };
            let menu = vec![
                crate::timeline_menu::Item::new("Copy turn reply", crate::timeline_menu::Action::Copy(turn_copy)),
                crate::timeline_menu::Item::new("Copy all turn", crate::timeline_menu::Action::CopyAll(all_copy)),
            ];
            let anchor_key = details_trigger_key(footer_key);
            let hover_key = footer_key.clone();
            let press_key = footer_key.clone();
            let press_details = details.clone();
            col().w_full().child(row().key(anchor_key).w_full().px(16.0).pb(8.0).gap(8.0).center_y().hover_group()
                .child(button("Copy", "turn-copy", format!("turn-reply:{footer_key}"), copy.clone(), enabled))
                .child(button("Copy all", "turn-copy-all", format!("turn-all:{footer_key}"), copy_all.clone(), !copy_all.is_empty()))
                .child(el().grow(1.0))
                .child(text(footer_shown(f)).font(META).color(t.secondary).truncate())
                .on_press(move |s: &mut State| {
                    s.turn_details.toggle(&press_key, press_details.clone());
                    s.ui_version += 1;
                })
                .on_hover_change(move |s: &mut State, inside, tx: &mut Tx| s.turn_details.footer_hover(&hover_key, inside, tx))
                .on_secondary_press(move |s: &mut State, p: rune::PointerPress, _: &mut Tx| {
                    crate::timeline_menu::open(s, menu.clone(), (p.x, p.y));
                }))
        }
    }
}

/// A stored `child finished: <id>` diagnostic names the child by its title, falling back to the id a
/// session this client does not know still shows.
fn diag_with_child_title(m: &crate::model::Model, text: &str) -> String {
    let Some(id) = text.strip_prefix("child finished: ") else { return text.to_owned() };
    let id = id.trim();
    match m.sessions.get(id) {
        Some(ses) if !ses.title.is_empty() => format!("child finished: {}", ses.title),
        _ => text.to_owned(),
    }
}

/// Whether the composer offers `session.continue` where its context meter sits (the TUI's footer).
pub(crate) fn offers_continue(s: &State, id: Option<&str>) -> bool {
    id.is_some_and(|id| !s.pending.contains_key(id) && !s.model.busy(id) && s.model.selected() == Some(id)
        && s.model.sessions.get(id).is_some_and(|x| !x.archived && !x.worker && x.kind != "manager")
        && s.model.last_turn_interrupted())
}

/// A desktop button the keyboard reaches and a mouse press leaves focus where it was, so a click never
/// takes it from the draft. The phone has no Tab order and keeps its elements as they are.
pub(crate) fn keyed(el: El, phone: bool) -> El {
    if phone { el } else { el.focusable(true).press_on_return().preserve_focus_on_press(true) }
}

fn elide_end(s: &str, max: usize) -> String {
    if s.chars().count() <= max { return s.to_owned(); }
    format!("{}…", s.chars().take(max - 1).collect::<String>())
}

const COMPOSER_WIDTH: &str = "composer-width";

// Advance estimates, a little over the real faces, for deciding what the composer's rows have room for.
pub(crate) fn mono_width(s: &str) -> f32 { s.chars().count() as f32 * 7.45 }

pub(crate) fn base_width(s: &str) -> f32 {
    s.chars().map(|c| match c {
        'i' | 'l' | 'j' => 3.6,
        '.' | ',' | ':' | ';' | '!' | '\'' | '|' => 4.0,
        ' ' | '/' => 4.6,
        'f' | 't' | 'r' => 5.6,
        '-' => 6.5,
        'm' | 'M' | 'w' | 'W' | '@' => 12.7,
        '…' => 12.2,
        c if c.is_ascii_uppercase() => 9.4,
        c if c.is_ascii_digit() => 8.4,
        c if c.is_ascii() => 8.2,
        _ => 13.0,
    }).sum()
}

fn meta_width(s: &str) -> f32 { base_width(s) * 6.0 / 7.0 }

/// The longest `prefix…` of `text` that `fits`, keeping at least `min` characters; `text` itself if it
/// fits, `None` if not even the shortest does.
fn shorten(text: &str, min: usize, fits: impl Fn(&str) -> bool) -> Option<String> {
    if fits(text) { return Some(text.to_owned()); }
    let chars: Vec<char> = text.chars().collect();
    (min..chars.len().saturating_sub(1)).rev()
        .map(|k| format!("{}…", chars[..k].iter().collect::<String>()))
        .find(|v| fits(v))
}

/// What the location line has to show, with the widths of its fixed parts.
/// The checkout the composer's location line shows: a directory of the selected project.
pub(crate) struct LineCheckout {
    /// Its worktree as Source Control names one, `None` for the project's own.
    pub(crate) worktree: Option<String>,
    /// The branch Core's worktree listing gives it, `None` outside a listed checkout.
    pub(crate) branch: Option<String>,
    /// Source Control describes this checkout, so its status applies to the line.
    pub(crate) shown: bool,
}

pub(crate) fn line_checkout(s: &State, id: Option<&str>) -> Option<LineCheckout> {
    let project = s.project.as_ref().and_then(|p| s.model.projects.get(p))?;
    let session = id.and_then(|id| s.model.sessions.get(id));
    if session.is_some_and(|x| x.kind == "manager" || x.project_id != project.id) { return None; }
    let trim = |path: &str| path.trim_end_matches('/').to_owned();
    let dir = trim(session.map(|x| x.directory.as_str()).filter(|d| !d.is_empty()).unwrap_or(&project.path));
    let trees = s.worktrees.get(&project.id).map(Vec::as_slice).unwrap_or_default();
    let tree_of = |path: &str| trees.iter()
        .filter(|t| path == trim(&t.path) || path.starts_with(&format!("{}/", trim(&t.path))))
        .max_by_key(|t| t.path.len());
    let tree = tree_of(&dir);
    let root = trim(&project.path);
    let scm_dir = s.scm.worktree.as_deref().map_or_else(|| root.clone(), trim);
    let shown = s.scm.project == s.project && match tree {
        Some(tree) => tree_of(&scm_dir).is_some_and(|other| other.path == tree.path),
        None => trees.is_empty() && dir == scm_dir,
    };
    let own = match tree {
        Some(tree) => tree_of(&root).is_some_and(|other| other.path == tree.path),
        None => dir == root,
    };
    Some(LineCheckout {
        worktree: (!own).then(|| tree.map_or_else(|| dir.clone(), |t| t.path.clone())),
        branch: tree.map(|t| t.branch.clone().unwrap_or_else(|| if t.main { "detached".into() } else { trim(&t.path).rsplit('/').next().unwrap_or("worktree").to_owned() })),
        shown,
    })
}

/// The location line's branch button: the branch picker for the checkout that line shows. Source Control
/// is pointed at it first when it describes another one, and the picker opens once that has loaded.
pub(crate) fn switch_line_branch(s: &mut State, tx: &mut Tx) {
    let Some(line) = line_checkout(s, s.model.selected()) else { return };
    if line.shown {
        crate::commands::run(s, "git.switch", tx);
        return;
    }
    if s.scm.project != s.project { crate::scm::load(s); }
    crate::scm::select_worktree(s, line.worktree);
    s.scm.branches.clear();
    s.scm.line_switch = true;
}

struct FooterItems {
    head: String,
    name: String,
    branch: Option<String>,
    detached: bool,
    worktree: bool,
    chips: f32,
    timer: [String; 2],
}

struct FooterFit {
    head: String,
    name: String,
    branch: Option<String>,
    chips: crate::resources_ui::Chips,
    timer: String,
    left_w: f32,
    chips_w: f32,
    right_w: f32,
}

/// Items give way whole or shortened to a readable length, never to a fragment, in this order: the path
/// down to its last folder, the branch down to 8 characters, the branch. The last folder, the worktree icon and a running timer always stay.
fn fit_footer(room: f32, items: &FooterItems) -> FooterFit {
    use crate::resources_ui::Chips;
    let mut fit = FooterFit {
        head: items.head.clone(), name: items.name.clone(), branch: items.branch.clone(),
        chips: Chips::Full, timer: items.timer[0].clone(),
        left_w: 0.0, chips_w: 0.0, right_w: 0.0,
    };
    let fits = |fit: &mut FooterFit| {
        let branch_w = fit.branch.as_ref().map_or(0.0, |b| 6.0 + 16.0 + mono_width(b) + if items.detached { meta_width("detached") } else { 0.0 });
        fit.left_w = mono_width(&fit.head) + mono_width(&fit.name)
            + if items.worktree { 28.0 } else { 0.0 }
            + branch_w;
        fit.chips_w = match fit.chips { Chips::Full => items.chips, Chips::Hidden => 0.0 };
        fit.right_w = mono_width(&fit.timer);
        fit.left_w + fit.chips_w + fit.right_w <= room
    };
    if fits(&mut fit) { return fit; }
    let head: Vec<char> = items.head.chars().collect();
    for k in (8..head.len().saturating_sub(2)).rev() {
        fit.head = format!("{}…/", head[..k].iter().collect::<String>());
        if fits(&mut fit) { return fit; }
    }
    fit.head.clear();
    if fits(&mut fit) { return fit; }
    if let Some(branch) = &items.branch {
        let chars: Vec<char> = branch.chars().collect();
        for k in (8..chars.len().saturating_sub(1)).rev() {
            fit.branch = Some(format!("{}…", chars[..k].iter().collect::<String>()));
            if fits(&mut fit) { return fit; }
        }
        fit.branch = None;
        if fits(&mut fit) { return fit; }
    }
    fit.timer = items.timer[1].clone();
    if fits(&mut fit) { return fit; }
    for k in (9..items.name.chars().count()).rev() {
        fit.name = elide_end(&items.name, k);
        if fits(&mut fit) { return fit; }
    }
    // Narrower than the order above provides for: without the chips the folder gets what the timer leaves.
    fit.chips = Chips::Hidden;
    for k in (9..=items.name.chars().count()).rev() {
        fit.name = elide_end(&items.name, k);
        if fits(&mut fit) { return fit; }
    }
    fit
}

/// The reply footer without its empty fields (`0 tools`, `0i`, `0o`, `0r`, `0%c`, `0.0s`): a finished
/// turn says what it used, not how much it did not.
fn footer_shown(text: &str) -> String {
    text.split(" · ")
        .filter(|part| !matches!(*part, "0 tools" | "0i" | "0o" | "0r" | "0%c" | "0.0s" | "0s" | "~0.0s"))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// An assistant reply as NSH draws it: selectable Markdown whose fenced code blocks carry a
/// language label and a Copy button (NSH's `CodeFence`).
pub(crate) fn assistant_markdown(s: &State, scope: &str, body: &str, live: bool, dark: bool, k: &Kit, t: &Tokens, pictures: &crate::timeline_images::Pictures) -> El {
    let tables = crate::markdown_tables::tables(body);
    if tables.is_empty() { return assistant_markdown_segment(s, scope, 0, body, live, dark, k, t, pictures); }
    let mut result = col().w_full().selection_group(true);
    let mut at = 0;
    for table in tables {
        if at < table.range.start {
            result = result.child(assistant_markdown_segment(s, scope, at, &body[at..table.range.start], false, dark, k, t, pictures).selection_group(false));
        }
        let source = table.tsv;
        let feedback_key = format!("table:{scope}:{}", table.range.start);
        let copied = copy_confirmed(s, &feedback_key);
        let feedback_key_for_action = feedback_key.clone();
        let action = row().w_full().h(24.0).justify_end().child(
            el().key("table-copy").h(24.0).px(6.0).gap(4.0).center_y().radius(3.0).hover_fill(t.hover).group_opacity(if copied { 1.0 } else { 0.0 }, 1.0)
                .role("button").label(if copied { "Copied" } else { "Copy table" })
                .child(if copied { checkmark(t.muted) } else { glyph(&ic::COPY, 12.0, t.muted) })
                .child(text("Copy").font(META).color(t.secondary))
                .on_press(move |s: &mut State, tx: &mut Tx| copy_with_feedback(s, tx, feedback_key_for_action.clone(), source.clone())));
        result = result.child(col().w_full().mb(if body[table.range.end..].trim().is_empty() { 0.0 } else { 12.0 }).hover_group().child(action)
            .child(assistant_markdown_segment(s, scope, table.range.start, &body[table.range.clone()], live && table.range.end == body.len(), dark, k, t, pictures).selection_group(false)));
        at = table.range.end;
    }
    if at < body.len() {
        result = result.child(assistant_markdown_segment(s, scope, at, &body[at..], live, dark, k, t, pictures).selection_group(false));
    }
    result
}

fn assistant_markdown_segment(s: &State, scope: &str, offset: usize, body: &str, live: bool, dark: bool, k: &Kit, t: &Tokens, pictures: &crate::timeline_images::Pictures) -> El {
    let tt = *t;
    let pictures = pictures.clone();
    let code_index = std::cell::Cell::new(0usize);
    let phone = s.is_phone();
    let feedback = s.copy_feedback.clone();
    let scope = scope.to_owned();
    let link_help = crate::markdown_links::link_help_resolver(s);
    crate::theme::flat_diagrams(Markdown::new(body.to_owned()), dark)
        .style(prose(dark).clone())
        .selectable(true)
        .wrap_code(true)
        .wrap_anywhere(true)
        .streaming(live)
        .images(move |src| pictures.get(src).cloned())
        .on_link_tx(|s: &mut State, url, tx: &mut Tx| crate::markdown_links::open_link(s, tx, url))
        .on_link_secondary(|s: &mut State, url, p: rune::PointerPress, _: &mut Tx| crate::markdown_links::open_menu(s, url, (p.x, p.y)))
        .link_help(link_help)
        .link_style(crate::markdown_links::text_link_style(t.text))
        .code_link(t.text, crate::markdown_links::code_span_resolver(s))
        .code_frame(move |card, c| {
            let source = c.source.to_owned();
            let index = code_index.get();
            code_index.set(index + 1);
            let copy_id = format!("code:{scope}:{offset}:{index}");
            let copied = feedback.contains_key(&copy_id);
            let feedback_key = copy_id.clone();
            let focus_source = source.clone();
            let language = c.language.unwrap_or_default().to_owned();
            let card = card.focusable(true).on_focus_change(move |s: &mut State, on: bool, _: &mut Tx| {
                if on { s.row_focus = Some(crate::timeline_menu::Focus::code(focus_source.clone())); }
            });
            // One surface on desktop: the header sits inside the block it names.
            let (head_h, head_px, surface) = if phone { (24.0, 0.0, rune::Color::TRANSPARENT) } else { (28.0, 12.0, tt.panel) };
            let card = if phone { card } else { card.pt(6.0) };
            col().w_full().my(4.0).gap(if phone { 2.0 } else { 0.0 }).radius(6.0).fill(surface)
                .child(row().w_full().h(head_h).pl(head_px).pr(head_px / 2.0).gap(6.0).center_y()
                    .child(text(language).font(META).color(if phone { tt.muted } else { tt.secondary }).grow(1.0).truncate().shrink().min_w(0.0))
                    .child(el().key(format!("code-copy:{copy_id}")).h(24.0).px(6.0).gap(4.0).center_y().radius(3.0).hover_fill(tt.hover).focusable(true).press_on_return()
                        .role("button").label(if copied { "Copied" } else { "Copy code" })
                        .child(if copied { checkmark(tt.muted) } else { glyph(&ic::COPY, 12.0, tt.muted) })
                        .child(text("Copy").font(META).color(tt.secondary))
                        .on_press(move |s: &mut State, tx: &mut Tx| copy_with_feedback(s, tx, feedback_key.clone(), source.clone()))))
                .child(card)
        })
        .code_frame_key((dark, live, s.copy_feedback_seq, s.copy_feedback.len(), phone))
        .build(k)
        .w_full()
}

fn thought_row(s: &State, th: &Thought, t: &Tokens) -> El {
    let key = th.key.clone();
    // While it arrives a thought shows its last lines, or all of them once expanded.
    let full = s.is_open(&th.key, false);
    let open = full || th.running;
    let preview = th.text.trim().lines().next().unwrap_or_default().replace("**", "");
    let mut head = row().w_full().min_h(24.0).center_y().radius(3.0).hover_fill(t.hover).role("button")
        .label(format!("Thought, {}", if full { "collapse" } else { "expand" }))
        .child(row_icon(glyph(&ic::DIAMOND, 9.0, t.muted)))
        .child(text(if th.running { "Thinking" } else { "Thought" }).font(BASE).color(t.muted));
    if !open && !preview.is_empty() {
        head = head.child(text("·").font(BASE).color(t.muted).ml(6.0))
            .child(text(preview).font(BASE.italic()).color(t.muted).truncate().shrink().min_w(0.0).grow(1.0).ml(6.0));
    }
    let head = head.on_press(move |s: &mut State| s.toggle(&key));
    let mut c = col().w_full().child(head);
    if open {
        let line = 20.0;
        let tail = LIVE_TAIL as f32 * line;
        let measured = s.groups.height(&th.key).unwrap_or(0.0);
        let hidden = if full { 0 } else { ((measured - tail) / line).round().max(0.0) as usize };
        if hidden > 0 {
            let label = format!("… {hidden} earlier line{}", if hidden == 1 { "" } else { "s" });
            c = c.child(row().w_full().pl(18.0).child(earlier(label, &th.key, t)));
        }
        let measure = th.key.clone();
        let body = text(th.text.trim().to_owned()).key("thought-text").font(BASE.italic()).color(t.muted).wrap().selectable(true).w_full()
            .on_layout_tx(move |s: &mut State, [_, _, _, h], tx: &mut Tx| {
                if s.groups.height(&measure) == Some(h) { tx.live_only(); return; }
                s.groups.measured(&measure, h);
                // The count above the lines follows the wrapped height.
                s.ui_version += 1;
            });
        let mut shown = col().key("thought-lines").w_full();
        if !full { shown = shown.max_h(tail).justify_end().clip_soft(0.0); }
        c = c.child(col().w_full().pl(22.0).pr(16.0).py(4.0).child(shown.child(body)));
    }
    c
}

/// Members of a running group, and lines of a thought still arriving, that show until expanded.
const LIVE_TAIL: usize = 5;

/// The quiet `… N earlier` line above a clipped tail; pressing it expands `key`.
fn earlier(label: String, key: &str, t: &Tokens) -> El {
    let key = key.to_owned();
    row().key("earlier").h(20.0).px(4.0).center_y().radius(3.0).hover_fill(t.hover).role("button").label(format!("{label}, show all"))
        .child(text(label).font(META).color(t.muted))
        .on_press(move |s: &mut State| s.toggle(&key))
}

fn activity(s: &State, key: &str, items: &[Item], running: bool, waiting: bool, summary: &str, diff: Option<(usize, usize)>, denied: usize, failed: usize, window_w: f32, k: &Kit, t: &Tokens) -> El {
    // Expanded (`full`) shows every member; waiting always is, high detail is by default. A running
    // group that is not expanded keeps its last members in view instead of folding, except at low detail.
    let full = waiting || s.is_open(key, s.detail == "high");
    let open = full || (running && s.detail != "low");
    let k2 = key.to_owned();
    let animate = !s.system_reduced_motion.get() && !crate::activity::config_reduced_motion(s.config.as_ref());
    let mut head = row().key(format!("{key}:toggle")).w_full().min_h(28.0).center_y().radius(3.0).hover_fill(t.hover).role("button")
        .label(format!("{summary}, {}", if full { "collapse" } else { "expand" }))
        .child(row_icon(text(if full { "⏷" } else { "⏵" }).font(META).color(t.muted)));
    if running {
        head = head.child(working_label(summary, animate, t));
    } else {
        head = head.child(text(summary.to_owned()).font(BASE).color(t.secondary).truncate().shrink());
    }
    if let Some((add, del)) = diff {
        let mut counts = row().h(22.0).ml(8.0).gap(4.0).center_y()
            .child(text(format!("+{add}")).font(META).color(t.success))
            .child(text(format!("−{del}")).font(META).color(t.error));
        let mut patches = Vec::new();
        for item in items {
            if let Item::Tool(tool) = item
                && matches!(tool.name.as_str(), "edit" | "patch" | "write")
                && !matches!(tool.state, ToolState::Error | ToolState::Denied)
                && let Some(d) = tool.diff.clone().or_else(|| crate::diff::synthesized_diff(&tool.name, &tool.args))
            {
                patches.push(d);
            }
        }
        if !patches.is_empty() {
            let change_id = format!("changes:{key}");
            counts = counts.key(format!("{key}:changes")).radius(3.0).hover_fill(t.row_selected).cursor(rune::Cursor::Pointer)
                .role("button").label(format!("Open changes: {add} added, {del} removed"))
                .focusable(true).press_on_return()
                .on_press(move |s: &mut State, _: &mut Tx| {
                    let parts: Vec<&str> = patches.iter().map(String::as_str).collect();
                    let doc = crate::diff::merge_tool_diffs(&parts);
                    crate::diff_view::open_changes(s, &change_id, doc);
                });
        }
        head = head.child(counts);
    }
    if denied > 0 {
        head = head.child(text(format!(" · {denied} denied")).font(META).color(t.muted));
    }
    let head = head.on_press(move |s: &mut State| s.toggle(&k2));
    // Going between the last members and all of them changes the height like a new member does.
    let shape = s.groups.observe(key, open, items.len() * 2 + usize::from(running && full), animate);
    let mut c = col().w_full().px(16.0).py(4.0).instant_changes().child(head);
    if open || shape != crate::group_motion::Shape::Rest {
        let hidden = if running && !full { items.len().saturating_sub(LIVE_TAIL) } else { 0 };
        let measure = key.to_owned();
        let mut list = col().key("members").w_full().ml(7.0).pl(14.0).mt(2.0).border_sides([0.0, 0.0, 0.0, 1.0], t.border.alpha(0.5))
            .on_layout_tx(move |s: &mut State, [_, _, _, h], tx: &mut Tx| {
                s.groups.measured(&measure, h);
                tx.live_only();
            });
        if hidden > 0 { list = list.child(earlier(format!("… {hidden} earlier"), key, t)); }
        for item in &items[hidden..] {
            let el = match item {
                Item::Tool(tool) => tool_row(s, tool, window_w, k, t),
                Item::Thought(th) => thought_row(s, th, t),
            };
            list = list.child(el.key(item.key().to_owned()));
        }
        c = match shape {
            crate::group_motion::Shape::Rest => c.child(list),
            // The clipped box carries the eased height; the list keeps its natural size inside it.
            crate::group_motion::Shape::Height(h) => c.child(col().key("members-box").w_full().h(h.max(0.0)).clip_soft(0.0).child(list)),
        };
    }
    if failed > 0 && !open && shape == crate::group_motion::Shape::Rest {
        let mut list = col().key("failed-members").w_full().ml(7.0).pl(14.0).mt(2.0)
            .border_sides([0.0, 0.0, 0.0, 1.0], t.border.alpha(0.5));
        for item in items {
            if matches!(item, Item::Tool(tool) if tool.state == ToolState::Error) {
                let el = match item {
                    Item::Tool(tool) => tool_row(s, tool, window_w, k, t),
                    Item::Thought(_) => unreachable!(),
                };
                list = list.child(el.key(item.key().to_owned()));
            }
        }
        c = c.child(list);
    }
    if !open && shape == crate::group_motion::Shape::Rest {
        let media: Vec<crate::model::ImagePart> = items.iter()
            .filter_map(|item| match item { Item::Tool(tool) => Some(tool.media.iter().cloned()), Item::Thought(_) => None })
            .flatten()
            .collect();
        if !media.is_empty() {
            c = c.child(col().key("group-media").w_full().ml(7.0).pl(14.0).mt(2.0)
                .child(crate::timeline_images::thumbnails(s, &media, t)));
        }
    }
    c
}

fn verb_icon(name: &str) -> &'static Icon {
    match name {
        "read" => &ic::READ,
        "edit" | "patch" | "write" => &ic::EDIT,
        n if n.starts_with("bash") => &ic::SHELL,
        n if n.starts_with("web_") || n == "firecrawl" || n.starts_with("browser_") => &ic::WEB,
        "grep" | "glob" | "search" => &ic::SEARCH,
        "ask" => &ic::ASK,
        "session" | "fork" => &ic::SESSION,
        _ => &ic::CODE,
    }
}

/// The one fixed, centred mark slot every tool and thought row uses, so their labels start at one x.
fn row_icon(mark: El) -> El {
    el().w(16.0).mr(4.0).center().child(mark)
}

fn detail_lines(value: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = value.split('\n').collect();
    if lines.last() == Some(&"") { lines.pop(); }
    lines
}

fn read_numbered_line(line: &str) -> Option<(&str, &str)> {
    let (number, body) = line.split_once('\t')?;
    (!number.trim().is_empty() && number.trim().bytes().all(|b| b.is_ascii_digit())).then_some((number, body))
}

/// A running group's "Working" label, animated like the TUI's `theme::shimmer`: a dim word under
/// a soft bright copy that sweeps across it once every 1.5 s (12 frames × 125 ms), from
/// `secondary` up to `text.highlight`. Rune's text shimmer: the window slides one way and the
/// bright copy inside it slides back, so the highlight passes over the glyphs rather than the word.
/// The status line below the composer while a turn runs.
fn working_status(since: Option<f64>, speed: Option<f64>, now: f64) -> String {
    let mut parts = vec![since.map_or_else(|| "Working".to_owned(), |at| format!("Working {}", fmt::duration((now - at).max(0.0))))];
    if let Some(tps) = speed { parts.push(format!("{tps:.0} tok/s")); }
    parts.join(" · ")
}

fn working_label(word: &str, animate: bool, t: &Tokens) -> El {
    if !animate {
        return text(word.to_owned()).font(BASE).color(t.text).key("working-label");
    }
    // "Working" at BASE is 52 px; the window's own width sets the sweep, so a near match is enough.
    let width = 54.0;
    let spec = |from: f32, to: f32| rune::LoopSpec::slide(1.5, [from, 0.0], [to, 0.0]).easing(Easing::LINEAR);
    row().key("working-label").clip_soft(0.0).center_y()
        .child(text(word.to_owned()).font(BASE).color(t.secondary))
        .child(el().key("working-shimmer").absolute(0.0, 0.0).w(width).h(20.0)
            .clip_fade(12.0, 0.0, 12.0, 0.0).looping(spec(-1.0, 1.0))
            .child(el().key("working-shimmer-lit").absolute(0.0, 0.0).w(width).h(20.0)
                .looping(spec(1.0, -1.0))
                .child(text(word.to_owned()).font(BASE).color(t.highlight).absolute(0.0, 0.0))))
}

/// A tool header's summary with its `+N` count in the diff-add colour and `−N` in the diff-remove colour.
fn summary_view(summary: &str, t: &Tokens) -> El {
    let mut spans = Vec::new();
    let mut at = 0;
    for word in summary.split(' ') {
        let start = at;
        at += word.len() + 1;
        let count = |sign: &str| word.strip_prefix(sign).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let color = if count("+") { Some(t.success) } else if count("−") { Some(t.error) } else { None };
        if let Some(color) = color { spans.push(rune::Span::new(start, start + word.len()).color(color)); }
    }
    rune::rich(summary.to_owned(), spans).font(META).color(t.secondary)
}

#[cfg(test)]
#[test]
fn read_preview_recognizes_only_numbered_file_lines() {
    assert_eq!(read_numbered_line("     12\t  text"), Some(("     12", "  text")));
    assert_eq!(read_numbered_line("[version abc123]"), None);
    assert_eq!(read_numbered_line("directory\tentry"), None);
}

/// The code from a bash result's `[exit code N]` status line (after an optional cwd line).
fn bash_exit(output: &str) -> Option<i32> {
    output.lines().take(2).find_map(|line| {
        line.strip_prefix("[exit code ").and_then(|rest| rest.strip_suffix(']')).and_then(|n| n.parse().ok())
    })
}

/// The one-line result summary NSH shows after a tool's argument: line counts, edit deltas, questions, media.
fn tool_summary(name: &str, args: &str, output: Option<&str>, diff: Option<&str>, state: ToolState, media: usize) -> String {
    if matches!(state, ToolState::Error | ToolState::Denied | ToolState::Waiting) { return String::new(); }
    let v: Value = serde_json::from_str(args).unwrap_or(Value::Null);
    let mut summary = match name {
        "edit" | "patch" => rows::diff_counts(name, args, diff).map(|(a, d)| format!("+{a} −{d}")).unwrap_or_default(),
        "write" => {
            let n = detail_lines(v.get("content").and_then(Value::as_str).unwrap_or_default()).len();
            if n > 0 { format!("+{n}") } else { String::new() }
        }
        "read" => output.map(|o| { let n = detail_lines(o).len(); format!("{n} line{}", if n == 1 { "" } else { "s" }) }).unwrap_or_default(),
        "ask" => if v.get("questions").and_then(Value::as_array).is_some_and(|q| !q.is_empty()) { "question".into() } else { String::new() },
        _ => String::new(),
    };
    if media > 0 {
        let m = format!("{media} image{}", if media == 1 { "" } else { "s" });
        summary = if summary.is_empty() { m } else { format!("{summary} · {m}") };
    }
    summary
}

/// Claude's own subagent nested in its calling tool's card (external worker), read-only (NSH's `sidechainLines`).
pub fn sidechain_lines(side: &Value) -> Vec<String> {
    let Some(entries) = side.get("entries").and_then(Value::as_array) else { return Vec::new() };
    let clip = |v: Option<&Value>, limit: usize| -> String {
        let line = v.and_then(Value::as_str).unwrap_or_default().split('\n').next().unwrap_or_default().trim();
        let chars: Vec<char> = line.chars().collect();
        if chars.len() > limit {
            format!("{}…", chars[..limit.saturating_sub(1)].iter().collect::<String>())
        } else {
            line.to_owned()
        }
    };
    let mut head = vec!["Claude subagent".to_owned()];
    let agent_type = clip(side.get("agent_type"), 60);
    if !agent_type.is_empty() { head.push(agent_type); }
    let desc = clip(side.get("description"), 60);
    if !desc.is_empty() { head.push(desc); }
    if side.get("finished").and_then(Value::as_bool) != Some(true) {
        head.push("not finished when the turn ended".to_owned());
    }
    let mut out = vec![format!("╭ {}", head.join(" · "))];
    for e in entries {
        match e.get("kind").and_then(Value::as_str).unwrap_or("") {
            "prompt" => out.push(format!("│ prompt: {}", clip(e.get("text"), 110))),
            "text" => out.push(format!("│ {}", clip(e.get("text"), 120))),
            "tool" => {
                let name = e.get("name").and_then(Value::as_str).unwrap_or("");
                out.push(format!("│ {name} {}", clip(e.get("input"), 100)));
            }
            "result" => {
                let err = if e.get("error").and_then(Value::as_bool) == Some(true) { "error: " } else { "" };
                out.push(format!("│ → {err}{}", clip(e.get("output"), 110)));
            }
            _ => {}
        }
    }
    if side.get("clipped").and_then(Value::as_bool) == Some(true) {
        out.push("│ … later entries were not recorded".to_owned());
    }
    out.push("╰ read-only; Nexus did not run these tools".to_owned());
    out
}

fn tool_row(s: &State, tool: &ToolItem, window_w: f32, k: &Kit, t: &Tokens) -> El {
    let open = s.open_tools.contains(&tool.key) != (s.detail == "high");
    let mark = match tool.state {
        ToolState::Running => Spinner::new().size(11.0).color(t.text).build(k),
        ToolState::Waiting => text("◆").font(BASE).color(t.accent),
        ToolState::Denied => text("✕").font(BASE).color(t.error),
        ToolState::Error => text("✕").font(BASE).color(t.muted),
        ToolState::Done => glyph(verb_icon(&tool.name), 12.0, t.muted),
    };
    let arg = rows::tool_arg(&tool.name, &tool.args);
    // A tool argument is a header preview: one line even when the source (an ask question,
    // a patch path) carries line breaks, so it can never grow the fixed-height header.
    let arg = arg.lines().next().unwrap_or_default().trim().to_owned();
    let arg_font = if tool.name == "ask" { BASE } else { ARG };
    let summary = tool_summary(&tool.name, &tool.args, tool.output.as_deref(), tool.diff.as_deref(), tool.state, tool.media.len());
    let edit_patch = if matches!(tool.name.as_str(), "edit" | "patch" | "write") && !matches!(tool.state, ToolState::Error | ToolState::Denied) {
        tool.diff.clone().or_else(|| crate::diff::synthesized_diff(&tool.name, &tool.args))
    } else {
        None
    };
    let key = tool.key.clone();
    let focus = crate::timeline_menu::Focus::tool(tool.args.clone(), tool.output.clone().unwrap_or_default()).with_tool_id(&tool.id);
    let mut menu = vec![crate::timeline_menu::Item::new("Copy tool input", crate::timeline_menu::Action::Copy(tool.args.clone()))];
    if let Some(out) = tool.output.as_deref().filter(|o| !o.is_empty()) {
        menu.push(crate::timeline_menu::Item::new("Copy tool output", crate::timeline_menu::Action::Copy(out.to_owned())));
    }
    menu.push(crate::timeline_menu::Item::new("Open in inspector", crate::timeline_menu::Action::OpenInspector(tool.id.clone())));
    let state_word = match tool.state {
        ToolState::Running => "running",
        ToolState::Waiting => "waiting",
        ToolState::Denied => "denied",
        ToolState::Error => "failed",
        ToolState::Done => "done",
    };
    let mut head = row().key(format!("{}:toggle", tool.key)).w_full().min_h(24.0).center_y().radius(3.0).hover_fill(t.hover).role("button")
        .label(format!("{} {state_word}", tool.name))
        .child(row_icon(mark))
        .child(text(rows::verb(&tool.name)).font(BASE).color(t.secondary));
    if !arg.is_empty() { head = head.child(el().w(8.0)).child(text(arg).font(arg_font).color(t.secondary).truncate_middle().shrink().min_w(0.0)); }
    if !summary.is_empty() { head = head.child(el().w(8.0)).child(summary_view(&summary, t)); }
    head = head.child(el().grow(1.0));
    if let Some(patch) = edit_patch {
        let (tid, name, args) = (tool.id.clone(), tool.name.clone(), tool.args.clone());
        let open_key = format!("{}:open-diff", tool.key);
        head = head.child(el().key(open_key).h(22.0).px(6.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Open diff")
            .child(text("Open diff").font(MONO).color(t.accent))
            .on_press(move |s: &mut State, _: &mut Tx| crate::diff_view::open_tool_diff(s, &tid, &name, &args, Some(&patch))));
    }
    let (raw_key, all_key) = (format!("{}:raw", tool.key), format!("{}:all", tool.key));
    let raw = s.toggled.contains(&raw_key);
    let small = |label: &str, on: bool, key: String| el().key(label.to_owned()).h(22.0).px(6.0).center().radius(3.0).hover_fill(t.hover).role("button").label(label.to_owned())
        .child(text(label.to_owned()).font(MONO).color(if on { t.accent } else { t.muted }))
        .on_press(move |s: &mut State| s.toggle(&key));
    if open { head = head.child(small("raw", raw, raw_key)); }
    let exit_code = (tool.name == "bash" && tool.state != ToolState::Error)
        .then(|| tool.output.as_deref().and_then(|o| bash_exit(o)).filter(|code| *code != 0))
        .flatten();
    let dur_text = matches!(tool.state, ToolState::Done | ToolState::Running)
        .then_some(tool.duration)
        .flatten()
        .map(fmt::duration);
    if let Some(code) = exit_code {
        head = head.child(text(format!("exit {code}")).font(MONO).color(t.error).pr(4.0));
        if tool.state != ToolState::Done || dur_text.is_some() {
            head = head.child(text("·").font(META).color(t.muted).pr(4.0));
        }
    }
    match tool.state {
        ToolState::Waiting => { head = head.child(text("waiting").font(MONO).color(t.accent).pr(8.0)); }
        ToolState::Denied => { head = head.child(text("denied").font(MONO).color(t.error).pr(8.0)); }
        ToolState::Error => { head = head.child(text("failed").font(MONO).color(t.muted).pr(8.0)); }
        ToolState::Done | ToolState::Running => if let Some(d) = dur_text {
            head = head.child(text(d).font(META).color(t.muted).pr(8.0));
        },
    }
    let head = head.on_press(move |s: &mut State| { if !s.open_tools.remove(&key) { s.open_tools.insert(key.clone()); } })
        .focusable(true)
        .on_focus_change(move |s: &mut State, on: bool, _: &mut Tx| if on { s.row_focus = Some(focus.clone()); })
        .on_secondary_press(move |s: &mut State, p: rune::PointerPress, _: &mut Tx| {
            crate::timeline_menu::open(s, menu.clone(), (p.x, p.y));
        })
        .on_key(|s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| crate::commands::dispatch_context_key(s, "tool", ev, tx));
    let mut c = col().w_full().child(head);
    if open {
        let mut detail = col().w_full().gap(6.0).pl(20.0).pr(16.0).pb(6.0);
        let link_ctx = crate::markdown_links::link_context(s);
        if raw {
            let body = serde_json::to_string_pretty(&serde_json::json!({"arguments": tool.args, "output": tool.output.as_deref().unwrap_or_default()})).unwrap_or_default();
            let shown = clip(&body, 40_000);
            let txt = text(shown.clone()).font(MONO).color(t.secondary).wrap().selectable(true);
            return c.child(detail.child(crate::markdown_links::attach_text_links(txt, &link_ctx, &shown, t.accent, crate::markdown_links::TextLinkLook::Plain)));
        }
        let is_edit = matches!(tool.name.as_str(), "edit" | "patch" | "write");
        if tool.name == "bash" || tool.name == "code" || tool.name == "fork" {
            let src = match tool.name.as_str() { "bash" => "command", "code" => "code", _ => "prompt" };
            let v: Value = serde_json::from_str(&tool.args).unwrap_or(Value::Null);
            let source_text = v.get(src).and_then(Value::as_str).unwrap_or_default();
            let lines = detail_lines(source_text);
            for (i, line) in lines.iter().take(2).enumerate() {
                let prefix = if i == 0 && tool.name == "bash" { "$ " } else { "  " };
                let more = if i + 1 == 2 && lines.len() > 2 { " …" } else { "" };
                detail = detail.child(text(format!("{prefix}{line}{more}")).font(MONO).color(t.text).wrap().selectable(true));
            }
        }
        if let Some(d) = tool.diff.as_deref() { detail = detail.child(crate::diff_view::inline_patch(s, &format!("{}:diff", tool.key), d, window_w, t)); }
        else if is_edit && let Some(d) = crate::diff::synthesized_diff(&tool.name, &tool.args) { detail = detail.child(crate::diff_view::inline_patch(s, &format!("{}:diff", tool.key), &d, window_w, t)); }
        if !tool.media.is_empty() { detail = detail.child(crate::timeline_images::thumbnails(s, &tool.media, t)); }
        if tool.name == "code" {
            if tool.output.as_deref().is_some_and(|o| !o.is_empty()) { detail = detail.child(text("Output hidden · raw to view").font(MONO).color(t.muted)); }
        } else if let Some(out) = tool.output.as_deref().filter(|o| !o.is_empty() && tool.diff.is_none() && !is_edit) {
            // Output keeps its last lines; the rest is one press away, as NSH's show-all.
            const TAIL: usize = 8;
            let lines: Vec<&str> = out.lines().collect();
            let all = s.toggled.contains(&all_key);
            let hidden = if all { 0 } else { lines.len().saturating_sub(TAIL) };
            if lines.len() > TAIL {
                let label = if all { "↑ showing all · show less".to_owned() } else { format!("↑ {hidden} earlier lines · show all") };
                detail = detail.child(small(&label, false, all_key));
            }
            let shown = lines[hidden..].join("\n");
            let shown = clip(&shown, 60_000);
            let color = if tool.state == ToolState::Error { t.error } else { t.secondary };
            if tool.name == "read" && tool.state != ToolState::Error {
                let mut output = col().w_full();
                for line in shown.split('\n') {
                    if let Some((number, body)) = read_numbered_line(line) {
                        let body = body.replace('\t', "    ");
                        let (pad, body) = crate::diff_view::hang_indent(&body, (window_w - 58.0).max(1.0));
                        let txt = text(body.to_owned()).font(MONO).color(color).wrap().selectable(true).grow(1.0).shrink().min_w(0.0).pl(pad);
                        output = output.child(row().w_full().items_start()
                            .child(text(number.to_owned()).font(MONO).color(color).w(58.0))
                            .child(crate::markdown_links::attach_text_links(txt, &link_ctx, body, t.accent, crate::markdown_links::TextLinkLook::Plain)));
                    } else {
                        output = output.child(text(line.to_owned()).font(MONO).color(color).wrap().selectable(true));
                    }
                }
                detail = detail.child(output);
            } else {
                let txt = text(shown.clone()).font(MONO).color(color).wrap().selectable(true);
                detail = detail.child(crate::markdown_links::attach_text_links(txt, &link_ctx, &shown, t.accent, crate::markdown_links::TextLinkLook::Plain));
            }
        }
        if let Some(side) = tool.sidechain.as_ref() {
            let lines = sidechain_lines(side);
            if !lines.is_empty() {
                detail = detail.child(text(lines.join("\n")).font(MONO).color(t.muted).wrap().selectable(true).key("sidechain"));
            }
        }
        if let Some(fid) = tool.fork_id.clone() {
            detail = detail.child(el().key(format!("open-fork:{}", tool.id)).h(24.0).px(6.0).center().radius(3.0).hover_fill(t.hover)
                .role("button").label("open fork")
                .child(text("open fork ↗").font(MONO).color(t.accent))
                .on_press(move |s: &mut State| app::open_session(s, fid.clone())));
        }
        c = c.child(detail);
    }
    c
}

pub const SPLIT_MIN_WIDTH: f32 = 1100.0;

#[cfg(test)]
mod diff_layout_tests {
    use super::*;


    #[test]
    fn wrapped_read_lines_hang_under_their_indent() {
        let app = rune::App::new(rune::AppSpec::new("Test", (500.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.open_tools.insert("read".into());
        let render = |s: &State, _: &mut rune::Cx<State>| {
            let out = format!("     1\t        ALPHA beta gamma {}", "delta ".repeat(40));
            let tool = ToolItem { key: "read".into(), id: "id".into(), name: "read".into(), args: "{}".into(), state: ToolState::Done,
                output: Some(out.clone()), diff: None, media: Vec::new(), sidechain: None, duration: None, fork_id: None, live: false };
            col().w(500.0).child(tool_row(s, &tool, 500.0, crate::theme::kit(false), crate::theme::tokens(false)))
        };
        let mut rt = rune::Runtime::new(state, render, (500.0, 600.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let elements = rt.elements();
        let body = elements.iter().find(|e| e.text.as_deref().is_some_and(|t| t.starts_with("ALPHA"))).unwrap();
        assert!(body.rect[3] > 40.0, "the long line wraps: {:?}", body.rect);
        assert!((body.inset[0] - 8.0 * crate::diff_view::mono_advance()).abs() < 0.5, "8 spaces of indent is padding: {:?}", body.inset);
    }

    #[test]
    fn pasted_text_modal_uses_prose_scrolls_and_is_large() {
        let (w, h) = (1800.0_f32, 1000.0_f32);
        let app = rune::App::new(rune::AppSpec::new("Test", (w, h), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        let long = (0..200).map(|i| format!("line {i} {}", "word ".repeat(30))).collect::<Vec<_>>().join("\n");
        state.text_detail = Some(crate::app::TextDetail { markdown: false, title: "Pasted text".into(), detail: long });
        let render = |s: &State, _: &mut rune::Cx<State>| {
            let mut layer = Vec::new();
            text_detail_dialog(s, crate::theme::kit(false), crate::theme::tokens(false), (1800.0, 1000.0), &mut layer);
            let reference = text("Please review it").key("ref-user-text").font(PROSE).color(crate::theme::tokens(false).text).wrap();
            rune::el().w_full().h_full().child(reference).children(layer)
        };
        let mut rt = rune::Runtime::new(state, render, (w, h), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let elements = rt.elements();
        let body = elements.iter().find(|e| e.key.as_deref() == Some("context-detail-text")).unwrap();
        let reference = elements.iter().find(|e| e.key.as_deref() == Some("ref-user-text")).unwrap();
        let (a, b) = (body.text_style.as_ref().unwrap(), reference.text_style.as_ref().unwrap());
        assert_eq!((&a.family, a.size, a.line_height), (&b.family, 16.0, b.line_height));
        assert_eq!(body.text_color, reference.text_color);
        let scroll = elements.iter().find(|e| e.key.as_deref() == Some("context-detail-scroll")).unwrap();
        assert!(body.rect[3] > scroll.rect[3], "content overflows the scroll area");
        let modal = elements.iter().find(|e| e.key.as_deref() == Some("text-detail-dialog")).expect("dialog");
        assert!(modal.rect[2] >= w * 0.85, "modal width {:?}", modal.rect);
        assert!(body.rect[0] >= modal.rect[0] + 15.5, "body inset {:?} in {:?}", body.rect, modal.rect);
        assert!(body.rect[2] <= 1400.5, "text column {:?}", body.rect);
    }

    #[test]
    fn inline_raw_toggle_keeps_the_tool_open() {
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.open_tools.insert("tool".into());
        let render = |s: &State, _: &mut rune::Cx<State>| {
            let tool = ToolItem { key: "tool".into(), id: "id".into(), name: "edit".into(), args: "{}".into(), state: ToolState::Done,
                output: None, diff: Some("@@ -1 +1 @@\n-old\n+new".into()), media: Vec::new(), sidechain: None, duration: None, fork_id: None, live: false };
            tool_row(s, &tool, 1200.0, crate::theme::kit(false), crate::theme::tokens(false))
        };
        let mut rt = rune::Runtime::new(state, render, (1200.0, 600.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.click("raw");
        rt.frame(0.1);
        rt.update(|s, _| {
            assert!(s.open_tools.contains("tool"));
            assert!(s.toggled.contains("tool:raw"));
        });
    }
}

#[cfg(test)]
mod completion_motion_tests {
    use super::*;

    #[derive(Default)]
    struct S { show: bool, rows: bool }

    fn runtime() -> rune::Runtime<S> {
        let render = |s: &S, _: &mut rune::Cx<S>| {
            let mut c = col().w(400.0).gap(10.0);
            if s.show {
                c = c.child(completion_popup(
                    col().key("popup").w_full().h(if s.rows { 60.0 } else { 120.0 }).fill(rune::Color::BLACK),
                    "popup-band", 10.0, false));
            }
            c.child(el().key("composer-card").w_full().h(80.0).fill(rune::Color::WHITE).paint_order(1))
        };
        rune::Runtime::new(S::default(), render, (400.0, 400.0), rune::Env::new(false, 1.0))
    }

    fn rect(rt: &rune::Runtime<S>, key: &str) -> [f32; 4] {
        rt.presented(key).unwrap_or_else(|| panic!("{key} missing")).0
    }

    #[test]
    fn it_appears_at_rest_without_a_slide() {
        let mut rt = runtime();
        rt.frame(0.0);
        rt.update(|s, tx| { s.show = true; tx.animated(); });
        rt.frame(0.0);
        let band = rect(&rt, "popup-band");
        let popup = rect(&rt, "popup");
        assert!((popup[1] - band[1]).abs() < 0.5, "the list was animated instead of appearing at rest: {popup:?} vs {band:?}");
        rt.frame(0.4);
        let composer = rect(&rt, "composer-card");
        assert!(popup[1] + popup[3] <= composer[1] + 0.5, "the list overlaps the composer: {popup:?} vs {composer:?}");
    }

    #[test]
    fn filtering_swaps_the_list_instantaneously() {
        let mut rt = runtime();
        rt.frame(0.0);
        rt.update(|s, tx| { s.show = true; tx.animated(); });
        rt.frame(0.0);
        assert!((rect(&rt, "popup")[3] - 120.0).abs() < 0.5);
        rt.update(|s, tx| { s.rows = true; tx.animated(); });
        rt.frame(0.0);
        let popped = rect(&rt, "popup");
        assert!((popped[3] - 60.0).abs() < 0.5, "the filtered list animated its size: {popped:?}");
    }
}

// ------------------------------------------------------------------------------------- composer dock

/// Approvals, questions and the composer: everything the user answers, in one place at the bottom.
fn dock(s: &State, k: &Kit, t: &Tokens, dark: bool, layer: &mut Vec<El>) -> El {
    let m = &s.model;
    let id = m.selected().map(str::to_owned);
    let mut c = col().w_full().max_w(COLUMN).gap(10.0);
    if let Some(id) = &id {
        // The waiting keys preview over the cards, so a modified waiting chord works while the
        // free-text answer has the caret. Bare keys still stay with that field.
        let mut waiting = col().w_full().gap(10.0)
            .on_key_preview(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| crate::ask::key(s, ev, tx) || crate::commands::dispatch_waiting_key(s, ev, tx));
        let mut any = false;
        for a in m.approvals.values().filter(|a| &a.session_id == id) { waiting = waiting.child(approval_card(s, a, t)); any = true; }
        for q in m.questions.values().filter(|q| m.in_tree(&q.session_id, id)) { waiting = waiting.child(question_card(s, q, id, k, t)); any = true; }
        if any { c = c.child(waiting); }
    }
    if let Some(p) = crate::compose::pending_view(s, t) { c = c.child(p); }
    if id.as_deref().is_some_and(|id| m.is_archived_manager(id)) {
        return c.child(row().key("manager-note").w_full().h(m::HEIGHT_COMPACT).px(m::SPACE_3).center_y().label(crate::compose::ARCHIVED_MANAGER_NOTE)
            .child(text(crate::compose::ARCHIVED_MANAGER_NOTE).font(BASE).color(t.muted)));
    }
    if id.as_deref().is_some_and(|id| m.is_chat(id)) {
        return c.child(row().key("chat-note").w_full().h(m::HEIGHT_COMPACT).px(m::SPACE_3).center_y().label(crate::compose::WHATSAPP_CHAT_NOTE)
            .child(text(crate::compose::WHATSAPP_CHAT_NOTE).font(BASE).color(t.muted)));
    }
    // The question card stays above the ordinary composer, whose draft is isolated while answering.
    // Composer popups are out of flow: they hang off a zero-height anchor on the composer's top edge.
    let reduced = s.system_reduced_motion.get() || crate::activity::config_reduced_motion(s.config.as_ref());
    let mut anchor = col().key("composer-anchor").w_full().h(0.0);
    if let Some(p) = crate::pickers::picker_view(s, k, t) { anchor = anchor.child(completion_overlay(p, "picker", 10.0, reduced)); }
    if let Some(p) = crate::compose::mention_view(s, t) { anchor = anchor.child(completion_overlay(p, "mention-card", 10.0, true)); }
    if let Some(p) = crate::compose::slash_view(s, t) { anchor = anchor.child(completion_overlay(p, "slash", 10.0, true)); }
    let card = composer_in(s, id.as_deref(), t, dark, Some((k, layer))).key("composer-card").paint_order(1);
    let panel = crate::composer_usage::quick(s, id.as_deref(), t);
    let card = Popover::new("context-meter")
        .trigger(card).open(s.context_popover && s.context_popover_session == id).placement(Placement::TopEnd)
        .gutter(7.0).padding(12.0).width(336.0)
        .label("Context")
        .on_close(|s: &mut State| { s.context_popover = false; s.model.bump(); })
        // Rune ef4ab7b adds ~64 px to an anchored Popover surface with min/max width; workaround until upstream fixes it.
        .child(panel).build(k, layer);
    c = c.child(col().w_full().child(anchor).child(card));
    // The dock itself participates in its parent's layout, so snapping only the card is too late.
    col().w_full().items_center().px(32.0).pb(0.0).pt(8.0).instant_changes().child(c)
}

/// A completion popup's clipped band: it keeps the list's gap below it, so the mask edge sits on
/// the composer's top edge. Appearing, filtering and closing are instant: the list mounts and
/// unmounts at once, rows swap without transition, and nothing slides or animates (the Reduce Motion
/// path for every user). The composer paints over anything below the edge.
pub(crate) fn completion_popup(p: El, key: &str, gap: f32, _reduced: bool) -> El {
    let wrap = col().key(key).w_full().pb(gap).mb(-gap).clip_rounded(0.0)
        .instant_changes().transition(Transition::none());
    wrap.child(p.instant_changes().paint_order(-1).transition(Transition::none()))
}

/// [`completion_popup`] taken out of layout: pinned to the bottom of the zero-height anchor sitting on the
/// composer's top edge, so the band's clip edge is that top edge and the list's size cannot move anything.
pub(crate) fn completion_overlay(p: El, key: &str, gap: f32, reduced: bool) -> El {
    completion_popup(p, key, gap, reduced).mb(0.0).pin(Some(0.0), None, Some(0.0), Some(0.0))
}

fn automation_value(raw: &str) -> String {
    let value = raw.trim();
    if value.len() >= 2 {
        let first = value.as_bytes()[0];
        let last = value.as_bytes()[value.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return value[1..value.len() - 1].to_owned();
        }
    }
    value.to_owned()
}

struct AutomationApproval {
    summary: String,
    rows: Vec<(String, String)>,
    prompt: Option<String>,
}

fn automation_approval(args: &Value) -> AutomationApproval {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("").trim();
    let name = args.get("name").and_then(Value::as_str).unwrap_or("").trim();
    let mut chars = action.chars();
    let verb = match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    };
    let summary = match (verb.is_empty(), name.is_empty()) {
        (false, false) => format!("{verb} automation {name}"),
        (false, true) => format!("{verb} automation"),
        (true, false) => format!("Automation {name}"),
        (true, true) => "Automation".to_owned(),
    };
    let mut rows = Vec::new();
    let mut prompt = None;
    if let Some(content) = args.get("content").and_then(Value::as_str) {
        let normalized = content.replace("\r\n", "\n");
        let mut lines = normalized.lines();
        let has_frontmatter = lines.next().is_some_and(|l| l.trim() == "---");
        let mut fields = std::collections::BTreeMap::new();
        let mut body = Vec::new();
        if has_frontmatter {
            let mut closed = false;
            for line in lines {
                if !closed {
                    if line.trim() == "---" { closed = true; continue; }
                    if line.starts_with(' ') || line.starts_with('\t') { continue; }
                    let line = line.trim();
                    if line.is_empty() || line.starts_with('#') { continue; }
                    if let Some((key, value)) = line.split_once(':') {
                        let key = key.trim();
                        if matches!(key, "cron" | "every" | "agent" | "notify") {
                            fields.insert(key.to_owned(), automation_value(value));
                        }
                    }
                } else {
                    body.push(line);
                }
            }
            if !closed {
                fields.clear();
                body = normalized.lines().collect();
            }
        } else {
            body = normalized.lines().collect();
        }
        let field = |key: &str| fields.get(key).map(String::as_str).filter(|v| !v.is_empty());
        let mut schedule = Vec::new();
        if let Some(cron) = field("cron") { schedule.push(format!("cron {cron}")); }
        if let Some(every) = field("every") { schedule.push(format!("every {every}")); }
        if !schedule.is_empty() { rows.push(("Schedule".to_owned(), schedule.join(" · "))); }
        if let Some(agent) = field("agent") { rows.push(("Agent".to_owned(), agent.to_owned())); }
        if let Some(notify) = field("notify") { rows.push(("Notify".to_owned(), notify.to_owned())); }
        let prompt_text = body.join("\n").trim().to_owned();
        if !prompt_text.is_empty() { prompt = Some(prompt_text); }
    }
    AutomationApproval { summary, rows, prompt }
}

/// What an approval asks, as its card's title.
pub(crate) fn approval_title(a: &Approval) -> String {
    a.title.clone().unwrap_or_else(|| if a.args.get("command").is_some() { "Allow this command?".to_owned() } else { format!("Allow {}?", a.tool) })
}

/// Where an approval's session works: `Runs in ~/code/nexus on main`.
pub(crate) fn approval_place(s: &State, a: &Approval) -> Option<String> {
    let ses = s.model.sessions.get(&a.session_id).filter(|x| !x.directory.is_empty())?;
    let verb = if a.args.get("command").is_some() { "Runs in" } else { "In" };
    let branch = s.branch_of(&ses.project_id, &ses.directory).map_or(String::new(), |b| format!(" on {b}"));
    Some(format!("{verb} {}{branch}", fmt::home_path(&ses.directory, &s.home)))
}

/// How long Core says a session with an open request has waited.
pub(crate) fn request_waited(s: &State, session: &str) -> Option<String> {
    let since = s.model.sessions.get(s.model.root_of(session))?.need.as_ref().filter(|n| n.state == crate::model::NeedState::Waiting)?.since;
    (since > 0.0).then(|| format!("Waiting {}", fmt::rel_time(since, s.now)))
}

/// How a card's answers share its width: a fixed size beside the place, equal parts of a row, or one under the other.
#[derive(Clone, Copy, PartialEq)]
enum Answers { Beside, Row, Stack }

/// A card's answer button. All answers on a card are this one size; only the main one is filled.
fn answer_button(key: String, label: &'static str, command: &str, main: bool, answers: Answers, t: &Tokens) -> El {
    let keys = crate::commands::by_id(command).and_then(|c| c.key.as_deref()).map(crate::commands::key_label).unwrap_or_default();
    let (ink, edge) = if main { (t.on_contrast, t.contrast) } else { (t.text, t.border_strong) };
    let mut b = row().key(key).h(34.0).px(m::SPACE_2).gap(9.0).center().radius(m::RADIUS_CONTROL).border(1.0, edge).role("button").label(label)
        .focusable(true).press_on_return().focus_ring(2.0, 2.0, t.accent)
        .press_scale(0.97).press_motion(rune::tok::motion::INSTANT, rune::tok::motion::SNAP)
        .child(text(label).font(BASE_MED).color(ink));
    b = if answers == Answers::Row { b.help(format!("{label}  {keys}")) } else { b.child(text(keys).font(META).color(ink.alpha(0.7))) };
    b = if main { b.fill(t.contrast).hover_fill(t.contrast.mix(t.canvas, 0.12)) } else { b.hover_fill(t.hover) };
    match answers { Answers::Beside => b.w(ANSWER_W), Answers::Row => b.grow(1.0).flex_basis(0.0), Answers::Stack => b.w_full() }
}
const ANSWER_W: f32 = 176.0;

fn approval_card(s: &State, a: &Approval, t: &Tokens) -> El {
    let automation = (a.tool == "automation").then(|| {
        let args = match &a.args {
            Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
            other => other.clone(),
        };
        automation_approval(&args)
    });
    let (a1, a2, a3) = (a.clone(), a.clone(), a.clone());
    // The place beside the answers, or over them where the column is too narrow for both.
    let count = if a.grantable { 3.0 } else { 2.0 };
    let width = s.context_widths.get(COMPOSER_WIDTH).copied().unwrap_or(f32::MAX);
    let answers = if width >= count * (ANSWER_W + 8.0) + 200.0 { Answers::Beside } else if width >= count * 128.0 + 56.0 { Answers::Row } else { Answers::Stack };
    let mut buttons = (if answers == Answers::Stack { col() } else { row() }).key("answers").gap(8.0)
        .child(answer_button(format!("deny-{}", a.id), "Deny", "waiting.deny", false, answers, t)
            .on_press(move |s: &mut State| app::reply_approval(s, &a3, "deny", None)));
    if a.grantable {
        buttons = buttons.child(answer_button(format!("grant-{}", a.id), "For this session", "waiting.allow_session", false, answers, t)
            .on_press(move |s: &mut State| app::reply_approval(s, &a2, "allow", Some("session"))));
    }
    buttons = buttons.child(answer_button(format!("allow-{}", a.id), "Allow once", "waiting.allow_once", true, answers, t)
        .on_press(move |s: &mut State| app::reply_approval(s, &a1, "allow", None)));
    let mut head = row().w_full().gap(11.0).center_y().child(needs_mark(t, 9.0))
        .child(text(approval_title(a)).font(TextStyle::new(17.0, 700.0).lh(24.0)).color(t.text).wrap().grow(1.0).shrink().min_w(0.0));
    if let Some(waited) = request_waited(s, &a.session_id) { head = head.child(text(waited).font(META).color(t.muted).key("waited")); }
    let mut card = col().key(format!("approval-{}", a.id)).w_full().gap(14.0).px(19.0).py(17.0).radius(m::RADIUS_CARD).fill(t.panel)
        .border(1.0, t.border)
        .child(head);
    if let Some(r) = &a.reason { card = card.child(text(r.clone()).font(BASE).color(t.secondary).wrap()); }
    if let Some(auto) = automation {
        let mut info = col().w_full().gap(4.0)
            .child(text(auto.summary).font(BASE_MED).color(t.text).wrap().key("approval-automation-summary"));
        for (label, value) in auto.rows {
            info = info.child(row().w_full().gap(10.0).items_start()
                .child(el().w(64.0).shrink().child(text(label).font(BASE).color(t.secondary)))
                .child(text(value).font(BASE).color(t.text).wrap().selectable(true).grow(1.0).min_w(0.0)));
        }
        card = card.child(info);
        if let Some(prompt) = auto.prompt {
            card = card.child(col().w_full().px(12.0).py(10.0).radius(m::RADIUS_SMALL).fill(t.canvas)
                .child(text(prompt).font(BASE).color(t.text).wrap().selectable(true).key("approval-automation-prompt")));
        }
    } else {
        let detail = match a.args.get("command").and_then(Value::as_str) {
            Some(cmd) => cmd.to_owned(),
            None => clip(&serde_json::to_string_pretty(&a.args).unwrap_or_default(), 1500),
        };
        card = card.child(col().w_full().px(12.0).py(10.0).radius(m::RADIUS_SMALL).fill(t.canvas)
            .child(text(detail).font(MONO).color(t.text).wrap().selectable(true)));
    }
    let place = approval_place(s, a).map(|p| text(p).font(BASE).color(t.secondary).truncate().key("approval-place"));
    if answers != Answers::Beside { return card.children(place).child(buttons.w_full()); }
    let foot = row().w_full().gap(m::SPACE_3).center_y()
        .child(row().grow(1.0).shrink().min_w(0.0).children(place.map(|p| p.shrink().min_w(0.0))));
    card.child(foot.child(buttons))
}

fn question_card(s: &State, q: &Question, viewed: &str, k: &Kit, t: &Tokens) -> El {
    let look = crate::ask_ui::Look { body: BASE, med: BASE_MED, note: META, mono: MONO, row_h: 24.0, phone: false };
    crate::ask_ui::card(s, q, viewed, k, t, &look)
}

#[cfg(test)]
fn composer(s: &State, id: Option<&str>, t: &Tokens, dark: bool) -> El {
    composer_in(s, id, t, dark, None)
}

/// Mic, Send and Stop: one square, and one icon size in it.
const ACTION: f32 = 32.0;
const ACTION_ICON: f32 = 18.0;

/// The composer's and New ticket form's microphone button, with the same look and states.
#[allow(clippy::too_many_arguments)]
pub(crate) fn dictation_mic_button(s: &State, t: &Tokens, k: &Kit, key: &str, idle_label: &str, size: f32, icon_size: f32, disabled: bool) -> El {
    let recording = s.voice.recording.is_some() || crate::compose::dictation_listening(s);
    let requesting = matches!(s.voice.dictation, crate::voice::DictationPhase::Checking | crate::voice::DictationPhase::Requesting);
    let (mic_label, mic_color) = if recording {
        ("Stop dictation and insert", t.accent)
    } else if requesting {
        ("Requesting microphone access…", t.secondary)
    } else {
        (idle_label, t.secondary)
    };
    let mic_child = if crate::compose::dictation_mic_spinner(s) {
        Spinner::new().size(icon_size).color(mic_color).build(k).key("mic-spinner")
    } else {
        glyph(&ic::MIC, icon_size, mic_color).key("mic-glyph")
    };
    let button = keyed(el().key(key.to_owned()).size(size, size).radius(m::RADIUS_CONTROL).center().role("button").label(mic_label)
        .fill(if recording { t.live } else { rune::Color::TRANSPARENT }).hover_fill(if recording { t.live } else { t.hover })
        .press_scale(0.97).press_motion(rune::tok::motion::INSTANT, rune::tok::motion::SNAP)
        .child(mic_child)
        .on_press(|s: &mut State, tx: &mut Tx| { crate::commands::run(s, "voice.dictate", tx); }), s.is_phone());
    if disabled { button.disabled(true).opacity(0.45) } else { button }
}

fn composer_in(s: &State, id: Option<&str>, t: &Tokens, dark: bool, overlay: Option<(&Kit, &mut Vec<El>)>) -> El {
    let m = &s.model;
    let ses = id.and_then(|id| m.sessions.get(id));
    let busy = id.is_some_and(|id| m.busy(id));
    let empty = s.draft.text.trim().is_empty();
    let focused = s.draft.focused || s.answer_focused;
    let card_fill = if focused { t.card } else { t.composer_unfocused };
    let hint = crate::compose::placeholder(s, ses.is_some(), busy);
    // A dictation line replaces the placeholder rather than stacking on it: both are the input's
    // first line, so showing the placeholder under the overlay would print two texts in one slot.
    let field = crate::compose::dictation_field(s, t);
    let status = crate::compose::dictation_status(s, t);
    let hint = if empty && (crate::compose::dictation_listening(s) || field.is_some() || status.is_some()) { "" } else { hint.as_str() };
    let display_draft = crate::compose::dictation_display(s);
    let area = TextArea::new(&display_draft).plain().placeholder(hint).auto_grow(1, 9).stick_bottom(true).label("Message")
        .on_edit(|s: &mut State| &mut s.draft)
        .on_key_preview(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| crate::compose::key(s, ev, tx))
        .on_change(|s: &mut State, _| { s.slash_idx = 0; crate::compose::reconcile_images(s); crate::new_draft::sync(s); })
        .on_input_paste(crate::compose::on_paste)
        .build(composer_kit(dark)).key("composer").w_full().pr(12.0);

    // Agent · model (with its provider) · effort, then mic and send/stop.
    let (agent, model_ref, effort) = pickers::current(s);
    let content_inset = crate::compose::composer_text_inset(false);
    let picker_pad = crate::metrics::SPACE_1;
    // The column as last laid out; unmeasured draws everything. Below 300 px the carets and roomy insets go.
    let width = if s.is_phone() { f32::MAX } else { s.context_widths.get(COMPOSER_WIDTH).copied().unwrap_or(f32::MAX) };
    let tight = width < 300.0;
    let caret_w = if tight { 0.0 } else { crate::metrics::SPACE_1 + 9.0 };
    let pick = |kind: pickers::Kind, label: &str, body: El| {
        let opens = pickers::opens_menu(s, kind);
        let tip = match kind {
            pickers::Kind::Model | pickers::Kind::Effort => pickers::agent_file_name(s)
                .map(|name| format!("Set in {name}'s agent.md")),
            pickers::Kind::Agent => None,
        };
        let mut control = row().h(crate::metrics::HEIGHT_COMPACT).px(picker_pad).gap(crate::metrics::SPACE_1).center_y();
        if opens {
            control = control.radius(crate::metrics::RADIUS_CONTROL).role("button").label(label.to_owned())
                .fill(if s.picker.as_ref().is_some_and(|p| p.kind == kind && p.target == pickers::Target::Composer) { t.row_selected } else { rune::Color::TRANSPARENT })
                .hover_fill(t.hover).child(body)
                .on_press(move |s: &mut State, tx: &mut Tx| pickers::open(s, kind, tx));
            if !tight { control = control.child(text("⌄").font(META).color(t.muted)); }
        } else {
            control = control.label(tip.clone().unwrap_or_else(|| label.to_owned())).child(body);
        }
        if let Some(tip) = tip { control = control.help(tip); }
        // Only the model name gives way; the agent and effort are short words that stay whole.
        keyed(if kind == pickers::Kind::Model { control.shrink().min_w(0.0) } else { control }, s.is_phone())
    };
    let agent_name = pickers::agent_file_name(s).unwrap_or_else(|| rows::capitalise(&agent));
    let effort_name = if effort.is_empty() { "default".to_owned() } else { effort };
    let mut selectors = row().grow(1.0).shrink().min_w(0.0).center_y().gap(crate::metrics::SPACE_1)
        .child(pick(pickers::Kind::Agent, "Change agent",
            text(agent_name.clone()).font(BASE).color(agent_color(t, &agent))).key("agent"));
    let question_action = !s.is_phone() && crate::commands::question_locked(s);
    let labeled = !s.is_phone() && !crate::schedule::mode(s) && id.is_some() && !question_action
        && !id.is_some_and(|id| m.is_manager(id) && busy);
    let send_w = if question_action { base_width(crate::ask::composer_action(s)) * 1.07 + 24.0 }
        else if labeled && busy && crate::compose::has_send_content(s) {
            let pills = ["Interrupt", "Queue", "Steer"];
            pills.iter().map(|p| base_width(p) * 1.07 + 20.0).sum::<f32>() + 6.0 * (pills.len() - 1) as f32
        } else if crate::schedule::mode(s) { base_width("Schedule") * 1.07 + 24.0 }
        else { ACTION };
    let (pad_l, pad_r, gap) = if tight { (8.0, 10.0, 4.0) } else { (content_inset - picker_pad, content_inset, 10.0) };
    // What is left for the model control beside everything else on one row.
    let chrome = 2.0 * picker_pad + caret_w;
    let fixed = pad_l + pad_r + 2.0 * chrome + base_width(&agent_name) + base_width(&effort_name)
        + 2.0 * crate::metrics::SPACE_1 + ACTION + 2.0 * gap;
    let icon_w = chrome + 14.0;
    // Where even the icon leaves no room for the action, it takes a row of its own.
    let send_below = width - fixed - send_w < icon_w;
    let model_room = width - fixed - if send_below { 0.0 } else { send_w };
    // The mark says the provider; its name is in the control's hover, and a second account's stays beside the model.
    let mut model_label = "Change model".to_owned();
    let mut model_help = None;
    let model_body = if model_ref.is_empty() {
        text("Choose model").font(BASE).color(t.accent)
    } else {
        let provider = s.catalog.get(&model_ref).map(|c| c.provider.clone()).unwrap_or_else(|| model_ref.split('/').next().unwrap_or_default().to_owned());
        let mark = crate::accounts::base(s, &provider);
        let account = crate::accounts::extra_label(s, &provider);
        let provider = crate::accounts::provider_text(s, &provider);
        let name = s.plain_model_name(&model_ref);
        let suffixed = |v: &str| account.as_ref().map_or_else(|| v.to_owned(), |account| format!("{v} · {account}"));
        // The name whole, else shortened to no fewer than 8 characters, else the provider's mark alone.
        let bare = chrome + if provider.is_empty() { 0.0 } else { 20.0 };
        let shown = if tight { None } else { shorten(&name, 8, |v| bare + base_width(&suffixed(v)) <= model_room).map(|v| suffixed(&v)) };
        let whole = if provider.is_empty() { name.clone() } else { format!("{name} · {provider}") };
        let mut body = row().gap(6.0).center_y().shrink().min_w(0.0);
        if !provider.is_empty() || shown.is_none() {
            body = body.child(icon(crate::icons::provider_mark(&mark), 14.0).color(t.text).key("model-logo"));
        }
        if let Some(shown) = shown {
            body = body.child(text(shown).font(BASE).color(t.text).truncate().shrink().min_w(0.0).key("model-name"));
        } else {
            model_label = format!("Change model: {whole}");
        }
        model_help = Some(whole);
        body
    };
    let mut model_control = pick(pickers::Kind::Model, &model_label, model_body.key("model-body")).key("model");
    if let Some(help) = model_help.filter(|_| pickers::opens_menu(s, pickers::Kind::Model)) { model_control = model_control.help(help); }
    selectors = selectors
        .child(model_control)
        .child(pick(pickers::Kind::Effort, "Reasoning effort",
            text(effort_name.clone()).font(BASE).color(t.secondary)).key("effort"));
    // Keep the picker's hover padding without indenting its label past the draft text.
    let mut controls = row().w_full().pl(pad_l).pr(pad_r).min_h(32.0).center_y().gap(gap).child(selectors.key("selectors"));
    let usage = match id {
        Some(id) => s.context.get(id).filter(|c| c.0 > 0).map(|&(used, window)| (used, window, s.context_exact.get(id).copied().unwrap_or(true))),
        None => s.draft_ctx.answer.as_ref().and_then(|a| a.get("used").and_then(Value::as_u64)).filter(|used| *used > 0)
            .map(|used| (used, s.draft_ctx.answer.as_ref().and_then(|a| a.get("window").and_then(Value::as_u64)).unwrap_or(0), false)),
    };
    let mut usage_meter = None;
    if let Some((used, window, exact)) = usage {
        let label = crate::composer_usage::meter_label(used, window, exact);
        let mut meter = el().key("composer-meter").h(22.0).center_y().role("button").label(label.clone())
            .radius(3.0).hover_fill(t.hover)
            .child(text(label).font(META).color(t.muted).key("usage"));
        let meter_id = id.map(str::to_owned);
        meter = meter.on_press(move |s: &mut State| {
            s.context_popover = !s.context_popover || s.context_popover_session != meter_id;
            s.context_popover_session = meter_id.clone();
            s.model.bump();
        });
        usage_meter = Some(keyed(meter, s.is_phone()));
    }
    // Dictation: press to record, press again to stop and insert the transcript.
    let mic_kit = composer_kit(dark);
    controls = controls.child(dictation_mic_button(s, t, &mic_kit, "mic", "Dictate into composer", ACTION, ACTION_ICON, false));
    let quiet = rune::Color::TRANSPARENT;
    let strong = t.live;
    let send = if question_action {
        let label = crate::ask::composer_action(s);
        let can = crate::compose::can_send(s);
        keyed(el().key("send").h(30.0).px(12.0).radius(m::RADIUS_CONTROL).center().role("button").label(label), s.is_phone())
            .child(text(label).font(BASE_MED).color(if can { t.text } else { t.muted }))
            .disabled(!can).fill(if can { strong } else { quiet }).hover_fill(t.hover)
            .on_press(|s: &mut State, tx: &mut Tx| crate::compose::send(s, "send", tx))
    } else if labeled && busy && crate::compose::has_send_content(s) {
        // While the agent works there are three ways to send, so each says which it is. The keys
        // come from the manifest (tooltip); a press runs the same composer send.
        let can = crate::compose::can_send(s);
        let pill = |key: &'static str, label: &'static str, command: &'static str, mode: &'static str| {
            let tip = crate::commands::by_id(command).and_then(|c| c.key.as_deref().map(crate::commands::key_label))
                .map_or_else(|| label.to_owned(), |k| format!("{label} ({k})"));
            keyed(el().key(key).h(30.0).px(10.0).radius(m::RADIUS_CONTROL).center().role("button").label(label).help(tip), s.is_phone())
                .child(text(label).font(BASE_MED).color(if can { t.text } else { t.muted }))
                .disabled(!can).fill(if can { strong } else { quiet }).hover_fill(t.hover)
                .press_scale(0.97).press_motion(rune::tok::motion::INSTANT, rune::tok::motion::SNAP)
                .on_press(move |s: &mut State, tx: &mut Tx| crate::compose::send(s, mode, tx))
        };
        row().gap(6.0).center_y().key("send-actions")
            .child(pill("interrupt", "Interrupt", "composer.interrupt_send", "interrupt"))
            .child(pill("queue", "Queue", "composer.queue", "queue"))
            .child(pill("steer", "Steer", "composer.steer", "send"))
    } else if busy && !crate::compose::has_send_content(s) {
        keyed(el().key("stop").size(ACTION, ACTION).radius(m::RADIUS_CONTROL).center().role("button").label("Interrupt"), s.is_phone())
            .fill(strong).child(el().size(10.0, 10.0).radius(2.0).fill(t.text))
            .press_scale(0.97).press_motion(rune::tok::motion::INSTANT, rune::tok::motion::SNAP)
            .on_press(|s: &mut State| app::interrupt(s))
    } else {
        let scheduling = crate::schedule::mode(s);
        let can = crate::compose::can_send(s) && (!scheduling || crate::schedule::ready(s));
        let button = if scheduling {
            el().key("send").h(30.0).px(12.0).radius(m::RADIUS_CONTROL).center().role("button").label("Schedule")
                .child(text("Schedule").font(BASE_MED).color(if can { t.text } else { t.muted }))
        } else {
            el().key("send").size(ACTION, ACTION).radius(m::RADIUS_CONTROL).center().role("button").label("Send message")
                .child(glyph(&ic::ARROW_UP, ACTION_ICON, if can { t.text } else { t.secondary }))
        };
        keyed(button, s.is_phone()).disabled(!can).fill(if can { strong } else { quiet })
            .press_scale(0.97).press_motion(rune::tok::motion::INSTANT, rune::tok::motion::SNAP)
            .on_press(app::send_prompt)
    };
    let mut send_row = None;
    if send_below { send_row = Some(row().key("send-row").w_full().pr(pad_r).justify_end().child(send)); }
    else { controls = controls.child(send); }

    let mut card = col().key("composer-surface").w_full().pt(22.0).pb(10.0).corners(crate::compose::composer_corners(s)).fill(card_fill).border(1.0, if focused { t.border } else { rune::Color::TRANSPARENT });
    if !s.is_phone() {
        card = card.on_layout_tx(|s: &mut State, [_, _, w, _], tx: &mut Tx| {
            let old = s.context_widths.insert(COMPOSER_WIDTH.to_owned(), w);
            if old.is_some_and(|old| (old - w).abs() < 0.5) { tx.live_only(); } else { s.model.bump(); }
        });
    }
    let mut content = col().w_full().px(content_inset);
    if let Some(a) = crate::compose::attachments(s, t) { content = content.child(a.key("attachments")); }
    // Dictation lines are out of flow over the input's own first line, so turning dictation on or
    // off changes the words and their colour, never the text's position.
    let mut text_slot = col().w_full().child(area);
    if let Some(field) = field { text_slot = text_slot.child(field); }
    if let Some(status) = status { text_slot = text_slot.child(status); }
    if !s.is_phone() && offers_continue(s, id) {
        usage_meter = Some(keyed(el().key("continue").h(22.0).px(4.0).center_y().role("button").label("Continue")
            .radius(3.0).hover_fill(t.hover)
            .child(text("Continue").font(META).color(t.text))
            .on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "session.continue", tx)), false));
    }
    // The context meter sits right above the send control, on the draft's last line and ending at the
    // control's right edge. The draft wraps before it.
    let mut text_row = row().w_full().items_end().child(text_slot.grow(1.0).shrink().min_w(0.0));
    if let Some(meter) = usage_meter {
        text_row = text_row.child(row().key("usage-slot").min_w(30.0).h(24.0).justify_end().center_y().child(meter));
    }
    card = card.child(content.child(text_row)).child(el().h(10.0)).child(controls);
    if let Some(send_row) = send_row { card = card.child(send_row); }
    #[cfg(not(target_arch = "wasm32"))]
    { card = card.on_drop_files(|s: &mut State, files: &[std::path::PathBuf], _| crate::compose::drop_files(s, files)); }
    #[cfg(target_arch = "wasm32")]
    { card = card.on_drop_file_handles(|s: &mut State, files: &[rune::FileHandle], _| crate::compose::drop_handles(s, files)); }

    // The location line: folder and branch on the left, the running timer on the right.
    let project = s.project.as_ref().and_then(|p| m.projects.get(p));
    let dir = ses.map(|x| x.directory.clone()).filter(|d| !d.is_empty()).or_else(|| project.map(|p| p.path.clone())).unwrap_or_default();
    let manager = id.is_some_and(|id| m.is_manager(id));
    // General has no directory: the Manager's line stays empty.
    let mut place = if manager { String::new() } else { fmt::home_path(&dir, &s.home) };
    // The path gives way ahead of its last folder, which names the place.
    // The separator stays with the head, so a shortened head still reads as one path.
    let (head, name) = match place.trim_end_matches('/').rfind('/').filter(|at| *at > 0) {
        Some(at) => { let name = place.split_off(at + 1); (place, name) }
        None => (String::new(), std::mem::take(&mut place)),
    };
    // The running turn's start, else the last user message (NSH's WorkingRow).
    let mut timer = [String::new(), String::new()];
    if busy {
        let since = m.view.as_ref().and_then(|v| {
            v.turns.iter().rev().find(|x| x.status == "running").map(|x| x.started)
                .or_else(|| v.messages.iter().rev().find(|x| x.role == "user").map(|x| x.created))
        });
        let speed = m.view.as_ref().and_then(|v| m.streaming.get(&v.session_id)).and_then(|st| st.speed);
        // Short of room, the timer alone.
        let short = since.map_or_else(|| "Working".to_owned(), |at| fmt::duration((s.now - at).max(0.0)));
        timer = [working_status(since, speed, s.now), short];
    }
    let linked = app::linked_worktree(s);
    // Source Control's status names the branch only for the checkout this line shows.
    let checkout = (!manager).then(|| line_checkout(s, id)).flatten();
    let git = checkout.as_ref().filter(|c| c.shown).and_then(|_| s.scm.status.as_ref());
    let other = checkout.as_ref().filter(|c| !c.shown).and_then(|c| s.line_git.status_for(s.project.as_deref()?, &c.worktree));
    let ok = git.and_then(|r| r.as_ref().ok()).or(other);
    let branch = match (ok, git) {
        (Some(st), _) => Some(crate::scm::branch_label(st)),
        (None, Some(Err(_))) => None,
        _ => checkout.and_then(|c| c.branch),
    }
    // The main branch is the usual place and goes unsaid.
    .filter(|branch| !app::main_branch(branch));
    let line_gap = if tight { 4.0 } else { 8.0 };
    use crate::resources_ui::{Chips, chips_width};
    let items = FooterItems {
        head,
        name: elide_end(&name, 24),
        branch,
        detached: ok.is_some_and(|st| st.head.detached),
        worktree: linked,
        chips: chips_width(s, Chips::Full, tight),
        timer,
    };
    let room = width - content_inset - 21.0 - 2.0 * line_gap;
    let fit = fit_footer(room, &items);
    // Equal grown sides keep the chips on the row's middle; a side that needs more than half takes it.
    let half = (room - fit.chips_w) / 2.0;
    let mut status = row().shrink().center_y().justify_end().key("location-status");
    if fit.left_w <= half && fit.right_w <= half { status = status.grow(1.0); }
    if !fit.timer.is_empty() { status = status.child(text(fit.timer).font(MONO).color(t.secondary).truncate().shrink().min_w(0.0).key("working")); }
    let part = |value: String| text(value).font(MONO).color(t.muted);
    let mut path = row().shrink().key("place");
    if !fit.head.is_empty() { path = path.child(part(fit.head).truncate().shrink().min_w(0.0).key("place-head")); }
    // Never truncated by layout (that would let it shrink to nothing); it is elided to fit above.
    path = path.min_w(mono_width(&fit.name)).child(part(fit.name).key("place-name"));
    let mut place_row = row().grow(1.0).shrink().min_w(0.0).gap(6.0).center_y().clip_rounded(0.0).key("place-row");
    if linked {
        place_row = place_row.child(keyed(el().key("place-worktree").size(22.0, 22.0).center().radius(3.0), s.is_phone()).focus_ring(2.0, -2.0, t.accent)
            .hover_fill(t.hover).role("button").label("Worktree details").help("Worktree details")
            .child(icon(&ic::WORKTREE, 15.0).color(t.secondary))
            .on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "session.worktree_info", tx)));
    }
    place_row = place_row.child(path);
    if let Some(shown) = fit.branch {
        place_row = place_row.child(row().shrink().min_w(0.0).child(crate::scm::line_branch_button(s, t, shown, items.branch.as_deref().unwrap_or_default(), items.detached)));
    }
    let indicators = match overlay {
        Some((k, layer)) => crate::resources_ui::indicators_with(s, k, t, layer, fit.chips, tight),
        None => crate::resources_ui::indicators(s, t, fit.chips, tight),
    };
    let line = row().w_full().h(22.0).pl(content_inset).pr(21.0).gap(line_gap).center_y()
        .child(place_row)
        .child(indicators)
        .child(status);
    let mut out = col().w_full();
    if id.is_none() { if let Some(strip) = crate::schedule::strip(s, &composer_kit(dark), t) { out = out.child(strip); } }
    out.child(card).child(el().h(5.0)).child(line).child(crate::activity::bar(s, id, &agent, t))
}

// ------------------------------------------------------------------------------- right sidebar

fn right_sidebar(s: &State, t: &Tokens, window_w: f32) -> El {
    let mut tabs = row().w_full().gap(4.0).padding(4.0).radius(m::RADIUS_CARD).fill(t.panel);
    if let Some(sections) = crate::commands::manifest()["navigation"]["right_sidebar"]["section"].as_array() {
        for section in sections {
            let Some(id @ ("context" | "inspector")) = section["id"].as_str() else { continue; };
            let label = section["label"].as_str().unwrap_or(id);
            let inspector = id == "inspector";
            let selected = inspector == s.right_inspector;
            tabs = tabs.child(el().key(format!("details-tab-{id}")).grow(1.0).h(29.0).radius(5.0).center()
                .fill(if selected { t.row_selected } else { rune::Color::TRANSPARENT }).hover_fill(t.hover)
                .role("tab").label(label).focusable(true).focus_selected(selected)
                .child(text(label).font(META).color(if selected { t.text } else { t.secondary }))
                .on_press(move |s: &mut State| if inspector { s.right_inspector = true; app::set_details_open(s, true); } else { app::open_details(s) }));
        }
    }
    let content = if s.right_inspector { inspector_panel(s, t) } else { crate::composer_usage::details(s, t) };
    col().w(s.right_w).h_full().fill(t.sidebar).border_sides([0.0, 0.0, 0.0, 1.0], t.border)
        .child(col().padding(12.0).child(tabs))
        .child(col().key(format!("details-scroll-{}-{}", s.model.selected().unwrap_or("draft"), s.right_inspector))
            .w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
            .child(col().w_full().px(12.0).pb(12.0).child(content))
            .scroll_bar_styled(crate::theme::scroll_style(t)))
        .child(sidebar_handle(s, t, window_w, false))
}

/// The docked Inspector section: the selected session's model, token and timing stats, the current or last
/// request and its recent steps and tool calls, read from the same `/inspect` Timing page the modal shows.
/// A row opens the full inspector on that record.
fn inspector_panel(s: &State, t: &Tokens) -> El {
    let mut body = col().key("inspector-panel").w_full().gap(8.0);
    let Some(sid) = s.model.selected() else { return body.child(text("Open a session to inspect it.").font(BASE).color(t.muted).wrap()); };
    let ses = s.model.sessions.get(sid);
    let model = ses.map(|x| x.model.clone()).filter(|m| !m.is_empty()).unwrap_or_else(|| "Not reported".into());
    let data = s.inspector_panel.as_ref().filter(|(id, _)| id == sid).map(|(_, d)| d);
    let used = s.context.get(sid).map(|&(used, _)| used);
    let mut stats = col().w_full().gap(5.0).padding(10.0).radius(m::RADIUS_CARD).fill(t.panel).border(1.0, t.border)
        .child(crate::composer_usage::field("Model", model, t))
        .child(crate::composer_usage::field("Context", used.map_or_else(|| "Not reported".into(), fmt::count), t));
    if let Some(d) = data {
        let cache = &d["cache"];
        stats = stats.child(crate::composer_usage::field("Input tokens", cache["input"].as_u64().map_or_else(|| "Not reported".into(), fmt::count), t))
            .child(crate::composer_usage::field("Cache hit", cache["hit_percent"].as_f64().map_or_else(|| "Not reported".into(), |p| format!("{p:.0}%")), t));
        let lanes = d["lanes"].as_array().cloned().unwrap_or_default();
        let secs: f64 = lanes.iter().filter(|l| l["kind"] == "turn").map(|l| l["end"].as_f64().unwrap_or(0.0) - l["start"].as_f64().unwrap_or(0.0)).sum();
        stats = stats.child(crate::composer_usage::field("Turn time", fmt::duration(secs), t));
        body = body.child(stats);
        let requests: Vec<&Value> = lanes.iter().filter(|l| l["kind"] == "model").collect();
        let request = match requests.last() {
            Some(r) => format!("{} · {}", r["label"].as_str().unwrap_or("request"), r["summary"].as_str().unwrap_or("")),
            None => "No requests yet.".into(),
        };
        body = body.child(col().w_full().gap(3.0).child(text(if requests.iter().any(|r| r["running"] == true) { "Current request" } else { "Last request" }).font(META).color(t.secondary))
            .child(text(request).font(META).color(t.text).wrap()));
        body = body.child(text("Recent steps").font(META).color(t.secondary));
        let steps: Vec<&Value> = lanes.iter().filter(|l| matches!(l["kind"].as_str(), Some("tool" | "model"))).collect();
        if steps.is_empty() { body = body.child(text("No steps yet.").font(META).color(t.muted)); }
        for l in steps.iter().rev().take(12) {
            let (row_id, label) = (l["id"].as_str().unwrap_or_default().to_owned(), l["summary"].as_str().unwrap_or("step").to_owned());
            let (session, key) = (sid.to_owned(), format!("inspector-step-{row_id}"));
            body = body.child(row().key(key).w_full().min_h(28.0).px(8.0).py(4.0).radius(6.0).hover_fill(t.hover).role("button").label(format!("Open in inspector: {label}")).focusable(true)
                .child(text(label).font(META).color(t.text).wrap().grow(1.0).shrink().min_w(0.0))
                .on_press(move |s: &mut State, tx: &mut Tx| crate::inspector::open_at(s, session.clone(), row_id.clone(), tx)));
        }
    } else {
        body = body.child(stats).child(text("Loading…").font(META).color(t.muted));
    }
    body
}
/// The notifications drawer (`notifications.open`): toasts and alerts, newest first (NSH's list).
fn notifications(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    if !s.notifications_open { return; }
    let mut list = col().w_full().gap(2.0);
    if s.alerts.history.is_empty() {
        list = list.child(text("No notifications. Toasts and alerts are kept here, newest first.").font(BASE).color(t.muted).py(12.0).wrap().key("none"));
    }
    for n in &s.alerts.history {
        let id = n.id;
        list = list.child(row().key(format!("notification-{id}")).w_full().min_h(36.0).px(10.0).gap(10.0).items_start().py(6.0).radius(3.0)
            .hover_fill(t.hover).role("button").focusable(true).label(format!("{}: {}", n.level.word(), n.text))
            .child(text(n.level.glyph()).font(BASE).color(n.level.color(t)).pt(1.0))
            .child(text(if n.count > 1 { format!("{} ×{}", n.text, n.count) } else { n.text.clone() }).font(BASE).color(t.text).wrap().grow(1.0).shrink().min_w(0.0))
            .on_press(move |s: &mut State| { s.notifications_open = false; s.alerts.open(id); }));
    }
    let footer = row().w_full().px(16.0).py(10.0).justify_end()
        .child(el().h(26.0).px(10.0).center().radius(3.0).hover_fill(t.hover).role("button").label("Mark all read")
            .child(text("Mark all read").font(BASE).color(t.secondary))
            .on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "notifications.mark_all_read", tx)));
    rune_kit::Dialog::new("notifications", "Notifications").open(true).width(460.0).fit()
        .on_close(|s: &mut State| s.notifications_open = false)
        .child(col().w_full().px(12.0).max_h(420.0).scroll(ScrollSpec::default()).child(list))
        .footer(footer)
        .build(k, layer);
}

fn text_detail_dialog(s: &State, k: &Kit, t: &Tokens, window: (f32, f32), layer: &mut Vec<El>) {
    let Some(cd) = &s.text_detail else { return };
    let detail_copy = cd.detail.clone();
    let footer = row().w_full().gap(12.0).center_y()
        .child(text("esc close").font(META).color(t.muted).grow(1.0))
        .child(Button::new("Copy").variant(ButtonVariant::Ghost).control_size(ControlSize::Small)
            .on_press(move |_s: &mut State, tx: &mut Tx| tx.copy(detail_copy.clone())).build(k).key("context-detail-copy"))
        .child(Button::new("Close").variant(ButtonVariant::Ghost).control_size(ControlSize::Small)
            .on_press(|s: &mut State| s.text_detail = None).build(k).key("context-detail-close"));
    let (w, h) = window;
    let width = if cd.markdown { (w * 0.9).min(1400.0) } else { w * 0.9 }.min((w - 32.0).max(1.0));
    let body_h = (h * 0.85 - 120.0).max(120.0);
    // Pasted text reads like the message it came from; other details may be code or JSON, so they stay mono.
    let pasted = cd.title == "Pasted text";
    let body = if cd.markdown {
        crate::theme::flat_diagrams(rune_kit::Markdown::new(cd.detail.clone()), s.resolved_dark.get()).style(crate::theme::prose(s.resolved_dark.get()).clone()).selectable(true).wrap_code(true).wrap_anywhere(true).build(k).w_full().key("context-detail-markdown")
    } else if pasted {
        text(cd.detail.clone()).font(PROSE).color(t.text).wrap().selectable(true).max_w(1400.0).key("context-detail-text")
    } else {
        text(cd.detail.clone()).font(MONO).color(t.secondary).wrap().selectable(true).key("context-detail-text")
    };
    let dialog = rune_kit::Dialog::new("text-detail", cd.title.clone()).open(true).width(width);
    let dialog = if cd.markdown { dialog.height(h * 0.85) } else { dialog.fit() };
    dialog
        .on_close(|s: &mut State| s.text_detail = None)
        .child(col().w_full().px(12.0)
            .child(col().key("context-detail-scroll").w_full().max_h(body_h).scroll(ScrollSpec::default()).px(4.0).py(8.0)
                .child(body)
                .scroll_bar_styled(crate::theme::scroll_style(t).always_visible())))
        .footer(footer)
        .build(k, layer);
}

fn subagent_done_dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(sd) = &s.subagent_done else { return };
    let n = &sd.notice;
    let outcome = match n.state.as_str() {
        "failed" => "failed",
        "interrupted" => "interrupted",
        _ => "",
    };
    let mut header = col().w_full().gap(2.0);
    let mut top = row().w_full().gap(6.0).center_y()
        .child(text(rows::capitalise(&n.agent)).font(BASE_MED).color(agent_color(t, &n.agent)));
    if !n.title.is_empty() {
        top = top.child(text("·").font(META).color(t.muted))
            .child(text(n.title.clone()).font(BASE).color(t.secondary).truncate().shrink().min_w(0.0));
    }
    header = header.child(top);
    let mut meta_parts: Vec<String> = Vec::new();
    if !n.model.is_empty() { meta_parts.push(n.model.clone()); }
    if !n.duration.is_empty() { meta_parts.push(n.duration.clone()); }
    if !meta_parts.is_empty() || !outcome.is_empty() {
        let mut meta_row = row().w_full().gap(6.0).center_y();
        if !meta_parts.is_empty() {
            meta_row = meta_row.child(text(meta_parts.join(" · ")).font(META).color(t.muted));
        }
        if !outcome.is_empty() {
            if !meta_parts.is_empty() { meta_row = meta_row.child(text("·").font(META).color(t.muted)); }
            meta_row = meta_row.child(text(outcome).font(META).color(t.error));
        }
        header = header.child(meta_row);
    }
    let session_id = n.session_id.clone();
    let known = n.known;
    let mut open_btn = Button::new("Open session").variant(ButtonVariant::Contrast).control_size(ControlSize::Small);
    if known {
        open_btn = open_btn.on_press(move |s: &mut State| {
            s.subagent_done = None;
            app::open_session(s, session_id.clone());
        });
    } else {
        open_btn = open_btn.disabled(true);
    }
    let footer = row().w_full().gap(12.0).center_y()
        .child(text("esc close").font(META).color(t.muted).grow(1.0))
        .child(open_btn.build(k).key("subagent-open-session"));
    rune_kit::Dialog::new("subagent-done", "Subagent done").open(true).width(720.0).fit()
        .on_close(|s: &mut State| s.subagent_done = None)
        .child(col().w_full().gap(10.0)
            .child(header)
            .child(col().w_full().max_h(440.0).scroll(ScrollSpec::default()).px(4.0)
                .child(text(sd.text.clone()).font(MONO).color(t.secondary).wrap().selectable(true).key("subagent-done-exact"))
                .scroll_bar_styled(crate::theme::scroll_style(t))))
        .footer(footer)
        .build(k, layer);
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max { return s.to_owned(); }
    let cut: String = s.chars().take(max).collect();
    format!("{cut}… [{} more characters]", s.chars().count() - max)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_rail_order_puts_general_first_without_touching_projects() {
        let mut m = crate::model::Model::default();
        for (id, pos) in [("b", 1), ("a", 0)] {
            m.apply(&serde_json::json!({"type":"project.created", "data":{"id": id, "name": id, "position": pos}}));
        }
        let order = super::rail_order(&m);
        assert_eq!(order[0], super::GENERAL_RAIL);
        assert_eq!(&order[1..], m.ordered_projects().iter().map(|p| p.id.clone()).collect::<Vec<_>>().as_slice());
        assert!(m.ordered_projects().iter().all(|p| p.id != super::GENERAL_RAIL), "General is never stored in project order");
    }

    use super::*;
    use serde_json::json;

    const TABLE_REPLY: &str = "Before.\n\n| **Name** | Value |\n| --- | --- |\n| a\\|b | [link](https://example.com) |\n\nAfter.";

    fn table_runtime(live: bool) -> rune::Runtime<State> {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let state = State::new(app.handle());
        fn view(s: &State, body: &str, live: bool) -> El {
            let pictures = std::rc::Rc::new(std::collections::HashMap::new());
            col().w(600.0).child(assistant_markdown(s, "reply", body, live, false, crate::theme::kit(false), &crate::theme::tokens(false), &pictures).key("reply"))
        }
        let render: fn(&State, &mut rune::Cx<State>) -> El = if live {
            |s, _| view(s, "Before\n\n| Name | Value |\n| --- | --- |\n| partial |", true)
        } else { |s, _| view(s, TABLE_REPLY, false) };
        rune::Runtime::new(state, render, (800.0, 600.0), rune::Env::new(false, 1.0))
    }

    #[test]
    fn desktop_composer_aligns_agent_label_with_input_and_folder() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.model.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "path": "/tmp/nexus"}],
            "sessions": [{"id": "s", "project_id": "p", "title": "Example", "agent": "orchestrate", "directory": "/tmp/nexus"}],
        }));
        state.model.select(Some("s".into()));
        let mut rt = rune::Runtime::new(state, |s, _| composer(s, Some("s"), tokens(false), false), (800.0, 600.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let nodes = rt.elements();
        let x = |key| nodes.iter().find(|e| e.key.as_deref() == Some(key)).unwrap().rect[0];
        let agent_x = nodes.iter().find(|e| e.text.as_deref() == Some("Orchestrate")).unwrap().rect[0];
        assert_eq!(agent_x, x("composer"));
        assert_eq!(agent_x, x("place"));
    }

    #[test]
    fn usage_and_elapsed_changes_never_move_send_stop_mic_or_timer() {
        type Right = Vec<(&'static str, f32, f32)>;
        fn right_edges(width: f32, used: u64, window: u64, elapsed: f64, draft: &str) -> (Right, String) {
            let app = rune::App::new(rune::AppSpec::new("Test", (width, 600.0), || unreachable!(), |_, _| rune::el()));
            let mut state = State::new(app.handle());
            state.model.apply_snapshot(&json!({
                "watermark": {"generation": "g", "head": 1},
                "projects": [{"id": "p", "name": "nexus", "path": "/tmp/a/rather/long/project/folder/name"}],
                "sessions": [{"id": "s", "project_id": "p", "title": "T", "status": "busy", "agent": "build"}],
                "running": ["s"]
            }));
            state.model.select(Some("s".into()));
            state.model.apply_history("s", &json!({"messages": [], "turns": [{"id": "t", "status": "running", "started": 1000.0}]}));
            state.context.insert("s".into(), (used, window));
            state.now = 1000.0 + elapsed;
            state.draft = rune::TextEdit::new(draft);
            let mut rt = rune::Runtime::new(state, |s, _| composer(s, Some("s"), tokens(false), false), (width, 600.0), rune::Env::new(false, 1.0));
            rt.frame(0.0);
            let nodes = rt.elements();
            let find = |key: &str| nodes.iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect);
            let slot = find("usage-slot").expect("the usage slot");
            let usage = find("usage").expect("the usage readout");
            assert!(usage[0] >= slot[0] - 0.5 && usage[0] + usage[2] <= slot[0] + slot[2] + 0.5, "{used}/{window}: usage {usage:?} overflows {slot:?}");
            // The timer's left edge follows its own text; its right edge is what must hold.
            let right = ["send", "queue", "steer", "interrupt", "stop", "mic", "working"].into_iter()
                .filter_map(|key| find(key).map(|r| (key, r[0] + r[2], r[1]))).collect();
            let label = nodes.iter().find(|e| e.key.as_deref() == Some("usage")).and_then(|e| e.text.clone()).unwrap_or_default();
            (right, label)
        }
        for width in [560.0, 1000.0] {
            for draft in ["", "next"] {
                let (base, label) = right_edges(width, 9, 100, 59.0, draft);
                assert_eq!(label, "9%");
                let keys: Vec<&str> = base.iter().map(|r| r.0).collect();
                for key in [if draft.is_empty() { "stop" } else { "send" }, "mic", "working"] {
                    let key = if key == "send" { "steer" } else { key };
                    assert!(keys.contains(&key), "{key} missing: {keys:?}");
                }
                for (used, window, elapsed) in [(10, 100, 59.0), (100, 100, 59.0), (999_900, 0, 59.0), (9, 100, 60.0), (100, 100, 3600.0)] {
                    let (got, _) = right_edges(width, used, window, elapsed, draft);
                    assert_eq!(got, base, "{width} {draft:?} {used}/{window} at {elapsed}s moved the right edge");
                }
            }
        }
    }

    #[test]
    fn dictation_lines_never_move_the_input_text_line() {
        fn build() -> State {
            let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 800.0), || unreachable!(), |_, _| rune::el()));
            let mut state = State::new(app.handle());
            state.model.apply_snapshot(&json!({
                "watermark": {"generation": "g", "head": 1},
                "projects": [{"id": "p", "name": "nexus", "created": 1.0, "path": "/tmp/nexus"}],
                "sessions": [{"id": "s", "project_id": "p", "title": "T", "status": "idle", "model": "x/m", "agent": "build"}],
                "running": [], "approvals": [], "questions": []
            }));
            state.model.select(Some("s".into()));
            state.model.apply_history("s", &json!({"messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 1.0, "parts": [{"type": "text", "text": "go"}]},
                {"id": "a1", "seq": 2, "role": "assistant", "created": 2.0, "parts": [{"type": "text", "text": "reply"}]}
            ], "turns": []}));
            state.layout.focused_mut().tabs = vec![Tab::Session("s".into())];
            state.layout.focused_mut().active = Some(0);
            state
        }
        struct Frame {
            surface: [f32; 4],
            input: [f32; 4],
            place_y: f32,
            overlays: Vec<(String, [f32; 4])>,
            text: Option<[f32; 4]>,
        }
        fn frame(setup: &dyn Fn(&mut State), shown: Option<&str>) -> Frame {
            let mut state = build();
            setup(&mut state);
            let mut rt = rune::Runtime::new(state, view, (1200.0, 800.0), rune::Env::new(false, 1.0));
            rt.frame(0.0);
            let mut surface = None;
            let mut input = None;
            let mut place_y = None;
            let mut overlays = Vec::new();
            let mut text = None;
            for e in rt.elements() {
                match e.key.as_deref() {
                    Some("composer-surface") => surface = Some(e.rect),
                    Some("composer") => input = Some(e.rect),
                    Some("place-row") => place_y = Some(e.rect[1]),
                    Some(k) if k.starts_with("dictation-") => overlays.push((k.to_owned(), e.rect)),
                    _ => {}
                }
                if shown.is_some() && e.text.as_deref() == shown { text = Some(e.rect); }
            }
            Frame { surface: surface.expect("the composer card"), input: input.expect("the input"), place_y: place_y.expect("the place row"), overlays, text }
        }

        use crate::voice::DictationPhase;
        let idle = frame(&|_| {}, None);
        let cases: [(&str, &dyn Fn(&mut State), Option<&str>, Option<&str>); 8] = [
            ("checking", &|s| s.voice.dictation = DictationPhase::Checking, None, None),
            ("requesting", &|s| s.voice.dictation = DictationPhase::Requesting, None, None),
            ("consent", &|s| s.voice.dictation = DictationPhase::Consent, Some("dictation-consent"), None),
            ("listening", &|s| crate::compose::set_test_listening(s, true), Some("dictation-field"), None),
            ("partial transcript", &|s| {
                crate::compose::set_test_listening(s, true);
                crate::compose::set_test_preview(s, 0, "hello there");
            }, None, Some("hello there")),
            ("long partial transcript", &|s| {
                crate::compose::set_test_listening(s, true);
                crate::compose::set_test_preview(s, 0, "hello there this partial transcript is long enough to wrap onto a second line in the composer");
            }, None, Some("hello there this partial transcript is long enough to wrap onto a second line in the composer")),
            ("final transcript", &|s| s.draft = rune::TextEdit::new("hello from dictation"), None, Some("hello from dictation")),
            ("stopped", &|s| {
                crate::compose::set_test_listening(s, true);
                crate::compose::stop_dictation(s);
            }, None, None),
        ];
        for (label, setup, overlay, shown) in cases {
            let f = frame(setup, shown);
            assert_eq!(f.surface, idle.surface, "{label}: the composer card moved");
            assert_eq!(f.input, idle.input, "{label}: the input moved");
            assert_eq!(f.place_y, idle.place_y, "{label}: the place row moved");
            match overlay {
                Some(key) => {
                    assert_eq!(f.overlays.len(), 1, "{label}: one status line: {:?}", f.overlays);
                    let (got, rect) = &f.overlays[0];
                    assert_eq!(got, key, "{label}: the status line");
                    assert_eq!([rect[0], rect[1], rect[3]], [f.input[0], f.input[1], f.input[3]],
                        "{label}: the status line must sit on the input text line");
                }
                None => assert!(f.overlays.is_empty(), "{label}: unexpected status line: {:?}", f.overlays),
            }
            if let Some(shown) = shown {
                let rect = f.text.unwrap_or_else(|| panic!("{label}: no text {shown:?}"));
                assert_eq!([rect[0], rect[1]], [f.input[0], f.input[1]],
                    "{label}: the input text must stay on the input line");
            }
        }
    }

    thread_local! {
        static GROUP: std::cell::RefCell<(usize, usize)> = const { std::cell::RefCell::new((0, 0)) };
    }

    fn group_runtime() -> rune::Runtime<State> {
        let app = rune::App::new(rune::AppSpec::new("Test", (900.0, 400.0), || unreachable!(), |_, _| rune::el()));
        let state = State::new(app.handle());
        let render = |s: &State, _: &mut rune::Cx<State>| {
            let (total, done) = GROUP.with(|g| *g.borrow());
            let args: Vec<String> = (0..total).map(|i| format!(r#"{{"filePath":"/tmp/file{i}.rs"}}"#)).collect();
            let items: Vec<Item> = (0..total).map(|i| Item::Tool(ToolItem {
                key: format!("tool:{i}"), id: "x".into(), name: "read".into(), args: args[i].clone(),
                state: if i < done { ToolState::Done } else { ToolState::Running },
                output: (i < done).then(|| "a\nb\nc".to_owned()), diff: None, media: Vec::new(), sidechain: None,
                duration: None, fork_id: None, live: i >= done,
            })).collect();
            let t = crate::theme::tokens(false);
            let k = crate::theme::kit(false);
            let g = activity(s, "group", &items, done < total, false, "Working", None, 0, 0, 900.0, k, &t);
            let content = col().key("content").w_full().px(32.0)
                .child(el().key("above").w_full().h(300.0))
                .child(g.key("group-root"));
            col().w(900.0).h(400.0).child(col().key("scroller").w_full().grow(1.0).min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: true }).scroll_anchor().child(content))
        };
        rune::Runtime::new(state, render, (900.0, 400.0), rune::Env::new(false, 1.0))
    }

    fn frame_at(rt: &mut rune::Runtime<State>, clock: f64) -> (f32, f32) {
        rt.update(|s, tx| { crate::group_motion::step(s, clock, tx); });
        rt.frame(clock);
        let by = |k: &str| rt.elements().iter().find(|e| e.key.as_deref() == Some(k)).map(|e| e.rect).unwrap();
        (by("group-root")[1], by("group-root")[3])
    }

    /// Calls arriving and finishing in a running group, then the finished group closing, followed
    /// by the bottom-pinned scroller: no frame moves more than 30 pt.
    /// (Before the group animated, the finish collapsed 138 pt in one frame.)
    #[test]
    fn a_running_group_never_jumps_while_calls_arrive_and_finish() {
        let mut rt = group_runtime();
        rt.frame(0.0);
        let mut clock = 0.0;
        let mut last: Option<(f32, f32)> = None;
        let mut worst: f32 = 0.0;
        for (total, done) in [(1, 0), (2, 1), (3, 2), (4, 3), (5, 4), (6, 5), (7, 6), (8, 7), (8, 8)] {
            GROUP.with(|g| *g.borrow_mut() = (total, done));
            rt.update(|s, _| { s.ui_version += 1; });
            for _ in 0..12 {
                clock += 1.0 / 60.0;
                let now = frame_at(&mut rt, clock);
                if let Some(p) = last { let d = (now.0 - p.0).abs().max((now.1 - p.1).abs()); worst = worst.max(d); }
                last = Some(now);
            }
        }
        assert!(worst <= 30.0, "a frame moved the group by {worst} pt");
    }

    #[test]
    fn expanding_and_collapsing_ease_over_150_ms_and_reduced_motion_snaps() {
        let height_after = |rt: &mut rune::Runtime<State>, clock: &mut f64, frames: usize| {
            let mut out = Vec::new();
            for _ in 0..frames { *clock += 1.0 / 60.0; out.push(frame_at(rt, *clock).1); }
            out
        };
        let mut rt = group_runtime();
        GROUP.with(|g| *g.borrow_mut() = (4, 4));
        rt.update(|s, _| { s.ui_version += 1; });
        rt.frame(0.0);
        let mut clock = 0.0;
        height_after(&mut rt, &mut clock, 3);
        rt.click("group:toggle");
        let open = height_after(&mut rt, &mut clock, 14);
        assert!(open[0] < 56.0 && open[4] > 56.0 && open.windows(2).all(|w| w[1] >= w[0]), "eases open: {open:?}");
        assert_eq!(*open.last().unwrap(), 134.0);
        assert_eq!(open[10], 134.0, "settled within about 150 ms: {open:?}");
        rt.click("group:toggle");
        let shut = height_after(&mut rt, &mut clock, 14);
        assert!(shut.windows(2).all(|w| w[1] <= w[0]) && shut[3] > 36.0, "eases shut: {shut:?}");
        assert_eq!(*shut.last().unwrap(), 36.0);

        let mut rt = group_runtime();
        rt.state.system_reduced_motion.set(true);
        GROUP.with(|g| *g.borrow_mut() = (4, 4));
        rt.update(|s, _| { s.ui_version += 1; });
        rt.frame(0.0);
        let mut clock = 0.0;
        height_after(&mut rt, &mut clock, 3);
        rt.click("group:toggle");
        assert_eq!(height_after(&mut rt, &mut clock, 2), vec![134.0, 134.0], "reduced motion snaps open");
    }

    #[test]
    fn a_running_group_toggles_between_its_last_five_members_and_all_of_them() {
        let mut rt = group_runtime();
        GROUP.with(|g| *g.borrow_mut() = (8, 7));
        rt.update(|s, _| { s.ui_version += 1; });
        let mut clock = 0.0;
        let mut members = |rt: &mut rune::Runtime<State>| {
            for _ in 0..20 { clock += 1.0 / 60.0; frame_at(rt, clock); }
            (0..8).filter(|i| rt.elements().iter().any(|e| e.key.as_deref() == Some(format!("tool:{i}").as_str()))).count()
        };
        assert_eq!(members(&mut rt), 5);
        rt.click("group:toggle");
        assert_eq!(members(&mut rt), 8);
        rt.click("group:toggle");
        assert_eq!(members(&mut rt), 5, "a running group never folds to nothing");
        rt.click("earlier");
        assert_eq!(members(&mut rt), 8);
    }

    #[test]
    fn a_thought_still_arriving_shows_its_last_five_lines_until_expanded() {
        let app = rune::App::new(rune::AppSpec::new("Test", (900.0, 800.0), || unreachable!(), |_, _| rune::el()));
        let state = State::new(app.handle());
        let render = |s: &State, _: &mut rune::Cx<State>| {
            let lines: Vec<String> = (0..12).map(|i| format!("line {i}")).collect();
            let th = Thought { key: "th".into(), text: lines.join("\n"), running: true };
            col().w(900.0).h(800.0).child(thought_row(s, &th, &crate::theme::tokens(false)).key("thought"))
        };
        let mut rt = rune::Runtime::new(state, render, (900.0, 800.0), rune::Env::new(false, 1.0));
        let rect = |rt: &rune::Runtime<State>, key: &str| rt.elements().iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect);
        for i in 0..4 { rt.frame(f64::from(i) * 0.1); }
        let (lines, body) = (rect(&rt, "thought-lines").unwrap(), rect(&rt, "thought-text").unwrap());
        assert_eq!((lines[3], body[3]), (100.0, 240.0));
        assert_eq!(lines[1] + lines[3], body[1] + body[3], "the newest lines show");
        assert!(rect(&rt, "earlier").is_some());
        rt.click("earlier");
        for i in 4..8 { rt.frame(f64::from(i) * 0.1); }
        assert_eq!(rect(&rt, "thought-lines").unwrap()[3], 240.0);
        assert!(rect(&rt, "earlier").is_none());
    }

    #[test]
    fn live_dictation_focuses_the_composer() {
        let app = rune::App::new(rune::AppSpec::new("Test", (900.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let state = State::new(app.handle());
        let render = |s: &State, _: &mut rune::Cx<State>| col().w(900.0).h(600.0).child(composer(s, None, &crate::theme::tokens(false), false));
        let mut rt = rune::Runtime::new(state, render, (900.0, 600.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.update(|s, tx| {
            crate::compose::start_test_listening(s);
            crate::compose::poll_dictation_fx(s, 0.0, tx);
        });
        rt.frame(0.1);
        assert!(rt.state.draft.focused, "the composer receives focus when capture starts");
    }

    #[test]
    fn a_finished_dictation_draws_the_transcript_once_and_it_can_be_deleted() {
        let app = rune::App::new(rune::AppSpec::new("Test", (900.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        crate::compose::dictation_started(&mut state, 0);
        crate::compose::set_test_listening(&mut state, true);
        let render = |s: &State, _: &mut rune::Cx<State>| col().w(900.0).h(600.0).child(composer(s, None, &crate::theme::tokens(false), false));
        let mut rt = rune::Runtime::new(state, render, (900.0, 600.0), rune::Env::new(false, 1.0));
        let count = |rt: &rune::Runtime<State>| rt.elements().iter().filter(|e| e.text.as_deref().is_some_and(|t| t.contains("hello world"))).count();
        rt.update(|s, _| crate::compose::apply_test_partial(s, "hello world"));
        rt.frame(0.0);
        assert_eq!(count(&rt), 1, "the live preview is drawn once");
        rt.update(|s, tx| crate::compose::apply_test_final(s, "hello world", tx));
        rt.frame(0.1);
        assert_eq!(count(&rt), 1, "the committed transcript is drawn once, no preview over it");
        assert!(!rt.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("dictation-"))));
        rt.update(|_, tx| tx.focus("composer", true));
        rt.frame(0.2);
        rt.key(rune::KeyEvent { key: rune::Key::Command('a'), mods: rune::Mods { cmd: true, ..Default::default() } });
        rt.key(rune::KeyEvent { key: rune::Key::Backspace, mods: rune::Mods::default() });
        rt.frame(0.3);
        assert_eq!(count(&rt), 0, "nothing of the transcript remains drawn after select-all and delete");
        assert!(rt.state.draft.text.is_empty());
    }

    #[test]
    fn attachment_growth_lands_immediately() {
        let app = rune::App::new(rune::AppSpec::new("Test", (900.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let state = State::new(app.handle());
        let render = |s: &State, _: &mut rune::Cx<State>| {
            let mut layer = Vec::new();
            col().w(900.0).h(600.0).justify_end().child(dock(s, composer_kit(true), &crate::theme::tokens(true), true, &mut layer))
        };
        let mut rt = rune::Runtime::new(state, render, (900.0, 600.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        rt.update(|s, tx| {
            s.images.push(crate::compose::Image { id: "image".into(), name: "Image A".into(), data_url: String::new(), preview: None });
            tx.animated();
        });
        rt.frame(0.01);
        let rect = |rt: &rune::Runtime<State>| rt.elements().iter().find(|e| e.key.as_deref() == Some("composer-surface")).unwrap().rect;
        let early = rect(&rt);
        rt.frame(0.03);
        let later = rect(&rt);
        rt.frame(1.0);
        let settled = rect(&rt);
        assert_eq!(early, settled, "composer was not at its final size immediately");
        assert_eq!(later, settled, "composer moved after attachment");
    }

    #[test]
    fn dictation_status_does_not_change_the_composer_height() {
        fn height(phase: crate::voice::DictationPhase, listening: bool) -> f32 {
            let app = rune::App::new(rune::AppSpec::new("Test", (900.0, 600.0), || unreachable!(), |_, _| rune::el()));
            let mut state = State::new(app.handle());
            state.voice.dictation = phase;
            crate::compose::set_test_listening(&mut state, listening);
            let render = |s: &State, _: &mut rune::Cx<State>| {
                col().w(900.0).h(600.0).child(composer(s, None, &crate::theme::tokens(false), false))
            };
            let mut rt = rune::Runtime::new(state, render, (900.0, 600.0), rune::Env::new(false, 1.0));
            rt.frame(0.0);
            rt.elements().iter().find(|e| e.key.as_deref() == Some("composer-surface"))
                .map(|e| e.rect[3]).expect("the composer card")
        }
        use crate::voice::DictationPhase;
        let idle = height(DictationPhase::Idle, false);
        for phase in [DictationPhase::Checking, DictationPhase::Requesting, DictationPhase::Consent] {
            assert_eq!(height(phase, false), idle, "{phase:?} reflows the composer");
        }
        assert_eq!(height(DictationPhase::Idle, true), idle, "listening reflows the composer");
    }

    #[test]
    fn mic_shows_a_spinner_only_after_a_second_of_pending_access() {
        use crate::voice::DictationPhase;
        let app = rune::App::new(rune::AppSpec::new("Test", (900.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.draft = rune::TextEdit::new("typed draft");
        let render = |s: &State, _: &mut rune::Cx<State>| {
            col().w(900.0).h(600.0).child(composer(s, None, &crate::theme::tokens(false), false))
        };
        let mut rt = rune::Runtime::new(state, render, (900.0, 600.0), rune::Env::new(false, 1.0));
        let step = |rt: &mut rune::Runtime<State>, phase: DictationPhase, clock: f64| {
            rt.update(|s, tx| {
                s.voice.dictation = phase;
                s.frame_clock = clock;
                crate::compose::poll_dictation_fx(s, 0.0, tx);
            });
            rt.frame(0.01);
        };
        let has = |rt: &rune::Runtime<State>, key: &str| rt.elements().iter().any(|e| e.key.as_deref() == Some(key) && !e.exiting);
        let label = |rt: &rune::Runtime<State>| label_of(rt, "mic");
        step(&mut rt, DictationPhase::Checking, 0.0);
        assert!(has(&rt, "mic-glyph") && !has(&rt, "mic-spinner"), "under 1 s the mic stays the glyph");
        assert!(!has(&rt, "dictation-requesting"), "no requesting text in the composer");
        step(&mut rt, DictationPhase::Checking, 0.9);
        assert!(has(&rt, "mic-glyph") && !has(&rt, "mic-spinner"), "still the glyph at 0.9 s");
        step(&mut rt, DictationPhase::Checking, 1.0);
        assert!(has(&rt, "mic-spinner") && !has(&rt, "mic-glyph"), "the spinner appears at 1 s");
        assert_eq!(label(&rt).as_deref(), Some("Requesting microphone access…"));
        step(&mut rt, DictationPhase::Requesting, 1.2);
        assert!(has(&rt, "mic-spinner"), "the spinner stays through Requesting");
        step(&mut rt, DictationPhase::Idle, 1.3);
        assert!(has(&rt, "mic-glyph") && !has(&rt, "mic-spinner"), "leaving the pending phases restores the glyph");
        assert_eq!(label(&rt).as_deref(), Some("Dictate into composer"));
        assert!(rt.elements().iter().all(|e| e.key.as_deref() != Some("dictation-requesting")));
    }

    #[test]
    fn table_copy_writes_tsv() {
        let mut rt = table_runtime(false);
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        rt.frame(0.0);
        rt.click("table-copy");
        rt.frame(0.1);
        assert_eq!(clipboard.text().map(|v| v.to_string()).as_deref(), Some("Name\tValue\na|b\tlink"));
    }

    const TWO_CODE_REPLY: &str = "One:\n\n```sh\nls\n```\n\nTwo:\n\n```sh\nls\n```\n";

    fn two_code_runtime() -> rune::Runtime<State> {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let state = State::new(app.handle());
        rune::Runtime::new(state, |s: &State, _: &mut rune::Cx<State>| {
            let pictures = std::rc::Rc::new(std::collections::HashMap::new());
            col().w(600.0).child(assistant_markdown(s, "reply", TWO_CODE_REPLY, false, false, crate::theme::kit(false), &crate::theme::tokens(false), &pictures))
        }, (800.0, 600.0), rune::Env::new(false, 1.0))
    }

    fn label_of(rt: &rune::Runtime<State>, key: &str) -> Option<String> {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.label)
    }

    #[test]
    fn copy_confirmation_is_per_control_and_restores() {
        let mut rt = two_code_runtime();
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        rt.frame(0.0);
        rt.click("code-copy:code:reply:0:0");
        rt.frame(0.1);
        assert_eq!(label_of(&rt, "code-copy:code:reply:0:0").as_deref(), Some("Copied"));
        assert_eq!(label_of(&rt, "code-copy:code:reply:0:1").as_deref(), Some("Copy code"), "an identical block must not confirm");
        let seq = rt.state.copy_feedback.get("code:reply:0:0").copied().expect("confirmed");
        assert!(rt.update_if(|s, _| clear_copy_feedback(s, "code:reply:0:0", seq)));
        rt.frame(0.2);
        assert_eq!(label_of(&rt, "code-copy:code:reply:0:0").as_deref(), Some("Copy code"));
    }

    #[test]
    fn failed_copy_shows_no_confirmation() {
        let mut rt = two_code_runtime();
        let clipboard = rune::clipboard::memory();
        clipboard.fail_writes(Some("denied"));
        rt.use_clipboard(&clipboard);
        rt.frame(0.0);
        rt.click("code-copy:code:reply:0:0");
        rt.frame(0.1);
        assert!(rt.state.copy_feedback.is_empty());
        assert_eq!(label_of(&rt, "code-copy:code:reply:0:0").as_deref(), Some("Copy code"));
    }

    #[test]
    fn keyboard_activation_confirms_like_a_pointer_press() {
        let mut rt = two_code_runtime();
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        rt.frame(0.0);
        let focused = |rt: &rune::Runtime<State>| rt.elements().iter().any(|e| e.focused && e.key.as_deref() == Some("code-copy:code:reply:0:1"));
        for _ in 0..40 {
            if focused(&rt) { break; }
            rt.key(rune::KeyEvent { key: rune::Key::Tab, mods: rune::Mods::default() });
            rt.frame(0.05);
        }
        assert!(focused(&rt), "Tab reaches the second code block's Copy control");
        rt.key(rune::KeyEvent { key: rune::Key::Enter, mods: rune::Mods::default() });
        rt.frame(0.1);
        // The key is handled in the first frame; the clipboard result lands in the next.
        rt.frame(0.15);
        assert_eq!(label_of(&rt, "code-copy:code:reply:0:1").as_deref(), Some("Copied"));
        assert_eq!(label_of(&rt, "code-copy:code:reply:0:0").as_deref(), Some("Copy code"));
    }

    #[test]
    fn tab_reaches_go_the_header_buttons_and_the_context_meter() {
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.model.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "path": "/tmp/nexus"}],
            "sessions": [{"id": "s", "project_id": "p", "title": "A"}, {"id": "o", "project_id": "p", "title": "B"}],
            "questions": [{"id": "q", "session_id": "o", "questions": []}],
        }));
        state.model.select(Some("s".into()));
        state.context.insert("s".into(), (9, 100));
        state.conn = crate::model::Conn::Live;
        state.alerts.dismissed.insert("b-api_unreported".into());
        let mut rt = rune::Runtime::new(state, |s, _| {
            let (k, t, mut layer) = (crate::theme::kit(false), tokens(false), Vec::new());
            let strip = tab_strip(s, s.layout.focused().id, false, k, &t, &mut layer);
            col().w(1200.0).child(crate::alerts::banner_view(s, &t).unwrap_or_else(el)).child(strip)
                .child(composer(s, Some("s"), tokens(false), false))
        }, (1200.0, 600.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..20 {
            rt.key(rune::KeyEvent { key: rune::Key::Tab, mods: rune::Mods::default() });
            rt.frame(0.05);
            seen.extend(rt.elements().iter().filter(|e| e.focused).filter_map(|e| e.label.clone().or_else(|| e.key.clone())));
        }
        for name in ["New session", "Group menu", "9%"] {
            assert!(seen.iter().any(|k| k == name), "Tab never reaches {name}: {seen:?}");
        }
    }

    #[test]
    fn continue_replaces_the_meter_only_for_an_idle_cut_short_session() {
        let state = |session: Value, turn: &str| {
            let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 600.0), || unreachable!(), |_, _| rune::el()));
            let mut s = State::new(app.handle());
            let mut row = json!({"id": "s", "project_id": "p", "title": "A"});
            row.as_object_mut().unwrap().extend(session.as_object().unwrap().clone());
            s.model.apply_snapshot(&json!({"watermark": {"generation": "g", "head": 1},
                "projects": [{"id": "p", "name": "n", "path": "/tmp/n"}], "sessions": [row]}));
            s.model.select(Some("s".into()));
            s.model.apply_history("s", &json!({"messages": [], "turns": [{"id": "t", "status": turn}]}));
            s.context.insert("s".into(), (9, 100));
            s.conn = crate::model::Conn::Live;
            s
        };
        let offers = |s: &State| offers_continue(s, Some("s"));
        let event = |s: &mut State, ty: &str, data: Value| { s.model.apply(&json!({"type": ty, "session_id": "s", "data": data})); };
        for turn in ["interrupted", "failed"] { assert!(offers(&state(json!({}), turn)), "{turn}"); }
        assert!(!offers(&state(json!({}), "completed")));
        assert!(!offers_continue(&state(json!({}), "interrupted"), None), "a draft");
        assert!(!offers(&state(json!({"status": "busy"}), "interrupted")));
        assert!(!offers(&state(json!({"archived": true}), "interrupted")));
        assert!(!offers(&state(json!({"kind": "manager"}), "interrupted")));
        assert!(!offers(&state(json!({"worker": {"backend": "agy"}}), "interrupted")));
        for (ty, expected) in [("turn.recovered", true), ("session.error", true), ("turn_end", false)] {
            let mut s = state(json!({}), if expected { "completed" } else { "interrupted" });
            event(&mut s, ty, json!({}));
            assert_eq!(offers(&s), expected, "{ty}");
        }
        let mut s = state(json!({}), "completed");
        event(&mut s, "session.error", json!({}));
        event(&mut s, "step_start", json!({}));
        assert!(!offers(&s), "a turn that went on forgets its provider error");
        let mut s = state(json!({}), "interrupted");
        event(&mut s, "session.status", json!({"status": "busy"}));
        event(&mut s, "session.status", json!({"status": "idle"}));
        assert!(!offers(&s), "a newer run outweighs the stored turn");
        event(&mut s, "turn.summary", json!({"id": "u", "status": "failed", "start_seq": 2}));
        assert!(offers(&s), "the summary replaces the live evidence");

        for width in [600.0, 900.0, 1440.0] {
            let mut s = state(json!({}), "interrupted");
            s.draft = rune::TextEdit::new("keep");
            let mut rt = rune::Runtime::new(s, |s, _| col().w_full().child(composer(s, Some("s"), tokens(false), false)),
                (width, 600.0), rune::Env::new(false, 1.0));
            rt.frame(0.0);
            let button = rt.elements().into_iter().find(|e| e.label.as_deref() == Some("Continue")).expect("Continue");
            assert!(button.rect[0] >= 0.0 && button.rect[0] + button.rect[2] <= width, "{width}: {:?}", button.rect);
            assert!(!rt.elements().iter().any(|e| e.label.as_deref() == Some("9%")), "{width}: the meter gives way");
            let mut reached = false;
            for _ in 0..20 {
                rt.key(rune::KeyEvent { key: rune::Key::Tab, mods: rune::Mods::default() });
                rt.frame(0.05);
                reached |= rt.elements().iter().any(|e| e.focused && e.label.as_deref() == Some("Continue"));
            }
            assert!(reached, "{width}: Tab never reaches Continue");
        }
    }

    #[test]
    fn the_location_line_names_one_checkout_and_shows_only_its_counts() {
        let line = |directory: Option<&str>, scm_worktree: Option<&str>, head: Value, upstream: bool| {
            let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 600.0), || unreachable!(), |_, _| rune::el()));
            let mut s = State::new(app.handle());
            s.model.apply_snapshot(&json!({"watermark": {"generation": "g", "head": 1},
                "projects": [{"id": "p", "name": "n", "path": "/tmp/r"}],
                "sessions": [{"id": "s", "project_id": "p", "title": "A", "directory": directory.unwrap_or("/tmp/r")}]}));
            if directory.is_some() { s.model.select(Some("s".into())); }
            s.project = Some("p".into());
            s.worktrees.insert("p".into(), vec![
                crate::app::Worktree { path: "/tmp/r".into(), branch: head.as_str().map(|_| "main".into()), main: true },
                crate::app::Worktree { path: "/tmp/r/.wt/f".into(), branch: Some("feat".into()), main: false }]);
            s.scm.project = Some("p".into());
            s.scm.worktree = scm_worktree.map(str::to_owned);
            let branch = if scm_worktree.is_some() { "feat" } else { "main" };
            s.scm.status = Some(match head.as_str() {
                Some("detached") => Ok(crate::scm::parse_status(&json!({"head": {"sha": "0123456789", "detached": true}}))),
                Some(_) => Ok(crate::scm::parse_status(&json!({"head": {"branch": branch}, "upstream": upstream.then_some("origin/x"), "ahead": 2, "behind": 0}))),
                None => Err("not a git repository".into()),
            });
            let id = directory.map(|_| "s");
            let checkout = line_checkout(&s, id).expect("a checkout");
            let mut rt = rune::Runtime::new(s, if id.is_some() {
                |s: &State, _: &mut rune::Cx<State>| col().w_full().child(composer(s, Some("s"), tokens(false), false))
            } else {
                |s: &State, _: &mut rune::Cx<State>| col().w_full().child(composer(s, None, tokens(false), false))
            }, (1200.0, 600.0), rune::Env::new(false, 1.0));
            rt.frame(0.0);
            let nodes = rt.elements();
            let keys = ["place-worktree", "place-name", "branch-name", "git-sync", "git-publish"];
            let mut row: Vec<(f32, &str)> = keys.iter().flat_map(|k| nodes.iter().filter(|e| e.key.as_deref() == Some(*k)).map(|e| (e.rect[0], *k))).collect();
            row.sort_by(|a, b| a.0.total_cmp(&b.0));
            let label = nodes.iter().find(|e| e.key.as_deref() == Some("branch-name")).and_then(|e| e.label.clone());
            (checkout, row.into_iter().map(|x| x.1).collect::<Vec<_>>(), label)
        };
        let main = |label: &str| Some(format!("Switch branch: {label}"));
        let (checkout, row, label) = line(Some("/tmp/r"), None, json!("main"), true);
        assert_eq!((checkout.worktree, row, label), (None, vec!["place-name"], None), "the project's own checkout on main says neither");
        // A linked worktree while Source Control shows the main checkout: its branch, none of the other's data.
        let (checkout, row, label) = line(Some("/tmp/r/.wt/f"), None, json!("main"), true);
        assert!(!checkout.shown);
        assert_eq!(checkout.worktree.as_deref(), Some("/tmp/r/.wt/f"), "what a press selects");
        assert_eq!((row, label), (vec!["place-worktree", "place-name", "branch-name"], main("feat")));
        let (_, row, _) = line(Some("/tmp/r/.wt/f"), Some("/tmp/r/.wt/f"), json!("main"), true);
        assert_eq!(row, ["place-worktree", "place-name", "branch-name"]);
        // Source Control on a worktree, the session in the main checkout.
        let (checkout, row, _) = line(Some("/tmp/r"), Some("/tmp/r/.wt/f"), json!("main"), true);
        assert_eq!((checkout.shown, checkout.worktree, row), (false, None, vec!["place-name"]));
        let (_, row, _) = line(Some("/tmp/r"), None, json!("main"), false);
        assert_eq!(row, ["place-name"], "No upstream");
        let (_, _, label) = line(Some("/tmp/r"), None, json!("detached"), false);
        assert_eq!(label, main("0123456"));
        let (_, row, _) = line(Some("/tmp/r"), None, Value::Null, false);
        assert_eq!(row, ["place-name"], "not a repository");
        let (_, row, _) = line(None, None, json!("main"), true);
        assert_eq!(row, ["place-name"], "a draft");
    }

    const LONG_BRANCH: &str = "feature/a-sixty-character-branch-name-for-footer-overlap-xx";

    fn footer_runtime(width: f32, busy: bool) -> rune::Runtime<State> {
        footer_at(width, busy, true, LONG_BRANCH)
    }

    fn footer_at(width: f32, busy: bool, subagents: bool, branch: &str) -> rune::Runtime<State> {
        let app = rune::App::new(rune::AppSpec::new("Test", (width, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        let mut sessions = vec![json!({"id": "s", "project_id": "p", "title": "T", "status": if busy { "busy" } else { "idle" }, "agent": "build", "model": "x/a-rather-long-model-name-here"})];
        if subagents { sessions.push(json!({"id": "c", "project_id": "p", "parent_id": "s", "title": "child"})); }
        state.model.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "path": "/tmp/a/very/long/project/path/with/many/levels/the-last-folder"}],
            "sessions": sessions,
            "running": if busy { json!(["s"]) } else { json!([]) },
        }));
        state.model.select(Some("s".into()));
        if busy {
            state.model.apply_history("s", &json!({"messages": [], "turns": [{"id": "t", "status": "running", "started": 1000.0}]}));
            state.now = 1900.0;
        }
        state.context.insert("s".into(), (1_200_000, 0));
        state.conn = crate::model::Conn::Live;
        state.project = Some("p".into());
        state.scm.project = Some("p".into());
        state.scm.status = Some(Ok(crate::scm::Status { branch: branch.into(), head: crate::scm::Head { branch: Some(branch.into()), ..Default::default() }, ..Default::default() }));
        let mut rt = rune::Runtime::new(state, |s, cx: &mut rune::Cx<State>| composer(s, Some("s"), tokens(false), false).w(cx.window_size().0), (width, 600.0), rune::Env::new(false, 1.0));
        // The first layout measures the column; the next fits it.
        for at in [0.0, 1.0, 2.0, 3.0] { rt.frame(at); }
        rt
    }

    #[test]
    fn copy_feedback_redraws_the_memoized_timeline_when_it_shows_and_clears() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        let before = s.model.version;
        let seq = record_copy_result(&mut s, "code:reply:0:0".into(), true).unwrap();
        assert_ne!(s.model.version, before, "Copied never shows on a memoized row");
        let shown = s.model.version;
        assert!(clear_copy_feedback(&mut s, "code:reply:0:0", seq));
        assert_ne!(s.model.version, shown, "Copied never clears");
    }

    fn natural_width(value: &str, font: TextStyle) -> f32 {
        let mut rt = rune::Runtime::new((value.to_owned(), font), |x: &(String, TextStyle), _: &mut rune::Cx<(String, TextStyle)>| rune::row().w(2000.0).child(text(x.0.clone()).font(x.1).key("probe")), (2000.0, 100.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.elements().iter().find(|e| e.key.as_deref() == Some("probe")).unwrap().rect[2]
    }

    /// Composer columns of 1440, 900, 760 and 600 px windows with the sidebar open.
    const COLUMNS: [(u32, f32); 4] = [(1440, 945.0), (900, 524.0), (760, 384.0), (600, 223.0)];

    fn assert_apart(mut boxes: Vec<(String, [f32; 4])>, width: f32, case: &str) {
        boxes.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
        for pair in boxes.windows(2) {
            assert!(pair[0].1[0] + pair[0].1[2] <= pair[1].1[0] + 0.5, "{case}: {pair:?}");
        }
        for (_, r) in &boxes { assert!(r[0] >= -0.5 && r[0] + r[2] <= width + 0.5, "{case}: {boxes:?}"); }
    }

    #[test]
    fn a_shortened_folder_keeps_its_start_and_takes_the_room_the_timer_leaves() {
        let items = FooterItems { head: "/a/".into(), name: "repo-feature".into(), branch: None, detached: false,
            worktree: true, chips: 40.0, timer: ["5.3s".into(), "5.3s".into()] };
        let fixed = 28.0 + mono_width("5.3s");
        for (room, want) in [(fixed + mono_width("repo-feature"), "repo-feature"), (fixed + mono_width("repo-feat…"), "repo-feat…"), (100.0, "repo-fea…")] {
            assert_eq!(fit_footer(room, &items).name, want, "{room}");
        }
    }

    #[test]
    fn the_footer_gives_up_whole_items_and_never_draws_a_fragment() {
        for (window, width) in COLUMNS {
            for busy in [false, true] {
                for subagents in [false, true] {
                    let case = format!("{window} busy={busy} subagents={subagents}");
                    let rt = footer_at(width, busy, subagents, LONG_BRANCH);
                    let nodes = rt.elements();
                    let texts: Vec<(&str, String, [f32; 4])> = ["place-head", "place-name", "branch-name", "location-subagents-text", "working", "usage"].iter()
                        .filter_map(|key| {
                            let at = nodes.iter().position(|e| e.key.as_deref() == Some(*key))?;
                            // A control's text is its first text descendant.
                            let e = nodes[at..].iter().find(|e| e.text.is_some())?;
                            Some((*key, e.text.clone().unwrap(), e.rect))
                        }).collect();
                    let get = |key: &str| texts.iter().find(|x| x.0 == key).map(|x| x.1.as_str());
                    // The usage readout sits in the card, above the send control.
                    assert_apart(texts.iter().filter(|x| x.0 != "usage").map(|x| (x.0.to_owned(), x.2)).collect(), width, &case);
                    for (key, value, rect) in &texts {
                        let font = match *key { "usage" => META, _ => MONO };
                        assert!(rect[2] + 0.5 >= natural_width(value, font), "{case}: {key} {value:?} is cut: {rect:?}");
                        assert!(!value.contains("//"), "{case}: {value:?}");
                        if let Some((kept, _)) = value.split_once('…') {
                            assert!(kept.chars().count() >= 8 || (*key == "place-name" && value.chars().count() >= 9), "{case}: {value:?}");
                        }
                    }
                    let name = get("place-name").expect("the last folder");
                    assert!(name == "the-last-folder" || name.chars().count() >= 9, "{case}: {name}");
                    assert!(get("usage") == Some("1.2M tok"), "{case}");
                    assert_eq!(get("working").is_some_and(|w| w.contains("15m")), busy, "{case}: {:?}", get("working"));
                    if window == 1440 { assert!(name == "the-last-folder" && get("branch-name").is_some_and(|b| b.chars().count() > 50), "{case}"); }
                    if window > 600 {
                        assert_eq!(name, "the-last-folder", "{case}");
                        if subagents { assert!(get("location-subagents-text").is_some(), "{case}"); }
                    }
                    if window == 600 { assert_eq!(get("branch-name"), None, "{case}"); }
                }
            }
        }
        // Short of room for the word, the count stays.
        let rt = footer_at(223.0, false, true, LONG_BRANCH);
        assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some("0/1")), "the count keeps its number");
    }

    #[test]
    fn the_controls_row_never_overlaps_and_the_narrowest_one_shows_the_model_mark() {
        for (window, width) in COLUMNS {
            for (busy, draft) in [(false, ""), (false, "hello"), (true, ""), (true, "hello")] {
                let case = format!("{window} busy={busy} draft={draft:?}");
                let mut rt = footer_at(width, busy, true, LONG_BRANCH);
                rt.state.draft = rune::TextEdit::new(draft);
                rt.frame(0.1);
                let nodes = rt.elements();
                let boxes: Vec<(String, [f32; 4])> = ["agent", "model", "effort", "mic", "send", "stop", "interrupt", "queue", "steer"].iter()
                    .filter_map(|k| nodes.iter().find(|e| e.key.as_deref() == Some(*k)).map(|e| (k.to_string(), e.rect))).collect();
                assert!(boxes.len() >= 5, "{case}: {boxes:?}");
                // Actions that do not fit sit on a row of their own.
                let top = boxes[0].1[1] + boxes[0].1[3];
                let (first, second): (Vec<_>, Vec<_>) = boxes.into_iter().partition(|b| b.1[1] < top);
                assert_apart(first, width, &case);
                assert_apart(second, width, &case);
                let model = nodes.iter().find(|e| e.key.as_deref() == Some("model")).unwrap();
                if window == 600 {
                    assert!(!nodes.iter().any(|e| matches!(e.key.as_deref(), Some("model-name" | "provider"))), "{case}");
                    assert_eq!(model.label.as_deref(), Some("Change model: a-rather-long-model-name-here · x"), "{case}");
                } else if let Some(e) = nodes.iter().find(|e| e.key.as_deref() == Some("model-name")) {
                    let value = e.text.as_deref().unwrap();
                    assert!(value.trim_end_matches('…').chars().count() >= 8, "{case}: {value}");
                    assert!(e.rect[2] + 0.5 >= natural_width(value, BASE), "{case}: {value} is cut");
                }
            }
        }
    }


    #[test]
    fn the_folder_name_and_agent_survive_a_narrow_composer() {
        let rt = footer_runtime(590.0, false);
        let nodes = rt.elements();
        let find = |key: &str| nodes.iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("{key}"));
        let name = find("place-name");
        assert_eq!(name.text.as_deref(), Some("the-last-folder"));
        let place = find("place").rect;
        assert!(name.rect[2] > 85.0 && name.rect[0] + name.rect[2] <= place[0] + place[2] + 0.5, "{:?} in {place:?}", name.rect);
        // "Build" keeps the width it has with room to spare; the model name gives way.
        let agent = |rt: &rune::Runtime<State>| rt.elements().iter().find(|e| e.text.as_deref() == Some("Build")).unwrap().rect[2];
        let wide = agent(&footer_runtime(1200.0, false));
        assert_eq!(agent(&footer_runtime(420.0, false)), wide);
    }

    #[test]
    fn the_composer_controls_take_tab_in_order_and_never_a_mouse_press() {
        let labels = |draft: &str| {
            let mut rt = footer_runtime(900.0, false);
            rt.state.draft = rune::TextEdit::new(draft);
            rt.frame(0.05);
            let mut seen: Vec<String> = Vec::new();
            for _ in 0..12 {
                rt.key(rune::KeyEvent { key: rune::Key::Tab, mods: rune::Mods::default() });
                rt.frame(0.1);
                if let Some(label) = rt.elements().iter().find(|e| e.focused).and_then(|e| e.label.clone()) {
                    if !seen.contains(&label) { seen.push(label); }
                }
            }
            seen
        };
        let branch = format!("Switch branch: {LONG_BRANCH}");
        let order = |send: bool| {
            let mut want = vec!["Message", "1.2M tok", "Change agent", "Change model", "Reasoning effort", "Dictate into composer"];
            if send { want.push("Send message"); }
            want.extend([branch.as_str(), "0/1 subagent"]);
            want.iter().map(|x| x.to_string()).collect::<Vec<_>>()
        };
        let cycle = |mut seen: Vec<String>| {
            let at = seen.iter().position(|x| x == "Message").unwrap_or_else(|| panic!("{seen:?}"));
            seen.rotate_left(at);
            seen
        };
        assert_eq!(cycle(labels("hello")), order(true));
        assert_eq!(cycle(labels("")), order(false), "a disabled Send is skipped");

        let mut rt = footer_runtime(900.0, false);
        rt.state.draft = rune::TextEdit::new("hello");
        rt.frame(0.05);
        let focused = |rt: &rune::Runtime<State>| rt.elements().iter().find(|e| e.focused).and_then(|e| e.label.clone());
        let centre = |rt: &rune::Runtime<State>, label: &str| {
            let r = rt.elements().iter().find(|e| e.label.as_deref() == Some(label)).unwrap_or_else(|| panic!("{label}")).rect;
            (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0)
        };
        let (x, y) = centre(&rt, "Message");
        rt.pointer_down(x, y); rt.pointer_up(x, y); rt.frame(0.1);
        assert_eq!(focused(&rt).as_deref(), Some("Message"));
        for label in ["Dictate into composer", "0/1 subagent", "1.2M tok"] {
            let (x, y) = centre(&rt, label);
            rt.pointer_down(x, y); rt.pointer_up(x, y); rt.frame(0.2);
            assert_eq!(focused(&rt).as_deref(), Some("Message"), "a press on {label} took the draft's focus");
        }
        // Enter and Space both press the focused control.
        for key in [rune::Key::Enter, rune::Key::Text(" ".into())] {
            for _ in 0..12 {
                if focused(&rt).as_deref() == Some("1.2M tok") { break; }
                rt.key(rune::KeyEvent { key: rune::Key::Tab, mods: rune::Mods::default() });
                rt.frame(0.3);
            }
            let before = rt.state.context_popover;
            rt.key(rune::KeyEvent { key: key.clone(), mods: rune::Mods::default() });
            rt.frame(0.4);
            assert_ne!(rt.state.context_popover, before, "{key:?}");
        }
    }

    #[test]
    fn streaming_partial_table_renders() {
        let mut rt = table_runtime(true);
        rt.frame(0.0);
        assert!(rt.elements().iter().any(|e| e.key.as_deref() == Some("table-copy")));
    }

    #[test]
    fn a_delta_stream_shows_the_reply_before_the_turn_completes() {
        let app = rune::App::new(rune::AppSpec::new("Test", (1000.0, 700.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.model.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0}],
            "sessions": [{"id": "s", "project_id": "p", "title": "T", "status": "busy", "model": "x/m"}],
            "running": [], "approvals": [], "questions": []
        }));
        state.model.select(Some("s".into()));
        state.model.apply_history("s", &json!({"messages": [
            {"id": "u1", "seq": 1, "role": "user", "created": 1.0, "parts": [{"type": "text", "text": "go"}]}
        ], "turns": []}));
        state.layout.focused_mut().tabs = vec![Tab::Session("s".into())];
        state.layout.focused_mut().active = Some(0);
        let mut rt = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let shown = |rt: &rune::Runtime<State>| -> String {
            rt.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join("\n")
        };
        assert!(!shown(&rt).contains("streamed before done"), "the reply is not there before a delta");
        for text in ["streamed ", "before ", "done"] {
            rt.update(move |s, tx| {
                crate::app::on_sync(s, crate::net::SyncMsg::Event(json!({
                    "id": null, "type": "text_delta", "session_id": "s", "data": {"text": text}
                })), tx);
            });
            rt.frame(0.0);
        }
        let text = shown(&rt);
        assert!(text.contains("streamed before done"), "the live reply did not render before the turn completed: {text:?}");
    }

    #[test]
    fn a_tab_shows_its_close_button_only_while_hovered() {
        fn keyed(rt: &rune::Runtime<State>, key: &str) -> bool { rt.elements().into_iter().any(|e| e.key.as_deref() == Some(key)) }
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.layout.focused_mut().tabs = vec![Tab::Diff("one.rs".into(), None), Tab::Diff("two.rs".into(), None)];
        state.layout.focused_mut().active = Some(0);
        let mut rt = rune::Runtime::new(state, |s: &State, _: &mut rune::Cx<State>| {
            tab_strip(s, 1, false, crate::theme::kit(false), &crate::theme::tokens(false), &mut Vec::new())
        }, (600.0, 100.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(!keyed(&rt, "tab-close:1:0") && !keyed(&rt, "tab-close:1:1"), "no close button before hover");
        let tab = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("d::two.rs")).unwrap();
        rt.pointer_move(tab.rect[0] + 30.0, tab.rect[1] + 10.0);
        rt.frame(0.1);
        assert!(keyed(&rt, "tab-close:1:1"), "the hovered tab reveals its close button");
        assert!(!keyed(&rt, "tab-close:1:0"), "the other tab stays bare");
    }

    #[test]
    fn tab_strip_scrolls_the_active_tab_into_view() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 100.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.layout.focused_mut().tabs = (0..7).map(|i| Tab::Diff(format!("tab-{i}.rs"), None)).collect();
        state.layout.focused_mut().active = Some(0);
        let mut rt = rune::Runtime::new(state, |s: &State, _: &mut rune::Cx<State>| {
            tab_strip(s, 1, false, crate::theme::kit(false), &crate::theme::tokens(false), &mut Vec::new())
        }, (800.0, 100.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.update(|s, tx| { s.tab_reveal = Some((1, 6)); s.layout.focused_mut().active = Some(6); crate::app::poll(s, 0.0, tx); });
        rt.frame(0.016);
        let strip = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("tab-strip-1")).unwrap().rect;
        let tab = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("d::tab-6.rs")).unwrap().rect;
        assert!(tab[0] >= strip[0] - 0.5 && tab[0] + tab[2] <= strip[0] + strip[2] + 0.5, "active tab {tab:?} is outside the strip {strip:?}");
        assert!(tab[2] >= 160.0, "tabs keep a readable minimum width: {tab:?}");
    }

    #[test]
    fn long_tab_titles_truncate_without_moving_the_close_control() {
        fn close_rect(title: &str) -> ([f32; 4], [f32; 4]) {
            let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
            let mut state = State::new(app.handle());
            state.layout.focused_mut().tabs = vec![Tab::Diff(title.into(), None)];
            state.layout.focused_mut().active = Some(0);
            let mut rt = rune::Runtime::new(state, |s: &State, _: &mut rune::Cx<State>| {
                tab_strip(s, 1, false, crate::theme::kit(false), &crate::theme::tokens(false), &mut Vec::new())
            }, (600.0, 100.0), rune::Env::new(false, 1.0));
            rt.frame(0.0);
            let tab = rt.elements().into_iter().find(|e| e.key.as_deref().is_some_and(|k| k.starts_with("d::"))).unwrap();
            rt.pointer_move(tab.rect[0] + 30.0, tab.rect[1] + 10.0);
            rt.frame(0.1);
            let close = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("tab-close:1:0")).expect("close shown");
            (tab.rect, close.rect)
        }
        let (tab_a, _) = close_rect("a.rs");
        let (tab_b, close_b) = close_rect("a_very_long_file_name_that_cannot_possibly_fit_in_one_tab_header_at_all.rs");
        assert_eq!(tab_a[2], 160.0, "a short title takes the minimum width");
        assert_eq!(tab_b[2], 280.0, "a long title stops at the maximum width");
        assert!(tab_b[0] + tab_b[2] >= close_b[0] + close_b[2] - 1.0, "the close control stays on the tab's right edge");
    }

    #[test]
    fn a_dirty_file_tab_shows_its_dot_and_hover_swaps_it_for_the_close_control() {
        fn keyed(rt: &rune::Runtime<State>, key: &str) -> bool { rt.elements().into_iter().any(|e| e.key.as_deref() == Some(key)) }
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        let file = crate::layout::FileRef { project: "p1".into(), root: "/w".into(), path: "main.rs".into() };
        state.editor.bufs.insert(file.id(), crate::editor::FileBuf {
            edit: rune::TextEdit::new("changed"), base: "same".into(), revision: "r1".into(),
            file: file.clone(), session: None, saving: false, stale: false, error: None,
        });
        state.layout.focused_mut().tabs = vec![Tab::File(file), Tab::Diff("one.rs".into(), None)];
        state.layout.focused_mut().active = Some(0);
        let mut rt = rune::Runtime::new(state, |s: &State, _: &mut rune::Cx<State>| {
            tab_strip(s, 1, false, crate::theme::kit(false), &crate::theme::tokens(false), &mut Vec::new())
        }, (600.0, 100.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(keyed(&rt, "tab-dirty:1:0"), "a dirty file tab has its dot");
        assert!(rt.elements().into_iter().filter_map(|e| e.text).all(|t| !t.starts_with("● ")), "the dot is a separate mark, not title text");
        assert!(!keyed(&rt, "tab-close:1:0"));
        let tab = rt.elements().into_iter().find(|e| e.key.as_deref().is_some_and(|k| k.starts_with("f:"))).unwrap();
        rt.pointer_move(tab.rect[0] + 30.0, tab.rect[1] + 10.0);
        rt.frame(0.1);
        assert!(keyed(&rt, "tab-close:1:0"), "hover shows the close ×");
        assert!(!keyed(&rt, "tab-dirty:1:0"), "the × replaces the dot on hover");
    }

    #[test]
    fn a_preview_tab_is_italic_and_the_tab_menu_offers_batch_close() {
        fn keyed(rt: &rune::Runtime<State>, key: &str) -> bool { rt.elements().into_iter().any(|e| e.key.as_deref() == Some(key)) }
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        let file = crate::layout::FileRef { project: "p1".into(), root: "/w".into(), path: "main.rs".into() };
        state.layout.focused_mut().tabs = vec![Tab::File(file.clone()), Tab::Diff("one.rs".into(), None)];
        state.layout.focused_mut().active = Some(0);
        state.layout.focused_mut().preview = Some(Tab::File(file));
        state.file_tabs.menu = Some(crate::editor::tabs::TabMenu { group: 1, tab: 0, at: (120.0, 40.0) });
        let mut rt = rune::Runtime::new(state, |s: &State, _: &mut rune::Cx<State>| {
            let mut layer = Vec::new();
            crate::editor::tabs::menu_view(s, &crate::theme::tokens(false), (800.0, 600.0), &mut layer);
            rune_kit::root(tab_strip(s, 1, false, crate::theme::kit(false), &crate::theme::tokens(false), &mut Vec::new()), layer)
        }, (800.0, 600.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        assert_eq!(rt.state.layout.focused().preview, Some(Tab::File(crate::layout::FileRef { project: "p1".into(), root: "/w".into(), path: "main.rs".into() })));
        for key in ["tab-menu-close", "tab-menu-close-others", "tab-menu-close-right", "tab-menu-reopen"] {
            assert!(keyed(&rt, key), "the tab context menu has {key}");
        }
    }

    #[test]
    fn the_close_tab_command_closes_the_active_tab_from_the_keyboard() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.layout.focused_mut().tabs = vec![Tab::Diff("one.rs".into(), None), Tab::Diff("two.rs".into(), None)];
        state.layout.focused_mut().active = Some(1);
        let mut rt = rune::Runtime::new(state, |_: &State, _: &mut rune::Cx<State>| rune::el(), (600.0, 100.0), rune::Env::new(false, 1.0));
        rt.update(|s, tx| crate::commands::run(s, "layout.tab_close", tx));
        assert_eq!(rt.state.layout.focused().tabs.len(), 1);
        assert!(matches!(&rt.state.layout.focused().tabs[0], Tab::Diff(p, _) if p == "one.rs"));
    }

    #[test]
    fn selection_copy_crosses_table_segments() {
        let mut rt = table_runtime(false);
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        rt.frame(0.0);
        rt.update(|_, tx| tx.select_all_text("reply"));
        rt.frame(0.1);
        rt.key(rune::KeyEvent { key: rune::Key::Command('c'), mods: rune::Mods { cmd: true, ..Default::default() } });
        rt.frame(0.1);
        let value = clipboard.text().unwrap_or_default();
        assert!(value.contains("Before") && value.contains("Name") && value.contains("After"), "{value:?}");
    }

    fn session(id: &str, parent: Option<&str>, title: &str, updated: f64) -> crate::model::Session {
        let mut v = json!({"id": id, "project_id": "p1", "title": title, "agent": "build", "model": "m",
            "status": "idle", "created": 1.0, "updated": updated});
        if let Some(p) = parent { v["parent_id"] = json!(p); }
        crate::model::session_of(&v)
    }

    struct DialogMotion { shown: bool, reduced: bool }

    fn dialog_motion_view(s: &DialogMotion, _: &mut rune::Cx<DialogMotion>) -> El {
        let mut layer = Vec::new();
        if s.shown {
            layer.push(el().key("demo-scrim").absolute(0.0, 0.0).w_full().h_full().fill(rune::Color::BLACK.alpha(0.4)));
            layer.push(col().key("demo-layer").absolute(0.0, 0.0).w_full().h_full().center()
                .child(el().key("demo-panel").size(300.0, 200.0).fill(rune::Color::WHITE)));
        }
        dialogs_enter_with_scale(&mut layer, s.reduced);
        rune_kit::root(col().size(400.0, 300.0), layer)
    }

    fn motion_key(rt: &rune::Runtime<DialogMotion>, key: &str) -> rune::ElementInfo {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).expect(key)
    }

    #[test]
    fn dialogs_read_solid_before_their_scale_settles() {
        let mut rt = rune::Runtime::new(
            DialogMotion { shown: false, reduced: false },
            dialog_motion_view, (400.0, 300.0), rune::Env::new(true, 1.0),
        );
        rt.frame(0.0);
        rt.update(|s, _| s.shown = true);
        rt.frame(0.0);
        rt.frame(0.02);
        let early = motion_key(&rt, "demo-layer-motion");
        let fade = motion_key(&rt, "demo-layer-motion-fade");
        assert!(fade.opacity > 0.6, "the 100 ms fade is already well underway: {}", fade.opacity);
        assert!(early.scale < 0.997, "the scale is still settling: {}", early.scale);
        rt.frame(0.1);
        let faded = motion_key(&rt, "demo-layer-motion-fade");
        assert!(faded.opacity > 0.999, "the panel is solid by 100 ms: {}", faded.opacity);
        let scrim = motion_key(&rt, "demo-scrim");
        assert!(scrim.opacity > 0.999, "the scrim matches the panel's fade: {}", scrim.opacity);
        rt.frame(0.25);
        assert!((motion_key(&rt, "demo-layer-motion").scale - 1.0).abs() < 1e-3, "the scale settles by ~180 ms");
    }

    #[test]
    fn a_reduced_motion_dialog_fades_without_scaling() {
        let mut rt = rune::Runtime::new(
            DialogMotion { shown: false, reduced: true },
            dialog_motion_view, (400.0, 300.0), rune::Env::new(true, 1.0),
        );
        rt.frame(0.0);
        rt.update(|s, _| s.shown = true);
        rt.frame(0.0);
        rt.frame(0.02);
        assert!((motion_key(&rt, "demo-layer-motion").scale - 1.0).abs() < 1e-3, "no scale under Reduce Motion");
        assert!(motion_key(&rt, "demo-layer-motion-fade").opacity > 0.6, "the short fade still plays");
    }

    #[test]
    fn zero_valued_footer_fields_are_hidden() {
        assert_eq!(footer_shown("m · 0 tools · 80i · 60o · 0r · 0%c · 0.0s · 12:37"), "m · 80i · 60o · 12:37");
        assert_eq!(footer_shown("m · 3 tools · 2.0Ki · 50o · 12r · 50%c · 12s"), "m · 3 tools · 2.0Ki · 50o · 12r · 50%c · 12s");
    }

    #[test]
    fn child_finished_diagnostics_name_the_child() {
        let child = session("ses_child", Some("ses_root"), "Write the release notes", 2.0);
        let m = crate::model::Model {
            sessions: [(child.id.clone(), child)].into(),
            ..Default::default()
        };
        assert_eq!(diag_with_child_title(&m, "child finished: ses_child"), "child finished: Write the release notes");
        assert_eq!(diag_with_child_title(&m, "child finished: ses_gone"), "child finished: ses_gone");
        assert_eq!(diag_with_child_title(&m, "directory changed: /a → /b"), "directory changed: /a → /b");
    }

    #[test]
    fn waits_in_the_selected_tree_are_not_elsewhere() {
        let mut m = crate::model::Model {
            sessions: [
                ("ses_sel".to_owned(), session("ses_sel", None, "Selected", 3.0)),
                ("ses_child".to_owned(), session("ses_child", Some("ses_sel"), "Child", 2.0)),
                ("ses_other".to_owned(), session("ses_other", None, "Other", 1.0)),
            ].into(),
            ..Default::default()
        };
        m.view = Some(crate::model::View { session_id: "ses_sel".into(), ..Default::default() });
        assert!(waiting_elsewhere(&m).is_empty());
        m.approvals.insert("a1".into(), crate::model::Approval {
            id: "a1".into(), session_id: "ses_child".into(), call_id: String::new(), tool: "bash".into(), title: None,
            reason: None, args: json!({}), grantable: false,
        });
        assert!(waiting_elsewhere(&m).is_empty(), "a child of the selected session is not elsewhere");
        m.questions.insert("q1".into(), crate::model::Question {
            id: "q1".into(), session_id: "ses_other".into(), call_id: String::new(), items: Vec::new(),
        });
        assert_eq!(waiting_elsewhere(&m), ["ses_other"]);
    }

    #[test]
    fn tool_details_match_nshs_per_tool_rendering() {
        // A bash call keeps its command rows and reports a non-zero exit; no argument JSON is drawn.
        let args = json!({"command": "cargo test\ncargo check"}).to_string();
        let out = "test one\n[exit code 3]";
        assert_eq!(bash_exit(out), Some(3));
        assert_eq!(tool_summary("bash", &args, Some(out), None, ToolState::Done, 0), "");
        // A read reports its line count of output; an edit its added/removed counts from old/new.
        assert_eq!(tool_summary("read", "{\"path\":\"a.rs\"}", Some("one\ntwo\n"), None, ToolState::Done, 0), "2 lines");
        let edit = json!({"path": "a.rs", "old_string": "old", "new_string": "new\nline"}).to_string();
        assert_eq!(tool_summary("edit", &edit, None, None, ToolState::Done, 0), "+2 −1");
        let diff = crate::diff::synthesized_diff("edit", &edit).unwrap();
        assert!(diff.contains("@@") && diff.contains("-old") && diff.contains("+new"), "{diff}");
        // A write renders its content as additions; a code cell hides its output behind raw.
        let write = json!({"path": "b.rs", "content": "fn main() {}\n"}).to_string();
        assert!(crate::diff::synthesized_diff("write", &write).unwrap().contains("+fn main() {}"));
    }

    #[test]
    fn sidechain_lines_format_external_worker_transcript() {
        let side = json!({
            "agent_type": "Explore",
            "description": "Find routes",
            "finished": false,
            "clipped": true,
            "entries": [
                {"kind": "prompt", "text": "Check api"},
                {"kind": "tool", "name": "Read", "input": "src/main.rs"},
                {"kind": "result", "error": true, "output": "missing"}
            ]
        });
        let lines = sidechain_lines(&side);
        assert_eq!(lines[0], "╭ Claude subagent · Explore · Find routes · not finished when the turn ended");
        assert_eq!(lines[1], "│ prompt: Check api");
        assert_eq!(lines[2], "│ Read src/main.rs");
        assert_eq!(lines[3], "│ → error: missing");
        assert_eq!(lines[4], "│ … later entries were not recorded");
        assert_eq!(lines[5], "╰ read-only; Nexus did not run these tools");
    }

    #[test]
    fn heading_meta_compacts_fields_like_nsh() {
        let parts = ["Build".to_owned(), "GPT-6 Luna".to_owned(), "copilot".to_owned(), "high".to_owned()];
        assert_eq!(heading_meta(&parts, 60), "Build · GPT-6 Luna · copilot · high");
        // Two cells short of the spaced form: the compact separators fit.
        assert_eq!(heading_meta(&parts, 31), "Build·GPT-6 Luna·copilot·high");
        // Tiny rooms shorten each field to an equal share.
        let short = heading_meta(&parts, 20);
        assert!(short.chars().count() <= 20, "{short}");
        assert_eq!(heading_meta(&parts, 0), "");
        assert_eq!(heading_ellipsis("abcdef", 4), "abc…");
        assert_eq!(heading_ellipsis("abc", 4), "abc");
        assert_eq!(heading_ellipsis("abcdef", 1), "…");
        assert_eq!(heading_ellipsis("abcdef", 0), "");
        assert_eq!(heading_meta_room(100), 59);
        assert_eq!(heading_meta_room(20), 5);
    }

    #[test]
    fn tool_and_thought_labels_start_at_one_x() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let state = State::new(app.handle());
        let render = |s: &State, _: &mut rune::Cx<State>| {
            let tool = |key: &'static str, name: &'static str, state| ToolItem {
                key: key.into(), id: key.into(), name: name.into(), args: "{}".into(), state, output: None, diff: None, media: Vec::new(),
                sidechain: None, duration: None, fork_id: None, live: false,
            };
            let thought = Thought { key: "thought".into(), text: "one".into(), running: false };
            col().w(600.0).gap(4.0)
                .child(tool_row(s, &tool("read", "read", ToolState::Done), 600.0, crate::theme::kit(false), crate::theme::tokens(false)))
                .child(thought_row(s, &thought, crate::theme::tokens(false)))
                .child(tool_row(s, &tool("shell", "bash", ToolState::Done), 600.0, crate::theme::kit(false), crate::theme::tokens(false)))
                .child(tool_row(s, &tool("running", "bash", ToolState::Running), 600.0, crate::theme::kit(false), crate::theme::tokens(false)))
        };
        let mut rt = rune::Runtime::new(state, render, (800.0, 600.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let labels: Vec<f32> = rt.elements().iter()
            .filter(|e| e.text.as_deref().is_some_and(|t| matches!(t, "Read" | "Thought" | "Shell")))
            .map(|e| e.rect[0])
            .collect();
        assert_eq!(labels.len(), 4, "{labels:?}");
        assert!(labels.iter().all(|x| (x - labels[0]).abs() < 0.01), "labels start at {labels:?}");
    }
}

#[cfg(test)]
mod sidebar_tests {
    use super::*;
    use serde_json::json;

    fn store_file() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rune-sidebars-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("rune-sidebars.json")
    }

    struct SerialGuard { _lock: std::sync::MutexGuard<'static, ()> }
    impl Drop for SerialGuard {
        fn drop(&mut self) {
            crate::layout_store::set_test_sidebars_path(None);
            let _ = std::fs::remove_file(store_file());
        }
    }
    fn lock() -> SerialGuard {
        static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let file = store_file();
        let _ = std::fs::remove_file(&file);
        crate::layout_store::set_test_sidebars_path(Some(file));
        SerialGuard { _lock: guard }
    }

    fn state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (1280.0, 800.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.model.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0, "path": "/tmp/nexus"}],
            "sessions": [{"id": "s", "project_id": "p", "title": "T", "status": "idle", "model": "x/m", "agent": "build"}],
            "running": [], "approvals": [], "questions": []
        }));
        state.model.select(Some("s".into()));
        state.model.apply_history("s", &json!({"messages": [], "turns": []}));
        state.layout.focused_mut().tabs = vec![Tab::Session("s".into())];
        state.layout.focused_mut().active = Some(0);
        state.conn = Conn::Live;
        state.left_open = true;
        state.right_open = true;
        state.right_inspector = false;
        state.left_w = DEFAULT_LEFT_W;
        state.right_w = DEFAULT_RIGHT_W;
        state
    }

    fn listed(now: f64) -> State {
        let mut s = state();
        let row = |id: &str, status: &str, archived: bool| json!({"id": id, "project_id": "p", "title": id, "status": status,
            "model": "x/m", "agent": "build", "archived": archived, "created": now, "updated": now});
        let mut child = row("c1", "running", false); child["parent_id"] = json!("busy");
        let mut done = row("c2", "idle", false); done["parent_id"] = json!("busy");
        s.model.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 2},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0, "path": "/tmp/nexus"}],
            "sessions": [row("idle", "idle", false), row("busy", "running", false), row("asks", "idle", false), child, done],
            "running": [{"session_id": "busy"}, {"session_id": "c1"}],
            "approvals": [{"id": "a", "session_id": "asks", "tool": "bash", "args": {"command": "ls"}}], "questions": []
        }));
        s
    }

    #[test]
    fn show_archived_stands_between_search_and_new_session_above_the_groups() {
        let _guard = lock();
        let mut s = listed(crate::fmt::now());
        s.project = Some("p".into());
        let mut rt = rune::Runtime::new(s, view, (1280.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let els = rt.elements();
        let rect = |key: &str| els.iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("no {key}")).rect;
        let (archived, new, list) = (rect("show-archived"), rect("new"), rect("idle"));
        assert!((archived[1] - new[1]).abs() < 1.0 && archived[0] < new[0], "{archived:?} {new:?}");
        assert!(archived[1] + archived[3] <= list[1]);
        assert_eq!(els.iter().filter(|e| e.key.as_deref() == Some("show-archived")).count(), 1);
    }

    #[test]
    fn sessions_that_need_you_and_work_come_before_the_dates() {
        let now = crate::fmt::now();
        let s = listed(now);
        let groups = session_groups(&s.model, s.model.roots_of("p", false), now);
        let seen: Vec<(&str, Vec<&str>)> = groups.iter().map(|g| (g.title, g.rows.iter().map(|r| r.id.as_str()).collect())).collect();
        assert_eq!(seen, [("Needs you", vec!["asks"]), ("Working", vec!["busy"]), ("Today", vec!["idle"])]);
        assert_eq!(groups.iter().map(|g| g.state).collect::<Vec<_>>(), [true, true, false]);
    }

    #[test]
    fn a_row_shows_the_time_it_is_ordered_by() {
        let _guard = lock();
        let now = crate::fmt::now();
        let mut s = listed(now);
        s.project = Some("p".into());
        // The agent replied just now; the user last wrote two hours ago.
        s.model.sessions.get_mut("idle").unwrap().last_user = now - 7200.0;
        let mut rt = rune::Runtime::new(s, view, (1280.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let times: Vec<String> = rt.elements().into_iter().filter(|e| e.key.as_deref() == Some("time")).filter_map(|e| e.text).collect();
        assert!(times.iter().any(|t| t == "2h"), "{times:?}");
    }

    #[test]
    fn a_row_counts_its_working_subagents_of_all() {
        let s = listed(crate::fmt::now());
        assert_eq!(subagent_count(&s.model, "busy", false), Some((1, 2)));
        assert_eq!(subagent_count(&s.model, "idle", false), None, "no subagents, no count");
    }

    #[test]
    fn rows_are_one_height_and_an_idle_row_has_no_mark() {
        let _guard = lock();
        let mut s = listed(crate::fmt::now());
        s.project = Some("p".into());
        let mut rt = rune::Runtime::new(s, view, (1280.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let shown = |key: &str| rt.elements().into_iter().any(|e| e.key.as_deref() == Some(key));
        assert!(shown("row-status-busy") && shown("row-status-asks"));
        assert!(!shown("row-status-idle"), "an idle session has no mark");
        assert!(shown("row-subagents-busy") && !shown("row-subagents-idle"), "only one of them has a second line");
        let heights = ["asks", "busy", "idle"].map(|id| rect(&rt, id)[3]);
        assert_eq!(heights, [SESSION_ROW; 3]);
    }

    fn runtime(width: f32) -> rune::Runtime<State> {
        let mut rt = rune::Runtime::new(state(), view, (width, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(0.1);
        rt
    }

    fn rect(rt: &rune::Runtime<State>, key: &str) -> [f32; 4] {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("{key} missing")).rect
    }

    fn drag_handle(rt: &mut rune::Runtime<State>, key: &str, dx: f32) {
        let r = rect(rt, key);
        let (x, y) = (r[0] + r[2] / 2.0, r[1] + 200.0);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.frame(1.0);
        rt.pointer_move(x + dx, y);
        rt.frame(1.0 + 1.0 / 60.0);
        rt.pointer_up(x + dx, y);
        rt.frame(1.1);
        rt.frame(0.1);
    }

    #[test]
    fn drag_resizes_sidebars_within_limits_and_keeps_the_conversation_minimum() {
        let _guard = lock();
        let mut rt = runtime(1280.0);
        drag_handle(&mut rt, "sidebar-handle-left", 60.0);
        assert!((rt.state.left_w - 332.0).abs() < 0.01, "left followed the drag: {}", rt.state.left_w);
        drag_handle(&mut rt, "sidebar-handle-left", 1000.0);
        assert!((rt.state.left_w - 372.0).abs() < 0.01, "left clamped to leave 560 for the conversation: {}", rt.state.left_w);
        assert!((1280.0 - RAIL_W - rt.state.left_w - rt.state.right_w - CONVERSATION_MIN_W).abs() < 0.01);
        drag_handle(&mut rt, "sidebar-handle-left", -1000.0);
        assert!((rt.state.left_w - LEFT_MIN_W).abs() < 0.01, "left minimum: {}", rt.state.left_w);

        rt.update(|s, _| s.left_w = LEFT_MIN_W);
        rt.frame(0.2);
        drag_handle(&mut rt, "sidebar-handle-right", -60.0);
        assert!((rt.state.right_w - 360.0).abs() < 0.01, "right followed the drag: {}", rt.state.right_w);
        drag_handle(&mut rt, "sidebar-handle-right", -1000.0);
        assert!((rt.state.right_w - 472.0).abs() < 0.01, "right clamped to leave 560 for the conversation: {}", rt.state.right_w);
        assert!((1280.0 - RAIL_W - rt.state.left_w - rt.state.right_w - CONVERSATION_MIN_W).abs() < 0.01);
        drag_handle(&mut rt, "sidebar-handle-right", 1000.0);
        assert!((rt.state.right_w - RIGHT_MIN_W).abs() < 0.01, "right minimum: {}", rt.state.right_w);
    }

    #[test]
    fn the_resize_handles_take_no_focus_on_the_board_alone() {
        let _guard = lock();
        let focused = |rt: &rune::Runtime<State>| rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key);
        let on_handle = |rt: &rune::Runtime<State>| focused(rt).is_some_and(|k| k.starts_with("sidebar-handle"));
        let mut rt = runtime(1280.0);
        rt.set_full_keyboard_access(false);
        rt.update(|s, _| crate::board::open(s));
        rt.frame(0.2);
        while let Some((g, at)) = rt.state.layout.groups.iter().find_map(|g| g.tabs.iter().position(|t| *t != crate::layout::Tab::Board).map(|at| (g.id, at))) {
            rt.update(|s, _| crate::layout::close(s, g, at));
            rt.frame(0.3);
        }
        assert!(crate::board::focused_active(&rt.state));
        assert!(!on_handle(&rt), "closing the other tabs: {:?}", focused(&rt));
        let mut stops = Vec::new();
        for _ in 0..4 {
            rt.key(rune::KeyEvent { key: rune::Key::Tab, mods: rune::Mods::default() });
            rt.frame(0.4);
            stops.push(focused(&rt));
        }
        drag_handle(&mut rt, "sidebar-handle-left", 20.0);
        let pressed = focused(&rt);
        assert!(!stops.iter().chain([&pressed]).flatten().any(|k| k.starts_with("sidebar-handle")), "Tab: {stops:?}, press: {pressed:?}");
    }

    #[test]
    fn double_click_resets_and_arrow_keys_step_sixteen_points() {
        let _guard = lock();
        let mut rt = runtime(1280.0);
        drag_handle(&mut rt, "sidebar-handle-left", 80.0);
        drag_handle(&mut rt, "sidebar-handle-right", -60.0);
        assert_eq!((rt.state.left_w, rt.state.right_w), (352.0, 320.0));

        let r = rect(&rt, "sidebar-handle-left");
        let (x, y) = (r[0] + r[2] / 2.0, r[1] + 200.0);
        rt.pointer_move(x, y);
        rt.frame(0.01);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.1);
        assert!((rt.state.left_w - DEFAULT_LEFT_W).abs() < 0.01, "double-click resets left: {}", rt.state.left_w);

        let r = rect(&rt, "sidebar-handle-right");
        let (x, y) = (r[0] + r[2] / 2.0, r[1] + 200.0);
        rt.pointer_move(x, y);
        rt.frame(0.01);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.1);
        assert!((rt.state.right_w - DEFAULT_RIGHT_W).abs() < 0.01, "double-click resets right: {}", rt.state.right_w);

        rt.update(|_, tx| tx.focus("sidebar-handle-left", true));
        rt.frame(1.6);
        rt.key(rune::KeyEvent { key: rune::Key::Right, mods: rune::Mods::default() });
        rt.frame(1.7);
        assert!((rt.state.left_w - (DEFAULT_LEFT_W + 16.0)).abs() < 0.01, "right arrow widens left: {}", rt.state.left_w);
        rt.key(rune::KeyEvent { key: rune::Key::Left, mods: rune::Mods::default() });
        rt.frame(1.8);
        assert!((rt.state.left_w - DEFAULT_LEFT_W).abs() < 0.01, "left arrow narrows left: {}", rt.state.left_w);

        let handle = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("sidebar-handle-left")).expect("handle");
        assert_eq!(handle.role, "separator");
    }

    #[test]
    fn right_docked_uses_the_live_sidebar_widths() {
        let _guard = lock();
        let mut s = state();
        s.right_open = true;
        s.right_inspector = true;
        s.left_open = true;
        s.left_w = DEFAULT_LEFT_W;
        s.right_w = DEFAULT_RIGHT_W;
        assert!(right_docked(&s, 1200.0), "default widths leave 588 px");
        s.left_w = 340.0;
        assert!(!right_docked(&s, 1200.0), "a wider left sidebar folds the inspector at 520 px");
        s.left_w = DEFAULT_LEFT_W;
        s.right_w = 340.0;
        assert!(!right_docked(&s, 1200.0), "a wider right sidebar folds the inspector at 548 px");
        s.left_open = false;
        assert!(right_docked(&s, 1200.0), "with the left sidebar closed the inspector fits again");
    }

    #[test]
    fn widths_are_saved_and_restored() {
        let _guard = lock();
        let mut rt = runtime(1280.0);
        drag_handle(&mut rt, "sidebar-handle-left", 40.0);
        drag_handle(&mut rt, "sidebar-handle-right", -30.0);
        assert_eq!((rt.state.left_w, rt.state.right_w), (312.0, 330.0));
        let saved = std::fs::read_to_string(store_file()).expect("sidebar widths saved");
        assert!(saved.contains("312") && saved.contains("330"), "{saved}");
        let restored = State::new(rune::App::new(rune::AppSpec::new("Test", (1280.0, 800.0), || unreachable!(), |_, _| rune::el())).handle());
        assert_eq!((restored.left_w, restored.right_w), (312.0, 330.0));
    }
}

#[cfg(test)]
mod popup_overlay_tests {
    use super::*;
    use serde_json::json;

    fn runtime(reduced: bool) -> rune::Runtime<State> {
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 800.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.system_reduced_motion.set(reduced);
        state.model.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0, "path": "/tmp/nexus"}],
            "sessions": [{"id": "s", "project_id": "p", "title": "T", "status": "idle", "model": "x/m", "agent": "build"}],
            "running": [], "approvals": [], "questions": []
        }));
        state.model.select(Some("s".into()));
        let messages: Vec<_> = (0..30).map(|i| json!({"id": format!("m{i}"), "seq": i + 1, "role": if i % 2 == 0 { "user" } else { "assistant" },
            "created": i as f64, "parts": [{"type": "text", "text": format!("message number {i}")}]})).collect();
        state.model.apply_history("s", &json!({"messages": messages, "turns": []}));
        for (r, n) in [("x/m", "Model M"), ("x/mini", "Model Mini"), ("y/other", "Other")] {
            state.catalog_order.push(r.to_owned());
            state.catalog.insert(r.to_owned(), crate::app::CatalogModel {
                name: n.to_owned(), provider: r.split('/').next().unwrap().to_owned(), context: 1000, efforts: vec![], zmx: false,
                input_cost: None, output_cost: None, cache_read_cost: None, tiers: vec![],
            });
        }
        state.layout.focused_mut().tabs = vec![Tab::Session("s".into())];
        state.layout.focused_mut().active = Some(0);
        let mut rt = rune::Runtime::new(state, view, (1200.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(0.5);
        rt
    }

    fn info(rt: &rune::Runtime<State>, key: &str) -> rune::ElementInfo {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("{key} missing"))
    }

    fn timeline(rt: &rune::Runtime<State>) -> ([f32; 4], [f32; 2]) {
        let e = info(rt, "timeline");
        (e.rect, e.scrolled)
    }

    /// Steps the clock through the slide and checks no popup part is visible below the composer's top.
    fn assert_clean(rt: &mut rune::Runtime<State>, keys: &[&str], label: &str) {
        for step in 0..10 {
            let top = info(rt, "composer-card").rect[1];
            for e in rt.elements() {
                if e.key.as_deref().is_some_and(|k| keys.contains(&k)) || e.path.contains("composer-anchor") {
                    let v = e.visible;
                    assert!(v[3] <= 0.0 || v[1] + v[3] <= top + 0.5, "{label} frame {step}: {:?} visible {v:?} below composer top {top}", e.key);
                }
            }
            rt.frame(0.016);
        }
    }

    fn check(open: impl Fn(&mut State, &mut rune::Tx), shrink: impl Fn(&mut State), close: impl Fn(&mut State), keys: &[&str], label: &str) {
        for reduced in [false, true] {
            let mut rt = runtime(reduced);
            let before = timeline(&rt);
            rt.update(|s, tx| { open(s, tx); tx.animated(); });
            rt.frame(0.0);
            assert_eq!(timeline(&rt), before, "{label}: opening moved the timeline");
            assert_clean(&mut rt, keys, label);
            rt.frame(0.5);
            let shown = info(&rt, keys[0]);
            assert!(shown.visible[3] > 20.0 && shown.rect[1] + shown.rect[3] <= info(&rt, "composer-card").rect[1] + 0.5, "{label}: popup not shown above the composer: {:?}", shown.rect);
            assert_eq!(timeline(&rt), before, "{label}: the settled popup moved the timeline");
            rt.update(|s, _| shrink(s));
            rt.frame(0.0);
            assert_eq!(timeline(&rt), before, "{label}: filtering moved the timeline");
            assert_clean(&mut rt, keys, label);
            assert_eq!(timeline(&rt), before, "{label}: a shorter list moved the timeline");
            rt.update(|s, _| close(s));
            rt.frame(0.0);
            rt.frame(0.5);
            assert_eq!(timeline(&rt), before, "{label}: closing moved the timeline");
        }
    }

    #[test]
    fn slash_popup_is_an_overlay() {
        check(|s, _| s.draft = rune::TextEdit::new("/"), |s| s.draft = rune::TextEdit::new("/mo"),
            |s| s.draft = rune::TextEdit::new(""), &["slash"], "slash");
    }

    #[test]
    fn mention_popup_is_an_overlay() {
        let rows = |n: usize| crate::compose::Mention { rows: (0..n).map(|i| format!("file{i}.rs")).collect(), ..Default::default() };
        check(|s, _| s.mention = Some(rows(12)), |s| s.mention = Some(rows(2)), |s| s.mention = None, &["mention-card"], "mention");
    }

    #[test]
    fn model_picker_is_an_overlay() {
        check(|s, tx| crate::pickers::open(s, crate::pickers::Kind::Model, tx),
            |s| s.picker.as_mut().unwrap().query = rune::TextEdit::new("mini"), |s| s.picker = None, &["picker"], "picker");
    }

    fn focused(rt: &rune::Runtime<State>) -> Option<String> {
        rt.elements().into_iter().find(|e| e.focused).map(|e| e.path)
    }

    #[test]
    fn cancelling_the_picker_returns_focus_to_the_composer_and_never_steals_another_surface() {
        let mut rt = runtime(false);
        rt.update(|_, tx| tx.focus("composer", false));
        rt.frame(0.1);
        let composer = focused(&rt).expect("the composer has focus");
        rt.update(|s, tx| crate::pickers::open(s, crate::pickers::Kind::Model, tx));
        rt.frame(0.1);
        rt.frame(0.5);
        assert!(focused(&rt).is_some_and(|p| p.contains("picker-input")), "the picker's filter takes focus: {:?}", focused(&rt));
        rt.update(|s, tx| crate::pickers::dismiss(s, tx));
        rt.frame(0.1);
        assert_eq!(focused(&rt), Some(composer.clone()), "cancel hands focus back to the composer");

        rt.update(|s, tx| crate::pickers::open(s, crate::pickers::Kind::Model, tx));
        rt.frame(0.5);
        // The user deliberately moves to the sidebar list while the picker is open.
        rt.update(|_, tx| tx.focus("list", true));
        rt.frame(0.1);
        assert!(focused(&rt).is_some_and(|p| p.ends_with("list")), "{:?}", focused(&rt));
        let elsewhere = focused(&rt);
        rt.update(|s, tx| crate::pickers::dismiss(s, tx));
        rt.frame(0.1);
        assert_eq!(focused(&rt), elsewhere, "a deliberate focus on another surface is kept");
    }

    #[test]
    fn escape_in_the_composer_model_picker_returns_focus_and_keeps_the_draft() {
        let mut rt = runtime(false);
        rt.update(|s, tx| {
            s.draft = rune::TextEdit::new("keep this draft");
            tx.focus("composer", false);
        });
        rt.frame(0.1);
        let composer = focused(&rt).expect("the composer has focus");
        rt.update(|s, tx| {
            s.project = Some("p".into());
            crate::commands::run(s, "model.change", tx);
        });
        rt.frame(0.1);
        rt.frame(0.5);
        assert!(rt.state.picker.is_some(), "the model picker opened: {:?}", focused(&rt));
        assert!(focused(&rt).is_some_and(|p| p.contains("picker-input")), "the picker's filter has focus: {:?}", focused(&rt));
        for ch in ["m", "o"] {
            rt.key(KeyEvent { key: rune::Key::Text(ch.into()), mods: rune::Mods::default() });
            rt.frame(0.1);
        }
        assert_eq!(rt.state.picker.as_ref().map(|p| p.query.text.as_str()), Some("mo"));
        assert_eq!(rt.state.draft.text, "keep this draft", "typing in the picker never touches the draft");
        rt.key(KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() });
        rt.frame(0.1);
        rt.frame(0.3);
        assert!(rt.state.picker.is_none(), "Esc closes the picker");
        assert_eq!(focused(&rt), Some(composer), "Esc returns focus to the composer");
        assert_eq!(rt.state.draft.text, "keep this draft", "the draft is intact after cancel");
    }

    #[test]
    fn composer_draft_and_focus_survive_background_updates() {
        let mut rt = runtime(false);
        rt.update(|s, tx| { s.draft = rune::TextEdit::new("half typed"); tx.focus("composer", false); });
        rt.frame(0.1);
        let composer = focused(&rt).expect("the composer has focus");
        for i in 0..3 {
            rt.update(|s, _| {
                s.model.apply(&json!({"type": "session.status", "session_id": "s", "data": {"status": "busy"}}));
                s.model.bump();
            });
            rt.frame(0.1);
            rt.update(|s, tx| crate::app::on_sync(s, crate::net::SyncMsg::Live(Some(format!("stream-{i}"))), tx));
            rt.frame(0.1);
        }
        assert_eq!(rt.state.draft.text, "half typed");
        assert_eq!(focused(&rt), Some(composer), "streaming, status and reconnect leave focus on the composer");
    }

    #[test]
    fn pending_inputs_reserve_space_without_moving_the_composer() {
        let bottom = |r: [f32; 4]| r[1] + r[3];
        for follow in [true, false] {
            let mut rt = runtime(false);
            rt.update(|_, tx| {
                if follow {
                    tx.scroll_to_bottom_instant("timeline");
                } else {
                    tx.scroll_to_y("timeline", 200.0);
                    tx.release_stick_bottom("timeline");
                }
            });
            rt.frame(0.1);
            let before = timeline(&rt);
            let card = info(&rt, "composer-card").rect;
            assert_eq!(crate::compose::composer_corners(&rt.state), [crate::metrics::RADIUS_MESSAGE; 4]);
            rt.update(|s, _| {
                let items = (0..6).map(|i| crate::compose::Input {
                    id: format!("input-{i}"), mode: if i == 0 { "steer" } else { "queue" }.into(), label: format!("pending message {i}"), text: String::new(),
                }).collect();
                s.inputs.by_session.insert("s".into(), (items, false));
            });
            assert_eq!(crate::compose::composer_corners(&rt.state), [4.0, 4.0, crate::metrics::RADIUS_MESSAGE, crate::metrics::RADIUS_MESSAGE]);
            for elapsed in [0.0, 0.5] {
                rt.frame(elapsed);
                let pending = info(&rt, "pending").rect;
                let (viewport, offset) = timeline(&rt);
                assert!(bottom(viewport) <= pending[1] + 0.5, "pending overlaps timeline");
                assert!(bottom(pending) <= card[1] + 0.5, "pending overlaps composer");
                assert_eq!(info(&rt, "composer-card").rect, card);
                assert_eq!(info(&rt, "pending-scroll").rect[3], 4.0 * 30.0);
                if follow {
                    let position = rt.state.timeline_scrolls.borrow().sessions["s"];
                    assert!(position.follow, "not following the latest at {elapsed}: {position:?}, {before:?} -> {viewport:?}, {offset:?}");
                }
                else { assert_eq!(offset, before.1); }
            }
            rt.update(|s, _| { s.inputs.by_session.clear(); });
            rt.frame(0.0);
            assert_eq!(timeline(&rt), before);
        }
    }

    #[test]
    fn switching_sessions_restores_a_detached_timeline_and_bottom_follow() {
        let mut rt = runtime(false);
        rt.update(|s, tx| {
            tx.scroll_to_y("timeline", 350.0);
            tx.release_stick_bottom("timeline");
            s.model.sessions.insert(
                "other".into(),
                crate::model::Session {
                    id: "other".into(),
                    ..Default::default()
                },
            );
        });
        rt.frame(0.1);
        let before = rt.state.timeline_scrolls.borrow().sessions["s"];
        assert!(!before.follow && before.offset > 1.0, "{before:?}");
        rt.update(|s, _| {
            app::select_session(s, "other".into());
            s.model
                .apply_history("other", &json!({"messages": [], "turns": []}));
            s.layout.focused_mut().tabs = vec![Tab::Session("other".into())];
        });
        rt.frame(0.1);
        rt.update(|s, _| {
            app::select_session(s, "s".into());
            let messages: Vec<_> = (0..30).map(|i| json!({"id": format!("m{i}"), "seq": i + 1, "role": if i % 2 == 0 { "user" } else { "assistant" },
                "created": i as f64, "parts": [{"type": "text", "text": format!("message number {i}")}]})).collect();
            s.model.apply_history("s", &json!({"messages": messages, "turns": []}));
            s.layout.focused_mut().tabs = vec![Tab::Session("s".into())];
        });
        rt.frame(0.1);
        rt.frame(0.1);
        let after = rt.state.timeline_scrolls.borrow().sessions["s"];
        assert!(
            (after.offset - before.offset).abs() < 1.0 && !after.follow,
            "before {before:?}, after {after:?}"
        );
        rt.update(|_, tx| tx.scroll_to_bottom_instant("timeline"));
        rt.frame(0.1);
        assert!(rt.state.timeline_scrolls.borrow().sessions["s"].follow);
        rt.update(|s, _| {
            app::select_session(s, "other".into());
            s.model
                .apply_history("other", &json!({"messages": [], "turns": []}));
            s.layout.focused_mut().tabs = vec![Tab::Session("other".into())];
        });
        rt.frame(0.1);
        rt.update(|s, _| {
            app::select_session(s, "s".into());
            let messages: Vec<_> = (0..30).map(|i| json!({"id": format!("m{i}"), "seq": i + 1, "role": if i % 2 == 0 { "user" } else { "assistant" },
                "created": i as f64, "parts": [{"type": "text", "text": format!("message number {i}")}]})).collect();
            s.model.apply_history("s", &json!({"messages": messages, "turns": []}));
            s.layout.focused_mut().tabs = vec![Tab::Session("s".into())];
        });
        rt.frame(0.1);
        rt.frame(0.1);
        assert!(rt.state.timeline_scrolls.borrow().sessions["s"].follow);
        rt.update(|s, _| {
            let message = crate::model::message_of(&json!({"id": "extra", "seq": 40, "role": "assistant", "parts": [{"type": "text", "text": "new output\n".repeat(40)}]}));
            s.model.view.as_mut().unwrap().messages.push(message);
            s.model.bump();
        });
        rt.frame(0.1);
        rt.frame(0.1);
        assert_eq!(
            rt.scroll_at_bottom("timeline"),
            Some(true),
            "new output should still follow"
        );
    }

    #[test]
    fn first_prompt_animation_does_not_restart_after_switching_away() {
        let app = rune::App::new(rune::AppSpec::new(
            "Test",
            (1200.0, 800.0),
            || unreachable!(),
            |_, _| rune::el(),
        ));
        let mut state = State::new(app.handle());
        state
            .model
            .apply_snapshot(&json!({"sessions": [{"id": "s"}, {"id": "other"}]}));
        state.model.select(Some("s".into()));
        state.model.apply_history("s", &json!({"starting": {}, "messages": [{"id": "m0", "seq": 1, "role": "user", "parts": [{"type": "text", "text": "first"}]}], "turns": []}));
        state.first_prompt_sessions.insert("s".into());
        state.layout.focused_mut().tabs = vec![Tab::Session("s".into())];
        state.layout.focused_mut().active = Some(0);
        let mut rt = rune::Runtime::new(state, view, (1200.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(0.1);
        assert!(
            rt.state.first_prompt_animated.contains("s"),
            "the first visit starts the animation"
        );
        rt.update(|s, tx| {
            app::poll(s, 1.0, tx);
        });
        rt.frame(0.1);
        rt.update(|s, tx| {
            app::poll(s, 1.4, tx);
        });
        rt.frame(0.1);
        rt.update(|s, tx| {
            app::poll(s, 1.8, tx);
        });
        rt.frame(0.1);
        assert!(
            rt.state.rail["timeline"]
                .first_animation
                .as_ref()
                .is_some_and(|(_, done)| *done),
            "the first animation completes: {:?}",
            rt.state.rail["timeline"]
        );
        let held = rt.state.rail["timeline"].first_hold.as_ref().map(|(_, a)| *a).expect("held");
        rt.update(|s, _| {
            app::select_session(s, "other".into());
            s.model
                .apply_history("other", &json!({"messages": [], "turns": []}));
            s.layout.focused_mut().tabs = vec![Tab::Session("other".into())];
        });
        rt.frame(0.1);
        rt.update(|s, _| {
            app::select_session(s, "s".into());
            s.model.apply_history("s", &json!({"starting": {}, "messages": [{"id": "m0", "seq": 1, "role": "user", "parts": [{"type": "text", "text": "first"}]}], "turns": []}));
            s.layout.focused_mut().tabs = vec![Tab::Session("s".into())];
        });
        for _ in 0..4 { rt.frame(0.1); }
        assert!(
            rt.state
                .rail
                .get("timeline")
                .and_then(|m| m.first_animation.as_ref())
                .is_none(),
            "a revisit must not schedule the first-prompt animation"
        );
        assert!(
            rt.state.first_prompt_sessions.contains("s"),
            "the anchor survives leaving and returning while active"
        );
        assert!(
            info(&rt, "first-message-spacer").visible[3] > 0.0,
            "the trailing spacer is restored from this session's layout"
        );
        let m = &rt.state.rail["timeline"];
        assert!((m.offset() - held).abs() < 1.5, "anchored offset restored: {} vs {held}", m.offset());
        let view = info(&rt, "timeline").rect;
        let row = info(&rt, "m0").rect;
        assert!((row[1] - (view[1] + FIRST_MESSAGE_GAP)).abs() < 1.5, "row {row:?}, view {view:?}");
        let before = timeline(&rt);
        rt.update(|s, tx| {
            app::poll(s, 10.0, tx);
        });
        rt.frame(0.1);
        assert_eq!(timeline(&rt), before);
    }
}

#[cfg(test)]
mod first_prompt_scroll_tests {
    use super::*;
    use serde_json::json;

    fn state_with_reply() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 800.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.model.apply_snapshot(&json!({"sessions": [{"id": "s"}]}));
        state.model.select(Some("s".into()));
        state.model.apply_history("s", &json!({
            "starting": {"system_prompt": "You are Nexus.", "tools": []},
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "parts": [{"type": "text", "text": "first message"}]},
                {"id": "a1", "seq": 2, "role": "assistant", "parts": [
                    {"type": "tool_call", "id": "c1", "name": "bash", "arguments": "{\"command\":\"ls\"}"}
                ]},
                {"id": "t1", "seq": 3, "role": "tool", "parts": [
                    {"type": "tool_result", "call_id": "c1", "output": "ok"}
                ]},
                {"id": "a2", "seq": 4, "role": "assistant", "parts": [{"type": "text", "text": "Done."}]}
            ],
            "turns": []
        }));
        state.first_prompt_sessions.insert("s".into());
        state.layout.focused_mut().tabs = vec![Tab::Session("s".into())];
        state.layout.focused_mut().active = Some(0);
        state
    }

    fn start() -> rune::Runtime<State> {
        let mut rt = rune::Runtime::new(state_with_reply(), view, (1200.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(0.1);
        rt
    }

    fn step(rt: &mut rune::Runtime<State>, clock: f64) {
        rt.update(|s, tx| { app::poll(s, clock, tx); });
        rt.frame(0.02);
    }

    /// Runs the initial eased scroll and its settling frames.
    fn open_first_prompt(rt: &mut rune::Runtime<State>) {
        for clock in [1.0, 1.4, 1.8, 2.0] {
            rt.update(|s, tx| { app::poll(s, clock, tx); });
            rt.frame(0.1);
        }
        for _ in 0..3 { rt.frame(0.02); }
    }

    fn timeline_e(rt: &rune::Runtime<State>) -> rune::ElementInfo {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some("timeline")).unwrap()
    }

    fn spacer(rt: &rune::Runtime<State>) -> Option<rune::ElementInfo> {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some("first-message-spacer"))
    }

    fn assert_first_message_at_top(rt: &rune::Runtime<State>) {
        assert_anchor_at_top(rt, "u1");
    }

    fn assert_anchor_at_top(rt: &rune::Runtime<State>, key: &str) {
        let view = timeline_e(rt).rect;
        let m = &rt.state.rail["timeline"];
        let (y, h) = m.users[key];
        assert!((y - (view[1] + FIRST_MESSAGE_GAP)).abs() < 1.5, "anchor {key} at {y}, viewport top {}: {:?}", view[1], m);
        assert!(h > 0.0);
    }

    fn wheel_by(rt: &mut rune::Runtime<State>, dy: f32) {
        let view = timeline_e(rt).rect;
        rt.wheel(view[0] + view[2] / 2.0, view[1] + view[3] / 2.0, dy);
    }

    fn settle_scroll(rt: &mut rune::Runtime<State>) {
        rt.update(|s, _| {
            assert!(s.scroll_settle.contains_key("timeline"), "a scroll gesture is active");
            s.scroll_settle.insert("timeline".into(), 0.0);
        });
        // Advance past the current frame clock instead of rewinding it: a backward clock flips the
        // pending-turn strip's 10 s threshold and resizes the timeline in the same frame.
        let clock = rt.state.frame_clock + 0.05;
        rt.update(|s, tx| { app::poll(s, clock, tx); });
        rt.frame(0.05);
    }

    #[test]
    fn first_prompt_holds_still_while_a_tool_group_grows_and_collapses() {
        let mut rt = start();
        open_first_prompt(&mut rt);
        let held = rt.state.rail["timeline"].first_hold.as_ref().map(|(_, a)| *a).expect("short reply holds its offset");
        assert!((rt.state.rail["timeline"].offset() - held).abs() < 1.0);
        assert_first_message_at_top(&rt);

        let mut clocks = 2.1;
        let mut offsets: Vec<f32> = Vec::new();
        for _ in 0..2 {
            rt.update(|s, _| { s.toggle("group:tool:c1"); });
            for _ in 0..24 {
                step(&mut rt, clocks);
                clocks += 0.02;
                assert_first_message_at_top(&rt);
                offsets.push(rt.state.rail["timeline"].offset());
            }
        }
        for offset in &offsets {
            assert!((offset - held).abs() < 1.0, "offset moved to {offset}, held {held}: {offsets:?}");
        }
        assert!(rt.state.first_prompt_sessions.contains("s"), "still short: the anchor remains");
        assert_first_message_at_top(&rt);
    }

    #[test]
    fn first_prompt_resumes_following_once_the_reply_outgrows_the_viewport() {
        let mut rt = start();
        open_first_prompt(&mut rt);
        let held = rt.state.rail["timeline"].first_hold.as_ref().map(|(_, a)| *a).expect("held");
        rt.update(|s, _| {
            let mut v = s.model.view.take().unwrap();
            v.messages.push(crate::model::message_of(&json!({"id": "long", "seq": 5, "role": "assistant",
                "parts": [{"type": "text", "text": "more output\n".repeat(400)}]})));
            s.model.view = Some(v);
            s.model.bump();
        });
        for _ in 0..6 { rt.frame(0.05); }
        let m = &rt.state.rail["timeline"];
        assert!(!rt.state.first_prompt_sessions.contains("s"), "content outgrew the viewport: anchor released");
        assert!(spacer(&rt).is_none(), "the trailing spacer is gone for good");
        assert!(m.offset() > held + 1.0, "the view followed the bottom: {m:?}");
        assert!((m.offset() - (m.content_h - m.view_h).max(0.0)).abs() < 1.0, "at the bottom: {m:?}");

        // Shrinking the reply again must not bring the spacer or anchor back.
        rt.update(|s, _| {
            s.model.view.as_mut().unwrap().messages.pop();
            s.model.bump();
        });
        for _ in 0..4 { rt.frame(0.05); }
        assert!(!rt.state.first_prompt_sessions.contains("s"), "no re-anchoring after a shrink");
        assert!(spacer(&rt).is_none(), "the spacer never reappears");
        assert!(rt.state.rail["timeline"].first_hold.is_none());
    }

    #[test]
    fn a_hand_scroll_suspends_the_anchor_and_returning_to_the_end_restores_it() {
        let mut rt = start();
        open_first_prompt(&mut rt);
        let held = rt.state.rail["timeline"].first_hold.as_ref().map(|(_, a)| *a).expect("held");
        let view = timeline_e(&rt).rect;
        let held_spacer = spacer(&rt).expect("anchored spacer").rect[3];
        wheel_by(&mut rt, 300.0);
        for _ in 0..4 { rt.frame(0.05); }
        let scrolled = rt.state.rail["timeline"].offset();
        assert!(scrolled < held - 1.0, "reader scrolled up: {scrolled} vs held {held}");
        assert!(rt.state.first_prompt_sessions.contains("s"), "the anchor survives a hand scroll");
        assert!(rt.state.prompt_anchors["s"].suspended, "the anchor is suspended");
        assert!(rt.state.rail["timeline"].first_hold.is_none(), "the hold lets go while suspended");
        let base = spacer(&rt).expect("the spacer stays mounted").rect[3];
        assert!(
            (base - (held_spacer - view[3])).abs() < 1.5,
            "the extra room is gone while suspended: {base} vs {}",
            held_spacer - view[3]
        );
        for _ in 0..8 { rt.frame(0.05); }
        assert!(
            (rt.state.rail["timeline"].offset() - scrolled).abs() < 0.5,
            "the reader is not yanked back: {} vs {scrolled}",
            rt.state.rail["timeline"].offset()
        );

        wheel_by(&mut rt, -5000.0);
        for _ in 0..8 { rt.frame(0.05); }
        let m = &rt.state.rail["timeline"];
        assert!((m.offset() - held).abs() < 1.0, "returned to the anchored offset: {} vs {held}", m.offset());
        assert_first_message_at_top(&rt);
        assert!(
            (m.content_h - m.view_h - held).abs() < 1.0,
            "no blank room beyond the anchor while suspended: {m:?}"
        );

        settle_scroll(&mut rt);
        assert!(rt.state.rail["timeline"].first_hold.is_some(), "the hold is re-armed after settle");
        assert!(!rt.state.prompt_anchors["s"].suspended, "suspension is cleared");
        assert!(
            (rt.state.rail["timeline"].offset() - held).abs() < 1.0,
            "still at the anchor after re-arming: {} vs {held}",
            rt.state.rail["timeline"].offset()
        );
        assert_first_message_at_top(&rt);
    }

    #[test]
    fn streaming_growth_while_suspended_does_not_move_a_scrolled_up_reader() {
        let mut rt = start();
        open_first_prompt(&mut rt);
        let held = rt.state.rail["timeline"].first_hold.as_ref().map(|(_, a)| *a).expect("held");
        wheel_by(&mut rt, 300.0);
        for _ in 0..4 { rt.frame(0.05); }
        let scrolled = rt.state.rail["timeline"].offset();
        assert!(scrolled < held - 1.0);
        assert!(rt.state.prompt_anchors["s"].suspended);

        rt.update(|s, _| {
            let mut v = s.model.view.take().unwrap();
            v.messages.push(crate::model::message_of(&json!({"id": "more", "seq": 5, "role": "assistant",
                "parts": [{"type": "text", "text": "streaming output\n".repeat(4)}]})));
            s.model.view = Some(v);
            s.model.bump();
        });
        for _ in 0..8 { rt.frame(0.05); }
        assert!(
            (rt.state.rail["timeline"].offset() - scrolled).abs() < 0.5,
            "streaming growth that still fits does not move the reader: {} vs {scrolled}",
            rt.state.rail["timeline"].offset()
        );
        assert!(rt.state.first_prompt_sessions.contains("s"), "the anchor stays");
        assert!(rt.state.prompt_anchors["s"].suspended, "still suspended");
        assert!(spacer(&rt).is_some());

        wheel_by(&mut rt, -5000.0);
        for _ in 0..8 { rt.frame(0.05); }
        assert!(
            (rt.state.rail["timeline"].offset() - held).abs() < 1.0,
            "returning lands on the anchor: {} vs {held}",
            rt.state.rail["timeline"].offset()
        );
        assert_first_message_at_top(&rt);
        settle_scroll(&mut rt);
        assert!(rt.state.rail["timeline"].first_hold.is_some(), "hold re-armed");
        assert_first_message_at_top(&rt);
    }

    #[test]
    fn suspended_anchor_releases_when_the_reply_outgrows_while_scrolled_away() {
        let mut rt = start();
        open_first_prompt(&mut rt);
        let held = rt.state.rail["timeline"].first_hold.as_ref().map(|(_, a)| *a).expect("held");
        wheel_by(&mut rt, 300.0);
        for _ in 0..4 { rt.frame(0.05); }
        let scrolled = rt.state.rail["timeline"].offset();
        assert!(scrolled < held - 1.0);
        assert!(rt.state.prompt_anchors["s"].suspended);

        rt.update(|s, _| {
            let mut v = s.model.view.take().unwrap();
            v.messages.push(crate::model::message_of(&json!({"id": "long", "seq": 5, "role": "assistant",
                "parts": [{"type": "text", "text": "more output\n".repeat(400)}]})));
            s.model.view = Some(v);
            s.model.bump();
        });
        for _ in 0..10 { rt.frame(0.05); }
        assert!(!rt.state.first_prompt_sessions.contains("s"), "anchor released");
        assert!(!rt.state.prompt_anchors.contains_key("s"), "anchor removed");
        assert!(spacer(&rt).is_none(), "spacer removed with the anchor");
        let m = &rt.state.rail["timeline"];
        assert!(
            (m.offset() - scrolled).abs() < 1.0,
            "reader's offset kept: {} vs {scrolled}",
            m.offset()
        );
        assert!(
            !rt.state.timeline_scrolls.borrow().sessions["s"].follow,
            "reader remains detached: {:?}",
            rt.state.timeline_scrolls.borrow().sessions["s"]
        );

        wheel_by(&mut rt, -50000.0);
        for _ in 0..8 { rt.frame(0.05); }
        let m = &rt.state.rail["timeline"];
        assert!(
            (m.offset() - (m.content_h - m.view_h).max(0.0)).abs() < 1.0,
            "at the bottom: {m:?}"
        );
        assert!(
            rt.state.timeline_scrolls.borrow().sessions["s"].follow,
            "scrolling to the end resumes follow: {:?}",
            rt.state.timeline_scrolls.borrow().sessions["s"]
        );
    }

    #[test]
    fn suspended_anchor_releases_at_the_end_when_the_reply_outgrows() {
        let mut rt = start();
        open_first_prompt(&mut rt);
        let held = rt.state.rail["timeline"].first_hold.as_ref().map(|(_, a)| *a).expect("held");
        wheel_by(&mut rt, 300.0);
        for _ in 0..4 { rt.frame(0.05); }
        wheel_by(&mut rt, -5000.0);
        for _ in 0..8 { rt.frame(0.05); }
        assert!((rt.state.rail["timeline"].offset() - held).abs() < 1.0, "back at the end");
        assert!(rt.state.prompt_anchors["s"].suspended, "still suspended before the settle");
        assert!(rt.state.timeline_scrolls.borrow().sessions["s"].follow, "following the end");

        rt.update(|s, _| {
            let mut v = s.model.view.take().unwrap();
            v.messages.push(crate::model::message_of(&json!({"id": "long", "seq": 5, "role": "assistant",
                "parts": [{"type": "text", "text": "more output\n".repeat(400)}]})));
            s.model.view = Some(v);
            s.model.bump();
        });
        for _ in 0..10 { rt.frame(0.05); }
        let m = &rt.state.rail["timeline"];
        assert!(!rt.state.first_prompt_sessions.contains("s"), "anchor released");
        assert!(spacer(&rt).is_none(), "spacer gone");
        assert!(m.offset() > held + 1.0, "the view follows the bottom: {m:?}");
        assert!((m.offset() - (m.content_h - m.view_h).max(0.0)).abs() < 1.0, "at the bottom: {m:?}");
    }

    #[test]
    fn a_wheel_during_the_eased_opening_suspends_and_returning_restores_the_anchor() {
        let mut rt = start();
        rt.update(|s, tx| { app::poll(s, 1.0, tx); });
        rt.frame(0.1);
        rt.update(|s, tx| { app::poll(s, 1.4, tx); });
        rt.frame(0.1);
        rt.update(|s, tx| { app::poll(s, 1.5, tx); });
        rt.frame(0.1);
        assert!(
            rt.state.rail["timeline"].first_animation.as_ref().is_some_and(|(_, done)| !done),
            "the opening is still animating"
        );
        assert!(rt.state.rail["timeline"].offset() > 0.5, "the opening has moved down the timeline");
        wheel_by(&mut rt, 300.0);
        for _ in 0..4 { rt.frame(0.05); }
        assert!(rt.state.first_prompt_sessions.contains("s"), "the anchor survives");
        assert!(rt.state.prompt_anchors["s"].suspended, "a wheel during the opening suspends the anchor");
        assert!(rt.state.rail["timeline"].first_animation.is_none(), "the opening stops");
        let held = rt.state.prompt_anchors["s"].hold.expect("the anchor offset is recorded");
        let scrolled = rt.state.rail["timeline"].offset();
        for _ in 0..8 { rt.frame(0.05); }
        assert!(
            (rt.state.rail["timeline"].offset() - scrolled).abs() < 0.5,
            "the interrupted opening does not yank: {} vs {scrolled}",
            rt.state.rail["timeline"].offset()
        );

        wheel_by(&mut rt, -5000.0);
        for _ in 0..8 { rt.frame(0.05); }
        assert!(
            (rt.state.rail["timeline"].offset() - held).abs() < 1.0,
            "lands on the anchor: {} vs {held}",
            rt.state.rail["timeline"].offset()
        );
        assert_first_message_at_top(&rt);
        settle_scroll(&mut rt);
        assert!(rt.state.rail["timeline"].first_hold.is_some(), "hold re-armed");
        assert_first_message_at_top(&rt);
    }

    #[test]
    fn jump_to_latest_from_scrolled_up_lands_on_the_anchor() {
        let mut rt = start();
        open_first_prompt(&mut rt);
        let held = rt.state.rail["timeline"].first_hold.as_ref().map(|(_, a)| *a).expect("held");
        wheel_by(&mut rt, 300.0);
        for _ in 0..4 { rt.frame(0.05); }
        assert!(rt.state.prompt_anchors["s"].suspended);
        assert!(
            rt.elements().iter().any(|e| e.key.as_deref() == Some("jump-latest")),
            "the jump-to-latest pill shows while scrolled up"
        );
        rt.click("jump-latest");
        for _ in 0..40 { rt.frame(0.05); }
        assert!(
            !rt.elements().iter().any(|e| e.key.as_deref() == Some("jump-latest")),
            "the pill disappears at the anchor"
        );
        assert!(
            (rt.state.rail["timeline"].offset() - held).abs() < 1.0,
            "jump to latest lands on the anchor: {} vs {held}",
            rt.state.rail["timeline"].offset()
        );
        assert_first_message_at_top(&rt);
        settle_scroll(&mut rt);
        assert!(rt.state.rail["timeline"].first_hold.is_some(), "hold re-armed after the jump");
        assert!(!rt.state.prompt_anchors["s"].suspended);
        assert!(
            rt.elements().iter().all(|e| e.key.as_deref() != Some("jump-latest")),
            "the pill stays hidden"
        );
    }

    #[test]
    fn switching_sessions_away_and_back_while_suspended_restores_the_reader_offset() {
        let mut rt = start();
        open_first_prompt(&mut rt);
        let held = rt.state.rail["timeline"].first_hold.as_ref().map(|(_, a)| *a).expect("held");
        wheel_by(&mut rt, 300.0);
        for _ in 0..4 { rt.frame(0.05); }
        let scrolled = rt.state.rail["timeline"].offset();
        assert!(scrolled < held - 1.0);
        assert!(rt.state.prompt_anchors["s"].suspended);
        let history = json!({
            "starting": {"system_prompt": "You are Nexus.", "tools": []},
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "parts": [{"type": "text", "text": "first message"}]},
                {"id": "a1", "seq": 2, "role": "assistant", "parts": [
                    {"type": "tool_call", "id": "c1", "name": "bash", "arguments": "{\"command\":\"ls\"}"}
                ]},
                {"id": "t1", "seq": 3, "role": "tool", "parts": [
                    {"type": "tool_result", "call_id": "c1", "output": "ok"}
                ]},
                {"id": "a2", "seq": 4, "role": "assistant", "parts": [{"type": "text", "text": "Done."}]}
            ],
            "turns": []
        });
        rt.update(|s, _| {
            s.model.sessions.insert("other".into(), crate::model::Session { id: "other".into(), ..Default::default() });
            app::select_session(s, "other".into());
            s.model.apply_history("other", &json!({"messages": [], "turns": []}));
            s.layout.focused_mut().tabs = vec![Tab::Session("other".into())];
        });
        rt.frame(0.1);
        rt.update(|s, _| {
            app::select_session(s, "s".into());
            s.model.apply_history("s", &history);
            s.layout.focused_mut().tabs = vec![Tab::Session("s".into())];
        });
        rt.frame(0.1);
        rt.frame(0.1);
        rt.frame(0.1);
        let after = rt.state.timeline_scrolls.borrow().sessions["s"];
        assert!(
            (after.offset - scrolled).abs() < 1.0 && !after.follow,
            "reader offset restored, not the anchor: {after:?}, expected {scrolled}, held {held}"
        );
        assert!(rt.state.prompt_anchors["s"].suspended, "anchor still suspended");
        assert!(rt.state.rail["timeline"].first_hold.is_none(), "not re-held while scrolled up");
        assert!(spacer(&rt).is_some(), "spacer mounted");
        assert!(
            rt.state.rail["timeline"].offset() < held - 1.0,
            "not at the anchored offset: {} vs {held}",
            rt.state.rail["timeline"].offset()
        );
    }

    #[test]
    fn a_tool_group_grows_and_collapses_without_moving_the_view_after_a_round_trip() {
        let mut rt = start();
        open_first_prompt(&mut rt);
        wheel_by(&mut rt, 300.0);
        for _ in 0..4 { rt.frame(0.05); }
        wheel_by(&mut rt, -5000.0);
        for _ in 0..8 { rt.frame(0.05); }
        settle_scroll(&mut rt);
        let held = rt.state.rail["timeline"].first_hold.as_ref().map(|(_, a)| *a).expect("hold re-armed");
        assert!((rt.state.rail["timeline"].offset() - held).abs() < 1.0);
        assert_first_message_at_top(&rt);

        let mut clocks = 6.0;
        let mut offsets: Vec<f32> = Vec::new();
        for _ in 0..2 {
            rt.update(|s, _| { s.toggle("group:tool:c1"); });
            for _ in 0..24 {
                step(&mut rt, clocks);
                clocks += 0.02;
                assert_first_message_at_top(&rt);
                offsets.push(rt.state.rail["timeline"].offset());
            }
        }
        for offset in &offsets {
            assert!((offset - held).abs() < 1.0, "offset moved to {offset}, held {held}: {offsets:?}");
        }
        assert!(rt.state.first_prompt_sessions.contains("s"), "anchor remains");
        assert_first_message_at_top(&rt);
    }

    fn state_existing(long: bool) -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 800.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.model.apply_snapshot(&json!({"sessions": [{"id": "s"}]}));
        state.model.select(Some("s".into()));
        let mut messages = vec![
            json!({"id": "u1", "seq": 1, "role": "user", "parts": [{"type": "text", "text": "first message"}]}),
            json!({"id": "a1", "seq": 2, "role": "assistant", "parts": [{"type": "text", "text": if long { "answer\n".repeat(200) } else { "Short answer.".to_owned() }}]}),
        ];
        if long {
            messages.push(json!({"id": "u2", "seq": 3, "role": "user", "parts": [{"type": "text", "text": "second message"}]}));
            messages.push(json!({"id": "a2", "seq": 4, "role": "assistant", "parts": [{"type": "text", "text": "answer\n".repeat(200)}]}));
        }
        state.model.apply_history("s", &json!({"messages": messages, "turns": []}));
        state.layout.focused_mut().tabs = vec![Tab::Session("s".into())];
        state.layout.focused_mut().active = Some(0);
        state.conn = Conn::Live;
        state
    }

    fn start_existing(long: bool) -> rune::Runtime<State> {
        let mut rt = rune::Runtime::new(state_existing(long), view, (1200.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(0.1);
        rt
    }

    fn send_second(rt: &mut rune::Runtime<State>) {
        rt.update(|s, tx| {
            s.draft = rune::TextEdit::new("second message");
            crate::compose::send(s, "send", tx);
        });
    }

    fn settle_anchor(rt: &mut rune::Runtime<State>) {
        for i in 0..16 {
            rt.update(|s, tx| { app::poll(s, 1.0 + i as f64 * 0.2, tx); });
            rt.frame(0.05);
        }
        for _ in 0..4 { rt.frame(0.05); }
    }

    fn state_with_earlier_tool() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 800.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.model.apply_snapshot(&json!({"sessions": [{"id": "s"}]}));
        state.model.select(Some("s".into()));
        state.model.apply_history("s", &json!({
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "parts": [{"type": "text", "text": "first message"}]},
                {"id": "a1", "seq": 2, "role": "assistant", "parts": [
                    {"type": "tool_call", "id": "c1", "name": "bash", "arguments": "{\"command\":\"ls\"}"}
                ]},
                {"id": "t1", "seq": 3, "role": "tool", "parts": [
                    {"type": "tool_result", "call_id": "c1", "output": "older output line\n".repeat(400)}
                ]},
                {"id": "a2", "seq": 4, "role": "assistant", "parts": [{"type": "text", "text": "Earlier answer."}]}
            ],
            "turns": []
        }));
        state.layout.focused_mut().tabs = vec![Tab::Session("s".into())];
        state.layout.focused_mut().active = Some(0);
        state.conn = Conn::Live;
        state
    }

    fn start_state(state: State) -> rune::Runtime<State> {
        let mut rt = rune::Runtime::new(state, view, (1200.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(0.1);
        rt
    }

    #[test]
    fn a_suspended_later_anchor_survives_older_messages_prepended_above() {
        let mut rt = start_existing(false);
        send_second(&mut rt);
        settle_anchor(&mut rt);
        let key = rt.state.prompt_anchors["s"].key.clone();
        assert_anchor_at_top(&rt, &key);
        let held = rt.state.rail["timeline"].first_hold.as_ref().map(|(_, a)| *a).expect("held");
        wheel_by(&mut rt, 300.0);
        for _ in 0..4 { rt.frame(0.05); }
        let scrolled = rt.state.rail["timeline"].offset();
        assert!(scrolled < held - 1.0, "reader scrolled up: {scrolled} vs {held}");
        assert!(rt.state.prompt_anchors["s"].suspended);

        rt.update(|s, _| {
            let messages: Vec<_> = (0..40).map(|i| json!({
                "id": format!("old{i}"), "seq": -(i as i64 + 1),
                "role": if i % 2 == 0 { "user" } else { "assistant" },
                "parts": [{"type": "text", "text": format!("older message {i}\n{}", "older line\n".repeat(3))}]
            })).collect();
            s.model.prepend_history("s", &json!({"messages": messages, "turns": [], "more": false}));
            s.model.bump();
        });
        for _ in 0..10 { rt.frame(0.05); }
        assert!(rt.state.first_prompt_sessions.contains("s"), "anchor survives older history above it");
        assert!(rt.state.prompt_anchors["s"].suspended, "still suspended");
        assert!(spacer(&rt).is_some(), "spacer stays mounted");
        assert!((rt.state.rail["timeline"].offset() - scrolled).abs() < 1.0, "reader stays put");

        wheel_by(&mut rt, -100000.0);
        for _ in 0..10 { rt.frame(0.05); }
        assert_anchor_at_top(&rt, &key);
        settle_scroll(&mut rt);
        assert!(rt.state.rail["timeline"].first_hold.is_some(), "hold re-armed after settle");
        assert!(!rt.state.prompt_anchors["s"].suspended, "suspension cleared");
        assert_anchor_at_top(&rt, &key);
    }

    #[test]
    fn a_suspended_later_anchor_survives_an_earlier_row_growing_above_it() {
        let mut rt = start_state(state_with_earlier_tool());
        send_second(&mut rt);
        settle_anchor(&mut rt);
        let key = rt.state.prompt_anchors["s"].key.clone();
        assert_anchor_at_top(&rt, &key);
        let held = rt.state.rail["timeline"].first_hold.as_ref().map(|(_, a)| *a).expect("held");
        wheel_by(&mut rt, 300.0);
        for _ in 0..4 { rt.frame(0.05); }
        let scrolled = rt.state.rail["timeline"].offset();
        assert!(scrolled < held - 1.0, "reader scrolled up: {scrolled} vs {held}");
        assert!(rt.state.prompt_anchors["s"].suspended);

        rt.update(|s, _| {
            s.toggle("group:tool:c1");
            s.open_tools.insert("tool:c1".into());
            s.toggled.insert("tool:c1:all".into());
        });
        let mut clocks = 10.0;
        for _ in 0..60 {
            step(&mut rt, clocks);
            clocks += 0.02;
        }
        let m = &rt.state.rail["timeline"];
        assert!(m.content_h > rt.state.rail["timeline"].view_h * 2.0, "an earlier row grew by more than a viewport: {m:?}");
        assert!(rt.state.first_prompt_sessions.contains("s"), "anchor survives an earlier row growing");
        assert!(rt.state.prompt_anchors["s"].suspended, "still suspended");
        assert!(spacer(&rt).is_some(), "spacer stays mounted");
        assert!((m.offset() - scrolled).abs() < 1.0, "reader stays put");

        wheel_by(&mut rt, -100000.0);
        for _ in 0..10 { rt.frame(0.05); }
        assert_anchor_at_top(&rt, &key);
        settle_scroll(&mut rt);
        assert!(rt.state.rail["timeline"].first_hold.is_some(), "hold re-armed after settle");
        assert!(!rt.state.prompt_anchors["s"].suspended, "suspension cleared");
        assert_anchor_at_top(&rt, &key);
    }

    #[test]
    fn end_and_page_down_return_to_the_anchor_after_a_hand_scroll() {
        let mut rt = start();
        open_first_prompt(&mut rt);
        let held = rt.state.rail["timeline"].first_hold.as_ref().map(|(_, a)| *a).expect("held");
        rt.update(|_, tx| tx.focus("timeline", false));
        rt.frame(0.05);

        wheel_by(&mut rt, 300.0);
        for _ in 0..4 { rt.frame(0.05); }
        assert!(rt.state.prompt_anchors["s"].suspended);
        rt.key(KeyEvent { key: rune::Key::PageDown, mods: rune::Mods::default() });
        for _ in 0..6 { rt.frame(0.05); }
        assert!((rt.state.rail["timeline"].offset() - held).abs() < 1.0, "PageDown returns to the anchor: {} vs {held}", rt.state.rail["timeline"].offset());
        assert_first_message_at_top(&rt);
        settle_scroll(&mut rt);
        assert!(rt.state.rail["timeline"].first_hold.is_some(), "hold re-armed after PageDown");
        assert!(!rt.state.prompt_anchors["s"].suspended);

        wheel_by(&mut rt, 300.0);
        for _ in 0..4 { rt.frame(0.05); }
        assert!(rt.state.prompt_anchors["s"].suspended);
        rt.key(KeyEvent { key: rune::Key::End, mods: rune::Mods::default() });
        for _ in 0..6 { rt.frame(0.05); }
        assert!((rt.state.rail["timeline"].offset() - held).abs() < 1.0, "End returns to the anchor: {} vs {held}", rt.state.rail["timeline"].offset());
        assert_first_message_at_top(&rt);
        settle_scroll(&mut rt);
        assert!(rt.state.rail["timeline"].first_hold.is_some(), "hold re-armed after End");
        assert!(!rt.state.prompt_anchors["s"].suspended);
    }

    #[test]
    fn later_send_at_the_bottom_anchors_that_message_at_the_top() {
        let mut rt = start_existing(false);
        send_second(&mut rt);
        assert!(rt.state.first_prompt_sessions.contains("s"), "a later send at the bottom anchors");
        let key = rt.state.prompt_anchors["s"].key.clone();
        assert!(key.starts_with("pending:"), "anchors the new local row: {key}");
        settle_anchor(&mut rt);
        assert!(spacer(&rt).is_some(), "the anchor has its trailing spacer");
        let view = timeline_e(&rt).rect;
        let m = &rt.state.rail["timeline"];
        let (y, h) = m.users[&key];
        assert!(h > 0.0);
        assert!((y - (view[1] + FIRST_MESSAGE_GAP)).abs() < 1.5, "row {y}, view {view:?}: {m:?}");
        assert!(rt.state.rail["timeline"].first_hold.is_some());
    }

    #[test]
    fn later_send_while_scrolled_up_does_not_anchor() {
        let mut rt = start_existing(true);
        for _ in 0..4 { rt.frame(0.05); }
        rt.update(|s, tx| {
            tx.scroll_to_y("timeline", 0.0);
            tx.release_stick_bottom("timeline");
            s.timeline_scrolls.borrow_mut().sessions.get_mut("s").unwrap().follow = false;
            s.timeline_scrolls.borrow_mut().note_manual("timeline");
        });
        for _ in 0..4 { rt.frame(0.05); }
        let pos = rt.state.timeline_scrolls.borrow().sessions["s"];
        assert!(!pos.follow, "reader is detached: {pos:?}");
        send_second(&mut rt);
        for _ in 0..4 { rt.frame(0.05); }
        assert!(!rt.state.first_prompt_sessions.contains("s"), "detached send is not anchored");
        assert!(!rt.state.prompt_anchors.contains_key("s"));
        assert!(spacer(&rt).is_none(), "no spacer when detached");
    }

    #[test]
    fn anchor_prompt_off_disables_later_anchoring() {
        let mut state = state_existing(false);
        state.anchor_prompt_on = false;
        let mut rt = rune::Runtime::new(state, view, (1200.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(0.1);
        send_second(&mut rt);
        for _ in 0..4 { rt.frame(0.05); }
        assert!(!rt.state.first_prompt_sessions.contains("s"), "setting off: no anchoring");
        assert!(!rt.state.prompt_anchors.contains_key("s"));
        assert!(spacer(&rt).is_none());
    }

    #[test]
    fn automation_approval_reads_frontmatter_and_prompt() {
        let content = "---\ndescription: Run the tests\ncron: \"0 9 * * 1-5\"\nagent: build\nnotify: failures\n---\nRun the unit tests.\nReport failures.\n";
        let args = json!({"action": "create", "name": "morning-tests", "content": content});
        let a = automation_approval(&args);
        assert_eq!(a.summary, "Create automation morning-tests");
        assert_eq!(a.rows, [
            ("Schedule".to_owned(), "cron 0 9 * * 1-5".to_owned()),
            ("Agent".to_owned(), "build".to_owned()),
            ("Notify".to_owned(), "failures".to_owned()),
        ]);
        assert_eq!(a.prompt.as_deref(), Some("Run the unit tests.\nReport failures."));
    }

    #[test]
    fn automation_approval_without_content_is_action_and_name_only() {
        let a = automation_approval(&json!({"action": "delete", "name": "morning-tests"}));
        assert_eq!(a.summary, "Delete automation morning-tests");
        assert!(a.rows.is_empty());
        assert!(a.prompt.is_none());
        let every = automation_approval(&json!({"action": "update", "name": "x", "content": "---\nevery: 30m\nnotify: off\n---\nCheck it.\n"}));
        assert_eq!(every.rows, [
            ("Schedule".to_owned(), "every 30m".to_owned()),
            ("Notify".to_owned(), "off".to_owned()),
        ]);
        assert_eq!(every.prompt.as_deref(), Some("Check it."));
    }
}


#[cfg(test)]
mod footer_details_tests {
    use super::*;
    use crate::rows::Row;

    fn footer_row() -> Row {
        Row::Footer {
            key: "footer:s:1".into(), text: "M · 1 tool · 2s".into(),
            details: vec!["Turn details".into(), "Effort: high".into(), "Speed: 84 tok/s".into()],
            copy: String::new(), copy_all: String::new(),
        }
    }

    #[test]
    fn clicking_the_turn_footer_opens_the_anchored_popover_without_shifting_the_footer() {
        let app = rune::App::new(rune::AppSpec::new("Test", (900.0, 400.0), || unreachable!(), |_, _| rune::el()));
        let state = State::new(app.handle());
        let render = |s: &State, _: &mut rune::Cx<State>| {
            let k = crate::theme::kit(false);
            let t = crate::theme::tokens(false);
            let mut layer = Vec::new();
            let footer = row_view(s, &footer_row(), "s", true, k, &t, false, 900.0, 0);
            turn_details_layer(s, k, &t, &mut layer);
            col().w(900.0).h(400.0).child(col().w_full().h(280.0))
                .child(col().key("footer-host").w_full().child(footer)).children(layer)
        };
        let mut rt = rune::Runtime::new(state, render, (900.0, 400.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let rect_of = |rt: &rune::Runtime<State>, key: &str| rt.elements().iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect);
        let before = rect_of(&rt, "turn-details:footer:s:1-trigger").expect("footer");
        assert!(rect_of(&rt, "turn-details-row:2").is_none(), "closed by default");
        rt.click("turn-details:footer:s:1-trigger");
        rt.frame(0.1);
        assert!(rt.state.turn_details.is_open("footer:s:1"));
        let body = rect_of(&rt, "turn-details-body").expect("popover body");
        assert!(body[0] >= 0.0 && body[0] + body[2] <= 900.0, "inside the window: {body:?}");
        let elements = rt.elements();
        let speed = elements.iter().find(|e| e.key.as_deref() == Some("turn-details-row:2")).expect("speed row");
        assert_eq!(speed.text.as_deref(), Some("Speed: 84 tok/s"));
        assert_eq!(rect_of(&rt, "turn-details:footer:s:1-trigger"), Some(before), "layout does not shift");

        // Moving the pointer away from both the footer and the card closes after the grace period.
        rt.update(|s, tx| { s.turn_details.poll(0.0, tx); });
        rt.pointer_move(10.0, 10.0);
        rt.frame(0.2);
        assert!(rt.state.turn_details.is_open("footer:s:1"), "still open during the move grace");
        rt.update(|s, tx| { if s.turn_details.poll(1.0, tx) { s.ui_version += 1; } });
        rt.frame(0.3);
        assert!(!rt.state.turn_details.is_open("footer:s:1"), "leaving both closes");
        assert!(rect_of(&rt, "turn-details-body").is_none());
    }

    fn texts(rt: &rune::Runtime<State>) -> Vec<String> { rt.elements().iter().filter_map(|e| e.text.as_deref().map(str::to_owned)).collect() }

    /// A finished turn whose summary carries `checks`, rendered as its footer and details popover.
    fn turn_with_checks(checks: serde_json::Value) -> rune::Runtime<State> {
        let app = rune::App::new(rune::AppSpec::new("Test", (900.0, 400.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.model.apply_snapshot(&serde_json::json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0}],
            "sessions": [{"id": "s", "project_id": "p", "title": "T", "status": "idle", "model": "x/m"}],
            "running": [], "approvals": [], "questions": []
        }));
        s.model.select(Some("s".into()));
        s.model.apply_history("s", &serde_json::json!({
            "messages": [
                {"id": "u1", "seq": 1, "role": "user", "created": 100.0, "parts": [{"type": "text", "text": "hi"}]},
                {"id": "a1", "seq": 2, "role": "assistant", "created": 112.0, "parts": [{"type": "text", "text": "done"}]}
            ],
            "turns": [{
                "id": "t", "status": "completed", "started": 100.0, "finished": 112.0, "start_seq": 0,
                "requests": [{"model": "x/m", "effort": "high", "status": "completed", "started": 100.0, "finished": 112.0,
                    "usage": {"input": 2000, "cached": 1000, "output": 100, "reasoning": 10}, "output_tps": 10.0}],
                "checks": checks
            }]
        }));
        let render = |s: &State, _: &mut rune::Cx<State>| {
            let rows = crate::rows::build(&s.model, s.model.view.as_ref().unwrap(), &|r: &str| r.to_owned(), &std::collections::HashSet::new(), "24h");
            let footer = rows.into_iter().find(|r| matches!(r, Row::Footer { .. })).expect("footer row");
            let (k, t) = (crate::theme::kit(false), crate::theme::tokens(false));
            let mut layer = Vec::new();
            let footer = row_view(s, &footer, "s", true, k, t, false, 900.0, 0);
            turn_details_layer(s, k, t, &mut layer);
            col().w(900.0).h(400.0).child(col().w_full().h(200.0)).child(col().w_full().child(footer)).children(layer)
        };
        let mut rt = rune::Runtime::new(s, render, (900.0, 400.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt
    }

    #[test]
    fn recorded_checks_show_only_that_the_code_changed_and_only_in_the_details() {
        let failed: Vec<serde_json::Value> = (0..11).map(|i| serde_json::json!({
            "name": if i == 0 { "cargo check" } else { "check" },
            "also": ["fmt"], "result": if i == 0 { "failed" } else { "passed" }, "reason": if i == 0 { "exit 101" } else { "" },
            "command": "cargo check", "directory": "/r", "commit": "9f2c000011112222", "dirty": true,
            "finished": 111.0, "stale": i == 0
        })).collect();
        for (checks, changed) in [
            (serde_json::json!({"status": "ran", "checks": failed}), true),
            (serde_json::json!({"status": "ran", "checks": failed[1..]}), false),
            (serde_json::json!({"status": "none", "checks": []}), false),
        ] {
            let mut rt = turn_with_checks(checks);
            let footer = texts(&rt);
            assert!(footer.iter().any(|x| x.starts_with("x/m · 2.0Ki · 100o · 10r · 50%c · 12s")), "time and cost still show: {footer:?}");
            assert!(!footer.iter().any(|x| x.to_lowercase().contains("check") || x.contains("changed since")), "{footer:?}");
            rt.click("turn-details:footer:s:1-trigger");
            rt.frame(0.1);
            let shown = texts(&rt);
            assert!(shown.iter().any(|x| x == "Effort: high"), "{shown:?}");
            assert!(shown.iter().any(|x| x == "Reasoning: 10 tokens"), "{shown:?}");
            assert!(shown.iter().any(|x| x == "Cached input: 1.0K tokens (50%)"), "{shown:?}");
            assert!(shown.iter().any(|x| x == "Speed: 10 tok/s"), "{shown:?}");
            assert_eq!(shown.iter().any(|x| x == "Code changed since checks ran"), changed, "{shown:?}");
            for what in ["cargo check", "no checks", "failed", "passed", "+", "$ ", "in /r", "commit "] {
                assert!(!shown.iter().any(|x| x.to_lowercase().contains(what)), "{what}: {shown:?}");
            }
        }
    }

    #[test]
    fn leaving_both_the_footer_and_popover_closes_after_the_grace_period() {
        let app = rune::App::new(rune::AppSpec::new("Test", (900.0, 400.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        let mut tx = Tx::default();
        s.turn_details.poll(10.0, &mut tx);
        s.turn_details.toggle("footer:s:1", vec!["Turn details".into(), "Speed: 84 tok/s".into()]);
        assert!(s.turn_details.is_open("footer:s:1"));

        // Moving from the footer into the card keeps it open.
        s.turn_details.footer_hover("footer:s:1", false, &mut tx);
        s.turn_details.card_hover(true, &mut tx);
        assert!(!s.turn_details.poll(10.3, &mut tx));
        assert!(s.turn_details.is_open("footer:s:1"));

        // Leaving the card too closes after the grace period, not before.
        s.turn_details.card_hover(false, &mut tx);
        assert!(!s.turn_details.poll(10.4, &mut tx));
        assert!(s.turn_details.is_open("footer:s:1"));
        assert!(s.turn_details.poll(10.65, &mut tx));
        assert!(!s.turn_details.is_open("footer:s:1"));
    }
}

#[cfg(test)]
mod text_link_tests {
    use super::*;

    fn busy_state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (1200.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.project = Some("p".into());
        s.model.projects.insert("p".into(), crate::model::Project { id: "p".into(), path: "/work/demo".into(), ..Default::default() });
        for i in 0..1600 {
            let mut ses = crate::model::Session::default();
            ses.id = format!("s{i}");
            ses.project_id = "p".into();
            ses.directory = format!("/work/demo/wt/{i}");
            s.model.sessions.insert(ses.id.clone(), ses);
        }
        s.open_tools.insert("read".into());
        s.toggled.insert("read:all".into());
        s
    }

    #[test]
    fn read_row_builds_the_root_list_once_for_two_thousand_lines() {
        let s = busy_state();
        let out = (1..=2000).map(|i| format!("{i:6}\t/tmp/a.txt")).collect::<Vec<_>>().join("\n");
        let tool = ToolItem { key: "read".into(), id: "id".into(), name: "read".into(), args: "{}".into(), state: ToolState::Done,
            output: Some(out.clone()), diff: None, media: Vec::new(), sidechain: None, duration: None, fork_id: None, live: false };
        let before = crate::markdown_links::root_list_builds();
        let _ = tool_row(&s, &tool, 1200.0, crate::theme::kit(false), crate::theme::tokens(false));
        assert_eq!(crate::markdown_links::root_list_builds(), before + 1, "the root list is built once per row, not once per line");
    }

    #[test]
    fn phone_tool_rows_attach_no_text_links() {
        let mut s = busy_state();
        s.phone_layout.set(true);
        let render = |s: &State, _: &mut rune::Cx<State>| {
            let out = "     1\t/tmp/a.txt\n";
            let tool = ToolItem { key: "read".into(), id: "id".into(), name: "read".into(), args: "{}".into(), state: ToolState::Done,
                output: Some(out.to_owned()), diff: None, media: Vec::new(), sidechain: None, duration: None, fork_id: None, live: false };
            tool_row(s, &tool, 390.0, crate::theme::kit(false), crate::theme::tokens(false))
        };
        let mut rt = rune::Runtime::new(s, render, (390.0, 844.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("/tmp/a.txt").is_none(), "phone rows must not link paths");
    }
}
