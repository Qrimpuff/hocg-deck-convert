//! Recovery of the cards partly under others: the stacks of a deck laid side by side or in rows,
//! where each one covers a side of the next, or the bottom of the row above.
//!
//! A card under others can't look like a whole illustration, but what can be seen of its artwork
//! is compared with the same part of the illustrations (see [`crate::partial`]). Windows are
//! first screened by the bits of their [`ArtHash`], as if one of their sides was hidden. The
//! closest ones are then moved, turned, and resized to where they look the most like the card,
//! with as much of the artwork as can be seen.
//!
//! The playmat also has artworks: a part of one must look much more like a card than like any
//! other, two of the sides that can be seen must be on lines, and the cards are all about the
//! same size.

use crate::edges::Edges;
use crate::field::Fields;
use crate::grid::art_scan_windows;
use crate::integral::Integral;
use crate::matcher::{ACCEPT, Found, Matcher};
use crate::partial::{Artworks, Changes, Partial};
use crate::rect::{CARD_RATIO, Rect};
use hocg_fan_sim_assets_model::ArtHash;
use hocg_fan_sim_assets_model::art_hash::{SAMPLES, WINDOW};
use std::collections::HashSet;
use std::sync::Arc;

/// The cells of an artwork (columns, rows).
const COLS: usize = 8;
const ROWS: usize = 6;
const DIRECTIONS: usize = 4;

/// The cells of an artwork that can be seen: the first column and the one after the last, and the
/// same for the rows.
type Cells = [usize; 4];
/// The parts of an artwork looked for: without its right side, its left, its bottom, or its top.
const PARTS: [Cells; 4] = [
    [0, 5, 0, ROWS],
    [3, COLS, 0, ROWS],
    [0, COLS, 0, 4],
    [0, COLS, 2, ROWS],
];
/// The narrowest part, in cells.
const MIN_CELLS: usize = 3;

/// How certain a window must be of a part to be tried.
const SCREENED: f32 = 6.0;
/// How much of its sides must be on lines (one of the left and right ones, and one of the top and
/// bottom ones: from 0 to 2), and how much more certain a window is for each one.
const ON_LINES: f32 = 1.1;
const LINE: f32 = 2.0;
/// The windows screened at a step, and the ones tried at most.
const CHUNK: usize = 250;
const TRIES: usize = 120;
/// The windows of the size of the cards: turn, step in card sizes, at most this many windows.
const SCAN: [(f32, f32, f32); 3] = [
    (0.0, 0.07, 12000.0),
    (-6.0, 0.08, 12000.0),
    (6.0, 0.08, 12000.0),
];
/// Next to the cards recovered, where there are likely others: how certain a window must be, and
/// the steps between them along the row, across it, and how far (in card sizes).
const SCREENED_IN_ROW: f32 = 4.5;
const ROW_STEPS: (f32, f32) = (0.04, 0.04);
const ROW_REACH: f32 = 1.2;
/// The cards most like a window that are tried there.
const CARDS: usize = 2;
const CARDS_IN_ROW: usize = 5;
/// The steps a card is moved by to where it looks the most like one (in card widths), and how
/// much larger or smaller it can be, and turned.
const STEPS: [f32; 3] = [0.04, 0.02, 0.01];
const RESIZED: f32 = 0.15;
const TURNED: f32 = 14.0;
/// The width of a card over its height, seen from a bit of an angle.
const RATIOS: std::ops::RangeInclusive<f32> = 0.63..=0.8;
/// An uncertain card turned this much more than the others can be the strips of some of them.
const ASKEW: f32 = 7.0;
/// How much more likely a place is with a side on a line, and how much less certain the card can
/// be there.
const ON_SIDE: f32 = 5.0;
const MOVED: f32 = 4.0;
/// Under this certainty, it isn't worth to look closer.
const UNLIKE: f32 = 8.0;

/// How much a card must look like it (see [`Look::score`]): without knowing the size of the cards,
const SURE: f32 = 20.0;
/// and when it is about as large as the others (it is uncertain until [`SURE`]).
const LIKELY: f32 = 18.0;
/// How much more certain it must be than any other card, and how much its sides must be on lines.
const MARGIN: f32 = 5.5;
/// The same for a card in the row of others.
const LIKELY_IN_ROW: f32 = 17.0;
const ROW: f32 = 1.6;
const IN_ROW: f32 = 0.12;
const MARGIN_IN_ROW: f32 = 4.5;
const SIDES: f32 = 0.55;
/// A line inside of the artwork is the side of another card when it is on an edge this much: with
/// this many, at least this far from each other (in card widths), there isn't a card.
const FULL_LINE: f32 = 0.95;
const LINES_APART: f32 = 0.05;
const LINES: usize = 2;
/// How much of the side of a card over another one is on a line.
const UNDER_LINE: f32 = 0.6;
/// How many cells of an uncertain card must be seen.
const ENOUGH_CELLS: usize = 18;
/// Cards with sizes this close are about as large.
const SAME_SIZE: f32 = 0.15;
/// The sizes of cards looked for.
const SIZES: usize = 2;
/// With this many cards of the same size, the ones this much larger or smaller are not cards.
const MANY: usize = 3;
const OTHER_SIZE: f32 = 1.6;
/// A card this much wider than the others has a part of the next one.
const TOO_LARGE: f32 = 1.1;
/// How much of a window can be on a card found, and of what can be seen of a card.
const ON_CARD: f32 = 0.48;
const SEEN_ON_CARD: f32 = 0.35;
/// How much two copies of a card can overlap: more are in the same stack (see [`crate::stacks`]).
const SAME_STACK: f32 = 0.3;

