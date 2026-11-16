//! Each connection's pixel thread: it inflates ZRLE, decodes Apple's Adaptive
//! tiles and writes into the framebuffer, and allocates the new buffer when the desktop resizes, so this
//! CPU-heavy work never runs on the async runtime every session shares.
//!
//! Queued pixel data is bounded by bytes: the reader takes permits from a
//! shared budget before it allocates a rectangle's buffer, and the pixel thread
//! returns them once the piece is drawn. So the memory held for a connection is
//! at most `QUEUE_BYTES`, including decode scratch and output. Oversized
//! work is rejected before allocating, however fast the server sends.

use std::sync::Arc;
use std::thread;

use halo_framebuffer::{Framebuffer, Rect};
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit, Semaphore};

use crate::adaptive;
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
        /// Held until the piece is drawn.
        _permit: OwnedSemaphorePermit,
    },
    Copy {
        src_x: u32,
        src_y: u32,
        rect: Rect,
    },
    Zrle {
        rect: Rect,
        body: Vec<u8>,
        /// Held until the piece is drawn.
        _permit: OwnedSemaphorePermit,
    },
    /// Apple's Adaptive tiles (encoding 1011): one rectangle's body.
    #[allow(dead_code)] // The reader sends it from the next task on.
    Adaptive {
        rect: Rect,
        body: Vec<u8>,
        /// Held until the piece is drawn.
        _permit: OwnedSemaphorePermit,
    },
    /// Answers once everything sent before it is in the framebuffer, or with
    /// the first error since the last flush.
    Flush(oneshot::Sender<Result<(), VncError>>),
}

/// How many pieces may wait for the thread (the byte budget below bounds their
/// size; this bounds their number, including the small ones that cost nothing).
pub(crate) const QUEUE: usize = 4;

/// Strict queued + in-flight scratch ceiling, separate from framebuffer epochs.
/// 6K fits compressed input (~78 MiB), worst-case inflation (~80 MiB), and
/// BGRX output (~78 MiB). One sequential decoder retains the charge until draw.
/// Together with 288 MiB of epochs this bounds CPU pixel storage at 608 MiB;
/// GPU, allocator, and library overhead are additional. An Adaptive session
/// also keeps the decoder's copy of the desktop, at most about 140 MiB at
/// `MAX_FRAME_BYTES`.
pub(crate) const QUEUE_BYTES: usize = 320 * 1024 * 1024;

/// Takes the budget for a piece of `len` bytes. Call it before allocating the
/// piece's buffer.
pub(crate) async fn acquire(
    budget: &Arc<Semaphore>,
    len: usize,
) -> Result<OwnedSemaphorePermit, VncError> {
    if len > QUEUE_BYTES {
        return Err(VncError::Protocol("pixel working set too large".into()));
    }
    budget
        .clone()
        .acquire_many_owned(len as u32)
        .await
        .map_err(|_| stopped())
}

/// Starts the pixel thread for one connection. It ends when the sender is
/// dropped (the connection closed). Returns the queue and its byte budget.
pub(crate) fn spawn(fb: Arc<Framebuffer>) -> (mpsc::Sender<Work>, Arc<Semaphore>) {
    let (tx, mut rx) = mpsc::channel(QUEUE);
    // If the thread can't start, `rx` is dropped with the closure and the
    // reader's next send fails, which ends the connection.
    let _ = thread::Builder::new()
        .name("halo-vnc-pixels".into())
        .spawn(move || {
            let mut pixels = Pixels {
                fb,
                zrle: ZrleDecoder::default(),
                adaptive: None,
                failed: None,
            };
            while let Some(work) = rx.blocking_recv() {
                pixels.apply(work);
            }
        });
    (tx, Arc::new(Semaphore::new(QUEUE_BYTES)))
}

/// The error when the pixel thread has gone (it couldn't start, or panicked).
pub(crate) fn stopped() -> VncError {
    VncError::Protocol("the pixel thread stopped".into())
}

