//! The phone's tokens, type and controls (docs/phone-design.md). Desktop never uses these.

use rune::{Color, El, TextStyle, Transition, el, text};

use crate::theme::Tokens;

pub const GUTTER: f32 = 16.0;
pub const CARD: f32 = crate::metrics::RADIUS_CARD;
pub const INSET: f32 = crate::metrics::RADIUS_SMALL;
pub const BUTTON: f32 = 44.0;
pub const BUTTON_RADIUS: f32 = crate::metrics::RADIUS_CONTROL;
pub const TARGET: f32 = 44.0;
pub const DOCK: f32 = SHEET;
/// The one text edge and the right margin.
pub const EDGE: f32 = 20.0;
pub const RIGHT: f32 = 20.0;
/// A row that has a mark starts its text here; the mark is centred at `LEAD`, its left side on the text edge.
pub const TEXT: f32 = 52.0;
pub const LEAD: f32 = 30.0;
/// The picker and menu sheets' top corners.
pub const SHEET: f32 = 10.0;
/// The margin of a panel that stands on the page: the needs-you card.
pub const PANEL_EDGE: f32 = 12.0;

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
/// A root page's title.
pub fn display() -> TextStyle { style(22.0, 700.0, 28.0).tracking(-0.2) }
/// The title of a sheet that asks something.
pub fn ask() -> TextStyle { style(19.0, 700.0, 25.0) }
/// A session's title in a list.
pub fn title(weight: f32) -> TextStyle { style(16.0, weight, 22.0) }
/// A tab's word under its icon.
pub fn tab() -> TextStyle { TextStyle::new(11.0, 500.0).lh(14.0) }
/// A pushed page's title.
pub fn bar() -> TextStyle { style(16.0, 700.0, 21.0) }
pub fn heading() -> TextStyle { style(17.0, 700.0, 23.0) }
pub fn body(weight: f32) -> TextStyle { style(16.0, weight, 24.0) }
pub fn list(weight: f32) -> TextStyle { style(15.0, weight, 21.0) }
pub fn meta(weight: f32) -> TextStyle { style(14.0, weight, 19.0) }
/// Section heads, times, and a bar's second line.
pub fn note(weight: f32) -> TextStyle { scaled(TextStyle::new(13.0, weight).lh(18.0).features("'tnum' 1")) }
/// Counts and figures.
pub fn time() -> TextStyle { scaled(TextStyle::new(13.0, 400.0).lh(19.0).mono()) }
pub fn mono() -> TextStyle { scaled(TextStyle::new(14.0, 400.0).lh(21.0).mono()) }
/// The smallest facts: a tag, a percentage.
pub fn small(weight: f32) -> TextStyle { scaled(TextStyle::new(12.0, weight).lh(16.0).mono()) }

/// `over` laid on `under` at `k`: the one place a shade is derived from two tokens. `Color` is linear, so the
/// mix is made on gamma-encoded values; a linear one turns a slight tint of white over dark into mid grey.
pub fn shade(under: Color, over: Color, k: f32) -> Color {
    let mix = |a: f32, b: f32| { let (a, b) = (a.powf(1.0 / 2.2), b.powf(1.0 / 2.2)); (a + (b - a) * k).powf(2.2) };
    Color { r: mix(under.r, over.r), g: mix(under.g, over.g), b: mix(under.b, over.b), a: under.a }
}

/// `surface.canvas`: the page ground, the tab bar and the wells inside a sheet or card.
pub fn page(t: &Tokens, _dark: bool) -> Color { t.canvas }
/// Sheets and the needs-you card: one step above the page.
pub fn raised(t: &Tokens) -> Color { t.composer_unfocused }
/// A recess inside a raised card (commands, arguments): the page shows through.
pub fn inset(t: &Tokens) -> Color { t.canvas }
/// A filled control that rests on the page: a selector, a disabled button.
pub fn recess(t: &Tokens) -> Color { t.panel }
pub fn pressed(t: &Tokens, fill: Color) -> Color { shade(fill, t.text, 0.10) }

/// The raised surface's look on any element: a soft shadow in light, a thin border in dark.
pub fn lift(e: El, t: &Tokens, dark: bool) -> El {
    let e = e.fill(t.raised);
    if dark { e.border(1.0, t.border) } else { e.shadow(2.0, 10.0, Color::BLACK.alpha(0.07)) }
}

pub fn card(t: &Tokens) -> El { rune::col().w_full().radius(CARD).fill(raised(t)).border(1.0, t.border) }

/// What a request wants to run, in a well.
pub fn well(t: &Tokens) -> El { rune::col().w_full().radius(INSET).fill(inset(t)).px(12.0).py(10.0) }

/// Every tappable phone element's pressed state, over the `fill` it rests on. Rune shows it on touch-down and
/// drops it when the finger turns into a scroll.
pub fn touch(e: El, t: &Tokens, fill: Color) -> El { e.press_fill(pressed(t, fill)) }

/// A button's press feedback: the pressed state and a slight shrink that moves no neighbour.
pub fn press(e: El, t: &Tokens, fill: Color) -> El { touch(e, t, fill).press_scale(0.98) }

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind { Filled, Outlined, Quiet }

/// A 44 pt button: filled, ghost (outlined) or key (quiet). `on` is the surface a ghost rests on.
pub fn button(key: &str, label: &str, kind: Kind, t: &Tokens, on: Color) -> El {
    let (fill, ink) = match kind {
        Kind::Filled => (t.contrast, t.on_contrast),
        Kind::Outlined => (on, t.text),
        Kind::Quiet => (t.row_selected, t.text),
    };
    let mut b = el().key(key.to_owned()).min_h(BUTTON).px(6.0).radius(BUTTON_RADIUS).center().fill(fill)
        .role("button").label(label.to_owned());
    match kind {
        Kind::Outlined => b = b.border(1.0, t.border_strong),
        Kind::Filled => b = b.border(1.0, t.contrast),
        Kind::Quiet => {}
    }
    press(b, t, fill).child(text(label.to_owned()).font(style(15.0, 500.0, 20.0)).color(ink).truncate())
}

/// A message box's square action: no background until pressing it would do something.
pub fn action(i: &'static rune::Icon, on: bool, t: &Tokens) -> El {
    act(crate::phone_parts::glyph(i, 24.0, if on { t.text } else { t.secondary }), on, t)
}

/// [`action`] with a drawn mark, for Stop.
pub fn act(mark: El, on: bool, t: &Tokens) -> El {
    let b = el().size(TARGET, TARGET).radius(BUTTON_RADIUS).center().role("button").press_scale(0.98).child(mark);
    if on { b.fill(t.live) } else { b }
}

/// How a card or the needs-you strip arrives and leaves: a short fade and a few points of travel.
pub fn arrive(e: El, reduced: bool) -> El {
    if reduced { e.transition(Transition::opacity()) } else { e.transition(Transition::opacity().combined(Transition::offset(0.0, 6.0))) }
}

