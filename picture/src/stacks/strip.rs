//! Strip correlation, feature extraction, and logistic-regression odds for stacked copies.

use super::view::View;
use super::{
    ARTWORK_BLOCKS, BLOCKS, CLEAR, COVERED, DISTINCT, ENOUGH_BLOCKS, FEW_BLOCKS_PENALTY,
    FINE_SIDES, MAX_SHIFT, MAX_STRIP, MIN_BLOCKS, MIN_STRIP, NOISE, OTHER_ARTWORK,
    OTHER_ARTWORK_STRIP, OTHER_TINT, PAD, SAME_FRAME, SHIFTS, SIDES, SLANTS, WIDTHS,
};

/// How much two blocks look alike: what they have in common, and their contrasts (for the
/// artwork only, without the lines parallel to the side that the borders of all cards have, and
/// for the whole block).
#[derive(Clone, Copy, Default)]
struct Match {
    art: (f32, f32),
    all: (f32, f32),
    /// how different their average colors are
    color: f32,
    /// how different their tints are
    tint: f32,
    /// the contrasts of both
    contrasts: (f32, f32),
}

impl Match {
    #[inline]
    fn score(&self) -> f32 {
        (self.art.0 / (self.art.1 + NOISE) + self.all.0 / (self.all.1 + NOISE)) / 2.0
    }
}

/// Precomputed per-row statistics for one side of a block comparison.
#[derive(Clone, Copy, Default)]
struct RowStat {
    sum: [f32; 3],
    sq: f32,
    row_sq: f32,
}

impl RowStat {
    #[inline]
    fn of_row(pixels: &[[f32; 3]], inv_n: f32) -> Self {
        let mut sum = [0.0f32; 3];
        let mut sq = 0.0f32;
        for p in pixels {
            sum[0] += p[0];
            sum[1] += p[1];
            sum[2] += p[2];
            sq += p[0] * p[0] + p[1] * p[1] + p[2] * p[2];
        }
        let row_sq = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]) * inv_n;
        Self { sum, sq, row_sq }
    }
}

/// Sums of the pixels of a block, of the card on top (a) and of a copy (b).
#[derive(Clone, Copy, Default)]
struct Sums {
    aa: f32,
    bb: f32,
    ab: f32,
    /// the same for the averages of the rows
    rows: [f32; 3],
    a: [f32; 3],
    b: [f32; 3],
}

impl Sums {
    #[inline]
    fn add_row_with_stats(
        &mut self,
        top: &[[f32; 3]],
        copy: &[[f32; 3]],
        ts: &RowStat,
        cs: &RowStat,
        inv_n: f32,
    ) {
        let mut acc = [0.0f32; 4];
        let (a_chunks, a_rem) = top.as_flattened().as_chunks::<4>();
        let (b_chunks, b_rem) = copy.as_flattened().as_chunks::<4>();
        for (a, b) in a_chunks.iter().zip(b_chunks) {
            acc[0] += a[0] * b[0];
            acc[1] += a[1] * b[1];
            acc[2] += a[2] * b[2];
            acc[3] += a[3] * b[3];
        }
        let mut ab = (acc[0] + acc[1]) + (acc[2] + acc[3]);
        for (&a, &b) in a_rem.iter().zip(b_rem) {
            ab += a * b;
        }
        self.aa += ts.sq;
        self.bb += cs.sq;
        self.ab += ab;
        self.rows[0] += ts.row_sq;
        self.rows[1] += cs.row_sq;
        self.rows[2] +=
            (ts.sum[0] * cs.sum[0] + ts.sum[1] * cs.sum[1] + ts.sum[2] * cs.sum[2]) * inv_n;
        for k in 0..3 {
            self.a[k] += ts.sum[k];
            self.b[k] += cs.sum[k];
        }
    }

