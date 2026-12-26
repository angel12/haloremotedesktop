//! Measures how fast a VNC server, mainly Apple's Screen Sharing, sends the
//! screen, and which encodings it will use:
//!
//! `cargo run --release -p halo-proto-vnc --example screen_probe -- --sweep | tee screen.log`
//!
//! Keep something moving on the remote screen while it runs (a full-screen
//! video, or scrolling a long page), since a server only sends what changed.
//!
//! Each run signs in, asks for updates with one setup, and only reads them:
//! nothing is drawn. It reports updates per second, bytes per second, the
//! share of the screen each update covers, the gap between updates, how long
//! the first full screen took, and which encodings came back. With ZRLE in
//! 24-bit colour it also times Halo's own ZRLE decoder on the received data,
//! on a separate thread, as Halo does.
//!
//! Options:
//! - `--sweep`: run every setup in [`SWEEP`], one connection each, then print
//!   a table. Otherwise one run with the options below.
//! - `--encodings 7,16`: the preferred encodings, before CopyRect, Raw and the
//!   cursor and desktop-size pseudo-encodings. Default: ZRLE, as Halo.
//! - `--depth 16`: ask for 16-bit colour (RGB565) instead of 24.
//! - `--pipeline N`: keep N update requests outstanding instead of Halo's one.
//! - `--early`: ask for the next update as soon as an update's header
//!   arrives, before reading its pixels, as Halo does for ordinary polling.
//!   The probe defaults to requesting after the pixels arrive.
//! - `--auto US`: as Apple's viewer does, arm the Mac's server-driven
//!   updates (`AutoFrameBufferUpdate`, at most one every US microseconds; 0
//!   for as fast as it captures) after the first request, and send no more
//!   requests. Apple's 1011 refinements (partial updates) need it.
//! - `--apple889`: speak Apple's RFB 003.889 and send Apple's viewer prelude,
//!   as Halo does when the Mac takes the pasteboard. Needs `HALO_VNC_USER`.
//! - `--seconds N`: how long each run lasts (default 10).
//! - `--env PATH`: where the sign-in comes from (default
//!   `~/.config/halo-spikes/.env`).
//! - `--capture DIR`: study Apple's encodings. For `--seconds`, one
//!   connection offers `--encodings` (default: Apple's, 1000 first) and saves
//!   every piece in encoding 1000, 1002 or 1011 (zlib ones inflated) with an
//!   `index.tsv`, and every byte the server sent after sign-in as `raw.bin`;
//!   another records the screen in ZRLE in `zrle/`, to compare against.
//!   Both stamp what they save with milliseconds since the start.
//!   `patterns.html`, beside this file, puts known pictures on the screen;
//!   `tools/timeline.py`, `tools/cells.py` and `tools/layout.py` line the two up.
//!
//! The `.env` holds `HALO_VNC_HOST`, optionally `HALO_VNC_PORT` (5900),
//! `HALO_VNC_USER` and `HALO_VNC_PASSWORD`, as for `clipboard_probe`. No
//! secret is typed or printed.
//!
//! A rectangle in an encoding the probe can't measure ends that run, with
//! the bytes after its header in hex.
//!
//! Apple's encodings 1000, 1002 and 1011, as a Mac on macOS 26 sends them:
//! a u32 length, then that many bytes. For 1000 and 1002 the bytes are zlib
//! data, sync-flushed, in a stream that runs on across rectangles and
//! updates. 1000 inflates to one bit per pixel, rows padded to a byte: a
//! dithered black-and-white picture.

#[path = "../common/mod.rs"]
mod common;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use flate2::{Decompress, FlushDecompress};
use halo_proto_vnc::client::{MAX_BODY, MAX_DIMENSION, MAX_PIXEL_BYTES};
use halo_proto_vnc::decode::ZrleDecoder;
use halo_proto_vnc::messages as m;
use halo_proto_vnc::{apple, connect, AppleFeatures, ConnectParams, VncStream};
use tokio::io::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf, ReadHalf, WriteHalf,
};

const ENC_RRE: i32 = 2;
const ENC_HEXTILE: i32 = 5;
const ENC_ZLIB: i32 = 6;
const ENC_TIGHT: i32 = 7;
/// Tight's JPEG quality pseudo-encodings: -32 is quality 0, -23 quality 9.
const fn jpeg_quality(q: i32) -> i32 {
    -32 + q
}
/// Tight's compression level pseudo-encodings: -256 is level 0, -247 level 9.
const fn compress_level(l: i32) -> i32 {
    -256 + l
}
/// Apple's main pixel encoding: see the module doc.
const APPLE_1000: i32 = 1000;
/// Like 1000 (a u32 length, then zlib), with more data per pixel.
const APPLE_1002: i32 = 1002;
/// A u32 length, then bytes that aren't zlib; its first piece, in a 0x0
/// rectangle, holds what look like two JPEG quantisation tables.
const APPLE_1011: i32 = 1011;
/// Most an encoding-1000 piece may inflate to.
const MAX_INFLATED: usize = 64 * 1024 * 1024;
/// Apple's pixel encodings in the IANA RFB registry. Undocumented.
const APPLE_PIXEL: [i32; 4] = [1000, 1001, 1002, 1011];
/// Apple's metadata encodings, as `clipboard_probe` reads them.
const APPLE_META: [i32; 6] = [1100, 1101, 1102, 1103, 1104, 1105];
const APPLE_USER: i32 = 1102;
const APPLE_DISPLAYS: i32 = 1105;
/// Apple's cursor shapes, sent once pushed updates are armed.
const APPLE_CURSOR_IMAGE: i32 = 1104;
const APPLE_COUNTED: [i32; 3] = [0x453, 0x455, 0x456];
const APPLE_CURSOR_POS: i32 = 0x44c;
/// What every setup offers after its preferred encodings, as Halo does.
const TAIL: [i32; 5] = [
    m::ENC_COPYRECT,
    m::ENC_RAW,
    m::ENC_CURSOR,
    m::ENC_DESKTOP_SIZE,
    m::ENC_EXTENDED_DESKTOP_SIZE,
];
/// Bytes of an unknown rectangle to dump.
const DUMP_LIMIT: usize = 512;
/// ZRLE bodies that may wait for the decode thread; more are not timed.
const DECODE_QUEUE: usize = 64;

/// RGB565, little-endian.
const RGB565: m::PixelFormat = m::PixelFormat {
    bits_per_pixel: 16,
    depth: 16,
    big_endian: false,
    true_colour: true,
    red_max: 31,
    green_max: 63,
    blue_max: 31,
    red_shift: 11,
    green_shift: 5,
    blue_shift: 0,
};

/// One way of asking for the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Setup {
    name: String,
    /// Preferred encodings; [`TAIL`] follows.
    prefer: Vec<i32>,
    depth: u8,
    pipeline: usize,
    early: bool,
    /// Arm Apple's pushed updates at this interval (µs) instead of asking.
    auto: Option<u32>,
}

impl Setup {
    fn baseline(name: &str) -> Self {
        Self {
            name: name.into(),
            prefer: vec![m::ENC_ZRLE],
            depth: 24,
            pipeline: 1,
            early: false,
            auto: None,
        }
    }

    fn prefer_apple(&mut self) {
        self.prefer = APPLE_PIXEL.to_vec();
        self.prefer.push(m::ENC_ZRLE);
        self.prefer.extend(APPLE_META);
    }

    fn for_capture(&self) -> Self {
        let mut setup = self.clone();
        if setup.prefer == [m::ENC_ZRLE] {
            setup.prefer_apple();
        }
        setup
    }

    fn encodings(&self) -> Vec<i32> {
        let mut out = self.prefer.clone();
        for e in TAIL {
            if !out.contains(&e) {
                out.push(e);
            }
        }
        out
    }

    fn format(&self) -> m::PixelFormat {
        if self.depth == 16 {
            RGB565
        } else {
            m::PixelFormat::BGRX
        }
    }
}

