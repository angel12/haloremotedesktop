//! A scriptable fake kvmd for tests. TEST-ONLY: one fixed account, a video
//! clip instead of a capture card, and a log of everything a client did.
//!
//! It behaves like kvmd 4.82 on a GL.iNet Comet, over HTTPS (a self-signed
//! certificate, ring): `POST /api/auth/login` hands out an `auth_token`
//! cookie, which every other call needs; `/api/ws` is the control WebSocket
//! (binary HID frames in, `streamer` events out); `/api/media/ws` streams the
//! clip as `[0x01, key, annex-b]` messages, but only while a control socket
//! that asked for the stream (`stream=1`, kvmd's default) is open, as kvmd
//! runs the streamer only then; `POST /api/hid/print` records the
//! text it is given. It does not depend on Halo's client: it is the other
//! side of that wire, and decodes the HID frames with its own reader.
//!
//! The test account is `admin` with the password `halo-test-password`
//! (`Script::default()`). Those values are for tests only.
#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::convert::Infallible;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{HeaderValue, CONNECTION, CONTENT_TYPE, COOKIE, SET_COOKIE, UPGRADE};
use hyper::service::service_fn;
use hyper::upgrade::Upgraded;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use rcgen::{CertificateParams, DnType, KeyPair, SanType};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio::task::AbortHandle;
use tokio::time::MissedTickBehavior;
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

/// The test account's name.
pub const USER: &str = "admin";
/// The test account's password.
pub const PASSWORD: &str = "halo-test-password";

const SOLID_320X240: &[u8] = include_bytes!("../../h264/tests/fixtures/solid-320x240.h264");
const RESIZE: &[u8] = include_bytes!("../../h264/tests/fixtures/resize-160x120-to-168x100.h264");

/// What the fake streams as video.
#[derive(Debug, Clone)]
pub enum Clip {
    /// The `solid-320x240.h264` fixture of `halo-h264`.
    Solid320x240,
    /// The `resize-160x120-to-168x100.h264` fixture: the picture size changes
    /// part way through (the `streamer` event still says 160x120).
    Resize,
    /// Access units of the test's own, each one a whole Annex-B picture.
    /// The `streamer` event for it says 640x480.
    Custom(Vec<Vec<u8>>),
}

impl Clip {
    /// The clip's access units, in order.
    pub fn access_units(&self) -> Vec<Vec<u8>> {
        match self {
            Clip::Solid320x240 => access_units(SOLID_320X240),
            Clip::Resize => access_units(RESIZE),
            Clip::Custom(units) => units.clone(),
        }
    }

    /// The size the `streamer` event reports.
    fn resolution(&self) -> (u16, u16) {
        match self {
            Clip::Solid320x240 => (320, 240),
            Clip::Resize => (160, 120),
            Clip::Custom(_) => (640, 480),
        }
    }
}

