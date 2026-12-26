//! The live session (spec §6): IronRDP's `ActiveStage` on a dedicated
//! `halo-rdp-session` thread, fed by a reader task, writing through a writer
//! task, and copying changed rectangles into the shared framebuffer.

use std::fmt;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::Duration;

use halo_framebuffer::{Framebuffer, Rect};
use ironrdp_cliprdr::CliprdrClient;
use ironrdp_connector::connection_activation::{
    ConnectionActivationSequence, ConnectionActivationState,
};
use ironrdp_connector::Sequence as _;
use ironrdp_core::WriteBuf;
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_graphics::pointer::DecodedPointer;
use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode};
use ironrdp_pdu::rdp::session_info::ServerAutoReconnect;
use ironrdp_pdu::window::WindowingOrder;
use ironrdp_pdu::Action;
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{
    ActiveStage, ActiveStageBuilder, ActiveStageOutput, GracefulDisconnectReason,
};
use ironrdp_svc::SvcProcessorMessages;
use ironrdp_tokio::split_tokio_framed;
use tokio::sync::oneshot;
use tokio::task::AbortHandle;

use crate::clipboard::{cost, ClipEvent, Clipboard, ClipboardPart};
use crate::connect::Connected;
use crate::display::DisplayRequest;
use crate::error::RdpError;
use crate::input::{FastPathInputEvent, MAX_BATCH};
use crate::rail::{RailClient, RailCommand, RailEvent};
use crate::sound::AudioQueue;

/// A windowing order's rough cost in the event queue (icons make some big).
const WINDOW_ORDER_COST: usize = 1024;

/// The biggest pointer shape shown; Windows sends up to 384×384 at high scales.
pub const MAX_CURSOR: u16 = 384;

/// The server's auto-reconnect cookie, kept for the next connection. Opaque
/// and secret: it stands in for a sign-in.
#[derive(Clone)]
pub struct ReconnectCookie(pub(crate) ServerAutoReconnect);

impl fmt::Debug for ReconnectCookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ReconnectCookie(***)")
    }
}

/// Something the session saw, besides pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RdpEvent {
    /// The desktop has a new size; the framebuffer has a new epoch.
    Resized {
        width: u32,
        height: u32,
    },
    /// A pointer shape as straight RGBA; empty to hide it.
    Cursor {
        width: u32,
        height: u32,
        hotspot_x: u32,
        hotspot_y: u32,
        rgba: Vec<u8>,
    },
    Clipboard(String),
    ClipboardEcho,
    RichClipboard(Vec<ClipboardPart>),
    ClipboardFiles(bool),
    /// RemoteApp windows were created, changed or deleted (in wire order).
    Windows(Vec<WindowingOrder>),
    /// The server said something on the RemoteApp channel.
    RemoteApp(RailEvent),
    /// A new auto-reconnect cookie (compared by presence only).
    ReconnectCookie,
    /// Windows ended the session on purpose; don't reconnect. With a message
    /// for the user when the reason is known.
    Ended(Option<String>),
    /// The connection ended; no more events follow.
    Lost(RdpError),
}

/// What Windows' reason for ending a session means to the user (spec §7).
pub fn end_message(code: ProtocolIndependentCode) -> Option<&'static str> {
    use ProtocolIndependentCode as C;
    Some(match code {
        C::LogoffByUser => "You signed out of Windows.",
        C::DisconnectedByOtherconnection => "Someone else signed in to this computer.",
        C::IdleTimeout => "The session ended after being idle.",
        C::LogonTimeout => "The session ended because signing in took too long.",
        C::RpcInitiatedDisconnect | C::RpcInitiatedDisconnectByuser => {
            "An administrator disconnected the session."
        }
        C::RpcInitiatedLogoff => "An administrator signed you out.",
        C::ServerShutdown => "The computer is shutting down.",
        _ => return None,
    })
}

/// IronRDP hands over only `ErrorInfo::description()`, so the known codes
/// are matched by their description.
fn ending(reason: &GracefulDisconnectReason) -> Option<String> {
    use ProtocolIndependentCode as C;
    let GracefulDisconnectReason::Other(text) = reason else {
        return None;
    };
    [
        C::LogoffByUser,
        C::DisconnectedByOtherconnection,
        C::IdleTimeout,
        C::LogonTimeout,
        C::RpcInitiatedDisconnect,
        C::RpcInitiatedDisconnectByuser,
        C::RpcInitiatedLogoff,
        C::ServerShutdown,
    ]
    .into_iter()
    .find(|c| ErrorInfo::ProtocolIndependentCode(*c).description() == *text)
    .and_then(end_message)
    .map(Into::into)
}

