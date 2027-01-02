use std::collections::BTreeMap;

use dioxus::prelude::*;
use hocg_fan_sim_assets_model::{self as hocg, CardsDatabase};
use itertools::Itertools;
use serde::Serialize;

use crate::{
    CardLanguage, CardType,
    components::{
        card::{CardImageSource, CardImg},
        card_details::color_label,
        modal_popup::{Popup, show_popup},
    },
    tracker::{EventType, TrackEvent, track_event},
};

use super::{
    CommonCard, CommonDeck, DeckLike, DeckOrPile, ImageOptions, MergeCommonCards,
    cheer_coverage::CheerCoverageSection,
};

/// Cards in a starting hand. (comprehensive rules 1.10.0, 6.2.1.6)
const HAND_SIZE: u32 = 7;
/// A player without a Debut after this many mandatory redraws loses the game. (6.2.1.9.1)
const MAX_MANDATORY_REDRAWS: u32 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct LevelCount {
    cards: u32,
    /// how many of these cards are Buzz
    buzz: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct ColorCount {
    holomem: u32,
    cheers: u32,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct DeckStats {
    /// cards in the main deck, with the unknown ones
    main_deck: u32,
    levels: BTreeMap<hocg::BloomLevel, LevelCount>,
    supports: u32,
    /// how many of the supports are LIMITED
    limited: u32,
    /// main deck cards that are not in the database, or of no known type
    unknown: u32,
    /// holomem and cheers by color. A card of several colors counts in each of them
    colors: BTreeMap<hocg::Color, ColorCount>,
    /// holomem that count in several colors
    multicolor: u32,
}

impl DeckStats {
    fn new(deck: &CommonDeck, db: &CardsDatabase) -> Self {
        let mut stats = DeckStats::default();

        for card in main_deck_cards(deck, db) {
            stats.main_deck += card.amount;

            let Some(info) = card.card_info(db) else {
                stats.unknown += card.amount;
                continue;
            };
            match (info.card_type, info.bloom_level) {
                (hocg::CardType::HoloMember, Some(level)) => {
                    let count = stats.levels.entry(level).or_default();
                    count.cards += card.amount;
                    if info.buzz {
                        count.buzz += card.amount;
                    }
                }
                (hocg::CardType::Support(_), _) => {
                    stats.supports += card.amount;
                    if info.limited {
                        stats.limited += card.amount;
                    }
                }
                _ => stats.unknown += card.amount,
            }
            if info.card_type == hocg::CardType::HoloMember {
                for color in info.colors.iter().unique() {
                    stats.colors.entry(*color).or_default().holomem += card.amount;
                }
                if info.colors.iter().unique().count() > 1 {
                    stats.multicolor += card.amount;
                }
            }
        }

        for card in &deck.cheer_deck {
            let colors = card.card_info(db).map(|info| info.colors.as_slice());
            for color in colors.unwrap_or_default().iter().unique() {
                stats.colors.entry(*color).or_default().cheers += card.amount;
            }
        }

        stats
    }

    fn level(&self, level: hocg::BloomLevel) -> LevelCount {
        self.levels.get(&level).copied().unwrap_or_default()
    }

    /// Chance that a starting hand has no Debut, or `None` when the deck is too small for a hand.
    /// Only Debuts can start in the center position: Spots can't. (6.2.1.10.1)
    fn no_debut_chance(&self) -> Option<f64> {
        let debuts = self.level(hocg::BloomLevel::Debut).cards;
        (self.main_deck >= HAND_SIZE)
            .then(|| chance_of_exactly(0, self.main_deck, debuts, HAND_SIZE))
    }

    /// Chance that a starting hand has `count` Debuts or more, in a deck with enough cards.
    fn debuts_chance(&self, count: u32) -> f64 {
        let debuts = self.level(hocg::BloomLevel::Debut).cards;
        let fewer = (0..count)
            .map(|fewer| chance_of_exactly(fewer, self.main_deck, debuts, HAND_SIZE))
            .sum::<f64>();
        (1.0 - fewer).clamp(0.0, 1.0)
    }

    /// Chance that a starting hand has any of these cards, and a Debut to start with.
    fn any_card_chance(&self, cards: &[PickedCard]) -> f64 {
        let debuts = self.level(hocg::BloomLevel::Debut).cards;
        let copies = cards.iter().map(|card| card.copies).sum::<u32>();
        let debut_copies = cards
            .iter()
            .filter(|card| card.is_debut)
            .map(|card| card.copies)
            .sum::<u32>();
        let none_of = |cards| chance_of_exactly(0, self.main_deck, cards, HAND_SIZE);
        let chance =
            1.0 - none_of(copies) - none_of(debuts) + none_of(copies + debuts - debut_copies);
        chance.clamp(0.0, 1.0)
    }

    /// Chance that a starting hand has all of these cards, and a Debut to start with.
    fn all_cards_chance(&self, cards: &[PickedCard]) -> f64 {
        let debuts = self.level(hocg::BloomLevel::Debut).cards;
        let needed = cards.iter().map(|card| (card.copies, 1)).collect_vec();
        let others = self.main_deck - cards.iter().map(|card| card.copies).sum::<u32>();
        let mut hands = draws_with(&needed, others, HAND_SIZE);
        if !cards.iter().any(|card| card.is_debut) {
            hands -= draws_with(&needed, others - debuts, HAND_SIZE);
        }
        (hands / combinations(self.main_deck, HAND_SIZE)).clamp(0.0, 1.0)
    }
}

/// A card of the main deck, with all its printings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PickedCard {
    copies: u32,
    is_debut: bool,
}

/// The different cards of the main deck, with the copies of all their printings.
pub(super) fn cards_by_number(deck: &CommonDeck, db: &CardsDatabase) -> Vec<CommonCard> {
    main_deck_cards(deck, db)
        .cloned()
        .collect_vec()
        .merge_without_rarity()
}

/// Cards of the main deck. Oshi and cheers are never drawn, wherever they were imported.
fn main_deck_cards<'a>(
    deck: &'a CommonDeck,
    db: &'a CardsDatabase,
) -> impl Iterator<Item = &'a CommonCard> {
    deck.main_deck
        .iter()
        .filter(|card| matches!(card.card_type(db), Some(CardType::Main) | None))
}

