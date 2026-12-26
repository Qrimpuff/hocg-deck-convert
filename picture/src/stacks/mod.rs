//! Counts the copies stacked under the cards of a photo.
//!
//! A deck laid out on a table often shows its copies in a fan: each copy is a bit further than
//! the card over it, so only a strip of it can be seen, along a side of the card on top. The
//! strip looks like the same strip of the card on top, which can be seen entirely: the copies
//! are found one after the other, from the card on top, until a strip doesn't look like it.

mod hidden;
mod strip;
mod view;

pub use hidden::Hidden;

use crate::around::{ANGLES, Around};
use crate::partial::{Artworks, Partial};
use crate::rect::Rect;
use hidden::{hidden, other_print, part, sideways};
use image::RgbImage;
use std::sync::Arc;
use strip::{Scratch, Strip, first_strip, next_strip};
use view::{ALL_SIDES, Place, Side, View};

/// Width of a card, in the pixels the strips are compared in.
const CARD_W: usize = 80;
/// A strip is compared in this many blocks along the side of the card, each moved a bit to its
/// best match (the copies are not exactly parallel).
const BLOCKS: usize = 8;
/// A strip needs this many blocks in the picture, not under another card.
const MIN_BLOCKS: usize = 4;
/// With fewer, a strip is ranked slightly lower than ones with more blocks.
const ENOUGH_BLOCKS: usize = 5;
const FEW_BLOCKS_PENALTY: f32 = 0.1;
/// Widths of a strip.
const MIN_STRIP: i32 = 7;
const MAX_STRIP: i32 = 40;
const WIDTHS: usize = (MAX_STRIP - MIN_STRIP + 1) as usize;
/// A copy is moved along the side of the copy before it by this much at most.
const MAX_SHIFT: i32 = 9;
const SHIFTS: usize = (2 * MAX_SHIFT + 1) as usize;
/// The sides of the card on top, from the sides of its rectangle (which is not exact).
const SIDES: [i32; 6] = [-5, -3, -1, 1, 3, 5];
/// The same in a fine view, with rows of half a pixel: the edges of sleeves are too thin for the
/// other one. Strips wider than this don't need it.
const FINE_STRIP: i32 = 24;
const FINE_SIDES: [i32; 9] = [-6, -4, -2, 0, 2, 4, 6, 8, 10];
/// The angles tried for a card, from the one of its rectangle.
const TURNS: [f32; 5] = [0.0, -2.5, 2.5, -5.0, 5.0];
/// How much wider a strip is at an end than in its middle.
const SLANTS: [i32; 5] = [0, -3, 3, -6, 6];
/// The pixels compared on each side of the strip.
const PAD: usize = 12;
/// How far from the card copies are searched.
const REACH: usize = CARD_W * 6;
/// Noise of a photo: blocks with less contrast than this can't match well.
const NOISE: f32 = 30.0;
/// More copies than this are something else (a pattern).
const MAX_COPIES: u32 = 20;

/// How different the artwork of a copy can be (see [`Strip::other_artwork`]), and what more costs.
const OTHER_ARTWORK: (f32, f32) = (0.1, 15.0);
/// The blocks of the artwork of a card, on its left and right sides, and the narrowest strip it
/// can be seen in.
const ARTWORK_BLOCKS: std::ops::Range<usize> = 1..5;
const OTHER_ARTWORK_STRIP: i32 = 14;
/// How much better the frame matches than the artwork, when it is another card.
const SAME_FRAME: f32 = 0.25;
/// How different the tint of the second most different block can be, and what more costs.
const OTHER_TINT: (f32, f32) = (22.0, 1.0);

/// How certain a card hidden under another one must be, and how much of its artwork must be seen.
const HIDDEN: f32 = 10.5;
const HIDDEN_CELLS: usize = 24;
/// How certain a copy of a different print must be, when the card is the one it looks like the
/// most, and how much of its artwork must be seen.
const SAME_CARD: f32 = 4.8;
const COLUMN: usize = 6;
/// How certain a copy turned sideways must be (the card must be the one it looks like the most),
/// and how much of its artwork must be seen.
const SIDEWAYS: f32 = 8.0;
const SIDEWAYS_CELLS: usize = 16;
const SIDEWAYS_ODDS: f32 = 6.0;
/// Under this score, a block that may be under another card is.
const COVERED: f32 = 0.25;
/// Maximum width of the strips of a different print.
const OTHER_PRINT_STRIP: i32 = 28;
/// The odds that a pair of strips of a different print needs, and with the strips after it.
const PAIR: f32 = 1.0;
const OTHER_PRINT: f32 = 6.0;
/// A strip counts for this much at most in the choice between two counts.
const MAX_ODDS: f32 = 3.0;
/// The least score, and score of its worst blocks, of a strip that tells the direction the
/// stacks of the picture are fanned in, and how much better than most other widths it is (a
/// plain strip matches with any width).
const CLEAR: (f32, f32) = (0.75, 0.55);
const DISTINCT: f32 = 0.25;

/// Cards in a main deck. When the count is off by a few, the most doubtful copies make up for it,
/// if they are this doubtful.
const MAIN_DECK: u32 = 50;
const MAX_OFF: u32 = 3;
const OFF_ODDS: f32 = 2.0;
/// Decks have more cards with all the copies they can have than with one less (about 1.7 times as
/// many).
const ALL_COPIES: f32 = 0.5;
/// A count less likely than this is as good as a guess: the copies are counted again all around the
/// card, if they are at least this sure (see [`Around::fan`]).
const GUESS: f32 = 3.0;
const SURE_FAN: f32 = 0.5;
/// How likely all the copies that a card can have must be to stop looking for others.
const FULL: f32 = 6.0;
/// The odds of the copies found around a card.
const FOUND_AROUND: f32 = 6.0;
/// When a first strip is wider than this, it isn't searched in the fine view.
const SKIP_FINE: i32 = 14;

