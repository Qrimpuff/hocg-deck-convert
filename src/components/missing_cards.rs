use std::collections::HashMap;

use dioxus::prelude::*;
use hocg_fan_sim_assets_model::CardsDatabase;
use itertools::Itertools;
use serde::Serialize;

use crate::{
    CURRENT_PAGE, CardType, EDIT_DECK, FREE_BASIC_CHEERS, PREVIEW_CARD_LANG, PREVIEW_IMAGE_OPTIONS,
    Page, SHOW_PRICE,
    app_state::use_persisted,
    components::{
        card::{Card, CardNavList},
        save_load::{auto_save_now, list_saved_piles},
    },
    settings::SETTINGS,
    sources::{
        CommonCard, DeckLike, DeckOrPile, ImageOptions, PileOfCards,
        price_check::{PriceCache, PriceCheckService, is_on_tcgplayer, tcgplayer_mass_entry_url},
    },
    tracker::{EventType, TrackEvent, track_event, track_external_url, track_internal_url},
};

/// The deck replaced by its missing cards, to go back to it.
static REPLACED_DECK: GlobalSignal<Option<ReplacedDeck>> = Signal::global(|| None);

struct ReplacedDeck {
    deck: DeckOrPile,
    /// The name of the missing cards: they are still the current pile while it has this name.
    missing_name: Option<String>,
}

/// What makes two cards the same for play: the card number, or the color for cheers.
fn play_key(card: &CommonCard, db: &CardsDatabase) -> String {
    match card.card_number.split_once('-') {
        Some((color, _)) if card.card_type(db) == Some(CardType::Cheer) => color.to_string(),
        _ => card.card_number.clone(),
    }
}

/// Uses up to `card.amount` of the available copies, and leaves the copies still missing.
fn take_copies(card: &mut CommonCard, available: &mut u32) {
    let taken = card.amount.min(*available);
    card.amount -= taken;
    *available -= taken;
}

/// The cards of `deck` that `collection` doesn't have enough copies of, in the order of the deck.
///
/// Any printing of a card counts as owned, unless `exact_printing` is set. Each copy is counted
/// once: first for its own printing, then for the other printings of the deck in order. So the
/// missing cards are always printings of the deck.
pub fn missing_cards(
    deck: &DeckOrPile,
    collection: &PileOfCards,
    exact_printing: bool,
    db: &CardsDatabase,
) -> PileOfCards {
    let mut missing = deck.clone().into_pile();
    missing.merge();
    missing.name = Some(match deck.name() {
        Some(name) => format!("Missing cards - {name}"),
        None => "Missing cards".into(),
    });

    let mut owned = collection.clone();
    owned.merge();
    for card in &mut missing.cards {
        if let Some(same) = owned.cards.iter_mut().find(|owned| {
            owned.card_number == card.card_number && owned.illustration_idx == card.illustration_idx
        }) {
            take_copies(card, &mut same.amount);
        }
    }

    let mut spares = HashMap::<String, u32>::new();
    for card in &owned.cards {
        *spares.entry(play_key(card, db)).or_default() += card.amount;
    }
    for card in &mut missing.cards {
        // without a known printing in the deck, any printing is the right one
        if (!exact_printing || card.illustration_idx.is_none())
            && let Some(spare) = spares.get_mut(&play_key(card, db))
        {
            take_copies(card, spare);
        }
    }

    // drops the cards that are not missing
    missing.merge();
    missing
}

fn count_cards(count: u32) -> String {
    format!("{count} {}", if count == 1 { "card" } else { "cards" })
}

