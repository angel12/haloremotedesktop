//! Records what a real Proxmox VE server says, for the fixtures the parsers
//! are tested against. Reads `~/.config/halo-spikes/.env`:
//!
//! ```text
//! PROXMOX_HOST=pve.home.arpa
//! PROXMOX_PORT=8006            (optional)
//! PROXMOX_TOKEN_ID=halo@pve!spike
//! PROXMOX_TOKEN_SECRET=...
//! PROXMOX_NODE=pve1
//! PROXMOX_VMID=100
//! PROXMOX_KIND=qemu            (qemu or lxc)
//! PROXMOX_FINGERPRINT=AB:CD:...   (the server certificate's SHA-256)
//! ```
//!
//! Without `PROXMOX_FINGERPRINT` the tool connects, sends nothing, prints the
//! certificate's fingerprint and subject and stops: check them, then add the
//! key. A different certificate stops it before anything is sent, so the API
//! token only ever goes to a server whose certificate you confirmed.
//!
//! It asks for the guest's status and the guest list, opens the console,
//! signs in to VNC and reads up to ServerInit. Proxmox's replies are saved
//! as they came, with every ticket, password, certificate, task id and
//! token id replaced, to `tests/fixtures/`. Nothing
//! secret is printed.
//!
//! Run: `cargo run -p halo-proto-proxmox --features capture --example capture`

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use halo_proto_proxmox::capture::redact;
use halo_proto_proxmox::model::{
    parse_resources, parse_status, parse_vncproxy, GuestRef, GuestState, Kind,
};
use halo_proto_proxmox::ws::connect_console;
use halo_proto_proxmox::{tls, Api, ApiToken};
use serde_json::json;

fn main() -> Result<(), String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?
        .block_on(run())
}

/// `KEY=value` lines; `#` comments, blank lines and surrounding quotes are skipped.
fn read_env() -> Result<HashMap<String, String>, String> {
    let home = std::env::var("HOME").map_err(|_| "HOME is not set".to_string())?;
    let path = PathBuf::from(home).join(".config/halo-spikes/.env");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("can't read {}: {e}", path.display()))?;
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| {
            let v = v.trim().trim_matches(['"', '\'']);
            (k.trim().to_owned(), v.to_owned())
        })
        .collect())
}

fn state_name(state: &GuestState) -> String {
    match state {
        GuestState::Running => "running".into(),
        GuestState::Stopped => "stopped".into(),
        GuestState::Paused => "paused".into(),
        GuestState::Other(s) => s.clone(),
    }
}

