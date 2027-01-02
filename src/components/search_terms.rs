//! The words players use for cards, for the card search and the text list import: "set 7",
//! "1st", "go second"...

use hocg_fan_sim_assets_model as hocg;

use super::card_search::normalize;
use crate::{CardLanguage, sources::products::product_codes};

/// What players call things that the cards word differently: the words typed, and the texts to
/// look for on the cards. The first that matches is used, so the longest ones come first.
const PLAYER_TERMS: &[(&[&str], &[&str])] = &[
    (&["go", "second"], WENT_SECOND),
    (&["going", "second"], WENT_SECOND),
    (&["go-second"], WENT_SECOND),
    (&["go", "2nd"], WENT_SECOND),
    (&["going", "2nd"], WENT_SECOND),
    (&["dice", "rolling"], ROLL_A_DIE),
    (&["dice", "roll"], ROLL_A_DIE),
    (&["rolling", "dice"], ROLL_A_DIE),
    (&["roll", "dice"], ROLL_A_DIE),
    (&["dice"], ROLL_A_DIE),
    (&["heal"], &["restore"]),
    (&["unlimited"], ANY_NUMBER),
    (&["unlim"], ANY_NUMBER),
    (&["ping"], &["special damage", "特殊ダメージ"]),
    (&["top4"], &["top 4 cards", "上から4枚"]),
    (&["favourite"], &["favorite"]),
];
const WENT_SECOND: &[&str] = &["went second", "後攻"];
const ROLL_A_DIE: &[&str] = &["a die", "サイコロ"];
const ANY_NUMBER: &[&str] = &[
    "any number of this holomem in the deck",
    "このホロメンはデッキに何枚でも入れられる",
];

/// Nicknames of cards that the name doesn't have, as seen in deck guides and forums: the words
/// typed, and the name in the database. Fan translations from before the English release are
/// common. The longest ones come first.
const NICKNAMES: &[(&[&str], &str)] = &[
    (
        &["papa", "quits", "his", "job"],
        "Dad's Going to Quit His Job",
    ),
    (&["basic", "pc"], "Normal PC"),
    (&["ふつパソ"], "ふつうのパソコン"),
    (&["mane-chan"], "Manager-chan"),
    (&["manechan"], "Manager-chan"),
    (&["tekidane"], "So, That Makes You My Enemy"),
    (&["teki"], "So, That Makes You My Enemy"),
    (&["buhi"], "Oink!"),
    (&["watamech"], "Borderline Evil Robot"),
    (&["biboo"], "Koseki Bijou"),
    (&["kanatan"], "Amane Kanata"),
];

/// The code before the "-" of a card number, e.g. "hBP07".
pub fn set_code(card_number: &str) -> &str {
    card_number.split('-').next().unwrap_or_default()
}

/// Whether a printing is in a set: a card of the set, or a card of another set reprinted in it.
pub fn is_in_set(illust: &hocg::CardIllustration, code: &str) -> bool {
    set_code(&illust.card_number) == code || is_printed_in(illust, code)
}

/// Whether a printing is in the packs or the deck of a set.
pub fn is_printed_in(illust: &hocg::CardIllustration, code: &str) -> bool {
    [CardLanguage::Japanese, CardLanguage::English]
        .into_iter()
        .any(|language| product_codes(illust, language).iter().any(|c| c == code))
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub enum Meaning {
    /// Nothing more than the text
    Text,
    /// "set 7"
    Set(String),
    /// "1st", "2nd"
    BloomLevel(hocg::BloomLevel),
    /// "-63": the end of a card number, without the set
    CardNumber(u32),
    /// "190hp"
    Hp(u32),
    /// "vanilla": a holomem without any effect
    Vanilla,
    /// "start deck": the cards of any start deck
    StartDeck,
    /// The name of a card, normalized
    Name(String),
    /// Any of these texts, normalized
    Texts(Vec<String>),
}

/// Words describing a card. Whatever they mean, they are searched as text too, e.g. "1st" also
/// finds the effects about 1st holomems.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct SearchTerm {
    /// The words as typed, normalized
    pub typed: String,
    pub meaning: Meaning,
}

