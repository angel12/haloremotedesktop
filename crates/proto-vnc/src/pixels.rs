//! Each connection's pixel thread: it inflates ZRLE and writes into the
//! framebuffer, and allocates the new buffer when the desktop resizes, so this
//! CPU-heavy work never runs on the async runtime every session shares.

use std::sync::Arc;
use std::thread;

use halo_framebuffer::{Framebuffer, Rect};
use tokio::sync::{mpsc, oneshot};

use crate::decode::ZrleDecoder;
use crate::VncError;

/// Work for the pixel thread, in wire order. The reader has already checked
/// every rectangle against the desktop size that applies to it.
pub(crate) enum Work {
    Resize {
        width: u32,
        height: u32,
    },
    Raw {
        rect: Rect,
        pixels: Vec<u8>,
    },
    Copy {
        src_x: u32,
        src_y: u32,
        rect: Rect,
    },
    Zrle {
        rect: Rect,
        body: Vec<u8>,
    },
    /// Answers once everything sent before it is in the framebuffer, or with
    /// the first error since the last flush.
    Flush(oneshot::Sender<Result<(), VncError>>),
}

/// How much work may wait for the thread. Each piece is at most `MAX_BODY`
/// bytes, so a fast server can't make the queue grow without bound.
pub(crate) const QUEUE: usize = 4;

/// Starts the pixel thread for one connection. It ends when the sender is
/// dropped (the connection closed).
pub(crate) fn spawn(fb: Arc<Framebuffer>) -> mpsc::Sender<Work> {
    let (tx, mut rx) = mpsc::channel(QUEUE);
    // If the thread can't start, `rx` is dropped with the closure and the
    // reader's next send fails, which ends the connection.
    let _ = thread::Builder::new()
        .name("halo-vnc-pixels".into())
        .spawn(move || {
            let mut pixels = Pixels {
                fb,
                zrle: ZrleDecoder::default(),
                failed: None,
            };
            while let Some(work) = rx.blocking_recv() {
                pixels.apply(work);
            }
        });
    tx
}

/// The error when the pixel thread has gone (it couldn't start, or panicked).
pub(crate) fn stopped() -> VncError {
    VncError::Protocol("the pixel thread stopped".into())
}

struct Pixels {
    fb: Arc<Framebuffer>,
    /// One zlib stream for the whole connection.
    zrle: ZrleDecoder,
    /// After an error, work is skipped until the next flush reports it.
    failed: Option<VncError>,
}

impl Pixels {
    fn apply(&mut self, work: Work) {
        match work {
            Work::Flush(reply) => {
                let _ = reply.send(self.failed.take().map_or(Ok(()), Err));
            }
            _ if self.failed.is_some() => {}
            Work::Resize { width, height } => self.fb.resize(width, height),
            Work::Raw { rect, pixels } => self.fb.write(|p| p.put_bgrx(rect, &pixels)),
            Work::Copy { src_x, src_y, rect } => self.fb.write(|p| p.copy_rect(src_x, src_y, rect)),
            Work::Zrle { rect, body } => {
                match self.zrle.decode(rect.w as usize, rect.h as usize, &body) {
                    Ok(px) => self.fb.write(|p| p.put_bgrx(rect, &px)),
                    Err(e) => self.failed = Some(e.into()),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::ZrleEncoder;

    fn flush(tx: &mpsc::Sender<Work>) -> Result<(), VncError> {
        let (reply, rx) = oneshot::channel();
        tx.blocking_send(Work::Flush(reply)).unwrap();
        rx.blocking_recv().unwrap()
    }

    #[test]
    fn work_is_applied_in_order_off_the_caller_thread() {
        let fb = Arc::new(Framebuffer::new(1, 1));
        let tx = spawn(fb.clone());
        tx.blocking_send(Work::Resize {
            width: 4,
            height: 2,
        })
        .unwrap();
        tx.blocking_send(Work::Raw {
            rect: Rect::new(0, 0, 1, 1),
            pixels: vec![1, 2, 3, 0],
        })
        .unwrap();
        tx.blocking_send(Work::Copy {
            src_x: 0,
            src_y: 0,
            rect: Rect::new(3, 1, 1, 1),
        })
        .unwrap();
        // `encode` returns the body with its length field; the reader strips it.
        let body = ZrleEncoder::default().encode(1, 1, &[7, 8, 9, 0])[4..].to_vec();
        tx.blocking_send(Work::Zrle {
            rect: Rect::new(1, 0, 1, 1),
            body,
        })
        .unwrap();
        assert_eq!(flush(&tx), Ok(()));
        assert_eq!(fb.size(), (4, 2));
        fb.write(|p| {
            assert_eq!(p.pixel(0, 0)[..3], [1, 2, 3]);
            assert_eq!(p.pixel(3, 1)[..3], [1, 2, 3]);
            assert_eq!(p.pixel(1, 0)[..3], [7, 8, 9]);
        });
    }

    #[test]
    fn a_decoding_error_is_reported_at_the_next_flush() {
        let fb = Arc::new(Framebuffer::new(2, 2));
        let tx = spawn(fb.clone());
        tx.blocking_send(Work::Zrle {
            rect: Rect::new(0, 0, 2, 2),
            body: vec![0xFF; 16],
        })
        .unwrap();
        tx.blocking_send(Work::Raw {
            rect: Rect::new(0, 0, 1, 1),
            pixels: vec![1, 2, 3, 0],
        })
        .unwrap();
        assert!(flush(&tx).is_err());
        assert_eq!(
            fb.write(|p| p.pixel(0, 0))[..3],
            [0, 0, 0],
            "skipped after the error"
        );
        assert_eq!(flush(&tx), Ok(()), "reported once");
    }

    #[test]
    fn the_thread_ends_with_the_connection() {
        let fb = Arc::new(Framebuffer::new(1, 1));
        let tx = spawn(fb.clone());
        assert_eq!(flush(&tx), Ok(()));
        drop(tx);
        // The thread held the only other reference to the framebuffer.
        for _ in 0..500 {
            if Arc::strong_count(&fb) == 1 {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the pixel thread didn't end");
    }
}
