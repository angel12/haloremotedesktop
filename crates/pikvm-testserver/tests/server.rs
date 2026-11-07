//! The fake kvmd, driven from the outside over HTTPS and WebSocket, the way
//! Halo's client will. The client side here is hand-written (hyper over rustls,
//! tungstenite) so the server is checked against the wire, not against Halo.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use halo_pikvm_testserver::{
    access_units, Clip, HidEvent, LoginRecord, Script, TestKvmd, PASSWORD, USER,
};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::Request;
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_rustls::{client::TlsStream, TlsConnector};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

/// Quick enough that a test never waits long for a frame.
const FAST: u32 = 500;
const WAIT: Duration = Duration::from_secs(5);
/// Long enough to be sure nothing more is coming, at `FAST`.
const QUIET: Duration = Duration::from_millis(150);

/// A token the server never issued.
const STALE: &str = "0123456789abcdef0123456789abcdef";

/// Trusts exactly the certificate the server holds now.
fn connector(der: Vec<u8>) -> TlsConnector {
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(der)).expect("a root");
    let config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

async fn tls(server: &TestKvmd) -> TlsStream<TcpStream> {
    let tcp = TcpStream::connect(("127.0.0.1", server.port()))
        .await
        .unwrap();
    connector(server.certificate())
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .expect("TLS handshake")
}

struct Answer {
    status: u16,
    set_cookie: Option<String>,
    body: Value,
}

/// One request on a fresh connection.
async fn call(
    server: &TestKvmd,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    body: &str,
) -> Answer {
    let io = TokioIo::new(tls(server).await);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
    tokio::spawn(conn);
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost");
    if let Some(cookie) = cookie {
        req = req.header("cookie", format!("auth_token={cookie}"));
    }
    let reply = sender
        .send_request(req.body(Full::new(Bytes::from(body.to_owned()))).unwrap())
        .await
        .unwrap();
    let status = reply.status().as_u16();
    let set_cookie = reply
        .headers()
        .get("set-cookie")
        .map(|v| v.to_str().unwrap().to_owned());
    let bytes = reply.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Answer {
        status,
        set_cookie,
        body,
    }
}

fn form(user: &str, passwd: &str) -> String {
    form_urlencoded::Serializer::new(String::new())
        .append_pair("user", user)
        .append_pair("passwd", passwd)
        .append_pair("expire", "0")
        .finish()
}

async fn sign_in(server: &TestKvmd, user: &str, passwd: &str) -> Answer {
    call(server, "POST", "/api/auth/login", None, &form(user, passwd)).await
}

/// The token in a `Set-Cookie` value.
fn token_of(set_cookie: &str) -> &str {
    set_cookie
        .strip_prefix("auth_token=")
        .and_then(|c| c.split(';').next())
        .expect("an auth_token cookie")
}

/// Signs in as the test account and returns the token.
async fn login(server: &TestKvmd) -> String {
    let answer = sign_in(server, USER, PASSWORD).await;
    assert_eq!(answer.status, 200);
    token_of(&answer.set_cookie.expect("a Set-Cookie header")).to_owned()
}

async fn check(server: &TestKvmd, cookie: &str) -> u16 {
    call(server, "GET", "/api/auth/check", Some(cookie), "")
        .await
        .status
}

type Ws = WebSocketStream<TlsStream<TcpStream>>;

async fn upgrade(server: &TestKvmd, path: &str, cookie: Option<&str>) -> Result<Ws, u16> {
    let url = format!("wss://127.0.0.1:{}{path}", server.port());
    let mut req = url.into_client_request().unwrap();
    if let Some(cookie) = cookie {
        req.headers_mut()
            .insert("cookie", format!("auth_token={cookie}").parse().unwrap());
    }
    match tokio_tungstenite::client_async(req, tls(server).await).await {
        Ok((ws, _)) => Ok(ws),
        Err(tokio_tungstenite::tungstenite::Error::Http(reply)) => Err(reply.status().as_u16()),
        Err(other) => panic!("{other}"),
    }
}

