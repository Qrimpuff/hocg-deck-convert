//! Rectangles that could be cards, from the edges of a picture: the sides of cards are on long
//! straight edges, a bit turned or not (cards on a table are not all straight).

use crate::matcher::Found;
use crate::rect::{CARD_RATIO, Rect};
use crate::search::SCREENSHOT_FLATNESS;
use image::RgbImage;
use std::ops::Range;

/// Edge strength (largest difference of a color channel) of a card side.
const EDGE_THRESHOLD: u8 = 24;
/// The turns of the sides of cards looked for after the straight ones, in degrees (each one
/// finds the cards turned up to a degree more or less).
pub const TURNS: [f32; 10] = [-2.0, 2.0, -4.0, 4.0, -6.0, 6.0, -8.0, 8.0, -10.0, 10.0];

/// Edge strength across columns (`gx`, for vertical edges) and rows (`gy`).
pub struct Edges {
    w: usize,
    h: usize,
    gx: Vec<u8>,
    gy: Vec<u8>,
    /// where a strong edge is at most a pixel across (1: a vertical one, 2: a horizontal one),
    /// with a pixel more around the picture
    near: Vec<u8>,
    flatness: f32,
    evenness: f32,
}

/// A side of a card on the border of a screenshot can't be seen: it counts as this much on an edge,
/// less than a side that is seen.
const ON_BORDER: f32 = 0.9;

const NEAR_VERTICAL: u8 = 1;
const NEAR_HORIZONTAL: u8 = 2;

/// The colors of what is nearly flat change at most this much.
const NEARLY_FLAT: u8 = 4;

fn diff(a: &[u8], b: &[u8]) -> u8 {
    a[0].abs_diff(b[0])
        .max(a[1].abs_diff(b[1]))
        .max(a[2].abs_diff(b[2]))
}

impl Edges {
    pub fn new(img: &RgbImage) -> Self {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let raw = img.as_raw();
        let px = |x: usize, y: usize| &raw[(y * w + x) * 3..(y * w + x) * 3 + 3];
        let mut gx = vec![0u8; w * h];
        let mut gy = vec![0u8; w * h];
        for y in 0..h {
            for x in 0..w {
                if x > 0 && x + 1 < w {
                    gx[y * w + x] = diff(px(x - 1, y), px(x + 1, y));
                }
                if y > 0 && y + 1 < h {
                    gy[y * w + x] = diff(px(x, y - 1), px(x, y + 1));
                }
            }
        }
        let stride = w + 2;
        let mut near = vec![0u8; stride * (h + 2)];
        for y in 0..h {
            for x in 0..w {
                let at = (y + 1) * stride + x + 1;
                if gx[y * w + x] >= EDGE_THRESHOLD {
                    near[at - 1] |= NEAR_VERTICAL;
                    near[at] |= NEAR_VERTICAL;
                    near[at + 1] |= NEAR_VERTICAL;
                }
                if gy[y * w + x] >= EDGE_THRESHOLD {
                    near[at - stride] |= NEAR_HORIZONTAL;
                    near[at] |= NEAR_HORIZONTAL;
                    near[at + stride] |= NEAR_HORIZONTAL;
                }
            }
        }
        let up_to = |most: u8| {
            let flat = (gx.iter().zip(&gy)).filter(|&(&gx, &gy)| gx.max(gy) <= most);
            flat.count() as f32
        };
        let flat = up_to(0);
        let flatness = flat / gx.len().max(1) as f32;
        let evenness = flat / up_to(NEARLY_FLAT).max(1.0);
        Self {
            w,
            h,
            gx,
            gy,
            near,
            flatness,
            evenness,
        }
    }

    /// The fraction of the picture that is perfectly flat: the background of a screenshot is,
    /// and the noise of a camera never is.
    pub(crate) fn flatness(&self) -> f32 {
        self.flatness
    }

    /// How much of what is nearly flat is perfectly flat: a dark or overexposed table can be flat
    /// in a photo, but there is always some noise around it.
    pub(crate) fn evenness(&self) -> f32 {
        self.evenness
    }

