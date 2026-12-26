//! A scriptable RDP server for tests, on IronRDP's server crate. TEST-ONLY:
//! a fixed user and password, a generated certificate and test pattern, and
//! nothing from a real screen.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::num::{NonZeroU16, NonZeroUsize};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};

use ironrdp_cliprdr::backend::{ClipboardMessage, CliprdrBackend, CliprdrBackendFactory};
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest,
    FileContentsResponse, FormatDataRequest, FormatDataResponse, LockDataId,
    OwnedFormatDataResponse,
};
use ironrdp_displaycontrol::pdu::DisplayControlMonitorLayout;
use ironrdp_pdu::input::fast_path::SynchronizeFlags;
use ironrdp_pdu::rdp::capability_sets::server_codecs_capabilities;
use ironrdp_pdu::rdp::client_info::Credentials;
use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode};
use ironrdp_rdpsnd::pdu::{AudioFormat, WaveFormat};
use ironrdp_rdpsnd::server::{
    NegotiatedFormat, RdpsndError, RdpsndServerHandler, RdpsndServerMessage,
};
use ironrdp_server::{
    BitmapUpdate, CliprdrServerFactory, DesktopSize, DisplayContext, DisplayUpdate, KeyboardEvent,
    MouseButton, MouseEvent, PixelFormat, RGBAPointer, RdpServer, RdpServerDisplay,
    RdpServerDisplayUpdates, RdpServerInputHandler, ServerEvent, ServerEventSender, ServerResult,
    SoundServerFactory,
};
use rcgen::{CertificateParams, DnType, KeyPair, SanType};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, LocalSet};
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;

pub const USER: &str = "halo";
pub const PASSWORD: &str = "halo-test";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Security {
    /// TLS, then CredSSP (NLA) with [`USER`] and [`PASSWORD`].
    Nla,
    /// TLS only; the credentials arrive in the Client Info PDU.
    Tls,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    /// Lossless bitmaps, so a frame's pixels can be compared exactly.
    Bitmap,
    /// RemoteFX, when the client offers it (lossy).
    RemoteFx,
}

#[derive(Debug, Clone)]
pub struct TestRdpConfig {
    pub security: Security,
    pub codec: Codec,
    /// The desktop size when a client asks for none it can have.
    pub width: u16,
    pub height: u16,
    /// Prints a line to stderr when each connection opens and ends, with how
    /// it ended, so a UI test that loses its session can tell who hung up.
    pub trace: bool,
}

impl Default for TestRdpConfig {
    fn default() -> Self {
        Self {
            security: Security::Nla,
            codec: Codec::Bitmap,
            width: 1024,
            height: 768,
            trace: false,
        }
    }
}

/// A pointer event as the server saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pointer {
    Move(u16, u16),
    Button {
        button: &'static str,
        down: bool,
        x: u16,
        y: u16,
    },
    Wheel {
        vertical: bool,
        units: i16,
    },
}

/// What clients sent, for assertions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RdpLog {
    pub connections: u32,
    /// The desktop size each connection asked for at the start.
    pub initial_sizes: Vec<(u16, u16)>,
    /// `(down, scancode, extended)`.
    pub keys: Vec<(bool, u8, bool)>,
    /// `(down, UTF-16 unit)`.
    pub unicode: Vec<(bool, u16)>,
    /// Lock-key states from Synchronize events.
    pub syncs: Vec<u8>,
    pub pointer: Vec<Pointer>,
    pub clipboard: Vec<String>,
    /// Display Control requests: width, height and the desktop scale.
    pub layouts: Vec<(u32, u32, Option<u32>)>,
    /// Audio wave blocks the server sent.
    pub waves_sent: u32,
}

