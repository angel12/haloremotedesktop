//! Keyboard and pointer input for RFB: USB HID usages → X11 keysyms, text →
//! keysyms, mouse buttons → button masks, scroll deltas → wheel clicks.

pub const XK_RETURN: u32 = 0xff0d;
pub const XK_TAB: u32 = 0xff09;
pub const XK_BACKSPACE: u32 = 0xff08;
pub const XK_ESCAPE: u32 = 0xff1b;
pub const XK_DELETE: u32 = 0xffff;
pub const XK_SHIFT_L: u32 = 0xffe1;

/// The X11 keysym for a USB HID keyboard usage (page 7). Accepts a bare usage
/// (`0x04` for A) or one with the page in the high half (`0x0007_0004`).
pub fn usage_to_keysym(usage: u32) -> Option<u32> {
    let page = usage >> 16;
    if page != 0 && page != 7 {
        return None;
    }
    let u = usage & 0xffff;
    let sym = match u {
        0x04..=0x1d => u32::from(b'a') + (u - 0x04),
        0x1e..=0x26 => u32::from(b'1') + (u - 0x1e),
        0x27 => u32::from(b'0'),
        0x28 => XK_RETURN,
        0x29 => XK_ESCAPE,
        0x2a => XK_BACKSPACE,
        0x2b => XK_TAB,
        0x2c => 0x20, // space
        0x2d => u32::from(b'-'),
        0x2e => u32::from(b'='),
        0x2f => u32::from(b'['),
        0x30 => u32::from(b']'),
        0x31 => u32::from(b'\\'),
        0x32 => u32::from(b'#'), // non-US #
        0x33 => u32::from(b';'),
        0x34 => u32::from(b'\''),
        0x35 => u32::from(b'`'),
        0x36 => u32::from(b','),
        0x37 => u32::from(b'.'),
        0x38 => u32::from(b'/'),
        0x39 => 0xffe5,                     // Caps_Lock
        0x3a..=0x45 => 0xffbe + (u - 0x3a), // F1–F12
        0x46 => 0xff61,                     // Print
        0x47 => 0xff14,                     // Scroll_Lock
        0x48 => 0xff13,                     // Pause
        0x49 => 0xff63,                     // Insert
        0x4a => 0xff50,                     // Home
        0x4b => 0xff55,                     // Page_Up
        0x4c => XK_DELETE,
        0x4d => 0xff57,                     // End
        0x4e => 0xff56,                     // Page_Down
        0x4f => 0xff53,                     // Right
        0x50 => 0xff51,                     // Left
        0x51 => 0xff54,                     // Down
        0x52 => 0xff52,                     // Up
        0x53 => 0xff7f,                     // Num_Lock
        0x54 => 0xffaf,                     // KP_Divide
        0x55 => 0xffaa,                     // KP_Multiply
        0x56 => 0xffad,                     // KP_Subtract
        0x57 => 0xffab,                     // KP_Add
        0x58 => 0xff8d,                     // KP_Enter
        0x59..=0x61 => 0xffb1 + (u - 0x59), // KP_1–KP_9
        0x62 => 0xffb0,                     // KP_0
        0x63 => 0xffae,                     // KP_Decimal
        0x64 => u32::from(b'<'),            // non-US backslash
        0x65 => 0xff67,                     // Menu
        0x67 => 0xffbd,                     // KP_Equal
        0x68..=0x73 => 0xffca + (u - 0x68), // F13–F24
        0xe0 => 0xffe3,                     // Control_L
        0xe1 => 0xffe1,                     // Shift_L
        0xe2 => 0xffe9,                     // Alt_L (⌥)
        0xe3 => 0xffeb,                     // Super_L (⌘ / Windows)
        0xe4 => 0xffe4,                     // Control_R
        0xe5 => 0xffe2,                     // Shift_R
        0xe6 => 0xffea,                     // Alt_R
        0xe7 => 0xffec,                     // Super_R
        _ => return None,
    };
    Some(sym)
}

