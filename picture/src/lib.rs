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
mod covered;
mod edges;
mod grid;
mod hash;
mod integral;
mod keystone;
mod labels;
mod matcher;
mod partial;
mod rect;
mod search;
mod shingles;
mod stacks;
mod tilt;

use hocg_fan_sim_assets_model::CardsDatabase;
pub use image::RgbImage;
use image::imageops;
use matcher::Matcher;
use rect::Rect;
use search::Search;
use stacks::{Card, Stacks};
use std::sync::Arc;

/// With fewer cards, the picture may be sideways (e.g. a photo taken in portrait of cards in
/// landscape): it is also read turned a quarter turn each way.
const FEW_CARDS: usize = 5;
/// Turned sideways, a picture must have at least this many cards (a picture has more ways to
/// look like a card).
const SIDEWAYS_CARDS: usize = 3;

/// A card found in a picture.
#[derive(Debug, Clone, PartialEq)]
pub struct FoundCard {
    pub card_number: String,
    pub illustration_idx: usize,
    /// where the card is, in pixels: left, top, width, height (before it is turned)
    pub rect: [f32; 4],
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

/// Precomputed card-database hashes and lookup tables, reusable across pictures.
#[derive(Clone)]
pub struct Library {
    matcher: Arc<Matcher>,
}

impl Library {
    pub fn new(db: &CardsDatabase) -> Self {
        Self {
            matcher: Arc::new(Matcher::new(hash::HashIndex::new(db))),
        }
    }
}

/// What is done before the search of the cards.
enum Prepared {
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

/// The cards of the best search done.
struct Best {
    /// (where they are in the picture searched)
    cards: Vec<FoundCard>,
    /// how many aren't partly under others
    whole: usize,
    searched: Searched,
    stack_input: Option<StackInput>,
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
}

/// The reading of a picture, a step at a time: each step is short (a few milliseconds), so a
/// page can stay responsive between steps.
///
/// ```ignore
/// let mut reading = Reading::new(picture, &db);
/// while !reading.step() {}
/// let cards = reading.cards();
/// ```
pub struct Reading {
    matcher: Arc<Matcher>,
    /// the size of the picture
    size: (u32, u32),
    /// the picture, straightened when it is tilted
    picture: RgbImage,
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
    turn: Turn,
    search: Search,
    best: Option<Best>,
    /// the count of the copies of the cards of the best search, the last thing done
    stacks: Option<(Stacks, Searched)>,
    cards: Vec<FoundCard>,
    done: bool,
}

impl Reading {
    pub fn new(picture: RgbImage, db: &CardsDatabase) -> Self {
        Self::with_library(picture, Library::new(db))
    }

    pub fn with_library(picture: RgbImage, library: Library) -> Self {
        Self {
            matcher: library.matcher,
            size: picture.dimensions(),
            pre_turn: Turn::Upright,
            pre_size: picture.dimensions(),
            picture,
            prepared: Prepared::Nothing,
            straightened: None,
            keystone: None,
            view: 0,
            above: None,
            turn: Turn::Upright,
            search: Search::new(RgbImage::new(0, 0)),
            best: None,
            stacks: None,
            cards: vec![],
            done: false,
        }
    }

