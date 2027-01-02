//! Finds the hololive OCG cards in a picture (a screenshot of a deck builder, or a photo of
//! cards), and the number of copies written next to them.
//!
//! The cards are recognized by their illustrations, compared with the image hashes of the card
//! database, and by their artworks in photos (see [`search`]), in the picture straightened when
//! it is a bit tilted (see [`tilt`]) or seen from above when it is a photo taken at an angle (see
//! [`keystone`]). The numbers of copies are read from the labels that deck builders draw next to
//! the cards (see [`labels`]), or the copies stacked under the cards of a photo are counted (see
//! [`stacks`]).

mod around;
mod art;
mod askew;
mod counter;
mod covered;
mod crop;
mod edges;
mod field;
mod foil;
mod grid;
mod hash;
mod integral;
mod keystone;
mod labels;
mod live;
mod locate;
mod matcher;
mod net;
mod outlines;
mod partial;
mod photo;
mod placer;
mod plane;
mod problems;
mod progress;
mod quad;
mod reader;
mod rect;
mod search;
mod segments;
mod shingles;
mod shrink;
mod stacks;
mod tilt;
mod unread;
mod whole;

use hocg_fan_sim_assets_model::CardsDatabase;
use hocg_fan_sim_assets_model::card_codes::CardCodes;
use hocg_fan_sim_assets_model::recognition::RecognitionTable;
pub use image::RgbImage;
use image::{GrayImage, imageops};
use labels::Label;
use matcher::{Found, Matcher};
use photo::Networks;
pub use problems::Problem;
use progress::{Progress, Work};
use quad::Quad;
use rect::Rect;
use search::Search;
pub use shrink::{Shrink, longest_of_details, longest_to_read};
use stacks::{Card, Stacks};
use std::sync::Arc;

pub use live::{Guess, Lens};

/// The cards of a deck list narrower than this are too small (in pixels), and how wide they are on
/// the larger picture that is searched then, at least this much larger.
const SMALL_CARD: f32 = 50.0;
const CLOSER_CARD: f32 = 70.0;
const LARGER: f32 = 1.2;

/// With fewer cards, the picture may be sideways (e.g. a photo taken in portrait of cards in
/// landscape): it is also read turned a quarter turn each way.
const FEW_CARDS: usize = 5;
/// With less cards than this from above, the picture is also searched as it was taken.
const CARDS_FROM_ABOVE: usize = 8;
/// With this many certain cards, the picture is not read turned sideways: none of the pictures
/// that are sideways had any.
const UPRIGHT_CARDS: usize = 2;
/// Turned sideways, a picture must have at least this many cards (a picture has more ways to
/// look like a card).
const SIDEWAYS_CARDS: usize = 3;

/// A place this close to a card found (in card widths) is on it, or is likely its copies when it
/// has some next to it.
const ON_CARD: f32 = 0.5;
const ON_COPIES: f32 = 1.5;
/// The most a copy is usually moved from the one over it.
const COPY: f32 = 0.35;

/// A card found in a picture.
#[derive(Debug, Clone, PartialEq)]
pub struct FoundCard {
    pub card_number: String,
    pub illustration_idx: usize,
    /// where the card is, in pixels: left, top, width, height (before it is turned)
    pub rect: [f32; 4],
    /// what can be seen of the card, and of the copies counted with it if it is known where they are
    /// (see [`Reading::are_copies_seen`]), turned as much as the card
    pub seen: [f32; 4],
    /// how much the card is turned clockwise about its center, in degrees
    pub angle: f32,
    /// the number of copies written next to the card, if it can be read (or 1 when only the other
    /// cards have theirs written)
    pub amount: Option<u32>,
    /// the number of copies that can be seen stacked under the card, and the card itself
    pub stacked: u32,
    /// the card recognition was borderline and should be double-checked
    pub uncertain: bool,
}

/// A card that seems to be in a picture, but that could not be recognized: where it is, and why.
struct MissedCard {
    rect: [f32; 4],
    reason: Problem,
}

/// Precomputed card-database hashes and lookup tables, reusable across pictures.
#[derive(Clone)]
pub struct Library {
    matcher: Arc<Matcher>,
    nets: Option<Arc<Networks>>,
}

impl Library {
    /// With the hashes to recognize the cards in photos published with the card database (empty
    /// when they can't be loaded: see [`Self::has_recognition`]).
    pub fn with_recognition(db: &CardsDatabase, recognition: &RecognitionTable) -> Self {
        Self {
            matcher: Arc::new(Matcher::new(hash::HashIndex::new(db, recognition))),
            nets: None,
        }
    }

    /// Whether it has the hashes to recognize the cards in photos. Without them, only the cards of
    /// screenshots are, and the ones that the networks find (see [`Reading::needs_recognition`]).
    pub fn has_recognition(&self) -> bool {
        !self.matcher.index.arts.is_empty()
    }

    /// With the networks that find the cards of photos, tell which ones they are, and count their
    /// copies (made by `detector/`), if they are ones, and the codes published with the card database
    /// to tell the cards.
    pub fn with_networks(mut self, networks: &[u8], codes: &CardCodes) -> Self {
        self.nets = Networks::parse(networks, codes, &self.matcher.index).map(Arc::new);
        self
    }

    /// Whether it has the networks.
    pub fn has_networks(&self) -> bool {
        self.nets.is_some()
    }
}

/// What is done before the search of the cards.
enum Prepared {
    /// the picture can be a photo that the networks read
    AsTaken,
    Nothing,
    /// the tilt of the picture is measured, if it is tilted (with near-upright edges kept for
    /// keystone if the picture wasn't tilted)
    Tilt(Option<f32>, Option<keystone::Samples>),
    /// the picture is straightened (carrying near-upright edges if it wasn't tilted)
    Straight(Option<keystone::Samples>),
    /// which quarter-turn brings the far side to the top and how much narrower it is than the
    /// near side, if it is a photo taken at an angle
    Keystone(Option<(Turn, f32)>),
    /// the picture is seen from above
    Above,
    /// the search is ready
    Search,
}

/// How the picture is turned to be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Turn {
    Upright,
    /// a quarter turn clockwise
    Right,
    /// a quarter turn counterclockwise
    Left,
}

/// Pictures with at least this many individually recognized cards are laid out copy by copy
/// (e.g. a 50-card grid screenshot), not fanned in stacks.
const UNSTACKED_CARDS: usize = 40;

