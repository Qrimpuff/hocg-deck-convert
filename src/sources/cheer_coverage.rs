use std::{collections::BTreeMap, sync::OnceLock};

use dioxus::prelude::*;
use hocg_fan_sim_assets_model::{self as hocg, CardsDatabase};
use itertools::Itertools;
use regex::Regex;

use crate::{
    CardLanguage, CardType,
    components::card::{CardImageSource, CardImg},
};

use super::{
    CommonCard, CommonDeck, DeckOrPile, ImageOptions,
    deck_stats::{
        card_name, cards_by_number, color_icon, color_name, combinations, draws_with,
        format_chance, show_card_details,
    },
};

/// Cheers in a cheer deck. (comprehensive rules 1.10.0, 6.1.3.2)
const CHEER_DECK_SIZE: u32 = 20;
/// How much later the second column of the odds is. Each turn sends one cheer. (7.4.2)
const LATER_TURNS: u32 = 2;

/// How well the cheer deck fits what the cards need.
#[derive(Debug, Clone, PartialEq, Default)]
struct CheerCoverage {
    /// cards in the cheer deck, with the unknown ones
    cheers: u32,
    colors: BTreeMap<hocg::Color, u32>,
    /// the different costs of the Arts, the hardest to pay first
    arts: Vec<ArtsCost>,
    /// the cheers that are named in the text of the cards, the rarest in the deck first
    named: Vec<NamedCheers>,
}

#[derive(Debug, Clone, PartialEq)]
struct ArtsCost {
    /// in the order of the colors, colorless last
    cost: Vec<hocg::Color>,
    cards: Vec<CommonCard>,
    /// chance to pay it with as many cheers as the cost
    on_time: f64,
    /// chance to pay it a few turns later, with one more cheer per turn
    later: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct NamedCheers {
    need: CheerNeed,
    cards: Vec<CommonCard>,
    /// cheers of the cheer deck that fit
    cheers: u32,
}

/// Cheers that a card looks for in its text.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum CheerNeed {
    AnyOf(Vec<hocg::Color>),
    OtherThan(hocg::Color),
}

impl CheerCoverage {
    fn new(deck: &CommonDeck, db: &CardsDatabase) -> Self {
        let mut colors = BTreeMap::new();
        for card in &deck.cheer_deck {
            let info = card.card_info(db);
            for color in info.iter().flat_map(|info| &info.colors).unique() {
                *colors.entry(*color).or_default() += card.amount;
            }
        }
        let mut coverage = CheerCoverage {
            cheers: deck.cheer_deck.iter().map(|card| card.amount).sum(),
            colors,
            ..Default::default()
        };

        let main_deck = cards_by_number(deck, db);
        let mut arts = BTreeMap::<_, Vec<CommonCard>>::new();
        let mut named = BTreeMap::<_, Vec<CommonCard>>::new();
        for card in deck.oshi.iter().chain(&main_deck) {
            let Some(info) = card.card_info(db) else {
                continue;
            };
            let costs = info
                .arts
                .iter()
                .map(|art| art.cheers.iter().copied().sorted().collect_vec())
                .filter(|cost| !cost.is_empty())
                .unique();
            for cost in costs {
                arts.entry(cost).or_default().push(card.clone());
            }
            for need in card_texts(info).flat_map(cheers_in_text).unique() {
                named.entry(need).or_default().push(card.clone());
            }
        }

        coverage.arts = arts
            .into_iter()
            .map(|(cost, cards)| ArtsCost {
                on_time: coverage.cost_chance(&cost, 0),
                later: coverage.cost_chance(&cost, LATER_TURNS),
                cost,
                cards,
            })
            .sorted_by(|a, b| (a.on_time.total_cmp(&b.on_time)).then(a.later.total_cmp(&b.later)))
            .collect();
        coverage.named = named
            .into_iter()
            .map(|(need, cards)| NamedCheers {
                cheers: coverage.count_cheers(&need),
                need,
                cards,
            })
            .sorted_by_key(|named| named.cheers)
            .collect();
        coverage
    }

    fn color(&self, color: hocg::Color) -> u32 {
        self.colors.get(&color).copied().unwrap_or_default()
    }

    fn count_cheers(&self, need: &CheerNeed) -> u32 {
        match need {
            CheerNeed::AnyOf(colors) => colors.iter().map(|color| self.color(*color)).sum(),
            CheerNeed::OtherThan(color) => self.colors.values().sum::<u32>() - self.color(*color),
        }
    }

