//! Runs the small neural networks that find the cards of a photo and tell which ones they are (made
//! by `detector/`), without anything else than loops the compiler can turn into SIMD.
//!
//! Its layers are few and simple: around each place a channel at a time, then across the channels.
//! The values are pixel by pixel (all the channels of a pixel together).

/// The channels computed at once (two SIMD vectors), and the pixels.
const LANES: usize = 8;
const PIXELS: usize = 4;
/// The pictures it reads have sides that are multiples of this, twice at least.
pub(crate) const MULTIPLE: usize = 32;
/// The pixels of the picture along a place of its output.
pub(crate) const STRIDE: usize = 4;
/// The start of the files with their weights.
const MAGIC: &[u8; 4] = b"HCD1";
const READER_MAGIC: &[u8; 4] = b"HCR1";
const COUNTER_MAGIC: &[u8; 4] = b"HCC3";

/// The values of a layer.
#[derive(Clone, Default)]
pub(crate) struct Values {
    pub width: usize,
    pub height: usize,
    pub channels: usize,
    pub data: Vec<f32>,
}

impl Values {
    fn new(width: usize, height: usize, channels: usize) -> Self {
        Self {
            width,
            height,
            channels,
            data: vec![0.0; width * height * channels],
        }
    }

    /// The channels of a pixel.
    pub(crate) fn at(&self, x: usize, y: usize) -> &[f32] {
        &self.data[(y * self.width + x) * self.channels..][..self.channels]
    }

    fn add(&mut self, other: &Self) {
        for (v, o) in self.data.iter_mut().zip(&other.data) {
            *v += o;
        }
    }
}

/// The rows (or columns) of a kernel that are in the picture, from the one before the center.
fn inside(at: usize, kernel: usize, size: usize) -> std::ops::Range<usize> {
    let half = kernel / 2;
    half.saturating_sub(at)..kernel.min(size + half - at)
}

/// Around each place, a channel at a time.
struct Around {
    kernel: usize,
    /// (across and down)
    stride: (usize, usize),
    channels: usize,
    /// the weights of the channels for each place of the kernel, by groups of [`LANES`] channels
    weights: Vec<[f32; LANES]>,
}

impl Around {
    fn run(&self, x: &Values) -> Values {
        let (kernel, half, channels) = (self.kernel, self.kernel / 2, self.channels);
        let mut out = Values::new(
            x.width.div_ceil(self.stride.0),
            x.height.div_ceil(self.stride.1),
            channels,
        );
        // the rows under the kernel, with nothing around the picture
        let row = x.width * channels;
        let side = half * channels;
        let mut rows = vec![0.0f32; kernel * (row + 2 * side)];
        // where the places of the kernel are in them
        let places: Vec<usize> = (0..kernel * kernel)
            .map(|i| i / kernel * (row + 2 * side) + i % kernel * channels)
            .collect();
        for (y, out) in out.data.chunks_exact_mut(out.width * channels).enumerate() {
            for (k, to) in rows.chunks_exact_mut(row + 2 * side).enumerate() {
                let from = (y * self.stride.1 + k).checked_sub(half);
                match from.and_then(|from| x.data.get(from * row..(from + 1) * row)) {
                    Some(from) => to[side..side + row].copy_from_slice(from),
                    None => to.fill(0.0),
                }
            }
            for (i, out) in out.chunks_exact_mut(channels).enumerate() {
                let groups = self.weights.chunks_exact(kernel * kernel);
                let (out, _) = out.as_chunks_mut::<LANES>();
                for (g, (out, weights)) in out.iter_mut().zip(groups).enumerate() {
                    let from = &rows[i * self.stride.0 * channels + g * LANES..];
                    *out = around(from, &places, weights);
                }
            }
        }
        out
    }
}

/// Around each place of a row, a channel at a time, with the places further apart.
struct Along {
    kernel: usize,
    apart: usize,
    channels: usize,
    /// see [`Around`]
    weights: Vec<[f32; LANES]>,
}

impl Along {
    fn run(&self, x: &Values) -> Values {
        let mut out = Values::new(x.width, x.height, self.channels);
        let half = self.kernel / 2;
        for (i, out) in out.data.chunks_exact_mut(self.channels).enumerate() {
            let (at, y) = (i % x.width, i / x.width);
            for k in 0..self.kernel {
                let place = (at + k * self.apart).checked_sub(half * self.apart);
                let Some(place) = place.filter(|&place| place < x.width) else {
                    continue;
                };
                let (from, _) = x.at(place, y).as_chunks::<LANES>();
                let groups = self.weights.chunks_exact(self.kernel);
                let (out, _) = out.as_chunks_mut::<LANES>();
                for ((out, from), weights) in out.iter_mut().zip(from).zip(groups) {
                    for lane in 0..LANES {
                        out[lane] += from[lane] * weights[k][lane];
                    }
                }
            }
        }
        out
    }
}

