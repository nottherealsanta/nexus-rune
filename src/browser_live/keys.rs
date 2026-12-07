// Adapted from opencode-rune browser-pane (MIT License, Copyright (c) 2026 Anomaly).
use rune::{Key, KeyEvent, Mods};

pub fn modifiers(m: Mods) -> u8 {
    u8::from(m.shift) | (u8::from(m.ctrl) << 1) | (u8::from(m.alt) << 2) | (u8::from(m.cmd) << 3)
}

pub fn key(ev: &KeyEvent) -> Option<(Option<String>, Option<String>)> {
    if matches!(ev.key, Key::Command(c) if matches!(c.to_ascii_lowercase(), 'k' | 'l' | 't' | 'n' | 'w' | 'b' | ',' | '[' | ']' | '1'..='9'))
        || (ev.mods.ctrl && matches!(ev.key, Key::Tab))
        || (ev.mods.alt && matches!(ev.key, Key::Up | Key::Down)) { return None; }
    let named = match &ev.key {
        Key::Text(s) => return Some((Some(s.clone()), None)),
        Key::Command(c) => return Some((Some(c.to_string()), None)),
        Key::Function(n @ 1..=12) if !ev.mods.alt => return Some((None, Some(format!("F{n}")))),
        Key::Enter => "Enter", Key::Backspace => "Backspace", Key::Delete => "Delete",
        Key::Tab => "Tab", Key::Escape => "Escape", Key::Left => "ArrowLeft", Key::Right => "ArrowRight",
        Key::Up => "ArrowUp", Key::Down => "ArrowDown", Key::Home => "Home", Key::End => "End",
        Key::PageUp => "PageUp", Key::PageDown => "PageDown", _ => return None,
    };
    Some((None, Some(named.to_owned())))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn modifier_bits_match_engine() {
        assert_eq!(modifiers(Mods { shift: true, ctrl: true, alt: true, cmd: true, ..Default::default() }), 15);
        assert_eq!(modifiers(Mods::default()), 0);
    }
    #[test]
    fn named_and_text_keys_match_engine_names() {
        let event = |key| KeyEvent { key, mods: Mods::default() };
        assert_eq!(key(&event(Key::Left)), Some((None, Some("ArrowLeft".into()))));
        assert_eq!(key(&event(Key::Text("a".into()))), Some((Some("a".into()), None)));
        assert_eq!(key(&event(Key::Function(5))), Some((None, Some("F5".into()))));
    }
}
