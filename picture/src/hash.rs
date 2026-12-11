//! Image hashes of cards, computed like the assets CLI computes the `img_hash` of the
//! illustrations (`v3|H32=..|CYM=..`), so a card in a picture can be compared with them.
//!
//! The hash is the 32x32 double gradient hash of `image_hasher`, with DCT preprocessing, of the
//! card in "saturation gray", plus its average color. Only the low frequencies of a 34x34
//! resize are kept, so it is computed here from a small copy of the card, with the resize and
//! the DCT precomputed for that size: it is much faster, and gives the same bits.

use crate::art::ArtTable;
use hocg_fan_sim_assets_model::{ArtHash, CardsDatabase, ImgHash};
use image::RgbImage;

/// Size a card is reduced to before hashing.
pub const WORK_W: u32 = 68;
pub const WORK_H: u32 = 96;

/// Side of the image the DCT is computed on: (32 / 2 + 1) * 2.
const DCT_SIDE: usize = 34;
/// Low frequencies kept by the DCT, on each side.
const KEEP: usize = 17;
/// 17 * 16 * 2 bits.
const WORDS: usize = 9;

/// An illustration of the card database.
pub struct Entry {
    pub card_number: String,
    pub illustration_idx: usize,
    pub hash: ImgHash,
    /// the hash of its artwork, if it is known
    pub art: Option<ArtHash>,
}

/// The hashes of all the illustrations of the card database.
pub struct HashIndex {
    pub entries: Vec<Entry>,
    /// contiguous table of `(art_hash, entry_idx)` for cache-friendly art scanning
    pub arts: Vec<(ArtHash, usize)>,
}

impl HashIndex {
    pub fn new(db: &CardsDatabase) -> Self {
        let table = ArtTable::bundled();
        let entries: Vec<Entry> = db
            .values()
            .flat_map(|card| card.illustrations.iter().enumerate())
            .filter_map(|(illustration_idx, illust)| {
                Some(Entry {
                    card_number: illust.card_number.clone(),
                    illustration_idx,
                    hash: ImgHash::parse(&illust.img_hash)?,
                    // (the database doesn't have the hashes of the artworks yet)
                    art: ArtHash::parse(&illust.art_hash).or_else(|| table.get(&illust.img_hash)),
                })
            })
            .collect();
        let arts = entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| Some((e.art?, i)))
            .collect();
        Self { entries, arts }
    }

    /// The `n` closest illustrations, closest first: (distance, index of the entry).
    pub fn closest(&self, hash: &ImgHash, n: usize) -> Vec<(u32, usize)> {
        let mut all: Vec<_> = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| (dist(hash, &e.hash), i))
            .collect();
        let n = n.min(all.len());
        if n == 0 {
            return vec![];
        }
        all.select_nth_unstable(n - 1);
        all.truncate(n);
        all.sort_unstable();
        all
    }
}

/// Distance between two image hashes (see [`ImgHash::dist`]), mostly from 0 to 1000.
#[inline]
pub fn dist(a: &ImgHash, b: &ImgHash) -> u32 {
    a.dist(b) as u32
}

/// Lanczos3 weights to resize `from` samples to `to`, like `image::imageops::resize`: for
/// each output sample, the first input sample and the weights of the input samples.
fn lanczos_weights(from: usize, to: usize) -> Vec<(usize, Vec<f32>)> {
    fn sinc(t: f32) -> f32 {
        let a = t * std::f32::consts::PI;
        if t == 0.0 { 1.0 } else { a.sin() / a }
    }
    let kernel = |x: f32| {
        if x.abs() < 3.0 {
            sinc(x) * sinc(x / 3.0)
        } else {
            0.0
        }
    };
    let ratio = from as f32 / to as f32;
    let sratio = ratio.max(1.0);
    let support = 3.0 * sratio;
    (0..to)
        .map(|o| {
            let input = (o as f32 + 0.5) * ratio;
            let left = ((input - support).floor() as i64).clamp(0, from as i64 - 1) as usize;
            let right =
                ((input + support).ceil() as i64).clamp(left as i64 + 1, from as i64) as usize;
            let input = input - 0.5;
            let mut weights: Vec<f32> = (left..right)
                .map(|i| kernel((i as f32 - input) / sratio))
                .collect();
            let sum: f32 = weights.iter().sum();
            weights.iter_mut().for_each(|w| *w /= sum);
            (left, weights)
        })
        .collect()
}