    /// How much of a vertical line through each column of `at` is on an edge, between two rows
    /// (or of a horizontal line through each row, between two columns). The line can lean a bit,
    /// like the sides of cards laid by hand: `at` is for its middle.
    pub(crate) fn lines(&self, vertical: bool, at: Range<i64>, along: Range<usize>) -> Vec<f32> {
        const LEANS: [f32; 5] = [-0.05, -0.025, 0.0, 0.025, 0.05];
        let (strengths, across_len, along_len, across_step, along_step) = if vertical {
            (&self.gx, self.w, self.h, 1, self.w)
        } else {
            (&self.gy, self.h, self.w, self.w, 1)
        };
        let n = (at.end - at.start).max(0) as usize;
        let (from, to) = (along.start, along.end.min(along_len));
        if from >= to || n == 0 {
            return vec![0.0; n];
        }
        let middle = (from + to) as f32 / 2.0;
        let most = ((to - from) as f32 / 2.0 * LEANS[4]).ceil() as i64 + 1;
        // where an edge is on the line, or next to it
        let first = (at.start - most).clamp(0, across_len as i64) as usize;
        let last = (at.end + most).clamp(0, across_len as i64) as usize;
        let mut on = vec![0u16; last - first];
        let mut counts = vec![[0u16; LEANS.len()]; n];
        for v in from..to {
            let strong = |u: usize| strengths[v * along_step + u * across_step] >= EDGE_THRESHOLD;
            for (i, on) in on.iter_mut().enumerate() {
                let u = first + i;
                let near =
                    strong(u) || (u > 0 && strong(u - 1)) || (u + 1 < across_len && strong(u + 1));
                *on = u16::from(near);
            }
            for (l, lean) in LEANS.iter().enumerate() {
                let shift = at.start + ((v as f32 - middle) * lean).round() as i64 - first as i64;
                for (i, counts) in counts.iter_mut().enumerate() {
                    let u = shift + i as i64;
                    if u >= 0 && (u as usize) < on.len() {
                        counts[l] += on[u as usize];
                    }
                }
            }
        }
        let len = (to - from) as f32;
        counts
            .iter()
            .map(|c| f32::from(*c.iter().max().unwrap()) / len)
            .collect()
    }

    /// Runs of strong edges along columns (vertical) or rows (horizontal), turned clockwise by
    /// some degrees: a line is where it crosses the middle of the picture (`at`).
    fn segments(&self, vertical: bool, min_len: usize, degrees: f32) -> Vec<Segment> {
        let (outer, inner) = if vertical {
            (self.w, self.h)
        } else {
            (self.h, self.w)
        };
        // how much a line moves across, along it (precomputed once per turn)
        let slope = if vertical { -1.0 } else { 1.0 } * degrees.to_radians().tan();
        let half = inner as f32 / 2.0;
        let offsets: Vec<i64> = (0..inner)
            .map(|i| ((i as f32 - half) * slope).round() as i64)
            .collect();
        let extent = (half * slope.abs()).ceil() as i64;
        let mut out = vec![];
        for at in 1 - extent..outer as i64 - 1 + extent {
            let mut start = None;
            let mut last_on = 0;
            for (i, &off) in offsets.iter().enumerate() {
                if self.strong(vertical, i, at + off) {
                    start.get_or_insert(i);
                    last_on = i;
                } else if let Some(s) = start
                    && i - last_on > 2
                {
                    if last_on + 1 - s >= min_len {
                        out.push(Segment {
                            at,
                            start: s,
                            end: last_on + 1,
                        });
                    }
                    start = None;
                }
            }
            if let Some(s) = start
                && last_on + 1 - s >= min_len
            {
                out.push(Segment {
                    at,
                    start: s,
                    end: last_on + 1,
                });
            }
        }
        thin(out)
    }

