//! Import of a list of cards written by hand, in the words players use, e.g.:
//!
//! ```text
//! AZKi:
//! x4 Set 5 Buzz
//! x2 Exciting Night Camping
//! 3 Oozora Police
//! ```
//!
//! A line is imported when it can only be one card. When it could be several, the cards are
//! shown to pick from, and nothing is guessed.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dioxus::prelude::*;
use hocg_fan_sim_assets_model::{self as hocg, CardIllustration, CardsDatabase, ProductsDatabase};
use itertools::Itertools;
use serde::Serialize;

use super::{
    CommonCard, DeckOrPile, ImageOptions,
    picture::pack_cards,
    products::{category_label, product_label, products_by_category},
};
use crate::{
    ALL_CARDS_SORTED, AUTO_SAVE_DECK, CardLanguage, CardType, EventType,
    app_state::use_persisted,
    components::{
        card::{CardImageSource, CardImg},
        card_details::CARD_DETAILS_LANG,
        card_search::normalize,
        search_terms::{Meaning, SearchTerm, is_in_set, is_printed_in, set_code},
    },
    track_event,
    tracker::TrackEvent,
};

/// The most cards shown to pick from for a line.
const MAX_CHOICES: usize = 12;

/// The most copies of a card on a line. A larger number is part of the text.
const MAX_AMOUNT: u32 = 999;

/// A card and its text, as in `ALL_CARDS_SORTED`.
type CardText = (hocg::Card, (String, String));

// ---------------------------------------------------------------------------------------------
// Reading the lines
// ---------------------------------------------------------------------------------------------

/// What a line asks for, without the number of copies.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Query {
    /// Words of the heading above the line, normalized
    heading: Vec<String>,
    /// Words of the line, normalized
    words: Vec<String>,
    /// The set to look in, when the line doesn't say
    set: Option<String>,
}

impl Query {
    /// Identifies the query among the picked cards.
    fn key(&self) -> String {
        format!(
            "{}|{}|{}",
            self.set.as_deref().unwrap_or_default(),
            self.heading.join(" "),
            self.words.join(" ")
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Answer {
    Found(CommonCard),
    /// Several cards to pick from, or one that isn't sure
    Choices {
        /// The first [`MAX_CHOICES`]
        cards: Vec<CommonCard>,
        total: usize,
        /// No card matches all of the line: these match all but a word
        close: bool,
    },
    NotFound,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    /// Line number in the text, from 1
    number: usize,
    text: String,
    amount: u32,
    key: String,
    answer: Answer,
}

impl Line {
    /// The card of the line, if it's known or was picked, with the number of copies.
    fn card(&self, picks: &HashMap<String, String>) -> Option<CommonCard> {
        let card = match &self.answer {
            Answer::Found(card) => card,
            Answer::Choices { cards, .. } => {
                let pick = picks.get(&self.key)?;
                cards.iter().find(|c| c.card_number == *pick)?
            }
            Answer::NotFound => return None,
        };
        Some(CommonCard {
            amount: self.amount,
            ..card.clone()
        })
    }
}

/// The number of copies written before or after the card ("x4", "4x", "x 4", or only "4"
/// before), and the rest of the words.
fn take_amount<'a>(words: &[&'a str]) -> (u32, Vec<&'a str>) {
    let is_x = |word: &str| matches!(word, "x" | "X" | "×");
    let number = |word: &str| word.parse::<u32>().ok().filter(|n| *n <= MAX_AMOUNT);
    let is_hp = |word: &str| word.eq_ignore_ascii_case("hp");
    let with_x = |word: &str| {
        let word = word.trim_matches(['(', ')']);
        word.strip_prefix(['x', 'X', '×'])
            .or(word.strip_suffix(['x', 'X', '×']))
            .and_then(number)
    };
    let two_words = |a: &str, b: &str| {
        if is_x(a) {
            number(b)
        } else if is_x(b) {
            number(a)
        } else {
            None
        }
    };

    if let [a, b, rest @ ..] = words
        && !rest.is_empty()
        && let Some(amount) = two_words(a, b)
    {
        return (amount, rest.to_vec());
    }
    if let [first, rest @ ..] = words
        && !rest.is_empty()
        && !is_hp(rest[0])
        && let Some(amount) = with_x(first).or(number(first))
    {
        return (amount, rest.to_vec());
    }
    if let [rest @ .., a, b] = words
        && !rest.is_empty()
        && let Some(amount) = two_words(a, b)
    {
        return (amount, rest.to_vec());
    }
    if let [rest @ .., last] = words
        && !rest.is_empty()
        && let Some(amount) = with_x(last)
    {
        return (amount, rest.to_vec());
    }
    // without a space: "Amazing PCx1", "hBP07-063x2"
    if let [rest @ .., last] = words
        && let Some((word, amount)) = last.rsplit_once(['x', 'X', '×'])
        && word.chars().count() >= 2
        && let Some(amount) = number(amount)
    {
        return (amount, [rest, &[word]].concat());
    }
    (1, words.to_vec())
}

/// Splits a line with several cards: separated by commas, when each has its number of copies
/// ("3 Nodoka, 2 Bloom Stage"), or by their card numbers ("1x hBP07-067 2x hBP07-069").
fn split_cards<'a>(words: &[&'a str], sets: &[&str]) -> Vec<Vec<&'a str>> {
    let has_amount = |words: &[&str]| take_amount(words).1 != words;
    let ends_with_comma = |word: &str| word.ends_with([',', ';', '、']);
    let parts = words
        .split_inclusive(|w| ends_with_comma(w))
        .map(|part| {
            part.iter()
                .map(|w| w.trim_end_matches([',', ';', '、']))
                .filter(|w| !w.is_empty())
                .collect_vec()
        })
        .filter(|part| !part.is_empty())
        .collect_vec();
    if parts.len() > 1 && parts.iter().all(|part| has_amount(part)) {
        return parts;
    }

    let is_card_number = |word: &str| {
        search_words([word])
            .first()
            .is_some_and(|w| w.contains('-') && set_of_word(set_code(w), sets).is_some())
    };
    let is_amount = |word: &str| has_amount(&[word, "card"]);
    let numbers = words.iter().positions(|w| is_card_number(w)).collect_vec();
    if numbers.len() < 2 {
        return vec![words.to_vec()];
    }
    // what is before the first card, like the name of the holomem, says nothing more
    let amount_before = numbers[0] > 0 && is_amount(words[numbers[0] - 1]);
    let starts = numbers
        .iter()
        .map(|&i| {
            if amount_before && is_amount(words[i - 1]) {
                i - 1
            } else {
                i
            }
        })
        .collect_vec();
    let ends = starts.iter().skip(1).copied().chain([words.len()]);
    starts
        .iter()
        .zip(ends)
        .map(|(&start, end)| words[start..end].to_vec())
        .collect()
}

