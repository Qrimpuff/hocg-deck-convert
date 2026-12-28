use std::{collections::BTreeMap, error::Error, ops::Not};

use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
use dioxus::logger::tracing::debug;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::app_state::use_persisted;
use crate::sources::DeckOrPile;
use crate::tracker::TrackEvent;
use crate::{AUTO_SAVE_DECK, DeckType, EventType, HOCG_DECK_CONVERT_API, track_event};

use super::deck_file::{DeckFileExport, DeckFileImport};
use super::deck_log::http_client;
use super::{CardsDatabase, CommonCard, CommonDeck, MergeCommonCards};

const FORMAT_PREFIX: &str = "hocg1.";
const REPLAY_URL_PATH: &str = "holoburi.com/#replay=";

// card number -> art key, e.g. "hBP02-033" -> "SR_2"
type ArtKeys = BTreeMap<String, String>;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OshiCard(String);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DeckCard(String, u32);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DeckArt(String, String);

// holoBuri keys its deck by card number (a later entry overwrites an earlier one) and keeps
// one art per card number, so each card number must appear once with its total amount.
fn to_deck_cards(cards: Vec<CommonCard>) -> Vec<DeckCard> {
    cards
        .merge_without_rarity()
        .into_iter()
        .map(|c| DeckCard(c.card_number, c.amount))
        .collect()
}

fn to_common_cards(cards: Vec<DeckCard>, arts: &ArtKeys, db: &CardsDatabase) -> Vec<CommonCard> {
    cards
        .into_iter()
        .map(|DeckCard(card_number, amount)| {
            CommonCard::from_card_number_and_holoburi_art_key(
                card_number.clone(),
                arts.get(&card_number).map(String::as_str),
                amount,
                db,
            )
        })
        .collect::<Vec<_>>()
        .merge()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Deck {
    #[serde(rename = "n", skip_serializing_if = "Option::is_none")]
    deck_name: Option<String>,

    #[serde(rename = "o")]
    oshi: OshiCard,

    #[serde(rename = "m")]
    deck: Vec<DeckCard>,

    #[serde(rename = "c")]
    cheer_deck: Vec<DeckCard>,

    #[serde(rename = "a", default, skip_serializing_if = "Vec::is_empty")]
    arts: Vec<DeckArt>,
}

impl Deck {
    pub fn from_file(bytes: &[u8]) -> Result<Self, Box<dyn Error>> {
        Self::from_text(std::str::from_utf8(bytes)?)
    }

    // Accepts unpadded or padded base64url, as holoBuri may emit either.
    pub fn from_text(text: &str) -> Result<Self, Box<dyn Error>> {
        let encoded = text
            .strip_prefix(FORMAT_PREFIX)
            .ok_or("Invalid deck format prefix")?;

        let decoded = BASE64_URL_SAFE_NO_PAD.decode(encoded.trim_end_matches('='))?;
        Ok(serde_json::from_slice(&decoded)?)
    }

    pub fn to_file(&self) -> Result<Vec<u8>, Box<dyn Error>> {
        Ok(self.to_text()?.into_bytes())
    }

    // Produces hocg1.BASE64URL(compact JSON), without padding.
    pub fn to_text(&self) -> Result<String, Box<dyn Error>> {
        let json = serde_json::to_vec(self)?;
        Ok(format!(
            "{FORMAT_PREFIX}{}",
            BASE64_URL_SAFE_NO_PAD.encode(json)
        ))
    }

    pub fn from_common_deck(deck: CommonDeck, db: &CardsDatabase) -> Option<Self> {
        let oshi = deck.oshi?;

        let mut arts = ArtKeys::new();
        for card in [&oshi]
            .into_iter()
            .chain(&deck.main_deck)
            .chain(&deck.cheer_deck)
        {
            if let Some(art_key) = card
                .card_illustration(db)
                .and_then(|i| i.holoburi_art_key.clone())
            {
                arts.entry(card.card_number.clone()).or_insert(art_key);
            }
        }

        Some(Deck {
            deck_name: deck.name,
            oshi: OshiCard(oshi.card_number),
            deck: to_deck_cards(deck.main_deck),
            cheer_deck: to_deck_cards(deck.cheer_deck),
            arts: arts
                .into_iter()
                .map(|(card_number, art_key)| DeckArt(card_number, art_key))
                .collect(),
        })
    }

    pub fn to_common_deck(value: Self, db: &CardsDatabase) -> CommonDeck {
        let arts: ArtKeys = value
            .arts
            .into_iter()
            .map(|DeckArt(card_number, art_key)| (card_number, art_key))
            .collect();

        CommonDeck {
            name: value
                .deck_name
                .and_then(|n| n.trim().is_empty().not().then_some(n)),
            oshi: Some(CommonCard::from_card_number_and_holoburi_art_key(
                value.oshi.0.clone(),
                arts.get(&value.oshi.0).map(String::as_str),
                1,
                db,
            )),
            main_deck: to_common_cards(value.deck, &arts, db),
            cheer_deck: to_common_cards(value.cheer_deck, &arts, db),
        }
    }
}

#[derive(Debug, Serialize)]
struct ViewReplayRequest<'a> {
    replay_id: &'a str,
}