impl RdpLog {
    /// What `test-rdpd` reports on its log port for UI tests, one line each:
    /// `key <1 down|0 up> <scancode hex> <1 extended|0>`, `uni <1|0> <unit hex>`,
    /// `ptr move <x> <y>`, `ptr <button> <1|0> <x> <y>`, `ptr wheel <v|h> <units>`,
    /// `cut <text>` (line breaks as `\n`), `size <w> <h> <scale or ->`.
    pub fn report(&self) -> String {
        let mut out = String::new();
        for (down, code, ext) in &self.keys {
            out.push_str(&format!(
                "key {} {code:x} {}\n",
                u8::from(*down),
                u8::from(*ext)
            ));
        }
        for (down, unit) in &self.unicode {
            out.push_str(&format!("uni {} {unit:x}\n", u8::from(*down)));
        }
        for p in &self.pointer {
            match p {
                Pointer::Move(x, y) => out.push_str(&format!("ptr move {x} {y}\n")),
                Pointer::Button { button, down, x, y } => {
                    out.push_str(&format!("ptr {button} {} {x} {y}\n", u8::from(*down)))
                }
                Pointer::Wheel { vertical, units } => out.push_str(&format!(
                    "ptr wheel {} {units}\n",
                    if *vertical { "v" } else { "h" }
                )),
            }
        }
        for text in &self.clipboard {
            out.push_str(&format!("cut {}\n", text.replace('\n', "\\n")));
        }
        for (w, h, scale) in &self.layouts {
            let scale = scale.map_or("-".to_owned(), |s| s.to_string());
            out.push_str(&format!("size {w} {h} {scale}\n"));
        }
        out
    }
}

/// The test pattern: B = x, G = y, R = x ^ y (low bytes), A = 255, as BGRA.
pub fn pattern(w: u16, h: u16) -> Vec<u8> {
    let mut px = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
    for y in 0..h {
        for x in 0..w {
            px.extend_from_slice(&[x as u8, y as u8, (x ^ y) as u8, 0xff]);
        }
    }
    px
}

/// The pointer the server shows: a 16×16 red square, hotspot at (2, 3).
pub const POINTER_SIZE: u16 = 16;
pub const POINTER_HOTSPOT: (u16, u16) = (2, 3);

/// Why the server ends a session, sent as a Set Error Info PDU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    LogoffByUser,
    OtherConnection,
    IdleTimeout,
}

struct Identity {
    der: Vec<u8>,
    key_der: Vec<u8>,
    public_key: Vec<u8>,
}

fn new_identity() -> Identity {
    let key = KeyPair::generate().expect("generate a key");
    let mut params = CertificateParams::new(Vec::<String>::new()).expect("certificate params");
    params
        .distinguished_name
        .push(DnType::CommonName, "test-rdpd");
    params.subject_alt_names = vec![
        SanType::DnsName("localhost".try_into().expect("a DNS name")),
        SanType::IpAddress([127, 0, 0, 1].into()),
    ];
    let cert = params.self_signed(&key).expect("self-sign");
    Identity {
        der: cert.der().to_vec(),
        key_der: key.serialize_der(),
        // What CredSSP binds to: the subject public key's bits.
        public_key: key.public_key_raw().to_vec(),
    }
}

/// One connection, on the server's own thread (IronRDP's server isn't `Send`).
struct Session {
    abort: AbortHandle,
    events: mpsc::UnboundedSender<ServerEvent>,
}

type Sessions = Rc<RefCell<Vec<Session>>>;

fn send_all(sessions: &Sessions, make: impl Fn() -> ServerEvent) {
    sessions
        .borrow_mut()
        .retain(|s| s.events.send(make()).is_ok());
}

/// What tests ask of the server's thread.
enum Control {
    Drop,
    End(EndReason),
    Clipboard,
    Stop,
}

struct Shared {
    config: TestRdpConfig,
    identity: Mutex<Identity>,
    log: Mutex<RdpLog>,
    last_size: Mutex<(u16, u16)>,
    /// Text the server offers on its clipboard.
    clipboard: Mutex<Option<String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct TestRdpServer {
    port: u16,
    shared: Arc<Shared>,
    control: mpsc::UnboundedSender<Control>,
}

impl Drop for TestRdpServer {
    fn drop(&mut self) {
        let _ = self.control.send(Control::Stop);
    }
}

impl TestRdpServer {
    /// Starts on 127.0.0.1 with any free port.
    pub async fn start(config: TestRdpConfig) -> TestRdpServer {
        Self::start_on("127.0.0.1:0", config)
            .await
            .expect("bind a test port")
    }

