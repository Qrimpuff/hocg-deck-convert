//! Outlines of cards at any angle, by the lines of their four sides.
//!
//! [`crate::edges`] finds the cards that are about straight. This looks for lines all around a card
//! whichever way it is turned, in a small copy of the picture turned a bit at a time, then moves
//! each side to the line closest to it: from an angle, the sides of a card are not parallel.

use crate::quad::Quad;
use crate::rect::Rect;
use image::RgbImage;
use image::imageops::{FilterType, resize};
use std::collections::HashSet;

/// The width of a card in the small copy of the picture.
const WIDTH: f32 = 40.0;
/// The turns looked at, in degrees: a card is as well found a quarter turn further.
const TURN: f32 = 6.0;
const TURNS: usize = 15;
/// The sizes looked for, in pixels of the small copy (from an angle, a card can look as wide as it
/// is tall).
const WIDTHS: [usize; 5] = [32, 36, 40, 44, 48];
const HEIGHTS: [usize; 6] = [40, 44, 49, 54, 59, 64];
const RATIOS: std::ops::RangeInclusive<f32> = 0.6..=1.0;
/// The difference of a color that makes a line.
const LINE: i16 = 18;
/// How far from a line a side can be at first.
const NEAR: usize = 2;
/// The part of a side that counts (the corners are round).
const CORNER: f32 = 0.1;
/// How much of each side must be near lines, and of the four together.
const LEAST: f32 = 0.5;
const LEAST_SUM: f32 = 2.8;
/// The steps between the places looked at, in pixels.
const STEP: usize = 3;
/// The ones kept at a turn, at most.
const MOST: usize = 500;
/// How far the ends of a side are moved to be on a line, and how far from each other.
const MOVED: i32 = 5;
const LEANING: i32 = 5;
const COARSE: i32 = 2;
/// An outline with its center this far from the one of a card known (in card sizes) is not another
/// one that can be recognized.
const ON_KNOWN: f32 = 0.3;
/// The samples along a side.
const SAMPLES: usize = 20;
/// How much of the sides must be exactly on lines.
const ON_LINES: f32 = 2.2;

/// Where a card could be.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Outline {
    /// (the card can be upside down)
    pub quad: Quad,
    /// how much the sides are on lines, from 0 to 4
    pub sides: f32,
}

/// Looks for the outlines, a turn at a time.
pub(crate) struct Outlines {
    small: RgbImage,
    scale: f32,
    /// how the color changes the most across and down each pixel of the small copy
    changes: Vec<[i16; 2]>,
    next: usize,
    found: Vec<Outline>,
    places: HashSet<[i32; 8]>,
}

impl Outlines {
    /// For cards about this wide.
    pub(crate) fn new(picture: &RgbImage, card: f32) -> Self {
        let scale = (WIDTH / card).min(1.0);
        let size = |side: u32| ((side as f32 * scale).round() as u32).max(3);
        let (w, h) = (size(picture.width()), size(picture.height()));
        let small = resize(picture, w, h, FilterType::Triangle);
        let changes = changes(&small);
        Self {
            small,
            scale,
            changes,
            next: 0,
            found: vec![],
            places: HashSet::new(),
        }
    }

    /// Does a step, with the cards already known. Returns `true` when it is done.
    pub(crate) fn step(&mut self, known: &[Rect]) -> bool {
        if self.next < TURNS {
            self.look(self.next as f32 * TURN - 45.0, known);
            self.next += 1;
        }
        self.next == TURNS
    }

    pub(crate) fn progress(&self) -> f32 {
        self.next as f32 / TURNS as f32
    }

    /// In the picture, the ones the most on lines first.
    pub(crate) fn finish(mut self) -> Vec<Outline> {
        self.found.sort_by(|a, b| b.sides.total_cmp(&a.sides));
        (self.found.into_iter())
            .map(|o| Outline {
                quad: o.quad.scaled(1.0 / self.scale),
                ..o
            })
            .collect()
    }

