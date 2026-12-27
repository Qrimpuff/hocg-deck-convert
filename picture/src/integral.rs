//! Summed area table of a picture, to sample any rectangle of it quickly: the cards are
//! reduced to the size they are hashed at, and their artworks to the cells of their hash.

use crate::hash::{WORK_H, WORK_W};
use crate::rect::Rect;
use image::RgbImage;

/// Summed area table of a picture, to average any rectangle of it in constant time.
pub struct Integral {
    width: usize,
    height: usize,
    sums: Vec<[u32; 3]>,
    /// of its light, in thousandths
    light: Vec<u32>,
}

/// How much the light of each channel counts, in thousandths.
const LIGHT: [u32; 3] = [299, 587, 114];

/// The closest whole number of a positive one (`round` is slow in WebAssembly).
#[inline(always)]
fn rounded(v: f32) -> f32 {
    (v + 0.5).floor()
}

impl Integral {
    pub fn new(img: &RgbImage) -> Self {
        let (width, height) = (img.width() as usize, img.height() as usize);
        let stride = width + 1;
        let mut sums = vec![[0u32; 3]; stride * (height + 1)];
        let mut light = vec![0u32; stride * (height + 1)];
        let raw = img.as_raw();
        for y in 0..height {
            let mut row = [0u32; 3];
            let mut row_light = 0u32;
            for x in 0..width {
                let pixel = &raw[(y * width + x) * 3..];
                for c in 0..3 {
                    row[c] = row[c].wrapping_add(pixel[c] as u32);
                }
                // (the sums of large pictures overflow, but their differences are right)
                let lights = [0, 1, 2].map(|c| pixel[c] as u32 * LIGHT[c]);
                row_light = row_light.wrapping_add(lights[0] + lights[1] + lights[2]);
                light[(y + 1) * stride + x + 1] = light[y * stride + x + 1].wrapping_add(row_light);
                let above = sums[y * stride + x + 1];
                sums[(y + 1) * stride + x + 1] = [0, 1, 2].map(|c| above[c].wrapping_add(row[c]));
            }
        }
        Self {
            width,
            height,
            sums,
            light,
        }
    }

    /// The size of the picture.
    pub(crate) fn size(&self) -> (f32, f32) {
        (self.width as f32, self.height as f32)
    }

