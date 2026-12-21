//! Recognizes a part of an artwork: the one of a card that is partly under another one.
//!
//! An [`ArtHash`] describes each cell of a grid over the artwork on its own, so the cells that
//! can be seen can be compared with the same ones of the illustrations.

use crate::art::{changes, directions};
use crate::hash::HashIndex;
use hocg_fan_sim_assets_model::ArtHash;
use hocg_fan_sim_assets_model::art_hash::{BYTES, SAMPLES};
use std::collections::HashMap;

/// The grid, the samples along a cell, and the directions of the lines in each.
const COLS: usize = 8;
const ROWS: usize = 6;
const CELLS: usize = COLS * ROWS;
const CELL: usize = 6;
const DIRECTIONS: usize = 4;

/// With fewer cells, a part looks like too many artworks.
const MIN_CELLS: usize = 4;

/// A part looks like an artwork by the main direction of its lines only when it is less certain than
/// this without it, and by that much.
const LINES_ONLY: (f32, f32) = (5.5, 2.5);

type Cell = [f32; DIRECTIONS];

/// The quantized values of a hash (`-3`, `-1`, `1`, or `3` per direction).
fn levels(hash: &ArtHash) -> [Cell; CELLS] {
    let bytes = hash.to_bytes();
    let bit = |i: usize| f32::from(bytes[i / 8] >> (i % 8) & 1) * 2.0 - 1.0;
    let level = |i: usize| 2.0 * bit(i) + bit(BYTES * 4 + i);
    std::array::from_fn(|cell| std::array::from_fn(|d| level(cell * DIRECTIONS + d)))
}

/// How the light changes at all the samples of an artwork, to compare several parts of it.
pub struct Changes([([u32; SAMPLES.0], [f32; SAMPLES.0], [f32; SAMPLES.0]); SAMPLES.1]);

impl Changes {
    pub fn new(light: &[f32; SAMPLES.0 * SAMPLES.1]) -> Self {
        Self(std::array::from_fn(|row| {
            let (right, down) = changes::<{ SAMPLES.0 }>(light, row);
            directions(&right, &down)
        }))
    }
}

/// The samples of an artwork that can be seen: a bit for each one of a row.
pub type Seen = [u64; SAMPLES.1];

/// A part of an artwork.
#[derive(Debug)]
pub struct Partial {
    /// indices of the visible cells (`0..CELLS`)
    indices: [u8; CELLS],
    /// values of the visible cells, centered by subtracting their overall mean
    values: [Cell; CELLS],
    len: usize,
    inv_n: f32,
    spread: f32,
}

impl Partial {
    /// From the light of the samples of an artwork ([`SAMPLES`]), `None` where it is hidden.
    /// (like [`ArtHash`], without the hidden ones)
    #[cfg(test)]
    pub fn new(light: &[Option<f32>]) -> Self {
        Self::new_min(light, 0).expect("min_cells == 0 always succeeds")
    }

    /// Like [`Partial::new`], but returns `None` before computing gradients if fewer than
    /// `min_cells` cells have enough visible interior samples.
    pub fn new_min(light: &[Option<f32>], min_cells: usize) -> Option<Self> {
        let mut all = [0.0; SAMPLES.0 * SAMPLES.1];
        let mut seen: Seen = [0; SAMPLES.1];
        for (i, light) in light.iter().enumerate() {
            if let Some(light) = light {
                all[i] = *light;
                seen[i / SAMPLES.0] |= 1 << (i % SAMPLES.0);
            }
        }
        Self::of_seen(&seen, min_cells, |light| *light = all)
    }