/// Whether the card can start in the center position.
fn is_debut(card: &CommonCard, db: &CardsDatabase) -> bool {
    card.card_info(db).is_some_and(|info| {
        info.card_type == hocg::CardType::HoloMember
            && info.bloom_level == Some(hocg::BloomLevel::Debut)
    })
}

/// Ways to pick `picked` of the `total` cards.
pub(super) fn combinations(total: u32, picked: u32) -> f64 {
    (0..picked)
        .map(|i| f64::from(total.saturating_sub(i)) / f64::from(i + 1))
        .product::<f64>()
        // a whole number, without the errors of the divisions
        .round()
}

/// Chance of drawing exactly `count` of the `wanted` cards when drawing `drawn` of the `total`
/// cards. (hypergeometric distribution)
fn chance_of_exactly(count: u32, total: u32, wanted: u32, drawn: u32) -> f64 {
    let others = total.saturating_sub(wanted);
    combinations(wanted, count) * combinations(others, drawn - count) / combinations(total, drawn)
}

/// Ways to draw `drawn` cards with enough of each needed card, when the deck also has `others`
/// cards. The needed cards are their copies in the deck, and how many of them to draw.
pub(super) fn draws_with(needed: &[(u32, u32)], others: u32, drawn: u32) -> f64 {
    // ways to draw 0, 1, 2... cards, adding one card of the deck at a time
    let mut ways = (0..=drawn)
        .map(|size| combinations(others, size))
        .collect_vec();
    for (copies, at_least) in needed {
        ways = (0..=drawn)
            .map(|size| {
                (*at_least..=size)
                    .map(|count| combinations(*copies, count) * ways[(size - count) as usize])
                    .sum()
            })
            .collect();
    }
    ways[drawn as usize]
}

/// Chance of something in the first hand or, failing that, after the free redraw: the hand is
/// shuffled back, so both hands have the same chance.
fn with_redraw(chance: f64) -> f64 {
    1.0 - (1.0 - chance) * (1.0 - chance)
}

/// e.g. 5.4%, without rounding a small chance to 0%, or a high one to 100%.
pub(super) fn format_chance(chance: f64) -> String {
    let percent = chance * 100.0;
    if percent <= 0.0 {
        "0%".into()
    } else if percent < 0.1 {
        "<0.1%".into()
    } else if percent >= 100.0 {
        "100%".into()
    } else if percent > 99.9 {
        ">99.9%".into()
    } else {
        format!("{percent:.1}%")
    }
}

