//! Card-aligned view around one side of a card, sampled lazily row by row.

use super::{BLOCKS, CARD_W, Card, FINE_SIDES, MAX_STRIP, PAD, REACH, SIDES};
use crate::rect::Rect;
use image::RgbImage;
use std::ops::Range;

/// The side of the card its copies stick out of.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

pub(super) const ALL_SIDES: [Side; 4] = [Side::Left, Side::Right, Side::Top, Side::Bottom];

/// A side of a card, turned a bit from its rectangle, where its copies are searched.
#[derive(Debug, Clone, Copy)]
pub(super) struct Place {
    pub card: usize,
    pub side: usize,
    pub turn: f32,
    pub fine: bool,
}

/// Another card's rectangle, with precomputed trig for fast rotated containment checks.
#[derive(Clone, Copy)]
struct OtherCard {
    cx: f32,
    cy: f32,
    cos: f32,
    sin: f32,
    half_w: f32,
    half_h: f32,
}

impl OtherCard {
    fn from_rect(o: &Rect) -> Self {
        let (sin, cos) = o.a.to_radians().sin_cos();
        Self {
            cx: o.x + o.w / 2.0,
            cy: o.y + o.h / 2.0,
            cos,
            sin,
            half_w: 0.5 * o.w,
            half_h: 0.5 * o.h,
        }
    }

    #[inline]
    fn local_abs(&self, x: f32, y: f32) -> (f32, f32) {
        let (dx, dy) = (x - self.cx, y - self.cy);
        (
            (dx * self.cos + dy * self.sin).abs(),
            (-dx * self.sin + dy * self.cos).abs(),
        )
    }

    /// Whether a point may be on the card, including its side sleeves.
    #[inline]
    fn may_contain(&self, x: f32, y: f32) -> bool {
        let (ax, ay) = self.local_abs(x, y);
        ax <= self.half_w * 1.05 && ay <= self.half_h
    }

    /// Whether a point is securely inside the interior of the card.
    #[inline]
    fn contains(&self, x: f32, y: f32) -> bool {
        let (ax, ay) = self.local_abs(x, y);
        ax <= self.half_w * 0.5 && ay <= self.half_h * 0.8
    }
}

/// The unit of the pixels in whole numbers.
pub(super) const FIXED: f32 = 16.0;

/// The picture around a side of a card: a row is parallel to the side, the next one is further
/// from the card. Rows are sampled lazily as the search steps outward.
pub(super) struct View<'a> {
    /// the side of the card, and its height
    pub on: Side,
    pub card_h: f32,
    /// the rows are half a pixel
    pub fine: bool,
    picture: &'a RgbImage,
    pixels: Vec<[f32; 3]>,
    /// the pixels in 1 / [`FIXED`], much faster to compare
    fixed: Vec<[i16; 3]>,
    luma: Vec<f32>,
    /// the pixels in the picture, and not on another card
    visible: Vec<bool>,
    pub cols: usize,
    /// how many rows have been sampled so far
    rows: usize,
    max_rows: usize,
    /// the first row out of the rectangle of the card
    pub side: i32,
    /// affine mapping from `(row, col)` to image coordinates `(x, y)`
    origin: (f32, f32),
    row_step: (f32, f32),
    col_step: (f32, f32),
    /// the 4 subsample offsets in image pixels (already shifted by `-0.5` for bilinear lookup)
    sub_offsets: [(f32, f32); 4],
    /// nearby other cards that might overlap this side's search area
    others: Vec<OtherCard>,
}

