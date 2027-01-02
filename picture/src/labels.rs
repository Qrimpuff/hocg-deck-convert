//! Reads the number of copies that deck builders write next to each card ("3", "x3").
//!
//! The digits are light glyphs on a dark background (a box, a badge, an outline). They are
//! recognized by comparing them with the digits of many fonts, rendered on a small grid
//! (`digits.bin`, made from fonts under the OFL and CC0 licenses).
//!
//! All the labels of a deck builder look the same, at the same place next to each card (see
//! [`Style`]): this place tells them apart from what is written on the cards, and shows the cards
//! without a label. When the labels of a picture have nothing in common, the ones closest to each
//! card are read.

use crate::rect::Rect;
use image::RgbImage;
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
struct Glyph {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    /// the glyph mask, row by row
    mask: Vec<bool>,
}

impl Glyph {
    fn area(&self) -> Rect {
        Rect::upright(self.x as f32, self.y as f32, self.w as f32, self.h as f32)
    }

    /// How many pixels of a column it has.
    fn ink(&self, x: usize) -> usize {
        (0..self.h).filter(|&y| self.mask[y * self.w + x]).count()
    }
}

/// How white a pixel is: a white glyph stands out on any color, even a bright one (e.g. cyan).
fn white([r, g, b]: [u8; 3]) -> u8 {
    r.min(g).min(b)
}

fn luma(p: [u8; 3]) -> u8 {
    ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000) as u8
}

/// Light glyphs on a dark background in an area of the picture, or dark glyphs inside a bright
/// white badge (`dark`: e.g. dark-theme deck builders with white pills).
fn glyphs(img: &RgbImage, area: Rect, card_h: f32, dark: bool) -> Vec<Glyph> {
    // white labels, or dimmed ones (e.g. a popup or dark-mode screenshot)
    let thresholds: &[u8] = if dark { &[100] } else { &[160, 100, 70] };
    let patch = Patch::new(img, area);
    (thresholds.iter())
        .map(|&threshold| Ink {
            threshold,
            dark,
            contrast: OUTLINED,
            widest: DIGIT,
            smallest: SMALL,
        })
        .map(|ink| glyphs_at(&patch, card_h, ink, &[]))
        .find(|glyphs| !glyphs.is_empty())
        .unwrap_or_default()
}

/// How dark the border of a light glyph is at most, compared with it: an outline or a dark badge,
const OUTLINED: f32 = 0.55;
/// or with the ones of the other cards to tell, for a dimmed or blurred label.
const DIMMED: f32 = 0.72;

/// How the glyphs are told apart from what is around them.
#[derive(Debug, Clone, Copy)]
struct Ink {
    threshold: u8,
    /// dark glyphs inside a bright badge
    dark: bool,
    /// how dark the border of a light glyph is at most, compared with it
    contrast: f32,
    /// how wide a glyph is at most, compared with its height
    widest: f32,
    /// the height of a light glyph at least, compared with its card
    smallest: f32,
}

/// The smallest light digit,
const SMALL: f32 = 0.04;
/// or with the ones of the other cards to tell.
const SMALLER: f32 = 0.025;
/// The widest digit,
const DIGIT: f32 = 1.5;
/// or a whole number in a bold font, with characters that touch (e.g. "x20").
const TOUCHING: f32 = 2.8;

/// The lightness of an area of the picture.
struct Patch {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    lum: Vec<u8>,
}

impl Patch {
    /// (empty out of the picture)
    fn new(img: &RgbImage, area: Rect) -> Self {
        Self::with(img, area, luma)
    }

    /// With another lightness of the pixels.
    fn with(img: &RgbImage, area: Rect, light: impl Fn([u8; 3]) -> u8) -> Self {
        let (x, y) = (area.x.max(0.0) as usize, area.y.max(0.0) as usize);
        let x1 = ((area.x + area.w).max(0.0) as usize).min(img.width() as usize);
        let y1 = ((area.y + area.h).max(0.0) as usize).min(img.height() as usize);
        let (w, h) = (x1.saturating_sub(x), y1.saturating_sub(y));
        let pixels = (0..h).flat_map(|dy| (0..w).map(move |dx| (x + dx, y + dy)));
        let lum = pixels
            .map(|(x, y)| light(img.get_pixel(x as u32, y as u32).0))
            .collect();
        Self { x, y, w, h, lum }
    }

    /// The mean of each 3 x 3 pixels.
    fn blurred(&self) -> Vec<f32> {
        let at = |x: usize, y: usize| self.lum[y * self.w + x] as f32;
        let mean = |x: usize, y: usize| {
            let rows = (y - 1..=y + 1).map(|y| at(x - 1, y) + at(x, y) + at(x + 1, y));
            rows.sum::<f32>() / 9.0
        };
        (1..self.h.saturating_sub(1))
            .flat_map(|y| (1..self.w.saturating_sub(1)).map(move |x| (x, y)))
            .map(|(x, y)| mean(x, y))
            .collect()
    }

    /// The pixels in other rectangles.
    fn walled(&self, walls: &[Rect]) -> Vec<bool> {
        let mut out = vec![false; self.lum.len()];
        for wall in walls {
            for y in 0..self.h {
                for x in 0..self.w {
                    let (px, py) = ((self.x + x) as f32 + 0.5, (self.y + y) as f32 + 0.5);
                    out[y * self.w + x] |= wall.contains(px, py);
                }
            }
        }
        out
    }
}

/// The glyphs in an area, cut where they touch a `wall` (pixels of something else, e.g. a digit
/// can touch the white border of the next card), if there are some.
fn glyphs_at(patch: &Patch, card_h: f32, ink: Ink, wall: &[bool]) -> Vec<Glyph> {
    let (threshold, dark_on_light, contrast_ratio) = (ink.threshold, ink.dark, ink.contrast);
    let (widest, smallest) = (ink.widest, ink.smallest);
    let (x0, y0, w, h) = (patch.x, patch.y, patch.w, patch.h);
    if w <= 2 || h <= 2 {
        return vec![];
    }
    let lum = &patch.lum;
    let walled = |i: usize| wall.get(i).copied().unwrap_or(false);
    let ink = |i: usize| {
        if walled(i) {
            false
        } else if dark_on_light {
            lum[i] <= threshold
        } else {
            lum[i] >= threshold
        }
    };
    let mut seen = vec![false; w * h];
    let mut out = vec![];
    for start in 0..w * h {
        if seen[start] || !ink(start) {
            continue;
        }
        // flood fill the glyph component
        let mut stack = vec![start];
        seen[start] = true;
        let mut pixels = vec![];
        while let Some(i) = stack.pop() {
            pixels.push(i);
            let (x, y) = (i % w, i / w);
            // (diagonals too: the strokes of small digits can touch by a corner)
            let neighbors = (y.saturating_sub(1)..(y + 2).min(h))
                .flat_map(|ny| (x.saturating_sub(1)..(x + 2).min(w)).map(move |nx| ny * w + nx));
            for j in neighbors {
                if !seen[j] && ink(j) {
                    seen[j] = true;
                    stack.push(j);
                }
            }
        }
        let (mut bx0, mut by0, mut bx1, mut by1) = (w, h, 0, 0);
        for &i in &pixels {
            let (x, y) = (i % w, i / w);
            bx0 = bx0.min(x);
            by0 = by0.min(y);
            bx1 = bx1.max(x + 1);
            by1 = by1.max(y + 1);
        }
        let (gw, gh) = (bx1 - bx0, by1 - by0);
        // too big for a digit next to a card
        if (gh as f32) > card_h * 0.2 || gh < 2 {
            continue;
        }
        // touching the border of the area: not a whole glyph
        if bx0 == 0 || by0 == 0 || bx1 == w || by1 == h {
            continue;
        }
        // its border must contrast with the glyph (dark box/outline, or bright white badge)
        let mean = pixels.iter().map(|&i| lum[i] as f32).sum::<f32>() / pixels.len() as f32;
        let (mut border, mut contrast) = (0, 0);
        for &i in &pixels {
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            let at = |x: i64, y: i64| {
                (x >= 0 && y >= 0 && x < w as i64 && y < h as i64)
                    .then(|| y as usize * w + x as usize)
            };
            for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                let Some(j) = at(x + dx, y + dy) else {
                    continue;
                };
                if ink(j) || walled(j) {
                    continue;
                }
                // look a bit further: anti-aliasing makes the first pixel mid gray
                let further = at(x + dx * 2, y + dy * 2);
                // (between two strokes or digits a pixel apart, there is nothing else)
                if dark_on_light && further.is_some_and(&ink) {
                    continue;
                }
                let l = match further {
                    Some(k) if dark_on_light => lum[j].max(lum[k]),
                    Some(k) => lum[j].min(lum[k]),
                    None => lum[j],
                };
                border += 1;
                let ok = if dark_on_light {
                    l >= 165
                } else {
                    (l as f32) < mean * contrast_ratio
                };
                if ok {
                    contrast += 1;
                }
            }
        }
        if dark_on_light {
            // Small dark glyphs inside white pills ("4", "x", "8") have 1-2px anti-aliased
            // interior holes that aren't pure white, so allow 60% border contrast and verify
            // that the outer perimeter around the glyph sits on a bright white badge.
            if border == 0 || (contrast as f32) < border as f32 * 0.6 {
                continue;
            }
            let (mut ring, mut bright) = (0, 0);
            let mut check = |x: i64, y: i64, dx: i64, dy: i64| {
                if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
                    return;
                }
                let j = y as usize * w + x as usize;
                let (x2, y2) = (x + dx, y + dy);
                let l = if x2 >= 0 && y2 >= 0 && x2 < w as i64 && y2 < h as i64 {
                    let further = y2 as usize * w + x2 as usize;
                    if ink(further) && !ink(j) {
                        return;
                    }
                    lum[j].max(lum[further])
                } else {
                    lum[j]
                };
                ring += 1;
                if l >= 175 {
                    bright += 1;
                }
            };
            for x in bx0 as i64..bx1 as i64 {
                check(x, by0 as i64 - 1, 0, -1);
                check(x, by1 as i64, 0, 1);
            }
            for y in by0 as i64..by1 as i64 {
                check(bx0 as i64 - 1, y, -1, 0);
                check(bx1 as i64, y, 1, 0);
            }
            if ring == 0 || (bright as f32) < ring as f32 * 0.8 {
                continue;
            }
        } else if border == 0 || (contrast as f32) < border as f32 * 0.8 {
            continue;
        }
        let mut mask = vec![false; gw * gh];
        for &i in &pixels {
            mask[(i / w - by0) * gw + (i % w - bx0)] = true;
        }
        out.push(Glyph {
            x: x0 + bx0,
            y: y0 + by0,
            w: gw,
            h: gh,
            mask,
        });
    }
    // the size of a digit next to a card (dark-on-light pills can use smaller badge text, e.g. 7px
    // digits and 5px "x" on a 250px card)
    let (min_ratio, min_px) = if dark_on_light {
        (0.018, 5)
    } else {
        (smallest, 6)
    };
    out.retain(|g| {
        (g.h as f32) >= card_h * min_ratio
            && (g.h as f32) <= card_h * 0.2
            && g.w as f32 <= g.h as f32 * widest
            && g.h >= min_px
    });
    out
}

/// Glyphs next to each other, of the same height: a number.
fn words(mut glyphs: Vec<Glyph>) -> Vec<Vec<Glyph>> {
    glyphs.sort_by_key(|g| g.x);
    let mut words: Vec<Vec<Glyph>> = vec![];
    for g in glyphs {
        let joined = words.iter_mut().find(|word| {
            let last = &word[word.len() - 1];
            let top = last.y.max(g.y);
            let bottom = (last.y + last.h).min(g.y + g.h);
            let overlap = bottom.saturating_sub(top) as f32 / last.h.max(g.h) as f32;
            let gap = g.x as i64 - (last.x + last.w) as i64;
            overlap > 0.5 && gap >= -1 && (gap as f32) < last.h.max(g.h) as f32 * 0.5
        });
        match joined {
            Some(word) => word.push(g),
            None => words.push(vec![g]),
        }
    }
    words
}

/// Where the number of copies can be, around a card.
fn label_areas(r: &Rect) -> [Rect; 4] {
    [
        // under the card, in the middle
        Rect::upright(r.x + r.w * 0.25, r.y + r.h * 0.92, r.w * 0.5, r.h * 0.2),
        // in the bottom right corner (a bit lower, for a card found a bit short)
        Rect::upright(r.x + r.w * 0.55, r.y + r.h * 0.75, r.w * 0.5, r.h * 0.4),
        // over the top right corner
        Rect::upright(r.x + r.w * 0.55, r.y - r.h * 0.18, r.w * 0.85, r.h * 0.38),
        // inside the top right corner (wide "×20" pills on cheer cards, below any deck header)
        Rect::upright(r.x + r.w * 0.40, r.y, r.w * 0.62, r.h * 0.28),
    ]
}

/// Around the top and the bottom of a card, where its label can be.
fn label_sides(r: &Rect) -> [Rect; 2] {
    [(-0.28, 0.32), (0.7, 1.2)].map(|(top, bottom)| {
        let (y, h) = (r.y + r.h * top, r.h * (bottom - top));
        Rect::upright(r.x - r.w * 0.2, y, r.w * 1.6, h)
    })
}

/// The lightness the light glyphs are told apart at, and the dark ones: the text of a label can be
/// dimmed, or touch something a bit darker than it.
const LIGHT_INK: [u8; 7] = [210, 185, 160, 130, 100, 85, 70];
const DARK_INK: [u8; 2] = [100, 60];
/// Some of them, enough to find where the labels are.
const SOME_LIGHT_INK: [u8; 3] = [185, 130, 85];
const SOME_DARK_INK: [u8; 1] = [100];

