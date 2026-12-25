//! The phone's surfaces and controls (plan 25/18): page, raised card, inset, button and pressed states, all
//! derived from the theme tokens. Desktop never uses these.

use rune::{Color, El, Transition, col, el, text};

use crate::theme::Tokens;

pub const GUTTER: f32 = 16.0;
pub const CARD: f32 = 14.0;
pub const INSET: f32 = 10.0;
pub const DOCK: f32 = 20.0;
pub const BUTTON: f32 = 48.0;
pub const BUTTON_RADIUS: f32 = 12.0;

/// `over` laid on `under` at `k`: the one place a shade is derived from two tokens. `Color` is linear, so the
/// mix is made on gamma-encoded values; a linear one turns a slight tint of white over dark into mid grey.
pub fn shade(under: Color, over: Color, k: f32) -> Color {
    let mix = |a: f32, b: f32| { let (a, b) = (a.powf(1.0 / 2.2), b.powf(1.0 / 2.2)); (a + (b - a) * k).powf(2.2) };
    Color { r: mix(under.r, over.r), g: mix(under.g, over.g), b: mix(under.b, over.b), a: under.a }
}

pub fn page(t: &Tokens, dark: bool) -> Color { if dark { t.canvas } else { t.settings_panel } }
pub fn raised(t: &Tokens, dark: bool) -> Color { if dark { t.settings_card } else { t.raised } }
/// A recess inside a raised card: commands, arguments, selectors.
pub fn inset(t: &Tokens, dark: bool) -> Color { if dark { t.raised } else { t.panel } }
pub fn pressed(t: &Tokens, fill: Color) -> Color { shade(fill, t.text, 0.10) }

/// The raised surface's look on any element: a soft shadow in light, a thin border in dark.
pub fn lift(e: El, t: &Tokens, dark: bool) -> El {
    let e = e.fill(raised(t, dark));
    if dark { e.border(1.0, t.border) } else { e.shadow(2.0, 10.0, Color::BLACK.alpha(0.07)) }
}

pub fn card(t: &Tokens, dark: bool) -> El { lift(col().w_full().radius(CARD), t, dark) }

/// Every tappable phone element's pressed state, over the `fill` it rests on. Rune shows it on touch-down and
/// drops it when the finger turns into a scroll.
pub fn touch(e: El, t: &Tokens, fill: Color) -> El { e.press_fill(pressed(t, fill)) }

/// A button's press feedback: the pressed state and a slight shrink that moves no neighbour.
pub fn press(e: El, t: &Tokens, fill: Color) -> El { touch(e, t, fill).press_scale(0.98) }

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind { Filled, Outlined, Quiet }

/// A 48 pt button. The outline uses `faint`, which holds 3:1 on every phone surface.
pub fn button(key: &str, label: &str, style: rune::TextStyle, kind: Kind, t: &Tokens, dark: bool) -> El {
    let (fill, ink) = match kind {
        Kind::Filled => (t.text, t.canvas),
        Kind::Outlined => (raised(t, dark), t.text),
        Kind::Quiet => (inset(t, dark), t.text),
    };
    let mut b = el().key(key.to_owned()).min_h(BUTTON).px(12.0).radius(BUTTON_RADIUS).center().fill(fill)
        .role("button").label(label.to_owned());
    if kind == Kind::Outlined { b = b.border(1.0, t.faint); }
    press(b, t, fill).child(text(label.to_owned()).font(style).color(ink).truncate())
}

/// How a card or the needs-you strip arrives and leaves: a short fade and a few points of travel.
pub fn arrive(e: El, reduced: bool) -> El {
    if reduced { e.transition(Transition::none()) } else { e.transition(Transition::opacity().combined(Transition::offset(0.0, 6.0))) }
}
