//! Tells if a rectangle of a picture is a card, and which one: by the hash of the whole card
//! (see [`crate::hash`]), or by the hash of its artwork (see [`crate::art`]), which changes less
//! than the whole card in photos (glossy, worn, foiled...).

use crate::art::{self, Screen};
use crate::field::Fields;
use crate::hash::{self, CardHasher, HashIndex, WORK_H, WORK_W};
use crate::integral::Integral;
use crate::partial::Artworks;
use crate::rect::{CARD_RATIO, Rect};
use crate::whole::Illustration;
use hocg_fan_sim_assets_model::{ArtHash, ImgHash};
use std::sync::{Arc, OnceLock};

/// The farthest distance of a card from its illustration.
pub const ACCEPT: u32 = 150;
/// How much closer the card must be than any other artwork.
const MIN_MARGIN: u32 = 30;
/// The places of a grid are likely cards: a farther match is accepted if it stands out.
const GRID_ACCEPT: u32 = 180;
const GRID_MARGIN: u32 = 10;
/// Hashes closer than this are the same artwork (e.g. reprints, rarities without a foil).
pub(crate) const SAME_ART: u32 = 100;
/// Maximum whole-card distance between two printings to treat them as the same card layout
/// (e.g. `C`/`U` vs `S` foil or same-art `P`). Full-art parallels (`SR`/`UR`/`OUR`/`SEC`/`HR`)
/// differ from standard-frame printings by > 80 even when they share the inner artwork.
pub(crate) const SAME_LAYOUT: u32 = 80;
/// Maximum whole-card distance penalty tolerated to prefer a more common printing of the same
/// layout (scaled down at low distances so crisp digital screenshots keep distinct promos).
pub(crate) const COMMON_MARGIN: u32 = 20;
/// The copies of a card are given the printing that is closest to all of them, unless one is
/// closer to another printing by this much (whole-card distance).
const PRINTING_MARGIN: u32 = 25;
/// Rectangles are refined when their distance to an illustration is at most this much more
/// than accepted (a rectangle a bit off a card is farther).
const NEAR: u32 = 50;
/// A rectangle is also a card when its artwork edge orientations are close to one (distance
/// 0..960, where 480 is orthogonal). It is refined when it is this close, from the closest
/// artworks,
pub const ART_NEAR: u32 = 275;
/// of this many card numbers (a card number at a time: multi-rarity cards and color-swapped
/// cheers don't crowd out the true card).
const ART_CANDIDATES: usize = 20;
/// Minimum textured artwork cells (out of 48) and mean gradient magnitude to accept a window by
/// artwork alone (rejects blank/flat UI text and border regions).
pub(crate) const ART_MIN_ACTIVE: usize = 32;
pub(crate) const ART_MIN_MAG: f32 = 6.0;
/// A rectangle is a card at this artwork distance at most (cos >= 0.60),
pub const ART_ACCEPT: u32 = 196;
/// this much closer than any other card's artwork (borderline matches with margin below
/// `ART_STRONG_MARGIN` also need reasonable whole-card support).
const ART_MARGIN: u32 = 85;
const ART_STRONG_MARGIN: u32 = 115;
const ART_BORDERLINE_CARD: u32 = 235;
/// An artwork this close is the card even when the whole card is far (e.g. a foiled rarity), not
/// too far, but is uncertain.
const ART_GOOD: u32 = 170;
const ART_GOOD_MAX_CARD: u32 = 260;
/// Stricter artwork distance and whole-card distance caps in clean deck-builder screenshots
/// (`in_columns`). An artwork apart from the others (`ART_STRONG_MARGIN`) is the one of the card,
/// whatever else is on it: e.g. a saturated badge changes most of the whole-card hash.
const GRID_ART_ACCEPT: u32 = 140;
const GRID_ART_MAX_CARD: u32 = 220;
/// A card found by its artwork at a place of a grid is at this place (intersection over union).
const GRID_IOU: f32 = 0.75;
/// How far from its place it is looked for at first, twice each way (in card widths).
const GRID_MOVE: f32 = 0.03;
/// Artworks closer than this are the same shape (reprints, rarities, color-swapped cheers),
pub(crate) const ART_SAME: u32 = 120;
/// and are told apart by the whole-card hash when their artwork is about as close.
const ART_CLOSE: u32 = 36;
/// Artworks closer than this across different card numbers differ only in color (e.g. the 6 basic
/// Cheer cards) and are told apart using self-white-balanced, glare-tolerant CMY color distance.
const ART_SAME_COLOR: u32 = 80;
/// Minimum white-balanced CMY distance margin between two color-swapped card numbers before
/// flagging the match as uncertain.
const COLOR_AMBIGUOUS_MARGIN: f32 = 8.0;
/// A color that is not clearly the closest is still sure when its whole-card hash is closer than the
/// other one's by this much.
const COLOR_HASH_MARGIN: u32 = 28;

/// Distance tolerance for preferring a more common printing at a given match distance: tiny on
/// crisp digital screenshots (`dist` near 0) and up to [`COMMON_MARGIN`] on noisy photos/frames.
#[inline]
pub(crate) fn common_margin(dist: u32) -> u32 {
    (dist / 4).min(COMMON_MARGIN)
}

/// A card found in a picture.
#[derive(Debug, Clone)]
pub struct Found {
    pub rect: Rect,
    /// distance to the illustration
    pub dist: u32,
    /// the illustration, in the hash index
    pub entry: usize,
    /// distance to the closest other artwork
    pub second: u32,
    /// borderline match: close to the acceptance threshold or narrow margin to another card
    pub uncertain: bool,
    /// in a row of cards that overlap: its copies are all the ones recognized under it
    pub(crate) shingled: bool,
    /// where it can be seen, when it is partly under others (only this part was compared)
    pub(crate) covered: Option<Rect>,
    /// how many copies were recognized under it, in the same stack
    pub(crate) copies: u32,
    /// it is one of them: it is only kept until all the cards are found
    pub(crate) under: bool,
    /// what can be seen of it next to the card over it, in a row
    pub(crate) beside: Option<Rect>,
    /// what can be seen of it and of its copies, when they were counted with it
    pub(crate) stack: Option<Rect>,
}

/// A card this close to its illustration can be seen whole: nothing is over it.
const WHOLE: u32 = 90;
/// How much of what can be seen of another card can be on it.
const ON_WHOLE: f32 = 0.4;

