//! Minimal geometry types (the layout crate knows no UI toolkit).

/// A point in layout space (pixels or any other unit, `f32`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    /// Horizontal position, growing to the right.
    pub x: f32,
    /// Vertical position, growing downwards.
    pub y: f32,
}

impl Point {
    /// A point at `x`/`y`.
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// A width/height pair, used for minimum block sizes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Size {
    /// Width, 0 or more.
    pub w: f32,
    /// Height, 0 or more.
    pub h: f32,
}

impl Size {
    /// A size of `w` by `h`.
    pub const fn new(w: f32, h: f32) -> Self {
        Self { w, h }
    }
}

/// An axis-aligned rectangle: top-left corner `x`/`y`, size `w`/`h` (y grows downwards).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width, 0 or more.
    pub w: f32,
    /// Height, 0 or more.
    pub h: f32,
}

impl Rect {
    /// A rectangle with top-left corner `x`/`y` and size `w` by `h`.
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// X of the right edge (`x + w`).
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    /// Y of the bottom edge (`y + h`).
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    /// Area; a negative width or height counts as 0.
    pub fn area(&self) -> f32 {
        self.w.max(0.0) * self.h.max(0.0)
    }

    /// The middle point.
    pub fn center(&self) -> Point {
        Point::new(self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    /// True if `p` lies inside (left/top edges inclusive, right/bottom exclusive).
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    /// Length of the overlap of the horizontal extents (0 if disjoint).
    pub fn overlap_x(&self, other: &Rect) -> f32 {
        (self.right().min(other.right()) - self.x.max(other.x)).max(0.0)
    }

    /// Length of the overlap of the vertical extents (0 if disjoint).
    pub fn overlap_y(&self, other: &Rect) -> f32 {
        (self.bottom().min(other.bottom()) - self.y.max(other.y)).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contains_and_overlap() {
        let r = Rect::new(10.0, 20.0, 100.0, 50.0);
        assert!(r.contains(Point::new(10.0, 20.0)));
        assert!(!r.contains(Point::new(110.0, 30.0)));
        assert_eq!(r.right(), 110.0);
        assert_eq!(r.bottom(), 70.0);
        assert_eq!(r.area(), 5000.0);
        assert_eq!(r.center(), Point::new(60.0, 45.0));
        let o = Rect::new(60.0, 0.0, 100.0, 30.0);
        assert_eq!(r.overlap_x(&o), 50.0);
        assert_eq!(r.overlap_y(&o), 10.0);
        let far = Rect::new(500.0, 500.0, 1.0, 1.0);
        assert_eq!(r.overlap_x(&far), 0.0);
        assert_eq!(r.overlap_y(&far), 0.0);
    }
}
