//! kvmd's two WebSockets: `/api/ws` for input and the video source's state,
//! and `/api/media/ws` for H.264. Each is split so one task can send while
//! another reads.

use std::io;
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use tokio::time::{timeout, timeout_at, Instant};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Bytes, Error as WsError, Message};
use tokio_tungstenite::{client_async_with_config, WebSocketStream};

use crate::api::{cookie_header, Kvm};
use crate::control::{self, ControlIn};
use crate::media::{self, MediaIn, MediaInfo};
use crate::tls::TlsStream;
use crate::{AuthToken, PiKvmError};

/// Largest WebSocket message or frame accepted. A 4K key frame is well under it.
pub const MAX_MESSAGE: usize = 16 * 1024 * 1024;

/// How long a close may take before the socket is dropped instead.
const CLOSE_LIMIT: Duration = Duration::from_secs(2);

/// The WebSocket limits for both sockets.
pub fn config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE))
}

pub(crate) type Ws = WebSocketStream<TlsStream>;

/// A WebSocket error as ours; an orderly end is `Closed`.
pub(crate) fn to_error(e: WsError) -> PiKvmError {
    match e {
        WsError::ConnectionClosed | WsError::AlreadyClosed => PiKvmError::Closed,
        // kvmd drops the socket without a close frame when it restarts.
        WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake) => PiKvmError::Closed,
        // The connection vanished mid-stream: a reset, or EOF without TLS's close_notify.
        WsError::Io(e)
            if matches!(
                e.kind(),
                io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe
            ) =>
        {
            PiKvmError::Closed
        }
        WsError::Io(e) => e.into(),
        _ => PiKvmError::Protocol("the WebSocket failed".into()),
    }
}

/// A failed upgrade: kvmd's HTTP answer if it gave one, else the connection.
fn upgrade_error(e: WsError, endpoint: &'static str) -> PiKvmError {
    match e {
        WsError::Http(reply) => match reply.status().as_u16() {
            401 | 403 => PiKvmError::BadCredentials,
            status => PiKvmError::Http { endpoint, status },
        },
        WsError::Io(e) => e.into(),
        WsError::ConnectionClosed | WsError::AlreadyClosed => PiKvmError::Closed,
        _ => PiKvmError::Protocol(format!("{endpoint}: the upgrade failed")),
    }
}

/// A new TLS connection (it must present the accepted certificate) upgraded
/// to a WebSocket at `path`, signed in with `token`. The token goes in a
/// header, never the URL, so the URL is safe to show.
pub(crate) async fn upgrade(
    kvm: &Kvm,
    token: &AuthToken,
    path: &'static str,
    deadline: Instant,
) -> Result<Ws, PiKvmError> {
    let tls = timeout_at(deadline, kvm.connect())
        .await
        .map_err(|_| PiKvmError::Timeout)??;
    let uri = format!("wss://{}:{}{path}", kvm.bracketed_host(), kvm.port());
    let mut request = uri
        .into_client_request()
        .map_err(|_| PiKvmError::Protocol("bad KVM address".into()))?;
    request
        .headers_mut()
        .insert("cookie", cookie_header(token)?);
    let (ws, _) = timeout_at(
        deadline,
        client_async_with_config(request, tls, Some(config())),
    )
    .await
    .map_err(|_| PiKvmError::Timeout)?
    .map_err(|e| upgrade_error(e, path))?;
    Ok(ws)
}

/// Sends a close frame, waiting briefly for it to go out.
async fn close_sink(sink: &mut SplitSink<Ws, Message>) {
    let _ = timeout(CLOSE_LIMIT, sink.close()).await;
}

/// The sending half of the control socket.
pub struct ControlSender {
    sink: SplitSink<Ws, Message>,
}

impl ControlSender {
    /// Sends one binary frame built with [`control`] and
    /// flushes it.
    pub async fn send(&mut self, frame: Vec<u8>) -> Result<(), PiKvmError> {
        self.sink
            .send(Message::Binary(Bytes::from(frame)))
            .await
            .map_err(to_error)
    }

    /// Closes the socket; errors don't matter any more.
    pub async fn close(&mut self) {
        close_sink(&mut self.sink).await;
    }
}

/// The receiving half of the control socket.
pub struct ControlReceiver {
    stream: SplitStream<Ws>,
}

impl ControlReceiver {
    /// The next message that means something: the pong or a `streamer` event.
    /// Other messages are skipped. `Closed` when the socket ends. Cancel-safe.
    pub async fn next(&mut self) -> Result<ControlIn, PiKvmError> {
        loop {
            let message = self
                .stream
                .next()
                .await
                .ok_or(PiKvmError::Closed)?
                .map_err(to_error)?;
            let event = match message {
                Message::Text(text) => control::parse_text(text.as_str()),
                Message::Binary(data) => control::parse_binary(&data),
                Message::Close(_) => return Err(PiKvmError::Closed),
                // Pings are answered by tungstenite as it reads.
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
            };
            if event != ControlIn::Other {
                return Ok(event);
            }
        }
    }
}

