//! Finds the cards of a photo with small neural networks: where they are (see [`crate::net`]), then
//! which ones they are by what can be seen of each (see [`crate::reader`]).

use crate::counter::Counter;
use crate::crop::{Colors, INSIDE, MARGIN, Mask, SQUARES, Side, mask};
use crate::hash::HashIndex;
use crate::locate::{self, Map, OUTPUTS};
use crate::matcher::{ACCEPT, Found};
use crate::net::{MULTIPLE, Net, Run};
use crate::outlines::Outline;
use crate::placer::{AROUND, Placer};
use crate::plane::Plane;
use crate::quad::Quad;
use crate::reader::{Reader, Scores, Told};
use crate::rect::{CARD_RATIO, Rect};
use hocg_fan_sim_assets_model::card_codes::CardCodes;
use image::RgbImage;
use image::imageops::{self, FilterType};
use std::collections::HashMap;

/// The longest side of the picture the network looks at, then of the one it looks at closer: more
/// is seen of small cards and of the ones in a pile, and less of large ones.
pub(crate) const LONGEST: [u32; 2] = [1024, 1536];
/// How much of a card must be seen to tell which one it is.
const LEAST_SEEN: f32 = 0.03;
/// How likely a card must be the one it looks like.
const SURE: f32 = 0.85;
/// The same, when only the closer look tells that it is this card.
const SURE_ALONE: f32 = 0.94;
/// It takes a closer look when a card with at least this much of it seen is not sure, for the cards
/// with at least this much of them seen there.
const DOUBTFUL: f32 = 0.1;
const LEAST_CLOSER: f32 = 0.06;
/// With more of it seen than this, it is not under another card.
const WHOLE: f32 = 0.9;
/// With more of it seen than this, it is known where it is on the table.
const FLAT: f32 = 0.85;
/// A card partly under another one is the same card about this many times more often than any other
/// (in logarithms: half of the time, among 1500 cards).
const USUAL: f32 = 7.3;
/// Where a card is is told again when a corner of it was this far (in card widths), this many times.
const FAR: f32 = 0.1;
const TRIES: usize = 3;
/// The cards are the same way up when this many times more are: with less of it seen than this, a
/// card is not told to be upside down alone.
const USUAL_WAY: u32 = 5;
const UNKNOWN_WAY: f32 = 0.4;
/// One the other way is less likely to be any card (in logarithms).
const UNUSUAL_WAY: f32 = 4.0;
/// Two cards are of the same stack when they are this close (in card widths), about as large, and
/// turned about the same way (in degrees).
const STACK: f32 = 0.8;
const STACK_TURN: f32 = 20.0;
const COPY_SIZE: std::ops::Range<f32> = 0.8..1.25;
/// Two parts of a card this close are of the same copy (in card widths). What is seen closer to the
/// first card can also be of its own sleeve.
const SAME_PLACE: f32 = 0.08;
/// The side of a copy that was found is seen at most this far from there (in card widths).
const SAME_SIDE: f32 = 0.1;

/// There can be copies next to a side of a card when this much of what is there is of cards, this
/// close to it (in card widths).
const NEXT_TO: f32 = 0.3;
const CLOSE: [f32; 3] = [0.03, 0.05, 0.08];
/// It is looked at in this many places along a side, and this far inside of the lines next to it.
const POINTS: usize = 12;
const INSIDE_LINE: f32 = 0.03;
/// The copies are looked for further away when one is this far (in card widths).
const FURTHER: f32 = 1.05;
/// The side of a copy is this far from the ones of the others, and from the first card (in card
/// widths), and is there when it is this likely.
const NEXT_COPY: f32 = 0.04;
const LIKELY: f32 = 0.5;
/// The first one is there when it is this likely in this photo. This part of the cards have copies
/// under them, where the network learned; a photo is taken to be as usual, as if that many more
/// cards were seen in it.
const LIKELY_FIRST: f32 = 0.8;
const WITH_COPIES: f32 = 0.58;
const AS_USUAL: f32 = 3.0;
/// Cards less wide than this (in pixels) are not read well.
const SMALLEST: f32 = 50.0;
/// In a picture made by a computer, most of the cards are this straight (in degrees), as large as
/// the others, and of the right shape.
const MOST: f32 = 0.75;
const STRAIGHT: f32 = 0.41;
const SAME_SIZE: f32 = 0.015;
const SAME_SHAPE: f32 = 0.025;
/// With this many of them, they are about as straight, and of about the right shape.
const DECKS: usize = 90;
const DECKS_STRAIGHT: f32 = 0.45;
const DECKS_SHAPE: f32 = 0.05;
/// How much of the time it takes to look for the cards, then to tell which ones they are, then to do
/// it again closer.
const LOOKING: f32 = 0.2;
const PLACING: f32 = 0.05;
const TELLING: f32 = 0.25;
const LOOKING_CLOSER: f32 = 0.35;
const ADDING: f32 = 0.05;
const SIDES: [Side; 4] = [Side::Left, Side::Top, Side::Right, Side::Bottom];

/// The networks.
pub(crate) struct Networks {
    finder: Net,
    pub(crate) placer: Placer,
    pub(crate) reader: Reader,
    counter: Counter,
}

const MAGIC: &[u8] = b"HCN1";

impl Networks {
    /// From the file made by `detector/pack.py` and the codes of the cards, `None` if they can't be
    /// used.
    pub(crate) fn parse(networks: &[u8], codes: &CardCodes, index: &HashIndex) -> Option<Self> {
        let mut rest = networks.strip_prefix(MAGIC)?;
        let mut next = || {
            let (length, after) = rest.split_first_chunk::<4>()?;
            let (network, after) = after.split_at_checked(u32::from_le_bytes(*length) as usize)?;
            rest = after;
            Some(network)
        };
        Some(Self {
            finder: Net::parse(next()?).filter(|net| net.outputs() == OUTPUTS)?,
            placer: Placer::parse(next()?)?,
            reader: Reader::new(next()?, codes, index)?,
            counter: Counter::parse(next()?)?,
        })
    }
}