/// What looks like a photo is the list of a deck builder when at least this much of its cards have
/// a label.
const LABELLED: f32 = 0.85;

/// Without the hashes to recognize the cards in photos, the cards found are likely right when they
/// are at most this far from their illustrations, on average, and certain: in photos, they are not.
const SCREENSHOT_DIST: u32 = 80;

/// How long the count of the stacks, and a search of the cards that can be seen well, are (see
/// [`Work`]).
const STACKS_WORK: f32 = 2.4;
const SEARCH_WORK: f32 = 2.5;

/// What the networks do is a part of the work of its own, with this much left after it.
const PHOTO_PART: u32 = u32::MAX - 1;
const AFTER_PHOTO: f32 = 0.05;

/// Whether the cards found might have copies stacked under them (unlabelled and not a full
/// copy-by-copy grid).
fn may_have_stacks(cards: &[FoundCard]) -> bool {
    if cards.is_empty() || cards.len() >= UNSTACKED_CARDS {
        return false;
    }
    let written = cards.iter().filter(|c| c.amount.is_some()).count();
    written * 2 < cards.len()
}

/// A card found, for stack counting.
#[derive(Debug, Clone, Copy)]
struct StackEntry {
    entry: usize,
    rect: Rect,
    /// what isn't under other cards
    seen: Rect,
    /// the copies recognized under it, and whether there are no others
    copies: u32,
    shingled: bool,
}

/// Input kept for stack counting once the winning search is chosen: searched picture and the
/// cards found.
type StackInput = (RgbImage, Vec<StackEntry>);

/// The cards found that are in the deck: a deck builder can also show the others, with 0 copies.
fn in_deck(cards: Vec<FoundCard>, entries: Vec<StackEntry>) -> (Vec<FoundCard>, Vec<StackEntry>) {
    (cards.into_iter().zip(entries))
        .filter(|(card, _)| card.amount != Some(0))
        .unzip()
}

/// A search of the cards that can be seen well, paused: only the one that found the most is worth
/// to look for the others, which takes longer.
struct Candidate {
    search: Search,
    searched: Searched,
}

impl Candidate {
    /// How many cards are certain, and how many it found.
    fn score(&self) -> (usize, usize) {
        let found = self.search.found();
        let sure = found.iter().filter(|f| !f.uncertain).count();
        (sure, found.len())
    }

    /// Whether it has more cards than another one, or as many that look more like their
    /// illustrations.
    fn is_better_than(&self, other: &Self) -> bool {
        let far = |candidate: &Self| -> u32 {
            let found = candidate.search.found();
            found.iter().map(|f| f.dist).sum()
        };
        let order = self.score().cmp(&other.score());
        order.then_with(|| far(other).cmp(&far(self))).is_gt()
    }

    /// It is likely of the right side up: it has enough cards, or one close enough.
    fn is_enough(&self) -> bool {
        let close = search::CLOSE_UP * self.searched.size.0.max(1) as f32;
        let found = self.search.found();
        found.len() >= FEW_CARDS || found.iter().any(|f| !f.uncertain && f.rect.w >= close)
    }
}

/// Which stage [`Reading`] is currently in, for progress feedback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Initial upright scan of the picture.
    Reading,
    /// Retrying the picture rotated sideways because few cards were found upright.
    Sideways,
    /// Trying another perspective correction for a photo taken at an angle.
    AdjustingAngle,
    /// Looking for overlapping or partially covered cards.
    Overlapping,
    /// Looking for cards turned at an angle.
    Tilted,
    /// Checking cards with glare or foil reflection.
    Foils,
    /// Counting stacked copies under the cards found.
    CountingCopies,
}

/// How the picture searched was made from the straightened one.
struct Searched {
    turn: Turn,
    /// the size of the picture before `turn`
    size: (u32, u32),
    above: Option<keystone::Keystone>,
    /// quarter-turn applied before keystone when the far side was on the left or right
    pre_turn: Turn,
    /// the size of the straightened picture before `pre_turn`
    pre_size: (u32, u32),
    /// the lines of a photo looked like it was taken at an angle, but it is searched as it was
    /// taken
    as_taken: bool,
    /// how much larger it is than the picture (see [`Reading::look_closer`])
    closer: f32,
}

/// The reading of a picture, a step at a time: each step is short (a few milliseconds), so a
/// page can stay responsive between steps.
///
/// ```ignore
/// let library = Library::with_recognition(&db, &recognition);
/// let mut reading = Reading::with_library(picture, library);
/// while !reading.step() {}
/// let cards = reading.cards();
/// ```
pub struct Reading {
    matcher: Arc<Matcher>,
    nets: Option<Arc<Networks>>,
    /// the network looks at the photo, before any search
    photo: Option<Box<photo::Photo>>,
    /// it found the cards
    is_seen: bool,
    /// the size of the picture
    size: (u32, u32),
    /// how light the picture is, to tell what is wrong with it
    light: GrayImage,
    /// the picture, straightened when it is tilted
    picture: RgbImage,
    /// the picture as it was taken, less reduced, to read what is written small
    details: Option<RgbImage>,
    /// how much larger the picture searched is, if the cards were too small on the other one
    closer: Option<f32>,
    /// what is done before the search (a step each)
    prepared: Prepared,
    /// how the picture is straightened, and its tilt
    straightened: Option<(tilt::Turned, f32)>,
    /// how much narrower the top of the picture is than its bottom, if it is a photo taken at an
    /// angle, and the picture (already `pre_turn`ed) before it is seen from above
    keystone: Option<(f32, RgbImage)>,
    /// quarter-turn applied before keystone, and the straightened picture size before it
    pre_turn: Turn,
    pre_size: (u32, u32),
    /// the view of the picture from above (the next one is a bit taller), if it was taken at an
    /// angle
    view: usize,
    above: Option<keystone::Keystone>,
    /// the picture from above and its `pre_turn`, while it is searched as it was taken
    from_above: Option<(RgbImage, Option<keystone::Keystone>, Turn)>,
    turn: Turn,
    search: Search,
    /// the best search so far, and the other ones without a card
    best: Option<Candidate>,
    empty: Vec<Candidate>,
    /// the search is the best one, now for all the cards
    chosen: Option<Searched>,
    /// the count of the copies of the cards of the best search, the last thing done
    stacks: Option<(Stacks, Searched)>,
    cards: Vec<FoundCard>,
    missed: Vec<MissedCard>,
    /// it is a photo, and what makes its uncertain cards hard to read
    is_photo: bool,
    /// all the cards found look a lot like their illustrations
    is_sharp: bool,
    doubts: Vec<Problem>,
    problems: Vec<Problem>,
    done: bool,
    /// how many searches were started
    searches: u32,
    progress: Progress,
}

