//! Workspace feed spike: signs in to an RD Web feed and lists what it offers.
//!
//! `cargo run -p halo-rdweb --example feed -- <address> [out-dir]`
//!
//! `address` is a host name or the feed's https URL. The sign-in comes from
//! `~/.config/halo-spikes/.env` (`HALO_RDP_USER` as `DOMAIN\name`,
//! `HALO_RDP_PASSWORD`), so no secret is typed or printed. With `out-dir`,
//! each resource's `.rdp` file and icon are saved there.

use halo_proto_rdp::rdpfile::RdpFile;
use halo_rdweb::{load, FeedAddress, FeedCredential, FeedError};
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

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let address = args.next().expect("usage: feed <address> [out-dir]");
    let out = args.next().map(std::path::PathBuf::from);
    let address = FeedAddress::parse(&address).expect("address");
    let env = env_file();
    let get = |k: &str| {
        env.get(k)
            .cloned()
            .unwrap_or_else(|| panic!("{k} missing from the .env"))
    };
    let credential = FeedCredential {
        username: get("HALO_RDP_USER"),
        password: Zeroizing::new(get("HALO_RDP_PASSWORD")),
    };
    eprintln!(
        "loading https://{}:{}{}",
        address.host, address.port, address.path
    );
    let workspace = match load(&address, &credential, None).await {
        Ok(w) => w,
        Err(FeedError::Untrusted(cert)) => {
            eprintln!(
                "certificate not trusted: {} ({}, issued by {})",
                cert.sha256, cert.subject, cert.issuer
            );
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("failed: {e:?}");
            std::process::exit(1);
        }
    };
    if let Some(cert) = &workspace.certificate {
        eprintln!("certificate {} ({})", cert.sha256, cert.subject);
    }
    eprintln!(
        "publisher {:?}: {} resources",
        workspace.publisher,
        workspace.resources.len()
    );
    if let Some(dir) = &out {
        std::fs::create_dir_all(dir).expect("out dir");
    }
    for r in &workspace.resources {
        let f = &r.resource;
        let program = r
            .rdp_file
            .as_deref()
            .and_then(|b| RdpFile::parse(b).remote_app().ok())
            .map(|a| format!("{} on {}:{}", a.program, a.host, a.port));
        eprintln!(
            "- {:?} [{:?}] id={} folders={:?} types={:?}\n    rdp={} ({}) icon={} ({} bytes)\n    opens: {}",
            f.title,
            f.kind,
            f.id,
            f.folders,
            f.file_extensions,
            f.rdp_url.as_deref().unwrap_or("-"),
            r.rdp_file.as_ref().map_or("not downloaded".into(), |b| format!("{} bytes", b.len())),
            f.icon_url.as_deref().unwrap_or("-"),
            r.icon.as_ref().map_or(0, Vec::len),
            program.unwrap_or_else(|| "(not a RemoteApp file)".into()),
        );
        if let Some(dir) = &out {
            if let Some(b) = &r.rdp_file {
                let _ = std::fs::write(dir.join(format!("{}.rdp", f.id)), b);
            }
            if let (Some(b), Some(url)) = (&r.icon, &f.icon_url) {
                let ext = url.rsplit('.').next().unwrap_or("bin");
                let _ = std::fs::write(dir.join(format!("{}.{ext}", f.id)), b);
            }
        }
    }
}
