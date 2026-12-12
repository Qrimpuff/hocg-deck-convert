//! Recognition of a card held in front of a camera, in a frame: the cards it looks like most,
//! frame after frame.
//!
//! The card is where the frame is, more or less (a hand moves): the frame is moved onto the sides
//! of the card, and compared with the illustrations as a whole card and by its artwork (see
//! [`crate::matcher`]). A smaller card is looked for anywhere in the frame. The last frames are averaged, so the guesses don't
//! jump from frame to frame.

use std::collections::{HashMap, VecDeque};

use hocg_fan_sim_assets_model::CardsDatabase;
use image::RgbImage;

use crate::edges::{Edges, hypotheses};
use crate::hash::{self, HashIndex};
use crate::integral::Integral;
use crate::matcher::{ACCEPT, ART_ACCEPT, Found, Matcher};
use crate::rect::Rect;

/// The frames averaged.
const FRAMES: usize = 5;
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

/// A guess of a frame: (score, entry), by printing (card number, illustration).
type Frame = HashMap<(String, usize), (f32, usize)>;

/// The recognition of the card in a frame, frame after frame.
pub struct Lens {
    matcher: Matcher,
    /// the guesses of the last frames, the latest first
    frames: VecDeque<Frame>,
    /// the cards found by the matcher in the last frames (if not uncertain), the latest first
    found: VecDeque<Option<String>>,
    /// where the card was found in the last frame: looked at first (a card held still is
    /// found there right away)
    last: Option<Rect>,
}

