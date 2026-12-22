//! The table: the cards of a photo are all as large, and flat on it. From the ones that are seen
//! whole, it is known how the photo was taken, and where the hidden corners of the others are.

use crate::quad::Quad;
use crate::rect::CARD_RATIO;

type Point = (f64, f64);

/// How the table is seen: how much further its right and its bottom are, how much it leans, and how
/// much taller it looks. All zeros from straight above.
type Tilt = [f64; 4];

/// A card can be this far from where it should be (in card widths), and as much larger or smaller:
/// the ones further count less.
const OFF: f64 = 0.03;
/// Photos are more often from straight above.
const STRAIGHT: f64 = 0.02;
const ROUNDS: usize = 12;
/// A corner that is not seen counts this much, when one that is seen counts 1.
const HIDDEN: f64 = 0.05;
/// A card this much larger or smaller than the others (in logarithms) is not on the table.
const OTHER_SIZE: f64 = 0.12;

pub(crate) struct Plane {
    tilt: Tilt,
    /// the width of a card on it
    width: f64,
    /// the middle of the photo, and half of its width
    middle: Point,
    scale: f64,
}

/// The corners of a card one wide, from its middle.
const fn corner(i: usize) -> Point {
    let (x, y) = (0.5, 0.5 / CARD_RATIO as f64);
    [(-x, -y), (x, -y), (x, y), (-x, y)][i]
}

/// Where a card is on the table: its middle, and how much it is turned and larger (a complex number).
struct Placed {
    middle: Point,
    turn: Point,
}

impl Placed {
    /// The one that fits the corners the best, by how much each one counts.
    fn new(corners: &[Point; 4], counts: [f64; 4]) -> Self {
        let total: f64 = counts.iter().sum();
        let mean = |of: &dyn Fn(usize) -> Point| {
            let (x, y) = (0..4).fold((0.0, 0.0), |(x, y), i| {
                (x + counts[i] * of(i).0, y + counts[i] * of(i).1)
            });
            (x / total, y / total)
        };
        let (at, of) = (mean(&|i| corners[i]), mean(&corner));
        let (mut turn, mut size) = ((0.0, 0.0), 0.0);
        for i in 0..4 {
            let (u, v) = (corner(i).0 - of.0, corner(i).1 - of.1);
            let (x, y) = (corners[i].0 - at.0, corners[i].1 - at.1);
            turn.0 += counts[i] * (u * x + v * y);
            turn.1 += counts[i] * (u * y - v * x);
            size += counts[i] * (u * u + v * v);
        }
        let turn = (turn.0 / size, turn.1 / size);
        let to = times(turn, of);
        Self {
            middle: (at.0 - to.0, at.1 - to.1),
            turn,
        }
    }

    fn width(&self) -> f64 {
        self.turn.0.hypot(self.turn.1)
    }

    fn corner(&self, i: usize) -> Point {
        let (x, y) = times(self.turn, corner(i));
        (self.middle.0 + x, self.middle.1 + y)
    }
}

fn times(a: Point, b: Point) -> Point {
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}

/// A place of the photo on the table.
fn on_table((x, y): Point, tilt: &Tilt) -> Point {
    let far = 1.0 + tilt[0] * x + tilt[1] * y;
    let (x, y) = (x / far, y / far);
    (x + tilt[2] * y, (1.0 + tilt[3]) * y)
}

fn in_photo((x, y): Point, tilt: &Tilt) -> Point {
    let y = y / (1.0 + tilt[3]);
    let x = x - tilt[2] * y;
    let far = 1.0 / (1.0 - tilt[0] * x - tilt[1] * y);
    (x * far, y * far)
}