/// A 12×19 arrow (outline black, fill white), for "the default pointer".
pub fn default_arrow() -> (u32, u32, Vec<u8>) {
    const ROWS: [&str; 19] = [
        "X           ",
        "XX          ",
        "X.X         ",
        "X..X        ",
        "X...X       ",
        "X....X      ",
        "X.....X     ",
        "X......X    ",
        "X.......X   ",
        "X........X  ",
        "X.........X ",
        "X......XXXXX",
        "X...X..X    ",
        "X..XX..X    ",
        "X.X  X..X   ",
        "XX   X..X   ",
        "X     X..X  ",
        "      X..X  ",
        "       XX   ",
    ];
    let mut rgba = Vec::with_capacity(12 * 19 * 4);
    for row in ROWS {
        for c in row.bytes() {
            rgba.extend_from_slice(match c {
                b'X' => &[0, 0, 0, 255],
                b'.' => &[255, 255, 255, 255],
                _ => &[0, 0, 0, 0],
            });
        }
    }
    (12, 19, rgba)
}

fn cursor_event(p: &DecodedPointer) -> Option<RdpEvent> {
    if p.width > MAX_CURSOR || p.height > MAX_CURSOR {
        return None;
    }
    let (w, h) = (u32::from(p.width), u32::from(p.height));
    if p.bitmap_data.len() != (w * h * 4) as usize {
        return None;
    }
    Some(RdpEvent::Cursor {
        width: w,
        height: h,
        hotspot_x: u32::from(p.hotspot_x).min(w.saturating_sub(1)),
        hotspot_y: u32::from(p.hotspot_y).min(h.saturating_sub(1)),
        rgba: p.bitmap_data.clone(),
    })
}

fn rect_of(r: &InclusiveRectangle) -> Rect {
    Rect::new(
        u32::from(r.left),
        u32::from(r.top),
        u32::from(r.right.saturating_sub(r.left)) + 1,
        u32::from(r.bottom.saturating_sub(r.top)) + 1,
    )
}

/// Server PDUs read ahead of the worker before the reader waits.
const FRAME_BACKLOG: usize = 32;

// Batch complete fast-path PDUs while the socket is busy. Reserve the whole
// slot against the queue budget and never grow it. Only consecutive moves
// may replace one another, so wheel deltas, keys and clicks stay ordered.
const INPUT_SLOT: usize = 8192;
type InputSlot = std::sync::Mutex<Vec<u8>>;
enum Outbound {
    Frame(Vec<u8>),
    Input(Arc<InputSlot>),
}
impl Outbound {
    fn cost(&self) -> usize {
        match self {
            Self::Frame(bytes) => bytes.capacity(),
            Self::Input(_) => INPUT_SLOT,
        }
    }

    fn into_bytes(self) -> Vec<u8> {
        match self {
            Self::Frame(bytes) => bytes,
            Self::Input(slot) => {
                std::mem::take(&mut *slot.lock().unwrap_or_else(|e| e.into_inner()))
            }
        }
    }
}

#[derive(Default)]
struct PendingInput {
    slot: std::sync::Weak<InputSlot>,
    last_move: Option<usize>,
}
impl PendingInput {
    fn enqueue(
        &mut self,
        out: &halo_bounded_queue::Sender<Outbound>,
        bytes: Vec<u8>,
        motion: bool,
    ) {
        let previous = self.last_move.take();
        if bytes.len() > INPUT_SLOT {
            self.slot = Default::default();
            let _ = out.send(Outbound::Frame(bytes));
            return;
        }
        self.last_move = motion.then_some(bytes.len());
        if let Some(slot) = self.slot.upgrade() {
            let mut current = slot.lock().unwrap_or_else(|e| e.into_inner());
            // An empty slot has already been taken by the writer.
            if !current.is_empty() {
                if motion && previous == Some(bytes.len()) {
                    let start = current.len() - bytes.len();
                    current[start..].copy_from_slice(&bytes);
                    return;
                }
                if current.len() + bytes.len() <= INPUT_SLOT {
                    current.extend_from_slice(&bytes);
                    return;
                }
            }
        }
        let mut batch = Vec::with_capacity(INPUT_SLOT);
        batch.extend_from_slice(&bytes);
        let slot = Arc::new(InputSlot::new(batch));
        self.slot = Arc::downgrade(&slot);
        let _ = out.send(Outbound::Input(slot));
    }
}

enum Msg {
    Frame(Action, Vec<u8>),
    TransportFailed(RdpError),
    ClipboardTimeout,
    ExpireClipboardLocks,
    Input(Vec<FastPathInputEvent>),
    Clipboard(Vec<ClipboardPart>),
    Resize(DisplayRequest),
    Rail(RailCommand),
    Close(oneshot::Sender<()>),
}

