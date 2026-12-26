//! Recovery of shingled cards: the rows and grids of cards that overlap.
//!
//! Players show all the cards of a deck in a tight grid, or in long fanned rows: only the last
//! card of a row can be seen entirely, and a strip of the others, next to the card over them
//! (and over the row below). The hash of a whole card can't match, but the cells of its artwork
//! that can be seen are compared with the same ones of the illustrations (see
//! [`crate::partial`]).
//!
//! A row is walked from the card on top, a card at a time. Cards laid by hand are not evenly
//! spaced, and the rows of a photo drift and shrink: each card is looked for in all the places
//! it can be under the one before it, by the lines of its side and by its artwork. The whole row
//! is then recognized again together: the copies of a card are laid side by side, so a card that
//! can't be told for sure alone (foils, glare) can be with the ones next to it. It is never only
//! a copy of them: what can be seen of it must look like the card.
//!
//! The stacks of copies of a card, a bit fanned, also overlap (see [`crate::stacks`]). Only a
//! row of different cards that overlap shows that the cards are shingled.

use crate::edges::Edges;
use crate::grid::median_size;
use crate::integral::Integral;
use crate::matcher::{ACCEPT, Found, Matcher};
use crate::partial::{Artworks, Partial, Ranked, Seen};
use crate::rect::{CARD_RATIO, Rect};
use crate::whole::{Illustration, Part};
use hocg_fan_sim_assets_model::art_hash::{SAMPLES, WINDOW};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// About how many steps it takes to walk the rows of a picture (for its progress).
const USUAL_STEPS: f32 = 85.0;

/// The sleeve around a card, in card widths: it hides a bit more of the card under it.
const SLEEVE: f32 = 0.045;
/// How far from the card over it a card can be, in card widths.
const STEPS: (f32, f32) = (0.18, 1.0);
/// Two cards closer than this overlap, in card widths.
const OVERLAP: f32 = 0.95;
/// The cells of the artwork that must be seen to look for a card, and to tell it alone.
const MIN_CELLS: usize = 6;
const SURE_CELLS: usize = 10;
/// How certain a card is when it can be told alone, and how much more than any other one.
const SURE: f32 = 8.0;
const SURE_MARGIN: f32 = 2.0;
/// The same with all that can be seen of it, not only its artwork (both are added).
const SURE_WITH_ALL: f32 = 12.5;
const ALL_MARGIN: f32 = 2.5;
/// How certain its artwork must be then, and the one of the other cards it could be.
const LEAST: f32 = 4.0;
const COULD_BE: f32 = 3.0;
/// The cards compared at all the places.
const CLOSEST: usize = 8;
/// How certain all that can be seen of a card must be, and how much less than any other card.
/// (the second one when its artwork is only like the main direction of the lines)
const ALL_OF_LINES: f32 = 5.9;
const ALL: f32 = 5.0;
const ALMOST: f32 = 0.5;
/// How much less certain it can be than its artwork: what hides one doesn't hide only the other.
const LESS_THAN_ARTWORK: f32 = 2.2;
/// How certain a card must be with the ones next to it.
const LIKELY: f32 = 4.5;
/// How certain it must be then not to be marked as uncertain.
const CERTAIN: f32 = 6.5;
/// How likely it must be, among the other cards.
const LIKELIHOOD: f32 = 0.9;
/// How much more certain the copies of a card must be than any other card, on average.
const RUN_MARGIN: f32 = 0.8;
/// How far a card can be from where the lines place it, in card widths.
const NEAR: f32 = 0.12;
/// The different cards of a row that overlap, and all of them, to show the cards are shingled.
const MIN_DIFFERENT: usize = 3;
const MIN_ROW: usize = 3;
/// A card alone after this many unknown ones of a row is not one.
const FAR: usize = 8;
/// How much of a card next to the one over it tells there is nothing between them, in card widths,
/// and how certain it must be of it.
const NEXT_TO: f32 = 0.16;
const SEEN_NEXT_TO: f32 = 3.5;
/// The most that can be between its artwork and the other card.
const FRAME: f32 = 0.1;
/// A step this much longer than the short ones of a row can be over some cards.
const LONGER: f32 = 1.4;
/// A step between two different cards (in card widths) that isn't over any copy.
const TIGHT: f32 = 0.4;
/// How much of the side of a card its line must be on, at least.
const MIN_LINE: f32 = 0.7;
/// The smallest cards looked for, in pixels.
const MIN_WIDTH: f32 = 40.0;
/// How much what can be seen of an uncertain copy at the end of a stack must look like the same
/// part of the card on top (from -1 to 1): the table between two stacks looks like any card.
const LIKE_TOP: f32 = 0.4;
/// The same for a copy next to a card that can be seen whole, to be sure that it is one.
const LIKE_WHOLE: f32 = 0.85;
/// How certain the artwork of a card must be, with all its cells, to tell that nothing is over it.
const SEEN_WHOLE: f32 = 14.0;
const ALL_CELLS: usize = 48;
/// How far a card of a row can be from the same one found before.
const SAME_PLACE: f32 = 0.1;
/// The most copies of a card that are followed.
const MOST_COPIES: usize = 19;

/// Where a card looks like some artwork.
#[derive(Debug, Clone, Copy)]
struct Look {
    card: usize,
    /// the entry of its closest artwork
    entry: usize,
    certainty: f32,
    /// the certainty, with how much the lines look like a card there
    score: f32,
    rect: Rect,
    /// the cells of the artwork that can be seen
    cells: usize,
}

/// A card of a row.
#[derive(Debug, Clone)]
struct Cell {
    rect: Rect,
    /// what it hides, with its sleeve
    hides: Rect,
    /// what it looks like, the closest first
    looks: Vec<Look>,
    /// it was found before
    found: bool,
    /// it is known, and it is without the cards next to it
    sure: bool,
    alone: bool,
    /// all that can be seen of it looks like it
    all: bool,
    /// it looks a bit like a card
    like: bool,
    /// its side is on a line
    placed: bool,
    uncertain: bool,
}

/// What the cards of a row are looked for in.
struct View<'a> {
    edges: &'a Edges,
    integral: &'a Integral,
    artworks: &'a Artworks,
    wholes: &'a [Illustration],
    w: f32,
    h: f32,
    /// the size of the cards, and how much larger or smaller one can be
    cw: f32,
    ch: f32,
    slack: f32,
    /// the side of the cards that can be seen: `-1` for the left one
    dir: f32,
    /// the cards are cheers (they are not laid with the other cards)
    cheers: bool,
}

/// What can be seen of the artworks at some places under the same rectangles: several cards are
/// moved over the same ones.
struct Parts<'a> {
    over: &'a [Rect],
    parts: RefCell<HashMap<[u32; 3], Option<Rc<Partial>>>>,
}

impl<'a> Parts<'a> {
    fn new(over: &'a [Rect]) -> Self {
        Self {
            over,
            parts: RefCell::default(),
        }
    }

    fn get(&self, view: &View, r: &Rect) -> Option<Rc<Partial>> {
        // (they are all upright, with the same shape)
        let place = [r.x, r.y, r.w].map(f32::to_bits);
        let mut parts = self.parts.borrow_mut();
        let part = parts.entry(place);
        part.or_insert_with(|| view.part(r, self.over).map(Rc::new))
            .clone()
    }
}

/// Stepwise recovery of the shingled cards: a card per step.
pub(crate) struct Shingles {
    /// the width of the cards found
    cw: f32,
    ch: f32,
    dir: f32,
    /// the cards found, by row, the lowest one first
    starts: Vec<Vec<usize>>,
    /// the next row to start from
    next: usize,
    /// the steps done
    steps: usize,
    /// the row being walked, and the width of its cards (the rows of a photo are not all as
    /// large)
    row: Vec<Cell>,
    row_cw: f32,
    cheers: bool,
    /// the rows walked, the lowest one first
    rows: Vec<Vec<Cell>>,
    /// the rows over which another one was looked for (the height of their first card)
    scanned: Vec<f32>,
    /// the same without any card of it that can be told alone, when the others are known
    guessed: Vec<f32>,
}