    /// Like [`Partial::new_min`], from which samples can be seen: the light of the samples is only
    /// asked for when there are enough.
    pub fn of_seen(
        seen: &Seen,
        min_cells: usize,
        light_into: impl FnOnce(&mut [f32; SAMPLES.0 * SAMPLES.1]),
    ) -> Option<Self> {
        const W: usize = SAMPLES.0;
        const SIDES: u64 = 1 | 1 << (W - 1);
        let min_count = (CELL * CELL * 2).div_ceil(3) as u32;
        // the samples with the ones around them
        let known: Seen = std::array::from_fn(|y| {
            let around = if y > 0 && y + 1 < SAMPLES.1 {
                seen[y - 1] & seen[y + 1]
            } else {
                u64::MAX
            };
            let row = seen[y];
            row & (row << 1 & row >> 1 | SIDES) & around
        });
        let mut counts = [0u32; CELLS];
        for (y, row) in known.iter().enumerate() {
            for (x, count) in counts[y / CELL * COLS..][..COLS].iter_mut().enumerate() {
                *count += (row >> (x * CELL) & ((1 << CELL) - 1)).count_ones();
            }
        }
        if counts.iter().filter(|c| **c >= min_count).count() < min_cells {
            return None;
        }
        let mut light = [0.0; SAMPLES.0 * SAMPLES.1];
        light_into(&mut light);
        let mut lines = [Cell::default(); CELLS];
        for (y, row) in known.iter().enumerate().filter(|(_, row)| **row != 0) {
            let (right, down) = changes::<W>(&light, y);
            let (bins, next, change) = directions(&right, &down);
            let mut row = *row;
            while row != 0 {
                let x = row.trailing_zeros() as usize;
                row &= row - 1;
                let (line, bin) = (&mut lines[y / CELL * COLS + x / CELL], bins[x] as usize);
                line[bin % DIRECTIONS] += (1.0 - next[x]) * change[x];
                line[(bin + 1) % DIRECTIONS] += next[x] * change[x];
            }
        }
        Some(Self::of_lines(&counts, &lines, min_count))
    }

    /// The cells of an artwork between two columns and two rows, the last ones not included (like
    /// [`Partial::new_min`]: the light next to the cells can't be seen).
    pub fn of_cells(changes: &Changes, [left, right, top, bottom]: [usize; 4]) -> Self {
        let inside = |from: usize, to: usize, all: usize| {
            from * CELL + usize::from(from > 0)..to * CELL - usize::from(to < all)
        };
        let mut counts = [0u32; CELLS];
        let mut lines = [Cell::default(); CELLS];
        for y in inside(top, bottom, ROWS) {
            let (bins, next, change) = &changes.0[y];
            for x in inside(left, right, COLS) {
                let cell = y / CELL * COLS + x / CELL;
                let (line, bin) = (&mut lines[cell], bins[x] as usize);
                counts[cell] += 1;
                line[bin % DIRECTIONS] += (1.0 - next[x]) * change[x];
                line[(bin + 1) % DIRECTIONS] += next[x] * change[x];
            }
        }
        Self::of_lines(&counts, &lines, 1)
    }

    /// From the lines of the cells, with at least `min_count` samples that can be seen.
    fn of_lines(counts: &[u32; CELLS], lines: &[Cell; CELLS], min_count: u32) -> Self {
        let mut indices = [0u8; CELLS];
        let mut values = [Cell::default(); CELLS];
        let mut len = 0;
        for c in 0..CELLS {
            if counts[c] >= min_count {
                let inv = 1.0 / counts[c] as f32;
                indices[len] = c as u8;
                values[len] = lines[c].map(|v| v * inv);
                len += 1;
            }
        }
        // a cell is compared whatever its contrast, if it has some
        let contrast = |cell: &Cell| {
            (cell[0] * cell[0] + cell[1] * cell[1] + cell[2] * cell[2] + cell[3] * cell[3]).sqrt()
                + 1e-3
        };
        let usual = values[..len].iter().map(contrast).sum::<f32>() / len.max(1) as f32;
        let mut sum = 0.0;
        let mut sum_sq = 0.0;
        for cell in &mut values[..len] {
            let scale = contrast(cell) + usual * 0.5 + 1e-4;
            let inv = 1.0 / scale;
            for v in cell.iter_mut() {
                *v *= inv;
                sum += *v;
                sum_sq += *v * *v;
            }
        }
        let inv_n = 1.0 / (len * DIRECTIONS).max(1) as f32;
        let mean = sum * inv_n;
        let spread = (sum_sq - sum * mean).max(0.0);
        for cell in &mut values[..len] {
            for v in cell.iter_mut() {
                *v -= mean;
            }
        }
        Self {
            indices,
            values,
            len,
            inv_n,
            spread,
        }
    }

    /// How many cells of the artwork can be seen.
    #[inline]
    pub fn cells(&self) -> usize {
        self.len
    }

