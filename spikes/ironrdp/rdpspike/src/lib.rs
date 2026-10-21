//! Throwaway IronRDP spike: connect with NLA, decode into an RGBA buffer, report stats.
//! Exposes a tiny C API (see `include/rdpspike.h`) for the SwiftUI harness.

use std::collections::BTreeMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context as _};
use ironrdp_connector::credssp::CredsspSequence;
use ironrdp_connector::sspi::generator::GeneratorState;
use ironrdp_connector::{ClientConnector, ClientConnectorState, ConnectionResult, State as _};
use ironrdp_tokio::FramedWrite as _;
use ironrdp_core::WriteBuf;
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_pdu::input::fast_path::FastPathInputEvent;
use ironrdp_pdu::input::mouse::PointerFlags;
use ironrdp_pdu::input::MousePdu;
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStageBuilder, ActiveStageOutput};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

pub struct Settings {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub domain: Option<String>,
    pub password: String,
    pub width: u16,
    pub height: u16,
    /// Bitmap codecs to advertise, in `client_codecs_capabilities` syntax (e.g. "remotefx:off").
    pub codecs: Vec<String>,
}

pub trait Sink: Send + Sync + 'static {
    fn log(&self, line: &str);
    /// Called at most once per display tick with the whole RGBA framebuffer.
    fn frame(&self, rgba: &[u8], width: u16, height: u16);
}

pub enum Input {
    Mouse { x: u16, y: u16, buttons: u8 },
    Raw(Vec<FastPathInputEvent>),
    Close,
}

// ── Scripted workloads ───────────────────────────────────────────────────────

pub const VIDEO_URL: &str = "https://upload.wikimedia.org/wikipedia/commons/transcoded/c/c0/Big_Buck_Bunny_4K.webm/Big_Buck_Bunny_4K.webm.1080p.vp9.webm";

fn key(code: u8, ext: bool, up: bool) -> FastPathInputEvent {
    use ironrdp_pdu::input::fast_path::KeyboardFlags;
    let mut f = KeyboardFlags::empty();
    if ext { f |= KeyboardFlags::EXTENDED; }
    if up { f |= KeyboardFlags::RELEASE; }
    FastPathInputEvent::KeyboardEvent(f, code)
}

const WIN: u8 = 0x5B; // extended
const ALT: u8 = 0x38;
const ENTER: u8 = 0x1C;
const ESC: u8 = 0x01;
const LEFT: u8 = 0x4B; // extended
const RIGHT: u8 = 0x4D; // extended

fn chord(modifier: (u8, bool), k: (u8, bool)) -> Vec<FastPathInputEvent> {
    vec![key(modifier.0, modifier.1, false), key(k.0, k.1, false), key(k.0, k.1, true), key(modifier.0, modifier.1, true)]
}

fn text(t: &str) -> Vec<FastPathInputEvent> {
    use ironrdp_pdu::input::fast_path::KeyboardFlags;
    t.encode_utf16()
        .flat_map(|c| [FastPathInputEvent::UnicodeKeyboardEvent(KeyboardFlags::empty(), c), FastPathInputEvent::UnicodeKeyboardEvent(KeyboardFlags::RELEASE, c)])
        .collect()
}