impl View<'_> {
    /// The side of a card that can be seen.
    fn side(&self, r: &Rect) -> f32 {
        if self.dir < 0.0 { r.x } else { r.x + r.w }
    }

    /// The card with this side.
    fn card_at(&self, side: f32, y: f32, w: f32) -> Rect {
        let x = if self.dir < 0.0 { side } else { side - w };
        Rect::upright(x, y, w, w / CARD_RATIO)
    }

    /// What can be seen of the artwork of a card, under some rectangles.
    fn part(&self, r: &Rect, over: &[Rect]) -> Option<Partial> {
        let px: [f32; SAMPLES.0] = std::array::from_fn(|i| {
            r.x + r.w * (WINDOW[0] + WINDOW[2] * (i as f32 + 0.5) / SAMPLES.0 as f32)
        });
        let py: [f32; SAMPLES.1] = std::array::from_fn(|i| {
            r.y + r.h * (WINDOW[1] + WINDOW[3] * (i as f32 + 0.5) / SAMPLES.1 as f32)
        });
        let columns = |is_in: &dyn Fn(f32) -> bool| {
            let bits = px.iter().enumerate();
            bits.fold(0u64, |bits, (i, x)| bits | u64::from(is_in(*x)) << i)
        };
        let inside = columns(&|x| x >= 0.0 && x < self.w);
        let mut seen = py.map(|y| if y >= 0.0 && y < self.h { inside } else { 0 });
        for o in over.iter().filter(|o| o.overlap(r) > 0.0) {
            if o.a == 0.0 {
                let (cx, cy) = (o.x + o.w / 2.0, o.y + o.h / 2.0);
                let hidden = columns(&|x| (x - cx).abs() < o.w / 2.0);
                for (seen, y) in seen.iter_mut().zip(py) {
                    if (y - cy).abs() < o.h / 2.0 {
                        *seen &= !hidden;
                    }
                }
            } else {
                for (seen, y) in seen.iter_mut().zip(py).filter(|(seen, _)| **seen != 0) {
                    *seen &= !columns(&|x| covers(o, x, y));
                }
            }
        }
        Partial::of_seen(&seen, MIN_CELLS, |light| {
            self.integral.light_art_into(r, WINDOW, light);
        })
    }

    /// The lines next to a card of a row, in what can be seen of the row.
    fn lines(&self, last: &Rect, over: &[Rect]) -> Lines {
        let side = self.side(last);
        let far = side + self.dir * 1.15 * self.cw;
        let (from, to) = (side.min(far), side.max(far));
        let top = last.y + 0.02 * self.ch;
        let bottom = self.bottom(last.y, (from, to), over);
        let first = from.floor() as i64;
        Lines {
            first: first as f32,
            lines: (self.edges).lines(true, first..to.ceil() as i64, span(top, bottom)),
            side,
            dir: self.dir,
            cw: self.cw,
        }
    }

    /// How low the cards of a row can be seen, between two columns.
    fn bottom(&self, y: f32, (from, to): (f32, f32), over: &[Rect]) -> f32 {
        over.iter()
            .filter(|o| o.y > y + 0.2 * self.ch && o.x < to && o.x + o.w > from)
            .map(|o| o.y)
            .fold(y + 0.93 * self.ch, f32::min)
    }

    /// What a card hides: up to the sides of its sleeve.
    fn hides(&self, r: &Rect, over: &[Rect]) -> Rect {
        let usual = in_sleeve(r);
        let reach = 0.11 * self.cw;
        let line = 0.012 * self.cw;
        // the farthest line that is about as strong as the strongest one
        let farthest = |vertical: bool, side: f32, outward: f32, along: std::ops::Range<usize>| {
            let (a, b) = (side + outward * reach, side - outward * 0.02 * self.cw);
            let first = a.min(b).round() as i64;
            let lines = (self.edges).lines(vertical, first..a.max(b) as i64, along);
            let strongest = lines.iter().copied().fold(0.0, f32::max);
            let strong = |l: &f32| *l >= (strongest * 0.8).max(0.5);
            let at = if outward < 0.0 {
                lines.iter().position(strong)
            } else {
                lines.iter().rposition(strong)
            };
            at.map(|i| (first + i as i64) as f32 + outward * line)
        };
        let bottom = self.bottom(r.y, (r.x, r.x + r.w), over);
        let rows = span(r.y + 0.04 * self.ch, bottom);
        let side = farthest(true, self.side(r), self.dir, rows);
        let (left, right) = if self.dir < 0.0 {
            (side.unwrap_or(usual.x), usual.x + usual.w)
        } else {
            (usual.x, side.unwrap_or(usual.x + usual.w))
        };
        // (under the card over it, its top can't be seen)
        let (a, b) = (self.side(r), self.side(r) - self.dir * 0.3 * self.cw);
        let top = farthest(false, r.y, -1.0, span(a.min(b), a.max(b))).unwrap_or(usual.y);
        Rect::upright(left, top, right - left, usual.y + usual.h - top)
    }

    /// Moves a card to where it looks the most like one, by smaller and smaller steps (in card
    /// widths).
    fn fit(
        &self,
        card: usize,
        from: Rect,
        parts: &Parts,
        steps: &[f32],
        bonus: &dyn Fn(&Rect) -> f32,
    ) -> Option<Look> {
        let look = |r: &Rect| {
            // (a card with its side out of the picture can't be placed)
            if !(0.0..self.w).contains(&self.side(r)) {
                return None;
            }
            let part = parts.get(self, r)?;
            let (certainty, entry) = self.artworks.certainty_of(&part, card)?;
            Some(Look {
                card,
                entry,
                certainty,
                score: certainty + bonus(r),
                rect: *r,
                cells: part.cells(),
            })
        };
        let mut best = look(&from)?;
        for step in steps {
            let s = step * self.cw;
            for _ in 0..8 {
                let r = best.rect;
                let moved = |dx: f32, dy: f32, dw: f32| {
                    let (min, max) = (self.cw * (1.0 - self.slack), self.cw * (1.0 + self.slack));
                    self.card_at(self.side(&r) + dx, r.y + dy, (r.w + dw).clamp(min, max))
                };
                let next = [
                    moved(s, 0.0, 0.0),
                    moved(-s, 0.0, 0.0),
                    moved(0.0, s, 0.0),
                    moved(0.0, -s, 0.0),
                    moved(0.0, 0.0, s),
                    moved(0.0, 0.0, -s),
                ]
                .iter()
                .filter_map(look)
                .max_by(|a, b| a.score.total_cmp(&b.score));
                match next {
                    Some(next) if next.score > best.score => best = next,
                    _ => break,
                }
            }
        }
        Some(best)
    }

    /// What some places look like the most (with a bonus each), the closest first, and how much
    /// more than any other card.
    fn recognize(
        &self,
        places: &[(Rect, f32)],
        over: &[Rect],
        bonus: &dyn Fn(&Rect) -> f32,
    ) -> Option<(Vec<Look>, f32)> {
        let all = Parts::new(over);
        let seen: Vec<(Rect, f32, Rc<Partial>)> = places
            .iter()
            .filter_map(|&(r, bonus)| Some((r, bonus, all.get(self, &r)?)))
            .collect();
        let parts: Vec<&Partial> = seen.iter().map(|s| &*s.2).collect();
        let bonuses: Vec<f32> = seen.iter().map(|s| s.1).collect();
        let ranked = (self.artworks).rank(&parts, &bonuses, 3.0, self.cheers);
        let mut looks: Vec<Look> = ranked
            .iter()
            .take(8)
            .take_while(|r| r.certainty > ranked[0].certainty - 3.0)
            .filter_map(|r| self.fit(r.card, seen[r.part].0, &all, &[0.018, 0.009], bonus))
            .collect();
        looks.sort_by(|a, b| b.score.total_cmp(&a.score));
        let best = *looks.first()?;
        // what else looks like it there
        let part = all.get(self, &best.rect)?;
        let bonus = best.score - best.certainty;
        let there = (self.artworks).rank(&[&part], &[bonus], bonus, self.cheers);
        looks.extend(there.iter().take(4).map(|r: &Ranked| Look {
            card: r.card,
            entry: r.entry,
            certainty: r.certainty - bonus,
            score: r.certainty,
            ..best
        }));
        let others = looks.iter().filter(|l| l.card != best.card);
        let second = others.map(|l| l.score).fold(bonus, f32::max);
        Some((looks, best.score - second))
    }

    /// Looks for the card under the last one of a row. It is more likely as far as the others
    /// (with a weight).
    fn locate(&self, last: &Rect, over: &[Rect], usual: Option<(f32, f32)>) -> Option<Cell> {
        // (the lines can be so close that not enough of it would be seen: a certain card can be
        // farther)
        let farther = || self.locate_from(last, over, usual, true);
        self.locate_from(last, over, usual, false)
            .or_else(|| farther().filter(|cell| cell.sure && !cell.all))
    }

    /// The same at all the places it can be, or only where enough of it can be seen.
    fn locate_from(
        &self,
        last: &Rect,
        over: &[Rect],
        usual: Option<(f32, f32)>,
        farther: bool,
    ) -> Option<Cell> {
        let (cw, ch) = (self.cw, self.ch);
        let lines = self.lines(last, over);
        let side = self.side(last);
        let step_of = |r: &Rect| (self.side(r) - side) * self.dir;
        let unusual = |step: f32, rate: f32, most: f32| {
            usual.map_or(0.0, |(s, weight)| {
                ((step - s).abs() / s * rate).min(most) * weight
            })
        };
        let bonus = |step: f32| lines.support(step) - unusual(step, 2.0, 1.0);
        let steps: Vec<(f32, f32)> = (0..)
            .map(|i| (STEPS.0 + 0.03 * i as f32) * cw)
            .take_while(|&step| step < STEPS.1 * cw)
            .filter(|step| (0.0..self.w).contains(&(side + self.dir * step)))
            .filter(|step| {
                let r = self.card_at(side + self.dir * step, last.y, last.w);
                !farther || self.part(&r, over).is_some()
            })
            .map(|step| (step, bonus(step)))
            .collect();
        let most = steps.iter().map(|s| s.1).fold(f32::MIN, f32::max);
        let places: Vec<(Rect, f32)> = steps
            .iter()
            .filter(|s| s.1 > most - 2.0)
            .flat_map(|&(step, bonus)| {
                [-0.045, -0.015, 0.015, 0.045].map(|dy| {
                    let r = self.card_at(side + self.dir * step, last.y + dy * ch, last.w);
                    (r, bonus)
                })
            })
            .collect();
        let (mut looks, margin) = self.recognize(&places, over, &|r| bonus(step_of(r)))?;
        let best = looks[0];
        let mut sure = is_sure(&best, margin);
        let like = best.certainty >= 7.0 && margin >= 1.0;
        let (mut rect, mut placed, mut all) = (best.rect, true, false);
        if !sure {
            // (it can look like an artwork at a wrong place, the lines can tell better)
            let support = |step: f32| lines.support(step) - unusual(step, 4.0, 4.0);
            let step = (0..=90)
                .map(|i| (STEPS.0 + 0.009 * i as f32) * cw)
                .max_by(|a, b| support(*a).total_cmp(&support(*b)))?;
            let close = (best.certainty - 5.0).clamp(0.0, 4.0) * 0.5 + margin.min(2.0) * 0.5;
            let trusted = best.certainty >= 6.5 && margin >= 1.0;
            if !trusted || support(step_of(&rect)) + close <= support(step) {
                placed = lines.support(step) > 0.2;
                rect = self.card_at(side + self.dir * step, last.y, cw);
            }
            if let Some(look) = self.recognize_all(&rect, over) {
                (rect, sure, placed, all) = (look.rect, true, true, true);
                looks = vec![look];
            }
        }
        Some(Cell {
            rect,
            hides: self.hides(&rect, over),
            looks,
            found: false,
            sure,
            alone: sure,
            all,
            like,
            placed,
            uncertain: false,
        })
    }

    /// How surely a place, or one very close, looks like the closest of some illustrations, with
    /// all that can be seen of it, and where (by card).
    fn look_at_all(
        &self,
        r: &Rect,
        over: &[Rect],
        illustrations: &[&Illustration],
        bonus: impl Fn(usize) -> f32,
    ) -> HashMap<usize, (f32, Rect)> {
        let is_seen = |area: &Rect| {
            // (about)
            let (w, h) = (0.1 * area.w, 0.1 * area.h);
            let (x, y) = (area.x + w, area.y + h);
            let (to_x, to_y) = (area.x + area.w - w, area.y + area.h - h);
            let corners = [(x, y), (to_x, y), (x, to_y), (to_x, to_y)];
            let hidden = |o: &Rect| corners.iter().any(|(x, y)| covers(o, *x, *y));
            x >= 0.0 && y >= 0.0 && to_x < self.w && to_y < self.h && !over.iter().any(hidden)
        };
        type Closest = HashMap<usize, (f32, Rect)>;
        let s = 0.015 * self.cw;
        let look = |closest: &mut Closest, (x, y): (i32, i32), illustrations: &[&Illustration]| {
            let r = Rect::upright(r.x + x as f32 * s, r.y + y as f32 * s, r.w, r.h);
            let Some(part) = Part::new(self.integral, &r, is_seen) else {
                return;
            };
            for other in illustrations {
                let certainty = part.certainty(&other.bits);
                let best = closest.entry(other.card).or_insert((certainty, r));
                if certainty > best.0 {
                    *best = (certainty, r);
                }
            }
        };
        // (about where it is, then only the closest ones there)
        let places = || (-2..=2).flat_map(|x| (-2..=2).map(move |y| (x, y)));
        let is_about = |(x, y): &(i32, i32)| x.abs() == y.abs() && x % 2 == 0;
        let mut closest = Closest::new();
        (places().filter(is_about)).for_each(|at| look(&mut closest, at, illustrations));
        let mut best: Vec<(usize, f32)> = (closest.iter())
            .map(|(card, (certainty, _))| (*card, certainty + bonus(*card)))
            .collect();
        best.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
        best.truncate(CLOSEST);
        let near: Vec<&Illustration> = (illustrations.iter().copied())
            .filter(|other| best.iter().any(|(card, _)| *card == other.card))
            .collect();
        (places().filter(|at| !is_about(at))).for_each(|at| look(&mut closest, at, &near));
        closest
    }

    /// Whether a place still looks like a card with all that can be seen of it: some artworks have
    /// so few details that their parts look like many other things.
    fn is_like_all(&self, look: &Look, r: &Rect, over: &[Rect], at_least: f32) -> bool {
        let known = self.wholes.iter().find(|o| o.card == look.card);
        let Some(Illustration { is_cheer, .. }) = known else {
            return true;
        };
        let others: Vec<&Illustration> = (self.wholes.iter())
            .filter(|o| o.is_cheer == *is_cheer)
            .collect();
        // (its own is always one of the closest)
        let own = |card: usize| if card == look.card { 100.0 } else { 0.0 };
        let closest = self.look_at_all(r, over, &others, own);
        let Some((own, _)) = closest.get(&look.card) else {
            // (not enough of it can be seen)
            return true;
        };
        let others = closest.iter().filter(|(card, _)| **card != look.card);
        let other = others.map(|(_, (certainty, _))| *certainty);
        *own >= at_least && *own >= other.fold(0.0, f32::max) - ALMOST
    }

    /// What a place looks like with all that can be seen of it, when its artwork alone can't tell:
    /// the text and the frame of a strip are as different.
    fn recognize_all(&self, r: &Rect, over: &[Rect]) -> Option<Look> {
        // by its artwork first
        let places = self.around(r, over);
        let parts: Vec<&Partial> = places.iter().map(|(_, part)| part).collect();
        let ranked = (self.artworks).rank(&parts, &vec![0.0; parts.len()], COULD_BE, self.cheers);
        if ranked.first()?.certainty < LEAST {
            return None;
        }
        let ranked: HashMap<usize, Ranked> = ranked.into_iter().map(|r| (r.card, r)).collect();
        let others: Vec<&Illustration> = (self.wholes.iter())
            .filter(|o| ranked.contains_key(&o.card))
            .collect();
        // then with the rest
        let certainty = |card: usize| ranked[&card].certainty;
        let closest = self.look_at_all(r, over, &others, certainty);
        let mut best: Option<(f32, f32, Look)> = None;
        let mut second = 0.0f32;
        for (card, (all, rect)) in closest {
            let Ranked {
                entry,
                certainty,
                part,
                ..
            } = ranked[&card];
            let score = all + certainty;
            match &best {
                Some((most, ..)) if *most >= score => second = second.max(score),
                _ => {
                    second = best.map_or(0.0, |(score, ..)| score);
                    let look = Look {
                        card,
                        entry,
                        certainty,
                        score: certainty,
                        rect,
                        cells: parts[part].cells(),
                    };
                    best = Some((score, all, look));
                }
            }
        }
        let (score, all, look) = best?;
        let sure = score >= SURE_WITH_ALL && score - second >= ALL_MARGIN;
        let is_like = all >= ALL && all >= look.certainty - LESS_THAN_ARTWORK;
        (sure && look.certainty >= LEAST && is_like).then_some(look)
    }

    /// Some places around one, with what can be seen of a card there.
    fn around(&self, r: &Rect, over: &[Rect]) -> Vec<(Rect, Partial)> {
        let s = 0.03 * self.cw;
        (-2..=2)
            .flat_map(|x| (-1..=1).map(move |y| (x as f32 * s, y as f32 * s)))
            .filter_map(|(x, y)| {
                let r = Rect::upright(r.x + x, r.y + y, r.w, r.h);
                Some((r, self.part(&r, over)?))
            })
            .collect()
    }

    /// How much a card of a row, under some rectangles, looks like each of some cards.
    fn looks_like(
        &self,
        row: &[Cell],
        i: usize,
        cards: &[usize],
        over: &[Rect],
    ) -> Vec<Option<Look>> {
        let cell = &row[i];
        let parts = Parts::new(over);
        if i == 0 || cell.sure {
            let there = |&card: &usize| self.fit(card, cell.rect, &parts, &[], &|_| 0.0);
            return cards.iter().map(there).collect();
        }
        let last = row[i - 1].rect;
        let lines = self.lines(&last, over);
        let support = |r: &Rect| lines.support((self.side(r) - self.side(&last)) * self.dir);
        let places = self.around(&cell.rect, over);
        let near = |l: &&Look| center_dist(&l.rect, &cell.rect) < NEAR * self.cw;
        let before: Vec<&Look> = cell.looks.iter().filter(near).collect();
        let most = (places.iter().map(|p| &p.0))
            .chain(before.iter().map(|l| &l.rect))
            .map(support)
            .fold(f32::MIN, f32::max);
        let bonus = |r: &Rect| support(r) - most;
        let mut looks: Vec<Option<Look>> = cards
            .iter()
            .map(|&card| {
                let places = places.iter().filter_map(|(rect, part)| {
                    let (certainty, entry) = self.artworks.certainty_of(part, card)?;
                    Some(Look {
                        card,
                        entry,
                        certainty,
                        score: certainty + bonus(rect),
                        rect: *rect,
                        cells: part.cells(),
                    })
                });
                let before = before.iter().filter(|l| l.card == card);
                places
                    .chain(before.filter_map(|l| self.fit(card, l.rect, &parts, &[], &bonus)))
                    .max_by(|a, b| a.score.total_cmp(&b.score))
            })
            .collect();
        // the closest ones are moved to look the most like it, and the cards next to it
        let mut scores: Vec<f32> = looks.iter().flatten().map(|l| l.score).collect();
        scores.sort_by(|a, b| b.total_cmp(a));
        let least = scores.get(5).copied().unwrap_or(f32::MIN);
        let next_to = |card: usize| {
            let mut near = [i.checked_sub(1), Some(i + 1)].into_iter().flatten();
            near.any(|j| (row.get(j)).is_some_and(|c| c.sure && c.looks[0].card == card))
        };
        for look in &mut looks {
            if let Some(l) = *look
                && (l.score >= least || next_to(l.card))
            {
                *look = self.fit(l.card, l.rect, &parts, &[0.018, 0.009], &bonus);
            }
        }
        looks
    }
}

