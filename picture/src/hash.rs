//! Image hashes of cards, computed like the assets CLI computes the `img_hash` of the
//! illustrations (`v3|H32=..|CYM=..`), so a card in a picture can be compared with them.
//!
//! The hash is the 32x32 double gradient hash of `image_hasher`, with DCT preprocessing, of the
//! card in "saturation gray", plus its average color. Only the low frequencies of a 34x34
//! resize are kept, so it is computed here from a small copy of the card, with the resize and
//! the DCT precomputed for that size: it is much faster, and gives the same bits.

use crate::whole::Bits;
use hocg_fan_sim_assets_model::recognition::RecognitionTable;
use hocg_fan_sim_assets_model::{ArtHash, CardRarity, CardType, CardsDatabase, ImgHash};
#[cfg(test)]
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
    pub rarity: CardRarity,
    pub hash: ImgHash,
    /// the same as it is written, to look it up in the files of the assets
    pub(crate) img_hash: String,
    /// average CMY color stored in `img_hash` (`CYM=RRGGBB`), if present
    pub color: Option<[u8; 3]>,
    /// the hash of its artwork, if it is known
    pub art: Option<ArtHash>,
    /// the fingerprint of the whole card, if it is known
    pub(crate) whole: Option<Bits>,
    /// how many copies a deck can have, without the restrictions
    pub max_amount: u32,
    /// it goes in the main deck
    pub is_main: bool,
}

impl Entry {
    /// It is an oshi: a deck has a single one.
    pub(crate) fn is_oshi(&self) -> bool {
        !self.is_main && self.max_amount <= 1
    }
}

/// The hashes of all the illustrations of the card database.
pub struct HashIndex {
    pub entries: Vec<Entry>,
    /// contiguous table of `(art_hash, entry_idx)` for cache-friendly art scanning
    pub arts: Vec<(ArtHash, usize)>,
    /// exact-deduplicated art hashes for faster `closest_art` screening
    pub(crate) unique_arts: Vec<ArtHash>,
}

impl HashIndex {
    /// With the hashes to recognize the cards in photos: the cards that don't have any are only
    /// recognized in screenshots.
    pub fn new(db: &CardsDatabase, recognition: &RecognitionTable) -> Self {
        let mut entries: Vec<Entry> = db
            .values()
            .flat_map(|card| {
                let illustrations = card.illustrations.iter().enumerate();
                illustrations.map(move |(idx, illust)| (card, idx, illust))
            })
            .filter_map(|(card, illustration_idx, illust)| {
                let max = &card.max_amount;
                let max_amount = match card.card_type {
                    CardType::OshiHoloMember => 1,
                    // (a photo can be older than a restriction)
                    _ => max.japanese.max(max.english).unwrap_or(u32::MAX).max(4),
                };
                let recognition = recognition.get(&illust.img_hash);
                Some(Entry {
                    card_number: illust.card_number.clone(),
                    illustration_idx,
                    rarity: illust.rarity.clone(),
                    hash: ImgHash::parse(&illust.img_hash)?,
                    img_hash: illust.img_hash.clone(),
                    color: parse_cym(&illust.img_hash),
                    art: recognition.map(|hashes| hashes.art),
                    whole: recognition.map(|hashes| hashes.whole.into()),
                    max_amount,
                    is_main: !matches!(card.card_type, CardType::OshiHoloMember | CardType::Cheer),
                })
            })
            .collect();
        // Keep entry order deterministic regardless of `CardsDatabase` HashMap iteration order.
        entries.sort_by(|a, b| {
            (&a.card_number, a.illustration_idx).cmp(&(&b.card_number, b.illustration_idx))
        });
        let arts: Vec<(ArtHash, usize)> = entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| Some((e.art?, i)))
            .collect();
        let mut unique_arts: Vec<ArtHash> = Vec::with_capacity(arts.len());
        let mut seen = std::collections::HashSet::with_capacity(arts.len());
        for &(a, _) in &arts {
            if seen.insert(a.to_bytes()) {
                unique_arts.push(a);
            }
        }
        Self {
            entries,
            arts,
            unique_arts,
        }
    }

    /// The distance to the closest illustration (`u32::MAX` if the index is empty).
    pub fn min_dist(&self, hash: &ImgHash) -> u32 {
        self.entries
            .iter()
            .map(|e| dist(hash, &e.hash))
            .min()
            .unwrap_or(u32::MAX)
    }

    /// The `N` closest illustrations, closest first: (distance, index of the entry), and how many
    /// were found (up to `N`).
    pub fn closest_top<const N: usize>(&self, hash: &ImgHash) -> ([(u32, usize); N], usize) {
        top_k(
            self.entries
                .iter()
                .enumerate()
                .map(|(i, e)| (dist(hash, &e.hash), i)),
        )
    }
}

