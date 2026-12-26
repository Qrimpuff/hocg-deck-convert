//! Recognition of a card held in front of a camera, in a frame: the cards it looks like most,
//! frame after frame.
//!
//! The card is where the frame is, more or less (a hand moves): the frame is moved onto the sides
//! of the card, and compared with the illustrations as a whole card and by its artwork (see
//! [`crate::matcher`]). A smaller card is looked for anywhere in the frame. The last frames are
//! averaged, so the guesses don't jump from frame to frame.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use image::RgbImage;

use crate::Library;
use crate::crop::{Colors, INSIDE, MARGIN, Mask, SQUARES};
use crate::edges::{Edges, hypotheses};
use crate::hash;
use crate::integral::Integral;
use crate::matcher::{ACCEPT, ART_ACCEPT, Found, Matcher, SAME_LAYOUT};
use crate::photo::Networks;
use crate::placer::AROUND;
use crate::quad::Quad;
use crate::reader::{Scores, Told};
use crate::rect::{CARD_RATIO, Rect};

/// The frames averaged.
const FRAMES: usize = 5;
/// Weights of the last frames, the latest first: recent frames count more, so a new card
/// overtakes the previous one as soon as it is confirmed, while a single noisy frame doesn't.
const WEIGHTS: [f32; FRAMES] = [5.0, 4.0, 3.0, 2.0, 1.0];
/// The score of a card in a frame it is not in the guesses of.
const ABSENT: f32 = 2.0;
/// Where the card is also looked for when it is not found on the frame: moved (by the size of
/// the frame), and smaller or larger.
const OFF: [(f32, f32, f32); 8] = [
    (0.0, -0.05, 0.95),
    (0.0, 0.05, 0.95),
    (-0.05, 0.0, 0.95),
    (0.05, 0.0, 0.95),
    (-0.04, -0.05, 1.05),
    (0.04, -0.05, 1.05),
    (-0.04, 0.05, 1.05),
    (0.04, 0.05, 1.05),
];
/// Where the card is also looked for when it is not found there either: farther.
const FAR: [(f32, f32, f32); 10] = [
    (0.1, 0.0, 1.0),
    (-0.1, 0.0, 1.0),
    (0.0, 0.1, 1.0),
    (0.0, -0.1, 1.0),
    (0.0, 0.0, 0.85),
    (0.0, 0.0, 1.18),
    (0.07, 0.07, 0.9),
    (-0.07, -0.07, 0.9),
    (0.07, -0.07, 1.1),
    (-0.07, 0.07, 1.1),
];
/// The cards looked for anywhere in the frame are at least this tall, by the frame (a third of
/// it).
const SMALLEST: f32 = 0.577;
/// A card found this close (by how far a card may be) is not looked for elsewhere.
const GOOD: f32 = 0.75;
/// How far out of the frame a card found may be, by the height of the frame.
const OUT: f32 = 0.2;
/// How far from the middle of the frame the middle of a card found may be, by half the frame
/// (a card a third of the frame in a corner is at 0.42; a card beside it, mostly out, farther).
const CENTER: f32 = 0.6;
/// The rectangles on edges in the frame tried, the best first.
const HYPOTHESES: usize = 6;
/// The heights of the cards looked for in a grid over the frame (3 x 3 places), by the frame.
const GRID: [f32; 2] = [0.8, 0.62];
/// How much the farther of the whole card and the artwork counts.
const FARTHER: f32 = 0.15;
/// The guesses kept of a frame, to average.
const KEPT: usize = 20;
/// The latest frames the best guess must be found in by the matcher (as it finds the cards of
/// photos) to be sure.
const SURE_FRAMES: usize = 2;
/// Maximum averaged score penalty tolerated to prefer a more common printing of the same layout
/// (scaled down at low scores, matching [`crate::matcher::common_margin`]).
const COMMON_SCORE: f32 = 0.10;
/// Iterative corner-placement tries for the placer network, stopping early when corners move less
/// than `PLACER_FAR` card widths.
const PLACER_TRIES: usize = 2;
const PLACER_FAR: f32 = 0.1;
/// Minimum reader confidence (`Told::chance`) and log-likelihood margin (`Told::margin`) to accept
/// a network match as sure in live camera. Stricter than photo's `0.85` because live camera has no
/// finder mask confirming that a card is present; at `chance >= 0.996` (`logit >= 5.52`),
/// `Reader::tell` mathematically requires both a wide margin (`>= 6.5`, ~665x over #2) and a score
/// strictly above the "not a card" baseline (`best - none >= +2.2`).
const NET_SURE: f32 = 0.996;
const NET_MARGIN: f32 = 6.5;
/// Minimum reader confidence (`Told::chance`) to surface unconfirmed guesses from the network.
const NET_SHOWN: f32 = 0.45;
/// Minimum fraction of the placed card interior that must lie inside the captured frame.
const NET_MIN_SEEN: f32 = 0.45;
/// If placer's upside-down logit has magnitude below this and the first orientation wasn't sure,
/// also check the opposite orientation.
const FLIP_UNCERTAIN: f32 = 2.0;

#[inline]
fn is_net_sure(told: Told) -> bool {
    told.chance >= NET_SURE && told.margin >= NET_MARGIN
}

/// Score tolerance for preferring a more common printing of the same layout at a given best score.
#[inline]
fn common_score_margin(score: f32) -> f32 {
    (score * 0.25).min(COMMON_SCORE)
}

/// A card the one in the frame may be.
#[derive(Debug, Clone, PartialEq)]
pub struct Guess {
    pub card_number: String,
    pub illustration_idx: usize,
    /// how far it is, averaged over the last frames: 0 is the same, 1 is as far as a card found
    /// in a photo can be
    pub score: f32,
    /// it is the card, as sure as the cards found in photos
    pub sure: bool,
}

/// The closest entries of a frame: (entry index, score), closest first.
type Frame = Vec<(usize, f32)>;

/// Where a card was found in the last frame, and whether it was upside down (180 degrees).
#[derive(Debug, Clone, Copy)]
enum Last {
    Hash { rect: Rect, upside_down: bool },
    Net { quad: Quad, upside_down: bool },
}

/// The recognition of the card in a frame, frame after frame.
pub struct Lens {
    matcher: Arc<Matcher>,
    nets: Option<Arc<Networks>>,
    /// the guesses of the last frames, the latest first
    frames: VecDeque<Frame>,
    /// the entries found by the matcher or reader in the last frames (if not uncertain), the
    /// latest first
    found: VecDeque<Option<usize>>,
    /// where the card was found in the last frame: looked at first (a card held still is
    /// found there right away)
    last: Option<Last>,
}

impl Lens {
    /// Creates a lens reusing precomputed card hashes and lookup tables (and networks, if loaded).
    pub fn with_library(library: Library) -> Self {
        Self {
            matcher: library.matcher,
            nets: library.nets,
            frames: VecDeque::new(),
            found: VecDeque::new(),
            last: None,
        }
    }

    /// Upgrades (or replaces) the library used by this lens, e.g. once the neural networks finish
    /// loading in the background. Preserves frame history when the hash matcher is unchanged.
    pub fn set_library(&mut self, library: Library) {
        if !Arc::ptr_eq(&self.matcher, &library.matcher) {
            self.clear();
            self.matcher = library.matcher;
        }
        self.nets = library.nets;
    }

    /// Whether this lens has the neural networks ready to fall back on when hashes are unsure.
    pub fn has_networks(&self) -> bool {
        self.nets.is_some()
    }

    /// Forgets the last frames (e.g. once a card is added, for the next one).
    pub fn clear(&mut self) {
        self.frames.clear();
        self.found.clear();
        self.last = None;
    }