impl Lens {
    pub fn new(db: &CardsDatabase) -> Self {
        Self {
            matcher: Matcher::new(HashIndex::new(db)),
            frames: VecDeque::new(),
            found: VecDeque::new(),
            last: None,
        }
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

    /// The guesses of a frame, the card found in it by the matcher if not uncertain, and where
    /// a card was found.
    fn frame(
        &self,
        picture: &RgbImage,
        [x, y, w, h]: [f32; 4],
    ) -> (Frame, Option<String>, Option<Rect>) {
        let m = &self.matcher;
        let img = Integral::new(picture);
        let frame = Rect::upright(x, y, w, h);
        // (only once needed: not for a card found where it was)
        let mut edges: Option<Edges> = None;
        let mut snapped = None;
        // a card found must be in the frame (more or less): not another card beside
        let out = OUT * h;
        let in_frame = |f: &Found| {
            let r = &f.rect;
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
        };
        // the card, found as in photos, and how close it is (by how far a card may be): where it
        // was, on the sides found or the frame, off the frame a bit then farther, then anywhere in the frame
        // smaller (on edges, then in a grid over the frame); a borderline match is checked
        // against the next places (e.g. a rectangle a bit larger than the card may match
        // another printing of it, with a frame around a smaller artwork)
        let mut found: Option<(Found, f32)> = None;
        let mut on_edges = None;
        let off = |off: &[(f32, f32, f32)]| -> Vec<Rect> {
            off.iter()
                .map(|&(dx, dy, s)| {
                    let (fw, fh) = (w * s, h * s);
                    let (cx, cy) = (x + w / 2.0 + dx * w, y + h / 2.0 + dy * h);
                    Rect::upright(cx - fw / 2.0, cy - fh / 2.0, fw, fh)
                })
                .collect()
        };
        for place in 0..6 {
            if found
                .as_ref()
                .is_some_and(|(f, close)| !f.uncertain && *close < GOOD)
            {
                break;
            }
            let rects = match place {
                0 => self.last.into_iter().collect(),
                1 => {
                    // (a few times: a side may be farther than a snap reaches)
                    let edges = edges.get_or_insert_with(|| Edges::new(picture));
                    let sides = edges.snap(&edges.snap(&edges.snap(&frame)));
                    snapped = Some(sides);
                    vec![sides, frame]
                }
                2 => off(&OFF),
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
            for (f, close) in rects.into_iter().filter_map(|r| card(m, &img, r)) {
                let closer = found
                    .as_ref()
                    .is_none_or(|(b, b_close)| (f.uncertain, close) < (b.uncertain, *b_close));
                if in_frame(&f) && closer {
                    found = Some((f, close));
                }
            }
        }
        let found = found.map(|(f, _)| f);
        let entries = &m.index.entries;
        #[cfg(test)]
        if std::env::var("LENS_DEBUG").is_ok() {
            println!(
                "found {:?} on edges {on_edges:?}",
                found.as_ref().map(|f| (
                    f.rect,
                    &entries[f.entry].card_number,
                    entries[f.entry].illustration_idx,
                    f.dist,
                    f.uncertain
                ))
            );
        }
        // the guesses: on the card found, or else on the sides found and the likeliest card on
        // edges
        let rects = match &found {
            Some(f) => vec![f.rect],
            None => [snapped, on_edges].into_iter().flatten().collect(),
        };
        let last = found.as_ref().map(|f| f.rect);
        let sure = found
            .filter(|f| !f.uncertain)
            .map(|f| entries[f.entry].card_number.clone());

        let hashes: Vec<_> = rects
            .iter()
            .map(|r| (m.hash(&img, r), m.art_hash(&img, r)))
            .collect();
        let mut guesses = Frame::new();
        for (i, e) in entries.iter().enumerate() {
            for (card_hash, art) in &hashes {
                let card = hash::dist(card_hash, &e.hash) as f32 / ACCEPT as f32;
                let art = match (art, &e.art) {
                    (Some(a), Some(b)) => a.dist(b) as f32 / ART_ACCEPT as f32,
                    _ => f32::MAX,
                };
                // (the closer of the two, the other telling apart the cards of an artwork, e.g.
                // the colors of a cheer, or the rarities of a card)
                let score = card.min(art) + FARTHER * card.max(art).min(ABSENT);
                let best = guesses
                    .entry((e.card_number.clone(), e.illustration_idx))
                    .or_insert((f32::MAX, i));
                if score < best.0 {
                    *best = (score, i);
                }
            }
        }
        let mut kept: Vec<_> = guesses.into_iter().collect();
        kept.sort_by(|a, b| a.1.0.total_cmp(&b.1.0));
        kept.truncate(KEPT);
        (kept.into_iter().collect(), sure, last)
    }

    /// The `n` best guesses of the last frames, by printing (the rarities of a card may look
    /// alike).
    fn guesses(&self, n: usize) -> Vec<Guess> {
        let mut sums: HashMap<(&str, usize), f32> = HashMap::new();
        for frame in &self.frames {
            for ((card_number, illustration_idx), &(score, _)) in frame {
                *sums.entry((card_number, *illustration_idx)).or_default() += score;
            }
        }
        let frames = self.frames.len() as f32;
        let mut guesses: Vec<(f32, (&str, usize))> = sums
            .into_iter()
            .map(|((card_number, illustration_idx), sum)| {
                let printing = (card_number.to_string(), illustration_idx);
                let absent = self
                    .frames
                    .iter()
                    .filter(|f| !f.contains_key(&printing))
                    .count() as f32;
                (
                    (sum + absent * ABSENT) / frames,
                    (card_number, illustration_idx),
                )
            })
            .collect();
        guesses.sort_by(|a, b| a.0.total_cmp(&b.0));
        guesses.truncate(n);
        let found_in = |card_number: &str| {
            self.found
                .iter()
                .take(SURE_FRAMES)
                .filter(|f| f.as_deref() == Some(card_number))
                .count()
        };
        guesses
            .into_iter()
            .enumerate()
            .map(|(i, (score, (card_number, illustration_idx)))| Guess {
                card_number: card_number.to_string(),
                illustration_idx,
                score,
                sure: i == 0 && found_in(card_number) == SURE_FRAMES,
            })
            .collect()
    }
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
    let by_art = m
        .try_art(img, r, false)
        .map(|f| (f.dist as f32 / ART_ACCEPT as f32, f));
    by_art.or(by_card).map(|(close, f)| (f, close))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rect::CARD_RATIO;
    use image::imageops::{self, FilterType};

    /// Looks at the cards found in the photos of folders, in frames a bit off them (as held in
    /// front of a camera), and prints how often the card is the best guess, or in the top 5:
    /// `LENS_DIRS=<folder>;<folder> HOCG_CARDS_JSON=<hocg_cards.json> cargo test -p
    /// hocg-deck-convert-picture --release lens_on_photos -- --ignored --nocapture`
    #[test]
    #[ignore = "needs photos and the card database"]
    fn lens_on_photos() {
        let db: CardsDatabase = serde_json::from_reader(
            std::fs::File::open(std::env::var("HOCG_CARDS_JSON").unwrap()).unwrap(),
        )
        .unwrap();
        let mut lens = Lens::new(&db);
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
                let cards = crate::read(&picture, &db);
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
