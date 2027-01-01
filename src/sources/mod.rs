use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
};

use hocg_fan_sim_assets_model::{
    self as hocg, CardIllustration, CardOrderingOptions, CardsDatabase,
};
use hocg_fan_sim_prices_model::Price;
use indexmap::IndexMap;
use itertools::Itertools;
use jiff::Timestamp;
use price_check::PriceCache;
use serde::{Deserialize, Serialize};

use crate::{
    CardLanguage, CardType,
    sources::price_check::{PriceCacheKey, PriceCheckService},
};

pub mod csv;
pub mod deck_file;
pub mod deck_log;
pub mod edit_deck;
pub mod holoburi;
pub mod holodelta;
pub mod oshipocket;
pub mod picture;
pub mod price_check;
pub mod products;
pub mod proxy_sheets;
pub mod starter_decks;
pub mod tabletop_sim;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeckType {
    StarterDecks,
    DeckLog,
    HoloDelta,
    TabletopSim,
    HoloBuri,
    OshiPocket,
    ProxySheets,
    PriceCheck,
    Csv,
    Picture,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CommonCard {
    pub card_number: String,
    pub illustration_idx: Option<usize>,
    pub amount: u32,
}

impl CommonCard {
    fn from_card_number_and_illustration_idx(
        card_number: String,
        illustration_idx: usize,
        amount: u32,
    ) -> Self {
        CommonCard {
            illustration_idx: Some(illustration_idx),
            card_number,
            amount,
        }
    }

    pub fn from_card_illustration(
        card: &CardIllustration,
        amount: u32,
        db: &CardsDatabase,
    ) -> Self {
        let found: Option<_> = db
            // this is a clean card number, will be a valid key in the database
            .get(&card.card_number)
            .and_then(|c| c.illustrations.iter().enumerate().find(|(_, c)| *c == card));
        if let Some((idx, card)) = found {
            CommonCard::from_card_number_and_illustration_idx(card.card_number.clone(), idx, amount)
        } else {
            CommonCard {
                card_number: card.card_number.clone(),
                illustration_idx: None,
                amount,
            }
        }
    }

    pub fn from_manage_id(manage_id: (CardLanguage, u32), amount: u32, db: &CardsDatabase) -> Self {
        let found: Option<_> = db
            .values()
            .flat_map(|c| c.illustrations.iter().enumerate())
            .find(|(_, c)| {
                c.manage_id
                    .value(manage_id.0.into())
                    .iter()
                    .flatten()
                    .any(|m| *m == manage_id.1)
            });
        if let Some((idx, card)) = found {
            CommonCard::from_card_number_and_illustration_idx(card.card_number.clone(), idx, amount)
        } else {
            CommonCard {
                card_number: "UNKNOWN".into(),
                illustration_idx: None,
                amount,
            }
        }
    }

    pub fn from_card_number(card_number: String, amount: u32, db: &CardsDatabase) -> Self {
        let found: Option<_> = db
            .values()
            // this card number could be in any case
            .filter(|c| c.card_number.eq_ignore_ascii_case(&card_number))
            .flat_map(|c| c.illustrations.iter().enumerate())
            .next();
        if let Some((idx, card)) = found {
            CommonCard::from_card_number_and_illustration_idx(card.card_number.clone(), idx, amount)
        } else {
            CommonCard {
                card_number,
                illustration_idx: None,
                amount,
            }
        }
    }

    pub fn from_card_number_and_manage_id(
        card_number: String,
        manage_id: (CardLanguage, u32),
        amount: u32,
        db: &CardsDatabase,
    ) -> Self {
        let found: Option<_> = db
            .values()
            // this card number could be in any case
            .filter(|c| c.card_number.eq_ignore_ascii_case(&card_number))
            .flat_map(|c| c.illustrations.iter().enumerate())
            .find(|(_, c)| {
                c.manage_id
                    .value(manage_id.0.into())
                    .iter()
                    .flatten()
                    .any(|m| *m == manage_id.1)
            });
        if let Some((idx, card)) = found {
            CommonCard::from_card_number_and_illustration_idx(card.card_number.clone(), idx, amount)
        } else {
            // default to basic rarity if not found
            CommonCard::from_card_number(card_number, amount, db)
        }
    }

    pub fn from_card_number_and_delta_art_index(
        card_number: String,
        delta_art_index: u32,
        amount: u32,
        db: &CardsDatabase,
    ) -> Self {
        let found: Option<_> = db
            .values()
            // this card number could be in any case
            .filter(|c| c.card_number.eq_ignore_ascii_case(&card_number))
            .flat_map(|c| c.illustrations.iter().enumerate())
            .find(|(_, c)| c.delta_art_index == Some(delta_art_index));
        if let Some((idx, card)) = found {
            CommonCard::from_card_number_and_illustration_idx(card.card_number.clone(), idx, amount)
        } else {
            // default to basic rarity if not found
            CommonCard::from_card_number(card_number, amount, db)
        }
    }