/// The columns of a row of bits (32, two rows per word): the first 3, the next 2, and the rest.
const SIDE: u64 = 0xfff | 0xfff << 32;
const COLUMNS: [u64; 3] = [SIDE, 0xff000 | 0xff000 << 32, SIDE << 20];
/// With more different bits than this (2 out of 5) parts of artworks aren't close: without some
/// columns (30 cells), and without some rows (32 cells).
const FAR_APART_SIDE: u32 = (30 * DIRECTIONS as u32) * 2 / 5;
const FAR_APART_ROWS: u32 = (32 * DIRECTIONS as u32) * 2 / 5;

/// The bits of an [`ArtHash`], to compare a part of it.
struct Bits {
    a: [u64; 3],
    b: [u64; 3],
}

impl Bits {
    fn new(art: &ArtHash) -> Self {
        let bytes = art.to_bytes();
        let (words, _) = bytes.as_chunks::<8>();
        Self {
            a: std::array::from_fn(|i| u64::from_le_bytes(words[i])),
            b: std::array::from_fn(|i| u64::from_le_bytes(words[3 + i])),
        }
    }

    /// Whether a part of two artworks could be close: what the light changes the most towards is.
    #[inline]
    fn could_be(&self, other: &Self) -> bool {
        let mut parts = [[0u32; 3]; 3];
        for (k, part) in parts.iter_mut().enumerate() {
            let bits = self.a[k] ^ other.a[k];
            *part = COLUMNS.map(|columns| (bits & columns).count_ones());
        }
        let [left, middle, right] = [0, 1, 2].map(|c| parts[0][c] + parts[1][c] + parts[2][c]);
        let [top, between, bottom] = parts.map(|rows| rows.iter().sum::<u32>());
        // (by the bits of each of the [`PARTS`])
        (left + middle).min(middle + right) <= FAR_APART_SIDE
            || (top + between).min(between + bottom) <= FAR_APART_ROWS
    }

    /// The distance between each of the [`PARTS`] of two artworks (see [`ArtHash::dist`]).
    #[inline]
    fn distances(&self, other: &Self) -> [u32; 4] {
        let mut parts = [[0u32; 3]; 3];
        for (k, part) in parts.iter_mut().enumerate() {
            let (aa, ab) = (self.a[k] ^ other.a[k], self.a[k] ^ other.b[k]);
            let (ba, bb) = (self.b[k] ^ other.a[k], self.b[k] ^ other.b[k]);
            for (distance, columns) in part.iter_mut().zip(COLUMNS) {
                let count = |bits: u64| (bits & columns).count_ones();
                *distance = 4 * count(aa) + 2 * (count(ab) + count(ba)) + count(bb);
            }
        }
        let [left, middle, right] = [0, 1, 2].map(|c| parts[0][c] + parts[1][c] + parts[2][c]);
        let [top, between, bottom] = parts.map(|rows| rows.iter().sum::<u32>());
        [
            left + middle,
            middle + right,
            top + between,
            between + bottom,
        ]
    }
}

/// How surely a distance between two parts of artworks is not by chance (like
/// [`Artworks::certainty_of`]).
fn certainty(distance: u32, cells: usize) -> f32 {
    let n = (cells * DIRECTIONS) as f32;
    let similarity = (9.0 * n - 2.0 * distance as f32) / (5.0 * n);
    similarity.clamp(-0.99, 0.99).atanh() * (n - 3.0).sqrt()
}

/// A window that could be a part of a card.
#[derive(Debug, Clone, Copy)]
struct Window {
    score: f32,
    /// what can be seen of it, in [`PARTS`]
    part: usize,
    rect: Rect,
}

/// Where a part of a card is.
#[derive(Debug, Clone, Copy)]
struct Look {
    rect: Rect,
    cells: Cells,
    card: usize,
    /// the entry of its closest artwork
    entry: usize,
    certainty: f32,
    /// how much more certain it is than any other card
    margin: f32,
    /// how much of its sides are on lines: the left or right one, and the top or bottom one
    sides: [f32; 2],
}

impl Look {
    fn score(&self) -> f32 {
        self.certainty + self.margin + 4.0 * (self.sides[0] + self.sides[1] - 1.5)
    }

    /// Where its artwork can be seen.
    fn seen(&self) -> Rect {
        let [left, right, top, bottom] = self.cells.map(|v| v as f32);
        let (cw, ch) = (WINDOW[2] / COLS as f32, WINDOW[3] / ROWS as f32);
        let r = &self.rect;
        Rect::upright(
            r.x + r.w * (WINDOW[0] + left * cw),
            r.y + r.h * (WINDOW[1] + top * ch),
            r.w * (right - left) * cw,
            r.h * (bottom - top) * ch,
        )
    }
}

/// What the cards are looked for in.
pub(crate) struct View<'a> {
    pub edges: &'a Edges,
    pub integral: &'a Integral,
    pub matcher: &'a Matcher,
}

