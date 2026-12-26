//! What is wrong with a photo as a whole, when some of its cards were likely not recognized.
//!
//! How many cards there should be is not known (a photo can be of a deck, or of any pile), but the
//! cards not recognized show: the sides of the cards of a fan are lines as long as a card, next to
//! each other, and not on a card found or on its copies.

use crate::FoundCard;
use crate::rect::Rect;
use crate::segments::{Segment, segments};
use image::GrayImage;
use image::imageops::{FilterType, resize};

/// Something wrong with a photo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Problem {
    /// the cards are over each other
    Overlapping,
    /// a light reflects on them, or they shine
    Glare,
    /// it is not sharp
    Blurry,
    /// there are not enough pixels to see them
    Small,
    /// it was not taken from above
    Angled,
    /// the cards are turned different ways
    Scattered,
}

/// The width of a card in the small copy of the photo.
const WIDTH: f32 = 60.0;
/// How long a line of the side of a card can be, in card widths.
const LENGTHS: std::ops::RangeInclusive<f32> = 0.45..=1.75;
/// The next card of a fan has its side this far, in card widths (closer, it is another line of the
/// same side), turned about the same way and beside it.
const STEPS: std::ops::RangeInclusive<f32> = 0.12..=0.6;
const REACH: f32 = 1.3;
const SAME_TURN: f32 = 7.0;
const BESIDE: f32 = 0.45;
/// How many sides in a row are a fan.
const FAN: usize = 3;
/// A side this close to a card found, in card widths, is its own, and how much each of its copies
/// shows.
const ON_CARD: f32 = 0.08;
const COPY: f32 = 0.22;
/// This many sides of cards not recognized are too many.
const UNREAD: usize = 12;
/// Cards found on each other by this much, this many times, are not all right when this many are
/// uncertain, or with some sides not recognized.
const OVERLAP: f32 = 0.25;
const OVERLAPS: usize = 4;
const UNCERTAIN: usize = 2;
const SOME_UNREAD: usize = 6;
/// The places not recognized are this much of the cards, or they are likely not cards.
const MISSED: f32 = 0.04;
/// This part of the cards uncertain is too much.
const DOUBTFUL: f32 = 0.15;
/// The darkest parts of a place under a light are at least this light, and this much lighter than
/// the ones of the cards found. This much of the sides not recognized are.
const WASHED_OUT: f32 = 85.0;
const LIGHTER: f32 = 45.0;
const WASHED: f32 = 0.41;
const LEAST_WASHED: usize = 4;
/// A reflection is this light, fades around (the change of light by pixel), and has about this size
/// (in cards). In all, they are this large.
const BRIGHT: f32 = 228.0;
const FADES: f32 = 11.0;
const REFLECTION: std::ops::RangeInclusive<f32> = 0.02..=1.0;
const REFLECTIONS: f32 = 0.1;
/// The cards narrower than this, in pixels, are small.
const SMALL: f32 = 110.0;
/// From an angle, the closest cards are this much larger than the farthest ones.
const ANGLED: f32 = 1.3;
const ANGLED_CARDS: usize = 5;
/// This part of the cards are turned by more than this (in degrees).
const SCATTERED: f32 = 0.3;
const ASKEW: f32 = 8.0;

/// The problems of a photo, or nothing when its cards are likely all recognized. What hides each
/// place missed, and each uncertain card, can be already known.
pub(crate) fn problems(
    photo: &GrayImage,
    cards: &[FoundCard],
    missed: &[Problem],
    doubts: &[Problem],
) -> Vec<Problem> {
    let mut problems = vec![];
    if !cards.is_empty() {
        if missed.len() as f32 >= MISSED * cards.len() as f32 {
            problems.extend(missed);
        }
        let look = Look::new(photo, cards);
        let strips = look.unread_strips();
        let uncertain = cards.iter().filter(|c| c.uncertain).count();
        let is_doubtful = uncertain >= UNCERTAIN;
        if strips.len() >= UNREAD
            || look.overlaps() >= OVERLAPS && (is_doubtful || strips.len() >= SOME_UNREAD)
        {
            problems.push(Problem::Overlapping);
        }
        if !problems.is_empty() || is_doubtful && uncertain as f32 >= DOUBTFUL * cards.len() as f32
        {
            let others = [
                (Problem::Glare, look.has_glare(&strips)),
                (Problem::Small, look.card < SMALL),
                (Problem::Angled, look.is_angled()),
                (Problem::Scattered, look.is_scattered()),
            ];
            problems.extend(doubts);
            problems.extend(
                others
                    .iter()
                    .filter(|(_, is)| *is)
                    .map(|(problem, _)| *problem),
            );
        }
    }
    problems.sort_unstable();
    problems.dedup();
    problems
}

