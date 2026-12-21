//! Hashes of the artwork of cards in a picture, to compare with the ones of the illustrations
//! (see [`ArtHash`]: by edge orientations, which change less than the whole card in photos).
//!
//! The card database doesn't have the hashes of the artworks yet: until it does, they are in
//! `art.bin`, made from the images of the card database (see `examples/art_table.rs`), by the
//! `img_hash` of the illustrations.

use crate::field::{Areas, Fields};
use crate::integral::Integral;
use crate::rect::Rect;
use hocg_fan_sim_assets_model::ArtHash;
use hocg_fan_sim_assets_model::art_hash::{self, Activity};

/// Size of a record of `art.bin`: the key of the `img_hash`, and the hash.
const RECORD: usize = 8 + art_hash::BYTES;

const CX: usize = 8;
const CY: usize = 6;
const CP: usize = 6;
const ORI: usize = 4;
const DIMS: usize = CX * CY * ORI;

/// The directions of the lines of some samples (as 4 bins over a half turn), by how much the light
/// changes to the right and down: the first bin of each, how much it is in the next one, and how
/// much it changes. (Without branches, for several samples at once. The arc tangent is a
/// polynomial, off by 1e-5 radians at most.)
#[inline]
pub(crate) fn directions<const N: usize>(
    right: &[f32; N],
    down: &[f32; N],
) -> ([u32; N], [f32; N], [f32; N]) {
    use std::f32::consts::{FRAC_PI_2, PI};
    let mut bins = [0u32; N];
    let mut next = [0.0f32; N];
    let mut change = [0.0f32; N];
    for i in 0..N {
        let (x, y) = (right[i], down[i]);
        let (ax, ay) = (x.abs(), y.abs());
        let steep = ay > ax;
        let (most, least) = if steep { (ay, ax) } else { (ax, ay) };
        let a = least / (most + 1e-30);
        let s = a * a;
        let angle = ((-0.046_496_475 * s + 0.159_314_22) * s - 0.327_622_76) * s * a + a;
        let angle = if steep { FRAC_PI_2 - angle } else { angle };
        let angle = if x * y < 0.0 { PI - angle } else { angle };
        let bin = angle * (ORI as f32 / PI);
        let first = bin as u32;
        bins[i] = first;
        next[i] = bin - first as f32;
        change[i] = (x * x + y * y).sqrt();
    }
    (bins, next, change)
}

/// How much the light changes to the right and down at the samples of a row (not at the ones on
/// the sides of the picture).
#[inline]
pub(crate) fn changes<const N: usize>(light: &[f32], row: usize) -> ([f32; N], [f32; N]) {
    let (rows, _) = light.as_chunks::<N>();
    let (mut right, mut down) = ([0.0f32; N], [0.0f32; N]);
    let at = &rows[row];
    for i in 1..N - 1 {
        right[i] = at[i + 1] - at[i - 1];
    }
    if row > 0 && row + 1 < rows.len() {
        let (above, below) = (&rows[row - 1], &rows[row + 1]);
        for i in 0..N {
            down[i] = below[i] - above[i];
        }
    }
    (right, down)
}

/// Computes orientation histograms and cell gradient sums from `48 x 36` light samples.
fn histograms(light: &[f32; 48 * 36]) -> ([f32; DIMS], [f32; CX * CY], Activity) {
    const W: usize = CX * CP;
    let mut hist = [[0f32; ORI]; CX * CY];
    let mut cell_gradient = [0f32; CX * CY];
    for (cy, (hist, cell_gradient)) in (hist.as_chunks_mut::<CX>().0.iter_mut())
        .zip(cell_gradient.as_chunks_mut::<CX>().0)
        .enumerate()
    {
        // (the columns of the cells of a row first, all at once)
        let mut columns = [[0f32; W]; ORI];
        for y in cy * CP..(cy + 1) * CP {
            let (right, down) = changes::<W>(light, y);
            let (bins, next, change) = directions(&right, &down);
            for (ori, column) in columns.iter_mut().enumerate() {
                let (first, second) = (ori as u32, (ori + ORI - 1) as u32 % ORI as u32);
                for x in 0..W {
                    let bin = bins[x] % ORI as u32;
                    let is_first = if bin == first { 1.0 - next[x] } else { 0.0 };
                    let is_next = if bin == second { next[x] } else { 0.0 };
                    column[x] += (is_first + is_next) * change[x];
                }
            }
        }
        for cx in 0..CX {
            for ori in 0..ORI {
                hist[cx][ori] = columns[ori][cx * CP..(cx + 1) * CP].iter().sum();
            }
            cell_gradient[cx] = hist[cx].iter().sum();
        }
    }
    let hist: [f32; DIMS] = std::array::from_fn(|i| hist[i / ORI][i % ORI]);
    let activity = activity(&cell_gradient);
    (hist, cell_gradient, activity)
}

