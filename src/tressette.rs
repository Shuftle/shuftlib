//! Tressette for four players in two partnerships, played counter-clockwise.
//!
//! - Each seat must follow the led suit if it can; the strongest card of that
//!   suit takes the trick. From strongest: Three, Two, Ace, King, Knight, Jack,
//!   then Seven down to Four.
//! - Cards are worth thirds of a point (see [`TressetteCard::thirds`]). A team
//!   scores a point for every three thirds it took, and one for the last
//!   trick: eleven points a hand.
//! - A team wins with at least [`SCORE_TO_WIN`] points and more than the other.
//! - Declarations (accusi, see [`declaration`]) are made on the seat's turn,
//!   before it plays, and count only for a team that scored from its tricks,
//!   the last one included.
//! - Signals ([`signal`]) are given only with a lead.
//! - When declarations may be made, what others learn from them, and which
//!   signals are allowed are set by the [`Config`].
//! - A seat that [forfeits](crate::engine::Session::forfeit) loses the game for
//!   its team.
//!
//! # Playing
//!
//! ```
//! # use std::error::Error;
//! use shuftlib::{
//!     engine::{Observation, Session, Status},
//!     rand::{SeedableRng, rngs::StdRng, seq::IndexedRandom},
//!     tressette::{
//!         Config, Tressette,
//!         declaration::{Declarations, Visibility, Window},
//!         signal::Signals,
//!     },
//! };
//!
//! // In a real game, the generator must be unpredictable, e.g. `shuftlib::rand::rng()`.
//! let mut rng = StdRng::seed_from_u64(42);
//! // Accusi on the first three tricks, told to everyone, and every signal allowed.
//! let config = Config {
//!     declarations: Declarations {
//!         window: Window::FirstThreeTricks,
//!         visibility: Visibility::Exact,
//!     },
//!     signals: Signals::all(),
//! };
//! let mut session = Session::<Tressette>::new(config);
//! let outcome = loop {
//!     match session.status() {
//!         Status::Chance => {
//!             session.resolve_chance(&mut rng)?;
//!         }
//!         // Tressette waits on one seat at a time, and it picks one of its
//!         // legal actions: a card, a declaration, or a lead with a signal.
//!         Status::ToAct(seats) => {
//!             let seat = *seats.first().ok_or("nobody to act")?;
//!             let legal = session.observe(seat).legal_actions();
//!             let action = *legal.choose(&mut rng).ok_or("no legal action")?;
//!             session.act(seat, action)?;
//!         }
//!         Status::Over(outcome) => break outcome,
//!     }
//! };
//! assert!(outcome.score[outcome.winner] >= 31);
//!
//! // The log holds every deal and every action: it replays on its own.
//! let replay = Session::<Tressette>::replay(config, session.log().to_vec())?;
//! assert_eq!(replay, session);
//! # Ok::<(), Box<dyn Error>>(())
//! ```

use std::collections::HashSet;

use rand::{Rng, RngExt};

use crate::{
    cards::{
        deck::Deck,
        italian::{PerSuit, Suit},
    },
    engine::{Events, Game, Observation, Status, Turn, Viewer, Waiting},
};

mod card;
pub mod declaration;
pub mod signal;
mod table;
mod trick;

pub use card::TressetteCard;
use declaration::{Declaration, DeclarationRefusal, DeclarationSeen, Declared};
use signal::{Signal, SignalRefusal};
pub use table::{PerSeat, PerTeam, Seat, Team};
use trick::Held;
pub use trick::{CompletedTrick, Trick};

/// The score a team needs to win, provided it's ahead.
pub const SCORE_TO_WIN: u8 = 31;

/// The points a team must score from its tricks in a hand for its
/// declarations to count.
const TRICK_POINTS_FOR_DECLARATIONS: u8 = 1;

/// The rules a game is played with. The default has declarations on the
/// first three tricks, with full visibility, and no signals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Config {
    /// When declarations may be made, and what other seats learn from them.
    pub declarations: declaration::Declarations,
    /// The signals a seat leading a trick may give.
    pub signals: signal::Signals,
}

/// The number of cards each seat is dealt.
pub const HAND_SIZE: usize = 10;

/// The dealer hands out this many cards at a time.
const DEAL_BATCH: usize = 5;

/// A game of Tressette. See the [module documentation](self) for the rules.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Tressette {
    config: Config,
    score: PerTeam<u8>,
    /// The dealer of the current or last hand. `None` until the first deal.
    dealer: Option<Seat>,
    phase: Phase,
}

/// Where a game stands.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Phase {
    /// Waiting for the next hand to be dealt.
    AwaitingDeal,
    /// A hand is being played. Boxed, as it's much larger than the others.
    Playing(Box<Hand>),
    /// The game is over.
    Over(Outcome),
}

impl Phase {
    /// Returns the hand being played, if any.
    fn hand(&self) -> Option<&Hand> {
        match self {
            Self::Playing(hand) => Some(hand),
            Self::AwaitingDeal | Self::Over(_) => None,
        }
    }
}

/// The chance outcome of Tressette: a deal.
///
/// The first dealer of a game is drawn at random, and the deal then passes
/// to the next seat, so only the first deal may have any `dealer`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Deal {
    dealer: Seat,
    hands: PerSeat<[TressetteCard; HAND_SIZE]>,
}

/// Why hands can't make a [`Deal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[error("a card is dealt more than once")]
pub struct RepeatedCard;

impl Deal {
    /// Returns the deal of `hands` by `dealer`.
    ///
    /// # Errors
    ///
    /// Returns [`RepeatedCard`] if a card is in the hands more than once.
    pub fn new(
        dealer: Seat,
        hands: PerSeat<[TressetteCard; HAND_SIZE]>,
    ) -> Result<Self, RepeatedCard> {
        let distinct: HashSet<TressetteCard> =
            Seat::ALL.iter().flat_map(|&seat| hands[seat]).collect();
        if distinct.len() == Seat::ALL.len() * HAND_SIZE {
            Ok(Self { dealer, hands })
        } else {
            Err(RepeatedCard)
        }
    }

    /// Returns the seat dealing.
    pub fn dealer(&self) -> Seat {
        self.dealer
    }

    /// Returns the cards each seat is dealt.
    pub fn hands(&self) -> &PerSeat<[TressetteCard; HAND_SIZE]> {
        &self.hands
    }

    /// Returns the dealer and the hands, consuming the deal.
    pub fn into_parts(self) -> (Seat, PerSeat<[TressetteCard; HAND_SIZE]>) {
        let Self { dealer, hands } = self;
        (dealer, hands)
    }

    /// Shuffles the deck with `rng` and deals it from `dealer`, five cards at
    /// a time starting from the seat after them.
    pub fn shuffled(dealer: Seat, rng: &mut impl Rng) -> Self {
        let mut deck = deck();
        deck.shuffle(rng);
        Self::from_deck(dealer, deck)
    }

    /// Deals `deck` from `dealer`, five cards at a time from the top,
    /// starting from the seat after them.
    fn from_deck(dealer: Seat, deck: Deck<TressetteCard>) -> Self {
        let mut hands = PerSeat::<[TressetteCard; HAND_SIZE]>::default();
        for seat in Seat::ALL {
            // The top of the deck is its last card.
            let dealt = deck
                .iter()
                .rev()
                .enumerate()
                .filter(|(drawn, _)| dealer.after(drawn / DEAL_BATCH + 1) == seat)
                .map(|(_, &card)| card);
            for (slot, card) in hands[seat].iter_mut().zip(dealt) {
                *slot = card;
            }
        }
        Self { dealer, hands }
    }
}

/// Returns the 40 cards of the Italian deck, in deck order.
fn deck() -> Deck<TressetteCard> {
    Deck::italian()
        .into_iter()
        .map(TressetteCard::from)
        .collect()
}

/// A hand being played.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Hand {
    cards: PerSeat<Vec<TressetteCard>>,
    /// What each team took so far.
    taken: PerTeam<Vec<TressetteCard>>,
    trick: Trick,
    /// The last trick completed, if any.
    last_trick: Option<CompletedTrick>,
    /// What each seat declared this hand.
    declared: PerSeat<Vec<Declared>>,
    /// The suits each seat signalled in this hand.
    signalled: PerSeat<PerSuit<bool>>,
    /// The suits that opened a trick so far this hand.
    led: PerSuit<bool>,
}

