//! Planar YUV 4:2:0 (BT.601) to BGRA, shared by the software decoders.

/// One 4:2:0 picture's planes. The chroma planes are half the width and height,
/// rounded up.
pub struct Planes<'a> {
    pub width: usize,
    pub height: usize,
    pub y: &'a [u8],
    pub u: &'a [u8],
    pub v: &'a [u8],
    pub y_stride: usize,
    pub u_stride: usize,
    pub v_stride: usize,
    /// Full-range (JPEG) levels, 0–255; otherwise limited (video) levels, 16–235.
    pub full_range: bool,
}

impl Planes<'_> {
    /// Whether the planes hold every row and column the size and strides need.
    pub fn complete(&self) -> bool {
        let (cw, ch) = (self.width.div_ceil(2), self.height.div_ceil(2));
        let fits = |plane: &[u8], stride: usize, w: usize, h: usize| {
            h == 0 || (stride >= w && plane.len() >= (h - 1) * stride + w)
        };
        fits(self.y, self.y_stride, self.width, self.height)
            && fits(self.u, self.u_stride, cw, ch)
            && fits(self.v, self.v_stride, cw, ch)
    }
}

fn clamp(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// Converts `p` to BGRA with opaque alpha into `out` (`width * 4` bytes per row).
/// `p` must be [`complete`](Planes::complete) and `out` at least `width * height * 4`.
pub fn to_bgra(p: &Planes<'_>, out: &mut [u8]) {
    // 8-bit fixed point: limited range scales Y by 255/219 and chroma by 255/224.
    let (y_scale, y_offset, rv, gu, gv, bu) = if p.full_range {
        (256, 0, 359, 88, 183, 454)
    } else {
        (298, 16, 409, 100, 208, 516)
    };
    for row in 0..p.height {
        let y_row = &p.y[row * p.y_stride..row * p.y_stride + p.width];
        let u_row = &p.u[(row / 2) * p.u_stride..];
        let v_row = &p.v[(row / 2) * p.v_stride..];
        let dst = &mut out[row * p.width * 4..(row + 1) * p.width * 4];
        for (x, (px, &y)) in dst.as_chunks_mut::<4>().0.iter_mut().zip(y_row).enumerate() {
            let c = (i32::from(y) - y_offset) * y_scale;
            let d = i32::from(u_row[x / 2]) - 128;
            let e = i32::from(v_row[x / 2]) - 128;
            px[0] = clamp((c + bu * d + 128) >> 8);
            px[1] = clamp((c - gu * d - gv * e + 128) >> 8);
            px[2] = clamp((c + rv * e + 128) >> 8);
            px[3] = 255;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_pixel(y: u8, u: u8, v: u8, full_range: bool) -> [u8; 4] {
        let planes = Planes {
            width: 1,
            height: 1,
            y: &[y],
            u: &[u],
            v: &[v],
            y_stride: 1,
            u_stride: 1,
            v_stride: 1,
            full_range,
        };
        assert!(planes.complete());
        let mut out = [0; 4];
        to_bgra(&planes, &mut out);
        out
    }

    #[test]
    fn limited_range_black_and_white_reach_the_ends() {
        assert_eq!(one_pixel(16, 128, 128, false), [0, 0, 0, 255]);
        assert_eq!(one_pixel(235, 128, 128, false), [255, 255, 255, 255]);
    }

    #[test]
    fn full_range_is_not_stretched() {
        assert_eq!(one_pixel(0, 128, 128, true), [0, 0, 0, 255]);
        assert_eq!(one_pixel(255, 128, 128, true), [255, 255, 255, 255]);
        assert_eq!(one_pixel(128, 128, 128, true), [128, 128, 128, 255]);
    }

    #[test]
    fn red_is_red() {
        // BT.601 limited-range red: Y 81, U 90, V 240.
        let [b, g, r, _] = one_pixel(81, 90, 240, false);
        assert!(r > 250 && g < 5 && b < 5, "{b} {g} {r}");
    }

    #[test]
    fn short_planes_are_incomplete() {
        let planes = Planes {
            width: 4,
            height: 2,
            y: &[0; 7],
            u: &[0; 2],
            v: &[0; 2],
            y_stride: 4,
            u_stride: 2,
            v_stride: 2,
            full_range: false,
        };
        assert!(!planes.complete());
    }
}