/// A card and the copies under it.
#[derive(Debug, Clone)]
pub(crate) struct Stack {
    /// the ones that were found, the one that is seen the best first
    pub cards: Vec<usize>,
    /// how many copies there are under this one
    pub copies: u32,
    /// the copies seen on each side: how far each one is, and how likely, the most likely first
    fans: [Vec<(f32, f32)>; 4],
    /// how far the ones that are counted go on each side (in card widths)
    spread: [f32; 4],
    /// it can be of copies of another card
    is_doubtful: bool,
}

/// A card seen in a photo.
#[derive(Clone)]
pub(crate) struct Sighted {
    pub quad: Quad,
    pub rect: Rect,
    /// the squares of it that are seen, and how much of it they are (from 0 to 1)
    mask: Mask,
    pub seen: f32,
    /// what it looks like, the way up it looks the most like a card
    scores: Option<Scores>,
    pub told: Option<Told>,
    /// it can be a copy of the one over it as well
    is_doubtful: bool,
    /// 1 when it is upside down from how it was found
    way: usize,
    /// how surely it is upside down
    upside_down: f32,
}

impl Sighted {
    fn new(quad: Quad, map: &Map, card: usize) -> Self {
        let mask = mask(map, card, &quad, MARGIN);
        Self {
            quad,
            rect: quad.rect(),
            mask,
            seen: mask.iter().filter(|s| **s).count() as f32 / INSIDE as f32,
            scores: None,
            told: None,
            is_doubtful: false,
            way: 0,
            upside_down: 0.0,
        }
    }

    pub(crate) fn is_sure(&self) -> bool {
        self.told.is_some_and(|told| told.chance >= SURE)
    }

    /// It doesn't need a closer look.
    fn is_sure_alone(&self) -> bool {
        self.told.is_some_and(|told| told.chance >= SURE_ALONE)
    }

    /// The card it is.
    fn card(&self) -> Option<usize> {
        (self.told.filter(|_| self.is_sure())).map(|told| told.card)
    }

    /// Which of its corners are seen.
    fn corners_seen(&self) -> [bool; 4] {
        const SQUARE: usize = 4;
        let (w, h) = SQUARES;
        // (nothing is seen around the card)
        let (right, bottom) = (w - 1 - SQUARE, h - 1 - SQUARE);
        [(1, 1), (right, 1), (right, bottom), (1, bottom)].map(|(x, y)| {
            let is_seen = |k: &usize| self.mask[(y + k / SQUARE) * w + x + k % SQUARE];
            (0..SQUARE * SQUARE).filter(is_seen).count() > SQUARE * SQUARE / 4
        })
    }

    /// It is less likely to be any card if it is not this way up.
    fn expect_way(&mut self, reader: &Reader, usual: usize) {
        if let Some(scores) = self.scores.as_mut().filter(|_| self.way != usual) {
            scores.of.iter_mut().for_each(|score| *score -= UNUSUAL_WAY);
            self.told = Some(reader.tell(scores, self.seen));
        }
    }

    fn turn(&mut self) {
        self.quad = self.quad.upside_down();
        self.rect = self.quad.rect();
        self.mask.reverse();
    }
}

/// The cards of a photo, a step at a time.
pub(crate) struct Photo {
    size: (f32, f32),
    colors: Colors,
    /// the longest side of the picture for the closer look
    closer: u32,
    stage: Stage,
    pub cards: Vec<Sighted>,
    pub stacks: Vec<Stack>,
    /// the one of each card
    stack_of: Vec<Option<usize>>,
    /// how many cards were the way up they were found, and how many the other way
    ways: [u32; 2],
}

enum Stage {
    Looking(Run),
    Placing(Map, usize),
    Telling(Map, Option<Plane>, usize),
    LookingCloser(Map, Option<Plane>, Run),
    Adding(Map, Option<Plane>, Closer, usize),
    Counting(Map, usize),
    Done,
}

/// What the closer look finds.
struct Closer {
    map: Map,
    /// the cards of the first look at the places of each one (`None` for no card), and how many of
    /// these places
    before: Vec<HashMap<Option<usize>, u32>>,
    /// how many cards the first look found
    first: usize,
}

impl Closer {
    fn new(map: Map, first: &Map) -> Self {
        let mut before = vec![HashMap::new(); map.cards.len()];
        for (i, card) in map.of.iter().enumerate() {
            if let Some(card) = card.checked_sub(1) {
                let (x, y) = map.center(i);
                let was = first.at(x, y).checked_sub(1).map(usize::from);
                *before[usize::from(card)].entry(was).or_default() += 1;
            }
        }
        Self {
            map,
            before,
            first: first.cards.len(),
        }
    }
}

/// Looks at the photo at this size.
fn look(photo: &RgbImage, longest: u32) -> Run {
    let (w, h) = photo.dimensions();
    let scale = longest as f32 / w.max(h) as f32;
    let multiple = MULTIPLE as f32;
    let side = |v: u32| ((v as f32 * scale / multiple).round().max(2.0) * multiple) as u32;
    let (w, h) = (side(w), side(h));
    let small = imageops::resize(photo, w, h, FilterType::Triangle);
    Run::new(w as usize, h as usize, small.as_raw())
}

impl Photo {
    pub(crate) fn new(photo: &RgbImage, [longest, closer]: [u32; 2]) -> Self {
        Self {
            size: (photo.width() as f32, photo.height() as f32),
            colors: Colors::new(photo),
            closer,
            stage: Stage::Looking(look(photo, longest)),
            cards: vec![],
            stacks: vec![],
            stack_of: vec![],
            ways: [0; 2],
        }
    }