/// The sum of the values at some places, by their weights.
#[inline(always)]
fn around(from: &[f32], places: &[usize], weights: &[[f32; LANES]]) -> [f32; LANES] {
    let mut sums = [0.0f32; LANES];
    for (&place, weights) in places.iter().zip(weights) {
        let Some(from) = from[place..].first_chunk::<LANES>() else {
            break;
        };
        for lane in 0..LANES {
            sums[lane] += from[lane] * weights[lane];
        }
    }
    sums
}

/// Across the channels of each place.
struct Across {
    from: usize,
    to: usize,
    /// by groups of [`LANES`] outputs: what each input adds to them
    weights: Vec<[f32; LANES]>,
    bias: Vec<[f32; LANES]>,
    /// the negative values are 0
    positive: bool,
}

impl Across {
    fn run(&self, x: &Values) -> Values {
        let mut out = Values::new(x.width, x.height, self.to);
        let (from, to) = (self.from * PIXELS, self.to * PIXELS);
        for (from, to) in (x.data.chunks_exact(from)).zip(out.data.chunks_exact_mut(to)) {
            self.pixels(from, to);
        }
        if !x.data.len().is_multiple_of(from) {
            // (the last ones, with some that were done)
            let (first, first_out) = (x.data.len() - from, out.data.len() - to);
            self.pixels(&x.data[first..], &mut out.data[first_out..]);
        }
        out
    }

    /// [`PIXELS`] at once.
    #[inline(always)]
    fn pixels(&self, from: &[f32], to: &mut [f32]) {
        let (x0, rest) = from.split_at(self.from);
        let (x1, rest) = rest.split_at(self.from);
        let (x2, x3) = rest.split_at(self.from);
        let groups = self.weights.chunks_exact(self.from).zip(&self.bias);
        for (g, (weights, bias)) in groups.enumerate() {
            // (each in its own variable: they all stay in registers)
            let (mut a, mut b, mut c, mut d) = (*bias, *bias, *bias, *bias);
            for ((((w, x0), x1), x2), x3) in weights.iter().zip(x0).zip(x1).zip(x2).zip(x3) {
                add(&mut a, *x0, w);
                add(&mut b, *x1, w);
                add(&mut c, *x2, w);
                add(&mut d, *x3, w);
            }
            for (sums, to) in [a, b, c, d].iter_mut().zip(to.chunks_exact_mut(self.to)) {
                if self.positive {
                    for v in sums.iter_mut() {
                        *v = if *v > 0.0 { *v } else { 0.0 };
                    }
                }
                let to = &mut to[g * LANES..];
                let n = to.len().min(LANES);
                to[..n].copy_from_slice(&sums[..n]);
            }
        }
    }
}

/// Adds some weights as many times.
#[inline(always)]
fn add(sums: &mut [f32; LANES], times: f32, weights: &[f32; LANES]) {
    for lane in 0..LANES {
        sums[lane] += times * weights[lane];
    }
}

/// The first layer: around each place of the picture and across its colors, every other pixel.
struct First {
    colors: usize,
    to: usize,
    /// by groups of [`LANES`] outputs: what each color of each place of the kernel adds to them
    weights: Vec<[f32; LANES]>,
    bias: Vec<[f32; LANES]>,
}

impl First {
    fn run(&self, x: &Values) -> Values {
        const KERNEL: usize = 3;
        const MOST_COLORS: usize = 12;
        let colors = self.colors.min(MOST_COLORS);
        let mut out = Values::new(x.width / 2, x.height / 2, self.to);
        for (i, place) in out.data.chunks_exact_mut(self.to).enumerate() {
            let (cx, cy) = (i % out.width * 2, i / out.width * 2);
            let mut around = [0.0f32; KERNEL * KERNEL * MOST_COLORS];
            let around = &mut around[..KERNEL * KERNEL * colors];
            for ky in inside(cy, KERNEL, x.height) {
                for kx in inside(cx, KERNEL, x.width) {
                    around[(ky * KERNEL + kx) * colors..][..colors]
                        .copy_from_slice(x.at(cx + kx - 1, cy + ky - 1));
                }
            }
            let groups = self.weights.chunks_exact(around.len()).zip(&self.bias);
            let place = place.as_chunks_mut::<LANES>().0.iter_mut();
            for (out, (weights, bias)) in place.zip(groups) {
                let mut sums = *bias;
                for (v, weights) in around.iter().zip(weights) {
                    add(&mut sums, *v, weights);
                }
                *out = sums.map(|v| if v > 0.0 { v } else { 0.0 });
            }
        }
        out
    }
}

