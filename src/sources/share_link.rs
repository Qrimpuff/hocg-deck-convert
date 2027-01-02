//! Links that open a deck in the app.
//!
//! What to open is in the URL fragment, which browsers don't send to the web host:
//! - `#deck=<code>`: a whole deck or pile, as made by the "Copy link" button.
//! - `#decklog=<code>`: a Deck Log deck (JP or EN). The full Deck Log URL also works. Made to be
//!   easy to write, for other sites to link to the app.
//!
//! Shared links must keep working, so a deck code never changes meaning: a different layout needs
//! a new [`VERSION`], and [`SharedDeck::decode`] must still read the old ones. The cards must also
//! be found in later card databases, so they are never stored by their position in it, see
//! [`Printing`].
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

use std::{cmp::Reverse, collections::BTreeSet, fmt};

use base64::{
    Engine,
    prelude::{BASE64_STANDARD_NO_PAD, BASE64_URL_SAFE_NO_PAD},
};
use hocg_fan_sim_assets_model::{CardIllustration, CardRarity, CardsDatabase};
use indexmap::IndexSet;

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

/// Which printing of a card it is, in a way that lasts.
///
/// This was chosen by making links with each version of the card database since April 2025, and
/// opening them with the one of January 2027:
/// - official ids find the same printing 99.9% of the time
/// - cards have no official id for weeks or months before their release, often more than 50 at
///   once. At release, their image is replaced (1/8 of the bits of its hash change), and the
///   printings of a card are reordered. The rarity and a small [`Fingerprint`] find the same
///   printing 99.6% of the time, as often as the whole hash, which is 10 times larger. The rarity
///   alone is right 87% of the time with the first printing, and 95% with the last one.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Printing {
    /// 0: only the card number is known
    Unknown,
    /// 1: official card id, on the Japanese site
    Japanese(u32),
    /// 2: same, on the English site
    English(u32),
    /// 3: rarity (string) and image (8 bytes), for cards that aren't released yet
    Image(String, Fingerprint),
    /// 4: rarity (string), without an image
    Rarity(String),
}

impl Printing {
    fn from_illustration(illustration: &CardIllustration) -> Self {
        let first = |ids: &Option<BTreeSet<u32>>| ids.as_ref()?.first().copied();
        if let Some(id) = first(&illustration.manage_id.japanese) {
            return Printing::Japanese(id);
        }
        if let Some(id) = first(&illustration.manage_id.english) {
            return Printing::English(id);
        }
        let rarity = illustration.rarity.clone().into();
        match Fingerprint::from_illustration(illustration) {
            Some(fingerprint) => Printing::Image(rarity, fingerprint),
            None => Printing::Rarity(rarity),
        }
    }

    /// The card number and position of the printing in this database.
    fn find(&self, card_number: &str, db: &CardsDatabase) -> Option<CommonCard> {
        let (rarity, fingerprint) = match self {
            Printing::Unknown => return None,
            // on any card, its number may have been corrected since
            Printing::Japanese(id) => return find_manage_id(CardLanguage::Japanese, *id, db),
            Printing::English(id) => return find_manage_id(CardLanguage::English, *id, db),
            Printing::Image(rarity, fingerprint) => (rarity, Some(fingerprint)),
            Printing::Rarity(rarity) => (rarity, None),
        };
        let rarity = CardRarity::from(rarity.clone());
        let (idx, _) = db
            .get(card_number)?
            .illustrations
            .iter()
            .enumerate()
            // same rarity only without an image, but rarities are sometimes corrected
            .filter(|(_, illustration)| fingerprint.is_some() || illustration.rarity == rarity)
            // the newest one if nothing tells them apart, older ones had an official id
            .min_by_key(|(idx, illustration)| {
                let distance = fingerprint.map_or(0, |fingerprint| {
                    Fingerprint::from_illustration(illustration)
                        .map_or(Fingerprint::UNRELATED, |other| fingerprint.distance(other))
                });
                let other_rarity = illustration.rarity != rarity;
                (
                    distance
                        + if other_rarity {
                            OTHER_RARITY_DISTANCE
                        } else {
                            0
                        },
                    Reverse(*idx),
                )
            })?;
        Some(CommonCard::from_card_number_and_illustration_idx(
            card_number.into(),
            idx,
            0,
        ))
    }

    fn kind(&self) -> u8 {
        match self {
            Printing::Unknown => 0,
            Printing::Japanese(_) => 1,
            Printing::English(_) => 2,
            Printing::Image(..) => 3,
            Printing::Rarity(_) => 4,
        }
    }

    fn write(&self, writer: &mut Writer) {
        match self {
            Printing::Unknown => {}
            Printing::Japanese(id) | Printing::English(id) => writer.number(*id),
            Printing::Image(rarity, Fingerprint(bits)) => {
                writer.string(rarity);
                writer.0.extend(bits.to_be_bytes());
            }
            Printing::Rarity(rarity) => writer.string(rarity),
        }
    }