    /// A rectangle of the picture reduced (or enlarged) to the size cards are hashed at, each
    /// pixel the average of its area.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn crop(&self, r: &Rect) -> RgbImage {
        let mut out = vec![0u8; (WORK_W * WORK_H * 3) as usize];
        self.crop_into(r, (&mut out[..]).try_into().unwrap());
        RgbImage::from_raw(WORK_W, WORK_H, out).unwrap_or_default()
    }

    /// Writes the reduced RGB pixels of `r` directly into a caller-supplied buffer (zero heap
    /// allocations).
    pub fn crop_into(&self, r: &Rect, out: &mut [u8; (WORK_W * WORK_H * 3) as usize]) {
        if r.a == 0.0 {
            self.crop_upright_into(r.x, r.y, r.w, r.h, out);
        } else {
            self.crop_turned_into(r.x, r.y, r.w, r.h, r.a, out);
        }
    }

    #[cfg(test)]
    fn crop_upright(&self, x: f32, y: f32, w: f32, h: f32) -> RgbImage {
        let mut out = vec![0u8; (WORK_W * WORK_H * 3) as usize];
        self.crop_upright_into(x, y, w, h, (&mut out[..]).try_into().unwrap());
        RgbImage::from_raw(WORK_W, WORK_H, out).unwrap_or_default()
    }

    fn crop_upright_into(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        out: &mut [u8; (WORK_W * WORK_H * 3) as usize],
    ) {
        const W: usize = WORK_W as usize;
        const H: usize = WORK_H as usize;
        // the areas of the pixels, at least a pixel of the picture
        let area = |start: f32, len: f32, steps: usize, limit: usize, i: usize| {
            let at = |k: usize| {
                let v = rounded(start + len * k as f32 / steps as f32).max(0.0) as usize;
                v.min(limit)
            };
            let from = at(i).min(limit - 1);
            (from, at(i + 1).max(from + 1))
        };
        let raw_cols: [(usize, usize); W] = std::array::from_fn(|i| area(x, w, W, self.width, i));
        let rows: [(usize, usize); H] = std::array::from_fn(|i| area(y, h, H, self.height, i));
        // the sums of the rows of an area, at each side of the columns
        let mut sides = [0usize; W * 2];
        for (i, &(x0, x1)) in raw_cols.iter().enumerate() {
            sides[i * 2] = x0;
            sides[i * 2 + 1] = x1;
        }
        sides.sort_unstable();
        let mut n_sides = 0usize;
        for i in 0..sides.len() {
            if n_sides == 0 || sides[i] != sides[n_sides - 1] {
                sides[n_sides] = sides[i];
                n_sides += 1;
            }
        }
        let sides = &sides[..n_sides];
        let side = |x: usize| sides.binary_search(&x).unwrap_or_default();
        let columns: [(usize, usize, usize); W] = std::array::from_fn(|i| {
            let (x0, x1) = raw_cols[i];
            (side(x0), side(x1), x1 - x0)
        });
        let mut sums = [[0u32; 3]; W * 2];
        let sums = &mut sums[..sides.len()];
        let stride = self.width + 1;
        let mut dst = 0usize;
        for &(y0, y1) in &rows {
            let (top, bottom) = (&self.sums[y0 * stride..], &self.sums[y1 * stride..]);
            for (sum, &x) in sums.iter_mut().zip(sides) {
                // the sums of large pictures overflow, but their differences are right
                *sum = [0, 1, 2].map(|c| bottom[x][c].wrapping_sub(top[x][c]));
            }
            for &(left, right, width) in &columns {
                let n = (width * (y1 - y0)) as u32;
                // the rounded average: (sum + n / 2) / n, without integer divisions (exact:
                // the quotient is at least 0.5 / n from a whole number)
                let inverse = 1.0 / n as f32;
                for c in 0..3 {
                    let v = sums[right][c].wrapping_sub(sums[left][c]);
                    out[dst + c] = (((v + n / 2) as f32 + 0.5) * inverse) as u8;
                }
                dst += 3;
            }
        }
    }

    #[cfg(test)]
    fn crop_turned(&self, x: f32, y: f32, w: f32, h: f32, degrees: f32) -> RgbImage {
        let mut out = vec![0u8; (WORK_W * WORK_H * 3) as usize];
        self.crop_turned_into(x, y, w, h, degrees, (&mut out[..]).try_into().unwrap());
        RgbImage::from_raw(WORK_W, WORK_H, out).unwrap_or_default()
    }

    /// Like [`Self::crop_upright_into`], for a rectangle turned clockwise by some degrees about its
    /// center (each pixel is the average of an upright area: for small turns, about the same).
    fn crop_turned_into(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        degrees: f32,
        out: &mut [u8; (WORK_W * WORK_H * 3) as usize],
    ) {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let (cell_w, cell_h) = (w / WORK_W as f32, h / WORK_H as f32);
        // the area around a point, at least a pixel of the picture
        let span = |at: f32, len: f32, limit: usize| {
            let from = (rounded(at - len / 2.0).max(0.0) as usize).min(limit - 1);
            let to = (rounded(at + len / 2.0).max(0.0) as usize).clamp(from + 1, limit);
            (from, to)
        };
        let stride = self.width + 1;
        let sum = |x: usize, y: usize| self.sums[y * stride + x];
        let mut dst = 0usize;
        for row in 0..WORK_H {
            let v = (row as f32 + 0.5) * cell_h - h / 2.0;
            for column in 0..WORK_W {
                let u = (column as f32 + 0.5) * cell_w - w / 2.0;
                let (px, py) = (cx + u * cos - v * sin, cy + u * sin + v * cos);
                let (x0, x1) = span(px, cell_w, self.width);
                let (y0, y1) = span(py, cell_h, self.height);
                let n = ((x1 - x0) * (y1 - y0)) as u32;
                for c in 0..3 {
                    let v = sum(x1, y1)[c]
                        .wrapping_sub(sum(x0, y1)[c])
                        .wrapping_sub(sum(x1, y0)[c])
                        .wrapping_add(sum(x0, y0)[c]);
                    out[dst + c] = ((v + n / 2) / n) as u8;
                }
                dst += 3;
            }
        }
    }

    /// Writes the light of the `48 x 36` artwork samples into `out` without heap allocation.
    pub(crate) fn light_art_into(&self, r: &Rect, part: [f32; 4], out: &mut [f32; 48 * 36]) {
        self.light_into::<48>(r, 0.0, part, 36, out);
    }

    /// The light of `COLS` x `rows` cells of a part of a rectangle (`part`: left, top, width,
    /// height, in fractions of the rectangle), row by row, each cell the average of an upright
    /// area. When the sides of the rectangle lean, what is lower by a pixel is `lean` pixels more
    /// to the right. (What can be is done for all the cells of a row at once:
    /// most of the time to read a picture is spent here.)
    pub(crate) fn light_into<const COLS: usize>(
        &self,
        r: &Rect,
        lean: f32,
        part: [f32; 4],
        rows: usize,
        out: &mut [f32],
    ) {
        let (cell_w, cell_h) = (r.w * part[2] / COLS as f32, r.h * part[3] / rows as f32);
        let (half_w, half_h) = (cell_w / 2.0, cell_h / 2.0);
        // the pixels of the areas around some points, at least one
        let spans = |at: &[f32; COLS], half: f32, limit: usize| {
            let most = limit as f32;
            let mut from = [0u32; COLS];
            let mut to = [0u32; COLS];
            for ((from, to), at) in from.iter_mut().zip(&mut to).zip(at) {
                *from = clamped(rounded(at - half), most - 1.0) as u32;
                *to = (clamped(rounded(at + half), most) as u32).max(*from + 1);
            }
            (from, to)
        };
        let stride = self.width + 1;
        let left = r.w * part[0] - r.w / 2.0;
        let us: [f32; COLS] = std::array::from_fn(|c| left + (c as f32 + 0.5) * cell_w);
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let top = r.h * part[1] - r.h / 2.0;
        let mut sums = [0u32; COLS];
        let mut areas = [0u32; COLS];
        if r.a == 0.0 && lean == 0.0 {
            let (x0, x1) = spans(&us.map(|u| cx + u), half_w, self.width);
            // the light of the cells over a row of the picture
            let over = |y: usize| -> [u32; COLS] {
                let row = &self.light[y * stride..(y + 1) * stride];
                std::array::from_fn(|c| row[x1[c] as usize].wrapping_sub(row[x0[c] as usize]))
            };
            let (mut last, mut below) = (usize::MAX, [0u32; COLS]);
            for (row, out) in out.as_chunks_mut::<COLS>().0.iter_mut().enumerate() {
                let y = cy + top + (row as f32 + 0.5) * cell_h;
                let y0 = clamped(rounded(y - half_h), self.height as f32 - 1.0) as usize;
                let y1 = (clamped(rounded(y + half_h), self.height as f32) as usize).max(y0 + 1);
                // (the rows are next to each other)
                let above = if y0 == last { below } else { over(y0) };
                (last, below) = (y1, over(y1));
                for c in 0..COLS {
                    sums[c] = below[c].wrapping_sub(above[c]);
                }
                for c in 0..COLS {
                    areas[c] = (x1[c] - x0[c]) * (y1 - y0) as u32;
                }
                averages(&sums, &areas, out);
            }
            return;
        }
        let (sin, cos) = r.a.to_radians().sin_cos();
        for (row, out) in out.as_chunks_mut::<COLS>().0.iter_mut().enumerate() {
            let v = top + (row as f32 + 0.5) * cell_h;
            let us = us.map(|u| u + lean * v);
            let (x0, x1) = spans(&us.map(|u| cx + u * cos - v * sin), half_w, self.width);
            let (y0, y1) = spans(&us.map(|u| cy + u * sin + v * cos), half_h, self.height);
            for c in 0..COLS {
                let (x0, x1) = (x0[c] as usize, x1[c] as usize);
                let (above, below) = (y0[c] as usize * stride, y1[c] as usize * stride);
                sums[c] = (self.light[below + x1].wrapping_sub(self.light[below + x0]))
                    .wrapping_sub(self.light[above + x1].wrapping_sub(self.light[above + x0]));
            }
            for c in 0..COLS {
                areas[c] = (x1[c] - x0[c]) * (y1[c] - y0[c]);
            }
            averages(&sums, &areas, out);
        }
    }
}

