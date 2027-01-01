//! Connecting: TCP, X.224 negotiation, our TLS upgrade (§4–§5 of the spec),
//! then, once the caller trusts the certificate, CredSSP and the rest of the
//! connection sequence.

use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use ironrdp_cliprdr::CliprdrClient;
use ironrdp_connector::credssp::KerberosConfig;
use ironrdp_connector::sspi::credssp::NStatusCode;
use ironrdp_connector::sspi::generator::NetworkRequest;
use ironrdp_connector::{
    BitmapConfig, ClientConnector, ConnectionOutcome, ConnectionResult, ConnectorError,
    ConnectorErrorKind, Credentials, DesktopSize, ServerName,
};
use ironrdp_displaycontrol::client::DisplayControlClient;
use ironrdp_dvc::DrdynvcClient;
use ironrdp_pdu::gcc::{
    ClientClusterData, ConnectionType, KeyboardType, RedirectionFlags, RedirectionVersion,
};
use ironrdp_pdu::nego::FailureCode;
use ironrdp_pdu::rdp::capability_sets::{
    client_codecs_capabilities, MajorPlatformType, RailSupportLevel,
};
use ironrdp_pdu::rdp::client_info::{CompressionType, PerformanceFlags};
use ironrdp_pdu::rdp::server_redirection::ServerRedirectionPdu;
use ironrdp_rdpdr::{NoopRdpdrBackend, Rdpdr};
use ironrdp_rdpsnd::client::Rdpsnd;
use ironrdp_tokio::{NetworkClient, TokioFramed};
use socket2::{SockRef, TcpKeepalive};
use tokio::net::TcpStream;
use tokio::time::{timeout_at, Instant};
use tokio_rustls::rustls::pki_types::CertificateDer;
use zeroize::Zeroizing;

use crate::clipboard::{ClipBackend, ClipEvent};
use crate::display::DisplayRequest;
use crate::error::RdpError;
use crate::rail::{RailClient, RailEvent, RemoteApp};
use crate::session::ReconnectCookie;
use crate::sound::{AudioQueue, Speaker};
use halo_tls::{system_trust, within, CertInfo, Presented, TlsStream, SYSTEM_TRUST_LIMIT};

/// A user name, domain and password for NLA or automatic sign-in.
#[derive(Clone, PartialEq, Eq)]
pub struct RdpCredential {
    pub username: String,
    pub domain: Option<String>,
    pub password: Zeroizing<String>,
}

impl fmt::Debug for RdpCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RdpCredential")
            .field("username", &self.username)
            .field("domain", &self.domain)
            .field("password", &"***")
            .finish()
    }
}

impl RdpCredential {
    /// Splits a vault user name into NTLM's user and domain (spec §4): a
    /// non-empty `domain` wins; otherwise `DOMAIN\user` splits at the first
    /// backslash, and `user@domain` stays whole with no domain.
    pub fn new(username: &str, domain: &str, password: Zeroizing<String>) -> Self {
        let domain = domain.trim();
        let (username, domain) = if !domain.is_empty() {
            (username.to_owned(), Some(domain.to_owned()))
        } else if let Some((d, u)) = username.split_once('\\') {
            (u.to_owned(), Some(d.to_owned()))
        } else {
            (username.to_owned(), None)
        };
        Self {
            username,
            domain,
            password,
        }
    }
}

/// Where sound plays (the `audio` setting).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audio {
    /// On this device, over the sound channel.
    Local,
    /// On the remote computer. IronRDP 0.11 can't set `INFO_REMOTECONSOLEAUDIO`,
    /// so this behaves as `Off` for now.
    Remote,
    Off,
}

