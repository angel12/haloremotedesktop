//! GL.iNet / PiKVM for the session layer (spec §6): the KVM's certificate is
//! trusted first, then the web login signs in, and kvmd's two WebSockets carry
//! the session. Input goes out on the control socket; H.264 comes in on the
//! media socket, is decoded on its own thread and painted into the
//! framebuffer. Pasted text is typed through the HTTP API.
//!
//! One connect starts these pieces, which end together with the session:
//! a media task (reads frames, pings), a keep-alive task (pings the control
//! socket), a print task (types text) and the decoder thread. The thread is
//! never joined: it stops once the frame queue is closed, after at most the
//! picture it is decoding, and then drops its decoder.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use halo_framebuffer::{Framebuffer, Rect};
use halo_h264::{DecodeError, DecodedFrame, H264Decoder};
use halo_proto_pikvm::control::{self, Button, ControlIn};
use halo_proto_pikvm::input::{key_name, remap, Wheel};
use halo_proto_pikvm::socket::{
    open_control, open_media, ControlReceiver, ControlSender, MediaEvent, MediaReceiver,
    MediaSender, VideoFrame,
};
use halo_proto_pikvm::{tls, AuthToken, Kvm, PiKvmError};
use halo_proto_rdp::CertInfo;
use tokio::sync::{mpsc, watch};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::MissedTickBehavior;

use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
use crate::events::{
    CredentialPromptKind, InputEvent, MouseButton, NetworkKind, PromptReason, SessionEvent,
    SessionState, TermSize,
};
use crate::prompts::CredentialRequest;
use crate::rdp::PinnedCertInfo;
use crate::ssh::{notice_text, EnvError, SaveOffer};
use crate::trust::CertTrust;
use crate::vnc::VncCredential;

/// A user name and password for the KVM's web login: the same shape as a VNC
/// credential, so that type is reused. Its `Debug` hides the password.
pub type PiKvmCredential = VncCredential;

/// Builds the decoder for one session. Tests pass a stand-in.
pub type DecoderFactory = fn() -> Box<dyn H264Decoder>;

/// A host and port: typed credentials and tokens belong to one server.
type Server = (String, u16);

/// At most this many pointer moves a second reach the KVM.
const MOVE_INTERVAL: Duration = Duration::from_micros(8_334);

/// At most one key frame request this often from the decoder.
const KEYFRAME_SPACING: Duration = Duration::from_millis(500);

/// Decode errors in a row before the decoder starts over.
const ERRORS_BEFORE_RESET: u32 = 3;

/// How long closing may take (sockets and sign-out) before the rest is dropped.
const CLOSE_LIMIT: Duration = Duration::from_millis(1500);

/// Pasted texts waiting to be typed; more are refused with a notice.
const PRINT_BACKLOG: usize = 8;

/// Everything one connect attempt needs, resolved from the vault.
#[derive(Debug, Clone)]
pub struct PiKvmTarget {
    pub host: String,
    pub port: u16,
    /// No input or text is sent.
    pub view_only: bool,
    /// The saved web login, if any.
    pub credential: Option<PiKvmCredential>,
    pub save: SaveOffer,
}

/// The vault, as seen by a PiKVM session.
pub trait PiKvmEnvironment: Send + Sync + 'static {
    /// Re-read before every attempt, so edits apply on the next reconnect.
    fn resolve(&self) -> Result<PiKvmTarget, EnvError>;
    fn pinned_cert(&self, host: &str, port: u16) -> Result<Option<PinnedCertInfo>, EnvError>;
    /// Pins `cert` for this server, replacing any pin.
    fn pin_cert(&self, host: &str, port: u16, cert: &CertInfo) -> Result<(), EnvError>;
    /// Called after a successful sign-in, only when the user chose "Save".
    fn save_typed(&self, typed: &PiKvmCredential) -> Result<(), EnvError>;
}

/// How long the driver waits for things. The defaults are the spec's; tests
/// shorten them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PiKvmLimits {
    /// Without anything from one of the sockets for this long, the
    /// connection counts as lost.
    pub silence: Duration,
    /// Between keep-alive pings on each socket.
    pub ping: Duration,
    /// For each step of a connect (TLS, sign-in, upgrade) to finish.
    pub connect: Duration,
    /// Video frames waiting for the decoder before frames are dropped.
    pub queue: usize,
}

impl Default for PiKvmLimits {
    fn default() -> Self {
        Self {
            silence: Duration::from_secs(15),
            ping: Duration::from_secs(5),
            connect: Duration::from_secs(15),
            queue: 4,
        }
    }
}

/// GL.iNet / PiKVM for the session layer. Owns the session's framebuffer,
/// which reconnects keep, and remembers what the user typed, accepted and
/// was signed in with so reconnects never ask again.
pub struct PiKvmDriver<E: PiKvmEnvironment> {
    env: Arc<E>,
    fb: Arc<Framebuffer>,
    limits: PiKvmLimits,
    decoder: DecoderFactory,
    /// What the user typed (never a saved credential, which is read afresh
    /// for every attempt so edits apply).
    typed: Option<(Server, PiKvmCredential)>,
    /// The certificate accepted in this session, whatever the vault says.
    certs: CertTrust,
    /// The sign-in the last connect ended with; a reconnect tries it first.
    token: Option<(Server, AuthToken)>,
    /// Whether the computer was last said to send video, across connections.
    signal: Arc<AtomicBool>,
    cached: Option<PiKvmTarget>,
}

