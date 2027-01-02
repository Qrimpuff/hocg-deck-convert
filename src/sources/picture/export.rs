//! Export of a deck as a picture to share: the cards with their number of copies.
//!
//! The picture can be read back by the import, so the cards are in rows with a label like "×3" at
//! the same place on each of them.

use dioxus::prelude::*;
use futures::StreamExt;
use futures::channel::oneshot;
use gloo::file::{Blob, ObjectUrl};
use serde::{Deserialize, Serialize};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement};

use super::or_load;
use crate::app_state::use_persisted;
use crate::components::deck_validation::DeckValidation;
use crate::sources::{CardsDatabase, CommonCard, DeckLike, DeckOrPile, ImageOptions};
use crate::tracker::TrackEvent;
use crate::{CardLanguage, EventType, PREVIEW_CARD_LANG, download_file, track_event};

/// The longest side of the picture: chat apps shrink larger ones, and the numbers of copies would be
/// harder to read.
const LARGEST: f64 = 2000.0;
/// (with fewer, the cards would be larger than their images are sharp)
const FEWEST_COLUMNS: usize = 5;
/// The cards are at least this wide when they fit, or else at least as wide as the second one. (When
/// they are smaller, the import mixes up some cards.)
const CARD_WIDTHS: [f64; 2] = [125.0, 98.0];

const MARGIN: f64 = 40.0;
const TITLE_HEIGHT: f64 = 104.0;
const HEADING_HEIGHT: f64 = 44.0;
/// Between two sections.
const SECTION_GAP: f64 = 28.0;
const FOOTER_HEIGHT: f64 = 64.0;

/// Between two cards, compared with their width.
const GAP: f64 = 0.09;
const CARD_RATIO: f64 = 560.0 / 400.0;
/// The height of a label, compared with its card, and at least in pixels.
const LABEL: f64 = 0.17;
const SMALLEST_LABEL: f64 = 28.0;
/// The frame around the oshi. The import finds a much larger card by its edges, and the ones of
/// some oshis can't be seen on the background.
const FRAME: f64 = 4.0;

const LABEL_BACKGROUND: &str = "#0a0c12";
const LABEL_TEXT: &str = "#ffffff";

/// (the Japanese fonts of each system, before the ones of other languages that would be used for
/// its characters)
const FONT: &str = "'Segoe UI', Roboto, 'Helvetica Neue', 'Hiragino Sans', 'Noto Sans JP', \
     'Yu Gothic UI', Meiryo, 'Noto Sans CJK JP', sans-serif";
/// The import reads this one well, and most systems have it or one like it.
const LABEL_FONT: &str = "Arial, Roboto, sans-serif";

const MADE_WITH: &str =
    "Made with hololive OCG Deck Converter: qrimpuff.github.io/hocg-deck-convert";
const CREDIT: &str = "Unofficial fan project, not affiliated with COVER Corp. © 2016 COVER Corp.";

/// How many card images are loaded at a time, and how long to wait for each (in milliseconds).
const LOADED_TOGETHER: usize = 8;
const IMAGE_TIMEOUT: u32 = 20000;

/// What is asked for the picture, along with its deck.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
struct Options {
    language: CardLanguage,
    shape: Shape,
    background: Background,
    cheers: bool,
}

/// The shape of the picture: as close to it as the number of cards allows.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
enum Shape {
    Square,
    Wide,
    Tall,
}

impl Shape {
    /// The height, compared with the width.
    fn ratio(self) -> f64 {
        match self {
            Shape::Square => 1.0,
            Shape::Wide => 9.0 / 16.0,
            Shape::Tall => 5.0 / 4.0,
        }
    }

