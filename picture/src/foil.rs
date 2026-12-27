//! Recovery of the cards of a photo that shine too much to look like their illustration (foils,
//! glare on a sleeve), by the fingerprint of the whole card (see [`crate::whole`]).
//!
//! The fingerprint tells the cards apart very well, but only where the card is exactly. The
//! rectangles that were not cards, and windows of the size of the cards found with lines around
//! them, are first screened by the bits of their fingerprint. The closest ones are then moved,
//! turned, and resized to where they look the most like one of the cards they could be.
//!
//! The cards found before that are uncertain are also looked at this way: they are certain, or not
//! cards, when their fingerprint tells so.

use crate::covered::View;
use crate::field::Fields;
use crate::grid::{art_scan_windows, median_size};
use crate::matcher::{ACCEPT, Found, Matcher};
use crate::rect::{CARD_RATIO, Rect};
use crate::shingles::center_dist;
use crate::whole::{Bits, Illustration, Whole};
use std::collections::HashSet;
use std::sync::Arc;

/// The windows of the size of the cards (the ones turned more are looked for before, see
/// [`crate::askew`]): the step in card sizes, and at most this many windows.
const SCAN: (f32, f32) = (0.05, 12000.0);
/// The scans only have windows out of the picture by up to 0.15 of their width: the ones further
/// out, and the step between them (in card sizes).
const FURTHER_OUT: [f32; 2] = [0.20, 0.25];
const OUT_STEP: f32 = 0.05;
/// Cards this much taller or wider than usual are likely seen from an angle: the others can be of
/// the usual shape.
const OTHER_SHAPE: f32 = 1.06;
/// With this many cards, the others are about as large (from and up to these times their width).
const MANY: usize = 3;
const SIZES: std::ops::Range<f32> = 0.62..1.6;
/// Two sizes closer than this are the same.
const SAME_SIZE: f32 = 0.03;
/// How much of its sides must be on lines for a window to be screened (from 0 to 4), and to be
/// screened again exactly on them.
const ON_LINES: f32 = 2.2;
const ALL_ON_LINES: f32 = 3.2;
/// How certain a window must be of a card to be tried, and by its faster fingerprint.
pub(crate) const SCREENED: f32 = 6.5;
pub(crate) const ABOUT_SCREENED: f32 = 5.5;
/// The windows screened at a step, and the ones tried at most.
const CHUNK: usize = 250;
const TRIES: usize = 120;
/// For a card alone: it looks much more like itself than anything else around it.
const ALONE_TRIES: usize = 10;
/// Windows closer than this (in card widths) are on the same card.
const SAME_PLACE: f32 = 0.1;
/// The windows tried on a card, at most.
const PER_PLACE: usize = 3;
/// A window is on a card found when it overlaps it more than this.
const ON_CARD: f32 = 0.3;
/// The same for a card (the ones of a pile can be under each other a bit).
const STILL_ON_CARD: f32 = 0.45;
/// An uncertain card this much on a certain one is likely its copies.
const ON_COPIES: f32 = 0.15;

/// The illustrations that a window could be.
const COULD_BE: usize = 12;
/// The steps a window is moved by, the first ones with the faster fingerprint. The windows that
/// are not cards (nearly all of them) are mostly told after a few moves.
const STEPS: [Step; 3] = [
    Step {
        by: 0.03,
        least: [0.0, 8.0, 9.0],
    },
    Step {
        by: 0.015,
        least: [9.9, 11.2, 11.3],
    },
    Step {
        by: 0.0075,
        least: [0.0, 0.0, 11.0],
    },
];
/// The least score of the windows tried.
pub(crate) const LEAST_SCORE: f32 = 7.8;
/// How much more certain it can still be after all the moves of a step are tried once.
const MORE: f32 = 1.0;
/// How many steps of each length at most, and how much a window is turned for a step of a card
/// width, in degrees.
const MOVES: usize = 10;
const TURN: f32 = 60.0;
/// How much the sides of a card seen from an angle can lean.
const LEAN: f32 = 0.1;
/// The width of a card over its height, seen from a bit of an angle.
const RATIOS: std::ops::RangeInclusive<f32> = 0.6..=0.84;