/// Everything one connection attempt needs.
#[derive(Clone)]
pub struct ConnectParams {
    pub host: String,
    pub port: u16,
    /// Network Level Authentication (CredSSP). Off means TLS only.
    pub nla: bool,
    pub desktop: DisplayRequest,
    /// 16, 24 or 32. RemoteFX is offered only at 32.
    pub color_depth: u32,
    pub audio: Audio,
    pub clipboard: bool,
    /// A Windows keyboard layout id (see [`crate::layout`]).
    pub keyboard_layout: u32,
    /// Shown on the server as the client's computer name.
    pub client_name: String,
    /// Applies to the TCP and TLS steps, and again to signing in.
    pub timeout: Duration,
    /// Test-only roots for the "trusted by this device" check.
    pub extra_roots: Vec<CertificateDer<'static>>,
    /// From the last connection to this server, so Windows resumes the session.
    pub reconnect_cookie: Option<ReconnectCookie>,
    /// Launch this program as a RemoteApp instead of showing the desktop.
    pub remote_app: Option<RemoteApp>,
    /// The Connection Broker's routing string (`loadbalanceinfo` in a `.rdp`
    /// file), sent in place of the user-name cookie.
    pub load_balance_info: Option<String>,
    /// Set when following a broker's redirection to the session host.
    pub redirected: Option<RedirectTicket>,
}

/// What a redirected connection sends to the server it was sent to.
#[derive(Clone)]
pub struct RedirectTicket {
    pub session_id: u32,
    /// Replaces the password in the Client Info PDU when the broker sent one.
    pub password_cookie: Option<Vec<u8>>,
}

impl fmt::Debug for RedirectTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RedirectTicket")
            .field("session_id", &self.session_id)
            .field(
                "password_cookie",
                &self.password_cookie.as_ref().map(|_| "***"),
            )
            .finish()
    }
}

/// A Connection Broker's answer: connect again, to `target`.
#[derive(Clone)]
pub struct Redirect {
    /// The session host's name or address, when the broker gave one.
    pub target: Option<String>,
    /// The routing token to send to the target, without its CRLF.
    pub load_balance_info: Option<String>,
    pub ticket: RedirectTicket,
}

impl fmt::Debug for Redirect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Redirect")
            .field("target", &self.target)
            .field("load_balance_info", &self.load_balance_info)
            .field("ticket", &self.ticket)
            .finish()
    }
}

impl Redirect {
    fn from_pdu(pdu: &ServerRedirectionPdu) -> Self {
        let target = pdu
            .target_fqdn
            .clone()
            .or_else(|| pdu.target_net_address.clone())
            .or_else(|| pdu.target_net_addresses.as_ref()?.first().cloned())
            .map(|t| t.trim_end_matches('\0').to_owned())
            .filter(|t| !t.is_empty());
        let load_balance_info = pdu.load_balance_info.as_ref().map(|lb| {
            String::from_utf8_lossy(lb)
                .trim_end_matches(['\r', '\n', '\0'])
                .to_owned()
        });
        Self {
            target,
            load_balance_info,
            ticket: RedirectTicket {
                session_id: pdu.session_id,
                password_cookie: pdu.password.clone(),
            },
        }
    }
}

/// How signing in ended.
pub enum SignedIn {
    Connected(Box<Connected>),
    /// A Connection Broker sent the client elsewhere.
    Redirected(Redirect),
}

impl ConnectParams {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            nla: true,
            desktop: DisplayRequest::fit(1024, 768, 100),
            color_depth: 32,
            audio: Audio::Local,
            clipboard: true,
            keyboard_layout: crate::layout::US,
            client_name: "Halo".into(),
            timeout: Duration::from_secs(15),
            extra_roots: Vec::new(),
            reconnect_cookie: None,
            remote_app: None,
            load_balance_info: None,
            redirected: None,
        }
    }
}

pub(crate) type Framed = TokioFramed<TlsStream>;

/// TLS is up and the server's certificate is known; nothing else has been
/// sent. The caller decides whether to trust [`Handshake::certificate`], then
/// signs in.
pub struct Handshake {
    framed: Framed,
    connector: ClientConnector,
    upgraded: ironrdp_tokio::Upgraded,
    certificate: CertInfo,
    presented: Presented,
    params: ConnectParams,
    clip_events: Option<halo_bounded_queue::Receiver<ClipEvent>>,
    audio: Option<Arc<AudioQueue>>,
    rail_events: Option<halo_bounded_queue::Receiver<RailEvent>>,
}

