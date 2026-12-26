//! Cuts the cards out of a photo, laid flat and upright, for the network that tells which ones they
//! are (see `detector/reader.py`).

use crate::locate::Map;
use crate::quad::Quad;
use crate::rect::CARD_RATIO;
use image::RgbImage;

/// The size of a card cut out of a photo, and of the squares that tell what is seen of it.
pub(crate) const WIDTH: usize = 128;
pub(crate) const HEIGHT: usize = 176;
pub(crate) const SQUARE: usize = 4;
pub(crate) const SQUARES: (usize, usize) = (WIDTH / SQUARE, HEIGHT / SQUARE);
/// The ones that are of the card (one on each side is around it).
pub(crate) const INSIDE: usize = (SQUARES.0 - 2) * (SQUARES.1 - 2);
/// What the reader sees around it, in card widths.
pub(crate) const MARGIN: f32 = 0.03;
/// The colors are not more even than this (from -1 to 1).
const EVEN: f32 = 0.06;

/// A side of a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Left,
    Top,
    Right,
    Bottom,
}

impl Side {
    /// Where a place next to a side is on the card (from 0 to 1): how far along the side, and how
    /// far from it, in card widths.
    pub(crate) fn next_to(self, along: f32, away: f32) -> (f32, f32) {
        match self {
            Side::Left => (-away, along),
            Side::Top => (along, -away * CARD_RATIO),
            Side::Right => (1.0 + away, along),
            Side::Bottom => (along, 1.0 + away * CARD_RATIO),
        }
    }
}

/// What is next to a side of a card (see `detector/counter.py`): the columns away from it and the
/// rows along it, the columns by card width, how far inside of the card it starts (in card widths),
/// and what is seen past the ends of the side (in side lengths).
pub(crate) const NEXT_TO: (usize, usize) = (256, 64);
pub(crate) const PER_WIDTH: f32 = 160.0;
pub(crate) const NEXT_TO_INSIDE: f32 = 0.25;
const ENDS: f32 = 0.04;
/// The columns of the inside of the card.
pub(crate) const ALONG: usize = 40;

/// The squares of a card that are seen, row by row.
pub(crate) type Mask = [bool; SQUARES.0 * SQUARES.1];

/// The colors of a photo, and of smaller copies of it (each half of the one before).
pub(crate) struct Colors(Vec<RgbImage>);

/// Where a place of the cut (from 0 to 1) is on the card (from 0 to 1), with this much around it.
fn on_card(u: f32, v: f32, margin: f32) -> (f32, f32) {
    let tall = 2.0 * margin * CARD_RATIO;
    (
        u * (1.0 + 2.0 * margin) - margin,
        v * (1.0 + tall) - tall / 2.0,
    )
}

fn half(photo: &RgbImage) -> RgbImage {
    let (w, h) = (photo.width() / 2, photo.height() / 2);
    let row = photo.width() as usize * 3;
    let from = photo.as_raw();
    let mut to = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h as usize {
        let (above, below) = (&from[2 * y * row..], &from[(2 * y + 1) * row..]);
        for x in 0..w as usize {
            for c in 0..3 {
                let i = 6 * x + c;
                let sum = [above[i], above[i + 3], below[i], below[i + 3]].map(u16::from);
                to.push(((sum.iter().sum::<u16>() + 2) / 4) as u8);
            }
        }
    }
    RgbImage::from_raw(w, h, to).unwrap_or_default()
}

impl Colors {
    pub(crate) fn new(photo: &RgbImage) -> Self {
        let mut levels = vec![photo.clone()];
        while let Some(last) = levels.last()
            && last.width().min(last.height()) > 128
        {
            levels.push(half(last));
        }
        Self(levels)
    }

    pub(crate) fn photo(&self) -> &RgbImage {
        &self.0[0]
    }

    /// The copy of the photo with about a pixel for each step of this many pixels, and its scale.
    fn level(&self, step: f32) -> (&RgbImage, f32) {
        let level = ((step.max(1.0).log2() + 0.5) as usize).min(self.0.len() - 1);
        (&self.0[level], 1.0 / (1 << level) as f32)
    }