/// The NAL units of an Annex-B stream, without their start codes.
fn nal_units(stream: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= stream.len() {
        if stream[i..i + 3] == [0, 0, 1] {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut units = Vec::new();
    for (k, &(_, begin)) in starts.iter().enumerate() {
        let end = starts.get(k + 1).map_or(stream.len(), |next| next.0);
        // The zero before a 4-byte start code, and any trailing zero bytes, aren't the NAL's.
        let nal = &stream[begin..end];
        let len = nal.iter().rposition(|&b| b != 0).map_or(0, |p| p + 1);
        if len > 0 {
            units.push(&nal[..len]);
        }
    }
    units
}

/// Splits an Annex-B stream into access units, each re-encoded with 4-byte
/// start codes. Test tooling: it assumes one slice per picture, so an access
/// unit ends with its slice NAL unit (type 1 or 5) and everything before it
/// (SPS, PPS, SEI) belongs to that picture. It panics on a stream that ends
/// without a slice. (`halo-h264`'s tests have a copy of this; a little
/// duplication between test-only crates keeps this one free of that
/// dependency.)
pub fn access_units(stream: &[u8]) -> Vec<Vec<u8>> {
    let mut units = Vec::new();
    let mut current = Vec::new();
    for nal in nal_units(stream) {
        current.extend_from_slice(&[0, 0, 0, 1]);
        current.extend_from_slice(nal);
        if matches!(nal[0] & 0x1f, 1 | 5) {
            units.push(std::mem::take(&mut current));
        }
    }
    assert!(current.is_empty(), "the stream ends without a slice");
    units
}

/// Whether an access unit holds an IDR slice (NAL type 5).
fn has_idr(unit: &[u8]) -> bool {
    nal_units(unit).iter().any(|nal| nal[0] & 0x1f == 5)
}

/// How the fake behaves.
#[derive(Debug, Clone)]
pub struct Script {
    /// The account that can sign in.
    pub user: String,
    pub password: String,
    /// Whether the media socket offers H.264. Without it, it offers JPEG only.
    pub h264: bool,
    pub clip: Clip,
    /// Access units per second, for the next media socket to start streaming.
    pub fps: u32,
}

impl Default for Script {
    fn default() -> Script {
        Script {
            user: USER.into(),
            password: PASSWORD.into(),
            h264: true,
            clip: Clip::Solid320x240,
            fps: 30,
        }
    }
}

/// One input event, as the control socket's binary frame decodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HidEvent {
    /// `[1, state, name...]`
    Key { name: String, down: bool },
    /// `[2, state, name...]`
    Button { name: String, down: bool },
    /// `[3, x_hi, x_lo, y_hi, y_lo]`, big-endian `i16`.
    Move { x: i16, y: i16 },
    /// `[5, squash, dx, dy]`, signed bytes.
    Wheel { dx: i8, dy: i8 },
    /// Anything else, kept whole.
    Unknown(Vec<u8>),
}

impl HidEvent {
    /// Reads one binary frame. Written from kvmd's format, not from Halo's
    /// encoders, so a test sees an encoder's mistake.
    pub fn decode(frame: &[u8]) -> HidEvent {
        let unknown = || HidEvent::Unknown(frame.to_vec());
        let named = |rest: &[u8]| String::from_utf8(rest.to_vec()).ok();
        match frame {
            [1, state, rest @ ..] => match named(rest) {
                Some(name) if *state <= 1 => HidEvent::Key {
                    name,
                    down: *state == 1,
                },
                _ => unknown(),
            },
            [2, state, rest @ ..] => match named(rest) {
                Some(name) if *state <= 1 => HidEvent::Button {
                    name,
                    down: *state == 1,
                },
                _ => unknown(),
            },
            [3, xh, xl, yh, yl] => HidEvent::Move {
                x: i16::from_be_bytes([*xh, *xl]),
                y: i16::from_be_bytes([*yh, *yl]),
            },
            [5, _, dx, dy] => HidEvent::Wheel {
                dx: i8::from_be_bytes([*dx]),
                dy: i8::from_be_bytes([*dy]),
            },
            _ => unknown(),
        }
    }
}

/// One sign-in attempt. The password is never kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginRecord {
    pub user: String,
    /// Whether the credentials were right.
    pub ok: bool,
}

struct Identity {
    der: Vec<u8>,
    acceptor: TlsAcceptor,
}

fn new_identity() -> Identity {
    let key = KeyPair::generate().expect("generate a key");
    let mut params = CertificateParams::new(Vec::<String>::new()).expect("certificate params");
    params
        .distinguished_name
        .push(DnType::CommonName, "test-kvmd");
    params.subject_alt_names = vec![
        SanType::DnsName("localhost".try_into().expect("a DNS name")),
        SanType::IpAddress([127, 0, 0, 1].into()),
    ];
    let cert = params.self_signed(&key).expect("self-sign");
    let der = cert.der().to_vec();
    // Name ring: other crates in the workspace link aws-lc, so rustls can't pick a default.
    let mut tls = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("TLS versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(der.clone())],
            PrivateKeyDer::try_from(key.serialize_der()).expect("a private key"),
        )
        .expect("a certificate and key");
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Identity {
        der,
        acceptor: TlsAcceptor::from(Arc::new(tls)),
    }
}

#[derive(Default)]
struct Record {
    hid: Vec<HidEvent>,
    printed: Vec<String>,
    logins: Vec<LoginRecord>,
    logouts: usize,
    keyframe_requests: usize,
}

