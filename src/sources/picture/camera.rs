//! Cards held in front of the camera, one at a time: the cards a card in the frame looks like
//! most are shown live, and added to the card list with a button.
//!
//! The cards are recognized by the `hocg-deck-convert-picture` crate (see its `Lens`). The video
//! stays on the device.

use std::cell::RefCell;
use std::rc::Rc;

use dioxus::prelude::*;
use gloo::events::EventListener;
use hocg_deck_convert_picture::{Guess, Lens, RgbImage};
use serde::Serialize;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use super::{CardsDatabase, CommonCard, DeckLike, DeckOrPile, ImageOptions, pack_cards, pause};
use crate::components::card::{CardImageSource, CardImg};
use crate::components::modal_popup::{Popup, show_popup};
use crate::tracker::TrackEvent;
use crate::{
    AUTO_SAVE_DECK, CURRENT_PAGE, CardType, EventType, PREVIEW_CARD_LANG, Page, SHOW_PRICE,
    track_event,
};

/// Width / height of a card (63 x 88 mm).
const CARD_RATIO: f32 = 63.0 / 88.0;
/// The frame is reduced (or enlarged) to this height to be recognized: the cards are still big
/// enough to be recognized, and it stays fast.
const FRAME_HEIGHT: f32 = 320.0;
/// The video around the frame recognized with it, by the height of the frame (the card may be
/// a bit out of the frame).
const MARGIN: f32 = 0.15;
/// The cards shown.
const GUESSES: usize = 3;
/// Between frames, in milliseconds.
const PAUSE: u32 = 80;
/// Between frames once the card is recognized, or with no card for a while (to save battery).
const RESTING: u32 = 250;
/// The frames with no card before resting.
const EMPTY_FRAMES: u32 = 5;
/// A best guess this far is not a card (see `Guess::score`): the cards shown stay.
const SHOWN: f32 = 1.3;
/// A card seen but not recognized for this long, in milliseconds, shows how to help.
const UNSURE_HINT: f64 = 2000.0;
/// The cards shown after the first are at most this farther (see `Guess::score`).
const CLOSE: f32 = 0.3;
/// The frames another card must be the best guess in to replace the cards shown (unless it is
/// sure): the cards shown don't change as the card moves a bit, so they can be added.
const STEADY: usize = 4;
/// The camera is zoomed in, so the cards don't have to be held close to it: by the camera if it
/// can, or else by showing the middle of the video.
const ZOOM: f32 = 2.0;

/// Where the frame is in a `w` x `h` view: left, top, width, height.
fn frame_in(w: f32, h: f32) -> [f32; 4] {
    let fh = (h * 0.8).min(w * 0.85 / CARD_RATIO);
    let fw = fh * CARD_RATIO;
    [(w - fw) / 2.0, (h - fh) / 2.0, fw, fh]
}

/// Where the frame is in a `w` x `h` video shown zoomed in by `zoom` (its middle).
fn frame_in_video(w: f32, h: f32, zoom: f32) -> [f32; 4] {
    let (vw, vh) = (w / zoom, h / zoom);
    let [x, y, fw, fh] = frame_in(vw, vh);
    [x + (w - vw) / 2.0, y + (h - vh) / 2.0, fw, fh]
}

/// Calls a method of a JavaScript object, with arguments.
fn call(object: &JsValue, method: &str, args: &[&JsValue]) -> Option<JsValue> {
    let f: js_sys::Function = js_sys::Reflect::get(object, &method.into())
        .ok()?
        .dyn_into()
        .ok()?;
    let args: js_sys::Array = args.iter().copied().collect();
    f.apply(object, &args).ok()
}

/// Zooms the camera in by up to `zoom`, if it can (most phones): returns the zoom left to do.
async fn zoom_camera(stream: &web_sys::MediaStream, zoom: f32) -> f32 {
    let track: web_sys::MediaStreamTrack = stream.get_video_tracks().get(0).unchecked_into();
    let max = call(&track, "getCapabilities", &[])
        .and_then(|c| js_sys::Reflect::get(&c, &"zoom".into()).ok())
        .and_then(|z| js_sys::Reflect::get(&z, &"max".into()).ok())
        .and_then(|m| m.as_f64());
    let Some(max) = max else {
        return zoom;
    };
    let by_camera = zoom.min(max as f32);
    if by_camera > 1.0 && set_zoom(&track, by_camera).await {
        zoom / by_camera
    } else {
        zoom
    }
}

