//! Opens the deck of a link (see [`crate::sources::share_link`]), and makes links.

use dioxus::{logger::tracing::debug, prelude::*};
use gloo::{timers::callback::Timeout, utils::window};
use hocg_fan_sim_assets_model::CardsDatabase;
use itertools::Itertools;
use js_sys::Reflect;
use serde::Serialize;
use wasm_bindgen_futures::JsFuture;

use crate::{
    AUTO_SAVE_DECK, CARDS_DB, COMMON_DECK, CURRENT_PAGE, EDIT_DECK, PREVIEW_IMAGE_OPTIONS, Page,
    SHOW_PRICE,
    components::save_load::{SaveDeckOrPile, auto_save_opened_deck, keep_replaced_decks},
    sources::{
        DeckLike, DeckOrPile, ImageOptions, deck_log,
        share_link::{Link, LinkError, SharedDeck, deck_link},
    },
    tracker::{EventType, TrackEvent, track_event},
};

const APP_PATH: &str = "/hocg-deck-convert/";
/// The link being opened, so reloading the page before it's done doesn't lose it.
const PENDING_LINK_KEY: &str = "hocg-deck-convert.pending_link";

/// A link to open once the card database is loaded.
static PENDING_LINK: GlobalSignal<Option<Link>> = Signal::global(|| None);
/// The link being opened. Opening another one, or closing the notice, cancels it.
static OPENING_LINK: GlobalSignal<Option<Link>> = Signal::global(|| None);
static OPENED_DECK: GlobalSignal<Option<OpenedDeck>> = Signal::global(|| None);
static NOTICE: GlobalSignal<Option<Notice>> = Signal::global(|| None);

/// The deck of a link, before it's matched with the card database.
#[derive(Debug, Clone)]
enum Contents {
    Shared(SharedDeck),
    DeckLog(deck_log::Deck),
}

impl Contents {
    /// The deck, and the card numbers shown in another printing than the one of the link.
    fn resolve(&self, db: &CardsDatabase) -> (DeckOrPile, Vec<String>) {
        match self {
            Contents::Shared(deck) => deck.to_deck_or_pile(db),
            Contents::DeckLog(deck) => (
                DeckOrPile::Deck(deck_log::Deck::to_common_deck(deck.clone(), db)),
                vec![],
            ),
        }
    }
}

/// The deck last opened from a link, to look for its missing cards again when a newer card
/// database is loaded.
struct OpenedDeck {
    contents: Contents,
    deck: DeckOrPile,
}

#[derive(Clone, PartialEq)]
enum Notice {
    Opening(Link),
    Opened {
        name: Option<String>,
        unknown: Vec<String>,
        other_printings: Vec<String>,
        /// The deck that was open before.
        previous: Option<DeckOrPile>,
        /// Whether decks that weren't saved were added to the saved decks.
        kept: bool,
    },
    /// Opening the link would lose the current deck, because it couldn't be saved.
    NotKept {
        link: Link,
        error: String,
    },
    Failed {
        message: String,
        /// For errors that can go away.
        retry: Option<Link>,
    },
}

