//! Import of the cards in a picture: a screenshot of a deck builder, or a photo of cards.
//!
//! The cards and their number of copies are found by the `hocg-deck-convert-picture` crate.
//! Everything runs in the browser: the picture is decoded by the browser (no image codecs in
//! the app), and never uploaded.

mod camera;

use std::cell::RefCell;
use std::collections::HashMap;

use dioxus::logger::tracing::debug;
use dioxus::prelude::*;
use futures::StreamExt;
use futures::channel::oneshot;
use futures::future::{Either, select};
use gloo::events::{EventListener, EventListenerOptions};
use gloo::timers::future::TimeoutFuture;
use hocg_deck_convert_picture::{
    FoundCard, Library, Phase, Problem, Reading, RgbImage, Shrink, longest_of_details,
    longest_to_read,
};
use hocg_fan_sim_assets_model::card_codes::{self, CardCodes};
use hocg_fan_sim_assets_model::recognition::{self, RecognitionTable};
use serde::{Deserialize, Serialize};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

use super::{
    CardsDatabase, CommonCard, CommonDeck, DeckLike, DeckOrPile, DeckType, ImageOptions,
    MergeCommonCards, PileOfCards,
};
use crate::app_state::use_persisted;
use crate::components::modal_popup::{Popup, show_popup};
use crate::tracker::TrackEvent;
use crate::{
    AUTO_SAVE_DECK, COMMON_DECK, CURRENT_PAGE, CardType, EDIT_DECK, EventType, HOCG_ASSETS_URL,
    IMPORT_FORMAT, PREVIEW_IMAGE_OPTIONS, Page, SHOW_PRICE, track_event,
};

/// A picture dropped onto the app window, waiting to be picked up by [`Import`].
#[derive(Clone)]
struct DroppedPicture {
    name: String,
    blob: web_sys::Blob,
}

/// How long to wait for the published [`recognition`] hashes, in milliseconds (longer than the
/// service worker, which then has its own copy).
const RECOGNITION_TIMEOUT: u32 = 7000;

/// The same for the networks and their codes, which are larger.
const NETWORKS_TIMEOUT: u32 = 15000;

static PENDING_PICTURE: GlobalSignal<Option<DroppedPicture>> = Signal::global(|| None);
static CACHED_LIBRARY: GlobalSignal<Option<CachedLibrary>> = Signal::global(|| None);
static PICTURE_IMPORT_MODE: GlobalSignal<ImportMode> = Signal::global(|| ImportMode::Replace);

/// Order-independent fingerprint of the card-image hashes in `db`, so the precomputed
/// [`Library`] is reused across imports while the database is unchanged.
fn db_fingerprint(db: &CardsDatabase) -> u64 {
    let mut acc = 0u64;
    let mut count = 0u64;
    for card in db.values() {
        for (idx, illust) in card.illustrations.iter().enumerate() {
            let mut h: u64 = 0xcbf29ce484222325;
            let mut mix = |bytes: &[u8]| {
                for &b in bytes {
                    h ^= b as u64;
                    h = h.wrapping_mul(0x100000001b3);
                }
                h ^= 0xff;
                h = h.wrapping_mul(0x100000001b3);
            };
            mix(&(idx as u64).to_le_bytes());
            mix(illust.card_number.as_bytes());
            mix(illust.img_hash.as_bytes());
            acc = acc.wrapping_add(h);
            count += 1;
        }
    }
    acc ^ count.wrapping_mul(0x9e3779b97f4a7c15)
}

/// What is loaded to read pictures: the published hashes to recognize the cards in photos, the
/// networks that find them, and the published codes of the cards for these networks.
#[derive(Clone, Default)]
struct Loaded {
    recognition: Option<RecognitionTable>,
    networks: Option<Vec<u8>>,
    codes: Option<CardCodes>,
}

/// A [`Library`], the [`db_fingerprint`] it is for, and what was loaded for it while something is
/// missing.
#[derive(Clone)]
struct CachedLibrary {
    db: u64,
    library: Library,
    incomplete: Option<Loaded>,
}

thread_local! {
    /// Waiters for an in-flight full [`load_library`] download, keyed by [`db_fingerprint`].
    /// Prevents a second download of the networks and codes (~7 MB on first use) if the user
    /// closes the camera, restarts it, or switches to picture import while they are still loading.
    static IN_FLIGHT_LIBRARY: RefCell<HashMap<u64, Vec<oneshot::Sender<Library>>>> =
        RefCell::new(HashMap::new());
}

/// The library for the card database, with all that recognizes cards, loaded the first time (about
/// 7 MB for the networks, codes and hashes). What can't be loaded is tried again on a later use:
/// photos can be read with the hashes or with the networks and their codes.
async fn load_library(db: Signal<CardsDatabase>) -> Library {
    let fp = db_fingerprint(&db.peek());
    if let Some(cached) = CACHED_LIBRARY
        .peek()
        .clone()
        .filter(|cached| cached.db == fp && cached.incomplete.is_none())
    {
        return cached.library;
    }
    let (tx, rx) = oneshot::channel();
    let is_leader = IN_FLIGHT_LIBRARY.with(|slot| {
        let mut map = slot.borrow_mut();
        if let Some(waiters) = map.get_mut(&fp) {
            waiters.push(tx);
            false
        } else {
            map.insert(fp, vec![tx]);
            true
        }
    });
    if is_leader {
        wasm_bindgen_futures::spawn_local(async move {
            let library = load_library_inner(db, true).await;
            let waiters = IN_FLIGHT_LIBRARY
                .with(|slot| slot.borrow_mut().remove(&fp))
                .unwrap_or_default();
            for waiter in waiters {
                let _ = waiter.send(library.clone());
            }
        });
    }
    match rx.await {
        Ok(library) => library,
        Err(_) => load_library_inner(db, true).await,
    }
}

/// The library for the live camera on startup: only the published recognition hashes, so the
/// camera becomes usable right away while the networks and codes (about 7 MB on first use) load
/// in the background via [`load_library`]. Reuses anything picture import already cached.
async fn load_camera_library(db: Signal<CardsDatabase>) -> Library {
    load_library_inner(db, false).await
}

async fn load_library_inner(db: Signal<CardsDatabase>, with_networks: bool) -> Library {
    let cached = CACHED_LIBRARY.peek().clone();
    let cached = cached.filter(|cached| cached.db == db_fingerprint(&db.peek()));
    let loaded = match cached {
        Some(cached) if cached.incomplete.is_none() => return cached.library,
        Some(cached) if !with_networks && cached.library.has_recognition() => {
            return cached.library;
        }
        cached => (cached.and_then(|cached| cached.incomplete)).unwrap_or_default(),
    };
    let recognition_url = format!("{HOCG_ASSETS_URL}/{}", recognition::FILE_NAME);
    let (recognition, networks, codes) = if with_networks {
        let origin = web_sys::window().and_then(|window| window.location().origin().ok());
        let networks_url = format!(
            "{}/hocg-deck-convert/assets/networks.bin",
            origin.unwrap_or_default()
        );
        let codes_url = format!("{HOCG_ASSETS_URL}/{}", card_codes::FILE_NAME);
        futures::join!(
            or_load(
                loaded.recognition,
                recognition_url,
                RECOGNITION_TIMEOUT,
                RecognitionTable::parse,
            ),
            or_load(loaded.networks, networks_url, NETWORKS_TIMEOUT, |bytes| {
                Some(bytes.to_vec())
            }),
            or_load(loaded.codes, codes_url, NETWORKS_TIMEOUT, CardCodes::parse),
        )
    } else {
        let recognition = or_load(
            loaded.recognition,
            recognition_url,
            RECOGNITION_TIMEOUT,
            RecognitionTable::parse,
        )
        .await;
        (recognition, loaded.networks, loaded.codes)
    };
    // (the database can be a newer one now, and another load may have finished concurrently)
    let db = db.peek();
    let fp = db_fingerprint(&db);
    let latest = CACHED_LIBRARY
        .peek()
        .clone()
        .filter(|cached| cached.db == fp);
    if let Some(existing) = &latest
        && existing.incomplete.is_none()
    {
        return existing.library.clone();
    }
    let existing = latest
        .and_then(|cached| cached.incomplete)
        .unwrap_or_default();
    let recognition = recognition.or(existing.recognition);
    let networks = networks.or(existing.networks);
    let codes = codes.or(existing.codes);
    let none = RecognitionTable::default();
    let mut library = Library::with_recognition(&db, recognition.as_ref().unwrap_or(&none));
    if let (Some(networks), Some(codes)) = (&networks, &codes) {
        library = library.with_networks(networks, codes);
    }
    let is_complete = recognition.is_some() && networks.is_some() && codes.is_some();
    *CACHED_LIBRARY.write() = Some(CachedLibrary {
        db: fp,
        library: library.clone(),
        incomplete: (!is_complete).then_some(Loaded {
            recognition,
            networks,
            codes,
        }),
    });
    library
}

