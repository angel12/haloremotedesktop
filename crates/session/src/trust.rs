//! The certificate decision shared by the drivers that connect over TLS with
//! their own handshake (Proxmox, GL.iNet / PiKVM): the OS's trust, a pin, or
//! the certificate prompt, and what a session has already accepted.

use std::future::Future;

use crate::driver::{ConnectCtx, ConnectError};
use crate::events::{CertificateKind, SessionEvent};
use crate::prompts::CertificateRequest;
use crate::rdp::PinnedCertInfo;
use crate::ssh::{notice_text, EnvError};
use halo_proto_rdp::CertInfo;

/// A host and port: accepted certificates belong to one server.
type Server = (String, u16);

/// What one session has accepted, whatever the vault says (it may be locked).
#[derive(Default)]
pub(crate) struct CertTrust {
    accepted: Option<(Server, CertInfo)>,
}

impl CertTrust {
    /// `Ok(())` when the certificate is already trusted; otherwise how to ask.
    fn known(
        &mut self,
        server: &Server,
        cert: &CertInfo,
        pinned: impl FnOnce() -> Result<Option<PinnedCertInfo>, EnvError>,
    ) -> Result<(), CertificateKind> {
        let earlier = self.accepted.as_ref().filter(|(s, _)| s == server);
        if earlier.is_some_and(|(_, c)| c.sha256 == cert.sha256) {
            return Ok(());
        }
        // A certificate that differs from one accepted earlier in this session
        // is a change, whatever the vault says (it may be locked).
        let session_change = earlier.map(|(_, old)| CertificateKind::Changed {
            old_sha256: old.sha256.clone(),
            old_not_after_ms: old.not_after_ms,
        });
        match pinned() {
            Ok(Some(pin)) if pin.sha256 == cert.sha256 => {
                self.accepted = Some((server.clone(), cert.clone()));
                Ok(())
            }
            Ok(Some(pin)) => Err(CertificateKind::Changed {
                old_sha256: pin.sha256,
                old_not_after_ms: pin.not_after_ms,
            }),
            Ok(None) | Err(_) => Err(session_change.unwrap_or(CertificateKind::New)),
        }
    }

    /// Makes sure `cert` is trusted, asking if needed. `pinned` reads the
    /// vault's pin (called only when the session hasn't accepted this
    /// certificate), `system_trust` asks the OS (called only when the pin
    /// doesn't settle it), and `pin` stores an accepted certificate. Nothing is
    /// held while the user decides. A reconnect never asks.
    pub(crate) async fn decide<Fut: Future<Output = bool>>(
        &mut self,
        ctx: &ConnectCtx<'_>,
        (host, port): (&str, u16),
        cert: &CertInfo,
        pinned: impl FnOnce() -> Result<Option<PinnedCertInfo>, EnvError>,
        system_trust: impl FnOnce() -> Fut,
        pin: impl FnOnce(&CertInfo) -> Result<(), EnvError>,
    ) -> Result<(), ConnectError> {
        let server = (host.to_owned(), port);
        let kind = match self.known(&server, cert, pinned) {
            Ok(()) => return Ok(()),
            Err(kind) => kind,
        };
        // A CA-authorized renewal supersedes an old manual pin for this attempt.
        // Keep the manual pin unchanged; subsequent requests bind to the new fingerprint.
        let trusted_by_system = system_trust().await;
        if trusted_by_system && cert.name_matches {
            self.accepted = Some((server, cert.clone()));
            return Ok(());
        }
        // A reconnect never asks.
        if ctx.reconnect {
            return Err(match kind {
                CertificateKind::New => ConnectError::TrustRejected,
                CertificateKind::Changed { .. } => ConnectError::HostKeyChanged,
            });
        }
        let trusted = ctx
            .prompts
            .certificate(CertificateRequest {
                host: host.to_owned(),
                port,
                sha256: cert.sha256.clone(),
                subject: cert.subject.clone(),
                issuer: cert.issuer.clone(),
                not_before_ms: cert.not_before_ms,
                not_after_ms: cert.not_after_ms,
                trusted_by_system,
                name_matches: cert.name_matches,
                kind,
            })
            .await;
        if !trusted {
            return Err(ConnectError::TrustRejected);
        }
        if let Err(e) = pin(cert) {
            ctx.events.push(SessionEvent::Notice {
                message: notice_text("remember this certificate", &e),
            });
        }
        self.accepted = Some((server, cert.clone()));
        Ok(())
    }
}
