//! The RFB client: connect, sign in, then a reader task that reads updates, a
//! pixel thread that decodes them into a [`Framebuffer`] (off the async
//! runtime), and a writer task that owns the socket's write half, so reading
//! never waits on writing.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_framebuffer::{Framebuffer, Rect};
use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, Semaphore};
use tokio::task::AbortHandle;
use tokio::time::{timeout, timeout_at, Instant};
use zeroize::Zeroizing;

use crate::apple::{self, NameField};
use crate::auth::{ard_response, vnc_response, ArdChallenge, AuthError, MAX_ARD_KEY_LEN};
use crate::decode::{cursor_len, cursor_rgba, raw_len};
use crate::input::ScrollAccumulator;
use crate::messages as m;
use crate::pixels::{self, Work};
use crate::VncError;

/// Largest message body the client accepts (cut text, a ZRLE rectangle).
// Accommodate incompressible 6K ZRLE bodies; working-set admission still
// charges compressed + inflated + output before allocating pixel data.
pub const MAX_BODY: usize = 128 * 1024 * 1024;
/// Byte budget shared by queued and in-flight pixel decoding work.
pub const MAX_PIXEL_BYTES: usize = crate::pixels::QUEUE_BYTES;
/// Largest desktop width or height the client accepts from a server.
pub const MAX_DIMENSION: u32 = 16384;
/// Largest cursor width or height the client shows. Bigger cursors are read
/// and ignored.
pub const MAX_CURSOR: u32 = 256;
/// Largest server clipboard text in UTF-8 bytes. Longer text (up to
/// [`MAX_BODY`]) is read and ignored.
pub const MAX_CUT_TEXT: usize = 8 * 1024 * 1024;
/// Chunk size for reading and discarding ignored data.
const SKIP_CHUNK: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct ConnectParams {
    pub host: String,
    pub port: u16,
    /// Covers name lookup, TCP connect, and each sign-in step.
    pub timeout: Duration,
    /// Answer a Mac that announces `RFB 003.889` in its own revision, which
    /// carries the pasteboard. Only for type-30 sign-in; other servers and
    /// versions still get 3.8.
    pub apple: bool,
}

impl ConnectParams {
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);

    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            timeout: Self::DEFAULT_TIMEOUT,
            apple: false,
        }
    }
}

/// Any byte stream RFB can run over: TCP, or TCP wrapped in something else.
pub trait VncStream: AsyncRead + AsyncWrite + Unpin + Send + 'static {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> VncStream for T {}

/// A connection that has agreed on the version and heard the server's
/// security types; the caller picks one.
pub struct Handshake {
    stream: Box<dyn VncStream>,
    offered: Vec<u8>,
    step: Duration,
    /// Speaking Apple's 003.889.
    apple: bool,
}

/// How a Mac sends its picture, as Apple's viewer offers it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AppleQuality {
    /// Apple's 8×8 tiles (encoding 1011). They are lossy at first and
    /// refined as the screen settles, and much smaller than ZRLE.
    #[default]
    Adaptive,
    /// ZRLE: lossless, as on any other server.
    Full,
}

/// Signed in and initialised: the server's desktop size and name.
pub struct Authed {
    stream: Box<dyn VncStream>,
    pub width: u16,
    pub height: u16,
    pub name: String,
    apple: Option<AppleFeatures>,
    quality: AppleQuality,
}

/// What a Mac on Apple's revision takes, from its extended ServerInit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AppleFeatures {
    /// It accepts ViewerInfo, SetMode, AutoPasteboard, the fetch and the
    /// pasteboard message: the pasteboard is synced.
    pub clipboard: bool,
    /// It accepts Apple's scroll-wheel event.
    pub scroll: bool,
    /// It accepts AutoFrameBufferUpdate: it can push updates.
    pub pushed: bool,
}

impl AppleFeatures {
    fn from_field(field: &NameField) -> Self {
        let takes = |kind| field.accepts(kind) == Some(true);
        Self {
            clipboard: [
                apple::VIEWER_INFO,
                apple::SET_MODE,
                apple::AUTO_PASTEBOARD,
                apple::FETCH,
                apple::PASTEBOARD,
            ]
            .into_iter()
            .all(takes),
            scroll: takes(apple::SCROLL_WHEEL),
            pushed: takes(apple::AUTO_FRAMEBUFFER_UPDATE),
        }
    }
}

/// Something the reader task saw, besides pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VncEvent {
    /// The desktop has a new size; the framebuffer has a new epoch.
    Resized {
        width: u32,
        height: u32,
    },
    /// A new cursor shape as straight RGBA; empty to hide it.
    Cursor {
        width: u32,
        height: u32,
        hotspot_x: u32,
        hotspot_y: u32,
        rgba: Vec<u8>,
    },
    Bell,
    ClipboardText(String),
    /// The connection ended; no more events follow.
    Lost(VncError),
}

