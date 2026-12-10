//! A seekable overview of a recording's peak envelope.

use std::sync::Arc;

use rune::shape::Shape;
use rune::{Cursor, Drag, El, Phase, Tx, el};

use crate::theme::Tokens;

/// Convert a local horizontal coordinate to a clamped recording position.
pub fn x_to_progress(x: f32, width: f32) -> f64 {
    if !x.is_finite() || !width.is_finite() || width <= 0.0 { return 0.0; }
    (x as f64 / width as f64).clamp(0.0, 1.0)
}

/// Take the maximum of every peak overlapping each equally sized bar.
pub fn resample_peaks(peaks: &[f32], bars: usize) -> Vec<f32> {
    if bars == 0 || peaks.is_empty() { return vec![0.0; bars]; }
    (0..bars).map(|i| {
        let start = (i as u128 * peaks.len() as u128 / bars as u128) as usize;
        let end = (((i + 1) as u128 * peaks.len() as u128 + bars as u128 - 1) / bars as u128) as usize;
        peaks[start..end].iter().copied().filter(|v| v.is_finite())
            .fold(0.0_f32, f32::max).clamp(0.0, 1.0)
    }).collect()
}

/// A full-size seek surface. The caller supplies its size and current theme tokens.
/// Drag events report the position on down, move and release; cancelled releases are ignored.
pub fn waveform<S: 'static>(
    id: &str,
    peaks: Arc<[f32]>,
    progress: f64,
    disabled: bool,
    t: &Tokens,
    on_seek: impl Fn(&mut S, f64, &mut Tx) + 'static,
) -> El {
    let progress = if progress.is_finite() { progress.clamp(0.0, 1.0) } else { 0.0 };
    let (played, unplayed, head) = if disabled {
        (t.faint, t.faint, t.muted)
    } else {
        (t.accent, t.muted, t.text)
    };
    let canvas = rune::canvas_with(move |size, _| {
        let (w, h) = (size[0].max(0.0), size[1].max(0.0));
        let at = w * progress as f32;
        let mut shape = Shape::new();
        if peaks.is_empty() {
            shape = shape.rounded_rect([0.0, (h - 1.0) / 2.0, w, 1.0], 0.0, unplayed);
            shape = shape.rounded_rect([0.0, (h - 1.0) / 2.0, at, 1.0], 0.0, played);
        } else {
            let bars = (w / 3.0).ceil() as usize;
            for (i, peak) in resample_peaks(&peaks, bars).into_iter().enumerate() {
                let x = i as f32 * 3.0;
                let bw = (w - x).min(2.0).max(0.0);
                let bh = (peak * h).max(1.0).min(h);
                let y = (h - bh) / 2.0;
                let pw = (at - x).clamp(0.0, bw);
                if bw > pw { shape = shape.rounded_rect([x + pw, y, bw - pw, bh], 0.0, unplayed); }
                if pw > 0.0 { shape = shape.rounded_rect([x, y, pw, bh], 0.0, played); }
            }
        }
        if w > 0.0 && h > 0.0 {
            shape = shape.rounded_rect([(at - 0.5).clamp(0.0, (w - 1.0).max(0.0)), 0.0, w.min(1.0), h], 0.0, head);
        }
        shape
    }).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    let surface = el().key(id.to_owned()).role("slider").label("Recording position").child(canvas);
    if disabled { surface } else {
        surface.cursor(Cursor::Pointer).on_drag(move |s: &mut S, d: &mut Drag, tx| {
            if d.phase != Phase::Up || !d.cancelled() {
                on_seek(s, x_to_progress(d.x, d.w), tx);
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_is_clamped() {
        assert_eq!(x_to_progress(-1.0, 100.0), 0.0);
        assert_eq!(x_to_progress(40.0, 100.0), 0.4);
        assert_eq!(x_to_progress(101.0, 100.0), 1.0);
        assert_eq!(x_to_progress(1.0, 0.0), 0.0);
        assert_eq!(x_to_progress(f32::NAN, 10.0), 0.0);
    }

    #[test]
    fn peaks_cover_every_bar() {
        assert_eq!(resample_peaks(&[0.1, 0.8, 0.3, 0.4], 2), vec![0.8, 0.4]);
        assert_eq!(resample_peaks(&[0.2, 0.9], 4), vec![0.2, 0.2, 0.9, 0.9]);
        assert_eq!(resample_peaks(&[0.2, 0.9, 0.3], 2), vec![0.9, 0.9]);
        assert_eq!(resample_peaks(&[], 2), vec![0.0, 0.0]);
        assert!(resample_peaks(&[1.0], 0).is_empty());
    }
}