impl Found {
    /// Whether nothing is over it.
    pub(crate) fn is_whole(&self) -> bool {
        self.dist <= WHOLE && !self.uncertain && self.covered.is_none()
    }

    /// Whether what would be seen of another card is on this one, that nothing is over.
    pub(crate) fn hides(&self, seen: &Rect) -> bool {
        self.is_whole() && seen.covered_by(&self.rect) > ON_WHOLE
    }
}

/// Finds the cards of a picture.
pub struct Matcher {
    pub index: HashIndex,
    screen: Screen,
    /// only the artworks of the oshis
    oshi_screen: Screen,
    hasher: CardHasher,
    artworks: OnceLock<Arc<Artworks>>,
    wholes: OnceLock<Arc<Vec<Illustration>>>,
}

impl Matcher {
    pub fn new(index: HashIndex) -> Self {
        let is_oshi = |&&(_, i): &&(ArtHash, usize)| index.entries[i].is_oshi();
        let oshis: Vec<ArtHash> = (index.arts.iter().filter(is_oshi))
            .map(|(art, _)| *art)
            .collect();
        Self {
            screen: Screen::new(&index.unique_arts),
            oshi_screen: Screen::new(&oshis),
            index,
            hasher: CardHasher::new(),
            artworks: OnceLock::new(),
            wholes: OnceLock::new(),
        }
    }

    /// Precomputed partial-artwork table, built lazily on the first photo with stacked copies
    /// and shared across subsequent pictures.
    pub(crate) fn artworks(&self) -> Arc<Artworks> {
        Arc::clone(
            self.artworks
                .get_or_init(|| Arc::new(Artworks::new(&self.index))),
        )
    }

    /// The fingerprints of the whole cards of the illustrations, built lazily like
    /// [`Self::artworks`].
    pub(crate) fn wholes(&self) -> Arc<Vec<Illustration>> {
        Arc::clone(self.wholes.get_or_init(|| {
            let entries = &self.index.entries;
            let mut all: Vec<Illustration> = vec![];
            // (the entries are sorted by card number)
            let mut card = 0;
            for (entry, e) in entries.iter().enumerate() {
                if entry > 0 && e.card_number != entries[entry - 1].card_number {
                    card += 1;
                }
                let is_cheer = !e.is_main && e.max_amount > 1;
                all.extend(e.whole.map(|bits| Illustration {
                    bits,
                    entry,
                    card,
                    is_cheer,
                }));
            }
            Arc::new(all)
        }))
    }

    pub fn hash(&self, img: &Integral, r: &Rect) -> ImgHash {
        let mut raw = [0u8; (WORK_W * WORK_H * 3) as usize];
        img.crop_into(r, &mut raw);
        self.hasher.hash_raw(&raw)
    }

    /// The hash of the artwork of a rectangle, if it has enough details to be one (not a flat
    /// area, or text).
    pub fn art_hash(&self, img: &Integral, r: &Rect) -> Option<ArtHash> {
        art::hash_if_active(img, r, ART_MIN_ACTIVE, ART_MIN_MAG)
    }

    /// The same for one of many windows of a size, moved a bit: with where it is.
    pub fn art_hash_of_window(
        &self,
        fields: &mut Fields,
        img: &Integral,
        window: &Rect,
    ) -> Option<(ArtHash, Rect)> {
        art::hash_window(fields, img, window, ART_MIN_ACTIVE, ART_MIN_MAG)
    }

    /// The artworks by distance to one: (distance, entry).
    fn art_distances(&self, art: &ArtHash) -> impl Iterator<Item = (u32, usize)> {
        self.index.arts.iter().map(|(a, i)| (art.dist(a), *i))
    }

    /// The distance to the closest artwork.
    pub fn closest_art(&self, art: &ArtHash) -> Option<u32> {
        self.screen.closest(art)
    }

    /// The distance to the closest artwork of an oshi.
    pub(crate) fn closest_oshi_art(&self, art: &ArtHash) -> Option<u32> {
        self.oshi_screen.closest(art)
    }

    /// The closest of some illustrations: (distance, entry).
    fn closest_of(&self, img: &Integral, r: &Rect, candidates: &[usize]) -> (u32, usize) {
        let hash = self.hash(img, r);
        candidates
            .iter()
            .map(|&i| (hash::dist(&hash, &self.index.entries[i].hash), i))
            .min()
            .unwrap_or((u32::MAX, 0))
    }

    /// The closest of some artworks: (distance, entry).
    fn closest_art_of(&self, img: &Integral, r: &Rect, candidates: &[usize]) -> (u32, usize) {
        let (art, _) = art::hash(img, r);
        candidates
            .iter()
            .filter_map(|&i| Some((art.dist(self.index.entries[i].art.as_ref()?), i)))
            .min()
            .unwrap_or((u32::MAX, 0))
    }

    /// Disambiguates an entry whose artwork shape is shared by color-variant cards (e.g. basic
    /// Cheers) using self-white-balanced CMY distance, returning `(entry, color_ambiguous)`.
    pub(crate) fn disambiguate_entry(
        &self,
        img: &Integral,
        rect: &Rect,
        entry: usize,
    ) -> (usize, bool) {
        let Some(own_art) = self.index.entries[entry].art else {
            return (entry, false);
        };
        let own_card = self.index.entries[entry].card_number.as_str();
        let has_other = self.index.arts.iter().any(|&(a, i)| {
            self.index.entries[i].card_number != own_card
                && self.index.entries[i].color.is_some()
                && a.dist(&own_art) <= ART_SAME_COLOR
        });
        if !has_other {
            return (entry, false);
        }
        let mut raw = [0u8; (WORK_W * WORK_H * 3) as usize];
        img.crop_into(rect, &mut raw);
        let card_hash = self.hasher.hash_raw(&raw);
        self.disambiguate_color_variants(&raw, entry, &card_hash)
            .unwrap_or((entry, false))
    }

