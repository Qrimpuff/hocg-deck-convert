use std::collections::BTreeMap;

use dioxus::prelude::*;
use hocg_fan_sim_assets_model::{self as hocg, CardsDatabase};
use itertools::Itertools;
use serde::Serialize;

use crate::{
    CardLanguage, CardType,
    app_state::use_persisted,
    components::{
        card::{Card, CardNavList},
        card_details::color_label,
    },
    sources::{CommonCard, CommonDeck, DeckLike, DeckOrPile, ImageOptions},
    tracker::{EventType, TrackEvent, track_event},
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
        (self.main_deck >= HAND_SIZE).then(|| chance_of_none(self.main_deck, debuts, HAND_SIZE))
    }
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

/// Chance of drawing none of the `wanted` cards when drawing `drawn` of the `total` cards.
/// (hypergeometric distribution)
fn chance_of_none(total: u32, wanted: u32, drawn: u32) -> f64 {
    let others = total.saturating_sub(wanted);
    (0..drawn)
        .map(|i| f64::from(others.saturating_sub(i)) / f64::from(total - i))
        .product()
}

/// e.g. 5.4%, without rounding a small chance to 0%, or a high one to 100%.
fn format_chance(chance: f64) -> String {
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

    fn count_level(&self, level: hocg::BloomLevel, db: &CardsDatabase) -> usize {
        self.cards
            .iter()
            .filter_map(|card| card.card_info(db))
            .filter(|info| info.card_type == hocg::CardType::HoloMember)
            .filter(|info| info.bloom_level == Some(level))
            .count()
    }

    fn next_step(&self, db: &CardsDatabase) -> NextStep {
        let has_debut = self.count_level(hocg::BloomLevel::Debut, db) > 0;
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

/// Numbers about the deck and test hands, folded by default. Shows nothing for a pile of cards,
/// which has no main deck to draw from. Never changes the deck.
#[component]
pub fn DeckStatsPanel(
    card_lang: Signal<CardLanguage>,
    image_options: Signal<ImageOptions>,
    db: Signal<CardsDatabase>,
    common_deck: Signal<DeckOrPile>,
) -> Element {
    #[derive(Serialize)]
    struct EventData {
        action: String,
    }
    impl TrackEvent for EventData {}

    let mut is_open = use_persisted(Some("edit.deck_stats".into()), || false);

    // everything would be unknown until the cards are loaded
    let has_stats = use_memo(move || {
        !db.read().is_empty()
            && matches!(&*common_deck.read(), DeckOrPile::Deck(deck) if !deck.is_empty())
    });

    if !*has_stats.read() {
        return rsx! {};
    }

    rsx! {
        div { class: "block deck-stats",
            a {
                href: "#",
                role: "button",
                class: "deck-stats-toggle",
                "aria-expanded": "{is_open}",
                onclick: move |evt| {
                    evt.prevent_default();
                    is_open.toggle();
                    if *is_open.peek() {
                        track_event(
                            EventType::EditDeck,
                            EventData {
                                action: "Show deck stats".into(),
                            },
                        );
                    }
                },
                span { class: "icon",
                    i {
                        class: "fa-solid",
                        class: if *is_open.read() { "fa-chevron-down" } else { "fa-chevron-right" },
                    }
                }
                "Deck stats and test hands"
            }
            if *is_open.read() {
                DeckNumbers { db, common_deck }
                TestHands {
                    card_lang,
                    image_options,
                    db,
                    common_deck,
                }
            }
        }
    }
}

#[component]
fn DeckNumbers(db: Signal<CardsDatabase>, common_deck: Signal<DeckOrPile>) -> Element {
    let stats = use_memo(move || match &*common_deck.read() {
        DeckOrPile::Deck(deck) => DeckStats::new(deck, &db.read()),
        DeckOrPile::Pile(_) => DeckStats::default(),
    });
    let stats = stats.read();

    let levels = [
        ("Debut", hocg::BloomLevel::Debut),
        ("1st", hocg::BloomLevel::First),
        ("2nd", hocg::BloomLevel::Second),
        ("Spot", hocg::BloomLevel::Spot),
    ]
    .map(|(label, level)| {
        let LevelCount { cards, buzz } = stats.level(level);
        (label, cards, (buzz > 0).then(|| format!("{buzz} Buzz")))
    });
    let limited = (stats.limited > 0).then(|| format!("{} LIMITED", stats.limited));
    let unknown = (stats.unknown > 0).then_some(("Unknown", stats.unknown, None));
    let numbers = levels
        .into_iter()
        .chain([("Support", stats.supports, limited)])
        .chain(unknown);

    rsx! {
        div { class: "deck-stats-numbers",
            for (label , count , detail) in numbers {
                div { key: "{label}",
                    div { class: "deck-stats-label", "{label}" }
                    div { class: "deck-stats-number", "{count}" }
                    if let Some(detail) = detail {
                        div { class: "deck-stats-label", "{detail}" }
                    }
                }
            }
        }

        if !stats.colors.is_empty() {
            table { class: "table is-narrow deck-stats-colors",
                thead {
                    tr {
                        th { "Color" }
                        th { class: "has-text-right", "Holomem" }
                        th { class: "has-text-right", "Cheers" }
                    }
                }
                tbody {
                    for (color , count) in stats.colors.iter() {
                        tr { key: "{color:?}",
                            td {
                                span { class: "icon-text is-flex-wrap-nowrap",
                                    span { class: "icon",
                                        img { src: color_icon(*color), alt: "" }
                                    }
                                    {color_label(*color, CardLanguage::English).unwrap_or("Colorless")}
                                }
                            }
                            td { class: "has-text-right", "{count.holomem}" }
                            td { class: "has-text-right",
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
            }
            if stats.multicolor > 0 {
                p { class: "help",
                    "Holomem with several colors count in each one. ({cards_text(stats.multicolor)})"
                }
            }
        }

        h4 { class: "deck-stats-title", "Starting hand" }
        if let Some(chance) = stats.no_debut_chance() {
            p {
                "No Debut in {HAND_SIZE} cards: "
                strong { "{format_chance(chance)}" }
            }
            p {
                "Still none after the free redraw: "
                strong { "{format_chance(chance * chance)}" }
            }
            p { class: "help",
                "You need a Debut to start: a Spot doesn't count. "
                "Any hand can be redrawn once for free. After that, a hand without a Debut must be redrawn, and each time costs you a card."
                if stats.main_deck != 50 {
                    " These odds are for the {cards_text(stats.main_deck)} now in the main deck, not 50."
                }
                if stats.unknown > 0 {
                    " Unknown cards are not counted as Debuts."
                }
            }
        } else {
            p { class: "help",
                "Add at least {HAND_SIZE} cards to the main deck to see the odds and draw test hands. ({cards_text(stats.main_deck)} now)"
            }
        }
    }
}

#[component]
fn TestHands(
    card_lang: Signal<CardLanguage>,
    image_options: Signal<ImageOptions>,
    db: Signal<CardsDatabase>,
    common_deck: Signal<DeckOrPile>,
) -> Element {
    #[derive(Serialize)]
    struct EventData {
        action: String,
    }
    impl TrackEvent for EventData {}

    let main_deck = use_memo(move || match &*common_deck.read() {
        DeckOrPile::Deck(deck) => main_deck_cards(deck, &db.read()).cloned().collect_vec(),
        DeckOrPile::Pile(_) => vec![],
    });
    let mut hand = use_signal(|| None::<TestHand>);
    // a hand is only good for the main deck it was drawn from
    use_effect(move || {
        let _ = main_deck.read();
        hand.set(None);
    });

    // the details popup steps through the hand, instead of the deck. It looks cards up, so each
    // one is there once
    let mut nav_cards: CardNavList = use_signal(Vec::new);
    use_context_provider(|| nav_cards);
    use_effect(move || {
        nav_cards.set(
            hand.read()
                .iter()
                .flat_map(|hand| &hand.cards)
                .unique()
                .map(|card| (card.clone(), CardType::Main))
                .collect(),
        );
    });
    let not_edit = use_signal(|| false);

    let draw = move || draw_hand(&main_deck.peek(), js_sys::Math::random);
    let new_hand = move |_| {
        hand.set(Some(TestHand::new(draw())));
        track_event(
            EventType::EditDeck,
            EventData {
                action: "Draw test hand".into(),
            },
        );
    };
    let redraw = move |_| {
        let redrawn = hand
            .peek()
            .as_ref()
            .map(|hand| hand.redraw(draw(), &db.peek()));
        hand.set(redrawn);
        track_event(
            EventType::EditDeck,
            EventData {
                action: "Redraw test hand".into(),
            },
        );
    };

    if main_deck.read().iter().map(|card| card.amount).sum::<u32>() < HAND_SIZE {
        return rsx! {};
    }

    let hand = hand.read();
    let step = hand.as_ref().map(|hand| hand.next_step(&db.read()));
    let can_redraw = matches!(
        step,
        Some(NextStep::KeepOrRedraw | NextStep::FreeRedraw | NextStep::MandatoryRedraw)
    );

    rsx! {
        div { class: "buttons mt-3 mb-2",
            button {
                r#type: "button",
                class: "button is-small",
                onclick: new_hand,
                span { class: "icon",
                    i { class: "fa-solid fa-hand" }
                }
                span {
                    if hand.is_some() {
                        "New test hand"
                    } else {
                        "Draw a test hand"
                    }
                }
            }
            if can_redraw {
                button {
                    r#type: "button",
                    class: "button is-small",
                    onclick: redraw,
                    span { class: "icon",
                        i { class: "fa-solid fa-rotate" }
                    }
                    span {
                        if step == Some(NextStep::MandatoryRedraw) {
                            "Redraw (costs a card)"
                        } else {
                            "Redraw (once)"
                        }
                    }
                }
            }
        }
        if let (Some(hand), Some(step)) = (hand.as_ref(), step) {
            p { "aria-live": "polite",
                match step {
                    NextStep::KeepOrRedraw => "You can keep this hand, or redraw it once.".to_string(),
                    NextStep::FreeRedraw => "No Debut: you must redraw. The first redraw is free.".to_string(),
                    NextStep::MandatoryRedraw => {
                        "No Debut: you must redraw, and it costs you a card.".to_string()
                    }
                    NextStep::Keep if hand.mandatory_redraws > 0 => {
                        format!(
                            "You start with this hand. After placing your center Debut, put {} from your hand on the bottom of the deck.",
                            cards_text(hand.mandatory_redraws),
                        )
                    }
                    NextStep::Keep => "You start with this hand.".to_string(),
                    NextStep::Lost => {
                        format!("Still no Debut after {MAX_MANDATORY_REDRAWS} mandatory redraws: you lose the game.")
                    }
                }
            }
            div { class: "is-flex is-flex-wrap-wrap",
                for (idx , card) in hand.cards.iter().enumerate() {
                    Card {
                        key: "{idx}-{card.html_id()}",
                        // without an amount, no badge is shown
                        card: CommonCard {
                            amount: 0,
                            ..card.clone()
                        },
                        card_type: CardType::Main,
                        card_lang,
                        is_preview: true,
                        image_options: *image_options.read(),
                        db,
                        is_edit: not_edit,
                    }
                }
            }
        }
    }
}

fn color_icon(color: hocg::Color) -> &'static str {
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
        assert!((chance_of_none(50, 16, 7) - expected).abs() < 1e-12);

        assert_eq!(chance_of_none(50, 0, 7), 1.0);
        assert_eq!(chance_of_none(50, 50, 7), 0.0);
        // 6 other cards can't fill a hand, 7 can in one way: 1 / C(50, 7)
        assert_eq!(chance_of_none(50, 44, 7), 0.0);
        assert!((chance_of_none(50, 43, 7) - 1.0 / 99_884_400.0).abs() < 1e-18);
        // the whole deck is drawn
        assert_eq!(chance_of_none(7, 1, 7), 0.0);
        assert_eq!(chance_of_none(7, 0, 7), 1.0);
    }

    #[test]
    fn chances_are_not_rounded_to_never_or_always() {
        assert_eq!(format_chance(chance_of_none(50, 16, 7)), "5.4%");
        assert_eq!(format_chance(chance_of_none(50, 16, 7).powi(2)), "0.3%");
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

        assert_eq!(stats.no_debut_chance(), Some(chance_of_none(50, 16, 7)));
    }

    #[test]
    fn unknown_cards_can_be_drawn_but_are_not_debuts() {
        let stats = stats(&[("debut", 4), ("???", 6)], &[("???", 20)]);
        assert_eq!((stats.main_deck, stats.unknown), (10, 6));
        assert_eq!(stats.no_debut_chance(), Some(chance_of_none(10, 4, 7)));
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
