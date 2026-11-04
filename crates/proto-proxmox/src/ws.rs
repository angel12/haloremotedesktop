//! The console WebSocket as a plain byte stream, so the VNC client can run
//! over it unchanged.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures_util::{Sink, Stream};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Bytes, Error as WsError, Message};
use tokio_tungstenite::{client_async_with_config, WebSocketStream};
use zeroize::Zeroizing;

use crate::api::Api;
use crate::model::{GuestRef, VncProxy};
use crate::tls::TlsStream;
use crate::ProxmoxError;

/// Largest WebSocket message or frame accepted, matching `proto-vnc`'s `MAX_BODY`.
pub const MAX_MESSAGE: usize = 64 * 1024 * 1024;

/// The WebSocket limits for a console connection.
pub fn config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE))
}

/// A `WebSocketStream` read and written as bytes. Reads drain binary frames;
/// each write is sent as one binary frame. A text frame is an `InvalidData`
/// error, a close frame (or the connection ending) is EOF, and pings are
/// answered.
pub struct WsStream<S> {
    inner: WebSocketStream<S>,
    /// The rest of the binary frame being read.
    pending: Bytes,
    /// A close frame or the end of the connection was seen.
    eof: bool,
}

impl<S> WsStream<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    pub fn new(inner: WebSocketStream<S>) -> Self {
        Self {
            inner,
            pending: Bytes::new(),
            eof: false,
        }
    }
}

/// A WebSocket error as an I/O error; an orderly end is not an error.
fn to_io(e: WsError) -> Option<io::Error> {
    match e {
        WsError::ConnectionClosed | WsError::AlreadyClosed => None,
        // Proxmox drops the socket without a close frame when a guest goes away.
        WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake) => None,
        WsError::Io(e) => Some(e),
        other => Some(io::Error::new(
            io::ErrorKind::InvalidData,
            other.to_string(),
        )),
    }
}

impl<S> AsyncRead for WsStream<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        loop {
            if !this.pending.is_empty() {
                let n = this.pending.len().min(buf.remaining());
                buf.put_slice(&this.pending.split_to(n));
                return Poll::Ready(Ok(()));
            }
            if this.eof || buf.remaining() == 0 {
                return Poll::Ready(Ok(()));
            }
            match Pin::new(&mut this.inner).poll_next(cx) {
                // A queued pong is sent by tungstenite's own `read`, which flushes
                // it first and wakes both slots. Flushing here with the reader's
                // context would take over the writer's waker slot.
                // A queued pong is sent by tungstenite's own `read`, which flushes
                // it first and wakes both slots. Flushing here with the reader's
                // context would take over the writer's waker slot.
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => this.eof = true,
                Poll::Ready(Some(Err(e))) => match to_io(e) {
                    Some(e) => return Poll::Ready(Err(e)),
                    None => this.eof = true,
                },
                Poll::Ready(Some(Ok(message))) => match message {
                    Message::Binary(data) => this.pending = data,
                    Message::Text(_) => {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "unexpected text frame on the console",
                        )))
                    }
                    Message::Close(_) => this.eof = true,
                    // The pong goes out on the next `poll_next`, at the top of its read.
                    Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
                },
            }
        }
    }
}

impl<S> AsyncWrite for WsStream<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        if data.is_empty() {
            return Poll::Ready(Ok(0));
        }
        match Pin::new(&mut this.inner).poll_ready(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(e)) => return Poll::Ready(Err(to_io_write(e))),
            Poll::Ready(Ok(())) => {}
        }
        Pin::new(&mut this.inner)
            .start_send(Message::Binary(Bytes::copy_from_slice(data)))
            .map_err(to_io_write)?;
        // Push the frame out now; if the socket is busy it stays queued and the
        // next write or flush finishes it. A failure here is a broken connection.
        if let Poll::Ready(Err(e)) = Pin::new(&mut this.inner).poll_flush(cx) {
            return Poll::Ready(Err(to_io_write(e)));
        }
        Poll::Ready(Ok(data.len()))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner)
            .poll_flush(cx)
            .map_err(to_io_write)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match Pin::new(&mut self.inner).poll_close(cx) {
            Poll::Ready(Err(e)) => Poll::Ready(match to_io(e) {
                Some(e) => Err(e),
                None => Ok(()),
            }),
            other => other.map_err(to_io_write),
        }
    }
}

/// A WebSocket error while writing: a closed connection is a broken pipe.
fn to_io_write(e: WsError) -> io::Error {
    to_io(e).unwrap_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))
}

