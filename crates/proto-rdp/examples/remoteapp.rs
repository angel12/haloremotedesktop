//! RemoteApp spike: launches the program in a RD Web `.rdp` file and logs
//! what the server says about its windows.
//!
//! `cargo run -p halo-proto-rdp --example remoteapp -- <app.rdp> [seconds] [out-dir]`
//!
//! The sign-in comes from `~/.config/halo-spikes/.env` (`HALO_RDP_USER`, as
//! `DOMAIN\user` or `user@domain`, and `HALO_RDP_PASSWORD`), so no secret is
//! typed or printed. The server, program and broker routing come from the
//! `.rdp` file. Connects directly: RD Gateway isn't supported yet.
//!
//! When it finishes it writes `desktop.ppm` (the whole remote surface) and a
//! `window-<id>.ppm` crop for each window still open into `out-dir`
//! (default: the current directory), to show each window can be cut out of
//! the shared surface on its own.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use halo_framebuffer::Framebuffer;
use halo_proto_rdp::display::DisplayRequest;
use halo_proto_rdp::rail::RemoteApp;
use halo_proto_rdp::rdpfile::{GatewayUsage, RdpFile};
use halo_proto_rdp::{connect, Audio, ConnectParams, RdpCredential, RdpEvent, SignedIn};
use ironrdp_pdu::window::{
    DesktopOrder, WindowOrder, WindowOrderBody, WindowState, WindowingOrder,
};
use zeroize::Zeroizing;

fn env_file() -> std::collections::HashMap<String, String> {
    let home = std::env::var("HOME").expect("HOME");
    let text = std::fs::read_to_string(format!("{home}/.config/halo-spikes/.env"))
        .expect("~/.config/halo-spikes/.env with HALO_RDP_USER and HALO_RDP_PASSWORD");
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().trim_matches('"').to_owned()))
        .collect()
}

/// Where a window is, from the orders seen so far.
#[derive(Debug, Default, Clone)]
struct Window {
    title: String,
    owner: u32,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    shown: bool,
}

fn describe(state: &WindowState) -> String {
    let mut s = String::new();
    if let Some(t) = &state.title {
        let _ = write!(s, " title={t:?}");
    }
    if let Some(o) = state.owner_window_id {
        let _ = write!(s, " owner={o:#x}");
    }
    if let Some(st) = state.style {
        let _ = write!(s, " style={:#010x}/{:#010x}", st.style, st.extended_style);
    }
    if let Some(sh) = state.show_state {
        let _ = write!(s, " show={sh:?}");
    }
    if let Some(p) = state.window_offset {
        let _ = write!(s, " at=({},{})", p.x, p.y);
    }
    if let Some(z) = state.window_size {
        let _ = write!(s, " size={}x{}", z.width, z.height);
    }
    if let Some(p) = state.client_offset {
        let _ = write!(s, " client_at=({},{})", p.x, p.y);
    }
    if let Some(z) = state.client_area_size {
        let _ = write!(s, " client_size={}x{}", z.width, z.height);
    }
    if let Some(r) = &state.visibility_rects {
        let _ = write!(s, " visible_rects={}", r.len());
    }
    if let Some(r) = &state.window_rects {
        let _ = write!(s, " shape_rects={}", r.len());
    }
    if let Some(t) = state.taskbar_button {
        let _ = write!(s, " taskbar={}", if t == 0 { "shown" } else { "hidden" });
    }
    s
}

fn apply(windows: &mut BTreeMap<u32, Window>, order: &WindowOrder) {
    match &order.body {
        WindowOrderBody::Deleted => {
            windows.remove(&order.window_id);
        }
        WindowOrderBody::Icon(_) => {}
        WindowOrderBody::State(state) => {
            let w = windows.entry(order.window_id).or_default();
            if let Some(t) = &state.title {
                w.title.clone_from(t);
            }
            if let Some(o) = state.owner_window_id {
                w.owner = o;
            }
            if let Some(p) = state.window_offset {
                (w.x, w.y) = (p.x, p.y);
            }
            if let Some(z) = state.window_size {
                (w.width, w.height) = (z.width, z.height);
            }
            if let Some(sh) = state.show_state {
                // SW_HIDE is 0; anything else is on screen in some form.
                w.shown = sh as u8 != 0;
            }
        }
    }
}

fn log_orders(windows: &mut BTreeMap<u32, Window>, orders: &[WindowingOrder]) {
    for order in orders {
        match order {
            WindowingOrder::Window(w) => {
                let what = match &w.body {
                    WindowOrderBody::State(s) => {
                        format!(
                            "{} {}",
                            if w.is_new { "NEW" } else { "update" },
                            describe(s)
                        )
                    }
                    WindowOrderBody::Icon(_) => "icon".into(),
                    WindowOrderBody::Deleted => "DELETED".into(),
                };
                eprintln!("[window {:#x}] {what}", w.window_id);
                apply(windows, w);
            }
            WindowingOrder::NotifyIcon(n) => eprintln!("[tray icon] {n:?}"),
            WindowingOrder::Desktop(DesktopOrder::NonMonitored) => {
                eprintln!("[desktop] not monitored: discard all windows");
                windows.clear();
            }
            WindowingOrder::Desktop(DesktopOrder::ActivelyMonitored(d)) => eprintln!(
                "[desktop] monitored hooked={} active={:?} z_order={:?}",
                d.hooked, d.active_window_id, d.z_order
            ),
        }
    }
}