    /// A strong edge across columns (`vertical`) or rows, at a place along and across them.
    fn strong(&self, vertical: bool, along: usize, across: i64) -> bool {
        let outer = if vertical { self.w } else { self.h };
        if across < 1 || across >= outer as i64 - 1 {
            return false;
        }
        let across = across as usize;
        if vertical {
            self.gx[along * self.w + across] >= EDGE_THRESHOLD
        } else {
            self.gy[across * self.w + along] >= EDGE_THRESHOLD
        }
    }

    /// The length of the run of strong edges through a point (like [`Self::segments`]), along
    /// a line turned by some degrees.
    fn run_through(&self, vertical: bool, along: usize, across: f32, degrees: f32) -> usize {
        let inner = if vertical { self.h } else { self.w };
        let slope = if vertical { -1.0 } else { 1.0 } * degrees.to_radians().tan();
        let on = |i: usize| {
            let at = across + (i as f32 - along as f32) * slope;
            self.strong(vertical, i, at.round() as i64)
        };
        let last = |steps: &mut dyn Iterator<Item = usize>| {
            let mut last = along;
            for i in steps {
                if on(i) {
                    last = i;
                } else if i.abs_diff(last) > 2 {
                    break;
                }
            }
            last
        };
        let end = last(&mut (along + 1..inner));
        let start = last(&mut (0..along).rev());
        end + 1 - start
    }

    /// Fraction of a side of a rectangle that is on an edge.
    fn side_support(&self, vertical: bool, at: f32, from: f32, to: f32) -> f32 {
        let at = at.round() as i64;
        let (lim_at, lim_along) = if vertical {
            (self.w, self.h)
        } else {
            (self.h, self.w)
        };
        let from = (from.max(0.0) as usize).min(lim_along);
        let to = (to.max(0.0) as usize).min(lim_along);
        if to <= from {
            return 0.0;
        }
        let on = (from..to)
            .filter(|&i| {
                (at - 1..=at + 1)
                    .filter(|&a| a >= 0 && (a as usize) < lim_at)
                    .map(|a| {
                        let a = a as usize;
                        if vertical {
                            self.gx[i * self.w + a]
                        } else {
                            self.gy[a * self.w + i]
                        }
                    })
                    .max()
                    .unwrap_or(0)
                    >= EDGE_THRESHOLD
            })
            .count();
        let support = on as f32 / (to - from) as f32;
        let lim_at = lim_at as i64;
        let on_border = (0..=1).contains(&at) || (lim_at - 2..=lim_at).contains(&at);
        if on_border && self.flatness >= SCREENSHOT_FLATNESS {
            support.max(ON_BORDER)
        } else {
            support
        }
    }

    /// Fraction of a side of a turned rectangle that is on an edge: the side is at `at` from its
    /// center, from `from` to `to` along it.
    pub(crate) fn turned_side_support(
        &self,
        r: &Rect,
        vertical: bool,
        at: f32,
        from: f32,
        to: f32,
    ) -> f32 {
        self.support_by(1, r, vertical, at, from, to)
    }

    /// The same with one out of `step` pixels.
    fn support_by(
        &self,
        step: usize,
        r: &Rect,
        vertical: bool,
        at: f32,
        from: f32,
        to: f32,
    ) -> f32 {
        let n = (to - from).max(0.0) as usize / step;
        if n == 0 {
            return 0.0;
        }
        let (sin, cos) = r.a.to_radians().sin_cos();
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        // the closest pixels to some points of the side, and if they are on an edge
        // (`round` is slow in WebAssembly)
        let edge = if vertical {
            NEAR_VERTICAL
        } else {
            NEAR_HORIZONTAL
        };
        let (cx, cy) = (cx + 1.5, cy + 1.5);
        let (across_x, across_y, along_x, along_y) = if vertical {
            (at * cos, at * sin, -sin, cos)
        } else {
            (-at * sin, at * cos, cos, sin)
        };
        let stride = self.w + 2;
        let on = (0..n)
            .filter(|&k| {
                let along = from + (k * step) as f32 + 0.5;
                let (x, y) = (
                    cx + across_x + along * along_x,
                    cy + across_y + along * along_y,
                );
                // (out of the picture: after its last row, or on the pixels around it)
                let (x, y) = (x.max(0.0) as usize, y.max(0.0) as usize);
                let near = self.near.get(y * stride + x.min(stride - 1));
                near.is_some_and(|near| near & edge != 0)
            })
            .count();
        on as f32 / n as f32
    }

