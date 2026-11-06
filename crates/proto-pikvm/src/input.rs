//! Keyboard, pointer and paste input for kvmd: USB HID usages → key names,
//! pixels → its signed 16-bit axis, scroll deltas → wheel steps, and what its
//! paste endpoint can type.

/// The browser `KeyboardEvent.code` name kvmd's keymap knows for a USB HID
/// keyboard usage (page 7). Accepts a bare usage (`0x04` for A) or one with
/// the page in the high half (`0x0007_0004`).
///
/// The table holds only names the keymap is known to have. Power (`0x66`) and
/// NumpadEqual (`0x67`) are left out: neither could be checked.
pub fn key_name(usage: u32) -> Option<&'static str> {
    const LETTERS: [&str; 26] = [
        "KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI", "KeyJ", "KeyK",
        "KeyL", "KeyM", "KeyN", "KeyO", "KeyP", "KeyQ", "KeyR", "KeyS", "KeyT", "KeyU", "KeyV",
        "KeyW", "KeyX", "KeyY", "KeyZ",
    ];
    const DIGITS: [&str; 10] = [
        "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8", "Digit9",
        "Digit0",
    ];
    const FUNCTION: [&str; 24] = [
        "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14",
        "F15", "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
    ];
    const KEYPAD: [&str; 10] = [
        "Numpad1", "Numpad2", "Numpad3", "Numpad4", "Numpad5", "Numpad6", "Numpad7", "Numpad8",
        "Numpad9", "Numpad0",
    ];
    let page = usage >> 16;
    if page != 0 && page != 7 {
        return None;
    }
    let u = (usage & 0xffff) as usize;
    let name = match u {
        0x04..=0x1d => LETTERS[u - 0x04],
        0x1e..=0x27 => DIGITS[u - 0x1e],
        0x28 => "Enter",
        0x29 => "Escape",
        0x2a => "Backspace",
        0x2b => "Tab",
        0x2c => "Space",
        0x2d => "Minus",
        0x2e => "Equal",
        0x2f => "BracketLeft",
        0x30 => "BracketRight",
        0x31 => "Backslash",
        0x33 => "Semicolon",
        0x34 => "Quote",
        0x35 => "Backquote",
        0x36 => "Comma",
        0x37 => "Period",
        0x38 => "Slash",
        0x39 => "CapsLock",
        0x3a..=0x45 => FUNCTION[u - 0x3a],
        0x46 => "PrintScreen",
        0x47 => "ScrollLock",
        0x48 => "Pause",
        0x49 => "Insert",
        0x4a => "Home",
        0x4b => "PageUp",
        0x4c => "Delete",
        0x4d => "End",
        0x4e => "PageDown",
        0x4f => "ArrowRight",
        0x50 => "ArrowLeft",
        0x51 => "ArrowDown",
        0x52 => "ArrowUp",
        0x53 => "NumLock",
        0x54 => "NumpadDivide",
        0x55 => "NumpadMultiply",
        0x56 => "NumpadSubtract",
        0x57 => "NumpadAdd",
        0x58 => "NumpadEnter",
        0x59..=0x62 => KEYPAD[u - 0x59],
        0x63 => "NumpadDecimal",
        0x64 => "IntlBackslash",
        0x65 => "ContextMenu",
        0x68..=0x73 => FUNCTION[u - 0x68 + 12],
        0xe0 => "ControlLeft",
        0xe1 => "ShiftLeft",
        0xe2 => "AltLeft",
        0xe3 => "MetaLeft",
        0xe4 => "ControlRight",
        0xe5 => "ShiftRight",
        0xe6 => "AltRight",
        0xe7 => "MetaRight",
        _ => return None,
    };
    Some(name)
}