    pub async fn start_on(addr: &str, config: TestRdpConfig) -> std::io::Result<TestRdpServer> {
        let listener = std::net::TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let shared = Arc::new(Shared {
            last_size: Mutex::new((config.width, config.height)),
            config,
            identity: Mutex::new(new_identity()),
            log: Mutex::new(RdpLog::default()),
            clipboard: Mutex::new(None),
        });
        let (control, commands) = mpsc::unbounded_channel();
        let thread_shared = shared.clone();
        std::thread::Builder::new()
            .name("test-rdpd".into())
            .spawn(move || serve(listener, thread_shared, commands))?;
        Ok(TestRdpServer {
            port,
            shared,
            control,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn log(&self) -> RdpLog {
        lock(&self.shared.log).clone()
    }

    /// The certificate the next connection gets, as DER.
    pub fn certificate(&self) -> Vec<u8> {
        lock(&self.shared.identity).der.clone()
    }

    /// Gives later connections a new certificate and key.
    pub fn rotate_certificate(&self) {
        *lock(&self.shared.identity) = new_identity();
    }

    /// The last size set by any connection, or the configured default.
    pub fn size(&self) -> (u16, u16) {
        *lock(&self.shared.last_size)
    }

    /// Ends every connection without a word, like a network drop.
    pub fn drop_connections(&self) {
        let _ = self.control.send(Control::Drop);
    }

    /// Ends every session the way Windows does, with a reason.
    pub fn end_sessions(&self, reason: EndReason) {
        let _ = self.control.send(Control::End(reason));
    }

    /// Puts `text` on the server's clipboard and tells connected clients.
    pub fn send_clipboard(&self, text: &str) {
        *lock(&self.shared.clipboard) = Some(text.to_owned());
        let _ = self.control.send(Control::Clipboard);
    }
}

/// Ends a connection the server has finished with without losing its last PDU.
///
/// Closing a socket that still holds unread client data (input, frame
/// acknowledgements) sends a reset, and the client's kernel may then drop the
/// Set Error Info PDU that was still waiting to be read: the client sees a
/// dropped connection and reconnects instead of reporting why the session
/// ended. So this sends a FIN and reads until the client closes its side.
async fn close_gently(tcp: &mut tokio::net::TcpStream) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let _ = tcp.shutdown().await;
    let mut buf = [0u8; 4096];
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while matches!(tcp.read(&mut buf).await, Ok(n) if n > 0) {}
    })
    .await;
}

/// Seconds since the first server started, for trace lines.
fn since_start() -> String {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    format!("[{:9.3}]", start.elapsed().as_secs_f64())
}

/// The server's thread: accepts connections and obeys `commands`.
fn serve(
    listener: std::net::TcpListener,
    shared: Arc<Shared>,
    mut commands: mpsc::UnboundedReceiver<Control>,
) {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    let _ = since_start();
    let local = LocalSet::new();
    let sessions: Sessions = Rc::new(RefCell::new(Vec::new()));
    local.block_on(&rt, async move {
        let Ok(listener) = TcpListener::from_std(listener) else {
            return;
        };
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let Ok((mut tcp, peer)) = accepted else { continue };
                    let _ = tcp.set_nodelay(true);
                    let Some(mut server) = build_server(&shared) else { continue };
                    let id = {
                        let mut log = lock(&shared.log);
                        log.connections += 1;
                        log.connections
                    };
                    let trace = shared.config.trace;
                    if trace {
                        eprintln!("{} connection {id} opened from {peer}", since_start());
                    }
                    let events = server.event_sender().clone();
                    let task = tokio::task::spawn_local(async move {
                        let result = server.run_connection(&mut tcp).await;
                        if trace {
                            match &result {
                                Ok(()) => eprintln!("{} connection {id} ended", since_start()),
                                Err(e) => eprintln!("{} connection {id} failed: {e:#}", since_start()),
                            }
                        }
                        close_gently(&mut tcp).await;
                    });
                    sessions.borrow_mut().push(Session { abort: task.abort_handle(), events });
                }
                command = commands.recv() => match command {
                    Some(Control::Drop) => {
                        for s in sessions.borrow_mut().drain(..) {
                            s.abort.abort();
                        }
                    }
                    Some(Control::End(reason)) => {
                        let code = match reason {
                            EndReason::LogoffByUser => ProtocolIndependentCode::LogoffByUser,
                            EndReason::OtherConnection => {
                                ProtocolIndependentCode::DisconnectedByOtherconnection
                            }
                            EndReason::IdleTimeout => ProtocolIndependentCode::IdleTimeout,
                        };
                        send_all(&sessions, || {
                            ServerEvent::Disconnect(ErrorInfo::ProtocolIndependentCode(code))
                        });
                    }
                    Some(Control::Clipboard) => send_all(&sessions, || {
                        ServerEvent::Clipboard(ClipboardMessage::SendInitiateCopy(vec![
                            ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT),
                        ]))
                    }),
                    Some(Control::Stop) | None => {
                        for s in sessions.borrow_mut().drain(..) {
                            s.abort.abort();
                        }
                        return;
                    }
                },
            }
        }
    });
}