/// What was already loaded, or what is at this address, `None` if it can't be loaded before the
/// timeout (in milliseconds).
async fn or_load<T>(
    loaded: Option<T>,
    url: String,
    timeout: u32,
    parse: impl Fn(&[u8]) -> Option<T>,
) -> Option<T> {
    if loaded.is_some() {
        return loaded;
    }
    let load = async {
        let response = reqwest::get(url).await.ok()?.error_for_status().ok()?;
        parse(&response.bytes().await.ok()?)
    };
    match select(Box::pin(load), TimeoutFuture::new(timeout)).await {
        Either::Left((loaded, _)) => loaded,
        Either::Right(_) => None,
    }
}

/// Whether a file name has a common picture extension (when its type is unknown).
fn is_image_file_name(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "avif" | "heic" | "heif"
        )
    })
}

fn is_image_file(file: &web_sys::File) -> bool {
    let mime = file.type_();
    mime.starts_with("image/") || (mime.is_empty() && is_image_file_name(&file.name()))
}

/// Whether a drag carries a picture file (not text, or a `.csv` when the browser tells the types
/// of the files dragged).
fn is_image_file_drag(event: &web_sys::DragEvent) -> bool {
    let Some(data) = event.data_transfer() else {
        return false;
    };
    let types = data.types();
    if !(0..types.length()).any(|i| types.get(i).as_string().as_deref() == Some("Files")) {
        return false;
    }
    let items = data.items();
    let mimes: Vec<String> = (0..items.length())
        .filter_map(|i| items.get(i))
        .filter(|item| item.kind() == "file")
        .map(|item| item.type_())
        .collect();
    mimes.is_empty()
        || mimes
            .iter()
            .any(|m| m.is_empty() || m.starts_with("image/"))
}

/// App-wide drag-and-drop overlay: dropping a picture anywhere onto the app switches to the
/// picture importer and reads it (respecting Replace/Add when already importing pictures).
#[component]
pub fn DropOverlay() -> Element {
    let mut drag_depth = use_signal(|| 0u32);
    let mut listeners = use_signal(Vec::<EventListener>::new);

    use_hook(move || {
        let Some(window) = web_sys::window() else {
            return;
        };
        let options = EventListenerOptions::enable_prevent_default();
        let on_enter = EventListener::new_with_options(&window, "dragenter", options, move |e| {
            let Some(e) = e.dyn_ref::<web_sys::DragEvent>() else {
                return;
            };
            if is_image_file_drag(e) {
                e.prevent_default();
                let next = drag_depth.peek().saturating_add(1);
                *drag_depth.write() = next;
            }
        });
        let on_over = EventListener::new_with_options(&window, "dragover", options, move |e| {
            let Some(e) = e.dyn_ref::<web_sys::DragEvent>() else {
                return;
            };
            if is_image_file_drag(e) {
                e.prevent_default();
                if let Some(data) = e.data_transfer() {
                    data.set_drop_effect("copy");
                }
            }
        });
        let on_leave = EventListener::new(&window, "dragleave", move |_| {
            let cur = *drag_depth.peek();
            if cur > 0 {
                *drag_depth.write() = cur - 1;
            }
        });
        let on_end = EventListener::new(&window, "dragend", move |_| *drag_depth.write() = 0);
        let on_blur = EventListener::new(&window, "blur", move |_| *drag_depth.write() = 0);
        let on_drop = EventListener::new_with_options(&window, "drop", options, move |e| {
            *drag_depth.write() = 0;
            let Some(e) = e.dyn_ref::<web_sys::DragEvent>() else {
                return;
            };
            let files = e.data_transfer().and_then(|d| d.files());
            let Some(file) = files.and_then(|files| {
                (0..files.length())
                    .filter_map(|i| files.item(i))
                    .find(is_image_file)
            }) else {
                return;
            };
            e.prevent_default();
            let name = file.name();
            let name = if name.is_empty() {
                "Dropped picture".to_string()
            } else {
                name
            };
            *CURRENT_PAGE.write() = Page::Import;
            *IMPORT_FORMAT.write() = Some(DeckType::Picture);
            *EDIT_DECK.write() = false;
            *SHOW_PRICE.write() = false;
            *PREVIEW_IMAGE_OPTIONS.write() = ImageOptions::card_details();
            *PENDING_PICTURE.write() = Some(DroppedPicture {
                name,
                blob: file.into(),
            });
        });
        *listeners.write() = vec![on_enter, on_over, on_leave, on_end, on_blur, on_drop];
    });

    if *drag_depth.read() == 0 {
        return rsx! {};
    }

    let is_adding =
        *PICTURE_IMPORT_MODE.read() == ImportMode::Add && !COMMON_DECK.read().is_empty();

    rsx! {
        div { class: "picture-drop-overlay",
            div { class: "picture-drop-overlay-card",
                span { class: "icon is-large",
                    i { class: "fa-solid fa-image fa-2x" }
                }
                p { class: "title is-5 mt-3 mb-1",
                    if is_adding {
                        "Drop a picture to add cards"
                    } else {
                        "Drop a picture to import"
                    }
                }
                p { class: "is-size-7 picture-drop-overlay-hint", "It stays on your device." }
            }
        }
    }
}

const NO_CARDS: &str = "No cards found in this picture. Make sure card fronts are visible, \
     in focus, and free of glare.";
/// Without the hashes to recognize the cards in photos: nothing is imported from a photo,
const NO_RECOGNITION: &str = "Photos can't be recognized right now, because some card data \
     couldn't be loaded. Check your connection, then try again.";
/// and the cards of a screenshot that need them are not found.
const PARTIAL: &str = "Some cards may be missing or wrong, because some card data couldn't be \
     loaded. Check your connection, then try again.";

/// A card found in a picture.
#[derive(Debug, Clone, PartialEq)]
struct PictureCard {
    /// where the card and its copies are seen, in percent of the picture: left, top, width, height
    /// (before it is turned)
    area: [f32; 4],
    /// how much this is turned clockwise, in degrees
    angle: f32,
    card: CommonCard,
    /// its number of copies could not be read: it counts as 1
    unsure: bool,
    /// the card match itself was borderline and should be double-checked
    uncertain: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct PictureImport {
    deck: DeckOrPile,
    cards: Vec<PictureCard>,
}

/// How an imported picture is applied to the current deck or card list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum ImportMode {
    Replace,
    Add,
}

/// The cards found in the last picture, and what was done with them.
struct Shown {
    cards: Vec<PictureCard>,
    /// what makes the picture hard to read, if some cards can be missing
    problems: Vec<Problem>,
    summary: String,
    /// the hashes to recognize the cards in photos couldn't be loaded
    is_partial: bool,
    /// whether all that is counted is known, to darken the rest
    darkened: bool,
    /// whether this picture was added onto an existing deck rather than replacing it
    added: bool,
}

/// Progress while reading a picture.
#[derive(Clone, Copy, PartialEq)]
struct ReadProgress {
    done: f32,
    phase: Phase,
}

fn phase_label(phase: Phase) -> &'static str {
    match phase {
        Phase::Reading => "Reading the picture…",
        Phase::Sideways => "Few cards found. Trying sideways…",
        Phase::AdjustingAngle => "Adjusting photo angle…",
        Phase::Overlapping => "Looking for overlapping cards…",
        Phase::Tilted => "Looking for tilted cards…",
        Phase::Foils => "Checking shiny cards…",
        Phase::CountingCopies => "Counting stacked copies…",
    }
}

/// A flagged card to review from the imported picture.
#[derive(Debug, Clone, PartialEq)]
struct ReviewCard {
    card: CommonCard,
    card_type: CardType,
    uncertain: bool,
    unsure: bool,
}

/// What is told of a problem of a picture, with its icon.
fn problem_text(problem: Problem) -> (&'static str, &'static str) {
    match problem {
        Problem::Overlapping => ("fa-solid fa-layer-group", "Cards overlap"),
        Problem::Glare => ("fa-solid fa-sun", "Glare on some cards"),
        Problem::Blurry => ("fa-solid fa-droplet", "Part of the picture is blurry"),
        Problem::Small => ("fa-solid fa-magnifying-glass", "Cards are small"),
        Problem::Angled => ("fa-solid fa-vector-square", "Taken from an angle"),
        Problem::Scattered => ("fa-solid fa-shuffle", "Cards face different ways"),
    }
}

/// Places something over a part of the picture.
fn area_style([left, top, width, height]: [f32; 4], angle: f32) -> String {
    format!(
        "left: {left:.2}%; top: {top:.2}%; width: {width:.2}%; height: {height:.2}%; transform: rotate({angle:.1}deg);"
    )
}