    /// Returns `true` when it is done.
    pub(crate) fn step(&mut self, nets: &Networks) -> bool {
        self.stage = match std::mem::replace(&mut self.stage, Stage::Done) {
            Stage::Looking(mut run) => match run.step(&nets.finder) {
                Some(out) => {
                    debug_assert_eq!(out.channels, OUTPUTS);
                    Stage::Placing(locate::locate(&out, self.size), 0)
                }
                None => Stage::Looking(run),
            },
            Stage::Placing(map, i) if i < map.cards.len() => {
                self.cards.push(self.placed(&nets.placer, &map, i));
                Stage::Placing(map, i + 1)
            }
            Stage::Placing(map, _) => {
                let whole = self.cards.iter().filter(|card| card.seen >= FLAT);
                let whole: Vec<_> = whole.map(|card| card.quad).collect();
                if is_for_the_search(&whole) {
                    self.cards.clear();
                    return true;
                }
                Stage::Telling(map, Plane::through(&whole, self.size), 0)
            }
            Stage::Telling(map, plane, i) if i < self.cards.len() => {
                let card = self.told(&nets.reader, &map, plane.as_ref(), i, self.cards[i].clone());
                self.ways[card.way] += u32::from(card.is_sure());
                self.cards[i] = card;
                Stage::Telling(map, plane, i + 1)
            }
            Stage::Telling(map, plane, _) => {
                let (usual, is_known) = self.usual_way();
                for card in self.cards.iter_mut().filter(|_| is_known) {
                    card.expect_way(&nets.reader, usual);
                }
                self.settle(&nets.reader);
                let is_unsure = |card: &Sighted| card.seen >= DOUBTFUL && !card.is_sure_alone();
                if self.cards.iter().any(is_unsure) {
                    let run = look(self.colors.photo(), self.closer);
                    Stage::LookingCloser(map, plane, run)
                } else {
                    self.stack();
                    Stage::Counting(map, 0)
                }
            }
            Stage::LookingCloser(map, plane, mut run) => match run.step(&nets.finder) {
                Some(out) => {
                    let closer = Closer::new(locate::locate(&out, self.size), &map);
                    Stage::Adding(map, plane, closer, 0)
                }
                None => Stage::LookingCloser(map, plane, run),
            },
            Stage::Adding(mut map, plane, closer, i) if i < closer.before.len() => {
                if let Some(card) = self.seen_closer(nets, plane.as_ref(), &closer, i) {
                    self.add(card, &mut map, &closer.map, i);
                }
                Stage::Adding(map, plane, closer, i + 1)
            }
            Stage::Adding(map, _, closer, _) => {
                // (the ones that were added tell more of the ones under them)
                if self.cards.len() > closer.first {
                    self.settle(&nets.reader);
                }
                self.stack();
                Stage::Counting(map, 0)
            }
            Stage::Counting(map, i) if i < self.stacks.len() => {
                self.count(&nets.counter, &map, i);
                Stage::Counting(map, i + 1)
            }
            Stage::Counting(..) => {
                self.decide();
                Stage::Done
            }
            Stage::Done => Stage::Done,
        };
        matches!(self.stage, Stage::Done)
    }

    /// A card of a map, where it is exactly.
    fn placed(&self, placer: &Placer, map: &Map, i: usize) -> Sighted {
        let mut card = Sighted::new(map.snapped(i), map, i);
        if card.seen >= LEAST_SEEN {
            for _ in 0..TRIES {
                let around = mask(map, i, &card.quad, AROUND);
                let colors = self.colors.cut(&card.quad, AROUND);
                let (quad, upside_down) = placer.place(&colors, &around, &card.quad);
                let away = (quad.0.iter().zip(&card.quad.0))
                    .map(|(a, b)| (a.0 - b.0).hypot(a.1 - b.1))
                    .fold(0.0, f32::max);
                let is_far = away > FAR * card.rect.w;
                card = Sighted::new(quad, map, i);
                card.upside_down = upside_down;
                if !is_far {
                    break;
                }
            }
        }
        card
    }

    /// Tells which card one of a map is, on its own.
    fn told(
        &self,
        reader: &Reader,
        map: &Map,
        plane: Option<&Plane>,
        i: usize,
        card: Sighted,
    ) -> Sighted {
        if card.seen < LEAST_SEEN {
            return card;
        }
        // (the way up most of the others are: it is likely the right one)
        let (usual, is_known) = self.usual_way();
        let way = if is_known && card.seen < UNKNOWN_WAY {
            usual
        } else {
            usize::from(card.upside_down > 0.0)
        };
        // where it was seen, and where it should be from the other cards
        let seen = card.quad;
        let on_table = plane.and_then(|plane| plane.snapped(&seen, card.corners_seen()));
        let (first, other) = match on_table {
            Some(on_table) if card.seen < FLAT => (on_table, Some(seen)),
            on_table => (seen, on_table),
        };
        let tries = [(Some(first), way), (other, way), (Some(first), 1 - way)];
        let mut best = card;
        for (quad, way) in tries {
            let Some(quad) = quad.filter(|_| !best.is_sure()) else {
                continue;
            };
            let mut card = Sighted::new(quad, map, i);
            if way == 1 {
                card.turn();
            }
            card.way = way;
            let colors = self.colors.cut(&card.quad, MARGIN);
            let scores = reader.look(&colors, &card.mask, false);
            let told = reader.tell(&scores, card.seen);
            (card.told, card.scores) = (Some(told), Some(scores));
            if (best.told).is_none_or(|before| told.chance > before.chance) {
                best = card;
            }
        }
        best
    }

    /// A card of the closer look, if the first one didn't tell it.
    fn seen_closer(
        &self,
        nets: &Networks,
        plane: Option<&Plane>,
        closer: &Closer,
        i: usize,
    ) -> Option<Sighted> {
        let before = &closer.before[i];
        let was = |card: &Option<usize>| card.map(|card| &self.cards[card]);
        let known =
            (before.iter()).filter(|(card, _)| was(card).is_some_and(Sighted::is_sure_alone));
        if 2 * known.map(|(_, places)| places).sum::<u32>() > before.values().sum() {
            return None;
        }
        if Sighted::new(closer.map.snapped(i), &closer.map, i).seen < LEAST_CLOSER {
            return None;
        }
        let card = self.placed(&nets.placer, &closer.map, i);
        let mut card = self.told(&nets.reader, &closer.map, plane, i, card);
        let (usual, is_known) = self.usual_way();
        if is_known {
            card.expect_way(&nets.reader, usual);
        }
        let told = card.told.filter(|_| card.is_sure())?;
        // (the one it was the most)
        let (first, _) = before
            .iter()
            .max_by_key(|(card, places)| (**places, **card))?;
        let first = was(first);
        let is_same = first
            .and_then(|first| first.told)
            .is_some_and(|first| first.card == told.card);
        let is_there = first.is_some_and(|first| is_same && first.is_sure())
            || (self.cards.iter()).any(|other| {
                other.card() == Some(told.card) && is_at_the_place_of(&card.rect, &other.rect)
            });
        let is_sure = is_same || {
            let there = self.told_next_to(&nets.reader, &card, |other| self.cards[other].is_sure());
            let there = there.unwrap_or(told);
            card.is_sure_alone() && there.card == told.card && there.chance >= SURE_ALONE
        };
        (is_sure && !is_there).then_some(card)
    }

