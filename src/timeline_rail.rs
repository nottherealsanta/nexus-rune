//! The timeline's message rail and scroll bar (NSH `turn-rail.ts` and the rail in `timeline.tsx`; the TUI's
//! `draw_turn_rail`). The geometry is pure so the rules are tested without a window; `view` draws the rail
//! from what the timeline measured (`Measure`).

use std::collections::HashMap;

use rune::{El, Tx, col, el};

use crate::app::State;
use crate::theme::Tokens;

const MIN_BAND: f32 = 8.0;
/// How long the scroll bar stays after a scroll, then fades, then goes (theme `scrollbar_visible_ms`, `scrollbar_fade_ms`).
const VISIBLE: f64 = 1.0;
const FADE: f64 = 0.4;
pub const RAIL_W: f32 = 12.0;

/// What one timeline's layout reported, in window points. Sections are rel. to nothing: `top` of a user row is
/// its window y, turned into content coordinates against `content_y`.
#[derive(Clone, Debug, Default)]
pub struct Measure {
    pub view_y: f32,
    pub view_h: f32,
    pub content_y: f32,
    pub content_h: f32,
    /// User rows by key: window y and height.
    pub users: HashMap<String, (f32, f32)>,
    /// When the offset last changed (seconds), for the scroll bar's life.
    pub scrolled_at: f64,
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

/// The track: put the conversation at track row `y` in the middle of the viewport.
pub fn scrub_top(y: f32, track_h: f32, total: f32, view_h: f32) -> Option<f32> {
    if total <= view_h || track_h <= 0.0 { return None; }
    let row = y.floor().clamp(0.0, track_h - 1.0);
    let line = (row * total / track_h).floor().min(total - 1.0);
    Some((line - (view_h / 2.0).floor()).clamp(0.0, total - view_h))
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

/// The rail overlay of the timeline `scope` (`viewport` is the scroll viewport's key), if it shows.
pub fn view(s: &State, scope: &str, viewport: &str, users: &[(String, u32, String)], t: &Tokens) -> Option<El> {
    if !s.rail_on { return None; }
    let m = s.rail.get(scope)?;
    let rows: Vec<UserRow> = users.iter().filter_map(|(key, n, text)| {
        let (y, h) = *m.users.get(key)?;
        Some(UserRow { key, n: *n, text, top: y - m.content_y, height: h })
    }).collect();
    if rows.len() < users.len() { return None; }
    let track = m.view_h;
    let rl = layout(&rows, m.content_h, m.offset(), m.view_h, track)?;
    let (total, view_h) = (m.content_h, m.view_h);
    let vp = viewport.to_owned();
    let mut rail = el().key("turn-rail").w(RAIL_W).pin(None, Some(0.0), Some(0.0), Some(0.0))
        .child(col().key("turn-rail-track").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).role("button").label("Message rail")
            .child(el().w(1.0).pin(None, Some(0.0), Some(0.0), Some(0.0)).fill(t.border))
            .child(el().key("turn-rail-band").w(4.0).h(rl.band_h).pin(None, Some(rl.band_top), Some(0.0), None).fill(t.scrollbar))
            .on_drag(move |_: &mut State, d: &mut rune::Drag, tx: &mut Tx| {
                if let Some(y) = scrub_top(d.y, track, total, view_h) { tx.scroll_to_y(vp.clone(), y); }
            }));
    for mark in rl.marks {
        let target = mark.key.clone();
        let scope_key = viewport.to_owned();
        let tip = label(mark.n, &mark.text);
        rail = rail.child(el().key(format!("rail-mark:{}", mark.key)).w(RAIL_W).h(8.0).pin(None, Some(mark.top), Some(0.0), None).center_y().justify_end()
            .role("button").label(tip.clone()).help(tip)
            .child(el().w(8.0).h(3.0).radius(2.0).fill(if mark.seen { t.accent } else { t.muted }))
            .on_press_tx(move |_: &mut State, tx: &mut Tx| tx.scroll_into_view_in(scope_key.clone(), target.clone())));
    }
    Some(rail)
}

/// The quiet scroll bar, in place of the rail.
pub fn bar(s: &State, scope: &str, t: &Tokens) -> Option<El> {
    if !s.scrollbar_on { return None; }
    let (top, h, opacity) = scroll_bar(s.rail.get(scope)?, s.now)?;
    Some(el().key("timeline-scrollbar").w(4.0).h(h).pin(None, Some(top), Some(0.0), None).radius(2.0).fill(t.scrollbar).opacity(opacity))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
