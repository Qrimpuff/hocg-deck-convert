#![allow(non_snake_case)]

mod app_state;
mod components;
mod settings;
mod sources;
mod tracker;

use std::collections::BTreeMap;

use components::deck_preview::DeckPreview;
use dioxus::{
    logger::tracing::{debug, error, warn},
    prelude::*,
};
use futures::StreamExt;
use gloo::{
    events::EventListener,
    file::{Blob, BlobContents},
    utils::{document, window},
};
use hocg_fan_sim_assets_model::{self as hocg, CardOrderingOptions};
use hocg_fan_sim_assets_model::{CardsDatabase, Language, ProductsDatabase, QnaDatabase};
use icu_time::TimeZone;
use itertools::Itertools;
use price_check::PriceCache;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use settings::SettingsPage;
use sources::*;
use tracker::{EventType, track_event, track_external_url};
use wasm_bindgen::prelude::*;
use web_sys::Url;

use crate::{
    components::{
        card_search::{FilterRarity, FilterRelease, prepare_text_cache},
        changelog::{has_unseen_changes, show_changelog},
        modal_popup::ModalPopupStack,
        save_load::{SaveDeckOrPile, SaveLoadPage},
        tooltip::Tooltip,
    },
    sources::price_check::PriceCheckService,
    tracker::{TrackEvent, track_error, track_internal_url},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const GIT_HASH: Option<&str> = option_env!("GIT_HASH");
const GIT_TIMESTAMP: Option<&str> = option_env!("GIT_TIMESTAMP");
/// Base URL of the API. Set `HOCG_API_URL` at build time to test against a local one.
const HOCG_DECK_CONVERT_API: &str = match option_env!("HOCG_API_URL") {
    Some(url) => url,
    None => "https://hocg-deck-convert-api.onrender.com",
};
/// Base URL of the cards database and images. Set `HOCG_ASSETS_URL` at build time to test
/// against a local copy of the `gh-pages` branch.
pub const HOCG_ASSETS_URL: &str = match option_env!("HOCG_ASSETS_URL") {
    Some(url) => url,
    None => "https://qrimpuff.github.io/hocg-fan-sim-assets",
};

static ERROR_MESSAGE: GlobalSignal<String> = Signal::global(Default::default);
static CARDS_DB: GlobalSignal<CardsDatabase> = Signal::global(Default::default);
/// The products cards are released in. Optional: empty until loaded, or if it can't be.
static PRODUCTS_DB: GlobalSignal<ProductsDatabase> = Signal::global(Default::default);
/// The official Q&As. Optional: empty until loaded, or if they can't be.
static QNAS_DB: GlobalSignal<QnaDatabase> = Signal::global(Default::default);
static ALL_CARDS_SORTED: GlobalSignal<Vec<(hocg::Card, (String, String))>> =
    Signal::global(Default::default);
static CARDS_PRICES: GlobalSignal<PriceCache> = Signal::global(Default::default);
static CURRENT_PAGE: GlobalSignal<Page> = Signal::global(|| Page::Import);
static IMPORT_FORMAT: GlobalSignal<Option<DeckType>> = Signal::global(|| None);
static EXPORT_FORMAT: GlobalSignal<Option<DeckType>> = Signal::global(|| None);

static COMMON_DECK: GlobalSignal<DeckOrPile> = Signal::global(Default::default);
static AUTO_SAVE_DECK: GlobalSignal<Option<DeckOrPile>> = Signal::global(|| None);
static PREVIEW_CARD_LANG: GlobalSignal<CardLanguage> = Signal::global(|| CardLanguage::Japanese);
// default to the first export format (holoDelta)
static PREVIEW_IMAGE_OPTIONS: GlobalSignal<ImageOptions> = Signal::global(ImageOptions::holodelta);
static EDIT_DECK: GlobalSignal<bool> = Signal::global(|| false);
static GLOBAL_RELEASE: GlobalSignal<FilterRelease> = Signal::global(|| FilterRelease::All);
static GLOBAL_RARITY: GlobalSignal<FilterRarity> = Signal::global(|| FilterRarity::All);
static PRICE_SERVICE: GlobalSignal<PriceCheckService> =
    Signal::global(|| PriceCheckService::Yuyutei);
static SHOW_PRICE: GlobalSignal<bool> = Signal::global(|| false);
static FREE_BASIC_CHEERS: GlobalSignal<bool> = Signal::global(|| false);

const PAGE_LABELS_MIN_WIDTH: i32 = 360;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Page {
    Import,
    Edit,
    Export,
    SaveLoad,
    Settings,
}

fn main() {
    launch(App);
}

/// Fetches and prepares the card database. Returns the message to show on failure.
async fn load_cards_db() -> Result<(), &'static str> {
    let Ok(card_db) = reqwest::get(format!("{HOCG_ASSETS_URL}/hocg_cards.json")).await else {
        error!("Failed to fetch cards database from GitHub");
        track_error("Failed to fetch cards database from GitHub");
        return Err("There was an error while loading the card database. Please try again later.");
    };
    let Ok(card_db): Result<BTreeMap<String, hocg::Card>, _> = card_db.json().await else {
        error!("Failed to parse card database");
        track_error("Failed to parse card database");
        return Err(
            "There was an error while loading the card database. Please refresh the page or try again later.",
        );
    };

    let mut all_cards = card_db.values().collect_vec();
    // that sort is costly, so we do it once per load of the cards
    let sort_opt = CardOrderingOptions::default();
    all_cards.sort_by_key(|c| sort_opt.for_card(c));

    *ALL_CARDS_SORTED.write() = all_cards
        .into_iter()
        .cloned()
        .map(|card| {
            let cache = prepare_text_cache(&card);
            (card, cache)
        })
        .collect();
    *CARDS_DB.write() = card_db;
    Ok(())
}