async fn control(server: &TestKvmd) -> Ws {
    let cookie = login(server).await;
    upgrade(server, "/api/ws?stream=0", Some(&cookie))
        .await
        .expect("the control socket")
}

/// A media socket, with a control socket beside it that asked for the
/// stream: kvmd sends video only while there is one.
struct Media {
    ws: Ws,
    _viewer: Ws,
}

impl std::ops::Deref for Media {
    type Target = Ws;
    fn deref(&self) -> &Ws {
        &self.ws
    }
}

impl std::ops::DerefMut for Media {
    fn deref_mut(&mut self) -> &mut Ws {
        &mut self.ws
    }
}

async fn media(server: &TestKvmd) -> Media {
    let cookie = login(server).await;
    let viewer = upgrade(server, "/api/ws?stream=1", Some(&cookie))
        .await
        .expect("the control socket");
    let ws = upgrade(server, "/api/media/ws", Some(&cookie))
        .await
        .expect("the media socket");
    Media {
        ws,
        _viewer: viewer,
    }
}

/// A script that streams quickly.
fn fast() -> Script {
    Script {
        fps: FAST,
        ..Script::default()
    }
}

async fn next(ws: &mut Ws) -> Message {
    tokio::time::timeout(WAIT, ws.next())
        .await
        .expect("a message in time")
        .expect("the socket is open")
        .expect("a message")
}

async fn next_json(ws: &mut Ws) -> Value {
    match next(ws).await {
        Message::Text(text) => serde_json::from_str(&text).unwrap(),
        other => panic!("{other:?}"),
    }
}

async fn next_binary(ws: &mut Ws) -> Vec<u8> {
    match next(ws).await {
        Message::Binary(data) => data.to_vec(),
        other => panic!("{other:?}"),
    }
}

/// Whether nothing arrives for `QUIET`.
async fn quiet(ws: &mut Ws) -> bool {
    tokio::time::timeout(QUIET, ws.next()).await.is_err()
}

/// Reads until nothing arrives for `QUIET`: frames already on their way have landed.
async fn drain(ws: &mut Ws) {
    while !quiet(ws).await {}
}

/// Whether the socket has ended (closed or cut).
async fn ends(ws: &mut Ws) -> bool {
    loop {
        match tokio::time::timeout(WAIT, ws.next()).await {
            Err(_) => return false,
            Ok(None) | Ok(Some(Err(_))) | Ok(Some(Ok(Message::Close(_)))) => return true,
            Ok(Some(Ok(_))) => {}
        }
    }
}

async fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    for _ in 0..500 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never: {what}");
}

/// Reads the offer and asks for H.264.
async fn start_video(ws: &mut Ws) {
    let offer = next_json(ws).await;
    assert_eq!(offer["event_type"], "media");
    ws.send(Message::text(
        r#"{"event_type":"start","event":{"type":"video","format":"h264"}}"#,
    ))
    .await
    .unwrap();
}

/// The type of the first NAL unit of an Annex-B access unit.
fn first_nal_type(unit: &[u8]) -> u8 {
    assert_eq!(unit[..4], [0, 0, 0, 1]);
    unit[4] & 0x1f
}

/// Whether an access unit holds an IDR slice, found the plain way.
fn holds_idr(unit: &[u8]) -> bool {
    unit.windows(5)
        .any(|w| w[..4] == [0, 0, 0, 1] && w[4] & 0x1f == 5)
}

/// Two groups of pictures built by hand, so a test can tell the pictures
/// apart by their last byte: an SPS and IDR, two P pictures, and again.
fn custom_clip() -> Vec<Vec<u8>> {
    let idr = |tag: u8| vec![0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x65, tag];
    let p = |tag: u8| vec![0, 0, 0, 1, 0x41, tag];
    vec![idr(0), p(1), p(2), idr(3), p(4), p(5)]
}

fn custom(fps: u32) -> Script {
    Script {
        clip: Clip::Custom(custom_clip()),
        fps,
        ..Script::default()
    }
}

