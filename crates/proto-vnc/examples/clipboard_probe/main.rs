//! Probes how a VNC server, mainly Apple's Screen Sharing, carries the
//! clipboard:
//!
//! `cargo run -p halo-proto-vnc --example clipboard_probe -- [options] | tee probe.log`
//!
//! It signs in, asks for screen updates like Halo does, sends a marker as
//! ClientCutText, and logs every message the server sends. Updates are only
//! counted; clipboard text is printed in full; a message or encoding the probe
//! doesn't know is dumped in hex, and the probe stops there, since it can't
//! tell where that message ends.
//!
//! While it runs, copy text on the remote Mac to see whether anything arrives,
//! and type a line here (then Return) to send it as clipboard text, then try
//! pasting on the Mac.
//!
//! Options:
//! - `--apple889`: speak Apple's own revision, RFB 003.889, as Apple's viewer
//!   does, and start the Mac watching its pasteboard (see `apple.rs`). The Mac
//!   then says when its pasteboard changes, the probe fetches it and prints its
//!   flavors, and the marker and typed lines go to the Mac's pasteboard in
//!   Apple's format. Needs `HALO_VNC_USER`.
//! - `--apple`: also offer Apple's registered encodings (1000–1002, 1011,
//!   1100–1105), in case one of them turns on the Mac's clipboard channel.
//! - `--encodings 1104,1105`: offer these extra encodings (repeatable).
//! - `--extended-clipboard`: also offer the Extended Clipboard pseudo-encoding.
//! - `--utf8`: send clipboard text as UTF-8 instead of Latin-1.
//! - `--seconds N`: how long to listen (default 60).
//! - `--env PATH`: where the sign-in comes from (default
//!   `~/.config/halo-spikes/.env`).
//!
//! The `.env` holds `HALO_VNC_HOST`, optionally `HALO_VNC_PORT` (5900),
//! `HALO_VNC_USER` and `HALO_VNC_PASSWORD`. With a user, the probe signs in as
//! Apple Remote Desktop (type 30); without one, with the VNC password (type 2),
//! or with none (type 1). No secret is typed or printed. Clipboard text from
//! the remote is printed, so copy nothing secret there while it runs.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod apple;

use halo_proto_vnc::messages as m;
use halo_proto_vnc::{connect, ConnectParams, VncStream};
use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::mpsc;

/// Apple's encoding numbers in the IANA RFB registry. Undocumented.
const APPLE_ENCODINGS: [i32; 10] = [1000, 1001, 1002, 1011, 1100, 1101, 1102, 1103, 1104, 1105];
/// Apple: the signed-in user's name and 32×32 picture. Seen on macOS 15:
/// u16 name length, the name, u32 zlib length, u32 (6 seen), then zlib of
/// 32×32 RGBA.
const APPLE_USER: i32 = 1102;
/// Apple: the display layout and pixel format, a u16 length and that many bytes.
const APPLE_DISPLAYS: i32 = 1105;
/// Apple's other metadata rectangles that start with a u16 length: vendor
/// keysyms (0x453), keyboard source (0x455) and device information (0x456).
const APPLE_COUNTED: [i32; 3] = [0x453, 0x455, 0x456];
/// Apple: the cursor's position, with no payload.
const APPLE_CURSOR_POS: i32 = 0x44c;
/// Extended Clipboard pseudo-encoding (0xC0A1E5CE).
const EXTENDED_CLIPBOARD: i32 = 0xC0A1_E5CEu32 as i32;
/// Bytes of an unknown message to dump.
const DUMP_LIMIT: usize = 4096;
/// Clipboard text longer than this is read but not printed in full.
const PRINT_LIMIT: usize = 4096;

#[derive(Debug, Clone)]
struct Opts {
    extra: Vec<i32>,
    utf8: bool,
    apple889: bool,
    seconds: u64,
    env: Option<PathBuf>,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            extra: Vec::new(),
            utf8: false,
            apple889: false,
            seconds: 60,
            env: None,
        }
    }
}