/// Opens the console of `guest` with the ticket from `Api::vncproxy`: a new
/// TLS connection (it must present the accepted certificate), upgraded to a
/// WebSocket with the `binary` subprotocol. The ticket is single-use and
/// short-lived, so call this right after `vncproxy`.
pub async fn connect_console(
    api: &Api,
    guest: &GuestRef,
    proxy: &VncProxy,
) -> Result<WsStream<TlsStream>, ProxmoxError> {
    let tls = api.connect().await?;
    // Built before any later await: the serializer isn't `Send`. It holds the ticket.
    let query = Zeroizing::new({
        let mut query = form_urlencoded::Serializer::new(String::new());
        query.append_pair("port", &proxy.port.to_string());
        query.append_pair("vncticket", proxy.ticket.as_str());
        query.finish()
    });
    let host = api.host();
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    // The ticket is in the URL, so the URL is never put in an error or a log.
    let uri = Zeroizing::new(format!(
        "wss://{host}:{}/api2/json/nodes/{}/{}/{}/vncwebsocket?{}",
        api.port(),
        form_urlencoded::byte_serialize(guest.node.as_bytes()).collect::<String>(),
        guest.kind.path_segment(),
        guest.vmid,
        query.as_str()
    ));
    let mut request = uri
        .as_str()
        .into_client_request()
        .map_err(|_| ProxmoxError::Protocol("bad console address".into()))?;
    let mut auth = HeaderValue::from_str(api.token().header_value().as_str())
        .map_err(|_| ProxmoxError::Protocol("the API token isn't valid in a header".into()))?;
    auth.set_sensitive(true);
    let headers = request.headers_mut();
    headers.insert("authorization", auth);
    headers.insert("sec-websocket-protocol", HeaderValue::from_static("binary"));
    let (ws, _) = tokio::time::timeout(
        api.timeout(),
        client_async_with_config(request, tls, Some(config())),
    )
    .await
    .map_err(|_| ProxmoxError::Timeout)?
    .map_err(upgrade_error)?;
    Ok(WsStream::new(ws))
}