#[tokio::test]
async fn the_splitter_gives_whole_pictures_with_four_byte_start_codes() {
    let stream = [
        &[0u8, 0, 1, 0x67, 1][..],
        &[0, 0, 1, 0x65, 2],
        &[0, 0, 0, 1, 0x41, 3],
    ]
    .concat();
    assert_eq!(
        access_units(&stream),
        vec![
            vec![0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x65, 2],
            vec![0, 0, 0, 1, 0x41, 3],
        ]
    );
    let units = Clip::Solid320x240.access_units();
    assert!(units.len() > 1);
    assert_eq!(first_nal_type(&units[0]), 7, "it starts with an SPS");
    assert!(holds_idr(&units[0]));
    let resize = Clip::Resize.access_units();
    assert!(resize.iter().filter(|u| holds_idr(u)).count() >= 2);
}

#[tokio::test]
async fn the_right_password_signs_in_with_a_cookie() {
    let server = TestKvmd::start(Script::default()).await;
    let answer = sign_in(&server, USER, PASSWORD).await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body, serde_json::json!({ "ok": true, "result": {} }));
    let cookie = answer.set_cookie.unwrap();
    assert!(cookie.starts_with("auth_token="), "{cookie}");
    assert!(cookie.ends_with("; Path=/; HttpOnly"), "{cookie}");
    let token = token_of(&cookie);
    assert_eq!(token.len(), 32);
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_ne!(
        login(&server).await,
        token,
        "each sign-in gets its own token"
    );
}

#[tokio::test]
async fn a_wrong_password_is_forbidden_and_logged_without_it() {
    let server = TestKvmd::start(Script::default()).await;
    let answer = sign_in(&server, USER, "not-the-password").await;
    assert_eq!(answer.status, 403);
    assert_eq!(answer.body["ok"], false);
    assert!(answer.set_cookie.is_none());
    assert_eq!(sign_in(&server, "root", PASSWORD).await.status, 403);
    login(&server).await;
    let record = |user: &str, ok| LoginRecord {
        user: user.into(),
        ok,
    };
    assert_eq!(
        server.logins(),
        vec![
            record(USER, false),
            record("root", false),
            record(USER, true)
        ]
    );
}

#[tokio::test]
async fn the_script_sets_the_account() {
    let server = TestKvmd::start(Script::default()).await;
    server.update_script(|s| {
        s.user = "ops".into();
        s.password = "other".into();
    });
    assert_eq!(sign_in(&server, USER, PASSWORD).await.status, 403);
    assert_eq!(sign_in(&server, "ops", "other").await.status, 200);
}

#[tokio::test]
async fn info_has_kvmds_shape_and_the_made_up_identity() {
    let server = TestKvmd::start(Script::default()).await;
    let cookie = login(&server).await;
    let answer = call(&server, "GET", "/api/info", Some(&cookie), "").await;
    assert_eq!(answer.status, 200);
    let body = answer.body;
    assert_eq!(body["ok"], true);
    assert_eq!(body["result"]["system"]["kvmd"]["version"], "4.82");
    assert_eq!(body["result"]["meta"]["server"]["host"], "test-kvmd.local");
    assert_eq!(body["result"]["network"]["mac"], "02:00:5e:10:00:01");
    assert_eq!(
        body["result"]["system"]["streamer"]["resolution"]["width"],
        320
    );
}

#[tokio::test]
async fn every_endpoint_but_login_needs_the_cookie() {
    let server = TestKvmd::start(Script::default()).await;
    for (method, path) in [
        ("POST", "/api/auth/logout"),
        ("GET", "/api/auth/check"),
        ("GET", "/api/info"),
        ("POST", "/api/hid/print?limit=0"),
    ] {
        for cookie in [None, Some(STALE)] {
            let answer = call(&server, method, path, cookie, "text").await;
            assert_eq!(answer.status, 401, "{method} {path} {cookie:?}");
            assert_eq!(answer.body["ok"], false);
        }
    }
    for path in ["/api/ws?stream=0", "/api/media/ws"] {
        // 401 comes before the upgrade, so no socket opens.
        for cookie in [None, Some(STALE)] {
            assert_eq!(
                upgrade(&server, path, cookie).await.err(),
                Some(401),
                "{path}"
            );
        }
    }
    assert!(server.printed().is_empty());
    assert_eq!(server.logouts(), 0);
    assert_eq!(server.control_sockets() + server.media_sockets(), 0);
    assert_eq!(check(&server, &login(&server).await).await, 200);
}

