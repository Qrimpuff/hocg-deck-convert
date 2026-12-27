//! Strip correlation, feature extraction, and logistic-regression odds for stacked copies.

use super::view::{FIXED, View};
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

/// Sums of the pixels of some rows of a block: of their colors, of their squares, and of the
/// squares of the averages of the rows.
#[derive(Clone, Copy, Default)]
struct Sums {
    colors: [f64; 3],
    squares: f64,
    rows: f64,
}

impl Sums {
    #[inline]
    fn since(&self, before: &Self) -> ([f32; 3], f32, f32) {
        (
            std::array::from_fn(|c| (self.colors[c] - before.colors[c]) as f32),
            (self.squares - before.squares) as f32,
            (self.rows - before.rows) as f32,
        )
    }
}

/// The rows of a block of the card on top, or of its copies.
#[derive(Default)]
struct Rows {
    /// the first one
    base: i32,
    /// the sums of the ones before each
    sums: Vec<Sums>,
    /// the colors of each
    colors: Vec<[f32; 3]>,
    /// how many can be seen from each one
    seen: Vec<usize>,
}

impl Rows {
    /// The rows from `base` to `end`, and the columns from `c0` to `c1` of a view.
    fn read(&mut self, view: &View, (base, end): (i32, i32), (c0, c1): (usize, usize)) {
        self.base = base;
        self.sums.clear();
        self.colors.clear();
        self.seen.clear();
        let mut sums = Sums::default();
        for row in base..end {
            self.sums.push(sums);
            let pixels = view.fixed_row(row, c0, c1);
            self.seen.push(pixels.is_some().into());
            let (mut colors, mut squares) = ([0i32; 3], 0i32);
            for p in pixels.unwrap_or_default() {
                for c in 0..3 {
                    colors[c] += i32::from(p[c]);
                    squares += i32::from(p[c]) * i32::from(p[c]);
                }
            }
            let colors = colors.map(|c| c as f32 / FIXED);
            self.colors.push(colors);
            let row = colors.iter().map(|c| c * c).sum::<f32>() / (c1 - c0) as f32;
            for c in 0..3 {
                sums.colors[c] += f64::from(colors[c]);
            }
            sums.squares += f64::from(squares) / f64::from(FIXED * FIXED);
            sums.rows += f64::from(row);
        }
        self.sums.push(sums);
        for i in (0..self.seen.len().saturating_sub(1)).rev() {
            if self.seen[i] > 0 {
                self.seen[i] += self.seen[i + 1];
            }
        }
    }

    /// The index of a row, and how many can be seen from it.
    #[inline]
    fn from(&self, row: i32) -> (usize, usize) {
        let i = usize::try_from(row - self.base).unwrap_or(usize::MAX);
        (i, self.seen.get(i).copied().unwrap_or(0))
    }
}

/// What two rows have in common, and their averages.
#[inline]
fn in_common(a: &[[i16; 3]], b: &[[i16; 3]]) -> i32 {
    (a.as_flattened().iter().zip(b.as_flattened()))
        .map(|(&a, &b)| i32::from(a) * i32::from(b))
        .sum()
}

