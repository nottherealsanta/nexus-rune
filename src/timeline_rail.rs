//! The timeline's turn-dot rail and hover-only scroll bar (the TUI's `draw_turn_rail` and
//! `draw_scroll_bar`). The geometry is pure so the rules are tested without a window; `view` draws
//! the rail from what the timeline measured (`Measure`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use rune::{Anim, Color, Curve, Easing, Live, Phase, Tx, el};

use crate::app::State;
use crate::theme::Tokens;

const MIN_BAND: f32 = 8.0;
/// The scroll bar gutter, inset from the window edge, and the dot column left of it.
const SCROLL_W: f32 = 12.0;
const SCROLL_INSET: f32 = 2.0;
pub const DOT_COL_W: f32 = 16.0;
pub const DOT_COL_INSET: f32 = 14.0;
/// The rounded line: its track, and the thumb at rest and under the pointer / drag.
const THUMB: f32 = 2.0;
const THUMB_HOVER: f32 = 5.0;
const TRACK: f32 = 2.0;
/// The dot column: evenly spaced, centred in the viewport, compressed then windowed.
pub const DOT_MAX_SPACING: f32 = 11.0;
pub const DOT_MIN_SPACING: f32 = 6.0;
/// The column's maximum share of the viewport height.
pub const DOT_SPAN: f32 = 0.6;
const DOT_CURRENT: f32 = 7.0;
const DOT_ADJACENT: f32 = 5.0;
const DOT_OTHER: f32 = 4.0;
const DOT_HOVER: f32 = 9.0;
const DOT_HIT_MAX: f32 = 12.0;
/// CSS `transition: width 120ms ease, background-color 120ms ease` for the dot hover and thumb.
const EASE: Anim = Anim::new(Curve::tween(0.12, Easing::EASE));
/// The scroll bar's fade in and out.
const BAR_EASE: Anim = Anim::new(Curve::tween(0.15, Easing::EASE));
const KEPT: usize = 256;

/// A width centred in the scroll bar gutter.
fn across_scroll(w: f32) -> f32 { (SCROLL_W - w) / 2.0 }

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
    /// holds. `None` during the initial eased scroll, while suspended by a hand scroll, after it is
    /// released, and for every later prompt.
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

/// A user-side input as the rail sees it.
pub struct UserRow<'a> {
    pub key: &'a str,
    pub text: &'a str,
    /// Content coordinates.
    pub top: f32,
    pub height: f32,
}

#[derive(Debug, PartialEq)]
pub struct RailMark {
    pub key: String,
    pub text: String,
    /// Dot centre, in points from the top of the viewport.
    pub y: f32,
    pub size: f32,
    pub current: bool,
    /// Alpha at the windowed ends of a long column; 1.0 for the whole column.
    pub fade: f32,
}

#[derive(Debug, PartialEq)]
pub struct RailLayout { pub current: usize, pub marks: Vec<RailMark> }

/// The input whose turn contains the middle of the viewport: the last row starting at or above it.
pub fn current_turn(users: &[UserRow], scroll: f32, view_h: f32) -> usize {
    if users.is_empty() { return 0; }
    let mid = scroll + view_h.max(0.0) * 0.5;
    let mut current = 0;
    for (i, u) in users.iter().enumerate() {
        if u.top <= mid { current = i; } else { break; }
    }
    current
}

