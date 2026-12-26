//! Where the cards of a photo are, from what the network (see [`crate::net`]) tells of each place
//! of it: if a card is seen there, where its corners are, and if the next places are of the same
//! card.

use crate::net::{STRIDE, Values};
use crate::quad::Quad;

/// What the network tells of a place, in order: how likely a card is seen there, its corners (from
/// the place, in this many pixels), how far off they can be, how much of the card is seen, and how
/// likely the places to the right and below are of the same card.
const CARD: usize = 0;
const CORNERS: std::ops::Range<usize> = 1..9;
const CORNER: f32 = 64.0;
const FAR: usize = 9;
const RIGHT: usize = 11;
const DOWN: usize = 12;
pub(crate) const OUTPUTS: usize = 13;

/// A card has at least this many places.
const LEAST: u32 = 4;
/// Two places next to each other are linked when they are likely enough of the same card, and their
/// corners are this close (in card sizes); the surest links are first, less so for this much of a
/// distance.
const LINK: f32 = 0.0;
const APART: f32 = 0.5;
const FAR_LINK: f32 = 8.0;
/// Two groups of places are of the same card when their corners are this close, and more for the
/// ones with few places.
const CLOSE: f32 = 0.045;
const LOOSE: f32 = 0.25;

/// How far a side is moved at most to where the places of the card end (in card sizes), and how
/// many places along it are looked at.
const REACH: f32 = 0.12;
const ALONG: usize = 24;
/// How many of these must agree.
const AGREE: usize = 7;

/// The cards of a photo.
pub(crate) struct Map {
    pub width: usize,
    pub height: usize,
    /// which card is seen at each place: its number in the cards from 1, or 0
    pub of: Vec<u16>,
    pub cards: Vec<Quad>,
    /// the size of a place in the photo
    pub place: (f32, f32),
}

type Corners = [f32; 8];

/// The size of a card: the side of a square as large.
fn size(c: &Corners) -> f32 {
    let area: f32 = (0..4)
        .map(|i| {
            let j = (i + 1) % 4;
            c[2 * i] * c[2 * j + 1] - c[2 * j] * c[2 * i + 1]
        })
        .sum();
    (area.abs() / 2.0).max(1.0).sqrt()
}

/// How far the corners of two cards are, and if they are for the second one upside down.
fn distance(a: &Corners, b: &Corners) -> (f32, bool) {
    let far = |turned: usize| {
        (0..8)
            .map(|i| (a[i] - b[(i + turned) % 8]).abs())
            .sum::<f32>()
            / 8.0
    };
    let (same, turned) = (far(0), far(4));
    (same.min(turned), turned < same)
}

/// Some places of the same card: their corners, with how much they count.
struct Group {
    sum: Corners,
    weight: f32,
    size: f32,
    places: u32,
}

fn root(up: &mut [u32], mut i: usize) -> usize {
    while up[i] as usize != i {
        up[i] = up[up[i] as usize];
        i = up[i] as usize;
    }
    i
}