impl SearchTerm {
    /// How many words a term can have.
    pub const MAX_WORDS: usize = 4;

    /// The term at the start of normalized words, and how many of them it takes. `None` when
    /// the first word is only text.
    pub fn parse(words: &[String], is_set: impl Fn(&str) -> bool) -> Option<(Self, usize)> {
        let number = |text: &str| {
            text.chars()
                .all(|c| c.is_ascii_digit())
                .then(|| text.parse::<u32>().ok())
                .flatten()
        };
        let set = |text: &str| {
            let code = format!("hBP{:02}", number(text)?);
            is_set(&code).then_some(Meaning::Set(code))
        };

        let term_len = |term: &[&str]| {
            let found = term.len() <= words.len()
                && term.iter().zip(words).all(|(t, w)| normalize(t) == *w);
            found.then_some(term.len())
        };

        let first = words.first()?.as_str();
        let second = words.get(1).map(String::as_str);
        let (meaning, len) = if first == "set" {
            (set(words.get(1)?)?, 2)
        } else if let Some(meaning) = first.strip_prefix("set").and_then(set) {
            (meaning, 1)
        } else if first == "1st" {
            (Meaning::BloomLevel(hocg::BloomLevel::First), 1)
        } else if first == "2nd" {
            (Meaning::BloomLevel(hocg::BloomLevel::Second), 1)
        } else if let Some(text) = first.strip_prefix('-')
            // a single digit is more likely a cost, e.g. "[holo Power: -2]"
            && text.len() >= 2
            && let Some(number) = number(text)
        {
            (Meaning::CardNumber(number), 1)
        } else if let Some(hp) = first.strip_suffix("hp").or(first.strip_prefix("hp"))
            && !hp.is_empty()
            && let Some(hp) = number(hp)
        {
            (Meaning::Hp(hp), 1)
        } else if second == Some("hp")
            && !first.is_empty()
            && let Some(hp) = number(first)
        {
            (Meaning::Hp(hp), 2)
        } else if first == "vanilla" || first == normalize("バニラ") {
            (Meaning::Vanilla, 1)
        } else if matches!(first, "start" | "starter") && second == Some("deck") {
            (Meaning::StartDeck, 2)
        } else if let Some((name, len)) = NICKNAMES
            .iter()
            .find_map(|(term, name)| Some((name, term_len(term)?)))
        {
            (Meaning::Name(normalize(name)), len)
        } else {
            let (texts, len) = PLAYER_TERMS
                .iter()
                .find_map(|(term, texts)| Some((texts, term_len(term)?)))?;
            let texts = texts.iter().map(|t| normalize(t)).collect();
            (Meaning::Texts(texts), len)
        };
        let typed = words[..len].join(" ");
        Some((SearchTerm { typed, meaning }, len))
    }

    /// All the terms of normalized words, the ones that are only text included.
    pub fn parse_all(words: &[String], is_set: impl Fn(&str) -> bool) -> Vec<Self> {
        let mut terms = vec![];
        let mut rest = words;
        while let Some(word) = rest.first() {
            let (term, len) = Self::parse(rest, &is_set).unwrap_or_else(|| {
                let term = SearchTerm {
                    typed: word.clone(),
                    meaning: Meaning::Text,
                };
                (term, 1)
            });
            terms.push(term);
            rest = &rest[len..];
        }
        terms
    }

    /// Whether the card is what the term means, and doesn't only have it in its text.
    /// `text_cache` is its normalized text.
    pub fn means(&self, card: &hocg::Card, text_cache: &str) -> bool {
        match &self.meaning {
            Meaning::Text => false,
            Meaning::Set(code) => set_code(&card.card_number) == code,
            Meaning::BloomLevel(level) => card.bloom_level == Some(*level),
            Meaning::CardNumber(number) => card
                .card_number
                .split_once('-')
                .is_some_and(|(_, n)| n.parse() == Ok(*number)),
            Meaning::Hp(hp) => card.hp == *hp,
            Meaning::Vanilla => is_vanilla(card, text_cache),
            Meaning::StartDeck => set_code(&card.card_number).starts_with("hSD"),
            Meaning::Name(name) => [&card.name.japanese, &card.name.english]
                .into_iter()
                .flatten()
                .any(|n| normalize(n) == *name),
            Meaning::Texts(texts) => texts.iter().any(|t| text_cache.contains(t)),
        }
    }