/// Compares the deck with a saved collection: the missing cards, their price, and where to buy them.
#[component]
pub fn MissingCards(
    mut common_deck: Signal<DeckOrPile>,
    db: Signal<CardsDatabase>,
    prices: Signal<PriceCache>,
    price_service: Signal<PriceCheckService>,
    has_prices: ReadSignal<bool>,
    loading: Signal<bool>,
    load_prices: EventHandler<()>,
) -> Element {
    #[derive(Serialize)]
    struct EventData {
        format: &'static str,
        missing_cards: &'static str,
    }
    impl TrackEvent for EventData {}
    let track = |missing_cards| {
        track_event(
            EventType::Export("Price check".into()),
            EventData {
                format: "Price check",
                missing_cards,
            },
        );
    };

    // empty when no collection is selected
    let mut collection_id = use_persisted(Some("missing_cards.collection".into()), String::new);
    let mut exact_printing = use_persisted(Some("missing_cards.exact_printing".into()), || false);

    let collections = use_resource(move || {
        // this page stays mounted while the user saves a collection on another one
        let _ = CURRENT_PAGE.read();
        list_saved_piles()
    });

    let missing = use_memo(move || {
        let collections = collections.read();
        let collection = collections
            .as_ref()?
            .as_ref()
            .ok()?
            .iter()
            .find(|collection| collection.id == *collection_id.read())?;
        let db = db.read();
        Some(DeckOrPile::Pile(missing_cards(
            &common_deck.read(),
            &collection.pile.to_pile_of_cards(&db),
            *exact_printing.read(),
            &db,
        )))
    });

    // the page can open without prices, e.g. when the deck was still empty
    use_effect(move || {
        let is_shown = *CURRENT_PAGE.read() == Page::Export;
        let has_missing = missing.read().as_ref().is_some_and(|m| !m.is_empty());
        if is_shown && has_missing && !*has_prices.read() && !*loading.peek() {
            load_prices.call(());
        }
    });

    // display order, used for popup navigation
    let mut nav_cards: CardNavList = use_signal(Vec::new);
    use_context_provider(|| nav_cards);
    use_effect(move || {
        nav_cards.set(
            missing
                .read()
                .iter()
                .flat_map(|missing| missing.all_cards())
                .map(|card| (card.clone(), CardType::Main))
                .collect_vec(),
        );
    });
    let is_edit = use_signal(|| false);
    let show_price = use_signal(|| true);

    let select_collection = move |event: Event<FormData>| {
        collection_id.set(event.value());
        if !event.value().is_empty() {
            track("Compare with a collection");
        }
    };

    let mass_entry = move |_| {
        if let Some(missing) = missing.read().as_ref() {
            let url = tcgplayer_mass_entry_url(
                missing,
                *FREE_BASIC_CHEERS.read(),
                &db.read(),
                &prices.read(),
            );
            web_sys::window().unwrap().open_with_url(&url).unwrap();

            track_external_url("TCGplayer - Mass Entry - Missing cards");
        }
    };

    let use_as_pile = move |_| {
        let Some(pile) = missing.peek().clone() else {
            return;
        };
        let deck = common_deck.peek().clone();
        // only the deck is auto-saved, so it can still be loaded back after a reload
        auto_save_now(&deck, &db.peek());
        *REPLACED_DECK.write() = Some(ReplacedDeck {
            deck,
            missing_name: pile.name().clone(),
        });
        common_deck.set(pile);
        // the missing cards are not to be compared with the same collection again
        collection_id.set(String::new());
        track("Use as a pile of cards");
    };

    let go_back = move |_| {
        let replaced = REPLACED_DECK.write().take();
        if let Some(replaced) = replaced {
            common_deck.set(replaced.deck);
            track("Go back to the deck");
        }
    };

    let deck_kind = match *common_deck.read() {
        DeckOrPile::Deck(_) => "deck",
        DeckOrPile::Pile(_) => "pile",
    };

    let collections = collections.read();
    let picker = match collections.as_ref() {
        None => rsx! {
            p { class: "has-text-grey", "Loading saved collections..." }
        },
        Some(Err(err)) => rsx! {
            p { class: "help is-danger", "{err}" }
        },
        Some(Ok(collections)) if collections.is_empty() => rsx! {
            div { class: "notification",
                "No saved collection yet. Import your card list (CSV), or check \"It's a pile of cards\" in Edit deck and add your cards. Then save it in "
                a {
                    href: "#",
                    role: "button",
                    onclick: move |evt| {
                        evt.prevent_default();
                        *CURRENT_PAGE.write() = Page::SaveLoad;
                        *EDIT_DECK.write() = false;
                        *SHOW_PRICE.write() = false;
                        *PREVIEW_IMAGE_OPTIONS.write() = ImageOptions::card_details();
                        track_internal_url("Save or load deck");
                    },
                    "Save/Load"
                }
                "."
            }
        },
        Some(Ok(collections)) => rsx! {
            div { class: "field",
                label { "for": "missing_cards_collection", class: "label",
                    "Compare this {deck_kind} with a saved collection"
                }
                div { class: "control",
                    div { class: "select", style: "max-width: 100%;",
                        select {
                            id: "missing_cards_collection",
                            style: "max-width: 100%;",
                            oninput: select_collection,
                            option { value: "", selected: missing.read().is_none(), "Choose a collection..." }
                            for collection in collections {
                                option {
                                    key: "{collection.id}",
                                    value: "{collection.id}",
                                    selected: collection.id == *collection_id.read(),
                                    "{collection.name} ({count_cards(collection.card_count())})"
                                }
                            }
                        }
                    }
                }
            }
            if missing.read().is_some() {
            div { class: "field",
                div { class: "control",
                    label { class: "checkbox",
                        input {
                            r#type: "checkbox",
                            checked: *exact_printing.read(),
                            onclick: move |_| exact_printing.toggle(),
                        }
                        " Only count the same art and rarity"
                    }
                }
            }
            }
        },
    };

    let missing = missing.read();
    let result = missing.as_ref().map(|missing| {
        if missing.is_empty() {
            return rsx! {
                div { class: "notification is-success is-light",
                    "You already have every card in this {deck_kind}!"
                }
            };
        }

        let db_ref = db.read();
        let prices = prices.read();
        let service = *price_service.read();
        let free_basic_cheers = *FREE_BASIC_CHEERS.read();

        let copies = missing.all_cards().map(|card| card.amount).sum::<u32>();
        let (priced, unpriced): (Vec<_>, Vec<_>) = missing.all_cards().partition(|card| {
            card.price(&db_ref, &prices, service, free_basic_cheers)
                .is_some()
        });
        let unpriced = unpriced.iter().map(|card| card.amount).sum::<u32>();
        let has_prices = *has_prices.read();
        let price = if priced.is_empty() || !has_prices {
            "unknown".to_string()
        } else {
            missing.price_display(&db_ref, &prices, service, free_basic_cheers)
        };

        let (on_tcgplayer, not_on_tcgplayer): (Vec<_>, Vec<_>) = missing
            .all_cards()
            .filter(|card| !(free_basic_cheers && card.is_basic_cheer()))
            .partition(|card| is_on_tcgplayer(card, &db_ref));
        let not_on_tcgplayer = not_on_tcgplayer.iter().map(|card| card.amount).sum::<u32>();

        rsx! {
            div { class: "block",
                p { class: "has-text-weight-semibold", "Missing: {count_cards(copies)}" }
                p { "Price: {price}" }
                if unpriced > 0 && has_prices {
                    p { class: "help is-warning",
                        "{service.name()} has no price for {count_cards(unpriced)}, not counted in the total."
                    }
                }
                p { class: "help", "Prices are for the card versions in your {deck_kind}." }
            }
            div {
                class: "block is-flex is-flex-wrap-wrap",
                style: "max-height: 65vh; overflow-y: auto; padding-bottom: 0.75rem; --card-img-width: {SETTINGS.read().card_img_width}px",
                for card in missing.all_cards() {
                    Card {
                        key: "{card.html_id()}",
                        card: card.clone(),
                        card_type: CardType::Main,
                        card_lang: PREVIEW_CARD_LANG.signal(),
                        is_preview: true,
                        image_options: ImageOptions::price_check(),
                        db,
                        is_edit,
                        show_price,
                    }
                }
            }
            // only free basic cheers are missing otherwise
            if !on_tcgplayer.is_empty() || not_on_tcgplayer > 0 {
            div { class: "field",
                div { class: "control",
                    button {
                        r#type: "button",
                        class: "button",
                        disabled: on_tcgplayer.is_empty() || *loading.read(),
                        onclick: mass_entry,
                        span { class: "icon",
                            i { class: "fa-solid fa-external-link" }
                        }
                        span { "Buy missing cards (TCGplayer Mass Entry)" }
                    }
                }
                if not_on_tcgplayer > 0 {
                    p { class: "help is-warning",
                        "TCGplayer doesn't have {count_cards(not_on_tcgplayer)}, not included in the mass entry."
                    }
                }
            }
            }
            div { class: "field",
                div { class: "control",
                    button {
                        r#type: "button",
                        class: "button",
                        onclick: use_as_pile,
                        span { class: "icon",
                            i { class: "fa-solid fa-layer-group" }
                        }
                        span { "Switch to missing cards" }
                    }
                }
                p { class: "help",
                    "Shows the missing cards instead of your {deck_kind}, so you can export or print just those. You can go back after."
                }
            }
        }
    });

    let replaced_deck = REPLACED_DECK.read();
    let replaced_kind = replaced_deck
        .as_ref()
        .filter(|replaced| replaced.missing_name == *common_deck.read().name())
        .map(|replaced| match replaced.deck {
            DeckOrPile::Deck(_) => "deck",
            DeckOrPile::Pile(_) => "pile",
        });

    rsx! {
        div { class: "block", style: "margin-top: 1.5rem;",
            h3 { class: "subtitle mb-3", "What am I missing?" }
            if let Some(kind) = replaced_kind {
                div { class: "notification is-success is-light",
                    p { class: "mb-3",
                        "You are now seeing only the missing cards. Pick an export format above to export or print them."
                    }
                    button { r#type: "button", class: "button", onclick: go_back,
                        span { class: "icon",
                            i { class: "fa-solid fa-arrow-left" }
                        }
                        span { "Back to my {kind}" }
                    }
                }
            }
            {picker}
            {result}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::CommonDeck;

    fn fixture_db() -> CardsDatabase {
        let mut db: CardsDatabase =
            serde_json::from_str(include_str!("../sources/testdata/csv_cards.json")).unwrap();
        // another cheer of the same color
        let mut cheer = db["hY01-001"].clone();
        cheer.card_number = "hY01-002".into();
        for illustration in &mut cheer.illustrations {
            illustration.card_number = "hY01-002".into();
        }
        db.insert("hY01-002".into(), cheer);
        db
    }

    fn card(card_number: &str, illustration_idx: usize, amount: u32) -> CommonCard {
        CommonCard {
            card_number: card_number.into(),
            illustration_idx: Some(illustration_idx),
            amount,
        }
    }

    fn pile(cards: Vec<CommonCard>) -> PileOfCards {
        PileOfCards { name: None, cards }
    }

    fn missing(
        deck: Vec<CommonCard>,
        collection: Vec<CommonCard>,
        exact_printing: bool,
    ) -> Vec<CommonCard> {
        let deck = DeckOrPile::Pile(pile(deck));
        missing_cards(&deck, &pile(collection), exact_printing, &fixture_db()).cards
    }

    #[test]
    fn any_printing_counts_as_owned() {
        let deck = vec![card("hBP01-021", 0, 4), card("hBP01-081", 0, 2)];
        let collection = vec![card("hBP01-021", 2, 3), card("hBP01-081", 1, 2)];
        assert_eq!(
            missing(deck, collection, false),
            vec![card("hBP01-021", 0, 1)]
        );
    }

    #[test]
    fn exact_printing_ignores_other_printings() {
        let deck = vec![card("hBP01-021", 0, 4), card("hBP01-081", 0, 2)];
        let collection = vec![
            card("hBP01-021", 0, 1),
            card("hBP01-021", 2, 3),
            card("hBP01-081", 1, 2),
        ];
        assert_eq!(
            missing(deck, collection, true),
            vec![card("hBP01-021", 0, 3), card("hBP01-081", 0, 2)]
        );
    }

    #[test]
    fn copies_are_counted_once_across_printings() {
        // 5 copies in the deck, 3 in the collection
        let deck = vec![card("hBP01-021", 0, 3), card("hBP01-021", 1, 2)];
        let collection = vec![card("hBP01-021", 2, 2), card("hBP01-021", 3, 1)];
        assert_eq!(
            missing(deck, collection, false),
            vec![card("hBP01-021", 1, 2)]
        );
    }

    #[test]
    fn the_missing_printing_is_the_one_not_owned() {
        let deck = vec![card("hBP01-021", 0, 2), card("hBP01-021", 1, 2)];
        // the same copies, in any order
        for collection in [
            vec![card("hBP01-021", 1, 2), card("hBP01-021", 3, 1)],
            vec![card("hBP01-021", 3, 1), card("hBP01-021", 1, 2)],
        ] {
            assert_eq!(
                missing(deck.clone(), collection, false),
                vec![card("hBP01-021", 0, 1)]
            );
        }
    }

    #[test]
    fn repeated_entries_are_added_up() {
        let deck = vec![card("hBP01-021", 0, 2), card("hBP01-021", 0, 2)];
        let collection = vec![card("hBP01-021", 0, 1), card("hBP01-021", 0, 1)];
        for exact_printing in [false, true] {
            assert_eq!(
                missing(deck.clone(), collection.clone(), exact_printing),
                vec![card("hBP01-021", 0, 2)]
            );
        }
    }

    #[test]
    fn cheers_of_a_color_are_the_same_card() {
        let deck = vec![card("hY01-001", 0, 10)];
        let collection = vec![card("hY01-002", 0, 4), card("hY01-001", 1, 1)];
        assert_eq!(
            missing(deck.clone(), collection.clone(), false),
            vec![card("hY01-001", 0, 5)]
        );
        assert_eq!(
            missing(deck, collection, true),
            vec![card("hY01-001", 0, 10)]
        );
    }

    #[test]
    fn unknown_printing_matches_any_printing() {
        let unknown = CommonCard {
            illustration_idx: None,
            ..card("hBP01-021", 0, 2)
        };
        // the copy of the exact printing is not counted twice
        let deck = vec![unknown.clone(), card("hBP01-021", 1, 1)];
        let collection = vec![card("hBP01-021", 1, 2)];
        assert_eq!(
            missing(deck, collection, true),
            vec![CommonCard {
                amount: 1,
                ..unknown
            }]
        );
    }

    #[test]
    fn whole_deck_is_compared() {
        let db = fixture_db();
        let deck = DeckOrPile::Deck(CommonDeck {
            name: Some("Suisei".into()),
            oshi: Some(card("hBP01-007", 0, 1)),
            main_deck: vec![card("hBP01-021", 0, 4)],
            cheer_deck: vec![card("hY01-001", 0, 20)],
        });

        // an empty collection: everything is missing, in the order of the deck
        let missing = missing_cards(&deck, &pile(vec![]), false, &db);
        assert_eq!(missing.name.as_deref(), Some("Missing cards - Suisei"));
        assert_eq!(
            missing.cards,
            vec![
                card("hBP01-007", 0, 1),
                card("hBP01-021", 0, 4),
                card("hY01-001", 0, 20),
            ]
        );

        // the deck itself: nothing is missing
        let collection = deck.clone().into_pile();
        for exact_printing in [false, true] {
            assert!(missing_cards(&deck, &collection, exact_printing, &db).is_empty());
        }
    }
}
