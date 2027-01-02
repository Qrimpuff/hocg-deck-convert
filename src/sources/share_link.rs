//! Links that open a deck in the app.
//!
//! What to open is in the URL fragment, which browsers don't send to the web host:
//! - `#deck=<code>`: a whole deck or pile, as made by the "Copy link" button.
//! - `#decklog=<code>`: a Deck Log deck (JP or EN). The full Deck Log URL also works. Made to be
//!   easy to write, for other sites to link to the app.
//!
//! Shared links must keep working, so a deck code never changes meaning: a different layout needs
//! a new [`VERSION`], and [`SharedDeck::decode`] must still read the old ones. Cards are stored as
//! in saved decks (see [`CardReference`]), never by their position in the database.
//!
//! A version 1 code is the character `1`, then these bytes as URL-safe base64 without padding.
//! Numbers are LEB128 varints, and strings are their length in bytes, then UTF-8.
//! - `0` for a deck or `1` for a pile
//! - name (string, empty for none)
//! - card sets: how many, then each one (string, e.g. `hBP01`)
//! - card lists: oshi, main deck and cheer deck for a deck, or one list for a pile. Each one is
//!   how many entries, then the entries:
//!   - one byte: the kind of printing (3 low bits, see [`Printing`]), and the amount (5 high bits,
//!     or 0 when it doesn't fit, then the amount follows as a number)
//!   - index of the card set
//!   - card number in the set + 1 (e.g. 8 for `hBP01-007`), or 0 when the "set" is the whole
//!     card number
//!   - the printing
//! - maybe one unused zero byte
//! - checksum of everything before (CRC-16/XMODEM, big-endian), to notice cut or altered links

use std::fmt;

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use hocg_fan_sim_assets_model::{
    CardIllustration, CardRarity, CardReference, CardsDatabase, IllustrationId, Localized,
};
use indexmap::IndexSet;
use serde::{Deserialize, Serialize};

use crate::CardLanguage;

use super::{CommonCard, CommonDeck, DeckLike, DeckOrPile, PileOfCards};

const VERSION: char = '1';
const DECK_KEY: &str = "deck";
const DECK_LOG_KEY: &str = "decklog";

/// Longest link made, to fit in a Discord message (2000 characters).
const MAX_LINK_LENGTH: usize = 1900;
/// Longest code read. Above what is made, for links made by later versions.
const MAX_CODE_LENGTH: usize = 8000;
/// Most copies of a card. Keeps the totals of any readable link far from overflowing.
const MAX_AMOUNT: u32 = 99_999;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    /// Cut, altered, or not made by the app.
    Broken,
    /// Made by a later version of the app.
    NewerVersion,
    /// The deck doesn't fit in a link.
    TooLarge,
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            LinkError::Broken => {
                "This deck link is incomplete or damaged. Try copying the whole link again."
            }
            LinkError::NewerVersion => {
                "This deck link was made with a newer version of the app. Refresh the page, then open it again."
            }
            LinkError::TooLarge => {
                "There are too many different cards to fit in a link. To share them, save them in Save/Load and download the file."
            }
        })
    }
}

/// What a link opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// The code of a whole deck, see [`SharedDeck::decode`].
    Deck(String),
    /// A Deck Log code or URL.
    DeckLog(String),
}

impl Link {
    /// Reads the fragment of a URL, with or without the `#`. `None` if it isn't a deck link.
    pub fn from_fragment(fragment: &str) -> Option<Self> {
        let fragment = fragment.strip_prefix('#').unwrap_or(fragment);
        fragment.split('&').find_map(|param| {
            let (key, value) = param.split_once('=')?;
            if key.eq_ignore_ascii_case(DECK_KEY) {
                Some(Link::Deck(value.into()))
            } else if key.eq_ignore_ascii_case(DECK_LOG_KEY) {
                // not case-sensitive, and a full URL may be escaped
                let value = value.to_lowercase().replace("%3a", ":").replace("%2f", "/");
                Some(Link::DeckLog(value))
            } else {
                None
            }
        })
    }

    pub fn to_fragment(&self) -> String {
        match self {
            Link::Deck(code) => format!("#{DECK_KEY}={code}"),
            Link::DeckLog(code) => format!("#{DECK_LOG_KEY}={code}"),
        }
    }
}