impl View<'_> {
    /// How much of a left or right side of a rectangle, and of a top or bottom one, is on a line.
    fn sides(&self, r: &Rect) -> [f32; 2] {
        best_sides(self.edges.sides(r))
    }

    /// How the light changes over the artwork of a card.
    fn changes(&self, r: &Rect) -> Changes {
        let mut light = [0.0; SAMPLES.0 * SAMPLES.1];
        self.integral.light_art_into(r, WINDOW, &mut light);
        Changes::new(&light)
    }

    /// Some cells of the artwork of a card.
    fn part(&self, r: &Rect, cells: Cells) -> Partial {
        Partial::of_cells(&self.changes(r), cells)
    }

    fn look(&self, artworks: &Artworks, rect: Rect, cells: Cells, card: usize) -> Option<Look> {
        Self::look_at(&self.changes(&rect), artworks, rect, cells, card)
    }

    fn look_at(
        changes: &Changes,
        artworks: &Artworks,
        rect: Rect,
        cells: Cells,
        card: usize,
    ) -> Option<Look> {
        let part = Partial::of_cells(changes, cells);
        let (certainty, entry) = artworks.certainty_of(&part, card)?;
        Some(Look {
            rect,
            cells,
            card,
            entry,
            certainty,
            margin: 0.0,
            sides: [0.0; 2],
        })
    }

    /// Moves a card to where it looks the most like one, by smaller and smaller steps, with as
    /// much of its artwork as can be seen.
    fn fit(&self, artworks: &Artworks, start: Look) -> Look {
        let mut best = start;
        // (where it was before looks less like it)
        let mut before = None;
        for step in STEPS {
            for _ in 0..8 {
                let r = best.rect;
                let changes = self.changes(&r);
                let s = step * r.w;
                let sizes = |of: f32| of * (1.0 - RESIZED)..=of * (1.0 + RESIZED);
                let moved = |dx: f32, dy: f32, dw: f32, dh: f32, turn: f32| {
                    let (w, h) = (r.w + dw, r.h + dh);
                    let ok = sizes(start.rect.w).contains(&w)
                        && sizes(start.rect.h).contains(&h)
                        && RATIOS.contains(&(w / h));
                    ok.then_some(Rect {
                        x: r.x + dx - dw / 2.0,
                        y: r.y + dy - dh / 2.0,
                        w,
                        h,
                        a: (r.a + turn).clamp(-TURNED, TURNED),
                    })
                };
                let turn = step * 75.0;
                let (sh, size) = (s / CARD_RATIO, step * r.w);
                let moves = [
                    moved(s, 0.0, 0.0, 0.0, 0.0),
                    moved(-s, 0.0, 0.0, 0.0, 0.0),
                    moved(0.0, s, 0.0, 0.0, 0.0),
                    moved(0.0, -s, 0.0, 0.0, 0.0),
                    moved(0.0, 0.0, size, sh, 0.0),
                    moved(0.0, 0.0, -size, -sh, 0.0),
                    moved(0.0, 0.0, size, 0.0, 0.0),
                    moved(0.0, 0.0, -size, 0.0, 0.0),
                    moved(0.0, 0.0, 0.0, sh, 0.0),
                    moved(0.0, 0.0, 0.0, -sh, 0.0),
                    moved(0.0, 0.0, 0.0, 0.0, turn),
                    moved(0.0, 0.0, 0.0, 0.0, -turn),
                ];
                let moves = (moves.into_iter().flatten())
                    .filter(|moved| *moved != r && Some((*moved, best.cells)) != before)
                    .filter_map(|r| self.look(artworks, r, best.cells, best.card));
                let parts = (0..4).flat_map(|side| {
                    [-1, 1].map(|d| {
                        let mut cells = best.cells;
                        cells[side] = cells[side].saturating_add_signed(d);
                        cells
                    })
                });
                let parts = parts.filter(|cells| {
                    let [left, right, top, bottom] = cells;
                    left + MIN_CELLS <= *right
                        && *right <= COLS
                        && top + MIN_CELLS <= *bottom
                        && *bottom <= ROWS
                        && *cells != best.cells
                });
                let parts = parts
                    .filter_map(|cells| Self::look_at(&changes, artworks, r, cells, best.card));
                let next = moves
                    .chain(parts)
                    .max_by(|a, b| a.certainty.total_cmp(&b.certainty));
                match next {
                    Some(next) if next.certainty > best.certainty + 0.02 => {
                        before = Some((r, best.cells));
                        best = next;
                    }
                    _ => break,
                }
            }
            if best.certainty < UNLIKE {
                break;
            }
        }
        best
    }

    /// Moves a card to the lines of its sides that can be seen, if it still looks like it: its
    /// artwork alone doesn't tell exactly where it is.
    fn place(&self, artworks: &Artworks, look: Look, (w, h): (f32, f32)) -> Look {
        let [left, right, top, _] = look.cells;
        let score = |look: &Look| {
            let r = &look.rect;
            let column = |c: usize| r.w * (WINDOW[0] + WINDOW[2] * c as f32 / COLS as f32 - 0.5);
            let along = (column(left), column(right));
            let down = (-r.h * 0.42, r.h * 0.08);
            let side = |at: f32, (from, to): (f32, f32), vertical: bool| {
                self.edges.turned_side_support(r, vertical, at, from, to)
            };
            let mut on = 0.0f32;
            if left == 0 {
                on = side(-r.w / 2.0, down, true);
            }
            if right == COLS {
                on = on.max(side(r.w / 2.0, down, true));
            }
            if top == 0 {
                on += side(-r.h / 2.0, along, false);
            }
            look.certainty + ON_SIDE * on
        };
        let r = look.rect;
        // (from the corner that can be seen)
        let x = if left == 0 { r.x } else { r.x + r.w - w };
        let start = Rect { x, w, h, ..r };
        let Some(start) = self.look(artworks, start, look.cells, look.card) else {
            return look;
        };
        let mut best = (score(&start), start);
        for step in [0.03, 0.015, 0.0075] {
            for _ in 0..12 {
                let r = best.1.rect;
                let s = step * r.w;
                let moved = |dx: f32, dy: f32, turn: f32| Rect {
                    x: r.x + dx,
                    y: r.y + dy,
                    a: (r.a + turn).clamp(-TURNED, TURNED),
                    ..r
                };
                // (turned about its corner too)
                let turn = step * 60.0;
                let lean = turn.to_radians();
                let (u, v) = (if left == 0 { r.w / 2.0 } else { -r.w / 2.0 }, r.h / 2.0);
                let next = [
                    moved(s, 0.0, 0.0),
                    moved(-s, 0.0, 0.0),
                    moved(0.0, s, 0.0),
                    moved(0.0, -s, 0.0),
                    moved(0.0, 0.0, turn),
                    moved(0.0, 0.0, -turn),
                    moved(-v * lean, u * lean, turn),
                    moved(v * lean, -u * lean, -turn),
                ]
                .into_iter()
                .filter_map(|r| self.look(artworks, r, look.cells, look.card))
                .map(|look| (score(&look), look))
                .max_by(|a, b| a.0.total_cmp(&b.0));
                match next {
                    Some(next) if next.0 > best.0 + 0.02 => best = next,
                    _ => break,
                }
            }
        }
        if best.1.certainty < look.certainty - MOVED {
            return look;
        }
        Look {
            rect: best.1.rect,
            ..look
        }
    }

    /// The card, without its sides under others: up to the line where the other card starts, if
    /// there is one by the last cell that can be seen.
    fn not_under(&self, look: &Look) -> Rect {
        let r = &look.rect;
        let [left, right, top, bottom] = look.cells;
        let column = |c: f32| r.w * (WINDOW[0] + WINDOW[2] * c / COLS as f32 - 0.5);
        let row = |c: f32| r.h * (WINDOW[1] + WINDOW[3] * c / ROWS as f32 - 0.5);
        let (along, down) = (
            (column(left as f32), column(right as f32)),
            (row(top as f32), row(bottom as f32)),
        );
        // (over the next cell)
        let end = |at: f32, cell: f32, vertical: bool, (from, to): (f32, f32)| {
            let steps = cell.abs().ceil() as i32;
            (0..=steps)
                .map(|step| at + cell * step as f32 / steps.max(1) as f32)
                .map(|at| {
                    (
                        self.edges.turned_side_support(r, vertical, at, from, to),
                        at,
                    )
                })
                .filter(|(on, _)| *on >= UNDER_LINE)
                .max_by(|a, b| a.0.total_cmp(&b.0))
                .map_or(at, |(_, at)| at)
        };
        let (cw, ch) = (column(1.0) - column(0.0), row(1.0) - row(0.0));
        r.with_sides(
            if left == 0 {
                -r.w / 2.0
            } else {
                end(along.0, -cw, true, down)
            },
            if top == 0 {
                -r.h / 2.0
            } else {
                end(down.0, -ch, false, along)
            },
            if right == COLS {
                r.w / 2.0
            } else {
                end(along.1, cw, true, down)
            },
            if bottom == ROWS {
                r.h / 2.0
            } else {
                end(down.1, ch, false, along)
            },
        )
    }

    /// Whether an uncertain card turned unlike the others is across the strips of some of them.
    fn is_askew(&self, r: &Rect, cells: Cells, usual: f32) -> bool {
        (r.a - usual).abs() >= ASKEW && self.is_across(&Rect { a: usual, ..*r }, cells, false)
    }

    /// Whether something is across the strips of other cards: there are lines from one of its sides
    /// to the other, where they end. (The artworks of some cards have some across.)
    fn is_across(&self, r: &Rect, cells: Cells, sure: bool) -> bool {
        let [left, right, top, bottom] = cells.map(|v| v as f32);
        let column = |c: f32| r.w * (WINDOW[0] + WINDOW[2] * c / COLS as f32 - 0.5);
        let row = |c: f32| r.h * (WINDOW[1] + WINDOW[3] * c / ROWS as f32 - 0.5);
        // (not next to the sides)
        let lines = |vertical: bool, from: f32, to: f32, along: (f32, f32)| {
            let on = |at: i64| {
                (self.edges).turned_side_support(r, vertical, at as f32, along.0, along.1)
            };
            let apart = (r.w * LINES_APART).ceil() as i64;
            let mut lines = 0;
            let mut last = i64::MIN;
            for at in from.ceil() as i64..=to.floor() as i64 {
                if at >= last.saturating_add(apart) && on(at) >= FULL_LINE {
                    lines += 1;
                    last = at;
                }
            }
            lines
        };
        let down = (row(top), row(bottom));
        let along = (column(left), column(right));
        lines(true, column(left + 0.4), column(right - 0.4), down) >= LINES
            || !sure && lines(false, row(top + 0.4), row(bottom - 0.4), along) >= LINES
    }

    /// What a window looks like the most, if it looks enough like a card.
    fn recognize(&self, artworks: &Artworks, window: &Window, in_row: bool) -> Option<Look> {
        let cards = if in_row { CARDS_IN_ROW } else { CARDS };
        let cells = PARTS[window.part];
        let part = self.part(&window.rect, cells);
        let mut best = (artworks.rank(&[&part], &[0.0], 4.0, false).iter())
            .take(cards)
            .filter_map(|r| self.look(artworks, window.rect, cells, r.card))
            .map(|look| self.fit(artworks, look))
            .max_by(|a, b| a.certainty.total_cmp(&b.certainty))
            .filter(|look| look.certainty >= UNLIKE)?;
        // (the other cards take the longest to compare)
        best.sides = self.sides(&best.rect);
        if best.sides.iter().any(|s| *s < SIDES) {
            return None;
        }
        let part = self.part(&best.rect, best.cells);
        if artworks.has_same_lines_only(&part, best.card) {
            return None;
        }
        let others = artworks.rank(&[&part], &[0.0], 3.0, false);
        let other = others.iter().find(|r| r.card != best.card);
        best.margin = best.certainty - other.map_or(3.0, |r| r.certainty);
        (best.margin >= MARGIN_IN_ROW
            && !self.is_across(&best.rect, best.cells, best.score() >= SURE))
        .then_some(best)
    }
}

