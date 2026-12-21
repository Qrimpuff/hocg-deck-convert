//! Import of the cards in a picture: a screenshot of a deck builder, or a photo of cards.
//!
//! The cards and their number of copies are found by the `hocg-deck-convert-picture` crate.
//! Everything runs in the browser: the picture is decoded by the browser (no image codecs in
//! the app), and never uploaded.

use dioxus::logger::tracing::debug;
use dioxus::prelude::*;
use futures::StreamExt;
use gloo::events::{EventListener, EventListenerOptions};
use hocg_deck_convert_picture::{
    FoundCard, Library, MissedCard, Reading, Reason, RgbImage, Shrink,
};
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
    AUTO_SAVE_DECK, CURRENT_PAGE, CardLanguage, CardType, EDIT_DECK, EventType, IMPORT_FORMAT,
    PREVIEW_CARD_LANG, PREVIEW_IMAGE_OPTIONS, Page, SHOW_PRICE, track_event,
};

/// A picture dropped onto the app window, waiting to be picked up by [`Import`].
#[derive(Clone)]
struct DroppedPicture {
    name: String,
    blob: web_sys::Blob,
}

static PENDING_PICTURE: GlobalSignal<Option<DroppedPicture>> = Signal::global(|| None);
static CACHED_LIBRARY: GlobalSignal<Option<(u64, Library)>> = Signal::global(|| None);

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
            mix(illust.art_hash.as_bytes());
            acc = acc.wrapping_add(h);
            count += 1;
        }
    }
    acc ^ count.wrapping_mul(0x9e3779b97f4a7c15)
}

fn cached_library(db: &CardsDatabase) -> Library {
    let fp = db_fingerprint(db);
    if let Some((cached_fp, lib)) = CACHED_LIBRARY.peek().as_ref()
        && *cached_fp == fp
    {
        return lib.clone();
    }
    let lib = Library::new(db);
    *CACHED_LIBRARY.write() = Some((fp, lib.clone()));
    lib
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

    rsx! {
        div { class: "picture-drop-overlay",
            div { class: "picture-drop-overlay-card",
                span { class: "icon is-large",
                    i { class: "fa-solid fa-image fa-2x" }
                }
                p { class: "title is-5 mt-3 mb-1", "Drop a picture to import" }
                p { class: "is-size-7 has-text-grey", "It stays on your device." }
            }
        }
    }
}

/// Pictures are reduced to this size (the largest side): the cards are still big enough to be
/// recognized, and reading them stays fast.
const MAX_SIZE: u32 = 1600;

const NO_CARDS: &str = "No cards found in this picture. The front of the cards must be visible, \
     sharp, and without light reflecting on them.";

/// A card found in a picture.
#[derive(Debug, Clone, PartialEq)]
struct PictureCard {
    /// where the card is, in percent of the picture: left, top, width, height (before it is
    /// turned)
    area: [f32; 4],
    /// how much the card is turned clockwise, in degrees
    angle: f32,
    card: CommonCard,
    /// its number of copies could not be read: it counts as 1
    unsure: bool,
    /// the card match itself was borderline and should be double-checked
    uncertain: bool,
    /// what is wrong with the picture there, when it is
    reason: Option<Reason>,
}

/// A place of a picture where a card seems to be, but could not be read.
#[derive(Debug, Clone, PartialEq)]
struct MissedPlace {
    area: [f32; 4],
    angle: f32,
    reason: Reason,
}

#[derive(Debug, Clone, PartialEq)]
struct PictureImport {
    deck: DeckOrPile,
    cards: Vec<PictureCard>,
    missed: Vec<MissedPlace>,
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
    missed: Vec<MissedPlace>,
    summary: String,
}

/// Progress while reading a picture.
#[derive(Clone, Copy, PartialEq)]
struct ReadProgress {
    done: f32,
    sideways: bool,
    adjusting_angle: bool,
    counting_copies: bool,
}

