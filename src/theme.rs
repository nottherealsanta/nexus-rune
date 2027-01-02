//! Nexus's design language (`nexus-interface` theme.toml) as Rune colours and a rune-kit `Kit`.
//!
//! The kit is the neutral one with its surfaces, text and accent replaced by Nexus's tokens, so the
//! rune-kit components (buttons, the sidebar, text areas, Markdown) read as Nexus, not as a demo.

use std::sync::OnceLock;

use rune::color::hex;
use rune::{Color, TextStyle};
use rune_kit::{Kit, Markdown, MarkdownStyle, ScrollBarStyle, SwitchLook, TextAreaMetrics};

#[derive(Clone, Copy)]
pub struct Tokens {
    pub canvas: Color,
    pub panel: Color,
    pub settings_panel: Color,
    pub settings_card: Color,
    pub composer_unfocused: Color,
    pub raised: Color,
    pub sidebar: Color,
    pub text: Color,
    pub secondary: Color,
    pub muted: Color,
    pub faint: Color,
    pub border: Color,
    pub border_strong: Color,
    pub accent: Color,
    pub on_accent: Color,
    pub row_selected: Color,
    /// The selected project tile and session row in the left sidebar.
    pub sidebar_selected: Color,
    pub hover: Color,
    pub active: Color,
    pub selection: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub info: Color,
    pub add_bg: Color,
    pub del_bg: Color,
    pub violet: Color,
    /// Peak text: the selected session title and the current project's rail label.
    pub highlight: Color,
    /// NSH's `surface.band` (user messages) and `surface.phone_card` (the composer card), from nexus-nsh theme-void.toml.
    pub band: Color,
    pub card: Color,
    /// `scrollbar` (`nexus-interface` theme.toml): the timeline's quiet scroll bar and rail band.
    pub scrollbar: Color,
    /// Agent colour slots, in `nexus-interface` `theme.toml` order: amber, blue, violet, green, teal, rose, sky, gold.
    pub agents: [Color; 8],
    pub rail_collision: [Color; 6],
    /// `[controls]`: a card's one main button (almost white, never pure white) and its ink.
    pub contrast: Color,
    pub on_contrast: Color,
    /// `[controls]`: Send with text, Stop, and Mic while recording. They have no fill when idle.
    pub live: Color,
}

fn c(s: &str) -> Color { hex(s).expect("theme colour") }

thread_local! { static PHONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

/// The layout being drawn on this thread: the phone's dark theme has a black page. `ui::view` sets it on
/// every frame, so each component that asks for the tokens gets the right ones.
pub fn use_phone(on: bool) { PHONE.set(on); }

/// Which of the per-theme statics to use: light, dark, or the phone's dark.
fn slot(dark: bool) -> usize { if dark && PHONE.get() { 2 } else { dark as usize } }

pub fn tokens(dark: bool) -> &'static Tokens {
    static DARK: OnceLock<Tokens> = OnceLock::new();
    static LIGHT: OnceLock<Tokens> = OnceLock::new();
    static PHONE_DARK: OnceLock<Tokens> = OnceLock::new();
    match slot(dark) {
        2 => PHONE_DARK.get_or_init(phone_dark_tokens),
        1 => DARK.get_or_init(dark_tokens),
        _ => LIGHT.get_or_init(light_tokens),
    }
}

/// `[phone.dark]`: a black page and quieter steps above it.
fn phone_dark_tokens() -> Tokens {
    Tokens {
        canvas: c("#000000"), sidebar: c("#0c0c0c"), panel: c("#121212"), raised: c("#161616"),
        settings_panel: c("#0c0c0c"), settings_card: c("#161616"), composer_unfocused: c("#121212"),
        card: c("#121212"), band: c("#161616"), hover: c("#121212"), active: c("#161616"),
        row_selected: c("#1c1c1c"), sidebar_selected: c("#1c1c1c"),
        border: c("#232323"), border_strong: c("#414146"),
        ..dark_tokens()
    }
}