impl<E: PiKvmEnvironment> PiKvmDriver<E> {
    pub fn new(env: Arc<E>, fb: Arc<Framebuffer>) -> Self {
        Self {
            env,
            fb,
            limits: PiKvmLimits::default(),
            decoder: halo_h264::platform_decoder,
            typed: None,
            certs: CertTrust::default(),
            token: None,
            signal: Arc::new(AtomicBool::new(true)),
            cached: None,
        }
    }

    pub fn with_limits(mut self, limits: PiKvmLimits) -> Self {
        self.limits = limits;
        self
    }

    pub fn with_decoder(mut self, factory: DecoderFactory) -> Self {
        self.decoder = factory;
        self
    }

    /// Looks at the KVM's certificate and makes sure it is trusted, asking if
    /// needed; returns its fingerprint, which every later call must present.
    /// Nothing is sent and no connection is held while the user decides.
    async fn trust(
        &mut self,
        ctx: &ConnectCtx<'_>,
        target: &PiKvmTarget,
    ) -> Result<String, ConnectError> {
        let (tls, cert, presented) =
            tls::open_presented(&target.host, target.port, self.limits.connect, None)
                .await
                .map_err(|e| from_kvm(&e))?;
        drop(tls);
        let (host, port) = (target.host.as_str(), target.port);
        self.certs
            .decide(
                ctx,
                (host, port),
                &cert,
                || self.env.pinned_cert(host, port),
                || tls::check_system_trust(&presented, host),
                |cert| self.env.pin_cert(host, port, cert),
            )
            .await?;
        Ok(cert.sha256)
    }

    /// Signs in with the credential typed this session or saved, else asks.
    /// A refused one is asked for again (never on a reconnect, which fails
    /// instead); a typed one is remembered for the session and saved if the
    /// user said so.
    async fn sign_in(
        &mut self,
        ctx: &ConnectCtx<'_>,
        target: &PiKvmTarget,
        kvm: &Kvm,
    ) -> Result<AuthToken, ConnectError> {
        let server = server_of(target);
        let mut next = self
            .typed
            .as_ref()
            .filter(|(s, _)| *s == server)
            .map(|(_, cred)| cred.clone())
            .or_else(|| target.credential.clone());
        let mut hint = target.credential.as_ref().map(|c| c.username.clone());
        let mut reason = PromptReason::Missing;
        let mut rejected = false;
        loop {
            let (cred, typed, save) = match next.take() {
                Some(cred) => (cred, false, false),
                // A reconnect never prompts.
                None if ctx.reconnect => {
                    return Err(ConnectError::AuthFailed(Some(
                        if rejected {
                            REFUSED
                        } else {
                            "There is no saved sign-in for this KVM."
                        }
                        .into(),
                    )))
                }
                None => {
                    let answer = ctx
                        .prompts
                        .credential(CredentialRequest {
                            kind: CredentialPromptKind::UsernamePassword {
                                username_hint: hint.take(),
                            },
                            reason,
                            can_save: target.save.can_save,
                            saving_replaces: target.save.replaces,
                            message: None,
                        })
                        .await
                        .ok_or(ConnectError::Cancelled)?;
                    let cred = PiKvmCredential {
                        username: answer.username,
                        password: answer.secret,
                    };
                    (cred, true, answer.save && target.save.can_save)
                }
            };
            match kvm.login(&cred.username, &cred.password).await {
                Ok(token) => {
                    if typed && save {
                        if let Err(e) = self.env.save_typed(&cred) {
                            ctx.events.push(SessionEvent::Notice {
                                message: notice_text("save the password", &e),
                            });
                        }
                    }
                    if typed {
                        self.typed = Some((server, cred));
                    }
                    return Ok(token);
                }
                Err(PiKvmError::BadCredentials) => {
                    // What failed isn't tried again.
                    self.typed = None;
                    hint = Some(cred.username);
                    reason = PromptReason::Rejected;
                    rejected = true;
                }
                Err(e) => return Err(from_kvm(&e)),
            }
        }
    }

    /// Opens both WebSockets, with the token kept from the last attempt if
    /// there is one. A token the KVM refuses is replaced by a new sign-in,
    /// once; a second refusal fails the attempt. Any other failure keeps the
    /// token for the next attempt.
    async fn open_sockets(
        &mut self,
        ctx: &ConnectCtx<'_>,
        target: &PiKvmTarget,
        kvm: &Kvm,
    ) -> Result<(AuthToken, Sockets), ConnectError> {
        let server = server_of(target);
        let mut token = self
            .token
            .take()
            .filter(|(s, _)| *s == server)
            .map(|(_, token)| token);
        let mut signed_in_again = false;
        loop {
            let token_now = match token.take() {
                Some(token) => token,
                None => self.sign_in(ctx, target, kvm).await?,
            };
            match open_pair(kvm, &token_now).await {
                Ok(sockets) => {
                    self.token = Some((server, token_now.clone()));
                    return Ok((token_now, sockets));
                }
                Err(PiKvmError::BadCredentials) if !signed_in_again => signed_in_again = true,
                Err(PiKvmError::BadCredentials) => {
                    return Err(ConnectError::AuthFailed(Some(REFUSED.into())))
                }
                Err(e) => {
                    self.token = Some((server, token_now));
                    return Err(from_kvm(&e));
                }
            }
        }
    }
}