/// The cards found in a small copy of the photo.
struct Look {
    small: GrayImage,
    /// the width of a card in the photo, and in its copy
    card: f32,
    unit: f32,
    /// where the cards are in the copy, with their number of copies, and if they are uncertain
    cards: Vec<(Rect, u32, bool)>,
}

impl Look {
    fn new(photo: &GrayImage, cards: &[FoundCard]) -> Self {
        let card = median(cards.iter().map(|c| c.rect[2].min(c.rect[3])).collect()).max(1.0);
        let scale = (WIDTH / card).min(1.0);
        let size = |side: u32| ((side as f32 * scale).round() as u32).max(1);
        let small = resize(
            photo,
            size(photo.width()),
            size(photo.height()),
            FilterType::Triangle,
        );
        let cards = cards.iter().map(|c| {
            let [x, y, w, h] = c.rect.map(|v| v * scale);
            let a = c.angle;
            (Rect { x, y, w, h, a }, c.stacked, c.uncertain)
        });
        Self {
            small,
            card,
            unit: card * scale,
            cards: cards.collect(),
        }
    }

    /// The sides of the cards not recognized in fans, one for each.
    fn unread_strips(&self) -> Vec<Segment> {
        let unit = self.unit;
        let mut lines = segments(&self.small, LENGTHS.start() * unit);
        lines.retain(|line| line.length <= LENGTHS.end() * unit && !self.is_known(line));
        lines.sort_by(|a, b| b.length.total_cmp(&a.length));
        let mut strips: Vec<Segment> = vec![];
        for line in &lines {
            let is_told = strips.iter().any(|strip| {
                let (along, across) = line.place_of(strip.x, strip.y);
                line.turned(strip.angle) < SAME_TURN
                    && across.abs() < STEPS.start() * unit
                    && along.abs() < STEPS.end() * unit
            });
            if !is_told && in_a_row(line, &lines, unit) >= FAN {
                strips.push(*line);
            }
        }
        strips
    }

    /// Whether a line is on a card found or on its copies.
    fn is_known(&self, line: &Segment) -> bool {
        self.cards.iter().any(|(r, copies, _)| {
            let (sin, cos) = r.a.to_radians().sin_cos();
            let (cx, cy) = r.at(0.0, 0.0);
            let (dx, dy) = (line.x - cx, line.y - cy);
            let (u, v) = ((dx * cos + dy * sin).abs(), (dy * cos - dx * sin).abs());
            let on = ON_CARD * self.unit;
            let copies = match copies {
                0 | 1 => 0.0,
                n => (COPY * (n - 1) as f32 + ON_CARD) * self.unit,
            };
            let (w, h) = (r.w / 2.0 + on, r.h / 2.0 + on);
            u < w + copies && v < h || u < w && v < h + copies
        })
    }

    /// How many cards are over or under another one.
    fn overlaps(&self) -> usize {
        let is_on = |i: usize| {
            let others = self.cards.iter().enumerate().filter(|(j, _)| *j != i);
            let (r, ..) = &self.cards[i];
            others
                .into_iter()
                .any(|(_, (o, ..))| r.overlap_turned(o) > OVERLAP)
        };
        (0..self.cards.len()).filter(|&i| is_on(i)).count()
    }