/// Tells the picture shown how much the page is zoomed in, for the marks over it to stay as small.
fn follow_zoom() {
    let Some(window) = web_sys::window() else {
        return;
    };
    let zoom = window.visual_viewport().map_or(1.0, |v| v.scale().max(1.0));
    let picture = (window.document())
        .and_then(|d| d.query_selector(".picture-preview").ok().flatten())
        .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok());
    if let Some(picture) = picture {
        let _ = (picture.style()).set_property("--picture-zoom", &format!("{zoom:.2}"));
    }
}

/// The same rectangle, turned at most an eighth of a turn: what is written on it is the right way
/// up.
fn upright([x, y, w, h]: [f32; 4], angle: f32) -> ([f32; 4], f32) {
    let quarters = (angle / 90.0).round();
    let turned = angle - quarters * 90.0;
    if quarters % 2.0 == 0.0 {
        ([x, y, w, h], turned)
    } else {
        ([x + (w - h) / 2.0, y + (h - w) / 2.0, h, w], turned)
    }
}

/// Deduplicated flagged cards (`uncertain || unsure`) in photo order, merging flags across
/// duplicate copies of the same `(card_number, illustration_idx)`.
fn flagged_review_cards(cards: &[PictureCard], db: &CardsDatabase) -> Vec<ReviewCard> {
    let mut review: Vec<ReviewCard> = Vec::new();
    for c in cards {
        if !c.uncertain && !c.unsure {
            continue;
        }
        let Some(card_type) = c.card.card_type(db) else {
            continue;
        };
        if let Some(existing) = review.iter_mut().find(|r| {
            r.card.card_number == c.card.card_number
                && r.card.illustration_idx == c.card.illustration_idx
        }) {
            existing.uncertain |= c.uncertain;
            existing.unsure |= c.unsure;
        } else {
            review.push(ReviewCard {
                card: c.card.clone(),
                card_type,
                uncertain: c.uncertain,
                unsure: c.unsure,
            });
        }
    }
    review
}

fn card_display_name<'a>(card: &CommonCard, db: &'a CardsDatabase) -> Option<&'a str> {
    card.card_info(db).and_then(|info| {
        info.name
            .english
            .as_deref()
            .or(info.name.japanese.as_deref())
    })
}

fn review_chip_title(r: &ReviewCard, db: &CardsDatabase) -> String {
    let name = card_display_name(&r.card, db);
    let reason = match (r.uncertain, r.unsure) {
        (true, true) => "uncertain match, unreadable copy count",
        (true, false) => "uncertain match",
        (false, true) => "unreadable copy count",
        (false, false) => "",
    };
    match name {
        Some(name) => format!("{}: {} ({})", r.card.card_number, name, reason),
        None => format!("{} ({})", r.card.card_number, reason),
    }
}

/// Reflects live edits made in the deck (copy count adjustments or removals) onto the picture's
/// overlay cards without misattributing counts when the same card appears in multiple boxes or was
/// added onto a pre-existing deck.
fn sync_live_cards(
    cards: &[PictureCard],
    deck: &DeckOrPile,
    added: bool,
) -> Vec<(PictureCard, bool)> {
    cards
        .iter()
        .map(|c| {
            let live_amount = deck.card_amount(&c.card.card_number, c.card.illustration_idx);
            let removed = live_amount == 0;
            let unique_in_picture = cards
                .iter()
                .filter(|other| {
                    other.card.card_number == c.card.card_number
                        && other.card.illustration_idx == c.card.illustration_idx
                })
                .count()
                == 1;
            let mut updated = c.clone();
            if removed {
                updated.card.amount = 0;
                updated.unsure = false;
                updated.uncertain = false;
            } else if unique_in_picture && !added {
                if live_amount != c.card.amount {
                    updated.unsure = false;
                }
                updated.card.amount = live_amount;
            }
            (updated, removed)
        })
        .collect()
}

fn overlay_card_label(
    card_number: &str,
    amount: u32,
    uncertain: bool,
    unsure: bool,
    removed: bool,
) -> String {
    if removed {
        return format!("{card_number} (removed)");
    }
    let count = if unsure {
        "unreadable copy count".to_string()
    } else if amount == 1 {
        "1 copy".to_string()
    } else {
        format!("{amount} copies")
    };
    if uncertain {
        format!("{card_number} ({count}, uncertain match)")
    } else {
        format!("{card_number} ({count})")
    }
}

/// Deduplicated `(card, card_type)` list in photo order for navigating [`Popup::CardDetails`].
fn picture_nav_cards(cards: &[PictureCard], db: &CardsDatabase) -> Vec<(CommonCard, CardType)> {
    let mut nav: Vec<(CommonCard, CardType)> = Vec::new();
    for c in cards {
        let Some(card_type) = c.card.card_type(db) else {
            continue;
        };
        if !nav.iter().any(|(n, _)| {
            n.card_number == c.card.card_number && n.illustration_idx == c.card.illustration_idx
        }) {
            nav.push((c.card.clone(), card_type));
        }
    }
    nav
}

/// The cards found in a `w` x `h` picture. It is a deck if it has one oshi, otherwise a card
/// list.
fn to_import(found: &[FoundCard], (w, h): (u32, u32), db: &CardsDatabase) -> PictureImport {
    let cards: Vec<_> = found
        .iter()
        .map(|f| {
            CommonCard::from_card_number_and_illustration_idx(
                f.card_number.clone(),
                f.illustration_idx,
                f.amount.unwrap_or(1),
            )
        })
        .collect();
    let is_oshi = |c: &CommonCard| c.card_type(db) == Some(CardType::Oshi);
    let is_cheer = |c: &CommonCard| c.card_type(db) == Some(CardType::Cheer);
    // most cards have a label, or none does (each copy is shown, or the labels can't be read);
    // some deck builders show each main-deck copy individually while still putting a count badge
    // (e.g. "×20") on cheer cards, so check cheers separately when cards are upright
    let count_labelled = |pred: &dyn Fn(&CommonCard) -> bool| {
        found
            .iter()
            .zip(&cards)
            .filter(|(_, c)| pred(c))
            .fold((0, 0), |(l, n), (f, _)| {
                (l + f.amount.is_some() as usize, n + 1)
            })
    };
    let (main_labelled, main_total) = count_labelled(&|c| !is_oshi(c) && !is_cheer(c));
    let (cheer_labelled, cheer_total) = count_labelled(&is_cheer);
    let (labelled, others) = (main_labelled + cheer_labelled, main_total + cheer_total);
    let has_labels = others > 0 && labelled * 2 >= others;
    let all_upright = found.iter().all(|f| f.angle == 0.0);
    let cheer_has_labels =
        has_labels || (all_upright && cheer_total > 0 && cheer_labelled * 2 >= cheer_total);
    // the oshis of a card list have a label like its other cards (a deck can show its oshi twice)
    let mut oshis = cards.iter().filter(|c| is_oshi(c)).map(|c| &c.card_number);
    let first_oshi = oshis.next();
    let (oshi_labelled, oshi_total) = count_labelled(&is_oshi);
    let oshis_have_labels =
        has_labels && oshi_labelled * 2 >= oshi_total && oshis.any(|o| Some(o) != first_oshi);
    let (w, h) = (w as f32, h as f32);
    let in_percent =
        |[x, y, rw, rh]: [f32; 4]| [x / w * 100.0, y / h * 100.0, rw / w * 100.0, rh / h * 100.0];
    let cards: Vec<PictureCard> = found
        .iter()
        .zip(cards)
        .map(|(f, mut card)| {
            // a deck has one oshi (its label can be its life, or nothing), and without labels,
            // each copy is shown, or stacked under the card (what is read as a label is something
            // else, e.g. in an art)
            let is_alone = is_oshi(&card) && !oshis_have_labels;
            let section_labelled = if is_cheer(&card) {
                cheer_has_labels
            } else {
                has_labels
            };
            if is_alone {
                card.amount = 1;
            } else if !section_labelled {
                // (more copies than a deck can have are a miscount, but the photo can be older than
                // a restriction)
                let allowed = card.card_info(db).map_or(u32::MAX, |info| {
                    let max = &info.max_amount;
                    max.japanese.max(max.english).unwrap_or(u32::MAX)
                });
                card.amount = f.stacked.clamp(1, allowed.max(4));
            }
            let (area, angle) = upright(f.seen, f.angle);
            PictureCard {
                area: in_percent(area),
                angle,
                card,
                unsure: section_labelled && f.amount.is_none() && !is_alone,
                uncertain: f.uncertain,
            }
        })
        .collect();
    let deck = pack_cards(
        cards.iter().map(|c| c.card.clone()).collect(),
        None,
        false,
        db,
    );
    PictureImport { deck, cards }
}

