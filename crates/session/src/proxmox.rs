//! Proxmox VE consoles for the session layer (spec §7): the server's
//! certificate is trusted first, then the API token signs in, a stopped guest
//! is started on request, and the guest's VNC console is opened over a
//! WebSocket. Power actions run as one-off API calls beside the console.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_framebuffer::Framebuffer;
use halo_proto_proxmox::model::{GuestState, GuestStatus, TaskState};
use halo_proto_proxmox::{tls, ws, Api, ProxmoxError};
use halo_proto_vnc::messages::SEC_VNC;
use halo_proto_vnc::{connect_stream, VncError};
use tokio::sync::mpsc;
use tokio::time::Instant;

pub use halo_proto_proxmox::model::{GuestRef, Kind as GuestKind};
pub use halo_proto_proxmox::ApiToken;

use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
use crate::events::{
    CertificateKind, CredentialPromptKind, GuestPower, InputEvent, NetworkKind, PowerAction,
    PromptReason, RemoteSize, SessionEvent, SessionState, TermSize,
};
use crate::prompts::{CertificateRequest, CredentialRequest};
use crate::rdp::PinnedCertInfo;
use crate::ssh::{notice_text, EnvError, SaveOffer};
use crate::vnc::{from_vnc, server_message, start_session, VncSessionReader, VncSessionWriter};
use halo_proto_rdp::CertInfo;

/// How long the TLS connection, the console's upgrade and the VNC greeting may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// A host and port: typed tokens and accepted certificates belong to one server.
type Server = (String, u16);

/// The guest a computer opens, and the name to show for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxmoxGuestTarget {
    pub guest: GuestRef,
    /// Display only, from the picker; the guest's own name wins when Proxmox gives one.
    pub name: Option<String>,
}

/// Everything one connect attempt needs, resolved from the vault.
#[derive(Debug, Clone)]
pub struct ProxmoxTarget {
    pub host: String,
    pub port: u16,
    /// `None` until the user has chosen a guest.
    pub guest: Option<ProxmoxGuestTarget>,
    /// The saved API token, if any.
    pub token: Option<ApiToken>,
    /// No input or clipboard is sent.
    pub view_only: bool,
    pub save: SaveOffer,
}

/// The vault, as seen by a Proxmox session.
pub trait ProxmoxEnvironment: Send + Sync + 'static {
    /// Re-read before every attempt, so edits apply on the next reconnect.
    fn resolve(&self) -> Result<ProxmoxTarget, EnvError>;
    fn pinned_cert(&self, host: &str, port: u16) -> Result<Option<PinnedCertInfo>, EnvError>;
    /// Pins `cert` for this server, replacing any pin.
    fn pin_cert(&self, host: &str, port: u16, cert: &CertInfo) -> Result<(), EnvError>;
    /// Called after a successful sign-in, only when the user chose "Save".
    fn save_typed(&self, typed: &ApiToken) -> Result<(), EnvError>;
}

/// How long the driver waits for things. The defaults are the spec's; tests
/// shorten them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxmoxLimits {
    /// For a stopped guest to run after Start.
    pub start: Duration,
    /// For a Shut Down to finish.
    pub shutdown: Duration,
    /// For any other power action to finish.
    pub other: Duration,
    /// Between questions to Proxmox while waiting.
    pub poll: Duration,
    /// After this session's Reboot or Reset, how long a reconnect that finds
    /// the guest stopped keeps retrying instead of giving up to the off state
    /// (a reboot is a shutdown plus a start, so it shows stopped for a while).
    pub restart_grace: Duration,
}

/// When this session's Reboot or Reset stops being a good reason for a guest
/// to look stopped. Shared by the driver (reconnects) and the writer (actions).
type Restarting = Arc<Mutex<Option<Instant>>>;

impl Default for ProxmoxLimits {
    fn default() -> Self {
        Self {
            start: Duration::from_secs(60),
            shutdown: Duration::from_secs(120),
            other: Duration::from_secs(30),
            poll: Duration::from_secs(1),
            restart_grace: Duration::from_secs(120),
        }
    }
}

