//! The places of a photo where a card seems to be that was not recognized, and why: what can be
//! told to someone to take a better picture.
//!
//! Only the outlines of a card in line with the ones recognized are looked at (nearly anything
//! else on a table can have four sides), and only the ones that are hard to read: a card that can
//! be seen well is likely not one of the database, and there is nothing wrong with the picture.
//! What makes a card that was recognized uncertain is told too.

use crate::grid::median_size;
use crate::matcher::Found;
use crate::outlines::Outline;
use crate::quad::Quad;
use crate::rect::Rect;
use image::RgbImage;

/// Why a card could not be recognized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reason {
    /// a light reflects on it, or it shines
    Glare,
    /// the picture is not sharp there
    Blurry,
    /// other cards are over most of it
    Covered,
    /// there are not enough pixels to see it
    Small,
}

/// A place where a card seems to be.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Unread {
    pub rect: Rect,
    pub reason: Reason,
}

/// How much of the sides of an outline must be on lines (from 0 to 4).
const SIDES: f32 = 2.8;
/// How large it can be, by the cards found, and its shape.
const SIZES: std::ops::Range<f32> = 0.8..1.25;
const RATIOS: std::ops::Range<f32> = 0.6..0.85;
/// It can be on other ones by this much.
const OVERLAP: f32 = 0.12;
/// In line with a card: turned as much (in degrees), and next to it (in card sizes).
const TURNED: f32 = 6.0;
const BESIDE: std::ops::Range<f32> = 0.9..1.8;
const ABOVE: std::ops::Range<f32> = 0.9..1.5;
const OFF: f32 = 0.2;

/// The size a card is looked at.
const SIZE: (u32, u32) = (150, 210);
/// The difference of light that makes a line, and how much of the height of a card a line is of
/// the side of another one. With this many, it is several cards.
const LINE: f32 = 11.0;
const WHOLE_LINE: f32 = 0.75;
const LINES: usize = 2;
/// The part of the artwork where the light is as bright as it can be.
const BRIGHT: u8 = 240;
const GLARE: f32 = 0.03;
/// The same on several cards: it doesn't hide as much of each.
const GLARE_ON_MANY: f32 = 0.04;
/// The white of a drawing is next to black lines: a light makes the card paler, not sharper.
const DRAWING: f32 = 66.0;
const DRAWN: f32 = 75.0;
/// Without anything darker than this, and this much lighter than the other cards, it is under a
/// light.
const WASHED_OUT: f32 = 95.0;
const LIGHTER: f32 = 20.0;
/// A card has at least this much difference between its colors, and lines this sharp.
const CONTRAST: f32 = 15.0;
const PLAIN: f32 = 9.0;
/// A card less sharp than this is blurry, when the others are not much sharper.
const SHARP: f32 = 15.0;
const OTHERS_SHARP: f32 = 22.0;
/// How many of the cards found are looked at to compare.
const USUAL: usize = 15;
/// The cards narrower than this, in pixels, are hard to tell apart.
const SMALL: f32 = 80.0;

/// What the picture of a card is like.
#[derive(Debug, Clone, Copy)]
struct Looks {
    /// the part of the artwork that is too bright
    bright: f32,
    /// its darkest parts
    dark: f32,
    contrast: f32,
    sharp: f32,
    /// the lines from its top to its bottom
    lines: usize,
}

impl Looks {
    fn new(img: &RgbImage, quad: &Quad) -> Self {
        let card = quad.places().straight(img, SIZE, 0);
        let (w, h) = (SIZE.0 as usize, SIZE.1 as usize);
        let at = |x: usize, y: usize| card.get_pixel(x as u32, y as u32).0;
        let is_bright = |x: usize, y: usize| at(x, y).iter().all(|&v| v >= BRIGHT);
        let artwork =
            || (h / 10..h * 11 / 20).flat_map(|y| (w / 12..w * 11 / 12).map(move |x| (x, y)));
        let bright = artwork().filter(|&(x, y)| is_bright(x, y)).count() as f32;
        let light = |x: usize, y: usize| {
            let [r, g, b] = at(x, y).map(f32::from);
            0.3 * r + 0.59 * g + 0.11 * b
        };
        let mut lights: Vec<f32> = (0..h)
            .flat_map(|y| (0..w).map(move |x| light(x, y)))
            .collect();
        let mut changes: Vec<f32> = (lights.chunks_exact(w))
            .flat_map(|row| row.windows(2).map(|l| (l[0] - l[1]).abs()))
            .collect();
        let mean = lights.iter().sum::<f32>() / lights.len() as f32;
        let spread = lights.iter().map(|l| (l - mean).powi(2)).sum::<f32>() / lights.len() as f32;
        let part = |values: &mut [f32], part: f32| {
            let i = (values.len() as f32 * part) as usize;
            *values.select_nth_unstable_by(i, f32::total_cmp).1
        };
        Self {
            bright: bright / artwork().count() as f32,
            dark: part(&mut lights, 0.03),
            contrast: spread.sqrt(),
            sharp: part(&mut changes, 0.97),
            lines: lines(&light),
        }
    }
}

