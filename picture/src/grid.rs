//! The places of cards in a picture from the cards found: the grid of a deck list, and windows
//! of the size of the cards across the picture.

use crate::matcher::Found;
use crate::rect::Rect;
use std::ops::RangeInclusive;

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

/// The windows in line with a card are this far apart, and this much off its line at most, in card
/// sizes (the card found can be a bit off).
const LINE_STEP: f32 = 0.06;
const LINE_OFF: [f32; 3] = [-0.06, 0.0, 0.06];

/// Windows of the size of a card (`w` x `h`) across the picture, in the rows and the columns of the
/// cards found: the others of their section of a deck list are there.
pub fn windows_in_line(found: &[Found], (w, h): (f32, f32), width: f32, height: f32) -> Vec<Rect> {
    let along = |size: f32, limit: f32| {
        let steps = ((limit - size) / (size * LINE_STEP)).max(0.0) as usize;
        (0..=steps).map(move |i| i as f32 * size * LINE_STEP)
    };
    // (once for the cards in the same line)
    let lines = |of: fn(&Rect) -> f32, size: f32| {
        let mut lines: Vec<f32> = vec![];
        for at in found.iter().map(|f| of(&f.rect) - size / 2.0) {
            if !lines.iter().any(|l| (l - at).abs() < size * LINE_STEP) {
                lines.push(at);
            }
        }
        let off = move |at: f32| LINE_OFF.map(|off| at + off * size);
        lines.into_iter().flat_map(off).collect::<Vec<f32>>()
    };
    let rows = lines(|r| r.y + r.h / 2.0, h).into_iter();
    let rows = rows.flat_map(|y| along(w, width).map(move |x| Rect::upright(x, y, w, h)));
    let columns = lines(|r| r.x + r.w / 2.0, w).into_iter();
    let columns = columns.flat_map(|x| along(h, height).map(move |y| Rect::upright(x, y, w, h)));
    rows.chain(columns).collect()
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

/// The sizes of the cards found: a deck builder can show its sections in different ones.
pub fn sizes(found: &[Found]) -> Vec<(f32, f32)> {
    let widths = cluster(found.iter().map(|f| f.rect.w).collect(), 4.0);
    (widths.into_iter())
        .filter_map(|size| {
            let near = |f: &&Found| (f.rect.w - size).abs() <= size * 0.06;
            let same: Vec<Found> = found.iter().filter(near).cloned().collect();
            (!same.is_empty()).then(|| median_size(&same))
        })
        .collect()
}

/// A card found this much smaller than the ones in line with it (area) is likely only a part of the
/// card: e.g. the lines around its artwork, when a badge is over a corner of its sides.
const PART: f32 = 0.93;
/// How far apart the centers of cards in the same row or column can be, in card sizes (a part of a
/// card is not at its center).
const IN_LINE: f32 = 0.15;

/// The cards of a deck list that don't fit with the others: likely a part of a card, or uncertain.
/// With the place where the card should be, of the size of the ones in its row and its column, and
/// in line with them.
pub fn misplaced(found: &[Found]) -> Vec<(usize, Rect)> {
    let center = |r: &Rect| (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let median = |mut values: Vec<f32>| {
        values.sort_by(f32::total_cmp);
        values.get(values.len() / 2).copied()
    };
    let place = |i: usize| {
        let f = &found[i];
        let (x, y) = center(&f.rect);
        let in_line = |near: &dyn Fn(&Rect) -> bool| -> Vec<Found> {
            let others = found.iter().enumerate();
            let others = others.filter(|(j, o)| *j != i && near(&o.rect));
            others.map(|(_, o)| o.clone()).collect()
        };
        let row = in_line(&|o| (center(o).1 - y).abs() <= o.h * IN_LINE);
        let column = in_line(&|o| (center(o).0 - x).abs() <= o.w * IN_LINE);
        if row.is_empty() || column.is_empty() {
            return None;
        }
        let (w, h) = median_size(&[&row[..], &column[..]].concat());
        let is_whole = |r: &Rect| r.w * r.h >= w * h * PART;
        if is_whole(&f.rect) && !f.uncertain {
            return None;
        }
        // (the others can be parts of cards too)
        let whole = |cards: &[Found]| -> Vec<(f32, f32)> {
            let whole = cards.iter().filter(|o| is_whole(&o.rect));
            whole.map(|o| center(&o.rect)).collect()
        };
        let x = median(whole(&column).iter().map(|c| c.0).collect())?;
        let y = median(whole(&row).iter().map(|c| c.1).collect())?;
        Some((i, Rect::upright(x - w / 2.0, y - h / 2.0, w, h)))
    };
    (0..found.len()).filter_map(place).collect()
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

/// The other places of a grid with this step, that has cards of this size at these `values` (in
/// order): between them, and out of them up to the `limit` of the picture.
fn places_along(values: &[f32], step: f32, size: f32, limit: f32) -> Vec<f32> {
    let mut places = vec![];
    let (first, last) = (values[0], values[values.len() - 1]);
    let mut v = first - step;
    while v >= -size * 0.05 {
        places.push(v);
        v -= step;
    }
    // fill the gaps between known positions too
    for pair in values.windows(2) {
        let n = ((pair[1] - pair[0]) / step).round().max(1.0) as usize;
        places.extend((1..n).map(|i| pair[0] + (pair[1] - pair[0]) * i as f32 / n as f32));
    }
    let mut v = last + step;
    while v + size <= limit + size * 0.05 {
        places.push(v);
        v += step;
    }
    places
}

/// The places of a row under the ones of the sections of a deck list (with these tops, of cards of
/// this height): the sections are farther apart than their rows, that have the same step.
fn under_rows(tops: &[f32], h: f32) -> Vec<f32> {
    let mut tops = tops.to_vec();
    tops.sort_by(f32::total_cmp);
    let steps: Vec<f32> = tops.windows(2).map(|w| w[1] - w[0]).collect();
    let same = |step: f32| steps.iter().filter(move |s| (*s - step).abs() <= h * 0.06);
    let step = (steps.iter().copied())
        .filter(|&s| s >= h && same(s).count() >= 2)
        .min_by(f32::total_cmp);
    let Some(step) = step else {
        return vec![];
    };
    (tops.windows(2))
        .filter(|w| w[1] - w[0] >= step + h)
        .map(|w| w[0] + step)
        .collect()
}

/// The places of a row over the first one of a deck list (with these tops, of cards of this height),
/// as far as its other sections are from each other: e.g. the oshi, over the main deck.
fn over_rows(tops: &[f32], h: f32) -> Vec<f32> {
    let mut tops = tops.to_vec();
    tops.sort_by(f32::total_cmp);
    let mut steps: Vec<f32> = (tops.windows(2).map(|w| w[1] - w[0]))
        .filter(|&s| s >= h)
        .collect();
    steps.sort_by(f32::total_cmp);
    steps.dedup_by(|a, b| *a - *b <= h * 0.03);
    // (the rows of a section are the closest, and the grid is extended with their step)
    let over = steps.iter().skip(1).map(|s| tops[0] - s);
    over.filter(|&y| y >= -h * 0.05).collect()
}

/// The left sides of the columns of cards of the same size (`w` x `h`), when most of them line up
/// in a regular grid, with at least `min` in their column and in their row. A few cards can be out
/// of it: e.g. a section of a deck list laid out differently, under the others.
fn regular_columns(cards: &[&Found], (w, h): (f32, f32), min: usize) -> Option<Vec<f32>> {
    // (by their centers: the sides of a card partly under a label can be a bit off)
    let mut xs: Vec<f32> = cards.iter().map(|f| f.rect.x + f.rect.w / 2.0).collect();
    let ys: Vec<f32> = cards.iter().map(|f| f.rect.y + f.rect.h / 2.0).collect();
    xs.sort_by(f32::total_cmp);
    let mut columns: Vec<Vec<f32>> = vec![];
    for x in xs {
        match columns.last_mut() {
            Some(c) if x - c[0] <= w * 0.08 => c.push(x),
            _ => columns.push(vec![x]),
        }
    }
    columns.retain(|c| c.len() >= min);
    let in_columns = columns.iter().map(Vec::len).sum::<usize>();
    let in_rows = (ys.iter())
        .filter(|&y| ys.iter().filter(|&o| (y - o).abs() <= h * 0.08).count() >= min)
        .count();
    let columns: Vec<f32> = (columns.iter())
        .map(|c| c.iter().sum::<f32>() / c.len() as f32 - w / 2.0)
        .collect();
    let most = |n: usize| n * 5 >= cards.len() * 4;
    (columns.len() >= 3 && most(in_columns) && most(in_rows) && pitch(&columns, w).is_some())
        .then_some(columns)
}

/// A list with a card on each line has at least this many cards.
const LIST: usize = 6;

/// Whether cards of the same size (`w` x `h`) are one under the other, apart and in line: a list
/// with what is written on each card next to it.
fn is_list(cards: &[&Found], (w, h): (f32, f32)) -> bool {
    let mut cards: Vec<&Rect> = cards.iter().map(|f| &f.rect).collect();
    cards.sort_by(|a, b| a.y.total_cmp(&b.y));
    let center = |r: &Rect| r.x + r.w / 2.0;
    cards.len() >= LIST
        && cards.iter().all(|r| r.a == 0.0)
        && (cards.windows(2))
            .all(|c| (center(c[0]) - center(c[1])).abs() <= w * 0.06 && c[1].y - c[0].y >= h)
}

/// A row tells that the cards are in a deck list with at least this many of them, the same distance
/// apart. (centers this much off at most, in card sizes: cards laid by hand are more)
const ROW: usize = 4;
const IN_ROW: f32 = 0.04;

/// The places of a row of a deck list.
struct Row {
    top: f32,
    /// the left sides of its places across the picture, and the part of the picture its cards are in
    lefts: Vec<f32>,
    range: RangeInclusive<f32>,
    cards: usize,
}

/// The rows of the cards (`w` x `h`), when most of them are in rows with the same step: a deck list
/// with too few cards to tell its columns, or with rows that don't start at the same place, e.g. next
/// to a large oshi.
fn even_rows(cards: &[&Found], (w, h): (f32, f32), width: f32) -> Option<Vec<Row>> {
    let mut centers: Vec<(f32, f32)> = (cards.iter())
        .map(|f| (f.rect.x + f.rect.w / 2.0, f.rect.y + f.rect.h / 2.0))
        .collect();
    centers.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut rows: Vec<Vec<(f32, f32)>> = vec![];
    for center in centers {
        match rows.last_mut() {
            Some(row) if center.1 - row[row.len() - 1].1 <= h * IN_ROW => row.push(center),
            _ => rows.push(vec![center]),
        }
    }
    for row in &mut rows {
        row.sort_by(|a, b| a.0.total_cmp(&b.0));
    }
    let longest = rows.iter().max_by_key(|row| row.len())?;
    let xs: Vec<f32> = longest.iter().map(|c| c.0).collect();
    let step = pitch(&xs, w).filter(|_| xs.len() >= ROW)?;
    let is_even = |row: &&Vec<(f32, f32)>| {
        let off = |d: f32| (d - (d / step).round().max(1.0) * step).abs();
        row.len() >= 2 && (row.windows(2)).all(|c| off(c[1].0 - c[0].0) <= w * IN_ROW * 2.0)
    };
    let even: usize = rows.iter().filter(is_even).map(Vec::len).sum();
    if !is_even(&longest) || even * 5 < cards.len() * 4 {
        return None;
    }
    // (more exactly, along the whole row)
    let along = xs[xs.len() - 1] - xs[0];
    let step = along / (along / step).round();
    let row = |row: &Vec<(f32, f32)>| {
        let mut lefts: Vec<f32> = row.iter().map(|c| c.0 - w / 2.0).collect();
        let (first, last) = (lefts[0], lefts[lefts.len() - 1]);
        lefts.extend(places_along(&lefts, step, w, width));
        lefts.sort_by(f32::total_cmp);
        let y = row.iter().map(|c| c.1).sum::<f32>() / row.len() as f32;
        Row {
            top: y - h / 2.0,
            lefts,
            range: first - w * 0.08..=last + w * 0.08,
            cards: row.len(),
        }
    };
    Some(rows.iter().map(row).collect())
}

/// Places of a grid of cards of the same size as the cards found with confidence.
/// `true` with the places between cards in regular columns, `false` with the others (that
/// extend the grid, or between cards that are not in a grid). Also if there are columns (fewer
/// cards tell it in a `screenshot`: it is likely a deck list).
pub fn grid_hypotheses(
    found: &[Found],
    width: f32,
    height: f32,
    screenshot: bool,
) -> (Vec<(Rect, bool)>, bool) {
    let sure = found
        .iter()
        .filter(|f| screenshot || f.dist <= 120 && f.second >= f.dist + 50);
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
        // deck lists have regular, tightly aligned columns (their rows can be apart, between
        // sections); piles of cards on a table don't sit on a rigid pixel grid
        let tight_cols = cards
            .iter()
            .all(|f| xs.iter().any(|&x| (f.rect.x - x).abs() <= w * 0.08));
        let mut columns = xs.len() >= 3
            && (xs.len() >= 4 || (ys.len() >= 2 && cards.len() >= xs.len() + 2))
            && tight_cols
            && pitch(&xs, w).is_some();
        if !columns {
            let min = if screenshot { 2 } else { 3 };
            if let Some(regular) = regular_columns(&cards, (w, h), min) {
                xs = regular;
                columns = true;
            }
        }
        // (or only its rows)
        let even = (screenshot && !columns).then(|| even_rows(&cards, (w, h), width));
        let mut even = even.flatten().unwrap_or_default();
        // (a known column tells where a place is better than the step from the cards of its row)
        for left in even.iter_mut().flat_map(|row| &mut row.lefts) {
            if let Some(x) = xs.iter().find(|x| (*x - *left).abs() <= w * 0.08) {
                *left = *x;
            }
        }
        if let Some(longest) = even.iter().max_by_key(|row| row.cards) {
            // (the other rows can be the ones of another deck next to it, in any of the columns)
            let lefts = &longest.lefts;
            xs.retain(|x| lefts.iter().all(|left| (x - left).abs() > w * 0.08));
            xs.extend(lefts);
            xs.sort_by(f32::total_cmp);
            columns = true;
        }
        columns |= screenshot && is_list(&cards, (w, h));
        in_columns |= columns;
        // the part of the picture the cards are in, with the columns of a single card
        let range = |of: fn(&Found) -> f32, size: f32| {
            let (first, last) = cards.iter().fold((f32::MAX, f32::MIN), |(first, last), f| {
                (first.min(of(f)), last.max(of(f)))
            });
            first - size * 0.08..=last + size * 0.08
        };
        let (x_range, y_range) = (range(|f| f.rect.x, w), range(|f| f.rect.y, h));
        let over = if columns { over_rows(&ys, h) } else { vec![] };
        // extend the grid with its step, over the whole picture
        for (values, size, limit) in [(&mut xs, w, width), (&mut ys, h, height)] {
            let Some(step) = pitch(values, size) else {
                continue;
            };
            values.extend(places_along(values, step, size, limit));
        }
        // (the last row of a section can have a single card)
        let under = if columns { under_rows(&ys, h) } else { vec![] };
        let rows = (ys.iter().map(|&y| (y, columns && y_range.contains(&y))))
            .chain(under.into_iter().chain(over).map(|y| (y, false)));
        for (y, between) in rows {
            let even = even.iter().find(|row| (row.top - y).abs() <= h * 0.1);
            let (lefts, x_range) = even.map_or((&xs, &x_range), |row| (&row.lefts, &row.range));
            for &x in lefts {
                out.push((Rect::upright(x, y, w, h), between && x_range.contains(&x)));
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
                covered: None,
                copies: 0,
                under: false,
                beside: None,
                stack: None,
            })
            .into();
        assert_eq!(
            grid_hypotheses(&found, 500.0, 500.0, false),
            (vec![], false)
        );
    }

    fn found(rect: Rect) -> Found {
        Found {
            rect,
            dist: 50,
            entry: 0,
            second: 200,
            uncertain: false,
            shingled: false,
            covered: None,
            copies: 0,
            under: false,
            beside: None,
            stack: None,
        }
    }

    fn places(found: &[Found], screenshot: bool) -> (Vec<(Rect, bool)>, bool) {
        grid_hypotheses(found, 800.0, 800.0, screenshot)
    }

    #[test]
    fn sizes_of_the_sections_of_a_deck_list() {
        let cards = [(100.0, 140.0), (50.0, 70.0), (101.0, 141.0), (50.0, 71.0)]
            .map(|(w, h)| found(Rect::upright(0.0, 0.0, w, h)));
        let mut sizes = sizes(&cards);
        sizes.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!(sizes, [(50.0, 71.0), (101.0, 141.0)]);
    }

    #[test]
    fn windows_in_the_lines_of_a_card() {
        let card = found(Rect::upright(240.0, 320.0, 100.0, 140.0));
        let size = (100.0, 140.0);
        let windows = windows_in_line(std::slice::from_ref(&card), size, 800.0, 800.0);
        let near = |x: f32, y: f32| {
            let place = Rect::upright(x, y, size.0, size.1);
            windows.iter().any(|r| r.iou(&place) > 0.9)
        };
        // the others in its row, and in its column
        assert!([0.0, 120.0, 360.0, 700.0].iter().all(|x| near(*x, 320.0)));
        assert!([0.0, 160.0, 480.0, 660.0].iter().all(|y| near(240.0, *y)));
        assert!(!near(120.0, 160.0));

        // the row of two cards is only looked at once
        let mut other = card.clone();
        other.rect.x = 480.0;
        let both = windows_in_line(&[card, other], size, 800.0, 800.0).len();
        assert!(both > windows.len() && both < windows.len() * 2);
        // no card, no line
        assert!(windows_in_line(&[], size, 800.0, 800.0).is_empty());
    }

    #[test]
    fn cards_that_dont_fit_in_the_grid() {
        // 3 rows of 4 cards
        let mut cards: Vec<Found> = (0..12)
            .map(|i| ((i % 4) as f32 * 120.0, (i / 4) as f32 * 160.0))
            .map(|(x, y)| found(Rect::upright(x, y, 100.0, 140.0)))
            .collect();
        // (a larger one, over them)
        cards.push(found(Rect::upright(0.0, -300.0, 150.0, 210.0)));
        assert_eq!(misplaced(&cards), []);

        // two found from under the bar at their top, in the same row
        cards[5].rect = Rect::upright(123.0, 180.0, 94.0, 118.0);
        cards[6].rect = Rect::upright(243.0, 180.0, 94.0, 118.0);
        // an uncertain one, about where it should be
        cards[8].rect.y += 5.0;
        cards[8].uncertain = true;
        let place = |x: f32, y: f32| Rect::upright(x, y, 100.0, 140.0);
        assert_eq!(
            misplaced(&cards),
            [
                (5, place(120.0, 160.0)),
                (6, place(240.0, 160.0)),
                (8, place(0.0, 320.0)),
            ]
        );

        // there is nothing to tell where a card alone in its row should be
        cards.truncate(9);
        assert!(misplaced(&cards).iter().all(|(i, _)| *i != 8));
    }

    #[test]
    fn columns_with_a_section_out_of_the_grid() {
        // 3 rows of 4 cards, and 2 more under them, between the columns
        let mut cards: Vec<Found> = (0..12)
            .map(|i| ((i % 4) as f32 * 120.0, (i / 4) as f32 * 160.0))
            .chain([(60.0, 600.0), (310.0, 600.0)])
            .map(|(x, y)| found(Rect::upright(20.0 + x, 20.0 + y, 100.0, 140.0)))
            .collect();
        assert!(places(&cards, false).1);
        // the piles of a photo are not in columns
        for (i, card) in cards.iter_mut().enumerate() {
            card.rect.x += [0.0, 25.0, -18.0, 12.0, 31.0][i % 5];
        }
        assert!(!places(&cards, false).1);
    }

    #[test]
    fn fewer_cards_tell_the_columns_of_a_screenshot() {
        let cards = [
            (0, 0),
            (1, 0),
            (3, 0),
            (0, 1),
            (1, 1),
            (3, 2),
            (2, 2),
            (2, 1),
        ]
        .map(|(x, y)| Rect::upright(x as f32 * 120.0, y as f32 * 160.0, 100.0, 140.0));
        let mut cards: Vec<Found> = cards.map(found).into();
        // (one more out of the grid)
        cards.push(found(Rect::upright(60.0, 640.0, 100.0, 140.0)));
        assert!(!places(&cards, false).1);
        let (grid, in_columns) = places(&cards, true);
        assert!(in_columns);
        // a place between the cards, and one out of them
        let at = |x: f32, y: f32| {
            let near = |r: &Rect| (r.x - x).abs() < 5.0 && (r.y - y).abs() < 5.0;
            grid.iter()
                .find(|(r, _)| near(r))
                .map(|(_, between)| *between)
        };
        assert_eq!(at(360.0, 160.0), Some(true));
        assert_eq!(at(480.0, 160.0), Some(false));
    }

    #[test]
    fn even_rows_tell_a_deck_list_with_few_cards() {
        // a row of 6 cards and the start of another one, under cheers next to the oshi
        let at = |x: f32, y: f32| found(Rect::upright(x, y, 100.0, 140.0));
        let mut cards: Vec<Found> = (0..8)
            .map(|i| at((i % 6) as f32 * 110.0, 250.0 + (i / 6) as f32 * 160.0))
            .chain([at(183.0, 50.0), at(293.0, 50.0)])
            .collect();
        let (grid, in_columns) = places(&cards, true);
        assert!(in_columns);
        // the next card of the second row, and a third cheer: each row has its own places
        for (x, y) in [(220.0, 410.0), (403.0, 50.0)] {
            let place = Rect::upright(x, y, 100.0, 140.0);
            assert!(grid.iter().any(|(r, _)| r.iou(&place) > 0.95));
        }
        let in_line = |x: f32| ((x - 183.0) / 110.0).fract().abs() < 0.01;
        assert!(grid.iter().all(|(r, _)| r.y != 50.0 || in_line(r.x)));
        // (it can be a photo)
        assert!(!places(&cards, false).1);
        // cards laid by hand are not as even
        for (i, card) in cards.iter_mut().enumerate() {
            card.rect.x += [0.0, 11.0, -9.0, 6.0, -12.0][i % 5];
        }
        assert!(!places(&cards, true).1);
    }

    #[test]
    fn a_row_with_a_card_under_a_section() {
        // 2 rows of 3 cards, a row with a card that was not found, and another section farther
        let mut cards: Vec<Found> = (0..9)
            .map(|i| ((i % 3) as f32 * 120.0, (i / 3) as f32 * 160.0))
            .chain((0..3).map(|i| (i as f32 * 120.0, 690.0)))
            .map(|(x, y)| found(Rect::upright(x, y, 100.0, 140.0)))
            .collect();
        let under = Rect::upright(0.0, 480.0, 100.0, 140.0);
        let is_place = |cards: &[Found]| {
            let grid = places(cards, true).0;
            grid.iter().any(|(r, _)| r.iou(&under) > 0.95)
        };
        assert!(is_place(&cards));
        // (there is no room for a row)
        cards.iter_mut().skip(9).for_each(|c| c.rect.y = 580.0);
        assert!(!is_place(&cards));
        // (the step of the rows can't be told)
        assert!(under_rows(&[0.0, 160.0, 500.0], 140.0).is_empty());
        assert!(under_rows(&[0.0], 140.0).is_empty());
    }

    #[test]
    fn a_card_over_the_first_section() {
        // the main deck (2 rows of 4 cards), and the cheers a bit farther: the oshi is as far
        let cards: Vec<Found> = (0..8)
            .map(|i| ((i % 4) as f32 * 120.0, 300.0 + (i / 4) as f32 * 150.0))
            .chain([(0.0, 640.0)])
            .map(|(x, y)| found(Rect::upright(x, y, 100.0, 140.0)))
            .collect();
        let oshi = Rect::upright(0.0, 110.0, 100.0, 140.0);
        let grid = places(&cards, true).0;
        let place = grid.iter().find(|(r, _)| r.iou(&oshi) > 0.95);
        // (it is only likely)
        assert!(place.is_some_and(|(_, between)| !between));
        // (the sections are as far as the rows, or there is no room)
        assert!(over_rows(&[300.0, 450.0, 600.0], 140.0).is_empty());
        assert!(over_rows(&[100.0, 250.0, 440.0], 140.0).is_empty());
        assert!(over_rows(&[300.0], 140.0).is_empty());
    }

    #[test]
    fn a_list_with_a_card_on_each_line() {
        // (the sections are farther apart)
        let ys = [0.0, 200.0, 350.0, 500.0, 800.0, 950.0, 1150.0];
        let mut cards = ys.map(|y| found(Rect::upright(20.0, y, 100.0, 140.0)));
        let (grid, in_columns) = places(&cards, true);
        assert!(in_columns);
        // the card that was not found
        let place = Rect::upright(20.0, 650.0, 100.0, 140.0);
        assert!(grid.iter().any(|(r, _)| r.iou(&place) > 0.9));
        // it can also be a photo
        assert!(!places(&cards, false).1);
        // cards over each other, or not in line
        cards[1].rect.y = 100.0;
        assert!(!places(&cards, true).1);
        cards[1].rect = Rect::upright(60.0, 200.0, 100.0, 140.0);
        assert!(!places(&cards, true).1);
        assert!(!places(&cards[2..], true).1);
    }

    #[test]
    fn a_column_with_a_card_is_between_cards() {
        // the last column has a single card, in the first row
        let cards: Vec<Found> = (0..8)
            .map(|i| ((i % 4) as f32 * 120.0, (i / 4) as f32 * 160.0))
            .chain([(480.0, 0.0), (60.0, 640.0)])
            .map(|(x, y)| found(Rect::upright(x, y, 100.0, 140.0)))
            .collect();
        let (grid, in_columns) = places(&cards, true);
        assert!(in_columns);
        let place = Rect::upright(480.0, 160.0, 100.0, 140.0);
        assert!(
            grid.iter()
                .any(|(r, between)| *between && r.iou(&place) > 0.95)
        );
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
