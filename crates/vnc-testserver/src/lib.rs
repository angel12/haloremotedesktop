//! A scriptable RFB server for tests. TEST-ONLY: fixed passwords, a generated
//! test pattern, and nothing from the real screen.
#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use halo_proto_vnc::apple;
use halo_proto_vnc::auth::{ard_server_open, vnc_response, ArdChallenge};
use halo_proto_vnc::decode::ZrleEncoder;
use halo_proto_vnc::messages::{self as m, PixelFormat};
use num_bigint::{BigUint, RandBigInt};
use rand::RngCore;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

#[derive(Debug, Clone)]
pub struct TestVncConfig {
    /// Announce Apple's `RFB 003.889` instead of `RFB 003.008`. A client may
    /// answer either; one answering 003.889 gets Apple's revision.
    pub apple_version: bool,
    /// On Apple's revision, the client messages the extended ServerInit says
    /// are accepted.
    pub apple_accepts: Vec<u8>,
    /// Offered security types, in order.
    pub security: Vec<u8>,
    pub ard_user: String,
    pub ard_password: String,
    pub vnc_password: String,
    /// Bytes in the type-30 prime (macOS uses 512; tests use less for speed).
    pub ard_key_len: usize,
    pub width: u16,
    pub height: u16,
    pub extended_desktop_size: bool,
    pub name: String,
    /// A picture to show instead of the test pattern, as BGRX rows of `width` × `height`
    /// (screenshots show a made-up desktop). A size change still draws the pattern.
    pub picture: Option<Vec<u8>>,
}

impl Default for TestVncConfig {
    fn default() -> Self {
        Self {
            apple_version: false,
            apple_accepts: TestVncConfig::APPLE_ACCEPTS.to_vec(),
            security: vec![m::SEC_ARD, m::SEC_VNC],
            ard_user: "halo".into(),
            ard_password: "halo-test".into(),
            vnc_password: "halotest".into(),
            ard_key_len: 128,
            width: 320,
            height: 200,
            extended_desktop_size: true,
            name: "Halo test".into(),
            picture: None,
        }
    }
}

impl TestVncConfig {
    /// What a Mac on macOS 26 accepts, of the messages Halo uses.
    pub const APPLE_ACCEPTS: [u8; 11] = [
        m::C_SET_PIXEL_FORMAT,
        m::C_SET_ENCODINGS,
        m::C_UPDATE_REQUEST,
        m::C_KEY,
        m::C_POINTER,
        apple::SET_MODE,
        apple::FETCH,
        apple::AUTO_PASTEBOARD,
        apple::SCROLL_WHEEL,
        apple::PASTEBOARD,
        apple::VIEWER_INFO,
    ];
}

/// What clients sent, for assertions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VncLog {
    pub connections: u32,
    /// Each client's version reply, such as `RFB 003.008`.
    pub versions: Vec<String>,
    pub chosen_security: Vec<u8>,
    /// Every client message type, in the order received.
    pub received: Vec<u8>,
    pub signed_in: u32,
    pub pixel_format: Option<PixelFormat>,
    pub encodings: Vec<i32>,
    pub keys: Vec<(bool, u32)>,
    pub pointer: Vec<(u8, u16, u16)>,
    pub cut_text: Vec<String>,
    pub size_requests: Vec<(u16, u16)>,
    pub updates_sent: u32,
    /// Pasteboard fetches (Apple's revision).
    pub fetches: u32,
    /// Apple's scroll-wheel events: the horizontal and vertical point deltas
    /// (left and up positive) and the pointer's position.
    pub scrolls: Vec<(i32, i32, u16, u16)>,
}

impl VncLog {
    /// What `test-vncd` reports on its log port for UI tests: one line per
    /// key event (`key <1 down|0 up> <keysym in hex>`), per pointer event
    /// (`ptr <button mask> <x> <y>`) and per clipboard text (`cut <text>`,
    /// with line breaks shown as `\n`).
    pub fn report(&self) -> String {
        let mut out = String::new();
        for (down, sym) in &self.keys {
            out.push_str(&format!("key {} {sym:x}\n", u8::from(*down)));
        }
        for (mask, x, y) in &self.pointer {
            out.push_str(&format!("ptr {mask} {x} {y}\n"));
        }
        for text in &self.cut_text {
            out.push_str(&format!("cut {}\n", text.replace('\n', "\\n")));
        }
        out
    }
}