/// Proxmox VE consoles for the session layer. Owns the session's framebuffer,
/// which reconnects keep, and remembers what the user typed and accepted so
/// reconnects never ask again.
pub struct ProxmoxDriver<E: ProxmoxEnvironment> {
    env: Arc<E>,
    fb: Arc<Framebuffer>,
    /// The size a container's console opens at when the app hasn't asked for another.
    open: RemoteSize,
    limits: ProxmoxLimits,
    /// What the user typed (never a saved token, which is read afresh for
    /// every attempt so edits apply).
    typed: Option<(Server, ApiToken)>,
    /// The certificate accepted in this session, whatever the vault says.
    accepted: Option<(Server, CertInfo)>,
    cached: Option<ProxmoxTarget>,
    restarting: Restarting,
}

impl<E: ProxmoxEnvironment> ProxmoxDriver<E> {
    /// `open`: the view's size, for a container's console (VMs keep their own).
    pub fn new(env: Arc<E>, fb: Arc<Framebuffer>, open: RemoteSize) -> Self {
        Self {
            env,
            fb,
            open,
            limits: ProxmoxLimits::default(),
            typed: None,
            accepted: None,
            cached: None,
            restarting: Arc::new(Mutex::new(None)),
        }
    }

    pub fn with_limits(mut self, limits: ProxmoxLimits) -> Self {
        self.limits = limits;
        self
    }

    /// `Ok(())` when the certificate is already trusted; otherwise how to ask.
    fn known(&mut self, target: &ProxmoxTarget, cert: &CertInfo) -> Result<(), CertificateKind> {
        let server = server_of(target);
        let earlier = self.accepted.as_ref().filter(|(s, _)| *s == server);
        if earlier.is_some_and(|(_, c)| c.sha256 == cert.sha256) {
            return Ok(());
        }
        // A certificate that differs from one accepted earlier in this session
        // is a change, whatever the vault says (it may be locked).
        let session_change = earlier.map(|(_, old)| CertificateKind::Changed {
            old_sha256: old.sha256.clone(),
            old_not_after_ms: old.not_after_ms,
        });
        match self.env.pinned_cert(&target.host, target.port) {
            Ok(Some(pin)) if pin.sha256 == cert.sha256 => {
                self.accepted = Some((server, cert.clone()));
                Ok(())
            }
            Ok(Some(pin)) => Err(CertificateKind::Changed {
                old_sha256: pin.sha256,
                old_not_after_ms: pin.not_after_ms,
            }),
            Ok(None) | Err(_) => Err(session_change.unwrap_or(CertificateKind::New)),
        }
    }

