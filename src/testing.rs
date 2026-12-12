//! [Proptest](https://docs.rs/proptest) strategies for shuftlib's types, for
//! property tests in crates that use them. Enabled by the `testing` feature.

pub use crate::{
    cards::{
        deck::test_utils::deck_strategy,
        italian::test_utils::{italian_card_strategy, italian_rank_strategy, suit_strategy},
    },
    tressette::{
        declaration::test_utils::{
            declarable_rank_strategy, declaration_rules_strategy, declaration_strategy,
            declarations_strategy, declared_by_seat_strategy,
        },
        signal::test_utils::{signal_rules_strategy, signal_strategy, signals_strategy},
        test_utils::{
            action_strategy, cards_of_size_strategy, cards_strategy, config_strategy,
            deal_strategy, hand_strategy, played_session_strategy, seat_strategy, step_strategy,
            tressette_card_strategy, trick_strategy,
        },
    },
};