/// Words to search, without the punctuation around them ("Camping...", "(SR)").
fn search_words<'a>(words: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    words
        .into_iter()
        .map(|word| {
            let end = word.trim_end_matches(|c: char| !c.is_alphanumeric());
            // "-63" is the end of a card number, and "#Singing" a tag
            normalize(
                end.trim_start_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '#'),
            )
        })
        .filter(|word| !word.is_empty())
        .collect()
}

/// The set code a word is, e.g. "hBP07", "bp07" or "SD01".
fn set_of_word<'a>(word: &str, sets: &[&'a str]) -> Option<&'a str> {
    sets.iter().copied().find(|code| {
        let code = code.to_lowercase();
        word == code || code.strip_prefix('h') == Some(word)
    })
}

/// The terms of the words, with the set codes as sets too.
fn terms_of(words: &[String], sets: &[&str]) -> Vec<SearchTerm> {
    let mut terms = SearchTerm::parse_all(words, |code| sets.contains(&code));
    for term in &mut terms {
        if term.meaning == Meaning::Text
            && let Some(code) = set_of_word(&term.typed, sets)
        {
            term.meaning = Meaning::Set(code.to_string());
        }
    }
    terms
}

/// Other spellings of a word that no card has: "Okanyan" for "Oka-nyan", "Sub-PC" for "Sub PC",
/// "gen0" for "Gen 0" or "Nodokas" for "Nodoka".
fn spelled_like_the_cards(word: &str, all_cards: &[CardText]) -> Option<Vec<String>> {
    let is_known = |word: &str| all_cards.iter().any(|(_, (text, _))| text.contains(word));
    if is_known(word) {
        return None;
    }

    let letters = |text: &str| {
        text.chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
    };
    let compact = letters(word);
    let name = all_cards
        .iter()
        .flat_map(|(card, _)| both_languages(&card.name))
        .find(|name| letters(&normalize(name)) == compact);
    if let Some(name) = name {
        return Some(search_words(name.split_whitespace()));
    }

    // at the hyphens, and between letters and digits
    let mut parts = String::new();
    for c in word.chars() {
        let last = parts.chars().last().unwrap_or(' ');
        if c == '-' {
            parts.push(' ');
            continue;
        }
        if last.is_alphabetic() && c.is_ascii_digit() || last.is_ascii_digit() && c.is_alphabetic()
        {
            parts.push(' ');
        }
        parts.push(c);
    }
    let parts = parts.trim();
    if parts != word {
        // together ("gen 0"), so that the number is not looked for alone
        if is_known(parts) {
            return Some(vec![parts.to_string()]);
        }
        if parts.split_whitespace().all(is_known) {
            return Some(parts.split_whitespace().map(String::from).collect());
        }
    }

    let singular = word.strip_suffix("'s").or(word.strip_suffix('s'))?;
    (singular.chars().count() >= 2 && is_known(singular)).then(|| vec![singular.to_string()])
}

/// The terms, with the words that no card has spelled like the cards.
fn respell(terms: Vec<SearchTerm>, all_cards: &[CardText]) -> Vec<SearchTerm> {
    terms
        .into_iter()
        .flat_map(|term| {
            let words = (term.meaning == Meaning::Text)
                .then(|| spelled_like_the_cards(&term.typed, all_cards))
                .flatten();
            match words {
                None => vec![term],
                Some(words) => words
                    .into_iter()
                    .map(|typed| SearchTerm {
                        typed,
                        meaning: Meaning::Text,
                    })
                    .collect(),
            }
        })
        .collect()
}