    /// Chance that the cost can be paid with the first cheers of the cheer deck: as many as the
    /// cost, and `more`. The life is made of random cheers too, so it doesn't change the odds.
    fn cost_chance(&self, cost: &[hocg::Color], more: u32) -> f64 {
        let size = cost.len() as u32;
        if self.cheers < size {
            return 0.0;
        }
        let drawn = (size + more).min(self.cheers);
        let needs = cost
            .iter()
            .filter(|color| **color != hocg::Color::Colorless)
            .counts()
            .into_iter()
            .map(|(color, needed)| (self.color(*color), needed as u32))
            .collect_vec();
        let others = self.cheers - needs.iter().map(|(cheers, _)| cheers).sum::<u32>();
        draws_with(&needs, others, drawn) / combinations(self.cheers, drawn)
    }

    /// Costs that can be paid whatever the order of the cheers.
    fn always_covered(&self) -> usize {
        self.arts.iter().filter(|arts| arts.on_time >= 1.0).count()
    }
}

/// The Japanese texts, since every card has them, and they always name the cheers the same way.
fn card_texts(info: &hocg::Card) -> impl Iterator<Item = &str> {
    let oshi_skills = info.oshi_skills.iter().map(|skill| &skill.ability_text);
    let keywords = info.keywords.iter().map(|keyword| &keyword.ability_text);
    let arts = info.arts.iter().filter_map(|art| art.ability_text.as_ref());
    oshi_skills
        .chain(keywords)
        .chain(arts)
        .chain([&info.ability_text])
        .chain(&info.extra)
        .filter_map(|text| text.japanese.as_deref())
}

fn cheers_in_text(text: &str) -> Vec<CheerNeed> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        const COLOR: &str = "[白緑赤青紫黄]";
        // cheers other than blue: 青以外のエール
        let except = format!("(?P<except>{COLOR})以外のエール");
        // green, blue and yellow cheers: [緑と青と黄]エール, or [緑青黄]エール
        let all = format!(r"\[(?P<all>(?:{COLOR}と?)+)\]エール");
        // a red or blue cheer: 赤エールか青エール
        let any = format!("(?P<any>{COLOR}エール(?:か{COLOR}エール)+)");
        // a red cheer: 赤エール. What also counts as one (としても扱う) is not a need
        let one = format!("(?P<one>{COLOR})エール(?P<counts_as>としても)?");
        Regex::new(&format!("{except}|{all}|{any}|{one}")).unwrap()
    });

    let mut needs = vec![];
    for found in re.captures_iter(text) {
        let colors = |name| {
            let colors = found.name(name).map_or("", |found| found.as_str());
            colors.chars().filter_map(color_from_kanji).sorted()
        };
        if found.name("counts_as").is_some() {
            continue;
        }
        needs.extend(colors("except").map(CheerNeed::OtherThan));
        needs.extend(colors("all").map(|color| CheerNeed::AnyOf(vec![color])));
        needs.extend(colors("one").map(|color| CheerNeed::AnyOf(vec![color])));
        let any = colors("any").collect_vec();
        if !any.is_empty() {
            needs.push(CheerNeed::AnyOf(any));
        }
    }
    needs
}

fn color_from_kanji(kanji: char) -> Option<hocg::Color> {
    match kanji {
        '白' => Some(hocg::Color::White),
        '緑' => Some(hocg::Color::Green),
        '赤' => Some(hocg::Color::Red),
        '青' => Some(hocg::Color::Blue),
        '紫' => Some(hocg::Color::Purple),
        '黄' => Some(hocg::Color::Yellow),
        _ => None,
    }
}