/// Opens TCP, agrees on RFB 3.8 and reads the offered security types.
pub async fn connect(params: &ConnectParams) -> Result<Handshake, VncError> {
    let deadline = Instant::now() + params.timeout;
    let addrs: Vec<SocketAddr> = match timeout_at(
        deadline,
        tokio::net::lookup_host((params.host.as_str(), params.port)),
    )
    .await
    {
        Err(_) => return Err(VncError::Timeout),
        Ok(Err(_)) => return Err(VncError::Dns),
        Ok(Ok(addrs)) => addrs.collect(),
    };
    if addrs.is_empty() {
        return Err(VncError::Dns);
    }
    let mut last = VncError::Unreachable;
    let mut stream = None;
    for addr in addrs {
        match timeout_at(deadline, TcpStream::connect(addr)).await {
            Err(_) => return Err(VncError::Timeout),
            Ok(Err(e)) => last = e.into(),
            Ok(Ok(s)) => {
                stream = Some(s);
                break;
            }
        }
    }
    let stream = stream.ok_or(last)?;
    let _ = stream.set_nodelay(true);
    // An idle session learns the server is gone only by sending: a reset that
    // never arrives (lost, suppressed by macOS RST rate limiting, or a dead
    // network) leaves the reader waiting. Probing after 5 s idle notices within
    // about 11 s; each probe is one empty segment.
    let keepalive = TcpKeepalive::new()
        .with_time(Duration::from_secs(5))
        .with_interval(Duration::from_secs(2))
        .with_retries(3);
    let _ = SockRef::from(&stream).set_tcp_keepalive(&keepalive);
    greet_by(Box::new(stream), deadline, params.timeout, params.apple).await
}

/// Agrees on RFB 3.8 over a stream the caller opened and reads the offered
/// security types. `timeout` bounds the greeting and each later step.
pub async fn connect_stream(
    stream: impl VncStream,
    timeout: Duration,
) -> Result<Handshake, VncError> {
    greet_by(Box::new(stream), Instant::now() + timeout, timeout, false).await
}

async fn greet_by(
    mut stream: Box<dyn VncStream>,
    deadline: Instant,
    step: Duration,
    apple: bool,
) -> Result<Handshake, VncError> {
    let (offered, apple) = match timeout_at(deadline, greet(&mut stream, apple)).await {
        Err(_) => return Err(VncError::Timeout),
        Ok(r) => r?,
    };
    Ok(Handshake {
        stream,
        offered,
        step,
        apple,
    })
}

/// The offered security types, and whether the reply was Apple's 003.889.
async fn greet(
    s: &mut (impl AsyncRead + AsyncWrite + Unpin),
    apple: bool,
) -> Result<(Vec<u8>, bool), VncError> {
    let mut version = [0u8; 12];
    s.read_exact(&mut version).await?;
    let major_minor = std::str::from_utf8(&version[4..11])
        .ok()
        .and_then(|v| v.split_once('.'))
        .and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?)));
    match (&version[..4], major_minor) {
        (b"RFB ", Some((3, minor))) if minor >= 8 => {}
        _ => return Err(VncError::Unsupported("RFB version".into())),
    }
    // Apple's revision only when asked for and announced; 3.8 otherwise.
    let apple = apple && &version == apple::VERSION;
    s.write_all(if apple {
        apple::VERSION
    } else {
        b"RFB 003.008\n"
    })
    .await?;
    let n = s.read_u8().await?;
    if n == 0 {
        return Err(VncError::Protocol(read_reason(s).await?));
    }
    let mut offered = vec![0u8; usize::from(n)];
    s.read_exact(&mut offered).await?;
    Ok((offered, apple))
}

/// A u32-length string (a failure reason, or the desktop name).
async fn read_reason(s: &mut (impl AsyncRead + Unpin)) -> Result<String, VncError> {
    Ok(String::from_utf8_lossy(&read_counted(s).await?).into_owned())
}