/// How many lines there are from the top to the bottom of a card, not on its sides: all along
/// each, it is lighter on the same side (not like in a carpet).
fn lines(light: &impl Fn(usize, usize) -> f32) -> usize {
    let (w, h) = (SIZE.0 as usize, SIZE.1 as usize);
    let rows = h / 18..h - h / 18;
    let least = (WHOLE_LINE * rows.len() as f32) as usize;
    let is_line = |x: usize| {
        let (mut lighter, mut darker) = (0, 0);
        for y in rows.clone() {
            let changes = [x - 1, x, x + 1].map(|x| light(x + 1, y) - light(x - 1, y));
            lighter += usize::from(changes.iter().any(|&change| change >= LINE));
            darker += usize::from(changes.iter().any(|&change| change <= -LINE));
        }
        lighter.max(darker) >= least
    };
    let (mut count, mut x) = (0, w / 7);
    while x < w - w / 7 {
        let is_line = is_line(x);
        count += usize::from(is_line);
        x += if is_line { w / 19 } else { 1 };
    }
    count
}

/// What the cards of a picture that were recognized are like.
struct Usual {
    /// the width of a card
    cw: f32,
    dark: f32,
    sharp: Option<f32>,
}

impl Usual {
    fn new(img: &RgbImage, sure: &[Found], cw: f32) -> Self {
        let alone = |f: &&Found| f.covered.is_none() && !f.shingled;
        let usual: Vec<Looks> = (sure.iter().filter(alone).take(USUAL))
            .map(|f| Looks::new(img, &Quad::of_rect(&f.rect)))
            .collect();
        let median = |value: fn(&Looks) -> f32| {
            let mut values: Vec<f32> = usual.iter().map(value).collect();
            values.sort_by(f32::total_cmp);
            values.get(values.len() / 2).copied()
        };
        Self {
            cw,
            dark: median(|l| l.dark).unwrap_or(0.0),
            sharp: median(|l| l.sharp),
        }
    }

    /// What makes a place hard to read, if anything does. (A card that is paler than the others
    /// can be under a light, or only have a pale artwork: it is only told of a place not read.)
    fn reason(&self, looks: &Looks, is_read: bool) -> Option<Reason> {
        let many = looks.lines >= LINES;
        let is_drawing = looks.contrast >= DRAWING || looks.sharp >= DRAWN;
        if looks.contrast < CONTRAST || looks.sharp < PLAIN {
            // (a paper, a box)
            None
        } else if looks.bright >= if many { GLARE_ON_MANY } else { GLARE } && !is_drawing {
            Some(Reason::Glare)
        } else if many {
            Some(Reason::Covered)
        } else if !is_read && looks.dark >= WASHED_OUT && looks.dark >= self.dark + LIGHTER {
            Some(Reason::Glare)
        } else if looks.sharp < SHARP && self.sharp.is_none_or(|sharp| sharp < OTHERS_SHARP) {
            Some(Reason::Blurry)
        } else if self.cw < SMALL {
            Some(Reason::Small)
        } else {
            None
        }
    }
}

/// What makes each uncertain card hard to read, if anything wrong with the picture does (not the
/// other cards over it: a fanned row is fine).
pub(crate) fn doubts(img: &RgbImage, found: &[Found]) -> Vec<Option<Reason>> {
    if found.iter().all(|f| !f.uncertain) {
        return vec![None; found.len()];
    }
    let (sure, _): (Vec<Found>, Vec<Found>) = found.iter().cloned().partition(|f| !f.uncertain);
    let usual = Usual::new(img, &sure, median_size(found).0);
    (found.iter())
        .map(|f| {
            if !f.uncertain || f.covered.is_some() || f.shingled {
                None
            } else {
                // (it is one card)
                let looks = Looks::new(img, &Quad::of_rect(&f.rect));
                usual.reason(&Looks { lines: 0, ..looks }, true)
            }
        })
        .collect()
}