/// Drives a named workload by feeding input events. "desktop": open Explorer and snap it left/right
/// while moving the mouse; "video": launch Firefox in kiosk mode on a 1080p-scaled sample video.
pub async fn scenario(name: String, secs: u64, tx: mpsc::UnboundedSender<Input>, log: Arc<dyn Sink>) {
    let sleep = |ms| tokio::time::sleep(Duration::from_millis(ms));
    let send = |e: Vec<FastPathInputEvent>| { let _ = tx.send(Input::Raw(e)); };
    let start = Instant::now();
    let end = Duration::from_secs(secs.saturating_sub(3));
    sleep(2500).await;
    match name.as_str() {
        "desktop" => {
            log.log("scenario desktop: Win+E, then snap left/right + mouse moves");
            send(chord((WIN, true), (0x12, false))); // E
            sleep(2500).await;
            let mut i = 0u32;
            while start.elapsed() < end {
                send(chord((WIN, true), (if i % 2 == 0 { LEFT } else { RIGHT }, true)));
                sleep(150).await;
                send(vec![key(ESC, false, false), key(ESC, false, true)]); // dismiss Snap Assist
                for step in 0..20u32 {
                    let a = f64::from(i * 20 + step) / 10.0;
                    let x = (960.0 + 500.0 * a.cos()) as u16;
                    let y = (540.0 + 300.0 * a.sin()) as u16;
                    send(vec![FastPathInputEvent::MouseEvent(MousePdu { flags: PointerFlags::MOVE, number_of_wheel_rotation_units: 0, x_position: x, y_position: y })]);
                    sleep(35).await;
                }
                i += 1;
            }
            send(vec![key(ESC, false, false), key(ESC, false, true)]);
            sleep(300).await;
            send(chord((ALT, false), (0x3E, false))); // Alt+F4 closes Explorer
            log.log("scenario desktop: done");
        }
        "video" => {
            log.log("scenario video: Win+R firefox -kiosk <sample>");
            send(chord((WIN, true), (0x13, false))); // R
            sleep(1200).await;
            // A fast-path input PDU carries at most 15 events in its header count.
            for chunk in text(&format!("firefox -kiosk {VIDEO_URL}")).chunks(14) {
                send(chunk.to_vec());
            }
            sleep(300).await;
            send(vec![key(ENTER, false, false), key(ENTER, false, true)]);
            while start.elapsed() < end { sleep(200).await; }
            send(chord((ALT, false), (0x3E, false))); // Alt+F4 closes Firefox
            log.log("scenario video: closed Firefox");
        }
        "altf4" => {
            send(chord((ALT, false), (0x3E, false)));
            log.log("sent Alt+F4");
        }
        n if n.starts_with("click:") => {
            let (x, y) = n[6..].split_once(',').unwrap_or(("0", "0"));
            let (x, y) = (x.parse().unwrap_or(0), y.parse().unwrap_or(0));
            for flags in [PointerFlags::MOVE, PointerFlags::LEFT_BUTTON | PointerFlags::DOWN, PointerFlags::LEFT_BUTTON] {
                send(vec![FastPathInputEvent::MouseEvent(MousePdu { flags, number_of_wheel_rotation_units: 0, x_position: x, y_position: y })]);
                sleep(100).await;
            }
            log.log(&format!("clicked {x},{y}"));
        }
        _ => {}
    }
}

// ── Codec counting via tracing ───────────────────────────────────────────────
//
// ironrdp-session logs which decoder handled each update; a small layer counts them so we can
// report the negotiated graphics path without patching the crate.

static CODEC_COUNTS: OnceLock<Mutex<BTreeMap<String, u64>>> = OnceLock::new();
static PHASE_LOG: OnceLock<Mutex<Option<Box<dyn Fn(&str) + Send + Sync>>>> = OnceLock::new();

fn codec_counts() -> &'static Mutex<BTreeMap<String, u64>> {
    CODEC_COUNTS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

struct CodecLayer;

#[derive(Default)]
struct Visit {
    message: String,
    codec_id: Option<String>,
    bpp: Option<String>,
}