/// The setups `--sweep` runs, in order.
fn sweep() -> Vec<Setup> {
    let with = |name: &str, f: &dyn Fn(&mut Setup)| {
        let mut s = Setup::baseline(name);
        f(&mut s);
        s
    };
    vec![
        Setup::baseline("ZRLE, 1 late request"),
        with("ZRLE, early request", &|s| s.early = true),
        with("ZRLE, 2 requests", &|s| s.pipeline = 2),
        with("ZRLE, 4 requests", &|s| s.pipeline = 4),
        with("ZRLE, 16-bit", &|s| s.depth = 16),
        with("Tight, lossless", &|s| {
            s.prefer = vec![ENC_TIGHT, m::ENC_ZRLE, compress_level(1)]
        }),
        with("Tight, JPEG q5", &|s| {
            s.prefer = vec![ENC_TIGHT, m::ENC_ZRLE, jpeg_quality(5), compress_level(1)]
        }),
        with("Tight, JPEG q8", &|s| {
            s.prefer = vec![ENC_TIGHT, m::ENC_ZRLE, jpeg_quality(8), compress_level(1)]
        }),
        with("Tight, JPEG q5, 2 requests", &|s| {
            s.prefer = vec![ENC_TIGHT, m::ENC_ZRLE, jpeg_quality(5), compress_level(1)];
            s.pipeline = 2;
        }),
        with("Hextile", &|s| s.prefer = vec![ENC_HEXTILE]),
        with("Zlib", &|s| s.prefer = vec![ENC_ZLIB]),
        with("Apple 1011", &|s| {
            s.prefer = vec![APPLE_1011, m::ENC_ZRLE];
            s.prefer.extend(APPLE_META);
        }),
        with("Apple 1011, early request", &|s| {
            s.prefer = vec![APPLE_1011, m::ENC_ZRLE];
            s.prefer.extend(APPLE_META);
            s.early = true;
        }),
        with("Apple 1011, pushed", &|s| {
            s.prefer = vec![APPLE_1011, m::ENC_ZRLE];
            s.prefer.extend(APPLE_META);
            s.auto = Some(0);
        }),
        with("ZRLE, pushed", &|s| s.auto = Some(0)),
        with("Apple 1002", &|s| {
            s.prefer = vec![APPLE_1002, m::ENC_ZRLE];
            s.prefer.extend(APPLE_META);
        }),
        with("Apple encodings first", &Setup::prefer_apple),
    ]
}