fn dark_tokens() -> Tokens {
    Tokens {
        canvas: c("#0B0B0B"), panel: c("#1e1e1e"), settings_panel: c("#141414"), settings_card: c("#1b1b1b"), composer_unfocused: c("#181818"), raised: c("#242424"), sidebar: c("#141414"),
        text: c("#ffffff"), secondary: c("#a4a9ae"), muted: c("#868c93"), faint: c("#6f757c"),
        border: c("#2a2a2a"), border_strong: c("#4a4a50"),
        accent: c("#e8a46e"), on_accent: c("#121314"), row_selected: c("#363636"), sidebar_selected: c("#222222"), hover: c("#181818"),
        active: c("#242424"), selection: c("#2c2824"),
        success: c("#8fc46a"), warning: c("#e0af68"), error: c("#f27d8f"), info: c("#7aa7f0"),
        add_bg: c("#1c2a1a"), del_bg: c("#2e1b20"), violet: c("#a78bfa"),
        highlight: c("#ffffff"), band: c("#242424"), card: c("#1c1c1c"), scrollbar: c("#3c3c3c"),
        agents: ["#d18a38", "#5c9cf5", "#a78bfa", "#86b97a", "#55b9a5", "#dc8295", "#69b7d5", "#c9a94a"].map(c),
        rail_collision: ["#526787", "#44776e", "#875567", "#806d39", "#715e94", "#56764e"].map(c),
        contrast: c("#f4f4f4"), on_contrast: c("#0B0B0B"), live: c("#3c3c3c"),
    }
}

fn light_tokens() -> Tokens {
    Tokens {
        canvas: c("#FCFCFC"), panel: c("#efefef"), settings_panel: c("#f5f5f3"), settings_card: c("#ffffff"), composer_unfocused: c("#f6f6f6"), raised: c("#ffffff"), sidebar: c("#f6f6f6"),
        text: c("#0D0D0D"), secondary: c("#4f555b"), muted: c("#5c636a"), faint: c("#7f868d"),
        border: c("#dcdcdc"), border_strong: c("#bdbdbd"),
        accent: c("#a84e16"), on_accent: c("#ffffff"), row_selected: c("#dadada"), sidebar_selected: c("#e6e6e6"), hover: c("#efefef"),
        active: c("#ffffff"), selection: c("#e8d0b9"),
        success: c("#2f7a1f"), warning: c("#8a5d00"), error: c("#c0283f"), info: c("#2a5fc4"),
        add_bg: c("#e1f0dc"), del_bg: c("#f8e1e4"), violet: c("#6743ae"),
        highlight: c("#111111"), band: c("#ffffff"), card: c("#ffffff"), scrollbar: c("#c4c4c4"),
        agents: ["#905200", "#2459ac", "#6743ae", "#396a30", "#126d5d", "#9a405a", "#23687f", "#735d0c"].map(c),
        rail_collision: ["#253f68", "#1e5149", "#623141", "#55451b", "#46346a", "#304d29"].map(c),
        contrast: c("#262626"), on_contrast: c("#FCFCFC"), live: c("#e6e6e6"),
    }
}