/// A number read near a card.
#[derive(Debug, Clone)]
struct Number {
    card: usize,
    n: u32,
    digits: usize,
    /// how close it is to the digits of a font, less if it is only the end of a number
    sure: f32,
    /// it is written after an "x"
    after_x: bool,
    /// the box of its digits
    area: Rect,
    /// the box of the last one, if it is seen whole
    last: Option<Rect>,
}

/// The corner of the cards the labels of a picture are next to.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Corner {
    TopRight,
    BottomRight,
    TopLeft,
    BottomLeft,
}

const CORNERS: [Corner; 4] = [
    Corner::TopRight,
    Corner::BottomRight,
    Corner::TopLeft,
    Corner::BottomLeft,
];

impl Corner {
    fn of(self, card: &Rect) -> (f32, f32) {
        match self {
            Corner::TopRight => (card.x + card.w, card.y),
            Corner::BottomRight => (card.x + card.w, card.y + card.h),
            Corner::TopLeft => (card.x, card.y),
            Corner::BottomLeft => (card.x, card.y + card.h),
        }
    }
}

/// How the labels of a picture are written: they all have the same size, at the same place next
/// to each card.
#[derive(Debug, Clone)]
struct Style {
    corner: Corner,
    /// the center of the digits, from the corner
    x: f32,
    y: f32,
    /// the height of the digits
    h: f32,
    dark: bool,
}

impl Style {
    /// Where the digits of the label of a card are.
    fn place(&self, card: &Rect) -> Rect {
        let (x, y) = self.corner.of(card);
        let (cx, cy) = (x + self.x, y + self.y);
        let w = self.h * 0.6;
        Rect::upright(cx - w / 2.0, cy - self.h / 2.0, w, self.h)
    }

    /// Whether the labels are on the left side of the cards (whatever corner they are placed from).
    fn is_left(&self, card: &Rect) -> bool {
        self.place(card).at(0.0, 0.0).0 < card.at(0.0, 0.0).0
    }

    /// The lightnesses to read it at.
    fn ink(&self) -> (&'static [u8], bool) {
        if self.dark {
            (&DARK_INK, true)
        } else {
            (&LIGHT_INK, false)
        }
    }

    /// Whether a number is written like the label of a card.
    fn fits(&self, card: &Rect, number: &Number) -> bool {
        let place = self.place(card);
        let off = |a: f32, aw: f32, b: f32, bw: f32| (a + aw / 2.0 - b - bw / 2.0).abs();
        // (the cards are found within a few pixels, and the numbers of two digits are wider, on a
        // side or both)
        let jitter = card.h.min(200.0) * 0.02;
        let wider = if number.digits == 2 { 0.7 } else { 0.0 };
        let area = &number.area;
        off(area.x, area.w, place.x, place.w) <= self.h * (0.7 + wider) + jitter
            && off(area.y, area.h, place.y, place.h) <= self.h * 0.35 + jitter
            && (area.h / self.h - 1.0).abs() <= 0.15 + 1.0 / self.h
    }

    /// The style, at the middle of where the labels are read.
    fn centered(&self, cards: &[Rect], read: &[Option<(u32, Rect)>]) -> Style {
        self.centered_from(self.corner, cards, read)
    }

    /// The same style, from the corner of the cards the labels read are the closest to.
    fn at_nearest_corner(&self, cards: &[Rect], read: &[Option<(u32, Rect)>]) -> Style {
        let far = |style: &Style| style.x.abs() + style.y.abs();
        CORNERS
            .map(|corner| self.centered_from(corner, cards, read))
            .into_iter()
            .min_by(|a, b| far(a).total_cmp(&far(b)))
            .unwrap_or_else(|| self.clone())
    }

    /// The style from a corner of the cards, at the middle of where the labels are read.
    fn centered_from(&self, corner: Corner, cards: &[Rect], read: &[Option<(u32, Rect)>]) -> Style {
        let offsets: Vec<(f32, f32)> = (cards.iter().zip(read))
            .filter_map(|(card, read)| {
                let ((x, y), (cx, cy)) = (corner.of(card), read.as_ref()?.1.at(0.0, 0.0));
                Some((cx - x, cy - y))
            })
            .collect();
        Style {
            corner,
            x: middle(offsets.iter().map(|o| o.0)).unwrap_or(self.x),
            y: middle(offsets.iter().map(|o| o.1)).unwrap_or(self.y),
            ..self.clone()
        }
    }

    /// The cards, with the ones without a label moved to have it in line with the labels of the
    /// cards of their row and column.
    fn align(&self, cards: &[Rect], read: &[Option<(u32, Rect)>]) -> Vec<Rect> {
        let labels: Vec<(&Rect, (f32, f32))> = (cards.iter().zip(read))
            .filter_map(|(card, read)| read.map(|(_, digits)| (card, digits.at(0.0, 0.0))))
            .collect();
        let align = |card: &Rect| {
            let near = |a: f32, b: f32, size: f32| (a - b).abs() < size * 0.12;
            let (cx, cy) = card.at(0.0, 0.0);
            let (mut xs, mut ys) = (vec![], vec![]);
            for (c, (x, y)) in &labels {
                if !same_size(c, card) {
                    continue;
                }
                if near(c.at(0.0, 0.0).0, cx, card.w) {
                    xs.push(*x);
                }
                if near(c.at(0.0, 0.0).1, cy, card.h) {
                    ys.push(*y);
                }
            }
            let (px, py) = self.place(card).at(0.0, 0.0);
            Rect {
                x: card.x + middle(xs.into_iter()).map_or(0.0, |x| x - px),
                y: card.y + middle(ys.into_iter()).map_or(0.0, |y| y - py),
                ..*card
            }
        };
        (cards.iter().zip(read))
            .map(|(card, read)| if read.is_some() { *card } else { align(card) })
            .collect()
    }

    /// The labels of the cards.
    fn read_all(
        &self,
        (reader, img): (&Reader, &RgbImage),
        cards: &[Rect],
        numbers: &[Number],
    ) -> Vec<Option<(u32, Rect)>> {
        let mut of_cards: Vec<Vec<&Number>> = vec![vec![]; cards.len()];
        for number in numbers.iter().filter(|n| self.fits(&cards[n.card], n)) {
            of_cards[number.card].push(number);
        }
        let shades = |number: &Number, other: &Number| reader.shades(img, number, other, self.dark);
        (of_cards.iter())
            .map(|numbers| label(numbers, shades))
            .collect()
    }
}

/// The value in the middle of the others.
fn middle(values: impl Iterator<Item = f32>) -> Option<f32> {
    let mut values: Vec<f32> = values.collect();
    values.sort_by(f32::total_cmp);
    values.get(values.len() / 2).copied()
}

/// Another digit read at some lightnesses, at least this much compared with the one read at the most,
/// can be the right one: small strokes touch (a "6" looks like an "8").
const RIVAL: f32 = 0.2;
/// The shades of a digit tell it from another one when they are this much closer to it.
const SHADES: f32 = 0.01;
/// They tell nothing about the digits of an unknown font: farther than this from both.
const UNKNOWN: f32 = 0.21;
/// Otherwise, it can't be read if the other digit is read about as much.
const AS_MUCH: f32 = 0.6;

/// The label written by the numbers read at the place of the label of a card: the one read for
/// sure at the most lightnesses. Two digits read about as much are told apart by their `shades`: how
/// far the last one of a number is from being it, and from being the one of another number.
fn label(
    numbers: &[&Number],
    shades: impl Fn(&Number, &Number) -> Option<(f32, f32)>,
) -> Option<(u32, Rect)> {
    // (how sure it is in all, and where it is the most)
    let mut votes: Vec<(f32, &Number)> = vec![];
    for &number in numbers {
        match votes.iter_mut().find(|(_, best)| best.n == number.n) {
            Some((sure, best)) => {
                *sure += number.sure;
                if number.sure > best.sure {
                    *best = number;
                }
            }
            None => votes.push((number.sure, number)),
        }
    }
    votes.sort_by(|a, b| b.0.total_cmp(&a.0));
    let &(sure, best) = votes.first()?;
    // a digit of a number can be lost at some lightnesses (e.g. it touches something), but nothing
    // else looks like one more digit
    let whole = votes.iter().find(|(s, n)| {
        n.digits > best.digits && n.area.overlap(&best.area) > 0.5 && *s > sure * 0.3
    });
    let mut number = whole.map_or(best, |(_, whole)| *whole);
    if sure <= 0.15 {
        return None;
    }
    let sure = votes.iter().find(|(_, n)| n.n == number.n)?.0;
    let rivals = (votes.iter()).filter(|(s, n)| n.n != number.n && *s >= sure * RIVAL);
    let close = (rivals.filter_map(|&(s, rival)| Some((s, rival, shades(number, rival)?))))
        .filter(|(_, _, (far, rival_far))| far.min(*rival_far) <= UNKNOWN);
    if let Some((s, rival, (far, rival_far))) = { close }.next() {
        if rival_far + SHADES <= far {
            number = rival;
        } else if far + SHADES > rival_far && s >= sure * AS_MUCH {
            return None;
        }
    }
    Some((number.n, number.area))
}

/// The numbers in an area near a `card`, read at each of the `thresholds`.
fn numbers_in(
    reader: &Reader,
    img: &RgbImage,
    area: Rect,
    (card, card_h): (usize, f32),
    (thresholds, dark): (&[u8], bool),
    smallest: f32,
    walls: &[Rect],
) -> Vec<Number> {
    let patch = if dark {
        Patch::new(img, area)
    } else {
        Patch::with(img, area, white)
    };
    let walls: Vec<Rect> = (walls.iter().copied())
        .filter(|w| w.overlap(&area) > 0.0)
        .collect();
    let wall = patch.walled(&walls);
    let mut out = vec![];
    for &threshold in thresholds {
        let ink = Ink {
            threshold,
            dark,
            contrast: DIMMED,
            widest: TOUCHING,
            smallest,
        };
        let mut glyphs = glyphs_at(&patch, card_h, ink, &[]);
        if !dark && !walls.is_empty() {
            // (only the ones that could not be told apart from a card)
            let cut = glyphs_at(&patch, card_h, ink, &wall);
            let new = |g: &Glyph| !glyphs.iter().any(|o| o.area().overlap(&g.area()) > 0.0);
            let cut: Vec<Glyph> = cut.into_iter().filter(new).collect();
            glyphs.extend(cut);
        }
        for word in words(glyphs) {
            let read = out.len();
            numbers_of(reader, &word, card, &mut out);
            if dark || walls.is_empty() {
                continue;
            }
            // (what is seen of the second digit can be the last character of the word)
            let mut firsts = out[read..].to_vec();
            if word.len() > 2 {
                numbers_of(reader, &word[..word.len() - 1], card, &mut firsts);
            }
            let whole = (firsts.iter()).filter_map(|n| half_hidden(reader, &patch, &walls, n));
            out.extend(whole);
        }
    }
    out
}

/// How much of a digit is seen at least, to read it when a card is over the rest,
const SEEN: f32 = 0.45;
/// and how far from the one of a font it is at most.
const HALF_HIDDEN: f32 = 0.19;

/// The number of two digits that starts with the digit of a `number`, when the second one is partly
/// under one of the `walls` (the next card of the row).
fn half_hidden(reader: &Reader, patch: &Patch, walls: &[Rect], number: &Number) -> Option<Number> {
    let first = number.area;
    if number.digits != 1 || !number.after_x {
        return None;
    }
    // (the cards are found within a pixel or two)
    let covered = |x: usize, y: usize| {
        let (x, y) = ((patch.x + x) as f32 + 0.5, (patch.y + y) as f32 + 0.5);
        (walls.iter()).any(|w| x > w.x - 2.0 && x < w.x + w.w && y > w.y - 2.0 && y < w.y + w.h)
    };
    let (top, h) = (first.y as usize - patch.y, first.h as usize);
    let right = (first.x + first.w) as usize - patch.x;
    let light = |x: usize, y: usize| {
        let light = f32::from(patch.lum[y * patch.w + x]);
        ((light - 40.0) / 190.0).clamp(0.0, 1.0)
    };
    let widest = h * 3 / 4;
    // where it can start (the border of the card can be seen before it)
    let ink = |x: usize| {
        (top..top + h)
            .filter(|&y| !covered(x, y) && light(x, y) > 0.5)
            .count()
    };
    let starts = (right + 1..right + h / 2 + 1)
        .filter(|&x| x + widest <= patch.w && top + h <= patch.h && ink(x) > ink(x - 1));
    let mut best: Option<(f32, u32, usize)> = None;
    for left in starts {
        let pixels: Vec<(usize, usize, f32)> = (0..h)
            .flat_map(|y| (0..widest).map(move |x| (x, y)))
            .filter(|&(x, y)| !covered(left + x, top + y))
            .map(|(x, y)| (x, y, light(left + x, top + y)))
            .collect();
        let seen = pixels.len() as f32 / (h * widest) as f32;
        // (its top is seen: it is not only the border of the next card)
        let has_top = pixels.iter().any(|&(_, y, light)| y < 2 && light > 0.5);
        if !has_top || !(SEEN..1.0).contains(&seen) {
            continue;
        }
        for t in &reader.templates {
            let Some(digit) = t.ch.to_digit(10) else {
                continue;
            };
            let off = |&(x, y, light): &(usize, usize, f32)| {
                let cx = ((x as f32 + 0.5) / (t.aspect * h as f32) * TW as f32) as usize;
                let cy = ((y as f32 + 0.5) / h as f32 * TH as f32) as usize;
                let cell = if cx < TW { t.cells[cy * TW + cx] } else { 0 };
                (light - f32::from(cell) / 255.0).abs()
            };
            let dist = pixels.iter().map(off).sum::<f32>() / pixels.len() as f32;
            if best.is_none_or(|(d, ..)| dist < d) {
                best = Some((dist, digit, left));
            }
        }
    }
    let (dist, digit, left) = best?;
    let n = number.n * 10 + digit;
    (dist < HALF_HIDDEN && n <= 50).then(|| Number {
        n,
        digits: 2,
        sure: number.sure.min((0.45 - dist) * 1.5),
        area: Rect {
            w: (patch.x + left + widest) as f32 - first.x,
            ..first
        },
        last: None,
        ..number.clone()
    })
}