struct State {
    script: Mutex<Script>,
    identity: Mutex<Identity>,
    tokens: Mutex<HashSet<String>>,
    record: Mutex<Record>,
    /// Whether the video source has a signal.
    online: AtomicBool,
    silent: AtomicBool,
    /// Only the media sockets are silent.
    media_silent: AtomicBool,
    /// WebSocket upgrades cut the connection instead of answering.
    refuse_sockets: AtomicBool,
    /// Signal changes, for the control sockets to announce.
    signal: broadcast::Sender<bool>,
    controls: AtomicUsize,
    /// Control sockets that asked for the stream: kvmd runs the streamer,
    /// and so sends video, only while there is at least one.
    stream_clients: AtomicUsize,
    medias: AtomicUsize,
    connections: Mutex<Vec<AbortHandle>>,
    sockets: Mutex<Vec<AbortHandle>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Counts an open WebSocket for as long as its task lives, aborted or not.
struct Open(Arc<State>, fn(&State) -> &AtomicUsize);

impl Open {
    fn new(state: &Arc<State>, counter: fn(&State) -> &AtomicUsize) -> Open {
        counter(state).fetch_add(1, Ordering::SeqCst);
        Open(state.clone(), counter)
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        (self.1)(&self.0).fetch_sub(1, Ordering::SeqCst);
    }
}

/// The running fake. Dropping it stops the server and cuts every connection.
pub struct TestKvmd {
    port: u16,
    state: Arc<State>,
    accept_loop: AbortHandle,
}

impl Drop for TestKvmd {
    fn drop(&mut self) {
        self.accept_loop.abort();
        self.drop_connections();
    }
}

impl TestKvmd {
    /// Starts on 127.0.0.1 with any free port.
    pub async fn start(script: Script) -> TestKvmd {
        Self::start_on("127.0.0.1:0", script)
            .await
            .expect("bind a test port")
    }

