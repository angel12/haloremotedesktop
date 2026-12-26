//! The client against the in-process test server.

use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpListener;

use halo_framebuffer::Framebuffer;
use halo_proto_vnc::apple;
use halo_proto_vnc::client::{MAX_BODY, MAX_CUT_TEXT};
use halo_proto_vnc::messages::{self as m, PixelFormat};
use halo_proto_vnc::{
    connect, AppleFeatures, AppleQuality, Authed, ConnectParams, VncError, VncEvent, VncReader,
    VncWriter,
};
use halo_vnc_testserver::{TestVncConfig, TestVncServer};

fn params(server: &TestVncServer) -> ConnectParams {
    ConnectParams::new("127.0.0.1", server.port())
}

async fn loopback(port: u16, apple: bool) -> Authed {
    let mut params = ConnectParams::new("127.0.0.1", port);
    params.apple = apple;
    connect(&params).await.unwrap().auth_none().await.unwrap()
}

async fn open(server: &TestVncServer, fb: &Arc<Framebuffer>) -> (VncReader, VncWriter) {
    let hs = connect(&params(server)).await.unwrap();
    let authed = hs.auth_vnc("halotest").await.unwrap();
    authed.start(fb.clone())
}

/// True when the framebuffer shows the server's current frame.
fn shows(fb: &Framebuffer, server: &TestVncServer) -> bool {
    let (w, h, want) = server.frame();
    if fb.size() != (u32::from(w), u32::from(h)) {
        return false;
    }
    fb.write(|p| {
        (0..u32::from(h)).all(|y| {
            (0..u32::from(w)).all(|x| {
                let i = (y as usize * usize::from(w) + x as usize) * 4;
                p.pixel(x, y)[..3] == want[i..i + 3]
            })
        })
    })
}

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..500 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn next_matching(reader: &mut VncReader, f: impl Fn(&VncEvent) -> bool) -> VncEvent {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let e = reader.next().await;
            if f(&e) {
                return e;
            }
            assert!(!matches!(e, VncEvent::Lost(_)), "unexpected {e:?}");
        }
    })
    .await
    .expect("event in time")
}

#[tokio::test]
async fn vnc_sign_in_draws_the_first_frame_and_sets_the_cursor() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let hs = connect(&params(&server)).await.unwrap();
    assert_eq!(hs.offered(), &[m::SEC_ARD, m::SEC_VNC]);
    let authed = hs.auth_vnc("halotest").await.unwrap();
    assert_eq!((authed.width, authed.height), (320, 200));
    assert_eq!(authed.name, "Halo test");
    let (mut reader, _writer) = authed.start(fb.clone());
    // The pixel thread resizes the framebuffer, off the async runtime.
    until("resized to the server's desktop", || {
        fb.size() == (320, 200)
    })
    .await;
    let cursor = next_matching(&mut reader, |e| matches!(e, VncEvent::Cursor { .. })).await;
    let VncEvent::Cursor {
        width,
        hotspot_x,
        rgba,
        ..
    } = cursor
    else {
        unreachable!()
    };
    assert_eq!((width, hotspot_x), (2, 1));
    assert_eq!(&rgba[..4], &[255, 255, 255, 0], "top-left pixel is hidden");
    assert_eq!(&rgba[4..8], &[255, 255, 255, 255]);
    until("the first frame", || shows(&fb, &server)).await;
    let log = server.log();
    assert_eq!(log.pixel_format, Some(PixelFormat::BGRX));
    assert_eq!(log.encodings, m::CLIENT_ENCODINGS.to_vec());
}

#[tokio::test]
async fn screen_sharing_signs_in_with_type_30_after_apples_version() {
    let server = TestVncServer::start(TestVncConfig {
        apple_version: true,
        ard_key_len: 512,
        ..TestVncConfig::default()
    })
    .await;
    let hs = connect(&params(&server)).await.unwrap();
    let authed = hs.auth_ard("halo", "halo-test").await.unwrap();
    assert_eq!(authed.width, 320);
    assert_eq!(server.log().chosen_security, vec![m::SEC_ARD]);
}

fn apple_server_config() -> TestVncConfig {
    TestVncConfig {
        apple_version: true,
        ..TestVncConfig::default()
    }
}

fn apple_params(server: &TestVncServer) -> ConnectParams {
    let mut p = params(server);
    p.apple = true;
    p
}

/// Signs in with type 30, as Halo signs in to a Mac.
async fn open_apple(server: &TestVncServer, fb: &Arc<Framebuffer>) -> (VncReader, VncWriter) {
    let hs = connect(&apple_params(server)).await.unwrap();
    let authed = hs.auth_ard("halo", "halo-test").await.unwrap();
    assert!(authed.apple().is_some());
    authed.start(fb.clone())
}

#[tokio::test]
async fn apples_version_is_answered_only_when_asked_for_and_announced() {
    let mac = TestVncServer::start(apple_server_config()).await;
    let authed = connect(&apple_params(&mac))
        .await
        .unwrap()
        .auth_ard("halo", "halo-test")
        .await
        .unwrap();
    assert_eq!(
        authed.apple(),
        Some(AppleFeatures {
            clipboard: true,
            scroll: true,
            pushed: false
        })
    );
    // The name comes out of Apple's extended name field.
    assert_eq!(authed.name, "Halo test");
    assert_eq!((authed.width, authed.height), (320, 200));

    // Not asked for: 3.8, as before.
    let authed = connect(&params(&mac))
        .await
        .unwrap()
        .auth_ard("halo", "halo-test")
        .await
        .unwrap();
    assert_eq!((authed.apple(), authed.name.as_str()), (None, "Halo test"));
    assert_eq!(mac.log().versions, vec!["RFB 003.889", "RFB 003.008"]);

    // Asked for, but the server announces 3.8.
    let plain = TestVncServer::start(TestVncConfig::default()).await;
    let authed = connect(&apple_params(&plain))
        .await
        .unwrap()
        .auth_ard("halo", "halo-test")
        .await
        .unwrap();
    assert_eq!(authed.apple(), None);
    assert_eq!(plain.log().versions, vec!["RFB 003.008"]);
}

#[tokio::test]
async fn a_refusal_on_apples_version_has_no_reason() {
    let mac = TestVncServer::start(apple_server_config()).await;
    let hs = connect(&apple_params(&mac)).await.unwrap();
    assert_eq!(
        hs.auth_ard("halo", "nope").await.err(),
        Some(VncError::AuthFailed(String::new()))
    );
}

