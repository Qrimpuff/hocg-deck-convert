use dioxus::prelude::*;
use hocg_fan_sim_assets_model::CardsDatabase;
use serde::Serialize;

use crate::{
    AUTO_SAVE_DECK, CARDS_PRICES, CURRENT_PAGE, CardLanguage, CardType, FREE_BASIC_CHEERS,
    IMPORT_FORMAT, PRICE_SERVICE, Page,
    components::{
        card::{Card, CardNavList},
        deck_stats::DeckStatsPanel,
        tooltip::Tooltip,
    },
    settings::SETTINGS,
    sources::{DeckLike, DeckOrPile, DeckType, ImageOptions, PileOfCards},
    tracker::{EventType, TrackEvent, track_event},
};

#[component]
pub fn DeckPreview(
    card_lang: Signal<CardLanguage>,
    image_options: Signal<ImageOptions>,
    db: Signal<CardsDatabase>,
    common_deck: Signal<DeckOrPile>,
    is_edit: Signal<bool>,
    show_price: Signal<bool>,
) -> Element {
    #[derive(Serialize)]
    struct EventData {
        action: String,
    }
    impl TrackEvent for EventData {}

    let mut deck_name = use_signal(|| common_deck.read().name().clone().unwrap_or_default());
    // update deck name when importing
    use_effect(move || {
        if !*is_edit.read() {
            deck_name.set(common_deck.read().name().clone().unwrap_or_default());
        }
    });
    let update_deck_name = move |event: Event<FormData>| {
        let deck_name_value = event.value();
        *common_deck.write().name_mut() =
            Some(deck_name_value.trim().to_string()).filter(|s| !s.is_empty());
        deck_name.set(deck_name_value);

        track_event(
            EventType::EditDeck,
            EventData {
                action: "Update deck name".into(),
            },
        );

        AUTO_SAVE_DECK.write().replace(common_deck.read().clone());
    };

    let mut is_pile = use_signal(|| matches!(*common_deck.read(), DeckOrPile::Pile(_)));
    // update deck name when importing
    use_effect(move || {
        if !*is_edit.read() {
            is_pile.set(matches!(*common_deck.read(), DeckOrPile::Pile(_)));
        }
    });
    let update_pile = move |_| {
        let deck = common_deck.read().clone();
        if *is_pile.read() {
            *common_deck.write() = DeckOrPile::Deck(deck.into_deck(&db.read()));
        } else {
            *common_deck.write() = DeckOrPile::Pile(deck.into_pile());

            track_event(
                EventType::EditDeck,
                EventData {
                    action: "Change to pile".into(),
                },
            );
        }
        common_deck.write().sort(&db.read());
        AUTO_SAVE_DECK.write().replace(common_deck.read().clone());
        *is_pile.write() ^= true;
    };

    let mut pending_clear = use_signal(|| false);
    // any change to the deck cancels the confirmation
    use_effect(move || {
        let _ = common_deck.read();
        pending_clear.set(false);
    });
    let clear_deck = move |_| {
        if !*pending_clear.read() {
            pending_clear.set(true);
            return;
        }

        // not auto-saved, so the last deck can still be loaded back
        let empty_deck = match &*common_deck.read() {
            DeckOrPile::Deck(_) => DeckOrPile::default(),
            DeckOrPile::Pile(_) => DeckOrPile::Pile(PileOfCards::default()),
        };
        common_deck.set(empty_deck);
        deck_name.set(String::new());

        track_event(
            EventType::EditDeck,
            EventData {
                action: "Clear deck".into(),
            },
        );
    };

    let is_picture_import =
        || *CURRENT_PAGE.read() == Page::Import && *IMPORT_FORMAT.read() == Some(DeckType::Picture);
    let mut is_card_edit = use_signal(|| *is_edit.read() || is_picture_import());
    let mut is_details_edit = use_signal(|| {
        *is_edit.read() || *CURRENT_PAGE.read() == Page::Export || is_picture_import()
    });
    use_effect(move || {
        let picture_import = is_picture_import();
        is_card_edit.set(*is_edit.read() || picture_import);
        is_details_edit
            .set(*is_edit.read() || *CURRENT_PAGE.read() == Page::Export || picture_import);
    });

    // display order, used for popup navigation
    let mut nav_cards: CardNavList = use_signal(Vec::new);
    use_context_provider(|| nav_cards);
    use_effect(move || {
        let nav = match &*common_deck.read() {
            DeckOrPile::Deck(deck) => deck
                .oshi
                .iter()
                .map(|card| (card.clone(), CardType::Oshi))
                .chain(
                    deck.cheer_deck
                        .iter()
                        .map(|card| (card.clone(), CardType::Cheer)),
                )
                .chain(
                    deck.main_deck
                        .iter()
                        .map(|card| (card.clone(), CardType::Main)),
                )
                .collect::<Vec<_>>(),
            DeckOrPile::Pile(pile) => pile
                .cards
                .iter()
                .map(|card| (card.clone(), CardType::Main))
                .collect::<Vec<_>>(),
        };
        *nav_cards.write() = nav;
    });

    let deck = common_deck.read();

    // Don't render anything if the deck is empty
    if *deck == Default::default() && !*is_edit.read() {
        return rsx! {};
    };

    let preview = match &*deck {
        DeckOrPile::Deck(deck) => {
            let show_oshi = deck.oshi.is_some();
            let oshi = deck.oshi.iter().map(|card| {
                rsx! {
                    Card {
                        card: card.clone(),
                        card_type: CardType::Oshi,
                        card_lang,
                        is_preview: true,
                        image_options: *image_options.read(),
                        db,
                        common_deck,
                        is_edit: is_card_edit,
                        is_details_edit,
                        show_price,
                    }
                }
            });

            let show_main_deck = !deck.main_deck.is_empty();
            let main_deck = deck.main_deck.iter().map(|card| {
                rsx! {
                    Card {
                        card: card.clone(),
                        card_type: CardType::Main,
                        card_lang,
                        is_preview: true,
                        image_options: *image_options.read(),
                        db,
                        common_deck,
                        is_edit: is_card_edit,
                        is_details_edit,
                        show_price,
                    }
                }
            });

            let show_cheer_deck = !deck.cheer_deck.is_empty();
            let cheer_deck = deck.cheer_deck.iter().map(|card| {
                rsx! {
                    Card {
                        card: card.clone(),
                        card_type: CardType::Cheer,
                        card_lang,
                        is_preview: true,
                        image_options: *image_options.read(),
                        db,
                        common_deck,
                        is_edit: is_card_edit,
                        is_details_edit,
                        show_price,
                    }
                }
            });

            rsx! {
                if show_oshi || show_cheer_deck {
                    div { class: "block is-flex is-flex-wrap-wrap",
                        if show_oshi {
                            div { class: "mx-1",
                                h3 { class: "subtitle mb-0", "Oshi" }
                                div { class: "block is-flex is-flex-wrap-wrap", {oshi} }
                            }
                        }
                        if show_cheer_deck {
                            div { class: "mx-1",
                                h3 { class: "subtitle mb-0", "Cheer deck" }
                                div { class: "block is-flex is-flex-wrap-wrap", {cheer_deck} }
                            }
                        }
                    }
                }
                if show_main_deck {
                    div { class: "block mx-1",
                        h3 { class: "subtitle mb-0", "Main deck" }
                        div { class: "block is-flex is-flex-wrap-wrap", {main_deck} }
                    }
                }
            }
        }
        DeckOrPile::Pile(pile) => {
            let show_cards = !pile.cards.is_empty();
            let cards = pile.cards.iter().map(move |card| {
                rsx! {
                    Card {
                        card: card.clone(),
                        card_type: CardType::Main,
                        card_lang,
                        is_preview: true,
                        image_options: *image_options.read(),
                        db,
                        common_deck,
                        is_edit: is_card_edit,
                        is_details_edit,
                        show_price,
                    }
                }
            });

            rsx! {
                if show_cards {
                    div { class: "block mx-1",
                        div { class: "block is-flex is-flex-wrap-wrap", {cards} }
                    }
                }
            }
        }
    };

    let db_signal = db;
    let db = db.read();

    let prices = CARDS_PRICES.read();
    let price_service = *PRICE_SERVICE.read();
    let show_price = *show_price.read();
    let free_basic_cheers = *FREE_BASIC_CHEERS.read();
    let price = if show_price {
        deck.price_display(&db, &prices, price_service, free_basic_cheers)
    } else {
        String::new()
    };

    rsx! {
        h2 { class: "title is-4",
            match &*deck {
                DeckOrPile::Deck(_) => "Deck preview",
                DeckOrPile::Pile(_) => "Pile of cards preview",
            }
        }
        div { class: "subtitle is-6 is-spaced",
            if *is_edit.read() {
                div { class: "control",
                    label {
                        "for": "preview_deck_name",
                        class: "has-text-weight-medium",
                        "Name:"
                    }
                    input {
                        id: "preview_deck_name",
                        class: "deck-name-inline-input",
                        r#type: "text",
                        "aria-label": "Deck name",
                        oninput: update_deck_name,
                        maxlength: 100,
                        placeholder: "Enter a name...",
                        value: "{deck_name}",
                    }
                }
            } else {
                if let Some(name) = deck.name() {
                    div { "Name: {name}" }
                }
            }
            if show_price {
                div { "Price: {price}" }
            }
            if *is_edit.read() {
                div { class: "field",
                    div { class: "control",
                        div { class: "is-flex is-align-items-center",
                            label { class: "checkbox",
                                input {
                                    r#type: "checkbox",
                                    checked: *is_pile.read(),
                                    onclick: update_pile,
                                }
                                " It's a "
                                Tooltip {
                                    tooltip: String::from(
                                        "A flat card list for printing or exports without deck structure limits.",
                                    ),
                                    "pile of cards"
                                }
                            }
                        }
                    }
                }
                div { class: "field",
                    div { class: "control",
                        button {
                            class: if *pending_clear.read() { "button is-small is-danger" } else { "button is-small" },
                            r#type: "button",
                            disabled: deck.is_empty() && deck.name().is_none(),
                            onclick: clear_deck,
                            onblur: move |_| pending_clear.set(false),
                            span { class: if *pending_clear.read() { "icon" } else { "icon has-text-danger" },
                                i { class: "fa-solid fa-trash" }
                            }
                            span {
                                if *pending_clear.read() {
                                    "Click again to clear"
                                } else if *is_pile.read() {
                                    "Clear pile"
                                } else {
                                    "Clear deck"
                                }
                            }
                        }
                    }
                }
            }
        }
        div { style: "--card-img-width: {SETTINGS.read().card_img_width}px",
            if *is_edit.read() {
                DeckStatsPanel {
                    card_lang,
                    image_options,
                    db: db_signal,
                    common_deck,
                }
            }
            {preview}
        }
    }
}