impl Hand {
    /// Returns what a declaration by `seat` is read against, under `rules`.
    fn declaration_context(
        &self,
        rules: declaration::Declarations,
        seat: Seat,
    ) -> declaration::Context<'_> {
        declaration::Context {
            rules,
            trick: self.current_trick(),
            hand: &self.cards[seat],
            declared: &self.declared[seat],
        }
    }

    /// Returns what a signal by `seat` is read against, under `rules`.
    fn signal_context(&self, rules: signal::Signals, seat: Seat) -> signal::Context {
        signal::Context {
            rules,
            signalled: self.signalled[seat],
            led: self.led,
        }
    }

    /// Makes `declaration` for `seat` under `rules`, or returns why it can't
    /// be made, leaving the hand unchanged.
    fn declare(
        &mut self,
        seat: Seat,
        declaration: Declaration,
        rules: declaration::Declarations,
        events: &mut Events<Seat, Event>,
    ) -> Result<(), Error> {
        let made = declaration::declare(declaration, &self.declaration_context(rules, seat))?;
        self.declared[seat].push(made);
        events.public(Event::Declared {
            seat,
            declaration: made.seen(rules.visibility),
        });
        Ok(())
    }

    /// Plays `card` for `seat`, leading with `signal` if it's set, under the
    /// signal `rules`, or returns why it can't be played, leaving the hand
    /// unchanged. Once the hand's last card is played, returns what each team
    /// scores for it.
    fn play(
        &mut self,
        seat: Seat,
        card: TressetteCard,
        signal: Option<Signal>,
        rules: signal::Signals,
        events: &mut Events<Seat, Event>,
    ) -> Result<Option<PerTeam<u8>>, Error> {
        let leading = self.trick.led_suit().is_none();
        let held = Held::new(card, &self.cards[seat])?;
        let completed = match signal {
            Some(signal) => {
                let context = self.signal_context(rules, seat);
                self.trick.lead(held, signal, &context)?;
                None
            }
            None => self.trick.follow(held)?,
        };
        if leading {
            self.led[card.suit()] = true;
        }
        self.cards[seat].retain(|&held| held != card);
        events.public(Event::CardPlayed { seat, card });
        if let Some(signal) = signal {
            self.signalled[seat][card.suit()] = true;
            events.public(Event::Signalled { seat, signal });
        }
        let Some(trick) = completed else {
            return Ok(None);
        };
        self.taken[trick.taker().team()].extend(trick.cards());
        self.last_trick = Some(trick);
        events.public(Event::TrickTaken { trick });
        let over = Seat::ALL.iter().all(|&seat| self.cards[seat].is_empty());
        Ok(over.then(|| self.points(trick.taker())))
    }

    /// Returns the 1-based number of the trick being played.
    fn current_trick(&self) -> usize {
        let taken: usize = Team::ALL.iter().map(|&team| self.taken[team].len()).sum();
        taken / Seat::ALL.len() + 1
    }

    /// Returns what each team scores for this hand, once every card has been
    /// played and `last_taker` took the last trick: its points from tricks,
    /// plus its declarations if those points are enough for them to count.
    fn points(&self, last_taker: Seat) -> PerTeam<u8> {
        PerTeam::from_fn(|team| {
            let thirds: u8 = self.taken[team].iter().map(TressetteCard::thirds).sum();
            let from_tricks = thirds / 3 + u8::from(team == last_taker.team());
            if from_tricks < TRICK_POINTS_FOR_DECLARATIONS {
                return from_tricks;
            }
            let declared: u8 = Seat::ALL
                .iter()
                .filter(|seat| seat.team() == team)
                .flat_map(|&seat| &self.declared[seat])
                .map(|made| made.declaration().points())
                .sum();
            from_tricks + declared
        })
    }
}

/// Something a seat can do on its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    /// Plays a card from the hand, or leads with it without a signal.
    Play(TressetteCard),
    /// Declares an accuso or a napoli held in the hand, before playing. The
    /// seat keeps its turn.
    Declare(Declaration),
    /// Leads a trick with a card from the hand, giving a signal with it.
    Lead {
        /// The card led.
        card: TressetteCard,
        /// The signal given.
        signal: Signal,
    },
}

/// Something that happened in the game.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Event {
    /// A new hand was dealt.
    HandDealt {
        /// The seat that dealt.
        dealer: Seat,
    },
    /// The receiving seat was dealt these cards. Only that seat gets this
    /// event.
    CardsReceived {
        /// The cards dealt.
        cards: [TressetteCard; HAND_SIZE],
    },
    /// A card was played.
    CardPlayed {
        /// The seat that played it.
        seat: Seat,
        /// The card played.
        card: TressetteCard,
    },
    /// The seat that just led the trick gave a signal with its card.
    Signalled {
        /// The seat that led.
        seat: Seat,
        /// The signal given.
        signal: Signal,
    },
    /// A seat made a declaration.
    Declared {
        /// The seat that declared.
        seat: Seat,
        /// The declaration, as the rules let everyone see it.
        declaration: DeclarationSeen,
    },
    /// A trick was completed. Its taker leads the next one.
    TrickTaken {
        /// The completed trick.
        trick: CompletedTrick,
    },
    /// Every card of the hand was played and the hand was scored.
    HandScored {
        /// What each team scored in this hand.
        points: PerTeam<u8>,
        /// The score of the game, this hand included.
        score: PerTeam<u8>,
    },
    /// A seat forfeited, losing the game for its team.
    Forfeited {
        /// The seat that forfeited.
        seat: Seat,
    },
    /// The game is over.
    GameWon {
        /// The winning team.
        winner: Team,
    },
}

/// Why an action or a deal breaks the rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum Error {
    /// No hand is being played. [`Session`](crate::engine::Session) only
    /// lets seats act during a hand, so it never returns this.
    #[error("no hand is being played")]
    NoHandInProgress,
    /// A hand is being played, or the game is over, so nothing can be dealt.
    /// [`Session`](crate::engine::Session) only applies deals between hands,
    /// so it never returns this.
    #[error("the game isn't waiting for a deal")]
    NotAwaitingDeal,
    /// The deal isn't by the seat whose turn it is to deal.
    #[error("the deal must be by {expected}")]
    WrongDealer {
        /// The seat whose turn it is to deal.
        expected: Seat,
    },
    /// The card isn't in the acting seat's hand.
    #[error("{card} is not in the hand")]
    CardNotInHand {
        /// The card played.
        card: TressetteCard,
    },
    /// The seat tried to lead, but the trick already has a card.
    #[error("the trick has already been led")]
    NotLeading,
    /// The card doesn't follow the led suit, and the hand has cards of it.
    #[error("{card} was played, but the hand must follow {required}")]
    MustFollowSuit {
        /// The card played.
        card: TressetteCard,
        /// The suit that led the trick.
        required: Suit,
    },
    /// The declaration can't be made now.
    #[error("{declaration} can't be declared: {reason}")]
    CannotDeclare {
        /// The declaration attempted.
        declaration: Declaration,
        /// Why it can't be made.
        reason: DeclarationRefusal,
    },
    /// The signal can't be given with this lead.
    #[error("{signal} can't be given: {reason}")]
    CannotSignal {
        /// The signal given.
        signal: Signal,
        /// Why it can't be given.
        reason: SignalRefusal,
    },
}

/// The result of a finished game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Outcome {
    /// The winning team.
    pub winner: Team,
    /// The final score. It may fall short of [`SCORE_TO_WIN`] if the game
    /// ended because a seat forfeited.
    pub score: PerTeam<u8>,
    /// The seat that forfeited, if that's how the game ended.
    pub forfeited: Option<Seat>,
}

