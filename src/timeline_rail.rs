//! The timeline's message rail and scroll bar (NSH `turn-rail.ts` and the rail in `timeline.tsx`; the TUI's
//! `draw_turn_rail`). The geometry is pure so the rules are tested without a window; `view` draws the rail
//! from what the timeline measured (`Measure`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use rune::{Anim, Color, Curve, Easing, Live, Phase, Tx, el, row, text};

use crate::app::State;
use crate::theme::Tokens;

const MIN_BAND: f32 = 8.0;
/// How long the scroll bar stays after a scroll, then fades, then goes (theme `scrollbar_visible_ms`, `scrollbar_fade_ms`).
pub const VISIBLE: f64 = 1.0;
pub const FADE: f64 = 0.4;
/// The gutter the rail and scroll bar draw in, and its inset from the window edge.
pub const RAIL_W: f32 = 20.0;
const RAIL_INSET: f32 = 2.0;
/// The thumb at rest and under the pointer; fully rounded, centred in the gutter.
const THUMB: f32 = 3.6;
const THUMB_HOVER: f32 = 6.0;
const TRACK: f32 = 4.0;
/// The rail's visible-range band.
const BAND: f32 = 6.0;
/// A grouped dot; a multi-member dot is slightly larger and carries its count.
const DOT: f32 = 6.0;
/// CSS `transition: width 120ms ease, background-color 120ms ease` for the timeline's own bar and rail.
const EASE: Anim = Anim::new(Curve::tween(0.12, Easing::EASE));
const KEPT: usize = 256;

/// A bar or mark width centred in the rail gutter.
fn across(w: f32) -> f32 { (RAIL_W - w) / 2.0 }

/// What one timeline's layout reported, in window points. Sections are rel. to nothing: `top` of a user row is
/// its window y, turned into content coordinates against `content_y`.
#[derive(Clone, Debug, Default)]
pub struct Measure {
    pub view_y: f32,
    pub view_h: f32,
    pub content_y: f32,
    pub content_h: f32,
    pub first_spacer: f32,
    pub first_animation: Option<(String, bool)>,
    pub first_motion: Option<(f64, f32)>,
    /// While a first prompt is held at the top of the timeline: its session and the offset it
    /// holds. `None` during the initial eased scroll, after it is released, and for every later prompt.
    pub first_hold: Option<(String, f32)>,
    /// Set when the reply outgrew the viewport and released the anchor: the next layout lands
    /// the viewport on the bottom again and re-arms following it.
    pub first_follow: bool,
    /// User rows by key: window y and height.
    pub users: HashMap<String, (f32, f32)>,
    /// When the offset last changed (seconds), for the scroll bar's life.
    pub scrolled_at: f64,
    /// Whether the message rail (rather than the quiet scroll bar) is drawn for this timeline.
    pub rail_shown: std::cell::Cell<bool>,
}

impl Measure {
    /// How far the content is scrolled.
    pub fn offset(&self) -> f32 { (self.view_y - self.content_y).max(0.0) }
}

/// A user row as the rail sees it.
pub struct UserRow<'a> {
    pub key: &'a str,
    pub n: u32,
    pub text: &'a str,
    /// Content coordinates.
    pub top: f32,
    pub height: f32,
}

#[derive(Debug, PartialEq)]
pub struct RailMark { pub key: String, pub n: u32, pub text: String, pub top: f32, pub seen: bool }

#[derive(Debug, PartialEq)]
pub struct RailLayout { pub band_top: f32, pub band_h: f32, pub marks: Vec<RailMark> }

/// The rail's marks and viewport band, or `None` below two user messages or on a track too short for a mark.
pub fn layout(users: &[UserRow], total: f32, scroll: f32, view_h: f32, track_h: f32) -> Option<RailLayout> {
    if track_h < 3.0 || users.len() < 2 { return None; }
    let span = total.max(view_h).max(1.0);
    let at = |line: f32| ((line * track_h / span).floor()).clamp(0.0, track_h - 1.0);
    let scroll = scroll.max(0.0);
    let view = view_h.max(0.0);
    let band_top = at(scroll);
    let band_end = band_top.max(at(scroll + (view - 1.0).max(0.0)));
    let band_h = track_h.min(MIN_BAND.max(band_end - band_top + 1.0));
    let marks = users.iter().map(|u| RailMark {
        key: u.key.to_owned(), n: u.n, text: u.text.to_owned(), top: at(u.top),
        seen: u.top < scroll + view && u.top + u.height > scroll,
    }).collect();
    Some(RailLayout { band_top: band_top.min(track_h - band_h), band_h, marks })
}

/// Marks closer than this many track points (a dot's hit height) share one dot.
pub const GROUP_GAP: f32 = 14.0;

/// One dot on the rail: every mark that collides at this spot, in timeline order, with none dropped.
#[derive(Debug, PartialEq)]
pub struct RailGroup { pub top: f32, pub seen: bool, pub members: Vec<RailMark> }

impl RailGroup {
    pub fn count(&self) -> usize { self.members.len() }

    /// A single member reads `#n · first line`; several read `3 messages · #4–#6`.
    pub fn label(&self) -> String {
        match self.members.as_slice() {
            [one] => label(one.n, &one.text),
            [first, .., last] => format!("{} messages · #{}–#{}", self.members.len(), first.n, last.n),
            [] => String::new(),
        }
    }
}