const REFUSED: &str = "The KVM refused the user name or password.";

struct Sockets {
    control: (ControlSender, ControlReceiver),
    media: (MediaSender, MediaReceiver),
}

/// The control socket, then the media socket (spec §6.1).
async fn open_pair(kvm: &Kvm, token: &AuthToken) -> Result<Sockets, PiKvmError> {
    let control = open_control(kvm, token).await?;
    let (_, media_tx, media_rx) = open_media(kvm, token).await?;
    Ok(Sockets {
        control,
        media: (media_tx, media_rx),
    })
}

fn server_of(target: &PiKvmTarget) -> Server {
    (target.host.clone(), target.port)
}

fn from_kvm(e: &PiKvmError) -> ConnectError {
    match e {
        PiKvmError::Dns => ConnectError::Network(NetworkKind::Dns),
        PiKvmError::Refused => ConnectError::Network(NetworkKind::Refused),
        PiKvmError::Timeout => ConnectError::Network(NetworkKind::Timeout),
        PiKvmError::Unreachable => ConnectError::Network(NetworkKind::Unreachable),
        PiKvmError::Io(_) | PiKvmError::Closed => ConnectError::Network(NetworkKind::Lost),
        PiKvmError::CertChanged => ConnectError::HostKeyChanged,
        PiKvmError::BadCredentials => ConnectError::AuthFailed(Some(REFUSED.into())),
        PiKvmError::NoH264 => ConnectError::Unsupported(e.to_string()),
        PiKvmError::Protocol(_) | PiKvmError::Http { .. } => ConnectError::Internal(e.to_string()),
    }
}

/// What a failed paste says, for a notice.
fn print_failed(e: &PiKvmError) -> String {
    let reason = match e {
        PiKvmError::BadCredentials => "the KVM's sign-in expired".to_owned(),
        e => e.to_string(),
    };
    format!("Halo couldn't type the text: {reason}.")
}

impl<E: PiKvmEnvironment> Driver for PiKvmDriver<E> {
    type Reader = PiKvmReader;
    type Writer = PiKvmWriter;

    async fn connect(
        &mut self,
        ctx: ConnectCtx<'_>,
    ) -> Result<(PiKvmReader, PiKvmWriter), ConnectError> {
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
        let sha256 = self.trust(&ctx, &target).await?;
        if !ctx.reconnect {
            ctx.events
                .push(SessionEvent::State(SessionState::Authenticating));
        }
        let kvm =
            Kvm::new(target.host.clone(), target.port, sha256).with_timeout(self.limits.connect);
        let (token, sockets) = self.open_sockets(&ctx, &target, &kvm).await?;
        self.start(sockets, kvm, token, target.view_only)
    }
}

/// What ended a connection, as the reader reports it.
#[derive(Debug, Clone)]
enum End {
    /// The connection dropped or went quiet: reconnect.
    Lost,
    /// A reconnect won't fix it.
    Failed(ConnectError),
}

/// The first reason a connection ended wins.
#[derive(Clone)]
struct Ends(Arc<watch::Sender<Option<End>>>);

impl Ends {
    fn set(&self, end: End) {
        self.0.send_if_modified(|current| {
            let first = current.is_none();
            if first {
                *current = Some(end);
            }
            first
        });
    }

    /// A socket's error: dropped connections are retried, the rest end the session.
    fn error(&self, e: &PiKvmError) {
        let e = from_kvm(e);
        self.set(if e.is_retryable() {
            End::Lost
        } else {
            End::Failed(e)
        });
    }
}

/// When one socket last delivered anything.
struct Seen {
    base: Instant,
    last_ms: AtomicU64,
}

impl Seen {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            base: Instant::now(),
            last_ms: AtomicU64::new(0),
        })
    }

    fn touch(&self) {
        let ms = self.base.elapsed().as_millis() as u64;
        self.last_ms.fetch_max(ms, Ordering::Relaxed);
    }

    fn idle(&self) -> Duration {
        let last = Duration::from_millis(self.last_ms.load(Ordering::Relaxed));
        self.base.elapsed().saturating_sub(last)
    }
}

/// Whether a frame was kept.
#[derive(Debug, PartialEq, Eq)]
enum Admit {
    Queued,
    /// Dropped: the queue is waiting for a key frame that was already asked for.
    Dropped,
    /// Dropped because the queue is full; a key frame must be asked for.
    NeedKey,
}

struct FrameQueue {
    frames: VecDeque<VideoFrame>,
    /// Frames are dropped until a key frame arrives.
    waiting_for_key: bool,
    closed: bool,
}

/// Video frames from the media task to the decoder thread: a small FIFO that
/// never blocks its producer. When it fills, frames are dropped until the
/// next key frame, which replaces whatever was waiting.
struct Frames {
    queue: Mutex<FrameQueue>,
    ready: Condvar,
    capacity: usize,
}

