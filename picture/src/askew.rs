//! Recovery of the cards of a photo turned any way, or seen from an angle.
//!
//! The other steps look for cards that are about straight. The [`Outlines`] of what could be a card
//! are made straight first, then told apart like the cards that shine (see [`crate::foil`]): by the
//! fingerprint of the whole card.

use crate::covered::View;
use crate::edges::Edges;
use crate::foil::{ABOUT_SCREENED, Foils, LEAST_SCORE, SCREENED};
use crate::grid::median_size;
use crate::integral::Integral;
use crate::matcher::{Found, Matcher};
use crate::outlines::{Outline, Outlines};
use crate::quad::Quad;
use crate::rect::{CARD_RATIO, Rect};
use crate::whole::Whole;
use image::RgbImage;
use image::imageops::{FilterType, resize};

/// The width of a card in the copy of the picture the outlines are made straight from, and how much
/// around it is kept.
const WIDTH: f32 = 150.0;
const AROUND: u32 = 24;
/// The outlines looked at for a size, at most, and at a step.
const MOST: usize = 4000;
const CHUNK: usize = 100;
/// The ones tried, at most.
const TRIES: usize = 120;
/// The ones tried on the same card.
const PER_PLACE: usize = 3;
/// How narrow or wide a card can look from an angle (the width over the height).
const RATIOS: std::ops::RangeInclusive<f32> = 0.55..=1.1;
/// A card is on another one found when it overlaps it more than this.
const ON_CARD: f32 = 0.4;

/// With this many cards, the size of the others is known.
pub(crate) const ENOUGH: usize = 3;

/// An outline that could be a card.
#[derive(Debug, Clone, Copy)]
struct Window {
    quad: Quad,
    score: f32,
    card: usize,
}

/// Stepwise search of the cards of a photo whichever way they are turned.
pub(crate) struct Askew {
    /// the sizes to look for, the last first
    sizes: Vec<f32>,
    /// how many there were
    count: usize,
    /// only the size of the cards found is left to look for
    fitted: bool,
    outlines: Option<Outlines>,
    copy: Option<Copy>,
    windows: Vec<Quad>,
    tries: Vec<Window>,
    foils: Foils,
    /// all the outlines
    looked_at: Vec<Outline>,
}

/// A copy of the picture where the cards are of the same size.
struct Copy {
    img: RgbImage,
    scale: f32,
    light: Vec<f32>,
}

impl Copy {
    fn new(img: &RgbImage, scale: f32) -> Self {
        let side = |side: u32| ((side as f32 * scale).round() as u32).max(2);
        let (w, h) = (side(img.width()), side(img.height()));
        let img = resize(img, w, h, FilterType::Triangle);
        let light = (img.pixels())
            .map(|p| 0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2]))
            .collect();
        Self { img, scale, light }
    }

    /// The light at a place.
    #[inline]
    fn light(&self, (x, y): (f32, f32)) -> f32 {
        let (w, h) = (self.img.width() as usize, self.img.height() as usize);
        let (x, y) = (
            (x - 0.5).clamp(0.0, w as f32 - 1.001),
            (y - 0.5).clamp(0.0, h as f32 - 1.001),
        );
        let (x0, y0) = (x as usize, y as usize);
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let at = |x: usize, y: usize| self.light[y * w + x];
        let top = at(x0, y0) * (1.0 - fx) + at(x0 + 1, y0) * fx;
        let bottom = at(x0, y0 + 1) * (1.0 - fx) + at(x0 + 1, y0 + 1) * fx;
        top * (1.0 - fy) + bottom * fy
    }
}

impl Askew {
    /// For cards of these widths.
    pub(crate) fn new(matcher: &Matcher, sizes: Vec<f32>) -> Self {
        Self {
            count: sizes.len(),
            sizes,
            fitted: false,
            outlines: None,
            copy: None,
            windows: vec![],
            tries: vec![],
            foils: Foils::alone(matcher, vec![]),
            looked_at: vec![],
        }
    }