/// A flagged card to review from the imported picture.
#[derive(Debug, Clone, PartialEq)]
struct ReviewCard {
    card: CommonCard,
    card_type: CardType,
    uncertain: bool,
    unsure: bool,
}

/// What to do about what makes some cards of a picture hard to read.
#[derive(Debug, PartialEq)]
struct PictureTip {
    icon: &'static str,
    problem: String,
    advice: &'static str,
}

fn reason_icon(reason: Reason) -> &'static str {
    match reason {
        Reason::Glare => "fa-solid fa-sun",
        Reason::Blurry => "fa-solid fa-droplet",
        Reason::Covered => "fa-solid fa-layer-group",
        Reason::Small => "fa-solid fa-magnifying-glass-plus",
    }
}

fn missed_title(reason: Reason) -> &'static str {
    match reason {
        Reason::Glare => "Card not read: light reflects on it",
        Reason::Blurry => "Card not read: it is blurry",
        Reason::Covered => "Card not read: other cards are over it",
        Reason::Small => "Card not read: it is too small",
    }
}

/// Places something over a part of the picture.
fn area_style([left, top, width, height]: [f32; 4], angle: f32) -> String {
    format!(
        "left: {left:.2}%; top: {top:.2}%; width: {width:.2}%; height: {height:.2}%; transform: rotate({angle:.1}deg);"
    )
}

