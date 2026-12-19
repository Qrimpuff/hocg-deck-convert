//! What is around a card of a photo, straightened like the card: searches its copies at any
//! place and angle, and the ones that only show their sleeve.

use crate::rect::Rect;
use image::RgbImage;

/// Size of a card here.
const CARD_W: i32 = 80;
const CARD_H: i32 = 112;
/// How far around the card is seen.
const MARGIN: i32 = 70;
const COLS: usize = (CARD_W + 2 * MARGIN) as usize;
const ROWS: usize = (CARD_H + 2 * MARGIN) as usize;

/// Cards are compared in this many blocks (across, down).
const BLOCKS: (i32, i32) = (8, 8);
const TOTAL_BLOCKS: usize = (BLOCKS.0 * BLOCKS.1) as usize;
/// How much of a block must be seen, and how many blocks.
const SEEN: f32 = 0.4;
const MIN_BLOCKS: usize = 6;
/// Noise of a photo: blocks with less contrast than this can't match well.
const NOISE: f32 = 60.0;
/// Copies have about the same colors.
const OTHER_COLOR: f32 = 40.0;

/// How surely a copy must match, and how many blocks of it must be seen, to be one wherever it
/// is. (the other things around a card are under 3.5)
const ANYWHERE: f32 = 4.2;
const ANYWHERE_BLOCKS: usize = 12;
const MAX_COPIES: usize = 9;
/// How surely the copies of a fan must match.
const IN_FAN: f32 = 1.5;
/// The angles tried for a card, from the one of its rectangle.
pub const ANGLES: [f32; 5] = [0.0, -3.0, 3.0, -6.0, 6.0];

/// How different the pixels of a plain sleeve are at most, and the ones of its edge at least.
const PLAIN: f32 = 9.0;
const LINE: f32 = 12.0;
/// How much of an edge between two sleeves must be seen, of the last one, and of the end of a
/// sleeve.
const SLEEVE_EDGE: f32 = 0.28;
const LAST_EDGE: f32 = 0.4;
const SLEEVE_END: f32 = 0.7;

/// Where the center of a copy is from the one of the card, and its angle.
#[derive(Debug, Clone, Copy, Default)]
struct Pose {
    x: f32,
    y: f32,
    a: f32,
}

impl Pose {
    fn turned(a: f32) -> Self {
        Self {
            a,
            ..Self::default()
        }
    }

    /// A point of the copy, from its center.
    #[inline]
    fn at(&self, (sin, cos): (f32, f32), u: f32, v: f32) -> (f32, f32) {
        (self.x + u * cos - v * sin, self.y + u * sin + v * cos)
    }

    /// Whether a point is under the card (or its sleeve).
    #[inline]
    fn covers(&self, (sin, cos): (f32, f32), (u, v): (f32, f32)) -> bool {
        let (dx, dy) = (u - self.x, v - self.y);
        (dx * cos + dy * sin).abs() <= CARD_W as f32 / 2.0 + 1.5
            && (-dx * sin + dy * cos).abs() <= CARD_H as f32 / 2.0 + 1.5
    }

    #[inline]
    fn sin_cos(&self) -> (f32, f32) {
        self.a.to_radians().sin_cos()
    }
}

/// How well what is seen of a copy matches.
#[derive(Debug, Clone, Copy)]
struct Fit {
    pose: Pose,
    blocks: usize,
    /// more when more is seen
    certainty: f32,
}

fn surest(fits: impl Iterator<Item = Fit>) -> Option<Fit> {
    fits.max_by(|a, b| a.certainty.total_cmp(&b.certainty))
}

/// Sums of the pixels of a block, of the card (a) and of a copy (b).
#[derive(Clone, Copy, Default)]
struct Block {
    n: f32,
    a: [f32; 3],
    b: [f32; 3],
    squares: f32,
    ab: f32,
}

/// The edge of a sleeve: how far it is from the center of the card, how much farther it is at
/// the bottom than at the top, and how much of it is seen.
#[derive(Debug, Clone, Copy)]
struct Edge {
    out: f32,
    slant: f32,
    seen: f32,
}

