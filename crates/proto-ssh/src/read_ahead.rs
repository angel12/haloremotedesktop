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
/// Going past it ends the stream with an error, which the session reports as
/// a lost connection.
pub(crate) const READ_AHEAD_LIMIT: usize = 16 << 20;

const READ_SIZE: usize = 64 * 1024;

pub(crate) struct ReadAhead<S> {
    chunks: mpsc::UnboundedReceiver<io::Result<Vec<u8>>>,
    chunk: Vec<u8>,
    pos: usize,
    /// One permit per byte of capacity held by queued chunks.
    room: Arc<Semaphore>,
    #[cfg(test)]
    limit: usize,
    write: WriteHalf<S>,
    reader: AbortHandle,
}

impl<S> ReadAhead<S>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    /// Starts reading `stream` on its own task. Call within a Tokio runtime.
    pub(crate) fn new(stream: S) -> Self {
        Self::with_limit(stream, READ_AHEAD_LIMIT)
    }

    fn with_limit(stream: S, limit: usize) -> Self {
        let (mut read, write) = tokio::io::split(stream);
        let (tx, chunks) = mpsc::unbounded_channel();
        let room = Arc::new(Semaphore::new(limit));
        let reader_room = room.clone();
        let reader = tokio::spawn(async move {
            let mut buf = vec![0; READ_SIZE];
            loop {
                let result = match read.read(&mut buf).await {
                    Ok(0) => return,
                    // Each chunk holds just what was read, and its capacity is
                    // what counts against the limit.
                    Ok(n) => {
                        let chunk = buf[..n].to_vec();
                        match reader_room.try_acquire_many(chunk.capacity() as u32) {
                            Ok(permits) => {
                                permits.forget();
                                Ok(chunk)
                            }
                            Err(_) => Err(io::Error::other(
                                "the server sent more than Halo can buffer",
                            )),
                        }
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
            #[cfg(test)]
            limit,
            write,
            reader,
        }
    }
}

#[cfg(test)]
impl<S> ReadAhead<S> {
    /// Bytes of capacity held by chunks read ahead and not yet taken.
    fn held(&self) -> usize {
        self.limit - self.room.available_permits()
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
                if this.pos == this.chunk.len() {
                    this.room.add_permits(this.chunk.capacity());
                    (this.chunk, this.pos) = (Vec::new(), 0);
                }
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

    /// Reads `ahead` until it holds `bytes` bytes, or panics after 5 s.
    async fn wait_until_held<S>(ahead: &ReadAhead<S>, bytes: usize) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while ahead.held() < bytes {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("the reader catches up");
    }

    #[tokio::test]
    async fn many_small_reads_hold_only_what_was_read() {
        const WRITES: usize = 1000;
        const SIZE: usize = 100;
        let (ours, mut theirs) = tokio::io::duplex(1024 * 1024);
        let mut ours = ReadAhead::new(ours);
        for _ in 0..WRITES {
            theirs.write_all(&[7u8; SIZE]).await.unwrap();
            // Let the reader take each write on its own.
            tokio::task::yield_now().await;
        }
        wait_until_held(&ours, WRITES * SIZE).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(ours.held(), WRITES * SIZE);
        let mut got = vec![0u8; WRITES * SIZE];
        ours.read_exact(&mut got).await.unwrap();
        assert_eq!(ours.held(), 0);
    }

    #[tokio::test]
    async fn more_than_the_limit_ends_the_stream_with_an_error() {
        const LIMIT: usize = 4096;
        let (ours, mut theirs) = tokio::io::duplex(1024);
        let mut ours = ReadAhead::with_limit(ours, LIMIT);
        let wait = Duration::from_secs(5);
        // Nothing is read from `ours` until the error is queued, so no permit
        // comes back and the cap is certain to be hit.
        tokio::time::timeout(wait, theirs.write_all(&[1u8; LIMIT]))
            .await
            .expect("the reader takes the first bytes")
            .unwrap();
        wait_until_held(&ours, LIMIT).await;
        // One byte more than fits; `theirs` stays open, so this isn't an end.
        theirs.write_all(&[2u8]).await.unwrap();
        // The reader stops only once it has queued the error.
        tokio::time::timeout(wait, async {
            while !ours.reader.is_finished() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("the reader gives up at the cap");
        let mut got = Vec::new();
        let err = tokio::time::timeout(wait, ours.read_to_end(&mut got))
            .await
            .expect("no stall")
            .expect_err("the stream ends with an error");
        assert_eq!(err.to_string(), "the server sent more than Halo can buffer");
        assert!(!got.is_empty(), "data arrives before the error");
        assert_eq!(got, vec![1u8; LIMIT]);
        drop(theirs);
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