#[tokio::test]
async fn the_pasteboard_switch_on_goes_first_on_apples_version() {
    let mac = TestVncServer::start(apple_server_config()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (_reader, _writer) = open_apple(&mac, &fb).await;
    until("the first frame", || shows(&fb, &mac)).await;
    let received = mac.log().received;
    assert_eq!(
        received[..6],
        [
            apple::VIEWER_INFO,
            apple::SET_MODE,
            apple::AUTO_PASTEBOARD,
            m::C_SET_PIXEL_FORMAT,
            m::C_SET_ENCODINGS,
            m::C_UPDATE_REQUEST
        ]
    );

    // A Mac that doesn't take them gets none, and the session still runs.
    let quiet = TestVncServer::start(TestVncConfig {
        apple_accepts: vec![m::C_SET_PIXEL_FORMAT, m::C_SET_ENCODINGS],
        ..apple_server_config()
    })
    .await;
    let hs = connect(&apple_params(&quiet)).await.unwrap();
    let authed = hs.auth_ard("halo", "halo-test").await.unwrap();
    assert_eq!(authed.apple(), Some(AppleFeatures::default()));
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (_reader, _writer) = authed.start(fb.clone());
    until("the first frame", || shows(&fb, &quiet)).await;
    assert_eq!(
        quiet.log().received[..3],
        [
            m::C_SET_PIXEL_FORMAT,
            m::C_SET_ENCODINGS,
            m::C_UPDATE_REQUEST
        ]
    );
}

#[tokio::test]
async fn the_clipboard_goes_both_ways_on_apples_version_without_echoes() {
    let mac = TestVncServer::start(apple_server_config()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, writer) = open_apple(&mac, &fb).await;
    writer.cut_text("from Halo 🍐");
    until("the paste", || mac.log().cut_text.len() == 1).await;
    assert_eq!(mac.log().cut_text, vec!["from Halo 🍐".to_owned()]);
    // The Mac reports Halo's paste as a change; that echo is fetched and dropped.
    until("the echo's fetch", || mac.log().fetches == 1).await;

    mac.send_clipboard("from Halo 🍎");
    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::ClipboardText(_))).await;
    assert_eq!(e, VncEvent::ClipboardText("from Halo 🍎".into()));

    // The same text copied on the Mac later still comes through.
    writer.cut_text("again");
    until("the second echo's fetch", || mac.log().fetches == 3).await;
    mac.send_clipboard("again");
    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::ClipboardText(_))).await;
    assert_eq!(e, VncEvent::ClipboardText("again".into()));

    // Empty text clears the Mac's pasteboard.
    writer.cut_text("");
    until("the clear", || mac.log().cut_text.len() == 3).await;
    assert_eq!(mac.log().cut_text[2], "");
}

/// A fake Mac: Apple's 003.889 with security type 1, an extended ServerInit
/// that takes everything, then `after` on the socket.
async fn fake_mac<F, Fut>(after: F) -> u16
where
    F: FnOnce(tokio::net::TcpStream) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        s.write_all(apple::VERSION).await.unwrap();
        let mut buf = [0u8; 12];
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, apple::VERSION);
        s.write_all(&[1, m::SEC_NONE]).await.unwrap();
        let mut ty = [0u8; 1];
        s.read_exact(&mut ty).await.unwrap();
        s.write_all(&0u32.to_be_bytes()).await.unwrap();
        let mut init = [0u8; 1];
        s.read_exact(&mut init).await.unwrap();
        assert_eq!(init[0], apple::CLIENT_INIT);
        let all: Vec<u8> = (0..=127).collect();
        let field = apple::name_field(2, &all, "fake Mac");
        let mut msg = Vec::new();
        msg.extend_from_slice(&8u16.to_be_bytes());
        msg.extend_from_slice(&8u16.to_be_bytes());
        msg.extend_from_slice(&PixelFormat::BGRX.to_bytes());
        msg.extend_from_slice(&(field.len() as u32).to_be_bytes());
        msg.extend_from_slice(&field);
        s.write_all(&msg).await.unwrap();
        after(s).await;
    });
    port
}

/// One FramebufferUpdate of `rects` (each a header and its body).
fn update(rects: &[Vec<u8>]) -> Vec<u8> {
    let mut msg = m::update_header(rects.len() as u16);
    for r in rects {
        msg.extend_from_slice(r);
    }
    msg
}

/// An Adaptive (1011) rectangle: header, u32 length, body.
fn adaptive_rect(x: u16, y: u16, w: u16, h: u16, body: &[u8]) -> Vec<u8> {
    let mut r = m::rect_header(x, y, w, h, m::ENC_APPLE_ADAPTIVE);
    r.extend_from_slice(&(body.len() as u32).to_be_bytes());
    r.extend_from_slice(body);
    r
}

/// The quantisation tables, all ones.
fn adaptive_tables() -> Vec<u8> {
    let mut body = vec![2];
    body.extend([1; 128]);
    body
}

/// A full update coding one white 8×8 tile (see pixels.rs).
const WHITE_TILE: [u8; 9] = [0, 3, 5, 0, 0, 8, 0x03, 0x68, 0x6d];