    /// When multiple distinct card numbers share the exact same artwork shape (e.g. the 6 basic
    /// Cheers, which only differ by color), raw un-white-balanced `CYM` shifts under warm/cool
    /// lighting and sleeve glare. Re-ranks the same-shape candidates using self-white-balanced,
    /// glare-tolerant CMY distance, returning `(chosen_entry, color_ambiguous)`.
    fn disambiguate_color_variants(
        &self,
        raw: &[u8],
        entry: usize,
        card_hash: &ImgHash,
    ) -> Option<(usize, bool)> {
        let own_art = self.index.entries[entry].art?;
        let own_card = self.index.entries[entry].card_number.as_str();
        let has_other_card = self.index.arts.iter().any(|&(a, i)| {
            self.index.entries[i].card_number != own_card
                && self.index.entries[i].color.is_some()
                && a.dist(&own_art) <= ART_SAME_COLOR
        });
        if !has_other_card {
            return None;
        }
        // the closest color, and the next one of another card
        let closest = |obs: [f32; 3]| {
            let mut best = (f32::INFINITY, own_card);
            let mut second = f32::INFINITY;
            for &(a, i) in &self.index.arts {
                let e = &self.index.entries[i];
                let Some(color) = e.color.filter(|_| a.dist(&own_art) <= ART_SAME_COLOR) else {
                    continue;
                };
                let d = hash::color_dist(obs, color);
                if d < best.0 {
                    if best.1 != e.card_number {
                        second = best.0;
                    }
                    best = (d, e.card_number.as_str());
                } else if best.1 != e.card_number {
                    second = second.min(d);
                }
            }
            (best.0, second, best.1)
        };
        let (best_color, second_color, mut best_cn) = closest(hash::white_balanced_cmy(raw));
        if !best_color.is_finite() {
            return None;
        }
        let mut ambiguous = second_color < best_color + COLOR_AMBIGUOUS_MARGIN;
        if ambiguous {
            // (a label over a corner has its own color: the middle can tell)
            let (color, second, cn) = closest(hash::white_balanced_cmy(&hash::middle(raw)));
            if second >= color + 2.0 * COLOR_AMBIGUOUS_MARGIN {
                (best_cn, ambiguous) = (cn, false);
            }
        }
        let mut second_hash = u32::MAX;
        let mut winning = Vec::new();
        for &(a, i) in &self.index.arts {
            let e = &self.index.entries[i];
            if a.dist(&own_art) <= ART_SAME_COLOR && e.color.is_some() {
                let d = hash::dist(card_hash, &e.hash);
                if e.card_number == best_cn {
                    winning.push((d, i));
                } else {
                    second_hash = second_hash.min(d);
                }
            }
        }
        let (min_d, min_i) = winning.iter().copied().min().unwrap_or((u32::MAX, entry));
        let chosen = self.prefer_common(min_d, min_i, winning);
        ambiguous &= second_hash < min_d.saturating_add(COLOR_HASH_MARGIN);
        Some((chosen, ambiguous))
    }

    /// Picks the most common rarity among `candidates` whose `(distance, entry)` is within
    /// [`common_margin`] of `best_dist` and shares the same card layout as `best_entry`
    /// (`<= SAME_LAYOUT`, so full-art parallels are never downgraded to standard-frame printings).
    pub(crate) fn prefer_common(
        &self,
        best_dist: u32,
        best_entry: usize,
        candidates: impl IntoIterator<Item = (u32, usize)>,
    ) -> usize {
        let best_hash = self.index.entries[best_entry].hash;
        let limit = best_dist.saturating_add(common_margin(best_dist));
        candidates
            .into_iter()
            .filter(|&(d, i)| {
                d <= limit && hash::dist(&self.index.entries[i].hash, &best_hash) <= SAME_LAYOUT
            })
            .min_by(|&(da, a), &(db, b)| {
                let (ea, eb) = (&self.index.entries[a], &self.index.entries[b]);
                (&ea.rarity, da, ea.illustration_idx).cmp(&(&eb.rarity, db, eb.illustration_idx))
            })
            .map_or(best_entry, |(_, i)| i)
    }

    /// Moves the sides of a rectangle (and turns it when `turns` is true) while it gets closer to
    /// an illustration, by a distance to the illustrations: (distance, entry). Skips the fine
    /// pass when the coarse pass finishes above `fine_limit`.
    fn refine(
        &self,
        r: Rect,
        turns: bool,
        fine_limit: u32,
        dist: impl Fn(&Rect) -> (u32, usize),
    ) -> (Rect, u32, usize) {
        let mut best = r;
        let (mut best_d, mut best_i) = dist(&r);
        for (pass, step) in [0.02, 0.01].into_iter().enumerate() {
            if pass > 0 && best_d > fine_limit {
                break;
            }
            loop {
                let mut improved = false;
                let s = best.w * step;
                // (a turn of a degree at most)
                let t = step * 50.0;
                let moves = [
                    // translations
                    (s, 0.0, 0.0, 0.0, 0.0),
                    (-s, 0.0, 0.0, 0.0, 0.0),
                    (0.0, s, 0.0, 0.0, 0.0),
                    (0.0, -s, 0.0, 0.0, 0.0),
                    // one side
                    (s, 0.0, -s, 0.0, 0.0),
                    (-s, 0.0, s, 0.0, 0.0),
                    (0.0, 0.0, s, 0.0, 0.0),
                    (0.0, 0.0, -s, 0.0, 0.0),
                    (0.0, s, 0.0, -s, 0.0),
                    (0.0, -s, 0.0, s, 0.0),
                    (0.0, 0.0, 0.0, s, 0.0),
                    (0.0, 0.0, 0.0, -s, 0.0),
                    // turns
                    (0.0, 0.0, 0.0, 0.0, t),
                    (0.0, 0.0, 0.0, 0.0, -t),
                ];
                for (dx, dy, dw, dh, da) in moves {
                    if da != 0.0 && !turns {
                        continue;
                    }
                    let c = Rect {
                        x: best.x + dx,
                        y: best.y + dy,
                        w: best.w + dw,
                        h: best.h + dh,
                        a: best.a + da,
                    };
                    let (d, i) = dist(&c);
                    if d < best_d {
                        (best, best_d, best_i) = (c, d, i);
                        improved = true;
                    }
                }
                if !improved {
                    break;
                }
            }
        }
        (best, best_d, best_i)
    }

    /// Checks if a rectangle is a card, after moving it closer to the card (farther with a
    /// place of a grid of cards: `in_grid`).
    pub fn try_rect(&self, img: &Integral, r: Rect, in_grid: bool) -> Option<Found> {
        let hash = self.hash(img, &r);
        let min_d = self.index.min_dist(&hash);
        self.try_rect_hashed(img, r, &hash, min_d, in_grid)
    }