/// Signed in: the session can start.
pub struct Connected {
    pub(crate) framed: Framed,
    pub(crate) result: ConnectionResult,
    pub(crate) clip_events: Option<halo_bounded_queue::Receiver<ClipEvent>>,
    pub(crate) audio: Option<Arc<AudioQueue>>,
    pub(crate) rail_events: Option<halo_bounded_queue::Receiver<RailEvent>>,
}

impl Connected {
    /// The desktop size the server chose.
    pub fn desktop_size(&self) -> (u16, u16) {
        (
            self.result.desktop_size.width,
            self.result.desktop_size.height,
        )
    }
}

/// K64 bulk compression, except while recording a capture: each recorded
/// frame must decode on its own.
fn compression() -> Option<CompressionType> {
    #[cfg(feature = "capture")]
    if crate::capture::Recorder::path().is_some() {
        return None;
    }
    Some(CompressionType::K64)
}

fn config(params: &ConnectParams) -> Result<ironrdp_connector::Config, RdpError> {
    let codecs: &[&str] = if params.color_depth == 32 {
        &["remotefx:on"]
    } else {
        &["remotefx:off"]
    };
    let codecs = client_codecs_capabilities(codecs).map_err(RdpError::Protocol)?;
    let size = |v: u32| u16::try_from(v).unwrap_or(u16::MAX);
    Ok(ironrdp_connector::Config {
        desktop_size: DesktopSize {
            width: size(params.desktop.width),
            height: size(params.desktop.height),
        },
        monitor_layout: None,
        desktop_scale_factor: params.desktop.scale_percent,
        enable_tls: true,
        enable_credssp: params.nla,
        enable_standard_rdp_security: false,
        credentials: Credentials::UsernamePassword {
            username: String::new(),
            password: String::new(),
        },
        domain: None,
        client_build: 0,
        client_name: params.client_name.clone(),
        keyboard_type: KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_functional_keys_count: 12,
        keyboard_layout: params.keyboard_layout,
        connection_type: ConnectionType::Lan,
        ime_file_name: String::new(),
        bitmap: Some(BitmapConfig {
            lossy_compression: true,
            color_depth: params.color_depth,
            codecs,
        }),
        dig_product_id: String::new(),
        client_dir: String::new(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        remote_application_mode: params.remote_app.is_some(),
        rail_support_level: if params.remote_app.is_some() {
            RailSupportLevel::SUPPORTED | RailSupportLevel::HANDSHAKE_EX_SUPPORTED
        } else {
            RailSupportLevel::empty()
        },
        platform: if cfg!(target_os = "ios") {
            MajorPlatformType::IOS
        } else {
            MajorPlatformType::MACINTOSH
        },
        hardware_id: None,
        request_data: None,
        autologon: false,
        enable_audio_playback: params.audio == Audio::Local,
        enable_audio_capture: false,
        performance_flags: PerformanceFlags::default(),
        license_cache: None,
        timezone_info: Default::default(),
        compression_type: compression(),
        enable_server_pointer: true,
        pointer_software_rendering: false,
        multitransport_flags: None,
        support_dyn_vc_gfx_protocol: false,
    })
}

/// A connector, with what its clipboard, sound and RemoteApp channels hand back.
struct Channels {
    connector: ClientConnector,
    clip_events: Option<halo_bounded_queue::Receiver<ClipEvent>>,
    audio: Option<Arc<AudioQueue>>,
    rail_events: Option<halo_bounded_queue::Receiver<RailEvent>>,
}

/// The connector with this connection's channels: Display Control always,
/// the clipboard and sound when they're on.
fn connector(params: &ConnectParams, client_addr: SocketAddr) -> Result<Channels, RdpError> {
    let display =
        DrdynvcClient::new().with_dynamic_channel(DisplayControlClient::new(|_| Ok(Vec::new())));
    let mut connector =
        ClientConnector::new(config(params)?, client_addr).with_static_channel(display);
    let mut clip_events = None;
    if params.clipboard {
        let (tx, rx) = halo_bounded_queue::channel(ClipEvent::cost);
        connector =
            connector.with_static_channel(CliprdrClient::new(Box::new(ClipBackend { events: tx })));
        clip_events = Some(rx);
    }
    let mut audio = None;
    if params.audio == Audio::Local {
        let queue = Arc::new(AudioQueue::default());
        connector = connector.with_static_channel(Rdpsnd::new(Box::new(Speaker {
            queue: queue.clone(),
        })));
        // Windows starts the sound channel only once device redirection is
        // also open, so an empty one (no drives or printers) goes with it.
        connector = connector.with_static_channel(Rdpdr::new(
            Box::new(NoopRdpdrBackend),
            params.client_name.clone(),
        ));
        audio = Some(queue);
    }
    let mut rail_events = None;
    if let Some(app) = &params.remote_app {
        let (tx, rx) = halo_bounded_queue::channel(crate::rail::cost);
        let size = |v: u32| u16::try_from(v).unwrap_or(u16::MAX);
        let rail = RailClient::new(
            app,
            size(params.desktop.width),
            size(params.desktop.height),
            tx,
        )
        .map_err(RdpError::Unsupported)?;
        connector = connector.with_static_channel(rail);
        rail_events = Some(rx);
    }
    if let Some(info) = &params.load_balance_info {
        connector = connector.with_load_balance_info(info.clone());
    }
    if params.remote_app.is_some() || params.redirected.is_some() {
        let mut flags = RedirectionFlags::REDIRECTION_SUPPORTED;
        let mut redirected_session_id = 0;
        if let Some(ticket) = &params.redirected {
            flags |= RedirectionFlags::REDIRECTED_SESSION_FIELD_VALID;
            redirected_session_id = ticket.session_id;
            if let Some(cookie) = &ticket.password_cookie {
                connector = connector.with_redirection_password_cookie(cookie.clone());
            }
        }
        connector = connector.with_cluster_data(ClientClusterData {
            flags,
            redirection_version: RedirectionVersion::V4,
            redirected_session_id,
        });
    }
    Ok(Channels {
        connector,
        clip_events,
        audio,
        rail_events,
    })
}

/// Opens TCP, negotiates security and upgrades to TLS. Nothing but the
/// negotiation request is sent before the caller has seen the certificate.
pub async fn connect(params: &ConnectParams) -> Result<Handshake, RdpError> {
    let deadline = Instant::now() + params.timeout;
    let addrs: Vec<SocketAddr> = match timeout_at(
        deadline,
        tokio::net::lookup_host((params.host.as_str(), params.port)),
    )
    .await
    {
        Err(_) => return Err(RdpError::Timeout),
        Ok(Err(_)) => return Err(RdpError::Dns),
        Ok(Ok(addrs)) => addrs.collect(),
    };
    if addrs.is_empty() {
        return Err(RdpError::Dns);
    }
    let mut last = RdpError::Unreachable;
    let mut tcp = None;
    for addr in addrs {
        match timeout_at(deadline, TcpStream::connect(addr)).await {
            Err(_) => return Err(RdpError::Timeout),
            Ok(Err(e)) => last = e.into(),
            Ok(Ok(s)) => {
                tcp = Some(s);
                break;
            }
        }
    }
    let tcp = tcp.ok_or(last)?;
    let _ = tcp.set_nodelay(true);
    // An idle session learns the server is gone only by sending: a reset that
    // never arrives (lost, suppressed by macOS RST rate limiting, or a dead
    // network) leaves the reader waiting. Probing after 5 s idle notices within
    // about 11 s; each probe is one empty segment.
    let keepalive = TcpKeepalive::new()
        .with_time(Duration::from_secs(5))
        .with_interval(Duration::from_secs(2))
        .with_retries(3);
    let _ = SockRef::from(&tcp).set_tcp_keepalive(&keepalive);
    let client_addr = tcp.local_addr()?;

    let Channels {
        mut connector,
        clip_events,
        audio,
        rail_events,
    } = connector(params, client_addr)?;
    if let Some(cookie) = &params.reconnect_cookie {
        connector = connector.with_auto_reconnect_cookie(cookie.0.clone());
    }
    let mut framed = TokioFramed::new(tcp);
    let should_upgrade = timeout_at(
        deadline,
        ironrdp_tokio::connect_begin(&mut framed, &mut connector),
    )
    .await
    .map_err(|_| RdpError::Timeout)?
    .map_err(from_connector)?;
    let (tcp, leftover) = framed.into_inner();
    check_upgrade_buffer(&leftover)?;
    // RDP's TLS carries CredSSP, which needs no ALPN.
    let (tls, presented) = timeout_at(deadline, halo_tls::connect(tcp, &params.host, &[]))
        .await
        .map_err(|_| RdpError::Timeout)??;
    let certificate = CertInfo::parse(presented.leaf.as_ref(), &params.host)?;
    let upgraded = ironrdp_tokio::mark_as_upgraded(should_upgrade, &mut connector);
    Ok(Handshake {
        framed: TokioFramed::new(tls),
        connector,
        upgraded,
        certificate,
        presented,
        params: params.clone(),
        clip_events,
        audio,
        rail_events,
    })
}

fn check_upgrade_buffer(bytes: &[u8]) -> Result<(), RdpError> {
    if bytes.is_empty() {
        Ok(())
    } else {
        Err(RdpError::Protocol(
            "unexpected plaintext at TLS upgrade".into(),
        ))
    }
}

/// CredSSP only needs the network for Kerberos, which v1 doesn't do.
struct NoNetwork;

impl NetworkClient for NoNetwork {
    async fn send(
        &mut self,
        _request: &NetworkRequest,
    ) -> ironrdp_connector::ConnectorResult<Vec<u8>> {
        Err(ironrdp_connector::general_err!(
            "Kerberos sign-in isn't supported"
        ))
    }
}

impl Handshake {
    pub fn certificate(&self) -> &CertInfo {
        &self.certificate
    }

    /// Whether the system's certificate authorities vouch for the server's
    /// certificate. Information for the prompt only: it asks the OS off the
    /// runtime, and gives up after `SYSTEM_TRUST_LIMIT` and answers false.
    /// The future owns what it needs (a `Handshake` is not `Sync`, so it must
    /// not hold `&self` across the wait).
    pub fn system_trust(&self) -> impl Future<Output = bool> + Send + 'static {
        let leaf = self.presented.leaf.clone();
        let chain = self.presented.chain.clone();
        let host = self.params.host.clone();
        let roots = self.params.extra_roots.clone();
        within(SYSTEM_TRUST_LIMIT, move || {
            system_trust(&leaf, &chain, &host, roots)
        })
    }

    /// Whether the server chose NLA, so signing in needs a credential first.
    pub fn uses_nla(&self) -> bool {
        self.connector.should_perform_credssp()
    }

    /// Signs in and finishes the connection sequence. With NLA a credential
    /// is required; without it, a credential is sent for automatic sign-in.
    pub async fn sign_in(self, credential: Option<&RdpCredential>) -> Result<Connected, RdpError> {
        match self.sign_in_or_redirect(credential).await? {
            SignedIn::Connected(c) => Ok(*c),
            SignedIn::Redirected(_) => Err(RdpError::Unsupported(
                "This computer redirects to another server, which Halo doesn't support yet.".into(),
            )),
        }
    }

    /// As [`Self::sign_in`], but hands back a Connection Broker's redirection
    /// for the caller to follow.
    pub async fn sign_in_or_redirect(
        mut self,
        credential: Option<&RdpCredential>,
    ) -> Result<SignedIn, RdpError> {
        if self.params.nla && !self.uses_nla() {
            return Err(RdpError::Unsupported(
                "This computer did not offer Network Level Authentication.".into(),
            ));
        }
        if let Some(c) = credential {
            self.connector.config.credentials = Credentials::UsernamePassword {
                username: c.username.clone(),
                password: c.password.as_str().to_owned(),
            };
            self.connector.config.domain = c.domain.clone();
            self.connector.config.autologon = !self.uses_nla();
        } else if self.uses_nla() {
            return Err(RdpError::AuthFailed(None));
        }
        let deadline = Instant::now() + self.params.timeout;
        let outcome = timeout_at(
            deadline,
            ironrdp_tokio::connect_finalize(
                self.upgraded,
                self.connector,
                &mut self.framed,
                &mut NoNetwork,
                ServerName::new(self.params.host),
                self.certificate.public_key,
                None::<KerberosConfig>,
            ),
        )
        .await
        .map_err(|_| RdpError::Timeout)?
        .map_err(from_connector)?;
        match outcome {
            ConnectionOutcome::Connected(result)
                if crate::display::too_big(
                    result.desktop_size.width,
                    result.desktop_size.height,
                ) =>
            {
                Err(RdpError::Protocol("the desktop is too big".into()))
            }
            ConnectionOutcome::Connected(result) => Ok(SignedIn::Connected(Box::new(Connected {
                framed: self.framed,
                result,
                clip_events: self.clip_events,
                audio: self.audio,
                rail_events: self.rail_events,
            }))),
            ConnectionOutcome::Redirected(redirection) => {
                Ok(SignedIn::Redirected(Redirect::from_pdu(&redirection)))
            }
        }
    }
}

