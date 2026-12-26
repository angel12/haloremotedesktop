//! Drives the test server with hand-written client bytes, so the server is
//! checked independently of Halo's own client.

use halo_proto_vnc::auth::{ard_response, vnc_response, ArdChallenge};
use halo_proto_vnc::decode::ZrleDecoder;
use halo_proto_vnc::messages as m;
use halo_vnc_testserver::{pattern, TestVncConfig, TestVncServer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

async fn greet(server: &TestVncServer) -> (TcpStream, Vec<u8>) {
    let mut s = TcpStream::connect(("127.0.0.1", server.port()))
        .await
        .unwrap();
    let mut version = [0u8; 12];
    s.read_exact(&mut version).await.unwrap();
    s.write_all(b"RFB 003.008\n").await.unwrap();
    let n = s.read_u8().await.unwrap();
    let mut types = vec![0u8; usize::from(n)];
    s.read_exact(&mut types).await.unwrap();
    (s, types)
}

async fn sign_in_vnc(s: &mut TcpStream, password: &str) -> u32 {
    s.write_all(&[m::SEC_VNC]).await.unwrap();
    let mut challenge = [0u8; 16];
    s.read_exact(&mut challenge).await.unwrap();
    s.write_all(&vnc_response(&challenge, password))
        .await
        .unwrap();
    s.read_u32().await.unwrap()
}

/// ClientInit, then reads ServerInit and returns the size.
async fn init(s: &mut TcpStream) -> (u16, u16) {
    s.write_all(&[1]).await.unwrap();
    let (w, h) = (s.read_u16().await.unwrap(), s.read_u16().await.unwrap());
    let mut pf = [0u8; 16];
    s.read_exact(&mut pf).await.unwrap();
    let len = s.read_u32().await.unwrap();
    let mut name = vec![0u8; len as usize];
    s.read_exact(&mut name).await.unwrap();
    (w, h)
}

/// Reads one rectangle header: (x, y, w, h, encoding).
async fn rect(s: &mut TcpStream) -> (u16, u16, u16, u16, i32) {
    let mut v = [0u16; 4];
    for x in &mut v {
        *x = s.read_u16().await.unwrap();
    }
    (v[0], v[1], v[2], v[3], s.read_i32().await.unwrap())
}

#[tokio::test]
async fn vnc_password_sign_in_and_a_wrong_password() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (mut s, types) = greet(&server).await;
    assert_eq!(types, vec![m::SEC_ARD, m::SEC_VNC]);
    assert_eq!(sign_in_vnc(&mut s, "halotest").await, 0);
    assert_eq!(init(&mut s).await, (320, 200));

    let (mut s, _) = greet(&server).await;
    assert_eq!(sign_in_vnc(&mut s, "wrong").await, 1);
    let len = s.read_u32().await.unwrap();
    let mut reason = vec![0u8; len as usize];
    s.read_exact(&mut reason).await.unwrap();
    assert_eq!(reason, b"Authentication failed");
    let log = server.log();
    assert_eq!(log.connections, 2);
    assert_eq!(log.signed_in, 1);
}

#[tokio::test]
async fn apple_version_and_ard_sign_in() {
    let server = TestVncServer::start(TestVncConfig {
        apple_version: true,
        ..TestVncConfig::default()
    })
    .await;
    let mut s = TcpStream::connect(("127.0.0.1", server.port()))
        .await
        .unwrap();
    let mut version = [0u8; 12];
    s.read_exact(&mut version).await.unwrap();
    assert_eq!(&version, b"RFB 003.889\n");
    s.write_all(b"RFB 003.008\n").await.unwrap();
    let n = s.read_u8().await.unwrap();
    let mut types = vec![0u8; usize::from(n)];
    s.read_exact(&mut types).await.unwrap();
    s.write_all(&[m::SEC_ARD]).await.unwrap();
    let generator = s.read_u16().await.unwrap();
    let key_len = usize::from(s.read_u16().await.unwrap());
    let mut prime = vec![0u8; key_len];
    let mut server_pub = vec![0u8; key_len];
    s.read_exact(&mut prime).await.unwrap();
    s.read_exact(&mut server_pub).await.unwrap();
    let ch = ArdChallenge {
        generator,
        key_len,
        prime,
        server_pub,
    };
    let reply = ard_response(&ch, "halo", "halo-test").unwrap();
    s.write_all(&reply).await.unwrap();
    assert_eq!(s.read_u32().await.unwrap(), 0);
    assert_eq!(init(&mut s).await, (320, 200));
    assert_eq!(server.log().chosen_security, vec![m::SEC_ARD]);
}

