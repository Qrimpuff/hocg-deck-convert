//! Tells if a rectangle of a picture is a card, and which one: by the hash of the whole card
//! (see [`crate::hash`]), or by the hash of its artwork (see [`crate::art`]), which changes less
//! than the whole card in photos (glossy, worn, foiled...).

use crate::art;
use crate::hash::{self, CardHasher, HashIndex, WORK_H, WORK_W};
use crate::integral::Integral;
use crate::rect::Rect;
use hocg_fan_sim_assets_model::{ArtHash, ImgHash};

/// The farthest distance of a card from its illustration.
pub const ACCEPT: u32 = 150;
/// How much closer the card must be than any other artwork.
const MIN_MARGIN: u32 = 30;
/// The places of a grid are likely cards: a farther match is accepted if it stands out.
const GRID_ACCEPT: u32 = 180;
const GRID_MARGIN: u32 = 10;
/// Hashes closer than this are the same artwork (e.g. reprints, rarities without a foil).
const SAME_ART: u32 = 100;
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
const ART_MIN_ACTIVE: usize = 32;
const ART_MIN_MAG: f32 = 6.0;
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
/// (`in_columns`).
const GRID_ART_ACCEPT: u32 = 140;
const GRID_ART_MAX_CARD: u32 = 220;
/// Artworks closer than this are the same shape (reprints, rarities, color-swapped cheers),
const ART_SAME: u32 = 120;
/// and are told apart by the whole-card hash when their artwork is about as close.
const ART_CLOSE: u32 = 36;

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
}

/// Finds the cards of a picture.
pub struct Matcher {
    pub index: HashIndex,
    hasher: CardHasher,
}

impl Matcher {
    pub fn new(index: HashIndex) -> Self {
        Self {
            index,
            hasher: CardHasher::new(),
        }
    }

    pub fn hash(&self, img: &Integral, r: &Rect) -> ImgHash {
        let mut raw = [0u8; (WORK_W * WORK_H * 3) as usize];
        img.crop_into(r, &mut raw);
        self.hasher.hash_raw(&raw)
    }

    /// The hash of the artwork of a rectangle, if it has enough details to be one (not a flat
    /// area, or text).
    pub fn art_hash(&self, img: &Integral, r: &Rect) -> Option<ArtHash> {
        let (art, activity) = art::hash(img, r);
        (activity.active_cells >= ART_MIN_ACTIVE && activity.mean_gradient >= ART_MIN_MAG)
            .then_some(art)
    }

    /// The artworks by distance to one: (distance, entry).
    fn art_distances(&self, art: &ArtHash) -> impl Iterator<Item = (u32, usize)> {
        self.index.arts.iter().map(|(a, i)| (art.dist(a), *i))
    }

    /// The distance to the closest artwork.
    pub fn closest_art(&self, art: &ArtHash) -> Option<u32> {
        self.art_distances(art).map(|(d, _)| d).min()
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

    /// Moves the sides of a rectangle (and turns it when `turns` is true) while it gets closer to
    /// an illustration, by a distance to the illustrations: (distance, entry).
    fn refine(
        &self,
        r: Rect,
        turns: bool,
        dist: impl Fn(&Rect) -> (u32, usize),
    ) -> (Rect, u32, usize) {
        let mut best = r;
        let (mut best_d, mut best_i) = dist(&r);
        for step in [0.02, 0.01] {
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
        let (rect, dist, entry) =
            self.refine(r, r.a != 0.0, |c| self.closest_of(img, c, candidates));
        if dist > accept {
            return None;
        }
        // the closest match with another artwork (reprints and cheers share artworks)
        let hash = self.hash(img, &rect);
        let art = self.index.entries[entry].hash;
        let second = self
            .index
            .entries
            .iter()
            .filter(|e| hash::dist(&e.hash, &art) > SAME_ART)
            .map(|e| hash::dist(&hash, &e.hash))
            .min()
            .unwrap_or(1000);
        if second < dist + margin {
            return None;
        }
        // Reject non-exact CardHash matches whose artwork is completely flat or orthogonal to the
        // matched card (e.g. blank white UI text matching a sparse card), and reuse the artwork
        // distance below to assess confidence.
        let art_d = if dist > 110
            && let Some(own_art) = self.index.entries[entry].art
        {
            let (art_h, activity) = art::hash(img, &rect);
            let ad = art_h.dist(&own_art);
            if activity.active_cells < 16 || activity.mean_gradient < 4.0 || ad > 380 {
                return None;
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
        let uncertain = card_risky && !art_d.is_some_and(|ad| ad <= 175);
        Some(Found {
            rect,
            dist,
            entry,
            second,
            uncertain,
        })
    }

    /// Checks if a rectangle is a card by the hash of its artwork (for the cards of photos
    /// that are too different from their illustration as a whole: glossy, worn, foiled..., and
    /// for larger or edge-cropped Oshi/Cheer cards in deck-builder screenshots).
    pub fn try_art(&self, img: &Integral, r: Rect, in_columns: bool) -> Option<Found> {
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
        let (rect, dist, entry) =
            self.refine(r, !in_columns, |c| self.closest_art_of(img, c, printings));
        let max_dist = if in_columns {
            GRID_ART_ACCEPT
        } else {
            ART_ACCEPT
        };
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
        let card_hash = self.hash(img, &rect);
        let (card_dist, entry) = if same.len() > 1 {
            same.iter()
                .map(|&i| (hash::dist(&card_hash, &self.index.entries[i].hash), i))
                .min()
                .unwrap_or((u32::MAX, 0))
        } else {
            (
                hash::dist(&card_hash, &self.index.entries[entry].hash),
                entry,
            )
        };
        let far_card = card_dist > ART_BORDERLINE_CARD;
        if (in_columns && card_dist > GRID_ART_MAX_CARD)
            || (far_card
                && second < dist + ART_STRONG_MARGIN
                && (dist > ART_GOOD || card_dist > ART_GOOD_MAX_CARD))
        {
            return None;
        }
        // When multiple distinct card numbers share the same artwork shape (e.g. color-swapped
        // cheers), flag as uncertain if CardHash cannot cleanly separate the top two card numbers.
        let color_ambiguous = if same.len() > 1 {
            let best_cn = self.index.entries[entry].card_number.as_str();
            same.iter()
                .filter(|&&i| self.index.entries[i].card_number != best_cn)
                .map(|&i| hash::dist(&card_hash, &self.index.entries[i].hash))
                .min()
                .is_some_and(|other| other < card_dist + 20)
        } else {
            false
        };
        let art_borderline = dist >= 190
            || (dist >= 180 && second < dist + 105)
            // (the artwork is not close, or not apart, and the whole card is far)
            || (far_card && (dist > ART_GOOD || second < dist + ART_STRONG_MARGIN));
        Some(Found {
            rect,
            dist: card_dist.max(ACCEPT),
            entry,
            second: card_dist.max(ACCEPT),
            uncertain: color_ambiguous || art_borderline,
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
            let Some(&best) = printings
                .iter()
                .min_by_key(|&&e| copies.iter().map(|&j| dist(j, e)).sum::<u32>())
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