    /// Looks at a frame: `picture` is around the frame, and `frame` is where the card should be
    /// in it (left, top, width, height, in pixels). Returns the `n` cards it looks like most,
    /// the closest first.
    pub fn look(&mut self, picture: &RgbImage, frame: [f32; 4], n: usize) -> Vec<Guess> {
        let (guesses, found, last) = self.frame(picture, frame);
        self.last = last;
        self.frames.push_front(guesses);
        self.frames.truncate(FRAMES);
        self.found.push_front(found);
        self.found.truncate(FRAMES);
        self.guesses(n)
    }

    /// The guesses of a frame, the entry found in it by the matcher if not uncertain, and where
    /// a card was found.
    fn frame(
        &self,
        picture: &RgbImage,
        frame_box: [f32; 4],
    ) -> (Frame, Option<usize>, Option<Last>) {
        let [x, y, w, h] = frame_box;
        let (pw, ph) = (picture.width() as f32, picture.height() as f32);
        let flip_rect = |r: Rect| Rect {
            x: pw - r.x - r.w,
            y: ph - r.y - r.h,
            w: r.w,
            h: r.h,
            a: r.a,
        };
        let flipped_box = [pw - x - w, ph - y - h, w, h];
        let m = &self.matcher;
        let img = Integral::new(picture);
        // (lazy: built only when checking upside-down cards, never for upright Stage 0/1 hits)
        let mut flipped_img: Option<Integral> = None;
        let frame = Rect::upright(x, y, w, h);
        // (only once needed: not for a card found where it was)
        let mut edges: Option<Edges> = None;
        let mut snapped = None;
        // the card, found as in photos, how close it is (by how far a card may be), and whether
        // it was upside down: where it was, on the sides found or the frame, off the frame a bit
        // then farther, then anywhere in the frame smaller (on edges, then in a grid over the
        // frame); a borderline match is checked against the next places (e.g. a rectangle a bit
        // larger than the card may match another printing of it, with a frame around a smaller
        // artwork)
        let mut found: Option<(Found, f32, bool)> = None;
        let mut on_edges = None;
        let is_good = |found: &Option<(Found, f32, bool)>| {
            found
                .as_ref()
                .is_some_and(|(f, close, _)| !f.uncertain && *close < GOOD)
        };
        let prefer_flipped = match self.last {
            Some(Last::Hash { upside_down, .. } | Last::Net { upside_down, .. }) => upside_down,
            None => false,
        };
        let orientations = if prefer_flipped {
            [true, false]
        } else {
            [false, true]
        };
        let off = |off: &[(f32, f32, f32)]| -> Vec<Rect> {
            off.iter()
                .map(|&(dx, dy, s)| {
                    let (fw, fh) = (w * s, h * s);
                    let (cx, cy) = (x + w / 2.0 + dx * w, y + h / 2.0 + dy * h);
                    Rect::upright(cx - fw / 2.0, cy - fh / 2.0, fw, fh)
                })
                .collect()
        };
        let try_rect = |r: Rect,
                        upside_down: bool,
                        flipped_img: &mut Option<Integral>,
                        found: &mut Option<(Found, f32, bool)>| {
            let (target_img, target_box) = if upside_down {
                let fimg = flipped_img
                    .get_or_insert_with(|| Integral::new(&image::imageops::rotate180(picture)));
                (&*fimg, flipped_box)
            } else {
                (&img, frame_box)
            };
            if let Some((f, close)) = card(m, target_img, r) {
                let closer = found
                    .as_ref()
                    .is_none_or(|(b, b_close, _)| (f.uncertain, close) < (b.uncertain, *b_close));
                if in_frame(&f.rect, target_box) && closer {
                    *found = Some((f, close, upside_down));
                }
            }
        };
        let mut colors: Option<Colors> = None;
        let mut net_best: Option<NetResult> = None;
        for place in 0..6 {
            if is_good(&found) {
                break;
            }
            if place == 0 {
                if let Some(Last::Hash { rect, upside_down }) = self.last {
                    try_rect(rect, upside_down, &mut flipped_img, &mut found);
                }
                continue;
            }
            let rects = match place {
                1 => {
                    // (a few times: a side may be farther than a snap reaches)
                    let edges = edges.get_or_insert_with(|| Edges::new(picture));
                    let sides = edges.snap(&edges.snap(&edges.snap(&frame)));
                    snapped = Some(sides);
                    vec![sides, frame]
                }
                2 => {
                    // If the previous frame was matched by the networks (e.g. a tilted or foil
                    // card held steady), try placer+reader at its quad right after Stage 1 hashes
                    // so we confirm frame 2 fast without burning hash stages 2..5.
                    if let Some(nets) = self.nets.as_deref()
                        && let Some(Last::Net { quad, upside_down }) = self.last
                        && !found.as_ref().is_some_and(|(f, _, _)| !f.uncertain)
                    {
                        let cols = colors.get_or_insert_with(|| Colors::new(picture));
                        if let Some(res) =
                            net_try(nets, cols, (pw, ph), frame_box, quad, Some(upside_down))
                        {
                            if is_net_sure(res.told) {
                                let kept = net_frame(&res.scores, res.told);
                                return (
                                    kept,
                                    Some(res.told.entry),
                                    Some(Last::Net {
                                        quad: res.quad,
                                        upside_down: res.upside_down,
                                    }),
                                );
                            }
                            net_best = Some(res);
                        }
                    }
                    off(&OFF)
                }
                3 => off(&FAR),
                4 => {
                    let edges = edges.get_or_insert_with(|| Edges::new(picture));
                    let likely = |r: &Rect| {
                        let (cx, cy) = r.at(0.0, 0.0);
                        frame.contains(cx, cy) && (SMALLEST * 0.9 * h..=1.15 * h).contains(&r.h)
                    };
                    let rects: Vec<Rect> = hypotheses(picture, edges, &[0.0], &[])
                        .into_iter()
                        .map(|(_, r)| r)
                        .filter(likely)
                        .take(HYPOTHESES)
                        .collect();
                    on_edges = rects.first().copied();
                    rects
                }
                _ => GRID
                    .iter()
                    .flat_map(|&k| {
                        let (cw, ch) = (w * k, h * k);
                        (0..9).map(move |i| {
                            let (u, v) = ((i % 3) as f32 / 2.0, (i / 3) as f32 / 2.0);
                            Rect::upright(x + (w - cw) * u, y + (h - ch) * v, cw, ch)
                        })
                    })
                    .collect(),
            };
            for upside_down in orientations {
                if is_good(&found) {
                    break;
                }
                for &r in &rects {
                    let r = if upside_down { flip_rect(r) } else { r };
                    try_rect(r, upside_down, &mut flipped_img, &mut found);
                    if is_good(&found) {
                        break;
                    }
                }
            }
        }
        let entries = &m.index.entries;
        #[cfg(test)]
        if std::env::var("LENS_DEBUG").is_ok() {
            println!(
                "found {:?} on edges {on_edges:?}",
                found.as_ref().map(|(f, _, upside_down)| (
                    f.rect,
                    &entries[f.entry].card_number,
                    entries[f.entry].illustration_idx,
                    f.dist,
                    f.uncertain,
                    *upside_down
                ))
            );
        }
        let hash_sure = found
            .as_ref()
            .filter(|(f, _, _)| !f.uncertain)
            .map(|(f, _, _)| f.entry);
        // Only run the neural networks when hashes did not get a sure match.
        if hash_sure.is_none()
            && let Some(nets) = self.nets.as_deref()
        {
            let cols = colors.get_or_insert_with(|| Colors::new(picture));
            // Only try `on_edges` as a second start when it's meaningfully smaller/shifted from
            // `frame` (avoids burning extra CNN passes on empty frames).
            let second_start = on_edges.filter(|r| {
                let (cx, cy) = r.at(0.0, 0.0);
                let (fx, fy) = frame.at(0.0, 0.0);
                r.h < h * 0.85 || (cx - fx).hypot(cy - fy) > w * 0.15
            });
            for rect in [Some(frame), second_start].into_iter().flatten() {
                if let Some(res) =
                    net_try(nets, cols, (pw, ph), frame_box, Quad::of_rect(&rect), None)
                    && net_best
                        .as_ref()
                        .is_none_or(|b| res.told.chance > b.told.chance)
                {
                    net_best = Some(res);
                }
                if net_best.as_ref().is_some_and(|r| is_net_sure(r.told)) {
                    break;
                }
            }
            if let Some(res) = net_best.as_ref()
                && is_net_sure(res.told)
            {
                let kept = net_frame(&res.scores, res.told);
                return (
                    kept,
                    Some(res.told.entry),
                    Some(Last::Net {
                        quad: res.quad,
                        upside_down: res.upside_down,
                    }),
                );
            }
        }
        // the guesses: on the card found (in its orientation), or else on the sides found and the
        // likeliest card on edges (both upright and upside down)
        let last = match (&found, &net_best) {
            (Some((f, _, upside_down)), _) => Some(Last::Hash {
                rect: f.rect,
                upside_down: *upside_down,
            }),
            (None, Some(res)) if res.told.chance >= NET_SHOWN => Some(Last::Net {
                quad: res.quad,
                upside_down: res.upside_down,
            }),
            _ => None,
        };
        let hashes: Vec<_> = match &found {
            Some((f, _, upside_down)) => {
                let target_img = if *upside_down {
                    flipped_img
                        .get_or_insert_with(|| Integral::new(&image::imageops::rotate180(picture)))
                } else {
                    &img
                };
                vec![(m.hash(target_img, &f.rect), m.art_hash(target_img, &f.rect))]
            }
            None => {
                let fimg = flipped_img
                    .get_or_insert_with(|| Integral::new(&image::imageops::rotate180(picture)));
                [snapped, on_edges]
                    .into_iter()
                    .flatten()
                    .flat_map(|r| {
                        let fr = flip_rect(r);
                        [
                            (m.hash(&img, &r), m.art_hash(&img, &r)),
                            (m.hash(fimg, &fr), m.art_hash(fimg, &fr)),
                        ]
                    })
                    .collect()
            }
        };
        let sure = hash_sure;
        let mut kept: Frame = Vec::with_capacity(KEPT + 1);
        let mut worst = f32::MAX;
        for (i, e) in entries.iter().enumerate() {
            let mut best = f32::MAX;
            for (card_hash, art) in &hashes {
                let card = hash::dist(card_hash, &e.hash) as f32 / ACCEPT as f32;
                let art = match (art, &e.art) {
                    (Some(a), Some(b)) => a.dist(b) as f32 / ART_ACCEPT as f32,
                    _ => f32::MAX,
                };
                // (the closer of the two, the other telling apart the cards of an artwork, e.g.
                // the colors of a cheer, or the rarities of a card)
                let score = card.min(art) + FARTHER * card.max(art).min(ABSENT);
                best = best.min(score);
            }
            if best < worst || kept.len() < KEPT {
                let pos = kept.partition_point(|&(_, s)| s <= best);
                kept.insert(pos, (i, best));
                if kept.len() > KEPT {
                    kept.pop();
                }
                if kept.len() == KEPT {
                    worst = kept[KEPT - 1].1;
                }
            }
        }
        if let Some(res) = net_best
            && res.told.chance >= NET_SHOWN
        {
            let net_kept = net_frame(&res.scores, res.told);
            kept = merge_frames(kept, net_kept);
        }
        (kept, sure, last)
    }