/// The dot column: one dot per user-side input, evenly spaced and vertically centred in the
/// viewport. A long column compresses its spacing, then windows around the current turn and
/// fades the ends; it never groups turns.
pub fn layout(users: &[UserRow], scroll: f32, view_h: f32) -> Option<RailLayout> {
    if users.len() < 2 || view_h < 24.0 { return None; }
    let n = users.len();
    let current = current_turn(users, scroll, view_h);
    let max_span = view_h * DOT_SPAN;
    let mut spacing = DOT_MAX_SPACING;
    if (n - 1) as f32 * spacing > max_span {
        spacing = (max_span / (n - 1) as f32).max(DOT_MIN_SPACING);
    }
    let fits = (n - 1) as f32 * spacing <= max_span + 0.01;
    let count = if fits {
        n
    } else {
        ((max_span / DOT_MIN_SPACING).floor() as usize + 1).clamp(2, n)
    };
    if !fits { spacing = DOT_MIN_SPACING; }
    let start = if count >= n { 0 } else { current.saturating_sub(count / 2).min(n - count) };
    let end = start + count;
    let center = view_h / 2.0;
    let mid = (start + end - 1) as f32 / 2.0;
    let windowed = count < n;
    let marks = (start..end).map(|i| {
        let u = &users[i];
        let size = if i == current {
            DOT_CURRENT
        } else if i.abs_diff(current) == 1 {
            DOT_ADJACENT
        } else {
            DOT_OTHER
        };
        let fade = if !windowed || i == current {
            1.0
        } else if i == start || i == end - 1 {
            0.35
        } else if i == start + 1 || i == end - 2 {
            0.7
        } else {
            1.0
        };
        RailMark {
            key: u.key.to_owned(),
            text: u.text.to_owned(),
            y: (center + (i as f32 - mid) * spacing).round(),
            size,
            current: i == current,
            fade,
        }
    }).collect();
    Some(RailLayout { current, marks })
}

/// Jump the timeline to a user row and leave the live tail.
pub fn jump_to(s: &mut State, scope: &str, key: &str, tx: &mut Tx) {
    s.timeline_scrolls.borrow_mut().detach(scope);
    tx.release_stick_bottom(scope.to_owned());
    tx.scroll_into_view_in(scope.to_owned(), key.to_owned());
}

/// One page toward `up` (0.9 of the viewport), clamped to the scrollable range.
pub fn page_top(offset: f32, up: bool, total: f32, view_h: f32) -> f32 {
    let max = (total - view_h).max(0.0);
    let step = (view_h * 0.9).max(MIN_BAND);
    (if up { offset - step } else { offset + step }).clamp(0.0, max)
}

/// The first line of a message, at most 48 characters with an ellipsis. No turn numbers.
pub fn excerpt(text: &str) -> String {
    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    let full: Vec<char> = first.chars().collect();
    if full.len() <= 48 { full.into_iter().collect() } else { full[..47].iter().collect::<String>() + "…" }
}

/// The hover tooltip's wrapped excerpt (up to three lines of about 42 characters).
pub fn excerpt_lines(text: &str) -> Vec<String> {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut remaining = words.as_str();
    let mut lines = Vec::new();
    while !remaining.is_empty() && lines.len() < 3 {
        let end = remaining.char_indices().nth(42).map_or(remaining.len(), |(i, _)| i);
        let cut = if end < remaining.len() { remaining[..end].rfind(' ').filter(|&i| i > 0).unwrap_or(end) } else { end };
        lines.push(remaining[..cut].trim().to_owned());
        remaining = remaining[cut..].trim_start();
    }
    if !remaining.is_empty() {
        if let Some(last) = lines.last_mut() { last.push('…'); }
    }
    lines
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

/// Every user-side input in the timeline, in order: typed messages, steers, `via Manager`
/// messages and queued messages once delivered. One dot per row.
pub fn rail_users(rows: &[crate::rows::Row]) -> Vec<(String, String)> {
    rows.iter().filter_map(|r| match r {
        crate::rows::Row::User { key, text, .. } => Some(((*key).to_owned(), text.clone())),
        _ => None,
    }).collect()
}

/// The scroll bar thumb's (top, height), or `None` when there is nothing to scroll.
fn bar_geometry(m: &Measure) -> Option<(f32, f32)> {
    let (view, content) = (m.view_h, m.content_h);
    if view <= 0.0 || content <= view { return None; }
    let thumb = (view * view / content).round().max(MIN_BAND);
    let travel = (view - thumb).max(0.0);
    let top = (travel * m.offset().min(content - view) / (content - view).max(1.0)).round();
    Some((top, thumb))
}

/// Move the scroll-bar thumb through its live value from a layout pass, without re-running the view.
pub fn sync_live(m: &Measure, scope: &str) {
    let mo = motion(scope);
    if let Some((top, len)) = bar_geometry(m) {
        let hovered = mo.hovered.get();
        let dragging = mo.dragging.get();
        let w = if hovered || dragging { THUMB_HOVER } else { THUMB };
        let rect = [across_scroll(w), top, w, len];
        mo.thumb_target.set(rect);
        if !dragging { mo.thumb.set(rect); }
    }
}

fn thumb_fill(t: &Tokens, hovered: bool, dragging: bool) -> Color {
    if dragging { t.scrollbar.mix(t.muted, 0.55) } else if hovered { t.scrollbar.mix(t.muted, 0.28) } else { t.scrollbar }
}

fn track_fill(t: &Tokens, hovered: bool, dragging: bool) -> Color {
    if hovered || dragging { t.scrollbar.alpha(0.55) } else { t.scrollbar.alpha(0.35) }
}

/// What a timeline's scroll bar keeps across commits: the presented rects, fills and pointer state.
struct Motion {
    thumb: Live<[f32; 4]>,
    thumb_target: Cell<[f32; 4]>,
    thumb_fill: Live<Color>,
    track_fill: Live<Color>,
    opacity: Live<f32>,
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
            thumb: Live::new([across_scroll(THUMB), 0.0, THUMB, MIN_BAND]),
            thumb_target: Cell::new([across_scroll(THUMB), 0.0, THUMB, MIN_BAND]),
            thumb_fill: Live::new(Color::TRANSPARENT),
            track_fill: Live::new(Color::TRANSPARENT),
            opacity: Live::new(0.0),
            hovered: Cell::new(false),
            dragging: Cell::new(false),
        })).clone()
    })
}