// Leave room inside the session supervisor's two-second close deadline.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

struct CloseAudio(Option<Arc<AudioQueue>>);

impl Drop for CloseAudio {
    fn drop(&mut self) {
        if let Some(queue) = &self.0 {
            queue.close();
        }
    }
}

async fn write_frames(
    mut write: impl ironrdp_tokio::FramedWrite,
    mut outgoing: halo_bounded_queue::Receiver<Outbound>,
    mut cancel: halo_bounded_queue::Cancellation,
) -> Result<(), RdpError> {
    tokio::select! {
        _ = cancel.cancelled() => Err(RdpError::Lost),
        result = async {
            while let Some(frame) = outgoing.recv().await {
                write.write_all(&frame.into_bytes()).await?;
            }
            Ok(())
        } => result,
    }
}

// The socket writer must not survive worker shutdown, even during a stalled
// write or an unwinding worker. The reader also owns cancellation for UI teardown.
struct AbortOnDrop(AbortHandle);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Events from the session. Dropping it stops reading the connection.
pub struct RdpReader {
    events: halo_bounded_queue::Receiver<RdpEvent>,
    cookie: Arc<std::sync::Mutex<Option<ReconnectCookie>>>,
    reader: AbortHandle,
    writer: AbortHandle,
}

impl Drop for RdpReader {
    fn drop(&mut self) {
        self.reader.abort();
        self.writer.abort();
    }
}

impl RdpReader {
    /// The next event; `Lost` forever once the session has ended.
    pub async fn next(&mut self) -> RdpEvent {
        self.events
            .recv()
            .await
            .unwrap_or(RdpEvent::Lost(RdpError::Lost))
    }

    /// The latest auto-reconnect cookie, if the server sent one.
    pub fn reconnect_cookie(&self) -> Option<ReconnectCookie> {
        self.cookie
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

/// Commands to the session. Cheap to clone.
#[derive(Clone)]
pub struct RdpWriter {
    inbox: halo_bounded_queue::Sender<Msg>,
}

impl RdpWriter {
    /// Sends input, in fast-path batches of at most [`MAX_BATCH`] events.
    pub async fn input(&self, events: Vec<FastPathInputEvent>) {
        if !events.is_empty() {
            let _ = self.inbox.send(Msg::Input(events));
        }
    }

    /// Offers `text` as the local clipboard.
    pub async fn clipboard(&self, text: String) {
        self.rich_clipboard(vec![ClipboardPart::Text { text }])
            .await;
    }

    pub async fn rich_clipboard(&self, parts: Vec<ClipboardPart>) {
        let _ = self.inbox.send(Msg::Clipboard(parts));
    }

    /// Asks for a new desktop size and scale, once Display Control is ready.
    pub async fn resize(&self, request: DisplayRequest) {
        let _ = self.inbox.send(Msg::Resize(request));
    }

    /// Asks something of a RemoteApp window; ignored outside RemoteApp.
    pub async fn rail(&self, command: RailCommand) {
        let _ = self.inbox.send(Msg::Rail(command));
    }

    /// Ends the session politely.
    pub async fn close(&self) {
        let (done, drained) = oneshot::channel();
        if self.inbox.send(Msg::Close(done)).is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(2), drained).await;
        }
    }
}

impl Connected {
    /// The sound queue, when sound plays on this device.
    pub fn audio(&self) -> Option<Arc<AudioQueue>> {
        self.audio.clone()
    }