    /// Looks at the server's certificate and makes sure it is trusted, asking
    /// if needed; returns its fingerprint, which every later call must
    /// present. Nothing is sent and no connection is held while the user decides.
    async fn trust(
        &mut self,
        ctx: &ConnectCtx<'_>,
        target: &ProxmoxTarget,
    ) -> Result<String, ConnectError> {
        let (tls, cert, presented) =
            tls::open_presented(&target.host, target.port, CONNECT_TIMEOUT, None)
                .await
                .map_err(|e| from_proxmox(&e))?;
        drop(tls);
        let kind = match self.known(target, &cert) {
            Ok(()) => return Ok(cert.sha256),
            Err(kind) => kind,
        };
        // A CA-authorized renewal supersedes an old manual pin for this attempt.
        // Keep the manual pin unchanged; subsequent requests bind to the new fingerprint.
        let trusted_by_system = tls::check_system_trust(&presented, &target.host).await;
        if trusted_by_system && cert.name_matches {
            self.accepted = Some((server_of(target), cert.clone()));
            return Ok(cert.sha256);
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
                host: target.host.clone(),
                port: target.port,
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
        if let Err(e) = self.env.pin_cert(&target.host, target.port, &cert) {
            ctx.events.push(SessionEvent::Notice {
                message: notice_text("remember this certificate", &e),
            });
        }
        self.accepted = Some((server_of(target), cert.clone()));
        Ok(cert.sha256)
    }

    /// Asks Proxmox for the guest's status, which signs the token in. A
    /// rejected token is asked for again (never on a reconnect); a typed one is
    /// remembered for the session and saved if the user said so.
    async fn sign_in(
        &mut self,
        ctx: &ConnectCtx<'_>,
        target: &ProxmoxTarget,
        guest: &ProxmoxGuestTarget,
        sha256: &str,
    ) -> Result<(Api, GuestStatus), ConnectError> {
        let server = server_of(target);
        let mut next = self
            .typed
            .as_ref()
            .filter(|(s, _)| *s == server)
            .map(|(_, token)| token.clone())
            .or_else(|| target.token.clone());
        let mut reason = PromptReason::Missing;
        let mut rejected = false;
        loop {
            let (token, typed, save) = match next.take() {
                Some(token) => (token, false, false),
                // A reconnect never prompts.
                None if ctx.reconnect => {
                    return Err(ConnectError::AuthFailed(Some(
                        if rejected {
                            "The API token was rejected."
                        } else {
                            "There is no API token for this server."
                        }
                        .into(),
                    )))
                }
                None => {
                    let answer = ctx
                        .prompts
                        .credential(CredentialRequest {
                            kind: CredentialPromptKind::ApiToken {
                                id_hint: target.token.as_ref().map(|t| t.id.clone()),
                            },
                            reason,
                            can_save: target.save.can_save,
                            saving_replaces: target.save.replaces,
                            message: None,
                        })
                        .await
                        .ok_or(ConnectError::Cancelled)?;
                    let token = ApiToken {
                        id: answer.username,
                        secret: answer.secret,
                    };
                    (token, true, answer.save && target.save.can_save)
                }
            };
            let api = Api::new(
                target.host.clone(),
                target.port,
                token.clone(),
                sha256.to_owned(),
            )
            .with_poll_interval(self.limits.poll);
            match api.guest_status(&guest.guest).await {
                Ok(status) => {
                    if typed && save {
                        if let Err(e) = self.env.save_typed(&token) {
                            ctx.events.push(SessionEvent::Notice {
                                message: notice_text("save the token", &e),
                            });
                        }
                    }
                    if typed {
                        self.typed = Some((server, token));
                    }
                    return Ok((api, status));
                }
                Err(ProxmoxError::Unauthorized) => {
                    // What failed isn't tried again.
                    self.typed = None;
                    reason = PromptReason::Rejected;
                    rejected = true;
                }
                Err(e) => return Err(from_status(&e, &guest.guest)),
            }
        }
    }

    fn set_restarting(&self, until: Option<Instant>) {
        *self.restarting.lock().unwrap_or_else(|e| e.into_inner()) = until;
    }

    /// Whether this session's reboot is still a reason for the guest to be
    /// stopped; an expired window is cleared.
    fn restarting_now(&self) -> bool {
        let mut until = self.restarting.lock().unwrap_or_else(|e| e.into_inner());
        match *until {
            Some(t) if Instant::now() < t => true,
            _ => {
                *until = None;
                false
            }
        }
    }

    /// Starts the stopped guest and waits until it runs.
    async fn start(&self, api: &Api, guest: &GuestRef, name: &str) -> Result<(), ConnectError> {
        let limit = self.limits.start;
        let deadline = Instant::now() + limit;
        let too_slow = || ConnectError::Internal(format!("{name} didn't start in time."));
        let upid = api
            .power(guest, PowerAction::Start.into())
            .await
            .map_err(|e| start_error(&e, name))?;
        match api.wait_task(&guest.node, &upid, limit).await {
            Ok(TaskState::Stopped {
                ok: false,
                exit_status,
            }) => {
                return Err(ConnectError::Internal(format!(
                    "Couldn't start {name}: {}",
                    short(&exit_status)
                )))
            }
            Ok(_) => {}
            Err(ProxmoxError::Timeout) => return Err(too_slow()),
            Err(e) => return Err(start_error(&e, name)),
        }
        // The task ends when the guest's process is up; wait for it to say so.
        loop {
            match api.guest_status(guest).await {
                Ok(status) if status.state != GuestState::Stopped => return Ok(()),
                Ok(_) => {}
                Err(e) => return Err(start_error(&e, name)),
            }
            if Instant::now() + self.limits.poll >= deadline {
                return Err(too_slow());
            }
            tokio::time::sleep(self.limits.poll).await;
        }
    }
}

fn server_of(target: &ProxmoxTarget) -> Server {
    (target.host.clone(), target.port)
}

fn power_of(state: &GuestState) -> GuestPower {
    match state {
        GuestState::Running => GuestPower::Running,
        GuestState::Stopped => GuestPower::Stopped,
        GuestState::Paused => GuestPower::Paused,
        GuestState::Other(_) => GuestPower::Unknown,
    }
}

impl From<PowerAction> for halo_proto_proxmox::model::PowerAction {
    fn from(action: PowerAction) -> Self {
        use halo_proto_proxmox::model::PowerAction as P;
        match action {
            PowerAction::Start => P::Start,
            PowerAction::Reboot => P::Reboot,
            PowerAction::Shutdown => P::Shutdown,
            PowerAction::Reset => P::Reset,
            PowerAction::Stop => P::Stop,
        }
    }
}

/// Proxmox's own words, if short and printable; else a plain fallback.
fn short(message: &str) -> String {
    server_message(message).unwrap_or_else(|| "Proxmox reported an error".into())
}

/// The failure for errors that don't depend on what was being asked.
fn from_proxmox(e: &ProxmoxError) -> ConnectError {
    match e {
        ProxmoxError::Dns => ConnectError::Network(NetworkKind::Dns),
        ProxmoxError::Refused => ConnectError::Network(NetworkKind::Refused),
        ProxmoxError::Timeout => ConnectError::Network(NetworkKind::Timeout),
        ProxmoxError::Unreachable => ConnectError::Network(NetworkKind::Unreachable),
        ProxmoxError::Lost => ConnectError::Network(NetworkKind::Lost),
        ProxmoxError::CertChanged => ConnectError::HostKeyChanged,
        ProxmoxError::Unauthorized => {
            ConnectError::AuthFailed(Some("The API token was rejected.".into()))
        }
        ProxmoxError::Forbidden(_) => ConnectError::AuthFailed(Some(
            "The token can't open this console (needs VM.Audit and VM.Console).".into(),
        )),
        ProxmoxError::NoSuchGuest => ConnectError::Internal("That guest wasn't found.".into()),
        ProxmoxError::TooOld => {
            ConnectError::Unsupported("This Proxmox VE is too old for Halo's console.".into())
        }
        ProxmoxError::Server(message) => ConnectError::Internal(short(message)),
        ProxmoxError::Protocol(_) => ConnectError::Internal(e.to_string()),
    }
}

/// [`from_proxmox`], naming the guest that wasn't found.
fn from_status(e: &ProxmoxError, guest: &GuestRef) -> ConnectError {
    match e {
        ProxmoxError::NoSuchGuest => ConnectError::Internal(format!(
            "No guest {} on {}.",
            guest.vmid,
            short(&guest.node)
        )),
        e => from_proxmox(e),
    }
}

/// The console's own steps: on a reconnect, a ticket Proxmox no longer knows
/// is a dropped connection, which the reconnect loop retries with a new one.
/// On a first connect the token was just accepted, so a refusal says so.
fn from_console(e: &ProxmoxError, reconnect: bool) -> ConnectError {
    match e {
        ProxmoxError::Unauthorized if reconnect => ConnectError::Network(NetworkKind::Lost),
        ProxmoxError::Unauthorized => {
            ConnectError::AuthFailed(Some("Proxmox refused the console for this token.".into()))
        }
        e => from_proxmox(e),
    }
}

/// A failed Start while connecting.
fn start_error(e: &ProxmoxError, name: &str) -> ConnectError {
    match e {
        ProxmoxError::Forbidden(_) => ConnectError::AuthFailed(Some(power_denied(name))),
        ProxmoxError::Server(_) | ProxmoxError::Protocol(_) => {
            ConnectError::Internal(power_failed(e, name, PowerAction::Start))
        }
        e => from_proxmox(e),
    }
}

fn power_denied(name: &str) -> String {
    format!("This token can't power-manage {name} (needs VM.PowerMgmt)")
}

fn verb(action: PowerAction) -> &'static str {
    match action {
        PowerAction::Start => "start",
        PowerAction::Reboot => "reboot",
        PowerAction::Shutdown => "shut down",
        PowerAction::Reset => "reset",
        PowerAction::Stop => "stop",
    }
}