/// The keysym that types `c`: Latin-1 directly, other Unicode as
/// `0x0100_0000 | code point`. The control characters with a key of their
/// own (Backspace, Tab, Return, Escape, Delete) map to it, as X11 does;
/// other control characters have no key and give `None`.
pub fn char_to_keysym(c: char) -> Option<u32> {
    let cp = u32::from(c);
    let sym = match c {
        '\n' | '\r' => XK_RETURN,
        '\t' => XK_TAB,
        '\u{8}' => XK_BACKSPACE,
        '\u{1b}' => XK_ESCAPE,
        '\u{7f}' => XK_DELETE,
        _ if cp < 0x20 || (0x80..0xa0).contains(&cp) => return None,
        _ if cp <= 0xff => cp,
        _ => 0x0100_0000 | cp,
    };
    Some(sym)
}

/// Whether typing `c` on a US keyboard takes Shift: capitals and the
/// shifted symbols. Servers that turn keysyms back into key presses (Apple's
/// among them) type the unshifted key without it.
pub fn needs_shift(c: char) -> bool {
    c.is_ascii_uppercase() || "~!@#$%^&*()_+{}|:\"<>?".contains(c)
}

/// The key events that type `text` from a software keyboard: each character
/// pressed and released, inside a Shift press when it needs one. Control
/// characters with no key are skipped.
pub fn text_keys(text: &str) -> Vec<(bool, u32)> {
    let mut keys = Vec::with_capacity(text.len() * 2);
    for c in text.replace("\r\n", "\n").chars() {
        let Some(sym) = char_to_keysym(c) else {
            continue;
        };
        let shift = needs_shift(c);
        if shift {
            keys.push((true, XK_SHIFT_L));
        }
        keys.push((true, sym));
        keys.push((false, sym));
        if shift {
            keys.push((false, XK_SHIFT_L));
        }
    }
    keys
}

/// The keysym Shift gives a digit or punctuation key on a US keyboard.
fn shifted_symbol(sym: u32) -> Option<u32> {
    let c = char::from_u32(sym)?;
    let shifted = match c {
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        '0' => ')',
        '-' => '_',
        '=' => '+',
        '[' => '{',
        ']' => '}',
        '\\' => '|',
        ';' => ':',
        '\'' => '"',
        '`' => '~',
        ',' => '<',
        '.' => '>',
        '/' => '?',
        _ => return None,
    };
    Some(u32::from(shifted))
}

/// Turns key presses into keysyms that name the character they type.
///
/// Letter keys map to lowercase keysyms; with Shift held or Caps Lock on
/// (not both) the letter is sent as a capital. Digit and punctuation keys
/// send their shifted symbol (US layout) while Shift is held, so Shift+1
/// sends "!". Shift itself is still sent, as other VNC viewers do. QEMU,
/// behind Proxmox's console, keeps the guest's Caps Lock in step with the
/// letters it receives, so a lowercase keysym with Shift held turned Caps
/// Lock on; Apple's server types the character a keysym names whatever
/// modifiers are held, so Shift+1 typed "1". Caps Lock starts off.
#[derive(Debug, Default, Clone)]
pub struct KeyCase {
    /// Bit 0: left Shift held; bit 1: right Shift held.
    shift: u8,
    caps: bool,
    /// Bit `n`: the key with usage `n` went down shifted, so it comes up so.
    shifted: u128,
}

