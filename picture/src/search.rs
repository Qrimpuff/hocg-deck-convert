//! Finds cards in a picture of a deck (screenshots of deck builders, photos).
//!
//! Rectangles of the shape of a card are made from long straight edges (see [`crate::edges`]),
//! and kept when they look like an illustration of the database (see [`crate::matcher`]). Deck
//! lists put their cards in a grid, so the places of the grid without a card are tried next,
//! with more tolerance (see [`crate::grid`]). Cards on a table are not all straight: their sides
//! are looked for a bit turned too. Last, the rectangles that were not cards, and windows across
//! uncovered areas, are tried again by their artwork alone: it changes less than the whole card
//! in photos. The cards partly under others are then looked for by the part of their artwork that
//! can be seen (see [`crate::shingles`] and [`crate::covered`]), and the ones turned any way, seen
//! from an angle, or that shine too much by a finer fingerprint of the whole card (see
//! [`crate::askew`] and [`crate::foil`]). What still looks like a card tells why a photo is hard to
//! read (see [`crate::unread`]).

use crate::askew::{self, Askew};
use crate::covered::{self, Covered};
use crate::edges::{self, Edges, TURNS};
use crate::field::Fields;
use crate::foil::Foils;
use crate::grid::{
    art_scan_windows, grid_hypotheses, median_size, misplaced, sizes, windows_in_line,
};
use crate::integral::Integral;
use crate::matcher::{ACCEPT, ART_NEAR, Found, Matcher};
use crate::outlines::Outline;
use crate::problems::Problem;
use crate::progress::Work;
use crate::rect::{CARD_RATIO, Rect};
use crate::shingles::Shingles;
use crate::unread::{Unread, doubts, unread};
use image::RgbImage;

/// Turned rectangles are tried when their sides are on edges this much (the cards turned are
/// on a table, apart: their sides show), best first,
const TURNED_SUPPORT: f32 = 0.75;
/// until this many in a row are not cards.
const TURNED_MISSES: usize = 200;
/// In a photo, the straight rectangles whose sides are less on edges than this are almost never
/// cards: they aren't tried after this many misses in a row.
const STRAIGHT_SUPPORT: f32 = 0.7;
const STRAIGHT_MISSES: usize = 300;
/// Two cards found overlap this much at most (more in photos: cards partially stacked on a
/// table).
const MAX_OVERLAP: f32 = 0.3;
const PHOTO_OVERLAP: f32 = 0.48;
/// A card found by its artwork alone is on cards found this much at most, when it is on two or
/// more: a window across two cards can look like an artwork, but isn't a card.
const STRADDLE: f32 = 0.5;
/// The rectangles that were not cards are tried again by their artwork, with windows of the
/// size of the cards across the uncovered areas (including turned and border-clipped cards):
/// (scale, turn, step in card sizes, at most this many windows).
const ART_SCAN: &[(f32, f32, f32, f32)] = &[
    (1.0, 0.0, 0.06, 12000.0),
    (1.0, -10.0, 0.08, 6000.0),
    (1.0, 10.0, 0.08, 6000.0),
];
/// In a photo, a window must have this much of its sides on edges (from 0 to 4).
const ART_ON_LINES: f32 = 0.5;
/// Photos shot at an angle make far rows smaller than near rows: when the cards found show that
/// size spread, or are too few to tell, uncovered areas are also swept smaller.
const ART_SCAN_SMALLER: &[(f32, f32, f32, f32)] = &[
    (0.88, 0.0, 0.08, 6000.0),
    (0.88, -10.0, 0.08, 6000.0),
    (0.88, 10.0, 0.08, 6000.0),
];
/// Deck-builder screenshots only have upright cards, but can have larger oshis (e.g. holoDelta)
/// and bottom-cropped oshi or cheer cards outside the grid.
const GRID_ART_SCAN: &[(f32, f32, f32, f32)] = &[
    (1.0, 0.0, 0.08, 3000.0),
    (1.18, 0.0, 0.08, 3000.0),
    (1.38, 0.0, 0.08, 6000.0),
    (1.50, 0.0, 0.08, 6000.0),
];
/// The oshi of a deck list can be even larger: when none was found, it is looked for up to about twice
/// as large as the other cards.
const OSHI_ART_SCAN: &[(f32, f32, f32, f32)] = &[
    (1.65, 0.0, 0.08, 6000.0),
    (1.82, 0.0, 0.08, 6000.0),
    (2.0, 0.0, 0.08, 6000.0),
];
const LARGE_OSHI: std::ops::RangeInclusive<f32> = 1.3..=2.2;
/// Windows of the other sizes of the cards found in a screenshot (its sections can have different
/// ones, e.g. a large oshi next to large cheers): (step in card sizes, at most this many windows).
const SECTION_ART_SCAN: (f32, f32) = (0.06, 3000.0);
/// A card this much smaller than the largest one is of another section.
const SMALLER: f32 = 0.75;
/// A picture at least this flat is likely a screenshot: most photos are much less, but not all
/// (e.g. with a dark or overexposed table), so the cards found have to tell too.
pub(crate) const SCREENSHOT_FLATNESS: f32 = 0.2;
/// A picture that flat is a photo anyway when less than this much of what is nearly flat is
/// perfectly flat.
const SCREENSHOT_EVENNESS: f32 = 0.6;
/// With no card found (e.g. a close-up of a card), its artwork is looked for with windows of the
/// largest card the picture can show, and smaller: (scale, step in card sizes, at most this many
/// windows).
const ALONE_SCAN: &[(f32, f32, f32)] = &[
    (1.0, 0.06, 1000.0),
    (0.88, 0.06, 1000.0),
    (0.77, 0.06, 1000.0),
    (0.68, 0.06, 1000.0),
    (0.6, 0.06, 1000.0),
    (0.53, 0.06, 1000.0),
    (0.46, 0.06, 1000.0),
    (0.4, 0.06, 1000.0),
];
/// With this many cards, the ones of a photo are all laid one by one.
const ALL_FOUND: usize = 40;
/// The windows are screened this many at a step of the search, and the closest ones are tried,
/// at most this many.
const ART_CHUNK: usize = 250;
const ART_TRIES: usize = 300;

/// How long the stages of the search are, in order (see [`Work`]), and the first one that is only
/// for photos.
const LENGTHS: [f32; 14] = [
    0.05, 1.2, 0.05, 0.45, 0.15, 0.7, 0.7, 0.0, 0.0, 2.0, 2.2, 2.2, 0.6, 0.1,
];
const FOR_PHOTOS: usize = 8;
/// The widths of the cards looked for at any angle when only a few were found, in shortest sides of
/// the picture (the last one first: about a quarter less each time).
const ASKEW_SIZES: [f32; 7] = [0.17, 0.22, 0.28, 0.36, 0.46, 0.585, 0.75];
/// A card this much as wide as the picture is likely the only one.
pub(crate) const CLOSE_UP: f32 = 0.35;

/// The search of the cards in a picture, a step at a time: each step is short, so a page can
/// stay responsive between steps.
pub struct Search {
    img: RgbImage,
    edges: Edges,
    integral: Integral,
    /// the cards are in columns (a deck list), not in piles
    in_columns: bool,
    /// the cards of a screenshot are likely in columns, but too few were found to tell: it is
    /// read as a deck list until its artworks tell. With the cards found before, to go back to
    /// them if it is a photo after all.
    maybe_columns: Option<Vec<Found>>,
    /// how many cards of a section of smaller cards were found when the others were last looked
    /// for in line with them
    in_section: usize,
    /// the places of the grid of a deck list are tried a last time, with the cards found by their
    /// artwork, and without the ones dropped
    last_grid: bool,
    /// the rectangles tried that were not cards
    rejected: Vec<Rect>,
    /// the ones that could be parts of cards under others
    parts: Vec<Rect>,
    /// a large oshi is looked for in a deck list without one, and it was before
    for_oshi: bool,
    looked_for_oshi: bool,
    /// the artworks were looked for with windows of large cards (no card was found before)
    alone: bool,
    /// a large card alone that shines was looked for
    looked_alone: bool,
    /// cards turned any way were looked for in the picture before, turned sideways
    looked_askew: bool,
    /// the cards were found by the networks
    is_seen: bool,
    stage: Stage,
    found: Vec<Found>,
    /// the outlines of what could be a card
    outlines: Vec<Outline>,
    /// the cards not recognized
    unread: Vec<Unread>,
    /// what makes the uncertain cards found hard to read
    doubts: Vec<Option<Problem>>,
}

