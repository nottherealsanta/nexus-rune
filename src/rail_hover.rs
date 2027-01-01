//! Project rail hover card (NSH's `SessionRail` tooltip in `ui/sidebar.tsx`): anchored right
//! beside the hovered or keyboard-focused project tile, showing its full name, its directory
//! (home-abbreviated, muted, tail kept when long) and the root-session counts (`attention`,
//! `unread`, `running`, `idle`) that are above zero; a project with none shows no count lines.

use rune::{Align, El, MotionIntent, Side, Transition, Tx, col, row, text};
use rune_kit::{HoverCard, Kit, Placement};

use crate::app::State;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED};

const OPEN_DELAY_S: f64 = 0.12;
const AUTO_HIDE_S: f64 = 3.0;
/// A pointer may cross a hairline between tiles; keep the open card through that gap so moving
/// from one project to the next switches at once instead of waiting out the open delay again.
const LEAVE_GRACE_S: f64 = 0.06;

#[derive(Default)]
pub struct RailHover {
    /// Currently hovered or focused project id.
    pub hovered: Option<String>,
    /// Project id pending open after `OPEN_DELAY_S`.
    pub pending: Option<String>,
    /// Frame clock when `pending` started.
    pub pending_at: Option<f64>,
    /// Currently open hover card's project id.
    pub open: Option<String>,
    /// Frame clock when `open` was shown (auto-hides after `AUTO_HIDE_S`, matching NSH's 3 s timer).
    pub opened_at: Option<f64>,
    /// Frame clock when the pointer left the open project's tile.
    pub left_at: Option<f64>,
    /// Last seen frame clock.
    pub clock: f64,
}

impl RailHover {
    pub fn enter(&mut self, id: String, tx: &mut Tx) {
        self.hovered = Some(id.clone());
        self.left_at = None;
        if self.open.is_some() {
            // Once a card is open, moving to another project switches it at once.
            self.open = Some(id);
            self.opened_at = Some(self.clock);
            self.pending = None;
            self.pending_at = None;
            return;
        }
        self.pending = Some(id);
        self.pending_at = Some(self.clock);
        tx.wake_after(std::time::Duration::from_millis(120));
    }

    pub fn leave(&mut self, id: &str) {
        if self.hovered.as_deref() == Some(id) {
            self.hovered = None;
        }
        if self.pending.as_deref() == Some(id) {
            self.pending = None;
            self.pending_at = None;
        }
        if self.open.as_deref() == Some(id) {
            // Keep the open card through the hairline between tiles; `poll` hides it after
            // `LEAVE_GRACE_S` unless another tile's `enter` takes over first.
            self.left_at = Some(self.clock);
        }
    }

    pub fn show_now(&mut self, id: String) {
        self.hovered = Some(id.clone());
        self.left_at = None;
        self.pending = None;
        self.pending_at = None;
        self.open = Some(id);
        self.opened_at = Some(self.clock);
    }

    pub fn dismiss(&mut self) {
        self.hovered = None;
        self.left_at = None;
        self.pending = None;
        self.pending_at = None;
        self.open = None;
        self.opened_at = None;
    }

    pub fn poll(&mut self, clock: f64, tx: &mut Tx) -> bool {
        self.clock = clock;
        let mut changed = false;
        if let (Some(pid), Some(at)) = (self.pending.as_ref(), self.pending_at) {
            if self.hovered.as_deref() == Some(pid.as_str()) {
                let elapsed = clock - at;
                if elapsed >= OPEN_DELAY_S {
                    self.open = self.pending.take();
                    self.pending_at = None;
                    self.opened_at = Some(clock);
                    tx.wake_after(std::time::Duration::from_millis(3000));
                    changed = true;
                } else {
                    let rem = ((OPEN_DELAY_S - elapsed) * 1000.0).ceil().max(1.0) as u64;
                    tx.wake_after(std::time::Duration::from_millis(rem));
                }
            } else {
                self.pending = None;
                self.pending_at = None;
            }
        }
        if self.open.is_some() && self.hovered.is_none() {
            let elapsed = self.left_at.map_or(f64::INFINITY, |at| clock - at);
            if self.left_at.is_none() || elapsed >= LEAVE_GRACE_S {
                self.open = None;
                self.opened_at = None;
                self.left_at = None;
                changed = true;
            } else {
                let rem = ((LEAVE_GRACE_S - elapsed) * 1000.0).ceil().max(1.0) as u64;
                tx.wake_after(std::time::Duration::from_millis(rem));
            }
        }
        if let (Some(_), Some(at)) = (self.open.as_ref(), self.opened_at) {
            let elapsed = clock - at;
            if elapsed >= AUTO_HIDE_S {
                self.open = None;
                self.opened_at = None;
                self.left_at = None;
                changed = true;
            } else {
                let rem = ((AUTO_HIDE_S - elapsed) * 1000.0).ceil().max(1.0) as u64;
                tx.wake_after(std::time::Duration::from_millis(rem));
            }
        }
        changed
    }
}