/// How much detail there is, by how much the light changes in each cell.
fn activity(cell_gradient: &[f32; CX * CY]) -> Activity {
    let inv_cell = 1.0 / (CP * CP) as f32;
    let mut active_cells = 0usize;
    let mut grad_sum = 0.0f32;
    for &g in cell_gradient {
        let m = g * inv_cell;
        if m >= 4.0 {
            active_cells += 1;
        }
        grad_sum += m;
    }
    Activity {
        active_cells,
        mean_gradient: grad_sum / (CX * CY) as f32,
    }
}

/// Normalizes and quartile-quantizes `8 * 6 * 4` orientation histograms into an [`ArtHash`].
fn quantize(mut hist: [f32; DIMS]) -> ArtHash {
    let mut norms = [0f32; CX * CY];
    for (n, c) in norms.iter_mut().zip(hist.as_chunks::<ORI>().0) {
        *n = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2] + c[3] * c[3] + 1e-4).sqrt();
    }
    let global = norms.iter().sum::<f32>() / norms.len() as f32 * 0.5 + 1e-4;
    for (cell, norm) in hist.as_chunks_mut::<ORI>().0.iter_mut().zip(&norms) {
        let s = 1.0 / (norm + global);
        for v in cell {
            *v *= s;
        }
    }
    let mut order: [u8; DIMS] = std::array::from_fn(|i| i as u8);
    order.sort_unstable_by(|&i, &j| hist[i as usize].total_cmp(&hist[j as usize]));
    let (mut a, mut b) = ([0u64; 3], [0u64; 3]);
    let q = DIMS / 4;
    for (rank, &i) in order.iter().enumerate() {
        let (w, bit) = (i as usize / 64, 1u64 << (i as usize % 64));
        if rank >= 2 * q {
            a[w] |= bit;
        }
        if (q..2 * q).contains(&rank) || rank >= 3 * q {
            b[w] |= bit;
        }
    }
    let mut bytes = [0u8; art_hash::BYTES];
    for (chunk, word) in bytes
        .as_chunks_mut::<8>()
        .0
        .iter_mut()
        .zip(a.iter().chain(&b))
    {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    ArtHash::from_bytes(&bytes).expect("valid art hash")
}

/// The hash of the artwork of a card, with how much detail it has (a flat area has a hash of
/// its noise).
pub fn hash(img: &Integral, card: &Rect) -> (ArtHash, Activity) {
    let mut light = [0.0f32; 48 * 36];
    img.light_art_into(card, art_hash::WINDOW, &mut light);
    let (hist, _, activity) = histograms(&light);
    (quantize(hist), activity)
}

/// Like [`hash`], returning `None` before normalization and sorting when detail is below
/// `(min_active, min_grad)`.
pub(crate) fn hash_if_active(
    img: &Integral,
    card: &Rect,
    min_active: usize,
    min_grad: f32,
) -> Option<ArtHash> {
    let mut light = [0.0f32; 48 * 36];
    img.light_art_into(card, art_hash::WINDOW, &mut light);
    let (hist, _, activity) = histograms(&light);
    (activity.active_cells >= min_active && activity.mean_gradient >= min_grad)
        .then(|| quantize(hist))
}

/// Like [`hash_if_active`], for one of many windows of a size, moved a bit: with where it is.
pub(crate) fn hash_window(
    fields: &mut Fields,
    img: &Integral,
    window: &Rect,
    min_active: usize,
    min_grad: f32,
) -> Option<(ArtHash, Rect)> {
    const FIELD: Areas<CX, CY> = Areas {
        cell: CP,
        part: art_hash::WINDOW,
        inside: false,
        light: |light| light,
        precision: 256.0,
    };
    let Some((window, changes)) = fields.changes(img, window, &FIELD) else {
        return Some((hash_if_active(img, window, min_active, min_grad)?, *window));
    };
    let cells = changes.as_flattened();
    let activity = activity(&std::array::from_fn(|i| cells[i].iter().sum()));
    (activity.active_cells >= min_active && activity.mean_gradient >= min_grad).then(|| {
        let hist = std::array::from_fn(|i| cells[i / ORI][i % ORI]);
        (quantize(hist), window)
    })
}

