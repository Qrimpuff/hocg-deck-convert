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
use crate::partial::{Artworks, Partial, Ranked};
use crate::rect::{CARD_RATIO, Rect};
use hocg_fan_sim_assets_model::art_hash::{SAMPLES, WINDOW};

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
/// How certain a card must be with the ones next to it.
const LIKELY: f32 = 4.5;
/// How likely it must be, among the other cards.
const LIKELIHOOD: f32 = 0.9;
/// How much more certain the copies of a card must be than any other card, on average.
const RUN_MARGIN: f32 = 0.8;
/// How far a card can be from where the lines place it, in card widths.
const NEAR: f32 = 0.12;
/// The different cards of a row that overlap, and all of them, to show the cards are shingled.
const MIN_DIFFERENT: usize = 3;
const MIN_ROW: usize = 5;
/// How much of the side of a card its line must be on, at least.
const MIN_LINE: f32 = 0.7;
/// The smallest cards looked for, in pixels.
const MIN_WIDTH: f32 = 40.0;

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
    /// the row being walked, and the width of its cards (the rows of a photo are not all as
    /// large)
    row: Vec<Cell>,
    row_cw: f32,
    cheers: bool,
    /// the rows walked, the lowest one first
    rows: Vec<Vec<Cell>>,
    /// a row over the last one was looked for
    scanned: bool,
    /// the cards are laid one by one (not stacked)
    tight: bool,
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
        const N: usize = SAMPLES.0 * SAMPLES.1;
        let px: [f32; SAMPLES.0] = std::array::from_fn(|i| {
            r.x + r.w * (WINDOW[0] + WINDOW[2] * (i as f32 + 0.5) / SAMPLES.0 as f32)
        });
        let py: [f32; SAMPLES.1] = std::array::from_fn(|i| {
            r.y + r.h * (WINDOW[1] + WINDOW[3] * (i as f32 + 0.5) / SAMPLES.1 as f32)
        });
        let over: Vec<&Rect> = over.iter().filter(|o| o.overlap(r) > 0.0).collect();
        let light = (self.integral).light(r, WINDOW, SAMPLES.0, SAMPLES.1);
        let seen: [Option<f32>; N] = std::array::from_fn(|k| {
            let (x, y) = (px[k % SAMPLES.0], py[k / SAMPLES.0]);
            let inside = x >= 0.0 && y >= 0.0 && x < self.w && y < self.h;
            (inside && !over.iter().any(|o| covers(o, x, y))).then_some(light[k])
        });
        Partial::new_min(&seen, MIN_CELLS)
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
        over: &[Rect],
        steps: &[f32],
        bonus: &dyn Fn(&Rect) -> f32,
    ) -> Option<Look> {
        let look = |r: &Rect| {
            // (a card with its side out of the picture can't be placed)
            if !(0.0..self.w).contains(&self.side(r)) {
                return None;
            }
            let part = self.part(r, over)?;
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
        let seen: Vec<(Rect, f32, Partial)> = places
            .iter()
            .filter_map(|&(r, bonus)| Some((r, bonus, self.part(&r, over)?)))
            .collect();
        let parts: Vec<&Partial> = seen.iter().map(|s| &s.2).collect();
        let bonuses: Vec<f32> = seen.iter().map(|s| s.1).collect();
        let ranked = (self.artworks).rank(&parts, &bonuses, 3.0, self.cheers);
        let mut looks: Vec<Look> = ranked
            .iter()
            .take(8)
            .take_while(|r| r.certainty > ranked[0].certainty - 3.0)
            .filter_map(|r| self.fit(r.card, seen[r.part].0, over, &[0.018, 0.009], bonus))
            .collect();
        looks.sort_by(|a, b| b.score.total_cmp(&a.score));
        let best = *looks.first()?;
        // what else looks like it there
        let part = self.part(&best.rect, over)?;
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

    /// Looks for the card under the last one of a row, at all the places it can be. It is more
    /// likely as far as the others (with a weight).
    fn locate(&self, last: &Rect, over: &[Rect], usual: Option<(f32, f32)>) -> Option<Cell> {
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
        let (looks, margin) = self.recognize(&places, over, &|r| bonus(step_of(r)))?;
        let best = looks[0];
        let sure = is_sure(&best, margin);
        let like = best.certainty >= 7.0 && margin >= 1.0;
        let (mut rect, mut placed) = (best.rect, true);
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
        }
        Some(Cell {
            rect,
            hides: self.hides(&rect, over),
            looks,
            found: false,
            sure,
            alone: sure,
            like,
            placed,
            uncertain: false,
        })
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
        if i == 0 || cell.sure {
            let there = |&card: &usize| self.fit(card, cell.rect, over, &[], &|_| 0.0);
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
                    .chain(before.filter_map(|l| self.fit(card, l.rect, over, &[], &bonus)))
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
                *look = self.fit(l.card, l.rect, over, &[0.018, 0.009], &bonus);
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
            row: vec![],
            row_cw: cw,
            cheers: false,
            rows: vec![],
            scanned: true,
            tight: false,
        })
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
        let artworks = matcher.artworks();
        let view = |cw: f32, slack: f32, cheers: bool| View {
            edges,
            integral,
            artworks: &artworks,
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
                if !self.scanned || self.next < self.starts.len() {
                    return false;
                }
                // (the cards on top can be at the left)
                if self.rows.is_empty() && self.dir < 0.0 {
                    let right = Self::toward(edges, found, (w, h), self.cw, 1.0);
                    return right.map(|right| *self = right).is_none();
                }
                return true;
            };
            self.row_cw = start.rect.w;
            self.cheers = start.looks.first().is_some_and(|look| {
                let entry = &matcher.index.entries[look.entry];
                !entry.is_main && entry.max_amount > 1
            });
            self.row.push(start);
            return false;
        }
        let view = view(self.row_cw, 0.08, self.cheers);
        let below = self.below(self.row[0].rect.y, found);
        if let Some(cell) = self.next_cell(&view, &below) {
            self.row.push(cell);
            return false;
        }
        // the row is walked
        let mut row = std::mem::take(&mut self.row);
        let shingled = overlapping(&view, &row, false);
        let tight = overlapping(&view, &row, true);
        if !shingled && self.rows.is_empty() {
            return false;
        }
        settle(&view, &mut row, &below);
        while row.last().is_some_and(|c| !c.sure) {
            row.pop();
        }
        if row.iter().filter(|c| c.sure).count() < MIN_DIFFERENT {
            return false;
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
        self.tight |= tight;
        self.rows.push(row);
        self.scanned = false;
        false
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
        if !self.scanned {
            self.scanned = true;
            if let Some(start) = self.row_above(view, found) {
                return Some(start);
            }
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
        let look = view.fit(card, from, &below, &[0.036, 0.018, 0.009], &|_| 0.0)?;
        Some(Cell {
            found: true,
            ..start(view, vec![look], &below)
        })
    }

    /// The first card of a row without any card found, above the last one.
    fn row_above(&self, view: &View, found: &[Found]) -> Option<Cell> {
        let (cw, ch) = (self.cw, self.ch);
        let end = self.rows.last()?[0].rect;
        let walked = self.rows.iter().map(|row| row[0].rect.y);
        let others = self.starts.iter().flatten().map(|&i| found[i].rect.y);
        let next = walked.chain(others).filter(|&y| y < end.y - 0.25 * ch);
        let next = next.fold(-0.35 * ch, f32::max);
        let top = (end.y - 1.1 * ch).max(next + 0.25 * ch);
        let bottom = end.y - 0.3 * ch;
        if top >= bottom {
            return None;
        }
        if let Some(start) = self.scan(view, (top, bottom), end.x, found) {
            return Some(start);
        }
        // (with a reflection on the card on top, the others can still be recognized)
        let spacings = (self.rows.windows(2)).map(|r| r[0][0].rect.y - r[1][0].rect.y);
        let y = end.y - median(spacings.collect())?;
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
        is_sure(&looks[0], margin).then(|| start(view, looks, &below))
    }

    /// The next card of the row, if there can be one.
    fn next_cell(&self, view: &View, below: &[Rect]) -> Option<Cell> {
        let last = self.row.last()?;
        let side = view.side(&last.rect);
        let room = if self.dir < 0.0 { side } else { view.w - side };
        let since =
            |known: fn(&Cell) -> bool| (self.row.iter().rev()).take_while(|c| !known(c)).count();
        let missed = since(|c| c.sure);
        // (the other rows show how long this one can be)
        let within = self.rows.iter().any(|row| {
            let end = row.iter().rfind(|c| c.sure);
            end.is_some_and(|c| (view.side(&c.rect) - side) * self.dir > 0.1 * self.cw)
        });
        let ended = room < 0.5 * STEPS.0 * self.cw
            || self.row.len() > 30
            || (since(|c| c.sure || c.like) >= 3 && !within)
            || (since(|c| c.sure || c.placed) >= 4 && missed >= 8)
            || missed >= 12;
        if ended {
            return None;
        }
        let over: Vec<Rect> = below.iter().copied().chain([last.hides]).collect();
        let cell = view.locate(&last.rect, &over, self.usual_step(view))?;
        let met = |c: &Cell| center_dist(&c.rect, &cell.rect) < 0.35 * self.cw;
        (!self.rows.iter().flatten().any(met)).then_some(cell)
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

    /// The cards recovered.
    pub(crate) fn finish(self) -> Vec<Found> {
        let cells = self.rows.into_iter().flatten();
        cells
            .filter(|c| c.sure && !c.found)
            .map(|c| Found {
                rect: c.rect,
                dist: ACCEPT,
                entry: c.looks[0].entry,
                second: ACCEPT,
                uncertain: c.uncertain,
                shingled: self.tight,
                covered: None,
            })
            .collect()
    }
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
/// of a card also overlap. When a card can't be told between two others, they are apart if the
/// cards must be `tight`.
fn overlapping(view: &View, row: &[Cell], tight: bool) -> bool {
    let next = |a: &Cell, b: &Cell| {
        let step = (view.side(&a.rect) - view.side(&b.rect)).abs();
        step < OVERLAP * view.cw && (!tight || (a.alone && b.alone))
    };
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
            cell.uncertain = look.certainty < 6.5 || likelihood < 0.995;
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

fn center_dist(a: &Rect, b: &Rect) -> f32 {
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
                illustration_idx: 0,
                rarity: CardRarity::Common,
                hash: hasher.hash(&Integral::new(&card).crop(&rect(0, 0))),
                color: None,
                art: Some(ArtHash::of_image(W as usize, H as usize, card.as_raw())),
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
        let mut recovered = shingles.finish();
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
        assert!(recovered.iter().all(|f| f.shingled));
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
}