    /// Like [`Self::try_rect`], reusing an already-computed hash and closest distance for `r`.
    pub(crate) fn try_rect_hashed(
        &self,
        img: &Integral,
        r: Rect,
        hash: &ImgHash,
        min_d: u32,
        in_grid: bool,
    ) -> Option<Found> {
        let (accept, margin) = if in_grid {
            (GRID_ACCEPT, GRID_MARGIN)
        } else {
            (ACCEPT, MIN_MARGIN)
        };
        // (turned rectangles are on the sides of a card already, when they are on one)
        let near = if r.a == 0.0 { NEAR } else { 10 };
        if min_d > accept + near {
            return None;
        }
        let (closest, len) = self.index.closest_top::<30>(hash);
        if len == 0 {
            return None;
        }
        let mut candidates = [0usize; 30];
        for (dst, &(_, idx)) in candidates[..len].iter_mut().zip(&closest[..len]) {
            *dst = idx;
        }
        let candidates = &candidates[..len];
        // (straight rectangles stay straight: deck lists are)
        let (rect, dist, entry) = self.refine(r, r.a != 0.0, accept + 30, |c| {
            self.closest_of(img, c, candidates)
        });
        if dist > accept {
            return None;
        }
        // the closest match with another artwork (reprints and cheers share artworks), while also
        // preferring a more common printing of the same artwork when visually near-tied
        let mut raw = [0u8; (WORK_W * WORK_H * 3) as usize];
        img.crop_into(&rect, &mut raw);
        let hash = self.hasher.hash_raw(&raw);
        let art = self.index.entries[entry].hash;
        let own_art = self.index.entries[entry].art;
        let color_pick = self.disambiguate_color_variants(&raw, entry, &hash);
        let common_limit = dist.saturating_add(common_margin(dist));
        let mut second = 1000u32;
        let mut preferred = (
            &self.index.entries[entry].rarity,
            dist,
            self.index.entries[entry].illustration_idx,
            entry,
        );
        for (i, e) in self.index.entries.iter().enumerate() {
            let d = hash::dist(&hash, &e.hash);
            let art_dist = hash::dist(&e.hash, &art);
            let same_color_shape = color_pick.is_some()
                && own_art.is_some_and(|oa| e.art.is_some_and(|ea| ea.dist(&oa) <= ART_SAME_COLOR));
            if art_dist > SAME_ART && !same_color_shape {
                second = second.min(d);
            } else if !same_color_shape && art_dist <= SAME_LAYOUT && d <= common_limit {
                let key = (&e.rarity, d, e.illustration_idx, i);
                if key < preferred {
                    preferred = key;
                }
            }
        }
        if second < dist + margin {
            return None;
        }
        // Reject non-exact CardHash matches whose artwork is completely flat or orthogonal to the
        // matched card (e.g. blank white UI text matching a sparse card), and reuse the artwork
        // distance below to assess confidence.
        let art_d = if dist > 110
            && let Some(own_art) = own_art
        {
            let (art_h, activity) = art::hash(img, &rect);
            let ad = art_h.dist(&own_art);
            if activity.active_cells < 16 || activity.mean_gradient < 4.0 || ad > 380 {
                return None;
            }
            // (accepted farther because a card is likely there, not because it is this one: e.g.
            // a saturated badge on a card is a large part of its hash, but not of its artwork)
            if dist > ACCEPT && ad > ART_NEAR {
                return None;
            }
            // (the artwork is the one of another card)
            let other = (ad > ART_ACCEPT)
                .then(|| self.closest_art(&art_h))
                .flatten();
            if other.is_some_and(|d| d <= ART_ACCEPT && d + ART_MARGIN <= ad) {
                return None;
            }
            // (or it looks like it once the rectangle has the shape of a card: it can be on the
            // label over a side of the card, or on something next to it)
            if ad > ART_ACCEPT
                && let Some(other) = self.try_art_of_shape(img, &rect)
                && self.index.entries[other.entry].card_number
                    != self.index.entries[entry].card_number
            {
                return Some(other);
            }
            Some(ad)
        } else {
            None
        };
        // Flag only genuinely risky CardHash matches: borderline distance + thin margin, or
        // artwork edges disagreeing strongly with the matched card. A solid artwork match confirms
        // the card even when corner badges or English text raise CardHash distance.
        let card_risky = (dist > 155 && second < dist + 35)
            || (dist > 140 && second < dist + 25)
            || (dist > 125 && art_d.is_some_and(|ad| ad > 240));
        let (final_entry, color_ambiguous) = match color_pick {
            Some((chosen, ambiguous)) => (chosen, ambiguous),
            None => (preferred.3, false),
        };
        let uncertain = color_ambiguous || (card_risky && !art_d.is_some_and(|ad| ad <= 175));
        Some(Found {
            rect,
            dist,
            entry: final_entry,
            second,
            uncertain,
            shingled: false,
            covered: None,
            copies: 0,
            under: false,
            beside: None,
            stack: None,
        })
    }

    /// Checks if a rectangle is a card by the hash of its artwork (for the cards of photos
    /// that are too different from their illustration as a whole: glossy, worn, foiled..., and
    /// for larger or edge-cropped Oshi/Cheer cards in deck-builder screenshots).
    pub fn try_art(&self, img: &Integral, r: Rect, in_columns: bool) -> Option<Found> {
        let max_dist = if in_columns {
            GRID_ART_ACCEPT
        } else {
            ART_ACCEPT
        };
        self.try_art_within(img, r, in_columns, max_dist)
    }

    /// Checks if a rectangle that is a bit too wide or too high is a card, for sure, by the hash of its
    /// artwork: with the shape of a card, at its top.
    fn try_art_of_shape(&self, img: &Integral, r: &Rect) -> Option<Found> {
        let (w, h) = (r.h * CARD_RATIO, r.w / CARD_RATIO);
        let of_height = Rect {
            x: r.x + (r.w - w) / 2.0,
            w,
            ..*r
        };
        [of_height, Rect { h, ..*r }]
            .into_iter()
            .filter_map(|r| self.try_art_within(img, r, true, GRID_ART_ACCEPT))
            .find(|f| !f.uncertain)
    }

    /// Checks if a place of a grid of cards is a card by the hash of its artwork: a farther one is
    /// accepted `between` cards, since a card is likely there.
    pub(crate) fn try_art_in_grid(&self, img: &Integral, r: Rect, between: bool) -> Option<Found> {
        let max_dist = if between { ART_ACCEPT } else { GRID_ART_ACCEPT };
        // (a card can be a bit off its place: it is where the artwork is the closest)
        let moves = [
            0.0,
            -GRID_MOVE,
            GRID_MOVE,
            -2.0 * GRID_MOVE,
            2.0 * GRID_MOVE,
        ];
        let (_, start) = (moves.iter())
            .flat_map(|dy| moves.iter().map(move |dx| (dx * r.w, dy * r.w)))
            .filter_map(|(dx, dy)| {
                let moved = Rect {
                    x: r.x + dx,
                    y: r.y + dy,
                    ..r
                };
                Some((self.closest_art(&self.art_hash(img, &moved)?)?, moved))
            })
            .min_by_key(|(dist, _)| *dist)?;
        let found = self.try_art_within(img, start, true, max_dist)?;
        (found.rect.iou(&r) >= GRID_IOU).then_some(found)
    }