impl Reading {
    pub fn with_library(picture: RgbImage, library: Library) -> Self {
        Self {
            matcher: library.matcher,
            nets: library.nets,
            photo: None,
            is_seen: false,
            size: picture.dimensions(),
            light: imageops::grayscale(&picture),
            pre_turn: Turn::Upright,
            pre_size: picture.dimensions(),
            picture,
            details: None,
            closer: None,
            prepared: Prepared::AsTaken,
            straightened: None,
            keystone: None,
            view: 0,
            above: None,
            from_above: None,
            turn: Turn::Upright,
            search: Search::new(RgbImage::new(0, 0)),
            best: None,
            empty: vec![],
            chosen: None,
            stacks: None,
            cards: vec![],
            missed: vec![],
            is_photo: false,
            is_sharp: false,
            doubts: vec![],
            problems: vec![],
            done: false,
            searches: 0,
            progress: Progress::default(),
        }
    }

    /// With the same picture, less reduced: the numbers of copies can be too small to be read on the
    /// other one.
    pub fn with_details(mut self, details: Option<RgbImage>) -> Self {
        self.details = details;
        self
    }

    /// Does a step of the reading. Returns `true` when it is done.
    pub fn step(&mut self) -> bool {
        if let (Some(photo), Some(nets)) = (&mut self.photo, &self.nets) {
            if photo.step(nets) {
                self.see();
            }
            return false;
        }
        if !matches!(self.prepared, Prepared::Search) {
            match std::mem::replace(&mut self.prepared, Prepared::Search) {
                Prepared::AsTaken => {
                    if self.nets.is_some() {
                        self.search = Search::new(self.picture.clone());
                        if self.search.is_noisy() {
                            let photo = photo::Photo::new(&self.picture, photo::LONGEST);
                            self.photo = Some(Box::new(photo));
                        }
                    }
                    self.prepared = Prepared::Nothing;
                }
                Prepared::Nothing => {
                    let (w, h) = self.picture.dimensions();
                    let mut samples = keystone::Samples::new(w, h);
                    let tilt = tilt::measure_with(&self.picture, |x, y, gx, gy, strength| {
                        samples.push(x, y, gx, gy, strength);
                    });
                    self.prepared = Prepared::Tilt(tilt, tilt.is_none().then_some(samples));
                }
                Prepared::Tilt(tilt, samples) => {
                    let samples = if let Some(degrees) = tilt {
                        let (w, h) = self.picture.dimensions();
                        let turned = tilt::Turned::new(-degrees, w, h);
                        self.picture = turned.turn(&self.picture);
                        self.straightened = Some((turned, degrees));
                        None
                    } else {
                        samples
                    };
                    self.prepared = Prepared::Straight(samples);
                }
                Prepared::Straight(samples) => {
                    let top = match samples {
                        Some(samples) => samples.measure(),
                        None => keystone::measure(&self.picture),
                    };
                    self.prepared = Prepared::Keystone(top);
                }
                Prepared::Keystone(detected) => {
                    if let Some((pre_turn, top)) = detected {
                        let straight = std::mem::take(&mut self.picture);
                        self.pre_turn = pre_turn;
                        self.pre_size = straight.dimensions();
                        let turned = match pre_turn {
                            Turn::Upright => straight,
                            Turn::Right => imageops::rotate90(&straight),
                            Turn::Left => imageops::rotate270(&straight),
                        };
                        let (w, h) = turned.dimensions();
                        let above = keystone::Keystone::new(top, w, h, keystone::TALLER[0]);
                        self.picture = above.warp(&turned);
                        self.above = Some(above);
                        self.keystone = Some((top, turned));
                    }
                    self.prepared = Prepared::Above;
                }
                Prepared::Above => {
                    // (it is already there if it is searched as it was taken)
                    let is_same = self.straightened.is_none() && self.above.is_none();
                    if self.nets.is_none() || !is_same {
                        self.search = Search::new(self.picture.clone());
                    }
                    self.prepared = Prepared::Search;
                }
                Prepared::Search => unreachable!(),
            }
            return false;
        }
        if let Some((stacks, _)) = &mut self.stacks {
            if stacks.step() {
                self.add_copies();
                self.finish();
            }
            return self.done;
        }
        if self.done || !self.search.step(&self.matcher) {
            return self.done;
        }
        if self.chosen.is_none() {
            if !self.look_closer() {
                self.next_search();
            }
            return false;
        }
        if self.search.is_waiting() {
            return false;
        }
        let search = std::mem::replace(&mut self.search, Search::new(RgbImage::new(0, 0)));
        let searched = self.chosen.take().expect("checked is_some");
        let found = search.found();
        let is_read = found.len() >= SIDEWAYS_CARDS
            || (searched.turn == Turn::Upright || self.is_seen) && !found.is_empty();
        if !is_read && let Some(mut next) = self.empty.pop() {
            next.search.without_askew();
            self.choose(next);
            return false;
        }
        if is_read {
            let unread = search.unread().to_vec();
            self.is_photo = search.is_photo();
            let far: u32 = found.iter().map(|f| f.dist).sum();
            self.is_sharp =
                far <= SCREENSHOT_DIST * found.len() as u32 && found.iter().all(|f| !f.uncertain);
            self.doubts = search.doubts().iter().copied().flatten().collect();
            let (cards, kept) = found_cards(
                &self.matcher,
                &search,
                &searched,
                self.details_of(&searched),
            );
            let (mut cards, entries) = in_deck(
                cards,
                (kept.iter().map(|&i| &found[i]))
                    .map(|f| StackEntry {
                        entry: f.entry,
                        rect: f.rect,
                        seen: what_is_seen(f, found),
                        shingled: f.shingled,
                        copies: f.copies,
                    })
                    .collect(),
            );
            if self.is_seen {
                for (card, entry) in cards.iter_mut().zip(&entries) {
                    card.stacked = 1 + entry.copies;
                }
            }
            let stack_input: Option<StackInput> =
                (!self.is_seen && may_have_stacks(&cards)).then(|| (search.into_image(), entries));
            for card in &mut cards {
                place_card(card, &searched, &self.straightened, self.size);
            }
            self.cards = cards;
            self.missed = (unread.iter())
                .map(|unread| {
                    let (mut rect, mut angle) = (unread.rect.into(), 0.0);
                    let place = (&mut rect, &mut angle);
                    place_in_picture(place, &searched, &self.straightened, self.size);
                    MissedCard {
                        rect,
                        reason: unread.reason,
                    }
                })
                .collect();
            self.stacks = stack_input.map(|(picture, entries)| {
                let artworks = self.matcher.artworks();
                let index = &self.matcher.index;
                let cards = entries
                    .into_iter()
                    .map(|found| {
                        let entry = &index.entries[found.entry];
                        Card {
                            number: artworks.card(&entry.card_number),
                            rect: found.rect,
                            seen: found.seen,
                            max: match found.shingled {
                                true => entry.max_amount.min(1 + found.copies),
                                false => entry.max_amount,
                            },
                            is_main: entry.is_main,
                            copies: found.copies,
                        }
                    })
                    .collect();
                (Stacks::new(picture, cards, artworks), searched)
            });
        }
        self.empty.clear();
        if self.stacks.is_none() {
            self.finish();
        }
        self.done
    }

