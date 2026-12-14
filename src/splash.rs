//! The launch splash: the `_/` mark, animated from the first frame, until the live UI replaces it.
//!
//! The splash is drawn literally on a virtual character grid, like the TUI: a terminal-sized grid
//! about 140 columns wide (scaled from Rune's mono cell metrics, never smaller than the UI mono
//! cell) is centred in the window. Glyphs, dots, particles, glow and the curtain band all scale
//! with the cell; the ambient field, intro particles, a light running through the logo's `_/`
//! glyph groups (each group brightens and carries a tight text glow), the flash and the full-height
//! `▓▒░` curtain all use the TUI's hashes, math and 8 ms frame constants.
//!
//! With reduced motion the logo is static and the splash cuts straight to the live UI when ready.
//! A failed connection dismisses the splash so the error is readable.
//!
//! Continuous motion is published through `rune::Live` bindings from `poll`, so frames repaint
//! without rebuilding or relayouting the view; redraws stop once the splash is done.

use std::cell::Cell;
use std::time::Duration;

use rune::{Color, El, Live, LiveText, TextStyle, col, el, text};

use crate::app::State;
use crate::model::Conn;
use crate::theme::Tokens;
use crate::ui::MONO;

const LOGO: [&str; 5] = [
    "    _/      _/",
    "   _/_/    _/",
    "  _/  _/  _/",
    " _/    _/_/",
    "_/      _/",
];
const LOGO_ROWS: usize = LOGO.len();
const LOGO_WIDTH: usize = 14;
/// The splash clock tick, matching the TUI (8 ms).
const FRAME_MS: f64 = 8.0;
/// Intro particles settle on the clock alone (480 ms).
const INTRO_FRAMES: u32 = 60;
/// Least time before the flash (1000 ms from launch), even when ready.
const MIN_FRAMES: u32 = 125;
const FLASH_FRAMES: u32 = 20;
const CURTAIN_STEP: u32 = 4;
const CURTAIN_WIDTH: u32 = 3;
/// Frames per column step of the light sweep across the logo while waiting.
const SWEEP_FRAMES: u32 = 4;
/// Frames of waiting (5 s) before one quiet "Starting Nexus Core…" line shows.
const SLOW_FRAMES: u32 = 625;
/// Share of the intro range over which particle start times are staggered.
const STAGGER: f32 = 0.6;
/// Sub-cell steps per cell of the ambient field's position.
const AMBIENT_SUBCELL: i64 = 48;
/// Width of the text block the ambient field keeps clear of, in cells.
const BLOCK_WIDTH: i32 = 48;
const MAX_AMBIENT: usize = 96;
/// Typical terminal width in columns the splash grid is sized to (clamped by the UI mono cell).
const TARGET_COLS: f32 = 140.0;
/// OpenMono's advance in ems; used to turn a cell width into a mono font size.
const MONO_ADVANCE: f32 = 0.6;
/// Half-width, in logo cells, of one glyph group's sweep glow pulse.
const GLOW_SPAN: f32 = 1.25;

/// Time for the intro particles to settle on the logo.
pub const INTRO_SECS: f64 = 0.48;
/// Duration of the flash.
pub const FLASH_SECS: f64 = 0.16;
/// Waiting time before the quiet slow-start line.
pub const SLOW_SECS: f64 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Loading,
    Flash,
    Curtain,
    Done,
}

#[derive(Clone, Copy, Debug)]
struct Target {
    row: usize,
    col: usize,
}

#[derive(Clone, Copy, Debug)]
struct Glyph {
    row: usize,
    col: usize,
    symbol: char,
}

#[derive(Clone, Debug)]
struct Group {
    glyphs: Vec<Glyph>,
    start: usize,
}

#[derive(Clone, Copy, Debug)]
struct Grid {
    cols: usize,
    rows: usize,
    cell_w: f32,
    cell_h: f32,
    font_size: f32,
    x: f32,
    y: f32,
}