/// Some artworks, to find how far the closest one is faster: their hashes as words.
pub(crate) struct Screen(Vec<([u64; 3], [u64; 3])>);

/// Artworks with more different first bits than this (out of 192, about half are by chance) are
/// never close.
const FAR_BITS: u32 = 84;

impl Screen {
    pub(crate) fn new(arts: &[ArtHash]) -> Self {
        Self(arts.iter().map(Self::words).collect())
    }

    fn words(art: &ArtHash) -> ([u64; 3], [u64; 3]) {
        let bytes = art.to_bytes();
        let word = |i: usize| u64::from_le_bytes(bytes.as_chunks::<8>().0[i]);
        ([0, 1, 2].map(word), [3, 4, 5].map(word))
    }

    /// The distance to the closest one (see [`ArtHash::dist`]), if one is close.
    pub(crate) fn closest(&self, art: &ArtHash) -> Option<u32> {
        let (a, b) = Self::words(art);
        let count = |a: &[u64; 3], b: &[u64; 3]| {
            (a[0] ^ b[0]).count_ones() + (a[1] ^ b[1]).count_ones() + (a[2] ^ b[2]).count_ones()
        };
        let mut closest = u32::MAX;
        for (other_a, other_b) in &self.0 {
            let first = count(&a, other_a);
            if first > FAR_BITS {
                continue;
            }
            let others = 2 * (count(&a, other_b) + count(&b, other_a)) + count(&b, other_b);
            closest = closest.min(4 * first + others);
        }
        (closest < u32::MAX).then(|| closest.saturating_sub(2 * DIMS as u32))
    }
}

/// The key of an `img_hash` in `art.bin` (FNV-1a).
pub fn key(img_hash: &str) -> u64 {
    img_hash.bytes().fold(0xcbf29ce484222325, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    })
}

/// The record of `art.bin` of the hash of an image.
pub fn record(img_hash: &str, art: ArtHash) -> [u8; RECORD] {
    let mut record = [0; RECORD];
    record[..8].copy_from_slice(&key(img_hash).to_le_bytes());
    record[8..].copy_from_slice(&art.to_bytes());
    record
}

/// The hashes of the artworks of the illustrations, by `img_hash`.
pub struct ArtTable(&'static [u8]);

impl ArtTable {
    pub fn bundled() -> Self {
        Self(include_bytes!("art.bin"))
    }

    pub fn get(&self, img_hash: &str) -> Option<ArtHash> {
        let records = self.0.as_chunks::<RECORD>().0;
        let key = key(img_hash);
        // (the records are sorted by key)
        let i = records
            .binary_search_by_key(&key, |r| u64::from_le_bytes(r[..8].try_into().unwrap()))
            .ok()?;
        ArtHash::from_bytes(&records[i][8..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbImage;

    #[test]
    fn same_hash_as_the_card_database() {
        // the hashes of the illustrations are of their whole image
        let card = RgbImage::from_fn(630, 880, |x, y| {
            let v = ((x * 13 + y * 29 + (x * y) / 17) % 251) as u8;
            image::Rgb([v, v / 2, 255 - v])
        });
        let (here, _) = hash(
            &Integral::new(&card),
            &Rect::upright(0.0, 0.0, 630.0, 880.0),
        );
        // (the light is rounded a bit differently: some of the values near a limit are over it)
        let there = ArtHash::of_image(630, 880, card.as_raw());
        assert!(here.dist(&there) <= 12, "{}", here.dist(&there));
    }

    #[test]
    fn the_closest_artwork_is_as_far_as_by_its_hash() {
        let arts: Vec<ArtHash> = (ArtTable::bundled().0.as_chunks::<RECORD>().0.iter())
            .take(41)
            .filter_map(|record| ArtHash::from_bytes(&record[8..]))
            .collect();
        let screen = Screen::new(&arts[..40]);
        for art in &arts {
            let closest = (arts[..40].iter()).map(|other| art.dist(other)).min();
            let found = screen.closest(art);
            assert!(found == closest || closest > Some(300) && found > closest || found.is_none());
            assert!(found.is_some() || closest > Some(300));
        }
    }

    #[test]
    fn table_is_sorted() {
        let table = ArtTable::bundled();
        assert_eq!(table.0.len() % RECORD, 0);
        let keys: Vec<u64> = table
            .0
            .as_chunks::<RECORD>()
            .0
            .iter()
            .map(|r| u64::from_le_bytes(r[..8].try_into().unwrap()))
            .collect();
        assert!(keys.windows(2).all(|w| w[0] < w[1]));
    }
}