    /// Keeps the cards that the network found in the photo, if any: there is no need to search it.
    fn see(&mut self) {
        let Some(photo) = self.photo.take() else {
            return;
        };
        let mut found = photo.found();
        if found.is_empty() {
            return;
        }
        let mut unread = photo.unread();
        // (the picture is turned the way most of its cards are read)
        let turned = |f: &Found, from: f32| {
            ((f.rect.a - from + 540.0).rem_euclid(360.0) - 180.0).abs() < 45.0
        };
        let count = |from: f32| found.iter().filter(|f| turned(f, from)).count();
        let (upright, right, left) = (count(0.0) + count(180.0), count(-90.0), count(90.0));
        self.turn = match right.max(left) {
            most if most <= upright => Turn::Upright,
            most if most == right => Turn::Right,
            _ => Turn::Left,
        };
        let picture = std::mem::take(&mut self.picture);
        let size = picture.dimensions();
        if self.turn != Turn::Upright {
            for f in &mut found {
                f.rect = turn_rect(&f.rect, self.turn, size);
                f.covered = f.covered.map(|r| turn_rect(&r, self.turn, size));
                f.stack = f.stack.map(|r| turn_rect(&r, self.turn, size));
            }
            for outline in &mut unread {
                outline.quad = Quad::of_rect(&turn_rect(&outline.quad.rect(), self.turn, size));
            }
            self.search = Search::new(match self.turn {
                Turn::Right => imageops::rotate90(&picture),
                _ => imageops::rotate270(&picture),
            });
        }
        let search = std::mem::replace(&mut self.search, Search::new(RgbImage::new(0, 0)));
        self.search = search.with_found(&self.matcher, found, unread);
        self.prepared = Prepared::Search;
        self.is_seen = true;
        self.chosen = Some(Searched {
            turn: self.turn,
            size,
            above: None,
            pre_turn: Turn::Upright,
            pre_size: size,
            as_taken: false,
            closer: 1.0,
        });
    }

    /// The details of the picture searched, if it is the one that was taken.
    fn details_of(&self, searched: &Searched) -> Option<&RgbImage> {
        let is_same = self.straightened.is_none() && searched.above.is_none();
        self.details.as_ref().filter(|_| is_same)
    }

    /// Searches the picture of a deck list again, larger, when its cards are too small to be told
    /// apart. Returns whether it does.
    fn look_closer(&mut self) -> bool {
        let is_same = self.straightened.is_none() && self.keystone.is_none();
        let found = self.search.found();
        if self.closer.is_some()
            || !is_same
            || self.turn != Turn::Upright
            || self.search.is_photo()
            || found.len() < FEW_CARDS
        {
            return false;
        }
        let (card_w, _) = grid::median_size(found);
        let Some(details) = self.details.as_ref().filter(|_| card_w < SMALL_CARD) else {
            return false;
        };
        let largest = details.width() as f32 / self.picture.width() as f32;
        let closer = (CLOSER_CARD / card_w).min(largest);
        if closer < LARGER {
            return false;
        }
        let size = |v: u32| (v as f32 * closer).round() as u32;
        let (w, h) = (size(self.picture.width()), size(self.picture.height()));
        let filter = imageops::FilterType::Triangle;
        self.search = Search::new(imageops::resize(details, w, h, filter));
        self.searches += 1;
        self.closer = Some(closer);
        true
    }