/// How most of some cards are turned, if there are enough.
fn usual_turn(turns: impl Iterator<Item = f32>) -> Option<f32> {
    let mut turns: Vec<f32> = turns.collect();
    turns.sort_by(f32::total_cmp);
    (turns.len() >= MANY).then(|| turns[turns.len() / 2])
}

/// The best of the left and right sides, and of the top and bottom ones.
fn best_sides([left, top, right, bottom]: [f32; 4]) -> [f32; 2] {
    [left.max(right), top.max(bottom)]
}

/// Whether two widths of cards are about the same.
fn same_size(a: f32, b: f32) -> bool {
    (a / b).max(b / a) <= 1.0 + SAME_SIZE
}

/// Whether two widths are too different to be the ones of the cards of a picture.
fn other_size(a: f32, b: f32) -> bool {
    (a / b).max(b / a) >= OTHER_SIZE
}

/// Whether a rectangle is about as large as a card, next to it in its row.
fn is_in_row(card: &Rect, r: &Rect) -> bool {
    let (sin, cos) = card.a.to_radians().sin_cos();
    let (dx, dy) = (
        r.x + r.w / 2.0 - card.x - card.w / 2.0,
        r.y + r.h / 2.0 - card.y - card.h / 2.0,
    );
    let (along, across) = (dx * cos + dy * sin, dy * cos - dx * sin);
    same_size(card.w, r.w) && along.abs() < ROW * card.w && across.abs() < IN_ROW * card.h
}

