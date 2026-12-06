use std::error::Error;

use dioxus::logger::tracing::debug;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::app_state::use_persisted;
use crate::sources::DeckOrPile;
use crate::tracker::TrackEvent;
use crate::{AUTO_SAVE_DECK, CardLanguage, DeckType, EventType, track_event};

use super::deck_file::{DeckFileExport, DeckFileImport};
use super::deck_log::http_client;
use super::{CardsDatabase, CommonCard, CommonDeck, DeckLike, MergeCommonCards};

const API_URL: &str = "https://zfplusfzrmwozeodhqev.supabase.co/rest/v1";
// the public (anon) key of OshiPocket's web app, it can only read public data
const API_KEY: &str = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJpc3MiOiJzdXBhYmFzZSIsInJlZiI6InpmcGx1c2Z6cm13b3plb2RocWV2Iiwicm9sZSI6ImFub24iLCJpYXQiOjE3NzMxMjI3NjksImV4cCI6MjA4ODY5ODc2OX0.wa5OZnELLEiWrS3rSrGAa6-l3MC23TZf5fp4AX_JRj0";
const SHARE_URL: &str = "https://www.oshipocket.com/s/";
const SHARE_URL_PATH: &str = "oshipocket.com/s/";

/// A card of an OshiPocket deck. Decks saved on OshiPocket also have the card id, which is the
/// Deck Log manage id of the language of the site (english or japanese).
#[derive(Debug, Clone)]
struct DeckCard {
    card_number: String,
    amount: u32,
    delta_art_index: u32,
    manage_id: Option<u32>,
}

impl DeckCard {
    // [card number, art index, 0, card id]
    fn oshi_from_values(values: &[Value]) -> Option<Self> {
        let card_number = values.first()?.as_str()?.to_string();
        if card_number.is_empty() {
            return None; // OshiPocket saves ["", 0, 0, 0] for a deck without oshi
        }
        Some(DeckCard {
            card_number,
            amount: 1,
            delta_art_index: as_u32(values.get(1)).unwrap_or_default(),
            manage_id: as_u32(values.get(3)),
        })
    }

    // [card number, amount, art index, card id]
    fn from_values(values: &[Value]) -> Option<Self> {
        Some(DeckCard {
            card_number: values.first()?.as_str()?.to_string(),
            amount: as_u32(values.get(1))?,
            delta_art_index: as_u32(values.get(2)).unwrap_or_default(),
            manage_id: as_u32(values.get(3)),
        })
    }

    fn from_common_card(card: CommonCard, db: &CardsDatabase) -> Self {
        DeckCard {
            delta_art_index: card.delta_art_index(db),
            card_number: card.card_number,
            amount: card.amount,
            manage_id: None,
        }
    }

    fn into_common_card(self, language: Option<CardLanguage>, db: &CardsDatabase) -> CommonCard {
        // the card id is more precise than the art index, when the card is known
        if let Some((language, manage_id)) = language.zip(self.manage_id)
            && db.get(&self.card_number).is_some_and(|card| {
                card.illustrations.iter().any(|illust| {
                    illust
                        .manage_id
                        .value(language.into())
                        .iter()
                        .flatten()
                        .any(|id| *id == manage_id)
                })
            })
        {
            return CommonCard::from_card_number_and_manage_id(
                self.card_number,
                (language, manage_id),
                self.amount,
                db,
            );
        }
        CommonCard::from_card_number_and_delta_art_index(
            self.card_number,
            self.delta_art_index,
            self.amount,
            db,
        )
    }
}

fn as_u32(value: Option<&Value>) -> Option<u32> {
    value?.as_u64()?.try_into().ok()
}

/// The deck list as saved or exported by OshiPocket: the holoDelta format, with the card id
/// after each card when the deck is saved on OshiPocket.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeckList {
    deck_name: Option<String>,
    oshi: Vec<Value>,
    #[serde(default)]
    deck: Vec<Vec<Value>>,
    #[serde(default)]
    cheer_deck: Vec<Vec<Value>>,
}

#[derive(Debug, Clone)]
pub struct Deck {
    deck_name: Option<String>,
    oshi: Option<DeckCard>,
    deck: Vec<DeckCard>,
    cheer_deck: Vec<DeckCard>,
    // the language of the card ids, from the site the deck is shared on
    language: Option<CardLanguage>,
}

