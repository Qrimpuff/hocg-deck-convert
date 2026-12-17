//! Finds the hololive OCG cards in a picture (a screenshot of a deck builder, or a photo of
//! cards), and the number of copies written next to them.
//!
//! The cards are recognized by their illustrations, compared with the image hashes of the card
//! database, and by their artworks in photos (see [`search`]), in the picture straightened when
//! it is a bit tilted (see [`tilt`]) or seen from above when it is a photo taken at an angle (see
//! [`keystone`]). The numbers of copies are read from the labels that deck builders draw next to
//! the cards (see [`labels`]).

mod art;
mod edges;
mod grid;
mod hash;
mod integral;
mod keystone;
mod labels;
mod matcher;
mod rect;
mod search;
mod tilt;

use hocg_fan_sim_assets_model::CardsDatabase;
pub use image::RgbImage;
use image::imageops;
use matcher::Matcher;
use search::Search;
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
    /// the number of copies written next to the card, if it can be read
    pub amount: Option<u32>,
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
    /// how much narrower its top is than its bottom, if it is a photo taken at an angle
    Keystone(Option<f32>),
    /// the picture is seen from above
    Above,
    /// the search is ready
    Search,
}

/// How the picture is turned to be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    Upright,
    /// a quarter turn clockwise
    Right,
    /// a quarter turn counterclockwise
    Left,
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
    /// angle, and the picture before it is seen from above
    keystone: Option<(f32, RgbImage)>,
    /// the view of the picture from above (the next one is a bit taller), if it was taken at an
    /// angle
    view: usize,
    above: Option<keystone::Keystone>,
    turn: Turn,
    search: Search,
    /// the cards of the best search done (mapped back through its view from above, if any)
    best: Option<Vec<FoundCard>>,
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
            picture,
            prepared: Prepared::Nothing,
            straightened: None,
            keystone: None,
            view: 0,
            above: None,
            turn: Turn::Upright,
            search: Search::new(RgbImage::new(0, 0)),
            best: None,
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
                Prepared::Keystone(top) => {
                    if let Some(top) = top {
                        let straight = std::mem::take(&mut self.picture);
                        let (w, h) = straight.dimensions();
                        let above = keystone::Keystone::new(top, w, h, keystone::TALLER[0]);
                        self.picture = above.warp(&straight);
                        self.above = Some(above);
                        self.keystone = Some((top, straight));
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
        if self.done || !self.search.step(&self.matcher) {
            return self.done;
        }
        // keep the cards of the search that found the most, and drop the search buffers right away
        let search = std::mem::replace(&mut self.search, Search::new(RgbImage::new(0, 0)));
        let count = search.found().len();
        let best_count = self.best.as_ref().map_or(0, Vec::len);
        if (self.turn == Turn::Upright || count >= SIDEWAYS_CARDS) && count > best_count
            || self.best.is_none()
        {
            let size = if self.turn == Turn::Upright {
                search.image().dimensions()
            } else {
                self.picture.dimensions()
            };
            let mut cards = found_cards(&self.matcher, &search, self.turn, size);
            // where the cards are in the photo taken at an angle
            if let Some(above) = &self.above {
                for card in &mut cards {
                    card.rect = above.rect_back(card.rect);
                }
            }
            self.best = Some(cards);
        }
        drop(search);
        let few = self.best.as_ref().map_or(0, Vec::len) < FEW_CARDS;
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
            self.cards = self.best.take().unwrap_or_default();
            // where the cards are in the original picture (inside its bounds)
            let (orig_w, orig_h) = self.size;
            if let Some((turned, degrees)) = &self.straightened {
                for card in &mut self.cards {
                    card.angle += degrees;
                    card.rect = turned.rect_back(card.rect);
                }
            }
            for card in &mut self.cards {
                let [x, y, rw, rh] = card.rect;
                let (x0, y0) = (x.max(0.0), y.max(0.0));
                let (x1, y1) = ((x + rw).min(orig_w as f32), (y + rh).min(orig_h as f32));
                card.rect = [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)];
            }
            self.picture = RgbImage::new(0, 0);
            self.keystone = None;
            self.done = true;
        }
        self.done
    }

    /// From 0 to 1, for the current turn of the picture.
    pub fn progress(&self) -> f32 {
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

    /// The cards in the picture, row by row (when done).
    pub fn cards(&self) -> &[FoundCard] {
        &self.cards
    }
}

/// The cards found by a search, with their number of copies, where they are in the picture.
fn found_cards(m: &Matcher, search: &Search, turn: Turn, (w, h): (u32, u32)) -> Vec<FoundCard> {
    let found = search.found();
    let rects: Vec<_> = found.iter().map(|f| f.rect).collect();
    // deck builders show their cards upright, and more than one: the labels next to cards
    // turned sideways, or next to a card alone, are something else (e.g. the cards of a photo,
    // the case of a card)
    let amounts = match turn {
        Turn::Upright if rects.len() > 1 => labels::amounts(search.image(), &rects),
        _ => vec![None; rects.len()],
    };
    let counted: Vec<bool> = amounts.iter().map(Option::is_some).collect();
    // (copies of a card in a photo, or tiles of a deck builder, are given a single printing)
    let printings = m.printings(search.integral(), found, &counted);
    let (w, h) = (w as f32, h as f32);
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
                rect: unturn([r.x, r.y, r.w, r.h], turn, w, h),
                angle: r.a,
                amount,
                uncertain: f.uncertain,
            }
        })
        .collect()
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