enum Stage {
    /// the rectangles that could be cards
    Hypotheses,
    /// trying them, from the next one, with the number of misses in a row
    Cards(Vec<(f32, Rect)>, usize, usize),
    /// trying the places of a grid of cards without a card, from the next one, and if the grid is
    /// larger than it was (a card was found out of it)
    Grid(Vec<(Rect, bool)>, usize, bool),
    /// the rectangles turned a bit that could be cards (cards on a table are not all straight),
    /// a turn at a time: the next turn, and the ones of the turns done
    TurnedHypotheses(usize, Vec<(f32, Rect)>),
    /// trying them, from the next one, with the number of misses in a row
    Turned(Vec<(f32, Rect)>, usize, usize),
    /// the rectangles that were not cards and windows, by the hash of their artwork, from the
    /// next one, with the ones that could be cards
    ArtScreen(Vec<Rect>, usize, Vec<(u32, Rect)>, Fields),
    /// trying them, from the next one
    ArtTries(Vec<Rect>, usize),
    /// looking for a large card that shines too much, when there is no other card
    Alone(Box<Foils>),
    /// waiting before the next ones, that take much longer (see [`Search::is_waiting`])
    Waiting,
    /// walking shingled (overlapping) rows detected from periodic card-side edges
    Shingles(Box<Shingles>),
    /// looking for the cards partly under others
    Covered(Box<Covered>),
    /// looking for the cards turned any way, or seen from an angle
    Askew(Box<Askew>),
    /// looking for the cards that shine
    Foils(Box<Foils>),
    Done,
}

/// A rectangle is on a card found.
fn on_card(found: &[Found], r: &Rect, max_overlap: f32) -> bool {
    found.iter().any(|f| f.rect.overlap(r) > max_overlap)
}

/// The cards much smaller than the largest one: of another section of a deck list.
fn smaller_section(found: &[Found]) -> Vec<Found> {
    let largest = found.iter().map(|f| f.rect.w).fold(0.0, f32::max);
    let smaller = found.iter().filter(|f| f.rect.w < largest * SMALLER);
    smaller.cloned().collect()
}

/// Drops the cards much smaller than the others: a part of a card that looks like a card (but not
/// small cards in line with each other: a section of a deck builder).
fn drop_small(found: &mut Vec<Found>) {
    if found.len() >= 3 {
        let (w, _) = median_size(found);
        let small = |r: &Rect| r.w < w * 0.5;
        let all: Vec<Rect> = found.iter().map(|f| f.rect).collect();
        let in_line = |r: &Rect| {
            let near = |a: f32, b: f32| (a - b).abs() <= r.w * 0.06;
            let same = (all.iter()).filter(|o| near(o.w, r.w) && near(o.h, r.h));
            let in_line = same.filter(|o| near(o.x, r.x) || near(o.y, r.y));
            in_line.count() >= 3 && !all.iter().any(|o| !small(o) && o.overlap(r) > 0.1)
        };
        found.retain(|f| !small(&f.rect) || in_line(&f.rect));
    }
}

/// Moves the cards of a deck list that don't fit in its grid to where they should be, when they
/// match better there (a part of a card can be on longer edges than its sides, and is then found
/// first). Returns whether there are any.
fn move_misplaced(found: &mut [Found], m: &Matcher, img: &Integral) -> bool {
    let mut any = false;
    for (i, place) in misplaced(found) {
        let Some(moved) = m.try_rect(img, place, false) else {
            continue;
        };
        let mut others = found.iter().enumerate().filter(|(j, _)| *j != i);
        let is_free = others.all(|(_, o)| o.rect.overlap(&moved.rect) <= MAX_OVERLAP);
        if moved.dist < found[i].dist && is_free {
            found[i] = moved;
            any = true;
        }
    }
    any
}

/// A card of a deck list found this much on its place in the grid is there (intersection over union).
const ON_PLACE: f32 = 0.9;

/// How many places are tried for each card.
const NEAR_PLACES: usize = 3;

/// Replaces the cards of a deck list found off their place in the grid, or not surely, with the ones
/// seen for sure at this place: a card with a label over it can look more like another one a bit
/// off.
fn replace_off_grid(found: &mut [Found], m: &Matcher, img: &Integral, (w, h): (f32, f32)) {
    let (places, _) = grid_hypotheses(found, w, h, true);
    let card = |f: &Found| &m.index.entries[f.entry].card_number;
    for i in 0..found.len() {
        let old = &found[i];
        // (the closest first, and the ones that are not between other cards last: they are only
        // likely)
        let mut near: Vec<(bool, f32, Rect)> = (places.iter())
            .filter(|(_, between)| *between || old.uncertain)
            .map(|(place, between)| (*between, place.overlap(&old.rect), *place))
            .filter(|(_, on, _)| *on > MAX_OVERLAP)
            .collect();
        near.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)));
        let is_on = near.first().is_some_and(|n| n.2.iou(&old.rect) >= ON_PLACE);
        if is_on && !old.uncertain {
            continue;
        }
        let is_better = |seen: &Found| {
            let mut others = found.iter().enumerate().filter(|(j, _)| *j != i);
            !seen.uncertain
                && (old.uncertain || card(seen) != card(old))
                && others.all(|(_, o)| o.rect.overlap(&seen.rect) <= MAX_OVERLAP)
        };
        let seen = (near.iter().take(NEAR_PLACES))
            .filter_map(|(_, _, place)| m.try_art_in_grid(img, *place, true))
            .find(is_better);
        if let Some(seen) = seen {
            found[i] = seen;
        }
    }
}

/// The places of the grid of the cards found (see [`grid_hypotheses`]), after the ones that don't
/// fit in it are moved.
fn grid_of(
    found: &mut [Found],
    m: &Matcher,
    img: &Integral,
    (w, h): (f32, f32),
    screenshot: bool,
) -> (Vec<(Rect, bool)>, bool) {
    let (grid, in_columns) = grid_hypotheses(found, w, h, screenshot);
    if in_columns && move_misplaced(found, m, img) {
        (grid_hypotheses(found, w, h, screenshot).0, true)
    } else {
        (grid, in_columns)
    }
}

/// Whether a card is the large oshi of a deck list with these cards, for sure.
fn is_large_oshi(f: &Found, cards: &[Found], m: &Matcher) -> bool {
    m.index.entries[f.entry].is_oshi()
        && !f.uncertain
        && LARGE_OSHI.contains(&(f.rect.w / median_size(cards).0))
}

/// In a real photo (never a flat deck-builder screenshot with a large Oshi), `< 4` tiny
/// edge-clutter detections must not outvote a large confident card and hijack `median_size`.
fn drop_photo_clutter(found: &mut Vec<Found>, img_w: f32) {
    let max_sure_w = found
        .iter()
        .filter(|f| !f.uncertain)
        .map(|f| f.rect.w)
        .fold(0.0f32, f32::max);
    if max_sure_w >= img_w * 0.14 {
        let tiny_count = found
            .iter()
            .filter(|f| f.rect.w < max_sure_w * 0.45)
            .count();
        if tiny_count < 4 {
            found.retain(|f| f.rect.w >= max_sure_w * 0.45);
        }
    }
}

/// How much an artwork found can be over a corner of another card, and how far from its center
/// that is, in card sizes.
const ACROSS_OVERLAP: f32 = 0.25;
const ACROSS: f32 = 0.25;
/// (unless its whole card is about the one found)
const ACROSS_DIST: u32 = 240;

/// Whether a card is over a corner of another one (not beside or above it).
fn is_across(card: &Rect, other: &Rect) -> bool {
    let (dx, dy) = (
        other.x + other.w / 2.0 - card.x - card.w / 2.0,
        other.y + other.h / 2.0 - card.y - card.h / 2.0,
    );
    let (sin, cos) = card.a.to_radians().sin_cos();
    let (u, v) = (dx * cos + dy * sin, dy * cos - dx * sin);
    u.abs() > ACROSS * card.w && v.abs() > ACROSS * card.h
}