    pub fn from_card_number_and_holoburi_art_key(
        card_number: String,
        art_key: Option<&str>,
        amount: u32,
        db: &CardsDatabase,
    ) -> Self {
        let found: Option<_> = art_key.and_then(|art_key| {
            db.values()
                // this card number could be in any case
                .filter(|c| c.card_number.eq_ignore_ascii_case(&card_number))
                .flat_map(|c| c.illustrations.iter().enumerate())
                .find(|(_, c)| c.holoburi_art_key.as_deref() == Some(art_key))
        });
        if let Some((idx, card)) = found {
            CommonCard::from_card_number_and_illustration_idx(card.card_number.clone(), idx, amount)
        } else {
            // no art key, or an unknown one: default to basic rarity
            CommonCard::from_card_number(card_number, amount, db)
        }
    }

    pub fn first_manage_id(&self, language: CardLanguage, db: &CardsDatabase) -> Option<u32> {
        self.card_illustration(db)?
            .manage_id
            .value(language.into())
            .iter()
            .flatten()
            .copied()
            .next()
    }

    pub fn delta_art_index(&self, db: &CardsDatabase) -> u32 {
        if let Some(c) = self.card_illustration(db) {
            if let Some(delta_art_index) = c.delta_art_index {
                return delta_art_index;
            }

            let card = self.card_info(db).expect("card already found");

            // fallback to a similar card
            if let Some(delta_art_index) = card
                .illustrations
                .iter()
                .find(|i| i.similarity_index == c.similarity_index)
                .and_then(|c| c.delta_art_index)
            {
                return delta_art_index;
            }

            // fallback to a possible future art index
            card.illustrations
                .iter()
                .filter_map(|c| Some(c.delta_art_index? + 1))
                .max()
                .unwrap_or(0)
        } else {
            0
        }
    }

    pub fn to_lower_rarity(
        &self,
        db: &CardsDatabase,
        language: CardLanguage,
        allow_proxy: bool,
    ) -> Self {
        let found = db.get(&self.card_number).and_then(|c| {
            c.illustrations
                .iter()
                .enumerate()
                .filter(|(_, c)| {
                    allow_proxy
                        || c.img_path
                            .value(language.into())
                            .as_ref()
                            .is_some_and(|path| !path.contains("proxies"))
                })
                .find(|(_, c)| c.img_path.value(language.into()).is_some())
        });
        if let Some((idx, card)) = found {
            CommonCard::from_card_number_and_illustration_idx(
                card.card_number.clone(),
                idx,
                self.amount,
            )
        } else {
            self.clone()
        }
    }