/// What a failed power action says, for a notice.
fn power_failed(e: &ProxmoxError, name: &str, action: PowerAction) -> String {
    match e {
        ProxmoxError::Forbidden(_) => power_denied(name),
        ProxmoxError::Unauthorized => "The API token was rejected.".into(),
        ProxmoxError::CertChanged => "The server's certificate changed.".into(),
        ProxmoxError::NoSuchGuest => format!("{name} wasn't found."),
        ProxmoxError::Server(message) => {
            format!("Couldn't {} {name}: {}", verb(action), short(message))
        }
        e => format!("Couldn't {} {name}: {e}", verb(action)),
    }
}

/// What a power action that outlasted its limit says.
fn power_slow(name: &str, action: PowerAction) -> String {
    match action {
        PowerAction::Shutdown => format!(
            "{name} is still running. It may be ignoring the shutdown request; Stop turns it off."
        ),
        _ => format!("{name} is taking too long to {}.", verb(action)),
    }
}

impl<E: ProxmoxEnvironment> Driver for ProxmoxDriver<E> {
    type Reader = ProxmoxReader;
    type Writer = ProxmoxWriter;

    async fn connect(
        &mut self,
        ctx: ConnectCtx<'_>,
    ) -> Result<(ProxmoxReader, ProxmoxWriter), ConnectError> {
        let target = match self.env.resolve() {
            Ok(target) => {
                self.cached = Some(target.clone());
                target
            }
            Err(e) => match &self.cached {
                Some(target) => target.clone(),
                None => return Err(ConnectError::Internal(e.to_string())),
            },
        };
        let Some(chosen) = target.guest.clone() else {
            return Err(ConnectError::Internal(
                "Choose a guest in the inspector first.".into(),
            ));
        };
        let guest = chosen.guest.clone();

        let sha256 = self.trust(&ctx, &target).await?;
        if !ctx.reconnect {
            ctx.events
                .push(SessionEvent::State(SessionState::Authenticating));
        }
        let (api, status) = self.sign_in(&ctx, &target, &chosen, &sha256).await?;
        let name = status
            .name
            .clone()
            .or(chosen.name.clone())
            .unwrap_or_else(|| default_name(&guest));
        ctx.events.push(SessionEvent::GuestStatus {
            state: power_of(&status.state),
            uptime_secs: status.uptime_secs,
        });

        // Paused guests are connected as they are.
        if status.state == GuestState::Stopped {
            // Start pressed in the off state is the answer; a reconnect doesn't ask.
            if !ctx.start {
                if ctx.reconnect {
                    // Mid-reboot, not off: try again shortly.
                    if self.restarting_now() {
                        return Err(ConnectError::Network(NetworkKind::Lost));
                    }
                    return Err(ConnectError::GuestOff);
                }
                if !ctx.prompts.start_guest(name.clone()).await {
                    return Err(ConnectError::Cancelled);
                }
            }
            self.set_restarting(None);
            self.start(&api, &guest, &name).await?;
            ctx.events.push(SessionEvent::GuestStatus {
                state: GuestPower::Running,
                uptime_secs: 0,
            });
        }

        // The ticket is single-use and short-lived: the next two steps run back to back.
        let size = ctx.wanted.unwrap_or(self.open);
        let proxy = api
            .vncproxy(&guest, Some((size.width, size.height)))
            .await
            .map_err(|e| from_status(&e, &guest))?;
        let stream = ws::connect_console(&api, &guest, &proxy)
            .await
            .map_err(|e| from_console(&e, ctx.reconnect))?;
        let hs = connect_stream(stream, CONNECT_TIMEOUT)
            .await
            .map_err(from_vnc)?;
        if !hs.offered().contains(&SEC_VNC) {
            return Err(ConnectError::Unsupported("security type".into()));
        }
        let authed = hs.auth_vnc(&proxy.password).await.map_err(|e| match e {
            VncError::AuthFailed(_) => {
                ConnectError::Internal("Proxmox's console refused the sign-in.".into())
            }
            e => from_vnc(e),
        })?;
        drop(proxy);

        self.set_restarting(None);
        let (reader, writer) = start_session(authed, self.fb.clone(), target.view_only);
        let (results, outcomes) = mpsc::unbounded_channel();
        let pending = Arc::new(AtomicU32::new(0));
        Ok((
            ProxmoxReader {
                inner: reader,
                outcomes,
                pending: pending.clone(),
                queued: VecDeque::new(),
                lost: None,
                closed: false,
            },
            ProxmoxWriter {
                inner: writer,
                api,
                guest,
                name,
                limits: self.limits,
                restarting: self.restarting.clone(),
                results,
                pending,
            },
        ))
    }
}