/// Stepwise search of the cards partly under others: some windows, or a try, per step.
pub(crate) struct Covered {
    artworks: Arc<Artworks>,
    bits: Vec<Bits>,
    /// the picture is flat (a screenshot): a card of another size is one of another section
    is_flat: bool,
    /// the size of the windows, if it is the one of the cards
    size: Option<f32>,
    /// the sizes to look for next
    sizes: Vec<f32>,
    /// the windows of this size are screened again
    again: bool,
    /// the windows are in the rows of the cards recovered
    in_rows: bool,
    /// the windows to screen, and the next one
    windows: Vec<Rect>,
    next: usize,
    fields: Fields,
    /// the ones that could be cards, then the ones to try (the last first)
    tries: Vec<Window>,
    screened: bool,
    /// what the windows tried look like
    looks: Vec<Look>,
    /// the cards recovered
    cards: Vec<Look>,
}

impl Covered {
    /// From the rectangles that were not cards: they show the size of the cards.
    pub(crate) fn new(matcher: &Matcher, rejected: Vec<Rect>, is_flat: bool) -> Self {
        Self {
            artworks: matcher.artworks(),
            bits: matcher.index.unique_arts.iter().map(Bits::new).collect(),
            is_flat,
            size: None,
            sizes: vec![],
            again: false,
            in_rows: false,
            windows: rejected,
            next: 0,
            fields: Fields::default(),
            tries: vec![],
            screened: false,
            looks: vec![],
            cards: vec![],
        }
    }

    pub(crate) fn progress(&self) -> f32 {
        let part = |next: usize, len: usize| next as f32 / len.max(1) as f32;
        let done = if self.screened {
            1.0 - 0.8 * part(self.tries.len(), TRIES).min(1.0)
        } else {
            0.2 * part(self.next, self.windows.len())
        };
        // (the ones in the rows take the longest, when there are any)
        let (from, to) = match self.size {
            None => (0.0, 0.2),
            Some(_) if self.in_rows => (0.55, 1.0),
            Some(_) => (0.2, 0.55),
        };
        from + (to - from) * done
    }