const PATH_MAX_CHARS: usize = 32;
const COUNT_LABELS: [&str; 4] = ["attention", "unread", "running", "idle"];

/// The count lines to show as `(index into the four counts, label text)`, skipping zeros.
pub fn count_lines(counts: [usize; 4]) -> Vec<(usize, String)> {
    (0..4).filter(|&i| counts[i] > 0).map(|i| (i, format!("{} {}", counts[i], COUNT_LABELS[i]))).collect()
}

/// The directory for the card: home written `~`, and a long path cut at the start so its last
/// components stay visible.
pub fn card_path(path: &str, home: &str, max: usize) -> String {
    let p = crate::fmt::home_path(path, home);
    let n = p.chars().count();
    if n <= max { return p; }
    let tail: String = p.chars().skip(n - (max - 1)).collect();
    format!("…{tail}")
}

pub fn wrap_tile(
    s: &State,
    pid: &str,
    name: &str,
    path: &str,
    counts: [usize; 4],
    tile: El,
    k: &Kit,
    t: &Tokens,
    layer: &mut Vec<El>,
) -> El {
    let menu_key = format!("rail-popup-{pid}");
    let anchor_key = format!("{menu_key}-trigger");
    let trigger = row().key(anchor_key.clone()).w_full().justify_center().child(tile);
    if s.rail_hover.open.as_deref() != Some(pid) {
        return trigger;
    }
    let general = pid == crate::ui::GENERAL_RAIL;
    let mut card = col()
        .key(menu_key)
        .px(12.0)
        .py(12.0)
        .min_w(140.0)
        .max_w(280.0)
        .radius(k.radius.lg)
        .role("group")
        .label(if general { "General details".to_owned() } else { format!("{name} project details") })
        .child(text(if general { "General".to_owned() } else { name.to_owned() }).font(BASE_MED).color(t.text));
    if !general {
        card = card.child(text(card_path(path, &s.home, PATH_MAX_CHARS)).key(format!("rail-popup-{pid}-path")).font(BASE).color(t.muted));
    }
    let lines = count_lines(counts);
    if general {
        if !lines.is_empty() {
            let one = lines.iter().map(|(_, line)| line.as_str()).collect::<Vec<_>>().join(" · ");
            card = card.child(text(one).key(format!("rail-popup-{pid}-counts")).font(BASE).color(t.secondary));
        }
    } else {
        for (i, line) in lines {
            let color = [t.violet, t.info, t.success, t.text][i];
            card = card.child(text(line).key(format!("rail-popup-{pid}-{}", COUNT_LABELS[i])).font(BASE).color(color));
        }
    }
    // The card keeps the popup surface's fill and shadow but not its hairline border; it also
    // appears, moves and disappears at once instead of fading or scaling.
    let backdrop = k.metrics.popup_backdrop;
    let fill = backdrop.and_then(|b| b.fill).unwrap_or_else(|| match backdrop {
        Some(b) if b.fill_alpha < 1.0 => k.alpha(k.c.surface_raised, k.c.surface_raised.a * b.fill_alpha),
        _ => k.c.surface_raised,
    });
    card = k.elevate(card.fill(fill), &k.elevation.md);
    if let Some(b) = backdrop {
        if b.sigma > 0.0 {
            card = card.backdrop_blur(b.sigma);
        }
    }
    layer.push(
        card.anchored_fit(anchor_key, Side::Right, Align::Start, 5.0)
            .anchored_in("body")
            .transition(Transition::none())
            .instant_changes()
            .motion_intent(MotionIntent::CUT),
    );
    trigger
}

#[derive(Default)]
pub struct UsageHover {
    pub hovered: bool,
    pub pending_at: Option<f64>,
    pub open: bool,
    pub clock: f64,
    pub requested: bool,
}