#[tokio::test]
async fn the_first_update_has_the_cursor_the_screen_layout_and_the_pattern() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (mut s, _) = greet(&server).await;
    sign_in_vnc(&mut s, "halotest").await;
    let (w, h) = init(&mut s).await;
    s.write_all(&m::set_encodings(&m::CLIENT_ENCODINGS))
        .await
        .unwrap();
    s.write_all(&m::update_request(false, 0, 0, w, h))
        .await
        .unwrap();

    assert_eq!(s.read_u8().await.unwrap(), m::S_UPDATE);
    s.read_u8().await.unwrap();
    assert_eq!(s.read_u16().await.unwrap(), 3);
    assert_eq!(rect(&mut s).await, (1, 1, 2, 2, m::ENC_CURSOR));
    let mut cursor = [0u8; 16 + 2];
    s.read_exact(&mut cursor).await.unwrap();
    assert_eq!(
        rect(&mut s).await,
        (0, 0, w, h, m::ENC_EXTENDED_DESKTOP_SIZE)
    );
    let mut layout = [0u8; 4 + 16];
    s.read_exact(&mut layout).await.unwrap();
    assert_eq!(layout[0], 1, "one screen");
    assert_eq!(rect(&mut s).await, (0, 0, w, h, m::ENC_ZRLE));
    let len = s.read_u32().await.unwrap();
    let mut body = vec![0u8; len as usize];
    s.read_exact(&mut body).await.unwrap();
    let pixels = ZrleDecoder::default()
        .decode(usize::from(w), usize::from(h), &body)
        .unwrap();
    let expected = pattern(w, h);
    assert_eq!(pixels.len(), expected.len());
    for (got, want) in pixels.chunks(4).zip(expected.chunks(4)) {
        assert_eq!(got[..3], want[..3]);
    }
}

#[tokio::test]
async fn input_clipboard_and_resize_reach_the_log() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (mut s, _) = greet(&server).await;
    sign_in_vnc(&mut s, "halotest").await;
    init(&mut s).await;
    s.write_all(&m::set_encodings(&[
        m::ENC_RAW,
        m::ENC_EXTENDED_DESKTOP_SIZE,
    ]))
    .await
    .unwrap();
    s.write_all(&m::key_event(true, 0x61)).await.unwrap();
    s.write_all(&m::pointer_event(1, 10, 20)).await.unwrap();
    s.write_all(&m::client_cut_text("café")).await.unwrap();
    s.write_all(&m::set_desktop_size(64, 48, 1, 0))
        .await
        .unwrap();
    s.write_all(&m::update_request(true, 0, 0, 64, 48))
        .await
        .unwrap();

    assert_eq!(s.read_u8().await.unwrap(), m::S_UPDATE);
    s.read_u8().await.unwrap();
    assert_eq!(s.read_u16().await.unwrap(), 2);
    assert_eq!(
        rect(&mut s).await,
        (1, 0, 64, 48, m::ENC_EXTENDED_DESKTOP_SIZE),
        "reason 1 (this client asked), status 0"
    );
    let mut layout = [0u8; 4 + 16];
    s.read_exact(&mut layout).await.unwrap();
    assert_eq!(rect(&mut s).await, (0, 0, 64, 48, m::ENC_RAW));
    let mut raw = vec![0u8; 64 * 48 * 4];
    s.read_exact(&mut raw).await.unwrap();
    assert_eq!(raw, pattern(64, 48));

    server.send_clipboard("from the server");
    assert_eq!(s.read_u8().await.unwrap(), m::S_CUT_TEXT);
    let mut pad = [0u8; 3];
    s.read_exact(&mut pad).await.unwrap();
    let len = s.read_u32().await.unwrap();
    let mut text = vec![0u8; len as usize];
    s.read_exact(&mut text).await.unwrap();
    assert_eq!(text, b"from the server");

    let log = server.log();
    assert_eq!(log.keys, vec![(true, 0x61)]);
    assert_eq!(log.pointer, vec![(1, 10, 20)]);
    assert_eq!(log.cut_text, vec!["café".to_owned()]);
    assert_eq!(log.size_requests, vec![(64, 48)]);
    assert_eq!(server.frame().0, 64);
}