    pub async fn start_on(addr: &str, script: Script) -> std::io::Result<TestKvmd> {
        let listener = TcpListener::bind(addr).await?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(State {
            script: Mutex::new(script),
            identity: Mutex::new(new_identity()),
            tokens: Mutex::new(HashSet::new()),
            record: Mutex::new(Record::default()),
            online: AtomicBool::new(true),
            silent: AtomicBool::new(false),
            media_silent: AtomicBool::new(false),
            refuse_sockets: AtomicBool::new(false),
            signal: broadcast::channel(16).0,
            controls: AtomicUsize::new(0),
            stream_clients: AtomicUsize::new(0),
            medias: AtomicUsize::new(0),
            connections: Mutex::new(Vec::new()),
            sockets: Mutex::new(Vec::new()),
        });
        let accept_state = state.clone();
        let accept_loop = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let _ = tcp.set_nodelay(true);
                let conn = tokio::spawn(serve_connection(accept_state.clone(), tcp));
                let mut conns = lock(&accept_state.connections);
                conns.retain(|c| !c.is_finished());
                conns.push(conn.abort_handle());
            }
        })
        .abort_handle();
        Ok(TestKvmd {
            port,
            state,
            accept_loop,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The DER of the certificate later connections get.
    pub fn certificate(&self) -> Vec<u8> {
        lock(&self.state.identity).der.clone()
    }

    /// Its SHA-256 as `AB:CD:…`, the form Halo pins.
    pub fn certificate_fingerprint(&self) -> String {
        Sha256::digest(self.certificate())
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    }

    /// Gives later connections a new certificate and key.
    pub fn rotate_cert(&self) {
        *lock(&self.state.identity) = new_identity();
    }

    /// Edits the script in place. Sign-in and the offer take it at once; a
    /// media socket takes the clip and the rate when it starts streaming.
    pub fn update_script(&self, edit: impl FnOnce(&mut Script)) {
        edit(&mut lock(&self.state.script));
    }

    /// Every input frame the control sockets got, decoded, oldest first.
    pub fn hid_events(&self) -> Vec<HidEvent> {
        lock(&self.state.record).hid.clone()
    }

    /// Every text `POST /api/hid/print` took, oldest first.
    pub fn printed(&self) -> Vec<String> {
        lock(&self.state.record).printed.clone()
    }

    /// One line per thing clients have done so far, for `test-kvmd`'s log
    /// port: `login <user> <ok|refused>`, `print <text>` (backslashes,
    /// line feeds and carriage returns escaped as `\\`, `\n` and `\r`),
    /// `key|button <name> <1|0>`, `move <x> <y>`, `wheel <dx> <dy>` and
    /// `unknown <hex>`, then `streams <n>` (control sockets asking for video).
    pub fn log_report(&self) -> String {
        let mut out = String::new();
        {
            let record = lock(&self.state.record);
            for login in &record.logins {
                let verdict = if login.ok { "ok" } else { "refused" };
                let _ = writeln!(out, "login {} {verdict}", login.user);
            }
            for text in &record.printed {
                let escaped = text
                    .replace('\\', "\\\\")
                    .replace('\n', "\\n")
                    .replace('\r', "\\r");
                let _ = writeln!(out, "print {escaped}");
            }
            for event in &record.hid {
                let _ = match event {
                    HidEvent::Key { name, down } => {
                        writeln!(out, "key {name} {}", u8::from(*down))
                    }
                    HidEvent::Button { name, down } => {
                        writeln!(out, "button {name} {}", u8::from(*down))
                    }
                    HidEvent::Move { x, y } => writeln!(out, "move {x} {y}"),
                    HidEvent::Wheel { dx, dy } => writeln!(out, "wheel {dx} {dy}"),
                    HidEvent::Unknown(bytes) => {
                        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                        writeln!(out, "unknown {hex}")
                    }
                };
            }
        }
        let _ = writeln!(out, "streams {}", self.stream_clients());
        out
    }

    /// Every sign-in attempt, oldest first.
    pub fn logins(&self) -> Vec<LoginRecord> {
        lock(&self.state.record).logins.clone()
    }

    /// How many sessions were signed out.
    pub fn logouts(&self) -> usize {
        lock(&self.state.record).logouts
    }

    /// How many binary `[0x01]` messages the media sockets got.
    pub fn keyframe_requests(&self) -> usize {
        lock(&self.state.record).keyframe_requests
    }

    /// Control WebSockets open now that asked for the stream (`stream=1`, or
    /// no `stream` parameter). The media sockets send video only while there
    /// is one, as kvmd only runs the streamer then.
    pub fn stream_clients(&self) -> usize {
        self.state.stream_clients.load(Ordering::SeqCst)
    }

    /// Media WebSockets open now.
    pub fn media_sockets(&self) -> usize {
        self.state.medias.load(Ordering::SeqCst)
    }

    /// Control WebSockets open now.
    pub fn control_sockets(&self) -> usize {
        self.state.controls.load(Ordering::SeqCst)
    }

    /// Loses or restores the video signal: every control socket gets a
    /// `streamer` event, and the media sockets send no frames while it is
    /// off (the first one after it returns is a key frame).
    pub fn set_signal(&self, online: bool) {
        self.state.online.store(online, Ordering::SeqCst);
        let _ = self.state.signal.send(online);
    }

    /// While silent, neither socket sends anything, pongs included.
    pub fn set_silent(&self, silent: bool) {
        self.state.silent.store(silent, Ordering::SeqCst);
    }

    /// While media-silent, the media sockets send nothing, pongs included;
    /// the control sockets carry on.
    pub fn set_media_silent(&self, silent: bool) {
        self.state.media_silent.store(silent, Ordering::SeqCst);
    }

    /// While refusing, a WebSocket upgrade cuts every connection, like a
    /// network drop in the middle of a connect. Sign-in still works.
    pub fn set_refuse_sockets(&self, refuse: bool) {
        self.state.refuse_sockets.store(refuse, Ordering::SeqCst);
    }

    /// Makes every token stale: the next request with one gets 401. Open
    /// WebSockets stay open.
    pub fn expire_tokens(&self) {
        lock(&self.state.tokens).clear();
    }

    /// Cuts every live connection and WebSocket, like a network drop.
    pub fn drop_connections(&self) {
        drop_all(&self.state);
    }
}

fn drop_all(state: &State) {
    for conn in lock(&state.connections).drain(..) {
        conn.abort();
    }
    for socket in lock(&state.sockets).drain(..) {
        socket.abort();
    }
}

async fn serve_connection(state: Arc<State>, tcp: TcpStream) {
    let acceptor = lock(&state.identity).acceptor.clone();
    let Ok(tls) = acceptor.accept(tcp).await else {
        return;
    };
    let service = service_fn(move |req| {
        let state = state.clone();
        async move { Ok::<_, Infallible>(handle(state, req).await) }
    });
    let _ = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(tls), service)
        .with_upgrades()
        .await;
}

type Reply = Response<Full<Bytes>>;

fn json_reply(status: u16, body: &Value) -> Reply {
    let mut reply = Response::new(Full::new(Bytes::from(body.to_string())));
    *reply.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    reply
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    reply
}

fn ok() -> Reply {
    json_reply(200, &json!({ "ok": true, "result": {} }))
}

