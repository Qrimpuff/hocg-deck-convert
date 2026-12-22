//! Tells which card is seen with a small neural network (made by `detector/reader.py`): what each
//! part of a card looks like, compared with the same part of all the cards.
//!
//! The codes of the cards are in a file of their own, made from their images: the network does not
//! change for a new card.

use crate::crop::{HEIGHT, Mask, SQUARE, SQUARES, WIDTH, evened};
use crate::hash::{self, HashIndex};
use crate::matcher::SAME_LAYOUT;
use crate::net::{Net, Values};
use hocg_fan_sim_assets_model::CardRarity;
use std::collections::HashMap;

/// The parts of a card, and the numbers of each.
const PARTS: (usize, usize) = (WIDTH / 16, HEIGHT / 16);
const DIMS: usize = 32;
const BYTES: usize = PARTS.0 * PARTS.1 * DIMS / 8;
/// The squares along a part.
const ALONG: usize = 16 / SQUARE;
/// A record of the file of the codes: the key of an `img_hash` (see the recognition file of the
/// assets), then the code.
const RECORD: usize = 8 + BYTES;

/// A code is a bit for each number, the ones of a part together.
type Code = [u8; BYTES];

/// The codes of the cards, from the file made by `detector/export_reader.py`.
pub(crate) struct Codes(HashMap<u64, Code>);

impl Codes {
    pub(crate) fn parse(bytes: &[u8]) -> Option<Self> {
        let (records, rest) = bytes.as_chunks::<RECORD>();
        let records = records.iter().map(|record| {
            let (key, code) = record.split_first_chunk::<8>()?;
            Some((u64::from_le_bytes(*key), code.try_into().ok()?))
        });
        rest.is_empty()
            .then(|| records.collect::<Option<_>>())?
            .map(Self)
    }
}

/// How sure it is that a card is the one it looks the most like (in logarithms): from how much more
/// than the next one, how much more than what is not a card, and how much of it is seen (from the
/// photos of the tests, checked by eye). A card in full view can look less like itself than usual,
/// with a glare or a new way to print it, but it does not look like another one then.
const OF_MARGIN: f32 = 0.8;
const OF_SCORE: f32 = 0.33;
const OF_SEEN: f32 = 0.82;
const ALWAYS: f32 = -1.6;
const ENOUGH: f32 = 8.0;
/// The most common print of a card is told instead of another one with the same artwork, unless it
/// is this much less likely (in logarithms), e.g. when the logo of a promo is seen.
const TIED: f32 = 4.0;

/// An illustration it can tell.
struct Known {
    code: Code,
    entry: usize,
    card: usize,
    /// its most common print with the same artwork (it can be itself), and how much less likely it
    /// can be
    common: usize,
    tied: f32,
}

/// The print to tell for the one that a card looks the most like, from the scores of all of them.
fn print_of<'a>(known: &'a [Known], scores: &[f32], best: usize) -> &'a Known {
    let of = &known[best];
    let is_tied = scores[of.common] > scores[best] - of.tied;
    &known[if is_tied { of.common } else { best }]
}

/// The network, and the cards it can tell.
pub(crate) struct Reader {
    net: Net,
    none: f32,
    known: Vec<Known>,
    /// how many cards there are
    cards: usize,
}

/// How much a card looks like each one: as many times more likely, in logarithms.
#[derive(Clone)]
pub(crate) struct Scores {
    /// by card: the score of its illustration that looks the most like it
    pub of: Vec<f32>,
    /// this illustration, or a more common print of it, in the hash index
    pub entries: Vec<u32>,
}

/// What is told of a card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Told {
    pub card: usize,
    pub entry: usize,
    /// how likely it is to be this one, from 0 to 1
    pub chance: f32,
    /// how much more than another one, in logarithms
    pub margin: f32,
}

impl Reader {
    /// From the weights and the codes, `None` if they are something else.
    pub(crate) fn new(weights: &[u8], codes: &[u8], index: &HashIndex) -> Option<Self> {
        let (net, none) = Net::parse_reader(weights)?;
        let codes = Codes::parse(codes)?;
        if net.outputs() != DIMS {
            return None;
        }
        let entries = &index.entries;
        let (mut known, mut card) = (vec![], 0);
        // (the entries are sorted by card number)
        for (entry, e) in entries.iter().enumerate() {
            if entry > 0 && e.card_number != entries[entry - 1].card_number {
                card += 1;
            }
            let code = codes.0.get(&e.key).copied();
            known.extend(code.map(|code| Known {
                code,
                entry,
                card,
                common: known.len(),
                // (a foil has the same image: only what it is written in can differ)
                tied: match e.rarity {
                    CardRarity::Special => f32::INFINITY,
                    _ => TIED,
                },
            }));
        }
        for i in 0..known.len() {
            let entry = |i: usize| &entries[known[i].entry];
            let from = known.partition_point(|of| of.card < known[i].card);
            let common = (from..known.len())
                .take_while(|&k| known[k].card == known[i].card)
                .filter(|&k| hash::dist(&entry(i).hash, &entry(k).hash) <= SAME_LAYOUT)
                .min_by_key(|&k| (&entry(k).rarity, k));
            known[i].common = common.unwrap_or(i);
        }
        Some(Self {
            net,
            none,
            known,
            cards: card + 1,
        })
    }