/// Coalesce marks (in track order) whose rows fall within `gap` of the group's first mark.
pub fn group_marks(marks: Vec<RailMark>, gap: f32) -> Vec<RailGroup> {
    let mut groups: Vec<RailGroup> = Vec::new();
    for mark in marks {
        match groups.last_mut() {
            Some(g) if mark.top - g.top < gap => {
                g.seen |= mark.seen;
                g.members.push(mark);
            }
            _ => groups.push(RailGroup { top: mark.top, seen: mark.seen, members: vec![mark] }),
        }
    }
    groups
}

/// The destination list a multi-member dot opens: its label, and each member's (key, label).
#[derive(Clone, Debug, PartialEq)]
pub struct DotList { pub scope: String, pub label: String, pub members: Vec<(String, String)>, pub idx: usize }

/// Move the list selection by `delta`, clamped to the members.
pub fn step_list(idx: usize, delta: i32, len: usize) -> usize {
    if len == 0 { return 0; }
    (idx as i32 + delta).clamp(0, len as i32 - 1) as usize
}

/// Jump the timeline to a user row and leave the live tail.
pub fn jump_to(s: &mut State, scope: &str, key: &str, tx: &mut Tx) {
    s.timeline_scrolls.borrow_mut().detach(scope);
    tx.release_stick_bottom(scope.to_owned());
    tx.scroll_into_view_in(scope.to_owned(), key.to_owned());
}

/// Activate a dot: one member jumps straight to it; several open the destination list.
pub fn activate(s: &mut State, scope: &str, label: String, members: Vec<(String, String)>, tx: &mut Tx) {
    match members.as_slice() {
        [(key, _)] => { let key = key.clone(); jump_to(s, scope, &key, tx); }
        [] => {}
        _ => { s.dot_list = Some(DotList { scope: scope.to_owned(), label, members, idx: 0 }); tx.instant(); tx.focus("dot-list", false); }
    }
}

fn dot_list_key(s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    let Some(l) = s.dot_list.as_mut() else { return false };
    match ev.key {
        rune::Key::Down => { l.idx = step_list(l.idx, 1, l.members.len()); true }
        rune::Key::Up => { l.idx = step_list(l.idx, -1, l.members.len()); true }
        rune::Key::Escape => { s.dot_list = None; tx.instant(); true }
        rune::Key::Enter => {
            if let Some(l) = s.dot_list.take() {
                tx.instant();
                if let Some((key, _)) = l.members.get(l.idx) { jump_to(s, &l.scope, key, tx); }
            }
            true
        }
        _ => false,
    }
}