/// What a seat is allowed to know about the game: its own hand, and
/// everything on the table. A spectator sees the table only.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct View {
    viewer: Viewer<Seat>,
    status: Status<Seat, Outcome>,
    hand: Vec<TressetteCard>,
    hand_sizes: PerSeat<usize>,
    trick: Option<Trick>,
    last_trick: Option<CompletedTrick>,
    tricks_taken: PerTeam<usize>,
    score: PerTeam<u8>,
    dealer: Option<Seat>,
    declared: PerSeat<Vec<DeclarationSeen>>,
    legal_cards: Vec<TressetteCard>,
    declarable: Vec<Declaration>,
    leads: Vec<(TressetteCard, Signal)>,
}

impl View {
    /// Returns who is observing.
    pub fn viewer(&self) -> Viewer<Seat> {
        self.viewer
    }

    /// Returns the observing seat's hand. Empty for a spectator.
    pub fn hand(&self) -> &[TressetteCard] {
        &self.hand
    }

    /// Returns how many cards each seat holds.
    pub fn hand_sizes(&self) -> PerSeat<usize> {
        self.hand_sizes
    }

    /// Returns the trick being played, or `None` between hands.
    pub fn trick(&self) -> Option<&Trick> {
        self.trick.as_ref()
    }

    /// Returns the last trick completed in this hand, which the rules let
    /// anyone look back at, or `None` before the first one and between
    /// hands.
    pub fn last_trick(&self) -> Option<&CompletedTrick> {
        self.last_trick.as_ref()
    }

    /// Returns how many tricks each team has taken in this hand.
    pub fn tricks_taken(&self) -> PerTeam<usize> {
        self.tricks_taken
    }

    /// Returns the score of the game.
    pub fn score(&self) -> PerTeam<u8> {
        self.score
    }

    /// Returns the seat that dealt the current or last hand, or `None`
    /// before the first deal.
    pub fn dealer(&self) -> Option<Seat> {
        self.dealer
    }

    /// Returns what each seat declared in this hand, in order: exactly for
    /// the observing seat's own declarations, as the rules let everyone see
    /// them for the others. Empty between hands.
    pub fn declared(&self) -> &PerSeat<Vec<DeclarationSeen>> {
        &self.declared
    }

    /// Returns the cards the observing seat may play. Empty when it's not
    /// that seat's turn, and for a spectator.
    pub fn legal_cards(&self) -> &[TressetteCard] {
        &self.legal_cards
    }

    /// Returns the declarations the observing seat may make now. Empty when
    /// it's not that seat's turn, outside the tricks the rules allow, and for
    /// a spectator.
    pub fn declarable(&self) -> &[Declaration] {
        &self.declarable
    }

    /// Returns the cards the observing seat may lead with a signal now, each
    /// with the signal. Empty when it isn't leading the trick, and for a
    /// spectator.
    pub fn leads(&self) -> &[(TressetteCard, Signal)] {
        &self.leads
    }
}

impl Observation for View {
    type Seat = Seat;
    type Action = Action;
    type Outcome = Outcome;
    type Legal = Vec<Action>;

    fn status(&self) -> Status<Seat, Outcome> {
        self.status.clone()
    }

    fn legal_actions(&self) -> Vec<Action> {
        self.legal_cards
            .iter()
            .copied()
            .map(Action::Play)
            .chain(self.declarable.iter().copied().map(Action::Declare))
            .chain(
                self.leads
                    .iter()
                    .map(|&(card, signal)| Action::Lead { card, signal }),
            )
            .collect()
    }
}

impl Tressette {
    /// Returns the team that has won with the score, if any: the one with at
    /// least [`SCORE_TO_WIN`] points and more than the other.
    fn winner(&self) -> Option<Team> {
        Team::ALL.into_iter().find(|&team| {
            self.score[team] >= SCORE_TO_WIN && self.score[team] > self.score[team.opponent()]
        })
    }

    /// Adds the `points` of the hand that just ended to the score, and either
    /// ends the game or waits for the next deal.
    fn score_hand(&mut self, points: PerTeam<u8>, events: &mut Events<Seat, Event>) {
        // The game ends as soon as a team at 31 or more is ahead, so scores
        // only grow past that while the teams stay tied, which with
        // declarations can happen. Reaching 255 would take a dozen tied hands
        // in a row, so the score saturates there rather than wrapping.
        for team in Team::ALL {
            self.score[team] = self.score[team].saturating_add(points[team]);
        }
        events.public(Event::HandScored {
            points,
            score: self.score,
        });
        match self.winner() {
            Some(winner) => self.end(winner, None, events),
            None => self.phase = Phase::AwaitingDeal,
        }
    }

    /// Ends the game with `winner` winning, by forfeit of `forfeited` if it's
    /// set.
    fn end(&mut self, winner: Team, forfeited: Option<Seat>, events: &mut Events<Seat, Event>) {
        events.public(Event::GameWon { winner });
        self.phase = Phase::Over(Outcome {
            winner,
            score: self.score,
            forfeited,
        });
    }
}

impl Game for Tressette {
    type Config = Config;
    type Seat = Seat;
    type Action = Action;
    type Chance = Deal;
    type Event = Event;
    type Observation = View;
    type Outcome = Outcome;
    type Error = Error;

    fn seats(_config: &Config) -> &[Seat] {
        &Seat::ALL
    }

    fn new(config: &Config) -> Self {
        Self {
            config: *config,
            score: PerTeam::default(),
            dealer: None,
            phase: Phase::AwaitingDeal,
        }
    }

    fn status(&self) -> Status<Seat, Outcome> {
        match &self.phase {
            Phase::AwaitingDeal => Status::Chance,
            Phase::Playing(hand) => Status::ToAct(Waiting::one(hand.trick.next_to_play())),
            Phase::Over(outcome) => Status::Over(*outcome),
        }
    }

    fn act(&mut self, turn: Turn<Seat>, action: Action) -> Result<Events<Seat, Event>, Error> {
        let Phase::Playing(hand) = &mut self.phase else {
            return Err(Error::NoHandInProgress);
        };
        let seat = turn.seat();
        let mut events = Events::new();
        let points = match action {
            Action::Declare(declaration) => {
                hand.declare(seat, declaration, self.config.declarations, &mut events)?;
                None
            }
            Action::Play(card) => hand.play(seat, card, None, self.config.signals, &mut events)?,
            Action::Lead { card, signal } => {
                hand.play(seat, card, Some(signal), self.config.signals, &mut events)?
            }
        };
        if let Some(points) = points {
            self.score_hand(points, &mut events);
        }
        Ok(events)
    }

    fn sample_chance(&self, rng: &mut impl Rng) -> Option<Deal> {
        if !matches!(self.phase, Phase::AwaitingDeal) {
            return None;
        }
        let dealer = match self.dealer {
            Some(previous) => previous.next(),
            None => Seat::North.after(rng.random_range(0..Seat::ALL.len())),
        };
        Some(Deal::shuffled(dealer, rng))
    }

    fn apply_chance(&mut self, deal: Deal) -> Result<Events<Seat, Event>, Error> {
        if !matches!(self.phase, Phase::AwaitingDeal) {
            return Err(Error::NotAwaitingDeal);
        }
        if let Some(expected) = self
            .dealer
            .map(Seat::next)
            .filter(|&expected| expected != deal.dealer)
        {
            return Err(Error::WrongDealer { expected });
        }

        let Deal { dealer, hands } = deal;
        let mut events = Events::new();
        events.public(Event::HandDealt { dealer });
        for seat in Seat::ALL {
            events.private(seat, Event::CardsReceived { cards: hands[seat] });
        }
        self.dealer = Some(dealer);
        self.phase = Phase::Playing(Box::new(Hand {
            cards: PerSeat::from_fn(|seat| hands[seat].to_vec()),
            taken: PerTeam::default(),
            trick: Trick::new(dealer.next()),
            last_trick: None,
            declared: PerSeat::default(),
            signalled: PerSeat::default(),
            led: PerSuit::default(),
        }));
        Ok(events)
    }

    fn forfeit(&mut self, turn: Turn<Seat>) -> Events<Seat, Event> {
        let seat = turn.seat();
        let mut events = Events::new();
        events.public(Event::Forfeited { seat });
        self.end(seat.team().opponent(), Some(seat), &mut events);
        events
    }