fn parse_args(args: impl Iterator<Item = String>) -> Opts {
    let mut opts = Opts::default();
    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--apple" => opts.extra.extend(APPLE_ENCODINGS),
            "--extended-clipboard" => opts.extra.push(EXTENDED_CLIPBOARD),
            "--utf8" => opts.utf8 = true,
            "--apple889" => opts.apple889 = true,
            "--encodings" => {
                let list = args
                    .next()
                    .expect("--encodings needs a list like 1104,1105");
                for e in list.split(',') {
                    opts.extra
                        .push(e.trim().parse().expect("encodings are whole numbers"));
                }
            }
            "--seconds" => {
                opts.seconds = args
                    .next()
                    .and_then(|s| s.parse().ok())
                    .expect("--seconds needs a number");
            }
            "--env" => opts.env = Some(args.next().expect("--env needs a path").into()),
            other => panic!("unknown argument {other}"),
        }
    }
    opts.extra.dedup();
    opts
}

fn env_file(path: Option<&PathBuf>) -> BTreeMap<String, String> {
    let path = path.cloned().unwrap_or_else(|| {
        let home = std::env::var("HOME").expect("HOME");
        format!("{home}/.config/halo-spikes/.env").into()
    });
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!(
            "{} with HALO_VNC_HOST (see the probe's doc)",
            path.display()
        )
    });
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().trim_matches('"').to_owned()))
        .collect()
}

/// Where log lines go: stdout from `main`, a buffer in the test.
type Log = Arc<dyn Fn(String) + Send + Sync>;

#[tokio::main]
async fn main() {
    let opts = parse_args(std::env::args().skip(1));
    let env = env_file(opts.env.as_ref());
    let host = env
        .get("HALO_VNC_HOST")
        .expect("HALO_VNC_HOST missing from the .env");
    let port = env
        .get("HALO_VNC_PORT")
        .and_then(|p| p.parse().ok())
        .unwrap_or(5900);
    let user = env.get("HALO_VNC_USER").filter(|u| !u.is_empty());
    let password = env
        .get("HALO_VNC_PASSWORD")
        .map(String::as_str)
        .unwrap_or("");

    let start = Instant::now();
    let log: Log = Arc::new(move |line| {
        println!("{:>8.3}  {line}", start.elapsed().as_secs_f64());
    });

    let (stream, size) = if opts.apple889 {
        let user = user.expect("--apple889 needs HALO_VNC_USER");
        let (stream, init, banner) = apple::sign_in(host, port, user, password)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        log(format!(
            "connected to {host}:{port} ({banner}), answered RFB 003.889, signed in with type 30"
        ));
        log(format!(
            "ServerInit: {}x{} {:?}, flags {:?}",
            init.width, init.height, init.name, init.flags
        ));
        let takes = |kind: u8| match init.accepts(kind) {
            Some(true) => "yes",
            Some(false) => "no",
            None => "unknown (no extended ServerInit)",
        };
        log(format!(
            "the Mac accepts ViewerInfo: {}, SetMode: {}, AutoPasteboard: {}, fetch: {}, pasteboard: {}",
            takes(apple::VIEWER_INFO),
            takes(apple::SET_MODE),
            takes(apple::AUTO_PASTEBOARD),
            takes(apple::FETCH),
            takes(apple::PASTEBOARD),
        ));
        (stream, (init.width, init.height))
    } else {
        sign_in_38(host, port, user, password, &log).await
    };
    listen(stream, size, &opts, log).await;
}

