//! The API client and both WebSockets against the in-process fake kvmd.

use std::time::Duration;

use halo_pikvm_testserver::{Clip, HidEvent, Script, TestKvmd, PASSWORD, USER};
use halo_proto_pikvm::control::{self, Button, ControlIn};
use halo_proto_pikvm::socket::{open_control, open_media, MediaEvent};
use halo_proto_pikvm::{tls, AuthToken, Kvm, PiKvmError};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(5);

fn kvm(server: &TestKvmd) -> Kvm {
    Kvm::new("127.0.0.1", server.port(), server.certificate_fingerprint()).with_timeout(WAIT)
}

async fn signed_in(server: &TestKvmd) -> (Kvm, AuthToken) {
    let kvm = kvm(server);
    let token = kvm.login(USER, PASSWORD).await.unwrap();
    (kvm, token)
}

/// An Annex-B SPS NAL unit (type 7) starts a key frame's data.
fn has_sps(data: &[u8]) -> bool {
    data.windows(4)
        .any(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == 7)
}

#[tokio::test]
async fn open_reports_the_certificate_and_checks_the_expected_one() {
    let server = TestKvmd::start(Script::default()).await;
    let (_tls, info) = tls::open("127.0.0.1", server.port(), WAIT, None)
        .await
        .unwrap();
    assert_eq!(info.sha256, server.certificate_fingerprint());
    // The handshake never asks the OS.
    assert!(!info.trusted_by_system);
    let other = "00:11:22";
    let err = tls::open("127.0.0.1", server.port(), WAIT, Some(other))
        .await
        .err();
    assert_eq!(err, Some(PiKvmError::CertChanged));
    let accepted = server.certificate_fingerprint();
    assert!(tls::open("127.0.0.1", server.port(), WAIT, Some(&accepted))
        .await
        .is_ok());
}

#[tokio::test]
async fn a_rotated_certificate_is_refused() {
    let server = TestKvmd::start(Script::default()).await;
    let kvm = kvm(&server);
    assert!(kvm.login(USER, PASSWORD).await.is_ok());
    server.rotate_cert();
    assert_eq!(
        kvm.login(USER, PASSWORD).await.err(),
        Some(PiKvmError::CertChanged)
    );
}

#[tokio::test]
async fn login_gives_a_token_and_is_recorded() {
    let server = TestKvmd::start(Script::default()).await;
    let kvm = kvm(&server);
    let token = kvm.login(USER, PASSWORD).await.unwrap();
    assert!(!token.as_str().is_empty());
    assert_eq!(
        kvm.login(USER, "wrong").await.err(),
        Some(PiKvmError::BadCredentials)
    );
    let logins = server.logins();
    assert_eq!(logins.len(), 2);
    assert!(logins[0].ok && logins[0].user == USER);
    assert!(!logins[1].ok);
}

#[tokio::test]
async fn logout_ends_the_session() {
    let server = TestKvmd::start(Script::default()).await;
    let (kvm, token) = signed_in(&server).await;
    kvm.print(&token, "x").await.unwrap();
    kvm.logout(&token).await.unwrap();
    assert_eq!(server.logouts(), 1);
    assert_eq!(
        kvm.print(&token, "y").await.err(),
        Some(PiKvmError::BadCredentials)
    );
}

#[tokio::test]
async fn print_sends_normalized_text() {
    let server = TestKvmd::start(Script::default()).await;
    let (kvm, token) = signed_in(&server).await;
    kvm.print(&token, "a\r\nb").await.unwrap();
    assert_eq!(server.printed(), vec!["a\nb".to_string()]);
}

#[tokio::test]
async fn an_expired_token_is_refused_everywhere() {
    let server = TestKvmd::start(Script::default()).await;
    let (kvm, token) = signed_in(&server).await;
    server.expire_tokens();
    assert_eq!(
        kvm.print(&token, "x").await.err(),
        Some(PiKvmError::BadCredentials)
    );
    assert_eq!(
        open_control(&kvm, &token).await.err(),
        Some(PiKvmError::BadCredentials)
    );
    assert_eq!(
        open_media(&kvm, &token).await.err(),
        Some(PiKvmError::BadCredentials)
    );
}