    /// Raw centered numerator and denominator variance product `(common, spreads)` against `art`.
    #[inline]
    fn raw_match(&self, art: &Art) -> (f32, f32) {
        let mut acc = [0.0f32; DIRECTIONS];
        let mut sum = 0.0f32;
        let mut sum_sq = 0.0f32;
        for (&c, cell) in self.indices[..self.len]
            .iter()
            .zip(&self.values[..self.len])
        {
            let (other, s, sq) = &art.cells[c as usize];
            sum += s;
            sum_sq += sq;
            acc[0] += cell[0] * other[0];
            acc[1] += cell[1] * other[1];
            acc[2] += cell[2] * other[2];
            acc[3] += cell[3] * other[3];
        }
        let common = (acc[0] + acc[1]) + (acc[2] + acc[3]);
        let art_var = sum_sq - sum * sum * self.inv_n;
        (common, (self.spread * art_var).max(1e-6))
    }

    /// The correlation with the same part of an artwork.
    #[inline]
    fn similarity(&self, art: &Art) -> f32 {
        let (common, spreads) = self.raw_match(art);
        common / spreads.sqrt()
    }

    /// Whether a part is only like an artwork by the direction that most of its lines have, like
    /// the sides of the cards next to it.
    fn has_same_lines_only(&self, art: &Art) -> bool {
        let certainty = self.certainty(self.similarity(art));
        let inv = 1.0 / self.len.max(1) as f32;
        let cells = || {
            let indices = self.indices[..self.len].iter();
            indices
                .map(|c| &art.cells[*c as usize].0)
                .zip(&self.values[..self.len])
        };
        // (without the mean of each direction)
        let mut means = [[0.0f32; 2]; DIRECTIONS];
        for (a, b) in cells() {
            for (d, mean) in means.iter_mut().enumerate() {
                *mean = [mean[0] + a[d] * inv, mean[1] + b[d] * inv];
            }
        }
        let (mut common, mut spread_a, mut spread_b) = (0.0f32, 0.0f32, 0.0f32);
        for (a, b) in cells() {
            for (d, mean) in means.iter().enumerate() {
                let (a, b) = (a[d] - mean[0], b[d] - mean[1]);
                common += a * b;
                spread_a += a * a;
                spread_b += b * b;
            }
        }
        let similarity = common / (spread_a * spread_b).max(1e-6).sqrt();
        let n = (self.len.saturating_sub(1) * DIRECTIONS) as f32 - 3.0;
        let without = similarity.clamp(-0.999, 0.999).atanh() * n.max(0.0).sqrt();
        without < LINES_ONLY.0 && without < certainty - LINES_ONLY.1
    }

    /// How surely a similarity is not by chance: more when more can be seen.
    #[inline]
    fn certainty(&self, similarity: f32) -> f32 {
        let n = (self.len * DIRECTIONS) as f32 - 3.0;
        similarity.clamp(-0.999, 0.999).atanh() * n.max(0.0).sqrt()
    }
}

struct Art {
    card: usize,
    max_amount: u32,
    is_main: bool,
    /// its entry in the index
    entry: usize,
    /// the values of each cell, their sum, and the sum of their squares
    cells: [(Cell, f32, f32); CELLS],
}

impl Art {
    fn new(card: usize, max_amount: u32, is_main: bool, entry: usize, art: &ArtHash) -> Self {
        let cells = levels(art).map(|c| {
            (
                c,
                c[0] + c[1] + c[2] + c[3],
                c[0] * c[0] + c[1] * c[1] + c[2] * c[2] + c[3] * c[3],
            )
        });
        Self {
            card,
            max_amount,
            is_main,
            entry,
            cells,
        }
    }

    /// (an oshi is alone in a deck)
    fn is_cheer(&self) -> bool {
        !self.is_main && self.max_amount > 1
    }
}

/// The artworks of the cards, to find what a part of one is.
#[derive(Default)]
pub struct Artworks {
    arts: Vec<Art>,
    /// the cards, by number
    cards: HashMap<String, usize>,
}

/// The artwork that a part looks like the most.
#[derive(Debug, Clone, Copy)]
pub struct Recognized {
    pub card: usize,
    pub entry: usize,
    /// how many copies a deck can have
    pub max_amount: u32,
    /// it goes in the main deck
    pub is_main: bool,
    pub certainty: f32,
}

/// A card that looks like a part (see [`Artworks::rank`]).
#[derive(Debug, Clone, Copy)]
pub struct Ranked {
    pub card: usize,
    /// the entry of its closest artwork
    pub entry: usize,
    /// the part it looks like
    pub part: usize,
    pub certainty: f32,
}