    /// The `n` best guesses of the last frames, by printing (the rarities of a card may look
    /// alike).
    fn guesses(&self, n: usize) -> Vec<Guess> {
        if self.frames.is_empty() {
            return vec![];
        }
        let total_weight: f32 = WEIGHTS.iter().take(self.frames.len()).sum();
        let mut deltas: HashMap<usize, f32> = HashMap::new();
        for (frame, &weight) in self.frames.iter().zip(&WEIGHTS) {
            for &(entry, score) in frame {
                *deltas.entry(entry).or_default() += weight * (score - ABSENT);
            }
        }
        let mut pool: Vec<(f32, usize)> = deltas
            .into_iter()
            .map(|(entry, delta)| (ABSENT + delta / total_weight, entry))
            .collect();
        pool.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let entries = &self.matcher.index.entries;
        let mut guesses: Vec<(f32, usize)> = Vec::with_capacity(n.min(pool.len()));
        while guesses.len() < n && !pool.is_empty() {
            let (best_score, best_entry) = pool[0];
            let best_hash = &entries[best_entry].hash;
            let limit = best_score + common_score_margin(best_score);
            let pick = pool
                .iter()
                .enumerate()
                .take_while(|(_, (score, _))| *score <= limit)
                .filter(|(_, (_, e))| hash::dist(&entries[*e].hash, best_hash) <= SAME_LAYOUT)
                .min_by(|(_, (sa, ea)), (_, (sb, eb))| {
                    entries[*ea]
                        .rarity
                        .cmp(&entries[*eb].rarity)
                        .then_with(|| sa.total_cmp(sb))
                        .then_with(|| {
                            entries[*ea]
                                .illustration_idx
                                .cmp(&entries[*eb].illustration_idx)
                        })
                })
                .map_or(0, |(idx, _)| idx);
            guesses.push(pool.remove(pick));
        }
        let same_art = |a: usize, b: usize| {
            a == b
                || (entries[a].card_number == entries[b].card_number
                    && (hash::dist(&entries[a].hash, &entries[b].hash) <= ACCEPT
                        || match (entries[a].art, entries[b].art) {
                            (Some(ha), Some(hb)) => ha.dist(&hb) <= ART_ACCEPT,
                            _ => false,
                        }))
        };
        let is_sure = |entry: usize| {
            self.found.len() >= SURE_FRAMES
                && self
                    .found
                    .iter()
                    .take(SURE_FRAMES)
                    .all(|f| f.is_some_and(|e| same_art(e, entry)))
        };
        guesses
            .into_iter()
            .enumerate()
            .map(|(i, (score, entry))| {
                let e = &entries[entry];
                Guess {
                    card_number: e.card_number.clone(),
                    illustration_idx: e.illustration_idx,
                    score,
                    sure: i == 0 && is_sure(entry),
                }
            })
            .collect()
    }
}

/// Result of placing and reading a card with the neural networks.
struct NetResult {
    quad: Quad,
    upside_down: bool,
    scores: Scores,
    told: Told,
}

/// Mask of the card interior (`(u, v) in 0..1`) that lies inside the picture `(pw, ph)`.
fn quad_mask(quad: &Quad, (pw, ph): (f32, f32), margin: f32) -> Mask {
    let places = quad.places();
    let (w, h) = SQUARES;
    let tall = 2.0 * margin * CARD_RATIO;
    std::array::from_fn(|i| {
        let u = ((i % w) as f32 + 0.5) / w as f32 * (1.0 + 2.0 * margin) - margin;
        let v = ((i / w) as f32 + 0.5) / h as f32 * (1.0 + tall) - tall / 2.0;
        if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
            return false;
        }
        let (x, y) = places.at(u, v);
        (0.0..pw).contains(&x) && (0.0..ph).contains(&y)
    })
}