    pub fn card_info<'a>(&self, db: &'a CardsDatabase) -> Option<&'a hocg::Card> {
        db.get(&self.card_number)
    }

    pub fn card_illustration<'a>(
        &self,
        db: &'a CardsDatabase,
    ) -> Option<&'a hocg::CardIllustration> {
        self.card_info(db)
            .and_then(|c| c.illustrations.get(self.illustration_idx?))
    }

    pub fn card_type(&self, db: &CardsDatabase) -> Option<CardType> {
        match self.card_info(db).map(|c| c.card_type) {
            Some(hocg::CardType::OshiHoloMember) => Some(CardType::Oshi),
            Some(hocg::CardType::Cheer) => Some(CardType::Cheer),
            Some(_) => Some(CardType::Main),
            _ => None,
        }
    }

    pub fn is_basic_cheer(&self) -> bool {
        matches!(
            self.card_number.as_str(),
            "hY01-001" | "hY02-001" | "hY03-001" | "hY04-001" | "hY05-001" | "hY06-001"
        )
    }

    pub fn price(
        &self,
        db: &CardsDatabase,
        prices: &PriceCache,
        service: PriceCheckService,
        free_basic_cheers: bool,
    ) -> Option<(Option<PriceCacheKey>, Price)> {
        if free_basic_cheers && self.is_basic_cheer() {
            Some((
                None,
                match service {
                    PriceCheckService::Yuyutei => Price::from_yen(0),
                    PriceCheckService::TcgPlayer => Price::from_dollar(0.0),
                },
            ))
        } else {
            self.price_cache(db, prices, service)
                .map(|p| (Some(p.0), p.1.1))
        }
    }
    pub fn price_display(
        &self,
        db: &CardsDatabase,
        prices: &PriceCache,
        service: PriceCheckService,
        free_basic_cheers: bool,
    ) -> Option<(Option<PriceCacheKey>, String)> {
        self.price(db, prices, service, free_basic_cheers)
            .map(|p| (p.0, p.1.to_string()))
    }
    pub fn price_keys(&self, db: &CardsDatabase, service: PriceCheckService) -> Vec<PriceCacheKey> {
        self.card_illustration(db)
            .map(|c| match service {
                PriceCheckService::Yuyutei => c
                    .yuyutei_sell_paths
                    .iter()
                    .flatten()
                    .map(|path| PriceCacheKey::Yuyutei(path.clone()))
                    .collect_vec(),
                PriceCheckService::TcgPlayer => c
                    .tcgplayer_product_ids
                    .iter()
                    .flatten()
                    .map(|id| PriceCacheKey::TcgPlayer(*id))
                    .collect_vec(),
            })
            .unwrap_or_default()
    }

    pub fn price_cache<'a>(
        &self,
        db: &CardsDatabase,
        prices: &'a PriceCache,
        service: PriceCheckService,
    ) -> Option<(PriceCacheKey, &'a (Timestamp, Price))> {
        // find best price
        self.price_keys(db, service)
            .into_iter()
            .filter_map(|key| prices.get(&key).map(|p| (key, p)))
            .min_by_key(|(_, p)| p.1)
    }

    pub fn alt_cards(&self, db: &CardsDatabase) -> Vec<Self> {
        let is_cheer = self.card_type(db) == Some(CardType::Cheer);
        db.values()
            .filter(|c| {
                if is_cheer {
                    // all cheers of the same color are considered alt cards. e.g. hY01-001 = hY01-002
                    c.card_number.split_once('-').map(|n| n.0)
                        == self.card_number.split_once('-').map(|n| n.0)
                } else {
                    c.card_number.eq_ignore_ascii_case(&self.card_number)
                }
            })
            .flat_map(|c| c.illustrations.iter().enumerate())
            .map(|(idx, c)| {
                CommonCard::from_card_number_and_illustration_idx(
                    c.card_number.clone(),
                    idx,
                    self.amount,
                )
            })
            .collect_vec()
    }

    pub fn image_path(
        &self,
        db: &CardsDatabase,
        language: CardLanguage,
        opts: ImageOptions,
    ) -> Option<String> {
        let card = self.card_illustration(db)?;

        let assets_url = match language {
            CardLanguage::Japanese => format!("{}/img/", crate::HOCG_ASSETS_URL),
            CardLanguage::English => format!("{}/img_en/", crate::HOCG_ASSETS_URL),
        };

        // exact match first
        if (opts.allow_proxy
            || card
                .img_path
                .value(language.into())
                .as_ref()
                .is_some_and(|path| !path.contains("proxies")))
            && let Some(img) = card.img_path.value(language.into()).as_ref()
        {
            return Some(format!("{assets_url}{img}"));
        }

        // fallback to similar card images
        if opts.fallback_similar
            && let Some(img) = self
                .card_info(db)
                .iter()
                .flat_map(|c| &c.illustrations)
                .filter(|i| {
                    opts.allow_proxy
                        || i.img_path
                            .value(language.into())
                            .as_ref()
                            .is_some_and(|path| !path.contains("proxies"))
                })
                .find(|i| {
                    i.similarity_index == card.similarity_index
                        && i.img_path.value(language.into()).is_some()
                })
                .and_then(|i| i.img_path.value(language.into()).as_ref())
        {
            return Some(format!("{assets_url}{img}"));
        }

        // fallback to lower rarity
        if opts.fallback_rarity {
            let lower = self.to_lower_rarity(db, language, opts.allow_proxy);
            if lower != *self {
                return lower.image_path(
                    db,
                    language,
                    ImageOptions {
                        fallback_rarity: false,
                        ..opts
                    },
                );
            }
        }

        // fallback to another language
        if opts.fallback_lang {
            let other_language = match language {
                CardLanguage::Japanese => CardLanguage::English,
                CardLanguage::English => CardLanguage::Japanese,
            };
            return self.image_path(
                db,
                other_language,
                ImageOptions {
                    fallback_lang: false,
                    ..opts
                },
            );
        }

        // no image found
        None
    }

    pub fn is_unknown(&self, db: &CardsDatabase) -> bool {
        self.card_info(db).is_none()
    }

    pub fn is_unreleased(&self, language: CardLanguage, db: &CardsDatabase) -> bool {
        // does not overlap with `is_unknown`
        !self.is_unknown(db)
            && self
                .card_illustration(db)
                .is_none_or(|c| c.manage_id.value(language.into()).is_none())
    }

    pub fn max_amount(&self, language: CardLanguage, db: &CardsDatabase) -> u32 {
        self.card_info(db)
            .and_then(|i| {
                i.max_amount
                    .value(language.into())
                    .or_else(|| *i.max_amount.value(CardLanguage::Japanese.into()))
                    .or_else(|| *i.max_amount.value(CardLanguage::English.into()))
            })
            .unwrap_or(50)
    }

    pub fn html_id(&self) -> String {
        format!(
            "card_{}_{}",
            self.card_number.to_lowercase(),
            match self.illustration_idx {
                Some(illustration_idx) => format!("{illustration_idx}"),
                None => "unknown".to_string(),
            }
        )
    }
}