/// A u32-length field of at most 4096 bytes.
async fn read_counted(s: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>, VncError> {
    let len = s.read_u32().await? as usize;
    if len > 4096 {
        return Err(VncError::Protocol("reason too long".into()));
    }
    let mut bytes = vec![0u8; len];
    s.read_exact(&mut bytes).await?;
    Ok(bytes)
}

impl Handshake {
    /// The security types the server offered, in its order.
    pub fn offered(&self) -> &[u8] {
        &self.offered
    }

    fn pick(&self, ty: u8) -> Result<(), VncError> {
        if self.offered.contains(&ty) {
            Ok(())
        } else {
            Err(VncError::Unsupported("security type".into()))
        }
    }

    /// Type 1: no password.
    pub async fn auth_none(mut self) -> Result<Authed, VncError> {
        self.pick(m::SEC_NONE)?;
        let s = &mut self.stream;
        within(self.step, s.write_all(&[m::SEC_NONE])).await??;
        self.finish().await
    }

    /// Type 2: VNC password (only its first 8 bytes count).
    pub async fn auth_vnc(mut self, password: &str) -> Result<Authed, VncError> {
        self.pick(m::SEC_VNC)?;
        let s = &mut self.stream;
        within(self.step, async {
            s.write_all(&[m::SEC_VNC]).await?;
            let mut challenge = [0u8; 16];
            s.read_exact(&mut challenge).await?;
            s.write_all(&vnc_response(&challenge, password)).await?;
            Ok::<_, VncError>(())
        })
        .await??;
        self.finish().await
    }

    /// Type 30: Apple Remote Desktop (a Mac user name and password).
    pub async fn auth_ard(mut self, user: &str, password: &str) -> Result<Authed, VncError> {
        self.pick(m::SEC_ARD)?;
        let s = &mut self.stream;
        within(self.step, async {
            s.write_all(&[m::SEC_ARD]).await?;
            let generator = s.read_u16().await?;
            let key_len = usize::from(s.read_u16().await?);
            if key_len == 0 || key_len > MAX_ARD_KEY_LEN {
                return Err(VncError::Protocol("bad key length".into()));
            }
            let mut prime = vec![0u8; key_len];
            let mut server_pub = vec![0u8; key_len];
            s.read_exact(&mut prime).await?;
            s.read_exact(&mut server_pub).await?;
            let ch = ArdChallenge {
                generator,
                key_len,
                prime,
                server_pub,
            };
            let user = user.to_owned();
            let password = Zeroizing::new(password.to_owned());
            let reply = tokio::task::spawn_blocking(move || ard_response(&ch, &user, &password))
                .await
                .map_err(|_| VncError::Lost)?
                .map_err(|e| match e {
                    AuthError::TooLong => VncError::AuthFailed(e.to_string()),
                    AuthError::BadChallenge => VncError::Protocol(e.to_string()),
                })?;
            s.write_all(&reply).await?;
            Ok(())
        })
        .await??;
        self.finish().await
    }

    /// Reads SecurityResult, then ClientInit / ServerInit.
    async fn finish(mut self) -> Result<Authed, VncError> {
        let s = &mut self.stream;
        let apple = self.apple;
        let (w, h, field) = within(self.step, async {
            if s.read_u32().await? != 0 {
                // Apple's revision sends the result word alone.
                let reason = if apple {
                    String::new()
                } else {
                    read_reason(s).await.unwrap_or_default()
                };
                return Err(VncError::AuthFailed(reason));
            }
            // Shared; on Apple's revision, with its extended ServerInit.
            s.write_all(&[if apple { apple::CLIENT_INIT } else { 1 }])
                .await?;
            let (w, h) = (s.read_u16().await?, s.read_u16().await?);
            if u32::from(w) > MAX_DIMENSION
                || u32::from(h) > MAX_DIMENSION
                || !halo_framebuffer::desktop_fits(u32::from(w), u32::from(h))
            {
                return Err(VncError::Protocol("desktop too large".into()));
            }
            let mut pf = [0u8; 16];
            s.read_exact(&mut pf).await?;
            Ok((w, h, read_counted(s).await?))
        })
        .await??;
        let (name, apple) = if apple {
            let field = NameField::parse(&field);
            let features = AppleFeatures::from_field(&field);
            (field.name, Some(features))
        } else {
            (String::from_utf8_lossy(&field).into_owned(), None)
        };
        Ok(Authed {
            stream: self.stream,
            width: w,
            height: h,
            name,
            apple,
            quality: AppleQuality::default(),
        })
    }
}

async fn within<F: std::future::Future>(limit: Duration, f: F) -> Result<F::Output, VncError> {
    timeout(limit, f).await.map_err(|_| VncError::Timeout)
}

/// The pasteboard on Apple's revision, shared by the reader and writer.
#[derive(Debug, Default)]
struct Pasteboard {
    /// The last text sent to the Mac, until the next text fetched from it:
    /// the Mac reports Halo's own paste as a change, and that echo is dropped.
    sent: Option<String>,
    /// The next fetch's id.
    next_fetch: u32,
}

/// What the reader learned about SetDesktopSize support.
#[derive(Debug, Default)]
struct Layout {
    supported: bool,
    screen: Option<(u32, u32)>,
    /// A size asked for before support was known, sent once it is.
    wanted: Option<(u16, u16)>,
}

impl Authed {
    /// The picture quality a Mac is asked for (Adaptive unless set). Ignored
    /// on anything but Apple's revision.
    pub fn with_apple_quality(mut self, quality: AppleQuality) -> Self {
        self.quality = quality;
        self
    }

    /// The signed-in stream, for tools that speak RFB themselves (the
    /// `clipboard_probe` example). Nothing has been sent after ClientInit.
    pub fn into_stream(self) -> Box<dyn VncStream> {
        self.stream
    }

    /// What the Mac takes, when the session speaks Apple's 003.889.
    pub fn apple(&self) -> Option<AppleFeatures> {
        self.apple
    }

    /// Sets the pixel format and encodings, asks for the first full update,
    /// and starts the reader, writer and pixel thread. The pixel thread
    /// resizes `fb` to the server's size first if it differs (a reconnect
    /// keeps the same framebuffer).
    pub fn start(self, fb: Arc<Framebuffer>) -> (VncReader, VncWriter) {
        let (w, h) = (self.width, self.height);
        let size = (u32::from(w), u32::from(h));
        let (pixels, budget) = pixels::spawn(fb.clone());
        if fb.size() != size {
            // The queue is new and empty, so this can't fail for lack of room.
            let _ = pixels.try_send(Work::Resize {
                width: size.0,
                height: size.1,
            });
        }
        let (rd, wr) = tokio::io::split(self.stream);
        let (out_tx, out_rx) = halo_bounded_queue::channel(Vec::<u8>::capacity);
        // Apple switch-on must precede the standard framebuffer setup.
        let mut setup = match self.apple {
            Some(a) if a.clipboard => apple::prelude(),
            _ => Vec::new(),
        };
        setup.extend_from_slice(&m::set_pixel_format(&m::PixelFormat::BGRX));
        let adaptive = self.apple.is_some() && self.quality == AppleQuality::Adaptive;
        let encodings: &[i32] = if adaptive {
            &m::ADAPTIVE_ENCODINGS
        } else {
            &m::CLIENT_ENCODINGS
        };
        setup.extend_from_slice(&m::set_encodings(encodings));
        setup.extend_from_slice(&m::update_request(false, 0, 0, w, h));
        // Like Apple's viewer: arm pushed updates once, ask no more. ZRLE
        // gains as much as 1011 does (about 4 times the updates).
        let pushed = self.apple.is_some_and(|a| a.pushed);
        if pushed {
            setup.extend_from_slice(&apple::auto_framebuffer_update(0, w, h));
        }
        // This fixed-size setup fits the new, empty queue. Failure cancels it.
        let _ = out_tx.send(setup);
        let mut cancel = out_tx.cancellation();
        let writer_out = out_tx.clone();
        let writer = tokio::spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => {},
                result = write_loop(wr, out_rx) => {
                    // Wake the reader even when the server sends nothing more.
                    if result.is_err() {
                        writer_out.cancel();
                    }
                }
            }
        })
        .abort_handle();
        let (ev_tx, ev_rx) = halo_bounded_queue::channel(|event| match event {
            VncEvent::Cursor { rgba, .. } => rgba.capacity(),
            VncEvent::ClipboardText(text) => text.capacity(),
            _ => 0,
        });
        let layout = Arc::new(Mutex::new(Layout::default()));
        let pasteboard = Arc::new(Mutex::new(Pasteboard::default()));
        let cx = ReadCtx {
            rd,
            out: out_tx.clone(),
            pixels,
            budget,
            size,
            events: ev_tx,
            layout: layout.clone(),
            drawing: None,
            apple: self.apple,
            pasteboard: pasteboard.clone(),
            adaptive,
            pushed,
            tiles_seen: false,
            cursors: HashMap::new(),
        };
        let mut cancel = out_tx.cancellation();
        let mut events_cancel = cx.events.cancellation();
        let reader = tokio::spawn(async move { tokio::select! { _ = cancel.cancelled() => {}, _ = events_cancel.cancelled() => {}, _ = read_loop(cx) => {} } }).abort_handle();
        (
            VncReader { events: ev_rx },
            VncWriter {
                out: out_tx,
                layout,
                tasks: [reader, writer],
                apple: self.apple,
                pasteboard,
                scroll: Mutex::new(ScrollAccumulator::default()),
            },
        )
    }
}