/// Computes the hashes of cards reduced to the work size.
pub struct CardHasher {
    rows: Vec<(usize, Vec<f32>)>,
    columns: Vec<(usize, Vec<f32>)>,
    /// `cos[k][n]` of the DCT-II, for the kept frequencies
    cos: Vec<[f32; DCT_SIDE]>,
    /// "saturation gray" of a pixel, by its largest and smallest channel (`max << 8 | min`)
    gray: Vec<u8>,
    /// a channel in CMY, by the largest channel and the channel (`max << 8 | channel`)
    cmy: Vec<u8>,
}

impl CardHasher {
    pub fn new() -> Self {
        let cos = (0..KEEP)
            .map(|k| {
                std::array::from_fn(|n| {
                    (std::f64::consts::PI * k as f64 * (2 * n + 1) as f64 / (2 * DCT_SIDE) as f64)
                        .cos() as f32
                })
            })
            .collect();
        // the same computations as the assets CLI, for all the values
        let gray = (0..1 << 16)
            .map(|i| {
                let (max, min) = ((i >> 8) as f32, (i & 0xff) as f32);
                let saturation = if max == 0.0 { 0.0 } else { (max - min) / max };
                ((1.0 - saturation) * 255.0) as u8
            })
            .collect();
        let cmy = (0..1 << 16)
            .map(|i| {
                let (max, v) = ((i >> 8) as f32 / 255.0, (i & 0xff) as f32 / 255.0);
                let k = 1.0 - max;
                // black pixels count as 0
                if k >= 1.0 {
                    0
                } else {
                    ((1.0 - v - k) / (1.0 - k) * 255.0) as u8
                }
            })
            .collect();
        Self {
            rows: lanczos_weights(WORK_H as usize, DCT_SIDE),
            columns: lanczos_weights(WORK_W as usize, DCT_SIDE),
            cos,
            gray,
            cmy,
        }
    }