#[derive(Debug, Clone)]
struct Opts {
    sweep: bool,
    setup: Setup,
    apple889: bool,
    seconds: u64,
    env: Option<PathBuf>,
    capture: Option<PathBuf>,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Opts {
    let mut opts = Opts {
        sweep: false,
        setup: Setup::baseline("command line"),
        apple889: false,
        seconds: 10,
        env: None,
        capture: None,
    };
    while let Some(arg) = args.next() {
        let mut value = |what: &str| args.next().unwrap_or_else(|| panic!("{arg} needs {what}"));
        match arg.as_str() {
            "--sweep" => opts.sweep = true,
            "--encodings" => {
                opts.setup.prefer = value("a list like 7,16")
                    .split(',')
                    .map(|e| e.trim().parse().expect("encodings are whole numbers"))
                    .collect();
            }
            "--depth" => {
                opts.setup.depth = match value("16 or 24").as_str() {
                    "16" => 16,
                    "24" => 24,
                    other => panic!("--depth {other}: 16 or 24"),
                }
            }
            "--pipeline" => {
                opts.setup.pipeline = value("a number")
                    .parse()
                    .ok()
                    .filter(|&n| n >= 1)
                    .expect("--pipeline needs a number from 1");
            }
            "--early" => opts.setup.early = true,
            "--auto" => {
                opts.setup.auto = Some(
                    value("microseconds")
                        .parse()
                        .expect("--auto needs microseconds"),
                );
            }
            "--apple889" => opts.apple889 = true,
            "--seconds" => {
                opts.seconds = value("a number").parse().expect("--seconds needs a number");
            }
            "--env" => opts.env = Some(value("a path").into()),
            "--capture" => opts.capture = Some(value("a folder").into()),
            other => panic!("unknown argument {other}"),
        }
    }
    opts
}

struct Target {
    host: String,
    port: u16,
    user: Option<String>,
    password: String,
    apple889: bool,
}

#[tokio::main]
async fn main() {
    let opts = parse_args(std::env::args().skip(1));
    let env = common::env_file(opts.env.as_ref());
    let target = Target {
        host: env
            .get("HALO_VNC_HOST")
            .expect("HALO_VNC_HOST missing from the .env")
            .clone(),
        port: env
            .get("HALO_VNC_PORT")
            .and_then(|p| p.parse().ok())
            .unwrap_or(5900),
        user: env.get("HALO_VNC_USER").filter(|u| !u.is_empty()).cloned(),
        password: env.get("HALO_VNC_PASSWORD").cloned().unwrap_or_default(),
        apple889: opts.apple889,
    };
    if target.apple889 && target.user.is_none() {
        panic!("--apple889 needs HALO_VNC_USER");
    }
    if let Some(dir) = &opts.capture {
        capture(&target, dir, &opts.setup, Duration::from_secs(opts.seconds)).await;
        return;
    }
    let setups = if opts.sweep {
        sweep()
    } else {
        vec![opts.setup.clone()]
    };
    println!(
        "{} setup(s), {} s each. Keep something moving on the remote screen.",
        setups.len(),
        opts.seconds
    );
    let mut results = Vec::new();
    for (i, setup) in setups.iter().enumerate() {
        let (stream, size, apple) = sign_in(&target, i == 0).await;
        println!(
            "\n[{}/{}] {}: encodings {:?}, {}-bit, {} request(s){}",
            i + 1,
            setups.len(),
            setup.name,
            setup.encodings(),
            setup.depth,
            setup.pipeline,
            match (setup.early, setup.auto) {
                (_, Some(us)) => format!(", pushed every {us} µs"),
                (true, None) => ", early".into(),
                _ => String::new(),
            }
        );
        let stats = run(
            stream,
            size,
            setup,
            apple,
            Duration::from_secs(opts.seconds),
            None,
        )
        .await;
        println!("{}", stats.detail());
        results.push((setup.name.clone(), stats));
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    println!("\n{}", table(&results));
}

/// Milliseconds since the first call: the clock both `--capture`
/// connections stamp their pieces with.
fn capture_ms() -> u128 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis()
}

/// `--capture`: records the screen in ZRLE on one connection while another
/// takes `setup` (or, with ZRLE preferred, Apple's encodings), both stamped
/// with [`capture_ms`].
async fn capture(target: &Target, dir: &Path, setup: &Setup, length: Duration) {
    let zrle_dir = dir.join("zrle");
    std::fs::create_dir_all(&zrle_dir).expect("create the capture folder");
    capture_ms();
    let setup = setup.for_capture();
    let (truth, size, truth_apple) = sign_in(target, true).await;
    let (stream, probe_size, apple) = sign_in(target, false).await;
    println!(
        "\ncapturing {}: encodings {:?}, with ZRLE alongside",
        setup.name,
        setup.encodings()
    );
    let (recorded, stats) = tokio::join!(
        record_zrle(truth, size, truth_apple, &zrle_dir, length),
        run(stream, probe_size, &setup, apple, length, Some(dir)),
    );
    match recorded {
        Ok(n) => println!("  saved {n} ZRLE updates in {}", zrle_dir.display()),
        Err(e) => println!("  the ZRLE recording stopped: {e}"),
    }
    println!("{}", stats.detail());
}

fn check_rect((sw, sh): (u16, u16), x: u16, y: u16, w: u16, h: u16) -> Result<(), String> {
    if u32::from(x) + u32::from(w) > u32::from(sw)
        || u32::from(y) + u32::from(h) > u32::from(sh)
        || !halo_framebuffer::desktop_fits(sw.into(), sh.into())
    {
        return Err("rectangle outside the desktop or desktop too large".into());
    }
    Ok(())
}

async fn compressed_len(rd: &mut Rd) -> Result<usize, String> {
    let len = rd.read_u32().await.map_err(rerr)? as usize;
    if len > MAX_BODY {
        return Err(format!("compressed body too large: {len} bytes"));
    }
    Ok(len)
}

/// Records every ZRLE update for `length`: each rectangle as BGRX rows in
/// `MS_X_Y_WxH.bgrx`, listed in `index.tsv`. How many updates it saved.
async fn record_zrle(
    stream: Box<dyn VncStream>,
    (w, h): (u16, u16),
    apple: Option<AppleFeatures>,
    dir: &Path,
    length: Duration,
) -> Result<u64, String> {
    let (rd, mut wr) = tokio::io::split(stream);
    let mut rd = BufReader::with_capacity(256 * 1024, rd);
    // As Halo does: a Mac may not show the screen to a viewer without it.
    let mut msg = match apple {
        Some(a) if a.clipboard => apple::prelude(),
        _ => Vec::new(),
    };
    msg.extend(m::set_pixel_format(&m::PixelFormat::BGRX));
    msg.extend(m::set_encodings(&[m::ENC_ZRLE, m::ENC_RAW]));
    msg.extend(m::update_request(false, 0, 0, w, h));
    wr.write_all(&msg)
        .await
        .map_err(|e| format!("write failed: {e}"))?;
    let mut decoder = ZrleDecoder::default();
    let mut index = String::from("ms\tx\ty\tw\th\n");
    let mut updates = 0;
    let reading = async {
        loop {
            match rd.read_u8().await.map_err(rerr)? {
                m::S_UPDATE => {}
                m::S_BELL => continue,
                m::S_CUT_TEXT => {
                    skip(&mut rd, 3).await?;
                    let len = rd.read_i32().await.map_err(rerr)?;
                    skip(&mut rd, u64::from(len.unsigned_abs())).await?;
                    continue;
                }
                apple::MISC_STATUS => {
                    rd.read_u8().await.map_err(rerr)?;
                    let len = rd.read_u16().await.map_err(rerr)?;
                    skip(&mut rd, u64::from(len)).await?;
                    continue;
                }
                apple::PASTEBOARD => {
                    let mut head = [0u8; 15];
                    rd.read_exact(&mut head).await.map_err(rerr)?;
                    let clen = u32::from_be_bytes([head[11], head[12], head[13], head[14]]);
                    skip(&mut rd, u64::from(clen)).await?;
                    continue;
                }
                other => {
                    return Err::<(), _>(format!("message type {other} in the ZRLE recording"))
                }
            }
            let ms = capture_ms();
            rd.read_u8().await.map_err(rerr)?;
            let rects = rd.read_u16().await.map_err(rerr)?;
            for _ in 0..rects {
                let mut head = [0u8; 12];
                rd.read_exact(&mut head).await.map_err(rerr)?;
                let be = |i: usize| u16::from_be_bytes([head[i], head[i + 1]]);
                let (x, y, rw, rh) = (be(0), be(2), be(4), be(6));
                let enc = i32::from_be_bytes([head[8], head[9], head[10], head[11]]);
                check_rect((w, h), x, y, rw, rh)?;
                let (uw, uh) = (usize::from(rw), usize::from(rh));
                let pixels = match enc {
                    m::ENC_ZRLE => {
                        let len = compressed_len(&mut rd).await?;
                        ZrleDecoder::working_bytes(uw, uh, len).map_err(|e| e.to_string())?;
                        let mut body = vec![0u8; len];
                        rd.read_exact(&mut body).await.map_err(rerr)?;
                        decoder.decode(uw, uh, &body).map_err(|e| e.to_string())?
                    }
                    m::ENC_RAW => {
                        let mut body = vec![0u8; uw * uh * 4];
                        rd.read_exact(&mut body).await.map_err(rerr)?;
                        body
                    }
                    other => return Err(format!("encoding {other} in the ZRLE recording")),
                };
                let file = format!("{ms:07}_{x}_{y}_{rw}x{rh}.bgrx");
                std::fs::write(dir.join(&file), &pixels).map_err(|e| format!("{file}: {e}"))?;
                let _ = writeln!(index, "{ms}\t{x}\t{y}\t{rw}\t{rh}");
            }
            updates += 1;
            wr.write_all(&m::update_request(true, 0, 0, w, h))
                .await
                .map_err(|e| format!("write failed: {e}"))?;
        }
    };
    let result = tokio::time::timeout(length, reading).await;
    std::fs::write(dir.join("index.tsv"), &index).map_err(|e| format!("index.tsv: {e}"))?;
    match result {
        Ok(Err(e)) => Err(e),
        _ => Ok(updates),
    }
}

/// Signs in as Halo does. With `verbose`, says how.
async fn sign_in(
    t: &Target,
    verbose: bool,
) -> (Box<dyn VncStream>, (u16, u16), Option<AppleFeatures>) {
    let mut params = ConnectParams::new(t.host.clone(), t.port);
    params.apple = t.apple889;
    let hs = connect(&params).await.expect("connect");
    let offered = hs.offered();
    let authed = match &t.user {
        Some(user) if offered.contains(&m::SEC_ARD) => hs.auth_ard(user, &t.password).await,
        _ if offered.contains(&m::SEC_VNC) && !t.password.is_empty() => {
            hs.auth_vnc(&t.password).await
        }
        _ => hs.auth_none().await,
    }
    .expect("sign in");
    if verbose {
        println!(
            "signed in to {}:{}: {}x{} \"{}\", Apple revision {:?}",
            t.host,
            t.port,
            authed.width,
            authed.height,
            authed.name,
            authed.apple()
        );
    }
    if t.apple889 && authed.apple().is_none() {
        panic!("the server didn't announce RFB 003.889");
    }
    let size = (authed.width, authed.height);
    let apple = authed.apple();
    (authed.into_stream(), size, apple)
}

/// Counts the bytes read through it.
struct Counting {
    inner: Box<dyn VncStream>,
    read: Arc<AtomicU64>,
    /// With `--capture`, every byte read also goes here (`raw.bin`).
    tee: Option<std::fs::File>,
    tee_error: Arc<OnceLock<io::Error>>,
}

impl AsyncRead for Counting {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let r = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = r {
            let n = (buf.filled().len() - before) as u64;
            self.read.fetch_add(n, Ordering::Relaxed);
            let this = &mut *self;
            if let Some(tee) = &mut this.tee {
                use std::io::Write as _;
                if let Err(e) = tee.write_all(&buf.filled()[before..]) {
                    let _ = this.tee_error.set(e);
                    this.tee = None;
                }
            }
        }
        r
    }
}

impl AsyncWrite for Counting {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

type Rd = BufReader<ReadHalf<Box<dyn VncStream>>>;
type Wr = WriteHalf<Box<dyn VncStream>>;

/// What one run saw.
#[derive(Debug, Default)]
struct Stats {
    /// Time from sending the setup to the end of the first update.
    first: Option<Duration>,
    /// Bytes read when the first update ended, and in all.
    first_bytes: u64,
    bytes: u64,
    /// Updates after the first, and the pixels their rectangles cover
    /// (CopyRect and pseudo-encodings excluded).
    updates: u64,
    pixels: u64,
    /// Gaps between the headers of consecutive updates after the first.
    gaps: Vec<Duration>,
    /// Time reading each update after its header (transfer).
    reads: Vec<Duration>,
    /// Rectangles by encoding (Tight split by kind).
    encodings: BTreeMap<String, u64>,
    screen: (u16, u16),
    /// From the end of the first update to the end of the run.
    steady: Duration,
    end: String,
    /// ZRLE rectangles decoded on the decode thread, the time it took, and
    /// those it couldn't take or decode.
    decoded: u64,
    decode_time: Duration,
    not_decoded: u64,
}

impl Stats {
    fn per_second(&self, n: f64) -> f64 {
        let s = self.steady.as_secs_f64();
        if s > 0.0 {
            n / s
        } else {
            0.0
        }
    }

    fn updates_per_second(&self) -> f64 {
        self.per_second(self.updates as f64)
    }

    fn mb_per_second(&self) -> f64 {
        self.per_second((self.bytes - self.first_bytes) as f64) / 1e6
    }

    fn kb_per_update(&self) -> f64 {
        if self.updates == 0 {
            return 0.0;
        }
        (self.bytes - self.first_bytes) as f64 / self.updates as f64 / 1e3
    }

    /// Average share of the screen an update covers, in percent.
    fn coverage(&self) -> f64 {
        let screen = f64::from(self.screen.0) * f64::from(self.screen.1);
        if self.updates == 0 || screen == 0.0 {
            return 0.0;
        }
        self.pixels as f64 / self.updates as f64 / screen * 100.0
    }