/// The cards that were not recognized, from the outlines of the size of the cards found.
pub(crate) fn unread(img: &RgbImage, outlines: &[Outline], found: &[Found]) -> Vec<Unread> {
    let sure: Vec<Found> = found.iter().filter(|f| !f.uncertain).cloned().collect();
    if sure.is_empty() {
        return vec![];
    }
    let (cw, _) = median_size(&sure);
    let mut could_be: Vec<(&Outline, Rect)> = (outlines.iter())
        .map(|o| (o, o.quad.rect()))
        .filter(|(o, r)| {
            o.sides >= SIDES && SIZES.contains(&(r.w / cw)) && RATIOS.contains(&(r.w / r.h))
        })
        .filter(|(_, r)| sure.iter().any(|f| is_in_line(&f.rect, r)))
        .filter(|(_, r)| !found.iter().any(|f| f.rect.overlap_turned(r) > OVERLAP))
        .collect();
    if could_be.is_empty() {
        return vec![];
    }
    could_be.sort_by(|a, b| b.0.sides.total_cmp(&a.0.sides));
    let usual = Usual::new(img, &sure, cw);
    let mut places: Vec<Rect> = vec![];
    let mut unread = vec![];
    for (outline, rect) in could_be {
        if places.iter().any(|r| r.overlap_turned(&rect) > OVERLAP) {
            continue;
        }
        places.push(rect);
        if let Some(reason) = usual.reason(&Looks::new(img, &outline.quad), false) {
            unread.push(Unread { rect, reason });
        }
    }
    unread
}

/// Whether a place is next to a card, or above or below it, turned the same way.
fn is_in_line(card: &Rect, r: &Rect) -> bool {
    let turned = (card.a - r.a).rem_euclid(180.0);
    let (sin, cos) = card.a.to_radians().sin_cos();
    let ((cx, cy), (x, y)) = (card.at(0.0, 0.0), r.at(0.0, 0.0));
    let (dx, dy) = (x - cx, y - cy);
    let across = ((dx * cos + dy * sin) / card.w).abs();
    let down = ((dy * cos - dx * sin) / card.h).abs();
    turned.min(180.0 - turned) < TURNED
        && (BESIDE.contains(&across) && down < OFF || ABOVE.contains(&down) && across < OFF)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matcher::ACCEPT;
    use crate::matcher::tests::blocks;
    use image::{Rgb, imageops};

    const CARD: Rect = Rect::upright(20.0, 30.0, 120.0, 168.0);
    const NEXT: Rect = Rect::upright(170.0, 30.0, 120.0, 168.0);

    /// What is told of something next to a card found.
    fn told(next: &RgbImage, rect: Rect) -> Vec<Reason> {
        let mut img = RgbImage::from_pixel(320, 440, Rgb([90; 3]));
        imageops::overlay(&mut img, &blocks(120, 168, 1), 20, 30);
        imageops::overlay(&mut img, next, rect.x as i64, rect.y as i64);
        let found = Found {
            rect: CARD,
            dist: ACCEPT,
            entry: 0,
            second: ACCEPT,
            uncertain: false,
            shingled: false,
            covered: None,
            copies: 0,
            under: false,
            beside: None,
        };
        let outline = Outline {
            quad: Quad::of_rect(&rect),
            sides: 4.0,
        };
        let on_card = Outline {
            quad: Quad::of_rect(&CARD),
            sides: 4.0,
        };
        let unread = unread(&img, &[on_card, outline], &[found]);
        assert!(unread.iter().all(|unread| unread.rect.iou(&rect) > 0.99));
        unread.iter().map(|unread| unread.reason).collect()
    }

    #[test]
    fn a_light_on_a_card_is_told() {
        let mut card = blocks(120, 168, 2);
        for (x, y, pixel) in card.enumerate_pixels_mut() {
            let far = (x as f32 - 50.0).hypot(y as f32 - 60.0);
            let light = (2.0 - far / 25.0).clamp(0.0, 1.0);
            let lit = |v: u8| (v as f32 + (255.0 - v as f32) * light) as u8;
            // (a card that is not too bright elsewhere)
            *pixel = Rgb(pixel.0.map(|v| lit(50 + v / 2)));
        }
        assert_eq!(told(&card, NEXT), [Reason::Glare]);
    }

    #[test]
    fn cards_over_each_other_are_told() {
        let mut cards = blocks(120, 168, 2);
        for (x, _, pixel) in cards.enumerate_pixels_mut() {
            *pixel = match x % 30 {
                0..3 => Rgb([225; 3]),
                _ => Rgb(pixel.0.map(|v| 60 + v / 3)),
            };
        }
        assert_eq!(told(&cards, NEXT), [Reason::Covered]);
    }

    #[test]
    fn nothing_is_told_of_the_rest() {
        // a card that can be seen well, but that is not known
        let card = blocks(120, 168, 2);
        let card = RgbImage::from_fn(120, 168, |x, y| {
            Rgb(card.get_pixel(x, y).0.map(|v| 40 + v / 2))
        });
        assert_eq!(told(&card, NEXT), []);
        // a paper
        assert_eq!(
            told(&RgbImage::from_pixel(120, 168, Rgb([250; 3])), NEXT),
            []
        );
        // something not in line with the cards
        let dark = RgbImage::from_pixel(120, 168, Rgb([250; 3]));
        assert_eq!(told(&dark, Rect::upright(100.0, 250.0, 120.0, 168.0)), []);
    }
}
