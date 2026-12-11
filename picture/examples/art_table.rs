//! Makes `src/art.bin`, the hashes of the artworks of the illustrations, from the card database
//! and its images (from the `gh-pages` branch of hocg-fan-sim-assets):
//!
//! ```sh
//! cargo run --release -p hocg-deck-convert-picture --example art_table -- <hocg_cards.json> <images folder> picture/src/art.bin
//! ```

use hocg_fan_sim_assets_model::CardsDatabase;
use std::collections::BTreeMap;
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, db, images, out] = &args[..] else {
        eprintln!("usage: art_table <hocg_cards.json> <images folder> <art.bin>");
        std::process::exit(2);
    };
    let db: CardsDatabase = serde_json::from_slice(&std::fs::read(db).unwrap()).unwrap();
    let mut records = BTreeMap::new();
    let mut missing = 0;
    for illustration in db.values().flat_map(|card| &card.illustrations) {
        if illustration.img_hash.is_empty() {
            continue;
        }
        // the image the `img_hash` is of (JP in `img/`, EN-only in sibling `img_en/`)
        let img_dir = Path::new(images);
        let img_en_dir = img_dir
            .parent()
            .map(|p| p.join("img_en"))
            .unwrap_or_else(|| img_dir.join("img_en"));
        let candidates = [
            illustration
                .img_path
                .japanese
                .as_ref()
                .map(|p| img_dir.join(p)),
            illustration
                .img_path
                .english
                .as_ref()
                .map(|p| img_en_dir.join(p)),
            illustration
                .img_path
                .english
                .as_ref()
                .map(|p| img_dir.join(p)),
        ];
        let Some(img) = candidates
            .into_iter()
            .flatten()
            .find_map(|p| image::open(p).ok())
        else {
            missing += 1;
            continue;
        };
        let record =
            hocg_deck_convert_picture::art_record(&img.into_rgb8(), &illustration.img_hash);
        // (sorted by key)
        records.insert(u64::from_le_bytes(record[..8].try_into().unwrap()), record);
    }
    let bytes: Vec<u8> = records.values().flatten().copied().collect();
    std::fs::write(out, bytes).unwrap();
    eprintln!("{} artworks, {missing} images missing", records.len());
}