impl Edge {
    #[inline]
    fn at(&self, v: f32) -> f32 {
        self.out + self.slant * v / CARD_H as f32
    }
}

/// The steps of a search: between the places, the angles and how many, and between the pixels.
struct Steps {
    place: i32,
    reach: i32,
    angle: f32,
    angles: i32,
    pixel: i32,
}

/// Around a fan, where copies are close to each other.
const FAN: Steps = Steps {
    place: 3,
    reach: 36,
    angle: 2.5,
    angles: 7,
    pixel: 3,
};
/// Anywhere, for copies that are mostly seen.
const WIDE: Steps = Steps {
    place: 4,
    reach: 64,
    angle: 4.0,
    angles: 5,
    pixel: 4,
};

#[derive(Clone, Copy)]
struct Neighbor {
    cx: f32,
    cy: f32,
    sin: f32,
    cos: f32,
    hw: f32,
    hh: f32,
}

#[derive(Clone, Copy)]
struct ModelPoint {
    u: f32,
    v: f32,
    block: u8,
    a: [f32; 3],
    a_sq: f32,
}

struct ModelGrid {
    over_buf: [(Pose, (f32, f32)); MAX_COPIES + 1],
    over_len: usize,
    points: Vec<ModelPoint>,
    needed: f32,
}

#[inline]
fn score_blocks(blocks: &[Block; TOTAL_BLOCKS], needed: f32, pose: Pose) -> Option<Fit> {
    let (mut common, mut contrast, mut color) = (0.0, 0.0, 0.0);
    let mut scores = [0.0f32; TOTAL_BLOCKS];
    let mut score_len = 0;
    for block in blocks.iter().filter(|b| b.n >= needed) {
        let inv_n = 1.0 / block.n;
        let (mut both, mut spread) = (block.ab * inv_n, block.squares * inv_n);
        for c in 0..3 {
            let (a, b) = (block.a[c] * inv_n, block.b[c] * inv_n);
            both -= a * b;
            spread -= a * a + b * b;
            color += (a - b).abs() / 3.0;
        }
        common += 2.0 * both;
        contrast += spread + NOISE;
        scores[score_len] = 2.0 * both / (spread + NOISE);
        score_len += 1;
    }
    if score_len < MIN_BLOCKS {
        return None;
    }
    scores[..score_len].sort_by(f32::total_cmp);
    let n = score_len as f32;
    let score = (common / contrast + scores[score_len / 4]) / 2.0;
    let other_color = (color / n - OTHER_COLOR).max(0.0) / 10.0;
    Some(Fit {
        pose,
        blocks: score_len,
        certainty: score.clamp(0.0, 0.99).atanh() * n.sqrt() - other_color,
    })
}

impl Neighbor {
    #[inline]
    fn covers(&self, x: f32, y: f32) -> bool {
        let (dx, dy) = (x - self.cx, y - self.cy);
        (dx * self.cos + dy * self.sin).abs() <= self.hw
            && (-dx * self.sin + dy * self.cos).abs() <= self.hh
    }
}

pub struct Around {
    pixels: Vec<[f32; 3]>,
    /// precomputed luma (`0.299*r + 0.587*g + 0.114*b`) for fast sleeve searches
    luma: Vec<f32>,
    /// the ones in the picture, and not on another card
    visible: Vec<bool>,
}