/// The decks of both players of an online match, in the format of the deck codes.
#[derive(Debug, Clone, Deserialize)]
struct Replay {
    p1: Deck,
    p2: Deck,
}

impl Replay {
    // through our API: holoBuri's own can't be read from other websites
    async fn from_id(replay_id: &str) -> Result<Self, Box<dyn Error>> {
        let resp = http_client()
            .post(format!("{HOCG_DECK_CONVERT_API}/view-holoburi-replay"))
            .json(&ViewReplayRequest { replay_id })
            .send()
            .await
            .map_err(|_| "service unavailable")?;

        let is_success = resp.status().is_success();
        let content = resp.text().await?;
        debug!("{:?}", content);

        if !is_success {
            // the body is the error message
            return Err(if content.is_empty() {
                "service unavailable".into()
            } else {
                content.into()
            });
        }
        Ok(serde_json::from_str(&content)?)
    }
}

/// The replay id of a holoBuri replay link, e.g. https://holoburi.com/#replay=Iy0BKSe6de6i
fn parse_replay_id(url: &str) -> Option<&str> {
    let idx = url.to_ascii_lowercase().find(REPLAY_URL_PATH)?;
    let id = url[idx + REPLAY_URL_PATH.len()..].trim_end();
    (!id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
    .then_some(id)
}

/// The oshi of a deck, to tell the decks of a replay apart.
fn oshi_name(deck: &Deck, db: &CardsDatabase) -> String {
    let card_number = &deck.oshi.0;
    db.get(card_number)
        .and_then(|card| {
            let name = &card.name;
            name.english.as_ref().or(name.japanese.as_ref()).cloned()
        })
        .unwrap_or_else(|| card_number.clone())
}

#[component]
fn ReplayImport(mut common_deck: Signal<DeckOrPile>, db: Signal<CardsDatabase>) -> Element {
    #[derive(Serialize)]
    struct EventData {
        format: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    }
    impl TrackEvent for EventData {}

    let mut replay_error = use_signal(String::new);
    let mut replay_url = use_persisted(Some("import.holoburi.replay".into()), String::new);
    let mut replay: Signal<Option<Replay>> = use_signal(|| None);
    let mut imported: Signal<Option<usize>> = use_signal(|| None);
    let mut loading = use_signal(|| false);

    let update_url = move |event: Event<FormData>| {
        let url = event.value();
        *replay_error.write() = if url.trim().is_empty() || parse_replay_id(&url).is_some() {
            String::new()
        } else {
            "Invalid replay link".into()
        };
        *replay_url.write() = url;
        *replay.write() = None;
        *imported.write() = None;
    };

    let load_replay = move || async move {
        let Some(id) = parse_replay_id(&replay_url.read()).map(String::from) else {
            return;
        };
        *loading.write() = true;
        *replay_error.write() = String::new();
        *replay.write() = None;
        *imported.write() = None;

        match Replay::from_id(&id).await {
            Ok(decks) => *replay.write() = Some(decks),
            Err(e) => {
                *replay_error.write() = e.to_string();
                track_event(
                    EventType::Import("holoBuri".into()),
                    EventData {
                        format: "holoBuri replay",
                        error: Some(e.to_string()),
                    },
                );
            }
        }

        *loading.write() = false;
    };

    let mut import_deck = move |player: usize, deck: Deck| {
        *imported.write() = Some(player);
        *common_deck.write() = DeckOrPile::Deck(Deck::to_common_deck(deck, &db.read()));
        AUTO_SAVE_DECK.write().replace(common_deck.read().clone());
        track_event(
            EventType::Import("holoBuri".into()),
            EventData {
                format: "holoBuri replay",
                error: None,
            },
        );
    };

    let can_load = move || parse_replay_id(&replay_url.read()).is_some() && !*loading.read();

    let players = replay
        .read()
        .iter()
        .flat_map(|r| [(1, r.p1.clone()), (2, r.p2.clone())])
        .map(|(player, deck)| (player, oshi_name(&deck, &db.read()), deck))
        .collect::<Vec<_>>();

    rsx! {
        form {
            onsubmit: move |e| async move {
                e.prevent_default();
                if can_load() {
                    load_replay().await;
                }
            },
            div { class: "field",
                label { "for": "holoburi_import_replay_url", class: "label", "holoBuri replay link" }
                div { class: "control",
                    input {
                        id: "holoburi_import_replay_url",
                        class: "input",
                        disabled: *loading.read(),
                        r#type: "search",
                        placeholder: "https://holoburi.com/#replay=....",
                        oninput: update_url,
                        value: "{replay_url}",
                    }
                }
                p { class: "help is-danger", "{replay_error}" }
            }

            div { class: "field",
                div { class: "control",
                    button {
                        r#type: "button",
                        class: "button",
                        class: if *loading.read() { "is-loading" },
                        disabled: !can_load(),
                        onclick: move |_| async move {
                            load_replay().await;
                        },
                        span { class: "icon",
                            i { class: "fa-solid fa-cloud-arrow-down" }
                        }
                        span { "Load replay" }
                    }
                }
            }
        }

        if !players.is_empty() {
            div { class: "field mt-4",
                p { class: "label", "Choose the deck to import" }
                div { class: "buttons",
                    for (player , name , deck) in players {
                        button {
                            key: "{player}",
                            r#type: "button",
                            class: "button",
                            class: if *imported.read() == Some(player) { "is-link is-selected" },
                            onclick: move |_| import_deck(player, deck.clone()),
                            "Player {player}: {name}"
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn Import(mut common_deck: Signal<DeckOrPile>, db: Signal<CardsDatabase>) -> Element {
    rsx! {
        ReplayImport { common_deck, db }

        hr {}

        DeckFileImport {
            deck_type: DeckType::HoloBuri,
            fallback_deck_type: DeckType::HoloBuri,
            import_name: "holoBuri",
            file_extension: "txt",
            format_label: "deck code",
            common_deck,
            db,
        }
    }
}

#[component]
pub fn Export(mut common_deck: Signal<DeckOrPile>, db: Signal<CardsDatabase>) -> Element {
    rsx! {
        DeckFileExport {
            deck_type: DeckType::HoloBuri,
            export_name: "holoBuri",
            export_id: "holoburi",
            file_extension: "txt",
            format_label: "deck code",
            allow_unreleased: true,
            common_deck,
            db,
        }
    }
}

#[cfg(test)]
mod tests {
    use base64::prelude::BASE64_URL_SAFE;

    use super::*;

    // hocg1.BASE64URL(JSON) with art key, unpadded
    const CODE_WITH_ARTS: &str = "hocg1.eyJuIjoiVGVzdCA_PiIsIm8iOiJoWTAxLTAwMSIsIm0iOltbImhCUDAyLTAzMyIsMl1dLCJjIjpbWyJoQlAwMS0wNTAiLDFdXSwiYSI6W1siaEJQMDItMDMzIiwiU1JfMiJdXX0";
    // hocg1.BASE64URL(JSON) from before art keys existed
    const CODE_WITHOUT_ARTS: &str =
        "hocg1.eyJvIjoiaFkwMS0wMDEiLCJtIjpbWyJoQlAwMS0wNTAiLDFdXSwiYyI6W119";

    #[test]
    fn parses_unpadded_code_with_arts() {
        let deck = Deck::from_text(CODE_WITH_ARTS).unwrap();
        assert_eq!(deck.deck_name.as_deref(), Some("Test ?>"));
        assert_eq!(deck.oshi.0, "hY01-001");
        assert_eq!(deck.deck[0].0, "hBP02-033");
        assert_eq!(deck.deck[0].1, 2);
        assert_eq!(deck.arts[0].0, "hBP02-033");
        assert_eq!(deck.arts[0].1, "SR_2");
    }

    #[test]
    fn parses_padded_code() {
        let json = BASE64_URL_SAFE_NO_PAD
            .decode(&CODE_WITH_ARTS[FORMAT_PREFIX.len()..])
            .unwrap();
        let padded = format!("{FORMAT_PREFIX}{}", BASE64_URL_SAFE.encode(json));
        let deck = Deck::from_text(&padded).unwrap();
        assert_eq!(deck.arts.len(), 1);
    }

    #[test]
    fn parses_code_without_arts() {
        let deck = Deck::from_text(CODE_WITHOUT_ARTS).unwrap();
        assert_eq!(deck.oshi.0, "hY01-001");
        assert!(deck.arts.is_empty());
    }

    #[test]
    fn round_trips_and_omits_empty_arts() {
        let deck = Deck::from_text(CODE_WITHOUT_ARTS).unwrap();
        let text = deck.to_text().unwrap();
        assert_eq!(text, CODE_WITHOUT_ARTS);
        assert!(!text.contains('='));

        let deck = Deck::from_text(CODE_WITH_ARTS).unwrap();
        assert_eq!(deck.to_text().unwrap(), CODE_WITH_ARTS);
    }

    #[test]
    fn parses_replay_links() {
        assert_eq!(
            parse_replay_id(" https://holoburi.com/#replay=_mpnYaw33I7Z "),
            Some("_mpnYaw33I7Z")
        );
        // the case of the id matters
        assert_eq!(
            parse_replay_id("HoloBuri.com/#replay=Ww00-76ixwqq"),
            Some("Ww00-76ixwqq")
        );
        assert_eq!(parse_replay_id("https://holoburi.com/#replay="), None);
        assert_eq!(parse_replay_id("https://holoburi.com/#replay=a/b"), None);
        assert_eq!(parse_replay_id("https://holoburi.com/?room=ABCD"), None);
        assert_eq!(parse_replay_id("https://example.com/#replay=abc"), None);
        assert_eq!(parse_replay_id(CODE_WITH_ARTS), None);
        assert_eq!(parse_replay_id(""), None);
    }

    #[test]
    fn reads_decks_of_replay() {
        let db = fixture_db();
        let replay: Replay = serde_json::from_str(
            r#"{
                "p1": {"o": "hBP01-007", "m": [["hBP01-081", 4]], "c": [["hY01-001", 20]], "a": [["hBP01-081", "SR"]]},
                "p2": {"o": "hXX99-999", "m": [["hBP01-081", 7]], "c": [["hY01-001", 20]]}
            }"#,
        )
        .unwrap();
        assert_eq!(oshi_name(&replay.p1, &db), "Hoshimachi Suisei");
        assert_eq!(oshi_name(&replay.p2, &db), "hXX99-999");

        let p1 = Deck::to_common_deck(replay.p1, &db);
        assert_eq!(p1.name, None);
        assert_eq!(
            p1.main_deck,
            vec![CommonCard::from_card_number_and_illustration_idx(
                "hBP01-081".into(),
                4,
                4
            )]
        );
        // no arts, and more than 4 copies
        let p2 = Deck::to_common_deck(replay.p2, &db);
        assert_eq!(p2.main_deck[0].amount, 7);
    }

    fn fixture_db() -> CardsDatabase {
        serde_json::from_str(include_str!("testdata/csv_cards.json")).unwrap()
    }

    #[test]
    fn merges_arts_of_one_card_number() {
        let db = fixture_db();
        // hBP01-081: illustration 0 has no art key, illustration 4 is "SR"
        let common = CommonDeck {
            name: None,
            oshi: Some(CommonCard::from_card_number_and_illustration_idx(
                "hBP01-007".into(),
                0,
                1,
            )),
            main_deck: vec![
                CommonCard::from_card_number_and_illustration_idx("hBP01-081".into(), 0, 2),
                CommonCard::from_card_number_and_illustration_idx("hBP01-081".into(), 4, 2),
                CommonCard::from_card_number_and_illustration_idx("hBP01-021".into(), 0, 0),
            ],
            cheer_deck: vec![
                CommonCard::from_card_number_and_illustration_idx("hY01-001".into(), 0, 10),
                CommonCard::from_card_number_and_illustration_idx("hY01-001".into(), 1, 10),
            ],
        };

        let deck = Deck::from_common_deck(common, &db).unwrap();
        let json = serde_json::to_value(&deck).unwrap();
        assert_eq!(json["m"], serde_json::json!([["hBP01-081", 4]]));
        assert_eq!(json["c"], serde_json::json!([["hY01-001", 20]]));
        assert_eq!(
            json["a"],
            serde_json::json!([["hBP01-007", "OSR"], ["hBP01-081", "SR"]])
        );

        let deck = Deck::from_text(&deck.to_text().unwrap()).unwrap();
        let common = Deck::to_common_deck(deck, &db);
        assert_eq!(
            common.main_deck,
            vec![CommonCard::from_card_number_and_illustration_idx(
                "hBP01-081".into(),
                4,
                4
            )]
        );
        assert_eq!(common.cheer_deck.iter().map(|c| c.amount).sum::<u32>(), 20);
    }
}