impl KeyCase {
    /// The keysym for a key's press or release.
    pub fn keysym(&mut self, usage: u32, down: bool) -> Option<u32> {
        let sym = usage_to_keysym(usage)?;
        let set = |bits: &mut u8, bit: u8| {
            if down {
                *bits |= bit;
            } else {
                *bits &= !bit;
            }
        };
        let (alt, shift_now) = match sym {
            0xffe1 => {
                set(&mut self.shift, 1);
                return Some(sym);
            }
            0xffe2 => {
                set(&mut self.shift, 2);
                return Some(sym);
            }
            0xffe5 => {
                if down {
                    self.caps = !self.caps;
                }
                return Some(sym);
            }
            0x61..=0x7a => (sym - 0x20, (self.shift != 0) != self.caps),
            _ => match shifted_symbol(sym) {
                Some(alt) => (alt, self.shift != 0),
                None => return Some(sym),
            },
        };
        // Every key with a shifted form has a usage below 0x80.
        let bit = 1u128 << (usage & 0x7f);
        let shifted = if down {
            if shift_now {
                self.shifted |= bit;
            } else {
                self.shifted &= !bit;
            }
            shift_now
        } else {
            let shifted = self.shifted & bit != 0;
            self.shifted &= !bit;
            shifted
        };
        Some(if shifted { alt } else { sym })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

impl MouseButton {
    /// The RFB button-mask bit. Buttons 4–7 are the scroll wheel; Back is
    /// button 8. Forward has no bit in RFB's eight-button mask.
    pub fn mask(self) -> u8 {
        match self {
            MouseButton::Left => 1,
            MouseButton::Middle => 2,
            MouseButton::Right => 4,
            MouseButton::Back => 128,
            MouseButton::Forward => 0,
        }
    }
}

/// Wheel button masks.
pub const WHEEL_UP: u8 = 8;
pub const WHEEL_DOWN: u8 = 16;
pub const WHEEL_LEFT: u8 = 32;
pub const WHEEL_RIGHT: u8 = 64;

/// Points of trackpad travel per wheel click.
pub const SCROLL_STEP: f32 = 10.0;

/// The most scroll travel, in points per axis, one `add` call accepts.
/// Bigger deltas are clamped, so one call yields at most
/// `MAX_SCROLL_DELTA / SCROLL_STEP` clicks per axis.
pub const MAX_SCROLL_DELTA: f32 = 1000.0;

/// Turns scroll deltas into wheel clicks, carrying the remainder forward.
/// Positive `dy` scrolls down, positive `dx` scrolls right.
#[derive(Debug, Default, Clone)]
pub struct ScrollAccumulator {
    x: f32,
    y: f32,
}

impl ScrollAccumulator {
    /// Non-finite deltas (inf, NaN) are ignored: no clicks, no state
    /// change. Each delta is clamped to ±`MAX_SCROLL_DELTA`.
    pub fn add(&mut self, dx: f32, dy: f32) -> Vec<u8> {
        let mut clicks = Vec::new();
        if !dx.is_finite() || !dy.is_finite() {
            return clicks;
        }
        self.y += dy.clamp(-MAX_SCROLL_DELTA, MAX_SCROLL_DELTA);
        self.x += dx.clamp(-MAX_SCROLL_DELTA, MAX_SCROLL_DELTA);
        while self.y >= SCROLL_STEP {
            clicks.push(WHEEL_DOWN);
            self.y -= SCROLL_STEP;
        }
        while self.y <= -SCROLL_STEP {
            clicks.push(WHEEL_UP);
            self.y += SCROLL_STEP;
        }
        while self.x >= SCROLL_STEP {
            clicks.push(WHEEL_RIGHT);
            self.x -= SCROLL_STEP;
        }
        while self.x <= -SCROLL_STEP {
            clicks.push(WHEEL_LEFT);
            self.x += SCROLL_STEP;
        }
        clicks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hid_usages_map_to_keysyms() {
        let cases = [
            (0x04, 'a' as u32),
            (0x1d, 'z' as u32),
            (0x1e, '1' as u32),
            (0x27, '0' as u32),
            (0x28, XK_RETURN),
            (0x3a, 0xffbe),
            (0x45, 0xffc9),
            (0x68, 0xffca),
            (0x73, 0xffd5),
            (0x4c, 0xffff),
            (0x52, 0xff52),
            (0xe3, 0xffeb),
            (0x0007_00e2, 0xffe9),
        ];
        for (usage, sym) in cases {
            assert_eq!(usage_to_keysym(usage), Some(sym), "{usage:#x}");
        }
        assert_eq!(usage_to_keysym(0x01), None);
        assert_eq!(
            usage_to_keysym(0x000c_00e9),
            None,
            "other usage pages are refused"
        );
    }

    #[test]
    fn letters_carry_the_case_shift_and_caps_lock_give() {
        let mut k = KeyCase::default();
        let mut press = |usage: u32, down: bool| k.keysym(usage, down).unwrap();
        assert_eq!(press(0x04, true), 'a' as u32);
        assert_eq!(press(0x04, false), 'a' as u32);
        // Shift (either side): capitals, and the symbols on the digit and
        // punctuation keys.
        assert_eq!(press(0xe1, true), 0xffe1);
        assert_eq!(press(0x04, true), 'A' as u32);
        assert_eq!(press(0x04, false), 'A' as u32);
        assert_eq!(press(0x1e, true), '!' as u32);
        assert_eq!(press(0x1e, false), '!' as u32);
        assert_eq!(press(0xe5, true), 0xffe2);
        assert_eq!(press(0xe1, false), 0xffe1);
        assert_eq!(press(0x1d, true), 'Z' as u32, "right Shift still held");
        assert_eq!(press(0xe5, false), 0xffe2);
        // A letter comes up as the case it went down as.
        assert_eq!(press(0x1d, false), 'Z' as u32);
        // Caps Lock toggles on its press; Shift inverts it.
        assert_eq!(press(0x39, true), 0xffe5);
        assert_eq!(press(0x39, false), 0xffe5);
        assert_eq!(press(0x05, true), 'B' as u32);
        press(0x05, false);
        press(0xe1, true);
        assert_eq!(press(0x05, true), 'b' as u32);
        press(0x05, false);
        press(0xe1, false);
        press(0x39, true);
        press(0x39, false);
        assert_eq!(press(0x05, true), 'b' as u32, "Caps Lock off again");
    }

    #[test]
    fn shift_sends_the_symbols_on_digit_and_punctuation_keys() {
        // Apple's server types the character a keysym names, so Shift+1 has
        // to send "!" rather than "1" with Shift held.
        let mut k = KeyCase::default();
        let mut press = |usage: u32, down: bool| k.keysym(usage, down).unwrap();
        assert_eq!(press(0x1e, true), '1' as u32);
        press(0x1e, false);
        press(0xe1, true);
        let shifted = [
            (0x1e, '!'),
            (0x1f, '@'),
            (0x20, '#'),
            (0x21, '$'),
            (0x22, '%'),
            (0x23, '^'),
            (0x24, '&'),
            (0x25, '*'),
            (0x26, '('),
            (0x27, ')'),
            (0x2d, '_'),
            (0x2e, '+'),
            (0x2f, '{'),
            (0x30, '}'),
            (0x31, '|'),
            (0x33, ':'),
            (0x34, '"'),
            (0x35, '~'),
            (0x36, '<'),
            (0x37, '>'),
            (0x38, '?'),
        ];
        for (usage, c) in shifted {
            assert_eq!(press(usage, true), c as u32, "usage {usage:#x}");
            assert_eq!(press(usage, false), c as u32, "usage {usage:#x}");
        }
        // Space, Return and the keypad don't change.
        assert_eq!(press(0x2c, true), 0x20);
        press(0x2c, false);
        assert_eq!(press(0x59, true), 0xffb1);
        press(0x59, false);
        // A symbol comes up as the key it went down as.
        assert_eq!(press(0x1f, true), '@' as u32);
        press(0xe1, false);
        assert_eq!(press(0x1f, false), '@' as u32);
        // Caps Lock leaves symbols alone.
        press(0x39, true);
        press(0x39, false);
        assert_eq!(press(0x1f, true), '2' as u32);
        assert_eq!(press(0x1f, false), '2' as u32);
    }

    #[test]
    fn characters_map_to_keysyms() {
        assert_eq!(char_to_keysym('A'), Some(0x41));
        assert_eq!(char_to_keysym('é'), Some(0xe9));
        assert_eq!(char_to_keysym('€'), Some(0x0100_20ac));
        assert_eq!(char_to_keysym('\n'), Some(XK_RETURN));
    }

    #[test]
    fn control_characters_use_their_keys_or_none() {
        assert_eq!(char_to_keysym('\u{1b}'), Some(XK_ESCAPE));
        assert_eq!(char_to_keysym('\u{7f}'), Some(XK_DELETE));
        assert_eq!(char_to_keysym('\u{8}'), Some(XK_BACKSPACE));
        assert_eq!(char_to_keysym('\u{0}'), None);
        assert_eq!(char_to_keysym('\u{3}'), None);
        assert_eq!(char_to_keysym('\u{85}'), None, "C1 controls too");
        assert_eq!(char_to_keysym('\u{a0}'), Some(0xa0));
    }

    #[test]
    fn text_holds_shift_only_where_needed() {
        assert_eq!(
            text_keys("aB!"),
            vec![
                (true, 0x61),
                (false, 0x61),
                (true, XK_SHIFT_L),
                (true, 0x42),
                (false, 0x42),
                (false, XK_SHIFT_L),
                (true, XK_SHIFT_L),
                (true, 0x21),
                (false, 0x21),
                (false, XK_SHIFT_L),
            ]
        );
        assert_eq!(
            text_keys("é\u{3}1"),
            vec![(true, 0xe9), (false, 0xe9), (true, 0x31), (false, 0x31)],
            "no Shift outside US ASCII; no key for ^C"
        );
    }

    #[test]
    fn scrolling_carries_the_remainder() {
        let mut s = ScrollAccumulator::default();
        assert!(s.add(0.0, 6.0).is_empty());
        assert_eq!(s.add(0.0, 6.0), vec![WHEEL_DOWN]);
        assert_eq!(s.add(0.0, 18.0), vec![WHEEL_DOWN, WHEEL_DOWN]);
        assert_eq!(s.add(-25.0, -10.0), vec![WHEEL_UP, WHEEL_LEFT, WHEEL_LEFT]);
    }

    #[test]
    fn wild_scroll_deltas_are_bounded() {
        let mut s = ScrollAccumulator::default();
        assert!(s.add(0.0, f32::INFINITY).is_empty());
        assert!(s.add(f32::NEG_INFINITY, 0.0).is_empty());
        assert!(s.add(f32::NAN, f32::NAN).is_empty());
        let max = (MAX_SCROLL_DELTA / SCROLL_STEP) as usize;
        let huge = s.add(1e30, -1e30);
        assert_eq!(huge.len(), 2 * max);
        assert_eq!(huge.iter().filter(|&&c| c == WHEEL_RIGHT).count(), max);
        assert_eq!(huge.iter().filter(|&&c| c == WHEEL_UP).count(), max);
        // The accumulator is still sane afterwards.
        assert!(s.add(0.0, 6.0).is_empty());
        assert_eq!(s.add(0.0, 6.0), vec![WHEEL_DOWN]);
    }

    #[test]
    fn mouse_buttons_have_rfb_bits() {
        assert_eq!(MouseButton::Left.mask() | MouseButton::Right.mask(), 0b101);
        assert_eq!(MouseButton::Back.mask(), 128);
    }
}

#[cfg(test)]
mod newline_tests {
    use super::*;
    #[test]
    fn crlf_is_one_enter() {
        assert_eq!(text_keys("a\r\n\r\nb"), text_keys("a\n\nb"));
        assert_eq!(text_keys("\r"), text_keys("\n"));
    }
}