    /// Whether the term describes the card, by what it means or in its text.
    pub fn check_card(&self, card: &hocg::Card, text_cache: &str) -> bool {
        self.means(card, text_cache)
            || match &self.meaning {
                // "ping" is not in "helping"
                Meaning::Texts(_) | Meaning::Name(_) => text_cache
                    .match_indices(&self.typed)
                    .any(|(i, _)| !text_cache[..i].ends_with(|c: char| c.is_ascii_alphanumeric())),
                // "Restore 30 HP" and "HP30回復"
                Meaning::Hp(hp) => {
                    text_cache.contains(&format!("{hp} hp"))
                        || text_cache.contains(&format!("hp{hp}"))
                }
                _ => text_cache.contains(&self.typed),
            }
    }

    /// Whether the term describes the printing, for what the printings of a card don't share.
    pub fn check_illustration(&self, illust: &hocg::CardIllustration) -> bool {
        matches!(&self.meaning, Meaning::Set(code) if is_printed_in(illust, code))
            || illustration_texts(illust).any(|t| normalize(t).contains(&self.typed))
    }
}

/// A holomem with nothing but its arts. The ones that can be any number in a deck have their own
/// word ("unlimited").
fn is_vanilla(card: &hocg::Card, text_cache: &str) -> bool {
    card.card_type == hocg::CardType::HoloMember
        && card.keywords.is_empty()
        && card.arts.iter().all(|a| a.ability_text.is_none())
        && !ANY_NUMBER
            .iter()
            .any(|t| text_cache.contains(&normalize(t)))
}

/// The texts to search that are specific to a printing.
pub fn illustration_texts(illust: &hocg::CardIllustration) -> impl Iterator<Item = &String> {
    // Illustrator
    illust.illustrator.iter().chain(
        // How the printing was distributed (promos, prizes, PR packs)
        [
            &illust.promo_sources.japanese,
            &illust.promo_sources.english,
        ]
        .into_iter()
        .flatten()
        .flatten(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use itertools::Itertools;

    #[test]
    fn words_to_terms() {
        let parse = |text: &str| {
            let words = text.split_whitespace().map(normalize).collect_vec();
            SearchTerm::parse_all(&words, |code| code == "hBP07")
        };
        let typed = |text: &str| parse(text).into_iter().map(|t| t.typed).collect_vec();

        assert_eq!(
            typed("Set 7 Go Second debut AZKi"),
            ["set 7", "go second", "debut", "azki"]
        );
        assert_eq!(typed("dice rolling debut"), ["dice rolling", "debut"]);
        assert_eq!(typed("heal 40 unlim"), ["heal", "40", "unlim"]);
        assert_eq!(parse("set７")[0].meaning, Meaning::Set("hBP07".into()));
        assert_eq!(parse("-063")[0].meaning, Meaning::CardNumber(63));
        assert_eq!(parse("190hp")[0].meaning, Meaning::Hp(190));
        assert_eq!(typed("190 HP 2nd"), ["190 hp", "2nd"]);
        assert_eq!(typed("Raden go 2nd debut"), ["raden", "go 2nd", "debut"]);
        assert_eq!(typed("Koyori start deck"), ["koyori", "start deck"]);
        assert_eq!(parse("1st バニラ")[1].meaning, Meaning::Vanilla);
        assert_eq!(
            parse("Papa quits his job")[0].meaning,
            Meaning::Name("dad's going to quit his job".into())
        );
        // not a set, a cost, unfinished, or another word
        for text in [
            "set 99",
            "set",
            "power: -2",
            "go",
            "settings",
            "hp",
            "start",
        ] {
            assert!(
                parse(text).iter().all(|t| t.meaning == Meaning::Text),
                "{text}"
            );
        }
    }
}
