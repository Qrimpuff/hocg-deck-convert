//! The light of a whole picture, to hash many windows of a size across it quickly.
//!
//! The windows of a size, turned the same way, mostly look at the same samples of the picture: how
//! the light changes is computed once for all of them, with the sums of each direction up to each
//! sample. The areas of a window are then differences of these sums, whatever their size. A window
//! is moved to the closest samples, by half of one at most (about a hundredth of a card).

use crate::art::directions;
use crate::integral::Integral;
use crate::rect::Rect;

/// The samples computed at once.
const WIDTH: usize = 48;
const DIRECTIONS: usize = 4;
/// How far out of the picture the windows can be, in their width and height.
const OUT: (f32, f32) = (0.3, 0.45);
/// The windows of a size hashed one by one, before it is worth to compute the whole picture.
const FEW: u32 = 40;

/// What is looked at in a window.
pub(crate) struct Areas<const COLS: usize, const ROWS: usize> {
    /// The samples along an area.
    pub cell: usize,
    /// The part of the window they are on: left, top, width, height.
    pub part: [f32; 4],
    /// The samples on the sides don't count.
    pub inside: bool,
    /// How the light is seen, and how precisely its changes are kept.
    pub light: fn(f32) -> f32,
    pub precision: f32,
}

/// How much the light changes towards each direction, in the areas of a window.
pub(crate) type Changes<const COLS: usize, const ROWS: usize> = [[[f32; DIRECTIONS]; COLS]; ROWS];

/// The changes of the light of a picture, for the windows of a size.
struct Field {
    /// the size of the windows, and how they are turned
    size: (f32, f32),
    sin_cos: (f32, f32),
    /// where the first sample is (in the picture turned like the windows), and between them
    first: (f32, f32),
    pitch: (f32, f32),
    cols: usize,
    rows: usize,
    /// the sums of the changes of the samples above, at the left (they overflow, but their
    /// differences are right)
    sums: Vec<[u32; DIRECTIONS]>,
}

impl Field {
    fn new<const COLS: usize, const ROWS: usize>(
        img: &Integral,
        window: &Rect,
        areas: &Areas<COLS, ROWS>,
    ) -> Self {
        let (w, h) = (window.w, window.h);
        let (sin, cos) = window.a.to_radians().sin_cos();
        let [_, _, part_w, part_h] = areas.part;
        let pitch = (
            w * part_w / (COLS * areas.cell) as f32,
            h * part_h / (ROWS * areas.cell) as f32,
        );
        // the picture, turned
        let (img_w, img_h) = img.size();
        let corners = [(0.0, 0.0), (img_w, 0.0), (0.0, img_h), (img_w, img_h)]
            .map(|(x, y)| (x * cos + y * sin, y * cos - x * sin));
        let ends = |values: [f32; 4], out: f32| {
            let (least, most) = (values.iter()).fold((f32::MAX, f32::MIN), |(least, most), &v| {
                (least.min(v), most.max(v))
            });
            (least - out, most + out)
        };
        let (left, right) = ends(corners.map(|c| c.0), OUT.0 * w);
        let (top, bottom) = ends(corners.map(|c| c.1), OUT.1 * h);
        let blocks = ((right - left) / pitch.0 / WIDTH as f32).ceil().max(1.0) as usize;
        let cols = blocks * WIDTH;
        let rows = ((bottom - top) / pitch.1).ceil().max(1.0) as usize;

        let mut light = vec![0.0f32; cols * rows];
        let mut block_light = vec![0.0f32; WIDTH * rows];
        let (block_w, block_h) = (pitch.0 * WIDTH as f32, pitch.1 * rows as f32);
        for block in 0..blocks {
            let (u, v) = (left + (block as f32 + 0.5) * block_w, top + 0.5 * block_h);
            let place = Rect {
                x: u * cos - v * sin - block_w / 2.0,
                y: u * sin + v * cos - block_h / 2.0,
                w: block_w,
                h: block_h,
                a: window.a,
            };
            img.light_into::<WIDTH>(&place, 0.0, [0.0, 0.0, 1.0, 1.0], rows, &mut block_light);
            let (from, _) = block_light.as_chunks::<WIDTH>();
            for (from, to) in from.iter().zip(light.chunks_exact_mut(cols)) {
                let to = &mut to[block * WIDTH..(block + 1) * WIDTH];
                for (to, &from) in to.iter_mut().zip(from) {
                    *to = (areas.light)(from);
                }
            }
        }

        let stride = cols + 1;
        let mut sums = vec![[0u32; DIRECTIONS]; stride * (rows + 1)];
        for y in 0..rows {
            let mut row = [0u32; DIRECTIONS];
            for block in 0..blocks {
                let at = y * cols + block * WIDTH;
                let (mut right, mut down) = ([0.0f32; WIDTH], [0.0f32; WIDTH]);
                if y > 0 && y + 1 < rows {
                    let (first, last) = (
                        usize::from(block == 0),
                        WIDTH - usize::from(block + 1 == blocks),
                    );
                    for x in first..last {
                        right[x] = light[at + x + 1] - light[at + x - 1];
                    }
                    let (above, below) =
                        (&light[at - cols..][..WIDTH], &light[at + cols..][..WIDTH]);
                    for x in 0..WIDTH {
                        down[x] = below[x] - above[x];
                    }
                }
                let (bins, next, change) = directions(&right, &down);
                let (mut own, mut other) = ([0u32; WIDTH], [0u32; WIDTH]);
                for x in 0..WIDTH {
                    let change = change[x] * areas.precision;
                    own[x] = ((1.0 - next[x]) * change) as u32;
                    other[x] = (next[x] * change) as u32;
                }
                let above = y * stride + block * WIDTH + 1;
                for x in 0..WIDTH {
                    let bin = bins[x] as usize;
                    row[bin % DIRECTIONS] = row[bin % DIRECTIONS].wrapping_add(own[x]);
                    let bin = (bin + 1) % DIRECTIONS;
                    row[bin] = row[bin].wrapping_add(other[x]);
                    let above_sums = sums[above + x];
                    sums[above + stride + x] =
                        std::array::from_fn(|d| above_sums[d].wrapping_add(row[d]));
                }
            }
        }
        Self {
            size: (w, h),
            sin_cos: (sin, cos),
            first: (left, top),
            pitch,
            cols,
            rows,
            sums,
        }
    }