async fn write_loop(
    mut wr: WriteHalf<Box<dyn VncStream>>,
    mut rx: halo_bounded_queue::Receiver<Vec<u8>>,
) -> std::io::Result<()> {
    while let Some(bytes) = rx.recv().await {
        wr.write_all(&bytes).await?;
        // Streams such as Proxmox's WebSocket hold a frame until flushed.
        wr.flush().await?;
    }
    wr.shutdown().await
}

/// Receives what the reader task saw. Cancel-safe.
pub struct VncReader {
    events: halo_bounded_queue::Receiver<VncEvent>,
}

impl VncReader {
    pub async fn next(&mut self) -> VncEvent {
        self.events
            .recv()
            .await
            .unwrap_or(VncEvent::Lost(VncError::Lost))
    }
}

/// Sends input and requests. Owns the connection: dropping it disconnects.
pub struct VncWriter {
    out: halo_bounded_queue::Sender<Vec<u8>>,
    layout: Arc<Mutex<Layout>>,
    tasks: [AbortHandle; 2],
    apple: Option<AppleFeatures>,
    pasteboard: Arc<Mutex<Pasteboard>>,
    /// Scroll travel not yet sent as wheel clicks.
    scroll: Mutex<ScrollAccumulator>,
}

impl Drop for VncWriter {
    fn drop(&mut self) {
        self.close();
    }
}

impl VncWriter {
    fn send(&self, bytes: Vec<u8>) {
        let _ = self.out.send(bytes);
    }

    /// A key; on Apple's revision, Alt goes as Meta (the Mac's Option).
    pub fn key(&self, down: bool, keysym: u32) {
        let keysym = match self.apple {
            Some(_) => apple::keysym(keysym),
            None => keysym,
        };
        self.send(m::key_event(down, keysym));
    }

