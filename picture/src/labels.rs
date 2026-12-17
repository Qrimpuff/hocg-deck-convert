//! Reads the number of copies that deck builders write next to each card ("3", "x3").
//!
//! The digits are light glyphs on a dark background (a box, a badge, an outline). They are
//! recognized by comparing them with the digits of many fonts, rendered on a small grid
//! (`digits.bin`, made from fonts under the OFL and CC0 licenses).

use crate::rect::Rect;
use image::RgbImage;

#[derive(Debug, Clone)]
struct Glyph {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    /// the glyph mask, row by row
    mask: Vec<bool>,
}

fn luma(p: [u8; 3]) -> u8 {
    ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000) as u8
}

/// Light glyphs on a dark background in an area of the picture, or dark glyphs inside a bright
/// white badge (`dark`: e.g. dark-theme deck builders with white pills).
fn glyphs(img: &RgbImage, area: Rect, card_h: f32, dark: bool) -> Vec<Glyph> {
    // white labels, or dimmed ones (e.g. a popup or dark-mode screenshot)
    let thresholds: &[u8] = if dark { &[100] } else { &[160, 100, 70] };
    (thresholds.iter())
        .map(|&threshold| glyphs_at(img, area, card_h, threshold, dark))
        .find(|glyphs| !glyphs.is_empty())
        .unwrap_or_default()
}

fn glyphs_at(
    img: &RgbImage,
    area: Rect,
    card_h: f32,
    threshold: u8,
    dark_on_light: bool,
) -> Vec<Glyph> {
    let x0 = area.x.max(0.0) as usize;
    let y0 = area.y.max(0.0) as usize;
    let x1 = ((area.x + area.w).max(0.0) as usize).min(img.width() as usize);
    let y1 = ((area.y + area.h).max(0.0) as usize).min(img.height() as usize);
    if x1 <= x0 + 2 || y1 <= y0 + 2 {
        return vec![];
    }
    let (w, h) = (x1 - x0, y1 - y0);
    let lum: Vec<u8> = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| luma(img.get_pixel((x0 + x) as u32, (y0 + y) as u32).0))
        .collect();
    let ink = |i: usize| {
        if dark_on_light {
            lum[i] <= threshold
        } else {
            lum[i] >= threshold
        }
    };
    let mut seen = vec![false; w * h];
    let mut out = vec![];
    for start in 0..w * h {
        if seen[start] || !ink(start) {
            continue;
        }
        // flood fill the glyph component
        let mut stack = vec![start];
        seen[start] = true;
        let mut pixels = vec![];
        while let Some(i) = stack.pop() {
            pixels.push(i);
            let (x, y) = (i % w, i / w);
            // (diagonals too: the strokes of small digits can touch by a corner)
            let neighbors = (y.saturating_sub(1)..(y + 2).min(h))
                .flat_map(|ny| (x.saturating_sub(1)..(x + 2).min(w)).map(move |nx| ny * w + nx));
            for j in neighbors {
                if !seen[j] && ink(j) {
                    seen[j] = true;
                    stack.push(j);
                }
            }
        }
        let (mut bx0, mut by0, mut bx1, mut by1) = (w, h, 0, 0);
        for &i in &pixels {
            let (x, y) = (i % w, i / w);
            bx0 = bx0.min(x);
            by0 = by0.min(y);
            bx1 = bx1.max(x + 1);
            by1 = by1.max(y + 1);
        }
        let (gw, gh) = (bx1 - bx0, by1 - by0);
        // too big for a digit next to a card
        if (gh as f32) > card_h * 0.2 || gh < 2 {
            continue;
        }
        // touching the border of the area: not a whole glyph
        if bx0 == 0 || by0 == 0 || bx1 == w || by1 == h {
            continue;
        }
        // its border must contrast with the glyph (dark box/outline, or bright white badge)
        let mean = pixels.iter().map(|&i| lum[i] as f32).sum::<f32>() / pixels.len() as f32;
        let (mut border, mut contrast) = (0, 0);
        for &i in &pixels {
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            let at = |x: i64, y: i64| {
                (x >= 0 && y >= 0 && x < w as i64 && y < h as i64)
                    .then(|| y as usize * w + x as usize)
            };
            for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                let Some(j) = at(x + dx, y + dy) else {
                    continue;
                };
                if ink(j) {
                    continue;
                }
                // look a bit further: anti-aliasing makes the first pixel mid gray
                let l = match at(x + dx * 2, y + dy * 2) {
                    Some(k) if dark_on_light => lum[j].max(lum[k]),
                    Some(k) => lum[j].min(lum[k]),
                    None => lum[j],
                };
                border += 1;
                let ok = if dark_on_light {
                    l >= 165
                } else {
                    (l as f32) < mean * 0.55
                };
                if ok {
                    contrast += 1;
                }
            }
        }
        if dark_on_light {
            // Small dark glyphs inside white pills ("4", "x", "8") have 1-2px anti-aliased
            // interior holes that aren't pure white, so allow 60% border contrast and verify
            // that the outer perimeter around the glyph sits on a bright white badge.
            if border == 0 || (contrast as f32) < border as f32 * 0.6 {
                continue;
            }
            let (mut ring, mut bright) = (0, 0);
            let mut check = |x: i64, y: i64, dx: i64, dy: i64| {
                if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
                    return;
                }
                let j = y as usize * w + x as usize;
                let (x2, y2) = (x + dx, y + dy);
                let l = if x2 >= 0 && y2 >= 0 && x2 < w as i64 && y2 < h as i64 {
                    lum[j].max(lum[y2 as usize * w + x2 as usize])
                } else {
                    lum[j]
                };
                ring += 1;
                if l >= 175 {
                    bright += 1;
                }
            };
            for x in bx0 as i64..bx1 as i64 {
                check(x, by0 as i64 - 1, 0, -1);
                check(x, by1 as i64, 0, 1);
            }
            for y in by0 as i64..by1 as i64 {
                check(bx0 as i64 - 1, y, -1, 0);
                check(bx1 as i64, y, 1, 0);
            }
            if ring == 0 || (bright as f32) < ring as f32 * 0.8 {
                continue;
            }
        } else if border == 0 || (contrast as f32) < border as f32 * 0.8 {
            continue;
        }
        let mut mask = vec![false; gw * gh];
        for &i in &pixels {
            mask[(i / w - by0) * gw + (i % w - bx0)] = true;
        }
        out.push(Glyph {
            x: x0 + bx0,
            y: y0 + by0,
            w: gw,
            h: gh,
            mask,
        });
    }
    // the size of a digit next to a card (dark-on-light pills can use smaller badge text, e.g. 7px
    // digits and 5px "x" on a 250px card)
    let (min_ratio, min_px) = if dark_on_light { (0.018, 5) } else { (0.04, 6) };
    out.retain(|g| {
        (g.h as f32) >= card_h * min_ratio
            && (g.h as f32) <= card_h * 0.2
            && g.w <= g.h * 3 / 2
            && g.h >= min_px
    });
    out
}