pub fn kit(dark: bool) -> &'static Kit {
    static KITS: [OnceLock<Kit>; 3] = [const { OnceLock::new() }; 3];
    KITS[slot(dark)].get_or_init(|| {
        let t = tokens(dark);
        let mut k = Kit::neutral(dark);
        let p = &mut k.c;
        p.page = t.canvas;
        p.bg_base = t.canvas;
        p.bg_deep = t.sidebar;
        p.layer_01 = t.panel;
        p.layer_02 = t.raised;
        p.surface_base = t.panel;
        p.surface_weak = t.sidebar;
        p.surface_raised = t.raised;
        p.surface_raised_base = t.raised;
        p.surface_float = t.raised;
        p.text_base = t.text;
        p.text_strong = t.text;
        p.text_muted = t.secondary;
        p.text_weak = t.muted;
        p.text_faint = t.faint;
        p.text_accent = t.accent;
        p.icon_accent = t.accent;
        p.border_weak = t.border;
        p.border_base = t.border;
        p.border_muted = t.border;
        p.border_strong = t.border_strong;
        p.border_focus = t.accent;
        p.hover = t.row_selected.alpha(0.6);
        p.pressed = t.row_selected;
        p.bg_accent = t.accent;
        k.ty.ui = TextStyle::new(14.0, 400.0).lh(20.0);
        k.ty.ui_medium = TextStyle::new(14.0, 500.0).lh(20.0);
        k.radius.sm = crate::metrics::RADIUS_SMALL;
        k.radius.md = crate::metrics::RADIUS_CONTROL;
        k.radius.lg = crate::metrics::RADIUS_CARD;
        k.radius.xl = crate::metrics::RADIUS_MESSAGE;
        // Anchored overlays (the group menu, pickers) move and recolour on this spring: ~190 ms, no
        // bounce, so context menus settle rather than overshoot. The kit applies it with `token_motion`,
        // which does not reach a Dialog's presence fade (see plans/64-rune-client.md).
        k.motion.overlay = rune::Spring::new(0.19, 0.0);
        k
    })
}

/// The timeline's scroll bar look, for rune-kit scroll views elsewhere: a 6 pt fully rounded thumb
/// that widens to 10 pt under the pointer, with a faint track that only appears on hover.
pub fn scroll_style(t: &Tokens) -> ScrollBarStyle {
    ScrollBarStyle::from_kit(kit(true))
        .width(6.0)
        .hover_width(10.0)
        .thumb(t.scrollbar)
        .thumb_hover(t.scrollbar.mix(t.muted, 0.28))
        .thumb_press(t.scrollbar.mix(t.muted, 0.55))
        .track_hover(t.scrollbar.alpha(0.24))
}

/// The kit with NSH's composer text (16 on a 24 line), for the composer's text area.
pub fn composer_kit(dark: bool) -> &'static Kit {
    static KITS: [OnceLock<Kit>; 3] = [const { OnceLock::new() }; 3];
    KITS[slot(dark)].get_or_init(|| {
        let mut k = kit(dark).clone();
        let style = TextStyle::new(16.0, 400.0).lh(24.0);
        k.ty.ui = style;
        // TextArea defaults to 13/1.35 (17.5) regardless of `ty.ui`; set its metrics explicitly so
        // wrapped and new-line text keeps NSH's 24 px line pitch.
        // The desktop composer sets the text inset around the field, not inside it.
        k.metrics.text_area = Some(TextAreaMetrics { style, padding: 0.0 });
        k
    })
}

/// The kit's rounded, bordered input fields (Settings search and inline text/select fields) match the
/// main window's "Search sessions" field: panel fill, hairline border and accent focus ring.
pub fn settings_kit(dark: bool) -> &'static Kit {
    static KITS: [OnceLock<Kit>; 3] = [const { OnceLock::new() }; 3];
    KITS[slot(dark)].get_or_init(|| {
        let t = tokens(dark);
        let mut k = kit(dark).clone();
        k.c.bg_base = t.panel;
        k.c.hover = t.raised;
        let mut switch_look = SwitchLook::flat(&k);
        switch_look.track_border = 1.0;
        switch_look.track_border_on = t.text;
        switch_look.track_border_off = t.border_strong;
        k.metrics.switch_look = Some(switch_look);
        let edge = rune::Shadow { spread: 1.0, color: t.border_strong.alpha(0.55), ..Default::default() };
        k.elevation = k.elevation.with_input(vec![edge]);
        k
    })
}

/// Settings' free-text document editors: monospace, 16-point inner padding, on the settings field look.
pub fn settings_editor_kit(dark: bool) -> &'static Kit {
    static KITS: [OnceLock<Kit>; 3] = [const { OnceLock::new() }; 3];
    KITS[slot(dark)].get_or_init(|| {
        let mut k = settings_kit(dark).clone();
        k.metrics.text_area = Some(TextAreaMetrics {
            style: TextStyle::new(13.0, 400.0).lh(20.0).mono(),
            padding: 16.0,
        });
        k
    })
}

