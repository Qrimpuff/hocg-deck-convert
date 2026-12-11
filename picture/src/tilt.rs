//! Straightens a picture taken a bit tilted (e.g. a photo of a screen, or of cards on a table):
//! the cards are searched for upright.
//!
//! The tilt is the most common direction of the edges of the picture (the sides of the cards,
//! the lines of a deck builder), a quarter turn apart.

use image::RgbImage;

/// Smaller tilts are left as they are (the search handles them), in degrees.
const MIN_TILT: f32 = 0.5;
/// The largest tilt looked for, in degrees.
const MAX_TILT: f32 = 15.0;
const BINS_PER_DEGREE: f32 = 4.0;
/// Edge strength of the pixels counted (Scharr, on the luma: its directions are closer than
/// Sobel's).
const EDGE_THRESHOLD: f32 = 400.0;

/// How much the lines of a picture are turned clockwise, in degrees, if it is tilted.
pub fn measure(img: &RgbImage) -> Option<f32> {
    let bins = (2.0 * MAX_TILT * BINS_PER_DEGREE) as usize + 1;
    let mut hist = vec![0.0f32; bins];
    for_each_edge(img, |_, _, gx, gy, strength| {
        // the direction across the edge, the same for edges a quarter turn apart
        let angle = gy.atan2(gx).to_degrees().rem_euclid(90.0);
        let angle = if angle > 45.0 { angle - 90.0 } else { angle };
        if angle.abs() <= MAX_TILT {
            hist[((angle + MAX_TILT) * BINS_PER_DEGREE).round() as usize] += strength;
        }
    });
    // the most common direction, between bins
    let smooth: Vec<f32> = (0..bins)
        .map(|i| hist[i.saturating_sub(1)..(i + 2).min(bins)].iter().sum())
        .collect();
    let (peak, &top) = smooth
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))?;
    // it must stand out (art has edges in all directions)
    let mean = smooth.iter().sum::<f32>() / bins as f32;
    // (and there must be edges)
    if top <= mean * 2.0 {
        return None;
    }
    let side = |i: Option<usize>| i.and_then(|i| smooth.get(i)).copied().unwrap_or(top);
    let (before, after) = (side(peak.checked_sub(1)), side(Some(peak + 1)));
    let curve = before - 2.0 * top + after;
    let offset = if curve < 0.0 {
        (before - after) / (2.0 * curve)
    } else {
        0.0
    };
    let tilt = (peak as f32 + offset) / BINS_PER_DEGREE - MAX_TILT;
    (tilt.abs() >= MIN_TILT).then_some(tilt)
}

/// Calls `f(x, y, gx, gy, strength)` for the pixels on an edge (Scharr gradients, on the luma
/// blurred a bit: the directions of sharp edges are off on 3 x 3 pixels).
pub fn for_each_edge(img: &RgbImage, mut f: impl FnMut(usize, usize, f32, f32, f32)) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w < 3 || h < 3 {
        return;
    }
    let luma: Vec<f32> = img
        .pixels()
        .map(|p| p.0[0] as f32 * 0.299 + p.0[1] as f32 * 0.587 + p.0[2] as f32 * 0.114)
        .collect();
    let luma = blur(&blur(&luma, w, h, 1), w, h, w);
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let l = |dx: usize, dy: usize| luma[(y + dy - 1) * w + x + dx - 1];
            let gx = 3.0 * (l(2, 0) - l(0, 0) + l(2, 2) - l(0, 2)) + 10.0 * (l(2, 1) - l(0, 1));
            let gy = 3.0 * (l(0, 2) - l(0, 0) + l(2, 2) - l(2, 0)) + 10.0 * (l(1, 2) - l(1, 0));
            let strength = gx.hypot(gy);
            if strength >= EDGE_THRESHOLD {
                f(x, y, gx, gy, strength);
            }
        }
    }
}

/// The values blurred along a direction (`step`: 1 along rows, the width along columns), with
/// a 1 4 6 4 1 kernel (the sides are kept).
fn blur(values: &[f32], w: usize, h: usize, step: usize) -> Vec<f32> {
    let len = if step == 1 { w } else { h };
    (0..values.len())
        .map(|i| {
            let at = if step == 1 { i % w } else { i / w };
            if at < 2 || at + 2 >= len {
                return values[i];
            }
            (values[i - 2 * step]
                + values[i + 2 * step]
                + 4.0 * (values[i - step] + values[i + step])
                + 6.0 * values[i])
                / 16.0
        })
        .collect()
}

/// A picture turned clockwise by some degrees, on a canvas that holds all of it.
pub struct Turned {
    sin: f32,
    cos: f32,
    /// the centers of the picture, and of the canvas
    center: (f32, f32),
    turned_center: (f32, f32),
    size: (u32, u32),
}