/// How a card must look like (see [`Look`]): how certain it is, how much more than for any other
/// card, and how much of its sides are on lines.
const SURE: [(f32, f32, f32); 2] = [
    (12.5, 5.2, 1.5),
    // (the support cards have much in common)
    (16.0, 3.0, 3.5),
];
/// The same for an uncertain one.
const LIKELY: [(f32, f32, f32); 3] = [(11.0, 5.5, 3.0), (11.5, 4.5, 3.3), (13.0, 4.0, 3.5)];
/// The same when two artworks of the card are the closest ones.
const LIKELY_AGAIN: [(f32, f32, f32); 1] = [(12.0, 3.8, 2.0)];

/// How much more like it than like the others an uncertain card found before must be.
const UNCERTAIN: f32 = 1.5;
/// A card found by its artwork alone, or one that is uncertain, with less than this of its sides on
/// lines is not one when it is not this much more like it than like the others.
const NO_LINES: f32 = 1.8;
const UNLIKE: f32 = 1.9;
/// A card can be under another one when it overlaps it more than this.
const UNDER: f32 = 0.15;
/// With this many different bits at most, two cards are the same with another color.
const SAME: u32 = 150;

/// How a window is moved to where it looks the most like a card.
#[derive(Debug, Clone, Copy)]
struct Step {
    /// in card widths
    by: f32,
    /// how certain it must be before, after it is moved once each way, and after all the moves
    least: [f32; 3],
}

/// A window that could be a card.
#[derive(Debug, Clone, Copy)]
struct Window {
    rect: Rect,
    /// how certain it is of the closest card, and how much more than of the others
    score: f32,
    card: usize,
}

/// What a window looks like.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Look {
    pub rect: Rect,
    entry: usize,
    certainty: f32,
    /// how much more certain it is than any other card
    margin: f32,
    /// another artwork of the card is the next closest one
    again: bool,
}

impl Look {
    pub(crate) fn is_sure(&self, view: &View) -> bool {
        self.is(view, &SURE)
    }

    fn is(&self, view: &View, like: &[(f32, f32, f32)]) -> bool {
        let sides: f32 = view.edges.sides(&self.rect).iter().sum();
        (like.iter()).any(|&(certainty, margin, on_lines)| {
            self.certainty >= certainty && self.margin >= margin && sides >= on_lines
        })
    }

    /// It is likely the card, but not surely.
    pub(crate) fn is_likely(&self, view: &View) -> bool {
        self.is(view, &LIKELY) || self.again && self.is(view, &LIKELY_AGAIN)
    }

    /// The card found, with the colors that tell apart the ones with the same artwork.
    pub(crate) fn found(&self, view: &View, sure: bool) -> Found {
        let (entry, ambiguous) =
            (view.matcher).disambiguate_entry(view.integral, &self.rect, self.entry);
        Found {
            rect: self.rect,
            dist: ACCEPT,
            entry,
            second: ACCEPT,
            uncertain: ambiguous || !sure,
            shingled: false,
            covered: None,
            copies: 0,
            under: false,
            beside: None,
            stack: None,
        }
    }
}

/// Stepwise search of the cards that shine: some windows, or a try, per step.
pub(crate) struct Foils {
    illustrations: Arc<Vec<Illustration>>,
    /// the cards found before to look at again
    uncertain: Vec<usize>,
    /// the ones without lines around them
    without_lines: Vec<usize>,
    /// the size of the picture, if windows are still to be made across it
    picture: Option<(f32, f32)>,
    /// the windows to screen, and the next one
    windows: Vec<Rect>,
    next: usize,
    fields: Fields,
    /// the ones that could be cards, then the ones to try (the last first)
    tries: Vec<Window>,
    screened: bool,
    /// the windows moved to the lines around them
    snapped: HashSet<[i32; 5]>,
    /// for a card alone: only certain ones are kept
    alone: bool,
}