/// Zooms a video track of a camera: if it did.
async fn set_zoom(track: &web_sys::MediaStreamTrack, zoom: f32) -> bool {
    let zoomed = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&zoomed, &"zoom".into(), &zoom.into());
    let constraints = js_sys::Object::new();
    let _ = js_sys::Reflect::set(
        &constraints,
        &"advanced".into(),
        &js_sys::Array::of1(&zoomed),
    );
    let Some(applying) = call(track, "applyConstraints", &[&constraints]) else {
        return false;
    };
    JsFuture::from(js_sys::Promise::from(applying))
        .await
        .is_ok()
}

/// Waits for some milliseconds.
async fn wait(ms: u32) {
    let (resume, waited) = futures::channel::oneshot::channel();
    gloo::timers::callback::Timeout::new(ms, move || {
        let _ = resume.send(());
    })
    .forget();
    let _ = waited.await;
}

/// Opens the camera (on the back of a phone).
async fn open_camera() -> Result<web_sys::MediaStream, String> {
    let window = web_sys::window().ok_or("No window")?;
    // (only on secure pages)
    let devices = js_sys::Reflect::get(&window.navigator(), &"mediaDevices".into())
        .ok()
        .filter(|d| !d.is_undefined())
        .ok_or("The camera can only be used on a secure page (https).")?;
    let devices: web_sys::MediaDevices = devices.unchecked_into();
    let ideal = |value: JsValue| {
        let o = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&o, &"ideal".into(), &value);
        o
    };
    let video = js_sys::Object::new();
    for (key, value) in [
        ("facingMode", JsValue::from("environment")),
        // (large enough to show its middle zoomed in, and not more: it uses the battery)
        ("width", 1280.into()),
        ("height", 720.into()),
        ("frameRate", 20.into()),
    ] {
        let _ = js_sys::Reflect::set(&video, &key.into(), &ideal(value));
    }
    let constraints = web_sys::MediaStreamConstraints::new();
    constraints.set_video(&video);
    constraints.set_audio_bool(false);
    let error = |e: JsValue| {
        let name = js_sys::Reflect::get(&e, &"name".into())
            .ok()
            .and_then(|n| n.as_string());
        match name.as_deref() {
            Some("NotAllowedError" | "SecurityError") => {
                "The camera isn't allowed. Allow it in the site settings of the browser.".into()
            }
            Some("NotFoundError" | "OverconstrainedError") => "No camera was found.".into(),
            Some("NotReadableError") => "The camera is used by another app.".into(),
            _ => "The camera can't be opened.".to_string(),
        }
    };
    let promise = devices
        .get_user_media_with_constraints(&constraints)
        .map_err(error)?;
    Ok(JsFuture::from(promise)
        .await
        .map_err(error)?
        .unchecked_into())
}

/// Stops the camera.
fn close_camera(stream: &web_sys::MediaStream) {
    for track in stream.get_tracks() {
        track.unchecked_into::<web_sys::MediaStreamTrack>().stop();
    }
}