/// The numbers at the end of a word.
fn numbers_of(reader: &Reader, word: &[Glyph], card: usize, out: &mut Vec<Number>) {
    let mut chars: Vec<(Char, Rect)> = vec![];
    for g in word {
        let read = reader.chars(g);
        let w = g.w as f32 / read.len() as f32;
        for (i, c) in read.into_iter().enumerate() {
            let x = g.x as f32 + w * i as f32;
            chars.push((c, Rect::upright(x, g.y as f32, w, g.h as f32)));
        }
    }
    let last = chars[chars.len() - 1].1;
    // (the digits have the same size, on the same line)
    let near = |a: f32, b: f32| (a - b).abs() <= (last.h * 0.12).max(1.0);
    let digits = chars
        .iter()
        .rev()
        .take_while(|(c, r)| c.ch.is_ascii_digit() && near(r.h, last.h) && near(r.y, last.y));
    let run = digits.count();
    for digits in 1..=run.min(2) {
        let (before, number) = chars.split_at(chars.len() - digits);
        let read: Vec<Char> = number.iter().map(|(c, _)| *c).collect();
        let Some((n, dist)) = self::number(&read).filter(|_| digits == 1 || read[0].ch != '0')
        else {
            continue;
        };
        let mut sure = 0.45 - dist;
        let after_x = before.last().is_some_and(|(c, _)| c.ch == 'x');
        if after_x {
            sure *= 1.5;
        } else if digits < run {
            sure *= 0.5;
        }
        let left = number[0].1;
        out.push(Number {
            card,
            n,
            digits,
            sure,
            after_x,
            area: Rect::upright(left.x, left.y, last.x + last.w - left.x, last.h),
            last: Some(last),
        });
    }
}

/// The style of the numbers of the most cards (counting the cards with the same `id` as one:
/// something written on a card is written on all its copies), and how sure they are in all.
fn style(cards: &[Rect], ids: &[usize], numbers: &[Number], dark: bool) -> Option<(f32, Style)> {
    let mut best: Option<(f32, Style)> = None;
    for seed in numbers.iter().filter(|n| n.digits == 1 && n.sure > 0.15) {
        let (cx, cy) = seed.area.at(0.0, 0.0);
        for corner in CORNERS {
            let (x, y) = corner.of(&cards[seed.card]);
            let style = Style {
                corner,
                x: cx - x,
                y: cy - y,
                h: seed.area.h,
                dark,
            };
            let mut sure: BTreeMap<usize, f32> = BTreeMap::new();
            for n in numbers.iter().filter(|n| style.fits(&cards[n.card], n)) {
                let best = sure.entry(ids[n.card]).or_default();
                *best = best.max(n.sure);
            }
            let score = sure.values().sum();
            if sure.len() >= SAME_STYLE && best.as_ref().is_none_or(|(s, _)| score > *s) {
                best = Some((score, style));
            }
        }
    }
    best
}

/// How much less sure a number on another card is the label of a card.
const ON_ANOTHER: f32 = 0.7;

/// Whether two cards have about the same size.
fn same_size(a: &Rect, b: &Rect) -> bool {
    (a.w / b.w - 1.0).abs() < 0.12 && (a.h / b.h - 1.0).abs() < 0.12
}

/// With numbers written the same way on at least this many cards, they are their labels.
const SAME_STYLE: usize = 3;

/// The labels of a picture, when they are all written the same way: next to most cards, or in a
/// badge of the same color when the cards with a single copy don't have one. The digits have at
/// least the height of the `smallest` (compared with a card): the ones written on the cards are
/// small too, so the smaller ones must be in the same badge next to most cards.
fn styled(
    reader: &Reader,
    img: &RgbImage,
    cards: &[Rect],
    ids: &[usize],
    cheers: &[bool],
    smallest: f32,
) -> Option<(Vec<Label>, bool)> {
    let line = middle(cards.iter().map(|c| c.h))?;
    let find = |dark| {
        let thresholds = if dark {
            &SOME_DARK_INK[..]
        } else {
            &SOME_LIGHT_INK
        };
        let mut numbers = vec![];
        for (i, r) in cards.iter().enumerate() {
            for area in label_sides(r) {
                let ink = (thresholds, dark);
                let found = numbers_in(reader, img, area, (i, line), ink, smallest, &[]);
                numbers.extend(found);
            }
        }
        numbers.retain(|n| n.n > 0);
        // (a label over a corner is also next to the card on this side)
        for number in &mut numbers {
            let (x, y) = number.area.at(0.0, 0.0);
            let is_on = |card: &Rect| card.contains(x, y);
            if !is_on(&cards[number.card]) && cards.iter().any(is_on) {
                number.sure *= ON_ANOTHER;
            }
        }
        style(cards, ids, &numbers, dark)
    };
    let (_, style) = [false, true]
        .into_iter()
        .filter_map(find)
        .max_by(|a, b| a.0.total_cmp(&b.0))?;
    // then look closer there
    let closer = |style: &Style, cards: &[Rect], i: usize| {
        let place = style.place(&cards[i]);
        let (x, y) = (place.x - style.h * 3.0, place.y - style.h);
        let area = Rect::upright(x, y, place.w + style.h * 6.0, style.h * 3.0);
        let mut walls = cards.to_vec();
        walls.remove(i);
        let mut numbers = numbers_in(reader, img, area, (i, line), style.ink(), smallest, &walls);
        numbers.retain(|n| n.n > 0);
        numbers
    };
    let mut numbers: Vec<Number> = (0..cards.len())
        .flat_map(|i| closer(&style, cards, i))
        .collect();
    let (_, style) = self::style(cards, ids, &numbers, style.dark)?;
    let style = style.centered(cards, &style.read_all((reader, img), cards, &numbers));
    let mut read = style.read_all((reader, img), cards, &numbers);
    // the labels of a grid are aligned: a card found a bit off has its label in line with them
    let aligned = &style.align(cards, &read)[..];
    for (i, read) in read.iter_mut().enumerate().filter(|(_, r)| r.is_none()) {
        let found = closer(&style, aligned, i);
        *read = style.read_all((reader, img), aligned, &found)[i];
        numbers.extend(found);
    }
    // the cards of another size have their label at the same place only from the corner it is next to
    let nearest = style.at_nearest_corner(cards, &read);
    if nearest.corner != style.corner {
        for (i, read) in read.iter_mut().enumerate().filter(|(_, r)| r.is_none()) {
            let found = closer(&nearest, cards, i);
            *read = nearest.read_all((reader, img), cards, &found)[i];
            numbers.extend(found);
        }
    }
    let written: Vec<(u32, Rect)> = read.iter().flatten().copied().collect();
    let badge = badge(img, &written);
    if written.len() * 2 < cards.len() && (badge.is_none() || written.len() * 4 < cards.len()) {
        return None;
    }
    if written.len() * 2 < cards.len() {
        // (the cards without a label have a single copy, and most of the others at most 4)
        let usual = written.iter().filter(|(n, _)| (2..=4).contains(n)).count();
        if smallest < SMALL || usual * 2 < written.len() {
            return None;
        }
    }
    if smallest < SMALL && badge.is_none() {
        return None;
    }
    let mut labels: Vec<Option<u32>> = read.iter().map(|r| r.map(|(n, _)| n)).collect();
    counters(reader, img, cards, &mut labels);
    if let Some(badge) = badge {
        let in_badge = |digits: &Rect| has_badge(img, digits, badge);
        let ones = written
            .iter()
            .any(|(n, digits)| *n == 1 && in_badge(digits));
        // the fans of the cards without a label, with the cards found in them (another card is not
        // in the fan of this one)
        // (a copy of a cheer can look like one of another color, when it is partly seen)
        let is_same = |i: usize, j: usize| {
            ids[i] == ids[j] || cheers[i] && cheers[j] || !same_size(&cards[i], &cards[j])
        };
        let fans: Vec<Option<(u32, Vec<usize>)>> = (0..cards.len())
            .map(|i| {
                let fan = || fan(reader, img, cards, i, &style, badge);
                let (n, end) = read[i].is_none().then(fan)??;
                let copies = in_fan(cards, i, end);
                (copies.iter().all(|&j| is_same(i, j))).then_some((n, copies))
            })
            .collect();
        for i in 0..cards.len() {
            // (a number without a badge is something else when some cards have no label, but nothing
            // else looks like a number after an "x")
            let after_x = |(n, digits): (u32, Rect)| {
                let is_it = |k: &Number| (k.card, k.n) == (i, n) && k.area.overlap(&digits) > 0.5;
                numbers.iter().any(|k| k.after_x && is_it(k))
            };
            if !ones && read[i].is_some_and(|r| !in_badge(&r.1) && !after_x(r)) {
                labels[i] = None;
            }
            // (no label at its place: not in a badge, or nothing written in it)
            let place = style.place(&aligned[i]);
            let is_blank = nothing_written(img, &place, badge);
            let is_seen = place.x < img.width() as f32 && place.y < img.height() as f32;
            if labels[i].is_some() || !is_seen || !is_blank && has_wide_badge(img, &place, badge) {
                continue;
            }
            // (a number in a narrow badge that can't be read is not a single copy)
            let is_single = !ones && (is_blank || !has_badge(img, &place, badge));
            labels[i] = fanned(reader, img, cards, i, &style, badge).or(is_single.then_some(1));
        }
        let mut labels: Vec<Label> = labels.into_iter().map(Label::Of).collect();
        // (from the left, so the first card of a fan has the others)
        let mut order: Vec<usize> = (0..cards.len()).collect();
        order.sort_by(|&a, &b| cards[a].x.total_cmp(&cards[b].x));
        for i in order {
            if let (Some((n, copies)), Label::Of(_)) = (&fans[i], labels[i]) {
                labels[i] = Label::Of(Some(*n));
                for &j in copies {
                    labels[j] = Label::Copy;
                }
            }
        }
        let in_badges = written.len() * 2 >= cards.len() && fans.iter().any(Option::is_some);
        return Some((labels, in_badges));
    }
    Some((labels.into_iter().map(Label::Of).collect(), false))
}

/// What is written next to a card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Label {
    /// its number of copies, if it can be read
    Of(Option<u32>),
    /// it is one of the copies fanned under another card, that has their label
    Copy,
}

/// The number of copies of a card fanned under it to its right, and where the last one is: the label
/// is on it, and as many copies show their right side, evenly spaced. (Some of them can have been
/// found as other cards.)
fn fan(
    reader: &Reader,
    img: &RgbImage,
    cards: &[Rect],
    i: usize,
    style: &Style,
    badge: [u8; 3],
) -> Option<(u32, f32)> {
    let card = &cards[i];
    let place = style.place(card);
    if style.is_left(card) {
        return None;
    }
    let end = (card.x + card.w * WIDEST_FAN).min(img.width() as f32);
    let area = Rect::upright(place.x, place.y - place.h, end - place.x, place.h * 3.0);
    let ink = style.ink();
    let numbers = numbers_in(reader, img, area, (i, card.h), ink, SMALLER, &[]);
    let shift = |area: &Rect| area.at(0.0, 0.0).0 - place.at(0.0, 0.0).0;
    let mut ends: Vec<&Number> = (numbers.iter())
        .filter(|number| {
            let last = Rect {
                x: card.x + shift(&number.area),
                ..*card
            };
            last.x > card.x + style.h
                && style.fits(&last, number)
                && has_badge(img, &number.area, badge)
        })
        .collect();
    // (the closest label)
    let closest = ends.iter().map(|n| n.area.x).min_by(f32::total_cmp)?;
    ends.retain(|n| n.area.x - closest < style.h * 2.0);
    let shades = |number: &Number, other: &Number| reader.shades(img, number, other, style.dark);
    let (n, area) = label(&ends, shades).filter(|(n, _)| *n > 1)?;
    let shift = shift(&area);
    is_even_fan(img, card, n, shift).then_some((n, card.x + shift))
}

/// The cards found in the fan of a card, that has its last copy at `end`.
fn in_fan(cards: &[Rect], i: usize, end: f32) -> Vec<usize> {
    let first = &cards[i];
    let is_in = |&j: &usize| {
        let card = &cards[j];
        let in_row = (card.y - first.y).abs() < first.h * 0.1;
        // (the ones found across two copies are narrower)
        let is_copy = card.w < first.w * 1.12;
        j != i && in_row && is_copy && card.x > first.x && card.x < end + first.w * 0.1
    };
    (0..cards.len()).filter(is_in).collect()
}

/// How far to its right the copies of a card are fanned, at most (in card widths).
const WIDEST_FAN: f32 = 14.0;

/// Whether the right sides of `n` copies of a card are evenly spaced up to `shift` pixels to its
/// right (not all of them are always shown, when there are many).
fn is_even_fan(img: &RgbImage, card: &Rect, n: u32, shift: f32) -> bool {
    let shown = std::iter::once(n).chain((MANY..n).rev());
    // (where the last one is and the label is read within a few pixels)
    shown.into_iter().any(|copies| {
        [1.0, 0.98, 1.02, 0.96, 1.04, 0.94, 1.06]
            .into_iter()
            .map(|off| shift * off / (copies - 1) as f32)
            .any(|step| are_copies(img, card, copies, step, copies < n))
    })
}

