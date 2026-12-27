//! Tells where a card is exactly, and if it is upside down, with a small neural network (made by
//! `detector/placer.py`): the finder only knows it roughly.

use crate::crop::{HEIGHT, Mask, WIDTH, evened};
use crate::net::{Net, Values};
use crate::quad::Quad;
use crate::rect::CARD_RATIO;

/// What must be seen around the card, in card widths.
pub(crate) const AROUND: f32 = 0.12;
/// How far the eight coordinates of the corners are from where they should be, how much each part of
/// the picture knows about each of them, then if the card is upside down, and how much it knows
/// about it.
const OUTPUTS: usize = 18;
/// (in card widths)
const SCALE: f32 = 8.0;
/// The furthest the corners can be.
const FURTHEST: f32 = 0.3;

pub(crate) struct Placer(Net);

impl Placer {
    pub(crate) fn parse(weights: &[u8]) -> Option<Self> {
        let (net, _) = Net::parse_reader(weights)?;
        (net.outputs() == OUTPUTS).then_some(Self(net))
    }

    /// Where a card is, from the colors around where it was found, and how surely it is upside down.
    pub(crate) fn place(&self, colors: &[u8], mask: &Mask, quad: &Quad) -> (Quad, f32) {
        let out = self.0.run(Values {
            width: WIDTH,
            height: HEIGHT,
            channels: 4,
            data: evened(colors, mask, false),
        });
        let parts = || out.data.as_chunks::<OUTPUTS>().0.iter();
        // (each number is the mean of what the parts tell, by how much they know)
        let told = |value: usize, knows: usize| {
            let most = parts().map(|part| part[knows]).fold(f32::MIN, f32::max);
            let (sum, total) = parts().fold((0.0, 0.0), |(sum, total), part| {
                let counts = (part[knows] - most).exp();
                (sum + counts * part[value], total + counts)
            });
            sum / total
        };
        let places = quad.places();
        let corners = std::array::from_fn(|i| {
            let (u, v) = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)][i];
            let [x, y] =
                [2 * i, 2 * i + 1].map(|k| (told(k, 8 + k) / SCALE).clamp(-FURTHEST, FURTHEST));
            places.at(u + x, v + y * CARD_RATIO)
        });
        (Quad(corners), told(16, 17))
    }
}