/// The lines next to a card of a row.
struct Lines {
    /// the column of the first one
    first: f32,
    lines: Vec<f32>,
    /// the side of the card
    side: f32,
    dir: f32,
    cw: f32,
}

impl Lines {
    /// The strongest line between two distances from the side of the card.
    fn strongest(&self, from: f32, to: f32) -> f32 {
        let at = |step: f32| {
            let column = self.side + self.dir * step - self.first;
            (column.round().max(0.0) as usize).min(self.lines.len())
        };
        let (a, b) = (at(from).min(at(to)), at(from).max(at(to)));
        self.lines[a..b].iter().copied().fold(0.0, f32::max)
    }

    /// How much the lines look like a card at a distance from this one: there are lines at its
    /// side and at the one of its sleeve, and none between them and this card.
    fn support(&self, step: f32) -> f32 {
        let cw = self.cw;
        let side = self.strongest(step - 0.015 * cw, step + 0.075 * cw);
        let card = self.strongest(step - 0.012 * cw, step + 0.012 * cw);
        let sleeve = self.strongest(step + 0.03 * cw, step + 0.07 * cw);
        let inside = self.strongest(0.09 * cw, step - 0.07 * cw);
        1.5 * side.min(0.8) + 0.5 * card.min(0.8) + 0.5 * sleeve.min(0.8) - 3.0 * inside
    }
}

impl Shingles {
    /// Returns `None` when no card found can be on others.
    pub(crate) fn detect(edges: &Edges, found: &[Found], w: usize, h: usize) -> Option<Self> {
        let (cw, _) = median_size(found);
        // (most of the cards of a list are next to another one)
        let beside = |a: &Found| {
            let next_to =
                |b: &Found| is_beside(&a.rect, &b.rect, cw, (b.rect.x - a.rect.x).signum());
            found.iter().any(next_to)
        };
        let apart = found.iter().filter(|f| !beside(f)).count();
        if cw < MIN_WIDTH || 3 * apart < found.len() {
            return None;
        }
        // (the cards on top are mostly at the right)
        let left = Self::toward(edges, found, (w, h), cw, -1.0);
        left.or_else(|| Self::toward(edges, found, (w, h), cw, 1.0))
    }

    /// The rows with cards on others at their left (`dir` is `-1`) or at their right.
    fn toward(
        edges: &Edges,
        found: &[Found],
        size: (usize, usize),
        cw: f32,
        dir: f32,
    ) -> Option<Self> {
        let ch = cw / CARD_RATIO;
        let mut upright: Vec<usize> = (0..found.len())
            .filter(|&i| found[i].rect.a.abs() < 7.0)
            .collect();
        upright.sort_by(|&a, &b| found[b].rect.y.total_cmp(&found[a].rect.y));
        let mut starts: Vec<Vec<usize>> = vec![];
        for i in upright {
            match starts.last_mut() {
                Some(row) if found[row[0]].rect.y - found[i].rect.y < 0.25 * ch => row.push(i),
                _ => starts.push(vec![i]),
            }
        }
        // (the cards on top first)
        for row in &mut starts {
            row.sort_by(|&a, &b| {
                let at = |i: usize| found[i].rect.x * dir;
                at(a).total_cmp(&at(b))
            });
        }
        let mut cards = starts.iter().flatten();
        let any = cards.any(|&i| can_be_on_others(edges, found, i, size, cw, dir));
        any.then_some(Self {
            cw,
            ch,
            dir,
            starts,
            next: 0,
            steps: 0,
            row: vec![],
            row_cw: cw,
            cheers: false,
            rows: vec![],
            scanned: vec![],
            guessed: vec![],
        })
    }

    /// From 0 to 1, as far as can be told: the length of the rows is only known once walked.
    pub(crate) fn progress(&self) -> f32 {
        let done = self.steps as f32 / USUAL_STEPS;
        if done <= 1.0 {
            0.75 * done
        } else {
            1.0 - 0.25 / done
        }
    }