#[derive(Debug, Copy, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageOptions {
    pub fallback_similar: bool,
    pub fallback_rarity: bool,
    pub fallback_lang: bool,
    pub allow_proxy: bool,
}

impl ImageOptions {
    pub fn card_details() -> Self {
        ImageOptions {
            fallback_similar: false,
            fallback_rarity: false,
            fallback_lang: true,
            allow_proxy: true,
        }
    }

    pub fn card_search() -> Self {
        ImageOptions {
            fallback_similar: true,
            fallback_rarity: false,
            fallback_lang: true,
            allow_proxy: false,
        }
    }

    pub fn proxy_validation() -> Self {
        ImageOptions {
            fallback_similar: true,
            fallback_rarity: true,
            fallback_lang: false,
            allow_proxy: true,
        }
    }

    pub fn proxy_validation_strict() -> Self {
        ImageOptions {
            fallback_similar: true,
            fallback_rarity: false,
            fallback_lang: false,
            allow_proxy: true,
        }
    }

    pub fn proxy_print() -> Self {
        ImageOptions {
            fallback_similar: true,
            fallback_rarity: true,
            fallback_lang: true,
            allow_proxy: true,
        }
    }

    pub fn deck_log() -> Self {
        ImageOptions {
            fallback_similar: false,
            fallback_rarity: false,
            fallback_lang: true,
            allow_proxy: false,
        }
    }

    pub fn holodelta() -> Self {
        ImageOptions {
            fallback_similar: true,
            fallback_rarity: true,
            fallback_lang: true,
            allow_proxy: true,
        }
    }

    pub fn price_check() -> Self {
        ImageOptions {
            fallback_similar: false,
            fallback_rarity: false,
            fallback_lang: true,
            allow_proxy: false,
        }
    }
}

trait MergeCommonCards {
    fn merge(self) -> Self;
    fn merge_delta(self, db: &CardsDatabase) -> Self;
    fn merge_without_rarity(self) -> Self;
}
impl MergeCommonCards for Vec<CommonCard> {
    fn merge(self) -> Self {
        let mut map = IndexMap::with_capacity(self.len());

        for card in self {
            // skip cards with 0 amount
            if card.amount == 0 {
                continue;
            }

            // merge cards with the same illustration_idx
            map.entry((card.card_number.clone(), card.illustration_idx))
                .and_modify(|c: &mut CommonCard| c.amount += card.amount)
                .or_insert(card);
        }

        map.into_values().collect()
    }

    fn merge_delta(self, db: &CardsDatabase) -> Self {
        let mut map = IndexMap::with_capacity(self.len());

        for card in self {
            // merge cards with the same delta_art_index
            map.entry((card.card_number.clone(), card.delta_art_index(db)))
                .and_modify(|c: &mut CommonCard| c.amount += card.amount)
                .or_insert(card);
        }

        map.into_values().collect()
    }

    fn merge_without_rarity(self) -> Self {
        let mut map = IndexMap::with_capacity(self.len());

        for card in self {
            // skip cards with 0 amount
            if card.amount == 0 {
                continue;
            }

            // merge cards with the same card number, whatever their illustration
            map.entry(card.card_number.clone())
                .and_modify(|c: &mut CommonCard| c.amount += card.amount)
                .or_insert(card);
        }

        map.into_values().collect()
    }
}

pub trait DeckLike: Clone + Hash {
    fn name(&self) -> &Option<String>;

    fn name_mut(&mut self) -> &mut Option<String>;

    fn oshi(&self) -> &Option<CommonCard>;

    fn into_deck(self, db: &CardsDatabase) -> CommonDeck;

    fn into_pile(self) -> PileOfCards;

    fn all_cards(&self) -> Box<dyn Iterator<Item = &CommonCard> + '_>;

    fn all_cards_mut(&mut self) -> Box<dyn Iterator<Item = &mut CommonCard> + '_>;

    fn required_deck_name(&self, language: CardLanguage, db: &CardsDatabase) -> String {
        self.required_deck_name_max_length(usize::MAX, language, db)
    }