fn hover_handler(mo: Rc<Motion>, t: Tokens) -> impl Fn(bool, &mut Tx) + 'static {
    move |inside, tx| {
        mo.hovered.set(inside);
        let shown = inside || mo.dragging.get();
        mo.opacity.set(if shown { 1.0 } else { 0.0 });
        let w = if shown { THUMB_HOVER } else { THUMB };
        let mut g = mo.thumb_target.get();
        g[0] = across_scroll(w);
        g[2] = w;
        mo.thumb_target.set(g);
        mo.thumb.set(g);
        mo.thumb_fill.set(thumb_fill(&t, inside, mo.dragging.get()));
        mo.track_fill.set(track_fill(&t, inside, mo.dragging.get()));
        tx.live_only();
    }
}

fn thumb_drag(mo: Rc<Motion>, viewport: String, t: Tokens, offset: f32, max: f32, travel: f32, len: f32) -> impl Fn(&mut rune::Drag, &mut Tx) + 'static {
    move |d, tx| match d.phase {
        Phase::Down => {
            mo.dragging.set(true);
            d.data = offset;
            mo.opacity.set(1.0);
            let g = [across_scroll(THUMB_HOVER), mo.thumb_target.get()[1], THUMB_HOVER, len];
            mo.thumb_target.set(g);
            mo.thumb.snap(g);
            mo.thumb_fill.set(thumb_fill(&t, true, true));
            mo.track_fill.set(track_fill(&t, true, true));
            tx.live_only();
        }
        Phase::Move => {
            let scrolled = if max > 0.0 && travel > 0.0 { (d.data + d.dy * max / travel).clamp(0.0, max) } else { 0.0 };
            let top = if max > 0.0 { travel * scrolled / max } else { 0.0 };
            let g = [across_scroll(THUMB_HOVER), top, THUMB_HOVER, len];
            mo.thumb_target.set(g);
            mo.thumb.snap(g);
            tx.scroll_to_y(viewport.clone(), scrolled);
        }
        Phase::Up => {
            mo.dragging.set(false);
            let inside = mo.hovered.get();
            mo.opacity.set(if inside { 1.0 } else { 0.0 });
            mo.thumb_fill.set(thumb_fill(&t, inside, false));
            mo.track_fill.set(track_fill(&t, inside, false));
            tx.live_only();
        }
    }
}

