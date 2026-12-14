//! The launch splash: the `_/` mark, animated from the first frame, until the live UI replaces it.
//!
//! The logo is drawn in `text.primary` from the first frame; an ambient field of faint drifting
//! dots (`text.faint`), intro particles converging on the logo, and a light sweep across the logo
//! move on the clock alone. After five seconds of waiting one quiet "Starting Nexus Core…" line
//! shows under the logo. Once the first live frame is ready (and at least 1000 ms have passed)
//! the logo flashes for 160 ms and a full-height curtain wipes left to right over 450 ms, its
//! leading edge a three-cell `▓▒░` band; right of the edge the splash stays drawn, left of it the
//! live UI underneath shows through.
//!
//! With reduced motion the logo is static and the splash cuts straight to the live UI when ready.
//! A failed connection dismisses the splash so the error is readable.
//!
//! Continuous motion is published through `rune::Live` bindings from `poll`, so frames repaint
//! without rebuilding or relayouting the view; redraws stop once the splash is done.

use std::cell::Cell;
use std::time::Duration;

use rune::{Color, El, Live, TextStyle, col, el, row, text};

use crate::app::State;
use crate::model::Conn;
use crate::theme::Tokens;

const LOGO: [&str; 5] = [
    "    _/      _/",
    "   _/_/    _/",
    "  _/  _/  _/",
    " _/    _/_/",
    "_/      _/",
];
/// OpenMono's advance is 0.6 em; one 15 pt cell is 9 pt, the curtain band's cell size.
const LOGO_CELL_W: f32 = 9.0;
const LOGO_LINE_H: f32 = 20.0;
const LOGO_COLS: usize = 14;
const LOGO_ADVANCE: f32 = 0.6;
const LOGO_ROW_RATIO: f32 = 4.0 / 3.0;
/// The mark's block is centred and sized to about a fifth of the window width.
const LOGO_WIDTH_FRACTION: f32 = 0.20;
const LOGO_MIN_SIZE: f32 = 22.0;
const LOGO_MAX_SIZE: f32 = 80.0;

/// Time from launch before the flash, letting the intro settle (480 ms) and holding the splash.
pub const MIN_HOLD_SECS: f64 = 1.0;
/// Time for the intro particles to settle on the logo.
pub const INTRO_SECS: f64 = 0.48;
pub const FLASH_SECS: f64 = 0.16;
/// Duration of the curtain wipe across the whole window.
pub const CURTAIN_SECS: f64 = 0.45;
pub const SLOW_SECS: f64 = 5.0;
const SWEEP_FRAMES: f64 = 4.0;
const STAGGER: f32 = 0.6;
const BAND_CELLS: usize = 3;
const BAND_W: f32 = LOGO_CELL_W;
const BAND_TOTAL: f32 = BAND_CELLS as f32 * BAND_W;
const DOT: f32 = 2.4;
const MAX_AMBIENT: usize = 96;
const GLOW_W: f32 = 96.0;
const AMBIENT_VX: f32 = 24.0;
const AMBIENT_VY: f32 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Loading,
    Flash,
    Curtain,
    Done,
}

struct Target {
    row: usize,
    col: usize,
}

fn targets() -> Vec<Target> {
    let mut out = Vec::new();
    for (row, line) in LOGO.iter().enumerate() {
        for (col, ch) in line.chars().enumerate() {
            if ch != ' ' {
                out.push(Target { row, col });
            }
        }
    }
    out
}