#[tokio::test]
async fn logout_invalidates_only_that_token() {
    let server = TestKvmd::start(Script::default()).await;
    let (first, second) = (login(&server).await, login(&server).await);
    let answer = call(&server, "POST", "/api/auth/logout", Some(&first), "").await;
    assert_eq!(answer.status, 200);
    assert_eq!(server.logouts(), 1);
    assert_eq!(check(&server, &first).await, 401);
    assert_eq!(check(&server, &second).await, 200);
}

#[tokio::test]
async fn expired_tokens_are_refused_until_the_next_sign_in() {
    let server = TestKvmd::start(Script::default()).await;
    let cookie = login(&server).await;
    server.expire_tokens();
    assert_eq!(check(&server, &cookie).await, 401);
    assert_eq!(
        upgrade(&server, "/api/ws", Some(&cookie)).await.err(),
        Some(401)
    );
    assert_eq!(check(&server, &login(&server).await).await, 200);
}

#[tokio::test]
async fn unknown_paths_are_not_found() {
    let server = TestKvmd::start(Script::default()).await;
    let cookie = login(&server).await;
    for (method, path) in [
        ("GET", "/"),
        ("GET", "/api/hid/keymaps"),
        ("GET", "/api/streamer"),
        ("GET", "/api/auth/login"),
    ] {
        let answer = call(&server, method, path, Some(&cookie), "").await;
        assert_eq!(answer.status, 404, "{path}");
    }
}

#[tokio::test]
async fn print_records_the_text() {
    let server = TestKvmd::start(Script::default()).await;
    let cookie = login(&server).await;
    let answer = call(
        &server,
        "POST",
        "/api/hid/print?limit=0",
        Some(&cookie),
        "hello\nwörld ✓",
    )
    .await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body, serde_json::json!({ "ok": true, "result": {} }));
    call(&server, "POST", "/api/hid/print", Some(&cookie), "second").await;
    assert_eq!(server.printed(), ["hello\nwörld ✓", "second"]);
}

#[tokio::test]
async fn the_control_socket_starts_with_the_streamer_state() {
    let server = TestKvmd::start(Script::default()).await;
    let mut ws = control(&server).await;
    assert_eq!(
        next_json(&mut ws).await,
        serde_json::json!({ "event_type": "streamer", "event": { "streamer": { "source": {
            "online": true, "resolution": { "width": 320, "height": 240 } } } } })
    );
    assert_eq!(server.control_sockets(), 1);
    server.update_script(|s| s.clip = Clip::Resize);
    let mut again = control(&server).await;
    let source = next_json(&mut again).await["event"]["streamer"]["source"].clone();
    assert_eq!(source["resolution"]["width"], 160);
    assert_eq!(source["resolution"]["height"], 120);
    assert_eq!(server.control_sockets(), 2);
}

#[tokio::test]
async fn the_control_socket_answers_a_ping_with_a_pong() {
    let server = TestKvmd::start(Script::default()).await;
    let mut ws = control(&server).await;
    next(&mut ws).await;
    ws.send(Message::binary(vec![0])).await.unwrap();
    assert_eq!(next_binary(&mut ws).await, [0xff]);
    assert!(server.hid_events().is_empty(), "a ping is not input");
}

