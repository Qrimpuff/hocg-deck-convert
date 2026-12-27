//! Counts the copies of a card fanned out from under it with a small neural network (made by
//! `detector/counter.py`), from what is next to each of its sides.

use crate::crop::{ALONG, Colors, NEXT_TO, NEXT_TO_INSIDE, PER_WIDTH, Side};
use crate::net::{Net, Values};
use crate::quad::Quad;

/// The parts of the card along its side whose colors are given (in card widths).
const BANDS: [(f32, f32); 3] = [(0.02, 0.06), (0.06, 0.12), (0.12, 0.25)];
const COLORS: usize = 3 + 3 * BANDS.len();
/// The columns of the picture for each one of the output.
const STEP: usize = 2;
/// The colors are not more even than this (from 0 to 255).
const EVEN: f32 = 0.03 * 255.0;
/// To compare a place with one of the card: the numbers for what it looks like, how much a copy can
/// be moved along the side (in rows of these), the columns at its side that tell how much it is, and
/// how many rows are taken together.
const LOOKS: usize = 16;
const MOVED: usize = 6;
const AT_SIDE: usize = 10;
const TOGETHER: usize = 4;
/// The places compared: the columns of the card, the ones next to it, and the rows.
const OF_CARD: usize = ALONG / STEP;
const COLUMNS: usize = NEXT_TO.0 / STEP;
const ROWS: usize = NEXT_TO.1 / STEP;

pub(crate) struct Counter {
    look: Net,
    seen: Net,
    copies: Net,
}

impl Counter {
    pub(crate) fn parse(weights: &[u8]) -> Option<Self> {
        let [look, seen, copies] =
            Net::parse_counter(weights, COLORS, LOOKS, ROWS / TOGETHER, OF_CARD)?;
        Some(Self { look, seen, copies })
    }

    /// How likely the side of a copy is at each place away from the side of a card, with how far it
    /// is (in card widths).
    pub(crate) fn sides(
        &self,
        colors: &Colors,
        quad: &Quad,
        side: Side,
        further: f32,
    ) -> Vec<(f32, f32)> {
        let mut next_to = colors.next_to(quad, side, further);
        let mut own = colors.along(quad, side);
        even(&mut next_to, &mut own);
        (self.run(&next_to, &own).iter().enumerate())
            .map(|(i, v)| {
                let column = (i as f32 + 0.5) * STEP as f32;
                (
                    column / PER_WIDTH - NEXT_TO_INSIDE + further,
                    1.0 / (1.0 + (-v).exp()),
                )
            })
            .collect()
    }

    fn run(&self, next_to: &[[f32; 3]], own: &[[f32; 3]]) -> Vec<f32> {
        let alike = alike(&self.looks(next_to), &self.looks(own));
        let seen = self.seen.run(with_bands(next_to, own));
        // (all that there is in a column together, row by row)
        let mut data = Vec::with_capacity(seen.data.len() + alike.len());
        for x in 0..seen.width {
            for y in 0..seen.height {
                data.extend_from_slice(seen.at(x, y));
                data.extend_from_slice(&alike[(y * COLUMNS + x) * OF_CARD..][..OF_CARD]);
            }
        }
        let columns = Values {
            width: seen.width,
            height: 1,
            channels: data.len() / seen.width,
            data,
        };
        self.copies.run(columns).data
    }

    /// What each place looks like, to compare it.
    fn looks(&self, colors: &[[f32; 3]]) -> Vec<[f32; LOOKS]> {
        let out = self.look.run(Values {
            width: colors.len() / NEXT_TO.1,
            height: NEXT_TO.1,
            channels: 3,
            data: colors.as_flattened().to_vec(),
        });
        (out.data.as_chunks::<LOOKS>().0.iter())
            .map(|look| {
                let size = (1.0 + look.iter().map(|v| v * v).sum::<f32>()).sqrt();
                look.map(|v| v / size)
            })
            .collect()
    }
}