/// The tips for a picture, for the cards that were not read and the uncertain ones: the most
/// common problem first, nothing when the picture is fine.
fn picture_tips(cards: &[PictureCard], missed: &[MissedPlace]) -> Vec<PictureTip> {
    let reasons = || (missed.iter().map(|m| m.reason)).chain(cards.iter().filter_map(|c| c.reason));
    let mut tips: Vec<(usize, PictureTip)> = vec![];
    for reason in [
        Reason::Glare,
        Reason::Covered,
        Reason::Blurry,
        Reason::Small,
    ] {
        let count = reasons().filter(|r| *r == reason).count();
        if count == 0 {
            continue;
        }
        let (on, is) = match count {
            1 => ("1 card".to_string(), "is"),
            _ => (format!("{count} cards"), "are"),
        };
        let (problem, advice) = match reason {
            Reason::Glare => (
                format!("Light reflects on {on}."),
                "Move the light, or take the picture from another side.",
            ),
            Reason::Covered => (
                format!("{on} {is} mostly under others."),
                "Spread them out to show more of each.",
            ),
            Reason::Blurry => (
                format!("{on} {is} blurry."),
                "Hold still, and tap the cards on the screen to focus.",
            ),
            Reason::Small => (
                format!("{on} {is} too small to read."),
                "Get closer, or take a few pictures and use Add.",
            ),
        };
        let icon = reason_icon(reason);
        tips.push((
            count,
            PictureTip {
                icon,
                problem,
                advice,
            },
        ));
    }
    tips.sort_by_key(|(count, _)| std::cmp::Reverse(*count));
    tips.into_iter().map(|(_, tip)| tip).collect()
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

fn review_chip_title(r: &ReviewCard, db: &CardsDatabase, lang: CardLanguage) -> String {
    let name = r.card.card_info(db).and_then(|info| {
        if lang == CardLanguage::Japanese {
            info.name
                .japanese
                .as_deref()
                .or(info.name.english.as_deref())
        } else {
            info.name
                .english
                .as_deref()
                .or(info.name.japanese.as_deref())
        }
    });
    let reason = match (r.uncertain, r.unsure) {
        (true, true) => "low-confidence match, unreadable count",
        (true, false) => "low-confidence match",
        (false, true) => "unreadable copy count",
        (false, false) => "",
    };
    match name {
        Some(name) => format!("{} — {} ({})", r.card.card_number, name, reason),
        None => format!("{} ({})", r.card.card_number, reason),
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
fn to_import(
    found: &[FoundCard],
    missed: &[MissedCard],
    (w, h): (u32, u32),
    db: &CardsDatabase,
) -> PictureImport {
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
            let is_oshi = is_oshi(&card);
            let section_labelled = if is_cheer(&card) {
                cheer_has_labels
            } else {
                has_labels
            };
            if is_oshi {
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
            PictureCard {
                area: in_percent(f.rect),
                angle: f.angle,
                card,
                unsure: section_labelled && f.amount.is_none() && !is_oshi,
                uncertain: f.uncertain,
                reason: f.reason,
            }
        })
        .collect();
    let deck = pack_cards(
        cards.iter().map(|c| c.card.clone()).collect(),
        None,
        false,
        db,
    );
    let missed = missed.iter().map(|m| MissedPlace {
        area: in_percent(m.rect),
        angle: m.angle,
        reason: m.reason,
    });
    PictureImport {
        deck,
        cards,
        missed: missed.collect(),
    }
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

/// Decodes a picture with the browser, reduced to [`MAX_SIZE`] (not by the browser: they don't all
/// do it alike, and the cards read would depend on it).
async fn decode(blob: &web_sys::Blob) -> Result<RgbImage, String> {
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

async fn shrink(bitmap: &web_sys::ImageBitmap) -> Result<RgbImage, String> {
    fn error<T>(_: T) -> String {
        "This picture is too big.".into()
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
    let mut shrink = Shrink::new(w, h, MAX_SIZE);
    for top in (0..h).step_by(ROWS as usize) {
        let rows = ROWS.min(h - top);
        context.clear_rect(0.0, 0.0, w as f64, rows as f64);
        context
            .draw_image_with_image_bitmap(bitmap, 0.0, -(top as f64))
            .map_err(error)?;
        let pixels = context.get_image_data(0.0, 0.0, w as f64, rows as f64);
        shrink.add(&pixels.map_err(error)?.data());
        pause().await;
    }
    // (gives its memory back now on iPhones)
    canvas.set_width(0);
    shrink.finish().ok_or_else(|| error(()))
}

#[component]
pub fn Import(mut common_deck: Signal<DeckOrPile>, db: Signal<CardsDatabase>) -> Element {
    #[derive(Serialize)]
    struct EventData {
        format: &'static str,
        cards: usize,
        unsure: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    }
    impl TrackEvent for EventData {}

    let mut mode = use_persisted(Some("picture.import_mode".into()), || ImportMode::Replace);
    let mut file_name = use_signal(String::new);
    let mut picture_url = use_signal(|| Option::<String>::None);
    // while a picture is read: its progress (0 to 1) and active fallback stage
    let mut progress = use_signal(|| Option::<ReadProgress>::None);
    let mut error = use_signal(String::new);
    let mut result = use_signal(|| Option::<Shown>::None);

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
                    sideways: false,
                    adjusting_angle: false,
                    counting_copies: false,
                });
                *error.write() = String::new();
                *result.write() = None;
                if let Some(url) = picture_url.write().take() {
                    let _ = web_sys::Url::revoke_object_url(&url);
                }
                *picture_url.write() = web_sys::Url::create_object_url_with_blob(&blob).ok();

                let picture = match decode(&blob).await {
                    Ok(_) if db.read().is_empty() => {
                        Err("The cards are still loading, try again in a moment.".to_string())
                    }
                    picture => picture,
                };
                let imported = match picture {
                    Ok(picture) => {
                        let size = picture.dimensions();
                        let library = cached_library(&db.read());
                        let mut reading = Reading::with_library(picture, library);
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
                                sideways: reading.is_sideways(),
                                adjusting_angle: reading.is_adjusting_angle(),
                                counting_copies: reading.is_counting_copies(),
                            });
                            pause().await;
                            // a new picture replaces this one
                            if let Ok(newer) = pictures.try_recv() {
                                next = Some(newer);
                                continue 'pictures;
                            }
                        }
                        Ok(to_import(
                            reading.cards(),
                            reading.missed(),
                            size,
                            &db.read(),
                        ))
                    }
                    Err(e) => Err(e),
                };
                debug!("{:?}", imported);
                track_event(
                    EventType::Import("Picture".into()),
                    EventData {
                        format: "Picture",
                        cards: imported.as_ref().map_or(0, |i| i.cards.len()),
                        unsure: imported
                            .as_ref()
                            .map_or(0, |i| i.cards.iter().filter(|c| c.unsure).count()),
                        error: imported.as_ref().err().cloned(),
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
                            missed: imported.missed,
                            summary,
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
                *file_name.write() = "Pasted picture".into();
                pictures.send((picture.into(), *mode.peek()));
            }
        });
        *paste_listener.write() = Some(listener);
    });
    use_drop(move || {
        if let Some(url) = picture_url.write().take() {
            let _ = web_sys::Url::revoke_object_url(&url);
        }
    });

    let from_file = move |event: Event<FormData>| async move {
        if let Some(file) = event.files().first() {
            *file_name.write() = file.name();
            let pic_mode = *mode.peek();
            match file.read_bytes().await {
                Ok(bytes) => {
                    let blob = gloo::file::Blob::new(bytes.as_ref());
                    pictures.send((blob.into(), pic_mode));
                }
                Err(_) => *error.write() = "This file can't be read.".into(),
            }
            // allow selecting the same file or camera capture again (e.g. when adding cards)
            if let Some(input) = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.get_element_by_id("picture_import_file"))
            {
                let _ = js_sys::Reflect::set(&input, &"value".into(), &"".into());
            }
        }
    };

    let shown = result.read();
    let (cards, missed, summary) = shown.as_ref().map_or((&[][..], &[][..], ""), |r| {
        (&r.cards[..], &r.missed[..], &r.summary)
    });
    let tips = picture_tips(cards, missed);
    let unsure = cards.iter().filter(|c| c.unsure).count();
    let uncertain = cards.iter().filter(|c| c.uncertain).count();
    let db_ref = db.read();
    let preview_lang = *PREVIEW_CARD_LANG.read();
    let review_cards = if unsure > 0 || uncertain > 0 {
        flagged_review_cards(cards, &db_ref)
    } else {
        vec![]
    };
    let is_reading = progress.read().is_some();
    let has_picture = picture_url.read().is_some() || is_reading;

    rsx! {
        div { class: "picture-header",
            span { class: "picture-header-label", "Import mode" }
            div { class: "buttons has-addons mb-0",
                button {
                    r#type: "button",
                    class: "button is-small",
                    class: if *mode.read() == ImportMode::Replace { "is-link is-selected" },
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
                        title: "Clear picture",
                        "aria-label": "Clear picture",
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
                        span { "Clear" }
                    }
                }
            }
        }

        if let Some(p) = *progress.read() {
            div { class: "field picture-progress",
                p { class: "help mt-0 mb-1",
                    if p.counting_copies {
                        "Counting stacked copies…"
                    } else if p.sideways {
                        "Few cards found, reading the picture sideways…"
                    } else if p.adjusting_angle {
                        "Adjusting photo angle…"
                    } else {
                        "Reading the picture…"
                    }
                }
                progress {
                    class: "progress is-small is-link",
                    max: "100",
                    value: "{p.done * 100.0:.1}",
                }
            }
        }

        if !error.read().is_empty() {
            p { class: "help is-danger mb-2", "{error}" }
        }
        if !summary.is_empty() {
            p { class: "help is-success mb-2", "{summary}" }
        }

        if !tips.is_empty() {
            article { class: "message is-info is-small picture-review picture-tips",
                div { class: "message-body",
                    p { class: "picture-tips-title",
                        if missed.is_empty() {
                            "Some cards are hard to read in this picture"
                        } else {
                            "Some cards may be missing"
                        }
                    }
                    ul { class: "picture-review-lines",
                        for (i, tip) in tips.iter().enumerate() {
                            li { key: "{i}", class: "picture-tip",
                                span { class: "icon is-small",
                                    i { class: tip.icon }
                                }
                                span {
                                    strong { "{tip.problem}" }
                                    " {tip.advice}"
                                }
                            }
                        }
                    }
                }
            }
        }

        if unsure > 0 || uncertain > 0 {
            article { class: "message is-warning is-small picture-review",
                div { class: "message-body",
                    div { class: "picture-review-lines",
                        if uncertain > 0 {
                            div { class: "picture-review-line",
                                if uncertain == 1 {
                                    "1 low-confidence match"
                                } else {
                                    "{uncertain} low-confidence matches"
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
                    if !review_cards.is_empty() {
                        div { class: "picture-review-cards",
                            for (i, r) in review_cards.iter().enumerate() {
                                {
                                    let card = r.card.clone();
                                    let card_type = r.card_type;
                                    let chip_title = review_chip_title(r, &db_ref, preview_lang);
                                    rsx! {
                                        button {
                                            key: "{i}",
                                            r#type: "button",
                                            class: "button is-small picture-review-chip",
                                            class: if r.uncertain { "is-uncertain" },
                                            class: if r.unsure { "is-unsure" },
                                            title: "{chip_title}",
                                            onclick: move |_| {
                                                let db = db.read();
                                                let nav_cards = result
                                                    .read()
                                                    .as_ref()
                                                    .map(|shown| {
                                                        flagged_review_cards(&shown.cards, &db)
                                                            .into_iter()
                                                            .map(|rc| (rc.card, rc.card_type))
                                                            .collect()
                                                    })
                                                    .unwrap_or_default();
                                                show_popup(Popup::CardDetails {
                                                    card: card.clone(),
                                                    card_type,
                                                    is_edit: true,
                                                    show_price: *SHOW_PRICE.read(),
                                                    nav_cards,
                                                });
                                            },
                                            span { "{r.card.card_number}" }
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
                div { class: "picture-preview",
                    img { src: "{url}", alt: "Imported picture" }
                    for (i, m) in missed.iter().enumerate() {
                        span {
                            key: "missed-{i}",
                            class: "picture-missed",
                            role: "img",
                            title: missed_title(m.reason),
                            "aria-label": missed_title(m.reason),
                            style: area_style(m.area, m.angle),
                            span { class: "icon is-small",
                                i { class: reason_icon(m.reason) }
                            }
                        }
                    }
                    for (i, c) in cards.iter().enumerate() {
                        {
                            let card = c.card.clone();
                            rsx! {
                                button {
                                    key: "{i}",
                                    r#type: "button",
                                    class: "picture-card",
                                    class: if c.unsure { "is-unsure" },
                                    class: if c.uncertain { "is-uncertain" },
                                    title: if c.uncertain {
                                        format!("{} (uncertain match)", c.card.card_number)
                                    } else {
                                        c.card.card_number.clone()
                                    },
                                    "aria-label": if c.uncertain {
                                        format!("Inspect {} (uncertain match)", c.card.card_number)
                                    } else {
                                        format!("Inspect {}", c.card.card_number)
                                    },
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
                                    span {
                                        class: "tag is-rounded",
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
                                            "×{c.card.amount}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if !cards.is_empty() {
                    p { class: "help mt-1", "Tap any highlighted card to inspect or adjust copies." }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
            angle: 0.0,
            amount,
            stacked: 1,
            uncertain: false,
            reason: None,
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
        let imported = to_import(&[found("hBP01-032", 0, None)], &[], (100, 100), &db);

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
            &[],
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
            &[],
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
        let first = to_import(&[found("hBP01-021", 0, None)], &[], (100, 100), &db);
        assert!(matches!(first.deck, DeckOrPile::Pile(_)));

        let second = to_import(
            &[found("hBP01-007", 0, None), found("hY01-001", 0, None)],
            &[],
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
        let imported = to_import(&[found("hBP01-021", 0, None)], &[], (100, 100), &db);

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
            &[],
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
            &[],
            (100, 100),
            &db,
        );
        let DeckOrPile::Deck(photo_deck) = photo.deck else {
            panic!("expected deck");
        };
        assert_eq!(photo_deck.cheer_deck[0].amount, 1);
    }

    #[test]
    fn stacked_copies_count_without_labels() {
        let db = fixture_db();
        let stacked = |card_number, amount, stacked| FoundCard {
            stacked,
            ..found(card_number, 0, amount)
        };
        let amounts = |cards: &[FoundCard]| -> Vec<u32> {
            let imported = to_import(cards, &[], (100, 100), &db);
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
    fn nav_cards_deduplicates_in_photo_order() {
        let db = fixture_db();
        let imported = to_import(
            &[
                found("hBP01-021", 0, None),
                found("hBP01-007", 0, None),
                found("hBP01-021", 0, None),
                found("hY01-001", 0, None),
            ],
            &[],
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
        let mut imported = to_import(&[c1, c2, c3, c4], &[], (100, 100), &db);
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

    /// A picture like the app gets it: turned as its file says, black where it is transparent, and
    /// reduced.
    fn open(path: &std::path::Path) -> Option<RgbImage> {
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
        let mut shrink = Shrink::new(picture.width(), picture.height(), MAX_SIZE);
        shrink.add(&picture);
        shrink.finish()
    }

    /// Reads the pictures of a folder, and prints what is found in each:
    /// `PICTURES_DIR=<folder> HOCG_CARDS_JSON=<hocg_cards.json> cargo test read_pictures -- --ignored --nocapture`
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
        let dir = std::path::PathBuf::from(std::env::var("PICTURES_DIR").unwrap());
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
            let Some(picture) = open(&path) else {
                continue;
            };
            let start = std::time::Instant::now();
            let size = picture.dimensions();
            let mut reading = Reading::new(picture, &db);
            while !reading.step() {}
            let imported = to_import(reading.cards(), reading.missed(), size, &db);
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
            for tip in picture_tips(&imported.cards, &imported.missed) {
                println!("  ! {}", tip.problem);
            }
            for c in &imported.cards {
                let amount = if c.unsure {
                    "?".into()
                } else {
                    c.card.amount.to_string()
                };
                let flag = if c.uncertain { " ~" } else { "" };
                println!(
                    "  {:>5.1},{:>5.1} x{amount:<2} {} #{}{flag}",
                    c.area[0],
                    c.area[1],
                    c.card.card_number,
                    c.card.illustration_idx.unwrap_or_default()
                );
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn tips_for_what_is_wrong_with_a_picture() {
        let db = fixture_db();
        let missed = |reason| MissedCard {
            rect: [50.0, 20.0, 10.0, 20.0],
            angle: 5.0,
            reason,
        };
        let read = |cards: &[FoundCard], missed: &[MissedCard]| {
            let import = to_import(cards, missed, (200, 100), &db);
            let tips = picture_tips(&import.cards, &import.missed);
            let problems: Vec<_> = tips.into_iter().map(|tip| tip.problem).collect();
            (import, problems)
        };

        // nothing to tell about a good picture, also when a card is uncertain
        let good = found("hBP01-021", 0, None);
        let uncertain = FoundCard {
            uncertain: true,
            ..good.clone()
        };
        assert!(read(&[good.clone(), uncertain.clone()], &[]).1.is_empty());

        // the most common problem first, with the uncertain cards
        let blurry = FoundCard {
            reason: Some(Reason::Blurry),
            ..uncertain
        };
        let places = [
            missed(Reason::Glare),
            missed(Reason::Blurry),
            missed(Reason::Covered),
        ];
        let (import, problems) = read(&[good, blurry], &places);
        assert_eq!(import.missed[0].area, [25.0, 20.0, 5.0, 20.0]);
        assert_eq!(
            problems,
            [
                "2 cards are blurry.",
                "Light reflects on 1 card.",
                "1 card is mostly under others.",
            ]
        );
    }
}
