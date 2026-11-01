//! Records a golden-frame fixture from a real Windows session:
//! `cargo run -p halo-proto-rdp --features capture --example record -- <out.hrdpcap> <16|32> [seconds]`.
//!
//! The host and sign-in come from `~/.config/halo-spikes/.env`
//! (`HALO_RDP_HOST`, `HALO_RDP_USER`, `HALO_RDP_PASSWORD`, optionally
//! `HALO_RDP_PORT`), so no secret is typed or printed. Prints the
//! certificate's fingerprint, which is not a secret.

use std::sync::Arc;
use std::time::Duration;

use halo_framebuffer::Framebuffer;
use halo_proto_rdp::display::DisplayRequest;
use halo_proto_rdp::{connect, Audio, ConnectParams, RdpCredential};
use zeroize::Zeroizing;

fn env_file() -> std::collections::HashMap<String, String> {
    let home = std::env::var("HOME").expect("HOME");
    let text = std::fs::read_to_string(format!("{home}/.config/halo-spikes/.env")).expect(
        "~/.config/halo-spikes/.env with HALO_RDP_HOST, HALO_RDP_USER and HALO_RDP_PASSWORD",
    );
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().trim_matches('"').to_owned()))
        .collect()
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let out = args
        .next()
        .expect("usage: record <out.hrdpcap> <16|32> [seconds]");
    let bpp: u32 = args
        .next()
        .and_then(|b| b.parse().ok())
        .expect("bpp: 16 or 32");
    let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(5);
    let env = env_file();
    let get = |k: &str| {
        env.get(k)
            .cloned()
            .unwrap_or_else(|| panic!("{k} missing from the .env"))
    };
    // The recorder reads this when the session starts.
    std::env::set_var("HALO_RDP_CAPTURE", &out);

    let mut params = ConnectParams::new(
        get("HALO_RDP_HOST"),
        env.get("HALO_RDP_PORT")
            .and_then(|p| p.parse().ok())
            .unwrap_or(3389),
    );
    params.desktop = DisplayRequest::fit(1920, 1080, 100);
    params.color_depth = bpp;
    params.audio = Audio::Off;
    params.clipboard = false;
    let hs = connect(&params).await.expect("connect");
    let cert = hs.certificate();
    eprintln!("certificate {} ({})", cert.sha256, cert.subject);
    let credential = RdpCredential::new(
        &get("HALO_RDP_USER"),
        "",
        Zeroizing::new(get("HALO_RDP_PASSWORD")),
    );
    let connected = hs.sign_in(Some(&credential)).await.expect("sign in");
    let (w, h) = connected.desktop_size();
    eprintln!("recording {w}x{h} at {bpp} bpp for {secs} s into {out}");
    let (reader, writer) = connected.start(Arc::new(Framebuffer::new(1, 1)));
    tokio::time::sleep(Duration::from_secs(secs)).await;
    writer.close().await;
    drop(reader);
    tokio::time::sleep(Duration::from_millis(500)).await;
    eprintln!("done");
}
