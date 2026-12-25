//! The phone's tokens, type and controls (docs/phone-design.md). Desktop never uses these.

use rune::{Color, El, TextStyle, Transition, el, text};

use crate::theme::Tokens;

pub const GUTTER: f32 = 16.0;
pub const CARD: f32 = 14.0;
pub const INSET: f32 = 10.0;
pub const BUTTON: f32 = 48.0;
pub const BUTTON_RADIUS: f32 = 12.0;
pub const TARGET: f32 = 44.0;
pub const DOCK: f32 = SHEET;
/// The one text edge and the right margin. Marks sit in the leading column, centred at `LEAD`.
pub const EDGE: f32 = 48.0;
pub const RIGHT: f32 = 20.0;
pub const LEAD: f32 = 24.0;
/// The composer's and the sheets' top corners.
pub const SHEET: f32 = 24.0;

// Three tokens docs/phone-design.md asks for that the shared interface theme does not have yet.
/// `surface.scrim`: the dim under a modal sheet.
pub fn scrim(dark: bool) -> Color { Color::BLACK.alpha(if dark { 0.5 } else { 0.32 }) }
/// `manager.speaking`: `agent.violet`.
pub fn speaking(t: &Tokens) -> Color { t.agents[2] }
/// `manager.working`: `agent.green`.
pub fn working(t: &Tokens) -> Color { t.agents[3] }

/// Dynamic Type: a style and its line height at the system's preferred size (1.0 off iOS).
pub fn scaled(mut s: TextStyle) -> TextStyle {
    let k = crate::phone_device::text_scale();
    if (k - 1.0).abs() < 0.001 { return s; }
    s.size = (s.size * k * 2.0).round() / 2.0;
    if s.line_height > 0.0 { s.line_height = (s.line_height * k * 2.0).round() / 2.0; }
    s
}

fn style(size: f32, weight: f32, line: f32) -> TextStyle { scaled(TextStyle::new(size, weight).lh(line)) }
pub fn display() -> TextStyle { style(34.0, 700.0, 40.0).tracking(-0.9) }
pub fn conv_title() -> TextStyle { style(28.0, 700.0, 34.0).tracking(-0.6) }
pub fn heading() -> TextStyle { style(24.0, 700.0, 30.0).tracking(-0.45) }
pub fn body(weight: f32) -> TextStyle { style(17.0, weight, 26.0) }
pub fn list(weight: f32) -> TextStyle { style(17.0, weight, 23.0) }
pub fn meta(weight: f32) -> TextStyle { style(15.0, weight, 20.0) }
pub fn time() -> TextStyle { meta(400.0).features("'tnum' 1") }
pub fn mono() -> TextStyle { scaled(TextStyle::new(16.0, 400.0).lh(24.0).mono()) }
pub fn small(weight: f32) -> TextStyle { style(13.0, weight, 17.0) }

/// `over` laid on `under` at `k`: the one place a shade is derived from two tokens. `Color` is linear, so the
/// mix is made on gamma-encoded values; a linear one turns a slight tint of white over dark into mid grey.
pub fn shade(under: Color, over: Color, k: f32) -> Color {
    let mix = |a: f32, b: f32| { let (a, b) = (a.powf(1.0 / 2.2), b.powf(1.0 / 2.2)); (a + (b - a) * k).powf(2.2) };
    Color { r: mix(under.r, over.r), g: mix(under.g, over.g), b: mix(under.b, over.b), a: under.a }
}

/// `surface.canvas`: the page ground, the tab bar and the wells inside a sheet or card.
pub fn page(t: &Tokens, _dark: bool) -> Color { t.canvas }
/// `surface.raised`: picker and menu sheets.
pub fn raised(t: &Tokens, dark: bool) -> Color { if dark { t.settings_card } else { t.raised } }
/// A recess inside a raised card: commands, arguments, selectors.
pub fn inset(t: &Tokens, dark: bool) -> Color { if dark { t.raised } else { t.panel } }
pub fn pressed(t: &Tokens, fill: Color) -> Color { shade(fill, t.text, 0.10) }

/// The raised surface's look on any element: a soft shadow in light, a thin border in dark.
pub fn lift(e: El, t: &Tokens, dark: bool) -> El {
    let e = e.fill(raised(t, dark));
    if dark { e.border(1.0, t.border) } else { e.shadow(2.0, 10.0, Color::BLACK.alpha(0.07)) }
}

pub fn card(t: &Tokens, dark: bool) -> El { lift(rune::col().w_full().radius(CARD), t, dark) }

/// Every tappable phone element's pressed state, over the `fill` it rests on. Rune shows it on touch-down and
/// drops it when the finger turns into a scroll.
pub fn touch(e: El, t: &Tokens, fill: Color) -> El { e.press_fill(pressed(t, fill)) }

/// A button's press feedback: the pressed state and a slight shrink that moves no neighbour.
pub fn press(e: El, t: &Tokens, fill: Color) -> El { touch(e, t, fill).press_scale(0.98) }

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind { Filled, Outlined, Quiet }

/// A 48 pt button: filled, ghost (outlined) or key (quiet). `on` is the surface a ghost rests on.
pub fn button(key: &str, label: &str, kind: Kind, t: &Tokens, on: Color) -> El {
    let (fill, ink) = match kind {
        Kind::Filled => (t.text, t.canvas),
        Kind::Outlined => (on, t.text),
        Kind::Quiet => (t.row_selected, t.text),
    };
    let weight = if kind == Kind::Quiet { 500.0 } else { 700.0 };
    let mut b = el().key(key.to_owned()).min_h(BUTTON).px(8.0).radius(BUTTON_RADIUS).center().fill(fill)
        .role("button").label(label.to_owned());
    if kind == Kind::Outlined { b = b.border(1.5, t.border_strong); }
    press(b, t, fill).child(text(label.to_owned()).font(style(17.0, weight, 22.0)).color(ink).truncate())
}

/// How a card or the needs-you strip arrives and leaves: a short fade and a few points of travel.
pub fn arrive(e: El, reduced: bool) -> El {
    if reduced { e.transition(Transition::opacity()) } else { e.transition(Transition::opacity().combined(Transition::offset(0.0, 6.0))) }
}

/// The approval or question sheet rises from below; reduced motion only fades.
pub fn rise(e: El, reduced: bool) -> El {
    if reduced { e.transition(Transition::opacity()) } else { e.transition(Transition::offset(0.0, 240.0).combined(Transition::opacity())) }
}
