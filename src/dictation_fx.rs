//! Deterministic, presentation-only dictation effects shared by the two clients.
//!
//! The draft itself is never changed by this module. Times are seconds on the caller's clock.

/// The opacity of the listening field after the microphone closes.
pub const FADE_SECONDS: f64 = 0.45;
/// Each word resolves from left to right over this interval.
pub const DECODE_SECONDS: f64 = 0.4;
/// Delay between successive words in one transcript update.
pub const WORD_DELAY: f64 = 0.07;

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

pub fn dot(x: f32, y: f32, time: f64, level: f32) -> f32 {
    vignette(x, y) * (0.2 + wave(x, y, time, level) * 0.7)
}

/// Seeded, stable hash for a single character and animation frame.
fn glyph(seed: u64, character: usize, frame: u64) -> char {
    const GLYPHS: &[char] = &[
        'ｱ', 'ｲ', 'ｳ', 'ｴ', 'ｵ', 'ｶ', 'ｷ', 'ｸ', 'ｹ', 'ｺ', '0', '1', '2', '3', '4', '5', '6', '7',
        '8', '9', '+', '*', '/', '=', ':',
    ];
    let mut n = seed
        ^ (character as u64).wrapping_mul(0x9e3779b97f4a7c15)
        ^ frame.wrapping_mul(0xbf58476d1ce4e5b9);
    n ^= n >> 30;
    n = n.wrapping_mul(0xbf58476d1ce4e5b9);
    n ^= n >> 27;
    n = n.wrapping_mul(0x94d049bb133111eb);
    n ^= n >> 31;
    GLYPHS[n as usize % GLYPHS.len()]
}

/// Render a transcript update without changing its canonical text. `stable` is the number of
/// leading characters already resolved; words after it start in sequence. Unicode and punctuation
/// are kept intact so display width and grapheme boundaries cannot be corrupted.
pub fn decode(text: &str, stable: usize, elapsed: f64, seed: u64, reduced_motion: bool) -> String {
    if reduced_motion {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut output = String::with_capacity(text.len());
    let mut i = 0;
    let mut word = 0;
    while i < chars.len() {
        if chars[i].is_whitespace() || i < stable {
            output.push(chars[i]);
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        let count = i - start;
        let progress = ((elapsed - word as f64 * WORD_DELAY) / DECODE_SECONDS).clamp(0.0, 1.0);
        let resolved = (progress * count as f64).floor() as usize;
        let frame = (elapsed.max(0.0) * 12.0).floor() as u64;
        for (j, c) in chars[start..i].iter().copied().enumerate() {
            output.push(if j >= resolved && c.is_ascii_alphanumeric() {
                glyph(seed, start + j, frame)
            } else {
                c
            });
        }
        word += 1;
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_has_soft_edges_and_responds_to_time_and_level() {
        assert_eq!(dot(0.0, 0.5, 0.0, 1.0), 0.0);
        assert!(dot(0.5, 0.5, 0.0, 0.0) > dot(0.5, 0.01, 0.0, 0.0));
        let field = |time, level| {
            (0..9)
                .map(|y| dot(0.4, y as f32 / 8.0, time, level))
                .collect::<Vec<_>>()
        };
        assert_ne!(field(0.0, 1.0), field(1.0, 1.0));
        assert_ne!(field(0.0, 0.0), field(0.0, 1.0));
        assert_eq!(wave(0.5, 0.0, 0.0, 0.0), 0.0);
        assert_eq!(wave(0.5, 0.5, 0.0, 0.0), 1.0);
        assert!((0..40).any(|x| wave(x as f32 / 40.0, 0.25, 1.375, 0.85) > 0.0));
    }

    #[test]
    fn decode_is_seeded_staggered_and_never_changes_final_text() {
        let source = "hello world! 你好";
        let first = decode(source, 0, 0.0, 42, false);
        assert_eq!(first, decode(source, 0, 0.0, 42, false));
        assert_ne!(first, decode(source, 0, 0.0, 43, false));
        assert!(decode(source, 0, 0.4, 42, false).starts_with("hello "));
        assert_ne!(decode(source, 0, 0.4, 42, false), source);
        assert_eq!(decode(source, 0, 2.0, 42, false), source);
        assert_eq!(decode(source, 0, 0.0, 42, true), source);
        assert!(decode(source, 6, 0.0, 42, false).starts_with("hello "));
    }

    #[test]
    fn fade_is_bounded_and_finishes() {
        assert_eq!(fade(4.0, None), 1.0);
        assert_eq!(fade(3.0, Some(4.0)), 1.0);
        assert!((fade(4.225, Some(4.0)) - 0.5).abs() < 0.001);
        assert_eq!(fade(5.0, Some(4.0)), 0.0);
    }
}
