//! Shrinks pictures the same way everywhere: browsers don't all do it alike, and a card that is
//! hard to read can be read after one and not after another.

use image::RgbImage;

/// Pictures are reduced to this size (the longest side): the cards are still big enough to be
/// recognized, and reading them stays fast.
const LONGEST: u32 = 1600;
/// How much taller than wide a picture is at most to be reduced to [`LONGEST`]. The taller ones (all
/// of a page on a phone) would have very small cards: they keep their width, as long as they don't
/// have more pixels than the other pictures.
const TALL: f32 = 2.5;
const MOST_PIXELS: f32 = 1600.0 * 1200.0;
/// The details of a picture have at most this many pixels.
const MOST_DETAILS: f32 = 4_800_000.0;

/// The longest side a picture of this size is reduced to, to be read.
pub fn longest_to_read(width: u32, height: u32) -> u32 {
    let ratio = height as f32 / width.max(1) as f32;
    if ratio <= TALL {
        return LONGEST;
    }
    let same_width = LONGEST as f32 / TALL * ratio;
    same_width.min((MOST_PIXELS * ratio).sqrt()) as u32
}

/// The longest side a picture of this size is reduced to, for its details (`None` when they are
/// not much better than the picture that is read).
pub fn longest_of_details(width: u32, height: u32) -> Option<u32> {
    let longest = width.max(height);
    let pixels = width as f32 * height as f32;
    let details = longest as f32 * (MOST_DETAILS / pixels.max(1.0)).sqrt().min(1.0);
    (details > longest.min(longest_to_read(width, height)) as f32 * 1.1).then_some(details as u32)
}

/// The pixels of the picture that make one of the smaller one, along a side: the first one, and
/// how much each counts.
struct Part {
    first: usize,
    weights: Vec<f32>,
}

impl Part {
    /// The ones of a side: each counts less the farther it is, up to the centers of the next parts
    /// (like the `Triangle` filter of the `image` crate).
    fn of_side(from: usize, to: usize) -> Vec<Self> {
        let ratio = from as f32 / to as f32;
        let reach = ratio.max(1.0);
        (0..to)
            .map(|i| {
                let center = (i as f32 + 0.5) * ratio;
                let first = (center - reach).floor().max(0.0) as usize;
                let last = ((center + reach).ceil() as usize).min(from);
                let count = |k: usize| (1.0 - ((k as f32 - (center - 0.5)) / reach).abs()).max(0.0);
                let weights: Vec<f32> = (first..last).map(count).collect();
                let sum: f32 = weights.iter().sum();
                Self {
                    first,
                    weights: weights.iter().map(|w| w / sum).collect(),
                }
            })
            .collect()
    }
}

/// Shrinks a picture given some rows at a time, so a large one is never all in memory.
pub struct Shrink {
    width: usize,
    columns: Vec<Part>,
    rows: Vec<Part>,
    /// the next row of the picture
    next: usize,
    /// the rows of the smaller picture being made, after the ones that are done
    making: Vec<Vec<f32>>,
    done: usize,
    out: Vec<u8>,
}

impl Shrink {
    /// For a picture of this size, to at most `most` pixels on its longest side (a smaller picture
    /// stays as it is).
    pub fn new(width: u32, height: u32, most: u32) -> Self {
        let longest = u64::from(width.max(height).max(1));
        let shrunk = |side: u32| match longest > u64::from(most) {
            true => (u64::from(side) * u64::from(most) / longest).max(1) as usize,
            false => side as usize,
        };
        let (w, h) = if width == 0 || height == 0 {
            (0, 0)
        } else {
            (shrunk(width), shrunk(height))
        };
        Self {
            width: width as usize,
            columns: Part::of_side(width as usize, w),
            rows: Part::of_side(height as usize, h),
            next: 0,
            making: vec![],
            done: 0,
            out: Vec::with_capacity(w * h * 3),
        }
    }

    /// Adds the next rows of the picture (RGBA pixels, row by row).
    pub fn add(&mut self, rgba: &[u8]) {
        for row in rgba.chunks_exact((self.width * 4).max(1)) {
            for (i, part) in self.rows[self.done..].iter().enumerate() {
                let Some(k) = self.next.checked_sub(part.first) else {
                    break;
                };
                if i == self.making.len() {
                    self.making.push(vec![0.0; row.len()]);
                }
                if let Some(&weight) = part.weights.get(k) {
                    for (sum, &v) in self.making[i].iter_mut().zip(row) {
                        *sum += f32::from(v) * weight;
                    }
                }
            }
            self.next += 1;
            while (self.rows.get(self.done))
                .is_some_and(|part| part.first + part.weights.len() <= self.next)
            {
                let row = self.making.remove(0);
                self.finish_row(&row);
                self.done += 1;
            }
        }
    }