impl Deck {
    fn from_deck_list(
        list: DeckList,
        language: Option<CardLanguage>,
    ) -> Result<Self, Box<dyn Error>> {
        let cards = |cards: Vec<Vec<Value>>| {
            cards
                .iter()
                .map(|c| DeckCard::from_values(c).ok_or("Invalid card"))
                .collect::<Result<Vec<_>, _>>()
        };
        Ok(Deck {
            deck_name: list.deck_name,
            oshi: DeckCard::oshi_from_values(&list.oshi),
            deck: cards(list.deck)?,
            cheer_deck: cards(list.cheer_deck)?,
            language,
        })
    }

    pub fn from_file(bytes: &[u8]) -> Result<Self, Box<dyn Error>> {
        Self::from_deck_list(serde_json::from_slice(bytes)?, None)
    }

    pub fn from_text(text: &str) -> Result<Self, Box<dyn Error>> {
        Self::from_deck_list(serde_json::from_str(text)?, None)
    }

    pub fn to_file(&self) -> Result<Vec<u8>, Box<dyn Error>> {
        Ok(self.to_text()?.into_bytes())
    }

    // The same as OshiPocket's own deck files, without the card ids: they depend on the site
    // (english or japanese) the deck is imported in, and OshiPocket doesn't read them.
    pub fn to_text(&self) -> Result<String, Box<dyn Error>> {
        let cards = |cards: &[DeckCard]| {
            cards
                .iter()
                .map(|c| json!([c.card_number, c.amount, c.delta_art_index]))
                .collect::<Vec<_>>()
        };
        let oshi = self.oshi.as_ref().ok_or("Missing oshi")?;
        let mut deck = json!({
            "oshi": [oshi.card_number, oshi.delta_art_index],
            "deck": cards(&self.deck),
            "cheerDeck": cards(&self.cheer_deck),
        });
        if let Some(deck_name) = &self.deck_name {
            deck["deckName"] = json!(deck_name);
        }
        Ok(serde_json::to_string(&deck)?)
    }

    pub fn from_common_deck(deck: CommonDeck, db: &CardsDatabase) -> Option<Self> {
        let cards = |cards: Vec<CommonCard>| {
            cards
                .merge_delta(db)
                .into_iter()
                .map(|c| DeckCard::from_common_card(c, db))
                .collect()
        };
        Some(Deck {
            // always exported, like holoDelta's files. In English, like OshiPocket's english site
            deck_name: Some(deck.required_deck_name(CardLanguage::English, db)),
            oshi: Some(DeckCard::from_common_card(deck.oshi?, db)),
            deck: cards(deck.main_deck),
            cheer_deck: cards(deck.cheer_deck),
            language: None,
        })
    }

    pub fn to_common_deck(value: Self, db: &CardsDatabase) -> CommonDeck {
        let language = value.language;
        let cards = |cards: Vec<DeckCard>| {
            cards
                .into_iter()
                .map(|c| c.into_common_card(language, db))
                .collect::<Vec<_>>()
                .merge()
        };
        CommonDeck {
            name: value.deck_name.filter(|n| !n.trim().is_empty()),
            oshi: value.oshi.map(|c| c.into_common_card(language, db)),
            main_deck: cards(value.deck),
            cheer_deck: cards(value.cheer_deck),
        }
    }

    /// Loads a deck shared from OshiPocket, e.g. https://www.oshipocket.com/s/rKdLKFQ
    pub async fn from_share_code(code: &str) -> Result<Self, Box<dyn Error>> {
        // decks of the english and japanese sites are in different tables
        for (table, language) in [
            ("user_decks", CardLanguage::English),
            ("jp_user_decks", CardLanguage::Japanese),
        ] {
            if let Some(deck) = fetch_shared_deck(table, code).await? {
                let mut list = deck.decklist;
                if list.deck_name.as_ref().is_none_or(|n| n.trim().is_empty()) {
                    list.deck_name = deck.deck_name;
                }
                return Self::from_deck_list(list, Some(language));
            }
        }
        Err("Deck not found".into())
    }
}

#[derive(Debug, Deserialize)]
struct SharedDeck {
    deck_name: Option<String>,
    decklist: DeckList,
}