/// kvmd's error body: `{"ok":false,"result":{"error":…,"error_msg":…}}`.
fn failure(status: u16, error: &str, message: &str) -> Reply {
    json_reply(
        status,
        &json!({ "ok": false, "result": { "error": error, "error_msg": message } }),
    )
}

fn forbidden() -> Reply {
    failure(403, "ForbiddenError", "Forbidden")
}

fn unauthorized() -> Reply {
    failure(401, "UnauthorizedError", "Unauthorized")
}

/// The `auth_token` cookie of a request, when it is one still valid.
fn session_token(state: &State, req: &Request<Incoming>) -> Option<String> {
    let token = req
        .headers()
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix("auth_token="))?;
    lock(&state.tokens)
        .contains(token)
        .then(|| token.to_owned())
}

async fn handle(state: Arc<State>, mut req: Request<Incoming>) -> Reply {
    let path = req.uri().path().to_owned();
    let signing_in = req.method() == Method::POST && path == "/api/auth/login";
    let known = matches!(
        (req.method(), path.as_str()),
        (&Method::POST, "/api/auth/logout")
            | (&Method::GET, "/api/auth/check")
            | (&Method::GET, "/api/info")
            | (&Method::POST, "/api/hid/print")
            | (&Method::GET, "/api/ws")
            | (&Method::GET, "/api/media/ws")
    );
    if signing_in {
        return login(&state, req.into_body()).await;
    }
    if !known {
        return failure(404, "NotFoundError", "Not Found");
    }
    let Some(token) = session_token(&state, &req) else {
        return unauthorized();
    };
    let socket = matches!(path.as_str(), "/api/ws" | "/api/media/ws");
    if socket && state.refuse_sockets.load(Ordering::SeqCst) {
        // This connection's task is among those aborted.
        drop_all(&state);
        std::future::pending::<()>().await;
    }
    match path.as_str() {
        "/api/auth/logout" => {
            lock(&state.tokens).remove(&token);
            lock(&state.record).logouts += 1;
            ok()
        }
        "/api/auth/check" => ok(),
        "/api/info" => json_reply(200, &info(&state)),
        "/api/hid/print" => print(&state, req.into_body()).await,
        "/api/ws" => websocket(&state, &mut req, Kind::Control),
        _ => websocket(&state, &mut req, Kind::Media),
    }
}

/// `GET /api/info` in kvmd 4.82's shape. The host name, serial number, MAC and
/// IP address are made up, so a redaction of the reply has something to do.
fn info(state: &State) -> Value {
    let (width, height) = lock(&state.script).clip.resolution();
    json!({
        "ok": true,
        "result": {
            "meta": { "server": { "host": "test-kvmd.local" } },
            "hw": {
                "platform": { "type": "v2-hdmi", "base": "Test KVM", "serial": "TESTSERIAL0001" },
                "health": { "throttling": null },
            },
            "network": { "mac": "02:00:5e:10:00:01", "ipv4": "192.0.2.10" },
            "system": {
                "kvmd": { "version": "4.82" },
                "streamer": {
                    "app": "ustreamer",
                    "version": "6.0",
                    "features": { "h264": true },
                    "resolution": { "width": width, "height": height },
                },
                "kernel": { "system": "Linux", "release": "5.10.160" },
            },
        },
    })
}

/// The most a request body may be: more than any test sends.
const BODY_LIMIT: usize = 1 << 20;

async fn login(state: &Arc<State>, body: Incoming) -> Reply {
    let Ok(body) = Limited::new(body, BODY_LIMIT).collect().await else {
        return failure(400, "ValidationError", "Bad body");
    };
    let (mut user, mut passwd) = (String::new(), String::new());
    for (key, value) in form_urlencoded::parse(&body.to_bytes()) {
        match key.as_ref() {
            "user" => user = value.into_owned(),
            "passwd" => passwd = value.into_owned(),
            _ => {}
        }
    }
    let valid = {
        let script = lock(&state.script);
        user == script.user && passwd == script.password
    };
    lock(&state.record).logins.push(LoginRecord {
        user: user.clone(),
        ok: valid,
    });
    if !valid {
        return forbidden();
    }
    let token: String = rand::random::<[u8; 16]>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    lock(&state.tokens).insert(token.clone());
    let mut reply = ok();
    reply.headers_mut().insert(
        SET_COOKIE,
        HeaderValue::from_str(&format!("auth_token={token}; Path=/; HttpOnly"))
            .expect("a header value"),
    );
    reply
}