/// Standard RFB 3.8, as Halo speaks it today.
async fn sign_in_38(
    host: &str,
    port: u16,
    user: Option<&String>,
    password: &str,
    log: &Log,
) -> (Box<dyn VncStream>, (u16, u16)) {
    let hs = connect(&ConnectParams::new(host.to_owned(), port))
        .await
        .expect("connect");
    let offered = hs.offered().to_vec();
    log(format!(
        "connected to {host}:{port}; security types offered {offered:?}"
    ));
    let authed = if let (Some(user), true) = (user, offered.contains(&m::SEC_ARD)) {
        log("signing in with Apple Remote Desktop (type 30)".into());
        hs.auth_ard(user, password).await
    } else if offered.contains(&m::SEC_VNC) && !password.is_empty() {
        log("signing in with a VNC password (type 2)".into());
        hs.auth_vnc(password).await
    } else {
        log("signing in with no password (type 1)".into());
        hs.auth_none().await
    }
    .expect("sign in");
    log(format!(
        "signed in: {}x{} \"{}\"",
        authed.width, authed.height, authed.name
    ));
    let size = (authed.width, authed.height);
    (authed.into_stream(), size)
}

async fn listen(stream: Box<dyn VncStream>, size: (u16, u16), opts: &Opts, log: Log) {
    // Lines typed here go to the remote clipboard.
    let (lines_tx, lines) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if lines_tx.send(line).is_err() {
                break;
            }
        }
    });
    log(format!(
        "listening for {} s. Copy text on the remote now; type a line and press Return to send it as clipboard text.",
        opts.seconds
    ));
    let summary = probe(stream, size, opts, lines, log.clone()).await;
    log(summary);
    // The stdin thread may still be blocked on a read.
    std::process::exit(0);
}

/// Runs the probe until `opts.seconds` pass or the connection ends. A
/// one-line summary.
async fn probe(
    stream: Box<dyn VncStream>,
    size: (u16, u16),
    opts: &Opts,
    lines: mpsc::UnboundedReceiver<String>,
    log: Log,
) -> String {
    let (rd, wr) = tokio::io::split(stream);
    let mut seen = Seen::default();
    // Messages the reader wants sent, such as a pasteboard fetch.
    let (raw_tx, raw) = mpsc::unbounded_channel();
    let deadline = tokio::time::sleep(Duration::from_secs(opts.seconds));
    let end = tokio::select! {
        r = read_loop(rd, &mut seen, &raw_tx, &log) => match r {
            Ok(()) => "the server closed the connection".to_owned(),
            Err(e) => e,
        },
        r = write_loop(wr, size, opts, lines, raw, &log) => match r {
            Ok(()) => "stopped writing".to_owned(),
            Err(e) => format!("write failed: {e}"),
        },
        _ = deadline => "time is up".to_owned(),
    };
    format!(
        "done ({end}). Updates {}, rectangles by encoding {:?}, server clipboard messages {}, Apple pasteboard changes {} and archives {}, bells {}",
        seen.updates, seen.encodings, seen.cut_texts, seen.pasteboard_changes, seen.archives, seen.bells
    )
}

async fn write_loop(
    mut wr: WriteHalf<Box<dyn VncStream>>,
    (w, h): (u16, u16),
    opts: &Opts,
    mut lines: mpsc::UnboundedReceiver<String>,
    mut raw: mpsc::UnboundedReceiver<Vec<u8>>,
    log: &Log,
) -> std::io::Result<()> {
    if opts.apple889 {
        // In this order, before anything else (Apple's viewer's prelude).
        let mut prelude = apple::viewer_info().to_vec();
        prelude.extend(apple::set_mode_control());
        prelude.extend(apple::auto_pasteboard_start());
        wr.write_all(&prelude).await?;
        log("sent ViewerInfo, SetMode(control) and AutoPasteboard(start)".into());
    }
    let mut encodings = m::CLIENT_ENCODINGS.to_vec();
    encodings.extend(&opts.extra);
    log(format!("offering encodings {encodings:?}"));
    let mut setup = m::set_pixel_format(&m::PixelFormat::BGRX);
    setup.extend(m::set_encodings(&encodings));
    setup.extend(m::update_request(false, 0, 0, w, h));
    wr.write_all(&setup).await?;

    let marker = format!(
        "halo-probe {}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    );
    let mut marker = Some(marker);
    let mut stdin_open = true;
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.tick().await;
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if let Some(text) = marker.take() {
                    send_cut_text(&mut wr, &text, opts, log).await?;
                }
                wr.write_all(&m::update_request(true, 0, 0, w, h)).await?;
            }
            line = lines.recv(), if stdin_open => match line {
                Some(text) => send_cut_text(&mut wr, &text, opts, log).await?,
                // Stdin closed: stop reading it and keep listening.
                None => stdin_open = false,
            },
            msg = raw.recv() => if let Some(msg) = msg {
                wr.write_all(&msg).await?;
            },
        }
    }
}

