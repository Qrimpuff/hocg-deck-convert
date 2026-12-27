//! Partial-artwork searches around a stack: different cards tucked underneath, other prints of
//! the same card, and copies turned sideways.

use super::strip::{Strip, USUAL_STRIP};
use super::view::{Place, Side, View};
use super::{
    BLOCKS, CARD_W, COLUMN, Card, HIDDEN, HIDDEN_CELLS, MAX_STRIP, MIN_STRIP, NOISE, PAD,
    SAME_CARD, SIDEWAYS, SIDEWAYS_CELLS,
};
use crate::partial::{Artworks, Partial};
use crate::rect::CARD_RATIO;
use hocg_fan_sim_assets_model::art_hash::{SAMPLES, WINDOW};

const SAMPLE_COUNT: usize = SAMPLES.0 * SAMPLES.1;

/// A card mostly hidden under another one, not found in the picture before.
#[derive(Debug, Clone, Copy)]
pub struct Hidden {
    pub card: Card,
    /// its entry in the index
    pub entry: usize,
    /// the card on top of it
    pub under: usize,
}

/// The artwork of a copy that can be seen in a strip after `edge`.
pub(super) fn part(view: &View, edge: &[i32; BLOCKS], strip: &Strip) -> Partial {
    part_min(view, edge, strip, 0).expect("min_cells == 0 always succeeds")
}

/// Like [`part`], returning `None` early when fewer than `min_cells` cells are visible.
fn part_min(view: &View, edge: &[i32; BLOCKS], strip: &Strip, min_cells: usize) -> Option<Partial> {
    let per_px = if view.fine { 2.0 } else { 1.0 };
    let length = (view.cols - 2 * PAD) as f32;
    let inv_length = BLOCKS as f32 / length;
    let (card_w, card_h) = (CARD_W as f32, view.card_h);
    let mut light = [None; SAMPLE_COUNT];
    let min_margin = 2.0 * per_px;
    let shift_off = PAD as f32 + strip.shift as f32;
    let cols = SAMPLES.0;
    let rows = SAMPLES.1;
    let inv_cols = 1.0 / cols as f32;
    let inv_rows = 1.0 / rows as f32;

    let us: [f32; SAMPLES.0] =
        std::array::from_fn(|x| (WINDOW[0] + WINDOW[2] * (x as f32 + 0.5) * inv_cols) * card_w);
    let vs: [f32; SAMPLES.1] =
        std::array::from_fn(|y| (WINDOW[1] + WINDOW[3] * (y as f32 + 0.5) * inv_rows) * card_h);

    match view.on {
        Side::Left | Side::Right => {
            let right = view.on == Side::Right;
            for (y, &along) in vs.iter().enumerate() {
                let b = ((along * inv_length) as usize).min(BLOCKS - 1);
                let inner = (view.side + edge[b]) as f32;
                let base_row = inner + strip.width_at(b) as f32;
                let cutoff = inner + min_margin;
                let col = shift_off + along;
                let row_off = y * cols;
                for (x, &u) in us.iter().enumerate() {
                    let depth = if right { card_w - u } else { u };
                    let row = base_row - depth * per_px;
                    if row >= cutoff {
                        light[row_off + x] = view.light(row, col);
                    }
                }
            }
        }
        Side::Top | Side::Bottom => {
            let bottom = view.on == Side::Bottom;
            let col_info: [(f32, f32, f32); SAMPLES.0] = us.map(|along| {
                let b = ((along * inv_length) as usize).min(BLOCKS - 1);
                let inner = (view.side + edge[b]) as f32;
                (
                    inner + strip.width_at(b) as f32,
                    inner + min_margin,
                    shift_off + along,
                )
            });
            for (y, &v) in vs.iter().enumerate() {
                let depth = (if bottom { card_h - v } else { v }) * per_px;
                let row_off = y * cols;
                for (x, &(base_row, cutoff, col)) in col_info.iter().enumerate() {
                    let row = base_row - depth;
                    if row >= cutoff {
                        light[row_off + x] = view.light(row, col);
                    }
                }
            }
        }
    }
    Partial::new_min(&light, min_cells)
}

