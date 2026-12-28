//! Rectangles of a picture, a bit turned or not (cards, the areas of their labels).

/// Width / height of a card (63 x 88 mm).
pub const CARD_RATIO: f32 = 63.0 / 88.0;

/// A rectangle, turned clockwise about its center by `a` degrees (the other values are the
/// rectangle before it is turned).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub a: f32,
}

/// (before it is turned: left, top, width, height)
impl From<Rect> for [f32; 4] {
    fn from(r: Rect) -> Self {
        [r.x, r.y, r.w, r.h]
    }
}

impl Rect {
    pub const fn upright(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h, a: 0.0 }
    }

    /// A point of the picture, from the center of the rectangle along its sides.
    pub fn at(&self, u: f32, v: f32) -> (f32, f32) {
        let (sin, cos) = self.a.to_radians().sin_cos();
        (
            self.x + self.w / 2.0 + u * cos - v * sin,
            self.y + self.h / 2.0 + u * sin + v * cos,
        )
    }

    /// The rectangle with these sides, from its center along its sides.
    pub fn with_sides(&self, left: f32, top: f32, right: f32, bottom: f32) -> Rect {
        let (cx, cy) = self.at((left + right) / 2.0, (top + bottom) / 2.0);
        let (w, h) = (right - left, bottom - top);
        Rect {
            x: cx - w / 2.0,
            y: cy - h / 2.0,
            w,
            h,
            a: self.a,
        }
    }

    /// A part of it: left, top, width, height, from 0 to 1 (about, when it is turned).
    pub fn part(&self, [x, y, w, h]: [f32; 4]) -> Rect {
        Rect {
            x: self.x + self.w * x,
            y: self.y + self.h * y,
            w: self.w * w,
            h: self.h * h,
            a: self.a,
        }
    }

    fn area(&self) -> f32 {
        self.w * self.h
    }

    fn intersection(&self, o: &Rect) -> f32 {
        let ix = (self.x + self.w).min(o.x + o.w) - self.x.max(o.x);
        let iy = (self.y + self.h).min(o.y + o.h) - self.y.max(o.y);
        if ix <= 0.0 || iy <= 0.0 { 0.0 } else { ix * iy }
    }

    /// The same place in a picture this many times larger.
    pub fn scaled(&self, by: f32) -> Rect {
        let [x, y, w, h] = [self.x, self.y, self.w, self.h].map(|v| v * by);
        Rect {
            x,
            y,
            w,
            h,
            a: self.a,
        }
    }

    pub fn iou(&self, o: &Rect) -> f32 {
        let i = self.intersection(o);
        i / (self.area() + o.area() - i)
    }

    /// Fraction of the smaller rectangle covered by the other.
    pub fn overlap(&self, o: &Rect) -> f32 {
        self.intersection(o) / self.area().min(o.area())
    }

    /// Fraction of this rectangle covered by the other.
    pub fn covered_by(&self, o: &Rect) -> f32 {
        self.intersection(o) / self.area()
    }

    /// The same for rectangles turned very differently (about).
    pub fn overlap_turned(&self, o: &Rect) -> f32 {
        const POINTS: usize = 8;
        let (small, large) = if self.area() <= o.area() {
            (self, o)
        } else {
            (o, self)
        };
        let (sin, cos) = large.a.to_radians().sin_cos();
        let (cx, cy) = large.at(0.0, 0.0);
        let at = |i: usize| (i as f32 + 0.5) / POINTS as f32 - 0.5;
        let is_on = |i: &usize| {
            let (x, y) = small.at(at(i % POINTS) * small.w, at(i / POINTS) * small.h);
            let (dx, dy) = (x - cx, y - cy);
            (dx * cos + dy * sin).abs() <= large.w / 2.0
                && (dy * cos - dx * sin).abs() <= large.h / 2.0
        };
        (0..POINTS * POINTS).filter(is_on).count() as f32 / (POINTS * POINTS) as f32
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }

    /// The distance from a point to the rectangle (0 inside).
    pub fn distance(&self, x: f32, y: f32) -> f32 {
        let dx = (self.x - x).max(x - self.x - self.w).max(0.0);
        let dy = (self.y - y).max(y - self.y - self.h).max(0.0);
        dx.hypot(dy)
    }
}