/// A card that may have copies under it.
#[derive(Debug, Clone, Copy)]
pub struct Card {
    /// its number, in the [`Artworks`]
    pub number: usize,
    pub rect: Rect,
    /// what can be seen of it, without its sides under other cards
    pub seen: Rect,
    /// how many copies a deck can have
    pub max: u32,
    /// the card is in the main deck
    pub is_main: bool,
    /// the copies already recognized under it
    pub copies: u32,
}

impl Card {
    /// Whether it can have more copies than the ones already recognized.
    fn may_have_more(&self) -> bool {
        self.copies + 1 < self.max
    }

    /// Whether a side of the card isn't under other cards.
    fn is_open(&self, side: Side) -> bool {
        let (r, seen) = (&self.rect, &self.seen);
        let (dx, dy) = (
            seen.x + seen.w / 2.0 - r.x - r.w / 2.0,
            seen.y + seen.h / 2.0 - r.y - r.h / 2.0,
        );
        let (sin, cos) = r.a.to_radians().sin_cos();
        let (u, v) = (dx * cos + dy * sin, dy * cos - dx * sin);
        let (half, missing) = match side {
            Side::Left => (r.w, r.w / 2.0 + u - seen.w / 2.0),
            Side::Right => (r.w, r.w / 2.0 - u - seen.w / 2.0),
            Side::Top => (r.h, r.h / 2.0 + v - seen.h / 2.0),
            Side::Bottom => (r.h, r.h / 2.0 - v - seen.h / 2.0),
        };
        missing < 0.05 * half
    }
}

/// With two sides this close, the direction a stack is fanned in isn't clear.
const BOTH: f32 = 0.05;

/// The likely counts of the copies of a card, with how likely each is, compared to no copies.
#[derive(Debug, Clone, Default)]
struct Counts(Vec<(u32, f32)>);

impl Counts {
    fn add(&mut self, copies: u32, odds: f32) {
        match self.0.iter_mut().find(|(n, _)| *n == copies) {
            Some(count) => count.1 = count.1.max(odds),
            None => self.0.push((copies, odds)),
        }
    }

    fn best(&self) -> (u32, f32) {
        let best = self.0.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1));
        best.unwrap_or_default()
    }
}

/// The likely counts of the copies of a card the ways it is seen (at all the angles).
#[derive(Debug, Clone, Default)]
struct Views {
    seen: usize,
    /// the sum of the odds of each count
    sums: Vec<(u32, f32)>,
}

impl Views {
    fn add(&mut self, counts: &Counts, max: u32) {
        self.seen += usize::from(!counts.0.is_empty());
        for &(copies, odds) in &counts.0 {
            let copies = copies.min(max - 1);
            match self.sums.iter_mut().find(|(n, _)| *n == copies) {
                Some((_, sum)) => *sum += odds,
                None => self.sums.push((copies, odds)),
            }
        }
    }

    /// The odds of a count, on average.
    fn odds(&self, copies: u32) -> f32 {
        let sum = self.sums.iter().find(|(n, _)| *n == copies);
        sum.map_or(0.0, |(_, sum)| sum / self.seen.max(1) as f32)
    }
}

/// The copies that stick out of a side of a card.
#[derive(Default)]
struct Fan {
    copies: u32,
    /// how likely this count is, compared to no copies
    odds: f32,
    /// how much the last copy is moved along the side of the card
    shift: i32,
    /// kept matching past the allowed limit (a repeating background pattern, not a stack)
    pattern: bool,
    /// less likely counts
    others: Counts,
    /// what can be seen of the artworks of the copies
    parts: Vec<Partial>,
}

impl Fan {
    /// Counts the copies after a strip, that look like the card whose side is at `top`.
    #[allow(clippy::too_many_arguments)]
    fn follow(
        copies: u32,
        odds: f32,
        limit: u32,
        view: &mut View,
        top: i32,
        edge: &mut [i32; BLOCKS],
        strip: Strip,
        max_width: i32,
        collect_parts: bool,
        scratch: &mut Scratch,
    ) -> Self {
        let mut fan = Self {
            copies,
            odds: odds.min(MAX_ODDS),
            ..Self::default()
        };
        let mut before = vec![strip];
        loop {
            let last = before[before.len() - 1];
            fan.shift = last.shift;
            view.ensure_past(edge, max_width);
            let next = next_strip(view, top, edge, last.shift, &[0], max_width, false, scratch);
            if next.width == 0 {
                return fan;
            }
            let mut odds = next.next_odds(view.fine, &before) - next.other_tint();
            if matches!(view.on, Side::Left | Side::Right) {
                odds -= next.other_artwork();
            }
            // (a count that ends clearly is more likely)
            let end = (-odds).clamp(-MAX_ODDS, MAX_ODDS);
            if odds <= 0.0 {
                if odds > -MAX_ODDS && fan.copies < limit {
                    fan.others.add(fan.copies + 1, fan.odds + odds);
                }
                fan.odds += end;
                return fan;
            }
            if fan.copies >= limit {
                fan.pattern = true;
                return fan;
            }
            fan.others.add(fan.copies, fan.odds + end);
            fan.copies += 1;
            fan.odds += odds.min(MAX_ODDS);
            if collect_parts {
                fan.parts.push(part(view, edge, &next));
            }
            next.move_past(edge);
            before.push(next);
        }
    }
}