    /// The match of the rows added since `before` (`n` pixels).
    #[inline]
    fn since(&self, before: &Sums, n: f32) -> Match {
        let inv_n = 1.0 / n;
        let (aa, bb, ab) = (
            self.aa - before.aa,
            self.bb - before.bb,
            self.ab - before.ab,
        );
        let rows: [f32; 3] = std::array::from_fn(|k| self.rows[k] - before.rows[k]);
        let (mut va, mut vb, mut cov) = (aa, bb, ab);
        let mut mean = [0.0f32; 3];
        let mut color_sum = 0.0f32;
        for k in 0..3 {
            let (a, b) = (self.a[k] - before.a[k], self.b[k] - before.b[k]);
            va -= a * a * inv_n;
            vb -= b * b * inv_n;
            cov -= a * b * inv_n;
            let diff = a - b;
            mean[k] = diff * inv_n;
            color_sum += diff.abs();
        }
        let gray = (mean[0] + mean[1] + mean[2]) / 3.0;
        let tint =
            ((mean[0] - gray).powi(2) + (mean[1] - gray).powi(2) + (mean[2] - gray).powi(2)).sqrt();
        Match {
            art: (
                2.0 * (ab - rows[2]) * inv_n,
                (aa - rows[0] + bb - rows[1]) * inv_n,
            ),
            all: (2.0 * cov * inv_n, (va + vb) * inv_n),
            color: color_sum * inv_n / 3.0,
            tint,
            contrasts: (va * inv_n, vb * inv_n),
        }
    }
}

/// Reusable scratch buffers for `next_strip` to avoid large per-call heap allocations.
#[derive(Default)]
pub(super) struct Scratch {
    matches: Vec<[Option<(f32, Match)>; BLOCKS]>,
    shift_max: Vec<[Option<(f32, Match)>; BLOCKS]>,
    close: Vec<[Option<(f32, Match)>; BLOCKS]>,
    sums: Vec<Sums>,
    card_stats: Vec<Option<RowStat>>,
    copy_stats: Vec<Option<RowStat>>,
}

/// A strip of a copy, compared with the card on top.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Strip {
    /// its width, and how much wider it is at its end
    pub(super) width: i32,
    pub(super) slant: i32,
    /// how much the copy is moved along the side of the card
    pub(super) shift: i32,
    /// the side of the card on top (for the first strip)
    pub(super) side: i32,
    /// the number of blocks that can be seen
    pub(super) blocks: f32,
    /// how much their artworks, borders, and both look alike
    pub(super) art: f32,
    pub(super) border: f32,
    pub(super) all: f32,
    /// the score of its worst blocks, and of the worst one
    pub(super) worst: f32,
    pub(super) lowest: f32,
    /// of the artwork, everything, and the worst blocks
    pub(super) score: f32,
    /// the score of most other widths
    pub(super) usual: f32,
    /// how different their colors are, on average and in the second most different block
    pub(super) color: f32,
    pub(super) odd: f32,
    /// how much more contrast the strip has
    pub(super) contrast: f32,
    /// how much of it is where another card was found
    pub(super) beyond: f32,
    /// the score and the tint difference of each block (NaN: not seen)
    pub(super) block_scores: [f32; BLOCKS],
    pub(super) block_tints: [f32; BLOCKS],
}

/// What the strip of a copy is usually like.
pub(super) const USUAL_STRIP: Strip = Strip {
    width: 0,
    slant: 0,
    shift: 0,
    side: 0,
    blocks: BLOCKS as f32,
    art: 0.75,
    border: 0.75,
    all: 0.75,
    worst: 0.7,
    lowest: 0.5,
    score: 0.75,
    usual: 0.2,
    color: 8.0,
    odd: 10.0,
    contrast: 0.0,
    beyond: 0.0,
    block_scores: [f32::NAN; BLOCKS],
    block_tints: [f32::NAN; BLOCKS],
};

impl Strip {
    /// The width of a block, when the strip is slanted.
    #[inline]
    pub fn width_at(&self, b: usize) -> i32 {
        self.width + slanted(self.slant, b)
    }

