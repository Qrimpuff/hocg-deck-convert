//! Makes `art.bin` and `whole.bin`, the hashes of the artworks of the illustrations and the
//! fingerprints of their whole cards, from the card database and its images (from the `gh-pages`
//! branch of hocg-fan-sim-assets):
//!
//! ```sh
//! cargo run --release -p hocg-deck-convert-picture --example art_table -- <hocg_cards.json> <images folder> picture/src
//! ```

use hocg_fan_sim_assets_model::CardsDatabase;
use std::collections::BTreeMap;
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, db, images, out] = &args[..] else {
        eprintln!("usage: art_table <hocg_cards.json> <images folder> <out folder>");
        std::process::exit(2);
    };
    let db: CardsDatabase = serde_json::from_slice(&std::fs::read(db).unwrap()).unwrap();
    let mut arts = BTreeMap::new();
    let mut wholes = BTreeMap::new();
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
        let img = img.into_rgb8();
        let art = hocg_deck_convert_picture::art_record(&img, &illustration.img_hash);
        let whole = hocg_deck_convert_picture::whole_record(&img, &illustration.img_hash);
        // (sorted by key)
        for (records, record) in [(&mut arts, art), (&mut wholes, whole)] {
            let key = u64::from_le_bytes(record[..8].try_into().unwrap());
            records.insert(key, record);
        }
    }
    for (records, name) in [(&arts, "art.bin"), (&wholes, "whole.bin")] {
        let bytes: Vec<u8> = records.values().flatten().copied().collect();
        std::fs::write(Path::new(out).join(name), bytes).unwrap();
    }
    eprintln!("{} illustrations, {missing} images missing", arts.len());
}