#[tokio::test]
async fn debug_never_shows_the_token() {
    let server = TestKvmd::start(Script::default()).await;
    let (kvm, token) = signed_in(&server).await;
    assert!(!format!("{kvm:?}").contains(token.as_str()));
    assert!(!format!("{token:?}").contains(token.as_str()));
}

#[tokio::test]
async fn the_control_socket_asks_for_the_stream() {
    // kvmd runs the streamer, and so sends video, only while a control socket
    // that asked for it is open. With `stream=0` a session got no picture
    // unless the KVM's web page happened to be open somewhere.
    let server = TestKvmd::start(Script::default()).await;
    let (kvm, token) = signed_in(&server).await;
    let (mut tx, _rx) = open_control(&kvm, &token).await.unwrap();
    assert_eq!(server.stream_clients(), 1);
    tx.close().await;
}

#[tokio::test]
async fn control_reports_the_signal_and_answers_pings() {
    let server = TestKvmd::start(Script::default()).await;
    let (kvm, token) = signed_in(&server).await;
    let (mut tx, mut rx) = open_control(&kvm, &token).await.unwrap();
    assert_eq!(
        timeout(WAIT, rx.next()).await.unwrap().unwrap(),
        ControlIn::Streamer { online: Some(true) }
    );
    tx.send(control::PING.to_vec()).await.unwrap();
    assert_eq!(
        timeout(WAIT, rx.next()).await.unwrap().unwrap(),
        ControlIn::Pong
    );
    server.set_signal(false);
    assert_eq!(
        timeout(WAIT, rx.next()).await.unwrap().unwrap(),
        ControlIn::Streamer {
            online: Some(false)
        }
    );
    tx.close().await;
}

#[tokio::test]
async fn control_input_reaches_the_target_unchanged() {
    let server = TestKvmd::start(Script::default()).await;
    let (kvm, token) = signed_in(&server).await;
    let (mut tx, mut rx) = open_control(&kvm, &token).await.unwrap();
    tx.send(control::key("KeyA", true)).await.unwrap();
    tx.send(control::key("KeyA", false)).await.unwrap();
    tx.send(control::mouse_button(Button::Left, true))
        .await
        .unwrap();
    tx.send(control::mouse_button(Button::Middle, true))
        .await
        .unwrap();
    tx.send(control::mouse_button(Button::Left, false))
        .await
        .unwrap();
    tx.send(control::mouse_move(-100, 20000)).await.unwrap();
    tx.send(control::wheel(-3, 4)).await.unwrap();
    // A pong shows the server has read everything sent before the ping.
    tx.send(control::PING.to_vec()).await.unwrap();
    timeout(WAIT, async {
        while rx.next().await.unwrap() != ControlIn::Pong {}
    })
    .await
    .expect("server did not acknowledge the input");
    assert_eq!(
        server.hid_events(),
        vec![
            HidEvent::Key {
                name: "KeyA".into(),
                down: true
            },
            HidEvent::Key {
                name: "KeyA".into(),
                down: false
            },
            HidEvent::Button {
                name: "left".into(),
                down: true
            },
            HidEvent::Button {
                name: "middle".into(),
                down: true
            },
            HidEvent::Button {
                name: "left".into(),
                down: false
            },
            HidEvent::Move { x: -100, y: 20000 },
            HidEvent::Wheel { dx: -3, dy: 4 },
        ]
    );
}

#[tokio::test]
async fn dropped_connections_end_the_control_socket() {
    let server = TestKvmd::start(Script::default()).await;
    let (kvm, token) = signed_in(&server).await;
    let (_tx, mut rx) = open_control(&kvm, &token).await.unwrap();
    rx.next().await.unwrap();
    server.drop_connections();
    assert_eq!(
        timeout(WAIT, rx.next()).await.unwrap().err(),
        Some(PiKvmError::Closed)
    );
}