    fn width(self) -> f64 {
        match self {
            Shape::Square | Shape::Tall => 1600.0,
            Shape::Wide => LARGEST,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
enum Background {
    Dark,
    Light,
}

struct Colors {
    background: &'static str,
    /// in place of an image
    no_image: &'static str,
    text: &'static str,
    faint_text: &'static str,
}

impl Background {
    fn colors(self) -> Colors {
        match self {
            Background::Dark => Colors {
                background: "#252a36",
                no_image: "#3d4557",
                text: "#ffffff",
                faint_text: "#aab2c5",
            },
            Background::Light => Colors {
                background: "#f1f3f8",
                no_image: "#d3d8e4",
                text: "#1b1f2a",
                faint_text: "#566075",
            },
        }
    }
}

/// Rows of cards.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Section {
    x: f64,
    /// the top of the first row
    y: f64,
    columns: usize,
    cards: usize,
}

/// Where everything is in the picture.
#[derive(Debug, Clone, PartialEq)]
struct Layout {
    width: f64,
    height: f64,
    card_width: f64,
    /// The oshi of a deck is larger, in the top left corner: how wide it is.
    oshi_width: Option<f64>,
    /// the left of the title, next to the oshi
    title_x: f64,
    cheers: Section,
    /// The first cards of the main deck are next to the oshi when there are no cheers.
    main_start: Section,
    main: Section,
}

impl Layout {
    /// For these numbers of different cards (only `main` ones for a card list). `None` when there
    /// are too many to be readable in a picture.
    fn new(shape: Shape, has_oshi: bool, cheers: usize, main: usize) -> Option<Self> {
        let layouts = |width, smallest| {
            (FEWEST_COLUMNS..)
                .map(move |columns| Self::with_columns(width, columns, has_oshi, cheers, main))
                .take_while(move |layout| layout.card_width >= smallest)
                .filter(|layout| layout.height <= LARGEST)
        };
        // how far it is from the shape, and a few cheers alone in a second row are not nice
        let score = |layout: &Self| {
            let ratio = layout.height / layout.width / shape.ratio();
            let cheer_rows = layout.cheers.cards.div_ceil(layout.cheers.columns);
            ratio.ln().abs() + 0.15 * cheer_rows.saturating_sub(1) as f64
        };
        let [large, small] = CARD_WIDTHS;
        [(shape.width(), large), (LARGEST, small)]
            .into_iter()
            .find_map(|(width, smallest)| {
                layouts(width, smallest)
                    .filter(|layout| layout.height <= width * shape.ratio() * 1.25)
                    .min_by(|a, b| score(a).total_cmp(&score(b)))
            })
            // too many cards for this shape
            .or_else(|| layouts(LARGEST, small).next())
    }

    fn with_columns(
        width: f64,
        columns: usize,
        has_oshi: bool,
        cheers: usize,
        main: usize,
    ) -> Self {
        let inside = width - MARGIN * 2.0;
        let section = |cards| Section {
            x: MARGIN,
            y: MARGIN + TITLE_HEIGHT + HEADING_HEIGHT,
            columns,
            cards,
        };
        let mut layout = Layout {
            width,
            height: 0.0,
            card_width: inside / (columns as f64 + GAP * (columns - 1) as f64),
            oshi_width: None,
            title_x: MARGIN,
            cheers: section(cheers),
            main_start: section(0),
            main: section(main),
        };
        if has_oshi {
            // as high as the title and a row of cards
            let oshi_height = TITLE_HEIGHT + HEADING_HEIGHT + layout.card_height();
            let oshi_width = (oshi_height / CARD_RATIO).round();
            layout.oshi_width = Some(oshi_width);
            layout.title_x += oshi_width + SECTION_GAP;

            let (step, step_y) = layout.steps();
            let room = layout.title_width() + step - layout.card_width;
            let beside = Section {
                x: layout.title_x,
                columns: ((room / step) as usize).max(1),
                ..layout.cheers
            };
            layout.cheers = beside;
            if cheers == 0 {
                layout.main_start = Section {
                    cards: main.min(beside.columns),
                    ..beside
                };
                layout.main.cards -= layout.main_start.cards;
            }
            layout.main.y += step_y;
        }
        if cheers > 0 {
            layout.main.y = layout.bottom(&layout.cheers) + SECTION_GAP / 2.0 + HEADING_HEIGHT;
        }
        layout.height = layout.bottom(&layout.main) + SECTION_GAP / 2.0 + FOOTER_HEIGHT;
        layout
    }

    fn title_width(&self) -> f64 {
        self.width - MARGIN - self.title_x
    }

    fn card_height(&self) -> f64 {
        (self.card_width * CARD_RATIO).round()
    }

    fn label_height(&self) -> f64 {
        (self.card_height() * LABEL).max(SMALLEST_LABEL).round()
    }

    /// From a card to the next one of its row, and of its column.
    fn steps(&self) -> (f64, f64) {
        let gap = self.card_width * GAP;
        // (half of the label is under the card)
        let under = self.label_height() / 2.0;
        (
            self.card_width + gap,
            self.card_height() + under + gap.max(8.0),
        )
    }

    /// Where another row could start.
    fn bottom(&self, section: &Section) -> f64 {
        section.y + self.steps().1 * section.cards.div_ceil(section.columns) as f64
    }

    /// The top left corner of each card of a section.
    fn cards(&self, section: Section) -> impl Iterator<Item = (f64, f64)> + use<> {
        let (x, y) = self.steps();
        (0..section.cards).map(move |i| {
            (
                (section.x + x * (i % section.columns) as f64).round(),
                (section.y + y * (i / section.columns) as f64).round(),
            )
        })
    }
}

/// Splits a text in lines that `fit`: at a space or next to a Japanese character when possible.
fn wrap(text: &str, fit: impl Fn(&str) -> bool) -> Vec<String> {
    let is_japanese = |c: char| c >= '\u{2e80}';
    // (never at the start of a line)
    let is_closing = |c: char| "、。，．・ー」』）】〉》！？".contains(c);
    let mut lines = vec![];
    let mut line = String::new();
    let mut can_split = None;
    for c in text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
    {
        let after_japanese = line.chars().last().is_some_and(is_japanese);
        if c == ' ' || (is_japanese(c) || after_japanese) && !is_closing(c) {
            can_split = Some(line.len()).filter(|&at| at > 0);
        }
        let before = line.len();
        line.push(c);
        if before > 0 && !fit(&line) && c != ' ' {
            let rest = line.split_off(can_split.take().unwrap_or(before));
            lines.push(line.trim_end().to_string());
            line = rest.trim_start().to_string();
        }
    }
    if !line.trim_end().is_empty() {
        lines.push(line.trim_end().to_string());
    }
    lines
}

/// The first of the `styles` (a size, and the most lines at this size) a text fits in, and its
/// lines. It is cut at the last one if it is still too long.
fn fit_text(
    text: &str,
    width: f64,
    styles: &[(f64, usize)],
    measure: impl Fn(&str, f64) -> f64,
) -> (f64, Vec<String>) {
    let mut fitted = (0.0, vec![]);
    for &(size, most) in styles {
        let fit = |line: &str| measure(line, size) <= width;
        let mut lines = wrap(text, fit);
        let is_cut = lines.len() > most;
        lines.truncate(most);
        if is_cut && let Some(last) = lines.last_mut() {
            while !last.is_empty() && !fit(&format!("{last}…")) {
                last.pop();
            }
            *last = format!("{}…", last.trim_end());
        }
        // about as much on each line, instead of a last one with a few characters
        let mut narrower = width;
        while !is_cut && lines.len() > 1 {
            narrower *= 0.95;
            let balanced = wrap(text, |line| measure(line, size) <= narrower);
            if balanced.len() > lines.len() {
                break;
            }
            lines = balanced;
        }
        fitted = (size, lines);
        if !is_cut {
            break;
        }
    }
    fitted
}

/// A card to draw.
#[derive(Debug, Clone, PartialEq)]
struct PlacedCard {
    x: f64,
    y: f64,
    width: f64,
    image_url: Option<String>,
    /// what is written when there is no image
    card_number: String,
    name: Option<String>,
    /// its number of copies, if it is written
    amount: Option<u32>,
}

/// All that is drawn, with nothing left to look up in the card database.
#[derive(Debug, Clone, PartialEq)]
struct Plan {
    layout: Layout,
    background: Background,
    title: String,
    headings: Vec<(f64, f64, String)>,
    cards: Vec<PlacedCard>,
}

/// The image of the same printing if it has one, even in the other language, or else the closest
/// one.
fn image_url(card: &CommonCard, language: CardLanguage, db: &CardsDatabase) -> Option<String> {
    card.image_path(db, language, ImageOptions::card_details())
        .or_else(|| card.image_path(db, language, ImageOptions::proxy_print()))
}

impl Plan {
    fn new(deck: &DeckOrPile, options: Options, db: &CardsDatabase) -> Result<Self, String> {
        let language = options.language;
        let mut deck = deck.clone();
        deck.merge();
        let (oshi, cheers, main, main_heading) = match &deck {
            DeckOrPile::Deck(deck) => (
                deck.oshi.as_slice(),
                if options.cheers {
                    &deck.cheer_deck[..]
                } else {
                    &[]
                },
                &deck.main_deck[..],
                "Main deck",
            ),
            DeckOrPile::Pile(pile) => (&[][..], &[][..], &pile.cards[..], "Cards"),
        };
        let different = oshi.len() + cheers.len() + main.len();
        let layout = Layout::new(options.shape, !oshi.is_empty(), cheers.len(), main.len())
            .ok_or_else(|| {
                format!(
                    "There are too many different cards for one picture ({different}). \
                     Try the Card list (CSV) export instead."
                )
            })?;

        let place = |card: &CommonCard, (x, y): (f64, f64), width: f64| PlacedCard {
            x,
            y,
            width,
            image_url: image_url(card, language, db),
            card_number: card.card_number.clone(),
            name: card.card_info(db).and_then(|info| {
                let name = &info.name;
                let (first, second) = match language {
                    CardLanguage::Japanese => (&name.japanese, &name.english),
                    CardLanguage::English => (&name.english, &name.japanese),
                };
                first.as_ref().or(second.as_ref()).cloned()
            }),
            amount: Some(card.amount),
        };
        let mut headings = vec![];
        let mut placed = vec![];
        if let (Some(oshi), Some(width)) = (oshi.first(), layout.oshi_width) {
            let mut oshi = place(oshi, (MARGIN, MARGIN), width);
            // (a deck has one oshi)
            oshi.amount = oshi.amount.filter(|&amount| amount != 1);
            placed.push(oshi);
        }
        let main_places = (layout.cards(layout.main_start)).chain(layout.cards(layout.main));
        for (heading, cards, places) in [
            (
                "Cheer deck",
                cheers,
                layout.cards(layout.cheers).collect::<Vec<_>>(),
            ),
            (main_heading, main, main_places.collect()),
        ] {
            let Some(&(x, y)) = places.first() else {
                continue;
            };
            let copies: u32 = cards.iter().map(|c| c.amount).sum();
            headings.push((x, y - HEADING_HEIGHT, format!("{heading} ({copies})")));
            placed.extend(
                (cards.iter().zip(places)).map(|(card, at)| place(card, at, layout.card_width)),
            );
        }
        Ok(Self {
            title: deck.required_deck_name(language, db),
            layout,
            background: options.background,
            headings,
            cards: placed,
        })
    }
}

/// The picture of a deck, and how many cards have no image in it: they don't have one, or it
/// couldn't be loaded.
struct Drawn {
    blob: web_sys::Blob,
    without_image: usize,
    not_loaded: usize,
}

const CANT_DRAW: &str = "The picture couldn't be made by this browser.";

async fn draw(plan: &Plan) -> Result<Drawn, String> {
    fn error<T>(_: T) -> String {
        CANT_DRAW.into()
    }
    let canvas: HtmlCanvasElement = (web_sys::window().and_then(|w| w.document()))
        .ok_or(CANT_DRAW)?
        .create_element("canvas")
        .map_err(error)?
        .dyn_into()
        .map_err(error)?;
    canvas.set_width(plan.layout.width as u32);
    canvas.set_height(plan.layout.height.ceil() as u32);
    let drawn = draw_on(&canvas, plan).await;
    // (gives its memory back now on iPhones)
    canvas.set_width(0);
    drawn.map_err(error)
}

async fn draw_on(canvas: &HtmlCanvasElement, plan: &Plan) -> Result<Drawn, JsValue> {
    let layout = &plan.layout;
    let colors = plan.background.colors();
    let context: CanvasRenderingContext2d =
        canvas.get_context("2d")?.ok_or(CANT_DRAW)?.dyn_into()?;
    let _ = js_sys::Reflect::set(&context, &"imageSmoothingQuality".into(), &"high".into());
    context.set_fill_style_str(colors.background);
    context.fill_rect(0.0, 0.0, layout.width, layout.height.ceil());

    let styles = [(56.0, 1), (46.0, 1), (36.0, 2)];
    let (size, lines) = fit_text(&plan.title, layout.title_width(), &styles, |text, size| {
        measure(&context, text, &font("bold", size))
    });
    context.set_fill_style_str(colors.text);
    context.set_font(&font("bold", size));
    context.set_text_baseline("top");
    for (i, line) in lines.iter().enumerate() {
        context.fill_text(line, layout.title_x, MARGIN + size * 1.2 * i as f64)?;
    }

    context.set_fill_style_str(colors.faint_text);
    context.set_font(&font("600", 26.0));
    for (x, y, heading) in &plan.headings {
        context.fill_text(heading, *x, *y)?;
    }

    context.set_font(&font("normal", 18.0));
    context.set_text_baseline("bottom");
    let bottom = layout.height - 24.0;
    context.fill_text(CREDIT, MARGIN, bottom)?;
    context.set_text_align("right");
    context.fill_text(MADE_WITH, layout.width - MARGIN, bottom)?;

    // drawn as they are loaded: all the images of a large list are too much memory for some phones
    let (mut without_image, mut not_loaded) = (0, 0);
    let mut images = futures::stream::iter(&plan.cards)
        .map(|card| async move {
            match &card.image_url {
                Some(url) => (card, load_image(url).await),
                None => (card, None),
            }
        })
        .buffer_unordered(LOADED_TOGETHER);
    while let Some((card, image)) = images.next().await {
        draw_card(&context, layout, &colors, card, image.as_ref())?;
        match image {
            Some(image) => image.close(),
            None if card.image_url.is_some() => not_loaded += 1,
            None => without_image += 1,
        }
    }

    let (sender, blob) = oneshot::channel();
    let done = wasm_bindgen::closure::Closure::once(move |blob: Option<web_sys::Blob>| {
        let _ = sender.send(blob);
    });
    canvas.to_blob(done.as_ref().unchecked_ref())?;
    let blob = blob.await.ok().flatten().ok_or(CANT_DRAW)?;
    Ok(Drawn {
        blob,
        without_image,
        not_loaded,
    })
}

fn font(weight: &str, size: f64) -> String {
    format!("{weight} {size}px {FONT}")
}

fn measure(context: &CanvasRenderingContext2d, text: &str, font: &str) -> f64 {
    context.set_font(font);
    context.measure_text(text).map_or(0.0, |m| m.width())
}

/// Decoded from its bytes: an image loaded from another site by its address would forbid to get the
/// picture out of the canvas.
async fn load_image(url: &str) -> Option<web_sys::ImageBitmap> {
    let bytes = or_load(None, url.to_string(), IMAGE_TIMEOUT, |bytes| {
        Some(bytes.to_vec())
    })
    .await?;
    let blob = Blob::new_with_options(&bytes[..], Some("image/webp"));
    let promise = web_sys::window()?
        .create_image_bitmap_with_blob(blob.as_ref())
        .ok()?;
    JsFuture::from(promise).await.ok()?.dyn_into().ok()
}

fn draw_card(
    context: &CanvasRenderingContext2d,
    layout: &Layout,
    colors: &Colors,
    card: &PlacedCard,
    image: Option<&web_sys::ImageBitmap>,
) -> Result<(), JsValue> {
    let (x, y) = (card.x, card.y);
    let (width, height) = (card.width, (card.width * CARD_RATIO).round());
    let corner = width * 0.049;
    if width > layout.card_width {
        context.set_fill_style_str(colors.faint_text);
        context.begin_path();
        context.round_rect_with_f64(
            x - FRAME,
            y - FRAME,
            width + FRAME * 2.0,
            height + FRAME * 2.0,
            corner + FRAME,
        )?;
        context.fill();
    }
    context.save();
    context.begin_path();
    context.round_rect_with_f64(x, y, width, height, corner)?;
    context.clip();
    if let Some(image) = image {
        context.draw_image_with_image_bitmap_and_dw_and_dh(image, x, y, width, height)?;
    } else {
        context.set_fill_style_str(colors.no_image);
        context.fill_rect(x, y, width, height);
        context.set_text_align("center");
        context.set_text_baseline("top");
        let middle = x + width / 2.0;
        let inside = width * 0.9;
        context.set_fill_style_str(colors.text);
        let size = width * 0.14;
        let measured = measure(context, &card.card_number, &font("bold", size));
        let size = size * (inside / measured.max(1.0)).min(1.0);
        context.set_font(&font("bold", size));
        context.fill_text(&card.card_number, middle, y + height * 0.22)?;
        if let Some(name) = &card.name {
            let (size, lines) = fit_text(name, inside, &[(width * 0.11, 3)], |text, size| {
                measure(context, text, &font("normal", size))
            });
            context.set_font(&font("normal", size));
            for (i, line) in lines.iter().enumerate() {
                let y = y + height * 0.38 + size * 1.25 * i as f64;
                context.fill_text(line, middle, y)?;
            }
        }
    }
    context.restore();

    let card_height = height;
    if let Some(amount) = card.amount {
        let label = format!("×{amount}");
        let height = layout.label_height();
        let font = format!("bold {}px {LABEL_FONT}", height * 0.84);
        let width = measure(context, &label, &font) + height * 0.6;
        let middle = x + card.width / 2.0;
        let y = y + card_height - height / 2.0;
        context.set_fill_style_str(LABEL_BACKGROUND);
        context.begin_path();
        context.round_rect_with_f64(middle - width / 2.0, y, width, height, height * 0.3)?;
        context.fill();
        context.set_fill_style_str(LABEL_TEXT);
        context.set_text_align("center");
        // (the digits are in the middle whatever the font: they have about 0.72 of its size)
        context.set_text_baseline("alphabetic");
        context.fill_text(&label, middle, y + height * (0.5 + 0.84 * 0.36))?;
    }
    Ok(())
}

/// A picture that was made, and what it was made for.
#[derive(Clone)]
struct DeckPicture {
    deck: DeckOrPile,
    options: Options,
    blob: web_sys::Blob,
    /// (it is freed with the last copy of this)
    url: ObjectUrl,
    file_name: String,
    without_image: usize,
    not_loaded: usize,
}

impl DeckPicture {
    fn share_data(&self) -> Option<web_sys::ShareData> {
        let options = web_sys::FilePropertyBag::new();
        options.set_type("image/png");
        let parts = js_sys::Array::of1(&self.blob);
        let file =
            web_sys::File::new_with_blob_sequence_and_options(&parts, &self.file_name, &options)
                .ok()?;
        let data = web_sys::ShareData::new();
        data.set_files(&js_sys::Array::of1(&file));
        Some(data)
    }

    /// Whether the browser can send it to another app.
    fn can_share(&self) -> bool {
        let navigator = gloo::utils::window().navigator();
        // (not in all browsers, nor without HTTPS)
        js_sys::Reflect::has(&navigator, &"canShare".into()).unwrap_or(false)
            && (self.share_data()).is_some_and(|data| navigator.can_share_with_data(&data))
    }

    async fn share(&self) -> Result<(), String> {
        let data = self.share_data().ok_or(CANT_SHARE)?;
        let shared = gloo::utils::window().navigator().share_with_data(&data);
        match JsFuture::from(shared).await {
            Ok(_) => Ok(()),
            // the user changed their mind
            Err(e) if js_sys::Error::from(e.clone()).name() == "AbortError" => Ok(()),
            Err(_) => Err(CANT_SHARE.into()),
        }
    }

    async fn copy(&self) -> Result<(), String> {
        let clipboard = gloo::utils::window().navigator().clipboard();
        // (not without HTTPS)
        if clipboard.is_undefined() {
            return Err(CANT_COPY.into());
        }
        let content = js_sys::Object::new();
        let blob = js_sys::Promise::resolve(&self.blob);
        let _ = js_sys::Reflect::set(&content, &"image/png".into(), &blob);
        let item = web_sys::ClipboardItem::new_with_record_from_str_to_blob_promise(&content)
            .map_err(|_| CANT_COPY)?;
        JsFuture::from(clipboard.write(&js_sys::Array::of1(&item)))
            .await
            .map_err(|_| CANT_COPY)?;
        Ok(())
    }
}

const CANT_SHARE: &str = "The picture couldn't be shared. Try to download it instead.";
const CANT_COPY: &str = "This browser can't copy the picture. Try to download it instead.";

/// What is told of the cards without an image in the picture.
fn image_warnings(without_image: usize, not_loaded: usize) -> Vec<String> {
    let cards = |n: usize| match n {
        1 => "1 card".to_string(),
        n => format!("{n} cards"),
    };
    let mut warnings = vec![];
    if not_loaded > 0 {
        warnings.push(format!(
            "The image of {} couldn't be loaded, so only the card number is shown. Check your \
             connection, then try again.",
            cards(not_loaded)
        ));
    }
    if without_image > 0 {
        warnings.push(format!(
            "There is no image for {}, so only the card number is shown.",
            cards(without_image)
        ));
    }
    warnings
}

#[component]
pub fn Export(common_deck: Signal<DeckOrPile>, db: Signal<CardsDatabase>) -> Element {
    #[derive(Clone, Copy, Serialize)]
    enum ExportKind {
        Create,
        Download,
        Copy,
        Share,
    }
    #[derive(Serialize)]
    struct EventData {
        format: &'static str,
        export_kind: ExportKind,
        #[serde(flatten)]
        options: Options,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    }
    impl TrackEvent for EventData {}

    let card_lang = PREVIEW_CARD_LANG.signal();
    let mut shape = use_persisted(Some("picture_export.shape".into()), || Shape::Square);
    let mut background = use_persisted(Some("picture_export.background".into()), || {
        Background::Dark
    });
    let mut include_cheers = use_persisted(Some("picture_export.include_cheers".into()), || true);
    let options = use_memo(move || Options {
        language: *card_lang.read(),
        shape: *shape.read(),
        background: *background.read(),
        cheers: *include_cheers.read(),
    });
    let mut picture = use_signal(|| Option::<DeckPicture>::None);
    let mut loading = use_signal(|| false);
    let mut copied = use_signal(|| false);
    let mut deck_error = use_signal(String::new);

    let track = move |export_kind, options, error| {
        track_event(
            EventType::Export("Picture".into()),
            EventData {
                format: "Picture",
                export_kind,
                options,
                error,
            },
        );
    };

    let create_picture = move |_| async move {
        *loading.write() = true;
        *deck_error.write() = String::new();
        *picture.write() = None;

        let deck = common_deck.read().clone();
        let options = *options.read();
        let plan = Plan::new(&deck, options, &db.read());
        let file_name = format!("{}.png", deck.file_name(&db.read()));
        let drawn = match plan {
            Ok(plan) => draw(&plan).await,
            Err(e) => Err(e),
        };
        track(ExportKind::Create, options, drawn.as_ref().err().cloned());
        match drawn {
            Ok(drawn) => {
                *picture.write() = Some(DeckPicture {
                    deck,
                    options,
                    url: ObjectUrl::from(Blob::from(drawn.blob.clone())),
                    blob: drawn.blob,
                    file_name,
                    without_image: drawn.without_image,
                    not_loaded: drawn.not_loaded,
                });
            }
            Err(e) => *deck_error.write() = e,
        }

        *loading.write() = false;
    };

    let download = move |_| {
        if let Some(picture) = &*picture.peek() {
            download_file(&picture.file_name, Blob::from(picture.blob.clone()));
            track(ExportKind::Download, picture.options, None);
        }
    };
    let copy = move |_| async move {
        let Some(picture) = picture.peek().clone() else {
            return;
        };
        let result = picture.copy().await;
        track(
            ExportKind::Copy,
            picture.options,
            result.as_ref().err().cloned(),
        );
        *deck_error.write() = result.as_ref().err().cloned().unwrap_or_default();
        if result.is_ok() {
            *copied.write() = true;
            gloo::timers::future::TimeoutFuture::new(2000).await;
            *copied.write() = false;
        }
    };
    let share = move |_| async move {
        let Some(picture) = picture.peek().clone() else {
            return;
        };
        let result = picture.share().await;
        track(
            ExportKind::Share,
            picture.options,
            result.as_ref().err().cloned(),
        );
        *deck_error.write() = result.err().unwrap_or_default();
    };

    // (not the one of the deck before it was changed)
    let current = (picture.read().clone())
        .filter(|p| p.options == *options.read() && p.deck == *common_deck.read());

    let has_cheers =
        matches!(&*common_deck.read(), DeckOrPile::Deck(deck) if !deck.cheer_deck.is_empty());

    rsx! {
        DeckValidation {
            deck_check: true,
            proxy_check: false,
            allow_unreleased: true,
            allow_pile: true,
            card_lang,
            db,
            common_deck,
        }

        div { class: "block",
            div { class: "grid is-col-min-8",
                // Card language
                div { class: "cell",
                    label { "for": "picture_card_language", class: "label", "Card language" }
                    div { class: "control",
                        div { class: "select",
                            select {
                                id: "picture_card_language",
                                disabled: *loading.read(),
                                oninput: move |ev| {
                                    *PREVIEW_CARD_LANG.write() = match ev.value().as_str() {
                                        "en" => CardLanguage::English,
                                        _ => CardLanguage::Japanese,
                                    };
                                },
                                option {
                                    selected: *card_lang.read() == CardLanguage::English,
                                    value: "en",
                                    "English"
                                }
                                option {
                                    selected: *card_lang.read() == CardLanguage::Japanese,
                                    value: "jp",
                                    "Japanese"
                                }
                            }
                        }
                    }
                }
                // Shape
                div { class: "cell",
                    label { "for": "picture_shape", class: "label", "Shape" }
                    div { class: "control",
                        div { class: "select",
                            select {
                                id: "picture_shape",
                                disabled: *loading.read(),
                                oninput: move |ev| {
                                    *shape.write() = match ev.value().as_str() {
                                        "wide" => Shape::Wide,
                                        "tall" => Shape::Tall,
                                        _ => Shape::Square,
                                    };
                                },
                                option {
                                    selected: *shape.read() == Shape::Square,
                                    value: "square",
                                    "Square"
                                }
                                option {
                                    selected: *shape.read() == Shape::Wide,
                                    value: "wide",
                                    "Wide"
                                }
                                option {
                                    selected: *shape.read() == Shape::Tall,
                                    value: "tall",
                                    "Tall"
                                }
                            }
                        }
                    }
                }
                // Background
                div { class: "cell",
                    label { "for": "picture_background", class: "label", "Background" }
                    div { class: "control",
                        div { class: "select",
                            select {
                                id: "picture_background",
                                disabled: *loading.read(),
                                oninput: move |ev| {
                                    *background.write() = match ev.value().as_str() {
                                        "light" => Background::Light,
                                        _ => Background::Dark,
                                    };
                                },
                                option {
                                    selected: *background.read() == Background::Dark,
                                    value: "dark",
                                    "Dark"
                                }
                                option {
                                    selected: *background.read() == Background::Light,
                                    value: "light",
                                    "Light"
                                }
                            }
                        }
                    }
                }
            }
        }

        if has_cheers {
            div { class: "field",
                div { class: "control",
                    label { "for": "picture_include_cheers", class: "checkbox",
                        input {
                            id: "picture_include_cheers",
                            r#type: "checkbox",
                            disabled: *loading.read(),
                            checked: *include_cheers.read(),
                            onchange: move |ev| *include_cheers.write() = ev.checked(),
                        }
                        " Include the cheer deck"
                    }
                }
                if !*include_cheers.read() {
                    p { class: "help",
                        "A deck imported from this picture will have no cheer cards."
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
                    disabled: common_deck.read().is_empty() || db.read().is_empty() || *loading.read(),
                    onclick: create_picture,
                    span { class: "icon",
                        i { class: "fa-solid fa-image" }
                    }
                    span { "Create picture" }
                }
            }
        }

        if let Some(picture) = current {
            div { class: "field is-grouped is-grouped-multiline",
                p { class: "control",
                    button {
                        r#type: "button",
                        class: "button",
                        onclick: download,
                        span { class: "icon",
                            i { class: "fa-solid fa-download" }
                        }
                        span { "Download" }
                    }
                }
                p { class: "control",
                    button {
                        r#type: "button",
                        class: "button",
                        onclick: copy,
                        span { class: "icon",
                            i { class: "fa-solid fa-copy" }
                        }
                        span { "Copy" }
                    }
                }
                if picture.can_share() {
                    p { class: "control",
                        button {
                            r#type: "button",
                            class: "button",
                            onclick: share,
                            span { class: "icon",
                                i { class: "fa-solid fa-share-nodes" }
                            }
                            span { "Share" }
                        }
                    }
                }
            }
            if *copied.read() {
                p { class: "help is-success", "Copied to clipboard" }
            }
            for warning in image_warnings(picture.without_image, picture.not_loaded) {
                p { class: "help is-warning", "{warning}" }
            }
            img {
                class: "deck-picture mt-3",
                src: "{&*picture.url}",
                alt: "Picture of the deck",
            }
        }
        p { class: "help is-danger", "{deck_error}" }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::{CommonDeck, PileOfCards};

    fn fixture_db() -> CardsDatabase {
        serde_json::from_str(include_str!("../testdata/csv_cards.json")).unwrap()
    }

    /// Each character is as wide as high.
    fn square(text: &str, size: f64) -> f64 {
        text.chars().count() as f64 * size
    }

    /// The areas of all the cards, with their labels: left, top, right, bottom.
    fn cards(layout: &Layout) -> Vec<[f64; 4]> {
        let label = layout.label_height() / 2.0;
        let oshi = layout.oshi_width.map(|width| {
            let height = (width * CARD_RATIO).round();
            [MARGIN, MARGIN, MARGIN + width, MARGIN + height + label]
        });
        let sections = [layout.cheers, layout.main_start, layout.main];
        let others = (sections.into_iter())
            .flat_map(|section| layout.cards(section))
            .map(|(x, y)| {
                let bottom = y + layout.card_height() + label;
                [x, y, x + layout.card_width, bottom]
            });
        oshi.into_iter().chain(others).collect()
    }

    /// (by more than what is rounded)
    fn overlap(a: &[f64; 4], b: &[f64; 4]) -> bool {
        a[0] + 1.0 < b[2] && b[0] + 1.0 < a[2] && a[1] + 1.0 < b[3] && b[1] + 1.0 < a[3]
    }

    const SHAPES: [Shape; 3] = [Shape::Square, Shape::Wide, Shape::Tall];

    #[test]
    fn nothing_overlaps_or_is_cut() {
        let numbers = [
            (true, 1, 1),
            (true, 2, 20),
            (true, 6, 30),
            (true, 12, 50),
            (true, 0, 50),
            (true, 0, 3),
            (true, 0, 0),
            (true, 3, 0),
            (false, 3, 0),
            (false, 3, 20),
            (false, 0, 1),
            (false, 0, 40),
            (false, 0, 150),
            (false, 0, 180),
        ];
        for (shape, (has_oshi, cheers, main)) in
            (SHAPES.into_iter()).flat_map(|shape| numbers.map(|n| (shape, n)))
        {
            let layout = Layout::new(shape, has_oshi, cheers, main).unwrap();
            let name = format!("{has_oshi} {cheers} {main}: {layout:?}");
            assert!(
                layout.height <= LARGEST && layout.width <= LARGEST,
                "{name}"
            );
            let title = [
                layout.title_x,
                MARGIN,
                layout.title_x + layout.title_width(),
                MARGIN + TITLE_HEIGHT,
            ];
            let main_first = [layout.main_start, layout.main]
                .into_iter()
                .find(|s| s.cards > 0);
            let headings = (Some(layout.cheers).filter(|s| s.cards > 0).into_iter())
                .chain(main_first)
                .map(|s| [s.x, s.y - HEADING_HEIGHT, s.x + 260.0, s.y]);
            let areas: Vec<_> = (cards(&layout).into_iter())
                .chain([title])
                .chain(headings)
                .collect();
            assert!(areas.len() > has_oshi as usize + cheers + main);
            for (i, area) in areas.iter().enumerate() {
                assert!(area[0] >= MARGIN && area[1] >= MARGIN, "{name}");
                assert!(area[2] <= layout.width - MARGIN + 1.0, "{name}");
                assert!(area[3] <= layout.height - FOOTER_HEIGHT, "{name}");
                for other in &areas[..i] {
                    assert!(!overlap(area, other), "{name}: {area:?} {other:?}");
                }
            }
        }
    }

    #[test]
    fn decks_are_close_to_the_shape() {
        for shape in SHAPES {
            for (cheers, main) in [(1, 14), (2, 18), (3, 22), (6, 25), (0, 20), (4, 30)] {
                let layout = Layout::new(shape, true, cheers, main).unwrap();
                let ratio = layout.height / layout.width / shape.ratio();
                assert!(
                    (0.8..1.25).contains(&ratio),
                    "{shape:?} {cheers} {main}: {ratio} {layout:?}"
                );
            }
        }
    }

    #[test]
    fn cheers_use_the_width() {
        for shape in SHAPES {
            let layout = Layout::new(shape, true, 20, 25).unwrap();
            let right = (layout.cards(layout.cheers)).map(|(x, _)| x + layout.card_width);
            let right = right.fold(0.0, f64::max);
            // (not enough room for another one)
            assert!(right + layout.steps().0 > layout.width - MARGIN);
        }
    }

    #[test]
    fn oshi_is_larger() {
        for (cheers, main) in [(2, 20), (3, 25), (6, 50), (0, 25)] {
            let layout = Layout::new(Shape::Square, true, cheers, main).unwrap();
            assert!(layout.oshi_width.unwrap() > layout.card_width * 1.5);
        }
    }

    #[test]
    fn size_follows_number_of_cards() {
        // a usual deck has large cards
        for shape in SHAPES {
            let deck = Layout::new(shape, true, 3, 22).unwrap();
            assert!(deck.card_width > 140.0, "{deck:?}");
            assert_eq!(deck.width, shape.width());
            let pile = Layout::new(shape, false, 0, 180).unwrap();
            assert_eq!(pile.width, LARGEST);
            assert_eq!(Layout::new(shape, false, 0, 1000), None);
        }
    }

    #[test]
    fn long_names_are_split_or_cut() {
        let styles = [(20.0, 1), (10.0, 2)];
        let fit = |text| fit_text(text, 100.0, &styles, square);
        assert_eq!(fit("Deck"), (20.0, vec!["Deck".to_string()]));
        assert_eq!(
            fit("Azki  white deck"),
            (10.0, vec!["Azki white".to_string(), "deck".to_string()])
        );
        // without spaces
        assert_eq!(
            fit("青単ホロライブ大好きデッキ"),
            (
                10.0,
                vec!["青単ホロライブ".to_string(), "大好きデッキ".to_string()]
            )
        );
        assert_eq!(
            fit("abcdefghijklmnopqrstuvwxyz"),
            (
                10.0,
                vec!["abcdefghij".to_string(), "klmnopqrs…".to_string()]
            )
        );
        assert_eq!(fit("").1, Vec::<String>::new());
    }

    #[test]
    fn closing_marks_do_not_start_a_line() {
        let lines = wrap("ホロライブ「大好き」", |line| {
            square(line, 1.0) <= 9.0
        });
        assert_eq!(lines, ["ホロライブ「大好", "き」"]);
    }

    fn options(language: CardLanguage) -> Options {
        Options {
            language,
            shape: Shape::Square,
            background: Background::Dark,
            cheers: true,
        }
    }

    #[test]
    fn plans_a_deck() {
        let db = fixture_db();
        let deck = DeckOrPile::Deck(CommonDeck {
            name: None,
            oshi: Some(CommonCard::from_card_number("hBP01-007".into(), 1, &db)),
            main_deck: vec![
                CommonCard::from_card_number("hBP01-081".into(), 3, &db),
                CommonCard::from_card_number("hBP01-081".into(), 1, &db),
                CommonCard::from_card_number("hXX99-999".into(), 2, &db),
            ],
            cheer_deck: vec![CommonCard::from_card_number("hY01-001".into(), 20, &db)],
        });
        let plan = Plan::new(&deck, options(CardLanguage::English), &db).unwrap();
        assert_eq!(plan.title, "Custom deck - Hoshimachi Suisei");
        let headings: Vec<_> = plan.headings.iter().map(|h| h.2.as_str()).collect();
        assert_eq!(headings, ["Cheer deck (20)", "Main deck (6)"]);
        let cards: Vec<_> = (plan.cards.iter())
            .map(|c| (c.card_number.as_str(), c.amount, c.image_url.is_some()))
            .collect();
        assert_eq!(
            cards,
            [
                ("hBP01-007", None, true),
                ("hY01-001", Some(20), true),
                ("hBP01-081", Some(4), true),
                // unknown cards are kept, without an image
                ("hXX99-999", Some(2), false),
            ]
        );

        let no_cheers = Options {
            cheers: false,
            ..options(CardLanguage::English)
        };
        let plan = Plan::new(&deck, no_cheers, &db).unwrap();
        assert_eq!(plan.headings.len(), 1);
        assert_eq!(plan.headings[0].2, "Main deck (6)");
        assert_eq!(plan.cards.len(), 3);
    }

    #[test]
    fn piles_too_large_are_refused() {
        let db = fixture_db();
        let pile = |cards: u32| {
            DeckOrPile::Pile(PileOfCards {
                name: None,
                cards: (0..cards)
                    .map(|i| CommonCard::from_card_number(format!("hXX99-{i:03}"), 1, &db))
                    .collect(),
            })
        };
        let plan = Plan::new(&pile(150), options(CardLanguage::Japanese), &db).unwrap();
        assert_eq!(plan.headings[0].2, "Cards (150)");
        let error = Plan::new(&pile(900), options(CardLanguage::Japanese), &db).unwrap_err();
        assert!(error.contains("(900)"), "{error}");
    }
}