/// Glyphs next to each other, of the same height: a number.
fn words(mut glyphs: Vec<Glyph>) -> Vec<Vec<Glyph>> {
    glyphs.sort_by_key(|g| g.x);
    let mut words: Vec<Vec<Glyph>> = vec![];
    for g in glyphs {
        let joined = words.iter_mut().find(|word| {
            let last = &word[word.len() - 1];
            let top = last.y.max(g.y);
            let bottom = (last.y + last.h).min(g.y + g.h);
            let overlap = bottom.saturating_sub(top) as f32 / last.h.max(g.h) as f32;
            let gap = g.x as i64 - (last.x + last.w) as i64;
            overlap > 0.5 && gap >= -1 && (gap as f32) < last.h.max(g.h) as f32 * 0.5
        });
        match joined {
            Some(word) => word.push(g),
            None => words.push(vec![g]),
        }
    }
    words
}

/// Where the number of copies can be, around a card.
fn label_areas(r: &Rect) -> [Rect; 4] {
    [
        // under the card, in the middle
        Rect::upright(r.x + r.w * 0.25, r.y + r.h * 0.92, r.w * 0.5, r.h * 0.2),
        // in the bottom right corner (a bit lower, for a card found a bit short)
        Rect::upright(r.x + r.w * 0.55, r.y + r.h * 0.75, r.w * 0.5, r.h * 0.4),
        // over the top right corner
        Rect::upright(r.x + r.w * 0.55, r.y - r.h * 0.18, r.w * 0.85, r.h * 0.38),
        // inside the top right corner (wide "×20" pills on cheer cards, below any deck header)
        Rect::upright(r.x + r.w * 0.40, r.y, r.w * 0.62, r.h * 0.28),
    ]
}