    /// Does a step. Returns `true` when all the rows are walked.
    pub(crate) fn step_row(
        &mut self,
        edges: &Edges,
        integral: &Integral,
        matcher: &Matcher,
        found: &[Found],
        w: usize,
        h: usize,
    ) -> bool {
        self.steps += 1;
        let (artworks, wholes) = (matcher.artworks(), matcher.wholes());
        let view = |cw: f32, slack: f32, cheers: bool| View {
            edges,
            integral,
            artworks: &artworks,
            wholes: &wholes,
            w: w as f32,
            h: h as f32,
            cw,
            ch: cw / CARD_RATIO,
            slack,
            dir: self.dir,
            cheers,
        };
        if self.row.is_empty() {
            let view = view(self.cw, 0.15, false);
            let Some(start) = self.next_start(&view, matcher, found) else {
                if !self.is_walked() {
                    return false;
                }
                // (the cards on top can be at the left)
                if self.rows.is_empty() && self.dir < 0.0 {
                    let right = Self::toward(edges, found, (w, h), self.cw, 1.0);
                    let steps = self.steps;
                    return right.map(|right| *self = Self { steps, ..right }).is_none();
                }
                return true;
            };
            self.row_cw = start.rect.w;
            self.cheers = is_cheer(matcher, &start);
            self.row.push(start);
            return false;
        }
        let others = view(self.row_cw, 0.08, !self.cheers);
        let view = view(self.row_cw, 0.08, self.cheers);
        let below = self.below(self.row[0].rect.y, found);
        let mut next = self.next_cell(&view, &below, found);
        // (the cheers can be in the same row as other cards)
        if !next.as_ref().is_some_and(|cell| cell.sure)
            && let Some(other) = self.next_cell(&others, &below, found)
            && (next.is_some() && other.sure || next.is_none() && self.cheers)
        {
            self.cheers ^= other.sure;
            next = Some(other);
        }
        if let Some(cell) = next {
            self.row.push(cell);
            return false;
        }
        // the row is walked
        let mut row = std::mem::take(&mut self.row);
        if let Some(next) = self.next_in_row(&row) {
            row.extend(self.rows.remove(next));
        }
        drop_hidden(&mut row, found);
        let shingled = overlapping(&view, &row);
        if !shingled && self.rows.is_empty() {
            return false;
        }
        drop_far(&mut row);
        settle(&view, &mut row, &below);
        drop_hidden(&mut row, found);
        drop_unlike(&view, &mut row, &below);
        drop_lone_cheers(&mut row, |cell| is_cheer(matcher, cell));
        // (around cards that are just close to each other, not much is recovered)
        let sure = row.iter().filter(|c| c.sure).count();
        let is_first = self.rows.is_empty();
        if sure < MIN_DIFFERENT || is_first && !is_recovered(&row, found) {
            return false;
        }
        follow_whole(integral, matcher, &mut row, found);
        while row.last().is_some_and(|c| !c.sure) {
            row.pop();
        }
        for cell in row.iter_mut().filter(|c| c.sure && !c.found) {
            // (the colors of the cheers)
            let look = &mut cell.looks[0];
            let (entry, ambiguous) = matcher.disambiguate_entry(integral, &cell.rect, look.entry);
            look.entry = entry;
            cell.uncertain |= ambiguous;
        }
        if self.rows.is_empty() {
            // the rows skipped before can also be shingled
            self.next = 0;
        }
        let y = row[0].rect.y;
        let place = self.rows.partition_point(|row| row[0].rect.y > y);
        self.rows.insert(place, row);
        false
    }

    /// All the rows are walked.
    fn is_walked(&self) -> bool {
        let is_in = |all: &[f32], row: &[Cell]| all.contains(&row[0].rect.y);
        self.next >= self.starts.len()
            && (self.rows.iter()).all(|row| is_in(&self.scanned, row) && is_in(&self.guessed, row))
    }

    /// The row walked before that starts with the next card of this one: the card on top of it was
    /// not the first one found.
    fn next_in_row(&self, row: &[Cell]) -> Option<usize> {
        let last = &row.iter().rfind(|c| c.sure)?.rect;
        self.rows.iter().position(|next| {
            let next = &next[0].rect;
            let step = (next.x - last.x) * self.dir / self.cw;
            (next.y - last.y).abs() < 0.2 * self.ch && step > 0.8 * STEPS.0 && step < 1.2
        })
    }

    /// The cards that can be over the ones of a row, with their sleeves.
    fn below(&self, y: f32, found: &[Found]) -> Vec<Rect> {
        let lower = |r: &Rect| r.y > y + 0.2 * self.ch;
        let cells = || (self.rows.iter().flatten()).filter(|c| lower(&c.rect));
        let others = found
            .iter()
            .map(|f| &f.rect)
            .filter(|r| lower(r) && !cells().any(|c| center_dist(&c.rect, r) < 0.2 * self.cw));
        let others = others.map(in_sleeve);
        cells().map(|c| c.hides).chain(others).collect()
    }

    /// The first card of the next row, if there is one in the next place to look at.
    fn next_start(&mut self, view: &View, matcher: &Matcher, found: &[Found]) -> Option<Cell> {
        let near = 0.25 * self.ch;
        let next = self.starts.get(self.next).and_then(|group| group.first());
        let next = next.map_or(f32::MIN, |&i| found[i].rect.y);
        // (the rows are walked up: the ones below hide a part of them)
        let y = |row: &Vec<Cell>| row[0].rect.y;
        let not_in = |all: &[f32]| {
            let mut rows = self.rows.iter().map(y);
            rows.find(|y| *y > next + near && !all.contains(y))
        };
        if let Some(y) = not_in(&self.scanned) {
            self.scanned.push(y);
            return self.row_above(view, y, false, found);
        }
        if self.next >= self.starts.len()
            && let Some(y) = not_in(&self.guessed)
        {
            self.guessed.push(y);
            return self.row_above(view, y, true, found);
        }
        let (cw, dir) = (self.cw, self.dir);
        let rows = &self.rows;
        let group = self.starts.get_mut(self.next)?;
        let i = if rows.is_empty() {
            // (only a card of each row, until some are shingled)
            let size = (view.w as usize, view.h as usize);
            self.next += 1;
            let on_others = |&&i: &&usize| can_be_on_others(view.edges, found, i, size, cw, dir);
            *group.iter().find(on_others)?
        } else {
            let walked = |r: &Rect| {
                let mut cells = rows.iter().flatten();
                cells.any(|c| center_dist(&c.rect, r) < 0.2 * cw)
            };
            group.retain(|&i| !walked(&found[i].rect));
            if group.is_empty() {
                self.next += 1;
                return None;
            }
            // (a card far past the other rows is not on one, like an oshi next to them)
            let at = |r: &Rect| view.side(r) * dir;
            let past = |r: &Rect| rows.iter().all(|row| at(r) < at(&row[0].rect) - 0.6 * cw);
            let place = group.iter().position(|&i| !past(&found[i].rect));
            group.remove(place.unwrap_or(0))
        };
        let r = found[i].rect;
        // the card on top can be one that was not found, over the one of another row
        if let Some(end) = rows.last().map(|row| row[0].rect)
            && (r.x - end.x) * dir > 0.3 * cw
        {
            let near = (r.y - 0.1 * self.ch, r.y + 0.1 * self.ch);
            if let Some(start) = self.scan(view, near, end.x, found) {
                return Some(start);
            }
        }
        let card = (view.artworks).card(&matcher.index.entries[found[i].entry].card_number);
        let below = self.below(r.y, found);
        let from = Rect::upright(r.x, r.y, cw, self.ch);
        let look = view.fit(
            card,
            from,
            &Parts::new(&below),
            &[0.036, 0.018, 0.009],
            &|_| 0.0,
        )?;
        Some(Cell {
            found: true,
            ..start(view, vec![look], &below)
        })
    }

    /// The first card of a row without any card found, above the one at this height: one that can
    /// be told alone, or where it would be (with a reflection on the card on top, the others can
    /// still be recognized).
    fn row_above(&self, view: &View, y: f32, guess: bool, found: &[Found]) -> Option<Cell> {
        let (cw, ch) = (self.cw, self.ch);
        let end = self.rows.iter().find(|row| row[0].rect.y == y)?[0].rect;
        let walked = self.rows.iter().map(|row| row[0].rect.y);
        let others = self.starts.iter().flatten().map(|&i| found[i].rect.y);
        let next = walked.chain(others).filter(|&y| y < end.y - 0.25 * ch);
        let next = next.fold(-0.35 * ch, f32::max);
        let top = (end.y - 1.1 * ch).max(next + 0.25 * ch);
        let bottom = end.y - 0.3 * ch;
        if top >= bottom {
            return None;
        }
        if !guess {
            return self.scan(view, (top, bottom), end.x, found);
        }
        let spacings = (self.rows.windows(2)).map(|r| r[0][0].rect.y - r[1][0].rect.y);
        let spacing = spacings.fold(f32::MAX, f32::min);
        // (a row can be missing between all the others)
        let spacing = if spacing > 1.1 * ch {
            spacing / 2.0
        } else {
            spacing
        };
        let y = end.y - spacing;
        if y <= top || y >= bottom {
            return None;
        }
        let first = (y - 0.1 * ch).max(0.0) as i64;
        let columns = span(end.x + 0.1 * cw, end.x + 0.9 * cw);
        let lines = (view.edges).lines(false, first..(y + 0.1 * ch) as i64, columns);
        let strongest = (0..lines.len()).max_by(|&a, &b| lines[a].total_cmp(&lines[b]))?;
        let y = (first + strongest as i64) as f32 + 0.02 * cw;
        let rect = Rect::upright(end.x, y, cw, ch);
        Some(Cell {
            rect,
            hides: view.hides(&rect, &self.below(y, found)),
            looks: vec![],
            found: false,
            sure: false,
            alone: false,
            all: false,
            like: false,
            placed: false,
            uncertain: false,
        })
    }

    /// Looks for the card on top of a row, between two heights, about over the one of another
    /// row.
    fn scan(&self, view: &View, ys: (f32, f32), x: f32, found: &[Found]) -> Option<Cell> {
        let (cw, ch) = (self.cw, self.ch);
        let below = self.below(ys.1, found);
        let rows = ((ys.1 - ys.0) / (0.03 * ch)).ceil() as usize;
        let places: Vec<(Rect, f32)> = (0..=rows)
            .flat_map(|row| (-8..=8).map(move |column| (row as f32, column as f32)))
            .map(|(row, column)| {
                let (x, y) = (x + column * 0.04 * cw, ys.0 + row * 0.03 * ch);
                (Rect::upright(x, y, cw, ch), 0.0)
            })
            .collect();
        let (looks, margin) = view.recognize(&places, &below, &|_| 0.0)?;
        // (one of a row walked can be at about the same height)
        let is_walked = self.is_on_walked(&looks[0].rect);
        (is_sure(&looks[0], margin) && !is_walked).then(|| start(view, looks, &below))
    }

    /// Whether a card is one of the rows walked.
    fn is_on_walked(&self, r: &Rect) -> bool {
        let mut cells = self.rows.iter().flatten();
        cells.any(|c| center_dist(&c.rect, r) < 0.35 * self.cw)
    }

    /// The next card of the row, if there can be one.
    fn next_cell(&self, view: &View, below: &[Rect], found: &[Found]) -> Option<Cell> {
        let last = self.row.last()?;
        let side = view.side(&last.rect);
        let room = if self.dir < 0.0 { side } else { view.w - side };
        let since =
            |known: fn(&Cell) -> bool| (self.row.iter().rev()).take_while(|c| !known(c)).count();
        let missed = since(|c| c.sure);
        let is_before = |r: &Rect| (view.side(r) - side) * self.dir > 0.1 * self.cw;
        // (the other rows show how long this one can be)
        let within = self.rows.iter().any(|row| {
            let end = row.iter().rfind(|c| c.sure);
            end.is_some_and(|c| is_before(&c.rect))
        });
        let likely = within || missed < 6 && found.iter().any(|f| is_before(&f.rect));
        let ended = room < 0.5 * STEPS.0 * self.cw
            || self.row.len() > 30
            || (since(|c| c.sure || c.like) >= 4 && !likely)
            || (since(|c| c.sure || c.placed) >= 4 && missed >= 8)
            || missed >= 12;
        if ended {
            return None;
        }
        let over: Vec<Rect> = below.iter().copied().chain([last.hides]).collect();
        let cell = view.locate(&last.rect, &over, self.usual_step(view))?;
        (!self.is_on_walked(&cell.rect)).then_some(cell)
    }