/// Everything the client sends in the first `ms` milliseconds after sign-in.
async fn read_for(s: &mut tokio::net::TcpStream, ms: u64) -> Vec<u8> {
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    let _ = tokio::time::timeout(Duration::from_millis(ms), async {
        while let Ok(n) = s.read(&mut buf).await {
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
    })
    .await;
    got
}

fn count(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .filter(|w| *w == needle)
        .count()
}

#[tokio::test]
async fn a_mac_is_asked_for_adaptive_tiles_and_they_are_drawn() {
    let (sent_tx, sent_rx) = tokio::sync::oneshot::channel();
    let port = fake_mac(|mut s| async move {
        let mut setup = read_for(&mut s, 200).await;
        s.write_all(&update(&[
            adaptive_rect(0, 0, 0, 0, &adaptive_tables()),
            adaptive_rect(0, 0, 8, 8, &WHITE_TILE),
        ]))
        .await
        .unwrap();
        setup.extend(read_for(&mut s, 200).await);
        let _ = sent_tx.send(setup);
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(8, 8));
    let authed = loopback(port, true).await;
    let (_reader, _writer) = authed.start(fb.clone());
    let sent = sent_rx.await.unwrap();
    assert_eq!(count(&sent, &m::set_encodings(&m::ADAPTIVE_ENCODINGS)), 1);
    until("the white tile", || {
        fb.write(|px| px.pixel(0, 0)) == [255, 255, 255, 255]
    })
    .await;
    assert_eq!(fb.write(|px| px.pixel(7, 7)), [255, 255, 255, 255]);
}

/// A display-layout (1105) rectangle with an empty body.
fn layout_rect() -> Vec<u8> {
    let mut r = m::rect_header(0, 0, 0, 0, m::ENC_APPLE_LAYOUT);
    r.extend_from_slice(&0u16.to_be_bytes());
    r
}

#[tokio::test]
async fn adaptive_sessions_arm_pushed_updates_and_stop_asking() {
    let (sent_tx, sent_rx) = tokio::sync::oneshot::channel();
    let port = fake_mac(|mut s| async move {
        let mut sent = read_for(&mut s, 200).await;
        let tables = adaptive_rect(0, 0, 0, 0, &adaptive_tables());
        let mut pushed = Vec::new();
        for _ in 0..3 {
            pushed.extend(update(std::slice::from_ref(&tables)));
        }
        // A layout clears the arming, so the client arms again.
        pushed.extend(update(&[layout_rect()]));
        s.write_all(&pushed).await.unwrap();
        sent.extend(read_for(&mut s, 300).await);
        let _ = sent_tx.send(sent);
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(8, 8));
    let authed = loopback(port, true).await;
    assert!(authed.apple().is_some_and(|a| a.pushed));
    let (_reader, _writer) = authed.start(fb);
    let sent = sent_rx.await.unwrap();
    let arm = apple::auto_framebuffer_update(0, 8, 8);
    assert_eq!(
        count(&sent, &arm),
        2,
        "armed at the start and after the layout"
    );
    assert_eq!(count(&sent, &m::update_request(false, 0, 0, 8, 8)), 1);
    assert_eq!(count(&sent, &m::update_request(true, 0, 0, 8, 8)), 0);
}

/// A cursor-shape (1104) rectangle: hotspot, size, cache id, zlib bytes.
fn cursor_rect(hotspot: (u16, u16), size: (u16, u16), id: u32, deflated: &[u8]) -> Vec<u8> {
    let mut r = m::rect_header(hotspot.0, hotspot.1, size.0, size.1, m::ENC_APPLE_CURSOR);
    r.extend_from_slice(&id.to_be_bytes());
    r.extend_from_slice(&(deflated.len() as u32).to_be_bytes());
    r.extend_from_slice(deflated);
    r
}

#[tokio::test]
async fn apple_cursor_shapes_are_shown_and_selected_again_by_id() {
    use std::io::Write;
    let port = fake_mac(|mut s| async move {
        let _ = read_for(&mut s, 200).await;
        // 1x1 white, opaque.
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&[255, 255, 255, 0, 255]).unwrap();
        let shape = z.finish().unwrap();
        let mut msg = update(&[
            cursor_rect((0, 0), (1, 1), 7, &shape),
            cursor_rect((0, 0), (0, 0), 7, &[]),
            cursor_rect((0, 0), (0, 0), 99, &[]),
        ]);
        // A Bell after them tells `stays_up` the session is still going.
        msg.push(2);
        s.write_all(&msg).await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(8, 8));
    let authed = loopback(port, true).await;
    let (mut reader, _writer) = authed.start(fb);
    let want = VncEvent::Cursor {
        width: 1,
        height: 1,
        hotspot_x: 0,
        hotspot_y: 0,
        rgba: vec![255, 255, 255, 255],
    };
    let is_cursor = |e: &VncEvent| matches!(e, VncEvent::Cursor { .. });
    assert_eq!(next_matching(&mut reader, is_cursor).await, want);
    assert_eq!(next_matching(&mut reader, is_cursor).await, want);
    // An unknown id leaves the pointer alone, and the session goes on.
    let rest = stays_up(&mut reader).await;
    assert!(!rest.iter().any(is_cursor), "{rest:?}");
}

#[tokio::test]
async fn apple_cursor_shapes_that_do_not_decode_are_forgotten() {
    use std::io::Write;
    let port = fake_mac(|mut s| async move {
        let _ = read_for(&mut s, 200).await;
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&[255, 255, 255, 0, 255]).unwrap();
        let shape = z.finish().unwrap();
        let mut msg = update(&[
            // Each id is stored, replaced by a shape that doesn't decode (not
            // zlib; too wide), then selected again.
            cursor_rect((0, 0), (1, 1), 7, &shape),
            cursor_rect((0, 0), (1, 1), 7, &[1, 2, 3, 4]),
            cursor_rect((0, 0), (0, 0), 7, &[]),
            cursor_rect((0, 0), (1, 1), 8, &shape),
            cursor_rect((0, 0), (u16::MAX, 1), 8, &[0; 4]),
            cursor_rect((0, 0), (0, 0), 8, &[]),
        ]);
        msg.push(2);
        s.write_all(&msg).await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(8, 8));
    let authed = loopback(port, true).await;
    let (mut reader, _writer) = authed.start(fb);
    let is_cursor = |e: &VncEvent| matches!(e, VncEvent::Cursor { .. });
    // The two good shapes show; the replays of 7 and 8 must not.
    next_matching(&mut reader, is_cursor).await;
    next_matching(&mut reader, is_cursor).await;
    let rest = stays_up(&mut reader).await;
    assert!(!rest.iter().any(is_cursor), "{rest:?}");
}

#[tokio::test]
async fn a_resize_arms_pushed_updates_again_without_asking() {
    let (sent_tx, sent_rx) = tokio::sync::oneshot::channel();
    let port = fake_mac(|mut s| async move {
        let mut sent = read_for(&mut s, 200).await;
        let size = m::rect_header(0, 0, 16, 8, m::ENC_DESKTOP_SIZE);
        s.write_all(&update(&[size])).await.unwrap();
        sent.extend(read_for(&mut s, 300).await);
        let _ = sent_tx.send(sent);
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(8, 8));
    let authed = loopback(port, true).await;
    let (_reader, _writer) = authed.start(fb);
    let sent = sent_rx.await.unwrap();
    assert_eq!(count(&sent, &apple::auto_framebuffer_update(0, 8, 8)), 1);
    assert_eq!(
        count(&sent, &apple::auto_framebuffer_update(0, 16, 8)),
        1,
        "armed again for the new size"
    );
    assert_eq!(count(&sent, &m::update_request(true, 0, 0, 8, 8)), 0);
    assert_eq!(count(&sent, &m::update_request(true, 0, 0, 16, 8)), 0);
}

#[tokio::test]
async fn an_unchanged_size_arms_pushed_updates_again() {
    // A real Mac's first update is its size, unchanged, and it pushes nothing
    // more until armed again.
    let (sent_tx, sent_rx) = tokio::sync::oneshot::channel();
    let port = fake_mac(|mut s| async move {
        let mut sent = read_for(&mut s, 200).await;
        let size = m::rect_header(0, 0, 8, 8, m::ENC_DESKTOP_SIZE);
        s.write_all(&update(&[size])).await.unwrap();
        sent.extend(read_for(&mut s, 300).await);
        let _ = sent_tx.send(sent);
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(8, 8));
    let authed = loopback(port, true).await;
    let (_reader, _writer) = authed.start(fb);
    let sent = sent_rx.await.unwrap();
    let arm = apple::auto_framebuffer_update(0, 8, 8);
    assert_eq!(
        count(&sent, &arm),
        2,
        "armed at the start and after the size"
    );
    assert_eq!(count(&sent, &m::update_request(false, 0, 0, 8, 8)), 2);
    assert_eq!(count(&sent, &m::update_request(true, 0, 0, 8, 8)), 0);
}

#[tokio::test]
async fn a_mac_that_does_not_take_pushed_updates_is_asked_as_before() {
    // TestVncServer's Mac doesn't list message 9 as accepted.
    let mac = TestVncServer::start(apple_server_config()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (_reader, _writer) = open_apple(&mac, &fb).await;
    until("the first frame", || shows(&fb, &mac)).await;
    mac.fill(0, 0, 10, 10, [1, 2, 3]);
    until("the change", || shows(&fb, &mac)).await;
    assert!(!mac.log().received.contains(&apple::AUTO_FRAMEBUFFER_UPDATE));
}

#[tokio::test]
async fn full_quality_keeps_zrle() {
    let (sent_tx, sent_rx) = tokio::sync::oneshot::channel();
    let port = fake_mac(|mut s| async move {
        let _ = sent_tx.send(read_for(&mut s, 200).await);
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(8, 8));
    let authed = loopback(port, true).await;
    let (_reader, _writer) = authed.with_apple_quality(AppleQuality::Full).start(fb);
    let sent = sent_rx.await.unwrap();
    assert_eq!(count(&sent, &m::set_encodings(&m::CLIENT_ENCODINGS)), 1);
}

#[tokio::test]
async fn full_quality_arms_pushed_updates_too() {
    let (sent_tx, sent_rx) = tokio::sync::oneshot::channel();
    let port = fake_mac(|mut s| async move {
        let mut sent = read_for(&mut s, 200).await;
        s.write_all(&update(&[])).await.unwrap();
        sent.extend(read_for(&mut s, 300).await);
        let _ = sent_tx.send(sent);
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(8, 8));
    let authed = loopback(port, true).await;
    let (_reader, _writer) = authed.with_apple_quality(AppleQuality::Full).start(fb);
    let sent = sent_rx.await.unwrap();
    assert_eq!(count(&sent, &apple::auto_framebuffer_update(0, 8, 8)), 1);
    assert_eq!(count(&sent, &m::update_request(true, 0, 0, 8, 8)), 0);
}

#[tokio::test]
async fn lossless_pixels_after_adaptive_tiles_end_the_session() {
    let port = fake_mac(|mut s| async move {
        let _ = read_for(&mut s, 200).await;
        let mut raw = m::rect_header(0, 0, 1, 1, m::ENC_RAW);
        raw.extend_from_slice(&[0; 4]);
        s.write_all(&update(&[
            adaptive_rect(0, 0, 0, 0, &adaptive_tables()),
            raw,
        ]))
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(8, 8));
    let authed = loopback(port, true).await;
    let (mut reader, _writer) = authed.start(fb);
    let lost = next_matching(&mut reader, |e| matches!(e, VncEvent::Lost(_))).await;
    assert!(
        matches!(lost, VncEvent::Lost(VncError::Protocol(_))),
        "{lost:?}"
    );
}

/// A pasteboard message with a hand-made header and body.
fn raw_pasteboard(size: u32, body: &[u8]) -> Vec<u8> {
    let mut msg = vec![apple::PASTEBOARD, 0, 0, 0, 0, 0, 0, 1];
    msg.extend_from_slice(&size.to_be_bytes());
    msg.extend_from_slice(&(body.len() as u32).to_be_bytes());
    msg.extend_from_slice(body);
    msg
}

#[tokio::test]
async fn unreadable_or_oversized_pasteboards_are_dropped_without_closing() {
    let port = fake_mac(|mut s| async move {
        let mut buf = [0u8; 256];
        let _ = s.read(&mut buf).await;
        let mut u = apple::misc_status(apple::HEARTBEAT).to_vec();
        // Declared past 100 MiB: skipped unread.
        u.extend(raw_pasteboard(apple::MAX_ARCHIVE + 1, b"0123456789"));
        // Under the protocol maximum but beyond the clipboard working budget.
        u.extend(raw_pasteboard(24 * 1024 * 1024, b"tiny"));
        // Not zlib.
        u.extend(raw_pasteboard(64, b"garbage!"));
        // Inflates past its declared size.
        let good = apple::pasteboard(1, "a longer text than declared");
        let clen = good.len() - apple::PASTEBOARD_HEADER;
        u.extend(raw_pasteboard(4, &good[apple::PASTEBOARD_HEADER..][..clen]));
        // No text: an item with no flavors.
        u.extend(apple::pasteboard(1, ""));
        u.extend(apple::pasteboard(2, "short"));
        u.push(m::S_BELL);
        s.write_all(&u).await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let authed = loopback(port, true).await;
    assert_eq!(authed.name, "fake Mac");
    let (mut reader, _writer) = authed.start(fb);
    let clips: Vec<_> = stays_up(&mut reader)
        .await
        .into_iter()
        .filter(|e| matches!(e, VncEvent::ClipboardText(_)))
        .collect();
    assert_eq!(clips, vec![VncEvent::ClipboardText("short".into())]);
}

#[tokio::test]
async fn apples_messages_are_errors_on_3_8() {
    let port = fake_server(8, 8, |mut s| async move {
        let mut buf = [0u8; 256];
        let _ = s.read(&mut buf).await;
        s.write_all(&apple::misc_status(apple::HEARTBEAT))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, _writer) = loopback(port, false).await.start(fb);
    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::Lost(_))).await;
    assert_eq!(
        e,
        VncEvent::Lost(VncError::Protocol("message type 20".into()))
    );
}

#[tokio::test]
async fn a_pasteboard_message_is_an_error_on_3_8() {
    let port = fake_server(8, 8, |mut s| async move {
        let mut buf = [0u8; 256];
        let _ = s.read(&mut buf).await;
        s.write_all(&apple::pasteboard(1, "hi")).await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, _writer) = loopback(port, false).await.start(fb);
    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::Lost(_))).await;
    assert_eq!(
        e,
        VncEvent::Lost(VncError::Protocol("message type 31".into()))
    );
}

#[tokio::test]
async fn input_is_converted_on_apples_version() {
    let mac = TestVncServer::start(apple_server_config()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (_reader, writer) = open_apple(&mac, &fb).await;
    writer.key(true, 0xffe9); // Alt_L
    writer.key(true, 0xffeb); // Super_L
    writer.pointer(0b100, 5, 6); // right
    writer.pointer(0b010, 5, 6); // middle
    writer.scroll(0, 7, 8, 40.0, 25.0);
    until("the scroll", || mac.log().scrolls.len() == 1).await;
    let log = mac.log();
    assert_eq!(log.keys, vec![(true, 0xffe7), (true, 0xffeb)]);
    assert_eq!(log.pointer, vec![(0b010, 5, 6), (0b100, 5, 6)]);
    assert_eq!(log.scrolls, vec![(-40, -25, 7, 8)]);

    // A Mac without Apple's scroll event gets wheel clicks.
    let old = TestVncServer::start(TestVncConfig {
        apple_accepts: vec![m::C_POINTER],
        ..apple_server_config()
    })
    .await;
    let (_reader, writer) = open_apple(&old, &fb).await;
    writer.scroll(0, 7, 8, 0.0, 25.0);
    until("the clicks", || old.log().pointer.len() == 4).await;
    assert_eq!(
        old.log().pointer,
        vec![(16, 7, 8), (0, 7, 8), (16, 7, 8), (0, 7, 8)]
    );
}

#[tokio::test]
async fn scrolling_on_3_8_is_wheel_clicks_with_the_buttons_held() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (_reader, writer) = open(&server, &fb).await;
    writer.scroll(1, 7, 8, 0.0, 6.0);
    writer.scroll(1, 7, 8, -12.0, 6.0);
    until("the clicks", || server.log().pointer.len() == 4).await;
    // 12 points down make one click; 12 left, another.
    assert_eq!(
        server.log().pointer,
        vec![(17, 7, 8), (1, 7, 8), (33, 7, 8), (1, 7, 8)]
    );
    assert!(server.log().scrolls.is_empty());
}

#[tokio::test]
async fn wrong_credentials_and_missing_types_are_reported() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let hs = connect(&params(&server)).await.unwrap();
    assert_eq!(
        hs.auth_ard("halo", "nope").await.err(),
        Some(VncError::AuthFailed("Authentication failed".into()))
    );
    let hs = connect(&params(&server)).await.unwrap();
    assert_eq!(
        hs.auth_vnc("nope").await.err(),
        Some(VncError::AuthFailed("Authentication failed".into()))
    );
    let hs = connect(&params(&server)).await.unwrap();
    assert_eq!(
        hs.auth_none().await.err(),
        Some(VncError::Unsupported("security type".into()))
    );

    let open = TestVncServer::start(TestVncConfig {
        security: vec![m::SEC_NONE],
        ..TestVncConfig::default()
    })
    .await;
    let hs = connect(&params(&open)).await.unwrap();
    assert_eq!(hs.offered(), &[m::SEC_NONE]);
    assert!(hs.auth_none().await.is_ok());
}

#[tokio::test]
async fn a_closed_port_is_refused() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let port = server.port();
    drop(server);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        connect(&ConnectParams::new("127.0.0.1", port)).await.err(),
        Some(VncError::Refused)
    );
}

#[tokio::test]
async fn changes_and_copies_reach_the_framebuffer() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (_reader, _writer) = open(&server, &fb).await;
    until("the first frame", || shows(&fb, &server)).await;

    server.fill(10, 10, 50, 30, [1, 2, 3]);
    until("the filled rectangle", || shows(&fb, &server)).await;

    let before = server.log().updates_sent;
    server.copy(0, 0, 100, 100, 40, 40);
    until("the copied rectangle", || shows(&fb, &server)).await;
    assert_eq!(server.log().updates_sent, before + 1);
}

#[tokio::test]
async fn set_desktop_size_resizes_with_a_new_epoch() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, writer) = open(&server, &fb).await;
    until("the first frame", || shows(&fb, &server)).await;
    let epoch = fb.epoch();
    assert!(writer.set_desktop_size(640, 360));
    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::Resized { .. })).await;
    assert_eq!(
        e,
        VncEvent::Resized {
            width: 640,
            height: 360
        }
    );
    assert!(fb.epoch() > epoch);
    until("the resized frame", || shows(&fb, &server)).await;
    assert_eq!(server.log().size_requests, vec![(640, 360)]);
}

#[tokio::test]
async fn a_size_asked_for_before_the_first_update_is_sent_once_supported() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, writer) = open(&server, &fb).await;
    // Nothing has arrived yet, so support isn't known.
    assert!(!writer.set_desktop_size(400, 300));
    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::Resized { .. })).await;
    assert_eq!(
        e,
        VncEvent::Resized {
            width: 400,
            height: 300
        }
    );
    assert_eq!(server.log().size_requests, vec![(400, 300)]);
}