    /// Whether a light hides cards that were not recognized.
    fn has_glare(&self, strips: &[Segment]) -> bool {
        let unit = self.unit;
        let sure = self.cards.iter().filter(|(.., uncertain)| !uncertain);
        let usual: Vec<f32> = (sure.filter_map(|(r, ..)| {
            let (x, y) = r.at(0.0, 0.0);
            self.darkest(x, y, 0.4 * unit, 0.4 * unit)
        }))
        .collect();
        let usual = if usual.is_empty() { 0.0 } else { median(usual) };
        let least = WASHED_OUT.max(usual + LIGHTER);
        let washed = (strips.iter())
            .filter_map(|s| self.darkest(s.x, s.y, 0.2 * unit, 0.3 * unit))
            .filter(|&dark| dark > least)
            .count();
        washed >= LEAST_WASHED && washed as f32 >= WASHED * strips.len() as f32
            || self.reflections(strips) >= REFLECTIONS
    }

    /// How light the darkest parts around a point are.
    fn darkest(&self, x: f32, y: f32, dx: f32, dy: f32) -> Option<f32> {
        let (w, h) = self.small.dimensions();
        let range = |at: f32, by: f32, side: u32| {
            (at - by).max(0.0) as u32..((at + by).max(0.0) as u32 + 1).min(side)
        };
        let mut lights: Vec<u8> = (range(y, dy, h))
            .flat_map(|y| range(x, dx, w).map(move |x| (x, y)))
            .map(|(x, y)| self.small.get_pixel(x, y).0[0])
            .collect();
        let at = lights.len() / 12;
        (lights.len() > 50).then(|| f32::from(*lights.select_nth_unstable(at).1))
    }

    /// How large the reflections are, in cards, out of the cards recognized but among them.
    fn reflections(&self, strips: &[Segment]) -> f32 {
        let (w, h) = (self.small.width() as usize, self.small.height() as usize);
        let light = image::imageops::blur(&self.small, 1.5);
        let light = |i: usize| f32::from(light.as_raw()[i]);
        let half = self.unit / 2.0;
        let centers = (self.cards.iter().map(|(r, ..)| r.at(0.0, 0.0)))
            .chain(strips.iter().map(|s| (s.x, s.y)));
        let mut among = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for (x, y) in centers {
            among[0] = among[0].min(x - half);
            among[1] = among[1].min(y - half);
            among[2] = among[2].max(x + half);
            among[3] = among[3].max(y + half);
        }
        let is_unread = |i: usize| {
            let (x, y) = ((i % w) as f32, (i / w) as f32);
            (among[0]..among[2]).contains(&x)
                && (among[1]..among[3]).contains(&y)
                && !(self.cards.iter()).any(|(r, _, uncertain)| !uncertain && is_on(r, x, y))
        };
        let card = self.unit * self.unit / crate::rect::CARD_RATIO;
        let mut seen = vec![false; w * h];
        let mut total = 0.0;
        for start in 0..w * h {
            if seen[start] || light(start) < BRIGHT {
                continue;
            }
            seen[start] = true;
            let (mut spot, mut around, mut next) = (vec![start], vec![], 0);
            while next < spot.len() {
                let at = spot[next];
                next += 1;
                let (x, y) = (at % w, at / w);
                let beside = [
                    (x > 0).then(|| at - 1),
                    (x + 1 < w).then_some(at + 1),
                    (y > 0).then(|| at - w),
                    (y + 1 < h).then_some(at + w),
                ];
                for i in beside.into_iter().flatten() {
                    if light(i) < BRIGHT {
                        around.push((light(at) - light(i)).abs());
                    } else if !seen[i] {
                        seen[i] = true;
                        spot.push(i);
                    }
                }
            }
            let size = spot.len() as f32 / card;
            let unread = || spot.iter().filter(|&&i| is_unread(i)).count();
            if REFLECTION.contains(&size)
                && !around.is_empty()
                && median(around) < FADES
                && unread() * 5 >= spot.len() * 3
            {
                total += size;
            }
        }
        total
    }