async fn send_cut_text(
    wr: &mut WriteHalf<Box<dyn VncStream>>,
    text: &str,
    opts: &Opts,
    log: &Log,
) -> std::io::Result<()> {
    if opts.apple889 {
        log(format!(
            "sent Apple pasteboard (0x1f) {text:?}: paste on the remote to check"
        ));
        return wr.write_all(&apple::send_text(1, text)).await;
    }
    let utf8 = opts.utf8;
    let msg = if utf8 {
        let mut msg = vec![m::C_CUT_TEXT, 0, 0, 0];
        msg.extend_from_slice(&(text.len() as u32).to_be_bytes());
        msg.extend_from_slice(text.as_bytes());
        msg
    } else {
        m::client_cut_text(text)
    };
    log(format!(
        "sent ClientCutText ({}) {text:?}: paste on the remote to check",
        if utf8 { "UTF-8" } else { "Latin-1" }
    ));
    wr.write_all(&msg).await
}

#[derive(Debug, Default)]
struct Seen {
    updates: u64,
    encodings: BTreeMap<i32, u64>,
    cut_texts: u64,
    pasteboard_changes: u64,
    archives: u64,
    bells: u64,
}

type Rd = ReadHalf<Box<dyn VncStream>>;

/// Reads server messages until the connection ends (`Ok`) or the probe can't
/// go on (`Err` with why).
async fn read_loop(
    mut rd: Rd,
    seen: &mut Seen,
    raw: &mpsc::UnboundedSender<Vec<u8>>,
    log: &Log,
) -> Result<(), String> {
    loop {
        let ty = match rd.read_u8().await {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(format!("read failed: {e}")),
        };
        let r = match ty {
            m::S_UPDATE => read_update(&mut rd, seen, log).await,
            m::S_COLOUR_MAP => {
                let mut head = [0u8; 5];
                rd.read_exact(&mut head).await.map_err(io)?;
                let n = u64::from(u16::from_be_bytes([head[3], head[4]]));
                skip(&mut rd, n * 6).await?;
                log(format!("SetColourMapEntries ({n} colours)"));
                Ok(())
            }
            m::S_BELL => {
                seen.bells += 1;
                log("Bell".into());
                Ok(())
            }
            m::S_CUT_TEXT => read_cut_text(&mut rd, seen, log).await,
            apple::MISC_STATUS => read_misc_status(&mut rd, seen, raw, log).await,
            apple::PASTEBOARD => read_pasteboard(&mut rd, seen, log).await,
            other => {
                let dump = dump(&mut rd).await;
                Err(format!(
                    "unknown server message type {other} (0x{other:02x}); the bytes after it:\n{dump}"
                ))
            }
        };
        if let Err(e) = r {
            log(e.clone());
            return Err(e);
        }
    }
}