/// A failed upgrade: Proxmox's HTTP answer if it gave one, else the connection.
fn upgrade_error(e: WsError) -> ProxmoxError {
    match e {
        WsError::Http(reply) => {
            let body = reply.body().as_deref().unwrap_or_default();
            ProxmoxError::from_http(reply.status().as_u16(), body)
        }
        WsError::Io(e) => e.into(),
        WsError::ConnectionClosed | WsError::AlreadyClosed => ProxmoxError::Lost,
        _ => ProxmoxError::Protocol("the console upgrade failed".into()),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures_util::{SinkExt, StreamExt};
    use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt, DuplexStream};
    use tokio::time::timeout;
    use tokio_tungstenite::{accept_async_with_config, client_async_with_config};

    use super::*;

    type Server = WebSocketStream<DuplexStream>;

    /// A client `WsStream` and the tungstenite server it talks to, over memory.
    async fn pair(buffer: usize) -> (WsStream<DuplexStream>, Server) {
        let (a, b) = duplex(buffer);
        let server = accept_async_with_config(b, Some(config()));
        let client = client_async_with_config("ws://console.test/", a, Some(config()));
        let (server, client) = tokio::join!(server, client);
        (WsStream::new(client.unwrap().0), server.unwrap())
    }

    #[tokio::test]
    async fn a_binary_frame_is_read_in_pieces() {
        let (mut ws, mut server) = pair(4096).await;
        server
            .send(Message::Binary(Bytes::from_static(b"RFB 003.008\n")))
            .await
            .unwrap();
        server
            .send(Message::Binary(Bytes::from_static(b"next")))
            .await
            .unwrap();
        let mut small = [0u8; 5];
        ws.read_exact(&mut small).await.unwrap();
        assert_eq!(&small, b"RFB 0");
        let mut rest = [0u8; 7 + 4];
        ws.read_exact(&mut rest).await.unwrap();
        assert_eq!(&rest, b"03.008\nnext");
    }

    #[tokio::test]
    async fn each_write_is_one_binary_frame() {
        let (mut ws, mut server) = pair(4096).await;
        ws.write_all(b"one").await.unwrap();
        ws.write_all(b"two!").await.unwrap();
        ws.flush().await.unwrap();
        for expected in [&b"one"[..], b"two!"] {
            match server.next().await.unwrap().unwrap() {
                Message::Binary(data) => assert_eq!(&data[..], expected),
                other => panic!("expected a binary frame, got {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn a_ping_is_answered_while_the_client_only_reads() {
        let (mut ws, mut server) = pair(4096).await;
        let server = tokio::spawn(async move {
            server
                .send(Message::Ping(Bytes::from_static(b"hi")))
                .await
                .unwrap();
            // The data below is only sent once the pong has come back.
            loop {
                if let Message::Pong(data) = server.next().await.unwrap().unwrap() {
                    assert_eq!(&data[..], b"hi");
                    break;
                }
            }
            server
                .send(Message::Binary(Bytes::from_static(b"after")))
                .await
                .unwrap();
        });
        let mut got = [0u8; 5];
        timeout(Duration::from_secs(5), ws.read_exact(&mut got))
            .await
            .expect("the pong was never sent")
            .unwrap();
        assert_eq!(&got, b"after");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_reader_does_not_steal_the_writers_wakeup() {
        // A tiny pipe the server doesn't read at first: the writer's flush is Pending.
        let (ws, mut server) = pair(1024).await;
        let (mut read, mut write) = tokio::io::split(ws);
        // The reader polls on its own schedule, so it polls after the writer's
        // last poll, as a reader task woken for another reason would.
        let reader = tokio::spawn(async move {
            let mut buf = [0u8; 16];
            loop {
                let _ = timeout(Duration::from_millis(2), read.read(&mut buf)).await;
            }
        });
        let writer = tokio::spawn(async move {
            write.write_all(&vec![7u8; 256 * 1024]).await.unwrap();
            write.flush().await.unwrap();
        });
        // Let both tasks run into the full pipe, the reader polling after the writer.
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let drain = tokio::spawn(async move {
            let mut total = 0;
            while total < 256 * 1024 {
                match server.next().await.unwrap().unwrap() {
                    Message::Binary(d) => total += d.len(),
                    other => panic!("expected a binary frame, got {other:?}"),
                }
            }
            server
        });
        timeout(Duration::from_secs(5), writer)
            .await
            .expect("the writer was never woken")
            .unwrap();
        let _server = drain.await.unwrap();
        reader.abort();
    }

    #[tokio::test]
    async fn a_close_frame_is_end_of_file() {
        let (mut ws, mut server) = pair(4096).await;
        server
            .send(Message::Binary(Bytes::from_static(b"bye")))
            .await
            .unwrap();
        server.close(None).await.unwrap();
        let mut all = Vec::new();
        ws.read_to_end(&mut all).await.unwrap();
        assert_eq!(all, b"bye");
        // Still at the end on a further read.
        assert_eq!(ws.read(&mut [0u8; 4]).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn the_connection_dropping_is_end_of_file() {
        let (mut ws, server) = pair(4096).await;
        drop(server);
        assert_eq!(ws.read(&mut [0u8; 4]).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_text_frame_is_invalid_data() {
        let (mut ws, mut server) = pair(4096).await;
        server.send(Message::Text("hello".into())).await.unwrap();
        let err = ws.read(&mut [0u8; 8]).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn a_large_write_arrives_whole_through_a_small_pipe() {
        let (mut ws, mut server) = pair(16 * 1024).await;
        let sent: Vec<u8> = (0..8 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
        let expected = sent.clone();
        let reader = tokio::spawn(async move {
            let mut got = Vec::new();
            while got.len() < expected.len() {
                match server.next().await.unwrap().unwrap() {
                    Message::Binary(data) => got.extend_from_slice(&data),
                    other => panic!("expected a binary frame, got {other:?}"),
                }
            }
            assert!(got == expected, "the data arrived changed");
        });
        ws.write_all(&sent).await.unwrap();
        ws.flush().await.unwrap();
        timeout(Duration::from_secs(20), reader)
            .await
            .expect("the large write never arrived")
            .unwrap();
    }

    #[tokio::test]
    async fn writing_after_the_peer_left_fails() {
        let (mut ws, server) = pair(4096).await;
        drop(server);
        let mut result = Ok(());
        for _ in 0..64 {
            result = ws.write_all(b"data").await;
            if result.is_err() {
                break;
            }
        }
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn shutdown_closes_the_websocket() {
        let (mut ws, mut server) = pair(4096).await;
        ws.shutdown().await.unwrap();
        assert!(matches!(
            server.next().await,
            Some(Ok(Message::Close(_))) | None
        ));
    }
}