    /// How far the cards of the row are from the ones over them, and how much it can be relied
    /// on (the rows are not all as tight).
    fn usual_step(&self, view: &View) -> Option<(f32, f32)> {
        let steps = |row: &[Cell], known: fn(&Cell) -> bool| -> Vec<f32> {
            row.windows(2)
                .filter(|c| known(&c[0]) && known(&c[1]))
                .map(|c| (view.side(&c[0].rect) - view.side(&c[1].rect)).abs())
                .filter(|&step| step < 0.92 * view.cw)
                .collect()
        };
        let own = steps(&self.row, |c| c.sure);
        let most = own.iter().copied().fold(0.0, f32::max);
        let least = own.iter().copied().fold(f32::MAX, f32::min);
        if own.len() >= 3 || (own.len() == 2 && most < 1.6 * least) {
            return median(own).map(|step| (step, 1.0));
        }
        let mut placed = steps(&self.row, |c| c.placed);
        if placed.len() < 3 {
            placed.extend(self.rows.iter().flat_map(|row| steps(row, |c| c.sure)));
        }
        median(placed).map(|step| (step, 0.3))
    }

    /// Adds the cards recovered to the ones found before. The copies of a card next to each other
    /// are a stack: the one on top is the card found, with how many are under it.
    pub(crate) fn finish(self, integral: &Integral, matcher: &Matcher, found: &mut Vec<Found>) {
        let artworks = matcher.artworks();
        for row in &self.rows {
            // (the parts of several cards can look a bit like another one)
            let known = || row.iter().filter(|c| c.sure).map(|c| &c.rect);
            found.retain(|f| {
                !f.uncertain
                    || known().any(|r| center_dist(r, &f.rect) < 0.25 * f.rect.w)
                    || known().all(|r| r.overlap(&f.rect) < 0.4)
            });
        }
        for mut row in self.rows {
            for Stack { cells, .. } in stacks(&row, self.cw) {
                let (top, last) = (&row[cells.start], &row[cells.end - 1]);
                if cells.len() > 1
                    && last.uncertain
                    && !last.found
                    && strip_likeness(integral, &top.rect, &last.rect, &row[cells.end - 2].hides)
                        .is_some_and(|like| like < LIKE_TOP)
                {
                    row[cells.end - 1].sure = false;
                }
            }
            // (the closest card of the row to each one found)
            let mut on: Vec<Option<usize>> = vec![None; row.len()];
            for (i, f) in found.iter_mut().enumerate() {
                let far = |cell: usize| center_dist(&f.rect, &row[cell].rect);
                let closest = (0..row.len()).min_by(|a, b| far(*a).total_cmp(&far(*b)));
                if let Some(cell) = closest.filter(|cell| far(*cell) < 0.25 * f.rect.w) {
                    f.under = on[cell].is_some();
                    on[cell] = on[cell].or(Some(i));
                }
            }
            for Stack { cells, is_whole } in stacks(&row, self.cw) {
                // (it is fanned the other way, when a card under the first one can be seen whole)
                let is_seen_whole = |i: usize| on[i].is_some_and(|on| found[on].is_whole());
                if cells.clone().skip(1).any(is_seen_whole) {
                    continue;
                }
                let (top, copies) = (cells.start, cells.len() as u32 - 1);
                let is_whole = is_whole
                    || row.get(cells.end).is_some_and(|next| {
                        is_seen_next_to(integral, &artworks, next, &row[cells.end - 1])
                    });
                for i in cells {
                    let known = if row[i].sure { &row[i] } else { &row[top] };
                    let entry = known.looks[0].entry;
                    let place = on[i].unwrap_or_else(|| {
                        found.push(Found {
                            rect: row[i].rect,
                            dist: ACCEPT,
                            entry,
                            second: ACCEPT,
                            uncertain: known.uncertain,
                            shingled: false,
                            covered: None,
                            copies: 0,
                            under: false,
                            beside: None,
                            stack: None,
                        });
                        found.len() - 1
                    });
                    let f = &mut found[place];
                    (f.under, f.shingled) = (i > top, i > top || is_whole);
                    if i == top {
                        f.copies = copies;
                        f.beside = (i.checked_sub(1).filter(|_| !f.is_whole()))
                            .and_then(|i| beside(&f.rect, &row[i]));
                    }
                }
            }
        }
    }
}

/// How much what can be seen of a card next to the one over it looks like the same part of
/// another card, as a correlation.
fn strip_likeness(integral: &Integral, other: &Rect, r: &Rect, over: &Rect) -> Option<f32> {
    let (from, to) = if over.x > r.x {
        (0.0, (over.x - r.x) / r.w)
    } else {
        ((over.x + over.w - r.x) / r.w, 1.0)
    };
    let width = to - from;
    if width < 0.08 {
        return None;
    }
    // (without the sides)
    let part = [from + 0.15 * width, 0.05, 0.7 * width, 0.9];
    let (mut a, mut b) = ([0.0f32; 4 * 28], [0.0f32; 4 * 28]);
    integral.light_into::<4>(other, 0.0, part, 28, &mut a);
    integral.light_into::<4>(&Rect { a: other.a, ..*r }, 0.0, part, 28, &mut b);
    let n = a.len() as f32;
    let (mean_a, mean_b) = (a.iter().sum::<f32>() / n, b.iter().sum::<f32>() / n);
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (a, b) in a.iter().zip(&b) {
        ab += (a - mean_a) * (b - mean_b);
        aa += (a - mean_a) * (a - mean_a);
        bb += (b - mean_b) * (b - mean_b);
    }
    Some(ab / (aa * bb).sqrt().max(1e-3))
}

/// The copies of a card next to each other in a row, the one on top first.
struct Stack {
    cells: std::ops::Range<usize>,
    /// the last one is over another card: there are no more
    is_whole: bool,
}

/// Whether a card of a row looks like itself right next to the one over it: no copy of that one is
/// between them.
fn is_seen_next_to(integral: &Integral, artworks: &Artworks, cell: &Cell, over: &Cell) -> bool {
    let (r, o) = (&cell.rect, &over.hides);
    let Some(look) = cell.looks.first().filter(|_| cell.sure) else {
        return false;
    };
    // (the last cells of its artwork that can be seen)
    let (first, last) = (r.x + r.w * WINDOW[0], r.x + r.w * (WINDOW[0] + WINDOW[2]));
    let (side, (left, right)) = if over.rect.x > r.x {
        let right = o.x.min(last);
        (o.x - right, (right - NEXT_TO * r.w, right))
    } else {
        let left = (o.x + o.w).max(first);
        (left - o.x - o.w, (left, left + NEXT_TO * r.w))
    };
    if side > FRAME * r.w {
        return false;
    }
    let seen = visible(r, |x, y| {
        x >= left && x < right && (y - o.y - o.h / 2.0).abs() < o.h / 2.0
    });
    let part = Partial::of_seen(&seen, MIN_CELLS, |light| {
        integral.light_art_into(r, WINDOW, light);
    });
    part.and_then(|part| artworks.certainty_of(&part, look.card))
        .is_some_and(|(certainty, _)| certainty >= SEEN_NEXT_TO)
}

/// The samples of the artwork of a card that can be seen.
fn visible(r: &Rect, is_seen: impl Fn(f32, f32) -> bool) -> Seen {
    std::array::from_fn(|row| {
        let y = r.y + r.h * (WINDOW[1] + WINDOW[3] * (row as f32 + 0.5) / SAMPLES.1 as f32);
        (0..SAMPLES.0).fold(0, |bits, col| {
            let x = r.x + r.w * (WINDOW[0] + WINDOW[2] * (col as f32 + 0.5) / SAMPLES.0 as f32);
            bits | u64::from(is_seen(x, y)) << col
        })
    })
}

/// What can be seen of a card of a row next to the one over it.
fn beside(r: &Rect, over: &Cell) -> Option<Rect> {
    let o = &over.hides;
    let (left, right) = if over.rect.x > r.x {
        (r.x, o.x.min(r.x + r.w))
    } else {
        ((o.x + o.w).max(r.x), r.x + r.w)
    };
    (right > left).then(|| Rect::upright(left, r.y, right - left, r.h))
}

/// The stacks of a row (of one card too).
fn stacks(row: &[Cell], cw: f32) -> Vec<Stack> {
    let step = |i: usize| center_dist(&row[i].rect, &row[i + 1].rect);
    let near = |i: usize| step(i) < OVERLAP * cw;
    let card = |i: usize| {
        let cell = row.get(i).filter(|c| c.sure)?;
        cell.looks.first().map(|look| look.card)
    };
    // (a longer step than the others can be over copies that were missed, or between cards that
    // don't overlap)
    let mut steps: Vec<f32> = (1..row.len())
        .filter(|&i| row[i - 1].sure && row[i].sure && near(i - 1))
        .map(|i| step(i - 1))
        .collect();
    steps.sort_by(f32::total_cmp);
    let short = LONGER * steps.get(steps.len() / 4).copied().unwrap_or(0.0);
    let mut stacks = vec![];
    let mut i = 0;
    while i < row.len() {
        let start = i;
        i += 1;
        if card(start).is_none() {
            continue;
        }
        // (one that can't be told between two copies is another one)
        while let Some(next) = (i..i + 2).find(|&next| card(next).is_some())
            && card(next) == card(start)
            && (i - 1..next).all(near)
            && (next == i || (i - 1..next).all(|i| step(i) <= short))
        {
            i = next + 1;
        }
        // (the steps between its own copies tell more)
        let own = (start + 1..i).map(|i| step(i - 1)).reduce(f32::max);
        let short = own.map_or(short.min(TIGHT * cw), |own| LONGER * own);
        stacks.push(Stack {
            cells: start..i,
            is_whole: card(i).is_some() && near(i - 1) && step(i - 1) <= short,
        });
    }
    stacks
}

/// Whether a card of a row looks the most like a cheer.
fn is_cheer(matcher: &Matcher, cell: &Cell) -> bool {
    cell.looks.first().is_some_and(|look| {
        let entry = &matcher.index.entries[look.entry];
        !entry.is_main && entry.max_amount > 1
    })
}

/// The first card of a row.
fn start(view: &View, looks: Vec<Look>, below: &[Rect]) -> Cell {
    let rect = looks[0].rect;
    Cell {
        rect,
        hides: view.hides(&rect, below),
        looks,
        found: false,
        sure: true,
        alone: true,
        all: false,
        like: true,
        placed: true,
        uncertain: false,
    }
}

