//! Presentation-only dictation effects shared by the two clients: the microphone's dot ribbon.
//! The draft itself is never changed by this module; times are seconds on the caller's clock.

/// The opacity of the listening field after the microphone closes.
pub const FADE_SECONDS: f64 = 0.45;

/// A smooth fade from full opacity at `stopped` to zero.
pub fn fade(now: f64, stopped: Option<f64>) -> f32 {
    match stopped {
        None => 1.0,
        Some(at) => (1.0 - ((now - at) / FADE_SECONDS).clamp(0.0, 1.0)) as f32,
    }
}

/// Dot strength at normalized coordinates. Three crossing waves travel through a soft vignette.
/// `level` is normalized microphone energy; silence still has a quiet, nearly flat ribbon.
pub fn vignette(x: f32, y: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let y = y.clamp(0.0, 1.0);
    (std::f32::consts::PI * x).sin().max(0.0).sqrt()
        * (std::f32::consts::PI * y).sin().max(0.0).sqrt()
}

/// Proximity to the three thin, crossing wave lines, independent of the base grid.
pub fn wave(x: f32, y: f32, time: f64, level: f32) -> f32 {
    let phase = (time % 10_000.0) as f32 * 1.15;
    let envelope = (0.5 + 0.5 * (x * 12.0 - phase * 0.2).cos()).powi(2);
    let amplitude = (0.015 + 0.40 * level.clamp(0.0, 1.0).sqrt()) * envelope;
    let mut ribbon: f32 = 0.0;
    for offset in [0.0_f32, 2.05, 4.1] {
        let centre = 0.5 + amplitude * (x * 20.0 - phase + offset).sin();
        if (y - centre).abs() < 0.073 {
            ribbon = 1.0;
        }
    }
    ribbon
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_has_soft_edges_and_responds_to_time_and_level() {
        assert_eq!(wave(0.5, 0.0, 0.0, 0.0), 0.0);
        assert_eq!(wave(0.5, 0.5, 0.0, 0.0), 1.0);
        assert!((0..40).any(|x| wave(x as f32 / 40.0, 0.25, 1.375, 0.85) > 0.0));
        let field = |time, level| {
            (0..9)
                .map(|y| vignette(0.4, y as f32 / 8.0) * wave(0.4, y as f32 / 8.0, time, level))
                .collect::<Vec<_>>()
        };
        assert_ne!(field(0.0, 1.0), field(1.0, 1.0));
        assert_ne!(field(0.0, 0.0), field(0.0, 1.0));
    }

    #[test]
    fn fade_is_bounded_and_finishes() {
        assert_eq!(fade(4.0, None), 1.0);
        assert_eq!(fade(3.0, Some(4.0)), 1.0);
        assert!((fade(4.225, Some(4.0)) - 0.5).abs() < 0.001);
        assert_eq!(fade(5.0, Some(4.0)), 0.0);
    }
}
