//! Expand/collapse animation of activity groups: the member list's height eases out over 150 ms
//! while the rows above it stay put. A group's open state is observed as it is built, so a press,
//! a running group opening and a finished group closing all take the same path.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use rune::{Easing, Tx};

use crate::app::State;

pub const DURATION: f64 = 0.15;

#[derive(Clone, Copy, Debug)]
struct Motion {
    /// The list's drawn height when the change began.
    from: f32,
    /// Frame-clock time of the first frame after the change; `None` until a frame has seen it.
    start: Option<f64>,
}

#[derive(Default)]
pub struct Groups {
    seen_open: RefCell<HashMap<String, bool>>,
    seen_count: RefCell<HashMap<String, usize>>,
    motion: RefCell<HashMap<String, Motion>>,
    natural: RefCell<HashMap<String, f32>>,
    clock: std::cell::Cell<f64>,
    /// Bumped per animated frame so memoised rows rebuild.
    pub tick: std::cell::Cell<u64>,
}

/// What an activity group draws this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// No motion: show the list when open, nothing when closed.
    Rest,
    /// Mid-motion: the list is mounted inside a clipped box of this height.
    Height(f32),
}

fn progress(m: &Motion, clock: f64) -> f32 {
    let Some(start) = m.start else { return 0.0 };
    Easing::EASE_OUT.eval((((clock - start) / DURATION) as f32).clamp(0.0, 1.0))
}

impl Groups {
    /// Record the group's open state for this build and return how to draw it.
    pub fn observe(&self, key: &str, open: bool, members: usize, animate: bool) -> Shape {
        let clock = self.clock.get();
        let prev = self.seen_open.borrow_mut().insert(key.to_owned(), open);
        let prev_members = self.seen_count.borrow_mut().insert(key.to_owned(), members);
        let natural = self.natural.borrow().get(key).copied();
        let shown = |m: &Motion, to: Option<f32>, open: bool| {
            let to = if open { to.unwrap_or(m.from) } else { 0.0 };
            m.from + (to - m.from) * progress(m, clock)
        };
        let grew = open && prev == Some(true) && prev_members.is_some_and(|n| n != members);
        if animate && (prev.is_some_and(|p| p != open) || grew) {
            let from = match self.motion.borrow().get(key) {
                Some(m) if progress(m, clock) < 1.0 => shown(m, natural, prev == Some(true)),
                _ if prev == Some(true) => natural.unwrap_or(0.0),
                _ => 0.0,
            };
            self.motion.borrow_mut().insert(key.to_owned(), Motion { from, start: None });
        }
        if !animate {
            self.motion.borrow_mut().remove(key);
            return Shape::Rest;
        }
        let motion = self.motion.borrow();
        match motion.get(key) {
            Some(m) if m.start.is_none_or(|s| clock - s < DURATION) => Shape::Height(shown(m, natural, open)),
            _ => Shape::Rest,
        }
    }

    /// The member list's laid-out (natural) height, measured while it is mounted at rest.
    pub fn measured(&self, key: &str, h: f32) {
        self.natural.borrow_mut().insert(key.to_owned(), h);
    }

    /// The height last recorded by [`Groups::measured`].
    pub fn height(&self, key: &str) -> Option<f32> { self.natural.borrow().get(key).copied() }
}

/// Advance every running motion to the frame clock. True while any is moving or just finished,
/// so the view rebuilds; keeps the frames coming.
pub fn step(s: &State, clock: f64, tx: &mut Tx) -> bool {
    let g = &s.groups;
    g.clock.set(clock);
    let mut motion = g.motion.borrow_mut();
    if motion.is_empty() { return false; }
    let mut moving = false;
    motion.retain(|_, m| {
        let start = *m.start.get_or_insert(clock);
        moving |= clock - start < DURATION + 1.0 / 30.0;
        clock - start < DURATION + 1.0 / 30.0
    });
    g.tick.set(g.tick.get() + 1);
    if moving { tx.wake_after(Duration::from_millis(8)); }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closing_group_eases_to_zero_in_150_ms_and_rests() {
        let g = Groups::default();
        g.measured("g", 100.0);
        assert_eq!(g.observe("g", true, 3, true), Shape::Rest);
        g.clock.set(1.0);
        assert_eq!(g.observe("g", false, 3, true), Shape::Height(100.0), "starts from the drawn height");
        g.motion.borrow_mut().get_mut("g").unwrap().start = Some(1.0);
        g.clock.set(1.075);
        let Shape::Height(mid) = g.observe("g", false, 3, true) else { panic!() };
        assert!(mid > 5.0 && mid < 50.0, "ease-out is past half way at half time: {mid}");
        g.clock.set(1.16);
        assert_eq!(g.observe("g", false, 3, true), Shape::Rest);
    }

    #[test]
    fn a_new_member_grows_an_open_group_from_its_old_height() {
        let g = Groups::default();
        g.measured("g", 48.0);
        assert_eq!(g.observe("g", true, 2, true), Shape::Rest);
        g.clock.set(2.0);
        assert_eq!(g.observe("g", true, 3, true), Shape::Height(48.0), "the arriving row does not jump in");
        g.measured("g", 72.0);
        g.motion.borrow_mut().get_mut("g").unwrap().start = Some(2.0);
        g.clock.set(2.2);
        assert_eq!(g.observe("g", true, 3, true), Shape::Rest, "settled at its natural height");
    }

    #[test]
    fn reduced_motion_snaps() {
        let g = Groups::default();
        g.observe("g", true, 3, false);
        assert_eq!(g.observe("g", false, 3, false), Shape::Rest);
    }
}