/// The `N` smallest `(distance, index)` items in ascending order, without allocating.
pub(crate) fn top_k<const N: usize>(
    items: impl Iterator<Item = (u32, usize)>,
) -> ([(u32, usize); N], usize) {
    let mut buf = [(u32::MAX, usize::MAX); N];
    let mut len = 0;
    if N == 0 {
        return (buf, 0);
    }
    for item in items {
        if len < N {
            let mut i = len;
            while i > 0 && item < buf[i - 1] {
                buf[i] = buf[i - 1];
                i -= 1;
            }
            buf[i] = item;
            len += 1;
        } else if item < buf[N - 1] {
            let mut i = N - 1;
            while i > 0 && item < buf[i - 1] {
                buf[i] = buf[i - 1];
                i -= 1;
            }
            buf[i] = item;
        }
    }
    (buf, len)
}

/// Distance between two image hashes (see [`ImgHash::dist`]), mostly from 0 to 1000.
#[inline]
pub fn dist(a: &ImgHash, b: &ImgHash) -> u32 {
    a.dist(b) as u32
}

/// Parses the `CYM=RRGGBB` average color component from an `img_hash` string.
pub(crate) fn parse_cym(s: &str) -> Option<[u8; 3]> {
    for part in s.split('|').skip(1) {
        if let Some(("CYM", value)) = part.split_once('=')
            && value.len() == 6
        {
            let byte = |i: usize| u8::from_str_radix(value.get(i..i + 2)?, 16).ok();
            return Some([byte(0)?, byte(2)?, byte(4)?]);
        }
    }
    None
}

/// Self-white-balanced average CMY color of a cropped card (`WORK_W * WORK_H * 3` RGB bytes).
///
/// Estimates scene illumination from the brightest ~8% of pixels (the white card frame and bright
/// highlights) so warm or cool indoor lighting does not shift blue cards toward purple.
pub(crate) fn white_balanced_cmy(raw: &[u8]) -> [f32; 3] {
    let pixels = raw.as_chunks::<3>().0;
    if pixels.is_empty() {
        return [0.0; 3];
    }
    let mut hist = [0u32; 766];
    for p in pixels {
        hist[p[0] as usize + p[1] as usize + p[2] as usize] += 1;
    }
    let target = (pixels.len() / 12).max(1) as u32;
    let mut count = 0u32;
    let mut thresh = 0usize;
    for luma in (0..hist.len()).rev() {
        count += hist[luma];
        if count >= target {
            thresh = luma;
            break;
        }
    }
    let mut white = [0.0f32; 3];
    let mut n_white = 0u32;
    for p in pixels {
        if p[0] as usize + p[1] as usize + p[2] as usize >= thresh {
            white[0] += p[0] as f32;
            white[1] += p[1] as f32;
            white[2] += p[2] as f32;
            n_white += 1;
        }
    }
    let inv_w = 1.0 / n_white.max(1) as f32;
    let w_rgb = white.map(|s| s * inv_w);
    let max_w = w_rgb[0].max(w_rgb[1]).max(w_rgb[2]);
    let scale = if max_w >= 40.0 {
        w_rgb.map(|c| (max_w / c.max(20.0)).min(1.6))
    } else {
        [1.0; 3]
    };
    let mut sums = [0.0f32; 3];
    for p in pixels {
        let r = (p[0] as f32 * scale[0]).min(255.0);
        let g = (p[1] as f32 * scale[1]).min(255.0);
        let b = (p[2] as f32 * scale[2]).min(255.0);
        let max = r.max(g).max(b);
        if max > 0.0 {
            let inv = 255.0 / max;
            sums[0] += (max - r) * inv;
            sums[1] += (max - g) * inv;
            sums[2] += (max - b) * inv;
        }
    }
    let inv_n = 1.0 / pixels.len() as f32;
    sums.map(|s| s * inv_n)
}

/// The middle of a cropped card (`WORK_W * WORK_H * 3` RGB bytes), away from the labels that can be
/// over its corners.
pub(crate) fn middle(raw: &[u8]) -> Vec<u8> {
    let (w, h) = (WORK_W as usize, WORK_H as usize);
    let columns = w / 5 * 3..(w - w / 5) * 3;
    let rows = raw.chunks_exact(w * 3).take(h * 7 / 10).skip(h / 6);
    rows.flat_map(|row| row[columns.clone()].iter().copied())
        .collect()
}