    fn observe(&self, viewer: Viewer<Seat>) -> View {
        let hand = self.phase.hand();
        let to_act = hand
            .zip(viewer.seat())
            .filter(|(hand, seat)| hand.trick.next_to_play() == *seat);
        View {
            viewer,
            status: self.status(),
            hand: hand
                .zip(viewer.seat())
                .map_or_default(|(hand, seat)| hand.cards[seat].clone()),
            hand_sizes: PerSeat::from_fn(|seat| hand.map_or(0, |hand| hand.cards[seat].len())),
            trick: hand.map(|hand| hand.trick),
            last_trick: hand.and_then(|hand| hand.last_trick),
            tricks_taken: PerTeam::from_fn(|team| {
                hand.map_or(0, |hand| hand.taken[team].len() / Seat::ALL.len())
            }),
            score: self.score,
            dealer: self.dealer,
            declared: hand.map_or_default(|hand| {
                PerSeat::from_fn(|seat| {
                    hand.declared[seat]
                        .iter()
                        .map(|&made| {
                            if viewer.seat() == Some(seat) {
                                DeclarationSeen::Exact(made.declaration())
                            } else {
                                made.seen(self.config.declarations.visibility)
                            }
                        })
                        .collect()
                })
            }),
            legal_cards: to_act
                .map_or_default(|(hand, seat)| trick::playable(&hand.cards[seat], &hand.trick)),
            declarable: to_act.map_or_default(|(hand, seat)| {
                declaration::allowed(&hand.declaration_context(self.config.declarations, seat))
            }),
            leads: to_act.map_or_default(|(hand, seat)| {
                signal::allowed(
                    &hand.signal_context(self.config.signals, seat),
                    &hand.cards[seat],
                    &hand.trick,
                )
                .into_iter()
                .map(|lead| (lead.card(), lead.signal()))
                .collect()
            }),
        }
    }
}

#[cfg(any(test, feature = "testing"))]
/// Test utilities for the Tressette module.
pub(crate) mod test_utils {
    use super::{
        Action, Config, Deal, HAND_SIZE, SCORE_TO_WIN, Seat, Tressette, TressetteCard, deck,
        declaration::{
            DeclarableRank,
            test_utils::{declaration_rules_strategy, declaration_strategy},
        },
        signal::test_utils::signal_strategy,
    };
    use crate::{
        cards::{deck::Deck, italian::Suit},
        engine::{Observation, Session, Status, StepOf, UpdateOf},
    };
    use proptest::{
        collection::vec, option, prelude::*, sample::Index, test_runner::TestCaseError,
    };

    pub use super::{
        card::test_utils::{cards_of_size_strategy, cards_strategy, tressette_card_strategy},
        table::test_utils::seat_strategy,
        trick::test_utils::trick_strategy,
    };

    /// Generates any game configuration.
    pub fn config_strategy() -> impl Strategy<Value = Config> {
        (
            declaration_rules_strategy(),
            super::signal::test_utils::signal_rules_strategy(),
        )
            .prop_map(|(declarations, signals)| Config {
                declarations,
                signals,
            })
    }

    /// Generates a hand a seat could hold: 1 to [`HAND_SIZE`] distinct cards.
    pub fn hand_strategy() -> impl Strategy<Value = Vec<TressetteCard>> {
        cards_of_size_strategy(1..=HAND_SIZE)
    }

    /// Generates any deal: any dealer, and the whole deck shuffled into the
    /// four hands.
    pub fn deal_strategy() -> impl Strategy<Value = Deal> {
        (seat_strategy(), shuffled_deck_strategy())
            .prop_map(|(dealer, deck)| Deal::from_deck(dealer, deck))
    }

    /// Generates the whole deck, in any order.
    pub(crate) fn shuffled_deck_strategy() -> impl Strategy<Value = Deck<TressetteCard>> {
        Just(deck().into_iter().collect::<Vec<_>>())
            .prop_shuffle()
            .prop_map(Deck::from)
    }

    /// Generates any action, whether or not it could be taken.
    pub fn action_strategy() -> impl Strategy<Value = Action> {
        prop_oneof![
            tressette_card_strategy().prop_map(Action::Play),
            declaration_strategy().prop_map(Action::Declare),
            (tressette_card_strategy(), signal_strategy())
                .prop_map(|(card, signal)| Action::Lead { card, signal }),
        ]
    }

    /// Generates any step, whether or not it could be taken.
    pub fn step_strategy() -> impl Strategy<Value = StepOf<Tressette>> {
        prop_oneof![
            deal_strategy().prop_map(StepOf::<Tressette>::Chance),
            (seat_strategy(), action_strategy())
                .prop_map(|(seat, action)| StepOf::<Tressette>::Act { seat, action }),
            seat_strategy().prop_map(|seat| StepOf::<Tressette>::Forfeit { seat }),
        ]
    }

    /// The most actions a hand can take: every card played, and every seat
    /// making every declaration it can, a napoli per suit and an accuso per
    /// rank.
    pub(crate) const MAX_HAND_ACTIONS: usize =
        Seat::ALL.len() * (HAND_SIZE + Suit::ALL.len() + DeclarableRank::ALL.len());

    /// The points a hand gives for tricks: the deck's thirds always make ten,
    /// and the last trick makes one more.
    const HAND_TRICK_POINTS: u8 = 11;

    /// The most hands a game lasts unless the teams tie. The leader holds at
    /// least half of the trick points given so far, and past this many hands
    /// that is more than [`SCORE_TO_WIN`].
    const HANDS_TO_DECIDE: u8 = (2 * SCORE_TO_WIN - 1).div_ceil(HAND_TRICK_POINTS);

    /// Generates a game after random legal play: in progress at any point,
    /// won, or forfeited.
    pub fn played_session_strategy() -> impl Strategy<Value = Session<Tressette>> {
        (config_strategy(), path_strategy())
            .prop_filter_map("legal play is accepted", |(config, path)| {
                play_along(config, path, &mut ()).ok()
            })
    }

    /// The choices that decide a game: who deals first, how each hand is
    /// dealt, which legal action each turn takes, and whether a seat
    /// forfeits once they run out.
    #[derive(Debug, Clone)]
    pub(crate) struct Path {
        dealer: Seat,
        decks: Vec<Deck<TressetteCard>>,
        choices: Vec<Index>,
        forfeit: Option<Seat>,
    }

    /// Generates a path through a game, long enough to end it unless the
    /// teams tie.
    pub(crate) fn path_strategy() -> impl Strategy<Value = Path> {
        let hands = usize::from(HANDS_TO_DECIDE);
        (
            seat_strategy(),
            vec(shuffled_deck_strategy(), hands),
            vec(any::<Index>(), 0..=hands * MAX_HAND_ACTIONS),
            option::of(seat_strategy()),
        )
            .prop_map(|(dealer, decks, choices, forfeit)| Path {
                dealer,
                decks,
                choices,
                forfeit,
            })
    }

    /// Watches a game as it's played.
    pub(crate) trait Observer {
        /// Called before `seat` acts.
        fn before_action(
            &mut self,
            _session: &Session<Tressette>,
            _seat: Seat,
        ) -> Result<(), TestCaseError> {
            Ok(())
        }

        /// Called after each step, with the update it produced.
        fn after_step(
            &mut self,
            _session: &Session<Tressette>,
            _update: &UpdateOf<Tressette>,
        ) -> Result<(), TestCaseError> {
            Ok(())
        }
    }

    impl Observer for () {}

