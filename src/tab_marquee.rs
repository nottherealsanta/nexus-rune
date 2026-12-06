//! Hover timing and measurements for overflowing group tab titles.
use std::collections::HashMap;
use rune::Tx;

#[derive(Default)]
pub struct Marquee {
    pub clock: f64,
    pub hovered: Option<(String, f64)>,
    pub widths: HashMap<String, (f32, f32)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_then_moves_and_short_titles_stay_put() {
        let mut m = Marquee::default();
        m.hovered = Some(("long".into(), 1.0));
        m.widths.insert("long".into(), (200.0, 100.0));
        m.clock = 1.5;
        assert_eq!(m.offset("long"), 0.0);
        m.clock = 2.1;
        assert!((m.offset("long") - 30.0).abs() < 0.01);
        m.widths.insert("long".into(), (80.0, 100.0));
        assert_eq!(m.offset("long"), 0.0);
    }
}

impl Marquee {
    pub fn enter(&mut self, key: String, tx: &mut Tx) {
        self.hovered = Some((key, self.clock));
        tx.wake_after(std::time::Duration::from_millis(600));
    }
    pub fn leave(&mut self, key: &str) {
        if self.hovered.as_ref().is_some_and(|(k, _)| k == key) { self.hovered = None; }
    }
    pub fn offset(&self, key: &str) -> f32 {
        let Some((_, start)) = self.hovered.as_ref().filter(|(k, _)| k == key) else { return 0.0 };
        let Some((natural, available)) = self.widths.get(key) else { return 0.0 };
        let overflow = (natural - available).max(0.0);
        if overflow == 0.0 { return 0.0; }
        let elapsed = (self.clock - start).max(0.0) % (1.2 + overflow as f64 / 60.0);
        (((elapsed - 0.6).max(0.0) * 60.0) as f32).min(overflow)
    }
    pub fn poll(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let previous = self.hovered.as_ref().map(|(key, _)| self.offset(key));
        self.clock = clock;
        let Some((key, start)) = &self.hovered else { return false };
        let overflow = self.widths.get(key).is_some_and(|(n, a)| *n > a + 0.5);
        if overflow {
            let delay = if clock - start < 0.6 { ((0.6 - (clock - start)) * 1000.0).ceil() as u64 } else { 33 };
            tx.wake_after(std::time::Duration::from_millis(delay.max(1)));
        }
        previous != Some(self.offset(key))
    }
}
