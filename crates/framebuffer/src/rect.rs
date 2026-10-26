/// A rectangle in framebuffer pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub const fn new(x: u32, y: u32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    pub fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    pub fn right(&self) -> u32 {
        self.x.saturating_add(self.w)
    }

    pub fn bottom(&self) -> u32 {
        self.y.saturating_add(self.h)
    }

    /// The part inside a `width` × `height` frame.
    pub fn clipped(&self, width: u32, height: u32) -> Rect {
        let x = self.x.min(width);
        let y = self.y.min(height);
        let right = self.x.saturating_add(self.w).min(width);
        let bottom = self.y.saturating_add(self.h).min(height);
        Rect::new(x, y, right - x, bottom - y)
    }

    /// Overlapping or sharing an edge: such rects merge into one.
    pub fn touches(&self, other: &Rect) -> bool {
        self.x <= other.right()
            && other.x <= self.right()
            && self.y <= other.bottom()
            && other.y <= self.bottom()
    }

    pub fn union(&self, other: &Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Rect::new(
            x,
            y,
            self.right().max(other.right()) - x,
            self.bottom().max(other.bottom()) - y,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipping_keeps_the_part_inside() {
        assert_eq!(
            Rect::new(10, 10, 50, 50).clipped(40, 30),
            Rect::new(10, 10, 30, 20)
        );
        assert!(Rect::new(50, 50, 10, 10).clipped(40, 30).is_empty());
        assert_eq!(
            Rect::new(0, 0, u32::MAX, 5).clipped(8, 8),
            Rect::new(0, 0, 8, 5)
        );
    }

    #[test]
    fn touching_and_union() {
        let a = Rect::new(0, 0, 10, 10);
        assert!(a.touches(&Rect::new(10, 0, 5, 5)), "shared edge");
        assert!(a.touches(&Rect::new(5, 5, 10, 10)), "overlap");
        assert!(!a.touches(&Rect::new(11, 0, 5, 5)), "gap");
        assert_eq!(a.union(&Rect::new(20, 30, 5, 5)), Rect::new(0, 0, 25, 35));
    }
}