    /// Keeps the best of the searches of the cards that can be seen well, then searches the
    /// picture another way, or for all the cards if it was the last one.
    fn next_search(&mut self) {
        self.searches += 1;
        let search = std::mem::replace(&mut self.search, Search::new(RgbImage::new(0, 0)));
        let size = match self.turn {
            Turn::Upright => search.image().dimensions(),
            _ => self.picture.dimensions(),
        };
        let searched = Searched {
            turn: self.turn,
            size,
            above: self.above.clone(),
            pre_turn: self.pre_turn,
            pre_size: self.pre_size,
            as_taken: self.from_above.is_some(),
            closer: self.closer.unwrap_or(1.0),
        };
        let was_as_taken = searched.as_taken;
        if let Some((picture, above, pre_turn)) = self.from_above.take() {
            (self.picture, self.above, self.pre_turn) = (picture, above, pre_turn);
        }
        let mut new = Candidate { search, searched };
        let (_, count) = new.score();
        let possible = self.turn == Turn::Upright || count >= SIDEWAYS_CARDS;
        let is_better =
            (self.best.as_ref()).is_none_or(|best| possible && new.is_better_than(best));
        let is_enough = if is_better {
            new.is_enough()
        } else {
            self.best.as_ref().is_some_and(Candidate::is_enough)
        };
        // few cards from above: it may not have been taken at an angle, the lines that looked like
        // it can be the drawing of a playmat
        let is_unsure = !is_enough || (FEW_CARDS..CARDS_FROM_ABOVE).contains(&count);
        let as_taken = match &self.keystone {
            Some((_, picture)) if is_unsure && !was_as_taken && self.is_first_view() => {
                Some(match self.pre_turn {
                    Turn::Upright => picture.clone(),
                    Turn::Right => imageops::rotate270(picture),
                    Turn::Left => imageops::rotate90(picture),
                })
            }
            _ => None,
        };
        let best = if is_better {
            Some(&new)
        } else {
            self.best.as_ref()
        };
        let is_upright = best.is_some_and(|best| best.score().0 >= UPRIGHT_CARDS);
        let turn = match self.turn {
            _ if self.view > 0 || is_enough => None,
            Turn::Upright if is_upright => None,
            Turn::Upright => Some(Turn::Right),
            Turn::Right => Some(Turn::Left),
            Turn::Left => None,
        };
        let taller = keystone::TALLER.get(self.view + 1).copied();
        let is_last =
            turn.is_none() && (was_as_taken || taller.is_none() || self.keystone.is_none());
        if is_last && is_better {
            self.picture = RgbImage::new(0, 0);
            self.keystone = None;
            self.chosen = Some(new.searched);
            self.search = new.search;
            return;
        }
        new.search.pause();
        if is_better {
            self.best = Some(new);
        } else if count == 0 {
            self.empty.push(new);
        }
        if let Some(picture) = as_taken {
            let from_above = std::mem::take(&mut self.picture);
            self.from_above = Some((from_above, self.above.take(), self.pre_turn));
            self.pre_turn = Turn::Upright;
            self.search = Search::new(picture);
        } else if let Some(turn) = turn {
            let picture = match turn {
                Turn::Right => imageops::rotate90(&self.picture),
                _ => imageops::rotate270(&self.picture),
            };
            self.turn = turn;
            self.search = Search::new(picture);
        } else if let Some(taller) = taller
            && let Some((top, straight)) = &self.keystone
        {
            // the next view from above, taller (drop view 0's picture first to cap peak memory)
            self.picture = RgbImage::new(0, 0);
            let (w, h) = straight.dimensions();
            let above = keystone::Keystone::new(*top, w, h, taller);
            let warped = above.warp(straight);
            if keystone::TALLER.get(self.view + 2).is_none() {
                self.keystone = None;
            }
            self.above = Some(above);
            self.view += 1;
            self.turn = Turn::Upright;
            self.search = Search::new(warped);
        } else {
            self.picture = RgbImage::new(0, 0);
            self.keystone = None;
            // (the cards of the others are not worth it, when some can be seen well)
            let best = self.best.take().expect("a search is done");
            if best.score().1 > 0 {
                self.empty.clear();
            }
            self.choose(best);
        }
    }

    fn is_first_view(&self) -> bool {
        self.view == 0 && self.turn == Turn::Upright
    }

    /// Looks for all the cards, with a paused search.
    fn choose(&mut self, mut best: Candidate) {
        self.searches += 1;
        best.search.resume();
        self.turn = best.searched.turn;
        self.search = best.search;
        self.chosen = Some(best.searched);
    }

    /// Adds what the count of the stacked copies found to the cards.
    fn add_copies(&mut self) {
        let Some((stacks, searched)) = self.stacks.take() else {
            return;
        };
        let copies = stacks.copies();
        let (copies, copies_of_hidden) = copies.split_at(self.cards.len());
        for (card, &copies) in self.cards.iter_mut().zip(copies) {
            card.stacked = copies;
        }
        // the cards hidden under the others, after the ones over them
        let mut after: Vec<Vec<FoundCard>> = vec![vec![]; self.cards.len()];
        let mut over = vec![];
        for (hidden, &copies) in stacks.hidden().iter().zip(copies_of_hidden) {
            let entry = &self.matcher.index.entries[hidden.entry];
            let mut card = FoundCard {
                card_number: entry.card_number.clone(),
                illustration_idx: entry.illustration_idx,
                rect: hidden.card.rect.into(),
                seen: hidden.card.seen.into(),
                angle: hidden.card.rect.a,
                amount: None,
                stacked: copies,
                uncertain: false,
            };
            place_card(&mut card, &searched, &self.straightened, self.size);
            // (the one over it can also be a hidden one)
            let top = match hidden.under.checked_sub(after.len()) {
                Some(hidden) => over[hidden],
                None => hidden.under,
            };
            over.push(top);
            after[top].push(card);
        }
        let cards = std::mem::take(&mut self.cards).into_iter().zip(after);
        self.cards = cards
            .flat_map(|(card, hidden)| std::iter::once(card).chain(hidden))
            .collect();
    }

    /// Tells what is wrong with the picture, the last thing done.
    fn finish(&mut self) {
        self.drop_counted();
        let light = std::mem::take(&mut self.light);
        if self.is_photo {
            let missed: Vec<Problem> = self.missed.iter().map(|missed| missed.reason).collect();
            self.problems = problems::problems(&light, &self.cards, &missed, &self.doubts);
        }
        self.done = true;
    }

    /// Forgets the cards missed that are the copies of one found after all.
    fn drop_counted(&mut self) {
        let center = |[x, y, w, h]: [f32; 4]| (x + w / 2.0, y + h / 2.0);
        let cards = &self.cards;
        self.missed.retain(|missed| {
            let (x, y) = center(missed.rect);
            !cards.iter().any(|card| {
                let (cx, cy) = center(card.rect);
                let far = (x - cx).hypot(y - cy) / card.rect[2].min(card.rect[3]);
                let fan = match card.stacked {
                    1 => ON_CARD,
                    copies if missed.reason == Problem::Overlapping => {
                        ON_COPIES.max(COPY * copies as f32)
                    }
                    copies => ON_CARD.max(COPY * copies as f32),
                };
                far < fan
            })
        });
    }