impl UsageHover {
    pub fn enter(&mut self, tx: &mut Tx) {
        self.hovered = true;
        if self.open {
            return;
        }
        self.pending_at = Some(self.clock);
        tx.wake_after(std::time::Duration::from_millis(120));
    }

    pub fn leave(&mut self) {
        self.hovered = false;
        self.pending_at = None;
        self.open = false;
    }

    pub fn poll(&mut self, clock: f64, tx: &mut Tx) -> bool {
        self.clock = clock;
        let Some(at) = self.pending_at else { return false };
        if !self.hovered {
            self.pending_at = None;
            return false;
        }
        let elapsed = clock - at;
        if elapsed >= OPEN_DELAY_S {
            self.pending_at = None;
            self.open = true;
            return true;
        }
        let rem = ((OPEN_DELAY_S - elapsed) * 1000.0).ceil().max(1.0) as u64;
        tx.wake_after(std::time::Duration::from_millis(rem));
        false
    }
}

pub fn load_usage_snapshot(s: &mut State) {
    if s.usage_hover.requested || s.usage.is_some() {
        return;
    }
    s.usage_hover.requested = true;
    crate::net::send(&s.handle, "GET", "/api/usage", None, |s: &mut State, r, _| {
        match r {
            Ok(v) => {
                s.usage = Some(v);
                s.model.bump();
            }
            Err(_) => {
                s.usage_hover.requested = false;
            }
        }
    });
}

/// The shared card body for anchored hover popovers (Provider usage and turn details): a bold
/// title followed by one base-text row per line.
pub fn popover_card(title: &str, rows: Vec<El>, t: &Tokens) -> El {
    col().px(8.0).py(4.0).gap(4.0)
        .child(text(title.to_owned()).font(BASE_MED).color(t.text))
        .children(rows)
}

pub fn wrap_usage(
    s: &State,
    button: El,
    k: &Kit,
    t: &Tokens,
    layer: &mut Vec<El>,
) -> El {
    let previews = s.usage.as_ref().map(|u| crate::usage_ui::preview(u, s.now)).unwrap_or_default();
    let mut rows = Vec::new();
    if previews.is_empty() {
        let msg = if s.usage.is_some() { "No usage reported" } else { "Reading provider usage…" };
        rows.push(text(msg).font(BASE).color(t.muted));
    } else {
        let cell = |s: String, color: rune::Color| -> El {
            row().w(54.0).justify_end().child(text(s).font(BASE).color(color))
        };
        for p in previews {
            let color = if p.error { t.muted } else { t.text };
            let mut line = row()
                .key(format!("rail-usage-{}", p.id))
                .gap(8.0)
                .center_y()
                .child(row().w(150.0).child(text(p.label).font(BASE).color(t.text).truncate()))
                .child(cell(p.five_hour, color))
                .child(cell(p.weekly, color))
                .child(row().w(42.0).justify_end().child(match p.weekly_reserve {
                    Some((rtext, level)) => text(rtext).font(BASE).color(crate::usage_ui::reserve_color(t, level)),
                    None => text(String::new()).font(BASE),
                }))
                .child(cell(p.monthly, color));
            if !p.tail.is_empty() {
                line = line.child(text(p.tail).font(BASE).color(if p.error { t.muted } else { t.secondary }));
            }
            rows.push(line);
        }
    }
    let body = popover_card("Provider usage", rows, t).key("rail-usage-popup");
    HoverCard::new("rail-usage-popup")
        .trigger(row().w_full().justify_center().child(button))
        .open(s.usage_hover.open)
        .placement(Placement::Right)
        .gutter(8.0)
        .min_width(180.0)
        .max_width(520.0)
        .label("Provider usage preview")
        .child(body)
        .build(k, layer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_counts_show_no_lines() {
        assert!(count_lines([0; 4]).is_empty());
    }

    #[test]
    fn only_non_zero_counts_show_in_order_with_original_indices() {
        let l = count_lines([2, 0, 1, 5]);
        assert_eq!(l, vec![(0, "2 attention".into()), (2, "1 running".into()), (3, "5 idle".into())]);
    }

    #[test]
    fn path_is_home_abbreviated_and_long_paths_keep_the_tail() {
        assert_eq!(card_path("/Users/a/repos/x", "/Users/a", 32), "~/repos/x");
        let long = card_path("/Users/a/repos/very/deep/nested/project/dir", "/Users/a", 20);
        assert_eq!(long.chars().count(), 20);
        assert!(long.starts_with('…') && long.ends_with("project/dir"));
    }
}