#[derive(Serialize)]
struct EventData {
    format: &'static str,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}
impl TrackEvent for EventData {}

/// What kind of link was used. Never what is in it.
fn track_opened(link: &Link, error: Option<String>) {
    track_event(
        EventType::Import("Share link".into()),
        EventData {
            format: "Share link",
            kind: match link {
                Link::Deck(_) => "deck",
                Link::DeckLog(_) => "deck_log",
            },
            error,
        },
    );
}

fn session_storage() -> Option<web_sys::Storage> {
    window().session_storage().ok().flatten()
}

fn forget_pending_link() {
    *PENDING_LINK.write() = None;
    *OPENING_LINK.write() = None;
    if let Some(ss) = session_storage() {
        let _ = ss.remove_item(PENDING_LINK_KEY);
    }
}

/// Takes the deck link out of the page URL, if there is one. It doesn't stay there: the deck can
/// be edited afterwards, and reloading the page must not bring the one of the link back.
pub fn take_link_from_url() {
    let location = window().location();
    let Some(link) = location
        .hash()
        .ok()
        .as_deref()
        .and_then(Link::from_fragment)
    else {
        return;
    };
    if let (Ok(history), Ok(path), Ok(search)) =
        (window().history(), location.pathname(), location.search())
    {
        let state = history.state().unwrap_or_default();
        let _ = history.replace_state_with_url(&state, "", Some(&format!("{path}{search}")));
    }
    request_link(link);
}

/// Opens the link of the page URL, or the one that was being opened when the page was reloaded.
pub fn restore_link() {
    take_link_from_url();
    if PENDING_LINK.peek().is_none()
        && let Some(link) = session_storage()
            .and_then(|ss| ss.get_item(PENDING_LINK_KEY).ok().flatten())
            .as_deref()
            .and_then(Link::from_fragment)
    {
        request_link(link);
    }
}

fn request_link(link: Link) {
    if let Some(ss) = session_storage() {
        let _ = ss.set_item(PENDING_LINK_KEY, &link.to_fragment());
    }
    *OPENING_LINK.write() = None;
    *NOTICE.write() = Some(Notice::Opening(link.clone()));
    *PENDING_LINK.write() = Some(link);
}

/// Opens the requested link, once the card database is loaded. Runs again on both changes.
pub fn open_pending_link(db: &CardsDatabase) {
    let link = PENDING_LINK.read().clone();
    if db.is_empty() {
        return;
    }
    let Some(link) = link else {
        find_missing_cards(db);
        return;
    };
    *PENDING_LINK.write() = None;
    *OPENING_LINK.write() = Some(link.clone());
    spawn(open_link(link, false));
}

async fn open_link(link: Link, lose_current: bool) {
    let contents = match &link {
        Link::Deck(code) => SharedDeck::decode(code)
            .map(Contents::Shared)
            .map_err(|err| (err.to_string(), None)),
        Link::DeckLog(code) => load_deck_log(code)
            .await
            .map(Contents::DeckLog)
            .map_err(|err| {
                let message = format!("Could not load this deck from Deck Log: {err}.");
                (message, Some(link.clone()))
            }),
    };
    // closed, or replaced by another link in the meantime
    if OPENING_LINK.peek().as_ref() != Some(&link) {
        return;
    }
    let resolved = contents.and_then(|contents| {
        let (deck, other_printings) = contents.resolve(&CARDS_DB.peek());
        if deck.is_empty() {
            return Err((LinkError::Broken.to_string(), None));
        }
        Ok((contents, deck, other_printings))
    });
    let (contents, deck, other_printings) = match resolved {
        Ok(resolved) => resolved,
        Err((message, retry)) => {
            track_opened(&link, Some(message.clone()));
            forget_pending_link();
            *NOTICE.write() = Some(Notice::Failed { message, retry });
            return;
        }
    };

    let kept = match replace_deck(&deck, true, lose_current).await {
        Ok(kept) => kept,
        Err(error) => {
            track_opened(&link, Some(error.clone()));
            forget_pending_link();
            *NOTICE.write() = Some(Notice::NotKept { link, error });
            return;
        }
    };
    track_opened(&link, None);
    forget_pending_link();
    *NOTICE.write() = Some(Notice::Opened {
        name: deck.name().clone().filter(|name| !name.trim().is_empty()),
        unknown: unknown_cards(&deck, &CARDS_DB.peek()),
        other_printings,
        previous: kept.previous,
        kept: kept.saved,
    });
    *OPENED_DECK.write() = Some(OpenedDeck { contents, deck });
}

async fn load_deck_log(code: &str) -> Result<deck_log::Deck, String> {
    let deck = if code.starts_with("https://") {
        deck_log::Deck::from_url(code).await
    } else if !code.is_empty() && code.chars().all(|c| c.is_ascii_alphanumeric()) {
        deck_log::Deck::from_code(None, code).await
    } else {
        Err("invalid code".into())
    };
    debug!("{:?}", deck);
    deck.map_err(|err| err.to_string())
}

fn unknown_cards(deck: &DeckOrPile, db: &CardsDatabase) -> Vec<String> {
    deck.all_cards()
        .filter(|card| card.is_unknown(db))
        .map(|card| card.card_number.clone())
        .unique()
        .collect()
}

struct Replaced {
    previous: Option<DeckOrPile>,
    saved: bool,
}

/// Shows another deck. The current one is added to the saved decks first, unless it's already
/// there, and nothing changes if that fails (without `lose_current`).
async fn replace_deck(
    deck: &DeckOrPile,
    from_link: bool,
    lose_current: bool,
) -> Result<Replaced, String> {
    let current = COMMON_DECK.peek().clone();
    let to_save = |deck| SaveDeckOrPile::from_deck_or_pile(deck, &CARDS_DB.peek());
    let saved = match keep_replaced_decks(to_save(&current), to_save(deck)).await {
        Ok(saved) => saved,
        Err(_) if lose_current => false,
        Err(err) => return Err(err),
    };
    show_deck(deck.clone(), from_link);
    // on the import page, as for any other import
    *CURRENT_PAGE.write() = Page::Import;
    *EDIT_DECK.write() = false;
    *SHOW_PRICE.write() = false;
    *PREVIEW_IMAGE_OPTIONS.write() = ImageOptions::card_details();
    Ok(Replaced {
        previous: Some(current).filter(|current| !current.is_empty() && current != deck),
        saved,
    })
}

fn show_deck(deck: DeckOrPile, from_link: bool) {
    auto_save_opened_deck(&deck, from_link, &CARDS_DB.peek());
    *COMMON_DECK.write() = deck.clone();
    *AUTO_SAVE_DECK.write() = Some(deck);
}

/// The first card database loaded may be an old cached copy, without the newest cards. Looks for
/// them in the newer one, unless the deck was changed since.
fn find_missing_cards(db: &CardsDatabase) {
    let Some(OpenedDeck { contents, deck }) = &*OPENED_DECK.peek() else {
        return;
    };
    if *COMMON_DECK.peek() != *deck {
        return;
    }
    let (new_deck, new_other_printings) = contents.resolve(db);
    if new_deck == *deck {
        return;
    }
    let contents = contents.clone();
    if let Some(Notice::Opened {
        unknown,
        other_printings,
        ..
    }) = &mut *NOTICE.write()
    {
        *unknown = unknown_cards(&new_deck, db);
        *other_printings = new_other_printings;
    }
    // not while `OPENED_DECK` is borrowed
    spawn(async move {
        show_deck(new_deck.clone(), true);
        *OPENED_DECK.write() = Some(OpenedDeck {
            contents,
            deck: new_deck,
        });
    });
}

/// Tells what happened to the last link opened.
#[component]
pub fn ShareLinkNotice(class: String) -> Element {
    let close = move |_| {
        forget_pending_link();
        *NOTICE.write() = None;
    };
    let back_to_previous = move |previous: DeckOrPile| async move {
        // the deck of the link may have been edited
        match replace_deck(&previous, false, false).await {
            Ok(_) => *NOTICE.write() = None,
            Err(message) => {
                *NOTICE.write() = Some(Notice::Failed {
                    message,
                    retry: None,
                })
            }
        }
    };

    let notice = NOTICE.read();
    let Some(notice) = &*notice else {
        return rsx! {};
    };
    let color = match notice {
        Notice::Opening(_) => "is-info",
        Notice::Opened {
            unknown,
            other_printings,
            ..
        } if unknown.is_empty() && other_printings.is_empty() => "is-success",
        Notice::Opened { .. } | Notice::NotKept { .. } => "is-warning",
        Notice::Failed { .. } => "is-danger",
    };

    rsx! {
        article { class: "message {color} {class}",
            div { class: "message-header",
                p { "Deck link" }
                button {
                    r#type: "button",
                    class: "delete",
                    "aria-label": "Close",
                    onclick: close,
                }
            }
            div { class: "message-body content",
                match notice {
                    Notice::Opening(Link::Deck(_)) => rsx! {
                        p { "Opening the deck..." }
                    },
                    Notice::Opening(Link::DeckLog(_)) => rsx! {
                        p { "Loading the deck from Deck Log..." }
                    },
                    Notice::Opened { name, unknown, other_printings, previous, kept } => rsx! {
                        p {
                            if let Some(name) = name {
                                "Opened '{name}'."
                            } else {
                                "Opened the deck of the link."
                            }
                            if *kept {
                                " The deck you were working on is now in Save/Load."
                            }
                        }
                        if !unknown.is_empty() {
                            p { "Unknown cards: {unknown.join(\", \")}" }
                        }
                        if !other_printings.is_empty() {
                            p { "Shown in another rarity or art: {other_printings.join(\", \")}" }
                        }
                        if let Some(previous) = previous.clone() {
                            button {
                                r#type: "button",
                                class: "button is-small",
                                onclick: move |_| back_to_previous(previous.clone()),
                                span { class: "icon",
                                    i { class: "fa-solid fa-rotate-left" }
                                }
                                span { "Back to my deck" }
                            }
                        }
                    },
                    Notice::NotKept { link, error } => rsx! {
                        p {
                            "The link was not opened, because it would replace your current deck, which could not be saved. ({error})"
                        }
                        button {
                            r#type: "button",
                            class: "button is-small",
                            onclick: {
                                let link = link.clone();
                                move |_| {
                                    let link = link.clone();
                                    *OPENING_LINK.write() = Some(link.clone());
                                    *NOTICE.write() = Some(Notice::Opening(link.clone()));
                                    open_link(link, true)
                                }
                            },
                            "Replace my deck"
                        }
                    },
                    Notice::Failed { message, retry } => rsx! {
                        p { "{message}" }
                        if let Some(link) = retry.clone() {
                            button {
                                r#type: "button",
                                class: "button is-small",
                                onclick: move |_| request_link(link.clone()),
                                "Try again"
                            }
                        }
                    },
                }
            }
        }
    }
}

#[derive(Clone, PartialEq)]
enum CopyResult {
    Copied,
    /// The browser refused, so the link is shown to be copied by hand.
    Manual(String),
    Error(LinkError),
}

/// Copies a link to the deck.
#[component]
pub fn CopyLinkButton(common_deck: Signal<DeckOrPile>, db: Signal<CardsDatabase>) -> Element {
    #[derive(Serialize)]
    struct EventData {
        format: &'static str,
        export_kind: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    }
    impl TrackEvent for EventData {}

    let mut result = use_signal(|| None::<CopyResult>);
    // it's about the deck as it was
    use_effect(move || {
        let _ = common_deck.read();
        result.set(None);
    });

    let copy_link = move |_| async move {
        let origin = window().location().origin().unwrap_or_default();
        let link = deck_link(
            &format!("{origin}{APP_PATH}"),
            &common_deck.peek(),
            &db.peek(),
        );
        track_event(
            EventType::Export("Share link".into()),
            EventData {
                format: "Share link",
                export_kind: "Copy",
                error: link.as_ref().err().map(|err| err.to_string()),
            },
        );
        let new_result = match link {
            Ok(link) if copy_text(&link).await => CopyResult::Copied,
            Ok(link) => CopyResult::Manual(link),
            Err(err) => CopyResult::Error(err),
        };
        let copied = new_result == CopyResult::Copied;
        result.set(Some(new_result));
        if copied {
            Timeout::new(2000, move || {
                if *result.peek() == Some(CopyResult::Copied) {
                    result.set(None);
                }
            })
            .forget();
        }
    };

    let copied = *result.read() == Some(CopyResult::Copied);
    rsx! {
        div { class: "field",
            div { class: "control",
                button {
                    r#type: "button",
                    class: "button is-small",
                    title: "Copy a link that opens this deck",
                    disabled: common_deck.read().is_empty(),
                    onclick: copy_link,
                    span { class: "icon",
                        i { class: if copied { "fa-solid fa-check" } else { "fa-solid fa-link" } }
                    }
                    span {
                        if copied {
                            "Link copied"
                        } else {
                            "Copy link"
                        }
                    }
                }
            }
            match &*result.read() {
                Some(CopyResult::Manual(link)) => rsx! {
                    p { class: "help", "Copy this link:" }
                    input {
                        class: "input is-small",
                        r#type: "text",
                        readonly: true,
                        "aria-label": "Deck link",
                        value: "{link}",
                    }
                },
                Some(CopyResult::Error(err)) => rsx! {
                    p { class: "help is-danger", "{err}" }
                },
                Some(CopyResult::Copied) | None => rsx! {},
            }
        }
    }
}

async fn copy_text(text: &str) -> bool {
    let navigator = window().navigator();
    // missing outside of secure contexts
    if !Reflect::get(&navigator, &"clipboard".into()).is_ok_and(|value| value.is_object()) {
        return false;
    }
    JsFuture::from(navigator.clipboard().write_text(text))
        .await
        .is_ok()
}
