//! The listener and the per-connection protocol loop.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use ldap3_proto::control::LdapControl;
use ldap3_proto::proto::{
    LdapBindCred, LdapBindRequest, LdapBindResponse, LdapExtendedResponse, LdapMsg, LdapOp,
    LdapPartialAttribute, LdapResult, LdapResultCode, LdapSearchRequest, LdapSearchResultEntry,
    LdapSearchResultReference, LdapSearchScope,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;
use tokio_util::codec::Framed;
use tracing::{debug, trace};

use crate::directory::{norm_dn, Directory, Entry, Profile, SERVICE_PASSWORD};
use crate::filter;

/// Any byte stream a connection can run over. Boxed so a plain TCP stream can
/// be swapped for a TLS stream mid-connection (StartTLS) without rewriting the
/// loop.
pub(crate) trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
pub(crate) type BoxIo = Box<dyn Io>;

/// The StartTLS extended operation's OID (RFC 4511 section 4.14).
const OID_STARTTLS: &str = "1.3.6.1.4.1.1466.20037";

/// How long a TLS handshake may take before the connection is dropped.
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How a listener treats TLS.
#[derive(Clone)]
enum TlsMode {
    /// Plain LDAP.
    Plain,
    /// TLS from the first byte (LDAPS).
    Implicit(TlsAcceptor),
    /// Plain LDAP that must upgrade by StartTLS before binding or searching.
    StartTls(TlsAcceptor),
}

/// A running in-process LDAP server on `127.0.0.1`. Dropping it stops the
/// listener and ends every open connection.
pub struct LdapTestServer {
    directory: Directory,
    addr: SocketAddr,
    down: Arc<watch::Sender<bool>>,
    accept: JoinHandle<()>,
    scheme: &'static str,
    host: &'static str,
    starttls_used: Arc<AtomicBool>,
}

impl LdapTestServer {
    /// Serves `directory` over plain LDAP on `127.0.0.1:0`.
    pub async fn start(directory: Directory) -> std::io::Result<LdapTestServer> {
        Self::launch(directory, TlsMode::Plain, "ldap", "127.0.0.1").await
    }

    /// Serves `directory` over LDAPS (TLS from the first byte) on
    /// `127.0.0.1:0`. The URL names `localhost`, so clients verify the
    /// certificate's name.
    pub async fn start_ldaps(
        directory: Directory,
        tls: Arc<ServerConfig>,
    ) -> std::io::Result<LdapTestServer> {
        let mode = TlsMode::Implicit(TlsAcceptor::from(tls));
        Self::launch(directory, mode, "ldaps", "localhost").await
    }

    /// Serves `directory` over plain LDAP with StartTLS offered, on
    /// `127.0.0.1:0`. StartTLS is required: binds and searches before the
    /// upgrade get `confidentialityRequired` (13), and a second StartTLS on an
    /// upgraded connection gets `operationsError` (1).
    pub async fn start_with_starttls(
        directory: Directory,
        tls: Arc<ServerConfig>,
    ) -> std::io::Result<LdapTestServer> {
        let mode = TlsMode::StartTls(TlsAcceptor::from(tls));
        Self::launch(directory, mode, "ldap", "localhost").await
    }

    async fn launch(
        directory: Directory,
        mode: TlsMode,
        scheme: &'static str,
        host: &'static str,
    ) -> std::io::Result<LdapTestServer> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (tx, _rx) = watch::channel(false);
        let down = Arc::new(tx);
        let starttls_used = Arc::new(AtomicBool::new(false));
        let accept = tokio::spawn(accept_loop(
            listener,
            directory.clone(),
            down.clone(),
            mode,
            starttls_used.clone(),
        ));
        Ok(LdapTestServer {
            directory,
            addr,
            down,
            accept,
            scheme,
            host,
            starttls_used,
        })
    }

    /// The server's URL: `ldap://127.0.0.1:<port>` for plain LDAP,
    /// `ldaps://localhost:<port>` for LDAPS, `ldap://localhost:<port>` for
    /// StartTLS.
    pub fn url(&self) -> String {
        format!("{}://{}:{}", self.scheme, self.host, self.addr.port())
    }

    /// Whether any connection has upgraded with StartTLS. It becomes true when
    /// the server's handshake completes, which can be just after the client's
    /// does: assert it after a round trip on the upgraded connection.
    pub fn starttls_used(&self) -> bool {
        self.starttls_used.load(Ordering::SeqCst)
    }

    /// The directory being served.
    pub fn directory(&self) -> &Directory {
        &self.directory
    }

    /// While `down`, new connections are closed at once and open ones are
    /// dropped. `false` brings the server back.
    pub fn set_unreachable(&self, down: bool) {
        self.down.send_replace(down);
    }
}