    /// The deck name, or a default one with the oshi name in `language`, the language of the
    /// place the deck is going to.
    fn required_deck_name_max_length(
        &self,
        max_length: usize,
        language: CardLanguage,
        db: &CardsDatabase,
    ) -> String {
        if let Some(name) = self
            .name()
            .as_ref()
            .map(|n| n.trim())
            .filter(|n| !n.is_empty())
        {
            name.to_string()
        } else {
            self.default_deck_name(max_length, language, db)
        }
    }

    // `max_length` counts characters, not bytes
    fn default_deck_name(
        &self,
        max_length: usize,
        language: CardLanguage,
        db: &CardsDatabase,
    ) -> String {
        let fits = |name: &String| name.chars().count() <= max_length;
        let custom_deck = match language {
            CardLanguage::Japanese => "カスタムデッキ",
            CardLanguage::English => "Custom deck",
        };

        if let Some(oshi) = &self.oshi() {
            let other_language = match language {
                CardLanguage::Japanese => CardLanguage::English,
                CardLanguage::English => CardLanguage::Japanese,
            };
            // the oshi name in the requested language, else in the other one
            if let Some(name) = oshi.card_info(db).and_then(|info| {
                info.name
                    .value(language.into())
                    .as_ref()
                    .or(info.name.value(other_language.into()).as_ref())
            }) {
                let name = format!("{custom_deck} - {name}");
                if fits(&name) {
                    return name;
                }
            }

            let name = format!("{custom_deck} - {}", oshi.card_number);
            if fits(&name) {
                return name;
            }
        }

        custom_deck.into()
    }

    fn file_name(&self, db: &CardsDatabase) -> String {
        // file names are ASCII only, so use the English oshi name
        let mut name = self.required_deck_name(CardLanguage::English, db);
        if !name.is_ascii() {
            name = "Custom deck".into();
        }

        name.trim()
            .to_lowercase()
            .chars()
            .map(|c| match c {
                'a'..='z' | '0'..='9' => c,
                _ => '_',
            })
            .fold(String::new(), |mut acc, ch| {
                if ch != '_' || !acc.ends_with('_') {
                    acc.push(ch);
                }
                acc
            })
    }

    fn merge(&mut self);

    fn is_empty(&self) -> bool {
        self.all_cards().next().is_none()
    }

    fn validate(
        &self,
        db: &CardsDatabase,
        allow_unreleased: bool,
        language: CardLanguage,
    ) -> Vec<String> {
        let mut errors = vec![];

        // check for unreleased or invalid cards
        if self.all_cards().any(|c| c.is_unknown(db)) {
            errors.push("Contains unknown cards.".into());
        }
        if !allow_unreleased && self.all_cards().any(|c| c.is_unreleased(language, db)) {
            errors.push("Contains unreleased cards.".into());
        }

        // check for card amount
        let oshi_amount = self
            .all_cards()
            .filter(|c| c.card_type(db) == Some(CardType::Oshi))
            .map(|c| c.amount)
            .sum::<u32>();
        if oshi_amount > 1 {
            errors.push("Too many Oshi cards.".to_string());
        }
        if oshi_amount < 1 {
            errors.push("Missing an Oshi card.".into());
        }
        let main_deck_amount = self
            .all_cards()
            .filter(|c| c.card_type(db) == Some(CardType::Main))
            .map(|c| c.amount)
            .sum::<u32>();
        if main_deck_amount > 50 {
            errors.push(format!(
                "Too many cards in main deck. ({main_deck_amount} cards)"
            ));
        }
        if main_deck_amount < 50 {
            errors.push(format!(
                "Not enough cards in main deck. ({main_deck_amount} cards)"
            ));
        }
        let cheer_deck_amount = self
            .all_cards()
            .filter(|c| c.card_type(db) == Some(CardType::Cheer))
            .map(|c| c.amount)
            .sum::<u32>();
        if cheer_deck_amount > 20 {
            errors.push(format!(
                "Too many cards in cheer deck. ({cheer_deck_amount} cards)"
            ));
        }
        if cheer_deck_amount < 20 {
            errors.push(format!(
                "Not enough cards in cheer deck. ({cheer_deck_amount} cards)"
            ));
        }

        // check for unlimited cards
        // group cards by card number, to avoid miscalculation with different images
        let main_deck = self
            .all_cards()
            .filter(|c| c.card_type(db) == Some(CardType::Main))
            .fold(HashMap::new(), |mut acc, c| {
                *acc.entry(&c.card_number).or_default() += c.amount;
                acc
            });
        for card in main_deck
            .into_iter()
            .map(|(k, v)| CommonCard::from_card_number(k.clone(), v, db))
        {
            let max = card.max_amount(language, db);
            if card.amount > max {
                errors.push(format!(
                    "Too many {} in deck. ({} cards; {max} max for {})",
                    card.card_number,
                    card.amount,
                    match language {
                        CardLanguage::Japanese => "JP",
                        CardLanguage::English => "EN",
                    }
                ));
            }
        }

        errors
    }

