//! Finds cards in a picture of a deck (screenshots of deck builders, photos).
//!
//! Rectangles of the shape of a card are made from long straight edges (see [`crate::edges`]),
//! and kept when they look like an illustration of the database (see [`crate::matcher`]). Deck
//! lists put their cards in a grid, so the places of the grid without a card are tried next,
//! with more tolerance (see [`crate::grid`]). Cards on a table are not all straight: their sides
//! are looked for a bit turned too. Last, the rectangles that were not cards, and windows across
//! uncovered areas, are tried again by their artwork alone: it changes less than the whole card
//! in photos. The cards partly under others are then looked for by the part of their artwork that
//! can be seen (see [`crate::shingles`] and [`crate::covered`]).

use crate::covered::{self, Covered};
use crate::edges::{self, Edges, TURNS};
use crate::grid::{art_scan_windows, grid_hypotheses, median_size, sizes};
use crate::integral::Integral;
use crate::matcher::{ACCEPT, ART_NEAR, Found, Matcher};
use crate::rect::{CARD_RATIO, Rect};
use crate::shingles::Shingles;
use image::RgbImage;

/// Turned rectangles are tried when their sides are on edges this much (the cards turned are
/// on a table, apart: their sides show), best first,
const TURNED_SUPPORT: f32 = 0.75;
/// until this many in a row are not cards.
const TURNED_MISSES: usize = 200;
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
/// Windows of the other sizes of the cards found in a screenshot (its sections can have different
/// ones, e.g. a large oshi next to large cheers): (step in card sizes, at most this many windows).
const SECTION_ART_SCAN: (f32, f32) = (0.06, 3000.0);
/// A picture at least this flat is likely a screenshot: most photos are much less, but not all
/// (e.g. with a dark or overexposed table), so the cards found have to tell too.
const SCREENSHOT_FLATNESS: f32 = 0.2;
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
    /// the rectangles tried that were not cards
    rejected: Vec<Rect>,
    /// the ones that could be parts of cards under others
    parts: Vec<Rect>,
    /// the artworks were looked for with windows of large cards (no card was found before)
    alone: bool,
    stage: Stage,
    found: Vec<Found>,
}

enum Stage {
    /// the rectangles that could be cards
    Hypotheses,
    /// trying them, from the next one
    Cards(Vec<(f32, Rect)>, usize),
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
    ArtScreen(Vec<Rect>, usize, Vec<(u32, Rect)>),
    /// trying them, from the next one
    ArtTries(Vec<Rect>, usize),
    /// walking shingled (overlapping) rows detected from periodic card-side edges
    Shingles(Box<Shingles>),
    /// looking for the cards partly under others
    Covered(Box<Covered>),
    Done,
}