impl Grid {
    fn cell_xy(&self, col: i32, row: i32) -> (f32, f32) {
        (
            self.x + col as f32 * self.cell_w,
            self.y + row as f32 * self.cell_h,
        )
    }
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

/// The logo's `_/` glyph groups, left to right by their first column.
fn groups() -> Vec<Group> {
    let mut out = Vec::new();
    for (row, line) in LOGO.iter().enumerate() {
        let chars: Vec<char> = line.chars().collect();
        let mut col = 0;
        while col < chars.len() {
            if chars[col] == ' ' {
                col += 1;
                continue;
            }
            let start = col;
            let mut glyphs = vec![Glyph { row, col, symbol: chars[col] }];
            if chars[col] == '_' && chars.get(col + 1) == Some(&'/') {
                glyphs.push(Glyph { row, col: col + 1, symbol: '/' });
                col += 2;
            } else {
                col += 1;
            }
            out.push(Group { glyphs, start });
        }
    }
    out.sort_by_key(|g| g.start);
    out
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

fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn reconnect_attempt(why: &str) -> Option<usize> {
    why.strip_prefix("reconnecting: attempt ")
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse().ok())
}

/// One monospace cell's advance in points from the active text system, with the font's known
/// 0.6 em advance as a fallback before a window's text system is lent.
fn cell_w() -> f32 {
    if let Some((advance, _, _)) = rune::text::ascii_metrics(MONO) {
        let w = (b'0'..=b'9')
            .map(|b| advance[(b - 0x20) as usize])
            .fold(0.0_f32, f32::max);
        if w.is_finite() && w > 0.0 {
            return w;
        }
    }
    0.6 * MONO.size
}

fn cell_h() -> f32 {
    if MONO.line_height > 0.0 {
        MONO.line_height
    } else {
        1.25 * MONO.size
    }
}

fn grid_for(w: f32, h: f32, cw: f32, ch: f32) -> Grid {
    let cols = ((w / cw).floor() as i64).clamp(1, u16::MAX as i64) as usize;
    let rows = ((h / ch).floor() as i64).clamp(1, u16::MAX as i64) as usize;
    Grid {
        cols,
        rows,
        cell_w: cw,
        cell_h: ch,
        font_size: cw / MONO_ADVANCE,
        x: (w - cols as f32 * cw) * 0.5,
        y: (h - rows as f32 * ch) * 0.5,
    }
}

/// A terminal-sized cell for a `w`-point window: about 140 columns wide, keeping the UI mono
/// cell's aspect ratio, and never smaller than the UI mono cell itself (phones keep it).
fn scaled_cell(w: f32, ui_w: f32, ui_h: f32) -> (f32, f32) {
    let cw = (w / TARGET_COLS).max(ui_w);
    let aspect = if ui_w > 0.0 { ui_h / ui_w } else { 1.25 };
    (cw, cw * aspect)
}

fn grid_metrics(w: f32, h: f32) -> Grid {
    let (cw, ch) = scaled_cell(w, cell_w(), cell_h());
    grid_for(w, h, cw, ch)
}

fn ambient_count(cols: usize, rows: usize) -> usize {
    (cols * rows / 48).clamp(6, MAX_AMBIENT)
}

/// Cell of ambient particle `index` in a `cols` x `rows` grid at `frame`.
fn ambient_cell(index: usize, frame: u32, cols: usize, rows: usize) -> (i32, i32) {
    let hv = hash(index + 1000);
    let (w, h) = (cols as i64, rows as i64);
    let vx = ((hv >> 32) % 7) as i64 - 3;
    let vx = if vx == 0 { 1 } else { vx };
    let vy = ((hv >> 44) % 5) as i64 - 2;
    let t = i64::from(frame);
    let x = (((hv % w as u64) as i64) * AMBIENT_SUBCELL + t * vx).rem_euclid(w * AMBIENT_SUBCELL);
    let y = ((((hv >> 20) % h as u64) as i64) * AMBIENT_SUBCELL + t * vy / 2)
        .rem_euclid(h * AMBIENT_SUBCELL);
    ((x / AMBIENT_SUBCELL) as i32, (y / AMBIENT_SUBCELL) as i32)
}

/// Top-left grid cell of the logo block: the logo, a blank row, then the slow-start line.
fn logo_cell(g: &Grid) -> (i32, i32) {
    let height = LOGO_ROWS as i32 + 2;
    let top = (g.rows as i32 - height).max(0) / 2;
    let left = (g.cols as i32 - LOGO_WIDTH as i32).max(0) / 2;
    (left, top)
}

/// The text block ambient particles keep clear of, in grid cells: (x, y, w, h).
fn keep_clear(g: &Grid, top: i32) -> (i32, i32, i32, i32) {
    let height = LOGO_ROWS as i32 + 2;
    let block = BLOCK_WIDTH.max(LOGO_WIDTH as i32) + 4;
    let clear_left = (g.cols as i32 - block).max(0) / 2;
    let x = clear_left.max(0);
    let y = (top - 1).max(0);
    let w = block.min(g.cols as i32);
    let h = (height + 2).min(g.rows as i32);
    (x, y, w, h)
}

pub struct Splash {
    started: Option<f64>,
    ready_frame: Option<u32>,
    dismissed: bool,
    animate: Cell<bool>,
    phase: Phase,
    slow_shown: bool,
    clock: f64,
    size: Cell<(f32, f32)>,
    cols: Cell<u16>,
    targets: Vec<Target>,
    groups: Vec<Group>,
    ambient_pos: Vec<Live<[f32; 2]>>,
    ambient_color: Vec<Live<Color>>,
    ambient_glyph: Vec<LiveText>,
    intro_pos: Vec<Live<[f32; 2]>>,
    intro_opacity: Vec<Live<f32>>,
    intro_glyph: Vec<LiveText>,
    logo_color: Vec<Live<Color>>,
    glow_tight: Vec<Live<f32>>,
    glow_soft: Vec<Live<f32>>,
    clip_rect: Live<[f32; 4]>,
    content_offset: Live<[f32; 2]>,
    band_offset: [Live<[f32; 2]>; CURTAIN_WIDTH as usize],
}

impl Default for Splash {
    fn default() -> Self {
        let targets = targets();
        let groups = groups();
        let intro = targets.len();
        let group_count = groups.len();
        Self {
            started: None,
            ready_frame: None,
            dismissed: false,
            animate: Cell::new(true),
            phase: Phase::Loading,
            slow_shown: false,
            clock: 0.0,
            size: Cell::new((0.0, 0.0)),
            cols: Cell::new(0),
            targets,
            groups,
            ambient_pos: (0..MAX_AMBIENT).map(|_| Live::new([0.0, 0.0])).collect(),
            ambient_color: (0..MAX_AMBIENT)
                .map(|_| Live::new(Color::TRANSPARENT))
                .collect(),
            ambient_glyph: (0..MAX_AMBIENT).map(|_| LiveText::new("·")).collect(),
            intro_pos: (0..intro).map(|_| Live::new([0.0, 0.0])).collect(),
            intro_opacity: (0..intro).map(|_| Live::new(0.0)).collect(),
            intro_glyph: (0..intro).map(|_| LiveText::new("·")).collect(),
            logo_color: (0..group_count).map(|_| Live::new(Color::WHITE)).collect(),
            glow_tight: (0..group_count).map(|_| Live::new(0.0)).collect(),
            glow_soft: (0..group_count).map(|_| Live::new(0.0)).collect(),
            clip_rect: Live::new([0.0, 0.0, 0.0, 0.0]),
            content_offset: Live::new([0.0, 0.0]),
            band_offset: [
                Live::new([0.0, 0.0]),
                Live::new([0.0, 0.0]),
                Live::new([0.0, 0.0]),
            ],
        }
    }
}

impl Splash {
    fn frame_for(&self, now: f64) -> u32 {
        let start = self.started.unwrap_or(now);
        let elapsed = (now - start).max(0.0);
        ((elapsed * 1000.0 / FRAME_MS) + 1e-9).floor() as u32
    }