    /// Starts the session: decoding into `fb` (resized to the desktop first),
    /// with a reader task and a writer task on the current Tokio runtime.
    pub fn start(self, fb: Arc<Framebuffer>) -> (RdpReader, RdpWriter) {
        let Connected {
            framed,
            result,
            clip_events,
            audio,
            rail_events,
            ..
        } = self;
        let audio = CloseAudio(audio);
        let (mut read, write) = split_tokio_framed(framed);
        let (inbox, mut messages) = halo_bounded_queue::channel(Msg::cost);
        let (out, outgoing) = halo_bounded_queue::channel(Outbound::cost);
        let (events, event_rx) = halo_bounded_queue::channel(|event| match event {
            RdpEvent::Cursor { rgba, .. } => rgba.capacity(),
            RdpEvent::Clipboard(text) => text.capacity(),
            RdpEvent::RichClipboard(parts) => cost(parts),
            RdpEvent::Windows(orders) => orders.len() * WINDOW_ORDER_COST,
            RdpEvent::RemoteApp(event) => crate::rail::cost(event),
            _ => 0,
        });
        let cookie = Arc::new(std::sync::Mutex::new(None));

        // The server's PDUs wait for room instead of failing the inbox: a large
        // desktop's first paint is hundreds of them at once, and the worker never
        // waits on the reader, so waiting here can't stall it. TCP slows the server.
        let (frames, mut net) = tokio::sync::mpsc::channel(FRAME_BACKLOG);
        let reader = tokio::spawn(async move {
            loop {
                match read.read_pdu().await {
                    Ok((action, frame)) => {
                        if frames
                            .send(Msg::Frame(action, frame.to_vec()))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(e) => {
                        let _ = frames.send(Msg::TransportFailed(RdpError::from(e))).await;
                        return;
                    }
                }
            }
        })
        .abort_handle();
        let mut writer_task = tokio::spawn(write_frames(write, outgoing, out.cancellation()));
        let writer = writer_task.abort_handle();
        let writer_guard = AbortOnDrop(writer.clone());

        let (width, height) = (result.desktop_size.width, result.desktop_size.height);
        if !fb.try_resize(u32::from(width), u32::from(height)) {
            let _ = events.send(RdpEvent::Lost(RdpError::Protocol(
                "framebuffer storage budget exhausted".into(),
            )));
            return (
                RdpReader {
                    events: event_rx,
                    cookie,
                    reader,
                    writer,
                },
                RdpWriter { inbox },
            );
        }
        let _ = events.send(RdpEvent::Resized {
            width: u32::from(width),
            height: u32::from(height),
        });
        let window_support_level = result.window_support_level;
        let mut stage = ActiveStageBuilder {
            static_channels: result.static_channels,
            user_channel_id: result.user_channel_id,
            io_channel_id: result.io_channel_id,
            message_channel_id: result.message_channel_id,
            share_id: result.share_id,
            compression_type: result.compression_type,
            enable_server_pointer: result.enable_server_pointer,
            pointer_software_rendering: result.pointer_software_rendering,
        }
        .build();
        stage.set_window_support_level(window_support_level);
        #[cfg(feature = "capture")]
        let recorder = crate::capture::Recorder::start(crate::capture::Header {
            width,
            height,
            io_channel_id: result.io_channel_id,
            user_channel_id: result.user_channel_id,
            share_id: result.share_id,
        });
        let mut worker = Worker {
            #[cfg(feature = "capture")]
            recorder,
            stage,
            image: DecodedImage::new(PixelFormat::BgrA32, width, height),
            fb,
            activation: result.activation_factory,
            reactivating: None,
            pending_resize: None,
            clipboard: Clipboard::default(),
            clip_events,
            rail_events,
            out,
            pending_input: PendingInput::default(),
            events: events.clone(),
            cookie: cookie.clone(),
        };
        worker.send(vec![crate::input::locks_off()]);
        let runtime = tokio::runtime::Handle::current();
        let thread = std::thread::Builder::new()
            .name("halo-rdp-session".into())
            .spawn(move || {
                let _audio = audio;
                let _writer_guard = writer_guard;
                let mut lock_cleanup = runtime.block_on(async {
                    tokio::time::interval(std::time::Duration::from_secs(30))
                });
                // Commands first, so Close and input aren't stuck behind a paint.
                while let Some(msg) = runtime.block_on(async {
                    let deadline = worker.clipboard.recovery_deadline();
                    tokio::select! {
                        biased;
                        result = &mut writer_task => {
                            let error = result.ok().and_then(Result::err).unwrap_or(RdpError::Lost);
                            Some(Msg::TransportFailed(error))
                        },
                        _ = async { if let Some(at) = deadline { tokio::time::sleep_until(at).await } }, if deadline.is_some() => Some(Msg::ClipboardTimeout),
                        _ = lock_cleanup.tick(), if worker.clip_events.is_some() => Some(Msg::ExpireClipboardLocks),
                        msg = messages.recv() => msg,
                        frame = net.recv() => frame,
                    }
                }) {
                    if let ControlFlow::Break(close) = worker.handle(msg) {
                        if let Some(done) = close {
                            // Closing the last sender preserves every queued frame in FIFO order.
                            drop(worker.out);
                            let drain = runtime.block_on(async {
                                tokio::time::timeout(DRAIN_TIMEOUT, writer_task)
                                    .await
                                    .map_err(|_| RdpError::Timeout)?
                                    .map_err(|_| RdpError::Lost)?
                            });
                            if let Err(error) = drain {
                                let _ = worker.events.send(RdpEvent::Lost(error));
                            }
                            let _ = done.send(());
                        }
                        break;
                    }
                }
            });
        if thread.is_err() {
            let _ = events.send(RdpEvent::Lost(RdpError::Protocol(
                "couldn't start the session thread".into(),
            )));
        }
        (
            RdpReader {
                events: event_rx,
                cookie,
                reader,
                writer,
            },
            RdpWriter { inbox },
        )
    }
}

struct Worker {
    #[cfg(feature = "capture")]
    recorder: Option<crate::capture::Recorder>,
    stage: ActiveStage,
    image: DecodedImage,
    fb: Arc<Framebuffer>,
    activation: ironrdp_connector::connection_activation::ConnectionActivationFactory,
    reactivating: Option<ConnectionActivationSequence>,
    pending_resize: Option<DisplayRequest>,
    clipboard: Clipboard,
    clip_events: Option<halo_bounded_queue::Receiver<ClipEvent>>,
    rail_events: Option<halo_bounded_queue::Receiver<RailEvent>>,
    out: halo_bounded_queue::Sender<Outbound>,
    pending_input: PendingInput,
    events: halo_bounded_queue::Sender<RdpEvent>,
    cookie: Arc<std::sync::Mutex<Option<ReconnectCookie>>>,
}

fn channel_failed(
    clipboard: Option<&halo_bounded_queue::Receiver<ClipEvent>>,
    rail: Option<&halo_bounded_queue::Receiver<RailEvent>>,
) -> bool {
    clipboard.is_some_and(|rx| rx.is_failed()) || rail.is_some_and(|rx| rx.is_failed())
}

impl Worker {
    /// Only an intentional close asks the worker to drain before exiting.
    fn handle(&mut self, msg: Msg) -> ControlFlow<Option<oneshot::Sender<()>>> {
        let result = match msg {
            Msg::Frame(action, frame) => self.frame(action, &frame),
            Msg::TransportFailed(e) => Err(e),
            Msg::ExpireClipboardLocks => {
                if let Some(client) = self.stage.get_svc_processor_mut::<CliprdrClient>() {
                    let messages = client.drive_timeouts().ok();
                    self.send_clip_messages(messages);
                    // Synthetic file errors can start a fallback without another PDU.
                    self.clipboard_events();
                }
                Ok(true)
            }
            Msg::ClipboardTimeout => match self.clipboard.timed_out() {
                Some(parts) => {
                    self.publish_clipboard(parts);
                    Ok(true)
                }
                None => Err(RdpError::Timeout),
            },
            Msg::Input(events) => {
                self.send(events);
                Ok(true)
            }
            Msg::Clipboard(parts) => {
                if let Some(client) = self.stage.get_svc_processor_mut::<CliprdrClient>() {
                    let messages = self.clipboard.offer(client, parts);
                    self.send_clip_messages(messages);
                }
                Ok(true)
            }
            Msg::Close(done) => {
                if let Ok(outputs) = self.stage.graceful_shutdown() {
                    for output in outputs {
                        if let ActiveStageOutput::ResponseFrame(frame) = output {
                            self.write(frame);
                        }
                    }
                }
                return ControlFlow::Break(Some(done));
            }
            Msg::Rail(command) => {
                self.rail_command(command);
                Ok(true)
            }
            Msg::Resize(request) => {
                self.pending_resize = Some(request);
                self.try_resize();
                Ok(true)
            }
        };
        match result {
            Ok(true)
                if !self.out.is_failed()
                    && !self.events.is_failed()
                    && !channel_failed(self.clip_events.as_ref(), self.rail_events.as_ref()) =>
            {
                ControlFlow::Continue(())
            }
            Ok(_) => ControlFlow::Break(None),
            Err(e) => {
                let _ = self.events.send(RdpEvent::Lost(e));
                ControlFlow::Break(None)
            }
        }
    }

