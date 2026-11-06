//! The checks every recorded set of fixtures must pass: the shipping parsers
//! read them and the video decodes. A file that isn't there is skipped with a
//! note. Shared by `fixtures.rs` (the committed recording) and `capture.rs`
//! (a recording of the test server).

use std::fs;
use std::path::Path;

use halo_h264::{nal_type, nal_units, parse_sps, SpsInfo};
use halo_proto_pikvm::control::{parse_text, ControlIn};
use halo_proto_pikvm::media::{self, parse_media_info, MediaIn};
use serde_json::Value;

fn read(dir: &Path, name: &str) -> Option<Vec<u8>> {
    match fs::read(dir.join(name)) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("{name}: not recorded yet");
            None
        }
        Err(e) => panic!("{name}: {e}"),
    }
}

fn text(dir: &Path, name: &str) -> Option<String> {
    read(dir, name).map(|b| String::from_utf8(b).unwrap_or_else(|_| panic!("{name} isn't UTF-8")))
}

fn info_is_a_kvmd_reply_with_a_version(dir: &Path) {
    let Some(body) = text(dir, "info.json") else {
        return;
    };
    let info: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(info["ok"], true);
    assert!(info
        .pointer("/result/system/kvmd/version")
        .is_some_and(Value::is_string));
}

/// Redacting a recorded JSON file again changes nothing: it went through the allowlist.
#[cfg(feature = "capture")]
fn json_is_already_redacted(dir: &Path) {
    use halo_proto_pikvm::capture::{redact_info, redact_media_event, redact_streamer_event};
    type Redact = fn(&[u8]) -> Option<String>;
    let files: [(&str, Redact); 3] = [
        ("info.json", redact_info),
        ("media-event.json", redact_media_event),
        ("streamer-event.json", redact_streamer_event),
    ];
    for (name, redact) in files {
        if let Some(body) = text(dir, name) {
            assert_eq!(
                redact(body.as_bytes()).unwrap(),
                body,
                "{name} isn't redacted"
            );
        }
    }
}

fn the_media_event_offers_h264(dir: &Path) {
    let Some(body) = text(dir, "media-event.json") else {
        return;
    };
    let info = parse_media_info(&body).unwrap();
    assert!(info.h264, "the recorded KVM offers no H.264");
    println!("profile_level_id {:?}", info.profile_level_id);
}

fn the_streamer_event_is_read(dir: &Path) {
    let Some(body) = text(dir, "streamer-event.json") else {
        return;
    };
    assert_ne!(parse_text(&body), ControlIn::Other);
}

/// The index's entries, each as (offset, len, key).
fn index(body: &str) -> Vec<(usize, usize, bool)> {
    let value: Value = serde_json::from_str(body).unwrap();
    value
        .as_array()
        .expect("video-index.json isn't a list")
        .iter()
        .map(|e| {
            (
                e["offset"].as_u64().unwrap() as usize,
                e["len"].as_u64().unwrap() as usize,
                e["key"].as_bool().unwrap(),
            )
        })
        .collect()
}

fn sps_of(unit: &[u8]) -> Option<SpsInfo> {
    nal_units(unit)
        .into_iter()
        .find(|n| nal_type(n) == 7)
        .map(|n| parse_sps(n).expect("the SPS doesn't parse"))
}

fn the_video_matches_its_index_and_decodes(dir: &Path) {
    let (video, entries) = match (read(dir, "video.h264"), text(dir, "video-index.json")) {
        (Some(video), Some(entries)) => (video, index(&entries)),
        (None, None) => return,
        _ => panic!("video.h264 and video-index.json go together"),
    };
    assert!(!entries.is_empty());
    let mut next = 0;
    for &(offset, len, _) in &entries {
        assert_eq!(offset, next, "the access units aren't contiguous");
        next = offset + len;
    }
    assert_eq!(next, video.len(), "the index doesn't cover the video");
    assert!(entries[0].2, "the video doesn't start at a key frame");
    let units: Vec<(&[u8], bool)> = entries
        .iter()
        .map(|&(offset, len, key)| (&video[offset..offset + len], key))
        .collect();

    // Each unit round-trips through the media socket's framing, and the
    // key flag agrees with the stream: key units carry an IDR slice.
    for &(unit, key) in &units {
        let mut message = vec![1, u8::from(key)];
        message.extend_from_slice(unit);
        assert_eq!(
            media::parse_binary(&message),
            MediaIn::Video { key, data: unit }
        );
        let has_idr = nal_units(unit).iter().any(|n| nal_type(n) == 5);
        assert_eq!(has_idr, key, "the key flag disagrees with the slice type");
    }

    let size = sps_of(units[0].0).expect("the first key frame has no SPS");
    println!("{}x{}, {} frames", size.width, size.height, units.len());
    assert!(size.width > 0 && size.height > 0);

    #[cfg(target_vendor = "apple")]
    {
        let mut decoder = halo_h264::platform_decoder();
        let mut pictures = 0;
        for &(unit, _) in &units {
            decoder
                .decode(unit, &mut |frame| {
                    assert_eq!((frame.width, frame.height), (size.width, size.height));
                    pictures += 1;
                })
                .expect("the recorded video doesn't decode");
        }
        println!("{pictures} pictures decoded");
        assert!(pictures > 0);
    }
}

/// Every check, on whatever files `dir` holds.
pub fn check_all(dir: &Path) {
    info_is_a_kvmd_reply_with_a_version(dir);
    #[cfg(feature = "capture")]
    json_is_already_redacted(dir);
    the_media_event_offers_h264(dir);
    the_streamer_event_is_read(dir);
    the_video_matches_its_index_and_decodes(dir);
}
