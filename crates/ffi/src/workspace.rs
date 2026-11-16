//! RD Web workspaces: load a RemoteApp feed for the app's local list. Nothing
//! is stored here; the app keeps the list, the pinned certificate and the
//! password, and passes them back in.

use std::sync::Arc;

use halo_rdweb as rdweb;
use zeroize::Zeroizing;

use crate::error::HaloError;
use crate::halo_core::HaloCore;

/// One program or desktop a workspace offers.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct WorkspaceApp {
    /// Stable across refreshes.
    pub id: String,
    pub title: String,
    /// A desktop rather than a program (it still opens from its `.rdp` file).
    pub desktop: bool,
    /// The `.rdp` file, when it downloaded.
    pub rdp_file: Option<Vec<u8>>,
    /// The icon, when it downloaded: PNG or ICO (`icon_type`).
    pub icon: Option<Vec<u8>>,
    /// `png` or `ico`.
    pub icon_type: String,
}

/// A server certificate the user is asked to trust.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct WorkspaceCertificate {
    pub host: String,
    pub sha256: String,
    pub subject: String,
    pub issuer: String,
    pub not_after_ms: i64,
    pub name_matches: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum WorkspaceLoad {
    Loaded {
        /// The feed's name for the workspace ("Work Resources").
        publisher: String,
        /// The certificate the server presented, to pin.
        certificate_sha256: Option<String>,
        apps: Vec<WorkspaceApp>,
    },
    /// The certificate isn't trusted by this Mac or pinned: ask, then load
    /// again with its SHA-256 as `pinned_sha256`.
    Untrusted { certificate: WorkspaceCertificate },
}

fn error(e: rdweb::FeedError) -> HaloError {
    use rdweb::FeedError as E;
    let message = match e {
        E::BadAddress(why) => format!("The address isn't valid: {why}."),
        E::Network(why) => format!("Couldn't reach the server ({why})."),
        E::AuthFailed(Some(why)) => why,
        E::AuthFailed(None) => "The user name or password is incorrect.".into(),
        E::Http(status) => format!("The server answered HTTP {status}."),
        E::NotAFeed(_) => "That address isn't a RemoteApp workspace feed.".into(),
        E::Protocol(why) => format!("Halo couldn't read the workspace: {why}."),
        E::Untrusted(_) => "The server's certificate isn't trusted.".into(),
    };
    HaloError::invalid(&message)
}

fn app(r: rdweb::WorkspaceResource) -> WorkspaceApp {
    let icon_type = match r.resource.icon_url.as_deref() {
        Some(u) if u.to_ascii_lowercase().ends_with(".ico") => "ico",
        _ => "png",
    };
    WorkspaceApp {
        id: r.resource.id,
        title: r.resource.title,
        desktop: r.resource.kind == rdweb::ResourceKind::Desktop,
        rdp_file: r.rdp_file,
        icon: r.icon,
        icon_type: icon_type.to_owned(),
    }
}

async fn load(
    address: String,
    username: String,
    password: String,
    pinned_sha256: Option<String>,
) -> Result<WorkspaceLoad, HaloError> {
    let address = rdweb::FeedAddress::parse(&address).map_err(error)?;
    let credential = rdweb::FeedCredential {
        username,
        password: Zeroizing::new(password),
    };
    match rdweb::load(&address, &credential, pinned_sha256.as_deref()).await {
        Ok(w) => Ok(WorkspaceLoad::Loaded {
            publisher: w.publisher,
            certificate_sha256: w.certificate.map(|c| c.sha256),
            apps: w.resources.into_iter().map(app).collect(),
        }),
        Err(rdweb::FeedError::Untrusted(cert)) => Ok(WorkspaceLoad::Untrusted {
            certificate: WorkspaceCertificate {
                host: address.host,
                sha256: cert.sha256,
                subject: cert.subject,
                issuer: cert.issuer,
                not_after_ms: cert.not_after_ms,
                name_matches: cert.name_matches,
            },
        }),
        Err(e) => Err(error(e)),
    }
}

#[uniffi::export]
impl HaloCore {
    /// Signs in to the RD Web feed at `address` (a host name or https URL)
    /// and lists its programs with their `.rdp` files and icons. Never asks
    /// anything: an untrusted certificate comes back as `Untrusted`.
    pub async fn load_workspace(
        self: Arc<Self>,
        address: String,
        username: String,
        password: String,
        pinned_sha256: Option<String>,
    ) -> Result<WorkspaceLoad, HaloError> {
        let runtime = self.session_manager()?.runtime().clone();
        runtime
            .spawn(load(address, username, password, pinned_sha256))
            .await
            .map_err(|_| HaloError::unexpected("Halo couldn't load the workspace."))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_read_as_sentences() {
        let e = error(rdweb::FeedError::AuthFailed(None));
        assert!(format!("{e:?}").contains("incorrect"));
    }
}