/// What the user is told when Windows refuses a sign-in (spec §4).
pub fn sign_in_message(status: u32) -> Option<&'static str> {
    Some(match NStatusCode(status) {
        NStatusCode::LOGON_FAILURE => "The user name or password is incorrect.",
        NStatusCode::PASSWORD_EXPIRED | NStatusCode::PASSWORD_MUST_CHANGE => {
            "The password has expired."
        }
        NStatusCode::ACCOUNT_LOCKED_OUT => "The account is locked.",
        NStatusCode::ACCOUNT_DISABLED => "The account is disabled.",
        NStatusCode::LOGON_TYPE_NOT_GRANTED | NStatusCode::ACCOUNT_RESTRICTION => {
            "This account isn't allowed to sign in remotely."
        }
        _ => return None,
    })
}

fn negotiation_message(code: FailureCode) -> String {
    match code {
        FailureCode::HYBRID_REQUIRED_BY_SERVER => {
            "This computer requires Network Level Authentication. Turn on NLA for this connection."
                .into()
        }
        FailureCode::SSL_NOT_ALLOWED_BY_SERVER => {
            "This computer only offers RDP without TLS.".into()
        }
        other => format!("The computer refused the connection's security ({other})."),
    }
}

/// Finds an I/O error inside a connector error, if one caused it.
fn io_cause<'a>(e: &'a (dyn std::error::Error + 'static)) -> Option<&'a std::io::Error> {
    let mut source = Some(e);
    while let Some(err) = source {
        if let Some(io) = err.downcast_ref::<std::io::Error>() {
            return Some(io);
        }
        source = err.source();
    }
    None
}

pub(crate) fn from_connector(e: ConnectorError) -> RdpError {
    match e.kind() {
        ConnectorErrorKind::Credssp(sspi) => RdpError::AuthFailed(
            sspi.nstatus
                .and_then(|s| sign_in_message(s.0))
                .map(Into::into),
        ),
        ConnectorErrorKind::AccessDenied => RdpError::AuthFailed(None),
        ConnectorErrorKind::Negotiation(failure) => {
            RdpError::Unsupported(negotiation_message(failure.code()))
        }
        _ => match io_cause(&e) {
            Some(io) => RdpError::from(std::io::Error::from(io.kind())),
            None => RdpError::Protocol(e.to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tls_upgrade_requires_an_empty_read_buffer() {
        assert!(check_upgrade_buffer(&[]).is_ok());
        assert!(matches!(
            check_upgrade_buffer(&[1]),
            Err(RdpError::Protocol(_))
        ));
    }

    #[test]
    fn sound_brings_an_empty_device_redirection_channel() {
        let addr: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let mut params = ConnectParams::new("pc01", 3389);
        let Channels {
            connector: c,
            audio,
            ..
        } = connector(&params, addr).unwrap();
        assert!(audio.is_some());
        assert!(c.static_channels.get_by_type::<Rdpsnd>().is_some());
        assert!(c.static_channels.get_by_type::<Rdpdr>().is_some());

        params.audio = Audio::Off;
        let Channels {
            connector: c,
            audio,
            ..
        } = connector(&params, addr).unwrap();
        assert!(audio.is_none());
        assert!(c.static_channels.get_by_type::<Rdpsnd>().is_none());
        assert!(c.static_channels.get_by_type::<Rdpdr>().is_none());
    }

    #[test]
    fn a_remote_app_brings_the_rail_channel_and_remoteapp_mode() {
        let addr: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let mut params = ConnectParams::new("pc01", 3389);
        let Channels {
            connector: c,
            rail_events,
            ..
        } = connector(&params, addr).unwrap();
        assert!(rail_events.is_none());
        assert!(c.static_channels.get_by_type::<RailClient>().is_none());
        assert!(!c.config.remote_application_mode);

        params.remote_app = Some(RemoteApp {
            program: "||Notepad".into(),
            arguments: String::new(),
            working_dir: String::new(),
        });
        let Channels {
            connector: c,
            rail_events,
            ..
        } = connector(&params, addr).unwrap();
        assert!(rail_events.is_some());
        assert!(c.static_channels.get_by_type::<RailClient>().is_some());
        assert!(c.config.remote_application_mode);
        assert!(c
            .config
            .rail_support_level
            .contains(RailSupportLevel::SUPPORTED));
    }

    #[test]
    fn redirections_keep_the_target_and_routing_token() {
        let mut pdu = ServerRedirectionPdu {
            session_id: 7,
            target_net_address: Some("192.0.2.1\0".into()),
            load_balance_info: Some(b"Cookie: msts=1.2.0000\r\n".to_vec()),
            ..Default::default()
        };
        let r = Redirect::from_pdu(&pdu);
        assert_eq!(r.target.as_deref(), Some("192.0.2.1"));
        assert_eq!(
            r.load_balance_info.as_deref(),
            Some("Cookie: msts=1.2.0000")
        );
        assert_eq!(r.ticket.session_id, 7);
        assert!(r.ticket.password_cookie.is_none());
        pdu.password = Some(b"secret".to_vec());
        let r = Redirect::from_pdu(&pdu);
        assert!(format!("{r:?}").contains("***"));
    }

    #[test]
    fn user_names_split_into_user_and_domain() {
        let pw = || Zeroizing::new("pw".to_owned());
        let c = RdpCredential::new("CORP\\alice", "", pw());
        assert_eq!(
            (c.username.as_str(), c.domain.as_deref()),
            ("alice", Some("CORP"))
        );
        let c = RdpCredential::new(".\\admin", "", pw());
        assert_eq!(
            (c.username.as_str(), c.domain.as_deref()),
            ("admin", Some("."))
        );
        let c = RdpCredential::new("alice@outlook.com", "", pw());
        assert_eq!(
            (c.username.as_str(), c.domain.as_deref()),
            ("alice@outlook.com", None)
        );
        let c = RdpCredential::new("alice", " CORP ", pw());
        assert_eq!(
            (c.username.as_str(), c.domain.as_deref()),
            ("alice", Some("CORP"))
        );
        assert!(!format!("{c:?}").contains("pw\""));
    }

    #[test]
    fn sign_in_failures_have_messages() {
        assert_eq!(
            sign_in_message(0xc000_006d),
            Some("The user name or password is incorrect.")
        );
        assert_eq!(
            sign_in_message(0xc000_0224),
            Some("The password has expired.")
        );
        assert_eq!(sign_in_message(0xc000_0234), Some("The account is locked."));
        assert_eq!(
            sign_in_message(0xc000_015b),
            Some("This account isn't allowed to sign in remotely.")
        );
        assert_eq!(sign_in_message(0x1234), None);
    }

    #[test]
    fn negotiation_failures_explain_themselves() {
        assert!(negotiation_message(FailureCode::HYBRID_REQUIRED_BY_SERVER).contains("Turn on NLA"));
        assert_eq!(
            negotiation_message(FailureCode::SSL_NOT_ALLOWED_BY_SERVER),
            "This computer only offers RDP without TLS."
        );
    }
}