impl Frames {
    fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(FrameQueue {
                frames: VecDeque::new(),
                waiting_for_key: false,
                closed: false,
            }),
            ready: Condvar::new(),
            capacity: capacity.max(1),
        })
    }

    fn lock(&self) -> MutexGuard<'_, FrameQueue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn admit(&self, frame: VideoFrame) -> Admit {
        let mut q = self.lock();
        if q.closed {
            return Admit::Dropped;
        }
        if q.waiting_for_key {
            if !frame.key {
                return Admit::Dropped;
            }
            q.frames.clear();
            q.waiting_for_key = false;
        } else if q.frames.len() >= self.capacity {
            if !frame.key {
                q.waiting_for_key = true;
                return Admit::NeedKey;
            }
            // A key frame makes everything waiting stale.
            q.frames.clear();
        }
        q.frames.push_back(frame);
        drop(q);
        self.ready.notify_one();
        Admit::Queued
    }

    /// The next frame, waiting for one; `None` once the queue is closed.
    fn pop(&self) -> Option<VideoFrame> {
        let mut q = self.lock();
        loop {
            if q.closed {
                return None;
            }
            if let Some(frame) = q.frames.pop_front() {
                return Some(frame);
            }
            q = self.ready.wait(q).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// After a decode error: forgets frames up to the next key frame, which
    /// may already be waiting; otherwise drops what arrives until one does.
    /// Returns whether no key frame is waiting, so one must be asked for.
    /// A wait for a key frame that an overflow started is kept: the frame it
    /// lost came after any key frame still queued.
    fn skip_to_key(&self) -> bool {
        let mut q = self.lock();
        while q.frames.front().is_some_and(|f| !f.key) {
            q.frames.pop_front();
        }
        let none_queued = q.frames.is_empty();
        q.waiting_for_key |= none_queued;
        none_queued
    }

    /// Waits up to `limit`, or until the queue is closed.
    fn pause(&self, limit: Duration) {
        let q = self.lock();
        let _ = self.ready.wait_timeout_while(q, limit, |q| !q.closed);
    }

    fn close(&self) {
        let mut q = self.lock();
        q.closed = true;
        q.frames.clear();
        drop(q);
        self.ready.notify_all();
    }
}

/// What ends together when the connection does. Shared by the reader and the
/// writer; the last one to go takes everything down.
struct Link {
    frames: Arc<Frames>,
    /// Asks the media task to close its socket politely.
    stop: watch::Sender<bool>,
    media: Mutex<Option<JoinHandle<()>>>,
    tasks: Mutex<Vec<AbortHandle>>,
}

impl Link {
    fn track(&self, task: AbortHandle) {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        tasks.retain(|t| !t.is_finished());
        tasks.push(task);
    }

    /// Ends the decoder thread (it stops once its picture is done) and every
    /// task, dropping their sockets.
    fn finish(&self) {
        self.frames.close();
        for task in self
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            task.abort();
        }
        if let Some(media) = self.media.lock().unwrap_or_else(|e| e.into_inner()).take() {
            media.abort();
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.finish();
    }
}

impl<E: PiKvmEnvironment> PiKvmDriver<E> {
    /// Starts the tasks and the decoder thread over the open sockets.
    fn start(
        &self,
        sockets: Sockets,
        kvm: Kvm,
        token: AuthToken,
        view_only: bool,
    ) -> Result<(PiKvmReader, PiKvmWriter), ConnectError> {
        let limits = self.limits;
        let (control_tx, control_rx) = sockets.control;
        let (media_tx, media_rx) = sockets.media;
        let frames = Frames::new(limits.queue);
        let (stop, stopped) = watch::channel(false);
        let (end_tx, end_rx) = watch::channel(None);
        let ends = Ends(Arc::new(end_tx));
        let (size_tx, size_rx) = watch::channel(None);
        let (notes_tx, notes_rx) = mpsc::channel(PRINT_BACKLOG * 2);
        let (keys_tx, keys_rx) = mpsc::channel(1);
        // Each socket must keep talking (spec §6.2): the media socket's pongs
        // keep it alive while there is no video.
        let media_seen = Seen::new();
        media_seen.touch();
        let control_seen = Seen::new();
        control_seen.touch();
        let link = Arc::new(Link {
            frames: frames.clone(),
            stop,
            media: Mutex::new(None),
            tasks: Mutex::new(Vec::new()),
        });

        let decoder = DecoderThread {
            frames: frames.clone(),
            fb: self.fb.clone(),
            decoder: self.decoder,
            sizes: size_tx,
            keys: keys_tx,
            ends: ends.clone(),
        };
        std::thread::Builder::new()
            .name("halo-pikvm-decoder".into())
            .spawn(move || decoder.run())
            .map_err(|e| ConnectError::Internal(format!("Couldn't start the decoder: {e}")))?;

        let media = tokio::spawn(media_task(MediaTask {
            tx: media_tx,
            rx: media_rx,
            frames,
            keys: keys_rx,
            stopped,
            ping: limits.ping,
            seen: media_seen.clone(),
            ends: ends.clone(),
        }));
        *link.media.lock().unwrap_or_else(|e| e.into_inner()) = Some(media);

        let shared = Arc::new(Shared {
            control: tokio::sync::Mutex::new(control_tx),
            pointer: Mutex::new(Pointer::default()),
        });
        let keepalive = tokio::spawn(keepalive_task(shared.clone(), limits.ping, ends.clone()));
        link.track(keepalive.abort_handle());

        let (prints, jobs) = mpsc::channel(PRINT_BACKLOG);
        let print = tokio::spawn(print_task(
            jobs,
            kvm.clone(),
            token.clone(),
            notes_tx.clone(),
        ));
        link.track(print.abort_handle());

        Ok((
            PiKvmReader {
                control: control_rx,
                notes: notes_rx,
                sizes: size_rx,
                end: end_rx,
                media_seen,
                control_seen,
                silence: limits.silence,
                signal: self.signal.clone(),
                link: link.clone(),
            },
            PiKvmWriter {
                shared,
                kvm,
                token,
                prints,
                notes: notes_tx,
                fb: self.fb.clone(),
                wheel: Wheel::default(),
                view_only,
                link,
            },
        ))
    }
}

struct MediaTask {
    tx: MediaSender,
    rx: MediaReceiver,
    frames: Arc<Frames>,
    keys: mpsc::Receiver<()>,
    stopped: watch::Receiver<bool>,
    ping: Duration,
    seen: Arc<Seen>,
    ends: Ends,
}

/// Reads the media socket into the frame queue, pings it, and asks for key
/// frames: when the queue overflows and when the decoder wants one.
async fn media_task(mut t: MediaTask) {
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + t.ping, t.ping);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let sent = tokio::select! {
            event = t.rx.next() => match event {
                Ok(MediaEvent::Video(frame)) => {
                    t.seen.touch();
                    match t.frames.admit(frame) {
                        Admit::NeedKey => t.tx.request_keyframe().await,
                        Admit::Queued | Admit::Dropped => Ok(()),
                    }
                }
                Ok(MediaEvent::Pong) => {
                    t.seen.touch();
                    Ok(())
                }
                Err(e) => Err(e),
            },
            _ = ticker.tick() => t.tx.ping().await,
            Some(()) = t.keys.recv() => t.tx.request_keyframe().await,
            _ = t.stopped.changed() => {
                t.tx.close().await;
                return;
            }
        };
        if let Err(e) = sent {
            t.ends.error(&e);
            return;
        }
    }
}