impl Foils {
    /// From the rectangles that were not cards.
    pub(crate) fn new(
        matcher: &Matcher,
        found: &[Found],
        rejected: Vec<Rect>,
        picture: (f32, f32),
    ) -> Self {
        let mut foils = Self {
            illustrations: matcher.wholes(),
            uncertain: (0..found.len())
                .filter(|&i| {
                    let f = &found[i];
                    f.uncertain && f.covered.is_none() && !f.shingled
                })
                .collect(),
            without_lines: (0..found.len())
                .filter(|&i| {
                    let f = &found[i];
                    // (the other steps look at more than the artwork)
                    !f.shingled && (f.dist != ACCEPT || f.uncertain)
                })
                .collect(),
            picture: Some(picture),
            windows: rejected,
            next: 0,
            fields: Fields::default(),
            tries: vec![],
            screened: false,
            snapped: HashSet::new(),
            alone: false,
        };
        foils.scan(found);
        foils
    }

    /// For a card alone, from these windows only.
    pub(crate) fn alone(matcher: &Matcher, windows: Vec<Rect>) -> Self {
        Self {
            picture: None,
            alone: true,
            ..Self::new(matcher, &[], windows, (0.0, 0.0))
        }
    }

    /// Adds the windows of the size of the cards found, if there are some.
    fn scan(&mut self, found: &[Found]) {
        if found.is_empty() {
            return;
        }
        let (cw, ch) = median_size(found);
        let mut sizes = vec![(cw, ch)];
        // (far from the usual one, the shape is likely not the same for all the cards)
        let usual = cw / CARD_RATIO;
        if (usual / ch).max(ch / usual) > OTHER_SHAPE {
            sizes.push((cw, usual));
        }
        let Some((w, h)) = self.picture.take() else {
            return;
        };
        if found.len() >= MANY {
            self.windows.retain(|r| SIZES.contains(&(r.w / cw)));
        }
        let first = self.windows.len();
        for size in sizes {
            let (step, most) = SCAN;
            (self.windows).extend(art_scan_windows(size, w, h, 0.0, step, most));
            self.windows.extend(further_out(size, w, h));
        }
        // (from an angle, the cards are about as large as the closest one)
        let sure: Vec<Rect> = (found.iter())
            .filter(|f| !f.uncertain && f.covered.is_none())
            .map(|f| f.rect)
            .collect();
        let near = |r: &Rect| {
            let far = |a: &&Rect| center_dist(a, r);
            let closest = (sure.iter()).min_by(|a, b| far(a).total_cmp(&far(b)))?;
            let (w, h) = (closest.w, closest.h);
            let same = (w / r.w - 1.0).abs().max((h / r.h - 1.0).abs()) < SAME_SIZE;
            (!same && SIZES.contains(&(w / cw))).then(|| Rect {
                x: r.x + (r.w - w) / 2.0,
                y: r.y + (r.h - h) / 2.0,
                w,
                h,
                a: r.a,
            })
        };
        let scanned = &self.windows[first..];
        let near: Vec<Rect> = scanned
            .iter()
            .filter(|r| (r.w, r.h) == (cw, ch))
            .filter_map(near)
            .collect();
        self.windows.extend(near);
        // (the ones of the same size together: see [`Fields`])
        self.windows[first..].sort_by(|a, b| {
            let by = |size: fn(&Rect) -> f32| size(a).total_cmp(&size(b));
            by(|r| r.w).then(by(|r| r.h)).then(by(|r| r.a))
        });
    }

    /// The windows tried, at most.
    fn most(&self) -> usize {
        if self.alone { ALONE_TRIES } else { TRIES }
    }

    pub(crate) fn progress(&self) -> f32 {
        let part = |next: usize, len: usize| next as f32 / len.max(1) as f32;
        if self.screened {
            1.0 - 0.3 * part(self.tries.len(), self.most())
        } else {
            0.7 * part(self.next, self.windows.len())
        }
    }