/// Reads the lines of a list: the text, the number of copies and what to look for.
///
/// A line that ends with ":" is a heading: its words are added to the lines below, up to the
/// next heading, or an empty line after them. A heading that is only a set ("Set 7:") is the set
/// of all the lines below, up to the next set.
fn read_lines(text: &str, set: Option<&str>, sets: &[&str]) -> Vec<(usize, String, u32, Query)> {
    let mut set = set.map(String::from);
    let mut heading: Vec<String> = vec![];
    let mut heading_used = false;
    let mut lines = vec![];
    for (i, text) in text.lines().enumerate() {
        let text = text.trim();
        if text.is_empty() {
            if heading_used {
                heading.clear();
            }
            continue;
        }
        // bullets
        let words = text
            .split_whitespace()
            .skip_while(|w| w.chars().all(|c| matches!(c, '-' | '*' | '•' | '・' | '–')))
            .collect_vec();

        if text.ends_with([':', '：']) {
            let words = search_words(words);
            heading_used = false;
            heading.clear();
            match terms_of(&words, sets).as_slice() {
                [
                    SearchTerm {
                        meaning: Meaning::Set(code),
                        ..
                    },
                ] => set = Some(code.clone()),
                // the parts of a deck: only the oshi and the cheers say something of the cards
                _ if words.iter().any(|w| w == "oshi") => heading.push("oshi".into()),
                _ if words.iter().any(|w| w == "cheer" || w == "cheers") => {
                    heading.push("cheer".into())
                }
                _ if words.iter().any(|w| w == "deck" || w == "main") => {}
                _ => heading = words,
            }
            continue;
        }

        let cards = split_cards(&words, sets);
        let several = cards.len() > 1;
        for card in cards {
            let text = if several {
                card.join(" ")
            } else {
                text.to_string()
            };
            let (amount, words) = take_amount(&card);
            let words = search_words(words);
            if words.is_empty() {
                continue;
            }
            heading_used = true;
            let query = Query {
                heading: heading.clone(),
                words,
                set: set.clone(),
            };
            lines.push((i + 1, text, amount, query));
        }
    }
    lines
}

// ---------------------------------------------------------------------------------------------
// Finding the cards
// ---------------------------------------------------------------------------------------------

/// Keeps the cards with the best score, or all of them when none has any.
fn prefer<S: Ord + Default>(cards: &mut Vec<&CardText>, score: impl Fn(&hocg::Card) -> S) {
    let Some(best) = cards.iter().map(|(c, _)| score(c)).max() else {
        return;
    };
    if best > S::default() {
        cards.retain(|(c, _)| score(c) == best);
    }
}

/// The words of a term, with the name of the card instead of a nickname.
fn said(term: &SearchTerm) -> &str {
    match &term.meaning {
        Meaning::Name(name) => name,
        _ => &term.typed,
    }
}

fn both_languages(text: &hocg::Localized<String>) -> impl Iterator<Item = &String> {
    text.japanese.iter().chain(&text.english)
}

/// The length of the longest name of a skill, an effect or an art of the card in the phrase. An
/// art can have the name of the holomem ("Okayu~"), which says nothing more than the name.
fn ability_named(card: &hocg::Card, phrase: &str) -> usize {
    let phrase = format!(" {phrase} ");
    let card_name = both_languages(&card.name)
        .flat_map(|name| search_words(name.split_whitespace()))
        .collect_vec();
    let skills = card.oshi_skills.iter().map(|s| &s.name);
    let effects = card.keywords.iter().map(|k| &k.name);
    let arts = card.arts.iter().map(|a| &a.name);
    skills
        .chain(effects)
        .chain(arts)
        .flat_map(both_languages)
        .map(|name| search_words(name.split_whitespace()))
        .filter(|name| !name.iter().all(|word| card_name.contains(word)))
        .map(|name| name.join(" "))
        .filter(|name| phrase.contains(&format!(" {name} ")))
        .map(|name| name.len())
        .max()
        .unwrap_or_default()
}

/// Whether the terms name the card: its number, some of its name, or an ability. Without any, the
/// terms are only somewhere in its text, and it may not be the card that was meant.
fn is_named(card: &hocg::Card, terms: &[SearchTerm]) -> bool {
    let number = normalize(&card.card_number);
    terms.iter().any(|term| match &term.meaning {
        Meaning::CardNumber(_) | Meaning::Name(_) => true,
        Meaning::Text => {
            // short words are in many names ("no"), but not the ones in Japanese
            let is_long = term.typed.chars().count() >= 3 || !term.typed.is_ascii();
            (term.typed.contains('-') && number.contains(&term.typed))
                || (is_long
                    && both_languages(&card.name).any(|n| normalize(n).contains(&term.typed)))
        }
        Meaning::Texts(texts) => texts
            .iter()
            .any(|t| both_languages(&card.name).any(|n| normalize(n).contains(t))),
        _ => false,
    }) || ability_named(card, &terms.iter().map(said).join(" ")) > 0
}