    /// Whether the cards are smaller on a side of the photo.
    fn is_angled(&self) -> bool {
        if self.cards.len() < ANGLED_CARDS {
            return false;
        }
        let cards: Vec<[f32; 3]> = (self.cards.iter())
            .map(|(r, ..)| {
                let (x, y) = r.at(0.0, 0.0);
                [x, y, (r.w * r.h).sqrt()]
            })
            .collect();
        let mean = |i: usize| cards.iter().map(|c| c[i]).sum::<f32>() / cards.len() as f32;
        let means = [mean(0), mean(1), mean(2)];
        let with = |i: usize, j: usize| -> f32 {
            (cards.iter())
                .map(|c| (c[i] - means[i]) * (c[j] - means[j]))
                .sum()
        };
        let (xx, yy, xy) = (with(0, 0), with(1, 1), with(0, 1));
        let (xs, ys) = (with(0, 2), with(1, 2));
        let det = xx * yy - xy * xy;
        let (across, down) = match det > 0.01 * xx * yy {
            true => ((xs * yy - ys * xy) / det, (ys * xx - xs * xy) / det),
            false if xx > yy => (xs / xx, 0.0),
            false => (0.0, ys / yy.max(1.0)),
        };
        let sizes = cards
            .iter()
            .map(|c| means[2] + across * (c[0] - means[0]) + down * (c[1] - means[1]));
        let (least, most) = sizes.fold((f32::MAX, 0.0f32), |(least, most), size| {
            (least.min(size), most.max(size))
        });
        most >= ANGLED * least.max(1.0)
    }

    fn is_scattered(&self) -> bool {
        // (a card is as well laid a quarter turn further)
        let turn = |angle: f32| (angle + 45.0).rem_euclid(90.0) - 45.0;
        let usual = median(self.cards.iter().map(|(r, ..)| turn(r.a)).collect());
        let askew = self
            .cards
            .iter()
            .filter(|(r, ..)| turn(r.a - usual).abs() > ASKEW);
        askew.count() as f32 >= SCATTERED * self.cards.len() as f32
    }
}

fn is_on(r: &Rect, x: f32, y: f32) -> bool {
    let (sin, cos) = r.a.to_radians().sin_cos();
    let (cx, cy) = r.at(0.0, 0.0);
    let (dx, dy) = (x - cx, y - cy);
    (dx * cos + dy * sin).abs() <= r.w / 2.0 && (dy * cos - dx * sin).abs() <= r.h / 2.0
}

/// How many sides in a row a line is one of.
fn in_a_row(line: &Segment, lines: &[Segment], unit: f32) -> usize {
    let mut sides: Vec<f32> = (lines.iter())
        .filter(|other| line.turned(other.angle) < SAME_TURN)
        .map(|other| line.place_of(other.x, other.y))
        .filter(|(along, across)| along.abs() < BESIDE * unit && across.abs() < REACH * unit)
        .map(|(_, across)| across / unit)
        .collect();
    sides.sort_by(f32::total_cmp);
    let walk = |sides: &mut dyn Iterator<Item = f32>| {
        let (mut count, mut last) = (0, 0.0);
        for side in sides {
            if side - last > *STEPS.end() {
                break;
            }
            if side - last > *STEPS.start() {
                (count, last) = (count + 1, side);
            }
        }
        count
    };
    1 + walk(&mut sides.iter().copied()) + walk(&mut sides.iter().rev().map(|side| -side))
}