    /// Average support of the 4 sides, without the rounded corners.
    pub fn support(&self, r: &Rect) -> f32 {
        if r.a != 0.0 {
            let (hw, hh) = (r.w / 2.0, r.h / 2.0);
            let (my, mx) = (hh - r.h * 0.08, hw - r.w * 0.08);
            return [
                self.turned_side_support(r, true, -hw, -my, my),
                self.turned_side_support(r, true, hw, -my, my),
                self.turned_side_support(r, false, -hh, -mx, mx),
                self.turned_side_support(r, false, hh, -mx, mx),
            ]
            .iter()
            .sum::<f32>()
                / 4.0;
        }
        let my = r.h * 0.08;
        let mx = r.w * 0.08;
        [
            self.side_support(true, r.x, r.y + my, r.y + r.h - my),
            self.side_support(true, r.x + r.w, r.y + my, r.y + r.h - my),
            self.side_support(false, r.y, r.x + mx, r.x + r.w - mx),
            self.side_support(false, r.y + r.h, r.x + mx, r.x + r.w - mx),
        ]
        .iter()
        .sum::<f32>()
            / 4.0
    }

    /// How much each side of a rectangle (left, top, right, bottom) is on an edge close to it. The
    /// sides are the ones next to the artwork: a card can be under others lower.
    pub(crate) fn sides(&self, r: &Rect) -> [f32; 4] {
        self.sides_by(1, r)
    }

    /// About the same as [`Self::sides`], faster.
    pub(crate) fn about_sides(&self, r: &Rect) -> [f32; 4] {
        self.sides_by(3, r)
    }

    fn sides_by(&self, step: usize, r: &Rect) -> [f32; 4] {
        let (hw, hh) = (r.w / 2.0, r.h / 2.0);
        let (my, mx) = (hh - r.h * 0.08, hw - r.w * 0.08);
        let reach = (r.w * 0.04).ceil() as i64;
        let best = |vertical: bool, at: f32, from: f32, to: f32| {
            // (an edge is a pixel around)
            (-reach..=reach)
                .step_by(step)
                .map(|d| self.support_by(step, r, vertical, at + d as f32, from, to))
                .fold(0.0, f32::max)
        };
        [
            best(true, -hw, -my, r.h * 0.1),
            best(false, -hh, -mx, mx),
            best(true, hw, -my, r.h * 0.1),
            best(false, hh, -mx, mx),
        ]
    }