#[tokio::test]
async fn dropped_connections_end_the_stream() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (mut s, _) = greet(&server).await;
    sign_in_vnc(&mut s, "halotest").await;
    init(&mut s).await;
    server.drop_connections();
    let mut buf = [0u8; 1];
    assert_eq!(s.read(&mut buf).await.unwrap(), 0);

    server.set_accepting(false);
    let mut s = TcpStream::connect(("127.0.0.1", server.port()))
        .await
        .unwrap();
    assert_eq!(s.read(&mut buf).await.unwrap_or(0), 0);
}

#[tokio::test]
async fn client_eof_closes_an_idle_writer() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (mut s, _) = greet(&server).await;
    assert_eq!(sign_in_vnc(&mut s, "halotest").await, 0);
    init(&mut s).await;
    s.shutdown().await.unwrap();
    let mut byte = [0];
    let n = tokio::time::timeout(std::time::Duration::from_secs(2), s.read(&mut byte))
        .await
        .expect("server kept the writer alive after EOF")
        .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn incremental_copies_use_only_advertised_encodings() {
    for encoding in [m::ENC_RAW, m::ENC_ZRLE, m::ENC_COPYRECT] {
        let server = TestVncServer::start(TestVncConfig {
            width: 8,
            height: 4,
            ..TestVncConfig::default()
        })
        .await;
        let (mut s, _) = greet(&server).await;
        assert_eq!(sign_in_vnc(&mut s, "halotest").await, 0);
        let (w, h) = init(&mut s).await;
        s.write_all(&m::update_request(false, 0, 0, w, h))
            .await
            .unwrap();
        let mut initial = vec![0; 4 + 12 + 8 * 4 * 4];
        s.read_exact(&mut initial).await.unwrap();

        s.write_all(&m::set_encodings(&[encoding])).await.unwrap();
        s.write_all(&m::update_request(true, 0, 0, w, h))
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), s.read_u8())
                .await
                .is_err()
        );
        server.copy(0, 0, 4, 2, 2, 1);
        let mut header = [0; 4];
        tokio::time::timeout(std::time::Duration::from_secs(2), s.read_exact(&mut header))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(header.as_slice(), m::update_header(1));
        if encoding == m::ENC_COPYRECT {
            assert_eq!(rect(&mut s).await, (4, 2, 2, 1, encoding));
            assert_eq!(s.read_u32().await.unwrap(), 0);
            continue;
        }
        assert_eq!(rect(&mut s).await, (0, 0, w, h, encoding));
        let expected = server.frame().2;
        let pixels = if encoding == m::ENC_ZRLE {
            let mut body = vec![0; s.read_u32().await.unwrap() as usize];
            s.read_exact(&mut body).await.unwrap();
            ZrleDecoder::default()
                .decode(usize::from(w), usize::from(h), &body)
                .unwrap()
        } else {
            let mut raw = vec![0; expected.len()];
            s.read_exact(&mut raw).await.unwrap();
            raw
        };
        assert_eq!(pixels.len(), expected.len());
        for (got, want) in pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(expected.as_chunks::<4>().0)
        {
            assert_eq!(got[..3], want[..3]);
        }
    }
}