impl<'a> View<'a> {
    pub fn new(picture: &'a RgbImage, cards: &[Card], place: Place) -> Self {
        let Place {
            card,
            side,
            turn,
            fine,
        } = place;
        let step = if fine { 0.5 } else { 1.0 };
        let side = ALL_SIDES[side];
        let r = &cards[card].rect;
        let r = Rect {
            a: r.a + turn,
            ..*r
        };
        let px = r.w / CARD_W as f32;
        let (w, h) = (CARD_W as f32, (r.h / px).round());
        let (length, half) = match side {
            Side::Left | Side::Right => (h, w / 2.0),
            Side::Top | Side::Bottom => (w, h / 2.0),
        };
        let inner = MAX_STRIP as usize + 12;
        let (cols, max_rows) = (length as usize + 2 * PAD, inner + REACH);

        let (sin, cos) = r.a.to_radians().sin_cos();
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let at_uv = |u: f32, v: f32| (cx + (u * cos - v * sin) * px, cy + (u * sin + v * cos) * px);
        let vec_uv = |du: f32, dv: f32| ((du * cos - dv * sin) * px, (du * sin + dv * cos) * px);

        let out0 = half + (0.5 - inner as f32) * step;
        let along0 = 0.5 - PAD as f32 - length / 2.0;
        let (origin, row_step, col_step) = match side {
            Side::Left => (at_uv(-out0, along0), vec_uv(-step, 0.0), vec_uv(0.0, 1.0)),
            Side::Right => (at_uv(out0, along0), vec_uv(step, 0.0), vec_uv(0.0, 1.0)),
            Side::Top => (at_uv(along0, -out0), vec_uv(0.0, -step), vec_uv(1.0, 0.0)),
            Side::Bottom => (at_uv(along0, out0), vec_uv(0.0, step), vec_uv(1.0, 0.0)),
        };
        let sub_offsets = [(-0.3, -0.3), (0.3, -0.3), (-0.3, 0.3), (0.3, 0.3)].map(|(du, dv)| {
            let (ox, oy) = vec_uv(du, dv);
            (ox - 0.5, oy - 0.5)
        });

        // Pre-filter `others` to cards whose bounding circle intersects rows `inner..max_rows`.
        let corner = |row: usize, col: usize| {
            (
                origin.0 + row as f32 * row_step.0 + col as f32 * col_step.0,
                origin.1 + row as f32 * row_step.1 + col as f32 * col_step.1,
            )
        };
        let corners = [
            corner(inner, 0),
            corner(inner, cols),
            corner(max_rows, 0),
            corner(max_rows, cols),
        ];
        let min_x = corners.iter().map(|c| c.0).fold(f32::INFINITY, f32::min);
        let max_x = corners
            .iter()
            .map(|c| c.0)
            .fold(f32::NEG_INFINITY, f32::max);
        let min_y = corners.iter().map(|c| c.1).fold(f32::INFINITY, f32::min);
        let max_y = corners
            .iter()
            .map(|c| c.1)
            .fold(f32::NEG_INFINITY, f32::max);

        let others: Vec<OtherCard> = cards
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != card)
            .map(|(_, o)| OtherCard::from_rect(&o.seen))
            .filter(|o| {
                let rad = (o.half_w * 1.05).hypot(o.half_h);
                o.cx + rad >= min_x
                    && o.cx - rad <= max_x
                    && o.cy + rad >= min_y
                    && o.cy - rad <= max_y
            })
            .collect();

