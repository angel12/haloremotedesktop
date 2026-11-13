//! Keys to the bytes a terminal sends (xterm conventions).

use alacritty_terminal::term::TermMode;
use iced::keyboard::key::Named;
use iced::keyboard::{Key, Modifiers};

/// xterm's modifier parameter: 1 + Shift (1) + Alt (2) + Ctrl (4).
fn modifier_param(m: Modifiers) -> u8 {
    1 + u8::from(m.shift()) + 2 * u8::from(m.alt()) + 4 * u8::from(m.control())
}

/// A cursor or Home/End key: `ESC [ x`, `ESC O x` in application cursor mode, or
/// `ESC [ 1 ; m x` with modifiers.
fn cursor_key(letter: char, m: Modifiers, mode: TermMode) -> Vec<u8> {
    let param = modifier_param(m);
    if param > 1 {
        format!("\x1b[1;{param}{letter}").into_bytes()
    } else if mode.contains(TermMode::APP_CURSOR) {
        format!("\x1bO{letter}").into_bytes()
    } else {
        format!("\x1b[{letter}").into_bytes()
    }
}

/// A key like Delete or F5: `ESC [ n ~`, or `ESC [ n ; m ~` with modifiers.
fn tilde_key(n: u8, m: Modifiers) -> Vec<u8> {
    let param = modifier_param(m);
    if param > 1 {
        format!("\x1b[{n};{param}~").into_bytes()
    } else {
        format!("\x1b[{n}~").into_bytes()
    }
}

/// F1–F4: `ESC O x`, or `ESC [ 1 ; m x` with modifiers.
fn ss3_key(letter: char, m: Modifiers) -> Vec<u8> {
    let param = modifier_param(m);
    if param > 1 {
        format!("\x1b[1;{param}{letter}").into_bytes()
    } else {
        format!("\x1bO{letter}").into_bytes()
    }
}