    /// The changes in the areas of a window moved to the closest samples, if it is inside.
    fn changes<const COLS: usize, const ROWS: usize>(
        &self,
        window: &Rect,
        areas: &Areas<COLS, ROWS>,
    ) -> Option<(Rect, Changes<COLS, ROWS>)> {
        let ((w, h), (sin, cos)) = (self.size, self.sin_cos);
        let (cx, cy) = (window.x + w / 2.0, window.y + h / 2.0);
        let left = cx * cos + cy * sin - w / 2.0 + w * areas.part[0];
        let top = cy * cos - cx * sin - h / 2.0 + h * areas.part[1];
        let column = ((left - self.first.0) / self.pitch.0 + 0.5).floor();
        let row = ((top - self.first.1) / self.pitch.1 + 0.5).floor();
        if column < 0.0
            || row < 0.0
            || column as usize + COLS * areas.cell > self.cols
            || row as usize + ROWS * areas.cell > self.rows
        {
            return None;
        }
        let (u, v) = (
            self.first.0 + column * self.pitch.0 - left,
            self.first.1 + row * self.pitch.1 - top,
        );
        let moved = Rect {
            x: window.x + u * cos - v * sin,
            y: window.y + u * sin + v * cos,
            ..*window
        };
        let (column, row) = (column as usize, row as usize);
        // the first sample of an area
        let start = |i: usize, count: usize| {
            let side = match i {
                _ if !areas.inside => 0,
                0 => 1,
                i if i == count => -1,
                _ => 0,
            };
            (i * areas.cell).wrapping_add_signed(side)
        };
        let line = |j: usize| -> [[[u32; DIRECTIONS]; 2]; COLS] {
            let at = (row + start(j, ROWS)) * (self.cols + 1) + column;
            let line = &self.sums[at..at + COLS * areas.cell + 1];
            std::array::from_fn(|i| [line[start(i, COLS)], line[start(i + 1, COLS)]])
        };
        let mut above = line(0);
        let scale = 1.0 / areas.precision;
        let changes = std::array::from_fn(|j| {
            let below = line(j + 1);
            let changes = std::array::from_fn(|i| {
                let ([a, b], [c, d]) = (above[i], below[i]);
                std::array::from_fn(|k| {
                    let sum = (d[k].wrapping_sub(c[k])).wrapping_sub(b[k].wrapping_sub(a[k]));
                    sum as f32 * scale
                })
            });
            above = below;
            changes
        });
        Some((moved, changes))
    }
}

/// The windows hashed with the light of the whole picture, when many of a size follow each other.
#[derive(Default)]
pub(crate) struct Fields {
    /// the size of the last windows, how they are turned, and how many there were
    last: (f32, f32, f32),
    count: u32,
    field: Option<Field>,
}

impl Fields {
    /// The changes of the light in the areas of a window moved a bit, or `None` when it has to be
    /// looked at alone.
    pub(crate) fn changes<const COLS: usize, const ROWS: usize>(
        &mut self,
        img: &Integral,
        window: &Rect,
        areas: &Areas<COLS, ROWS>,
    ) -> Option<(Rect, Changes<COLS, ROWS>)> {
        let size = (window.w, window.h, window.a);
        if size != self.last {
            (self.last, self.count, self.field) = (size, 0, None);
        }
        self.count += 1;
        if self.count <= FEW {
            return None;
        }
        (self.field)
            .get_or_insert_with(|| Field::new(img, window, areas))
            .changes(window, areas)
    }
}