impl Drop for LdapTestServer {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

async fn accept_loop(
    listener: TcpListener,
    directory: Directory,
    down: Arc<watch::Sender<bool>>,
    mode: TlsMode,
    used: Arc<AtomicBool>,
) {
    loop {
        let Ok((stream, peer)) = listener.accept().await else {
            return;
        };
        if *down.borrow() {
            trace!(%peer, "unreachable: closing");
            drop(stream);
            continue;
        }
        let rx = down.subscribe();
        let dir = directory.clone();
        let mode = mode.clone();
        let used = used.clone();
        tokio::spawn(async move {
            let mut rx = rx;
            let (io, tls) = match mode {
                TlsMode::Plain => (Box::new(stream) as BoxIo, None),
                TlsMode::StartTls(acceptor) => (Box::new(stream) as BoxIo, Some(acceptor)),
                TlsMode::Implicit(acceptor) => {
                    // A handshake that never finishes must not outlive the server.
                    let hs = tokio::select! {
                        _ = rx.wait_for(|d| *d) => return,
                        h = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)) => h,
                    };
                    match hs {
                        Ok(Ok(t)) => (Box::new(t) as BoxIo, None),
                        Ok(Err(e)) => {
                            debug!(%e, "tls handshake failed");
                            return;
                        }
                        Err(_) => {
                            debug!("tls handshake timed out");
                            return;
                        }
                    }
                }
            };
            serve_connection(io, dir, rx, tls, used).await;
        });
    }
}

/// Who the connection is bound as.
#[derive(PartialEq)]
enum Identity {
    Anonymous,
    Bound,
}

fn result(code: LdapResultCode, message: &str) -> LdapResult {
    LdapResult {
        code,
        matcheddn: String::new(),
        message: message.to_string(),
        referral: Vec::new(),
    }
}

fn reply(msgid: i32, op: LdapOp) -> LdapMsg {
    LdapMsg {
        msgid,
        op,
        ctrl: Vec::new(),
    }
}