fn median(mut values: Vec<f32>) -> f32 {
    let middle = values.len() / 2;
    *values.select_nth_unstable_by(middle, f32::total_cmp).1
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Luma;
    use image::imageops::overlay;

    const CARD: (u32, u32) = (120, 168);

    fn found(x: u32, y: u32, stacked: u32) -> FoundCard {
        FoundCard {
            card_number: String::new(),
            illustration_idx: 0,
            rect: [x as f32, y as f32, CARD.0 as f32, CARD.1 as f32],
            seen: [x as f32, y as f32, CARD.0 as f32, CARD.1 as f32],
            angle: 0.0,
            amount: None,
            stacked,
            uncertain: false,
        }
    }

    /// A table with cards, each over the ones before it.
    fn table(places: &[(u32, u32)]) -> GrayImage {
        let mut photo = GrayImage::from_pixel(1000, 460, Luma([60]));
        let card = GrayImage::from_fn(CARD.0, CARD.1, |x, y| {
            let is_side = x < 5 || y < 5 || x + 5 >= CARD.0 || y + 5 >= CARD.1;
            Luma([if is_side { 200 } else { 120 }])
        });
        for &(x, y) in places {
            overlay(&mut photo, &card, x.into(), y.into());
        }
        photo
    }

    fn fan(copies: u32) -> Vec<(u32, u32)> {
        (0..copies).map(|i| (40 + i * 30, 30)).collect()
    }

    #[test]
    fn nothing_is_told_when_all_the_cards_are_found() {
        let row: Vec<_> = (0..6).map(|i| (40 + i * 150, 240)).collect();
        let cards: Vec<_> = row.iter().map(|&(x, y)| found(x, y, 1)).collect();
        assert_eq!(problems(&table(&row), &cards, &[], &[]), []);
        // also the copies of a fan
        assert_eq!(
            problems(&table(&fan(4)), &[found(130, 30, 4)], &[], &[]),
            []
        );
    }

    #[test]
    fn a_fan_that_is_not_recognized_is_told() {
        let mut places = fan(24);
        places.push((40, 240));
        let told = problems(&table(&places), &[found(40, 240, 1)], &[], &[]);
        assert_eq!(told, [Problem::Overlapping]);
    }

    #[test]
    fn a_known_problem_is_told_once_with_the_others() {
        // far fewer pixels for each card
        let small = |i: u32| FoundCard {
            rect: [i as f32 * 60.0, 20.0, 50.0, 70.0],
            ..found(0, 0, 1)
        };
        let cards: Vec<_> = (0..6).map(small).collect();
        let known = [Problem::Glare, Problem::Glare];
        assert_eq!(
            problems(&table(&[]), &cards, &known, &[Problem::Blurry]),
            [Problem::Glare, Problem::Blurry, Problem::Small]
        );
        assert_eq!(problems(&table(&[]), &cards, &[], &[]), []);
    }

    #[test]
    fn a_doubt_or_a_place_missed_among_many_cards_is_not_a_problem() {
        let row: Vec<_> = (0..6).map(|i| (40 + i * 150, 240)).collect();
        let cards: Vec<_> = row.iter().map(|&(x, y)| found(x, y, 1)).collect();
        assert_eq!(problems(&table(&row), &cards, &[], &[Problem::Glare]), []);
        let many: Vec<_> = cards.iter().cycle().take(60).cloned().collect();
        assert_eq!(
            problems(&table(&row), &cards, &[Problem::Glare], &[]),
            [Problem::Glare]
        );
        let told = problems(&table(&row), &many, &[Problem::Glare], &[]);
        assert!(!told.contains(&Problem::Glare));
    }

    #[test]
    fn cards_from_an_angle_and_turned_different_ways() {
        let card = |i: u32, w: f32, angle: f32| FoundCard {
            rect: [40.0 + i as f32 * 150.0, 40.0, w, w * 1.4],
            angle,
            ..found(0, 0, 1)
        };
        let known = [Problem::Blurry];
        let angled: Vec<_> = (0..6)
            .map(|i| card(i, 120.0 + 12.0 * i as f32, 0.0))
            .collect();
        assert_eq!(
            problems(&table(&[]), &angled, &known, &[]),
            [Problem::Blurry, Problem::Angled]
        );
        let scattered: Vec<_> = (0..6)
            .map(|i| card(i, 120.0, 25.0 * (i % 3) as f32))
            .collect();
        assert_eq!(
            problems(&table(&[]), &scattered, &known, &[]),
            [Problem::Blurry, Problem::Scattered]
        );
    }
}