    fn emit(&self, event: RdpEvent) {
        let _ = self.events.send(event);
    }

    fn write(&mut self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.pending_input = PendingInput::default();
            let _ = self.out.send(Outbound::Frame(bytes));
        }
    }

    fn send(&mut self, events: Vec<FastPathInputEvent>) {
        if self.reactivating.is_some() {
            return;
        }
        for batch in events.chunks(MAX_BATCH) {
            if let Ok(outputs) = self.stage.process_fastpath_input(&mut self.image, batch) {
                for o in outputs {
                    if let ActiveStageOutput::ResponseFrame(f) = o {
                        let motion = matches!(batch, [FastPathInputEvent::MouseEvent(m)] if m.flags == ironrdp_pdu::input::mouse::PointerFlags::MOVE);
                        self.pending_input.enqueue(&self.out, f, motion);
                    }
                }
            }
        }
    }

    fn frame(&mut self, action: Action, frame: &[u8]) -> Result<bool, RdpError> {
        if self.reactivating.is_some() {
            self.reactivate_step(frame)?;
            return Ok(true);
        }
        #[cfg(feature = "capture")]
        if let (Some(r), Action::FastPath) = (&mut self.recorder, action) {
            r.frame(frame);
        }
        let outputs = self
            .stage
            .process(&mut self.image, action, frame, None)
            .map_err(|e| RdpError::Protocol(e.to_string()))?;
        for output in outputs {
            match output {
                ActiveStageOutput::ResponseFrame(f) => self.write(f),
                ActiveStageOutput::GraphicsUpdate(r) => {
                    let rect = rect_of(&r);
                    let stride = self.image.stride();
                    let data = self.image.data();
                    self.fb.write(|px| px.put_bgrx_from(rect, data, stride));
                }
                ActiveStageOutput::PointerDefault => {
                    let (width, height, rgba) = default_arrow();
                    self.emit(RdpEvent::Cursor {
                        width,
                        height,
                        hotspot_x: 0,
                        hotspot_y: 0,
                        rgba,
                    });
                }
                ActiveStageOutput::PointerHidden => self.emit(RdpEvent::Cursor {
                    width: 0,
                    height: 0,
                    hotspot_x: 0,
                    hotspot_y: 0,
                    rgba: Vec::new(),
                }),
                ActiveStageOutput::PointerBitmap(p) => {
                    if let Some(e) = cursor_event(&p) {
                        self.emit(e);
                    }
                }
                ActiveStageOutput::AutoReconnectCookie(c) => {
                    *self.cookie.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(ReconnectCookie(c));
                    self.emit(RdpEvent::ReconnectCookie);
                }
                ActiveStageOutput::Terminate(reason) => {
                    self.emit(RdpEvent::Ended(ending(&reason)));
                    return Ok(false);
                }
                ActiveStageOutput::WindowingOrders(orders) => {
                    self.emit(RdpEvent::Windows(orders));
                }
                ActiveStageOutput::DeactivateAll => {
                    self.reactivating = Some(self.activation.create());
                    self.drive_reactivation()?;
                    return Ok(true);
                }
                _ => {}
            }
        }
        self.clipboard_events();
        self.rail_events();
        self.try_resize();
        Ok(true)
    }

