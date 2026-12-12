//! Hashes of the artwork of cards in a picture, to compare with the ones of the illustrations
//! (see [`ArtHash`]: by edge orientations, which change less than the whole card in photos).
//!
//! The card database doesn't have the hashes of the artworks yet: until it does, they are in
//! `art.bin`, made from the images of the card database (see `examples/art_table.rs`), by the
//! `img_hash` of the illustrations.

use crate::integral::Integral;
use crate::rect::Rect;
use hocg_fan_sim_assets_model::ArtHash;
use hocg_fan_sim_assets_model::art_hash::{self, Activity};

/// Size of a record of `art.bin`: the key of the `img_hash`, and the hash.
const RECORD: usize = 8 + art_hash::BYTES;

/// The hash of the artwork of a card, with how much detail it has (a flat area has a hash of
/// its noise).
pub fn hash(img: &Integral, card: &Rect) -> (ArtHash, Activity) {
    let (cols, rows) = art_hash::SAMPLES;
    ArtHash::of_light(&img.light(card, art_hash::WINDOW, cols, rows))
}

/// The key of an `img_hash` in `art.bin` (FNV-1a).
pub fn key(img_hash: &str) -> u64 {
    img_hash.bytes().fold(0xcbf29ce484222325, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    })
}

/// The record of `art.bin` of the hash of an image.
pub fn record(img_hash: &str, art: ArtHash) -> [u8; RECORD] {
    let mut record = [0; RECORD];
    record[..8].copy_from_slice(&key(img_hash).to_le_bytes());
    record[8..].copy_from_slice(&art.to_bytes());
    record
}

/// The hashes of the artworks of the illustrations, by `img_hash`.
pub struct ArtTable(&'static [u8]);

impl ArtTable {
    pub fn bundled() -> Self {
        Self(include_bytes!("art.bin"))
    }

    pub fn get(&self, img_hash: &str) -> Option<ArtHash> {
        let records = self.0.as_chunks::<RECORD>().0;
        let key = key(img_hash);
        // (the records are sorted by key)
        let i = records
            .binary_search_by_key(&key, |r| u64::from_le_bytes(r[..8].try_into().unwrap()))
            .ok()?;
        ArtHash::from_bytes(&records[i][8..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbImage;

    #[test]
    fn same_hash_as_the_card_database() {
        // the hashes of the illustrations are of their whole image
        let card = RgbImage::from_fn(630, 880, |x, y| {
            let v = ((x * 13 + y * 29 + (x * y) / 17) % 251) as u8;
            image::Rgb([v, v / 2, 255 - v])
        });
        let (here, _) = hash(
            &Integral::new(&card),
            &Rect::upright(0.0, 0.0, 630.0, 880.0),
        );
        assert_eq!(here, ArtHash::of_image(630, 880, card.as_raw()));
    }

    #[test]
    fn table_is_sorted() {
        let table = ArtTable::bundled();
        assert_eq!(table.0.len() % RECORD, 0);
        let keys: Vec<u64> = table
            .0
            .as_chunks::<RECORD>()
            .0
            .iter()
            .map(|r| u64::from_le_bytes(r[..8].try_into().unwrap()))
            .collect();
        assert!(keys.windows(2).all(|w| w[0] < w[1]));
    }
}