/// "VM 101" or "CT 200", for a guest Proxmox and the app gave no name.
fn default_name(guest: &GuestRef) -> String {
    match guest.kind {
        GuestKind::Qemu => format!("VM {}", guest.vmid),
        GuestKind::Lxc => format!("CT {}", guest.vmid),
    }
}

/// How a power action ended, for the restart window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    /// The task finished as asked.
    Ok,
    /// Proxmox refused the action, or its task ended with an error.
    Failed,
    /// The task was still running when the wait gave up.
    Slow,
}

/// How a power action ended, as the reader sees it.
struct Outcome {
    /// Whether the reader was waiting for it (see `ProxmoxReader::pending`).
    counted: bool,
    /// What the session sees, in order.
    events: Vec<ReadEvent>,
}

/// Sends a power action's result to the reader. Dropped without a send (the
/// job panicked), it still reports an empty result, so the reader's count
/// goes down and a held loss is released.
struct Report {
    results: Option<mpsc::UnboundedSender<Outcome>>,
    counted: bool,
}

impl Report {
    fn send(mut self, events: Vec<ReadEvent>) {
        if let Some(results) = self.results.take() {
            let _ = results.send(Outcome {
                counted: self.counted,
                events,
            });
        }
    }
}

impl Drop for Report {
    fn drop(&mut self) {
        if let Some(results) = self.results.take() {
            let _ = results.send(Outcome {
                counted: self.counted,
                events: Vec::new(),
            });
        }
    }
}

