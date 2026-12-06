//! The activity/context rule under the composer (the TUI's `draw_activity_line`): context
//! occupancy at rest, a travelling segment while the session runs, and the speech model's
//! download instead of both.
//!
//! The bar is drawn from fractions of the composer's width, so it needs no measured layout;
//! the moving segment's phase comes from the frame clock kept in [`Activity`].

use rune::{El, Tx, el, row, text};
use serde_json::Value;

use crate::app::State;
use crate::theme::Tokens;

/// One full back-and-forth sweep of the busy segment. The TUI's loop is shorter; the desktop
/// composer lets the glow travel more slowly so it reads as ambient, not as progress.
const PERIOD: f64 = 3.25;
/// The busy segment is one fifth of the rule's width.
const SEGMENT: f32 = 0.2;

/// The frame clock the busy segment reads.
#[derive(Default)]
pub struct Activity {
    pub clock: f64,
}

/// Advances the animation clock and keeps a frame coming while the viewed session runs.
pub fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    let animate = should_animate(s);
    let changed = animate && (s.activity.clock - clock).abs() > f64::EPSILON;
    s.activity.clock = clock;
    if animate {
        tx.wake_after(std::time::Duration::from_millis(33));
    }
    changed
}

fn should_animate(s: &State) -> bool {
    !reduced_motion(s)
        && !s.is_phone()
        && s.voice.download.is_none()
        && s.model.selected().is_some_and(|id| s.model.busy(id))
}

fn reduced_motion(s: &State) -> bool {
    s.system_reduced_motion.get() || config_reduced_motion(s.config.as_ref())
}

