//! Nexus's design language (interface/theme.toml) as Rune colours and a rune-kit `Kit`.
//!
//! The kit is the neutral one with its surfaces, text and accent replaced by Nexus's tokens, so the
//! rune-kit components (buttons, the sidebar, text areas, Markdown) read as Nexus, not as a demo.

use std::sync::OnceLock;

use rune::Color;
use rune::color::hex;
use rune_kit::Kit;

#[derive(Clone, Copy)]
pub struct Tokens {
    pub canvas: Color,
    pub panel: Color,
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
}

fn c(s: &str) -> Color { hex(s).expect("theme colour") }

pub fn tokens(dark: bool) -> &'static Tokens {
    static DARK: OnceLock<Tokens> = OnceLock::new();
    static LIGHT: OnceLock<Tokens> = OnceLock::new();
    if dark {
        DARK.get_or_init(|| Tokens {
            canvas: c("#0B0B0B"), panel: c("#1e1e1e"), raised: c("#242424"), sidebar: c("#141414"),
            text: c("#ffffff"), secondary: c("#a4a9ae"), muted: c("#868c93"), faint: c("#6f757c"),
            border: c("#2a2a2a"), border_strong: c("#4a4a50"),
            accent: c("#e8a46e"), on_accent: c("#121314"), row_selected: c("#363636"), hover: c("#1e1e1e"),
            active: c("#242424"), selection: c("#2c2824"),
            success: c("#8fc46a"), warning: c("#e0af68"), error: c("#f27d8f"), info: c("#7aa7f0"),
            add_bg: c("#1c2a1a"), del_bg: c("#2e1b20"), violet: c("#a78bfa"),
        })
    } else {
        LIGHT.get_or_init(|| Tokens {
            canvas: c("#FCFCFC"), panel: c("#efefef"), raised: c("#ffffff"), sidebar: c("#f6f6f6"),
            text: c("#0D0D0D"), secondary: c("#4f555b"), muted: c("#5c636a"), faint: c("#7f868d"),
            border: c("#d4d5d2"), border_strong: c("#c2c3c0"),
            accent: c("#a84e16"), on_accent: c("#ffffff"), row_selected: c("#e8e8e5"), hover: c("#e9e9e6"),
            active: c("#ffffff"), selection: c("#e8d0b9"),
            success: c("#2f7a1f"), warning: c("#8a5d00"), error: c("#c0283f"), info: c("#2a5fc4"),
            add_bg: c("#e1f0dc"), del_bg: c("#f8e1e4"), violet: c("#6743ae"),
        })
    }
}

pub fn kit(dark: bool) -> &'static Kit {
    static KITS: [OnceLock<Kit>; 2] = [const { OnceLock::new() }; 2];
    KITS[dark as usize].get_or_init(|| {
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
        k
    })
}