    fn look(&mut self, turn: f32, known: &[Rect]) {
        let (w, h) = (self.small.width() as f32, self.small.height() as f32);
        let (sin, cos) = turn.to_radians().sin_cos();
        let (tw, th) = (
            (w * cos.abs() + h * sin.abs()) as usize + 4,
            (w * sin.abs() + h * cos.abs()) as usize + 4,
        );
        let back = |x: f32, y: f32| {
            let (u, v) = (x - tw as f32 / 2.0, y - th as f32 / 2.0);
            (u * cos - v * sin + w / 2.0, u * sin + v * cos + h / 2.0)
        };
        // the lines along the sides (across, down), in the picture turned the other way
        let (sw, sh) = (w as usize, h as usize);
        let mut lines = [vec![0u8; tw * th], vec![0u8; tw * th]];
        let (sin_, cos_) = ((sin * 256.0) as i32, (cos * 256.0) as i32);
        for y in 0..th {
            for x in 0..tw {
                let (px, py) = back(x as f32 + 0.5, y as f32 + 0.5);
                if px < 0.0 || py < 0.0 || px >= w || py >= h {
                    continue;
                }
                let [gx, gy] =
                    self.changes[(py as usize).min(sh - 1) * sw + (px as usize).min(sw - 1)];
                let (gx, gy) = (i32::from(gx), i32::from(gy));
                let across = ((gx * cos_ + gy * sin_) >> 8).abs();
                let down = ((gy * cos_ - gx * sin_) >> 8).abs();
                lines[0][y * tw + x] = u8::from(across >= i32::from(LINE) && across >= down);
                lines[1][y * tw + x] = u8::from(down >= i32::from(LINE) && down >= across);
            }
        }
        let sums = Sums::new(&lines, tw, th);
        // (the center of each card known, its size, and how it is turned)
        let known: Vec<_> = (known.iter())
            .map(|r| {
                let (sin, cos) = (r.a).to_radians().sin_cos();
                let (x, y) = r.at(0.0, 0.0);
                let part = ON_KNOWN * self.scale;
                (
                    (x * self.scale, y * self.scale),
                    (r.w * part, r.h * part),
                    (sin, cos),
                )
            })
            .collect();
        let is_known = |(x, y): (f32, f32)| {
            known.iter().any(|((cx, cy), (w, h), (sin, cos))| {
                let (dx, dy) = (x - cx, y - cy);
                (dx * cos + dy * sin).abs() <= *w && (dy * cos - dx * sin).abs() <= *h
            })
        };
        let mut found = vec![];
        for is_sideways in [false, true] {
            for wide in WIDTHS {
                for tall in HEIGHTS {
                    if !RATIOS.contains(&(wide as f32 / tall as f32)) {
                        continue;
                    }
                    let size = if is_sideways {
                        (tall, wide)
                    } else {
                        (wide, tall)
                    };
                    sums.each(size, |x, y, sides| {
                        let (w, h) = (size.0 as f32, size.1 as f32);
                        if !is_known(back(x as f32 + w / 2.0, y as f32 + h / 2.0)) {
                            found.push((sides, x, y, size, is_sideways));
                        }
                    });
                }
            }
        }
        found.sort_by(|a, b| b.0.total_cmp(&a.0));
        found.truncate(MOST);
        for (_, x, y, (w, h), is_sideways) in found {
            let (x0, y0, x1, y1) = (x as f32, y as f32, (x + w) as f32, (y + h) as f32);
            let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
            let corners = if is_sideways {
                // (the top of the card is at the right)
                [corners[1], corners[2], corners[3], corners[0]]
            } else {
                corners
            };
            let Some(outline) = self.moved(Quad(corners.map(|(x, y)| back(x + 0.5, y + 0.5))))
            else {
                continue;
            };
            let place = outline.quad.0.map(|(x, y)| [x, y]);
            let place = place.as_flattened();
            if (self.places).insert(std::array::from_fn(|i| (place[i] / 2.0).round() as i32)) {
                self.found.push(outline);
            }
        }
    }