/// Pings the control socket, which answers with a pong.
async fn keepalive_task(shared: Arc<Shared>, every: Duration, ends: Ends) {
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        let sent = shared
            .control
            .lock()
            .await
            .send(control::PING.to_vec())
            .await;
        if let Err(e) = sent {
            ends.error(&e);
            return;
        }
    }
}

/// Types pasted texts one after the other; a failure becomes a notice.
async fn print_task(
    mut jobs: mpsc::Receiver<String>,
    kvm: Kvm,
    token: AuthToken,
    notes: mpsc::Sender<String>,
) {
    while let Some(text) = jobs.recv().await {
        if let Err(e) = kvm.print(&token, &text).await {
            let _ = notes.try_send(print_failed(&e));
        }
    }
}

/// The decoder thread's inputs.
struct DecoderThread {
    frames: Arc<Frames>,
    fb: Arc<Framebuffer>,
    decoder: DecoderFactory,
    /// The newest picture size, announced for the first picture and every change.
    sizes: watch::Sender<Option<(u32, u32)>>,
    keys: mpsc::Sender<()>,
    ends: Ends,
}

/// Paints a picture into the framebuffer, resizing it first if the size
/// changed. Returns whether it was resized; `None` when the size doesn't fit.
fn paint(fb: &Framebuffer, picture: &DecodedFrame<'_>) -> Option<bool> {
    let size = (picture.width, picture.height);
    let resized = fb.size() != size;
    if resized && !fb.try_resize(size.0, size.1) {
        return None;
    }
    let rect = Rect::new(0, 0, picture.width, picture.height);
    fb.write(|px| px.put_bgrx_from(rect, picture.bgra, picture.stride));
    Some(resized)
}

impl DecoderThread {
    fn run(self) {
        let mut decoder = (self.decoder)();
        let mut errors = 0u32;
        let mut announced = false;
        let mut last_request: Option<Instant> = None;
        while let Some(frame) = self.frames.pop() {
            let mut painted = None;
            let result = decoder.decode(&frame.data, &mut |picture| {
                painted = Some((paint(&self.fb, &picture), (picture.width, picture.height)));
            });
            match painted {
                Some((None, _)) => {
                    self.ends.set(End::Failed(ConnectError::Unsupported(
                        "This KVM's picture is too large for this device.".into(),
                    )));
                    return;
                }
                Some((Some(resized), size)) if resized || !announced => {
                    announced = true;
                    self.sizes.send_replace(Some(size));
                }
                _ => {}
            }
            match result {
                Ok(_) => errors = 0,
                Err(DecodeError::Unsupported(_)) => {
                    self.ends.set(End::Failed(ConnectError::Unsupported(
                        "This device can't decode the KVM's video.".into(),
                    )));
                    return;
                }
                Err(DecodeError::SessionLost) => {
                    errors = 0;
                    decoder.reset();
                    if self.frames.skip_to_key() {
                        self.ask_for_key(&mut last_request);
                    }
                }
                Err(DecodeError::NeedKeyframe | DecodeError::Corrupt(_)) => {
                    errors += 1;
                    if errors >= ERRORS_BEFORE_RESET {
                        errors = 0;
                        decoder.reset();
                    }
                    if self.frames.skip_to_key() {
                        self.ask_for_key(&mut last_request);
                    }
                }
            }
        }
    }

    /// Asks the media task for a key frame, at most once every
    /// [`KEYFRAME_SPACING`]: a request that comes too soon waits its turn
    /// (frames are dropped meanwhile) rather than being lost.
    fn ask_for_key(&self, last: &mut Option<Instant>) {
        if let Some(at) = last {
            if let Some(wait) = KEYFRAME_SPACING.checked_sub(at.elapsed()) {
                self.frames.pause(wait);
            }
        }
        let _ = self.keys.try_send(());
        *last = Some(Instant::now());
    }
}