    /// Does a step of the reading. Returns `true` when it is done.
    pub fn step(&mut self) -> bool {
        if !matches!(self.prepared, Prepared::Search) {
            match std::mem::replace(&mut self.prepared, Prepared::Search) {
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
                    self.search = Search::new(self.picture.clone());
                    self.prepared = Prepared::Search;
                }
                Prepared::Search => unreachable!(),
            }
            return false;
        }
        if let Some((stacks, _)) = &mut self.stacks {
            if stacks.step() {
                self.add_copies();
                self.done = true;
            }
            return self.done;
        }
        if self.done || !self.search.step(&self.matcher) {
            return self.done;
        }
        // keep the cards of the search that found the most confident cards, and drop the search
        // buffers right away
        let search = std::mem::replace(&mut self.search, Search::new(RgbImage::new(0, 0)));
        let count = search.found().len();
        let sure = search.found().iter().filter(|f| !f.uncertain).count();
        // (the other copies are easier to see next to a whole card)
        let whole = (search.found().iter())
            .filter(|f| f.covered.is_none())
            .count();
        let score = (sure, count, whole);
        let best_score = self.best_score();
        if (self.turn == Turn::Upright || count >= SIDEWAYS_CARDS) && score > best_score
            || self.best.is_none()
        {
            let size = if self.turn == Turn::Upright {
                search.image().dimensions()
            } else {
                self.picture.dimensions()
            };
            let (cards, entries) = in_deck(
                found_cards(&self.matcher, &search, self.turn, self.pre_turn),
                (search.found().iter())
                    .map(|f| StackEntry {
                        entry: f.entry,
                        rect: f.rect,
                        seen: f.covered.unwrap_or(f.rect),
                        shingled: f.shingled,
                    })
                    .collect(),
            );
            let searched = Searched {
                turn: self.turn,
                size,
                above: self.above.clone(),
                pre_turn: self.pre_turn,
                pre_size: self.pre_size,
            };
            let stack_input = may_have_stacks(&cards).then(|| (search.into_image(), entries));
            self.best = Some(Best {
                cards,
                whole,
                searched,
                stack_input,
            });
        } else {
            drop(search);
        }
        let few = self.found_count() < FEW_CARDS && !self.has_closeup_card();
        let next = match self.turn {
            Turn::Upright if few => Some(Turn::Right),
            Turn::Right if few => Some(Turn::Left),
            _ => None,
        };
        if let Some(turn) = next.filter(|_| self.view == 0) {
            let picture = match turn {
                Turn::Right => imageops::rotate90(&self.picture),
                _ => imageops::rotate270(&self.picture),
            };
            self.turn = turn;
            self.search = Search::new(picture);
        } else if let Some(&taller) = keystone::TALLER.get(self.view + 1)
            && self.keystone.is_some()
        {
            // the next view from above, taller (drop view 0's picture first to cap peak memory)
            self.picture = RgbImage::new(0, 0);
            let last_view = keystone::TALLER.get(self.view + 2).is_none();
            let (top, straight) = if last_view {
                self.keystone.take().expect("checked is_some")
            } else {
                let (top, straight) = self.keystone.as_ref().expect("checked is_some");
                (*top, straight.clone())
            };
            let (w, h) = straight.dimensions();
            let above = keystone::Keystone::new(top, w, h, taller);
            let warped = above.warp(&straight);
            drop(straight);
            self.above = Some(above);
            self.view += 1;
            self.turn = Turn::Upright;
            self.search = Search::new(warped);
        } else {
            let best = self.best.take().expect("a search is done");
            self.cards = best.cards;
            for card in &mut self.cards {
                place_in_picture(card, &best.searched, &self.straightened, self.size);
            }
            self.stacks = best.stack_input.map(|(picture, entries)| {
                let artworks = self.matcher.artworks();
                let index = &self.matcher.index;
                let shingled_rects: Vec<Rect> = entries
                    .iter()
                    .filter(|e| e.shingled)
                    .map(|e| e.rect)
                    .collect();
                let cards = entries
                    .into_iter()
                    .map(|found| {
                        let entry = &index.entries[found.entry];
                        let on_shingled = |r: &Rect| r.overlap(&found.rect) > 0.15;
                        let in_shingled = found.shingled || shingled_rects.iter().any(on_shingled);
                        Card {
                            number: artworks.card(&entry.card_number),
                            rect: found.rect,
                            seen: found.seen,
                            max: if in_shingled { 1 } else { entry.max_amount },
                            is_main: entry.is_main,
                        }
                    })
                    .collect();
                (Stacks::new(picture, cards, artworks), best.searched)
            });
            self.picture = RgbImage::new(0, 0);
            self.keystone = None;
            self.done = self.stacks.is_none();
        }
        self.done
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
                angle: hidden.card.rect.a,
                amount: None,
                stacked: copies,
                uncertain: false,
            };
            place_in_picture(&mut card, &searched, &self.straightened, self.size);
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

    fn found_count(&self) -> usize {
        self.best.as_ref().map_or(0, |best| best.cards.len())
    }

    /// How many cards of the best search are certain, how many it has, and how many of them are whole.
    fn best_score(&self) -> (usize, usize, usize) {
        self.best.as_ref().map_or((0, 0, 0), |best| {
            let sure = best.cards.iter().filter(|c| !c.uncertain).count();
            (sure, best.cards.len(), best.whole)
        })
    }

    fn has_closeup_card(&self) -> bool {
        self.best.as_ref().is_some_and(|best| {
            let w = best.searched.size.0.max(1) as f32;
            best.cards
                .iter()
                .any(|c| !c.uncertain && c.rect[2] >= w * 0.35)
        })
    }

    /// From 0 to 1, for the current turn of the picture.
    pub fn progress(&self) -> f32 {
        if let Some((stacks, _)) = &self.stacks {
            return stacks.progress();
        }
        match (self.done, &self.prepared) {
            (true, _) => 1.0,
            (_, Prepared::Search) => self.search.progress(),
            _ => 0.0,
        }
    }