/// The link that opens this deck, in the app at `app_url`.
pub fn deck_link(
    app_url: &str,
    deck: &DeckOrPile,
    db: &CardsDatabase,
) -> Result<String, LinkError> {
    let code = SharedDeck::from_deck_or_pile(deck, db).encode()?;
    let link = format!("{app_url}{}", Link::Deck(code).to_fragment());
    if link.len() > MAX_LINK_LENGTH {
        return Err(LinkError::TooLarge);
    }
    Ok(link)
}

/// Same as [`CardReference`], whose fields are private.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
struct ReferenceParts {
    card_number: String,
    rarity: CardRarity,
    id: IllustrationId,
}

/// How a printing is stored. The order of preference is the one of [`CardReference`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum Printing {
    /// 0: only the card number is known
    Unknown,
    /// 1: official card id, on the Japanese site
    Japanese(u32),
    /// 2: same, on the English site
    English(u32),
    /// 3: rarity and image hash
    ImageHash(String, String),
    /// 4: rarity and holoDelta art index
    DeltaArtIndex(String, u32),
    /// 5: rarity and holoBuri art key
    HoloburiArtKey(String, String),
}

impl Printing {
    fn from_illustration(illustration: &CardIllustration) -> Self {
        let parts = CardIllustration::to_card_ref(illustration)
            .and_then(|reference| serde_json::to_value(reference).ok())
            .and_then(|value| serde_json::from_value::<ReferenceParts>(value).ok());
        let Some(ReferenceParts { rarity, id, .. }) = parts else {
            return Printing::Unknown;
        };
        match id {
            IllustrationId::ManageId(Localized {
                japanese: Some(id), ..
            }) => Printing::Japanese(id),
            IllustrationId::ManageId(Localized {
                english: Some(id), ..
            }) => Printing::English(id),
            IllustrationId::ImageHash(hash) => Printing::ImageHash(rarity.into(), hash),
            IllustrationId::DeltaArtIndex(index) => Printing::DeltaArtIndex(rarity.into(), index),
            IllustrationId::HoloburiArtKey(key) => Printing::HoloburiArtKey(rarity.into(), key),
            IllustrationId::ManageId(_) | IllustrationId::Index(_) => Printing::Unknown,
        }
    }

    fn to_reference(&self, card_number: &str) -> Option<CardReference> {
        let (rarity, id) = match self.clone() {
            Printing::Unknown => return None,
            Printing::Japanese(id) => (String::new(), IllustrationId::ManageId(Localized::jp(id))),
            Printing::English(id) => (String::new(), IllustrationId::ManageId(Localized::en(id))),
            Printing::ImageHash(rarity, hash) => (rarity, IllustrationId::ImageHash(hash)),
            Printing::DeltaArtIndex(rarity, index) => {
                (rarity, IllustrationId::DeltaArtIndex(index))
            }
            Printing::HoloburiArtKey(rarity, key) => (rarity, IllustrationId::HoloburiArtKey(key)),
        };
        let parts = ReferenceParts {
            card_number: card_number.into(),
            rarity: rarity.into(),
            id,
        };
        serde_json::from_value(serde_json::to_value(parts).ok()?).ok()
    }

    fn kind(&self) -> u8 {
        match self {
            Printing::Unknown => 0,
            Printing::Japanese(_) => 1,
            Printing::English(_) => 2,
            Printing::ImageHash(..) => 3,
            Printing::DeltaArtIndex(..) => 4,
            Printing::HoloburiArtKey(..) => 5,
        }
    }

    fn write(&self, writer: &mut Writer) {
        match self {
            Printing::Unknown => {}
            Printing::Japanese(id) | Printing::English(id) => writer.number(*id),
            Printing::DeltaArtIndex(rarity, index) => {
                writer.string(rarity);
                writer.number(*index);
            }
            Printing::ImageHash(rarity, text) | Printing::HoloburiArtKey(rarity, text) => {
                writer.string(rarity);
                writer.string(text);
            }
        }
    }