/// The cards with all the terms, in the set if there is one. The text of a card mentions other
/// cards and levels, so the cards that *are* what the terms say come before the ones that only
/// mention it.
fn find_cards<'a>(
    all_cards: &'a [CardText],
    terms: &[SearchTerm],
    set: Option<&str>,
) -> Vec<&'a hocg::Card> {
    let mut cards = all_cards
        .iter()
        .filter(|(card, _)| {
            set.is_none_or(|set| card.illustrations.iter().any(|i| is_in_set(i, set)))
        })
        .filter(|(card, (text, _))| {
            terms.iter().all(|term| {
                term.check_card(card, text)
                    || matches!(&term.meaning, Meaning::Set(code)
                        if card.illustrations.iter().any(|i| is_printed_in(i, code)))
            })
        })
        .collect_vec();

    let words = terms
        .iter()
        .flat_map(|t| said(t).split_whitespace())
        .unique()
        .collect_vec();
    let has = |word: &str| words.contains(&word);
    let phrase = terms.iter().map(said).join(" ");

    // the name: the most words of it
    let name_words = |card: &hocg::Card| {
        both_languages(&card.name)
            .map(|name| search_words(name.split_whitespace()))
            .collect_vec()
    };
    prefer(&mut cards, |card| {
        name_words(card)
            .iter()
            .map(|name| {
                // "manager" is in "Manager-chan"
                let found = |word: &&String| word.split('-').any(has) || has(word);
                name.iter().filter(found).count()
            })
            .max()
            .unwrap_or_default()
    });
    // then all of it, or the start of a longer name: "SorAZ" can be short for "SorAZ Celebration"
    let is_all = |card: &hocg::Card| name_words(card).iter().any(|n| n.iter().all(|w| has(w)));
    if cards.iter().any(|(card, _)| is_all(card)) {
        cards.retain(|(card, _)| {
            is_all(card)
                || name_words(card)
                    .iter()
                    .any(|n| n.first().is_some_and(|w| has(w)))
        });
    }
    // the name of a skill, an effect or an art
    prefer(&mut cards, |card| ability_named(card, &phrase));
    // what the terms mean, and not only their text. A set has the cards reprinted in it too
    for term in terms {
        if !matches!(term.meaning, Meaning::Text | Meaning::Set(_))
            && cards.iter().any(|(card, (text, _))| term.means(card, text))
        {
            cards.retain(|(card, (text, _))| term.means(card, text));
        }
    }
    if has("oshi") {
        prefer(&mut cards, |c| {
            c.card_type == hocg::CardType::OshiHoloMember
        });
    }
    for (word, level) in [
        ("debut", hocg::BloomLevel::Debut),
        ("first", hocg::BloomLevel::First),
        ("second", hocg::BloomLevel::Second),
        ("spot", hocg::BloomLevel::Spot),
    ] {
        // the whole term: not the "second" of "go second"
        if terms.iter().any(|t| t.typed == word) {
            prefer(&mut cards, |c| c.bloom_level == Some(level));
        }
    }
    if has("buzz") {
        prefer(&mut cards, |c| c.buzz);
    }
    for (word, effect) in [
        ("collab", hocg::KeywordEffect::Collab),
        ("bloom", hocg::KeywordEffect::Bloom),
        ("gift", hocg::KeywordEffect::Gift),
    ] {
        if has(word) {
            prefer(&mut cards, |c| {
                c.keywords.iter().any(|k| k.effect == effect)
            });
        }
    }
    cards.into_iter().map(|(card, _)| card).collect()
}

/// The printing of a card to use: with the rarity, and from the set, if there are. A text
/// rarely says which one it is, so it's the regular one otherwise.
fn printing(card: &hocg::Card, set: Option<&str>, rarity: Option<&str>) -> CommonCard {
    let has_rarity =
        |i: &CardIllustration| rarity.is_none_or(|r| normalize(&i.rarity.to_string()) == r);
    let in_set = |i: &CardIllustration| set.is_none_or(|set| is_printed_in(i, set));
    let illustrations = || card.illustrations.iter();
    let index = illustrations()
        .position(|i| has_rarity(i) && in_set(i))
        .or_else(|| illustrations().position(has_rarity))
        .unwrap_or_default();
    CommonCard {
        card_number: card.card_number.clone(),
        illustration_idx: Some(index),
        amount: 1,
    }
}

/// Finds the card of a query.
fn answer(query: &Query, all_cards: &[CardText], sets: &[&str]) -> Answer {
    // a set or a card number in the line replaces the default set
    let says_set = |words: &[String]| {
        words
            .iter()
            .any(|w| set_of_word(set_code(w), sets).is_some())
            || terms_of(words, sets)
                .iter()
                .any(|t| matches!(t.meaning, Meaning::Set(_)))
    };
    let default_set = query
        .set
        .as_deref()
        .filter(|_| !says_set(&query.words) && !says_set(&query.heading));

    let to_answer = |cards: Vec<&hocg::Card>, terms: &[SearchTerm], rarity, close: bool| {
        let set = terms
            .iter()
            .find_map(|t| match &t.meaning {
                Meaning::Set(code) => Some(code.as_str()),
                _ => None,
            })
            .or(default_set);
        // the cheers of a color are the same card, with different art
        let same_cheers = cards.iter().all(|c| c.card_type == hocg::CardType::Cheer)
            && cards.iter().map(|c| &c.name).all_equal();
        match cards.as_slice() {
            [] => Answer::NotFound,
            [card, ..] if !close && (cards.len() == 1 || same_cheers) && is_named(card, terms) => {
                Answer::Found(printing(card, set, rarity))
            }
            cards => Answer::Choices {
                cards: cards
                    .iter()
                    .take(MAX_CHOICES)
                    .map(|c| printing(c, set, rarity))
                    .collect(),
                total: cards.len(),
                close,
            },
        }
    };

    let heading = respell(terms_of(&query.heading, sets), all_cards);
    let with_heading =
        |words: &[String]| [heading.clone(), respell(terms_of(words, sets), all_cards)].concat();

    let terms = with_heading(&query.words);
    let cards = find_cards(all_cards, &terms, default_set);

    // the last word, or the first, can be a rarity ("Set 5 Buzz RR", "UR Moona"), unless it's in
    // the name of an ability
    let phrase = terms.iter().map(said).join(" ");
    if !cards.iter().any(|c| ability_named(c, &phrase) > 0)
        && !(query.words.len() == 1 && heading.is_empty())
    {
        let last = query.words.split_last();
        let first = query.words.split_first();
        for (rarity, words) in [last, first].into_iter().flatten() {
            let has_rarity = |c: &&hocg::Card| {
                c.illustrations
                    .iter()
                    .any(|i| normalize(&i.rarity.to_string()) == *rarity)
            };
            if !all_cards.iter().any(|(c, _)| has_rarity(&c)) {
                continue;
            }
            let terms = with_heading(words);
            let mut cards = find_cards(all_cards, &terms, default_set);
            cards.retain(has_rarity);
            if !cards.is_empty() {
                return to_answer(cards, &terms, Some(rarity.as_str()), false);
            }
        }
    }
    if !cards.is_empty() {
        return to_answer(cards, &terms, None, false);
    }

    // a word is wrong: without each of them, but not without the name of the card
    let is_name = |term: &SearchTerm| {
        all_cards.iter().any(|(card, _)| {
            both_languages(&card.name)
                .any(|name| normalize(name).split(' ').any(|w| w == term.typed))
        })
    };
    let close = (heading.len()..terms.len())
        .filter(|i| terms.len() > 1 && !is_name(&terms[*i]))
        .flat_map(|i| {
            let mut terms = terms.clone();
            terms.remove(i);
            find_cards(all_cards, &terms, default_set)
        })
        .unique_by(|c| &c.card_number)
        .collect_vec();
    if close.len() > MAX_CHOICES {
        return Answer::NotFound;
    }
    to_answer(close, &terms, None, true)
}

