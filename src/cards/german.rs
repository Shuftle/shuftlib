//! German-suited playing cards.
//!
//! Northern packs have 32 cards. Southern packs add the six of each suit,
//! giving 36. The deuce (Daus) is often called the ace. Trick order and
//! point values depend on the game.

use std::fmt::{self, Display};

use crate::cards::Card;

/// The four German suits, in deck order.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Suit {
    /// Eichel.
    #[default]
    Acorns,
    /// Laub or Grün.
    Leaves,
    /// Herz or Rot.
    Hearts,
    /// Schellen.
    Bells,
}

impl Suit {
    /// Every suit, in deck order.
    pub const ALL: [Self; 4] = [Self::Acorns, Self::Leaves, Self::Hearts, Self::Bells];
}

impl Display for Suit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Acorns => "Acorns",
            Self::Leaves => "Leaves",
            Self::Hearts => "Hearts",
            Self::Bells => "Bells",
        })
    }
}

/// The eight ranks of a northern German pack.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum NorthernGermanRank {
    /// Daus.
    #[default]
    Deuce = 2,
    /// Seven.
    Seven = 7,
    /// Eight.
    Eight,
    /// Nine.
    Nine,
    /// Ten.
    Ten,
    /// The lower court card.
    Unter,
    /// The upper court card.
    Ober,
    /// König.
    King,
}

impl NorthernGermanRank {
    /// Every northern rank, in deck order.
    pub const ALL: [Self; 8] = [
        Self::Deuce,
        Self::Seven,
        Self::Eight,
        Self::Nine,
        Self::Ten,
        Self::Unter,
        Self::Ober,
        Self::King,
    ];
}

impl Display for NorthernGermanRank {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Deuce => "Deuce",
            Self::Seven => "Seven",
            Self::Eight => "Eight",
            Self::Nine => "Nine",
            Self::Ten => "Ten",
            Self::Unter => "Unter",
            Self::Ober => "Ober",
            Self::King => "King",
        })
    }
}

/// The nine ranks of a southern German pack.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SouthernGermanRank {
    /// Daus.
    #[default]
    Deuce = 2,
    /// The extra rank in the southern pack.
    Six = 6,
    /// Seven.
    Seven,
    /// Eight.
    Eight,
    /// Nine.
    Nine,
    /// Ten.
    Ten,
    /// The lower court card.
    Unter,
    /// The upper court card.
    Ober,
    /// König.
    King,
}

impl SouthernGermanRank {
    /// Every southern rank, in deck order.
    pub const ALL: [Self; 9] = [
        Self::Deuce,
        Self::Six,
        Self::Seven,
        Self::Eight,
        Self::Nine,
        Self::Ten,
        Self::Unter,
        Self::Ober,
        Self::King,
    ];
}

impl Display for SouthernGermanRank {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Deuce => "Deuce",
            Self::Six => "Six",
            Self::Seven => "Seven",
            Self::Eight => "Eight",
            Self::Nine => "Nine",
            Self::Ten => "Ten",
            Self::Unter => "Unter",
            Self::Ober => "Ober",
            Self::King => "King",
        })
    }
}

/// A German-suited card. The rank type distinguishes the two packs.
///
/// ```
/// use shuftlib::cards::german::{SouthernGermanCard, SouthernGermanRank, Suit};
///
/// let six = SouthernGermanCard::new(SouthernGermanRank::Six, Suit::Bells);
/// assert_eq!(six.rank(), SouthernGermanRank::Six);
/// assert_eq!(six.suit(), Suit::Bells);
/// assert_eq!(six.to_string(), "Six of Bells");
/// ```
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GermanCard<R> {
    rank: R,
    suit: Suit,
}

/// A card in a 32-card northern German pack.
pub type NorthernGermanCard = GermanCard<NorthernGermanRank>;

/// A card in a 36-card southern German pack.
pub type SouthernGermanCard = GermanCard<SouthernGermanRank>;

impl Card for NorthernGermanCard {}
impl Card for SouthernGermanCard {}

impl<R: Copy> GermanCard<R> {
    /// Creates a card with the given rank and suit.
    pub fn new(rank: R, suit: Suit) -> Self {
        Self { rank, suit }
    }

    /// The rank of the card.
    pub fn rank(&self) -> R {
        self.rank
    }

    /// The suit of the card.
    pub fn suit(&self) -> Suit {
        self.suit
    }
}

impl<R: Display> Display for GermanCard<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} of {}", self.rank, self.suit)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use anyhow::ensure;

    use super::{NorthernGermanRank, SouthernGermanRank, Suit};
    use crate::cards::deck::Deck;

    #[test]
    fn northern_pack_has_eight_distinct_ranks_per_suit() -> anyhow::Result<()> {
        let deck = Deck::northern_german();
        ensure!(deck.len() == 32);
        for suit in Suit::ALL {
            let ranks: HashSet<_> = deck
                .iter()
                .filter(|card| card.suit() == suit)
                .map(|card| card.rank())
                .collect();
            ensure!(ranks.len() == 8);
            ensure!(ranks == NorthernGermanRank::ALL.into_iter().collect());
        }
        Ok(())
    }

    #[test]
    fn southern_pack_adds_just_the_four_sixes() -> anyhow::Result<()> {
        let north: HashSet<_> = Deck::northern_german()
            .iter()
            .map(ToString::to_string)
            .collect();
        let deck = Deck::southern_german();
        let south: HashSet<_> = deck.iter().map(ToString::to_string).collect();
        ensure!(deck.len() == 36);
        ensure!(north.len() == 32 && south.len() == 36);
        ensure!(north.is_subset(&south));
        for suit in Suit::ALL {
            let six = super::SouthernGermanCard::new(SouthernGermanRank::Six, suit);
            ensure!(deck.as_slice().contains(&six));
            ensure!(!north.contains(&six.to_string()));
        }
        Ok(())
    }
}