/// Runs one connection. `starttls` is `Some` when this listener requires
/// StartTLS: it is cleared to a "done" state once the stream is upgraded.
async fn serve_connection(
    io: BoxIo,
    dir: Directory,
    mut down: watch::Receiver<bool>,
    starttls: Option<TlsAcceptor>,
    used: Arc<AtomicBool>,
) {
    let mut framed = Framed::new(io, crate::codec::Codec::default());
    let mut identity = Identity::Anonymous;
    let mut upgraded = false;
    loop {
        let msg = tokio::select! {
            // True when the server went down, or was dropped (sender gone).
            _ = down.wait_for(|d| *d) => return,
            m = framed.next() => match m {
                Some(Ok(m)) => m,
                _ => return,
            },
        };
        let LdapMsg { msgid, op, ctrl } = msg;
        let mut upgrade_now = false;
        let pre_tls = starttls.is_some() && !upgraded;
        let allowed_pre_tls = matches!(&op, LdapOp::UnbindRequest | LdapOp::AbandonRequest(_))
            || matches!(&op, LdapOp::ExtendedRequest(r) if r.name == OID_STARTTLS);
        let replies: Vec<LdapMsg> = if pre_tls && !allowed_pre_tls {
            vec![refuse_op(
                msgid,
                &op,
                LdapResultCode::ConfidentialityRequired,
                "StartTLS required",
            )]
        } else if let Some((code, why)) = control_refusal(&ctrl) {
            vec![refuse_op(msgid, &op, code, why)]
        } else {
            match op {
                LdapOp::UnbindRequest => return,
                LdapOp::AbandonRequest(_) => Vec::new(),
                LdapOp::BindRequest(req) => {
                    let (res, now) = bind(&dir, &req);
                    identity = now;
                    vec![reply(msgid, LdapOp::BindResponse(res))]
                }
                LdapOp::SearchRequest(req) => search(&dir, &identity, msgid, &req),
                LdapOp::ExtendedRequest(req) if req.name == OID_STARTTLS && starttls.is_some() => {
                    let (code, why) = if upgraded {
                        (LdapResultCode::OperationsError, "TLS already established")
                    } else {
                        upgrade_now = true;
                        (LdapResultCode::Success, "")
                    };
                    vec![reply(
                        msgid,
                        LdapOp::ExtendedResponse(LdapExtendedResponse {
                            res: result(code, why),
                            name: upgrade_now.then(|| OID_STARTTLS.to_string()),
                            value: None,
                        }),
                    )]
                }
                other => vec![refuse_op(
                    msgid,
                    &other,
                    LdapResultCode::UnwillingToPerform,
                    "operation not supported",
                )],
            }
        };
        for r in replies {
            tokio::select! {
                _ = down.wait_for(|d| *d) => return,
                sent = framed.send(r) => if sent.is_err() { return; },
            }
        }
        if upgrade_now {
            let Some(acceptor) = &starttls else { return };
            let parts = framed.into_parts();
            // Bytes already buffered behind the StartTLS request would be
            // plaintext the client never encrypted: refuse and close.
            if !parts.read_buf.is_empty() {
                debug!("data after StartTLS request: closing");
                return;
            }
            let hs = tokio::select! {
                _ = down.wait_for(|d| *d) => return,
                h = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(parts.io)) => h,
            };
            let Ok(Ok(tls)) = hs else {
                debug!("starttls handshake failed");
                return;
            };
            used.store(true, Ordering::SeqCst);
            upgraded = true;
            identity = Identity::Anonymous;
            framed = Framed::new(Box::new(tls) as BoxIo, crate::codec::Codec::default());
        }
    }
}

/// Refuses any request control the server does not deliberately ignore.
/// Only non-critical ManageDsaIT and PasswordPolicy controls are ignored;
/// paged results (not offered) and anything else get `unwillingToPerform`,
/// and a critical or unknown control gets `unavailableCriticalExtension`.
fn control_refusal(ctrl: &[LdapControl]) -> Option<(LdapResultCode, &'static str)> {
    use LdapControl as C;
    let mut refusal = None;
    for c in ctrl {
        let r = match c {
            C::ManageDsaIT { criticality: false }
            | C::PasswordPolicyRequest { criticality: false } => continue,
            C::SimplePagedResults { .. } => (
                LdapResultCode::UnwillingToPerform,
                "paged results not supported",
            ),
            C::Unknown { .. } => (
                LdapResultCode::UnavailableCriticalExtension,
                "control not supported",
            ),
            C::SyncRequest {
                criticality: true, ..
            }
            | C::ManageDsaIT { criticality: true }
            | C::PasswordPolicyRequest { criticality: true }
            | C::SearchOptions {
                criticality: true, ..
            }
            | C::ShowDeleted { criticality: true }
            | C::SdFlags {
                criticality: true, ..
            }
            | C::ExtendedDn {
                criticality: true, ..
            } => (
                LdapResultCode::UnavailableCriticalExtension,
                "critical control not supported",
            ),
            _ => (LdapResultCode::UnwillingToPerform, "control not supported"),
        };
        // A critical refusal wins over an unwilling one.
        if refusal.is_none() || r.0 == LdapResultCode::UnavailableCriticalExtension {
            refusal = Some(r);
        }
    }
    refusal
}