    /// Does a step, adding to the cards found. Returns `true` when it is done.
    pub(crate) fn step(&mut self, view: &View, found: &mut Vec<Found>) -> bool {
        if let Some(i) = self.without_lines.pop() {
            let sides: f32 = view.edges.sides(&found[i].rect).iter().sum();
            if sides < NO_LINES && !self.could_be(view, &found[i], UNLIKE) {
                found.remove(i);
                self.uncertain.retain(|&j| j != i);
                for j in self.uncertain.iter_mut().filter(|j| **j > i) {
                    *j -= 1;
                }
            }
            return false;
        }
        if let Some(i) = self.uncertain.pop() {
            if let Some(look) = (self.recognize(view, found[i].rect)).filter(|l| l.is(view, &SURE))
            {
                found[i] = look.found(view, true);
            } else if !is_under(found, i) && !self.could_be(view, &found[i], UNCERTAIN) {
                found.remove(i);
            }
            return false;
        }
        if !self.screened {
            let end = (self.next + CHUNK).min(self.windows.len());
            for i in self.next..end {
                self.screen(view, found, self.windows[i]);
            }
            self.next = end;
            if end == self.windows.len() {
                self.screened = true;
                self.tries = best_apart(std::mem::take(&mut self.tries), self.most());
            }
            return false;
        }
        if let Some(Window { rect: window, .. }) = self.tries.pop() {
            if !is_on_card(found, &window, true, ON_CARD)
                && let Some(look) = self.recognize(view, window)
            {
                let sure = look.is(view, &SURE);
                if (sure || !self.alone && look.is_likely(view))
                    && !is_on_card(found, &look.rect, sure, STILL_ON_CARD)
                {
                    if sure {
                        // the uncertain ones there are not cards (the strips of the copies of a card
                        // can also look like one)
                        found.retain(|f| {
                            let most = if f.covered.is_some() {
                                ON_COPIES
                            } else {
                                ON_CARD
                            };
                            !f.uncertain || f.rect.overlap(&look.rect) < most
                        });
                    }
                    found.push(look.found(view, sure));
                }
            }
            return false;
        }
        // (the first cards found show the size of the others)
        if self.picture.is_none() || found.is_empty() {
            return true;
        }
        self.windows.clear();
        self.scan(found);
        (self.next, self.screened) = (0, false);
        false
    }

    /// Compares a window with the illustrations.
    fn screen(&mut self, view: &View, found: &[Found], window: Rect) {
        if is_on_card(found, &window, true, ON_CARD) {
            return;
        }
        let sides = view.edges.about_sides(&window).iter().sum::<f32>();
        if sides < ON_LINES {
            return;
        }
        self.screen_at(view, window);
        // (exactly on the lines too, when they are all around)
        if sides >= ALL_ON_LINES {
            let snapped = view.edges.snap(&window);
            let place = [snapped.x, snapped.y, snapped.w, snapped.h, snapped.a * 2.0];
            if RATIOS.contains(&(snapped.w / snapped.h))
                && self.snapped.insert(place.map(|v| (v / 2.0).round() as i32))
            {
                self.screen_at(view, snapped);
            }
        }
    }

    fn screen_at(&mut self, view: &View, window: Rect) {
        // (about, then precisely)
        let (about, window) = Whole::about_window(&mut self.fields, view.integral, &window);
        if self.closest(&about.bits()).0 < ABOUT_SCREENED {
            return;
        }
        let (certainty, other, card) = self.closest(&Whole::new(view.integral, &window).bits());
        // (the support cards have much in common: a text can look like many of them)
        let score = 2.0 * certainty - other;
        if certainty >= SCREENED && score >= LEAST_SCORE {
            self.tries.push(Window {
                rect: window,
                score,
                card,
            });
        }
    }

    /// How certain the closest card is, and the closest other one, by their bits, with the card.
    pub(crate) fn closest(&self, bits: &Bits) -> (f32, f32, usize) {
        let (mut closest, mut card, mut other) = (u32::MAX, usize::MAX, u32::MAX);
        for illustration in self.illustrations.iter() {
            let different = bits.different(&illustration.bits);
            if different < closest {
                if illustration.card != card {
                    (card, other) = (illustration.card, closest);
                }
                closest = different;
            } else if different < other && illustration.card != card {
                other = different;
            }
        }
        (Bits::certainty(closest), Bits::certainty(other), card)
    }