    /// Feeds one frame to the reactivation sequence.
    fn reactivate_step(&mut self, frame: &[u8]) -> Result<(), RdpError> {
        let Some(seq) = self.reactivating.as_mut() else {
            return Ok(());
        };
        let mut buf = WriteBuf::new();
        let written = seq
            .step(frame, None, &mut buf)
            .map_err(|e| RdpError::Protocol(e.to_string()))?;
        if written.size().is_some() {
            self.write(buf.filled().to_vec());
        }
        self.drive_reactivation()
    }

    /// Runs the steps that need no input, and finishes once finalized.
    fn drive_reactivation(&mut self) -> Result<(), RdpError> {
        loop {
            let Some(seq) = self.reactivating.as_mut() else {
                return Ok(());
            };
            if let ConnectionActivationState::Finalized {
                desktop_size,
                share_id,
                enable_server_pointer,
                pointer_software_rendering,
                static_channel_chunk_size,
                ..
            } = seq.connection_activation_state()
            {
                let (io, user) = (seq.io_channel_id(), seq.user_channel_id());
                self.reactivating = None;
                if !self.stage.reactivate(
                    io,
                    user,
                    share_id,
                    enable_server_pointer,
                    pointer_software_rendering,
                    static_channel_chunk_size,
                ) {
                    return Err(RdpError::Protocol("bad channel chunk size".into()));
                }
                let (w, h) = (desktop_size.width, desktop_size.height);
                if crate::display::too_big(w, h) {
                    return Err(RdpError::Protocol("the desktop is too big".into()));
                }
                self.image = DecodedImage::new(PixelFormat::BgrA32, 1, 1);
                self.image = DecodedImage::new(PixelFormat::BgrA32, w, h);
                if !self.fb.try_resize(u32::from(w), u32::from(h)) {
                    return Err(RdpError::Protocol(
                        "framebuffer storage budget exhausted".into(),
                    ));
                }
                self.emit(RdpEvent::Resized {
                    width: u32::from(w),
                    height: u32::from(h),
                });
                return Ok(());
            }
            if seq.next_pdu_hint().is_some() {
                return Ok(());
            }
            let mut buf = WriteBuf::new();
            let written = seq
                .step_no_input(&mut buf)
                .map_err(|e| RdpError::Protocol(e.to_string()))?;
            if written.size().is_some() {
                self.write(buf.filled().to_vec());
            }
        }
    }