    /// Adds a card of the closer look, at its places that are not of a card that is sure.
    fn add(&mut self, card: Sighted, map: &mut Map, closer: &Map, i: usize) {
        let mut places = vec![[0u32; 2]; self.cards.len()];
        let number = self.cards.len() as u16 + 1;
        for place in 0..map.of.len() {
            let (x, y) = map.center(place);
            let is_there = usize::from(closer.at(x, y)) == i + 1;
            let was = usize::from(map.of[place]).checked_sub(1);
            if let Some(was) = was {
                places[was][usize::from(is_there)] += 1;
            }
            if is_there && was.is_none_or(|was| !self.cards[was].is_sure_alone()) {
                map.of[place] = number;
            }
        }
        // (the ones it was)
        for (was, [left, taken]) in self.cards.iter_mut().zip(places) {
            if taken > left && !was.is_sure_alone() {
                (was.told, was.scores, was.seen) = (None, None, 0.0);
            }
        }
        self.ways[card.way] += 1;
        map.cards.push(card.quad);
        self.cards.push(card);
    }

    /// The way up most of the cards are, and if it is the one of about all of them.
    fn usual_way(&self) -> (usize, bool) {
        let usual = usize::from(self.ways[1] > self.ways[0]);
        let others = self.ways[1 - usual];
        (usual, self.ways[usual] >= USUAL_WAY * (others + 1))
    }

    /// Tells the cards that are not sure on their own, from the ones over them: they are likely to be
    /// copies of one.
    fn settle(&mut self, reader: &Reader) {
        // (from one to the next, all along a stack)
        let mut left: Vec<usize> = (0..self.cards.len())
            .filter(|&i| self.cards[i].scores.is_some())
            .collect();
        left.sort_by(|&a, &b| self.cards[b].seen.total_cmp(&self.cards[a].seen));
        let mut settled = vec![false; self.cards.len()];
        left.retain(|&i| {
            settled[i] = self.cards[i].is_sure() && self.cards[i].seen >= FLAT;
            !settled[i]
        });
        loop {
            let before = left.len();
            left.retain(|&i| {
                let Some(told) = self.told_next_to(reader, &self.cards[i], |other| settled[other])
                else {
                    return true;
                };
                let card = &mut self.cards[i];
                // (unless it is another one for sure when it is looked at alone)
                card.is_doubtful = told.chance < SURE && card.is_sure();
                if !card.is_doubtful {
                    card.told = Some(told);
                }
                settled[i] = card.is_sure();
                !settled[i]
            });
            if left.len() == before {
                break;
            }
        }
    }

    /// Tells a card from what it looks like and the ones next to it (only these ones), if there are
    /// any: it is likely to be a copy of one.
    fn told_next_to(
        &self,
        reader: &Reader,
        card: &Sighted,
        is_known: impl Fn(usize) -> bool,
    ) -> Option<Told> {
        let mut near: Vec<usize> = (self.cards.iter().enumerate())
            .filter(|(i, other)| is_known(*i) && is_next_to(&card.rect, &other.rect))
            .filter_map(|(_, other)| other.card())
            .collect();
        near.sort_unstable();
        near.dedup();
        let mut scores = card.scores.clone().filter(|_| !near.is_empty())?;
        for card in near {
            scores.of[card] += USUAL;
        }
        Some(reader.tell(&scores, card.seen))
    }

    /// Puts the copies of a card next to each other together.
    fn stack(&mut self) {
        self.stack_of = vec![None; self.cards.len()];
        let mut left: Vec<usize> = (0..self.cards.len())
            .filter(|&i| self.cards[i].is_sure())
            .collect();
        left.sort_by(|&a, &b| self.cards[b].seen.total_cmp(&self.cards[a].seen));
        while !left.is_empty() {
            let mut stack = vec![left.remove(0)];
            let mut next = 0;
            while next < stack.len() {
                let of = &self.cards[stack[next]];
                left.retain(|&i| {
                    let card = &self.cards[i];
                    let is_copy = card.card() == of.card()
                        && card.seen < WHOLE
                        && is_next_to(&card.rect, &of.rect);
                    if is_copy {
                        stack.push(i);
                    }
                    !is_copy
                });
                next += 1;
            }
            for &card in &stack {
                self.stack_of[card] = Some(self.stacks.len());
            }
            self.stacks.push(Stack {
                copies: self.apart(&stack),
                is_doubtful: stack.iter().all(|&card| self.cards[card].is_doubtful),
                cards: stack,
                fans: Default::default(),
                spread: Default::default(),
            });
        }
    }

    /// Counts the copies fanned out from under a card.
    fn count(&mut self, counter: &Counter, map: &Map, i: usize) {
        let quad = self.cards[self.stacks[i].cards[0]].quad;
        let fans = SIDES.map(|side| {
            // the ones that were found, then the others
            let found = self.found_next_to(i, side);
            let mut lines = vec![];
            let mut further = 0.0;
            let end = self.end_of(map, i, &quad, side);
            while is_card_next_to(map, &quad, side) && further < end {
                let next = further + FURTHER;
                let sides = counter.sides(&self.colors, &quad, side, further);
                let is_to_the_end =
                    (sides.iter()).any(|&(away, likely)| away > next - 0.5 && likely >= LIKELY);
                lines.extend(sides.into_iter().filter(|&(away, likely)| {
                    (NEXT_COPY.max(further)..next.min(end)).contains(&away)
                        && likely > 0.05
                        && self.can_be_of(map, i, &quad, side, away)
                }));
                // (all the way to the end: there can be more)
                if !is_to_the_end {
                    break;
                }
                further = next;
            }
            // (the sides of the ones that were found are seen too)
            for found in &found {
                let from = |(away, _): &(f32, f32)| (away - found).abs();
                let nearest = (copies_at(lines.clone()).into_iter())
                    .filter(|copy| from(copy) <= SAME_SIDE)
                    .min_by(|a, b| from(a).total_cmp(&from(b)));
                lines.retain(|line| {
                    from(line) > NEXT_COPY
                        && nearest.is_none_or(|(at, _)| (line.0 - at).abs() > NEXT_COPY)
                });
            }
            let mut copies: Vec<_> = found.into_iter().map(|away| (away, 1.0)).collect();
            copies.extend(copies_at(lines));
            copies
        });
        self.stacks[i].fans = fans;
    }