/// How many copies of a fan are always shown.
const MANY: u32 = 8;

/// Whether most copies of a card (or `all` of them) are each `step` pixels to the right of the one
/// before.
fn are_copies(img: &RgbImage, card: &Rect, copies: u32, step: f32, all: bool) -> bool {
    if step < 2.0 || step > card.w * 0.9 {
        return false;
    }
    // (the middle of what is seen of a copy)
    let w = (step * 0.6).min(card.w * 0.08);
    let left = card.x + card.w - (step * 0.5).min(card.w * 0.07) - w / 2.0;
    let (y, h) = (card.y + card.h * 0.2, card.h * 0.5);
    let side = |x: f32| -> Option<Vec<[f32; 3]>> {
        let (x, w) = (x.round().max(0.0) as u32, w.round().max(1.0) as u32);
        let (y, h) = (y.max(0.0) as u32, h as u32);
        if x + w > img.width() || y + h > img.height() {
            return None;
        }
        let row = |y: u32| {
            let mut sum = [0.0f32; 3];
            for x in x..x + w {
                let p = img.get_pixel(x, y).0;
                (sum.iter_mut().zip(p)).for_each(|(s, v)| *s += f32::from(v) / w as f32);
            }
            sum
        };
        Some((y..y + h).map(row).collect())
    };
    let Some(own) = side(left) else {
        return false;
    };
    let jitter = (step * 0.2).clamp(1.0, 4.0) as i32;
    let is_copy = |k: &u32| {
        let at = left + step * *k as f32;
        (-jitter..=jitter)
            .filter_map(|dx| side(at + dx as f32))
            .any(|side| off(&own, &side) < SAME_COLORS)
    };
    // (the fan of another card can be further on the row)
    if !is_copy(&1) {
        return false;
    }
    let others = copies as usize - 1;
    let same = (1..copies).filter(is_copy).count();
    if all {
        same == others
    } else {
        same * 4 >= others * 3
    }
}

/// How far the colors of the sides of two copies of a card are, at most.
const SAME_COLORS: f32 = 16.0;

/// The mean difference between two series of colors.
fn off(a: &[[f32; 3]], b: &[[f32; 3]]) -> f32 {
    let differences = (a.iter().flatten().zip(b.iter().flatten())).map(|(a, b)| (a - b).abs());
    differences.sum::<f32>() / (a.len() * 3).max(1) as f32
}

/// How far from its digits the color of a badge is looked at, from the first distance to the second.
fn badge_margins(digits: &Rect) -> (f32, f32) {
    ((digits.h * 0.1).max(1.5), (digits.h * 0.25).max(3.0))
}

/// The pixels of an area, with where their middle is.
fn pixels(img: &RgbImage, area: Rect) -> impl Iterator<Item = ((f32, f32), [u8; 3])> + '_ {
    let (x0, y0) = (area.x.max(0.0) as u32, area.y.max(0.0) as u32);
    let x1 = ((area.x + area.w).max(0.0) as u32).min(img.width());
    let y1 = ((area.y + area.h).max(0.0) as u32).min(img.height());
    (y0..y1)
        .flat_map(move |y| (x0..x1).map(move |x| (x, y)))
        .map(|(x, y)| ((x as f32 + 0.5, y as f32 + 0.5), img.get_pixel(x, y).0))
}

/// The pixels right around the digits of a label.
fn around(img: &RgbImage, digits: &Rect) -> Vec<[u8; 3]> {
    let margin = |m: f32| {
        let (w, h) = (digits.w + m * 2.0, digits.h + m * 2.0);
        Rect::upright(digits.x - m, digits.y - m, w, h)
    };
    let (near, far) = badge_margins(digits);
    let near = margin(near);
    pixels(img, margin(far))
        .filter(|((x, y), _)| !near.contains(*x, *y))
        .map(|(_, color)| color)
        .collect()
}

/// The color of the badges labels are written in, if they all have the same one.
fn badge(img: &RgbImage, labels: &[(u32, Rect)]) -> Option<[u8; 3]> {
    let median = |colors: &[[u8; 3]]| {
        [0, 1, 2].map(|c| {
            let mut values: Vec<u8> = colors.iter().map(|p| p[c]).collect();
            values.sort_unstable();
            values.get(values.len() / 2).copied().unwrap_or(0)
        })
    };
    let colors: Vec<[u8; 3]> = labels
        .iter()
        .map(|(_, digits)| median(&around(img, digits)))
        .collect();
    let color = median(&colors);
    let same = labels.iter().filter(|(_, r)| has_badge(img, r, color));
    (same.count() * 10 >= labels.len() * 8).then_some(color)
}

/// How much of these pixels have the color of a badge.
fn share_of(badge: [u8; 3], pixels: &[[u8; 3]]) -> f32 {
    let same = |p: &&[u8; 3]| p.iter().zip(badge).all(|(a, b)| a.abs_diff(b) <= 40);
    pixels.iter().filter(same).count() as f32 / pixels.len().max(1) as f32
}

/// Whether most of what is around the digits of a label has the color of a badge.
fn has_wide_badge(img: &RgbImage, digits: &Rect, badge: [u8; 3]) -> bool {
    share_of(badge, &around(img, digits)) >= 0.6
}

/// Whether the digits of a label are in a badge of this color, that can be barely higher than them:
/// it is then on both sides of them.
fn has_badge(img: &RgbImage, digits: &Rect, badge: [u8; 3]) -> bool {
    let (near, far) = badge_margins(digits);
    let is_side = |x: f32| {
        let side = Rect::upright(x, digits.y + digits.h * 0.1, far - near, digits.h * 0.8);
        let colors: Vec<[u8; 3]> = pixels(img, side).map(|(_, color)| color).collect();
        share_of(badge, &colors) >= 0.8
    };
    has_wide_badge(img, digits, badge)
        || is_side(digits.x - far) && is_side(digits.x + digits.w + near)
}

/// Whether nothing is written at the place of a label (its badge can have the color of the
/// background).
fn nothing_written(img: &RgbImage, digits: &Rect, badge: [u8; 3]) -> bool {
    let patch = Patch::new(img, *digits);
    let plain = |l: &&u8| l.abs_diff(luma(badge)) <= 40;
    let written = patch.lum.len() - patch.lum.iter().filter(plain).count();
    !patch.lum.is_empty() && written * 10 < patch.lum.len()
}

/// The label of a card with its copies fanned under it, to its right: it is on the last copy,
/// that shows the same right side as the card.
fn fanned(
    reader: &Reader,
    img: &RgbImage,
    cards: &[Rect],
    i: usize,
    style: &Style,
    badge: [u8; 3],
) -> Option<u32> {
    let card = &cards[i];
    if style.is_left(card) {
        return None;
    }
    let place = style.place(card);
    let end = next_on_row(cards, i).unwrap_or(img.width() as f32);
    let area = Rect::upright(place.x, place.y - place.h, end - place.x, place.h * 3.0);
    let numbers = numbers_in(reader, img, area, (i, card.h), style.ink(), SMALLER, &[]);
    let mut best: Option<(f32, u32)> = None;
    for seed in &numbers {
        let shift = seed.area.at(0.0, 0.0).0 - place.at(0.0, 0.0).0;
        let last = Rect {
            x: card.x + shift,
            ..*card
        };
        if best.is_some_and(|(sure, _)| seed.sure <= sure)
            || seed.n == 0
            || shift < card.w * 0.05
            || !style.fits(&last, seed)
            || !has_badge(img, &seed.area, badge)
            || !same_side(img, card, shift, style.h)
        {
            continue;
        }
        best = Some((seed.sure, seed.n));
    }
    best.map(|(_, n)| n)
}

/// The left of the next card on the row of a card.
fn next_on_row(cards: &[Rect], i: usize) -> Option<f32> {
    let card = &cards[i];
    (cards.iter())
        .filter(|c| c.x > card.x + card.w * 0.5 && c.y < card.y + card.h && card.y < c.y + c.h)
        .map(|c| c.x)
        .min_by(f32::total_cmp)
}

/// Whether the right side of a card is also `shift` pixels to the right (about: within
/// `jitter`).
fn same_side(img: &RgbImage, card: &Rect, shift: f32, jitter: f32) -> bool {
    // (the copies fanned under it can show less than the widest one)
    [(0.9, 0.08), (0.95, 0.03)]
        .into_iter()
        .any(|(left, width)| {
            let (x, y) = (card.x + card.w * left, card.y + card.h * 0.25);
            let (w, h) = (card.w * width + 2.0, card.h * 0.4 + 2.0);
            // (a bit blurred: the copies are not on whole pixels)
            let side = |dx: f32, dy: f32| {
                let area = Rect::upright(x.round() + dx, y.round() + dy, w.round(), h.round());
                Patch::new(img, area).blurred()
            };
            let card = side(0.0, 0.0);
            let jitter = jitter.ceil() as i32;
            let best = (-jitter..=jitter)
                .flat_map(|dx| (-1..=1).map(move |dy| (shift.round() + dx as f32, dy as f32)))
                .map(|(dx, dy)| side(dx, dy))
                .filter(|side| side.len() == card.len())
                .map(|side| correlation(&card, &side))
                .fold(0.0, f32::max);
            best > SAME_SIDE
        })
}

/// How much two copies of a card vary together, at least.
const SAME_SIDE: f32 = 0.8;

/// How much two series vary together: 1 when they are the same.
fn correlation(a: &[f32], b: &[f32]) -> f32 {
    let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len().max(1) as f32;
    let (ma, mb) = (mean(a), mean(b));
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (a, b) in a.iter().zip(b) {
        let (a, b) = (a - ma, b - mb);
        ab += a * b;
        aa += a * a;
        bb += b * b;
    }
    ab / (aa * bb).sqrt().max(1e-6)
}

/// Reads the counters next to cards mostly without labels (e.g. "- 4 +" to change the number of
/// copies): they are at the same place for all the cards of the same size, and can be 0.
fn counters(reader: &Reader, img: &RgbImage, cards: &[Rect], labels: &mut [Option<u32>]) {
    let mut seen = vec![false; cards.len()];
    for first in 0..cards.len() {
        if seen[first] {
            continue;
        }
        let group: Vec<usize> = (first..cards.len())
            .filter(|&i| same_size(&cards[i], &cards[first]))
            .collect();
        group.iter().for_each(|&i| seen[i] = true);
        let labelled = group.iter().filter(|&&i| labels[i].is_some()).count();
        if group.len() < SAME_STYLE || labelled * 2 >= group.len() {
            continue;
        }
        // where they can be, on the row of each card
        let areas: Vec<(usize, Rect)> = group
            .iter()
            .map(|&i| {
                let card = &cards[i];
                let left = card.x + card.w;
                let end = next_on_row(cards, i).unwrap_or(img.width() as f32);
                let w = (end - left).min(card.w * 6.0);
                (i, Rect::upright(left, card.y, w, card.h))
            })
            .collect();
        if areas.iter().any(|(_, area)| area.w < area.h) {
            continue;
        }
        let numbers: Vec<Number> = areas
            .into_iter()
            // (they can be as big as the text next to a small card)
            .flat_map(|(i, area)| {
                numbers_in(
                    reader,
                    img,
                    area,
                    (i, area.h * 2.0),
                    (&LIGHT_INK, false),
                    SMALL,
                    &[],
                )
            })
            .collect();
        let ids: Vec<usize> = (0..cards.len()).collect();
        let Some((_, style)) = style(cards, &ids, &numbers, false) else {
            continue;
        };
        let read = style.read_all((reader, img), cards, &numbers);
        if group.iter().all(|&i| read[i].is_some()) {
            for &i in &group {
                labels[i] = read[i].map(|(n, _)| n);
            }
        }
    }
}

/// The number of copies written next to each card, if it can be read (or 0 in a list of all the
/// cards that can be added). The copies of a card have the same `id`, and the `cheers` are the ones
/// that all look alike.
///
/// They are certainly labels when most are in the same badge, at the same place next to their card,
/// and one of them is the number of copies seen under its card (also given).
pub fn labels(
    img: &RgbImage,
    cards: &[Rect],
    ids: &[usize],
    cheers: &[bool],
) -> (Vec<Label>, bool) {
    let reader = Reader::new();
    let styled = [SMALLER, SMALL]
        .into_iter()
        .find_map(|smallest| styled(&reader, img, cards, ids, cheers, smallest));
    if let Some((mut labels, in_badges)) = styled {
        // (the cheers can have another size, with their label at another place: nothing else next
        // to a card looks like a number of two digits)
        if labels.contains(&Label::Of(None)) {
            let others = amounts_with(&reader, img, cards, false);
            for (label, other) in labels.iter_mut().zip(others) {
                if *label == Label::Of(None) {
                    *label = Label::Of(other.filter(|n| *n >= 10));
                }
            }
        }
        return (labels, in_badges);
    }
    let amounts = plain(&reader, img, cards);
    (amounts.into_iter().map(Label::Of).collect(), false)
}

/// The number of copies written next to the only card of a screenshot: there is no other label to
/// compare it with, so only a number after an "x", read at a few lightnesses, is one.
pub fn label_alone(img: &RgbImage, card: &Rect) -> Option<u32> {
    let reader = Reader::new();
    let mut numbers: Vec<Number> = (label_sides(card).into_iter())
        .flat_map(|area| {
            let ink = (&LIGHT_INK[..], false);
            numbers_in(&reader, img, area, (0, card.h), ink, SMALL, &[])
        })
        .collect();
    numbers.retain(|n| n.after_x && n.n > 0);
    let shades = |number: &Number, other: &Number| reader.shades(img, number, other, false);
    let (n, area) = label(&numbers.iter().collect::<Vec<_>>(), shades)?;
    let same = |k: &&Number| k.n == n && k.area.overlap(&area) > 0.5;
    (numbers.iter().filter(same).count() >= READ_ALONE).then_some(n)
}

