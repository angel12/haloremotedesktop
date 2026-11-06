//! The desktop sizes and scales RDP accepts (MS-RDPEDISP 2.2.2.2.1).

pub const MIN_SIDE: u32 = 200;
pub const MAX_SIDE: u32 = 8192;
pub const MIN_SCALE: u32 = 100;
pub const MAX_SCALE: u32 = 500;

/// Whether a desktop the server chose is too big to hold (spec §6: at most
/// 8192 pixels per side, Display Control's own limit).
pub fn too_big(width: u16, height: u16) -> bool {
    u32::from(width) > MAX_SIDE
        || u32::from(height) > MAX_SIDE
        || !halo_framebuffer::desktop_fits(u32::from(width), u32::from(height))
}

/// A desktop size in pixels and Windows' scale in percent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayRequest {
    pub width: u32,
    pub height: u32,
    pub scale_percent: u32,
}

impl DisplayRequest {
    /// Clamps to what Display Control accepts: each side 200–8192, the width
    /// even (rounded down), and the scale 100–500%.
    pub fn fit(width: u32, height: u32, scale_percent: u32) -> Self {
        let width = width.clamp(MIN_SIDE, MAX_SIDE) & !1;
        Self {
            width,
            height: height.clamp(MIN_SIDE, MAX_SIDE).min(
                (halo_framebuffer::MAX_FRAME_BYTES
                    / (width as usize * 4).next_multiple_of(halo_framebuffer::ROW_ALIGN))
                    as u32,
            ),
            scale_percent: scale_percent.clamp(MIN_SCALE, MAX_SCALE),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktops_past_8192_or_empty_are_refused() {
        assert!(too_big(8192, 8192));
        for (w, h) in [(3840, 2160), (5120, 2880), (6016, 3384), (7680, 2160)] {
            assert!(!too_big(w, h));
            let request = DisplayRequest::fit(w.into(), h.into(), 100);
            assert_eq!((request.width, request.height), (w.into(), h.into()));
        }
        assert!(too_big(8193, 100));
        assert!(too_big(100, u16::MAX));
        assert!(too_big(0, 100));
    }

    #[test]
    fn sizes_and_scales_are_clamped() {
        assert_eq!(
            DisplayRequest::fit(1321, 2868, 300),
            DisplayRequest {
                width: 1320,
                height: 2868,
                scale_percent: 300
            }
        );
        assert_eq!(
            DisplayRequest::fit(10, 9000, 50),
            DisplayRequest {
                width: 200,
                height: 8192,
                scale_percent: 100
            }
        );
        assert_eq!(DisplayRequest::fit(9001, 300, 900).width, 8192);
        assert_eq!(DisplayRequest::fit(9001, 300, 900).scale_percent, 500);
    }
}