impl tracing::field::Visit for Visit {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "message" => self.message = format!("{value:?}"),
            "codec_id" => self.codec_id = Some(format!("{value:?}")),
            "bpp" => self.bpp = Some(format!("{value:?}")),
            _ => {}
        }
    }
    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        if field.name() == "bpp" {
            self.bpp = Some(value.to_string());
        }
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for CodecLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
        let mut v = Visit::default();
        event.record(&mut v);
        let key = match v.message.as_str() {
            "Surface bits" => format!("surface:{}", v.codec_id.unwrap_or_default()),
            "32 bpp compressed RDP6_BITMAP_STREAM" => "bitmap:planar".to_owned(),
            "Non-32 bpp compressed RLE_BITMAP_STREAM" => format!("bitmap:interleaved/{}bpp", v.bpp.unwrap_or_default()),
            "Uncompressed raw bitmap" => "bitmap:raw".to_owned(),
            m if m.starts_with("Unsupported") || m.starts_with("unsupported") => format!("UNSUPPORTED:{m}"),
            _ => {
                // Surface the interesting connector/session warnings to the harness log.
                if *event.metadata().level() <= tracing::Level::WARN {
                    if let Some(Some(f)) = PHASE_LOG.get().map(|m| m.lock().ok()).flatten().as_deref() {
                        f(&format!("[{}] {}", event.metadata().level(), v.message));
                    }
                }
                return;
            }
        };
        *codec_counts().lock().unwrap().entry(key).or_default() += 1;
    }
}

pub fn init_tracing() {
    use tracing_subscriber::prelude::*;
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let filter = tracing_subscriber::EnvFilter::new(
            "warn,ironrdp_session::fast_path=trace,ironrdp_session=debug,ironrdp_connector=info",
        );
        // RDPSPIKE_LOG enables a verbose stderr log for local debugging (may include protocol detail).
        let verbose = std::env::var("RDPSPIKE_LOG").ok().map(|f| {
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_filter(tracing_subscriber::EnvFilter::new(f))
        });
        let _ = tracing_subscriber::registry().with(CodecLayer.with_filter(filter)).with(verbose).try_init();
    });
}

// ── Connection ───────────────────────────────────────────────────────────────

