//! Ghostty (`nexus-vt`) adapters for Rune: theme palette, snapshot → spans, key and mouse mapping.

use nexus_vt::{
    CellFlags, GhosttyKey, KeyAction, KeyInput, MouseBtn, MouseInput, MouseKind, Rgb,
    TerminalSnapshot, TerminalTheme, UnderlineKind,
};
use rune::color::hex;
use rune::{Color, Drag, Key, KeyEvent, Phase, PointerButton, Span, WheelEvent};

use super::Line;
use crate::theme::Tokens;

fn rgb(c: Color) -> Rgb {
    let h = c.hex();
    Rgb::new(
        u8::from_str_radix(&h[1..3], 16).unwrap_or(0),
        u8::from_str_radix(&h[3..5], 16).unwrap_or(0),
        u8::from_str_radix(&h[5..7], 16).unwrap_or(0),
    )
}

pub(crate) fn color(c: Rgb) -> Color {
    hex(&format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)).expect("valid rgb hex")
}

/// Nexus's `TerminalTheme` from `nexus-rune/src/theme.rs` tokens (`nexus-interface` `theme.toml`).
pub fn theme(t: &Tokens, dark: bool) -> TerminalTheme {
    TerminalTheme {
        dark,
        fg: rgb(t.text),
        bg: rgb(t.canvas),
        cursor: rgb(t.text),
        selection_alpha: if dark { 0.25 } else { 0.20 },
        ansi_base: [
            t.canvas,
            t.error,
            t.success,
            t.warning,
            t.info,
            t.violet,
            t.agents[4],
            t.secondary,
            t.muted,
            t.error,
            t.success,
            t.warning,
            t.info,
            t.violet,
            t.agents[6],
            t.text,
        ]
        .map(rgb),
    }
}

#[derive(Clone, PartialEq)]
struct RunStyle {
    fg: Option<Color>,
    bg: Option<Color>,
    bold: bool,
    italic: bool,
    underline: Option<Color>,
}

/// Translate a `TerminalSnapshot` to the existing Rune text-and-spans renderer.
/// `text` and `canvas` are the default colours that the cursor block swaps.
pub fn lines(
    snap: &TerminalSnapshot,
    text: Color,
    canvas: Color,
    cursor: bool,
    sel_color: Option<Color>,
) -> Vec<Line> {
    let show_cursor =
        cursor && snap.cursor.visible && snap.cursor.in_viewport && snap.scrollbar.at_bottom;
    let mut out = Vec::with_capacity(snap.screen_rows.len());
    for (y, row) in snap.screen_rows.iter().enumerate() {
        let mut line = Line {
            text: String::new(),
            spans: Vec::new(),
        };
        let mut run: Option<(usize, RunStyle)> = None;
        let flush = |line: &mut Line, run: &mut Option<(usize, RunStyle)>| {
            if let Some((start, st)) = run.take() {
                let end = line.text.len();
                if end > start
                    && (st.fg.is_some()
                        || st.bg.is_some()
                        || st.bold
                        || st.italic
                        || st.underline.is_some())
                {
                    let mut span = Span::new(start, end);
                    span.color = st.fg;
                    span.bg = st.bg;
                    if st.bold {
                        span = span.bold();
                    }
                    if st.italic {
                        span = span.italic();
                    }
                    span.underline = st.underline;
                    line.spans.push(span);
                }
            }
        };
        for (x, cell) in row.cells.iter().enumerate() {
            if cell.flags.contains(CellFlags::WIDE_SPACER_TAIL) {
                continue;
            }
            let mut fg = color(cell.fg);
            let mut bg = cell.bg.map(color);
            if show_cursor && snap.cursor.row as usize == y && snap.cursor.col as usize == x {
                fg = canvas;
                bg = Some(text);
            }
            if cell.selected
                && let Some(sel_bg) = sel_color
            {
                bg = Some(sel_bg);
            }
            let underline = (cell.underline != UnderlineKind::None)
                .then(|| cell.underline_color.map(color).unwrap_or(fg));
            let style = RunStyle {
                fg: (fg != text).then_some(fg),
                bg,
                bold: cell.flags.contains(CellFlags::BOLD),
                italic: cell.flags.contains(CellFlags::ITALIC),
                underline,
            };
            if run.as_ref().is_none_or(|(_, s)| *s != style) {
                flush(&mut line, &mut run);
                run = Some((line.text.len(), style));
            }
            if cell.grapheme.is_empty() {
                line.text.push(' ');
            } else {
                line.text.push_str(cell.grapheme.as_str());
            }
        }
        flush(&mut line, &mut run);
        let keep = line.spans.last().map_or(0, |s| s.end as usize);
        let trimmed = line.text.trim_end_matches(' ').len().max(keep);
        line.text.truncate(trimmed);
        out.push(line);
    }
    out
}