fn build_server(shared: &Arc<Shared>) -> Option<RdpServer> {
    let (certs, key, public_key) = {
        let id = lock(&shared.identity);
        (
            vec![CertificateDer::from(id.der.clone())],
            PrivateKeyDer::try_from(id.key_der.clone()).ok()?,
            id.public_key.clone(),
        )
    };
    // Name ring: the server crate also links aws-lc, so rustls can't pick a default.
    let tls = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .ok()?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .ok()?;
    let acceptor = TlsAcceptor::from(Arc::new(tls));
    let builder = RdpServer::builder().with_addr(([127, 0, 0, 1], 0));
    let builder = match shared.config.security {
        Security::Nla => builder.with_hybrid(acceptor, public_key),
        Security::Tls => builder.with_tls(acceptor),
    };
    let codecs = match shared.config.codec {
        Codec::Bitmap => server_codecs_capabilities(&["remotefx:off"]),
        Codec::RemoteFx => server_codecs_capabilities(&["remotefx:on"]),
    }
    .ok()?;
    let sender = Arc::new(Mutex::new(None));
    let mut server = builder
        .with_input_handler(Input(shared.clone()))
        .with_display_handler(Display::new(shared.clone()))
        .with_cliprdr_factory(Some(Box::new(Clipboard {
            shared: shared.clone(),
            sender: sender.clone(),
        })))
        .with_sound_factory(Some(Box::new(Sound {
            shared: shared.clone(),
            sender: Arc::new(Mutex::new(None)),
        })))
        .with_bitmap_codecs(codecs)
        // Like Windows: the desktop takes the size the client asks for.
        .with_honor_client_desktop_size(Some(DesktopSize {
            width: 8192,
            height: 8192,
        }))
        .build();
    server.set_credentials(Some(Credentials {
        username: USER.to_owned(),
        password: PASSWORD.to_owned(),
        domain: None,
    }));
    Some(server)
}

struct Input(Arc<Shared>);

impl RdpServerInputHandler for Input {
    fn keyboard(&mut self, event: KeyboardEvent) {
        let mut log = lock(&self.0.log);
        match event {
            KeyboardEvent::Pressed { code, extended } => log.keys.push((true, code, extended)),
            KeyboardEvent::Released { code, extended } => log.keys.push((false, code, extended)),
            KeyboardEvent::UnicodePressed(u) => log.unicode.push((true, u)),
            KeyboardEvent::UnicodeReleased(u) => log.unicode.push((false, u)),
            KeyboardEvent::Synchronize(flags) => log.syncs.push(SynchronizeFlags::bits(&flags)),
        }
    }

    fn mouse(&mut self, event: MouseEvent) {
        let p = match event {
            MouseEvent::Move { x, y } => Pointer::Move(x, y),
            MouseEvent::Button {
                x,
                y,
                button,
                pressed,
            } => Pointer::Button {
                button: match button {
                    MouseButton::Left => "left",
                    MouseButton::Right => "right",
                    MouseButton::Middle => "middle",
                    MouseButton::X1 => "back",
                    MouseButton::X2 => "forward",
                    _ => "other",
                },
                down: pressed,
                x,
                y,
            },
            MouseEvent::VerticalScroll { value } => Pointer::Wheel {
                vertical: true,
                units: value,
            },
            MouseEvent::HorizontalScroll { value } => Pointer::Wheel {
                vertical: false,
                units: value,
            },
            _ => return,
        };
        lock(&self.0.log).pointer.push(p);
    }
}