    /// How far away from a side of the first card of a stack the sides of the other ones found are.
    fn found_next_to(&self, i: usize, side: Side) -> Vec<f32> {
        let mut away: Vec<f32> = (self.stacks[i].cards[1..].iter())
            .map(|&card| self.away(i, side, card))
            .filter(|away| *away >= SAME_PLACE)
            .collect();
        away.sort_unstable_by(f32::total_cmp);
        // (one can be found in several parts)
        away.dedup_by(|next, before| *next - *before <= SAME_PLACE);
        away
    }

    /// How far away from a side of the first card of a stack the same side of a card is.
    fn away(&self, i: usize, side: Side, card: usize) -> f32 {
        let first = &self.cards[self.stacks[i].cards[0]].rect;
        let (sin, cos) = first.a.to_radians().sin_cos();
        let ((x, y), (cx, cy)) = (first.at(0.0, 0.0), self.cards[card].rect.at(0.0, 0.0));
        let (dx, dy) = ((cx - x) / first.w, (cy - y) / first.w);
        match side {
            Side::Left => -dx * cos - dy * sin,
            Side::Top => dx * sin - dy * cos,
            Side::Right => dx * cos + dy * sin,
            Side::Bottom => dy * cos - dx * sin,
        }
    }

    /// How far away from a side of the first card of a stack there is something else than cards that
    /// can be its copies.
    fn end_of(&self, map: &Map, i: usize, quad: &Quad, side: Side) -> f32 {
        const STEP: f32 = 0.02;
        const MOST: usize = 200;
        let mut others = 0;
        for step in 0..MOST {
            let away = (step as f32 + 0.5) * STEP;
            let is_other = !self.can_be_of(map, i, quad, side, away + INSIDE_LINE);
            others = if is_other { others + 1 } else { 0 };
            if others == 2 {
                return away + INSIDE_LINE;
            }
        }
        MOST as f32 * STEP
    }

    /// Tells how many copies there are, once they are looked for under all the cards.
    fn decide(&mut self) {
        let is_copy: Vec<bool> = (0..self.stacks.len()).map(|i| self.is_copy(i)).collect();
        let mut is_copy = is_copy.into_iter();
        self.stacks.retain(|_| !is_copy.next().unwrap_or(false));
        let more_likely = self.how_usual_are_copies();
        let spreads: Vec<[f32; 4]> = (0..self.stacks.len())
            .map(|i| SIDES.map(|side| self.found_next_to(i, side).last().copied().unwrap_or(0.0)))
            .collect();
        for (stack, found) in self.stacks.iter_mut().zip(spreads) {
            stack.spread = found;
            // (they are fanned out one way: what is on the other sides is of something else, or the
            // same ones again)
            for (side, copies) in stack.fans.iter().enumerate() {
                let is_there = copies.first().is_some_and(|&(_, first)| {
                    let odds = odds(first) * more_likely;
                    odds / (1.0 + odds) >= LIKELY_FIRST
                });
                if is_there {
                    let others = copies[1..].iter().filter(|(_, likely)| *likely >= LIKELY);
                    let (count, furthest) = others.fold((1, copies[0].0), |(count, far), copy| {
                        (count + 1, copy.0.max(far))
                    });
                    if count > stack.copies {
                        stack.copies = count;
                        stack.spread = found;
                        stack.spread[side] = furthest.max(found[side]);
                    }
                }
            }
        }
    }

    /// Whether a stack that is doubtful is of copies counted under another card.
    fn is_copy(&self, i: usize) -> bool {
        let card = self.stacks[i].cards[0];
        self.stacks[i].is_doubtful
            && (0..self.stacks.len()).any(|other| {
                let of = &self.stacks[other];
                !of.is_doubtful
                    && is_next_to(&self.cards[card].rect, &self.cards[of.cards[0]].rect)
                    && (SIDES.into_iter().zip(&of.fans)).any(|(side, copies)| {
                        let away = self.away(other, side, card);
                        (copies.iter()).any(|&(at, likely)| {
                            likely >= LIKELY_FIRST && (at - away).abs() <= SAME_PLACE
                        })
                    })
            })
    }

    /// How many times more likely it is that there are copies under a card of this photo than under
    /// any card: some decks are laid out with a single card of each.
    fn how_usual_are_copies(&self) -> f32 {
        let seen: Vec<f32> = (self.stacks.iter())
            .map(|stack| match stack.copies {
                0 => odds((stack.fans.iter().flatten().map(|copy| copy.1)).fold(0.0, f32::max)),
                _ => odds(1.0),
            })
            .collect();
        let mut more_likely = 1.0;
        for _ in 0..20 {
            let with_copies: f32 = (seen.iter())
                .map(|odds| odds * more_likely / (1.0 + odds * more_likely))
                .sum();
            let part = (with_copies + AS_USUAL * WITH_COPIES) / (seen.len() as f32 + AS_USUAL);
            more_likely = odds(part) / odds(WITH_COPIES);
        }
        more_likely
    }

    /// Whether what is seen inside of a line, this far from a side of the first card of a stack (in
    /// card widths), can be a copy: of a card, and not of the ones of another stack.
    fn can_be_of(&self, map: &Map, i: usize, quad: &Quad, side: Side, away: f32) -> bool {
        let places = quad.places();
        let (mut of_none, mut of_others) = (0, 0);
        for p in 0..POINTS {
            let along = p as f32 / (POINTS - 1) as f32 * 0.9 + 0.05;
            let (u, v) = side.next_to(along, away - INSIDE_LINE);
            let (x, y) = places.at(u, v);
            match map.at(x, y).checked_sub(1) {
                None => of_none += 1,
                Some(card) => {
                    let stack = self.stack_of[usize::from(card)];
                    let is_other = |stack: usize| stack != i && !self.stacks[stack].is_doubtful;
                    of_others += usize::from(stack.is_some_and(is_other));
                }
            }
        }
        (of_none + of_others) * 2 <= POINTS
    }