/// A pixel position on one axis as kvmd's signed 16-bit coordinate, as its
/// web UI computes it: `remap(pos, 0, size - 1, -32768, 32767)`. A `size` of
/// 0 or 1 has no span and gives 0; a `pos` past the edge is held there.
pub fn remap(pos: u32, size: u32) -> i16 {
    if size <= 1 {
        return 0;
    }
    let pos = pos.min(size - 1);
    let scaled = ((pos as f64) / ((size - 1) as f64) * 65535.0).round() as i32 - 32768;
    scaled.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

/// Points of trackpad travel per wheel step, as in `halo-proto-vnc`.
pub const STEP: f32 = 10.0;

/// The most scroll travel, in points per axis, one `add` call accepts, as in
/// `halo-proto-vnc`: at most 100 steps, which fits kvmd's signed byte.
pub const MAX_DELTA: f32 = 1000.0;

/// Turns scroll deltas into kvmd wheel steps, carrying the remainder forward.
///
/// Halo's `dy` is positive when the content scrolls down; kvmd's web UI sends
/// the opposite sign (its `delta.y` is `-sign(deltaY)` times the step), so
/// the `dy` steps come out negated. `dx` keeps its sign: positive scrolls
/// right in both.
///
/// Unlike the RFB accumulator, which sends one click per step, kvmd's wheel
/// message carries a count, so one `add` gives one message with the steps
/// of both axes summed.
#[derive(Debug, Default, Clone)]
pub struct Wheel {
    x: f32,
    y: f32,
}

impl Wheel {
    /// The `(dx, dy)` steps to send once a whole step has built up on either
    /// axis, else `None`. Non-finite deltas are ignored; each delta is clamped
    /// to ±`MAX_DELTA`.
    pub fn add(&mut self, dx: f32, dy: f32) -> Option<(i8, i8)> {
        if !dx.is_finite() || !dy.is_finite() {
            return None;
        }
        self.x += dx.clamp(-MAX_DELTA, MAX_DELTA);
        self.y += dy.clamp(-MAX_DELTA, MAX_DELTA);
        let sx = Self::take(&mut self.x);
        let sy = Self::take(&mut self.y);
        if sx == 0 && sy == 0 {
            return None;
        }
        Some((sx, -sy))
    }

    /// Whole steps in `axis` (toward zero), leaving the remainder.
    fn take(axis: &mut f32) -> i8 {
        let steps = (*axis / STEP).trunc();
        *axis -= steps * STEP;
        steps.clamp(-127.0, 127.0) as i8
    }

    /// Forgets the carried remainder.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Turns `\r\n` and a lone `\r` into `\n`, the one line break kvmd's paste
/// types (as Enter).
pub fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// The characters of `text` that kvmd's default US keymap can't type through
/// `/api/hid/print`: anything but printable ASCII, `\n` and `\t`. Each appears
/// once, in order of first appearance. Normalize line breaks first
/// (`normalize_newlines`), or a `\r` is reported.
pub fn untypable(text: &str) -> Vec<char> {
    let mut found = Vec::new();
    for c in text.chars() {
        let typable = matches!(c, ' '..='~' | '\n' | '\t');
        if !typable && !found.contains(&c) {
            found.push(c);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hid_usages_map_to_key_names() {
        let cases = [
            (0x04, "KeyA"),
            (0x1d, "KeyZ"),
            (0x1e, "Digit1"),
            (0x27, "Digit0"),
            (0x28, "Enter"),
            (0x2c, "Space"),
            (0x3a, "F1"),
            (0x45, "F12"),
            (0x68, "F13"),
            (0x73, "F24"),
            (0x4c, "Delete"),
            (0x52, "ArrowUp"),
            (0x59, "Numpad1"),
            (0x62, "Numpad0"),
            (0x64, "IntlBackslash"),
            (0x65, "ContextMenu"),
            (0xe0, "ControlLeft"),
            (0xe3, "MetaLeft"),
            (0x0007_00e2, "AltLeft"),
        ];
        for (usage, name) in cases {
            assert_eq!(key_name(usage), Some(name), "{usage:#x}");
        }
        for usage in [0x00, 0x01, 0x32, 0x66, 0x67, 0x74, 0xe8, 0x000c_00e9] {
            assert_eq!(key_name(usage), None, "{usage:#x}");
        }
    }

    #[test]
    fn key_names_are_ascii_and_unique() {
        let mut seen = std::collections::HashSet::new();
        for usage in 0..=0xffff {
            if let Some(name) = key_name(usage) {
                assert!(name.is_ascii() && !name.is_empty(), "{usage:#x}");
                assert!(seen.insert(name), "{name} appears twice");
            }
        }
        // 26 letters, 10 digits, 24 F keys, 10 keypad digits, 8 modifiers and the rest.
        assert_eq!(seen.len(), 117);
    }

    #[test]
    fn remap_follows_the_web_ui_formula() {
        assert_eq!(remap(0, 1920), -32768);
        assert_eq!(remap(1919, 1920), 32767);
        // 960 / 1919 * 65535 = 32784.58 → 32785 - 32768
        assert_eq!(remap(960, 1920), 17);
        assert_eq!(remap(959, 1920), -18);
        assert_eq!(remap(0, 2), -32768);
        assert_eq!(remap(1, 2), 32767);
    }

    #[test]
    fn remap_of_a_one_pixel_or_empty_axis_is_zero() {
        assert_eq!(remap(0, 1), 0);
        assert_eq!(remap(5, 1), 0);
        assert_eq!(remap(0, 0), 0);
        assert_eq!(remap(7, 0), 0);
    }

    #[test]
    fn remap_holds_positions_past_the_edge() {
        assert_eq!(remap(5000, 1920), 32767);
        assert_eq!(remap(u32::MAX, 1920), 32767);
    }

    #[test]
    fn the_wheel_gives_steps_and_carries_the_remainder() {
        let mut w = Wheel::default();
        assert_eq!(w.add(0.0, 4.0), None);
        assert_eq!(w.add(0.0, 4.0), None);
        assert_eq!(w.add(0.0, 4.0), Some((0, -1)), "12 points is one step");
        assert_eq!(w.add(0.0, 8.0), Some((0, -1)), "2 left over, plus 8");
        assert_eq!(w.add(0.0, 0.0), None);
        assert_eq!(w.add(25.0, 0.0), Some((2, 0)));
        assert_eq!(w.add(5.0, 0.0), Some((1, 0)), "5 left over, plus 5");
    }

    #[test]
    fn scrolling_down_sends_negative_dy_and_right_sends_positive_dx() {
        let mut w = Wheel::default();
        assert_eq!(w.add(0.0, 10.0), Some((0, -1)));
        assert_eq!(w.add(0.0, -10.0), Some((0, 1)));
        assert_eq!(w.add(10.0, 0.0), Some((1, 0)));
        assert_eq!(w.add(-10.0, 0.0), Some((-1, 0)));
        assert_eq!(w.add(-30.0, 20.0), Some((-3, -2)), "both axes, one message");
    }

    #[test]
    fn the_wheel_carries_negative_remainders_toward_zero() {
        let mut w = Wheel::default();
        assert_eq!(w.add(0.0, -15.0), Some((0, 1)));
        assert_eq!(w.add(0.0, -5.0), Some((0, 1)), "-5 left over, plus -5");
        assert_eq!(w.add(0.0, 0.0), None);
    }

    #[test]
    fn the_wheel_clamps_and_ignores_non_finite_deltas() {
        let mut w = Wheel::default();
        // 1000 points is 100 steps, inside a signed byte.
        assert_eq!(w.add(1.0e9, 1.0e9), Some((100, -100)));
        assert_eq!(w.add(-1.0e9, -1.0e9), Some((-100, 100)));
        assert_eq!(w.add(f32::NAN, 50.0), None);
        assert_eq!(w.add(10.0, f32::INFINITY), None);
        assert_eq!(
            w.add(0.0, 10.0),
            Some((0, -1)),
            "ignored deltas left no trace"
        );
    }

    #[test]
    fn the_wheel_can_be_reset() {
        let mut w = Wheel::default();
        assert_eq!(w.add(0.0, 9.0), None);
        w.reset();
        assert_eq!(w.add(0.0, 9.0), None, "the 9 points were forgotten");
    }

    #[test]
    fn line_breaks_become_newlines() {
        assert_eq!(normalize_newlines("a\r\nb\rc\nd"), "a\nb\nc\nd");
        assert_eq!(normalize_newlines("\r\n\r\n"), "\n\n");
        assert_eq!(normalize_newlines("plain"), "plain");
    }

    #[test]
    fn untypable_lists_each_character_once_in_order() {
        assert_eq!(untypable("hello, world\n\tok ~"), Vec::<char>::new());
        assert_eq!(untypable("é a ü é €"), vec!['é', 'ü', '€']);
        assert_eq!(untypable("a\u{7f}b\u{0}"), vec!['\u{7f}', '\u{0}']);
        assert_eq!(untypable("\r"), vec!['\r']);
        assert_eq!(
            untypable(&normalize_newlines("a\r\nb\rc")),
            Vec::<char>::new()
        );
        assert_eq!(untypable("日本"), vec!['日', '本']);
    }
}
