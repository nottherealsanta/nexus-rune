//! The phone's modal sheets (pickers, session and project menus): rise, follow the finger down and close; and the
//! drag that puts the web keyboard away (docs/phone-design.md §6).

use std::cell::Cell;

use rune::{Drag, Edge, El, Live, Phase, Spring, SpringPair, SwipeEdge, Transition, Tx, col, el};

use crate::app::State;
use crate::phone_style as style;

/// Sheet in, out and back: about 300 ms, critically damped.
pub const SPRING: Spring = Spring::smooth(0.3, 0.0);
/// A release past this travel, or faster than this downward (points per second), closes the sheet.
const CLOSE_PAST: f32 = 100.0;
const FLING: f32 = 500.0;
/// The scrim is gone at this travel.
const SCRIM_OVER: f32 = 360.0;

/// Where the open sheet is under the finger. Live: a drag never rebuilds the view.
pub struct Sheet {
    pub y: Live<[f32; 2]>,
    pub dim: Live<f32>,
    /// The sheet's list is below its top, so a drag on it scrolls it.
    pub scrolled: bool,
    /// The composer's drawn top edge, for the keyboard drag.
    pub composer_top: Cell<f32>,
}

impl Default for Sheet {
    fn default() -> Self { Sheet { y: Live::new([0.0; 2]), dim: Live::new(1.0), scrolled: false, composer_top: Cell::new(0.0) } }
}

impl Sheet {
    /// A sheet is about to open: at rest, its list at the top.
    pub fn reset(&mut self) {
        self.y.snap([0.0; 2]);
        self.dim.snap(1.0);
        self.scrolled = false;
    }

    fn place(&self, y: f32) {
        self.y.snap([0.0, y]);
        self.dim.snap((1.0 - y / SCRIM_OVER).clamp(0.0, 1.0));
    }
}

fn motion(reduced: bool, travel: Transition) -> Transition {
    let (travel, spring) = if reduced { (Transition::opacity(), Spring::smooth(0.16, 0.0)) } else { (travel, SPRING) };
    travel.springs(SpringPair::new(spring, spring))
}

/// An approval or question sheet arrives: no scrim and no drag, it needs an answer.
pub fn rise(e: El, reduced: bool) -> El {
    let mut t = motion(reduced, Transition::offset(0.0, 240.0));
    if !reduced { t.insertion.opacity = 0.0; }
    e.transition(t)
}

/// The scrim and `card` at the bottom of it. `close` is the scrim's tap.
pub fn modal(s: &State, key: &'static str, dark: bool, card: El, close: fn(&mut State)) -> El {
    let reduced = crate::phone_ui::reduced(s);
    let sheet = &s.phone.sheet;
    let mut layer = col().key(key).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).justify_end()
        .transition(motion(reduced, Transition::identity()))
        .on_press(close)
        .child(el().key("sheet-scrim").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(style::scrim(dark))
            .transition(motion(reduced, Transition::opacity())).live_opacity(sheet.dim.smooth(SPRING)))
        .child(col().key("sheet-rise").w_full().transition(motion(reduced, Transition::move_edge(Edge::Bottom)))
            .child(card.live_offset(sheet.y.smooth(SPRING)).claims_drag_axis(false).on_drag(drag)));
    // From the top of its list (or with none) a downward drag anywhere is the sheet's; upward ones still scroll.
    if !sheet.scrolled { layer = layer.on_edge_drag(SwipeEdge::Top, 4000.0, drag); }
    layer
}

/// The sheet's list scrolled.
pub fn list_scrolled(s: &mut State, offset: f32, tx: &mut Tx) {
    let now = offset > 0.5;
    if s.phone.sheet.scrolled != now { s.phone.sheet.scrolled = now } else { tx.live_only() }
}

pub fn drag(s: &mut State, d: &mut Drag, tx: &mut Tx) {
    let y = d.dy.max(0.0);
    match d.phase {
        Phase::Down => tx.live_only(),
        Phase::Move => {
            s.phone.sheet.place(y);
            tx.live_only();
        }
        Phase::Up => {
            let v = d.velocity[1];
            if !d.cancelled() && y > 0.0 && (v > FLING || (y > CLOSE_PAST && v > -FLING)) {
                // The sheet leaves from where the finger let it go.
                if s.picker.is_some() { crate::pickers::dismiss(s, tx); }
                else if s.row_menu.is_some() { s.row_menu = None; }
                else if s.phone.project_menu { s.phone.project_menu = false; }
                else if s.phone.ticket_project_menu { s.phone.ticket_project_menu = false; }
                else if s.ticket_new.open { crate::ticket_new::close(s); }
                else if s.board.panel.menu_open { s.board.panel.menu_open = false; s.model.bump(); }
                else if s.board.panel.delete_confirm { s.board.panel.delete_confirm = false; s.model.bump(); }
                else if s.board.panel.preview.is_some() { s.board.panel.preview = None; s.model.bump(); }
                else if crate::phone::drafting(s) { tx.blur(); crate::phone::back(s); }
                tx.animated();
                return;
            }
            if crate::phone_ui::reduced(s) {
                s.phone.sheet.place(0.0);
            } else {
                s.phone.sheet.y.set([0.0; 2]);
                s.phone.sheet.dim.set(1.0);
            }
            tx.live_only();
        }
    }
}

/// A finger that went down at `from` is at `y` with the keyboard up: pulled down over the composer's top edge it
/// puts the keyboard away. The web cannot move the iOS keyboard with the finger.
pub fn keyboard_drag(s: &mut State, from: f32, y: f32, tx: &mut Tx) -> bool {
    let top = s.phone.sheet.composer_top.get();
    let crossed = s.is_phone() && s.picker.is_none() && s.row_menu.is_none() && top > 0.0 && from < top && y >= top;
    if crossed { tx.blur(); }
    crossed
}