#[tokio::test]
async fn media_offers_h264_and_starts_with_a_key_frame() {
    let server = TestKvmd::start(Script::default()).await;
    let (kvm, token) = signed_in(&server).await;
    // kvmd sends video only while a control socket that asked for it is open.
    let _viewer = open_control(&kvm, &token).await.unwrap();
    let (info, mut tx, mut rx) = open_media(&kvm, &token).await.unwrap();
    assert!(info.h264);
    assert_eq!(info.profile_level_id.as_deref(), Some("42E01F"));
    let MediaEvent::Video(first) = timeout(WAIT, rx.next()).await.unwrap().unwrap() else {
        panic!("expected video");
    };
    assert!(first.key);
    assert!(has_sps(&first.data));
    for _ in 0..5 {
        let event = timeout(WAIT, rx.next()).await.unwrap().unwrap();
        assert!(matches!(event, MediaEvent::Video(_)));
    }
    tx.close().await;
}

#[tokio::test]
async fn media_keyframe_requests_and_pings_are_answered() {
    let server = TestKvmd::start(Script::default()).await;
    let (kvm, token) = signed_in(&server).await;
    let (_info, mut tx, mut rx) = open_media(&kvm, &token).await.unwrap();
    tx.request_keyframe().await.unwrap();
    tx.ping().await.unwrap();
    loop {
        if timeout(WAIT, rx.next()).await.unwrap().unwrap() == MediaEvent::Pong {
            break;
        }
    }
    // The pong comes after both requests; opening asked for the first.
    assert_eq!(server.keyframe_requests(), 2);
}

#[tokio::test]
async fn a_jpeg_only_kvm_is_no_h264() {
    let server = TestKvmd::start(Script {
        h264: false,
        ..Script::default()
    })
    .await;
    let (kvm, token) = signed_in(&server).await;
    assert_eq!(
        open_media(&kvm, &token).await.err(),
        Some(PiKvmError::NoH264)
    );
}

#[tokio::test]
async fn dropped_connections_end_the_media_socket() {
    let server = TestKvmd::start(Script::default()).await;
    let (kvm, token) = signed_in(&server).await;
    let _viewer = open_control(&kvm, &token).await.unwrap();
    let (_info, _tx, mut rx) = open_media(&kvm, &token).await.unwrap();
    rx.next().await.unwrap();
    server.drop_connections();
    let end = loop {
        match timeout(WAIT, rx.next()).await.unwrap() {
            Ok(_) => continue,
            Err(e) => break e,
        }
    };
    assert_eq!(end, PiKvmError::Closed);
}

#[tokio::test]
async fn next_is_cancel_safe() {
    let unit = |n: u8| {
        let mut au = vec![0, 0, 0, 1, 0x65];
        au.extend(std::iter::repeat_n(n, 200_000));
        au
    };
    let server = TestKvmd::start(Script {
        clip: Clip::Custom((0..8).map(unit).collect()),
        fps: 20,
        ..Script::default()
    })
    .await;
    let (kvm, token) = signed_in(&server).await;
    let _viewer = open_control(&kvm, &token).await.unwrap();
    let (_info, _tx, mut rx) = open_media(&kvm, &token).await.unwrap();
    let mut frames = 0;
    let mut cancelled = 0;
    let mut next_tag = None;
    while frames < 9 {
        match timeout(Duration::from_millis(1), rx.next()).await {
            Err(_) => cancelled += 1,
            Ok(Ok(MediaEvent::Video(frame))) => {
                // Whole, never a torn or repeated piece.
                assert_eq!(frame.data.len(), 5 + 200_000);
                let tag = frame.data[5];
                assert!(tag < 8);
                assert!(frame.data[5..].iter().all(|b| *b == tag));
                if let Some(expected) = next_tag {
                    assert_eq!(tag, expected);
                }
                next_tag = Some((tag + 1) % 8);
                frames += 1;
            }
            Ok(other) => panic!("unexpected {other:?}"),
        }
        assert!(cancelled < 5_000, "no frame arrived");
    }
    assert!(cancelled > 0, "the test never cancelled a read");
}