#[component]
pub(super) fn CheerCoverageSection(
    card_lang: Signal<CardLanguage>,
    image_options: Signal<ImageOptions>,
    db: Signal<CardsDatabase>,
    common_deck: Signal<DeckOrPile>,
) -> Element {
    let coverage = use_memo(move || match &*common_deck.read() {
        DeckOrPile::Deck(deck) => CheerCoverage::new(deck, &db.read()),
        DeckOrPile::Pile(_) => CheerCoverage::default(),
    });
    let coverage = coverage.read();
    if coverage.arts.is_empty() && coverage.named.is_empty() {
        return rsx! {};
    }

    let cheers = coverage.cheers;
    let covered = coverage.always_covered();
    let (chancy, _) = coverage.arts.split_at(coverage.arts.len() - covered);

    rsx! {
        section {
            h3 { class: "deck-stats-title", "Cheer coverage" }
            if cheers == 0 {
                p { class: "deck-stats-note",
                    "Add cheers to your cheer deck to see if they cover your cards."
                }
            } else {
                if !chancy.is_empty() {
                    div { class: "hand-odds",
                        div { class: "hand-odds-row deck-stats-note",
                            strong { class: "hand-odds-group", "Arts cost" }
                            span { class: "has-text-right", "On time" }
                            span { class: "has-text-right", "{LATER_TURNS} turns later" }
                        }
                        for arts in chancy.iter() {
                            div { key: "{arts.cost:?}",
                                div { class: "hand-odds-row",
                                    CheerIcons { colors: arts.cost.clone() }
                                    div {
                                        class: "hand-odds-meter",
                                        "aria-hidden": "true",
                                        span {
                                            class: "is-redrawn",
                                            width: "{arts.later * 100.0}%",
                                        }
                                        span { width: "{arts.on_time * 100.0}%" }
                                    }
                                    for chance in [arts.on_time, arts.later] {
                                        span {
                                            class: "deck-stats-count",
                                            class: if chance <= 0.0 { "has-text-danger" },
                                            "{format_chance(chance)}"
                                        }
                                    }
                                }
                                CheerCards {
                                    cards: arts.cards.clone(),
                                    card_lang,
                                    image_options,
                                    db,
                                }
                            }
                        }
                    }
                }
                if covered > 0 {
                    p { class: "deck-stats-note mt-2",
                        if chancy.is_empty() {
                            "Every Arts cost is always covered."
                        } else if covered == 1 {
                            "1 other Arts cost is always covered."
                        } else {
                            "{covered} other Arts costs are always covered."
                        }
                    }
                }
                if !chancy.is_empty() {
                    p { class: "deck-stats-note mt-2",
                        "Chance to have the right colors as soon as you have enough cheers, or {LATER_TURNS} turns later. This counts 1 cheer per turn, all on the same holomem."
                    }
                }
                if !coverage.named.is_empty() {
                    div { class: "hand-odds mt-4",
                        div { class: "cheer-named-row deck-stats-note",
                            strong { class: "hand-odds-group", "Cheers in card text" }
                            span { "In cheer deck" }
                        }
                        for named in coverage.named.iter() {
                            div {
                                key: "{named.need:?}",
                                class: "cheer-named-row",
                                match &named.need {
                                    CheerNeed::AnyOf(colors) => rsx! {
                                        CheerIcons { colors: colors.clone(), separator: "/" }
                                    },
                                    CheerNeed::OtherThan(color) => rsx! {
                                        CheerIcons { colors: vec![*color], prefix: "Not" }
                                    },
                                }
                                CheerCards {
                                    cards: named.cards.clone(),
                                    card_lang,
                                    image_options,
                                    db,
                                }
                                span {
                                    class: "deck-stats-count",
                                    class: if named.cheers == 0 { "has-text-danger" },
                                    "{named.cheers}"
                                }
                            }
                        }
                    }
                }
                if cheers != CHEER_DECK_SIZE {
                    p { class: "deck-stats-note mt-2",
                        "These odds use your {cheers}-card cheer deck instead of {CHEER_DECK_SIZE} cards."
                    }
                }
            }
        }
    }
}

#[component]
fn CheerIcons(
    colors: Vec<hocg::Color>,
    #[props(default)] separator: &'static str,
    #[props(default)] prefix: &'static str,
) -> Element {
    rsx! {
        span { class: "cheer-icons",
            if !prefix.is_empty() {
                "{prefix}"
            }
            for (idx, color) in colors.into_iter().enumerate() {
                if idx > 0 && !separator.is_empty() {
                    "{separator}"
                }
                img {
                    src: color_icon(color),
                    alt: color_name(color),
                    title: color_name(color),
                }
            }
        }
    }
}