/// Whether a card is next to another one, at its left (`dir` is `-1`) or at its right, without
/// overlapping.
fn is_beside(r: &Rect, next: &Rect, cw: f32, dir: f32) -> bool {
    let step = (next.x - r.x) * dir;
    (next.y - r.y).abs() < 0.2 * cw / CARD_RATIO && step > OVERLAP * cw && step < 1.4 * cw
}

/// Whether a card found can be on others of its row: none is found next to it, and there are
/// lines where the sides of some would be.
fn can_be_on_others(
    edges: &Edges,
    found: &[Found],
    i: usize,
    (w, h): (usize, usize),
    cw: f32,
    dir: f32,
) -> bool {
    let r = found[i].rect;
    let ch = cw / CARD_RATIO;
    if found.iter().any(|f| is_beside(&r, &f.rect, cw, dir)) {
        return false;
    }
    let rows = span(r.y + 0.05 * ch, (r.y + 0.45 * ch).min(h as f32));
    let mut side = if dir < 0.0 { r.x } else { r.x + r.w };
    (1..MIN_DIFFERENT).all(|_| {
        let (a, b) = (side + dir * STEPS.0 * cw, side + dir * OVERLAP * cw);
        let first = a.min(b).max(0.0) as i64;
        let lines = edges.lines(true, first..a.max(b).min(w as f32) as i64, rows.clone());
        let strong = |line: &f32| *line >= MIN_LINE;
        let next = if dir < 0.0 {
            lines.iter().rposition(strong)
        } else {
            lines.iter().position(strong)
        };
        side = first as f32 + next.unwrap_or(0) as f32;
        next.is_some()
    })
}

/// A card can be told without the ones next to it.
fn is_sure(look: &Look, margin: f32) -> bool {
    look.certainty >= SURE && margin >= SURE_MARGIN && look.cells >= SURE_CELLS
}

/// The different cards of a row that overlap, when there are enough of them: the stacked copies
/// of a card also overlap.
fn overlapping(view: &View, row: &[Cell]) -> bool {
    let next =
        |a: &Cell, b: &Cell| (view.side(&a.rect) - view.side(&b.rect)).abs() < OVERLAP * view.cw;
    row.chunk_by(next).any(|run| {
        let known = run.iter().filter(|c| c.alone);
        let mut cards: Vec<usize> = known.map(|c| c.looks[0].card).collect();
        let all = cards.len();
        cards.sort_unstable();
        cards.dedup();
        all >= MIN_ROW && cards.len() >= MIN_DIFFERENT
    })
}

/// Recognizes the cards of a row together: a card that can't be told alone is more likely the one
/// next to it, if what can be seen looks like it, than any other one.
fn settle(view: &View, row: &mut [Cell], below: &[Rect]) {
    let mut cards: Vec<usize> = row
        .iter()
        .flat_map(|c| c.looks.iter().take(if c.sure { 1 } else { 12 }))
        .map(|l| l.card)
        .collect();
    cards.sort_unstable();
    cards.dedup();
    if cards.is_empty() {
        return;
    }
    let looks: Vec<Vec<Option<Look>>> = (0..row.len())
        .map(|i| {
            let last = i.checked_sub(1).map(|i| row[i].hides);
            let over: Vec<Rect> = below.iter().copied().chain(last).collect();
            view.looks_like(row, i, &cards, &over)
        })
        .collect();
    let scores: Vec<Vec<f32>> = looks
        .iter()
        .map(|looks| looks.iter().map(|l| l.map_or(0.0, |l| l.score)).collect())
        .collect();
    let noises: Vec<f32> = looks
        .iter()
        .map(|looks| {
            let best = (looks.iter().flatten()).max_by(|a, b| a.score.total_cmp(&b.score));
            noise(best.map_or(0, |l| l.cells))
        })
        .collect();
    // the card each one is, and how likely
    let likely: Vec<Option<(usize, f32)>> = likelihoods(&scores, &noises)
        .iter()
        .map(|p| {
            let best = (0..cards.len()).max_by(|&a, &b| p[a].total_cmp(&p[b]))?;
            (p[best] >= LIKELIHOOD).then_some((best, p[best]))
        })
        .collect();
    let mut from = 0;
    for run in likely.chunk_by(|a, b| a.zip(*b).is_some_and(|(a, b)| a.0 == b.0)) {
        let at = from..from + run.len();
        from = at.end;
        let Some((card, _)) = run[0] else {
            for cell in &mut row[at] {
                cell.uncertain |= cell.sure && !cell.found;
            }
            continue;
        };
        // (the copies of a card that is not recognized also look like the same other one: they
        // must look more like it than like any other card)
        let mean = |card: usize| {
            let scores = scores[at.clone()].iter().map(|s| s[card]);
            scores.sum::<f32>() / run.len() as f32
        };
        let others = (0..cards.len()).filter(|&c| c != card).map(mean);
        let margin = mean(card) - others.fold(0.0, f32::max);
        let most = scores[at.clone()]
            .iter()
            .map(|s| s[card])
            .fold(0.0, f32::max);
        let known = run.len() > 1 && (margin >= RUN_MARGIN || most >= SURE);
        for i in at.clone() {
            let (cell, likelihood) = (&mut row[i], likely[i].map_or(0.0, |l| l.1));
            let Some(look) = looks[i][card] else {
                continue;
            };
            if cell.found || (cell.sure && cell.looks[0].card == look.card) {
                continue;
            }
            cell.rect = look.rect;
            cell.looks = vec![look];
            cell.sure = known && look.certainty >= LIKELY;
            cell.alone = false;
            cell.uncertain = look.certainty < CERTAIN || likelihood < 0.995;
        }
    }
}

/// Drops the cards that only their artwork looks like, when none of the copies next to each other
/// looks like it with all that can be seen, and not just by the direction of its lines.
fn drop_unlike(view: &View, row: &mut [Cell], below: &[Rect]) {
    let mut from = 0;
    while from < row.len() {
        let stack = row[from..]
            .iter()
            .take_while(|c| c.sure && row[from].sure && c.looks[0].card == row[from].looks[0].card);
        let at = from..from + stack.count().max(1);
        from = at.end;
        let is_like = |i: usize| {
            let cell = &row[i];
            let last = i.checked_sub(1).map(|i| row[i].hides);
            let over: Vec<Rect> = below.iter().copied().chain(last).collect();
            let has_lines_only = || {
                let part = view.part(&cell.rect, &over);
                let card = cell.looks[0].card;
                part.is_some_and(|part| view.artworks.has_same_lines_only(&part, card))
            };
            let is_like = |least| view.is_like_all(&cell.looks[0], &cell.rect, &over, least);
            cell.found || (cell.all || is_like(ALL)) && (!has_lines_only() || is_like(ALL_OF_LINES))
        };
        if row[at.start].sure && !at.clone().any(is_like) {
            for cell in &mut row[at] {
                (cell.sure, cell.alone) = (false, false);
            }
        }
    }
}

/// Whether all the artwork of a card of a row can be seen, and is surely the one of a card.
fn is_all_seen(cell: &Cell, card: usize) -> bool {
    (cell.looks.first())
        .is_some_and(|l| l.card == card && l.cells == ALL_CELLS && l.certainty >= SEEN_WHOLE)
}

/// Whether enough of a row was recovered, next to what was not. Some of its cards can be seen whole,
/// and were found without it: at least about half as many others are needed too (an uncertain one
/// only tells something as a copy of the card before it).
fn is_recovered(row: &[Cell], found: &[Found]) -> bool {
    let sure: Vec<&Cell> = row.iter().filter(|c| c.sure).collect();
    let end = row.iter().rposition(|c| c.sure).map_or(0, |last| last + 1);
    let unknown = end - sure.len();
    let recovered = sure.iter().filter(|c| !c.found).count();
    let is_whole = |c: &Cell| found_at(found, &c.rect).any(Found::is_whole);
    let card = |c: &Cell| c.looks.first().map(|look| look.card);
    let is_new = |i: &usize| {
        let cell = sure[*i];
        let is_copy = *i > 0 && card(sure[*i - 1]) == card(cell);
        !cell.found && !is_whole(cell) && (!cell.uncertain || is_copy)
    };
    let new = (0..sure.len()).filter(is_new).count();
    recovered >= unknown.max(1) && 2 * new > unknown
}

/// The cards found at the place of a card of a row.
fn found_at<'a>(found: &'a [Found], r: &'a Rect) -> impl Iterator<Item = &'a Found> {
    (found.iter()).filter(|f| center_dist(&f.rect, r) < SAME_PLACE * r.w)
}

/// Follows the copies fanned out from under the cards that can be seen whole: what can be seen of
/// each one looks the same as that part of the card, which tells more than its artwork (e.g. a side
/// without a drawing).
///
/// In a blurry photo, only the artwork can tell that nothing is over the top one: the cards next to
/// it that were recognized as another one, with the ones next to them, are corrected, but none is
/// added.
fn follow_whole(integral: &Integral, matcher: &Matcher, row: &mut Vec<Cell>, found: &[Found]) {
    let mut i = 0;
    while i + 1 < row.len() {
        let top = i;
        i += 1;
        let r = &row[top].rect;
        let artworks = matcher.artworks();
        let card = |f: &Found| artworks.card(&matcher.index.entries[f.entry].card_number);
        let is_seen = |f: &Found| {
            let is_sure = !f.uncertain && f.covered.is_none();
            is_sure && is_all_seen(&row[top], card(f))
        };
        let whole = found_at(found, r).find(|f| f.is_whole() || is_seen(f));
        let Some(whole) = whole.filter(|_| row[top].sure) else {
            continue;
        };
        let look = Look {
            card: card(whole),
            entry: whole.entry,
            ..row[top].looks[0]
        };
        let (whole, is_whole) = (whole.rect, whole.is_whole());
        // where a copy looks the most like it, about at this place
        let copy = |x: f32, over: &Rect| {
            let like = |(dx, dy): (f32, f32)| {
                let r = Rect {
                    x: x + dx * whole.w,
                    y: whole.y + dy * whole.w,
                    ..whole
                };
                Some((strip_likeness(integral, &whole, &r, over)?, r))
            };
            // (cards laid by hand are not all at the same height)
            let tries = (-4..=4).flat_map(|y| (-2..=2).map(move |x| (x, y)));
            let tries = tries.map(|(x, y)| (x as f32 * 0.015, y as f32 * 0.02));
            let best = (tries.filter_map(like)).max_by(|a, b| a.0.total_cmp(&b.0));
            best.filter(|best| best.0 >= LIKE_WHOLE).map(|(_, r)| r)
        };
        if !is_whole {
            while let Some(cell) = row.get(i)
                && cell.sure
                && !cell.found
                && !cell.alone
                && let Some(rect) = copy(cell.rect.x, &row[i - 1].hides)
            {
                if cell.looks[0].card != look.card {
                    row[i].rect = rect;
                    row[i].looks = vec![Look { rect, ..look }];
                    (row[i].all, row[i].uncertain) = (true, false);
                }
                i += 1;
            }
            continue;
        }
        let next = &row[top + 1];
        let Some(first) = copy(next.rect.x, &row[top].hides).filter(|_| !next.found) else {
            continue;
        };
        // (up to the next card found)
        let step = first.x - whole.x;
        let end = row[top + 1..].iter().find(|c| c.found);
        let is_before_end =
            |r: &Rect| end.is_none_or(|end| (end.rect.x - r.x) * step.signum() > 0.5 * step.abs());
        let mut copies = vec![first];
        while copies.len() < MOST_COPIES
            && let last = copies[copies.len() - 1]
            && let Some(next) = copy(last.x + step, &last)
            && is_before_end(&next)
        {
            copies.push(next);
        }
        let last = copies[copies.len() - 1];
        let replaced = (row[top + 1..].iter())
            .take_while(|c| !c.found && (c.rect.x - last.x) * step.signum() < 0.5 * step.abs())
            .count();
        let count = copies.len();
        // (the ones recognized before are kept)
        let known: Vec<Cell> = (row.drain(top + 1..top + 1 + replaced))
            .filter(|c| c.sure && c.looks[0].card == look.card)
            .collect();
        let copies = copies.into_iter().map(|rect| {
            let is_there = |c: &&Cell| (c.rect.x - rect.x).abs() < 0.5 * step.abs();
            known.iter().find(is_there).cloned().unwrap_or(Cell {
                rect,
                hides: rect,
                looks: vec![Look { rect, ..look }],
                found: false,
                sure: true,
                alone: false,
                all: true,
                like: true,
                placed: true,
                uncertain: false,
            })
        });
        row.splice(top + 1..top + 1, copies.collect::<Vec<_>>());
        i += count;
    }
}