enum Layer {
    First(First),
    /// around, then across, added to what it was from when it is of the same size
    Block(Around, Across, bool),
    /// along a row, then across, added to what it was from
    Along(Along, Across),
    /// keeps the values for later
    Keep,
    Across(Across),
    /// twice as large, with the last values kept (through a layer of their own), and what each of
    /// the four places made of one adds
    Larger(Across, Vec<f32>),
}

/// The network: its layers in order.
pub(crate) struct Net {
    layers: Vec<Layer>,
    outputs: usize,
}

/// Reads the numbers of the file.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    /// Some whole numbers.
    fn sizes<const N: usize>(&mut self) -> Option<[usize; N]> {
        let (bytes, rest) = self.0.split_at_checked(N * 2)?;
        self.0 = rest;
        let sizes = bytes.as_chunks::<2>().0;
        Some(std::array::from_fn(|i| u16::from_le_bytes(sizes[i]).into()))
    }

    /// Numbers of 16 bits.
    fn halves(&mut self, n: usize) -> Option<Vec<f32>> {
        let (bytes, rest) = self.0.split_at_checked(n * 2)?;
        self.0 = rest;
        let halves = bytes.as_chunks::<2>().0.iter();
        Some(halves.map(|b| from_half(u16::from_le_bytes(*b))).collect())
    }

    /// The weights of some outputs, output by output, by groups of [`LANES`] outputs.
    fn grouped(&mut self, outputs: usize, each: usize) -> Option<Vec<[f32; LANES]>> {
        let all = self.halves(outputs * each)?;
        let mut groups = vec![[0.0; LANES]; outputs.div_ceil(LANES) * each];
        for (i, v) in all.into_iter().enumerate() {
            let (output, k) = (i / each, i % each);
            groups[output / LANES * each + k][output % LANES] = v;
        }
        Some(groups)
    }

    fn across(&mut self, from: usize, to: usize, positive: bool) -> Option<Across> {
        Some(Across {
            from,
            to,
            weights: self.grouped(to, from)?,
            bias: self.grouped(to, 1)?,
            positive,
        })
    }

    fn first(&mut self, colors: usize, to: usize) -> Option<Layer> {
        Some(Layer::First(First {
            colors,
            to,
            weights: self.grouped(to, 9 * colors)?,
            bias: self.grouped(to, 1)?,
        }))
    }

    fn block(
        &mut self,
        from: usize,
        to: usize,
        kernel: usize,
        stride: (usize, usize),
    ) -> Option<Layer> {
        let around = Around {
            kernel,
            stride,
            channels: from,
            weights: self.grouped(from, kernel * kernel)?,
        };
        let same = from == to && stride == (1, 1);
        Some(Layer::Block(around, self.across(from, to, true)?, same))
    }
}

/// A number of 16 bits (they are never infinite here).
fn from_half(bits: u16) -> f32 {
    let (sign, rest) = (u32::from(bits & 0x8000) << 16, u32::from(bits & 0x7fff));
    // (the exponent is off by 112, except for the smallest ones)
    let value = f32::from_bits(rest << 13) * f32::from_bits((127 + 112) << 23);
    f32::from_bits(value.to_bits() | sign)
}

