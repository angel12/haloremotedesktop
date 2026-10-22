//! Keeps reading the socket while the SSH session is stuck writing to it.
//!
//! russh's session loop writes its whole output buffer before it reads the
//! socket again. If the server does the same (stock russh servers do), a big
//! enough write in each direction fills the buffers between them and both
//! wait for the other to read, forever: SSH windows allow far more data in
//! flight than the network buffers hold. Reading ahead here means the
//! server's writes always finish, so it goes back to reading ours.

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{ready, Context, Poll};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf, WriteHalf};
use tokio::sync::{mpsc, Semaphore};
use tokio::task::AbortHandle;

/// Most bytes read ahead and not yet taken by the session. Flow control keeps
/// an honest server far below this: it may only send what our windows
/// (2 MiB per channel) allow before the session takes it and grants more.
pub(crate) const READ_AHEAD_LIMIT: usize = 16 << 20;

const READ_SIZE: usize = 64 * 1024;

pub(crate) struct ReadAhead<S> {
    chunks: mpsc::UnboundedReceiver<io::Result<Vec<u8>>>,
    chunk: Vec<u8>,
    pos: usize,
    room: Arc<Semaphore>,
    write: WriteHalf<S>,
    reader: AbortHandle,
}

impl<S> ReadAhead<S>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    /// Starts reading `stream` on its own task. Call within a Tokio runtime.
    pub(crate) fn new(stream: S) -> Self {
        let (mut read, write) = tokio::io::split(stream);
        let (tx, chunks) = mpsc::unbounded_channel();
        let room = Arc::new(Semaphore::new(READ_AHEAD_LIMIT));
        let reader_room = room.clone();
        let reader = tokio::spawn(async move {
            loop {
                let Ok(permits) = reader_room.acquire_many(READ_SIZE as u32).await else {
                    return;
                };
                let mut buf = vec![0; READ_SIZE];
                let result = match read.read(&mut buf).await {
                    Ok(0) => return,
                    Ok(n) => {
                        // Keep the permits for the bytes held; the rest go back.
                        permits.forget();
                        reader_room.add_permits(READ_SIZE - n);
                        buf.truncate(n);
                        Ok(buf)
                    }
                    Err(e) => Err(e),
                };
                let failed = result.is_err();
                if tx.send(result).is_err() || failed {
                    return;
                }
            }
        })
        .abort_handle();
        Self {
            chunks,
            chunk: Vec::new(),
            pos: 0,
            room,
            write,
            reader,
        }
    }
}

impl<S> Drop for ReadAhead<S> {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl<S: AsyncRead> AsyncRead for ReadAhead<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            if this.pos < this.chunk.len() {
                let n = buf.remaining().min(this.chunk.len() - this.pos);
                buf.put_slice(&this.chunk[this.pos..this.pos + n]);
                this.pos += n;
                this.room.add_permits(n);
                return Poll::Ready(Ok(()));
            }
            match ready!(this.chunks.poll_recv(cx)) {
                Some(Ok(chunk)) => (this.chunk, this.pos) = (chunk, 0),
                Some(Err(e)) => return Poll::Ready(Err(e)),
                // End of stream: return with nothing read.
                None => return Poll::Ready(Ok(())),
            }
        }
    }
}

impl<S: AsyncWrite> AsyncWrite for ReadAhead<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().write).poll_write(cx, data)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().write).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().write).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::AsyncWriteExt;

    use super::*;

    #[test]
    fn the_limit_is_well_above_the_ssh_window() {
        let window = russh::client::Config::default().window_size as usize;
        assert!(READ_AHEAD_LIMIT >= 4 * window);
    }

    /// Each end writes everything before reading, through 1 KiB of buffering.
    #[tokio::test]
    async fn reading_continues_while_a_write_is_blocked() {
        const SIZE: usize = 256 * 1024;
        let (ours, mut theirs) = tokio::io::duplex(1024);
        let mut ours = ReadAhead::new(ours);
        let peer = tokio::spawn(async move {
            theirs.write_all(&vec![1u8; SIZE]).await.unwrap();
            let mut got = vec![0u8; SIZE];
            theirs.read_exact(&mut got).await.unwrap();
            got
        });
        let both = tokio::time::timeout(Duration::from_secs(5), async {
            ours.write_all(&vec![2u8; SIZE]).await.unwrap();
            let mut got = vec![0u8; SIZE];
            ours.read_exact(&mut got).await.unwrap();
            (got, peer.await.unwrap())
        })
        .await
        .expect("both ends finish");
        assert_eq!(both.0, vec![1u8; SIZE]);
        assert_eq!(both.1, vec![2u8; SIZE]);
    }

    #[tokio::test]
    async fn the_end_of_the_stream_passes_through() {
        let (ours, mut theirs) = tokio::io::duplex(1024);
        let mut ours = ReadAhead::new(ours);
        theirs.write_all(b"bye").await.unwrap();
        drop(theirs);
        let mut got = Vec::new();
        ours.read_to_end(&mut got).await.unwrap();
        assert_eq!(got, b"bye");
    }
}