impl Match {
    /// Of the sums of the rows of a block (`n` pixels) of the card on top and of a copy, and of
    /// what their pixels and the averages of their rows have in common.
    #[inline]
    fn new(
        (a, aa, rows_a): ([f32; 3], f32, f32),
        (b, bb, rows_b): ([f32; 3], f32, f32),
        ab: f32,
        rows_ab: f32,
        n: f32,
    ) -> Self {
        let inv_n = 1.0 / n;
        let (mut va, mut vb, mut cov) = (aa, bb, ab);
        let mut mean = [0.0f32; 3];
        let mut color_sum = 0.0f32;
        for k in 0..3 {
            va -= a[k] * a[k] * inv_n;
            vb -= b[k] * b[k] * inv_n;
            cov -= a[k] * b[k] * inv_n;
            let diff = a[k] - b[k];
            mean[k] = diff * inv_n;
            color_sum += diff.abs();
        }
        let gray = (mean[0] + mean[1] + mean[2]) / 3.0;
        let tint =
            ((mean[0] - gray).powi(2) + (mean[1] - gray).powi(2) + (mean[2] - gray).powi(2)).sqrt();
        Self {
            art: (
                2.0 * (ab - rows_ab) * inv_n,
                (aa - rows_a + bb - rows_b) * inv_n,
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
    matches: Vec<[Match; BLOCKS]>,
    /// the scores of the matches
    scores: Vec<[f32; BLOCKS]>,
    shift_max: Vec<Best>,
    close: Vec<Best>,
    card: Rows,
    copy: Rows,
    /// what the rows before each have in common, and the averages of the rows
    common: Vec<(i64, f32)>,
}

/// The best scores of some matches by block, and which matches they are.
#[derive(Clone, Copy)]
struct Best {
    /// (the lowest one when the block can't be seen)
    scores: [f32; BLOCKS],
    of: [u32; BLOCKS],
}

impl Best {
    const NONE: Self = Self {
        scores: [f32::NEG_INFINITY; BLOCKS],
        of: [0; BLOCKS],
    };

    /// The ones of a match.
    #[inline]
    fn of(scores: &[[f32; BLOCKS]], i: usize) -> Self {
        Self {
            scores: scores[i],
            of: [i as u32; BLOCKS],
        }
    }

    #[inline]
    fn or(&mut self, other: &Self) {
        for b in 0..BLOCKS {
            let better = other.scores[b] > self.scores[b];
            self.scores[b] = if better {
                other.scores[b]
            } else {
                self.scores[b]
            };
            self.of[b] = if better { other.of[b] } else { self.of[b] };
        }
    }

    /// The score and the match of a block, if it can be seen.
    #[inline]
    fn get(&self, matches: &[[Match; BLOCKS]], b: usize) -> Option<(f32, Match)> {
        let score = self.scores[b];
        (score > f32::NEG_INFINITY).then(|| (score, matches[self.of[b] as usize][b]))
    }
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
    scratch
        .matches
        .resize(total_entries, [Match::default(); BLOCKS]);
    scratch.scores.clear();
    (scratch.scores).resize(total_entries, [f32::NEG_INFINITY; BLOCKS]);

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
        (scratch.card).read(view, (card_min, card_max), (c0, c1));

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

        for s in 0..SHIFTS {
            let sh = shift + s as i32 - MAX_SHIFT;
            if sh.unsigned_abs() as usize > PAD {
                continue;
            }
            let (mc0, mc1) = ((c0 as i32 + sh) as usize, (c1 as i32 + sh) as usize);
            (scratch.copy).read(view, (copy_base, copy_end), (mc0, mc1));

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
                let (card, copy) = (&scratch.card, &scratch.copy);
                let ((first_card, seen_card), (first_copy, seen_copy)) =
                    (card.from(from - lag), copy.from(from));
                let seen = seen_card
                    .min(seen_copy)
                    .min((end_row - from).max(0) as usize);
                scratch.common.clear();
                scratch.common.push((0, 0.0));
                let (mut common, mut averages) = (0, 0.0);
                let card_rows = view.fixed_rows(from - lag, c0, c1);
                let copy_rows = view.fixed_rows(from, mc0, mc1);
                for (i, (a, b)) in card_rows.zip(copy_rows).take(seen).enumerate() {
                    common += i64::from(in_common(a, b));
                    let (a, b) = (card.colors[first_card + i], copy.colors[first_copy + i]);
                    averages += (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]) * inv_block_len;
                    scratch.common.push((common, averages));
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
                    if let Some(end) = scratch.common.get(start + rows) {
                        let before = scratch.common[start];
                        let since = |rows_of: &Rows, first: usize| {
                            let first = first + start;
                            rows_of.sums[first + rows].since(&rows_of.sums[first])
                        };
                        let m = Match::new(
                            since(card, first_card),
                            since(copy, first_copy),
                            (end.0 - before.0) as f32 / (FIXED * FIXED),
                            end.1 - before.1,
                            n,
                        );
                        let sc = m.score();
                        // (under another card that isn't masked)
                        if sc < COVERED && view.maybe_covered(edge_row + side + width / 2, b) {
                            continue;
                        }
                        scratch.matches[at(w, s, e)][b] = m;
                        scratch.scores[at(w, s, e)][b] = sc;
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
    scratch.shift_max.resize(ws_len, Best::NONE);
    scratch.close.clear();
    scratch.close.resize(ws_len, Best::NONE);
    let offsets = slant_offsets();

    for s in 2..SHIFTS - 2 {
        for w in 0..n_widths {
            for e in 0..n_sides {
                let dst = &mut scratch.shift_max[w * n_sides + e];
                *dst = Best::of(&scratch.scores, at(w, s - 2, e));
                for s2 in s - 1..=s + 2 {
                    dst.or(&Best::of(&scratch.scores, at(w, s2, e)));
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
                    dst.or(&scratch.shift_max[w2 * n_sides + e]);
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
                        if let Some((score, m)) =
                            scratch.close[wb as usize * n_sides + e].get(&scratch.matches, b)
                        {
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
                            if let Some((sc, m)) =
                                scratch.close[wb as usize * n_sides + e].get(&scratch.matches, b)
                            {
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