/// Drops the cards that would be seen where there is another one that nothing is over (the ones of
/// the rows below are not looked at there).
fn drop_hidden(row: &mut [Cell], found: &[Found]) {
    for i in 0..row.len() {
        let r = &row[i].rect;
        let beside = i.checked_sub(1).and_then(|over| beside(r, &row[over]));
        let seen = beside.unwrap_or(*r).part([0.0, WINDOW[1], 1.0, WINDOW[3]]);
        let is_hidden = found.iter().any(|f| {
            let is_below = f.rect.y > r.y + 0.2 * r.h;
            !is_below && center_dist(&f.rect, r) >= 0.25 * r.w && f.hides(&seen)
        });
        if is_hidden && !row[i].found {
            (row[i].sure, row[i].alone) = (false, false);
        }
    }
}

/// Ends a row before a card alone far after the others: it is likely not one.
fn drop_far(row: &mut Vec<Cell>) {
    let Some(last) = row.iter().rposition(|c| c.sure) else {
        return;
    };
    let unknown = row[..last].iter().rev().take_while(|c| !c.sure).count();
    if unknown >= FAR && !row[last].found {
        row.truncate(last - unknown);
    }
}

/// Drops the cheers without another one next to them in a row of other cards.
fn drop_lone_cheers(row: &mut [Cell], is_cheer: impl Fn(&Cell) -> bool) {
    let cheers: Vec<bool> = row.iter().map(|c| c.sure && is_cheer(c)).collect();
    if row.iter().zip(&cheers).all(|(c, cheer)| *cheer || !c.sure) {
        return;
    }
    for i in 0..row.len() {
        let is_next = |j: Option<usize>| j.and_then(|j| cheers.get(j)) == Some(&true);
        let is_alone = !is_next(i.checked_sub(1)) && !is_next(Some(i + 1));
        if cheers[i] && !row[i].found && is_alone {
            (row[i].sure, row[i].alone) = (false, false);
        }
    }
}

/// How certain of some artwork a place without a card can be: the fewer cells can be seen, the
/// more artworks they look like.
fn noise(cells: usize) -> f32 {
    5.8 - 0.8 * ((cells as f32 - 12.0) / 3.0).clamp(0.0, 1.0)
}

/// How likely each place of a row is each card, by how certain it is of each one alone (a hidden
/// Markov model). The last one is for the places that can't be told, as certain as the noise.
fn likelihoods(certainty: &[Vec<f32>], noise: &[f32]) -> Vec<Vec<f32>> {
    // the logarithms of how often a card is the same as the one before it, a given other one, one
    // that can't be told, and another one that can't be told
    const SAME: f32 = -0.36;
    const OTHER: f32 = -7.0;
    const LOST: f32 = -2.0;
    const STILL_LOST: f32 = -0.7;
    let places = certainty.len();
    let lost = certainty.first().map_or(0, Vec::len);
    // (less than for independent cells)
    let here = |i: usize, card: usize| {
        let c = certainty[i].get(card).map_or(noise[i], |c| c.max(0.0));
        c * c / 4.0
    };
    let change = |from: usize, to: usize| match (from == to, to == lost) {
        (true, true) => STILL_LOST,
        (true, false) => SAME,
        (false, true) => LOST,
        (false, false) => OTHER,
    };
    let sum = |values: &[f32]| {
        let most = values.iter().copied().fold(f32::MIN, f32::max);
        most + values.iter().map(|v| (v - most).exp()).sum::<f32>().ln()
    };
    let all = |value: &dyn Fn(usize) -> f32| -> Vec<f32> { (0..=lost).map(value).collect() };
    let mut before: Vec<Vec<f32>> = vec![];
    for i in 0..places {
        let next = all(&|card| {
            here(i, card)
                + match before.last() {
                    Some(last) => sum(&all(&|from| last[from] + change(from, card))),
                    None if card == lost => LOST,
                    None => OTHER,
                }
        });
        before.push(next);
    }
    let mut after = vec![vec![0.0; lost + 1]; places];
    for i in (1..places).rev() {
        let last = all(&|card| sum(&all(&|to| after[i][to] + change(card, to) + here(i, to))));
        after[i - 1] = last;
    }
    (before.iter().zip(&after))
        .map(|(before, after)| {
            let both = all(&|card| before[card] + after[card]);
            let sum = sum(&both);
            both.iter().map(|b| (b - sum).exp()).collect()
        })
        .collect()
}

fn median(mut values: Vec<f32>) -> Option<f32> {
    let middle = values.len() / 2;
    (!values.is_empty()).then(|| *values.select_nth_unstable_by(middle, f32::total_cmp).1)
}

/// The pixels between two places.
fn span(from: f32, to: f32) -> std::ops::Range<usize> {
    from.max(0.0) as usize..to.max(0.0) as usize
}

/// A rectangle covers a point.
fn covers(r: &Rect, x: f32, y: f32) -> bool {
    let (dx, dy) = (x - r.x - r.w / 2.0, y - r.y - r.h / 2.0);
    let (sin, cos) = r.a.to_radians().sin_cos();
    let (u, v) = (dx * cos + dy * sin, dy * cos - dx * sin);
    u.abs() < r.w / 2.0 && v.abs() < r.h / 2.0
}

/// A card with its sleeve.
fn in_sleeve(r: &Rect) -> Rect {
    let sleeve = SLEEVE * r.w;
    Rect {
        x: r.x - sleeve,
        y: r.y - sleeve,
        w: r.w + 2.0 * sleeve,
        h: r.h + 2.0 * sleeve,
        a: r.a,
    }
}