    /// What a window looks like the most, where it does.
    pub(crate) fn recognize(&self, view: &View, window: Rect) -> Option<Look> {
        let whole = Whole::new(view.integral, &window);
        let certainties = (self.illustrations.iter().enumerate())
            .map(|(i, illustration)| (whole.certainty(&illustration.bits), i));
        let mut could_be: Vec<(f32, usize)> = certainties.collect();
        could_be.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        could_be.truncate(COULD_BE);
        let could_be: Vec<usize> = could_be.into_iter().map(|(_, i)| i).collect();
        self.fit(view, window, &could_be, STEPS)
    }

    /// Whether a card looks this much more like it than like the others.
    fn could_be(&self, view: &View, found: &Found, more: f32) -> bool {
        let Some(card) = (self.illustrations.iter()).find(|other| other.entry == found.entry)
        else {
            return true;
        };
        let of_card: Vec<usize> = (0..self.illustrations.len())
            .filter(|&i| self.illustrations[i].card == card.card)
            .collect();
        (self.fit(
            view,
            found.rect,
            &of_card,
            STEPS.map(|step| Step {
                least: [0.0; 3],
                ..step
            }),
        ))
        .is_some_and(|look| look.margin >= more)
    }

    /// Moves a window to where it looks the most like one of some illustrations, if it looks enough
    /// like one after each of the steps.
    fn fit(
        &self,
        view: &View,
        window: Rect,
        illustrations: &[usize],
        steps: [Step; 3],
    ) -> Option<Look> {
        // (the certainty, and the illustration)
        let look = |(r, lean): (Rect, f32), about: bool| {
            let whole = if about {
                Whole::about(view.integral, &r)
            } else {
                Whole::leaning(view.integral, &r, lean)
            };
            (illustrations.iter())
                .map(|&i| (whole.certainty(&self.illustrations[i].bits), i, (r, lean)))
                .max_by(|a, b| a.0.total_cmp(&b.0))
        };
        let mut best = look((window, 0.0), true)?;
        for (i, Step { by, least }) in steps.into_iter().enumerate() {
            if i == 1 {
                best = look(best.2, false)?;
            }
            let [before, once, after] = least;
            if best.0 < before {
                return None;
            }
            // (the ways it was moved since it looked more like one: there is no need to again)
            let mut tried = 0;
            for round in 0..MOVES {
                for k in 0..MOVED {
                    tried += 1;
                    if tried > MOVED {
                        break;
                    }
                    let (r, lean) = moved(best.2, by, k);
                    // (about where it is at first)
                    if !RATIOS.contains(&(r.w / r.h)) || lean.abs() > LEAN || i == 0 && lean != 0.0
                    {
                        continue;
                    }
                    if let Some(next) = look((r, lean), i == 0)
                        && next.0 > best.0 + 0.02
                    {
                        best = next;
                        tried = 0;
                    }
                }
                if round == 0 && best.0 < once {
                    return None;
                }
                if tried >= MOVED || best.0 < after - MORE {
                    break;
                }
            }
            if best.0 < after {
                return None;
            }
        }
        let (certainty, i, (rect, lean)) = best;
        let Illustration {
            bits, entry, card, ..
        } = &self.illustrations[i];
        let whole = Whole::leaning(view.integral, &rect, lean);
        // (the cheers only have another color)
        let other = (self.illustrations.iter())
            .filter(|other| other.card != *card && other.bits.different(bits) > SAME)
            .map(|other| whole.certainty(&other.bits))
            .fold(0.0, f32::max);
        let again = (self.illustrations.iter())
            .filter(|again| again.card == *card && again.bits.different(bits) > SAME)
            .any(|again| whole.certainty(&again.bits) > other);
        Some(Look {
            rect,
            entry: *entry,
            certainty,
            margin: certainty - other,
            again,
        })
    }
}

