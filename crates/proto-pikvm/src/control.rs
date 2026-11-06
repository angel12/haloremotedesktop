//! The control WebSocket (`/api/ws`): binary messages to the KVM for keys, the
//! mouse and the wheel, and the few things Halo reads back.

use serde::Deserialize;

/// A keep-alive ping; the server answers with the single byte `0xFF`.
pub const PING: [u8; 1] = [0];

const PONG: u8 = 0xff;
const KEY: u8 = 1;
const MOUSE_BUTTON: u8 = 2;
const MOUSE_MOVE: u8 = 3;
const MOUSE_WHEEL: u8 = 5;

/// A mouse button kvmd takes by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

impl Button {
    fn name(self) -> &'static str {
        match self {
            Button::Left => "left",
            Button::Middle => "middle",
            Button::Right => "right",
        }
    }
}

/// A key press or release: `[1, state, name...]`. `name` is a browser
/// `KeyboardEvent.code` (see `input::key_name`). The second flag bit kvmd
/// calls `finish` is never set.
pub fn key(name: &str, down: bool) -> Vec<u8> {
    let mut msg = Vec::with_capacity(2 + name.len());
    msg.push(KEY);
    msg.push(u8::from(down));
    msg.extend_from_slice(name.as_bytes());
    msg
}

/// A mouse button press or release: `[2, state, name...]`.
pub fn mouse_button(button: Button, down: bool) -> Vec<u8> {
    let mut msg = vec![MOUSE_BUTTON, u8::from(down)];
    msg.extend_from_slice(button.name().as_bytes());
    msg
}

/// An absolute pointer move: `[3, x_hi, x_lo, y_hi, y_lo]`, both big-endian
/// `i16` (see `input::remap`).
pub fn mouse_move(x: i16, y: i16) -> Vec<u8> {
    let [xh, xl] = x.to_be_bytes();
    let [yh, yl] = y.to_be_bytes();
    vec![MOUSE_MOVE, xh, xl, yh, yl]
}

/// A wheel move in steps: `[5, 0, dx, dy]` (the zero is kvmd's "squash" flag).
/// The signs are kvmd's: positive `dy` scrolls up (see `input::Wheel`).
pub fn wheel(dx: i8, dy: i8) -> Vec<u8> {
    vec![MOUSE_WHEEL, 0, dx.to_be_bytes()[0], dy.to_be_bytes()[0]]
}

/// What Halo takes from a message of the control socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlIn {
    Pong,
    /// The video source's state. `None` when the message doesn't say.
    Streamer {
        online: Option<bool>,
    },
    Other,
}

#[derive(Deserialize)]
struct Envelope {
    event_type: String,
    event: Option<StreamerEvent>,
}

#[derive(Deserialize)]
struct StreamerEvent {
    // `Some(None)` is an explicit `null`: the streamer isn't running.
    #[serde(default, deserialize_with = "present")]
    streamer: Option<Option<Streamer>>,
}

#[derive(Deserialize)]
struct Streamer {
    source: Option<Source>,
}

#[derive(Deserialize)]
struct Source {
    online: Option<bool>,
}

fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

/// Reads a text message. Only `streamer` events matter: `"streamer": null`
/// means offline, a `source.online` flag says so itself, and anything absent
/// stays `None`. Everything else, malformed JSON included, is `Other`.
pub fn parse_text(text: &str) -> ControlIn {
    let Ok(envelope) = serde_json::from_str::<Envelope>(text) else {
        return ControlIn::Other;
    };
    if envelope.event_type != "streamer" {
        return ControlIn::Other;
    }
    let online = match envelope.event.and_then(|e| e.streamer) {
        None => None,
        Some(None) => Some(false),
        Some(Some(streamer)) => streamer.source.and_then(|s| s.online),
    };
    ControlIn::Streamer { online }
}