    /// First frame at which the flash starts, once `ready` was reached.
    fn complete_frame(&self) -> Option<u32> {
        self.ready_frame.map(|r| r.max(MIN_FRAMES))
    }

    fn flash_amount(&self, frame: u32) -> f32 {
        match self.complete_frame() {
            Some(done) if self.animate.get() && frame >= done && frame < done + FLASH_FRAMES => {
                let k = (frame - done) as f32 + 0.5;
                1.0 - (k / FLASH_FRAMES as f32 * 2.0 - 1.0).abs()
            }
            _ => 0.0,
        }
    }

    /// Left edge of the curtain's leading column: 4 cells per 8 ms tick after the flash.
    fn curtain_col(&self, frame: u32) -> Option<u32> {
        let start = self.complete_frame()? + FLASH_FRAMES;
        Some(frame.saturating_sub(start) * CURTAIN_STEP)
    }

    fn phase_at(&self, now: f64) -> Phase {
        self.phase_at_cols(now, self.cols.get())
    }

    fn phase_at_cols(&self, now: f64, cols: u16) -> Phase {
        if self.dismissed {
            return Phase::Done;
        }
        if !self.animate.get() {
            return if self.ready_frame.is_some() {
                Phase::Done
            } else {
                Phase::Loading
            };
        }
        let Some(done) = self.complete_frame() else {
            return Phase::Loading;
        };
        let frame = self.frame_for(now);
        if frame < done {
            Phase::Loading
        } else if frame < done + FLASH_FRAMES {
            Phase::Flash
        } else if self
            .curtain_col(frame)
            .is_some_and(|col| col < u32::from(cols) + CURTAIN_WIDTH)
        {
            Phase::Curtain
        } else {
            Phase::Done
        }
    }