    fn decode_ms(&self) -> Option<f64> {
        if self.decoded == 0 {
            return None;
        }
        Some(self.decode_time.as_secs_f64() * 1e3 / self.decoded as f64)
    }

    fn detail(&self) -> String {
        let mut s = format!(
            "  {:.1} updates/s, {:.2} MB/s, {:.0} KB/update, {:.0}% of the screen/update; gap p50 {} p95 {}; read p50 {} p95 {}; first full screen {}",
            self.updates_per_second(),
            self.mb_per_second(),
            self.kb_per_update(),
            self.coverage(),
            ms(percentile(&self.gaps, 50)),
            ms(percentile(&self.gaps, 95)),
            ms(percentile(&self.reads, 50)),
            ms(percentile(&self.reads, 95)),
            ms(self.first),
        );
        if let Some(d) = self.decode_ms() {
            s.push_str(&format!(
                "\n  Halo's ZRLE decoder: {d:.1} ms per rectangle ({} timed, {} not)",
                self.decoded, self.not_decoded
            ));
        }
        s.push_str(&format!(
            "\n  rectangles {:?}\n  ended: {}",
            self.encodings, self.end
        ));
        s
    }
}

fn percentile(v: &[Duration], p: usize) -> Option<Duration> {
    if v.is_empty() {
        return None;
    }
    let mut v = v.to_vec();
    v.sort();
    Some(v[(v.len() - 1) * p / 100])
}

fn ms(d: Option<Duration>) -> String {
    d.map_or_else(
        || "-".into(),
        |d| format!("{:.0} ms", d.as_secs_f64() * 1e3),
    )
}

fn table(results: &[(String, Stats)]) -> String {
    let mut out = format!(
        "{:<30} {:>9} {:>7} {:>9} {:>6} {:>8} {:>8} {:>8} {:>9}  {}\n",
        "setup",
        "updates/s",
        "MB/s",
        "KB/upd",
        "cover",
        "gap p50",
        "gap p95",
        "first",
        "decode",
        "encodings seen"
    );
    for (name, s) in results {
        let encodings: Vec<String> = s
            .encodings
            .iter()
            .map(|(k, v)| format!("{k}×{v}"))
            .collect();
        let mut encodings = encodings.join(" ");
        if !s.end.starts_with("time is up") {
            encodings.push_str(" (stopped early)");
        }
        out.push_str(&format!(
            "{:<30} {:>9.1} {:>7.2} {:>9.0} {:>5.0}% {:>8} {:>8} {:>8} {:>9}  {}\n",
            name,
            s.updates_per_second(),
            s.mb_per_second(),
            s.kb_per_update(),
            s.coverage(),
            ms(percentile(&s.gaps, 50)),
            ms(percentile(&s.gaps, 95)),
            ms(s.first),
            s.decode_ms()
                .map_or_else(|| "-".into(), |d| format!("{d:.1} ms")),
            encodings,
        ));
    }
    out
}

/// One ZRLE rectangle for the decode thread.
struct DecodeJob {
    _permit: tokio::sync::OwnedSemaphorePermit,
    w: usize,
    h: usize,
    body: Vec<u8>,
}

/// Times Halo's ZRLE decoder on what arrives, off the reading task. Returns
/// how many it decoded, how long that took, and how many failed.
fn decode_thread(
    jobs: std_mpsc::Receiver<DecodeJob>,
) -> std::thread::JoinHandle<(u64, Duration, u64)> {
    std::thread::spawn(move || {
        let mut decoder = ZrleDecoder::default();
        let (mut n, mut time, mut failed) = (0, Duration::ZERO, 0);
        for job in jobs {
            let t = Instant::now();
            match decoder.decode(job.w, job.h, &job.body) {
                Ok(_) => {
                    n += 1;
                    time += t.elapsed();
                }
                // The zlib stream is broken from here on.
                Err(_) => {
                    failed += 1;
                    decoder = ZrleDecoder::default();
                }
            }
        }
        (n, time, failed)
    })
}

/// One run: sends the setup, reads updates for `length`, and says what it saw.
async fn run(
    stream: Box<dyn VncStream>,
    size: (u16, u16),
    setup: &Setup,
    apple: Option<AppleFeatures>,
    length: Duration,
    capture: Option<&Path>,
) -> Stats {
    let read = Arc::new(AtomicU64::new(0));
    let tee_error = Arc::new(OnceLock::new());
    let tee = capture.and_then(|dir| match std::fs::File::create(dir.join("raw.bin")) {
        Ok(file) => Some(file),
        Err(e) => {
            let _ = tee_error.set(e);
            None
        }
    });
    let stream: Box<dyn VncStream> = Box::new(Counting {
        inner: stream,
        read: read.clone(),
        tee,
        tee_error: tee_error.clone(),
    });
    let (rd, mut wr) = tokio::io::split(stream);
    let mut rd = BufReader::with_capacity(256 * 1024, rd);
    let mut stats = Stats {
        screen: size,
        ..Stats::default()
    };
    // Halo's decoder only reads 24-bit BGRX.
    let (jobs, decoding) = if setup.depth == 24 && setup.prefer.contains(&m::ENC_ZRLE) {
        let (tx, rx) = std_mpsc::sync_channel(DECODE_QUEUE);
        (Some(tx), Some(decode_thread(rx)))
    } else {
        (None, None)
    };

    let mut msg = match apple {
        Some(a) if a.clipboard => apple::prelude(),
        _ => Vec::new(),
    };
    msg.extend(m::set_pixel_format(&setup.format()));
    msg.extend(m::set_encodings(&setup.encodings()));
    msg.extend(m::update_request(false, 0, 0, size.0, size.1));
    if let Some(us) = setup.auto {
        msg.extend(apple::auto_framebuffer_update(us, size.0, size.1));
    }
    let started = Instant::now();
    let mut cx = RunCtx {
        rd: &mut rd,
        wr: &mut wr,
        setup,
        stats: &mut stats,
        size,
        read: &read,
        started,
        jobs,
        budget: Arc::new(tokio::sync::Semaphore::new(MAX_PIXEL_BYTES)),
        last_header: None,
        first_done: None,
        capture: capture.map(|dir| Capture {
            dir: dir.to_owned(),
            inflaters: BTreeMap::new(),
            pieces: 0,
            index: "piece\tms\tupdate\tencoding\tx\ty\tw\th\tcompressed\tinflated\tstart\n".into(),
        }),
        update_no: 0,
        layout: false,
    };
    let (mut end, mut partial) = match cx.wr.write_all(&msg).await {
        Err(e) => (format!("write failed: {e}"), true),
        Ok(()) => match tokio::time::timeout(length, cx.read_loop()).await {
            Err(_) => ("time is up".into(), false),
            Ok(Ok(())) => ("the server closed the connection".into(), false),
            Ok(Err(e)) => (e, true),
        },
    };
    let first_done = cx.first_done;
    if let Some(c) = &cx.capture {
        if let Some(e) = tee_error.get() {
            partial = true;
            end.push_str(&format!("; raw.bin: {e}"));
        }
        if let Err(e) = std::fs::write(c.dir.join("index.tsv"), &c.index) {
            partial = true;
            end.push_str(&format!("; index.tsv: {e}"));
        }
        if !partial {
            println!(
                "  saved {} pieces in Apple encodings in {}",
                c.pieces,
                c.dir.display()
            );
        } else {
            end = format!(
                "partial capture ({} pieces written in {}): {end}",
                c.pieces,
                c.dir.display()
            );
        }
    }
    drop(cx);
    stats.end = end;
    stats.bytes = read.load(Ordering::Relaxed);
    stats.steady = first_done.map_or(Duration::ZERO, |t| t.elapsed());
    if let Some(handle) = decoding {
        // The sender went with the run's context, so the thread finishes.
        if let Ok((n, time, failed)) = handle.join() {
            stats.decoded = n;
            stats.decode_time = time;
            stats.not_decoded += failed;
        }
    }
    stats
}

struct RunCtx<'a> {
    rd: &'a mut Rd,
    wr: &'a mut Wr,
    setup: &'a Setup,
    stats: &'a mut Stats,
    size: (u16, u16),
    read: &'a AtomicU64,
    started: Instant,
    jobs: Option<std_mpsc::SyncSender<DecodeJob>>,
    budget: Arc<tokio::sync::Semaphore>,
    last_header: Option<Instant>,
    first_done: Option<Instant>,
    capture: Option<Capture>,
    /// Updates read so far, the first included.
    update_no: u64,
    /// A display layout (1105) came in the current update; it clears Apple's
    /// pushed-update arming.
    layout: bool,
}