/// The open destination list, as a dialog.
pub fn dot_list_dialog(s: &State, k: &rune_kit::Kit, t: &Tokens, layer: &mut Vec<rune::El>) {
    use rune::{col, row, text};
    let Some(l) = &s.dot_list else { return };
    let mut list = col().w_full().gap(1.0);
    for (i, (key, label)) in l.members.iter().enumerate() {
        let (scope, target) = (l.scope.clone(), key.clone());
        let line = row().key(format!("dot-choice:{key}")).w_full().min_h(32.0).px(12.0).gap(8.0).center_y().radius(3.0)
            .role("button").label(label.clone())
            .child(text(label.clone()).font(crate::ui::BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
            .on_press(move |s: &mut State, tx: &mut Tx| { s.dot_list = None; tx.instant(); jump_to(s, &scope, &target, tx); });
        list = list.child(if i == l.idx { line.fill(t.row_selected) } else { line.hover_fill(t.hover) });
    }
    let count = l.members.len();
    let footer = crate::dialog_footer::bar(t, Some("↑↓ move · enter jump · esc close"), vec![
        text(format!("{count} messages")).font(crate::ui::META).color(t.muted),
    ]);
    rune_kit::Dialog::new("dot-list", l.label.clone()).open(true).width(520.0).fit()
        .on_close(|s: &mut State| s.dot_list = None)
        .child(col().w_full().px(16.0).gap(8.0).key("dot-list").focusable(true).on_key(dot_list_key).child(list))
        .footer(footer)
        .build(k, layer);
}

/// The track: put the conversation at track row `y` in the middle of the viewport.
pub fn scrub_top(y: f32, track_h: f32, total: f32, view_h: f32) -> Option<f32> {
    if total <= view_h || track_h <= 0.0 { return None; }
    let row = y.floor().clamp(0.0, track_h - 1.0);
    let line = (row * total / track_h).floor().min(total - 1.0);
    Some((line - (view_h / 2.0).floor()).clamp(0.0, total - view_h))
}

/// One page toward `up` (0.9 of the viewport), clamped to the scrollable range.
pub fn page_top(offset: f32, up: bool, total: f32, view_h: f32) -> f32 {
    let max = (total - view_h).max(0.0);
    let step = (view_h * 0.9).max(MIN_BAND);
    (if up { offset - step } else { offset + step }).clamp(0.0, max)
}

/// `#n · first line`, at most 48 characters with an ellipsis (the TUI's tooltip).
pub fn label(n: u32, text: &str) -> String {
    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    let full: Vec<char> = format!("#{n} · {first}").chars().collect();
    if full.len() <= 48 { full.into_iter().collect() } else { full[..47].iter().collect::<String>() + "…" }
}

/// The previous or next user row from `current`; with no selection, next starts at the first (NSH's
/// `adjacentUser`).
pub fn adjacent_user(keys: &[String], current: Option<&str>, delta: i32) -> Option<String> {
    if keys.is_empty() { return None; }
    let index = current.and_then(|c| keys.iter().position(|k| k == c)).map_or(-1, |i| i as i32);
    let target = index + delta;
    (target >= 0).then(|| keys.get(target as usize)).flatten().cloned()
}

/// `turn.prev` / `turn.next`: select the adjacent user row and reveal it (NSH's `turnNav`).
pub fn step_turn(s: &mut State, sid: &str, delta: i32, tx: &mut Tx) {
    let keys = {
        let Some(v) = s.model.view.as_ref().filter(|v| v.session_id == sid) else { return };
        let name = |r: &str| s.model_name(r);
        let rows = crate::rows::build(&s.model, v, &name, &s.folded, s.time_format());
        rows.iter().filter_map(|r| match r { crate::rows::Row::User { key, .. } => Some((*key).to_owned()), _ => None }).collect::<Vec<_>>()
    };
    let Some(key) = adjacent_user(&keys, s.turn_cursor.get(sid).map(String::as_str), delta) else { return };
    s.turn_cursor.insert(sid.to_owned(), key.clone());
    tx.scroll_into_view_in("timeline", key);
}

/// The scroll bar thumb (top, height) and its opacity, while it shows: `None` when off, nothing to scroll, or
/// not scrolled lately.
pub fn scroll_bar(m: &Measure, now: f64) -> Option<(f32, f32, f32)> {
    let (view, content) = (m.view_h, m.content_h);
    if view <= 0.0 || content <= view { return None; }
    let age = now - m.scrolled_at;
    let opacity = if age < VISIBLE { 1.0 } else if age < VISIBLE + FADE { 0.35 } else { return None };
    let thumb = (view * view / content).round().max(MIN_BAND);
    let travel = (view - thumb).max(0.0);
    let top = (travel * m.offset().min(content - view) / (content - view).max(1.0)).round();
    Some((top, thumb, opacity))
}

/// Move the rail band and scroll-bar thumb through their live values from a layout pass, without
/// re-running the view. Marks keep content coordinates, so only the band and thumb follow the scroll.
pub fn sync_live(m: &Measure, scope: &str) {
    let mo = motion(scope);
    if m.view_h >= 3.0 {
        let span = m.content_h.max(m.view_h).max(1.0);
        let at = |line: f32| (line * m.view_h / span).floor().clamp(0.0, m.view_h - 1.0);
        let scroll = m.offset().max(0.0);
        let view = m.view_h.max(0.0);
        let band_top = at(scroll);
        let band_end = band_top.max(at(scroll + (view - 1.0).max(0.0)));
        let band_h = m.view_h.min(MIN_BAND.max(band_end - band_top + 1.0));
        let band = [across(BAND), band_top.min(m.view_h - band_h), BAND, band_h];
        mo.band_target.set(band);
        if !mo.dragging.get() { mo.band.set(band); }
    }
    let (view, content) = (m.view_h, m.content_h);
    if view > 0.0 && content > view {
        let len = (view * view / content).round().max(MIN_BAND);
        let travel = (view - len).max(0.0);
        let top = (travel * m.offset().min(content - view) / (content - view).max(1.0)).round();
        let hovered = mo.hovered.get();
        let dragging = mo.dragging.get();
        let w = if hovered || dragging { THUMB_HOVER } else { THUMB };
        let rect = [across(w), top, w, len];
        mo.thumb_target.set(rect);
        if !dragging { mo.thumb.set(rect); }
    }
}

fn thumb_fill(t: &Tokens, hovered: bool, dragging: bool) -> Color {
    if dragging { t.scrollbar.mix(t.muted, 0.55) } else if hovered { t.scrollbar.mix(t.muted, 0.28) } else { t.scrollbar }
}

fn track_fill(t: &Tokens, hovered: bool, dragging: bool) -> Color {
    if hovered || dragging { t.scrollbar.alpha(0.24) } else { Color::TRANSPARENT }
}

fn band_fill(t: &Tokens, hovered: bool) -> Color {
    t.text.alpha(if hovered { 0.12 } else { 0.10 })
}

fn band_drag_fill(t: &Tokens) -> Color {
    t.text.alpha(0.15)
}

/// What a timeline's bar and rail keep across commits: the presented rects, fills and pointer state.
struct Motion {
    thumb: Live<[f32; 4]>,
    thumb_target: Cell<[f32; 4]>,
    thumb_fill: Live<Color>,
    track_fill: Live<Color>,
    band: Live<[f32; 4]>,
    band_target: Cell<[f32; 4]>,
    band_fill: Live<Color>,
    hovered: Cell<bool>,
    dragging: Cell<bool>,
}

thread_local! {
    static MOTIONS: RefCell<HashMap<(u64, String), Rc<Motion>>> = RefCell::new(HashMap::new());
}

fn motion(scope: &str) -> Rc<Motion> {
    let id = (rune::current_runtime_id(), scope.to_owned());
    MOTIONS.with(|all| {
        let mut all = all.borrow_mut();
        if all.len() >= KEPT && !all.contains_key(&id) {
            all.retain(|_, m| Rc::strong_count(m) > 1);
            if all.len() >= KEPT { all.clear(); }
        }
        all.entry(id).or_insert_with(|| Rc::new(Motion {
            thumb: Live::new([across(THUMB), 0.0, THUMB, MIN_BAND]),
            thumb_target: Cell::new([across(THUMB), 0.0, THUMB, MIN_BAND]),
            thumb_fill: Live::new(Color::TRANSPARENT),
            track_fill: Live::new(Color::TRANSPARENT),
            band: Live::new([across(BAND), 0.0, BAND, MIN_BAND]),
            band_target: Cell::new([across(BAND), 0.0, BAND, MIN_BAND]),
            band_fill: Live::new(Color::TRANSPARENT),
            hovered: Cell::new(false),
            dragging: Cell::new(false),
        })).clone()
    })
}

fn hover_handler(mo: Rc<Motion>, t: Tokens) -> impl Fn(bool, &mut Tx) + 'static {
    move |inside, tx| {
        mo.hovered.set(inside);
        let w = if inside || mo.dragging.get() { THUMB_HOVER } else { THUMB };
        let mut g = mo.thumb_target.get();
        g[0] = across(w);
        g[2] = w;
        mo.thumb_target.set(g);
        mo.thumb.set(g);
        mo.thumb_fill.set(thumb_fill(&t, inside, mo.dragging.get()));
        mo.track_fill.set(track_fill(&t, inside, mo.dragging.get()));
        mo.band_fill.set(band_fill(&t, inside));
        tx.live_only();
    }
}

fn thumb_drag(mo: Rc<Motion>, viewport: String, t: Tokens, offset: f32, max: f32, travel: f32, len: f32) -> impl Fn(&mut rune::Drag, &mut Tx) + 'static {
    move |d, tx| match d.phase {
        Phase::Down => {
            mo.dragging.set(true);
            d.data = offset;
            let g = [across(THUMB_HOVER), mo.thumb_target.get()[1], THUMB_HOVER, len];
            mo.thumb_target.set(g);
            mo.thumb.snap(g);
            mo.thumb_fill.set(thumb_fill(&t, true, true));
            mo.track_fill.set(track_fill(&t, true, true));
            tx.live_only();
        }
        Phase::Move => {
            let scrolled = if max > 0.0 && travel > 0.0 { (d.data + d.dy * max / travel).clamp(0.0, max) } else { 0.0 };
            let top = if max > 0.0 { travel * scrolled / max } else { 0.0 };
            let g = [across(THUMB_HOVER), top, THUMB_HOVER, len];
            mo.thumb_target.set(g);
            mo.thumb.snap(g);
            tx.scroll_to_y(viewport.clone(), scrolled);
        }
        Phase::Up => {
            mo.dragging.set(false);
            let inside = mo.hovered.get();
            mo.thumb_fill.set(thumb_fill(&t, inside, false));
            mo.track_fill.set(track_fill(&t, inside, false));
            mo.band_fill.set(band_fill(&t, inside));
            tx.live_only();
        }
    }
}