struct Display {
    shared: Arc<Shared>,
    size: (u16, u16),
    updates: Option<mpsc::UnboundedSender<DisplayUpdate>>,
}

impl Display {
    fn new(shared: Arc<Shared>) -> Self {
        Self {
            size: (shared.config.width, shared.config.height),
            shared,
            updates: None,
        }
    }

    fn set_size(&mut self, width: u16, height: u16) {
        self.size = (width, height);
        *lock(&self.shared.last_size) = self.size;
    }

    fn full_frame(&self) -> DisplayUpdate {
        let (w, h) = self.size;
        DisplayUpdate::Bitmap(BitmapUpdate {
            x: 0,
            y: 0,
            width: NonZeroU16::new(w).expect("non-zero width"),
            height: NonZeroU16::new(h).expect("non-zero height"),
            format: PixelFormat::BgrA32,
            data: pattern(w, h).into(),
            stride: NonZeroUsize::new(usize::from(w) * 4).expect("non-zero stride"),
        })
    }

    fn subscribe(&mut self) -> Updates {
        let (tx, rx) = mpsc::unbounded_channel();
        let side = usize::from(POINTER_SIZE);
        let _ = tx.send(DisplayUpdate::RGBAPointer(RGBAPointer {
            cache_index: 0,
            width: POINTER_SIZE,
            height: POINTER_SIZE,
            hot_x: POINTER_HOTSPOT.0,
            hot_y: POINTER_HOTSPOT.1,
            // Despite the type's name, the bytes go on the wire as BGRA.
            data: [0x00, 0x00, 0xff, 0xff].repeat(side * side),
        }));
        let _ = tx.send(self.full_frame());
        self.updates = Some(tx);
        Updates(rx)
    }
}

struct Updates(mpsc::UnboundedReceiver<DisplayUpdate>);

#[async_trait::async_trait]
impl RdpServerDisplayUpdates for Updates {
    async fn next_update(&mut self) -> ServerResult<Option<DisplayUpdate>> {
        Ok(self.0.recv().await)
    }
}

#[async_trait::async_trait]
impl RdpServerDisplay for Display {
    async fn size(&mut self) -> DesktopSize {
        let (width, height) = self.size;
        DesktopSize { width, height }
    }

    async fn request_initial_size(&mut self, client_size: DesktopSize) -> DesktopSize {
        lock(&self.shared.log)
            .initial_sizes
            .push((client_size.width, client_size.height));
        if client_size.width > 0 && client_size.height > 0 {
            self.set_size(client_size.width, client_size.height);
        }
        self.size().await
    }

    async fn updates(
        &mut self,
        _ctx: DisplayContext,
    ) -> ServerResult<Box<dyn RdpServerDisplayUpdates>> {
        Ok(Box::new(self.subscribe()))
    }

    fn request_layout(&mut self, layout: DisplayControlMonitorLayout) {
        let Some(primary) = layout.monitors().iter().find(|m| m.is_primary()) else {
            return;
        };
        let (w, h) = primary.dimensions();
        lock(&self.shared.log)
            .layouts
            .push((w, h, primary.desktop_scale_factor()));
        let (Ok(width), Ok(height)) = (u16::try_from(w), u16::try_from(h)) else {
            return;
        };
        self.set_size(width, height);
        if let Some(tx) = &self.updates {
            let _ = tx.send(DisplayUpdate::Resize(DesktopSize { width, height }));
            let _ = tx.send(self.full_frame());
        }
    }
}

type SenderSlot = Arc<Mutex<Option<mpsc::UnboundedSender<ServerEvent>>>>;

struct Clipboard {
    shared: Arc<Shared>,
    sender: SenderSlot,
}

impl ServerEventSender for Clipboard {
    fn set_sender(&mut self, sender: mpsc::UnboundedSender<ServerEvent>) {
        *lock(&self.sender) = Some(sender);
    }
}

impl CliprdrBackendFactory for Clipboard {
    fn build_cliprdr_backend(&self) -> Box<dyn CliprdrBackend> {
        Box::new(ClipBackend {
            shared: self.shared.clone(),
            sender: self.sender.clone(),
        })
    }
}

