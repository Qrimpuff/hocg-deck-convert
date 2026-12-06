use std::{error::Error, ops::Not};

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::sources::DeckOrPile;
use crate::{CardLanguage, DeckType};

use super::deck_file::{DeckFileExport, DeckFileImport};
use super::{CardsDatabase, CommonCard, CommonDeck, DeckLike, MergeCommonCards};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OshiCard(String, u32);

impl OshiCard {
    pub fn from_common_card(card: CommonCard, db: &CardsDatabase) -> Self {
        OshiCard(card.card_number.clone(), card.delta_art_index(db))
    }

    pub fn to_common_card(value: Self, db: &CardsDatabase) -> CommonCard {
        CommonCard::from_card_number_and_delta_art_index(value.0, value.1, 1, db)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DeckCard(String, u32, u32);

impl DeckCard {
    pub fn from_common_card(card: CommonCard, db: &CardsDatabase) -> Self {
        DeckCard(
            card.card_number.clone(),
            card.amount,
            card.delta_art_index(db),
        )
    }

    pub fn to_common_card(value: Self, db: &CardsDatabase) -> CommonCard {
        CommonCard::from_card_number_and_delta_art_index(value.0, value.2, value.1, db)
    }

    pub fn build_custom_deck(cards: Vec<CommonCard>, db: &CardsDatabase) -> Vec<DeckCard> {
        cards
            .merge_delta(db)
            .into_iter()
            .map(|c| DeckCard::from_common_card(c, db))
            .collect()
    }

    pub fn build_common_deck(cards: Vec<DeckCard>, db: &CardsDatabase) -> Vec<CommonCard> {
        cards
            .into_iter()
            .map(|c| DeckCard::to_common_card(c, db))
            .collect::<Vec<_>>()
            .merge()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Deck {
    // always exported: holoDelta reads `deckName` without checking that it exists.
    // Optional on import, so files without it still load.
    deck_name: Option<String>,
    oshi: OshiCard,
    deck: Vec<DeckCard>,
    cheer_deck: Vec<DeckCard>,
}

impl Deck {
    pub fn from_file(bytes: &[u8]) -> Result<Self, Box<dyn Error>> {
        Ok(serde_json::from_slice(bytes)?)
    }

    pub fn from_text(text: &str) -> Result<Self, Box<dyn Error>> {
        Ok(serde_json::from_str(text)?)
    }

    pub fn to_file(&self) -> Result<Vec<u8>, Box<dyn Error>> {
        Ok(serde_json::to_vec(&self)?)
    }

    pub fn to_text(&self) -> Result<String, Box<dyn Error>> {
        Ok(serde_json::to_string(&self)?)
    }

    pub fn from_common_deck(deck: CommonDeck, db: &CardsDatabase) -> Option<Self> {
        Some(Deck {
            // holoDelta is in English
            deck_name: Some(deck.required_deck_name(CardLanguage::English, db)),
            oshi: OshiCard::from_common_card(deck.oshi?, db),
            deck: DeckCard::build_custom_deck(deck.main_deck, db),
            cheer_deck: DeckCard::build_custom_deck(deck.cheer_deck, db),
        })
    }

    pub fn to_common_deck(value: Self, db: &CardsDatabase) -> CommonDeck {
        CommonDeck {
            name: value
                .deck_name
                .and_then(|n| n.trim().is_empty().not().then_some(n)),
            oshi: Some(OshiCard::to_common_card(value.oshi, db)),
            main_deck: DeckCard::build_common_deck(value.deck, db),
            cheer_deck: DeckCard::build_common_deck(value.cheer_deck, db),
        }
    }
}

#[component]
pub fn Import(mut common_deck: Signal<DeckOrPile>, db: Signal<CardsDatabase>) -> Element {
    rsx! {
        DeckFileImport {
            deck_type: DeckType::HoloDelta,
            fallback_deck_type: DeckType::HoloDelta,
            import_name: "holoDelta",
            file_extension: "json",
            format_label: "json",
            common_deck,
            db,
        }
    }
}

#[component]
pub fn Export(mut common_deck: Signal<DeckOrPile>, db: Signal<CardsDatabase>) -> Element {
    rsx! {
        DeckFileExport {
            deck_type: DeckType::HoloDelta,
            export_name: "holoDelta",
            export_id: "holodelta",
            file_extension: "json",
            format_label: "json",
            allow_unreleased: true,
            common_deck,
            db,
            direct_import_url: Some(
                "https://holodelta.azurewebsites.net/game/index.html?imported_deck=".to_string(),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_db() -> CardsDatabase {
        serde_json::from_str(include_str!("testdata/csv_cards.json")).unwrap()
    }

    fn unnamed_deck(db: &CardsDatabase) -> CommonDeck {
        CommonDeck {
            name: None,
            oshi: Some(CommonCard::from_card_number("hBP01-007".into(), 1, db)),
            main_deck: vec![CommonCard::from_card_number("hBP01-081".into(), 4, db)],
            cheer_deck: vec![CommonCard::from_card_number("hY01-001".into(), 20, db)],
        }
    }

    #[test]
    fn exports_deck_name_when_deck_has_none() {
        let db = fixture_db();
        let deck = Deck::from_common_deck(unnamed_deck(&db), &db).unwrap();
        let json: serde_json::Value = serde_json::from_str(&deck.to_text().unwrap()).unwrap();
        assert_eq!(json["deckName"], "Custom deck - Hoshimachi Suisei");

        // the ?imported_deck= URL encodes the same bytes
        let json: serde_json::Value = serde_json::from_slice(&deck.to_file().unwrap()).unwrap();
        assert!(json["deckName"].is_string());
    }

    #[test]
    fn imports_deck_without_name() {
        let db = fixture_db();
        let deck = Deck::from_text(
            r#"{"oshi":["hBP01-007",0],"deck":[["hBP01-081",4,0]],"cheerDeck":[["hY01-001",20,0]]}"#,
        )
        .unwrap();
        assert_eq!(Deck::to_common_deck(deck, &db).name, None);

        let deck =
            Deck::from_text(r#"{"deckName":"  ","oshi":["hBP01-007",0],"deck":[],"cheerDeck":[]}"#)
                .unwrap();
        assert_eq!(Deck::to_common_deck(deck, &db).name, None);
    }
}