/// The number of copies written next to each card, if it can be read.
pub fn amounts(img: &RgbImage, cards: &[Rect]) -> Vec<Option<u32>> {
    let reader = Reader::new();
    let light = amounts_with(&reader, img, cards, false);
    let found_light = light.iter().filter(|a| a.is_some()).count();
    if found_light * 2 >= cards.len() {
        return light;
    }
    // Some deck builders draw dark text inside solid white pill badges (on most cards, not just
    // sporadic dark text on white card borders of an unlabelled 50-card grid).
    let dark = amounts_with(&reader, img, cards, true);
    let found_dark = dark.iter().filter(|a| a.is_some()).count();
    if found_dark >= 2
        && found_dark > found_light
        && found_dark * 2 >= cards.len().saturating_sub(1)
    {
        dark
    } else {
        light
    }
}

fn amounts_with(reader: &Reader, img: &RgbImage, cards: &[Rect], dark: bool) -> Vec<Option<u32>> {
    // the words around each card
    let mut found: Vec<(usize, Vec<Glyph>)> = cards
        .iter()
        .enumerate()
        .flat_map(|(i, card)| {
            let mut glyphs: Vec<Glyph> = label_areas(card)
                .into_iter()
                .flat_map(|area| glyphs(img, area, card.h, dark))
                .collect();
            // the same glyph can be in more than one area
            glyphs.sort_by_key(|g| (g.x, g.y));
            glyphs.dedup_by_key(|g| (g.x, g.y));
            words(glyphs).into_iter().map(move |word| (i, word))
        })
        .collect();
    // a word can be around more than one card, and be cut by an area (keep it whole)
    found.sort_by_key(|(_, word)| std::cmp::Reverse(word.len()));
    let mut words: Vec<(usize, Vec<Glyph>)> = vec![];
    for (i, word) in found {
        let seen = |g: &Glyph| {
            words
                .iter()
                .flat_map(|(_, w)| w)
                .any(|k| (k.x, k.y) == (g.x, g.y))
        };
        if !word.iter().any(seen) {
            words.push((i, word));
        }
    }
    // a word is the label of the closest card it is around (e.g. a label over the top of a card
    // is under the card above)
    let mut read: Vec<(usize, usize, Vec<Char>)> = words
        .into_iter()
        .filter_map(|(finder, word)| {
            let last = &word[word.len() - 1];
            let cx = (word[0].x + last.x + last.w) as f32 / 2.0;
            let cy = word[0].y as f32 + word[0].h as f32 / 2.0;
            // (not something written on a card, away from its label)
            let around = |card: &Rect| label_areas(card).iter().any(|a| a.contains(cx, cy));
            if cards
                .iter()
                .any(|card| card.contains(cx, cy) && !around(card))
            {
                return None;
            }
            let owner = cards
                .iter()
                .enumerate()
                .filter(|(_, card)| around(card))
                .min_by(|(_, a), (_, b)| a.distance(cx, cy).total_cmp(&b.distance(cx, cy)))
                .map_or(finder, |(i, _)| i);
            let height = word.iter().map(|g| g.h).max().unwrap_or(0);
            Some((owner, height, reader.read(&word)))
        })
        .collect();
    // all the labels of a picture look the same: if most start with an "x", they all do (an
    // "x" can be misread when it touches something, but nothing else is read as an "x")
    let multi = read.iter().filter(|(_, _, chars)| chars.len() >= 2);
    let (multi, with_x) = multi.fold((0, 0), |(multi, with_x), (_, _, chars)| {
        (multi + 1, with_x + (chars[0].ch == 'x') as usize)
    });
    let x_prefix = with_x >= 2 && with_x * 2 > multi;
    same_font(read.iter_mut().flat_map(|(_, _, chars)| chars));
    let mut out: Vec<Option<u32>> = (0..cards.len())
        .map(|i| {
            // prefer "x"-prefixed badges (when the deck builder uses "xN" labels), then the
            // biggest number, closest to fonts
            read.iter()
                .filter(|(owner, _, _)| *owner == i)
                .filter_map(|(_, height, chars)| {
                    parse(chars, x_prefix).map(|(n, d)| {
                        let has_x = x_prefix && chars.first().is_some_and(|c| c.ch == 'x');
                        (has_x, *height, n, d)
                    })
                })
                .max_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(b.3.total_cmp(&a.3)))
                .map(|(_, _, n, _)| n)
        })
        .collect();
    // Retry cards that still have no readable label with a stricter white threshold (200), in
    // case anti-aliased white text with a thin dark outline bled diagonally into a bright white
    // card border at threshold 160.
    if !dark && out.iter().any(Option::is_none) && out.iter().any(Option::is_some) {
        for (i, slot) in out.iter_mut().enumerate() {
            if slot.is_some() {
                continue;
            }
            let card = &cards[i];
            let mut gs: Vec<Glyph> = label_areas(card)
                .into_iter()
                .flat_map(|area| glyphs_at(img, area, card.h, 200, false))
                .collect();
            gs.sort_by_key(|g| (g.x, g.y));
            gs.dedup_by_key(|g| (g.x, g.y));
            *slot = self::words(gs)
                .into_iter()
                .filter_map(|word| {
                    let last = &word[word.len() - 1];
                    let cx = (word[0].x + last.x + last.w) as f32 / 2.0;
                    let cy = word[0].y as f32 + word[0].h as f32 / 2.0;
                    let around = |c: &Rect| label_areas(c).iter().any(|a| a.contains(cx, cy));
                    if cards.iter().any(|c| c.contains(cx, cy) && !around(c)) {
                        return None;
                    }
                    let owner = cards
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| around(c))
                        .min_by(|(_, a), (_, b)| a.distance(cx, cy).total_cmp(&b.distance(cx, cy)))
                        .map_or(i, |(idx, _)| idx);
                    if owner != i {
                        return None;
                    }
                    let height = word.iter().map(|g| g.h).max().unwrap_or(0);
                    let chars = reader.read(&word);
                    parse(&chars, x_prefix).map(|(n, d)| {
                        let has_x = x_prefix && chars.first().is_some_and(|c| c.ch == 'x');
                        (has_x, height, n, d)
                    })
                })
                .max_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(b.3.total_cmp(&a.3)))
                .map(|(_, _, n, _)| n);
        }
    }
    out
}