    /// All that could be a card, when it is done.
    pub(crate) fn outlines(&mut self) -> Vec<Outline> {
        std::mem::take(&mut self.looked_at)
    }

    pub(crate) fn progress(&self) -> f32 {
        let part = match &self.outlines {
            Some(outlines) => 0.4 * outlines.progress(),
            None if self.copy.is_some() => 0.7,
            None => 1.0,
        };
        (self.count - self.sizes.len()) as f32 / self.count.max(1) as f32
            - (1.0 - part) / self.count.max(1) as f32
    }

    /// Does a step, adding to the cards found. Returns `true` when it is done.
    pub(crate) fn step(
        &mut self,
        img: &RgbImage,
        matcher: &Matcher,
        found: &mut Vec<Found>,
    ) -> bool {
        if let Some(outlines) = &mut self.outlines {
            let known = found.iter().filter(|f| !f.uncertain);
            let known: Vec<Rect> = known.map(|f| f.covered.unwrap_or(f.rect)).collect();
            if outlines.step(&known) {
                let outlines = self.outlines.take().expect("checked is_some").finish();
                self.windows = outlines.iter().take(MOST).map(|o| o.quad).collect();
                self.looked_at.extend(outlines);
            }
            return false;
        }
        if !self.windows.is_empty() {
            let left = self.windows.len().saturating_sub(CHUNK);
            for quad in self.windows.split_off(left) {
                self.screen(found, quad);
            }
            if self.windows.is_empty() {
                self.tries = best_apart(std::mem::take(&mut self.tries));
            }
            return false;
        }
        if let Some(window) = self.tries.pop() {
            if !is_on_card(found, &window.quad.rect(), ON_CARD)
                && let Some(card) = self.recognize(matcher, window.quad)
                && !is_on_card(found, &card.rect, ON_CARD)
            {
                let under = |f: &Found| f.uncertain && f.rect.overlap_turned(&card.rect) > ON_CARD;
                if !card.uncertain {
                    found.retain(|f| !under(f));
                }
                if !found.iter().any(under) {
                    found.push(card);
                }
            }
            return false;
        }
        let sure = found.iter().filter(|f| !f.uncertain).count();
        if self.sizes.len() > 1 && !self.fitted && sure >= ENOUGH {
            // (the others are about as large)
            self.fitted = true;
            self.sizes = vec![median_size(found).0];
        }
        let Some(size) = self.sizes.pop() else {
            return true;
        };
        self.outlines = Some(Outlines::new(img, size));
        let scale = (WIDTH / size).min(1.0);
        self.copy = Some(Copy::new(img, scale));
        false
    }

    /// Compares an outline with the illustrations, both ways.
    fn screen(&mut self, found: &[Found], quad: Quad) {
        let Some(copy) = &self.copy else { return };
        if is_on_card(found, &quad.rect(), ON_CARD) {
            return;
        }
        let places = quad.scaled(copy.scale).places();
        let light_at = |u: f32, v: f32| copy.light(places.at(u, v));
        // (about, then precisely)
        let about = Whole::about_at_places(light_at).bits();
        let ways = [(false, about), (true, about.upside_down())];
        let ways = ways.map(|(turned, bits)| (turned, self.foils.closest(&bits).0));
        if ways
            .iter()
            .all(|&(_, certainty)| certainty < ABOUT_SCREENED)
        {
            return;
        }
        let bits = Whole::at_places(light_at).bits();
        for (turned, certainty) in ways {
            if certainty < ABOUT_SCREENED {
                continue;
            }
            let (bits, quad) = if turned {
                (bits.upside_down(), quad.upside_down())
            } else {
                (bits, quad)
            };
            let (certainty, other, card) = self.foils.closest(&bits);
            let score = 2.0 * certainty - other;
            if certainty >= SCREENED && score >= LEAST_SCORE {
                self.tries.push(Window { quad, score, card });
            }
        }
    }