    /// Publish the whole animation state for `self.clock` into the Live bindings. Safe to call
    /// from both `poll` and `view`; the bindings only notify when a value actually changes.
    fn apply_live(&self, t: &Tokens, w: f32, h: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let g = grid_metrics(w, h);
        let animate = self.animate.get();
        let frame = self.frame_for(self.clock);
        let flash = self.flash_amount(frame);
        let peak = t.highlight;
        let logo_color = t.text;
        let (left, top) = logo_cell(&g);

        // Logo glyph groups: a light runs left to right through the `_/` groups while waiting.
        let waiting = animate && self.ready_frame.is_none();
        let beam = waiting.then(|| {
            (frame as f32 / SWEEP_FRAMES as f32) % (LOGO_WIDTH as f32 + 16.0) - 8.0
        });
        for (i, group) in self.groups.iter().enumerate() {
            let sweep = beam.map_or(0.0, |b| {
                let center = group.start as f32 + (group.glyphs.len() as f32 - 1.0) * 0.5;
                let d = (b - center).abs();
                let k = (1.0 - d / GLOW_SPAN).clamp(0.0, 1.0);
                k * k * (3.0 - 2.0 * k)
            });
            let glow = if flash > 0.0 { flash } else { sweep };
            let crisp = if flash > 0.0 { peak } else { logo_color.mix(peak, sweep) };
            self.logo_color[i].set(crisp);
            self.glow_tight[i].set(glow);
            self.glow_soft[i].set(glow * 0.85);
        }

        // Ambient field: dim and bright dots drifting over the whole grid, off the logo block.
        let count = ambient_count(g.cols, g.rows);
        let (kx, ky, kw, kh) = keep_clear(&g, top);
        for i in 0..MAX_AMBIENT {
            if i >= count || !animate {
                self.ambient_color[i].set(t.faint.alpha(0.0));
                continue;
            }
            let (cx, cy) = ambient_cell(i, frame, g.cols, g.rows);
            if cx >= kx && cx < kx + kw && cy >= ky && cy < ky + kh {
                self.ambient_color[i].set(t.faint.alpha(0.0));
                continue;
            }
            let bright = (u64::from(frame / 60) + hash(i + 1000) % 3).is_multiple_of(3);
            let (glyph, color) = if bright {
                ("•", t.text)
            } else {
                ("·", t.faint)
            };
            let (x, y) = g.cell_xy(cx, cy);
            self.ambient_pos[i].set([x, y]);
            self.ambient_color[i].set(color);
            self.ambient_glyph[i].set(glyph);
        }

        // Intro particles converging on the logo's glyph cells as glyphs.
        let progress = if animate {
            (frame as f32 / INTRO_FRAMES as f32).min(1.0)
        } else {
            1.0
        };
        for (i, target) in self.targets.iter().enumerate() {
            if !animate {
                self.intro_opacity[i].set(0.0);
                continue;
            }
            let hv = hash(i);
            let sx = (hv % g.cols as u64) as i32;
            let sy = ((hv >> 20) % g.rows as u64) as i32;
            let delay = ((hv >> 40) % 17) as f32 / 16.0 * STAGGER;
            let k = ((progress - delay) / (1.0 - STAGGER)).clamp(0.0, 1.0);
            if k >= 1.0 {
                self.intro_opacity[i].set(0.0);
                continue;
            }
            let e = ease(k);
            let tx = left + target.col as i32;
            let ty = top + target.row as i32;
            let x = sx + ((tx - sx) as f32 * e).round() as i32;
            let y = sy + ((ty - sy) as f32 * e).round() as i32;
            let (px, py) = g.cell_xy(x, y);
            self.intro_pos[i].set([px, py]);
            self.intro_opacity[i].set(1.0);
            self.intro_glyph[i].set(if k < 0.5 { "·" } else { "•" });
        }

        // Curtain: the splash stays put and the live UI shows left of the advancing column.
        let curtain = self.phase == Phase::Curtain && animate;
        let col = if curtain {
            self.curtain_col(frame).unwrap_or(0)
        } else {
            0
        };
        let edge = if curtain {
            g.x + col as f32 * g.cell_w
        } else {
            0.0
        };
        self.clip_rect.set([edge, 0.0, (w - edge).max(0.0), h]);
        self.content_offset.set([-edge, 0.0]);
        for (i, live) in self.band_offset.iter().enumerate() {
            let x = g.x + (col as f32 - CURTAIN_WIDTH as f32 + i as f32) * g.cell_w;
            live.set([x, 0.0]);
        }
    }

