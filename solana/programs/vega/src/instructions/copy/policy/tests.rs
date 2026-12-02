use super::*;
use crate::state::copy::{StrategyState, STRATEGY_RESERVED, STRATEGY_VERSION};
use anchor_lang::prelude::Pubkey;

fn strategy(state: StrategyState, held: bool) -> Strategy {
    Strategy {
        version: STRATEGY_VERSION,
        vega_state: Pubkey::new_unique(),
        leader: Pubkey::new_unique(),
        account_index: 0,
        leader_trader_account: Pubkey::new_unique(),
        bump: 255,
        state,
        authority_paused: held,
        copy_allowed: true,
        fade_allowed: true,
        eligibility_version: 1,
        published_slot: 1,
        updated_slot: 1,
        reserved: [0; STRATEGY_RESERVED],
        runs: Default::default(),
    }
}

#[test]
fn marketable_leader_fill_is_copyable() {
    assert_eq!(MARKETABLE_LEADER, MarketableLeader::CopiedAfterLeader);
    assert!(taker_fill_is_copyable(MARKETABLE_LEADER));
}

#[test]
fn whole_order_run_is_ready_immediately() {
    for (first, now) in [(100, 100), (100, 101), (0, i64::MAX), (i64::MIN, i64::MIN)] {
        assert!(
            run_ready_to_open(RUN_COLLECTION, first, now),
            "{first} {now}"
        );
    }
}

/// A hold applies at fill time through the record, never to exits at chunk
/// time; neither does a leader's own pause or wind-down.
#[test]
fn no_strategy_state_stops_exits_at_chunk_time() {
    for (state, held) in [
        (StrategyState::Live, false),
        (StrategyState::Live, true),
        (StrategyState::Paused, false),
        (StrategyState::Paused, true),
        (StrategyState::WindingDown, false),
        (StrategyState::WindingDown, true),
    ] {
        assert_eq!(
            held_exit_skip(&strategy(state, held)),
            None,
            "{state:?} {held}"
        );
    }
}
