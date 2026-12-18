//! Hashes of the artwork of cards in a picture, to compare with the ones of the illustrations
//! (see [`ArtHash`]: by edge orientations, which change less than the whole card in photos).
//!
//! The card database doesn't have the hashes of the artworks yet: until it does, they are in
//! `art.bin`, made from the images of the card database (see `examples/art_table.rs`), by the
//! `img_hash` of the illustrations.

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

/// Fast polynomial `atan2` (max error ~1e-5 rad) avoiding libm overhead in tight gradient loops.
#[inline]
pub(crate) fn atan2_fast(y: f32, x: f32) -> f32 {
    let (ax, ay) = (x.abs(), y.abs());
    let (mx, mn) = (ax.max(ay), ax.min(ay));
    let a = mn / mx.max(1e-30);
    let s = a * a;
    let mut r = ((-0.046_496_475 * s + 0.159_314_22) * s - 0.327_622_76) * s * a + a;
    if ay > ax {
        r = std::f32::consts::FRAC_PI_2 - r;
    }
    if x < 0.0 {
        r = std::f32::consts::PI - r;
    }
    if y < 0.0 {
        r = -r;
    }
    r
}

/// Computes orientation histograms and cell gradient sums from `48 x 36` light samples.
fn histograms(light: &[f32; 48 * 36]) -> ([f32; DIMS], [f32; CX * CY], Activity) {
    let (cols, rows) = art_hash::SAMPLES;
    let mut hist = [0f32; DIMS];
    let mut cell_gradient = [0f32; CX * CY];
    let bins_per_radian = ORI as f32 / std::f32::consts::PI;
    for y in 0..rows {
        let row = y * cols;
        for x in 0..cols {
            let gx = if x > 0 && x + 1 < cols {
                light[row + x + 1] - light[row + x - 1]
            } else {
                0.0
            };
            let gy = if y > 0 && y + 1 < rows {
                light[row + cols + x] - light[row - cols + x]
            } else {
                0.0
            };
            let sq = gx * gx + gy * gy;
            if sq == 0.0 {
                continue;
            }
            let gradient = sq.sqrt();
            let cell = y / CP * CX + x / CP;
            cell_gradient[cell] += gradient;
            let mut angle = atan2_fast(gy, gx);
            if angle < 0.0 {
                angle += std::f32::consts::PI;
            }
            let bin = angle * bins_per_radian;
            let b0 = (bin as usize) & (ORI - 1);
            let b1 = (b0 + 1) & (ORI - 1);
            let w1 = bin - bin.floor();
            hist[cell * ORI + b0] += (1.0 - w1) * gradient;
            hist[cell * ORI + b1] += w1 * gradient;
        }
    }
    let inv_cell = 1.0 / (CP * CP) as f32;
    let mut active_cells = 0usize;
    let mut grad_sum = 0.0f32;
    for &g in &cell_gradient {
        let m = g * inv_cell;
        if m >= 4.0 {
            active_cells += 1;
        }
        grad_sum += m;
    }
    let activity = Activity {
        active_cells,
        mean_gradient: grad_sum / (CX * CY) as f32,
    };
    (hist, cell_gradient, activity)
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
        assert_eq!(here, ArtHash::of_image(630, 880, card.as_raw()));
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