async fn read_update(rd: &mut Rd, seen: &mut Seen, log: &Log) -> Result<(), String> {
    seen.updates += 1;
    rd.read_u8().await.map_err(io)?;
    let rects = rd.read_u16().await.map_err(io)?;
    for _ in 0..rects {
        let mut head = [0u8; 12];
        rd.read_exact(&mut head).await.map_err(io)?;
        let be = |i: usize| u64::from(u16::from_be_bytes([head[i], head[i + 1]]));
        let (x, y, w, h) = (be(0), be(2), be(4), be(6));
        let enc = i32::from_be_bytes([head[8], head[9], head[10], head[11]]);
        let count = seen.encodings.entry(enc).or_default();
        *count += 1;
        let standard = [m::ENC_RAW, m::ENC_COPYRECT, m::ENC_ZRLE].contains(&enc);
        if *count == 1 || !standard {
            log(format!("update rectangle {x},{y} {w}x{h} encoding {enc}"));
        }
        match enc {
            m::ENC_RAW => skip(rd, w * h * 4).await?,
            m::ENC_COPYRECT => skip(rd, 4).await?,
            m::ENC_ZRLE => {
                let len = rd.read_u32().await.map_err(io)?;
                skip(rd, u64::from(len)).await?;
            }
            m::ENC_CURSOR => skip(rd, w * h * 4 + w.div_ceil(8) * h).await?,
            m::ENC_DESKTOP_SIZE => {}
            m::ENC_EXTENDED_DESKTOP_SIZE => {
                let screens = rd.read_u8().await.map_err(io)?;
                skip(rd, 3 + u64::from(screens) * 16).await?;
            }
            APPLE_USER => {
                let n = rd.read_u16().await.map_err(io)?;
                let mut name = vec![0u8; usize::from(n)];
                rd.read_exact(&mut name).await.map_err(io)?;
                let zlen = rd.read_u32().await.map_err(io)?;
                let unknown = rd.read_u32().await.map_err(io)?;
                skip(rd, u64::from(zlen)).await?;
                log(format!(
                    "  Apple user {:?}, picture {zlen} bytes compressed, then {unknown}",
                    String::from_utf8_lossy(&name)
                ));
            }
            APPLE_DISPLAYS => {
                let n = rd.read_u16().await.map_err(io)?;
                let mut body = vec![0u8; usize::from(n)];
                rd.read_exact(&mut body).await.map_err(io)?;
                log(format!("  Apple displays, {n} bytes:\n{}", hex(&body)));
            }
            APPLE_CURSOR_POS => {}
            e if APPLE_COUNTED.contains(&e) => {
                let n = rd.read_u16().await.map_err(io)?;
                let mut body = vec![0u8; usize::from(n)];
                rd.read_exact(&mut body).await.map_err(io)?;
                log(format!("  {n} bytes:\n{}", hex(&body)));
            }
            other => {
                let dump = dump(rd).await;
                return Err(format!(
                    "unknown encoding {other} in a {w}x{h} rectangle at {x},{y}; the bytes after its header:\n{dump}"
                ));
            }
        }
    }
    Ok(())
}

async fn read_cut_text(rd: &mut Rd, seen: &mut Seen, log: &Log) -> Result<(), String> {
    seen.cut_texts += 1;
    let mut pad = [0u8; 3];
    rd.read_exact(&mut pad).await.map_err(io)?;
    let len = rd.read_i32().await.map_err(io)?;
    // Extended Clipboard sends a negative length.
    let n = len.unsigned_abs() as usize;
    if n > 64 * 1024 * 1024 {
        return Err(format!("ServerCutText of {n} bytes: too large to read"));
    }
    let mut body = vec![0u8; n];
    rd.read_exact(&mut body).await.map_err(io)?;
    if len < 0 {
        log(format!(
            "ServerCutText, Extended Clipboard, {n} bytes:\n{}",
            hex(&body[..n.min(PRINT_LIMIT)])
        ));
        return Ok(());
    }
    let shown = &body[..n.min(PRINT_LIMIT)];
    let as_utf8 = String::from_utf8_lossy(shown);
    let as_latin1 = m::from_latin1(shown);
    let mut line = format!("ServerCutText, {n} bytes: {as_latin1:?}");
    if as_utf8 != as_latin1 {
        line.push_str(&format!(" (as UTF-8: {as_utf8:?})"));
    }
    if n > PRINT_LIMIT {
        line.push_str(" (cut short)");
    }
    log(line);
    Ok(())
}