impl CliprdrServerFactory for Clipboard {}

#[derive(Debug)]
struct ClipBackend {
    shared: Arc<Shared>,
    sender: SenderSlot,
}

ironrdp_core::impl_as_any!(ClipBackend);

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Shared")
    }
}

impl ClipBackend {
    fn send(&self, message: ClipboardMessage) {
        if let Some(tx) = lock(&self.sender).as_ref() {
            let _ = tx.send(ServerEvent::Clipboard(message));
        }
    }
}

impl CliprdrBackend for ClipBackend {
    fn temporary_directory(&self) -> &str {
        ".cliprdr"
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::empty()
    }

    fn on_ready(&mut self) {
        if lock(&self.shared.clipboard).is_some() {
            self.send(ClipboardMessage::SendInitiateCopy(vec![
                ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT),
            ]));
        }
    }

    fn on_request_format_list(&mut self) {}

    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}

    fn on_remote_copy(&mut self, available_formats: &[ClipboardFormat]) {
        if available_formats
            .iter()
            .any(|f| f.id == ClipboardFormatId::CF_UNICODETEXT)
        {
            self.send(ClipboardMessage::SendInitiatePaste(
                ClipboardFormatId::CF_UNICODETEXT,
            ));
        }
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        let text = lock(&self.shared.clipboard).clone();
        let response = match text {
            Some(text) if request.format == ClipboardFormatId::CF_UNICODETEXT => {
                OwnedFormatDataResponse::new_unicode_string(&text)
            }
            _ => OwnedFormatDataResponse::new_error(),
        };
        self.send(ClipboardMessage::SendFormatData(response));
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        if response.is_error() {
            return;
        }
        if let Ok(text) = response.to_unicode_string() {
            lock(&self.shared.log).clipboard.push(text);
        }
    }

    fn on_file_contents_request(&mut self, _: FileContentsRequest) {}

    fn on_file_contents_response(&mut self, _: FileContentsResponse<'_>) {}

    fn on_lock(&mut self, _: LockDataId) {}

    fn on_unlock(&mut self, _: LockDataId) {}
}

struct Sound {
    shared: Arc<Shared>,
    sender: SenderSlot,
}

impl ServerEventSender for Sound {
    fn set_sender(&mut self, sender: mpsc::UnboundedSender<ServerEvent>) {
        *lock(&self.sender) = Some(sender);
    }
}

impl SoundServerFactory for Sound {
    fn build_backend(&self) -> Box<dyn RdpsndServerHandler> {
        Box::new(Tone {
            shared: self.shared.clone(),
            sender: self.sender.clone(),
            task: None,
        })
    }
}

/// 16-bit stereo PCM at 44.1 kHz, the only format the test server offers.
pub const SAMPLE_RATE: u32 = 44_100;

const PCM: [AudioFormat; 1] = [AudioFormat {
    format: WaveFormat::PCM,
    n_channels: 2,
    n_samples_per_sec: SAMPLE_RATE,
    n_avg_bytes_per_sec: SAMPLE_RATE * 4,
    n_block_align: 4,
    bits_per_sample: 16,
    data: None,
}];