pub struct PiKvmReader {
    control: ControlReceiver,
    /// Pasted text that couldn't be typed.
    notes: mpsc::Receiver<String>,
    sizes: watch::Receiver<Option<(u32, u32)>>,
    end: watch::Receiver<Option<End>>,
    /// The media task touches this one.
    media_seen: Arc<Seen>,
    control_seen: Arc<Seen>,
    /// Silence this long on either socket loses the connection.
    silence: Duration,
    signal: Arc<AtomicBool>,
    link: Arc<Link>,
}

impl PiKvmReader {
    /// How long the quieter socket has said nothing.
    fn idle(&self) -> Duration {
        self.media_seen.idle().max(self.control_seen.idle())
    }

    /// The connection is over: everything stops now.
    fn over(&self, event: ReadEvent) -> ReadEvent {
        self.link.finish();
        event
    }
}

impl Reader for PiKvmReader {
    async fn next(&mut self) -> ReadEvent {
        loop {
            let wait = self.silence.saturating_sub(self.idle());
            tokio::select! {
                biased;
                Ok(()) = self.end.changed() => {
                    let end = self.end.borrow_and_update().clone();
                    match end {
                        Some(End::Lost) => return self.over(ReadEvent::Lost),
                        Some(End::Failed(e)) => return self.over(ReadEvent::Failed(e)),
                        None => {}
                    }
                }
                Ok(()) = self.sizes.changed() => {
                    let size = *self.sizes.borrow_and_update();
                    if let Some((width, height)) = size {
                        return ReadEvent::Event(SessionEvent::DesktopResized { width, height });
                    }
                }
                Some(message) = self.notes.recv() => {
                    return ReadEvent::Event(SessionEvent::Notice { message });
                }
                event = self.control.next() => {
                    self.control_seen.touch();
                    match event {
                        Ok(ControlIn::Streamer { online: Some(online) }) => {
                            if self.signal.swap(online, Ordering::Relaxed) != online {
                                return ReadEvent::Event(SessionEvent::VideoSignal { online });
                            }
                        }
                        Ok(_) => {}
                        Err(e) => {
                            let e = from_kvm(&e);
                            return self.over(if e.is_retryable() {
                                ReadEvent::Lost
                            } else {
                                ReadEvent::Failed(e)
                            });
                        }
                    }
                }
                _ = tokio::time::sleep(wait) => {
                    if self.idle() >= self.silence {
                        return self.over(ReadEvent::Lost);
                    }
                }
            }
        }
    }
}

/// What the writer and its pointer-move timers share.
struct Shared {
    control: tokio::sync::Mutex<ControlSender>,
    pointer: Mutex<Pointer>,
}

/// Pointer moves held to [`MOVE_INTERVAL`].
#[derive(Default)]
struct Pointer {
    last: Option<Instant>,
    /// The newest move that arrived too soon, sent when its turn comes.
    pending: Option<(i16, i16)>,
    /// A timer is waiting to send `pending`.
    scheduled: bool,
}

/// What to do with a pointer move.
enum Move {
    Now,
    Later(Duration),
    /// Already waiting for a timer.
    Held,
}

impl Shared {
    fn pointer(&self) -> MutexGuard<'_, Pointer> {
        self.pointer.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn send(&self, frame: Vec<u8>) {
        // A dead connection shows up as the reader's loss.
        let _ = self.control.lock().await.send(frame).await;
    }

    /// Sends the move now if the last one is old enough; otherwise it waits
    /// for its turn, and a newer move replaces it.
    fn plan_move(&self, to: (i16, i16)) -> Move {
        let mut p = self.pointer();
        let now = Instant::now();
        match p.last.and_then(|at| MOVE_INTERVAL.checked_sub(now - at)) {
            None => {
                p.last = Some(now);
                p.pending = None;
                Move::Now
            }
            Some(wait) => {
                p.pending = Some(to);
                if p.scheduled {
                    Move::Held
                } else {
                    p.scheduled = true;
                    Move::Later(wait)
                }
            }
        }
    }

    /// Sends the move that was held back, if any.
    async fn flush_move(&self) {
        let held = {
            let mut p = self.pointer();
            let held = p.pending.take();
            if held.is_some() {
                p.last = Some(Instant::now());
            }
            held
        };
        if let Some((x, y)) = held {
            self.send(control::mouse_move(x, y)).await;
        }
    }
}

pub struct PiKvmWriter {
    shared: Arc<Shared>,
    kvm: Kvm,
    token: AuthToken,
    prints: mpsc::Sender<String>,
    /// Notices for the reader to report.
    notes: mpsc::Sender<String>,
    fb: Arc<Framebuffer>,
    wheel: Wheel,
    view_only: bool,
    link: Arc<Link>,
}

/// Aborts a task when dropped.
struct AbortOnDrop(Option<AbortHandle>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(task) = &self.0 {
            task.abort();
        }
    }
}

fn button_of(button: MouseButton) -> Option<Button> {
    match button {
        MouseButton::Left => Some(Button::Left),
        MouseButton::Middle => Some(Button::Middle),
        MouseButton::Right => Some(Button::Right),
        // kvmd's HID has no back or forward buttons.
        MouseButton::Back | MouseButton::Forward => None,
    }
}