/// Fetches optional data, like the product catalog. Returns `None` on failure, so the current
/// data is kept (empty at first): the app works without it.
async fn load_optional_db<T: DeserializeOwned>(file: &str) -> Option<T> {
    let response = match reqwest::get(format!("{HOCG_ASSETS_URL}/{file}")).await {
        Ok(response) if response.status().is_success() => response,
        Ok(response) => {
            warn!("{file} unavailable: {}", response.status());
            return None;
        }
        Err(err) => {
            warn!("Failed to fetch {file}: {err}");
            return None;
        }
    };
    response
        .json::<T>()
        .await
        .inspect_err(|err| warn!("Failed to parse {file}: {err}"))
        .ok()
}

async fn load_products_db() {
    if let Some(products) = load_optional_db("hocg_products.json").await {
        *PRODUCTS_DB.write() = products;
    }
}

async fn load_qnas_db() {
    if let Some(qnas) = load_optional_db("hocg_qnas.json").await {
        *QNAS_DB.write() = qnas;
    }
}

#[component]
fn App() -> Element {
    done_loading();
    use_hook(app_state::restore);
    use_effect(app_state::save);
    use_effect(|| app_state::apply_pending_deck(&CARDS_DB.read()));

    // Loads the cards, then again whenever the service worker finds a newer card database
    // after serving its cached copy.
    let cards_db = use_coroutine(|mut updates: UnboundedReceiver<()>| async move {
        if let Err(message) = load_cards_db().await {
            *ERROR_MESSAGE.write() = message.into();
        }
        while updates.next().await.is_some() {
            // Keeps the current cards on failure.
            let _ = load_cards_db().await;
        }
    });
    let _cards_db_updates = use_signal(move || {
        EventListener::new(&window(), "hocg-cards-db-updated", move |_| {
            cards_db.send(());
        })
    });

    // Same for the product catalog, loaded alongside the cards without waiting for them.
    let products_db = use_coroutine(|mut updates: UnboundedReceiver<()>| async move {
        load_products_db().await;
        while updates.next().await.is_some() {
            load_products_db().await;
        }
    });
    let _products_db_updates = use_signal(move || {
        EventListener::new(&window(), "hocg-products-db-updated", move |_| {
            products_db.send(());
        })
    });

    // Same for the Q&As.
    let qnas_db = use_coroutine(|mut updates: UnboundedReceiver<()>| async move {
        load_qnas_db().await;
        while updates.next().await.is_some() {
            load_qnas_db().await;
        }
    });
    let _qnas_db_updates = use_signal(move || {
        EventListener::new(&window(), "hocg-qnas-db-updated", move |_| {
            qnas_db.send(());
        })
    });

    rsx! {
        section { class: "section",
            div { class: "container",
                h1 { class: "title", "hololive OCG Deck Converter" }

                div { class: "block",
                    p {
                        "Convert your hOCG deck between various formats, such as "
                        a {
                            href: "https://decklog-en.bushiroad.com/ja/create?c=108",
                            target: "_blank",
                            rel: "noopener",
                            onclick: |_| { track_external_url("Deck Log") },
                            "Deck Log"
                        }
                        ", "
                        a {
                            href: "https://holodelta.azurewebsites.net/",
                            onclick: |_| { track_external_url("holoDelta") },
                            target: "_blank",
                            rel: "noopener",
                            "holoDelta"
                        }
                        ", "
                        a {
                            href: "https://steamcommunity.com/sharedfiles/filedetails/?id=3302530285",
                            onclick: |_| { track_external_url("Tabletop Simulator") },
                            target: "_blank",
                            rel: "noopener",
                            "Tabletop Simulator"
                        }
                        ", or even printable proxy sheets."
                    }
                    p { class: "is-hidden-mobile",
                        "To build your deck from scratch, use "
                        a {
                            href: "#",
                            role: "button",
                            onclick: move |evt| {
                                evt.prevent_default();
                                *CURRENT_PAGE.write() = Page::Edit;
                                *PREVIEW_IMAGE_OPTIONS.write() = ImageOptions::card_details();
                                *EDIT_DECK.write() = true;
                                *SHOW_PRICE.write() = false;
                                track_internal_url("Edit deck");
                            },
                            "Edit deck"
                        }
                        ". You can also choose one of the "

                        a {
                            href: "#",
                            role: "button",
                            onclick: move |evt| {
                                evt.prevent_default();
                                *CURRENT_PAGE.write() = Page::Import;
                                *PREVIEW_IMAGE_OPTIONS.write() = ImageOptions::deck_log();
                                *EDIT_DECK.write() = false;
                                *SHOW_PRICE.write() = false;
                                *IMPORT_FORMAT.write() = Some(DeckType::StarterDecks);
                                track_internal_url("Official starter decks");
                            },
                            "official starter decks"
                        }
                        " to get you started."
                    }
                    p {
                        "If you have any questions about the game, or this tool, the "
                        a {
                            href: "https://discord.com/invite/GJ9RhA22nP",
                            target: "_blank",
                            rel: "noopener",
                            onclick: |_| { track_external_url("Discord - Hololive OCG Fan Server") },
                            span { class: "icon",
                                i { class: "fa-brands fa-discord" }
                            }
                            "Hololive OCG Fan Server"
                        }
                        " is welcoming."
                    }
                }
                div { class: "columns is-tablet",
                    div { class: "column is-two-fifths",
                        GlobalErrors { class: "is-hidden-tablet" }

                        Form {}
                    }
                    div { class: "column is-three-fifths",
                        GlobalErrors { class: "is-hidden-mobile" }

                        DeckPreview {
                            card_lang: PREVIEW_CARD_LANG.signal(),
                            image_options: PREVIEW_IMAGE_OPTIONS.signal(),
                            db: CARDS_DB.signal(),
                            common_deck: COMMON_DECK.signal(),
                            is_edit: EDIT_DECK.signal(),
                            show_price: SHOW_PRICE.signal(),
                        }
                    }
                }
            }
        }
        footer { class: "footer",
            div { class: "content has-text-centered has-text-grey",
                p {
                    "Made by "
                    a {
                        href: "https://github.com/Qrimpuff/hocg-deck-convert",
                        target: "_blank",
                        rel: "noopener",
                        onclick: |_| { track_external_url("GitHub - hocg-deck-convert") },
                        span { class: "icon",
                            i { class: "fa-brands fa-github" }
                        }
                        "Qrimpuff"
                    }
                    ". The source code is licensed under "
                    a {
                        href: "https://github.com/Qrimpuff/hocg-deck-convert/blob/main/LICENSE",
                        target: "_blank",
                        rel: "noopener",
                        onclick: |_| { track_external_url("GitHub - hocg-deck-convert - license") },
                        "MIT"
                    }
                    "."
                }
                p {
                    "For any comment or suggestion, please leave a message on the "
                    a {
                        href: "https://discord.com/channels/1251891737530601583/1289739439517470730",
                        target: "_blank",
                        rel: "noopener",
                        onclick: |_| { track_external_url("Discord - hololive OCG Deck Converter post") },
                        span { class: "icon",
                            i { class: "fa-brands fa-discord" }
                        }
                        "hololive OCG Deck Converter post"
                    }
                    " on Discord."
                }
                p {
                    "This is a fan website for the hololive Official Card Game and not affiliated with COVER Corp. "
                    "This project was made while following all guidelines under the "
                    a {
                        href: "https://en.hololive.tv/terms",
                        target: "_blank",
                        rel: "noopener",
                        onclick: |_| { track_external_url("hololive Derivative Works guidelines") },
                        "hololive Derivative Works guidelines"
                    }
                    ". © 2016 COVER Corp."
                }
                p {
                    "English card translations and proxies are provided by the "
                    a {
                        href: "https://discord.com/invite/GJ9RhA22nP",
                        target: "_blank",
                        rel: "noopener",
                        onclick: |_| { track_external_url("Discord - Hololive OCG Fan Server") },
                        span { class: "icon",
                            i { class: "fa-brands fa-discord" }
                        }
                        "Hololive OCG Fan Server"
                    }
                    "."
                }
                p { "Please support the official card game." }
                p {
                    span {
                        a {
                            href: "#",
                            role: "button",
                            title: "What's new",
                            onclick: |evt| {
                                evt.prevent_default();
                                show_changelog();
                            },
                            "v{VERSION}"
                        }
                        if let Some(git_hash) = GIT_HASH {
                            " ("
                            if let Some(git_timestamp) = GIT_TIMESTAMP {
                                Tooltip { tooltip: String::from(git_timestamp), "{git_hash}" }
                            } else {
                                "{git_hash}"
                            }
                            ")"
                        }
                    }
                }
            }

            ModalPopupStack {}
            picture::DropOverlay {}
        }
    }
}