    /// The cards recognized, without the copies under another one (counted with it).
    pub(crate) fn found(&self) -> Vec<Found> {
        (self.stacks.iter())
            .filter_map(|stack| {
                let first = &self.cards[stack.cards[0]];
                let told = first.told?;
                let covered = (first.seen < WHOLE).then(|| what_is_seen(&first.rect, &first.mask));
                let seen = covered.unwrap_or(first.rect);
                Some(Found {
                    rect: first.rect,
                    dist: ACCEPT,
                    entry: told.entry,
                    second: ACCEPT,
                    uncertain: false,
                    shingled: false,
                    covered,
                    copies: stack.copies,
                    under: false,
                    beside: None,
                    stack: Some(with_copies(
                        &seen,
                        stack.spread.map(|far| far * first.rect.w),
                    )),
                })
            })
            .collect()
    }

    /// How far it is, from 0 to 1.
    pub(crate) fn progress(&self, nets: &Networks) -> f32 {
        let part = |next: usize, count: usize| next as f32 / count.max(1) as f32;
        match &self.stage {
            Stage::Looking(run) => LOOKING * run.progress(&nets.finder),
            Stage::Placing(map, i) => LOOKING + PLACING * part(*i, map.cards.len()),
            Stage::Telling(_, _, i) => LOOKING + PLACING + TELLING * part(*i, self.cards.len()),
            Stage::LookingCloser(_, _, run) => {
                LOOKING + PLACING + TELLING + LOOKING_CLOSER * run.progress(&nets.finder)
            }
            Stage::Adding(_, _, closer, i) => {
                let before = LOOKING + PLACING + TELLING + LOOKING_CLOSER;
                before + ADDING * part(*i, closer.before.len())
            }
            Stage::Counting(_, i) => {
                let before = LOOKING + PLACING + TELLING + LOOKING_CLOSER + ADDING;
                before + (1.0 - before) * part(*i, self.stacks.len())
            }
            Stage::Done => 1.0,
        }
    }

    pub(crate) fn is_counting(&self) -> bool {
        matches!(self.stage, Stage::Counting(..))
    }

    /// Where there are cards that can be seen well, but are not told.
    pub(crate) fn unread(&self) -> Vec<Outline> {
        (self.cards.iter())
            .filter(|card| card.seen >= WHOLE && !card.is_sure())
            .map(|card| Outline {
                quad: card.quad,
                sides: 4.0,
            })
            .collect()
    }

    /// How many copies there are under the first card of a stack: a copy can be seen in several
    /// parts.
    fn apart(&self, stack: &[usize]) -> u32 {
        let mut places: Vec<(f32, f32)> = vec![];
        for rect in stack.iter().map(|&i| self.cards[i].rect) {
            let (x, y) = rect.at(0.0, 0.0);
            if (places.iter()).all(|&(px, py)| (x - px).hypot(y - py) > SAME_PLACE * rect.w) {
                places.push((x, y));
            }
        }
        places.len() as u32 - 1
    }
}

/// How many times more likely than not something is. (The network is never sure.)
fn odds(likely: f32) -> f32 {
    let likely = likely.clamp(0.02, 0.98);
    likely / (1.0 - likely)
}

/// How likely each copy is, the most likely first, from how likely the side of one is to be at each
/// place (how far it is, and how likely): what is close to a place is of the same copy.
fn copies_at(mut lines: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
    let mut copies = vec![];
    while let Some(&(best, _)) = lines.iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
        let mut likely = 0.0;
        lines.retain(|&(away, chance)| {
            let is_same = (away - best).abs() <= NEXT_COPY;
            likely += if is_same { chance } else { 0.0 };
            !is_same
        });
        copies.push((best, likely));
    }
    copies.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
    copies
}

/// Whether the cards are better read by the search: they are too small, or the picture is made by a
/// computer (they are all as large, and not turned at all).
fn is_for_the_search(cards: &[Quad]) -> bool {
    if cards.len() < 3 {
        return false;
    }
    let rects: Vec<_> = cards.iter().map(Quad::rect).collect();
    let at = |mut values: Vec<f32>, part: f32| {
        values.sort_unstable_by(f32::total_cmp);
        values[(values.len() as f32 * part) as usize]
    };
    let width = at(rects.iter().map(|r| r.w).collect(), 0.5);
    let off = |of: &dyn Fn(&Rect) -> f32| at(rects.iter().map(|r| of(r).abs()).collect(), MOST);
    let turned = off(&|r| (r.a + 405.0).rem_euclid(90.0) - 45.0);
    let shape = off(&|r| r.w / r.h / CARD_RATIO - 1.0);
    // (the decks of a picture of several ones are not always as large)
    let is_of_decks = cards.len() >= DECKS && turned < DECKS_STRAIGHT && shape < DECKS_SHAPE;
    width < SMALLEST
        || is_of_decks
        || turned < STRAIGHT && shape < SAME_SHAPE && off(&|r| r.w / width - 1.0) < SAME_SIZE
}

/// Whether there can be copies next to a side of a card.
fn is_card_next_to(map: &Map, quad: &Quad, side: Side) -> bool {
    let places = quad.places();
    let of_cards = (0..POINTS * CLOSE.len())
        .filter(|i| {
            let along = (i % POINTS) as f32 / (POINTS - 1) as f32 * 0.9 + 0.05;
            let (u, v) = side.next_to(along, CLOSE[i / POINTS]);
            let (x, y) = places.at(u, v);
            map.at(x, y) != 0
        })
        .count();
    of_cards as f32 >= NEXT_TO * (POINTS * CLOSE.len()) as f32
}

/// Whether two cards are the same one.
fn is_at_the_place_of(a: &Rect, b: &Rect) -> bool {
    let ((ax, ay), (bx, by)) = (a.at(0.0, 0.0), b.at(0.0, 0.0));
    (ax - bx).hypot(ay - by) <= SAME_PLACE * b.w
}