    /// The hash of a card of the work size.
    pub fn hash(&self, card: &RgbImage) -> ImgHash {
        debug_assert_eq!(card.dimensions(), (WORK_W, WORK_H));
        let (w, h) = (WORK_W as usize, WORK_H as usize);
        // "saturation gray" and average color, in "CYM" as the assets CLI writes it: its second
        // value is the magenta, and its third the yellow
        let mut gray = vec![0u8; w * h];
        let mut sums = [0u32; 3];
        for (g, p) in gray.iter_mut().zip(card.as_raw().as_chunks::<3>().0) {
            let max = p[0].max(p[1]).max(p[2]) as usize;
            let min = p[0].min(p[1]).min(p[2]) as usize;
            *g = self.gray[max << 8 | min];
            let cmy = &self.cmy[max << 8..(max + 1) << 8];
            for (sum, v) in sums.iter_mut().zip(p) {
                *sum += cmy[*v as usize] as u32;
            }
        }
        let color = sums.map(|sum| (sum / (w * h) as u32) as u8);
        // the middle of the card is blurred (where "SAMPLE" is written on preview images): the
        // CLI blurs 558 pixel high images with a sigma of 20
        let (top, bottom) = (h * 170 / 560, h * 340 / 560);
        fast_blur(
            &mut gray[top * w..bottom * w],
            w,
            bottom - top,
            20.0 * h as f32 / 558.0,
        );
        // resize to the DCT size like the image crate: rows first in floats, then columns
        // rounded to bytes
        let mut rows = vec![0f32; DCT_SIDE * w];
        for (out, (top, weights)) in rows.chunks_exact_mut(w).zip(&self.rows) {
            for (i, weight) in weights.iter().enumerate() {
                let src = &gray[(top + i) * w..(top + i + 1) * w];
                for (o, v) in out.iter_mut().zip(src) {
                    *o += *v as f32 * weight;
                }
            }
        }
        let mut small = [[0f32; DCT_SIDE]; DCT_SIDE];
        for (row, src) in small.iter_mut().zip(rows.chunks_exact(w)) {
            for (value, (left, weights)) in row.iter_mut().zip(&self.columns) {
                let sum: f32 = weights
                    .iter()
                    .zip(&src[*left..])
                    .map(|(weight, v)| v * weight)
                    .sum();
                *value = sum.clamp(0.0, 255.0).round();
            }
        }
        // 2D DCT of the kept frequencies, rows then columns (the scale does not matter, only
        // the comparisons between values)
        let mut half = [[0f32; KEEP]; DCT_SIDE];
        for (out, row) in half.iter_mut().zip(&small) {
            for (value, cos) in out.iter_mut().zip(&self.cos) {
                *value = row.iter().zip(cos).map(|(v, c)| v * c).sum();
            }
        }
        let mut dct = [[0f32; KEEP]; KEEP];
        for (row, cos) in dct.iter_mut().zip(&self.cos) {
            for (kx, value) in row.iter_mut().enumerate() {
                *value = half.iter().zip(cos).map(|(h, c)| h[kx] * c).sum();
            }
        }
        // double gradient: along the rows, then along the columns
        let mut bits = [0u64; WORDS];
        let mut i = 0;
        let mut push = |bit: bool| {
            if bit {
                bits[i / 64] |= 1 << (i % 64);
            }
            i += 1;
        };
        for row in &dct {
            for pair in row.windows(2) {
                push(pair[0] < pair[1]);
            }
        }
        for x in 0..KEEP {
            for rows in dct.windows(2) {
                push(rows[0][x] < rows[1][x]);
            }
        }
        let bytes: Vec<u8> = bits.iter().flat_map(|w| w.to_le_bytes()).collect();
        ImgHash::new(&bytes, Some(color)).expect("short enough")
    }
}

/// `image::imageops::fast_blur` of a gray image, with the same results: 3 box blurs, each a
/// horizontal then a vertical pass. (The sums of whole numbers are exact in floats, and the
/// averages are never close to a half: `+ 0.5` rounds like `round`.)
fn fast_blur(pixels: &mut [u8], w: usize, h: usize, sigma: f32) {
    if w == 0 || h == 0 {
        return;
    }
    let mut line = vec![];
    let mut sums = vec![0u32; w];
    for radius in boxes_for_gauss(sigma, 3) {
        let weight = 1f32 / (radius * 2 + 1) as f32;
        let average = |sum: u32| (sum as f32 * weight + 0.5) as u8;
        // along the rows, with the edge pixels repeated
        for row in pixels.chunks_exact_mut(w) {
            line.clear();
            line.extend(std::iter::repeat_n(row[0], radius));
            line.extend_from_slice(row);
            line.extend(std::iter::repeat_n(row[w - 1], radius + 1));
            let mut sum: u32 = line[..radius * 2 + 1].iter().map(|v| *v as u32).sum();
            for (x, out) in row.iter_mut().enumerate() {
                *out = average(sum);
                sum += line[x + radius * 2 + 1] as u32;
                sum -= line[x] as u32;
            }
        }
        // along the columns: the sums of all the columns at once, a row at a time
        let at = |y: usize| y.min(h - 1) * w;
        for (x, sum) in sums.iter_mut().enumerate() {
            *sum = pixels[x] as u32 * (radius as u32 + 1)
                + (1..=radius).map(|y| pixels[at(y) + x] as u32).sum::<u32>();
        }
        line.clear();
        line.extend_from_slice(pixels);
        for y in 0..h {
            let (next, previous) = (at(y + radius + 1), at(y.saturating_sub(radius)));
            let out = &mut pixels[y * w..(y + 1) * w];
            for (x, (out, sum)) in out.iter_mut().zip(&mut sums).enumerate() {
                *out = average(*sum);
                *sum += line[next + x] as u32;
                *sum -= line[previous + x] as u32;
            }
        }
    }
}