async fn print(state: &Arc<State>, body: Incoming) -> Reply {
    // The `limit` query parameter is accepted and ignored.
    let Ok(body) = Limited::new(body, BODY_LIMIT).collect().await else {
        return failure(400, "ValidationError", "Bad body");
    };
    let Ok(text) = String::from_utf8(body.to_bytes().to_vec()) else {
        return failure(400, "ValidationError", "The text is not UTF-8");
    };
    lock(&state.record).printed.push(text);
    ok()
}

#[derive(Clone, Copy)]
enum Kind {
    Control,
    Media,
}

fn header_has(
    req: &Request<Incoming>,
    name: impl hyper::header::AsHeaderName,
    token: &str,
) -> bool {
    req.headers()
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|t| t.trim().eq_ignore_ascii_case(token))
}

/// Accepts the upgrade and serves the socket on its own task.
fn websocket(state: &Arc<State>, req: &mut Request<Incoming>, kind: Kind) -> Reply {
    let key = req
        .headers()
        .get("sec-websocket-key")
        .map(|k| k.as_bytes().to_vec());
    let upgrade = header_has(req, UPGRADE, "websocket") && header_has(req, CONNECTION, "upgrade");
    let (true, Some(key)) = (upgrade, key) else {
        return failure(400, "ValidationError", "Not a WebSocket upgrade");
    };
    if req
        .headers()
        .get("sec-websocket-version")
        .is_none_or(|v| v != "13")
    {
        return failure(400, "ValidationError", "Unsupported WebSocket version");
    }
    let open = match kind {
        Kind::Control => Open::new(state, |s| &s.controls),
        Kind::Media => Open::new(state, |s| &s.medias),
    };
    let viewer = (matches!(kind, Kind::Control) && asks_for_stream(req))
        .then(|| Open::new(state, |s| &s.stream_clients));
    let upgraded = hyper::upgrade::on(req);
    let socket_state = state.clone();
    let task = tokio::spawn(async move {
        let _open = open;
        let _viewer = viewer;
        let Ok(upgraded) = upgraded.await else {
            return;
        };
        let ws = WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, None).await;
        match kind {
            Kind::Control => control_socket(socket_state, ws).await,
            Kind::Media => media_socket(socket_state, ws).await,
        }
    });
    {
        let mut sockets = lock(&state.sockets);
        sockets.retain(|s| !s.is_finished());
        sockets.push(task.abort_handle());
    }
    let mut reply = Response::new(Full::new(Bytes::new()));
    *reply.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let headers = reply.headers_mut();
    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(
        "sec-websocket-accept",
        HeaderValue::from_str(&derive_accept_key(&key)).expect("a header value"),
    );
    reply
}

/// Whether a control socket's `stream` query parameter asks for the video.
/// kvmd's default is yes; it reads `0`, `false`, `no` and `off` as no.
fn asks_for_stream(req: &Request<Incoming>) -> bool {
    let query = req.uri().query().unwrap_or("");
    form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key == "stream")
        .last()
        .is_none_or(|(_, value)| {
            !["0", "false", "no", "off"]
                .iter()
                .any(|no| value.eq_ignore_ascii_case(no))
        })
}

type Ws = WebSocketStream<TokioIo<Upgraded>>;

/// Whether a socket of this kind sends nothing now.
fn quiet(state: &State, kind: Kind) -> bool {
    state.silent.load(Ordering::SeqCst)
        || (matches!(kind, Kind::Media) && state.media_silent.load(Ordering::SeqCst))
}

/// Sends unless the fake is silent. `Err` means the socket is gone.
async fn say(state: &State, kind: Kind, ws: &mut Ws, message: Message) -> Result<(), ()> {
    if quiet(state, kind) {
        return Ok(());
    }
    ws.send(message).await.map_err(|_| ())
}

fn streamer_event(state: &State, online: bool) -> Message {
    let (width, height) = lock(&state.script).clip.resolution();
    let event = json!({
        "event_type": "streamer",
        "event": { "streamer": { "source": {
            "online": online,
            "resolution": { "width": width, "height": height },
        } } },
    });
    Message::text(event.to_string())
}