/// How far the cards are from cards of the same size on the table, by how much each one counts: 9
/// numbers for each. With this size.
fn off(tilt: &Tilt, cards: &[[Point; 4]], counts: &[f64]) -> (Vec<f64>, f64) {
    let placed: Vec<_> = (cards.iter())
        .map(|corners| {
            let corners = corners.map(|corner| on_table(corner, tilt));
            (Placed::new(&corners, [1.0; 4]), corners)
        })
        .collect();
    let total: f64 = counts.iter().sum();
    let sizes = placed.iter().zip(counts);
    let size = sizes.map(|((p, _), n)| p.width().ln() * n).sum::<f64>() / total;
    let mut off = Vec::with_capacity(cards.len() * 9);
    for ((card, corners), count) in placed.iter().zip(counts) {
        for (i, corner) in corners.iter().enumerate() {
            let (x, y) = card.corner(i);
            off.push((corner.0 - x) / card.width() * count);
            off.push((corner.1 - y) / card.width() * count);
        }
        off.push((card.width().ln() - size) * count);
    }
    (off, size.exp())
}

impl Plane {
    /// The one these cards are on, all seen whole, in a photo of this size.
    pub(crate) fn through(cards: &[Quad], (w, h): (f32, f32)) -> Option<Self> {
        let middle = (f64::from(w) / 2.0, f64::from(h) / 2.0);
        let scale = middle.0;
        let cards: Vec<_> = (cards.iter())
            .map(|card| {
                let at = |v: f32, middle: f64| (f64::from(v) - middle) / scale;
                card.0.map(|(x, y)| (at(x, middle.0), at(y, middle.1)))
            })
            .collect();
        if cards.is_empty() {
            return None;
        }
        let mut counts = vec![1.0; cards.len()];
        let mut tilt = [0.0; 4];
        for _ in 0..ROUNDS {
            const STEP: f64 = 1e-4;
            let (now, _) = off(&tilt, &cards, &counts);
            let changes: [Vec<f64>; 4] = std::array::from_fn(|i| {
                let mut other = tilt;
                other[i] += STEP;
                let (other, _) = off(&other, &cards, &counts);
                other
                    .iter()
                    .zip(&now)
                    .map(|(a, b)| (a - b) / STEP)
                    .collect()
            });
            let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
            let mut equations: [[f64; 5]; 4] = std::array::from_fn(|i| {
                std::array::from_fn(|j| match changes.get(j) {
                    Some(change) => dot(&changes[i], change),
                    None => dot(&changes[i], &now) + tilt[i] * STRAIGHT.powi(2),
                })
            });
            for (i, equation) in equations.iter_mut().enumerate() {
                equation[i] += STRAIGHT.powi(2);
            }
            for (v, change) in tilt.iter_mut().zip(solved(equations)?) {
                *v -= change;
            }
            // (some are not flat on the table)
            let (each, _) = off(&tilt, &cards, &vec![1.0; cards.len()]);
            for (count, off) in counts.iter_mut().zip(each.as_chunks::<9>().0) {
                let (corners, size) = off.split_at(8);
                let corners = corners.as_chunks::<2>().0.iter();
                let most = (corners.map(|[x, y]| x.hypot(*y))).fold(size[0].abs(), f64::max);
                *count = (OFF / most.max(1e-9)).min(1.0);
            }
        }
        let (_, width) = off(&tilt, &cards, &counts);
        (width.is_finite() && tilt.iter().all(|v| v.is_finite())).then_some(Self {
            tilt,
            width,
            middle,
            scale,
        })
    }