#[component]
fn GlobalErrors(class: String) -> Element {
    rsx! {
        if !ERROR_MESSAGE.read().is_empty() {
            article { class: format!("message is-danger {}", class),
                div { class: "message-header",
                    p { "Error" }
                }
                div { class: "message-body content", {ERROR_MESSAGE.signal()} }
            }
        }
    }
}

fn should_show_page_labels() -> bool {
    document()
        .get_element_by_id("page-buttons-row")
        .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok())
        .map(|element| element.client_width() >= PAGE_LABELS_MIN_WIDTH)
        .unwrap_or(true)
}

#[component]
fn Form() -> Element {
    let mut import_format: Signal<Option<DeckType>> = IMPORT_FORMAT.signal();
    let mut export_format = EXPORT_FORMAT.signal();
    let mut show_page_labels = use_signal(|| true);
    use_effect(move || {
        if import_format.peek().is_none() {
            import_format.set(Some(DeckType::DeckLog));
        }
        show_page_labels.set(should_show_page_labels());
    });

    let _resize_listener = use_signal(move || {
        EventListener::new(&window(), "resize", move |_| {
            show_page_labels.set(should_show_page_labels());
        })
    });

    let show_page_labels = *show_page_labels.read();

    rsx! {
        div { class: "box",
            div {
                class: "mb-4 is-flex is-justify-content-center",
                id: "page-buttons-row",
                div { class: "buttons has-addons is-flex-wrap-nowrap",
                    button {
                        class: "button",
                        class: if *CURRENT_PAGE.read() == Page::Settings { "is-link is-selected" },
                        r#type: "button",
                        title: "Settings",
                        "aria-label": "Settings",
                        onclick: |_| {
                            *CURRENT_PAGE.write() = Page::Settings;
                            *EDIT_DECK.write() = false;
                            *SHOW_PRICE.write() = false;
                        },
                        span { class: "icon is-small",
                            i { class: "fa-solid fa-gear" }
                            // inside the icon, so the button stays square
                            if has_unseen_changes() {
                                span { class: "changelog-dot is-on-button", title: "New version" }
                            }
                        }
                        // only show label on mobile
                        if !show_page_labels && *CURRENT_PAGE.read() == Page::Settings {
                            span { "Settings" }
                        }
                    }
                    button {
                        class: "button",
                        class: if *CURRENT_PAGE.read() == Page::SaveLoad { "is-link is-selected" },
                        r#type: "button",
                        title: "Save or load deck",
                        "aria-label": "Save or load deck",
                        onclick: |_| {
                            *CURRENT_PAGE.write() = Page::SaveLoad;
                            *EDIT_DECK.write() = false;
                            *SHOW_PRICE.write() = false;
                            *PREVIEW_IMAGE_OPTIONS.write() = ImageOptions::card_details();
                        },
                        span { class: "icon is-small",
                            i { class: "fa-solid fa-floppy-disk" }
                        }
                        // only show label on mobile
                        if !show_page_labels && *CURRENT_PAGE.read() == Page::SaveLoad {
                            span { "Save/Load" }
                        }
                    }
                    button {
                        class: "button",
                        class: if *CURRENT_PAGE.read() == Page::Import { "is-link is-selected" },
                        r#type: "button",
                        title: "Import deck",
                        "aria-label": "Import deck",
                        onclick: move |_| {
                            if import_format.read().is_none() {
                                *import_format.write() = Some(DeckType::DeckLog);
                            }
                            *CURRENT_PAGE.write() = Page::Import;
                            *EDIT_DECK.write() = false;
                            *SHOW_PRICE.write() = false;
                            *PREVIEW_IMAGE_OPTIONS.write() = match &*import_format.read() {
                                Some(DeckType::StarterDecks) => ImageOptions::deck_log(),
                                Some(DeckType::DeckLog) => ImageOptions::deck_log(),
                                Some(DeckType::HoloDelta) => ImageOptions::holodelta(),
                                Some(DeckType::TabletopSim) => ImageOptions::deck_log(),
                                Some(DeckType::HoloBuri) => ImageOptions::holodelta(),
                                Some(DeckType::Csv) => ImageOptions::card_details(),
                                Some(DeckType::Picture) => ImageOptions::card_details(),
                                Some(DeckType::OshiPocket) => ImageOptions::holodelta(),
                                _ => ImageOptions::holodelta(),
                            };
                        },
                        span { class: "icon is-small",
                            i { class: "fa-solid fa-cloud-arrow-down" }
                        }
                        if show_page_labels || *CURRENT_PAGE.read() == Page::Import {
                            span { "Import" }
                        }
                    }
                    button {
                        class: "button",
                        class: if *CURRENT_PAGE.read() == Page::Edit { "is-link is-selected" },
                        r#type: "button",
                        title: "Edit deck",
                        "aria-label": "Edit deck",
                        onclick: |_| {
                            *CURRENT_PAGE.write() = Page::Edit;
                            *EDIT_DECK.write() = true;
                            *SHOW_PRICE.write() = false;
                            *PREVIEW_IMAGE_OPTIONS.write() = ImageOptions::card_details();
                        },
                        span { class: "icon is-small",
                            i { class: "fa-solid fa-pen-to-square" }
                        }
                        if show_page_labels || *CURRENT_PAGE.read() == Page::Edit {
                            span { "Edit deck" }
                        }
                    }
                    button {
                        class: "button",
                        class: if *CURRENT_PAGE.read() == Page::Export { "is-link is-selected" },
                        r#type: "button",
                        title: "Export deck",
                        "aria-label": "Export deck",
                        onclick: move |_| {
                            if export_format.read().is_none() {
                                *export_format.write() = Some(DeckType::HoloDelta);
                            }
                            *CURRENT_PAGE.write() = Page::Export;
                            *EDIT_DECK.write() = false;
                            *SHOW_PRICE.write() = *export_format.read() == Some(DeckType::PriceCheck);
                            *PREVIEW_IMAGE_OPTIONS.write() = match &*export_format.read() {
                                Some(DeckType::Unknown) => ImageOptions::card_details(),
                                Some(DeckType::DeckLog) => ImageOptions::deck_log(),
                                Some(DeckType::HoloDelta) => ImageOptions::holodelta(),
                                Some(DeckType::HoloBuri) => ImageOptions::holodelta(),
                                Some(DeckType::OshiPocket) => ImageOptions::holodelta(),
                                Some(DeckType::TabletopSim) => ImageOptions::deck_log(),
                                Some(DeckType::ProxySheets) => ImageOptions::proxy_print(),
                                Some(DeckType::PriceCheck) => ImageOptions::price_check(),
                                Some(DeckType::DeckStats) => ImageOptions::holodelta(),
                                Some(DeckType::Csv) => ImageOptions::card_details(),
                                _ => ImageOptions::holodelta(),
                            };
                        },
                        span { class: "icon is-small",
                            i { class: "fa-solid fa-share" }
                        }
                        if show_page_labels || *CURRENT_PAGE.read() == Page::Export {
                            span { "Export" }
                        }
                    }
                }
            }

            span { class: if *CURRENT_PAGE.read() != Page::Import { "is-hidden" }, ImportPage {} }
            span { class: if *CURRENT_PAGE.read() != Page::Edit { "is-hidden" }, EditPage {} }
            span { class: if *CURRENT_PAGE.read() != Page::Export { "is-hidden" }, ExportPage {} }
            span { class: if *CURRENT_PAGE.read() != Page::Settings { "is-hidden" }, SettingsPage {} }
            span { class: if *CURRENT_PAGE.read() != Page::SaveLoad { "is-hidden" },
                SaveLoadPage { common_deck: COMMON_DECK.signal(), db: CARDS_DB.signal() }
            }
        }
    }
}