/// Packs cards into a deck (when there is one oshi, or zero oshis while keeping an existing deck)
/// or a card list.
fn pack_cards(
    cards: Vec<CommonCard>,
    name: Option<String>,
    keep_deck_without_oshi: bool,
    db: &CardsDatabase,
) -> DeckOrPile {
    let has_unknown = cards.iter().any(|c| c.card_type(db).is_none());
    let of_type = |card_type| {
        cards
            .iter()
            .filter(|c| c.card_type(db) == Some(card_type))
            .cloned()
            .collect::<Vec<_>>()
    };
    let oshis = of_type(CardType::Oshi).merge();
    let oshi_count: u32 = oshis.iter().map(|c| c.amount).sum();
    if !has_unknown && (oshi_count == 1 || (oshi_count == 0 && keep_deck_without_oshi)) {
        DeckOrPile::Deck(CommonDeck {
            name,
            oshi: oshis.into_iter().next(),
            main_deck: of_type(CardType::Main).merge(),
            cheer_deck: of_type(CardType::Cheer).merge(),
        })
    } else {
        DeckOrPile::Pile(PileOfCards {
            name,
            cards: cards.merge(),
        })
    }
}

/// Applies the cards found in a picture to `current`, either replacing it or merging them in.
fn apply_import(
    current: &DeckOrPile,
    imported: &PictureImport,
    mode: ImportMode,
    db: &CardsDatabase,
) -> DeckOrPile {
    if mode == ImportMode::Replace || current.is_empty() {
        let mut deck = imported.deck.clone();
        if mode == ImportMode::Add {
            *deck.name_mut() = current.name().clone();
        }
        return deck;
    }

    let mut all: Vec<CommonCard> = current.all_cards().cloned().collect();
    all.extend(imported.cards.iter().map(|c| c.card.clone()));
    pack_cards(
        all,
        current.name().clone(),
        matches!(current, DeckOrPile::Deck(_)),
        db,
    )
}

/// Lets the page update without the 4 ms timer clamp browsers impose on nested `setTimeout(0)`.
async fn pause() {
    let (resume, paused) = futures::channel::oneshot::channel();
    if let Ok(channel) = web_sys::MessageChannel::new() {
        let port1 = channel.port1();
        let port2 = channel.port2();
        let mut resume = Some(resume);
        let onmessage = wasm_bindgen::closure::Closure::once(move |_: wasm_bindgen::JsValue| {
            if let Some(tx) = resume.take() {
                let _ = tx.send(());
            }
        });
        port1.set_onmessage(Some(onmessage.as_ref().unchecked_ref()));
        let _ = port2.post_message(&wasm_bindgen::JsValue::UNDEFINED);
        let _ = paused.await;
        port1.set_onmessage(None);
        port1.close();
        port2.close();
        drop(onmessage);
        return;
    }
    gloo::timers::callback::Timeout::new(0, move || {
        let _ = resume.send(());
    })
    .forget();
    let _ = paused.await;
}

/// How many rows of a picture are taken from the browser at a time: all of a photo is too much
/// memory for some phones.
const ROWS: u32 = 256;

/// A picture to read, and its details (see [`Reading::with_details`]).
type Picture = (RgbImage, Option<RgbImage>);

/// Decodes a picture with the browser, reduced to the size it is read at (not by the browser: they
/// don't all do it alike, and the cards read would depend on it).
async fn decode(blob: &web_sys::Blob) -> Result<Picture, String> {
    fn error<T>(_: T) -> String {
        "This file can't be read as a picture.".into()
    }
    let window = web_sys::window().ok_or("No window")?;
    // (without the colors of the screen, also not alike)
    let options = web_sys::ImageBitmapOptions::new();
    options.set_color_space_conversion(web_sys::ColorSpaceConversion::None);
    let promise = window
        .create_image_bitmap_with_blob_and_image_bitmap_options(blob, &options)
        .map_err(error)?;
    let bitmap: web_sys::ImageBitmap = JsFuture::from(promise)
        .await
        .map_err(error)?
        .dyn_into()
        .map_err(error)?;
    let shrunk = shrink(&bitmap).await;
    bitmap.close();
    shrunk
}

async fn shrink(bitmap: &web_sys::ImageBitmap) -> Result<Picture, String> {
    fn error<T>(_: T) -> String {
        "Couldn't read this picture (it may be too large or unsupported).".into()
    }
    let (w, h) = (bitmap.width(), bitmap.height());
    if w == 0 || h == 0 {
        return Err("This picture is empty.".into());
    }
    let canvas: web_sys::HtmlCanvasElement = (web_sys::window().and_then(|w| w.document()))
        .ok_or("No document")?
        .create_element("canvas")
        .map_err(error)?
        .dyn_into()
        .map_err(error)?;
    canvas.set_width(w);
    canvas.set_height(ROWS.min(h));
    let result = async {
        let options = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&options, &"willReadFrequently".into(), &true.into());
        // (black where the picture is transparent)
        let _ = js_sys::Reflect::set(&options, &"alpha".into(), &false.into());
        let context: web_sys::CanvasRenderingContext2d = (canvas
            .get_context_with_context_options("2d", &options))
        .map_err(error)?
        .ok_or("No canvas")?
        .dyn_into()
        .map_err(error)?;
        let mut shrink = Shrink::new(w, h, longest_to_read(w, h));
        let mut details = longest_of_details(w, h).map(|longest| Shrink::new(w, h, longest));
        for top in (0..h).step_by(ROWS as usize) {
            let rows = ROWS.min(h - top);
            context.clear_rect(0.0, 0.0, w as f64, rows as f64);
            context
                .draw_image_with_image_bitmap(bitmap, 0.0, -(top as f64))
                .map_err(error)?;
            let pixels = context.get_image_data(0.0, 0.0, w as f64, rows as f64);
            let pixels = pixels.map_err(error)?.data();
            shrink.add(&pixels);
            if let Some(details) = &mut details {
                details.add(&pixels);
            }
            pause().await;
        }
        let picture = shrink.finish().ok_or_else(|| error(()))?;
        Ok((picture, details.and_then(Shrink::finish)))
    }
    .await;
    // (gives its memory back now on iPhones, even if reading failed)
    canvas.set_width(0);
    result
}