/// Opens `/api/ws?stream=1`. `BadCredentials` when the token is refused.
///
/// `stream=1` matters: kvmd runs the streamer only while a control socket
/// that asked for it is open, so keep this one open for as long as the media
/// socket should carry video. With `stream=0` the media socket gets no
/// frames unless something else, such as the KVM's web page, is watching.
pub async fn open_control(
    kvm: &Kvm,
    token: &AuthToken,
) -> Result<(ControlSender, ControlReceiver), PiKvmError> {
    let deadline = Instant::now() + kvm.timeout();
    let ws = upgrade(kvm, token, "/api/ws?stream=1", deadline).await?;
    let (sink, stream) = ws.split();
    Ok((ControlSender { sink }, ControlReceiver { stream }))
}

/// One H.264 access unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFrame {
    pub key: bool,
    /// Annex-B bytes.
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaEvent {
    Video(VideoFrame),
    Pong,
}

/// The sending half of the media socket.
pub struct MediaSender {
    sink: SplitSink<Ws, Message>,
}

impl MediaSender {
    /// Keep-alive; the answer arrives as [`MediaEvent::Pong`].
    pub async fn ping(&mut self) -> Result<(), PiKvmError> {
        self.send(&media::PING).await
    }

    /// Asks for a key frame, after a decoder error or a lost frame.
    pub async fn request_keyframe(&mut self) -> Result<(), PiKvmError> {
        self.send(&media::KEYFRAME).await
    }

    async fn send(&mut self, data: &'static [u8]) -> Result<(), PiKvmError> {
        self.sink
            .send(Message::Binary(Bytes::from_static(data)))
            .await
            .map_err(to_error)
    }

    /// Closes the socket; errors don't matter any more.
    pub async fn close(&mut self) {
        close_sink(&mut self.sink).await;
    }
}

/// The receiving half of the media socket.
pub struct MediaReceiver {
    stream: SplitStream<Ws>,
}

impl MediaReceiver {
    /// The next video frame or pong. Text and unknown messages are skipped.
    /// `Closed` when the socket ends. Cancel-safe.
    pub async fn next(&mut self) -> Result<MediaEvent, PiKvmError> {
        loop {
            let message = self
                .stream
                .next()
                .await
                .ok_or(PiKvmError::Closed)?
                .map_err(to_error)?;
            match message {
                Message::Binary(data) => match media::parse_binary(&data) {
                    MediaIn::Video { key, data } => {
                        return Ok(MediaEvent::Video(VideoFrame {
                            key,
                            data: data.to_vec(),
                        }))
                    }
                    MediaIn::Pong => return Ok(MediaEvent::Pong),
                    MediaIn::Other => {}
                },
                Message::Close(_) => return Err(PiKvmError::Closed),
                Message::Text(_) | Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
            }
        }
    }
}

/// Opens `/api/media/ws`, reads the KVM's offer and asks for H.264 and a key
/// frame. A KVM that offers no H.264 is `NoH264` and the socket is closed.
/// The upgrade and the offer must arrive within the [`Kvm`]'s timeout.
pub async fn open_media(
    kvm: &Kvm,
    token: &AuthToken,
) -> Result<(MediaInfo, MediaSender, MediaReceiver), PiKvmError> {
    let deadline = Instant::now() + kvm.timeout();
    let mut ws = upgrade(kvm, token, "/api/media/ws", deadline).await?;
    let info = timeout_at(deadline, async {
        loop {
            match ws
                .next()
                .await
                .ok_or(PiKvmError::Closed)?
                .map_err(to_error)?
            {
                Message::Text(text) => return media::parse_media_info(text.as_str()),
                Message::Close(_) => return Err(PiKvmError::Closed),
                _ => {}
            }
        }
    })
    .await
    .map_err(|_| PiKvmError::Timeout)??;
    if !info.h264 {
        let _ = timeout(CLOSE_LIMIT, ws.close(None)).await;
        return Err(PiKvmError::NoH264);
    }
    let (mut sink, stream) = ws.split();
    sink.send(Message::Text(media::START_H264.into()))
        .await
        .map_err(to_error)?;
    sink.send(Message::Binary(Bytes::from_static(&media::KEYFRAME)))
        .await
        .map_err(to_error)?;
    Ok((info, MediaSender { sink }, MediaReceiver { stream }))
}