fn track_drag(mo: Rc<Motion>, viewport: String, t: Tokens, offset: f32, max: f32, travel: f32, len: f32) -> impl Fn(&mut rune::Drag, &mut Tx) + 'static {
    move |d, tx| match d.phase {
        Phase::Down => {
            mo.dragging.set(true);
            d.data = offset;
            mo.opacity.set(1.0);
            let g = [across_scroll(THUMB_HOVER), mo.thumb_target.get()[1], THUMB_HOVER, len];
            mo.thumb_target.set(g);
            mo.thumb.snap(g);
            mo.thumb_fill.set(thumb_fill(&t, true, true));
            mo.track_fill.set(track_fill(&t, true, true));
            tx.live_only();
        }
        Phase::Move => {
            let scrolled = if max > 0.0 && travel > 0.0 { (d.data + d.dy * max / travel).clamp(0.0, max) } else { 0.0 };
            let top = if max > 0.0 { travel * scrolled / max } else { 0.0 };
            let g = [across_scroll(THUMB_HOVER), top, THUMB_HOVER, len];
            mo.thumb_target.set(g);
            mo.thumb.snap(g);
            tx.scroll_to_y(viewport.clone(), scrolled);
        }
        Phase::Up => {
            mo.dragging.set(false);
            let inside = mo.hovered.get();
            mo.opacity.set(if inside { 1.0 } else { 0.0 });
            mo.thumb_fill.set(thumb_fill(&t, inside, false));
            mo.track_fill.set(track_fill(&t, inside, false));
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

/// The hover-only scroll bar: a thin rounded line with a thumb, drawn only while the pointer is
/// over its gutter or while dragging, fading in and out over 150 ms.
pub fn bar_el(m: &Measure, scope: &str, t: &Tokens, reduced: bool) -> Option<rune::El> {
    let (top, len) = bar_geometry(m)?;
    let mo = motion(scope);
    let (total, view) = (m.content_h, m.view_h);
    let offset = m.offset();
    let max = (total - view).max(0.0);
    let travel = (view - len).max(0.0);
    let hovered = mo.hovered.get();
    let dragging = mo.dragging.get();
    let shown = hovered || dragging;
    mo.opacity.set(if shown { 1.0 } else { 0.0 });
    let w = if shown { THUMB_HOVER } else { THUMB };
    let rect = [across_scroll(w), top, w, len];
    mo.thumb_target.set(rect);
    if !dragging { mo.thumb.set(rect); }
    mo.thumb_fill.set(thumb_fill(t, hovered, dragging));
    mo.track_fill.set(track_fill(t, hovered, dragging));

    let track = live_fill(
        el().key("timeline-scrollbar-track").w(TRACK).pin(None, Some(0.0), Some(across_scroll(TRACK)), Some(0.0)).radius(TRACK / 2.0),
        mo.track_fill.clone(), reduced,
    );
    let mut thumb = live_fill(
        el().key("timeline-scrollbar-thumb").w(THUMB).h(len).absolute(across_scroll(THUMB), top).radius(THUMB_HOVER / 2.0)
            .role("button").label("Scroll bar thumb"),
        mo.thumb_fill.clone(), reduced,
    );
    thumb = live_rect(thumb, mo.thumb.clone(), reduced);
    thumb = thumb.on_press(rune::TxHandler::any(|_| {})).on_drag_any(thumb_drag(mo.clone(), scope.to_owned(), *t, offset, max, travel, len));

    let press = page_press(scope.to_owned(), offset, top, len, total, view);
    let mut line = el().key("timeline-scrollbar-line").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(track).child(thumb);
    line = if reduced { line.live_opacity(&mo.opacity) } else { line.live_opacity(mo.opacity.smooth_with(BAR_EASE)) };
    // The gutter stays hit-testable while the line is faded out, so hovering can reveal it.
    Some(el().key("timeline-scrollbar").w(SCROLL_W).pin(None, Some(0.0), Some(SCROLL_INSET), Some(0.0))
        .role("button").label("Scroll bar")
        .on_hover_change_any(hover_handler(mo.clone(), *t))
        .on_press(rune::TxHandler::any(press))
        .on_drag_any(track_drag(mo, scope.to_owned(), *t, offset, max, travel, len))
        .child(line))
}

/// The turn rail: a centred column of dots just left of the scroll bar gutter, with no grouping
/// and no numbers.
pub fn rail_el(m: &Measure, rows: &[UserRow], scope: &str, t: &Tokens, reduced: bool) -> Option<rune::El> {
    let rl = layout(rows, m.offset(), m.view_h)?;
    let spacing = if rl.marks.len() > 1 { (rl.marks[1].y - rl.marks[0].y).abs() } else { DOT_MAX_SPACING };
    let hit_h = spacing.clamp(4.0, DOT_HIT_MAX);
    let mut rail = el().key("turn-rail").w(DOT_COL_W).pin(None, Some(0.0), Some(DOT_COL_INSET), Some(0.0));
    for mark in rl.marks {
        let viewport = scope.to_owned();
        let key = mark.key.clone();
        let tip = excerpt(&mark.text);
        let lines = excerpt_lines(&mark.text);
        let base = if mark.current { t.highlight } else if mark.size >= DOT_ADJACENT { t.secondary } else { t.muted };
        let color = base.alpha(mark.fade);
        let mut dot = el().key(format!("rail-dot:{}", mark.key)).w(mark.size).h(mark.size).radius(mark.size / 2.0).fill(color);
        if !reduced { dot = dot.group_scale(DOT_HOVER / mark.size); }
        let mut hit = el().key(format!("rail-mark:{}", mark.key)).w(DOT_COL_W).h(hit_h)
            .absolute(0.0, (mark.y - hit_h / 2.0).round())
            .justify_center().center_y()
            .fill(Color::TRANSPARENT).hover_fill(t.row_selected.alpha(0.55))
            .hover_group_pointer()
            .role("button").label(tip).help(lines.first().cloned().unwrap_or_default()).help_side(rune::Side::Left);
        if !reduced { hit = hit.hover_motion(EASE, EASE); }
        for line in lines.iter().skip(1) { hit = hit.help_row(line.clone()); }
        hit = hit.on_press(move |s: &mut State, tx: &mut Tx| jump_to(s, &viewport, &key, tx));
        rail = rail.child(hit.child(dot));
    }
    Some(rail)
}

/// The turn rail of the timeline `scope` (`viewport` is the scroll viewport's key), if it shows.
pub fn view(s: &State, scope: &str, viewport: &str, users: &[(String, String)], t: &Tokens) -> Option<rune::El> {
    if !s.rail_on { return None; }
    let m = s.rail.get(scope)?;
    let rows: Vec<UserRow> = users.iter().filter_map(|(key, text)| {
        let (y, h) = *m.users.get(key)?;
        Some(UserRow { key, text, top: y - m.content_y, height: h })
    }).collect();
    if rows.len() < users.len() { return None; }
    let _ = viewport;
    rail_el(m, &rows, scope, t, s.system_reduced_motion.get())
}

/// The hover-only scroll bar.
pub fn bar(s: &State, scope: &str, t: &Tokens) -> Option<rune::El> {
    if !s.scrollbar_on { return None; }
    bar_el(s.rail.get(scope)?, scope, t, s.system_reduced_motion.get())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime, ScrollSpec, col};
    use std::cell::Cell as StdCell;

    fn rows(specs: &[(&'static str, &'static str, f32)]) -> Vec<UserRow<'static>> {
        specs.iter().map(|(key, text, top)| UserRow { key, text, top: *top, height: 40.0 }).collect()
    }

    #[test]
    fn the_rail_needs_two_user_inputs_and_a_tall_enough_view() {
        let one = rows(&[("a", "one", 0.0)]);
        let two = rows(&[("a", "one", 0.0), ("b", "two", 100.0)]);
        assert_eq!(layout(&one, 0.0, 300.0), None);
        assert_eq!(layout(&two, 0.0, 20.0), None);
        assert!(layout(&two, 0.0, 300.0).is_some());
    }

    #[test]
    fn dots_are_evenly_spaced_and_centred_in_the_view() {
        let u = rows(&[("a", "one", 0.0), ("b", "two", 100.0), ("c", "three", 200.0)]);
        let r = layout(&u, 0.0, 200.0).unwrap();
        let ys: Vec<f32> = r.marks.iter().map(|m| m.y).collect();
        assert_eq!(ys, [89.0, 100.0, 111.0]);
        assert_eq!(ys[1] - ys[0], ys[2] - ys[1], "even spacing");
        assert_eq!((ys[0] + ys[2]) / 2.0, 100.0, "centred in the viewport");
    }

    #[test]
    fn the_turn_in_view_is_largest_and_neighbours_step_up() {
        let u = rows(&[("a", "one", 0.0), ("b", "two", 400.0), ("c", "three", 900.0)]);
        let r = layout(&u, 380.0, 200.0).unwrap();
        assert_eq!(r.current, 1);
        assert_eq!(r.marks.iter().map(|m| m.size).collect::<Vec<_>>(), [DOT_ADJACENT, DOT_CURRENT, DOT_ADJACENT]);
        assert!(r.marks[1].current);
        let scrolled = layout(&u, 0.0, 200.0).unwrap();
        assert_eq!(scrolled.current, 0);
        assert_eq!(scrolled.marks[0].size, DOT_CURRENT);
        assert_eq!(scrolled.marks[1].size, DOT_ADJACENT);
        assert_eq!(scrolled.marks[2].size, DOT_OTHER);
    }

    #[test]
    fn a_long_column_compresses_then_windows_around_the_current_turn_with_faded_ends() {
        let n = 40;
        let tops: Vec<f32> = (0..n).map(|i| i as f32 * 30.0).collect();
        let specs: Vec<(&'static str, &'static str, f32)> = tops.iter().enumerate().map(|(i, &top)| {
            let key: &'static str = Box::leak(format!("k{i}").into_boxed_str());
            (key, "text", top)
        }).collect();
        let u = rows(&specs);
        // 40 dots at 6 pt need 234 pt; a 200 pt view allows 120 pt of span: 21 dots.
        let r = layout(&u, 0.0, 200.0).unwrap();
        let expected = ((200.0 * DOT_SPAN) / DOT_MIN_SPACING).floor() as usize + 1;
        assert_eq!(r.marks.len(), expected);
        assert!(r.marks.iter().all(|m| m.size > 0.0));
        // The window sits within the column and includes the current turn.
        assert!(r.marks.iter().any(|m| m.current));
        assert_eq!(r.marks[0].fade, 0.35);
        assert_eq!(r.marks[r.marks.len() - 1].fade, 0.35);
        // Dots never leave the viewport.
        assert!(r.marks.iter().all(|m| m.y >= 0.0 && m.y <= 200.0));
        // Short columns keep every dot and are never faded.
        let short: Vec<_> = specs.iter().take(8).cloned().collect();
        let r = layout(&rows(&short), 0.0, 200.0).unwrap();
        assert_eq!(r.marks.len(), 8);
        assert!(r.marks.iter().all(|m| m.fade == 1.0));
    }

    #[test]
    fn excerpts_have_no_numbers_and_cut_at_48() {
        assert_eq!(excerpt("\n  fix the bug\nmore"), "fix the bug");
        let l = excerpt(&"x".repeat(80));
        assert_eq!(l.chars().count(), 48);
        assert!(l.ends_with('…'));
        let lines = excerpt_lines("a long message with enough words to wrap over several lines of tooltip text here");
        assert!(lines.len() <= 3);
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
    fn track_clicks_page_toward_the_click() {
        assert_eq!(page_top(100.0, false, 1000.0, 200.0), 280.0);
        assert_eq!(page_top(100.0, true, 1000.0, 200.0), 0.0);
        assert_eq!(page_top(790.0, false, 1000.0, 200.0), 800.0);
    }

    #[test]
    fn steer_manager_and_delivered_queue_inputs_each_get_a_dot() {
        use serde_json::json;
        let scenario: serde_json::Value = serde_json::from_str(nexus_interface::scenarios::get("turn-rail").expect("turn-rail scenario")).unwrap();
        let mut m = crate::model::Model::default();
        m.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0}],
            "sessions": [{"id": "s", "project_id": "p", "title": "T", "status": "idle", "model": "x/m"}],
            "running": [], "approvals": [], "questions": []
        }));
        m.select(Some("s".into()));
        m.apply_history("s", &json!({"messages": scenario["messages"], "turns": []}));
        let v = m.view.as_ref().unwrap();
        let built = crate::rows::build(&m, v, &|r| r.to_owned(), &std::collections::HashSet::new(), "24h");
        let users = rail_users(&built);
        assert!(users.len() >= 8, "at least 8 turns: {}", users.len());
        let keys: Vec<&str> = users.iter().map(|(k, _)| k.as_str()).collect();
        for expected in ["u_steer", "u_manager", "u_queued"] {
            assert!(keys.contains(&expected), "{expected} in rail inputs: {keys:?}");
        }
        let u: Vec<UserRow> = users.iter().map(|(key, text)| UserRow { key, text, top: 0.0, height: 40.0 }).collect();
        let r = layout(&u, 0.0, 400.0).unwrap();
        assert_eq!(r.marks.len(), users.len());
        assert!(r.marks.iter().all(|m| !m.text.starts_with('#')));
    }

    struct RailApp { m: Measure, rows: Vec<UserRow<'static>>, reduced: bool }

    fn rail_view(s: &RailApp, _: &mut rune::Cx<RailApp>) -> rune::El {
        rune::col().size(220.0, 200.0).child(rail_el(&s.m, &s.rows, "timeline", crate::theme::tokens(true), s.reduced).unwrap())
    }

    fn rail_app(reduced: bool) -> RailApp {
        RailApp {
            m: Measure { view_y: 0.0, view_h: 200.0, content_y: 0.0, content_h: 1000.0, ..Measure::default() },
            rows: vec![
                UserRow { key: "u0", text: "first question", top: 10.0, height: 40.0 },
                UserRow { key: "u1", text: "second question", top: 20.0, height: 40.0 },
                UserRow { key: "u2", text: "third question", top: 500.0, height: 40.0 },
            ],
            reduced,
        }
    }

    #[test]
    fn every_dot_is_a_labelled_button_with_only_the_excerpt() {
        let mut rt = Runtime::new(rail_app(false), rail_view, (220.0, 200.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let tree = rt.accessibility_tree();
        let node = |key: &str| tree.nodes.iter().find(|(_, n)| n.author_id() == Some(key)).map(|(_, n)| n).expect(key);
        let first = node("rail-mark:u0");
        assert_eq!(first.role(), rune::rune_a11y::Role::Button);
        assert_eq!(first.label().as_deref(), Some("first question"));
        let third = node("rail-mark:u2");
        assert_eq!(third.role(), rune::rune_a11y::Role::Button);
        assert_eq!(third.label().as_deref(), Some("third question"));
        assert!(rt.elements().iter().all(|e| e.label.as_deref().is_none_or(|l| !l.contains('#'))), "no turn numbers in labels");
    }

    #[test]
    fn dots_sit_left_of_the_scrollbar_column_and_the_current_dot_is_white_and_largest() {
        let mut rt = Runtime::new(rail_app(false), rail_view, (220.0, 200.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let el = |key: &str| rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap();
        let current = el("rail-dot:u1");
        let other = el("rail-dot:u0");
        assert!((current.rect[2] - DOT_CURRENT).abs() < 0.1, "current dot: {:?}", current.rect);
        assert!((other.rect[2] - DOT_ADJACENT).abs() < 0.1, "adjacent dot: {:?}", other.rect);
        assert!(current.rect[0] < 220.0 - SCROLL_W - SCROLL_INSET, "dot left of the scroll bar gutter: {:?}", current.rect);
        let white = crate::theme::tokens(true).highlight;
        assert_eq!(current.fill, white, "current dot uses the peak text token (white in dark)");
        let center_y = current.rect[1] + current.rect[3] / 2.0;
        assert!((center_y - 100.0).abs() <= 20.0, "column centred in the viewport");
    }

    #[test]
    fn reduced_motion_skips_the_dot_hover_animation_and_scale() {
        let hover_after = |reduced: bool, frames: usize| {
            let mut rt = Runtime::new(rail_app(reduced), rail_view, (220.0, 200.0), Env::new(true, 1.0));
            rt.frame(0.0);
            let dot = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("rail-mark:u2")).unwrap().rect;
            rt.pointer_move(dot[0] + dot[2] / 2.0, dot[1] + dot[3] / 2.0);
            for f in 0..frames { rt.frame(0.05 + f as f64 / 60.0); }
            let hit = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("rail-mark:u2")).unwrap();
            let circle = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("rail-dot:u2")).unwrap();
            (hit.hover, circle.scale)
        };
        let (reduced_hover, reduced_scale) = hover_after(true, 1);
        assert!((reduced_hover - 1.0).abs() < 0.01, "reduced motion jumps straight to the hover state: {reduced_hover}");
        assert!((reduced_scale - 1.0).abs() < 0.01, "reduced motion keeps the dot at rest size: {reduced_scale}");
        let (early_hover, early_scale) = hover_after(false, 1);
        assert!(early_hover < 0.95, "the dot's hover fades in over 120 ms: {early_hover}");
        assert!(early_scale < DOT_HOVER / DOT_ADJACENT, "the dot grows eased: {early_scale}");
        let (settled_hover, settled_scale) = hover_after(false, 16);
        assert!((settled_hover - 1.0).abs() < 0.01, "the animated hover settles: {settled_hover}");
        assert!((settled_scale - DOT_HOVER / DOT_ADJACENT).abs() < 0.02, "the hovered adjacent dot grows to 9 px: {settled_scale}");
    }

    struct BarApp {
        m: Measure,
        reduced: bool,
        scroll: Rc<StdCell<f32>>,
    }

    fn bar_view(s: &BarApp, _: &mut rune::Cx<BarApp>) -> rune::El {
        let scroll = s.scroll.clone();
        let bar = bar_el(&s.m, "scroll", crate::theme::tokens(true), s.reduced).unwrap();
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

    fn settle(rt: &mut Runtime<BarApp>, now: f64) {
        for f in 1..=14 {
            rt.frame(now + f as f64 / 60.0);
        }
    }

    #[test]
    fn the_scroll_bar_is_hidden_until_the_pointer_is_over_its_gutter() {
        let app = bar_app();
        let mut rt = Runtime::new(app, bar_view, (220.0, 200.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        assert!(key(&rt, "timeline-scrollbar-line").opacity < 0.05, "hidden at rest");
        // The gutter is the rightmost 12 pt inset 2 pt, centred at x = 212.
        rt.pointer_move(212.0, 100.0);
        settle(&mut rt, 10.0);
        assert!(key(&rt, "timeline-scrollbar-line").opacity > 0.95, "fades in under the pointer");
        let hover = key(&rt, "timeline-scrollbar-thumb").rect;
        assert!((hover[2] - THUMB_HOVER).abs() < 0.5, "the thumb widens while hovered: {hover:?}");
        rt.pointer_move(100.0, 100.0);
        rt.frame(11.0);
        let early = key(&rt, "timeline-scrollbar-line").opacity;
        assert!(early < 0.95, "fades out over 150 ms: {early}");
        settle(&mut rt, 12.0);
        assert!(key(&rt, "timeline-scrollbar-line").opacity < 0.05, "hidden again once the pointer leaves");
    }

    #[test]
    fn dragging_the_thumb_moves_it_one_to_one_and_scrolls() {
        let app = bar_app();
        let mut rt = Runtime::new(app, bar_view, (220.0, 200.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(212.0, 100.0);
        settle(&mut rt, 10.0);
        let thumb = key(&rt, "timeline-scrollbar-thumb").rect;
        let (x, y) = (thumb[0] + thumb[2] / 2.0, thumb[1] + thumb[3] / 2.0);
        rt.pointer_down(x, y);
        rt.frame(11.0);
        rt.pointer_move(x, y + 40.0);
        rt.frame(11.0 + 1.0 / 60.0);
        let moved = key(&rt, "timeline-scrollbar-thumb").rect;
        assert!(moved[1] > thumb[1] + 30.0, "thumb followed the pointer: {thumb:?} -> {moved:?}");
        // 40 pt down the 160 pt travel is 200 pt of the 800 pt range, from 100 to 300.
        assert!((rt.state.scroll.get() - 300.0).abs() < 1.0, "scroll: {}", rt.state.scroll.get());
        rt.pointer_up(x, y + 40.0);
        rt.frame(11.0 + 2.0 / 60.0);
    }

    #[test]
    fn clicking_the_track_pages_toward_the_click() {
        let app = bar_app();
        let mut rt = Runtime::new(app, bar_view, (220.0, 200.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        // Hover the gutter to show the bar, then press below the thumb (which starts at 20, 40 long).
        rt.pointer_move(212.0, 150.0);
        settle(&mut rt, 10.0);
        rt.pointer_down(212.0, 150.0);
        rt.pointer_up(212.0, 150.0);
        rt.frame(11.0 + 1.0 / 60.0);
        assert!((rt.state.scroll.get() - 280.0).abs() < 1.0, "scroll: {}", rt.state.scroll.get());
    }
}