    /// From 0 to 1, never less than it was before.
    pub fn progress(&mut self) -> f32 {
        if self.done {
            return 1.0;
        }
        if let (Some(photo), Some(nets)) = (&self.photo, &self.nets) {
            return self.progress.at(Work {
                part: PHOTO_PART,
                done: photo.progress(nets),
                length: 1.0,
                next: AFTER_PHOTO,
            });
        }
        if !matches!(self.prepared, Prepared::Search) {
            return self.progress.shown();
        }
        let work = if let Some((stacks, _)) = &self.stacks {
            Work {
                part: u32::MAX,
                done: stacks.progress(),
                length: STACKS_WORK,
                next: 0.0,
            }
        } else {
            let mut work = self.search.work();
            work.part += self.searches * 100;
            let photo = self.search.likely_photo();
            if self.chosen.is_none() {
                // the other ways the picture is likely read too
                let view = self.keystone.is_some() && self.is_first_view();
                let turn = self.turn == Turn::Right;
                work.next += photo * SEARCH_WORK * f32::from(view || turn);
            }
            // (the copies under a card are counted with it)
            let cards = self.search.found().iter().filter(|f| !f.under).count();
            if cards < UNSTACKED_CARDS && !self.search.is_lone() {
                work.next += photo * STACKS_WORK;
            }
            work
        };
        self.progress.at(work)
    }

    /// Whether all the copies counted are in what is seen of the cards: the count of the ones stacked
    /// under the cards of a search doesn't tell where they are.
    pub fn are_copies_seen(&self) -> bool {
        self.is_seen || self.cards.iter().all(|card| card.stacked == 1)
    }

    /// Which stage the reading is currently in.
    pub fn phase(&self) -> Phase {
        if self.is_counting_copies() {
            Phase::CountingCopies
        } else if let Some(phase) = self.search.recovery_phase() {
            phase
        } else if self.chosen.is_none() && self.turn != Turn::Upright {
            Phase::Sideways
        } else if self.chosen.is_none() && self.view > 0 {
            Phase::AdjustingAngle
        } else {
            Phase::Reading
        }
    }

    /// The picture is read turned sideways, because few cards were found upright.
    pub fn is_sideways(&self) -> bool {
        self.chosen.is_none() && self.turn != Turn::Upright
    }

    /// The picture is being reread with a taller perspective correction.
    pub fn is_adjusting_angle(&self) -> bool {
        self.chosen.is_none() && self.view > 0
    }

    /// The copies stacked under the cards found are being counted.
    pub fn is_counting_copies(&self) -> bool {
        self.stacks.is_some() || self.photo.as_ref().is_some_and(|photo| photo.is_counting())
    }

    /// What is wrong with the picture, if some of its cards were likely not recognized (when done).
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    /// The library doesn't have the hashes to recognize the cards in photos, and this picture was
    /// searched without them (when done): some of its cards can be missing. The networks don't use
    /// them.
    pub fn lacks_recognition(&self) -> bool {
        self.matcher.index.arts.is_empty() && !self.is_seen
    }

    /// The same for a picture that needs them: most of its cards are likely missing, and some of the
    /// ones found are wrong. The cards of a sharp screenshot can be told without them.
    pub fn needs_recognition(&self) -> bool {
        self.lacks_recognition() && !self.is_sharp
    }

    /// The cards in the picture, row by row (when done).
    pub fn cards(&self) -> &[FoundCard] {
        &self.cards
    }
}

/// Whether what was read next to the cards are labels: in a sharp photo, the texts of some cards
/// can look like them, and the cards partly under others have none.
fn are_labels(labels: &[Option<u32>], covered: usize, is_photo: bool) -> bool {
    let labelled = labels.iter().flatten().count().saturating_sub(covered) as f32;
    !is_photo || labelled >= LABELLED * labels.len() as f32
}

/// What can be seen of a card: the part that was recognized, up to its sides when nothing known is
/// over them (a reflection can also hide them).
fn what_is_seen(f: &Found, found: &[Found]) -> Rect {
    let Some(part) = f.covered else {
        return f.beside.unwrap_or(f.rect);
    };
    let r = &f.rect;
    let (dx, dy) = (
        part.x + part.w / 2.0 - r.x - r.w / 2.0,
        part.y + part.h / 2.0 - r.y - r.h / 2.0,
    );
    let (sin, cos) = r.a.to_radians().sin_cos();
    let (u, v) = (dx * cos + dy * sin, dy * cos - dx * sin);
    let mut sides = [
        u - part.w / 2.0,
        v - part.h / 2.0,
        u + part.w / 2.0,
        v + part.h / 2.0,
    ];
    let all = [-r.w / 2.0, -r.h / 2.0, r.w / 2.0, r.h / 2.0];
    for side in 0..4 {
        let mut hidden = all;
        hidden[(side + 2) % 4] = sides[side];
        if (hidden[2] - hidden[0]).min(hidden[3] - hidden[1]) <= 0.0 {
            continue;
        }
        let hidden = r.with_sides(hidden[0], hidden[1], hidden[2], hidden[3]);
        let is_over = |o: &Found| !std::ptr::eq(o, f) && o.rect.overlap(&hidden) > 0.2;
        if !found.iter().any(is_over) {
            sides[side] = all[side];
        }
    }
    r.with_sides(sides[0], sides[1], sides[2], sides[3])
}