fn is_next_to(a: &Rect, b: &Rect) -> bool {
    // (either way up)
    let turned = (a.a - b.a + 450.0).rem_euclid(180.0) - 90.0;
    let ((ax, ay), (bx, by)) = (a.at(0.0, 0.0), b.at(0.0, 0.0));
    (ax - bx).hypot(ay - by) < STACK * b.w
        && COPY_SIZE.contains(&(a.w / b.w))
        && turned.abs() < STACK_TURN
}

/// The rectangle with the most squares that are seen, less the ones that are not: its first column
/// and row, and the ones after its last.
fn squares_seen(mask: &Mask) -> [usize; 4] {
    let (columns, rows) = SQUARES;
    let (mut most, mut best) = (0, [0, 0, columns, rows]);
    for top in 0..rows {
        // (how many more are seen in each column, from this row)
        let mut seen = [0i32; SQUARES.0];
        for bottom in top..rows {
            let (mut sum, mut left) = (0, 0);
            for (x, seen) in seen.iter_mut().enumerate() {
                *seen += if mask[bottom * columns + x] { 1 } else { -1 };
                if sum <= 0 {
                    (sum, left) = (0, x);
                }
                sum += *seen;
                if sum > most {
                    (most, best) = (sum, [left, top, x + 1, bottom + 1]);
                }
            }
        }
    }
    best
}

/// The part of a card that can be seen.
fn what_is_seen(rect: &Rect, mask: &Mask) -> Rect {
    let (columns, rows) = SQUARES;
    let [left, top, right, bottom] = squares_seen(mask);
    let sides = |first: usize, end: usize, size: usize| {
        // (nothing is seen around the card)
        let edge = |i: usize| if i <= 2 { 0.0 } else { i as f32 / size as f32 };
        (edge(first) - 0.5, 0.5 - edge(size - end))
    };
    let (left, right) = sides(left, right, columns);
    let (top, bottom) = sides(top, bottom, rows);
    rect.with_sides(left * rect.w, top * rect.h, right * rect.w, bottom * rect.h)
}