    /// Does a step, with the cards found before: the ones that can't be cards with the ones
    /// recovered are dropped. Returns `true` when it is done.
    pub(crate) fn step(&mut self, view: &View, found: &mut Vec<Found>, w: f32, h: f32) -> bool {
        if !self.screened {
            if self.next == 0 && self.size.is_none() {
                let sure = found.iter().filter(|f| !f.uncertain);
                if let Some(turn) = usual_turn(sure.map(|f| f.rect.a)) {
                    let all = [0, COLS, 0, ROWS];
                    found.retain(|f| !f.uncertain || !view.is_askew(&f.rect, all, turn));
                }
            }
            let end = (self.next + CHUNK).min(self.windows.len());
            for i in self.next..end {
                self.screen(view, found, self.windows[i]);
            }
            self.next = end;
            if end == self.windows.len() {
                self.screened = true;
                self.tries = best_apart(std::mem::take(&mut self.tries), self.in_rows);
            }
            return false;
        }
        if let Some(window) = self.tries.pop() {
            let look = view.recognize(&self.artworks, &window, self.in_rows);
            self.looks.extend(look);
            return false;
        }
        self.keep(found);
        let dropped = self.drop_others(found);
        if self.size.is_none() {
            self.sizes = self.sizes_of(found);
        } else if self.cards.len() >= MANY {
            self.sizes.clear();
            // (there can be cards where the ones dropped were)
            if dropped && !self.again {
                self.again = true;
                self.sizes.extend(self.size);
            }
        }
        let Some(size) = self.sizes.pop() else {
            if self.in_rows || self.cards.len() < MANY {
                return true;
            }
            self.in_rows = true;
            self.windows = self.next_to_cards(found, w, h);
            (self.next, self.screened) = (0, false);
            return false;
        };
        self.size = Some(size);
        self.windows = (SCAN.iter())
            .flat_map(|&(a, step, max)| {
                art_scan_windows((size, size / CARD_RATIO), w, h, a, step, max)
            })
            .collect();
        (self.next, self.screened) = (0, false);
        false
    }

    /// The windows in the rows of the cards found, of the size of each one.
    fn next_to_cards(&self, found: &[Found], w: f32, h: f32) -> Vec<Rect> {
        let mut windows = vec![];
        let mut places = HashSet::new();
        let cards = (found.iter().map(|f| f.rect)).chain(self.cards.iter().map(|c| c.rect));
        for r in cards {
            let (along, across) = (r.w * ROW_STEPS.0, r.h * ROW_STEPS.1);
            let steps = (ROW_REACH / ROW_STEPS.0) as i32;
            let (sin, cos) = r.a.to_radians().sin_cos();
            for (u, v) in (-steps..=steps).flat_map(|u| (-1..=1).map(move |v| (u, v))) {
                let (u, v) = (u as f32 * along, v as f32 * across);
                let window = Rect {
                    x: r.x + u * cos - v * sin,
                    y: r.y + u * sin + v * cos,
                    ..r
                };
                let inside = window.x > -0.15 * r.w
                    && window.y > -0.12 * r.h
                    && window.x < w - 0.6 * r.w
                    && window.y < h - 0.6 * r.h;
                let place = ((window.x / along) as i32, (window.y / across) as i32);
                if inside && places.insert(place) {
                    windows.push(window);
                }
            }
        }
        windows
    }

    /// Compares a window with the parts of the illustrations.
    fn screen(&mut self, view: &View, found: &[Found], rect: Rect) {
        let cards = (found.iter().map(|f| &f.rect)).chain(self.cards.iter().map(|c| &c.rect));
        if cards.into_iter().any(|r| r.overlap(&rect) > ON_CARD) {
            return;
        }
        let sides = (best_sides(view.edges.about_sides(&rect)).iter()).sum::<f32>();
        if sides < ON_LINES {
            return;
        }
        let hash = (view.matcher).art_hash_of_window(&mut self.fields, view.integral, &rect);
        let Some((art, rect)) = hash else {
            return;
        };
        let art = Bits::new(&art);
        let mut closest = [u32::MAX; 4];
        for other in self.bits.iter().filter(|other| art.could_be(other)) {
            for (closest, distance) in closest.iter_mut().zip(art.distances(other)) {
                *closest = distance.min(*closest);
            }
        }
        for (part, ([left, right, top, bottom], closest)) in
            PARTS.into_iter().zip(closest).enumerate()
        {
            let certainty = certainty(closest, (right - left) * (bottom - top));
            if certainty
                > if self.in_rows {
                    SCREENED_IN_ROW
                } else {
                    SCREENED
                }
            {
                self.tries.push(Window {
                    score: certainty + LINE * sides,
                    part,
                    rect,
                });
            }
        }
    }

    /// Keeps what looks like cards, the closest first. The others can be ones when more is known:
    /// the size of the cards, or the ones next to them.
    fn keep(&mut self, found: &[Found]) {
        let mut looks = std::mem::take(&mut self.looks);
        looks.sort_by(|a, b| b.score().total_cmp(&a.score()));
        looks.retain(|look| {
            let kept = self.is_card(look, found);
            if kept {
                self.cards.push(*look);
            }
            !kept && look.score() >= LIKELY_IN_ROW
        });
        self.looks = looks;
    }