/// A character is read for sure: close to a font, and much closer than to other characters.
fn is_sure(c: &Char) -> bool {
    c.dist < 0.3 && c.other - c.dist > 0.08
}

/// The labels of a picture are written in the same font: the characters far from the fonts
/// are compared with the ones read for sure, and read as one of them when they are very close
/// (only far ones: two digits of a font can be as close as two copies of a digit).
fn same_font<'a>(chars: impl Iterator<Item = &'a mut Char>) {
    let mut chars: Vec<&mut Char> = chars.collect();
    let sure: Vec<Char> = chars.iter().filter(|c| is_sure(c)).map(|c| **c).collect();
    for c in chars.iter_mut().filter(|c| c.dist >= 0.3) {
        let mut best = [f32::MAX; CHARS.len()];
        for s in &sure {
            let i = CHARS.iter().position(|ch| *ch as char == s.ch).unwrap_or(0);
            best[i] = best[i].min(distance(&c.cells, c.aspect, &s.cells, s.aspect));
        }
        let mut order: Vec<usize> = (0..CHARS.len()).collect();
        order.sort_by(|a, b| best[*a].total_cmp(&best[*b]));
        let (closest, second) = (best[order[0]], best[order[1]]);
        if closest < SAME_FONT && second - closest > 0.08 {
            c.ch = CHARS[order[0]] as char;
            c.dist = closest;
            c.other = second.min(1.0);
        }
    }
}

/// The distance of two glyphs of the same font, at most.
const SAME_FONT: f32 = 0.15;

/// The distance between the cells of two glyphs, and their aspect ratios.
fn distance(a: &[u8; TW * TH], a_aspect: f32, b: &[u8; TW * TH], b_aspect: f32) -> f32 {
    let d: u32 = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b) as u32).sum();
    d as f32 / (255.0 * (TW * TH) as f32) + (a_aspect - b_aspect).abs() * 0.3
}

const CHARS: &[u8] = b"0123456789x";
/// Size of the grid glyphs are compared on.
const TW: usize = 10;
const TH: usize = 14;

/// A character of a font.
struct Template {
    ch: char,
    aspect: f32,
    cells: [u8; TW * TH],
}