/// Where `--capture` keeps encoding-1000 pieces.
struct Capture {
    dir: PathBuf,
    /// One zlib stream for each zlib encoding.
    inflaters: BTreeMap<i32, Decompress>,
    pieces: u64,
    index: String,
}

/// Inflates one piece of a zlib stream that runs on (sync-flushed pieces).
fn inflate_piece(d: &mut Decompress, mut input: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(input.len() * 4 + 4096);
    loop {
        let (before_in, before_out) = (d.total_in(), d.total_out());
        d.decompress_vec(input, &mut out, FlushDecompress::Sync)
            .map_err(|e| format!("inflate: {e}"))?;
        let used = (d.total_in() - before_in) as usize;
        let made = d.total_out() - before_out;
        input = &input[used..];
        if out.len() > MAX_INFLATED {
            return Err("inflate: too large".into());
        }
        if out.len() < out.capacity() && (input.is_empty() || (used == 0 && made == 0)) {
            return Ok(out);
        }
        if out.len() == out.capacity() {
            out.reserve(out.capacity());
        }
    }
}

impl RunCtx<'_> {
    async fn request(&mut self, incremental: bool, count: usize) -> Result<(), String> {
        let (w, h) = self.size;
        let mut msg = Vec::new();
        for _ in 0..count {
            msg.extend(m::update_request(incremental, 0, 0, w, h));
        }
        self.wr
            .write_all(&msg)
            .await
            .map_err(|e| format!("write failed: {e}"))
    }

    async fn read_loop(&mut self) -> Result<(), String> {
        loop {
            let ty = match self.rd.read_u8().await {
                Ok(t) => t,
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                Err(e) => return Err(format!("read failed: {e}")),
            };
            match ty {
                m::S_UPDATE => self.update().await?,
                m::S_COLOUR_MAP => {
                    let mut head = [0u8; 5];
                    self.rd.read_exact(&mut head).await.map_err(rerr)?;
                    let n = u64::from(u16::from_be_bytes([head[3], head[4]]));
                    skip(self.rd, n * 6).await?;
                }
                m::S_BELL => {}
                m::S_CUT_TEXT => {
                    skip(self.rd, 3).await?;
                    let len = self.rd.read_i32().await.map_err(rerr)?;
                    skip(self.rd, u64::from(len.unsigned_abs())).await?;
                }
                apple::MISC_STATUS => {
                    self.rd.read_u8().await.map_err(rerr)?;
                    let len = self.rd.read_u16().await.map_err(rerr)?;
                    skip(self.rd, u64::from(len)).await?;
                }
                apple::PASTEBOARD => {
                    let mut head = [0u8; 15];
                    self.rd.read_exact(&mut head).await.map_err(rerr)?;
                    let clen = u32::from_be_bytes([head[11], head[12], head[13], head[14]]);
                    skip(self.rd, u64::from(clen)).await?;
                }
                other => {
                    return Err(format!(
                        "unknown server message type {other}; the bytes after it:\n{}",
                        dump(self.rd).await
                    ))
                }
            }
        }
    }

    async fn update(&mut self) -> Result<(), String> {
        let header = Instant::now();
        let first = self.first_done.is_none();
        if !first {
            if let Some(last) = self.last_header {
                self.stats.gaps.push(header - last);
            }
        }
        self.last_header = Some(header);
        self.update_no += 1;
        self.rd.read_u8().await.map_err(rerr)?;
        let rects = self.rd.read_u16().await.map_err(rerr)?;
        let pushed = self.setup.auto.is_some();
        let early = self.setup.early && !first && !pushed;
        if early {
            self.request(true, 1).await?;
        }
        let mut resized = false;
        let mut pixels = 0u64;
        for _ in 0..rects {
            let (covered, size) = self.rect().await?;
            pixels += covered;
            if let Some(size) = size {
                let (w, h) = (u32::from(size.0), u32::from(size.1));
                if w > MAX_DIMENSION || h > MAX_DIMENSION || !halo_framebuffer::desktop_fits(w, h) {
                    return Err("desktop too large".into());
                }
                if size == self.size && !pushed {
                    continue;
                }
                self.size = size;
                self.stats.screen = size;
                resized = true;
            }
        }
        let done = Instant::now();
        if first {
            self.first_done = Some(done);
            self.stats.first = Some(done - self.started);
            self.stats.first_bytes = self.read.load(Ordering::Relaxed);
        } else {
            self.stats.updates += 1;
            self.stats.pixels += pixels;
            self.stats.reads.push(done - header);
        }
        let layout = std::mem::take(&mut self.layout);
        if resized {
            self.request(false, 1).await?;
        }
        if let Some(us) = self.setup.auto {
            if resized || layout {
                let msg = apple::auto_framebuffer_update(us, self.size.0, self.size.1);
                self.wr
                    .write_all(&msg)
                    .await
                    .map_err(|e| format!("write failed: {e}"))?;
            }
        } else if first {
            self.request(
                true,
                self.setup.pipeline.saturating_sub(usize::from(resized)),
            )
            .await?;
        } else if !early && !resized {
            self.request(true, 1).await?;
        }
        Ok(())
    }

    /// Reads a u32 length and that much zlib data: one encoding-1000 piece.
    async fn read_piece(&mut self) -> Result<Vec<u8>, String> {
        let len = self.rd.read_u32().await.map_err(rerr)? as usize;
        if len > MAX_INFLATED {
            return Err(format!(
                "encoding 1000: a {len}-byte piece; the framing guess is wrong"
            ));
        }
        let mut body = vec![0u8; len];
        self.rd.read_exact(&mut body).await.map_err(rerr)?;
        Ok(body)
    }

    /// When capturing, inflates a piece and saves it with a line in the index.
    fn save(&mut self, enc: i32, rect: [u16; 4], body: &[u8]) -> Result<(), String> {
        let Some(c) = &mut self.capture else {
            return Ok(());
        };
        let inflated = if enc == APPLE_1011 {
            body.to_vec()
        } else {
            let d = c
                .inflaters
                .entry(enc)
                .or_insert_with(|| Decompress::new(true));
            inflate_piece(d, body)?
        };
        let piece = c.pieces + 1;
        let [x, y, w, h] = rect;
        let file = format!("{piece:05}_{enc}_{x}_{y}_{w}x{h}.bin");
        std::fs::write(c.dir.join(&file), &inflated).map_err(|e| format!("{file}: {e}"))?;
        c.pieces = piece;
        let start: String = inflated
            .iter()
            .take(24)
            .map(|b| format!("{b:02x}"))
            .collect();
        let _ = writeln!(
            c.index,
            "{}\t{}\t{}\t{enc}\t{x}\t{y}\t{w}\t{h}\t{}\t{}\t{start}",
            c.pieces,
            capture_ms(),
            self.update_no,
            body.len(),
            inflated.len(),
        );
        Ok(())
    }

    /// Reads a rectangle in one of Apple's encodings: one piece.
    async fn apple_piece(
        &mut self,
        enc: i32,
        rect: [u16; 4],
    ) -> Result<(u64, Option<(u16, u16)>), String> {
        let body = self.read_piece().await?;
        self.save(enc, rect, &body)?;
        self.count(enc.to_string());
        Ok((u64::from(rect[2]) * u64::from(rect[3]), None))
    }

    fn count(&mut self, label: String) {
        *self.stats.encodings.entry(label).or_default() += 1;
    }

    /// Reads one rectangle: the pixels it covers, and the new desktop size if
    /// it is a resize.
    async fn rect(&mut self) -> Result<(u64, Option<(u16, u16)>), String> {
        let mut head = [0u8; 12];
        self.rd.read_exact(&mut head).await.map_err(rerr)?;
        let be = |i: usize| u16::from_be_bytes([head[i], head[i + 1]]);
        let (x, y, w, h) = (be(0), be(2), be(4), be(6));
        let enc = i32::from_be_bytes([head[8], head[9], head[10], head[11]]);
        let (w64, h64) = (u64::from(w), u64::from(h));
        let area = w64 * h64;
        let bpp = u64::from(self.setup.format().bits_per_pixel / 8);
        let rd = &mut *self.rd;
        if matches!(enc, m::ENC_RAW | m::ENC_ZRLE) {
            check_rect(self.size, x, y, w, h)?;
        }
        match enc {
            m::ENC_RAW => {
                skip(rd, area * bpp).await?;
                self.count(name(enc));
                Ok((area, None))
            }
            m::ENC_COPYRECT => {
                skip(rd, 4).await?;
                self.count(name(enc));
                Ok((0, None))
            }
            m::ENC_ZRLE | ENC_ZLIB => {
                let len = compressed_len(rd).await?;
                match &self.jobs {
                    Some(jobs) if enc == m::ENC_ZRLE => {
                        let cost = ZrleDecoder::working_bytes(w.into(), h.into(), len)
                            .map_err(|e| e.to_string())?;
                        let permit = self.budget.clone().acquire_many_owned(cost as u32).await
                            .map_err(|e| e.to_string())?;
                        let mut body = vec![0u8; len];
                        rd.read_exact(&mut body).await.map_err(rerr)?;
                        let job = DecodeJob {
                            _permit: permit,
                            w: usize::from(w),
                            h: usize::from(h),
                            body,
                        };
                        if jobs.try_send(job).is_err() {
                            // Skipping one breaks the shared zlib stream: stop timing.
                            self.jobs = None;
                            self.stats.not_decoded += 1;
                        }
                    }
                    _ => skip(rd, len as u64).await?,
                }
                self.count(name(enc));
                Ok((area, None))
            }
            ENC_RRE => {
                let n = rd.read_u32().await.map_err(rerr)?;
                skip(rd, bpp + u64::from(n) * (bpp + 8)).await?;
                self.count(name(enc));
                Ok((area, None))
            }
            ENC_HEXTILE => {
                skip_hextile(rd, w64, h64, bpp).await?;
                self.count(name(enc));
                Ok((area, None))
            }
            ENC_TIGHT => {
                let tpixel = if self.setup.depth == 24 { 3 } else { bpp };
                let kind = skip_tight(rd, w64, h64, tpixel).await?;
                self.count(format!("Tight/{kind}"));
                Ok((area, None))
            }
            m::ENC_CURSOR => {
                skip(rd, area * bpp + w64.div_ceil(8) * h64).await?;
                self.count(name(enc));
                Ok((0, None))
            }
            m::ENC_DESKTOP_SIZE => {
                self.count(name(enc));
                Ok((0, Some((w, h))))
            }
            m::ENC_EXTENDED_DESKTOP_SIZE => {
                let screens = rd.read_u8().await.map_err(rerr)?;
                skip(rd, 3 + u64::from(screens) * 16).await?;
                self.count(name(enc));
                // y is the status: 0 is a size that took effect.
                Ok((0, (y == 0).then_some((w, h))))
            }
            APPLE_USER => {
                let n = rd.read_u16().await.map_err(rerr)?;
                skip(rd, u64::from(n)).await?;
                let zlen = rd.read_u32().await.map_err(rerr)?;
                skip(rd, 4 + u64::from(zlen)).await?;
                self.count(name(enc));
                Ok((0, None))
            }
            APPLE_CURSOR_POS => {
                self.count(name(enc));
                Ok((0, None))
            }
            APPLE_1000 | APPLE_1002 | APPLE_1011 => self.apple_piece(enc, [x, y, w, h]).await,
            APPLE_CURSOR_IMAGE => {
                // A cursor shape for the Mac's cache: an id, a length and that
                // many bytes (zlib), or a length of 0 to pick a stored one.
                rd.read_u32().await.map_err(rerr)?;
                let len = rd.read_u32().await.map_err(rerr)?;
                skip(rd, u64::from(len)).await?;
                self.count(name(enc));
                Ok((0, None))
            }
            e if e == APPLE_DISPLAYS || APPLE_COUNTED.contains(&e) => {
                self.layout |= e == APPLE_DISPLAYS;
                let n = rd.read_u16().await.map_err(rerr)?;
                skip(rd, u64::from(n)).await?;
                self.count(name(enc));
                Ok((0, None))
            }
            other => Err(format!(
                "a {w}x{h} rectangle at {x},{y} in encoding {other}, which the probe can't measure; the bytes after its header:\n{}",
                dump(rd).await
            )),
        }
    }
}