impl Writer for PiKvmWriter {
    async fn write(&mut self, _data: Vec<u8>) {}

    async fn resize(&mut self, _size: TermSize) {}

    /// Closes both sockets and signs out, within `CLOSE_LIMIT`; whatever is
    /// still running after that is dropped.
    async fn close(&mut self) {
        let media = self
            .link
            .media
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        // The media task is aborted when this ends, timed out or dropped.
        let _abort_media = AbortOnDrop(media.as_ref().map(JoinHandle::abort_handle));
        let polite = async {
            self.link.stop.send_replace(true);
            let control = async { self.shared.control.lock().await.close().await };
            let media = async {
                if let Some(media) = media {
                    let _ = media.await;
                }
            };
            let logout = async {
                let _ = self.kvm.logout(&self.token).await;
            };
            tokio::join!(control, media, logout);
        };
        let _ = tokio::time::timeout(CLOSE_LIMIT, polite).await;
        self.link.finish();
    }

    async fn input(&mut self, event: InputEvent) {
        if self.view_only {
            return;
        }
        match event {
            InputEvent::Key { usage, down } => {
                // Unknown usages are dropped.
                if let Some(name) = key_name(usage) {
                    self.shared.flush_move().await;
                    self.shared.send(control::key(name, down)).await;
                }
            }
            InputEvent::Text { text } => {
                if self.prints.try_send(text).is_err() {
                    let _ = self
                        .notes
                        .try_send("Halo is still typing the previous text.".into());
                }
            }
            InputEvent::PointerMove { x, y } => {
                let (w, h) = self.fb.size();
                let to = (remap(x, w), remap(y, h));
                match self.shared.plan_move(to) {
                    Move::Now => self.shared.send(control::mouse_move(to.0, to.1)).await,
                    Move::Held => {}
                    Move::Later(wait) => {
                        let shared = self.shared.clone();
                        let timer = tokio::spawn(async move {
                            tokio::time::sleep(wait).await;
                            shared.pointer().scheduled = false;
                            shared.flush_move().await;
                        });
                        self.link.track(timer.abort_handle());
                    }
                }
            }
            InputEvent::Button { button, down } => {
                if let Some(button) = button_of(button) {
                    // The click lands where the pointer last went.
                    self.shared.flush_move().await;
                    self.shared.send(control::mouse_button(button, down)).await;
                }
            }
            InputEvent::Scroll { dx, dy } => {
                if let Some((sx, sy)) = self.wheel.add(dx, dy) {
                    self.shared.flush_move().await;
                    self.shared.send(control::wheel(sx, sy)).await;
                }
            }
            // RemoteApp windows exist only over RDP.
            InputEvent::RemoteApp(_) => {}
        }
    }

    // The KVM has no clipboard sync (the app types text instead) and takes
    // its picture size from the computer, so `send_clipboard` and
    // `request_size` stay the no-ops of the trait.
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(key: bool) -> VideoFrame {
        VideoFrame {
            key,
            data: vec![u8::from(key)],
        }
    }

    fn keys(frames: &Frames) -> Vec<bool> {
        let mut found = Vec::new();
        while let Some(f) = {
            let mut q = frames.lock();
            q.frames.pop_front()
        } {
            found.push(f.key);
        }
        found
    }

    #[test]
    fn a_full_queue_drops_frames_until_the_next_key_frame() {
        let frames = Frames::new(2);
        assert_eq!(frames.admit(frame(true)), Admit::Queued);
        assert_eq!(frames.admit(frame(false)), Admit::Queued);
        // Full: the first drop asks for a key frame, later ones don't.
        assert_eq!(frames.admit(frame(false)), Admit::NeedKey);
        assert_eq!(frames.admit(frame(false)), Admit::Dropped);
        // The key frame replaces what was waiting.
        assert_eq!(frames.admit(frame(true)), Admit::Queued);
        assert_eq!(keys(&frames), vec![true]);
        assert_eq!(frames.admit(frame(false)), Admit::Queued);
    }

    #[test]
    fn a_key_frame_arriving_at_a_full_queue_replaces_it() {
        let frames = Frames::new(2);
        frames.admit(frame(false));
        frames.admit(frame(false));
        assert_eq!(frames.admit(frame(true)), Admit::Queued);
        assert_eq!(keys(&frames), vec![true]);
    }

    #[test]
    fn skipping_keeps_a_waiting_key_frame_and_otherwise_waits_for_one() {
        let frames = Frames::new(4);
        frames.admit(frame(false));
        frames.admit(frame(true));
        frames.admit(frame(false));
        frames.skip_to_key();
        assert_eq!(keys(&frames), vec![true, false]);

        let frames = Frames::new(4);
        frames.admit(frame(false));
        frames.skip_to_key();
        assert_eq!(frames.admit(frame(false)), Admit::Dropped);
        assert_eq!(frames.admit(frame(true)), Admit::Queued);
    }

    #[test]
    fn a_frame_lost_to_overflow_keeps_refusing_p_frames_after_a_skip_finds_a_key() {
        let frames = Frames::new(2);
        frames.admit(frame(false));
        frames.admit(frame(true));
        // Full: this P frame is lost, so later P frames can't be decoded.
        assert_eq!(frames.admit(frame(false)), Admit::NeedKey);
        // A decode error: the queued key frame is kept and no request is needed.
        assert!(!frames.skip_to_key());
        assert_eq!(frames.admit(frame(false)), Admit::Dropped);
        assert_eq!(frames.admit(frame(true)), Admit::Queued);
        assert_eq!(keys(&frames), vec![true]);
    }