/// The answers already found, so that only the line being typed is searched.
type Answers = Rc<RefCell<HashMap<Query, Answer>>>;

fn read_list(
    text: &str,
    set: Option<&str>,
    all_cards: &[CardText],
    answers: &Answers,
) -> Vec<Line> {
    if all_cards.is_empty() {
        return vec![];
    }
    let sets = all_cards
        .iter()
        .map(|(card, _)| set_code(&card.card_number))
        .unique()
        .collect_vec();
    let mut answers = answers.borrow_mut();
    read_lines(text, set, &sets)
        .into_iter()
        .map(|(number, text, amount, query)| Line {
            number,
            text,
            amount,
            key: query.key(),
            answer: answers
                .entry(query)
                .or_insert_with_key(|query| answer(query, all_cards, &sets))
                .clone(),
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// UI
// ---------------------------------------------------------------------------------------------

#[component]
pub fn Import(
    mut common_deck: Signal<DeckOrPile>,
    db: Signal<CardsDatabase>,
    products: Signal<ProductsDatabase>,
) -> Element {
    #[derive(Serialize)]
    struct EventData {
        format: &'static str,
        lines: usize,
        choices: usize,
        not_found: usize,
    }
    impl TrackEvent for EventData {
        // the counts change with each edit of the text, so they stay out of the throttle key
        fn key(&self, event_name: &str) -> String {
            format!("{event_name}:{}", self.format)
        }
    }

    let mut text = use_persisted(Some("import.text_list.text".into()), String::new);
    let mut set = use_persisted(Some("import.text_list.set".into()), String::new);
    // the cards picked for the lines that can be several, by query
    let mut picks = use_persisted(
        Some("import.text_list.picks".into()),
        HashMap::<String, String>::new,
    );
    // forgotten when the cards change
    let answers = use_memo(|| {
        let _ = ALL_CARDS_SORTED.read();
        Answers::default()
    });
    let read = move || {
        let set = set.read();
        let set = (!set.is_empty()).then_some(set.as_str());
        read_list(&text.read(), set, &ALL_CARDS_SORTED.read(), &answers.read())
    };
    let lines = use_memo(read);

    // only when something is changed here: the deck can be edited after the import
    let mut import = move || {
        let lines = read();
        let cards = lines
            .iter()
            .filter_map(|l| l.card(&picks.read()))
            .collect_vec();
        if !cards.is_empty() {
            *common_deck.write() = pack_cards(cards, None, false, &db.read());
            AUTO_SAVE_DECK.write().replace(common_deck.read().clone());
        }
        if !lines.is_empty() {
            let count = |f: fn(&Answer) -> bool| lines.iter().filter(|l| f(&l.answer)).count();
            track_event(
                EventType::Import("Text list".into()),
                EventData {
                    format: "Text list",
                    lines: lines.len(),
                    choices: count(|a| matches!(a, Answer::Choices { .. })),
                    not_found: count(|a| *a == Answer::NotFound),
                },
            );
        }
    };

    let lines = lines.read();
    let picks_read = picks.read();
    let imported = lines
        .iter()
        .filter_map(|l| l.card(&picks_read))
        .map(|c| c.amount)
        .collect_vec();
    let copies: u32 = imported.iter().sum();
    let summary = match (copies, lines.len() - imported.len()) {
        (0, _) => String::new(),
        (copies, left) => {
            let noun = if copies == 1 { "card" } else { "cards" };
            let left = match left {
                0 => String::new(),
                left => format!(" {left} left to check."),
            };
            format!("Imported {copies} {noun}.{left}")
        }
    };
    let to_check = lines
        .iter()
        .filter(|l| !matches!(l.answer, Answer::Found(_)))
        .collect_vec();
    let lang = *CARD_DETAILS_LANG.read();
    let db_read = db.read();

    rsx! {
        if !products.read().is_empty() {
            div { class: "field",
                label { "for": "text_list_set", class: "label", "Set" }
                div { class: "control",
                    div { class: "select",
                        select {
                            id: "text_list_set",
                            oninput: move |ev| {
                                set.set(ev.value());
                                import();
                            },
                            option { value: "", selected: set.read().is_empty(), "Any" }
                            for (category, products) in products_by_category(&products.read()) {
                                optgroup {
                                    label: category.map(category_label).unwrap_or_else(|| "Other".into()),
                                    for (code, product) in products {
                                        {
                                            let label = product_label(code, product, CardLanguage::English);
                                            let name = if label.show_code {
                                                format!("{code} - {}", label.label)
                                            } else {
                                                label.label
                                            };
                                            rsx! {
                                                option {
                                                    value: "{code}",
                                                    title: "{label.title}",
                                                    selected: *set.read() == *code,
                                                    "{name}"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                p { class: "help",
                    "For the lines that don't say the set, like when you open a box."
                }
            }
        }

        div { class: "field",
            label { "for": "text_list_text", class: "label", "Cards" }
            div { class: "control",
                textarea {
                    id: "text_list_text",
                    class: "textarea",
                    rows: 8,
                    autocomplete: "off",
                    autocapitalize: "off",
                    spellcheck: "false",
                    placeholder: "AZKi:\nx4 set 5 buzz\nx2 exciting night camping\n\n3 set 7 miko 1st\nhBP01-044 x4",
                    oninput: move |ev| {
                        text.set(ev.value());
                        import();
                    },
                    value: "{text}",
                }
            }
            div { class: "is-flex is-justify-content-space-between is-align-items-center",
                p { class: "help is-success", "{summary}" }
                button {
                    class: "button is-small",
                    disabled: text.read().is_empty(),
                    r#type: "button",
                    onclick: move |_| {
                        text.set(String::new());
                        picks.write().clear();
                    },
                    span { class: "icon",
                        i { class: "fa-solid fa-xmark" }
                    }
                    span { "Clear" }
                }
            }
            p { class: "help",
                "One card per line, in your own words: the name with the set, the level, the effect, or the name of an art. "
                "A line that ends with \":\" goes with the lines below it."
            }
        }

        if !to_check.is_empty() {
            article { class: "message is-warning",
                div { class: "message-header",
                    p { "Check these lines" }
                }
                div { class: "message-body",
                    for (i , line) in to_check.into_iter().enumerate() {
                        div { key: "{i}-{line.key}", class: "block",
                            p {
                                strong { "Line {line.number}: " }
                                "{line.text}"
                            }
                            if let Answer::Choices { cards, total, close } = &line.answer {
                                p { class: "help",
                                    if *close {
                                        "No card matches all of it. Is it one of these?"
                                    } else if *total > cards.len() {
                                        "{total} cards match: add words, or pick one of the first {cards.len()}."
                                    } else if *total == 1 {
                                        "Is it this card?"
                                    } else {
                                        "{total} cards match: pick one."
                                    }
                                }
                                div { class: "text-list-choices",
                                    for card in cards {
                                        {
                                            let card_type = card.card_type(&db_read).unwrap_or(CardType::Main);
                                            let img = CardImageSource::new(
                                                Some(card),
                                                card.image_path(&db_read, lang, ImageOptions::card_details()),
                                                card_type,
                                                &db_read,
                                            );
                                            let name = card
                                                .card_info(&db_read)
                                                .and_then(|c| both_languages(&c.name).last())
                                                .cloned()
                                                .unwrap_or_default();
                                            let number = card.card_number.clone();
                                            let picked = picks_read.get(&line.key) == Some(&number);
                                            let line_key = line.key.clone();
                                            rsx! {
                                                button {
                                                    key: "{number}",
                                                    r#type: "button",
                                                    class: "text-list-choice",
                                                    class: if picked { "is-picked" },
                                                    title: "{name} ({number})",
                                                    "aria-label": "{name} ({number})",
                                                    "aria-pressed": if picked { "true" } else { "false" },
                                                    onclick: move |_| {
                                                        picks.write().insert(line_key.clone(), number.clone());
                                                        import();
                                                    },
                                                    CardImg { img }
                                                    span { "{card.card_number}" }
                                                }
                                            }
                                        }
                                    }
                                }
                            } else {
                                p { class: "help is-danger", "No card found." }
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
    use crate::components::card_search::prepare_text_cache;
    use hocg::CardOrderingOptions;

    fn with_text(db: CardsDatabase) -> Vec<CardText> {
        let order = CardOrderingOptions::default();
        let mut cards = db.values().collect_vec();
        cards.sort_by_key(|c| order.for_card(c));
        cards
            .into_iter()
            .cloned()
            .map(|card| {
                let text = prepare_text_cache(&card);
                (card, text)
            })
            .collect()
    }

    fn fixture_cards() -> Vec<CardText> {
        with_text(serde_json::from_str(include_str!("testdata/csv_cards.json")).unwrap())
    }

    fn lines_of(text: &str, set: Option<&str>, cards: &[CardText]) -> Vec<Line> {
        read_list(text, set, cards, &Answers::default())
    }

    /// The answer to a line: the card number, "?" and the choices, or "-".
    fn answer_text(line: &Line) -> String {
        match &line.answer {
            Answer::Found(card) => card.card_number.clone(),
            Answer::Choices {
                cards,
                total,
                close,
            } => format!(
                "{}{total}: {}",
                if *close { "~" } else { "?" },
                cards.iter().map(|c| &c.card_number).join(" ")
            ),
            Answer::NotFound => "-".into(),
        }
    }

    #[test]
    fn number_of_copies() {
        let amount = |text: &str| {
            let words = text.split_whitespace().collect_vec();
            let (amount, rest) = take_amount(&words);
            (amount, rest.join(" "))
        };
        for text in [
            "x4 Set 5 Buzz",
            "x 4 Set 5 Buzz",
            "4x Set 5 Buzz",
            "4 x Set 5 Buzz",
            "4 Set 5 Buzz",
            "×4 Set 5 Buzz",
            "Set 5 Buzz x4",
            "Set 5 Buzz x 4",
            "Set 5 Buzz (x4)",
            "Set 5 Buzzx4",
        ] {
            assert_eq!(amount(text), (4, "Set 5 Buzz".into()), "{text}");
        }
        // not a number of copies
        for text in [
            "AZKi set 7",
            "AZKi -63",
            "1st AZKi",
            "190 hp AZKi",
            "4",
            "x4",
        ] {
            assert_eq!(amount(text), (1, text.into()));
        }
    }

    #[test]
    fn several_cards_on_a_line() {
        let split = |text: &str| {
            let words = text.split_whitespace().collect_vec();
            split_cards(&words, &["hBP07", "hSD01"])
                .into_iter()
                .map(|w| w.join(" "))
                .collect_vec()
        };
        assert_eq!(
            split("3 Nodoka, SorAZ x3, 2x Bloom Stage"),
            ["3 Nodoka", "SorAZ x3", "2x Bloom Stage"]
        );
        assert_eq!(
            split("4x Nodokas, 3 SorAz, Amazing PCx1"),
            ["4x Nodokas", "3 SorAz", "Amazing PCx1"]
        );
        assert_eq!(
            split("AZKi 1x hBP07-067 2x hBP07-069 2 hSD01-009"),
            ["1x hBP07-067", "2x hBP07-069", "2 hSD01-009"]
        );
        assert_eq!(
            split("hBP07-067 AZKi x1 hBP07-069 AZKi x2"),
            ["hBP07-067 AZKi x1", "hBP07-069 AZKi x2"]
        );
        // one card
        for text in [
            "2x So, That Makes You My Enemy",
            "set 7, AZKi, debut",
            "bp07-067 AZKi x4",
        ] {
            assert_eq!(split(text), [text]);
        }
    }

    #[test]
    fn headings() {
        let read = |text: &str| {
            read_lines(text, Some("hBP01"), &["hBP01", "hBP07"])
                .into_iter()
                .map(|(number, _, amount, q)| {
                    let set = q.set.unwrap();
                    format!(
                        "{number} {set} x{amount} {}|{}",
                        q.heading.join(" "),
                        q.words.join(" ")
                    )
                })
                .collect_vec()
        };
        assert_eq!(
            read(
                "AZKi:\n\n- x2 debut\n* 1st\n\nPolice…\nSet 7:\nSora：\n2nd\nMain deck:\nMio\nOshi:\nSuisei"
            ),
            [
                "3 hBP01 x2 azki|debut",
                "4 hBP01 x1 azki|1st",
                "6 hBP01 x1 |police",
                "9 hBP07 x1 sora|2nd",
                "11 hBP07 x1 |mio",
                "13 hBP07 x1 oshi|suisei",
            ]
        );
    }

    #[test]
    fn finds_the_card_of_each_line() {
        let cards = fixture_cards();
        let found = |text: &str| {
            lines_of(text, None, &cards)
                .iter()
                .map(answer_text)
                .collect_vec()
        };
        assert_eq!(
            found(
                "Suisei:\noshi\n2nd\n\nSet 1 Sora debut\nmio -26\nhBP08-068\nbp08 ina debut\nwhite cheer x10"
            ),
            [
                "hBP01-007",
                "hBP01-081",
                "hBP01-021",
                "hBP02-026",
                "hBP08-068",
                "hBP08-068",
                "hY01-001"
            ]
        );
        // several cards, a wrong word, and nothing
        assert_eq!(found("suisei"), ["?2: hBP01-007 hBP01-081"]);
        assert_eq!(found("mio debut"), ["~1: hBP02-026"]);
        assert_eq!(found("zzz"), ["-"]);
        // only in the text of the card
        assert_eq!(found("shuffle cheer 1st"), ["?1: hBP02-026"]);
    }

    #[test]
    fn the_set_is_for_the_lines_that_do_not_say_it() {
        let cards = fixture_cards();
        let found = |text: &str| answer_text(&lines_of(text, Some("hBP01"), &cards)[0]);
        assert_eq!(found("suisei 2nd"), "hBP01-081");
        assert_eq!(found("mio 1st"), "-");
        for text in ["set 2 mio 1st", "bp02 mio 1st", "hBP02-026", "bp02-026 mio"] {
            assert_eq!(found(text), "hBP02-026", "{text}");
        }
    }

    #[test]
    fn rarity_picks_the_printing() {
        let cards = fixture_cards();
        let rarity = |text: &str| {
            let Answer::Found(card) = &lines_of(text, None, &cards)[0].answer else {
                panic!("{text} is not found");
            };
            let (info, _) = cards
                .iter()
                .find(|(c, _)| c.card_number == card.card_number)
                .unwrap();
            info.illustrations[card.illustration_idx.unwrap()]
                .rarity
                .to_string()
        };
        assert_eq!(rarity("suisei oshi"), "OSR");
        assert_eq!(rarity("suisei oshi OUR"), "OUR");
        assert_eq!(rarity("suisei oshi (our) x2"), "OUR");
        assert_eq!(rarity("OUR suisei"), "OUR");
    }

    #[test]
    fn picked_cards_are_imported() {
        let cards = fixture_cards();
        let lines = lines_of("suisei x3", None, &cards);
        let mut picks = HashMap::new();
        assert_eq!(lines[0].card(&picks), None);
        picks.insert(lines[0].key.clone(), "hBP01-081".to_string());
        let card = lines[0].card(&picks).unwrap();
        assert_eq!((card.card_number.as_str(), card.amount), ("hBP01-081", 3));
        // not for another line
        assert_eq!(lines_of("suisei set 1", None, &cards)[0].card(&picks), None);
    }

    /// The notes of a player, and the name of an ability of every holomem, in a whole database.
    /// Set `HOCG_CARDS_JSON` as in `csv::tests::round_trip_full_database` to run it.
    #[test]
    fn full_database() {
        let Ok(path) = std::env::var("HOCG_CARDS_JSON") else {
            eprintln!("HOCG_CARDS_JSON not set, skipping the lines of the full database");
            return;
        };
        let db: CardsDatabase =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let cards = with_text(db);

        let notes = "Azki:\nx1 Set 1 collab debut\nx4 Set 5 Buzz\nx 4 Set 7 go second debut\n\n\
            Exciting Night Camping AZKi\nrestore 30 AZKi 1st\nSet 7 Collab debut Azki\n\
            dice rolling debut azki\ncollab debut azki\nbp07-063\n3 Pioneers\nLet’s go Pioneers Azki\n\
            Kiara debut\nset 7 azki debut";
        for line in lines_of(notes, None, &cards) {
            eprintln!("{:<32} x{} {}", line.text, line.amount, answer_text(&line));
        }
        for (text, number) in [
            ("Azki:\nx4 Set 5 Buzz", "hBP05-024"),
            ("Azki:\nx 4 Set 7 go second debut", "hBP07-063"),
            ("Exciting Night Camping AZKi", "hBP07-063"),
            ("restore 30 AZKi 1st", "hBP07-066"),
            // "Zzz..." is an effect of Choco
            ("zzz", "hBP05-053"),
        ] {
            assert_eq!(answer_text(&lines_of(text, None, &cards)[0]), number);
        }
        // words, spellings and nicknames of deck guides and forums
        for (text, number) in [
            ("4x Nodokas", "hSD01-016"),
            ("4x Managers", "hSD01-017"),
            ("Mane-chan x2", "hSD01-017"),
            ("Amazing PCx1", "hSD01-019"),
            ("Basic PC", "hBP01-104"),
            ("ふつパソ", "hBP01-104"),
            ("Sub-PC", "hSD01-018"),
            ("Favourite PC", "hBP06-085"),
            ("Okanyan", "hSD03-013"),
            ("Cross-impact", "hBP07-095"),
            ("teki", "hBP01-108"),
            ("Tekidane", "hBP01-108"),
            ("Buhi", "hBP07-099"),
            ("2x Watamech", "hBP07-094"),
            ("totsu", "hBP03-088"),
            ("Papa Quits his Job", "hBP08-094"),
            ("Gen0 Top 4", "hBP03-092"),
            ("Kanata OUR", "hBP01-001"),
            ("Kronii 1st vanilla", "hBP01-093"),
            ("Raden go 2nd debut", "?2: hSD15-004 hBP10-047"),
            ("azki 190hp 2nd", "hSD01-011"),
            ("azki 190 hp", "?2: hSD01-011 hBP07-065"),
            // can be the holomem, or short for "SorAZ Celebration"
            ("3 SorAz", "?2: hSD01-013 hBP05-080"),
            ("UR Moona", "?3: hBP01-091 hBP06-053 hBP09-062"),
        ] {
            let line = &lines_of(text, None, &cards)[0];
            assert_eq!(answer_text(line), number, "{text}");
        }
        let singles = lines_of("Azki 1x hBP07-067 2x hBP07-069 4x hSD01-016", None, &cards);
        assert_eq!(
            singles
                .iter()
                .map(|l| (l.amount, answer_text(l)))
                .collect_vec(),
            [
                (1, "hBP07-067".into()),
                (2, "hBP07-069".into()),
                (4, "hSD01-016".into())
            ]
        );
        // in the set of the box
        let line = &lines_of("AZKi -63", Some("hBP07"), &cards)[0];
        assert_eq!(answer_text(line), "hBP07-063");

        // every card of a holomem at a level is a choice, by any word of the name
        let levels = [
            ("debut", hocg::BloomLevel::Debut),
            ("1st", hocg::BloomLevel::First),
            ("2nd", hocg::BloomLevel::Second),
        ];
        let words_of = |card: &hocg::Card| {
            let name = card.name.english.clone().unwrap_or_default();
            search_words(name.split_whitespace())
        };
        let holomems = cards
            .iter()
            .filter_map(|(c, _)| Some((c.bloom_level?, words_of(c))))
            .collect_vec();
        for (word, (level_word, level)) in holomems
            .iter()
            .flat_map(|(_, words)| words)
            .unique()
            .cartesian_product(levels)
        {
            let expected = holomems
                .iter()
                .filter(|(l, words)| *l == level && words.contains(word))
                .count();
            let text = format!("{word} {level_word}");
            let total = match &lines_of(&text, None, &cards)[0].answer {
                Answer::Found(_) => 1,
                Answer::Choices { total, .. } => *total,
                Answer::NotFound => 0,
            };
            assert!(total >= expected, "{text}: {total} of {expected} cards");
        }

        let start = std::time::Instant::now();
        let (mut total, mut found, mut wrong) = (0, 0, vec![]);
        for (card, _) in &cards {
            let Some(ability) = (card.keywords.iter().map(|k| &k.name))
                .chain(card.arts.iter().map(|a| &a.name))
                .find_map(|n| n.english.clone())
            else {
                continue;
            };
            let text = format!("{ability} {}", card.name.english.clone().unwrap());
            total += 1;
            let line = &lines_of(&text, None, &cards)[0];
            match &line.answer {
                Answer::Found(c) if c.card_number == card.card_number => found += 1,
                Answer::Choices { cards, close, .. }
                    if !close && cards.iter().any(|c| c.card_number == card.card_number) => {}
                _ => wrong.push(format!(
                    "{} {text}: {}",
                    card.card_number,
                    answer_text(line)
                )),
            }
        }
        eprintln!(
            "{found}/{total} by ability in {:?}, wrong: {wrong:#?}",
            start.elapsed()
        );
        assert!(wrong.is_empty());
        assert!(found * 100 >= total * 98);
    }
}