#[component]
pub fn Import(mut common_deck: Signal<DeckOrPile>, db: Signal<CardsDatabase>) -> Element {
    #[derive(Serialize)]
    struct EventData {
        format: &'static str,
        import_mode: ImportMode,
        cards: usize,
        unsure: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    }
    impl TrackEvent for EventData {}

    let mut mode = use_persisted(Some("picture.import_mode".into()), || ImportMode::Replace);
    use_effect(move || {
        *PICTURE_IMPORT_MODE.write() = *mode.read();
    });
    let mut file_name = use_signal(String::new);
    let mut picture_url = use_signal(|| Option::<String>::None);
    // while a picture is read: its progress (0 to 1) and active fallback stage
    let mut progress = use_signal(|| Option::<ReadProgress>::None);
    let mut error = use_signal(String::new);
    let mut result = use_signal(|| Option::<Shown>::None);
    let mut camera = use_persisted(Some("picture.live_camera".into()), || false);

    let pictures = use_coroutine(
        move |mut pictures: UnboundedReceiver<(web_sys::Blob, ImportMode)>| async move {
            let mut next = None;
            'pictures: loop {
                let (mut blob, mut pic_mode) = match next.take() {
                    Some(item) => item,
                    None => match pictures.next().await {
                        Some(item) => item,
                        None => break,
                    },
                };
                // only the last picture, when more come at once
                while let Ok(newer) = pictures.try_recv() {
                    (blob, pic_mode) = newer;
                }
                *progress.write() = Some(ReadProgress {
                    done: 0.0,
                    phase: Phase::Reading,
                });
                *error.write() = String::new();
                *result.write() = None;
                if let Some(url) = picture_url.write().take() {
                    let _ = web_sys::Url::revoke_object_url(&url);
                }
                *picture_url.write() = web_sys::Url::create_object_url_with_blob(&blob).ok();

                let picture = if db.read().is_empty() {
                    Err("The card database is still loading. Try again in a moment.".to_string())
                } else {
                    let (picture, library) = futures::join!(decode(&blob), load_library(db));
                    picture.map(|picture| (picture, library))
                };
                let mut problems = vec![];
                let mut is_partial = false;
                let mut darkened = false;
                let imported = match picture {
                    Ok(((picture, details), library)) => {
                        let size = picture.dimensions();
                        let mut reading =
                            Reading::with_library(picture, library).with_details(details);
                        // a little at a time, so the page stays responsive
                        loop {
                            let start = js_sys::Date::now();
                            let mut done = false;
                            while !done && js_sys::Date::now() - start < 40.0 {
                                done = reading.step();
                            }
                            if done {
                                break;
                            }
                            *progress.write() = Some(ReadProgress {
                                done: reading.progress(),
                                phase: reading.phase(),
                            });
                            pause().await;
                            // a new picture replaces this one
                            if let Ok(newer) = pictures.try_recv() {
                                next = Some(newer);
                                continue 'pictures;
                            }
                        }
                        problems = reading.problems().to_vec();
                        darkened = reading.are_copies_seen();
                        is_partial = reading.lacks_recognition();
                        if reading.needs_recognition() {
                            Err(NO_RECOGNITION.to_string())
                        } else {
                            Ok(to_import(reading.cards(), size, &db.read()))
                        }
                    }
                    Err(e) => Err(e),
                };
                debug!("{:?}", imported);
                track_event(
                    EventType::Import("Picture".into()),
                    EventData {
                        format: "Picture",
                        import_mode: pic_mode,
                        cards: imported.as_ref().map_or(0, |i| i.cards.len()),
                        unsure: imported
                            .as_ref()
                            .map_or(0, |i| i.cards.iter().filter(|c| c.unsure).count()),
                        error: match &imported {
                            Ok(i) if i.cards.is_empty() => Some(NO_CARDS.into()),
                            Ok(_) => None,
                            Err(e) => Some(e.clone()),
                        },
                    },
                );
                match imported {
                    Ok(imported) if imported.cards.is_empty() => {
                        *error.write() = NO_CARDS.into();
                    }
                    Ok(imported) => {
                        let current = common_deck.read().clone();
                        let added = pic_mode == ImportMode::Add && !current.is_empty();
                        let deck = apply_import(&current, &imported, pic_mode, &db.read());
                        let cards: u32 = imported.cards.iter().map(|c| c.card.amount).sum();
                        let noun = if cards == 1 { "card" } else { "cards" };
                        let kind = match deck {
                            DeckOrPile::Deck(_) => "deck",
                            DeckOrPile::Pile(_) => "card list",
                        };
                        let summary = if added {
                            format!("Found {cards} {noun}, added to the {kind}.")
                        } else {
                            format!("Found {cards} {noun}, imported as a {kind}.")
                        };
                        *common_deck.write() = deck;
                        AUTO_SAVE_DECK.write().replace(common_deck.read().clone());
                        *result.write() = Some(Shown {
                            cards: imported.cards,
                            problems,
                            summary,
                            is_partial,
                            darkened,
                            added,
                        });
                    }
                    Err(e) => *error.write() = e,
                }
                *progress.write() = None;
            }
        },
    );

    // consume a picture dropped onto the app window (either right after switching to this importer
    // or while already on it, respecting the current Replace/Add mode)
    use_effect(move || {
        if PENDING_PICTURE.read().is_some()
            && let Some(dropped) = PENDING_PICTURE.write().take()
        {
            camera.set(false);
            *file_name.write() = dropped.name;
            pictures.send((dropped.blob, *mode.peek()));
        }
    });

    // a picture pasted on the import page (e.g. a screenshot in the clipboard)
    let mut paste_listener = use_signal(|| None::<EventListener>);
    use_hook(move || {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        let options = EventListenerOptions::enable_prevent_default();
        let listener = EventListener::new_with_options(&document, "paste", options, move |e| {
            // the import page stays in the page when another page is shown
            if *CURRENT_PAGE.peek() != Page::Import {
                return;
            }
            let Some(e) = e.dyn_ref::<web_sys::ClipboardEvent>() else {
                return;
            };
            let files = e.clipboard_data().and_then(|d| d.files());
            let picture = files
                .iter()
                .flat_map(|files| (0..files.length()).filter_map(|i| files.item(i)))
                .find(|f| f.type_().starts_with("image/"));
            if let Some(picture) = picture {
                e.prevent_default();
                camera.set(false);
                *file_name.write() = "Pasted picture".into();
                pictures.send((picture.into(), *mode.peek()));
            }
        });
        *paste_listener.write() = Some(listener);
    });
    // the picture is zoomed in to check the cards
    let mut zoom_listener = use_signal(|| None::<EventListener>);
    use_hook(move || {
        let viewport = web_sys::window().and_then(|w| w.visual_viewport());
        *zoom_listener.write() =
            viewport.map(|v| EventListener::new(&v, "resize", |_| follow_zoom()));
    });
    use_drop(move || {
        if let Some(url) = picture_url.write().take() {
            let _ = web_sys::Url::revoke_object_url(&url);
        }
    });

    let from_file = move |_: Event<FormData>| {
        let input = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id("picture_import_file"))
            .and_then(|el| el.dyn_into::<web_sys::HtmlInputElement>().ok());
        let Some(input) = input else {
            return;
        };
        let file = input.files().and_then(|files| files.item(0));
        // allow selecting the same file or camera capture again (e.g. when adding cards)
        input.set_value("");
        if let Some(file) = file {
            *file_name.write() = file.name();
            pictures.send((file.into(), *mode.peek()));
        }
    };

    let shown = result.read();
    let (cards, problems, summary, added) =
        shown.as_ref().map_or((&[][..], &[][..], "", false), |r| {
            (&r.cards[..], &r.problems[..], &r.summary, r.added)
        });
    let is_partial = shown.as_ref().is_some_and(|r| r.is_partial);
    let darkened = shown
        .as_ref()
        .is_some_and(|r| r.darkened && !r.cards.is_empty());
    let live_cards = sync_live_cards(cards, &common_deck.read(), added);
    let db_ref = db.read();
    let active_cards: Vec<PictureCard> = live_cards.iter().map(|(c, _)| c.clone()).collect();
    let review_cards = flagged_review_cards(&active_cards, &db_ref);
    let unsure = review_cards.iter().filter(|r| r.unsure).count();
    let uncertain = review_cards.iter().filter(|r| r.uncertain).count();
    let is_reading = progress.read().is_some();
    let has_picture = picture_url.read().is_some() || is_reading;

    let is_camera = *camera.read();

    rsx! {
        div { class: "picture-source-tabs",
            div { class: "buttons has-addons mb-0",
                button {
                    r#type: "button",
                    class: "button is-small",
                    class: if !is_camera { "is-link is-selected" },
                    "aria-pressed": if !is_camera { "true" } else { "false" },
                    title: "Import cards from a screenshot or photo",
                    onclick: move |_| camera.set(false),
                    span { class: "icon is-small",
                        i { class: "fa-solid fa-image" }
                    }
                    span { "From picture" }
                }
                button {
                    r#type: "button",
                    class: "button is-small",
                    class: if is_camera { "is-link is-selected" },
                    "aria-pressed": if is_camera { "true" } else { "false" },
                    title: "Recognize cards held in front of the camera, one at a time",
                    onclick: move |_| camera.set(true),
                    span { class: "icon is-small",
                        i { class: "fa-solid fa-camera" }
                    }
                    span { "Live camera" }
                }
            }
        }

        if is_camera {
            camera::Camera { common_deck, db }
        } else {
            div { class: "picture-header",
                span { class: "picture-header-label", "Import mode" }
                div { class: "buttons has-addons mb-0",
                    button {
                        r#type: "button",
                        class: "button is-small",
                        class: if *mode.read() == ImportMode::Replace { "is-link is-selected" },
                        "aria-pressed": if *mode.read() == ImportMode::Replace { "true" } else { "false" },
                        title: "Replace the current cards",
                        onclick: move |_| *mode.write() = ImportMode::Replace,
                        span { class: "icon is-small",
                            i { class: "fa-solid fa-arrows-rotate" }
                        }
                        span { "Replace" }
                    }
                    button {
                        r#type: "button",
                        class: "button is-small",
                        class: if *mode.read() == ImportMode::Add { "is-link is-selected" },
                        "aria-pressed": if *mode.read() == ImportMode::Add { "true" } else { "false" },
                        title: "Add to the current cards",
                        onclick: move |_| *mode.write() = ImportMode::Add,
                        span { class: "icon is-small",
                            i { class: "fa-solid fa-plus" }
                        }
                        span { "Add" }
                    }
                }
            }

            div { class: "field",
                if !has_picture {
                    label { "for": "picture_import_file", class: "picture-dropzone",
                        input {
                            id: "picture_import_file",
                            r#type: "file",
                            class: "picture-file-input",
                            accept: "image/*",
                            onchange: from_file,
                        }
                        span { class: "icon is-medium picture-dropzone-icon",
                            i { class: "fa-solid fa-image fa-lg" }
                        }
                        span { class: "picture-dropzone-title",
                            "Choose a picture, drop it here, or paste"
                        }
                        span { class: "picture-dropzone-hint",
                            "Deck builder screenshot or photo of cards laid flat · stays on your device"
                        }
                    }
                } else {
                    div { class: "picture-toolbar",
                        label {
                            "for": "picture_import_file",
                            class: "button is-small picture-toolbar-load",
                            input {
                                id: "picture_import_file",
                                r#type: "file",
                                class: "picture-file-input",
                                accept: "image/*",
                                onchange: from_file,
                            }
                            span { class: "icon is-small",
                                i { class: "fa-solid fa-image" }
                            }
                            span { "Load another…" }
                        }
                        if !file_name.read().is_empty() {
                            span {
                                class: "picture-toolbar-name",
                                title: "{file_name}",
                                "{file_name}"
                            }
                        }
                        button {
                            r#type: "button",
                            class: "button is-small picture-toolbar-clear",
                            title: "Hide picture preview (keeps imported cards)",
                            "aria-label": "Hide picture preview",
                            disabled: is_reading,
                            onclick: move |_| {
                                *file_name.write() = String::new();
                                *error.write() = String::new();
                                *result.write() = None;
                                if let Some(url) = picture_url.write().take() {
                                    let _ = web_sys::Url::revoke_object_url(&url);
                                }
                            },
                            span { class: "icon is-small",
                                i { class: "fa-solid fa-xmark" }
                            }
                            span { "Close" }
                        }
                    }
                }
            }

            if let Some(p) = *progress.read() {
                div { class: "field picture-progress",
                    p { class: "help mt-0 mb-1", "{phase_label(p.phase)}" }
                    if p.done > 0.0 {
                        progress {
                            class: "progress is-small is-link",
                            max: "100",
                            value: "{p.done * 100.0:.1}",
                        }
                    } else {
                        progress { class: "progress is-small is-link", max: "100" }
                    }
                }
            }

            if !error.read().is_empty() {
                p { class: "help is-danger mb-2", "{error}" }
            }
            if !summary.is_empty() {
                p { class: "help is-success mb-2", "{summary}" }
            }
            if is_partial {
                article { class: "message is-small is-warning picture-review",
                    div { class: "message-body", "{PARTIAL}" }
                }
            }

            if !problems.is_empty() || !review_cards.is_empty() {
                article {
                    class: "message is-small picture-review",
                    class: if !review_cards.is_empty() { "is-warning" } else { "is-info" },
                    div { class: "message-body",
                        if !problems.is_empty() {
                            div { class: "picture-problems",
                                p { class: "picture-problems-title",
                                    "Some cards may be missing. This picture is hard to read:"
                                }
                                ul { class: "picture-review-lines",
                                    for (icon, text) in problems.iter().map(|problem| problem_text(*problem)) {
                                        li { key: "{text}", class: "picture-problem",
                                            span { class: "icon is-small",
                                                i { class: icon }
                                            }
                                            span { "{text}" }
                                        }
                                    }
                                }
                            }
                        }
                        if !problems.is_empty() && !review_cards.is_empty() {
                            hr { class: "picture-review-divider" }
                        }
                        if !review_cards.is_empty() {
                            div { class: "picture-review-lines",
                                if uncertain > 0 {
                                    div { class: "picture-review-line",
                                        if uncertain == 1 {
                                            "1 uncertain match"
                                        } else {
                                            "{uncertain} uncertain matches"
                                        }
                                    }
                                }
                                if unsure > 0 {
                                    div { class: "picture-review-line",
                                        span {
                                            if unsure == 1 {
                                                "1 copy count unreadable ("
                                            } else {
                                                "{unsure} copy counts unreadable ("
                                            }
                                            span { class: "tag is-warning is-rounded picture-review-q",
                                                "?"
                                            }
                                            ", set to ×1)"
                                        }
                                    }
                                }
                            }
                            div { class: "picture-review-cards",
                                for (i, r) in review_cards.iter().enumerate() {
                                    {
                                        let card = r.card.clone();
                                        let card_type = r.card_type;
                                        let chip_title = review_chip_title(r, &db_ref);
                                        let short_name = card_display_name(&r.card, &db_ref);
                                        let nav_review: Vec<(CommonCard, CardType)> = review_cards
                                            .iter()
                                            .map(|rc| (rc.card.clone(), rc.card_type))
                                            .collect();
                                        rsx! {
                                            button {
                                                key: "{i}",
                                                r#type: "button",
                                                class: "button is-small picture-review-chip",
                                                class: if r.uncertain { "is-uncertain" },
                                                class: if r.unsure { "is-unsure" },
                                                title: "{chip_title}",
                                                onclick: move |_| {
                                                    show_popup(Popup::CardDetails {
                                                        card: card.clone(),
                                                        card_type,
                                                        is_edit: true,
                                                        show_price: *SHOW_PRICE.read(),
                                                        nav_cards: nav_review.clone(),
                                                    });
                                                },
                                                span { "{r.card.card_number}" }
                                                if let Some(name) = short_name {
                                                    span { class: "picture-review-chip-name", "{name}" }
                                                }
                                                if r.unsure {
                                                    span { class: "tag is-warning is-rounded picture-review-q", "?" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if let Some(url) = picture_url.read().as_ref() {
                div { class: "field",
                    div {
                        class: "picture-preview",
                        onmounted: |_| follow_zoom(),
                        img { src: "{url}", alt: "Imported picture" }
                        // what is not counted is darker
                        if darkened {
                            div { class: "picture-shade",
                                for (i, (c, _)) in live_cards.iter().enumerate().filter(|(_, (_, removed))| !removed) {
                                    span { key: "{i}", style: area_style(c.area, c.angle) }
                                }
                            }
                        }
                        for (i, (c, removed)) in live_cards.iter().enumerate() {
                            {
                                let card = c.card.clone();
                                let removed = *removed;
                                let label = overlay_card_label(
                                    &c.card.card_number,
                                    c.card.amount,
                                    c.uncertain,
                                    c.unsure,
                                    removed,
                                );
                                rsx! {
                                    button {
                                        key: "{i}",
                                        r#type: "button",
                                        class: "picture-card",
                                        class: if removed { "is-removed" },
                                        class: if c.unsure { "is-unsure" },
                                        class: if c.uncertain { "is-uncertain" },
                                        title: "{label}",
                                        "aria-label": "Inspect {label}",
                                        style: area_style(c.area, c.angle),
                                        onclick: move |_| {
                                            let db = db.read();
                                            let Some(card_type) = card.card_type(&db) else {
                                                return;
                                            };
                                            let nav_cards = result
                                                .read()
                                                .as_ref()
                                                .map(|shown| picture_nav_cards(&shown.cards, &db))
                                                .unwrap_or_default();
                                            show_popup(Popup::CardDetails {
                                                card: card.clone(),
                                                card_type,
                                                is_edit: true,
                                                show_price: *SHOW_PRICE.read(),
                                                nav_cards,
                                            });
                                        },
                                        if !removed {
                                            span {
                                                class: "tag",
                                                class: if c.unsure {
                                                    "is-warning"
                                                } else if c.uncertain {
                                                    "is-uncertain"
                                                } else {
                                                    "is-success"
                                                },
                                                if c.unsure {
                                                    "?"
                                                } else {
                                                    span { class: "picture-card-times", "×" }
                                                    "{c.card.amount}"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if !cards.is_empty() {
                        p { class: "help mt-1",
                            "Tap any highlighted card to inspect or adjust copies."
                            if darkened {
                                " Darkened cards are not counted."
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CardLanguage;
    use crate::sources::DeckLike;
    use image::ImageDecoder;

    fn fixture_db() -> CardsDatabase {
        serde_json::from_str(include_str!("../testdata/csv_cards.json")).unwrap()
    }

    fn found(card_number: &str, illustration_idx: usize, amount: Option<u32>) -> FoundCard {
        FoundCard {
            card_number: card_number.into(),
            illustration_idx,
            rect: [0.0, 0.0, 10.0, 14.0],
            seen: [0.0, 0.0, 10.0, 14.0],
            angle: 0.0,
            amount,
            stacked: 1,
            uncertain: false,
        }
    }

    #[test]
    fn image_file_name_detection() {
        for name in [
            "deck.png",
            "PHOTO.JPG",
            "cards.jpeg",
            "screenshot.webp",
            "photo.heic",
        ] {
            assert!(is_image_file_name(name), "{name}");
        }
        for name in ["deck.csv", "deck.json", "notes.txt", "README", ""] {
            assert!(!is_image_file_name(name), "{name}");
        }
    }

    #[test]
    fn replace_mode_replaces_existing_deck() {
        let db = fixture_db();
        let existing = DeckOrPile::Deck(CommonDeck {
            name: Some("Existing".into()),
            oshi: Some(CommonCard::from_card_number("hBP01-007".into(), 1, &db)),
            main_deck: vec![CommonCard::from_card_number("hBP01-021".into(), 3, &db)],
            cheer_deck: vec![],
        });
        let imported = to_import(&[found("hBP01-032", 0, None)], (100, 100), &db);

        let result = apply_import(&existing, &imported, ImportMode::Replace, &db);
        assert_eq!(result, imported.deck);
    }

    #[test]
    fn add_mode_merges_into_existing_deck_and_keeps_name() {
        let db = fixture_db();
        let existing = DeckOrPile::Deck(CommonDeck {
            name: Some("My Suisei".into()),
            oshi: Some(CommonCard::from_card_number("hBP01-007".into(), 1, &db)),
            main_deck: vec![CommonCard::from_card_number("hBP01-021".into(), 2, &db)],
            cheer_deck: vec![CommonCard::from_card_number("hY01-001".into(), 4, &db)],
        });
        let imported = to_import(
            &[
                found("hBP01-021", 0, None),
                found("hBP01-032", 0, None),
                found("hY01-001", 0, None),
            ],
            (100, 100),
            &db,
        );

        let result = apply_import(&existing, &imported, ImportMode::Add, &db);
        let DeckOrPile::Deck(deck) = result else {
            panic!("expected deck, got {result:?}");
        };
        assert_eq!(deck.name.as_deref(), Some("My Suisei"));
        assert_eq!(
            deck.oshi,
            Some(CommonCard::from_card_number("hBP01-007".into(), 1, &db))
        );
        assert_eq!(
            deck.main_deck,
            vec![
                CommonCard::from_card_number("hBP01-021".into(), 3, &db),
                CommonCard::from_card_number("hBP01-032".into(), 1, &db),
            ]
        );
        assert_eq!(
            deck.cheer_deck,
            vec![CommonCard::from_card_number("hY01-001".into(), 5, &db)]
        );
    }

    #[test]
    fn add_mode_with_second_oshi_keeps_both_as_pile() {
        let db = fixture_db();
        let existing = DeckOrPile::Deck(CommonDeck {
            name: Some("Binder".into()),
            oshi: Some(CommonCard::from_card_number("hBP01-007".into(), 1, &db)),
            main_deck: vec![CommonCard::from_card_number("hBP01-021".into(), 1, &db)],
            cheer_deck: vec![],
        });
        let imported = to_import(
            &[found("hYS01-001", 0, None), found("hBP01-021", 0, None)],
            (100, 100),
            &db,
        );

        let result = apply_import(&existing, &imported, ImportMode::Add, &db);
        let DeckOrPile::Pile(pile) = result else {
            panic!("expected pile, got {result:?}");
        };
        assert_eq!(pile.name.as_deref(), Some("Binder"));
        assert_eq!(pile.card_amount("hBP01-007", Some(0)), 1);
        assert_eq!(pile.card_amount("hYS01-001", Some(0)), 1);
        assert_eq!(pile.card_amount("hBP01-021", Some(0)), 2);
    }

    #[test]
    fn add_mode_onto_pile_promotes_to_deck_when_one_oshi() {
        let db = fixture_db();
        let first = to_import(&[found("hBP01-021", 0, None)], (100, 100), &db);
        assert!(matches!(first.deck, DeckOrPile::Pile(_)));

        let second = to_import(
            &[found("hBP01-007", 0, None), found("hY01-001", 0, None)],
            (100, 100),
            &db,
        );
        let result = apply_import(&first.deck, &second, ImportMode::Add, &db);
        let DeckOrPile::Deck(deck) = result else {
            panic!("expected deck, got {result:?}");
        };
        assert_eq!(
            deck.oshi,
            Some(CommonCard::from_card_number("hBP01-007".into(), 1, &db))
        );
        assert_eq!(deck.main_deck.len(), 1);
        assert_eq!(deck.cheer_deck.len(), 1);
    }

    #[test]
    fn add_mode_onto_empty_preserves_name() {
        let db = fixture_db();
        let existing = DeckOrPile::Deck(CommonDeck {
            name: Some("Draft".into()),
            ..Default::default()
        });
        let imported = to_import(&[found("hBP01-021", 0, None)], (100, 100), &db);

        let result = apply_import(&existing, &imported, ImportMode::Add, &db);
        assert!(matches!(result, DeckOrPile::Pile(_)));
        assert_eq!(result.name().as_deref(), Some("Draft"));
    }

    #[test]
    fn cheer_labels_kept_when_main_deck_shows_each_copy() {
        let db = fixture_db();
        let imported = to_import(
            &[
                found("hBP01-007", 0, None),
                found("hBP01-021", 0, None),
                found("hBP01-021", 0, None),
                found("hBP01-032", 0, None),
                found("hY01-001", 0, Some(20)),
            ],
            (100, 100),
            &db,
        );
        let DeckOrPile::Deck(deck) = imported.deck else {
            panic!("expected deck");
        };
        assert_eq!(deck.cheer_deck.len(), 1);
        assert_eq!(deck.cheer_deck[0].amount, 20);
        assert!(imported.cards.iter().all(|c| !c.unsure));

        // Tilted photo with a spurious number on a cheer card should still ignore it.
        let mut tilted_cheer = found("hY01-001", 0, Some(15));
        tilted_cheer.angle = 2.5;
        let photo = to_import(
            &[
                found("hBP01-007", 0, None),
                found("hBP01-021", 0, None),
                found("hBP01-032", 0, None),
                tilted_cheer,
            ],
            (100, 100),
            &db,
        );
        let DeckOrPile::Deck(photo_deck) = photo.deck else {
            panic!("expected deck");
        };
        assert_eq!(photo_deck.cheer_deck[0].amount, 1);
    }

    #[test]
    fn labels_of_the_oshis_of_a_card_list_are_kept() {
        let db = fixture_db();
        let amounts = |cards: &[FoundCard]| -> Vec<(u32, bool)> {
            let cards = to_import(cards, (100, 100), &db).cards;
            cards.iter().map(|c| (c.card.amount, c.unsure)).collect()
        };
        // a card list: one of its oshis has a label that can't be read
        let list = [
            found("hYS01-001", 0, Some(3)),
            found("hBP01-007", 0, None),
            found("hBP01-021", 0, Some(4)),
        ];
        assert_eq!(amounts(&list), [(3, false), (1, true), (4, false)]);
        // a deck has one oshi, whatever is next to it
        let deck = [
            found("hYS01-001", 0, Some(5)),
            found("hBP01-021", 0, Some(4)),
        ];
        assert_eq!(amounts(&deck), [(1, false), (4, false)]);
        // (it can be shown twice)
        let twice = [
            found("hYS01-001", 0, None),
            found("hYS01-001", 0, Some(1)),
            found("hBP01-021", 0, Some(4)),
        ];
        assert_eq!(amounts(&twice), [(1, false), (1, false), (4, false)]);
        // two decks, with labels on the other cards only
        let decks = [
            found("hYS01-001", 0, None),
            found("hBP01-007", 0, None),
            found("hBP01-021", 0, Some(4)),
        ];
        assert_eq!(amounts(&decks), [(1, false), (1, false), (4, false)]);
        // the oshis of cards without labels
        let cards = [
            found("hYS01-001", 0, Some(5)),
            found("hBP01-007", 0, None),
            found("hBP01-021", 0, None),
        ];
        assert_eq!(amounts(&cards), [(1, false), (1, false), (1, false)]);
    }

    #[test]
    fn stacked_copies_count_without_labels() {
        let db = fixture_db();
        let stacked = |card_number, amount, stacked| FoundCard {
            stacked,
            ..found(card_number, 0, amount)
        };
        let amounts = |cards: &[FoundCard]| -> Vec<u32> {
            let imported = to_import(cards, (100, 100), &db);
            imported.cards.iter().map(|c| c.card.amount).collect()
        };
        // a photo (the oshi is alone, and a miscount is at most what a deck can have)
        let limited = CommonCard::from_card_number("hBP01-032".into(), 1, &db);
        let allowed = limited.max_amount(CardLanguage::Japanese, &db);
        assert_eq!(
            amounts(&[
                stacked("hBP01-007", None, 2),
                stacked("hBP01-021", None, 3),
                stacked("hBP01-032", None, 99),
            ]),
            [1, 3, allowed]
        );
        // a deck builder
        assert_eq!(
            amounts(&[
                stacked("hBP01-021", Some(2), 3),
                stacked("hBP01-032", Some(4), 1),
            ]),
            [2, 4]
        );
    }

    #[test]
    fn what_is_seen_of_a_card_is_shown_the_right_way_up() {
        let db = fixture_db();
        let area = |seen, angle| {
            let card = FoundCard {
                seen,
                angle,
                ..found("hBP01-021", 0, None)
            };
            let card = to_import(&[card], (100, 200), &db).cards.remove(0);
            (card.area.map(f32::round), card.angle.round())
        };
        let seen = [10.0, 20.0, 20.0, 40.0];
        assert_eq!(area(seen, -3.0), ([10.0, 10.0, 20.0, 20.0], -3.0));
        // upside down, and sideways
        assert_eq!(area(seen, 178.0), ([10.0, 10.0, 20.0, 20.0], -2.0));
        assert_eq!(area(seen, -88.0), ([0.0, 15.0, 40.0, 10.0], 2.0));
    }

    #[test]
    fn nav_cards_deduplicates_in_photo_order() {
        let db = fixture_db();
        let imported = to_import(
            &[
                found("hBP01-021", 0, None),
                found("hBP01-007", 0, None),
                found("hBP01-021", 0, None),
                found("hY01-001", 0, None),
            ],
            (100, 100),
            &db,
        );
        let nav = picture_nav_cards(&imported.cards, &db);
        let summary: Vec<(&str, CardType)> = nav
            .iter()
            .map(|(c, t)| (c.card_number.as_str(), *t))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("hBP01-021", CardType::Main),
                ("hBP01-007", CardType::Oshi),
                ("hY01-001", CardType::Cheer),
            ]
        );
    }

    #[test]
    fn flagged_review_cards_deduplicates_and_merges_flags() {
        let db = fixture_db();
        let mut c1 = found("hBP01-021", 0, None);
        c1.uncertain = true;
        let c2 = found("hBP01-007", 0, Some(1));
        let mut c3 = found("hBP01-021", 0, None);
        c3.uncertain = false;
        let c4 = found("hY01-001", 0, Some(4));
        let mut imported = to_import(&[c1, c2, c3, c4], (100, 100), &db);
        // Simulate mixed unsure/uncertain flags across duplicate copies.
        imported.cards[0].uncertain = true;
        imported.cards[0].unsure = false;
        imported.cards[2].uncertain = false;
        imported.cards[2].unsure = true;
        imported.cards[3].uncertain = false;
        imported.cards[3].unsure = true;

        let review = flagged_review_cards(&imported.cards, &db);
        let summary: Vec<(&str, bool, bool)> = review
            .iter()
            .map(|r| (r.card.card_number.as_str(), r.uncertain, r.unsure))
            .collect();
        assert_eq!(
            summary,
            vec![("hBP01-021", true, true), ("hY01-001", false, true)]
        );
    }

    #[test]
    fn db_fingerprint_changes_when_card_changes() {
        let db = fixture_db();
        let fp1 = db_fingerprint(&db);
        assert_eq!(fp1, db_fingerprint(&db));
        let mut modified = db.clone();
        modified.remove("hBP01-021");
        assert_ne!(fp1, db_fingerprint(&modified));
    }

    #[test]
    fn sync_live_cards_reflects_edits_and_removals() {
        let db = fixture_db();
        let mut imported = to_import(
            &[
                found("hBP01-021", 0, None),
                found("hBP01-007", 0, Some(1)),
                found("hY01-001", 0, Some(4)),
            ],
            (100, 100),
            &db,
        );
        imported.cards[0].unsure = true;
        imported.cards[2].uncertain = true;

        // Replace mode: adjust unsure card to 3 copies and remove uncertain card.
        let mut edited = imported.deck.clone();
        if let DeckOrPile::Deck(deck) = &mut edited {
            deck.main_deck[0].amount = 3;
            deck.cheer_deck.clear();
        }
        let synced = sync_live_cards(&imported.cards, &edited, false);
        assert_eq!(synced[0].0.card.amount, 3);
        assert!(!synced[0].0.unsure);
        assert!(!synced[0].1);
        assert_eq!(synced[2].0.card.amount, 0);
        assert!(!synced[2].0.uncertain);
        assert!(synced[2].1);

        // Add mode: keeps picture counts while still reflecting full removal.
        let synced_add = sync_live_cards(&imported.cards, &edited, true);
        assert_eq!(synced_add[0].0.card.amount, 1);
        assert!(synced_add[0].0.unsure);
        assert!(synced_add[2].1);
    }

    /// A picture like the app gets it: turned as its file says, black where it is transparent, and
    /// reduced.
    fn open(path: &std::path::Path) -> Option<Picture> {
        let reader = image::ImageReader::open(path).ok()?;
        let mut decoder = reader.with_guessed_format().ok()?.into_decoder().ok()?;
        let orientation = decoder.orientation().ok()?;
        let mut picture = image::DynamicImage::from_decoder(decoder).ok()?;
        picture.apply_orientation(orientation);
        let mut picture = picture.into_rgba8();
        for image::Rgba([r, g, b, a]) in picture.pixels_mut() {
            for v in [r, g, b] {
                *v = ((u16::from(*v) * u16::from(*a) + 127) / 255) as u8;
            }
        }
        let (w, h) = picture.dimensions();
        let shrink = |longest| {
            let mut shrink = Shrink::new(w, h, longest);
            shrink.add(&picture);
            shrink.finish()
        };
        let details = longest_of_details(w, h).and_then(shrink);
        Some((shrink(longest_to_read(w, h))?, details))
    }

    #[test]
    fn the_service_worker_knows_the_published_files() {
        let worker = include_str!("../../../public/sw.js");
        for name in [recognition::FILE_NAME, card_codes::FILE_NAME] {
            let url = format!("'https://qrimpuff.github.io/hocg-fan-sim-assets/{name}'");
            assert!(worker.contains(&url), "{name}");
        }
        // (and doesn't download them with the app)
        let (_, app) = worker.split_once("const ASSETS = [").unwrap();
        assert!(!app.split_once("];").unwrap().0.contains(".bin"));
    }

    /// Reads the pictures of a folder, and prints what is found in each:
    /// `PICTURES_DIR=<folder> HOCG_CARDS_JSON=<hocg_cards.json> HOCG_RECOGNITION=<hocg_recognition_v1.bin> cargo test read_pictures -- --ignored --nocapture`
    ///
    /// (with an empty file for `HOCG_RECOGNITION`, they are read like when it can't be loaded)
    ///
    /// The folder can have an `expected.txt`, with the number of cards a picture shows (e.g. the
    /// counters of a deck builder: 50 + 20 + the oshi), a picture per line: `<file name> <cards>`.
    /// The test fails when other numbers of cards are found.
    #[test]
    #[ignore = "needs pictures and the card database"]
    fn read_pictures() {
        let db: CardsDatabase = serde_json::from_reader(
            std::fs::File::open(std::env::var("HOCG_CARDS_JSON").unwrap()).unwrap(),
        )
        .unwrap();
        let recognition = std::fs::read(std::env::var("HOCG_RECOGNITION").unwrap()).unwrap();
        let recognition = RecognitionTable::parse(&recognition).unwrap();
        let mut library = Library::with_recognition(&db, &recognition);
        let dir = std::path::PathBuf::from(std::env::var("PICTURES_DIR").unwrap());
        // (the networks for photos)
        let read = |name: &str| Some(std::fs::read(std::env::var(name).ok()?).unwrap());
        if let (Some(networks), Some(codes)) = (read("NETWORKS"), read("CODES")) {
            library = library.with_networks(&networks, &CardCodes::parse(&codes).unwrap());
        }
        let expected: std::collections::HashMap<String, u32> =
            std::fs::read_to_string(dir.join("expected.txt"))
                .unwrap_or_default()
                .lines()
                .filter_map(|line| {
                    let (name, cards) = line.trim().rsplit_once(' ')?;
                    Some((name.trim().to_string(), cards.parse().ok()?))
                })
                .collect();
        let mut paths: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        paths.sort();
        let mut wrong = vec![];
        for path in paths {
            let Some((picture, details)) = open(&path) else {
                continue;
            };
            let start = std::time::Instant::now();
            let size = picture.dimensions();
            let mut reading = Reading::with_library(picture, library.clone()).with_details(details);
            while !reading.step() {}
            let imported = to_import(reading.cards(), size, &db);
            let elapsed = start.elapsed();
            let kind = match imported.deck {
                DeckOrPile::Deck(_) => "deck",
                DeckOrPile::Pile(_) => "pile",
            };
            let total: u32 = imported.deck.all_cards().map(|c| c.amount).sum();
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            let check = match expected.get(&name) {
                Some(&cards) if cards == total => " ok".to_string(),
                Some(&cards) => {
                    wrong.push(format!("{name}: {total} cards instead of {cards}"));
                    format!(" WRONG, expected {cards}")
                }
                None => String::new(),
            };
            println!(
                "== {name} {} cards ({kind}, {total} copies{check}) in {elapsed:?}",
                imported.cards.len(),
            );
            if reading.needs_recognition() {
                println!("  ! {NO_RECOGNITION}");
            } else if reading.lacks_recognition() {
                println!("  ! {PARTIAL}");
            }
            for problem in reading.problems() {
                println!("  ! {}", problem_text(*problem).1);
            }
            for (c, card) in imported.cards.iter().zip(reading.cards()) {
                let amount = if c.unsure {
                    "?".into()
                } else {
                    c.card.amount.to_string()
                };
                let flag = if c.uncertain { " ~" } else { "" };
                println!(
                    "  {:>5.1},{:>5.1} x{amount:<2} {} #{}{flag}",
                    card.rect[0] / size.0 as f32 * 100.0,
                    card.rect[1] / size.1 as f32 * 100.0,
                    c.card.card_number,
                    c.card.illustration_idx.unwrap_or_default()
                );
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