        let max_side = if fine {
            FINE_SIDES[FINE_SIDES.len() - 1]
        } else {
            SIDES[SIDES.len() - 1]
        };
        let initial = (inner + max_side as usize + MAX_STRIP as usize + 1).min(max_rows);
        let mut view = Self {
            on: side,
            card_h: h,
            fine,
            picture,
            pixels: Vec::with_capacity(cols * initial),
            fixed: Vec::with_capacity(cols * initial),
            luma: Vec::with_capacity(cols * initial),
            visible: Vec::with_capacity(cols * initial),
            cols,
            rows: 0,
            max_rows,
            side: inner as i32,
            origin,
            row_step,
            col_step,
            sub_offsets,
            others,
        };
        view.ensure_rows(initial);
        view
    }

    pub fn ensure_rows(&mut self, target: usize) {
        let target = target.min(self.max_rows);
        if target <= self.rows {
            return;
        }
        let inner = self.side as usize;
        let cols = self.cols;
        let raw = self.picture.as_raw();
        let (pw, ph) = self.picture.dimensions();
        let (max_x, max_y) = (pw as f32 - 1.0, ph as f32 - 1.0);
        let stride = pw as usize * 3;

        self.pixels.resize(cols * target, [0.0; 3]);
        self.fixed.resize(cols * target, [0; 3]);
        self.luma.resize(cols * target, 0.0);
        self.visible.resize(cols * target, false);

        for row in self.rows..target {
            let mut x = self.origin.0 + row as f32 * self.row_step.0;
            let mut y = self.origin.1 + row as f32 * self.row_step.1;
            let check_others = row >= inner && !self.others.is_empty();
            let row_off = row * cols;
            for col in 0..cols {
                if (!check_others || !self.others.iter().any(|o| o.contains(x, y)))
                    && let Some(pixel) =
                        sample_fast(raw, stride, max_x, max_y, x, y, &self.sub_offsets)
                {
                    self.pixels[row_off + col] = pixel;
                    self.fixed[row_off + col] = pixel.map(|v| (v * FIXED + 0.5) as i16);
                    self.luma[row_off + col] =
                        0.299 * pixel[0] + 0.587 * pixel[1] + 0.114 * pixel[2];
                    self.visible[row_off + col] = true;
                }
                x += self.col_step.0;
                y += self.col_step.1;
            }
            // a row equal to the one before it is out of the photo (the sides of a photo are
            // extended when it is straightened)
            if row > 0 {
                let (before, this) = self.pixels[..(row + 1) * cols].split_at(row_off);
                let before = &before[(row - 1) * cols..];
                let changed: f32 = before
                    .iter()
                    .zip(this)
                    .map(|(a, b)| (a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs())
                    .sum();
                if changed < 0.05 * cols as f32 {
                    self.visible[row_off..row_off + cols].fill(false);
                }
            }
        }
        self.rows = target;
    }

    /// The light between pixels, if they are all visible.
    #[inline]
    pub fn light(&self, row: f32, col: f32) -> Option<f32> {
        if row < 0.0 || col < 0.0 {
            return None;
        }
        let (r, c) = (row as usize, col as usize);
        if r + 1 >= self.rows || c + 1 >= self.cols {
            return None;
        }
        let i0 = r * self.cols + c;
        let i1 = i0 + self.cols;
        let vis = &self.visible;
        if !(vis[i0] && vis[i0 + 1] && vis[i1] && vis[i1 + 1]) {
            return None;
        }
        let (fr, fc) = (row - r as f32, col - c as f32);
        let l = &self.luma;
        let r0 = l[i0] * (1.0 - fc) + l[i0 + 1] * fc;
        let r1 = l[i1] * (1.0 - fc) + l[i1 + 1] * fc;
        Some(r0 * (1.0 - fr) + r1 * fr)
    }

    /// Where a copy of the card of `rect` is, when it sticks out by `out` rows and is moved by
    /// `shift` along the side.
    pub fn card_rect(&self, rect: &Rect, turn: f32, out: i32, shift: i32) -> Rect {
        let out = out as f32;
        let shift = shift as f32;
        let x = out * self.row_step.0 + shift * self.col_step.0;
        let y = out * self.row_step.1 + shift * self.col_step.1;
        Rect {
            x: rect.x + x,
            y: rect.y + y,
            a: rect.a + turn,
            ..*rect
        }
    }

    /// Samples the rows up to `width` after an edge.
    pub fn ensure_past(&mut self, edge: &[i32; BLOCKS], width: i32) {
        let max_edge = edge.iter().copied().max().unwrap_or(0);
        self.ensure_rows((self.side + max_edge + width + 1).max(0) as usize);
    }

    /// Whether a block of a row may be under another card.
    #[inline]
    pub fn maybe_covered(&self, row: i32, b: usize) -> bool {
        let (c0, c1) = self.block(b);
        let col = (c0 + c1) as f32 / 2.0;
        let x = self.origin.0 + row as f32 * self.row_step.0 + col * self.col_step.0;
        let y = self.origin.1 + row as f32 * self.row_step.1 + col * self.col_step.1;
        self.others.iter().any(|o| o.may_contain(x, y))
    }

    /// The columns of a block.
    #[inline]
    pub fn block(&self, b: usize) -> (usize, usize) {
        let length = self.cols - 2 * PAD - 4;
        let at = |b: usize| PAD + 2 + length * b / BLOCKS;
        (at(b), at(b + 1))
    }

    /// The pixels of a row, if they are all visible.
    #[inline]
    pub fn row(&self, row: i32, from: usize, to: usize) -> Option<&[[f32; 3]]> {
        self.visible_part(row, from, to)
            .map(|part| &self.pixels[part])
    }

    /// The same in 1 / [`FIXED`].
    #[inline]
    pub fn fixed_row(&self, row: i32, from: usize, to: usize) -> Option<&[[i16; 3]]> {
        self.visible_part(row, from, to)
            .map(|part| &self.fixed[part])
    }

    /// The rows from one, visible or not.
    #[inline]
    pub fn fixed_rows(
        &self,
        row: i32,
        from: usize,
        to: usize,
    ) -> impl Iterator<Item = &[[i16; 3]]> {
        let start = (row.max(0) as usize * self.cols).min(self.fixed.len());
        (self.fixed[start..].chunks_exact(self.cols)).map(move |row| &row[from..to])
    }

    #[inline]
    fn visible_part(&self, row: i32, from: usize, to: usize) -> Option<Range<usize>> {
        let row = usize::try_from(row).ok()?;
        if row >= self.rows {
            return None;
        }
        let start = row * self.cols;
        let visible = self.visible.get(start + from..start + to)?;
        (visible.iter().all(|&v| v)).then_some(start + from..start + to)
    }
}

/// The average color of a card pixel using 4 bilinear subsamples from a raw RGB buffer.
#[inline]
fn sample_fast(
    raw: &[u8],
    stride: usize,
    max_x: f32,
    max_y: f32,
    cx: f32,
    cy: f32,
    sub_offsets: &[(f32, f32); 4],
) -> Option<[f32; 3]> {
    let mut sum = [0.0f32; 3];
    for &(ox, oy) in sub_offsets {
        let x = cx + ox;
        let y = cy + oy;
        if x < 0.0 || y < 0.0 || x >= max_x || y >= max_y {
            return None;
        }
        let x0 = x as usize;
        let y0 = y as usize;
        let fx = x - x0 as f32;
        let fy = y - y0 as f32;
        let w00 = (1.0 - fx) * (1.0 - fy);
        let w10 = fx * (1.0 - fy);
        let w01 = (1.0 - fx) * fy;
        let w11 = fx * fy;
        let i00 = y0 * stride + x0 * 3;
        let i10 = i00 + 3;
        let i01 = i00 + stride;
        let i11 = i01 + 3;
        for k in 0..3 {
            sum[k] += raw[i00 + k] as f32 * w00
                + raw[i10 + k] as f32 * w10
                + raw[i01 + k] as f32 * w01
                + raw[i11 + k] as f32 * w11;
        }
    }
    sum[0] *= 0.25;
    sum[1] *= 0.25;
    sum[2] *= 0.25;
    // (black is out of the photo)
    (sum != [0.0; 3]).then_some(sum)
}