/// The cards, from the output of the network for a photo of this size.
pub(crate) fn locate(out: &Values, (photo_w, photo_h): (f32, f32)) -> Map {
    let (w, h) = (out.width, out.height);
    let corners: Vec<Corners> = (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let values = &out.at(x, y)[CORNERS];
            let here = [x, y].map(|v| (v as f32 + 0.5) * STRIDE as f32);
            std::array::from_fn(|k| values[k] * CORNER + here[k % 2])
        })
        .collect();
    let mut groups: Vec<Group> = (corners.iter().enumerate())
        .map(|(i, corners)| {
            let weight = (-out.at(i % w, i / w)[FAR]).clamp(-10.0, 10.0).exp();
            Group {
                sum: corners.map(|v| v * weight),
                weight,
                size: size(corners),
                places: 1,
            }
        })
        .collect();
    // the links between places next to each other
    let is_card: Vec<bool> = (0..w * h)
        .map(|i| out.at(i % w, i / w)[CARD] > 0.0)
        .collect();
    let mut links: Vec<(f32, u32, u32)> = vec![];
    for a in (0..w * h).filter(|&a| is_card[a]) {
        let (x, y) = (a % w, a / w);
        for (say, b, inside) in [(RIGHT, a + 1, x + 1 < w), (DOWN, a + w, y + 1 < h)] {
            if !inside || !is_card[b] {
                continue;
            }
            let likely = out.at(x, y)[say];
            let least = groups[a].size.min(groups[b].size);
            let far = distance(&corners[a], &corners[b]).0 / least;
            if likely > LINK && far < APART {
                links.push((likely - FAR_LINK * far, a as u32, b as u32));
            }
        }
    }
    links.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    let mut up: Vec<u32> = (0..(w * h) as u32).collect();
    for (_, a, b) in links {
        let (a, b) = (root(&mut up, a as usize), root(&mut up, b as usize));
        if a == b {
            continue;
        }
        let (a, b) = if groups[a].places < groups[b].places {
            (b, a)
        } else {
            (a, b)
        };
        let mean = |g: &Group| g.sum.map(|v| v / g.weight);
        let (far, turned) = distance(&mean(&groups[a]), &mean(&groups[b]));
        let most = CLOSE + LOOSE / ((groups[b].places as f32).sqrt() + 1.0);
        if far > most * groups[a].size.min(groups[b].size) {
            continue;
        }
        let (sum, weight, places) = (groups[b].sum, groups[b].weight, groups[b].places);
        let to = &mut groups[a];
        for (i, v) in to.sum.iter_mut().enumerate() {
            *v += sum[if turned { (i + 4) % 8 } else { i }];
        }
        to.weight += weight;
        to.places += places;
        up[b] = a as u32;
    }
    // the largest ones first
    let mut roots: Vec<usize> = (0..w * h)
        .filter(|&i| is_card[i] && up[i] as usize == i && groups[i].places >= LEAST)
        .collect();
    roots.sort_by_key(|&i| std::cmp::Reverse(groups[i].places));
    roots.truncate(usize::from(u16::MAX) - 1);
    let mut number = vec![0u16; w * h];
    for (i, &root) in roots.iter().enumerate() {
        number[root] = i as u16 + 1;
    }
    let mut of = vec![0u16; w * h];
    let mut places: Vec<Vec<u32>> = vec![vec![]; roots.len()];
    for i in (0..w * h).filter(|&i| is_card[i]) {
        of[i] = number[root(&mut up, i)];
        if of[i] > 0 {
            places[usize::from(of[i]) - 1].push(i as u32);
        }
    }
    let scale = [photo_w / (w * STRIDE) as f32, photo_h / (h * STRIDE) as f32];
    let cards = (roots.iter().zip(&places))
        .map(|(&root, places)| {
            let mean = groups[root].sum.map(|v| v / groups[root].weight);
            let weight = |i: usize| (-out.at(i % w, i / w)[FAR]).clamp(-10.0, 10.0).exp();
            let agreed = agreed(mean, places, &corners, weight);
            Quad(std::array::from_fn(|k| {
                (agreed[2 * k] * scale[0], agreed[2 * k + 1] * scale[1])
            }))
        })
        .collect();
    Map {
        width: w,
        height: h,
        of,
        cards,
        place: (scale[0] * STRIDE as f32, scale[1] * STRIDE as f32),
    }
}

/// The corners most of the places of a card agree on.
fn agreed(
    mut mean: Corners,
    places: &[u32],
    corners: &[Corners],
    weight: impl Fn(usize) -> f32,
) -> Corners {
    for _ in 0..3 {
        let least = 0.02 * size(&mean);
        let (mut sum, mut total) = ([0.0f32; 8], 0.0);
        for &i in places {
            let c = &corners[i as usize];
            let (far, turned) = distance(&mean, c);
            let count = weight(i as usize) / (far + least);
            for (k, v) in sum.iter_mut().enumerate() {
                *v += count * c[if turned { (k + 4) % 8 } else { k }];
            }
            total += count;
        }
        mean = sum.map(|v| v / total.max(1e-9));
    }
    mean
}

impl Map {
    /// Which card is seen somewhere in the photo.
    pub(crate) fn at(&self, x: f32, y: f32) -> u16 {
        let (x, y) = (x / self.place.0, y / self.place.1);
        if x < 0.0 || y < 0.0 || x >= self.width as f32 || y >= self.height as f32 {
            return 0;
        }
        self.of[y as usize * self.width + x as usize]
    }

    /// Where the center of a place is in the photo.
    pub(crate) fn center(&self, place: usize) -> (f32, f32) {
        let at = |i: usize, size: f32| (i as f32 + 0.5) * size;
        let (x, y) = (place % self.width, place / self.width);
        (at(x, self.place.0), at(y, self.place.1))
    }