/// The test pattern: B = x, G = y, R = x ^ y (low bytes), as BGRX.
pub fn pattern(w: u16, h: u16) -> Vec<u8> {
    let mut px = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
    for y in 0..h {
        for x in 0..w {
            px.extend_from_slice(&[x as u8, y as u8, (x ^ y) as u8, 0]);
        }
    }
    px
}

struct Frame {
    w: u16,
    h: u16,
    pixels: Vec<u8>,
}

enum Push {
    Request(bool),
    Changed,
    /// New text on the server's clipboard: from the test, or (on Apple's
    /// revision) pasted by the client, which the Mac reports back too.
    Clipboard(String),
    /// A pasteboard fetch, with its id.
    Fetched(u32),
    /// ExtendedDesktopSize reply to a SetDesktopSize: reason 1, `status`.
    Resized(u32),
    /// A CopyRect: source x, y and the destination rectangle.
    Copied([u16; 6]),
}

struct State {
    config: TestVncConfig,
    frame: Mutex<Frame>,
    accepting: AtomicBool,
    sessions: Mutex<Vec<(AbortHandle, mpsc::UnboundedSender<Push>)>>,
    log: Mutex<VncLog>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl State {
    fn notify_all(&self, make: impl Fn() -> Push) {
        lock(&self.sessions).retain(|(_, tx)| tx.send(make()).is_ok());
    }
}

pub struct TestVncServer {
    port: u16,
    state: Arc<State>,
    accept_loop: AbortHandle,
}

impl Drop for TestVncServer {
    fn drop(&mut self) {
        self.accept_loop.abort();
        self.drop_connections();
    }
}

impl TestVncServer {
    pub async fn start(config: TestVncConfig) -> TestVncServer {
        Self::start_on("127.0.0.1:0", config)
            .await
            .expect("bind a local port")
    }