fn track_drag(mo: Rc<Motion>, viewport: String, t: Tokens, offset: f32, max: f32, travel: f32, len: f32, band: bool) -> impl Fn(&mut rune::Drag, &mut Tx) + 'static {
    move |d, tx| match d.phase {
        Phase::Down => {
            mo.dragging.set(true);
            d.data = offset;
            let width = if band { BAND } else { THUMB_HOVER };
            let g = [across(width), mo.thumb_target.get()[1], width, len];
            if band { mo.band_target.set(g); mo.band.snap(g); mo.band_fill.set(band_drag_fill(&t)); } else { mo.thumb_target.set(g); mo.thumb.snap(g); }
            mo.thumb_fill.set(thumb_fill(&t, true, true));
            mo.track_fill.set(track_fill(&t, true, true));
            tx.live_only();
        }
        Phase::Move => {
            let scrolled = if max > 0.0 && travel > 0.0 { (d.data + d.dy * max / travel).clamp(0.0, max) } else { 0.0 };
            let top = if max > 0.0 { travel * scrolled / max } else { 0.0 };
            let width = if band { BAND } else { THUMB_HOVER };
            let g = [across(width), top, width, len];
            if band { mo.band_target.set(g); mo.band.snap(g); } else { mo.thumb_target.set(g); mo.thumb.snap(g); }
            tx.scroll_to_y(viewport.clone(), scrolled);
        }
        Phase::Up => {
            mo.dragging.set(false);
            let inside = mo.hovered.get();
            mo.thumb_fill.set(thumb_fill(&t, inside, false));
            mo.track_fill.set(track_fill(&t, inside, false));
            mo.band_fill.set(band_fill(&t, inside));
            tx.live_only();
        }
    }
}

fn page_press(viewport: String, offset: f32, top: f32, len: f32, total: f32, view_h: f32) -> impl Fn(&mut Tx) + 'static {
    move |tx: &mut Tx| {
        let y = tx.press_point().map_or(top + len + 1.0, |p| p.y);
        let up = y < top;
        if !up && y <= top + len { return; }
        tx.scroll_to_y(viewport.clone(), page_top(offset, up, total, view_h));
    }
}

fn live_rect(el: rune::El, live: Live<[f32; 4]>, reduced: bool) -> rune::El {
    if reduced { el.live_rect(&live) } else { el.live_rect(live.smooth_with(EASE)) }
}