/// Writes a BGRA region of the surface as a binary PPM.
fn write_ppm(fb: &Framebuffer, path: &std::path::Path, x: i32, y: i32, w: u32, h: u32) {
    fb.read(1, |frame| {
        let x0 = x.clamp(0, frame.width as i32) as u32;
        let y0 = y.clamp(0, frame.height as i32) as u32;
        let x1 = (x + w as i32).clamp(0, frame.width as i32) as u32;
        let y1 = (y + h as i32).clamp(0, frame.height as i32) as u32;
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let mut out = format!("P6\n{} {}\n255\n", x1 - x0, y1 - y0).into_bytes();
        for row in y0..y1 {
            let start = row as usize * frame.stride + x0 as usize * 4;
            for px in frame.pixels[start..start + (x1 - x0) as usize * 4]
                .as_chunks::<4>()
                .0
            {
                out.extend_from_slice(&[px[2], px[1], px[0]]);
            }
        }
        match std::fs::write(path, out) {
            Ok(()) => eprintln!("wrote {}", path.display()),
            Err(e) => eprintln!("couldn't write {}: {e}", path.display()),
        }
    });
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let file = args
        .next()
        .expect("usage: remoteapp <app.rdp> [seconds] [out-dir]");
    let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(60);
    let out_dir = std::path::PathBuf::from(args.next().unwrap_or_else(|| ".".into()));

    let app = RdpFile::parse(&std::fs::read(&file).expect("read the .rdp file"))
        .remote_app()
        .expect("a RemoteApp .rdp file");
    eprintln!(
        "{} → {}:{} program={:?} args={:?} routing={:?} gateway={:?} ({:?})",
        app.name.as_deref().unwrap_or("(unnamed)"),
        app.host,
        app.port,
        app.program,
        app.arguments,
        app.load_balance_info,
        app.gateway_host,
        app.gateway_usage,
    );
    if app.gateway_usage == GatewayUsage::Always {
        eprintln!("note: this file always uses RD Gateway; trying a direct connection anyway");
    }

    let env = env_file();
    let get = |k: &str| {
        env.get(k)
            .cloned()
            .unwrap_or_else(|| panic!("{k} missing from the .env"))
    };
    let credential = RdpCredential::new(
        &get("HALO_RDP_USER"),
        "",
        Zeroizing::new(get("HALO_RDP_PASSWORD")),
    );

    let (width, height) = (1920, 1080);
    let mut params = ConnectParams::new(app.host.clone(), app.port);
    params.desktop = DisplayRequest::fit(width, height, 100);
    params.audio = Audio::Off;
    params.clipboard = false;
    params.timeout = Duration::from_secs(30);
    params.load_balance_info = app.load_balance_info.clone();
    params.remote_app = Some(RemoteApp {
        program: app.program.clone(),
        arguments: app.arguments.clone(),
        working_dir: String::new(),
    });

    let mut connected = None;
    for attempt in 1..=3 {
        eprintln!(
            "connecting to {}:{} (attempt {attempt})",
            params.host, params.port
        );
        let hs = connect(&params).await.expect("connect");
        let cert = hs.certificate();
        let trusted = hs.system_trust().await;
        eprintln!(
            "certificate {} ({}), trusted by this Mac: {trusted}",
            cert.sha256, cert.subject
        );
        match hs
            .sign_in_or_redirect(Some(&credential))
            .await
            .expect("sign in")
        {
            SignedIn::Connected(c) => {
                connected = Some(*c);
                break;
            }
            SignedIn::Redirected(r) => {
                eprintln!("broker redirected: {r:?}");
                if let Some(target) = r.target {
                    params.host = target;
                }
                params.load_balance_info = r.load_balance_info;
                params.redirected = Some(r.ticket);
            }
        }
    }
    let connected = connected.expect("still redirected after 3 attempts");
    let (w, h) = connected.desktop_size();
    eprintln!("signed in; remote surface {w}x{h}; listening for {secs} s");

    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, writer) = connected.start(fb.clone());
    let mut windows = BTreeMap::new();
    let mut cursors = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let event = match tokio::time::timeout_at(deadline, reader.next()).await {
            Ok(e) => e,
            Err(_) => break,
        };
        match event {
            RdpEvent::Windows(orders) => log_orders(&mut windows, &orders),
            RdpEvent::RemoteApp(e) => eprintln!("[rail] {e:?}"),
            RdpEvent::Resized { width, height } => eprintln!("[surface] {width}x{height}"),
            RdpEvent::Cursor { .. } => cursors += 1,
            RdpEvent::ClipboardFiles(_)
            | RdpEvent::RichClipboard(_)
            | RdpEvent::ClipboardEcho
            | RdpEvent::Clipboard(_)
            | RdpEvent::ReconnectCookie => {}
            RdpEvent::Ended(m) => {
                eprintln!("[ended] {m:?}");
                break;
            }
            RdpEvent::Lost(e) => {
                eprintln!("[lost] {e}");
                break;
            }
        }
    }

    eprintln!("\n{cursors} cursor changes. Windows still open:");
    for (id, win) in &windows {
        eprintln!("  {id:#x} {win:?}");
    }
    std::fs::create_dir_all(&out_dir).expect("out dir");
    let (fw, fh) = fb.size();
    write_ppm(&fb, &out_dir.join("desktop.ppm"), 0, 0, fw, fh);
    for (id, win) in windows.iter().filter(|(_, w)| w.shown && w.width > 0) {
        write_ppm(
            &fb,
            &out_dir.join(format!("window-{id:x}.ppm")),
            win.x,
            win.y,
            win.width,
            win.height,
        );
    }
    writer.close().await;
    drop(reader);
    tokio::time::sleep(Duration::from_millis(500)).await;
}
