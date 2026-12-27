//! Brings a photo of cards taken at an angle back to a view from above: the cards farther from
//! the camera are smaller, and all of them are squashed, which the search does not handle.
//!
//! The sides of the cards that go away from the camera meet at a point above the picture: the
//! farther they are from its middle, the more they lean. How much they lean across the picture
//! gives that point, and the picture is stretched so they are parallel again (the far side is
//! widened as much as the near side is, and the picture is made taller as much as it is widened
//! on average, about the squash of the cards).

use crate::Turn;
use crate::tilt::{bilinear, for_each_edge};
use image::RgbImage;

/// The edges a bit more than this from upright are not sides of cards going away.
const MAX_LEAN: f32 = 20.0;
/// The lean of the sides from the left of the picture to its right (as the change of the
/// tangent): less is left as it is (straight pictures, a camera almost above the cards).
const MIN_SPREAD: f32 = 0.25;
/// The most the picture is corrected: the far side widened at most this much.
const MAX_WIDENING: f32 = 2.0;
/// The picture is made taller a bit more than it is widened on average (the cards are squashed
/// more or less with the lens): both views are read, the one with more cards is kept.
pub const TALLER: [f32; 2] = [1.05, 1.25];

/// Near-upright and near-horizontal edge samples collected from a picture, reusable from
/// [`crate::tilt::measure_with`] when the picture is not tilted.
pub(crate) struct Samples {
    w: f32,
    h: f32,
    max: f32,
    vert: Vec<(f32, f32, f32, f32)>,
    horiz: Vec<(f32, f32, f32, f32)>,
}

impl Samples {
    pub fn new(w: u32, h: u32) -> Self {
        Self {
            w: w as f32,
            h: h as f32,
            max: MAX_LEAN.to_radians().tan(),
            vert: vec![],
            horiz: vec![],
        }
    }

    #[inline]
    pub fn push(&mut self, x: usize, y: usize, gx: f32, gy: f32, strength: f32) {
        if gy.abs() < gx.abs() * self.max {
            self.vert
                .push((x as f32 / self.w - 0.5, -gy / gx, strength, y as f32));
        } else if gx.abs() < gy.abs() * self.max {
            // In the quarter-turn-clockwise (`Turn::Right`) frame:
            // x' = h - 1 - y, y' = x, dx'/dy' = gx / gy.
            self.horiz.push((
                (self.h - 1.0 - y as f32) / self.h - 0.5,
                gx / gy,
                strength,
                x as f32,
            ));
        }
    }

    /// Which quarter-turn brings the far side to the top, and how much narrower the far side is
    /// than the near side, if the photo is taken at an angle.
    pub fn measure(self) -> Option<(Turn, f32)> {
        if let Some(top) = fit_upright(&self.vert, self.w, self.h) {
            return Some((Turn::Upright, top));
        }
        fit_sideways(&self.horiz, self.h, self.w)
    }
}

/// Robustly fits `lean = c + spread * x_norm` and returns `(spread, keep_mask)`.
fn fit_spread(samples: &[(f32, f32, f32, f32)]) -> Option<(f32, Vec<bool>)> {
    if samples.len() < 100 {
        return None;
    }
    let mut spread = 0.0;
    let mut keep = vec![true; samples.len()];
    for _ in 0..8 {
        let (mut sw, mut sx, mut sy, mut sxx, mut sxy) = (0.0f64, 0.0f64, 0.0, 0.0, 0.0);
        for (&(x, t, s, _), _) in samples.iter().zip(&keep).filter(|(_, k)| **k) {
            let (x, t, s) = (x as f64, t as f64, s as f64);
            sw += s;
            sx += s * x;
            sy += s * t;
            sxx += s * x * x;
            sxy += s * x * t;
        }
        let det = sw * sxx - sx * sx;
        if det <= 0.0 {
            return None;
        }
        spread = ((sw * sxy - sx * sy) / det) as f32;
        let c = ((sy - spread as f64 * sx) / sw) as f32;
        let mut residuals: Vec<f32> = (samples.iter())
            .map(|(x, t, _, _)| (t - c - spread * x).abs())
            .collect();
        let half = residuals.len() / 2;
        let median = *residuals.select_nth_unstable_by(half, f32::total_cmp).1;
        for (k, (x, t, _, _)) in keep.iter_mut().zip(samples) {
            *k = (t - c - spread * x).abs() <= median * 2.0;
        }
    }
    Some((spread, keep))
}

