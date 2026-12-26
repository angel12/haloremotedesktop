use std::sync::Arc;
use std::time::Duration;

use halo_framebuffer::Framebuffer;
use halo_proto_rdp::display::DisplayRequest;
use halo_proto_rdp::input::{key, text_events, usage_to_scancode, Button};
use halo_proto_rdp::{
    connect, ConnectParams, RdpCredential, RdpError, RdpEvent, RdpReader, RdpWriter,
};
use halo_rdp_testserver::{
    pattern, EndReason, Pointer, RdpLog, TestRdpConfig, TestRdpServer, PASSWORD, POINTER_SIZE, USER,
};
use zeroize::Zeroizing;

const WAIT: Duration = Duration::from_secs(10);

struct Session {
    server: TestRdpServer,
    fb: Arc<Framebuffer>,
    reader: RdpReader,
    writer: RdpWriter,
    audio: Option<Arc<halo_proto_rdp::AudioQueue>>,
}

async fn start(config: TestRdpConfig, tweak: impl FnOnce(&mut ConnectParams)) -> Session {
    let server = TestRdpServer::start(config).await;
    let mut params = ConnectParams::new("127.0.0.1", server.port());
    params.desktop = DisplayRequest::fit(640, 480, 100);
    tweak(&mut params);
    let credential = RdpCredential::new(USER, "", Zeroizing::new(PASSWORD.to_owned()));
    let connected = connect(&params)
        .await
        .unwrap()
        .sign_in(Some(&credential))
        .await
        .unwrap();
    let audio = connected.audio();
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (reader, writer) = connected.start(fb.clone());
    Session {
        server,
        fb,
        reader,
        writer,
        audio,
    }
}

/// The next event that `pick` accepts, skipping others.
async fn until<T>(reader: &mut RdpReader, mut pick: impl FnMut(RdpEvent) -> Option<T>) -> T {
    tokio::time::timeout(WAIT, async {
        loop {
            if let Some(v) = pick(reader.next().await) {
                return v;
            }
        }
    })
    .await
    .expect("timed out waiting for an event")
}

