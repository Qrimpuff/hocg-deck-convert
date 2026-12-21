//! Fingerprints of whole cards in photos: which way the light changes the most in each small area
//! of the card.
//!
//! A foil adds its own light over a card: it drowns the colors and the shades that [`crate::hash`]
//! compares, and much of the artwork for the coarser [`crate::art`]. With smaller areas, all over
//! the card, there are enough left that are like the illustration to tell it from the others.
//!
//! The ones of the illustrations are in `whole.bin`, made from the images of the card database
//! (see `examples/art_table.rs`), by the `img_hash` of the illustrations.

use crate::art::{changes, directions, key};
use crate::field::{Areas, Fields};
use crate::integral::Integral;
use crate::rect::Rect;

/// The areas (columns, rows), the samples along them, and the directions of the light.
const COLS: usize = 12;
const ROWS: usize = 16;
const CELL: usize = 6;
const ABOUT_CELL: usize = 4;
const CELL_MOST: usize = CELL;
const DIRECTIONS: usize = 4;
const DIMS: usize = COLS * ROWS * DIRECTIONS;
/// The part of a card they are on: left, top, width, height (not its border, often off a bit).
const WINDOW: [f32; 4] = [0.04, 0.04, 0.92, 0.92];

/// The bits of a direction.
const DIRECTION: u64 = 0x1111_1111_1111_1111;
/// With fewer areas, a part of a card looks like too many others.
const MIN_AREAS: usize = 16;

const WORDS: usize = DIMS / 64;
/// Size of a record of `whole.bin`: the key of the `img_hash`, and the bits.
const RECORD: usize = 8 + WORDS * 8;

/// The directions the light changes towards more than in the half of the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bits([u64; WORDS]);

impl Bits {
    /// The ones of the card upside down (the directions are the same both ways).
    pub(crate) fn upside_down(&self) -> Self {
        // the areas are four bits each, the first ones the lowest
        let Self(words) = self;
        Self(std::array::from_fn(|i| {
            let word = words[WORDS - 1 - i].swap_bytes();
            (word >> 4) & 0x0f0f_0f0f_0f0f_0f0f | (word & 0x0f0f_0f0f_0f0f_0f0f) << 4
        }))
    }

    /// How many are different between two cards.
    #[inline]
    pub(crate) fn different(&self, other: &Self) -> u32 {
        (self.0.iter().zip(&other.0))
            .map(|(a, b)| (a ^ b).count_ones())
            .sum()
    }

    /// How surely two cards with this many different bits are not alike by chance.
    pub(crate) fn certainty(different: u32) -> f32 {
        certainty(1.0 - 2.0 * different as f32 / DIMS as f32)
    }
}

/// The fingerprint of an illustration.
pub(crate) struct Illustration {
    pub bits: Bits,
    /// in the hash index
    pub entry: usize,
    /// the same for the illustrations of a card (and in the [`crate::partial::Artworks`])
    pub card: usize,
    /// it is a cheer
    pub is_cheer: bool,
}

/// From a correlation of fingerprints.
fn certainty(similarity: f32) -> f32 {
    certainty_of(similarity, DIMS as f32)
}

/// From a correlation of this many values.
fn certainty_of(similarity: f32, values: f32) -> f32 {
    similarity.clamp(-0.99, 0.99).atanh() * (values - 3.0).sqrt()
}

/// The natural logarithm of a positive number (off by 1e-6 at most), without branches.
#[inline(always)]
fn logarithm(v: f32) -> f32 {
    // (with the rest from 0.7 to 1.4)
    let bits = v.to_bits().wrapping_sub(0x3f35_04f3);
    let exponent = (bits as i32 >> 23) as f32;
    let rest = f32::from_bits((bits & 0x007f_ffff) + 0x3f35_04f3);
    let t = (rest - 1.0) / (rest + 1.0);
    let s = t * t;
    let series = 2.0 * t * (1.0 + s * (1.0 / 3.0 + s * (0.2 + s * (1.0 / 7.0 + s / 9.0))));
    exponent * std::f32::consts::LN_2 + series
}

/// Like [`Whole::about`], for the windows of a size.
const FIELD: Areas<COLS, ROWS> = Areas {
    cell: ABOUT_CELL,
    part: WINDOW,
    inside: true,
    light: contrast,
    precision: 65536.0,
};

/// (the foil multiplies the light of the card more than it adds to it)
#[inline(always)]
fn contrast(light: f32) -> f32 {
    logarithm(light + 8.0)
}