/// A character read.
#[derive(Debug, Clone, Copy)]
struct Char {
    ch: char,
    /// distance to the closest font (0 to ~1)
    dist: f32,
    /// distance to the closest other character
    other: f32,
    /// the glyph, on the grid
    cells: [u8; TW * TH],
    aspect: f32,
}

/// The coverage of each cell of a grid over the glyph, 0 to 255.
fn features(mask: &[bool], w: usize, h: usize) -> [u8; TW * TH] {
    let mut out = [0u8; TW * TH];
    for cy in 0..TH {
        let fy0 = cy as f32 * h as f32 / TH as f32;
        let fy1 = (cy + 1) as f32 * h as f32 / TH as f32;
        for cx in 0..TW {
            let fx0 = cx as f32 * w as f32 / TW as f32;
            let fx1 = (cx + 1) as f32 * w as f32 / TW as f32;
            // the area of the glyph covered by the cell, in glyph pixels (fractional)
            let (mut sum, mut area) = (0.0, 0.0);
            for y in (fy0.floor() as usize..h).take_while(|&y| (y as f32) < fy1) {
                let oy = (fy1.min(y as f32 + 1.0) - fy0.max(y as f32)).max(0.0);
                for x in (fx0.floor() as usize..w).take_while(|&x| (x as f32) < fx1) {
                    let ox = (fx1.min(x as f32 + 1.0) - fx0.max(x as f32)).max(0.0);
                    if mask[y * w + x] {
                        sum += ox * oy;
                    }
                    area += ox * oy;
                }
            }
            out[cy * TW + cx] = if area > 0.0 {
                (sum / area * 255.0).round() as u8
            } else {
                0
            };
        }
    }
    out
}

struct Reader {
    templates: Vec<Template>,
}

impl Reader {
    /// The templates: a character, its aspect ratio * 100, then its cells in 4 bits, two per byte.
    fn new() -> Self {
        let bytes = include_bytes!("digits.bin");
        let templates = bytes
            .as_chunks::<{ 2 + TW * TH / 2 }>()
            .0
            .iter()
            .map(|t| {
                let mut cells = [0u8; TW * TH];
                for (i, pair) in t[2..].iter().enumerate() {
                    cells[i * 2] = (pair >> 4) * 17;
                    cells[i * 2 + 1] = (pair & 0xf) * 17;
                }
                Template {
                    ch: t[0] as char,
                    aspect: t[1] as f32 / 100.0,
                    cells,
                }
            })
            .collect();
        Self { templates }
    }

    /// The closest character.
    fn classify(&self, mask: &[bool], w: usize, h: usize) -> Char {
        let f = features(mask, w, h);
        let aspect = w as f32 / h as f32;
        let mut best = [f32::MAX; CHARS.len()];
        for t in &self.templates {
            let d = distance(&t.cells, t.aspect, &f, aspect);
            if let Some(i) = CHARS.iter().position(|c| *c as char == t.ch) {
                best[i] = best[i].min(d);
            }
        }
        let mut order: Vec<usize> = (0..CHARS.len()).collect();
        order.sort_by(|a, b| best[*a].total_cmp(&best[*b]));
        Char {
            ch: CHARS[order[0]] as char,
            dist: best[order[0]],
            other: best[order[1]],
            cells: f,
            aspect,
        }
    }

    /// The characters of a glyph: a wide glyph can be two characters that touch (e.g. "x1").
    fn chars(&self, g: &Glyph) -> Vec<Char> {
        let whole = self.classify(&g.mask, g.w, g.h);
        if (g.w as f32) < g.h as f32 * 0.95 || (whole.ch == 'x' && whole.dist < 0.26) {
            return vec![whole];
        }
        // split at the column with the least ink, around the middle
        let ink = |x: usize| (0..g.h).filter(|&y| g.mask[y * g.w + x]).count();
        let Some(split) = (g.w * 3 / 10..g.w * 7 / 10).min_by_key(|&x| ink(x)) else {
            return vec![whole];
        };
        let part = |x0: usize, x1: usize| {
            let mask: Vec<bool> = (0..g.h)
                .flat_map(|y| (x0..x1).map(move |x| g.mask[y * g.w + x]))
                .collect();
            let (mask, w, h) = crop_mask(&mask, x1 - x0, g.h);
            self.classify(&mask, w, h)
        };
        let (left, right) = (part(0, split), part(split, g.w));
        if (left.dist + right.dist) / 2.0 < whole.dist {
            vec![left, right]
        } else {
            vec![whole]
        }
    }