#[tokio::test]
async fn each_kind_of_hid_frame_is_decoded() {
    let server = TestKvmd::start(Script::default()).await;
    let mut ws = control(&server).await;
    next(&mut ws).await;
    let frames: [&[u8]; 9] = [
        b"\x01\x01KeyA",
        b"\x01\x00KeyA",
        b"\x02\x01left",
        b"\x02\x00right",
        &[3, 0x80, 0x00, 0x7f, 0xff],
        &[3, 0x00, 0x0a, 0xff, 0xf6],
        &[5, 0, 0xfe, 0x03],
        &[9, 1, 2],
        &[1, 7, b'x'],
    ];
    for frame in frames {
        ws.send(Message::binary(frame.to_vec())).await.unwrap();
    }
    eventually("every frame is recorded", || {
        server.hid_events().len() == frames.len()
    })
    .await;
    let key = |name: &str, down| HidEvent::Key {
        name: name.into(),
        down,
    };
    let button = |name: &str, down| HidEvent::Button {
        name: name.into(),
        down,
    };
    assert_eq!(
        server.hid_events(),
        vec![
            key("KeyA", true),
            key("KeyA", false),
            button("left", true),
            button("right", false),
            HidEvent::Move {
                x: -32768,
                y: 32767
            },
            HidEvent::Move { x: 10, y: -10 },
            HidEvent::Wheel { dx: -2, dy: 3 },
            HidEvent::Unknown(vec![9, 1, 2]),
            HidEvent::Unknown(vec![1, 7, b'x']),
        ]
    );
}

#[tokio::test]
async fn halos_encoders_round_trip_through_the_decoder() {
    use halo_proto_pikvm::control::{key, mouse_button, mouse_move, wheel, Button};
    let server = TestKvmd::start(Script::default()).await;
    let mut ws = control(&server).await;
    next(&mut ws).await;
    let frames = [
        key("ShiftLeft", true),
        key("Digit1", false),
        mouse_button(Button::Middle, true),
        mouse_button(Button::Left, false),
        mouse_move(-1, 300),
        wheel(-1, 2),
    ];
    for frame in &frames {
        ws.send(Message::binary(frame.clone())).await.unwrap();
    }
    eventually("every frame is recorded", || {
        server.hid_events().len() == frames.len()
    })
    .await;
    let key = |name: &str, down| HidEvent::Key {
        name: name.into(),
        down,
    };
    let button = |name: &str, down| HidEvent::Button {
        name: name.into(),
        down,
    };
    assert_eq!(
        server.hid_events(),
        vec![
            key("ShiftLeft", true),
            key("Digit1", false),
            button("middle", true),
            button("left", false),
            HidEvent::Move { x: -1, y: 300 },
            HidEvent::Wheel { dx: -1, dy: 2 },
        ]
    );
}

#[tokio::test]
async fn set_signal_tells_every_control_socket() {
    let server = TestKvmd::start(Script::default()).await;
    let mut first = control(&server).await;
    let mut second = control(&server).await;
    next(&mut first).await;
    next(&mut second).await;
    for online in [false, true] {
        server.set_signal(online);
        for ws in [&mut first, &mut second] {
            let event = next_json(ws).await;
            assert_eq!(event["event_type"], "streamer");
            assert_eq!(event["event"]["streamer"]["source"]["online"], online);
        }
    }
    // A socket opened while the signal is off hears that at once.
    server.set_signal(false);
    let mut late = control(&server).await;
    let event = next_json(&mut late).await;
    assert_eq!(event["event"]["streamer"]["source"]["online"], false);
}

#[tokio::test]
async fn the_media_socket_offers_h264() {
    let server = TestKvmd::start(Script::default()).await;
    let mut ws = media(&server).await;
    assert_eq!(
        next_json(&mut ws).await,
        serde_json::json!({ "event_type": "media", "event": {
            "video": { "h264": { "profile_level_id": "42E01F" } } } })
    );
    assert_eq!(server.media_sockets(), 1);
}

