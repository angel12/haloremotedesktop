//! Keyboard and pointer input for RDP: USB HID usages → scancodes (set 1),
//! text → Unicode key events, mouse buttons and wheel → pointer events.

pub use ironrdp_pdu::input::fast_path::FastPathInputEvent;
use ironrdp_pdu::input::fast_path::{KeyboardFlags, SynchronizeFlags};
use ironrdp_pdu::input::mouse::PointerFlags;
use ironrdp_pdu::input::mouse_x::PointerXFlags;
use ironrdp_pdu::input::{MousePdu, MouseXPdu};

/// Fast-path input PDUs sent in one go never carry more than this many events
/// (spike 1: longer batches ended the session).
pub const MAX_BATCH: usize = 15;

/// A set-1 scancode; `extended` is the E0 prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scancode {
    pub code: u8,
    pub extended: bool,
}

const fn sc(code: u8) -> Option<Scancode> {
    Some(Scancode {
        code,
        extended: false,
    })
}

const fn ext(code: u8) -> Option<Scancode> {
    Some(Scancode {
        code,
        extended: true,
    })
}

pub const ENTER: Scancode = Scancode {
    code: 0x1c,
    extended: false,
};
pub const TAB: Scancode = Scancode {
    code: 0x0f,
    extended: false,
};
pub const BACKSPACE: Scancode = Scancode {
    code: 0x0e,
    extended: false,
};
pub const ESCAPE: Scancode = Scancode {
    code: 0x01,
    extended: false,
};
pub const DELETE: Scancode = Scancode {
    code: 0x53,
    extended: true,
};

/// Letters A–Z in HID order (usages 0x04–0x1d).
const LETTERS: [u8; 26] = [
    0x1e, 0x30, 0x2e, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18, 0x19,
    0x10, 0x13, 0x1f, 0x14, 0x16, 0x2f, 0x11, 0x2d, 0x15, 0x2c,
];

/// F13–F24 (usages 0x68–0x73).
const F13_F24: [u8; 12] = [
    0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x6b, 0x6c, 0x6d, 0x6e, 0x76,
];

/// Keypad 1–9 (usages 0x59–0x61).
const KEYPAD: [u8; 9] = [0x4f, 0x50, 0x51, 0x4b, 0x4c, 0x4d, 0x47, 0x48, 0x49];

/// The scancode for a USB HID keyboard usage (page 7). Accepts a bare usage
/// (`0x04` for A) or one with the page in the high half (`0x0007_0004`).
/// ⌘ (the GUI keys) is the Windows key. Pause has no single scancode and is
/// left out.
pub fn usage_to_scancode(usage: u32) -> Option<Scancode> {
    let page = usage >> 16;
    if page != 0 && page != 7 {
        return None;
    }
    let u = usage & 0xffff;
    match u {
        0x04..=0x1d => sc(LETTERS[(u - 0x04) as usize]),
        0x1e..=0x26 => sc(0x02 + (u - 0x1e) as u8), // 1–9
        0x27 => sc(0x0b),                           // 0
        0x28 => Some(ENTER),
        0x29 => Some(ESCAPE),
        0x2a => Some(BACKSPACE),
        0x2b => Some(TAB),
        0x2c => sc(0x39),                           // space
        0x2d => sc(0x0c),                           // -
        0x2e => sc(0x0d),                           // =
        0x2f => sc(0x1a),                           // [
        0x30 => sc(0x1b),                           // ]
        0x31 => sc(0x2b),                           // \
        0x32 => sc(0x2b),                           // non-US #
        0x33 => sc(0x27),                           // ;
        0x34 => sc(0x28),                           // '
        0x35 => sc(0x29),                           // `
        0x36 => sc(0x33),                           // ,
        0x37 => sc(0x34),                           // .
        0x38 => sc(0x35),                           // /
        0x39 => sc(0x3a),                           // Caps Lock
        0x3a..=0x43 => sc(0x3b + (u - 0x3a) as u8), // F1–F10
        0x44 => sc(0x57),                           // F11
        0x45 => sc(0x58),                           // F12
        0x46 => ext(0x37),                          // Print Screen
        0x47 => sc(0x46),                           // Scroll Lock
        0x49 => ext(0x52),                          // Insert
        0x4a => ext(0x47),                          // Home
        0x4b => ext(0x49),                          // Page Up
        0x4c => Some(DELETE),
        0x4d => ext(0x4f), // End
        0x4e => ext(0x51), // Page Down
        0x4f => ext(0x4d), // Right
        0x50 => ext(0x4b), // Left
        0x51 => ext(0x50), // Down
        0x52 => ext(0x48), // Up
        0x53 => sc(0x45),  // Num Lock
        0x54 => ext(0x35), // keypad /
        0x55 => sc(0x37),  // keypad *
        0x56 => sc(0x4a),  // keypad -
        0x57 => sc(0x4e),  // keypad +
        0x58 => ext(0x1c), // keypad Enter
        0x59..=0x61 => sc(KEYPAD[(u - 0x59) as usize]),
        0x62 => sc(0x52),  // keypad 0
        0x63 => sc(0x53),  // keypad .
        0x64 => sc(0x56),  // non-US backslash
        0x65 => ext(0x5d), // Menu (Application)
        0x67 => sc(0x59),  // keypad =
        0x68..=0x73 => sc(F13_F24[(u - 0x68) as usize]),
        0x87 => sc(0x73),  // International1 (Ro)
        0x88 => sc(0x70),  // International2 (Katakana/Hiragana)
        0x89 => sc(0x7d),  // International3 (Yen)
        0x8a => sc(0x79),  // International4 (Henkan)
        0x8b => sc(0x7b),  // International5 (Muhenkan)
        0xe0 => sc(0x1d),  // Left Ctrl
        0xe1 => sc(0x2a),  // Left Shift
        0xe2 => sc(0x38),  // Left Alt (⌥)
        0xe3 => ext(0x5b), // Left Windows (⌘)
        0xe4 => ext(0x1d), // Right Ctrl
        0xe5 => sc(0x36),  // Right Shift
        0xe6 => ext(0x38), // Right Alt
        0xe7 => ext(0x5c), // Right Windows
        _ => None,
    }
}