    /// How much a place is of a card, between the centers of the ones around it.
    fn is_of(&self, card: u16, x: f32, y: f32) -> f32 {
        let (x, y) = (x / self.place.0 - 0.5, y / self.place.1 - 0.5);
        let (fx, fy) = (x - x.floor(), y - y.floor());
        let at = |dx: i32, dy: i32| {
            let (x, y) = (x.floor() as i32 + dx, y.floor() as i32 + dy);
            let inside =
                (0..self.width as i32).contains(&x) && (0..self.height as i32).contains(&y);
            f32::from(inside && self.of[y as usize * self.width + x as usize] == card)
        };
        (at(0, 0) * (1.0 - fx) + at(1, 0) * fx) * (1.0 - fy)
            + (at(0, 1) * (1.0 - fx) + at(1, 1) * fx) * fy
    }

    /// The corners of a card, with its sides moved to where what is seen of it ends when it is
    /// close: they are likely its own (and not the ones of a card over it).
    pub(crate) fn snapped(&self, card: usize) -> Quad {
        let Quad(corners) = self.cards[card];
        let number = card as u16 + 1;
        let place = (self.place.0 + self.place.1) / 2.0;
        let flat: Corners = std::array::from_fn(|i| {
            let (x, y) = corners[i / 2];
            if i % 2 == 0 { x } else { y }
        });
        let size = size(&flat);
        let reach = (REACH * size).max(1.5 * place);
        let center = |k: usize| (0..4).map(|i| flat[2 * i + k]).sum::<f32>() / 4.0;
        let (cx, cy) = (center(0), center(1));
        let step = place / 4.0;
        let steps = (2.0 * reach / step) as usize + 1;
        // each side: a point of it and where it goes
        let sides: [[f32; 4]; 4] = std::array::from_fn(|i| {
            let ((ax, ay), (bx, by)) = (corners[i], corners[(i + 1) % 4]);
            let (dx, dy) = (bx - ax, by - ay);
            let length = dx.hypot(dy).max(1e-6);
            let (mut nx, mut ny) = (dy / length, -dx / length);
            if nx * ((ax + bx) / 2.0 - cx) + ny * ((ay + by) / 2.0 - cy) < 0.0 {
                (nx, ny) = (-nx, -ny);
            }
            // where it ends the closest to the side, along it
            let mut ends: Vec<(f32, f32)> = vec![];
            for k in 0..ALONG {
                let t = 0.06 + 0.88 * k as f32 / (ALONG - 1) as f32;
                let (px, py) = (ax + dx * t, ay + dy * t);
                let mut before = false;
                let mut closest: Option<f32> = None;
                for s in 0..steps {
                    let d = s as f32 * step - reach;
                    let (x, y) = (px + nx * d, py + ny * d);
                    let on = self.is_of(number, x, y) >= 0.5;
                    let inside = x > self.place.0
                        && y > self.place.1
                        && x < (self.width - 1) as f32 * self.place.0
                        && y < (self.height - 1) as f32 * self.place.1;
                    let end = d - step / 2.0;
                    if before && !on && inside && closest.is_none_or(|c| end.abs() < c.abs()) {
                        closest = Some(end);
                    }
                    before = on;
                }
                ends.extend(closest.map(|d| (t, d)));
            }
            let (at_start, at_end) = line(&ends, reach, (0.35 * place).max(0.012 * size))
                .map_or((0.0, 0.0), |(c, slope)| (c, c + slope));
            let (ax, ay) = (ax + nx * at_start, ay + ny * at_start);
            let (bx, by) = (bx + nx * at_end, by + ny * at_end);
            [ax, ay, bx - ax, by - ay]
        });
        // where they cross
        Quad(std::array::from_fn(|i| {
            let ([ax, ay, ux, uy], [bx, by, vx, vy]) = (sides[(i + 3) % 4], sides[i]);
            let across = ux * vy - uy * vx;
            if across.abs() < 1e-3 {
                return corners[i];
            }
            let t = ((bx - ax) * vy - (by - ay) * vx) / across;
            (ax + ux * t, ay + uy * t)
        }))
    }
}