/// How many lightnesses it is read at, at least.
const READ_ALONE: usize = 3;

/// The numbers closest to each card.
fn plain(reader: &Reader, img: &RgbImage, cards: &[Rect]) -> Vec<Option<u32>> {
    let light = amounts_with(reader, img, cards, false);
    let found_light = light.iter().filter(|a| a.is_some()).count();
    if found_light * 2 >= cards.len() {
        return light;
    }
    // Some deck builders draw dark text inside solid white pill badges (on most cards, not just
    // sporadic dark text on white card borders of an unlabelled 50-card grid).
    let dark = amounts_with(reader, img, cards, true);
    let found_dark = dark.iter().filter(|a| a.is_some()).count();
    if found_dark >= 2
        && found_dark > found_light
        && found_dark * 2 >= cards.len().saturating_sub(1)
    {
        dark
    } else {
        light
    }
}

fn amounts_with(reader: &Reader, img: &RgbImage, cards: &[Rect], dark: bool) -> Vec<Option<u32>> {
    // the words around each card
    let mut found: Vec<(usize, Vec<Glyph>)> = cards
        .iter()
        .enumerate()
        .flat_map(|(i, card)| {
            let mut glyphs: Vec<Glyph> = label_areas(card)
                .into_iter()
                .flat_map(|area| glyphs(img, area, card.h, dark))
                .collect();
            // the same glyph can be in more than one area
            glyphs.sort_by_key(|g| (g.x, g.y));
            glyphs.dedup_by_key(|g| (g.x, g.y));
            words(glyphs).into_iter().map(move |word| (i, word))
        })
        .collect();
    // a word can be around more than one card, and be cut by an area (keep it whole)
    found.sort_by_key(|(_, word)| std::cmp::Reverse(word.len()));
    let mut words: Vec<(usize, Vec<Glyph>)> = vec![];
    for (i, word) in found {
        let seen = |g: &Glyph| {
            words
                .iter()
                .flat_map(|(_, w)| w)
                .any(|k| (k.x, k.y) == (g.x, g.y))
        };
        if !word.iter().any(seen) {
            words.push((i, word));
        }
    }
    // a word is the label of the closest card it is around (e.g. a label over the top of a card
    // is under the card above)
    let mut read: Vec<(usize, usize, Vec<Char>)> = words
        .into_iter()
        .filter_map(|(finder, word)| {
            let last = &word[word.len() - 1];
            let cx = (word[0].x + last.x + last.w) as f32 / 2.0;
            let cy = word[0].y as f32 + word[0].h as f32 / 2.0;
            // (not something written on a card, away from its label)
            let around = |card: &Rect| label_areas(card).iter().any(|a| a.contains(cx, cy));
            if cards
                .iter()
                .any(|card| card.contains(cx, cy) && !around(card))
            {
                return None;
            }
            let owner = cards
                .iter()
                .enumerate()
                .filter(|(_, card)| around(card))
                .min_by(|(_, a), (_, b)| a.distance(cx, cy).total_cmp(&b.distance(cx, cy)))
                .map_or(finder, |(i, _)| i);
            let height = word.iter().map(|g| g.h).max().unwrap_or(0);
            Some((owner, height, reader.read(&word)))
        })
        .collect();
    // all the labels of a picture look the same: if most start with an "x", they all do (an
    // "x" can be misread when it touches something, but nothing else is read as an "x")
    let multi = read.iter().filter(|(_, _, chars)| chars.len() >= 2);
    let (multi, with_x) = multi.fold((0, 0), |(multi, with_x), (_, _, chars)| {
        (multi + 1, with_x + (chars[0].ch == 'x') as usize)
    });
    let x_prefix = with_x >= 2 && with_x * 2 > multi;
    same_font(read.iter_mut().flat_map(|(_, _, chars)| chars));
    let mut out: Vec<Option<u32>> = (0..cards.len())
        .map(|i| {
            // prefer "x"-prefixed badges (when the deck builder uses "xN" labels), then the
            // biggest number, closest to fonts
            read.iter()
                .filter(|(owner, _, _)| *owner == i)
                .filter_map(|(_, height, chars)| {
                    parse(chars, x_prefix).map(|(n, d)| {
                        let has_x = x_prefix && chars.first().is_some_and(|c| c.ch == 'x');
                        (has_x, *height, n, d)
                    })
                })
                .max_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(b.3.total_cmp(&a.3)))
                .map(|(_, _, n, _)| n)
        })
        .collect();
    // Retry cards that still have no readable label with a stricter white threshold (200), in
    // case anti-aliased white text with a thin dark outline bled diagonally into a bright white
    // card border at threshold 160.
    if !dark && out.iter().any(Option::is_none) && out.iter().any(Option::is_some) {
        let ink = Ink {
            threshold: 200,
            dark,
            contrast: OUTLINED,
            widest: DIGIT,
            smallest: SMALL,
        };
        for (i, slot) in out.iter_mut().enumerate() {
            if slot.is_some() {
                continue;
            }
            let card = &cards[i];
            let mut gs: Vec<Glyph> = label_areas(card)
                .into_iter()
                .flat_map(|area| glyphs_at(&Patch::new(img, area), card.h, ink, &[]))
                .collect();
            gs.sort_by_key(|g| (g.x, g.y));
            gs.dedup_by_key(|g| (g.x, g.y));
            *slot = self::words(gs)
                .into_iter()
                .filter_map(|word| {
                    let last = &word[word.len() - 1];
                    let cx = (word[0].x + last.x + last.w) as f32 / 2.0;
                    let cy = word[0].y as f32 + word[0].h as f32 / 2.0;
                    let around = |c: &Rect| label_areas(c).iter().any(|a| a.contains(cx, cy));
                    if cards.iter().any(|c| c.contains(cx, cy) && !around(c)) {
                        return None;
                    }
                    let owner = cards
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| around(c))
                        .min_by(|(_, a), (_, b)| a.distance(cx, cy).total_cmp(&b.distance(cx, cy)))
                        .map_or(i, |(idx, _)| idx);
                    if owner != i {
                        return None;
                    }
                    let height = word.iter().map(|g| g.h).max().unwrap_or(0);
                    let chars = reader.read(&word);
                    parse(&chars, x_prefix).map(|(n, d)| {
                        let has_x = x_prefix && chars.first().is_some_and(|c| c.ch == 'x');
                        (has_x, height, n, d)
                    })
                })
                .max_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(b.3.total_cmp(&a.3)))
                .map(|(_, _, n, _)| n);
        }
    }
    out
}

/// A character is read for sure: close to a font, and much closer than to other characters.
fn is_sure(c: &Char) -> bool {
    c.dist < 0.3 && c.other - c.dist > 0.08
}

/// The labels of a picture are written in the same font: the characters far from the fonts
/// are compared with the ones read for sure, and read as one of them when they are very close
/// (only far ones: two digits of a font can be as close as two copies of a digit).
fn same_font<'a>(chars: impl Iterator<Item = &'a mut Char>) {
    let mut chars: Vec<&mut Char> = chars.collect();
    let sure: Vec<Char> = chars.iter().filter(|c| is_sure(c)).map(|c| **c).collect();
    for c in chars.iter_mut().filter(|c| c.dist >= 0.3) {
        let mut best = [f32::MAX; CHARS.len()];
        for s in &sure {
            let i = CHARS.iter().position(|ch| *ch as char == s.ch).unwrap_or(0);
            best[i] = best[i].min(distance(&c.cells, c.aspect, &s.cells, s.aspect));
        }
        let mut order: Vec<usize> = (0..CHARS.len()).collect();
        order.sort_by(|a, b| best[*a].total_cmp(&best[*b]));
        let (closest, second) = (best[order[0]], best[order[1]]);
        if closest < SAME_FONT && second - closest > 0.08 {
            c.ch = CHARS[order[0]] as char;
            c.dist = closest;
            c.other = second.min(1.0);
        }
    }
}

/// The distance of two glyphs of the same font, at most.
const SAME_FONT: f32 = 0.15;

/// The distance between the cells of two glyphs, and their aspect ratios.
fn distance(a: &[u8; TW * TH], a_aspect: f32, b: &[u8; TW * TH], b_aspect: f32) -> f32 {
    let d: u32 = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b) as u32).sum();
    d as f32 / (255.0 * (TW * TH) as f32) + (a_aspect - b_aspect).abs() * 0.3
}

const CHARS: &[u8] = b"0123456789x";
/// How wide a glyph with three characters is at least, compared with its height.
const THREE: f32 = 1.5;
/// Size of the grid glyphs are compared on.
const TW: usize = 10;
const TH: usize = 14;

/// A character of a font.
struct Template {
    ch: char,
    aspect: f32,
    cells: [u8; TW * TH],
}

/// A character read.
#[derive(Debug, Clone, Copy)]
struct Char {
    ch: char,
    /// distance to the closest font (0 to ~1)
    dist: f32,
    /// distance to the closest other character
    other: f32,
    /// the glyph, on the grid
    cells: [u8; TW * TH],
    aspect: f32,
}

/// The coverage of each cell of a grid over the glyph, 0 to 255.
fn features(mask: &[bool], w: usize, h: usize) -> [u8; TW * TH] {
    coverage(w, h, |x, y| f32::from(mask[y * w + x]))
}

/// The same with how much of each pixel is covered, 0 to 1.
fn coverage(w: usize, h: usize, covered: impl Fn(usize, usize) -> f32) -> [u8; TW * TH] {
    let mut out = [0u8; TW * TH];
    for cy in 0..TH {
        let fy0 = cy as f32 * h as f32 / TH as f32;
        let fy1 = (cy + 1) as f32 * h as f32 / TH as f32;
        for cx in 0..TW {
            let fx0 = cx as f32 * w as f32 / TW as f32;
            let fx1 = (cx + 1) as f32 * w as f32 / TW as f32;
            // the area of the glyph covered by the cell, in glyph pixels (fractional)
            let (mut sum, mut area) = (0.0, 0.0);
            for y in (fy0.floor() as usize..h).take_while(|&y| (y as f32) < fy1) {
                let oy = (fy1.min(y as f32 + 1.0) - fy0.max(y as f32)).max(0.0);
                for x in (fx0.floor() as usize..w).take_while(|&x| (x as f32) < fx1) {
                    let ox = (fx1.min(x as f32 + 1.0) - fx0.max(x as f32)).max(0.0);
                    sum += covered(x, y) * ox * oy;
                    area += ox * oy;
                }
            }
            out[cy * TW + cx] = if area > 0.0 {
                (sum / area * 255.0).round() as u8
            } else {
                0
            };
        }
    }
    out
}

struct Reader {
    templates: Vec<Template>,
}

impl Reader {
    /// The templates: a character, its aspect ratio * 100, then its cells in 4 bits, two per byte.
    fn new() -> Self {
        let bytes = include_bytes!("digits.bin");
        let templates = bytes
            .as_chunks::<{ 2 + TW * TH / 2 }>()
            .0
            .iter()
            .map(|t| {
                let mut cells = [0u8; TW * TH];
                for (i, pair) in t[2..].iter().enumerate() {
                    cells[i * 2] = (pair >> 4) * 17;
                    cells[i * 2 + 1] = (pair & 0xf) * 17;
                }
                Template {
                    ch: t[0] as char,
                    aspect: t[1] as f32 / 100.0,
                    cells,
                }
            })
            .collect();
        Self { templates }
    }

    /// The closest character.
    fn classify(&self, mask: &[bool], w: usize, h: usize) -> Char {
        let f = features(mask, w, h);
        let aspect = w as f32 / h as f32;
        let mut best = [f32::MAX; CHARS.len()];
        for t in &self.templates {
            let d = distance(&t.cells, t.aspect, &f, aspect);
            if let Some(i) = CHARS.iter().position(|c| *c as char == t.ch) {
                best[i] = best[i].min(d);
            }
        }
        let mut order: Vec<usize> = (0..CHARS.len()).collect();
        order.sort_by(|a, b| best[*a].total_cmp(&best[*b]));
        Char {
            ch: CHARS[order[0]] as char,
            dist: best[order[0]],
            other: best[order[1]],
            cells: f,
            aspect,
        }
    }

    /// The digits of each font.
    fn fonts(&self) -> Vec<[Option<&Template>; 10]> {
        let mut fonts = vec![];
        let mut font = [None; 10];
        for t in &self.templates {
            match t.ch.to_digit(10) {
                Some(digit) => font[digit as usize] = Some(t),
                // (the last character of a font)
                None => fonts.push(std::mem::take(&mut font)),
            }
        }
        fonts
    }