/// A key press or release.
pub fn key(code: Scancode, down: bool) -> FastPathInputEvent {
    let mut flags = KeyboardFlags::empty();
    if code.extended {
        flags |= KeyboardFlags::EXTENDED;
    }
    if !down {
        flags |= KeyboardFlags::RELEASE;
    }
    FastPathInputEvent::KeyboardEvent(flags, code.code)
}

/// The key that types a control character, when it has one: Enter, Tab,
/// Backspace, Escape and Delete. Other control characters have none.
fn control_key(c: char) -> Option<Scancode> {
    match c {
        '\n' | '\r' => Some(ENTER),
        '\t' => Some(TAB),
        '\u{8}' => Some(BACKSPACE),
        '\u{1b}' => Some(ESCAPE),
        '\u{7f}' => Some(DELETE),
        _ => None,
    }
}

/// The events that type `text`: Unicode key presses and releases, one per
/// UTF-16 unit, so the remote layout and Shift don't matter. Control
/// characters type their key, or are dropped when they have none.
pub fn text_events(text: &str) -> Vec<FastPathInputEvent> {
    let mut events = Vec::with_capacity(text.len() * 2);
    let mut units = [0u16; 2];
    for c in text.replace("\r\n", "\n").chars() {
        if c.is_control() {
            if let Some(code) = control_key(c) {
                events.push(key(code, true));
                events.push(key(code, false));
            }
            continue;
        }
        for &unit in c.encode_utf16(&mut units).iter() {
            events.push(FastPathInputEvent::UnicodeKeyboardEvent(
                KeyboardFlags::empty(),
                unit,
            ));
            events.push(FastPathInputEvent::UnicodeKeyboardEvent(
                KeyboardFlags::RELEASE,
                unit,
            ));
        }
    }
    events
}