    fn calculate_hash(&self) -> u64 {
        let mut s = DefaultHasher::new();
        self.hash(&mut s);
        s.finish()
    }

    fn card_amount(&self, card_number: &str, illustration_idx: Option<usize>) -> u32 {
        self.all_cards()
            .find(|c| c.card_number == card_number && c.illustration_idx == illustration_idx)
            .map_or(0, |c| c.amount)
    }

    fn add_card(&mut self, card: CommonCard, card_type: CardType, db: &CardsDatabase, sort: bool);

    fn sort(&mut self, db: &CardsDatabase);

    fn remove_card(&mut self, card: CommonCard, card_type: CardType, db: &CardsDatabase);

    fn remove_all_cards(&mut self, db: &CardsDatabase);

    fn price(
        &self,
        db: &CardsDatabase,
        prices: &PriceCache,
        service: PriceCheckService,
        free_basic_cheers: bool,
    ) -> Price {
        self.all_cards()
            .filter_map(|c| {
                c.price(db, prices, service, free_basic_cheers)
                    .map(|p| (c, p))
            })
            .map(|(c, (_, p))| p * c.amount)
            .sum()
    }
    fn is_price_approximate(
        &self,
        db: &CardsDatabase,
        prices: &PriceCache,
        service: PriceCheckService,
        free_basic_cheers: bool,
    ) -> bool {
        self.all_cards()
            .any(|c| c.price(db, prices, service, free_basic_cheers).is_none())
    }
    fn price_display(
        &self,
        db: &CardsDatabase,
        prices: &PriceCache,
        service: PriceCheckService,
        free_basic_cheers: bool,
    ) -> String {
        let approx_price = if self.is_price_approximate(db, prices, service, free_basic_cheers) {
            ">"
        } else {
            ""
        };
        let price = self.price(db, prices, service, free_basic_cheers);
        let price = match service {
            PriceCheckService::Yuyutei => price.to_string(),
            PriceCheckService::TcgPlayer => format!("{} USD", price),
        };
        format!("{approx_price}{price}")
    }
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// Is a partial representation of a deck, used for editing and importing/exporting
pub struct CommonDeck {
    pub name: Option<String>,
    pub oshi: Option<CommonCard>,
    pub main_deck: Vec<CommonCard>,
    pub cheer_deck: Vec<CommonCard>,
}

impl DeckLike for CommonDeck {
    fn name(&self) -> &Option<String> {
        &self.name
    }

    fn name_mut(&mut self) -> &mut Option<String> {
        &mut self.name
    }

    fn oshi(&self) -> &Option<CommonCard> {
        &self.oshi
    }

    fn into_deck(self, _db: &CardsDatabase) -> CommonDeck {
        self
    }

    fn into_pile(self) -> PileOfCards {
        PileOfCards {
            cards: self.all_cards().cloned().collect(),
            name: self.name,
        }
    }

    fn all_cards(&self) -> Box<dyn Iterator<Item = &CommonCard> + '_> {
        Box::new(
            self.oshi
                .iter()
                .chain(self.main_deck.iter())
                .chain(self.cheer_deck.iter()),
        )
    }