    fn read(kind: u8, reader: &mut Reader) -> Option<Self> {
        Some(match kind {
            0 => Printing::Unknown,
            1 => Printing::Japanese(reader.number()?),
            2 => Printing::English(reader.number()?),
            3 => Printing::Image(
                reader.string()?,
                Fingerprint(u64::from_be_bytes(reader.bytes()?)),
            ),
            4 => Printing::Rarity(reader.string()?),
            _ => return None,
        })
    }
}

fn find_manage_id(language: CardLanguage, id: u32, db: &CardsDatabase) -> Option<CommonCard> {
    Some(CommonCard::from_manage_id((language, id), 0, db)).filter(|card| !card.is_unknown(db))
}

/// How much another rarity counts, in bits of a [`Fingerprint`].
const OTHER_RARITY_DISTANCE: u32 = 10;

/// 64 bits of the 544 of the perceptual hash of a card image (`H32` in the card database), evenly
/// spread over the card: the first ones are only the top of it, which looks alike on all the
/// printings of a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fingerprint(u64);

impl Fingerprint {
    /// The distance between images that have nothing in common.
    const UNRELATED: u32 = 32;

    fn from_illustration(illustration: &CardIllustration) -> Option<Self> {
        let hash = illustration
            .img_hash
            .split('|')
            .find_map(|part| part.strip_prefix("H32="))?;
        let hash: [u8; 544 / 8] = BASE64_STANDARD_NO_PAD.decode(hash).ok()?.try_into().ok()?;
        Some(Self((0..64).fold(0, |bits, i| {
            // the middle of each 64th
            let position = (17 * i + 8) / 2;
            bits | u64::from(hash[position / 8] >> (position % 8) & 1) << i
        })))
    }

    fn distance(self, other: Self) -> u32 {
        (self.0 ^ other.0).count_ones()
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
        if let Some(card) = self.printing.find(&self.card_number, db) {
            let amount = self.amount;
            return (CommonCard { amount, ..card }, true);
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

    fn bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (bytes, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*bytes)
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
        // no official id yet: this one has an image, and the one of hBP01-032 doesn't
        db.get_mut("hBP08-068").unwrap().illustrations[1].img_hash = "v3|H32=pKqmXxNzsYpZVbITyawVVawqK0xCTnY10kpo5LZyqR2KbZSyplija2GmqagrqdEsKlu2S0td0ixL1STJam2ydEm6qNI|CYM=5B6B27|L=JP".into();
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
            card("hBP01-032", 2, 1),
            CommonCard {
                card_number: "NEW".into(),
                illustration_idx: None,
                amount: 3,
            },
        ])
    }
    const DECK_V1: &str = "1ABzjgZnjgYTjgZvjgYTjg4fjg4Pjgq0g4piE77iPBAVoQlAwMQVoU0QxMwVoQlAwOQRoWTAxAQkACCUEIQAW6xT5ARL5DQEgABY1CQJfsBcBoQMC7hRzUA";
    const PILE_V1: &str =
        "1AQADBWhCUDAxBWhCUDA4A05FVwUJAAgjAqwCAFLlARMBRQFTRmBSp-ywteQMACEBQxgCAABlgA";

    /// Real cards, shared before some of their printings were released (2026-04-16 and 2026-10-01),
    /// then opened on 2027-01-02. In between, they got an official id, another image, and another
    /// position.
    #[test]
    fn links_made_before_a_release_find_the_same_printings() {
        #[derive(serde::Deserialize)]
        struct Aging {
            then: CardsDatabase,
            now: CardsDatabase,
            same_printing: std::collections::BTreeMap<String, Vec<usize>>,
        }
        let Aging {
            then,
            now,
            same_printing,
        } = serde_json::from_str(include_str!("testdata/share_link_aging.json")).unwrap();

        let mut moved = 0;
        for (card_number, now_indices) in &same_printing {
            for (idx, now_idx) in now_indices.iter().enumerate() {
                let link = deck_link(APP_URL, &pile(vec![card(card_number, idx, 1)]), &then);
                assert_eq!(
                    open(&link.unwrap(), &now),
                    (pile(vec![card(card_number, *now_idx, 1)]), vec![]),
                    "printing {idx} of {card_number}"
                );
                moved += usize::from(idx != *now_idx);
            }
        }
        assert!(moved > 5, "{moved}");
    }

    /// A deck made only of cards that aren't released yet must fit, with room for a long name.
    #[test]
    fn unreleased_decks_are_short() {
        let unreleased = |i: u32| SharedCard {
            card_number: format!("hBP{:02}-{i:03}", 12 + i % 2),
            printing: Printing::Image("OSR".into(), Fingerprint(u64::MAX / u64::from(i))),
            amount: 4,
        };
        let deck = SharedDeck {
            name: Some("ホロライブ".into()),
            cards: SharedCards::Pile((1..=20).map(unreleased).collect()),
        };
        let code = deck.encode().unwrap();
        assert!(code.len() < 450, "{} characters", code.len());
        assert_eq!(SharedDeck::decode(&code), Ok(deck));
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
