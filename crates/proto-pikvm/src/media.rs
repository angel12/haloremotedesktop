//! The media WebSocket (`/api/media/ws`): what the KVM offers, the request to
//! start H.264, and the video frames that follow.

use serde::Deserialize;

use crate::PiKvmError;

/// The request for H.264 video, sent as a text message after the offer.
pub const START_H264: &str = r#"{"event_type":"start","event":{"type":"video","format":"h264"}}"#;

/// A keep-alive ping; the server answers with the single byte `0xFF`.
pub const PING: [u8; 1] = [0];

/// Asks for a key frame, as a binary message.
pub const KEYFRAME: [u8; 1] = [1];

const VIDEO: u8 = 1;
const PONG: u8 = 0xff;

/// The video the KVM offers in its first message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaInfo {
    pub h264: bool,
    pub profile_level_id: Option<String>,
}

#[derive(Deserialize)]
struct Offer {
    event_type: String,
    event: OfferEvent,
}

#[derive(Deserialize)]
struct OfferEvent {
    video: Option<Video>,
}

#[derive(Deserialize)]
struct Video {
    h264: Option<H264>,
}

#[derive(Deserialize)]
struct H264 {
    profile_level_id: Option<String>,
}

/// Reads the first text message. A message that isn't a `media` event, or
/// isn't JSON, is a protocol error. A JPEG-only offer is `Ok` with `h264`
/// false; the caller turns that into `NoH264`.
pub fn parse_media_info(text: &str) -> Result<MediaInfo, PiKvmError> {
    // What the server sent reaches a user-facing error only as a short, quoted
    // excerpt; serde_json's own messages can quote the input, so only where
    // it went wrong is kept.
    let offer: Offer = serde_json::from_str(text).map_err(|e| {
        PiKvmError::Protocol(format!(
            "/api/media/ws: unreadable offer (line {}, column {})",
            e.line(),
            e.column()
        ))
    })?;
    if offer.event_type != "media" {
        return Err(PiKvmError::Protocol(format!(
            "/api/media/ws: expected a media event, got {:?}",
            excerpt(&offer.event_type)
        )));
    }
    let h264 = offer.event.video.and_then(|v| v.h264);
    Ok(MediaInfo {
        h264: h264.is_some(),
        profile_level_id: h264.and_then(|h| h.profile_level_id),
    })
}

/// At most this many characters of a server's text go into an error.
const EXCERPT: usize = 32;

/// The start of `text`, for an error message.
fn excerpt(text: &str) -> String {
    text.chars().take(EXCERPT).collect()
}

/// A binary message from the media socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaIn<'a> {
    /// An Annex-B access unit; `key` marks a key frame.
    Video {
        key: bool,
        data: &'a [u8],
    },
    Pong,
    Other,
}

/// Reads a binary message: `[1, key, access unit...]` is video, `[0xFF]` the
/// pong. A video message too short to hold its flag is `Other`.
pub fn parse_binary(data: &[u8]) -> MediaIn<'_> {
    match data {
        [VIDEO, key, rest @ ..] => MediaIn::Video {
            key: *key != 0,
            data: rest,
        },
        [PONG] => MediaIn::Pong,
        _ => MediaIn::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offer_names_h264_and_its_profile() {
        let info = parse_media_info(
            r#"{"event_type":"media","event":{"video":{"h264":{"profile_level_id":"42E01F"}}}}"#,
        )
        .unwrap();
        assert_eq!(
            info,
            MediaInfo {
                h264: true,
                profile_level_id: Some("42E01F".into())
            }
        );
    }

    #[test]
    fn an_h264_offer_without_a_profile_is_still_h264() {
        let info =
            parse_media_info(r#"{"event_type":"media","event":{"video":{"h264":{}}}}"#).unwrap();
        assert_eq!(
            info,
            MediaInfo {
                h264: true,
                profile_level_id: None
            }
        );
    }

    #[test]
    fn a_jpeg_only_offer_has_no_h264() {
        let info =
            parse_media_info(r#"{"event_type":"media","event":{"video":{"jpeg":{}}}}"#).unwrap();
        assert_eq!(
            info,
            MediaInfo {
                h264: false,
                profile_level_id: None
            }
        );
        let info = parse_media_info(r#"{"event_type":"media","event":{}}"#).unwrap();
        assert!(!info.h264);
    }

    #[test]
    fn anything_else_is_a_protocol_error() {
        for text in [
            "garbage",
            "",
            r#"{"event_type":"start","event":{}}"#,
            r#"{"event_type":"media"}"#,
            r#"{"event":{"video":{"h264":{}}}}"#,
        ] {
            assert!(
                matches!(parse_media_info(text), Err(PiKvmError::Protocol(_))),
                "{text}"
            );
        }
    }

    #[test]
    fn what_the_server_sent_reaches_the_error_short_and_quoted() {
        let long = "x".repeat(10_000);
        let text = format!(r#"{{"event_type":"xxxx\u0007{long}","event":{{}}}}"#);
        let Err(PiKvmError::Protocol(message)) = parse_media_info(&text) else {
            panic!("expected a protocol error");
        };
        assert!(message.len() < 200, "{} bytes", message.len());
        assert!(message.contains(r#""xxxx\u{7}x"#), "{message}");
        assert!(!message.contains('\u{7}'), "{message}");
        let garbage = format!("{{{long}");
        let Err(PiKvmError::Protocol(message)) = parse_media_info(&garbage) else {
            panic!("expected a protocol error");
        };
        assert!(message.len() < 200, "{} bytes", message.len());
    }

    #[test]
    fn the_start_request_is_valid_json_for_h264() {
        let value: serde_json::Value = serde_json::from_str(START_H264).unwrap();
        assert_eq!(value["event_type"], "start");
        assert_eq!(value["event"]["type"], "video");
        assert_eq!(value["event"]["format"], "h264");
        assert_eq!(PING, [0]);
        assert_eq!(KEYFRAME, [1]);
    }

    #[test]
    fn video_frames_carry_a_key_flag_and_the_access_unit() {
        // The first bytes of the real device's first frame.
        let frame = [0x01, 0x01, 0x00, 0x00, 0x00, 0x01, 0x67, 0x64];
        match parse_binary(&frame) {
            MediaIn::Video { key, data } => {
                assert!(key);
                assert_eq!(data, [0x00, 0x00, 0x00, 0x01, 0x67, 0x64]);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            parse_binary(&[0x01, 0x00, 0xaa]),
            MediaIn::Video {
                key: false,
                data: &[0xaa]
            }
        );
        assert_eq!(
            parse_binary(&[0x01, 0x01]),
            MediaIn::Video {
                key: true,
                data: &[]
            }
        );
    }

    #[test]
    fn pongs_and_short_or_unknown_frames() {
        assert_eq!(parse_binary(&[0xff]), MediaIn::Pong);
        assert_eq!(parse_binary(&[0x01]), MediaIn::Other);
        assert_eq!(parse_binary(&[]), MediaIn::Other);
        assert_eq!(parse_binary(&[0x02, 0x00, 0x00]), MediaIn::Other);
        assert_eq!(parse_binary(&[0xff, 0x00]), MediaIn::Other);
    }
}