/// The control character Ctrl+`c` sends, if any.
fn control(c: char) -> Option<u8> {
    match c.to_ascii_lowercase() {
        c @ 'a'..='z' => Some(c as u8 - b'a' + 1),
        '@' | ' ' | '2' => Some(0),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '-' | '7' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

/// The bytes for a key press, or `None` when the key sends nothing.
pub fn encode(key: &Key, m: Modifiers, text: Option<&str>, mode: TermMode) -> Option<Vec<u8>> {
    let alt_prefix = |mut bytes: Vec<u8>| {
        if m.alt() {
            bytes.insert(0, 0x1b);
        }
        bytes
    };
    match key {
        Key::Named(named) => {
            let bytes = match named {
                Named::Enter => alt_prefix(vec![b'\r']),
                Named::Backspace if m.control() => alt_prefix(vec![0x08]),
                Named::Backspace => alt_prefix(vec![0x7f]),
                Named::Tab if m.shift() => b"\x1b[Z".to_vec(),
                Named::Tab => alt_prefix(vec![b'\t']),
                Named::Escape => alt_prefix(vec![0x1b]),
                Named::Space if m.control() => vec![0],
                Named::Space => alt_prefix(vec![b' ']),
                Named::ArrowUp => cursor_key('A', m, mode),
                Named::ArrowDown => cursor_key('B', m, mode),
                Named::ArrowRight => cursor_key('C', m, mode),
                Named::ArrowLeft => cursor_key('D', m, mode),
                Named::Home => cursor_key('H', m, mode),
                Named::End => cursor_key('F', m, mode),
                Named::Insert => tilde_key(2, m),
                Named::Delete => tilde_key(3, m),
                Named::PageUp => tilde_key(5, m),
                Named::PageDown => tilde_key(6, m),
                Named::F1 => ss3_key('P', m),
                Named::F2 => ss3_key('Q', m),
                Named::F3 => ss3_key('R', m),
                Named::F4 => ss3_key('S', m),
                Named::F5 => tilde_key(15, m),
                Named::F6 => tilde_key(17, m),
                Named::F7 => tilde_key(18, m),
                Named::F8 => tilde_key(19, m),
                Named::F9 => tilde_key(20, m),
                Named::F10 => tilde_key(21, m),
                Named::F11 => tilde_key(23, m),
                Named::F12 => tilde_key(24, m),
                _ => return None,
            };
            Some(bytes)
        }
        Key::Character(c) if m.control() => {
            let mut chars = c.chars();
            let (Some(ch), None) = (chars.next(), chars.next()) else {
                return None;
            };
            control(ch).map(|b| alt_prefix(vec![b]))
        }
        _ => {
            let text = text.filter(|t| !t.is_empty() && !t.chars().any(char::is_control))?;
            Some(alt_prefix(text.as_bytes().to_vec()))
        }
    }
}

/// Pasted text: newlines become carriage returns, and bracketed paste mode wraps it
/// (with any end marker in the text removed, so a paste can't end the bracket early).
pub fn paste(text: &str, mode: TermMode) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
    if mode.contains(TermMode::BRACKETED_PASTE) {
        let inner = normalized.replace("\x1b[201~", "");
        format!("\x1b[200~{inner}\x1b[201~").into_bytes()
    } else {
        normalized.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: &str) -> Key {
        Key::Character(c.into())
    }

    #[test]
    fn plain_text_is_sent_as_typed() {
        let out = encode(&key("é"), Modifiers::empty(), Some("é"), TermMode::empty());
        assert_eq!(out, Some("é".as_bytes().to_vec()));
    }

    #[test]
    fn ctrl_letters_are_control_characters() {
        let out = encode(&key("c"), Modifiers::CTRL, Some("\u{3}"), TermMode::empty());
        assert_eq!(out, Some(vec![3]));
        let out = encode(&key("["), Modifiers::CTRL, None, TermMode::empty());
        assert_eq!(out, Some(vec![0x1b]));
    }

    #[test]
    fn alt_prefixes_escape() {
        let out = encode(&key("b"), Modifiers::ALT, Some("b"), TermMode::empty());
        assert_eq!(out, Some(b"\x1bb".to_vec()));
    }

    #[test]
    fn arrows_follow_application_cursor_mode_and_modifiers() {
        let up = Key::Named(Named::ArrowUp);
        assert_eq!(
            encode(&up, Modifiers::empty(), None, TermMode::empty()),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            encode(&up, Modifiers::empty(), None, TermMode::APP_CURSOR),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            encode(&up, Modifiers::CTRL, None, TermMode::APP_CURSOR),
            Some(b"\x1b[1;5A".to_vec())
        );
    }

    #[test]
    fn editing_and_function_keys() {
        let m = Modifiers::empty();
        let none = TermMode::empty();
        assert_eq!(
            encode(&Key::Named(Named::Backspace), m, None, none),
            Some(vec![0x7f])
        );
        assert_eq!(
            encode(&Key::Named(Named::Enter), m, Some("\r"), none),
            Some(vec![b'\r'])
        );
        assert_eq!(
            encode(&Key::Named(Named::Delete), m, None, none),
            Some(b"\x1b[3~".to_vec())
        );
        assert_eq!(
            encode(&Key::Named(Named::F1), m, None, none),
            Some(b"\x1bOP".to_vec())
        );
        assert_eq!(
            encode(&Key::Named(Named::F12), m, None, none),
            Some(b"\x1b[24~".to_vec())
        );
        assert_eq!(encode(&Key::Named(Named::Shift), m, None, none), None);
    }

    #[test]
    fn bracketed_paste_wraps_and_cannot_be_escaped() {
        assert_eq!(paste("a\nb", TermMode::empty()), b"a\rb".to_vec());
        assert_eq!(
            paste("x\x1b[201~y", TermMode::BRACKETED_PASTE),
            b"\x1b[200~xy\x1b[201~".to_vec()
        );
    }
}
