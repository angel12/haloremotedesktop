//! A BGRA8 framebuffer shared between a protocol decoder and the GPU: page-aligned
//! memory, merged damage, and a lock that can be released from any thread.

mod buffer;
mod framebuffer;
mod rect;

pub use buffer::{page_size, ROW_ALIGN};
pub use framebuffer::{Framebuffer, PixelsMut, Snapshot, MAX_DAMAGE};
pub use rect::Rect;