    /// Moves each side of a rectangle to the strongest edge near it.
    pub fn snap(&self, r: &Rect) -> Rect {
        let range = |len: f32| (len * 0.06).ceil() as i64;
        if r.a != 0.0 {
            let (hw, hh) = (r.w / 2.0, r.h / 2.0);
            let (my, mx) = (hh - r.h * 0.08, hw - r.w * 0.08);
            let best = |vertical: bool, at: f32, along: f32, range: i64| {
                (-range..=range)
                    .map(|d| at + d as f32)
                    .map(|a| {
                        let support = self.turned_side_support(r, vertical, a, -along, along);
                        (support, -(a - at).abs(), a)
                    })
                    .max_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)))
                    .map_or(at, |best| best.2)
            };
            return r.with_sides(
                best(true, -hw, my, range(r.w)),
                best(false, -hh, mx, range(r.h)),
                best(true, hw, my, range(r.w)),
                best(false, hh, mx, range(r.h)),
            );
        }
        let my = r.h * 0.08;
        let mx = r.w * 0.08;
        let best = |vertical: bool, at: f32, from: f32, to: f32, range: i64| {
            (-range..=range)
                .map(|d| at + d as f32)
                .map(|a| (self.side_support(vertical, a, from, to), -(a - at).abs(), a))
                .max_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)))
                .map_or(at, |best| best.2)
        };
        let left = best(true, r.x, r.y + my, r.y + r.h - my, range(r.w));
        let right = best(true, r.x + r.w, r.y + my, r.y + r.h - my, range(r.w));
        let top = best(false, r.y, r.x + mx, r.x + r.w - mx, range(r.h));
        let bottom = best(false, r.y + r.h, r.x + mx, r.x + r.w - mx, range(r.h));
        Rect {
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
            a: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Segment {
    /// position across the segment (x for vertical segments, y for horizontal ones), in the
    /// middle of the picture
    at: i64,
    start: usize,
    end: usize,
}

impl Segment {
    fn len(&self) -> usize {
        self.end - self.start
    }
}

/// Keeps one segment of the adjacent parallel ones (an edge is a few pixels wide).
fn thin(mut segments: Vec<Segment>) -> Vec<Segment> {
    segments.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut kept: Vec<Segment> = vec![];
    for s in segments {
        if !kept
            .iter()
            .any(|k| k.at.abs_diff(s.at) <= 2 && s.start + 2 >= k.start && s.end <= k.end + 2)
        {
            kept.push(s);
        }
    }
    kept
}

/// Rectangles that could be cards, with how well their sides are on edges, best first: with
/// their sides turned by these degrees, not on the cards found.
pub fn hypotheses(
    img: &RgbImage,
    edges: &Edges,
    turns: &[f32],
    found: &[Found],
) -> Vec<(f32, Rect)> {
    let all = turns
        .iter()
        .flat_map(|&a| turned_hypotheses(img, edges, a, turns, found))
        .collect();
    best_apart(all)
}

/// The rectangles turned by `a` degrees that could be cards (of the `turns` looked for), with
/// how well their sides are on edges.
pub fn turned_hypotheses(
    img: &RgbImage,
    edges: &Edges,
    a: f32,
    turns: &[f32],
    found: &[Found],
) -> Vec<(f32, Rect)> {
    let (w, h) = img.dimensions();
    let min_len = (w.min(h) as usize / 40).max(20);
    let mut rects = vec![];
    // each segment could be a side of a card, shortened by its rounded corners
    // a side turned a bit is found at the next turns too, shorter: keep the longest
    let longest = |vertical: bool, s: &Segment, a: f32| {
        let inner = if vertical { h } else { w } as f32;
        let slope = if vertical { -1.0 } else { 1.0 } * a.to_radians().tan();
        let along = (s.start + s.end) / 2;
        let across = s.at as f32 + (along as f32 - inner / 2.0) * slope;
        [a - 2.0, a + 2.0]
            .into_iter()
            .filter(|b| b.abs() <= TURNS[TURNS.len() - 1])
            .filter(|b| *b == 0.0 || turns.contains(b))
            .all(|b| edges.run_through(vertical, along, across, b) <= s.len())
    };
    {
        let (sin, cos) = a.to_radians().sin_cos();
        let segments = |vertical: bool, min_len: usize| {
            let all = edges.segments(vertical, min_len, a);
            all.into_iter().filter(move |s| longest(vertical, s, a))
        };
        for s in segments(true, min_len) {
            // the middle of the side, and the length of the card
            let y = (s.start + s.end) as f32 / 2.0;
            let x = s.at as f32 - (y - h as f32 / 2.0) * sin / cos;
            let full = s.len() as f32 / cos * 1.06;
            let cw = full * CARD_RATIO;
            // the card is on one side or the other
            for side in [1.0, -1.0] {
                let (cx, cy) = (x + side * cw / 2.0 * cos, y + side * cw / 2.0 * sin);
                rects.push(Rect {
                    x: cx - cw / 2.0,
                    y: cy - full / 2.0,
                    w: cw,
                    h: full,
                    a,
                });
            }
        }
        for s in segments(false, (min_len as f32 * CARD_RATIO) as usize) {
            let x = (s.start + s.end) as f32 / 2.0;
            let y = s.at as f32 + (x - w as f32 / 2.0) * sin / cos;
            let full = s.len() as f32 / cos * 1.06;
            let ch = full / CARD_RATIO;
            for side in [1.0, -1.0] {
                let (cx, cy) = (x - side * ch / 2.0 * sin, y + side * ch / 2.0 * cos);
                rects.push(Rect {
                    x: cx - full / 2.0,
                    y: cy - ch / 2.0,
                    w: full,
                    h: ch,
                    a,
                });
            }
        }
    }
    let in_picture = |r: &Rect| {
        r.x >= -r.w * 0.05
            && r.y >= -r.h * 0.05
            && r.x + r.w <= w as f32 + r.w * 0.05
            && r.y + r.h <= h as f32 + r.h * 0.05
            && r.w >= 20.0
    };
    rects
        .into_iter()
        .filter(|r| in_picture(r) && !found.iter().any(|f| f.rect.overlap(r) > 0.3))
        // (turned rectangles are many: only the ones on edges already are moved to them)
        .filter(|r| r.a == 0.0 || edges.support(r) >= 0.35)
        .map(|r| edges.snap(&r))
        .filter(|r| (0.62..0.8).contains(&(r.w / r.h)) && in_picture(r))
        .map(|r| (edges.support(&r), r))
        .filter(|(support, _)| *support >= 0.4)
        .collect()
}

/// Rectangles, best first, without the near identical ones.
pub fn best_apart(mut scored: Vec<(f32, Rect)>) -> Vec<(f32, Rect)> {
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    // without the near identical ones (their centers are close: the kept ones are found by
    // their centers)
    const CELL: f32 = 16.0;
    let cell = |r: &Rect| {
        let (x, y) = r.at(0.0, 0.0);
        ((x / CELL).floor() as i64, (y / CELL).floor() as i64)
    };
    let mut kept: Vec<(f32, Rect)> = vec![];
    let mut cells: std::collections::HashMap<(i64, i64), Vec<usize>> = Default::default();
    for (support, r) in scored {
        let (cx, cy) = cell(&r);
        let near = (cx - 1..=cx + 1)
            .flat_map(|x| (cy - 1..=cy + 1).map(move |y| (x, y)))
            .filter_map(|c| cells.get(&c))
            .flatten();
        if !near.into_iter().any(|&k| kept[k].1.iou(&r) > 0.92) {
            cells.entry((cx, cy)).or_default().push(kept.len());
            kept.push((support, r));
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaning_lines_are_found() {
        // the side of a card, leaning 4 pixels over 100, over the upper half of the picture
        let img = RgbImage::from_fn(120, 200, |x, y| {
            let side = 60.0 + (y as f32 - 50.0) * 0.04;
            image::Rgb([if y < 100 && x as f32 >= side { 200 } else { 40 }; 3])
        });
        let edges = Edges::new(&img);
        let at = |lines: &[f32]| (0..lines.len()).max_by(|&a, &b| lines[a].total_cmp(&lines[b]));
        let lines = edges.lines(true, 20..100, 5..95);
        assert_eq!(lines.len(), 80);
        let strongest = at(&lines).unwrap();
        assert!((38..=42).contains(&strongest), "{strongest}");
        assert!(lines[strongest] > 0.95);
        assert!(lines[..30].iter().chain(&lines[50..]).all(|&l| l == 0.0));
        // half of it is past the end of the card
        let half = edges.lines(true, 20..100, 50..150);
        assert!((0.4..0.6).contains(&half[40]), "{}", half[40]);
        // the end of the card is a line across, there is none out of the picture
        let across = edges.lines(false, 90..110, 70..110);
        assert!((8..=11).contains(&at(&across).unwrap()));
        let out = edges.lines(true, -30..-10, 5..95);
        assert_eq!(out, vec![0.0; 20]);
        assert!(edges.lines(true, 20..20, 5..95).is_empty());
    }

    #[test]
    fn a_card_on_the_border_of_a_screenshot() {
        // its left side is on the border, and there is a line in its art over most of its height
        let img = RgbImage::from_fn(400, 300, |x, y| {
            let in_card = x < 100 && (80..220).contains(&y);
            let line = x == 5 && y < 170;
            image::Rgb([if !in_card || line { 40 } else { 200 }; 3])
        });
        let edges = Edges::new(&img);
        assert!(edges.flatness() > 0.5);
        let card = Rect::upright(0.0, 80.0, 100.0, 140.0);
        let all = hypotheses(&img, &edges, &[0.0], &[]);
        let best = all.iter().map(|(_, r)| r.iou(&card)).fold(0.0, f32::max);
        assert!(best > 0.97, "{best}");
        // a side that is seen counts more
        assert!(edges.side_support(true, 100.0, 90.0, 210.0) > 0.95);
        assert_eq!(edges.side_support(true, 0.0, 90.0, 210.0), ON_BORDER);
        assert_eq!(edges.side_support(true, 50.0, 90.0, 210.0), 0.0);
    }

    #[test]
    fn screenshots_are_flat() {
        // noise on half of the picture, or all of it
        let noise = |x: u32, y: u32| (x * 7 + y * 13 + x * y % 11) as u8 % 64;
        let picture = |flat: u32| {
            RgbImage::from_fn(200, 100, |x, y| {
                image::Rgb([if x < flat { 40 } else { 40 + noise(x, y) }; 3])
            })
        };
        let flatness = |flat| Edges::new(&picture(flat)).flatness();
        assert!((0.45..0.55).contains(&flatness(100)), "{}", flatness(100));
        assert!(flatness(0) < 0.1, "{}", flatness(0));
    }

    #[test]
    fn a_dark_table_is_not_even() {
        // half of the table is black, and the noise is faint on the rest, or there is none
        let picture = |noise: u32| {
            RgbImage::from_fn(200, 100, |x, y| {
                let noise = (x * 7 + y * 13 + x * y % 11) % noise;
                image::Rgb([if x < 60 { 0 } else { 8 + noise as u8 }; 3])
            })
        };
        let (photo, screenshot) = (Edges::new(&picture(4)), Edges::new(&picture(1)));
        assert!(photo.flatness() > 0.2, "{}", photo.flatness());
        assert!(photo.evenness() < 0.6, "{}", photo.evenness());
        assert!(screenshot.evenness() > 0.9, "{}", screenshot.evenness());
    }

    #[test]
    fn turned_cards_are_hypotheses() {
        // a card turned 6 degrees clockwise, light on a dark table (antialiased, with rounded
        // corners of 3 mm)
        let card = Rect {
            x: 120.0,
            y: 80.0,
            w: 143.0,
            h: 200.0,
            a: 6.0,
        };
        let (sin, cos) = card.a.to_radians().sin_cos();
        let (cx, cy) = (card.x + card.w / 2.0, card.y + card.h / 2.0);
        let img = RgbImage::from_fn(400, 360, |x, y| {
            const N: u32 = 4;
            let inside = (0..N * N)
                .filter(|i| {
                    let px = x as f32 + ((i % N) as f32 + 0.5) / N as f32 - cx;
                    let py = y as f32 + ((i / N) as f32 + 0.5) / N as f32 - cy;
                    let (u, v) = (px * cos + py * sin, -px * sin + py * cos);
                    let radius = card.h * 3.0 / 88.0;
                    let du = (u.abs() - (card.w / 2.0 - radius)).max(0.0);
                    let dv = (v.abs() - (card.h / 2.0 - radius)).max(0.0);
                    u.abs() < card.w / 2.0 && v.abs() < card.h / 2.0 && du.hypot(dv) < radius
                })
                .count() as u32;
            image::Rgb([(40 + inside * 180 / (N * N)) as u8; 3])
        });
        let edges = Edges::new(&img);
        let straight = hypotheses(&img, &edges, &[0.0], &[]);
        assert!(!straight.iter().any(|(_, r)| r.iou(&card) > 0.9));
        let turned = hypotheses(&img, &edges, &TURNS, &[]);
        let (support, found) = turned
            .iter()
            .find(|(_, r)| r.iou(&card) > 0.9)
            .expect("the card is a hypothesis");
        assert_eq!(found.a, 6.0);
        assert!(*support > 0.9, "{support}");
    }
}