fn ghostty_key_for_char(c: char) -> (GhosttyKey, Option<u32>) {
    let lower = c.to_ascii_lowercase();
    let key = match lower {
        'a' => GhosttyKey::A,
        'b' => GhosttyKey::B,
        'c' => GhosttyKey::C,
        'd' => GhosttyKey::D,
        'e' => GhosttyKey::E,
        'f' => GhosttyKey::F,
        'g' => GhosttyKey::G,
        'h' => GhosttyKey::H,
        'i' => GhosttyKey::I,
        'j' => GhosttyKey::J,
        'k' => GhosttyKey::K,
        'l' => GhosttyKey::L,
        'm' => GhosttyKey::M,
        'n' => GhosttyKey::N,
        'o' => GhosttyKey::O,
        'p' => GhosttyKey::P,
        'q' => GhosttyKey::Q,
        'r' => GhosttyKey::R,
        's' => GhosttyKey::S,
        't' => GhosttyKey::T,
        'u' => GhosttyKey::U,
        'v' => GhosttyKey::V,
        'w' => GhosttyKey::W,
        'x' => GhosttyKey::X,
        'y' => GhosttyKey::Y,
        'z' => GhosttyKey::Z,
        '0' | ')' => GhosttyKey::Digit0,
        '1' | '!' => GhosttyKey::Digit1,
        '2' | '@' => GhosttyKey::Digit2,
        '3' | '#' => GhosttyKey::Digit3,
        '4' | '$' => GhosttyKey::Digit4,
        '5' | '%' => GhosttyKey::Digit5,
        '6' | '^' => GhosttyKey::Digit6,
        '7' | '&' => GhosttyKey::Digit7,
        '8' | '*' => GhosttyKey::Digit8,
        '9' | '(' => GhosttyKey::Digit9,
        ' ' => GhosttyKey::Space,
        '`' | '~' => GhosttyKey::Backquote,
        '-' | '_' => GhosttyKey::Minus,
        '=' | '+' => GhosttyKey::Equal,
        '[' | '{' => GhosttyKey::BracketLeft,
        ']' | '}' => GhosttyKey::BracketRight,
        '\\' | '|' => GhosttyKey::Backslash,
        ';' | ':' => GhosttyKey::Semicolon,
        '\'' | '"' => GhosttyKey::Quote,
        ',' | '<' => GhosttyKey::Comma,
        '.' | '>' => GhosttyKey::Period,
        '/' | '?' => GhosttyKey::Slash,
        _ => GhosttyKey::Unidentified,
    };
    let unshifted = match c {
        'A'..='Z' => Some(lower as u32),
        '!' => Some('1' as u32),
        '@' => Some('2' as u32),
        '#' => Some('3' as u32),
        '$' => Some('4' as u32),
        '%' => Some('5' as u32),
        '^' => Some('6' as u32),
        '&' => Some('7' as u32),
        '*' => Some('8' as u32),
        '(' => Some('9' as u32),
        ')' => Some('0' as u32),
        '_' => Some('-' as u32),
        '+' => Some('=' as u32),
        '{' => Some('[' as u32),
        '}' => Some(']' as u32),
        '|' => Some('\\' as u32),
        ':' => Some(';' as u32),
        '"' => Some('\'' as u32),
        '<' => Some(',' as u32),
        '>' => Some('.' as u32),
        '?' => Some('/' as u32),
        '~' => Some('`' as u32),
        _ => Some(c as u32),
    };
    (key, unshifted)
}