/// Searches a different card that sticks out of `edge` by about half of its size.
pub(super) fn hidden(
    view: &mut View,
    cards: &[Card],
    artworks: &Artworks,
    place: Place,
    edge: &[i32; BLOCKS],
    shift: i32,
) -> Option<Hidden> {
    let size = match view.on {
        Side::Left | Side::Right => CARD_W as i32,
        Side::Top | Side::Bottom => view.card_h as i32,
    };
    let widths = size * 5 / 10..=size * 9 / 10;
    view.ensure_past(edge, size);
    let best = |tries: &mut dyn Iterator<Item = (i32, i32)>| {
        let mut coords = Vec::new();
        let mut parts = Vec::new();
        for (width, shift) in tries {
            let strip = Strip {
                width,
                shift,
                ..Strip::default()
            };
            if let Some(p) = part_min(view, edge, &strip, HIDDEN_CELLS) {
                coords.push((width, shift));
                parts.push(p);
            }
        }
        let (idx, found) = artworks.recognize_best(&parts)?;
        let (width, shift) = coords[idx];
        Some((found, width, shift))
    };
    let mut shifts = [0i32; 5];
    let mut n_shifts = 0;
    for s in [-8, -4, 0, 4, 8] {
        let clamped = (shift + s).clamp(-(PAD as i32) + 2, PAD as i32 - 2);
        if !shifts[..n_shifts].contains(&clamped) {
            shifts[n_shifts] = clamped;
            n_shifts += 1;
        }
    }
    let shifts = &shifts[..n_shifts];
    let mut coarse = widths
        .step_by(4)
        .flat_map(|w| shifts.iter().copied().map(move |s| (w, s)));
    let (found, width, shift) = best(&mut coarse)?;
    if found.certainty < HIDDEN * 0.6 {
        return None;
    }
    let mut close = (-3..=3).flat_map(|w| (-3..=3).map(move |s| (width + w, shift + s)));
    let (found, width, shift) = best(&mut close)?;
    if found.certainty < HIDDEN || found.card == cards[place.card].number {
        return None;
    }
    let rect = view.card_rect(
        &cards[place.card].rect,
        place.turn,
        edge[BLOCKS / 2] + width,
        shift,
    );
    let (x, y) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    let is_known = cards.iter().any(|c| {
        let (dx, dy) = (c.rect.x + c.rect.w / 2.0 - x, c.rect.y + c.rect.h / 2.0 - y);
        dx.hypot(dy) < rect.w * 0.3
    });
    (!is_known).then_some(Hidden {
        card: Card {
            number: found.card,
            rect,
            seen: rect,
            max: found.max_amount,
            is_main: found.is_main,
            copies: 0,
        },
        entry: found.entry,
        under: place.card,
    })
}

/// How much of the strip after a card is compared with the table past its ends, and how much
/// alike they are when the strip is the table: their light, and how much more contrast it has.
/// (without its lightest and darkest parts: the side of another card can be in it, and the shadow
/// of this one)
pub(super) const TABLE_STRIP: i32 = 14;
const TABLE_LIGHT: f32 = 10.0;
const TABLE_CONTRAST: (f32, f32) = (1.5, 6.0);
const LIGHTEST: f32 = 0.2;
const DARKEST: f32 = 0.15;

