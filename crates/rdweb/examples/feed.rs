//! Workspace feed spike: signs in to an RD Web feed and lists what it offers.
//!
//! `cargo run -p halo-rdweb --example feed -- <address> [out-dir]`
//!
//! `address` is a host name or the feed's https URL. The sign-in comes from
//! `~/.config/halo-spikes/.env` (`HALO_RDP_USER` as `DOMAIN\name`,
//! `HALO_RDP_PASSWORD`), so no secret is typed or printed. With `out-dir`,
//! each resource's `.rdp` file and icon are saved there.

use std::io::{self, Write};
use std::path::Path;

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
async fn main() -> io::Result<()> {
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
        std::fs::create_dir_all(dir)?;
    }
    for (index, r) in workspace.resources.iter().enumerate() {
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
            export(dir, index, r.rdp_file.as_deref(), r.icon.as_deref())?;
        }
    }
    Ok(())
}

// Feed identifiers and URLs are display data. Only local numbering and
// fixed extensions determine paths, even for repeated resource IDs.
fn export(dir: &Path, index: usize, rdp: Option<&[u8]>, icon: Option<&[u8]>) -> io::Result<()> {
    let icon_ext = match icon {
        Some(bytes) if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => "png",
        Some([0, 0, 1, 0, ..]) => "ico",
        _ => "bin",
    };
    for (ext, bytes) in [("rdp", rdp), (icon_ext, icon)] {
        let Some(bytes) = bytes else { continue };
        let path = dir.join(format!("resource-{index:04}.{ext}"));
        std::fs::File::create_new(&path)
            .and_then(|mut file| file.write_all(bytes))
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
        eprintln!("    saved {}", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_use_distinct_local_names_and_refuse_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        export(root, 0, Some(b"first"), Some(b"\x89PNG\r\n\x1a\n")).unwrap();
        export(root, 1, Some(b"second"), Some(&[0, 0, 1, 0])).unwrap();
        assert!(root.join("resource-0000.png").is_file());
        assert!(root.join("resource-0001.ico").is_file());
        let error = export(root, 0, Some(b"replacement"), None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            std::fs::read(root.join("resource-0000.rdp")).unwrap(),
            b"first"
        );
        assert_eq!(
            std::fs::read(root.join("resource-0001.rdp")).unwrap(),
            b"second"
        );
    }
}