/// The radii of box blurs that make a gaussian blur, as in the image crate.
fn boxes_for_gauss(sigma: f32, n: usize) -> Vec<usize> {
    let w_ideal = f32::sqrt((12.0 * sigma.powi(2) / (n as f32)) + 1.0);
    let mut w_l = w_ideal.floor();
    if w_l % 2.0 == 0.0 {
        w_l -= 1.0;
    }
    let w_u = w_l + 2.0;
    let m_ideal = 0.25 * (n as f32) * (w_l + 3.0) - 3.0 * sigma.powi(2) * (w_l + 1.0).recip();
    let m = f32::round(m_ideal) as usize;
    (0..n)
        .map(|i| if i < m { w_l as usize } else { w_u as usize })
        .map(|w| {
            let r = w.saturating_sub(1) / 2;
            if r % 2 == 0 { r + 1 } else { r }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integral::{Integral, tests::pattern};
    use crate::rect::Rect;

    /// The preparation of the assets CLI, for the hash.
    fn prep_for_hash(img: &RgbImage) -> image::GrayImage {
        use image::imageops;
        let mut gray = image::GrayImage::from_fn(img.width(), img.height(), |x, y| {
            let [r, g, b] = img.get_pixel(x, y).0;
            let max = r.max(g).max(b) as f32;
            let min = r.min(g).min(b) as f32;
            let saturation = if max == 0.0 { 0.0 } else { (max - min) / max };
            image::Luma([((1.0 - saturation) * 255.0) as u8])
        });
        let top = img.height() * 170 / 560;
        let bottom = img.height() * 340 / 560;
        let band = imageops::crop_imm(&gray, 0, top, img.width(), bottom - top).to_image();
        let blurred = imageops::fast_blur(&band, 20.0 * img.height() as f32 / 558.0);
        imageops::overlay(&mut gray, &blurred, 0, top as i64);
        gray
    }

    /// The average color of the assets CLI.
    fn average_color(img: &RgbImage) -> [u8; 3] {
        let mut sums = [0u64; 3];
        for p in img.pixels() {
            let [r, g, b] = p.0.map(|v| v as f32 / 255.0);
            let k = 1.0 - r.max(g).max(b);
            if k >= 1.0 {
                continue;
            }
            let c = (1.0 - r - k) / (1.0 - k);
            let m = (1.0 - g - k) / (1.0 - k);
            let y = (1.0 - b - k) / (1.0 - k);
            for (sum, value) in sums.iter_mut().zip([c, m, y]) {
                *sum += (value * 255.0) as u64;
            }
        }
        let n = (img.width() as u64 * img.height() as u64).max(1);
        sums.map(|sum| (sum / n) as u8)
    }

    #[test]
    fn blur_is_the_same_as_the_image_crate() {
        for (w, h, sigma) in [(68, 29, 3.44), (40, 13, 1.2), (7, 50, 9.0), (1, 1, 2.0)] {
            let img = image::GrayImage::from_fn(w, h, |x, y| {
                image::Luma([((x * 37 + y * 11 + x * y * 7) % 256) as u8])
            });
            let expected = image::imageops::fast_blur(&img, sigma);
            let mut pixels = img.into_raw();
            fast_blur(&mut pixels, w as usize, h as usize, sigma);
            assert_eq!(pixels, expected.into_raw(), "{w}x{h} {sigma}");
        }
    }

    #[test]
    fn hash_is_the_same_as_image_hasher() {
        let hasher = image_hasher::HasherConfig::new()
            .hash_size(32, 32)
            .preproc_dct()
            .hash_alg(image_hasher::HashAlg::DoubleGradient)
            .to_hasher();
        let card_hasher = CardHasher::new();
        for (w, h) in [(68, 96), (200, 300), (40, 50)] {
            let card =
                Integral::new(&pattern(w, h)).crop(&Rect::upright(0.0, 0.0, w as f32, h as f32));
            let expected = hasher.hash_image(&prep_for_hash(&card));
            let hash = card_hasher.hash(&card);
            let expected = ImgHash::new(expected.as_bytes(), Some(average_color(&card)));
            assert_eq!(Some(hash), expected);
        }
    }
}