/// Counts the copies of a place. Also returns the width of the first one, and any card hidden
/// under it.
fn count_place(
    picture: &RgbImage,
    cards: &[Card],
    artworks: &Artworks,
    place: Place,
    direction: f32,
    cached_first: Option<Strip>,
    scratch: &mut Scratch,
) -> (Counts, Option<i32>, Option<Hidden>) {
    let on_side = matches!(ALL_SIDES[place.side], Side::Left | Side::Right);
    let mut view_opt = None;
    let first = match cached_first {
        Some(first) => first,
        None => {
            let view = View::new(picture, cards, place);
            let strip = first_strip(&view, scratch);
            view_opt = Some(view);
            strip
        }
    };
    let mut counts = Counts::default();
    let mut edge = [0; BLOCKS];
    let mut odds = first.first_odds(place.fine, place.turn, direction);
    if on_side {
        odds -= first.other_artwork();
    }
    let is_copy = first.width > 0 && odds > 0.0;
    if place.fine && (!is_copy || first.width > FINE_STRIP) {
        return (counts, None, None);
    }
    if !is_copy && (place.fine || direction <= 0.0) {
        return (counts, None, None);
    }
    let limit = (cards[place.card].max - 1).min(MAX_COPIES);
    let mut view = view_opt.unwrap_or_else(|| View::new(picture, cards, place));
    let mut fan = Fan::default();
    if is_copy {
        edge = [first.side; BLOCKS];
        first.move_past(&mut edge);
        fan = Fan::follow(
            1, odds, limit, &mut view, first.side, &mut edge, first, MAX_STRIP, false, scratch,
        );
        if fan.pattern {
            return (Counts::default(), None, None);
        }
        counts = std::mem::take(&mut fan.others);
        counts.add(fan.copies, fan.odds);
    }
    let width = is_copy.then_some(first.width);
    if place.fine || direction <= 0.0 {
        return (counts, width, None);
    }
    if place.turn.abs() < 3.0 {
        if let Some(hidden) = hidden(&mut view, cards, artworks, place, &[0; BLOCKS], 0) {
            return (Counts::default(), None, Some(hidden));
        }
        // (the last copies can be turned sideways, to show how many there are)
        let turned = sideways(&mut view, &edge, artworks, cards[place.card].number);
        if turned > 0 {
            counts.add(fan.copies + turned, fan.odds.max(0.0) + SIDEWAYS_ODDS);
            return (counts, width, None);
        }
        if is_copy && let Some(hidden) = hidden(&mut view, cards, artworks, place, &edge, fan.shift)
        {
            return (counts, width, Some(hidden));
        }
    }
    // The copies under these can be of a different print: one that looks more like the card than
    // like all the others...
    if place.turn.abs() < 3.0
        && fan.copies < limit
        && let Some((odds, strip)) = other_print(
            &mut view,
            &edge,
            artworks,
            cards[place.card].number,
            fan.shift,
        )
    {
        // (its artwork doesn't tell exactly where it ends)
        for wider in (-4..=6).step_by(2) {
            let strip = Strip {
                width: strip.width + wider,
                ..strip
            };
            let mut edge = edge;
            strip.move_past(&mut edge);
            let top = edge[BLOCKS / 2];
            let width = OTHER_PRINT_STRIP;
            let others = Fan::follow(
                1,
                odds,
                limit - fan.copies,
                &mut view,
                top,
                &mut edge,
                strip,
                width,
                false,
                scratch,
            );
            if !others.pattern {
                counts.add(fan.copies + others.copies, fan.odds.max(0.0) + others.odds);
            }
        }
    }
    // ...or two of them that look alike.
    if fan.copies + 2 <= limit {
        let sides: &[i32] = if is_copy { &[0] } else { &SIDES };
        view.ensure_past(&edge, 2 * OTHER_PRINT_STRIP + sides[sides.len() - 1]);
        let pair = next_strip(
            &view,
            0,
            &edge,
            fan.shift,
            sides,
            OTHER_PRINT_STRIP,
            true,
            scratch,
        );
        let odds = pair.first_odds(false, place.turn, direction);
        if odds > PAIR && pair.score >= pair.usual + DISTINCT {
            let mut parts = vec![];
            edge.iter_mut().for_each(|e| *e += pair.side);
            for _ in 0..2 {
                parts.push(part(&view, &edge, &pair));
                pair.move_past(&mut edge);
            }
            let top = edge[BLOCKS / 2];
            let mut others = Fan::follow(
                2,
                odds,
                limit - fan.copies,
                &mut view,
                top,
                &mut edge,
                pair,
                OTHER_PRINT_STRIP,
                true,
                scratch,
            );
            parts.append(&mut others.parts);
            // Require enough visible artwork to verify the pair belongs to this card rather than
            // a repeating playmat or tablecloth pattern.
            if !others.pattern {
                let art_bonus = match artworks.better_than(&parts, cards[place.card].number) {
                    Some(better) => Some((3.0 - 1.2 * (better as f32 + 1.0).ln()).max(-4.0)),
                    None if artworks.is_empty() && parts.iter().any(|p| p.cells() >= 6) => {
                        Some(1.0)
                    }
                    None => None,
                };
                if let Some(bonus) = art_bonus {
                    others.odds += bonus;
                    if others.odds > OTHER_PRINT {
                        counts.add(
                            fan.copies + others.copies,
                            fan.odds + others.odds - OTHER_PRINT,
                        );
                    }
                }
            }
        }
    }
    (counts, width, None)
}