/// A value from 0 to `most`.
#[inline(always)]
fn clamped(v: f32, most: f32) -> f32 {
    let v = if v > 0.0 { v } else { 0.0 };
    if v < most { v } else { most }
}

#[inline(always)]
fn averages<const N: usize>(sums: &[u32; N], areas: &[u32; N], out: &mut [f32; N]) {
    for ((out, sum), area) in out.iter_mut().zip(sums).zip(areas) {
        *out = *sum as f32 / (*area as f32 * 1000.0);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A picture with details at every scale.
    pub fn pattern(w: u32, h: u32) -> RgbImage {
        RgbImage::from_fn(w, h, |x, y| {
            let v = |a: u32, b: u32, c: u32| ((x * a + y * b + (x * y) / c) % 256) as u8;
            image::Rgb([v(3, 7, 5), v(11, 2, 13), v(5, 5, 3)])
        })
    }

    #[test]
    fn crop_rounds_like_integers() {
        let img = pattern(1600, 1200);
        let integral = Integral::new(&img);
        for (x, y, w, h) in [
            (0.0, 0.0, 1600.0, 1200.0),
            (13.4, 7.7, 123.0, 171.5),
            (900.0, 30.0, 40.0, 20.0),
        ] {
            let crop = integral.crop_upright(x, y, w, h);
            // the average of each area, rounded with integers
            let bounds = |start: f32, len: f32, steps: u32| -> Vec<u32> {
                (0..=steps)
                    .map(|i| (start + len * i as f32 / steps as f32).round() as u32)
                    .collect()
            };
            let (xs, ys) = (bounds(x, w, WORK_W), bounds(y, h, WORK_H));
            for (ox, oy, p) in crop.enumerate_pixels() {
                let (x0, x1) = (
                    xs[ox as usize],
                    xs[ox as usize + 1].max(xs[ox as usize] + 1),
                );
                let (y0, y1) = (
                    ys[oy as usize],
                    ys[oy as usize + 1].max(ys[oy as usize] + 1),
                );
                let n = (x1 - x0) * (y1 - y0);
                let expected: [u8; 3] = std::array::from_fn(|c| {
                    let sum: u32 = (y0..y1)
                        .flat_map(|py| (x0..x1).map(move |px| (px, py)))
                        .map(|(px, py)| img.get_pixel(px, py).0[c] as u32)
                        .sum();
                    ((sum + n / 2) / n) as u8
                });
                assert_eq!(p.0, expected, "{ox},{oy}");
            }
        }
    }

    #[test]
    fn crop_averages_areas() {
        let img = RgbImage::from_fn(136, 192, |x, _| {
            image::Rgb(if x % 2 == 0 {
                [0, 0, 0]
            } else {
                [200, 100, 50]
            })
        });
        let crop = Integral::new(&img).crop_upright(0.0, 0.0, 136.0, 192.0);
        assert_eq!(crop.dimensions(), (WORK_W, WORK_H));
        assert!(crop.pixels().all(|p| p.0 == [100, 50, 25]));
    }

    #[test]
    fn turned_crop_is_a_crop_when_upright() {
        let img = RgbImage::from_fn(300, 400, |x, y| {
            image::Rgb([(x * 7 + y * 3) as u8, (x * y) as u8, (x ^ y) as u8])
        });
        let integral = Integral::new(&img);
        // cells of 2 x 2 pixels
        assert_eq!(
            integral.crop_turned(20.0, 30.0, 136.0, 192.0, 0.0),
            integral.crop_upright(20.0, 30.0, 136.0, 192.0)
        );
        // a half turn: the same pixels, the other way around
        let turned = integral.crop_turned(20.0, 30.0, 136.0, 192.0, 180.0);
        let crop = integral.crop_upright(20.0, 30.0, 136.0, 192.0);
        assert!(
            crop.enumerate_pixels()
                .all(|(x, y, p)| turned.get_pixel(WORK_W - 1 - x, WORK_H - 1 - y) == p)
        );
    }
}