#[tokio::test]
async fn without_h264_the_media_socket_offers_jpeg_and_streams_nothing() {
    let server = TestKvmd::start(Script {
        h264: false,
        ..fast()
    })
    .await;
    let mut ws = media(&server).await;
    assert_eq!(
        next_json(&mut ws).await,
        serde_json::json!({ "event_type": "media", "event": { "video": { "jpeg": {} } } })
    );
    ws.send(Message::text(
        r#"{"event_type":"start","event":{"type":"video","format":"h264"}}"#,
    ))
    .await
    .unwrap();
    assert!(quiet(&mut ws).await);
}

#[tokio::test]
async fn video_flows_only_while_a_control_socket_asks_for_the_stream() {
    let server = TestKvmd::start(fast()).await;
    let cookie = login(&server).await;
    let mut ws = upgrade(&server, "/api/media/ws", Some(&cookie))
        .await
        .unwrap();
    start_video(&mut ws).await;
    // Nobody asked for the stream, so kvmd keeps the streamer off.
    assert!(quiet(&mut ws).await);
    // A control socket opened with `stream=0` doesn't start it either.
    let _input_only = upgrade(&server, "/api/ws?stream=0", Some(&cookie))
        .await
        .unwrap();
    assert!(quiet(&mut ws).await);
    assert_eq!(server.stream_clients(), 0);
    // One that asks for it does, and the video starts from a key frame.
    let viewer = upgrade(&server, "/api/ws?stream=1", Some(&cookie))
        .await
        .unwrap();
    assert_eq!(next_binary(&mut ws).await[..2], [1, 1]);
    // When it leaves, the video stops.
    drop(viewer);
    eventually("the viewer is gone", || server.stream_clients() == 0).await;
    drain(&mut ws).await;
    assert!(quiet(&mut ws).await);
    // kvmd's default for `stream` is yes.
    let _default = upgrade(&server, "/api/ws", Some(&cookie)).await.unwrap();
    eventually("the default asks", || server.stream_clients() == 1).await;
    assert_eq!(next_binary(&mut ws).await[..2], [1, 1]);
}

#[tokio::test]
async fn no_frames_come_before_start() {
    let server = TestKvmd::start(fast()).await;
    let mut ws = media(&server).await;
    next(&mut ws).await;
    assert!(quiet(&mut ws).await);
    // A keyframe request alone doesn't start the video either, but it is counted.
    ws.send(Message::binary(vec![1])).await.unwrap();
    assert!(quiet(&mut ws).await);
    assert_eq!(server.keyframe_requests(), 1);
}

#[tokio::test]
async fn the_first_frame_is_a_key_frame_that_starts_with_an_sps() {
    let server = TestKvmd::start(fast()).await;
    let mut ws = media(&server).await;
    start_video(&mut ws).await;
    let frame = next_binary(&mut ws).await;
    assert_eq!(frame[..2], [0x01, 0x01]);
    assert_eq!(first_nal_type(&frame[2..]), 7);
    assert_eq!(frame[2..], Clip::Solid320x240.access_units()[0][..]);
}

#[tokio::test]
async fn frames_arrive_in_order_and_the_clip_loops() {
    let server = TestKvmd::start(fast()).await;
    let units = Clip::Solid320x240.access_units();
    let mut ws = media(&server).await;
    start_video(&mut ws).await;
    for i in 0..units.len() * 2 + 1 {
        let frame = next_binary(&mut ws).await;
        let unit = &units[i % units.len()];
        assert_eq!(frame[0], 0x01);
        assert_eq!(frame[1], u8::from(holds_idr(unit)), "frame {i}");
        assert_eq!(frame[2..], unit[..], "frame {i}");
    }
}

#[tokio::test]
async fn the_rate_is_the_scripts() {
    let server = TestKvmd::start(Script {
        fps: 20,
        ..Script::default()
    })
    .await;
    let mut ws = media(&server).await;
    start_video(&mut ws).await;
    next_binary(&mut ws).await;
    let began = std::time::Instant::now();
    for _ in 0..4 {
        next_binary(&mut ws).await;
    }
    // Four intervals of 50 ms.
    let took = began.elapsed();
    assert!(took >= Duration::from_millis(190), "{took:?}");
}