fn name(enc: i32) -> String {
    match enc {
        m::ENC_RAW => "Raw".into(),
        m::ENC_COPYRECT => "CopyRect".into(),
        ENC_RRE => "RRE".into(),
        ENC_HEXTILE => "Hextile".into(),
        ENC_ZLIB => "Zlib".into(),
        m::ENC_ZRLE => "ZRLE".into(),
        m::ENC_CURSOR => "Cursor".into(),
        m::ENC_DESKTOP_SIZE => "DesktopSize".into(),
        m::ENC_EXTENDED_DESKTOP_SIZE => "ExtDesktopSize".into(),
        other => other.to_string(),
    }
}

/// Reads past a Hextile rectangle (RFC 6143 §7.7.4).
async fn skip_hextile(rd: &mut Rd, w: u64, h: u64, bpp: u64) -> Result<(), String> {
    for ty in (0..h).step_by(16) {
        for tx in (0..w).step_by(16) {
            let (tw, th) = (16.min(w - tx), 16.min(h - ty));
            let sub = rd.read_u8().await.map_err(rerr)?;
            if sub & 1 != 0 {
                skip(rd, tw * th * bpp).await?;
                continue;
            }
            let mut n = 0;
            if sub & 2 != 0 {
                n += bpp;
            }
            if sub & 4 != 0 {
                n += bpp;
            }
            skip(rd, n).await?;
            if sub & 8 != 0 {
                let count = u64::from(rd.read_u8().await.map_err(rerr)?);
                let each = if sub & 16 != 0 { bpp + 2 } else { 2 };
                skip(rd, count * each).await?;
            }
        }
    }
    Ok(())
}

/// Reads past a Tight rectangle (TightVNC's protocol) without inflating it.
/// `tpixel` is 3 for 24-bit colour in 32 bits, else the pixel size. Says
/// which kind it was.
async fn skip_tight(rd: &mut Rd, w: u64, h: u64, tpixel: u64) -> Result<&'static str, String> {
    let control = rd.read_u8().await.map_err(rerr)?;
    match control >> 4 {
        0x8 => {
            skip(rd, tpixel).await?;
            Ok("fill")
        }
        0x9 => {
            let len = compact_len(rd).await?;
            skip(rd, len).await?;
            Ok("jpeg")
        }
        kind if kind & 0x8 != 0 => Err(format!("Tight control byte {control:#04x}")),
        kind => {
            let filter = if kind & 0x4 != 0 {
                rd.read_u8().await.map_err(rerr)?
            } else {
                0
            };
            let (size, label) = match filter {
                0 => (w * h * tpixel, "zlib"),
                1 => {
                    let colours = u64::from(rd.read_u8().await.map_err(rerr)?) + 1;
                    skip(rd, colours * tpixel).await?;
                    let size = if colours == 2 {
                        w.div_ceil(8) * h
                    } else {
                        w * h
                    };
                    (size, "palette")
                }
                2 => (w * h * tpixel, "gradient"),
                other => return Err(format!("Tight filter {other}")),
            };
            if size < 12 {
                skip(rd, size).await?;
            } else {
                let len = compact_len(rd).await?;
                skip(rd, len).await?;
            }
            Ok(label)
        }
    }
}

/// Tight's compact length: 1 to 3 bytes, 7 bits each, low bits first.
async fn compact_len(rd: &mut Rd) -> Result<u64, String> {
    let mut len = 0u64;
    for i in 0..3 {
        let b = rd.read_u8().await.map_err(rerr)?;
        let bits = if i == 2 {
            u64::from(b)
        } else {
            u64::from(b & 0x7f)
        };
        len |= bits << (7 * i);
        if i == 2 || b & 0x80 == 0 {
            break;
        }
    }
    Ok(len)
}