/// A card whose copies are searched all around it.
#[derive(Debug, Clone, Copy)]
enum Recount {
    /// the ones that the search of strips can't find
    Missed(usize),
    /// its count is a guess: the card, and the angle
    Guess(usize, f32),
}

/// The count of the copies under the cards of a picture, a step at a time.
pub struct Stacks {
    picture: RgbImage,
    cards: Vec<Card>,
    artworks: Arc<Artworks>,
    /// the first strip of each side of the cards
    firsts: Vec<Strip>,
    /// where copies are then searched, with their direction
    places: Vec<(Place, f32)>,
    searched: usize,
    /// the cards hidden under the others (after them in the cards)
    hidden: Vec<Hidden>,
    /// the next place, the same one in a fine view, can't find more
    skip_fine: bool,
    /// the likely copies of each card, the way it is seen best
    counts: Vec<Counts>,
    /// the same for all the ways it is seen
    views: Vec<Views>,
    /// then the cards to look around of, how many were, and the surest count of the last one
    recounts: Option<Vec<Recount>>,
    recounted: usize,
    surest: (u32, f32),
    /// cached `Around` for the card currently being recounted (avoids rebuilding 6x for Guess)
    around_cache: Option<(usize, Around)>,
    scratch: Scratch,
}

impl Stacks {
    pub fn new(picture: RgbImage, cards: Vec<Card>, artworks: Arc<Artworks>) -> Self {
        let mut counts = Counts::default();
        counts.add(0, 0.0);
        Self {
            picture,
            counts: vec![counts; cards.len()],
            views: vec![Views::default(); cards.len()],
            cards,
            artworks,
            firsts: vec![],
            places: vec![],
            searched: 0,
            hidden: vec![],
            skip_fine: false,
            recounts: None,
            recounted: 0,
            surest: (0, 0.0),
            around_cache: None,
            scratch: Scratch::default(),
        }
    }

    /// Does a step of the count. Returns `true` when it is done.
    pub fn step(&mut self) -> bool {
        let sides = ALL_SIDES.len();
        let initial_cards = self.cards.len() - self.hidden.len();
        let firsts = initial_cards * sides;
        if self.firsts.len() < firsts {
            let i = self.firsts.len();
            let place = Place {
                card: i / sides,
                side: i % sides,
                turn: 0.0,
                fine: false,
            };
            // (nothing can be seen next to a side under other cards)
            self.firsts
                .push(if self.cards[place.card].is_open(ALL_SIDES[place.side]) {
                    let view = View::new(&self.picture, &self.cards, place);
                    first_strip(&view, &mut self.scratch)
                } else {
                    Strip::default()
                });
            if self.firsts.len() == firsts {
                self.places = self.places();
            }
        } else if let Some(&(place, direction)) = self.places.get(self.searched) {
            self.searched += 1;
            if !(place.fine && self.skip_fine || self.is_full(place.card)) {
                let cached_first = (place.turn == 0.0 && !place.fine && place.card < initial_cards)
                    .then(|| self.firsts[place.card * sides + place.side]);
                let (counts, width, hidden) = count_place(
                    &self.picture,
                    &self.cards,
                    &self.artworks,
                    place,
                    direction,
                    cached_first,
                    &mut self.scratch,
                );
                // (a stack is fanned in one direction)
                let card = &mut self.cards[place.card];
                if hidden.is_some() {
                    // its copies are over the other card
                    card.max = 1 + counts.best().0.min(card.max - 1);
                    self.counts[place.card].0.retain(|c| c.0 < card.max);
                }
                self.views[place.card].add(&counts, card.max);
                for (copies, odds) in counts.0 {
                    let copies = copies.min(card.max - 1);
                    self.counts[place.card].add(copies, odds - 0.1 * place.turn.abs());
                }
                if let Some(hidden) = hidden {
                    let card = self.cards.len();
                    self.cards.push(hidden.card);
                    self.counts.push(Counts(vec![(0, 0.0)]));
                    self.views.push(Views::default());
                    self.hidden.push(hidden);
                    if hidden.card.max > 1 {
                        let turns = TURNS.into_iter().flat_map(|t| [(t, false), (t, true)]);
                        self.places.extend(turns.map(|(turn, fine)| {
                            let place = Place {
                                card,
                                turn,
                                fine,
                                ..place
                            };
                            (place, direction)
                        }));
                    }
                }
                self.skip_fine = width.is_some_and(|w| w > SKIP_FINE);
            }
        } else {
            let recounts = match self.recounts.take() {
                Some(recounts) => recounts,
                None => self.recounts(),
            };
            if let Some(&recount) = recounts.get(self.recounted) {
                self.recounted += 1;
                self.recount(recount);
            }
            let is_done = self.recounted == recounts.len();
            if is_done {
                self.around_cache = None;
            }
            self.recounts = Some(recounts);
            return is_done;
        }
        false
    }

    /// Whether a card surely has all the copies it can: it isn't searched at the other angles.
    fn is_full(&self, card: usize) -> bool {
        let (copies, odds) = self.counts[card].best();
        copies + 1 >= self.cards[card].max && odds >= FULL
    }