/// Settings › Appearance › Animations (`ui.reduced_motion`), read from the config snapshot.
pub fn config_reduced_motion(config: Option<&Value>) -> bool {
    config
        .and_then(|c| c.pointer("/values/ui/reduced_motion"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The filled share of the rule at rest: the session's context use over its window.
pub fn rest_fill(used: u64, window: u64) -> f32 {
    if window == 0 {
        return 0.0;
    }
    (used as f64 / window as f64).clamp(0.0, 1.0) as f32
}

/// The busy segment's start and width, as fractions of the rule. Reduced motion leaves it
/// parked in the middle, where a still frame cannot be mistaken for the start of a sweep.
pub fn busy_segment(clock: f64, reduced: bool) -> (f32, f32) {
    let travel = 1.0 - SEGMENT;
    let phase = if reduced {
        0.5
    } else {
        let t = clock.rem_euclid(PERIOD) / PERIOD;
        // Cosine is the ease-in-out curve: still at both ends, fastest through the middle.
        (1.0 - (t * std::f64::consts::TAU).cos()) / 2.0
    };
    ((travel as f64 * phase) as f32, SEGMENT)
}

/// Three stacked blurred rects make the bloom: 12 px tall, wider than the segment by 12 px at
/// each end, brightest at the core and fading to nothing at the edges. It stays inside the
/// composer's own gutter so the window's bottom edge does not crop it. The light theme deepens
/// the accent first, because the pastel agent colours otherwise vanish on white.
fn bloom(accent: rune::Color, light: bool, reduced: bool) -> Vec<El> {
    let colour = if light { accent.mix(rune::Color::BLACK, 0.22) } else { accent };
    let (outer, mid, inner) = if reduced { (0.08, 0.12, 0.10) } else { (0.14, 0.22, 0.20) };
    vec![
        el().key("activity-bloom-outer").pin(Some(-12.0), Some(-4.5), Some(-12.0), None)
            .h(12.0).radius(6.0).fill(colour.alpha(outer)).blur(3.0),
        el().key("activity-bloom-mid").pin(Some(-8.0), Some(-3.0), Some(-8.0), None)
            .h(8.0).radius(4.0).fill(colour.alpha(mid)).blur(2.0),
        el().key("activity-bloom-core").pin(Some(-5.0), Some(-1.5), Some(-5.0), None)
            .h(5.0).radius(2.5).fill(colour.alpha(inner)).blur(1.0),
    ]
}

fn light_theme(t: &Tokens) -> bool {
    (t.canvas.r + t.canvas.g + t.canvas.b) / 3.0 > 0.5
}

/// The rule under the composer's location line, or the speech download line in its place.
pub fn bar(s: &State, id: Option<&str>, agent: &str, t: &Tokens) -> El {
    if let Some(download) = &s.voice.download {
        return row().key("activity").w_full().h(16.0).px(21.0).center_y()
            .child(text(download_label(download))
                .font(crate::ui::META).color(t.accent).key("activity-download"));
    }
    let busy = id.is_some_and(|id| s.model.busy(id));
    let fill = id
        .and_then(|id| s.context.get(id))
        .map(|&(used, window)| rest_fill(used, window))
        .unwrap_or(0.0);
    let (start, length) = if busy {
        busy_segment(s.activity.clock, reduced_motion(s))
    } else {
        (0.0, fill)
    };
    let accent = crate::theme::agent_color(t, agent);
    let mut rule = row().key("activity-rule").w_full().h(2.0).radius(1.0).fill(t.border);
    if busy {
        if start > 0.0 {
            rule = rule.child(el().w_frac(start).h(2.0));
        }
        let reduced = reduced_motion(s);
        let mut segment = el().key("activity-segment").w_frac(length).h(2.0);
        for layer in bloom(accent, light_theme(t), reduced) { segment = segment.child(layer); }
        segment = segment.child(el().key("activity-core").pin(Some(0.0), Some(-0.5), Some(0.0), None)
            .h(3.0).radius(1.5).fill(accent));
        segment = segment.child(el().key("activity-highlight").pin(Some(0.0), Some(1.0), Some(0.0), None)
            .h(1.0).radius(0.5).fill(accent.mix(rune::Color::WHITE, 0.5).alpha(if reduced { 0.35 } else { 0.55 })));
        rule = rule.child(segment);
        rule = rule.child(el().grow(1.0).h(2.0));
    } else if fill > 0.0 {
        rule = rule.child(el().key("activity-fill").w_frac(fill).h(2.0).radius(1.0).fill(accent));
        rule = rule.child(el().grow(1.0).h(2.0));
    } else {
        rule = rule.child(el().grow(1.0).h(2.0));
    }
    let tip = tooltip(s, id);
    let mut rows = tip.split('\n');
    // 8 px clear of the window's bottom edge, so the bloom's soft skirt is never cropped.
    let activity = row().key("activity").w_full().h(10.0).mb(8.0).px(21.0).center_y()
        .help(rows.next().unwrap_or_default());
    let activity = rows.fold(activity, |activity, row| activity.help_row(row));
    activity.child(rule)
}

fn download_label(download: &crate::voice::Download) -> String {
    let percent = download
        .bytes_done
        .saturating_mul(100)
        .checked_div(download.bytes_total)
        .map(|value| format!("{}%", value.min(100)));
    match percent {
        Some(percent) => format!(
            "Downloading speech model · {percent} · {} / {}",
            human_bytes(download.bytes_done),
            human_bytes(download.bytes_total)
        ),
        None => "Downloading speech model …".into(),
    }
}

fn human_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000 {
        format!("{:.0} MB", bytes as f64 / 1_000_000.0)
    } else if bytes >= 1_000 {
        format!("{:.0} KB", bytes as f64 / 1_000.0)
    } else {
        format!("{bytes} B")
    }
}

fn tooltip(s: &State, id: Option<&str>) -> String {
    let Some((used, window)) = id.and_then(|id| s.context.get(id)) else {
        return "Context use is not reported yet.".into();
    };
    let mut lines = vec![match window {
        0 => format!("Context: {} tokens (window unknown)", crate::fmt::count(*used)),
        window => format!(
            "Context: {} of {} tokens",
            crate::fmt::count(*used),
            crate::fmt::count(*window)
        ),
    }];
    if *window > 0 {
        lines.push(format!(
            "{}% of the window",
            (100.0 * *used as f64 / *window as f64).round()
        ));
    }
    lines.push("From the session's latest request.".into());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rest_fill_follows_context_usage() {
        assert!((rest_fill(115_500, 1_050_000) - 0.11).abs() < 0.001);
        assert!((rest_fill(840_000, 1_050_000) - 0.8).abs() < 0.001);
        assert_eq!(rest_fill(1_000, 0), 0.0);
        assert_eq!(rest_fill(2_000, 1_000), 1.0);
    }

    #[test]
    fn busy_segment_moves_between_two_times() {
        let (early, width) = busy_segment(PERIOD * 0.1, false);
        let (late, _) = busy_segment(PERIOD * 0.5, false);
        assert!((width - 0.2).abs() < 0.0001);
        assert!(early < 0.1, "early segment starts late: {early}");
        assert!(late > 0.75, "late segment does not reach the end: {late}");
        assert!(early < late);
    }

    #[test]
    fn reduced_motion_keeps_the_segment_still() {
        let still = busy_segment(0.25, true);
        assert_eq!(still, busy_segment(0.8, true));
        assert_eq!(still, busy_segment(3.2, true));
        assert!((still.0 - 0.4).abs() < 0.0001, "not centred: {still:?}");
        assert_eq!(still.1, 0.2);
    }

    #[test]
    fn the_sweep_is_slow_and_eases_through_the_middle() {
        assert!((3.0..=3.5).contains(&PERIOD), "period is {PERIOD}");
        let (start, _) = busy_segment(0.0, false);
        let (eighth, _) = busy_segment(PERIOD / 8.0, false);
        let (quarter, _) = busy_segment(PERIOD / 4.0, false);
        let (middle, _) = busy_segment(PERIOD / 2.0, false);
        assert!((start - 0.0).abs() < 0.001);
        assert!((middle - 0.8).abs() < 0.001);
        assert!((quarter - 0.4).abs() < 0.001);
        // Ease-in-out: the first eighth covers less than half the first quarter's ground.
        assert!(eighth < 0.2, "start of the sweep is not eased: {eighth}");
    }

    #[test]
    fn download_line_shows_percent_and_bytes() {
        let download = crate::voice::Download { bytes_done: 5_000_000, bytes_total: 10_000_000 };
        assert_eq!(download_label(&download), "Downloading speech model · 50% · 5 MB / 10 MB");
        assert_eq!(download_label(&crate::voice::Download { bytes_done: 0, bytes_total: 0 }), "Downloading speech model …");
    }

    #[test]
    fn the_animations_setting_reads_the_config_snapshot() {
        assert!(config_reduced_motion(Some(&serde_json::json!({"values": {"ui": {"reduced_motion": true}}}))));
        assert!(!config_reduced_motion(Some(&serde_json::json!({"values": {"ui": {"reduced_motion": false}}}))));
        assert!(!config_reduced_motion(Some(&serde_json::json!({"values": {}}))));
        assert!(!config_reduced_motion(None));
    }
}