    /// With each side moved to where it is the most on a line.
    fn moved(&self, quad: Quad) -> Option<Outline> {
        let mut sides = 0.0;
        // (each is a point and a direction)
        let mut lines = [((0.0, 0.0), (0.0, 0.0)); 4];
        for (i, line) in lines.iter_mut().enumerate() {
            let (p, q) = (quad.0[i], quad.0[(i + 1) % 4]);
            let (dx, dy) = (q.0 - p.0, q.1 - p.1);
            let long = dx.hypot(dy);
            let out = (dy / long, -dx / long);
            let mut best = (f32::MIN, 0, 0);
            let mut look = |a: i32, b: i32| {
                if a.abs().max(b.abs()) > MOVED || (a - b).abs() > LEANING {
                    return;
                }
                let on = self.on_line(p, q, out, (a as f32, b as f32));
                let score = on - 0.01 * (a.abs() + b.abs()) as f32;
                if score > best.0 {
                    best = (score, a, b);
                }
            };
            let coarse = || (-MOVED / COARSE..=MOVED / COARSE).map(|v| v * COARSE);
            for a in coarse() {
                for b in coarse() {
                    look(a, b);
                }
            }
            let (_, about_a, about_b) = best;
            let mut look = |a: i32, b: i32| {
                if (a, b) == (about_a, about_b) || a.abs().max(b.abs()) > MOVED {
                    return;
                }
                let on = self.on_line(p, q, out, (a as f32, b as f32));
                let score = on - 0.01 * (a.abs() + b.abs()) as f32;
                if score > best.0 {
                    best = (score, a, b);
                }
            };
            for a in about_a - 1..=about_a + 1 {
                for b in about_b - 1..=about_b + 1 {
                    look(a, b);
                }
            }
            let (_, a, b) = best;
            sides += self.on_line(p, q, out, (a as f32, b as f32));
            let p = (p.0 + out.0 * a as f32, p.1 + out.1 * a as f32);
            let q = (q.0 + out.0 * b as f32, q.1 + out.1 * b as f32);
            *line = (p, (q.0 - p.0, q.1 - p.1));
        }
        if sides < ON_LINES {
            return None;
        }
        // the corners are where the sides cross
        let cross = |((x, y), (dx, dy)): ((f32, f32), (f32, f32)), ((u, v), (du, dv))| {
            let t = ((u - x) * dv - (v - y) * du) / (dx * dv - dy * du);
            (x + t * dx, y + t * dy)
        };
        let corners = std::array::from_fn(|i| cross(lines[(i + 3) % 4], lines[i]));
        Some(Outline {
            quad: Quad(corners),
            sides,
        })
    }

    /// How much of a side is on a line, with its ends moved out.
    fn on_line(&self, p: (f32, f32), q: (f32, f32), out: (f32, f32), (a, b): (f32, f32)) -> f32 {
        let (w, h) = (self.small.width() as usize, self.small.height() as usize);
        let on = (0..SAMPLES).filter(|&i| {
            let t = CORNER + (1.0 - 2.0 * CORNER) * (i as f32 + 0.5) / SAMPLES as f32;
            let far = a + (b - a) * t;
            let x = p.0 + (q.0 - p.0) * t + out.0 * far;
            let y = p.1 + (q.1 - p.1) * t + out.1 * far;
            if x < 0.0 || y < 0.0 || x as usize >= w || y as usize >= h {
                return false;
            }
            let [gx, gy] = self.changes[y as usize * w + x as usize];
            (f32::from(gx) * out.0 + f32::from(gy) * out.1).abs() >= f32::from(LINE)
        });
        on.count() as f32 / SAMPLES as f32
    }
}

/// How the color that changes the most does, across and down each pixel.
fn changes(img: &RgbImage) -> Vec<[i16; 2]> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let raw = img.as_raw();
    let mut changes = vec![[0; 2]; w * h];
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let i = y * w + x;
            let at = |i: usize, c: usize| i16::from(raw[i * 3 + c]);
            let change = |c: usize| [at(i + 1, c) - at(i - 1, c), at(i + w, c) - at(i - w, c)];
            changes[i] = [0, 1, 2]
                .map(change)
                .into_iter()
                .max_by_key(|[x, y]| x.abs().max(y.abs()))
                .unwrap_or_default();
        }
    }
    changes
}

/// How many pixels near lines there are above, and at the left of each.
struct Sums {
    width: usize,
    height: usize,
    down: Vec<u16>,
    across: Vec<u16>,
}

/// A side all near lines.
const WHOLE: u16 = 1024;