    /// The card an outline is of, if it surely is one.
    fn recognize(&self, matcher: &Matcher, quad: Quad) -> Option<Found> {
        let copy = self.copy.as_ref()?;
        let size = (WIDTH as u32, (WIDTH / CARD_RATIO) as u32);
        let places = quad.scaled(copy.scale).places();
        let card = places.straight(&copy.img, size, AROUND);
        let view = View {
            edges: &Edges::new(&card),
            integral: &Integral::new(&card),
            matcher,
        };
        let window = Rect::upright(AROUND as f32, AROUND as f32, size.0 as f32, size.1 as f32);
        let look = self.foils.recognize(&view, window)?;
        let sure = look.is_sure(&view);
        if !sure && !look.is_likely(&view) {
            return None;
        }
        let place = |(x, y): (f32, f32)| {
            let (u, v) = (
                (x - AROUND as f32) / size.0 as f32,
                (y - AROUND as f32) / size.1 as f32,
            );
            places.at(u, v)
        };
        let corners = Quad(Quad::of_rect(&look.rect).0.map(place)).scaled(1.0 / copy.scale);
        let rect = corners.rect();
        if !RATIOS.contains(&(rect.w / rect.h)) {
            return None;
        }
        Some(Found {
            rect,
            ..look.found(&view, sure)
        })
    }
}

/// Whether a card found surely is there.
fn is_on_card(found: &[Found], r: &Rect, most: f32) -> bool {
    (found.iter())
        .filter(|f| !f.uncertain)
        .any(|f| f.covered.unwrap_or(f.rect).overlap_turned(r) > most)
}

/// The windows to try, a few for each place, the best last.
fn best_apart(mut windows: Vec<Window>) -> Vec<Window> {
    windows.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Window> = vec![];
    for window in windows {
        let r = window.quad.rect();
        let same = |k: &&Window| {
            let k = k.quad.rect();
            crate::shingles::center_dist(&k, &r) < 0.2 * r.w
        };
        let there = kept.iter().filter(same);
        if there.clone().count() < PER_PLACE && there.filter(|k| k.card == window.card).count() < 2
        {
            kept.push(window);
            if kept.len() == TRIES {
                break;
            }
        }
    }
    kept.reverse();
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matcher::tests::{blocks, hash_from_bits, make_entry, matcher_of};
    use crate::quad::tests::{SEEN, on_table};
    use hocg_fan_sim_assets_model::CardRarity;

    fn found_in(img: &RgbImage, sizes: Vec<f32>) -> Vec<Found> {
        let cards: Vec<RgbImage> = (1..6).map(|seed| blocks(120, 168, seed)).collect();
        let entries = (1..=cards.len()).map(|i| {
            let hash = hash_from_bits(i);
            make_entry(&format!("hBP01-00{i}"), 0, CardRarity::Common, hash)
        });
        let matcher = matcher_of(entries.collect(), &cards);
        let mut found = vec![];
        let mut askew = Askew::new(&matcher, sizes);
        let mut before = 0.0;
        while !askew.step(img, &matcher, &mut found) {
            assert!((before..=1.0).contains(&askew.progress()));
            before = askew.progress();
        }
        found
    }

    #[test]
    fn a_card_seen_from_an_angle_is_found() {
        let card = blocks(120, 168, 3);
        // (either way up)
        for quad in [SEEN, SEEN.upside_down()] {
            let found = found_in(&on_table(&card, quad, (300, 300)), vec![200.0, 120.0]);
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].entry, 2);
            assert!(found[0].rect.overlap_turned(&quad.rect()) > 0.85);
            let turned = (found[0].rect.a - quad.rect().a).rem_euclid(360.0);
            assert!(turned.min(360.0 - turned) < 8.0);
        }
    }

    #[test]
    fn something_else_is_not_a_card() {
        let other = image::imageops::flip_horizontal(&blocks(120, 168, 9));
        let img = on_table(&other, SEEN, (300, 300));
        assert!(found_in(&img, vec![120.0]).iter().all(|f| f.uncertain));
    }
}