#[tokio::test]
async fn without_extended_desktop_size_no_resize_is_sent() {
    let server = TestVncServer::start(TestVncConfig {
        extended_desktop_size: false,
        ..TestVncConfig::default()
    })
    .await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (_reader, writer) = open(&server, &fb).await;
    until("the first frame", || shows(&fb, &server)).await;
    assert!(!writer.set_desktop_size(640, 360));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(server.log().size_requests.is_empty());
}

#[tokio::test]
async fn input_and_clipboard_go_both_ways() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, writer) = open(&server, &fb).await;
    writer.key(true, 0xffeb);
    writer.key(false, 0xffeb);
    writer.pointer(0b1, 5, 6);
    writer.cut_text("hello");
    until("the input", || server.log().cut_text.len() == 1).await;
    let log = server.log();
    assert_eq!(log.keys, vec![(true, 0xffeb), (false, 0xffeb)]);
    assert_eq!(log.pointer, vec![(1, 5, 6)]);
    assert_eq!(log.cut_text, vec!["hello".to_owned()]);

    server.send_clipboard("from the Mac");
    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::ClipboardText(_))).await;
    assert_eq!(e, VncEvent::ClipboardText("from the Mac".into()));
}

#[tokio::test]
async fn a_dropped_connection_is_lost_and_close_ends_it() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, _writer) = open(&server, &fb).await;
    until("the first frame", || shows(&fb, &server)).await;
    server.drop_connections();
    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::Lost(_))).await;
    assert_eq!(e, VncEvent::Lost(VncError::Lost));

    server.fill(0, 0, 1, 1, [17, 29, 41]);
    assert!(!shows(&fb, &server));
    let (mut reader, writer) = open(&server, &fb).await;
    until("the reconnect's frame", || shows(&fb, &server)).await;
    writer.close();
    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::Lost(_))).await;
    assert_eq!(e, VncEvent::Lost(VncError::Lost));
}