    /// What a card looks like, from the colors cut out of a photo and what is seen of it, either
    /// way up.
    pub(crate) fn look(&self, colors: &[u8], mask: &Mask, upside_down: bool) -> Scores {
        let out = self.net.run(Values {
            width: WIDTH,
            height: HEIGHT,
            channels: 4,
            data: evened(colors, mask, upside_down),
        });
        let mut looks = Vec::with_capacity(PARTS.0 * PARTS.1 * DIMS);
        for (part, out) in out.data.as_chunks::<DIMS>().0.iter().enumerate() {
            // (nothing is told by what is hidden)
            let (x, y) = (part % PARTS.0 * ALONG, part / PARTS.0 * ALONG);
            let seen = (0..ALONG * ALONG).filter(|k| {
                let i = (y + k / ALONG) * SQUARES.0 + x + k % ALONG;
                mask[if upside_down { mask.len() - 1 - i } else { i }]
            });
            let seen = (seen.count() as f32 / (ALONG * ALONG) as f32 * 4.0).min(1.0);
            looks.extend(out.iter().map(|v| v * seen));
        }
        self.compare(&looks)
    }

    fn compare(&self, looks: &[f32]) -> Scores {
        // what each byte of a code adds, for all of its values
        let mut tables = vec![[0.0f32; 256]; BYTES];
        for (table, looks) in tables.iter_mut().zip(looks.as_chunks::<8>().0) {
            table[0] = -looks.iter().sum::<f32>();
            for (bit, look) in looks.iter().enumerate() {
                let (known, next) = table.split_at_mut(1 << bit);
                for (next, known) in next.iter_mut().zip(known) {
                    *next = *known + 2.0 * look;
                }
            }
        }
        let score = |known: &Known| {
            let mut sums = [0.0f32; 4];
            for (tables, bytes) in
                (tables.as_chunks::<4>().0.iter()).zip(known.code.as_chunks::<4>().0)
            {
                for i in 0..4 {
                    sums[i] += tables[i][usize::from(bytes[i])];
                }
            }
            sums.iter().sum::<f32>()
        };
        let each: Vec<f32> = self.known.iter().map(score).collect();
        let mut scores = Scores {
            of: vec![f32::MIN; self.cards],
            entries: vec![0; self.cards],
        };
        for (i, known) in self.known.iter().enumerate() {
            if each[i] > scores.of[known.card] {
                scores.of[known.card] = each[i];
                scores.entries[known.card] = print_of(&self.known, &each, i).entry as u32;
            }
        }
        scores
    }

    /// The card that a place looks the most like.
    pub(crate) fn tell(&self, scores: &Scores, seen: f32) -> Told {
        let (mut card, mut best, mut second) = (0, f32::MIN, f32::MIN);
        for (i, &score) in scores.of.iter().enumerate() {
            if score > best {
                second = second.max(best);
                (card, best) = (i, score);
            } else if score > second {
                second = score;
            }
        }
        let margin = best - second;
        let sure = OF_MARGIN * margin.min(ENOUGH)
            + OF_SCORE * (best - self.none).clamp(-ENOUGH, ENOUGH)
            + OF_SEEN * seen.clamp(0.03, 1.0).ln()
            + ALWAYS;
        Told {
            card,
            entry: scores.entries[card] as usize,
            chance: 1.0 / (1.0 + (-sure).exp()),
            margin,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hocg_fan_sim_assets_model::CardsDatabase;
    use hocg_fan_sim_assets_model::recognition::RecognitionTable;

    #[test]
    fn tells_the_common_print_unless_another_one_is_clear() {
        // a common, its foil and a promo with a logo, then a parallel with another artwork
        let known = [(0, TIED), (0, f32::INFINITY), (0, TIED), (3, TIED)];
        let known: Vec<_> = (known.into_iter().enumerate())
            .map(|(entry, (common, tied))| Known {
                code: [0; BYTES],
                entry,
                card: 0,
                common,
                tied,
            })
            .collect();
        let told = |scores: [f32; 4], best| print_of(&known, &scores, best).entry;
        assert_eq!(told([10.0, 9.0, 8.0, 0.0], 0), 0);
        assert_eq!(told([10.0, 30.0, 8.0, 0.0], 1), 0);
        assert_eq!(told([10.0, 9.0, 13.0, 0.0], 2), 0);
        assert_eq!(told([10.0, 9.0, 15.0, 0.0], 2), 2);
        assert_eq!(told([10.0, 9.0, 8.0, 10.5], 3), 3);
    }

    /// Tells the cards of a file of cuts (see `see_pictures`):
    /// `READER=<weights> CODES=<codes> CUTS=<file> HOCG_CARDS_JSON=<hocg_cards.json>`
    #[test]
    #[ignore = "needs a trained network"]
    fn tell_cuts() {
        let read = |name: &str| std::fs::read(std::env::var(name).unwrap()).unwrap();
        let db: CardsDatabase = serde_json::from_slice(&read("HOCG_CARDS_JSON")).unwrap();
        let index = HashIndex::new(&db, &RecognitionTable::default());
        let reader = Reader::new(&read("READER"), &read("CODES"), &index).unwrap();
        println!("{} codes of {} cards", reader.known.len(), reader.cards);
        let cuts = read("CUTS");
        let start = std::time::Instant::now();
        let squares = SQUARES.0 * SQUARES.1;
        let size = 32 + squares + WIDTH * HEIGHT * 3;
        for cut in cuts.chunks_exact(size) {
            let mask = std::array::from_fn(|i| cut[32 + i] == 1);
            let told = [false, true].map(|upside_down| {
                let scores = reader.look(&cut[32 + squares..], &mask, upside_down);
                let seen = mask.iter().filter(|s| **s).count() as f32 / crate::crop::INSIDE as f32;
                reader.tell(&scores, seen)
            });
            println!(
                "{} {:.4} {:.3} | {} {:.4} {:.3}",
                index.entries[told[0].entry].card_number,
                told[0].chance,
                told[0].margin,
                index.entries[told[1].entry].card_number,
                told[1].chance,
                told[1].margin
            );
        }
        let cuts = cuts.len() / size;
        println!("{:?} each way", start.elapsed() / cuts as u32 / 2);
    }
}