    /// The characters of a word.
    fn read(&self, word: &[Glyph]) -> Vec<Char> {
        word.iter().flat_map(|g| self.chars(g)).collect()
    }
}

/// The number written by characters, and the distance of its farthest character. `x_prefix`:
/// the first character is an "x" (e.g. "x3"), whatever it was read as.
fn parse(chars: &[Char], x_prefix: bool) -> Option<(u32, f32)> {
    let chars = if x_prefix && chars.len() >= 2 {
        &chars[1..]
    } else {
        chars
    };
    let chars = match chars.first() {
        Some(c) if c.ch == 'x' => &chars[1..],
        _ => chars,
    };
    // a close match, or a match much closer than any other character (only for a single
    // digit: noise next to a digit can look like a "1")
    let single = chars.len() == 1;
    let sure = |c: &Char| c.dist < 0.3 || (single && c.dist < 0.4 && c.other - c.dist > 0.04);
    if chars.is_empty()
        || chars.len() > 2
        || !chars.iter().all(|c| c.ch.is_ascii_digit() && sure(c))
    {
        return None;
    }
    let worst = chars.iter().map(|c| c.dist).fold(0.0, f32::max);
    let n: u32 = chars
        .iter()
        .map(|c| c.ch)
        .collect::<String>()
        .parse()
        .ok()?;
    // no card can have more copies in a deck
    (1..=50).contains(&n).then_some((n, worst))
}