    /// Moves an edge from the side of the strip close to the card to the other one.
    pub fn move_past(&self, edge: &mut [i32; BLOCKS]) {
        for (b, edge) in edge.iter_mut().enumerate() {
            *edge += self.width_at(b);
        }
    }

    pub fn is_clear(&self) -> bool {
        self.score >= CLEAR.0.max(self.usual + DISTINCT) && self.worst >= CLEAR.1
    }

    // The odds (logarithm) that a strip is a copy: logistic regressions, fitted on the strips of
    // photos of decks counted by hand.

    /// What the odds of all strips depend on.
    fn features(&self) -> [f32; 16] {
        [
            1.0,
            self.art,
            self.all,
            self.border,
            self.worst,
            self.lowest,
            self.usual,
            less(self.art, 0.6),
            less(self.lowest, 0.3),
            self.color.min(60.0),
            self.odd.min(80.0),
            self.contrast.abs(),
            less(self.width as f32, 12.0),
            less(20.0, self.width as f32),
            self.slant.abs() as f32,
            BLOCKS as f32 - self.blocks,
        ]
    }

    /// How much less likely this is the same card because of its artwork, when the frame (that
    /// all cards have) looks the same. Only for the left and right sides.
    pub fn other_artwork(&self) -> f32 {
        if self.width < OTHER_ARTWORK_STRIP {
            return 0.0;
        }
        let mean = |values: &[f32]| {
            let (mut sum, mut count) = (0.0, 0usize);
            for &v in values {
                if !v.is_nan() {
                    sum += v;
                    count += 1;
                }
            }
            sum / count.max(1) as f32
        };
        let (artwork, frame) = (ARTWORK_BLOCKS, ARTWORK_BLOCKS.end..BLOCKS);
        let score = mean(&self.block_scores[artwork.clone()]);
        if mean(&self.block_scores[frame]) < score + SAME_FRAME {
            return 0.0;
        }
        let different = mean(&self.block_tints[artwork]) / 10.0 - 2.0 * score;
        OTHER_ARTWORK.1 * (different - OTHER_ARTWORK.0).max(0.0)
    }

    /// The odds that this is a copy under a card turned by `turn` from its rectangle, if copies
    /// are seen in this `direction` in the picture (-1: never, 1: mostly).
    pub fn first_odds(&self, fine: bool, turn: f32, direction: f32) -> f32 {
        let (common, first) = if fine { FINE_FIRST_ODDS } else { FIRST_ODDS };
        dot(common, self.features())
            + dot(
                first,
                [
                    less(self.worst, 0.55),
                    self.shift.abs() as f32,
                    turn.abs(),
                    direction,
                    self.beyond,
                ],
            )
    }

    /// How much less likely this is the same card because of its colors.
    pub fn other_tint(&self) -> f32 {
        if self.worst > 0.65 {
            return 0.0;
        }
        let mut tints = self.block_tints.map(|t| if t.is_nan() { 0.0 } else { t });
        tints.sort_by(|a, b| b.total_cmp(a));
        OTHER_TINT.1 * (tints[1] - OTHER_TINT.0).max(0.0)
    }

    /// The odds that this is the next copy after the strips `before`.
    pub fn next_odds(&self, fine: bool, before: &[Strip]) -> f32 {
        let (common, next) = if fine { FINE_NEXT_ODDS } else { NEXT_ODDS };
        let mean = |f: fn(&Strip) -> f32| before.iter().map(f).sum::<f32>() / before.len() as f32;
        let last = before[before.len() - 1];
        let wider = (self.width as f32 / mean(|s| s.width as f32)).ln();
        dot(common, self.features())
            + dot(
                next,
                [
                    less(self.worst, 0.5),
                    (self.shift - last.shift).abs() as f32,
                    less(self.worst, last.worst),
                    less(self.score, last.score),
                    less(mean(|s| s.color), self.color),
                    mean(|s| s.score),
                    wider.max(0.0),
                    (-wider).max(0.0),
                    self.beyond,
                ],
            )
    }
}