    /// How far the last digit of a number is from being it, and from being the one of another number
    /// read at the same place, in the closest font: by how light each part of it is, it changes less
    /// than its shape when it is small. Nothing if something else is different.
    fn shades(
        &self,
        img: &RgbImage,
        number: &Number,
        other: &Number,
        dark: bool,
    ) -> Option<(f32, f32)> {
        let areas = [number.last?, other.last?];
        if (number.digits, number.n / 10) != (other.digits, other.n / 10)
            || areas[0].overlap(&areas[1]) <= 0.5
        {
            return None;
        }
        let digits = [number.n, other.n].map(|n| (n % 10) as usize);
        let fonts: Vec<[&Template; 2]> = (self.fonts().iter())
            .filter_map(|font| Some([font[digits[0]]?, font[digits[1]]?]))
            .collect();
        let mut best = vec![[f32::MAX; 2]; fonts.len()];
        for area in areas {
            // (with a pixel around)
            let around = Rect::upright(area.x - 1.0, area.y - 1.0, area.w + 2.0, area.h + 2.0);
            let patch = match dark {
                true => Patch::with(img, around, |p| 255 - luma(p)),
                false => Patch::with(img, around, white),
            };
            let (w, h) = (area.w as usize, area.h as usize);
            if (patch.w, patch.h) != (w + 2, h + 2) || w < 3 || h < 5 {
                continue;
            }
            let inside = (1..=h).flat_map(|y| &patch.lum[y * patch.w + 1..][..w]);
            let (low, high) = inside.fold((255, 0), |(low, high), &l| (l.min(low), l.max(high)));
            let range = f32::from(high.max(low + 1) - low);
            let light = |l: u8| (f32::from(l.saturating_sub(low)) / range).min(1.0);
            // (its sides are where they are at a lightness, they can be a pixel off)
            for sides in 0..81 {
                let [left, top, right, bottom] = [1, 3, 9, 27].map(|side| sides / side % 3);
                let (x0, y0) = (left, top);
                let (w, h) = (w + right - x0, h + bottom - y0);
                let cells = coverage(w, h, |x, y| light(patch.lum[(y0 + y) * patch.w + x0 + x]));
                let aspect = w as f32 / h as f32;
                for (font, best) in fonts.iter().zip(&mut best) {
                    for (t, best) in font.iter().zip(best) {
                        *best = best.min(distance(&t.cells, t.aspect, &cells, aspect));
                    }
                }
            }
        }
        (best.into_iter().map(|[a, b]| (a, b)))
            .filter(|best| best.0 < f32::MAX)
            .min_by(|a, b| a.0.min(a.1).total_cmp(&b.0.min(b.1)))
    }

    /// The characters of a glyph: a wide glyph can be a few characters that touch (e.g. "x1").
    fn chars(&self, g: &Glyph) -> Vec<Char> {
        let whole = self.classify(&g.mask, g.w, g.h);
        let ratio = g.w as f32 / g.h as f32;
        if ratio < 0.95 || (whole.ch == 'x' && whole.dist < 0.26) {
            return vec![whole];
        }
        let mean = |chars: &[Char]| chars.iter().map(|c| c.dist).sum::<f32>() / chars.len() as f32;
        let two = self.split(g, 0, g.w);
        let mut best = vec![whole];
        if let Some(two) = two.filter(|two| mean(two) < mean(&best)) {
            best = two.to_vec();
        }
        // (the first of the three, then the two others)
        if ratio > THREE {
            let firsts = g.w / 5..g.w / 2;
            let three = (firsts.filter(|&x| self.is_thin(g, x))).filter_map(|x| {
                let others = self.split(g, x, g.w)?;
                Some([self.part(g, 0, x), others[0], others[1]])
            });
            for three in three {
                if mean(&three) < mean(&best) {
                    best = three.to_vec();
                }
            }
        }
        best
    }

    /// A part of a glyph, from a column to another, as a character.
    fn part(&self, g: &Glyph, x0: usize, x1: usize) -> Char {
        let mask: Vec<bool> = (0..g.h)
            .flat_map(|y| (x0..x1).map(move |x| g.mask[y * g.w + x]))
            .collect();
        let (mask, w, h) = crop_mask(&mask, x1 - x0, g.h);
        self.classify(&mask, w, h)
    }

    /// Two characters that touch, from a column of a glyph to another: split at the one with the
    /// least ink, around the middle.
    fn split(&self, g: &Glyph, x0: usize, x1: usize) -> Option<[Char; 2]> {
        let w = x1 - x0;
        let split = (x0 + w * 3 / 10..x0 + w * 7 / 10).min_by_key(|&x| g.ink(x))?;
        (split > x0).then(|| [self.part(g, x0, split), self.part(g, split, x1)])
    }

    /// Whether a column has less ink than most of the glyph: two characters can touch there.
    fn is_thin(&self, g: &Glyph, x: usize) -> bool {
        g.ink(x) * 2 <= g.h
    }

    /// The characters of a word.
    fn read(&self, word: &[Glyph]) -> Vec<Char> {
        word.iter().flat_map(|g| self.chars(g)).collect()
    }
}

/// The number of copies written by characters, and the distance of its farthest character.
/// `x_prefix`: the first character is an "x" (e.g. "x3"), whatever it was read as.
fn parse(chars: &[Char], x_prefix: bool) -> Option<(u32, f32)> {
    let chars = match chars {
        [_, number @ ..] if x_prefix && !number.is_empty() => number,
        _ => chars,
    };
    let chars = match chars {
        [x, number @ ..] if x.ch == 'x' => number,
        _ => chars,
    };
    number(chars).filter(|(n, _)| *n > 0)
}

/// The number written by digits, and the distance of its farthest digit.
fn number(digits: &[Char]) -> Option<(u32, f32)> {
    // a close match, or a match much closer than any other character (only for a single
    // digit: noise next to a digit can look like a "1")
    let single = digits.len() == 1;
    let sure = |c: &Char| c.dist < 0.3 || (single && c.dist < 0.4 && c.other - c.dist > 0.04);
    if digits.is_empty()
        || digits.len() > 2
        || !digits.iter().all(|c| c.ch.is_ascii_digit() && sure(c))
    {
        return None;
    }
    let worst = digits.iter().map(|c| c.dist).fold(0.0, f32::max);
    let n: u32 = digits
        .iter()
        .map(|c| c.ch)
        .collect::<String>()
        .parse()
        .ok()?;
    // no card can have more copies in a deck
    (n <= 50).then_some((n, worst))
}

