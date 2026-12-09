//! Project rail hover card (NSH's `SessionRail` tooltip in `ui/sidebar.tsx`): anchored right
//! beside the hovered or keyboard-focused project tile, showing its full name and the four
//! root-session counts (`attention`, `unread`, `running`, `idle`).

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

pub fn wrap_tile(
    s: &State,
    pid: &str,
    name: &str,
    counts: [usize; 4],
    tile: El,
    k: &Kit,
    t: &Tokens,
    layer: &mut Vec<El>,
) -> El {
    let menu_key = format!("rail-popup-{pid}");
    let anchor_key = format!("{menu_key}-trigger");
    let trigger = row().key(anchor_key.clone()).w_full().child(tile);
    if s.rail_hover.open.as_deref() != Some(pid) {
        return trigger;
    }
    let mut card = col()
        .key(menu_key)
        .px(12.0)
        .py(12.0)
        .min_w(140.0)
        .max_w(280.0)
        .radius(k.radius.lg)
        .role("group")
        .label(format!("{name} project details"))
        .child(text(name.to_owned()).font(BASE_MED).color(t.text))
        .child(text(format!("{} attention", counts[0])).key(format!("rail-popup-{pid}-attention")).font(BASE).color(t.violet))
        .child(text(format!("{} unread", counts[1])).key(format!("rail-popup-{pid}-unread")).font(BASE).color(t.info))
        .child(text(format!("{} running", counts[2])).key(format!("rail-popup-{pid}-running")).font(BASE).color(t.success))
        .child(text(format!("{} idle", counts[3])).key(format!("rail-popup-{pid}-idle")).font(BASE).color(t.text));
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

pub fn wrap_usage(
    s: &State,
    button: El,
    k: &Kit,
    t: &Tokens,
    layer: &mut Vec<El>,
) -> El {
    let previews = s.usage.as_ref().map(|u| crate::usage_ui::preview(u, s.now)).unwrap_or_default();
    let mut body = col()
        .key("rail-usage-popup")
        .px(8.0)
        .py(4.0)
        .gap(4.0)
        .child(text("Provider usage").font(BASE_MED).color(t.text));
    if previews.is_empty() {
        let msg = if s.usage.is_some() { "No usage reported" } else { "Reading provider usage…" };
        body = body.child(text(msg).font(BASE).color(t.muted));
    } else {
        for p in previews {
            let mut line = row()
                .key(format!("rail-usage-{}", p.id))
                .gap(12.0)
                .child(text(p.label).font(BASE).color(t.text));
            let mut vals = row();
            vals = vals.child(text(p.before).font(BASE).color(if p.error { t.muted } else { t.text }));
            if let Some((rtext, level)) = p.reserve {
                vals = vals.child(text(rtext).font(BASE).color(crate::usage_ui::reserve_color(t, level)));
            }
            if !p.after.is_empty() {
                vals = vals.child(text(p.after).font(BASE).color(t.text));
            }
            line = line.child(vals);
            body = body.child(line);
        }
    }
    HoverCard::new("rail-usage-popup")
        .trigger(button)
        .open(s.usage_hover.open)
        .placement(Placement::Right)
        .gutter(8.0)
        .min_width(180.0)
        .max_width(360.0)
        .label("Provider usage preview")
        .child(body)
        .build(k, layer)
}