    fn read(kind: u8, reader: &mut Reader) -> Option<Self> {
        Some(match kind {
            0 => Printing::Unknown,
            1 => Printing::Japanese(reader.number()?),
            2 => Printing::English(reader.number()?),
            3 => Printing::ImageHash(reader.string()?, reader.string()?),
            4 => Printing::DeltaArtIndex(reader.string()?, reader.number()?),
            5 => Printing::HoloburiArtKey(reader.string()?, reader.string()?),
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SharedCard {
    card_number: String,
    printing: Printing,
    amount: u32,
}

impl SharedCard {
    fn from_common_card(card: &CommonCard, db: &CardsDatabase) -> Self {
        Self {
            card_number: card.card_number.clone(),
            printing: card
                .card_illustration(db)
                .map_or(Printing::Unknown, Printing::from_illustration),
            amount: card.amount,
        }
    }

    /// The card, and whether its printing was found. Another printing is used if not, and a card
    /// that isn't in the database is kept as unknown.
    fn to_common_card(&self, db: &CardsDatabase) -> (CommonCard, bool) {
        if let Some(illustration) = self
            .printing
            .to_reference(&self.card_number)
            .as_ref()
            .and_then(|reference| reference.find_in(db))
        {
            let card = CommonCard::from_card_illustration(illustration, self.amount, db);
            return (card, true);
        }

        // the card number may have been corrected since
        let manage_id = match self.printing {
            Printing::Japanese(id) => Some((CardLanguage::Japanese, id)),
            Printing::English(id) => Some((CardLanguage::English, id)),
            _ => None,
        };
        if let Some(manage_id) = manage_id {
            let card = CommonCard::from_manage_id(manage_id, self.amount, db);
            if !card.is_unknown(db) {
                return (card, true);
            }
        }

        let card = CommonCard::from_card_number(self.card_number.clone(), self.amount, db);
        (card, self.printing == Printing::Unknown)
    }
}

/// A deck or pile as it is in a link, without needing the card database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedDeck {
    name: Option<String>,
    cards: SharedCards,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SharedCards {
    Deck {
        oshi: Option<SharedCard>,
        main_deck: Vec<SharedCard>,
        cheer_deck: Vec<SharedCard>,
    },
    Pile(Vec<SharedCard>),
}

impl SharedDeck {
    pub fn from_deck_or_pile(deck: &DeckOrPile, db: &CardsDatabase) -> Self {
        let share = |cards: &[CommonCard]| {
            cards
                .iter()
                .map(|card| SharedCard::from_common_card(card, db))
                .collect()
        };
        Self {
            name: deck.name().clone().filter(|name| !name.is_empty()),
            cards: match deck {
                DeckOrPile::Deck(deck) => SharedCards::Deck {
                    oshi: deck
                        .oshi
                        .as_ref()
                        .map(|card| SharedCard::from_common_card(card, db)),
                    main_deck: share(&deck.main_deck),
                    cheer_deck: share(&deck.cheer_deck),
                },
                DeckOrPile::Pile(pile) => SharedCards::Pile(share(&pile.cards)),
            },
        }
    }

    /// The deck with the cards of the database, and the card numbers shown in another printing
    /// because theirs isn't in the database.
    pub fn to_deck_or_pile(&self, db: &CardsDatabase) -> (DeckOrPile, Vec<String>) {
        let mut other_printings = vec![];
        let mut find = |card: &SharedCard| {
            let (card, found) = card.to_common_card(db);
            if !found && !card.is_unknown(db) && !other_printings.contains(&card.card_number) {
                other_printings.push(card.card_number.clone());
            }
            card
        };
        let name = self.name.clone();
        let mut deck = match &self.cards {
            SharedCards::Deck {
                oshi,
                main_deck,
                cheer_deck,
            } => DeckOrPile::Deck(CommonDeck {
                name,
                oshi: oshi.as_ref().map(&mut find),
                main_deck: main_deck.iter().map(&mut find).collect(),
                cheer_deck: cheer_deck.iter().map(&mut find).collect(),
            }),
            SharedCards::Pile(cards) => DeckOrPile::Pile(PileOfCards {
                name,
                cards: cards.iter().map(&mut find).collect(),
            }),
        };
        // two printings can become the same one
        deck.merge();
        (deck, other_printings)
    }

    pub fn encode(&self) -> Result<String, LinkError> {
        let lists = match &self.cards {
            SharedCards::Deck {
                oshi,
                main_deck,
                cheer_deck,
            } => vec![oshi.as_slice(), main_deck, cheer_deck],
            SharedCards::Pile(cards) => vec![cards.as_slice()],
        };
        let cards = || lists.iter().copied().flatten();
        if cards().any(|card| card.amount > MAX_AMOUNT) {
            return Err(LinkError::TooLarge);
        }
        let sets: IndexSet<&str> = cards()
            .map(|card| split_card_number(&card.card_number).0)
            .collect();

        let mut writer = Writer::default();
        writer.0.push(match self.cards {
            SharedCards::Deck { .. } => 0,
            SharedCards::Pile(_) => 1,
        });
        writer.string(self.name.as_deref().unwrap_or_default());
        writer.number(sets.len() as u32);
        for set in &sets {
            writer.string(set);
        }
        for list in &lists {
            writer.number(list.len() as u32);
            for card in *list {
                let short_amount = if card.amount < 32 { card.amount } else { 0 };
                writer
                    .0
                    .push(card.printing.kind() | (short_amount as u8) << 3);
                if short_amount == 0 {
                    writer.number(card.amount);
                }
                let (set, number) = split_card_number(&card.card_number);
                writer.number(sets.get_index_of(set).expect("all sets are listed") as u32);
                writer.number(number.map_or(0, |number| number + 1));
                card.printing.write(&mut writer);
            }
        }

        let mut bytes = writer.0;
        // Base64 can only end with a `-` or `_` when the length is a multiple of 3. Some apps
        // leave these out of the links they detect, so avoid it.
        if (bytes.len() + 2).is_multiple_of(3) {
            bytes.push(0);
        }
        bytes.extend(checksum(&bytes).to_be_bytes());
        Ok(format!("{VERSION}{}", BASE64_URL_SAFE_NO_PAD.encode(bytes)))
    }

    pub fn decode(code: &str) -> Result<Self, LinkError> {
        // punctuation of the text around the link
        let code = code
            .trim()
            .trim_end_matches(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_')));
        let mut chars = code.chars();
        match chars.next() {
            Some(VERSION) => {}
            Some('2'..='9') => return Err(LinkError::NewerVersion),
            _ => return Err(LinkError::Broken),
        }
        if code.len() > MAX_CODE_LENGTH {
            return Err(LinkError::Broken);
        }

        let bytes = BASE64_URL_SAFE_NO_PAD
            .decode(chars.as_str())
            .map_err(|_| LinkError::Broken)?;
        let (content, sum) = bytes.split_last_chunk::<2>().ok_or(LinkError::Broken)?;
        if checksum(content) != u16::from_be_bytes(*sum) {
            return Err(LinkError::Broken);
        }
        Self::read(&mut Reader(content)).ok_or(LinkError::Broken)
    }

    fn read(reader: &mut Reader) -> Option<Self> {
        let is_pile = match reader.byte()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let name = Some(reader.string()?).filter(|name| !name.is_empty());
        let sets = (0..reader.number()?)
            .map(|_| reader.string())
            .collect::<Option<Vec<_>>>()?;

        let mut list = || {
            (0..reader.number()?)
                .map(|_| {
                    let head = reader.byte()?;
                    let amount = match u32::from(head >> 3) {
                        0 => reader.number()?,
                        amount => amount,
                    };
                    let set = sets.get(reader.number()? as usize)?;
                    let card_number = match reader.number()? {
                        0 => set.clone(),
                        number => format!("{set}-{:03}", number - 1),
                    };
                    Some(SharedCard {
                        card_number,
                        printing: Printing::read(head & 0b111, reader)?,
                        amount: Some(amount).filter(|amount| *amount <= MAX_AMOUNT)?,
                    })
                })
                .collect::<Option<Vec<_>>>()
        };
        let cards = if is_pile {
            SharedCards::Pile(list()?)
        } else {
            SharedCards::Deck {
                oshi: list()?.into_iter().next(),
                main_deck: list()?,
                cheer_deck: list()?,
            }
        };
        Some(Self { name, cards })
    }
}

/// `hBP01-007` as `hBP01` and 7, or the whole card number when it doesn't look like that.
fn split_card_number(card_number: &str) -> (&str, Option<u32>) {
    card_number
        .rsplit_once('-')
        .filter(|(_, number)| number.len() == 3 && number.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|(set, number)| Some((set, Some(number.parse().ok()?))))
        .unwrap_or((card_number, None))
}

/// CRC-16/XMODEM
fn checksum(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0, |crc, byte| {
        (0..8).fold(crc ^ (u16::from(*byte) << 8), |crc, _| {
            (crc << 1) ^ if crc & 0x8000 != 0 { 0x1021 } else { 0 }
        })
    })
}

#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn number(&mut self, mut number: u32) {
        while number >= 0x80 {
            self.0.push(number as u8 | 0x80);
            number >>= 7;
        }
        self.0.push(number as u8);
    }

    fn string(&mut self, text: &str) {
        self.number(text.len() as u32);
        self.0.extend(text.as_bytes());
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn byte(&mut self) -> Option<u8> {
        let (byte, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*byte)
    }

    fn number(&mut self) -> Option<u32> {
        let mut number = 0u64;
        for shift in (0..35).step_by(7) {
            let byte = self.byte()?;
            number |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return number.try_into().ok();
            }
        }
        None
    }

    fn string(&mut self) -> Option<String> {
        let length = self.number()? as usize;
        let (text, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        String::from_utf8(text.to_vec()).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP_URL: &str = "https://qrimpuff.github.io/hocg-deck-convert/";

    fn fixture_db() -> CardsDatabase {
        let mut db: CardsDatabase =
            serde_json::from_str(include_str!("testdata/csv_cards.json")).unwrap();
        // printings without any other id, like in the real database
        for illustration in db.values_mut().flat_map(|card| &mut card.illustrations) {
            if CardIllustration::to_card_ref(illustration).is_none() {
                illustration.img_hash = "v3|H32=pKqmXxNzsYpZVbIT|CYM=5B6B27|L=JP".into();
            }
        }
        db
    }

    fn card(card_number: &str, illustration_idx: usize, amount: u32) -> CommonCard {
        CommonCard {
            card_number: card_number.into(),
            illustration_idx: Some(illustration_idx),
            amount,
        }
    }

    fn deck() -> DeckOrPile {
        DeckOrPile::Deck(CommonDeck {
            name: Some("すいせいデッキ ☄️".into()),
            oshi: Some(card("hBP01-007", 2, 1)),
            main_deck: vec![
                card("hBP01-021", 2, 4),
                card("hSD13-017", 0, 31),
                card("hBP01-021", 0, 32),
                card("hBP09-094", 2, 1),
            ],
            cheer_deck: vec![card("hY01-001", 1, 20)],
        })
    }

    fn pile(cards: Vec<CommonCard>) -> DeckOrPile {
        DeckOrPile::Pile(PileOfCards { name: None, cards })
    }

    /// Makes a link, then opens it like the app does.
    fn open(link: &str, db: &CardsDatabase) -> (DeckOrPile, Vec<String>) {
        let (_, fragment) = link.split_once('#').unwrap();
        let Some(Link::Deck(code)) = Link::from_fragment(fragment) else {
            panic!("not a deck link: {link}");
        };
        SharedDeck::decode(&code).unwrap().to_deck_or_pile(db)
    }

    fn assert_round_trip(deck: &DeckOrPile, db: &CardsDatabase) -> String {
        let link = deck_link(APP_URL, deck, db).unwrap();
        assert_eq!(open(&link, db), (deck.clone(), vec![]), "{link}");
        link
    }

    #[test]
    fn deck_round_trip() {
        let link = assert_round_trip(&deck(), &fixture_db());
        assert!(link.len() < 200, "{} characters: {link}", link.len());
    }

    #[test]
    fn partial_deck_round_trip() {
        let deck = DeckOrPile::Deck(CommonDeck {
            main_deck: vec![card("hBP01-021", 1, 1)],
            ..Default::default()
        });
        assert_round_trip(&deck, &fixture_db());
    }

    #[test]
    fn every_printing_round_trip() {
        let db = fixture_db();
        for (card_number, info) in &db {
            for idx in 0..info.illustrations.len() {
                for amount in [1, 31, 32, 500, MAX_AMOUNT] {
                    assert_round_trip(&pile(vec![card(card_number, idx, amount)]), &db);
                }
            }
        }
    }

    /// Links already shared must open the same deck forever. Don't update these codes: if this
    /// fails, the change needs a new version.
    #[test]
    fn shared_links_keep_working() {
        let db = fixture_db();
        let open_code = |code: &str| SharedDeck::decode(code).unwrap().to_deck_or_pile(&db);
        assert_eq!(open_code(DECK_V1), (deck(), vec![]));
        assert_eq!(open_code(PILE_V1), (pile_v1(), vec![]));
    }

    /// One card for each kind of printing that the fixture has.
    fn pile_v1() -> DeckOrPile {
        pile(vec![
            card("hBP01-007", 0, 1),
            card("hBP01-081", 2, 300),
            card("hBP08-068", 1, 2),
            CommonCard {
                card_number: "NEW".into(),
                illustration_idx: None,
                amount: 3,
            },
        ])
    }
    const DECK_V1: &str = "1ABzjgZnjgYTjgZvjgYTjg4fjg4Pjgq0g4piE77iPBAVoQlAwMQVoU0QxMwVoQlAwOQRoWTAxAQkACCUEIQAW6xT5ARL5DQEgABY1CQJfsBcBoQMC7hRzUA";
    const PILE_V1: &str = "1AQADBWhCUDAxBWhCUDA4A05FVwQJAAgjAqwCAFLlARMBRQFTJ3YzfEgzMj1wS3FtWHhOenNZcFpWYklUfENZTT01QjZCMjd8TD1KUBgCAADKMw";

    #[test]
    fn printings_without_official_id_round_trip() {
        for printing in [
            Printing::DeltaArtIndex("SR".into(), 3),
            Printing::HoloburiArtKey("SR".into(), "SR_2".into()),
        ] {
            let shared = SharedDeck {
                name: None,
                cards: SharedCards::Pile(vec![SharedCard {
                    card_number: "hBP01-081".into(),
                    printing,
                    amount: 1,
                }]),
            };
            assert_eq!(SharedDeck::decode(&shared.encode().unwrap()), Ok(shared));
        }
        // found with the rarity
        let printing = Printing::DeltaArtIndex("SR".into(), 5);
        let db = fixture_db();
        let reference = printing.to_reference("hBP01-081").unwrap();
        assert_eq!(reference.find_in(&db), db["hBP01-081"].illustrations.get(4));
    }

    #[test]
    fn unknown_cards_are_kept() {
        let db = fixture_db();
        let mut small_db = db.clone();
        small_db.remove("hBP01-021");
        small_db
            .get_mut("hBP01-007")
            .unwrap()
            .illustrations
            .truncate(1);
        let link = deck_link(APP_URL, &deck(), &db).unwrap();

        let (opened, other_printings) = open(&link, &small_db);
        let DeckOrPile::Deck(opened) = opened else {
            panic!("not a deck");
        };
        // the printing isn't there, but the card is
        assert_eq!(opened.oshi, Some(card("hBP01-007", 0, 1)));
        assert_eq!(other_printings, ["hBP01-007"]);
        // both printings of a card that isn't there
        let unknown = CommonCard {
            card_number: "hBP01-021".into(),
            illustration_idx: None,
            amount: 36,
        };
        assert!(opened.main_deck.contains(&unknown));

        // a card that is unknown when sharing is found when opening, in its first printing
        let unknown = pile(vec![unknown]);
        let link = deck_link(APP_URL, &unknown, &small_db).unwrap();
        assert_eq!(open(&link, &small_db), (unknown, vec![]));
        assert_eq!(
            open(&link, &db),
            (pile(vec![card("hBP01-021", 0, 36)]), vec![])
        );
    }

    #[test]
    fn renumbered_cards_are_found() {
        let db = fixture_db();
        let mut new_db = db.clone();
        let mut renumbered = new_db.remove("hSD13-017").unwrap();
        renumbered.card_number = "hSD13-018".into();
        for illustration in &mut renumbered.illustrations {
            illustration.card_number = "hSD13-018".into();
        }
        new_db.insert("hSD13-018".into(), renumbered);
        let link = deck_link(APP_URL, &pile(vec![card("hSD13-017", 0, 2)]), &db).unwrap();
        assert_eq!(
            open(&link, &new_db),
            (pile(vec![card("hSD13-018", 0, 2)]), vec![])
        );
    }

    #[test]
    fn broken_links() {
        let code = SharedDeck::from_deck_or_pile(&deck(), &fixture_db())
            .encode()
            .unwrap();
        for len in 0..code.len() {
            assert!(SharedDeck::decode(&code[..len]).is_err(), "cut at {len}");
        }
        for i in 1..code.len() {
            let mut altered = code.clone().into_bytes();
            altered[i] = if altered[i] == b'A' { b'B' } else { b'A' };
            let altered = String::from_utf8(altered).unwrap();
            assert!(SharedDeck::decode(&altered).is_err(), "altered at {i}");
        }
        for other in ["", "1", "1AAAA", "hello", "デッキ", &code.to_lowercase()] {
            assert_eq!(SharedDeck::decode(other), Err(LinkError::Broken), "{other}");
        }
        assert_eq!(
            SharedDeck::decode(&format!("2{}", &code[1..])),
            Err(LinkError::NewerVersion)
        );
        // the end of a sentence
        assert!(SharedDeck::decode(&format!("{code}).")).is_ok());
    }

    /// Valid checksum, but nonsense content: must be an error, not a panic.
    #[test]
    fn nonsense_content() {
        let mut state = 1u32;
        for length in 0..2000 {
            let mut bytes: Vec<u8> = (0..length % 40)
                .map(|_| {
                    state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    (state >> 16) as u8 & 0x8f
                })
                .collect();
            bytes.extend(checksum(&bytes).to_be_bytes());
            let code = format!("1{}", BASE64_URL_SAFE_NO_PAD.encode(bytes));
            let _ = SharedDeck::decode(&code);
        }
    }

    #[test]
    fn links_end_with_a_letter_or_digit() {
        let db = fixture_db();
        for amount in 1..3000 {
            for name in ["", "a", "ab"] {
                let mut deck = pile(vec![card("hBP01-021", 0, amount)]);
                *deck.name_mut() = Some(name.to_string()).filter(|name| !name.is_empty());
                let link = deck_link(APP_URL, &deck, &db).unwrap();
                assert!(
                    link.ends_with(|c: char| c.is_ascii_alphanumeric()),
                    "{link}"
                );
            }
        }
    }

    #[test]
    fn large_piles_do_not_fit() {
        let db = fixture_db();
        let cards = |count: u32| {
            pile(
                (0..count)
                    .map(|i| CommonCard {
                        card_number: format!("hBP01-{i:03}"),
                        illustration_idx: None,
                        amount: 1,
                    })
                    .collect(),
            )
        };
        let link = deck_link(APP_URL, &cards(300), &db).unwrap();
        assert!(link.len() <= MAX_LINK_LENGTH);
        assert_eq!(
            deck_link(APP_URL, &cards(900), &db),
            Err(LinkError::TooLarge)
        );
        assert_eq!(
            deck_link(
                APP_URL,
                &pile(vec![card("hBP01-021", 0, MAX_AMOUNT + 1)]),
                &db
            ),
            Err(LinkError::TooLarge)
        );
    }

    #[test]
    fn fragments() {
        let deck_log = |code: &str| Some(Link::DeckLog(code.into()));
        assert_eq!(Link::from_fragment("#decklog=6ADJR"), deck_log("6adjr"));
        assert_eq!(Link::from_fragment("decklog=6adjr&x=1"), deck_log("6adjr"));
        let url = "https://decklog-en.bushiroad.com/ja/view/5d33a";
        assert_eq!(
            Link::from_fragment(&format!("#decklog={url}")),
            deck_log(url)
        );
        assert_eq!(
            Link::from_fragment(
                "#decklog=https%3A%2F%2Fdecklog-en.bushiroad.com%2Fja%2Fview%2F5D33A"
            ),
            deck_log(url)
        );
        assert_eq!(
            Link::from_fragment("#deck=1Ab_-"),
            Some(Link::Deck("1Ab_-".into()))
        );
        for link in [Link::Deck("1Ab_-".into()), Link::DeckLog("6adjr".into())] {
            assert_eq!(Link::from_fragment(&link.to_fragment()), Some(link));
        }
        for other in ["", "#", "#deck", "#top", "#x=deck"] {
            assert_eq!(Link::from_fragment(other), None);
        }
    }

    #[test]
    fn checksum_is_crc16_xmodem() {
        assert_eq!(checksum(b"123456789"), 0x31c3);
    }
}