    /// Plays a game under `config` along `path`, showing each step to
    /// `observer`. Each hand is dealt from the next deck, and each action is
    /// the legal one the next choice picks, until the game is over or either
    /// runs out. Then the path's seat forfeits, unless the game is over.
    pub(crate) fn play_along(
        config: Config,
        path: Path,
        observer: &mut impl Observer,
    ) -> Result<Session<Tressette>, TestCaseError> {
        let mut session = Session::<Tressette>::new(config);
        let mut decks = path.decks.into_iter();
        let mut choices = path.choices.into_iter();
        loop {
            let update = match session.status() {
                Status::Chance => {
                    let Some(deck) = decks.next() else { break };
                    let dealer = session.spectate().dealer().map_or(path.dealer, Seat::next);
                    session.apply_chance(Deal::from_deck(dealer, deck))?
                }
                Status::ToAct(seats) => {
                    let Some(choice) = choices.next() else { break };
                    let [seat] = seats[..] else {
                        return Err(TestCaseError::fail(format!(
                            "{seats:?} are waited on together"
                        )));
                    };
                    observer.before_action(&session, seat)?;
                    let legal = session.observe(seat).legal_actions();
                    if legal.is_empty() {
                        return Err(TestCaseError::fail("the seat to act has no legal action"));
                    }
                    session.act(seat, *choice.get(&legal))?
                }
                Status::Over(_) => return Ok(session),
            };
            observer.after_step(&session, &update)?;
        }
        if let Some(seat) = path.forfeit {
            let update = session.forfeit(seat)?;
            observer.after_step(&session, &update)?;
        }
        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use anyhow::{Context, ensure};
    use proptest::{
        prelude::*,
        strategy::ValueTree,
        test_runner::{TestCaseError, TestRunner},
    };
    use rand::{SeedableRng, rngs::StdRng};

    use super::*;
    use crate::{
        cards::italian::ItalianRank,
        engine::{ActError, ActResult, Audience, ChanceError, Session, Step, UpdateOf},
        tressette::{
            card::test_utils::cards_strategy,
            declaration::{
                Visibility,
                test_utils::{declared_by_seat_strategy, made},
            },
            table::test_utils::seat_strategy,
            test_utils::{
                MAX_HAND_ACTIONS, Observer, Path, config_strategy, path_strategy, play_along,
                played_session_strategy,
            },
        },
    };

    fn suit(suit: Suit) -> [TressetteCard; HAND_SIZE] {
        ItalianRank::ALL.map(|rank| TressetteCard::new(rank, suit))
    }

    fn card(rank: ItalianRank, suit: Suit) -> TressetteCard {
        TressetteCard::new(rank, suit)
    }

    /// Each seat holds a whole suit.
    fn by_suit() -> PerSeat<[TressetteCard; HAND_SIZE]> {
        PerSeat {
            north: suit(Suit::Coins),
            east: suit(Suit::Cups),
            south: suit(Suit::Swords),
            west: suit(Suit::Clubs),
        }
    }

    /// A hand in progress, dealt by North, with the given hands.
    fn playing(cards: PerSeat<Vec<TressetteCard>>) -> Session<Tressette> {
        Session::from_game(
            Config::default(),
            Tressette {
                config: Config::default(),
                score: PerTeam::default(),
                dealer: Some(Seat::North),
                phase: Phase::Playing(Box::new(Hand {
                    cards,
                    taken: PerTeam::default(),
                    trick: Trick::new(Seat::North.next()),
                    last_trick: None,
                    declared: PerSeat::default(),
                    signalled: PerSeat::default(),
                    led: PerSuit::default(),
                })),
            },
        )
    }

    /// Returns the seat the game is waiting on, checking there's only one.
    fn to_act(session: &Session<Tressette>) -> anyhow::Result<Option<Seat>> {
        let status = session.status();
        ensure!(
            status.to_act().len() <= 1,
            "{status:?} waits on several seats"
        );
        Ok(status.to_act().first().copied())
    }

    fn play(
        session: &mut Session<Tressette>,
        seat: Seat,
        card: TressetteCard,
    ) -> ActResult<Tressette> {
        session.act(seat, Action::Play(card))
    }

    /// Plays the first legal action until the hand is over, and returns the
    /// public events of every action.
    fn play_hand(session: &mut Session<Tressette>) -> anyhow::Result<Vec<Event>> {
        let mut events = Vec::new();
        let mut actions = 0;
        while let Some(seat) = to_act(session)? {
            actions += 1;
            ensure!(actions <= MAX_HAND_ACTIONS, "the hand never ends");
            let action = *session
                .observe(seat)
                .legal_actions()
                .first()
                .context("the seat to act has a legal action")?;
            events.extend(session.act(seat, action)?.events().public_only().cloned());
        }
        Ok(events)
    }

    #[test]
    fn the_led_suit_must_be_followed_even_after_a_discard() -> anyhow::Result<()> {
        let mut session = playing(PerSeat {
            west: vec![card(ItalianRank::King, Suit::Cups)],
            south: vec![card(ItalianRank::Five, Suit::Coins)],
            east: vec![
                card(ItalianRank::Six, Suit::Cups),
                card(ItalianRank::Seven, Suit::Coins),
            ],
            north: vec![card(ItalianRank::Four, Suit::Cups)],
        });
        play(
            &mut session,
            Seat::West,
            card(ItalianRank::King, Suit::Cups),
        )?;
        // South can't follow and discards a Coin: East must still follow Cups.
        play(
            &mut session,
            Seat::South,
            card(ItalianRank::Five, Suit::Coins),
        )?;

        let view = session.observe(Seat::East);
        ensure!(view.legal_actions() == [Action::Play(card(ItalianRank::Six, Suit::Cups))]);
        let before = session.clone();
        ensure!(
            play(
                &mut session,
                Seat::East,
                card(ItalianRank::Seven, Suit::Coins)
            ) == Err(ActError::Illegal(Error::MustFollowSuit {
                card: card(ItalianRank::Seven, Suit::Coins),
                required: Suit::Cups,
            }))
        );
        ensure!(session == before);
        play(&mut session, Seat::East, card(ItalianRank::Six, Suit::Cups))?;
        Ok(())
    }

    #[test]
    fn cards_not_in_hand_are_rejected_before_suit_is_checked() -> anyhow::Result<()> {
        let mut session = playing(PerSeat::from_fn(|seat| by_suit()[seat].to_vec()));
        play(
            &mut session,
            Seat::West,
            card(ItalianRank::Ace, Suit::Clubs),
        )?;
        let before = session.clone();
        // South holds only Swords: a Coin is both foreign and off suit.
        let foreign = card(ItalianRank::Ace, Suit::Coins);
        ensure!(
            play(&mut session, Seat::South, foreign)
                == Err(ActError::Illegal(Error::CardNotInHand { card: foreign }))
        );
        ensure!(session == before);
        Ok(())
    }

    /// Returns the team that has won with `score`, if any.
    fn winner(score: PerTeam<u8>) -> Option<Team> {
        Tressette {
            score,
            ..Tressette::new(&Config::default())
        }
        .winner()
    }

    proptest! {
        /// Whatever the score, at most one team has won, a winner has reached
        /// the target and is ahead, and below the target or on a tie the game
        /// goes on. Ties are drawn on purpose, as independent scores rarely
        /// tie.
        #[test]
        fn only_a_team_ahead_at_the_target_wins(
            (north_south, east_west) in prop_oneof![
                (any::<u8>(), any::<u8>()),
                any::<u8>().prop_map(|score| (score, score)),
            ],
        ) {
            let score = PerTeam { north_south, east_west };
            match winner(score) {
                Some(team) => {
                    prop_assert!(score[team] >= SCORE_TO_WIN);
                    prop_assert!(score[team] > score[team.opponent()]);
                }
                None => prop_assert!(
                    north_south == east_west
                        || north_south.max(east_west) < SCORE_TO_WIN
                ),
            }
        }

        /// However the deck ends up split between the teams, a hand is worth
        /// eleven points, and the team that took the last trick scores at
        /// least the point for it, even when it took nothing else.
        #[test]
        fn every_hand_is_worth_eleven_points(
            north_south_takes in cards_strategy(),
            last_taker in seat_strategy(),
        ) {
            let hand = split_deck(&north_south_takes, last_taker);
            let points = hand.points(last_taker);
            prop_assert_eq!(points.north_south + points.east_west, 11);
            prop_assert!(points[last_taker.team()] >= 1);
        }

        /// Declarations add their points to a team that scored at least a
        /// point from its tricks, and nothing to a team that didn't.
        #[test]
        fn declarations_count_only_for_a_team_that_scored_from_its_tricks(
            north_south_takes in cards_strategy(),
            last_taker in seat_strategy(),
            declared in declared_by_seat_strategy(),
        ) {
            let mut hand = split_deck(&north_south_takes, last_taker);
            let from_tricks = hand.points(last_taker);
            hand.declared = PerSeat::from_fn(|seat| {
                declared[seat].iter().copied().map(made).collect()
            });
            let points = hand.points(last_taker);
            for team in Team::ALL {
                let declared: u8 = Seat::ALL
                    .iter()
                    .filter(|seat| seat.team() == team)
                    .flat_map(|&seat| &declared[seat])
                    .map(Declaration::points)
                    .sum();
                let expected = if from_tricks[team] >= TRICK_POINTS_FOR_DECLARATIONS {
                    from_tricks[team] + declared
                } else {
                    from_tricks[team]
                };
                prop_assert_eq!(points[team], expected);
            }
        }

        /// Hands with a card replaced by a copy of another make no deal.
        #[test]
        fn repeated_cards_are_rejected(
            seed: u64,
            from in seat_strategy(),
            to in seat_strategy(),
            card in 0usize..HAND_SIZE,
            other in 0usize..HAND_SIZE,
        ) {
            prop_assume!(from != to || card != other);
            let deal = Deal::shuffled(Seat::North, &mut StdRng::seed_from_u64(seed));
            let mut hands = *deal.hands();
            let missing = |position: usize| TestCaseError::fail(format!("no card at {position}"));
            let copy = *hands[to].get(other).ok_or_else(|| missing(other))?;
            *hands[from].get_mut(card).ok_or_else(|| missing(card))? = copy;
            prop_assert_eq!(Deal::new(deal.dealer(), hands), Err(RepeatedCard));
        }

        /// A deal gives back the dealer and hands it was made from.
        #[test]
        fn deals_come_apart_into_what_made_them(seed: u64, dealer in seat_strategy()) {
            let hands = *Deal::shuffled(dealer, &mut StdRng::seed_from_u64(seed)).hands();
            let deal = Deal::new(dealer, hands)?;
            prop_assert_eq!(deal.into_parts(), (dealer, hands));
        }
    }

    /// A finished hand: North and South took `north_south_takes`, East and
    /// West the rest of the deck, and `last_taker` took the last trick.
    /// Nobody declared anything.
    fn split_deck(north_south_takes: &[TressetteCard], last_taker: Seat) -> Hand {
        let east_west_takes = deck()
            .into_iter()
            .filter(|card| !north_south_takes.contains(card))
            .collect();
        let taken = PerTeam {
            north_south: north_south_takes.to_vec(),
            east_west: east_west_takes,
        };
        Hand {
            cards: PerSeat::default(),
            taken,
            trick: Trick::new(last_taker),
            last_trick: None,
            declared: PerSeat::default(),
            signalled: PerSeat::default(),
            led: PerSuit::default(),
        }
    }

    #[test]
    fn drawn_deals_pass_on_and_the_next_seat_leads() -> anyhow::Result<()> {
        let mut rng = StdRng::seed_from_u64(9);
        let mut session = Session::<Tressette>::new(Config::default());
        session.resolve_chance(&mut rng)?;
        let first = session
            .observe(Seat::North)
            .dealer()
            .context("a hand was dealt")?;
        ensure!(to_act(&session)? == Some(first.next()));
        play_hand(&mut session)?;

        let update = session.resolve_chance(&mut rng)?;
        let second = first.next();
        ensure!(
            update.events().public_only().collect::<Vec<_>>()
                == [&Event::HandDealt { dealer: second }]
        );
        ensure!(to_act(&session)? == Some(second.next()));
        Ok(())
    }

    #[test]
    fn forfeiting_loses_the_game_for_the_team() -> anyhow::Result<()> {
        let mut session = playing(PerSeat::from_fn(|seat| by_suit()[seat].to_vec()));
        // West is to play, but any seat may forfeit.
        ensure!(to_act(&session)? == Some(Seat::West));
        let update = session.forfeit(Seat::South)?;
        ensure!(
            update.events().public_only().collect::<Vec<_>>()
                == [
                    &Event::Forfeited { seat: Seat::South },
                    &Event::GameWon {
                        winner: Team::EastWest
                    },
                ]
        );
        ensure!(
            session.status()
                == Status::Over(Outcome {
                    winner: Team::EastWest,
                    score: PerTeam::default(),
                    forfeited: Some(Seat::South),
                })
        );

        // Between hands too.
        let mut session = Session::<Tressette>::new(Config::default());
        session.forfeit(Seat::East)?;
        ensure!(matches!(
            session.status(),
            Status::Over(Outcome {
                winner: Team::NorthSouth,
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn deals_can_be_given_and_are_checked() -> anyhow::Result<()> {
        let deal = |dealer| Deal {
            dealer,
            hands: by_suit(),
        };
        let mut session = Session::<Tressette>::new(Config::default());
        session.apply_chance(deal(Seat::North))?;
        ensure!(session.observe(Seat::South).hand() == suit(Suit::Swords));
        ensure!(to_act(&session)? == Some(Seat::West));
        play_hand(&mut session)?;

        // The deal passes on from North to West.
        let before = session.clone();
        ensure!(
            session.apply_chance(deal(Seat::South))
                == Err(ChanceError::Illegal(Error::WrongDealer {
                    expected: Seat::West
                }))
        );
        ensure!(session == before);
        session.apply_chance(deal(Seat::West))?;
        Ok(())
    }

    #[test]
    fn the_deck_is_dealt_in_fives_from_the_seat_after_the_dealer() -> anyhow::Result<()> {
        let cards = |suit, ranks: [ItalianRank; 5]| ranks.map(|rank| card(rank, suit));
        let high = [
            ItalianRank::King,
            ItalianRank::Knight,
            ItalianRank::Jack,
            ItalianRank::Seven,
            ItalianRank::Six,
        ];
        let low = [
            ItalianRank::Five,
            ItalianRank::Four,
            ItalianRank::Three,
            ItalianRank::Two,
            ItalianRank::Ace,
        ];
        // The unshuffled deck has the King of Clubs on top. East deals: North
        // gets the top five cards, then West, South and East the next five
        // each, and round again.
        let deal = Deal::from_deck(Seat::East, deck());
        let hand = |first: [TressetteCard; 5], second: [TressetteCard; 5]| {
            first.into_iter().chain(second).collect::<Vec<_>>()
        };
        ensure!(
            PerSeat::from_fn(|seat| deal.hands[seat].to_vec())
                == PerSeat {
                    north: hand(cards(Suit::Clubs, high), cards(Suit::Cups, high)),
                    west: hand(cards(Suit::Clubs, low), cards(Suit::Cups, low)),
                    south: hand(cards(Suit::Swords, high), cards(Suit::Coins, high)),
                    east: hand(cards(Suit::Swords, low), cards(Suit::Coins, low)),
                }
        );
        Ok(())
    }

    /// Tricks are decided by comparing cards, so the order must be a total
    /// order that agrees with equality.
    #[test]
    fn cards_are_ordered_consistently_with_equality() -> anyhow::Result<()> {
        let cards: Vec<_> = deck().into_iter().collect();
        for &a in &cards {
            for &b in &cards {
                ensure!(
                    (a.cmp(&b) == std::cmp::Ordering::Equal) == (a == b),
                    "{a} and {b}"
                );
                ensure!(a.cmp(&b) == b.cmp(&a).reverse(), "{a} and {b}");
                for &c in &cards {
                    if a < b && b < c {
                        ensure!(a < c, "{a} < {b} < {c}");
                    }
                }
            }
        }
        Ok(())
    }

    /// What one seat knows, rebuilt from nothing but the events it receives
    /// and the declarations it made itself.
    #[derive(Debug, Default)]
    struct Tracker {
        hand: Vec<TressetteCard>,
        hand_sizes: PerSeat<usize>,
        trick: Vec<(Seat, TressetteCard)>,
        signal: Option<Signal>,
        last_trick: Option<CompletedTrick>,
        tricks_taken: PerTeam<usize>,
        score: PerTeam<u8>,
        dealer: Option<Seat>,
        declared: PerSeat<Vec<DeclarationSeen>>,
        /// The declaration this seat just made, until its event arrives.
        made: Option<Declaration>,
    }

    impl Tracker {
        fn apply(&mut self, viewer: Option<Seat>, event: &Event) -> Result<(), TestCaseError> {
            match event {
                Event::HandDealt { dealer } => {
                    *self = Self {
                        hand_sizes: PerSeat::from_fn(|_| HAND_SIZE),
                        score: self.score,
                        dealer: Some(*dealer),
                        ..Self::default()
                    };
                }
                Event::CardsReceived { cards } => self.hand = cards.to_vec(),
                Event::CardPlayed { seat: player, card } => {
                    if Some(*player) == viewer {
                        let position = self
                            .hand
                            .iter()
                            .position(|held| held == card)
                            .ok_or_else(|| TestCaseError::fail("the seat played a card it held"))?;
                        self.hand.remove(position);
                    }
                    let size = &mut self.hand_sizes[*player];
                    *size = size
                        .checked_sub(1)
                        .ok_or_else(|| TestCaseError::fail("the seat played a card it held"))?;
                    self.trick.push((*player, *card));
                }
                Event::Signalled {
                    seat: player,
                    signal,
                } => {
                    let leader = self.trick.first().map(|&(leader, _)| leader);
                    prop_assert_eq!((self.trick.len(), leader), (1, Some(*player)));
                    self.signal = Some(*signal);
                }
                Event::TrickTaken { trick } => {
                    prop_assert_eq!(&trick.plays().collect::<Vec<_>>(), &self.trick);
                    prop_assert_eq!(trick.signal(), self.signal);
                    self.trick.clear();
                    self.signal = None;
                    self.tricks_taken[trick.taker().team()] += 1;
                    self.last_trick = Some(*trick);
                }
                Event::HandScored { score, .. } => {
                    *self = Self {
                        score: *score,
                        dealer: self.dealer,
                        ..Self::default()
                    };
                }
                // The hand is abandoned.
                Event::Forfeited { .. } => {
                    *self = Self {
                        score: self.score,
                        dealer: self.dealer,
                        ..Self::default()
                    };
                }
                Event::Declared {
                    seat: player,
                    declaration,
                } => {
                    let seen =
                        if Some(*player) == viewer {
                            DeclarationSeen::Exact(self.made.take().ok_or_else(|| {
                                TestCaseError::fail("the seat made a declaration")
                            })?)
                        } else {
                            *declaration
                        };
                    self.declared[*player].push(seen);
                }
                Event::GameWon { .. } => {}
            }
            Ok(())
        }

        fn check_matches(&self, view: &View) -> Result<(), TestCaseError> {
            prop_assert_eq!(view.hand(), self.hand.as_slice());
            prop_assert_eq!(view.hand_sizes(), self.hand_sizes);
            prop_assert_eq!(view.last_trick(), self.last_trick.as_ref());
            prop_assert_eq!(view.tricks_taken(), self.tricks_taken);
            prop_assert_eq!(view.score(), self.score);
            prop_assert_eq!(view.dealer(), self.dealer);
            let trick: Vec<_> = view.trick().map_or_default(|trick| trick.plays().collect());
            prop_assert_eq!(&trick, &self.trick);
            prop_assert_eq!(view.trick().and_then(Trick::signal), self.signal);
            prop_assert_eq!(view.declared(), &self.declared);
            Ok(())
        }
    }

    /// Every card of a hand in progress is in exactly one place: a hand, a
    /// team's pile or the trick.
    fn check_cards_conserved(hand: &Hand) -> Result<(), TestCaseError> {
        let places: Vec<TressetteCard> = Seat::ALL
            .iter()
            .flat_map(|&seat| hand.cards[seat].iter().copied())
            .chain(
                Team::ALL
                    .iter()
                    .flat_map(|&team| hand.taken[team].iter().copied()),
            )
            .chain(hand.trick.plays().map(|(_, card)| card))
            .collect();
        let distinct: HashSet<_> = places.iter().copied().collect();
        prop_assert_eq!(places.len(), 40);
        prop_assert_eq!(distinct.len(), 40);
        Ok(())
    }

    /// Checks that the actions `seat` may take are exactly the ones the game
    /// accepts, and that rejected ones leave it unchanged.
    fn check_legality_is_exact(
        session: &Session<Tressette>,
        seat: Seat,
    ) -> Result<(), TestCaseError> {
        let legal = session.observe(seat).legal_actions();
        let leads = deck().into_iter().flat_map(|card| {
            Signal::ALL
                .into_iter()
                .map(move |signal| Action::Lead { card, signal })
        });
        let actions = deck()
            .into_iter()
            .map(Action::Play)
            .chain(Declaration::all().map(Action::Declare))
            .chain(leads);
        for action in actions {
            let mut attempt = session.clone();
            match attempt.act(seat, action) {
                Ok(_) => prop_assert!(legal.contains(&action), "{action:?} was accepted"),
                Err(ActError::Illegal(_)) => {
                    prop_assert!(!legal.contains(&action), "{action:?} was rejected");
                    prop_assert_eq!(&attempt, session);
                }
                Err(error) => {
                    return Err(TestCaseError::fail(format!("unexpected error {error:?}")));
                }
            }
        }
        for other in Seat::ALL.into_iter().filter(|&other| other != seat) {
            prop_assert!(session.observe(other).legal_actions().is_empty());
        }
        Ok(())
    }

    /// Checks that `seat` is offered exactly the declarations it may still
    /// make, and only on the tricks `config` allows.
    fn check_declarable_is_exact(
        session: &Session<Tressette>,
        config: Config,
        seat: Seat,
    ) -> Result<(), TestCaseError> {
        let hand = session
            .game()
            .phase
            .hand()
            .ok_or_else(|| TestCaseError::fail("a hand is in progress"))?;
        // The seat to act has played one card per completed trick.
        let trick = HAND_SIZE - hand.cards[seat].len() + 1;
        let expected = declaration::allowed(&declaration::Context {
            rules: config.declarations,
            trick,
            hand: &hand.cards[seat],
            declared: &hand.declared[seat],
        });
        let view = session.observe(seat);
        prop_assert_eq!(view.declarable(), expected);
        Ok(())
    }

    /// Checks that `seat` is offered a signalled lead exactly when it leads the
    /// trick with a signal that's allowed and true, given the suits it already
    /// `signalled` and the suits already `led`.
    fn check_signals_are_exact(
        session: &Session<Tressette>,
        config: Config,
        seat: Seat,
        signalled: PerSuit<bool>,
        led: PerSuit<bool>,
    ) -> Result<(), TestCaseError> {
        let hand = session
            .game()
            .phase
            .hand()
            .ok_or_else(|| TestCaseError::fail("a hand is in progress"))?;
        let held = &hand.cards[seat];
        let context = signal::Context {
            rules: config.signals,
            signalled,
            led,
        };
        let leading = hand.trick.led_suit().is_none();
        let expected: HashSet<_> = held
            .iter()
            .flat_map(|&card| Signal::ALL.map(|signal| (card, signal)))
            .filter(|&(card, signal)| {
                leading
                    && Held::new(card, held)
                        .and_then(|card| card.open(&hand.trick))
                        .and_then(|opening| signal::lead(opening, signal, &context))
                        .is_ok()
            })
            .collect();
        let view = session.observe(seat);
        let offered: HashSet<_> = view
            .legal_actions()
            .into_iter()
            .filter_map(|action| match action {
                Action::Lead { card, signal } => Some((card, signal)),
                _ => None,
            })
            .collect();
        prop_assert_eq!(&offered, &expected);
        prop_assert_eq!(
            view.leads().iter().copied().collect::<HashSet<_>>(),
            expected
        );
        Ok(())
    }

    /// Checks that `action` by `seat` told everyone which card was played,
    /// followed by its signal when it led with one.
    fn check_card_event(
        seat: Seat,
        action: Action,
        update: &UpdateOf<Tressette>,
    ) -> Result<(), TestCaseError> {
        let cards: Vec<_> = update
            .events()
            .public_only()
            .filter(|event| matches!(event, Event::CardPlayed { .. } | Event::Signalled { .. }))
            .collect();
        match action {
            Action::Play(card) => prop_assert_eq!(cards, [&Event::CardPlayed { seat, card }]),
            Action::Lead { card, signal } => prop_assert_eq!(
                cards,
                [
                    &Event::CardPlayed { seat, card },
                    &Event::Signalled { seat, signal }
                ]
            ),
            Action::Declare(_) => prop_assert!(cards.is_empty()),
        }
        Ok(())
    }

    /// Checks that declaring `declaration` told everyone its points, and
    /// which one it was only when `config` says so, and that `seat` kept the
    /// turn.
    fn check_declared(
        session: &Session<Tressette>,
        config: Config,
        seat: Seat,
        declaration: Declaration,
        update: &UpdateOf<Tressette>,
    ) -> Result<(), TestCaseError> {
        let seen = match config.declarations.visibility {
            Visibility::Exact => DeclarationSeen::Exact(declaration),
            Visibility::Anonymous => DeclarationSeen::Hidden {
                points: declaration.points(),
            },
        };
        prop_assert_eq!(
            update.events().public_only().collect::<Vec<_>>(),
            [&Event::Declared {
                seat,
                declaration: seen,
            }]
        );
        let status = session.status();
        prop_assert_eq!(status.to_act(), [seat]);
        Ok(())
    }

    /// Checks that a hand is worth eleven points plus the declarations of
    /// every team that scored from its tricks: a team that didn't scores
    /// nothing at all.
    fn check_hand_points(points: PerTeam<u8>, declared: PerTeam<u8>) -> Result<(), TestCaseError> {
        let counted: u8 = Team::ALL
            .iter()
            .filter(|&&team| points[team] > 0)
            .map(|&team| declared[team])
            .sum();
        prop_assert_eq!(points.north_south + points.east_west, 11 + counted);
        for team in Team::ALL {
            prop_assert!(points[team] == 0 || points[team] > declared[team]);
        }
        Ok(())
    }

    /// Checks the rules on every step of a game as it's played.
    struct RuleChecker {
        config: Config,
        trackers: PerSeat<Tracker>,
        spectator: Tracker,
        declared: PerTeam<u8>,
        hand_actions: usize,
        signalled: PerSeat<PerSuit<bool>>,
        led: PerSuit<bool>,
        /// Whether the seat about to act leads the trick.
        leading: bool,
    }

    impl RuleChecker {
        fn new(config: Config) -> Self {
            Self {
                config,
                trackers: PerSeat::default(),
                spectator: Tracker::default(),
                declared: PerTeam::default(),
                hand_actions: 0,
                signalled: PerSeat::default(),
                led: PerSuit::default(),
                leading: false,
            }
        }

        /// Checks what an action did, and notes what it led, signalled or
        /// declared.
        fn check_action(
            &mut self,
            session: &Session<Tressette>,
            seat: Seat,
            action: Action,
            update: &UpdateOf<Tressette>,
        ) -> Result<(), TestCaseError> {
            if let (true, Action::Play(card) | Action::Lead { card, .. }) = (self.leading, action) {
                self.led[card.suit()] = true;
            }
            if let Action::Lead { card, .. } = action {
                self.signalled[seat][card.suit()] = true;
            }
            check_card_event(seat, action, update)?;
            if let Action::Declare(declaration) = action {
                check_declared(session, self.config, seat, declaration, update)?;
                self.trackers[seat].made = Some(declaration);
            }
            Ok(())
        }
    }

    impl Observer for RuleChecker {
        fn before_action(
            &mut self,
            session: &Session<Tressette>,
            seat: Seat,
        ) -> Result<(), TestCaseError> {
            check_legality_is_exact(session, seat)?;
            check_declarable_is_exact(session, self.config, seat)?;
            check_signals_are_exact(session, self.config, seat, self.signalled[seat], self.led)?;
            self.hand_actions += 1;
            prop_assert!(self.hand_actions <= MAX_HAND_ACTIONS, "the hand never ends");
            self.leading = session
                .observe(seat)
                .trick()
                .is_some_and(|trick| trick.led_suit().is_none());
            Ok(())
        }

        fn after_step(
            &mut self,
            session: &Session<Tressette>,
            update: &UpdateOf<Tressette>,
        ) -> Result<(), TestCaseError> {
            if let Some(&Step::Act { seat, action }) = session.log().last() {
                self.check_action(session, seat, action, update)?;
            }
            prop_assert_eq!(update.step() + 1, session.steps());
            for (audience, event) in update.events().iter() {
                prop_assert_eq!(
                    *audience == Audience::Everyone,
                    !matches!(event, Event::CardsReceived { .. }),
                    "{:?} has the wrong audience",
                    event
                );
                match event {
                    Event::HandDealt { .. } => {
                        self.declared = PerTeam::default();
                        self.hand_actions = 0;
                        self.signalled = PerSeat::default();
                        self.led = PerSuit::default();
                    }
                    Event::Declared { seat, declaration } => {
                        self.declared[seat.team()] += declaration.points();
                    }
                    Event::HandScored { points, .. } => check_hand_points(*points, self.declared)?,
                    _ => {}
                }
            }
            for seat in Seat::ALL {
                for event in update.events().for_seat(seat) {
                    self.trackers[seat].apply(Some(seat), event)?;
                }
                self.trackers[seat].check_matches(&session.observe(seat))?;
            }
            for event in update.events().public_only() {
                self.spectator.apply(None, event)?;
            }
            self.spectator.check_matches(&session.spectate())?;
            if let Some(hand) = session.game().phase.hand() {
                check_cards_conserved(hand)?;
            }
            Ok(())
        }
    }

    /// Plays a game under `config` along `path`, checking the rules on every
    /// step and how it ended, and returns it.
    fn play_out(config: Config, path: Path) -> Result<Session<Tressette>, TestCaseError> {
        let session = play_along(config, path, &mut RuleChecker::new(config))?;
        if let Status::Over(Outcome {
            winner,
            score,
            forfeited,
        }) = session.status()
        {
            match forfeited {
                Some(seat) => prop_assert_eq!(winner, seat.team().opponent()),
                None => {
                    prop_assert!(score[winner] >= SCORE_TO_WIN);
                    prop_assert!(score[winner] > score[winner.opponent()]);
                }
            }
        }
        Ok(session)
    }

    proptest! {
        // Checking every card on every turn is slow: fewer games suffice.
        #![proptest_config(ProptestConfig::with_cases(32))]

        /// Random games follow the rules under any declaration rules:
        /// exactly the legal actions are accepted, declarations are offered,
        /// announced and scored as the rules say, every seat's view matches
        /// what its events told it, and the log replays into the same game.
        #[test]
        fn random_games_follow_the_rules_and_replay(config in config_strategy(), path in path_strategy()) {
            let session = play_out(config, path)?;
            let replay = Session::<Tressette>::replay(config, session.log().to_vec())?;
            prop_assert_eq!(replay, session);
        }

        /// The cards a view lists as legal are exactly those of its legal
        /// plays, in hand order.
        #[test]
        fn legal_cards_are_the_cards_of_the_legal_plays(session in played_session_strategy()) {
            for seat in Seat::ALL {
                let view = session.observe(seat);
                let plays: Vec<_> = view
                    .legal_actions()
                    .into_iter()
                    .filter_map(|action| match action {
                        Action::Play(card) => Some(card),
                        Action::Declare(_) | Action::Lead { .. } => None,
                    })
                    .collect();
                prop_assert_eq!(view.legal_cards(), plays.as_slice());
            }
        }
    }

    /// How many sessions to draw from the played-session strategy. Each kind
    /// of session is expected in about a fifth of them or more.
    const SAMPLES: usize = 100;

    #[test]
    fn played_session_strategy_yields_games_in_progress_won_and_forfeited() -> anyhow::Result<()> {
        let strategy = played_session_strategy();
        let mut runner = TestRunner::deterministic();
        let (mut in_progress, mut won, mut forfeited) = (false, false, false);
        for _ in 0..SAMPLES {
            let session = strategy
                .new_tree(&mut runner)
                .map_err(|reason| anyhow::anyhow!("{reason}"))?
                .current();
            match session.status() {
                Status::Over(Outcome {
                    forfeited: Some(_), ..
                }) => forfeited = true,
                Status::Over(Outcome {
                    forfeited: None, ..
                }) => won = true,
                Status::Chance | Status::ToAct(_) => in_progress = true,
            }
        }
        ensure!(in_progress, "no game in progress");
        ensure!(won, "no game won");
        ensure!(forfeited, "no game forfeited");
        Ok(())
    }
}
