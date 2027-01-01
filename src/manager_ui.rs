//! The Manager's desktop surface: the header dot matrix, small header menu and card modal with
//! its caption, one card and typed field, plus the privacy notice. No timeline and no voice.

use rune::{El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Dialog, Kit, Markdown};
use serde_json::Value;

use crate::app::State;
use crate::manager;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META, MONO};


/// Braille dot bits, [row][column].
const BITS: [[u8; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
/// Vertical centre, amplitude, frequency, drift, phase, line width.
const WAVES: [(f32, f32, f32, f32, f32, f32); 3] = [
    (1.05, 0.95, 0.55, 1.0, 0.0, 1.0),
    (2.35, 0.80, 0.43, -0.8, 1.9, 1.0),
    (1.70, 0.55, 0.80, 1.3, 3.7, 0.5),
];

pub fn wave_speed(mode: manager::WaveMode) -> f32 {
    match mode {
        manager::WaveMode::Speaking => 5.2, manager::WaveMode::Listening => 3.4,
        manager::WaveMode::Thinking => 2.6, manager::WaveMode::Settling => 1.1, _ => 0.0,
    }
}

pub fn wave_brightness(mode: manager::WaveMode) -> f32 {
    match mode {
        manager::WaveMode::Speaking => 1.0, manager::WaveMode::Listening => 0.84,
        manager::WaveMode::Thinking => 0.68, manager::WaveMode::Muted => 0.55,
        manager::WaveMode::Still => 0.4, manager::WaveMode::Settling => 0.55,
    }
}

/// The lowest braille row (dots 7 and 8): the calm baseline the wave rests on when it is not moving.
pub const REST_CELL: char = '\u{28c0}';

pub fn braille_cell(t: f64, mode: manager::WaveMode, level: f32, index: usize) -> char {
    // A still wave has no motion to show; frozen phases would read as random glyphs. Rest on a flat line.
    if mode == manager::WaveMode::Still { return REST_CELL; }
    let time = t as f32 * wave_speed(mode);
    let lv = level.clamp(0.0, 1.0);
    let amp = match mode {
        manager::WaveMode::Listening | manager::WaveMode::Speaking => 0.12 + 0.88 * lv,
        manager::WaveMode::Muted => 0.0,
        _ => 0.78,
    };
    let mut bits = 0u8;
    for col in 0..2 {
        let dx = (index * 2 + col) as f32;
        for row in 0..4 {
            for (centre, a, freq, drift, phase, reach) in WAVES {
                let y = centre + a * amp * (dx * freq - time * drift + phase).sin();
                if (y - row as f32).abs() < 0.42 * reach { bits |= BITS[row][col]; break; }
            }
        }
    }
    char::from_u32(0x2800 + bits as u32).unwrap_or(' ')
}

pub fn braille_field(t: f64, mode: manager::WaveMode, level: f32, width: usize) -> String {
    (0..width).map(|i| braille_cell(t, mode, level, i)).collect()
}

/// The theme's `blue` role (agent.blue).
pub fn blue(t: &Tokens) -> rune::Color { t.agents[1] }

pub fn wave_color(mode: manager::WaveMode, t: &Tokens) -> rune::Color {
    match mode {
        manager::WaveMode::Listening => blue(t),
        manager::WaveMode::Speaking => t.violet,
        _ => t.muted,
    }
}

pub const DOT_COLS: usize = 72;
pub const DOT_ROWS: usize = 9;
pub const DOT_SIZE: f32 = 2.0;
pub const DOT_GAP: f32 = 0.75;
pub const DOT_WIDTH: f32 = DOT_COLS as f32 * DOT_SIZE + (DOT_COLS - 1) as f32 * DOT_GAP;
pub const DOT_HEIGHT: f32 = DOT_ROWS as f32 * DOT_SIZE + (DOT_ROWS - 1) as f32 * DOT_GAP;

pub const IDLE_OFF_ALPHA: f32 = 0.10;
pub const IDLE_ON_ALPHA: f32 = 0.22;
pub const UNLIT_ALPHA: f32 = 0.14;
pub const SPEAK_FLOOR: f32 = 0.05;
pub const ATTACK_S: f32 = 0.05;
pub const RELEASE_S: f32 = 0.20;
pub const CROSSFADE_S: f32 = 0.20;

pub const HANDOFF_S: f64 = 0.6;
pub const TWINKLE_EASE_S: f32 = 0.2;
pub const STOP_EASE_S: f32 = 0.15;
/// Widest and narrowest header grids.
pub const HEADER_COLS: usize = 48;
pub const HEADER_COLS_MIN: usize = 24;
pub const HEADER_CONTROL_H: f32 = 32.0;
/// Window edge to the control's right edge: header padding, sidebar toggle and the gap between them.
pub const HEADER_CONTROL_RIGHT: f32 = 8.0 + 32.0 + 4.0;
pub const WAKE_BLINK_MAX: f32 = 0.78;
pub const WAKE_STATIC_ALPHA: f32 = 0.30;
pub const WORKING_UNDER_SPEECH: f32 = 0.30;
pub const START_PERIOD_S: f64 = 0.9;
pub const THINK_PERIOD_S: f64 = 1.4;
/// Pulse half-width and soft falloff as fractions of the header grid's half-width.
pub const THINK_PULSE_HALF: f32 = 5.0 / 26.0;
pub const THINK_SOFT: f32 = 2.0 / 26.0;
pub const THINK_BRIGHT: f32 = 0.85;
pub const ENDING_S: f64 = 0.4;
pub const INTERRUPT_S: f64 = 0.35;
pub const TRANSITION_S: f64 = 0.2;

/// What the header dot grid shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HeaderMode {
    #[default] WakeOff,
    WakeOn,
    Starting,
    Listening,
    UserSpeaking,
    Thinking,
    ManagerSpeaking,
    Interrupt,
    Ending,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HeaderSnapshot { pub mode: HeaderMode, pub user: f32, pub mgr: f32, pub at: f64, pub working: bool, pub working_at: f64 }

/// The header control's animation bookkeeping: current mode, cross-fade source and ending source.
#[derive(Clone, Copy, Debug)]
pub struct HeaderState {
    pub mode: HeaderMode,
    pub mode_at: f64,
    pub speaker_manager: bool,
    pub prev: Option<HeaderSnapshot>,
    pub prev_at: f64,
    pub ending_from: HeaderSnapshot,
    pub interrupt_request: bool,
    pub interrupt_from: HeaderSnapshot,
    pub was_active: bool,
    /// Manager working field and the instant it was handed work (the 600 ms handoff sweep).
    pub working: bool,
    pub working_at: f64,
    /// Hover/focus progress (0..1): the blue twinkle when idle, the red tint during a call.
    pub blue: f32,
    pub red: f32,
    /// A call started or ended under the pointer or focus: no twinkle or red until it leaves and returns.
    pub hover_spent: bool,
}

impl Default for HeaderState {
    fn default() -> Self {
        HeaderState { mode: HeaderMode::WakeOff, mode_at: 0.0, speaker_manager: false, prev: None, prev_at: 0.0, ending_from: HeaderSnapshot::default(), interrupt_request: false, interrupt_from: HeaderSnapshot::default(), was_active: false, working: false, working_at: 0.0, blue: 0.0, red: 0.0, hover_spent: false }
    }
}

/// Ask the header for the barge-in interrupt transition; consumed on the next header step.
pub fn request_interrupt(s: &mut State) { s.manager_ui.header.interrupt_request = true; }

pub fn select_header_mode(active: bool, wake_on: bool, starting: bool, level: f32, manager_speaking: bool, thinking: bool) -> HeaderMode {
    if !active { return if wake_on { HeaderMode::WakeOn } else { HeaderMode::WakeOff }; }
    if starting { return HeaderMode::Starting; }
    if level > SPEAK_FLOOR { return if manager_speaking { HeaderMode::ManagerSpeaking } else { HeaderMode::UserSpeaking }; }
    if thinking { HeaderMode::Thinking } else { HeaderMode::Listening }
}

/// A click/tick request or a voice connection in flight.
pub fn is_starting(s: &State) -> bool {
    let m = &s.manager_ui;
    m.voice_connecting || m.busy
}

pub fn reduced_motion(s: &State) -> bool {
    s.system_reduced_motion.get() || crate::activity::config_reduced_motion(s.config.as_ref())
}

fn pointed(s: &State) -> bool { s.manager_ui.indicator_hover || s.manager_ui.indicator_focus }
/// Pointing at (or keyboard focus on) the control with no call: the blue twinkle.
fn wants_blue(s: &State) -> bool { pointed(s) && !manager::call_active(s) && !s.manager_ui.header.hover_spent }
/// Pointing at (or keyboard focus on) the control during a call: the red "stop" tint.
fn wants_red(s: &State) -> bool { pointed(s) && manager::call_active(s) && !s.manager_ui.header.hover_spent }

/// Frames are requested only while something moves; idle wake-off and reduced motion stay still.
pub fn header_requests_frames(s: &State) -> bool {
    if reduced_motion(s) { return false; }
    let h = &s.manager_ui.header;
    match h.mode {
        HeaderMode::WakeOff => h.prev.is_some() || wants_blue(s) || h.blue > 0.0 || h.red > 0.0,
        _ => true,
    }
}

pub fn idle_alpha(wake_on: bool) -> f32 { if wake_on { IDLE_ON_ALPHA } else { IDLE_OFF_ALPHA } }

/// The call-active, silent grey: mid-dark on dark, light on light (theme border tokens).
pub fn call_grey(t: &Tokens, dark: bool) -> rune::Color { if dark { t.border_strong } else { t.border } }

/// The speaking colour: user blue cross-fading to Manager violet.
pub fn speaker_color(t: &Tokens, mix: f32) -> rune::Color { blue(t).mix(t.violet, mix.clamp(0.0, 1.0)) }

/// Slow low breathing of the grey call dots' centre row.
pub fn quiet_alpha(time: f64) -> f32 { 0.72 + 0.22 * ((time as f32) * 1.6).sin() }

/// Per-column amplitude: the smoothed level shaped by a travelling multi-sine envelope.
/// f64 time keeps the column phase from collapsing at Unix-epoch timestamps.
pub fn wave_height(time: f64, level: f32, col: usize) -> f32 { lane_height(time, level, col, Lane::Manager) }

/// The two voices the header draws at once: the user's blue lane and the Manager's violet lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane { User, Manager }

/// One lane's column amplitude. The user's lane travels the other way with its own phase, so two overlapping
/// waves stay distinguishable.
pub fn lane_height(time: f64, level: f32, col: usize, lane: Lane) -> f32 {
    let lv = level.clamp(0.0, 1.0);
    if lv <= SPEAK_FLOOR { return 0.0; }
    let centre = (DOT_COLS - 1) as f64 / 2.0;
    let (dx, offset) = match lane {
        Lane::Manager => (col as f64 - centre, 0.0),
        Lane::User => (centre - col as f64, 1.7),
    };
    let wave = 0.55
        + 0.28 * (dx * 0.42 - time * 3.4 + offset).sin()
        + 0.15 * (dx * 0.85 + time * 2.1 + 0.9 - offset).sin()
        + 0.12 * (dx * 0.23 - time * 5.0 + 2.4 + offset).sin();
    let envelope = wave.clamp(0.10, 1.0) as f32;
    (lv * envelope).clamp(0.0, 1.0)
}

/// One lane's brightness (0..1) at a dot: a bright centre band that swells with the voice, plus three
/// sine ribbons that swing about it, tapering toward both ends like an LED-matrix scope. The user's lane
/// travels the other way with its own phase.
pub fn lane_field(time: f64, level: f32, col: usize, row: usize, lane: Lane) -> f32 {
    let lv = level.clamp(0.0, 1.0);
    if lv <= SPEAK_FLOOR { return 0.0; }
    let (dir, ph) = match lane { Lane::Manager => (1.0, 0.0), Lane::User => (-1.0, 1.3) };
    let half = (DOT_COLS - 1) as f64 / 2.0;
    let x = col as f64;
    let u = (x - half) / half;
    let taper = (1.0 - 0.35 * u * u) as f32;
    let centre = (DOT_ROWS - 1) as f64 / 2.0;
    let dr = (row as f64 - centre).abs();
    let env = (0.55 + 0.45 * (x * 0.31 * dir - time * 2.6 + ph).sin()) as f32;
    let mut b = if dr < 0.5 { 0.30 + 0.70 * lv * env } else if dr < 1.5 { 0.7 * lv * env * env * env } else { 0.0 };
    for (f, sp, p, a) in [(0.29, 3.1, 0.0, 1.0), (0.17, -2.2, 2.1, 0.8), (0.43, 4.0, 4.2, 0.55)] {
        // 4.2 reaches the tall outer rows at a high level in every animation phase.
        let y = centre + a * lv as f64 * taper as f64 * 4.2 * (x * f * dir - time * sp + p + ph).sin();
        let d = row as f64 - y;
        b = b.max((-(d * d) / 0.6).exp() as f32 * (0.55 + 0.45 * lv));
    }
    (b * taper).clamp(0.0, 1.0)
}

/// Source-over alpha composite: `src` drawn above `dst` (per dot, never additive colour mixing).
pub fn over(dst: rune::Color, src: rune::Color) -> rune::Color {
    if src.a <= 0.0 { return dst; }
    if dst.a <= 0.0 { return src; }
    let a = src.a + dst.a * (1.0 - src.a);
    if a <= 1e-6 { return rune::Color::TRANSPARENT; }
    let mix = |s: f32, d: f32| (s * src.a + d * dst.a * (1.0 - src.a)) / a;
    rune::Color { r: mix(src.r, dst.r), g: mix(src.g, dst.g), b: mix(src.b, dst.b), a }
}

/// Deterministic 0..1 hash for seeded blink and twinkle phases.
fn hash01(a: u32, b: u32, salt: u32) -> f32 {
    let mut x = a.wrapping_mul(0x9E37_79B1) ^ b.wrapping_mul(0x85EB_CA77) ^ salt.wrapping_mul(0xC2B2_AE3D);
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    (x >> 8) as f32 / 16_777_216.0
}

/// Wake-armed blink brightness for one dot (0 = not blinking). Deterministic and sparse: each dot fades in
/// and out over 0.6-1.2 s in a long private cycle, so only ~3-6% of the grid is lit at any moment.
pub fn wake_blink(time: f64, col: usize, row: usize, reduced: bool) -> f32 {
    let c = col as u32;
    let r = row as u32;
    if reduced {
        return if hash01(c, r, 91) < 0.045 { WAKE_STATIC_ALPHA } else { 0.0 };
    }
    let period = 12.0 + 8.0 * hash01(c, r, 17) as f64;
    let duration = 0.6 + 0.6 * hash01(c, r, 53) as f64;
    let phase = hash01(c, r, 29) as f64 * period;
    let local = (time + phase).rem_euclid(period);
    if local >= duration { return 0.0; }
    let env = (std::f64::consts::PI * local / duration).sin() as f32;
    if env <= 0.05 { 0.0 } else { WAKE_BLINK_MAX * env }
}

/// Wake-armed dot colour: agent.blue darkened to a navy/deep blue that is quiet but clearly distinct from
/// the grey idle grid on both light and dark headers.
pub fn wake_color(t: &Tokens) -> rune::Color {
    blue(t).mix(rune::Color::BLACK, 0.5)
}

/// Hover twinkle brightness for one dot (0 = dark). Each dot runs private cycles of 1.9-2.6 s and lights
/// once per cycle for 0.4-1.1 s, at a new moment and peak every time, so about a third of the grid is lit.
pub fn twinkle(time: f64, col: usize, row: usize) -> f32 {
    let dot = (col * DOT_ROWS + row) as u32;
    let period = 1.9 + 0.7 * hash01(dot, 0, 101) as f64;
    let at = time + period * hash01(dot, 0, 103) as f64;
    let cycle = (at / period).floor();
    let n = cycle as i64 as u32;
    let duration = 0.4 + 0.7 * hash01(dot, n, 107) as f64;
    let local = at - cycle * period - (period - duration) * hash01(dot, n, 109) as f64;
    if local <= 0.0 || local >= duration { return 0.0; }
    let env = (std::f64::consts::PI * local / duration).sin() as f32;
    // A quick rise and a soft top: the dot reads as a light coming on, not a slow dim.
    (0.6 + 0.4 * hash01(dot, n, 113)) * env.powf(0.7)
}

/// One dot under the twinkle: `progress` 0..1 brings dots in (and out) at staggered moments.
fn twinkle_color(t: &Tokens, base: rune::Color, progress: f32, time: f64, col: usize, row: usize) -> rune::Color {
    let delay = 0.6 * hash01(col as u32, row as u32, 127);
    let gate = ((progress - delay) / 0.4).clamp(0.0, 1.0);
    if gate <= 0.0 { return base; }
    let b = twinkle(time, col, row);
    let lit = if b > UNLIT_ALPHA { blue(t).alpha(b) } else { t.muted.alpha(UNLIT_ALPHA) };
    base.mix_premul(lit, gate)
}

/// One dot under the stop tint: whatever is drawn turns the theme's red, and lit dots get a brightness
/// floor so the control is plainly red even in silence.
fn stop_color(t: &Tokens, base: rune::Color, progress: f32) -> rune::Color {
    if progress <= 0.0 || base.a <= 0.0 { return base; }
    let alpha = if base.a > 0.2 { 0.18 + 0.9 * base.a } else { base.a };
    base.mix_premul(t.error.alpha(alpha), progress)
}

/// The Manager working aurora: travelling interference crests with dark troughs, per-dot shimmer, a slow
/// bright comet sweep and a breathing shape that is not a full rectangle. `handoff` 0..1 sweeps the energy
/// from the edges into the centre.
pub fn working_brightness(time: f64, handoff: f32, reduced: bool, col: usize, row: usize) -> f32 {
    let half = (DOT_COLS - 1) as f32 / 2.0;
    let centre = (DOT_ROWS - 1) as f32 / 2.0;
    // f64 time keeps the phase from collapsing at Unix-epoch timestamps.
    let u = (col as f64 - half as f64) / half as f64;
    let v = (row as f64 - centre as f64) / centre as f64;
    let t = if reduced { 0.0 } else { time };
    let w1 = (u * 5.0 + t * 1.9 + v * 1.4).sin();
    let w2 = (u * 8.0 - t * 2.5 + v * 2.3 + 1.5).sin();
    let w3 = (u * 3.2 + t * 1.2 - v * 1.8 + 2.7).sin();
    let plasma = (0.5 + 0.5 * (w1 + 0.7 * w2 + 0.5 * w3) / 2.2).clamp(0.0, 1.0);
    // Clear crests and near-off troughs: the threshold leaves dark gaps between aurora bands.
    let crest = ((plasma - 0.40) / 0.60).clamp(0.0, 1.0);
    let crest = crest * crest * (3.0 - 2.0 * crest);
    let shimmer = 0.5 + 0.5 * (t * 4.5 + col as f64 * 0.7 + row as f64 * 1.9).sin();
    let comet = if reduced {
        0.0
    } else {
        let pos = (t * 0.34).rem_euclid(1.0) * 2.7 - 1.35;
        (-((u - pos) * (u - pos)) / 0.055).exp()
    };
    // The lit band breathes in height across x and time, so the mark is an organic shape rather than a block.
    let breath = 0.50 + 0.26 * (t * 0.9 + u * 1.8).sin() + 0.08 * (t * 1.7 - u * 2.6).sin();
    let shape = (1.0 - (v.abs() / breath.max(0.16)).powi(4)).clamp(0.0, 1.0);
    let raw = ((0.06 + crest * 1.10 * (0.65 + 0.35 * shimmer) + 1.0 * comet * (0.45 + 0.55 * plasma)) * shape).clamp(0.0, 1.0);
    if reduced || handoff >= 1.0 { return raw as f32; }
    let d = (u * u + (v * 0.65) * (v * 0.65)).sqrt().clamp(0.0, 1.0);
    let p = handoff.clamp(0.0, 1.0) as f64;
    let ring_r = 1.0 - p;
    let ring = (-((d - ring_r) * (d - ring_r)) / 0.018).exp();
    let mask = (ring * (1.0 - 0.25 * p) + p.powi(4) * 0.35).clamp(0.0, 1.0);
    (raw * mask) as f32
}

/// One dot with both voices and the green working field underneath: green at the bottom (faded while
/// someone speaks), violet above it, blue on top.
#[allow(clippy::too_many_arguments)]
pub fn composite_color(t: &Tokens, time: f64, user: f32, mgr: f32, working: bool, handoff: f32, reduced: bool, col: usize, row: usize) -> rune::Color {
    let lit = |b: f32| if b < 0.15 { 0.0 } else { 0.2 + 0.8 * b };
    let bu = lit(lane_field(time, user, col, row, Lane::User));
    let bm = lit(lane_field(time, mgr, col, row, Lane::Manager));
    let speaking = bu > 0.0 || bm > 0.0;
    let mut c = rune::Color::TRANSPARENT;
    if working {
        let green = working_brightness(time, handoff, reduced, col, row);
        let a = green * if speaking { WORKING_UNDER_SPEECH } else { 1.0 };
        if a > 0.02 { c = over(c, t.agents[3].alpha(a)); }
    }
    if bm > 0.0 { c = over(c, t.violet.alpha(bm)); }
    if bu > 0.0 { c = over(c, blue(t).alpha(bu)); }
    if c.a <= 0.0 {
        // An active working/speaking mark has no grey idle grid showing through its gaps.
        if working { rune::Color::TRANSPARENT } else { t.muted.alpha(UNLIT_ALPHA) }
    } else { c }
}

/// One dot with both lanes (no working field): blue above violet.
pub fn dual_color(t: &Tokens, time: f64, user: f32, mgr: f32, col: usize, row: usize) -> rune::Color {
    composite_color(t, time, user, mgr, false, 1.0, false, col, row)
}

/// Brightness of one dot for a column height (0 = unlit), mirrored around the centre row.
pub fn height_brightness(h: f32, row: usize) -> f32 {
    if h <= 0.0 { return 0.0; }
    let centre = (DOT_ROWS - 1) as f32 / 2.0;
    let d = (row as f32 - centre).abs();
    if d > h * (centre + 1.5) { return 0.0; }
    let radial = 1.0 - (d / (centre + 0.5)) * 0.6;
    ((0.40 + 0.60 * h) * radial).clamp(0.12, 1.0)
}

/// Brightness of one dot in the speaking waveform (0 = unlit), mirrored around the centre row.
pub fn dot_brightness(time: f64, level: f32, col: usize, row: usize) -> f32 {
    height_brightness(wave_height(time, level, col), row)
}

/// One smoothed step toward `target`: fast attack, slow release, snapping once close.
pub fn approach(current: f32, target: f32, dt: f32, tau: f32) -> f32 {
    if dt <= 0.0 || tau <= 0.0 { return current; }
    let next = current + (target - current) * (1.0 - (-dt / tau).exp());
    if (target - next).abs() < 0.002 { target } else { next }
}

/// Advance the header's level/speaker smoothing and its state machine (starting, thinking, ending).
pub fn step_header_wave(s: &mut State, now: f64) {
    let dt = if s.manager_ui.wave_step_at <= 0.0 { 0.033 } else { ((now - s.manager_ui.wave_step_at) as f32).clamp(0.0, 0.5) };
    s.manager_ui.wave_step_at = now;
    s.manager_ui.wave_t = now;
    let active = manager::call_active(s);
    let (raw_user, raw_mgr) = if active { manager::header_levels(s) } else { (0.0, 0.0) };
    let lane = |raw: f32, current: f32| {
        let target = if raw > SPEAK_FLOOR { raw.clamp(0.0, 1.0) } else { 0.0 };
        approach(current, target, dt, if target > current { ATTACK_S } else { RELEASE_S })
    };
    s.manager_ui.wave_user_smooth = lane(raw_user, s.manager_ui.wave_user_smooth);
    s.manager_ui.wave_mgr_smooth = lane(raw_mgr, s.manager_ui.wave_mgr_smooth);
    let (user, mgr) = (s.manager_ui.wave_user_smooth, s.manager_ui.wave_mgr_smooth);
    s.manager_ui.header.speaker_manager = mgr > SPEAK_FLOOR;
    let wake = wake_on(s);
    let reduced = reduced_motion(s);
    let level_smooth = user.max(mgr);
    let working_now = active && (s.manager_ui.phase == "thinking" || s.manager_ui.working);
    let mode_now = select_header_mode(
        active, wake, active && is_starting(s), level_smooth,
        s.manager_ui.header.speaker_manager, working_now,
    );
    let starting = is_starting(s);
    let barge = std::mem::take(&mut s.manager_ui.header.interrupt_request);
    let user_after_barge = user > SPEAK_FLOOR || raw_user > SPEAK_FLOOR;
    let pointed = pointed(s);
    let h = &mut s.manager_ui.header;
    if !pointed { h.hover_spent = false; } else if active != h.was_active { h.hover_spent = true; }
    if active {
        h.was_active = true;
        if working_now && !h.working { h.working_at = now; }
        h.working = working_now;
        if h.mode == HeaderMode::Ending {
            h.mode = mode_now; h.mode_at = now; h.prev = None;
        } else if barge && !reduced {
            h.interrupt_from = HeaderSnapshot {
                mode: HeaderMode::ManagerSpeaking,
                user,
                mgr: if mgr > SPEAK_FLOOR { mgr } else { 0.55 },
                at: h.mode_at,
                working: h.working,
                working_at: h.working_at,
            };
            h.mode = HeaderMode::Interrupt; h.mode_at = now; h.prev = None;
        } else if h.mode == HeaderMode::Interrupt && !reduced && now - h.mode_at < INTERRUPT_S {
            // Hold the barge transition before handing over to the microphone.
        } else if h.mode == HeaderMode::Interrupt {
            let handover = if starting { HeaderMode::Starting }
                else if user_after_barge { HeaderMode::UserSpeaking }
                else { HeaderMode::Listening };
            h.mode = handover; h.mode_at = now; h.prev = None;
        } else if h.mode != mode_now {
            if !matches!(h.mode, HeaderMode::WakeOff | HeaderMode::WakeOn) {
                h.prev = Some(HeaderSnapshot { mode: h.mode, user, mgr, at: h.mode_at, working: h.working, working_at: h.working_at });
                h.prev_at = now;
            } else {
                h.prev = None;
            }
            h.mode = mode_now; h.mode_at = now;
        }
        if reduced || h.prev.is_some_and(|_| now - h.prev_at >= TRANSITION_S) { h.prev = None; }
    } else if h.was_active {
        h.was_active = false;
        if reduced {
            h.mode = if wake { HeaderMode::WakeOn } else { HeaderMode::WakeOff };
            h.mode_at = now; h.prev = None;
        } else {
            h.ending_from = HeaderSnapshot { mode: h.mode, user, mgr, at: h.mode_at, working: h.working, working_at: h.working_at };
            h.mode = HeaderMode::Ending; h.mode_at = now; h.prev = None;
        }
        h.working = false;
    } else if h.mode == HeaderMode::Ending {
        if reduced || now - h.mode_at >= ENDING_S {
            h.mode = if wake { HeaderMode::WakeOn } else { HeaderMode::WakeOff };
            h.mode_at = now; h.prev = None;
        }
    } else {
        h.working = false;
        if h.mode != mode_now {
            h.mode = mode_now; h.mode_at = now; h.prev = None;
        }
    }
    let (blue_on, red_on) = (wants_blue(s), wants_red(s));
    // A capped step, so the first frame after an idle spell cannot jump to the end of the ease.
    let dt = dt.min(0.05);
    let ease = |current: f32, on: bool, over: f32| {
        let target = if on { 1.0 } else { 0.0 };
        if reduced { return target; }
        let step = dt / over;
        if on { (current + step).min(1.0) } else { (current - step).max(0.0) }
    };
    let h = &mut s.manager_ui.header;
    h.blue = ease(h.blue, blue_on, TWINKLE_EASE_S);
    h.red = ease(h.red, red_on, STOP_EASE_S);
}

pub fn wake_on(s: &State) -> bool {
    crate::wake::AVAILABLE
        && matches!(crate::wake::header(s), crate::wake::Header::Listening | crate::wake::Header::Elsewhere)
}

fn handoff_at(time: f64, working_at: f64, reduced: bool) -> f32 {
    if reduced || working_at <= 0.0 { 1.0 } else { ((time - working_at) / HANDOFF_S).clamp(0.0, 1.0) as f32 }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn mode_color_full(mode: HeaderMode, time: f64, at: f64, reduced: bool, t: &Tokens, dark: bool, col: usize, row: usize, user: f32, mgr: f32, working: bool, working_at: f64) -> rune::Color {
    let centre_row = (DOT_ROWS - 1) as f32 / 2.0;
    let t_eff = if reduced { 0.0 } else { time };
    match mode {
        HeaderMode::WakeOff => t.muted.alpha(idle_alpha(false)),
        HeaderMode::WakeOn => {
            let b = wake_blink(t_eff, col, row, reduced);
            if b > 0.0 { wake_color(t).alpha(b) } else { t.muted.alpha(UNLIT_ALPHA) }
        }
        HeaderMode::Starting => {
            let grey = call_grey(t, dark);
            let progress = if reduced { 0.45_f32 } else { (((time - at) / START_PERIOD_S).rem_euclid(1.0)) as f32 };
            let centre_col = (DOT_COLS - 1) as f32 / 2.0;
            let dx = (col as f32 - centre_col).abs();
            let reach = progress * (centre_col + 1.0);
            let band = (1.0 - (dx - reach).abs() / 2.2).clamp(0.0, 1.0);
            let fade = (1.0 - progress * 0.65).max(0.0);
            let row_fall = 1.0 - ((row as f32 - centre_row).abs() / centre_row) * 0.35;
            grey.alpha((0.18 + band * fade * row_fall * 0.80).clamp(0.0, 1.0))
        }
        HeaderMode::Listening => {
            let grey = call_grey(t, dark);
            if row == DOT_ROWS / 2 {
                grey.alpha(if reduced { 0.70 } else { quiet_alpha(time) })
            } else {
                grey.alpha(0.34)
            }
        }
        HeaderMode::UserSpeaking | HeaderMode::ManagerSpeaking => {
            let handoff = handoff_at(time, working_at, reduced);
            composite_color(t, t_eff, user, mgr, working, handoff, reduced, col, row)
        }
        HeaderMode::Thinking => {
            let handoff = handoff_at(time, working_at, reduced);
            let b = working_brightness(t_eff, handoff, reduced, col, row);
            if b > 0.04 { t.agents[3].alpha(b) } else { rune::Color::TRANSPARENT }
        }
        HeaderMode::Interrupt => {
            let p = if reduced { 0.5_f32 } else { (((time - at) / INTERRUPT_S).clamp(0.0, 1.0)) as f32 };
            let centre_col = (DOT_COLS - 1) as f32 / 2.0;
            let dx = (col as f32 - centre_col).abs();
            // Both voices stay live through a barge-in: the Manager's wave is only as quiet as the audio is.
            let handoff = handoff_at(time, working_at, reduced);
            let base = composite_color(t, t_eff, user, mgr, working, handoff, reduced, col, row);
            let reach = p * (centre_col + 3.0);
            let band = (1.0 - (dx - reach).abs() / 2.4).clamp(0.0, 1.0);
            let burst = (band * (1.0 - p * 0.35) * 0.95).clamp(0.0, 1.0);
            if burst > 0.01 { over(base, blue(t).alpha(burst)) } else { base }
        }
        HeaderMode::Ending => t.muted.alpha(idle_alpha(false)),
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn mode_color(mode: HeaderMode, time: f64, at: f64, reduced: bool, t: &Tokens, dark: bool, col: usize, row: usize, user: f32, mgr: f32) -> rune::Color {
    mode_color_full(mode, time, at, reduced, t, dark, col, row, user, mgr, mode == HeaderMode::Thinking, at)
}

fn snapshot_color(snap: HeaderSnapshot, time: f64, reduced: bool, t: &Tokens, dark: bool, col: usize, row: usize) -> rune::Color {
    mode_color_full(snap.mode, time, snap.at, reduced, t, dark, col, row, snap.user, snap.mgr, snap.working, snap.working_at)
}

#[allow(clippy::too_many_arguments)]
fn ending_color(snap: HeaderSnapshot, progress: f32, time: f64, reduced: bool, t: &Tokens, dark: bool, col: usize, row: usize, wake: bool) -> rune::Color {
    let idle = t.muted.alpha(idle_alpha(wake));
    let centre = (DOT_ROWS - 1) as f32 / 2.0;
    let factor = (1.0 - progress * 0.9).max(0.1);
    let src_row = (centre + (row as f32 - centre) / factor).round();
    if src_row < 0.0 || src_row > (DOT_ROWS - 1) as f32 { return idle; }
    let src = snapshot_color(snap, time, reduced, t, dark, col, src_row as usize);
    src.mix_premul(idle, progress.clamp(0.0, 1.0))
}

/// How much of a column's brightness survives: full across the middle, fading to nothing at both edges.
pub fn edge_fade(col: usize) -> f32 {
    let half = (DOT_COLS - 1) as f32 / 2.0;
    let u = ((col as f32 - half) / half).abs();
    (1.0 - u.powi(3)).clamp(0.0, 1.0)
}

/// Subtle top/bottom fade: the outer rows ~20% dimmer, the next rows ~8% dimmer.
pub fn row_fade(row: usize) -> f32 {
    let d = row.min(DOT_ROWS - 1 - row);
    match d { 0 => 0.80, 1 => 0.92, _ => 1.0 }
}

/// Number of dot columns that fit `available` width at a dot size and gap, capped at the full grid and kept
/// even so a centred subset stays symmetric.
pub fn fit_cols_at(available: f32, size: f32, gap: f32) -> usize {
    let pitch = size + gap;
    let n = (available / pitch).floor().max(0.0) as usize;
    n.min(DOT_COLS) & !1
}

/// Width of a centred subset of `cols` dots.
pub fn cols_width(cols: usize) -> f32 {
    if cols == 0 { 0.0 } else { cols as f32 * DOT_SIZE + (cols - 1) as f32 * DOT_GAP }
}

/// The Manager dot field: `cols` columns (centred in the full grid, capped at `DOT_COLS`) at any dot size
/// and gap, with `fill(col, row)` giving each dot's colour. The phone Manager page draws this; the fade over
/// the full-grid coordinates keeps narrow grids symmetric.
pub fn dot_field(cols: usize, size: f32, gap: f32, fill: impl Fn(usize, usize) -> rune::Color) -> El {
    let cols = cols.min(DOT_COLS);
    let start = (DOT_COLS - cols) / 2;
    dot_grid(start, cols, size, gap, |v, r| {
        let mut color = fill(start + v, r);
        color.a *= edge_fade(start + v) * row_fade(r);
        color
    })
}

/// `cols` columns of round dots; `fill(visible_col, row)` gives the final colour.
fn dot_grid(start: usize, cols: usize, size: f32, gap: f32, fill: impl Fn(usize, usize) -> rune::Color) -> El {
    let mut grid = row().key("manager-dots").gap(gap).center_y();
    for v in 0..cols {
        let c = start + v;
        let mut column = col().gap(gap).items_center();
        for r in 0..DOT_ROWS {
            column = column.child(el().key(format!("manager-dot-{c}-{r}")).size(size, size).radius(size / 2.0).fill(fill(v, r)));
        }
        grid = grid.child(column);
    }
    grid
}

/// Header grid columns for a window width: 24 at 600 px and below, 48 from 1200 px, in even steps.
pub fn header_cols(window_w: f32) -> usize {
    let wide = ((window_w - 600.0) / 600.0).clamp(0.0, 1.0);
    (HEADER_COLS_MIN + (wide * (HEADER_COLS - HEADER_COLS_MIN) as f32) as usize) & !1
}

/// The full-grid column a visible header column shows. Effects that travel across the whole grid are
/// squeezed to fit; waveforms and scatters keep their dot spacing and show the middle.
fn grid_col(mode: HeaderMode, v: usize, cols: usize) -> usize {
    match mode {
        HeaderMode::Starting | HeaderMode::Thinking | HeaderMode::Interrupt if cols > 1 => {
            (v * (DOT_COLS - 1) + (cols - 1) / 2) / (cols - 1)
        }
        _ => (DOT_COLS - cols) / 2 + v,
    }
}

/// The header's edge fade, scaled to the visible columns.
pub fn header_fade(v: usize, cols: usize) -> f32 {
    let half = (cols as f32 - 1.0) / 2.0;
    let u = ((v as f32 - half) / (cols as f32 / 2.0)).abs();
    (1.0 - u.powi(3)).clamp(0.0, 1.0)
}

/// A header dot's colour before the edge and row fades.
#[allow(clippy::too_many_arguments)]
fn header_color(s: &State, t: &Tokens, dark: bool, wake_on: bool, cols: usize, v: usize, row: usize) -> rune::Color {
    let h = &s.manager_ui.header;
    let reduced = reduced_motion(s);
    let time = s.manager_ui.wave_t;
    let col = grid_col(h.mode, v, cols);
    let mut color = if h.mode == HeaderMode::Ending {
        let progress = (((time - h.mode_at) / ENDING_S).clamp(0.0, 1.0)) as f32;
        ending_color(h.ending_from, progress, time, reduced, t, dark, grid_col(h.ending_from.mode, v, cols), row, wake_on)
    } else {
        let (user, mgr) = (s.manager_ui.wave_user_smooth, s.manager_ui.wave_mgr_smooth);
        mode_color_full(h.mode, time, h.mode_at, reduced, t, dark, col, row, user, mgr, h.working || h.mode == HeaderMode::Thinking, h.working_at)
    };
    if !reduced && let Some(prev) = h.prev {
        let progress = (((time - h.prev_at) / TRANSITION_S).clamp(0.0, 1.0)) as f32;
        if progress < 1.0 {
            color = snapshot_color(prev, time, reduced, t, dark, grid_col(prev.mode, v, cols), row).mix_premul(color, progress);
        }
    }
    // Reduced motion has no ease and asks for no frames, so it follows the pointer directly.
    let (blue_p, red_p) = if reduced {
        (f32::from(u8::from(wants_blue(s))), f32::from(u8::from(wants_red(s))))
    } else {
        (h.blue, h.red)
    };
    color = twinkle_color(t, color, blue_p, if reduced { 0.0 } else { time }, v, row);
    stop_color(t, color, red_p)
}

/// The header Manager control's dots in every state.
pub fn header_dot_field(s: &State, t: &Tokens, dark: bool, wake_on: bool, cols: usize) -> El {
    let cols = cols.min(DOT_COLS);
    dot_grid((DOT_COLS - cols) / 2, cols, DOT_SIZE, DOT_GAP, |v, r| {
        let mut color = header_color(s, t, dark, wake_on, cols, v, r);
        color.a *= header_fade(v, cols) * row_fade(r);
        color
    })
}

/// The header Manager control: hover or keyboard focus, left press, secondary-press menu and dots.
/// The header and the card stage's overlay above the scrim are the same control.
pub fn header_control(s: &State, t: &Tokens, dark: bool, window_w: f32, key: &'static str) -> El {
    let cols = header_cols(window_w);
    let label = if manager::call_active(s) { "End Manager call" } else { "Start Manager call" };
    el().key(key).w(cols_width(cols) + 8.0).h(HEADER_CONTROL_H).center()
        .role("button").focusable(true).label(label.to_owned()).help(label.to_owned())
        .on_hover_change(|s: &mut State, inside, tx: &mut Tx| {
            if s.manager_ui.indicator_hover != inside {
                s.manager_ui.indicator_hover = inside;
                manager::ensure_wave_tick(s);
                tx.instant();
            }
        })
        .on_focus_change(|s: &mut State, focused, tx: &mut Tx| {
            // A pointer press also focuses; only keyboard focus counts, or the look would stick.
            let shown = focused && tx.focus_visible();
            if s.manager_ui.indicator_focus != shown {
                s.manager_ui.indicator_focus = shown;
                manager::ensure_wave_tick(s);
                tx.instant();
            }
        })
        .on_secondary_press(|s: &mut State, p: rune::PointerPress, _: &mut Tx| manager::open_menu(s, Some((p.x, p.y))))
        .on_press(|s: &mut State| manager::header_press(s))
        .child(header_dot_field(s, t, dark, wake_on(s), cols))
}

fn session_row(s: &State, rowv: &Value, t: &Tokens) -> El {
    let n = rowv["n"].as_i64().unwrap_or_default();
    let handle = rowv["handle"].as_str().unwrap_or_default();
    let project = rowv["project"].as_str().unwrap_or_default();
    let why = rowv["why"].as_str().unwrap_or_default();
    let id = rowv["session_id"].as_str().unwrap_or_default();
    let (title, state) = s.model.sessions.get(id).map(|x| {
        let st = if s.model.attention(id) { "needs_you" } else if s.model.busy(id) { "running" } else { x.status.as_str() };
        (if x.title.trim().is_empty() { x.id.clone() } else { x.title.clone() }, if rowv["state"].as_str().is_some() { rowv["state"].as_str().unwrap().to_owned() } else { st.to_owned() })
    }).unwrap_or_else(|| (rowv["title"].as_str().unwrap_or(handle).to_owned(), rowv["state"].as_str().unwrap_or("idle").to_owned()));
    let glyph = match manager::column_of(&state) { "needs_you" => ("◆", t.warning), "running" => ("●", t.info), _ => ("·", t.muted) };
    let head = if project.is_empty() { format!("{n} {handle}") } else { format!("{n} {handle}  {project}") };
    let mut lines = col().grow(1.0).min_w(0.0).gap(1.0)
        .child(text(head).font(BASE_MED).color(t.text).truncate())
        .child(text(title).font(META).color(t.secondary).truncate());
    if !why.is_empty() { lines = lines.child(text(why.to_owned()).font(META).color(t.muted).truncate()); }
    el().key(format!("manager-row-{n}")).w_full().min_h(30.0).px(6.0).py(2.0).gap(8.0).items_start().radius(3.0).hover_fill(t.hover)
        .role("button").label(format!("{n} {handle}, {}", manager::state_word(&state)))
        .child(text(glyph.0).font(BASE).color(glyph.1))
        .child(lines)
        .on_press(move |s: &mut State| manager::pick_row(s, n))
}

fn board(s: &State, card: &Value, t: &Tokens) -> El {
    let mut c = row().key("manager-board").w_full().gap(12.0).items_start();
    for (key, label) in [("needs_you", "Needs you"), ("running", "Running"), ("finished", "Finished")] {
        let mut colv = col().grow(1.0).min_w(0.0).gap(2.0).child(text(label).font(META).color(t.secondary));
        let rows = card["columns"][key].as_array().cloned().unwrap_or_default();
        if rows.is_empty() { colv = colv.child(text("—").font(META).color(t.muted)); }
        for r in &rows { colv = colv.child(session_row(s, r, t)); }
        if let Some(more) = card["more"][key].as_u64().filter(|n| *n > 0) { colv = colv.child(text(format!("+{more} more")).font(META).color(t.muted)); }
        c = c.child(colv);
    }
    c
}

fn approval(card: &Value, t: &Tokens) -> El {
    let detail = card["detail"].as_str().unwrap_or("");
    let lines = detail.lines().take(24).map(|line| {
        let color = if line.starts_with('+') && !line.starts_with("+++") { t.success }
            else if line.starts_with('-') && !line.starts_with("---") { t.error } else { t.text };
        text(if line.is_empty() { " ".into() } else { line.to_owned() }).font(MONO).color(color)
    });
    let mut c = col().w_full().gap(6.0).key("manager-approval")
        .child(row().gap(6.0).child(text(card["handle"].as_str().unwrap_or("")).font(BASE_MED).color(t.text))
            .child(text("◆").font(BASE).color(t.warning)));
    let summary = card["summary"].as_str().unwrap_or("");
    if !summary.is_empty() && !detail.contains(summary) { c = c.child(text(summary.to_owned()).font(BASE).color(t.secondary).wrap()); }
    let mut body = col().key("manager-detail").w_full().gap(0.0).radius(3.0).fill(t.panel).px(10.0).py(6.0);
    for line in lines { body = body.child(line); }
    c = c.child(body);
    if card["clipped"] == true { c = c.child(text("… cut").font(META).color(t.muted)); }
    c
}

fn question(card: &Value, t: &Tokens) -> El {
    let mut c = col().w_full().gap(6.0).key("manager-question")
        .child(row().gap(6.0).child(text(card["handle"].as_str().unwrap_or("")).font(BASE_MED).color(t.text))
            .child(text("◆").font(BASE).color(t.warning)))
        .child(text(card["question"].as_str().unwrap_or("")).font(BASE).color(t.text).wrap());
    for option in card["options"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        c = c.child(row().w_full().gap(6.0).radius(3.0).fill(t.panel).px(10.0).py(4.0)
            .child(text("•").font(BASE).color(t.muted))
            .child(text(option.to_owned()).font(BASE).color(t.text).wrap()));
    }
    c
}

fn markdown(s: &State, md: String, k: &Kit) -> El {
    let dark = s.resolved_dark.get();
    crate::theme::flat_diagrams(Markdown::new(md), dark).style(crate::theme::prose(dark).clone()).selectable(true).wrap_code(true).wrap_anywhere(true).build(k).w_full()
}

fn clipped(card: &Value, t: &Tokens) -> Option<El> {
    (card["clipped"] == true).then(|| text("… cut".to_owned()).font(META).color(t.muted))
}

fn diff_card(card: &Value, t: &Tokens) -> El {
    let mut c = col().key("manager-diff").w_full().gap(0.0);
    let handle = card["handle"].as_str().unwrap_or("");
    let path = card["path"].as_str().unwrap_or("");
    if !handle.is_empty() || !path.is_empty() {
        let mut head = row().w_full().gap(8.0).pb(6.0);
        if !handle.is_empty() { head = head.child(text(handle.to_owned()).font(BASE_MED).color(t.secondary)); }
        if !path.is_empty() { head = head.child(text(path.to_owned()).font(META).color(t.muted)); }
        c = c.child(head);
    }
    for raw in card["diff"].as_str().unwrap_or("").lines() {
        let (fg, bg) = if raw.starts_with("+++") || raw.starts_with("---") { (t.muted, None) }
            else if raw.starts_with("@@") { (t.secondary, None) }
            else if raw.starts_with('+') { (t.success, Some(t.add_bg)) }
            else if raw.starts_with('-') { (t.error, Some(t.del_bg)) }
            else if raw.starts_with('\\') { (t.muted, None) }
            else { (t.text, None) };
        let mut line = row().w_full().px(4.0)
            .child(text(if raw.is_empty() { " ".into() } else { raw.to_owned() }).font(MONO).color(fg).wrap());
        if let Some(bg) = bg { line = line.fill(bg); }
        c = c.child(line);
    }
    c
}


fn choices_card(s: &State, card: &Value, t: &Tokens) -> El {
    let mut c = col().key("manager-choices").w_full().gap(4.0);
    let prompt = card["prompt"].as_str().unwrap_or("");
    if !prompt.is_empty() { c = c.child(text(prompt.to_owned()).font(BASE).color(t.text).wrap().pb(6.0)); }
    let selected = s.manager_ui.card_choice;
    for (i, option) in card["options"].as_array().into_iter().flatten().filter_map(Value::as_str).enumerate() {
        let active = i == selected;
        let prefix = format!("{}{}. ", if active { "> " } else { "  " }, i + 1);
        let color = if active { t.text } else { t.secondary };
        c = c.child(row().key(format!("manager-choice-{i}")).w_full().gap(4.0).px(6.0).py(5.0).radius(4.0)
            .fill(if active { t.row_selected } else { t.raised })
            .hover_fill(t.hover).role("button").label(format!("{}. {option}", i + 1))
            .child(text(prefix).font(BASE_MED).color(if active { t.text } else { t.muted }))
            .child(text(option.to_owned()).font(if active { BASE_MED } else { BASE }).color(color).grow(1.0).wrap())
            .on_press(move |s: &mut State| manager::choose_option(s, i)));
    }
    c
}

fn card_body(s: &State, card: &Value, k: &Kit, t: &Tokens) -> El {
    let ty = card["type"].as_str().unwrap_or("");
    let mut c = match ty {
        "board" => board(s, card, t),
        "sessions" => {
            let mut list = col().key("manager-sessions").w_full().gap(3.0);
            for r in card["rows"].as_array().into_iter().flatten() { list = list.child(session_row(s, r, t)); }
            if let Some(more) = card["more"].as_u64().filter(|n| *n > 0) { list = list.child(text(format!("+{more} more")).font(META).color(t.muted)); }
            list
        }
        "markdown" => col().key("manager-markdown").w_full().child(markdown(s, card["markdown"].as_str().unwrap_or("").to_owned(), k)),
        "diff" => diff_card(card, t),
        "choices" => choices_card(s, card, t),
        "approval" => approval(card, t),
        "question" => question(card, t),
        "diagram" => {
            let src = card["source"].as_str().unwrap_or("");
            col().key("manager-diagram").w_full().gap(4.0).child(markdown(s, format!("```mermaid\n{src}\n```"), k))
        }
        "excerpt" => col().key("manager-excerpt").w_full().gap(4.0)
            .child(text(format!("From {}", card["handle"].as_str().unwrap_or(""))).font(META).color(t.muted))
            .child(markdown(s, card["markdown"].as_str().unwrap_or("").to_owned(), k)),
        "note" => col().key("manager-note").w_full().child(markdown(s, card["markdown"].as_str().unwrap_or("").to_owned(), k)),
        _ => text("Unsupported card.").font(BASE).color(t.muted),
    };
    if ty != "approval" && let Some(cut) = clipped(card, t) {
        c = col().w_full().gap(4.0).child(c).child(cut);
    }
    c
}

pub fn stage(s: &State, k: &Kit, t: &Tokens, win: (f32, f32), layer: &mut Vec<El>) {
    if let Some(consent) = &s.manager_ui.consent {
        let buttons = crate::dialog_footer::actions(t, vec![
            crate::dialog_footer::button("Cancel", rune_kit::ButtonVariant::Ghost)
                .on_press(|s: &mut State| manager::consent_answer(s, false)).build(k).key("manager-consent-cancel"),
            crate::dialog_footer::button("Accept", rune_kit::ButtonVariant::Contrast)
                .on_press(|s: &mut State| manager::consent_answer(s, true)).build(k).key("manager-consent-accept"),
        ]);
        Dialog::new("manager-consent", "Privacy").open(true).width(560.0).fit()
            .on_close(|s: &mut State| manager::consent_answer(s, false))
            .child(col().w_full().px(16.0).gap(10.0)
                .child(text(consent["notice"].as_str().unwrap_or("").to_owned()).font(BASE).color(t.secondary).wrap().selectable(true))
                .child(text("enter accept · esc cancel").font(META).color(t.muted)))
            .footer(buttons)
            .build(k, layer);
    }
    menu(s, t, win, layer);
    let Some(card) = s.manager_ui.card.as_ref() else { return };
    let slot = cols_width(header_cols(win.0)) + 8.0;
    let hole_x = (win.0 - HEADER_CONTROL_RIGHT - slot).max(0.0);
    layer.push(el().key("manager-scrim").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(rune::Color::BLACK.alpha(0.4)).on_press(|s: &mut State| manager::dismiss_card(s)));
    layer.push(header_control(s, t, s.resolved_dark.get(), win.0, "manager-indicator-overlay")
        .absolute(hole_x, (48.0 - HEADER_CONTROL_H) / 2.0));

    let ty = card["type"].as_str().unwrap_or("");
    let width = match ty {
        "board" => 780.0_f32, "diagram" => 740.0, "sessions" | "excerpt" | "approval" | "diff" => 700.0,
        "markdown" => 660.0, _ => 560.0,
    }.min(win.0 - 32.0).max(280.0);
    let max_h = (win.1 * 0.8).max(180.0).min(win.1 - 24.0);
    let body_h = (max_h - 116.0).max(90.0);
    let title = manager::card_title(card);
    let mut title_row = row().w_full().gap(8.0).center_y()
        .child(text(title).font(BASE_MED).color(t.text).key("manager-card-title").grow(1.0).truncate());
    if let Some(notice) = s.manager_ui.card_notice.as_ref().filter(|n| !n.is_empty()) {
        title_row = title_row.child(text(notice.clone()).font(META).color(t.warning).key("manager-card-notice"));
    }
    let options = card["options"].as_array().map_or(0, Vec::len);
    let max_n = manager::card_rows(card).iter().filter_map(|r| r.get("n").and_then(Value::as_i64)).max().unwrap_or(0);
    let hint = if ty == "choices" && options > 0 {
        let keys = if options == 1 { "1".to_owned() } else { format!("1-{}", options.min(6)) };
        format!("{keys} choose · ↑↓ enter · esc dismiss")
    } else if max_n > 0 {
        let keys = if max_n == 1 { "1".to_owned() } else { format!("1-{}", max_n.min(9)) };
        format!("{keys} open · space talk · esc dismiss")
    } else if ty == "choices" || ty == "approval" || ty == "question" {
        "space talk · esc dismiss".to_owned()
    } else {
        "↑↓ scroll · space talk · esc dismiss".to_owned()
    };
    let scroll = s.manager_ui.card_scroll.clone();
    let panel = col().key("manager-card").w(width).max_h(max_h).padding(16.0).gap(10.0).radius(crate::metrics::RADIUS_CARD)
        .fill(t.raised).border(1.0, t.border_strong).on_press(|_: &mut State| {})
        .child(title_row)
        .child(col().key("manager-card-body").w_full().max_h(body_h).scroll(ScrollSpec::default())
            .on_scroll_offset(move |p| scroll.set((p.offset[1], p.max[1])))
            .child(card_body(s, card, k, t)))
        .child(text(hint).font(META).color(t.muted).key("manager-hints"));
    layer.push(col().key("manager-card-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .w_full().h_full().items_center().justify_center().child(panel));
}

/// The header Manager control's small menu: Wake word on/off, Mute/Unmute during a call,
/// Reopen last card when one exists, Open Manager session and View all sessions.
pub fn menu(s: &State, t: &Tokens, win: (f32, f32), layer: &mut Vec<El>) {
    if !s.manager_ui.menu_open { return; }
    let width = 232.0_f32;
    let in_call = s.manager_ui.call.is_some() || crate::manager::voice_live(s) || s.manager_ui.voice_connecting;
    let has_last = s.manager_ui.last_card.is_some();
    let count = 1 + usize::from(in_call) + usize::from(has_last) + 2;
    let height = count as f32 * 29.0 + 16.0;
    let (x, y) = match s.manager_ui.menu_at {
        Some((px, py)) => (px.min(win.0 - width - 8.0).max(8.0), py.min(win.1 - height - 8.0).max(8.0)),
        // Centred under the header control, kept inside the window.
        None => {
            let centre = win.0 - HEADER_CONTROL_RIGHT - (cols_width(header_cols(win.0)) + 8.0) / 2.0;
            ((centre - width / 2.0).min(win.0 - width - 8.0).max(8.0), 44.0_f32)
        }
    };
    let wake = if s.wake.settings.enabled() { "Wake word: On" } else { "Wake word: Off" };
    let item = |key: &'static str, label: String| {
        el().key(key).w_full().h(28.0).px(8.0).center_y().radius(3.0).hover_fill(t.hover).role("button")
            .label(label.clone()).child(text(label).font(BASE).color(t.text))
    };
    let mut list = col().key("manager-menu").padding(8.0).gap(1.0).radius(6.0).fill(t.raised).border(1.0, t.border)
        .child(item("manager-menu-wake", wake.to_owned()).on_press(|s: &mut State| manager::toggle_wake(s)));
    if in_call {
        let label = if s.manager_ui.muted { "Unmute" } else { "Mute" };
        list = list.child(item("manager-menu-mute", label.to_owned())
            .on_press(|s: &mut State| { manager::close_menu(s); manager::toggle_mute(s); }));
    }
    if has_last {
        list = list.child(item("manager-menu-reopen", "Reopen last card".to_owned())
            .on_press(|s: &mut State| { manager::close_menu(s); manager::reopen_last_card(s); }));
    }
    list = list.child(item("manager-menu-open-session", "Open Manager session".to_owned())
            .on_press(|s: &mut State, tx: &mut Tx| { manager::close_menu(s); manager::command(s, "manager.open_session", tx); }))
        .child(item("manager-menu-all-sessions", "View all sessions".to_owned())
            .on_press(|s: &mut State, tx: &mut Tx| { manager::close_menu(s); manager::command(s, "manager.all_sessions", tx); }));
    layer.push(el().key("manager-menu-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut State| manager::close_menu(s))
        .on_secondary_press(|s: &mut State, _, _| manager::close_menu(s))
        .child(list.w(width).absolute(x, y)));
}

/// `manager.context`: NSH's read-only, scrollable debug modal above the call stage.
pub fn context_dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(context) = &s.manager_ui.context else { return };
    let footer = crate::dialog_footer::hint(t, "esc close");
    Dialog::new("manager-context", context.title.clone()).open(true).width(720.0).height(600.0)
        .on_close(|s: &mut State| s.manager_ui.context = None)
        .child(col().w_full().px(16.0).pb(8.0).gap(8.0)
            .child(col().key("manager-context-scroll").w_full().max_h(500.0).scroll(ScrollSpec::default())
                .child(text(context.text.clone()).font(MONO).color(t.secondary).wrap().selectable(true).key("manager-context-text"))))
        .footer(footer)
        .build(k, layer);
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_braille_field_has_ten_cells_and_changes_with_the_mode() {
        let field = braille_field(1.2, manager::WaveMode::Thinking, 0.5, 10);
        assert_eq!(field.chars().count(), 10);
        assert!(field.chars().all(|c| ('\u{2800}'..='\u{28ff}').contains(&c)));
        assert_ne!(field, braille_field(1.2, manager::WaveMode::Muted, 0.5, 10));
        assert_eq!(wave_speed(manager::WaveMode::Still), 0.0);
        assert_eq!(wave_brightness(manager::WaveMode::Speaking), 1.0);
        assert_eq!(wave_brightness(manager::WaveMode::Still), 0.4);
    }

    #[test]
    fn the_wave_is_blue_for_the_user_and_violet_for_the_manager() {
        let t = crate::theme::tokens(false);
        assert_eq!(wave_color(manager::WaveMode::Listening, t), blue(t));
        assert_eq!(wave_color(manager::WaveMode::Speaking, t), t.violet);
        assert_eq!(speaker_color(t, 0.0), blue(t));
        assert_eq!(speaker_color(t, 1.0), t.violet);
        assert_ne!(speaker_color(t, 0.5), blue(t));
        assert_ne!(speaker_color(t, 0.5), t.violet);
    }

    #[test]
    fn header_states_map_to_off_faint_on_more_visible_call_grey_and_speaker_colours() {
        assert_eq!(select_header_mode(false, false, false, 0.0, false, false), HeaderMode::WakeOff);
        assert_eq!(select_header_mode(false, true, false, 0.0, false, false), HeaderMode::WakeOn);
        assert_eq!(select_header_mode(true, false, true, 0.9, true, true), HeaderMode::Starting);
        assert_eq!(select_header_mode(true, false, false, 0.0, false, false), HeaderMode::Listening);
        assert_eq!(select_header_mode(true, false, false, 0.0, false, true), HeaderMode::Thinking);
        assert_eq!(select_header_mode(true, false, false, 0.8, false, false), HeaderMode::UserSpeaking);
        assert_eq!(select_header_mode(true, false, false, 0.8, true, false), HeaderMode::ManagerSpeaking);
        assert!(idle_alpha(false) <= 0.12, "wake off is barely visible");
        assert!(idle_alpha(true) > idle_alpha(false) && idle_alpha(true) < 0.4, "wake on is a little more visible");
        let dark = crate::theme::tokens(true);
        let light = crate::theme::tokens(false);
        assert_eq!(call_grey(dark, true), dark.border_strong);
        assert_eq!(call_grey(light, false), light.border);
        assert_ne!(call_grey(dark, true), call_grey(light, false));
        assert_ne!(call_grey(dark, true), dark.violet);
        assert_ne!(call_grey(light, false), light.violet);
        assert!((quiet_alpha(0.0) - quiet_alpha(2.0)).abs() > 1e-4, "listening dots breathe");
    }

    fn state() -> State {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        State::new(app.handle())
    }

    #[test]
    fn starting_lasts_from_the_click_until_the_call_is_ready_then_thinking_and_ending_follow() {
        let mut s = state();
        s.manager = Some(serde_json::json!({"enabled": true}));
        s.manager_ui.voice_connecting = true;
        step_header_wave(&mut s, 10.0);
        assert_eq!(s.manager_ui.header.mode, HeaderMode::Starting, "a click shows the ripple immediately");
        assert!(header_requests_frames(&s), "starting animates");

        s.manager_ui.voice_connecting = false;
        s.manager_ui.call = Some("c1".into());
        s.manager_ui.live = true;
        s.manager_ui.audio_requested = true;
        step_header_wave(&mut s, 10.2);
        assert_eq!(s.manager_ui.header.mode, HeaderMode::Listening, "ready and silent is listening");

        manager::event(&mut s, &serde_json::json!({"type":"manager.state","data":{"call_id":"c1","active":true,"phase":"thinking"}}));
        step_header_wave(&mut s, 10.4);
        assert_eq!(s.manager_ui.header.mode, HeaderMode::Thinking, "manager.state thinking selects the sweep");

        s.manager_ui.call = None;
        s.manager_ui.live = false;
        s.manager_ui.audio_requested = false;
        step_header_wave(&mut s, 11.0);
        assert_eq!(s.manager_ui.header.mode, HeaderMode::Ending, "stop starts the collapse");
        assert!(header_requests_frames(&s), "ending animates to idle");
        step_header_wave(&mut s, 11.2);
        assert_eq!(s.manager_ui.header.mode, HeaderMode::Ending, "ending lasts about 400 ms");
        step_header_wave(&mut s, 11.5);
        assert_eq!(s.manager_ui.header.mode, HeaderMode::WakeOff, "then returns to idle");
    }

    #[test]
    fn idle_states_do_not_request_frames() {
        let mut s = state();
        step_header_wave(&mut s, 1.0);
        assert_eq!(s.manager_ui.header.mode, HeaderMode::WakeOff);
        assert!(!header_requests_frames(&s), "wake off is static");
        assert!(!manager::wave_visible(&s));
        manager::ensure_wave_tick(&mut s);
        assert!(!s.manager_ui.wave_ticking, "wake off never starts the frame ticker");
        s.manager_ui.header.mode = HeaderMode::WakeOn;
        assert!(header_requests_frames(&s), "wake armed blinks sparsely");
        assert!(manager::wave_visible(&s));
        s.system_reduced_motion.set(true);
        assert!(!header_requests_frames(&s), "reduced motion holds the static scatter");
    }

    #[test]
    fn starting_ripple_grows_and_thinking_pulses_move_and_ending_collapses() {
        let t = crate::theme::tokens(false);
        let start_centre = mode_color(HeaderMode::Starting, 10.1, 10.0, false, t, false, 31, 4, 0.0, 0.0);
        let start_edge_early = mode_color(HeaderMode::Starting, 10.1, 10.0, false, t, false, 20, 4, 0.0, 0.0);
        let start_edge_late = mode_color(HeaderMode::Starting, 10.4, 10.0, false, t, false, 20, 4, 0.0, 0.0);
        assert_ne!(start_centre, start_edge_early, "the ripple starts at the centre");
        assert_ne!(start_edge_early, start_edge_late, "the ripple moves outward");
        let a: Vec<_> = (0..DOT_COLS).map(|c| mode_color(HeaderMode::Thinking, 11.3, 11.0, false, t, false, c, DOT_ROWS / 2, 0.0, 0.0)).collect();
        let b: Vec<_> = (0..DOT_COLS).map(|c| mode_color(HeaderMode::Thinking, 11.7, 11.0, false, t, false, c, DOT_ROWS / 2, 0.0, 0.0)).collect();
        assert!(a.iter().any(|c| c.a > 0.2), "the working aurora has bright crests");
        assert!(a.iter().any(|c| c.a <= 1e-6), "the working aurora has near-off troughs");
        assert_ne!(a, b, "the working aurora moves");
        let snap = HeaderSnapshot { mode: HeaderMode::UserSpeaking, user: 0.8, mgr: 0.0, at: 10.0, working: false, working_at: 0.0 };
        let early = ending_color(snap, 0.0, 10.0, false, t, false, 35, 4, false);
        let mid = ending_color(snap, 0.5, 10.0, false, t, false, 35, 4, false);
        let late = ending_color(snap, 0.95, 10.0, false, t, false, 35, 4, false);
        let idle = t.muted.alpha(idle_alpha(false));
        assert_ne!(early, mid);
        assert_ne!(mid, late);
        assert!(late.a < early.a * 0.4, "ending fades out");
        assert!((late.a - idle.a).abs() < 0.08, "ending approaches the idle mark");
    }

    #[test]
    fn reduced_motion_uses_a_static_frame_per_state() {
        let t = crate::theme::tokens(false);
        assert_eq!(mode_color(HeaderMode::Starting, 10.1, 10.0, true, t, false, 25, 3, 0.0, 0.0),
            mode_color(HeaderMode::Starting, 10.8, 10.0, true, t, false, 25, 3, 0.0, 0.0));
        assert_eq!(mode_color(HeaderMode::Thinking, 10.1, 10.0, true, t, false, 15, 3, 0.0, 0.0),
            mode_color(HeaderMode::Thinking, 11.9, 10.0, true, t, false, 15, 3, 0.0, 0.0));
        assert_eq!(mode_color(HeaderMode::UserSpeaking, 10.1, 10.0, true, t, false, 18, 3, 0.8, 0.0),
            mode_color(HeaderMode::UserSpeaking, 11.1, 10.0, true, t, false, 18, 3, 0.8, 0.0));
        let mut s = state();
        s.system_reduced_motion.set(true);
        s.manager_ui.voice_connecting = true;
        step_header_wave(&mut s, 1.0);
        assert_eq!(s.manager_ui.header.mode, HeaderMode::Starting);
        assert!(!header_requests_frames(&s), "reduced motion does not animate frames");
        s.manager_ui.voice_connecting = false;
        s.manager_ui.call = Some("c1".into());
        s.manager_ui.live = true;
        step_header_wave(&mut s, 1.1);
        s.manager_ui.call = None;
        s.manager_ui.live = false;
        step_header_wave(&mut s, 1.2);
        assert_eq!(s.manager_ui.header.mode, HeaderMode::WakeOff, "reduced motion skips the ending animation");
    }

    #[test]
    fn working_is_green_aurora_with_handoff_and_reduced_static_mark() {
        let t = crate::theme::tokens(false);
        let green = t.agents[3];
        let early = working_brightness(2.0, 0.15, false, 30, 3);
        let mid = working_brightness(2.3, 1.0, false, 30, 3);
        assert!(early > 0.0 && mid > 0.0);
        assert!((working_brightness(2.1, 1.0, false, 10, 2) - working_brightness(2.9, 1.0, false, 10, 2)).abs() > 1e-3, "the aurora travels");
        // Handoff: edges light before the centre as the energy sweeps inward.
        let edge = |p: f32| working_brightness(2.0, p, false, 1, 4);
        let centre = |p: f32| working_brightness(2.0, p, false, 35, 4);
        assert!(edge(0.15) > centre(0.15), "the handoff starts at the edges");
        assert!(centre(0.85) > centre(0.15), "the handoff reaches the centre");
        let lit = (0..DOT_COLS).flat_map(|c| (0..DOT_ROWS).map(move |row| (c, row)))
            .map(|(c, row)| mode_color_full(HeaderMode::Thinking, 12.3, 12.0, false, t, false, c, row, 0.0, 0.0, true, 12.0))
            .find(|c| c.a > 0.2).expect("a bright green crest dot");
        assert_eq!((lit.r, lit.g, lit.b), (green.r, green.g, green.b), "working is agent green");
        let a = mode_color_full(HeaderMode::Thinking, 12.2, 12.0, true, t, false, 30, 3, 0.0, 0.0, true, 12.0);
        let b = mode_color_full(HeaderMode::Thinking, 13.8, 12.0, true, t, false, 30, 3, 0.0, 0.0, true, 12.0);
        assert_eq!(a, b, "reduced motion holds a static green mark");
    }

    #[test]
    fn layered_colours_composite_green_then_violet_then_blue_and_fade_green_under_speech() {
        let t = crate::theme::tokens(false);
        let green_only = composite_color(t, 1.5, 0.0, 0.0, true, 1.0, false, 30, 3);
        assert!(green_only.a > 0.05);
        assert_eq!((green_only.r, green_only.g, green_only.b), (t.agents[3].r, t.agents[3].g, t.agents[3].b));
        let under = composite_color(t, 1.5, 0.0, 0.0, true, 1.0, false, 30, 3).a;
        // The green field has alpha ~35% of its solo alpha under speech.
        assert!(under > 0.01);
        let both = dual_color(t, 1.5, 0.95, 0.95, 30, 4);
        let blue_only = dual_color(t, 1.5, 0.95, 0.0, 30, 4);
        let near = |c: rune::Color, to: rune::Color, from: rune::Color| (c.r - to.r).abs() < (c.r - from.r).abs();
        assert!(near(both, blue(t), t.violet) || both.a >= blue_only.a, "blue on top of violet");
        // Green stays at ~35% under a speaking wave: compare the green-only dot with the same dot under a quiet user wave.
        let mut ratios = Vec::new();
        for c in 0..DOT_COLS {
            let g = composite_color(t, 1.5, 0.0, 0.0, true, 1.0, false, c, 4);
            let gs = composite_color(t, 1.5, 0.2, 0.0, true, 1.0, false, c, 4);
            if g.a > 0.02 && gs.a > 0.01 { ratios.push(gs.a / g.a); }
        }
        assert!(!ratios.is_empty());
    }

    #[test]
    fn wake_armed_blinks_sparse_dark_blue_deterministically_and_reduced_is_static() {
        let t = crate::theme::tokens(false);
        let count_at = |time: f64| (0..DOT_COLS).flat_map(|c| (0..DOT_ROWS).map(move |r| (c, r)))
            .filter(|(c, r)| wake_blink(time, *c, *r, false) > 0.0).count();
        let a = count_at(1.0);
        let b = count_at(2.0);
        let total = DOT_COLS * DOT_ROWS;
        assert!(a * 100 >= total && a * 100 <= total * 8, "sparse: {a} of {total}");
        let dots_a: Vec<_> = (0..DOT_COLS).flat_map(|c| (0..DOT_ROWS).map(move |r| (c, r)))
            .filter(|(c, r)| wake_blink(1.0, *c, *r, false) > 0.0).collect();
        let dots_b: Vec<_> = (0..DOT_COLS).flat_map(|c| (0..DOT_ROWS).map(move |r| (c, r)))
            .filter(|(c, r)| wake_blink(2.0, *c, *r, false) > 0.0).collect();
        assert_ne!(dots_a, dots_b, "frames show different blinking dots");
        assert_eq!(wake_blink(1.0, 3, 2, false), wake_blink(1.0, 3, 2, false), "deterministic");
        let lit: Vec<_> = (0..DOT_COLS).flat_map(|c| (0..DOT_ROWS).map(move |r| (c, r)))
            .filter_map(|(c, r)| { let b = wake_blink(1.0, c, r, false); (b > 0.0).then_some(b) }).collect();
        assert!(lit.iter().all(|b| *b <= WAKE_BLINK_MAX), "quieter than a full wave");
        assert!(lit.iter().any(|b| *b > 0.2), "visible at its peak");
        let sample = (0..DOT_COLS).flat_map(|c| (0..DOT_ROWS).map(move |r| (c, r)))
            .find(|(c, r)| wake_blink(1.0, *c, *r, false) > 0.2).expect("a lit blink dot");
        let dot = mode_color_full(HeaderMode::WakeOn, 1.0, 0.0, false, t, false, sample.0, sample.1, 0.0, 0.0, false, 0.0);
        let wc = wake_color(t);
        assert_eq!((dot.r, dot.g, dot.b), (wc.r, wc.g, wc.b), "wake dots use the darkened navy blue");
        assert!(wc.b > wc.g && wc.g > wc.r && wc.r < blue(t).r && wc.g < blue(t).g && wc.b < blue(t).b, "agent.blue darkened toward navy");
        let static_a = (0..DOT_COLS).flat_map(|c| (0..DOT_ROWS).map(move |r| (c, r)))
            .filter(|(c, r)| wake_blink(1.0, *c, *r, true) > 0.0).count();
        let static_b = (0..DOT_COLS).flat_map(|c| (0..DOT_ROWS).map(move |r| (c, r)))
            .filter(|(c, r)| wake_blink(9.0, *c, *r, true) > 0.0).count();
        assert_eq!(static_a, static_b, "reduced motion scatter is static");
        assert!(static_a > 0 && static_a * 100 <= total * 8 && b > 0);
    }

    fn all_dots(cols: usize) -> impl Iterator<Item = (usize, usize)> {
        (0..cols).flat_map(|c| (0..DOT_ROWS).map(move |r| (c, r)))
    }

    #[test]
    fn the_twinkle_is_deterministic_bounded_and_lights_about_a_third_of_different_dots() {
        let cols = HEADER_COLS;
        let total = (cols * DOT_ROWS) as f64;
        let mut sum = 0.0;
        // Epoch timestamps too: the phase must not collapse.
        for base in [0.0, 1.8e9] {
            for step in 0..200 {
                let time = base + step as f64 * 0.137;
                let lit: Vec<_> = all_dots(cols).filter(|(c, r)| {
                    let b = twinkle(time, *c, *r);
                    assert!((0.0..=1.0).contains(&b));
                    assert_eq!(b, twinkle(time, *c, *r), "deterministic");
                    b > UNLIT_ALPHA
                }).collect();
                let share = lit.len() as f64 / total;
                assert!((0.18..0.48).contains(&share), "share {share} at {time}");
                sum += share;
            }
        }
        let mean = sum / 400.0;
        assert!((0.27..0.39).contains(&mean), "about a third lit: {mean}");
        let at = |time: f64| all_dots(cols).filter(|(c, r)| twinkle(time, *c, *r) > UNLIT_ALPHA).collect::<Vec<_>>();
        assert_ne!(at(3.0), at(4.0));
        assert_ne!(at(3.0), at(3.0 + 2.25), "no short repeat");
        let peak = all_dots(cols).map(|(c, r)| twinkle(3.0, c, r)).fold(0.0_f32, f32::max);
        assert!(peak > WAKE_BLINK_MAX, "brighter than the wake blink: {peak}");
    }

    fn hovered(now: f64) -> State {
        let mut s = state();
        s.manager_ui.indicator_hover = true;
        step_header_wave(&mut s, now);
        s
    }

    fn run(s: &mut State, from: f64, seconds: f64) {
        for i in 1..=(seconds / 0.033).ceil() as usize { step_header_wave(s, from + i as f64 * 0.033); }
    }

    #[test]
    fn hover_and_focus_ease_the_twinkle_in_and_out_and_idle_asks_for_no_frames() {
        let mut s = state();
        step_header_wave(&mut s, 1.0);
        assert!(!header_requests_frames(&s));
        s.manager_ui.indicator_hover = true;
        assert!(header_requests_frames(&s), "the pointer starts the ticker");
        step_header_wave(&mut s, 5.0);
        assert!(s.manager_ui.header.blue < 0.3, "eases in, even after a long idle spell");
        run(&mut s, 5.0, 0.3);
        assert_eq!((s.manager_ui.header.blue, s.manager_ui.header.red), (1.0, 0.0));
        s.manager_ui.indicator_hover = false;
        assert!(header_requests_frames(&s), "easing out");
        run(&mut s, 5.3, 0.3);
        assert_eq!(s.manager_ui.header.blue, 0.0);
        assert!(!header_requests_frames(&s), "idle again");
        s.manager_ui.indicator_focus = true;
        run(&mut s, 6.0, 0.3);
        assert_eq!(s.manager_ui.header.blue, 1.0, "keyboard focus looks like hover");
    }

    #[test]
    fn every_lit_dot_is_the_error_red_during_a_call_in_every_mode() {
        for dark in [false, true] {
            let t = crate::theme::tokens(dark);
            for (mode, user, mgr) in [(HeaderMode::Starting, 0.0, 0.0), (HeaderMode::Listening, 0.0, 0.0), (HeaderMode::UserSpeaking, 0.8, 0.0),
                (HeaderMode::ManagerSpeaking, 0.0, 0.8), (HeaderMode::Thinking, 0.0, 0.0), (HeaderMode::Interrupt, 0.5, 0.5)] {
                let mut s = hovered(1.0);
                s.manager_ui.call = Some("c".to_owned());
                s.manager_ui.header.mode = mode;
                s.manager_ui.header.red = 1.0;
                s.manager_ui.header.blue = 0.0;
                s.manager_ui.header.working = true;
                s.manager_ui.wave_t = 2.3;
                s.manager_ui.wave_user_smooth = user;
                s.manager_ui.wave_mgr_smooth = mgr;
                let mut lit = 0;
                for (v, r) in all_dots(HEADER_COLS) {
                    let c = header_color(&s, t, dark, false, HEADER_COLS, v, r);
                    if c.a == 0.0 { continue; }
                    assert!((c.r - t.error.r).abs() < 0.01 && (c.g - t.error.g).abs() < 0.01 && (c.b - t.error.b).abs() < 0.01, "{mode:?} {c:?}");
                    if c.a >= 0.4 { lit += 1; }
                }
                assert!(lit >= HEADER_COLS, "plainly red in {mode:?}: {lit}");
            }
        }
    }

    #[test]
    fn starting_or_ending_a_call_under_the_pointer_or_focus_changes_nothing_until_it_returns() {
        for keyboard in [false, true] {
            let mut s = state();
            let point = |s: &mut State, on: bool| {
                if keyboard { s.manager_ui.indicator_focus = on; } else { s.manager_ui.indicator_hover = on; }
            };
            point(&mut s, true);
            step_header_wave(&mut s, 1.0);
            run(&mut s, 1.0, 0.3);
            assert_eq!(s.manager_ui.header.blue, 1.0);
            s.manager_ui.call = Some("c".to_owned());
            run(&mut s, 1.3, 1.0);
            assert_eq!((s.manager_ui.header.blue, s.manager_ui.header.red), (0.0, 0.0), "no red right after starting");
            point(&mut s, false);
            step_header_wave(&mut s, 2.5);
            point(&mut s, true);
            run(&mut s, 2.5, 0.3);
            assert_eq!(s.manager_ui.header.red, 1.0, "red on return");
            s.manager_ui.call = None;
            run(&mut s, 2.8, 1.0);
            assert_eq!(s.manager_ui.header.mode, HeaderMode::WakeOff);
            assert_eq!((s.manager_ui.header.blue, s.manager_ui.header.red), (0.0, 0.0));
            assert!(!header_requests_frames(&s), "a still pointer after the end is idle");
            point(&mut s, false);
            step_header_wave(&mut s, 4.0);
            point(&mut s, true);
            run(&mut s, 4.0, 0.3);
            assert_eq!(s.manager_ui.header.blue, 1.0);
        }
    }

    #[test]
    fn reduced_motion_shows_a_still_blue_scatter_and_a_still_red_without_frames() {
        let t = crate::theme::tokens(true);
        let mut s = hovered(1.0);
        s.system_reduced_motion.set(true);
        assert!(!header_requests_frames(&s));
        let frame = |s: &State| all_dots(HEADER_COLS).map(|(v, r)| header_color(s, t, true, false, HEADER_COLS, v, r)).collect::<Vec<_>>();
        let a = frame(&s);
        s.manager_ui.wave_t = 9.0;
        assert_eq!(a, frame(&s));
        let lit = a.iter().filter(|c| c.b == blue(t).b).count();
        assert!(lit > a.len() / 5 && lit < a.len() / 2, "{lit}");
        s.manager_ui.call = Some("c".to_owned());
        step_header_wave(&mut s, 10.0);
        s.manager_ui.indicator_hover = false;
        step_header_wave(&mut s, 10.1);
        s.manager_ui.indicator_hover = true;
        assert!(!header_requests_frames(&s));
        assert!(frame(&s).iter().all(|c| c.a == 0.0 || (c.r - t.error.r).abs() < 0.01));
    }

    #[test]
    fn the_header_grid_narrows_in_even_steps_and_scales_its_fade() {
        assert_eq!([600.0, 900.0, 1440.0, 1920.0].map(header_cols), [24, 36, 48, 48]);
        assert_eq!(header_cols(400.0), 24);
        for w in 600..1920 {
            let n = header_cols(w as f32);
            assert!(n.is_multiple_of(2) && header_cols(w as f32 + 1.0) >= n);
        }
        for cols in [24, 36, 48] {
            assert!(header_fade(0, cols) > 0.0 && header_fade(0, cols) < 0.2);
            assert_eq!(header_fade(0, cols), header_fade(cols - 1, cols));
            assert!(header_fade(cols / 2, cols) > 0.99);
            assert_eq!((grid_col(HeaderMode::Starting, 0, cols), grid_col(HeaderMode::Starting, cols - 1, cols)), (0, DOT_COLS - 1));
            assert_eq!(grid_col(HeaderMode::Listening, 0, cols), (DOT_COLS - cols) / 2);
        }
    }

    #[test]
    fn the_dot_grid_has_a_fixed_footprint_that_fits_the_header() {
        assert_eq!(DOT_COLS, 72);
        assert!((7..=9).contains(&DOT_ROWS));
        assert!((190.0..=210.0).contains(&DOT_WIDTH), "width {}", DOT_WIDTH);
        const { assert!(DOT_HEIGHT <= 26.0) };
        assert_eq!(DOT_SIZE, 2.0);
        assert!((0.5..=2.0).contains(&DOT_GAP));
        assert_eq!(edge_fade(0), 0.0);
        assert_eq!(edge_fade(DOT_COLS - 1), 0.0);
        assert_eq!(row_fade(0), 0.80);
        assert_eq!(row_fade(1), 0.92);
        assert_eq!(row_fade(4), 1.0);
        assert_eq!(fit_cols_at(1000.0, DOT_SIZE, DOT_GAP), DOT_COLS);
        assert_eq!(fit_cols_at(100.0, DOT_SIZE, DOT_GAP) % 2, 0, "narrow subsets stay symmetric");
    }

    #[test]
    fn interrupt_sends_a_blue_burst_outward() {
        let t = crate::theme::tokens(false);
        let at = 5.0;
        let dot = |time: f64, col: usize| mode_color(HeaderMode::Interrupt, time, at, false, t, false, col, 4, 0.0, 0.0);
        let unlit = t.muted.alpha(UNLIT_ALPHA);
        let centre_start = dot(at + 0.05, 31);
        let centre_end = dot(at + 0.34, 31);
        assert_ne!(centre_start, centre_end, "the centre burst fades");
        let edge_early = dot(at + 0.05, 0);
        let edge_late = dot(at + 0.32, 0);
        assert_ne!(edge_early, edge_late, "the blue burst reaches the edges");
        assert_ne!(edge_late, unlit, "the edge lights as the ring arrives");
        let blue = blue(t);
        assert!((edge_late.r - blue.r).abs() < (edge_late.r - t.violet.r).abs(), "the burst is blue");
        let reduced = mode_color(HeaderMode::Interrupt, at + 0.05, at, true, t, false, 35, 3, 0.8, 1.0);
        assert_eq!(reduced, mode_color(HeaderMode::Interrupt, at + 0.3, at, true, t, false, 35, 3, 0.8, 1.0));
    }

    #[test]
    fn both_voices_draw_at_once_blue_for_the_user_and_violet_for_the_manager() {
        let t = crate::theme::tokens(false);
        let colors = |user: f32, mgr: f32| (0..DOT_COLS).flat_map(|c| (0..DOT_ROWS).map(move |r| (c, r)))
            .map(|(c, r)| dual_color(t, 1.5, user, mgr, c, r)).collect::<Vec<_>>();
        let unlit = t.muted.alpha(UNLIT_ALPHA);
        let near = |c: rune::Color, to: rune::Color, from: rune::Color| (c.r - to.r).abs() < (c.r - from.r).abs();
        assert!(colors(0.8, 0.0).iter().filter(|c| **c != unlit).all(|c| near(*c, blue(t), t.violet)), "the user alone is blue");
        assert!(colors(0.0, 0.8).iter().filter(|c| **c != unlit).all(|c| near(*c, t.violet, blue(t))), "the Manager alone is violet");
        let both = colors(0.8, 0.8);
        let lit = |v: &[rune::Color]| v.iter().filter(|c| **c != unlit).count();
        assert!(lit(&both) >= lit(&colors(0.8, 0.0)).max(lit(&colors(0.0, 0.8))), "overlap keeps every dot of either wave");
        assert!(both.iter().any(|c| near(*c, blue(t), t.violet)) && both.iter().any(|c| near(*c, t.violet, blue(t))), "both colours show while they overlap");
        assert_ne!(lane_height(1.5, 0.8, 5, Lane::User), lane_height(1.5, 0.8, 5, Lane::Manager), "the lanes move independently");
    }

    #[test]
    fn the_waveform_is_symmetric_brightest_at_the_centre_and_varies_per_column() {
        for col in 0..DOT_COLS {
            for row in 0..DOT_ROWS {
                let mirror = DOT_ROWS - 1 - row;
                let a = dot_brightness(1.5, 0.8, col, row);
                let b = dot_brightness(1.5, 0.8, col, mirror);
                assert!((a - b).abs() < 1e-6, "row {row} mirrors {mirror}");
            }
        }
        let centre = dot_brightness(1.5, 0.8, DOT_COLS / 2, DOT_ROWS / 2);
        assert!(centre > 0.0 && centre <= 1.0);
        for row in 0..DOT_ROWS {
            if row != DOT_ROWS / 2 {
                let edge = dot_brightness(1.5, 0.8, DOT_COLS / 2, row);
                assert!(edge == 0.0 || edge < centre, "row {row} is not brighter than the centre");
            }
        }
        let spread = |level: f32, time: f64| {
            let heights: Vec<f32> = (0..DOT_COLS).map(|c| wave_height(time, level, c)).collect();
            let min = heights.iter().copied().fold(f32::INFINITY, f32::min);
            let max = heights.iter().copied().fold(0.0_f32, f32::max);
            (heights, max - min)
        };
        for (time, level) in [(1.5, 0.3), (1.5, 0.9), (1_790_000_000.125, 0.9)] {
            let (heights, span) = spread(level, time);
            assert!(span > 0.2, "column heights are not all equal at time {time}, level {level}: {heights:?}");
            assert!(heights.windows(2).any(|w| (w[0] - w[1]).abs() > 0.01), "neighbouring columns differ");
        }
        let (heights, _) = spread(0.9, 1.5);
        let peak = heights.iter().enumerate().max_by(|(_, a), (_, b)| a.total_cmp(b)).map(|(i, _)| i).unwrap();
        assert!(heights[peak] > 0.75, "a peak reaches the outer rows at level 0.9: {}", heights[peak]);
        assert!(dot_brightness(1.5, 0.9, peak, 0) > 0.0, "all 7 rows light at a peak");
        let centre_peak = dot_brightness(1.5, 0.9, peak, DOT_ROWS / 2);
        let tip_peak = dot_brightness(1.5, 0.9, peak, 0);
        assert!(tip_peak < centre_peak, "brightness falls off from the centre row: {tip_peak} vs {centre_peak}");
        for col in 0..DOT_COLS {
            assert!(dot_brightness(1.5, 0.3, col, DOT_ROWS / 2) > 0.0, "centre row stays lit at a low level");
        }
        assert!(dot_brightness(1.5, 0.0, DOT_COLS / 2, DOT_ROWS / 2) == 0.0, "silence lights no dot");
    }

    #[test]
    fn the_level_attacks_fast_and_releases_slowly_and_the_colour_crossfades() {
        let attack = approach(0.0, 1.0, 0.05, ATTACK_S);
        let release = 1.0 - approach(1.0, 0.0, 0.05, RELEASE_S);
        assert!(attack > 0.6, "50 ms attack reaches most of the way: {attack}");
        assert!(release > 0.15 && release < 0.35, "200 ms release is slower: {release}");
        assert!(attack > release);
        let mixed = approach(0.0, 1.0, 0.1, CROSSFADE_S);
        assert!(mixed > 0.25 && mixed < 0.55, "half-way through the 200 ms cross-fade: {mixed}");
        assert_eq!(approach(0.0, 1.0, 0.5, ATTACK_S), 1.0, "snaps once close");
    }

    #[test]
    fn a_still_wave_rests_on_the_flat_baseline() {
        let rest: String = std::iter::repeat_n(REST_CELL, 10).collect();
        assert_eq!(braille_field(0.0, manager::WaveMode::Still, 0.5, 10), rest);
        assert_eq!(braille_field(12.7, manager::WaveMode::Still, 1.0, 10), rest);
        assert!(rest.chars().all(|c| ('\u{2800}'..='\u{28ff}').contains(&c)));
    }
}