    /// The pointer with RFB's button mask; on Apple's revision, middle and
    /// right are swapped to the Mac's button numbers.
    pub fn pointer(&self, mask: u8, x: u16, y: u16) {
        let mask = match self.apple {
            Some(_) => apple::pointer_mask(mask),
            None => mask,
        };
        self.send(m::pointer_event(mask, x, y));
    }

    /// Scrolls by `dx`, `dy` points (positive: right, down) at `x`, `y` with
    /// `buttons` held: Apple's scroll-wheel event where the Mac takes it,
    /// otherwise wheel clicks, carrying the remainder to the next call.
    pub fn scroll(&self, buttons: u8, x: u16, y: u16, dx: f32, dy: f32) {
        if self.apple.is_some_and(|a| a.scroll) {
            if let Some(msg) = apple::scroll_wheel(dx, dy, x, y) {
                self.send(msg.to_vec());
            }
            return;
        }
        let clicks = lock(&self.scroll).add(dx, dy);
        for wheel in clicks {
            self.pointer(buttons | wheel, x, y);
            self.pointer(buttons, x, y);
        }
    }

    /// Sends clipboard text: on Apple's revision as the Mac's pasteboard
    /// (UTF-8; empty text clears it; over [`MAX_CUT_TEXT`] bytes isn't sent),
    /// otherwise as Latin-1 ClientCutText.
    pub fn cut_text(&self, text: &str) {
        match self.apple {
            Some(a) if a.clipboard => {
                if text.len() > MAX_CUT_TEXT {
                    return;
                }
                let mut message = apple::pasteboard(0, text);
                // Compression and archive overhead can exceed the wire budget.
                // Reject a single oversized paste without poisoning the queue.
                if message.len() > halo_bounded_queue::MAX_BYTES {
                    return;
                }
                message.shrink_to_fit();
                if message.capacity() > halo_bounded_queue::MAX_BYTES {
                    return;
                }
                if self.out.send(message).is_ok() {
                    lock(&self.pasteboard).sent = Some(text.to_owned());
                }
            }
            // A Mac without the pasteboard ignores ClientCutText too.
            Some(_) => {}
            None => self.send(m::client_cut_text(text)),
        }
    }

    /// Asks the server for a new desktop size. Until the server has shown
    /// ExtendedDesktopSize support, the latest size is kept and sent if it
    /// does, and this returns false.
    pub fn set_desktop_size(&self, width: u16, height: u16) -> bool {
        let mut layout = self.layout.lock().unwrap_or_else(|e| e.into_inner());
        if !layout.supported {
            layout.wanted = Some((width, height));
            return false;
        }
        let (id, flags) = layout.screen.unwrap_or((0, 0));
        drop(layout);
        self.send(m::set_desktop_size(width, height, id, flags));
        true
    }