/// The video around the frame, the frame [`FRAME_HEIGHT`] tall, and where the frame is in it
/// (the video shown zoomed in by `zoom`).
fn capture(
    video: &web_sys::HtmlVideoElement,
    zoom: f32,
    canvas: &web_sys::HtmlCanvasElement,
    context: &web_sys::CanvasRenderingContext2d,
) -> Option<(RgbImage, [f32; 4])> {
    let (w, h) = (video.video_width() as f32, video.video_height() as f32);
    if w == 0.0 || h == 0.0 {
        return None;
    }
    let [fx, fy, fw, fh] = frame_in_video(w, h, zoom);
    let m = fh * MARGIN;
    let (x0, y0) = ((fx - m).max(0.0), (fy - m).max(0.0));
    let (x1, y1) = ((fx + fw + m).min(w), (fy + fh + m).min(h));
    let k = FRAME_HEIGHT / fh;
    let (cw, ch) = (
        ((x1 - x0) * k).round() as u32,
        ((y1 - y0) * k).round() as u32,
    );
    if canvas.width() != cw || canvas.height() != ch {
        canvas.set_width(cw);
        canvas.set_height(ch);
    }
    context
        .draw_image_with_html_video_element_and_sw_and_sh_and_dx_and_dy_and_dw_and_dh(
            video,
            x0 as f64,
            y0 as f64,
            (x1 - x0) as f64,
            (y1 - y0) as f64,
            0.0,
            0.0,
            cw as f64,
            ch as f64,
        )
        .ok()?;
    let rgba = context
        .get_image_data(0.0, 0.0, cw as f64, ch as f64)
        .ok()?
        .data();
    let rgb = (rgba.0.as_chunks::<4>().0.iter())
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    let picture = RgbImage::from_raw(cw, ch, rgb)?;
    Some((picture, [(fx - x0) * k, (fy - y0) * k, fw * k, fh * k]))
}

/// A canvas to read the frames of the video.
fn canvas() -> Option<(
    web_sys::HtmlCanvasElement,
    web_sys::CanvasRenderingContext2d,
)> {
    let document = web_sys::window()?.document()?;
    let canvas: web_sys::HtmlCanvasElement =
        document.create_element("canvas").ok()?.dyn_into().ok()?;
    // (read on the CPU)
    let options = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&options, &"willReadFrequently".into(), &true.into());
    let context = canvas
        .get_context_with_context_options("2d", &options)
        .ok()??
        .dyn_into()
        .ok()?;
    Some((canvas, context))
}

/// Adds a card to the cards.
fn add_card(current: &DeckOrPile, card: CommonCard, db: &CardsDatabase) -> DeckOrPile {
    let mut all: Vec<CommonCard> = current.all_cards().cloned().collect();
    all.push(card);
    pack_cards(
        all,
        current.name().clone(),
        matches!(current, DeckOrPile::Deck(_)),
        db,
    )
}

/// Tracks a card recognized by the camera (at most once a minute: the event is always the same).
fn track_found() {
    #[derive(Serialize)]
    struct EventData {
        format: &'static str,
    }
    impl TrackEvent for EventData {}

    track_event(
        EventType::Import("Camera".into()),
        EventData { format: "Camera" },
    );
}

/// The page is hidden (another tab or app).
fn is_hidden() -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .is_some_and(|d| d.hidden())
}

/// The camera is not seen: the page is hidden, or another page of the app is shown (the import
/// page stays, hidden).
fn is_away() -> bool {
    is_hidden() || *CURRENT_PAGE.peek() != Page::Import
}

/// The camera, shared by the component, the opening of the camera, and the page.
#[derive(Default)]
struct Shared {
    /// the camera, once it is opened (or why it can't be)
    opened: Option<Result<web_sys::MediaStream, String>>,
    /// the camera was closed (not seen): it is opened again once back on the page
    away: bool,
    /// the component is dropped
    closed: bool,
}

impl Shared {
    /// Closes the camera, to open it again once back on the page.
    fn close(&mut self) {
        if let Some(Ok(camera)) = self.opened.take() {
            close_camera(&camera);
        }
        self.away = true;
    }
}

/// Opens the camera apart: it may be opened after the component is dropped (once it is
/// allowed) or the page hidden, and is then closed right away.
fn start_opening(shared: Rc<RefCell<Shared>>) {
    wasm_bindgen_futures::spawn_local(async move {
        let opened = open_camera().await;
        let mut shared = shared.borrow_mut();
        match opened {
            Ok(camera) if shared.closed || is_away() => {
                close_camera(&camera);
                shared.away = true;
            }
            opened => shared.opened = Some(opened),
        }
    })
}