/// Convert a Rune `KeyEvent` to `nexus_vt::KeyInput`; `None` for chords the app keeps (⌘ alone, bare modifiers).
pub fn key_input(ev: &KeyEvent) -> Option<KeyInput> {
    let m = ev.mods;
    // Off macOS ⌘ is Ctrl; macOS ⌘ alone stays with the app.
    if m.cmd && !m.ctrl {
        return None;
    }
    let mut input = KeyInput {
        key: GhosttyKey::Unidentified,
        action: KeyAction::Press,
        shift: m.shift,
        ctrl: m.ctrl,
        alt: m.alt,
        cmd: false,
        text: None,
        unshifted_codepoint: None,
    };
    match &ev.key {
        Key::Text(t) => {
            let mut chars = t.chars();
            let first = chars.next();
            if let Some(c) = first
                && chars.next().is_none()
            {
                let (gk, unshifted) = ghostty_key_for_char(c);
                input.key = gk;
                input.unshifted_codepoint = unshifted;
            }
            if !m.ctrl && !m.alt {
                input.text = Some(t.clone());
            } else if m.alt && !m.ctrl && !t.is_ascii() {
                // Non-ASCII Alt text (e.g. macOS Option-composed "å") passes through as text, not Meta+key.
                input.alt = false;
                input.text = Some(t.clone());
            }
        }
        Key::Command(c) => {
            if !m.ctrl {
                return None;
            }
            let (gk, unshifted) = ghostty_key_for_char(*c);
            input.key = gk;
            input.unshifted_codepoint = unshifted;
        }
        Key::Enter => {
            input.key = GhosttyKey::Enter;
            input.unshifted_codepoint = Some('\r' as u32);
        }
        Key::Escape => {
            input.key = GhosttyKey::Escape;
            input.unshifted_codepoint = Some(0x1b);
        }
        Key::Backspace => {
            input.key = GhosttyKey::Backspace;
            input.unshifted_codepoint = Some(0x08);
        }
        Key::Tab => {
            input.key = GhosttyKey::Tab;
            input.unshifted_codepoint = Some('\t' as u32);
        }
        Key::Up => input.key = GhosttyKey::ArrowUp,
        Key::Down => input.key = GhosttyKey::ArrowDown,
        Key::Right => input.key = GhosttyKey::ArrowRight,
        Key::Left => input.key = GhosttyKey::ArrowLeft,
        Key::Home => input.key = GhosttyKey::Home,
        Key::End => input.key = GhosttyKey::End,
        Key::Delete => input.key = GhosttyKey::Delete,
        Key::Insert => input.key = GhosttyKey::Insert,
        Key::PageUp => input.key = GhosttyKey::PageUp,
        Key::PageDown => input.key = GhosttyKey::PageDown,
        Key::Function(n) => {
            input.key = match n {
                1 => GhosttyKey::F1,
                2 => GhosttyKey::F2,
                3 => GhosttyKey::F3,
                4 => GhosttyKey::F4,
                5 => GhosttyKey::F5,
                6 => GhosttyKey::F6,
                7 => GhosttyKey::F7,
                8 => GhosttyKey::F8,
                9 => GhosttyKey::F9,
                10 => GhosttyKey::F10,
                11 => GhosttyKey::F11,
                12 => GhosttyKey::F12,
                _ => return None,
            };
        }
        _ => return None,
    }
    Some(input)
}

pub fn mouse_button(btn: PointerButton) -> MouseBtn {
    match btn {
        PointerButton::Middle => MouseBtn::Middle,
        PointerButton::Secondary => MouseBtn::Right,
        _ => MouseBtn::Left,
    }
}

pub fn mouse_input(d: &Drag, button: PointerButton, pad: (f32, f32)) -> MouseInput {
    let m = d.press_mods();
    let kind = match d.phase {
        Phase::Down => MouseKind::Press,
        Phase::Move => MouseKind::Move,
        Phase::Up => MouseKind::Release,
    };
    mouse_input_at(kind, mouse_button(button), d.x, d.y, m, pad)
}