/// The windows of a size for the cards cut off by the left or right side of the picture.
fn further_out((w, h): (f32, f32), width: f32, height: f32) -> impl Iterator<Item = Rect> {
    let rows = ((height / h - 1.0).max(0.0) / OUT_STEP) as usize;
    (0..=rows).flat_map(move |row| {
        let y = row as f32 * OUT_STEP * h;
        (FURTHER_OUT.iter())
            .flat_map(move |out| [-w * out, width - w * (1.0 - out)])
            .map(move |x| Rect::upright(x, y, w, h))
    })
}

/// The ways to move a rectangle, see [`moved`].
const MOVED: usize = 22;

/// A rectangle with sides that lean, moved, resized, turned, or leaning more by a step (in card
/// widths), the `k`th way.
fn moved((r, lean): (Rect, f32), step: f32, k: usize) -> (Rect, f32) {
    let s = if k.is_multiple_of(2) { 1.0 } else { -1.0 } * step * r.w;
    let (dx, dy, dw, dh, turn, more) = match k / 2 {
        0 => (s, 0.0, 0.0, 0.0, 0.0, 0.0),
        1 => (0.0, s, 0.0, 0.0, 0.0, 0.0),
        2 => (0.0, 0.0, s, s / CARD_RATIO, 0.0, 0.0),
        3 => (0.0, 0.0, s, 0.0, 0.0, 0.0),
        4 => (0.0, 0.0, 0.0, s, 0.0, 0.0),
        // (a side alone)
        5 => (s / 2.0, 0.0, s, 0.0, 0.0, 0.0),
        6 => (-s / 2.0, 0.0, s, 0.0, 0.0, 0.0),
        7 => (0.0, s / 2.0, 0.0, s, 0.0, 0.0),
        8 => (0.0, -s / 2.0, 0.0, s, 0.0, 0.0),
        9 => (0.0, 0.0, 0.0, 0.0, s / r.w * TURN, 0.0),
        // (as far at the top and at the bottom as the other moves)
        _ => (0.0, 0.0, 0.0, 0.0, 0.0, 2.0 * s / r.h),
    };
    let rect = Rect {
        x: r.x + dx - dw / 2.0,
        y: r.y + dy - dh / 2.0,
        w: r.w + dw,
        h: r.h + dh,
        a: r.a + turn,
    };
    (rect, lean + more)
}

/// A window is on a card found, or on what can be seen of it, more than `most`.
fn is_on_card(found: &[Found], r: &Rect, only_sure: bool, most: f32) -> bool {
    (found.iter())
        .filter(|f| !only_sure || !f.uncertain)
        .any(|f| f.covered.unwrap_or(f.rect).overlap(r) > most)
}

/// Whether a card is partly on others: it can't be seen as a whole.
fn is_under(found: &[Found], i: usize) -> bool {
    let on = |other: &Found| other.rect.overlap(&found[i].rect) > UNDER;
    (found.iter().enumerate()).any(|(j, other)| j != i && on(other))
}