/// How far apart the centers of a card and of a part of the copies fanned out from under it can
/// be, in card widths, and how much further than the copies are.
const FANNED: (f32, f32) = (0.5, 1.1);
/// (further along copies fanned out already: a part of them can be between)
const FANNED_ON: f32 = 1.4;
const FANNED_HEIGHT: f32 = 0.1;

/// Marks as under the cards next to them the uncertain cards that are parts of the copies fanned
/// out from under one (a few of their sides can look like a card): the same card about over a
/// sure one, in its row, or another printing of one that can be seen whole. (they are counted with
/// it)
fn mark_fanned(found: &mut [Found], is_same: impl Fn(usize, usize) -> bool) {
    let center = |r: &Rect| (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let mut fanned = vec![false; found.len()];
    loop {
        let next = (0..found.len()).find(|&i| {
            let f = &found[i];
            let (fx, fy) = center(&f.rect);
            f.uncertain
                && !fanned[i]
                && !f.under
                && !f.shingled
                && f.covered.is_none()
                && (0..found.len()).any(|j| {
                    let o = &found[j];
                    let (ox, oy) = center(&o.rect);
                    let step = (fx - ox).abs() / o.rect.w;
                    (o.entry == f.entry || o.is_whole() && is_same(o.entry, f.entry))
                        && !o.under
                        && (!o.uncertain || fanned[j])
                        && (o.rect.a - f.rect.a).abs() < 5.0
                        && (fy - oy).abs() < FANNED_HEIGHT * o.rect.h
                        && (0.9..1.12).contains(&(f.rect.w / o.rect.w))
                        && step > FANNED.0
                        && step < if fanned[j] { FANNED_ON } else { FANNED.1 }
                })
        });
        let Some(i) = next else {
            break;
        };
        fanned[i] = true;
    }
    for (f, fanned) in found.iter_mut().zip(fanned) {
        f.under |= fanned;
    }
}

/// Photo size check for turned cards: even with only 1–2 upright cards found so far, a turned
/// card in the same photo cannot be wildly smaller or larger than an already-confident card.
fn about_photo_size(found: &[Found], f: &Found) -> bool {
    if found.len() >= 3 {
        return about_size(found, f, 0.75, 1.0 / 0.75);
    }
    let max_sure_w = found
        .iter()
        .filter(|o| !o.uncertain)
        .map(|o| o.rect.w)
        .fold(0.0f32, f32::max);
    max_sure_w == 0.0 || (max_sure_w * 0.55..=max_sure_w * 1.8).contains(&f.rect.w)
}

/// How much of a rectangle is on other cards found, and on how many.
fn on_cards(found: &[Found], r: &Rect) -> (f32, usize) {
    (found.iter().map(|f| f.rect.overlap(r)))
        .filter(|&o| o > 0.02)
        .fold((0.0, 0), |(sum, n), o| (sum + o, n + 1))
}

/// A card is about the size of the others (from `min` to `max` times their width), when there
/// are enough to tell.
fn about_size(found: &[Found], f: &Found, min: f32, max: f32) -> bool {
    found.len() < 3 || {
        let (w, _) = median_size(found);
        (w * min..=w * max).contains(&f.rect.w)
    }
}

impl Search {
    pub fn new(img: RgbImage) -> Self {
        let stage = if img.width() < 3 || img.height() < 3 {
            Stage::Done
        } else {
            Stage::Hypotheses
        };
        Self {
            edges: Edges::new(&img),
            integral: Integral::new(&img),
            img,
            in_columns: false,
            maybe_columns: None,
            in_section: 0,
            last_grid: false,
            rejected: vec![],
            parts: vec![],
            for_oshi: false,
            looked_for_oshi: false,
            alone: false,
            looked_alone: false,
            looked_askew: false,
            is_seen: false,
            stage,
            found: vec![],
            outlines: vec![],
            unread: vec![],
            doubts: vec![],
        }
    }

    /// A search in a flat picture where these cards were found.
    #[cfg(test)]
    pub(crate) fn deck_list(img: RgbImage, found: Vec<Found>) -> Self {
        Self {
            found,
            in_columns: true,
            ..Self::new(img)
        }
    }

    pub fn into_image(self) -> RgbImage {
        self.img
    }

    pub fn image(&self) -> &RgbImage {
        &self.img
    }

    /// Whether the picture has the noise of a camera.
    pub(crate) fn is_noisy(&self) -> bool {
        self.edges.flatness() < SCREENSHOT_FLATNESS || self.edges.evenness() < SCREENSHOT_EVENNESS
    }

    /// With the cards of a photo found another way, and where the ones not recognized are: the
    /// search is done.
    pub(crate) fn with_found(
        mut self,
        m: &Matcher,
        found: Vec<Found>,
        unread: Vec<Outline>,
    ) -> Self {
        self.found = found;
        self.outlines = unread;
        self.is_seen = true;
        self.finish_found(m);
        self
    }

    /// The cards are on a table, not in a deck list.
    pub fn is_photo(&self) -> bool {
        !self.in_columns && (self.is_seen || self.edges.flatness() < SCREENSHOT_FLATNESS)
    }

    pub fn integral(&self) -> &Integral {
        &self.integral
    }

    /// Cards turned any way were already looked for in this picture, turned sideways: there is none
    /// (unless some are found first).
    pub(crate) fn without_askew(&mut self) {
        self.looked_askew = true;
    }

    /// The cards not recognized, and why (when done).
    pub(crate) fn unread(&self) -> &[Unread] {
        &self.unread
    }

    /// What makes each card found hard to read, when it is uncertain (when done).
    pub(crate) fn doubts(&self) -> &[Option<Problem>] {
        &self.doubts
    }

    /// The cards found, row by row (when done).
    pub fn found(&self) -> &[Found] {
        &self.found
    }

    /// Which slow recovery stage is currently running (after the initial quick scan).
    pub(crate) fn recovery_phase(&self) -> Option<crate::Phase> {
        match &self.stage {
            Stage::Shingles(_) | Stage::Covered(_) => Some(crate::Phase::Overlapping),
            Stage::Askew(_) => Some(crate::Phase::Tilted),
            Stage::Foils(_) | Stage::Alone(_) => Some(crate::Phase::Foils),
            _ => None,
        }
    }

    /// What is being done, and what comes next if this is the picture that is searched for all the
    /// cards.
    pub(crate) fn work(&self) -> Work {
        let part = |next: usize, len: usize| next as f32 / len.max(1) as f32;
        let (stage, done) = match &self.stage {
            Stage::Hypotheses => (0, 0.0),
            Stage::Cards(all, next, _) => (1, part(*next, all.len())),
            Stage::Grid(all, next, _) => (2, part(*next, all.len())),
            Stage::TurnedHypotheses(next, _) => (3, part(*next, TURNS.len())),
            Stage::Turned(all, next, _) => (4, part(*next, all.len())),
            Stage::ArtScreen(all, next, ..) => (5, part(*next, all.len())),
            Stage::ArtTries(all, next) => (6, part(*next, all.len())),
            Stage::Alone(foils) => (7, foils.progress()),
            Stage::Waiting => (8, 0.0),
            Stage::Shingles(shingles) => (9, shingles.progress()),
            Stage::Covered(covered) => (10, covered.progress()),
            Stage::Askew(askew) => (11, askew.progress()),
            Stage::Foils(foils) => (12, foils.progress()),
            Stage::Done => (13, 1.0),
        };
        let later = &LENGTHS[stage + 1..];
        let next = if stage < FOR_PHOTOS {
            let quick: f32 = later[..FOR_PHOTOS - stage - 1].iter().sum();
            quick + self.likely_photo() * self.photo_work()
        } else {
            later.iter().sum()
        };
        Work {
            part: stage as u32,
            done,
            length: LENGTHS[stage],
            next,
        }
    }

    /// How likely the cards are on a table, as far as is known.
    pub(crate) fn likely_photo(&self) -> f32 {
        let is_flat = self.edges.flatness() >= SCREENSHOT_FLATNESS;
        let is_early = matches!(self.stage, Stage::Hypotheses | Stage::Cards(..));
        if self.maybe_columns.is_some() {
            0.5
        } else if self.in_columns {
            // (the cards of a photo can be in columns too, with their copies to count)
            if is_flat { 0.0 } else { 0.5 }
        } else if is_early && is_flat {
            0.25
        } else {
            1.0
        }
    }

    /// How long it takes to look for the cards of a photo that can't be seen well.
    fn photo_work(&self) -> f32 {
        let last = &LENGTHS[FOR_PHOTOS..];
        if self.found.len() >= ALL_FOUND {
            // (they can't be under others)
            LENGTHS[11]
        } else if self.is_lone() {
            last.iter().sum::<f32>() * 0.2
        } else {
            last.iter().sum()
        }
    }

    /// A single large card was found.
    pub(crate) fn is_lone(&self) -> bool {
        let close = CLOSE_UP * self.img.width() as f32;
        matches!(&self.found[..], [f] if !f.uncertain && f.rect.w >= close)
    }

    /// Two cards found overlap this much at most.
    fn max_overlap(&self) -> f32 {
        if self.in_columns {
            MAX_OVERLAP
        } else {
            PHOTO_OVERLAP
        }
    }

    /// The rectangles that were not cards (about the size of the cards), and windows across
    /// uncovered areas, to try by their artwork.
    fn enter_art_screen(&mut self) {
        if !self.in_columns
            && self.maybe_columns.is_none()
            && self.edges.flatness() < SCREENSHOT_FLATNESS
        {
            drop_photo_clutter(&mut self.found, self.img.width() as f32);
        }
        let mut all = if self.maybe_columns.is_some() {
            self.rejected.clone()
        } else {
            std::mem::take(&mut self.rejected)
        };
        all.retain(|r| r.w >= 48.0);
        if !self.in_columns {
            self.parts.extend(&all);
        }
        if self.found.len() >= 3 {
            let mut near = vec![median_size(&self.found)];
            if self.in_columns {
                near.extend(sizes(&self.found));
            }
            // (the cards found can all be of a section of larger cards)
            let any_smaller = self.maybe_columns.is_some();
            let widths = self.found.iter().map(|f| f.rect.w);
            let smallest = widths.fold(f32::INFINITY, f32::min);
            all.retain(|r| {
                any_smaller && r.w < smallest
                    || near.iter().any(|(w, h)| {
                        (w * 0.72..=w / 0.72).contains(&r.w) && (h * 0.72..=h / 0.72).contains(&r.h)
                    })
            });
        }
        self.alone = self.found.is_empty();
        all.extend(self.art_scan_windows());
        self.stage = Stage::ArtScreen(all, 0, vec![], Fields::default());
    }

    /// The height of the largest card the picture can show.
    fn largest(&self) -> f32 {
        let (w, h) = (self.img.width() as f32, self.img.height() as f32);
        h.min(w / CARD_RATIO)
    }

    /// Windows of the sizes of a card alone.
    fn alone_windows(&self) -> Vec<Rect> {
        let (w, h) = (self.img.width() as f32, self.img.height() as f32);
        (ALONE_SCAN.iter())
            .flat_map(|&(scale, step, max)| {
                let ch = self.largest() * scale;
                art_scan_windows((ch * CARD_RATIO, ch), w, h, 0.0, step, max)
            })
            .collect()
    }

    /// Looks for a large card alone that shines (the others are only guesses, if any): its fingerprint tells it apart much better than
    /// its artwork, on the rectangles that were not cards too.
    fn enter_alone(&mut self, m: &Matcher) {
        let large = self.largest() * ALONE_SCAN[ALONE_SCAN.len() - 1].0;
        let mut windows = self.alone_windows();
        windows.extend(self.parts.iter().filter(|r| r.h >= large));
        self.looked_alone = true;
        self.stage = Stage::Alone(Box::new(Foils::alone(m, windows)));
    }

    /// Whether an oshi was found.
    fn has_oshi(&self, m: &Matcher) -> bool {
        (self.found.iter()).any(|f| m.index.entries[f.entry].is_oshi())
    }

    /// Windows across the picture, compared with the size of the cards found: (scale, turn, step in
    /// card sizes, at most this many windows).
    fn scan_windows(&self, scans: &[(f32, f32, f32, f32)]) -> Vec<Rect> {
        if self.found.is_empty() {
            return vec![];
        }
        let (w, h) = (self.img.width() as f32, self.img.height() as f32);
        let (cw, ch) = median_size(&self.found);
        (scans.iter())
            .flat_map(|&(scale, a, step, max)| {
                art_scan_windows((cw * scale, ch * scale), w, h, a, step, max)
            })
            .collect()
    }

    /// Windows of the size of the cards found across the uncovered areas.
    fn art_scan_windows(&self) -> Vec<Rect> {
        let (w, h) = (self.img.width() as f32, self.img.height() as f32);
        if self.found.is_empty() {
            return self.alone_windows();
        }
        let scans = if self.in_columns {
            GRID_ART_SCAN.to_vec()
        } else {
            let (mw, _) = median_size(&self.found);
            let min_w = (self.found.iter().map(|f| f.rect.w)).fold(f32::INFINITY, f32::min);
            let smaller = self.found.len() < 3 || min_w < mw * 0.94;
            [ART_SCAN, if smaller { ART_SCAN_SMALLER } else { &[] }].concat()
        };
        let mut windows = self.scan_windows(&scans);
        let (cw, _) = median_size(&self.found);
        if self.in_columns {
            let (step, max) = SECTION_ART_SCAN;
            let others = sizes(&self.found).into_iter();
            for size in others.filter(|(w, _)| *w >= 48.0 && !(0.94..1.5).contains(&(w / cw))) {
                windows.extend(art_scan_windows(size, w, h, 0.0, step, max));
            }
        }
        windows
    }

    /// The cards that can be seen well were found, the others would take much longer to look for:
    /// it isn't worth it when the picture can be searched better another way.
    pub fn is_waiting(&self) -> bool {
        matches!(self.stage, Stage::Waiting)
    }

    /// Drops what takes much memory, until [`Self::resume`].
    pub fn pause(&mut self) {
        let empty = RgbImage::new(0, 0);
        (self.edges, self.integral) = (Edges::new(&empty), Integral::new(&empty));
    }

    pub fn resume(&mut self) {
        (self.edges, self.integral) = (Edges::new(&self.img), Integral::new(&self.img));
    }

    /// Does a step of the search. Returns `true` when it is done, or [waiting](Self::is_waiting).
    pub fn step(&mut self, m: &Matcher) -> bool {
        if m.index.entries.is_empty() {
            self.stage = Stage::Done;
        }
        let img = &self.integral;
        let max_overlap = self.max_overlap();
        let in_screenshot = self.in_columns || self.maybe_columns.is_some();
        match &mut self.stage {
            Stage::Hypotheses => {
                let all = edges::hypotheses(&self.img, &self.edges, &[0.0], &[]);
                self.stage = Stage::Cards(all, 0, 0);
            }
            Stage::Cards(all, next, misses) => {
                if *misses == STRAIGHT_MISSES && self.edges.flatness() < SCREENSHOT_FLATNESS {
                    let first = all.partition_point(|(support, _)| *support >= STRAIGHT_SUPPORT);
                    let others = all.drain(first.max(*next)..).map(|(_, r)| r);
                    self.rejected
                        .extend(others.filter(|r| !on_card(&self.found, r, 0.3)));
                }
                // the next rectangle that is not on a card already
                let free = (*next..all.len()).find(|&i| !on_card(&self.found, &all[i].1, 0.3));
                let Some(i) = free else {
                    let (w, h) = (self.img.width() as f32, self.img.height() as f32);
                    let (grid, in_columns) = grid_of(&mut self.found, m, img, (w, h), false);
                    self.in_columns = in_columns;
                    self.stage = Stage::Grid(grid, 0, false);
                    return false;
                };
                *next = i + 1;
                let (_, r) = all[i];
                match m.try_rect(img, r, false) {
                    Some(f) if !on_card(&self.found, &f.rect, 0.3) => {
                        self.found.push(f);
                        *misses = 0;
                    }
                    _ => {
                        self.rejected.push(r);
                        *misses += 1;
                    }
                }
            }
            // cards of deck lists are in a grid: try the places of the grid without a card
            Stage::Grid(all, next, larger) => {
                let free = (*next..all.len()).find(|&i| !on_card(&self.found, &all[i].0, 0.3));
                let Some(i) = free else {
                    if self.in_columns && *larger {
                        // the places that are now between cards
                        let (w, h) = (self.img.width() as f32, self.img.height() as f32);
                        let flat = self.edges.flatness() >= SCREENSHOT_FLATNESS;
                        let (mut grid, _) = grid_of(&mut self.found, m, img, (w, h), flat);
                        grid.retain(|(_, between)| *between);
                        self.stage = Stage::Grid(grid, 0, false);
                        return false;
                    }
                    if self.last_grid {
                        self.finish_found(m);
                        return true;
                    }
                    // (deck-builder screenshots only have upright cards)
                    if !self.in_columns
                        && !self.found.is_empty()
                        && self.edges.flatness() >= SCREENSHOT_FLATNESS
                    {
                        // (fewer cards tell it in a screenshot: the places of its grid first)
                        let (w, h) = (self.img.width() as f32, self.img.height() as f32);
                        let (grid, in_columns) = grid_of(&mut self.found, m, img, (w, h), true);
                        if in_columns {
                            self.in_columns = true;
                            self.stage = Stage::Grid(grid, 0, false);
                            return false;
                        }
                        self.maybe_columns = Some(self.found.clone());
                        self.in_columns = true;
                    }
                    if self.in_columns {
                        self.enter_art_screen();
                    } else {
                        self.stage = Stage::TurnedHypotheses(0, vec![]);
                    }
                    return false;
                };
                *next = i + 1;
                let (r, between) = all[i];
                // the place in the grid, or the card sides next to it
                let snapped = self.edges.snap(&r);
                let r_hash = m.hash(img, &r);
                let r_dist = m.index.min_dist(&r_hash);
                let (r, hash, min_d) = if snapped != r
                    && (snapped.w / r.w - 1.0).abs() < 0.05
                    && (snapped.h / r.h - 1.0).abs() < 0.05
                {
                    let s_hash = m.hash(img, &snapped);
                    let s_dist = m.index.min_dist(&s_hash);
                    if s_dist < r_dist {
                        (snapped, s_hash, s_dist)
                    } else {
                        (r, r_hash, r_dist)
                    }
                } else {
                    (r, r_hash, r_dist)
                };
                match m.try_rect_hashed(img, r, &hash, min_d, between) {
                    // far matches need to look like a card too
                    Some(f) => {
                        if (f.dist <= ACCEPT || self.edges.support(&f.rect) >= 0.4)
                            && !on_card(&self.found, &f.rect, 0.3)
                        {
                            self.found.push(f);
                            *larger |= !between;
                        }
                    }
                    // (by its artwork, when a label or a foil changes the whole card too much)
                    None => {
                        let by_art = (self.in_columns)
                            .then(|| m.try_art_in_grid(img, r, between))
                            .flatten()
                            .filter(|f| !on_card(&self.found, &f.rect, 0.3));
                        match by_art {
                            Some(f) => {
                                self.found.push(f);
                                *larger |= !between;
                            }
                            None => self.rejected.push(r),
                        }
                    }
                }
            }
            Stage::TurnedHypotheses(next, all) => {
                let a = TURNS[*next];
                all.extend(edges::turned_hypotheses(
                    &self.img,
                    &self.edges,
                    a,
                    &TURNS,
                    &self.found,
                ));
                *next += 1;
                if *next == TURNS.len() {
                    let mut all = edges::best_apart(std::mem::take(all));
                    all.retain(|(support, _)| *support >= TURNED_SUPPORT);
                    self.stage = Stage::Turned(all, 0, 0);
                }
            }
            Stage::Turned(all, next, misses) => {
                let free = (*next..all.len()).find(|&i| !on_card(&self.found, &all[i].1, 0.3));
                let Some(i) = free.filter(|_| *misses < TURNED_MISSES) else {
                    self.enter_art_screen();
                    return false;
                };
                *next = i + 1;
                let (_, r) = all[i];
                // (the cards on a table are about the same size)
                match m.try_rect(img, r, false) {
                    Some(f)
                        if about_photo_size(&self.found, &f)
                            && !on_card(&self.found, &f.rect, 0.3) =>
                    {
                        self.found.push(f);
                        *misses = 0;
                    }
                    _ => {
                        self.rejected.push(r);
                        *misses += 1;
                    }
                }
            }
            Stage::ArtScreen(all, next, near, fields) => {
                let end = (*next + ART_CHUNK).min(all.len());
                let on_lines = |r: &Rect| {
                    let sides = self.edges.about_sides(r);
                    in_screenshot || sides.iter().sum::<f32>() >= ART_ON_LINES
                };
                for r in &all[*next..end] {
                    if !on_card(&self.found, r, max_overlap)
                        && on_lines(r)
                        && let Some((art, r)) = m.art_hash_of_window(fields, img, r)
                        && let Some(d) = match self.for_oshi {
                            true => m.closest_oshi_art(&art),
                            false => m.closest_art(&art),
                        }
                        && d <= ART_NEAR
                    {
                        near.push((d, r));
                    }
                }
                *next = end;
                if end == all.len() {
                    // the closest ones, apart from closer ones at a similar angle (and at most 3
                    // per spot, so noisy spots don't crowd out real cards)
                    near.sort_by_key(|(d, _)| *d);
                    let mut tries: Vec<Rect> = vec![];
                    for (_, r) in near.iter() {
                        if tries.len() >= ART_TRIES {
                            break;
                        }
                        // (of about the same size: a larger window is on many smaller ones)
                        let on =
                            |t: &&Rect| t.overlap(r) > 0.5 && (0.8..1.25).contains(&(t.w / r.w));
                        let same_angle = (tries.iter()).any(|t| (t.a - r.a).abs() < 5.0 && on(&t));
                        let same_spot = tries.iter().filter(on).count();
                        if !same_angle && same_spot < 3 {
                            tries.push(*r);
                        }
                    }
                    self.stage = Stage::ArtTries(tries, 0);
                }
            }
            Stage::ArtTries(all, next) => {
                let free =
                    (*next..all.len()).find(|&i| !on_card(&self.found, &all[i], max_overlap));
                let Some(i) = free else {
                    self.for_oshi = false;
                    if self.alone && !self.found.is_empty() {
                        // the cards found by large windows show the size of the others
                        self.enter_art_screen();
                        return false;
                    }
                    if self.maybe_columns.is_some() {
                        // the others of a section of smaller cards are in line with the first ones
                        let (w, h) = (self.img.width() as f32, self.img.height() as f32);
                        let section = smaller_section(&self.found);
                        if section.len() > self.in_section
                            && !grid_hypotheses(&self.found, w, h, true).1
                        {
                            let size = median_size(&section);
                            let all = windows_in_line(&section[self.in_section..], size, w, h);
                            self.in_section = section.len();
                            self.stage = Stage::ArtScreen(all, 0, vec![], Fields::default());
                            return false;
                        }
                    }
                    if self.in_columns && !self.looked_for_oshi && !self.has_oshi(m) {
                        (self.for_oshi, self.looked_for_oshi) = (true, true);
                        let all = self.scan_windows(OSHI_ART_SCAN);
                        self.stage = Stage::ArtScreen(all, 0, vec![], Fields::default());
                        return false;
                    }
                    drop_small(&mut self.found);
                    if !self.in_columns
                        && self.maybe_columns.is_none()
                        && self.edges.flatness() < SCREENSHOT_FLATNESS
                    {
                        drop_photo_clutter(&mut self.found, self.img.width() as f32);
                    }
                    if let Some(before) = self.maybe_columns.take() {
                        // the places of the grid, now that it can be told, or a photo after all
                        let (w, h) = (self.img.width() as f32, self.img.height() as f32);
                        let (grid, in_columns) = grid_of(&mut self.found, m, img, (w, h), true);
                        self.in_columns = in_columns;
                        self.stage = if in_columns {
                            Stage::Grid(grid, 0, false)
                        } else {
                            // (but the large oshi of a deck list with too few cards to tell)
                            let all = std::mem::replace(&mut self.found, before);
                            if !self.found.is_empty() && !self.has_oshi(m) {
                                let oshi = all.into_iter().find(|f| {
                                    is_large_oshi(f, &self.found, m)
                                        && !on_card(&self.found, &f.rect, 0.1)
                                });
                                self.found.extend(oshi);
                            }
                            Stage::TurnedHypotheses(0, vec![])
                        };
                        return false;
                    }
                    // (the fans of a deck list are copies of the card found at their start)
                    if self.in_columns {
                        // (the places between them and the others)
                        let (w, h) = (self.img.width() as f32, self.img.height() as f32);
                        let (grid, _) = grid_of(&mut self.found, m, img, (w, h), true);
                        self.last_grid = true;
                        self.stage = Stage::Grid(grid, 0, false);
                        return false;
                    } else if !self.looked_alone && self.found.iter().all(|f| f.uncertain) {
                        self.enter_alone(m);
                        return false;
                    } else {
                        self.stage = Stage::Waiting;
                    }
                    return true;
                };
                *next = i + 1;
                // (about the size of the other cards; deck builders can show a larger oshi)
                let max_scale = if self.in_columns { 1.65 } else { 1.0 / 0.75 };
                // (its section can be the first one of smaller cards, the grid will tell)
                let min_scale = if self.maybe_columns.is_some() {
                    0.0
                } else {
                    0.75
                };
                let conflicts = |f: &Found| {
                    let cn = &m.index.entries[f.entry].card_number;
                    let artwork = f.rect.part(hocg_fan_sim_assets_model::art_hash::WINDOW);
                    // (an artwork across cards found, mostly on them, is parts of them)
                    let (on, cards) = on_cards(&self.found, &f.rect);
                    (cards >= 2 && on > STRADDLE)
                        || self.found.iter().any(|o| o.hides(&artwork))
                        || self.found.iter().any(|o| {
                            let overlap = o.rect.overlap(&f.rect);
                            if self.in_columns || &m.index.entries[o.entry].card_number == cn {
                                overlap > 0.3
                            } else {
                                // different cards of a photo can overlap a bit, when sure (but
                                // not much across a corner: that is the sides of other cards)
                                overlap > PHOTO_OVERLAP
                                    || (overlap > 0.3 && f.uncertain)
                                    || (overlap > ACROSS_OVERLAP
                                        && f.dist > ACROSS_DIST
                                        && is_across(&o.rect, &f.rect))
                            }
                        })
                };
                let section_size = |f: &Found| {
                    let near = |o: &Found| (0.94..=1.06).contains(&(o.rect.w / f.rect.w));
                    self.in_columns && self.found.iter().any(near)
                };
                let fits = |f: &Found| match self.for_oshi {
                    true => is_large_oshi(f, &self.found, m),
                    false => about_size(&self.found, f, min_scale, max_scale) || section_size(f),
                };
                if let Some(f) = m.try_art(img, all[i], self.in_columns)
                    && fits(&f)
                    && !conflicts(&f)
                {
                    self.found.push(f);
                }
            }
            Stage::Alone(foils) => {
                let view = covered::View {
                    edges: &self.edges,
                    integral: img,
                    matcher: m,
                };
                if foils.step(&view, &mut self.found) {
                    if self.found.iter().all(|f| f.uncertain) {
                        self.stage = Stage::Waiting;
                        return true;
                    }
                    // (the cards found by large windows show the size of the others)
                    self.enter_art_screen();
                }
            }
            Stage::Waiting => {
                if !self.found.is_empty()
                    && self.found.len() < ALL_FOUND
                    && let Some(shingles) = Shingles::detect(
                        &self.edges,
                        &self.found,
                        self.img.width() as usize,
                        self.img.height() as usize,
                    )
                {
                    self.stage = Stage::Shingles(Box::new(shingles));
                } else {
                    self.enter_covered(m);
                }
            }
            Stage::Shingles(shingles) => {
                let done = shingles.step_row(
                    &self.edges,
                    img,
                    m,
                    &self.found,
                    self.img.width() as usize,
                    self.img.height() as usize,
                );
                if done {
                    if let Stage::Shingles(shingles) =
                        std::mem::replace(&mut self.stage, Stage::Done)
                    {
                        shingles.finish(img, m, &mut self.found);
                    }
                    self.enter_covered(m);
                }
            }
            Stage::Covered(covered) => {
                let view = covered::View {
                    edges: &self.edges,
                    integral: img,
                    matcher: m,
                };
                let (w, h) = (self.img.width() as f32, self.img.height() as f32);
                if covered.step(&view, &mut self.found, w, h) {
                    if let Stage::Covered(covered) = std::mem::replace(&mut self.stage, Stage::Done)
                    {
                        let cards = covered.finish(&view, &mut self.found);
                        self.found.extend(cards);
                    }
                    self.enter_askew(m);
                }
            }
            Stage::Foils(foils) => {
                let view = covered::View {
                    edges: &self.edges,
                    integral: img,
                    matcher: m,
                };
                if foils.step(&view, &mut self.found) {
                    self.finish_found(m);
                    return true;
                }
            }
            Stage::Askew(askew) => {
                if askew.step(&self.img, m, &mut self.found) {
                    self.outlines = askew.outlines();
                    self.enter_foils(m);
                }
            }
            Stage::Done => {}
        }
        matches!(self.stage, Stage::Done)
    }

    /// Looks for the cards partly under others, then for the ones hard to see, in a photo.
    fn enter_covered(&mut self, m: &Matcher) {
        if self.found.len() >= ALL_FOUND {
            self.enter_askew(m);
        } else {
            let is_flat = self.edges.flatness() >= SCREENSHOT_FLATNESS;
            let covered = Covered::new(m, self.parts.clone(), is_flat);
            self.stage = Stage::Covered(Box::new(covered));
        }
    }

    /// Looks for the cards that shine too much, in a photo.
    fn enter_foils(&mut self, m: &Matcher) {
        let size = (self.img.width() as f32, self.img.height() as f32);
        let parts = std::mem::take(&mut self.parts);
        self.stage = Stage::Foils(Box::new(Foils::new(m, &self.found, parts, size)));
    }

    /// Looks for the cards turned any way, or seen from an angle, in a photo.
    fn enter_askew(&mut self, m: &Matcher) {
        // (the size of the cards found first, then from the largest one)
        let mut sizes = vec![];
        if self.found.len() < askew::ENOUGH && !self.looked_askew {
            let side = self.img.width().min(self.img.height()) as f32;
            sizes.extend(ASKEW_SIZES.map(|size| size * side));
        }
        if !self.found.is_empty() {
            sizes.push(median_size(&self.found).0);
        }
        self.stage = Stage::Askew(Box::new(Askew::new(m, sizes)));
    }

    fn finish_found(&mut self, m: &Matcher) {
        if self.in_columns {
            let size = (self.img.width() as f32, self.img.height() as f32);
            replace_off_grid(&mut self.found, m, &self.integral, size);
        }
        let outlines = std::mem::take(&mut self.outlines);
        // (nothing is wrong with a screenshot, but a photo can be of cards in columns)
        let is_photo = self.is_seen || self.edges.flatness() < SCREENSHOT_FLATNESS;
        if is_photo {
            self.unread = unread(&self.img, &outlines, &self.found);
        }
        if is_photo && !self.in_columns && !self.is_seen {
            let card = |entry: usize| &m.index.entries[entry].card_number;
            mark_fanned(&mut self.found, |a, b| card(a) == card(b));
        }
        // (the copies under a card are counted with it)
        self.found.retain(|f| !f.under);
        self.found.sort_by(|a, b| {
            let row = |f: &Found| (f.rect.y / (f.rect.h * 0.5)) as i32;
            row(a).cmp(&row(b)).then(a.rect.x.total_cmp(&b.rect.x))
        });
        self.doubts = match is_photo {
            true => doubts(&self.img, &self.found),
            false => vec![None; self.found.len()],
        };
        self.stage = Stage::Done;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(x: f32, y: f32, w: f32) -> Found {
        Found {
            rect: Rect::upright(x, y, w, w / CARD_RATIO),
            dist: 50,
            entry: 0,
            second: 200,
            uncertain: false,
            shingled: false,
            covered: None,
            copies: 0,
            under: false,
            beside: None,
            stack: None,
        }
    }

    /// The search in a flat picture with these cards found, after it was read as a deck list where
    /// one more card was found.
    fn read_as_a_deck_list(cards: &[Found]) -> Search {
        let matcher = crate::matcher::tests::any_matcher();
        let mut search = Search::new(RgbImage::from_pixel(900, 900, image::Rgb([40; 3])));
        search.found = cards.to_vec();
        search.stage = Stage::Grid(vec![], 0, false);
        // (first at the places of its columns)
        while matches!(search.stage, Stage::Grid(..)) {
            search.step(&matcher);
        }
        assert!(search.in_columns && matches!(search.stage, Stage::ArtScreen(..)));
        search.found.push(found(420.0, 420.0, 100.0));
        search.stage = Stage::ArtTries(vec![], 0);
        // (a large oshi is looked for too)
        while matches!(search.stage, Stage::ArtTries(..) | Stage::ArtScreen(..)) {
            search.step(&matcher);
        }
        search
    }

    #[test]
    fn a_flat_photo_is_not_read_as_a_deck_list() {
        // cards on a dark table, not in columns
        let cards = [(20.0, 30.0), (190.0, 75.0), (345.0, 10.0)].map(|(x, y)| found(x, y, 100.0));
        let search = read_as_a_deck_list(&cards);
        assert!(!search.in_columns && matches!(search.stage, Stage::TurnedHypotheses(..)));
        // what was found by reading it as one is forgotten
        assert_eq!(search.found.len(), 3);

        // a deck list: 3 columns and 3 rows
        let cards: Vec<Found> = (0..8)
            .map(|i| {
                let (column, row) = ((i % 3) as f32, (i / 3) as f32);
                found(20.0 + column * 200.0, 20.0 + row * 200.0, 100.0)
            })
            .collect();
        let search = read_as_a_deck_list(&cards[..]);
        assert!(search.in_columns && matches!(search.stage, Stage::Grid(..)));
        assert_eq!(search.found.len(), 9);
    }

    #[test]
    fn a_part_of_a_card_in_a_deck_list_is_moved_to_the_card() {
        use crate::matcher::tests::{blocks, matcher_of_hashes};

        // 2 rows of 3 cards
        let cards: Vec<RgbImage> = (1..7).map(|seed| blocks(126, 176, seed)).collect();
        let mut page = RgbImage::from_pixel(600, 500, image::Rgb([250; 3]));
        let place = |i: usize| (30 + (i % 3) * 180, 30 + (i / 3) * 230);
        for (i, card) in cards.iter().enumerate() {
            let (x, y) = place(i);
            image::imageops::replace(&mut page, card, x as i64, y as i64);
        }
        let img = Integral::new(&page);
        let matcher = matcher_of_hashes(&cards);
        let mut all: Vec<Found> = (0..cards.len())
            .map(|i| Found {
                entry: i,
                ..found(place(i).0 as f32, place(i).1 as f32, 126.0)
            })
            .collect();
        // one was found from under the bar at its top
        let whole = all[4].rect;
        all[4].rect = Rect::upright(whole.x + 4.0, whole.y + 26.0, 118.0, 148.0);
        (all[4].dist, all[4].uncertain) = (140, true);
        assert!(move_misplaced(&mut all, &matcher, &img));
        assert!(all[4].rect.iou(&whole) > 0.95, "{:?}", all[4].rect);
        assert!(all[4].entry == 4 && all[4].dist < 50 && !all[4].uncertain);

        // an uncertain card that doesn't match better at its place stays uncertain
        (all[4].rect, all[4].dist, all[4].uncertain) = (whole, 0, true);
        assert!(!move_misplaced(&mut all, &matcher, &img));
        assert!(all[4].uncertain);
    }

    #[test]
    fn a_card_off_its_place_in_a_deck_list_is_replaced() {
        use crate::matcher::tests::{blocks, matcher_of_arts};

        // 3 rows of 3 cards
        let cards: Vec<RgbImage> = (1..10).map(|seed| blocks(126, 176, seed)).collect();
        let mut page = RgbImage::from_pixel(600, 730, image::Rgb([250; 3]));
        let place = |i: usize| {
            found(
                30.0 + (i % 3) as f32 * 180.0,
                30.0 + (i / 3) as f32 * 230.0,
                126.0,
            )
            .rect
        };
        for (i, card) in cards.iter().enumerate() {
            let r = place(i);
            image::imageops::replace(&mut page, card, r.x as i64, r.y as i64);
        }
        let img = Integral::new(&page);
        let matcher = matcher_of_arts(&cards);
        let all: Vec<Found> = (0..cards.len())
            .map(|i| Found {
                entry: i,
                rect: place(i),
                ..found(0.0, 0.0, 126.0)
            })
            .collect();
        let replaced = |card: Found| {
            let mut all = all.clone();
            all[4] = card;
            replace_off_grid(&mut all, &matcher, &img, (600.0, 730.0));
            all[4].clone()
        };
        // a part of the card looks like another one, or it is not sure
        let mut off = place(4);
        (off.y, off.h) = (off.y + 22.0, off.h - 26.0);
        let other = Found {
            entry: 1,
            rect: off,
            ..all[4].clone()
        };
        assert_eq!(replaced(other.clone()).entry, 4);
        let unsure = Found {
            uncertain: true,
            rect: place(4),
            ..other.clone()
        };
        assert_eq!(replaced(unsure).entry, 4);
        // (the same card)
        let unsure = Found {
            uncertain: true,
            ..all[4].clone()
        };
        assert!(!replaced(unsure).uncertain);
        // a card at its place, for sure
        let sure = Found {
            rect: place(4),
            ..other
        };
        assert_eq!(replaced(sure).entry, 1);
    }

    #[test]
    fn the_first_card_of_a_section_of_smaller_cards_shows_the_others() {
        use crate::matcher::tests::{blocks, matcher_of_arts};

        // 2 large cards, over 2 rows of 4 smaller ones with a badge over two of their corners
        let cards: Vec<RgbImage> = (1..11).map(|seed| blocks(200, 280, seed)).collect();
        let matcher = matcher_of_arts(&cards);
        let place = |i: usize| match i {
            0..2 => found(40.0 + i as f32 * 300.0, 20.0, 200.0).rect,
            _ => {
                let (column, row) = ((i - 2) % 4, (i - 2) / 4);
                found(
                    33.0 + column as f32 * 121.0,
                    334.0 + row as f32 * 163.0,
                    90.0,
                )
                .rect
            }
        };
        let mut page = RgbImage::from_pixel(560, 660, image::Rgb([250; 3]));
        for (i, card) in cards.iter().enumerate() {
            let r = place(i);
            let (w, h) = (r.w as u32, r.h as u32);
            let small = image::imageops::thumbnail(card, w, h);
            image::imageops::replace(&mut page, &small, r.x as i64, r.y as i64);
            if i >= 2 {
                let badge = RgbImage::from_pixel(36, 24, image::Rgb([255, 180, 0]));
                let (left, right) = (r.x as i64 - 8, (r.x + r.w) as i64 - 28);
                let (top, bottom) = (r.y as i64 - 8, (r.y + r.h) as i64 - 16);
                image::imageops::replace(&mut page, &badge, right, top);
                image::imageops::replace(&mut page, &badge, left, bottom);
            }
        }
        let on_place = |i: usize| Found {
            entry: i,
            ..found(place(i).x, place(i).y, place(i).w)
        };
        let search = |first: &[usize]| {
            let mut search = Search::new(page.clone());
            search.found = vec![on_place(0), on_place(1)];
            search.maybe_columns = Some(search.found.clone());
            search.in_columns = true;
            search.found.extend(first.iter().map(|&i| on_place(i)));
            search.stage = Stage::ArtTries(vec![], 0);
            while !search.step(&matcher) && !matches!(search.stage, Stage::TurnedHypotheses(..)) {}
            search
        };
        let all = search(&[4]);
        assert!(all.in_columns);
        let mut entries: Vec<usize> = all.found().iter().map(|f| f.entry).collect();
        entries.sort();
        assert_eq!(entries, (0..cards.len()).collect::<Vec<_>>());

        // with none of them, there is nothing to tell that there is a section
        assert!(!search(&[]).in_columns);
    }

    /// A deck picture with a large oshi, and smaller cards at these places (x, y). Searched with only
    /// the smaller cards found.
    fn with_a_large_oshi(scale: f32, places: &[(f32, f32)]) -> Search {
        use crate::matcher::tests::{blocks, matcher_of_arts};

        let all: Vec<RgbImage> = (1..places.len() as u32 + 2)
            .map(|seed| blocks(200, 280, seed))
            .collect();
        let mut index = matcher_of_arts(&all).index;
        (index.entries[0].is_main, index.entries[0].max_amount) = (false, 1);
        let matcher = Matcher::new(index);
        let rects = std::iter::once(found(20.0, 20.0, 90.0 * scale).rect)
            .chain(places.iter().map(|&(x, y)| found(x, y, 90.0).rect));
        let mut page = RgbImage::from_pixel(900, 720, image::Rgb([240; 3]));
        let mut cards = vec![];
        for (entry, (card, rect)) in all.iter().zip(rects).enumerate() {
            let small = image::imageops::thumbnail(card, rect.w as u32, rect.h as u32);
            image::imageops::replace(&mut page, &small, rect.x as i64, rect.y as i64);
            cards.push(Found {
                entry,
                rect,
                ..found(0.0, 0.0, 90.0)
            });
        }
        let mut search = Search::new(page);
        search.found = cards.split_off(1);
        search.stage = Stage::Grid(vec![], 0, false);
        while !search.step(&matcher) && !matches!(search.stage, Stage::TurnedHypotheses(..)) {}
        search
    }

    #[test]
    fn an_oshi_much_larger_than_the_other_cards_is_found() {
        let places: Vec<(f32, f32)> = (0..12)
            .map(|i| ((i % 6) as f32, (i / 6) as f32))
            .map(|(column, row)| (20.0 + column * 100.0, 360.0 + row * 150.0))
            .collect();
        for scale in [1.4, 1.63, 1.83, 2.0] {
            let search = with_a_large_oshi(scale, &places);
            assert!(search.in_columns);
            let oshi = search.found().iter().find(|f| f.entry == 0);
            let oshi = oshi.unwrap_or_else(|| panic!("no oshi of scale {scale}"));
            let place = found(20.0, 20.0, 90.0 * scale).rect;
            assert!(oshi.rect.iou(&place) > 0.7, "{:?}", oshi.rect);
            assert_eq!(search.found().len(), 13);
        }
    }

    #[test]
    fn the_large_oshi_of_a_few_cards_is_kept() {
        // a cheer next to the oshi, and two other cards: there is nothing to tell a grid
        let places = [(220.0, 60.0), (20.0, 360.0), (120.0, 360.0)];
        let search = with_a_large_oshi(1.63, &places);
        assert!(!search.in_columns);
        let mut entries: Vec<usize> = search.found().iter().map(|f| f.entry).collect();
        entries.sort();
        assert_eq!(entries, [0, 1, 2, 3]);
    }

    #[test]
    fn a_guess_does_not_hide_a_large_card_that_shines() {
        use crate::foil::tests::{CARD, shining};
        use crate::matcher::tests::{blocks, hash_from_bits, make_entry, matcher_of};
        use hocg_fan_sim_assets_model::CardRarity;

        let cards: Vec<RgbImage> = (1..6).map(|seed| blocks(120, 168, seed)).collect();
        let entries = (1..=cards.len()).map(|i| {
            let hash = hash_from_bits(i);
            make_entry(&format!("hBP01-00{i}"), 0, CardRarity::Common, hash)
        });
        let matcher = matcher_of(entries.collect(), &cards);
        let mut search = Search::new(shining(&cards[2]));
        // a part of it that looks a bit like another card
        search.found = vec![Found {
            uncertain: true,
            ..found(120.0, 100.0, 30.0)
        }];
        search.stage = Stage::ArtTries(vec![], 0);
        while !search.step(&matcher) && !search.is_waiting() {}
        assert_eq!(search.found().len(), 1);
        assert_eq!(search.found()[0].entry, 2);
        assert!(search.found()[0].rect.iou(&CARD) > 0.9);
    }

    #[test]
    fn small_cards_in_line_are_a_section() {
        let mut cards: Vec<Found> = (0..5)
            .map(|i| found(i as f32 * 120.0, 200.0, 100.0))
            .collect();
        // the cheers of a deck builder, a row of 3 small cards
        let section: Vec<Found> = (0..3)
            .map(|i| found(i as f32 * 200.0, 20.0, 40.0))
            .collect();
        cards.extend(section.clone());
        drop_small(&mut cards);
        assert_eq!(cards.len(), 8);

        // parts of cards that look like a card: alone, not in line, or on the cards
        cards.truncate(5);
        cards.push(found(0.0, 20.0, 40.0));
        cards.push(found(300.0, 90.0, 40.0));
        cards.extend((0..3).map(|i| found(20.0 + i as f32 * 120.0, 230.0, 42.0)));
        drop_small(&mut cards);
        assert_eq!(cards.len(), 5);
        assert!(cards.iter().all(|c| c.rect.w == 100.0));

        // tiny clutter boxes cannot outvote a full-size confident card in a photo
        let mut photo = vec![
            found(500.0, 140.0, 220.0),
            found(340.0, 20.0, 60.0),
            found(780.0, 20.0, 60.0),
        ];
        drop_photo_clutter(&mut photo, 1200.0);
        assert_eq!(photo.len(), 1);
        assert_eq!(photo[0].rect.w, 220.0);
    }

    #[test]
    fn parts_of_fanned_copies_are_counted_with_the_card() {
        let doubtful = |x: f32, entry: usize| Found {
            uncertain: true,
            entry,
            ..found(x, 0.0, 100.0)
        };
        let mut row = vec![
            found(0.0, 0.0, 100.0),
            // a part of the copies fanned out from under it, then another one further along
            doubtful(105.0, 0),
            doubtful(230.0, 0),
            // another card, and the same one apart from them
            doubtful(335.0, 1),
            doubtful(600.0, 0),
        ];
        mark_fanned(&mut row, |a, b| a == b);
        let under: Vec<bool> = row.iter().map(|f| f.under).collect();
        assert_eq!(under, [false, true, true, false, false]);

        // (an uncertain card is not a part of the copies under another uncertain one)
        let mut alone = vec![doubtful(0.0, 0), doubtful(105.0, 0)];
        mark_fanned(&mut alone, |a, b| a == b);
        assert!(alone.iter().all(|f| !f.under));

        // (another printing is one of them, only under a card that nothing is over)
        for (dist, is_under) in [(50, true), (200, false)] {
            let mut top = found(0.0, 0.0, 100.0);
            top.dist = dist;
            let mut row = vec![top, doubtful(105.0, 1)];
            mark_fanned(&mut row, |_, _| true);
            assert_eq!(row[1].under, is_under);
        }
    }

    #[test]
    fn a_card_over_a_corner_of_another_one_is_across_it() {
        let card = Rect::upright(0.0, 0.0, 100.0, 140.0);
        assert!(is_across(&card, &Rect::upright(35.0, 60.0, 100.0, 140.0)));
        assert!(is_across(&card, &Rect::upright(-35.0, -60.0, 100.0, 140.0)));
        // beside it, or above it
        assert!(!is_across(&card, &Rect::upright(35.0, 5.0, 100.0, 140.0)));
        assert!(!is_across(&card, &Rect::upright(10.0, 70.0, 100.0, 140.0)));
    }
}