/// The weights of the odds, in the order of [`Strip::features`], then of the others.
const FIRST_ODDS: ([f32; 16], [f32; 5]) = (
    [
        -1.9497, 1.1894, 0.4651, 0.5433, 0.9299, 0.9163, 1.0062, -4.2500, -1.5829, -0.0437,
        -0.0334, -0.8543, -0.0684, 0.0275, 0.0697, -0.5816,
    ],
    [-2.3148, -0.1288, -0.1060, 2.9133, -1.5354],
);
const NEXT_ODDS: ([f32; 16], [f32; 9]) = (
    [
        1.6723, 1.2659, 0.4368, 0.3817, 0.6949, 0.6156, 0.6031, -5.5323, 0.1492, -0.0194, -0.0053,
        0.2846, -0.0777, -0.0670, -0.0655, -0.2210,
    ],
    [
        -1.3511, -0.0126, -2.2770, -2.6273, -0.0325, 0.4296, 0.0631, -0.4249, -2.1808,
    ],
);
const FINE_FIRST_ODDS: ([f32; 16], [f32; 5]) = (
    [
        -2.8297, 0.3226, 0.1326, 1.5906, 0.7892, 0.7080, 1.2371, -3.1713, -1.1122, -0.0502,
        -0.0356, -0.6645, -0.2382, -0.0041, 0.0849, -0.5081,
    ],
    [-2.9756, -0.1382, -0.0173, 2.5152, -1.2895],
);
const FINE_NEXT_ODDS: ([f32; 16], [f32; 9]) = (
    [
        2.9702, 0.8760, 0.1983, 0.4779, 0.4714, 0.4330, 0.2761, -5.0088, -1.5272, -0.0297, -0.0174,
        0.0348, -0.1706, -0.0378, -0.0345, -0.3254,
    ],
    [
        -0.5633, -0.1655, -1.1793, -1.4983, -0.0073, 0.3277, -0.4434, -1.3934, -2.3928,
    ],
);