/// How much the light changes towards each direction in the areas of a card (centered, with a
/// length of 1).
pub(crate) struct Whole([f32; DIMS]);

impl Whole {
    pub(crate) fn new(img: &Integral, card: &Rect) -> Self {
        Self::of_cells::<CELL, { COLS * CELL }>(img, card, 0.0)
    }

    /// The fingerprint of a card with sides that lean (see [`Integral::leaning_light`]).
    pub(crate) fn leaning(img: &Integral, card: &Rect, lean: f32) -> Self {
        Self::of_cells::<CELL, { COLS * CELL }>(img, card, lean)
    }

    /// About the same, in half the time.
    pub(crate) fn about(img: &Integral, card: &Rect) -> Self {
        Self::of_cells::<ABOUT_CELL, { COLS * ABOUT_CELL }>(img, card, 0.0)
    }

    /// The same for one of many windows of a size, moved a bit: with where it is.
    pub(crate) fn about_window(fields: &mut Fields, img: &Integral, window: &Rect) -> (Self, Rect) {
        match fields.changes(img, window, &FIELD) {
            Some((window, changes)) => {
                let mut all = [0.0f32; DIMS];
                all.copy_from_slice(changes.as_flattened().as_flattened());
                (Self::of_areas(all), window)
            }
            None => (Self::about(img, window), *window),
        }
    }

    /// The fingerprint of a card from the light at places on it (from 0 to 1 across and down it).
    pub(crate) fn at_places(light_at: impl Fn(f32, f32) -> f32) -> Self {
        Self::of_places::<CELL, { COLS * CELL }>(light_at)
    }

    /// About the same, in half the time.
    pub(crate) fn about_at_places(light_at: impl Fn(f32, f32) -> f32) -> Self {
        Self::of_places::<ABOUT_CELL, { COLS * ABOUT_CELL }>(light_at)
    }

    fn of_places<const CELL: usize, const W: usize>(light_at: impl Fn(f32, f32) -> f32) -> Self {
        let h = ROWS * CELL;
        let at =
            |i: usize, n: usize, k: usize| WINDOW[k] + (i as f32 + 0.5) / n as f32 * WINDOW[k + 2];
        let mut light = [0.0f32; COLS * ROWS * CELL_MOST * CELL_MOST];
        let light = &mut light[..W * h];
        for (i, light) in light.iter_mut().enumerate() {
            *light = light_at(at(i % W, W, 0), at(i / W, h, 1));
        }
        Self::of_areas(Self::changes_of::<CELL, W>(light))
    }

    /// With this many samples along an area (`W`: across the card).
    fn of_cells<const CELL: usize, const W: usize>(img: &Integral, card: &Rect, lean: f32) -> Self {
        Self::of_areas(Self::changes::<CELL, W>(img, card, lean))
    }

    /// How much the light changes towards each direction in each area.
    fn changes<const CELL: usize, const W: usize>(
        img: &Integral,
        card: &Rect,
        lean: f32,
    ) -> [f32; DIMS] {
        const { assert!(W == COLS * CELL) };
        let h = ROWS * CELL;
        let mut light = [0.0f32; COLS * ROWS * CELL_MOST * CELL_MOST];
        let light = &mut light[..W * h];
        img.light_into::<W>(card, lean, WINDOW, h, light);
        Self::changes_of::<CELL, W>(light)
    }

    /// The same from the light of the samples.
    fn changes_of<const CELL: usize, const W: usize>(light: &mut [f32]) -> [f32; DIMS] {
        let h = ROWS * CELL;
        for light in light.iter_mut() {
            *light = contrast(*light);
        }
        let mut all = [0.0f32; DIMS];
        for y in 1..h - 1 {
            let (mut right, mut down) = changes::<W>(light, y);
            (right[0], down[0], right[W - 1], down[W - 1]) = (0.0, 0.0, 0.0, 0.0);
            let (bins, next, change) = directions(&right, &down);
            let (areas, _) = all.as_chunks_mut::<DIRECTIONS>();
            let areas = &mut areas[y / CELL * COLS..(y / CELL + 1) * COLS];
            for x in 0..W {
                let (area, bin) = (&mut areas[x / CELL], bins[x] as usize);
                area[bin % DIRECTIONS] += (1.0 - next[x]) * change[x];
                area[(bin + 1) % DIRECTIONS] += next[x] * change[x];
            }
        }
        all
    }