#[tokio::test]
async fn a_keyframe_request_skips_to_the_next_idr_and_is_counted() {
    // One frame a second: the request is processed (polled for below) a whole
    // tick before the next frame is due, however loaded the machine is.
    let server = TestKvmd::start(custom(1)).await;
    let mut ws = media(&server).await;
    start_video(&mut ws).await;
    let first = next_binary(&mut ws).await;
    assert_eq!(first[..2], [1, 1]);
    assert_eq!(*first.last().unwrap(), 0);
    assert_eq!(*next_binary(&mut ws).await.last().unwrap(), 1);
    ws.send(Message::binary(vec![1])).await.unwrap();
    eventually("the request is counted", || server.keyframe_requests() == 1).await;
    // Unit 2 was due next, but the request makes it unit 3, the next IDR.
    let frame = next_binary(&mut ws).await;
    assert_eq!(frame[..2], [1, 1]);
    assert_eq!(*frame.last().unwrap(), 3);
    assert_eq!(server.keyframe_requests(), 1);
    assert_eq!(*next_binary(&mut ws).await.last().unwrap(), 4);
}

#[tokio::test]
async fn a_keyframe_request_after_the_last_idr_wraps_round() {
    // One frame a second, as above.
    let server = TestKvmd::start(custom(1)).await;
    let mut ws = media(&server).await;
    start_video(&mut ws).await;
    for tag in 0..5 {
        assert_eq!(*next_binary(&mut ws).await.last().unwrap(), tag);
    }
    ws.send(Message::binary(vec![1])).await.unwrap();
    eventually("the request is counted", || server.keyframe_requests() == 1).await;
    // Unit 5 was due, but the next IDR from there is unit 0 of the next loop.
    let frame = next_binary(&mut ws).await;
    assert_eq!(frame[..2], [1, 1]);
    assert_eq!(*frame.last().unwrap(), 0);
    ws.send(Message::binary(vec![1])).await.unwrap();
    ws.send(Message::binary(vec![1])).await.unwrap();
    eventually("all are counted", || server.keyframe_requests() == 3).await;
}

#[tokio::test]
async fn the_media_socket_answers_a_ping_with_a_pong() {
    let server = TestKvmd::start(Script::default()).await;
    let mut ws = media(&server).await;
    next(&mut ws).await;
    ws.send(Message::binary(vec![0])).await.unwrap();
    assert_eq!(next_binary(&mut ws).await, [0xff]);
}

#[tokio::test]
async fn frames_pause_without_a_signal_and_resume_with_a_key_frame() {
    let server = TestKvmd::start(custom(FAST)).await;
    let mut ws = media(&server).await;
    start_video(&mut ws).await;
    next_binary(&mut ws).await;
    server.set_signal(false);
    drain(&mut ws).await;
    ws.send(Message::binary(vec![0])).await.unwrap();
    assert_eq!(
        next_binary(&mut ws).await,
        [0xff],
        "pings are still answered"
    );
    assert!(quiet(&mut ws).await);
    server.set_signal(true);
    let frame = next_binary(&mut ws).await;
    assert_eq!(frame[1], 1, "the first frame back is a key frame");
}

#[tokio::test]
async fn silent_sockets_send_nothing_at_all() {
    let server = TestKvmd::start(fast()).await;
    let mut media = media(&server).await;
    let mut control = control(&server).await;
    start_video(&mut media).await;
    next(&mut control).await;
    next_binary(&mut media).await;
    server.set_silent(true);
    drain(&mut media).await;
    media.send(Message::binary(vec![0])).await.unwrap();
    control.send(Message::binary(vec![0])).await.unwrap();
    server.set_signal(false);
    assert!(quiet(&mut media).await);
    assert!(quiet(&mut control).await, "no pong, no event");
    // The sockets stay open and still listen.
    control
        .send(Message::binary(b"\x01\x01KeyB".to_vec()))
        .await
        .unwrap();
    eventually("input is still recorded", || {
        !server.hid_events().is_empty()
    })
    .await;
    // Two control sockets: this one and the media socket's viewer.
    assert_eq!(server.control_sockets(), 2);
    assert_eq!(server.media_sockets(), 1);
    server.set_silent(false);
    media.send(Message::binary(vec![0])).await.unwrap();
    while next(&mut media).await != Message::binary(vec![0xff]) {}
}