async fn fetch_shared_deck(table: &str, code: &str) -> Result<Option<SharedDeck>, Box<dyn Error>> {
    // the code is checked to be alphanumeric, it doesn't need to be escaped
    let resp = http_client()
        .get(format!(
            "{API_URL}/{table}?select=deck_name,decklist&short_code=eq.{code}"
        ))
        .header("apikey", API_KEY)
        .header("Authorization", format!("Bearer {API_KEY}"))
        .send()
        .await
        .map_err(|_| "OshiPocket is unavailable")?;
    if !resp.status().is_success() {
        return Err("OshiPocket is unavailable".into());
    }
    let content = resp.text().await?;
    debug!("{:?}", content);
    let decks: Vec<SharedDeck> = serde_json::from_str(&content)?;
    Ok(decks.into_iter().next())
}

/// The share code of an OshiPocket share link, or the code itself, e.g. "rKdLKFQ".
fn parse_share_code(input: &str) -> Option<&str> {
    let input = input.trim();
    let code = match input.to_ascii_lowercase().find(SHARE_URL_PATH) {
        Some(idx) => &input[idx + SHARE_URL_PATH.len()..],
        None => input,
    };
    // ignore anything after the code, e.g. a query string
    let code = code.split(['/', '?', '#']).next().unwrap_or_default();
    (!code.is_empty() && code.chars().all(|c| c.is_ascii_alphanumeric())).then_some(code)
}