pub(crate) fn prose_heading(level: u8) -> TextStyle {
    let size = match level { 1 => 20.0, 2 => 18.0, 3 => 17.0, _ => 16.0 };
    TextStyle::new(size, 500.0).lh(if level == 1 { 28.0 } else { 24.0 })
}
/// Assistant prose as NSH sets it: 16 on 24, headings 20/18/17/16 medium, code 14 on 22 in mono.
pub fn prose(dark: bool) -> &'static MarkdownStyle {
    static STYLES: [OnceLock<MarkdownStyle>; 3] = [const { OnceLock::new() }; 3];
    STYLES[slot(dark)].get_or_init(|| {
        let t = tokens(dark);
        MarkdownStyle::from_kit(kit(dark))
            .text(t.text)
            .muted(t.secondary)
            .link(t.accent)
            .body_font(TextStyle::new(16.0, 400.0).lh(24.0))
            .heading_font(1, prose_heading(1))
            .heading_font(2, prose_heading(2))
            .heading_font(3, prose_heading(3))
            .heading_font(4, prose_heading(4))
            .strong_weight(500.0)
            .code_block_font(TextStyle::new(14.0, 400.0).lh(22.0).mono())
            .code_block(t.panel, t.panel)
            .inline_code_bg(t.panel)
            .linked_code_chip(t.panel, 0.0, 0.0)
            .rule(t.border)
    })
}

/// Mermaid diagrams sit directly on the timeline: the kit draws each on a bordered card, so the card's
/// outline is removed (the fill and the diagram's own chart axes are unchanged). A header row above each
/// names it and carries `Full screen`, which opens it in a zoomable dialog (`diagram_view`).
pub fn flat_diagrams(md: Markdown, dark: bool) -> Markdown {
    let t = tokens(dark);
    md.diagram_frame(move |card, d| {
        let source = d.source.to_owned();
        let card = card.border(0.0, rune::Color::TRANSPARENT);
        let mut head = rune::row().w_full().h(24.0).gap(6.0).center_y()
            .child(rune::text("mermaid").font(crate::ui::META).color(t.muted).grow(1.0));
        let copy = source.clone();
        head = head.child(rune::el().key("diagram-copy-source").h(24.0).px(6.0).gap(4.0).center_y().radius(3.0).hover_fill(t.hover)
            .role("button").label("Copy source")
            .child(rune::icon(&crate::icons::COPY, 12.0).color(t.muted))
            .child(rune::text("Copy source").font(crate::ui::META).color(t.secondary))
            .on_press(move |_: &mut crate::app::State, tx: &mut rune::Tx| tx.copy(copy.clone())));
        if !d.open {
            head = head.child(rune::el().key("diagram-full-screen").h(24.0).px(6.0).gap(4.0).center_y().radius(3.0).hover_fill(t.hover)
                .role("button").label("Full screen")
                .child(rune::icon(&crate::icons::MAXIMIZE, 12.0).color(t.muted))
                .child(rune::text("Full screen").font(crate::ui::META).color(t.secondary))
                .on_press(move |s: &mut crate::app::State| crate::diagram_view::open(s, &source, dark)));
        }
        rune::col().key(format!("diagram-{}", d.index)).w_full().my(4.0).gap(2.0).child(head).child(card)
    })
    .diagram_frame_key(("flat-diagram", dark))
    .input_transform(crate::mermaid_fence::transform())
}

/// Rail collision colours, in assignment order.
pub const RAIL_COLLISION_SLOTS: [usize; 6] = [0, 1, 2, 3, 4, 5];

/// A rail collision colour by slot, cycling past the palette.
pub fn rail_color(t: &Tokens, slot: usize, running: bool) -> Color {
    let slot = slot % RAIL_COLLISION_SLOTS.len();
    if running { t.agents[[1, 4, 5, 7, 2, 3][slot]] } else { t.rail_collision[slot] }
}