    /// [`Self::try_art`], at this artwork distance at most.
    fn try_art_within(
        &self,
        img: &Integral,
        r: Rect,
        in_columns: bool,
        max_dist: u32,
    ) -> Option<Found> {
        let art = self.art_hash(img, &r)?;
        if self.closest_art(&art)? > ART_NEAR {
            return None;
        }
        const POOL: usize = ART_CANDIDATES * 4;
        // Keep the top distinct card numbers so multi-rarity cards or color-swapped cheers don't
        // crowd out the true card during refinement.
        let (closest, len) = hash::top_k::<POOL>(self.art_distances(&art));
        if len == 0 {
            return None;
        }
        let closest = &closest[..len];
        let mut candidates = [0usize; ART_CANDIDATES];
        let mut cand_len = 0;
        for &(_, i) in closest {
            let cn = self.index.entries[i].card_number.as_str();
            if !candidates[..cand_len]
                .iter()
                .any(|&j| self.index.entries[j].card_number == cn)
            {
                candidates[cand_len] = i;
                cand_len += 1;
                if cand_len >= ART_CANDIDATES {
                    break;
                }
            }
        }
        let candidates = &candidates[..cand_len];
        // (with all their printings in the pool: the images of a printing, e.g. in another
        // language, are a bit different, and any of them may be the closest once refined)
        let mut printings = [0usize; POOL];
        let mut print_len = 0;
        for &(_, i) in closest {
            let cn = &self.index.entries[i].card_number;
            if candidates
                .iter()
                .any(|&j| &self.index.entries[j].card_number == cn)
            {
                printings[print_len] = i;
                print_len += 1;
            }
        }
        let printings = &printings[..print_len];
        let (rect, dist, entry) = self.refine(r, !in_columns, max_dist + 60, |c| {
            self.closest_art_of(img, c, printings)
        });
        if dist > max_dist {
            return None;
        }
        // Reject distorted boxes that drifted far from card proportions during refinement.
        if !(0.58..=0.86).contains(&(rect.w / rect.h)) {
            return None;
        }
        // Re-check artwork activity after refinement (in case it drifted onto a blank UI margin).
        let art = self.art_hash(img, &rect)?;
        let own_entry = &self.index.entries[entry];
        let own = own_entry.art?;
        let own_card = own_entry.card_number.as_str();
        let second = self
            .index
            .arts
            .iter()
            .filter(|&&(a, i)| {
                self.index.entries[i].card_number != own_card && a.dist(&own) > ART_SAME
            })
            .map(|(a, _)| art.dist(a))
            .min()?;
        if second < dist + ART_MARGIN {
            return None;
        }
        // the illustrations of this artwork shape (e.g. rarities, color-swapped cheers) are told
        // apart by the whole card (which includes color)
        let same: Vec<usize> = self
            .index
            .arts
            .iter()
            .filter(|&&(a, i)| {
                (self.index.entries[i].card_number == own_card || a.dist(&own) <= ART_SAME)
                    && art.dist(&a) <= dist + ART_CLOSE
            })
            .map(|&(_, i)| i)
            .collect();
        let mut raw = [0u8; (WORK_W * WORK_H * 3) as usize];
        img.crop_into(&rect, &mut raw);
        let card_hash = self.hasher.hash_raw(&raw);
        let color_pick = self.disambiguate_color_variants(&raw, entry, &card_hash);
        let (card_dist, entry, color_ambiguous) = if let Some((chosen, ambiguous)) = color_pick {
            let min_d = same
                .iter()
                .map(|&i| hash::dist(&card_hash, &self.index.entries[i].hash))
                .min()
                .unwrap_or_else(|| hash::dist(&card_hash, &self.index.entries[chosen].hash));
            (min_d, chosen, ambiguous)
        } else if same.len() > 1 {
            let scored: Vec<(u32, usize)> = same
                .iter()
                .map(|&i| (hash::dist(&card_hash, &self.index.entries[i].hash), i))
                .collect();
            let (min_d, min_i) = scored.iter().copied().min().unwrap_or((u32::MAX, entry));
            let chosen = self.prefer_common(min_d, min_i, scored);
            let best_cn = self.index.entries[chosen].card_number.as_str();
            let ambiguous = same
                .iter()
                .filter(|&&i| self.index.entries[i].card_number != best_cn)
                .map(|&i| hash::dist(&card_hash, &self.index.entries[i].hash))
                .min()
                .is_some_and(|other| other < min_d + 20);
            (min_d, chosen, ambiguous)
        } else {
            (
                hash::dist(&card_hash, &self.index.entries[entry].hash),
                entry,
                false,
            )
        };
        let far_card = card_dist > ART_BORDERLINE_CARD;
        let apart = second >= dist + ART_STRONG_MARGIN;
        if (in_columns && card_dist > GRID_ART_MAX_CARD && !apart)
            || (far_card && !apart && (dist > ART_GOOD || card_dist > ART_GOOD_MAX_CARD))
        {
            return None;
        }
        let art_borderline = dist >= 190
            || (dist >= 180 && second < dist + 105)
            // (the artwork is not close, or not apart, and the whole card is far)
            || (far_card && (dist > ART_GOOD || !apart));
        Some(Found {
            rect,
            dist: card_dist.max(ACCEPT),
            entry,
            second: card_dist.max(ACCEPT),
            uncertain: color_ambiguous || art_borderline,
            shingled: false,
            covered: None,
            copies: 0,
            under: false,
            beside: None,
            stack: None,
        })
    }