    fn all_cards_mut(&mut self) -> Box<dyn Iterator<Item = &mut CommonCard> + '_> {
        Box::new(
            self.oshi
                .iter_mut()
                .chain(self.main_deck.iter_mut())
                .chain(self.cheer_deck.iter_mut()),
        )
    }

    fn merge(&mut self) {
        // remove oshi card if amount is 0
        if let Some(oshi) = &self.oshi
            && oshi.amount == 0
        {
            self.oshi = None;
        }
        self.main_deck = std::mem::take(&mut self.main_deck).merge();
        self.cheer_deck = std::mem::take(&mut self.cheer_deck).merge();
    }

    fn add_card(&mut self, card: CommonCard, card_type: CardType, db: &CardsDatabase, sort: bool) {
        match card.card_type(db).unwrap_or(card_type) {
            CardType::Oshi => self.oshi = Some(card.clone()),
            CardType::Main => self.main_deck.push(card),
            CardType::Cheer => self.cheer_deck.push(card),
        }
        self.merge();

        // sort the decks
        if sort {
            self.sort(db);
        }
    }

    fn sort(&mut self, db: &CardsDatabase) {
        // cheers bias
        let cheers_colors = self
            .cheer_deck
            .iter()
            .filter_map(|c| c.card_info(db))
            .flat_map(|c| c.colors.clone())
            .unique()
            .collect_vec();
        // oshi bias
        let oshi_card = self.oshi.as_ref().and_then(|o| o.card_info(db)).cloned();
        // similar tags to the oshi card
        let tags = oshi_card
            .iter()
            .flat_map(|o| {
                let o_names = o.names();
                db.values()
                    .filter(move |c| o_names.iter().any(|n| c.names().contains(n)))
            })
            .flat_map(|c| &c.tags)
            .flat_map(|t| [&t.japanese, &t.english])
            .flatten()
            .unique()
            .cloned()
            .collect_vec();

        let sort_opt = CardOrderingOptions::deck_sort(oshi_card, cheers_colors, tags);

        self.main_deck.sort_by_cached_key(|c| {
            (
                c.card_info(db).map(|c| sort_opt.for_card(c)),
                c.illustration_idx,
            )
        });
        self.cheer_deck.sort_by_cached_key(|c| {
            (
                c.card_info(db).map(|c| sort_opt.for_card(c)),
                c.illustration_idx,
            )
        });
    }

    fn remove_card(&mut self, card: CommonCard, card_type: CardType, db: &CardsDatabase) {
        match card.card_type(db).unwrap_or(card_type) {
            CardType::Oshi => self.oshi.iter_mut().for_each(|c| {
                if c.illustration_idx == card.illustration_idx && c.card_number == card.card_number
                {
                    c.amount = c.amount.saturating_sub(card.amount);
                }
            }),
            CardType::Main => self.main_deck.iter_mut().for_each(|c| {
                if c.illustration_idx == card.illustration_idx && c.card_number == card.card_number
                {
                    c.amount = c.amount.saturating_sub(card.amount);
                }
            }),
            CardType::Cheer => self.cheer_deck.iter_mut().for_each(|c| {
                if c.illustration_idx == card.illustration_idx && c.card_number == card.card_number
                {
                    c.amount = c.amount.saturating_sub(card.amount);
                }
            }),
        }
        self.merge();
    }

    fn remove_all_cards(&mut self, db: &CardsDatabase) {
        self.oshi = None;
        self.main_deck.clear();
        self.cheer_deck.clear();
    }
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// Is a list of cards, useful for features that don't require a valid deck representation
pub struct PileOfCards {
    pub name: Option<String>,
    pub cards: Vec<CommonCard>,
}

impl DeckLike for PileOfCards {
    fn name(&self) -> &Option<String> {
        &self.name
    }

    fn name_mut(&mut self) -> &mut Option<String> {
        &mut self.name
    }

    fn oshi(&self) -> &Option<CommonCard> {
        &None
    }

    fn into_deck(self, db: &CardsDatabase) -> CommonDeck {
        let mut deck = CommonDeck {
            name: self.name,
            ..Default::default()
        };
        for mut card in self.cards {
            match card.card_type(db) {
                Some(CardType::Oshi) if deck.oshi.is_none() => {
                    card.amount = 1;
                    deck.oshi = Some(card);
                }
                Some(CardType::Main) => deck.main_deck.push(card),
                Some(CardType::Cheer) => deck.cheer_deck.push(card),
                _ => {}
            }
        }
        deck
    }

    fn into_pile(self) -> PileOfCards {
        self
    }

    fn all_cards(&self) -> Box<dyn Iterator<Item = &CommonCard> + '_> {
        Box::new(self.cards.iter())
    }

    fn all_cards_mut(&mut self) -> Box<dyn Iterator<Item = &mut CommonCard> + '_> {
        Box::new(self.cards.iter_mut())
    }

    fn merge(&mut self) {
        self.cards = std::mem::take(&mut self.cards).merge();
    }

    fn add_card(&mut self, card: CommonCard, _card_type: CardType, db: &CardsDatabase, sort: bool) {
        self.cards.push(card);
        self.merge();

        // sort the decks
        if sort {
            self.sort(db);
        }
    }

    fn sort(&mut self, db: &CardsDatabase) {
        let sort_opt = CardOrderingOptions::member_first();
        self.cards.sort_by_cached_key(|c| {
            (
                c.card_info(db).map(|c| sort_opt.for_card(c)),
                c.illustration_idx,
            )
        });
    }

    fn remove_card(&mut self, card: CommonCard, _card_type: CardType, _db: &CardsDatabase) {
        self.cards.iter_mut().for_each(|c| {
            if c.illustration_idx == card.illustration_idx && c.card_number == card.card_number {
                c.amount = c.amount.saturating_sub(card.amount);
            }
        });
        self.merge();
    }

    fn remove_all_cards(&mut self, db: &CardsDatabase) {
        self.cards.clear();
    }
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeckOrPile {
    Deck(CommonDeck),
    Pile(PileOfCards),
}

impl Default for DeckOrPile {
    fn default() -> Self {
        DeckOrPile::Deck(CommonDeck::default())
    }
}