/// Whether a power action takes the console down, so a drop that comes with
/// it isn't a lost connection.
fn ends_console(action: PowerAction) -> bool {
    action != PowerAction::Start
}

/// The VNC reader, plus what the power actions report back. A power action's
/// results travel through here so the session sees them in order with the
/// console's own events.
pub struct ProxmoxReader {
    inner: VncSessionReader,
    outcomes: mpsc::UnboundedReceiver<Outcome>,
    /// Power actions that end the console and haven't finished.
    pending: Arc<AtomicU32>,
    queued: VecDeque<ReadEvent>,
    /// The console dropped; held back while a power action is still running,
    /// whose result says what the drop meant.
    lost: Option<ReadEvent>,
    /// Every sender is gone, so no result will come.
    closed: bool,
}

impl Reader for ProxmoxReader {
    async fn next(&mut self) -> ReadEvent {
        loop {
            if let Some(event) = self.queued.pop_front() {
                return event;
            }
            if self.lost.is_some() && (self.closed || self.pending.load(Ordering::SeqCst) == 0) {
                return self.lost.take().expect("checked above");
            }
            // Always one branch enabled: the console while no loss is held,
            // else the results, which are closed only once they're all in.
            tokio::select! {
                biased;
                outcome = self.outcomes.recv(), if !self.closed => match outcome {
                    Some(outcome) => {
                        if outcome.counted {
                            self.pending.fetch_sub(1, Ordering::SeqCst);
                        }
                        self.queued.extend(outcome.events);
                    }
                    None => self.closed = true,
                },
                event = self.inner.next(), if self.lost.is_none() => match event {
                    ReadEvent::Lost | ReadEvent::Failed(_) => self.lost = Some(event),
                    other => return other,
                },
            }
        }
    }
}