/// Apple's MiscStatus: a pad byte, a u16 length, then a u16 version and a
/// u16 command. On a pasteboard change, asks for the pasteboard.
async fn read_misc_status(
    rd: &mut Rd,
    seen: &mut Seen,
    raw: &mpsc::UnboundedSender<Vec<u8>>,
    log: &Log,
) -> Result<(), String> {
    rd.read_u8().await.map_err(io)?;
    let len = rd.read_u16().await.map_err(io)?;
    let mut body = vec![0u8; usize::from(len)];
    rd.read_exact(&mut body).await.map_err(io)?;
    let command = body.get(2..4).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let meaning = match command {
        Some(1) => "the Mac's user ended the session",
        Some(apple::PASTEBOARD_CHANGED) => "the Mac's pasteboard changed",
        Some(3) => "the Mac wants data for a promised flavor",
        Some(4) => "heartbeat",
        Some(5) => "displays asleep",
        Some(6) => "displays awake",
        Some(9) => "control allowed",
        Some(10) => "observe only",
        Some(11) => "pointer hidden",
        Some(12) => "pointer shown",
        Some(17) => "the Mac's user session changed",
        _ => "unknown",
    };
    log(format!(
        "MiscStatus command {command:?} ({meaning}), body {}",
        hex(&body)
    ));
    if command == Some(apple::PASTEBOARD_CHANGED) {
        seen.pasteboard_changes += 1;
        let _ = raw.send(apple::fetch(seen.pasteboard_changes as u32).to_vec());
        log("asked for the Mac's pasteboard (fetch 0x0b)".into());
    }
    Ok(())
}

/// Apple's pasteboard archive: 15 more header bytes (pad, promises flag, pad,
/// the fetch's id, uncompressed and compressed sizes), then zlib.
async fn read_pasteboard(rd: &mut Rd, seen: &mut Seen, log: &Log) -> Result<(), String> {
    seen.archives += 1;
    let mut head = [0u8; 15];
    rd.read_exact(&mut head).await.map_err(io)?;
    let be = |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
    let (id, size, clen) = (be(3), be(7), be(11));
    if size > apple::MAX_ARCHIVE || clen > apple::MAX_ARCHIVE {
        return Err(format!(
            "pasteboard archive of {size} bytes ({clen} compressed): too large"
        ));
    }
    let mut compressed = vec![0u8; clen as usize];
    rd.read_exact(&mut compressed).await.map_err(io)?;
    let mut line = format!(
        "Apple pasteboard (0x1f), id {id}, promises {}, {size} bytes ({clen} compressed)",
        head[1] & 1
    );
    match apple::inflate(&compressed, size as usize).and_then(|a| apple::parse_archive(&a)) {
        Ok(items) => {
            for (i, item) in items.iter().enumerate() {
                line.push_str(&format!("\n  item {i}: {} flavors", item.len()));
                for f in item {
                    line.push_str(&format!(
                        "\n    {} ({} bytes, {} tags)",
                        f.name,
                        f.data.len(),
                        f.tags.len()
                    ));
                    if let Some(text) = f.text() {
                        let shown: String = text.chars().take(PRINT_LIMIT).collect();
                        line.push_str(&format!(": {shown:?}"));
                    }
                }
            }
        }
        Err(e) => line.push_str(&format!(
            ": couldn't read it ({e}); the start:\n{}",
            hex(&compressed[..compressed.len().min(256)])
        )),
    }
    log(line);
    Ok(())
}

fn io(e: std::io::Error) -> String {
    format!("read failed: {e}")
}