#[inline]
fn dot<const N: usize>(a: [f32; N], b: [f32; N]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// How much `value` is less than something.
#[inline]
fn less(value: f32, than: f32) -> f32 {
    (than - value).max(0.0)
}

/// `slant` at the last block, and the opposite at the first one.
#[inline]
fn slanted(slant: i32, b: usize) -> i32 {
    let half = (BLOCKS - 1) as f32 / 2.0;
    (slant as f32 * (b as f32 - half) / half).round() as i32
}

#[inline]
fn max_scored(a: Option<(f32, Match)>, b: Option<(f32, Match)>) -> Option<(f32, Match)> {
    match (a, b) {
        (Some(x), Some(y)) => Some(if y.0 > x.0 { y } else { x }),
        (a, None) => a,
        (None, b) => b,
    }
}

#[inline]
fn worst_score(scores: &[f32], n: usize) -> f32 {
    let mut a = f32::INFINITY;
    let mut b = f32::INFINITY;
    let mut c = f32::INFINITY;
    for &v in &scores[..n] {
        if v < a {
            c = b;
            b = a;
            a = v;
        } else if v < b {
            c = b;
            b = v;
        } else if v < c {
            c = v;
        }
    }
    if n >= 8 { c } else { b }
}

/// Precomputed `slanted(SLANTS[si], b)` offsets for all `(slant, block)` pairs.
fn slant_offsets() -> [[i32; BLOCKS]; SLANTS.len()] {
    std::array::from_fn(|si| std::array::from_fn(|b| slanted(SLANTS[si], b)))
}

/// The strip next to the card on top.
pub(super) fn first_strip(view: &View, scratch: &mut Scratch) -> Strip {
    let sides: &[i32] = if view.fine { &FINE_SIDES } else { &SIDES };
    next_strip(view, 0, &[0; BLOCKS], 0, sides, MAX_STRIP, false, scratch)
}

/// The strip that looks the most like a copy of the card on top, next to a card whose side is at
/// `edge` (by block). The side of the card on top is at `top`, or at one of `sides` if it is not
/// known yet.
///
/// When `self_pair` is `true`, compares two adjacent strips past `edge` against each other
/// (`[edge + side .. edge + side + w]` vs `[edge + side + w .. edge + side + 2*w]`) to detect a
/// different print stacked behind the card on top.
#[allow(clippy::too_many_arguments)]
pub(super) fn next_strip(
    view: &View,
    top: i32,
    edge: &[i32; BLOCKS],
    shift: i32,
    sides: &[i32],
    max_width: i32,
    self_pair: bool,
    scratch: &mut Scratch,
) -> Strip {
    let n_sides = sides.len();
    let n_widths = (max_width - MIN_STRIP + 1).clamp(1, WIDTHS as i32) as usize;
    let at = |w: usize, s: usize, e: usize| (w * SHIFTS + s) * n_sides + e;
    let (first, last) = (sides[0], sides[n_sides - 1]);

    let total_entries = n_widths * SHIFTS * n_sides;
    scratch.matches.clear();
    scratch.matches.resize(total_entries, [None; BLOCKS]);

    // Process one block at a time so card/copy per-row stats are computed once and stay in L1.
    for b in 0..BLOCKS {
        let edge_row = view.side + edge[b];
        let (c0, c1) = view.block(b);
        let block_len = c1 - c0;
        let inv_block_len = 1.0 / block_len as f32;

        // Reference rows used by this block across all widths:
        // - normal: `row - lag = view.side + top + (first + covered - width .. last)`
        // - self_pair: `row - width = edge_row + (first + covered .. last + max_width)`
        let (card_min, card_max) = if self_pair {
            (
                edge_row + first + (MIN_STRIP / 8).max(2),
                edge_row + last + max_width,
            )
        } else {
            (
                view.side + top + first + (max_width / 8).max(2) - max_width,
                view.side + top + last,
            )
        };
        let card_base = card_min.min(card_max);
        let card_len = (card_max - card_base).max(0) as usize;
        scratch.card_stats.clear();
        scratch.card_stats.resize(card_len, None);
        for (i, slot) in scratch.card_stats.iter_mut().enumerate() {
            if let Some(px) = view.row(card_base + i as i32, c0, c1) {
                *slot = Some(RowStat::of_row(px, inv_block_len));
            }
        }

        // Copy rows used by this block across all widths:
        let (copy_base, copy_end) = if self_pair {
            (
                edge_row + first + MIN_STRIP + (MIN_STRIP / 8).max(2),
                edge_row + last + 2 * max_width,
            )
        } else {
            (
                edge_row + first + (MIN_STRIP / 8).max(2),
                edge_row + last + max_width,
            )
        };
        let copy_len = (copy_end - copy_base).max(0) as usize;

        for s in 0..SHIFTS {
            let sh = shift + s as i32 - MAX_SHIFT;
            if sh.unsigned_abs() as usize > PAD {
                continue;
            }
            let (mc0, mc1) = ((c0 as i32 + sh) as usize, (c1 as i32 + sh) as usize);
            scratch.copy_stats.clear();
            scratch.copy_stats.resize(copy_len, None);
            for (i, slot) in scratch.copy_stats.iter_mut().enumerate() {
                if let Some(px) = view.row(copy_base + i as i32, mc0, mc1) {
                    *slot = Some(RowStat::of_row(px, inv_block_len));
                }
            }

            for w in 0..n_widths {
                let width = MIN_STRIP + w as i32;
                // the next card can have a sleeve, over the end of the strip
                let covered = (width / 8).max(2);
                let lag = if self_pair {
                    width
                } else {
                    edge[b] + width - top
                };
                let (from, end_row) = if self_pair {
                    (
                        edge_row + first + width + covered,
                        edge_row + last + 2 * width,
                    )
                } else {
                    (edge_row + first + covered, edge_row + last + width)
                };
                scratch.sums.clear();
                scratch.sums.push(Sums::default());
                let mut sum = Sums::default();
                for row in from..end_row {
                    let card_row = row - lag;
                    let ci = (card_row - card_base) as usize;
                    let di = (row - copy_base) as usize;
                    let (Some(ts), Some(cs)) = (
                        scratch.card_stats.get(ci).copied().flatten(),
                        scratch.copy_stats.get(di).copied().flatten(),
                    ) else {
                        break;
                    };
                    let card_start = card_row as usize * view.cols;
                    let copy_start = row as usize * view.cols;
                    sum.add_row_with_stats(
                        &view.pixels[card_start + c0..card_start + c1],
                        &view.pixels[copy_start + mc0..copy_start + mc1],
                        &ts,
                        &cs,
                        inv_block_len,
                    );
                    scratch.sums.push(sum);
                }
                let rows = (width - covered) as usize;
                let n = (rows * block_len) as f32;
                for (e, &side) in sides.iter().enumerate() {
                    // For the first strip of a card, at least half of the reference strip must lie
                    // inside the detected card rectangle (`side <= (width - covered) / 2`), so it
                    // compares the top card against copy 1 instead of comparing copy 1 against
                    // copy 2 (or background against background) outside the card.
                    if !self_pair && n_sides > 1 && !view.fine && side * 2 > width - covered {
                        continue;
                    }
                    let start = (side - first) as usize;
                    if let Some(end) = scratch.sums.get(start + rows) {
                        let m = end.since(&scratch.sums[start], n);
                        let sc = m.score();
                        // (under another card that isn't masked)
                        if sc < COVERED && view.maybe_covered(edge_row + side + width / 2, b) {
                            continue;
                        }
                        scratch.matches[at(w, s, e)][b] = Some((sc, m));
                    }
                }
            }
        }
    }

    // each block can be moved a bit (separable 1D max over shift s±2, then width w±1)
    let mut best = Strip::default();
    let mut best_rank = f32::MIN;
    let mut by_width = [f32::NEG_INFINITY; WIDTHS];
    let ws_len = n_widths * n_sides;
    scratch.shift_max.clear();
    scratch.shift_max.resize(ws_len, [None; BLOCKS]);
    scratch.close.clear();
    scratch.close.resize(ws_len, [None; BLOCKS]);
    let offsets = slant_offsets();

    for s in 2..SHIFTS - 2 {
        for w in 0..n_widths {
            for e in 0..n_sides {
                let dst = &mut scratch.shift_max[w * n_sides + e];
                *dst = scratch.matches[at(w, s - 2, e)];
                for s2 in s - 1..=s + 2 {
                    let src = &scratch.matches[at(w, s2, e)];
                    for b in 0..BLOCKS {
                        dst[b] = max_scored(dst[b], src[b]);
                    }
                }
            }
        }
        for w in 0..n_widths {
            let w_lo = w.saturating_sub(1);
            let w_hi = (w + 1).min(n_widths - 1);
            for e in 0..n_sides {
                let dst = &mut scratch.close[w * n_sides + e];
                *dst = scratch.shift_max[w_lo * n_sides + e];
                for w2 in w_lo + 1..=w_hi {
                    let src = &scratch.shift_max[w2 * n_sides + e];
                    for b in 0..BLOCKS {
                        dst[b] = max_scored(dst[b], src[b]);
                    }
                }
            }
        }
        for (w, by_width) in by_width[..n_widths].iter_mut().enumerate() {
            for (e, &side) in sides.iter().enumerate() {
                let side_pen = 0.002 * side.abs() as f32;
                for (si, &slant) in SLANTS.iter().enumerate() {
                    let off = &offsets[si];
                    let mut art0 = 0.0f32;
                    let mut art1 = 0.0f32;
                    let mut all0 = 0.0f32;
                    let mut all1 = 0.0f32;
                    let mut scores = [0.0f32; BLOCKS];
                    let mut n = 0usize;
                    for (b, &dw) in off.iter().enumerate() {
                        let wb = w as i32 + dw;
                        if wb < 0 || wb as usize >= n_widths {
                            continue;
                        }
                        if let Some((score, m)) = scratch.close[wb as usize * n_sides + e][b] {
                            art0 += m.art.0;
                            art1 += m.art.1 + NOISE;
                            all0 += m.all.0;
                            all1 += m.all.1 + NOISE;
                            scores[n] = score;
                            n += 1;
                        }
                    }
                    // (the slant of a short strip can't be told)
                    if n < MIN_BLOCKS || n < ENOUGH_BLOCKS && slant.abs() > 3 {
                        continue;
                    }
                    let worst = worst_score(&scores, n);
                    let (art, all) = (art0 / art1, all0 / all1);
                    let score = (art + all + worst) / 3.0;
                    *by_width = by_width.max(score);
                    // (straight strips near the detected card edge are more likely)
                    let rank = score
                        - 0.01 * (slant.abs() / 3) as f32
                        - side_pen
                        - if n < ENOUGH_BLOCKS {
                            FEW_BLOCKS_PENALTY
                        } else {
                            0.0
                        };
                    if rank > best_rank {
                        best_rank = rank;
                        let mut color_sum = 0.0f32;
                        let mut contrasts = (0.0f32, 0.0f32);
                        let mut colors = [0.0f32; BLOCKS];
                        let mut block_scores = [f32::NAN; BLOCKS];
                        let mut block_tints = [f32::NAN; BLOCKS];
                        let mut lowest = f32::INFINITY;
                        let mut ci = 0usize;
                        for (b, &dw) in off.iter().enumerate() {
                            let wb = w as i32 + dw;
                            if wb < 0 || wb as usize >= n_widths {
                                continue;
                            }
                            if let Some((sc, m)) = scratch.close[wb as usize * n_sides + e][b] {
                                block_scores[b] = sc;
                                block_tints[b] = m.tint;
                                color_sum += m.color;
                                contrasts.0 += m.contrasts.0 + NOISE;
                                contrasts.1 += m.contrasts.1 + NOISE;
                                colors[ci] = m.color;
                                lowest = lowest.min(sc);
                                ci += 1;
                            }
                        }
                        colors[..n].sort_by(f32::total_cmp);
                        best = Strip {
                            width: MIN_STRIP + w as i32,
                            slant,
                            shift: shift + s as i32 - MAX_SHIFT,
                            side,
                            blocks: n as f32,
                            art,
                            border: (all0 - art0) / (all1 - art1 + NOISE * n as f32),
                            all,
                            worst,
                            lowest,
                            score,
                            usual: 0.0,
                            color: color_sum / n as f32,
                            odd: colors[n - 2],
                            contrast: (contrasts.1 / contrasts.0).ln(),
                            beyond: 0.0,
                            block_scores,
                            block_tints,
                        };
                    }
                }
            }
        }
    }
    let beyond = (0..BLOCKS).filter(|&b| {
        view.maybe_covered(
            view.side + edge[b] + best.side + best.width_at(b) * 3 / 4,
            b,
        )
    });
    best.beyond = beyond.count() as f32 / BLOCKS as f32;
    // Compare the peak width against the usual score of other widths. When fewer than 4 widths
    // fit (a tiny sliver against the photo border), reject `DISTINCT`.
    let m_len = by_width[..n_widths]
        .iter()
        .filter(|v| v.is_finite())
        .count();
    if m_len < 4 {
        best.usual = best.score;
    } else {
        for v in &mut by_width[..n_widths] {
            if !v.is_finite() {
                *v = 0.0;
            }
        }
        by_width[..n_widths].sort_by(f32::total_cmp);
        best.usual = by_width[n_widths / 2];
    }
    best
}