async fn control_socket(state: Arc<State>, mut ws: Ws) {
    let mut signal = state.signal.subscribe();
    let online = state.online.load(Ordering::SeqCst);
    if say(
        &state,
        Kind::Control,
        &mut ws,
        streamer_event(&state, online),
    )
    .await
    .is_err()
    {
        return;
    }
    loop {
        tokio::select! {
            incoming = ws.next() => {
                let Some(Ok(message)) = incoming else { return };
                match message {
                    Message::Binary(data) if data[..] == [0] => {
                        if say(&state, Kind::Control, &mut ws, Message::binary(vec![0xff])).await.is_err() {
                            return;
                        }
                    }
                    Message::Binary(data) => {
                        lock(&state.record).hid.push(HidEvent::decode(&data));
                    }
                    Message::Close(_) => return,
                    _ => {}
                }
            }
            changed = signal.recv() => match changed {
                Ok(online) => {
                    if say(&state, Kind::Control, &mut ws, streamer_event(&state, online)).await.is_err() {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return,
            },
        }
    }
}

/// The clip being played to one media socket.
struct Playback {
    /// Each access unit with whether it holds an IDR slice.
    units: Vec<(bool, Vec<u8>)>,
    next: usize,
    /// The next frame sent must be a key frame.
    want_key: bool,
    /// Frames were held back for lack of a signal.
    paused: bool,
}

impl Playback {
    /// The next message to send: `[0x01, key, access unit...]`.
    fn frame(&mut self) -> Option<Message> {
        if self.units.is_empty() {
            return None;
        }
        if self.want_key {
            // Skip ahead to the next IDR unit, wrapping round the clip.
            let len = self.units.len();
            if let Some(skip) = (0..len).find(|i| self.units[(self.next + i) % len].0) {
                self.next = (self.next + skip) % len;
            }
            self.want_key = false;
        }
        let (key, unit) = &self.units[self.next];
        self.next = (self.next + 1) % self.units.len();
        let mut message = Vec::with_capacity(2 + unit.len());
        message.extend_from_slice(&[0x01, u8::from(*key)]);
        message.extend_from_slice(unit);
        Some(Message::binary(message))
    }
}

async fn media_socket(state: Arc<State>, mut ws: Ws) {
    let (h264, fps) = {
        let script = lock(&state.script);
        (script.h264, script.fps.max(1))
    };
    let offer = if h264 {
        json!({ "event_type": "media", "event": { "video": { "h264": { "profile_level_id": "42E01F" } } } })
    } else {
        json!({ "event_type": "media", "event": { "video": { "jpeg": {} } } })
    };
    if say(
        &state,
        Kind::Media,
        &mut ws,
        Message::text(offer.to_string()),
    )
    .await
    .is_err()
    {
        return;
    }
    let mut ticker = tokio::time::interval(Duration::from_secs_f64(1.0 / f64::from(fps)));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut playback: Option<Playback> = None;
    loop {
        tokio::select! {
            incoming = ws.next() => {
                let Some(Ok(message)) = incoming else { return };
                match message {
                    Message::Text(text) => {
                        let start = serde_json::from_str::<Value>(&text)
                            .is_ok_and(|v| v["event_type"] == "start");
                        if start && h264 {
                            let units = lock(&state.script)
                                .clip
                                .access_units()
                                .into_iter()
                                .map(|unit| (has_idr(&unit), unit))
                                .collect();
                            playback = Some(Playback {
                                units,
                                next: 0,
                                want_key: true,
                                paused: false,
                            });
                        }
                    }
                    Message::Binary(data) if data[..] == [0] => {
                        if say(&state, Kind::Media, &mut ws, Message::binary(vec![0xff])).await.is_err() {
                            return;
                        }
                    }
                    Message::Binary(data) if data[..] == [1] => {
                        lock(&state.record).keyframe_requests += 1;
                        if let Some(playback) = playback.as_mut() {
                            playback.want_key = true;
                        }
                    }
                    Message::Close(_) => return,
                    _ => {}
                }
            }
            _ = ticker.tick() => {
                let Some(playing) = playback.as_mut() else { continue };
                let streaming = state.stream_clients.load(Ordering::SeqCst) > 0;
                if !streaming || !state.online.load(Ordering::SeqCst) || quiet(&state, Kind::Media) {
                    playing.paused = true;
                    continue;
                }
                if std::mem::take(&mut playing.paused) {
                    playing.want_key = true;
                }
                if let Some(frame) = playing.frame() {
                    if say(&state, Kind::Media, &mut ws, frame).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}
