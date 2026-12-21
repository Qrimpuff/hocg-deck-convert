//! The straight lines of a picture, whichever way they are turned: the pixels next to each other
//! where the light changes the same way (like the LSD detector of von Gioi et al.).

use image::GrayImage;

/// How much the picture is smoothed: the stairs of a sharp line change every way.
const SMOOTH: f32 = 0.7;
/// A change of light smaller than this is noise.
const CHANGE: f32 = 5.0;
/// The light changes the same way within this (the cosine of 22.5 degrees), then of half as much
/// where a curve or a texture was followed.
const SAME_WAY: [f32; 2] = [0.924, 0.981];
/// A line is not wider than this, in pixels, and has its pixels next to each other.
const WIDE: f32 = 6.0;
const FULL: f32 = 0.5;

/// A straight line, by its center.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Segment {
    pub x: f32,
    pub y: f32,
    pub length: f32,
    /// from the left to the right, from 0 to 180 degrees clockwise
    pub angle: f32,
}

impl Segment {
    /// How much another direction is turned from the one of the line, from 0 to 90 degrees.
    pub(crate) fn turned(&self, angle: f32) -> f32 {
        let turned = (self.angle - angle).rem_euclid(180.0);
        turned.min(180.0 - turned)
    }

    /// Where a point is from the center of the line: along it, and across it.
    pub(crate) fn place_of(&self, x: f32, y: f32) -> (f32, f32) {
        let (sin, cos) = self.angle.to_radians().sin_cos();
        let (dx, dy) = (x - self.x, y - self.y);
        (dx * cos + dy * sin, dy * cos - dx * sin)
    }
}

/// How the light changes at a pixel: how much, and which way.
#[derive(Clone, Copy, Default)]
struct Change {
    much: f32,
    way: (f32, f32),
}

/// The lines at least this long.
pub(crate) fn segments(img: &GrayImage, least: f32) -> Vec<Segment> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w < 3 || h < 3 {
        return vec![];
    }
    let img = image::imageops::blur(img, SMOOTH);
    let light = |x: usize, y: usize| f32::from(img.as_raw()[y * w + x]);
    let mut changes = vec![Change::default(); w * h];
    let mut order: Vec<Vec<u32>> = vec![vec![]; 256];
    for y in 0..h - 1 {
        for x in 0..w - 1 {
            let (a, b) = (light(x, y), light(x + 1, y));
            let (c, d) = (light(x, y + 1), light(x + 1, y + 1));
            let (gx, gy) = ((b + d - a - c) / 2.0, (c + d - a - b) / 2.0);
            let much = gx.hypot(gy);
            if much >= CHANGE {
                let way = (gx / much, gy / much);
                changes[y * w + x] = Change { much, way };
                order[(much as usize).min(255)].push((y * w + x) as u32);
            }
        }
    }
    let mut free: Vec<bool> = changes.iter().map(|c| c.much > 0.0).collect();
    let mut found = vec![];
    let mut region = vec![];
    for &start in order.iter().rev().flatten() {
        if !free[start as usize] {
            continue;
        }
        for same in SAME_WAY {
            grow(start as usize, same, w, &changes, &mut free, &mut region);
            if (region.len() as f32) < least {
                break;
            }
            let (segment, width) = line_of(&region, w, &changes);
            let is_line = width <= WIDE && region.len() as f32 >= FULL * segment.length * width;
            if is_line || same == SAME_WAY[1] {
                if is_line && segment.length >= least {
                    found.push(segment);
                }
                break;
            }
            for &i in &region {
                free[i] = true;
            }
        }
    }
    found
}

/// Takes the pixels around one where the light changes the same way.
fn grow(
    start: usize,
    same: f32,
    w: usize,
    changes: &[Change],
    free: &mut [bool],
    region: &mut Vec<usize>,
) {
    region.clear();
    region.push(start);
    free[start] = false;
    let mut sum = changes[start].way;
    let mut next = 0;
    while next < region.len() {
        // (there is nothing on the last row and the last column)
        let at = region[next];
        next += 1;
        let (x, y) = (at % w, at / w);
        for ny in y.saturating_sub(1)..=y + 1 {
            for nx in x.saturating_sub(1)..=x + 1 {
                let i = ny * w + nx;
                if !free[i] {
                    continue;
                }
                let way = changes[i].way;
                if way.0 * sum.0 + way.1 * sum.1 >= same * sum.0.hypot(sum.1) {
                    free[i] = false;
                    region.push(i);
                    sum = (sum.0 + way.0, sum.1 + way.1);
                }
            }
        }
    }
}

/// The line that pixels make, and its width.
fn line_of(region: &[usize], w: usize, changes: &[Change]) -> (Segment, f32) {
    let points =
        || (region.iter()).map(|&i| ((i % w) as f32 + 0.5, (i / w) as f32 + 0.5, changes[i].much));
    let (mut x, mut y, mut sum) = (0.0, 0.0, 0.0);
    for (px, py, much) in points() {
        x += px * much;
        y += py * much;
        sum += much;
    }
    (x, y) = (x / sum, y / sum);
    let (mut xx, mut yy, mut xy) = (0.0, 0.0, 0.0);
    for (px, py, much) in points() {
        xx += much * (px - x).powi(2);
        yy += much * (py - y).powi(2);
        xy += much * (px - x) * (py - y);
    }
    let angle = (2.0 * xy).atan2(xx - yy) / 2.0;
    let mut segment = Segment {
        x,
        y,
        length: 0.0,
        angle: angle.to_degrees().rem_euclid(180.0),
    };
    let (mut along, mut across) = ((0.0f32, 0.0f32), (0.0f32, 0.0f32));
    for (px, py, _) in points() {
        let (u, v) = segment.place_of(px, py);
        along = (along.0.min(u), along.1.max(u));
        across = (across.0.min(v), across.1.max(v));
    }
    let middle = (along.0 + along.1) / 2.0;
    let (sin, cos) = segment.angle.to_radians().sin_cos();
    segment.x += middle * cos;
    segment.y += middle * sin;
    segment.length = along.1 - along.0 + 1.0;
    (segment, across.1 - across.0 + 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Luma;

    #[test]
    fn the_sides_of_a_turned_card_are_lines() {
        let (sin, cos) = 20f32.to_radians().sin_cos();
        let img = GrayImage::from_fn(200, 200, |x, y| {
            let (dx, dy) = (x as f32 - 100.0, y as f32 - 100.0);
            let (u, v) = (dx * cos + dy * sin, dy * cos - dx * sin);
            Luma([if u.abs() < 40.0 && v.abs() < 56.0 {
                200
            } else {
                60
            }])
        });
        let mut found = segments(&img, 30.0);
        found.sort_by(|a, b| b.length.total_cmp(&a.length));
        assert_eq!(found.len(), 4, "{found:?}");
        for (line, (length, angle)) in
            found
                .iter()
                .zip([(112.0, 110.0), (112.0, 110.0), (80.0, 20.0), (80.0, 20.0)])
        {
            assert!((line.length - length).abs() < 6.0, "{line:?}");
            assert!(line.turned(angle) < 2.0, "{line:?}");
        }
    }

    #[test]
    fn a_circle_and_noise_have_no_long_line() {
        let img = GrayImage::from_fn(200, 200, |x, y| {
            let far = (x as f32 - 100.0).hypot(y as f32 - 100.0);
            Luma([if far < 60.0 {
                200
            } else {
                60 + ((x * 7 + y * 13) % 5) as u8
            }])
        });
        assert!(segments(&img, 60.0).is_empty());
    }
}