trait Stream: AsyncRead + AsyncWrite + Unpin + Send + Sync {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + Sync> Stream for T {}
type Framed = ironrdp_tokio::TokioFramed<Box<dyn Stream>>;

fn connector_config(s: &Settings) -> anyhow::Result<ironrdp_connector::Config> {
    use ironrdp_pdu::rdp::capability_sets::{client_codecs_capabilities, MajorPlatformType};
    let codecs: Vec<&str> = s.codecs.iter().map(String::as_str).collect();
    let codecs = client_codecs_capabilities(&codecs).map_err(|e| anyhow!(e))?;
    Ok(ironrdp_connector::Config {
        credentials: ironrdp_connector::Credentials::UsernamePassword {
            username: s.user.clone(),
            password: s.password.clone(),
        },
        domain: s.domain.clone(),
        enable_tls: true,
        enable_credssp: true,
        keyboard_type: ironrdp_pdu::gcc::KeyboardType::IbmEnhanced,
        keyboard_subtype: 0,
        keyboard_layout: 0,
        keyboard_functional_keys_count: 12,
        ime_file_name: String::new(),
        dig_product_id: String::new(),
        desktop_size: ironrdp_connector::DesktopSize { width: s.width, height: s.height },
        desktop_scale_factor: 0,
        bitmap: Some(ironrdp_connector::BitmapConfig { lossy_compression: true, color_depth: 32, codecs }),
        client_build: 0,
        client_name: "halo-spike".to_owned(),
        client_dir: String::new(),
        platform: MajorPlatformType::IOS,
        hardware_id: None,
        license_cache: None,
        enable_server_pointer: true,
        autologon: false,
        enable_audio_playback: false,
        request_data: None,
        pointer_software_rendering: true,
        multitransport_flags: None,
        compression_type: Some(ironrdp_pdu::rdp::client_info::CompressionType::K64),
        performance_flags: Default::default(),
        timezone_info: Default::default(),
        alternate_shell: String::new(),
        work_dir: String::new(),
    })
}

async fn connect(s: &Settings, log: &(dyn Fn(&str) + Sync)) -> anyhow::Result<(ConnectionResult, Framed)> {
    let t0 = Instant::now();
    let ms = || t0.elapsed().as_millis();

    let tcp = TcpStream::connect((s.host.as_str(), s.port)).await.context("TCP connect")?;
    tcp.set_nodelay(true)?;
    let client_addr = tcp.local_addr()?;
    log(&format!("phase TCP ok +{}ms", ms()));

    let drdynvc = ironrdp_dvc::DrdynvcClient::new()
        .with_dynamic_channel(ironrdp_displaycontrol::client::DisplayControlClient::new(|_| Ok(Vec::new())));
    let mut connector = ClientConnector::new(connector_config(s)?, client_addr).with_static_channel(drdynvc);

    let mut framed = ironrdp_tokio::TokioFramed::new(tcp);
    let should_upgrade = ironrdp_tokio::connect_begin(&mut framed, &mut connector).await?;
    let proto = match &connector.state {
        ClientConnectorState::EnhancedSecurityUpgrade { selected_protocol } => format!("{selected_protocol:?}"),
        other => other.name().to_owned(),
    };
    log(&format!("phase X.224 negotiation ok, selected protocol {proto} +{}ms", ms()));

    let (tcp, leftover) = framed.into_inner();
    let (tls, cert) = ironrdp_tls::upgrade(tcp, &s.host).await.context("TLS upgrade")?;
    let n = ironrdp_tls::negotiated(&tls);
    log(&format!(
        "phase TLS ok (rustls/ring) {} {} +{}ms",
        n.version.unwrap_or_default(),
        n.cipher_suite.unwrap_or_default(),
        ms()
    ));
    let upgraded = ironrdp_tokio::mark_as_upgraded(should_upgrade, &mut connector);
    let _ = upgraded;
    let server_public_key = ironrdp_tls::extract_tls_server_public_key(&cert)
        .ok_or_else(|| anyhow!("no server public key"))?
        .to_owned();
    let mut framed: Framed = ironrdp_tokio::TokioFramed::new_with_leftover(Box::new(tls) as Box<dyn Stream>, leftover);

    let mut buf = WriteBuf::new();
    if connector.should_perform_credssp() {
        credssp(&mut connector, &mut framed, &mut buf, &s.host, server_public_key).await?;
        log(&format!("phase CredSSP/NLA ok +{}ms", ms()));
    } else {
        log("phase CredSSP skipped (server did not select HYBRID)");
    }

    let mut last = String::new();
    let result = loop {
        ironrdp_tokio::single_sequence_step(&mut framed, &mut connector, &mut buf).await?;
        let name = connector.state.name().to_owned();
        if name != last {
            log(&format!("phase {name} +{}ms", ms()));
            last = name;
        }
        if let ClientConnectorState::Connected { result } = connector.state {
            break result;
        }
    };
    log(&format!(
        "phase Connected desktop {}x{} +{}ms",
        result.desktop_size.width,
        result.desktop_size.height,
        ms()
    ));
    Ok((result, framed))
}

async fn credssp(
    connector: &mut ClientConnector,
    framed: &mut Framed,
    buf: &mut WriteBuf,
    host: &str,
    server_public_key: Vec<u8>,
) -> anyhow::Result<()> {
    let selected_protocol = match connector.state {
        ClientConnectorState::Credssp { selected_protocol } => selected_protocol,
        _ => return Err(anyhow!("bad state for CredSSP")),
    };
    let (mut seq, mut ts_request) = CredsspSequence::init(
        connector.config.credentials.clone(),
        connector.config.domain.as_deref(),
        selected_protocol,
        ironrdp_connector::ServerName::new(host),
        server_public_key,
        None,
    )?;
    loop {
        let client_state = {
            let mut gen = seq.process_ts_request(ts_request);
            match gen.start() {
                GeneratorState::Completed(r) => r.map_err(|e| anyhow!("CredSSP: {e}"))?,
                // Only Kerberos needs network I/O (KDC); NTLM never suspends.
                GeneratorState::Suspended(_) => return Err(anyhow!("CredSSP wants KDC access (Kerberos) – not in spike")),
            }
        };
        buf.clear();
        let written = seq.handle_process_result(client_state, buf)?;
        if let Some(len) = written.size() {
            framed.write_all(&buf[..len]).await?;
        }
        let Some(hint) = seq.next_pdu_hint() else { break };
        let pdu = framed.read_by_hint(hint).await?;
        match seq.decode_server_message(&pdu)? {
            Some(next) => ts_request = next,
            None => break,
        }
    }
    connector.mark_credssp_as_done();
    Ok(())
}

// ── Session loop ─────────────────────────────────────────────────────────────

pub async fn run(s: Settings, sink: Arc<dyn Sink>, mut input: mpsc::UnboundedReceiver<Input>) -> anyhow::Result<()> {
    init_tracing();
    {
        let sink = sink.clone();
        let slot = PHASE_LOG.get_or_init(|| Mutex::new(None));
        *slot.lock().unwrap() = Some(Box::new(move |l: &str| sink.log(l)));
    }
    let log = |l: &str| sink.log(l);
    let (result, framed) = connect(&s, &log).await?;

    let (mut reader, mut writer) = ironrdp_tokio::split_tokio_framed(framed);
    let mut image = DecodedImage::new(PixelFormat::RgbA32, result.desktop_size.width, result.desktop_size.height);
    let mut stage = ActiveStageBuilder {
        static_channels: result.static_channels,
        user_channel_id: result.user_channel_id,
        io_channel_id: result.io_channel_id,
        message_channel_id: result.message_channel_id,
        share_id: result.share_id,
        compression_type: result.compression_type,
        enable_server_pointer: result.enable_server_pointer,
        pointer_software_rendering: result.pointer_software_rendering,
    }
    .build();

    let mut tick = tokio::time::interval(Duration::from_millis(16));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut stats_tick = tokio::time::interval(Duration::from_secs(1));
    let mut dirty = false;
    let (mut presented, mut updates, mut bytes, mut decode_ns, mut pdus) = (0u64, 0u64, 0u64, 0u64, 0u64);

    loop {
        let outputs = tokio::select! {
            frame = reader.read_pdu() => {
                let (action, payload) = frame.context("read pdu")?;
                bytes += payload.len() as u64;
                pdus += 1;
                let t = Instant::now();
                let out = stage.process(&mut image, action, &payload)?;
                decode_ns += t.elapsed().as_nanos() as u64;
                out
            }
            Some(ev) = input.recv() => match ev {
                Input::Mouse { x, y, buttons } => {
                    let mut flags = PointerFlags::MOVE;
                    if buttons & 1 != 0 { flags |= PointerFlags::LEFT_BUTTON | PointerFlags::DOWN; }
                    let ev = FastPathInputEvent::MouseEvent(MousePdu { flags, number_of_wheel_rotation_units: 0, x_position: x, y_position: y });
                    let mut evs = vec![ev];
                    if buttons & 0x80 != 0 {
                        // release
                        evs = vec![FastPathInputEvent::MouseEvent(MousePdu { flags: PointerFlags::LEFT_BUTTON, number_of_wheel_rotation_units: 0, x_position: x, y_position: y })];
                    }
                    stage.process_fastpath_input(&mut image, &evs)?
                }
                Input::Raw(evs) => stage.process_fastpath_input(&mut image, &evs)?,
                Input::Close => stage.graceful_shutdown()?,
            },
            _ = tick.tick() => {
                if dirty {
                    sink.frame(image.data(), image.width(), image.height());
                    presented += 1;
                    dirty = false;
                }
                Vec::new()
            }
            _ = stats_tick.tick() => {
                let codecs = codec_counts().lock().unwrap().iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(",");
                sink.log(&format!(
                    "stats presented_fps={presented} updates/s={updates} pdus/s={pdus} kB/s={} decode_ms/s={} codecs_total[{codecs}]",
                    bytes / 1024, decode_ns / 1_000_000
                ));
                (presented, updates, bytes, decode_ns, pdus) = (0, 0, 0, 0, 0);
                Vec::new()
            }
        };
        for out in outputs {
            match out {
                ActiveStageOutput::ResponseFrame(f) => writer.write_all(&f).await?,
                ActiveStageOutput::GraphicsUpdate(_) => {
                    updates += 1;
                    dirty = true;
                }
                ActiveStageOutput::Terminate(reason) => {
                    sink.log(&format!("terminated: {reason:?}"));
                    return Ok(());
                }
                ActiveStageOutput::DeactivateAll => {
                    return Err(anyhow!("server requested deactivation-reactivation (not handled in spike)"));
                }
                _ => {}
            }
        }
    }
}

// ── C API ────────────────────────────────────────────────────────────────────

pub type LogCb = extern "C" fn(ctx: *mut c_void, line: *const c_char);
pub type FrameCb = extern "C" fn(ctx: *mut c_void, rgba: *const u8, width: u32, height: u32, stride: u32);

struct CSink {
    ctx: usize,
    log: LogCb,
    frame: FrameCb,
}

impl Sink for CSink {
    fn log(&self, line: &str) {
        let c = CString::new(line.replace('\0', "")).unwrap();
        (self.log)(self.ctx as *mut c_void, c.as_ptr());
    }
    fn frame(&self, rgba: &[u8], width: u16, height: u16) {
        (self.frame)(self.ctx as *mut c_void, rgba.as_ptr(), width.into(), height.into(), u32::from(width) * 4);
    }
}

pub struct Handle {
    input: mpsc::UnboundedSender<Input>,
    _thread: std::thread::JoinHandle<()>,
}

static SESSIONS: AtomicU64 = AtomicU64::new(0);

unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

/// # Safety
/// All strings must be valid NUL-terminated UTF-8 or null. Callbacks are invoked from a
/// background thread and must be thread-safe; `ctx` must outlive the session.
#[no_mangle]
pub unsafe extern "C" fn halo_spike_connect(
    host: *const c_char,
    port: u16,
    user: *const c_char,
    domain: *const c_char,
    password: *const c_char,
    width: u16,
    height: u16,
    codecs: *const c_char,
    scenario_name: *const c_char,
    scenario_secs: u32,
    ctx: *mut c_void,
    log: LogCb,
    frame: FrameCb,
) -> *mut Handle {
    let domain = cstr(domain);
    let codecs = cstr(codecs);
    let settings = Settings {
        host: cstr(host),
        port,
        user: cstr(user),
        domain: (!domain.is_empty()).then_some(domain),
        password: cstr(password),
        width,
        height,
        codecs: codecs.split(',').filter(|c| !c.is_empty()).map(str::to_owned).collect(),
    };
    let sink: Arc<dyn Sink> = Arc::new(CSink { ctx: ctx as usize, log, frame });
    let (tx, rx) = mpsc::unbounded_channel();
    let scenario_name = cstr(scenario_name);
    let scenario_tx = tx.clone();
    let n = SESSIONS.fetch_add(1, Ordering::Relaxed);
    let thread = std::thread::Builder::new()
        .name(format!("rdp-{n}"))
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.spawn(scenario(scenario_name, scenario_secs.into(), scenario_tx, sink.clone()));
            if let Err(e) = rt.block_on(run(settings, sink.clone(), rx)) {
                sink.log(&format!("ERROR: {e:#}"));
            }
            sink.log("session ended");
        })
        .unwrap();
    Box::into_raw(Box::new(Handle { input: tx, _thread: thread }))
}

/// buttons: bit0 = left down; 0x80 = left up.
#[no_mangle]
pub unsafe extern "C" fn halo_spike_mouse(h: *mut Handle, x: u16, y: u16, buttons: u8) {
    if let Some(h) = h.as_ref() {
        let _ = h.input.send(Input::Mouse { x, y, buttons });
    }
}

#[no_mangle]
pub unsafe extern "C" fn halo_spike_disconnect(h: *mut Handle) {
    if !h.is_null() {
        let h = Box::from_raw(h);
        let _ = h.input.send(Input::Close);
    }
}