    fn is_card(&self, look: &Look, found: &[Found]) -> bool {
        let cards = || {
            let found = found.iter().filter(|f| !f.uncertain).map(|f| &f.rect);
            found.chain(self.cards.iter().map(|c| &c.rect))
        };
        let (likely, margin) = match self.size {
            None => (SURE, MARGIN),
            Some(_) if cards().any(|r| is_in_row(r, &look.rect)) => (LIKELY_IN_ROW, MARGIN_IN_ROW),
            Some(_) => (LIKELY, MARGIN),
        };
        if look.score() < likely || look.margin < margin {
            return false;
        }
        // (a small part can look like another card by chance)
        let [left, right, top, bottom] = look.cells;
        if look.score() < SURE && (right - left) * (bottom - top) < ENOUGH_CELLS {
            return false;
        }
        let seen = look.seen();
        // (a card of another size can be a part of the playmat)
        let on_found = found
            .iter()
            .any(|f| !other_size(f.rect.w, look.rect.w) && f.rect.overlap(&seen) > SEEN_ON_CARD);
        let on_cards = self.cards.iter().any(|c| {
            c.seen().overlap(&seen) > SEEN_ON_CARD
                || (c.card == look.card && c.rect.overlap(&look.rect) > SAME_STACK)
        });
        // (already counted)
        !on_found && !on_cards
    }

    /// The widths of the cards found, each with how many are about as large, most first.
    fn widths(&self, found: &[Found]) -> Vec<(usize, f32)> {
        let mut widths: Vec<f32> = (found.iter().map(|f| f.rect.w))
            .chain(self.cards.iter().map(|c| c.rect.w))
            .collect();
        widths.sort_by(f32::total_cmp);
        let count = |w: f32| widths.iter().filter(|o| same_size(w, **o)).count();
        let mut counts: Vec<(usize, f32)> = widths.iter().map(|&w| (count(w), w)).collect();
        counts.sort_by_key(|(count, _)| std::cmp::Reverse(*count));
        counts
    }

    /// Drops the cards found before that can't be ones with the cards recovered: the size of most
    /// is another one. Returns whether there were some.
    fn drop_others(&self, found: &mut Vec<Found>) -> bool {
        let before = found.len();
        if !self.cards.is_empty()
            && let Some(&(count, size)) = self.widths(found).first()
            && count >= MANY
        {
            found.retain(|f| !other_size(f.rect.w, size) || self.is_flat && !f.uncertain);
        }
        found.len() < before
    }

    /// The sizes of the cards to look for (the last first).
    fn sizes_of(&self, found: &[Found]) -> Vec<f32> {
        let mut sizes: Vec<f32> = vec![];
        for (_, w) in self.widths(found) {
            if sizes.len() < SIZES && !sizes.iter().any(|s| same_size(*s, w)) {
                sizes.push(w);
            }
        }
        sizes.reverse();
        sizes
    }

    /// Where a card found too large is, if it looks more like it with the size of the others.
    fn resized(&self, view: &View, f: &Found, (w, h): (f32, f32)) -> Option<Rect> {
        let r = f.rect;
        if f.uncertain || r.w < w * TOO_LARGE || other_size(r.w, w) {
            return None;
        }
        let card = (self.artworks).card(&view.matcher.index.entries[f.entry].card_number);
        let look = |rect: Rect| view.look(&self.artworks, rect, [0, COLS, 0, ROWS], card);
        let before = look(r)?.certainty;
        // (with its left side, or its right one)
        [r.x, r.x + r.w - w]
            .into_iter()
            .filter_map(|x| look(Rect { x, w, h, ..r }))
            .map(|look| view.place(&self.artworks, look, (w, h)))
            .filter_map(|placed| look(placed.rect))
            .max_by(|a, b| a.certainty.total_cmp(&b.certainty))
            .filter(|look| look.certainty > before)
            .map(|look| look.rect)
    }

    /// The cards recovered. The ones found before that are too large, with a part of the next card,
    /// are made like the others.
    pub(crate) fn finish(self, view: &View, found: &mut [Found]) -> Vec<Found> {
        let usual = |of: fn(&Rect) -> f32| {
            let found = found.iter().map(|f| of(&f.rect));
            let mut all: Vec<f32> = found
                .chain(self.cards.iter().map(|c| of(&c.rect)))
                .collect();
            all.sort_by(f32::total_cmp);
            all.get(all.len() / 2).copied().unwrap_or(0.0)
        };
        let (w, h) = (usual(|r| r.w), usual(|r| r.h));
        if found.len() + self.cards.len() >= MANY {
            for f in found.iter_mut() {
                if let Some(rect) = self.resized(view, f, (w, h)) {
                    f.rect = rect;
                }
            }
        }
        let sure = found.iter().filter(|f| !f.uncertain).map(|f| f.rect.a);
        let turn = usual_turn(sure.chain(self.cards.iter().map(|c| c.rect.a)));
        let is_askew = |card: &Look| {
            card.score() < SURE
                && turn.is_some_and(|turn| view.is_askew(&card.rect, card.cells, turn))
        };
        (self.cards.into_iter())
            .filter(|card| !is_askew(card))
            .map(|card| {
                let r = &card.rect;
                let is_usual = same_size(r.w, w) && same_size(r.h, h);
                let usual = if is_usual { (w, h) } else { (r.w, r.h) };
                let card = view.place(&self.artworks, card, usual);
                let (entry, ambiguous) =
                    (view.matcher).disambiguate_entry(view.integral, &card.rect, card.entry);
                Found {
                    rect: card.rect,
                    dist: ACCEPT,
                    entry,
                    second: ACCEPT,
                    uncertain: ambiguous || card.score() < SURE,
                    shingled: false,
                    covered: Some(view.not_under(&card)),
                    copies: 0,
                    under: false,
                    beside: None,
                    stack: None,
                }
            })
            .collect()
    }
}

