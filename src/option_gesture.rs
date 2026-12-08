//! Option-only dictation gesture, independent of the clock and audio backend.

#[derive(Default)]
pub struct Gesture {
    down: Option<(bool, f64)>,
    last_tap: Option<f64>,
    hold: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action { None, Start, Stop, Cancel, Toggle }

impl Gesture {
    pub fn press(&mut self, right: bool, now: f64, alone: bool) -> Action {
        if self.down.is_some() { return self.other(); }
        if !alone { self.last_tap = None; return Action::None; }
        if self.last_tap.is_some_and(|last| now - last > 0.4) { self.last_tap = None; }
        self.down = Some((right, now));
        Action::None
    }
    pub fn release(&mut self, right: bool, now: f64, inferred: bool) -> Action {
        let Some((side, start)) = self.down else { return Action::None };
        if side != right { return Action::None; }
        self.down = None;
        if std::mem::take(&mut self.hold) { self.last_tap = None; return Action::Stop; }
        if inferred || now >= start + 0.3 { self.last_tap = None; return Action::None; }
        if self.last_tap.take().is_some() { Action::Toggle }
        else { self.last_tap = Some(now); Action::None }
    }
    pub fn other(&mut self) -> Action {
        self.down = None;
        self.last_tap = None;
        if std::mem::take(&mut self.hold) { Action::Cancel } else { Action::None }
    }
    pub fn poll(&mut self, now: f64, recording: bool) -> Action {
        if self.down.is_some_and(|(_, start)| now >= start + 0.3) && !self.hold && !recording {
            self.hold = true;
            self.last_tap = None;
            return Action::Start;
        }
        Action::None
    }
    pub fn deadline(&self) -> Option<f64> { self.down.filter(|_| !self.hold).map(|(_, t)| t + 0.3) }
    pub fn reset(&mut self) { *self = Self::default(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hold_and_chords() {
        let mut g = Gesture::default();
        assert_eq!(g.press(false, 0.0, true), Action::None);
        assert_eq!(g.poll(0.299, false), Action::None);
        assert_eq!(g.poll(0.3, false), Action::Start);
        assert_eq!(g.release(false, 0.4, false), Action::Stop);
        g.press(false, 1.0, true);
        assert_eq!(g.other(), Action::None);
        assert_eq!(g.poll(1.5, false), Action::None);
        g.press(true, 2.0, true);
        assert_eq!(g.poll(2.301, false), Action::Start);
        assert_eq!(g.other(), Action::Cancel);
        assert_eq!(g.release(true, 2.4, false), Action::None);
    }
    #[test]
    fn taps_and_toggle_recording() {
        let mut g = Gesture::default();
        g.press(false, 0.0, true);
        assert_eq!(g.release(false, 0.1, false), Action::None);
        g.press(true, 0.2, true);
        assert_eq!(g.release(true, 0.25, false), Action::Toggle);
        g.press(true, 0.4, true);
        assert_eq!(g.release(true, 0.5, false), Action::None);
        g.press(false, 0.6, true);
        assert_eq!(g.release(false, 0.7, false), Action::Toggle);
        g.press(false, 1.0, true);
        assert_eq!(g.release(false, 1.1, false), Action::None);
        g.press(true, 1.6, true);
        assert_eq!(g.release(true, 1.7, false), Action::None);
        g.press(false, 2.0, true);
        assert_eq!(g.poll(2.31, true), Action::None);
        assert_eq!(g.release(false, 2.4, false), Action::None);
    }
}