    /// From how much the light changes in each area.
    fn of_areas(mut all: [f32; DIMS]) -> Self {
        // the areas count about the same, without the flat ones
        let (areas, _) = all.as_chunks_mut::<DIRECTIONS>();
        let lengths: [f32; COLS * ROWS] =
            std::array::from_fn(|i| areas[i].iter().map(|v| v * v).sum::<f32>().sqrt());
        let usual = lengths.iter().sum::<f32>() / lengths.len() as f32;
        for (area, length) in areas.iter_mut().zip(lengths) {
            for v in area {
                *v /= length + 0.5 * usual + 1e-6;
            }
        }
        let mean = all.iter().sum::<f32>() / DIMS as f32;
        let length = (all.iter().map(|v| (v - mean).powi(2)).sum::<f32>())
            .sqrt()
            .max(1e-6);
        for v in all.iter_mut() {
            *v = (*v - mean) / length;
        }
        Self(all)
    }

    pub(crate) fn bits(&self) -> Bits {
        let mut sorted = self.0;
        let (_, half, _) = sorted.select_nth_unstable_by(DIMS / 2, f32::total_cmp);
        let half = *half;
        let mut bits = [0; WORDS];
        for (word, values) in bits.iter_mut().zip(self.0.as_chunks::<64>().0) {
            for (i, v) in values.iter().enumerate() {
                *word |= u64::from(*v >= half) << i;
            }
        }
        Bits(bits)
    }

    /// How surely a card looks like an illustration (more precisely than by its own bits).
    pub(crate) fn certainty(&self, illustration: &Bits) -> f32 {
        certainty(signed_sum(&self.0, illustration) / (DIMS as f32).sqrt())
    }
}

/// The sum of some values, without the ones of the bits that are not set, twice.
#[inline]
fn signed_sum(values: &[f32; DIMS], bits: &Bits) -> f32 {
    let mut lanes = [0.0f32; 4];
    for (&word, values) in bits.0.iter().zip(values.as_chunks::<64>().0) {
        let mut w = !word;
        for chunk in values.as_chunks::<4>().0 {
            for lane in 0..4 {
                lanes[lane] += f32::from_bits(chunk[lane].to_bits() ^ (((w & 1) as u32) << 31));
                w >>= 1;
            }
        }
    }
    (lanes[0] + lanes[1]) + (lanes[2] + lanes[3])
}

/// Like [`Whole`], for a card partly under others: only with the areas that can be seen.
pub(crate) struct Part {
    /// (0 for what can't be seen)
    values: [f32; DIMS],
    seen: Bits,
    areas: f32,
}

impl Part {
    /// With the areas that can be seen, if there are enough.
    pub(crate) fn new(
        img: &Integral,
        card: &Rect,
        is_seen: impl Fn(&Rect) -> bool,
    ) -> Option<Self> {
        let (w, h) = (
            card.w * WINDOW[2] / COLS as f32,
            card.h * WINDOW[3] / ROWS as f32,
        );
        let seen: [bool; COLS * ROWS] = std::array::from_fn(|i| {
            let x = card.x + card.w * WINDOW[0] + (i % COLS) as f32 * w;
            let y = card.y + card.h * WINDOW[1] + (i / COLS) as f32 * h;
            is_seen(&Rect::upright(x, y, w, h))
        });
        let areas = seen.iter().filter(|s| **s).count();
        if areas < MIN_AREAS {
            return None;
        }
        let mut values = Whole::changes::<CELL, { COLS * CELL }>(img, card, 0.0);
        let (all, _) = values.as_chunks_mut::<DIRECTIONS>();
        let length = |area: &[f32; DIRECTIONS]| area.iter().map(|v| v * v).sum::<f32>().sqrt();
        let lengths = all.iter().zip(&seen).filter(|(_, seen)| **seen);
        let usual = lengths.map(|(area, _)| length(area)).sum::<f32>() / areas as f32;
        let mut bits = [0; WORDS];
        let mut sums = [0.0; DIRECTIONS];
        for (i, (area, seen)) in all.iter_mut().zip(&seen).enumerate() {
            let scale = if *seen {
                let at = i * DIRECTIONS;
                bits[at / 64] |= 0xf << (at % 64);
                1.0 / (length(area) + 0.5 * usual + 1e-6)
            } else {
                0.0
            };
            for (v, sum) in area.iter_mut().zip(&mut sums) {
                *v *= scale;
                *sum += *v;
            }
        }
        // (each direction on its own: a table is the same all over, like the grain of wood)
        let means = sums.map(|sum| sum / areas as f32);
        let mut squares = 0.0;
        for (area, _) in all.iter_mut().zip(&seen).filter(|(_, seen)| **seen) {
            for (v, mean) in area.iter_mut().zip(means) {
                *v -= mean;
                squares += *v * *v;
            }
        }
        let scale = 1.0 / squares.sqrt().max(1e-6);
        values.iter_mut().for_each(|v| *v *= scale);
        Some(Self {
            values,
            seen: Bits(bits),
            areas: areas as f32,
        })
    }