    pub async fn start_on(addr: &str, mut config: TestVncConfig) -> std::io::Result<TestVncServer> {
        let listener = TcpListener::bind(addr).await?;
        let port = listener.local_addr()?.port();
        let frame = Frame {
            w: config.width,
            h: config.height,
            pixels: match config.picture.take() {
                Some(p)
                    if p.len() == usize::from(config.width) * usize::from(config.height) * 4 =>
                {
                    p
                }
                _ => pattern(config.width, config.height),
            },
        };
        let state = Arc::new(State {
            config,
            frame: Mutex::new(frame),
            accepting: AtomicBool::new(true),
            sessions: Mutex::new(Vec::new()),
            log: Mutex::new(VncLog::default()),
        });
        let accept_state = state.clone();
        let accept_loop = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                if !accept_state.accepting.load(Ordering::SeqCst) {
                    drop(stream);
                    continue;
                }
                lock(&accept_state.log).connections += 1;
                let (tx, rx) = mpsc::unbounded_channel();
                let state = accept_state.clone();
                let sender = tx.clone();
                // Register before the task can prune its own closed channel.
                let mut sessions = lock(&accept_state.sessions);
                let session = tokio::spawn(async move {
                    serve(&state, stream, tx, rx).await;
                    lock(&state.sessions).retain(|(_, tx)| !tx.is_closed());
                });
                sessions.push((session.abort_handle(), sender));
            }
        })
        .abort_handle();
        Ok(TestVncServer {
            port,
            state,
            accept_loop,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn log(&self) -> VncLog {
        lock(&self.state.log).clone()
    }

    /// The current frame as BGRX (alpha bytes are 0).
    pub fn frame(&self) -> (u16, u16, Vec<u8>) {
        let f = lock(&self.state.frame);
        (f.w, f.h, f.pixels.clone())
    }

    /// Paints a rectangle and tells every client the screen changed.
    pub fn fill(&self, x: u16, y: u16, w: u16, h: u16, bgr: [u8; 3]) {
        {
            let mut f = lock(&self.state.frame);
            let fw = usize::from(f.w);
            for row in y..(y + h).min(f.h) {
                for col in x..(x + w).min(f.w) {
                    let i = (usize::from(row) * fw + usize::from(col)) * 4;
                    f.pixels[i..i + 3].copy_from_slice(&bgr);
                }
            }
        }
        self.state.notify_all(|| Push::Changed);
    }

    /// Copies a rectangle within the frame and uses CopyRect for clients that support it.
    pub fn copy(&self, src_x: u16, src_y: u16, x: u16, y: u16, w: u16, h: u16) {
        {
            let mut f = lock(&self.state.frame);
            let fw = usize::from(f.w);
            let src = f.pixels.clone();
            for row in 0..usize::from(h) {
                let s = ((usize::from(src_y) + row) * fw + usize::from(src_x)) * 4;
                let d = ((usize::from(y) + row) * fw + usize::from(x)) * 4;
                let n = usize::from(w) * 4;
                f.pixels[d..d + n].copy_from_slice(&src[s..s + n]);
            }
        }
        self.state
            .notify_all(|| Push::Copied([src_x, src_y, x, y, w, h]));
    }

    pub fn send_clipboard(&self, text: &str) {
        let text = text.to_owned();
        self.state.notify_all(|| Push::Clipboard(text.clone()));
    }

    pub fn set_accepting(&self, accepting: bool) {
        self.state.accepting.store(accepting, Ordering::SeqCst);
    }

    /// Cuts every live connection: clients see their TCP stream end.
    pub fn drop_connections(&self) {
        for (session, _) in lock(&self.state.sessions).drain(..) {
            session.abort();
        }
    }
}

async fn serve(
    state: &State,
    stream: TcpStream,
    tx: mpsc::UnboundedSender<Push>,
    rx: mpsc::UnboundedReceiver<Push>,
) {
    let (mut rd, mut wr) = stream.into_split();
    let Ok(apple) = handshake(state, &mut rd, &mut wr).await else {
        return;
    };
    let encodings = Mutex::new(Vec::new());
    let watching = AtomicBool::new(false);
    tokio::select! {
        _ = reader(state, &mut rd, &tx, &encodings, &watching) => {}
        _ = writer(state, wr, rx, &encodings, apple.then_some(&watching)) => {}
    }
}

/// Runs the handshake; true when the client answered Apple's revision.
async fn handshake(
    state: &State,
    rd: &mut OwnedReadHalf,
    wr: &mut OwnedWriteHalf,
) -> std::io::Result<bool> {
    let config = &state.config;
    let version: &[u8] = if config.apple_version {
        b"RFB 003.889\n"
    } else {
        b"RFB 003.008\n"
    };
    wr.write_all(version).await?;
    let mut client_version = [0u8; 12];
    rd.read_exact(&mut client_version).await?;
    let apple = match &client_version {
        b"RFB 003.008\n" => false,
        v if config.apple_version && v == apple::VERSION => true,
        _ => return Err(std::io::ErrorKind::InvalidData.into()),
    };
    lock(&state.log)
        .versions
        .push(String::from_utf8_lossy(&client_version[..11]).into_owned());
    let mut offer = vec![config.security.len() as u8];
    offer.extend_from_slice(&config.security);
    wr.write_all(&offer).await?;
    let chosen = rd.read_u8().await?;
    lock(&state.log).chosen_security.push(chosen);
    let ok = match chosen {
        m::SEC_NONE if config.security.contains(&m::SEC_NONE) => true,
        m::SEC_VNC if config.security.contains(&m::SEC_VNC) => {
            let mut challenge = [0u8; 16];
            rand::rngs::OsRng.fill_bytes(&mut challenge);
            wr.write_all(&challenge).await?;
            let mut reply = [0u8; 16];
            rd.read_exact(&mut reply).await?;
            reply == vnc_response(&challenge, &config.vnc_password)
        }
        m::SEC_ARD if config.security.contains(&m::SEC_ARD) => {
            let len = config.ard_key_len;
            let prime = vec![0xffu8; len];
            let p = BigUint::from_bytes_be(&prime);
            let (b, server_pub) = ard_server_keys(&p);
            let mut padded = vec![0u8; len - server_pub.len()];
            padded.extend_from_slice(&server_pub);
            let mut msg = 2u16.to_be_bytes().to_vec();
            msg.extend_from_slice(&(len as u16).to_be_bytes());
            msg.extend_from_slice(&prime);
            msg.extend_from_slice(&padded);
            wr.write_all(&msg).await?;
            let mut reply = vec![0u8; 128 + len];
            rd.read_exact(&mut reply).await?;
            let ch = ArdChallenge {
                generator: 2,
                key_len: len,
                prime,
                server_pub: padded,
            };
            ard_server_open(&ch, &b, &reply)
                .is_ok_and(|(u, p)| u == config.ard_user && p == config.ard_password)
        }
        _ => return Err(std::io::ErrorKind::InvalidData.into()),
    };
    if !ok {
        let mut msg = 1u32.to_be_bytes().to_vec();
        // Apple's revision sends the result word alone.
        if !apple {
            let reason = b"Authentication failed";
            msg.extend_from_slice(&(reason.len() as u32).to_be_bytes());
            msg.extend_from_slice(reason);
        }
        wr.write_all(&msg).await?;
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    wr.write_all(&0u32.to_be_bytes()).await?;
    lock(&state.log).signed_in += 1;
    let client_init = rd.read_u8().await?;
    let (w, h) = {
        let f = lock(&state.frame);
        (f.w, f.h)
    };
    if apple && client_init & 0x80 != 0 {
        // The extended ServerInit: flags (may control), the accepted
        // messages, then the name.
        let field = apple::name_field(0x02, &config.apple_accepts, &config.name);
        let mut init = w.to_be_bytes().to_vec();
        init.extend_from_slice(&h.to_be_bytes());
        init.extend_from_slice(&PixelFormat::BGRX.to_bytes());
        init.extend_from_slice(&(field.len() as u32).to_be_bytes());
        init.extend_from_slice(&field);
        wr.write_all(&init).await?;
    } else {
        wr.write_all(&m::server_init(w, h, &PixelFormat::BGRX, &config.name))
            .await?;
    }
    Ok(apple)
}

async fn reader(
    state: &State,
    rd: &mut OwnedReadHalf,
    tx: &mpsc::UnboundedSender<Push>,
    encodings: &Mutex<Vec<i32>>,
    watching: &AtomicBool,
) -> std::io::Result<()> {
    loop {
        let ty = rd.read_u8().await?;
        lock(&state.log).received.push(ty);
        match ty {
            m::C_SET_PIXEL_FORMAT => {
                let mut b = [0u8; 19];
                rd.read_exact(&mut b).await?;
                let pf: [u8; 16] = b[3..].try_into().expect("16 bytes");
                lock(&state.log).pixel_format = Some(PixelFormat::from_bytes(&pf));
            }
            m::C_SET_ENCODINGS => {
                rd.read_u8().await?;
                let n = rd.read_u16().await?;
                let mut list = Vec::new();
                for _ in 0..n {
                    list.push(rd.read_i32().await?);
                }
                lock(&state.log).encodings = list.clone();
                *lock(encodings) = list;
            }
            m::C_UPDATE_REQUEST => {
                let incremental = rd.read_u8().await? != 0;
                let mut b = [0u8; 8];
                rd.read_exact(&mut b).await?;
                let _ = tx.send(Push::Request(incremental));
            }
            m::C_KEY => {
                let down = rd.read_u8().await? != 0;
                rd.read_u16().await?;
                let sym = rd.read_u32().await?;
                lock(&state.log).keys.push((down, sym));
            }
            m::C_POINTER => {
                let mask = rd.read_u8().await?;
                let (x, y) = (rd.read_u16().await?, rd.read_u16().await?);
                lock(&state.log).pointer.push((mask, x, y));
            }
            m::C_CUT_TEXT => {
                let mut pad = [0u8; 3];
                rd.read_exact(&mut pad).await?;
                let len = rd.read_u32().await? as usize;
                let mut text = vec![0u8; len];
                rd.read_exact(&mut text).await?;
                lock(&state.log).cut_text.push(m::from_latin1(&text));
            }
            m::C_SET_DESKTOP_SIZE => {
                rd.read_u8().await?;
                let (w, h) = (rd.read_u16().await?, rd.read_u16().await?);
                let screens = rd.read_u8().await?;
                rd.read_u8().await?;
                let mut s = vec![0u8; usize::from(screens) * 16];
                rd.read_exact(&mut s).await?;
                lock(&state.log).size_requests.push((w, h));
                let ok = state.config.extended_desktop_size
                    && (1..=8192).contains(&w)
                    && (1..=8192).contains(&h);
                if ok {
                    let mut f = lock(&state.frame);
                    *f = Frame {
                        w,
                        h,
                        pixels: pattern(w, h),
                    };
                }
                let _ = tx.send(Push::Resized(if ok { 0 } else { 1 }));
            }
            apple::VIEWER_INFO => {
                let mut b = [0u8; 65];
                rd.read_exact(&mut b).await?;
            }
            apple::SET_MODE => {
                let mut b = [0u8; 3];
                rd.read_exact(&mut b).await?;
            }
            apple::AUTO_PASTEBOARD => {
                let mut b = [0u8; 7];
                rd.read_exact(&mut b).await?;
                watching.store(b[2] == 1, Ordering::SeqCst);
            }
            apple::SCROLL_WHEEL => {
                let mut b = [0u8; 57];
                rd.read_exact(&mut b).await?;
                // b is the message after its type byte.
                let i32_at =
                    |at: usize| i32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
                let u16_at = |at: usize| u16::from_be_bytes([b[at], b[at + 1]]);
                lock(&state.log)
                    .scrolls
                    .push((i32_at(25), i32_at(29), u16_at(53), u16_at(55)));
            }
            apple::FETCH => {
                let mut b = [0u8; 7];
                rd.read_exact(&mut b).await?;
                let id = u32::from_be_bytes([b[3], b[4], b[5], b[6]]);
                let _ = tx.send(Push::Fetched(id));
                // Counted once queued, so a test that waits for it runs after.
                lock(&state.log).fetches += 1;
            }
            apple::PASTEBOARD => {
                let mut head = [0u8; apple::PASTEBOARD_HEADER - 1];
                rd.read_exact(&mut head).await?;
                let size = u32::from_be_bytes([head[7], head[8], head[9], head[10]]);
                let clen = u32::from_be_bytes([head[11], head[12], head[13], head[14]]);
                if size > apple::MAX_ARCHIVE || clen > apple::MAX_ARCHIVE {
                    return Err(std::io::ErrorKind::InvalidData.into());
                }
                let mut compressed = vec![0u8; clen as usize];
                rd.read_exact(&mut compressed).await?;
                let text = apple::inflate(&compressed, size as usize)
                    .and_then(|a| apple::parse_archive(&a))
                    .map(|items| apple::first_text(&items).unwrap_or_default())
                    .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidData))?;
                lock(&state.log).cut_text.push(text.clone());
                // Like a Mac, report the change, the client's own paste included.
                let _ = tx.send(Push::Clipboard(text));
            }
            _ => return Err(std::io::ErrorKind::InvalidData.into()),
        }
    }
}