impl Artworks {
    pub fn new(index: &HashIndex) -> Self {
        let mut artworks = Self::default();
        for (i, entry) in index.entries.iter().enumerate() {
            let next = artworks.cards.len();
            let cards = &mut artworks.cards;
            let card = *cards.entry(entry.card_number.clone()).or_insert(next);
            if let Some(art) = &entry.art {
                artworks
                    .arts
                    .push(Art::new(card, entry.max_amount, entry.is_main, i, art));
            }
        }
        artworks.arts.sort_by_key(|art| art.card);
        artworks
    }

    /// Cards with an illustration each, numbered in order.
    #[cfg(test)]
    pub fn of_hashes(hashes: impl Iterator<Item = ArtHash>) -> Self {
        let arts: Vec<_> = hashes
            .enumerate()
            .map(|(i, art)| Art::new(i, 4, true, i, &art))
            .collect();
        let cards = (0..arts.len()).map(|i| (i.to_string(), i)).collect();
        Self { arts, cards }
    }

    /// Whether no artworks are loaded (e.g. synthetic unit tests without a card database).
    pub fn is_empty(&self) -> bool {
        self.arts.is_empty()
    }

    /// What a card is called here (`usize::MAX` if it isn't known).
    pub fn card(&self, number: &str) -> usize {
        self.cards.get(number).copied().unwrap_or(usize::MAX)
    }

    /// How certain a part is of a card, if it looks more like it than like all the others.
    pub fn is_card(&self, part: &Partial, card: usize, at_least: f32) -> Option<f32> {
        // (the illustrations of a card are together)
        let first = self.arts.partition_point(|a| a.card < card);
        let best_same = self.arts[first..]
            .iter()
            .take_while(|a| a.card == card)
            .map(|a| part.similarity(a))
            .max_by(f32::total_cmp)?;
        let certainty = part.certainty(best_same);
        if certainty < at_least {
            return None;
        }
        // Short-circuit as soon as any other card matches better than `card`, avoiding sqrt/div
        // when `best_same > 0`.
        if best_same > 0.0 {
            let best_sq = best_same * best_same;
            self.arts
                .iter()
                .all(|a| {
                    if a.card == card {
                        return true;
                    }
                    let (common, spreads) = part.raw_match(a);
                    common <= 0.0 || common * common <= best_sq * spreads
                })
                .then_some(certainty)
        } else {
            self.arts
                .iter()
                .all(|a| a.card == card || part.similarity(a) <= best_same)
                .then_some(certainty)
        }
    }

    /// What a part of an artwork is.
    #[cfg(test)]
    pub fn recognize(&self, part: &Partial) -> Option<Recognized> {
        self.recognize_best(std::slice::from_ref(part))
            .map(|(_, r)| r)
    }

    /// Recognizes a batch of candidate parts in a single pass over the artwork database, returning
    /// the candidate index with the highest certainty and its recognition result.
    pub fn recognize_best(&self, parts: &[Partial]) -> Option<(usize, Recognized)> {
        if parts.is_empty() || self.arts.is_empty() {
            return None;
        }
        let mut best: Vec<(f32, f32, usize)> = vec![(f32::NEG_INFINITY, 0.0, 0); parts.len()];
        for (ai, art) in self.arts.iter().enumerate() {
            for (part, b) in parts.iter().zip(&mut best) {
                let (common, spreads) = part.raw_match(art);
                if b.0 >= 0.0 {
                    if common <= 0.0 {
                        continue;
                    }
                    if b.0 > 0.0 && common * common <= b.1 * spreads {
                        continue;
                    }
                }
                let sim = common / spreads.sqrt();
                if sim.total_cmp(&b.0).is_gt() {
                    b.0 = sim;
                    b.1 = if sim > 0.0 { sim * sim } else { 0.0 };
                    b.2 = ai;
                }
            }
        }
        let (idx, certainty, ai) = parts
            .iter()
            .zip(best)
            .enumerate()
            .map(|(i, (part, (sim, _, ai)))| (i, part.certainty(sim), ai))
            .max_by(|a, b| a.1.total_cmp(&b.1))?;
        let art = &self.arts[ai];
        Some((
            idx,
            Recognized {
                card: art.card,
                entry: art.entry,
                max_amount: art.max_amount,
                is_main: art.is_main,
                certainty,
            },
        ))
    }