#[tokio::test]
async fn drop_connections_closes_every_socket() {
    let server = TestKvmd::start(fast()).await;
    let mut media = media(&server).await;
    let mut control = control(&server).await;
    start_video(&mut media).await;
    next(&mut control).await;
    // Two control sockets: this one and the media socket's viewer.
    assert_eq!((server.control_sockets(), server.media_sockets()), (2, 1));
    server.drop_connections();
    assert!(ends(&mut media).await);
    assert!(ends(&mut control).await);
    eventually("the sockets are counted closed", || {
        server.control_sockets() == 0 && server.media_sockets() == 0
    })
    .await;
    // The server still takes new connections.
    let cookie = login(&server).await;
    assert!(upgrade(&server, "/api/ws", Some(&cookie)).await.is_ok());
}

#[tokio::test]
async fn closing_a_socket_is_counted() {
    let server = TestKvmd::start(Script::default()).await;
    let mut ws = control(&server).await;
    next(&mut ws).await;
    assert_eq!(server.control_sockets(), 1);
    ws.close(None).await.unwrap();
    drop(ws);
    eventually("the socket is counted closed", || {
        server.control_sockets() == 0
    })
    .await;
}

#[tokio::test]
async fn rotate_cert_changes_the_fingerprint() {
    let server = TestKvmd::start(Script::default()).await;
    let before = server.certificate_fingerprint();
    // `AB:CD:…`, 32 bytes.
    assert_eq!(before.len(), 32 * 3 - 1);
    assert!(before
        .split(':')
        .all(|b| b.len() == 2 && b.bytes().all(|c| matches!(c, b'0'..=b'9' | b'A'..=b'F'))));
    assert_eq!(server.certificate_fingerprint(), before);
    server.rotate_cert();
    assert_ne!(server.certificate_fingerprint(), before);
    // Later connections present the new certificate.
    login(&server).await;
}

#[tokio::test]
async fn start_on_reports_a_port_in_use() {
    let server = TestKvmd::start(Script::default()).await;
    let busy = format!("127.0.0.1:{}", server.port());
    assert!(TestKvmd::start_on(&busy, Script::default()).await.is_err());
}

#[tokio::test]
async fn dropping_the_server_stops_it() {
    let server = TestKvmd::start(Script::default()).await;
    let port = server.port();
    let mut ws = control(&server).await;
    next(&mut ws).await;
    drop(server);
    assert!(ends(&mut ws).await);
    eventually("the port refuses connections", || {
        std::net::TcpStream::connect(("127.0.0.1", port)).is_err()
    })
    .await;
}

#[tokio::test]
async fn the_log_report_lists_sign_ins_printed_text_and_input() {
    let server = TestKvmd::start(Script::default()).await;
    assert_eq!(sign_in(&server, USER, "wrong").await.status, 403);
    let token = login(&server).await;
    let answer = call(
        &server,
        "POST",
        "/api/hid/print?limit=0",
        Some(&token),
        "a\\b\nc",
    )
    .await;
    assert_eq!(answer.status, 200);
    let mut ws = control(&server).await;
    ws.send(Message::Binary(vec![1, 1, b'K', b'e', b'y', b'A'].into()))
        .await
        .unwrap();
    eventually("the key is recorded", || !server.hid_events().is_empty()).await;
    let report = server.log_report();
    let lines: Vec<&str> = report.lines().collect();
    assert!(lines.contains(&"login admin refused"), "{report}");
    assert!(lines.contains(&"login admin ok"), "{report}");
    assert!(lines.contains(&"print a\\\\b\\nc"), "{report}");
    assert!(lines.contains(&"key KeyA 1"), "{report}");
    // `control` asks for no video.
    assert_eq!(lines.last(), Some(&"streams 0"), "{report}");
}