fn rerr(e: io::Error) -> String {
    format!("read failed: {e}")
}

async fn skip(rd: &mut Rd, n: u64) -> Result<(), String> {
    let copied = tokio::io::copy(&mut (&mut *rd).take(n), &mut tokio::io::sink())
        .await
        .map_err(rerr)?;
    if copied < n {
        return Err("read failed: the connection ended mid-message".into());
    }
    Ok(())
}

/// Whatever arrives within a second, up to [`DUMP_LIMIT`] bytes, in hex.
async fn dump(rd: &mut Rd) -> String {
    let mut out = Vec::new();
    let mut buf = [0u8; 256];
    while out.len() < DUMP_LIMIT {
        match tokio::time::timeout(Duration::from_secs(1), rd.read(&mut buf)).await {
            Ok(Ok(n)) if n > 0 => out.extend_from_slice(&buf[..n]),
            _ => break,
        }
    }
    out.truncate(DUMP_LIMIT);
    if out.is_empty() {
        return "(nothing)".into();
    }
    out.chunks(16)
        .enumerate()
        .map(|(i, row)| {
            let hex: Vec<String> = row.iter().map(|b| format!("{b:02x}")).collect();
            format!("{:06x}  {}", i * 16, hex.join(" "))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use halo_vnc_testserver::{TestVncConfig, TestVncServer};

    fn reader(bytes: Vec<u8>) -> Rd {
        let (ours, mut theirs) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            theirs.write_all(&bytes).await.unwrap();
        });
        let stream: Box<dyn VncStream> = Box::new(ours);
        BufReader::new(tokio::io::split(stream).0)
    }

    #[test]
    fn capture_changes_only_default_preferences() {
        let mut setup = Setup {
            depth: 16,
            pipeline: 3,
            early: true,
            auto: Some(123),
            ..Setup::baseline("custom")
        };
        let capture = setup.for_capture();
        assert_eq!(capture.prefer[0], APPLE_1000);
        setup.prefer = capture.prefer.clone();
        assert_eq!(capture, setup);
        setup.prefer = vec![ENC_TIGHT];
        assert_eq!(setup.for_capture(), setup);
    }

    async fn probe_wire(wire: &[u8], setup: &Setup, dir: Option<&Path>) -> (Stats, Vec<u8>) {
        let (ours, mut theirs) = tokio::io::duplex(4096);
        theirs.write_all(wire).await.unwrap();
        theirs.shutdown().await.unwrap();
        let stats = run(
            Box::new(ours),
            (80, 60),
            setup,
            None,
            Duration::from_secs(1),
            dir,
        )
        .await;
        let mut sent = Vec::new();
        theirs.read_to_end(&mut sent).await.unwrap();
        (stats, sent)
    }

    #[tokio::test]
    async fn first_pushed_resize_requests_full_screen_and_rearms() {
        let mut setup = Setup::baseline("pushed");
        setup.auto = Some(123);
        for (enc, w) in [
            (m::ENC_DESKTOP_SIZE, 90),
            (m::ENC_EXTENDED_DESKTOP_SIZE, 80),
        ] {
            let mut wire = m::update_header(1);
            wire.extend(m::rect_header(0, 0, w, 60, enc));
            if enc == m::ENC_EXTENDED_DESKTOP_SIZE {
                wire.extend([0; 4]);
            }
            let (stats, sent) = probe_wire(&wire, &setup, None).await;
            assert_eq!(stats.screen, (w, 60));
            let mut expected = m::set_pixel_format(&setup.format());
            expected.extend(m::set_encodings(&setup.encodings()));
            for width in [80, w] {
                expected.extend(m::update_request(false, 0, 0, width, 60));
                expected.extend(apple::auto_framebuffer_update(123, width, 60));
            }
            assert_eq!(sent, expected);
        }
    }

    #[tokio::test]
    async fn oversized_rectangles_fail_before_reading_the_body() {
        for (enc, width, reason) in [
            (m::ENC_RAW, u16::MAX, "outside the desktop"),
            (m::ENC_ZRLE, 80, "body too large"),
        ] {
            let mut wire = m::update_header(1);
            wire.extend(m::rect_header(0, 0, width, 60, enc));
            wire.extend((MAX_BODY as u32 + 1).to_be_bytes());
            let (stats, _) = probe_wire(&wire, &Setup::baseline("limits"), None).await;
            assert!(stats.end.contains(reason), "{}", stats.end);
            let (ours, mut theirs) = tokio::io::duplex(4096);
            theirs.write_all(&wire).await.unwrap();
            theirs.shutdown().await.unwrap();
            let dir = std::env::temp_dir().join(format!("probe-limits-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let error = record_zrle(Box::new(ours), (80, 60), None, &dir, Duration::from_secs(1))
                .await
                .unwrap_err();
            std::fs::remove_dir_all(dir).unwrap();
            assert!(error.contains(reason), "{error}");
        }
    }

    #[tokio::test]
    async fn capture_reports_both_missing_outputs() {
        let dir = std::env::temp_dir().join(format!("probe-output-{}", std::process::id()));
        for file in ["raw.bin", "index.tsv"] {
            std::fs::create_dir_all(dir.join(file)).unwrap();
        }
        let (stats, _) = probe_wire(&[m::S_BELL], &Setup::baseline("capture"), Some(&dir)).await;
        std::fs::remove_dir_all(dir).unwrap();
        for detail in ["partial capture", "raw.bin", "index.tsv"] {
            assert!(stats.end.contains(detail), "{}", stats.end);
        }
    }

    #[tokio::test]
    async fn tee_write_failure_is_retained_without_losing_input() {
        let (ours, mut theirs) = tokio::io::duplex(16);
        theirs.write_all(&[m::S_BELL]).await.unwrap();
        let mut stream = Counting {
            inner: Box::new(ours),
            read: Arc::new(AtomicU64::new(0)),
            tee: Some(std::fs::File::open(std::env::current_exe().unwrap()).unwrap()),
            tee_error: Arc::new(OnceLock::new()),
        };
        assert_eq!(stream.read_u8().await.unwrap(), m::S_BELL);
        assert!(stream.tee_error.get().is_some());
        assert!(stream.tee.is_none());
    }

    #[test]
    fn options_build_a_setup() {
        let args = [
            "--encodings",
            "7, 16",
            "--depth",
            "16",
            "--pipeline",
            "3",
            "--early",
            "--seconds",
            "4",
        ];
        let opts = parse_args(args.iter().map(|s| s.to_string()));
        assert_eq!(opts.setup.prefer, [7, 16]);
        assert_eq!(opts.setup.encodings(), [7, 16, 1, 0, -239, -223, -308]);
        assert_eq!(opts.setup.format(), RGB565);
        assert_eq!(
            (opts.setup.pipeline, opts.setup.early, opts.seconds),
            (3, true, 4)
        );
        assert!(!opts.sweep);
        assert_eq!(Setup::baseline("x").encodings(), m::CLIENT_ENCODINGS);
    }

    #[test]
    fn pushed_updates_are_armed_with_sixteen_bytes() {
        // Apple message 9 layout from zdesk’s src/vnc_apple.rs (MIT), see the spike note.
        let msg = apple::auto_framebuffer_update(33_333, 1920, 1080);
        assert_eq!(
            msg,
            [9, 0, 0, 1, 0, 0, 0x82, 0x35, 0, 0, 0, 0, 0x07, 0x80, 0x04, 0x38]
        );
        let opts = parse_args(["--auto", "0"].iter().map(|s| s.to_string()));
        assert_eq!(opts.setup.auto, Some(0));
    }

    #[test]
    fn the_sweep_starts_with_one_late_zrle_request() {
        let s = sweep();
        assert_eq!(s[0].encodings(), m::CLIENT_ENCODINGS);
        assert_eq!((s[0].depth, s[0].pipeline, s[0].early), (24, 1, false));
        assert!(s.iter().any(|s| s.prefer.contains(&jpeg_quality(5))));
    }

    #[tokio::test]
    async fn tight_rectangles_are_read_to_their_end() {
        let mut wire = vec![0x80, 1, 2, 3]; // fill
        wire.extend([0x90, 0x82, 0x01]); // JPEG, 130 bytes
        wire.extend([0u8; 130]);
        wire.extend([0x40, 1, 1, 9, 9, 9, 8, 8, 8]); // palette of 2, 4x2: 2 bytes raw
        wire.extend([0xaa, 0x55]);
        wire.extend([0x00, 5]); // copy, 4x2x3 = 24 bytes, zlib of 5
        wire.extend([0u8; 5]);
        wire.push(0xee);
        let mut rd = reader(wire);
        assert_eq!(skip_tight(&mut rd, 4, 2, 3).await.unwrap(), "fill");
        assert_eq!(skip_tight(&mut rd, 4, 2, 3).await.unwrap(), "jpeg");
        assert_eq!(skip_tight(&mut rd, 4, 2, 3).await.unwrap(), "palette");
        assert_eq!(skip_tight(&mut rd, 4, 2, 3).await.unwrap(), "zlib");
        assert_eq!(rd.read_u8().await.unwrap(), 0xee);
    }

    #[tokio::test]
    async fn hextile_rectangles_are_read_to_their_end() {
        // 20x16: two tiles, 16x16 and 4x16, at 2 bytes a pixel.
        let mut wire = vec![2 | 8 | 16, 0, 0, 2]; // background, 2 coloured subrects
        wire.extend([0u8; 8]);
        wire.push(1); // raw 4x16
        wire.extend([0u8; 4 * 16 * 2]);
        wire.push(0xee);
        let mut rd = reader(wire);
        skip_hextile(&mut rd, 20, 16, 2).await.unwrap();
        assert_eq!(rd.read_u8().await.unwrap(), 0xee);
    }

    #[tokio::test]
    async fn compact_lengths_take_one_to_three_bytes() {
        let mut rd = reader(vec![0x05, 0x82, 0x01, 0xff, 0xff, 0x03]);
        assert_eq!(compact_len(&mut rd).await.unwrap(), 5);
        assert_eq!(compact_len(&mut rd).await.unwrap(), 130);
        assert_eq!(compact_len(&mut rd).await.unwrap(), 0xffff);
    }

    async fn measure(setup: Setup) -> Stats {
        let server = Arc::new(TestVncServer::start(TestVncConfig::default()).await);
        let hs = connect(&ConnectParams::new("127.0.0.1", server.port()))
            .await
            .unwrap();
        let authed = hs.auth_ard("halo", "halo-test").await.unwrap();
        let size = (authed.width, authed.height);
        let painting = tokio::spawn({
            let server = server.clone();
            async move {
                for i in (0u8..=u8::MAX).cycle() {
                    server.fill(0, 0, 320, 200, [i, i.wrapping_mul(3), 0]);
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        });
        let stats = run(
            authed.into_stream(),
            size,
            &setup,
            None,
            Duration::from_secs(2),
            None,
        )
        .await;
        painting.abort();
        stats
    }

    #[tokio::test]
    async fn measures_updates_from_the_test_server() {
        let stats = measure(Setup::baseline("baseline")).await;
        assert_eq!(stats.end, "time is up", "{}", stats.detail());
        assert!(stats.first.is_some(), "{}", stats.detail());
        assert!(stats.updates >= 5, "{}", stats.detail());
        assert!(stats.bytes > stats.first_bytes, "{}", stats.detail());
        assert!(stats.encodings.contains_key("ZRLE"), "{}", stats.detail());
        assert!(
            stats.decoded > 0 && stats.not_decoded == 0,
            "{}",
            stats.detail()
        );
        assert!(stats.coverage() > 50.0, "{}", stats.detail());
        assert!(table(&[("baseline".into(), stats)]).contains("ZRLE×"));
    }

    #[tokio::test]
    async fn keeps_several_requests_outstanding() {
        let mut setup = Setup::baseline("pipelined");
        setup.pipeline = 3;
        setup.early = true;
        let (ours, mut peer) = tokio::io::duplex(4096);
        let probe = run(
            Box::new(ours),
            (80, 60),
            &setup,
            None,
            Duration::from_secs(2),
            None,
        );
        let server = async {
            let mut initial = m::set_pixel_format(&setup.format());
            initial.extend(m::set_encodings(&setup.encodings()));
            initial.extend(m::update_request(false, 0, 0, 80, 60));
            let mut received = vec![0; initial.len()];
            peer.read_exact(&mut received).await.unwrap();
            assert_eq!(received, initial);
            peer.write_all(&m::update_header(0)).await.unwrap();

            // Withhold the next update until all three requests are on the wire.
            let request = m::update_request(true, 0, 0, 80, 60);
            received.resize(request.len(), 0);
            for _ in 0..3 {
                peer.read_exact(&mut received).await.unwrap();
                assert_eq!(received, request);
            }
            peer.write_all(&m::update_header(1)).await.unwrap();
            // Early polling replenishes the pipeline before the rectangle arrives.
            peer.read_exact(&mut received).await.unwrap();
            assert_eq!(received, request);
            peer.write_all(&m::rect_header(0, 0, 1, 1, m::ENC_RAW))
                .await
                .unwrap();
            peer.write_all(&[0; 4]).await.unwrap();
            peer.shutdown().await.unwrap();
            assert_eq!(peer.read(&mut received).await.unwrap(), 0, "extra requests");
        };
        let (stats, ()) = tokio::join!(probe, server);
        assert_eq!(stats.updates, 1, "{}", stats.detail());
    }

    /// What a Mac on macOS 26 sent after an encoding-1000 rectangle header
    /// at 0,0 1695x3: its data, then a second one-rectangle update at
    /// 1772,0 148x151.
    const MAC_1000: [&str; 20] = [
        "0000000f78da62601805a36060000000",
        "00ffff0000000106ec00000094009700",
        "0003e80000010d1a4280314040a18181",
        "a1d181a941238489430024f44120a181",
        "81f1f003f60335356c12062021068682",
        "0606e63605961417073e8810f3858a3e",
        "45a626050e90900c44282072b63143c3",
        "01b6032c15dc32050c0e0c8c9f047c27",
        "0631341e603fc093232995c1b0808191",
        "49c06dc2348686049e04093679b10b10",
        "21e789320c2d0a3c29066e5293278034",
        "320938cee661685bc09b929163001462",
        "000bf5f130341f606fa8b350b8386138",
        "4687a7ca2a34b0c053656a282a08c02a",
        "34095323914258cc1a14425e984ef523",
        "4ac81fd3aca12d144e5815870283379a",
        "10303db1a105ce7f0cf001a88a0b4d15",
        "d142dc98366211225be3a8d0a012e21d",
        "99427c98c977546854685488ba420000",
        "0000ffff",
    ];

    #[tokio::test]
    async fn reads_and_saves_apples_encoding_1000() {
        let dir = std::env::temp_dir().join(format!("screen-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut wire = m::update_header(1);
        wire.extend(m::rect_header(0, 0, 1695, 3, APPLE_1000));
        for line in MAC_1000 {
            wire.extend(
                (0..line.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&line[i..i + 2], 16).unwrap()),
            );
        }
        wire.push(m::S_BELL);
        let (ours, mut theirs) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            theirs.write_all(&wire).await.unwrap();
            // Read what the client sends until it hangs up.
            let mut sink = [0u8; 1024];
            while matches!(theirs.read(&mut sink).await, Ok(n) if n > 0) {}
        });
        let setup = sweep().pop().unwrap();
        let stats = run(
            Box::new(ours),
            (1920, 1080),
            &setup,
            None,
            Duration::from_millis(300),
            Some(&dir),
        )
        .await;
        assert_eq!(stats.end, "time is up", "{}", stats.detail());
        assert_eq!(stats.encodings.get("1000"), Some(&2), "{}", stats.detail());
        let index = std::fs::read_to_string(dir.join("index.tsv")).unwrap();
        assert!(
            index.contains("\t1000\t0\t0\t1695\t3\t15\t636\t"),
            "{index}"
        );
        assert!(
            index.contains("\t1000\t1772\t0\t148\t151\t269\t2869\t"),
            "{index}"
        );
        let piece = std::fs::read(dir.join("00002_1000_1772_0_148x151.bin")).unwrap();
        assert_eq!(piece.len(), 2869);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