/// The VNC writer, plus power actions as one-off API calls.
pub struct ProxmoxWriter {
    inner: VncSessionWriter,
    api: Api,
    guest: GuestRef,
    name: String,
    limits: ProxmoxLimits,
    restarting: Restarting,
    results: mpsc::UnboundedSender<Outcome>,
    pending: Arc<AtomicU32>,
}

impl Writer for ProxmoxWriter {
    async fn write(&mut self, data: Vec<u8>) {
        self.inner.write(data).await;
    }

    async fn resize(&mut self, size: TermSize) {
        self.inner.resize(size).await;
    }

    async fn close(&mut self) {
        self.inner.close().await;
    }

    async fn input(&mut self, event: InputEvent) {
        self.inner.input(event).await;
    }

    async fn send_clipboard(&mut self, text: String) {
        self.inner.send_clipboard(text).await;
    }

    async fn request_size(&mut self, size: RemoteSize) {
        self.inner.request_size(size).await;
    }

    async fn power(&mut self, action: PowerAction) {
        if !halo_proto_proxmox::model::PowerAction::from(action).allowed_for(self.guest.kind) {
            let message = format!(
                "{} is a container, which has no Reset. Use Reboot or Stop.",
                self.name
            );
            let events = vec![ReadEvent::Event(SessionEvent::Notice { message })];
            let _ = self.results.send(Outcome {
                counted: false,
                events,
            });
            return;
        }
        let counted = ends_console(action);
        if counted {
            self.pending.fetch_add(1, Ordering::SeqCst);
        }
        let job = PowerJob {
            api: self.api.clone(),
            guest: self.guest.clone(),
            name: self.name.clone(),
            limits: self.limits,
            action,
        };
        // A reboot or reset explains a stopped guest for a while; a shutdown or
        // stop is the user turning it off.
        let window = match action {
            PowerAction::Reboot | PowerAction::Reset => {
                Some(Instant::now() + self.limits.restart_grace)
            }
            PowerAction::Shutdown | PowerAction::Stop => None,
            PowerAction::Start => *self.restarting.lock().unwrap_or_else(|e| e.into_inner()),
        };
        *self.restarting.lock().unwrap_or_else(|e| e.into_inner()) = window;
        let restarting = self.restarting.clone();
        let report = Report {
            results: Some(self.results.clone()),
            counted,
        };
        let restarts = matches!(action, PowerAction::Reboot | PowerAction::Reset);
        tokio::spawn(async move {
            let (ended, events) = job.run().await;
            // The window closes when the restart failed, or when the guest is
            // back. A slow restart is still under way, so the window stays.
            let back = events.iter().any(|e| {
                matches!(
                    e,
                    ReadEvent::Event(SessionEvent::GuestStatus {
                        state: GuestPower::Running,
                        ..
                    })
                )
            });
            if restarts && (ended == Ended::Failed || (ended == Ended::Ok && back)) {
                end_window(&restarting, window);
            }
            report.send(events);
        });
    }
}

/// Ends a restart window, unless a later action has replaced it.
fn end_window(restarting: &Restarting, window: Option<Instant>) {
    let mut until = restarting.lock().unwrap_or_else(|e| e.into_inner());
    if *until == window {
        *until = None;
    }
}

struct PowerJob {
    api: Api,
    guest: GuestRef,
    name: String,
    limits: ProxmoxLimits,
    action: PowerAction,
}

impl PowerJob {
    fn notice(&self, message: String) -> Vec<ReadEvent> {
        vec![ReadEvent::Event(SessionEvent::Notice { message })]
    }

