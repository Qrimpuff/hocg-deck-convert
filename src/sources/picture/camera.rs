//! Cards held in front of the camera, one at a time: the cards a card in the frame looks like
//! most are shown live, and added to the card list with a button.
//!
//! The cards are recognized by the `hocg-deck-convert-picture` crate (see its `Lens`). The video
//! stays on the device.

use std::cell::RefCell;
use std::rc::Rc;

use dioxus::prelude::*;
use futures::StreamExt;
use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use gloo::events::EventListener;
use hocg_deck_convert_picture::{Guess, Lens, Library, RgbImage};
use serde::Serialize;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use super::{
    CardsDatabase, CommonCard, DeckLike, DeckOrPile, ImageOptions, load_camera_library,
    load_library, pack_cards, pause,
};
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
/// Size of the tiny motion-check grid used while resting (multiple of 4 for 4x4 block checks).
const MOTION_W: u32 = 16;
const MOTION_H: u32 = 24;
const MOTION_LEN: usize = (MOTION_W * MOTION_H) as usize;
/// Mean luma difference (0..255) across the frame that counts as movement.
const MOTION_MEAN: u32 = 5;
/// Mean luma difference (0..255) inside any 4x4 block that counts as movement (catches a small
/// card entering a corner of the frame).
const MOTION_BLOCK: u32 = 12;
/// Plain message shown when neither the published hashes nor the networks could be loaded.
const NO_RECOGNITION: &str = "Cards can't be recognized right now, because some card data \
    couldn't be loaded. Check your connection, then try again.";

/// Where the frame is in a `w` x `h` view: left, top, width, height.
fn frame_in(w: f32, h: f32) -> [f32; 4] {
    let fh = (h * 0.8).min(w * 0.85 / CARD_RATIO);
    let fw = fh * CARD_RATIO;
    [(w - fw) / 2.0, (h - fh) / 2.0, fw, fh]
}