/// Solves for the top-to-bottom width ratio from kept `(x, lean, strength, y)` samples.
fn solve_top(samples: impl Iterator<Item = (f64, f64, f64, f64)>, h: f32) -> Option<f32> {
    // where the sides meet, above the picture: the edges lean (x - mx) / (y - my) toward
    // (mx, my), so mx - lean * my = x - lean * y (least squares, on the edges of the sides)
    let (mut a, mut b, mut cc, mut d, mut e) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for (x, t, s, y) in samples {
        let r = x - t * y;
        // rows (1, -t), weighted
        a += s;
        b -= s * t;
        cc += s * t * t;
        d += s * r;
        e -= s * t * r;
    }
    let det = a * cc - b * b;
    if det <= 0.0 {
        return None;
    }
    let meet = ((a * e - b * d) / det) as f32;
    let top = meet / (meet - h);
    (top > 0.0 && top < 1.0).then_some(top.clamp(1.0 / MAX_WIDENING, 1.0))
}

fn fit_upright(samples: &[(f32, f32, f32, f32)], w: f32, h: f32) -> Option<f32> {
    let (spread, keep) = fit_spread(samples)?;
    // Only correct perspective where the top of the photo is narrower than the bottom (camera
    // above and in front of upright cards). Negative spread (`top > 1.0`) is caused by outward
    // card tilts on the left and right edges of a flat layout, not upside-down perspective.
    if spread < MIN_SPREAD {
        return None;
    }
    solve_top(
        samples
            .iter()
            .zip(&keep)
            .filter(|(_, k)| **k)
            .map(|(&(x, t, s, y), _)| (((x + 0.5) * w) as f64, t as f64, s as f64, y as f64)),
        h,
    )
}

fn fit_sideways(samples: &[(f32, f32, f32, f32)], rot_w: f32, rot_h: f32) -> Option<(Turn, f32)> {
    let (spread, keep) = fit_spread(samples)?;
    if spread >= MIN_SPREAD {
        let top = solve_top(
            samples
                .iter()
                .zip(&keep)
                .filter(|(_, k)| **k)
                .map(|(&(x, t, s, y), _)| {
                    (((x + 0.5) * rot_w) as f64, t as f64, s as f64, y as f64)
                }),
            rot_h,
        )?;
        Some((Turn::Right, top))
    } else if spread <= -MIN_SPREAD {
        // Mirror `Turn::Right` coordinates into `Turn::Left`:
        // x_left = rot_w - 1 - x_right, y_left = rot_h - 1 - y_right, lean_left = lean_right.
        let top = solve_top(
            samples
                .iter()
                .zip(&keep)
                .filter(|(_, k)| **k)
                .map(|(&(x, t, s, y), _)| {
                    (
                        (rot_w - 1.0 - (x + 0.5) * rot_w) as f64,
                        t as f64,
                        s as f64,
                        (rot_h - 1.0 - y) as f64,
                    )
                }),
            rot_h,
        )?;
        Some((Turn::Left, top))
    } else {
        None
    }
}

/// Which quarter-turn brings the far side to the top, and how much narrower it is than the near
/// side, if the photo is taken at an angle.
pub fn measure(img: &RgbImage) -> Option<(Turn, f32)> {
    let mut samples = Samples::new(img.width(), img.height());
    for_each_edge(img, |x, y, gx, gy, strength| {
        samples.push(x, y, gx, gy, strength);
    });
    samples.measure()
}

/// A photo seen from above: where its points are in the photo, from the top narrower (or
/// wider) than the bottom.
#[derive(Clone)]
pub struct Keystone {
    /// the homography from the picture seen from above to the photo
    h: [f64; 9],
    size: (u32, u32),
}