/// Glare-tolerant distance between an observed white-balanced CMY vector and a reference CMY.
///
/// Sleeve reflections desaturate colors by scaling CMY toward zero; projecting onto `[0.45, 1.15]`
/// of the reference absorbs desaturation while keeping neutral cards separate from colored ones.
pub(crate) fn color_dist(obs: [f32; 3], reference: [u8; 3]) -> f32 {
    let r = reference.map(|c| c as f32);
    let r2 = r[0] * r[0] + r[1] * r[1] + r[2] * r[2];
    if r2 < 1.0 {
        return (obs[0] * obs[0] + obs[1] * obs[1] + obs[2] * obs[2]).sqrt();
    }
    let s = ((obs[0] * r[0] + obs[1] * r[1] + obs[2] * r[2]) / r2).clamp(0.45, 1.15);
    let d0 = obs[0] - s * r[0];
    let d1 = obs[1] - s * r[1];
    let d2 = obs[2] - s * r[2];
    (d0 * d0 + d1 * d1 + d2 * d2).sqrt()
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
    #[cfg(test)]
    pub fn hash(&self, card: &RgbImage) -> ImgHash {
        debug_assert_eq!(card.dimensions(), (WORK_W, WORK_H));
        self.hash_raw(card.as_raw())
    }

    /// The hash of a card of the work size, from its raw RGB pixels.
    pub fn hash_raw(&self, raw: &[u8]) -> ImgHash {
        const W: usize = WORK_W as usize;
        const H: usize = WORK_H as usize;
        debug_assert_eq!(raw.len(), W * H * 3);
        // "saturation gray" and average color, in "CYM" as the assets CLI writes it: its second
        // value is the magenta, and its third the yellow
        let mut gray = [0u8; W * H];
        let mut sums = [0u32; 3];
        for (g, p) in gray.iter_mut().zip(raw.as_chunks::<3>().0) {
            let max = p[0].max(p[1]).max(p[2]) as usize;
            let min = p[0].min(p[1]).min(p[2]) as usize;
            *g = self.gray[max << 8 | min];
            let cmy = &self.cmy[max << 8..(max + 1) << 8];
            for (sum, v) in sums.iter_mut().zip(p) {
                *sum += cmy[*v as usize] as u32;
            }
        }
        let color = sums.map(|sum| (sum / (W * H) as u32) as u8);
        // the middle of the card is blurred (where "SAMPLE" is written on preview images): the
        // CLI blurs 558 pixel high images with a sigma of 20
        let (top, bottom) = (H * 170 / 560, H * 340 / 560);
        fast_blur(
            &mut gray[top * W..bottom * W],
            W,
            bottom - top,
            20.0 * H as f32 / 558.0,
        );
        // resize to the DCT size like the image crate: rows first in floats, then columns
        // rounded to bytes
        let mut rows = [0f32; DCT_SIDE * W];
        for (out, (top, weights)) in rows.as_chunks_mut::<W>().0.iter_mut().zip(&self.rows) {
            for (i, weight) in weights.iter().enumerate() {
                let src = &gray[(top + i) * W..(top + i + 1) * W];
                for (o, v) in out.iter_mut().zip(src) {
                    *o += *v as f32 * weight;
                }
            }
        }
        // (by column, to compute all the rows at once)
        let columns: [[f32; DCT_SIDE]; W] =
            std::array::from_fn(|x| std::array::from_fn(|y| rows[y * W + x]));
        let mut small = [[0f32; DCT_SIDE]; DCT_SIDE];
        for (column, (left, weights)) in small.iter_mut().zip(&self.columns) {
            for (weight, src) in weights.iter().zip(&columns[*left..]) {
                add(column, src, *weight);
            }
            for value in column {
                // (rounded: `round` is slow in WebAssembly)
                *value = (value.clamp(0.0, 255.0) + 0.5).floor();
            }
        }
        // 2D DCT of the kept frequencies, rows then columns (the scale does not matter, only
        // the comparisons between values)
        let mut half = [[0f32; DCT_SIDE]; KEEP];
        for (out, cos) in half.iter_mut().zip(&self.cos) {
            for (column, cos) in small.iter().zip(cos) {
                add(out, column, *cos);
            }
        }
        let half: [[f32; KEEP]; DCT_SIDE] =
            std::array::from_fn(|y| std::array::from_fn(|x| half[x][y]));
        let mut dct = [[0f32; KEEP]; KEEP];
        for (out, cos) in dct.iter_mut().zip(&self.cos) {
            for (row, cos) in half.iter().zip(cos) {
                add(out, row, *cos);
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
        let mut bytes = [0u8; WORDS * 8];
        for (dst, word) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(bits) {
            *dst = word.to_le_bytes();
        }
        ImgHash::new(&bytes, Some(color)).expect("short enough")
    }
}

/// Adds some values, each times a `weight`.
#[inline(always)]
fn add<const N: usize>(to: &mut [f32; N], values: &[f32; N], weight: f32) {
    for (to, value) in to.iter_mut().zip(values) {
        *to += value * weight;
    }
}

/// `image::imageops::fast_blur` of a gray image, with the same results: 3 box blurs, each a
/// horizontal then a vertical pass. (The sums of whole numbers are exact in floats, and the
/// averages are never close to a half: `+ 0.5` rounds like `round`.)
fn fast_blur(pixels: &mut [u8], w: usize, h: usize, sigma: f32) {
    if w == 0 || h == 0 {
        return;
    }
    const MAX_W: usize = WORK_W as usize;
    const MAX_BUF: usize = WORK_W as usize * WORK_H as usize;
    let radii = boxes_for_gauss(sigma);
    let max_line = radii
        .iter()
        .map(|&r| w + r * 2 + 1)
        .max()
        .unwrap_or(0)
        .max(w * h);
    if w <= MAX_W && max_line <= MAX_BUF {
        let mut line = [0u8; MAX_BUF];
        let mut sums = [0u32; MAX_W];
        fast_blur_with(pixels, w, h, radii, &mut line[..max_line], &mut sums[..w]);
    } else {
        let mut line = vec![0u8; max_line];
        let mut sums = vec![0u32; w];
        fast_blur_with(pixels, w, h, radii, &mut line, &mut sums);
    }
}

fn fast_blur_with(
    pixels: &mut [u8],
    w: usize,
    h: usize,
    radii: [usize; 3],
    line: &mut [u8],
    sums: &mut [u32],
) {
    for radius in radii {
        let weight = 1f32 / (radius * 2 + 1) as f32;
        let average = |sum: u32| (sum as f32 * weight + 0.5) as u8;
        // along the rows, with the edge pixels repeated
        let row_len = w + radius * 2 + 1;
        let buf = &mut line[..row_len];
        for row in pixels.chunks_exact_mut(w) {
            buf[..radius].fill(row[0]);
            buf[radius..radius + w].copy_from_slice(row);
            buf[radius + w..row_len].fill(row[w - 1]);
            let mut sum: u32 = buf[..radius * 2 + 1].iter().map(|v| *v as u32).sum();
            for (x, out) in row.iter_mut().enumerate() {
                *out = average(sum);
                sum += buf[x + radius * 2 + 1] as u32;
                sum -= buf[x] as u32;
            }
        }
        // along the columns: the sums of all the columns at once, a row at a time
        let at = |y: usize| y.min(h - 1) * w;
        for (x, sum) in sums.iter_mut().enumerate() {
            *sum = pixels[x] as u32 * (radius as u32 + 1)
                + (1..=radius).map(|y| pixels[at(y) + x] as u32).sum::<u32>();
        }
        let snap = &mut line[..w * h];
        snap.copy_from_slice(pixels);
        for y in 0..h {
            let (next, previous) = (at(y + radius + 1), at(y.saturating_sub(radius)));
            let out = &mut pixels[y * w..(y + 1) * w];
            let next_row = &snap[next..next + w];
            let prev_row = &snap[previous..previous + w];
            for (((out, sum), &n), &p) in out
                .iter_mut()
                .zip(sums.iter_mut())
                .zip(next_row)
                .zip(prev_row)
            {
                *out = average(*sum);
                *sum += n as u32;
                *sum -= p as u32;
            }
        }
    }
}

/// The radii of the 3 box blurs that make a gaussian blur, as in the image crate.
fn boxes_for_gauss(sigma: f32) -> [usize; 3] {
    const N: usize = 3;
    let w_ideal = f32::sqrt((12.0 * sigma.powi(2) / (N as f32)) + 1.0);
    let mut w_l = w_ideal.floor();
    if w_l % 2.0 == 0.0 {
        w_l -= 1.0;
    }
    let w_u = w_l + 2.0;
    let m_ideal = 0.25 * (N as f32) * (w_l + 3.0) - 3.0 * sigma.powi(2) * (w_l + 1.0).recip();
    let m = f32::round(m_ideal) as usize;
    std::array::from_fn(|i| {
        let w = if i < m { w_l as usize } else { w_u as usize };
        let r = w.saturating_sub(1) / 2;
        if r % 2 == 0 { r + 1 } else { r }
    })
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

    #[test]
    fn top_k_matches_sort() {
        let items: Vec<(u32, usize)> = (0..200).map(|i| (((i * 73 + 19) % 47) as u32, i)).collect();
        let mut expected = items.clone();
        expected.sort_unstable();
        expected.truncate(15);
        let (got, len) = top_k::<15>(items.into_iter());
        assert_eq!(&got[..len], expected.as_slice());

        let (small, small_len) = top_k::<15>([(5, 1), (2, 0), (5, 0)].into_iter());
        assert_eq!(&small[..small_len], &[(2, 0), (5, 0), (5, 1)]);
    }
}