/// The cards behind a row, small enough to fit many of them.
#[component]
fn CheerCards(
    cards: Vec<CommonCard>,
    card_lang: Signal<CardLanguage>,
    image_options: Signal<ImageOptions>,
    db: Signal<CardsDatabase>,
) -> Element {
    let db = db.read();
    let card_type = |card: &CommonCard| card.card_type(&db).unwrap_or(CardType::Main);
    let nav_cards = cards
        .iter()
        .map(|card| (card.clone(), card_type(card)))
        .collect_vec();

    rsx! {
        div { class: "cheer-cards",
            for (card, card_type) in nav_cards.iter().cloned() {
                button {
                    key: "{card.card_number}",
                    r#type: "button",
                    title: card_name(&card, *card_lang.read(), &db),
                    onclick: {
                        let card = card.clone();
                        let nav_cards = nav_cards.clone();
                        move |_| show_card_details(card.clone(), card_type, nav_cards.clone())
                    },
                    CardImg {
                        img: CardImageSource::new(
                            Some(&card),
                            card.image_path(&db, *card_lang.read(), *image_options.read()),
                            card_type,
                            &db,
                        ),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hocg::{
        CardType as Type,
        Color::{self, *},
        Localized,
    };

    fn card(number: &str, amount: u32) -> CommonCard {
        CommonCard {
            card_number: number.into(),
            illustration_idx: None,
            amount,
        }
    }

    fn coverage(holomem: &[(&str, &[&[Color]], &str)], cheers: &[(Color, u32)]) -> CheerCoverage {
        let mut db = CardsDatabase::default();
        let mut deck = CommonDeck {
            name: None,
            oshi: None,
            main_deck: vec![],
            cheer_deck: vec![],
        };
        for (number, costs, text) in holomem {
            let arts = costs.iter().map(|cost| hocg::Art {
                cheers: cost.to_vec(),
                ..Default::default()
            });
            let info = hocg::Card {
                card_number: number.to_string(),
                card_type: Type::HoloMember,
                arts: arts.collect(),
                ability_text: Localized::jp(text.to_string()),
                ..Default::default()
            };
            db.insert(number.to_string(), info);
            deck.main_deck.push(card(number, 4));
        }
        for (color, amount) in cheers {
            let number = format!("{color:?} cheer");
            let info = hocg::Card {
                card_number: number.clone(),
                card_type: Type::Cheer,
                colors: vec![*color],
                ..Default::default()
            };
            db.insert(number.clone(), info);
            deck.cheer_deck.push(card(&number, *amount));
        }
        CheerCoverage::new(&deck, &db)
    }

    fn assert_close(chance: f64, expected: f64) {
        assert!((chance - expected).abs() < 1e-12, "{chance} {expected}");
    }

    #[test]
    fn chance_to_pay_a_cost() {
        let cheers = coverage(&[], &[(Blue, 14), (Red, 6)]);

        assert_close(cheers.cost_chance(&[Blue], 0), 14.0 / 20.0);
        // C(6, 3) / C(20, 3)
        assert_close(cheers.cost_chance(&[Blue], 2), 1.0 - 20.0 / 1140.0);
        // 2 or 3 red cheers in 3: (C(6, 2) * 14 + C(6, 3)) / C(20, 3)
        assert_close(
            cheers.cost_chance(&[Red, Red, Colorless], 0),
            230.0 / 1140.0,
        );
        // one of each color
        assert_close(cheers.cost_chance(&[Red, Blue], 0), 14.0 * 6.0 / 190.0);
        assert_eq!(cheers.cost_chance(&[Colorless, Colorless], 0), 1.0);
    }

    /// Every set of cheers is counted one by one.
    #[test]
    fn chance_to_pay_a_cost_of_several_colors() {
        let deck = [(Blue, 5), (Red, 4), (White, 3)];
        let cheers = coverage(&[], &deck);
        let cards = deck
            .iter()
            .flat_map(|(color, amount)| vec![*color; *amount as usize])
            .collect_vec();

        for cost in [
            vec![Red, Blue, Blue],
            vec![White, Red, Blue, Colorless],
            vec![White, White, Colorless],
        ] {
            for more in [0, 2] {
                let hands = cards.iter().combinations(cost.len() + more).collect_vec();
                let paid = hands.iter().filter(|hand| {
                    [Blue, Red, White].iter().all(|color| {
                        hand.iter().filter(|cheer| **cheer == color).count()
                            >= cost.iter().filter(|cheer| *cheer == color).count()
                    })
                });
                let expected = paid.count() as f64 / hands.len() as f64;
                assert_close(cheers.cost_chance(&cost, more as u32), expected);
            }
        }
    }

    #[test]
    fn costs_that_can_never_be_paid() {
        let cheers = coverage(&[], &[(Blue, 19), (Red, 1)]);
        assert_eq!(cheers.cost_chance(&[Green], 2), 0.0);
        assert_eq!(cheers.cost_chance(&[Red, Red], 2), 0.0);

        // fewer cheers than the cost
        let cheers = coverage(&[], &[(Blue, 2)]);
        assert_eq!(cheers.cost_chance(&[Blue, Colorless, Colorless], 2), 0.0);
        assert_eq!(cheers.cost_chance(&[Blue, Blue], 2), 1.0);
        assert_eq!(coverage(&[], &[]).cost_chance(&[Colorless], 2), 0.0);
    }

    /// The odds are exact when there is nothing left to chance.
    #[test]
    fn one_color_is_always_covered() {
        for cheers in 1..=20 {
            let coverage = coverage(&[], &[(Blue, cheers)]);
            for size in 1..=cheers.min(6) {
                let cost = vec![Blue; size as usize];
                assert_eq!(coverage.cost_chance(&cost, 0), 1.0);
                assert_eq!(coverage.cost_chance(&cost, 2), 1.0);
            }
        }
    }

    #[test]
    fn costs_are_grouped_and_the_hardest_is_first() {
        let coverage = coverage(
            &[
                ("a", &[&[Colorless], &[Colorless, Blue]], ""),
                ("b", &[&[Blue, Colorless], &[Blue, Colorless]], ""),
                ("c", &[&[Green], &[]], ""),
            ],
            &[(Blue, 14), (Red, 6)],
        );

        let arts = coverage
            .arts
            .iter()
            .map(|arts| {
                let cards = arts.cards.iter().map(|card| card.card_number.as_str());
                (arts.cost.clone(), cards.collect_vec())
            })
            .collect_vec();
        assert_eq!(
            arts,
            [
                (vec![Green], vec!["c"]),
                (vec![Blue, Colorless], vec!["a", "b"]),
                (vec![Colorless], vec!["a"]),
            ]
        );
        assert_eq!(coverage.always_covered(), 1);
    }

    #[test]
    fn named_cheers_are_counted() {
        let coverage = coverage(
            &[
                ("a", &[], "このホロメンに赤エールが付いているなら"),
                ("b", &[], "[赤エールか青エール]1枚"),
                ("c", &[], "青以外のエール。緑エール、緑エール"),
            ],
            &[(Blue, 14), (Red, 6)],
        );

        let named = coverage
            .named
            .iter()
            .map(|named| (named.need.clone(), named.cards.len(), named.cheers))
            .collect_vec();
        assert_eq!(
            named,
            [
                (CheerNeed::AnyOf(vec![Green]), 1, 0),
                (CheerNeed::AnyOf(vec![Red]), 1, 6),
                (CheerNeed::OtherThan(Blue), 1, 6),
                (CheerNeed::AnyOf(vec![Red, Blue]), 1, 20),
            ]
        );
    }

    #[test]
    fn cheers_are_found_in_card_texts() {
        let one = |color| CheerNeed::AnyOf(vec![color]);

        // hBP01-091
        assert_eq!(
            cheers_in_text("このホロメンの[緑エールか青エール]1枚をアーカイブできる"),
            [CheerNeed::AnyOf(vec![Green, Blue])]
        );
        assert_eq!(
            cheers_in_text("このホロメンに赤エールと青エールが付いているなら"),
            [one(Red), one(Blue)]
        );
        // hBP09-089, hBP10-020
        for text in ["[緑と青と黄]エールがあるなら", "[緑青黄]エールがあるなら"]
        {
            assert_eq!(cheers_in_text(text), [one(Green), one(Blue), one(Yellow)]);
        }
        // hBP06-048
        assert_eq!(
            cheers_in_text("このホロメンに青以外のエールが付いているなら"),
            [CheerNeed::OtherThan(Blue)]
        );
        // hBP09-108, blue cheers that also count as purple
        assert_eq!(
            cheers_in_text("青エールすべては、紫エールとしても扱う。"),
            [one(Blue)]
        );
        // the color of a holomem, and any cheer
        assert_eq!(
            cheers_in_text("自分のエールデッキの上から1枚を、自分の青ホロメンに送る。"),
            []
        );
    }
}