impl Keystone {
    pub fn new(top: f32, w: u32, h: u32, taller: f32) -> Self {
        let (fw, fh) = (w as f64, h as f64);
        let top = top as f64;
        // the photo as a trapezoid seen from above (zoomed out so its corners stay inside)
        let narrow = top.min(1.0 / top);
        let m = (1.0 - narrow) / 2.0 * fw;
        // as tall as it is widened on average (about the squash of the cards)
        let th = (fh * taller as f64 * narrow / ((1.0 + narrow) / 2.0)).round();
        let size = (w, th as u32);
        let from = if top < 1.0 {
            [(0.0, 0.0), (fw, 0.0), (fw - m, th), (m, th)]
        } else {
            [(m, 0.0), (fw - m, 0.0), (fw, th), (0.0, th)]
        };
        let to = [(0.0, 0.0), (fw, 0.0), (fw, fh), (0.0, fh)];
        Self {
            h: homography(from, to),
            size,
        }
    }

    /// Where a point of the picture seen from above is in the photo.
    pub fn back(&self, x: f32, y: f32) -> (f32, f32) {
        let [a, b, c, d, e, f, g, h, i] = self.h;
        let (x, y) = (x as f64, y as f64);
        let z = g * x + h * y + i;
        (
            ((a * x + b * y + c) / z) as f32,
            ((d * x + e * y + f) / z) as f32,
        )
    }

    /// A rectangle of the picture seen from above in the photo (about: the center of its sides).
    pub fn rect_back(&self, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
        let (cx, cy) = self.back(x + w / 2.0, y + h / 2.0);
        let (l, r) = (self.back(x, y + h / 2.0), self.back(x + w, y + h / 2.0));
        let (t, b) = (self.back(x + w / 2.0, y), self.back(x + w / 2.0, y + h));
        let (bw, bh) = ((r.0 - l.0).hypot(r.1 - l.1), (b.0 - t.0).hypot(b.1 - t.1));
        [cx - bw / 2.0, cy - bh / 2.0, bw, bh]
    }

    /// The photo seen from above (bilinear, black outside the photo).
    pub fn warp(&self, img: &RgbImage) -> RgbImage {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let raw = img.as_raw();
        let mut out = Vec::with_capacity(self.size.0 as usize * self.size.1 as usize * 3);
        for ty in 0..self.size.1 {
            for tx in 0..self.size.0 {
                let (x, y) = self.back(tx as f32 + 0.5, ty as f32 + 0.5);
                if x < 0.0 || x > w as f32 || y < 0.0 || y > h as f32 {
                    out.extend([0, 0, 0]);
                } else {
                    out.extend(bilinear(raw, w, h, x, y));
                }
            }
        }
        RgbImage::from_raw(self.size.0, self.size.1, out).unwrap_or_default()
    }
}