pub fn mouse_input_at(
    kind: MouseKind,
    button: MouseBtn,
    x: f32,
    y: f32,
    m: rune::Mods,
    pad: (f32, f32),
) -> MouseInput {
    MouseInput {
        kind,
        button,
        x_px: (x - pad.0).max(0.0),
        y_px: (y - pad.1).max(0.0),
        shift: m.shift,
        ctrl: m.ctrl,
        alt: m.alt,
        cmd: m.cmd && !m.ctrl,
    }
}

pub fn wheel_input(e: &WheelEvent, up: bool, pad: (f32, f32)) -> MouseInput {
    wheel_input_at(e.x, e.y, up, pad)
}

pub fn wheel_input_at(x: f32, y: f32, up: bool, pad: (f32, f32)) -> MouseInput {
    MouseInput {
        kind: MouseKind::Press,
        button: if up {
            MouseBtn::WheelUp
        } else {
            MouseBtn::WheelDown
        },
        x_px: (x - pad.0).max(0.0),
        y_px: (y - pad.1).max(0.0),
        shift: false,
        ctrl: false,
        alt: false,
        cmd: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexus_vt::VtCore;
    use std::time::Instant;

    #[test]
    fn snapshot_renders_nexus_colours_and_wide_cells() {
        for dark in [false, true] {
            let tokens = crate::theme::tokens(dark);
            let mut vt = VtCore::new(20, 3, 5000, theme(tokens, dark)).unwrap();
            vt.feed("hello \x1b[31mred\x1b[0m 界".as_bytes());
            let rows = lines(&vt.snapshot(), tokens.text, tokens.canvas, false, None);
            assert_eq!(rows[0].text, "hello red 界");
            assert!(
                rows[0]
                    .spans
                    .iter()
                    .any(|span| span.color == Some(tokens.error))
            );
        }
    }

    #[test]
    fn pty_writes_for_device_queries_are_drained_through_screen() {
        let mut s = super::super::Screen::new(24, 80);
        s.apply(&serde_json::json!({
            "version": 1, "seq": 1, "type": "output",
            "data": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"\x1b[6n")
        })).unwrap();
        assert_eq!(s.take_pty_writes(), b"\x1b[1;1R");
        assert!(s.take_pty_writes().is_empty());
    }

    #[test]
    fn captured_alt_screen_streams_render_and_restore() {
        let mut s = super::super::Screen::new(24, 80);
        s.apply(&serde_json::json!({
            "version": 1, "seq": 1, "type": "output",
            "data": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"shell prompt$ ")
        })).unwrap();
        // Typical vim/less alt-screen enter, draw, and exit sequences.
        let alt = b"\x1b[?1049h\x1b[2J\x1b[Hhello_vim\x1b[24;1H:q!\x1b[?1049l";
        s.apply(&serde_json::json!({
            "version": 1, "seq": 2, "type": "output",
            "data": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, alt)
        })).unwrap();
        assert!(!s.snapshot().alt_screen);
        assert_eq!(super::super::plain(&s), "shell prompt$");
        assert!(s.snapshot().cursor.visible);
    }

    #[test]
    #[ignore = "bulk throughput benchmark; run with --ignored --nocapture"]
    fn bench_bulk_feed_50mb() {
        let mut chunk = Vec::with_capacity(64 * 1024);
        while chunk.len() < 64 * 1024 {
            chunk.extend_from_slice(b"\x1b[32myes\x1b[0m \x1b[38;2;120;180;240moutput\x1b[0m line 1234567890\r\n");
        }
        let target = 50 * 1024 * 1024;
        let mut vt = VtCore::new(120, 40, 5000, theme(crate::theme::tokens(true), true)).unwrap();
        let t0 = Instant::now();
        let mut fed = 0usize;
        while fed < target {
            vt.feed(&chunk);
            fed += chunk.len();
        }
        let dt = t0.elapsed();
        let mb_s = (fed as f64 / (1024.0 * 1024.0)) / dt.as_secs_f64();
        eprintln!("VtCore 50MB mixed SGR feed: {:.3}s ({:.1} MB/s)", dt.as_secs_f64(), mb_s);
        assert!(fed >= target);
    }
}