    /// Runs the action and waits for its task; the events say how it went,
    /// and the outcome says whether it failed, is still running, or is done.
    async fn run(self) -> (Ended, Vec<ReadEvent>) {
        let action = self.action;
        let upid = match self.api.power(&self.guest, action.into()).await {
            Ok(upid) => upid,
            Err(e) => {
                return (
                    Ended::Failed,
                    self.notice(power_failed(&e, &self.name, action)),
                )
            }
        };
        let limit = if action == PowerAction::Shutdown {
            self.limits.shutdown
        } else {
            self.limits.other
        };
        match self.api.wait_task(&self.guest.node, &upid, limit).await {
            Ok(TaskState::Stopped { ok: true, .. }) => {}
            Ok(TaskState::Stopped { exit_status, .. }) => {
                let message = format!(
                    "Couldn't {} {}: {}",
                    verb(action),
                    self.name,
                    short(&exit_status)
                );
                return (Ended::Failed, self.notice(message));
            }
            Ok(TaskState::Running) | Err(ProxmoxError::Timeout) => {
                return (Ended::Slow, self.notice(power_slow(&self.name, action)))
            }
            Err(e) => {
                return (
                    Ended::Failed,
                    self.notice(power_failed(&e, &self.name, action)),
                )
            }
        }
        if matches!(action, PowerAction::Shutdown | PowerAction::Stop) {
            let events = vec![
                ReadEvent::Event(SessionEvent::GuestStatus {
                    state: GuestPower::Stopped,
                    uptime_secs: 0,
                }),
                ReadEvent::GuestOff,
            ];
            return (Ended::Ok, events);
        }
        // The menu's header shows what the guest is now.
        let events = match self.api.guest_status(&self.guest).await {
            Ok(status) => vec![ReadEvent::Event(SessionEvent::GuestStatus {
                state: power_of(&status.state),
                uptime_secs: status.uptime_secs,
            })],
            Err(_) => Vec::new(),
        };
        (Ended::Ok, events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guest() -> GuestRef {
        GuestRef {
            node: "pve2".into(),
            vmid: 104,
            kind: GuestKind::Qemu,
        }
    }

    #[test]
    fn errors_read_as_the_spec_words_them() {
        assert_eq!(
            from_status(&ProxmoxError::NoSuchGuest, &guest()),
            ConnectError::Internal("No guest 104 on pve2.".into())
        );
        assert_eq!(
            from_proxmox(&ProxmoxError::Forbidden("Permission check failed".into())),
            ConnectError::AuthFailed(Some(
                "The token can't open this console (needs VM.Audit and VM.Console).".into()
            ))
        );
        assert_eq!(
            from_proxmox(&ProxmoxError::Unauthorized),
            ConnectError::AuthFailed(Some("The API token was rejected.".into()))
        );
        assert_eq!(
            from_proxmox(&ProxmoxError::TooOld),
            ConnectError::Unsupported("This Proxmox VE is too old for Halo's console.".into())
        );
        assert_eq!(
            from_proxmox(&ProxmoxError::CertChanged),
            ConnectError::HostKeyChanged
        );
        assert_eq!(
            from_console(&ProxmoxError::Unauthorized, true),
            ConnectError::Network(NetworkKind::Lost)
        );
        assert_eq!(
            from_console(&ProxmoxError::Unauthorized, false),
            ConnectError::AuthFailed(Some("Proxmox refused the console for this token.".into()))
        );
        assert_eq!(
            from_proxmox(&ProxmoxError::Server("evil\u{202E}text".into())),
            ConnectError::Internal("Proxmox reported an error".into())
        );
    }

    #[test]
    fn power_notices_name_the_guest() {
        assert_eq!(
            power_failed(
                &ProxmoxError::Forbidden("x".into()),
                "web-01",
                PowerAction::Reboot
            ),
            "This token can't power-manage web-01 (needs VM.PowerMgmt)"
        );
        assert_eq!(
            power_slow("web-01", PowerAction::Shutdown),
            "web-01 is still running. It may be ignoring the shutdown request; Stop turns it off."
        );
        assert_eq!(
            power_failed(
                &ProxmoxError::Server("VM 100 already running".into()),
                "web-01",
                PowerAction::Start
            ),
            "Couldn't start web-01: VM 100 already running"
        );
    }

    #[test]
    fn unnamed_guests_get_a_kind_and_number() {
        assert_eq!(default_name(&guest()), "VM 104");
        let ct = GuestRef {
            kind: GuestKind::Lxc,
            ..guest()
        };
        assert_eq!(default_name(&ct), "CT 104");
    }

    #[test]
    fn the_limits_default_to_the_spec() {
        let l = ProxmoxLimits::default();
        assert_eq!(l.start, Duration::from_secs(60));
        assert_eq!(l.shutdown, Duration::from_secs(120));
        assert_eq!(l.other, Duration::from_secs(30));
    }
}