/// Turns every lock key (Caps, Num, Scroll, Kana) off, as sent at connect.
pub fn locks_off() -> FastPathInputEvent {
    FastPathInputEvent::SyncEvent(SynchronizeFlags::empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

/// The pointer moved, in desktop pixels.
pub fn pointer_move(x: u16, y: u16) -> FastPathInputEvent {
    FastPathInputEvent::MouseEvent(MousePdu {
        flags: PointerFlags::MOVE,
        number_of_wheel_rotation_units: 0,
        x_position: x,
        y_position: y,
    })
}

/// A button went down or up at `(x, y)`.
pub fn button(button: Button, down: bool, x: u16, y: u16) -> FastPathInputEvent {
    let extended = match button {
        Button::Back => Some(PointerXFlags::BUTTON1),
        Button::Forward => Some(PointerXFlags::BUTTON2),
        _ => None,
    };
    if let Some(mut flags) = extended {
        if down {
            flags |= PointerXFlags::DOWN;
        }
        return FastPathInputEvent::MouseEventEx(MouseXPdu {
            flags,
            x_position: x,
            y_position: y,
        });
    }
    let mut flags = match button {
        Button::Left => PointerFlags::LEFT_BUTTON,
        Button::Right => PointerFlags::RIGHT_BUTTON,
        _ => PointerFlags::MIDDLE_BUTTON_OR_WHEEL,
    };
    if down {
        flags |= PointerFlags::DOWN;
    }
    FastPathInputEvent::MouseEvent(MousePdu {
        flags,
        number_of_wheel_rotation_units: 0,
        x_position: x,
        y_position: y,
    })
}

/// Wheel units per point of scroll travel: 10 points make one notch of 120,
/// matching VNC's 10 points per click, but sent in finer steps.
pub const WHEEL_UNITS_PER_POINT: f32 = 12.0;

/// The most scroll travel, in points per axis, one `add` call accepts.
pub const MAX_SCROLL_DELTA: f32 = 1000.0;

/// Turns scroll deltas (points; positive `dy` scrolls down, positive `dx`
/// scrolls right) into wheel events, carrying fractions of a unit forward.
#[derive(Debug, Default, Clone)]
pub struct WheelAccumulator {
    x: f32,
    y: f32,
}

impl WheelAccumulator {
    /// Non-finite deltas are ignored. Each event carries at most 255 units
    /// one way or 256 the other, as the PDU allows.
    pub fn add(&mut self, dx: f32, dy: f32, x: u16, y: u16) -> Vec<FastPathInputEvent> {
        let mut events = Vec::new();
        if !dx.is_finite() || !dy.is_finite() {
            return events;
        }
        // Scrolling down is a negative (towards the user) vertical rotation.
        self.y -= dy.clamp(-MAX_SCROLL_DELTA, MAX_SCROLL_DELTA) * WHEEL_UNITS_PER_POINT;
        self.x += dx.clamp(-MAX_SCROLL_DELTA, MAX_SCROLL_DELTA) * WHEEL_UNITS_PER_POINT;
        for (acc, axis) in [
            (&mut self.y, PointerFlags::VERTICAL_WHEEL),
            (&mut self.x, PointerFlags::HORIZONTAL_WHEEL),
        ] {
            let mut whole = acc.trunc();
            *acc -= whole;
            while whole != 0.0 {
                let units = whole.clamp(-256.0, 255.0);
                whole -= units;
                // The PDU sets the sign bit itself.
                events.push(FastPathInputEvent::MouseEvent(MousePdu {
                    flags: axis,
                    number_of_wheel_rotation_units: units as i16,
                    x_position: x,
                    y_position: y,
                }));
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(usage: u32) -> (u8, bool) {
        let s = usage_to_scancode(usage).unwrap();
        (s.code, s.extended)
    }

    #[test]
    fn hid_usages_map_to_scancodes() {
        let cases = [
            (0x04, (0x1e, false)),        // A
            (0x1d, (0x2c, false)),        // Z
            (0x1e, (0x02, false)),        // 1
            (0x27, (0x0b, false)),        // 0
            (0x28, (0x1c, false)),        // Enter
            (0x3a, (0x3b, false)),        // F1
            (0x43, (0x44, false)),        // F10
            (0x44, (0x57, false)),        // F11
            (0x45, (0x58, false)),        // F12
            (0x68, (0x64, false)),        // F13
            (0x73, (0x76, false)),        // F24
            (0x4c, (0x53, true)),         // Delete
            (0x50, (0x4b, true)),         // Left
            (0x58, (0x1c, true)),         // keypad Enter
            (0x59, (0x4f, false)),        // keypad 1
            (0x61, (0x49, false)),        // keypad 9
            (0xe3, (0x5b, true)),         // ⌘ → Left Windows
            (0xe7, (0x5c, true)),         // Right ⌘ → Right Windows
            (0x0007_00e2, (0x38, false)), // ⌥ → Alt, with the page
            (0xe6, (0x38, true)),         // Right Alt
        ];
        for (usage, expected) in cases {
            assert_eq!(code(usage), expected, "{usage:#x}");
        }
        assert_eq!(usage_to_scancode(0x48), None, "Pause has no scancode");
        assert_eq!(usage_to_scancode(0x000c_00e9), None, "other pages");
    }

    #[test]
    fn keys_carry_extended_and_release_flags() {
        assert_eq!(
            key(DELETE, false),
            FastPathInputEvent::KeyboardEvent(
                KeyboardFlags::EXTENDED | KeyboardFlags::RELEASE,
                0x53
            )
        );
        assert_eq!(
            key(ENTER, true),
            FastPathInputEvent::KeyboardEvent(KeyboardFlags::empty(), 0x1c)
        );
    }

    #[test]
    fn text_becomes_unicode_keys() {
        use FastPathInputEvent::UnicodeKeyboardEvent as U;
        let down = KeyboardFlags::empty();
        let up = KeyboardFlags::RELEASE;
        assert_eq!(
            text_events("Hé"),
            vec![U(down, 0x48), U(up, 0x48), U(down, 0xe9), U(up, 0xe9)]
        );
        // Outside the BMP: two UTF-16 units, each pressed and released.
        assert_eq!(
            text_events("😀"),
            vec![
                U(down, 0xd83d),
                U(up, 0xd83d),
                U(down, 0xde00),
                U(up, 0xde00)
            ]
        );
    }

    #[test]
    fn control_characters_type_their_key_or_nothing() {
        assert_eq!(text_events("\n"), vec![key(ENTER, true), key(ENTER, false)]);
        assert_eq!(
            text_events("\u{1b}"),
            vec![key(ESCAPE, true), key(ESCAPE, false)]
        );
        assert_eq!(
            text_events("\u{7f}"),
            vec![key(DELETE, true), key(DELETE, false)]
        );
        assert!(text_events("\u{7}\u{0}").is_empty());
    }

    #[test]
    fn extra_buttons_use_the_extended_mouse_event() {
        assert_eq!(
            button(Button::Back, true, 5, 6),
            FastPathInputEvent::MouseEventEx(MouseXPdu {
                flags: PointerXFlags::BUTTON1 | PointerXFlags::DOWN,
                x_position: 5,
                y_position: 6,
            })
        );
        assert_eq!(
            button(Button::Right, false, 1, 2),
            FastPathInputEvent::MouseEvent(MousePdu {
                flags: PointerFlags::RIGHT_BUTTON,
                number_of_wheel_rotation_units: 0,
                x_position: 1,
                y_position: 2,
            })
        );
    }

    fn units(events: &[FastPathInputEvent]) -> Vec<(bool, i16)> {
        events
            .iter()
            .map(|e| match e {
                FastPathInputEvent::MouseEvent(m) => (
                    m.flags.contains(PointerFlags::VERTICAL_WHEEL),
                    m.number_of_wheel_rotation_units,
                ),
                other => panic!("not a wheel event: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn scrolling_accumulates_wheel_units() {
        let mut w = WheelAccumulator::default();
        // 10 points down is one notch of 120, towards the user.
        assert_eq!(units(&w.add(0.0, 10.0, 0, 0)), vec![(true, -120)]);
        // A fraction of a unit waits for the next call.
        assert!(w.add(0.0, 0.05, 0, 0).is_empty());
        assert_eq!(units(&w.add(0.0, 0.05, 0, 0)), vec![(true, -1)]);
        // Right is positive on the horizontal wheel.
        assert_eq!(units(&w.add(5.0, 0.0, 0, 0)), vec![(false, 60)]);
        // Big deltas split at the PDU's limit.
        let mut w = WheelAccumulator::default();
        assert_eq!(
            units(&w.add(0.0, -30.0, 0, 0)),
            vec![(true, 255), (true, 105)]
        );
        assert!(w.add(f32::NAN, 1.0, 0, 0).is_empty());
    }

    #[test]
    fn wheel_events_happen_at_the_pointer() {
        let e = WheelAccumulator::default().add(0.0, 1.0, 3, 4);
        let FastPathInputEvent::MouseEvent(m) = e[0] else {
            panic!("not a mouse event");
        };
        assert_eq!((m.x_position, m.y_position), (3, 4));
    }
}

#[cfg(test)]
mod newline_tests {
    use super::*;
    #[test]
    fn crlf_is_one_enter() {
        assert_eq!(text_events("a\r\n\r\nb"), text_events("a\n\nb"));
        assert_eq!(text_events("\r"), text_events("\n"));
    }
}