/// The line most of the ends of a side agree on: where it is at the start of the side, and how
/// much further at its end.
fn line(ends: &[(f32, f32)], reach: f32, close: f32) -> Option<(f32, f32)> {
    let near = |(c, slope): (f32, f32)| {
        (ends.iter().copied()).filter(move |(t, d)| (c + slope * t - d).abs() < close)
    };
    let mut best = (0.0, None);
    for (p, a) in ends.iter().enumerate() {
        for b in ends.iter().skip(p + 3).step_by(2) {
            if b.0 - a.0 < 0.25 {
                continue;
            }
            let slope = (b.1 - a.1) / (b.0 - a.0);
            if slope.abs() > reach {
                continue;
            }
            let c = a.1 - slope * a.0;
            let off = ((c + slope / 2.0).abs() + slope.abs()) / reach;
            let count = near((c, slope)).count() as f32 - 0.3 * off;
            if count > best.0 {
                best = (count, Some((c, slope)));
            }
        }
    }
    let (count, Some(line)) = best else {
        return None;
    };
    if count < AGREE as f32 {
        return None;
    }
    // through all of them
    let (mut n, mut st, mut sd, mut stt, mut std) = (0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for (t, d) in near(line) {
        n += 1.0;
        st += t;
        sd += d;
        stt += t * t;
        std += t * d;
    }
    let det = n * stt - st * st;
    if det.abs() < 1e-6 {
        return Some(line);
    }
    let slope = (n * std - st * sd) / det;
    Some(((sd - slope * st) / n, slope))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a network would tell of cards, the last one over the others.
    fn output(cards: &[[f32; 4]], w: usize, h: usize) -> Values {
        let of = |x: usize, y: usize| {
            let at = [x, y].map(|v| (v as f32 + 0.5) * STRIDE as f32);
            cards.iter().rposition(|[cx, cy, cw, ch]| {
                (*cx..cx + cw).contains(&at[0]) && (*cy..cy + ch).contains(&at[1])
            })
        };
        let mut data = vec![];
        for (x, y) in (0..w * h).map(|i| (i % w, i / w)) {
            let mut values = [0.0; OUTPUTS];
            values[CARD] = if of(x, y).is_some() { 5.0 } else { -5.0 };
            if let Some(i) = of(x, y) {
                let [cx, cy, cw, ch] = cards[i];
                let corners = [cx, cy, cx + cw, cy, cx + cw, cy + ch, cx, cy + ch];
                for (k, corner) in corners.into_iter().enumerate() {
                    let here = ([x, y][k % 2] as f32 + 0.5) * STRIDE as f32;
                    values[CORNERS.start + k] = (corner - here) / CORNER;
                }
                values[FAR] = -4.0;
                values[RIGHT] = if x + 1 < w && of(x + 1, y) == Some(i) {
                    5.0
                } else {
                    -5.0
                };
                values[DOWN] = if y + 1 < h && of(x, y + 1) == Some(i) {
                    5.0
                } else {
                    -5.0
                };
            }
            data.extend(values);
        }
        Values {
            width: w,
            height: h,
            channels: OUTPUTS,
            data,
        }
    }

    #[test]
    fn cards_over_each_other_are_told_apart() {
        let cards = [
            [20.0, 30.0, 63.0, 88.0],
            [34.0, 30.0, 63.0, 88.0],
            [120.0, 30.0, 63.0, 88.0],
        ];
        let map = locate(&output(&cards, 50, 40), (400.0, 320.0));
        assert_eq!(map.cards.len(), 3);
        // (the picture is twice as large, and the card partly hidden has the fewest places)
        for (i, [x, y, w, h]) in [(1, cards[1]), (2, cards[2]), (0, cards[0])] {
            let number = map.at(2.0 * x + 8.0, 2.0 * y + 40.0);
            assert_eq!(number == 3, i == 0);
            for quad in [
                map.cards[usize::from(number) - 1],
                map.snapped(usize::from(number) - 1),
            ] {
                let r = quad.rect();
                let off = [r.x - 2.0 * x, r.y - 2.0 * y, r.w - 2.0 * w, r.h - 2.0 * h];
                assert!(off.iter().all(|v| v.abs() < 5.0), "{off:?}");
            }
        }
        assert_eq!(map.at(5.0, 5.0), 0);
    }

    #[test]
    fn sides_are_moved_to_where_the_card_ends() {
        let mut out = output(&[[40.0, 40.0, 84.0, 116.0]], 50, 50);
        // (its corners are off by a few pixels)
        for values in out.data.as_chunks_mut::<OUTPUTS>().0 {
            values[CORNERS.start] += 6.0 / CORNER;
            values[CORNERS.start + 4] += 7.0 / CORNER;
        }
        let map = locate(&out, (200.0, 200.0));
        let Quad(corners) = map.snapped(0);
        let expected = [(40.0, 40.0), (124.0, 40.0), (124.0, 156.0), (40.0, 156.0)];
        for ((x, y), (ex, ey)) in corners.into_iter().zip(expected) {
            assert!((x - ex).hypot(y - ey) < 2.0, "{corners:?}");
        }
    }
}