/// The response to an operation we refuse, in the response type that matches.
fn refuse_op(msgid: i32, op: &LdapOp, code: LdapResultCode, why: &str) -> LdapMsg {
    let r = result(code, why);
    let op = match op {
        LdapOp::ModifyRequest(_) => LdapOp::ModifyResponse(r),
        LdapOp::AddRequest(_) => LdapOp::AddResponse(r),
        LdapOp::DelRequest(_) => LdapOp::DelResponse(r),
        LdapOp::ModifyDNRequest(_) => LdapOp::ModifyDNResponse(r),
        LdapOp::CompareRequest(_) => LdapOp::CompareResult(r),
        LdapOp::SearchRequest(_) => LdapOp::SearchResultDone(r),
        LdapOp::BindRequest(_) => LdapOp::BindResponse(LdapBindResponse {
            res: r,
            saslcreds: None,
        }),
        // Fall back to an extended response for other operations.
        _ => LdapOp::ExtendedResponse(LdapExtendedResponse {
            res: r,
            name: None,
            value: None,
        }),
    };
    reply(msgid, op)
}

fn bind(dir: &Directory, req: &LdapBindRequest) -> (LdapBindResponse, Identity) {
    let mut s = dir.lock();
    s.bind_count += 1;
    let fail = |code: LdapResultCode, dn: &str, msg: &str| {
        (
            LdapBindResponse {
                res: LdapResult {
                    code,
                    matcheddn: dn.to_string(),
                    message: msg.to_string(),
                    referral: Vec::new(),
                },
                saslcreds: None,
            },
            Identity::Anonymous,
        )
    };
    if req.version != 3 {
        return fail(LdapResultCode::ProtocolError, "", "only LDAP version 3");
    }
    let password = match &req.cred {
        LdapBindCred::Simple(p) => p,
        _ => {
            return fail(
                LdapResultCode::AuthMethodNotSupported,
                "",
                "simple bind only",
            )
        }
    };
    // An empty password is an unauthenticated (anonymous) bind: answered with
    // success, and the connection stays anonymous. Clients must never rely on it.
    if password.is_empty() {
        return (LdapBindResponse::new_success(""), Identity::Anonymous);
    }
    let ad = s.profile == Profile::ActiveDirectory;
    let bad = |dn: &str| {
        let msg = if ad {
            "80090308: LdapErr: DSID-0C090569, comment: AcceptSecurityContext error, data 52e, v4563"
        } else {
            "Invalid credentials"
        };
        fail(LdapResultCode::InvalidCredentials, dn, msg)
    };
    if norm_dn(&req.dn) == norm_dn(&format!("cn=halo-svc,ou=service,{}", s.base)) {
        return if password == SERVICE_PASSWORD {
            (LdapBindResponse::new_success(""), Identity::Bound)
        } else {
            bad(&req.dn)
        };
    }
    let Some(user) = s.user_by_dn(&req.dn) else {
        return bad(&req.dn);
    };
    if &user.password != password {
        return bad(&req.dn);
    }
    if user.disabled {
        let msg = if ad {
            "80090308: LdapErr: DSID-0C090569, comment: AcceptSecurityContext error, data 533, v4563"
        } else {
            "Account locked"
        };
        return fail(LdapResultCode::InvalidCredentials, &req.dn, msg);
    }
    (LdapBindResponse::new_success(""), Identity::Bound)
}

fn in_scope(entry_dn: &str, base: &str, scope: &LdapSearchScope) -> bool {
    let e = norm_dn(entry_dn);
    let b = norm_dn(base);
    let under = e.ends_with(&format!(",{b}"));
    match scope {
        LdapSearchScope::Base => e == b,
        LdapSearchScope::OneLevel => under && e[..e.len() - b.len() - 1].split(',').count() == 1,
        LdapSearchScope::Subtree => e == b || under,
        LdapSearchScope::Children => under,
    }
}