/// A fake server that does the 3.8 handshake with security type 1, sends a
/// ServerInit of `w` x `h`, and then runs `after` on the socket.
async fn fake_server<F, Fut>(w: u16, h: u16, after: F) -> u16
where
    F: FnOnce(tokio::net::TcpStream) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        s.write_all(b"RFB 003.008\n").await.unwrap();
        let mut buf = [0u8; 12];
        s.read_exact(&mut buf).await.unwrap();
        s.write_all(&[1, m::SEC_NONE]).await.unwrap();
        let mut ty = [0u8; 1];
        s.read_exact(&mut ty).await.unwrap();
        s.write_all(&0u32.to_be_bytes()).await.unwrap();
        let mut shared = [0u8; 1];
        s.read_exact(&mut shared).await.unwrap();
        let mut init = Vec::new();
        init.extend_from_slice(&w.to_be_bytes());
        init.extend_from_slice(&h.to_be_bytes());
        init.extend_from_slice(&[0u8; 16]);
        init.extend_from_slice(&1u32.to_be_bytes());
        init.push(b'x');
        s.write_all(&init).await.unwrap();
        after(s).await;
    });
    port
}

#[tokio::test]
async fn an_oversized_desktop_in_server_init_is_rejected() {
    let port = fake_server(16385, 1, |_s| async {}).await;
    let hs = connect(&ConnectParams::new("127.0.0.1", port))
        .await
        .unwrap();
    assert_eq!(
        hs.auth_none().await.err(),
        Some(VncError::Protocol("desktop too large".into()))
    );
}

/// Waits for the first Bell or Lost; a Bell means the session stayed up.
async fn stays_up(reader: &mut VncReader) -> Vec<VncEvent> {
    let mut seen = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let e = reader.next().await;
            match e {
                VncEvent::Bell => return,
                VncEvent::Lost(e) => panic!("session lost: {e:?}"),
                other => seen.push(other),
            }
        }
    })
    .await
    .expect("bell in time");
    seen
}

