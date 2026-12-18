//! Whole-UI zoom, browser-page-like steps persisted in client preferences.

pub const STEPS: [f32; 11] = [0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];

/// The next or previous step from `current`; stops at the ends.
pub fn step(current: f32, dir: i32) -> f32 {
    let current = normalize(current);
    if dir > 0 {
        STEPS.into_iter().find(|&k| k > current + 1e-4).unwrap_or(STEPS[STEPS.len() - 1])
    } else if dir < 0 {
        STEPS.iter().rev().copied().find(|&k| k < current - 1e-4).unwrap_or(STEPS[0])
    } else {
        current
    }
}

pub fn reset() -> f32 { 1.0 }

/// A persisted zoom as Rune's `Cx::zoom` accepts it.
pub fn normalize(k: f32) -> f32 {
    if k.is_finite() { k.clamp(0.1, 10.0) } else { 1.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_steps_through_the_browser_levels_and_stops_at_the_ends() {
        let mut k = 1.0;
        let up: Vec<f32> = (0..7).map(|_| { k = step(k, 1); k }).collect();
        assert_eq!(up, [1.1, 1.25, 1.5, 1.75, 2.0, 2.0, 2.0]);
        let down: Vec<f32> = (0..12).map(|_| { k = step(k, -1); k }).collect();
        assert_eq!(down, [1.75, 1.5, 1.25, 1.1, 1.0, 0.9, 0.8, 0.75, 0.67, 0.5, 0.5, 0.5]);
        assert_eq!(reset(), 1.0);
    }

    #[test]
    fn persisted_zoom_is_clamped_and_non_finite_falls_back_to_100_percent() {
        assert_eq!(normalize(f32::NAN), 1.0);
        assert_eq!(normalize(f32::INFINITY), 1.0);
        assert_eq!(normalize(0.01), 0.1);
        assert_eq!(normalize(20.0), 10.0);
        assert_eq!(normalize(1.25), 1.25);
    }
}