    pub fn view(&self, t: &Tokens, w: f32, h: f32) -> Option<El> {
        if self.phase == Phase::Done {
            return None;
        }
        let g = grid_metrics(w, h);
        self.cols.set(g.cols.min(u16::MAX as usize) as u16);
        self.size.set((w, h));
        self.apply_live(t, w, h);
        let (left, top) = logo_cell(&g);
        let glyph_font = TextStyle::new(g.font_size, 400.0).lh(g.cell_h).mono();
        let logo_font = TextStyle::new(g.font_size, 500.0).lh(g.cell_h).mono();
        let peak = t.highlight;
        let logo_x = g.x + left as f32 * g.cell_w;
        let logo_y = g.y + top as f32 * g.cell_h;
        let logo_span = LOGO_WIDTH as f32 * g.cell_w;
        let logo_h = LOGO_ROWS as f32 * g.cell_h;

        // Everything inside the curtain viewport (the full-window splash shifted by -edge so the
        // drawn cells stay put as the clip's left edge advances).
        let mut content = col()
            .key("splash-content")
            .absolute(0.0, 0.0)
            .w(w)
            .h(h)
            .fill(t.canvas)
            .live_offset(&self.content_offset);

        // Ambient field: dim `·` and bright `•` glyphs on the character grid.
        for i in 0..MAX_AMBIENT {
            content = content.child(
                text("·")
                    .font(glyph_font)
                    .color(t.faint)
                    .key(format!("splash-ambient-{i}"))
                    .absolute(0.0, 0.0)
                    .size(g.cell_w, g.cell_h)
                    .live_offset(&self.ambient_pos[i])
                    .live_text_color(&self.ambient_color[i])
                    .live_text(&self.ambient_glyph[i])
                    .a11y_hidden(),
            );
        }

        // Intro particles converging on the logo's glyph cells.
        for i in 0..self.targets.len() {
            content = content.child(
                text("·")
                    .font(glyph_font)
                    .color(t.faint)
                    .key(format!("splash-intro-{i}"))
                    .absolute(0.0, 0.0)
                    .size(g.cell_w, g.cell_h)
                    .live_offset(&self.intro_pos[i])
                    .live_opacity(&self.intro_opacity[i])
                    .live_text(&self.intro_glyph[i])
                    .a11y_hidden(),
            );
        }

        // Per-group glow behind the crisp logo: blurred copies of the group's own glyphs, so the
        // glow hugs the strokes instead of painting a blob.
        let glow_scale = g.font_size / MONO.size;
        for (gi, group) in self.groups.iter().enumerate() {
            let gx = g.x + (left + group.start as i32) as f32 * g.cell_w;
            let gy = g.y + (top + group.glyphs[0].row as i32) as f32 * g.cell_h;
            let gw = group.glyphs.len() as f32 * g.cell_w;
            for (sigma, opacity, key) in [
                (1.8 * glow_scale, &self.glow_tight[gi], format!("splash-glow-tight-{gi}")),
                (4.2 * glow_scale, &self.glow_soft[gi], format!("splash-glow-soft-{gi}")),
            ] {
                let mut glow = el()
                    .key(key)
                    .absolute(gx, gy)
                    .size(gw, g.cell_h)
                    .blur(sigma)
                    .live_opacity(opacity)
                    .a11y_hidden();
                for glyph in &group.glyphs {
                    glow = glow.child(
                        text(glyph.symbol.to_string())
                            .font(logo_font)
                            .color(peak)
                            .absolute((glyph.col - group.start) as f32 * g.cell_w, 0.0),
                    );
                }
                content = content.child(glow);
            }
        }

        // The `_/` mark, crisp mono glyphs in text.primary on the grid.
        let mut logo = col()
            .key("splash-logo")
            .absolute(logo_x, logo_y)
            .w(logo_span)
            .h(logo_h)
            .role("img")
            .label("Starting Nexus Core");
        for (gi, group) in self.groups.iter().enumerate() {
            for glyph in &group.glyphs {
                logo = logo.child(
                    text(glyph.symbol.to_string())
                        .font(logo_font)
                        .color(t.text)
                        .key(format!("splash-logo-{}-{}", glyph.row, glyph.col))
                        .absolute(glyph.col as f32 * g.cell_w, glyph.row as f32 * g.cell_h)
                        .live_text_color(&self.logo_color[gi])
                        .a11y_hidden(),
                );
            }
        }
        content = content.child(logo);

        // Quiet slow-start line after five waiting seconds.
        if self.slow_shown {
            let note = "Starting Nexus Core…";
            let note_cols = note.chars().count() as i32;
            let nx = (g.cols as i32 - note_cols).max(0) / 2;
            let (x, y) = g.cell_xy(nx, top + LOGO_ROWS as i32 + 1);
            content = content.child(
                text(note)
                    .font(glyph_font)
                    .color(t.muted)
                    .key("splash-slow")
                    .absolute(x, y),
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

        // Full-height three-column `▓▒░` curtain band.
        let band_rows = (h / g.cell_h).ceil().max(1.0) as usize;
        let band_font = TextStyle::new(g.cell_h / 1.25, 400.0).lh(g.cell_h).mono();
        let glyphs = ["▓", "▒", "░"];
        let mut root = el().key("splash").absolute(0.0, 0.0).w(w).h(h).child(clip);
        for i in 0..CURTAIN_WIDTH as usize {
            let column = vec![glyphs[i]; band_rows].join("\n");
            root = root.child(
                text(column)
                    .font(band_font)
                    .color(t.text)
                    .key(format!("splash-band-{i}"))
                    .absolute(0.0, 0.0)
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

    let failed = match &s.conn {
        Conn::Offline(why) if why.starts_with("reconnecting:") => {
            reconnect_attempt(why).is_some_and(|n| n >= 2)
        }
        Conn::Offline(_) | Conn::Incompatible { .. } => true,
        Conn::Connecting | Conn::Live => false,
    };
    if failed {
        splash.dismissed = true;
    }

    let ready = s.conn == Conn::Live && s.model.generation.is_some();
    if ready && splash.ready_frame.is_none() {
        splash.ready_frame = Some(splash.frame_for(clock));
    }

    let phase = splash.phase_at(clock);
    let prev_phase = splash.phase;
    splash.phase = phase;

    let frame = splash.frame_for(clock);
    let waiting = animate && splash.ready_frame.is_none() && frame >= SLOW_FRAMES;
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

    fn splash_with(start: f64, ready: Option<u32>, animate: bool, cols: u16) -> Splash {
        Splash {
            started: Some(start),
            ready_frame: ready,
            animate: Cell::new(animate),
            cols: Cell::new(cols),
            ..Splash::default()
        }
    }

    #[test]
    fn timeline_holds_intro_then_flashes_then_curtains_four_cells_a_tick() {
        let s = splash_with(0.0, Some(12), true, 40);
        assert_eq!(s.phase_at(0.0), Phase::Loading);
        assert_eq!(s.phase_at(0.999), Phase::Loading, "minimum hold is 1000 ms");
        assert_eq!(s.phase_at(1.0), Phase::Flash);
        assert_eq!(s.phase_at(1.159), Phase::Flash);
        assert_eq!(s.phase_at(1.16), Phase::Curtain);
        // 40 columns + 3 curtain columns at 4 columns per 8 ms tick: 11 ticks = 88 ms.
        assert_eq!(s.phase_at(1.16 + 0.080), Phase::Curtain);
        assert_eq!(s.phase_at(1.16 + 0.088), Phase::Done);
    }

    #[test]
    fn splash_plays_on_every_launch_even_when_ready_immediately() {
        let s = splash_with(0.0, Some(0), true, 80);
        assert_eq!(s.phase_at(0.5), Phase::Loading);
        assert_eq!(s.phase_at(1.05), Phase::Flash);
        assert_eq!(s.phase_at(1.3), Phase::Curtain);
        assert_eq!(s.phase_at(2.0), Phase::Done);
    }

    #[test]
    fn readiness_after_the_hold_starts_flash_at_once() {
        let mut s = splash_with(0.0, None, true, 40);
        s.ready_frame = Some(s.frame_for(2.5));
        assert_eq!(s.ready_frame, Some(312));
        assert_eq!(s.phase_at(2.49), Phase::Loading);
        assert_eq!(s.phase_at(2.5), Phase::Flash);
        assert_eq!(s.phase_at(2.66), Phase::Curtain);
        assert_eq!(s.phase_at(2.66 + 0.09), Phase::Done);
    }

    #[test]
    fn intro_settles_at_480ms_and_flash_is_160ms() {
        assert!((INTRO_SECS - 0.48).abs() < 1e-9);
        assert!((FLASH_SECS - 0.16).abs() < 1e-9);
        assert!((SLOW_SECS - 5.0).abs() < 1e-9);
        let s = splash_with(0.0, Some(0), true, 400);
        assert_eq!(s.complete_frame(), Some(MIN_FRAMES));
        assert_eq!(s.phase_at(0.48), Phase::Loading);
        assert_eq!(s.phase_at(1.0), Phase::Flash);
        assert_eq!(s.phase_at(1.16), Phase::Curtain);
    }

    #[test]
    fn reduced_motion_is_static_and_cuts_when_ready() {
        let mut s = splash_with(0.0, None, false, 80);
        assert_eq!(s.phase_at(5.0), Phase::Loading);
        s.ready_frame = Some(1);
        assert_eq!(s.phase_at(1.0), Phase::Done);
        let t = crate::theme::tokens(true);
        s.clock = 0.5;
        s.phase = s.phase_at(s.clock);
        s.apply_live(t, 1440.0, 900.0);
        assert!(s.ambient_color.iter().all(|c| c.get().a == 0.0));
        assert!(s.intro_opacity.iter().all(|o| o.get() == 0.0));
        assert!(s.glow_tight.iter().all(|o| o.get() == 0.0));
        assert!(s.glow_soft.iter().all(|o| o.get() == 0.0));
    }

    #[test]
    fn failed_connection_dismisses_immediately() {
        let mut s = splash_with(0.0, None, true, 80);
        s.dismissed = true;
        assert_eq!(s.phase_at(0.01), Phase::Done);
        assert_eq!(reconnect_attempt("reconnecting: attempt 2 in 1.0s (x)"), Some(2));
        assert_eq!(reconnect_attempt("reconnecting: attempt 1 in 0.5s (x)"), Some(1));
    }

    #[test]
    fn grid_is_a_140_column_terminal_grid_and_stays_centred() {
        let (cw, ch) = scaled_cell(1920.0, 7.2, 18.0);
        assert!((cw - 1920.0 / 140.0).abs() < 1e-4);
        assert!((ch - cw * 2.5).abs() < 1e-4);
        let g = grid_for(1920.0, 1080.0, cw, ch);
        assert_eq!(g.cols, 140);
        assert_eq!(g.rows, 31);
        assert!((g.x).abs() < 1e-4);
        assert!((g.y - (1080.0 - 31.0 * ch) * 0.5).abs() < 1e-3);
        let odd = grid_for(1921.0, 1081.0, cw, ch);
        assert_eq!((odd.cols, odd.rows), (140, 31));
        assert!(odd.x > 0.0 && odd.x < cw * 0.5);
        let tiny = grid_for(1.0, 1.0, cw, ch);
        assert_eq!((tiny.cols, tiny.rows), (1, 1));
        // Phones and narrow windows keep the UI mono cell, scaling only above it.
        assert_eq!(scaled_cell(390.0, 7.2, 18.0), (7.2, 18.0));
        assert_eq!(scaled_cell(360.0, 7.2, 18.0), (7.2, 18.0));
        let (wide, tall) = scaled_cell(1440.0, 7.2, 18.0);
        assert!((wide - 1440.0 / 140.0).abs() < 1e-4);
        assert!((tall - wide * 2.5).abs() < 1e-4);
    }

    #[test]
    fn logo_scales_with_the_cell_but_keeps_its_charcount() {
        let (cw, ch) = scaled_cell(1920.0, 7.2, 18.0);
        let g = grid_for(1920.0, 1080.0, cw, ch);
        let (left, top) = logo_cell(&g);
        assert_eq!(left, (g.cols as i32 - 14) / 2);
        assert_eq!(top, (g.rows as i32 - 7) / 2);
        assert_eq!(LOGO_WIDTH, 14);
        assert_eq!(LOGO_ROWS, 5);
        // About a tenth of the 1920-pt window, matching the TUI's normal-size mark.
        let share = 14.0 * g.cell_w / 1920.0;
        assert!((0.09..=0.11).contains(&share), "logo share {share}");
        assert!((g.font_size - cw / 0.6).abs() < 1e-4);
    }

    #[test]
    fn logo_groups_are_the_thirteen_underscore_slash_pairs_left_to_right() {
        let groups = groups();
        assert_eq!(groups.len(), 13);
        assert!(groups.iter().all(|g| g.glyphs.len() == 2));
        assert_eq!(
            groups.iter().map(|g| g.start).collect::<Vec<_>>(),
            (0..13).collect::<Vec<_>>()
        );
        assert_eq!(groups.iter().map(|g| g.glyphs.len()).sum::<usize>(), 26);
        assert_eq!(targets().len(), 26);
    }

    #[test]
    fn ambient_matches_the_tui_cell_math_and_stays_in_the_grid() {
        let (cols, rows) = (80, 24);
        assert_eq!(ambient_count(cols, rows), 40);
        assert_eq!(ambient_count(4, 4), 6);
        assert_eq!(ambient_count(200, 60), MAX_AMBIENT);
        for i in 0..ambient_count(cols, rows) {
            for frame in [0, 1, 59, 60, 300] {
                let (x, y) = ambient_cell(i, frame, cols, rows);
                assert!((0..cols as i32).contains(&x));
                assert!((0..rows as i32).contains(&y));
            }
        }
        assert_eq!(ambient_cell(0, 0, cols, rows), ambient_cell(0, 0, cols, rows));
    }

    #[test]
    fn live_bindings_follow_intro_sweep_flash_and_curtain() {
        let t = crate::theme::tokens(true);
        let mut s = splash_with(0.0, None, true, 80);

        // Intro: particles in flight, ambient visible, sweep glow on one logo group.
        s.clock = 0.272;
        s.phase = s.phase_at(s.clock);
        s.apply_live(t, 1440.0, 900.0);
        assert_eq!(s.phase, Phase::Loading);
        assert!(s.intro_opacity.iter().any(|o| o.get() > 0.0), "intro particles in flight");
        assert!(s.ambient_color.iter().any(|c| c.get().a > 0.0), "ambient field drawn");
        assert!(s.glow_tight.iter().any(|o| o.get() > 0.0), "sweep glow runs while waiting");
        assert!(s.glow_tight.iter().all(|o| o.get() <= 1.0));
        assert!(s.glow_soft.iter().any(|o| o.get() > 0.0), "soft text glow rides with the sweep");
        let lit: Vec<usize> = (0..s.groups.len()).filter(|i| s.glow_tight[*i].get() > 0.5).collect();
        assert_eq!(lit.len(), 1, "one `_/` group is lit at a time: {lit:?}");
        let first = lit[0];
        let first_glow = s.glow_tight[first].get();

        // The lit group moves left to right as the clock advances (8 cells = 32 frames).
        let mut props = Splash { started: Some(0.0), animate: Cell::new(true), cols: Cell::new(80), ..Splash::default() };
        props.clock = 0.272 + 0.256;
        props.phase = props.phase_at(props.clock);
        props.apply_live(t, 1440.0, 900.0);
        let lit2: Vec<usize> = (0..props.groups.len()).filter(|i| props.glow_tight[*i].get() > 0.5).collect();
        assert_eq!(lit2.len(), 1);
        assert!(lit2[0] > first, "sweep moves left to right: {first} -> {:?}", lit2);
        assert!(first_glow > 0.5);

        // Flash: all groups glow together and the sweep stops.
        s.ready_frame = Some(125);
        s.clock = 1.08;
        s.phase = s.phase_at(s.clock);
        s.apply_live(t, 1440.0, 900.0);
        assert_eq!(s.phase, Phase::Flash);
        assert!(s.glow_tight.iter().all(|o| o.get() > 0.09), "all groups glow in the flash");
        assert!(s.glow_soft.iter().all(|o| o.get() > 0.03));
        assert!(s.intro_opacity.iter().all(|o| o.get() == 0.0));

        // Curtain: left edge advances in columns, glyph band sits just ahead of it.
        let w = 1440.0;
        let g = grid_metrics(w, 900.0);
        s.clock = 1.16 + 0.08;
        s.phase = s.phase_at(s.clock);
        s.apply_live(t, w, 900.0);
        assert_eq!(s.phase, Phase::Curtain);
        let col = s.curtain_col(s.frame_for(s.clock)).unwrap();
        assert_eq!(col % CURTAIN_STEP, 0);
        let edge = g.x + col as f32 * g.cell_w;
        let clip = s.clip_rect.get();
        assert!((clip[0] - edge).abs() < 0.01);
        assert!((clip[2] - (w - edge)).abs() < 0.01);
        assert_eq!(s.content_offset.get(), [-edge, 0.0]);
        let band0 = s.band_offset[0].get()[0];
        assert!((band0 - (edge - CURTAIN_WIDTH as f32 * g.cell_w)).abs() < 0.01);
        assert!(s.glow_tight.iter().all(|o| o.get() == 0.0), "flush over");
    }
}