/// The windows to try, without the near identical ones, the best last.
fn best_apart(mut windows: Vec<Window>, most: usize) -> Vec<Window> {
    windows.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Window> = vec![];
    for window in windows {
        let r = &window.rect;
        let same = |k: &&Window| {
            (k.rect.x - r.x).hypot(k.rect.y - r.y) < SAME_PLACE * r.w
                && (0.85..1.18).contains(&(k.rect.w / r.w))
        };
        // (a bit off a card, another one can be closer)
        let mut near = kept.iter().filter(same);
        if near.clone().count() < PER_PLACE && near.all(|k| k.card != window.card) {
            kept.push(window);
        }
        if kept.len() >= most {
            break;
        }
    }
    kept.reverse();
    kept
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::edges::Edges;
    use crate::integral::Integral;
    use crate::matcher::tests::{blocks, hash_from_bits, make_entry, matcher_of};
    use hocg_fan_sim_assets_model::CardRarity;
    use image::{Rgb, RgbImage};

    pub(crate) const CARD: Rect = Rect::upright(83.0, 61.0, 120.0, 168.0);

    /// A card on a table, under a light of all the colors across it.
    pub(crate) fn shining(card: &RgbImage) -> RgbImage {
        RgbImage::from_fn(300, 290, |x, y| {
            let (u, v) = (x as f32 - CARD.x, y as f32 - CARD.y);
            if !(0.0..CARD.w).contains(&u) || !(0.0..CARD.h).contains(&v) {
                return Rgb([30; 3]);
            }
            let Rgb(card) = card.get_pixel(u as u32, v as u32);
            let shine = |phase: f32| 90.0 * (1.0 + ((u + v) / 14.0 + phase).sin());
            let shine = [shine(0.0), shine(2.1), shine(4.2)];
            Rgb(std::array::from_fn(|c| {
                (card[c] as f32 * 0.4 + 20.0 + shine[c] * 0.5) as u8
            }))
        })
    }

    fn found_in(img: &RgbImage, cards: &[RgbImage]) -> Vec<Found> {
        let entries = (1..=cards.len()).map(|i| {
            let hash = hash_from_bits(i);
            make_entry(&format!("hBP01-00{i}"), 0, CardRarity::Common, hash)
        });
        let matcher = matcher_of(entries.collect(), cards);
        let (edges, integral) = (Edges::new(img), Integral::new(img));
        let view = View {
            edges: &edges,
            integral: &integral,
            matcher: &matcher,
        };
        // a rectangle that was not a card, a bit off
        let near = Rect {
            x: CARD.x + 3.0,
            y: CARD.y - 2.0,
            ..CARD
        };
        let mut found = vec![];
        let mut foils = Foils::new(&matcher, &found, vec![near], (300.0, 290.0));
        while !foils.step(&view, &mut found) {}
        found
    }

    #[test]
    fn a_card_that_shines_is_found() {
        let cards: Vec<RgbImage> = (1..6).map(|seed| blocks(120, 168, seed)).collect();
        let found = found_in(&shining(&cards[2]), &cards);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].entry, 2);
        assert!(found[0].rect.iou(&CARD) > 0.9, "{:?}", found[0].rect);
    }

    #[test]
    fn a_card_alone_that_shines_is_found() {
        let cards: Vec<RgbImage> = (1..6).map(|seed| blocks(120, 168, seed)).collect();
        let entries = (1..=cards.len()).map(|i| {
            let hash = hash_from_bits(i);
            make_entry(&format!("hBP01-00{i}"), 0, CardRarity::Common, hash)
        });
        let matcher = matcher_of(entries.collect(), &cards);
        let found_in = |card: &RgbImage| {
            let mut search = crate::search::Search::new(shining(card));
            while !search.step(&matcher) && !search.is_waiting() {}
            search.found().to_vec()
        };
        let found = found_in(&cards[2]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].entry, 2);
        assert!(found[0].rect.iou(&CARD) > 0.9, "{:?}", found[0].rect);
        assert!(found_in(&blocks(120, 168, 9)).is_empty());
    }

    #[test]
    fn something_else_that_shines_is_not_a_card() {
        let cards: Vec<RgbImage> = (1..6).map(|seed| blocks(120, 168, seed)).collect();
        assert!(found_in(&shining(&blocks(120, 168, 9)), &cards).is_empty());
        assert!(found_in(&shining(&RgbImage::new(120, 168)), &cards).is_empty());
    }

    #[test]
    fn windows_of_the_same_card_are_tried_once() {
        let window = |x: f32, score: f32, card: usize| Window {
            rect: Rect::upright(x, 0.0, 100.0, 140.0),
            score,
            card,
        };
        let windows = vec![
            window(0.0, 8.0, 1),
            window(4.0, 9.0, 1),
            window(2.0, 7.0, 2),
            window(50.0, 6.0, 1),
        ];
        // (the best last)
        let tries: Vec<f32> = best_apart(windows, TRIES).iter().map(|w| w.score).collect();
        assert_eq!(tries, [6.0, 7.0, 9.0]);
    }
}