async fn skip(rd: &mut Rd, mut n: u64) -> Result<(), String> {
    let mut buf = vec![0u8; 64 * 1024];
    while n > 0 {
        let take = n.min(buf.len() as u64) as usize;
        rd.read_exact(&mut buf[..take]).await.map_err(io)?;
        n -= take as u64;
    }
    Ok(())
}

/// Whatever arrives within a second, up to [`DUMP_LIMIT`] bytes, in hex.
async fn dump(rd: &mut Rd) -> String {
    let mut out = Vec::new();
    let mut buf = [0u8; 1024];
    while out.len() < DUMP_LIMIT {
        match tokio::time::timeout(Duration::from_secs(1), rd.read(&mut buf)).await {
            Ok(Ok(n)) if n > 0 => out.extend_from_slice(&buf[..n]),
            _ => break,
        }
    }
    out.truncate(DUMP_LIMIT);
    if out.is_empty() {
        "(nothing)".into()
    } else {
        hex(&out)
    }
}

/// 16 bytes a line: offset, hex, and printable ASCII.
fn hex(bytes: &[u8]) -> String {
    bytes
        .chunks(16)
        .enumerate()
        .map(|(i, row)| {
            let hex: Vec<String> = row.iter().map(|b| format!("{b:02x}")).collect();
            let text: String = row
                .iter()
                .map(|&b| {
                    if (0x20..0x7f).contains(&b) {
                        b as char
                    } else {
                        '.'
                    }
                })
                .collect();
            format!("{:06x}  {:<47}  {text}", i * 16, hex.join(" "))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use halo_vnc_testserver::{TestVncConfig, TestVncServer};
    use std::sync::Mutex;

    #[test]
    fn options_add_encodings() {
        let args = ["--apple", "--encodings", "7, 8", "--utf8", "--seconds", "5"];
        let opts = parse_args(args.iter().map(|s| s.to_string()));
        assert_eq!(opts.extra.len(), APPLE_ENCODINGS.len() + 2);
        assert_eq!(opts.extra[APPLE_ENCODINGS.len()..], [7, 8]);
        assert!(opts.utf8);
        assert_eq!(opts.seconds, 5);
        let opts = parse_args(["--extended-clipboard".to_string()].into_iter());
        assert_eq!(opts.extra, [-1063131698]);
    }

    #[test]
    fn hex_shows_offsets_and_text() {
        assert_eq!(hex(b"AB\x00"), format!("000000  {:<47}  AB.", "41 42 00"));
    }

    #[tokio::test]
    async fn reads_past_apples_user_and_display_rectangles() {
        // The shape a macOS 15 Mac sent once Apple's encodings were offered.
        let mut wire = m::update_header(2);
        wire.extend(m::rect_header(0, 0, 32, 32, APPLE_USER));
        wire.extend([0, 6]);
        wire.extend(b"Hermes");
        wire.extend(3u32.to_be_bytes());
        wire.extend(6u32.to_be_bytes());
        wire.extend([0x78, 0xda, 0x01]);
        wire.extend(m::rect_header(0, 0, 0, 0, APPLE_DISPLAYS));
        wire.extend([0, 4, 0, 5, 7, 0x80]);
        wire.extend(m::server_cut_text("after"));
        let (ours, mut theirs) = tokio::io::duplex(1024);
        theirs.write_all(&wire).await.unwrap();
        drop(theirs);
        let stream: Box<dyn VncStream> = Box::new(ours);
        let (rd, _wr) = tokio::io::split(stream);
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = lines.clone();
        let log: Log = Arc::new(move |l| sink.lock().unwrap().push(l));
        let mut seen = Seen::default();
        let (raw, _) = mpsc::unbounded_channel();
        read_loop(rd, &mut seen, &raw, &log).await.unwrap();
        let lines = lines.lock().unwrap().join("\n");
        assert!(
            lines.contains("Apple user \"Hermes\", picture 3 bytes"),
            "{lines}"
        );
        assert!(lines.contains("Apple displays, 4 bytes"), "{lines}");
        assert!(
            lines.contains("ServerCutText, 5 bytes: \"after\""),
            "{lines}"
        );
        assert_eq!(seen.encodings.get(&APPLE_USER), Some(&1));
    }

    #[tokio::test]
    async fn a_pasteboard_change_is_fetched_and_its_text_printed() {
        let mut wire = vec![apple::MISC_STATUS, 0, 0, 4, 0, 1, 0, 2];
        wire.extend(apple::send_text(1, "from the Mac"));
        let (ours, mut theirs) = tokio::io::duplex(4096);
        theirs.write_all(&wire).await.unwrap();
        drop(theirs);
        let stream: Box<dyn VncStream> = Box::new(ours);
        let (rd, _wr) = tokio::io::split(stream);
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = lines.clone();
        let log: Log = Arc::new(move |l| sink.lock().unwrap().push(l));
        let (raw, mut sent) = mpsc::unbounded_channel();
        let mut seen = Seen::default();
        read_loop(rd, &mut seen, &raw, &log).await.unwrap();
        assert_eq!(sent.try_recv().unwrap(), apple::fetch(1));
        let lines = lines.lock().unwrap().join("\n");
        assert!(lines.contains("the Mac's pasteboard changed"), "{lines}");
        assert!(
            lines.contains("public.utf8-plain-text (12 bytes, 0 tags): \"from the Mac\""),
            "{lines}"
        );
        assert_eq!((seen.pasteboard_changes, seen.archives), (1, 1));
    }

    #[tokio::test]
    async fn dumps_an_unknown_message_and_stops() {
        let (ours, mut theirs) = tokio::io::duplex(1024);
        theirs
            .write_all(&[m::S_BELL, 0x30, 0, 0, 0, 2, b'h', b'i'])
            .await
            .unwrap();
        let stream: Box<dyn VncStream> = Box::new(ours);
        let (rd, _wr) = tokio::io::split(stream);
        let log: Log = Arc::new(|_| {});
        let mut seen = Seen::default();
        let (raw, _) = mpsc::unbounded_channel();
        let err = read_loop(rd, &mut seen, &raw, &log).await.unwrap_err();
        assert_eq!(seen.bells, 1);
        assert!(
            err.contains("unknown server message type 48 (0x30)"),
            "{err}"
        );
        assert!(err.contains("00 00 00 02 68 69"), "{err}");
    }

    #[tokio::test]
    async fn logs_clipboard_both_ways_with_the_test_server() {
        let server = TestVncServer::start(TestVncConfig::default()).await;
        let hs = connect(&ConnectParams::new("127.0.0.1", server.port()))
            .await
            .unwrap();
        let authed = hs.auth_ard("halo", "halo-test").await.unwrap();
        let size = (authed.width, authed.height);
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = lines.clone();
        let log: Log = Arc::new(move |l| sink.lock().unwrap().push(l));
        let (tx, rx) = mpsc::unbounded_channel();
        tx.send("typed here".to_owned()).unwrap();
        let opts = Opts {
            seconds: 3,
            ..Opts::default()
        };
        let probing = tokio::spawn({
            let log = log.clone();
            async move { probe(authed.into_stream(), size, &opts, rx, log).await }
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        server.send_clipboard("from the server");
        let summary = probing.await.unwrap();

        let lines = lines.lock().unwrap().join("\n");
        assert!(
            lines.contains("ServerCutText, 15 bytes: \"from the server\""),
            "{lines}"
        );
        assert!(summary.contains("time is up"), "{summary}");
        assert!(summary.contains("server clipboard messages 1"), "{summary}");
        let sent = server.log().cut_text;
        assert_eq!(sent[0], "typed here");
        assert!(
            sent.iter().any(|t| t.starts_with("halo-probe ")),
            "{sent:?}"
        );
    }
}