impl DeckLike for DeckOrPile {
    fn name(&self) -> &Option<String> {
        match self {
            DeckOrPile::Deck(d) => d.name(),
            DeckOrPile::Pile(p) => p.name(),
        }
    }

    fn name_mut(&mut self) -> &mut Option<String> {
        match self {
            DeckOrPile::Deck(d) => d.name_mut(),
            DeckOrPile::Pile(p) => p.name_mut(),
        }
    }

    fn oshi(&self) -> &Option<CommonCard> {
        match self {
            DeckOrPile::Deck(d) => d.oshi(),
            DeckOrPile::Pile(p) => p.oshi(),
        }
    }

    fn into_deck(self, db: &CardsDatabase) -> CommonDeck {
        match self {
            DeckOrPile::Deck(d) => d.into_deck(db),
            DeckOrPile::Pile(p) => p.into_deck(db),
        }
    }

    fn into_pile(self) -> PileOfCards {
        match self {
            DeckOrPile::Deck(d) => d.into_pile(),
            DeckOrPile::Pile(p) => p.into_pile(),
        }
    }

    fn all_cards(&self) -> Box<dyn Iterator<Item = &CommonCard> + '_> {
        match self {
            DeckOrPile::Deck(d) => d.all_cards(),
            DeckOrPile::Pile(p) => p.all_cards(),
        }
    }

    fn all_cards_mut(&mut self) -> Box<dyn Iterator<Item = &mut CommonCard> + '_> {
        match self {
            DeckOrPile::Deck(d) => d.all_cards_mut(),
            DeckOrPile::Pile(p) => p.all_cards_mut(),
        }
    }

    fn merge(&mut self) {
        match self {
            DeckOrPile::Deck(d) => d.merge(),
            DeckOrPile::Pile(p) => p.merge(),
        }
    }

    fn add_card(&mut self, card: CommonCard, card_type: CardType, db: &CardsDatabase, sort: bool) {
        match self {
            DeckOrPile::Deck(d) => d.add_card(card, card_type, db, sort),
            DeckOrPile::Pile(p) => p.add_card(card, card_type, db, sort),
        }
    }

    fn sort(&mut self, db: &CardsDatabase) {
        match self {
            DeckOrPile::Deck(d) => d.sort(db),
            DeckOrPile::Pile(p) => p.sort(db),
        }
    }

    fn remove_card(&mut self, card: CommonCard, card_type: CardType, db: &CardsDatabase) {
        match self {
            DeckOrPile::Deck(d) => d.remove_card(card, card_type, db),
            DeckOrPile::Pile(p) => p.remove_card(card, card_type, db),
        }
    }

    fn remove_all_cards(&mut self, db: &CardsDatabase) {
        match self {
            DeckOrPile::Deck(d) => d.remove_all_cards(db),
            DeckOrPile::Pile(p) => p.remove_all_cards(db),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_db() -> CardsDatabase {
        serde_json::from_str(include_str!("testdata/csv_cards.json")).unwrap()
    }

    fn unnamed_deck(db: &CardsDatabase) -> CommonDeck {
        CommonDeck {
            name: None,
            oshi: Some(CommonCard::from_card_number("hBP01-007".into(), 1, db)),
            main_deck: vec![],
            cheer_deck: vec![],
        }
    }

    #[test]
    fn default_deck_name_uses_destination_language() {
        let db = fixture_db();
        let deck = unnamed_deck(&db);
        assert_eq!(
            deck.required_deck_name(CardLanguage::English, &db),
            "Custom deck - Hoshimachi Suisei"
        );
        assert_eq!(
            deck.required_deck_name(CardLanguage::Japanese, &db),
            "カスタムデッキ - 星街すいせい"
        );
        assert_eq!(deck.file_name(&db), "custom_deck_hoshimachi_suisei");
    }

    #[test]
    fn default_deck_name_max_length_counts_characters() {
        let db = fixture_db();
        let deck = unnamed_deck(&db);
        // 16 characters, but 42 bytes
        assert_eq!(
            deck.required_deck_name_max_length(25, CardLanguage::Japanese, &db),
            "カスタムデッキ - 星街すいせい"
        );
        // the English name is too long, so fall back to the card number
        assert_eq!(
            deck.required_deck_name_max_length(25, CardLanguage::English, &db),
            "Custom deck - hBP01-007"
        );
    }

    #[test]
    fn deck_name_is_kept_when_set() {
        let db = fixture_db();
        let mut deck = unnamed_deck(&db);
        deck.name = Some("  My deck ".into());
        assert_eq!(
            deck.required_deck_name(CardLanguage::Japanese, &db),
            "My deck"
        );
    }
}