impl Around {
    /// Around a card of a picture, with the other ones. Only a part of the card can be `seen`.
    pub fn new(
        picture: &RgbImage,
        others: impl Iterator<Item = Rect>,
        card: Rect,
        seen: Rect,
    ) -> Self {
        let (across, down) = (card.w / CARD_W as f32, card.h / CARD_H as f32);
        let reach = (COLS as f32 * across).hypot(ROWS as f32 * down) / 2.0;
        let (cx, cy) = (card.x + card.w / 2.0, card.y + card.h / 2.0);
        let (sin, cos) = card.a.to_radians().sin_cos();

        let inside = |r: &Rect| {
            let (sin, cos) = r.a.to_radians().sin_cos();
            Neighbor {
                cx: r.x + r.w / 2.0,
                cy: r.y + r.h / 2.0,
                sin,
                cos,
                hw: r.w * 0.5,
                hh: r.h * 0.5,
            }
        };
        // (the pixels of the others over the card)
        let under = (seen != card).then(|| (inside(&card), inside(&seen)));
        let others: Vec<Neighbor> = others
            .filter_map(|r| {
                let (ocx, ocy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
                if (ocx - cx).hypot(ocy - cy) >= reach + r.w.hypot(r.h) / 2.0 {
                    return None;
                }
                let (osin, ocos) = r.a.to_radians().sin_cos();
                // (with the sleeves on their sides)
                Some(Neighbor {
                    cx: ocx,
                    cy: ocy,
                    sin: osin,
                    cos: ocos,
                    hw: r.w * 0.54,
                    hh: r.h * 0.49,
                })
            })
            .collect();

        let step_u = (across * cos, across * sin);
        let step_v = (-down * sin, down * cos);
        let u0 = 0.5 - COLS as f32 / 2.0;
        let v0 = 0.5 - ROWS as f32 / 2.0;
        let origin = (
            cx + u0 * step_u.0 + v0 * step_v.0,
            cy + u0 * step_u.1 + v0 * step_v.1,
        );
        let sub_offsets = [(-0.5, -0.5), (0.5, -0.5), (-0.5, 0.5), (0.5, 0.5)]
            .map(|(du, dv)| (du * step_u.0 + dv * step_v.0, du * step_u.1 + dv * step_v.1));

        let raw = picture.as_raw();
        let (pw, ph) = picture.dimensions();
        let (max_x, max_y) = (pw as f32 - 1.0, ph as f32 - 1.0);
        let stride = pw as usize * 3;

        let total = COLS * ROWS;
        let mut pixels = vec![[0.0; 3]; total];
        let mut luma = vec![0.0; total];
        let mut visible = vec![false; total];
        let has_others = !others.is_empty();

        for row in 0..ROWS {
            let mut x = origin.0 + row as f32 * step_v.0;
            let mut y = origin.1 + row as f32 * step_v.1;
            let row_off = row * COLS;
            for col in 0..COLS {
                let pixel = sample_quarters(raw, stride, max_x, max_y, x, y, &sub_offsets)
                    .unwrap_or_default();
                let idx = row_off + col;
                pixels[idx] = pixel;
                luma[idx] = 0.299 * pixel[0] + 0.587 * pixel[1] + 0.114 * pixel[2];
                // (black is out of the photo)
                visible[idx] = pixel[0] + pixel[1] + pixel[2] >= 1.0
                    && (!has_others || !others.iter().any(|o| o.covers(x, y)))
                    && !(under.as_ref())
                        .is_some_and(|(card, seen)| card.covers(x, y) && !seen.covers(x, y));
                x += step_u.0;
                y += step_u.1;
            }
            // a row equal to the one before it is out of the photo
            if row > 0 {
                let (before, this) = pixels[..(row + 1) * COLS].split_at(row_off);
                let before = &before[(row - 1) * COLS..];
                let changed: f32 = before
                    .iter()
                    .zip(this)
                    .map(|(a, b)| (a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs())
                    .sum();
                if changed < 0.05 * COLS as f32 {
                    visible[row_off..row_off + COLS].fill(false);
                }
            }
        }
        Self {
            pixels,
            luma,
            visible,
        }
    }

    /// The color at a point from the center of the card, if it can be seen.
    #[inline]
    fn at(&self, (u, v): (f32, f32)) -> Option<[f32; 3]> {
        let x = u + COLS as f32 / 2.0 - 0.5;
        let y = v + ROWS as f32 / 2.0 - 0.5;
        if x < 0.0 || y < 0.0 || x >= COLS as f32 - 1.0 || y >= ROWS as f32 - 1.0 {
            return None;
        }
        let x0 = x as usize;
        let y0 = y as usize;
        let i = y0 * COLS + x0;
        let vis = &self.visible;
        if !(vis[i] && vis[i + 1] && vis[i + COLS] && vis[i + COLS + 1]) {
            return None;
        }
        let fx = x - x0 as f32;
        let fy = y - y0 as f32;
        let w00 = (1.0 - fx) * (1.0 - fy);
        let w10 = fx * (1.0 - fy);
        let w01 = (1.0 - fx) * fy;
        let w11 = fx * fy;
        let a = self.pixels[i];
        let b = self.pixels[i + 1];
        let c = self.pixels[i + COLS];
        let d = self.pixels[i + COLS + 1];
        Some([
            a[0] * w00 + b[0] * w10 + c[0] * w01 + d[0] * w11,
            a[1] * w00 + b[1] * w10 + c[1] * w01 + d[1] * w11,
            a[2] * w00 + b[2] * w10 + c[2] * w01 + d[2] * w11,
        ])
    }

    /// Builds the pre-sampled model points and `over` sin/cos pairs shared across many `fit` calls.
    fn model_grid(&self, over: &[Pose], like: usize, step: i32) -> ModelGrid {
        let (block_w, block_h) = (CARD_W / BLOCKS.0, CARD_H / BLOCKS.1);
        let mut over_buf = [(Pose::default(), (0.0f32, 0.0f32)); MAX_COPIES + 1];
        let over_len = over.len();
        for (slot, &o) in over_buf.iter_mut().zip(over) {
            *slot = (o, o.sin_cos());
        }
        let over_turns = &over_buf[..over_len];
        let (model, model_turn) = over_turns[like];
        let step_f = step as f32;
        let (dx_mod, dy_mod) = (step_f * model_turn.1, step_f * model_turn.0);
        let u_start = 0.5 - CARD_W as f32 / 2.0;

        let cap = ((CARD_W / step + 1) * (CARD_H / step + 1)) as usize;
        let mut points = Vec::with_capacity(cap);
        for y in (0..CARD_H).step_by(step as usize) {
            let v = y as f32 + 0.5 - CARD_H as f32 / 2.0;
            let (mut mod_x, mut mod_y) = model.at(model_turn, u_start, v);
            let row_block = (y / block_h * BLOCKS.0) as usize;
            let mut u = u_start;
            for x in (0..CARD_W).step_by(step as usize) {
                let model_at = (mod_x, mod_y);
                mod_x += dx_mod;
                mod_y += dy_mod;
                let covered = over_turns[..like]
                    .iter()
                    .any(|(o, t)| o.covers(*t, model_at));
                if !covered && let Some(a) = self.at(model_at) {
                    points.push(ModelPoint {
                        u,
                        v,
                        block: (row_block + (x / block_w) as usize) as u8,
                        a,
                        a_sq: a[0] * a[0] + a[1] * a[1] + a[2] * a[2],
                    });
                }
                u += step_f;
            }
        }
        let needed = (block_w * block_h) as f32 / (step * step) as f32 * SEEN;
        ModelGrid {
            over_buf,
            over_len,
            points,
            needed,
        }
    }

    /// Evaluates a pose using pre-rotated model offsets `rotated` (`(rx, ry)` per model point).
    fn fit_rotated(&self, grid: &ModelGrid, rotated: &[(f32, f32)], pose: Pose) -> Option<Fit> {
        let over_turns = &grid.over_buf[..grid.over_len];
        let mut blocks = [Block::default(); TOTAL_BLOCKS];
        for (pt, &(rx, ry)) in grid.points.iter().zip(rotated) {
            let at = (pose.x + rx, pose.y + ry);
            if over_turns.iter().any(|(o, t)| o.covers(*t, at)) {
                continue;
            }
            let Some(b) = self.at(at) else {
                continue;
            };
            let block = &mut blocks[pt.block as usize];
            block.n += 1.0;
            let a = pt.a;
            block.a[0] += a[0];
            block.a[1] += a[1];
            block.a[2] += a[2];
            block.b[0] += b[0];
            block.b[1] += b[1];
            block.b[2] += b[2];
            block.squares += pt.a_sq + b[0] * b[0] + b[1] * b[1] + b[2] * b[2];
            block.ab += a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        }
        score_blocks(&blocks, grid.needed, pose)
    }

    /// Evaluates a pose using a precomputed `ModelGrid`.
    fn fit_with_grid(&self, grid: &ModelGrid, pose: Pose) -> Option<Fit> {
        let (sin, cos) = pose.sin_cos();
        let over_turns = &grid.over_buf[..grid.over_len];
        let mut blocks = [Block::default(); TOTAL_BLOCKS];
        for pt in &grid.points {
            let at = (
                pose.x + pt.u * cos - pt.v * sin,
                pose.y + pt.u * sin + pt.v * cos,
            );
            if over_turns.iter().any(|(o, t)| o.covers(*t, at)) {
                continue;
            }
            let Some(b) = self.at(at) else {
                continue;
            };
            let block = &mut blocks[pt.block as usize];
            block.n += 1.0;
            let a = pt.a;
            block.a[0] += a[0];
            block.a[1] += a[1];
            block.a[2] += a[2];
            block.b[0] += b[0];
            block.b[1] += b[1];
            block.b[2] += b[2];
            block.squares += pt.a_sq + b[0] * b[0] + b[1] * b[1] + b[2] * b[2];
            block.ab += a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        }
        score_blocks(&blocks, grid.needed, pose)
    }

    /// The places where a copy under the cards `over` it looks the most like one of them.
    fn copies(&self, over: &[Pose], like: usize, steps: &Steps) -> Vec<Fit> {
        let last = over[over.len() - 1];
        let places = || (-steps.reach..=steps.reach).step_by(steps.place as usize);
        let coarse = self.model_grid(over, like, steps.pixel);
        let mut rotated = vec![(0.0f32, 0.0f32); coarse.points.len()];
        let mut fits = vec![];
        for turn in -steps.angles..=steps.angles {
            let angle = last.a + turn as f32 * steps.angle;
            let (sin, cos) = angle.to_radians().sin_cos();
            for (slot, pt) in rotated.iter_mut().zip(&coarse.points) {
                *slot = (pt.u * cos - pt.v * sin, pt.u * sin + pt.v * cos);
            }
            for y in places() {
                for x in places() {
                    let pose = Pose {
                        x: last.x + x as f32,
                        y: last.y + y as f32,
                        a: angle,
                    };
                    if let Some(fit) = self.fit_rotated(&coarse, &rotated, pose)
                        && fit.certainty > 0.0
                    {
                        fits.push(fit);
                    }
                }
            }
        }
        fits.sort_by(|a, b| b.certainty.total_cmp(&a.certainty));
        let mut best: Vec<Fit> = Vec::with_capacity(12);
        for fit in fits {
            let is_close = |other: &Fit| {
                let (a, b) = (fit.pose, other.pose);
                (a.x - b.x).abs() + (a.y - b.y).abs() + (a.a - b.a).abs() <= 5.0
            };
            if !best.iter().any(is_close) {
                best.push(fit);
                if best.len() == 12 {
                    break;
                }
            }
        }
        if best.is_empty() {
            return vec![];
        }
        let fine = self.model_grid(over, like, 2);
        best.into_iter()
            .filter_map(|fit| self.refine(&fine, fit.pose))
            .collect()
    }

    fn refine(&self, fine: &ModelGrid, pose: Pose) -> Option<Fit> {
        let mut best = self.fit_with_grid(fine, pose);
        for step in [2.0, 1.0, 0.5] {
            for _ in 0..4 {
                let from = best.map_or(pose, |b| b.pose);
                let moves = (0..27).map(|i| [i % 3, i / 3 % 3, i / 9].map(|m| (m - 1) as f32));
                // (not all at once, and skip the unchanged center pose)
                let moves = moves.filter(|m| {
                    (m[0] != 0.0 || m[1] != 0.0 || m[2] != 0.0)
                        && (m[1] == 0.0 || m[0] == 0.0 && m[2] == 0.0)
                });
                let close = moves.filter_map(|[x, y, a]| {
                    let pose = Pose {
                        x: from.x + x * step,
                        y: from.y + y * step,
                        a: from.a + a * step,
                    };
                    self.fit_with_grid(fine, pose)
                });
                let next = surest(close);
                if next.is_none_or(|n| best.is_some_and(|b| n.certainty <= b.certainty)) {
                    break;
                }
                best = next;
            }
        }
        best
    }

    /// Counts the copies that can mostly be seen, on any side of the card and at any angle.
    pub fn anywhere(&self) -> u32 {
        let mut over = vec![Pose::default()];
        while over.len() <= MAX_COPIES {
            let copies = self.copies(&over, 0, &WIDE).into_iter();
            let seen = copies.filter(|c| c.blocks >= ANYWHERE_BLOCKS && c.certainty >= ANYWHERE);
            let Some(copy) = surest(seen) else {
                break;
            };
            over.push(copy.pose);
        }
        over.len() as u32 - 1
    }

    /// Counts the copies fanned under the card, turned by `angle` from its rectangle: each one
    /// looks like the card, or like the copy before it. Also returns how sure it is.
    pub fn fan(&self, angle: f32) -> (u32, f32) {
        let mut over = vec![Pose::turned(angle)];
        let mut sure = 0.0;
        while over.len() <= MAX_COPIES {
            let last = over[over.len() - 1];
            let first = over.get(1).copied();
            // (in the same direction)
            let follows = |pose: &Pose| {
                let (x, y) = (pose.x - last.x, pose.y - last.y);
                let is_along = |first: Pose| {
                    x * first.x + y * first.y >= 0.7 * x.hypot(y) * first.x.hypot(first.y)
                };
                x.hypot(y) >= 4.0 && first.is_none_or(is_along)
            };
            let mut copies = self.copies(&over, 0, &FAN);
            if over.len() > 1 {
                copies.extend(self.copies(&over, over.len() - 1, &FAN));
            }
            let copies = copies.into_iter().filter(|c| follows(&c.pose));
            let Some(copy) = surest(copies).filter(|c| c.certainty >= IN_FAN) else {
                break;
            };
            sure += copy.certainty - IN_FAN;
            over.push(copy.pose);
        }
        (over.len() as u32 - 1, sure)
    }

    /// Counts the copies of which only the plain back or border of their sleeves is seen, on the
    /// left and right sides. A table can be as plain: the edge of a sleeve on another one has the
    /// same color on both sides, and each one ends where a card does.
    pub fn sleeves(&self) -> u32 {
        [-1.0, 1.0]
            .map(|side| self.sleeves_on(side))
            .into_iter()
            .max()
            .unwrap_or(0)
    }

    #[inline]
    fn light(&self, side: f32, out: f32, v: f32) -> Option<f32> {
        let x = side * out + COLS as f32 / 2.0 - 0.5;
        let y = v + ROWS as f32 / 2.0 - 0.5;
        if x < 0.0 || y < 0.0 || x >= COLS as f32 - 1.0 || y >= ROWS as f32 - 1.0 {
            return None;
        }
        let x0 = x as usize;
        let y0 = y as usize;
        let i = y0 * COLS + x0;
        let vis = &self.visible;
        if !(vis[i] && vis[i + 1] && vis[i + COLS] && vis[i + COLS + 1]) {
            return None;
        }
        let fx = x - x0 as f32;
        let fy = y - y0 as f32;
        let l = &self.luma;
        Some(
            (l[i] * (1.0 - fx) + l[i + 1] * fx) * (1.0 - fy)
                + (l[i + COLS] * (1.0 - fx) + l[i + COLS + 1] * fx) * fy,
        )
    }

    fn sleeves_on(&self, side: f32) -> u32 {
        let border = CARD_W as f32 / 2.0;
        let mut next_to = [0.0f32; 81];
        let mut n = 0;
        for v in -40..=40 {
            if let Some(l) = self.light(side, border + 2.5, v as f32) {
                next_to[n] = l;
                n += 1;
            }
        }
        if n < 40 {
            return 0;
        }
        next_to[..n].sort_by(f32::total_cmp);
        let color = next_to[n / 2];

        let mut last = Edge {
            out: border,
            slant: 0.0,
            seen: 1.0,
        };
        let mut sleeves = 0;
        loop {
            // (the last one is on the table)
            let on_sleeve = self
                .sleeve_edge(side, last, color, true)
                .filter(|e| e.seen >= SLEEVE_EDGE);
            let edge = on_sleeve.or_else(|| self.sleeve_edge(side, last, color, false));
            let Some(edge) = edge.filter(|e| on_sleeve.is_some() || e.seen >= LAST_EDGE) else {
                return 0;
            };
            if !self.ends_like_a_card(side, last, edge) {
                return 0;
            }
            sleeves += 1;
            if on_sleeve.is_none() {
                return if sleeves > 1 { sleeves } else { 0 };
            }
            last = edge;
        }
    }

    /// The edge of a plain sleeve after another one, that has the same color after it if it is
    /// `on_sleeve`.
    fn sleeve_edge(&self, side: f32, last: Edge, color: f32, on_sleeve: bool) -> Option<Edge> {
        let is_plain = |out, v| {
            self.light(side, out, v)
                .is_some_and(|l| (l - color).abs() <= PLAIN)
        };
        let seen = |edge: &Edge| {
            let (mut rows, mut seen) = (0, 0);
            for v in (-52..=52).step_by(4).map(|v| v as f32) {
                // (after the edge of the sleeve over it)
                let (from, to) = (last.at(v) + 3.5, edge.at(v));
                if to - from < 1.0 || self.light(side, to, v).is_none() {
                    continue;
                }
                rows += 1;
                let width = (to - 2.5 - from).floor() as i32;
                let line = |d| self.light(side, to + d, v);
                let is_edge = is_line([-0.7, 0.0, 0.7].map(line), color)
                    && (0..=width).all(|i| is_plain(from + i as f32, v))
                    && (!on_sleeve || is_plain(to + 3.0, v) && is_plain(to + 5.0, v));
                seen += u32::from(is_edge);
            }
            (rows >= 16).then(|| seen as f32 / rows as f32)
        };
        let outs = (8..=45).map(|o| last.out + o as f32);
        let edges = outs.flat_map(|out| (-8..=8).map(move |s| (out, last.slant + s as f32)));
        let edges = edges.filter_map(|(out, slant)| {
            let edge = Edge {
                out,
                slant,
                seen: 0.0,
            };
            Some(Edge {
                seen: seen(&edge)?,
                ..edge
            })
        });
        // (as parallel to the other sleeves as it can be)
        let rank = |e: &Edge| e.seen - 0.01 * (e.slant - last.slant / 2.0).abs();
        edges.max_by(|a, b| rank(a).total_cmp(&rank(b)))
    }

    /// Whether what is between two edges ends with a line, at the top or the bottom of a card.
    fn ends_like_a_card(&self, side: f32, from: Edge, to: Edge) -> bool {
        let tilts = [-0.06, -0.03, 0.0, 0.03, 0.06];
        let ends = [-1.0, 1.0].into_iter().flat_map(|end| {
            (40..=72).flat_map(move |v| tilts.into_iter().map(move |t| (end, v as f32, t)))
        });
        ends.into_iter().any(|(end, v, tilt)| {
            let (from, to) = (from.at(end * v) + 2.0, to.at(end * v) - 1.5);
            let (mut cols, mut seen) = (0, 0);
            for i in 0..=(to - from).max(0.0) as i32 {
                let out = from + i as f32;
                let at = |inside: f32| self.light(side, out, end * (v - inside) + tilt * i as f32);
                let (Some(_), Some(near), Some(far)) = (at(0.0), at(3.0), at(5.0)) else {
                    continue;
                };
                cols += 1;
                let line = [-1.2, 0.0, 1.2].map(at);
                let is_end = is_line(line, (near + far) / 2.0) && (near - far).abs() <= 2.0 * LINE;
                seen += u32::from(is_end);
            }
            cols >= 5 && seen as f32 >= SLEEVE_END * cols as f32
        })
    }
}

/// Whether a line crosses some lights close to each other, on something of this `color`.
#[inline]
fn is_line(lights: [Option<f32>; 3], color: f32) -> bool {
    lights
        .into_iter()
        .flatten()
        .any(|l| (l - color).abs() >= LINE)
}

/// Average of 4 bilinear samples around `(cx, cy)` from a raw RGB buffer.
#[inline]
fn sample_quarters(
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
        if x < 1.0 || y < 1.0 || x >= max_x || y >= max_y {
            return None;
        }
        let x = x - 0.5;
        let y = y - 0.5;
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
    Some([sum[0] * 0.25, sum[1] * 0.25, sum[2] * 0.25])
}