#[component]
pub fn ImportPage() -> Element {
    let mut import_format: Signal<Option<DeckType>> = IMPORT_FORMAT.signal();
    rsx! {
        div { class: "field",
            label { "for": "import_format", class: "label", "Import format" }
            div { class: "control",
                div { class: "select",
                    select {
                        id: "import_format",
                        oninput: move |ev| {
                            *SHOW_PRICE.write() = false;
                            crate::app_state::clear_import_inputs();
                            *PREVIEW_IMAGE_OPTIONS.write() = match ev.value().as_str() {
                                "starter_decks" => ImageOptions::deck_log(),
                                "deck_log" => ImageOptions::deck_log(),
                                "holo_delta" => ImageOptions::holodelta(),
                                "holoburi" => ImageOptions::holodelta(),
                                "oshipocket" => ImageOptions::holodelta(),
                                "hocg_tts" => ImageOptions::deck_log(),
                                "csv" => ImageOptions::card_details(),
                                "picture" => ImageOptions::card_details(),
                                _ => ImageOptions::holodelta(),
                            };
                            *import_format.write() = match ev.value().as_str() {
                                "starter_decks" => Some(DeckType::StarterDecks),
                                "deck_log" => Some(DeckType::DeckLog),
                                "holo_delta" => Some(DeckType::HoloDelta),
                                "holoburi" => Some(DeckType::HoloBuri),
                                "oshipocket" => Some(DeckType::OshiPocket),
                                "hocg_tts" => Some(DeckType::TabletopSim),
                                "csv" => Some(DeckType::Csv),
                                "picture" => Some(DeckType::Picture),
                                "unknown" => Some(DeckType::Unknown),
                                _ => None,
                            };
                        },
                        option {
                            value: "deck_log",
                            selected: *import_format.read() == Some(DeckType::DeckLog),
                            "Deck Log (Bushiroad)"
                        }
                        option {
                            value: "starter_decks",
                            selected: *import_format.read() == Some(DeckType::StarterDecks),
                            "Starter decks"
                        }
                        option {
                            value: "holo_delta",
                            selected: *import_format.read() == Some(DeckType::HoloDelta),
                            "holoDelta"
                        }
                        option {
                            value: "csv",
                            selected: *import_format.read() == Some(DeckType::Csv),
                            "Card list (CSV)"
                        }
                        option {
                            value: "picture",
                            selected: *import_format.read() == Some(DeckType::Picture),
                            "Picture or camera"
                        }
                        option {
                            value: "holoburi",
                            selected: *import_format.read() == Some(DeckType::HoloBuri),
                            "holoburi"
                        }
                        option {
                            value: "oshipocket",
                            selected: *import_format.read() == Some(DeckType::OshiPocket),
                            "OshiPocket"
                        }
                        option {
                            value: "hocg_tts",
                            selected: *import_format.read() == Some(DeckType::TabletopSim),
                            "Tabletop Simulator (by Noodlebrain)"
                        }
                        option {
                            value: "unknown",
                            selected: *import_format.read() == Some(DeckType::Unknown),
                            "I don't know..."
                        }
                    }
                }
            }
        }

        div {
            if *import_format.read() == Some(DeckType::StarterDecks) {
                starter_decks::Import { common_deck: COMMON_DECK.signal(), db: CARDS_DB.signal() }
            }
            if *import_format.read() == Some(DeckType::DeckLog) {
                deck_log::Import { common_deck: COMMON_DECK.signal(), db: CARDS_DB.signal() }
            }
            if *import_format.read() == Some(DeckType::HoloDelta) {
                holodelta::Import { common_deck: COMMON_DECK.signal(), db: CARDS_DB.signal() }
            }
            if *import_format.read() == Some(DeckType::HoloBuri) {
                holoburi::Import { common_deck: COMMON_DECK.signal(), db: CARDS_DB.signal() }
            }
            if *import_format.read() == Some(DeckType::OshiPocket) {
                oshipocket::Import { common_deck: COMMON_DECK.signal(), db: CARDS_DB.signal() }
            }
            if *import_format.read() == Some(DeckType::TabletopSim) {
                tabletop_sim::Import { common_deck: COMMON_DECK.signal(), db: CARDS_DB.signal() }
            }
            if *import_format.read() == Some(DeckType::Csv) {
                csv::Import {
                    common_deck: COMMON_DECK.signal(),
                    db: CARDS_DB.signal(),
                    products: PRODUCTS_DB.signal(),
                }
            }
            if *import_format.read() == Some(DeckType::Picture) {
                picture::Import { common_deck: COMMON_DECK.signal(), db: CARDS_DB.signal() }
            }
            if *import_format.read() == Some(DeckType::Unknown) {
                UnknownImport { common_deck: COMMON_DECK.signal(), db: CARDS_DB.signal() }
            }
        }
    }
}