#[tokio::test]
async fn an_oversized_cursor_is_ignored() {
    let port = fake_server(8, 8, |mut s| async move {
        let mut buf = [0u8; 256];
        let _ = s.read(&mut buf).await;
        // One FramebufferUpdate with a 300x257 cursor rectangle and its data,
        // then a Bell.
        let (w, h) = (300u16, 257u16);
        let mut u = vec![0u8, 0, 0, 1, 0, 0, 0, 0];
        u.extend_from_slice(&w.to_be_bytes());
        u.extend_from_slice(&h.to_be_bytes());
        u.extend_from_slice(&m::ENC_CURSOR.to_be_bytes());
        let (w, h) = (usize::from(w), usize::from(h));
        u.resize(u.len() + w * h * 4 + w.div_ceil(8) * h, 0xab);
        u.push(m::S_BELL);
        s.write_all(&u).await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, _writer) = loopback(port, false).await.start(fb);
    let seen = stays_up(&mut reader).await;
    assert!(
        !seen.iter().any(|e| matches!(e, VncEvent::Cursor { .. })),
        "{seen:?}"
    );
}

#[tokio::test]
async fn oversized_clipboard_text_is_dropped_without_closing() {
    let port = fake_server(8, 8, |mut s| async move {
        let mut buf = [0u8; 256];
        let _ = s.read(&mut buf).await;
        let long = MAX_CUT_TEXT + 1;
        let mut u = vec![m::S_CUT_TEXT, 0, 0, 0];
        u.extend_from_slice(&(long as u32).to_be_bytes());
        u.resize(u.len() + long, b'a');
        u.extend_from_slice(&m::server_cut_text("short"));
        u.push(m::S_BELL);
        s.write_all(&u).await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, _writer) = loopback(port, false).await.start(fb);
    let clips: Vec<_> = stays_up(&mut reader)
        .await
        .into_iter()
        .filter(|e| matches!(e, VncEvent::ClipboardText(_)))
        .collect();
    assert_eq!(clips, vec![VncEvent::ClipboardText("short".into())]);
}

#[tokio::test]
async fn latin1_clipboard_limit_counts_decoded_bytes() {
    let (client, server) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(serve_vnc_auth(server, "secret12"));
    let hs = halo_proto_vnc::connect_stream(client, Duration::from_secs(5))
        .await
        .unwrap();
    let authed = hs.auth_vnc("secret12").await.unwrap();
    let mut server = server.await.unwrap();
    let (mut reader, _writer) = authed.start(Arc::new(Framebuffer::new(64, 48)));

    // Both fit on the wire. Only the second fits after UTF-8 expansion.
    let mut body = vec![b'a'; MAX_CUT_TEXT / 2];
    body.resize(MAX_CUT_TEXT * 3 / 4, 0xe9);
    for extra in [1, 0] {
        server.write_all(&[m::S_CUT_TEXT, 0, 0, 0]).await.unwrap();
        server.write_u32(body.len() as u32 + extra).await.unwrap();
        server.write_all(&body).await.unwrap();
        if extra == 1 {
            server.write_u8(b'a').await.unwrap();
        }
        server.write_u8(m::S_BELL).await.unwrap();
        let events = stays_up(&mut reader).await;
        if extra == 1 {
            assert!(events.is_empty());
        } else {
            let [VncEvent::ClipboardText(text)] = events.as_slice() else {
                panic!("expected a single clipboard event");
            };
            assert_eq!(text.len(), MAX_CUT_TEXT);
            assert_eq!(text.capacity(), MAX_CUT_TEXT);
            assert!(text.ends_with('é'));
        }
    }
}

#[tokio::test]
async fn clipboard_text_over_the_body_limit_is_a_protocol_error() {
    let port = fake_server(8, 8, |mut s| async move {
        let mut buf = [0u8; 256];
        let _ = s.read(&mut buf).await;
        let mut u = vec![m::S_CUT_TEXT, 0, 0, 0];
        u.extend_from_slice(&(MAX_BODY as u32 + 1).to_be_bytes());
        s.write_all(&u).await.unwrap();
        tokio::time::sleep(Duration::from_secs(2)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, _writer) = loopback(port, false).await.start(fb);
    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::Lost(_))).await;
    assert_eq!(
        e,
        VncEvent::Lost(VncError::Protocol("message too large".into()))
    );
}

#[tokio::test]
async fn the_next_request_goes_out_while_an_update_is_drawn_and_a_bad_one_still_ends_it() {
    let (asked, asked_rx) = tokio::sync::oneshot::channel();
    let port = fake_server(8, 8, |mut s| async move {
        // SetPixelFormat (20), SetEncodings (4 + 4 each), the first request (10).
        let mut setup = vec![0u8; 20 + 4 + 4 * m::CLIENT_ENCODINGS.len() + 10];
        s.read_exact(&mut setup).await.unwrap();
        // One ZRLE rectangle whose zlib data is garbage.
        let mut u = vec![m::S_UPDATE, 0, 0, 1, 0, 0, 0, 0, 0, 8, 0, 8];
        u.extend_from_slice(&m::ENC_ZRLE.to_be_bytes());
        u.extend_from_slice(&4u32.to_be_bytes());
        u.extend_from_slice(&[1, 2, 3, 4]);
        s.write_all(&u).await.unwrap();
        // The next request, sent without waiting for the drawing.
        let mut next = [0u8; 10];
        let got = s.read_exact(&mut next).await.is_ok() && next[0] == 3;
        let _ = asked.send(got);
        tokio::time::sleep(Duration::from_secs(2)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, _writer) = loopback(port, false).await.start(fb);
    // Nothing more comes from the server: the failed drawing alone ends the session.
    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::Lost(_))).await;
    assert_ne!(
        e,
        VncEvent::Lost(VncError::Lost),
        "a decode error, not a closed connection"
    );
    let asked = tokio::time::timeout(Duration::from_secs(2), asked_rx).await;
    assert_eq!(asked, Ok(Ok(true)), "the next request went out");
}

#[tokio::test]
async fn the_next_request_goes_out_before_an_updates_pixels_arrive() {
    let (asked, asked_rx) = tokio::sync::oneshot::channel();
    let port = fake_server(8, 8, |mut s| async move {
        let mut setup = vec![0u8; 20 + 4 + 4 * m::CLIENT_ENCODINGS.len() + 10];
        s.read_exact(&mut setup).await.unwrap();
        // Only the update's header: its one rectangle hasn't been sent.
        s.write_all(&[m::S_UPDATE, 0, 0, 1]).await.unwrap();
        let mut next = [0u8; 10];
        let got = tokio::time::timeout(Duration::from_secs(2), s.read_exact(&mut next)).await;
        let _ =
            asked.send(matches!(got, Ok(Ok(_))) && next == *m::update_request(true, 0, 0, 8, 8));
        tokio::time::sleep(Duration::from_secs(2)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (_reader, _writer) = loopback(port, false).await.start(fb);
    let asked = tokio::time::timeout(Duration::from_secs(3), asked_rx).await;
    assert_eq!(
        asked,
        Ok(Ok(true)),
        "an incremental request for the whole desktop"
    );
}

#[tokio::test]
async fn a_resize_asks_for_the_whole_new_desktop() {
    let (asked, asked_rx) = tokio::sync::oneshot::channel();
    let port = fake_server(8, 8, |mut s| async move {
        let mut setup = vec![0u8; 20 + 4 + 4 * m::CLIENT_ENCODINGS.len() + 10];
        s.read_exact(&mut setup).await.unwrap();
        let mut u = m::update_header(1);
        u.extend(m::rect_header(0, 0, 16, 12, m::ENC_DESKTOP_SIZE));
        s.write_all(&u).await.unwrap();
        let mut early = [0u8; 10];
        s.read_exact(&mut early).await.unwrap();
        let mut full = [0u8; 10];
        s.read_exact(&mut full).await.unwrap();
        let _ = asked.send((early.to_vec(), full.to_vec()));
        tokio::time::sleep(Duration::from_secs(2)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (_reader, _writer) = loopback(port, false).await.start(fb);
    let (early, full) = tokio::time::timeout(Duration::from_secs(3), asked_rx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(early, m::update_request(true, 0, 0, 8, 8));
    assert_eq!(full, m::update_request(false, 0, 0, 16, 12));
}

/// The server side of a VNC-password sign-in, written by hand over a stream.
async fn serve_vnc_auth(mut s: tokio::io::DuplexStream, password: &str) -> tokio::io::DuplexStream {
    s.write_all(b"RFB 003.008\n").await.unwrap();
    let mut version = [0u8; 12];
    s.read_exact(&mut version).await.unwrap();
    assert_eq!(&version, b"RFB 003.008\n");
    s.write_all(&[1, 2]).await.unwrap();
    assert_eq!(s.read_u8().await.unwrap(), 2);
    let challenge = [7u8; 16];
    s.write_all(&challenge).await.unwrap();
    let mut reply = [0u8; 16];
    s.read_exact(&mut reply).await.unwrap();
    let ok = reply == halo_proto_vnc::auth::vnc_response(&challenge, password);
    s.write_u32(if ok { 0 } else { 1 }).await.unwrap();
    if !ok {
        s.write_u32(6).await.unwrap();
        s.write_all(b"Denied").await.unwrap();
        return s;
    }
    assert_eq!(s.read_u8().await.unwrap(), 1); // ClientInit: shared
    s.write_u16(64).await.unwrap();
    s.write_u16(48).await.unwrap();
    s.write_all(&[0u8; 16]).await.unwrap(); // pixel format, ignored
    s.write_u32(6).await.unwrap();
    s.write_all(b"duplex").await.unwrap();
    s
}

#[tokio::test]
async fn the_handshake_runs_over_any_stream() {
    let (client, server) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(serve_vnc_auth(server, "secret12"));
    let hs = halo_proto_vnc::connect_stream(client, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(hs.offered(), &[2]);
    let authed = hs.auth_vnc("secret12").await.unwrap();
    assert_eq!((authed.width, authed.height), (64, 48));
    assert_eq!(authed.name, "duplex");
    // Starting it splits the stream; the client's first words are its setup.
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (_reader, writer) = authed.start(fb);
    let mut server = server.await.unwrap();
    assert_eq!(server.read_u8().await.unwrap(), 0); // SetPixelFormat
    writer.close();
}

#[derive(Debug)]
enum WriteFailure {
    Write,
    Flush,
}

/// A duplex stream that counts the flushes the client makes on it.
struct CountingStream {
    inner: tokio::io::DuplexStream,
    flushes: Arc<AtomicUsize>,
    failure: Arc<OnceLock<WriteFailure>>,
}

impl AsyncRead for CountingStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for CountingStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        if matches!(self.failure.get(), Some(WriteFailure::Write)) {
            return Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()));
        }
        Pin::new(&mut self.inner).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        if matches!(self.failure.get(), Some(WriteFailure::Flush)) {
            return Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()));
        }
        self.flushes.fetch_add(1, Ordering::SeqCst);
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[tokio::test]
async fn the_writer_flushes_each_message() {
    let flushes = Arc::new(AtomicUsize::new(0));
    let (client, server) = tokio::io::duplex(64 * 1024);
    let client = CountingStream {
        inner: client,
        flushes: flushes.clone(),
        failure: Arc::default(),
    };
    let server = tokio::spawn(serve_vnc_auth(server, "secret12"));
    let hs = halo_proto_vnc::connect_stream(client, Duration::from_secs(5))
        .await
        .unwrap();
    let authed = hs.auth_vnc("secret12").await.unwrap();
    let before_start = flushes.load(Ordering::SeqCst);
    let (_reader, writer) = authed.start(Arc::new(Framebuffer::new(1, 1)));
    let mut server = server.await.unwrap();
    assert_eq!(server.read_u8().await.unwrap(), 0); // SetPixelFormat
    until("a flush after the setup message", || {
        flushes.load(Ordering::SeqCst) > before_start
    })
    .await;
    let before_key = flushes.load(Ordering::SeqCst);
    writer.key(true, 0xffeb);
    until("a flush after the key", || {
        flushes.load(Ordering::SeqCst) > before_key
    })
    .await;
    let before_pointer = flushes.load(Ordering::SeqCst);
    writer.pointer(1, 5, 6);
    until("a flush after the pointer", || {
        flushes.load(Ordering::SeqCst) > before_pointer
    })
    .await;
    writer.close();
}

#[tokio::test]
async fn writer_errors_end_an_idle_reader() {
    for fault in [WriteFailure::Write, WriteFailure::Flush] {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let failure = Arc::new(OnceLock::new());
        let client = CountingStream {
            inner: client,
            flushes: Arc::default(),
            failure: failure.clone(),
        };
        let server = tokio::spawn(serve_vnc_auth(server, "secret12"));
        let hs = halo_proto_vnc::connect_stream(client, Duration::from_secs(5))
            .await
            .unwrap();
        let authed = hs.auth_vnc("secret12").await.unwrap();
        let mut server = server.await.unwrap();
        let (mut reader, writer) = authed.start(Arc::new(Framebuffer::new(64, 48)));
        assert_eq!(server.read_u8().await.unwrap(), 0);
        // Keep the peer open and silent while the next input fails.
        failure.set(fault).unwrap();
        writer.key(true, 65);
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(2), reader.next())
                .await
                .expect("writer error should wake the reader"),
            VncEvent::Lost(_)
        ));
    }
}

#[tokio::test]
async fn a_wrong_password_over_a_stream_is_refused() {
    let (client, server) = tokio::io::duplex(64 * 1024);
    tokio::spawn(serve_vnc_auth(server, "secret12"));
    let hs = halo_proto_vnc::connect_stream(client, Duration::from_secs(5))
        .await
        .unwrap();
    match hs.auth_vnc("wrong").await {
        Err(VncError::AuthFailed(reason)) => assert_eq!(reason, "Denied"),
        other => panic!("unexpected: {:?}", other.map(|_| ())),
    }
}

#[tokio::test]
async fn a_silent_stream_times_out() {
    let (client, _server) = tokio::io::duplex(1024);
    let r = halo_proto_vnc::connect_stream(client, Duration::from_millis(100)).await;
    assert!(matches!(r, Err(VncError::Timeout)));
}

#[tokio::test]
async fn stalled_wire_overflow_ends_the_reader_and_is_cancellable() {
    let (client, server) = tokio::io::duplex(64);
    let server = tokio::spawn(serve_vnc_auth(server, "secret12"));
    let hs = halo_proto_vnc::connect_stream(client, Duration::from_secs(5))
        .await
        .unwrap();
    let authed = hs.auth_vnc("secret12").await.unwrap();
    let _stalled_server = server.await.unwrap();
    let (mut reader, writer) = authed.start(Arc::new(Framebuffer::new(1, 1)));
    // No transport reads: admission must fail at a finite byte budget.
    for _ in 0..100 {
        writer.cut_text(&"x".repeat(128 * 1024));
    }
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), reader.next())
            .await
            .unwrap(),
        VncEvent::Lost(_)
    ));
    writer.close();
}