    /// The picture is read turned sideways, because few cards were found upright.
    pub fn is_sideways(&self) -> bool {
        self.turn != Turn::Upright
    }

    /// The picture is being reread with a taller perspective correction.
    pub fn is_adjusting_angle(&self) -> bool {
        self.view > 0
    }

    /// The copies stacked under the cards found are being counted.
    pub fn is_counting_copies(&self) -> bool {
        self.stacks.is_some()
    }

    /// The cards in the picture, row by row (when done).
    pub fn cards(&self) -> &[FoundCard] {
        &self.cards
    }
}

/// The cards found by a search, with their number of copies, where they are in the picture
/// searched.
fn found_cards(m: &Matcher, search: &Search, turn: Turn, pre_turn: Turn) -> Vec<FoundCard> {
    let found = search.found();
    let rects: Vec<_> = found.iter().map(|f| f.rect).collect();
    // deck builders show their cards upright, and more than one: the labels next to cards
    // turned sideways, or next to a card alone, are something else (e.g. the cards of a photo,
    // the case of a card)
    let amounts = match (turn, pre_turn) {
        (Turn::Upright, Turn::Upright) if rects.len() > 1 => {
            let ids: Vec<_> = found.iter().map(|f| f.entry).collect();
            labels::amounts(search.image(), &rects, &ids)
        }
        _ => vec![None; rects.len()],
    };
    // (copies of a card in a photo, or tiles of a deck builder, are given a single printing, but
    // the ones partly under others can't be compared as a whole)
    let counted: Vec<bool> = (amounts.iter().zip(found))
        .map(|(amount, f)| amount.is_some() || f.covered.is_some())
        .collect();
    let printings = m.printings(search.integral(), found, &counted);
    found
        .iter()
        .zip(amounts)
        .zip(printings)
        .map(|((f, amount), printing)| {
            let entry = &m.index.entries[printing];
            let r = f.rect;
            FoundCard {
                card_number: entry.card_number.clone(),
                illustration_idx: entry.illustration_idx,
                rect: r.into(),
                angle: r.a,
                amount,
                stacked: 1,
                uncertain: f.uncertain,
            }
        })
        .collect()
}

/// Moves a card from where it is in the picture searched to where it is in the original one
/// (inside its bounds).
fn place_in_picture(
    card: &mut FoundCard,
    searched: &Searched,
    straightened: &Option<(tilt::Turned, f32)>,
    (w, h): (u32, u32),
) {
    let (searched_w, searched_h) = searched.size;
    card.rect = unturn(
        card.rect,
        searched.turn,
        searched_w as f32,
        searched_h as f32,
    );
    if let Some(above) = &searched.above {
        card.rect = above.rect_back(card.rect);
    }
    card.rect = unturn(
        card.rect,
        searched.pre_turn,
        searched.pre_size.0 as f32,
        searched.pre_size.1 as f32,
    );
    if let Some((turned, degrees)) = straightened {
        card.angle += degrees;
        card.rect = turned.rect_back(card.rect);
    }
    let [x, y, rw, rh] = card.rect;
    let (x0, y0) = (x.max(0.0), y.max(0.0));
    let (x1, y1) = ((x + rw).min(w as f32), (y + rh).min(h as f32));
    card.rect = [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)];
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

/// The cards in a picture, row by row, all at once. Reading a picture takes about a second for
/// a screenshot of 1000 x 1000 pixels: larger pictures should be reduced first.
pub fn read(picture: &RgbImage, db: &CardsDatabase) -> Vec<FoundCard> {
    let mut reading = Reading::new(picture.clone(), db);
    while !reading.step() {}
    reading.cards().to_vec()
}

/// A record of `art.bin`: the hash of the artwork of an image of the card database, by its
/// `img_hash` (see `examples/art_table.rs`).
#[doc(hidden)]
pub fn art_record(img: &RgbImage, img_hash: &str) -> Vec<u8> {
    let art = hocg_fan_sim_assets_model::ArtHash::of_image(
        img.width() as usize,
        img.height() as usize,
        img.as_raw(),
    );
    art::record(img_hash, art).to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn reading_with_shared_library_finishes() {
        let db = CardsDatabase::new();
        let library = Library::new(&db);
        let picture = RgbImage::from_pixel(40, 30, image::Rgb([128; 3]));
        let mut reading = Reading::with_library(picture, library.clone());
        assert!(!reading.is_adjusting_angle());
        while !reading.step() {}
        assert!(reading.cards().is_empty());
        assert_eq!(reading.progress(), 1.0);
    }
}