    /// Where a card is, as large as the others, from the corners that are seen. `None` if it is of
    /// another size.
    pub(crate) fn snapped(&self, card: &Quad, seen: [bool; 4]) -> Option<Quad> {
        let corners = card.0.map(|(x, y)| {
            let at = |v: f32, middle: f64| (f64::from(v) - middle) / self.scale;
            on_table((at(x, self.middle.0), at(y, self.middle.1)), &self.tilt)
        });
        let counts = seen.map(|seen| if seen { 1.0 } else { HIDDEN });
        let mut placed = Placed::new(&corners, counts);
        let larger = placed.width() / self.width;
        if !larger.is_finite() || larger.ln().abs() > OTHER_SIZE {
            return None;
        }
        // (around the middle of the corners, by how much they count)
        let total: f64 = counts.iter().sum();
        let mean = (0..4).fold((0.0, 0.0), |(x, y), i| {
            let count = counts[i] / total;
            (x + corner(i).0 * count, y + corner(i).1 * count)
        });
        let turn = (placed.turn.0 / larger, placed.turn.1 / larger);
        let (from, to) = (times(placed.turn, mean), times(turn, mean));
        placed.middle.0 += from.0 - to.0;
        placed.middle.1 += from.1 - to.1;
        placed.turn = turn;
        Some(Quad(std::array::from_fn(|i| {
            let (x, y) = in_photo(placed.corner(i), &self.tilt);
            let at = |v: f64, middle: f64| (v * self.scale + middle) as f32;
            (at(x, self.middle.0), at(y, self.middle.1))
        })))
    }
}

/// The solution of four equations.
fn solved(mut equations: [[f64; 5]; 4]) -> Option<Tilt> {
    for i in 0..4 {
        let largest = (i..4).max_by(|&a, &b| {
            let size = |row: usize| equations[row][i].abs();
            size(a).total_cmp(&size(b))
        })?;
        equations.swap(i, largest);
        let first = equations[i];
        if first[i].abs() < 1e-12 {
            return None;
        }
        for (_, equation) in equations.iter_mut().enumerate().filter(|(j, _)| *j != i) {
            let times = equation[i] / first[i];
            for (v, first) in equation.iter_mut().zip(first) {
                *v -= times * first;
            }
        }
    }
    Some(std::array::from_fn(|i| equations[i][4] / equations[i][i]))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (f32, f32) = (1600.0, 1200.0);

    /// A card on a table seen from an angle.
    fn seen(middle: Point, turned: f64) -> Quad {
        let card = Placed {
            middle,
            turn: (0.15 * turned.cos(), 0.15 * turned.sin()),
        };
        Quad(std::array::from_fn(|i| {
            let (x, y) = in_photo(card.corner(i), &[0.05, 0.25, -0.02, 0.1]);
            ((x * 800.0 + 800.0) as f32, (y * 800.0 + 600.0) as f32)
        }))
    }

    fn far(a: &Quad, b: &Quad) -> f32 {
        let far = |(a, b): ((f32, f32), (f32, f32))| (a.0 - b.0).hypot(a.1 - b.1);
        a.0.into_iter().zip(b.0).map(far).fold(0.0, f32::max)
    }

    #[test]
    fn hidden_corners_are_found_from_the_other_cards() {
        let cards = [
            seen((-0.5, -0.3), 0.0),
            seen((0.4, -0.2), 0.1),
            seen((0.0, 0.3), -0.2),
        ];
        let plane = Plane::through(&cards, SIZE).unwrap();
        let card = seen((-0.3, 0.2), 0.3);
        let mut guess = card;
        for corner in &mut guess.0[2..] {
            corner.1 += 12.0;
        }
        let snapped = plane.snapped(&guess, [true, true, false, false]).unwrap();
        assert!(far(&snapped, &card) < 3.0, "{snapped:?} {card:?}");
        assert!(far(&guess, &card) > 10.0);
    }

    #[test]
    fn a_card_of_another_size_is_not_on_the_table() {
        let cards = [seen((-0.5, -0.3), 0.0), seen((0.4, -0.2), 0.1)];
        let plane = Plane::through(&cards, SIZE).unwrap();
        let card = cards[0].scaled(1.4);
        assert!(plane.snapped(&card, [true; 4]).is_none());
    }

    #[test]
    fn a_card_alone_is_where_it_is() {
        let card = seen((0.1, 0.1), 0.2);
        let plane = Plane::through(&[card], SIZE).unwrap();
        let snapped = plane.snapped(&card, [true; 4]).unwrap();
        assert!(far(&snapped, &card) < 4.0, "{snapped:?} {card:?}");
        assert!(Plane::through(&[], SIZE).is_none());
    }
}