/// Waits until the server's log satisfies `ok`.
async fn log_until(server: &TestRdpServer, ok: impl Fn(&RdpLog) -> bool) -> RdpLog {
    tokio::time::timeout(WAIT, async {
        loop {
            let log = server.log();
            if ok(&log) {
                return log;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("timed out waiting for the server")
}

/// Waits until the framebuffer shows the test pattern at `w` × `h`.
async fn shows_pattern(fb: &Framebuffer, w: u32, h: u32) {
    let want = pattern(w as u16, h as u16);
    tokio::time::timeout(WAIT, async {
        loop {
            if fb.size() == (w, h) {
                let ok = fb.write(|px| {
                    (0..h).step_by(7).all(|y| {
                        (0..w).step_by(13).all(|x| {
                            let i = ((y * w + x) * 4) as usize;
                            px.pixel(x, y) == [want[i], want[i + 1], want[i + 2], 255]
                        })
                    })
                });
                if ok {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the pattern never showed");
}

#[tokio::test]
async fn the_first_frame_and_pointer_arrive() {
    let mut s = start(TestRdpConfig::default(), |_| {}).await;
    assert_eq!(
        until(&mut s.reader, |e| match e {
            RdpEvent::Resized { width, height } => Some((width, height)),
            _ => None,
        })
        .await,
        (640, 480)
    );
    shows_pattern(&s.fb, 640, 480).await;
    assert_eq!(
        s.server.log().initial_sizes,
        vec![(640, 480)],
        "the size asked for"
    );
    let (w, rgba) = until(&mut s.reader, |e| match e {
        RdpEvent::Cursor { width, rgba, .. } if width > 0 => Some((width, rgba)),
        _ => None,
    })
    .await;
    assert_eq!(w, u32::from(POINTER_SIZE));
    assert_eq!(&rgba[..4], &[0xff, 0, 0, 0xff], "red, as straight RGBA");
}

/// A phone-sized desktop's first paint is hundreds of PDUs at once; the
/// session must take them at its own pace rather than end.
#[tokio::test]
async fn a_large_first_paint_does_not_end_the_session() {
    let mut s = start(TestRdpConfig::default(), |p| {
        p.desktop = DisplayRequest::fit(1206, 2622, 100);
    })
    .await;
    let lost = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let RdpEvent::Lost(e) = s.reader.next().await {
                return e;
            }
        }
    })
    .await;
    assert!(lost.is_err(), "the session ended: {lost:?}");
    shows_pattern(&s.fb, 1206, 2622).await;
}

#[tokio::test]
async fn a_resize_reactivates_at_the_new_size_and_scale() {
    let mut s = start(TestRdpConfig::default(), |_| {}).await;
    shows_pattern(&s.fb, 640, 480).await;
    let epoch = s.fb.epoch();
    s.writer.resize(DisplayRequest::fit(801, 600, 200)).await;
    let log = log_until(&s.server, |l| !l.layouts.is_empty()).await;
    assert_eq!(log.layouts, vec![(800, 600, Some(200))]);
    until(&mut s.reader, |e| {
        (e == RdpEvent::Resized {
            width: 800,
            height: 600,
        })
        .then_some(())
    })
    .await;
    assert!(s.fb.epoch() > epoch);
    shows_pattern(&s.fb, 800, 600).await;
}

#[tokio::test]
async fn polite_close_drains_input_before_reader_teardown() {
    let s = start(TestRdpConfig::default(), |_| {}).await;
    shows_pattern(&s.fb, 640, 480).await;
    let a = usage_to_scancode(0x04).unwrap();
    s.writer.input(vec![key(a, true), key(a, false)]).await;
    s.writer.close().await;
    drop(s.reader);
    let log = log_until(&s.server, |l| l.keys.len() >= 2).await;
    assert_eq!(log.keys, [(true, 0x1e, false), (false, 0x1e, false)]);
}

#[tokio::test]
async fn keys_text_and_pointer_reach_the_server() {
    let s = start(TestRdpConfig::default(), |_| {}).await;
    shows_pattern(&s.fb, 640, 480).await;
    let a = usage_to_scancode(0x04).unwrap();
    let win = usage_to_scancode(0xe3).unwrap();
    s.writer
        .input(vec![
            key(win, true),
            key(a, true),
            key(a, false),
            key(win, false),
        ])
        .await;
    s.writer.input(text_events("é")).await;
    s.writer
        .input(vec![
            halo_proto_rdp::input::pointer_move(10, 20),
            halo_proto_rdp::input::button(Button::Left, true, 10, 20),
            halo_proto_rdp::input::button(Button::Left, false, 10, 20),
        ])
        .await;
    let mut wheel = halo_proto_rdp::input::WheelAccumulator::default();
    s.writer.input(wheel.add(0.0, 10.0, 10, 20)).await;
    let log = log_until(&s.server, |l| {
        l.keys.len() >= 4 && l.unicode.len() >= 2 && l.pointer.len() >= 4
    })
    .await;
    assert_eq!(
        log.keys,
        vec![
            (true, 0x5b, true),
            (true, 0x1e, false),
            (false, 0x1e, false),
            (false, 0x5b, true)
        ]
    );
    assert_eq!(log.unicode, vec![(true, 0xe9), (false, 0xe9)]);
    assert_eq!(log.syncs, vec![0], "lock keys off at the start");
    assert_eq!(log.pointer[0], Pointer::Move(10, 20));
    assert!(log.pointer.contains(&Pointer::Button {
        button: "left",
        down: true,
        x: 10,
        y: 20
    }));
    assert!(log.pointer.contains(&Pointer::Wheel {
        vertical: true,
        units: -120
    }));
}

#[tokio::test]
async fn long_input_batches_are_split() {
    let s = start(TestRdpConfig::default(), |_| {}).await;
    shows_pattern(&s.fb, 640, 480).await;
    let text = "a".repeat(40);
    s.writer.input(text_events(&text)).await;
    let log = log_until(&s.server, |l| l.unicode.len() >= 80).await;
    assert_eq!(log.unicode.len(), 80);
}

#[tokio::test]
async fn the_clipboard_moves_both_ways() {
    let mut s = start(TestRdpConfig::default(), |_| {}).await;
    shows_pattern(&s.fb, 640, 480).await;
    let files = until(&mut s.reader, |e| match e {
        RdpEvent::ClipboardFiles(enabled) => Some(enabled),
        _ => None,
    })
    .await;
    assert!(!files, "the test server only supports text");
    s.writer.clipboard("from Halo ✓".into()).await;
    let log = log_until(&s.server, |l| !l.clipboard.is_empty()).await;
    assert_eq!(log.clipboard, vec!["from Halo ✓".to_owned()]);
    s.server.send_clipboard("from Halo ✓");
    until(&mut s.reader, |e| {
        matches!(e, RdpEvent::ClipboardEcho).then_some(())
    })
    .await;
    s.server.send_clipboard("from Windows ✓");
    let text = until(&mut s.reader, |e| match e {
        RdpEvent::Clipboard(t) => Some(t),
        _ => None,
    })
    .await;
    assert_eq!(text, "from Windows ✓");
}

#[tokio::test]
async fn sound_arrives_as_pcm() {
    let s = start(TestRdpConfig::default(), |_| {}).await;
    let audio = s.audio.clone().expect("sound plays here by default");
    let chunk = tokio::time::timeout(WAIT, audio.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!((chunk.sample_rate, chunk.channels), (44_100, 2));
    assert_eq!(chunk.millis(), 20);
}

#[tokio::test]
async fn no_sound_channel_when_audio_is_off() {
    let s = start(TestRdpConfig::default(), |p| {
        p.audio = halo_proto_rdp::Audio::Off
    })
    .await;
    assert!(s.audio.is_none());
    shows_pattern(&s.fb, 640, 480).await;
    assert_eq!(s.server.log().waves_sent, 0);
}

#[tokio::test]
async fn a_dropped_connection_is_lost() {
    let mut s = start(TestRdpConfig::default(), |_| {}).await;
    shows_pattern(&s.fb, 640, 480).await;
    s.server.drop_connections();
    let e = until(&mut s.reader, |e| match e {
        RdpEvent::Lost(e) => Some(e),
        _ => None,
    })
    .await;
    assert_eq!(e, RdpError::Lost);
}

#[tokio::test]
async fn windows_ending_the_session_says_why() {
    let mut s = start(TestRdpConfig::default(), |_| {}).await;
    shows_pattern(&s.fb, 640, 480).await;
    s.server.end_sessions(EndReason::OtherConnection);
    let why = until(&mut s.reader, |e| match e {
        RdpEvent::Ended(why) => Some(why),
        RdpEvent::Lost(e) => panic!("lost instead of ended: {e:?}"),
        _ => None,
    })
    .await;
    assert_eq!(
        why.as_deref(),
        Some("Someone else signed in to this computer.")
    );
}