impl Net {
    /// From the file made by `detector/export.py`, `None` if it is something else.
    pub(crate) fn parse(bytes: &[u8]) -> Option<Self> {
        let mut reader = Reader(bytes.strip_prefix(MAGIC)?);
        // the channels after each of the layers that make it smaller, how many blocks after each,
        // the size of their kernels, the same on the way back, and the outputs
        let (channels, blocks, kernels) = (
            reader.sizes::<5>()?,
            reader.sizes::<4>()?,
            reader.sizes::<4>()?,
        );
        let (back, back_kernels) = (reader.sizes::<3>()?, reader.sizes::<3>()?);
        let [more, outputs] = reader.sizes()?;
        let sizes = channels.iter().chain(&back);
        if sizes
            .into_iter()
            .any(|c| !c.is_multiple_of(LANES) || *c == 0)
        {
            return None;
        }
        let mut layers = vec![reader.first(3, channels[0])?];
        for i in 0..4 {
            let (from, to) = (channels[i], channels[i + 1]);
            layers.push(reader.block(from, to, kernels[i], (2, 2))?);
            for _ in 0..blocks[i] {
                layers.push(reader.block(to, to, kernels[i], (1, 1))?);
            }
            if i < 3 {
                layers.push(Layer::Keep);
            }
        }
        let mut from = channels[4];
        for (i, &to) in back.iter().enumerate() {
            layers.push(Layer::Across(reader.across(from, to, true)?));
            let side = reader.across(channels[3 - i], to, false)?;
            layers.push(Layer::Larger(side, reader.halves(4 * to)?));
            for _ in 0..more {
                layers.push(reader.block(to, to, back_kernels[i], (1, 1))?);
            }
            from = to;
        }
        layers.push(Layer::Across(reader.across(from, outputs, false)?));
        reader.0.is_empty().then_some(Self { layers, outputs })
    }

    /// The one that tells which card is seen, with how much a card must look like one to be one.
    pub(crate) fn parse_reader(bytes: &[u8]) -> Option<(Self, f32)> {
        let mut reader = Reader(bytes.strip_prefix(READER_MAGIC)?);
        let channels = reader.sizes::<4>()?;
        let (blocks, kernels) = (reader.sizes::<3>()?, reader.sizes::<3>()?);
        let [outputs] = reader.sizes()?;
        if (channels.iter()).any(|c| !c.is_multiple_of(LANES) || *c == 0) {
            return None;
        }
        let mut layers = vec![reader.first(4, channels[0])?];
        for i in 0..3 {
            let (from, to) = (channels[i], channels[i + 1]);
            layers.push(reader.block(from, to, kernels[i], (2, 2))?);
            for _ in 0..blocks[i] {
                layers.push(reader.block(to, to, kernels[i], (1, 1))?);
            }
        }
        layers.push(Layer::Across(reader.across(channels[3], outputs, false)?));
        let none = *reader.halves(1)?.first()?;
        (reader.0.is_empty()).then_some((Self { layers, outputs }, none))
    }

    /// The three that count the copies on a side of a card: what each place looks like, to compare it
    /// with the card (`looks` numbers), what is seen, and where the copies are, from what is seen in
    /// the `rows` places of a column and how alike they are (`alike` numbers).
    pub(crate) fn parse_counter(
        bytes: &[u8],
        colors: usize,
        looks: usize,
        rows: usize,
        alike: usize,
    ) -> Option<[Self; 3]> {
        const LOOK: [usize; 2] = [16, 24];
        let mut reader = Reader(bytes.strip_prefix(COUNTER_MAGIC)?);
        let channels = reader.sizes::<4>()?;
        let (blocks, kernels) = (reader.sizes::<2>()?, reader.sizes::<3>()?);
        let apart = reader.sizes::<8>()?;
        if (channels.iter()).any(|c| !c.is_multiple_of(LANES) || *c == 0) {
            return None;
        }
        let look = vec![
            reader.first(3, LOOK[0])?,
            reader.block(LOOK[0], LOOK[1], 3, (1, 1))?,
            Layer::Across(reader.across(LOOK[1], looks, false)?),
        ];
        let mut seen = vec![reader.first(colors, channels[0])?];
        for i in 0..2 {
            let (from, to) = (channels[i], channels[i + 1]);
            seen.push(reader.block(from, to, kernels[i], (1, 2))?);
            for _ in 0..blocks[i] {
                seen.push(reader.block(to, to, kernels[i], (1, 1))?);
            }
        }
        let to = channels[3];
        let from = (channels[2] + alike) * rows;
        let mut copies = vec![Layer::Across(reader.across(from, to, true)?)];
        for apart in apart {
            let along = Along {
                kernel: kernels[2],
                apart,
                channels: to,
                weights: reader.grouped(to, kernels[2])?,
            };
            copies.push(Layer::Along(along, reader.across(to, to, true)?));
        }
        copies.push(Layer::Across(reader.across(to, 1, false)?));
        let net = |layers, outputs| Self { layers, outputs };
        (reader.0.is_empty()).then(|| [net(look, looks), net(seen, channels[2]), net(copies, 1)])
    }

    /// All the layers at once.
    pub(crate) fn run(&self, values: Values) -> Values {
        let mut run = Run {
            next: 0,
            values,
            kept: vec![],
        };
        loop {
            if let Some(out) = run.step(self) {
                return out;
            }
        }
    }