fn live_fill(el: rune::El, live: Live<Color>, reduced: bool) -> rune::El {
    if reduced { el.live_fill(&live) } else { el.live_fill(live.smooth_with(EASE)) }
}

/// The quiet scroll bar, in place of the rail.
pub fn bar_el(m: &Measure, scope: &str, t: &Tokens, now: f64, reduced: bool) -> Option<rune::El> {
    let (top, len, opacity) = scroll_bar(m, now)?;
    let mo = motion(scope);
    let (total, view) = (m.content_h, m.view_h);
    let offset = m.offset();
    let max = (total - view).max(0.0);
    let travel = (view - len).max(0.0);
    let hovered = mo.hovered.get();
    let dragging = mo.dragging.get();
    let w = if hovered || dragging { THUMB_HOVER } else { THUMB };
    let rect = [across(w), top, w, len];
    mo.thumb_target.set(rect);
    if !dragging { mo.thumb.set(rect); }
    mo.thumb_fill.set(thumb_fill(t, hovered, dragging));
    mo.track_fill.set(track_fill(t, hovered, dragging));

    let track = live_fill(
        el().key("timeline-scrollbar-track").w(TRACK).pin(None, Some(0.0), Some(across(TRACK)), Some(0.0)).radius(TRACK / 2.0),
        mo.track_fill.clone(), reduced,
    );
    let mut thumb = live_fill(
        el().key("timeline-scrollbar-thumb").w(THUMB).h(len).absolute(across(THUMB), top).radius(THUMB_HOVER / 2.0)
            .role("button").label("Scroll bar thumb"),
        mo.thumb_fill.clone(), reduced,
    );
    thumb = live_rect(thumb, mo.thumb.clone(), reduced);
    thumb = thumb.on_press(rune::TxHandler::any(|_| {})).on_drag_any(thumb_drag(mo.clone(), scope.to_owned(), *t, offset, max, travel, len));

    let press = page_press(scope.to_owned(), offset, top, len, total, view);
    Some(el().key("timeline-scrollbar").w(RAIL_W).pin(None, Some(0.0), Some(RAIL_INSET), Some(0.0)).opacity(opacity)
        .role("button").label("Scroll bar")
        .on_hover_change_any(hover_handler(mo.clone(), *t))
        .on_press(rune::TxHandler::any(press))
        .on_drag_any(track_drag(mo, scope.to_owned(), *t, offset, max, travel, len, false))
        .child(track)
        .child(thumb))
}

/// The message rail: a soft visible-range band, rounded marks and the track, drawn over the timeline.
pub fn rail_el(m: &Measure, rows: &[UserRow], scope: &str, t: &Tokens, reduced: bool) -> Option<rune::El> {
    let track_h = m.view_h;
    let rl = layout(rows, m.content_h, m.offset(), m.view_h, track_h)?;
    let mo = motion(scope);
    let (total, view) = (m.content_h, m.view_h);
    let offset = m.offset();
    let max = (total - view).max(0.0);
    let travel = (view - rl.band_h).max(0.0);
    let hovered = mo.hovered.get();
    let dragging = mo.dragging.get();
    let band = [across(BAND), rl.band_top, BAND, rl.band_h];
    mo.band_target.set(band);
    if !dragging { mo.band.set(band); }
    if !dragging { mo.band_fill.set(band_fill(t, hovered)); }
    mo.track_fill.set(track_fill(t, hovered, dragging));

    let track = live_fill(
        el().key("turn-rail-track").w(TRACK).pin(None, Some(0.0), Some(across(TRACK)), Some(0.0)).radius(TRACK / 2.0),
        mo.track_fill.clone(), reduced,
    );
    let mut band_el = live_fill(
        el().key("turn-rail-band").w(BAND).h(rl.band_h).absolute(across(BAND), rl.band_top).radius(BAND / 2.0),
        mo.band_fill.clone(), reduced,
    );
    band_el = live_rect(band_el, mo.band.clone(), reduced);

    let mut rail = el().key("turn-rail").w(RAIL_W).pin(None, Some(0.0), Some(RAIL_INSET), Some(0.0))
        .role("button").label("Message rail")
        .on_hover_change_any(hover_handler(mo.clone(), *t))
        .on_press(rune::TxHandler::any(page_press(scope.to_owned(), offset, rl.band_top, rl.band_h, total, view)))
        .on_drag_any(track_drag(mo, scope.to_owned(), *t, offset, max, travel, rl.band_h, true))
        .child(track)
        .child(band_el);
    for group in group_marks(rl.marks, GROUP_GAP) {
        let viewport = scope.to_owned();
        let tip = group.label();
        let count = group.count();
        let color = if group.seen { t.accent } else { t.faint };
        let mut dot = el().w(DOT).h(DOT).radius(DOT / 2.0).fill(color);
        if count > 1 { dot = dot.w(DOT + 4.0).h(DOT + 4.0).radius((DOT + 4.0) / 2.0); }
        let first_text = group.members.first().map(|m| m.text.clone()).unwrap_or_default();
        let first_n = group.members.first().map_or(0, |m| m.n);
        let words = if count == 1 { format!("#{} · {}", first_n, first_text.split_whitespace().collect::<Vec<_>>().join(" ")) } else { tip.clone() };
        let mut remaining = words.as_str();
        let mut lines = Vec::new();
        while !remaining.is_empty() && lines.len() < 3 {
            let end = remaining.char_indices().nth(42).map_or(remaining.len(), |(i, _)| i);
            let cut = if end < remaining.len() { remaining[..end].rfind(' ').filter(|&i| i > 0).unwrap_or(end) } else { end };
            lines.push(remaining[..cut].trim().to_owned());
            remaining = remaining[cut..].trim_start();
        }
        if !remaining.is_empty() { if let Some(last) = lines.last_mut() { last.push('…'); } }
        let accessible = if count > 1 { format!("{tip}. Opens a list of {count} destinations") } else { tip.clone() };
        let members: Vec<(String, String)> = group.members.iter().map(|m| (m.key.clone(), label(m.n, &m.text))).collect();
        let id = group.members[0].key.clone();
        let mut hit = el().key(format!("rail-mark:{id}")).w(RAIL_W).h(14.0).pin(None, Some((group.top - 3.0).max(0.0)), Some(0.0), None)
            .center_y().justify_center().radius(3.0).fill(Color::TRANSPARENT).hover_fill(t.row_selected.alpha(0.55))
            .hover_group_pointer()
            .role("button").label(accessible).help(lines.first().cloned().unwrap_or_default()).help_side(rune::Side::Left);
        if !reduced { hit = hit.hover_motion(EASE, EASE); }
        for line in lines.iter().skip(1) { hit = hit.help_row(line.clone()); }
        let mut stack = row().w(RAIL_W).h(DOT + 4.0).gap(2.0).center_y().justify_end().pr(2.0);
        if count > 1 {
            stack = stack.child(text(count.to_string()).font(crate::ui::META).color(t.muted));
        }
        stack = stack.child(dot);
        rail = rail.child(hit.child(stack)
            .on_press(move |s: &mut State, tx: &mut Tx| activate(s, &viewport, tip.clone(), members.clone(), tx)));
    }
    Some(rail)
}