/// Reads a binary message: `[0xFF]` is the pong.
pub fn parse_binary(data: &[u8]) -> ControlIn {
    match data {
        [PONG] => ControlIn::Pong,
        _ => ControlIn::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_a_state_byte_and_the_name() {
        assert_eq!(key("KeyA", true), b"\x01\x01KeyA");
        assert_eq!(key("KeyA", false), b"\x01\x00KeyA");
        assert_eq!(key("ControlLeft", true), b"\x01\x01ControlLeft");
    }

    #[test]
    fn mouse_buttons_are_a_state_byte_and_the_name() {
        assert_eq!(mouse_button(Button::Left, true), b"\x02\x01left");
        assert_eq!(mouse_button(Button::Left, false), b"\x02\x00left");
        assert_eq!(mouse_button(Button::Middle, true), b"\x02\x01middle");
        assert_eq!(mouse_button(Button::Right, false), b"\x02\x00right");
    }

    #[test]
    fn moves_are_big_endian_i16() {
        assert_eq!(mouse_move(0, 0), [3, 0, 0, 0, 0]);
        assert_eq!(mouse_move(1, 2), [3, 0, 1, 0, 2]);
        assert_eq!(mouse_move(0x1234, 0x5678), [3, 0x12, 0x34, 0x56, 0x78]);
        assert_eq!(mouse_move(-1, -32768), [3, 0xff, 0xff, 0x80, 0x00]);
        assert_eq!(mouse_move(32767, -2), [3, 0x7f, 0xff, 0xff, 0xfe]);
    }

    #[test]
    fn the_wheel_is_two_signed_bytes() {
        assert_eq!(wheel(0, 0), [5, 0, 0, 0]);
        assert_eq!(wheel(1, 2), [5, 0, 1, 2]);
        assert_eq!(wheel(-1, -128), [5, 0, 0xff, 0x80]);
        assert_eq!(wheel(127, -3), [5, 0, 0x7f, 0xfd]);
    }

    #[test]
    fn the_ping_is_one_zero_byte() {
        assert_eq!(PING, [0]);
        assert_eq!(parse_binary(&[0xff]), ControlIn::Pong);
        assert_eq!(parse_binary(&[0x00]), ControlIn::Other);
        assert_eq!(parse_binary(&[0xff, 0xff]), ControlIn::Other);
        assert_eq!(parse_binary(&[]), ControlIn::Other);
    }

    #[test]
    fn a_streamer_event_says_whether_the_source_is_online() {
        let online = r#"{"event_type":"streamer","event":{"streamer":{"source":{"online":true,"resolution":{"width":1920,"height":1080}}},"features":{"h264":true}}}"#;
        assert_eq!(
            parse_text(online),
            ControlIn::Streamer { online: Some(true) }
        );
        let offline = r#"{"event_type":"streamer","event":{"streamer":{"source":{"online":false,"resolution":{"width":640,"height":480}}}}}"#;
        assert_eq!(
            parse_text(offline),
            ControlIn::Streamer {
                online: Some(false)
            }
        );
    }

    #[test]
    fn a_null_streamer_is_offline() {
        assert_eq!(
            parse_text(r#"{"event_type":"streamer","event":{"streamer":null}}"#),
            ControlIn::Streamer {
                online: Some(false)
            }
        );
    }

    #[test]
    fn a_partial_streamer_event_leaves_online_unknown() {
        for text in [
            r#"{"event_type":"streamer","event":{"features":{"h264":true}}}"#,
            r#"{"event_type":"streamer","event":{"streamer":{}}}"#,
            r#"{"event_type":"streamer","event":{"streamer":{"source":{}}}}"#,
            r#"{"event_type":"streamer","event":{"streamer":{"source":{"resolution":{"width":1,"height":2}}}}}"#,
            r#"{"event_type":"streamer","event":{}}"#,
            r#"{"event_type":"streamer"}"#,
        ] {
            assert_eq!(
                parse_text(text),
                ControlIn::Streamer { online: None },
                "{text}"
            );
        }
    }

    #[test]
    fn other_events_and_garbage_are_other() {
        for text in [
            r#"{"event_type":"hid","event":{"online":true}}"#,
            r#"{"event_type":"info","event":{}}"#,
            r#"{"event":{"streamer":null}}"#,
            r#"{"event_type":"streamer","event":"nope"}"#,
            "not json",
            "",
            "[]",
        ] {
            assert_eq!(parse_text(text), ControlIn::Other, "{text}");
        }
    }
}