    /// How surely what can be seen looks like an illustration.
    pub(crate) fn certainty(&self, illustration: &Bits) -> f32 {
        let mut ones = [0u32; DIRECTIONS];
        for (bits, seen) in illustration.0.iter().zip(&self.seen.0) {
            for (d, ones) in ones.iter_mut().enumerate() {
                *ones += (bits & seen & (DIRECTION << d)).count_ones();
            }
        }
        let spreads = ones.map(|ones| {
            let mean = 2.0 * ones as f32 / self.areas - 1.0;
            self.areas * (1.0 - mean * mean)
        });
        let spread = spreads.iter().sum::<f32>().max(1.0).sqrt();
        certainty_of(
            signed_sum(&self.values, illustration) / spread,
            self.areas * DIRECTIONS as f32,
        )
    }
}

/// The record of `whole.bin` of an image.
pub(crate) fn record(img: &image::RgbImage, img_hash: &str) -> Vec<u8> {
    let (w, h) = img.dimensions();
    let card = Rect::upright(0.0, 0.0, w as f32, h as f32);
    let bits = Whole::new(&Integral::new(img), &card).bits();
    (std::iter::once(key(img_hash)).chain(bits.0))
        .flat_map(u64::to_le_bytes)
        .collect()
}

/// The fingerprints of the illustrations, by `img_hash`.
pub(crate) struct WholeTable(&'static [u8]);

impl WholeTable {
    pub(crate) fn bundled() -> Self {
        Self(include_bytes!("whole.bin"))
    }

    pub(crate) fn get(&self, img_hash: &str) -> Option<Bits> {
        let records = self.0.as_chunks::<RECORD>().0;
        let key = key(img_hash);
        // (the records are sorted by key)
        let i = records
            .binary_search_by_key(&key, |r| u64::from_le_bytes(r[..8].try_into().unwrap()))
            .ok()?;
        let words = records[i][8..].as_chunks::<8>().0;
        Some(Bits(std::array::from_fn(|i| u64::from_le_bytes(words[i]))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    #[test]
    fn the_light_over_a_card_changes_its_fingerprint_less_than_another_card() {
        let card = |seed: u32| crate::matcher::tests::blocks(240, 336, seed);
        let whole = |img: &RgbImage| {
            let all = Rect::upright(0.0, 0.0, 240.0, 336.0);
            (
                Whole::new(&Integral::new(img), &all),
                Whole::about(&Integral::new(img), &all),
            )
        };
        // a glare from a corner to the other
        let mut glare = card(1);
        for (x, y, Rgb(p)) in glare.enumerate_pixels_mut() {
            let light = 150.0 * (1.0 - (x as f32 - y as f32 * 0.7).abs() / 240.0);
            *p = p.map(|v| (v as f32 * 0.4 + light) as u8);
        }
        let ((glare, about), own, other) = (whole(&glare), whole(&card(1)), whole(&card(2)));
        let (own, other) = (own.0.bits(), other.0.bits());
        for glare in [glare, about] {
            assert!(glare.certainty(&own) > 2.0 * glare.certainty(&other).max(5.0));
            // (about the same by its own bits)
            let by_bits = |card: &Bits| Bits::certainty(glare.bits().different(card));
            assert!(by_bits(&own) > 8.0 && by_bits(&own) > 1.5 * by_bits(&other));
        }
        assert_eq!(own.different(&own), 0);
    }

    #[test]
    fn table_is_sorted() {
        let table = WholeTable::bundled();
        assert_eq!(table.0.len() % RECORD, 0);
        let keys: Vec<u64> = (table.0.as_chunks::<RECORD>().0.iter())
            .map(|r| u64::from_le_bytes(r[..8].try_into().unwrap()))
            .collect();
        assert!(keys.windows(2).all(|w| w[0] < w[1]));
    }
}