/// The cards found by a search, with their number of copies, where they are in the picture
/// searched. The numbers of copies are read on the `details` of the picture, if there are some. The
/// copies fanned under a card with their number are not other cards: which ones are kept is also
/// given.
fn found_cards(
    m: &Matcher,
    search: &Search,
    searched: &Searched,
    details: Option<&RgbImage>,
) -> (Vec<FoundCard>, Vec<usize>) {
    let found = search.found();
    let rects: Vec<_> = found.iter().map(|f| f.rect).collect();
    // deck builders show their cards upright, and more than one: the labels next to cards
    // turned sideways, or next to a card alone, are something else (e.g. the cards of a photo,
    // the case of a card), except a clear one in a screenshot
    let is_upright = (searched.turn, searched.pre_turn) == (Turn::Upright, Turn::Upright);
    let mut amounts = vec![None; rects.len()];
    let mut kept: Vec<usize> = (0..found.len()).collect();
    if is_upright && !searched.as_taken && rects.len() > 1 {
        let ids: Vec<_> = found.iter().map(|f| f.entry).collect();
        let is_cheer = |f: &Found| {
            let entry = &m.index.entries[f.entry];
            !entry.is_main && entry.max_amount > 1
        };
        let cheers: Vec<_> = found.iter().map(is_cheer).collect();
        let (labels, in_badges) = match details {
            Some(details) => {
                let scale = details.width() as f32 / search.image().width() as f32;
                let rects: Vec<_> = rects.iter().map(|r| r.scaled(scale)).collect();
                labels::labels(details, &rects, &ids, &cheers)
            }
            None => labels::labels(search.image(), &rects, &ids, &cheers),
        };
        let covered = found.iter().filter(|f| f.covered.is_some()).count();
        let numbers: Vec<Option<u32>> = (labels.iter())
            .map(|label| match label {
                Label::Of(n) => *n,
                Label::Copy => None,
            })
            .collect();
        let cards: Vec<usize> = (kept.iter().copied())
            .filter(|&i| labels[i] != Label::Copy)
            .collect();
        let of_cards: Vec<_> = cards.iter().map(|&i| numbers[i]).collect();
        if in_badges || are_labels(&of_cards, covered, search.is_photo()) {
            amounts = numbers;
            kept = cards;
        }
    } else if let [card] = rects[..]
        && is_upright
        && !searched.as_taken
        && !search.is_photo()
    {
        amounts = vec![match details {
            Some(details) => {
                let scale = details.width() as f32 / search.image().width() as f32;
                labels::label_alone(details, &card.scaled(scale))
            }
            None => labels::label_alone(search.image(), &card),
        }];
    }
    // (copies of a card in a photo, or tiles of a deck builder, are given a single printing, but
    // the ones partly under others can't be compared as a whole)
    let counted: Vec<bool> = (amounts.iter().zip(found))
        .map(|(amount, f)| amount.is_some() || f.covered.is_some())
        .collect();
    let printings = m.printings(search.integral(), found, &counted);
    let cards = (kept.iter())
        .map(|&i| {
            let (f, amount) = (&found[i], amounts[i]);
            let entry = &m.index.entries[printings[i]];
            let r = f.rect;
            FoundCard {
                card_number: entry.card_number.clone(),
                illustration_idx: entry.illustration_idx,
                rect: r.into(),
                seen: f.stack.unwrap_or_else(|| what_is_seen(f, found)).into(),
                angle: r.a,
                amount,
                stacked: 1,
                uncertain: f.uncertain,
            }
        })
        .collect();
    (cards, kept)
}

/// Moves a card from where it is in the picture searched to where it is in the original one.
fn place_card(
    card: &mut FoundCard,
    searched: &Searched,
    straightened: &Option<(tilt::Turned, f32)>,
    size: (u32, u32),
) {
    // (they are turned the same way)
    let seen = (&mut card.seen, &mut { card.angle });
    place_in_picture(seen, searched, straightened, size);
    let rect = (&mut card.rect, &mut card.angle);
    place_in_picture(rect, searched, straightened, size);
}

/// Moves a rectangle from where it is in the picture searched to where it is in the original one
/// (inside its bounds).
fn place_in_picture(
    (rect, angle): (&mut [f32; 4], &mut f32),
    searched: &Searched,
    straightened: &Option<(tilt::Turned, f32)>,
    (w, h): (u32, u32),
) {
    let (searched_w, searched_h) = searched.size;
    *rect = unturn(*rect, searched.turn, searched_w as f32, searched_h as f32);
    *rect = rect.map(|v| v / searched.closer);
    if let Some(above) = &searched.above {
        *rect = above.rect_back(*rect);
    }
    *rect = unturn(
        *rect,
        searched.pre_turn,
        searched.pre_size.0 as f32,
        searched.pre_size.1 as f32,
    );
    if let Some((turned, degrees)) = straightened {
        *angle += degrees;
        *rect = turned.rect_back(*rect);
    }
    let [x, y, rw, rh] = *rect;
    let (x0, y0) = (x.max(0.0), y.max(0.0));
    let (x1, y1) = ((x + rw).min(w as f32), (y + rh).min(h as f32));
    *rect = [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)];
}

/// A card of a picture of this size, once it is turned.
fn turn_rect(r: &Rect, turn: Turn, (w, h): (u32, u32)) -> Rect {
    let (x, y) = r.at(0.0, 0.0);
    let (x, y, a) = match turn {
        Turn::Upright => (x, y, r.a),
        Turn::Right => (h as f32 - y, x, r.a + 90.0),
        Turn::Left => (y, w as f32 - x, r.a - 90.0),
    };
    Rect {
        x: x - r.w / 2.0,
        y: y - r.h / 2.0,
        a: (a + 540.0).rem_euclid(360.0) - 180.0,
        ..*r
    }
}