/// Whether the strip after `edge` looks like the table past both ends of the card, where nothing
/// is: there is no card there.
pub(super) fn is_table(view: &View, edge: &[i32; BLOCKS], width: i32) -> bool {
    let from = view.side + edge[BLOCKS / 2] + 2;
    let stats = |cols: std::ops::Range<usize>| {
        let mut lights = vec![];
        let mut all = 0;
        for row in from..from + width - 2 {
            for col in cols.clone() {
                all += 1;
                lights.extend(view.light(row as f32, col as f32));
            }
        }
        if lights.is_empty() || (lights.len() as f32) < 0.3 * all as f32 {
            return None;
        }
        lights.sort_by(f32::total_cmp);
        let part = |of: f32| (of * lights.len() as f32) as usize;
        let lights = &lights[part(DARKEST)..lights.len() - part(LIGHTEST)];
        let n = lights.len() as f32;
        let mean = lights.iter().sum::<f32>() / n;
        let spread = lights.iter().map(|l| (l - mean).powi(2)).sum::<f32>() / n;
        Some((mean, spread.sqrt()))
    };
    let length = view.cols - 2 * PAD;
    let Some((light, contrast)) = stats(PAD + length / 4..PAD + length * 3 / 4) else {
        return false;
    };
    [1..PAD - 2, view.cols - PAD + 2..view.cols - 1]
        .into_iter()
        .all(|ends| {
            stats(ends).is_some_and(|(table, table_contrast)| {
                (light - table).abs() < TABLE_LIGHT
                    && contrast < TABLE_CONTRAST.0 * table_contrast + TABLE_CONTRAST.1
            })
        })
}

/// The strip of a different print of a card after `edge`, and the odds that it is one.
pub(super) fn other_print(
    view: &mut View,
    edge: &[i32; BLOCKS],
    artworks: &Artworks,
    card: usize,
    shift: i32,
) -> Option<(f32, Strip)> {
    let widths = 12..=MAX_STRIP;
    view.ensure_past(edge, MAX_STRIP);
    if is_table(view, edge, TABLE_STRIP) {
        return None;
    }
    let tries = widths
        .step_by(2)
        .flat_map(|w| (-9..=9).step_by(3).map(move |s| (w, shift + s)));
    let found = tries.filter_map(|(width, shift)| {
        let strip = Strip {
            width,
            shift,
            ..USUAL_STRIP
        };
        let part = part_min(view, edge, &strip, COLUMN)?;
        let certainty = artworks.is_card(&part, card, SAME_CARD)?;
        Some((certainty - SAME_CARD, strip))
    });
    found.max_by(|a, b| a.0.total_cmp(&b.0))
}

/// The artwork of a card turned sideways (its top away from the card on top), that sticks out of
/// `edge` by `out`, centered at `middle` along the side.
fn sideways_part(
    view: &View,
    edge: &[i32; BLOCKS],
    out: i32,
    middle: i32,
    min_cells: usize,
) -> Option<Partial> {
    let length = (view.cols - 2 * PAD) as f32;
    let inv_length = BLOCKS as f32 / length;
    let (card_w, card_h) = (CARD_W as f32, CARD_W as f32 / CARD_RATIO);
    let cols = SAMPLES.0;
    let rows = SAMPLES.1;
    let inv_cols = 1.0 / cols as f32;
    let inv_rows = 1.0 / rows as f32;
    let sign = if view.on == Side::Left { -1.0 } else { 1.0 };
    let center = length / 2.0 + middle as f32;
    let out_f = out as f32;

    let col_info: [(f32, f32, f32); SAMPLES.0] = std::array::from_fn(|x| {
        let u = (WINDOW[0] + WINDOW[2] * (x as f32 + 0.5) * inv_cols - 0.5) * card_w * sign;
        let along = center + u;
        let b = ((along * inv_length).max(0.0) as usize).min(BLOCKS - 1);
        let inner = (view.side + edge[b]) as f32;
        (inner + out_f, inner + 2.0, PAD as f32 + along)
    });
    let mut light = [None; SAMPLE_COUNT];
    for y in 0..rows {
        let depth = (WINDOW[1] + WINDOW[3] * (y as f32 + 0.5) * inv_rows) * card_h;
        let row_off = y * cols;
        for (x, &(base_row, cutoff, col)) in col_info.iter().enumerate() {
            let row = base_row - depth;
            if row >= cutoff {
                light[row_off + x] = view.light(row, col);
            }
        }
    }
    Partial::new_min(&light, min_cells)
}