/// The style to keep only what is around the frame (left, top, width, height, in percents), with
/// its round corners. (A mask: with a `clip-path`, browsers blur the frame too.)
fn around_frame([x, y, w, h]: [f32; 4]) -> String {
    // (the corners of the frame, see the style)
    let (rx, ry) = (w * 0.05, h * 0.05);
    let (iw, ih) = (w - 2.0 * rx, h - 2.0 * ry);
    let mask = format!(
        "url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 100' \
         preserveAspectRatio='none'%3E%3Cpath fill-rule='evenodd' d='M0 0H100V100H0Z\
         M{:.2} {y:.2}h{iw:.2}a{rx:.2} {ry:.2} 0 0 1 {rx:.2} {ry:.2}v{ih:.2}\
         a{rx:.2} {ry:.2} 0 0 1 -{rx:.2} {ry:.2}h-{iw:.2}\
         a{rx:.2} {ry:.2} 0 0 1 -{rx:.2} -{ry:.2}v-{ih:.2}\
         a{rx:.2} {ry:.2} 0 0 1 {rx:.2} -{ry:.2}Z'/%3E%3C/svg%3E\") 0 0 / 100% 100% no-repeat",
        x + rx
    );
    format!("-webkit-mask: {mask}; mask: {mask};")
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

/// Returns the first video track of a stream, if any.
fn first_video_track(stream: &web_sys::MediaStream) -> Option<web_sys::MediaStreamTrack> {
    let tracks = stream.get_video_tracks();
    if tracks.length() == 0 {
        return None;
    }
    tracks.get(0).dyn_into().ok()
}

/// Zooms the camera in by up to `zoom`, if it can (most phones): returns the zoom left to do.
async fn zoom_camera(stream: &web_sys::MediaStream, zoom: f32) -> f32 {
    let Some(track) = first_video_track(stream) else {
        return zoom;
    };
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

/// The crop rectangle `(x0, y0, x1, y1)` around the frame in video coordinates, plus the frame
/// itself.
fn capture_bounds(w: f32, h: f32, zoom: f32) -> ([f32; 4], [f32; 4]) {
    let frame = frame_in_video(w, h, zoom);
    let [fx, fy, fw, fh] = frame;
    let m = fh * MARGIN;
    let x0 = (fx - m).max(0.0);
    let y0 = (fy - m).max(0.0);
    let x1 = (fx + fw + m).min(w);
    let y1 = (fy + fh + m).min(h);
    ([x0, y0, x1, y1], frame)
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
    let ([x0, y0, x1, y1], [fx, fy, fw, fh]) = capture_bounds(w, h, zoom);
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
    let mut rgb = Vec::with_capacity((cw * ch * 3) as usize);
    for p in rgba.0.as_chunks::<4>().0 {
        rgb.extend_from_slice(&p[..3]);
    }
    let picture = RgbImage::from_raw(cw, ch, rgb)?;
    Some((picture, [(fx - x0) * k, (fy - y0) * k, fw * k, fh * k]))
}

/// Samples a tiny luminance grid of the frame region so resting frames can skip full readback and
/// recognition while nothing moves.
fn sample_motion(
    video: &web_sys::HtmlVideoElement,
    zoom: f32,
    canvas: &web_sys::HtmlCanvasElement,
    context: &web_sys::CanvasRenderingContext2d,
) -> Option<(u32, u32, [u8; MOTION_LEN])> {
    let (vw, vh) = (video.video_width(), video.video_height());
    if vw == 0 || vh == 0 {
        return None;
    }
    let ([x0, y0, x1, y1], _) = capture_bounds(vw as f32, vh as f32, zoom);
    if canvas.width() != MOTION_W || canvas.height() != MOTION_H {
        canvas.set_width(MOTION_W);
        canvas.set_height(MOTION_H);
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
            MOTION_W as f64,
            MOTION_H as f64,
        )
        .ok()?;
    let rgba = context
        .get_image_data(0.0, 0.0, MOTION_W as f64, MOTION_H as f64)
        .ok()?
        .data();
    let mut luma = [0u8; MOTION_LEN];
    for (out, p) in luma.iter_mut().zip(rgba.0.as_chunks::<4>().0) {
        *out = ((p[0] as u32 * 77 + p[1] as u32 * 150 + p[2] as u32 * 29) >> 8) as u8;
    }
    Some((vw, vh, luma))
}

/// Whether two [`MOTION_W`] x [`MOTION_H`] luminance grids differ enough to indicate movement.
fn has_moved(prev: &[u8; MOTION_LEN], curr: &[u8; MOTION_LEN]) -> bool {
    let total: u32 = prev
        .iter()
        .zip(curr)
        .map(|(&a, &b)| a.abs_diff(b) as u32)
        .sum();
    if total >= MOTION_MEAN * MOTION_LEN as u32 {
        return true;
    }
    let w = MOTION_W as usize;
    let h = MOTION_H as usize;
    for by in (0..h).step_by(4) {
        for bx in (0..w).step_by(4) {
            let mut sum = 0u32;
            for y in by..by + 4 {
                let row = y * w + bx;
                for x in 0..4 {
                    sum += prev[row + x].abs_diff(curr[row + x]) as u32;
                }
            }
            if sum >= MOTION_BLOCK * 16 {
                return true;
            }
        }
    }
    false
}

/// Keeps only the closest guesses (others jump from frame to frame), always preserving a sure
/// match and its close alternatives.
fn filter_guesses(guesses: &mut Vec<Guess>) {
    if let Some(first) = guesses.first() {
        let (first_score, first_sure) = (first.score, first.sure);
        guesses.retain(|g| {
            g.sure || (g.score <= first_score + CLOSE && (first_sure || g.score < SHOWN))
        });
    }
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

/// Tracks the use of the camera, never which card (the same event at most once a minute).
fn track_camera(action: &'static str, error: Option<String>) {
    #[derive(Serialize)]
    struct EventData {
        format: &'static str,
        action: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    }
    impl TrackEvent for EventData {}

    track_event(
        EventType::Import("Camera".into()),
        EventData {
            format: "Camera",
            action,
            error,
        },
    );
}

/// The page is hidden (another tab or app).
fn is_hidden() -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .is_some_and(|d| d.hidden())
}

/// The camera, shared by the component, the opening of the camera, and the page.
struct Shared {
    /// the camera, once it is opened (or why it can't be)
    opened: Option<Result<web_sys::MediaStream, String>>,
    /// an `open_camera` call is currently in flight
    opening: bool,
    /// the camera was closed (not seen) or asked to retry: it is opened again once back on the
    /// page
    away: bool,
    /// the component is dropped
    closed: bool,
    /// wakes the camera loop when state changes (no polling while away)
    wake: UnboundedSender<()>,
}

impl Shared {
    fn new(wake: UnboundedSender<()>) -> Self {
        Self {
            opened: None,
            opening: false,
            away: false,
            closed: false,
            wake,
        }
    }

    fn notify(&self) {
        let _ = self.wake.unbounded_send(());
    }

    /// Closes the camera (or clears an error), to open it again once back on the page.
    fn close(&mut self) {
        if let Some(Ok(camera)) = self.opened.take() {
            close_camera(&camera);
        }
        self.away = true;
        self.notify();
    }
}

/// Opens the camera apart: it may be opened after the component is dropped (once it is
/// allowed) or the page hidden, and is then closed right away.
fn start_opening(shared: Rc<RefCell<Shared>>) {
    {
        let mut s = shared.borrow_mut();
        if s.opening || s.closed || s.opened.is_some() {
            return;
        }
        s.opening = true;
    }
    wasm_bindgen_futures::spawn_local(async move {
        let opened = open_camera().await;
        let mut shared = shared.borrow_mut();
        shared.opening = false;
        if shared.closed || is_hidden() {
            if let Ok(camera) = opened {
                close_camera(&camera);
            }
            shared.away = true;
        } else if let Some(Ok(prev)) = shared.opened.replace(opened) {
            close_camera(&prev);
        }
        shared.notify();
    })
}

/// Waits for the camera to be opened, again once back on the page if it was closed.
async fn opened(
    shared: &Rc<RefCell<Shared>>,
    wake_rx: &mut UnboundedReceiver<()>,
) -> Option<Result<web_sys::MediaStream, String>> {
    loop {
        let reopen = {
            let mut s = shared.borrow_mut();
            if s.closed {
                return None;
            }
            if let Some(opened) = s.opened.clone() {
                return Some(opened);
            }
            let reopen = s.away && !s.opening && !is_hidden();
            if reopen {
                s.away = false;
            }
            reopen
        };
        if reopen {
            start_opening(shared.clone());
        }
        wake_rx.next().await?;
    }
}

/// Acquires an open camera, pausing cleanly on error until the user retries or returns to the page.
async fn acquire_camera(
    opening: &Rc<RefCell<Shared>>,
    wake_rx: &mut UnboundedReceiver<()>,
    mut error: Signal<String>,
    mut seen: Signal<Option<bool>>,
    mut unsure: Signal<bool>,
) -> Option<web_sys::MediaStream> {
    loop {
        match opened(opening, wake_rx).await? {
            Ok(camera) => {
                if !error.peek().is_empty() {
                    error.set(String::new());
                }
                return Some(camera);
            }
            Err(e) => {
                track_camera("Start camera", Some(e.clone()));
                error.set(e);
                seen.set(None);
                unsure.set(false);
                while opening.borrow().opened.is_some() {
                    if opening.borrow().closed {
                        return None;
                    }
                    wake_rx.next().await?;
                }
                error.set(String::new());
            }
        }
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

/// The camera, started with a button: never by itself (e.g. once the page is loaded again), as
/// the screen may be shared.
#[component]
pub fn Camera(common_deck: Signal<DeckOrPile>, db: Signal<CardsDatabase>) -> Element {
    let mut started = use_signal(|| false);
    // (closed on another page of the app, and started again with the button)
    use_effect(move || {
        if *CURRENT_PAGE.read() != Page::Import {
            started.set(false);
        }
    });

    rsx! {
        if *started.read() {
            StartedCamera { common_deck, db }
        } else {
            // (the same as once started, with no card yet: only the video changes)
            div { class: "live-camera",
                button {
                    r#type: "button",
                    class: "live-camera-view live-camera-start",
                    onclick: move |_| started.set(true),
                    span { class: "live-camera-frame" }
                    span { class: "icon is-medium",
                        i { class: "fa-solid fa-camera fa-lg" }
                    }
                    span { "Start camera" }
                }
                div { class: "live-camera-cards", CameraHelp {} }
            }
        }
    }
}

/// How to use the camera, shown under it until a card is recognized.
#[component]
fn CameraHelp() -> Element {
    rsx! {
        p { class: "help mt-0",
            "Hold a card in the frame (upright or upside down). Tap a match for details · stays on your device."
        }
    }
}

/// The camera, with the cards held in front of it.
#[component]
fn StartedCamera(mut common_deck: Signal<DeckOrPile>, db: Signal<CardsDatabase>) -> Element {
    let mut error = use_signal(String::new);
    // the size of the video, once it plays
    let mut size = use_signal(|| Option::<(f32, f32)>::None);
    // the video is shown zoomed in by this (its middle), when the camera can't zoom in itself
    let mut shown_zoom = use_signal(|| 1.0f32);
    // the cards shown: they stay until another card is recognized
    let mut shown = use_signal(Vec::<Guess>::new);
    // a card is seen in the frame, and if it is recognized (sure)
    let mut seen = use_signal(|| Option::<bool>::None);
    let mut added = use_signal(|| 0u32);
    let mut last_added = use_signal(String::new);
    // a card is seen but not recognized for a while (e.g. a light reflects on a shiny card)
    let mut unsure = use_signal(|| false);
    // (not a signal: it is closed when the component is dropped)
    let (shared, wake_rx) = use_hook(|| {
        let (tx, rx) = mpsc::unbounded();
        (
            Rc::new(RefCell::new(Shared::new(tx))),
            Rc::new(RefCell::new(Some(rx))),
        )
    });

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
                    } else {
                        shared.borrow().notify();
                    }
                })
            }))
        }
    });
    // reset the session counter if the deck is cleared elsewhere
    use_effect(move || {
        if common_deck.read().is_empty() && *added.peek() > 0 {
            added.set(0);
            last_added.write().clear();
        }
    });
    let opening = shared.clone();
    let wake_rx_slot = wake_rx.clone();
    use_future(move || {
        let opening = opening.clone();
        let wake_rx_slot = wake_rx_slot.clone();
        async move {
            let Some(mut wake_rx) = wake_rx_slot.borrow_mut().take() else {
                return;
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
            let (mut camera, mut zoom, library) = loop {
                let Some(camera) =
                    acquire_camera(&opening, &mut wake_rx, error, seen, unsure).await
                else {
                    return;
                };
                let (zoom, library) = futures::join!(show(&camera, &video), async {
                    while db.peek().is_empty() {
                        wait(200).await;
                    }
                    load_camera_library(db).await
                });
                if library.has_recognition() || library.has_networks() {
                    break (camera, zoom, library);
                }
                // Neither hashes nor networks could be loaded: stop the camera, show a plain
                // message, and wait for the user to try again instead of running blind.
                video.set_src_object(None);
                close_camera(&camera);
                let mut shared = opening.borrow_mut();
                if shared.closed {
                    return;
                }
                if !shared.away {
                    shared.opened = Some(Err(NO_RECOGNITION.into()));
                }
            };
            shown_zoom.set(zoom);
            let mut lens = Lens::with_library(library);
            // Starting the camera downloads what recognizes cards (about 7 MB) the first time:
            // hashes load first so the camera is usable immediately, then the networks and codes
            // load in the background via `load_library` (staying on hashes if offline or slow).
            let mut net_upgrade: Option<futures::channel::oneshot::Receiver<Library>> =
                if !lens.has_networks() {
                    let (tx, rx) = futures::channel::oneshot::channel();
                    wasm_bindgen_futures::spawn_local(async move {
                        let upgraded = load_library(db).await;
                        if upgraded.has_networks() {
                            let _ = tx.send(upgraded);
                        }
                    });
                    Some(rx)
                } else {
                    None
                };
            let Some((frame_canvas, context)) = canvas() else {
                let e = "The camera can't be read.";
                track_camera("Start camera", Some(e.into()));
                error.set(e.into());
                return;
            };
            let motion_canvas = canvas();
            // the best guess of the last frames, and the frames in a row it is the best guess in
            let mut steady = (String::new(), 0);
            // the frames in a row with no card
            let mut empty = 0;
            // when a card started to be seen but not recognized, in milliseconds
            let mut unsure_since = None;
            // last resting luminance grid: `(video_w, video_h, zoom_bits, luma)`
            let mut last_motion: Option<(u32, u32, u32, [u8; MOTION_LEN])> = None;
            loop {
                // Pick up the neural networks once they finish loading in the background.
                if let Some(rx) = net_upgrade.as_mut() {
                    match rx.try_recv() {
                        Ok(Some(upgraded)) => {
                            lens.set_library(upgraded);
                            net_upgrade = None;
                            // If resting without a match, wake once so a held foil/tilted card
                            // is recognized right away without having to move it.
                            if *seen.peek() != Some(true) {
                                empty = 0;
                                last_motion = None;
                            }
                        }
                        Ok(None) => {}
                        // (the camera goes on with the hashes)
                        Err(_) => {
                            net_upgrade = None;
                            let error = "The networks couldn't be loaded.";
                            track_camera("Load networks", Some(error.into()));
                        }
                    }
                }
                // the camera stopped by the phone (e.g. used by another app): opened again
                let ended = first_video_track(&camera).is_none_or(|track| {
                    js_sys::Reflect::get(&track, &"readyState".into())
                        .ok()
                        .and_then(|s| s.as_string())
                        .is_some_and(|s| s == "ended")
                });
                if ended {
                    opening.borrow_mut().close();
                }
                // the camera was closed: opened again, once back on the page
                if opening.borrow().opened.is_none() {
                    video.set_src_object(None);
                    seen.set(None);
                    unsure.set(false);
                    unsure_since = None;
                    empty = 0;
                    steady = (String::new(), 0);
                    last_motion = None;
                    if *added.peek() > 0 {
                        added.set(0);
                        last_added.write().clear();
                    }
                    lens.clear();
                    let Some(next) =
                        acquire_camera(&opening, &mut wake_rx, error, seen, unsure).await
                    else {
                        return;
                    };
                    camera = next;
                    zoom = show(&camera, &video).await;
                    shown_zoom.set(zoom);
                    continue;
                }
                // while resting (recognized or empty), skip full readback and matching until
                // something moves in the frame
                let was_resting = *seen.peek() == Some(true) || empty >= EMPTY_FRAMES;
                let mut skip_frame = false;
                if was_resting {
                    if let Some((ref mcanvas, ref mctx)) = motion_canvas
                        && let Some((vw, vh, curr)) = sample_motion(&video, zoom, mcanvas, mctx)
                    {
                        let zoom_bits = zoom.to_bits();
                        match last_motion {
                            Some((pw, ph, pz, ref prev))
                                if pw == vw
                                    && ph == vh
                                    && pz == zoom_bits
                                    && !has_moved(prev, &curr) =>
                            {
                                skip_frame = true;
                            }
                            prev => {
                                if prev.is_some() {
                                    // movement woke the camera up from resting on an empty frame
                                    empty = 0;
                                }
                                last_motion = Some((vw, vh, zoom_bits, curr));
                            }
                        }
                    }
                } else {
                    last_motion = None;
                }
                if !skip_frame
                    && let Some((picture, frame)) = capture(&video, zoom, &frame_canvas, &context)
                {
                    let video_size = (video.video_width() as f32, video.video_height() as f32);
                    if *size.peek() != Some(video_size) {
                        size.set(Some(video_size));
                    }
                    let mut guesses = lens.look(&picture, frame, GUESSES);
                    filter_guesses(&mut guesses);
                    let best = guesses.first();
                    let now_seen = best.map(|g| g.sure);
                    if *seen.peek() != now_seen {
                        seen.set(now_seen);
                        if now_seen == Some(true) {
                            track_camera("Match card", None);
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
                            // the same card: the list stays, until it becomes sure or another
                            // printing is sure
                            Some(first) if first.card_number == best.card_number => {
                                if best.sure
                                    && (!first.sure
                                        || first.illustration_idx != best.illustration_idx)
                                {
                                    shown.set(guesses);
                                }
                            }
                            _ if best.sure || steady.1 >= STEADY => {
                                shown.set(guesses);
                                if *added.peek() > 0 {
                                    added.set(0);
                                    last_added.write().clear();
                                }
                            }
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
    let retry_shared = shared.clone();
    use_drop(move || {
        let mut shared = shared.borrow_mut();
        shared.closed = true;
        if let Some(Ok(camera)) = shared.opened.take() {
            close_camera(&camera);
        }
        shared.notify();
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
        track_camera("Add card", None);
        if *last_added.peek() == guess.card_number {
            added += 1;
        } else {
            added.set(1);
            last_added.set(guess.card_number.clone());
        }
    };

    let seen = *seen.read();
    let shown = shown.read();
    let db_read = db.read();
    let deck_read = common_deck.read();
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
            let card_type = card.card_type(&db_read).unwrap_or(CardType::Main);
            (card, card_type)
        })
        .collect();
    // where the frame is, in percents of the view
    let frame = (*size.read()).map(|(w, h)| {
        let [x, y, fw, fh] = frame_in(w, h);
        [x / w, y / h, fw / w, fh / h].map(|v| v * 100.0)
    });
    let frame_style = frame.map(|[x, y, w, h]| {
        format!("left: {x:.2}%; top: {y:.2}%; width: {w:.2}%; height: {h:.2}%;")
    });
    // (all of the video is blurred until the frame is known)
    let blur_style = frame.map(around_frame);
    // (until then, the shape of the screen: see the style)
    let view_style = (*size.read()).map(|(w, h)| format!("--live-camera-ratio: {};", w / h));
    let lang = *PREVIEW_CARD_LANG.read();
    let added_count = *added.read();
    let noun = if added_count == 1 { "card" } else { "cards" };

    let error_msg = error.read();
    let has_error = !error_msg.is_empty();
    let is_unsure = *unsure.read();
    let (status_class, status_text) = match seen {
        Some(true) => ("is-found", "Matched"),
        Some(false) if is_unsure => ("is-maybe", "Shiny card? Tilt slightly"),
        Some(false) => ("is-maybe", "Hold steady…"),
        None => ("", "Align card in frame"),
    };

    rsx! {
        div { class: "live-camera",
            div {
                class: "live-camera-view",
                class: if has_error { "is-hidden" },
                style: view_style,
                video {
                    id: "live_camera_video",
                    // (its middle, as large as the video: the zoomed in video is the same
                    // shape, and the frame the same in it)
                    style: "transform: scale({shown_zoom});",
                    autoplay: true,
                    "playsinline": "true",
                    "muted": "true",
                }
                div { class: "live-camera-blur", style: blur_style }
                if let Some(style) = frame_style {
                    div {
                        class: "live-camera-frame",
                        class: if seen == Some(true) { "is-found" },
                        class: if seen == Some(false) { "is-maybe" },
                        style,
                    }
                    div { class: "live-camera-status {status_class}", "{status_text}" }
                }
            }
            div { class: "live-camera-cards",
                if has_error {
                    div { class: "live-camera-error",
                        p { class: "help is-danger mt-0", "{error_msg}" }
                        button {
                            r#type: "button",
                            class: "button is-small mt-2",
                            onclick: move |_| retry_shared.borrow_mut().close(),
                            span { class: "icon is-small",
                                i { class: "fa-solid fa-rotate-right" }
                            }
                            span { "Try again" }
                        }
                    }
                } else {
                    if shown.is_empty() {
                        CameraHelp {}
                    } else {
                        div { class: "live-camera-list",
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
                                    let in_deck = deck_read.card_amount(
                                        &guess.card_number,
                                        Some(guess.illustration_idx),
                                    );
                                    let guess = guess.clone();
                                    let details = Popup::CardDetails {
                                        card: card.clone(),
                                        card_type: *card_type,
                                        is_edit: true,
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
                                                    p { class: "live-camera-card-meta",
                                                        span { "{guess.card_number} {rarity}" }
                                                        if in_deck > 0 {
                                                            span { class: "tag is-rounded live-camera-in-deck",
                                                                "×{in_deck}"
                                                            }
                                                        }
                                                    }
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
                            p { class: "help is-success mt-2",
                                "Added {last_added} · {added_count} {noun} added."
                            }
                        } else {
                            p { class: "help mt-2",
                                "Tap a card to view details · stays on your device."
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
    use crate::sources::CommonDeck;

    fn guess(card_number: &str, illustration_idx: usize, score: f32, sure: bool) -> Guess {
        Guess {
            card_number: card_number.into(),
            illustration_idx,
            score,
            sure,
        }
    }

    #[test]
    fn frame_in_and_frame_in_video_keep_card_ratio_and_center() {
        for (w, h) in [(1280.0, 720.0), (720.0, 1280.0), (640.0, 480.0)] {
            let [x, y, fw, fh] = frame_in(w, h);
            assert!((fw / fh - CARD_RATIO).abs() < 1e-5);
            assert!((x + fw / 2.0 - w / 2.0).abs() < 1e-4);
            assert!((y + fh / 2.0 - h / 2.0).abs() < 1e-4);

            let [zx, zy, zfw, zfh] = frame_in_video(w, h, 2.0);
            assert!((zfw - fw / 2.0).abs() < 1e-4);
            assert!((zfh - fh / 2.0).abs() < 1e-4);
            assert!((zx + zfw / 2.0 - w / 2.0).abs() < 1e-4);
            assert!((zy + zfh / 2.0 - h / 2.0).abs() < 1e-4);
        }
    }

    #[test]
    fn filter_guesses_keeps_sure_card_above_shown_threshold() {
        // Freshly confirmed card after empty frames: score >= SHOWN (1.3), must not be dropped.
        let mut guesses = vec![
            guess("hBP01-001", 1, 1.54, true),
            guess("hBP01-001", 0, 1.70, false),
            guess("hBP01-002", 0, 1.95, false),
        ];
        filter_guesses(&mut guesses);
        assert_eq!(guesses.len(), 2);
        assert_eq!(guesses[0].card_number, "hBP01-001");
        assert!(guesses[0].sure);
        assert_eq!(guesses[1].illustration_idx, 0);

        // Unsure guesses above SHOWN are dropped completely.
        let mut unsure_far = vec![
            guess("hBP01-001", 0, 1.40, false),
            guess("hBP01-002", 0, 1.50, false),
        ];
        filter_guesses(&mut unsure_far);
        assert!(unsure_far.is_empty());

        // Unsure guesses below SHOWN keep only close alternatives also below SHOWN.
        let mut unsure_near = vec![
            guess("hBP01-001", 0, 0.90, false),
            guess("hBP01-002", 0, 1.15, false),
            guess("hBP01-003", 0, 1.35, false),
        ];
        filter_guesses(&mut unsure_near);
        assert_eq!(unsure_near.len(), 2);
    }

    #[test]
    fn has_moved_ignores_small_noise_and_catches_corner_card() {
        let base = [100u8; MOTION_LEN];
        assert!(!has_moved(&base, &base));

        // Mild sensor noise (+/- 2 luma) stays idle.
        let mut noisy = base;
        for (i, v) in noisy.iter_mut().enumerate() {
            *v = if i % 2 == 0 { 102 } else { 98 };
        }
        assert!(!has_moved(&base, &noisy));

        // Global brightness/scene change wakes up.
        let shifted = [108u8; MOTION_LEN];
        assert!(has_moved(&base, &shifted));

        // Single 4x4 corner block changes (e.g. small card entering corner) wakes up even though
        // global mean change is tiny (< 1 luma).
        let mut corner = base;
        for y in 0..4 {
            for x in 0..4 {
                corner[y * MOTION_W as usize + x] = 120;
            }
        }
        assert!(has_moved(&base, &corner));
    }

    #[test]
    fn add_card_preserves_deck_and_switches_to_pile_on_second_oshi() {
        let db: CardsDatabase =
            serde_json::from_str(include_str!("../testdata/csv_cards.json")).unwrap();
        let start = DeckOrPile::Deck(CommonDeck {
            name: Some("Camera Deck".into()),
            oshi: None,
            main_deck: vec![],
            cheer_deck: vec![],
        });
        let first_oshi =
            CommonCard::from_card_number_and_illustration_idx("hBP01-007".into(), 0, 1);
        let with_one = add_card(&start, first_oshi.clone(), &db);
        assert!(matches!(with_one, DeckOrPile::Deck(_)));
        assert_eq!(with_one.name().as_deref(), Some("Camera Deck"));

        let with_two = add_card(&with_one, first_oshi, &db);
        assert!(matches!(with_two, DeckOrPile::Pile(_)));
        assert_eq!(with_two.name().as_deref(), Some("Camera Deck"));
    }
}