#[component]
pub fn Import(mut common_deck: Signal<DeckOrPile>, db: Signal<CardsDatabase>) -> Element {
    #[derive(Serialize)]
    struct EventData {
        format: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        language: Option<CardLanguage>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    }
    impl TrackEvent for EventData {}

    let mut deck_error = use_signal(String::new);
    let mut share_url_code = use_persisted(Some("import.oshipocket.share".into()), String::new);
    let mut share_url = use_signal(String::new);
    let mut loading = use_signal(|| false);

    let update_url_code = move |event: Event<FormData>| {
        let url_code = event.value();
        *deck_error.write() = if url_code.trim().is_empty() || parse_share_code(&url_code).is_some()
        {
            String::new()
        } else {
            "Invalid share link or code".into()
        };
        *share_url_code.write() = url_code;
        *share_url.write() = String::new();
    };

    let import_deck = move || async move {
        let Some(code) = parse_share_code(&share_url_code.read()).map(String::from) else {
            return;
        };
        *loading.write() = true;
        *share_url.write() = String::new();

        let deck = Deck::from_share_code(&code).await;
        debug!("{:?}", deck);
        match deck {
            Ok(deck) => {
                *share_url.write() = format!("{SHARE_URL}{code}");
                track_event(
                    EventType::Import("OshiPocket".into()),
                    EventData {
                        format: "OshiPocket",
                        language: deck.language,
                        error: None,
                    },
                );
                *common_deck.write() = DeckOrPile::Deck(Deck::to_common_deck(deck, &db.read()));
                AUTO_SAVE_DECK.write().replace(common_deck.read().clone());
            }
            Err(e) => {
                *deck_error.write() = e.to_string();
                track_event(
                    EventType::Import("OshiPocket".into()),
                    EventData {
                        format: "OshiPocket",
                        language: None,
                        error: Some(e.to_string()),
                    },
                );
            }
        }

        *loading.write() = false;
    };

    let can_import = move || {
        !share_url_code.read().trim().is_empty() && deck_error.read().is_empty() && !*loading.read()
    };

    rsx! {
        form {
            onsubmit: move |e| async move {
                e.prevent_default();
                if can_import() {
                    import_deck().await;
                }
            },
            div { class: "field",
                label { "for": "oshipocket_import_url_code", class: "label",
                    "OshiPocket share link or code"
                }
                div { class: "control",
                    input {
                        id: "oshipocket_import_url_code",
                        class: "input",
                        disabled: *loading.read(),
                        r#type: "search",
                        placeholder: "https://www.oshipocket.com/s/....",
                        oninput: update_url_code,
                        value: "{share_url_code}",
                    }
                }
                p { class: "help is-danger", "{deck_error}" }
                if !share_url.read().is_empty() {
                    p { class: "help",
                        a {
                            href: "{share_url}",
                            target: "_blank",
                            rel: "noopener",
                            "{share_url}"
                        }
                    }
                }
            }

            div { class: "field",
                div { class: "control",
                    button {
                        r#type: "button",
                        class: "button",
                        class: if *loading.read() { "is-loading" },
                        disabled: !can_import(),
                        onclick: move |_| async move {
                            import_deck().await;
                        },
                        span { class: "icon",
                            i { class: "fa-solid fa-cloud-arrow-down" }
                        }
                        span { "Import deck" }
                    }
                }
            }
        }

        hr {}

        DeckFileImport {
            deck_type: DeckType::OshiPocket,
            fallback_deck_type: DeckType::OshiPocket,
            import_name: "OshiPocket",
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
            deck_type: DeckType::OshiPocket,
            export_name: "OshiPocket",
            export_id: "oshipocket",
            file_extension: "json",
            format_label: "json",
            allow_unreleased: false,
            message: Some(rsx! {
                p { class: "help",
                    "In the OshiPocket deck builder, load the deck file with \"Import (.json)\"."
                }
            }),
            common_deck,
            db,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // trimmed from a deck shared on OshiPocket: [card number, amount, art index, card id]
    const SHARED_DECK_LIST: &str = r#"{"deck": [["hBP03-061", 6, 0, 640], ["hBP06-069", 1, 1, 1597]],
        "oshi": ["hBP01-004", 1, 0, 157], "deckName": "Koro Calli DX Finals",
        "cheerDeck": [["hY02-002", 5, 0, 405]]}"#;
    // a deck file downloaded from OshiPocket
    const DECK_FILE: &str = r#"{"deckName":"Test","oshi":["hBP01-004",1],"deck":[["hBP03-061",6,0]],"cheerDeck":[["hY02-002",5,0]]}"#;

    #[test]
    fn parses_share_links_and_codes() {
        assert_eq!(parse_share_code("rKdLKFQ"), Some("rKdLKFQ"));
        assert_eq!(
            parse_share_code(" https://www.oshipocket.com/s/rKdLKFQ "),
            Some("rKdLKFQ")
        );
        assert_eq!(
            parse_share_code("oshipocket.com/s/rKdLKFQ/"),
            Some("rKdLKFQ")
        );
        assert_eq!(
            parse_share_code("https://WWW.OshiPocket.com/s/rKdLKFQ?ref=x"),
            Some("rKdLKFQ")
        );
        assert_eq!(parse_share_code("https://example.com/s/rKdLKFQ"), None);
        assert_eq!(parse_share_code("https://www.oshipocket.com/s/"), None);
        assert_eq!(parse_share_code(""), None);
    }

    #[test]
    fn parses_saved_deck_list_with_card_ids() {
        let list = serde_json::from_str(SHARED_DECK_LIST).unwrap();
        let deck = Deck::from_deck_list(list, Some(CardLanguage::English)).unwrap();
        assert_eq!(deck.deck_name.as_deref(), Some("Koro Calli DX Finals"));
        let oshi = deck.oshi.unwrap();
        assert_eq!(oshi.card_number, "hBP01-004");
        assert_eq!(oshi.delta_art_index, 1);
        assert_eq!(oshi.manage_id, Some(157));
        assert_eq!(deck.deck[1].card_number, "hBP06-069");
        assert_eq!(deck.deck[1].amount, 1);
        assert_eq!(deck.deck[1].delta_art_index, 1);
        assert_eq!(deck.deck[1].manage_id, Some(1597));
        assert_eq!(deck.cheer_deck[0].amount, 5);
    }

    #[test]
    fn round_trips_deck_file() {
        let deck = Deck::from_text(DECK_FILE).unwrap();
        assert!(deck.oshi.as_ref().unwrap().manage_id.is_none());
        let text = deck.to_text().unwrap();
        let expected: Value = serde_json::from_str(DECK_FILE).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), expected);
    }

    #[test]
    fn exports_deck_name_when_deck_has_none() {
        let db: CardsDatabase =
            serde_json::from_str(include_str!("testdata/csv_cards.json")).unwrap();
        let common = CommonDeck {
            name: None,
            oshi: Some(CommonCard::from_card_number("hBP01-007".into(), 1, &db)),
            main_deck: vec![CommonCard::from_card_number("hBP01-081".into(), 4, &db)],
            cheer_deck: vec![CommonCard::from_card_number("hY01-001".into(), 20, &db)],
        };
        let deck = Deck::from_common_deck(common, &db).unwrap();
        let json: Value = serde_json::from_str(&deck.to_text().unwrap()).unwrap();
        assert_eq!(json["deckName"], "Custom deck - Hoshimachi Suisei");
        assert_eq!(json["oshi"], json!(["hBP01-007", 0]));
        assert_eq!(json["deck"], json!([["hBP01-081", 4, 0]]));
    }

    #[test]
    fn deck_without_oshi() {
        let deck = Deck::from_text(r#"{"oshi":["",0,0,0],"deck":[],"cheerDeck":[]}"#).unwrap();
        assert!(deck.oshi.is_none());
    }
}