    /// The cards to look around of, in a picture with stacks.
    fn recounts(&self) -> Vec<Recount> {
        let best: Vec<_> = self.counts.iter().map(Counts::best).collect();
        if best.iter().all(|(copies, _)| *copies == 0) {
            return vec![];
        }
        let mut recounts = vec![];
        for (card, (copies, odds)) in best.into_iter().enumerate() {
            if !self.cards[card].may_have_more() {
                continue;
            }
            if copies + 1 < self.cards[card].max || odds < GUESS {
                recounts.push(Recount::Missed(card));
            }
            if copies > 0 && odds < GUESS {
                recounts.extend(ANGLES.map(|angle| Recount::Guess(card, angle)));
            }
        }
        recounts
    }

    fn recount(&mut self, recount: Recount) {
        let (Recount::Missed(card) | Recount::Guess(card, _)) = recount;
        let needs_build = self
            .around_cache
            .as_ref()
            .is_none_or(|(cached, _)| *cached != card);
        if needs_build {
            let others = (self.cards.iter().enumerate()).filter(|(i, _)| *i != card);
            let Card { rect, seen, .. } = self.cards[card];
            let around = Around::new(&self.picture, others.map(|(_, c)| c.seen), rect, seen);
            self.around_cache = Some((card, around));
        }
        let around = &self.around_cache.as_ref().expect("populated above").1;
        let copies = match recount {
            Recount::Missed(_) => {
                let (counted, odds) = self.counts[card].best();
                let sleeves = around.sleeves();
                if sleeves > counted || odds < GUESS && sleeves > 0 {
                    sleeves
                } else if counted == 0 {
                    around.anywhere()
                } else {
                    0
                }
            }
            Recount::Guess(_, angle) => {
                let fan = around.fan(angle);
                if angle == ANGLES[0] || fan.1 > self.surest.1 {
                    self.surest = fan;
                }
                let is_last = angle == ANGLES[ANGLES.len() - 1];
                if is_last && self.surest.1 >= SURE_FAN {
                    self.surest.0
                } else {
                    0
                }
            }
        };
        if copies > 0 {
            let copies = copies.min(self.cards[card].max - 1);
            self.counts[card].add(copies, FOUND_AROUND);
        }
    }

    /// Where copies are searched: the stacks of a picture are mostly fanned in the same direction.
    fn places(&self) -> Vec<(Place, f32)> {
        let mut clear = [0; ALL_SIDES.len()];
        let firsts = self.firsts.as_chunks::<{ ALL_SIDES.len() }>().0;
        for firsts in firsts {
            let best =
                (0..firsts.len()).max_by(|&a, &b| firsts[a].score.total_cmp(&firsts[b].score));
            if let Some(side) = best
                && firsts[side].is_clear()
                // (between the stacks of a row, the strips of the next one can look like its own)
                && !(firsts.iter().enumerate())
                    .any(|(i, f)| i != side && f.is_clear() && f.score > firsts[side].score - BOTH)
            {
                clear[side] += 1;
            }
        }
        let total: u32 = clear.iter().sum();
        let directions = clear.map(|clear| {
            if total < 3 {
                0.0
            } else {
                (4.0 * clear as f32 / total as f32 - 1.0).clamp(-1.0, 1.0)
            }
        });
        let mut places = vec![];
        for (card, firsts) in firsts.iter().enumerate() {
            if !self.cards[card].may_have_more() {
                continue;
            }
            for (side, direction) in directions.into_iter().enumerate() {
                if !self.cards[card].is_open(ALL_SIDES[side]) {
                    continue;
                }
                let mut add = |turn, fine| {
                    places.push((
                        Place {
                            card,
                            side,
                            turn,
                            fine,
                        },
                        direction,
                    ))
                };
                if direction > 0.0 {
                    for turn in TURNS {
                        add(turn, false);
                        add(turn, true);
                    }
                } else if firsts[side].first_odds(false, 0.0, direction) > 0.0 {
                    // (in an unlikely direction, only what is already a copy is counted)
                    add(0.0, false);
                }
            }
        }
        places
    }

    /// From 0 to 1.
    pub fn progress(&self) -> f32 {
        let firsts = (self.cards.len() - self.hidden.len()) * ALL_SIDES.len();
        // (most cards are searched at all the angles in a direction)
        let places = match self.places.len() {
            0 => self.cards.len() * 2 * TURNS.len(),
            places => places,
        };
        let recounts = self.recounts.as_ref().map_or(self.cards.len(), Vec::len);
        let done = self.firsts.len() + self.searched + self.recounted;
        done as f32 / (firsts + places + recounts).max(1) as f32
    }

    /// The cards found hidden under the others.
    pub fn hidden(&self) -> &[Hidden] {
        &self.hidden
    }

    /// The likely counts of a card, with at least the copies already recognized under it.
    fn likely(&self, card: usize) -> Counts {
        let Card { copies, max, .. } = self.cards[card];
        let mut likely = Counts::default();
        for &(n, odds) in &self.counts[card].0 {
            likely.add(n.max(copies.min(max - 1)), odds);
        }
        likely
    }

    /// The number of copies of each card (then of the hidden ones), with the card on top (when done).
    pub fn copies(&self) -> Vec<u32> {
        let mut copies: Vec<u32> = (0..self.cards.len())
            .map(|card| 1 + self.likely(card).best().0)
            .collect();
        let main: Vec<usize> = (0..copies.len())
            .filter(|&i| self.cards[i].is_main)
            .collect();
        let total: u32 = main.iter().map(|&i| copies[i]).sum();
        let off = total.abs_diff(MAIN_DECK);
        if self.hidden.is_empty()
            && (1..=MAX_OFF).contains(&off)
            && let Some((cost, counts)) = self.counts_of_total(&main, MAIN_DECK)
            && cost <= OFF_ODDS * off as f32
        {
            for (i, count) in main.into_iter().zip(counts) {
                copies[i] = count;
            }
        }
        copies
    }