/// The windows to try, without the near identical ones, the best last.
fn best_apart(mut windows: Vec<Window>, in_rows: bool) -> Vec<Window> {
    windows.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Window> = vec![];
    for window in windows {
        let r = &window.rect;
        let same = |k: &&Window| {
            (k.rect.x - r.x).hypot(k.rect.y - r.y) < 0.12 * r.w && same_size(k.rect.w, r.w)
        };
        // (a place tells little of what can be seen there: more of them in a row)
        let most = if in_rows { PARTS.len() } else { 2 };
        let mut near = kept.iter().filter(same);
        if near.clone().count() < most && near.all(|k| k.part != window.part) {
            kept.push(window);
        }
        if kept.len() >= TRIES {
            break;
        }
    }
    kept.reverse();
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    fn look(rect: Rect, cells: Cells) -> Look {
        Look {
            rect,
            cells,
            card: 0,
            entry: 0,
            certainty: 12.0,
            margin: 6.0,
            sides: [1.0; 2],
        }
    }

    /// What is seen of a picture.
    fn view_of<T>(img: &RgbImage, test: impl Fn(&View) -> T) -> T {
        let matcher = crate::matcher::tests::any_matcher();
        let (edges, integral) = (Edges::new(img), Integral::new(img));
        test(&View {
            edges: &edges,
            integral: &integral,
            matcher: &matcher,
        })
    }

    #[test]
    fn parts_of_artworks_are_compared_apart() {
        // (4 bytes per row of cells, the last 3 columns are in its last bytes)
        let art = |right: [u8; 2]| {
            let bytes: [u8; 48] = std::array::from_fn(|i| match i % 4 {
                0 | 1 => 0x5a,
                2 => 0x0a | right[0],
                _ => right[1],
            });
            Bits::new(&ArtHash::from_bytes(&bytes).unwrap())
        };
        let (card, other) = (art([0, 0]), art([0xf0, 0xff]));
        let (same, apart) = (card.distances(&card), card.distances(&other));
        // without their right sides, they are the same artwork
        assert_eq!(apart[0], same[0]);
        assert!((1..4).all(|part| apart[part] > same[part]));
        assert!(certainty(apart[0], 30) > 2.0 * certainty(apart[1], 30));
        assert!(card.could_be(&other));
        // nothing in common
        let opposite = Bits {
            a: card.a.map(|bits| !bits),
            b: card.b.map(|bits| !bits),
        };
        assert!(!card.could_be(&opposite));
    }

    #[test]
    fn a_card_ends_where_the_one_over_it_starts() {
        // a card from 20 to 120, under another one from 85
        let img = RgbImage::from_fn(240, 200, |x, _| {
            Rgb([if (85..185).contains(&x) { 220 } else { 60 }; 3])
        });
        let card = Rect::upright(20.0, 20.0, 100.0, 140.0);
        let seen = view_of(&img, |view| view.not_under(&look(card, [0, 5, 0, ROWS])));
        assert_eq!((seen.x, seen.y, seen.h), (20.0, 20.0, 140.0));
        assert!((seen.x + seen.w - 85.0).abs() <= 2.0, "{seen:?}");
        // without a line, it is up to the last cell that can be seen
        let flat = RgbImage::from_pixel(240, 200, Rgb([60; 3]));
        let seen = view_of(&flat, |view| view.not_under(&look(card, [0, 5, 0, ROWS])));
        assert!((seen.w - 100.0 * (0.06 + 0.88 * 5.0 / 8.0)).abs() < 0.1);
    }

    #[test]
    fn the_strips_of_other_cards_are_not_a_card() {
        let card = Rect::upright(20.0, 20.0, 100.0, 140.0);
        let all = [0, COLS, 0, ROWS];
        // copies fanned sideways, then downwards
        let light = |at: u32| Rgb([if (at / 20).is_multiple_of(2) { 200 } else { 60 }; 3]);
        let sideways = RgbImage::from_fn(160, 200, |x, _| light(x));
        assert!(view_of(&sideways, |view| view.is_across(&card, all, true)));
        let down = RgbImage::from_fn(160, 200, |_, y| light(y));
        assert!(view_of(&down, |view| view.is_across(&card, all, false)));
        // (some artworks have lines like these)
        assert!(!view_of(&down, |view| view.is_across(&card, all, true)));
        // turned unlike the cards of the strips
        let askew = Rect { a: -11.0, ..card };
        assert!(view_of(&sideways, |view| view.is_askew(&askew, all, 0.0)));
        assert!(!view_of(&sideways, |view| view.is_askew(&card, all, 0.0)));
        let flat = RgbImage::from_pixel(160, 200, Rgb([60; 3]));
        assert!(!view_of(&flat, |view| view.is_askew(&askew, all, 0.0)));
    }

    #[test]
    fn cards_are_turned_like_most_of_them() {
        assert_eq!(usual_turn([1.0, 2.0].into_iter()), None);
        assert_eq!(usual_turn([1.0, -11.0, 2.0].into_iter()), Some(1.0));
    }
}