/// Crops a mask to its ink.
fn crop_mask(mask: &[bool], w: usize, h: usize) -> (Vec<bool>, usize, usize) {
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for y in 0..h {
        for x in 0..w {
            if mask[y * w + x] {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    if x1 <= x0 {
        return (vec![false], 1, 1);
    }
    let out = (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| mask[y * w + x]))
        .collect();
    (out, x1 - x0, y1 - y0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The numbers of copies written next to the cards, if none is a copy of another one.
    fn amounts(img: &RgbImage, cards: &[Rect], ids: &[usize]) -> Vec<Option<u32>> {
        let of = |label| match label {
            Label::Of(n) => n,
            Label::Copy => panic!("a card is not a copy"),
        };
        let cheers = vec![false; cards.len()];
        labels(img, cards, ids, &cheers)
            .0
            .into_iter()
            .map(of)
            .collect()
    }

    fn c(ch: char, dist: f32) -> Char {
        Char {
            ch,
            dist,
            other: dist + 0.1,
            cells: [0; TW * TH],
            aspect: 0.6,
        }
    }

    #[test]
    fn numbers() {
        assert_eq!(parse(&[c('3', 0.1)], false).map(|n| n.0), Some(3));
        assert_eq!(
            parse(&[c('x', 0.1), c('3', 0.1)], false).map(|n| n.0),
            Some(3)
        );
        // an "x" misread as something else
        assert_eq!(
            parse(&[c('4', 0.2), c('2', 0.1)], true).map(|n| n.0),
            Some(2)
        );
        assert_eq!(
            parse(&[c('1', 0.1), c('2', 0.2)], false).map(|n| n.0),
            Some(12)
        );
        // too many copies, or not sure
        assert_eq!(parse(&[c('7', 0.1), c('0', 0.1)], false), None);
        assert_eq!(parse(&[c('5', 0.5)], false), None);
    }

    #[test]
    fn same_font() {
        let shape = |v: u8| [v; TW * TH];
        let read = |ch, dist, other, cells| Char {
            ch,
            dist,
            other,
            cells,
            aspect: 0.6,
        };
        let mut chars = [
            // read for sure
            read('4', 0.1, 0.4, shape(100)),
            read('2', 0.1, 0.4, shape(200)),
            // far from the fonts, as close to a "4" as another copy
            read('9', 0.35, 0.36, shape(110)),
            // close to the fonts, but not sure: left as read
            read('3', 0.2, 0.25, shape(195)),
            // far from everything
            read('7', 0.35, 0.36, shape(0)),
        ];
        super::same_font(chars.iter_mut());
        let read: String = chars.iter().map(|c| c.ch).collect();
        assert_eq!(read, "42437");
        assert!(chars[2].dist < 0.3);
    }

    #[test]
    fn templates_are_read() {
        let reader = Reader::new();
        assert!(reader.templates.len() > 300);
        // a template is read as its character
        for t in reader.templates.iter().step_by(7) {
            let mask: Vec<bool> = t.cells.iter().map(|v| *v >= 128).collect();
            let w = ((TH as f32 * t.aspect).round() as usize).max(1);
            let scaled: Vec<bool> = (0..TH)
                .flat_map(|y| (0..w).map(move |x| (x, y)))
                .map(|(x, y)| mask[y * TW + x * TW / w])
                .collect();
            assert_eq!(reader.classify(&scaled, w, TH).ch, t.ch);
        }
    }

    /// A glyph of the fonts `h` pixels high (a small "x" is 5 x 5 pixels, like UI badges).
    fn glyph(reader: &Reader, ch: char, h: u32) -> (Vec<bool>, u32, u32) {
        if ch == 'x' && h < 10 {
            let rows = ["##.##", ".###.", "..#..", ".###.", "##.##"];
            let mask = rows.iter().flat_map(|r| r.bytes().map(|b| b == b'#'));
            return (mask.collect(), 5, 5);
        }
        let t = (reader.templates.iter())
            .find(|t| t.ch == ch && (0.45..=0.85).contains(&t.aspect))
            .unwrap();
        let w = ((h as f32 * t.aspect).round() as u32).max(2);
        let mask = (0..h).flat_map(|y| {
            (0..w).map(move |x| {
                let tx = (x as usize * TW / w as usize).min(TW - 1);
                let ty = (y as usize * TH / h as usize).min(TH - 1);
                t.cells[ty * TW + tx] >= 128
            })
        });
        (mask.collect(), w, h)
    }

    /// Dark text `h` pixels high in a white pill, from (x, y): its glyphs `gap` apart, with a
    /// margin, at least `min_w` wide.
    #[allow(clippy::too_many_arguments)]
    fn draw_pill(
        img: &mut RgbImage,
        (x, y): (u32, u32),
        text: &str,
        h: u32,
        gap: u32,
        (mx, my): (u32, u32),
        min_w: u32,
    ) {
        let reader = Reader::new();
        let glyphs: Vec<_> = text.chars().map(|ch| glyph(&reader, ch, h)).collect();
        let text_w: u32 = glyphs.iter().map(|(_, w, _)| w + gap).sum();
        for py in y - my..y + h + my {
            for px in x - mx..x + text_w.max(min_w) + mx {
                img.put_pixel(px, py, image::Rgb([245, 245, 245]));
            }
        }
        let mut gx = x;
        for (mask, w, gh) in glyphs {
            // (on the baseline)
            let top = y + h - gh;
            for (i, _) in mask.iter().enumerate().filter(|(_, ink)| **ink) {
                let (dx, dy) = (i as u32 % w, i as u32 / w);
                img.put_pixel(gx + dx, top + dy, image::Rgb([15, 15, 15]));
            }
            gx += w + gap;
        }
    }

    /// Text `h` pixels high with its left at `x` and its baseline at `y + h`. Returns its width.
    fn draw_text(img: &mut RgbImage, (x, y): (u32, u32), text: &str, h: u32, ink: [u8; 3]) -> u32 {
        let reader = Reader::new();
        let gap = (h / 6).max(2);
        let mut gx = x;
        for ch in text.chars() {
            let (mask, w, gh) = glyph(&reader, ch, if ch == 'x' { h * 3 / 4 } else { h });
            for (i, _) in mask.iter().enumerate().filter(|(_, ink)| **ink) {
                let (dx, dy) = (i as u32 % w, i as u32 / w);
                img.put_pixel(gx + dx, y + h - gh + dy, image::Rgb(ink));
            }
            gx += w + gap;
        }
        (gx - x).saturating_sub(gap)
    }

    /// A badge with white text, centered on (x, y).
    fn draw_badge(img: &mut RgbImage, (x, y): (u32, u32), text: &str, h: u32, color: [u8; 3]) {
        let width = draw_text(&mut RgbImage::new(200, 100), (0, 0), text, h, [0; 3]);
        let (w, half_h) = (width / 2 + h / 2, h);
        for py in y - half_h..y + half_h {
            for px in x - w..x + w {
                img.put_pixel(px, py, image::Rgb(color));
            }
        }
        draw_text(img, (x - width / 2, y - h / 2), text, h, [255; 3]);
    }

    /// A card with an art of blocks of colors (another one for each `seed`).
    fn draw_card(img: &mut RgbImage, card: &Rect, seed: u32) {
        for y in 0..card.h as u32 {
            for x in 0..card.w as u32 {
                let block = (x / 4 * 31 + y / 9 * 57 + seed * 101).wrapping_mul(2_654_435_761);
                let [a, b, c, _] = block.to_be_bytes();
                let color = [a, b, c].map(|v| 30 + v / 3);
                img.put_pixel(card.x as u32 + x, card.y as u32 + y, image::Rgb(color));
            }
        }
    }

    /// Rows of `columns` cards of 100 x 140 pixels, with their art.
    fn draw_cards(img: &mut RgbImage, count: usize, columns: usize) -> Vec<Rect> {
        let cards: Vec<Rect> = (0..count)
            .map(|i| {
                let (column, row) = ((i % columns) as f32, (i / columns) as f32);
                Rect::upright(20.0 + column * 130.0, 20.0 + row * 180.0, 100.0, 140.0)
            })
            .collect();
        for (i, card) in cards.iter().enumerate() {
            draw_card(img, card, i as u32);
        }
        cards
    }

    fn ids(cards: &[Rect]) -> Vec<usize> {
        (0..cards.len()).collect()
    }

    /// Where the bottom right corner of a card is.
    fn corner(card: &Rect) -> (u32, u32) {
        ((card.x + card.w) as u32, (card.y + card.h) as u32)
    }

    #[test]
    fn white_text_on_bright_pills_across_the_corner() {
        let mut img = RgbImage::from_pixel(700, 400, image::Rgb([250, 250, 250]));
        let cards = draw_cards(&mut img, 10, 5);
        let texts = ["x11", "x4", "x1", "x2", "x3", "x4", "x1", "x20", "", "x2"];
        for (card, text) in cards.iter().zip(texts).filter(|(_, text)| !text.is_empty()) {
            let (x, y) = corner(card);
            draw_badge(&mut img, (x, y - 10), text, 12, [55, 189, 237]);
        }
        let expected = [11, 4, 1, 2, 3, 4, 1, 20, 0, 2];
        // (the single copies have their number: the card without one is not a single copy)
        let expected = expected.map(|n| (n > 0).then_some(n));
        assert_eq!(amounts(&img, &cards, &ids(&cards)), expected);
    }

    #[test]
    fn cards_without_a_badge_are_single_copies() {
        // (dark badges on a dark page, across the corner)
        let mut img = RgbImage::from_pixel(700, 400, image::Rgb([12, 12, 16]));
        let cards = draw_cards(&mut img, 10, 5);
        for (i, text) in [(0, "x7"), (1, "x4"), (4, "x2"), (5, "x3"), (8, "x4")] {
            let (x, y) = corner(&cards[i]);
            draw_badge(&mut img, (x, y - 14), text, 14, [10, 13, 23]);
        }
        // a badge that can't be read
        let (x, y) = corner(&cards[9]);
        draw_badge(&mut img, (x, y - 14), "", 14, [10, 13, 23]);
        for dy in 0..14 {
            for dx in (0..20).filter(|dx| (dx + dy) % 5 < 2) {
                let pixel = image::Rgb([200, 200, 200]);
                img.put_pixel(x - 10 + dx, y - 21 + dy, pixel);
            }
        }
        let mut expected = [7, 4, 1, 1, 2, 3, 1, 1, 4, 1].map(Some);
        expected[9] = None;
        assert_eq!(amounts(&img, &cards, &ids(&cards)), expected);
    }

    #[test]
    fn a_small_6_is_not_an_8() {
        // a picture shared in a chat is shrunk: the strokes of its digits touch at some lightnesses
        let texts = [
            "x6", "x8", "x3", "x9", "x5", "x6", "x8", "x10", "x16", "x18",
        ];
        let numbers = texts.map(|text| text[1..].parse::<u32>().unwrap());
        let mut img = RgbImage::from_pixel(700, 400, image::Rgb([240, 240, 245]));
        let cards = draw_cards(&mut img, 10, 5);
        const LARGER: u32 = 4;
        let nearest = image::imageops::FilterType::Nearest;
        let mut img = image::imageops::resize(&img, 700 * LARGER, 400 * LARGER, nearest);
        for (card, text) in cards.iter().zip(texts) {
            let (x, y) = card
                .scaled(LARGER as f32)
                .at(0.0, card.h * LARGER as f32 / 2.0);
            draw_badge(&mut img, (x as u32, y as u32), text, 44, [10, 13, 18]);
        }
        for width in (680..=1000).step_by(40) {
            let scale = width as f32 / img.width() as f32;
            let height = (img.height() as f32 * scale).round() as u32;
            let linear = image::imageops::FilterType::Triangle;
            let small = image::imageops::resize(&img, width, height, linear);
            let cards: Vec<Rect> = (cards.iter())
                .map(|card| card.scaled(LARGER as f32 * scale))
                .collect();
            let read = amounts(&small, &cards, &ids(&cards));
            // (it can also be too small to be read)
            for (read, number) in read.iter().zip(numbers) {
                assert!(
                    read.is_none_or(|n| n == number),
                    "{width}: {read:?} {number}"
                );
            }
            let unread = read.iter().filter(|n| n.is_none()).count();
            assert!(unread <= 1, "{width}: {read:?}");
        }
    }

    #[test]
    fn the_label_of_a_card_alone() {
        for (text, number) in [("x4", Some(4)), ("x20", Some(20)), ("7", None), ("", None)] {
            let mut img = RgbImage::from_pixel(400, 300, image::Rgb([240, 240, 245]));
            let card = draw_cards(&mut img, 1, 1)[0];
            if !text.is_empty() {
                let (x, y) = card.at(0.0, card.h / 2.0);
                draw_badge(&mut img, (x as u32, y as u32), text, 14, [10, 13, 18]);
            }
            assert_eq!(label_alone(&img, &card), number, "{text}");
        }
    }

    #[test]
    fn numbers_in_badges_barely_higher_than_them() {
        // black badges over the corner of cards that are white there, 1 or 2 pixels higher than
        // their digits (or a bit more in the first row)
        let mut img = RgbImage::from_pixel(700, 400, image::Rgb([255; 3]));
        let cards = draw_cards(&mut img, 10, 5);
        let texts = ["4", "3", "2", "4", "6", "4", "2", "4", "4", "3"];
        for (i, (card, text)) in cards.iter().zip(texts).enumerate() {
            let (x, y) = corner(card);
            let (over, under) = if i < 5 { (3, 4) } else { (1, 2) };
            for py in y - 60..y {
                for px in x - 60..x {
                    img.put_pixel(px, py, image::Rgb([255; 3]));
                }
            }
            for py in y - 18 - under - over..y {
                for px in x - 30..x + 3 {
                    img.put_pixel(px, py, image::Rgb([0; 3]));
                }
            }
            draw_text(&mut img, (x - 17, y - 18 - under), text, 18, [255; 3]);
        }
        let expected = texts.map(|text| text.parse().ok());
        assert_eq!(amounts(&img, &cards, &ids(&cards)), expected);
        let digits = |i: usize| {
            let (x, y) = corner(&cards[i]);
            Rect::upright(x as f32 - 17.0, y as f32 - 20.0, 12.0, 18.0)
        };
        assert!(has_badge(&img, &digits(5), [0; 3]));
        assert!(!has_wide_badge(&img, &digits(5), [0; 3]));
        // (it is on a single side)
        let (x, y) = corner(&cards[5]);
        for py in y - 21..y {
            for px in x - 30..x - 18 {
                img.put_pixel(px, py, image::Rgb([255; 3]));
            }
        }
        assert!(!has_badge(&img, &digits(5), [0; 3]));
    }

    #[test]
    fn badge_on_the_last_copy_of_a_fan() {
        const BLUE: [u8; 3] = [21, 101, 192];
        let mut img = RgbImage::from_pixel(700, 560, image::Rgb([225, 215, 240]));
        let mut cards = draw_cards(&mut img, 11, 5);
        for (i, text) in [(0, "3"), (2, "2"), (3, "6"), (6, "4"), (8, "2")] {
            let (x, y) = corner(&cards[i]);
            draw_badge(&mut img, (x - 18, y - 18), text, 14, BLUE);
        }
        // the copies of the last card are under it, 12 pixels apart, next to another card
        let fan = cards[10];
        for copy in (0..20).rev() {
            let x = fan.x + copy as f32 * 12.0;
            draw_card(&mut img, &Rect { x, ..fan }, 10);
        }
        let (x, y) = corner(&fan);
        draw_badge(&mut img, (x + 19 * 12 - 18, y - 18), "20", 14, BLUE);
        let next = Rect::upright(400.0, fan.y, fan.w, fan.h);
        draw_card(&mut img, &next, 11);
        cards.push(next);
        let expected = [3, 1, 2, 6, 1, 1, 4, 1, 2, 1, 20, 1].map(Some);
        assert_eq!(amounts(&img, &cards, &ids(&cards)), expected);

        // the badge of another card (not found) is not the label of the card before it
        let other = Rect {
            x: fan.x + 228.0,
            ..fan
        };
        for x in 121..400 {
            for y in 380..520 {
                img.put_pixel(x, y, image::Rgb([225, 215, 240]));
            }
        }
        draw_card(&mut img, &other, 12);
        draw_badge(&mut img, (x + 19 * 12 - 18, y - 18), "20", 14, BLUE);
        assert_eq!(amounts(&img, &cards, &ids(&cards))[10], Some(1));
    }

    #[test]
    fn copies_of_a_fan_found_as_other_cards() {
        const BLUE: [u8; 3] = [21, 101, 192];
        let page = image::Rgb([225, 215, 240]);
        let mut img = RgbImage::from_pixel(700, 560, page);
        let mut cards = draw_cards(&mut img, 11, 5);
        for card in &cards[..10] {
            let (x, y) = corner(card);
            draw_badge(&mut img, (x - 18, y - 18), "4", 14, BLUE);
        }
        // the copies of the last card, 12 pixels apart: some of them are found too
        let fan = cards[10];
        let copy = |copy: f32| Rect {
            x: fan.x + copy * 12.0,
            ..fan
        };
        for i in (0..20).rev() {
            draw_card(&mut img, &copy(i as f32), 10);
        }
        let (x, y) = corner(&copy(19.0));
        draw_badge(&mut img, (x - 18, y - 18), "20", 14, BLUE);
        let across = Rect {
            w: 72.0,
            ..copy(8.0)
        };
        // (and another card after them)
        let next = Rect::upright(400.0, fan.y, fan.w, fan.h);
        draw_card(&mut img, &next, 11);
        let (x, y) = corner(&next);
        draw_badge(&mut img, (x - 18, y - 18), "2", 14, BLUE);
        cards.extend([across, copy(19.0), next]);
        let four = Label::Of(Some(4));
        let mut expected = vec![four; 10];
        let twenty = Label::Of(Some(20));
        expected.extend([twenty, Label::Copy, Label::Copy, Label::Of(Some(2))]);
        // (they look like cheers of other colors)
        let mut cheers = [false; 14];
        cheers[10..].fill(true);
        let found = labels(&img, &cards, &ids(&cards), &cheers);
        assert_eq!(found, (expected, true));
        // another card can't be in the fan
        cheers[12] = false;
        let (found, _) = labels(&img, &cards, &ids(&cards), &cheers);
        assert!(!found.contains(&Label::Copy));
    }

    #[test]
    fn labels_over_the_left_corner() {
        // (they are also next to the card on the left)
        let mut img = RgbImage::from_pixel(700, 400, image::Rgb([238; 3]));
        let cards = draw_cards(&mut img, 10, 5);
        let numbers = [1, 4, 2, 3, 4, 2, 1, 4, 3, 20];
        for (card, n) in cards.iter().zip(numbers) {
            let at = (card.x as u32 + 4, card.y as u32 + 4);
            draw_badge(&mut img, at, &n.to_string(), 12, [200, 30, 60]);
        }
        assert_eq!(amounts(&img, &cards, &ids(&cards)), numbers.map(Some));
    }

    #[test]
    fn a_few_numbers_on_the_cards_are_not_labels() {
        // at the same place of a few cards, on the same color, but not numbers of copies
        let mut img = RgbImage::from_pixel(700, 560, image::Rgb([60; 3]));
        let cards = draw_cards(&mut img, 15, 5);
        for (i, text) in [(0, "1"), (3, "9"), (6, "9"), (8, "30"), (11, "9")] {
            let (x, y) = corner(&cards[i]);
            draw_badge(&mut img, (x - 18, y - 18), text, 14, [20, 20, 20]);
        }
        assert_eq!(
            styled(
                &Reader::new(),
                &img,
                &cards,
                &ids(&cards),
                &[false; 15],
                SMALL
            ),
            None
        );
    }

    #[test]
    fn dark_digits_a_pixel_apart() {
        let mut img = RgbImage::from_pixel(700, 400, image::Rgb([20, 24, 34]));
        let cards = draw_cards(&mut img, 10, 5);
        let numbers = [4, 2, 14, 3, 4, 12, 4, 2, 20, 4];
        for (card, n) in cards.iter().zip(numbers) {
            let at = ((card.x + card.w) as u32 - 16, card.y as u32 + 2);
            draw_pill(&mut img, at, &format!("x{n}"), 10, 1, (6, 5), 0);
        }
        assert_eq!(amounts(&img, &cards, &ids(&cards)), numbers.map(Some));
    }

    #[test]
    fn counters_beside_small_cards() {
        let mut img = RgbImage::from_pixel(700, 560, image::Rgb([14, 14, 14]));
        let mut cards = draw_cards(&mut img, 10, 5);
        for (i, text) in [
            (0, "x7"),
            (1, "x4"),
            (4, "x2"),
            (5, "x3"),
            (8, "x4"),
            (9, "x2"),
        ] {
            let (x, y) = corner(&cards[i]);
            draw_badge(&mut img, (x, y - 14), text, 14, [10, 13, 23]);
        }
        for (i, text) in ["0", "20", "0", "0"].into_iter().enumerate() {
            let (x, y) = (20 + i as u32 % 2 * 300, 400 + i as u32 / 2 * 80);
            let card = Rect::upright(x as f32, y as f32, 45.0, 63.0);
            draw_card(&mut img, &card, 20 + i as u32);
            let width = draw_text(&mut RgbImage::new(200, 100), (0, 0), text, 16, [0; 3]);
            draw_text(&mut img, (x + 180 - width / 2, y + 22), text, 16, [235; 3]);
            cards.push(card);
        }
        let expected = [7, 4, 1, 1, 2, 3, 1, 1, 4, 2, 0, 20, 0, 0].map(Some);
        assert_eq!(amounts(&img, &cards, &ids(&cards)), expected);
    }

    #[test]
    fn dimmed_labels_and_a_card_found_a_bit_off() {
        let mut img = RgbImage::from_pixel(700, 400, image::Rgb([45, 78, 110]));
        let mut cards = draw_cards(&mut img, 10, 5);
        let numbers = [3, 4, 4, 2, 3, 4, 2, 1, 4, 2];
        for (card, n) in cards.iter().zip(numbers) {
            let (x, y) = ((card.x + card.w) as u32 - 20, card.y as u32 - 8);
            let text = format!("x{n}");
            for (dx, dy) in (0..9).map(|i| (i % 3, i / 3)).filter(|at| *at != (1, 1)) {
                draw_text(&mut img, (x + dx - 1, y + dy - 1), &text, 16, [22, 18, 28]);
            }
            draw_text(&mut img, (x, y), &text, 16, [112, 100, 150]);
        }
        // the second card of the second row is found too low
        cards[6].y += 14.0;
        assert_eq!(amounts(&img, &cards, &ids(&cards)), numbers.map(Some));
    }

    #[test]
    fn label_touching_the_border_of_the_next_card() {
        let mut img = RgbImage::from_pixel(700, 400, image::Rgb([60, 60, 60]));
        // cards 4 pixels apart, with a white border
        let cards: Vec<Rect> = (0..5)
            .map(|i| Rect::upright(20.0 + i as f32 * 104.0, 40.0, 100.0, 140.0))
            .collect();
        for (i, card) in cards.iter().enumerate() {
            for y in 0..140 {
                for x in 0..100 {
                    let at = (card.x as u32 + x, card.y as u32 + y);
                    img.put_pixel(at.0, at.1, image::Rgb([255; 3]));
                }
            }
            let inside = Rect::upright(card.x + 5.0, card.y + 5.0, 90.0, 130.0);
            draw_card(&mut img, &inside, i as u32);
        }
        for (card, text) in cards.iter().zip(["x11", "x3", "x4", "x2", "x3"]) {
            // the second digit of the first one goes up to the next card
            let width = draw_text(&mut RgbImage::new(200, 100), (0, 0), text, 16, [0; 3]);
            let wide = text.len() as u32 == 3;
            let right = (card.x + card.w) as u32 + if wide { 4 } else { 0 };
            let (x, y) = (right - width, card.y as u32 + 4);
            for py in y - 2..y + 18 {
                for px in x - 2..right {
                    img.put_pixel(px, py, image::Rgb([10; 3]));
                }
            }
            draw_text(&mut img, (x, y), text, 16, [255; 3]);
        }
        let expected = [11, 3, 4, 2, 3].map(Some);
        assert_eq!(amounts(&img, &cards, &ids(&cards)), expected);
    }

    /// A card with a white border, and a text with a thin outline across its top right corner.
    fn draw_outlined(img: &mut RgbImage, card: &Rect, seed: u32, text: &str) {
        for y in 0..card.h as u32 {
            for x in 0..card.w as u32 {
                let at = (card.x as u32 + x, card.y as u32 + y);
                img.put_pixel(at.0, at.1, image::Rgb([240; 3]));
            }
        }
        let inside = Rect::upright(card.x + 5.0, card.y + 5.0, card.w - 10.0, card.h - 10.0);
        // (some have a white art)
        if !seed.is_multiple_of(3) {
            draw_card(img, &inside, seed);
        }
        let (x, y) = ((card.x + card.w) as u32 - 22, card.y as u32 - 7);
        // (what is around the outline of one of them has another color)
        let outline = if seed == 3 { 1 } else { 4 };
        for (dx, dy) in (0..=outline * 2).flat_map(|dx| (0..=outline * 2).map(move |dy| (dx, dy))) {
            draw_text(img, (x + dx - outline, y + dy - outline), text, 16, [0; 3]);
        }
        draw_text(img, (x, y), text, 16, [255; 3]);
    }

    #[test]
    fn numbers_partly_under_the_next_card() {
        let mut img = RgbImage::from_pixel(620, 620, image::Rgb([45, 85, 115]));
        let mut cards: Vec<Rect> = (0..10)
            .map(|i| ((i % 5) as f32, (i / 5) as f32))
            .map(|(x, y)| Rect::upright(20.0 + x * 110.0, 30.0 + y * 170.0, 100.0, 140.0))
            .collect();
        // (the cheers are larger)
        cards.extend((0..2).map(|i| Rect::upright(20.0 + i as f32 * 170.0, 390.0, 130.0, 182.0)));
        let numbers = [12, 4, 10, 2, 3, 4, 13, 2, 3, 2, 14, 6];
        for (i, (card, n)) in cards.iter().zip(numbers).enumerate() {
            draw_outlined(&mut img, card, i as u32, &format!("x{n}"));
        }
        assert_eq!(amounts(&img, &cards, &ids(&cards)), numbers.map(Some));

        // a single digit next to a card is not the first of two
        let mut img = RgbImage::from_pixel(620, 620, image::Rgb([45, 85, 115]));
        let numbers = [1, 4, 1, 2, 1, 4, 1, 2, 3, 2, 14, 6];
        for (i, (card, n)) in cards.iter().zip(numbers).enumerate() {
            draw_outlined(&mut img, card, i as u32, &format!("x{n}"));
        }
        assert_eq!(amounts(&img, &cards, &ids(&cards)), numbers.map(Some));
    }

    #[test]
    fn the_nearest_corner_of_cards_of_two_sizes() {
        let cards: Vec<Rect> = (0..5)
            .map(|i| Rect::upright(i as f32 * 110.0, 20.0, 100.0, 140.0))
            .collect();
        let read: Vec<Option<(u32, Rect)>> = (cards.iter())
            .map(|c| Some((2, Rect::upright(c.x + 90.0, c.y - 10.0, 10.0, 16.0))))
            .collect();
        let style = Style {
            corner: Corner::BottomRight,
            x: -5.0,
            y: -142.0,
            h: 16.0,
            dark: false,
        };
        let nearest = style.at_nearest_corner(&cards, &read);
        assert_eq!(nearest.corner, Corner::TopRight);
        assert!((nearest.x + 5.0).abs() < 0.1 && (nearest.y + 2.0).abs() < 0.1);
        // it is at the same place of a larger card
        let place = nearest.place(&Rect::upright(0.0, 300.0, 130.0, 182.0));
        assert!((place.at(0.0, 0.0).1 - 298.0).abs() < 0.1);
    }

    #[test]
    fn numbers_on_the_cards_of_a_photo_are_not_labels() {
        let reader = Reader::new();
        let mut img = RgbImage::from_pixel(700, 400, image::Rgb([90, 70, 50]));
        let cards = draw_cards(&mut img, 10, 5);
        // the same number at the same place of four copies of a card, and one on another card
        for i in [0, 1, 2, 3, 7] {
            let (x, y) = corner(&cards[i]);
            draw_badge(&mut img, (x - 18, y - 18), "7", 14, [20, 20, 20]);
        }
        let copies = [0, 0, 0, 0, 1, 2, 3, 4, 5, 6];
        assert_eq!(
            styled(&reader, &img, &cards, &copies, &[false; 15], SMALL),
            None
        );
        // (they would be the labels of different cards)
        assert!(styled(&reader, &img, &cards, &ids(&cards), &[false; 15], SMALL).is_some());
        // no number at all
        let cards = draw_cards(&mut img, 10, 5);
        assert_eq!(amounts(&img, &cards, &copies), [None; 10]);
    }

    #[test]
    fn dark_on_light_pills_including_oversized_card() {
        let mut img = RgbImage::from_pixel(500, 600, image::Rgb([20, 24, 34]));
        let cards = [
            // oversized showcase Cheer card (380 px tall) with normal-sized "x20" pill
            Rect::upright(20.0, 20.0, 270.0, 380.0),
            // normal-sized main-deck cards (140 px tall)
            Rect::upright(20.0, 430.0, 100.0, 140.0),
            Rect::upright(150.0, 430.0, 100.0, 140.0),
        ];
        let pill = |img: &mut _, at, text| draw_pill(img, at, text, TH as u32, 3, (10, 8), 36);
        pill(&mut img, (245, 32), "x20");
        pill(&mut img, (90, 438), "x4");
        pill(&mut img, (220, 438), "x3");
        assert_eq!(
            amounts(&img, &cards, &[0, 1, 2][..cards.len()]),
            vec![Some(20), Some(4), Some(3)]
        );
    }

    #[test]
    fn small_dark_on_light_pills_on_large_cards() {
        let mut img = RgbImage::from_pixel(600, 400, image::Rgb([20, 24, 34]));
        // 7 px high text in bright white badges on 250 px high cards (~2.8% of their height)
        let cards = [20.0, 215.0, 410.0].map(|x| Rect::upright(x, 40.0, 180.0, 250.0));
        let pill = |img: &mut _, at, text| draw_pill(img, at, text, 7, 2, (6, 5), 0);
        pill(&mut img, (170, 44), "x12");
        pill(&mut img, (368, 44), "x4");
        pill(&mut img, (563, 44), "x20");
        assert_eq!(
            amounts(&img, &cards, &[0, 1, 2][..cards.len()]),
            vec![Some(12), Some(4), Some(20)]
        );
    }

    #[test]
    fn touching_serif_eleven_splits_into_two_ones() {
        let reader = Reader::new();
        // Two serif "1"s whose bases touch (15x12), like official deck-list badges
        let rows = [
            "..###....###...",
            "#####..#####...",
            "#####..#####...",
            "#..##..#..##...",
            "...##.....##...",
            "...##.....##...",
            "...##.....##...",
            "...##.....##...",
            "...##.....##...",
            "...##.....##...",
            "###############",
            "###############",
        ];
        let g = Glyph {
            x: 0,
            y: 0,
            w: 15,
            h: 12,
            mask: rows
                .iter()
                .flat_map(|r| r.bytes().map(|b| b == b'#'))
                .collect(),
        };
        let cs = reader.chars(&g);
        assert_eq!(cs.iter().map(|c| c.ch).collect::<String>(), "11");
    }

    #[test]
    fn white_label_bleeding_into_card_border_recovers_at_higher_threshold() {
        let mut img = RgbImage::from_pixel(300, 220, image::Rgb([40, 60, 80]));
        let cards = [
            Rect::upright(20.0, 40.0, 100.0, 140.0),
            Rect::upright(150.0, 40.0, 100.0, 140.0),
        ];
        // Draw a white card border on card 1 (like Cheer cards) and draw white outlined "x4" and
        // "x6" labels over the top-right corners; on card 1, add a luma-175 anti-aliased bridge
        // connecting the bottom of "x6" diagonally to the white card border (which floods at 160
        // but disconnects at 200).
        for y in 40..180 {
            for x in 150..250 {
                if !(154..246).contains(&x) || !(44..176).contains(&y) {
                    img.put_pixel(x, y, image::Rgb([240, 240, 240]));
                }
            }
        }
        let reader = Reader::new();
        let draw_outlined = |img: &mut RgbImage, (x0, y0): (u32, u32), text: &str| {
            let mut gx = x0;
            for ch in text.chars() {
                let t = reader.templates.iter().find(|t| t.ch == ch).unwrap();
                let w = (t.aspect * TH as f32).round().max(3.0) as u32;
                let mut mask = vec![false; (w * TH as u32) as usize];
                for y in 0..TH as u32 {
                    for x in 0..w {
                        let tx = (x as usize * TW / w as usize).min(TW - 1);
                        mask[(y * w + x) as usize] = t.cells[y as usize * TW + tx] >= 128;
                    }
                }
                for y in 0..TH as u32 {
                    for x in 0..w {
                        if mask[(y * w + x) as usize] {
                            for dy in -1..=1i32 {
                                for dx in -1..=1i32 {
                                    let (px, py) = ((gx + x) as i32 + dx, (y0 + y) as i32 + dy);
                                    if px >= 0 && py >= 0 {
                                        img.put_pixel(px as u32, py as u32, image::Rgb([5, 5, 5]));
                                    }
                                }
                            }
                        }
                    }
                }
                for y in 0..TH as u32 {
                    for x in 0..w {
                        if mask[(y * w + x) as usize] {
                            img.put_pixel(gx + x, y0 + y, image::Rgb([255, 255, 255]));
                        }
                    }
                }
                gx += w + 2;
            }
        };
        draw_outlined(&mut img, (105, 28), "x4");
        draw_outlined(&mut img, (235, 26), "x6");
        // Bridge every bottom pixel of "x6" at y=40 to the white card border with luma 175.
        for x in 234..258 {
            if luma(img.get_pixel(x, 39).0) > 200 || luma(img.get_pixel(x, 38).0) > 200 {
                img.put_pixel(x, 40, image::Rgb([175, 175, 175]));
            }
        }
        assert_eq!(
            amounts(&img, &cards, &[0, 1, 2][..cards.len()]),
            vec![Some(4), Some(6)]
        );
    }

    #[test]
    fn multiplication_sign_x20_badge_on_cheer_card() {
        let reader = Reader::new();
        let rows = [
            "###...###.",
            "##########",
            ".########.",
            "..######..",
            "..#####...",
            ".#######..",
            "#########.",
            "###...####",
            ".#.....#..",
        ];
        let g = Glyph {
            x: 0,
            y: 0,
            w: 10,
            h: 9,
            mask: rows
                .iter()
                .flat_map(|r| r.bytes().map(|b| b == b'#'))
                .collect(),
        };
        let cs = reader.chars(&g);
        assert_eq!(cs.len(), 1);
        assert_eq!(cs[0].ch, 'x');
    }
}