    fn finish_row(&mut self, row: &[f32]) {
        let (pixels, _) = row.as_chunks::<4>();
        for part in &self.columns {
            let mut sum = [0.0f32; 4];
            for (pixel, weight) in pixels[part.first..].iter().zip(&part.weights) {
                for (sum, v) in sum.iter_mut().zip(pixel) {
                    *sum += v * weight;
                }
            }
            let [r, g, b, _] = sum.map(|v| (v + 0.5) as u8);
            self.out.extend([r, g, b]);
        }
    }

    /// The smaller picture, if all the rows were added.
    pub fn finish(self) -> Option<RgbImage> {
        let (w, h) = (self.columns.len() as u32, self.rows.len() as u32);
        (self.done == self.rows.len()).then(|| RgbImage::from_raw(w, h, self.out))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integral::tests::pattern;
    use image::DynamicImage;
    use image::imageops::{FilterType, resize};

    fn shrink(picture: &RgbImage, most: u32, rows_at_a_time: usize) -> RgbImage {
        let (w, h) = picture.dimensions();
        let rgba = DynamicImage::from(picture.clone()).into_rgba8().into_raw();
        let mut shrink = Shrink::new(w, h, most);
        for rows in rgba.chunks(w as usize * 4 * rows_at_a_time) {
            shrink.add(rows);
        }
        shrink.finish().unwrap()
    }

    #[test]
    fn shrinks_like_the_triangle_filter() {
        for (w, h, to) in [(500, 375, (160, 120)), (300, 801, (59, 160))] {
            let picture = pattern(w, h);
            let expected = resize(&picture, to.0, to.1, FilterType::Triangle);
            let shrunk = shrink(&picture, 160, 64);
            assert_eq!(shrunk.dimensions(), to);
            let most = (shrunk.iter().zip(expected.iter())).map(|(a, b)| a.abs_diff(*b));
            assert!(most.max() <= Some(1));
            // (the same whatever the rows given at a time)
            assert_eq!(shrunk, shrink(&picture, 160, 1));
            assert_eq!(shrunk, shrink(&picture, 160, 1000));
        }
    }

    #[test]
    fn tall_pictures_keep_their_width() {
        // photos, wide ones, and a screen of a phone
        for (w, h) in [(4000, 3000), (3713, 1433), (1080, 2400), (300, 200)] {
            assert_eq!(longest_to_read(w, h), 1600);
        }
        // all of a page on a phone: its cards are as wide as on the tallest of the others
        let longest = longest_to_read(1000, 4000);
        assert!((longest as f32 / 4.0 - 640.0).abs() < 1.0, "{longest}");
        // (with at most as many pixels as the others)
        let longest = longest_to_read(1000, 20_000) as f32;
        assert!(longest * longest / 20.0 <= 1600.0 * 1200.0);
    }

    #[test]
    fn details_of_large_pictures() {
        // small ones are read as they are
        assert_eq!(longest_of_details(1200, 900), None);
        assert_eq!(longest_of_details(1700, 900), None);
        assert_eq!(longest_of_details(1440, 2560), Some(2560));
        let longest = longest_of_details(8000, 6000).unwrap() as f32;
        assert!(longest * longest * 0.75 <= MOST_DETAILS && longest > 2500.0);
        assert_eq!(longest_of_details(0, 0), None);
    }

    #[test]
    fn small_pictures_stay_as_they_are() {
        let picture = pattern(160, 90);
        assert_eq!(shrink(&picture, 160, 7), picture);
        assert_eq!(shrink(&pattern(1, 1000), 100, 7).dimensions(), (1, 100));
    }

    #[test]
    fn a_picture_without_all_its_rows_is_not_one() {
        let mut shrink = Shrink::new(20, 20, 10);
        shrink.add(&[0; 20 * 4 * 19]);
        assert!(shrink.finish().is_none());
        assert!(Shrink::new(0, 5, 10).finish().is_some_and(|p| p.is_empty()));
    }
}