fn ambient_count(w: f32, h: f32) -> usize {
    let cells = (w / LOGO_CELL_W).max(1.0) * (h / LOGO_LINE_H).max(1.0);
    ((cells / 48.0).round() as i32).clamp(24, MAX_AMBIENT as i32) as usize
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Deterministic per-particle hash (splitmix64 finaliser over the index), as in the TUI.
fn hash(index: usize) -> u64 {
    let mut x = (index as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn frac(hv: u64, shift: u32) -> f32 {
    (((hv >> shift) % 10_000) as f32) / 10_000.0
}

fn reconnect_attempt(why: &str) -> Option<usize> {
    why.strip_prefix("reconnecting: attempt ")
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse().ok())
}

struct Layout {
    font_size: f32,
    cell_w: f32,
    logo_line_h: f32,
    logo_w: f32,
    logo_h: f32,
    block_gap: f32,
    note_size: f32,
    note_h: f32,
    block_h: f32,
    left: f32,
    top: f32,
    sweep_w: f32,
    sweep_h: f32,
    intro_dot: f32,
    flash_w: f32,
    flash_h: f32,
    blur: f32,
}

fn layout(w: f32, h: f32) -> Layout {
    let font_size = ((w * LOGO_WIDTH_FRACTION) / (LOGO_COLS as f32 * LOGO_ADVANCE))
        .clamp(LOGO_MIN_SIZE, LOGO_MAX_SIZE);
    let cell_w = font_size * LOGO_ADVANCE;
    let logo_line_h = font_size * LOGO_ROW_RATIO;
    let logo_w = LOGO_COLS as f32 * cell_w;
    let logo_h = LOGO.len() as f32 * logo_line_h;
    let block_gap = (font_size * 1.2).max(18.0);
    let note_size = (font_size * 0.55).clamp(15.0, 24.0);
    let note_h = note_size * 1.5;
    let block_h = logo_h + block_gap + note_h;
    Layout {
        font_size,
        cell_w,
        logo_line_h,
        logo_w,
        logo_h,
        block_gap,
        note_size,
        note_h,
        block_h,
        left: ((w - logo_w) * 0.5).max(0.0),
        top: ((h - block_h) * 0.5).max(0.0),
        sweep_w: logo_w * 0.72,
        sweep_h: logo_h * 1.48,
        intro_dot: (font_size * 0.20).clamp(3.4, 8.0),
        flash_w: logo_w * 2.0,
        flash_h: logo_h * 1.8,
        blur: (font_size * 0.38).clamp(5.0, 14.0),
    }
}

fn clear_rect(w: f32, h: f32, l: &Layout) -> (f32, f32, f32, f32) {
    let width = (l.logo_w * 1.5).max(260.0).min(w.max(1.0));
    let x = (l.left + l.logo_w * 0.5 - width * 0.5).max(0.0);
    let y = (l.top - l.note_h * 0.5).max(0.0);
    let height = (l.block_h + l.note_h).min(h.max(1.0));
    (x, y, width, height)
}

/// Left edge of the splash (the curtain front) at curtain progress `p` in `0..=1`.
pub fn curtain_edge(p: f32, w: f32) -> f32 {
    ease_in_out(p) * (w.max(0.0) + BAND_TOTAL)
}

pub struct Splash {
    started: Option<f64>,
    ready_at: Option<f64>,
    dismissed: bool,
    animate: Cell<bool>,
    phase: Phase,
    slow_shown: bool,
    clock: f64,
    size: Cell<(f32, f32)>,
    targets: Vec<Target>,
    ambient_pos: Vec<Live<[f32; 2]>>,
    ambient_color: Vec<Live<Color>>,
    intro_pos: Vec<Live<[f32; 2]>>,
    intro_opacity: Vec<Live<f32>>,
    clip_rect: Live<[f32; 4]>,
    content_offset: Live<[f32; 2]>,
    band_offset: [Live<[f32; 2]>; BAND_CELLS],
    glow_offset: Live<[f32; 2]>,
    glow_opacity: Live<f32>,
    sweep_offset: Live<[f32; 2]>,
    sweep_opacity: Live<f32>,
    flash_offset: Live<[f32; 2]>,
    flash_opacity: Live<f32>,
}

impl Default for Splash {
    fn default() -> Self {
        let targets = targets();
        let intro = targets.len();
        Self {
            started: None,
            ready_at: None,
            dismissed: false,
            animate: Cell::new(true),
            phase: Phase::Loading,
            slow_shown: false,
            clock: 0.0,
            size: Cell::new((0.0, 0.0)),
            ambient_pos: (0..MAX_AMBIENT).map(|_| Live::new([0.0, 0.0])).collect(),
            ambient_color: (0..MAX_AMBIENT).map(|_| Live::new(Color::TRANSPARENT)).collect(),
            intro_pos: (0..intro).map(|_| Live::new([0.0, 0.0])).collect(),
            intro_opacity: (0..intro).map(|_| Live::new(0.0)).collect(),
            clip_rect: Live::new([0.0, 0.0, 0.0, 0.0]),
            content_offset: Live::new([0.0, 0.0]),
            band_offset: [Live::new([0.0, 0.0]), Live::new([0.0, 0.0]), Live::new([0.0, 0.0])],
            glow_offset: Live::new([0.0, 0.0]),
            glow_opacity: Live::new(0.0),
            sweep_offset: Live::new([0.0, 0.0]),
            sweep_opacity: Live::new(0.0),
            flash_offset: Live::new([0.0, 0.0]),
            flash_opacity: Live::new(0.0),
            targets,
        }
    }
}

impl Splash {
    fn elapsed(&self) -> f64 {
        self.started.map_or(0.0, |s| (self.clock - s).max(0.0))
    }

    fn flash_start(&self) -> Option<f64> {
        let start = self.started?;
        self.ready_at.map(|ready| ready.max(start + MIN_HOLD_SECS))
    }

    fn curtain_start(&self) -> Option<f64> {
        self.flash_start().map(|f| f + FLASH_SECS)
    }

    /// The phase at `now` from the clock and readiness alone.
    fn phase_at(&self, now: f64) -> Phase {
        if self.dismissed {
            return Phase::Done;
        }
        if !self.animate.get() {
            return if self.ready_at.is_some() { Phase::Done } else { Phase::Loading };
        }
        let Some(ready) = self.ready_at else { return Phase::Loading };
        let start = self.started.unwrap_or(now);
        let flash = ready.max(start + MIN_HOLD_SECS);
        if now < flash {
            Phase::Loading
        } else if now < flash + FLASH_SECS {
            Phase::Flash
        } else if now < flash + FLASH_SECS + CURTAIN_SECS {
            Phase::Curtain
        } else {
            Phase::Done
        }
    }

    fn curtain_progress(&self, now: f64) -> f32 {
        let Some(start) = self.curtain_start() else { return 0.0 };
        ((now - start) / CURTAIN_SECS).clamp(0.0, 1.0) as f32
    }

    /// Publish the whole animation state for `self.clock` into the Live bindings. Safe to call
    /// from both `poll` and `view`; the bindings only notify when a value actually changes.
    fn apply_live(&self, t: &Tokens, w: f32, h: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let elapsed = self.elapsed();
        let animate = self.animate.get();
        let l = layout(w, h);
        let dark = (t.canvas.r + t.canvas.g + t.canvas.b) / 3.0 < 0.5;

        let edge = if self.phase == Phase::Curtain && animate {
            curtain_edge(self.curtain_progress(self.clock), w)
        } else {
            0.0
        };
        self.clip_rect.set([edge, 0.0, (w - edge).max(0.0), h]);
        self.content_offset.set([-edge, 0.0]);

        for (i, live) in self.band_offset.iter().enumerate() {
            let x = edge - BAND_W * (BAND_CELLS - i) as f32;
            live.set([x, 0.0]);
        }
        let glow_center = edge - BAND_TOTAL * 0.5;
        self.glow_offset.set([glow_center - GLOW_W * 0.5, 0.0]);
        self.glow_opacity.set(if self.phase == Phase::Curtain && animate { 1.0 } else { 0.0 });

        // Ambient field.
        let count = ambient_count(w, h);
        let (cx, cy, cw, ch) = clear_rect(w, h, &l);
        for i in 0..MAX_AMBIENT {
            if i >= count || !animate {
                self.ambient_color[i].set(t.faint.alpha(0.0));
                continue;
            }
            let hv = hash(i + 1000);
            let vx_raw = ((hv >> 32) % 7) as i32 - 3;
            let vx = if vx_raw == 0 { 1.0 } else { vx_raw as f32 };
            let vy = ((hv >> 44) % 5) as i32 - 2;
            let x0 = frac(hv, 0) * w;
            let y0 = frac(hv, 20) * h;
            let period = elapsed as f32;
            let x = (x0 + period * vx * AMBIENT_VX).rem_euclid(w.max(1.0));
            let y = (y0 + period * vy as f32 * AMBIENT_VY).rem_euclid(h.max(1.0));
            let in_clear = x >= cx && x < cx + cw && y >= cy && y < cy + ch;
            if in_clear {
                self.ambient_color[i].set(t.faint.alpha(0.0));
                continue;
            }
            let twinkle_phase = ((elapsed / 1.5) + (hv % 3) as f64 / 3.0).rem_euclid(1.0);
            let lift = if twinkle_phase < 1.0 / 3.0 {
                (std::f32::consts::PI * (twinkle_phase * 3.0) as f32).sin().max(0.0)
            } else {
                0.0
            };
            let color = t.faint.mix(t.text, 0.78 * lift);
            self.ambient_pos[i].set([x - DOT * 0.5, y - DOT * 0.5]);
            self.ambient_color[i].set(color);
        }

        // Intro particles converging on the logo.
        let progress = if animate { (elapsed / INTRO_SECS).clamp(0.0, 1.0) as f32 } else { 1.0 };
        let intro_active = animate && progress < 1.0 && self.phase == Phase::Loading;
        for (i, target) in self.targets.iter().enumerate() {
            if !intro_active {
                self.intro_opacity[i].set(0.0);
                continue;
            }
            let hv = hash(i);
            let sx = frac(hv, 0) * w;
            let sy = frac(hv, 20) * h;
            let delay = ((hv >> 40) % 17) as f32 / 16.0 * STAGGER;
            let k = ((progress - delay) / (1.0 - STAGGER)).clamp(0.0, 1.0);
            let e = ease_out(k);
            let tx = l.left + (target.col as f32 + 0.5) * l.cell_w;
            let ty = l.top + (target.row as f32 + 0.5) * l.logo_line_h;
            let x = sx + (tx - sx) * e;
            let y = sy + (ty - sy) * e;
            let fade = 1.0 - ((k - 0.72) / 0.28).clamp(0.0, 1.0);
            self.intro_pos[i].set([x - l.intro_dot * 0.5, y - l.intro_dot * 0.5]);
            self.intro_opacity[i].set(fade * fade);
        }

        // Light sweep across the logo while Core is still starting.
        let waiting = animate && self.ready_at.is_none() && self.phase == Phase::Loading;
        if waiting {
            let cell = (elapsed / (SWEEP_FRAMES * 0.008)).rem_euclid(LOGO_COLS as f64 + 16.0) - 8.0;
            let center = l.left + cell as f32 * l.cell_w;
            self.sweep_offset.set([
                center - l.sweep_w * 0.5,
                l.top + l.logo_h * 0.5 - l.sweep_h * 0.5,
            ]);
            self.sweep_opacity.set(1.0);
        } else {
            self.sweep_opacity.set(0.0);
        }

        // Flash of the logo when the first live frame is ready.
        let flash = if animate && self.phase == Phase::Flash {
            self.flash_start().map_or(0.0, |fs| {
                let k = ((self.clock - fs) / FLASH_SECS).clamp(0.0, 1.0) as f32;
                1.0 - (k * 2.0 - 1.0).abs()
            })
        } else {
            0.0
        };
        self.flash_offset.set([
            l.left - (l.flash_w - l.logo_w) * 0.5,
            l.top - (l.flash_h - l.logo_h) * 0.5,
        ]);
        self.flash_opacity.set(flash * if dark { 1.0 } else { 0.7 });
    }

    pub fn view(&self, t: &Tokens, w: f32, h: f32) -> Option<El> {
        if self.phase == Phase::Done {
            return None;
        }
        self.size.set((w, h));
        self.apply_live(t, w, h);
        let dark = (t.canvas.r + t.canvas.g + t.canvas.b) / 3.0 < 0.5;
        let l = layout(w, h);
        let logo_font = TextStyle::new(l.font_size, 500.0).lh(l.logo_line_h).mono();
        let note_font = TextStyle::new(l.note_size, 400.0).lh(l.note_h).mono();

        // Everything inside the curtain viewport (the full-window splash shifted by -edge).
        let mut content = col()
            .key("splash-content")
            .absolute(0.0, 0.0)
            .w(w)
            .h(h)
            .fill(t.canvas)
            .live_offset(&self.content_offset);

        // Ambient field: tiny drifting dots, some slowly twinkling toward text.primary.
        for i in 0..MAX_AMBIENT {
            content = content.child(
                el()
                    .key(format!("splash-ambient-{i}"))
                    .absolute(0.0, 0.0)
                    .size(DOT, DOT)
                    .radius(DOT * 0.5)
                    .fill(t.faint)
                    .live_offset(&self.ambient_pos[i])
                    .live_fill(&self.ambient_color[i])
                    .a11y_hidden(),
            );
        }

        // Light sweep: a soft oval beam drifting across the logo block while waiting.
        let beam = if dark { 0.14 } else { 0.07 };
        content = content.child(
            el()
                .key("splash-sweep")
                .absolute(0.0, 0.0)
                .size(l.sweep_w, l.sweep_h)
                .radial_gradient(
                    [0.5, 0.5],
                    [l.sweep_w * 0.5, l.sweep_h * 0.5],
                    [
                        (0.0, t.text.alpha(beam)),
                        (0.42, t.text.alpha(beam * 0.55)),
                        (0.75, t.text.alpha(beam * 0.16)),
                        (1.0, t.text.alpha(0.0)),
                    ],
                )
                .live_offset(&self.sweep_offset)
                .live_opacity(&self.sweep_opacity)
                .a11y_hidden(),
        );

        // A soft halo behind the flash, then a blurred copy of the logo itself lights up around
        // its strokes rather than a featureless blob.
        let bloom = if dark { t.text.alpha(0.08) } else { t.text.alpha(0.04) };
        let bloom_mid = if dark { t.text.alpha(0.03) } else { t.text.alpha(0.015) };
        content = content.child(
            el()
                .key("splash-flash-halo")
                .absolute(0.0, 0.0)
                .size(l.flash_w, l.flash_h)
                .radial_gradient(
                    [0.5, 0.5],
                    [l.flash_w * 0.5, l.flash_h * 0.5],
                    [
                        (0.0, bloom),
                        (0.45, bloom_mid),
                        (1.0, t.text.alpha(0.0)),
                    ],
                )
                .live_offset(&self.flash_offset)
                .live_opacity(&self.flash_opacity)
                .a11y_hidden(),
        );

        // Intro particles flying into the wordmark.
        for i in 0..self.targets.len() {
            content = content.child(
                el()
                    .key(format!("splash-intro-{i}"))
                    .absolute(0.0, 0.0)
                    .size(l.intro_dot, l.intro_dot)
                    .radius(l.intro_dot * 0.5)
                    .fill(t.faint)
                    .live_offset(&self.intro_pos[i])
                    .live_opacity(&self.intro_opacity[i])
                    .a11y_hidden(),
            );
        }

        // The flash: a blurred copy of the logo behind the crisp mark, brightening over 160 ms.
        let mut flash_logo = col()
            .key("splash-flash")
            .absolute(l.left, l.top)
            .w(l.logo_w)
            .h(l.logo_h)
            .gap(0.0)
            .blur(l.blur)
            .live_opacity(&self.flash_opacity)
            .a11y_hidden();
        for line in LOGO {
            flash_logo = flash_logo.child(text(line).font(logo_font).color(t.text));
        }
        content = content.child(flash_logo);

        // The `_/` mark, crisp mono text in text.primary.
        let mut logo = col()
            .key("splash-logo")
            .absolute(l.left, l.top)
            .w(l.logo_w)
            .h(l.logo_h)
            .gap(0.0)
            .role("img")
            .label("Starting Nexus Core");
        for line in LOGO {
            logo = logo.child(text(line).font(logo_font).color(t.text));
        }
        content = content.child(logo);

        // Quiet slow-start line after five waiting seconds.
        if self.slow_shown {
            content = content.child(
                row()
                    .key("splash-slow")
                    .absolute(0.0, l.top + l.logo_h + l.block_gap)
                    .w(w)
                    .h(l.note_h)
                    .justify_center()
                    .items_center()
                    .child(text("Starting Nexus Core…").font(note_font).color(t.muted)),
            );
        }

        let clip = el()
            .key("splash-clip")
            .absolute(0.0, 0.0)
            .w(w)
            .h(h)
            .clip_rounded(0.0)
            .live_rect(&self.clip_rect)
            .child(content);

        // A very subtle soft glow around the three-cell curtain edge.
        let glow = if dark { 0.05 } else { 0.03 };
        let band_glow = el()
            .key("splash-band-glow")
            .absolute(0.0, 0.0)
            .size(GLOW_W, h)
            .linear_gradient(
                std::f32::consts::FRAC_PI_2,
                [
                    (0.0, t.text.alpha(0.0)),
                    (0.35, t.text.alpha(glow * 0.3)),
                    (0.5, t.text.alpha(glow)),
                    (0.65, t.text.alpha(glow * 0.3)),
                    (1.0, t.text.alpha(0.0)),
                ],
            )
            .live_offset(&self.glow_offset)
            .live_opacity(&self.glow_opacity)
            .a11y_hidden();

        // Leading edge: three crisp full-height cells echoing ▓▒░.
        let alphas = [0.9_f32, 0.55, 0.25];
        let mut root = el()
            .key("splash")
            .absolute(0.0, 0.0)
            .w(w)
            .h(h)
            .child(clip)
            .child(band_glow);
        for (i, alpha) in alphas.iter().enumerate() {
            root = root.child(
                el()
                    .key(format!("splash-band-{i}"))
                    .absolute(0.0, 0.0)
                    .size(BAND_W, h)
                    .fill(t.text.alpha(*alpha))
                    .live_offset(&self.band_offset[i])
                    .a11y_hidden(),
            );
        }
        Some(root)
    }
}

/// Track readiness and animation, publish Live values, and ask for the next frame only while the
/// splash animates. Returns true when the view must rebuild (slow-start line or removal).
pub fn poll(s: &mut State, clock: f64, reduced: bool, tx: &mut rune::Tx) -> bool {
    let splash = &mut s.splash;
    let animate = !reduced;
    splash.animate.set(animate);
    splash.clock = clock;
    if splash.started.is_none() {
        splash.started = Some(clock);
    }
    let started = splash.started.unwrap_or(clock);

    let failed = match &s.conn {
        Conn::Offline(why) if why.starts_with("reconnecting:") => reconnect_attempt(why).is_some_and(|n| n >= 2),
        Conn::Offline(_) | Conn::Incompatible { .. } => true,
        Conn::Connecting | Conn::Live => false,
    };
    if failed {
        splash.dismissed = true;
    }

    let ready = s.conn == Conn::Live && s.model.generation.is_some();
    if ready && splash.ready_at.is_none() {
        splash.ready_at = Some(clock);
    }

    let phase = splash.phase_at(clock);
    let prev_phase = splash.phase;
    splash.phase = phase;

    let waiting = animate && splash.ready_at.is_none() && (clock - started) >= SLOW_SECS;
    let slow_changed = waiting != splash.slow_shown;
    splash.slow_shown = waiting;

    let (w, h) = splash.size.get();
    if w > 0.0 && h > 0.0 {
        let tokens = crate::theme::tokens(s.resolved_dark.get());
        splash.apply_live(tokens, w, h);
    }

    let changed = slow_changed || (phase == Phase::Done && prev_phase != Phase::Done);
    if phase == Phase::Done {
        return changed;
    }
    if animate {
        tx.wake_after(Duration::ZERO);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn splash_with(start: f64, ready: Option<f64>, animate: bool) -> Splash {
        Splash { started: Some(start), ready_at: ready, animate: Cell::new(animate), ..Splash::default() }
    }

    #[test]
    fn timeline_holds_intro_then_flashes_then_curtains() {
        let s = splash_with(0.0, Some(0.1), true);
        assert_eq!(s.phase_at(0.0), Phase::Loading);
        assert_eq!(s.phase_at(0.479), Phase::Loading, "intro particles still settling");
        assert_eq!(s.phase_at(0.999), Phase::Loading, "minimum hold is 1000 ms");
        assert_eq!(s.phase_at(1.0), Phase::Flash);
        assert_eq!(s.phase_at(1.159), Phase::Flash);
        assert_eq!(s.phase_at(1.16), Phase::Curtain);
        assert_eq!(s.phase_at(1.609), Phase::Curtain);
        assert_eq!(s.phase_at(1.61), Phase::Done);
    }

    #[test]
    fn splash_plays_on_every_launch_even_when_ready_immediately() {
        let s = splash_with(0.0, Some(0.0), true);
        assert_eq!(s.phase_at(0.5), Phase::Loading);
        assert_eq!(s.phase_at(1.05), Phase::Flash);
        assert_eq!(s.phase_at(1.3), Phase::Curtain);
        assert_eq!(s.phase_at(2.0), Phase::Done);
    }

    #[test]
    fn readiness_after_the_hold_starts_flash_at_once() {
        let s = splash_with(0.0, Some(2.5), true);
        assert_eq!(s.phase_at(2.49), Phase::Loading);
        assert_eq!(s.phase_at(2.5), Phase::Flash);
        assert_eq!(s.phase_at(2.66), Phase::Curtain);
        assert_eq!(s.phase_at(2.66 + CURTAIN_SECS), Phase::Done);
    }

    #[test]
    fn reduced_motion_is_static_and_cuts_when_ready() {
        let mut s = splash_with(0.0, None, false);
        assert_eq!(s.phase_at(5.0), Phase::Loading);
        s.ready_at = Some(1.0);
        assert_eq!(s.phase_at(1.0), Phase::Done);
    }

    #[test]
    fn failed_connection_dismisses_immediately() {
        let mut s = splash_with(0.0, None, true);
        s.dismissed = true;
        assert_eq!(s.phase_at(0.01), Phase::Done);
        assert!(!matches!(s.phase_at(0.01), Phase::Loading | Phase::Flash | Phase::Curtain));
        assert_eq!(reconnect_attempt("reconnecting: attempt 2 in 1.0s (x)"), Some(2));
        assert_eq!(reconnect_attempt("reconnecting: attempt 1 in 0.5s (x)"), Some(1));
    }

    #[test]
    fn curtain_edge_is_smooth_monotonic_and_clears_the_window() {
        let w = 1440.0;
        assert_eq!(curtain_edge(0.0, w), 0.0);
        assert_eq!(curtain_edge(1.0, w), w + BAND_TOTAL);
        let mut prev = -1.0;
        for i in 0..=45 {
            let p = i as f32 / 45.0;
            let x = curtain_edge(p, w);
            assert!(x >= prev, "monotonic at {p}: {x} after {prev}");
            prev = x;
        }
        // Slow start and end: the first and last tenths cover less than the middle tenth.
        let early = curtain_edge(0.1, w) - curtain_edge(0.0, w);
        let middle = curtain_edge(0.6, w) - curtain_edge(0.5, w);
        let late = curtain_edge(1.0, w) - curtain_edge(0.9, w);
        assert!(early < middle && late < middle, "gentle ease-in-out: {early} {middle} {late}");
        assert!((curtain_edge(0.5, w) - (w + BAND_TOTAL) * 0.5).abs() < 0.01);
    }

    #[test]
    fn logo_targets_match_the_mark() {
        let t = targets();
        assert_eq!(t.len(), LOGO.iter().map(|r| r.chars().filter(|c| *c != ' ').count()).sum::<usize>());
        assert!(t.iter().all(|p| p.row < LOGO.len() && p.col < LOGO_COLS));
        assert_eq!(ambient_count(1440.0, 900.0), MAX_AMBIENT);
        assert!(ambient_count(400.0, 300.0) >= 24);
        for (w, h) in [(1440.0, 900.0), (1920.0, 1080.0), (1200.0, 800.0)] {
            let l = layout(w, h);
            let share = l.logo_w / w;
            assert!((0.18..=0.22).contains(&share), "logo share at {w}x{h}: {share}");
            assert!(l.font_size >= LOGO_MIN_SIZE);
        }
        let phone = layout(390.0, 844.0);
        assert!(phone.font_size == LOGO_MIN_SIZE);
        assert!(phone.logo_w / 390.0 < 0.6, "phone logo stays within the window");
    }

    #[test]
    fn live_bindings_follow_intro_flash_and_curtain() {
        let t = crate::theme::tokens(true);
        let mut s = splash_with(0.0, None, true);

        s.clock = 0.24;
        s.phase = s.phase_at(s.clock);
        s.apply_live(t, 1440.0, 900.0);
        assert_eq!(s.phase, Phase::Loading);
        assert!(s.intro_opacity.iter().any(|o| o.get() > 0.0), "intro particles in flight");
        assert!(s.sweep_opacity.get() > 0.5, "sweep runs while waiting");
        assert_eq!(s.flash_opacity.get(), 0.0);
        assert_eq!(s.glow_opacity.get(), 0.0);

        s.ready_at = Some(0.0);
        s.clock = 1.08;
        s.phase = s.phase_at(s.clock);
        s.apply_live(t, 1440.0, 900.0);
        assert_eq!(s.phase, Phase::Flash);
        assert!(s.flash_opacity.get() > 0.9, "flash peaks mid-way");
        assert!(s.sweep_opacity.get() < 0.1, "sweep stops once ready");
        assert!(s.intro_opacity.iter().all(|o| o.get() == 0.0));

        let w = 1440.0;
        s.clock = 1.16 + 0.45 * 0.3;
        s.phase = s.phase_at(s.clock);
        s.apply_live(t, w, 900.0);
        assert_eq!(s.phase, Phase::Curtain);
        let edge = curtain_edge(0.3, w);
        let clip = s.clip_rect.get();
        assert!((clip[0] - edge).abs() < 0.01);
        assert!((clip[2] - (w - edge)).abs() < 0.01);
        assert_eq!(s.content_offset.get(), [-edge, 0.0]);
        let band0 = s.band_offset[0].get()[0];
        assert!((band0 - (edge - BAND_TOTAL)).abs() < 0.01);
        assert!(s.glow_opacity.get() > 0.5);
        assert_eq!(s.flash_opacity.get(), 0.0);

        s.clock = 1.61;
        assert_eq!(s.phase_at(s.clock), Phase::Done);
    }

    #[test]
    fn reduced_motion_publishes_no_decorative_motion() {
        let t = crate::theme::tokens(true);
        let mut s = splash_with(0.0, None, false);
        s.clock = 0.5;
        s.phase = s.phase_at(s.clock);
        s.apply_live(t, 1440.0, 900.0);
        assert!(s.ambient_color.iter().all(|c| c.get().a == 0.0));
        assert!(s.intro_opacity.iter().all(|o| o.get() == 0.0));
        assert_eq!(s.sweep_opacity.get(), 0.0);
        assert_eq!(s.flash_opacity.get(), 0.0);
        assert_eq!(s.glow_opacity.get(), 0.0);
    }
}