    /// The colors of a card, with this much around it (in card widths).
    pub(crate) fn cut(&self, quad: &Quad, margin: f32) -> Vec<u8> {
        let places = quad.places();
        let (from, scale) = self.level(quad.rect().w * (1.0 + 2.0 * margin) / WIDTH as f32);
        let mut out = Vec::with_capacity(WIDTH * HEIGHT * 3);
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let at = |i: usize, size: usize| (i as f32 + 0.5) / size as f32;
                let (u, v) = on_card(at(x, WIDTH), at(y, HEIGHT), margin);
                let (x, y) = places.at(u, v);
                out.extend(color(from, x * scale, y * scale).map(|v| (v + 0.5) as u8));
            }
        }
        out
    }

    /// The colors next to a side of a card, from a bit inside of it to more than a card away, or
    /// from this much further (in card widths): row by row along the side, from 0 to 255.
    pub(crate) fn next_to(&self, quad: &Quad, side: Side, further: f32) -> Vec<[f32; 3]> {
        self.beside(quad, side, further, NEXT_TO.0)
    }

    /// The colors of the inside of a card along a side.
    pub(crate) fn along(&self, quad: &Quad, side: Side) -> Vec<[f32; 3]> {
        self.beside(quad, side, 0.0, ALONG)
    }

    fn beside(&self, quad: &Quad, side: Side, further: f32, columns: usize) -> Vec<[f32; 3]> {
        let places = quad.places();
        let (from, scale) = self.level(quad.rect().w / PER_WIDTH);
        let mut out = Vec::with_capacity(columns * NEXT_TO.1);
        for y in 0..NEXT_TO.1 {
            let along = (y as f32 + 0.5) / NEXT_TO.1 as f32 * (1.0 + 2.0 * ENDS) - ENDS;
            for x in 0..columns {
                let away = (x as f32 + 0.5) / PER_WIDTH - NEXT_TO_INSIDE + further;
                let (u, v) = side.next_to(along, away);
                let (x, y) = places.at(u, v);
                out.push(color(from, x * scale, y * scale));
            }
        }
        out
    }
}

/// The color of a place, between the pixels.
#[inline]
fn color(from: &RgbImage, x: f32, y: f32) -> [f32; 3] {
    let (w, h) = (from.width() as usize, from.height() as usize);
    let x = (x - 0.5).clamp(0.0, w as f32 - 1.001);
    let y = (y - 0.5).clamp(0.0, h as f32 - 1.001);
    let (x0, y0) = (x as usize, y as usize);
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let pixels = from.as_raw();
    let (above, below) = (
        &pixels[(y0 * w + x0) * 3..],
        &pixels[((y0 + 1) * w + x0) * 3..],
    );
    std::array::from_fn(|c| {
        let [a, b, c, d] = [above[c], above[c + 3], below[c], below[c + 3]].map(f32::from);
        let (above, below) = (a + (b - a) * fx, c + (d - c) * fx);
        above + (below - above) * fy
    })
}

/// The colors of a card and what is seen of it, as the networks look at them, either way up: with the
/// same light for all of them, only from what is seen of the card.
pub(crate) fn evened(colors: &[u8], mask: &Mask, upside_down: bool) -> Vec<f32> {
    let is_seen = |i: usize| mask[i / WIDTH / SQUARE * SQUARES.0 + i % WIDTH / SQUARE];
    let colors = colors.as_chunks::<3>().0;
    let (mut count, mut sum, mut squares) = (0u32, 0u64, 0u64);
    for (i, color) in colors.iter().enumerate() {
        if is_seen(i) {
            let light = color.iter().map(|&c| u32::from(c)).sum::<u32>();
            count += 1;
            sum += u64::from(light);
            squares += u64::from(light * light);
        }
    }
    let count = f64::from(count.max(1));
    let middle = sum as f64 / count;
    let spread = (squares as f64 / count - middle * middle).max(0.0).sqrt();
    // (the light is the sum of three colors from 0 to 255)
    let [middle, spread] = [middle / 3.0, spread / 3.0 / 127.5].map(|v| v as f32);
    let scale = 1.0 / 127.5 / spread.max(EVEN) / 2.0;
    let mut out = Vec::with_capacity(colors.len() * 4);
    for i in 0..colors.len() {
        let i = if upside_down { colors.len() - 1 - i } else { i };
        out.extend(colors[i].map(|c| ((f32::from(c) - middle) * scale).clamp(-2.0, 2.0)));
        out.push(if is_seen(i) { 1.0 } else { -1.0 });
    }
    out
}

/// What is seen of a card, with this much around it (in card widths).
pub(crate) fn mask(map: &Map, card: usize, quad: &Quad, margin: f32) -> Mask {
    let places = quad.places();
    let number = card as u16 + 1;
    let (w, h) = SQUARES;
    std::array::from_fn(|i| {
        let at = |i: usize, size: usize| (i as f32 + 0.5) / size as f32;
        let (u, v) = on_card(at(i % w, w), at(i / w, h), margin);
        let (x, y) = places.at(u, v);
        (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v) && map.at(x, y) == number
    })
}