async fn writer(
    state: &State,
    mut wr: OwnedWriteHalf,
    mut rx: mpsc::UnboundedReceiver<Push>,
    encodings: &Mutex<Vec<i32>>,
    // On Apple's revision: whether the client started AutoPasteboard.
    watching: Option<&AtomicBool>,
) -> std::io::Result<()> {
    let mut zrle = ZrleEncoder::default();
    let mut pasteboard = String::new();
    let mut pending: Option<bool> = None;
    let mut dirty = false;
    let mut first = true;
    let mut ext_status: Option<u32> = None;
    let mut copies: Vec<[u16; 6]> = Vec::new();
    while let Some(push) = rx.recv().await {
        match push {
            Push::Request(incremental) => pending = Some(incremental),
            Push::Changed => dirty = true,
            Push::Resized(status) => ext_status = Some(status),
            Push::Copied(c) => copies.push(c),
            Push::Clipboard(text) => {
                match watching {
                    // A Mac says its pasteboard changed, after a heartbeat.
                    Some(w) if w.load(Ordering::SeqCst) => {
                        pasteboard = text;
                        let mut msg = apple::misc_status(apple::HEARTBEAT).to_vec();
                        msg.extend_from_slice(&apple::misc_status(apple::PASTEBOARD_CHANGED));
                        wr.write_all(&msg).await?;
                    }
                    // A Mac without AutoPasteboard says nothing.
                    Some(_) => {}
                    None => wr.write_all(&m::server_cut_text(&text)).await?,
                }
                continue;
            }
            Push::Fetched(id) => {
                wr.write_all(&apple::pasteboard(id, &pasteboard)).await?;
                continue;
            }
        }
        let Some(incremental) = pending else { continue };
        let only_copies = incremental && !dirty && !first && ext_status.is_none();
        if only_copies && copies.is_empty() {
            continue;
        }
        let encs = lock(encodings).clone();
        let (w, h, pixels) = {
            let f = lock(&state.frame);
            (f.w, f.h, f.pixels.clone())
        };
        let mut rects: Vec<Vec<u8>> = Vec::new();
        if first && encs.contains(&m::ENC_CURSOR) {
            // A 2×2 cursor, hotspot (1, 1): white pixels, top-left one hidden.
            let mut r = m::rect_header(1, 1, 2, 2, m::ENC_CURSOR);
            r.extend_from_slice(&[255; 16]);
            r.extend_from_slice(&[0b0100_0000, 0b1100_0000]);
            rects.push(r);
        }
        let ext =
            state.config.extended_desktop_size && encs.contains(&m::ENC_EXTENDED_DESKTOP_SIZE);
        if ext && (first || ext_status.is_some()) {
            let (reason, status) = match ext_status {
                Some(s) => (1, s),
                None => (0, 0),
            };
            let mut r = m::rect_header(reason, status as u16, w, h, m::ENC_EXTENDED_DESKTOP_SIZE);
            r.extend_from_slice(&[1, 0, 0, 0]);
            r.extend_from_slice(&m::screen(1, 0, 0, w, h, 0));
            rects.push(r);
        }
        if only_copies && encs.contains(&m::ENC_COPYRECT) {
            for [sx, sy, x, y, w, h] in copies.drain(..) {
                let mut r = m::rect_header(x, y, w, h, m::ENC_COPYRECT);
                r.extend_from_slice(&sx.to_be_bytes());
                r.extend_from_slice(&sy.to_be_bytes());
                rects.push(r);
            }
        } else if encs.contains(&m::ENC_ZRLE) {
            let mut r = m::rect_header(0, 0, w, h, m::ENC_ZRLE);
            r.extend_from_slice(&zrle.encode(usize::from(w), usize::from(h), &pixels));
            rects.push(r);
        } else {
            let mut r = m::rect_header(0, 0, w, h, m::ENC_RAW);
            r.extend_from_slice(&pixels);
            rects.push(r);
        }
        let mut msg = m::update_header(rects.len() as u16);
        for r in rects {
            msg.extend_from_slice(&r);
        }
        wr.write_all(&msg).await?;
        lock(&state.log).updates_sent += 1;
        pending = None;
        dirty = false;
        copies.clear();
        first = false;
        ext_status = None;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn failed_handshakes_leave_no_session_handles() {
        let server = TestVncServer::start(TestVncConfig::default()).await;
        let mut client = TcpStream::connect(("127.0.0.1", server.port()))
            .await
            .unwrap();
        client.read_exact(&mut [0; 12]).await.unwrap();
        assert_eq!(lock(&server.state.sessions).len(), 1);
        drop(client);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !lock(&server.state.sessions).is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("session handle retained after disconnect");
    }

    #[test]
    fn the_report_lists_keys_and_clipboard_text() {
        let log = VncLog {
            keys: vec![(true, 0xffe1), (false, 0x41)],
            pointer: vec![(1, 30, 40)],
            cut_text: vec!["two\nlines".into()],
            ..VncLog::default()
        };
        assert_eq!(
            log.report(),
            "key 1 ffe1\nkey 0 41\nptr 1 30 40\ncut two\\nlines\n"
        );
    }
}

/// A private key and its public key `2^b mod p` that a client will accept.
///
/// The test prime is all ones, `2^n - 1`, so `2^b mod p` is `2^(b mod n)`: it
/// is 1 whenever `b` is a multiple of `n` (about one draw in 1024), which a
/// client rightly rejects. Draw again until the public key is in `[2, p - 2]`.
fn ard_server_keys(p: &BigUint) -> (BigUint, Vec<u8>) {
    loop {
        let b = rand::rngs::OsRng.gen_biguint_below(p);
        if let Some(public) = ard_public_key(p, &b) {
            return (b, public);
        }
    }
}

fn ard_public_key(p: &BigUint, b: &BigUint) -> Option<Vec<u8>> {
    let public = BigUint::from(2u8).modpow(b, p);
    let two = BigUint::from(2u8);
    (public >= two && public <= p - two).then(|| public.to_bytes_be())
}

#[cfg(test)]
mod ard_key_tests {
    use super::*;

    #[test]
    fn a_degenerate_private_key_is_never_used() {
        let p = BigUint::from_bytes_be(&[0xff; 128]);
        // 2^1024 = 1 (mod 2^1024 - 1): the key a client rejects.
        assert_eq!(ard_public_key(&p, &BigUint::from(1024u32)), None);
        assert_eq!(ard_public_key(&p, &BigUint::from(0u32)), None);
        assert!(ard_public_key(&p, &BigUint::from(1u32)).is_some());
        for _ in 0..200 {
            let (_, public) = ard_server_keys(&p);
            assert!(BigUint::from_bytes_be(&public) >= BigUint::from(2u8));
        }
    }
}
