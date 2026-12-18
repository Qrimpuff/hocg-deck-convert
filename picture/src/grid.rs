//! The places of cards in a picture from the cards found: the grid of a deck list, and windows
//! of the size of the cards across the picture.

use crate::matcher::Found;
use crate::rect::Rect;

/// Windows of the size of a card (`w` x `h`, at angle `a`) across the picture, a `step` of a card
/// apart (farther when there would be more than `max`), allowing cards to extend past the picture
/// borders (the artwork is in the upper half of a card, so bottom-clipped cards still show all of
/// their art).
pub fn art_scan_windows(
    (w, h): (f32, f32),
    width: f32,
    height: f32,
    a: f32,
    step: f32,
    max: f32,
) -> Vec<Rect> {
    let (mut step_x, mut step_y) = (w * step, h * step);
    let (min_x, max_x) = (-w * 0.15, width - w * 0.85);
    let (min_y, max_y) = (-h * 0.12, height - h * 0.60);
    if max_x < min_x || max_y < min_y {
        return vec![];
    }
    let count = ((max_x - min_x) / step_x + 1.0) * ((max_y - min_y) / step_y + 1.0);
    if count > max {
        let k = (count / max).sqrt();
        (step_x, step_y) = (step_x * k, step_y * k);
    }
    let mut windows = vec![];
    let mut y = min_y;
    while y <= max_y {
        let mut x = min_x;
        while x <= max_x {
            windows.push(Rect { x, y, w, h, a });
            x += step_x;
        }
        y += step_y;
    }
    windows
}

/// The size of most cards found.
pub fn median_size(found: &[Found]) -> (f32, f32) {
    let median = |value: fn(&Found) -> f32| {
        let mut values: Vec<f32> = found.iter().map(value).collect();
        values.sort_by(f32::total_cmp);
        values[values.len() / 2]
    };
    (median(|f| f.rect.w), median(|f| f.rect.h))
}

/// Groups close values, returns the average of each group.
fn cluster(mut values: Vec<f32>, tolerance: f32) -> Vec<f32> {
    values.sort_by(f32::total_cmp);
    let mut groups: Vec<Vec<f32>> = vec![];
    for v in values {
        match groups.last_mut() {
            Some(g) if v - g[g.len() - 1] <= tolerance => g.push(v),
            _ => groups.push(vec![v]),
        }
    }
    groups
        .iter()
        .map(|g| g.iter().sum::<f32>() / g.len() as f32)
        .collect()
}

/// The step of a grid with these positions (maybe with gaps), if they look like a grid.
fn pitch(positions: &[f32], size: f32) -> Option<f32> {
    let diffs: Vec<f32> = positions.windows(2).map(|w| w[1] - w[0]).collect();
    // each difference is a few steps; a step is a bit more than a card
    diffs
        .iter()
        .flat_map(|d| (1..=6).map(move |k| d / k as f32))
        .filter(|p| (size..size * 1.6).contains(p))
        .filter(|p| {
            diffs.iter().all(|d| {
                let steps = (d / p).round();
                steps >= 1.0 && (d - steps * p).abs() <= p * 0.06 * steps
            })
        })
        // the largest step that explains all the differences
        .max_by(f32::total_cmp)
}

/// Places of a grid of cards of the same size as the cards found with confidence.
/// `true` with the places between cards in regular columns, `false` with the others (that
/// extend the grid, or between cards that are not in a grid). Also if there are columns.
pub fn grid_hypotheses(found: &[Found], width: f32, height: f32) -> (Vec<(Rect, bool)>, bool) {
    let sure = found
        .iter()
        .filter(|f| f.dist <= 120 && f.second >= f.dist + 50);
    let mut out = vec![];
    let mut in_columns = false;
    // one grid per card size
    for size in cluster(sure.map(|f| f.rect.w).collect(), 4.0) {
        let cards: Vec<&Found> = found
            .iter()
            .filter(|f| (f.rect.w - size).abs() <= size * 0.06)
            .collect();
        // (sizes a bit apart can be grouped around a size none of them has)
        if cards.is_empty() {
            continue;
        }
        let n = cards.len() as f32;
        let w = cards.iter().map(|f| f.rect.w).sum::<f32>() / n;
        let h = cards.iter().map(|f| f.rect.h).sum::<f32>() / n;
        let mut xs = cluster(cards.iter().map(|f| f.rect.x).collect(), w * 0.25);
        let mut ys = cluster(cards.iter().map(|f| f.rect.y).collect(), h * 0.25);
        let x_range = xs[0]..=xs[xs.len() - 1];
        let y_range = ys[0]..=ys[ys.len() - 1];
        // deck lists have regular, tightly aligned columns (their rows can be apart, between
        // sections); piles of cards on a table don't sit on a rigid pixel grid
        let tight_cols = cards
            .iter()
            .all(|f| xs.iter().any(|&x| (f.rect.x - x).abs() <= w * 0.08));
        let columns = xs.len() >= 3
            && (xs.len() >= 4 || (ys.len() >= 2 && cards.len() >= xs.len() + 2))
            && tight_cols
            && pitch(&xs, w).is_some();
        in_columns |= columns;
        // extend the grid with its step, over the whole picture
        for (values, size, limit) in [(&mut xs, w, width), (&mut ys, h, height)] {
            let Some(step) = pitch(values, size) else {
                continue;
            };
            let mut extra = vec![];
            let (first, last) = (values[0], values[values.len() - 1]);
            let mut v = first - step;
            while v >= -size * 0.05 {
                extra.push(v);
                v -= step;
            }
            // fill the gaps between known positions too
            for pair in values.windows(2) {
                let n = ((pair[1] - pair[0]) / step).round().max(1.0) as usize;
                extra.extend((1..n).map(|i| pair[0] + (pair[1] - pair[0]) * i as f32 / n as f32));
            }
            let mut v = last + step;
            while v + size <= limit + size * 0.05 {
                extra.push(v);
                v += step;
            }
            values.extend(extra);
        }
        for &y in &ys {
            for &x in &xs {
                out.push((
                    Rect::upright(x, y, w, h),
                    columns && x_range.contains(&x) && y_range.contains(&y),
                ));
            }
        }
    }
    (out, in_columns)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rect::CARD_RATIO;

    #[test]
    fn grid_of_cards_of_sizes_a_bit_apart() {
        // 28 and 32 are grouped around 30, too far from both
        let found: Vec<Found> = [(0.0, 28.0), (100.0, 32.0)]
            .map(|(x, w)| Found {
                rect: Rect::upright(x, 0.0, w, w / CARD_RATIO),
                dist: 50,
                entry: 0,
                second: 200,
                uncertain: false,
                shingled: false,
            })
            .into();
        assert_eq!(grid_hypotheses(&found, 500.0, 500.0), (vec![], false));
    }

    #[test]
    fn pitch_of_a_grid_with_gaps() {
        // a step of 110 with the third and fifth places missing
        let p = pitch(&[10.0, 120.0, 340.0, 560.0], 100.0).unwrap();
        assert!((p - 110.0).abs() < 1.0, "{p}");
        // not a grid
        assert_eq!(pitch(&[0.0, 130.0, 270.0], 100.0), None);
    }

    #[test]
    fn cluster_close_values() {
        assert_eq!(
            cluster(vec![10.0, 101.0, 12.0, 99.0, 300.0], 4.0),
            vec![11.0, 100.0, 300.0]
        );
    }
}