/// A 440 Hz tone in 20 ms blocks.
#[derive(Debug)]
struct Tone {
    shared: Arc<Shared>,
    sender: SenderSlot,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl RdpsndServerHandler for Tone {
    fn get_formats(&self) -> &[AudioFormat] {
        &PCM
    }

    fn choose_format<'a>(
        &mut self,
        common: &'a [NegotiatedFormat],
    ) -> Option<&'a NegotiatedFormat> {
        common.first()
    }

    fn start(&mut self, _format: &NegotiatedFormat) -> Result<(), Box<dyn RdpsndError>> {
        let shared = self.shared.clone();
        let sender = self.sender.clone();
        self.task = Some(tokio::task::spawn_local(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_millis(20));
            let frames = SAMPLE_RATE / 50;
            let step = 2.0 * std::f32::consts::PI * 440.0 / SAMPLE_RATE as f32;
            let mut phase = 0.0f32;
            let mut ts = 0u32;
            loop {
                tick.tick().await;
                let mut data = Vec::with_capacity(frames as usize * 4);
                for _ in 0..frames {
                    let v = (phase.sin() * 8000.0) as i16;
                    phase = (phase + step) % (2.0 * std::f32::consts::PI);
                    data.extend_from_slice(&v.to_le_bytes());
                    data.extend_from_slice(&v.to_le_bytes());
                }
                let sent = lock(&sender).as_ref().is_some_and(|tx| {
                    tx.send(ServerEvent::Rdpsnd(RdpsndServerMessage::Wave(data, ts)))
                        .is_ok()
                });
                if sent {
                    lock(&shared.log).waves_sent += 1;
                }
                ts = ts.wrapping_add(20);
            }
        }));
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl Drop for Tone {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn simultaneous_displays_keep_their_sizes_and_updates() {
        let server = TestRdpServer::start(TestRdpConfig::default()).await;
        let mut first = Display::new(server.shared.clone());
        first
            .request_initial_size(DesktopSize {
                width: 320,
                height: 240,
            })
            .await;
        let mut second = Display::new(server.shared.clone());
        assert_eq!(second.size().await.width, 1024);
        second
            .request_initial_size(DesktopSize {
                width: 400,
                height: 300,
            })
            .await;
        let mut a = first.subscribe().0;
        let mut b = second.subscribe().0;
        for (rx, expected) in [(&mut a, (320, 240)), (&mut b, (400, 300))] {
            assert!(matches!(rx.try_recv(), Ok(DisplayUpdate::RGBAPointer(_))));
            let DisplayUpdate::Bitmap(frame) = rx.try_recv().unwrap() else {
                panic!("expected initial frame")
            };
            assert_eq!((frame.width.get(), frame.height.get()), expected);
        }
        first.request_layout(
            DisplayControlMonitorLayout::new_single_primary_monitor(640, 480, None, None).unwrap(),
        );
        assert!(
            matches!(a.try_recv(), Ok(DisplayUpdate::Resize(size)) if (size.width, size.height) == (640, 480))
        );
        assert!(
            matches!(a.try_recv(), Ok(DisplayUpdate::Bitmap(frame)) if (frame.width.get(), frame.height.get()) == (640, 480))
        );
        assert!(matches!(
            b.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        assert_eq!(second.size().await.width, 400);
        assert_eq!(server.log().initial_sizes, [(320, 240), (400, 300)]);
    }

    #[test]
    fn the_pattern_encodes_coordinates() {
        let px = pattern(300, 2);
        assert_eq!(px.len(), 300 * 2 * 4);
        let at = |x: usize, y: usize| &px[(y * 300 + x) * 4..][..4];
        assert_eq!(at(0, 0), [0, 0, 0, 0xff]);
        assert_eq!(at(5, 1), [5, 1, 4, 0xff]);
        assert_eq!(at(257, 1), [1, 1, 0, 0xff], "low bytes only");
    }

    #[test]
    fn the_report_has_one_line_per_event() {
        let log = RdpLog {
            keys: vec![(true, 0x1c, false), (false, 0x5b, true)],
            unicode: vec![(true, 0xe9)],
            pointer: vec![
                Pointer::Move(10, 20),
                Pointer::Button {
                    button: "left",
                    down: true,
                    x: 1,
                    y: 2,
                },
                Pointer::Wheel {
                    vertical: true,
                    units: -120,
                },
            ],
            clipboard: vec!["a\nb".into()],
            layouts: vec![(1280, 800, Some(200)), (800, 600, None)],
            ..RdpLog::default()
        };
        assert_eq!(
            log.report(),
            "key 1 1c 0\nkey 0 5b 1\nuni 1 e9\nptr move 10 20\nptr left 1 1 2\n\
             ptr wheel v -120\ncut a\\nb\nsize 1280 800 200\nsize 800 600 -\n"
        );
    }

    #[tokio::test]
    async fn the_server_listens_and_stops() {
        let server = TestRdpServer::start(TestRdpConfig::default()).await;
        let port = server.port();
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        assert!(!server.certificate().is_empty());
        // Keep the channel open so only Stop can end the accept loop.
        let control = server.control.clone();
        assert!(!control.is_closed());
        drop(server);
        tokio::time::timeout(std::time::Duration::from_secs(2), control.closed())
            .await
            .expect("RDP accept loop did not stop");
    }
}