/// What can be seen of a card and of its copies, that go this far on each side: about as much is
/// seen of each one.
fn with_copies(seen: &Rect, [left, top, right, bottom]: [f32; 4]) -> Rect {
    let (w, h) = (seen.w / 2.0, seen.h / 2.0);
    seen.with_sides(-w - left, -h - top, w + right, h + bottom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hocg_fan_sim_assets_model::CardsDatabase;
    use hocg_fan_sim_assets_model::recognition::RecognitionTable;

    #[test]
    fn a_card_seen_closer_takes_the_place_of_the_ones_that_are_not_sure() {
        let card = |x: f32, chance: f32| {
            let quad = Quad([(x, 0.0), (x + 60.0, 0.0), (x + 60.0, 80.0), (x, 80.0)]);
            Sighted {
                rect: quad.rect(),
                quad,
                mask: [true; SQUARES.0 * SQUARES.1],
                seen: 1.0,
                scores: None,
                told: Some(Told {
                    card: 0,
                    entry: 0,
                    chance,
                    margin: 0.0,
                }),
                is_doubtful: false,
                way: 0,
                upside_down: 0.0,
            }
        };
        // (which card is at each place, from left to right)
        let map = |of: &[u16], cards: Vec<Quad>| Map {
            width: of.len(),
            height: 1,
            of: of.to_vec(),
            cards,
            place: (160.0 / of.len() as f32, 80.0),
        };
        let mut photo = Photo::new(&RgbImage::new(160, 80), [64, 64]);
        photo.cards = vec![card(0.0, 0.99), card(60.0, 0.5), card(100.0, 0.5)];
        let quads = photo.cards.iter().map(|card| card.quad).collect();
        let mut first = map(&[1, 1, 1, 2, 2, 3, 3, 3], quads);
        let seen = card(40.0, 0.99);
        // (twice as close)
        let closer = map(
            &[0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0],
            vec![seen.quad],
        );
        let found = Closer::new(closer, &first);
        let places = [(Some(0), 2), (Some(1), 4), (Some(2), 2)];
        assert_eq!(found.before, [HashMap::from(places)]);
        photo.add(seen, &mut first, &found.map, 0);
        assert_eq!(first.of, [1, 1, 1, 4, 4, 4, 3, 3]);
        let told: Vec<_> = photo.cards.iter().map(|card| card.told.is_some()).collect();
        assert_eq!(told, [true, false, true, true]);
    }

    #[test]
    fn what_is_seen_of_the_side_of_a_copy_is_put_together() {
        let lines = vec![(0.10, 0.4), (0.12, 0.5), (0.25, 0.2), (0.40, 0.8)];
        let copies = copies_at(lines);
        assert_eq!(
            copies.iter().map(|c| c.0).collect::<Vec<_>>(),
            [0.12, 0.40, 0.25]
        );
        assert!((copies[0].1 - 0.9).abs() < 1e-6);
    }

    #[test]
    fn a_stack_is_seen_as_far_as_its_copies_go() {
        // (what is seen of a card turned a quarter turn: its copies are over it, and under it)
        let seen = Rect {
            a: 90.0,
            ..Rect::upright(100.0, 100.0, 20.0, 140.0)
        };
        let stack = with_copies(&seen, [30.0, 0.0, 10.0, 0.0]);
        assert_eq!((stack.w, stack.h, stack.a), (60.0, 140.0, 90.0));
        let (x, y) = stack.at(0.0, 0.0);
        assert!((x - 110.0).abs() < 0.01 && (y - 160.0).abs() < 0.01);
    }

    #[test]
    fn a_card_covered_at_a_corner_is_seen_beside_it() {
        // (everything but a corner, and a reflection)
        let mask = |corner: (usize, usize)| -> Mask {
            std::array::from_fn(|i| {
                let (x, y) = (i % SQUARES.0, i / SQUARES.0);
                let is_inside = (1..31).contains(&x) && (1..43).contains(&y);
                is_inside && !(x < corner.0 && y >= corner.1) && (x, y) != (20, 10)
            })
        };
        assert_eq!(squares_seen(&mask((22, 26))), [1, 1, 31, 26]);
        assert_eq!(squares_seen(&mask((6, 36))), [1, 1, 31, 43]);
    }

    #[test]
    fn a_picture_made_by_a_computer_is_searched() {
        // (4 rows of cards 100 pixels wide, each turned by this much, and larger by this much)
        let cards = |turned: fn(usize) -> f32, larger: fn(usize) -> f32| -> Vec<Quad> {
            (0..20)
                .map(|i| {
                    let w = 100.0 * larger(i);
                    Quad::of_rect(&Rect {
                        x: (i % 5) as f32 * 110.0,
                        y: (i / 5) as f32 * 150.0,
                        w,
                        h: w / CARD_RATIO,
                        a: turned(i),
                    })
                })
                .collect()
        };
        assert!(is_for_the_search(&cards(|_| 0.0, |_| 1.0)));
        // (nothing is this straight in a photo)
        assert!(!is_for_the_search(&cards(
            |i| i as f32 * 0.3 - 3.0,
            |_| 1.0
        )));
        assert!(!is_for_the_search(&cards(
            |_| 0.0,
            |i| 1.0 + i as f32 * 0.01
        )));
        // the cards are too small
        assert!(is_for_the_search(&cards(|i| i as f32 * 0.3 - 3.0, |_| 0.4)));
        assert!(!is_for_the_search(&cards(|_| 0.0, |_| 1.0)[..2]));
    }

    /// Prints the cards the networks find in the pictures of a folder: `NET=<weights>
    /// PLACER=<weights> READER=<weights> COUNTER=<weights> CODES=<codes> PICTURES_DIR=<folder>
    /// HOCG_CARDS_JSON=<hocg_cards.json>`, and writes what the reader is given for each card in the
    /// folder of `DUMP`, if there is one.
    #[test]
    #[ignore = "needs trained networks, pictures, and the card database"]
    fn see_pictures() {
        let var = |name: &str| std::env::var(name).unwrap();
        let read = |name: &str| std::fs::read(var(name)).unwrap();
        let db: CardsDatabase = serde_json::from_slice(&read("HOCG_CARDS_JSON")).unwrap();
        let index = HashIndex::new(&db, &RecognitionTable::default());
        let codes = CardCodes::parse(&read("CODES")).unwrap();
        let dump = std::env::var("DUMP").ok();
        let longest = [("LONGEST", LONGEST[0]), ("CLOSER", LONGEST[1])]
            .map(|(name, size)| std::env::var(name).map_or(size, |v| v.parse().unwrap()));
        let size = (std::env::var("SIZE").ok()).map_or(1600, |v| v.parse().unwrap());
        let nets = Networks {
            finder: Net::parse(&read("NET")).unwrap(),
            placer: Placer::parse(&read("PLACER")).unwrap(),
            reader: Reader::new(&read("READER"), &codes, &index).unwrap(),
            counter: Counter::parse(&read("COUNTER")).unwrap(),
        };
        let mut paths: Vec<_> = (std::fs::read_dir(var("PICTURES_DIR")).unwrap())
            .map(|e| e.unwrap().path())
            .collect();
        paths.sort();
        for path in paths {
            let Ok(photo) = image::open(&path) else {
                continue;
            };
            let photo = photo.into_rgb8();
            let mut shrink = crate::Shrink::new(photo.width(), photo.height(), size);
            shrink.add(&image::DynamicImage::ImageRgb8(photo).into_rgba8());
            let photo = shrink.finish().unwrap();
            let name = path.file_name().unwrap().to_string_lossy();
            let start = std::time::Instant::now();
            let mut reading = Photo::new(&photo, longest);
            while matches!(reading.stage, Stage::Looking(..)) {
                reading.step(&nets);
            }
            let looked = start.elapsed();
            while !matches!(reading.stage, Stage::LookingCloser(..) | Stage::Done) {
                reading.step(&nets);
            }
            let first = start.elapsed();
            while matches!(reading.stage, Stage::LookingCloser(..)) {
                reading.step(&nets);
            }
            let closer = start.elapsed();
            while matches!(reading.stage, Stage::Adding(..)) {
                reading.step(&nets);
            }
            let added = start.elapsed();
            while !reading.step(&nets) {}
            let elapsed = start.elapsed();
            if let Some(folder) = &dump {
                let mut file = vec![];
                for card in &reading.cards {
                    let corners = card.quad.0.iter().flat_map(|&(x, y)| [x, y]);
                    file.extend(corners.flat_map(f32::to_le_bytes));
                    file.extend(card.mask.map(u8::from));
                    file.extend(reading.colors.cut(&card.quad, MARGIN));
                }
                std::fs::write(format!("{folder}/{name}.cuts"), file).unwrap();
            }
            let stacks = &reading.stacks;
            let total: u32 = stacks.iter().map(|s| 1 + s.copies).sum();
            println!(
                "== {name} {} cards (deck, {total} copies) in {elapsed:?}",
                stacks.len()
            );
            println!(
                "  looked {looked:?}, told {first:?}, looked closer {closer:?}, added {added:?}"
            );
            let (w, h) = photo.dimensions();
            let line = |card: &Sighted, amount: u32, mark: &str| {
                let r = card.rect;
                let name = card.told.map_or(String::from("-"), |told| {
                    let e = &index.entries[told.entry];
                    format!("{} #{}", e.card_number, e.illustration_idx)
                });
                println!(
                    " {mark}{:>5.1},{:>5.1} x{amount:<2} {name} | {:.0} wide, {:.0} deg, {:.2} seen, {:.4} {:.1}",
                    r.x / w as f32 * 100.0,
                    r.y / h as f32 * 100.0,
                    r.w,
                    r.a,
                    card.seen,
                    card.told.map_or(0.0, |t| t.chance),
                    card.told.map_or(0.0, |t| t.margin),
                );
            };
            for stack in stacks {
                let first = &reading.cards[stack.cards[0]];
                // (the app doesn't tell more than a deck can have)
                let most = first
                    .told
                    .map_or(u32::MAX, |t| index.entries[t.entry].max_amount);
                line(first, most.min(1 + stack.copies), " ");
            }
            for card in reading.cards.iter().filter(|card| !card.is_sure()) {
                line(card, 0, "-");
            }
            for stack in stacks {
                for &i in &stack.cards[1..] {
                    line(&reading.cards[i], 0, "+");
                }
            }
        }
    }
}