/// Crops a mask to its ink.
fn crop_mask(mask: &[bool], w: usize, h: usize) -> (Vec<bool>, usize, usize) {
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for y in 0..h {
        for x in 0..w {
            if mask[y * w + x] {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    if x1 <= x0 {
        return (vec![false], 1, 1);
    }
    let out = (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| mask[y * w + x]))
        .collect();
    (out, x1 - x0, y1 - y0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(ch: char, dist: f32) -> Char {
        Char {
            ch,
            dist,
            other: dist + 0.1,
            cells: [0; TW * TH],
            aspect: 0.6,
        }
    }

    #[test]
    fn numbers() {
        assert_eq!(parse(&[c('3', 0.1)], false).map(|n| n.0), Some(3));
        assert_eq!(
            parse(&[c('x', 0.1), c('3', 0.1)], false).map(|n| n.0),
            Some(3)
        );
        // an "x" misread as something else
        assert_eq!(
            parse(&[c('4', 0.2), c('2', 0.1)], true).map(|n| n.0),
            Some(2)
        );
        assert_eq!(
            parse(&[c('1', 0.1), c('2', 0.2)], false).map(|n| n.0),
            Some(12)
        );
        // too many copies, or not sure
        assert_eq!(parse(&[c('7', 0.1), c('0', 0.1)], false), None);
        assert_eq!(parse(&[c('5', 0.5)], false), None);
    }

    #[test]
    fn same_font() {
        let shape = |v: u8| [v; TW * TH];
        let read = |ch, dist, other, cells| Char {
            ch,
            dist,
            other,
            cells,
            aspect: 0.6,
        };
        let mut chars = [
            // read for sure
            read('4', 0.1, 0.4, shape(100)),
            read('2', 0.1, 0.4, shape(200)),
            // far from the fonts, as close to a "4" as another copy
            read('9', 0.35, 0.36, shape(110)),
            // close to the fonts, but not sure: left as read
            read('3', 0.2, 0.25, shape(195)),
            // far from everything
            read('7', 0.35, 0.36, shape(0)),
        ];
        super::same_font(chars.iter_mut());
        let read: String = chars.iter().map(|c| c.ch).collect();
        assert_eq!(read, "42437");
        assert!(chars[2].dist < 0.3);
    }

    #[test]
    fn templates_are_read() {
        let reader = Reader::new();
        assert!(reader.templates.len() > 300);
        // a template is read as its character
        for t in reader.templates.iter().step_by(7) {
            let mask: Vec<bool> = t.cells.iter().map(|v| *v >= 128).collect();
            let w = ((TH as f32 * t.aspect).round() as usize).max(1);
            let scaled: Vec<bool> = (0..TH)
                .flat_map(|y| (0..w).map(move |x| (x, y)))
                .map(|(x, y)| mask[y * TW + x * TW / w])
                .collect();
            assert_eq!(reader.classify(&scaled, w, TH).ch, t.ch);
        }
    }

    /// A glyph of the fonts `h` pixels high (a small "x" is 5 x 5 pixels, like UI badges).
    fn glyph(reader: &Reader, ch: char, h: u32) -> (Vec<bool>, u32, u32) {
        if ch == 'x' && h < 10 {
            let rows = ["##.##", ".###.", "..#..", ".###.", "##.##"];
            let mask = rows.iter().flat_map(|r| r.bytes().map(|b| b == b'#'));
            return (mask.collect(), 5, 5);
        }
        let t = (reader.templates.iter())
            .find(|t| t.ch == ch && (0.45..=0.85).contains(&t.aspect))
            .unwrap();
        let w = ((h as f32 * t.aspect).round() as u32).max(2);
        let mask = (0..h).flat_map(|y| {
            (0..w).map(move |x| {
                let tx = (x as usize * TW / w as usize).min(TW - 1);
                let ty = (y as usize * TH / h as usize).min(TH - 1);
                t.cells[ty * TW + tx] >= 128
            })
        });
        (mask.collect(), w, h)
    }

    /// Dark text `h` pixels high in a white pill, from (x, y): its glyphs `gap` apart, with a
    /// margin, at least `min_w` wide.
    #[allow(clippy::too_many_arguments)]
    fn draw_pill(
        img: &mut RgbImage,
        (x, y): (u32, u32),
        text: &str,
        h: u32,
        gap: u32,
        (mx, my): (u32, u32),
        min_w: u32,
    ) {
        let reader = Reader::new();
        let glyphs: Vec<_> = text.chars().map(|ch| glyph(&reader, ch, h)).collect();
        let text_w: u32 = glyphs.iter().map(|(_, w, _)| w + gap).sum();
        for py in y - my..y + h + my {
            for px in x - mx..x + text_w.max(min_w) + mx {
                img.put_pixel(px, py, image::Rgb([245, 245, 245]));
            }
        }
        let mut gx = x;
        for (mask, w, gh) in glyphs {
            // (on the baseline)
            let top = y + h - gh;
            for (i, _) in mask.iter().enumerate().filter(|(_, ink)| **ink) {
                let (dx, dy) = (i as u32 % w, i as u32 / w);
                img.put_pixel(gx + dx, top + dy, image::Rgb([15, 15, 15]));
            }
            gx += w + gap;
        }
    }

    #[test]
    fn dark_on_light_pills_including_oversized_card() {
        let mut img = RgbImage::from_pixel(500, 600, image::Rgb([20, 24, 34]));
        let cards = [
            // oversized showcase Cheer card (380 px tall) with normal-sized "x20" pill
            Rect::upright(20.0, 20.0, 270.0, 380.0),
            // normal-sized main-deck cards (140 px tall)
            Rect::upright(20.0, 430.0, 100.0, 140.0),
            Rect::upright(150.0, 430.0, 100.0, 140.0),
        ];
        let pill = |img: &mut _, at, text| draw_pill(img, at, text, TH as u32, 3, (10, 8), 36);
        pill(&mut img, (245, 32), "x20");
        pill(&mut img, (90, 438), "x4");
        pill(&mut img, (220, 438), "x3");
        assert_eq!(amounts(&img, &cards), vec![Some(20), Some(4), Some(3)]);
    }

    #[test]
    fn small_dark_on_light_pills_on_large_cards() {
        let mut img = RgbImage::from_pixel(600, 400, image::Rgb([20, 24, 34]));
        // 7 px high text in bright white badges on 250 px high cards (~2.8% of their height)
        let cards = [20.0, 215.0, 410.0].map(|x| Rect::upright(x, 40.0, 180.0, 250.0));
        let pill = |img: &mut _, at, text| draw_pill(img, at, text, 7, 2, (6, 5), 0);
        pill(&mut img, (170, 44), "x12");
        pill(&mut img, (368, 44), "x4");
        pill(&mut img, (563, 44), "x20");
        assert_eq!(amounts(&img, &cards), vec![Some(12), Some(4), Some(20)]);
    }

    #[test]
    fn touching_serif_eleven_splits_into_two_ones() {
        let reader = Reader::new();
        // Two serif "1"s whose bases touch (15x12), like official deck-list badges
        let rows = [
            "..###....###...",
            "#####..#####...",
            "#####..#####...",
            "#..##..#..##...",
            "...##.....##...",
            "...##.....##...",
            "...##.....##...",
            "...##.....##...",
            "...##.....##...",
            "...##.....##...",
            "###############",
            "###############",
        ];
        let g = Glyph {
            x: 0,
            y: 0,
            w: 15,
            h: 12,
            mask: rows
                .iter()
                .flat_map(|r| r.bytes().map(|b| b == b'#'))
                .collect(),
        };
        let cs = reader.chars(&g);
        assert_eq!(cs.iter().map(|c| c.ch).collect::<String>(), "11");
    }

    #[test]
    fn white_label_bleeding_into_card_border_recovers_at_higher_threshold() {
        let mut img = RgbImage::from_pixel(300, 220, image::Rgb([40, 60, 80]));
        let cards = [
            Rect::upright(20.0, 40.0, 100.0, 140.0),
            Rect::upright(150.0, 40.0, 100.0, 140.0),
        ];
        // Draw a white card border on card 1 (like Cheer cards) and draw white outlined "x4" and
        // "x6" labels over the top-right corners; on card 1, add a luma-175 anti-aliased bridge
        // connecting the bottom of "x6" diagonally to the white card border (which floods at 160
        // but disconnects at 200).
        for y in 40..180 {
            for x in 150..250 {
                if !(154..246).contains(&x) || !(44..176).contains(&y) {
                    img.put_pixel(x, y, image::Rgb([240, 240, 240]));
                }
            }
        }
        let reader = Reader::new();
        let draw_outlined = |img: &mut RgbImage, (x0, y0): (u32, u32), text: &str| {
            let mut gx = x0;
            for ch in text.chars() {
                let t = reader.templates.iter().find(|t| t.ch == ch).unwrap();
                let w = (t.aspect * TH as f32).round().max(3.0) as u32;
                let mut mask = vec![false; (w * TH as u32) as usize];
                for y in 0..TH as u32 {
                    for x in 0..w {
                        let tx = (x as usize * TW / w as usize).min(TW - 1);
                        mask[(y * w + x) as usize] = t.cells[y as usize * TW + tx] >= 128;
                    }
                }
                for y in 0..TH as u32 {
                    for x in 0..w {
                        if mask[(y * w + x) as usize] {
                            for dy in -1..=1i32 {
                                for dx in -1..=1i32 {
                                    let (px, py) = ((gx + x) as i32 + dx, (y0 + y) as i32 + dy);
                                    if px >= 0 && py >= 0 {
                                        img.put_pixel(px as u32, py as u32, image::Rgb([5, 5, 5]));
                                    }
                                }
                            }
                        }
                    }
                }
                for y in 0..TH as u32 {
                    for x in 0..w {
                        if mask[(y * w + x) as usize] {
                            img.put_pixel(gx + x, y0 + y, image::Rgb([255, 255, 255]));
                        }
                    }
                }
                gx += w + 2;
            }
        };
        draw_outlined(&mut img, (105, 28), "x4");
        draw_outlined(&mut img, (235, 26), "x6");
        // Bridge every bottom pixel of "x6" at y=40 to the white card border with luma 175.
        for x in 234..258 {
            if luma(img.get_pixel(x, 39).0) > 200 || luma(img.get_pixel(x, 38).0) > 200 {
                img.put_pixel(x, 40, image::Rgb([175, 175, 175]));
            }
        }
        assert_eq!(amounts(&img, &cards), vec![Some(4), Some(6)]);
    }

    #[test]
    fn multiplication_sign_x20_badge_on_cheer_card() {
        let reader = Reader::new();
        let rows = [
            "###...###.",
            "##########",
            ".########.",
            "..######..",
            "..#####...",
            ".#######..",
            "#########.",
            "###...####",
            ".#.....#..",
        ];
        let g = Glyph {
            x: 0,
            y: 0,
            w: 10,
            h: 9,
            mask: rows
                .iter()
                .flat_map(|r| r.bytes().map(|b| b == b'#'))
                .collect(),
        };
        let cs = reader.chars(&g);
        assert_eq!(cs.len(), 1);
        assert_eq!(cs[0].ch, 'x');
    }
}