#[component]
pub fn EditPage() -> Element {
    rsx! {
        edit_deck::Import {
            common_deck: COMMON_DECK.signal(),
            db: CARDS_DB.signal(),
            is_edit: EDIT_DECK.signal(),
        }
    }
}

#[component]
pub fn ExportPage() -> Element {
    let mut export_format = EXPORT_FORMAT.signal();
    rsx! {
        div { class: "field",
            label { "for": "export_format", class: "label", "Export format" }
            div { class: "control",
                div { class: "select",
                    select {
                        id: "export_format",
                        oninput: move |ev| {
                            *PRICE_SERVICE.write() = PriceCheckService::Yuyutei;
                            *PREVIEW_CARD_LANG.write() = match ev.value().as_str() {
                                "proxy_sheets" => CardLanguage::English,
                                "oshipocket" => CardLanguage::English,
                                _ => CardLanguage::Japanese,
                            };
                            *PREVIEW_IMAGE_OPTIONS.write() = match ev.value().as_str() {
                                "unknown" => ImageOptions::card_details(),
                                "deck_log" => ImageOptions::deck_log(),
                                "holo_delta" => ImageOptions::holodelta(),
                                "hocg_tts" => ImageOptions::deck_log(),
                                "holoburi" => ImageOptions::holodelta(),
                                "oshipocket" => ImageOptions::holodelta(),
                                "proxy_sheets" => ImageOptions::proxy_print(),
                                "price_check" => ImageOptions::price_check(),
                                "deck_stats" => ImageOptions::holodelta(),
                                "csv" => ImageOptions::card_details(),
                                _ => ImageOptions::holodelta(),
                            };
                            *export_format.write() = match ev.value().as_str() {
                                // disable any validation warning
                                "unknown" => Some(DeckType::Unknown),
                                "deck_log" => Some(DeckType::DeckLog),
                                "holo_delta" => Some(DeckType::HoloDelta),
                                "hocg_tts" => Some(DeckType::TabletopSim),
                                "holoburi" => Some(DeckType::HoloBuri),
                                "oshipocket" => Some(DeckType::OshiPocket),
                                "proxy_sheets" => Some(DeckType::ProxySheets),
                                "price_check" => Some(DeckType::PriceCheck),
                                "deck_stats" => Some(DeckType::DeckStats),
                                "csv" => Some(DeckType::Csv),
                                _ => None,
                            };
                            *SHOW_PRICE.write() = *export_format.read() == Some(DeckType::PriceCheck);
                        },
                        option {
                            value: "unknown",
                            selected: *export_format.read() == Some(DeckType::Unknown) || export_format.read().is_none(),
                            "None"
                        }
                        option {
                            value: "price_check",
                            selected: *export_format.read() == Some(DeckType::PriceCheck),
                            "Price check"
                        }
                        option {
                            value: "deck_stats",
                            selected: *export_format.read() == Some(DeckType::DeckStats),
                            "Deck stats and test hands"
                        }
                        option {
                            value: "proxy_sheets",
                            selected: *export_format.read() == Some(DeckType::ProxySheets),
                            "Proxy sheets (PDF)"
                        }
                        option {
                            value: "deck_log",
                            selected: *export_format.read() == Some(DeckType::DeckLog),
                            "Deck Log (Bushiroad)"
                        }
                        option {
                            value: "holo_delta",
                            selected: *export_format.read() == Some(DeckType::HoloDelta),
                            "holoDelta"
                        }
                        option {
                            value: "csv",
                            selected: *export_format.read() == Some(DeckType::Csv),
                            "Card list (CSV)"
                        }
                        option {
                            value: "holoburi",
                            selected: *export_format.read() == Some(DeckType::HoloBuri),
                            "holoburi"
                        }
                        option {
                            value: "oshipocket",
                            selected: *export_format.read() == Some(DeckType::OshiPocket),
                            "OshiPocket"
                        }
                        option {
                            value: "hocg_tts",
                            selected: *export_format.read() == Some(DeckType::TabletopSim),
                            "Tabletop Simulator (by Noodlebrain)"
                        }
                    }
                }
            }
        }

        div {
            if *export_format.read() == Some(DeckType::DeckLog) {
                deck_log::Export { common_deck: COMMON_DECK.signal(), db: CARDS_DB.signal() }
            }
            if *export_format.read() == Some(DeckType::HoloDelta) {
                holodelta::Export { common_deck: COMMON_DECK.signal(), db: CARDS_DB.signal() }
            }
            if *export_format.read() == Some(DeckType::TabletopSim) {
                tabletop_sim::Export { common_deck: COMMON_DECK.signal(), db: CARDS_DB.signal() }
            }
            if *export_format.read() == Some(DeckType::HoloBuri) {
                holoburi::Export { common_deck: COMMON_DECK.signal(), db: CARDS_DB.signal() }
            }
            if *export_format.read() == Some(DeckType::OshiPocket) {
                oshipocket::Export { common_deck: COMMON_DECK.signal(), db: CARDS_DB.signal() }
            }
            if *export_format.read() == Some(DeckType::ProxySheets) {
                proxy_sheets::Export { common_deck: COMMON_DECK.signal(), db: CARDS_DB.signal() }
            }
            if *export_format.read() == Some(DeckType::Csv) {
                csv::Export {
                    common_deck: COMMON_DECK.signal(),
                    db: CARDS_DB.signal(),
                    products: PRODUCTS_DB.signal(),
                    prices: CARDS_PRICES.signal(),
                }
            }
            if *export_format.read() == Some(DeckType::PriceCheck) {
                price_check::Export {
                    common_deck: COMMON_DECK.signal(),
                    db: CARDS_DB.signal(),
                    prices: CARDS_PRICES.signal(),
                    price_service: PRICE_SERVICE.signal(),
                    show_price: SHOW_PRICE.signal(),
                }
            }
            if *export_format.read() == Some(DeckType::DeckStats) {
                deck_stats::Export {
                    common_deck: COMMON_DECK.signal(),
                    db: CARDS_DB.signal(),
                    card_lang: PREVIEW_CARD_LANG.signal(),
                    image_options: PREVIEW_IMAGE_OPTIONS.signal(),
                }
            }
        }
    }
}