    fn try_resize(&mut self) {
        if self.reactivating.is_some() {
            return;
        }
        let Some(r) = self.pending_resize else {
            return;
        };
        if self.stage.display_control_ready() != Some(true) {
            return;
        }
        if let Some(Ok(bytes)) =
            self.stage
                .encode_resize(r.width, r.height, Some(r.scale_percent), None)
        {
            self.write(bytes);
            self.pending_resize = None;
        }
    }

    fn send_clip_messages(
        &mut self,
        messages: Option<ironrdp_cliprdr::CliprdrSvcMessages<ironrdp_cliprdr::Client>>,
    ) {
        if let Some(messages) = messages {
            if let Ok(mut bytes) = self.stage.process_svc_processor_messages(messages) {
                // Large clipboard frames may have spare encoder capacity above
                // the queue budget even when the wire data fits.
                bytes.shrink_to_fit();
                self.write(bytes);
            }
        }
    }

    fn rail_command(&mut self, command: RailCommand) {
        if self.reactivating.is_some() {
            return;
        }
        let Some(rail) = self.stage.get_svc_processor_mut::<RailClient>() else {
            return;
        };
        let messages = rail.command(command);
        if messages.is_empty() {
            return;
        }
        if let Ok(bytes) = self
            .stage
            .process_svc_processor_messages(SvcProcessorMessages::<RailClient>::new(messages))
        {
            self.write(bytes);
        }
    }

    /// Passes on what the RemoteApp channel heard.
    fn rail_events(&mut self) {
        let Some(rx) = &mut self.rail_events else {
            return;
        };
        while let Ok(event) = rx.try_recv() {
            let _ = self.events.send(RdpEvent::RemoteApp(event));
        }
    }

    fn clipboard_events(&mut self) {
        let Some(rx) = &mut self.clip_events else {
            return;
        };
        let pending: Vec<ClipEvent> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        for event in pending {
            let Some(client) = self.stage.get_svc_processor_mut::<CliprdrClient>() else {
                continue;
            };
            // An empty offer invalidates deferred local copies immediately.
            // The UI may receive no data for unsupported or oversized formats.
            let remote_copy = matches!(event, ClipEvent::Remote(_));
            let ready = matches!(event, ClipEvent::Ready);
            let previous = self.clipboard.files_enabled();
            let messages = self.clipboard.handle(client, event);
            if ready || previous != self.clipboard.files_enabled() {
                self.emit(RdpEvent::ClipboardFiles(self.clipboard.files_enabled()));
            }
            if remote_copy {
                self.emit(RdpEvent::RichClipboard(Vec::new()));
            }
            self.send_clip_messages(messages);
            if let Some(parts) = self.clipboard.take() {
                self.publish_clipboard(parts);
            }
        }
    }

    fn publish_clipboard(&mut self, mut parts: Vec<ClipboardPart>) {
        if self.clipboard.is_echo(&parts) {
            self.emit(RdpEvent::ClipboardEcho);
        } else if matches!(parts.as_slice(), [ClipboardPart::Text { .. }]) {
            if let Some(ClipboardPart::Text { text }) = parts.pop() {
                self.emit(RdpEvent::Clipboard(text));
            }
        } else {
            self.emit(RdpEvent::RichClipboard(parts));
        }
    }
}