struct Pixels {
    fb: Arc<Framebuffer>,
    /// One zlib stream for the whole connection.
    zrle: ZrleDecoder,
    /// Apple's Adaptive decoder, made at the first Adaptive rectangle. It
    /// keeps its own copy of the desktop for later rectangles to build on.
    adaptive: Option<Box<adaptive::Decoder>>,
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
            Work::Resize { width, height } => {
                if !self.fb.try_resize(width, height) {
                    self.failed = Some(VncError::Protocol(
                        "framebuffer storage budget exhausted".into(),
                    ));
                } else if let Some(d) = self.adaptive.as_mut() {
                    d.resize(width as usize, height as usize);
                }
            }
            // The permit is dropped with the piece, returning its budget.
            Work::Raw { rect, pixels, .. } => self.fb.write(|p| p.put_bgrx(rect, &pixels)),
            Work::Copy { src_x, src_y, rect } => self.fb.write(|p| p.copy_rect(src_x, src_y, rect)),
            Work::Zrle { rect, body, .. } => {
                match self.zrle.decode(rect.w as usize, rect.h as usize, &body) {
                    Ok(px) => self.fb.write(|p| p.put_bgrx(rect, &px)),
                    Err(e) => self.failed = Some(e.into()),
                }
            }
            Work::Adaptive { rect, body, .. } => {
                let (w, h) = self.fb.size();
                let decoder = self
                    .adaptive
                    .get_or_insert_with(|| adaptive::new_decoder(w, h));
                match adaptive::draw(decoder, rect, &body) {
                    Ok(Some(px)) => self.fb.write(|p| p.put_bgrx(rect, &px)),
                    Ok(None) => {}
                    Err(e) => {
                        self.failed =
                            Some(VncError::Protocol(format!("Apple's Adaptive picture: {e}")))
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::ZrleEncoder;

    fn permit(budget: &Arc<Semaphore>, len: usize) -> OwnedSemaphorePermit {
        budget.clone().try_acquire_many_owned(len as u32).unwrap()
    }

    fn flush(tx: &mpsc::Sender<Work>) -> Result<(), VncError> {
        let (reply, rx) = oneshot::channel();
        tx.blocking_send(Work::Flush(reply)).unwrap();
        rx.blocking_recv().unwrap()
    }

    /// The quantisation tables, all ones (zdesk's `tables()` fixture).
    fn adaptive_tables() -> Vec<u8> {
        let mut body = vec![2];
        body.extend([1; 128]);
        body
    }

    /// A full update coding one white 8×8 tile: header (kind 0, precisions 3
    /// and 5, data at byte 8), the command stream `0 000 0` then the mark 0x6d,
    /// and the data stream's mark alone. zdesk's `full(&mut one(0), ...)`.
    const WHITE_TILE: [u8; 9] = [0, 3, 5, 0, 0, 8, 0x03, 0x68, 0x6d];

    #[test]
    fn adaptive_tiles_are_drawn_into_the_framebuffer() {
        let fb = Arc::new(Framebuffer::new(16, 8));
        let (tx, budget) = spawn(fb.clone());
        let before = fb.write(|p| p.pixel(8, 0));
        for (rect, body) in [
            (Rect::new(0, 0, 0, 0), adaptive_tables()),
            (Rect::new(0, 0, 8, 8), WHITE_TILE.to_vec()),
        ] {
            let _permit = permit(&budget, body.len());
            tx.blocking_send(Work::Adaptive {
                rect,
                body,
                _permit,
            })
            .unwrap();
        }
        assert_eq!(flush(&tx), Ok(()));
        assert_eq!(fb.write(|p| p.pixel(0, 0)), [255, 255, 255, 255]);
        assert_eq!(fb.write(|p| p.pixel(7, 7)), [255, 255, 255, 255]);
        // Outside the rectangle, nothing changed.
        assert_eq!(fb.write(|p| p.pixel(8, 0)), before);
    }

    #[test]
    fn an_adaptive_rectangle_that_does_not_decode_is_reported() {
        let fb = Arc::new(Framebuffer::new(16, 8));
        let (tx, budget) = spawn(fb.clone());
        // Tables first, then a full update whose data stream starts past its end.
        for (rect, body) in [
            (Rect::new(0, 0, 0, 0), adaptive_tables()),
            (Rect::new(0, 0, 8, 8), vec![0, 3, 5, 0, 0, 200]),
        ] {
            let _permit = permit(&budget, body.len());
            tx.blocking_send(Work::Adaptive {
                rect,
                body,
                _permit,
            })
            .unwrap();
        }
        assert!(matches!(flush(&tx), Err(VncError::Protocol(_))));
    }

    #[test]
    fn work_is_applied_in_order_off_the_caller_thread() {
        let fb = Arc::new(Framebuffer::new(1, 1));
        let (tx, budget) = spawn(fb.clone());
        tx.blocking_send(Work::Resize {
            width: 4,
            height: 2,
        })
        .unwrap();
        tx.blocking_send(Work::Raw {
            rect: Rect::new(0, 0, 1, 1),
            pixels: vec![1, 2, 3, 0],
            _permit: permit(&budget, 4),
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
            _permit: permit(&budget, 16),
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
        let (tx, budget) = spawn(fb.clone());
        tx.blocking_send(Work::Zrle {
            rect: Rect::new(0, 0, 2, 2),
            body: vec![0xFF; 16],
            _permit: permit(&budget, 16),
        })
        .unwrap();
        tx.blocking_send(Work::Raw {
            rect: Rect::new(0, 0, 1, 1),
            pixels: vec![1, 2, 3, 0],
            _permit: permit(&budget, 4),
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
        let (tx, _) = spawn(fb.clone());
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

    #[tokio::test]
    async fn oversized_work_is_rejected_without_waiting_or_allocating() {
        let budget = Arc::new(Semaphore::new(QUEUE_BYTES));
        assert!(acquire(&budget, QUEUE_BYTES + 1).await.is_err());
        assert!(acquire(&budget, usize::MAX).await.is_err());
        assert_eq!(budget.available_permits(), QUEUE_BYTES);
    }

    #[test]
    fn permits_return_once_the_work_is_applied() {
        let fb = Arc::new(Framebuffer::new(2, 2));
        let (tx, budget) = spawn(fb);
        tx.blocking_send(Work::Raw {
            rect: Rect::new(0, 0, 1, 1),
            pixels: vec![1, 2, 3, 0],
            _permit: permit(&budget, 4),
        })
        .unwrap();
        assert_eq!(flush(&tx), Ok(()));
        assert_eq!(budget.available_permits(), QUEUE_BYTES);
    }

    #[test]
    fn a_full_budget_blocks_until_the_held_work_is_applied() {
        let fb = Arc::new(Framebuffer::new(2, 2));
        let (tx, budget) = spawn(fb);
        // A piece equal to the budget takes all of it.
        let held = permit(&budget, QUEUE_BYTES);
        assert!(budget.clone().try_acquire_many_owned(1).is_err());
        tx.blocking_send(Work::Raw {
            rect: Rect::new(0, 0, 1, 1),
            pixels: vec![1, 2, 3, 0],
            _permit: held,
        })
        .unwrap();
        // Once the thread has applied it, the budget is whole again.
        assert_eq!(flush(&tx), Ok(()));
        assert!(budget.clone().try_acquire_many_owned(1).is_ok());
    }
}