    pub(crate) fn outputs(&self) -> usize {
        self.outputs
    }
}

/// The network on a picture, a layer at a time.
pub(crate) struct Run {
    next: usize,
    values: Values,
    kept: Vec<Values>,
}

impl Run {
    /// From RGB pixels, with sides that are multiples of [`MULTIPLE`].
    pub(crate) fn new(width: usize, height: usize, rgb: &[u8]) -> Self {
        debug_assert!(width.is_multiple_of(MULTIPLE) && height.is_multiple_of(MULTIPLE));
        Self {
            next: 0,
            values: Values {
                width,
                height,
                channels: 3,
                data: rgb.iter().map(|&v| f32::from(v) / 127.5 - 1.0).collect(),
            },
            kept: vec![],
        }
    }

    /// From 0 to 1.
    pub(crate) fn progress(&self, net: &Net) -> f32 {
        self.next as f32 / net.layers.len() as f32
    }

    /// Runs the next layer. Returns the output when it was the last one.
    pub(crate) fn step(&mut self, net: &Net) -> Option<Values> {
        if let Some(layer) = net.layers.get(self.next) {
            self.next += 1;
            let x = &self.values;
            self.values = match layer {
                Layer::First(first) => first.run(x),
                Layer::Block(around, across, same) => {
                    let mut y = across.run(&around.run(x));
                    if *same {
                        y.add(x);
                    }
                    y
                }
                Layer::Along(along, across) => {
                    let mut y = across.run(&along.run(x));
                    y.add(x);
                    y
                }
                Layer::Keep => {
                    self.kept.push(x.clone());
                    return None;
                }
                Layer::Across(across) => across.run(x),
                Layer::Larger(side, places) => {
                    let mut y = side.run(&self.kept.pop()?);
                    add_larger(&mut y, x, places);
                    y
                }
            };
        }
        (self.next == net.layers.len()).then(|| std::mem::take(&mut self.values))
    }
}

/// Adds values half as large, each one over four places, and what is of each of the four.
fn add_larger(y: &mut Values, x: &Values, places: &[f32]) {
    let channels = x.channels;
    for (row, out) in (y.data.chunks_exact_mut(y.width * channels)).enumerate() {
        let from = &x.data[row / 2 * x.width * channels..][..x.width * channels];
        let of_row = &places[row % 2 * channels * 2..][..channels * 2];
        let pairs = out.chunks_exact_mut(channels * 2);
        for (pair, from) in pairs.zip(from.chunks_exact(channels)) {
            let (left, right) = pair.split_at_mut(channels);
            for ((l, r), v) in left.iter_mut().zip(right).zip(from) {
                *l += v;
                *r += v;
            }
            for (v, place) in pair.iter_mut().zip(of_row) {
                *v += place;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_16_bits() {
        for (bits, value) in [
            (0x0000, 0.0),
            (0x3c00, 1.0),
            (0xc000, -2.0),
            (0x3555, 0.333_251_95),
            (0x7bff, 65504.0),
            (0x0001, 5.960_464_5e-8),
        ] {
            assert_eq!(from_half(bits), value);
        }
    }

    /// With the files of `detector/`: the weights, and a picture with what PyTorch makes of it.
    #[test]
    #[ignore = "needs a trained network"]
    fn same_as_pytorch() {
        let read = |name: &str| std::fs::read(std::env::var(name).unwrap()).unwrap();
        let net = Net::parse(&read("NET")).unwrap();
        let expected = read("NET_EXPECTED");
        let (size, rest) = expected.split_at(8);
        let [w, h] =
            [0, 4].map(|i| i32::from_le_bytes(size[i..i + 4].try_into().unwrap()) as usize);
        let (rgb, output) = rest.split_at(w * h * 3);
        for _ in 0..5 {
            let start = std::time::Instant::now();
            let mut run = Run::new(w, h, rgb);
            let (mut slowest, mut last) = (0.0f32, start);
            let out = loop {
                let out = run.step(&net);
                slowest = slowest.max(last.elapsed().as_secs_f32());
                last = std::time::Instant::now();
                if let Some(out) = out {
                    break out;
                }
            };
            println!("{:?}, the slowest layer {slowest:.4} s", start.elapsed());
            assert_eq!((out.width, out.height), (w / STRIDE, h / STRIDE));
            let output = output
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b));
            let off = output
                .zip(&out.data)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            // (the weights are rounded)
            assert!(off < 0.1, "off by {off}");
        }
    }
}