    /// How certain a part is of a card, by the closest of its artworks (its entry).
    pub fn certainty_of(&self, part: &Partial, card: usize) -> Option<(f32, usize)> {
        let first = self.arts.partition_point(|a| a.card < card);
        self.arts[first..]
            .iter()
            .take_while(|a| a.card == card)
            .map(|a| (part.similarity(a), a.entry))
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(similarity, entry)| (part.certainty(similarity), entry))
    }

    /// Whether a part is only like a card by the main direction of its lines.
    pub fn has_same_lines_only(&self, part: &Partial, card: usize) -> bool {
        let first = self.arts.partition_point(|a| a.card < card);
        let arts = self.arts[first..].iter().take_while(|a| a.card == card);
        let closest = arts.max_by(|a, b| part.similarity(a).total_cmp(&part.similarity(b)));
        closest.is_some_and(|art| part.has_same_lines_only(art))
    }

    /// The cards that look like any of some parts, the most certain first: each with its closest
    /// artwork and part. The certainty of each part is increased by its `bonus`. Only the cheers
    /// are looked for, or only the other cards.
    pub fn rank(
        &self,
        parts: &[&Partial],
        bonus: &[f32],
        at_least: f32,
        cheers: bool,
    ) -> Vec<Ranked> {
        // the least similarity of each part, squared (the certainty takes longer to compute)
        let least: Vec<f32> = parts
            .iter()
            .zip(bonus)
            .map(|(p, bonus)| {
                let n = (p.cells() * DIRECTIONS) as f32 - 3.0;
                let least = (at_least - bonus).max(0.0) / n.max(1.0).sqrt();
                least.tanh().powi(2)
            })
            .collect();
        let mut ranked: Vec<Ranked> = vec![];
        for art in self.arts.iter().filter(|a| a.is_cheer() == cheers) {
            let mut best = match ranked.last() {
                Some(last) if last.card == art.card => last.certainty,
                _ => at_least,
            };
            for (i, part) in parts.iter().enumerate() {
                let (common, spreads) = part.raw_match(art);
                if common <= 0.0 || common * common < least[i] * spreads {
                    continue;
                }
                let certainty = part.certainty(common / spreads.sqrt());
                if certainty + bonus[i] > best {
                    let certainty = certainty + bonus[i];
                    best = certainty;
                    let new = Ranked {
                        card: art.card,
                        entry: art.entry,
                        part: i,
                        certainty,
                    };
                    match ranked.last_mut() {
                        Some(last) if last.card == art.card => *last = new,
                        _ => ranked.push(new),
                    }
                }
            }
        }
        ranked.sort_by(|a, b| b.certainty.total_cmp(&a.certainty));
        ranked
    }

    /// How many other cards look more like some parts than a card does, if they can tell.
    pub fn better_than(&self, parts: &[Partial], card: usize) -> Option<usize> {
        if parts.iter().all(|p| p.cells() < MIN_CELLS) {
            return None;
        }
        let mut best = vec![f32::MIN; self.cards.len()];
        for art in &self.arts {
            let similar = parts.iter().map(|p| p.similarity(art) * p.cells() as f32);
            best[art.card] = best[art.card].max(similar.sum());
        }
        let same = *best.get(card)?;
        Some(best.iter().filter(|b| **b > same).count())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The light of a made-up artwork.
    fn light(seed: u32) -> Vec<f32> {
        let noise = |i: usize| {
            let (x, y) = ((i % SAMPLES.0 / 3) as u32, (i / SAMPLES.0 / 3) as u32);
            let v = x.wrapping_mul(374_761_393)
                ^ y.wrapping_mul(668_265_263)
                ^ seed.wrapping_mul(97_531);
            (v ^ (v >> 13)).wrapping_mul(1_274_126_177) >> 24
        };
        (0..SAMPLES.0 * SAMPLES.1)
            .map(|i| noise(i) as f32)
            .collect()
    }

    #[test]
    fn a_part_is_recognized() {
        let arts = Artworks::of_hashes((0..50).map(|seed| ArtHash::of_light(&light(seed)).0));
        // the left half of an artwork
        let seen = |i: usize| i % SAMPLES.0 < SAMPLES.0 / 2;
        let half = |(i, l): (usize, f32)| seen(i).then_some(l);
        let part = Partial::new(
            &light(7)
                .into_iter()
                .enumerate()
                .map(half)
                .collect::<Vec<_>>(),
        );
        assert_eq!(part.cells(), CELLS / 2);
        let found = arts.recognize(&part).unwrap();
        assert_eq!(found.card, 7);
        assert!(arts.is_card(&part, 7, 5.0).is_some());
        assert!(arts.is_card(&part, 8, 0.0).is_none());
        assert_eq!(arts.better_than(std::slice::from_ref(&part), 7), Some(0));
    }

    #[test]
    fn some_cells_are_like_a_part_without_the_others() {
        let light: [f32; SAMPLES.0 * SAMPLES.1] = light(3).try_into().unwrap();
        let changes = Changes::new(&light);
        for [left, right, top, bottom] in [[0, COLS, 0, ROWS], [0, 5, 0, ROWS], [2, 6, 1, 4]] {
            let seen: Vec<Option<f32>> = (light.iter().enumerate())
                .map(|(i, light)| {
                    let (x, y) = (i % SAMPLES.0 / CELL, i / SAMPLES.0 / CELL);
                    let inside = (left..right).contains(&x) && (top..bottom).contains(&y);
                    inside.then_some(*light)
                })
                .collect();
            let (part, cells) = (
                Partial::new(&seen),
                Partial::of_cells(&changes, [left, right, top, bottom]),
            );
            assert_eq!(part.indices[..part.len], cells.indices[..cells.len]);
            assert_eq!(part.values[..part.len], cells.values[..cells.len]);
        }
    }

    #[test]
    fn the_cards_that_look_like_parts_are_ranked() {
        let arts = Artworks::of_hashes((0..50).map(|seed| ArtHash::of_light(&light(seed)).0));
        // the left third of two artworks
        let third = |seed: u32| {
            let seen = |i: usize| i % SAMPLES.0 < SAMPLES.0 / 3;
            let part = light(seed).into_iter().enumerate();
            let part: Vec<_> = part.map(|(i, l)| seen(i).then_some(l)).collect();
            Partial::new(&part)
        };
        let (a, b) = (third(7), third(30));
        let ranked = arts.rank(&[&a, &b], &[0.0, 0.0], 3.0, false);
        let mut first: Vec<_> = ranked[..2].iter().map(|r| (r.part, r.card)).collect();
        first.sort_unstable();
        assert_eq!(first, [(0, 7), (1, 30)]);
        assert!(ranked.is_sorted_by(|a, b| a.certainty >= b.certainty));
        assert!(ranked.iter().all(|r| r.certainty >= 3.0));
        // it is as certain as the card alone, with the bonus of its part
        let (certainty, entry) = arts.certainty_of(&b, 30).unwrap();
        let more = arts.rank(&[&a, &b], &[0.0, 5.0], 3.0, false);
        assert_eq!((more[0].card, more[0].entry), (30, entry));
        assert!((more[0].certainty - certainty - 5.0).abs() < 0.01);
        // none of them is a cheer
        assert!(arts.rank(&[&a, &b], &[0.0, 0.0], 0.0, true).is_empty());
        assert!(arts.certainty_of(&a, 50).is_none());
    }

    #[test]
    fn the_sides_of_the_next_cards_are_not_an_artwork() {
        // an artwork with upright lines nearly everywhere, and others
        let lines: Vec<f32> = (light(1).iter().enumerate())
            .map(|(i, light)| 400.0 * ((i % SAMPLES.0 / 3) % 2) as f32 + 0.2 * light)
            .collect();
        let lights = (0..20).map(|seed| {
            if seed == 0 {
                lines.clone()
            } else {
                light(seed)
            }
        });
        let arts = Artworks::of_hashes(lights.map(|light| ArtHash::of_light(&light).0));
        // the left side of it, of some other lines, and of another artwork
        let side = |light: &[f32]| {
            let seen = |i: usize| i % SAMPLES.0 < SAMPLES.0 / 4;
            let part: Vec<_> = (light.iter().enumerate())
                .map(|(i, l)| seen(i).then_some(*l))
                .collect();
            Partial::new(&part)
        };
        let others: Vec<f32> = (light(99).iter().enumerate())
            .map(|(i, light)| 400.0 * ((i % SAMPLES.0 / 3) % 2) as f32 + 0.2 * light)
            .collect();
        let (certainty, _) = arts.certainty_of(&side(&others), 0).unwrap();
        assert!(certainty > 5.0, "{certainty}");
        assert!(arts.has_same_lines_only(&side(&others), 0));
        assert!(!arts.has_same_lines_only(&side(&light(7)), 7));
    }

    #[test]
    fn nothing_is_recognized_when_hidden() {
        let arts = Artworks::of_hashes((0..5).map(|seed| ArtHash::of_light(&light(seed)).0));
        let part = Partial::new(&vec![None; SAMPLES.0 * SAMPLES.1]);
        assert_eq!(part.cells(), 0);
        assert!(arts.better_than(&[part], 1).is_none());
    }
}