impl Msg {
    fn cost(&self) -> usize {
        match self {
            Self::Input(events) => events
                .len()
                .saturating_mul(std::mem::size_of::<FastPathInputEvent>()),
            Self::Clipboard(parts) => cost(parts),
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn writer_reports_a_broken_socket_without_another_send() {
        let (socket, peer) = tokio::io::duplex(1);
        drop(peer);
        let (out, outgoing) = halo_bounded_queue::channel(Outbound::cost);
        let writer = tokio::spawn(write_frames(
            ironrdp_tokio::TokioFramed::new(socket),
            outgoing,
            out.cancellation(),
        ));
        assert!(out.send(Outbound::Frame(vec![1])).is_ok());
        let result = tokio::time::timeout(Duration::from_secs(1), writer)
            .await
            .expect("writer stayed idle")
            .unwrap();
        assert_eq!(result, Err(RdpError::Lost));
    }

    #[tokio::test]
    async fn failed_start_releases_audio_waiter() {
        let queue = Arc::new(AudioQueue::default());
        let guard = CloseAudio(Some(queue.clone()));
        let waiter = tokio::spawn(async move { queue.next().await });
        tokio::task::yield_now().await;
        // A failed thread spawn drops the closure without running it.
        drop(move || drop(guard));
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), waiter)
                .await
                .unwrap()
                .unwrap(),
            None
        );
    }

    #[test]
    fn rail_overflow_is_terminal_even_without_clipboard() {
        let (tx, mut rx) = halo_bounded_queue::channel(crate::rail::cost);
        assert!(!channel_failed(None, Some(&rx)));
        for _ in 0..halo_bounded_queue::MAX_ITEMS {
            tx.send(RailEvent::SystemParam { param: 1 }).unwrap();
        }
        assert!(tx.send(RailEvent::SystemParam { param: 2 }).is_err());
        assert!(rx.try_recv().is_err());
        assert!(channel_failed(None, Some(&rx)));
    }

    #[tokio::test]
    async fn stalled_upload_coalesces_moves_on_each_side_of_a_click() {
        let (tx, mut rx) = halo_bounded_queue::channel(Outbound::cost);
        assert!(tx
            .send(Outbound::Frame(vec![0; crate::clipboard::MAX_TRANSFER]))
            .is_ok());
        let upload = rx.recv().await.unwrap().into_bytes();
        // Hold the upload as a stalled socket writer would, without draining.
        let mut pending = PendingInput::default();
        let mut expected = Vec::new();
        for _ in 0..2 {
            for position in 0..1200u32 {
                pending.enqueue(&tx, vec![0; 4], true);
                pending.enqueue(&tx, position.to_le_bytes().to_vec(), true);
                pending.enqueue(&tx, vec![2; 8], false); // wheel
                expected.extend(position.to_le_bytes());
                expected.extend([2; 8]);
            }
            pending.enqueue(&tx, vec![1], false); // click
            expected.push(1);
        }
        assert_eq!(upload.len(), crate::clipboard::MAX_TRANSFER);
        let mut actual = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            actual.extend(frame.into_bytes());
        }
        assert_eq!(actual, expected);
        assert!(!tx.is_failed());
    }

    #[tokio::test]
    async fn dropping_reader_cancels_a_stalled_socket_writer() {
        use tokio::io::AsyncWriteExt;
        let (mut socket, _peer) = tokio::io::duplex(1);
        let owner = Arc::new(());
        let retained = owner.clone();
        let writer = tokio::spawn(async move {
            let _retained = retained;
            socket.write_all(&[0; 1024]).await.unwrap();
        });
        tokio::task::yield_now().await;
        assert!(!writer.is_finished());
        let idle = tokio::spawn(std::future::pending::<()>());
        let (_events, event_rx) = halo_bounded_queue::channel(|_: &RdpEvent| 0);
        let reader = RdpReader {
            events: event_rx,
            cookie: Arc::new(std::sync::Mutex::new(None)),
            reader: idle.abort_handle(),
            writer: writer.abort_handle(),
        };
        drop(reader);
        assert!(writer.await.unwrap_err().is_cancelled());
        assert_eq!(Arc::strong_count(&owner), 1);
        assert!(idle.await.unwrap_err().is_cancelled());
    }

    #[test]
    fn windows_endings_have_messages() {
        let reason = |c| {
            GracefulDisconnectReason::Other(ErrorInfo::ProtocolIndependentCode(c).description())
        };
        assert_eq!(
            ending(&reason(ProtocolIndependentCode::LogoffByUser)).as_deref(),
            Some("You signed out of Windows.")
        );
        assert_eq!(
            ending(&reason(
                ProtocolIndependentCode::DisconnectedByOtherconnection
            ))
            .as_deref(),
            Some("Someone else signed in to this computer.")
        );
        assert_eq!(ending(&reason(ProtocolIndependentCode::OutOfMemory)), None);
        assert_eq!(ending(&GracefulDisconnectReason::ServerInitiated), None);
    }

    #[test]
    fn the_default_arrow_is_well_formed() {
        let (w, h, rgba) = default_arrow();
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        assert_eq!(&rgba[..4], &[0, 0, 0, 255], "the tip is at the hotspot");
    }

    #[test]
    fn big_or_malformed_cursors_are_ignored() {
        let p = |w: u16, h: u16, len: usize| DecodedPointer {
            width: w,
            height: h,
            hotspot_x: 50,
            hotspot_y: 1,
            bitmap_data: vec![0; len],
        };
        assert!(cursor_event(&p(MAX_CURSOR + 1, 1, (MAX_CURSOR as usize + 1) * 4)).is_none());
        assert!(cursor_event(&p(2, 2, 3)).is_none());
        let Some(RdpEvent::Cursor { hotspot_x, .. }) = cursor_event(&p(4, 4, 64)) else {
            panic!("expected a cursor");
        };
        assert_eq!(hotspot_x, 3, "hotspots are clamped inside the shape");
    }

    #[test]
    fn inclusive_rectangles_become_rects() {
        let r = InclusiveRectangle {
            left: 10,
            top: 20,
            right: 19,
            bottom: 20,
        };
        assert_eq!(rect_of(&r), Rect::new(10, 20, 10, 1));
    }
}
