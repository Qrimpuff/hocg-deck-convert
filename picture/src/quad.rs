//! Cards seen from an angle: four corners, and what is between them made straight.

use crate::rect::Rect;
use image::{Rgb, RgbImage};

/// The corners of a card: top left, top right, bottom right, bottom left (of the card, whichever
/// way it is turned).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Quad(pub [(f32, f32); 4]);

impl Quad {
    pub(crate) fn of_rect(r: &Rect) -> Self {
        let (u, v) = (r.w / 2.0, r.h / 2.0);
        Self([(-u, -v), (u, -v), (u, v), (-u, v)].map(|(u, v)| r.at(u, v)))
    }

    pub(crate) fn scaled(self, scale: f32) -> Self {
        Self(self.0.map(|(x, y)| (x * scale, y * scale)))
    }

    /// The other way around.
    pub(crate) fn upside_down(self) -> Self {
        let [a, b, c, d] = self.0;
        Self([c, d, a, b])
    }

    /// Where its sides are about: left, top, right, and bottom of a rectangle of its size.
    pub(crate) fn rect(&self) -> Rect {
        let [a, b, c, d] = self.0;
        let far = |p: (f32, f32), q: (f32, f32)| (p.0 - q.0).hypot(p.1 - q.1);
        let (w, h) = ((far(a, b) + far(d, c)) / 2.0, (far(a, d) + far(b, c)) / 2.0);
        let center = |v: fn(&(f32, f32)) -> f32| self.0.iter().map(v).sum::<f32>() / 4.0;
        let across = (b.0 - a.0 + c.0 - d.0, b.1 - a.1 + c.1 - d.1);
        Rect {
            x: center(|p| p.0) - w / 2.0,
            y: center(|p| p.1) - h / 2.0,
            w,
            h,
            a: across.1.atan2(across.0).to_degrees(),
        }
    }

    /// What turns a place on the card (from 0 to 1 across and down it) to one in the picture.
    pub(crate) fn places(&self) -> Places {
        let [(x0, y0), (x1, y1), (x2, y2), (x3, y3)] = self.0;
        let (dx1, dy1) = (x1 - x2, y1 - y2);
        let (dx2, dy2) = (x3 - x2, y3 - y2);
        let (sx, sy) = (x0 - x1 + x2 - x3, y0 - y1 + y2 - y3);
        let area = dx1 * dy2 - dx2 * dy1;
        let (g, h) = if area.abs() < 1e-6 {
            (0.0, 0.0)
        } else {
            ((sx * dy2 - dx2 * sy) / area, (dx1 * sy - sx * dy1) / area)
        };
        Places([
            x1 - x0 + g * x1,
            x3 - x0 + h * x3,
            x0,
            y1 - y0 + g * y1,
            y3 - y0 + h * y3,
            y0,
            g,
            h,
        ])
    }
}

/// See [`Quad::places`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Places([f32; 8]);

impl Places {
    #[inline]
    pub(crate) fn at(&self, u: f32, v: f32) -> (f32, f32) {
        let [a, b, c, d, e, f, g, h] = self.0;
        let far = 1.0 / (g * u + h * v + 1.0);
        ((a * u + b * v + c) * far, (d * u + e * v + f) * far)
    }

    /// The card, this many pixels wide and tall, with this much of what is around it.
    pub(crate) fn straight(&self, img: &RgbImage, (w, h): (u32, u32), around: u32) -> RgbImage {
        let (iw, ih) = (img.width() as usize, img.height() as usize);
        RgbImage::from_fn(w + 2 * around, h + 2 * around, |x, y| {
            let at = |v: u32, size: u32| (v as f32 + 0.5 - around as f32) / size as f32;
            let (x, y) = self.at(at(x, w), at(y, h));
            Rgb(crate::tilt::bilinear(img.as_raw(), iw, ih, x, y))
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A card seen from an angle, on a table.
    pub(crate) const SEEN: Quad =
        Quad([(95.0, 70.0), (203.0, 92.0), (214.0, 246.0), (72.0, 224.0)]);

    pub(crate) fn on_table(card: &RgbImage, quad: Quad, size: (u32, u32)) -> RgbImage {
        let mut img = RgbImage::from_pixel(size.0, size.1, Rgb([30; 3]));
        let places = quad.places();
        let (w, h) = (card.width() * 4, card.height() * 4);
        for y in 0..h {
            for x in 0..w {
                let at = |v: u32, size: u32| (v as f32 + 0.5) / size as f32;
                let (u, v) = places.at(at(x, w), at(y, h));
                if u >= 0.0 && v >= 0.0 && (u as u32) < size.0 && (v as u32) < size.1 {
                    img.put_pixel(u as u32, v as u32, *card.get_pixel(x / 4, y / 4));
                }
            }
        }
        img
    }

    #[test]
    fn the_corners_of_a_card_are_at_its_corners() {
        let places = SEEN.places();
        let corners = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        for (corner, (u, v)) in SEEN.0.into_iter().zip(corners) {
            let (x, y) = places.at(u, v);
            assert!((x - corner.0).hypot(y - corner.1) < 0.01, "{x} {y}");
        }
    }

    #[test]
    fn a_rectangle_is_itself() {
        let r = Rect {
            a: 25.0,
            ..Rect::upright(10.0, 20.0, 100.0, 140.0)
        };
        let same = Quad::of_rect(&r).rect();
        for (a, b) in [(r.x, same.x), (r.y, same.y), (r.w, same.w), (r.a, same.a)] {
            assert!((a - b).abs() < 0.01);
        }
        let turned = Quad::of_rect(&r).upside_down().rect();
        assert!(((turned.a - r.a).abs() - 180.0).abs() < 0.01);
    }
}