impl Sums {
    fn new([vertical, horizontal]: &[Vec<u8>; 2], width: usize, height: usize) -> Self {
        let mut down = vec![0u16; width * (height + 1)];
        let mut across = vec![0u16; (width + 1) * height];
        for y in 0..height {
            let row = &vertical[y * width..(y + 1) * width];
            for x in 0..width {
                let near = &row[x.saturating_sub(NEAR)..(x + NEAR + 1).min(width)];
                let on = near.iter().fold(0, |on, v| on | v);
                down[(y + 1) * width + x] = down[y * width + x] + u16::from(on);
            }
            let (from, to) = (y.saturating_sub(NEAR), (y + NEAR + 1).min(height));
            let mut sum = 0;
            for x in 0..width {
                let on = (from..to).fold(0, |on, y| on | horizontal[y * width + x]);
                sum += u16::from(on);
                across[y * (width + 1) + x + 1] = sum;
            }
        }
        Self {
            width,
            height,
            down,
            across,
        }
    }

    /// Calls `f` with the places of a size that have lines near their four sides, and how much.
    fn each(&self, (cw, ch): (usize, usize), mut f: impl FnMut(usize, usize, f32)) {
        let (width, height) = (self.width, self.height);
        if width <= cw || height <= ch {
            return;
        }
        let [in_x, in_y] = [cw, ch].map(|side| (side as f32 * CORNER) as usize);
        let [long_x, long_y] = [cw - 2 * in_x, ch - 2 * in_y];
        let [mul_x, mul_y] = [long_x, long_y].map(|long| WHOLE / long as u16);
        let least = (LEAST * f32::from(WHOLE)) as u16;
        let n = width - cw;
        let mut sums = vec![0u16; n];
        for y in (0..height - ch).step_by(STEP) {
            let row = |y: usize, x: usize| &self.down[y * width + x..][..n];
            let (l0, l1) = (row(y + in_y, 0), row(y + in_y + long_y, 0));
            let (r0, r1) = (row(y + in_y, cw), row(y + in_y + long_y, cw));
            let row = |y: usize, x: usize| &self.across[y * (width + 1) + x..][..n];
            let (t0, t1) = (row(y, in_x), row(y, in_x + long_x));
            let (b0, b1) = (row(y + ch, in_x), row(y + ch, in_x + long_x));
            for i in 0..n {
                let left = (l1[i] - l0[i]) * mul_y;
                let right = (r1[i] - r0[i]) * mul_y;
                let top = (t1[i] - t0[i]) * mul_x;
                let bottom = (b1[i] - b0[i]) * mul_x;
                let all = left + right + top + bottom;
                let min = left.min(right).min(top).min(bottom);
                sums[i] = if min >= least { all } else { 0 };
            }
            for x in (0..n).step_by(STEP) {
                let sides = f32::from(sums[x]) / f32::from(WHOLE);
                if sides >= LEAST_SUM {
                    f(x, y, sides);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matcher::tests::blocks;
    use crate::quad::tests::{SEEN, on_table};

    #[test]
    fn the_sides_of_a_card_seen_from_an_angle_are_found() {
        let img = on_table(&blocks(120, 168, 1), SEEN, (300, 300));
        let mut outlines = Outlines::new(&img, 120.0);
        while !outlines.step(&[]) {}
        let outlines = outlines.finish();
        let off = |quad: &Quad| {
            // (whichever corner is the first one)
            let off = |turn: usize| {
                let far = (0..4).map(|i| {
                    let (a, b) = (quad.0[(i + turn) % 4], SEEN.0[i]);
                    (a.0 - b.0).hypot(a.1 - b.1)
                });
                far.fold(0.0, f32::max)
            };
            (0..4).map(off).fold(f32::MAX, f32::min)
        };
        let closest = outlines
            .iter()
            .map(|o| off(&o.quad))
            .fold(f32::MAX, f32::min);
        // (a pixel of the small copy is 3 of these)
        assert!(closest < 10.0, "{closest}");
    }

    #[test]
    fn there_is_nothing_where_a_card_is_known() {
        let card = Rect::upright(90.0, 60.0, 120.0, 168.0);
        let img = on_table(&blocks(120, 168, 1), Quad::of_rect(&card), (300, 300));
        let look = |known: &[Rect]| {
            let mut outlines = Outlines::new(&img, 120.0);
            while !outlines.step(known) {}
            let at = |o: &Outline| o.quad.rect().overlap_turned(&card) > 0.95;
            outlines.finish().iter().filter(|o| at(o)).count()
        };
        assert!(look(&[]) > 0);
        assert_eq!(look(&[card]), 0);
    }
}