    #[test]
    fn a_skip_says_whether_a_key_frame_must_be_asked_for() {
        let frames = Frames::new(4);
        frames.admit(frame(false));
        frames.admit(frame(true));
        assert!(!frames.skip_to_key());
        let frames = Frames::new(4);
        frames.admit(frame(false));
        assert!(frames.skip_to_key());
    }

    /// Fails P frames (data `[0]`) and paints a 2x2 picture for key frames.
    struct FailsP;

    impl H264Decoder for FailsP {
        fn decode(
            &mut self,
            au: &[u8],
            f: &mut dyn FnMut(DecodedFrame<'_>),
        ) -> Result<bool, DecodeError> {
            if au == [0] {
                return Err(DecodeError::Corrupt("test"));
            }
            f(DecodedFrame {
                width: 2,
                height: 2,
                stride: 8,
                bgra: &[0; 16],
            });
            Ok(true)
        }

        fn reset(&mut self) {}
    }

    fn fails_p() -> Box<dyn H264Decoder> {
        Box::new(FailsP)
    }

    /// Runs the decoder thread over `queued`, waits for the key frame's
    /// picture, and returns whether a key frame was asked for.
    fn asks_for_a_key(queued: &[bool]) -> bool {
        let frames = Frames::new(4);
        for key in queued {
            frames.admit(frame(*key));
        }
        let (sizes, mut sized) = watch::channel(None);
        let (keys, mut asked) = mpsc::channel(1);
        let (end_tx, _end_rx) = watch::channel(None);
        let thread = DecoderThread {
            frames: frames.clone(),
            fb: Arc::new(Framebuffer::new(2, 2)),
            decoder: fails_p,
            sizes,
            keys,
            ends: Ends(Arc::new(end_tx)),
        };
        let running = std::thread::spawn(move || thread.run());
        let started = Instant::now();
        let mut result = false;
        while started.elapsed() < Duration::from_secs(5) {
            if asked.try_recv().is_ok() {
                result = true;
                break;
            }
            if sized.has_changed().unwrap_or(false) {
                sized.mark_unchanged();
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        frames.close();
        running.join().unwrap();
        result || asked.try_recv().is_ok()
    }

    #[test]
    fn a_decode_error_asks_for_a_key_frame_only_when_none_is_queued() {
        assert!(!asks_for_a_key(&[false, true]));
        assert!(asks_for_a_key(&[false]));
    }

    #[test]
    fn closing_wakes_the_decoder_and_refuses_frames() {
        let frames = Frames::new(2);
        let waiting = {
            let frames = frames.clone();
            std::thread::spawn(move || frames.pop())
        };
        std::thread::sleep(Duration::from_millis(20));
        frames.close();
        assert!(waiting.join().unwrap().is_none());
        assert_eq!(frames.admit(frame(true)), Admit::Dropped);
    }

    #[test]
    fn a_pause_ends_early_when_the_queue_closes() {
        let frames = Frames::new(2);
        let closer = {
            let frames = frames.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                frames.close();
            })
        };
        let started = Instant::now();
        frames.pause(Duration::from_secs(10));
        assert!(started.elapsed() < Duration::from_secs(5));
        closer.join().unwrap();
    }

    #[tokio::test]
    async fn a_close_that_ends_early_still_aborts_the_media_task() {
        let task = tokio::spawn(std::future::pending::<()>());
        let guard = AbortOnDrop(Some(task.abort_handle()));
        // Like the close future being dropped, or timing out, mid-way.
        let close = async move {
            let _guard = guard;
            std::future::pending::<()>().await;
        };
        let _ = tokio::time::timeout(Duration::from_millis(10), close).await;
        let ended = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("the task ends");
        assert!(ended.unwrap_err().is_cancelled());
    }

    #[test]
    fn kvm_errors_map_to_connect_errors() {
        assert_eq!(
            from_kvm(&PiKvmError::Refused),
            ConnectError::Network(NetworkKind::Refused)
        );
        assert_eq!(
            from_kvm(&PiKvmError::Closed),
            ConnectError::Network(NetworkKind::Lost)
        );
        assert_eq!(
            from_kvm(&PiKvmError::CertChanged),
            ConnectError::HostKeyChanged
        );
        assert_eq!(
            from_kvm(&PiKvmError::NoH264),
            ConnectError::Unsupported("This KVM doesn't offer H.264 video.".into())
        );
        assert!(!from_kvm(&PiKvmError::Protocol("x".into())).is_retryable());
        assert!(!from_kvm(&PiKvmError::BadCredentials).is_retryable());
    }

    #[test]
    fn the_limits_default_to_the_spec() {
        let limits = PiKvmLimits::default();
        assert_eq!(limits.silence, Duration::from_secs(15));
        assert_eq!(limits.ping, Duration::from_secs(5));
        assert_eq!(limits.connect, Duration::from_secs(15));
        assert_eq!(limits.queue, 4);
    }

    #[test]
    fn a_failed_paste_reads_as_a_sentence() {
        assert_eq!(
            print_failed(&PiKvmError::Timeout),
            "Halo couldn't type the text: timed out."
        );
    }
}