impl Turned {
    pub fn new(degrees: f32, w: u32, h: u32) -> Self {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let (fw, fh) = (w as f32, h as f32);
        let tw = (fw * cos.abs() + fh * sin.abs()).ceil();
        let th = (fw * sin.abs() + fh * cos.abs()).ceil();
        Self {
            sin,
            cos,
            center: (fw / 2.0, fh / 2.0),
            turned_center: (tw / 2.0, th / 2.0),
            size: (tw as u32, th as u32),
        }
    }

    /// Where a point of the turned picture is in the picture.
    pub fn back(&self, x: f32, y: f32) -> (f32, f32) {
        let (dx, dy) = (x - self.turned_center.0, y - self.turned_center.1);
        (
            self.center.0 + dx * self.cos + dy * self.sin,
            self.center.1 - dx * self.sin + dy * self.cos,
        )
    }

    /// A rectangle of the turned picture in the picture (its center: it stays upright).
    pub fn rect_back(&self, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
        let (cx, cy) = self.back(x + w / 2.0, y + h / 2.0);
        [cx - w / 2.0, cy - h / 2.0, w, h]
    }

    /// The picture turned (bilinear, the outside is the closest side of the picture).
    pub fn turn(&self, img: &RgbImage) -> RgbImage {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let raw = img.as_raw();
        let mut out = Vec::with_capacity(self.size.0 as usize * self.size.1 as usize * 3);
        for ty in 0..self.size.1 {
            for tx in 0..self.size.0 {
                let (x, y) = self.back(tx as f32 + 0.5, ty as f32 + 0.5);
                out.extend(bilinear(raw, w, h, x, y));
            }
        }
        RgbImage::from_raw(self.size.0, self.size.1, out).unwrap_or_default()
    }
}

/// Bilinear sample of an RGB image at `(x, y)` (clamped to the picture edges).
pub(crate) fn bilinear(raw: &[u8], w: usize, h: usize, x: f32, y: f32) -> [u8; 3] {
    let x = (x - 0.5).clamp(0.0, (w - 1) as f32);
    let y = (y - 0.5).clamp(0.0, (h - 1) as f32);
    let (x0, y0) = (x as usize, y as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let px = |x: usize, y: usize, c: usize| raw[(y * w + x) * 3 + c] as f32;
    [0, 1, 2].map(|c| {
        let top = px(x0, y0, c) * (1.0 - fx) + px(x1, y0, c) * fx;
        let bottom = px(x0, y1, c) * (1.0 - fx) + px(x1, y1, c) * fx;
        (top * (1.0 - fy) + bottom * fy).round() as u8
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Light rectangles in a grid on a dark picture, turned clockwise (antialiased, like a
    /// photo).
    fn grid(degrees: f32) -> RgbImage {
        let (sin, cos) = degrees.to_radians().sin_cos();
        RgbImage::from_fn(400, 300, |x, y| {
            const N: u32 = 12;
            let light = (0..N * N)
                .filter(|i| {
                    let px = x as f32 + ((i % N) as f32 + 0.5) / N as f32 - 200.0;
                    let py = y as f32 + ((i / N) as f32 + 0.5) / N as f32 - 150.0;
                    // the point before the turn
                    let gx = (px * cos + py * sin + 1000.0).rem_euclid(100.0);
                    let gy = (-px * sin + py * cos + 1000.0).rem_euclid(120.0);
                    gx > 20.0 && gx < 90.0 && gy > 10.0 && gy < 110.0
                })
                .count() as f32;
            image::Rgb([(30.0 + light / (N * N) as f32 * 190.0).round() as u8; 3])
        })
    }

    #[test]
    fn tilts_are_measured() {
        assert_eq!(
            measure(&RgbImage::from_pixel(100, 80, image::Rgb([90; 3]))),
            None
        );
        assert_eq!(measure(&grid(0.0)), None);
        assert_eq!(measure(&grid(0.3)), None);
        for degrees in [-8.0, -3.0, 1.0, 2.0, 5.0, 8.0] {
            let tilt = measure(&grid(degrees)).unwrap();
            assert!((tilt - degrees).abs() < 0.25, "{tilt} instead of {degrees}");
        }
    }

    #[test]
    fn points_are_back_in_the_picture() {
        let turned = Turned::new(4.0, 400, 300);
        // the corners of the picture are on the canvas
        let (tw, th) = (turned.size.0 as f32, turned.size.1 as f32);
        for (x, y) in [(0.0, 0.0), (400.0, 0.0), (0.0, 300.0), (400.0, 300.0)] {
            let (sin, cos) = 4f32.to_radians().sin_cos();
            let (dx, dy) = (x - 200.0, y - 150.0);
            let (tx, ty) = (
                tw / 2.0 + dx * cos - dy * sin,
                th / 2.0 + dx * sin + dy * cos,
            );
            assert!((-0.01..=tw + 0.01).contains(&tx) && (-0.01..=th + 0.01).contains(&ty));
            let (bx, by) = turned.back(tx, ty);
            assert!((bx - x).abs() < 0.01 && (by - y).abs() < 0.01);
        }
    }
}