#[tokio::test]
async fn protocol_bell_flood_with_stalled_consumer_is_bounded() {
    let (client, server) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(serve_vnc_auth(server, "secret12"));
    let hs = halo_proto_vnc::connect_stream(client, Duration::from_secs(5))
        .await
        .unwrap();
    let authed = hs.auth_vnc("secret12").await.unwrap();
    let mut server = server.await.unwrap();
    let (mut reader, writer) = authed.start(Arc::new(Framebuffer::new(1, 1)));
    server.write_all(&vec![m::S_BELL; 4096]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut bells = 0;
    loop {
        match tokio::time::timeout(Duration::from_secs(2), reader.next())
            .await
            .unwrap()
        {
            VncEvent::Bell => bells += 1,
            VncEvent::Lost(_) => break,
            _ => {}
        }
    }
    assert!(bells <= halo_bounded_queue::MAX_ITEMS);
    writer.close();
}

#[tokio::test]
async fn oversized_area_is_rejected_at_handshake_and_resize() {
    let port = fake_server(16384, 16384, |_s| async {}).await;
    let hs = connect(&ConnectParams::new("127.0.0.1", port))
        .await
        .unwrap();
    assert!(matches!(hs.auth_none().await, Err(VncError::Protocol(_))));
    let port = fake_server(8, 8, |mut s| async move {
        let mut setup = [0; 64];
        let _ = s.read(&mut setup).await;
        let mut update = vec![0, 0, 0, 1, 0, 0, 0, 0];
        update.extend_from_slice(&16384u16.to_be_bytes());
        update.extend_from_slice(&16384u16.to_be_bytes());
        update.extend_from_slice(&m::ENC_DESKTOP_SIZE.to_be_bytes());
        s.write_all(&update).await.unwrap();
    })
    .await;
    let fb = Arc::new(Framebuffer::new(8, 8));
    let (mut reader, _writer) = loopback(port, false).await.start(fb.clone());
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), reader.next())
            .await
            .unwrap(),
        VncEvent::Lost(VncError::Protocol(_))
    ));
    assert_eq!(fb.size(), (8, 8));
}