#[component]
pub fn UnknownImport(mut common_deck: Signal<DeckOrPile>, db: Signal<CardsDatabase>) -> Element {
    #[derive(Serialize)]
    struct EventData {
        format: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        file_format: Option<&'static str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    }
    impl TrackEvent for EventData {}

    let mut deck_error = use_signal(String::new);
    let mut deck_success = use_signal(String::new);
    let mut file_name = use_signal(String::new);

    let from_file = move |event: Event<FormData>| async move {
        *deck_error.write() = "".into();
        *deck_success.write() = "".into();
        *file_name.write() = "".into();
        let files = event.files();
        for file in &files {
            *file_name.write() = file.name();

            if let Ok(contents) = file.read_bytes().await {
                let contents = contents.to_vec();

                // holoDelta
                let deck = holodelta::Deck::from_file(&contents);
                debug!("{:?}", deck);
                if let Ok(deck) = deck {
                    *common_deck.write() =
                        DeckOrPile::Deck(holodelta::Deck::to_common_deck(deck, &db.read()));
                    *PREVIEW_IMAGE_OPTIONS.write() = ImageOptions::holodelta();
                    *deck_success.write() = "Deck file format: holoDelta".into();
                    track_event(
                        EventType::Import("Unknown".into()),
                        EventData {
                            format: "Unknown",
                            file_format: Some("holoDelta"),
                            error: None,
                        },
                    );
                    AUTO_SAVE_DECK.write().replace(common_deck.read().clone());
                    return;
                }

                // Tabletop Sim
                let deck = tabletop_sim::Deck::from_file(&contents);
                debug!("{:?}", deck);
                if let Ok(deck) = deck {
                    *common_deck.write() =
                        DeckOrPile::Deck(tabletop_sim::Deck::to_common_deck(deck, &db.read()));
                    *PREVIEW_IMAGE_OPTIONS.write() = ImageOptions::deck_log();
                    *deck_success.write() =
                        "Deck file format: Tabletop Simulator (by Noodlebrain)".into();
                    track_event(
                        EventType::Import("Unknown".into()),
                        EventData {
                            format: "Unknown",
                            file_format: Some("Tabletop Sim"),
                            error: None,
                        },
                    );
                    AUTO_SAVE_DECK.write().replace(common_deck.read().clone());
                    return;
                }

                // holoburi
                let deck = holoburi::Deck::from_file(&contents);
                debug!("{:?}", deck);
                if let Ok(deck) = deck {
                    *common_deck.write() =
                        DeckOrPile::Deck(holoburi::Deck::to_common_deck(deck, &db.read()));
                    *PREVIEW_IMAGE_OPTIONS.write() = ImageOptions::holodelta();
                    *deck_success.write() = "Deck file format: Holoburi".into();
                    track_event(
                        EventType::Import("Unknown".into()),
                        EventData {
                            format: "Unknown",
                            file_format: Some("holoburi"),
                            error: None,
                        },
                    );
                    AUTO_SAVE_DECK.write().replace(common_deck.read().clone());
                    return;
                }

                // Saved deck file
                let deck = serde_json::from_slice::<SaveDeckOrPile>(&contents);
                debug!("{:?}", deck);
                if let Ok(deck) = deck {
                    *common_deck.write() = deck.to_deck_or_pile(&db.read());
                    *PREVIEW_IMAGE_OPTIONS.write() = ImageOptions::card_details();
                    *deck_success.write() =
                        "Deck file format: hololive OCG Deck Converter Saved deck".into();
                    track_event(
                        EventType::Import("Unknown".into()),
                        EventData {
                            format: "Unknown",
                            file_format: Some("Saved deck"),
                            error: None,
                        },
                    );
                    AUTO_SAVE_DECK.write().replace(common_deck.read().clone());
                    return;
                }

                // Proxy sheets PDF (the deck is stored in its metadata)
                let deck = proxy_sheets::deck_from_pdf(&contents);
                debug!("{:?}", deck);
                if let Some(deck) = deck {
                    *common_deck.write() = deck.to_deck_or_pile(&db.read());
                    *PREVIEW_IMAGE_OPTIONS.write() = ImageOptions::card_details();
                    *deck_success.write() = "Deck file format: Proxy sheets (PDF)".into();
                    track_event(
                        EventType::Import("Unknown".into()),
                        EventData {
                            format: "Unknown",
                            file_format: Some("Proxy sheets (PDF)"),
                            error: None,
                        },
                    );
                    AUTO_SAVE_DECK.write().replace(common_deck.read().clone());
                    return;
                }

                // CSV card list
                if let Ok(text) = std::str::from_utf8(&contents)
                    && let Ok(imported) = csv::import_csv(text, &db.read(), &PRODUCTS_DB.read())
                    && !imported.deck.is_empty()
                {
                    *common_deck.write() = imported.deck;
                    *PREVIEW_IMAGE_OPTIONS.write() = ImageOptions::card_details();
                    *deck_success.write() = if imported.issues.is_empty() {
                        "Deck file format: Card list (CSV)".into()
                    } else {
                        format!(
                            "Deck file format: Card list (CSV), {} rows to check (see the Card list (CSV) import)",
                            imported.issues.len()
                        )
                    };
                    track_event(
                        EventType::Import("Unknown".into()),
                        EventData {
                            format: "Unknown",
                            file_format: Some("CSV"),
                            error: None,
                        },
                    );
                    AUTO_SAVE_DECK.write().replace(common_deck.read().clone());
                    return;
                }

                *deck_error.write() = "Cannot parse deck file".into();
                track_event(
                    EventType::Import("Unknown".into()),
                    EventData {
                        format: "Unknown",
                        file_format: None,
                        error: Some("Cannot parse deck file".into()),
                    },
                );
            }
        }
    };

    rsx! {
        div { class: "field",
            div { class: "control",
                div {
                    class: "file",
                    class: if !file_name.read().is_empty() { "has-name" },
                    label { "for": "unknown_import_file", class: "file-label",
                        input {
                            id: "unknown_import_file",
                            r#type: "file",
                            class: "file-input",
                            onchange: from_file,
                        }
                        span { class: "file-cta",
                            span { class: "file-icon",
                                i { class: "fa-solid fa-upload" }
                            }
                            span { class: "file-label", " Load a file… " }
                        }
                        if !file_name.read().is_empty() {
                            span { class: "file-name", "{file_name}" }
                        }
                    }
                }
            }
            p { class: "help is-success", "{deck_success}" }
            p { class: "help is-danger", "{deck_error}" }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CardType {
    Oshi,
    Cheer,
    Main,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash, PartialOrd, Ord)]
pub enum CardLanguage {
    Japanese,
    English,
}

impl From<CardLanguage> for Language {
    fn from(lang: CardLanguage) -> Self {
        match lang {
            CardLanguage::Japanese => Language::Japanese,
            CardLanguage::English => Language::English,
        }
    }
}

pub fn download_file(file_name: &str, content: impl BlobContents) {
    let a = document()
        .create_element("a")
        .unwrap()
        .dyn_into::<web_sys::HtmlElement>()
        .unwrap();
    document().body().unwrap().append_child(&a).unwrap();
    a.set_class_name("is-hidden");
    let blob = Blob::new_with_options(content, Some("octet/stream"));
    let url = Url::create_object_url_with_blob(&blob.into()).unwrap();
    a.set_attribute("href", &url).unwrap();
    a.set_attribute("download", file_name).unwrap();
    a.click();
    Url::revoke_object_url(&url).unwrap();
    document().body().unwrap().remove_child(&a).unwrap();
}

pub fn done_loading() {
    if let Some(loading) = document().get_element_by_id("loading") {
        loading.remove();

        track_event(EventType::Entry, Option::<()>::None);
    }
}

pub fn get_local_country() -> Option<String> {
    let local_iana_zone = js_sys::eval("Intl.DateTimeFormat().resolvedOptions().timeZone")
        .ok()?
        .as_string()?;
    let bcp47_id = TimeZone::from_iana_id(&local_iana_zone);
    if bcp47_id.is_unknown() {
        return None;
    }
    let bcp47_str = bcp47_id.0.as_str();
    if bcp47_str.len() >= 2 {
        // Extract the prefix (e.g., "ca") and convert it to uppercase ("CA")
        let country_iso = bcp47_str[0..2].to_uppercase();
        Some(country_iso)
    } else {
        None
    }
}