/// The rail overlay of the timeline `scope` (`viewport` is the scroll viewport's key), if it shows.
pub fn view(s: &State, scope: &str, viewport: &str, users: &[(String, u32, String)], t: &Tokens) -> Option<rune::El> {
    if !s.rail_on { return None; }
    let m = s.rail.get(scope)?;
    let rows: Vec<UserRow> = users.iter().filter_map(|(key, n, text)| {
        let (y, h) = *m.users.get(key)?;
        Some(UserRow { key, n: *n, text, top: y - m.content_y, height: h })
    }).collect();
    if rows.len() < users.len() { return None; }
    let _ = viewport;
    rail_el(m, &rows, scope, t, s.system_reduced_motion.get())
}

/// The quiet scroll bar, in place of the rail.
pub fn bar(s: &State, scope: &str, t: &Tokens) -> Option<rune::El> {
    if !s.scrollbar_on { return None; }
    bar_el(s.rail.get(scope)?, scope, t, s.now, s.system_reduced_motion.get())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime, ScrollSpec, col};
    use std::cell::Cell as StdCell;

    fn users(tops: &[f32]) -> Vec<UserRow<'static>> {
        tops.iter().enumerate().map(|(i, &top)| UserRow { key: "k", n: i as u32 + 1, text: "t", top, height: 40.0 }).collect()
    }

    #[test]
    fn the_rail_needs_two_user_messages_and_a_track() {
        assert_eq!(layout(&users(&[0.0]), 500.0, 0.0, 300.0, 300.0), None);
        assert_eq!(layout(&users(&[0.0, 100.0]), 500.0, 0.0, 300.0, 2.0), None);
        assert!(layout(&users(&[0.0, 100.0]), 500.0, 0.0, 300.0, 300.0).is_some());
    }

    #[test]
    fn marks_band_and_seen_follow_the_scroll() {
        // 1000 pt of content in a 200 pt view on a 200 pt track: one track row per 5 pt.
        let u = users(&[0.0, 400.0, 900.0]);
        let r = layout(&u, 1000.0, 380.0, 200.0, 200.0).unwrap();
        assert_eq!(r.marks.iter().map(|m| m.top).collect::<Vec<_>>(), [0.0, 80.0, 180.0]);
        assert_eq!(r.marks.iter().map(|m| m.seen).collect::<Vec<_>>(), [false, true, false]);
        assert_eq!((r.band_top, r.band_h), (76.0, 40.0));
        // The band keeps a minimum height and stays on the track at the end.
        let r = layout(&u, 100_000.0, 99_800.0, 200.0, 200.0).unwrap();
        assert_eq!(r.band_h, MIN_BAND);
        assert_eq!(r.band_top, 192.0);
    }

    fn mark(key: &str, n: u32, top: f32, seen: bool) -> RailMark {
        RailMark { key: key.into(), n, text: format!("message {n}"), top, seen }
    }

    #[test]
    fn colliding_marks_share_one_dot_and_keep_every_member() {
        let g = group_marks(vec![mark("a", 1, 0.0, false), mark("b", 2, 4.0, false), mark("c", 3, 9.0, true), mark("d", 4, 40.0, false)], GROUP_GAP);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].count(), 3);
        assert_eq!(g[0].members.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
        assert!(g[0].seen, "a group is seen when any member is");
        assert_eq!(g[1].count(), 1);
        assert!(!g[1].seen);
    }

    #[test]
    fn a_group_is_labelled_with_its_count_and_range() {
        let g = group_marks(vec![mark("a", 4, 0.0, false), mark("b", 5, 2.0, false), mark("c", 6, 3.0, false), mark("z", 9, 90.0, false)], GROUP_GAP);
        assert_eq!(g[0].label(), "3 messages · #4–#6");
        assert_eq!(g[1].label(), "#9 · message 9");
    }

    #[test]
    fn grouping_does_not_chain_across_the_gap() {
        // Each mark is within the gap of the previous one, but the group is measured from its first mark.
        let g = group_marks(vec![mark("a", 1, 0.0, false), mark("b", 2, 8.0, false), mark("c", 3, 16.0, false)], GROUP_GAP);
        assert_eq!(g.iter().map(RailGroup::count).collect::<Vec<_>>(), [2, 1]);
    }

    #[test]
    fn the_list_selection_stays_on_its_members() {
        assert_eq!(step_list(0, -1, 3), 0);
        assert_eq!(step_list(0, 1, 3), 1);
        assert_eq!(step_list(2, 1, 3), 2);
        assert_eq!(step_list(0, 1, 0), 0);
    }

    #[test]
    fn turn_stepping_walks_the_user_rows_and_starts_at_the_first() {
        let keys: Vec<String> = ["u0", "u1", "u2"].iter().map(|k| k.to_string()).collect();
        assert_eq!(adjacent_user(&keys, None, 1).as_deref(), Some("u0"));
        assert_eq!(adjacent_user(&keys, None, -1), None);
        assert_eq!(adjacent_user(&keys, Some("u1"), 1).as_deref(), Some("u2"));
        assert_eq!(adjacent_user(&keys, Some("u1"), -1).as_deref(), Some("u0"));
        assert_eq!(adjacent_user(&keys, Some("u2"), 1), None);
        assert_eq!(adjacent_user(&keys, Some("u0"), -1), None);
        assert_eq!(adjacent_user(&[], None, 1), None);
    }

    #[test]
    fn the_track_scrubs_to_the_middle_of_the_view() {
        assert_eq!(scrub_top(100.0, 200.0, 1000.0, 200.0), Some(400.0));
        assert_eq!(scrub_top(0.0, 200.0, 1000.0, 200.0), Some(0.0));
        assert_eq!(scrub_top(199.0, 200.0, 1000.0, 200.0), Some(800.0));
        assert_eq!(scrub_top(50.0, 200.0, 200.0, 200.0), None);
    }

    #[test]
    fn track_clicks_page_toward_the_click() {
        assert_eq!(page_top(100.0, false, 1000.0, 200.0), 280.0);
        assert_eq!(page_top(100.0, true, 1000.0, 200.0), 0.0);
        assert_eq!(page_top(790.0, false, 1000.0, 200.0), 800.0);
    }

    #[test]
    fn labels_use_the_first_line_and_cut_at_48() {
        assert_eq!(label(3, "\n  fix the bug\nmore"), "#3 · fix the bug");
        let l = label(12, &"x".repeat(80));
        assert_eq!(l.chars().count(), 48);
        assert!(l.ends_with('…'));
    }

    #[test]
    fn the_scroll_bar_shows_after_a_scroll_then_fades_and_goes() {
        let m = Measure { view_y: 100.0, view_h: 200.0, content_y: -100.0, content_h: 1000.0, scrolled_at: 10.0, ..Measure::default() };
        // 200 of 800 scrolled: thumb 40, travel 160, a quarter along.
        assert_eq!(scroll_bar(&m, 10.5), Some((40.0, 40.0, 1.0)));
        assert_eq!(scroll_bar(&m, 11.2).map(|b| b.2), Some(0.35));
        assert_eq!(scroll_bar(&m, 12.0), None);
        let fits = Measure { content_h: 150.0, ..m };
        assert_eq!(scroll_bar(&fits, 10.5), None);
    }

    struct RailApp { m: Measure, rows: Vec<UserRow<'static>>, reduced: bool }

    fn rail_view(s: &RailApp, _: &mut rune::Cx<RailApp>) -> rune::El {
        rune::col().size(220.0, 200.0).child(rail_el(&s.m, &s.rows, "timeline", crate::theme::tokens(true), s.reduced).unwrap())
    }

    fn rail_app(reduced: bool) -> RailApp {
        RailApp {
            m: Measure { view_y: 0.0, view_h: 200.0, content_y: 0.0, content_h: 1000.0, ..Measure::default() },
            rows: vec![
                UserRow { key: "u0", n: 1, text: "first question", top: 10.0, height: 40.0 },
                UserRow { key: "u1", n: 2, text: "second question", top: 20.0, height: 40.0 },
                UserRow { key: "u2", n: 3, text: "third question", top: 500.0, height: 40.0 },
            ],
            reduced,
        }
    }

    #[test]
    fn every_dot_is_a_labelled_button_in_the_accessibility_tree() {
        let mut rt = Runtime::new(rail_app(false), rail_view, (220.0, 200.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let tree = rt.accessibility_tree();
        let node = |key: &str| tree.nodes.iter().find(|(_, n)| n.author_id() == Some(key)).map(|(_, n)| n).expect(key);
        let grouped = node("rail-mark:u0");
        assert_eq!(grouped.role(), rune::rune_a11y::Role::Button);
        assert_eq!(grouped.label().as_deref(), Some("2 messages · #1–#2. Opens a list of 2 destinations"));
        let single = node("rail-mark:u2");
        assert_eq!(single.role(), rune::rune_a11y::Role::Button);
        assert_eq!(single.label().as_deref(), Some("#3 · third question"));
    }

    #[test]
    fn reduced_motion_skips_the_dot_hover_animation() {
        let hover_after = |reduced: bool, frames: usize| {
            let mut rt = Runtime::new(rail_app(reduced), rail_view, (220.0, 200.0), Env::new(true, 1.0));
            rt.frame(0.0);
            let dot = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("rail-mark:u2")).unwrap().rect;
            rt.pointer_move(dot[0] + dot[2] / 2.0, dot[1] + dot[3] / 2.0);
            for f in 0..frames { rt.frame(0.05 + f as f64 / 60.0); }
            rt.elements().into_iter().find(|e| e.key.as_deref() == Some("rail-mark:u2")).unwrap().hover
        };
        let reduced = hover_after(true, 1);
        assert!((reduced - 1.0).abs() < 0.01, "reduced motion jumps straight to the hover state: {reduced}");
        let early = hover_after(false, 1);
        assert!(early < 0.95, "the dot's hover fades in over 120 ms: {early}");
        let settled = hover_after(false, 16);
        assert!((settled - 1.0).abs() < 0.01, "the animated hover settles: {settled}");
    }

    struct BarApp {
        m: Measure,
        reduced: bool,
        scroll: Rc<StdCell<f32>>,
    }

    fn bar_view(s: &BarApp, _: &mut rune::Cx<BarApp>) -> rune::El {
        let scroll = s.scroll.clone();
        let bar = bar_el(&s.m, "scroll", crate::theme::tokens(true), 10.5, s.reduced).unwrap();
        col().size(220.0, 200.0)
            .child(col().key("scroll").w(200.0).h(200.0).scroll(ScrollSpec::default())
                .on_scroll_offset(move |p| scroll.set(p.offset[1]))
                .child(col().w_full().h(1000.0)))
            .child(bar)
    }

    fn bar_app() -> BarApp {
        BarApp {
            m: Measure { view_y: 0.0, view_h: 200.0, content_y: -100.0, content_h: 1000.0, scrolled_at: 10.0, ..Measure::default() },
            reduced: false,
            scroll: Rc::new(StdCell::new(0.0)),
        }
    }

    fn key(rt: &Runtime<BarApp>, key: &str) -> rune::ElementInfo {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).expect(key)
    }

    fn settle(rt: &mut Runtime<BarApp>) {
        for f in 1..=12 {
            rt.frame(10.0 + f as f64 / 60.0);
        }
    }

    #[test]
    fn the_bar_thumb_widens_under_the_pointer() {
        let app = bar_app();
        let mut rt = Runtime::new(app, bar_view, (220.0, 200.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        let rest = key(&rt, "timeline-scrollbar-thumb").rect;
        assert!((rest[2] - THUMB).abs() < 0.5, "rest width: {rest:?}");
        rt.pointer_move(rest[0] + rest[2] / 2.0, 100.0);
        rt.frame(10.0);
        settle(&mut rt);
        let hover = key(&rt, "timeline-scrollbar-thumb").rect;
        assert!((hover[2] - THUMB_HOVER).abs() < 0.5, "hover width: {hover:?}");
        assert!(hover[0] < rest[0], "the thumb grows left from its right edge: {rest:?} -> {hover:?}");
    }

    #[test]
    fn dragging_the_thumb_moves_it_one_to_one_and_scrolls() {
        let app = bar_app();
        let mut rt = Runtime::new(app, bar_view, (220.0, 200.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        let thumb = key(&rt, "timeline-scrollbar-thumb").rect;
        let (x, y) = (thumb[0] + thumb[2] / 2.0, thumb[1] + thumb[3] / 2.0);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.frame(10.0);
        rt.pointer_move(x, y + 40.0);
        rt.frame(10.0 + 1.0 / 60.0);
        let moved = key(&rt, "timeline-scrollbar-thumb").rect;
        assert!(moved[1] > thumb[1] + 30.0, "thumb followed the pointer: {thumb:?} -> {moved:?}");
        // 40 pt down the 160 pt travel is 200 pt of the 800 pt range, from 100 to 300.
        assert!((rt.state.scroll.get() - 300.0).abs() < 1.0, "scroll: {}", rt.state.scroll.get());
        rt.pointer_up(x, y + 40.0);
        rt.frame(10.0 + 2.0 / 60.0);
    }

    #[test]
    fn clicking_the_track_pages_toward_the_click() {
        let app = bar_app();
        let mut rt = Runtime::new(app, bar_view, (220.0, 200.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        // The thumb starts at 20 and is 40 long; a press below it pages down.
        rt.pointer_move(203.0, 150.0);
        rt.pointer_down(203.0, 150.0);
        rt.pointer_up(203.0, 150.0);
        rt.frame(10.0 + 1.0 / 60.0);
        assert!((rt.state.scroll.get() - 280.0).abs() < 1.0, "scroll: {}", rt.state.scroll.get());
    }
}