/// NSH's agent colour: a pinned slot, else a hash of the name over the slots no pin takes.
pub fn agent_color(t: &Tokens, name: &str) -> Color {
    const SLOTS: [&str; 8] = ["amber", "blue", "violet", "green", "teal", "rose", "sky", "gold"];
    const PINS: [(&str, &str); 5] = [("orchestrate", "amber"), ("build", "blue"), ("quick", "green"), ("scout", "teal"), ("fork", "sky")];
    let key = name.to_lowercase();
    // The Manager is never one of the hashed agents: its composer label is always the violet slot.
    if key == "manager" { return t.agents[2]; }
    let slot = PINS.iter().find(|(n, _)| *n == key).map(|(_, s)| *s).unwrap_or_else(|| {
        let mut hash: u32 = 0x811c9dc5;
        for b in key.bytes() { hash = (hash ^ b as u32).wrapping_mul(0x01000193); }
        let start = hash as usize % SLOTS.len();
        (0..SLOTS.len()).map(|i| SLOTS[(start + i) % SLOTS.len()]).find(|s| !PINS.iter().any(|(_, p)| p == s)).unwrap_or("blue")
    });
    t.agents[SLOTS.iter().position(|s| *s == slot).unwrap_or(1)]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The values here are the shared file's: a colour changes in `nexus-interface` first.
    #[test]
    fn the_tokens_are_the_shared_theme() {
        let doc: toml::Value = nexus_interface::THEME.parse().unwrap();
        let at = |path: &str| c(path.split('.').fold(&doc, |v, k| &v[k]).as_str().unwrap());
        for (dark, mode) in [(true, "dark"), (false, "light")] {
            let t = tokens(dark);
            for (name, have) in [
                ("surface.canvas", t.canvas), ("surface.panel", t.panel), ("surface.raised", t.raised), ("surface.sidebar", t.sidebar),
                ("surface.composer_unfocused", t.composer_unfocused),
                ("text.primary", t.text), ("text.secondary", t.secondary), ("text.muted", t.muted), ("text.faint", t.faint), ("text.highlight", t.highlight),
                ("border.default", t.border), ("border.strong", t.border_strong), ("border.focus", t.accent),
                ("interactive.row_selected", t.row_selected), ("interactive.sidebar_selected", t.sidebar_selected), ("interactive.hover", t.hover),
                ("interactive.active", t.active), ("interactive.selection", t.selection), ("interactive.accent", t.accent),
                ("interactive.on_accent", t.on_accent), ("interactive.multi", t.violet), ("interactive.scrollbar", t.scrollbar),
                ("status.success", t.success), ("status.warning", t.warning), ("status.error", t.error), ("status.info", t.info),
                ("diff.add_bg", t.add_bg), ("diff.del_bg", t.del_bg),
            ] { assert!(have == at(&format!("{mode}.{name}")), "{mode}.{name}"); }
            for (name, have) in [("contrast", t.contrast), ("on_contrast", t.on_contrast), ("live", t.live)] {
                assert!(have == at(&format!("controls.{mode}.{name}")), "controls.{mode}.{name}");
            }
        }
        use_phone(true);
        let t = tokens(true);
        use_phone(false);
        for (name, have) in [("canvas", t.canvas), ("sidebar", t.sidebar), ("panel", t.panel), ("raised", t.raised),
            ("row_selected", t.row_selected), ("border", t.border), ("border_strong", t.border_strong)] {
            assert!(have == at(&format!("phone.dark.{name}")), "phone.dark.{name}");
        }
        use crate::metrics as m;
        for (name, have) in [("small", m::RADIUS_SMALL), ("button", m::RADIUS_CONTROL), ("card", m::RADIUS_CARD),
            ("message", m::RADIUS_MESSAGE), ("sheet", crate::phone_style::SHEET)] {
            assert_eq!(doc["shape"][name].as_integer(), Some(have as i64), "shape.{name}");
        }
    }
}