#[tokio::test]
async fn apple_stalled_clipboard_output_cancels_on_item_budget() {
    let port = fake_mac(|_s| async move {
        std::future::pending::<()>().await;
    })
    .await;
    let authed = loopback(port, true).await;
    let (mut reader, writer) = authed.start(Arc::new(Framebuffer::new(1, 1)));
    // No await: even highly compressible pastes must obey the item budget.
    for _ in 0..=halo_bounded_queue::MAX_ITEMS {
        writer.cut_text("small Apple paste");
    }
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), reader.next())
            .await
            .unwrap(),
        VncEvent::Lost(_)
    ));
    writer.close();
}

#[tokio::test]
async fn oversized_apple_paste_keeps_connection_usable() {
    let mac = TestVncServer::start(apple_server_config()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, writer) = open_apple(&mac, &fb).await;
    writer.cut_text(&"x".repeat(halo_proto_vnc::client::MAX_CUT_TEXT + 1));
    writer.cut_text("after oversized paste");
    until("accepted paste after oversize", || {
        mac.log().cut_text.len() == 1
    })
    .await;
    assert_eq!(mac.log().cut_text, vec!["after oversized paste".to_owned()]);
    until("echo fetched", || mac.log().fetches == 1).await;
    mac.send_clipboard("still receiving");
    let event = next_matching(&mut reader, |e| matches!(e, VncEvent::ClipboardText(_))).await;
    assert_eq!(event, VncEvent::ClipboardText("still receiving".into()));
}

#[tokio::test]
async fn advertised_messages_have_reader_coverage_and_unknown_types_are_fatal() {
    let info = apple::viewer_info();
    let advertised: Vec<_> = (0..=255u8)
        .filter(|kind| info[34 + usize::from(kind / 8)] & (0x80 >> (kind % 8)) != 0)
        .collect();
    assert_eq!(advertised, [0, 1, 2, 3, 20, 31]);
    for kind in advertised.into_iter().chain([21, 30, 32, 35, 81]) {
        let supported = matches!(kind, 0 | 1 | 2 | 3 | 20 | 31);
        let port = fake_mac(move |mut s| async move {
            let mut buf = [0u8; 256];
            let _ = s.read(&mut buf).await;
            let mut msg = match kind {
                0 => vec![0, 0, 0, 0],       // empty framebuffer update
                1 => vec![1, 0, 0, 0, 0, 0], // empty colour map
                2 => vec![2],
                3 => vec![3, 0, 0, 0, 0, 0, 0, 0],
                20 => apple::misc_status(apple::HEARTBEAT).to_vec(),
                31 => apple::pasteboard(1, "coverage"),
                _ => vec![kind], // no undocumented length is guessed
            };
            msg.push(m::S_BELL);
            s.write_all(&msg).await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        })
        .await;
        let (mut reader, _writer) = loopback(port, true)
            .await
            .start(Arc::new(Framebuffer::new(1, 1)));
        let event = next_matching(&mut reader, |e| {
            matches!(e, VncEvent::Bell | VncEvent::Lost(_))
        })
        .await;
        if supported {
            assert_eq!(event, VncEvent::Bell, "type {kind}");
        } else {
            assert_eq!(
                event,
                VncEvent::Lost(VncError::Protocol(format!("message type {kind}")))
            );
        }
    }
}

#[tokio::test]
async fn truncated_pasteboard_network_frames_end_the_connection() {
    let message = apple::pasteboard(1, "Unicode 🍎");
    for end in [1, 8, 15, 16, message.len() - 1] {
        let partial = message[..end].to_vec();
        let port = fake_mac(move |mut s| async move {
            let mut buf = [0u8; 256];
            let _ = s.read(&mut buf).await;
            s.write_all(&partial).await.unwrap();
            s.shutdown().await.unwrap();
        })
        .await;
        let (mut reader, _writer) = loopback(port, true)
            .await
            .start(Arc::new(Framebuffer::new(1, 1)));
        let event = next_matching(&mut reader, |e| {
            matches!(e, VncEvent::Lost(_) | VncEvent::ClipboardText(_))
        })
        .await;
        assert!(
            matches!(event, VncEvent::Lost(_)),
            "truncated at {end}: {event:?}"
        );
    }
}