    /// The printings of the cards found (entries), the same for the copies of a card: the
    /// printings of an artwork (rarities, languages) are a few bits apart, less than the noise of
    /// a photo, so the one closest to all the copies is chosen. The cards with a number of copies
    /// (`counted`) keep theirs: deck builders show each printing once.
    pub fn printings(&self, img: &Integral, found: &[Found], counted: &[bool]) -> Vec<usize> {
        let entries = &self.index.entries;
        let mut entry: Vec<usize> = found.iter().map(|f| f.entry).collect();
        let hashes: Vec<ImgHash> = found.iter().map(|f| self.hash(img, &f.rect)).collect();
        let mut done = vec![false; found.len()];
        for i in 0..found.len() {
            if done[i] || counted[i] {
                continue;
            }
            let own = &entries[found[i].entry];
            // the printings of its artwork
            let printings: Vec<usize> = (0..entries.len())
                .filter(|&e| {
                    entries[e].card_number == own.card_number
                        && hash::dist(&entries[e].hash, &own.hash) <= SAME_ART
                })
                .collect();
            // its copies
            let copies: Vec<usize> = (i..found.len())
                .filter(|&j| !done[j] && !counted[j] && printings.contains(&found[j].entry))
                .collect();
            let dist = |j: usize, e: usize| hash::dist(&hashes[j], &entries[e].hash);
            let sums: Vec<(u32, usize)> = printings
                .iter()
                .map(|&e| (copies.iter().map(|&j| dist(j, e)).sum::<u32>(), e))
                .collect();
            let Some(&(min_sum, min_e)) = sums.iter().min() else {
                continue;
            };
            let min_hash = entries[min_e].hash;
            let per_copy_avg = min_sum / (copies.len() as u32).max(1);
            let sum_limit =
                min_sum.saturating_add(common_margin(per_copy_avg) * copies.len() as u32);
            let Some(&(_, best)) = sums
                .iter()
                .filter(|&&(s, e)| {
                    s <= sum_limit && hash::dist(&entries[e].hash, &min_hash) <= SAME_LAYOUT
                })
                .min_by(|&&(sa, a), &&(sb, b)| {
                    let (ea, eb) = (&entries[a], &entries[b]);
                    (&ea.rarity, sa, ea.illustration_idx).cmp(&(
                        &eb.rarity,
                        sb,
                        eb.illustration_idx,
                    ))
                })
            else {
                continue;
            };
            for &j in &copies {
                done[j] = true;
                // (a copy clearly closer to another printing keeps it)
                if dist(j, found[j].entry) + PRINTING_MARGIN > dist(j, best) {
                    entry[j] = best;
                }
            }
        }
        entry
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::hash::{CardHasher, Entry};
    use crate::integral::tests::pattern;
    use crate::whole::Whole;
    use hocg_fan_sim_assets_model::CardRarity;
    use image::RgbImage;

    pub(crate) fn hash_from_bits(flips: usize) -> ImgHash {
        let mut bytes = [0u8; 72];
        for bit in 0..flips {
            bytes[bit / 8] |= 1 << (bit % 8);
        }
        ImgHash::new(&bytes, Some([128, 128, 128])).expect("valid hash")
    }

    /// Creates a real card hash at roughly `target` distance from `img`'s hash by tinting the
    /// pattern (a realistic proxy for lighting/printing differences in photos).
    fn hash_near(img: &RgbImage, target: u32) -> ImgHash {
        let hasher = CardHasher::new();
        let rect = Rect::upright(0.0, 0.0, img.width() as f32, img.height() as f32);
        let base = hasher.hash(&Integral::new(img).crop(&rect));
        let mut best = base;
        let mut best_err = base.dist(&base).abs_diff(target as u64);
        for step in 0..=255i16 {
            let shifted = RgbImage::from_fn(img.width(), img.height(), |x, y| {
                let [r, g, b] = img.get_pixel(x, y).0;
                image::Rgb([
                    (r as i16 + step).clamp(0, 255) as u8,
                    (g as i16 - step / 2).clamp(0, 255) as u8,
                    (b as i16 + (step / 3) * if (x + y) % 2 == 0 { 1 } else { -1 }).clamp(0, 255)
                        as u8,
                ])
            });
            let h = hasher.hash(&Integral::new(&shifted).crop(&rect));
            let err = hash::dist(&base, &h).abs_diff(target) as u64;
            if err < best_err {
                best = h;
                best_err = err;
                if err <= 2 {
                    break;
                }
            }
        }
        best
    }

    pub(crate) fn make_entry(
        card_number: &str,
        illustration_idx: usize,
        rarity: CardRarity,
        hash: ImgHash,
    ) -> Entry {
        Entry {
            card_number: card_number.into(),
            img_hash: String::new(),
            illustration_idx,
            rarity,
            hash,
            color: None,
            art: None,
            whole: None,
            max_amount: 4,
            is_main: true,
        }
    }

    fn test_matcher(entries: Vec<Entry>) -> Matcher {
        Matcher::new(HashIndex {
            entries,
            arts: vec![],
            unique_arts: vec![],
        })
    }

    /// A matcher of a single card.
    pub(crate) fn any_matcher() -> Matcher {
        let hash = hash_from_bits(0);
        test_matcher(vec![make_entry("hBP01-001", 0, CardRarity::Common, hash)])
    }

    /// Pictures with another art each, of blocks.
    pub(crate) fn blocks(w: u32, h: u32, seed: u32) -> RgbImage {
        RgbImage::from_fn(w, h, |x, y| {
            let (bx, by) = ((x * 9 + y * (seed % 3)) / w, (y * 12 + x * (seed % 2)) / h);
            let block = (bx * 31 + by * 57 + seed * 101).wrapping_mul(2_654_435_761);
            let [r, g, b, _] = block.to_be_bytes();
            image::Rgb([r, g, b])
        })
    }

    /// A matcher of the fingerprints of whole cards.
    pub(crate) fn matcher_of(mut entries: Vec<Entry>, cards: &[RgbImage]) -> Matcher {
        for (entry, img) in entries.iter_mut().zip(cards) {
            let rect = Rect::upright(0.0, 0.0, img.width() as f32, img.height() as f32);
            entry.whole = Some(Whole::new(&Integral::new(img), &rect).bits());
        }
        test_matcher(entries)
    }

    /// A matcher of the hashes of these cards.
    pub(crate) fn matcher_of_hashes(cards: &[RgbImage]) -> Matcher {
        let entry = |(i, img): (usize, &RgbImage)| {
            let rect = Rect::upright(0.0, 0.0, img.width() as f32, img.height() as f32);
            let hash = CardHasher::new().hash(&Integral::new(img).crop(&rect));
            make_entry(&format!("hBP01-00{i}"), 0, CardRarity::Common, hash)
        };
        test_matcher(cards.iter().enumerate().map(entry).collect())
    }

    /// A matcher of the hashes of these cards, and of their artworks.
    pub(crate) fn matcher_of_arts(cards: &[RgbImage]) -> Matcher {
        let entries = matcher_of_hashes(cards).index.entries;
        with_arts(entries, &cards.iter().collect::<Vec<_>>())
    }

    fn with_arts(mut entries: Vec<Entry>, arts: &[&RgbImage]) -> Matcher {
        let mut index = Vec::new();
        for (i, (entry, img)) in entries.iter_mut().zip(arts).enumerate() {
            let rect = Rect::upright(0.0, 0.0, img.width() as f32, img.height() as f32);
            let (art, _) = art::hash(&Integral::new(img), &rect);
            entry.art = Some(art);
            index.push((art, i));
        }
        Matcher::new(HashIndex {
            unique_arts: index.iter().map(|(art, _)| *art).collect(),
            arts: index,
            entries,
        })
    }

    #[test]
    fn a_card_with_the_artwork_of_another_is_not_it() {
        let (img, other) = (blocks(200, 280, 1), blocks(200, 280, 2));
        let whole = Rect::upright(0.0, 0.0, 200.0, 280.0);
        // the whole card is a bit closer to the illustration of another card than to its own
        let near = || make_entry("hBP01-001", 0, CardRarity::Common, hash_near(&img, 135));
        let far = || {
            let hash = CardHasher::new().hash(&Integral::new(&other).crop(&whole));
            make_entry("hBP01-002", 0, CardRarity::Common, hash)
        };
        let integral = Integral::new(&img);
        let matcher = with_arts(vec![near(), far()], &[&other, &img]);
        assert!(matcher.try_rect(&integral, whole, false).is_none());
        // with an artwork that is not the one of another card, it is this card
        let matcher = with_arts(vec![near(), far()], &[&img, &other]);
        let found = matcher.try_rect(&integral, whole, false).unwrap();
        assert_eq!(found.entry, 0);
    }

    #[test]
    fn a_stretched_card_is_told_by_its_artwork() {
        let (img, other) = (blocks(200, 280, 1), blocks(200, 280, 2));
        let mut page = RgbImage::from_pixel(500, 500, image::Rgb([30; 3]));
        image::imageops::replace(&mut page, &img, 100, 100);
        let page = Integral::new(&page);
        // a rectangle that ends at the label over the bottom of the card, where the whole card looks
        // more like another one
        let card = Rect::upright(100.0, 100.0, 200.0, 280.0);
        let short = Rect { h: 225.0, ..card };
        let whole = Rect::upright(0.0, 0.0, 200.0, 280.0);
        let hash = |img, rect| CardHasher::new().hash(&Integral::new(img).crop(rect));
        let seen = {
            let mut cut = RgbImage::new(200, 225);
            image::imageops::replace(&mut cut, &img, 0, 0);
            hash_near(&cut, 130)
        };
        let entries = vec![
            make_entry("hBP01-001", 0, CardRarity::Common, hash(&img, &whole)),
            make_entry("hBP01-002", 0, CardRarity::Common, seen),
        ];
        let matcher = with_arts(entries, &[&img, &other]);
        let found = matcher.try_art_of_shape(&page, &short).unwrap();
        assert_eq!(found.entry, 0);
        assert!(found.rect.iou(&card) > 0.95, "{:?}", found.rect);
        let found = matcher.try_rect(&page, short, false);
        assert!(found.is_none_or(|found| found.entry == 0));
    }

    #[test]
    fn a_card_a_bit_off_its_place_in_the_grid() {
        let (img, other) = (blocks(200, 280, 1), blocks(200, 280, 2));
        let mut page = RgbImage::from_pixel(500, 500, image::Rgb([30; 3]));
        image::imageops::replace(&mut page, &img, 100, 100);
        let rect = Rect::upright(0.0, 0.0, 200.0, 280.0);
        let hash = |img| CardHasher::new().hash(&Integral::new(img).crop(&rect));
        let entries = vec![
            make_entry("hBP01-001", 0, CardRarity::Common, hash(&img)),
            make_entry("hBP01-002", 0, CardRarity::Common, hash(&other)),
        ];
        let matcher = with_arts(entries, &[&img, &other]);
        let page = Integral::new(&page);
        // (too far for the refinement alone)
        let place = Rect::upright(116.0, 116.0, 200.0, 280.0);
        assert!(matcher.try_art(&page, place, false).is_none());
        let found = matcher.try_art_in_grid(&page, place, true).unwrap();
        assert_eq!(found.entry, 0);
        let card = Rect::upright(100.0, 100.0, 200.0, 280.0);
        assert!(found.rect.iou(&card) > 0.95);
        // (a card next to the place is not the one of the place)
        let place = Rect::upright(120.0, 120.0, 200.0, 280.0);
        assert!(matcher.try_art_in_grid(&page, place, true).is_none());
    }

    #[test]
    fn prefer_common_respects_scaled_margin() {
        let m = test_matcher(vec![
            make_entry("hBP01-009", 1, CardRarity::Promo, hash_from_bits(0)),
            make_entry("hBP01-009", 0, CardRarity::Common, hash_from_bits(20)),
        ]);
        // Noisy photo (dist 80 vs 92, within common_margin(80) == 20): prefers Common.
        assert_eq!(m.prefer_common(80, 0, [(80, 0), (92, 1)]), 1);
        // Distinct parallel (dist 60 vs 95, outside common_margin(60) == 15): keeps rarer.
        assert_eq!(m.prefer_common(60, 0, [(60, 0), (95, 1)]), 0);
        // Crisp digital screenshot (dist 4 vs 12, outside common_margin(4) == 1): keeps Promo.
        assert_eq!(m.prefer_common(4, 0, [(4, 0), (12, 1)]), 0);
    }

    #[test]
    fn prefer_common_keeps_full_art_when_layout_differs() {
        // Simulate a full-art SR vs standard-frame RR whose whole-card hashes differ by > SAME_LAYOUT
        // (like hBP02-033 #2 SR vs #0 RR at distance 154): even when a noisy photo lands within
        // common_margin of the RR, the full-art SR must not be downgraded.
        let sr = hash_from_bits(0);
        let rr = hash_from_bits(180);
        assert!(hash::dist(&sr, &rr) > SAME_LAYOUT);
        let m = test_matcher(vec![
            make_entry("hBP02-033", 2, CardRarity::SpecialRare, sr),
            make_entry("hBP02-033", 0, CardRarity::DoubleRare, rr),
        ]);
        assert_eq!(m.prefer_common(110, 0, [(110, 0), (120, 1)]), 0);
    }

    #[test]
    fn prefers_common_printing_when_near_tied() {
        let img = pattern(120, 168);
        let integral = Integral::new(&img);
        let rect = Rect::upright(0.0, 0.0, 120.0, 168.0);
        let base = CardHasher::new().hash(&integral.crop(&rect));
        // Noisy photo: Promo is ~80 away, Common is ~90 away (within common_margin(80) == 20),
        // and both are the same artwork (<= SAME_ART apart).
        let promo_hash = hash_near(&img, 80);
        let common_hash = hash_near(&img, 90);
        assert!(hash::dist(&promo_hash, &common_hash) <= SAME_ART);
        assert!(hash::dist(&base, &promo_hash) < hash::dist(&base, &common_hash));
        let other_hash = hash_from_bits(450);
        let m = test_matcher(vec![
            make_entry("hBP01-009", 1, CardRarity::Promo, promo_hash),
            make_entry("hBP01-009", 0, CardRarity::Common, common_hash),
            make_entry("hBP01-010", 0, CardRarity::Common, other_hash),
        ]);

        let found = m.try_rect(&integral, rect, false).expect("should match");
        assert_eq!(m.index.entries[found.entry].rarity, CardRarity::Common);
        assert_eq!(m.index.entries[found.entry].illustration_idx, 0);
    }

    #[test]
    fn keeps_rarer_printing_when_clearly_better_or_crisp_screenshot() {
        let img = pattern(120, 168);
        let integral = Integral::new(&img);
        let rect = Rect::upright(0.0, 0.0, 120.0, 168.0);
        let other_hash = hash_from_bits(450);

        // (1) Distinct parallel (SR at ~60 beats R at ~95 by > common_margin(60)).
        let sr_hash = hash_near(&img, 60);
        let r_hash = hash_near(&img, 95);
        let m_parallel = test_matcher(vec![
            make_entry("hBP01-012", 0, CardRarity::Rare, r_hash),
            make_entry("hBP01-012", 1, CardRarity::SpecialRare, sr_hash),
            make_entry("hBP01-013", 0, CardRarity::Common, other_hash),
        ]);
        let found = m_parallel
            .try_rect(&integral, rect, false)
            .expect("should match SR");
        assert_eq!(
            m_parallel.index.entries[found.entry].rarity,
            CardRarity::SpecialRare
        );

        // (2) Crisp digital screenshot of Promo (dist ~4 vs Common ~18; common_margin(4) == 1).
        let crisp_promo = hash_near(&img, 4);
        let crisp_common = hash_near(&img, 18);
        let m_crisp = test_matcher(vec![
            make_entry("hBP01-009", 0, CardRarity::Common, crisp_common),
            make_entry("hBP01-009", 1, CardRarity::Promo, crisp_promo),
            make_entry("hBP01-010", 0, CardRarity::Common, other_hash),
        ]);
        let found = m_crisp
            .try_rect(&integral, rect, false)
            .expect("should match crisp Promo");
        assert_eq!(m_crisp.index.entries[found.entry].rarity, CardRarity::Promo);
    }

    #[test]
    fn printings_prefers_common_when_copy_sums_within_tolerance() {
        let img = pattern(120, 168);
        let integral = Integral::new(&img);
        let rect = Rect::upright(0.0, 0.0, 120.0, 168.0);

        // 3 copies in a photo: Promo is ~80 away each, Common is ~90 away each (within tolerance).
        let promo_hash = hash_near(&img, 80);
        let common_hash = hash_near(&img, 90);
        assert!(hash::dist(&promo_hash, &common_hash) <= SAME_ART);
        let m = test_matcher(vec![
            make_entry("hBP01-009", 1, CardRarity::Promo, promo_hash),
            make_entry("hBP01-009", 0, CardRarity::Common, common_hash),
        ]);
        let found: Vec<Found> = (0..3)
            .map(|_| Found {
                rect,
                dist: 80,
                entry: 0,
                second: 250,
                uncertain: false,
                shingled: false,
                covered: None,
                copies: 0,
                under: false,
                beside: None,
                stack: None,
            })
            .collect();
        let chosen = m.printings(&integral, &found, &[false; 3]);
        assert_eq!(chosen, vec![1, 1, 1]);
    }

    #[test]
    fn a_label_on_a_cheer_does_not_change_its_color() {
        // a white cheer, with a blue label over a corner
        let mut raw = vec![];
        for (y, x) in (0..WORK_H).flat_map(|y| (0..WORK_W).map(move |x| (y, x))) {
            let light = 60 + ((x * 3 + y * 5) % 190) as u8;
            let is_label = x >= WORK_W * 6 / 10 && y >= WORK_H * 3 / 4;
            raw.extend(if is_label { [21, 101, 192] } else { [light; 3] });
        }
        let most = |cmy: [f32; 3]| cmy.into_iter().fold(0.0, f32::max);
        assert!(most(hash::white_balanced_cmy(&raw)) > 15.0);
        assert!(most(hash::white_balanced_cmy(&hash::middle(&raw))) < 2.0);
    }

    #[test]
    fn white_balanced_color_dist_separates_warm_lit_blue_from_purple_cheer() {
        // Synthetic Blue Cheer card under warm indoor lighting + sleeve glare:
        // white frame appears warm ([228, 216, 190]) and blue orb/background appears desaturated.
        let (w, h) = (WORK_W as usize, WORK_H as usize);
        let mut raw = vec![0u8; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let border = x < 4 || x + 4 >= w || y < 5 || y + 5 >= h;
                let rgb = if border {
                    [228u8, 216, 190]
                } else {
                    [110u8, 114, 124]
                };
                let off = (y * w + x) * 3;
                raw[off..off + 3].copy_from_slice(&rgb);
            }
        }
        let obs = hash::white_balanced_cmy(&raw);
        let blue_ref = [0x71, 0x40, 0x04];
        let purple_ref = [0x10, 0x42, 0x06];
        let white_ref = [0x0B, 0x06, 0x06];
        let d_blue = hash::color_dist(obs, blue_ref);
        let d_purple = hash::color_dist(obs, purple_ref);
        let d_white = hash::color_dist(obs, white_ref);
        assert!(
            d_blue + 15.0 < d_purple,
            "expected blue ({d_blue:.1}) well below purple ({d_purple:.1})"
        );
        assert!(
            d_blue + 15.0 < d_white,
            "expected blue ({d_blue:.1}) well below white ({d_white:.1})"
        );
    }
}