/// Draws a hand from a shuffled copy of the cards, in the order of the deck.
/// `random` returns numbers from 0 to 1, without 1.
fn draw_hand(cards: &[CommonCard], mut random: impl FnMut() -> f64) -> Vec<CommonCard> {
    let mut deck = cards
        .iter()
        .enumerate()
        .flat_map(|(idx, card)| std::iter::repeat_n(idx, card.amount as usize))
        .collect_vec();
    let drawn = deck.len().min(HAND_SIZE as usize);
    // the start of a Fisher-Yates shuffle
    for i in 0..drawn {
        let left = deck.len() - i;
        let pick = ((random() * left as f64) as usize).min(left - 1);
        deck.swap(i, i + pick);
    }
    deck.truncate(drawn);
    deck.sort_unstable();
    deck.into_iter()
        .map(|idx| CommonCard {
            amount: 1,
            ..cards[idx].clone()
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
struct TestHand {
    cards: Vec<CommonCard>,
    /// the redraw that each player may do once, with any hand (6.2.1.7)
    used_redraw: bool,
    /// redraws of hands without a Debut, each one costs a card (6.2.1.9)
    mandatory_redraws: u32,
}

/// What can be done with a test hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NextStep {
    /// can be kept, or redrawn once
    KeepOrRedraw,
    /// no Debut, but the redraw that costs nothing is still there
    FreeRedraw,
    /// no Debut, and the free redraw is used
    MandatoryRedraw,
    Keep,
    Lost,
}

impl TestHand {
    fn new(cards: Vec<CommonCard>) -> Self {
        TestHand {
            cards,
            used_redraw: false,
            mandatory_redraws: 0,
        }
    }

    fn count_debuts(&self, db: &CardsDatabase) -> usize {
        self.cards.iter().filter(|card| is_debut(card, db)).count()
    }

    fn next_step(&self, db: &CardsDatabase) -> NextStep {
        let has_debut = self.count_debuts(db) > 0;
        match (has_debut, self.used_redraw) {
            (true, false) => NextStep::KeepOrRedraw,
            (true, true) => NextStep::Keep,
            (false, false) => NextStep::FreeRedraw,
            (false, true) if self.mandatory_redraws >= MAX_MANDATORY_REDRAWS => NextStep::Lost,
            (false, true) => NextStep::MandatoryRedraw,
        }
    }

    /// The hand after a redraw, when there is one left.
    fn redraw(&self, cards: Vec<CommonCard>, db: &CardsDatabase) -> Self {
        match self.next_step(db) {
            NextStep::KeepOrRedraw | NextStep::FreeRedraw => TestHand {
                cards,
                used_redraw: true,
                mandatory_redraws: 0,
            },
            NextStep::MandatoryRedraw => TestHand {
                cards,
                used_redraw: true,
                mandatory_redraws: self.mandatory_redraws + 1,
            },
            NextStep::Keep | NextStep::Lost => self.clone(),
        }
    }
}

fn cards_text(count: u32) -> String {
    format!("{count} {}", if count == 1 { "card" } else { "cards" })
}

/// The numbers of the deck, the odds of its starting hand, and test hands. Never changes the deck.
#[component]
pub fn Export(
    common_deck: Signal<DeckOrPile>,
    db: Signal<CardsDatabase>,
    card_lang: Signal<CardLanguage>,
    image_options: Signal<ImageOptions>,
) -> Element {
    let stats = use_memo(move || match &*common_deck.read() {
        DeckOrPile::Deck(deck) => DeckStats::new(deck, &db.read()),
        DeckOrPile::Pile(_) => DeckStats::default(),
    });
    // the specific cards to start with, also highlighted in the test hands
    let picked_numbers = use_signal(Vec::<String>::new);

    // everything would be unknown until the cards are loaded
    if db.read().is_empty() {
        return rsx! {};
    }
    if matches!(*common_deck.read(), DeckOrPile::Pile(_)) {
        return rsx! {
            p {
                "A pile of cards has no main deck or cheer deck. Uncheck \"It's a pile of cards\" in Edit deck to see deck stats."
            }
        };
    }
    if common_deck.read().is_empty() {
        return rsx! {
            p { "Import or build a deck to see its stats." }
        };
    }

    let stats = stats.read();

    rsx! {
        div { class: "deck-stats",
            if let Some(chance) = stats.no_debut_chance() {
                StartingHand {
                    no_debut: chance,
                    stats: stats.clone(),
                    picked_numbers,
                    card_lang,
                    image_options,
                    db,
                    common_deck,
                }
                TestHands {
                    picked_numbers,
                    card_lang,
                    image_options,
                    db,
                    common_deck,
                }
            } else {
                p {
                    "Add at least {HAND_SIZE} cards to your main deck to see starting odds and draw test hands. ({cards_text(stats.main_deck)} so far)"
                }
            }
            LevelBars { stats: stats.clone() }
            if !stats.colors.is_empty() {
                ColorBars { stats: stats.clone() }
            }
            CheerCoverageSection {
                card_lang,
                image_options,
                db,
                common_deck,
            }
        }
    }
}

/// The odds of the starting hand, all in one table: the Debuts, then the cards picked in the deck.
#[component]
fn StartingHand(
    no_debut: f64,
    stats: DeckStats,
    mut picked_numbers: Signal<Vec<String>>,
    card_lang: Signal<CardLanguage>,
    image_options: Signal<ImageOptions>,
    db: Signal<CardsDatabase>,
    common_deck: Signal<DeckOrPile>,
) -> Element {
    let cards = use_memo(move || match &*common_deck.read() {
        DeckOrPile::Deck(deck) => cards_by_number(deck, &db.read()),
        DeckOrPile::Pile(_) => vec![],
    });
    let mut show_cards = use_signal(|| false);
    let mut toggle_card = move |card_number: String| {
        let mut numbers = picked_numbers.write();
        if let Some(idx) = numbers.iter().position(|number| *number == card_number) {
            numbers.remove(idx);
        } else {
            numbers.push(card_number);
        }
    };

    let cards = cards.read();
    let db_read = db.read();
    let is_picked = |card: &CommonCard| picked_numbers.read().contains(&card.card_number);
    // cards that left the deck are not counted
    let picked = cards
        .iter()
        .filter(|card| is_picked(card))
        .map(|card| PickedCard {
            copies: card.amount,
            is_debut: is_debut(card, &db_read),
        })
        .collect_vec();

    let main_deck = stats.main_deck;
    let has_unknown = stats.unknown > 0;

    rsx! {
        section {
            h3 { class: "deck-stats-title", "Starting hand odds" }
            div { class: "hand-odds",
                div { class: "hand-odds-row deck-stats-note",
                    strong { class: "hand-odds-group", "Debuts" }
                    span { class: "has-text-right", "First hand" }
                    span { class: "has-text-right", "With redraw" }
                }
                // what players aim for: 3 Debuts is a comfortable start
                for count in 1..=3 {
                    OddsRow {
                        key: "{count}",
                        label: "{count} or more",
                        chance: stats.debuts_chance(count),
                    }
                }
            }
            p { class: "deck-stats-note mt-2",
                "No Debut: {format_chance(no_debut)} of first hands, {format_chance(no_debut * no_debut)} after the free redraw."
            }

            div { class: "hand-odds mt-4",
                div { class: "hand-odds-cards-title",
                    a {
                        href: "#",
                        role: "button",
                        class: "hand-odds-toggle",
                        "aria-expanded": "{show_cards}",
                        onclick: move |evt| {
                            evt.prevent_default();
                            show_cards.toggle();
                        },
                        span { class: "icon",
                            i {
                                class: "fa-solid",
                                class: if *show_cards.read() { "fa-chevron-down" } else { "fa-chevron-right" },
                            }
                        }
                        "Specific cards"
                        // the picks are hidden when folded, but still highlighted in the test hands
                        if !*show_cards.read() && !picked.is_empty() {
                            span {
                                class: "hand-odds-picked-count",
                                "aria-label": "{picked.len()} selected",
                                i {
                                    class: "fa-solid fa-star",
                                    "aria-hidden": "true",
                                }
                                "{picked.len()}"
                            }
                        }
                    }
                    if *show_cards.read() && !picked.is_empty() {
                        button {
                            r#type: "button",
                            class: "button is-small",
                            onclick: move |_| picked_numbers.write().clear(),
                            "Clear"
                        }
                    }
                }
                if *show_cards.read() {
                    div {
                        class: "hand-odds-cards",
                        class: if !picked.is_empty() { "has-picked" },
                        for card in cards.iter().cloned() {
                            button {
                                key: "{card.card_number}",
                                r#type: "button",
                                class: "hand-odds-card",
                                class: if is_picked(&card) { "is-picked" },
                                title: card_name(&card, *card_lang.read(), &db_read),
                                "aria-pressed": is_picked(&card),
                                onclick: {
                                    let card_number = card.card_number.clone();
                                    move |_| toggle_card(card_number.clone())
                                },
                                CardImg {
                                    img: CardImageSource::new(
                                        Some(&card),
                                        card.image_path(&db_read, *card_lang.read(), *image_options.read()),
                                        CardType::Main,
                                        &db_read,
                                    ),
                                }
                                if is_picked(&card) {
                                    PickedStar {}
                                }
                                span { class: "hand-odds-copies", "{card.amount}" }
                            }
                        }
                    }
                    match picked.as_slice() {
                        [] => rsx! {
                            p { class: "deck-stats-note", "Pick the cards you want to start with." }
                        },
                        [_] => rsx! {
                            OddsRow { label: "This card", chance: stats.any_card_chance(&picked) }
                        },
                        _ => rsx! {
                            OddsRow { label: "Any of them", chance: stats.any_card_chance(&picked) }
                            OddsRow { label: "All of them", chance: stats.all_cards_chance(&picked) }
                        },
                    }
                    if !picked.is_empty() {
                        p { class: "deck-stats-note",
                            "These odds only count hands with a Debut, since you need one to start."
                        }
                    }
                }
            }

            if main_deck != 50 || has_unknown {
                p { class: "deck-stats-note mt-2",
                    if main_deck != 50 {
                        "These odds are based on the {cards_text(main_deck)} in your main deck, not 50. "
                    }
                    if has_unknown {
                        "Unknown cards are not counted as Debuts."
                    }
                }
            }
        }
    }
}

/// Marks a specific card, the same way in the card picker and in the test hands.
#[component]
fn PickedStar() -> Element {
    rsx! {
        span {
            class: "picked-star",
            role: "img",
            "aria-label": "Specific card",
            i { class: "fa-solid fa-star" }
        }
    }
}

/// A chance in the first hand, and with the free redraw.
#[component]
fn OddsRow(label: String, chance: f64) -> Element {
    let redrawn = with_redraw(chance);

    rsx! {
        div { class: "hand-odds-row",
            span { class: "hand-odds-label", "{label}" }
            div { class: "hand-odds-meter", "aria-hidden": "true",
                span { class: "is-redrawn", width: "{redrawn * 100.0}%" }
                span { width: "{chance * 100.0}%" }
            }
            span { class: "deck-stats-count", "{format_chance(chance)}" }
            span { class: "deck-stats-count", "{format_chance(redrawn)}" }
        }
    }
}

pub(super) fn card_name(card: &CommonCard, lang: CardLanguage, db: &CardsDatabase) -> String {
    let name = card.card_info(db).and_then(|info| {
        let name = info.name.value(lang.into()).as_deref();
        name.or_else(|| info.names().first().copied())
    });
    match name {
        Some(name) => format!("{name} ({})", card.card_number),
        None => card.card_number.clone(),
    }
}

/// Width of a bar, in percents of the longest one.
fn bar_width(count: u32, max: u32) -> f64 {
    f64::from(count) * 100.0 / f64::from(max.max(1))
}

#[component]
fn LevelBars(stats: DeckStats) -> Element {
    // label, cards, special cards among them, and their name
    let level = |level| {
        let LevelCount { cards, buzz } = stats.level(level);
        (cards, buzz)
    };
    let mut rows = vec![
        ("Debut", level(hocg::BloomLevel::Debut), "Buzz"),
        ("1st", level(hocg::BloomLevel::First), "Buzz"),
        ("2nd", level(hocg::BloomLevel::Second), "Buzz"),
        ("Spot", level(hocg::BloomLevel::Spot), "Buzz"),
        ("Support", (stats.supports, stats.limited), "LIMITED"),
    ];
    if stats.unknown > 0 {
        rows.push(("Unknown", (stats.unknown, 0), ""));
    }
    let max = rows.iter().map(|(_, (cards, _), _)| *cards).max();
    let max = max.unwrap_or_default();

    rsx! {
        section {
            h3 { class: "deck-stats-title",
                "Main deck"
                span { class: "deck-stats-note", "{cards_text(stats.main_deck)}" }
            }
            div { class: "deck-stats-levels",
                for (label, (cards, special), special_name) in rows {
                    div {
                        key: "{label}",
                        class: "deck-stats-level",
                        class: if matches!(label, "Support" | "Unknown") { "is-other" },
                        div { class: "deck-stats-level-name", "{label}" }
                        div { class: "deck-stats-bar", "aria-hidden": "true",
                            if cards > special {
                                span { width: "{bar_width(cards - special, max)}%" }
                            }
                            if special > 0 {
                                span {
                                    class: "is-special",
                                    width: "{bar_width(special, max)}%",
                                }
                            }
                        }
                        div { class: "deck-stats-count", "{cards}" }
                        if special > 0 {
                            div { class: "deck-stats-special deck-stats-note",
                                span {
                                    class: "deck-stats-swatch",
                                    "aria-hidden": "true",
                                }
                                "{special} {special_name}"
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ColorBars(stats: DeckStats) -> Element {
    let max = stats
        .colors
        .values()
        .map(|count| count.holomem.max(count.cheers))
        .max()
        .unwrap_or_default();

    rsx! {
        section {
            h3 { class: "deck-stats-title", "Colors" }
            div { class: "deck-stats-colors",
                div { class: "deck-stats-color deck-stats-note",
                    span { class: "deck-stats-colors-left", "Holomem" }
                    span { class: "deck-stats-colors-right", "Cheers" }
                }
                for (color, count) in stats.colors.iter() {
                    div {
                        key: "{color:?}",
                        class: "deck-stats-color",
                        style: "--bar-color: {bar_color(*color)}",
                        span { class: "deck-stats-count", "{count.holomem}" }
                        div {
                            class: "deck-stats-bar is-left",
                            "aria-hidden": "true",
                            if count.holomem > 0 {
                                span { width: "{bar_width(count.holomem, max)}%" }
                            }
                        }
                        img {
                            src: color_icon(*color),
                            alt: color_name(*color),
                            title: color_name(*color),
                        }
                        div { class: "deck-stats-bar", "aria-hidden": "true",
                            if count.cheers > 0 {
                                span { width: "{bar_width(count.cheers, max)}%" }
                            }
                        }
                        span { class: "deck-stats-count",
                            // there are no colorless cheers
                            if *color == hocg::Color::Colorless && count.cheers == 0 {
                                "–"
                            } else {
                                "{count.cheers}"
                            }
                        }
                    }
                }
            }
            if stats.multicolor > 0 {
                p { class: "deck-stats-note mt-2",
                    "Multicolor holomem count in each of their colors. ({cards_text(stats.multicolor)})"
                }
            }
        }
    }
}

fn track_stats(action: &'static str) {
    #[derive(Serialize)]
    struct EventData {
        format: &'static str,
        action: &'static str,
    }
    impl TrackEvent for EventData {}

    track_event(
        EventType::Export("Deck stats".into()),
        EventData {
            format: "Deck stats",
            action,
        },
    );
}

/// Opens a card, with the ones to step through. The popup looks them up, so each one must be there
/// only once.
pub(super) fn show_card_details(
    card: CommonCard,
    card_type: CardType,
    nav_cards: Vec<(CommonCard, CardType)>,
) {
    show_popup(Popup::CardDetails {
        card,
        card_type,
        is_edit: false,
        show_price: false,
        nav_cards,
    });
    track_stats("Card details");
}

#[component]
fn TestHands(
    picked_numbers: Signal<Vec<String>>,
    card_lang: Signal<CardLanguage>,
    image_options: Signal<ImageOptions>,
    db: Signal<CardsDatabase>,
    common_deck: Signal<DeckOrPile>,
) -> Element {
    let main_deck = use_memo(move || match &*common_deck.read() {
        DeckOrPile::Deck(deck) => main_deck_cards(deck, &db.read()).cloned().collect_vec(),
        DeckOrPile::Pile(_) => vec![],
    });
    let mut hand = use_signal(|| None::<TestHand>);
    // new cards are dealt each time, even the same ones
    let mut deals = use_signal(|| 0u32);
    // a hand is only good for the main deck it was drawn from
    use_effect(move || {
        let _ = main_deck.read();
        hand.set(None);
    });

    let mut draw = move || {
        deals += 1;
        draw_hand(&main_deck.peek(), js_sys::Math::random)
    };
    let new_hand = move |_| {
        hand.set(Some(TestHand::new(draw())));
        track_stats("Draw test hand");
    };
    let redraw = move |_| {
        let redrawn = hand
            .peek()
            .as_ref()
            .map(|hand| hand.redraw(draw(), &db.peek()));
        hand.set(redrawn);
        track_stats("Redraw test hand");
    };
    let show_details = move |card: CommonCard| {
        let nav_cards = hand
            .peek()
            .iter()
            .flat_map(|hand| &hand.cards)
            .unique()
            .map(|card| (card.clone(), CardType::Main))
            .collect();
        show_card_details(card, CardType::Main, nav_cards);
    };

    let is_picked = |card: &CommonCard| picked_numbers.read().contains(&card.card_number);

    let hand = hand.read();
    let step = hand.as_ref().map(|hand| hand.next_step(&db.read()));
    let can_redraw = matches!(
        step,
        Some(NextStep::KeepOrRedraw | NextStep::FreeRedraw | NextStep::MandatoryRedraw)
    );

    rsx! {
        section { class: "test-hand",
            if let (Some(hand), Some(step)) = (hand.as_ref(), step) {
                RedrawTracker {
                    used_redraw: hand.used_redraw,
                    mandatory_redraws: hand.mandatory_redraws,
                }
                div { class: "test-hand-cards",
                    for (idx, card) in hand.cards.iter().cloned().enumerate() {
                        button {
                            key: "{deals}-{idx}",
                            r#type: "button",
                            class: "test-hand-card",
                            class: if is_debut(&card, &db.read()) { "is-debut" },
                            class: if is_picked(&card) { "is-picked" },
                            style: "--card: {idx}",
                            title: "Show card details for {card.card_number}",
                            onclick: {
                                let card = card.clone();
                                move |_| show_details(card.clone())
                            },
                            CardImg {
                                img: CardImageSource::new(
                                    Some(&card),
                                    card.image_path(&db.read(), *card_lang.read(), *image_options.read()),
                                    CardType::Main,
                                    &db.read(),
                                ),
                                eager: true,
                            }
                            if is_picked(&card) {
                                PickedStar {}
                            }
                        }
                    }
                }
                p { class: "test-hand-step", "aria-live": "polite",
                    {step_text(hand, step, &db.read())}
                }
            } else {
                // face-down cards, in the same place as the hand
                div {
                    class: "test-hand-cards is-face-down",
                    "aria-hidden": "true",
                    for idx in 0..HAND_SIZE {
                        div {
                            key: "back-{idx}",
                            class: "test-hand-card",
                            style: "--card: {idx}",
                            img {
                                src: "/hocg-deck-convert/assets/card-back.webp",
                                alt: "",
                            }
                        }
                    }
                }
            }
            div { class: "buttons is-centered mb-0",
                button {
                    r#type: "button",
                    class: "button",
                    class: if !can_redraw { "is-link" },
                    onclick: new_hand,
                    span { class: "icon",
                        i { class: "fa-solid fa-hand" }
                    }
                    span {
                        if hand.is_some() {
                            "New hand"
                        } else {
                            "Draw a test hand"
                        }
                    }
                }
                if can_redraw {
                    button {
                        r#type: "button",
                        class: "button",
                        class: if step != Some(NextStep::KeepOrRedraw) { "is-link" },
                        onclick: redraw,
                        span { class: "icon",
                            i { class: "fa-solid fa-rotate" }
                        }
                        span {
                            if step == Some(NextStep::MandatoryRedraw) {
                                "Redraw (−1 card)"
                            } else {
                                "Redraw (free)"
                            }
                        }
                    }
                }
            }
        }
        p { class: "deck-stats-note mt-2",
            "You need a Debut to start. "
            "You can redraw any hand once for free. After that, you must redraw if you have no Debut, and each redraw costs a card."
        }
    }
}

/// How far the test hand is in the redraws: the first hand, the free redraw, then the mandatory
/// ones up to the loss.
#[component]
fn RedrawTracker(used_redraw: bool, mandatory_redraws: u32) -> Element {
    let current = u32::from(used_redraw) + mandatory_redraws;

    rsx! {
        div { class: "redraw-tracker",
            div { class: "redraw-tracker-text",
                strong {
                    if mandatory_redraws > 0 {
                        "Mandatory redraw {mandatory_redraws} of {MAX_MANDATORY_REDRAWS}"
                    } else if used_redraw {
                        "Free redraw"
                    } else {
                        "First hand"
                    }
                }
                if mandatory_redraws > 0 {
                    span { "−{cards_text(mandatory_redraws)}" }
                }
            }
            div { class: "redraw-tracker-pips", "aria-hidden": "true",
                for pip in 0..=MAX_MANDATORY_REDRAWS + 1 {
                    span {
                        key: "{pip}",
                        class: if pip <= current { "is-done" },
                        class: if pip > 1 { "is-cost" },
                    }
                }
            }
        }
    }
}

fn step_text(hand: &TestHand, step: NextStep, db: &CardsDatabase) -> String {
    let debuts = match hand.count_debuts(db) {
        1 => "1 Debut".to_string(),
        debuts => format!("{debuts} Debuts"),
    };
    match step {
        NextStep::KeepOrRedraw => format!("{debuts}: keep this hand, or redraw once for free."),
        NextStep::FreeRedraw => "No Debut: you must redraw. Your first redraw is free.".into(),
        NextStep::MandatoryRedraw => "No Debut: you must redraw. This redraw costs a card.".into(),
        NextStep::Keep if hand.mandatory_redraws > 0 => format!(
            "{debuts}: you start with this hand. After placing your center Debut, put {} from your hand on the bottom of the deck.",
            cards_text(hand.mandatory_redraws),
        ),
        NextStep::Keep => format!("{debuts}: you start with this hand."),
        NextStep::Lost => format!(
            "Still no Debut after {MAX_MANDATORY_REDRAWS} mandatory redraws: you lose the game."
        ),
    }
}

pub(super) fn color_name(color: hocg::Color) -> &'static str {
    color_label(color, CardLanguage::English).unwrap_or("Colorless")
}

/// The color of the cards of the game. The icon beside the bar names it too.
fn bar_color(color: hocg::Color) -> &'static str {
    match color {
        hocg::Color::White => "#d5dae1",
        hocg::Color::Green => "#10a139",
        hocg::Color::Red => "#d9232e",
        hocg::Color::Blue => "#0a86cf",
        hocg::Color::Purple => "#946ab4",
        hocg::Color::Yellow => "#dba31c",
        hocg::Color::Colorless => "#8a8f98",
    }
}

pub(super) fn color_icon(color: hocg::Color) -> &'static str {
    match color {
        hocg::Color::White => "/hocg-deck-convert/assets/arts_white.png",
        hocg::Color::Green => "/hocg-deck-convert/assets/arts_green.png",
        hocg::Color::Red => "/hocg-deck-convert/assets/arts_red.png",
        hocg::Color::Blue => "/hocg-deck-convert/assets/arts_blue.png",
        hocg::Color::Purple => "/hocg-deck-convert/assets/arts_purple.png",
        hocg::Color::Yellow => "/hocg-deck-convert/assets/arts_yellow.png",
        hocg::Color::Colorless => "/hocg-deck-convert/assets/arts_null.png",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hocg::{BloomLevel, CardType as Type, Color, SupportType};

    fn fixture_db() -> CardsDatabase {
        let holomem = |number: &str, level, buzz, colors: &[Color]| hocg::Card {
            card_number: number.into(),
            card_type: Type::HoloMember,
            bloom_level: Some(level),
            buzz,
            colors: colors.to_vec(),
            ..Default::default()
        };
        let other = |number: &str, card_type, limited, colors: &[Color]| hocg::Card {
            card_number: number.into(),
            card_type,
            limited,
            colors: colors.to_vec(),
            ..Default::default()
        };
        [
            holomem("debut", BloomLevel::Debut, false, &[Color::White]),
            holomem("first", BloomLevel::First, false, &[Color::White]),
            holomem("buzz", BloomLevel::First, true, &[Color::Blue, Color::Red]),
            holomem("second", BloomLevel::Second, false, &[Color::Blue]),
            holomem("spot", BloomLevel::Spot, false, &[Color::Colorless]),
            other("item", Type::Support(SupportType::Item), false, &[]),
            other("staff", Type::Support(SupportType::Staff), true, &[]),
            other("oshi", Type::OshiHoloMember, false, &[Color::White]),
            other("cheer", Type::Cheer, false, &[Color::White]),
            other("green cheer", Type::Cheer, false, &[Color::Green]),
        ]
        .into_iter()
        .map(|card| (card.card_number.clone(), card))
        .collect()
    }

    fn cards(cards: &[(&str, u32)]) -> Vec<CommonCard> {
        cards
            .iter()
            .map(|(number, amount)| CommonCard {
                card_number: number.to_string(),
                illustration_idx: None,
                amount: *amount,
            })
            .collect()
    }

    fn stats(main_deck: &[(&str, u32)], cheer_deck: &[(&str, u32)]) -> DeckStats {
        let deck = CommonDeck {
            name: None,
            oshi: cards(&[("oshi", 1)]).pop(),
            main_deck: cards(main_deck),
            cheer_deck: cards(cheer_deck),
        };
        DeckStats::new(&deck, &fixture_db())
    }

    /// Always picks the card at this part of what is left of the deck.
    fn always(random: f64) -> impl FnMut() -> f64 {
        move || random
    }

    #[test]
    fn chance_of_none_is_hypergeometric() {
        // C(34, 7) / C(50, 7)
        let expected = 5_379_616.0 / 99_884_400.0;
        assert!((chance_of_exactly(0, 50, 16, 7) - expected).abs() < 1e-12);

        assert_eq!(chance_of_exactly(0, 50, 0, 7), 1.0);
        assert_eq!(chance_of_exactly(0, 50, 50, 7), 0.0);
        // 6 other cards can't fill a hand, 7 can in one way: 1 / C(50, 7)
        assert_eq!(chance_of_exactly(0, 50, 44, 7), 0.0);
        assert!((chance_of_exactly(0, 50, 43, 7) - 1.0 / 99_884_400.0).abs() < 1e-18);
        // the whole deck is drawn
        assert_eq!(chance_of_exactly(0, 7, 1, 7), 0.0);
        assert_eq!(chance_of_exactly(0, 7, 0, 7), 1.0);
    }

    #[test]
    fn chance_of_more_debuts() {
        // (Debuts, chances of 2 and 3 or more with the free redraw), from a community guide:
        // https://www.holocardstrategy.jp/deckbuilding/
        for (debuts, two, three) in [(12, 79, 38), (14, 87, 51), (16, 93, 64), (18, 96, 74)] {
            let stats = stats(&[("debut", debuts), ("item", 50 - debuts)], &[]);
            let percent = |count| with_redraw(stats.debuts_chance(count)) * 100.0;
            assert!((percent(2) - f64::from(two)).abs() < 1.0);
            assert!((percent(3) - f64::from(three)).abs() < 1.0);
        }

        let chances = |main_deck: &[(&str, u32)]| {
            let stats = stats(main_deck, &[]);
            (stats.debuts_chance(1), stats.debuts_chance(3))
        };
        assert_eq!(chances(&[("item", 50)]), (0.0, 0.0));
        assert_eq!(chances(&[("debut", 2), ("item", 48)]).1, 0.0);
        assert_eq!(chances(&[("debut", 50)]), (1.0, 1.0));
    }

    #[test]
    fn chance_of_picked_cards() {
        let stats = stats(
            &[("debut", 16), ("first", 4), ("second", 4), ("item", 26)],
            &[],
        );
        let card = |copies, is_debut| PickedCard { copies, is_debut };
        let close = |chance: f64, expected: f64| {
            assert!((chance - expected).abs() < 1e-9, "{chance} {expected}");
        };
        let hands = combinations(50, 7);

        // a Debut is enough to start
        close(
            stats.any_card_chance(&[card(16, true)]),
            stats.debuts_chance(1),
        );
        close(
            stats.all_cards_chance(&[card(16, true)]),
            stats.debuts_chance(1),
        );

        // all hands, without the ones with no 1st, no Debut, or neither
        let first = 1.0 - (combinations(46, 7) + combinations(34, 7) - combinations(30, 7)) / hands;
        close(stats.any_card_chance(&[card(4, false)]), first);
        close(stats.all_cards_chance(&[card(4, false)]), first);

        // counted one hand at a time, by copies of each card
        let (mut any, mut all) = (0.0, 0.0);
        for debuts in 1..=7 {
            for firsts in 0..=4 {
                for seconds in (0..=4).filter(|seconds| debuts + firsts + seconds <= 7) {
                    let chance = combinations(16, debuts)
                        * combinations(4, firsts)
                        * combinations(4, seconds)
                        * combinations(26, 7 - debuts - firsts - seconds)
                        / hands;
                    any += if firsts + seconds > 0 { chance } else { 0.0 };
                    all += if firsts > 0 && seconds > 0 {
                        chance
                    } else {
                        0.0
                    };
                }
            }
        }
        let both = [card(4, false), card(4, false)];
        close(stats.any_card_chance(&both), any);
        close(stats.all_cards_chance(&both), all);

        // 8 different cards don't fit in a hand
        assert_eq!(stats.all_cards_chance(&[card(1, true); 8]), 0.0);
    }

    #[test]
    fn cards_without_a_debut_cannot_start() {
        let stats = stats(&[("first", 4), ("item", 46)], &[]);
        let first = PickedCard {
            copies: 4,
            is_debut: false,
        };
        assert_eq!(stats.any_card_chance(&[first]), 0.0);
        assert_eq!(stats.all_cards_chance(&[first]), 0.0);
    }

    #[test]
    fn printings_of_a_card_are_counted_together() {
        let mut main_deck = cards(&[("debut", 3), ("item", 2), ("debut", 1)]);
        main_deck[2].illustration_idx = Some(1);
        let deck = CommonDeck {
            main_deck,
            ..Default::default()
        };
        let counts = cards_by_number(&deck, &fixture_db())
            .into_iter()
            .map(|card| (card.card_number, card.amount))
            .collect_vec();
        assert_eq!(counts, [("debut".to_string(), 4), ("item".to_string(), 2)]);
    }

    #[test]
    fn chances_are_not_rounded_to_never_or_always() {
        assert_eq!(format_chance(chance_of_exactly(0, 50, 16, 7)), "5.4%");
        assert_eq!(
            format_chance(chance_of_exactly(0, 50, 16, 7).powi(2)),
            "0.3%"
        );
        assert_eq!(format_chance(0.0), "0%");
        assert_eq!(format_chance(0.0004), "<0.1%");
        assert_eq!(format_chance(0.9996), ">99.9%");
        assert_eq!(format_chance(1.0), "100%");
    }

    #[test]
    fn stats_split_by_level_and_color() {
        let stats = stats(
            &[
                ("debut", 16),
                ("first", 8),
                ("buzz", 2),
                ("second", 4),
                ("spot", 1),
                ("item", 9),
                ("staff", 10),
            ],
            &[("cheer", 12), ("green cheer", 8)],
        );

        assert_eq!(stats.main_deck, 50);
        let level = |level| {
            let count = stats.level(level);
            (count.cards, count.buzz)
        };
        assert_eq!(level(BloomLevel::Debut), (16, 0));
        assert_eq!(level(BloomLevel::First), (10, 2));
        assert_eq!(level(BloomLevel::Second), (4, 0));
        assert_eq!(level(BloomLevel::Spot), (1, 0));
        assert_eq!((stats.supports, stats.limited), (19, 10));
        assert_eq!((stats.unknown, stats.multicolor), (0, 2));

        // the oshi and the supports have no part in the colors
        let colors = stats
            .colors
            .iter()
            .map(|(color, count)| (*color, count.holomem, count.cheers))
            .collect_vec();
        assert_eq!(
            colors,
            [
                (Color::White, 24, 12),
                (Color::Green, 0, 8),
                (Color::Red, 2, 0),
                (Color::Blue, 6, 0),
                (Color::Colorless, 1, 0),
            ]
        );

        assert_eq!(
            stats.no_debut_chance(),
            Some(chance_of_exactly(0, 50, 16, 7))
        );
    }

    #[test]
    fn unknown_cards_can_be_drawn_but_are_not_debuts() {
        let stats = stats(&[("debut", 4), ("???", 6)], &[("???", 20)]);
        assert_eq!((stats.main_deck, stats.unknown), (10, 6));
        assert_eq!(
            stats.no_debut_chance(),
            Some(chance_of_exactly(0, 10, 4, 7))
        );
        assert_eq!(stats.colors.len(), 1);
    }

    #[test]
    fn misplaced_cards_are_not_drawn() {
        let stats = stats(&[("debut", 7), ("cheer", 20), ("oshi", 1)], &[]);
        assert_eq!((stats.main_deck, stats.unknown), (7, 0));
    }

    #[test]
    fn no_odds_without_enough_cards_for_a_hand() {
        assert_eq!(stats(&[], &[("cheer", 20)]).no_debut_chance(), None);
        assert_eq!(stats(&[("debut", 6)], &[]).no_debut_chance(), None);
        assert_eq!(stats(&[("item", 7)], &[]).no_debut_chance(), Some(1.0));
    }

    #[test]
    fn hands_are_drawn_from_the_copies_in_the_deck() {
        let deck = cards(&[("debut", 2), ("first", 1), ("item", 47)]);

        let hand = draw_hand(&deck, always(0.0));
        assert_eq!(hand.len(), 7);
        assert!(hand.iter().all(|card| card.amount == 1));

        // each copy is drawn once, whatever the numbers
        for random in [0.0, 0.3, 0.5, 0.999_999_999, 1.0] {
            let hand = draw_hand(&deck, always(random));
            let count = |number| hand.iter().filter(|c| c.card_number == number).count();
            assert_eq!(hand.len(), 7);
            assert!(count("debut") <= 2 && count("first") <= 1);
        }

        // the whole deck, in its order
        let small = cards(&[("debut", 2), ("first", 1), ("item", 4)]);
        let numbers = draw_hand(&small, always(0.7))
            .into_iter()
            .map(|card| card.card_number)
            .collect_vec();
        assert_eq!(
            numbers,
            ["debut", "debut", "first", "item", "item", "item", "item"]
        );
    }

    #[test]
    fn every_card_is_as_likely_to_be_drawn() {
        let deck = (0..10)
            .flat_map(|i| cards(&[(&format!("card {i}"), 1)]))
            .collect_vec();
        // a fixed sequence of numbers, so the test always gives the same result
        let mut state = 1u32;
        let mut random = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            f64::from(state) / (f64::from(u32::MAX) + 1.0)
        };

        let mut counts = BTreeMap::<String, u32>::new();
        for _ in 0..10_000 {
            for card in draw_hand(&deck, &mut random) {
                *counts.entry(card.card_number).or_default() += 1;
            }
        }
        assert_eq!(counts.len(), 10);
        // 7 of the 10 cards are drawn, with a standard deviation of 46
        assert!(counts.values().all(|c| (6_770..=7_230).contains(c)));
    }

    #[test]
    fn a_hand_with_a_debut_is_redrawn_once() {
        let db = fixture_db();
        let hand = TestHand::new(cards(&[("debut", 1), ("item", 1)]));
        assert_eq!(hand.next_step(&db), NextStep::KeepOrRedraw);

        let redrawn = hand.redraw(cards(&[("debut", 1)]), &db);
        assert_eq!(redrawn.next_step(&db), NextStep::Keep);
        assert_eq!(redrawn.mandatory_redraws, 0);
        // no more redraws
        assert_eq!(redrawn.redraw(cards(&[("item", 1)]), &db), redrawn);
    }

    #[test]
    fn a_hand_without_a_debut_is_redrawn_until_the_loss() {
        let db = fixture_db();
        // neither a Spot, a 1st nor an unknown card can start in the center
        let no_debut = || cards(&[("spot", 1), ("first", 1), ("???", 1)]);

        let mut hand = TestHand::new(no_debut());
        assert_eq!(hand.next_step(&db), NextStep::FreeRedraw);
        hand = hand.redraw(no_debut(), &db);
        assert_eq!(hand.mandatory_redraws, 0);

        for redraws in 1..=6 {
            assert_eq!(hand.next_step(&db), NextStep::MandatoryRedraw);
            // a Debut stops there
            let found = hand.redraw(cards(&[("debut", 1)]), &db);
            assert_eq!(found.next_step(&db), NextStep::Keep);
            assert_eq!(found.mandatory_redraws, redraws);

            hand = hand.redraw(no_debut(), &db);
            assert_eq!(hand.mandatory_redraws, redraws);
        }
        assert_eq!(hand.next_step(&db), NextStep::Lost);
        assert_eq!(hand.redraw(cards(&[("debut", 1)]), &db), hand);
    }
}