/// Whether a quad placed by the network looks like a real card inside the frame (convex, right
/// proportions, not tiny noise or a neighbor card).
fn valid_quad(quad: &Quad, frame_box: [f32; 4]) -> bool {
    let [a, b, c, d] = quad.0;
    let cross = |p: (f32, f32), q: (f32, f32), r: (f32, f32)| {
        (q.0 - p.0) * (r.1 - q.1) - (q.1 - p.1) * (r.0 - q.0)
    };
    if cross(a, b, c) <= 0.0
        || cross(b, c, d) <= 0.0
        || cross(c, d, a) <= 0.0
        || cross(d, a, b) <= 0.0
    {
        return false;
    }
    let far = |p: (f32, f32), q: (f32, f32)| (p.0 - q.0).hypot(p.1 - q.1);
    let (top, right, bottom, left) = (far(a, b), far(b, c), far(c, d), far(d, a));
    if top.min(bottom) < 0.4 * top.max(bottom) || left.min(right) < 0.4 * left.max(right) {
        return false;
    }
    let r = quad.rect();
    let fh = frame_box[3];
    let ratio = r.w / r.h.max(1.0);
    in_frame(&r, frame_box)
        && (SMALLEST * 0.85 * fh..=1.35 * fh).contains(&r.h)
        && (0.45..=1.05).contains(&ratio)
}

/// Places a card from `start` with `placer` and reads it with `reader`.
fn net_try(
    nets: &Networks,
    colors: &Colors,
    size: (f32, f32),
    frame_box: [f32; 4],
    start: Quad,
    hint_upside_down: Option<bool>,
) -> Option<NetResult> {
    let mut quad = start;
    let mut ud_logit = 0.0f32;
    for _ in 0..PLACER_TRIES {
        let around = quad_mask(&quad, size, AROUND);
        let cut = colors.cut(&quad, AROUND);
        let (next, ud) = nets.placer.place(&cut, &around, &quad);
        let away = next
            .0
            .iter()
            .zip(&quad.0)
            .map(|(a, b)| (a.0 - b.0).hypot(a.1 - b.1))
            .fold(0.0, f32::max);
        let w = quad.rect().w.max(1.0);
        quad = next;
        ud_logit = ud;
        if away <= PLACER_FAR * w {
            break;
        }
    }
    if !valid_quad(&quad, frame_box) {
        return None;
    }
    let mask = quad_mask(&quad, size, MARGIN);
    let seen = mask.iter().filter(|&&s| s).count() as f32 / INSIDE as f32;
    if seen < NET_MIN_SEEN {
        return None;
    }
    let cut = colors.cut(&quad, MARGIN);
    let first_ud = match hint_upside_down {
        Some(hint) if ud_logit.abs() < 0.5 => hint,
        _ => ud_logit > 0.0,
    };
    let mut scores = nets.reader.look(&cut, &mask, first_ud);
    let mut told = nets.reader.tell(&scores, seen);
    let mut used_ud = first_ud;
    if !is_net_sure(told) && ud_logit.abs() < FLIP_UNCERTAIN {
        let alt_scores = nets.reader.look(&cut, &mask, !first_ud);
        let alt_told = nets.reader.tell(&alt_scores, seen);
        if alt_told.chance > told.chance {
            scores = alt_scores;
            told = alt_told;
            used_ud = !first_ud;
        }
    }
    Some(NetResult {
        quad,
        upside_down: used_ud,
        scores,
        told,
    })
}

/// Converts reader log-scores into `Lens`'s distance-like `Frame` scale (0 = exact, < 1.3 = shown).
fn net_frame(scores: &Scores, told: Told) -> Frame {
    let best = scores.of[told.card];
    let base = if is_net_sure(told) {
        0.25 + 0.5 * (1.0 - told.chance)
    } else if told.chance >= NET_SHOWN {
        let t = ((told.chance - NET_SHOWN) / (NET_SURE - NET_SHOWN)).clamp(0.0, 1.0);
        1.25 - 0.60 * t
    } else {
        1.45
    };
    let mut kept: Frame = Vec::with_capacity(KEPT + 1);
    let mut worst = f32::MAX;
    for (card, &score) in scores.of.iter().enumerate() {
        if score == f32::MIN {
            continue;
        }
        let s = (base + (best - score).max(0.0) * 0.08).min(ABSENT);
        if s < worst || kept.len() < KEPT {
            let entry = scores.entries[card] as usize;
            let pos = kept.partition_point(|&(_, v)| v <= s);
            kept.insert(pos, (entry, s));
            if kept.len() > KEPT {
                kept.pop();
            }
            if kept.len() == KEPT {
                worst = kept[KEPT - 1].1;
            }
        }
    }
    kept
}

/// Merges two candidate lists, keeping the lower score for each entry and the top `KEPT` overall.
fn merge_frames(mut a: Frame, b: Frame) -> Frame {
    let mut by_entry: HashMap<usize, f32> = a.drain(..).collect();
    for (entry, score) in b {
        by_entry
            .entry(entry)
            .and_modify(|s| *s = s.min(score))
            .or_insert(score);
    }
    let mut merged: Frame = by_entry.into_iter().collect();
    merged.sort_by(|x, y| x.1.total_cmp(&y.1).then_with(|| x.0.cmp(&y.0)));
    merged.truncate(KEPT);
    merged
}

/// A card found must be in the frame (more or less): not another card beside it.
fn in_frame(r: &Rect, [x, y, w, h]: [f32; 4]) -> bool {
    let out = OUT * h;
    let (dx, dy) = (
        r.x + r.w / 2.0 - (x + w / 2.0),
        r.y + r.h / 2.0 - (y + h / 2.0),
    );
    r.x >= x - out
        && r.y >= y - out
        && r.x + r.w <= x + w + out
        && r.y + r.h <= y + h + out
        && dx.abs() <= CENTER * w / 2.0
        && dy.abs() <= CENTER * h / 2.0
}