/// A rectangle of the turned picture, in the `w` x `h` picture: a pixel (x, y) is turned right
/// to (h - 1 - y, x), and left to (y, w - 1 - x).
fn unturn([x, y, rw, rh]: [f32; 4], turn: Turn, w: f32, h: f32) -> [f32; 4] {
    match turn {
        Turn::Upright => [x, y, rw, rh],
        Turn::Right => [y, h - x - rw, rh, rw],
        Turn::Left => [w - y - rh, x, rh, rw],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_texts_of_some_cards_of_a_photo_are_not_labels() {
        let labels = |read: usize| -> Vec<Option<u32>> {
            (0..19).map(|i| (i < read).then_some(7)).collect()
        };
        assert!(!are_labels(&labels(13), 0, true));
        // a deck list with a textured background, and its oshi without a label
        assert!(are_labels(&labels(18), 0, true));
        assert!(are_labels(&labels(6), 0, false));
        // cards fanned out in a row
        assert!(!are_labels(&labels(18), 11, true));
    }

    #[test]
    fn turned_rects_are_back_in_the_picture() {
        // a 40 x 30 picture with a 4 x 6 rectangle at (5, 2)
        let picture = RgbImage::from_fn(40, 30, |x, y| {
            let inside = (5..9).contains(&x) && (2..8).contains(&y);
            image::Rgb(if inside { [255; 3] } else { [0; 3] })
        });
        // the rectangle in a picture
        let find = |img: &RgbImage| {
            let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
            for (x, y, p) in img.enumerate_pixels() {
                if p.0[0] > 0 {
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
                }
            }
            [x0, y0, x1 - x0, y1 - y0].map(|v| v as f32)
        };
        for (turn, turned) in [
            (Turn::Right, imageops::rotate90(&picture)),
            (Turn::Left, imageops::rotate270(&picture)),
        ] {
            assert_eq!(
                unturn(find(&turned), turn, 40.0, 30.0),
                [5.0, 2.0, 4.0, 6.0]
            );
        }
    }

    #[test]
    fn cards_with_0_copies_are_not_in_the_deck() {
        let card = |amount| FoundCard {
            card_number: "hY01-001".into(),
            illustration_idx: 0,
            rect: [0.0; 4],
            seen: [0.0; 4],
            angle: 0.0,
            amount,
            stacked: 1,
            uncertain: false,
        };
        let amounts = [Some(20), Some(0), None, Some(0), Some(1)];
        let entry = |entry| StackEntry {
            entry,
            rect: Rect::default(),
            seen: Rect::default(),
            shingled: false,
            copies: 0,
        };
        let entries = (0..5).map(entry).collect();
        let (cards, entries) = in_deck(amounts.map(card).into(), entries);
        let amounts: Vec<_> = cards.iter().map(|c| c.amount).collect();
        assert_eq!(amounts, [Some(20), None, Some(1)]);
        // (each card with its own entry)
        let entries: Vec<_> = entries.iter().map(|e| e.entry).collect();
        assert_eq!(entries, [0, 2, 4]);
    }

    #[test]
    fn a_card_is_only_hidden_by_others() {
        let card = |x: f32, covered| Found {
            rect: Rect::upright(x, 20.0, 70.0, 100.0),
            dist: 0,
            entry: 0,
            second: 0,
            uncertain: false,
            shingled: false,
            covered,
            copies: 0,
            under: false,
            beside: None,
            stack: None,
        };
        // (its middle was recognized)
        let part = Rect::upright(125.0, 20.0, 20.0, 100.0);
        let found = [
            card(100.0, Some(part)),
            card(145.0, None),
            card(300.0, None),
        ];
        let seen = what_is_seen(&found[0], &found);
        assert!((seen.x - 100.0).abs() < 0.01 && (seen.w - 45.0).abs() < 0.01);
        let seen = what_is_seen(&found[0], &found[..1]);
        assert!((seen.x - 100.0).abs() < 0.01 && (seen.w - 70.0).abs() < 0.01);
        assert_eq!(what_is_seen(&found[2], &found).w, 70.0);
    }

    #[test]
    fn small_cards_are_searched_on_a_larger_picture() {
        use crate::matcher::tests::{blocks, matcher_of_arts};

        // 2 rows of 4 cards, 40 pixels wide once the picture is reduced
        let cards: Vec<RgbImage> = (1..9).map(|seed| blocks(126, 176, seed)).collect();
        let mut details = RgbImage::from_pixel(900, 660, image::Rgb([250; 3]));
        let place = |i: usize| (60 + (i % 4) * 210, 60 + (i / 4) * 300);
        for (i, card) in cards.iter().enumerate() {
            let (x, y) = place(i);
            imageops::replace(&mut details, card, x as i64, y as i64);
        }
        let picture = imageops::thumbnail(&details, 300, 220);
        let found = (0..5).map(|i| {
            let (x, y) = place(i);
            Found {
                rect: Rect::upright(x as f32 / 3.0, y as f32 / 3.0, 42.0, 58.7),
                dist: 0,
                entry: i,
                second: 0,
                uncertain: false,
                shingled: false,
                covered: None,
                copies: 0,
                under: false,
                beside: None,
                stack: None,
            }
        });
        let library = Library {
            matcher: Arc::new(matcher_of_arts(&cards)),
            nets: None,
        };
        let mut reading = Reading::with_library(picture, library).with_details(Some(details));
        // (the cards are large enough, or too few to tell)
        reading.search = Search::deck_list(reading.picture.clone(), vec![]);
        assert!(!reading.look_closer());
        reading.search = Search::deck_list(reading.picture.clone(), found.collect());
        assert!(reading.look_closer());
        let closer = reading.search.image().width() as f32 / 300.0;
        assert!((closer - CLOSER_CARD / 42.0).abs() < 0.01, "{closer}");
        // (only once)
        reading.search = Search::deck_list(reading.picture.clone(), vec![]);
        assert!(!reading.look_closer());

        // the cards found are placed back in the picture
        let size = reading.size;
        let searched = Searched {
            turn: Turn::Upright,
            size: (500, 367),
            above: None,
            pre_turn: Turn::Upright,
            pre_size: size,
            as_taken: false,
            closer,
        };
        let mut rect = [100.0, 50.0, 70.0, 98.0];
        place_in_picture((&mut rect, &mut 0.0), &searched, &None, size);
        let expected = [60.0, 30.0, 42.0, 58.8];
        assert!((rect.iter().zip(expected)).all(|(a, b)| (a - b).abs() < 0.1));
    }

    #[test]
    fn reading_with_shared_library_finishes() {
        let db = CardsDatabase::new();
        let library = Library::with_recognition(&db, &RecognitionTable::default());
        let picture = RgbImage::from_pixel(40, 30, image::Rgb([128; 3]));
        let mut reading = Reading::with_library(picture, library.clone());
        assert!(!reading.is_adjusting_angle());
        while !reading.step() {}
        assert!(reading.cards().is_empty());
        assert_eq!(reading.progress(), 1.0);
    }

    #[test]
    fn photos_need_the_hashes_to_recognize_cards() {
        use hocg_fan_sim_assets_model::recognition::{self, RecognitionHashes};
        use hocg_fan_sim_assets_model::{Card, CardIllustration};

        let img_hash = format!("v3|H32={}|CYM=102030", "A".repeat(91));
        let illustration = CardIllustration {
            card_number: "hBP01-001".into(),
            img_hash: img_hash.clone(),
            ..Default::default()
        };
        let card = Card {
            card_number: "hBP01-001".into(),
            illustrations: vec![illustration],
            ..Default::default()
        };
        let db = CardsDatabase::from_iter([("hBP01-001".into(), card)]);
        let art = matcher::tests::blocks(630, 880, 1);
        let hashes = RecognitionHashes::of_image(630, 880, art.as_raw());
        let file = recognition::to_bytes([("hBP01-001", &*img_hash, hashes)]);

        for (file, has_recognition) in [(&file[..], true), (&[], false)] {
            let recognition = RecognitionTable::parse(file).unwrap();
            let library = Library::with_recognition(&db, &recognition);
            assert_eq!(library.has_recognition(), has_recognition);
            // no card is found
            let picture = RgbImage::from_pixel(40, 30, image::Rgb([128; 3]));
            let mut reading = Reading::with_library(picture, library);
            while !reading.step() {}
            assert_eq!(reading.needs_recognition(), !has_recognition);
            // (the networks don't use them)
            reading.is_seen = true;
            assert!(!reading.needs_recognition());
        }
    }
}