/// How much what is next to the card is like it, if the side of a copy was at each column: by rows
/// together, then for each column of the card, with the copy moved along the side as it fits best.
fn alike(next_to: &[[f32; LOOKS]], own: &[[f32; LOOKS]]) -> Vec<f32> {
    let mut alike = vec![0.0f32; ROWS / TOGETHER * COLUMNS * OF_CARD];
    // the sums, a number of the looks at a time
    let add = |sums: &mut [f32; LOOKS], x: usize, moved: usize, y: usize, column: usize| {
        // (the last column of the card is at its side)
        let across = (x + column + 1).checked_sub(OF_CARD);
        let down = (y + moved).checked_sub(MOVED).filter(|&down| down < ROWS);
        if let (Some(across), Some(down)) = (across, down) {
            let (a, b) = (
                &next_to[down * COLUMNS + across],
                &own[y * OF_CARD + column],
            );
            for i in 0..LOOKS {
                sums[i] += a[i] * b[i];
            }
        }
    };
    for x in 0..COLUMNS {
        let fits = |moved: &usize| {
            let mut sums = [0.0; LOOKS];
            for y in 0..ROWS {
                for column in OF_CARD - AT_SIDE..OF_CARD {
                    add(&mut sums, x, *moved, y, column);
                }
            }
            sums.iter().sum::<f32>()
        };
        let best = (0..=2 * MOVED).map(|moved| (moved, fits(&moved)));
        let best = best.max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
        let moved = best.map_or(MOVED, |(moved, _)| moved);
        for group in 0..ROWS / TOGETHER {
            for column in 0..OF_CARD {
                let mut sums = [0.0; LOOKS];
                for y in group * TOGETHER..(group + 1) * TOGETHER {
                    add(&mut sums, x, moved, y, column);
                }
                alike[(group * COLUMNS + x) * OF_CARD + column] =
                    sums.iter().sum::<f32>() / TOGETHER as f32;
            }
        }
    }
    alike
}

/// The same light for all the pictures: the one of what is next to the card, that is also used for
/// the part of the card.
fn even(next_to: &mut [[f32; 3]], own: &mut [[f32; 3]]) {
    let light = |color: &[f32; 3]| color.iter().sum::<f32>() / 3.0;
    let count = next_to.len() as f32;
    let middle = next_to.iter().map(light).sum::<f32>() / count;
    let spread = (next_to.iter())
        .map(|color| (light(color) - middle).powi(2))
        .sum::<f32>();
    let spread = (spread / count).sqrt().max(EVEN);
    for color in next_to.iter_mut().chain(own) {
        *color = color.map(|v| ((v - middle) / spread / 2.0).clamp(-2.0, 2.0));
    }
}

/// The colors next to the card, with the ones of the card along its side.
fn with_bands(next_to: &[[f32; 3]], own: &[[f32; 3]]) -> Values {
    let mut data = Vec::with_capacity(next_to.len() * COLORS);
    let rows = next_to.as_chunks::<{ NEXT_TO.0 }>().0.iter();
    for (row, own) in rows.zip(own.as_chunks::<ALONG>().0) {
        let mut bands = [0.0; 3 * BANDS.len()];
        for (band, (low, high)) in bands.as_chunks_mut::<3>().0.iter_mut().zip(BANDS) {
            let at = |inside: f32| ((NEXT_TO_INSIDE - inside) * PER_WIDTH).round() as usize;
            let own = &own[at(high)..at(low)];
            for (c, v) in band.iter_mut().enumerate() {
                *v = own.iter().map(|color| color[c]).sum::<f32>() / own.len() as f32;
            }
        }
        for color in row {
            data.extend(color);
            data.extend(bands);
        }
    }
    Values {
        width: NEXT_TO.0,
        height: NEXT_TO.1,
        channels: COLORS,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With the files of `detector/`: the weights, and what is given with what PyTorch makes of it.
    #[test]
    #[ignore = "needs a trained network"]
    fn same_as_pytorch() {
        let read = |name: &str| std::fs::read(std::env::var(name).unwrap()).unwrap();
        let counter = Counter::parse(&read("COUNTER")).unwrap();
        let numbers: Vec<f32> = (read("EXPECTED").as_chunks::<4>().0.iter())
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        let row = NEXT_TO.0 + ALONG;
        let (data, expected) = numbers.split_at(row * NEXT_TO.1 * 3);
        let (mut next_to, mut own) = (vec![], vec![]);
        for row in data.as_chunks::<3>().0.chunks_exact(row) {
            next_to.extend_from_slice(&row[..NEXT_TO.0]);
            own.extend_from_slice(&row[NEXT_TO.0..]);
        }
        let start = std::time::Instant::now();
        let out = counter.run(&next_to, &own);
        println!("{:?}", start.elapsed());
        assert_eq!(out.len(), expected.len());
        for (a, b) in out.iter().zip(expected) {
            assert!((a - b).abs() < 0.05, "{a} {b}");
        }
    }
}