/// The homography that maps 4 points to 4 others, row by row (with 1 last).
fn homography(from: [(f64, f64); 4], to: [(f64, f64); 4]) -> [f64; 9] {
    // the 8 unknowns: u = (a x + b y + c) / (g x + h y + 1), v = (d x + e y + f) / (...)
    let mut m = [[0.0f64; 9]; 8];
    for (i, ((x, y), (u, v))) in from.iter().zip(&to).enumerate() {
        m[2 * i] = [*x, *y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y, *u];
        m[2 * i + 1] = [0.0, 0.0, 0.0, *x, *y, 1.0, -v * x, -v * y, *v];
    }
    // Gauss-Jordan elimination, with the largest pivots
    for col in 0..8 {
        let pivot = (col..8)
            .max_by(|&a, &b| m[a][col].abs().total_cmp(&m[b][col].abs()))
            .unwrap_or(col);
        m.swap(col, pivot);
        let p = m[col][col];
        if p == 0.0 {
            continue;
        }
        m[col].iter_mut().skip(col).for_each(|v| *v /= p);
        let pivot_row = m[col];
        for (row, values) in m.iter_mut().enumerate() {
            if row != col {
                let factor = values[col];
                for (v, p) in values.iter_mut().zip(pivot_row).skip(col) {
                    *v -= factor * p;
                }
            }
        }
    }
    let s: [f64; 8] = std::array::from_fn(|i| m[i][8]);
    [s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7], 1.0]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Light cards in rows on a dark table, seen from the front at an angle: the top is
    /// `top` as wide as the bottom (antialiased, like a photo).
    fn table(top: f32) -> RgbImage {
        let (w, h) = (600u32, 400u32);
        let keystone = Keystone::new(top, w, h, TALLER[0]);
        let (aw, ah) = (keystone.size.0 as f64, keystone.size.1 as f64);
        let m = (1.0 - top as f64) / 2.0 * w as f64;
        let (fw, fh) = (w as f64, h as f64);
        // from the photo to the table seen from above
        let [a, b, c, d, e, f, g, hh, i] = homography(
            [(m, 0.0), (fw - m, 0.0), (fw, fh), (0.0, fh)],
            [(0.0, 0.0), (aw, 0.0), (aw, ah), (0.0, ah)],
        );
        RgbImage::from_fn(w, h, |x, y| {
            const N: u32 = 4;
            let light = (0..N * N)
                .filter(|k| {
                    let px = x as f64 + ((k % N) as f64 + 0.5) / N as f64;
                    let py = y as f64 + ((k / N) as f64 + 0.5) / N as f64;
                    let z = g * px + hh * py + i;
                    let (tx, ty) = ((a * px + b * py + c) / z, (d * px + e * py + f) / z);
                    let (gx, gy) = (tx.rem_euclid(100.0), ty.rem_euclid(140.0));
                    gx > 15.0 && gx < 85.0 && gy > 15.0 && gy < 125.0
                })
                .count() as f32;
            image::Rgb([(30.0 + light / (N * N) as f32 * 190.0).round() as u8; 3])
        })
    }

    #[test]
    fn photos_at_an_angle_are_measured() {
        assert_eq!(measure(&table(1.0)), None);
        assert_eq!(
            measure(&RgbImage::from_pixel(100, 80, image::Rgb([90; 3]))),
            None
        );
        for top in [0.75, 0.6] {
            let (turn, measured) = measure(&table(top)).unwrap();
            assert_eq!(turn, Turn::Upright);
            assert!((measured - top).abs() < 0.05, "{measured} instead of {top}");
        }
        // Outward-diverging edges (top wider than bottom) must not trigger a perspective warp.
        assert_eq!(measure(&table(1.3)), None);
        // Sideways photos taken at an angle detect the turn that puts the far side on top.
        let ccw = image::imageops::rotate270(&table(0.6));
        let (turn, measured) = measure(&ccw).unwrap();
        assert_eq!(turn, Turn::Right);
        assert!((measured - 0.6).abs() < 0.05, "{measured} instead of 0.6");
        let cw = image::imageops::rotate90(&table(0.6));
        let (turn, measured) = measure(&cw).unwrap();
        assert_eq!(turn, Turn::Left);
        assert!((measured - 0.6).abs() < 0.05, "{measured} instead of 0.6");
    }

    #[test]
    fn corners_go_back_to_the_photo() {
        let keystone = Keystone::new(0.7, 600, 400, TALLER[0]);
        let (w, h) = (keystone.size.0 as f32, keystone.size.1 as f32);
        let near = |(x, y): (f32, f32), (ex, ey): (f32, f32)| {
            (x - ex).abs() < 0.01 && (y - ey).abs() < 0.01
        };
        assert!(near(keystone.back(0.0, 0.0), (0.0, 0.0)));
        assert!(near(keystone.back(w, 0.0), (600.0, 0.0)));
        assert!(near(keystone.back(w - 90.0, h), (600.0, 400.0)));
        assert!(near(keystone.back(90.0, h), (0.0, 400.0)));
    }

    #[test]
    fn shared_edges_from_tilt_match_direct_keystone_measure() {
        let img = table(0.7);
        let (w, h) = img.dimensions();
        let mut samples = Samples::new(w, h);
        let _ = crate::tilt::measure_with(&img, |x, y, gx, gy, s| samples.push(x, y, gx, gy, s));
        assert_eq!(samples.measure(), measure(&img));
    }
}