/// Counts the copies of a card turned sideways that stick out of `edge`.
pub(super) fn sideways(
    view: &mut View,
    edge: &[i32; BLOCKS],
    artworks: &Artworks,
    card: usize,
) -> u32 {
    if !matches!(view.on, Side::Left | Side::Right) {
        return 0;
    }
    let outs = CARD_W as i32 / 4..CARD_W as i32 * 7 / 8;
    view.ensure_past(edge, outs.end);
    let tries = outs
        .step_by(2)
        .flat_map(|out| (-24..=24).step_by(3).map(move |middle| (out, middle)));
    let found = tries.filter_map(|(out, middle)| {
        let part = sideways_part(view, edge, out, middle, SIDEWAYS_CELLS)?;
        let certainty = artworks.is_card(&part, card, SIDEWAYS)?;
        Some((certainty, out, middle))
    });
    let Some((_, out, middle)) = found.max_by(|a, b| a.0.total_cmp(&b.0)) else {
        return 0;
    };
    let fanned = [-1, 1].map(|direction| fanned_sideways(view, edge, out, middle, direction));
    1 + fanned[0].max(fanned[1])
}

/// Counts the copies fanned along the side under a card turned sideways (see [`sideways_part`]).
fn fanned_sideways(
    view: &View,
    edge: &[i32; BLOCKS],
    out: i32,
    middle: i32,
    direction: i32,
) -> u32 {
    let inner = view.side + edge.iter().max().copied().unwrap_or(0) + 3;
    let outer = view.side + edge[BLOCKS / 2] + out - 2;
    let center = view.cols as i32 / 2 + middle;
    let pixel = |row: i32, along: i32| {
        let col = usize::try_from(center + direction * along).ok()?;
        (col < view.cols)
            .then(|| view.row(row, col, col + 1))?
            .map(|p| p[0])
    };
    // how much the strip after `start` looks like the one before it, `width` before
    let score = |start: i32, width: i32| {
        let (mut a, mut b) = ([0.0f32; 3], [0.0f32; 3]);
        let (mut aa, mut bb, mut ab) = (0.0f32, 0.0f32, 0.0f32);
        let mut n = 0.0f32;
        for row in inner..outer {
            for along in start + 2..start + width {
                let (p, q) = (pixel(row, along - width)?, pixel(row, along)?);
                for k in 0..3 {
                    a[k] += p[k];
                    b[k] += q[k];
                    aa += p[k] * p[k];
                    bb += q[k] * q[k];
                    ab += p[k] * q[k];
                }
                n += 1.0;
            }
        }
        if n == 0.0 {
            return None;
        }
        let inv_n = 1.0 / n;
        let (mut va, mut vb, mut cov) = (aa, bb, ab);
        for k in 0..3 {
            va -= a[k] * a[k] * inv_n;
            vb -= b[k] * b[k] * inv_n;
            cov -= a[k] * b[k] * inv_n;
        }
        Some((2.0 * cov * inv_n) / ((va + vb) * inv_n + NOISE))
    };
    let mut copies = 0;
    let mut start = CARD_W as i32 / 2;
    while copies < 4 {
        let tries = (-4..=4).flat_map(|side| (MIN_STRIP..=30).map(move |width| (side, width)));
        let best = tries
            .filter_map(|(side, width)| Some((score(start + side, width)?, side, width)))
            .max_by(|a, b| a.0.total_cmp(&b.0));
        let Some((score, side, width)) = best else {
            break;
        };
        if score < 0.7 {
            break;
        }
        copies += 1;
        start += side + width;
    }
    copies
}