/// A rectangle is on a card found.
fn on_card(found: &[Found], r: &Rect, max_overlap: f32) -> bool {
    found.iter().any(|f| f.rect.overlap(r) > max_overlap)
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
            rejected: vec![],
            parts: vec![],
            alone: false,
            stage,
            found: vec![],
        }
    }

    pub fn into_image(self) -> RgbImage {
        self.img
    }

    pub fn image(&self) -> &RgbImage {
        &self.img
    }

    pub fn integral(&self) -> &Integral {
        &self.integral
    }

    /// The cards found, row by row (when done).
    pub fn found(&self) -> &[Found] {
        &self.found
    }

    /// From 0 to 1.
    pub fn progress(&self) -> f32 {
        let part = |next: usize, len: usize| next as f32 / len.max(1) as f32;
        match &self.stage {
            Stage::Hypotheses => 0.0,
            Stage::Cards(all, next) => 0.05 + 0.55 * part(*next, all.len()),
            Stage::Grid(all, next, _) => 0.60 + 0.12 * part(*next, all.len()),
            Stage::TurnedHypotheses(next, _) => 0.72 + 0.08 * part(*next, TURNS.len()),
            Stage::Turned(all, next, _) => 0.80 + 0.10 * part(*next, all.len()),
            Stage::ArtScreen(all, next, _) => 0.90 + 0.06 * part(*next, all.len()),
            Stage::ArtTries(all, next) => 0.96 + 0.03 * part(*next, all.len()),
            Stage::Shingles(_) => 0.97,
            Stage::Covered(covered) => 0.97 + 0.03 * covered.progress(),
            Stage::Done => 1.0,
        }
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
            all.retain(|r| {
                near.iter().any(|(w, h)| {
                    (w * 0.72..=w / 0.72).contains(&r.w) && (h * 0.72..=h / 0.72).contains(&r.h)
                })
            });
        }
        self.alone = self.found.is_empty();
        all.extend(self.art_scan_windows());
        self.stage = Stage::ArtScreen(all, 0, vec![]);
    }

    /// Windows of the size of the cards found across the uncovered areas.
    fn art_scan_windows(&self) -> Vec<Rect> {
        let (w, h) = (self.img.width() as f32, self.img.height() as f32);
        if self.found.is_empty() {
            let largest = h.min(w / CARD_RATIO);
            return (ALONE_SCAN.iter())
                .flat_map(|&(scale, step, max)| {
                    let ch = largest * scale;
                    art_scan_windows((ch * CARD_RATIO, ch), w, h, 0.0, step, max)
                })
                .collect();
        }
        let scans = if self.in_columns {
            GRID_ART_SCAN.to_vec()
        } else {
            let (mw, _) = median_size(&self.found);
            let min_w = (self.found.iter().map(|f| f.rect.w)).fold(f32::INFINITY, f32::min);
            let smaller = self.found.len() < 3 || min_w < mw * 0.94;
            [ART_SCAN, if smaller { ART_SCAN_SMALLER } else { &[] }].concat()
        };
        let (cw, ch) = median_size(&self.found);
        let mut windows: Vec<Rect> = (scans.into_iter())
            .flat_map(|(scale, a, step, max)| {
                art_scan_windows((cw * scale, ch * scale), w, h, a, step, max)
            })
            .collect();
        if self.in_columns {
            let (step, max) = SECTION_ART_SCAN;
            let others = sizes(&self.found).into_iter();
            for size in others.filter(|(w, _)| *w >= 48.0 && !(0.94..1.5).contains(&(w / cw))) {
                windows.extend(art_scan_windows(size, w, h, 0.0, step, max));
            }
        }
        windows
    }

    /// Does a step of the search. Returns `true` when it is done.
    pub fn step(&mut self, m: &Matcher) -> bool {
        if m.index.entries.is_empty() {
            self.stage = Stage::Done;
        }
        let img = &self.integral;
        let max_overlap = self.max_overlap();
        match &mut self.stage {
            Stage::Hypotheses => {
                let all = edges::hypotheses(&self.img, &self.edges, &[0.0], &[]);
                self.stage = Stage::Cards(all, 0);
            }
            Stage::Cards(all, next) => {
                // the next rectangle that is not on a card already
                let free = (*next..all.len()).find(|&i| !on_card(&self.found, &all[i].1, 0.3));
                let Some(i) = free else {
                    let (w, h) = (self.img.width() as f32, self.img.height() as f32);
                    let (grid, in_columns) = grid_hypotheses(&self.found, w, h, false);
                    self.in_columns = in_columns;
                    self.stage = Stage::Grid(grid, 0, false);
                    return false;
                };
                *next = i + 1;
                let (_, r) = all[i];
                match m.try_rect(img, r, false) {
                    Some(f) if !on_card(&self.found, &f.rect, 0.3) => self.found.push(f),
                    _ => self.rejected.push(r),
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
                        let (mut grid, _) = grid_hypotheses(&self.found, w, h, flat);
                        grid.retain(|(_, between)| *between);
                        self.stage = Stage::Grid(grid, 0, false);
                        return false;
                    }
                    // (deck-builder screenshots only have upright cards)
                    if !self.in_columns
                        && self.found.len() >= 2
                        && self.edges.flatness() >= SCREENSHOT_FLATNESS
                    {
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
            Stage::ArtScreen(all, next, near) => {
                let end = (*next + ART_CHUNK).min(all.len());
                for r in &all[*next..end] {
                    if !on_card(&self.found, r, max_overlap)
                        && let Some(art) = m.art_hash(img, r)
                        && let Some(d) = m.closest_art(&art)
                        && d <= ART_NEAR
                    {
                        near.push((d, *r));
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
                    // the cards found by large windows show the size of the others
                    if self.alone && !self.found.is_empty() {
                        self.enter_art_screen();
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
                        let (grid, in_columns) = grid_hypotheses(&self.found, w, h, true);
                        self.in_columns = in_columns;
                        self.stage = if in_columns {
                            Stage::Grid(grid, 0, false)
                        } else {
                            self.found = before;
                            Stage::TurnedHypotheses(0, vec![])
                        };
                        return false;
                    }
                    // (the fans of a deck list are copies of the card found at their start)
                    if !self.found.is_empty()
                        && self.found.len() < ALL_FOUND
                        && !self.in_columns
                        && let Some(shingles) = Shingles::detect(
                            &self.edges,
                            &self.found,
                            self.img.width() as usize,
                            self.img.height() as usize,
                        )
                    {
                        self.stage = Stage::Shingles(Box::new(shingles));
                        return false;
                    }
                    return self.enter_covered(m);
                };
                *next = i + 1;
                // (about the size of the other cards; deck builders can show a larger oshi)
                let max_scale = if self.in_columns { 1.65 } else { 1.0 / 0.75 };
                let conflicts = |f: &Found| {
                    let cn = &m.index.entries[f.entry].card_number;
                    // (an artwork across cards found, mostly on them, is parts of them)
                    let (on, cards) = on_cards(&self.found, &f.rect);
                    (cards >= 2 && on > STRADDLE)
                        || self.found.iter().any(|o| {
                            let overlap = o.rect.overlap(&f.rect);
                            if self.in_columns || &m.index.entries[o.entry].card_number == cn {
                                overlap > 0.3
                            } else {
                                // different cards of a photo can overlap a bit, when sure
                                overlap > PHOTO_OVERLAP || (overlap > 0.3 && f.uncertain)
                            }
                        })
                };
                let section_size = |f: &Found| {
                    let near = |o: &Found| (0.94..=1.06).contains(&(o.rect.w / f.rect.w));
                    self.in_columns && self.found.iter().any(near)
                };
                if let Some(f) = m.try_art(img, all[i], self.in_columns)
                    && (about_size(&self.found, &f, 0.75, max_scale) || section_size(&f))
                    && !conflicts(&f)
                {
                    self.found.push(f);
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
                        for f in shingles.finish() {
                            let (cx, cy) = (f.rect.x + f.rect.w / 2.0, f.rect.y + f.rect.h / 2.0);
                            let dup = self.found.iter().any(|o| {
                                let (ox, oy) =
                                    (o.rect.x + o.rect.w / 2.0, o.rect.y + o.rect.h / 2.0);
                                (ox - cx).hypot(oy - cy) < f.rect.w * 0.25
                            });
                            if !dup {
                                self.found.push(f);
                            }
                        }
                    }
                    return self.enter_covered(m);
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
                    self.finish_found();
                    return true;
                }
            }
            Stage::Done => {}
        }
        matches!(self.stage, Stage::Done)
    }

    /// Looks for the cards partly under others, in a photo. Returns `true` when the search is done
    /// instead.
    fn enter_covered(&mut self, m: &Matcher) -> bool {
        if self.in_columns || self.found.len() >= ALL_FOUND {
            self.finish_found();
            return true;
        }
        let parts = std::mem::take(&mut self.parts);
        self.stage = Stage::Covered(Box::new(Covered::new(m, parts)));
        false
    }

    fn finish_found(&mut self) {
        self.found.sort_by(|a, b| {
            let row = |f: &Found| (f.rect.y / (f.rect.h * 0.5)) as i32;
            row(a).cmp(&row(b)).then(a.rect.x.total_cmp(&b.rect.x))
        });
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
        }
    }

    /// The search in a flat picture with these cards found, after it was read as a deck list where
    /// one more card was found.
    fn read_as_a_deck_list(cards: &[Found]) -> Search {
        let matcher = crate::matcher::tests::any_matcher();
        let mut search = Search::new(RgbImage::from_pixel(900, 900, image::Rgb([40; 3])));
        search.found = cards.to_vec();
        search.stage = Stage::Grid(vec![], 0, false);
        search.step(&matcher);
        assert!(search.in_columns && matches!(search.stage, Stage::ArtScreen(..)));
        search.found.push(found(420.0, 420.0, 100.0));
        search.stage = Stage::ArtTries(vec![], 0);
        search.step(&matcher);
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
}