pub(crate) fn center_dist(a: &Rect, b: &Rect) -> f32 {
    (a.x + a.w / 2.0 - b.x - b.w / 2.0).hypot(a.y + a.h / 2.0 - b.y - b.h / 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::{CardHasher, Entry, HashIndex};
    use hocg_fan_sim_assets_model::{ArtHash, CardRarity};
    use image::{Rgb, RgbImage};

    const W: i32 = 120;
    const H: i32 = 168;

    /// The color of a pixel of a sleeved card (from its corner), with a white border and an
    /// artwork of its own.
    fn card_pixel(x: i32, y: i32, art: u32) -> Rgb<u8> {
        let within =
            |margin: i32| (margin..W - margin).contains(&x) && (margin..H - margin).contains(&y);
        if !within(0) {
            return Rgb([70, 80, 160]);
        }
        if !within(5) {
            return Rgb([235; 3]);
        }
        // (smooth, so the lines are the ones of the cards)
        let noise = |x: i32, y: i32| {
            let v = (x as u32).wrapping_mul(374_761_393)
                ^ (y as u32).wrapping_mul(668_265_263)
                ^ art.wrapping_mul(97_531);
            let v = (v ^ (v >> 13)).wrapping_mul(1_274_126_177);
            ((v ^ (v >> 16)) & 0xff) as i32
        };
        const S: i32 = 14;
        let (column, row) = (x / S, y / S);
        let (u, v) = (x % S, y % S);
        let top = noise(column, row) * (S - u) + noise(column + 1, row) * u;
        let bottom = noise(column, row + 1) * (S - u) + noise(column + 1, row + 1) * u;
        let light = (top * (S - v) + bottom * v) / (S * S);
        Rgb([light as u8, (light / 2 + 40) as u8, (light / 2 + 60) as u8])
    }

    fn rect(x: i32, y: i32) -> Rect {
        Rect::upright(x as f32, y as f32, W as f32, H as f32)
    }

    /// A picture of cards laid one over the other (the last one on top).
    fn picture(w: u32, h: u32, cards: &[(i32, i32, u32)]) -> RgbImage {
        let mut picture = RgbImage::from_pixel(w, h, Rgb([25, 30, 28]));
        for &(left, top, art) in cards {
            for y in (top - 5).max(0)..(top + H + 5).min(h as i32) {
                for x in (left - 5).max(0)..(left + W + 5).min(w as i32) {
                    let pixel = card_pixel(x - left, y - top, art);
                    picture.put_pixel(x as u32, y as u32, pixel);
                }
            }
        }
        picture
    }

    fn matcher(arts: u32) -> Matcher {
        let hasher = CardHasher::new();
        let entries = (0..arts).map(|art| {
            let card = RgbImage::from_fn(W as u32, H as u32, |x, y| {
                card_pixel(x as i32, y as i32, art)
            });
            Entry {
                card_number: format!("{art:03}"),
                img_hash: String::new(),
                illustration_idx: 0,
                rarity: CardRarity::Common,
                hash: hasher.hash(&Integral::new(&card).crop(&rect(0, 0))),
                color: None,
                art: Some(ArtHash::of_image(W as usize, H as usize, card.as_raw())),
                whole: None,
                max_amount: 4,
                is_main: true,
            }
        });
        Matcher::new(HashIndex {
            entries: entries.collect(),
            arts: vec![],
            unique_arts: vec![],
        })
    }

    fn found((x, y, art): (i32, i32, u32)) -> Found {
        Found {
            rect: rect(x, y),
            dist: 0,
            entry: art as usize,
            second: ACCEPT,
            uncertain: false,
            shingled: false,
            covered: None,
            copies: 0,
            under: false,
            beside: None,
            stack: None,
        }
    }

    /// The cards recovered next to the ones found, from the left.
    fn recover(picture: &RgbImage, cards: &[Found]) -> Option<Vec<Found>> {
        let (w, h) = (picture.width() as usize, picture.height() as usize);
        let (edges, integral) = (Edges::new(picture), Integral::new(picture));
        let matcher = matcher(60);
        let mut shingles = Shingles::detect(&edges, cards, w, h)?;
        let mut steps = 0;
        while !shingles.step_row(&edges, &integral, &matcher, cards, w, h) {
            steps += 1;
            assert!(steps < 500);
        }
        let mut all = cards.to_vec();
        shingles.finish(&integral, &matcher, &mut all);
        let mut recovered = all.split_off(cards.len());
        recovered.sort_by(|a, b| a.rect.x.total_cmp(&b.rect.x));
        Some(recovered)
    }

    /// The recovered cards are these ones, where they are.
    fn assert_cards(recovered: &[Found], cards: &[(i32, i32, u32)]) {
        let arts: Vec<usize> = recovered.iter().map(|f| f.entry).collect();
        let expected: Vec<usize> = cards.iter().map(|c| c.2 as usize).collect();
        assert_eq!(arts, expected);
        for (f, &(x, y, _)) in recovered.iter().zip(cards) {
            let far = center_dist(&f.rect, &rect(x, y));
            assert!(far < 0.08 * W as f32, "{:?} is not at {x}, {y}", f.rect);
        }
    }

    /// A row that is not laid evenly, each card over the one at its left.
    const ROW: [(i32, i32, u32); 7] = [
        (40, 42, 3),
        (108, 40, 3),
        (170, 41, 8),
        (252, 40, 21),
        (310, 43, 21),
        (385, 40, 35),
        (450, 41, 12),
    ];

    #[test]
    fn a_row_is_recovered() {
        let recovered = recover(&picture(640, 250, &ROW), &[found(ROW[6])]).unwrap();
        assert_cards(&recovered, &ROW[..6]);
        // (the copies under a card are counted with it)
        let copies: Vec<_> = recovered.iter().map(|f| (f.under, f.copies)).collect();
        let (under, alone, top) = ((true, 0), (false, 0), (false, 1));
        assert_eq!(copies, [under, top, alone, under, top, alone]);
    }

    #[test]
    fn a_row_is_recovered_from_the_left() {
        let row = ROW.map(|(x, y, art)| (640 - W - x, y, art));
        let recovered = recover(&picture(640, 250, &row), &[found(row[6])]).unwrap();
        let mut expected = row[..6].to_vec();
        expected.reverse();
        assert_cards(&recovered, &expected);
    }

    #[test]
    fn a_row_under_another_is_recovered() {
        // (only the last card of the lower row was found)
        let above = [
            (45, 2),
            (112, 5),
            (180, 5),
            (245, 14),
            (320, 14),
            (385, 27),
            (452, 27),
        ]
        .map(|(x, art)| (x, 40, art));
        let below = ROW.map(|(x, y, art)| (x, y + 100, art));
        let cards: Vec<_> = above.into_iter().chain(below).collect();
        let recovered = recover(&picture(640, 350, &cards), &[found(below[6])]).unwrap();
        let (upper, lower): (Vec<_>, Vec<_>) = recovered.into_iter().partition(|f| f.rect.y < 90.0);
        assert_cards(&lower, &below[..6]);
        assert_cards(&upper, &above);
    }

    #[test]
    fn a_card_that_is_not_known_is_not_a_copy_of_the_next_ones() {
        // (its artwork is not in the database)
        let mut row = ROW;
        row[4].2 = 99;
        let recovered = recover(&picture(640, 250, &row), &[found(row[6])]).unwrap();
        let known: Vec<_> = row[..6].iter().copied().filter(|c| c.2 != 99).collect();
        assert_cards(&recovered, &known);
    }

    #[test]
    fn a_fanned_stack_is_not_a_row() {
        let stack = [40, 100, 160, 220, 280, 340].map(|x| (x, 40, 8));
        // (it looks like one, until its cards are known)
        let recovered = recover(&picture(640, 250, &stack), &[found(stack[5])]).unwrap();
        assert!(recovered.is_empty());
    }

    #[test]
    fn the_copies_fanned_the_other_way_are_not_a_row() {
        // (the ones under each card are at its right, nearly up to the next one)
        let stacks = [(20, 3), (190, 8), (360, 21), (530, 35)];
        let copies = |(x, art): (i32, u32)| [(x + 20, 40, art), (x + 10, 40, art), (x, 40, art)];
        let cards: Vec<_> = stacks.into_iter().flat_map(copies).collect();
        let tops: Vec<_> = stacks.iter().map(|&(x, art)| found((x, 40, art))).collect();
        let recovered = recover(&picture(700, 250, &cards), &tops);
        assert!(recovered.is_none_or(|recovered| recovered.is_empty()));
    }

    #[test]
    fn cards_next_to_each_other_are_not_shingled() {
        let grid: Vec<_> = (0..8)
            .map(|i| (20 + i % 4 * 135, 20 + i / 4 * 185, i as u32))
            .collect();
        let cards: Vec<Found> = grid.iter().copied().map(found).collect();
        assert!(recover(&picture(580, 400, &grid), &cards).is_none());
        // (even when some are not found)
        assert!(recover(&picture(580, 400, &grid), &cards[2..]).is_none());
    }

    #[test]
    fn a_card_alone_is_not_shingled() {
        assert!(recover(&picture(640, 250, &ROW[6..]), &[found(ROW[6])]).is_none());
    }

    #[test]
    fn copies_are_likely_next_to_each_other() {
        let noise = [5.0; 4];
        // a place that looks a bit like the first card, next to copies of it
        let likely = likelihoods(
            &[
                vec![9.0, 2.0],
                vec![5.5, 3.0],
                vec![9.0, 2.0],
                vec![2.0, 9.0],
            ],
            &noise,
        );
        assert!(likely[1][0] > 0.95, "{likely:?}");
        assert!(likely[3][1] > 0.99, "{likely:?}");
        // it is not a copy when it looks like another card
        let other = likelihoods(
            &[vec![9.0, 2.0], vec![1.0, 9.0], vec![9.0, 2.0]],
            &noise[..3],
        );
        assert!(other[1][1] > 0.99, "{other:?}");
    }

    /// A cell with a card at its place.
    fn cell(x: i32, art: usize, sure: bool) -> Cell {
        let rect = rect(x, 50);
        let look = Look {
            entry: art,
            card: art,
            rect,
            certainty: 9.0,
            score: 9.0,
            cells: 20,
        };
        Cell {
            rect,
            hides: in_sleeve(&rect),
            looks: vec![look],
            found: false,
            sure,
            alone: sure,
            all: true,
            like: true,
            placed: true,
            uncertain: false,
        }
    }

    #[test]
    fn the_copies_of_a_card_seen_whole_are_followed() {
        // 3 copies under a card at its left (the last one a bit lower), then another card
        let cards = [
            (40, 50, 7),
            (190, 57, 1),
            (220, 50, 1),
            (250, 50, 1),
            (280, 50, 1),
        ];
        let integral = Integral::new(&picture(500, 300, &cards));
        let matcher = matcher(10);
        let mut top = cell(280, 1, true);
        top.found = true;
        // (the first copy looks like another card, and the last one was not seen)
        let row = vec![
            top,
            cell(250, 4, true),
            cell(222, 1, true),
            cell(40, 7, true),
        ];
        let follow = |found: &[Found]| {
            let mut row = row.clone();
            follow_whole(&integral, &matcher, &mut row, found);
            let cards = row.iter().map(|c| (c.rect.x as i32, c.looks[0].entry));
            cards.collect::<Vec<_>>()
        };
        // (the ones recognized before are kept)
        let copies = [(280, 1), (250, 1), (222, 1), (190, 1), (40, 7)];
        assert_eq!(follow(&[found(cards[4])]), copies);
        // (only from a card that nothing is over)
        let mut covered = found(cards[4]);
        covered.uncertain = true;
        assert_eq!(follow(&[covered]).len(), row.len());
    }

    #[test]
    fn the_copies_of_a_card_of_a_blurry_photo_are_corrected() {
        // 2 copies under a card at its left (the last one a bit lower), then the table
        let cards = [(190, 57, 1), (220, 50, 1), (250, 50, 1)];
        let integral = Integral::new(&picture(500, 300, &cards));
        let matcher = matcher(10);
        let mut top = cell(250, 1, true);
        top.looks[0].cells = ALL_CELLS;
        top.looks[0].certainty = 20.0;
        let mut row = vec![top, cell(220, 4, true), cell(190, 4, true)];
        row[1].alone = false;
        row[2].alone = false;
        row.push(cell(160, 4, false));
        let mut blurry = found(cards[2]);
        blurry.dist = 120;
        let follow = |mut row: Vec<Cell>| {
            follow_whole(&integral, &matcher, &mut row, &[blurry.clone()]);
            row.iter().map(|c| c.looks[0].entry).collect::<Vec<_>>()
        };
        // (none is added)
        assert_eq!(follow(row.clone()), [1, 1, 1, 4]);
        // (a card that can be told alone is kept)
        let mut alone = row.clone();
        alone[1].alone = true;
        assert_eq!(follow(alone), [1, 4, 4, 4]);
        // (all of its artwork must be seen)
        row[0].looks[0].cells = 40;
        assert_eq!(follow(row), [1, 4, 4, 4]);
    }

    #[test]
    fn cards_apart_do_not_make_a_row() {
        // cards that can be seen whole, with things that look like others between them
        let whole = [(40, 50, 1), (240, 50, 2), (440, 50, 3)].map(found);
        let mut first = cell(40, 1, true);
        first.found = true;
        let mut other = cell(540, 8, true);
        other.uncertain = true;
        let mut row = vec![
            first,
            cell(140, 8, false),
            cell(240, 2, true),
            cell(340, 9, false),
            cell(440, 3, true),
            other,
        ];
        assert!(!is_recovered(&row, &whole));
        // (nor with only one that looks like a copy)
        let mut copy = cell(540, 3, true);
        copy.uncertain = true;
        row[5] = copy.clone();
        assert!(!is_recovered(&row, &whole));
        // (but the copies of a card can all be uncertain)
        row.push(copy);
        assert!(is_recovered(&row, &whole));
    }

    #[test]
    fn nothing_is_seen_over_a_card_seen_whole() {
        let mut row = vec![cell(100, 1, true), cell(150, 2, true), cell(400, 3, true)];
        drop_hidden(&mut row, &[found((100, 50, 1)), found((230, 50, 5))]);
        // (the first one is the card itself, and the last one is apart)
        assert_eq!([0, 1, 2].map(|i: usize| row[i].sure), [true, false, true]);
    }

    #[test]
    fn the_table_next_to_a_stack_is_not_a_copy() {
        // a card, and a copy under it at its left, then the table
        let picture = picture(500, 300, &[(100, 50, 1), (130, 50, 1)]);
        let integral = Integral::new(&picture);
        let (top, copy) = (rect(130, 50), rect(100, 50));
        let like = strip_likeness(&integral, &top, &copy, &in_sleeve(&top));
        assert!(like.is_some_and(|like| like > 0.8), "{like:?}");
        let table = rect(70, 50);
        let like = strip_likeness(&integral, &top, &table, &in_sleeve(&copy));
        assert!(like.is_some_and(|like| like < LIKE_TOP), "{like:?}");
    }
}