async fn run() -> Result<(), String> {
    let env = read_env()?;
    let get = |key: &str| {
        env.get(key)
            .cloned()
            .ok_or_else(|| format!("{key} is missing from the .env file"))
    };
    let host = get("PROXMOX_HOST")?;
    let port: u16 = match env.get("PROXMOX_PORT") {
        Some(p) => p.parse().map_err(|_| "PROXMOX_PORT isn't a port")?,
        None => 8006,
    };
    let token = ApiToken::new(get("PROXMOX_TOKEN_ID")?, get("PROXMOX_TOKEN_SECRET")?);
    let guest = GuestRef {
        node: get("PROXMOX_NODE")?,
        vmid: get("PROXMOX_VMID")?
            .parse()
            .map_err(|_| "PROXMOX_VMID isn't a number")?,
        kind: match get("PROXMOX_KIND")?.as_str() {
            "qemu" => Kind::Qemu,
            "lxc" => Kind::Lxc,
            _ => return Err("PROXMOX_KIND must be qemu or lxc".into()),
        },
    };
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let token_id = token.id.clone();
    let write = |name: &str, value: serde_json::Value| -> Result<(), String> {
        let text = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
        std::fs::write(out.join(name), text + "\n").map_err(|e| e.to_string())
    };
    // A raw reply, redacted, structure untouched.
    let save = |name: &str, body: &[u8]| -> Result<(), String> {
        let text = redact(body, &token_id).ok_or(format!("{name}: the reply isn't JSON"))?;
        std::fs::write(out.join(name), text).map_err(|e| e.to_string())
    };
    let timeout = Duration::from_secs(15);

    // Look at the certificate first; nothing is sent over this connection.
    let (_tls, cert) = tls::open(&host, port, timeout, None)
        .await
        .map_err(|e| format!("TLS: {e}"))?;
    println!("certificate sha256 {}", cert.sha256);
    println!("certificate subject {}", cert.subject);
    println!("name matches the host: {}", cert.name_matches);
    let Some(expected) = env.get("PROXMOX_FINGERPRINT") else {
        return Err(
            "PROXMOX_FINGERPRINT is missing. Nothing was sent. Check the fingerprint and \
             subject above against your server, then add PROXMOX_FINGERPRINT=<sha256> to \
             the .env file."
                .into(),
        );
    };
    let expected = expected.trim().to_uppercase();
    if expected != cert.sha256.to_uppercase() {
        return Err(
            "the server's certificate doesn't match PROXMOX_FINGERPRINT. \
             Nothing was sent."
                .into(),
        );
    }
    let api = Api::new(host, port, token.clone(), expected);

    let node = &guest.node;
    let seg = guest.kind.path_segment();
    let vmid = guest.vmid;
    let status_raw = api
        .get_raw(&format!("/nodes/{node}/{seg}/{vmid}/status/current"))
        .await
        .map_err(|e| format!("status: {e}"))?;
    let status = parse_status(&status_raw).map_err(|e| format!("status: {e}"))?;
    println!(
        "status: {} ({}), up {} s",
        state_name(&status.state),
        status.name.as_deref().unwrap_or("unnamed"),
        status.uptime_secs
    );
    save("status.json", &status_raw)?;

    let guests_raw = api
        .get_raw("/cluster/resources?type=vm")
        .await
        .map_err(|e| format!("list: {e}"))?;
    let list = parse_resources(&guests_raw).map_err(|e| format!("list: {e}"))?;
    println!("{} guests listed", list.len());
    save("guests.json", &guests_raw)?;

    // A container's console takes a size; a VM's request must not carry one.
    let form = match guest.kind {
        Kind::Lxc => "websocket=1&width=1024&height=768",
        Kind::Qemu => "websocket=1",
    };
    let proxy_raw = api
        .post_raw(&format!("/nodes/{node}/{seg}/{vmid}/vncproxy"), form)
        .await
        .map_err(|e| format!("vncproxy: {e}"))?;
    let proxy = parse_vncproxy(&proxy_raw).map_err(|e| format!("vncproxy: {e}"))?;
    println!(
        "vncproxy: port {}, ticket {} chars, password {} chars",
        proxy.port,
        proxy.ticket.len(),
        proxy.password.len()
    );
    save("vncproxy.json", &proxy_raw)?;

    let ws = connect_console(&api, &guest, &proxy)
        .await
        .map_err(|e| format!("console: {e}"))?;
    let hs = halo_proto_vnc::connect_stream(ws, timeout)
        .await
        .map_err(|e| format!("VNC greeting: {e}"))?;
    // The client agrees RFB 3.8 with any server that offers 3.8 or later.
    println!("RFB version: 3.8 agreed");
    println!("security types offered: {:?}", hs.offered());
    let offered = hs.offered().to_vec();
    let authed = hs
        .auth_vnc(&proxy.password)
        .await
        .map_err(|e| format!("VNC sign-in: {e}"))?;
    println!(
        "desktop: {}x{}, name {:?}",
        authed.width, authed.height, authed.name
    );
    write(
        "vnc.json",
        json!({
            "rfb_version": "3.8",
            "security_types": offered,
            "width": authed.width,
            "height": authed.height,
            "has_name": !authed.name.is_empty(),
        }),
    )?;
    println!("wrote {}", out.display());
    Ok(())
}