    /// The most likely counts of some cards with a total, and how much less likely than their
    /// best ones they are. A count can look better than another one at a single angle: what it
    /// looks like at all of them counts as much. Then all the copies of a card are more likely.
    fn counts_of_total(&self, cards: &[usize], total: u32) -> Option<(f32, Vec<u32>)> {
        let mut totals: Vec<Option<(f32, Vec<u32>)>> = vec![None; total as usize + 1];
        totals[0] = Some((0.0, vec![]));
        for &card in cards {
            let counts = self.likely(card);
            let odds = |copies: u32, odds: f32| {
                let all = match copies + 1 == self.cards[card].max {
                    true => ALL_COPIES,
                    false => 0.0,
                };
                // (the ones found around the card are not counted at these angles)
                let seen = match odds {
                    FOUND_AROUND => odds,
                    _ => (odds + self.views[card].odds(copies)) / 2.0,
                };
                seen + all
            };
            let best = counts.best();
            let best = odds(best.0, best.1);
            let mut next = vec![None; totals.len()];
            for (before, (cost, chosen)) in totals
                .iter()
                .enumerate()
                .filter_map(|(i, t)| Some((i, t.as_ref()?)))
            {
                for &(copies, seen) in &counts.0 {
                    let cost = cost + best - odds(copies, seen);
                    let Some(slot) = next.get_mut(before + 1 + copies as usize) else {
                        continue;
                    };
                    if slot.as_ref().is_none_or(|(c, _)| cost < *c) {
                        let mut chosen = chosen.clone();
                        chosen.push(1 + copies);
                        *slot = Some((cost, chosen));
                    }
                }
            }
            totals = next;
        }
        totals.pop()?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hocg_fan_sim_assets_model::ArtHash;
    use image::Rgb;

    const W: i32 = 100;
    const H: i32 = 140;

    /// The color of a pixel of a card, with a white border and an artwork of its own.
    fn card_pixel(x: i32, y: i32, art: i32) -> Rgb<u8> {
        if x < 4 || y < 4 || x >= W - 4 || y >= H - 4 {
            return Rgb([240; 3]);
        }
        let (x, y, art) = ((x / 5) as u32, (y / 5) as u32, art as u32);
        let mut v = x.wrapping_mul(374_761_393)
            ^ y.wrapping_mul(668_265_263)
            ^ art.wrapping_mul(2_147_483_647);
        v = (v ^ (v >> 13)).wrapping_mul(1_274_126_177);
        // (with a main color, like an artwork has)
        let channel = |k: u32| {
            let main = art.wrapping_mul(2_654_435_761) >> (8 * k) & 0xff;
            ((main + (v >> (8 * k) & 0xff)) / 2) as u8
        };
        Rgb([channel(1), channel(2), channel(3)])
    }

    /// The artworks of the cards (numbered by their art).
    fn artworks(arts: std::ops::Range<i32>) -> Arc<Artworks> {
        let hashes = arts.map(|art| {
            let pixels = (0..W * H).flat_map(|i| card_pixel(i % W, i / W, art).0);
            ArtHash::of_image(W as usize, H as usize, &pixels.collect::<Vec<_>>())
        });
        Arc::new(Artworks::of_hashes(hashes))
    }

    #[test]
    fn a_side_under_another_card_is_closed() {
        let rect = Rect {
            a: 4.0,
            ..card((50, 50), 0).rect
        };
        let mut covered = card((50, 50), 0);
        (covered.rect, covered.seen) = (rect, rect);
        assert!(ALL_SIDES.into_iter().all(|side| covered.is_open(side)));
        let (w, h) = (rect.w / 2.0, rect.h / 2.0);
        covered.seen = rect.with_sides(-w, -h, 0.2 * w, h);
        let open = ALL_SIDES.map(|side| covered.is_open(side));
        assert_eq!(open, [true, false, true, true]);
        covered.seen = rect.with_sides(-w, -0.5 * h, w, h);
        let open = ALL_SIDES.map(|side| covered.is_open(side));
        assert_eq!(open, [true, true, false, true]);
    }

    fn card((x, y): (i32, i32), number: usize) -> Card {
        let rect = Rect::upright(x as f32, y as f32, W as f32, H as f32);
        Card {
            rect,
            seen: rect,
            number,
            max: 4,
            is_main: true,
            copies: 0,
        }
    }

    /// 3 stacks fanned to the left, and their cards on top.
    const FANNED: [(i32, i32, i32); 6] = [
        (40, 30, 1),
        (60, 30, 1),
        (340, 30, 2),
        (360, 30, 2),
        (640, 30, 3),
        (660, 30, 3),
    ];

    #[test]
    fn a_different_card_under_a_card_is_found() {
        // a card, and 2 copies of another one that it covers half of
        let mut cards = FANNED.to_vec();
        cards.extend([(280, 210, 5), (300, 210, 5), (355, 210, 4)]);
        let tops = [
            card((60, 30), 1),
            card((360, 30), 2),
            card((660, 30), 3),
            card((355, 210), 4),
        ];
        let mut stacks = Stacks::new(table(&cards), tops.to_vec(), artworks(0..40));
        while !stacks.step() {}
        assert_eq!(stacks.copies(), [2, 2, 2, 1, 2]);
        let [hidden] = stacks.hidden() else {
            panic!("{:?}", stacks.hidden());
        };
        assert_eq!((hidden.card.number, hidden.entry, hidden.under), (5, 5, 3));
        assert!((hidden.card.rect.x - 300.0).abs() < 5.0);
    }

    #[test]
    fn a_missing_copy_is_the_likeliest_at_all_the_angles() {
        let tops = [card((60, 30), 1), card((360, 30), 2)];
        let mut stacks = Stacks::new(RgbImage::new(1, 1), tops.to_vec(), artworks(0..3));
        // the first one only looks like 3 copies at an angle, the other one is as close at all
        let angles = [
            [vec![(1, 5.8), (2, 0.2)], vec![(2, 7.2), (3, 4.8)]],
            [vec![(1, 4.5), (2, 1.5)], vec![(2, 6.3), (3, 5.6)]],
            [vec![(1, 4.6), (2, 1.4)], vec![(2, 5.3), (3, 4.8)]],
            [vec![(1, 0.0), (2, 5.4)], vec![(2, 5.8), (3, 5.4)]],
        ];
        for angle in angles {
            for (i, counts) in angle.into_iter().enumerate() {
                let counts = Counts(counts);
                stacks.views[i].add(&counts, 4);
                for (copies, odds) in counts.0 {
                    stacks.counts[i].add(copies, odds);
                }
            }
        }
        let (_, counts) = stacks.counts_of_total(&[0, 1], 6).unwrap();
        assert_eq!(counts, [2, 4]);
    }

    #[test]
    fn copies_turned_sideways_are_counted() {
        let mut picture = table(&FANNED);
        // 2 copies with their top to the left, the one below first, and the card on top
        for top in [270, 250] {
            for y in 0..H {
                for x in 0..W {
                    let pixel = card_pixel(x, y, 4);
                    picture.put_pixel((310 + y) as u32, (top + W - 1 - x) as u32, pixel);
                }
            }
        }
        for y in 0..H {
            for x in 0..W {
                picture.put_pixel((365 + x) as u32, (230 + y) as u32, card_pixel(x, y, 4));
            }
        }
        let tops = [
            card((60, 30), 1),
            card((360, 30), 2),
            card((660, 30), 3),
            card((365, 230), 4),
        ];
        let mut stacks = Stacks::new(picture, tops.to_vec(), artworks(0..40));
        while !stacks.step() {}
        assert_eq!(stacks.copies(), [2, 2, 2, 3]);
    }

    #[test]
    fn a_copy_at_another_angle_on_another_side_is_counted() {
        let mut picture = table(&FANNED);
        // (the others are fanned to the left)
        let copy = Rect {
            a: 13.0,
            ..Rect::upright(445.0, 215.0, W as f32, H as f32)
        };
        for y in -H / 2 * 2..H {
            for x in -W / 2 * 2..W {
                let (px, py) = copy.at(x as f32 / 2.0, y as f32 / 2.0);
                let pixel = card_pixel((x + W) / 2, (y + H) / 2, 4);
                picture.put_pixel(px as u32, py as u32, pixel);
            }
        }
        for (x, y) in (0..H).flat_map(|y| (0..W).map(move |x| (x, y))) {
            picture.put_pixel((400 + x) as u32, (220 + y) as u32, card_pixel(x, y, 4));
        }
        let tops = [
            card((60, 30), 1),
            card((360, 30), 2),
            card((660, 30), 3),
            card((400, 220), 4),
        ];
        let mut stacks = Stacks::new(picture, tops.to_vec(), artworks(0..40));
        while !stacks.step() {}
        assert_eq!(stacks.copies(), [2, 2, 2, 2]);
    }

    #[test]
    fn plain_sleeves_under_a_card_are_counted() {
        let tops = [
            card((60, 30), 1),
            card((360, 30), 2),
            card((660, 30), 3),
            card((400, 220), 4),
        ];
        let count = |sleeves: &[(i32, i32)]| {
            let mut picture = table(&FANNED);
            for &(left, top) in sleeves {
                for (x, y) in (0..H).flat_map(|y| (0..W).map(move |x| (x, y))) {
                    let is_edge = x < 2 || y < 2 || x >= W - 2 || y >= H - 2;
                    let pixel = Rgb([if is_edge { 70 } else { 25 }; 3]);
                    picture.put_pixel((left + x) as u32, (top + y) as u32, pixel);
                }
            }
            for (x, y) in (0..H).flat_map(|y| (0..W).map(move |x| (x, y))) {
                picture.put_pixel((400 + x) as u32, (220 + y) as u32, card_pixel(x, y, 4));
            }
            let mut stacks = Stacks::new(picture, tops.to_vec(), artworks(0..40));
            while !stacks.step() {}
            stacks.copies()[3]
        };
        assert_eq!(count(&[(440, 212), (420, 216)]), 3);
        // (one could be a part of the table)
        assert_eq!(count(&[(420, 216)]), 1);
        assert_eq!(count(&[]), 1);
    }

    /// A table with cards (left, top, art), from the one at the bottom to the one on top.
    fn table(cards: &[(i32, i32, i32)]) -> RgbImage {
        let mut picture = RgbImage::from_fn(900, 400, |x, y| {
            let v = 60 + ((x * 7 + y * 13) % 11) as u8;
            Rgb([v, v + 5, v + 10])
        });
        for &(left, top, art) in cards {
            for y in 0..H {
                for x in 0..W {
                    let pixel = card_pixel(x, y, art);
                    picture.put_pixel((left + x) as u32, (top + y) as u32, pixel);
                }
            }
        }
        picture
    }

    fn count(picture: RgbImage, cards: &[(i32, i32)]) -> Vec<u32> {
        let cards = cards.iter().map(|&at| card(at, 0)).collect();
        let mut stacks = Stacks::new(picture, cards, Arc::new(Artworks::default()));
        while !stacks.step() {}
        stacks.copies()
    }

    #[test]
    fn copies_fanned_under_a_card_are_counted() {
        // 4 copies to the left, 3 copies to the top, and a card alone
        let picture = table(&[
            (100, 150, 1),
            (119, 151, 1),
            (136, 149, 1),
            (155, 150, 1),
            (400, 100, 2),
            (401, 122, 2),
            (400, 145, 2),
            (650, 150, 3),
        ]);
        let cards = [(155, 150), (400, 145), (650, 150)];
        assert_eq!(count(picture, &cards), [4, 3, 1]);
    }

    #[test]
    fn other_cards_under_a_card_are_not_copies() {
        let picture = table(&[(100, 150, 1), (120, 150, 2), (140, 150, 3), (500, 150, 4)]);
        assert_eq!(count(picture, &[(140, 150), (500, 150)]), [1, 1]);
    }

    #[test]
    fn cards_side_by_side_are_not_stacked() {
        let cards = [(100, 150), (205, 150), (310, 150)];
        let picture = table(&cards.map(|(x, y)| (x, y, 1)));
        assert_eq!(count(picture, &cards), [1, 1, 1]);
    }

    #[test]
    fn different_print_copies_under_a_card_are_counted() {
        // Dominant fan direction to the left (3 clear same-print stacks), plus:
        // - 1 alt-art on top + 3 identical regular prints underneath -> 4 copies
        // - 2 prints of A + 2 prints of B underneath -> 4 copies
        let picture = table(&[
            // 3 clear stacks to establish dominant `Left` direction
            (100, 30, 1),
            (119, 30, 1),
            (138, 30, 1),
            (340, 30, 2),
            (359, 30, 2),
            (378, 30, 2),
            (580, 30, 3),
            (599, 30, 3),
            (618, 30, 3),
            // [A (top), B, B, B]
            (100, 210, 11),
            (119, 210, 11),
            (138, 210, 11),
            (157, 210, 10),
            // [C (top), C, D, D]
            (380, 210, 21),
            (399, 210, 21),
            (418, 210, 20),
            (437, 210, 20),
            // lone card
            (680, 210, 30),
        ]);
        let cards = [
            (138, 30),
            (378, 30),
            (618, 30),
            (157, 210),
            (437, 210),
            (680, 210),
        ];
        assert_eq!(count(picture, &cards), [3, 3, 3, 4, 4, 1]);
    }

    #[test]
    fn doubtful_copies_make_up_for_a_few_missing() {
        let card = card((0, 0), 0);
        let copies = |least: f32| {
            let mut stacks = Stacks::new(
                RgbImage::new(1, 1),
                vec![card; 13],
                Arc::new(Artworks::default()),
            );
            // 12 stacks of 4, and a last one that can be 1 or 2 copies
            for (i, counts) in stacks.counts.iter_mut().enumerate() {
                counts.add(1, if i < 12 { 1.0 } else { least });
                counts.add(3, if i < 12 { 9.0 } else { -9.0 });
            }
            stacks.copies()
        };
        let mut expected = [4; 13];
        expected[12] = 2;
        assert_eq!(copies(-1.0), expected);
        expected[12] = 1;
        assert_eq!(copies(-5.0), expected);
    }

    #[test]
    fn recognized_copies_are_kept_to_make_up_for_the_others() {
        // 13 cards, 12 of them with their 3 copies recognized, and one that likely has 2 more
        let cards: Vec<Card> = (0..13)
            .map(|i| Card {
                copies: if i < 12 { 3 } else { 0 },
                ..card((0, 0), i)
            })
            .collect();
        let mut stacks = Stacks::new(RgbImage::new(1, 1), cards, Arc::new(Artworks::default()));
        stacks.counts[12].add(2, 1.0);
        stacks.counts[12].add(1, 0.5);
        let copies = stacks.copies();
        assert_eq!((&copies[..12], copies[12]), (&[4; 12][..], 2));
    }

    #[test]
    fn no_cards() {
        assert!(count(table(&[]), &[]).is_empty());
    }

    #[test]
    fn the_table_is_not_a_copy_of_another_print() {
        let place = |card| Place {
            card,
            side: 0,
            turn: 0.0,
            fine: false,
        };
        let is_table = |picture: &RgbImage, cards: &[Card], card| {
            let mut view = View::new(picture, cards, place(card));
            view.ensure_past(&[0; BLOCKS], MAX_STRIP);
            hidden::is_table(&view, &[0; BLOCKS], hidden::TABLE_STRIP)
        };
        // a card alone, and one with a copy under it at its left
        let cards = [card((300, 100), 0), card((600, 100), 1)];
        let mut picture = table(&[(300, 100, 0), (575, 100, 2), (600, 100, 1)]);
        assert!(is_table(&picture, &cards, 0));
        assert!(!is_table(&picture, &cards, 1));
        // (the shadow of the card is on the table)
        for (x, y) in (100..100 + H as u32).flat_map(|y| (296..300).map(move |x| (x, y))) {
            picture.put_pixel(x, y, Rgb([15; 3]));
        }
        assert!(is_table(&picture, &cards, 0));
    }
}