    /// Closes the connection now; later calls do nothing.
    pub fn close(&self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

struct ReadCtx {
    rd: ReadHalf<Box<dyn VncStream>>,
    out: halo_bounded_queue::Sender<Vec<u8>>,
    pixels: mpsc::Sender<Work>,
    /// Bytes of pixel data that may be queued; see [`pixels::QUEUE_BYTES`].
    budget: Arc<Semaphore>,
    /// The desktop size once the queued work is done: rectangles are checked
    /// against it before their pixels are read.
    size: (u32, u32),
    events: halo_bounded_queue::Sender<VncEvent>,
    layout: Arc<Mutex<Layout>>,
    /// The last update, still being drawn: its result, an error ending the session.
    drawing: Option<Drawn>,
    /// Speaking Apple's 003.889, and what the Mac takes.
    apple: Option<AppleFeatures>,
    pasteboard: Arc<Mutex<Pasteboard>>,
    /// The Mac was asked for Adaptive tiles.
    adaptive: bool,
    /// Updates are pushed: no requests go out.
    pushed: bool,
    /// An Adaptive rectangle has arrived. Lossless pixels after that would
    /// leave the decoder's copy of the desktop behind Halo's, so they end
    /// the session.
    tiles_seen: bool,
    /// Apple's cursor shapes by cache id, as Cursor events to send again.
    cursors: HashMap<u32, VncEvent>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

type Drawn = oneshot::Receiver<Result<(), VncError>>;

async fn read_loop(mut cx: ReadCtx) {
    let err = loop {
        // While an update is drawn, its failure ends the session even if the
        // server sends nothing more. Reading one byte is safe to abandon.
        let ty = match cx.drawing.take() {
            Some(mut drawing) => tokio::select! {
                ty = cx.rd.read_u8() => {
                    cx.drawing = Some(drawing);
                    ty
                }
                drawn = &mut drawing => match drawn {
                    Ok(Ok(())) => continue,
                    Ok(Err(e)) => break e,
                    Err(_) => break pixels::stopped(),
                },
            },
            None => cx.rd.read_u8().await,
        };
        let ty = match ty {
            Ok(ty) => ty,
            Err(e) => break e.into(),
        };
        match read_message(&mut cx, ty).await {
            Ok(true) => {
                // The early request covered the old size: ask for the whole
                // new desktop.
                let (w, h) = cx.size;
                let _ = cx
                    .out
                    .send(m::update_request(false, 0, 0, w as u16, h as u16));
                if cx.pushed {
                    let _ = cx
                        .out
                        .send(apple::auto_framebuffer_update(0, w as u16, h as u16).to_vec());
                }
            }
            Ok(false) => {}
            Err(e) => break e,
        }
    };
    let _ = cx.events.send(VncEvent::Lost(err));
}

/// Reads one server message, returning whether the desktop changed size.
async fn read_message(cx: &mut ReadCtx, ty: u8) -> Result<bool, VncError> {
    let rd = &mut cx.rd;
    match ty {
        m::S_UPDATE => {
            rd.read_u8().await?;
            let n = rd.read_u16().await?;
            // Ask for the next update now, before reading this one's pixels:
            // the server encodes it while this one crosses the network. A Mac
            // measured ~20% more updates a second this way than asking after
            // the update (`screen_probe`). A server answers one request at a
            // time, so this keeps one outstanding, as before. Pushed updates
            // need no request.
            if !cx.pushed {
                let (w, h) = cx.size;
                let _ = cx
                    .out
                    .send(m::update_request(true, 0, 0, w as u16, h as u16));
            }
            let mut resized = None;
            for _ in 0..n {
                if let Some(size) = read_rect(cx).await? {
                    resized = Some(size);
                }
            }
            let (reply, done) = oneshot::channel();
            queue(&cx.pixels, Work::Flush(reply)).await?;
            // At most one update drawing behind the network.
            if let Some(earlier) = cx.drawing.take() {
                drawn(earlier).await?;
            }
            if let Some((width, height)) = resized {
                // A new size is drawn (and its buffer allocated) before the
                // next request goes out and before the UI hears of it.
                drawn(done).await?;
                let _ = cx.events.send(VncEvent::Resized { width, height });
            } else {
                cx.drawing = Some(done);
            }
            Ok(resized.is_some())
        }
        m::S_COLOUR_MAP => {
            // Ignored: the client always asks for true colour.
            let mut head = [0u8; 5];
            rd.read_exact(&mut head).await?;
            let n = usize::from(u16::from_be_bytes([head[3], head[4]]));
            let mut skip = vec![0u8; n * 6];
            rd.read_exact(&mut skip).await?;
            Ok(false)
        }
        m::S_BELL => {
            let _ = cx.events.send(VncEvent::Bell);
            Ok(false)
        }
        m::S_CUT_TEXT => {
            let mut pad = [0u8; 3];
            rd.read_exact(&mut pad).await?;
            let len = read_body_len(rd).await?;
            if len > MAX_CUT_TEXT {
                skip(rd, len as u64).await?;
                return Ok(false);
            }
            let mut text = vec![0u8; len];
            rd.read_exact(&mut text).await?;
            let limit = MAX_CUT_TEXT.min(halo_bounded_queue::MAX_BYTES);
            if let Some(text) = m::from_latin1_limited(&text, limit) {
                let _ = cx.events.send(VncEvent::ClipboardText(text));
            }
            Ok(false)
        }
        apple::MISC_STATUS if cx.apple.is_some() => {
            rd.read_u8().await?;
            let len = usize::from(rd.read_u16().await?);
            let body = read_body(rd, len).await?;
            let command = body.get(2..4).map(|c| u16::from_be_bytes([c[0], c[1]]));
            let clipboard = cx.apple.is_some_and(|a| a.clipboard);
            if clipboard && command == Some(apple::PASTEBOARD_CHANGED) {
                let id = {
                    let mut p = lock(&cx.pasteboard);
                    p.next_fetch = p.next_fetch.wrapping_add(1);
                    p.next_fetch
                };
                cx.out
                    .send(apple::fetch(id).to_vec())
                    .map_err(|_| VncError::Lost)?;
            }
            Ok(false)
        }
        apple::PASTEBOARD if cx.apple.is_some() => {
            read_pasteboard(cx).await?;
            Ok(false)
        }
        other => Err(VncError::Protocol(format!("message type {other}"))),
    }
}

/// Reads the Mac's pasteboard (`0x1f`) and passes on its text. Too large
/// is skipped and unreadable is dropped: either way the session goes on.
async fn read_pasteboard(cx: &mut ReadCtx) -> Result<(), VncError> {
    let rd = &mut cx.rd;
    let mut head = [0u8; apple::PASTEBOARD_HEADER - 1];
    rd.read_exact(&mut head).await?;
    let size = u32::from_be_bytes([head[7], head[8], head[9], head[10]]);
    let clen = u32::from_be_bytes([head[11], head[12], head[13], head[14]]);
    // One archive is decoded at a time. Bound compressed bytes, inflated
    // bytes (including the overflow sentinel), and the extracted text together.
    // The blocking job may finish after cancellation, but no next job is staged.
    if !apple::clipboard_work_fits(clen as usize, size as usize) {
        return skip(rd, u64::from(clen)).await;
    }
    let compressed = read_body(rd, clen as usize).await?;
    // Inflating can take a while: off the async runtime.
    let text = tokio::task::spawn_blocking(move || {
        let archive = apple::inflate(&compressed, size as usize).ok()?;
        apple::first_text_in_limited(&archive, MAX_CUT_TEXT)
    })
    .await
    .ok()
    .flatten();
    // The echo of Halo's own paste is dropped; anything else is new.
    let sent = lock(&cx.pasteboard).sent.take();
    match text {
        Some(text) if sent.as_ref() != Some(&text) => {
            cx.events
                .send(VncEvent::ClipboardText(text))
                .map_err(|_| VncError::Lost)?;
        }
        _ => {}
    }
    Ok(())
}

async fn drawn(done: Drawn) -> Result<(), VncError> {
    done.await.map_err(|_| pixels::stopped())?
}

/// Reads a body's u32 length, refusing anything over [`MAX_BODY`].
async fn read_body_len(rd: &mut ReadHalf<Box<dyn VncStream>>) -> Result<usize, VncError> {
    let len = rd.read_u32().await? as usize;
    if len > MAX_BODY {
        return Err(VncError::Protocol("message too large".into()));
    }
    Ok(len)
}

async fn read_body(rd: &mut ReadHalf<Box<dyn VncStream>>, len: usize) -> Result<Vec<u8>, VncError> {
    let mut body = vec![0u8; len];
    rd.read_exact(&mut body).await?;
    Ok(body)
}

/// Reads and drops `n` bytes in bounded chunks, never allocating `n`.
async fn skip(rd: &mut ReadHalf<Box<dyn VncStream>>, mut n: u64) -> Result<(), VncError> {
    let mut buf = vec![0u8; SKIP_CHUNK];
    while n > 0 {
        let take = n.min(SKIP_CHUNK as u64) as usize;
        rd.read_exact(&mut buf[..take]).await?;
        n -= take as u64;
    }
    Ok(())
}

async fn queue(pixels: &mpsc::Sender<Work>, work: Work) -> Result<(), VncError> {
    pixels.send(work).await.map_err(|_| pixels::stopped())
}

/// Reads one rectangle and queues it for the pixel thread. The new desktop
/// size if it changed the size.
async fn read_rect(cx: &mut ReadCtx) -> Result<Option<(u32, u32)>, VncError> {
    let rd = &mut cx.rd;
    let (x, y) = (
        u32::from(rd.read_u16().await?),
        u32::from(rd.read_u16().await?),
    );
    let (w, h) = (
        u32::from(rd.read_u16().await?),
        u32::from(rd.read_u16().await?),
    );
    let encoding = rd.read_i32().await?;
    let rect = Rect::new(x, y, w, h);
    let (fw, fh) = cx.size;
    let inside = || {
        if x + w <= fw && y + h <= fh {
            Ok(())
        } else {
            Err(VncError::Protocol("rectangle outside the desktop".into()))
        }
    };
    match encoding {
        m::ENC_RAW | m::ENC_COPYRECT | m::ENC_ZRLE if cx.tiles_seen => {
            return Err(VncError::Protocol(format!(
                "encoding {encoding} after Apple's Adaptive tiles"
            )));
        }
        m::ENC_RAW => {
            inside()?;
            let len = raw_len(w as usize, h as usize);
            // Take the budget before allocating the buffer.
            let permit = pixels::acquire(&cx.budget, len).await?;
            let mut pixels = vec![0u8; len];
            rd.read_exact(&mut pixels).await?;
            let work = Work::Raw {
                rect,
                pixels,
                _permit: permit,
            };
            queue(&cx.pixels, work).await?;
        }
        m::ENC_COPYRECT => {
            inside()?;
            let (sx, sy) = (
                u32::from(rd.read_u16().await?),
                u32::from(rd.read_u16().await?),
            );
            if sx + w > fw || sy + h > fh {
                return Err(VncError::Protocol("copy source outside the desktop".into()));
            }
            let work = Work::Copy {
                src_x: sx,
                src_y: sy,
                rect,
            };
            queue(&cx.pixels, work).await?;
        }
        m::ENC_ZRLE => {
            inside()?;
            let len = read_body_len(rd).await?;
            let cost = crate::decode::ZrleDecoder::working_bytes(w as usize, h as usize, len)?;
            let permit = pixels::acquire(&cx.budget, cost).await?;
            let body = read_body(rd, len).await?;
            let work = Work::Zrle {
                rect,
                body,
                _permit: permit,
            };
            queue(&cx.pixels, work).await?;
        }
        m::ENC_APPLE_ADAPTIVE if cx.adaptive => {
            inside()?;
            let len = read_body_len(rd).await?;
            // The body, and the BGRX copy of what it drew.
            let cost = len
                .checked_add(raw_len(w as usize, h as usize))
                .ok_or_else(|| VncError::Protocol("pixel working set too large".into()))?;
            let permit = pixels::acquire(&cx.budget, cost).await?;
            let body = read_body(rd, len).await?;
            cx.tiles_seen = true;
            let work = Work::Adaptive {
                rect,
                body,
                _permit: permit,
            };
            queue(&cx.pixels, work).await?;
        }
        m::ENC_APPLE_CURSOR if cx.adaptive => {
            let id = rd.read_u32().await?;
            let len = rd.read_u32().await?;
            if len == 0 {
                // A shape stored earlier. An unknown id leaves the pointer
                // as it is, which is closer to the truth than hiding it.
                if let Some(event) = cx.cursors.get(&id) {
                    let _ = cx.events.send(event.clone());
                }
                return Ok(None);
            }
            if w == 0 || h == 0 || w > MAX_CURSOR || h > MAX_CURSOR || len as usize > MAX_CUT_TEXT {
                skip(rd, u64::from(len)).await?;
                // The id now names a shape we don't have: forget the old one.
                cx.cursors.remove(&id);
                return Ok(None);
            }
            let deflated = read_body(rd, len as usize).await?;
            // A shape that doesn't inflate is dropped, and so is what the id held.
            let decoded = apple::cursor_rgba(w as usize, h as usize, &deflated);
            if decoded.is_err() {
                cx.cursors.remove(&id);
            }
            if let Ok(rgba) = decoded {
                let event = VncEvent::Cursor {
                    width: w,
                    height: h,
                    hotspot_x: x,
                    hotspot_y: y,
                    rgba,
                };
                // A Mac reuses a handful of ids; bound the map all the same.
                if cx.cursors.len() >= 64 {
                    cx.cursors.clear();
                }
                cx.cursors.insert(id, event.clone());
                let _ = cx.events.send(event);
            }
        }
        m::ENC_APPLE_LAYOUT if cx.adaptive => {
            let len = rd.read_u16().await?;
            skip(rd, u64::from(len)).await?;
            if cx.pushed {
                let (w, h) = cx.size;
                let _ = cx
                    .out
                    .send(apple::auto_framebuffer_update(0, w as u16, h as u16).to_vec());
            }
        }
        m::ENC_CURSOR => {
            if w > MAX_CURSOR || h > MAX_CURSOR {
                // Too big to show: drop its pixels and mask, keep the session.
                // w, h <= 65535, so this can't overflow a u64.
                let (w, h) = (u64::from(w), u64::from(h));
                skip(rd, w * h * 4 + w.div_ceil(8) * h).await?;
                return Ok(None);
            }
            let mut data = vec![0u8; cursor_len(w as usize, h as usize)];
            rd.read_exact(&mut data).await?;
            let (pixels, mask) = data.split_at(w as usize * h as usize * 4);
            let rgba = cursor_rgba(w as usize, h as usize, pixels, mask)?;
            let _ = cx.events.send(VncEvent::Cursor {
                width: w,
                height: h,
                hotspot_x: x,
                hotspot_y: y,
                rgba,
            });
        }
        m::ENC_DESKTOP_SIZE => return resize(cx, w, h).await,
        m::ENC_EXTENDED_DESKTOP_SIZE => {
            // x is the reason, y the status; then the screen layout.
            let screens = rd.read_u8().await?;
            let mut pad = [0u8; 3];
            rd.read_exact(&mut pad).await?;
            let mut layout = vec![0u8; usize::from(screens) * 16];
            rd.read_exact(&mut layout).await?;
            {
                let mut l = cx.layout.lock().unwrap_or_else(|e| e.into_inner());
                l.supported = true;
                if let Some(s) = layout.first_chunk::<16>() {
                    let id = u32::from_be_bytes([s[0], s[1], s[2], s[3]]);
                    let flags = u32::from_be_bytes([s[12], s[13], s[14], s[15]]);
                    l.screen = Some((id, flags));
                }
                if let Some((w, h)) = l.wanted.take() {
                    let (id, flags) = l.screen.unwrap_or((0, 0));
                    let _ = cx.out.send(m::set_desktop_size(w, h, id, flags));
                }
            }
            if y == 0 {
                return resize(cx, w, h).await;
            }
        }
        other => return Err(VncError::Protocol(format!("encoding {other}"))),
    }
    Ok(None)
}

async fn resize(cx: &mut ReadCtx, w: u32, h: u32) -> Result<Option<(u32, u32)>, VncError> {
    if w > MAX_DIMENSION || h > MAX_DIMENSION || !halo_framebuffer::desktop_fits(w, h) {
        return Err(VncError::Protocol("desktop too large".into()));
    }
    if cx.size == (w, h) {
        // A Mac sends its size at the start, unchanged, and that clears
        // pushed updates' arming as a new size does: arm them again.
        if cx.pushed {
            let _ = cx
                .out
                .send(m::update_request(false, 0, 0, w as u16, h as u16));
            let _ = cx
                .out
                .send(apple::auto_framebuffer_update(0, w as u16, h as u16).to_vec());
        }
        return Ok(None);
    }
    cx.size = (w, h);
    let work = Work::Resize {
        width: w,
        height: h,
    };
    queue(&cx.pixels, work).await?;
    Ok(Some((w, h)))
}