fn search(
    dir: &Directory,
    identity: &Identity,
    msgid: i32,
    req: &LdapSearchRequest,
) -> Vec<LdapMsg> {
    let done = |code: LdapResultCode, msg: &str| {
        vec![reply(msgid, LdapOp::SearchResultDone(result(code, msg)))]
    };
    let profile = dir.profile();
    if *identity == Identity::Anonymous {
        return match profile {
            Profile::ActiveDirectory => done(
                LdapResultCode::OperationsError,
                "000004DC: LdapErr: DSID-0C090A5C, comment: In order to perform this operation a successful bind must be completed on the connection., data 0, v4563",
            ),
            Profile::Generic => done(
                LdapResultCode::InsufficentAccessRights,
                "authentication required",
            ),
        };
    }
    if let Err(filter::Unsupported(what)) = filter::validate(&req.filter, profile) {
        debug!(%what, "refusing unsupported filter");
        return done(
            LdapResultCode::UnwillingToPerform,
            &format!("unsupported filter: {what}"),
        );
    }
    let s = dir.lock();
    let entries = s.entries();
    if !entries.iter().any(|e| norm_dn(&e.dn) == norm_dn(&req.base)) {
        return done(LdapResultCode::NoSuchObject, "no such base");
    }
    let client_limit = usize::try_from(req.sizelimit).unwrap_or(0);
    let limit = match (client_limit, s.server_size_limit) {
        (0, n) | (n, 0) => n,
        (a, b) => a.min(b),
    };
    let mut out = Vec::new();
    let mut exceeded = false;
    for e in entries
        .iter()
        .filter(|e| in_scope(&e.dn, &req.base, &req.scope))
        .filter(|e| s.hidden_dn.as_ref().is_none_or(|dn| *dn != norm_dn(&e.dn)))
        .filter(|e| filter::matches(&s, e, &req.filter))
    {
        if limit > 0 && out.len() >= limit {
            exceeded = true;
            break;
        }
        out.push(reply(
            msgid,
            LdapOp::SearchResultEntry(project(e, &req.attrs, req.typesonly)),
        ));
    }
    if matches!(req.scope, LdapSearchScope::Subtree) {
        for (base, url) in &s.referrals {
            if in_scope(base, &req.base, &req.scope) {
                out.push(reply(
                    msgid,
                    LdapOp::SearchResultReference(LdapSearchResultReference {
                        uris: vec![url.clone()],
                    }),
                ));
            }
        }
    }
    drop(s);
    let (code, msg) = if exceeded {
        (LdapResultCode::SizeLimitExceeded, "size limit exceeded")
    } else {
        (LdapResultCode::Success, "")
    };
    out.push(reply(msgid, LdapOp::SearchResultDone(result(code, msg))));
    out
}

/// The requested attributes: `*` or none = all, `1.1` = none, else by name.
fn project(e: &Entry, wanted: &[String], types_only: bool) -> LdapSearchResultEntry {
    let all = wanted.is_empty() || wanted.iter().any(|a| a == "*");
    let none = !all && wanted.iter().all(|a| a == "1.1");
    let attributes = e
        .attrs
        .iter()
        .filter(|(n, _)| !none && (all || wanted.iter().any(|w| w.eq_ignore_ascii_case(n))))
        .map(|(n, v)| LdapPartialAttribute {
            atype: n.clone(),
            vals: if types_only { Vec::new() } else { v.clone() },
        })
        .collect();
    LdapSearchResultEntry {
        dn: e.dn.clone(),
        attributes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;
    use tokio::time::{timeout, Duration};

    #[tokio::test]
    async fn blocked_reply_stops_on_outage_or_server_drop() {
        for outage in [true, false] {
            let (client, server) = tokio::io::duplex(1);
            let (down, rx) = watch::channel(false);
            let task = tokio::spawn(serve_connection(
                Box::new(server),
                Directory::new(Profile::Generic, "dc=test"),
                rx,
                None,
                Arc::new(AtomicBool::new(false)),
            ));
            let mut client = Framed::new(client, crate::codec::Codec::default());
            client
                .send(reply(
                    1,
                    LdapOp::BindRequest(LdapBindRequest {
                        version: 3,
                        dn: String::new(),
                        cred: LdapBindCred::Simple(String::new()),
                    }),
                ))
                .await
                .unwrap();
            // Reading one byte proves the reply started. The rest cannot fit.
            timeout(Duration::from_secs(2), client.get_mut().read_u8())
                .await
                .unwrap()
                .unwrap();
            if outage {
                down.send(true).unwrap();
            } else {
                drop(down);
            }
            timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap();
        }
    }
}