/// Waits for the camera to be opened, again once back on the page if it was closed.
async fn opened(shared: &Rc<RefCell<Shared>>) -> Result<web_sys::MediaStream, String> {
    loop {
        let reopen = {
            let mut s = shared.borrow_mut();
            if let Some(opened) = s.opened.clone() {
                return opened;
            }
            let reopen = s.away && !is_away();
            if reopen {
                s.away = false;
            }
            reopen
        };
        if reopen {
            start_opening(shared.clone());
        }
        wait(100).await;
    }
}

/// Shows the camera in the video, and zooms it in once it plays (a phone may not zoom a camera
/// that doesn't send frames yet): returns the zoom left to show.
async fn show(camera: &web_sys::MediaStream, video: &web_sys::HtmlVideoElement) -> f32 {
    video.set_muted(true);
    video.set_src_object(Some(camera));
    if let Ok(playing) = video.play() {
        let _ = JsFuture::from(playing).await;
    }
    // (HAVE_CURRENT_DATA: a frame came)
    for _ in 0..30 {
        if video.ready_state() >= 2 {
            break;
        }
        wait(100).await;
    }
    wait(300).await;
    zoom_camera(camera, ZOOM).await
}

/// The camera, with the cards held in front of it. `added` counts the cards added.
#[component]
pub fn Camera(
    mut common_deck: Signal<DeckOrPile>,
    db: Signal<CardsDatabase>,
    mut added: Signal<u32>,
) -> Element {
    let mut error = use_signal(String::new);
    // the size of the video, once it plays
    let mut size = use_signal(|| Option::<(f32, f32)>::None);
    // the video is shown zoomed in by this (its middle), when the camera can't zoom in itself
    let mut shown_zoom = use_signal(|| 1.0f32);
    // the cards shown: they stay until another card is recognized
    let mut shown = use_signal(Vec::<Guess>::new);
    // a card is seen in the frame, and if it is recognized (sure)
    let mut seen = use_signal(|| Option::<bool>::None);
    let mut last_added = use_signal(String::new);
    // a card is seen but not recognized for a while (e.g. a light reflects on a shiny card)
    let mut unsure = use_signal(|| false);
    // (not a signal: it is closed when the component is dropped)
    let shared = use_hook(|| Rc::new(RefCell::new(Shared::default())));

    use_hook({
        let shared = shared.clone();
        move || start_opening(shared)
    });
    // the camera is closed as soon as the page is hidden, and opened again once back: a phone
    // restarts it, unzoomed, and doesn't tell
    use_hook({
        let shared = shared.clone();
        move || {
            let document = web_sys::window().and_then(|w| w.document());
            Rc::new(document.map(|document| {
                EventListener::new(&document, "visibilitychange", move |_| {
                    if is_hidden() {
                        shared.borrow_mut().close();
                    }
                })
            }))
        }
    });
    // (and on another page of the app)
    use_effect({
        let shared = shared.clone();
        move || {
            if *CURRENT_PAGE.read() != Page::Import {
                shared.borrow_mut().close();
            }
        }
    });
    let opening = shared.clone();
    use_future(move || {
        let opening = opening.clone();
        async move {
            let mut camera = match opened(&opening).await {
                Ok(camera) => camera,
                Err(e) => {
                    error.set(e);
                    return;
                }
            };
            let video = loop {
                let video = web_sys::window()
                    .and_then(|w| w.document())
                    .and_then(|d| d.get_element_by_id("live_camera_video"))
                    .and_then(|v| v.dyn_into::<web_sys::HtmlVideoElement>().ok());
                if let Some(video) = video {
                    break video;
                }
                pause().await;
            };
            // (on a phone, the camera is below the buttons)
            video.scroll_into_view();
            let mut zoom = show(&camera, &video).await;
            shown_zoom.set(zoom);
            while db.read().is_empty() {
                wait(200).await;
            }
            let mut lens = Lens::new(&db.read());
            let Some((canvas, context)) = canvas() else {
                error.set("The camera can't be read.".into());
                return;
            };
            // the best guess of the last frames, and the frames in a row it is the best guess in
            let mut steady = (String::new(), 0);
            // the frames in a row with no card
            let mut empty = 0;
            // when a card started to be seen but not recognized, in milliseconds
            let mut unsure_since = None;
            loop {
                // the camera stopped by the phone (e.g. used by another app): opened again
                let track = camera.get_video_tracks().get(0);
                let ended = js_sys::Reflect::get(&track, &"readyState".into())
                    .ok()
                    .and_then(|s| s.as_string())
                    .is_some_and(|s| s == "ended");
                if ended {
                    opening.borrow_mut().close();
                }
                // the camera was closed: opened again, once back on the page
                if opening.borrow().opened.is_none() {
                    video.set_src_object(None);
                    camera = match opened(&opening).await {
                        Ok(camera) => camera,
                        Err(e) => {
                            error.set(e);
                            return;
                        }
                    };
                    zoom = show(&camera, &video).await;
                    shown_zoom.set(zoom);
                    lens.clear();
                    steady = (String::new(), 0);
                    continue;
                }
                if let Some((picture, frame)) = capture(&video, zoom, &canvas, &context) {
                    let video_size = (video.video_width() as f32, video.video_height() as f32);
                    if *size.peek() != Some(video_size) {
                        size.set(Some(video_size));
                    }
                    let mut guesses = lens.look(&picture, frame, GUESSES);
                    // (only the good ones: the others change from frame to frame)
                    if let Some(first) = guesses.first().map(|g| g.score) {
                        guesses.retain(|g| g.score <= first + CLOSE && g.score < SHOWN);
                    }
                    let best = guesses.first().filter(|g| g.sure || g.score < SHOWN);
                    let now_seen = best.map(|g| g.sure);
                    if *seen.peek() != now_seen {
                        seen.set(now_seen);
                        if now_seen == Some(true) {
                            track_found();
                        }
                    }
                    empty = if now_seen.is_none() { empty + 1 } else { 0 };
                    let now = js_sys::Date::now();
                    if now_seen == Some(false) {
                        let since = *unsure_since.get_or_insert(now);
                        if now - since > UNSURE_HINT && !*unsure.peek() {
                            unsure.set(true);
                        }
                    } else {
                        unsure_since = None;
                        if *unsure.peek() {
                            unsure.set(false);
                        }
                    }
                    match best {
                        Some(best) if steady.0 == best.card_number => steady.1 += 1,
                        Some(best) => steady = (best.card_number.clone(), 1),
                        None => steady = (String::new(), 0),
                    }
                    if let Some(best) = best {
                        let first = shown.peek().first().cloned();
                        match first {
                            // the same card: the list stays, until another printing is sure
                            Some(first) if first.card_number == best.card_number => {
                                if best.sure && first.illustration_idx != best.illustration_idx {
                                    shown.set(guesses);
                                } else if best.sure && !first.sure {
                                    shown.write()[0].sure = true;
                                }
                            }
                            _ if best.sure || steady.1 >= STEADY => shown.set(guesses),
                            _ => {}
                        }
                    }
                }
                // (slower once the card is recognized, or with no card for a while)
                let resting = *seen.peek() == Some(true) || empty >= EMPTY_FRAMES;
                wait(if resting { RESTING } else { PAUSE }).await;
            }
        }
    });
    use_drop(move || {
        let mut shared = shared.borrow_mut();
        shared.closed = true;
        if let Some(Ok(camera)) = shared.opened.take() {
            close_camera(&camera);
        }
    });

    let mut add = move |guess: &Guess| {
        let card = CommonCard::from_card_number_and_illustration_idx(
            guess.card_number.clone(),
            guess.illustration_idx,
            1,
        );
        let deck = add_card(&common_deck.read(), card, &db.read());
        *common_deck.write() = deck;
        AUTO_SAVE_DECK.write().replace(common_deck.read().clone());
        added += 1;
        last_added.set(guess.card_number.clone());
    };

    let seen = *seen.read();
    let shown = shown.read();
    // (the first card shown was sure: it is the card)
    let sure = shown.first().is_some_and(|g| g.sure);
    let cards: Vec<(CommonCard, CardType)> = shown
        .iter()
        .map(|g| {
            let card = CommonCard::from_card_number_and_illustration_idx(
                g.card_number.clone(),
                g.illustration_idx,
                1,
            );
            let card_type = card.card_type(&db.read()).unwrap_or(CardType::Main);
            (card, card_type)
        })
        .collect();
    let frame_style = (*size.read()).map(|(w, h)| {
        let [x, y, fw, fh] = frame_in(w, h);
        format!(
            "left: {:.2}%; top: {:.2}%; width: {:.2}%; height: {:.2}%;",
            x / w * 100.0,
            y / h * 100.0,
            fw / w * 100.0,
            fh / h * 100.0
        )
    });
    let db_read = db.read();
    let lang = *PREVIEW_CARD_LANG.read();
    let added_count = *added.read();
    let noun = if added_count == 1 { "card" } else { "cards" };

    rsx! {
        div { class: "box live-camera",
            div { class: "live-camera-view",
                video {
                    id: "live_camera_video",
                    // (its middle, as large as the video: the zoomed in video is the same
                    // shape, and the frame the same in it)
                    style: "transform: scale({shown_zoom});",
                    autoplay: true,
                    "playsinline": "true",
                    "muted": "true",
                }
                if let Some(style) = frame_style {
                    div {
                        class: "live-camera-frame",
                        class: if seen == Some(true) { "is-found" },
                        class: if seen == Some(false) { "is-maybe" },
                        style,
                    }
                }
            }
            div { class: "live-camera-cards",
                p { class: "help is-danger", "{error}" }
                if error.read().is_empty() {
                    if shown.is_empty() {
                        p { class: "help", "Hold a card in the frame, flat and well lit." }
                    }
                    if *unsure.read() {
                        p { class: "help is-warning",
                            "Shiny card? Tilt it a little, so the light doesn't reflect on it."
                        }
                    }
                    for (i, (guess, (card, card_type))) in shown.iter().zip(&cards).enumerate() {
                        {
                            let img = CardImageSource::new(
                                Some(card),
                                card.image_path(&db_read, lang, ImageOptions::card_details()),
                                *card_type,
                                &db_read,
                            );
                            let info = card.card_info(&db_read);
                            let name = info
                                .and_then(|c| c.name.english.clone().or_else(|| c.name.japanese.clone()))
                                .unwrap_or_default();
                            let rarity = card
                                .card_illustration(&db_read)
                                .map(|c| c.rarity.to_string())
                                .unwrap_or_default();
                            let guess = guess.clone();
                            let details = Popup::CardDetails {
                                card: card.clone(),
                                card_type: *card_type,
                                is_edit: false,
                                show_price: *SHOW_PRICE.read(),
                                nav_cards: cards.clone(),
                            };
                            rsx! {
                                div {
                                    key: "{guess.card_number}-{guess.illustration_idx}",
                                    class: "live-camera-card",
                                    class: if i == 0 && sure { "is-found" },
                                    a {
                                        class: "live-camera-card-details",
                                        href: "#",
                                        role: "button",
                                        title: "Show card details for {name}",
                                        onclick: move |evt| {
                                            evt.prevent_default();
                                            show_popup(details.clone());
                                        },
                                        CardImg { img, eager: true }
                                        div { class: "live-camera-card-name",
                                            p { class: "has-text-weight-semibold", "{name}" }
                                            p { class: "is-size-7", "{guess.card_number} {rarity}" }
                                        }
                                    }
                                    button {
                                        r#type: "button",
                                        class: "button is-small",
                                        class: if i == 0 && sure { "is-success" },
                                        title: "Add this card",
                                        onclick: move |_| add(&guess),
                                        span { class: "icon is-small",
                                            i { class: "fa-solid fa-plus" }
                                        }
                                        span { "Add" }
                                    }
                                }
                            }
                        }
                    }
                }
                if added_count > 0 {
                    p { class: "help is-success",
                        "Added {last_added}. {added_count} {noun} added."
                    }
                }
            }
        }
    }
}