/// The card on a rectangle, found as in photos, and how close it is (by how far a card may be).
fn card(m: &Matcher, img: &Integral, r: Rect) -> Option<(Found, f32)> {
    let by_card = m
        .try_rect(img, r, false)
        .map(|f| (f.dist as f32 / ACCEPT as f32, f));
    if let Some((close, f)) = &by_card
        && !f.uncertain
    {
        return Some((f.clone(), *close));
    }
    // `Matcher::try_art` stores whole-card distance in `Found::dist`, so compute the artwork
    // closeness directly on the matched rectangle.
    let by_art = m.try_art(img, r, false).map(|f| {
        let close = match (m.art_hash(img, &f.rect), &m.index.entries[f.entry].art) {
            (Some(a), Some(b)) => {
                let art = a.dist(b) as f32 / ART_ACCEPT as f32;
                // A very far whole-card hash (e.g. upside-down or heavy glare) shouldn't
                // short-circuit before checking tighter rectangles or the other orientation.
                if f.dist > 235 { art.max(GOOD) } else { art }
            }
            _ => f.dist as f32 / ACCEPT as f32,
        };
        (close, f)
    });
    match (by_art, by_card) {
        (Some((ac, af)), Some((cc, cf))) => {
            if (af.uncertain, ac) <= (cf.uncertain, cc) {
                Some((af, ac))
            } else {
                Some((cf, cc))
            }
        }
        (Some((c, f)), None) | (None, Some((c, f))) => Some((f, c)),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::art;
    use crate::hash::{Entry, HashIndex};
    use crate::rect::CARD_RATIO;
    use hocg_fan_sim_assets_model::{ArtHash, CardRarity, ImgHash};
    use image::imageops::{self, FilterType};

    fn test_hash(byte: u8, color: [u8; 3]) -> ImgHash {
        ImgHash::new(&[byte; 72], Some(color)).unwrap()
    }

    fn test_entry(
        card_number: &str,
        illustration_idx: usize,
        rarity: CardRarity,
        hash: ImgHash,
        art: Option<ArtHash>,
    ) -> Entry {
        Entry {
            card_number: card_number.into(),
            illustration_idx,
            rarity,
            hash,
            img_hash: String::new(),
            color: None,
            art,
            whole: None,
            max_amount: 4,
            is_main: true,
        }
    }

    fn test_index(entries: Vec<Entry>) -> HashIndex {
        let arts: Vec<(ArtHash, usize)> = entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| Some((e.art?, i)))
            .collect();
        let unique_arts = arts.iter().map(|&(a, _)| a).collect();
        HashIndex {
            entries,
            arts,
            unique_arts,
        }
    }

    fn test_lens(entries: Vec<Entry>) -> Lens {
        Lens {
            matcher: Arc::new(Matcher::new(test_index(entries))),
            nets: None,
            frames: VecDeque::new(),
            found: VecDeque::new(),
            last: None,
        }
    }

    #[test]
    fn in_frame_checks_edges_and_center() {
        let frame = [50.0, 50.0, 229.0, 320.0];
        // exact frame
        assert!(in_frame(&Rect::upright(50.0, 50.0, 229.0, 320.0), frame));
        // slightly larger card sticking out by 15% of frame height (within OUT = 0.2)
        assert!(in_frame(&Rect::upright(20.0, 10.0, 289.0, 400.0), frame));
        // too far past edge (25% of height > OUT = 0.2)
        assert!(!in_frame(&Rect::upright(50.0, -30.0, 229.0, 320.0), frame));
        // small card (~1/3 area) in a corner of the frame (center offset ~0.42 <= CENTER = 0.6)
        let (sw, sh) = (229.0 * SMALLEST, 320.0 * SMALLEST);
        assert!(in_frame(&Rect::upright(50.0, 50.0, sw, sh), frame));
        // neighbor card pushed to the side (center offset > 0.6 of half-frame)
        assert!(!in_frame(&Rect::upright(170.0, 50.0, sw, sh), frame));
    }

    #[test]
    fn recency_weighting_and_sure_transitions() {
        // Card A (entry 0), Card B (entry 1), Card C base (entry 2), Card C same-art SR (entry 3),
        // Card C alt-art SEC (entry 4)
        let mut lens = test_lens(vec![
            test_entry(
                "hBP01-001",
                0,
                CardRarity::Common,
                test_hash(0x00, [10, 10, 10]),
                None,
            ),
            test_entry(
                "hBP01-002",
                0,
                CardRarity::Common,
                test_hash(0xff, [240, 240, 240]),
                None,
            ),
            test_entry(
                "hBP01-003",
                0,
                CardRarity::Common,
                test_hash(0x0f, [100, 100, 100]),
                None,
            ),
            test_entry(
                "hBP01-003",
                1,
                CardRarity::Special,
                test_hash(0x0f, [105, 105, 105]),
                None,
            ),
            test_entry(
                "hBP01-003",
                2,
                CardRarity::Secret,
                test_hash(0xf0, [200, 50, 50]),
                None,
            ),
        ]);

        let push = |lens: &mut Lens, frame: Frame, found: Option<usize>| {
            lens.frames.push_front(frame);
            lens.frames.truncate(FRAMES);
            lens.found.push_front(found);
            lens.found.truncate(FRAMES);
            lens.guesses(3)
        };

        // 5 steady frames of Card A -> sure
        for _ in 0..5 {
            push(&mut lens, vec![(0, 0.85)], Some(0));
        }
        let g = lens.guesses(3);
        assert_eq!(g[0].card_number, "hBP01-001");
        assert!(g[0].sure);

        // 1 noisy frame of Card B -> Card A stays #1 (no flicker), not sure
        let g = push(&mut lens, vec![(1, 0.85)], Some(1));
        assert_eq!(g[0].card_number, "hBP01-001");
        assert!(!g[0].sure);

        // 2nd confirmed frame of Card B -> Card B immediately overtakes and is sure
        let g = push(&mut lens, vec![(1, 0.85)], Some(1));
        assert_eq!(g[0].card_number, "hBP01-002");
        assert!(g[0].sure);

        // Same card number, DIFFERENT artwork (entry 2 -> entry 4): 1 frame of alt-art is NOT sure
        lens.clear();
        push(&mut lens, vec![(2, 0.7)], Some(2));
        push(&mut lens, vec![(2, 0.7)], Some(2));
        let g = push(&mut lens, vec![(4, 0.2)], Some(4));
        assert!(!g[0].sure);
        let g = push(&mut lens, vec![(4, 0.2)], Some(4));
        assert_eq!(
            (g[0].card_number.as_str(), g[0].illustration_idx, g[0].sure),
            ("hBP01-003", 2, true)
        );

        // Same card number, SAME artwork (entry 2 & entry 3): alternating printings still confirm
        lens.clear();
        push(&mut lens, vec![(2, 0.6), (3, 0.65)], Some(2));
        let g = push(&mut lens, vec![(3, 0.6), (2, 0.65)], Some(3));
        assert_eq!(g[0].card_number, "hBP01-003");
        assert!(g[0].sure);

        // clear() forgets history
        lens.clear();
        assert!(lens.guesses(3).is_empty());
    }

    #[test]
    fn try_art_closeness_can_trigger_early_exit() {
        // Textured synthetic card image so ArtHash activity passes ART_MIN_ACTIVE / ART_MIN_MAG
        let card_img = RgbImage::from_fn(229, 320, |x, y| {
            let a = (((x as f32 * 0.19).sin() + (y as f32 * 0.13).cos()) * 60.0 + 128.0) as u8;
            let b = (((x as f32 * 0.07 - y as f32 * 0.11).sin()) * 90.0 + 128.0) as u8;
            let c = (((x + y * 2) % 97) * 2) as u8;
            image::Rgb([a, b, c])
        });
        let img = Integral::new(&card_img);
        let rect = Rect::upright(0.0, 0.0, 229.0, 320.0);
        // Far competitor artwork so try_art's ART_MARGIN check passes
        let other_img = RgbImage::from_fn(229, 320, |x, y| {
            let v = (((x as f32 * 0.31 - y as f32 * 0.27).cos()) * 110.0 + 128.0) as u8;
            image::Rgb([v, 255 - v, v / 2])
        });
        let (other_art, _) = art::hash(&Integral::new(&other_img), &rect);
        let exact_card_hash = Matcher::new(test_index(vec![])).hash(&img, &rect);
        let entry_art = ArtHash::of_image(229, 320, card_img.as_raw());
        let matcher = Matcher::new(test_index(vec![
            test_entry(
                "TEST-001",
                0,
                CardRarity::Common,
                exact_card_hash,
                Some(entry_art),
            ),
            test_entry(
                "TEST-002",
                0,
                CardRarity::Common,
                test_hash(0xaa, [255, 0, 255]),
                Some(other_art),
            ),
        ]));
        // Simulate bright white glare over the bottom text area (below the artwork window):
        // whole-card distance exceeds ACCEPT (so try_rect fails) while artwork edge orientations
        // stay intact for try_art.
        let glare_img = RgbImage::from_fn(229, 320, |x, y| {
            let [r, g, b] = card_img.get_pixel(x, y).0;
            if y > 195 {
                image::Rgb([255, 255, 255])
            } else {
                image::Rgb([r, g, b])
            }
        });
        let glare = Integral::new(&glare_img);
        assert!(matcher.try_rect(&glare, rect, false).is_none());
        let (found, close) = card(&matcher, &glare, rect).expect("try_art should match");
        assert_eq!(found.entry, 0);
        assert!(!found.uncertain);
        assert!(
            close < GOOD,
            "try_art match should trigger early exit (close={close}, GOOD={GOOD})"
        );
    }

    #[test]
    fn matches_upside_down_cards() {
        // Asymmetric card images (bright colorful top half, dark bottom half) so upright vs
        // upside-down hashes are far apart.
        let card_a = RgbImage::from_fn(229, 320, |x, y| {
            if y < 170 {
                let r = (((x as f32 * 0.17).sin() + (y as f32 * 0.11).cos()) * 60.0 + 180.0) as u8;
                let g = (((x as f32 * 0.09 - y as f32 * 0.13).sin()) * 60.0 + 120.0) as u8;
                let b = ((x * 3 + y * 5) % 200) as u8;
                image::Rgb([r, g, b])
            } else {
                let v = ((x + y) % 50) as u8;
                image::Rgb([v, v / 2, v + 10])
            }
        });
        let card_b = RgbImage::from_fn(229, 320, |x, y| {
            if y < 170 {
                let b = (((x as f32 * 0.23).cos() - (y as f32 * 0.15).sin()) * 60.0 + 180.0) as u8;
                let g = (((x as f32 * 0.14 + y as f32 * 0.08).cos()) * 60.0 + 150.0) as u8;
                let r = ((x * 7 + y * 2) % 140) as u8;
                image::Rgb([r, g, b])
            } else {
                let v = ((x * 2 + y) % 45) as u8;
                image::Rgb([v + 15, v, v / 2])
            }
        });
        let empty = Matcher::new(test_index(vec![]));
        let rect = Rect::upright(0.0, 0.0, 229.0, 320.0);
        let mut lens = test_lens(vec![
            test_entry(
                "OPP-001",
                0,
                CardRarity::Common,
                empty.hash(&Integral::new(&card_a), &rect),
                Some(ArtHash::of_image(229, 320, card_a.as_raw())),
            ),
            test_entry(
                "OWN-002",
                0,
                CardRarity::Common,
                empty.hash(&Integral::new(&card_b), &rect),
                Some(ArtHash::of_image(229, 320, card_b.as_raw())),
            ),
        ]);

        // Place card_a upside down inside a frame with margin, slightly shifted off-center
        let mut scene = RgbImage::from_pixel(325, 416, image::Rgb([30, 30, 35]));
        let flipped_a = imageops::rotate180(&card_a);
        imageops::overlay(&mut scene, &flipped_a, 54, 42);
        let frame_box = [48.0, 48.0, 229.0, 320.0];

        lens.look(&scene, frame_box, 3);
        let guesses = lens.look(&scene, frame_box, 3);
        assert_eq!(guesses[0].card_number, "OPP-001");
        assert!(guesses[0].sure);
        assert!(matches!(
            lens.last,
            Some(Last::Hash {
                upside_down: true,
                ..
            })
        ));

        // Transition back to an upright card smoothly
        let mut upright_scene = RgbImage::from_pixel(325, 416, image::Rgb([30, 30, 35]));
        imageops::overlay(&mut upright_scene, &card_b, 48, 48);
        lens.look(&upright_scene, frame_box, 3);
        let guesses = lens.look(&upright_scene, frame_box, 3);
        assert_eq!(guesses[0].card_number, "OWN-002");
        assert!(guesses[0].sure);
        assert!(matches!(
            lens.last,
            Some(Last::Hash {
                upside_down: false,
                ..
            })
        ));
    }

    #[test]
    fn prefers_more_common_same_layout_printing_when_close() {
        let base_hash = test_hash(0x0f, [100, 100, 100]);
        let mut s_bytes = [0x0fu8; 72];
        s_bytes[0] ^= 0xff; // 8-bit diff (well within SAME_LAYOUT = 80)
        let mut p_bytes = [0x0fu8; 72];
        p_bytes[1] ^= 0xff;
        p_bytes[2] ^= 0xff; // 16-bit diff (well within SAME_LAYOUT = 80)

        let mut lens = test_lens(vec![
            test_entry("hBP01-010", 0, CardRarity::Common, base_hash, None),
            test_entry(
                "hBP01-010",
                1,
                CardRarity::Special,
                ImgHash::new(&s_bytes, Some([102, 100, 100])).unwrap(),
                None,
            ),
            test_entry(
                "hBP01-010",
                2,
                CardRarity::Promo,
                ImgHash::new(&p_bytes, Some([104, 100, 100])).unwrap(),
                None,
            ),
        ]);

        // Promo and Special beat Common by small camera noise (0.30 / 0.32 vs 0.36):
        // common_score_margin(0.30) = 0.075, so Common (0.36 <= 0.375) wins #1, then Special, then Promo.
        for _ in 0..SURE_FRAMES {
            lens.frames
                .push_front(vec![(2, 0.30), (1, 0.32), (0, 0.36)]);
            lens.found.push_front(Some(0));
        }
        let g = lens.guesses(3);
        assert_eq!(
            g.iter().map(|x| x.illustration_idx).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        assert!(g[0].sure);

        // When Promo clearly beats Common beyond the margin (0.30 vs 0.45), Promo stays #1.
        lens.clear();
        for _ in 0..SURE_FRAMES {
            lens.frames.push_front(vec![(2, 0.30), (0, 0.45)]);
            lens.found.push_front(Some(2));
        }
        let g = lens.guesses(3);
        assert_eq!(g[0].illustration_idx, 2);
        assert!(g[0].sure);

        // On a crisp low-score frame (0.04 vs 0.08), scaled margin (0.01) keeps Promo #1.
        lens.clear();
        for _ in 0..SURE_FRAMES {
            lens.frames.push_front(vec![(2, 0.04), (0, 0.08)]);
            lens.found.push_front(Some(2));
        }
        let g = lens.guesses(3);
        assert_eq!(g[0].illustration_idx, 2);
    }

    #[test]
    fn preserves_full_art_parallel_over_standard_frame() {
        // Full-art SR differs from standard-frame RR by > SAME_LAYOUT (80) whole-card bits.
        let rr_hash = test_hash(0x00, [100, 100, 100]);
        let mut sr_bytes = [0x00u8; 72];
        for b in &mut sr_bytes[..15] {
            *b = 0xff; // 120-bit whole-card diff (> SAME_LAYOUT = 80)
        }
        let sr_hash = ImgHash::new(&sr_bytes, Some([100, 100, 100])).unwrap();
        assert!(hash::dist(&rr_hash, &sr_hash) > SAME_LAYOUT);

        let mut lens = test_lens(vec![
            test_entry("hBP02-033", 0, CardRarity::DoubleRare, rr_hash, None),
            test_entry("hBP02-033", 2, CardRarity::SpecialRare, sr_hash, None),
        ]);

        // Even when scores are nearly tied (0.35 vs 0.36), full-art SR is never downgraded to RR.
        for _ in 0..SURE_FRAMES {
            lens.frames.push_front(vec![(1, 0.35), (0, 0.36)]);
            lens.found.push_front(Some(1));
        }
        let g = lens.guesses(3);
        assert_eq!(g[0].illustration_idx, 2);
        assert!(g[0].sure);
    }

    #[test]
    fn valid_quad_accepts_tilted_card_and_rejects_degenerate_quads() {
        let frame = [50.0, 50.0, 229.0, 320.0];
        // Upright card in frame
        assert!(valid_quad(
            &Quad::of_rect(&Rect::upright(50.0, 50.0, 229.0, 320.0)),
            frame
        ));
        // 15-degree tilted card in frame
        assert!(valid_quad(
            &Quad::of_rect(&Rect {
                a: 15.0,
                ..Rect::upright(50.0, 50.0, 229.0, 320.0)
            }),
            frame
        ));
        // Self-intersecting / bow-tie quad
        assert!(!valid_quad(
            &Quad([(50.0, 50.0), (279.0, 370.0), (279.0, 50.0), (50.0, 370.0)]),
            frame
        ));
        // Tiny collapsed quad (smaller than SMALLEST * 0.85 * frame height)
        assert!(!valid_quad(
            &Quad::of_rect(&Rect::upright(120.0, 140.0, 60.0, 84.0)),
            frame
        ));
        // Wildly stretched non-card aspect ratio
        assert!(!valid_quad(
            &Quad::of_rect(&Rect::upright(50.0, 50.0, 300.0, 200.0)),
            frame
        ));
    }

    #[test]
    fn net_frame_maps_sure_and_empty_reader_scores() {
        let scores = Scores {
            of: vec![12.0, 4.0, 2.0],
            entries: vec![10, 20, 30],
        };
        let sure_told = Told {
            card: 0,
            entry: 10,
            chance: 0.998,
            margin: 8.0,
        };
        assert!(is_net_sure(sure_told));
        let frame = net_frame(&scores, sure_told);
        assert_eq!(frame[0].0, 10);
        assert!(frame[0].1 < 0.3);
        assert!(frame[1].1 > frame[0].1 + 0.5);

        // Low-chance (empty/noise) reader output stays above camera's SHOWN (1.3) cutoff.
        let empty_told = Told {
            card: 0,
            entry: 10,
            chance: 0.15,
            margin: 1.0,
        };
        assert!(!is_net_sure(empty_told));
        let frame = net_frame(&scores, empty_told);
        assert!(frame[0].1 > 1.3);
    }

    #[test]
    fn set_library_preserves_history_when_matcher_shared_and_clears_when_replaced() {
        use hocg_fan_sim_assets_model::CardsDatabase;
        use hocg_fan_sim_assets_model::recognition::RecognitionTable;

        let db = CardsDatabase::new();
        let lib1 = Library::with_recognition(&db, &RecognitionTable::default());
        let mut lens = Lens::with_library(lib1.clone());
        assert!(!lens.has_networks());
        lens.frames.push_front(vec![(0, 0.4)]);
        lens.found.push_front(Some(0));

        // Same Arc<Matcher> preserves frame history.
        lens.set_library(lib1);
        assert_eq!(lens.frames.len(), 1);

        // Distinct Library clears frame history to avoid stale entry indices.
        let lib2 = Library::with_recognition(&db, &RecognitionTable::default());
        lens.set_library(lib2);
        assert!(lens.frames.is_empty());
        assert!(lens.found.is_empty());
    }

    /// Looks at the cards found in the photos of folders, in frames a bit off them (as held in
    /// front of a camera), and prints how often the card is the best guess, or in the top 5:
    /// `LENS_DIRS=<folder>;<folder> HOCG_CARDS_JSON=<hocg_cards.json>
    /// HOCG_RECOGNITION=<hocg_recognition_v1.bin> cargo test -p hocg-deck-convert-picture
    /// --release lens_on_photos -- --ignored --nocapture`
    #[test]
    #[ignore = "needs photos, the card database, and published recognition hashes"]
    fn lens_on_photos() {
        use hocg_fan_sim_assets_model::CardsDatabase;
        use hocg_fan_sim_assets_model::recognition::RecognitionTable;

        let db: CardsDatabase = serde_json::from_reader(
            std::fs::File::open(std::env::var("HOCG_CARDS_JSON").unwrap()).unwrap(),
        )
        .unwrap();
        let rec_bytes = std::fs::read(std::env::var("HOCG_RECOGNITION").unwrap()).unwrap();
        let table = RecognitionTable::parse(&rec_bytes).unwrap();
        let mut library = Library::with_recognition(&db, &table);
        if let (Ok(net_path), Ok(code_path)) = (
            std::env::var("HOCG_NETWORKS"),
            std::env::var("HOCG_CARD_CODES"),
        ) {
            let nets = std::fs::read(net_path).unwrap();
            let codes_bytes = std::fs::read(code_path).unwrap();
            let codes =
                hocg_fan_sim_assets_model::card_codes::CardCodes::parse(&codes_bytes).unwrap();
            library = library.with_networks(&nets, &codes);
        }
        let mut lens = Lens::with_library(library.clone());
        // (dx, dy, scale) of the frame, by the size of the card: near, then far from the card
        let offsets = [
            (0.0, 0.0, 1.0),
            (0.05, 0.0, 1.0),
            (-0.04, 0.05, 1.0),
            (0.0, 0.0, 0.92),
            (0.0, 0.0, 1.08),
            (0.04, -0.05, 1.06),
            (0.1, 0.0, 1.0),
            (0.0, -0.1, 1.0),
            (-0.08, 0.08, 1.0),
            (0.0, 0.0, 0.82),
            (0.0, 0.0, 1.2),
            (0.08, 0.06, 0.86),
            (-0.07, -0.08, 1.15),
            // smaller cards anywhere in the frame (a third of it at least)
            (0.0, 0.0, 1.3),
            (0.14, -0.14, 1.3),
            (-0.14, 0.14, 1.3),
            (0.0, 0.0, 1.6),
            (0.28, 0.28, 1.6),
            (-0.28, -0.28, 1.6),
            (0.28, -0.28, 1.6),
        ];
        // (only the offsets from this one)
        let from: usize = std::env::var("LENS_FROM").map_or(0, |f| f.parse().unwrap());
        let to: usize = std::env::var("LENS_TO").map_or(offsets.len(), |t| t.parse().unwrap());
        // by rarity (of the card read in the photo): frames, top 1, sure and right
        let mut by_rarity: std::collections::BTreeMap<String, [usize; 3]> = Default::default();
        // by offset: frames, top 1, sure and right
        let mut by_offset = [[0; 3]; 20];
        let (mut total, mut top1, mut top5, mut sure, mut sure_wrong) = (0, 0, 0, 0, 0);
        let (mut empty, mut empty_sure) = (0, 0);
        let mut time = std::time::Duration::ZERO;
        let mut empty_time = std::time::Duration::ZERO;
        for dir in std::env::var("LENS_DIRS").unwrap().split(';') {
            // (or the files listed, where folders can't be listed, e.g. in node's WASI)
            let mut paths: Vec<std::path::PathBuf> = match std::env::var("LENS_FILES") {
                Ok(files) => files
                    .split(';')
                    .map(|f| format!("{dir}/{f}").into())
                    .collect(),
                Err(_) => std::fs::read_dir(dir)
                    .unwrap()
                    .map(|e| e.unwrap().path())
                    .collect(),
            };
            paths.sort();
            for path in paths {
                let Ok(picture) = image::open(&path) else {
                    continue;
                };
                let picture = picture.into_rgb8();
                let scale = (1600.0 / picture.width().max(picture.height()) as f32).min(1.0);
                let picture = imageops::resize(
                    &picture,
                    (picture.width() as f32 * scale) as u32,
                    (picture.height() as f32 * scale) as u32,
                    FilterType::Triangle,
                );
                let (pw, ph) = (picture.width() as f32, picture.height() as f32);
                let name = path.file_name().unwrap().to_string_lossy().to_string();
                // a frame held on a card: its middle and height, by the size of the picture
                if let Ok(at) = std::env::var("LENS_FRAME") {
                    let at: Vec<f32> = at.split(',').map(|v| v.parse().unwrap()).collect();
                    let fh = at[2] * ph;
                    let fw = fh * CARD_RATIO;
                    let (fx, fy) = (at[0] * pw - fw / 2.0, at[1] * ph - fh / 2.0);
                    let m = fh * 0.15;
                    let (x0, y0) = ((fx - m).max(0.0), (fy - m).max(0.0));
                    let (x1, y1) = ((fx + fw + m).min(pw), (fy + fh + m).min(ph));
                    let around = imageops::crop_imm(
                        &picture,
                        x0 as u32,
                        y0 as u32,
                        (x1 - x0) as u32,
                        (y1 - y0) as u32,
                    )
                    .to_image();
                    let k = 320.0 / fh;
                    let around = imageops::resize(
                        &around,
                        (around.width() as f32 * k) as u32,
                        (around.height() as f32 * k) as u32,
                        FilterType::Triangle,
                    );
                    let frame = [(fx - x0) * k, (fy - y0) * k, fw * k, fh * k];
                    lens.clear();
                    lens.look(&around, frame, 5);
                    if let Ok(want) = std::env::var("LENS_CARD") {
                        let m = &lens.matcher;
                        let img = Integral::new(&around);
                        let [x, y, w, h] = frame;
                        let r = Rect::upright(x, y, w, h);
                        let edges = Edges::new(&around);
                        let snapped = edges.snap(&edges.snap(&r));
                        for (what, r) in [("frame", r), ("snapped", snapped)] {
                            let card_hash = m.hash(&img, &r);
                            let art = m.art_hash(&img, &r);
                            for e in m.index.entries.iter().filter(|e| e.card_number == want) {
                                let art_d = match (&art, &e.art) {
                                    (Some(a), Some(b)) => Some(a.dist(b)),
                                    _ => None,
                                };
                                println!(
                                    "{what} {r:?}: {} {} card {} (accept {ACCEPT}) art {art_d:?} (accept {ART_ACCEPT})",
                                    e.card_number,
                                    e.illustration_idx,
                                    hash::dist(&card_hash, &e.hash)
                                );
                            }
                            println!(
                                "{what}: try_rect {:?}",
                                m.try_rect(&img, r, false)
                                    .map(|f| (f.dist, f.entry, f.uncertain))
                            );
                            println!(
                                "{what}: try_art {:?}",
                                m.try_art(&img, r, false)
                                    .map(|f| (f.dist, f.entry, f.uncertain))
                            );
                        }
                    }
                    for g in lens.look(&around, frame, 5) {
                        println!(
                            "{name} frame: {} {} {:.2} {}",
                            g.card_number, g.illustration_idx, g.score, g.sure
                        );
                    }
                    continue;
                }
                let mut reading = crate::Reading::with_library(picture.clone(), library.clone());
                while !reading.step() {}
                let cards = reading.cards().to_vec();
                if std::env::var("LENS_VERBOSE").is_ok() {
                    let list: Vec<_> = cards
                        .iter()
                        .map(|c| {
                            let unsure = if c.uncertain { "?" } else { "" };
                            format!("{}{unsure}", c.card_number)
                        })
                        .collect();
                    println!("{name} read: {}", list.join(", "));
                }
                // frames on no card (a card wide, in a grid over the picture): never sure
                if let Some(card) = cards.first() {
                    let [_, _, w, h] = card.rect;
                    let on_card = |fx: f32, fy: f32| {
                        cards.iter().any(|c| {
                            let [x, y, w, h] = c.rect;
                            fx < x + w && fx + w > x && fy < y + h && fy + h > y
                        })
                    };
                    let mut fy = 0.0;
                    while fy + h <= ph {
                        let mut fx = 0.0;
                        while fx + w <= pw {
                            if !on_card(fx, fy) {
                                let around = imageops::crop_imm(
                                    &picture, fx as u32, fy as u32, w as u32, h as u32,
                                )
                                .to_image();
                                lens.clear();
                                let frame = [0.0, 0.0, w, h];
                                let start = std::time::Instant::now();
                                lens.look(&around, frame, 5);
                                let guesses = lens.look(&around, frame, 5);
                                empty_time += start.elapsed() / 2;
                                empty += 1;
                                if guesses.first().is_some_and(|g| g.sure) {
                                    empty_sure += 1;
                                    println!(
                                        "{name} empty at {fx},{fy}: {}",
                                        guesses[0].card_number
                                    );
                                }
                            }
                            fx += w;
                        }
                        fy += h;
                    }
                }
                for card in cards {
                    if card.uncertain || card.angle.abs() > 4.0 {
                        continue;
                    }
                    let [x, y, w, h] = card.rect;
                    for (o, &(dx, dy, s)) in offsets.iter().enumerate().take(to).skip(from) {
                        let fh = h * s;
                        let fw = fh * CARD_RATIO;
                        let (cx, cy) = (x + w / 2.0 + dx * w, y + h / 2.0 + dy * h);
                        let (fx, fy) = (cx - fw / 2.0, cy - fh / 2.0);
                        // the picture around the frame, the frame 320 pixels tall
                        let m = fh * 0.15;
                        let (x0, y0) = ((fx - m).max(0.0), (fy - m).max(0.0));
                        let (x1, y1) = ((fx + fw + m).min(pw), (fy + fh + m).min(ph));
                        let around = imageops::crop_imm(
                            &picture,
                            x0 as u32,
                            y0 as u32,
                            (x1 - x0) as u32,
                            (y1 - y0) as u32,
                        )
                        .to_image();
                        let k = 320.0 / fh;
                        let around = imageops::resize(
                            &around,
                            (around.width() as f32 * k) as u32,
                            (around.height() as f32 * k) as u32,
                            FilterType::Triangle,
                        );
                        let frame = [(fx - x0) * k, (fy - y0) * k, fw * k, fh * k];
                        lens.clear();
                        let start = std::time::Instant::now();
                        lens.look(&around, frame, 5);
                        let guesses = lens.look(&around, frame, 5);
                        time += start.elapsed() / 2;
                        total += 1;
                        let first = guesses.first();
                        let right = first.is_some_and(|g| g.card_number == card.card_number);
                        top1 += right as usize;
                        top5 += guesses.iter().any(|g| g.card_number == card.card_number) as usize;
                        let rarity = db
                            .get(&card.card_number)
                            .and_then(|c| c.illustrations.get(card.illustration_idx))
                            .map_or("?".into(), |i| i.rarity.to_string());
                        let rare = by_rarity.entry(rarity).or_default();
                        rare[0] += 1;
                        rare[1] += right as usize;
                        rare[2] += (right && first.is_some_and(|g| g.sure)) as usize;
                        let group = &mut by_offset[o];
                        group[0] += 1;
                        group[1] += right as usize;
                        if first.is_some_and(|g| g.sure) {
                            sure += 1;
                            sure_wrong += !right as usize;
                            group[2] += right as usize;
                        }
                        if !right && std::env::var("LENS_VERBOSE").is_ok() {
                            let list: Vec<_> = guesses
                                .iter()
                                .map(|g| {
                                    let sure = if g.sure { "!" } else { "" };
                                    format!("{}{sure} {:.2}", g.card_number, g.score)
                                })
                                .collect();
                            println!(
                                "{name} {} ({dx},{dy},{s}): {}",
                                card.card_number,
                                list.join(", ")
                            );
                        }
                    }
                }
            }
        }
        println!(
            "{total} frames: top 1 {top1}, top 5 {top5}, sure {sure} ({sure_wrong} wrong), {:?} a \
             frame; {empty} empty frames, {empty_sure} sure, {:?} an empty frame",
            time / total.max(1) as u32,
            empty_time / empty.max(1) as u32
        );
        for (rarity, [frames, top1, sure]) in &by_rarity {
            println!("{rarity}: {frames} frames, top 1 {top1}, sure and right {sure}");
        }
        for (offset, [frames, top1, sure]) in offsets.iter().zip(by_offset) {
            println!("{offset:?}: {frames} frames, top 1 {top1}, sure and right {sure}");
        }
    }
}
